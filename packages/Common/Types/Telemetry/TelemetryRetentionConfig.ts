import LogSeverity from "../Log/LogSeverity";
import { SpanStatus } from "../../Models/AnalyticsModels/Span";

/*
 * Per-pillar telemetry retention overrides.
 *
 * Lives on Project (project-wide defaults) and Service (per-service overrides).
 * When a row is ingested, retention falls through, narrowest-first:
 *   1. service[pillar].byX[bucketKey]
 *   2. service[pillar].default
 *   3. service.retainTelemetryDataForDays            (service default)
 *   4. project[pillar].byX[bucketKey]
 *   5. project[pillar].default
 *   6. project.defaultTelemetryRetentionInDays       (project default)
 *   7. HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS
 */
export default interface TelemetryRetentionConfig {
  logs?: {
    default?: number | null;
    bySeverity?: Partial<Record<LogSeverity, number | null>>;
  };
  traces?: {
    default?: number | null;
    byStatus?: Partial<Record<SpanStatus, number | null>>;
  };
  metrics?: {
    default?: number | null;
  };
  profiles?: {
    default?: number | null;
  };
  /*
   * Session replay does NOT go through resolveTelemetryRetentionInDays
   * below. That function puts service.retainTelemetryDataForDays above the
   * project pillar default, so an application configured for 90-day trace
   * retention would silently inherit 90-day replay retention, and an
   * unconfigured one would get 15 days rather than replay's 7. Replay is
   * resolved by Common/Server/Utils/SessionReplay/SessionReplayRetention.ts,
   * which reads only this pillar and then clamps to the allowed set.
   */
  sessionReplay?: {
    default?: number | null;
  };
  securityEvents?: {
    default?: number | null;
  };
}

export type TelemetryPillar =
  | "logs"
  | "traces"
  | "metrics"
  | "profiles"
  | "sessionReplay"
  | "securityEvents";

export const HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS: number = 15;

function pickPositive(value: number | null | undefined): number | null {
  return typeof value === "number" && value > 0 ? value : null;
}

function getBucketValue(
  config: TelemetryRetentionConfig | null | undefined,
  pillar: TelemetryPillar,
  bucketKey: LogSeverity | SpanStatus | null | undefined,
): number | null {
  if (!config || bucketKey === undefined || bucketKey === null) {
    return null;
  }
  if (pillar === "logs") {
    const bySeverity: Partial<Record<LogSeverity, number | null>> | undefined =
      config.logs?.bySeverity;
    return pickPositive(bySeverity?.[bucketKey as LogSeverity]);
  }
  if (pillar === "traces") {
    const byStatus: Partial<Record<SpanStatus, number | null>> | undefined =
      config.traces?.byStatus;
    return pickPositive(byStatus?.[bucketKey as SpanStatus]);
  }
  return null;
}

function getPillarDefault(
  config: TelemetryRetentionConfig | null | undefined,
  pillar: TelemetryPillar,
): number | null {
  if (!config) {
    return null;
  }
  return pickPositive(config[pillar]?.default);
}

export function resolveTelemetryRetentionInDays(input: {
  pillar: TelemetryPillar;
  bucketKey?: LogSeverity | SpanStatus | null;
  serviceConfig?: TelemetryRetentionConfig | null;
  serviceRetentionInDays?: number | null;
  projectConfig?: TelemetryRetentionConfig | null;
  projectRetentionInDays?: number | null;
  maxRetentionInDays?: number | null;
}): number {
  const {
    pillar,
    bucketKey,
    serviceConfig,
    serviceRetentionInDays,
    projectConfig,
    projectRetentionInDays,
    maxRetentionInDays,
  } = input;

  const candidates: Array<number | null> = [
    getBucketValue(serviceConfig, pillar, bucketKey),
    getPillarDefault(serviceConfig, pillar),
    pickPositive(serviceRetentionInDays),
    getBucketValue(projectConfig, pillar, bucketKey),
    getPillarDefault(projectConfig, pillar),
    pickPositive(projectRetentionInDays),
  ];

  let resolved: number = HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS;

  for (const value of candidates) {
    if (value !== null) {
      resolved = value;
      break;
    }
  }

  const max: number | null = pickPositive(maxRetentionInDays);

  return max !== null ? Math.min(resolved, max) : resolved;
}
