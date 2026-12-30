import { SpanStatus } from "Common/Models/AnalyticsModels/Span";
import OneUptimeDate from "Common/Types/Date";
import { JSONObject } from "Common/Types/JSON";
import { translationKey } from "Common/UI/Utils/TranslateTemplate";

/*
 * What the Insights tabs of the Traces and the Metrics Explorer ask of a time
 * range, and what they are told of it.
 *
 * The server counts everything that was sent in the range. The tabs used to
 * count the newest 5,000 spans or points themselves, which in a busy project
 * are the last minute of the day they said they described (#20420). Of a
 * range that is too large to read whole the server describes the newest part,
 * and says since when.
 *
 * Kept free of React and of the network, as the Logs tab's half is
 * (LogsInsights): Tests/Dashboard/TelemetryInsights.test.ts.
 */

export interface TelemetryInsightsScope {
  startTime: Date;
  endTime: Date;
  // None: every service of the project.
  serviceIds: Array<string>;
}

export interface DescribedPart {
  // Since when the range is described, where it is too large to read whole.
  describedSince: Date | null;
}

// A service's requests: the traces that it has a span in.
export interface ServiceRequests {
  serviceId: string;
  requestCount: number;
  errorCount: number;
  p50DurationNano: number;
  p95DurationNano: number;
}

/*
 * A trace, as its root span tells it: its name, its service, when it began
 * and how long it took.
 */
export interface TraceSummary {
  traceId: string;
  // UNKNOWN_TRACE_NAME, a key of the locales, when `isNameless`.
  name: string;
  isNameless: boolean;
  serviceId: string;
  startTime: Date;
  statusCode: SpanStatus;
  durationNano: number;
}

export interface TracesInsights extends DescribedPart {
  services: Array<ServiceRequests>;
  p50DurationNano: number;
  p95DurationNano: number;
  p99DurationNano: number;
  // The traces that failed last, and the slowest ones.
  recentErrors: Array<TraceSummary>;
  slowest: Array<TraceSummary>;
}

export interface ServiceMetrics {
  serviceId: string;
  metricNames: Array<string>;
}

export interface MetricsInsights extends DescribedPart {
  services: Array<ServiceMetrics>;
}

export const UNKNOWN_TRACE_NAME: string = translationKey("Unknown");

/** POST body for both routes. */
export function buildInsightsRequest(
  scope: TelemetryInsightsScope,
): JSONObject {
  const requestData: JSONObject = {
    startTime: scope.startTime.toISOString(),
    endTime: scope.endTime.toISOString(),
  };

  if (scope.serviceIds.length > 0) {
    requestData["serviceIds"] = scope.serviceIds;
  }

  return requestData;
}

function asEntries(value: unknown): Array<JSONObject> {
  return Array.isArray(value) ? (value as Array<JSONObject>) : [];
}

function asTexts(value: unknown): Array<string> {
  return Array.isArray(value) ? (value as Array<string>) : [];
}

function asText(value: unknown): string {
  return typeof value === "string" ? value : "";
}

function asNumber(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) ? value : 0;
}

function parseDescribedPart(answer: JSONObject): DescribedPart {
  return {
    describedSince:
      answer["isWholeRange"] === false
        ? OneUptimeDate.fromString(asText(answer["startTime"]))
        : null,
  };
}

function parseTrace(entry: JSONObject): TraceSummary {
  const name: string = asText(entry["name"]);

  return {
    traceId: asText(entry["traceId"]),
    name: name || UNKNOWN_TRACE_NAME,
    isNameless: !name,
    serviceId: asText(entry["serviceId"]),
    startTime: OneUptimeDate.fromString(asText(entry["startTime"])),
    statusCode: asNumber(entry["statusCode"]) as SpanStatus,
    durationNano: asNumber(entry["durationNano"]),
  };
}

/** What `/telemetry/traces/insights` answers. */
export function parseTracesInsights(answer: JSONObject): TracesInsights {
  return {
    ...parseDescribedPart(answer),
    services: asEntries(answer["services"]).map(
      (entry: JSONObject): ServiceRequests => {
        return {
          serviceId: asText(entry["serviceId"]),
          requestCount: asNumber(entry["requestCount"]),
          errorCount: asNumber(entry["errorCount"]),
          p50DurationNano: asNumber(entry["p50DurationNano"]),
          p95DurationNano: asNumber(entry["p95DurationNano"]),
        };
      },
    ),
    p50DurationNano: asNumber(answer["p50DurationNano"]),
    p95DurationNano: asNumber(answer["p95DurationNano"]),
    p99DurationNano: asNumber(answer["p99DurationNano"]),
    recentErrors: asEntries(answer["recentErrors"]).map(parseTrace),
    slowest: asEntries(answer["slowest"]).map(parseTrace),
  };
}

/** What `/telemetry/metrics/insights` answers. */
export function parseMetricsInsights(answer: JSONObject): MetricsInsights {
  return {
    ...parseDescribedPart(answer),
    services: asEntries(answer["services"]).map(
      (entry: JSONObject): ServiceMetrics => {
        return {
          serviceId: asText(entry["serviceId"]),
          metricNames: asTexts(entry["metricNames"]),
        };
      },
    ),
  };
}
