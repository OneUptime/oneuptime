import LogSeverity from "../Log/LogSeverity";
import { SpanStatus } from "../../Models/AnalyticsModels/Span";
import TelemetryRetentionConfig, {
  HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS,
} from "./TelemetryRetentionConfig";

/*
 * Server-wide maximum and default telemetry retention, with optional
 * per-project exceptions (issue #11838).
 *
 *   - Admin Dashboard > Settings > Data Retention (GlobalConfig):
 *     - maxTelemetryRetentionInDays: the longest any project may keep
 *       telemetry (logs, traces, metrics, profiles and security events).
 *     - defaultTelemetryRetentionInDays: what new projects start with
 *       (otherwise 15 days). Cannot exceed the maximum.
 *   - Admin Dashboard > Projects > a project (Project):
 *     - maxTelemetryRetentionInDays: optional per-project exception. Empty
 *       inherits the server-wide maximum; 0 exempts the project (no limit);
 *       a positive integer sets that project's own maximum.
 *
 * Session replay is deliberately outside these limits: it has its own
 * fixed allowed retention set (SessionReplayRetention).
 *
 * React-free and import-light so ingest, services, APIs, the Dashboard and
 * the Admin Dashboard all share one vocabulary.
 */

export const TELEMETRY_RETENTION_MIN_DAYS: number = 1;
export const TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS: number = 3650;

export const TELEMETRY_RETENTION_SERVER_LIMITS_ROUTE: string =
  "telemetry-retention-limits";

export const GLOBAL_CONFIG_MAX_TELEMETRY_RETENTION_COLUMN: string =
  "maxTelemetryRetentionInDays";
export const GLOBAL_CONFIG_DEFAULT_TELEMETRY_RETENTION_COLUMN: string =
  "defaultTelemetryRetentionInDays";
export const PROJECT_MAX_TELEMETRY_RETENTION_COLUMN: string =
  "maxTelemetryRetentionInDays";

export enum TelemetryRetentionLimitSource {
  Instance = "instance",
  Project = "project",
}

export interface TelemetryRetentionServerLimits {
  maxInDays: number | null;
  defaultInDays: number | null;
}

export const NO_TELEMETRY_RETENTION_SERVER_LIMITS: TelemetryRetentionServerLimits =
  {
    maxInDays: null,
    defaultInDays: null,
  };

export interface EffectiveTelemetryRetentionMaximum {
  maxInDays: number | null;
  source: TelemetryRetentionLimitSource | null;
}

export interface ProjectTelemetryRetentionLimitsAnswer {
  effectiveMaxInDays: number | null;
  source: TelemetryRetentionLimitSource | null;
  serverMaxInDays: number | null;
  projectMaxOverrideInDays: number | null;
}

const formatDays: (days: number) => string = (days: number): string => {
  return `${days}\u00A0${days === 1 ? "day" : "days"}`;
};

/*
 * Lenient read of a stored retention limit in days: whole number >= 1 (or
 * >= 0 when allowZero is true, for a project's 0 = "no limit" exemption),
 * else null. Never throws on read.
 */
export const readTelemetryRetentionLimitDays: (
  value: unknown,
  options?: { allowZero?: boolean | undefined },
) => number | null = (
  value: unknown,
  options?: { allowZero?: boolean | undefined },
): number | null => {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  let parsed: number = NaN;

  if (typeof value === "number") {
    parsed = value;
  } else if (typeof value === "string" && value.trim() !== "") {
    parsed = Number(value.trim());
  }

  if (!Number.isInteger(parsed)) {
    return null;
  }

  const min: number = options?.allowZero ? 0 : TELEMETRY_RETENTION_MIN_DAYS;

  if (parsed < min) {
    return null;
  }

  return parsed;
};

export const readTelemetryRetentionServerLimits: (data: {
  maxTelemetryRetentionInDays?: unknown;
  defaultTelemetryRetentionInDays?: unknown;
}) => TelemetryRetentionServerLimits = (data: {
  maxTelemetryRetentionInDays?: unknown;
  defaultTelemetryRetentionInDays?: unknown;
}): TelemetryRetentionServerLimits => {
  return {
    maxInDays: readTelemetryRetentionLimitDays(
      data.maxTelemetryRetentionInDays,
    ),
    defaultInDays: readTelemetryRetentionLimitDays(
      data.defaultTelemetryRetentionInDays,
    ),
  };
};

