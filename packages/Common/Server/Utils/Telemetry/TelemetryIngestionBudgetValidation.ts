import TelemetryIngestionBudgetSettings, {
  TelemetryIngestionBudgetInstanceSettings,
  TelemetryIngestionBudgetProjectOverrides,
} from "./TelemetryIngestionBudgetSettings";
import BadDataException from "../../../Types/Exception/BadDataException";
import ObjectID from "../../../Types/ObjectID";
import {
  formatTelemetryIngestionBudgetGB,
  formatTelemetryIngestionBudgetMBPerSecond,
  getTelemetryIngestionBudgetResetTime,
  getTelemetryIngestionBudgetResetTimeProblem,
  getTelemetryIngestionBudgetSignalWords,
  getTelemetryIngestionBudgetTimezoneProblem,
  getTelemetryIngestionBudgetValueProblem,
  getTelemetryIngestionBudgetWarningPercentProblem,
  getTighterTelemetryIngestionBudgetLimit,
  normalizeTelemetryIngestionBudgetValue,
  resolveTelemetryIngestionBudget,
  TELEMETRY_INGESTION_BUDGET_COLUMNS,
  TELEMETRY_INGESTION_BUDGET_COLUMN_NAMES,
  TELEMETRY_INGESTION_BUDGET_PROJECT_ALL_COLUMN_NAMES,
  TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMNS,
  TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMN_NAMES,
  TELEMETRY_INGESTION_BUDGET_RESET_TIME_COLUMN,
  TELEMETRY_INGESTION_BUDGET_RESET_TIMEZONE_COLUMN,
  TELEMETRY_INGESTION_BUDGET_SIGNALS,
  TELEMETRY_INGESTION_BUDGET_TOTAL_COLUMN_NAMES,
  TELEMETRY_INGESTION_BUDGET_TOTAL_DAILY_COLUMN,
  TELEMETRY_INGESTION_BUDGET_TOTAL_RATE_COLUMN,
  TELEMETRY_INGESTION_BUDGET_WARNING_PERCENT_COLUMN,
  TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SIGNALS,
  telemetryIngestionBudgetGBToBytes,
  telemetryIngestionBudgetMBToBytes,
  TelemetryIngestionBudgetLimit,
  TelemetryIngestionBudgetResolved,
  TelemetryIngestionBudgetSignal,
  TelemetryIngestionBudgetStoredLimits,
  TelemetryIngestionBudgetStoredSettings,
  TelemetryIngestionBudgetValueKind,
} from "../../../Types/Telemetry/TelemetryIngestionBudget";

/*
 * The write side of telemetry ingestion budgets: what may be saved, for the
 * three services that save them (GlobalConfigService, ProjectService and
 * TelemetryIngestionKeyService). The read side forgives anything a row holds
 * (TelemetryIngestionBudget's readers treat garbage as "not set"); this is
 * strict, so nothing it has to forgive can be written through the API.
 */

/*
 * "Touched" is present in the patch with a value that is not undefined: an
 * explicit null is how a cleared form field arrives, and clears the value.
 */
const isTouched: (data: Record<string, unknown>, key: string) => boolean = (
  data: Record<string, unknown>,
  key: string,
): boolean => {
  return (
    Object.prototype.hasOwnProperty.call(data, key) && data[key] !== undefined
  );
};

export const isTelemetryIngestionBudgetColumnTouched: (
  data: Record<string, unknown>,
) => boolean = (data: Record<string, unknown>): boolean => {
  return TELEMETRY_INGESTION_BUDGET_COLUMN_NAMES.some(
    (column: string): boolean => {
      return isTouched(data, column);
    },
  );
};

export const isTelemetryIngestionBudgetTotalColumnTouched: (
  data: Record<string, unknown>,
) => boolean = (data: Record<string, unknown>): boolean => {
  return TELEMETRY_INGESTION_BUDGET_TOTAL_COLUMN_NAMES.some(
    (column: string): boolean => {
      return isTouched(data, column);
    },
  );
};

