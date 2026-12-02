import TelemetryIngestionKeyService from "../../Services/TelemetryIngestionKeyService";
import TelemetryIngestionKeyRefusalService from "../../Services/TelemetryIngestionKeyRefusalService";
import TelemetryIngestionKeyRefusal from "../../../Models/DatabaseModels/TelemetryIngestionKeyRefusal";
import GreaterThan from "../../../Types/BaseDatabase/GreaterThan";
import Includes from "../../../Types/BaseDatabase/Includes";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import {
  QUEUE_TELEMETRY_INGEST_REFUSAL_REASONS,
  TelemetryIngestQueueRefusalRow,
  summarizeTelemetryQueueRefusals,
} from "../../../Types/Telemetry/TelemetryIngestRefusal";
import logger from "../Logger";
import TelemetryIngestionBudgetCounter, {
  TelemetryIngestionBudgetDayCounters,
  TelemetryIngestionBudgetDayKeyParts,
} from "./TelemetryIngestionBudgetCounter";
import TelemetryIngestionBudgetSettings, {
  TelemetryIngestionBudgetInstanceSettings,
  TelemetryIngestionBudgetProjectOverrides,
} from "./TelemetryIngestionBudgetSettings";
import TelemetryIngestionKey from "../../../Models/DatabaseModels/TelemetryIngestionKey";
import TelemetryIngestionTeamLabelBudget from "../../../Models/DatabaseModels/TelemetryIngestionTeamLabelBudget";
import TelemetryIngestionTeamLabelBudgetService from "../../Services/TelemetryIngestionTeamLabelBudgetService";
import ObjectID from "../../../Types/ObjectID";
import {
  computeTelemetryIngestionBudgetPercentUsed,
  getTelemetryIngestionBudgetDay,
  getTelemetryIngestionBudgetSignalSlug,
  getTelemetryIngestionBudgetState,
  getTighterTelemetryIngestionBudgetLimit,
  hasAnyTelemetryIngestionBudgetSetting,
  readTelemetryIngestionBudgetStoredSettings,
  resolveTelemetryIngestionBudget,
  resolveTelemetryIngestionTeamLabelBudget,
  resolveTelemetryIngestionTotalBudget,
  TELEMETRY_INGESTION_BUDGET_COLUMN_NAMES,
  TELEMETRY_INGESTION_BUDGET_COLUMNS,
  TELEMETRY_INGESTION_BUDGET_SIGNALS,
  TELEMETRY_INGESTION_BUDGET_TOTAL_SIGNAL_SLUG,
  TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SIGNALS,
  TelemetryIngestionBudgetDay,
  TelemetryIngestionBudgetLimit,
  TelemetryIngestionBudgetResolved,
  TelemetryIngestionBudgetResolvedScope,
  TelemetryIngestionBudgetScope,
  TelemetryIngestionBudgetScopeStatus,
  TelemetryIngestionBudgetSignal,
  TelemetryIngestionBudgetSignalStatus,
  TelemetryIngestionBudgetState,
  TelemetryIngestionBudgetStatus,
  TelemetryIngestionBudgetStoredSettings,
  TelemetryIngestionBudgetTotalStatus,
  TELEMETRY_INGESTION_QUEUE_REFUSAL_LOOKBACK_MS,
  TelemetryIngestionQueueRefusalStatus,
} from "../../../Types/Telemetry/TelemetryIngestionBudget";

/*
 * Today's ingestion budgets for one project, as the status API answers them
 * (Project Settings > Telemetry & APM > Usage, the explorers' budget banner,
 * and the Admin Dashboard's project page): every signal's budget and rate,
 * where each was set, and what the counters say - for the project and for
 * each of its ingestion keys that has a budget of its own.
 *
 * Read fresh from the database, not from the ingest cache: this answers a
 * person who may have just saved a budget. A counter that cannot be read is
 * null, never 0.
 */