/*
 * Effective maximum telemetry retention for a project: its own override
 * wins when set (0 lifts the server-wide maximum), otherwise the
 * server-wide maximum, otherwise none.
 */
export const resolveEffectiveTelemetryRetentionMaximum: (data: {
  serverMaxInDays: number | null | undefined;
  projectMaxOverrideInDays?: number | null | undefined;
}) => EffectiveTelemetryRetentionMaximum = (data: {
  serverMaxInDays: number | null | undefined;
  projectMaxOverrideInDays?: number | null | undefined;
}): EffectiveTelemetryRetentionMaximum => {
  const projectOverride: number | null = readTelemetryRetentionLimitDays(
    data.projectMaxOverrideInDays,
    { allowZero: true },
  );

  if (projectOverride !== null) {
    return {
      maxInDays: projectOverride > 0 ? projectOverride : null,
      source: TelemetryRetentionLimitSource.Project,
    };
  }

  const serverMax: number | null = readTelemetryRetentionLimitDays(
    data.serverMaxInDays,
  );

  if (serverMax !== null) {
    return {
      maxInDays: serverMax,
      source: TelemetryRetentionLimitSource.Instance,
    };
  }

  return { maxInDays: null, source: null };
};

/*
 * Default retention in days for a newly created project: the server's
 * configured default (or 15 when unset), clamped to the server's maximum
 * when one is set.
 */
export const resolveNewProjectTelemetryRetentionDefault: (data: {
  serverDefaultInDays?: number | null | undefined;
  serverMaxInDays?: number | null | undefined;
}) => number = (data: {
  serverDefaultInDays?: number | null | undefined;
  serverMaxInDays?: number | null | undefined;
}): number => {
  const configuredDefault: number | null = readTelemetryRetentionLimitDays(
    data.serverDefaultInDays,
  );
  const base: number =
    configuredDefault ?? HARDCODED_DEFAULT_TELEMETRY_RETENTION_IN_DAYS;
  const serverMax: number | null = readTelemetryRetentionLimitDays(
    data.serverMaxInDays,
  );

  return serverMax !== null ? Math.min(base, serverMax) : base;
};

export const clampTelemetryRetentionDays: (
  days: number,
  maxInDays: number | null | undefined,
) => number = (days: number, maxInDays: number | null | undefined): number => {
  if (
    typeof maxInDays === "number" &&
    Number.isFinite(maxInDays) &&
    maxInDays > 0
  ) {
    return Math.min(days, maxInDays);
  }

  return days;
};

const clampOptionalPositive: (
  value: number | null | undefined,
  maxInDays: number,
) => number | null = (
  value: number | null | undefined,
  maxInDays: number,
): number | null => {
  if (typeof value === "number" && Number.isFinite(value) && value > 0) {
    return Math.min(value, maxInDays);
  }

  return value ?? null;
};

/*
 * Returns a copy of a TelemetryRetentionConfig whose positive values (except
 * sessionReplay, which has its own allowed set) are held to maxInDays.
 */
