import AggregateModel from "Common/Types/BaseDatabase/AggregatedModel";
import OneUptimeDate from "Common/Types/Date";
import { EMPTY_VALUE_MARK } from "Common/Types/EmptyValueMark";
import NetworkPathTrace, {
  TraceRouteHop,
} from "Common/Types/Monitor/NetworkMonitor/NetworkPathTrace";
import { NetworkTopologyNode } from "Common/Types/Monitor/SnmpMonitor/NetworkTopology";
import { NetworkDeviceDiagnosticPingResult } from "Common/Types/NetworkDevice/NetworkDeviceDiagnosticResult";
import NetworkDeviceDiagnosticType from "Common/Types/NetworkDevice/NetworkDeviceDiagnosticType";
import { formatReaderFigure } from "Common/Types/DateLanguage";
import { NETWORK_DEVICE_METRIC_DESCRIPTIONS } from "../MetricDescriptions/NetworkDeviceMetricDescriptions";
import {
  Translator,
  composedValue,
  getGlobalTranslator,
  translatePlural,
  translateTemplate,
  translationKey,
} from "Common/UI/Utils/TranslateTemplate";
import { formatMilliseconds } from "../../Utils/Milliseconds";
import { errorInSentence } from "Common/UI/Utils/ErrorInSentence";

/*
 * The pure half of the on-demand device diagnostics (issue #3745): the
 * polling constants, who may run one, how a ping / traceroute result
 * reads once the probe has answered, and how far back the Overview looks
 * for the latest one (issue #12546).
 *
 * Imports ONLY Common/Types, plus the metric descriptions, which are plain
 * data with no imports of their own. RouteMap, PageMap, Navigation and ModelAPI all
 * read `window` at module load (through Common/UI/Config), and the App test
 * suite runs in plain Node with static imports, so
 * anything that needs a route or an API call lives in the .tsx components
 * next door and this module stays testable without a browser stub.
 */

// How often the dashboard re-reads a diagnostic row while it is running.
export const DIAGNOSTIC_POLL_INTERVAL_IN_MS: number = 3000;

/*
 * How long the dashboard waits for the probe before giving up. A probe
 * claims within ten seconds of the row being created; a traceroute is
 * capped at thirty; two minutes is generous enough to survive a probe
 * mid-restart and short enough that a dead one is reported while the
 * operator is still looking.
 */
export const DIAGNOSTIC_TIMEOUT_IN_MS: number = 120000;

export const DIAGNOSTIC_MAX_POLL_ATTEMPTS: number = Math.ceil(
  DIAGNOSTIC_TIMEOUT_IN_MS / DIAGNOSTIC_POLL_INTERVAL_IN_MS,
);

/*
 * Rejected reads in a row before a run is called off with an error. One
 * failed read is almost always the API, not the probe: the row is still
 * being worked, and the read three seconds later will very likely answer.
 * Three in a row is a dead API, and the operator should hear about it.
 */
export const DIAGNOSTIC_MAX_CONSECUTIVE_POLL_FAILURES: number = 3;

/*
 * Only a managed node is a NetworkDevice row with a probe to run from; an
 * unmanaged neighbour has no row at all. Endpoints are never managed today
 * (NetworkTopologyUtil builds them isManaged: false); the kind check guards
 * against a future payload that marks one managed, because an endpoint
 * node's id is 'endpoint:<id>', not a NetworkDevice id, and must never be
 * turned into an ObjectID.
 */
export function canRunDiagnosticsOnNode(node: NetworkTopologyNode): boolean {
  return node.isManaged && node.kind !== "endpoint";
}

export type PingResultTone = "up" | "down" | "degraded";

export interface DiagnosticRow {
  label: string;
  value: string;
  /*
   * What a statistic row means ("Jitter" is the standard deviation of the
   * round trips), shown in an (i) beside the label. Left off the rows that
   * only name something — Host, Reason.
   */
  description?: string | undefined;
  /*
   * The value is the probe's message - why a ping failed, as the probe
   * stored it - which the drawer words in the reader's language where it is
   * one of OneUptime's own sentences, and keeps whole in a line of its own
   * direction otherwise (ProbeMessageLine, #8675).
   */
  isProbeMessage?: boolean | undefined;
}

export interface PingResultSummary {
  headline: string;
  tone: PingResultTone;
  rows: Array<DiagnosticRow>;
}