const SELECT_KEY_BUDGETS: Record<string, boolean> = Object.fromEntries([
  ["_id", true],
  ["name", true],
  ...TELEMETRY_INGESTION_BUDGET_COLUMN_NAMES.map(
    (column: string): [string, boolean] => {
      return [column, true];
    },
  ),
]);

interface BudgetedKey {
  id: string;
  name: string;
  budgets: TelemetryIngestionBudgetStoredSettings;
}

// A team's or a label's budget (#6386), as the status names it.
interface BudgetedTeamOrLabel {
  scope: TelemetryIngestionBudgetScope;
  // The team's id, or the label's.
  id: string;
  name: string;
  color: string | null;
  budgets: TelemetryIngestionBudgetStoredSettings;
}

const SELECT_TEAM_LABEL_BUDGETS: Record<string, unknown> = Object.fromEntries([
  ["_id", true],
  ["teamId", true],
  ["labelId", true],
  ["team", { name: true }],
  ["label", { name: true, color: true }],
  ...TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SIGNALS.map(
    (signal: TelemetryIngestionBudgetSignal): [string, boolean] => {
      return [TELEMETRY_INGESTION_BUDGET_COLUMNS[signal].dailyBudgetInGB, true];
    },
  ),
]);

const NO_LIMIT: TelemetryIngestionBudgetLimit = { bytes: null, source: null };

/*
 * The limits a team's or a label's signal resolves to: its own daily
 * budget, held to the project's (and total), and no rate (they have none).
 */
const getTeamLabelLimits: (data: {
  signal: TelemetryIngestionBudgetSignal;
  instance: TelemetryIngestionBudgetInstanceSettings;
  project: TelemetryIngestionBudgetProjectOverrides | null;
  owner: BudgetedTeamOrLabel;
}) => TelemetryIngestionBudgetResolvedScope = (data: {
  signal: TelemetryIngestionBudgetSignal;
  instance: TelemetryIngestionBudgetInstanceSettings;
  project: TelemetryIngestionBudgetProjectOverrides | null;
  owner: BudgetedTeamOrLabel;
}): TelemetryIngestionBudgetResolvedScope => {
  const resolved: TelemetryIngestionBudgetResolved =
    resolveTelemetryIngestionBudget({
      signal: data.signal,
      instance: data.instance.budgets,
      project: data.project,
      ingestionKey: null,
      instanceTotal: data.instance.total ?? null,
      projectTotal: data.project?.total ?? null,
      projectSignalShares: data.project?.projectSignalShares ?? null,
    });

  return {
    dailyBudget: resolveTelemetryIngestionTeamLabelBudget({
      scope: data.owner.scope,
      ownDailyBudgetInGB: data.owner.budgets[data.signal].dailyBudgetInGB,
      projectDailyBudget: getTighterTelemetryIngestionBudgetLimit(
        resolved.project.dailyBudget,
        resolved.projectTotal?.dailyBudget ?? NO_LIMIT,
      ),
    }),
    rateLimit: { bytes: null, source: null },
  };
};

// A scope of the status, and the signals it is shown with.
interface StatusScope {
  scope: TelemetryIngestionBudgetScope;
  scopeId: string;
  key: BudgetedKey | null;
  owner: BudgetedTeamOrLabel | null;
  signals: ReadonlyArray<TelemetryIngestionBudgetSignal>;
}

