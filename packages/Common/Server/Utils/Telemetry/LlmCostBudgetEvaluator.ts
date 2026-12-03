import LlmCostBudget from "../../../Models/DatabaseModels/LlmCostBudget";
import MetricType from "../../../Models/DatabaseModels/MetricType";
import { MetricPointType } from "../../../Models/AnalyticsModels/Metric";
import OneUptimeDate from "../../../Types/Date";
import { JSONObject } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import ServiceType from "../../../Types/Telemetry/ServiceType";
import { getLlmProviderStoredValues } from "../../../Types/Telemetry/LlmProviders";
import {
  LlmUsageDimension,
  LlmUsageResponse,
  LlmUsageSource,
} from "../../../Types/Telemetry/LlmUsageApi";
import ArrayUtil from "../../../Utils/Array";
import LlmUsageUtil from "../../../Utils/Telemetry/LlmUsage";
import LlmCostBudgetService from "../../Services/LlmCostBudgetService";
import MetricService from "../../Services/MetricService";
import JobDeadline from "../JobDeadline";
import logger, { LogAttributes } from "../Logger";
import CaptureSpan from "../Telemetry/CaptureSpan";
import LlmMetricUsageReader, {
  LlmBudgetScopeMetricRow,
  LlmBudgetScopesReadQuery,
} from "./LlmMetricUsageReader";
import LlmUsageReader, {
  LlmBudgetScopeSpanRow,
  LlmUsageReadQuery,
} from "./LlmUsageReader";
import LlmBudgetSpendSource from "../../../Types/LlmObservability/LlmBudgetSpendSource";
import LlmProviderSpend from "../LlmObservability/LlmProviderSpend";
import TelemetryUtil from "./Telemetry";

/*
 * Evaluates LLM cost budgets against the day's LLM spend.
 *
 * Spend is what the Usage tab counts for the same scope (LlmUsageReader):
 * the AI calls (GenAI spans), each model call once, and the usage metrics
 * (GenAI metrics) - each service counted from the signal it sends, its AI
 * calls where they report a cost and its usage metrics where they do not.
 * So a coding tool that sends only metrics counts toward a budget beside
 * the apps that send calls, and an app that sends both counts once; see
 * resolveSpend.
 *
 * The worker job (App/FeatureSet/Workers/Jobs/Llm/EvaluateLlmCostBudgets.ts)
 * calls evaluateAllBudgets() on a 15-minute tick. For each enabled budget it
 * sums the UTC day's spend from ClickHouse (scoped by the budget's optional
 * service / provider / model filters), stamps the spend back onto the budget
 * row for the dashboard, and publishes two gauge metrics. A project's
 * budgets share one read of its day by service, provider and model, each
 * keeping the rows of its scope (evaluateProjectBudgets):
 *
 *   oneuptime.llm.budget.spend.usd      — the day's spend so far, in USD
 *   oneuptime.llm.budget.percent.used   — spend as a percent of the budget
 *
 * Budgets do NOT alert directly. Alerting is a Metrics monitor on these
 * series — filter by the oneuptime.llm.budget.id attribute (stable across
 * renames; the name attribute is for charts and changes when the budget is
 * renamed) — which brings thresholds, formulas, anomaly baselines, incidents
 * and on-call routing without a parallel alerting pipeline here.
 *
 * The series gets ONE point per budget per 15-minute sweep. A monitor on it
 * must use a rolling window of at least 15 minutes (30 recommended): the
 * 1-minute default would see an empty series between sweeps and flap.
 */

export const LLM_BUDGET_SPEND_METRIC_NAME: string =
  "oneuptime.llm.budget.spend.usd";
export const LLM_BUDGET_PERCENT_METRIC_NAME: string =
  "oneuptime.llm.budget.percent.used";

// Attribute keys carried by both budget metrics, for monitor/chart filtering.
export const LLM_BUDGET_ID_ATTRIBUTE: string = "oneuptime.llm.budget.id";
export const LLM_BUDGET_NAME_ATTRIBUTE: string = "oneuptime.llm.budget.name";
export const LLM_BUDGET_PROVIDER_ATTRIBUTE: string =
  "oneuptime.llm.budget.provider";
