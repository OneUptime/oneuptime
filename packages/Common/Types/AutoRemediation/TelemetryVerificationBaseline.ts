import { JSONArray, JSONObject } from "../JSON";
import SloStatus from "../ServiceLevelObjective/SloStatus";

/*
 * Pre-remediation telemetry and SLO snapshot captured for monitor-less
 * incidents and alerts (Server/Utils/AutoRemediation/TelemetryRemediationVerifier).
 *
 * Stored inside existing JSONB columns on AutoRemediationSuggestion
 * (`commandPlan.telemetryVerificationBaseline` or
 * `mcpToolCallPlan.telemetryVerificationBaseline`) so every minute's
 * verification sweep compares live post-remediation signals against one
 * immutable pre-remediation baseline without adding database columns.
 *
 * Parsed defensively: a malformed baseline is dropped rather than rejecting
 * an executable command or MCP plan.
 */

export enum TelemetryVerificationSignalKind {
  ServiceTelemetry = "ServiceTelemetry",
  ServiceLevelObjective = "ServiceLevelObjective",
}

// Hard caps per suggestion so fan-out stays bounded in Postgres and ClickHouse.
export const MAX_TELEMETRY_VERIFICATION_SERVICES: number = 10;
export const MAX_TELEMETRY_VERIFICATION_SLOS: number = 10;

const MAX_NAME_CHARS: number = 200;
const MAX_ID_CHARS: number = 64;
const MAX_ISO_CHARS: number = 40;
const VALID_SLO_STATUSES: ReadonlyArray<string> = Object.values(SloStatus);

export interface ServiceTelemetrySnapshot {
  serviceId: string;
  serviceName?: string | undefined;
  // ISO 8601 window bounds over which these counts were measured.
  windowStart: string;
  windowEnd: string;
  spanCount: number;
  errorSpanCount: number;
  // Fraction in [0, 1]: errorSpanCount / spanCount when spanCount > 0, else 0.
  errorRate: number;
  // Milliseconds.
  p99DurationMs: number;
  exceptionCount: number;
  exceptionRatePerMinute: number;
}

export interface SloVerificationSnapshot {
  sloId: string;
  sloName?: string | undefined;
  // ISO 8601 timestamp when this snapshot was read or anchored.
  capturedAt: string;
  sloStatus?: SloStatus | undefined;
  currentBurnRate?: number | undefined;
  currentSliPercentage?: number | undefined;
  errorBudgetRemainingPercentage?: number | undefined;
  targetPercentage?: number | undefined;
  // Lowest comparable enabled burn-rate rule threshold, if any.
  burnRateThreshold?: number | undefined;
  // True if an enabled burn-rate rule on this SLO is currently firing.
  hasFiringBurnRateRule?: boolean | undefined;
  /*
   * True when an enabled burn-rate rule's timestamps show it fired before
   * remediation executed and resolved strictly after remediation executed.
   */
  ruleResolvedAfterRemediation?: boolean | undefined;
  // ISO 8601 timestamp of the SLO evaluation worker's last evaluation.
  lastEvaluatedAt?: string | undefined;
}

export interface TelemetryVerificationBaseline {
  // ISO 8601 timestamp when the baseline snapshot was constructed.
  capturedAt: string;
  // ISO 8601 anchor separating pre-remediation and post-remediation windows.
  executedAt: string;
  preWindowMinutes: number;
  services?: Array<ServiceTelemetrySnapshot> | undefined;
  slos?: Array<SloVerificationSnapshot> | undefined;
}

function readBoundedString(
  value: unknown,
  maxChars: number,
): string | undefined {
  if (typeof value !== "string") {
    return undefined;
  }

  const trimmed: string = value.trim();

  if (!trimmed) {
    return undefined;
  }

  return trimmed.length > maxChars ? trimmed.slice(0, maxChars) : trimmed;
}

function readIsoDateString(value: unknown): string | undefined {
  const text: string | undefined = readBoundedString(value, MAX_ISO_CHARS);

  if (!text) {
    return undefined;
  }

  const parsedMs: number = new Date(text).getTime();

  return Number.isFinite(parsedMs) ? text : undefined;
}

function readNonNegativeNumber(value: unknown): number | undefined {
  if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
    return undefined;
  }

  return value;
}

function readFiniteNumber(value: unknown): number | undefined {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    return undefined;
  }

  return value;
}