// One signal's status in one scope, from its limits and its counters. Pure.
export const buildTelemetryIngestionBudgetSignalStatus: (data: {
  signal: TelemetryIngestionBudgetSignal;
  limits: TelemetryIngestionBudgetResolvedScope;
  adminDailyBudgetBytes?: number | null | undefined;
  counters: TelemetryIngestionBudgetDayCounters | null;
  warningPercent: number;
}) => TelemetryIngestionBudgetSignalStatus = (data: {
  signal: TelemetryIngestionBudgetSignal;
  limits: TelemetryIngestionBudgetResolvedScope;
  adminDailyBudgetBytes?: number | null | undefined;
  counters: TelemetryIngestionBudgetDayCounters | null;
  warningPercent: number;
}): TelemetryIngestionBudgetSignalStatus => {
  const counters: TelemetryIngestionBudgetDayCounters | null = data.counters;
  const usedBytes: number | null = counters ? counters.usedBytes : null;
  const dailyBudgetBytes: number | null = data.limits.dailyBudget.bytes;

  return {
    signal: data.signal,
    dailyBudgetBytes: dailyBudgetBytes,
    dailyBudgetSource: data.limits.dailyBudget.source,
    ...(data.adminDailyBudgetBytes !== undefined
      ? { adminDailyBudgetBytes: data.adminDailyBudgetBytes }
      : {}),
    rateLimitBytesPerSecond: data.limits.rateLimit.bytes,
    rateLimitSource: data.limits.rateLimit.source,
    usedBytes: usedBytes,
    droppedBytes: counters ? counters.droppedBytes : null,
    droppedRequests: counters ? counters.droppedRequests : null,
    throttledRequests: counters ? counters.throttledRequests : null,
    percentUsed: computeTelemetryIngestionBudgetPercentUsed({
      usedBytes: usedBytes,
      dailyBudgetBytes: dailyBudgetBytes,
    }),
    state: getTelemetryIngestionBudgetState({
      usedBytes: usedBytes,
      dailyBudgetBytes: dailyBudgetBytes,
      warningPercent: data.warningPercent,
    }),
    warningCrossedAt: counters?.warningCrossedAt
      ? counters.warningCrossedAt.toISOString()
      : null,
    exhaustedAt: counters?.exhaustedAt
      ? counters.exhaustedAt.toISOString()
      : null,
  };
};

// The project's across-all-signals total status today, from its limits and counters. Pure.
export const buildTelemetryIngestionBudgetTotalStatus: (data: {
  limits: TelemetryIngestionBudgetResolvedScope;
  counters: TelemetryIngestionBudgetDayCounters | null;
  warningPercent: number;
}) => TelemetryIngestionBudgetTotalStatus = (data: {
  limits: TelemetryIngestionBudgetResolvedScope;
  counters: TelemetryIngestionBudgetDayCounters | null;
  warningPercent: number;
}): TelemetryIngestionBudgetTotalStatus => {
  const counters: TelemetryIngestionBudgetDayCounters | null = data.counters;
  const usedBytes: number | null = counters ? counters.usedBytes : null;
  const dailyBudgetBytes: number | null = data.limits.dailyBudget.bytes;

  return {
    dailyBudgetBytes: dailyBudgetBytes,
    dailyBudgetSource: data.limits.dailyBudget.source,
    rateLimitBytesPerSecond: data.limits.rateLimit.bytes,
    rateLimitSource: data.limits.rateLimit.source,
    usedBytes: usedBytes,
    droppedBytes: counters ? counters.droppedBytes : null,
    droppedRequests: counters ? counters.droppedRequests : null,
    throttledRequests: counters ? counters.throttledRequests : null,
    percentUsed: computeTelemetryIngestionBudgetPercentUsed({
      usedBytes: usedBytes,
      dailyBudgetBytes: dailyBudgetBytes,
    }),
    state: getTelemetryIngestionBudgetState({
      usedBytes: usedBytes,
      dailyBudgetBytes: dailyBudgetBytes,
      warningPercent: data.warningPercent,
    }),
    warningCrossedAt: counters?.warningCrossedAt
      ? counters.warningCrossedAt.toISOString()
      : null,
    exhaustedAt: counters?.exhaustedAt
      ? counters.exhaustedAt.toISOString()
      : null,
  };
};