export const LLM_BUDGET_MODEL_ATTRIBUTE: string = "oneuptime.llm.budget.model";
export const LLM_BUDGET_SERVICE_ID_ATTRIBUTE: string =
  "oneuptime.llm.budget.service.id";

/*
 * Matches the derived-metric retention the trace/metric recording rules use.
 * The series exists for monitors and short-range charts; long-range spend
 * history belongs to the spans themselves.
 */
const BUDGET_METRIC_RETENTION_IN_DAYS: number = 15;

/*
 * Which signal a budget's spend figure came from: the AI calls ("spans"),
 * the usage metrics ("metrics"), or some services' calls and other
 * services' metrics ("both"). "none" means every source it counts was
 * empty — a genuinely idle scope, not a failure. "providers" is what the
 * connected AI provider accounts report, for a budget that counts them
 * (LlmCostBudget.spendSource).
 */
export type LlmSpendSource =
  | "spans"
  | "metrics"
  | "both"
  | "providers"
  | "none";

const SPEND_SOURCES: Record<LlmUsageSource, LlmSpendSource> = {
  [LlmUsageSource.Calls]: "spans",
  [LlmUsageSource.Metrics]: "metrics",
  [LlmUsageSource.Both]: "both",
  [LlmUsageSource.None]: "none",
};

export interface LlmResolvedSpend {
  spendInUSD: number;
  source: LlmSpendSource;
}

/*
 * A project's day so far by service, provider and model: the rows every
 * budget of the project on the telemetry folds its own spend from.
 */
export interface LlmProjectSpendRows {
  calls: Array<LlmBudgetScopeSpanRow>;
  metrics: Array<LlmBudgetScopeMetricRow>;
}

// How many budgets one read of the budget table returns.
const BUDGET_PAGE_SIZE: number = 1000;

/*
 * How many projects a sweep evaluates at once: each is two queries, run
 * together (LlmUsageReader.read), so this many projects keep twice as many
 * reads in flight.
 */
const PROJECTS_AT_ONCE: number = 4;

export default class LlmCostBudgetEvaluator {
  /**
   * Percent of the daily budget consumed. 0 when the budget is missing or
   * invalid — never NaN/Infinity, since these values feed monitors.
   */
  public static computePercentUsed(data: {
    spendInUSD: number;
    dailyBudgetInUSD: number;
  }): number {
    if (
      !isFinite(data.dailyBudgetInUSD) ||
      data.dailyBudgetInUSD <= 0 ||
      !isFinite(data.spendInUSD) ||
      data.spendInUSD < 0
    ) {
      return 0;
    }

    const percent: number = (data.spendInUSD / data.dailyBudgetInUSD) * 100;

    // Trim float noise; hundredth-of-a-percent resolution is plenty.
    return Math.round(percent * 100) / 100;
  }

  /**
   * Start of the UTC day `now` falls in. UTC-explicit (not process-zone) so
   * the budget day is the same day everywhere OneUptime runs.
   */
  public static getUtcDayStart(now: Date): Date {
    return new Date(
      Date.UTC(now.getUTCFullYear(), now.getUTCMonth(), now.getUTCDate()),
    );
  }

  /**
   * The usage read for a budget: the UTC day so far, totals only, narrowed
   * by the budget's optional service / provider / model scoping - on the AI
   * calls and on the usage metrics alike (LlmUsageReader). A provider is
   * matched under every spelling it is stored or sent as.
   */
  public static buildUsageQuery(data: {
    budget: LlmCostBudget;
    dayStart: Date;
    now: Date;
  }): LlmUsageReadQuery {
    return {
      projectId: data.budget.projectId!,
      startTime: data.dayStart,
      endTime: data.now,
      dimension: LlmUsageDimension.None,
      serviceId: data.budget.serviceId || undefined,
      llmSystem: data.budget.llmSystem || undefined,
      llmModel: data.budget.llmModel || undefined,
    };
  }

