import SecurityTelemetrySource from "../../../../Models/DatabaseModels/SecurityTelemetrySource";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import NormalizedSecurityEvent from "../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import StartAndEndTime from "../../../../Types/Time/StartAndEndTime";
import {
  SECURITY_TELEMETRY_SIGNAL_ATTRIBUTE,
  SecurityTelemetryScannedKind,
  SecurityTelemetrySourceDefinition,
  SecurityTelemetrySourceKind,
  getSecurityTelemetrySourceDefinition,
  isSecurityTelemetryScannedKind,
  isSetAsideSecurityTelemetrySignal,
} from "../../../../Types/SecurityEvent/SecurityTelemetrySource";
import { resolveTelemetryRetentionInDays } from "../../../../Types/Telemetry/TelemetryRetentionConfig";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "../../../Services/OpenTelemetryIngestService";
import SecurityEventService from "../../../Services/SecurityEventService";
import RealTimeDetections from "../RealTime/RealTimeDetections";
import SecurityTelemetrySourceService from "../../../Services/SecurityTelemetrySourceService";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import ConnectorErrorMessage from "../ConnectorErrorMessage";
import SecurityEventDedupe from "../SecurityEventDedupe";
import { buildSecurityEventDbRow } from "../SecurityEventRow";
import SecurityProjectWork, {
  SecurityProjectWorkDefinition,
  SecurityProjectWorkLease,
  UNLIMITED_SECURITY_PROJECT_WORK_LEASE,
} from "../SecurityProjectWork";
import ThreatIntelEnricher from "../ThreatIntel/ThreatIntelEnricher";
import AuditLogSecurityScan from "./AuditLogSecurityScan";
import FlowSecurityScan from "./FlowSecurityScan";
import RumSecurityScan from "./RumSecurityScan";
import { TelemetryScanWindow } from "./TelemetryScanStatements";
import {
  TelemetryPageRequest,
  TelemetryWindowRead,
} from "./TelemetryScanTypes";
import TraceSecurityScan from "./TraceSecurityScan";
import RefusedTelemetryReader from "../RefusedTelemetryReader";
import {
  ArrivalPlace,
  PartialWindowPlace,
  keepPartialWindowPlace,
  readPartialWindowPlace,
} from "../ArrivalPaging";
import {
  SecurityProjectWatermark,
  SecurityProjectsStatement,
  buildTelemetryScanProjectsStatement,
  projectsWithTurnsDue,
  readWatermarks,
} from "../SecurityProjectReads";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import SensitiveFileSiteMemoryStore, {
  SensitiveFileMemoryScan,
} from "../SensitiveFileSiteMemoryStore";
import ProductType from "../../../../Types/MeteredPlan/ProductType";
import {
  RefusedTelemetry,
  RefusedTelemetryObservation,
  RefusedTelemetryRecord,
} from "../../../../Utils/SecurityEvent/RefusedTelemetry";

