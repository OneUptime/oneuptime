import ProductType from "../MeteredPlan/ProductType";
import moment from "moment-timezone";

/*
 * Telemetry ingestion budgets: how many bytes of each signal a project - and
 * each ingestion key in it - may send in a budget day, and how fast.
 *
 *   - The instance admin sets a default for every project (Admin Dashboard >
 *     Settings > Ingestion Budgets, GlobalConfig) and may override it for one
 *     project (Admin Dashboard > Projects > a project > Ingestion Budgets).
 *     A project's own admins see their budget but cannot raise it.
 *   - Whoever edits an ingestion key may give the key a budget of its own. It
 *     only subdivides the project's: a key budget above the project's is
 *     refused when it is saved, and held to the project's when the project's
 *     is lowered later.
 *   - Each level may also set a per-second rate, so one burst cannot spend a
 *     day's budget in minutes.
 *
 * Bytes are counted at the size telemetry is stored in, as its usage is: a
 * batch counts its own size, decompressed, until its rows are stored. The
 * counters are in shared Valkey, one per scope, signal and budget day (the
 * server's ou-telemetry, budget_gate.rs and batch_meter.rs). This module is the vocabulary every side
 * shares - the ingest gate, the worker, the API, the Dashboard and the Admin
 * Dashboard - so it is React-free and import-light.
 */

export type TelemetryIngestionBudgetSignal =
  | ProductType.Logs
  | ProductType.Traces
  | ProductType.Metrics
  | ProductType.Profiles
  | ProductType.SecurityEvents;

/*
 * The signals a budget can be set for, in the order they are shown. Session
 * replay is not one: it has budgets of its own, a daily byte limit per project
 * and a monthly budget per application, which tell its recorders to stop.
 */
export const TELEMETRY_INGESTION_BUDGET_SIGNALS: ReadonlyArray<TelemetryIngestionBudgetSignal> =
  [
    ProductType.Logs,
    ProductType.Traces,
    ProductType.Metrics,
    ProductType.Profiles,
    ProductType.SecurityEvents,
  ];

export const isTelemetryIngestionBudgetSignal: (
  value: unknown,
) => value is TelemetryIngestionBudgetSignal = (
  value: unknown,
): value is TelemetryIngestionBudgetSignal => {
  return TELEMETRY_INGESTION_BUDGET_SIGNALS.includes(
    value as TelemetryIngestionBudgetSignal,
  );
};

/*
 * How a signal is spelled in the counters' keys and in the `signal`
 * attribute of the published budget metrics.
 */
const SIGNAL_SLUGS: Record<TelemetryIngestionBudgetSignal, string> = {
  [ProductType.Logs]: "logs",
  [ProductType.Traces]: "traces",
  [ProductType.Metrics]: "metrics",
  [ProductType.Profiles]: "profiles",
  [ProductType.SecurityEvents]: "security-events",
};

// How a signal reads inside a sentence: "the project's daily logs budget".
const SIGNAL_WORDS: Record<TelemetryIngestionBudgetSignal, string> = {
  [ProductType.Logs]: "logs",
  [ProductType.Traces]: "traces",
  [ProductType.Metrics]: "metrics",
  [ProductType.Profiles]: "profiles",
  [ProductType.SecurityEvents]: "security events",
};

export const getTelemetryIngestionBudgetSignalSlug: (
  signal: TelemetryIngestionBudgetSignal,
) => string = (signal: TelemetryIngestionBudgetSignal): string => {
  return SIGNAL_SLUGS[signal];
};

export const getTelemetryIngestionBudgetSignalFromSlug: (
  slug: string,
) => TelemetryIngestionBudgetSignal | null = (
  slug: string,
): TelemetryIngestionBudgetSignal | null => {
  for (const signal of TELEMETRY_INGESTION_BUDGET_SIGNALS) {
    if (SIGNAL_SLUGS[signal] === slug) {
      return signal;
    }
  }

  return null;
};

// The slug used in Valkey keys and metric `signal` attribute for a project's total across all signals.
export const TELEMETRY_INGESTION_BUDGET_TOTAL_SIGNAL_SLUG: string = "total";

export const getTelemetryIngestionBudgetSignalWords: (
  signal: TelemetryIngestionBudgetSignal,
) => string = (signal: TelemetryIngestionBudgetSignal): string => {
  return SIGNAL_WORDS[signal];
};

/*
 * The columns each level stores a signal's limits in. The same names on
 * GlobalConfig (the instance default), Project (one project's override) and
 * TelemetryIngestionKey (one key's own budget), so every reader and writer
 * walks one table.
 */
export interface TelemetryIngestionBudgetColumnNames {
  dailyBudgetInGB: string;
  rateLimitInMBPerSecond: string;
}

export const TELEMETRY_INGESTION_BUDGET_COLUMNS: Record<
  TelemetryIngestionBudgetSignal,
  TelemetryIngestionBudgetColumnNames
> = {
  [ProductType.Logs]: {
    dailyBudgetInGB: "logsDailyIngestionBudgetInGB",
    rateLimitInMBPerSecond: "logsIngestionRateLimitInMBPerSecond",
  },
  [ProductType.Traces]: {
    dailyBudgetInGB: "tracesDailyIngestionBudgetInGB",
    rateLimitInMBPerSecond: "tracesIngestionRateLimitInMBPerSecond",
  },
  [ProductType.Metrics]: {
    dailyBudgetInGB: "metricsDailyIngestionBudgetInGB",
    rateLimitInMBPerSecond: "metricsIngestionRateLimitInMBPerSecond",
  },
  [ProductType.Profiles]: {
    dailyBudgetInGB: "profilesDailyIngestionBudgetInGB",
    rateLimitInMBPerSecond: "profilesIngestionRateLimitInMBPerSecond",
  },
  [ProductType.SecurityEvents]: {
    dailyBudgetInGB: "securityEventsDailyIngestionBudgetInGB",
    rateLimitInMBPerSecond: "securityEventsIngestionRateLimitInMBPerSecond",
  },
};

export const TELEMETRY_INGESTION_BUDGET_DAILY_COLUMN_NAMES: ReadonlyArray<string> =
  TELEMETRY_INGESTION_BUDGET_SIGNALS.map(
    (signal: TelemetryIngestionBudgetSignal): string => {
      return TELEMETRY_INGESTION_BUDGET_COLUMNS[signal].dailyBudgetInGB;
    },
  );

export const TELEMETRY_INGESTION_BUDGET_RATE_COLUMN_NAMES: ReadonlyArray<string> =
  TELEMETRY_INGESTION_BUDGET_SIGNALS.map(
    (signal: TelemetryIngestionBudgetSignal): string => {
      return TELEMETRY_INGESTION_BUDGET_COLUMNS[signal].rateLimitInMBPerSecond;
    },
  );

export const TELEMETRY_INGESTION_BUDGET_COLUMN_NAMES: ReadonlyArray<string> = [
  ...TELEMETRY_INGESTION_BUDGET_DAILY_COLUMN_NAMES,
  ...TELEMETRY_INGESTION_BUDGET_RATE_COLUMN_NAMES,
];

/*
 * Total across-all-signals budget and rate columns on GlobalConfig (instance
 * default) and Project (per-project override, master admin only).
 */
export const TELEMETRY_INGESTION_BUDGET_TOTAL_DAILY_COLUMN: string =
  "totalDailyIngestionBudgetInGB";
export const TELEMETRY_INGESTION_BUDGET_TOTAL_RATE_COLUMN: string =
  "totalIngestionRateLimitInMBPerSecond";
export const TELEMETRY_INGESTION_BUDGET_TOTAL_COLUMN_NAMES: ReadonlyArray<string> =
  [
    TELEMETRY_INGESTION_BUDGET_TOTAL_DAILY_COLUMN,
    TELEMETRY_INGESTION_BUDGET_TOTAL_RATE_COLUMN,
  ];

/*
 * Per-signal daily budget share columns on Project, written by Project Owners
 * and Project Admins to split the project's total or admin-set budgets by
 * signal (issue #11838).
 */
export const TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMNS: Record<
  TelemetryIngestionBudgetSignal,
  string
> = {
  [ProductType.Logs]: "projectLogsDailyIngestionBudgetInGB",
  [ProductType.Traces]: "projectTracesDailyIngestionBudgetInGB",
  [ProductType.Metrics]: "projectMetricsDailyIngestionBudgetInGB",
  [ProductType.Profiles]: "projectProfilesDailyIngestionBudgetInGB",
  [ProductType.SecurityEvents]: "projectSecurityEventsDailyIngestionBudgetInGB",
};

export const TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMN_NAMES: ReadonlyArray<string> =
  TELEMETRY_INGESTION_BUDGET_SIGNALS.map(
    (signal: TelemetryIngestionBudgetSignal): string => {
      return TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMNS[signal];
    },
  );

