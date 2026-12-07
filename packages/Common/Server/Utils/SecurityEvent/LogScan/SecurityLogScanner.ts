import SecurityLogSource from "../../../../Models/DatabaseModels/SecurityLogSource";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject, JSONValue } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import NormalizedSecurityEvent from "../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import { resolveTelemetryRetentionInDays } from "../../../../Types/Telemetry/TelemetryRetentionConfig";
import { readClickhouseDate } from "../../../../Utils/SecurityEvent/Destinations/SecurityEventRecord";
import SecurityLogParser from "../../../../Utils/SecurityEvent/LogParsers/SecurityLogParser";
import {
  judgeSensitiveFileAnswers,
  keepSensitiveFileOutcomes,
} from "../../../../Utils/SecurityEvent/SensitiveFileAnswers";
import SecurityLogFormat, {
  SECURITY_LOG_FORMAT_ATTRIBUTE,
  readLastFoundAtByFormat,
} from "../../../../Types/SecurityEvent/SecurityLogFormat";
import LogService, {
  SECURITY_LOG_SCAN_ORDER_COLUMNS,
} from "../../../Services/LogService";
import OTelIngestService, {
  TelemetryServiceMetadata,
} from "../../../Services/OpenTelemetryIngestService";
import SecurityEventService from "../../../Services/SecurityEventService";
import RealTimeDetections from "../RealTime/RealTimeDetections";
import SecurityLogSourceService from "../../../Services/SecurityLogSourceService";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import ConnectorErrorMessage from "../ConnectorErrorMessage";
import { buildSecurityEventDbRow } from "../SecurityEventRow";
import SecurityProjectWork, {
  SecurityProjectWorkDefinition,
  SecurityProjectWorkLease,
  UNLIMITED_SECURITY_PROJECT_WORK_LEASE,
} from "../SecurityProjectWork";
import ThreatIntelEnricher from "../ThreatIntel/ThreatIntelEnricher";
import SecurityRequestTrace from "../RequestTrace/SecurityRequestTrace";
import ScrubbedClientAddresses from "../ScrubbedClientAddresses";
import SecurityTrustedProxies from "../SecurityTrustedProxies";
import {
  NO_TRUSTED_PROXIES,
  TrustedProxies,
} from "../../../../Utils/SecurityEvent/ClientAddressTrust";
import SecurityAddressVaultLookup from "../AddressVault/SecurityAddressVaultLookup";
import SecurityUserVaultLookup from "../UserVault/SecurityUserVaultLookup";
import SecurityEventStoreOnce, {
  SharedRecordGroup,
} from "../SecurityEventStoreOnce";
import SensitiveFileSiteMemoryStore, {
  SensitiveFileMemoryScan,
} from "../SensitiveFileSiteMemoryStore";
import OpenStackAuditJoin from "./OpenStackAuditJoin";
import OneUptimeAwsSessions from "../../CloudConnection/Aws/OneUptimeAwsSessions";
import SecurityLogCases, {
  LOG_THREATS_PER_SCAN_LIMIT,
  SecurityLogThreatsResult,
} from "../../SecurityCase/SecurityLogCases";
import RefusedTelemetryReader from "../RefusedTelemetryReader";
import {
  ArrivalPlace,
  PartialWindowPlace,
  keepPartialWindowPlace,
  readPageEnd,
  readPartialWindowPlace,
} from "../ArrivalPaging";
import {
  SecurityProjectWatermark,
  SecurityProjectsStatement,
  buildLogScanProjectsStatement,
  projectsWithTurnsDue,
  readWatermarks,
} from "../SecurityProjectReads";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import ProductType from "../../../../Types/MeteredPlan/ProductType";
import {
  RefusedTelemetry,
  RefusedTelemetryObservation,
  RefusedTelemetryRecord,
} from "../../../../Utils/SecurityEvent/RefusedTelemetry";

