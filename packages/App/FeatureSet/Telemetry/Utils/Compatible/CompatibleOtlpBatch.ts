import { JSONArray, JSONObject } from "Common/Types/JSON";

/*
 * WHAT A COMPATIBLE ENDPOINT'S REQUEST BECOMES: up to four OTLP export
 * requests in OTLP's JSON encoding, one per signal, and what they are
 * counted at. Read where the request is translated (CompatibleTranslation,
 * in a translation thread) and where it is queued (CompatibleIngestService),
 * so this module imports nothing a thread cannot load.
 */

export interface CompatibleOtlpBatch {
  // An ExportLogsServiceRequest: { resourceLogs: [...] }.
  logs?: JSONObject | null | undefined;
  // An ExportMetricsServiceRequest: { resourceMetrics: [...] }.
  metrics?: JSONObject | null | undefined;
  // An ExportTraceServiceRequest: { resourceSpans: [...] }.
  traces?: JSONObject | null | undefined;
  // An ExportProfilesServiceRequest: { resourceProfiles: [...] }.
  profiles?: JSONObject | null | undefined;
}

// Each signal's own bytes of a request, decompressed.
export interface CompatibleSignalBytes {
  logs?: number | undefined;
  metrics?: number | undefined;
  traces?: number | undefined;
  profiles?: number | undefined;
}

/*
 * The size of a request's body decompressed, to be shared out over the
 * signals it is queued as - or each signal's own.
 */
export type CompatibleIngestBytes = number | CompatibleSignalBytes;

export type CompatibleSignal = keyof CompatibleSignalBytes;

export type CompatibleResourceKey =
  | "resourceLogs"
  | "resourceMetrics"
  | "resourceSpans"
  | "resourceProfiles";

// The signals, in the order a request's jobs are queued.
export const COMPATIBLE_SIGNALS: ReadonlyArray<CompatibleSignal> = [
  "logs",
  "metrics",
  "traces",
  "profiles",
];

export const COMPATIBLE_RESOURCE_KEYS: Record<
  CompatibleSignal,
  CompatibleResourceKey
> = {
  logs: "resourceLogs",
  metrics: "resourceMetrics",
  traces: "resourceSpans",
  profiles: "resourceProfiles",
};

// The datapoints of every shape an OTLP metric can carry them in.
const METRIC_SHAPES: ReadonlyArray<string> = [
  "gauge",
  "sum",
  "histogram",
  "exponentialHistogram",
  "summary",
];

export default class CompatibleOtlpBatches {
  // Whether an export request holds anything: a non-empty resource list.
  public static hasContent(
    payload: JSONObject | null | undefined,
    resourceKey: CompatibleResourceKey,
  ): payload is JSONObject {
    if (!payload) {
      return false;
    }

    const resources: unknown = payload[resourceKey];

    return Array.isArray(resources) && (resources as JSONArray).length > 0;
  }

  /*
   * How many records an export request holds: log records, metric
   * datapoints, spans or profiles. Only array lengths are read.
   */
  public static recordCount(
    payload: JSONObject,
    resourceKey: CompatibleResourceKey,
  ): number {
    let count: number = 0;

    for (const resource of CompatibleOtlpBatches.objectsOf(
      payload[resourceKey],
    )) {
      if (resourceKey === "resourceLogs") {
        for (const scope of CompatibleOtlpBatches.objectsOf(
          resource["scopeLogs"],
        )) {
          count += CompatibleOtlpBatches.lengthOf(scope["logRecords"]);
        }
      } else if (resourceKey === "resourceSpans") {
        for (const scope of CompatibleOtlpBatches.objectsOf(
          resource["scopeSpans"],
        )) {
          count += CompatibleOtlpBatches.lengthOf(scope["spans"]);
        }
      } else if (resourceKey === "resourceProfiles") {
        for (const scope of CompatibleOtlpBatches.objectsOf(
          resource["scopeProfiles"],
        )) {
          count += CompatibleOtlpBatches.lengthOf(scope["profiles"]);
        }
      } else {
        for (const scope of CompatibleOtlpBatches.objectsOf(
          resource["scopeMetrics"],
        )) {
          for (const metric of CompatibleOtlpBatches.objectsOf(
            scope["metrics"],
          )) {
            for (const shape of METRIC_SHAPES) {
              const data: unknown = metric[shape];

              if (data && typeof data === "object") {
                count += CompatibleOtlpBatches.lengthOf(
                  (data as JSONObject)["dataPoints"],
                );
              }
            }
          }
        }
      }
    }

    return count;
  }

  private static objectsOf(value: unknown): Array<JSONObject> {
    if (!Array.isArray(value)) {
      return [];
    }

    return (value as Array<unknown>).filter(
      (item: unknown): item is JSONObject => {
        return Boolean(item) && typeof item === "object";
      },
    );
  }

  private static lengthOf(value: unknown): number {
    return Array.isArray(value) ? value.length : 0;
  }
}