/*
 * A round trip to a tenth, in the reader's language: "12.4 ms", "۱۲٫۴
 * میلی‌ثانیه", "12.4 ملي ث". It wrote "۱۲٫۴ ms" in Persian with its own
 * copy of the duration helper; it is the Dashboard's one helper now
 * (formatMilliseconds, issue #7418), and a missing reading a dash.
 */
export function formatRoundTrip(
  value: number | undefined,
  translator: Translator = getGlobalTranslator(),
): string {
  if (value === undefined || value === null || Number.isNaN(value)) {
    return EMPTY_VALUE_MARK;
  }

  return formatMilliseconds(translator, value, {
    minimumFractionDigits: 1,
    maximumFractionDigits: 1,
  });
}

/*
 * "0%" rather than "0.0%": packet loss out of five packets is a whole
 * number in practice, and a decimal there reads like false precision.
 */
export function formatPercent(
  value: number,
  language?: string | undefined,
): string {
  return formatReaderFigure(value, {
    decimals: Number.isInteger(value) ? 0 : 1,
    isPercent: true,
    language: language,
  });
}

export function describePingResult(
  result: NetworkDeviceDiagnosticPingResult,
  hostname?: string | undefined,
  translator: Translator = getGlobalTranslator(),
): PingResultSummary {
  const rows: Array<DiagnosticRow> = [];

  if (hostname) {
    rows.push({ label: "Host", value: hostname });
  }

  /*
   * No packet statistics at all: ping itself could not run (no binary, no
   * ICMP privilege, an unusable host). The cause is the whole story, so it
   * is the only row — min/avg/max of nothing would be a table of dashes.
   */
  if (!result.pingResponse) {
    if (result.failureCause) {
      rows.push({
        label: "Reason",
        value: result.failureCause,
        isProbeMessage: true,
      });
    }

    // An English key: the drawer looks the headline up.
    return {
      headline: result.isOnline
        ? translationKey("Reachable")
        : translationKey("Unreachable"),
      tone: result.isOnline ? "up" : "down",
      rows,
    };
  }

  const loss: number = result.pingResponse.packetLossPercent;
  const packetsReceived: number = result.pingResponse.packetsReceived;
  const packetsSent: number = result.pingResponse.packetsSent;
  const isDown: boolean = !result.isOnline || loss >= 100;

  let headline: string = translationKey("Reachable");
  let tone: PingResultTone = "up";

  if (isDown) {
    headline = translationKey("Unreachable");
    tone = "down";
  } else if (loss > 0) {
    headline = translationKey("Reachable with packet loss");
    tone = "degraded";
  }

  if (isDown && result.failureCause) {
    rows.push({
      label: "Reason",
      value: result.failureCause,
      isProbeMessage: true,
    });
  }

  rows.push({
    label: "Average RTT",
    value: formatRoundTrip(
      result.pingResponse.avgRoundTripTimeInMs,
      translator,
    ),
    description: NETWORK_DEVICE_METRIC_DESCRIPTIONS.pingAverageRtt,
  });
  rows.push({
    label: "Min / Max RTT",
    value: `${formatRoundTrip(
      result.pingResponse.minRoundTripTimeInMs,
      translator,
    )} / ${formatRoundTrip(result.pingResponse.maxRoundTripTimeInMs, translator)}`,
    description: NETWORK_DEVICE_METRIC_DESCRIPTIONS.pingMinMaxRtt,
  });
  rows.push({
    label: "Jitter",
    value: formatRoundTrip(result.pingResponse.jitterInMs, translator),
    description: NETWORK_DEVICE_METRIC_DESCRIPTIONS.pingJitter,
  });
  rows.push({
    label: "Packet loss",
    value: translateTemplate("{{percent}} ({{received}}/{{sent}} received)", {
      /*
       * The share and the pair in the sentence's digits (issue #7107):
       * "۴۰٪ (۳/۵ دریافت‌شده)" in Persian, English digits in a sentence
       * the reader's language has not worded yet.
       */
      percent: composedValue((sentence: Translator): string => {
        return formatPercent(loss, sentence.language);
      }),
      received: composedValue((sentence: Translator): string => {
        return sentence.formatNumber(packetsReceived);
      }),
      sent: composedValue((sentence: Translator): string => {
        return sentence.formatNumber(packetsSent);
      }),
    }),
    description: NETWORK_DEVICE_METRIC_DESCRIPTIONS.pingPacketLoss,
  });

  return { headline, tone, rows };
}