export const TELEMETRY_INGESTION_BUDGET_INSTANCE_COLUMN_NAMES: ReadonlyArray<string> =
  [
    ...TELEMETRY_INGESTION_BUDGET_COLUMN_NAMES,
    ...TELEMETRY_INGESTION_BUDGET_TOTAL_COLUMN_NAMES,
  ];

export const TELEMETRY_INGESTION_BUDGET_PROJECT_ALL_COLUMN_NAMES: ReadonlyArray<string> =
  [
    ...TELEMETRY_INGESTION_BUDGET_COLUMN_NAMES,
    ...TELEMETRY_INGESTION_BUDGET_TOTAL_COLUMN_NAMES,
    ...TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMN_NAMES,
  ];

/*
 * The instance-wide settings beside the default budgets: when the budget day
 * starts again, in which time zone, and at what share of a budget the
 * project is warned. GlobalConfig only.
 */
export const TELEMETRY_INGESTION_BUDGET_WARNING_PERCENT_COLUMN: string =
  "telemetryIngestionBudgetWarningPercent";
export const TELEMETRY_INGESTION_BUDGET_RESET_TIME_COLUMN: string =
  "telemetryIngestionBudgetResetTime";
export const TELEMETRY_INGESTION_BUDGET_RESET_TIMEZONE_COLUMN: string =
  "telemetryIngestionBudgetResetTimezone";

/*
 * "GB" is GiB, as on the Usage page and in session replay's budgets: a usage
 * figure and the budget it is measured against are in the same unit. "MB"
 * likewise is MiB.
 */
export const TELEMETRY_INGESTION_BUDGET_BYTES_PER_GB: number =
  1024 * 1024 * 1024;
export const TELEMETRY_INGESTION_BUDGET_BYTES_PER_MB: number = 1024 * 1024;

/*
 * The largest values a budget or a rate may be saved with: a petabyte a day,
 * a terabyte a second. Far past anything one project sends; they only keep a
 * typo from turning into a number that is not one.
 */
export const TELEMETRY_INGESTION_BUDGET_MAX_DAILY_GB: number = 1_000_000;
export const TELEMETRY_INGESTION_BUDGET_MAX_RATE_MB_PER_SECOND: number = 1_000_000;

export const telemetryIngestionBudgetGBToBytes: (
  gigabytes: number,
) => number = (gigabytes: number): number => {
  return Math.floor(gigabytes * TELEMETRY_INGESTION_BUDGET_BYTES_PER_GB);
};

export const telemetryIngestionBudgetMBToBytes: (
  megabytes: number,
) => number = (megabytes: number): number => {
  return Math.floor(megabytes * TELEMETRY_INGESTION_BUDGET_BYTES_PER_MB);
};

/*
 * One signal's limits as a row stores them. null is "not set": the instance
 * default for a project, no budget of its own for a key, none at all for
 * the instance. On a project, 0 is "no limit for this project", which is how
 * an instance admin exempts one project from the default.
 */
export interface TelemetryIngestionBudgetStoredLimits {
  dailyBudgetInGB: number | null;
  rateLimitInMBPerSecond: number | null;
}

export type TelemetryIngestionBudgetStoredSettings = Record<
  TelemetryIngestionBudgetSignal,
  TelemetryIngestionBudgetStoredLimits
>;

export const getEmptyTelemetryIngestionBudgetStoredSettings: () => TelemetryIngestionBudgetStoredSettings =
  (): TelemetryIngestionBudgetStoredSettings => {
    const settings: Partial<TelemetryIngestionBudgetStoredSettings> = {};

    for (const signal of TELEMETRY_INGESTION_BUDGET_SIGNALS) {
      settings[signal] = {
        dailyBudgetInGB: null,
        rateLimitInMBPerSecond: null,
      };
    }

    return settings as TelemetryIngestionBudgetStoredSettings;
  };

/*
 * A stored value as a number, or null. Lenient, as a read must be: a decimal
 * column arrives as a string from some drivers, and anything negative, not a
 * number or not finite is read as not set - the direction in which a bad row
 * changes nothing, rather than blocking a signal.
 */
export const readTelemetryIngestionBudgetStoredValue: (
  value: unknown,
) => number | null = (value: unknown): number | null => {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  let parsed: number = NaN;

  if (typeof value === "number") {
    parsed = value;
  } else if (typeof value === "string") {
    parsed = value.trim() === "" ? NaN : Number(value.trim());
  } else if (
    typeof value === "object" &&
    "value" in (value as Record<string, unknown>)
  ) {
    // A Decimal, as the model layer wraps a decimal column.
    parsed = Number((value as Record<string, unknown>)["value"]);
  }

  if (!Number.isFinite(parsed) || parsed < 0) {
    return null;
  }

  return parsed;
};

// The budget columns of a GlobalConfig, Project or TelemetryIngestionKey row.
export const readTelemetryIngestionBudgetStoredSettings: (
  row: unknown,
) => TelemetryIngestionBudgetStoredSettings = (
  row: unknown,
): TelemetryIngestionBudgetStoredSettings => {
  const settings: TelemetryIngestionBudgetStoredSettings =
    getEmptyTelemetryIngestionBudgetStoredSettings();

  if (!row || typeof row !== "object") {
    return settings;
  }

  const record: Record<string, unknown> = row as Record<string, unknown>;

  for (const signal of TELEMETRY_INGESTION_BUDGET_SIGNALS) {
    const columns: TelemetryIngestionBudgetColumnNames =
      TELEMETRY_INGESTION_BUDGET_COLUMNS[signal];

    settings[signal] = {
      dailyBudgetInGB: readTelemetryIngestionBudgetStoredValue(
        record[columns.dailyBudgetInGB],
      ),
      rateLimitInMBPerSecond: readTelemetryIngestionBudgetStoredValue(
        record[columns.rateLimitInMBPerSecond],
      ),
    };
  }

  return settings;
};

export type TelemetryIngestionBudgetProjectSignalShares = Record<
  TelemetryIngestionBudgetSignal,
  number | null
>;

export const getEmptyTelemetryIngestionBudgetTotalLimits: () => TelemetryIngestionBudgetStoredLimits =
  (): TelemetryIngestionBudgetStoredLimits => {
    return {
      dailyBudgetInGB: null,
      rateLimitInMBPerSecond: null,
    };
  };

export const getEmptyTelemetryIngestionBudgetProjectSignalShares: () => TelemetryIngestionBudgetProjectSignalShares =
  (): TelemetryIngestionBudgetProjectSignalShares => {
    const shares: Partial<TelemetryIngestionBudgetProjectSignalShares> = {};

    for (const signal of TELEMETRY_INGESTION_BUDGET_SIGNALS) {
      shares[signal] = null;
    }

    return shares as TelemetryIngestionBudgetProjectSignalShares;
  };

export const readTelemetryIngestionBudgetStoredTotalLimits: (
  row: unknown,
) => TelemetryIngestionBudgetStoredLimits = (
  row: unknown,
): TelemetryIngestionBudgetStoredLimits => {
  if (!row || typeof row !== "object") {
    return getEmptyTelemetryIngestionBudgetTotalLimits();
  }

  const record: Record<string, unknown> = row as Record<string, unknown>;

  return {
    dailyBudgetInGB: readTelemetryIngestionBudgetStoredValue(
      record[TELEMETRY_INGESTION_BUDGET_TOTAL_DAILY_COLUMN],
    ),
    rateLimitInMBPerSecond: readTelemetryIngestionBudgetStoredValue(
      record[TELEMETRY_INGESTION_BUDGET_TOTAL_RATE_COLUMN],
    ),
  };
};

export const readTelemetryIngestionBudgetProjectSignalShares: (
  row: unknown,
) => TelemetryIngestionBudgetProjectSignalShares = (
  row: unknown,
): TelemetryIngestionBudgetProjectSignalShares => {
  const shares: TelemetryIngestionBudgetProjectSignalShares =
    getEmptyTelemetryIngestionBudgetProjectSignalShares();

  if (!row || typeof row !== "object") {
    return shares;
  }

  const record: Record<string, unknown> = row as Record<string, unknown>;

  for (const signal of TELEMETRY_INGESTION_BUDGET_SIGNALS) {
    const value: number | null = readTelemetryIngestionBudgetStoredValue(
      record[TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMNS[signal]],
    );

    shares[signal] = value !== null && value > 0 ? value : null;
  }

  return shares;
};

export const hasAnyTelemetryIngestionBudgetTotalSetting: (
  total: TelemetryIngestionBudgetStoredLimits | null | undefined,
) => boolean = (
  total: TelemetryIngestionBudgetStoredLimits | null | undefined,
): boolean => {
  return Boolean(
    total &&
      (total.dailyBudgetInGB !== null || total.rateLimitInMBPerSecond !== null),
  );
};

export const hasAnyTelemetryIngestionBudgetProjectSignalShare: (
  shares: TelemetryIngestionBudgetProjectSignalShares | null | undefined,
) => boolean = (
  shares: TelemetryIngestionBudgetProjectSignalShares | null | undefined,
): boolean => {
  if (!shares) {
    return false;
  }

  return TELEMETRY_INGESTION_BUDGET_SIGNALS.some(
    (signal: TelemetryIngestionBudgetSignal): boolean => {
      return shares[signal] !== null && shares[signal]! > 0;
    },
  );
};