/*
 * "Your OneUptime data" (SecurityTelemetrySource): every minute, for each
 * project that turned one on, read what arrived of that kind of telemetry
 * since the last scan - traces, network flows, the audit log, session
 * replays - for what an attack leaves in it, and store each finding as a
 * security event, so the detection rules run on data the project already
 * sends. The counterpart of "Your logs" (LogScan/SecurityLogScanner.ts),
 * and built the same way:
 *
 *   - Data is read by when it ARRIVED, a window at a time, so a record that
 *     was written a while before it reached OneUptime is still read once;
 *     a window waits its kind's settle time so its last seconds have
 *     landed, and is read in a fixed order, so the same window reads the
 *     same way again.
 *   - The kinds that read rows (traces, the audit log) read a window a page
 *     at a time, each page from the row after the last one the page before
 *     read - never from an offset into the window, which read the window up
 *     to it again (#12358); a scan that runs out of its budget part way
 *     keeps its place - the window, the rows of it read and the last of
 *     them - and the next goes on from there. The kinds that sum (network
 *     flows, session replays) read only whole windows, so a threshold
 *     always counts a whole window.
 *   - A source that fell more than TELEMETRY_SCAN_MAX_BACKLOG_IN_HOURS
 *     behind starts again from there, and its result says what it skipped.
 *   - An event is stored once: its id says what it is about, and an id the
 *     project already has is not stored again (SecurityEventDedupe) - a
 *     window read twice after a failure, a user seen in two countries all
 *     afternoon.
 *
 * Each kind's events are attributed to its own "OneUptime ..." service, as
 * the log scan's are to "OneUptime Logs". The work is spread by project
 * (SecurityProjectWork): the cron queues one turn for each project that
 * turned a source on, and the turn scans each of its sources.
 *
 * Cloud audit logs are no kind of this scan's: each cloud account's own
 * read brings them in (CloudAudit/CloudAuditSecurityEvents.ts), so a project
 * that turned on only them is never queued, and their source is never
 * scanned here.
 *
 * Traces an ingestion budget or rate refused never reach the Span table,
 * so no scan can read them (#10431). Each turn of the traces reads the
 * project's budget counters for traces and keeps, on its result, the
 * stretches in which one refused them (RefusedTelemetryReader), as "Your
 * logs" does for the logs.
 */

export const SECURITY_TELEMETRY_SCAN_PROJECT_WORK: SecurityProjectWorkDefinition =
  {
    jobName: "SecurityEvents:ScanProjectTelemetry",
    key: "security-telemetry-scan",
    maxConcurrentProjects: 8,
  };

export interface TelemetryScanPlan {
  // Data younger than this waits for the next scan, so a window is complete.
  settleInSeconds: number;
  // The longest window one read covers.
  windowInSeconds: number;
  // How long before it arrived a record may have happened and still be read.
  lateInMinutes: number;
  // Read only whole windows: a summed threshold counts a whole window.
  wholeWindowsOnly: boolean;
}

/*
 * Traces settle longer than logs (LOG_SCAN_SETTLE_IN_SECONDS): the log scan
 * reports a request whose attack the app logged first, and the trace scan
 * leaves that request to it.
 */
export const TELEMETRY_SCAN_PLANS: Record<
  SecurityTelemetryScannedKind,
  TelemetryScanPlan
> = {
  [SecurityTelemetrySourceKind.Traces]: {
    settleInSeconds: 60,
    windowInSeconds: 5 * 60,
    lateInMinutes: 60,
    wholeWindowsOnly: false,
  },
  [SecurityTelemetrySourceKind.NetworkFlows]: {
    settleInSeconds: 60,
    windowInSeconds: 5 * 60,
    lateInMinutes: 60,
    wholeWindowsOnly: true,
  },
  [SecurityTelemetrySourceKind.AuditLog]: {
    settleInSeconds: 15,
    windowInSeconds: 5 * 60,
    lateInMinutes: 0,
    wholeWindowsOnly: true,
  },
  [SecurityTelemetrySourceKind.RumSessions]: {
    settleInSeconds: 2 * 60,
    windowInSeconds: 5 * 60,
    lateInMinutes: 0,
    wholeWindowsOnly: true,
  },
};

/*
 * The table each kind's scan reads by arrival: its inserts' stamps say when
 * a project's telemetry of the kind last arrived (SecurityDataArrivals,
 * #12148).
 */
export const TELEMETRY_SCAN_ARRIVAL_TABLES: Record<
  SecurityTelemetryScannedKind,
  AnalyticsTableName
> = {
  [SecurityTelemetrySourceKind.Traces]: AnalyticsTableName.Span,
  [SecurityTelemetrySourceKind.NetworkFlows]: AnalyticsTableName.NetworkFlow,
  [SecurityTelemetrySourceKind.AuditLog]: AnalyticsTableName.AuditLog,
  [SecurityTelemetrySourceKind.RumSessions]: AnalyticsTableName.RumSession,
};