/*
 * "Your logs" (SecurityLogSource): every minute, for each project that
 * turned it on, read the logs that arrived since the last scan, keep the
 * lines that hold a security record (SecurityLogParser) and store each
 * record as a security event - so the detection rules run on data the
 * project already sends.
 *
 * Logs are read by when they ARRIVED (createdAt), a window at a time, so a
 * log that was written a while before it reached OneUptime is still read
 * once; the window waits LOG_SCAN_SETTLE_IN_SECONDS so the logs of its last
 * seconds have landed, and is read in a fixed order, so the same window
 * reads the same way again. Only lines that hold a security record's words
 * leave the database (SECURITY_LOG_PREFILTER).
 *
 * Every candidate line is read, a page at a time, each page from the line
 * after the last one the page before read - never from an offset into the
 * window, which read the whole window up to it again (#12358). A scan reads
 * at most LOG_SCAN_MAX_LINES_PER_RUN of them, for as long as its turn has
 * time: one that stops part way through a window keeps its place there -
 * the window, how many of its lines it had read and the last of them - and
 * the next scan goes on from the line after. A project that fell more than
 * LOG_SCAN_MAX_BACKLOG_IN_HOURS behind (the scan was off, the workers were
 * down) starts again from there, and its result says which logs it skipped.
 *
 * The events keep the time the log line was written. They are attributed
 * to one "OneUptime Logs" service per project - as detections are to
 * "OneUptime Detections" - and each names the log record it came from and,
 * when the line was written inside a traced request, that request's trace,
 * span and session - followed into the trace before the event is stored
 * (RequestTrace/SecurityRequestTrace.ts), so it is stored knowing what the
 * app answered and how far an attack got.
 *
 * A threat a security product wrote in the logs - a firewall's or an
 * IDS's, in CEF, LEEF or its vendor's own syslog - opens a case as a
 * connected product's alert does, from Your logs' Open Cases From Severity
 * (SecurityCase/SecurityLogCases.ts).
 *
 * A record another way brings in too - a Microsoft Entra ID sign-in its
 * connection reads, a cloud audit record a connected cloud account's
 * Cloud audit logs read - is stored once, whichever way reads it first
 * (SecurityEventStoreOnce).
 *
 * The work is spread by project (SecurityProjectWork): the cron queues one
 * turn for each project that turned the scan on.
 */

export const SECURITY_LOGS_SERVICE_NAME: string = "OneUptime Logs";

/*
 * The events a scan stored - the ones another way had not stored first
 * (SecurityEventStoreOnce) - and the rows they were stored as: a threat's
 * detection keeps its own (#9619).
 */
export interface SecurityLogStoredEvents {
  events: Array<NormalizedSecurityEvent>;
  rows: Array<JSONObject>;
}

export const SECURITY_LOG_SCAN_PROJECT_WORK: SecurityProjectWorkDefinition = {
  jobName: "SecurityEvents:ScanProjectLogs",
  key: "security-log-scan",
  maxConcurrentProjects: 8,
};

// Logs younger than this wait for the next scan, so a window is complete.
export const LOG_SCAN_SETTLE_IN_SECONDS: number = 15;
// The longest window one read covers.
export const LOG_SCAN_WINDOW_IN_SECONDS: number = 5 * 60;
// Candidate lines one query reads.
export const LOG_SCAN_PAGE_SIZE: number = 1000;
/*
 * The most candidate lines one scan reads. A scan that reaches it part way
 * through a window stops there, and the next goes on from the line after.
 */
export const LOG_SCAN_MAX_LINES_PER_RUN: number = 50000;
/*
 * A scan that fell further behind than this starts again from here, and its
 * result names the logs it skipped.
 */
export const LOG_SCAN_MAX_BACKLOG_IN_HOURS: number = 24;
// Logs written this long before they arrived are not read.
export const LOG_SCAN_LATE_LOG_WINDOW_IN_MINUTES: number = 60;

/*
 * Where a scan that reached its budget part way through a window stopped
 * (PartialWindowPlace): the window, how many of its candidate lines were
 * read, and the last of them, after which the next scan goes on. Empty
 * when the scan reached the present.
 */