// Whether any signal of these settings has a limit set (0 counts as set).
export const hasAnyTelemetryIngestionBudgetSetting: (
  settings: TelemetryIngestionBudgetStoredSettings | null,
) => boolean = (
  settings: TelemetryIngestionBudgetStoredSettings | null,
): boolean => {
  if (!settings) {
    return false;
  }

  return TELEMETRY_INGESTION_BUDGET_SIGNALS.some(
    (signal: TelemetryIngestionBudgetSignal): boolean => {
      return (
        settings[signal].dailyBudgetInGB !== null ||
        settings[signal].rateLimitInMBPerSecond !== null
      );
    },
  );
};

export enum TelemetryIngestionBudgetScope {
  Project = "project",
  IngestionKey = "ingestion-key",
  /*
   * A team's or a label's budget inside the project (issue #6386): the
   * telemetry of the services the team owns, or that carry the label.
   * Counted in the telemetry worker, where a batch's resources are known.
   */
  Team = "team",
  Label = "label",
}

// The scopes of a team or a label budget.
export const TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SCOPES: ReadonlyArray<TelemetryIngestionBudgetScope> =
  [TelemetryIngestionBudgetScope.Team, TelemetryIngestionBudgetScope.Label];

export const isTelemetryIngestionTeamLabelBudgetScope: (
  value: unknown,
) => boolean = (value: unknown): boolean => {
  return TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SCOPES.includes(
    value as TelemetryIngestionBudgetScope,
  );
};

// Where a limit in force comes from.
export enum TelemetryIngestionBudgetLimitSource {
  Instance = "instance",
  Project = "project",
  // A per-signal share set by Project Owners or Project Admins (#11838).
  ProjectShare = "project-share",
  IngestionKey = "ingestion-key",
  Team = "team",
  Label = "label",
}

/*
 * A limit in force: bytes (a day's budget) or bytes per second (a rate), and
 * where it was set. bytes null is "no limit"; source is null then too, except
 * when a project's override of 0 lifted the instance default (source
 * Project, bytes null).
 */
export interface TelemetryIngestionBudgetLimit {
  bytes: number | null;
  source: TelemetryIngestionBudgetLimitSource | null;
}

export interface TelemetryIngestionBudgetResolvedScope {
  dailyBudget: TelemetryIngestionBudgetLimit;
  rateLimit: TelemetryIngestionBudgetLimit;
}

export interface TelemetryIngestionBudgetResolved {
  project: TelemetryIngestionBudgetResolvedScope;
  // null when the request came with no ingestion key, or the key sets nothing.
  ingestionKey: TelemetryIngestionBudgetResolvedScope | null;
  /*
   * Total budget across all signals combined (issue #11838). Populated by
   * resolveTelemetryIngestionBudget; no limit when neither instance nor
   * project sets a total.
   */
  projectTotal?: TelemetryIngestionBudgetResolvedScope | undefined;
  /*
   * The instance/project admin's own per-signal daily budget before applying
   * a tighter project-admin signal share, so callers can know the admin cap.
   */
  adminProjectDailyBudget?: TelemetryIngestionBudgetLimit | undefined;
}

const NO_LIMIT: TelemetryIngestionBudgetLimit = { bytes: null, source: null };

export const getTighterTelemetryIngestionBudgetLimit: (
  first: TelemetryIngestionBudgetLimit,
  second: TelemetryIngestionBudgetLimit,
) => TelemetryIngestionBudgetLimit = (
  first: TelemetryIngestionBudgetLimit,
  second: TelemetryIngestionBudgetLimit,
): TelemetryIngestionBudgetLimit => {
  if (first.bytes === null) {
    return second;
  }

  if (second.bytes === null) {
    return first;
  }

  return first.bytes <= second.bytes ? first : second;
};

/*
 * A project's limit for one signal and kind: its own override when the
 * instance admin set one (0 lifts the default), else the instance default,
 * else none.
 */
const resolveProjectLimit: (data: {
  override: number | null;
  instanceDefault: number | null;
  toBytes: (value: number) => number;
}) => TelemetryIngestionBudgetLimit = (data: {
  override: number | null;
  instanceDefault: number | null;
  toBytes: (value: number) => number;
}): TelemetryIngestionBudgetLimit => {
  if (data.override !== null) {
    const bytes: number = data.toBytes(data.override);

    return {
      bytes: bytes > 0 ? bytes : null,
      source: TelemetryIngestionBudgetLimitSource.Project,
    };
  }

  if (data.instanceDefault !== null) {
    const bytes: number = data.toBytes(data.instanceDefault);

    if (bytes > 0) {
      return {
        bytes: bytes,
        source: TelemetryIngestionBudgetLimitSource.Instance,
      };
    }
  }

  return NO_LIMIT;
};

// A project's total across-all-signals daily budget and rate limit.
export const resolveTelemetryIngestionTotalBudget: (data: {
  instance: TelemetryIngestionBudgetStoredLimits | null | undefined;
  project: TelemetryIngestionBudgetStoredLimits | null | undefined;
}) => TelemetryIngestionBudgetResolvedScope = (data: {
  instance: TelemetryIngestionBudgetStoredLimits | null | undefined;
  project: TelemetryIngestionBudgetStoredLimits | null | undefined;
}): TelemetryIngestionBudgetResolvedScope => {
  return {
    dailyBudget: resolveProjectLimit({
      override: data.project?.dailyBudgetInGB ?? null,
      instanceDefault: data.instance?.dailyBudgetInGB ?? null,
      toBytes: telemetryIngestionBudgetGBToBytes,
    }),
    rateLimit: resolveProjectLimit({
      override: data.project?.rateLimitInMBPerSecond ?? null,
      instanceDefault: data.instance?.rateLimitInMBPerSecond ?? null,
      toBytes: telemetryIngestionBudgetMBToBytes,
    }),
  };
};

/*
 * Resolves a project-admin signal share against the admin's per-signal cap
 * and the project's total cap:
 *   - Admin per-signal limit <= share -> admin limit wins.
 *   - Total budget < share -> held to the total budget (e.g. if admin lowered
 *     total afterwards).
 *   - Otherwise -> the project admin's share applies.
 */
const resolveProjectSignalDailyBudget: (data: {
  adminSignalDaily: TelemetryIngestionBudgetLimit;
  projectTotalDaily: TelemetryIngestionBudgetLimit;
  projectShareInGB: number | null;
}) => TelemetryIngestionBudgetLimit = (data: {
  adminSignalDaily: TelemetryIngestionBudgetLimit;
  projectTotalDaily: TelemetryIngestionBudgetLimit;
  projectShareInGB: number | null;
}): TelemetryIngestionBudgetLimit => {
  if (data.projectShareInGB === null) {
    return data.adminSignalDaily;
  }

  const shareBytes: number = telemetryIngestionBudgetGBToBytes(
    data.projectShareInGB,
  );

  if (shareBytes <= 0) {
    return data.adminSignalDaily;
  }

  if (
    data.adminSignalDaily.bytes !== null &&
    data.adminSignalDaily.bytes <= shareBytes
  ) {
    return data.adminSignalDaily;
  }

  if (
    data.projectTotalDaily.bytes !== null &&
    data.projectTotalDaily.bytes < shareBytes
  ) {
    return data.projectTotalDaily;
  }

  return {
    bytes: shareBytes,
    source: TelemetryIngestionBudgetLimitSource.ProjectShare,
  };
};

/*
 * A key's limit: its own, held to the project's. A key budget saved above the
 * project's is refused when it is saved, but the project's can be lowered
 * afterwards, so it is held here too: a key can only ever subdivide its
 * project's budget.
 */
const resolveKeyLimit: (data: {
  own: number | null;
  projectLimit: TelemetryIngestionBudgetLimit;
  toBytes: (value: number) => number;
}) => TelemetryIngestionBudgetLimit = (data: {
  own: number | null;
  projectLimit: TelemetryIngestionBudgetLimit;
  toBytes: (value: number) => number;
}): TelemetryIngestionBudgetLimit => {
  if (data.own === null) {
    return NO_LIMIT;
  }

  const bytes: number = data.toBytes(data.own);

  if (bytes <= 0) {
    return NO_LIMIT;
  }

  if (data.projectLimit.bytes !== null && data.projectLimit.bytes < bytes) {
    return data.projectLimit;
  }

  return {
    bytes: bytes,
    source: TelemetryIngestionBudgetLimitSource.IngestionKey,
  };
};