function parseServiceSnapshot(
  raw: unknown,
): ServiceTelemetrySnapshot | undefined {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return undefined;
  }

  const obj: JSONObject = raw as JSONObject;
  const serviceId: string | undefined = readBoundedString(
    obj["serviceId"],
    MAX_ID_CHARS,
  );
  const windowStart: string | undefined = readIsoDateString(obj["windowStart"]);
  const windowEnd: string | undefined = readIsoDateString(obj["windowEnd"]);
  const spanCount: number | undefined = readNonNegativeNumber(obj["spanCount"]);
  const errorSpanCount: number | undefined = readNonNegativeNumber(
    obj["errorSpanCount"],
  );
  const errorRate: number | undefined = readNonNegativeNumber(obj["errorRate"]);
  const p99DurationMs: number | undefined = readNonNegativeNumber(
    obj["p99DurationMs"],
  );
  const exceptionCount: number | undefined = readNonNegativeNumber(
    obj["exceptionCount"],
  );
  const exceptionRatePerMinute: number | undefined = readNonNegativeNumber(
    obj["exceptionRatePerMinute"],
  );

  if (
    !serviceId ||
    !windowStart ||
    !windowEnd ||
    spanCount === undefined ||
    errorSpanCount === undefined ||
    errorRate === undefined ||
    p99DurationMs === undefined ||
    exceptionCount === undefined ||
    exceptionRatePerMinute === undefined
  ) {
    return undefined;
  }

  const serviceName: string | undefined = readBoundedString(
    obj["serviceName"],
    MAX_NAME_CHARS,
  );

  return {
    serviceId,
    ...(serviceName ? { serviceName } : {}),
    windowStart,
    windowEnd,
    spanCount,
    errorSpanCount,
    errorRate: Math.min(1, errorRate),
    p99DurationMs,
    exceptionCount,
    exceptionRatePerMinute,
  };
}

function parseSloSnapshot(raw: unknown): SloVerificationSnapshot | undefined {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    return undefined;
  }

  const obj: JSONObject = raw as JSONObject;
  const sloId: string | undefined = readBoundedString(
    obj["sloId"],
    MAX_ID_CHARS,
  );
  const capturedAt: string | undefined = readIsoDateString(obj["capturedAt"]);

  if (!sloId || !capturedAt) {
    return undefined;
  }

  const sloName: string | undefined = readBoundedString(
    obj["sloName"],
    MAX_NAME_CHARS,
  );
  const rawStatus: unknown = obj["sloStatus"];
  const sloStatus: SloStatus | undefined =
    typeof rawStatus === "string" && VALID_SLO_STATUSES.includes(rawStatus)
      ? (rawStatus as SloStatus)
      : undefined;
  const currentBurnRate: number | undefined = readNonNegativeNumber(
    obj["currentBurnRate"],
  );
  const currentSliPercentage: number | undefined = readFiniteNumber(
    obj["currentSliPercentage"],
  );
  const errorBudgetRemainingPercentage: number | undefined = readFiniteNumber(
    obj["errorBudgetRemainingPercentage"],
  );
  const targetPercentage: number | undefined = readFiniteNumber(
    obj["targetPercentage"],
  );
  const burnRateThresholdRaw: number | undefined = readNonNegativeNumber(
    obj["burnRateThreshold"],
  );
  const burnRateThreshold: number | undefined =
    burnRateThresholdRaw !== undefined && burnRateThresholdRaw > 0
      ? burnRateThresholdRaw
      : undefined;
  const hasFiringBurnRateRule: boolean | undefined =
    typeof obj["hasFiringBurnRateRule"] === "boolean"
      ? obj["hasFiringBurnRateRule"]
      : undefined;
  const ruleResolvedAfterRemediation: boolean | undefined =
    typeof obj["ruleResolvedAfterRemediation"] === "boolean"
      ? obj["ruleResolvedAfterRemediation"]
      : undefined;
  const lastEvaluatedAt: string | undefined = readIsoDateString(
    obj["lastEvaluatedAt"],
  );

  return {
    sloId,
    ...(sloName ? { sloName } : {}),
    capturedAt,
    ...(sloStatus !== undefined ? { sloStatus } : {}),
    ...(currentBurnRate !== undefined ? { currentBurnRate } : {}),
    ...(currentSliPercentage !== undefined ? { currentSliPercentage } : {}),
    ...(errorBudgetRemainingPercentage !== undefined
      ? { errorBudgetRemainingPercentage }
      : {}),
    ...(targetPercentage !== undefined ? { targetPercentage } : {}),
    ...(burnRateThreshold !== undefined ? { burnRateThreshold } : {}),
    ...(hasFiringBurnRateRule !== undefined ? { hasFiringBurnRateRule } : {}),
    ...(ruleResolvedAfterRemediation !== undefined
      ? { ruleResolvedAfterRemediation }
      : {}),
    ...(lastEvaluatedAt ? { lastEvaluatedAt } : {}),
  };
}