export interface TraceRouteSummary {
  headline: string;
  // The trace's own failure message, when it recorded one.
  note: string | undefined;
  // What the probe's resolver said about the hostname, when it looked it up.
  dnsLine: string | undefined;
  hops: Array<TraceRouteHop>;
}

export function describeTraceRoute(trace: NetworkPathTrace): TraceRouteSummary {
  const hops: Array<TraceRouteHop> = trace.traceRoute?.hops || [];

  let headline: string = translateTemplate("Did not reach the destination");

  /*
   * No hops is no path, not a route that fell short: traceroute never ran
   * (a probe with no IPv6 fails "connect: Cannot assign requested address"
   * before one packet leaves it), hit its deadline, or printed nothing
   * readable. "Did not reach the destination" there sends the operator to
   * the device's network when the fault may be the probe's own, so the
   * headline claims nothing and the note carries the trace's reason.
   */
  if (hops.length === 0) {
    headline = translateTemplate("No path was recorded");
  } else if (trace.traceRoute?.isComplete) {
    headline = translatePlural(
      {
        one: "Reached the destination in {{count}} hop",
        other: "Reached the destination in {{count}} hops",
      },
      hops.length,
    );
  } else if (trace.traceRoute?.failedHop !== undefined) {
    headline = translateTemplate("Route broke at hop {{hop}}", {
      hop: trace.traceRoute.failedHop,
    });
  }

  let dnsLine: string | undefined = undefined;

  if (trace.dnsLookup) {
    dnsLine = trace.dnsLookup.isSuccess
      ? translateTemplate("{{host}} resolved to {{addresses}} in {{time}} ms", {
          host: trace.dnsLookup.hostName,
          addresses: trace.dnsLookup.resolvedAddresses.join(", "),
          time: trace.dnsLookup.resolvedInMS,
        })
      : trace.dnsLookup.errorMessage
        ? translateTemplate("Lookup for {{host}} failed — {{error}}", {
            host: trace.dnsLookup.hostName,
            error: errorInSentence(trace.dnsLookup.errorMessage),
          })
        : translateTemplate("Lookup for {{host}} failed", {
            host: trace.dnsLookup.hostName,
          });
  }

  return {
    headline,
    note: trace.traceRoute?.failureMessage || undefined,
    dnsLine,
    hops,
  };
}

/*
 * What the drawer says when the row never settles. Names the probe when the
 * caller knows it, because "your probe" sends the operator to the probe list
 * and "probe Rack 3" sends them to the right one.
 */
export function diagnosticTimeoutMessage(
  type: NetworkDeviceDiagnosticType,
  probeName?: string | undefined,
): string {
  // One whole sentence per case: named probe or not, traceroute or ping.
  const isTraceroute: boolean = type === NetworkDeviceDiagnosticType.Traceroute;

  if (probeName) {
    return translateTemplate(
      isTraceroute
        ? 'The probe "{{probe}}" did not report a traceroute result within two minutes. Check that the probe is online and running a version that supports on-demand diagnostics.'
        : 'The probe "{{probe}}" did not report a ping result within two minutes. Check that the probe is online and running a version that supports on-demand diagnostics.',
      { probe: probeName },
    );
  }

  return translateTemplate(
    isTraceroute
      ? "This device's probe did not report a traceroute result within two minutes. Check that the probe is online and running a version that supports on-demand diagnostics."
      : "This device's probe did not report a ping result within two minutes. Check that the probe is online and running a version that supports on-demand diagnostics.",
  );
}

/*
 * How far back the device Overview looks for its latest ping or traceroute
 * (issue #12546): the hour its round-trip chart covers. Rows are kept for
 * two days, and a check from yesterday says nothing about whether the
 * device answers now.
 */
export const LATEST_CHECK_WINDOW_IN_MINUTES: number = 60;

/*
 * The runs the latest check is one of. An SNMP walk is a diagnostic row
 * too, but it lists OIDs on a page of its own and says nothing about
 * whether the device is reachable.
 */
export const LATEST_CHECK_TYPES: ReadonlyArray<NetworkDeviceDiagnosticType> = [
  NetworkDeviceDiagnosticType.Ping,
  NetworkDeviceDiagnosticType.Traceroute,
];