// The limits in force for one signal, from the levels' stored values.
export const resolveTelemetryIngestionBudget: (data: {
  signal: TelemetryIngestionBudgetSignal;
  instance: TelemetryIngestionBudgetStoredSettings | null;
  project: TelemetryIngestionBudgetStoredSettings | null;
  ingestionKey: TelemetryIngestionBudgetStoredSettings | null;
  instanceTotal?: TelemetryIngestionBudgetStoredLimits | null | undefined;
  projectTotal?: TelemetryIngestionBudgetStoredLimits | null | undefined;
  projectSignalShares?:
    | TelemetryIngestionBudgetProjectSignalShares
    | null
    | undefined;
}) => TelemetryIngestionBudgetResolved = (data: {
  signal: TelemetryIngestionBudgetSignal;
  instance: TelemetryIngestionBudgetStoredSettings | null;
  project: TelemetryIngestionBudgetStoredSettings | null;
  ingestionKey: TelemetryIngestionBudgetStoredSettings | null;
  instanceTotal?: TelemetryIngestionBudgetStoredLimits | null | undefined;
  projectTotal?: TelemetryIngestionBudgetStoredLimits | null | undefined;
  projectSignalShares?:
    | TelemetryIngestionBudgetProjectSignalShares
    | null
    | undefined;
}): TelemetryIngestionBudgetResolved => {
  const instance: TelemetryIngestionBudgetStoredLimits | null = data.instance
    ? data.instance[data.signal]
    : null;
  const project: TelemetryIngestionBudgetStoredLimits | null = data.project
    ? data.project[data.signal]
    : null;
  const key: TelemetryIngestionBudgetStoredLimits | null = data.ingestionKey
    ? data.ingestionKey[data.signal]
    : null;

  const totalScope: TelemetryIngestionBudgetResolvedScope =
    resolveTelemetryIngestionTotalBudget({
      instance: data.instanceTotal ?? null,
      project: data.projectTotal ?? null,
    });

  const adminSignalDaily: TelemetryIngestionBudgetLimit = resolveProjectLimit({
    override: project?.dailyBudgetInGB ?? null,
    instanceDefault: instance?.dailyBudgetInGB ?? null,
    toBytes: telemetryIngestionBudgetGBToBytes,
  });

  const projectScope: TelemetryIngestionBudgetResolvedScope = {
    dailyBudget: resolveProjectSignalDailyBudget({
      adminSignalDaily: adminSignalDaily,
      projectTotalDaily: totalScope.dailyBudget,
      projectShareInGB: data.projectSignalShares?.[data.signal] ?? null,
    }),
    rateLimit: resolveProjectLimit({
      override: project?.rateLimitInMBPerSecond ?? null,
      instanceDefault: instance?.rateLimitInMBPerSecond ?? null,
      toBytes: telemetryIngestionBudgetMBToBytes,
    }),
  };

  if (!key) {
    return {
      project: projectScope,
      ingestionKey: null,
      projectTotal: totalScope,
      adminProjectDailyBudget: adminSignalDaily,
    };
  }

  const keyDailyCeiling: TelemetryIngestionBudgetLimit =
    getTighterTelemetryIngestionBudgetLimit(
      projectScope.dailyBudget,
      totalScope.dailyBudget,
    );
  const keyRateCeiling: TelemetryIngestionBudgetLimit =
    getTighterTelemetryIngestionBudgetLimit(
      projectScope.rateLimit,
      totalScope.rateLimit,
    );

  const keyScope: TelemetryIngestionBudgetResolvedScope = {
    dailyBudget: resolveKeyLimit({
      own: key.dailyBudgetInGB,
      projectLimit: keyDailyCeiling,
      toBytes: telemetryIngestionBudgetGBToBytes,
    }),
    rateLimit: resolveKeyLimit({
      own: key.rateLimitInMBPerSecond,
      projectLimit: keyRateCeiling,
      toBytes: telemetryIngestionBudgetMBToBytes,
    }),
  };

  const keySetsAnything: boolean =
    keyScope.dailyBudget.bytes !== null || keyScope.rateLimit.bytes !== null;

  return {
    project: projectScope,
    ingestionKey: keySetsAnything ? keyScope : null,
    projectTotal: totalScope,
    adminProjectDailyBudget: adminSignalDaily,
  };
};

// Whether anything is limited at all: no limit means no counting either.
export const isTelemetryIngestionBudgetLimited: (
  resolved: TelemetryIngestionBudgetResolved,
) => boolean = (resolved: TelemetryIngestionBudgetResolved): boolean => {
  return (
    resolved.project.dailyBudget.bytes !== null ||
    resolved.project.rateLimit.bytes !== null ||
    resolved.ingestionKey !== null ||
    (resolved.projectTotal?.dailyBudget.bytes ?? null) !== null ||
    (resolved.projectTotal?.rateLimit.bytes ?? null) !== null
  );
};

/*
 * TEAM AND LABEL BUDGETS (issue #6386): a daily budget, inside the project,
 * for the telemetry of the services a team owns, or of the services that
 * carry a label - so one team's runaway service stops at its team's budget
 * while the rest of the project keeps sending, even when every team sends
 * through one shared collector and ingestion key.
 *
 * Counted in the telemetry worker, not on the request path: an ingest
 * request is never decoded there, so whose telemetry it carries is only
 * known once the worker has filed each of its resources under its service
 * (TelemetryIngestAttribution). Which shapes what they are:
 *
 *   - only the signals whose telemetry is filed under a service: logs,
 *     traces, metrics and profiles, not security events;
 *   - a daily budget and no rate: by then the sender has been answered, so
 *     a burst over a rate could only be lost, as on MQTT;
 *   - once one is used up, that team's or label's telemetry of the signal
 *     is dropped until the budget resets, and the sender is not told. What
 *     is dropped no longer counts against the project's budget either, so a
 *     runaway service cannot use up the budget of every other team.
 *
 * A team's or label's budget only subdivides the project's: one above the
 * project's is refused when it is saved, and held to the project's when the
 * project's is lowered later - as an ingestion key's is.
 */
export const TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SIGNALS: ReadonlyArray<TelemetryIngestionBudgetSignal> =
  [
    ProductType.Logs,
    ProductType.Traces,
    ProductType.Metrics,
    ProductType.Profiles,
  ];

export const isTelemetryIngestionTeamLabelBudgetSignal: (
  value: unknown,
) => value is TelemetryIngestionBudgetSignal = (
  value: unknown,
): value is TelemetryIngestionBudgetSignal => {
  return TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SIGNALS.includes(
    value as TelemetryIngestionBudgetSignal,
  );
};

/*
 * The daily budget in force for a team or a label: its own, held to the
 * project's (a project budget lowered below it holds it too), or none.
 */
export const resolveTelemetryIngestionTeamLabelBudget: (data: {
  scope: TelemetryIngestionBudgetScope;
  ownDailyBudgetInGB: number | null;
  projectDailyBudget: TelemetryIngestionBudgetLimit;
}) => TelemetryIngestionBudgetLimit = (data: {
  scope: TelemetryIngestionBudgetScope;
  ownDailyBudgetInGB: number | null;
  projectDailyBudget: TelemetryIngestionBudgetLimit;
}): TelemetryIngestionBudgetLimit => {
  if (data.ownDailyBudgetInGB === null) {
    return NO_LIMIT;
  }

  const bytes: number = telemetryIngestionBudgetGBToBytes(
    data.ownDailyBudgetInGB,
  );

  if (bytes <= 0) {
    return NO_LIMIT;
  }

  if (
    data.projectDailyBudget.bytes !== null &&
    data.projectDailyBudget.bytes < bytes
  ) {
    return data.projectDailyBudget;
  }

  return {
    bytes: bytes,
    source:
      data.scope === TelemetryIngestionBudgetScope.Label
        ? TelemetryIngestionBudgetLimitSource.Label
        : TelemetryIngestionBudgetLimitSource.Team,
  };
};

export enum TelemetryIngestionBudgetValueKind {
  DailyBudget = "daily-budget",
  RateLimit = "rate-limit",
}

/*
 * What is wrong with a value someone is saving as a budget or a rate, or null
 * when it may be saved. Empty is always allowed (not set). 0 only where it
 * means something: on a project, "no limit for this project".
 */
export const getTelemetryIngestionBudgetValueProblem: (data: {
  value: unknown;
  kind: TelemetryIngestionBudgetValueKind;
  allowZero: boolean;
}) => string | null = (data: {
  value: unknown;
  kind: TelemetryIngestionBudgetValueKind;
  allowZero: boolean;
}): string | null => {
  if (data.value === null || data.value === undefined || data.value === "") {
    return null;
  }

  const isDaily: boolean =
    data.kind === TelemetryIngestionBudgetValueKind.DailyBudget;
  const unit: string = isDaily ? "GB per day" : "MB per second";
  const max: number = isDaily
    ? TELEMETRY_INGESTION_BUDGET_MAX_DAILY_GB
    : TELEMETRY_INGESTION_BUDGET_MAX_RATE_MB_PER_SECOND;
  const what: string = isDaily ? "A daily budget" : "A rate limit";

  let value: number = NaN;

  if (typeof data.value === "number") {
    value = data.value;
  } else if (typeof data.value === "string" && data.value.trim() !== "") {
    value = Number(data.value.trim());
  }

  if (!Number.isFinite(value)) {
    return `${what} must be a number of ${unit}.`;
  }

  if (value < 0 || (value === 0 && !data.allowZero)) {
    return data.allowZero
      ? `${what} must be 0 or more ${unit}. Use 0 for no limit, or leave it empty for the instance default.`
      : `${what} must be more than 0\u00A0${unit}. Leave it empty for no limit.`;
  }

  if (value > max) {
    return `${what} can be at most ${max.toLocaleString("en-US")}\u00A0${unit}.`;
  }

  const bytes: number = isDaily
    ? telemetryIngestionBudgetGBToBytes(value)
    : telemetryIngestionBudgetMBToBytes(value);

  if (value > 0 && bytes < 1) {
    return `${what} must be at least one byte.`;
  }

  return null;
};

