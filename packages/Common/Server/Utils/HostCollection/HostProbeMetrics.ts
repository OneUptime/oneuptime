import { JSONArray, JSONObject, JSONValue } from "../../../Types/JSON";
import { canonicalizeEntityValue } from "../../../Utils/Telemetry/EntityKey";

/*
 * Normalizes and validates OTLP resourceMetrics submitted by a probe for an
 * agentless host before forwarding them into the standard OtelMetricsIngestService
 * queue.
 *
 * Security invariants:
 *   - Strips spoofable resource attributes (`host.name`, `oneuptime.*`,
 *     `service.*`, `k8s.*`, `container.*`) so a compromised probe cannot
 *     impersonate another host, register phantom services, or reclassify a
 *     host as a Kubernetes node or container.
 *   - Stamps the authoritative canonical `host.name` (matching
 *     Host.hostIdentifier) and `os.type` (when absent) so every datapoint
 *     attaches cleanly to the exact Host record and drives all existing Host
 *     Overview metrics, health rules, and Host Alert Templates.
 */

export interface HostProbeMetricsPayload {
  resourceMetrics: JSONArray;
  resourceCount: number;
  datapointCount: number;
}

const DROPPED_EXACT_KEYS: ReadonlySet<string> = new Set<string>(["host.name"]);

const DROPPED_PREFIXES: ReadonlyArray<string> = [
  "oneuptime.",
  "service.",
  "k8s.",
  "container.",
];

function isObject(value: JSONValue | undefined): value is JSONObject {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function isDroppedKey(key: string): boolean {
  if (DROPPED_EXACT_KEYS.has(key)) {
    return true;
  }

  return DROPPED_PREFIXES.some((prefix: string): boolean => {
    return key.startsWith(prefix);
  });
}

function countDatapoints(scopeMetrics: JSONArray): number {
  let total: number = 0;

  for (const scope of scopeMetrics) {
    if (!isObject(scope) || !Array.isArray(scope["metrics"])) {
      continue;
    }

    for (const metric of scope["metrics"] as JSONArray) {
      if (!isObject(metric)) {
        continue;
      }

      for (const kind of ["gauge", "sum", "histogram", "summary"]) {
        const body: JSONValue | undefined = metric[kind];

        if (isObject(body) && Array.isArray(body["dataPoints"])) {
          total += (body["dataPoints"] as JSONArray).length;
        }
      }
    }
  }

  return total;
}

function makeStringAttribute(key: string, value: string): JSONObject {
  return {
    key,
    value: {
      stringValue: value,
    },
  };
}

export default class HostProbeMetrics {
  public static prepare(data: {
    resourceMetrics: JSONArray | undefined;
    hostIdentifier: string;
    osType?: string | undefined;
  }): HostProbeMetricsPayload {
    const rawList: JSONArray = Array.isArray(data.resourceMetrics)
      ? data.resourceMetrics
      : [];

    const canonicalHostName: string = canonicalizeEntityValue(
      data.hostIdentifier,
    );

    if (!canonicalHostName || rawList.length === 0) {
      return {
        resourceMetrics: [],
        resourceCount: 0,
        datapointCount: 0,
      };
    }

    const sanitized: JSONArray = [];
    let totalDatapoints: number = 0;

    for (const entry of rawList) {
      if (!isObject(entry) || !Array.isArray(entry["scopeMetrics"])) {
        continue;
      }

      const scopeMetrics: JSONArray = entry["scopeMetrics"] as JSONArray;
      const datapoints: number = countDatapoints(scopeMetrics);

      if (datapoints === 0) {
        continue;
      }

      const rawResource: JSONObject = isObject(entry["resource"])
        ? (entry["resource"] as JSONObject)
        : {};
      const rawAttributes: JSONArray = Array.isArray(rawResource["attributes"])
        ? (rawResource["attributes"] as JSONArray)
        : [];

      const keptAttributes: JSONArray = [];
      let hasOsType: boolean = false;

      for (const attr of rawAttributes) {
        if (!isObject(attr) || typeof attr["key"] !== "string") {
          continue;
        }

        const key: string = attr["key"] as string;

        if (isDroppedKey(key)) {
          continue;
        }

        if (key === "os.type") {
          hasOsType = true;
        }

        keptAttributes.push(attr);
      }

      keptAttributes.push(makeStringAttribute("host.name", canonicalHostName));

      if (!hasOsType && data.osType && data.osType.trim().length > 0) {
        keptAttributes.push(
          makeStringAttribute("os.type", data.osType.trim().toLowerCase()),
        );
      }

      const nextEntry: JSONObject = {
        ...entry,
        resource: {
          ...rawResource,
          attributes: keptAttributes,
        },
        scopeMetrics,
      };

      sanitized.push(nextEntry);
      totalDatapoints += datapoints;
    }

    return {
      resourceMetrics: sanitized,
      resourceCount: sanitized.length,
      datapointCount: totalDatapoints,
    };
  }
}
