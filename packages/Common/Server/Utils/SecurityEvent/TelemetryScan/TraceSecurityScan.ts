import { ResponseJSON } from "@clickhouse/client";
import SecurityEvent from "../../../../Models/AnalyticsModels/SecurityEvent";
import InBetween from "../../../../Types/BaseDatabase/InBetween";
import Includes from "../../../../Types/BaseDatabase/Includes";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import NormalizedSecurityEvent from "../../../../Types/SecurityEvent/NormalizedSecurityEvent";
import {
  SECURITY_TELEMETRY_SIGNAL_ATTRIBUTE,
  SecurityTelemetrySignal,
  SecurityTelemetrySourceKind,
  getSecurityTelemetrySourceDefinition,
} from "../../../../Types/SecurityEvent/SecurityTelemetrySource";
import {
  NO_TRUSTED_PROXIES,
  TrustedProxies,
} from "../../../../Utils/SecurityEvent/ClientAddressTrust";
import {
  TRACE_SCAN_ATTRIBUTES_READ,
  TraceScanSpan,
  buildTraceSecurityEvents,
  markSsrfFetched,
  readMetadataCallOf,
} from "../../../../Utils/SecurityEvent/TelemetryScan/TraceSignals";
import {
  judgeSensitiveFileAnswers,
  keepSensitiveFileOutcomes,
} from "../../../../Utils/SecurityEvent/SensitiveFileAnswers";
import { Results } from "../../../Services/AnalyticsDatabaseService";
import SecurityEventService from "../../../Services/SecurityEventService";
import SpanService from "../../../Services/SpanService";
import logger from "../../Logger";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import SecurityRequestTrace from "../RequestTrace/SecurityRequestTrace";
import ScrubbedClientAddresses from "../ScrubbedClientAddresses";
import SecurityTrustedProxies from "../SecurityTrustedProxies";
import SensitiveFileSiteMemoryStore from "../SensitiveFileSiteMemoryStore";
import SecurityAddressVaultLookup from "../AddressVault/SecurityAddressVaultLookup";
import SecurityUserVaultLookup from "../UserVault/SecurityUserVaultLookup";
import {
  TRACE_SCAN_ORDER_COLUMNS,
  TelemetryScanWindow,
  buildTraceCandidatesStatement,
} from "./TelemetryScanStatements";
import {
  readRowBoolean,
  readRowDate,
  readRowMap,
  readRowNumber,
  readRowText,
} from "./TelemetryScanRows";
import {
  TelemetryPageRequest,
  TelemetryWindowRead,
} from "./TelemetryScanTypes";
import { readPageEnd } from "../ArrivalPaging";

/*
 * "Your OneUptime data" - traces: a window of arrived spans read for the
 * attacks they record (Utils/SecurityEvent/TelemetryScan/TraceSignals.ts),
 * a page at a time.
 *
 * Before the events of a page are stored (prepareEvents):
 *
 *   - a request "Your logs" already reported - the app logged the attack,
 *     and the log scan, which settles sooner, made it an event - is left to
 *     that event, so one request is one event;
 *   - a request for a file that holds secrets that the app answered, its
 *     span saying nothing of what was sent, is decided by what the app
 *     answered the page's other requests - its own page, or the file - and,
 *     for a day, the scan's pages and scans before it (#11036), or is no
 *     event (#10912, SensitiveFileAnswers);
 *   - a forgery toward cloud metadata is told whether the app then called
 *     that address, from the client spans of its trace;
 *   - each request is followed into its trace (RequestTrace/
 *     SecurityRequestTrace.ts), so it is stored knowing whether it reached
 *     the database, threw, or was turned away;
 *   - a request whose client address a Hash rule hid names the address
 *     behind its token, when Security Events' address vault holds it
 *     (AddressVault/SecurityAddressVaultLookup.ts, #10395);
 *   - a request or an AI call whose user a Hash rule hid names the user
 *     behind its token, when Security Events' user vault holds it
 *     (UserVault/SecurityUserVaultLookup.ts, #10632);
 *   - a request whose client address is still hidden names the project's
 *     rule that hid it (ScrubbedClientAddresses, #10397).
 *
 * Each span's events are read with the proxies the project trusts
 * (SecurityTrustedProxies, #10416): a client address one of them forwarded
 * is the event's, one the request only claims is kept as a claim.
 *
 * Each of those reads is bounded and failure-tolerant: one that fails is
 * logged and the events are stored as the spans said them.
 */

// How far around a page's spans its follow-up reads look.
export const TRACE_FOLLOW_UP_WINDOW_IN_MINUTES: number = 60;

// The most traces one page's follow-up reads ask about.
export const MAX_TRACES_CHECKED_PER_PAGE: number = 500;

// The most spans of one trace the forgery check reads.
export const MAX_SPANS_READ_PER_FORGERY: number = 100;