// A value that passed getTelemetryIngestionBudgetValueProblem, as stored.
export const normalizeTelemetryIngestionBudgetValue: (
  value: unknown,
) => number | null = (value: unknown): number | null => {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  return typeof value === "number" ? value : Number(String(value).trim());
};

/*
 * When the budget day starts again, and where. A reset time is a local time
 * of day, HH:MM on the 24-hour clock, in an IANA time zone: the default is
 * midnight UTC.
 */
export const TELEMETRY_INGESTION_BUDGET_DEFAULT_RESET_TIME: string = "00:00";
export const TELEMETRY_INGESTION_BUDGET_DEFAULT_TIMEZONE: string = "UTC";

// A project is warned when this share of a budget is used: 80% by default.
export const TELEMETRY_INGESTION_BUDGET_DEFAULT_WARNING_PERCENT: number = 80;
export const TELEMETRY_INGESTION_BUDGET_MIN_WARNING_PERCENT: number = 1;
export const TELEMETRY_INGESTION_BUDGET_MAX_WARNING_PERCENT: number = 99;

const RESET_TIME_PATTERN: RegExp = /^([01]?\d|2[0-3]):([0-5]\d)$/;

interface ParsedResetTime {
  hour: number;
  minute: number;
}

const parseResetTime: (value: unknown) => ParsedResetTime | null = (
  value: unknown,
): ParsedResetTime | null => {
  if (typeof value !== "string") {
    return null;
  }

  const match: RegExpExecArray | null = RESET_TIME_PATTERN.exec(value.trim());

  if (!match) {
    return null;
  }

  return { hour: Number(match[1]), minute: Number(match[2]) };
};

const isKnownTimezone: (value: string) => boolean = (
  value: string,
): boolean => {
  return moment.tz.zone(value) !== null;
};

export const getTelemetryIngestionBudgetResetTimeProblem: (
  value: unknown,
) => string | null = (value: unknown): string | null => {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  if (!parseResetTime(value)) {
    return "The reset time must be a time of day on the 24-hour clock, written HH:MM, for example 00:00 or 18:30.";
  }

  return null;
};

export const getTelemetryIngestionBudgetTimezoneProblem: (
  value: unknown,
) => string | null = (value: unknown): string | null => {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  if (typeof value !== "string" || !isKnownTimezone(value.trim())) {
    return "The reset time zone must be an IANA time zone, for example UTC, Europe/Berlin or America/New_York.";
  }

  return null;
};

export const getTelemetryIngestionBudgetWarningPercentProblem: (
  value: unknown,
) => string | null = (value: unknown): string | null => {
  if (value === null || value === undefined || value === "") {
    return null;
  }

  let percent: number = NaN;

  if (typeof value === "number") {
    percent = value;
  } else if (typeof value === "string" && value.trim() !== "") {
    percent = Number(value.trim());
  }

  if (
    !Number.isInteger(percent) ||
    percent < TELEMETRY_INGESTION_BUDGET_MIN_WARNING_PERCENT ||
    percent > TELEMETRY_INGESTION_BUDGET_MAX_WARNING_PERCENT
  ) {
    return `The warning threshold must be a whole percent from ${TELEMETRY_INGESTION_BUDGET_MIN_WARNING_PERCENT} to ${TELEMETRY_INGESTION_BUDGET_MAX_WARNING_PERCENT}.`;
  }

  return null;
};

// The reset time in force: the saved one, or 00:00 for anything else.
export const getTelemetryIngestionBudgetResetTime: (
  configured: unknown,
) => string = (configured: unknown): string => {
  const parsed: ParsedResetTime | null = parseResetTime(configured);

  if (!parsed) {
    return TELEMETRY_INGESTION_BUDGET_DEFAULT_RESET_TIME;
  }

  return `${String(parsed.hour).padStart(2, "0")}:${String(
    parsed.minute,
  ).padStart(2, "0")}`;
};

// The reset time zone in force: the saved one, or UTC for anything else.
export const getTelemetryIngestionBudgetTimezone: (
  configured: unknown,
) => string = (configured: unknown): string => {
  if (typeof configured !== "string") {
    return TELEMETRY_INGESTION_BUDGET_DEFAULT_TIMEZONE;
  }

  const trimmed: string = configured.trim();

  if (!trimmed || !isKnownTimezone(trimmed)) {
    return TELEMETRY_INGESTION_BUDGET_DEFAULT_TIMEZONE;
  }

  return trimmed;
};

// The warning threshold in force: the saved one, or 80 for anything else.
export const getTelemetryIngestionBudgetWarningPercent: (
  configured: unknown,
) => number = (configured: unknown): number => {
  if (
    configured === null ||
    configured === undefined ||
    configured === "" ||
    getTelemetryIngestionBudgetWarningPercentProblem(configured) !== null
  ) {
    return TELEMETRY_INGESTION_BUDGET_DEFAULT_WARNING_PERCENT;
  }

  return Number(configured);
};

/*
 * One budget day: when it started, when it resets, and the id its counters
 * are kept under.
 *
 * The id is the UTC instant the day started, so it changes whenever the
 * period does: a reset time or time zone changed in the middle of a day
 * starts a new day (with counters at zero) rather than resuming another
 * day's counters that happen to share a calendar date.
 */
export interface TelemetryIngestionBudgetDay {
  id: string;
  startsAt: Date;
  resetsAt: Date;
}

/*
 * The budget day `now` is in. The reset follows the local clock of the time
 * zone: on the day daylight saving time starts the budget day is an hour
 * shorter, on the day it ends an hour longer. A reset time the clock skips
 * that day (02:30 when 02:00 jumps to 03:00) happens as long after the jump
 * as it was after the hour (03:30); one the clock passes twice happens the
 * first time.
 */
export const getTelemetryIngestionBudgetDay: (data: {
  now: Date;
  resetTime?: string | null | undefined;
  timezone?: string | null | undefined;
}) => TelemetryIngestionBudgetDay = (data: {
  now: Date;
  resetTime?: string | null | undefined;
  timezone?: string | null | undefined;
}): TelemetryIngestionBudgetDay => {
  const timezone: string = getTelemetryIngestionBudgetTimezone(data.timezone);
  const resetTime: ParsedResetTime = parseResetTime(
    getTelemetryIngestionBudgetResetTime(data.resetTime),
  ) || { hour: 0, minute: 0 };
  const nowMs: number = data.now.getTime();

  // The reset on the local calendar day `localDay` is in.
  const resetOn: (localDay: moment.Moment) => moment.Moment = (
    localDay: moment.Moment,
  ): moment.Moment => {
    return moment.tz(
      {
        year: localDay.year(),
        month: localDay.month(),
        date: localDay.date(),
        hour: resetTime.hour,
        minute: resetTime.minute,
        second: 0,
        millisecond: 0,
      },
      timezone,
    );
  };

  const today: moment.Moment = moment.tz(nowMs, timezone);

  let start: moment.Moment = resetOn(today);

  if (start.valueOf() > nowMs) {
    start = resetOn(today.clone().subtract(1, "day"));
  }

  let resetsAt: moment.Moment = resetOn(
    moment.tz(start.valueOf(), timezone).add(1, "day"),
  );

  /*
   * Both bounds are on a local clock that can jump, so step until now is
   * inside them: a reset the clock skips can land after now, and the next
   * day's on or before it.
   */
  while (start.valueOf() > nowMs) {
    start = resetOn(moment.tz(start.valueOf(), timezone).subtract(1, "day"));
  }

  while (resetsAt.valueOf() <= nowMs) {
    start = resetsAt;
    resetsAt = resetOn(moment.tz(resetsAt.valueOf(), timezone).add(1, "day"));
  }

  return {
    id: moment.utc(start.valueOf()).format("YYYYMMDD[T]HHmm[Z]"),
    startsAt: new Date(start.valueOf()),
    resetsAt: new Date(resetsAt.valueOf()),
  };
};

// The used bytes at which a daily budget's warning is crossed.
export const getTelemetryIngestionBudgetWarningBytes: (data: {
  dailyBudgetBytes: number;
  warningPercent: number;
}) => number = (data: {
  dailyBudgetBytes: number;
  warningPercent: number;
}): number => {
  return Math.max(
    1,
    Math.ceil((data.dailyBudgetBytes * data.warningPercent) / 100),
  );
};