export const isTelemetryIngestionBudgetProjectShareColumnTouched: (
  data: Record<string, unknown>,
) => boolean = (data: Record<string, unknown>): boolean => {
  return TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMN_NAMES.some(
    (column: string): boolean => {
      return isTouched(data, column);
    },
  );
};

export const isTelemetryIngestionBudgetProjectColumnTouched: (
  data: Record<string, unknown>,
) => boolean = (data: Record<string, unknown>): boolean => {
  return TELEMETRY_INGESTION_BUDGET_PROJECT_ALL_COLUMN_NAMES.some(
    (column: string): boolean => {
      return isTouched(data, column);
    },
  );
};

export const isTelemetryIngestionBudgetInstanceSettingTouched: (
  data: Record<string, unknown>,
) => boolean = (data: Record<string, unknown>): boolean => {
  return (
    isTelemetryIngestionBudgetColumnTouched(data) ||
    isTelemetryIngestionBudgetTotalColumnTouched(data) ||
    [
      TELEMETRY_INGESTION_BUDGET_WARNING_PERCENT_COLUMN,
      TELEMETRY_INGESTION_BUDGET_RESET_TIME_COLUMN,
      TELEMETRY_INGESTION_BUDGET_RESET_TIMEZONE_COLUMN,
    ].some((column: string): boolean => {
      return isTouched(data, column);
    })
  );
};

const NO_LIMIT: TelemetryIngestionBudgetLimit = { bytes: null, source: null };

export default class TelemetryIngestionBudgetValidation {
  /*
   * Check and normalize every budget and rate column a write touches, in
   * place. allowZero only on a project, where 0 is "no limit for this
   * project" (an exemption from the instance default).
   */
  public static applyBudgetColumnRules(
    data: Record<string, unknown>,
    options: { allowZero: boolean },
  ): void {
    const totalPairs: Array<
      [string, TelemetryIngestionBudgetValueKind, string]
    > = [
      [
        TELEMETRY_INGESTION_BUDGET_TOTAL_DAILY_COLUMN,
        TelemetryIngestionBudgetValueKind.DailyBudget,
        "Total daily budget",
      ],
      [
        TELEMETRY_INGESTION_BUDGET_TOTAL_RATE_COLUMN,
        TelemetryIngestionBudgetValueKind.RateLimit,
        "Total rate limit",
      ],
    ];

    for (const [column, kind, label] of totalPairs) {
      if (!isTouched(data, column)) {
        continue;
      }

      const problem: string | null = getTelemetryIngestionBudgetValueProblem({
        value: data[column],
        kind: kind,
        allowZero: options.allowZero,
      });

      if (problem) {
        throw new BadDataException(`${label} is invalid. ${problem}`);
      }

      data[column] = normalizeTelemetryIngestionBudgetValue(data[column]);
    }

    for (const signal of TELEMETRY_INGESTION_BUDGET_SIGNALS) {
      const columns: {
        dailyBudgetInGB: string;
        rateLimitInMBPerSecond: string;
      } = TELEMETRY_INGESTION_BUDGET_COLUMNS[signal];

      const pairs: Array<[string, TelemetryIngestionBudgetValueKind]> = [
        [
          columns.dailyBudgetInGB,
          TelemetryIngestionBudgetValueKind.DailyBudget,
        ],
        [
          columns.rateLimitInMBPerSecond,
          TelemetryIngestionBudgetValueKind.RateLimit,
        ],
      ];

      for (const [column, kind] of pairs) {
        if (!isTouched(data, column)) {
          continue;
        }

        const problem: string | null = getTelemetryIngestionBudgetValueProblem({
          value: data[column],
          kind: kind,
          allowZero: options.allowZero,
        });

        if (problem) {
          this.throwValueProblem(signal, kind, problem);
        }

        data[column] = normalizeTelemetryIngestionBudgetValue(data[column]);
      }
    }
  }