  /**
   * Build the two metric rows one evaluation publishes for one budget.
   * Pure — mirrors the derived-metric row shape the trace recording rules
   * write — so the series shape is unit-testable.
   */
  public static buildBudgetMetricRows(data: {
    budget: LlmCostBudget;
    spendInUSD: number;
    percentUsed: number;
    now: Date;
  }): Array<JSONObject> {
    const attributes: Record<string, string> = {
      [LLM_BUDGET_ID_ATTRIBUTE]: data.budget.id?.toString() || "",
      [LLM_BUDGET_NAME_ATTRIBUTE]: data.budget.name || "",
    };

    /*
     * Provider accounts' bills name no service (#6557): omit the service label
     * for a Providers budget even on a row written before the cleanup
     * migration runs.
     */
    if (
      data.budget.serviceId &&
      data.budget.spendSource !== LlmBudgetSpendSource.Providers
    ) {
      attributes[LLM_BUDGET_SERVICE_ID_ATTRIBUTE] =
        data.budget.serviceId.toString();
    }

    if (data.budget.llmSystem) {
      attributes[LLM_BUDGET_PROVIDER_ATTRIBUTE] = data.budget.llmSystem;
    }

    if (data.budget.llmModel) {
      attributes[LLM_BUDGET_MODEL_ATTRIBUTE] = data.budget.llmModel;
    }

    const retentionDate: Date = OneUptimeDate.addRemoveDurationInDays(
      data.now,
      BUDGET_METRIC_RETENTION_IN_DAYS,
    );

    const buildRow: (name: string, value: number) => JSONObject = (
      name: string,
      value: number,
    ): JSONObject => {
      return {
        _id: ObjectID.generateTimeOrdered().toString(),
        projectId: data.budget.projectId!.toString(),
        createdAt: OneUptimeDate.toClickhouseDateTime(data.now),
        time: OneUptimeDate.toClickhouseDateTime(data.now),
        timeUnixNano: (data.now.getTime() * 1_000_000).toString(),
        primaryEntityType: ServiceType.OpenTelemetry,
        name: name,
        metricPointType: MetricPointType.Gauge,
        value: value,
        attributes: attributes,
        attributeKeys: Object.keys(attributes).sort(),
        retentionDate: OneUptimeDate.toClickhouseDateTime(retentionDate),
      };
    };

    return [
      buildRow(LLM_BUDGET_SPEND_METRIC_NAME, data.spendInUSD),
      buildRow(LLM_BUDGET_PERCENT_METRIC_NAME, data.percentUsed),
    ];
  }

  /*
   * Every enabled budget, read a page at a time (#12262): a fixed cap
   * once left every budget past it unread, never evaluated.
   */
  public static async loadEnabledBudgets(): Promise<Array<LlmCostBudget>> {
    const budgets: Array<LlmCostBudget> = [];

    await LlmCostBudgetService.forEachBatchByKeyset({
      query: {
        isEnabled: true,
      },
      select: {
        _id: true,
        projectId: true,
        name: true,
        dailyBudgetInUSD: true,
        serviceId: true,
        llmSystem: true,
        llmModel: true,
        spendSource: true,
        spendLastEvaluatedAt: true,
      },
      batchSize: BUDGET_PAGE_SIZE,
      props: {
        isRoot: true,
      },
      onBatch: async (batch: Array<LlmCostBudget>): Promise<void> => {
        budgets.push(...batch);
      },
    });

    return budgets;
  }

  // Whether an evaluation stamps the budget: it has an id, a project and a daily amount.
  public static isEvaluable(budget: LlmCostBudget): boolean {
    return Boolean(budget.id && budget.projectId && budget.dailyBudgetInUSD);
  }