/*
 * Where a run still waiting for its probe picks its polling up again when
 * the page is opened mid-run: the attempt its next read counts as, so it
 * gives up two minutes after it was asked for, as it would have on the page
 * it was asked from. Null once those two minutes have passed: the probe did
 * not answer in time, and the run is reported as timed out without another
 * read. A run asked for "in the future" (the browser's clock behind the
 * server's) has just started.
 */
export function getResumedPollAttempt(ageInMs: number): number | null {
  if (ageInMs >= DIAGNOSTIC_TIMEOUT_IN_MS) {
    return null;
  }

  const elapsedPolls: number = Number.isFinite(ageInMs)
    ? Math.floor(Math.max(0, ageInMs) / DIAGNOSTIC_POLL_INTERVAL_IN_MS)
    : 0;

  return Math.min(DIAGNOSTIC_MAX_POLL_ATTEMPTS, elapsedPolls + 1);
}

/*
 * What the latest check says while there is none to show, to someone who
 * may run one: where Ping and Traceroute start from, and the address they
 * reach. The probe by name when the device's read could name it, as the
 * timeout message does.
 */
export function describeWhereDiagnosticsRun(data: {
  probeName?: string | undefined;
  hostname?: string | undefined;
}): string {
  if (!data.hostname) {
    return translateTemplate(
      "Ping and Traceroute run from this device's probe.",
    );
  }

  if (data.probeName) {
    return translateTemplate(
      'Ping and Traceroute run from the probe "{{probe}}" to {{host}}.',
      { probe: data.probeName, host: data.hostname },
    );
  }

  return translateTemplate(
    "Ping and Traceroute run from this device's probe to {{host}}.",
    { host: data.hostname },
  );
}

/*
 * The line over the latest check (issue #12546): which check it was, how
 * long ago it ran, and who ran it when that is known. A run started on the
 * page names nobody - it was the reader's own. Each fact in the reader's
 * words, for the page to set apart with the reader's separator.
 */
export function describeLatestCheckFacts(data: {
  type: NetworkDeviceDiagnosticType;
  at?: Date | undefined;
  byName?: string | undefined;
  now?: Date | undefined;
}): Array<string> {
  const facts: Array<string> = [
    data.type === NetworkDeviceDiagnosticType.Traceroute
      ? translateTemplate("Traceroute")
      : translateTemplate("Ping"),
  ];

  if (data.at) {
    facts.push(OneUptimeDate.fromNow(data.at, data.now));
  }

  if (data.byName) {
    facts.push(translateTemplate("Run by {{name}}", { name: data.byName }));
  }

  return facts;
}

export interface LatencyPoint {
  time: string;
  value: number;
}

export interface LatencySummary {
  latest: number;
  min: number;
  max: number;
  avg: number;
  count: number;
}

/*
 * Aggregate rows to sparkline points, oldest first. The aggregate API
 * returns buckets in whatever order ClickHouse grouped them, and a
 * sparkline drawn from an unsorted series zigzags.
 */
export function latencyPointsFromAggregates(
  data: Array<AggregateModel>,
): Array<LatencyPoint> {
  return data
    .filter((row: AggregateModel): boolean => {
      return (
        typeof row.value === "number" &&
        !Number.isNaN(row.value) &&
        Boolean(row.timestamp)
      );
    })
    .map((row: AggregateModel): LatencyPoint => {
      const time: Date = new Date(row.timestamp);

      return {
        time: Number.isNaN(time.getTime())
          ? String(row.timestamp)
          : time.toISOString(),
        value: row.value,
      };
    })
    .sort((a: LatencyPoint, b: LatencyPoint): number => {
      return a.time < b.time ? -1 : a.time > b.time ? 1 : 0;
    });
}

// Points are expected oldest first; the last one is "now".
export function summarizeLatencySeries(
  points: Array<LatencyPoint>,
): LatencySummary | undefined {
  if (points.length === 0) {
    return undefined;
  }

  let min: number = Number.POSITIVE_INFINITY;
  let max: number = Number.NEGATIVE_INFINITY;
  let sum: number = 0;

  for (const point of points) {
    min = Math.min(min, point.value);
    max = Math.max(max, point.value);
    sum += point.value;
  }

  return {
    latest: points[points.length - 1]!.value,
    min,
    max,
    avg: sum / points.length,
    count: points.length,
  };
}