export function toTraceScanSpan(row: JSONObject): TraceScanSpan {
  return {
    traceId: readRowText(row["traceId"]),
    spanId: readRowText(row["spanId"]),
    parentSpanId: readRowText(row["parentSpanId"]),
    sessionId: readRowText(row["sessionId"]),
    name: readRowText(row["name"]),
    kind: readRowText(row["kind"]),
    // Stored in nanoseconds, read as a quoted 64-bit integer.
    durationMs: readRowNumber(row["durationUnixNano"]) / 1_000_000,
    startTime: readRowDate(row["startTime"]) || new Date(0),
    serviceId: readRowText(row["primaryEntityId"]),
    serviceType: readRowText(row["primaryEntityType"]),
    isLlmSpan: readRowBoolean(row["isLlmSpan"]),
    llmUserMessagePreview: readRowText(row["llmUserMessagePreview"]),
    llmUserId: readRowText(row["llmUserId"]),
    llmSystem: readRowText(row["llmSystem"]),
    llmRequestModel: readRowText(row["llmRequestModel"]),
    llmOperation: readRowText(row["llmOperation"]),
    attributes: readRowMap(row["attributes"]),
  };
}

function signalOf(event: NormalizedSecurityEvent): string {
  return String(event.attributes[SECURITY_TELEMETRY_SIGNAL_ATTRIBUTE] || "");
}

function uniqueTraceIds(
  events: Array<NormalizedSecurityEvent>,
  limit: number,
): Array<string> {
  const ids: Array<string> = [];

  for (const event of events) {
    const id: string = (event.traceId || "").trim();

    if (id && !ids.includes(id)) {
      ids.push(id);
    }

    if (ids.length >= limit) {
      break;
    }
  }

  return ids;
}

function timeRangeOf(
  events: Array<NormalizedSecurityEvent>,
  marginInMinutes: number,
): { from: Date; to: Date } | null {
  const times: Array<number> = events
    .map((event: NormalizedSecurityEvent): number => {
      return event.time instanceof Date ? event.time.getTime() : NaN;
    })
    .filter((time: number): boolean => {
      return Number.isFinite(time);
    });

  if (times.length === 0) {
    return null;
  }

  const margin: number = marginInMinutes * 60 * 1000;

  return {
    from: new Date(Math.min(...times) - margin),
    to: new Date(Math.max(...times) + margin),
  };
}

export default class TraceSecurityScan {
  @CaptureSpan()
  public static async readWindow(
    data: TelemetryPageRequest & { window: TelemetryScanWindow },
  ): Promise<TelemetryWindowRead> {
    const result: Results = await SpanService.executeQuery(
      buildTraceCandidatesStatement({
        ...data.window,
        limit: data.pageSize,
        after: data.after,
        offset: data.offset,
      }),
    );
    const response: ResponseJSON<JSONObject> = await result.json<JSONObject>();
    const rows: Array<JSONObject> = (response.data || []) as Array<JSONObject>;

    const events: Array<NormalizedSecurityEvent> = [];

    /*
     * An attack is blamed on an address its sender could not have written:
     * the connection's own, or one a proxy the project trusts forwarded
     * (#10416).
     */
    const trustedProxies: TrustedProxies =
      rows.length > 0
        ? await SecurityTrustedProxies.getForProject(data.window.projectId)
        : NO_TRUSTED_PROXIES;

    for (const row of rows) {
      events.push(
        ...buildTraceSecurityEvents(toTraceScanSpan(row), { trustedProxies }),
      );
    }

    const hasMore: boolean = rows.length >= data.pageSize;

    return {
      events,
      recordsRead: rows.length,
      pageRows: rows.length,
      hasMore,
      // Where the next page starts (#12358): only a full page has one.
      last: hasMore
        ? readPageEnd(rows, TRACE_SCAN_ORDER_COLUMNS, "span")
        : null,
    };
  }

  @CaptureSpan()
  public static async prepareEvents(data: {
    projectId: ObjectID;
    events: Array<NormalizedSecurityEvent>;
    // The scan's memory of what each app answered (#11036); the page alone without it.
    siteMemory?: SensitiveFileSiteMemoryStore | undefined;
  }): Promise<Array<NormalizedSecurityEvent>> {
    /*
     * A request for a file that holds secrets whose span says nothing of
     * what was sent is decided by what the app answered the page's other
     * requests (#10912) and, for a day, the pages and scans before it
     * (#11036), or is no event (SensitiveFileAnswers).
     */
    const unjudged: Array<NormalizedSecurityEvent> =
      await this.leaveRequestsToTheirLogs(data);
    const events: Array<NormalizedSecurityEvent> = data.siteMemory
      ? await data.siteMemory.judge(unjudged)
      : judgeSensitiveFileAnswers(unjudged);

    await this.markFetchedForgeries({ projectId: data.projectId, events });

    await SecurityRequestTrace.followEvents({
      projectId: data.projectId,
      events: events.filter((event: NormalizedSecurityEvent): boolean => {
        return signalOf(event) === SecurityTelemetrySignal.WebAttack;
      }),
    });

    // A probe of a secret file the app answered with its own page reached nothing (#10912).
    keepSensitiveFileOutcomes(events);

    /*
     * A client address a Hash rule hid names the address behind its token
     * (#10395), before the rule that hid an address still hidden is named.
     */
    await SecurityAddressVaultLookup.nameHashedAddresses({
      projectId: data.projectId,
      events,
    });

    // A user a Hash rule hid names the user behind its token (#10632).
    await SecurityUserVaultLookup.nameHashedUsers({
      projectId: data.projectId,
      events,
    });

    await ScrubbedClientAddresses.nameScrubRules({
      projectId: data.projectId,
      events,
    });

    return events;
  }