export interface SecurityLogScanResult extends PartialWindowPlace {
  logsRead: number;
  eventsFound: number;
  // Events found, by SecurityLogFormat.
  byFormat: Record<string, number>;
  /*
   * When a security event of each kind was last found, this scan or an
   * earlier one (format -> ISO time): what Connections shows each kind's
   * health by - found lately, found before, or never.
   */
  lastFoundAtByFormat: Record<string, string>;
  windows: number;
  // Cases the threats security products wrote in the logs opened.
  casesOpened: number;
  /*
   * The scan had fallen too far behind and skipped ahead: the logs that
   * arrived between skippedFrom and skippedTo were not read.
   */
  skippedBacklog: boolean;
  skippedFrom: string;
  skippedTo: string;
  scannedFrom: string;
  scannedTo: string;
  /*
   * The stretches in which an ingestion budget or rate refused this
   * project's logs (#10431), kept from scan to scan for as long as a
   * retrohunt can ask about them, and the budget counters they were last
   * read with (Utils/SecurityEvent/RefusedTelemetry).
   */
  refusedTelemetry: Array<RefusedTelemetry>;
  refusedTelemetryObservation: RefusedTelemetryObservation | null;
}

function readCursor(value: string | undefined): Date | null {
  if (!value) {
    return null;
  }

  const date: Date = new Date(value);

  return Number.isNaN(date.getTime()) ? null : date;
}

function readAttributes(value: JSONValue | undefined): JSONObject {
  return value && typeof value === "object" && !Array.isArray(value)
    ? (value as JSONObject)
    : {};
}

function readText(value: JSONValue | undefined): string | undefined {
  return typeof value === "string" && value ? value : undefined;
}