  /*
   * The budgets by project, the project whose budget has waited longest
   * first: one never evaluated before any other, then the oldest
   * evaluation. A sweep cut short by its deadline leaves the projects it
   * did not reach first in line for the next, so every budget is evaluated
   * in turn - in a fixed order the same last ones were cut every time, and
   * never fed their monitors (#12262). Ties go by the project's id, and a
   * project's budgets keep the order they were read in.
   */
  public static groupByProjectStalestFirst(
    budgets: Array<LlmCostBudget>,
  ): Array<Array<LlmCostBudget>> {
    const projects: Map<
      string,
      { budgets: Array<LlmCostBudget>; waitingSince: number }
    > = new Map();

    for (const budget of budgets) {
      const projectId: string = budget.projectId?.toString() || "";
      const evaluatedAt: number = budget.spendLastEvaluatedAt
        ? new Date(budget.spendLastEvaluatedAt).getTime()
        : Number.NEGATIVE_INFINITY;
      const project: { budgets: Array<LlmCostBudget>; waitingSince: number } =
        projects.get(projectId) || {
          budgets: [],
          waitingSince: Number.POSITIVE_INFINITY,
        };

      project.budgets.push(budget);
      project.waitingSince = Math.min(
        project.waitingSince,
        Number.isNaN(evaluatedAt) ? Number.NEGATIVE_INFINITY : evaluatedAt,
      );
      projects.set(projectId, project);
    }

    return Array.from(projects.entries())
      .sort(
        (
          [aId, a]: [string, { waitingSince: number }],
          [bId, b]: [string, { waitingSince: number }],
        ): number => {
          if (a.waitingSince !== b.waitingSince) {
            return a.waitingSince < b.waitingSince ? -1 : 1;
          }

          return aId < bId ? -1 : aId > bId ? 1 : 0;
        },
      )
      .map(
        ([, project]: [
          string,
          { budgets: Array<LlmCostBudget> },
        ]): Array<LlmCostBudget> => {
          return project.budgets;
        },
      );
  }

  /**
   * Evaluate every enabled budget, a project at a time and a few projects
   * at once, the project waiting longest first. One bad budget never aborts
   * the sweep. Once the run's `deadline` has passed - its time limit, or
   * its lease lost (RunCron, CronLock) - no further project is started; the
   * ones in flight finish, and the next tick starts with the projects this
   * one did not reach.
   */
  @CaptureSpan()
  public static async evaluateAllBudgets(options?: {
    deadline?: JobDeadline | undefined;
  }): Promise<void> {
    /*
     * Only the budgets an evaluation stamps: one it skips (no daily amount)
     * would otherwise keep its project first in line on every tick.
     */
    const budgets: Array<LlmCostBudget> = (
      await this.loadEnabledBudgets()
    ).filter((budget: LlmCostBudget): boolean => {
      return this.isEvaluable(budget);
    });

    if (budgets.length === 0) {
      return;
    }

    logger.debug(
      `Llm:EvaluateLlmCostBudgets: evaluating ${budgets.length} enabled budget(s)`,
    );

    const projects: Array<Array<LlmCostBudget>> =
      this.groupByProjectStalestFirst(budgets);
    const now: Date = new Date();
    let evaluated: number = 0;
    let stopped: boolean = false;

    await ArrayUtil.forEachWithConcurrency(
      projects,
      PROJECTS_AT_ONCE,
      async (projectBudgets: Array<LlmCostBudget>): Promise<void> => {
        if (stopped || options?.deadline?.hasPassed()) {
          if (!stopped) {
            stopped = true;
            logger.debug(
              `Llm:EvaluateLlmCostBudgets: the run's deadline has passed; stopping after ${evaluated} of ${budgets.length} budget(s). The next tick starts with the projects this one did not reach.`,
            );
          }

          return;
        }

        evaluated += projectBudgets.length;

        // Each budget's failure is its own; this catches what is not, so it never stops the others.
        try {
          await this.evaluateProjectBudgets({ budgets: projectBudgets, now });
        } catch (err) {
          logger.error(
            `LLM cost budgets of project ${projectBudgets[0]?.projectId?.toString() ?? "?"} failed: ${
              err instanceof Error ? err.message : String(err)
            }`,
            {
              projectId: projectBudgets[0]?.projectId?.toString(),
            } as LogAttributes,
          );
        }
      },
    );
  }