  /*
   * The attacks whose request "Your logs" already made an event of: one
   * request is one event, and the log's says what the app wrote about it.
   */
  public static async leaveRequestsToTheirLogs(data: {
    projectId: ObjectID;
    events: Array<NormalizedSecurityEvent>;
  }): Promise<Array<NormalizedSecurityEvent>> {
    const attacks: Array<NormalizedSecurityEvent> = data.events.filter(
      (event: NormalizedSecurityEvent): boolean => {
        return (
          signalOf(event) === SecurityTelemetrySignal.WebAttack &&
          Boolean(event.traceId)
        );
      },
    );

    const range: { from: Date; to: Date } | null = timeRangeOf(
      attacks,
      TRACE_FOLLOW_UP_WINDOW_IN_MINUTES,
    );

    if (attacks.length === 0 || !range) {
      return data.events;
    }

    const tracesProduct: string = getSecurityTelemetrySourceDefinition(
      SecurityTelemetrySourceKind.Traces,
    ).productName;

    let reported: Array<SecurityEvent>;

    try {
      reported = await SecurityEventService.findBy({
        query: {
          projectId: data.projectId,
          traceId: new Includes(
            uniqueTraceIds(attacks, MAX_TRACES_CHECKED_PER_PAGE),
          ),
          time: new InBetween(range.from, range.to),
        },
        select: { traceId: true, className: true, productName: true },
        skip: 0,
        limit: MAX_TRACES_CHECKED_PER_PAGE * 4,
        props: { isRoot: true },
      });
    } catch (error) {
      logger.warn(
        `TraceSecurityScan: could not check which requests of project ${data.projectId.toString()} its logs already reported; each is stored from its span.`,
      );
      logger.warn(error);
      return data.events;
    }

    const covered: Set<string> = new Set();

    for (const event of reported) {
      if (
        event.traceId &&
        event.className === "HTTP Activity" &&
        event.productName !== tracesProduct
      ) {
        covered.add(event.traceId);
      }
    }

    return data.events.filter((event: NormalizedSecurityEvent): boolean => {
      return !(
        signalOf(event) === SecurityTelemetrySignal.WebAttack &&
        covered.has(event.traceId || "")
      );
    });
  }

  // Each forgery whose trace shows the app calling a metadata address worked.
  public static async markFetchedForgeries(data: {
    projectId: ObjectID;
    events: Array<NormalizedSecurityEvent>;
  }): Promise<void> {
    const forgeries: Array<NormalizedSecurityEvent> = data.events.filter(
      (event: NormalizedSecurityEvent): boolean => {
        return (
          signalOf(event) ===
            SecurityTelemetrySignal.ServerSideRequestForgery &&
          Boolean(event.traceId)
        );
      },
    );

    const range: { from: Date; to: Date } | null = timeRangeOf(
      forgeries,
      TRACE_FOLLOW_UP_WINDOW_IN_MINUTES,
    );

    if (forgeries.length === 0 || !range) {
      return;
    }

    const traceIds: Array<string> = uniqueTraceIds(
      forgeries,
      MAX_TRACES_CHECKED_PER_PAGE,
    );

    let rows: Array<JSONObject>;

    try {
      rows = await SpanService.findSpansOfTraces({
        projectId: data.projectId,
        traceIds,
        startedAfter: range.from,
        startedBefore: range.to,
        attributeKeys: [...TRACE_SCAN_ATTRIBUTES_READ],
        limitPerTrace: MAX_SPANS_READ_PER_FORGERY,
        limit: MAX_SPANS_READ_PER_FORGERY * traceIds.length,
      });
    } catch (error) {
      logger.warn(
        `TraceSecurityScan: could not read the traces of project ${data.projectId.toString()}'s forgery attempts; each is stored as attempted.`,
      );
      logger.warn(error);
      return;
    }

    const calls: Map<string, string> = new Map();

    for (const row of rows) {
      const span: TraceScanSpan = toTraceScanSpan(row);
      const called: string = readMetadataCallOf(span);

      if (called && span.traceId && !calls.has(span.traceId)) {
        calls.set(span.traceId, called);
      }
    }

    for (const event of forgeries) {
      const called: string | undefined = calls.get(event.traceId || "");

      if (called) {
        markSsrfFetched(event, called);
      }
    }
  }
}