export enum TelemetryIngestionBudgetState {
  // No daily budget is in force for the signal.
  NoBudget = "no-budget",
  Ok = "ok",
  // At or past the warning threshold, still accepted.
  Warning = "warning",
  // Used up: refused (or dropped) until the reset.
  Exhausted = "exhausted",
  // The counters could not be read.
  Unknown = "unknown",
}

/*
 * Percent of a daily budget used, rounded DOWN to 0.01, so ">= 100" holds
 * exactly when the gate refuses (used >= budget). Not capped at 100: the
 * request that crosses the line is stored, and a budget lowered below the
 * day's usage is honestly over it.
 */
export const computeTelemetryIngestionBudgetPercentUsed: (data: {
  usedBytes: number | null;
  dailyBudgetBytes: number | null;
}) => number | null = (data: {
  usedBytes: number | null;
  dailyBudgetBytes: number | null;
}): number | null => {
  if (
    data.usedBytes === null ||
    data.dailyBudgetBytes === null ||
    !Number.isFinite(data.usedBytes) ||
    !Number.isFinite(data.dailyBudgetBytes) ||
    data.dailyBudgetBytes <= 0
  ) {
    return null;
  }

  const used: number = Math.max(0, data.usedBytes);

  return Math.floor((used / data.dailyBudgetBytes) * 10000) / 100;
};

export const getTelemetryIngestionBudgetState: (data: {
  usedBytes: number | null;
  dailyBudgetBytes: number | null;
  warningPercent: number;
}) => TelemetryIngestionBudgetState = (data: {
  usedBytes: number | null;
  dailyBudgetBytes: number | null;
  warningPercent: number;
}): TelemetryIngestionBudgetState => {
  if (data.dailyBudgetBytes === null) {
    return TelemetryIngestionBudgetState.NoBudget;
  }

  if (data.usedBytes === null) {
    return TelemetryIngestionBudgetState.Unknown;
  }

  if (data.usedBytes >= data.dailyBudgetBytes) {
    return TelemetryIngestionBudgetState.Exhausted;
  }

  if (
    data.usedBytes >=
    getTelemetryIngestionBudgetWarningBytes({
      dailyBudgetBytes: data.dailyBudgetBytes,
      warningPercent: data.warningPercent,
    })
  ) {
    return TelemetryIngestionBudgetState.Warning;
  }

  return TelemetryIngestionBudgetState.Ok;
};

const formatAmount: (value: number) => string = (value: number): string => {
  if (!Number.isFinite(value) || value <= 0) {
    return "0";
  }

  if (Number.isInteger(value)) {
    return value.toLocaleString("en-US");
  }

  if (value >= 1) {
    return (Math.round(value * 1000) / 1000).toLocaleString("en-US", {
      maximumFractionDigits: 3,
    });
  }

  return String(Number(value.toPrecision(3)));
};

/*
 * A number of GB for a sentence: whole when it is, else at most three
 * decimals ("10 GB", "1.5 GB"), or three significant digits below one
 * ("0.5 GB", "0.00195 GB"), held to its unit by a no-break space (#8457).
 */
export const formatTelemetryIngestionBudgetGB: (bytes: number) => string = (
  bytes: number,
): string => {
  return `${formatAmount(bytes / TELEMETRY_INGESTION_BUDGET_BYTES_PER_GB)}\u00A0GB`;
};

export const formatTelemetryIngestionBudgetMBPerSecond: (
  bytesPerSecond: number,
) => string = (bytesPerSecond: number): string => {
  return `${formatAmount(
    bytesPerSecond / TELEMETRY_INGESTION_BUDGET_BYTES_PER_MB,
  )}\u00A0MB per second`;
};

/*
 * One signal's budget in one scope today, as the status API answers it and
 * the Dashboard and the Admin Dashboard draw it. A figure that could not be
 * read is null, never 0: "nothing used" would be a lie while the gate may be
 * refusing.
 */
export interface TelemetryIngestionBudgetSignalStatus {
  signal: TelemetryIngestionBudgetSignal;
  dailyBudgetBytes: number | null;
  dailyBudgetSource: TelemetryIngestionBudgetLimitSource | null;
  /*
   * Admin's own per-signal daily cap (instance default or project override),
   * before applying a project-admin signal share. Present for project-scope
   * signal rows so the Usage page can show the ceiling for each signal.
   */
  adminDailyBudgetBytes?: number | null | undefined;
  rateLimitBytesPerSecond: number | null;
  rateLimitSource: TelemetryIngestionBudgetLimitSource | null;
  usedBytes: number | null;
  droppedBytes: number | null;
  droppedRequests: number | null;
  throttledRequests: number | null;
  percentUsed: number | null;
  state: TelemetryIngestionBudgetState;
  // When the warning was crossed and the budget used up today (ISO), if so.
  warningCrossedAt: string | null;
  exhaustedAt: string | null;
}

/*
 * Today's across-all-signals total budget status for a project (issue #11838).
 */
export interface TelemetryIngestionBudgetTotalStatus {
  dailyBudgetBytes: number | null;
  dailyBudgetSource: TelemetryIngestionBudgetLimitSource | null;
  rateLimitBytesPerSecond: number | null;
  rateLimitSource: TelemetryIngestionBudgetLimitSource | null;
  usedBytes: number | null;
  droppedBytes: number | null;
  droppedRequests: number | null;
  throttledRequests: number | null;
  percentUsed: number | null;
  state: TelemetryIngestionBudgetState;
  warningCrossedAt: string | null;
  exhaustedAt: string | null;
}

export interface TelemetryIngestionBudgetScopeStatus {
  scope: TelemetryIngestionBudgetScope;
  ingestionKeyId?: string | undefined;
  ingestionKeyName?: string | undefined;
  // A team's budget: the team, by id and name.
  teamId?: string | undefined;
  teamName?: string | undefined;
  // A label's budget: the label, by id, name and colour.
  labelId?: string | undefined;
  labelName?: string | undefined;
  labelColor?: string | undefined;
  signals: Array<TelemetryIngestionBudgetSignalStatus>;
}

/*
 * What OneUptime refused of one of the project's signals while it caught
 * up (issue #11440), as the status API answers it: no budget of the
 * project's, but too much of the signal waiting to be stored, or the
 * telemetry queue nearly full for everyone (TelemetryIngestShedding). The
 * ingest endpoints count each refusal against the key that sent it
 * (TelemetryIngestionKeyRefusal); this is every key's, added up. firstAt is
 * when the latest stretch of refusals began, lastAt the latest refusal, a
 * few minutes behind at most (TelemetryIngestRefusalRecorder writes in
 * batches).
 */
export interface TelemetryIngestionQueueRefusalStatus {
  signal: TelemetryIngestionBudgetSignal;
  kind: TelemetryIngestionQueueRefusalKind;
  refusedRequests: number;
  // ISO instants.
  firstRefusedAt: string;
  lastRefusedAt: string;
}

/*
 * How far back the status looks for what the queue refused: the day the
 * Usage page tells of. The explorers' banner tells only of a refusal far
 * newer (TELEMETRY_INGESTION_QUEUE_REFUSAL_CURRENT_MS).
 */
export const TELEMETRY_INGESTION_QUEUE_REFUSAL_LOOKBACK_MS: number =
  24 * 60 * 60 * 1000;

/*
 * A refusal this recent says the queue is refusing the signal still: a
 * process refused again and again writes its count every five minutes
 * (REFUSAL_WRITE_INTERVAL_MS), so two of those, and a little more, hold
 * the latest refusal of a stretch that has not ended.
 */
export const TELEMETRY_INGESTION_QUEUE_REFUSAL_CURRENT_MS: number =
  11 * 60 * 1000;

export interface TelemetryIngestionBudgetStatus {
  // The budget day the figures are for (ISO instants).
  dayStartsAt: string;
  resetsAt: string;
  resetTime: string;
  timezone: string;
  warningPercent: number;
  // false when the counters could not be read: every figure is then null.
  countersAvailable: boolean;
  // Across-all-signals total budget for the project today, when set or active (#11838).
  projectTotal?: TelemetryIngestionBudgetTotalStatus | null | undefined;
  project: TelemetryIngestionBudgetScopeStatus;
  // Each ingestion key of the project that has a budget or a rate of its own.
  ingestionKeys: Array<TelemetryIngestionBudgetScopeStatus>;
  // Each team and label of the project with a budget of its own (#6386).
  teamsAndLabels: Array<TelemetryIngestionBudgetScopeStatus>;
  /*
   * What the telemetry queue refused of each signal in the past day
   * (#11440), the latest refusal first. Empty when nothing was; left out
   * by a server, or a reader, that does not tell (read as empty).
   */
  queueRefusals?: Array<TelemetryIngestionQueueRefusalStatus> | undefined;
}