export default class SecurityLogScanner {
  /*
   * The cron's half: the projects with an enabled source, in one read, and
   * those with logs that arrived after what their scans read through put
   * in line (#12148) - or whose last scan is a few minutes old. Returns how
   * many projects were put in line.
   */
  @CaptureSpan()
  public static async enqueueProjectsWithEnabledSources(
    now: Date = OneUptimeDate.getCurrentDate(),
  ): Promise<number> {
    const statement: SecurityProjectsStatement =
      buildLogScanProjectsStatement();
    const watermarks: Array<SecurityProjectWatermark> = readWatermarks(
      await SecurityLogSourceService.getRepository().manager.query(
        statement.sql,
        statement.params,
      ),
    );

    return SecurityProjectWork.enqueueProjects(
      SECURITY_LOG_SCAN_PROJECT_WORK,
      await projectsWithTurnsDue({
        watermarks,
        tableOf: (): string => {
          return AnalyticsTableName.Log;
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
    const sources: Array<SecurityLogSource> =
      await SecurityLogSourceService.findAllBy({
        query: { projectId, isEnabled: true },
        select: {
          _id: true,
          projectId: true,
          cursor: true,
          lastScanResult: true,
          caseMinimumSeverity: true,
        },
        sort: { _id: SortOrder.Ascending },
        props: { isRoot: true },
      });

    for (const source of sources) {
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
    source: SecurityLogSource,
    lease: SecurityProjectWorkLease,
  ): Promise<void> {
    if (!source.projectId || !source.id) {
      return;
    }

    try {
      await this.scanSource(source, lease);
    } catch (error) {
      logger.error(
        `SecurityLogScanner: scan of project ${source.projectId.toString()} failed:`,
      );
      logger.error(error);

      const sourceId: ObjectID = source.id;

      await ConnectorErrorMessage.recordFailure({
        label: `SecurityLogScanner: project ${source.projectId.toString()}`,
        write: async (): Promise<void> => {
          await SecurityLogSourceService.updateOneById({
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

  // Read the windows since the cursor, store what they hold, move the cursor.
  @CaptureSpan()
  public static async scanSource(
    source: SecurityLogSource,
    lease: SecurityProjectWorkLease = UNLIMITED_SECURITY_PROJECT_WORK_LEASE,
  ): Promise<SecurityLogScanResult> {
    const projectId: ObjectID = source.projectId!;
    const now: Date = OneUptimeDate.getCurrentDate();
    const until: Date = OneUptimeDate.addRemoveSeconds(
      now,
      -LOG_SCAN_SETTLE_IN_SECONDS,
    );
    const oldestAllowed: Date = OneUptimeDate.addRemoveHours(
      now,
      -LOG_SCAN_MAX_BACKLOG_IN_HOURS,
    );

    let cursor: Date = readCursor(source.cursor) || until;

    /*
     * A scan that stopped part way through a window goes on from the line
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

    // When each kind was last found, carried from the scans before.
    const lastFoundAtByFormat: Record<string, string> = {};
    const previousFoundAt: Partial<Record<SecurityLogFormat, Date>> =
      readLastFoundAtByFormat(previous);

    for (const format of Object.keys(
      previousFoundAt,
    ) as Array<SecurityLogFormat>) {
      lastFoundAtByFormat[format] = previousFoundAt[format]!.toISOString();
    }

    // What a budget or a rate refused of the logs since the last turn (#10431).
    const refused: RefusedTelemetryRecord =
      await RefusedTelemetryReader.observe({
        projectId,
        signal: ProductType.Logs,
        lastScanResult: previous,
        now,
      });

    const result: SecurityLogScanResult = {
      logsRead: 0,
      eventsFound: 0,
      byFormat: {},
      lastFoundAtByFormat,
      windows: 0,
      casesOpened: 0,
      skippedBacklog: Boolean(skippedFrom),
      skippedFrom,
      skippedTo,
      partialWindowStart: "",
      partialWindowProcessed: 0,
      partialWindowLastArrivedAt: "",
      partialWindowLastKeys: [],
      scannedFrom: cursor.toISOString(),
      scannedTo: cursor.toISOString(),
      refusedTelemetry: refused.refusals,
      refusedTelemetryObservation: refused.observation,
    };

    let serviceMetadata: TelemetryServiceMetadata | null = null;
    let lastEventFoundAt: Date | null = null;
    let stopped: boolean = false;
    // What is left of this scan's threats the case queue takes.
    let threatDetectionsLeft: number = LOG_THREATS_PER_SCAN_LIMIT;
    /*
     * What each site answered the requests for sensitive files of the last
     * day (#11036): read once, when a page first needs it, and kept at the
     * end with what this scan's pages added.
     */
    const siteMemory: SensitiveFileSiteMemoryStore =
      SensitiveFileSiteMemoryStore.forScan({
        projectId,
        scan: SensitiveFileMemoryScan.Logs,
        now,
      });

    while (OneUptimeDate.isBefore(cursor, until)) {
      const windowEnd: Date = OneUptimeDate.isBefore(
        OneUptimeDate.addRemoveSeconds(cursor, LOG_SCAN_WINDOW_IN_SECONDS),
        until,
      )
        ? OneUptimeDate.addRemoveSeconds(cursor, LOG_SCAN_WINDOW_IN_SECONDS)
        : until;

      // The last of the window's lines read, and how many were.
      let after: ArrivalPlace | null = resumeAt.after;
      let processed: number = resumeAt.processed;
      /*
       * A place a scan from before #12358 kept as a count alone: the
       * window's first page passes over that many lines, once.
       */
      let offset: number = after ? 0 : processed;

      for (;;) {
        if (
          result.logsRead >= LOG_SCAN_MAX_LINES_PER_RUN ||
          !lease.hasTimeLeft()
        ) {
          // Out of this scan's budget: the next goes on from this line.
          keepPartialWindowPlace(result, {
            windowStart: cursor,
            processed,
            after,
          });
          stopped = true;
          break;
        }

        const rows: Array<JSONObject> =
          await LogService.findSecurityLogCandidates({
            projectId,
            arrivedAfter: cursor,
            arrivedUntil: windowEnd,
            happenedAfter: OneUptimeDate.addRemoveMinutes(
              cursor,
              -LOG_SCAN_LATE_LOG_WINDOW_IN_MINUTES,
            ),
            limit: LOG_SCAN_PAGE_SIZE,
            after,
            offset,
          });

        result.logsRead += rows.length;

        const events: Array<NormalizedSecurityEvent> = [];

        /*
         * A request's attack is blamed on an address its sender could not
         * have written: one a proxy the project trusts forwarded, or the
         * connection's own (#10416).
         */
        const trustedProxies: TrustedProxies =
          rows.length > 0
            ? await SecurityTrustedProxies.getForProject(projectId)
            : NO_TRUSTED_PROXIES;

        for (const row of rows) {
          events.push(
            ...SecurityLogParser.parse({
              trustedProxies,
              body: typeof row["body"] === "string" ? row["body"] : "",
              attributes: readAttributes(row["attributes"]),
              time: readClickhouseDate(row["time"]) || now,
              logId: typeof row["_id"] === "string" ? row["_id"] : undefined,
              /*
               * The record the log was sent under (a Service, a Host, a
               * Kubernetes cluster...), so each event is connected to it
               * exactly, whatever names it carries.
               */
              resourceId:
                typeof row["primaryEntityId"] === "string"
                  ? row["primaryEntityId"]
                  : undefined,
              resourceType:
                typeof row["primaryEntityType"] === "string"
                  ? row["primaryEntityType"]
                  : undefined,
              /*
               * The request the line was written in, so each event links
               * to its trace, its exception and its session - and can be
               * followed (storeEvents).
               */
              traceId: readText(row["traceId"]),
              spanId: readText(row["spanId"]),
              sessionId: readText(row["sessionId"]),
            }),
          );
        }

        if (events.length > 0) {
          serviceMetadata =
            serviceMetadata ||
            (await OTelIngestService.telemetryServiceFromName({
              serviceName: SECURITY_LOGS_SERVICE_NAME,
              projectId,
            }));

          const storedEvents: SecurityLogStoredEvents = await this.storeEvents({
            projectId,
            events,
            serviceMetadata,
            siteMemory,
          });
          const stored: Array<NormalizedSecurityEvent> = storedEvents.events;

          for (const event of stored) {
            const format: string = String(
              event.attributes[SECURITY_LOG_FORMAT_ATTRIBUTE] || "",
            );
            result.byFormat[format] = (result.byFormat[format] || 0) + 1;
            result.lastFoundAtByFormat[format] = now.toISOString();
          }

          result.eventsFound += stored.length;

          if (stored.length > 0) {
            lastEventFoundAt = now;

            // What a security product found opens a case, as its alert through a connection does.
            const threats: SecurityLogThreatsResult =
              await SecurityLogCases.recordThreats({
                projectId,
                caseMinimumSeverity: source.caseMinimumSeverity,
                events: stored,
                rows: storedEvents.rows,
                limit: threatDetectionsLeft,
              });

            threatDetectionsLeft -= threats.detections;
            result.casesOpened += threats.casesOpened;
          }
        }

        processed += rows.length;
        offset = 0;

        if (rows.length < LOG_SCAN_PAGE_SIZE) {
          // The window is read to its end.
          break;
        }

        // Where the next page starts: after the last line of this one.
        after = readPageEnd(rows, SECURITY_LOG_SCAN_ORDER_COLUMNS, "log line");

        if (!(await lease.keep())) {
          // Another scan may have the project now: stop at this line.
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
        `SecurityLogScanner: project ${projectId.toString()} fell more than ${LOG_SCAN_MAX_BACKLOG_IN_HOURS} hours behind; the logs that arrived between ${skippedFrom} and ${skippedTo} were not read.`,
      );
    }

    // What the scan learned of each site, for the next (never throws).
    await siteMemory.save();

    await SecurityLogSourceService.updateOneById({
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
   * Store a read's events, and return the ones stored: all of them but the
   * records another way stored already (SecurityEventStoreOnce).
   */
  public static async storeEvents(data: {
    projectId: ObjectID;
    events: Array<NormalizedSecurityEvent>;
    serviceMetadata: TelemetryServiceMetadata;
    // The scan's memory of what each site answered (#11036); the page alone without it.
    siteMemory?: SensitiveFileSiteMemoryStore | undefined;
  }): Promise<SecurityLogStoredEvents> {
    /*
     * A request for a file that holds secrets that the site answered with
     * what no record says - the file, or the site's own page - is decided
     * by what the same site answered the page's other requests (#10912) and,
     * for a day, the pages and scans before it (#11036), or is no event
     * (SensitiveFileAnswers).
     */
    const events: Array<NormalizedSecurityEvent> = data.siteMemory
      ? await data.siteMemory.judge(data.events)
      : judgeSensitiveFileAnswers(data.events);

    if (events.length === 0) {
      return { events: [], rows: [] };
    }

    /*
     * A CloudTrail call OneUptime's own session made - Data Security's
     * reads of the account - is marked as OneUptime's own (#10427), so the
     * rules that should leave it out can.
     */
    await OneUptimeAwsSessions.markSecurityEvents({
      projectId: data.projectId.toString(),
      events,
    });

    // An OpenStack event says which project by ID: this names it, as a case will.
    await OpenStackAuditJoin.enrichEvents({
      projectId: data.projectId,
      events,
    });

    /*
     * Each event made from a line written inside a traced request is
     * followed into that request first: the trace says who sent it, what
     * the app answered and how far an attack got - and an address found
     * there is then matched against threat intel like any other.
     */
    await SecurityRequestTrace.followEvents({
      projectId: data.projectId,
      events,
    });

    /*
     * A request for a secret file the site answered with its own page found
     * nothing, however the trace read its status (#10912).
     */
    keepSensitiveFileOutcomes(events);

    /*
     * An address a Hash rule hid - the field a format reads the source or
     * the destination from (#10419), or the trace a line was followed into -
     * names the address behind its token, when Security Events' address
     * vault holds it (#10395): every token of the page, of every format, in
     * one lookup.
     */
    await SecurityAddressVaultLookup.nameHashedAddresses({
      projectId: data.projectId,
      events,
    });

    /*
     * A user a Hash rule hid - where a format reads who acted or who was
     * acted on, or the user of the trace a line was followed into - names
     * the user behind its token, when Security Events' user vault holds it
     * (#10632): every token of the page in one lookup.
     */
    await SecurityUserVaultLookup.nameHashedUsers({
      projectId: data.projectId,
      events,
    });

    /*
     * An address a scrub rule hid that is still hidden names the project's
     * rule that did (#10397).
     */
    await ScrubbedClientAddresses.nameScrubRules({
      projectId: data.projectId,
      events,
    });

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

    const toRow: (normalized: NormalizedSecurityEvent) => JSONObject = (
      normalized: NormalizedSecurityEvent,
    ): JSONObject => {
      return buildSecurityEventDbRow({
        normalized,
        projectId: data.projectId,
        serviceMetadata: data.serviceMetadata,
        retentionDays,
      });
    };

    const split: {
      shared: Array<SharedRecordGroup>;
      rest: Array<NormalizedSecurityEvent>;
    } = SecurityEventStoreOnce.split(events);
    const stored: Array<NormalizedSecurityEvent> = [...split.rest];
    const rows: Array<JSONObject> = split.rest.map(toRow);

    if (rows.length > 0) {
      await SecurityEventService.insertJsonRows(rows);
    }

    for (const group of split.shared) {
      stored.push(
        ...(await SecurityEventStoreOnce.storeNew({
          projectId: data.projectId,
          group,
          insert: async (
            groupEvents: Array<NormalizedSecurityEvent>,
          ): Promise<void> => {
            const groupRows: Array<JSONObject> = groupEvents.map(toRow);

            // Seen by the next way to look, before the lock is released.
            await SecurityEventService.insertJsonRows(groupRows, {
              clickhouseSettings: {
                async_insert: 0,
                insert_distributed_sync: 1,
              },
            });
            rows.push(...groupRows);
          },
        })),
      );
    }

    // Checked against the project's real-time detection rules as they land.
    if (rows.length > 0) {
      await RealTimeDetections.screen({ projectId: data.projectId, rows });
    }

    return { events: stored, rows };
  }
}