  /*
   * Project-admin signal shares (issue #11838): each share is a positive
   * number of GB per day, or empty/null for no share of its own. 0 is refused.
   */
  public static applyProjectSignalShareColumnRules(
    data: Record<string, unknown>,
  ): void {
    for (const signal of TELEMETRY_INGESTION_BUDGET_SIGNALS) {
      const column: string =
        TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMNS[signal];

      if (!isTouched(data, column)) {
        continue;
      }

      const problem: string | null = getTelemetryIngestionBudgetValueProblem({
        value: data[column],
        kind: TelemetryIngestionBudgetValueKind.DailyBudget,
        allowZero: false,
      });

      if (problem) {
        this.throwValueProblem(
          signal,
          TelemetryIngestionBudgetValueKind.DailyBudget,
          problem,
        );
      }

      data[column] = normalizeTelemetryIngestionBudgetValue(data[column]);
    }
  }

  /*
   * A project admin's per-signal share can only subdivide the project's
   * effective total and admin-set signal daily budget: refuse any share
   * above the tighter of the two, read fresh (with any admin overrides
   * written in the same patch applied on top).
   */
  public static async assertProjectSignalSharesWithinProject(data: {
    projectId: ObjectID;
    patch: Record<string, unknown>;
  }): Promise<void> {
    const touched: Array<TelemetryIngestionBudgetSignal> =
      TELEMETRY_INGESTION_BUDGET_SIGNALS.filter(
        (signal: TelemetryIngestionBudgetSignal): boolean => {
          return (
            typeof data.patch[
              TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMNS[signal]
            ] === "number"
          );
        },
      );

    if (touched.length === 0) {
      return;
    }

    const instance: TelemetryIngestionBudgetInstanceSettings =
      await TelemetryIngestionBudgetSettings.getInstanceSettings({
        fresh: true,
      });
    const storedProject: TelemetryIngestionBudgetProjectOverrides | null =
      await TelemetryIngestionBudgetSettings.getProjectOverrides(
        data.projectId,
        { fresh: true },
      );

    // Apply any admin total / per-signal overrides written in the same patch.
    const effectiveProjectTotal: TelemetryIngestionBudgetStoredLimits | null =
      isTouched(data.patch, TELEMETRY_INGESTION_BUDGET_TOTAL_DAILY_COLUMN) ||
      isTouched(data.patch, TELEMETRY_INGESTION_BUDGET_TOTAL_RATE_COLUMN)
        ? {
            dailyBudgetInGB: isTouched(
              data.patch,
              TELEMETRY_INGESTION_BUDGET_TOTAL_DAILY_COLUMN,
            )
              ? (data.patch[TELEMETRY_INGESTION_BUDGET_TOTAL_DAILY_COLUMN] as
                  | number
                  | null)
              : storedProject?.total?.dailyBudgetInGB ?? null,
            rateLimitInMBPerSecond: isTouched(
              data.patch,
              TELEMETRY_INGESTION_BUDGET_TOTAL_RATE_COLUMN,
            )
              ? (data.patch[TELEMETRY_INGESTION_BUDGET_TOTAL_RATE_COLUMN] as
                  | number
                  | null)
              : storedProject?.total?.rateLimitInMBPerSecond ?? null,
          }
        : storedProject?.total ?? null;

    for (const signal of touched) {
      const adminColumn: string =
        TELEMETRY_INGESTION_BUDGET_COLUMNS[signal].dailyBudgetInGB;
      const projectSignals: TelemetryIngestionBudgetStoredSettings | null =
        isTouched(data.patch, adminColumn)
          ? {
              ...(storedProject ||
                ({} as TelemetryIngestionBudgetStoredSettings)),
              [signal]: {
                dailyBudgetInGB: data.patch[adminColumn] as number | null,
                rateLimitInMBPerSecond:
                  storedProject?.[signal]?.rateLimitInMBPerSecond ?? null,
              },
            }
          : storedProject;

      const resolved: TelemetryIngestionBudgetResolved =
        resolveTelemetryIngestionBudget({
          signal: signal,
          instance: instance.budgets,
          project: projectSignals,
          ingestionKey: null,
          instanceTotal: instance.total ?? null,
          projectTotal: effectiveProjectTotal,
          projectSignalShares: null,
        });

      const ceiling: TelemetryIngestionBudgetLimit =
        getTighterTelemetryIngestionBudgetLimit(
          resolved.project.dailyBudget,
          resolved.projectTotal?.dailyBudget ?? NO_LIMIT,
        );

      const shareGB: number = data.patch[
        TELEMETRY_INGESTION_BUDGET_PROJECT_SHARE_COLUMNS[signal]
      ] as number;
      const shareBytes: number = telemetryIngestionBudgetGBToBytes(shareGB);

      if (ceiling.bytes !== null && shareBytes > ceiling.bytes) {
        const isFromTotal: boolean =
          resolved.project.dailyBudget.bytes === null ||
          (resolved.projectTotal?.dailyBudget.bytes !== null &&
            resolved.projectTotal!.dailyBudget.bytes <
              resolved.project.dailyBudget.bytes);
        const capName: string = isFromTotal
          ? "the project's total daily budget"
          : `the project's ${getTelemetryIngestionBudgetSignalWords(signal)} budget`;

        throw new BadDataException(
          `This project's daily ${getTelemetryIngestionBudgetSignalWords(
            signal,
          )} budget (${formatTelemetryIngestionBudgetGB(
            shareBytes,
          )}) is more than ${capName} (${formatTelemetryIngestionBudgetGB(
            ceiling.bytes,
          )}). A signal share can only subdivide what the instance admin gives the project: set ${formatTelemetryIngestionBudgetGB(
            ceiling.bytes,
          )} or less, or leave it empty.`,
        );
      }
    }
  }