// Rows one paged read returns.
export const TELEMETRY_SCAN_PAGE_SIZE: number = 1000;

/*
 * The most rows one scan of a source reads. A scan that reaches it part way
 * through a window stops there, and the next goes on from the row after.
 */
export const TELEMETRY_SCAN_MAX_RECORDS_PER_RUN: number = 20000;

/*
 * A scan that fell further behind than this starts again from here, and its
 * result names what it skipped.
 */
export const TELEMETRY_SCAN_MAX_BACKLOG_IN_HOURS: number = 24;

/*
 * Where a copy of a scan's event stored before can be by its time, beyond
 * the event's own (SecurityEventDedupe.lookupOf; #12238). A network flow's
 * finding and a mass delete are named after the window of arrivals they
 * were found in, and have the time of something that happened in it: a
 * copy from a read of that window again has a time from the same stretch,
 * however the rows settled. A user seen in two countries is one event a
 * UTC day (RumSignals), whenever that day it is seen: its copy has a time
 * of that day. A span's or an audit record's own event has its time.
 */
export function getTelemetryStoredTimeRange(data: {
  kind: SecurityTelemetrySourceKind;
  event: NormalizedSecurityEvent;
  window?: TelemetryScanWindow | undefined;
  now: Date;
}): StartAndEndTime | undefined {
  switch (data.kind) {
    case SecurityTelemetrySourceKind.NetworkFlows:
    case SecurityTelemetrySourceKind.AuditLog:
      return data.window
        ? {
            startTime: data.window.happenedAfter,
            endTime: data.window.arrivedUntil,
          }
        : undefined;
    case SecurityTelemetrySourceKind.RumSessions: {
      const time: Date = new Date(data.event.time);

      if (Number.isNaN(time.getTime())) {
        return undefined;
      }

      const dayStartMs: number = Date.UTC(
        time.getUTCFullYear(),
        time.getUTCMonth(),
        time.getUTCDate(),
      );

      return {
        startTime: new Date(dayStartMs),
        endTime: new Date(
          Math.max(
            time.getTime(),
            Math.min(dayStartMs + 24 * 60 * 60 * 1000 - 1, data.now.getTime()),
          ),
        ),
      };
    }
    default:
      return undefined;
  }
}

/*
 * Where a scan that ran out of its budget part way through a paged
 * window stopped (PartialWindowPlace): the window, how many of its rows
 * were read, and the last of them, after which the next scan goes on.
 * Empty when the scan reached the present.
 */
export interface SecurityTelemetryScanResult extends PartialWindowPlace {
  recordsRead: number;
  eventsFound: number;
  // Events found, by signal (SecurityTelemetrySignal).
  bySignal: Record<string, number>;
  /*
   * Events stored but set aside as OneUptime's own work - its probes'
   * polling, discovery and checks (#10429; SECURITY_TELEMETRY_SET_ASIDE_
   * SIGNALS) - by signal: kept so they stay visible, never counted as found.
   */
  setAsideBySignal: Record<string, number>;
  windows: number;
  /*
   * The scan had fallen too far behind and skipped ahead: what arrived
   * between skippedFrom and skippedTo was not read.
   */
  skippedBacklog: boolean;
  skippedFrom: string;
  skippedTo: string;
  scannedFrom: string;
  scannedTo: string;
  /*
   * Traces only: the stretches in which an ingestion budget or rate refused
   * this project's traces (#10431), kept from scan to scan for as long as a
   * retrohunt can ask about them, and the budget counters they were last
   * read with (Utils/SecurityEvent/RefusedTelemetry). The other kinds read
   * nothing a telemetry budget refuses, and keep neither.
   */
  refusedTelemetry?: Array<RefusedTelemetry> | undefined;
  refusedTelemetryObservation?: RefusedTelemetryObservation | null | undefined;
}