function stripUndefined(record: Record<string, unknown>): JSONObject {
  const out: JSONObject = {};

  for (const [key, value] of Object.entries(record)) {
    if (value !== undefined) {
      out[key] = value as JSONObject[keyof JSONObject];
    }
  }

  return out;
}

export class TelemetryVerificationBaselineUtil {
  public static parse(
    value: unknown,
  ): TelemetryVerificationBaseline | undefined {
    if (!value || typeof value !== "object" || Array.isArray(value)) {
      return undefined;
    }

    const obj: JSONObject = value as JSONObject;
    const capturedAt: string | undefined = readIsoDateString(obj["capturedAt"]);
    const executedAt: string | undefined = readIsoDateString(obj["executedAt"]);
    const preWindowRaw: number | undefined = readNonNegativeNumber(
      obj["preWindowMinutes"],
    );

    if (
      !capturedAt ||
      !executedAt ||
      preWindowRaw === undefined ||
      preWindowRaw <= 0
    ) {
      return undefined;
    }

    const services: Array<ServiceTelemetrySnapshot> = [];
    const seenServiceIds: Set<string> = new Set<string>();

    if (Array.isArray(obj["services"])) {
      for (const rawService of obj["services"]) {
        if (services.length >= MAX_TELEMETRY_VERIFICATION_SERVICES) {
          break;
        }

        const parsed: ServiceTelemetrySnapshot | undefined =
          parseServiceSnapshot(rawService);

        if (!parsed) {
          continue;
        }

        const key: string = parsed.serviceId.toLowerCase();

        if (seenServiceIds.has(key)) {
          continue;
        }

        seenServiceIds.add(key);
        services.push(parsed);
      }
    }

    const slos: Array<SloVerificationSnapshot> = [];
    const seenSloIds: Set<string> = new Set<string>();

    if (Array.isArray(obj["slos"])) {
      for (const rawSlo of obj["slos"]) {
        if (slos.length >= MAX_TELEMETRY_VERIFICATION_SLOS) {
          break;
        }

        const parsed: SloVerificationSnapshot | undefined =
          parseSloSnapshot(rawSlo);

        if (!parsed) {
          continue;
        }

        const key: string = parsed.sloId.toLowerCase();

        if (seenSloIds.has(key)) {
          continue;
        }

        seenSloIds.add(key);
        slos.push(parsed);
      }
    }

    return {
      capturedAt,
      executedAt,
      preWindowMinutes: preWindowRaw,
      ...(services.length > 0 ? { services } : {}),
      ...(slos.length > 0 ? { slos } : {}),
    };
  }

  public static toJSON(baseline: TelemetryVerificationBaseline): JSONObject {
    const json: JSONObject = {
      capturedAt: baseline.capturedAt,
      executedAt: baseline.executedAt,
      preWindowMinutes: baseline.preWindowMinutes,
    };

    if (baseline.services && baseline.services.length > 0) {
      json["services"] = baseline.services
        .slice(0, MAX_TELEMETRY_VERIFICATION_SERVICES)
        .map((service: ServiceTelemetrySnapshot): JSONObject => {
          return stripUndefined(service as unknown as Record<string, unknown>);
        }) as unknown as JSONArray;
    }

    if (baseline.slos && baseline.slos.length > 0) {
      json["slos"] = baseline.slos
        .slice(0, MAX_TELEMETRY_VERIFICATION_SLOS)
        .map((slo: SloVerificationSnapshot): JSONObject => {
          return stripUndefined(slo as unknown as Record<string, unknown>);
        }) as unknown as JSONArray;
    }

    return json;
  }

  public static hasSignals(
    baseline: TelemetryVerificationBaseline | undefined | null,
  ): boolean {
    if (!baseline) {
      return false;
    }

    return (
      (baseline.services !== undefined && baseline.services.length > 0) ||
      (baseline.slos !== undefined && baseline.slos.length > 0)
    );
  }
}