/*
 * Whether a queue refusal is recent enough to say the signal is still
 * refused (TELEMETRY_INGESTION_QUEUE_REFUSAL_CURRENT_MS).
 */
export const isTelemetryIngestionQueueRefusalCurrent: (data: {
  refusal: TelemetryIngestionQueueRefusalStatus;
  now: Date;
}) => boolean = (data: {
  refusal: TelemetryIngestionQueueRefusalStatus;
  now: Date;
}): boolean => {
  const lastAt: number = Date.parse(data.refusal.lastRefusedAt);

  return (
    Number.isFinite(lastAt) &&
    data.now.getTime() - lastAt <= TELEMETRY_INGESTION_QUEUE_REFUSAL_CURRENT_MS
  );
};

const isStatusRecord: (value: unknown) => value is Record<string, unknown> = (
  value: unknown,
): value is Record<string, unknown> => {
  return typeof value === "object" && value !== null && !Array.isArray(value);
};

// A figure the API sends as a number; anything else is not known (null).
const readStatusFigure: (value: unknown) => number | null = (
  value: unknown,
): number | null => {
  return typeof value === "number" && Number.isFinite(value) ? value : null;
};

// An ISO instant that reads as a date, else null.
const readStatusInstant: (value: unknown) => string | null = (
  value: unknown,
): string | null => {
  if (typeof value !== "string" || value.trim() === "") {
    return null;
  }

  return Number.isFinite(Date.parse(value)) ? value : null;
};

const readStatusOneOf: <T extends string>(
  value: unknown,
  values: ReadonlyArray<T>,
) => T | null = <T extends string>(
  value: unknown,
  values: ReadonlyArray<T>,
): T | null => {
  return values.includes(value as T) ? (value as T) : null;
};

const STATUS_STATES: ReadonlyArray<TelemetryIngestionBudgetState> =
  Object.values(TelemetryIngestionBudgetState);
const STATUS_SOURCES: ReadonlyArray<TelemetryIngestionBudgetLimitSource> =
  Object.values(TelemetryIngestionBudgetLimitSource);

/*
 * One signal of a scope, or null when it is not one: not an object, or a
 * signal no budget is set for. A state the reader does not know is Unknown,
 * which nothing alarms anyone about.
 */
const readSignalStatus: (
  value: unknown,
) => TelemetryIngestionBudgetSignalStatus | null = (
  value: unknown,
): TelemetryIngestionBudgetSignalStatus | null => {
  if (
    !isStatusRecord(value) ||
    !isTelemetryIngestionBudgetSignal(value["signal"])
  ) {
    return null;
  }

  const adminDaily: number | null = readStatusFigure(
    value["adminDailyBudgetBytes"],
  );

  return {
    signal: value["signal"],
    dailyBudgetBytes: readStatusFigure(value["dailyBudgetBytes"]),
    dailyBudgetSource: readStatusOneOf(
      value["dailyBudgetSource"],
      STATUS_SOURCES,
    ),
    ...(Object.prototype.hasOwnProperty.call(value, "adminDailyBudgetBytes")
      ? { adminDailyBudgetBytes: adminDaily }
      : {}),
    rateLimitBytesPerSecond: readStatusFigure(value["rateLimitBytesPerSecond"]),
    rateLimitSource: readStatusOneOf(value["rateLimitSource"], STATUS_SOURCES),
    usedBytes: readStatusFigure(value["usedBytes"]),
    droppedBytes: readStatusFigure(value["droppedBytes"]),
    droppedRequests: readStatusFigure(value["droppedRequests"]),
    throttledRequests: readStatusFigure(value["throttledRequests"]),
    percentUsed: readStatusFigure(value["percentUsed"]),
    state:
      readStatusOneOf(value["state"], STATUS_STATES) ||
      TelemetryIngestionBudgetState.Unknown,
    warningCrossedAt: readStatusInstant(value["warningCrossedAt"]),
    exhaustedAt: readStatusInstant(value["exhaustedAt"]),
  };
};

const readTotalStatus: (
  value: unknown,
) => TelemetryIngestionBudgetTotalStatus | null = (
  value: unknown,
): TelemetryIngestionBudgetTotalStatus | null => {
  if (!isStatusRecord(value)) {
    return null;
  }

  return {
    dailyBudgetBytes: readStatusFigure(value["dailyBudgetBytes"]),
    dailyBudgetSource: readStatusOneOf(
      value["dailyBudgetSource"],
      STATUS_SOURCES,
    ),
    rateLimitBytesPerSecond: readStatusFigure(value["rateLimitBytesPerSecond"]),
    rateLimitSource: readStatusOneOf(value["rateLimitSource"], STATUS_SOURCES),
    usedBytes: readStatusFigure(value["usedBytes"]),
    droppedBytes: readStatusFigure(value["droppedBytes"]),
    droppedRequests: readStatusFigure(value["droppedRequests"]),
    throttledRequests: readStatusFigure(value["throttledRequests"]),
    percentUsed: readStatusFigure(value["percentUsed"]),
    state:
      readStatusOneOf(value["state"], STATUS_STATES) ||
      TelemetryIngestionBudgetState.Unknown,
    warningCrossedAt: readStatusInstant(value["warningCrossedAt"]),
    exhaustedAt: readStatusInstant(value["exhaustedAt"]),
  };
};

/*
 * A scope with its signals, or null when it has no list of signals, or is a
 * key with no id to tell it by. Where it sits says which scope it is: the
 * project's own, or one of the keys. Each signal once, the first kept, as
 * the server sends them: the budget card draws a row per key and signal,
 * keyed by both, so a second row of either would be drawn over the first.
 */
const readScopeStatus: (
  value: unknown,
  scope: TelemetryIngestionBudgetScope,
) => TelemetryIngestionBudgetScopeStatus | null = (
  value: unknown,
  scope: TelemetryIngestionBudgetScope,
): TelemetryIngestionBudgetScopeStatus | null => {
  if (!isStatusRecord(value) || !Array.isArray(value["signals"])) {
    return null;
  }

  const isKey: boolean = scope === TelemetryIngestionBudgetScope.IngestionKey;
  const keyId: unknown = value["ingestionKeyId"];

  if (isKey && (typeof keyId !== "string" || keyId.trim() === "")) {
    return null;
  }

  // A team or a label is told by its id, as a key is.
  const isTeam: boolean = scope === TelemetryIngestionBudgetScope.Team;
  const isLabel: boolean = scope === TelemetryIngestionBudgetScope.Label;
  const ownId: unknown = isTeam
    ? value["teamId"]
    : isLabel
      ? value["labelId"]
      : undefined;

  if (
    (isTeam || isLabel) &&
    (typeof ownId !== "string" || ownId.trim() === "")
  ) {
    return null;
  }

  const signals: Array<TelemetryIngestionBudgetSignalStatus> = [];

  for (const entry of value["signals"]) {
    const signal: TelemetryIngestionBudgetSignalStatus | null =
      readSignalStatus(entry);

    if (
      signal &&
      !signals.some((read: TelemetryIngestionBudgetSignalStatus): boolean => {
        return read.signal === signal.signal;
      })
    ) {
      signals.push(signal);
    }
  }

  const read: TelemetryIngestionBudgetScopeStatus = {
    scope: scope,
    signals: signals,
  };

  // Only a key has an id and a name: the project is told by its place.
  if (isKey) {
    read.ingestionKeyId = keyId as string;

    if (typeof value["ingestionKeyName"] === "string") {
      read.ingestionKeyName = value["ingestionKeyName"];
    }
  }

  // And a team or a label its own.
  if (isTeam) {
    read.teamId = ownId as string;

    if (typeof value["teamName"] === "string") {
      read.teamName = value["teamName"];
    }
  }

  if (isLabel) {
    read.labelId = ownId as string;

    if (typeof value["labelName"] === "string") {
      read.labelName = value["labelName"];
    }

    if (typeof value["labelColor"] === "string") {
      read.labelColor = value["labelColor"];
    }
  }

  return read;
};

/*
 * The teams' and labels' budgets of a status: each by the scope it says it
 * is (a team or a label, anything else left out), each once, the first
 * kept, as the server sends them.
 */
const readTeamLabelStatuses: (
  value: unknown,
) => Array<TelemetryIngestionBudgetScopeStatus> = (
  value: unknown,
): Array<TelemetryIngestionBudgetScopeStatus> => {
  const entries: Array<unknown> = Array.isArray(value) ? value : [];
  const statuses: Array<TelemetryIngestionBudgetScopeStatus> = [];
  const read: Set<string> = new Set<string>();

  for (const entry of entries) {
    if (
      !isStatusRecord(entry) ||
      !isTelemetryIngestionTeamLabelBudgetScope(entry["scope"])
    ) {
      continue;
    }

    const scope: TelemetryIngestionBudgetScope = entry[
      "scope"
    ] as TelemetryIngestionBudgetScope;
    const status: TelemetryIngestionBudgetScopeStatus | null = readScopeStatus(
      entry,
      scope,
    );
    const id: string | undefined = status?.teamId || status?.labelId;

    if (status && id && !read.has(`${scope}:${id}`)) {
      read.add(`${scope}:${id}`);
      statuses.push(status);
    }
  }

  return statuses;
};