  /*
   * Evaluate one project's budgets. Its budgets on the telemetry are
   * folded from one read of the project's day by service, provider and
   * model (two queries, whatever the number of budgets: #12262), each
   * budget keeping the rows of its scope - the figure its own read made.
   * A project with one such budget reads it as before, narrowed to its
   * scope, and so does every budget of a project whose rows are more than
   * one read returns. A budget on the provider accounts reads their bill.
   * A failed read fails the budgets it was for, never the sweep.
   */
  @CaptureSpan()
  public static async evaluateProjectBudgets(data: {
    budgets: Array<LlmCostBudget>;
    now: Date;
  }): Promise<void> {
    const budgets: Array<LlmCostBudget> = data.budgets.filter(
      (budget: LlmCostBudget): boolean => {
        return this.isEvaluable(budget);
      },
    );
    const onTelemetry: Array<LlmCostBudget> = budgets.filter(
      (budget: LlmCostBudget): boolean => {
        return budget.spendSource !== LlmBudgetSpendSource.Providers;
      },
    );
    const dayStart: Date = this.getUtcDayStart(data.now);

    let projectRows: LlmProjectSpendRows | null = null;
    let projectReadError: unknown = undefined;

    if (onTelemetry.length > 1) {
      try {
        projectRows = await this.readProjectSpendRows({
          projectId: onTelemetry[0]!.projectId!,
          dayStart: dayStart,
          now: data.now,
        });
      } catch (err) {
        projectReadError = err;
      }
    }

    for (const budget of budgets) {
      try {
        const fromProjectRows: boolean =
          budget.spendSource !== LlmBudgetSpendSource.Providers &&
          onTelemetry.length > 1;

        if (fromProjectRows && projectReadError !== undefined) {
          throw projectReadError;
        }

        const resolved: LlmResolvedSpend =
          fromProjectRows && projectRows
            ? this.resolveSpendFromRows({ budget: budget, rows: projectRows })
            : await this.resolveSpend({
                budget: budget,
                dayStart: dayStart,
                now: data.now,
              });

        await this.recordSpend({
          budget: budget,
          resolved: resolved,
          now: data.now,
        });
      } catch (err) {
        logger.error(
          `LLM cost budget ${budget.id?.toString()} for project ${budget.projectId?.toString() ?? "?"} failed: ${
            err instanceof Error ? err.message : String(err)
          }`,
          { projectId: budget.projectId?.toString() } as LogAttributes,
        );
      }
    }
  }

  /*
   * A project's day so far, by service, provider and model: the AI calls
   * and the usage metrics, one query each. null when either holds more
   * rows than one read returns - each budget then reads its own.
   */
  @CaptureSpan()
  public static async readProjectSpendRows(data: {
    projectId: ObjectID;
    dayStart: Date;
    now: Date;
  }): Promise<LlmProjectSpendRows | null> {
    const query: LlmBudgetScopesReadQuery = {
      projectId: data.projectId,
      startTime: data.dayStart,
      endTime: data.now,
    };

    const [calls, metrics] = await Promise.all([
      LlmUsageReader.readBudgetScopeSpanRows(query),
      LlmMetricUsageReader.readBudgetScopeRows(query),
    ]);

    if (calls.truncated || metrics.truncated) {
      return null;
    }

    return { calls: calls.rows, metrics: metrics.rows };
  }