// The limits a scope's signal resolves to, for the project or one key.
const getScopeLimits: (data: {
  signal: TelemetryIngestionBudgetSignal;
  instance: TelemetryIngestionBudgetInstanceSettings;
  project: TelemetryIngestionBudgetProjectOverrides | null;
  key: BudgetedKey | null;
}) => {
  limits: TelemetryIngestionBudgetResolvedScope;
  adminDailyBudgetBytes?: number | null | undefined;
} = (data: {
  signal: TelemetryIngestionBudgetSignal;
  instance: TelemetryIngestionBudgetInstanceSettings;
  project: TelemetryIngestionBudgetProjectOverrides | null;
  key: BudgetedKey | null;
}): {
  limits: TelemetryIngestionBudgetResolvedScope;
  adminDailyBudgetBytes?: number | null | undefined;
} => {
  const resolved: TelemetryIngestionBudgetResolved =
    resolveTelemetryIngestionBudget({
      signal: data.signal,
      instance: data.instance.budgets,
      project: data.project,
      ingestionKey: data.key ? data.key.budgets : null,
      instanceTotal: data.instance.total ?? null,
      projectTotal: data.project?.total ?? null,
      projectSignalShares: data.project?.projectSignalShares ?? null,
    });

  if (!data.key) {
    return {
      limits: resolved.project,
      adminDailyBudgetBytes: resolved.adminProjectDailyBudget?.bytes ?? null,
    };
  }

  return {
    limits: resolved.ingestionKey || {
      dailyBudget: { bytes: null, source: null },
      rateLimit: { bytes: null, source: null },
    },
  };
};