/*
 * What the queue refused, as the reading side gets it: each entry with a
 * signal, a kind of queue refusal and the instants it says, once per signal
 * and kind (the first kept), the latest refusal first. A count that is not
 * a whole number above nought is 1: the entry is there because something
 * was refused.
 */
const readQueueRefusalStatuses: (
  value: unknown,
) => Array<TelemetryIngestionQueueRefusalStatus> = (
  value: unknown,
): Array<TelemetryIngestionQueueRefusalStatus> => {
  const entries: Array<unknown> = Array.isArray(value) ? value : [];
  const refusals: Array<TelemetryIngestionQueueRefusalStatus> = [];
  const read: Set<string> = new Set<string>();

  for (const entry of entries) {
    if (
      !isStatusRecord(entry) ||
      !isTelemetryIngestionBudgetSignal(entry["signal"]) ||
      !isTelemetryIngestionQueueRefusalKind(entry["kind"])
    ) {
      continue;
    }

    const lastRefusedAt: string | null = readStatusInstant(
      entry["lastRefusedAt"],
    );

    if (!lastRefusedAt) {
      continue;
    }

    const id: string = `${entry["signal"]}:${entry["kind"]}`;

    if (read.has(id)) {
      continue;
    }

    read.add(id);

    const count: number | null = readStatusFigure(entry["refusedRequests"]);
    const firstRefusedAt: string | null = readStatusInstant(
      entry["firstRefusedAt"],
    );

    refusals.push({
      signal: entry["signal"],
      kind: entry["kind"],
      refusedRequests: count !== null && count >= 1 ? Math.floor(count) : 1,
      firstRefusedAt:
        firstRefusedAt &&
        Date.parse(firstRefusedAt) <= Date.parse(lastRefusedAt)
          ? firstRefusedAt
          : lastRefusedAt,
      lastRefusedAt: lastRefusedAt,
    });
  }

  return refusals.sort(
    (
      a: TelemetryIngestionQueueRefusalStatus,
      b: TelemetryIngestionQueueRefusalStatus,
    ): number => {
      return Date.parse(b.lastRefusedAt) - Date.parse(a.lastRefusedAt);
    },
  );
};

/*
 * A status as the reading side gets it: off the network, where a proxy, an
 * older server or a test double can answer anything at all. null when the
 * answer is not a status - no project with a list of its signals, or no
 * reset time to tell - so the explorers' banner draws nothing and the
 * budget card says the read failed, instead of a page that throws while it
 * draws. Lenient past that, field by field, as a read must be: a figure that
 * is not a number is not known (null), a state or a source it does not know
 * is Unknown or none, an entry that is not a signal or a key (a key has an
 * id) is left out, as is a second entry for the same signal or key, and a
 * time zone it does not know is UTC (the reset is an instant, written with
 * its zone). A status the API sent reads back as itself.
 */
export const readTelemetryIngestionBudgetStatus: (
  value: unknown,
) => TelemetryIngestionBudgetStatus | null = (
  value: unknown,
): TelemetryIngestionBudgetStatus | null => {
  if (!isStatusRecord(value)) {
    return null;
  }

  const project: TelemetryIngestionBudgetScopeStatus | null = readScopeStatus(
    value["project"],
    TelemetryIngestionBudgetScope.Project,
  );
  const resetsAt: string | null = readStatusInstant(value["resetsAt"]);

  if (!project || !resetsAt) {
    return null;
  }

  const keyEntries: Array<unknown> = Array.isArray(value["ingestionKeys"])
    ? value["ingestionKeys"]
    : [];
  const ingestionKeys: Array<TelemetryIngestionBudgetScopeStatus> = [];
  const keyIdsRead: Set<string> = new Set<string>();

  // Each key once, the first kept, as the server sends them.
  for (const entry of keyEntries) {
    const key: TelemetryIngestionBudgetScopeStatus | null = readScopeStatus(
      entry,
      TelemetryIngestionBudgetScope.IngestionKey,
    );

    if (key && key.ingestionKeyId && !keyIdsRead.has(key.ingestionKeyId)) {
      keyIdsRead.add(key.ingestionKeyId);
      ingestionKeys.push(key);
    }
  }

  const projectTotal: TelemetryIngestionBudgetTotalStatus | null =
    readTotalStatus(value["projectTotal"]);

  return {
    dayStartsAt: readStatusInstant(value["dayStartsAt"]) || "",
    resetsAt: resetsAt,
    resetTime: getTelemetryIngestionBudgetResetTime(value["resetTime"]),
    timezone: getTelemetryIngestionBudgetTimezone(value["timezone"]),
    warningPercent: getTelemetryIngestionBudgetWarningPercent(
      value["warningPercent"],
    ),
    // Only an explicit false: it adds a warning, so nothing else implies it.
    countersAvailable: value["countersAvailable"] !== false,
    ...(projectTotal ? { projectTotal: projectTotal } : {}),
    project: project,
    ingestionKeys: ingestionKeys,
    // An older server sends none: no team or label has a budget there.
    teamsAndLabels: readTeamLabelStatuses(value["teamsAndLabels"]),
    // And no queue refusals: it does not tell of them.
    queueRefusals: readQueueRefusalStatuses(value["queueRefusals"]),
  };
};

export enum TelemetryIngestionBudgetRefusalKind {
  // The daily budget is used up: not retryable before the reset.
  DailyBudgetExhausted = "daily-budget-exhausted",
  // Over the per-second rate: retryable after retryAfterSeconds.
  RateLimited = "rate-limited",
  /*
   * Not a budget the project set: too many of the project's batches of the
   * signal already wait in the telemetry queue (TelemetryIngestShedding).
   * Retryable after retryAfterSeconds, like a rate.
   */
  QueueBacklogged = "queue-backlogged",
  /*
   * Not the project's doing either: the telemetry queue is nearly full for
   * every project (TelemetryIngestShedding). Retryable the same way.
   */
  QueueFull = "queue-full",
}

/*
 * The refusals of the telemetry queue rather than of a budget: what
 * OneUptime refuses while it catches up (issue #11440).
 */
export type TelemetryIngestionQueueRefusalKind =
  | TelemetryIngestionBudgetRefusalKind.QueueBacklogged
  | TelemetryIngestionBudgetRefusalKind.QueueFull;

export const TELEMETRY_INGESTION_QUEUE_REFUSAL_KINDS: ReadonlyArray<TelemetryIngestionQueueRefusalKind> =
  [
    TelemetryIngestionBudgetRefusalKind.QueueBacklogged,
    TelemetryIngestionBudgetRefusalKind.QueueFull,
  ];

export const isTelemetryIngestionQueueRefusalKind: (
  value: unknown,
) => value is TelemetryIngestionQueueRefusalKind = (
  value: unknown,
): value is TelemetryIngestionQueueRefusalKind => {
  return TELEMETRY_INGESTION_QUEUE_REFUSAL_KINDS.includes(
    value as TelemetryIngestionQueueRefusalKind,
  );
};

// Whether a sender is told to retry the refused request.
export const isRetryableTelemetryIngestionBudgetRefusal: (
  kind: TelemetryIngestionBudgetRefusalKind,
) => boolean = (kind: TelemetryIngestionBudgetRefusalKind): boolean => {
  return (
    kind === TelemetryIngestionBudgetRefusalKind.RateLimited ||
    isTelemetryIngestionQueueRefusalKind(kind)
  );
};

// Why a request was refused, as the ingest surfaces answer it.
export interface TelemetryIngestionBudgetRefusal {
  kind: TelemetryIngestionBudgetRefusalKind;
  scope: TelemetryIngestionBudgetScope;
  signal: TelemetryIngestionBudgetSignal;
  // True when refused by the project's total across-all-signals budget or rate (#11838).
  isTotal?: boolean | undefined;
  // The sentence the sender is answered with.
  message: string;
  // For a rate refusal: when to come back.
  retryAfterSeconds: number | null;
  // When the budget day resets.
  resetsAt: Date;
}

/*
 * The status reads, under the API's own path (/api): the caller's project
 * (its tenantid header), and for the instance admin any project's
 * (TELEMETRY_INGESTION_BUDGET_ADMIN_PROJECTS_ROUTE, then /<projectId>).
 */
export const TELEMETRY_INGESTION_BUDGET_PROJECT_ROUTE: string =
  "/telemetry-ingestion-budget/project";
export const TELEMETRY_INGESTION_BUDGET_ADMIN_PROJECTS_ROUTE: string =
  "/telemetry-ingestion-budget/admin/projects";

// Where a project's members see their budgets, as emails name it.
export const TELEMETRY_INGESTION_BUDGET_PROJECT_LOCATION: string =
  "Project Settings > Telemetry & APM > Usage";