  /*
   * A budget's spend from its project's rows: the rows of its service,
   * provider (any spelling it is stored or sent as, on the calls' provider
   * or either key a metric point names one under) and model, folded as
   * its own read folds them (LlmUsageUtil.fold). The rows of a scope add
   * up to what that read answers, so the figure is the one it made.
   */
  public static resolveSpendFromRows(data: {
    budget: LlmCostBudget;
    rows: LlmProjectSpendRows;
  }): LlmResolvedSpend {
    const serviceId: string | undefined = data.budget.serviceId
      ? data.budget.serviceId.toString()
      : undefined;
    const spellings: Array<string> | undefined = data.budget.llmSystem
      ? getLlmProviderStoredValues(data.budget.llmSystem)
      : undefined;
    const model: string | undefined = data.budget.llmModel || undefined;

    const inScope: (row: {
      service: string;
      llmModel: string;
      providers: Array<string>;
    }) => boolean = (row: {
      service: string;
      llmModel: string;
      providers: Array<string>;
    }): boolean => {
      return (
        (serviceId === undefined || row.service === serviceId) &&
        (spellings === undefined ||
          row.providers.some((provider: string): boolean => {
            return spellings.includes(provider);
          })) &&
        (model === undefined || row.llmModel === model)
      );
    };

    const usage: LlmUsageResponse = LlmUsageUtil.fold({
      spanRows: data.rows.calls.filter(
        (row: LlmBudgetScopeSpanRow): boolean => {
          return inScope({
            service: row.service,
            llmModel: row.llmModel,
            providers: [row.llmSystem],
          });
        },
      ),
      metricRows: data.rows.metrics.filter(
        (row: LlmBudgetScopeMetricRow): boolean => {
          return inScope({
            service: row.service || "",
            llmModel: row.llmModel,
            providers: [row.llmSystem, row.llmProviderName],
          });
        },
      ),
      options: { dimension: LlmUsageDimension.None },
    });

    return this.toResolvedSpend(usage);
  }

  /**
   * Evaluate one budget: sum the day's spend, stamp it on the row, and
   * publish the spend / percent-used metric points.
   */
  @CaptureSpan()
  public static async evaluateBudget(data: {
    budget: LlmCostBudget;
    now: Date;
  }): Promise<void> {
    const budget: LlmCostBudget = data.budget;

    if (!budget.id || !budget.projectId || !budget.dailyBudgetInUSD) {
      return;
    }

    const dayStart: Date = this.getUtcDayStart(data.now);

    const resolved: LlmResolvedSpend = await this.resolveSpend({
      budget: budget,
      dayStart: dayStart,
      now: data.now,
    });

    await this.recordSpend({
      budget: budget,
      resolved: resolved,
      now: data.now,
    });
  }

  /*
   * Stamp a budget's spend on its row, for the dashboard's Budgets tab, and
   * publish the spend / percent-used metric points.
   */
  private static async recordSpend(data: {
    budget: LlmCostBudget;
    resolved: LlmResolvedSpend;
    now: Date;
  }): Promise<void> {
    const budget: LlmCostBudget = data.budget;
    const resolved: LlmResolvedSpend = data.resolved;
    const spendInUSD: number = resolved.spendInUSD;

    if (!budget.id || !budget.projectId || !budget.dailyBudgetInUSD) {
      return;
    }

    logger.debug(
      `LLM cost budget ${budget.id.toString()}: spend ${spendInUSD} USD sourced from ${resolved.source}`,
    );

    const percentUsed: number = this.computePercentUsed({
      spendInUSD: spendInUSD,
      dailyBudgetInUSD: budget.dailyBudgetInUSD,
    });

    // Stamp the spend for the dashboard's Budgets tab.
    await LlmCostBudgetService.updateOneById({
      id: budget.id,
      data: {
        currentDaySpendInUSD: spendInUSD,
        spendLastEvaluatedAt: data.now,
      },
      props: {
        isRoot: true,
      },
    });

    await this.writeBudgetMetrics({
      budget: budget,
      spendInUSD: spendInUSD,
      percentUsed: percentUsed,
      now: data.now,
    });
  }