  // A budget value's problem, said with the field it is in.
  private static throwValueProblem(
    signal: TelemetryIngestionBudgetSignal,
    kind: TelemetryIngestionBudgetValueKind,
    problem: string,
  ): never {
    throw new BadDataException(
      `${this.describeColumn(signal, kind)} is invalid. ${problem}`,
    );
  }

  // Check and normalize the instance-wide warning threshold and reset time.
  public static applyInstanceSettingRules(data: Record<string, unknown>): void {
    const checks: Array<[string, (value: unknown) => string | null]> = [
      [
        TELEMETRY_INGESTION_BUDGET_WARNING_PERCENT_COLUMN,
        getTelemetryIngestionBudgetWarningPercentProblem,
      ],
      [
        TELEMETRY_INGESTION_BUDGET_RESET_TIME_COLUMN,
        getTelemetryIngestionBudgetResetTimeProblem,
      ],
      [
        TELEMETRY_INGESTION_BUDGET_RESET_TIMEZONE_COLUMN,
        getTelemetryIngestionBudgetTimezoneProblem,
      ],
    ];

    for (const [column, getProblem] of checks) {
      if (!isTouched(data, column)) {
        continue;
      }

      const problem: string | null = getProblem(data[column]);

      if (problem) {
        throw new BadDataException(problem);
      }

      const value: unknown = data[column];

      if (value === null || value === "") {
        data[column] = null;
      } else if (column === TELEMETRY_INGESTION_BUDGET_WARNING_PERCENT_COLUMN) {
        data[column] = Number(value);
      } else if (column === TELEMETRY_INGESTION_BUDGET_RESET_TIME_COLUMN) {
        // "9:30" is stored as "09:30", as it is shown.
        data[column] = getTelemetryIngestionBudgetResetTime(value);
      } else if (typeof value === "string") {
        data[column] = value.trim();
      }
    }
  }