export default class TelemetryIngestionBudgetStatusReader {
  public static async getProjectStatus(data: {
    projectId: ObjectID;
    now?: Date | undefined;
    /*
     * Read the instance's budgets and the project's overrides as the ingest
     * gate reads them (TelemetryIngestionBudgetSettings' cache, a minute at
     * most behind a save), not fresh: for a reader that asks every minute
     * and wants what the gate decides by - Security Events' scans (#10431)
     * - rather than for a person who may just have saved a budget. The
     * keys', teams' and labels' budgets are read as ever.
     */
    readsSettingsAsIngestDoes?: boolean | undefined;
    /*
     * Tell what the telemetry queue refused of each signal in the past day
     * (#11440): for the person reading the project's usage and its
     * explorers, not for Security Events' scans, which ask about budgets.
     */
    includesQueueRefusals?: boolean | undefined;
  }): Promise<TelemetryIngestionBudgetStatus> {
    const now: Date = data.now || new Date();

    const instance: TelemetryIngestionBudgetInstanceSettings =
      data.readsSettingsAsIngestDoes
        ? await TelemetryIngestionBudgetSettings.getInstanceSettings()
        : await this.readInstanceSettings();
    const project: TelemetryIngestionBudgetProjectOverrides | null =
      data.readsSettingsAsIngestDoes
        ? await TelemetryIngestionBudgetSettings.getProjectOverrides(
            data.projectId,
          )
        : await this.readProjectOverrides(data.projectId);
    const keys: Array<BudgetedKey> = await this.readBudgetedKeys(
      data.projectId,
    );
    const owners: Array<BudgetedTeamOrLabel> =
      await this.readBudgetedTeamsAndLabels(data.projectId);

    const projectTotalLimits: TelemetryIngestionBudgetResolvedScope =
      resolveTelemetryIngestionTotalBudget({
        instance: instance.total ?? null,
        project: project?.total ?? null,
      });
    const hasProjectTotal: boolean =
      projectTotalLimits.dailyBudget.bytes !== null ||
      projectTotalLimits.rateLimit.bytes !== null;

    const day: TelemetryIngestionBudgetDay = getTelemetryIngestionBudgetDay({
      now: now,
      resetTime: instance.resetTime,
      timezone: instance.timezone,
    });

    /*
     * Every scope's counters, project first, then each key, five signals
     * each, then each team and label, with the four signals they budget, and
     * finally the project's total across all signals when one is in force.
     */
    const scopes: Array<StatusScope> = [
      {
        scope: TelemetryIngestionBudgetScope.Project,
        scopeId: data.projectId.toString(),
        key: null,
        owner: null,
        signals: TELEMETRY_INGESTION_BUDGET_SIGNALS,
      },
      ...keys.map((key: BudgetedKey): StatusScope => {
        return {
          scope: TelemetryIngestionBudgetScope.IngestionKey,
          scopeId: key.id,
          key: key,
          owner: null,
          signals: TELEMETRY_INGESTION_BUDGET_SIGNALS,
        };
      }),
      ...owners.map((owner: BudgetedTeamOrLabel): StatusScope => {
        return {
          scope: owner.scope,
          scopeId: owner.id,
          key: null,
          owner: owner,
          signals: TELEMETRY_INGESTION_TEAM_LABEL_BUDGET_SIGNALS,
        };
      }),
    ];

    const dayKeys: Array<TelemetryIngestionBudgetDayKeyParts> = [];

    for (const scope of scopes) {
      for (const signal of scope.signals) {
        dayKeys.push({
          dayId: day.id,
          scope: scope.scope,
          scopeId: scope.scopeId,
          signalSlug: getTelemetryIngestionBudgetSignalSlug(signal),
        });
      }
    }

    if (hasProjectTotal) {
      dayKeys.push({
        dayId: day.id,
        scope: TelemetryIngestionBudgetScope.Project,
        scopeId: data.projectId.toString(),
        signalSlug: TELEMETRY_INGESTION_BUDGET_TOTAL_SIGNAL_SLUG,
      });
    }

    const [counters, queueRefusals]: [
      Array<TelemetryIngestionBudgetDayCounters> | null,
      Array<TelemetryIngestionQueueRefusalStatus>,
    ] = await Promise.all([
      TelemetryIngestionBudgetCounter.readDayCounters(dayKeys),
      data.includesQueueRefusals
        ? this.readQueueRefusals({ projectId: data.projectId, now: now })
        : Promise.resolve([]),
    ]);

    let index: number = 0;

    const statuses: Array<TelemetryIngestionBudgetScopeStatus> = scopes.map(
      (scope: StatusScope): TelemetryIngestionBudgetScopeStatus => {
        const signals: Array<TelemetryIngestionBudgetSignalStatus> =
          scope.signals.map(
            (
              signal: TelemetryIngestionBudgetSignal,
            ): TelemetryIngestionBudgetSignalStatus => {
              const signalCounters: TelemetryIngestionBudgetDayCounters | null =
                counters ? counters[index] || null : null;
              index++;

              if (scope.owner) {
                return buildTelemetryIngestionBudgetSignalStatus({
                  signal: signal,
                  limits: getTeamLabelLimits({
                    signal: signal,
                    instance: instance,
                    project: project,
                    owner: scope.owner,
                  }),
                  counters: signalCounters,
                  warningPercent: instance.warningPercent,
                });
              }

              const scopeResolved: {
                limits: TelemetryIngestionBudgetResolvedScope;
                adminDailyBudgetBytes?: number | null | undefined;
              } = getScopeLimits({
                signal: signal,
                instance: instance,
                project: project,
                key: scope.key,
              });

              return buildTelemetryIngestionBudgetSignalStatus({
                signal: signal,
                limits: scopeResolved.limits,
                ...(scopeResolved.adminDailyBudgetBytes !== undefined
                  ? {
                      adminDailyBudgetBytes:
                        scopeResolved.adminDailyBudgetBytes,
                    }
                  : {}),
                counters: signalCounters,
                warningPercent: instance.warningPercent,
              });
            },
          );

        return {
          scope: scope.scope,
          ...(scope.key
            ? {
                ingestionKeyId: scope.key.id,
                ingestionKeyName: scope.key.name,
              }
            : {}),
          ...(scope.owner &&
          scope.owner.scope === TelemetryIngestionBudgetScope.Team
            ? { teamId: scope.owner.id, teamName: scope.owner.name }
            : {}),
          ...(scope.owner &&
          scope.owner.scope === TelemetryIngestionBudgetScope.Label
            ? {
                labelId: scope.owner.id,
                labelName: scope.owner.name,
                ...(scope.owner.color ? { labelColor: scope.owner.color } : {}),
              }
            : {}),
          signals: signals,
        };
      },
    );

    const projectTotal: TelemetryIngestionBudgetTotalStatus | undefined =
      hasProjectTotal
        ? buildTelemetryIngestionBudgetTotalStatus({
            limits: projectTotalLimits,
            counters: counters ? counters[index] || null : null,
            warningPercent: instance.warningPercent,
          })
        : undefined;

    return {
      dayStartsAt: day.startsAt.toISOString(),
      resetsAt: day.resetsAt.toISOString(),
      resetTime: instance.resetTime,
      timezone: instance.timezone,
      warningPercent: instance.warningPercent,
      countersAvailable: counters !== null,
      ...(projectTotal ? { projectTotal: projectTotal } : {}),
      project: statuses[0]!,
      ingestionKeys: statuses.slice(1, 1 + keys.length),
      teamsAndLabels: statuses.slice(1 + keys.length),
      queueRefusals: queueRefusals,
    };
  }