function readCursor(value: string | undefined): Date | null {
  if (!value) {
    return null;
  }

  const date: Date = new Date(value);

  return Number.isNaN(date.getTime()) ? null : date;
}

function addSeconds(date: Date, seconds: number): Date {
  return OneUptimeDate.addRemoveSeconds(date, seconds);
}

export default class SecurityTelemetryScanner {
  /*
   * The cron's half: the projects with an enabled source of a kind this scan
   * reads, by kind, in one read, and those with telemetry of a kind that
   * arrived after what its scan read through put in line (#12148) - or
   * whose last scan is a few minutes old. Cloud audit logs are read with
   * each cloud account's own read. Returns how many were put in line.
   */
  @CaptureSpan()
  public static async enqueueProjectsWithEnabledSources(
    now: Date = OneUptimeDate.getCurrentDate(),
  ): Promise<number> {
    const statement: SecurityProjectsStatement =
      buildTelemetryScanProjectsStatement(
        Object.keys(TELEMETRY_SCAN_ARRIVAL_TABLES),
      );
    const watermarks: Array<SecurityProjectWatermark> = readWatermarks(
      await SecurityTelemetrySourceService.getRepository().manager.query(
        statement.sql,
        statement.params,
      ),
    );

    return SecurityProjectWork.enqueueProjects(
      SECURITY_TELEMETRY_SCAN_PROJECT_WORK,
      await projectsWithTurnsDue({
        watermarks,
        tableOf: (kind: string | null): string | null => {
          return isSecurityTelemetryScannedKind(kind)
            ? TELEMETRY_SCAN_ARRIVAL_TABLES[kind]
            : null;
        },
        now,
      }),
      now,
    );
  }

  // One project's turn: a scan of each of its enabled sources.
  @CaptureSpan()
  public static async scanProject(
    projectId: ObjectID,
    lease: SecurityProjectWorkLease = UNLIMITED_SECURITY_PROJECT_WORK_LEASE,
  ): Promise<void> {
    const sources: Array<SecurityTelemetrySource> =
      await SecurityTelemetrySourceService.findAllBy({
        query: { projectId, isEnabled: true },
        select: {
          _id: true,
          projectId: true,
          kind: true,
          cursor: true,
          lastScanResult: true,
        },
        sort: { _id: SortOrder.Ascending },
        props: { isRoot: true },
      });

    for (const source of sources) {
      // Cloud audit logs are read with each cloud account's own read.
      if (!isSecurityTelemetryScannedKind(source.kind)) {
        continue;
      }

      if (!lease.hasTimeLeft()) {
        return;
      }

      await this.scanSourceRecordingFailure(source, lease);

      if (!(await lease.keep())) {
        return;
      }
    }
  }

  // scanSource, with a failure recorded on the source rather than thrown.
  private static async scanSourceRecordingFailure(
    source: SecurityTelemetrySource,
    lease: SecurityProjectWorkLease,
  ): Promise<void> {
    if (!source.projectId || !source.id) {
      return;
    }

    try {
      await this.scanSource(source, lease);
    } catch (error) {
      logger.error(
        `SecurityTelemetryScanner: scan of project ${source.projectId.toString()}'s ${String(
          source.kind,
        )} failed:`,
      );
      logger.error(error);

      const sourceId: ObjectID = source.id;

      await ConnectorErrorMessage.recordFailure({
        label: `SecurityTelemetryScanner: project ${source.projectId.toString()} ${String(
          source.kind,
        )}`,
        write: async (): Promise<void> => {
          await SecurityTelemetrySourceService.updateOneById({
            id: sourceId,
            data: {
              lastScannedAt: OneUptimeDate.getCurrentDate(),
              lastError: ConnectorErrorMessage.toMessage(error),
            },
            props: { isRoot: true },
          });
        },
      });
    }
  }