  /*
   * A key's budgets only subdivide its project's: refuse a write that would
   * give a key more than the project may send, for the signals it touches.
   * The project's limits are read fresh, not from the ingest cache, so a
   * budget the instance admin lowered a moment ago is the one compared.
   */
  public static async assertIngestionKeyBudgetsWithinProject(data: {
    projectId: ObjectID;
    patch: Record<string, unknown>;
  }): Promise<void> {
    if (!isTelemetryIngestionBudgetColumnTouched(data.patch)) {
      return;
    }

    const instance: TelemetryIngestionBudgetInstanceSettings =
      await TelemetryIngestionBudgetSettings.getInstanceSettings({
        fresh: true,
      });
    const project: TelemetryIngestionBudgetProjectOverrides | null =
      await TelemetryIngestionBudgetSettings.getProjectOverrides(
        data.projectId,
        { fresh: true },
      );

    for (const signal of TELEMETRY_INGESTION_BUDGET_SIGNALS) {
      const resolved: TelemetryIngestionBudgetResolved =
        resolveTelemetryIngestionBudget({
          signal: signal,
          instance: instance.budgets,
          project: project,
          ingestionKey: null,
          instanceTotal: instance.total ?? null,
          projectTotal: project?.total ?? null,
          projectSignalShares: project?.projectSignalShares ?? null,
        });
      const columns: {
        dailyBudgetInGB: string;
        rateLimitInMBPerSecond: string;
      } = TELEMETRY_INGESTION_BUDGET_COLUMNS[signal];

      const projectDailyLimit: TelemetryIngestionBudgetLimit =
        getTighterTelemetryIngestionBudgetLimit(
          resolved.project.dailyBudget,
          resolved.projectTotal?.dailyBudget ?? NO_LIMIT,
        );
      const projectRateLimit: TelemetryIngestionBudgetLimit =
        getTighterTelemetryIngestionBudgetLimit(
          resolved.project.rateLimit,
          resolved.projectTotal?.rateLimit ?? NO_LIMIT,
        );

      const daily: unknown = data.patch[columns.dailyBudgetInGB];

      if (
        typeof daily === "number" &&
        projectDailyLimit.bytes !== null &&
        telemetryIngestionBudgetGBToBytes(daily) > projectDailyLimit.bytes
      ) {
        throw new BadDataException(
          `This key's daily ${getTelemetryIngestionBudgetSignalWords(
            signal,
          )} budget (${formatTelemetryIngestionBudgetGB(
            telemetryIngestionBudgetGBToBytes(daily),
          )}) is more than the project's (${formatTelemetryIngestionBudgetGB(
            projectDailyLimit.bytes,
          )}). A key's budget can only subdivide its project's: set ${formatTelemetryIngestionBudgetGB(
            projectDailyLimit.bytes,
          )} or less, or leave it empty to use the project's.`,
        );
      }

      const rate: unknown = data.patch[columns.rateLimitInMBPerSecond];

      if (
        typeof rate === "number" &&
        projectRateLimit.bytes !== null &&
        telemetryIngestionBudgetMBToBytes(rate) > projectRateLimit.bytes
      ) {
        throw new BadDataException(
          `This key's ${getTelemetryIngestionBudgetSignalWords(
            signal,
          )} rate limit (${formatTelemetryIngestionBudgetMBPerSecond(
            telemetryIngestionBudgetMBToBytes(rate),
          )}) is more than the project's (${formatTelemetryIngestionBudgetMBPerSecond(
            projectRateLimit.bytes,
          )}). A key's limit can only subdivide its project's: set ${formatTelemetryIngestionBudgetMBPerSecond(
            projectRateLimit.bytes,
          )} or less, or leave it empty to use the project's.`,
        );
      }
    }
  }