  /**
   * The day's spend for a budget, and which telemetry signal it came from.
   *
   * Each service in the budget's scope is counted from the signal it sends
   * (LlmUsageUtil): its AI calls when they report a cost, else its usage
   * metrics. Never both for one service: instrumentations that emit both
   * signals (OpenLLMetry is the common case) would be counted twice, and for
   * a budget that gates alerting an inflated figure is worse than a missing
   * one — it fires on spend that never happened. And never only one for the
   * whole scope: a coding tool that sends only metrics (Claude Code, Codex,
   * Cursor's export) counts beside the apps that send calls, where it once
   * vanished as soon as any app sent a call with a cost.
   *
   * Each model call counts once: an agent run's or a wrapper span's repeat
   * of its calls' cost is left out (LlmCountedCallsSql).
   *
   * A failed read propagates (both reads 'throw' on a timeout): returning 0
   * on error would silently suppress a real breach. evaluateAllBudgets
   * isolates the failure to the one budget.
   */
  @CaptureSpan()
  public static async resolveSpend(data: {
    budget: LlmCostBudget;
    dayStart: Date;
    now: Date;
  }): Promise<LlmResolvedSpend> {
    /*
     * A budget on the provider accounts counts their bill and nothing else:
     * the bill already holds every call the spans and metrics would count.
     * The service scope does not apply (a bill names no service); the
     * provider and model scopes do.
     */
    if (data.budget.spendSource === LlmBudgetSpendSource.Providers) {
      const providerSpend: number = await LlmProviderSpend.getCostInUSD({
        projectId: data.budget.projectId!,
        startTime: data.dayStart,
        endTime: data.now,
        provider: data.budget.llmSystem,
        model: data.budget.llmModel,
      });

      return providerSpend > 0
        ? { spendInUSD: providerSpend, source: "providers" }
        : { spendInUSD: 0, source: "none" };
    }

    const usage: LlmUsageResponse = await LlmUsageReader.read(
      this.buildUsageQuery(data),
    );

    return this.toResolvedSpend(usage);
  }

  // A budget's spend from its scope's usage: the cost, and the signal it came from.
  private static toResolvedSpend(usage: LlmUsageResponse): LlmResolvedSpend {
    const spendInUSD: number = Number.isFinite(usage.totals.costUsd)
      ? Math.max(0, usage.totals.costUsd)
      : 0;

    if (spendInUSD <= 0) {
      return { spendInUSD: 0, source: "none" };
    }

    return {
      spendInUSD: spendInUSD,
      source: SPEND_SOURCES[usage.totals.costSource] || "none",
    };
  }

  /**
   * Publish the budget's spend and percent-used gauge points, and register
   * the metric names so they appear in the dashboard's metric picker and the
   * Metrics-monitor builder.
   */
  @CaptureSpan()
  private static async writeBudgetMetrics(data: {
    budget: LlmCostBudget;
    spendInUSD: number;
    percentUsed: number;
    now: Date;
  }): Promise<void> {
    const rows: Array<JSONObject> = this.buildBudgetMetricRows(data);

    await MetricService.insertJsonRows(rows);

    const spendType: MetricType = new MetricType();
    spendType.name = LLM_BUDGET_SPEND_METRIC_NAME;
    spendType.description =
      "LLM spend accrued so far in the current UTC day for an LLM cost budget, in USD. One point per budget every 15 minutes; filter by the oneuptime.llm.budget.id attribute.";
    spendType.unit = "USD";

    const percentType: MetricType = new MetricType();
    percentType.name = LLM_BUDGET_PERCENT_METRIC_NAME;
    percentType.description =
      "LLM spend as a percent of an LLM cost budget's daily limit. One point per budget every 15 minutes — alert with a Metrics monitor (e.g. value >= 80) using a rolling window of 30 minutes, filtered by oneuptime.llm.budget.id.";
    percentType.unit = "%";

    /*
     * Registration is what makes the names show up in the metric picker —
     * fire-and-forget, a registration failure must not fail the sweep.
     */
    TelemetryUtil.indexMetricNameServiceNameMap({
      metricNameServiceNameMap: {
        [LLM_BUDGET_SPEND_METRIC_NAME]: spendType,
        [LLM_BUDGET_PERCENT_METRIC_NAME]: percentType,
      },
      projectId: data.budget.projectId!,
    }).catch((err: Error) => {
      logger.error(err);
    });
  }
}
