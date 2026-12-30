import Metric from "../../../Models/AnalyticsModels/Metric";
import Span, { SpanStatus } from "../../../Models/AnalyticsModels/Span";
import { JSONArray, JSONObject } from "../../../Types/JSON";

/*
 * What the server answers the Insights tabs of the Traces and the Metrics
 * Explorer (POST /telemetry/traces/insights and /telemetry/metrics/insights),
 * of telemetry held in memory: metric points, and spans that are each the
 * only one of their trace.
 */

const LISTED_TRACES: number = 8;

function byService<T extends Metric | Span>(
  rows: Array<T>,
): Array<[string, Array<T>]> {
  const services: Map<string, Array<T>> = new Map();

  for (const row of rows) {
    const id: string = row.primaryEntityId?.toString() || "";
    services.set(id, [...(services.get(id) || []), row]);
  }

  return Array.from(services.entries());
}

// The duration that `percent` of a hundred spans do not pass.
function percentileOf(spans: Array<Span>, percent: number): number {
  const durations: Array<number> = spans
    .map((span: Span): number => {
      return Number(span.durationUnixNano) || 0;
    })
    .sort((a: number, b: number): number => {
      return a - b;
    });
  const index: number = Math.ceil((percent / 100) * durations.length) - 1;

  return durations[Math.max(0, index)] || 0;
}

function isFailed(span: Span): boolean {
  return span.statusCode === SpanStatus.Error;
}

function told(spans: Array<Span>): JSONArray {
  return spans.slice(0, LISTED_TRACES).map((span: Span): JSONObject => {
    return {
      traceId: span.traceId?.toString() || "",
      name: span.name?.toString() || "",
      serviceId: span.primaryEntityId?.toString() || "",
      startTime: new Date(span.startTime as Date).toISOString(),
      statusCode: span.statusCode || SpanStatus.Unset,
      durationNano: Number(span.durationUnixNano) || 0,
    };
  });
}

export function tracesInsightsOf(spans: Array<Span>): JSONObject {
  return {
    isWholeRange: true,
    services: byService(spans).map(
      ([serviceId, sent]: [string, Array<Span>]): JSONObject => {
        return {
          serviceId,
          requestCount: sent.length,
          errorCount: sent.filter(isFailed).length,
          p50DurationNano: percentileOf(sent, 50),
          p95DurationNano: percentileOf(sent, 95),
        };
      },
    ),
    p50DurationNano: percentileOf(spans, 50),
    p95DurationNano: percentileOf(spans, 95),
    p99DurationNano: percentileOf(spans, 99),
    recentErrors: told(spans.filter(isFailed)),
    slowest: told(
      [...spans].sort((a: Span, b: Span): number => {
        return Number(b.durationUnixNano) - Number(a.durationUnixNano);
      }),
    ),
  };
}

export function metricsInsightsOf(points: Array<Metric>): JSONObject {
  return {
    isWholeRange: true,
    services: byService(points).map(
      ([serviceId, sent]: [string, Array<Metric>]): JSONObject => {
        return {
          serviceId,
          metricNames: Array.from(
            new Set(
              sent.map((point: Metric): string => {
                return point.name?.toString() || "";
              }),
            ),
          ),
        };
      },
    ),
  };
}