export const clampTelemetryRetentionConfig: (
  config: TelemetryRetentionConfig | null | undefined,
  maxInDays: number | null | undefined,
) => TelemetryRetentionConfig | null = (
  config: TelemetryRetentionConfig | null | undefined,
  maxInDays: number | null | undefined,
): TelemetryRetentionConfig | null => {
  if (!config) {
    return null;
  }

  if (
    typeof maxInDays !== "number" ||
    !Number.isFinite(maxInDays) ||
    maxInDays <= 0
  ) {
    return config;
  }

  const clamped: TelemetryRetentionConfig = {};

  if (config.logs) {
    const logs: NonNullable<TelemetryRetentionConfig["logs"]> = {};

    if (config.logs.default !== undefined) {
      logs.default = clampOptionalPositive(config.logs.default, maxInDays);
    }

    if (config.logs.bySeverity) {
      const bySeverity: Partial<Record<LogSeverity, number | null>> = {};

      for (const [severity, days] of Object.entries(config.logs.bySeverity)) {
        bySeverity[severity as LogSeverity] =
          clampOptionalPositive(days, maxInDays) ?? null;
      }

      logs.bySeverity = bySeverity;
    }

    clamped.logs = logs;
  }

  if (config.traces) {
    const traces: NonNullable<TelemetryRetentionConfig["traces"]> = {};

    if (config.traces.default !== undefined) {
      traces.default = clampOptionalPositive(config.traces.default, maxInDays);
    }

    if (config.traces.byStatus) {
      const byStatus: Partial<Record<SpanStatus, number | null>> = {};

      for (const [status, days] of Object.entries(config.traces.byStatus)) {
        byStatus[status as unknown as SpanStatus] =
          clampOptionalPositive(days, maxInDays) ?? null;
      }

      traces.byStatus = byStatus;
    }

    clamped.traces = traces;
  }

  if (config.metrics) {
    clamped.metrics = {
      ...(config.metrics.default !== undefined
        ? {
            default: clampOptionalPositive(config.metrics.default, maxInDays),
          }
        : {}),
    };
  }

  if (config.profiles) {
    clamped.profiles = {
      ...(config.profiles.default !== undefined
        ? {
            default: clampOptionalPositive(config.profiles.default, maxInDays),
          }
        : {}),
    };
  }

  if (config.securityEvents) {
    clamped.securityEvents = {
      ...(config.securityEvents.default !== undefined
        ? {
            default: clampOptionalPositive(
              config.securityEvents.default,
              maxInDays,
            ),
          }
        : {}),
    };
  }

  if (config.sessionReplay) {
    clamped.sessionReplay = { ...config.sessionReplay };
  }

  return clamped;
};

/*
 * Strict validation for writing a telemetry retention limit (max or default).
 * Empty (null / undefined / "") clears the setting.
 */
export const getTelemetryRetentionLimitProblem: (data: {
  value: unknown;
  allowZero: boolean;
  label: string;
}) => string | null = (data: {
  value: unknown;
  allowZero: boolean;
  label: string;
}): string | null => {
  if (data.value === null || data.value === undefined || data.value === "") {
    return null;
  }

  let parsed: number = NaN;

  if (typeof data.value === "number") {
    parsed = data.value;
  } else if (typeof data.value === "string" && data.value.trim() !== "") {
    parsed = Number(data.value.trim());
  }

  if (!Number.isInteger(parsed)) {
    return `${data.label} must be a whole number of days.`;
  }

  if (parsed < 0 || (parsed === 0 && !data.allowZero)) {
    return data.allowZero
      ? `${data.label} must be 0 or more days. Use 0 for no limit, or leave it empty for the server maximum.`
      : `${data.label} must be at least ${TELEMETRY_RETENTION_MIN_DAYS}\u00A0day. Leave it empty for no limit.`;
  }

  if (parsed > TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS) {
    return `${data.label} can be at most ${TELEMETRY_RETENTION_MAX_CONFIGURABLE_DAYS.toLocaleString("en-US")}\u00A0days.`;
  }

  return null;
};

export const normalizeTelemetryRetentionLimitValue: (
  value: unknown,
) => number | null = (value: unknown): number | null => {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  return typeof value === "number" ? value : Number(String(value).trim());
};

export const getTelemetryRetentionDefaultProblem: (data: {
  value: unknown;
  maxInDays: number | null;
}) => string | null = (data: {
  value: unknown;
  maxInDays: number | null;
}): string | null => {
  const baseProblem: string | null = getTelemetryRetentionLimitProblem({
    value: data.value,
    allowZero: false,
    label: "Default Telemetry Retention (Days)",
  });

  if (baseProblem) {
    return baseProblem;
  }

  const normalized: number | null = normalizeTelemetryRetentionLimitValue(
    data.value,
  );

  if (
    normalized !== null &&
    data.maxInDays !== null &&
    normalized > data.maxInDays
  ) {
    return `Default Telemetry Retention (Days) (${formatDays(normalized)}) cannot be longer than Maximum Telemetry Retention (Days) (${formatDays(data.maxInDays)}).`;
  }

  return null;
};