  /*
   * A team's or a label's budgets (#6386): each daily budget it touches is a
   * number of GB above 0, or empty for none. It has no rate and no security
   * events budget (TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SIGNALS), and the
   * model has no column for them.
   */
  public static applyTeamLabelBudgetColumnRules(
    data: Record<string, unknown>,
  ): void {
    for (const signal of TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SIGNALS) {
      const column: string =
        TELEMETRY_INGESTION_BUDGET_COLUMNS[signal].dailyBudgetInGB;

      if (!isTouched(data, column)) {
        continue;
      }

      const problem: string | null = getTelemetryIngestionBudgetValueProblem({
        value: data[column],
        kind: TelemetryIngestionBudgetValueKind.DailyBudget,
        allowZero: false,
      });

      if (problem) {
        this.throwValueProblem(
          signal,
          TelemetryIngestionBudgetValueKind.DailyBudget,
          problem,
        );
      }

      data[column] = normalizeTelemetryIngestionBudgetValue(data[column]);
    }
  }

  /*
   * A team's or a label's budgets only subdivide its project's, as a key's
   * do: refuse a daily budget above what the project may send, read fresh.
   */
  public static async assertTeamLabelBudgetsWithinProject(data: {
    projectId: ObjectID;
    patch: Record<string, unknown>;
  }): Promise<void> {
    const touched: Array<TelemetryIngestionBudgetSignal> =
      TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SIGNALS.filter(
        (signal: TelemetryIngestionBudgetSignal): boolean => {
          return (
            typeof data.patch[
              TELEMETRY_INGESTION_BUDGET_COLUMNS[signal].dailyBudgetInGB
            ] === "number"
          );
        },
      );

    if (touched.length === 0) {
      return;
    }

    const instance: TelemetryIngestionBudgetInstanceSettings =
      await TelemetryIngestionBudgetSettings.getInstanceSettings({
        fresh: true,
      });
    const project: TelemetryIngestionBudgetProjectOverrides | null =
      await TelemetryIngestionBudgetSettings.getProjectOverrides(
        data.projectId,
        { fresh: true },
      );

    for (const signal of touched) {
      const resolved: TelemetryIngestionBudgetResolved =
        resolveTelemetryIngestionBudget({
          signal: signal,
          instance: instance.budgets,
          project: project,
          ingestionKey: null,
          instanceTotal: instance.total ?? null,
          projectTotal: project?.total ?? null,
          projectSignalShares: project?.projectSignalShares ?? null,
        });
      const daily: number = data.patch[
        TELEMETRY_INGESTION_BUDGET_COLUMNS[signal].dailyBudgetInGB
      ] as number;
      const projectBytes: number | null =
        getTighterTelemetryIngestionBudgetLimit(
          resolved.project.dailyBudget,
          resolved.projectTotal?.dailyBudget ?? NO_LIMIT,
        ).bytes;

      if (
        projectBytes !== null &&
        telemetryIngestionBudgetGBToBytes(daily) > projectBytes
      ) {
        throw new BadDataException(
          `This daily ${getTelemetryIngestionBudgetSignalWords(
            signal,
          )} budget (${formatTelemetryIngestionBudgetGB(
            telemetryIngestionBudgetGBToBytes(daily),
          )}) is more than the project's (${formatTelemetryIngestionBudgetGB(
            projectBytes,
          )}). A team's or a label's budget can only subdivide its project's: set ${formatTelemetryIngestionBudgetGB(
            projectBytes,
          )} or less, or leave it empty to use the project's.`,
        );
      }
    }
  }

  private static describeColumn(
    signal: TelemetryIngestionBudgetSignal,
    kind: TelemetryIngestionBudgetValueKind,
  ): string {
    const words: string = getTelemetryIngestionBudgetSignalWords(signal);
    const capitalized: string = `${words.charAt(0).toUpperCase()}${words.slice(1)}`;

    return kind === TelemetryIngestionBudgetValueKind.DailyBudget
      ? `${capitalized} daily budget`
      : `${capitalized} rate limit`;
  }
}