  /*
   * What the telemetry queue refused of the project's signals in the past
   * day (#11440), every key's rows added up by signal
   * (summarizeTelemetryQueueRefusals). A notice: a read that fails tells
   * of nothing rather than failing the budgets beside it.
   */
  public static async readQueueRefusals(data: {
    projectId: ObjectID;
    now: Date;
  }): Promise<Array<TelemetryIngestionQueueRefusalStatus>> {
    try {
      const rows: Array<TelemetryIngestionKeyRefusal> =
        await TelemetryIngestionKeyRefusalService.findBy({
          query: {
            projectId: data.projectId,
            reason: new Includes(
              Array.from(QUEUE_TELEMETRY_INGEST_REFUSAL_REASONS),
            ),
            lastRefusedAt: new GreaterThan(
              new Date(
                data.now.getTime() -
                  TELEMETRY_INGESTION_QUEUE_REFUSAL_LOOKBACK_MS,
              ),
            ),
          },
          select: {
            reason: true,
            surface: true,
            refusedCount: true,
            firstRefusedAt: true,
            lastRefusedAt: true,
          },
          skip: 0,
          limit: LIMIT_MAX,
          props: { isRoot: true },
        });

      return summarizeTelemetryQueueRefusals(
        rows.map(
          (
            row: TelemetryIngestionKeyRefusal,
          ): TelemetryIngestQueueRefusalRow => {
            const lastRefusedAt: Date = new Date(
              row.lastRefusedAt as Date | string,
            );

            return {
              reason: String(row.reason || ""),
              surface: String(row.surface || ""),
              count: Number(row.refusedCount),
              firstRefusedAt: row.firstRefusedAt
                ? new Date(row.firstRefusedAt as Date | string)
                : lastRefusedAt,
              lastRefusedAt: lastRefusedAt,
            };
          },
        ),
      );
    } catch (err) {
      logger.warn(
        `TelemetryIngestionBudgetStatusReader: could not read what the telemetry queue refused of project ${data.projectId.toString()}`,
      );
      logger.warn(err);
      return [];
    }
  }

  // Whether any signal of a status is past its warning or used up.
  public static getWorstState(
    status: TelemetryIngestionBudgetScopeStatus,
  ): TelemetryIngestionBudgetState {
    const states: Array<TelemetryIngestionBudgetState> = status.signals.map(
      (signal: TelemetryIngestionBudgetSignalStatus) => {
        return signal.state;
      },
    );

    if (states.includes(TelemetryIngestionBudgetState.Exhausted)) {
      return TelemetryIngestionBudgetState.Exhausted;
    }

    if (states.includes(TelemetryIngestionBudgetState.Warning)) {
      return TelemetryIngestionBudgetState.Warning;
    }

    return TelemetryIngestionBudgetState.Ok;
  }