export const getTelemetryRetentionDaysAgainstMaxProblem: (data: {
  days: number;
  effectiveMaxInDays: number | null;
  maxSource: TelemetryRetentionLimitSource | null;
  label: string;
}) => string | null = (data: {
  days: number;
  effectiveMaxInDays: number | null;
  maxSource: TelemetryRetentionLimitSource | null;
  label: string;
}): string | null => {
  if (
    data.effectiveMaxInDays === null ||
    data.effectiveMaxInDays <= 0 ||
    data.days <= data.effectiveMaxInDays
  ) {
    return null;
  }

  const whose: string =
    data.maxSource === TelemetryRetentionLimitSource.Project
      ? "this project's maximum telemetry retention"
      : "this server's maximum telemetry retention";

  return `${data.label} (${formatDays(data.days)}) cannot exceed ${whose} of ${formatDays(data.effectiveMaxInDays)}. Set ${data.effectiveMaxInDays} or fewer days.`;
};

const readPositiveNumber: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  if (typeof value === "number") {
    return Number.isFinite(value) && value > 0 ? value : null;
  }

  if (typeof value === "string" && value.trim() !== "") {
    const parsed: number = Number(value.trim());

    return Number.isFinite(parsed) && parsed > 0 ? parsed : null;
  }

  return null;
};

export const getTelemetryRetentionConfigAgainstMaxProblem: (data: {
  config: unknown;
  effectiveMaxInDays: number | null;
  maxSource: TelemetryRetentionLimitSource | null;
}) => string | null = (data: {
  config: unknown;
  effectiveMaxInDays: number | null;
  maxSource: TelemetryRetentionLimitSource | null;
}): string | null => {
  if (
    !data.config ||
    typeof data.config !== "object" ||
    Array.isArray(data.config) ||
    data.effectiveMaxInDays === null ||
    data.effectiveMaxInDays <= 0
  ) {
    return null;
  }

  const config: TelemetryRetentionConfig =
    data.config as TelemetryRetentionConfig;

  const check: (value: unknown, label: string) => string | null = (
    value: unknown,
    label: string,
  ): string | null => {
    const days: number | null = readPositiveNumber(value);

    if (days === null) {
      return null;
    }

    return getTelemetryRetentionDaysAgainstMaxProblem({
      days,
      effectiveMaxInDays: data.effectiveMaxInDays,
      maxSource: data.maxSource,
      label,
    });
  };

  const candidates: Array<[unknown, string]> = [
    [config.logs?.default, "Logs retention"],
    [config.traces?.default, "Traces retention"],
    [config.metrics?.default, "Metrics retention"],
    [config.profiles?.default, "Profiles retention"],
    [config.securityEvents?.default, "Security events retention"],
  ];

  for (const [value, label] of candidates) {
    const problem: string | null = check(value, label);

    if (problem) {
      return problem;
    }
  }

  if (config.logs?.bySeverity && typeof config.logs.bySeverity === "object") {
    for (const [severity, value] of Object.entries(config.logs.bySeverity)) {
      const problem: string | null = check(
        value,
        `Logs (${severity}) retention`,
      );

      if (problem) {
        return problem;
      }
    }
  }

  if (config.traces?.byStatus && typeof config.traces.byStatus === "object") {
    for (const [status, value] of Object.entries(config.traces.byStatus)) {
      const problem: string | null = check(
        value,
        `Traces (${status}) retention`,
      );

      if (problem) {
        return problem;
      }
    }
  }

  return null;
};

/*
 * Reads the JSON returned by GET /project/:id/telemetry-retention-limits
 * leniently on the client side.
 */
export const readProjectTelemetryRetentionLimitsAnswer: (
  value: unknown,
) => ProjectTelemetryRetentionLimitsAnswer | null = (
  value: unknown,
): ProjectTelemetryRetentionLimitsAnswer | null => {
  if (!value || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }

  const record: Record<string, unknown> = value as Record<string, unknown>;
  const rawSource: unknown = record["source"];
  const source: TelemetryRetentionLimitSource | null =
    rawSource === TelemetryRetentionLimitSource.Instance ||
    rawSource === TelemetryRetentionLimitSource.Project
      ? rawSource
      : null;

  return {
    effectiveMaxInDays: readTelemetryRetentionLimitDays(
      record["effectiveMaxInDays"],
    ),
    source: source,
    serverMaxInDays: readTelemetryRetentionLimitDays(record["serverMaxInDays"]),
    projectMaxOverrideInDays: readTelemetryRetentionLimitDays(
      record["projectMaxOverrideInDays"],
      { allowZero: true },
    ),
  };
};