  // One window's read of a kind: a page of it, or the whole of it.
  public static async readWindow(
    data: TelemetryPageRequest & {
      kind: SecurityTelemetryScannedKind;
      window: TelemetryScanWindow;
    },
  ): Promise<TelemetryWindowRead> {
    switch (data.kind) {
      case SecurityTelemetrySourceKind.Traces:
        return TraceSecurityScan.readWindow(data);
      case SecurityTelemetrySourceKind.NetworkFlows:
        return FlowSecurityScan.readWindow(data);
      case SecurityTelemetrySourceKind.AuditLog:
        return AuditLogSecurityScan.readWindow(data);
      case SecurityTelemetrySourceKind.RumSessions:
        return RumSecurityScan.readWindow(data);
    }
  }

  // Read the windows since the cursor, store what they hold, move the cursor.
  @CaptureSpan()
  public static async scanSource(
    source: SecurityTelemetrySource,
    lease: SecurityProjectWorkLease = UNLIMITED_SECURITY_PROJECT_WORK_LEASE,
  ): Promise<SecurityTelemetryScanResult> {
    const projectId: ObjectID = source.projectId!;
    const kind: unknown = source.kind;

    if (!isSecurityTelemetryScannedKind(kind)) {
      throw new Error(
        `Telemetry source kind "${String(kind)}" is not one the telemetry scan reads.`,
      );
    }

    const plan: TelemetryScanPlan = TELEMETRY_SCAN_PLANS[kind];
    const now: Date = OneUptimeDate.getCurrentDate();
    const until: Date = addSeconds(now, -plan.settleInSeconds);
    const oldestAllowed: Date = OneUptimeDate.addRemoveHours(
      now,
      -TELEMETRY_SCAN_MAX_BACKLOG_IN_HOURS,
    );

    let cursor: Date = readCursor(source.cursor) || until;

    /*
     * A scan that stopped part way through a window goes on from the row
     * after the last one it read (#12358).
     */
    const previous: JSONObject = source.lastScanResult || {};
    let resumeAt: { after: ArrivalPlace | null; processed: number } =
      readPartialWindowPlace(previous, cursor);

    let skippedFrom: string = "";
    let skippedTo: string = "";

    if (OneUptimeDate.isBefore(cursor, oldestAllowed)) {
      skippedFrom = cursor.toISOString();
      skippedTo = oldestAllowed.toISOString();
      cursor = oldestAllowed;
      resumeAt = { after: null, processed: 0 };
    }

    const result: SecurityTelemetryScanResult = {
      recordsRead: 0,
      eventsFound: 0,
      bySignal: {},
      setAsideBySignal: {},
      windows: 0,
      skippedBacklog: Boolean(skippedFrom),
      skippedFrom,
      skippedTo,
      partialWindowStart: "",
      partialWindowProcessed: 0,
      partialWindowLastArrivedAt: "",
      partialWindowLastKeys: [],
      scannedFrom: cursor.toISOString(),
      scannedTo: cursor.toISOString(),
    };

    // What a budget or a rate refused of the traces since the last turn (#10431).
    if (kind === SecurityTelemetrySourceKind.Traces) {
      const refused: RefusedTelemetryRecord =
        await RefusedTelemetryReader.observe({
          projectId,
          signal: ProductType.Traces,
          lastScanResult: previous,
          now,
        });

      result.refusedTelemetry = refused.refusals;
      result.refusedTelemetryObservation = refused.observation;
    }

    let serviceMetadata: TelemetryServiceMetadata | null = null;
    let lastEventFoundAt: Date | null = null;
    let stopped: boolean = false;
    /*
     * A trace's requests for sensitive files are judged by what each app
     * answered in the last day too (#11036): the memory is read once, when
     * a page first needs it, and kept at the end.
     */
    const siteMemory: SensitiveFileSiteMemoryStore | undefined =
      kind === SecurityTelemetrySourceKind.Traces
        ? SensitiveFileSiteMemoryStore.forScan({
            projectId,
            scan: SensitiveFileMemoryScan.Traces,
            now,
          })
        : undefined;

    const hasWindowToRead: () => boolean = (): boolean => {
      return plan.wholeWindowsOnly
        ? !OneUptimeDate.isAfter(
            addSeconds(cursor, plan.windowInSeconds),
            until,
          )
        : OneUptimeDate.isBefore(cursor, until);
    };

    while (hasWindowToRead()) {
      const fullEnd: Date = addSeconds(cursor, plan.windowInSeconds);
      const windowEnd: Date = OneUptimeDate.isBefore(fullEnd, until)
        ? fullEnd
        : until;

      // The last of the window's rows read, and how many were.
      let after: ArrivalPlace | null = resumeAt.after;
      let processed: number = resumeAt.processed;
      /*
       * A place a scan from before #12358 kept as a count alone: the
       * window's first page passes over that many rows, once.
       */
      let offset: number = after ? 0 : processed;

      for (;;) {
        if (
          result.recordsRead >= TELEMETRY_SCAN_MAX_RECORDS_PER_RUN ||
          !lease.hasTimeLeft()
        ) {
          // Out of this scan's budget: the next goes on from this row.
          keepPartialWindowPlace(result, {
            windowStart: cursor,
            processed,
            after,
          });
          stopped = true;
          break;
        }

        const scanWindow: TelemetryScanWindow = {
          projectId,
          arrivedAfter: cursor,
          arrivedUntil: windowEnd,
          happenedAfter: OneUptimeDate.addRemoveMinutes(
            cursor,
            -plan.lateInMinutes,
          ),
        };
        const read: TelemetryWindowRead = await this.readWindow({
          kind,
          window: scanWindow,
          after,
          offset,
          pageSize: TELEMETRY_SCAN_PAGE_SIZE,
        });

        result.recordsRead += read.recordsRead;

        if (read.events.length > 0) {
          serviceMetadata =
            serviceMetadata ||
            (await OTelIngestService.telemetryServiceFromName({
              serviceName:
                getSecurityTelemetrySourceDefinition(kind).serviceName,
              projectId,
            }));

          const stored: Array<NormalizedSecurityEvent> = await this.storeEvents(
            {
              projectId,
              kind,
              events: read.events,
              serviceMetadata,
              siteMemory,
              window: scanWindow,
            },
          );

          let found: number = 0;

          for (const event of stored) {
            const signal: string = String(
              event.attributes[SECURITY_TELEMETRY_SIGNAL_ATTRIBUTE] || "",
            );

            // OneUptime's own work: kept and counted, but never found.
            if (isSetAsideSecurityTelemetrySignal(signal)) {
              result.setAsideBySignal[signal] =
                (result.setAsideBySignal[signal] || 0) + 1;
              continue;
            }

            result.bySignal[signal] = (result.bySignal[signal] || 0) + 1;
            found++;
          }

          result.eventsFound += found;

          if (found > 0) {
            lastEventFoundAt = now;
          }
        }

        processed += read.pageRows;
        offset = 0;

        if (!read.hasMore) {
          // The window is read to its end.
          break;
        }

        if (!read.last) {
          // A full page always ends at a row; without it the next would read this one again.
          throw new Error(
            `The ${kind} read of the window from ${cursor.toISOString()} came back full but did not say where it ended.`,
          );
        }

        after = read.last;

        if (!(await lease.keep())) {
          // Another scan may have the project now: stop at this row.
          keepPartialWindowPlace(result, {
            windowStart: cursor,
            processed,
            after,
          });
          stopped = true;
          break;
        }
      }

      if (stopped) {
        break;
      }

      cursor = windowEnd;
      resumeAt = { after: null, processed: 0 };
      result.windows += 1;
      result.scannedTo = cursor.toISOString();
    }

    if (result.skippedBacklog) {
      logger.warn(
        `SecurityTelemetryScanner: project ${projectId.toString()}'s ${kind} fell more than ${TELEMETRY_SCAN_MAX_BACKLOG_IN_HOURS} hours behind; what arrived between ${skippedFrom} and ${skippedTo} was not read.`,
      );
    }

    // What the scan learned of each app's answers, for the next (never throws).
    await siteMemory?.save();

    await SecurityTelemetrySourceService.updateOneById({
      id: source.id!,
      data: {
        cursor: cursor.toISOString(),
        lastScannedAt: now,
        lastError: null as unknown as string,
        lastScanResult: { ...result } as never,
        ...(lastEventFoundAt ? { lastEventFoundAt } : {}),
      },
      props: { isRoot: true },
    });

    return result;
  }