  private static async readInstanceSettings(): Promise<TelemetryIngestionBudgetInstanceSettings> {
    try {
      return await TelemetryIngestionBudgetSettings.getInstanceSettings({
        fresh: true,
      });
    } catch (err) {
      logger.warn(
        "TelemetryIngestionBudgetStatusReader: could not read the instance's ingestion budgets fresh; answering from the cache",
      );
      logger.warn(err);
      return TelemetryIngestionBudgetSettings.getInstanceSettings();
    }
  }

  private static async readProjectOverrides(
    projectId: ObjectID,
  ): Promise<TelemetryIngestionBudgetProjectOverrides | null> {
    try {
      return await TelemetryIngestionBudgetSettings.getProjectOverrides(
        projectId,
        { fresh: true },
      );
    } catch (err) {
      logger.warn(
        `TelemetryIngestionBudgetStatusReader: could not read project ${projectId.toString()}'s ingestion budgets fresh; answering from the cache`,
      );
      logger.warn(err);
      return TelemetryIngestionBudgetSettings.getProjectOverrides(projectId);
    }
  }

  // The project's ingestion keys that set a budget or a rate of their own.
  private static async readBudgetedKeys(
    projectId: ObjectID,
  ): Promise<Array<BudgetedKey>> {
    const rows: Array<TelemetryIngestionKey> =
      await TelemetryIngestionKeyService.findBy({
        query: { projectId: projectId },
        select: SELECT_KEY_BUDGETS as never,
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      });

    const keys: Array<BudgetedKey> = [];

    for (const row of rows) {
      const budgets: TelemetryIngestionBudgetStoredSettings =
        readTelemetryIngestionBudgetStoredSettings(row);

      if (!row.id || !hasAnyTelemetryIngestionBudgetSetting(budgets)) {
        continue;
      }

      keys.push({
        id: row.id.toString(),
        name: typeof row.name === "string" ? row.name : "",
        budgets: budgets,
      });
    }

    return keys.sort((a: BudgetedKey, b: BudgetedKey): number => {
      return a.name.localeCompare(b.name);
    });
  }

  /*
   * The project's teams and labels with a budget of their own (#6386),
   * teams first, each by name.
   */
  private static async readBudgetedTeamsAndLabels(
    projectId: ObjectID,
  ): Promise<Array<BudgetedTeamOrLabel>> {
    const rows: Array<TelemetryIngestionTeamLabelBudget> =
      await TelemetryIngestionTeamLabelBudgetService.findBy({
        query: { projectId: projectId },
        select: SELECT_TEAM_LABEL_BUDGETS as never,
        skip: 0,
        limit: LIMIT_MAX,
        props: { isRoot: true },
      });

    const owners: Array<BudgetedTeamOrLabel> = [];

    for (const row of rows) {
      const budgets: TelemetryIngestionBudgetStoredSettings =
        readTelemetryIngestionBudgetStoredSettings(row);

      if (!hasAnyTelemetryIngestionBudgetSetting(budgets)) {
        continue;
      }

      if (row.teamId) {
        owners.push({
          scope: TelemetryIngestionBudgetScope.Team,
          id: row.teamId.toString(),
          name: typeof row.team?.name === "string" ? row.team.name : "",
          color: null,
          budgets: budgets,
        });
      } else if (row.labelId) {
        owners.push({
          scope: TelemetryIngestionBudgetScope.Label,
          id: row.labelId.toString(),
          name: typeof row.label?.name === "string" ? row.label.name : "",
          color: row.label?.color ? row.label.color.toString() : null,
          budgets: budgets,
        });
      }
    }

    return owners.sort(
      (a: BudgetedTeamOrLabel, b: BudgetedTeamOrLabel): number => {
        if (a.scope !== b.scope) {
          return a.scope === TelemetryIngestionBudgetScope.Team ? -1 : 1;
        }

        return a.name.localeCompare(b.name);
      },
    );
  }
}