  /*
   * Store a read's events: prepared (a trace's are followed), each id once
   * - in the read, and against what the project already holds - enriched
   * with threat intel, then inserted. Returns the events stored.
   */
  public static async storeEvents(data: {
    projectId: ObjectID;
    kind: SecurityTelemetrySourceKind;
    events: Array<NormalizedSecurityEvent>;
    serviceMetadata: TelemetryServiceMetadata;
    // The trace scan's memory of what each app answered (#11036).
    siteMemory?: SensitiveFileSiteMemoryStore | undefined;
    // The window the events were read from (getTelemetryStoredTimeRange).
    window?: TelemetryScanWindow | undefined;
  }): Promise<Array<NormalizedSecurityEvent>> {
    let events: Array<NormalizedSecurityEvent> = data.events;

    if (data.kind === SecurityTelemetrySourceKind.Traces) {
      events = await TraceSecurityScan.prepareEvents({
        projectId: data.projectId,
        events,
        siteMemory: data.siteMemory,
      });
    }

    const seen: Set<string> = new Set();

    events = events.filter((event: NormalizedSecurityEvent): boolean => {
      if (!event.eventUid || seen.has(event.eventUid)) {
        return false;
      }

      seen.add(event.eventUid);
      return true;
    });

    if (events.length === 0) {
      return [];
    }

    const definition: SecurityTelemetrySourceDefinition =
      getSecurityTelemetrySourceDefinition(data.kind);

    const now: Date = OneUptimeDate.getCurrentDate();
    const existing: Set<string> =
      await SecurityEventDedupe.findExistingEventUids({
        projectId: data.projectId,
        vendorName: definition.vendorName,
        productName: definition.productName,
        ...SecurityEventDedupe.lookupOf(events, {
          now,
          alsoStoredBetween: (
            event: NormalizedSecurityEvent,
          ): StartAndEndTime | undefined => {
            return getTelemetryStoredTimeRange({
              kind: data.kind,
              event,
              window: data.window,
              now,
            });
          },
        }),
      });

    events = events.filter((event: NormalizedSecurityEvent): boolean => {
      return !existing.has(event.eventUid);
    });

    if (events.length === 0) {
      return [];
    }

    // Threat intel stamps its matches before the rows are built, as ingest does.
    await ThreatIntelEnricher.enrichNormalizedEvents({
      projectId: data.projectId,
      events,
    });

    const retentionDays: number = resolveTelemetryRetentionInDays({
      pillar: "securityEvents",
      serviceConfig: data.serviceMetadata.serviceRetentionConfig,
      serviceRetentionInDays: data.serviceMetadata.serviceRetentionInDays,
      projectConfig: data.serviceMetadata.projectRetentionConfig,
      projectRetentionInDays: data.serviceMetadata.projectRetentionInDays,
    });

    const rows: Array<JSONObject> = events.map(
      (normalized: NormalizedSecurityEvent): JSONObject => {
        return buildSecurityEventDbRow({
          normalized,
          projectId: data.projectId,
          serviceMetadata: data.serviceMetadata,
          retentionDays,
        });
      },
    );

    await SecurityEventService.insertJsonRows(rows);

    // Checked against the project's real-time detection rules as they land.
    await RealTimeDetections.screen({ projectId: data.projectId, rows });

    return events;
  }
}
