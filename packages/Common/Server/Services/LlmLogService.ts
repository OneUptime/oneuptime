import DatabaseService, { ServerLogRetentionOfTable } from "./DatabaseService";
import Model from "../../Models/DatabaseModels/LlmLog";
import { IsBillingEnabled } from "../EnvironmentConfig";
import { LogRetentionKind } from "../../Types/Retention/LogRetention";
import ObjectID from "../../Types/ObjectID";
import BadDataException from "../../Types/Exception/BadDataException";
import AiTokenCount, { AiTokenUsageSum } from "../../Types/AI/AiTokenCount";
import type { AiDayUsage } from "../Utils/AI/AiDailyUsageCounter";
import CaptureSpan from "../Utils/Telemetry/CaptureSpan";
import FindBy from "../Types/Database/FindBy";
import CountBy from "../Types/Database/CountBy";
import { OnFind } from "../Types/Database/Hooks";
import PositiveNumber from "../../Types/PositiveNumber";
import PrivateRecordReadFilter from "../Utils/Permission/PrivateRecordReadFilter";

/*
 * The cached part of the tokens a usage aggregate adds up: read from and
 * written to the provider's prompt cache. AiTokenCount weighs the sums, so a
 * limit counts AI work by what it cost, as the AI Logs show each call. Both
 * columns are NOT NULL DEFAULT 0, so a row written before they existed counts
 * every one of its tokens as a fresh one, as it always did.
 */
const CACHE_TOKEN_SUMS: string =
  'COALESCE(SUM("log"."cachedInputTokens"), 0) AS "cacheRead", COALESCE(SUM("log"."cacheCreationTokens"), 0) AS "cacheWrite"';

/*
 * What a cached token counts as depends on the model the call asked for
 * (AiTokenCount.getCacheWeights), so a usage aggregate sums each model's
 * calls apart: one row per model, the model beside its sums.
 */
const MODEL_OF_THE_SUMS: string = '"log"."modelName" AS "modelName"';
const GROUP_BY_MODEL: string = 'GROUP BY "log"."modelName"';

// What a usage aggregate hands back for a day's tokens: SQL sums, as strings.
type SummedTokens = string | number | null | undefined;

interface SummedTokensOfAModel {
  modelName?: string | null | undefined;
  total: SummedTokens;
  cacheRead?: SummedTokens;
  cacheWrite?: SummedTokens;
}

/*
 * A day's tokens as OneUptime counts them, from the summed tokens and the
 * summed cache columns (CACHE_TOKEN_SUMS) of each model: every model's day
 * is counted at its own weights, and the counts added up. A model's day is
 * counted as one: its weighted parts are rounded up once, where the AI Logs
 * round each call's, so the day can count a token or so per call less than
 * its rows add up to.
 */
function countSummedTokens(rows: Array<SummedTokensOfAModel>): number {
  return countUsageSums(rows.map(toUsageSum));
}

function countUsageSums(sums: Array<AiTokenUsageSum>): number {
  return sums.reduce((total: number, sum: AiTokenUsageSum): number => {
    return total + AiTokenCount.count(sum);
  }, 0);
}

/*
 * One model's row of a usage aggregate, its SQL sums read as counts: what
 * the running count of today's usage keeps (AiDailyUsageCounter, #12384).
 */
function toUsageSum(row: SummedTokensOfAModel): AiTokenUsageSum {
  return {
    modelName: typeof row.modelName === "string" ? row.modelName : null,
    totalTokens: AiTokenCount.toTokenCount(row.total),
    cachedInputTokens: AiTokenCount.toTokenCount(row.cacheRead),
    cacheCreationTokens: AiTokenCount.toTokenCount(row.cacheWrite),
  };
}

// What a lane's usage aggregate selects (LlmLogService.getTotalTokensUsedSince).
export interface TokensUsedQuery {
  projectId: ObjectID;
  since: Date;
  features: Array<string>;
  /*
   * Subject ids select a lane, not one particular subject: passing an
   * incident id counts every incident-associated log for the project, and
   * passing an alert id counts every alert-associated log. With neither id,
   * only genuinely subjectless work is counted. The caller already has the
   * concrete id, so using it as the discriminator keeps this API aligned
   * with AIService's request shape without introducing a second subject enum.
   */
  incidentId?: ObjectID | undefined;
  alertId?: ObjectID | undefined;
  /*
   * Feature-only fallbacks for rows written before subject identity was
   * propagated. Shared features are recovered through aiRunId below.
   */
  legacyIncidentFeatures?: Array<string> | undefined;
  legacyAlertFeatures?: Array<string> | undefined;
}

/*
 * How long OneUptime Cloud keeps AI Logs (#10828): 30 days, long enough for
 * an incident's or alert's AI Logs to outlive postmortems and audits while
 * keeping Postgres bounded (the same 30-day window workflow runs, sessions
 * and investigation recordings use). Self-hosted installations keep AI Logs
 * indefinitely.
 */
export const LLM_LOG_CLOUD_RETENTION_IN_DAYS: number = 30;

export class Service extends DatabaseService<Model> {
  // countBy rewrites the query as onBeforeFind does: list and count run at once.
  public override supportsParallelListCount: boolean = true;

  public constructor() {
    super(Model);
    if (IsBillingEnabled) {
      this.hardDeleteItemsOlderThanInDays(
        "createdAt",
        LLM_LOG_CLOUD_RETENTION_IN_DAYS,
      );
    }
  }

  // A self-hosted server keeps them as long as its admin sets for run logs (#12202).
  public override get serverLogRetention(): ServerLogRetentionOfTable {
    return {
      kind: LogRetentionKind.RunLogs,
      columnName: "createdAt",
    };
  }

  /*
   * A log of a call OneUptime made to an AI provider about a private incident, alert or episode is read only by
   * those who see that record (PrivateRecordReadFilter, #8913): its prompt and answer are about the record, and its relation reads the record itself.
   * One about no private record is read as before.
   */
  @CaptureSpan()
  protected override async onBeforeFind(
    findBy: FindBy<Model>,
  ): Promise<OnFind<Model>> {
    findBy.query = PrivateRecordReadFilter.apply(
      findBy.query,
      findBy.props,
      Model,
    );

    return { findBy, carryForward: null };
  }

  @CaptureSpan()
  public override async countBy(
    countBy: CountBy<Model>,
  ): Promise<PositiveNumber> {
    countBy.query = PrivateRecordReadFilter.apply(
      countBy.query,
      countBy.props,
      Model,
    );

    return await super.countBy(countBy);
  }

  // The read hook narrows by the records it names. See onBeforeFind.
  public override getColumnsReadHooksNarrowBy(): Array<string> {
    return PrivateRecordReadFilter.getNamedRecordColumnNames(Model);
  }

  /*
   * The tokens this project has used for the given features since the given
   * time, as OneUptime counts them (AiTokenCount: a token read from the
   * provider's prompt cache counts at what the model charges for it, a tenth
   * on most current models) — one SQL aggregate, read by the daily
   * autonomous-budget check (G4) when Valkey cannot count the day
   * (AiDailyUsageCounter).
   */
  @CaptureSpan()
  public async getTotalTokensUsedSince(data: TokensUsedQuery): Promise<number> {
    return countUsageSums(await this.getTokensUsedByModelSince(data));
  }

  /*
   * The same aggregate, each model's sums apart, before they are counted:
   * what the running count of a lane's day is built from and checked
   * against (AiDailyUsageCounter.readLaneDay).
   */
  @CaptureSpan()
  public async getTokensUsedByModelSince(
    data: TokensUsedQuery,
  ): Promise<Array<AiTokenUsageSum>> {
    if (data.incidentId && data.alertId) {
      throw new BadDataException(
        "An LLM usage query cannot select both the incident and alert lanes.",
      );
    }

    if (data.features.length === 0) {
      return [];
    }

    const legacyIncidentFeatures: Array<string> =
      data.legacyIncidentFeatures || [];
    const legacyAlertFeatures: Array<string> = data.legacyAlertFeatures || [];

    const incidentRunMembership: string = `EXISTS (SELECT 1 FROM "AIRun" AS "run" WHERE "run"."_id" = "log"."aiRunId" AND "run"."triggeredByIncidentId" IS NOT NULL AND "run"."triggeredByAlertId" IS NULL)`;
    const alertRunMembership: string = `EXISTS (SELECT 1 FROM "AIRun" AS "run" WHERE "run"."_id" = "log"."aiRunId" AND "run"."triggeredByIncidentId" IS NULL AND "run"."triggeredByAlertId" IS NOT NULL)`;

    /*
     * Placeholders and bindings are built together, per branch, because
     * PostgreSQL derives a prepared statement's parameter count from the
     * HIGHEST $n present in the text — not from what the driver sends. A
     * branch that binds an argument it never references is rejected outright
     * at Bind (bind message supplies 5 parameters, but prepared statement
     * requires 4), and a branch that skips a placeholder is rejected at Parse
     * (could not determine data type of parameter $4). Both are runtime-only
     * failures no compiler catches, so the parameter array is grown next to
     * the clause that reads it and never assembled apart from it.
     */
    const params: Array<unknown> = [
      data.projectId.toString(), // $1
      data.since, // $2
      data.features, // $3
    ];

    let subjectClause: string;

    if (data.incidentId) {
      params.push(legacyIncidentFeatures); // $4
      subjectClause = `AND (("log"."incidentId" IS NOT NULL AND "log"."alertId" IS NULL) OR ("log"."incidentId" IS NULL AND "log"."alertId" IS NULL AND (("log"."feature" = ANY($4)) OR ${incidentRunMembership})))`;
    } else if (data.alertId) {
      params.push(legacyAlertFeatures); // $4
      subjectClause = `AND (("log"."incidentId" IS NULL AND "log"."alertId" IS NOT NULL) OR ("log"."incidentId" IS NULL AND "log"."alertId" IS NULL AND (("log"."feature" = ANY($4)) OR ${alertRunMembership})))`;
    } else {
      params.push(legacyIncidentFeatures, legacyAlertFeatures); // $4, $5
      subjectClause = `AND "log"."incidentId" IS NULL AND "log"."alertId" IS NULL AND NOT ("log"."feature" = ANY($4)) AND NOT ("log"."feature" = ANY($5)) AND NOT (${incidentRunMembership}) AND NOT (${alertRunMembership})`;
    }

    const rows: Array<SummedTokensOfAModel> =
      await this.getRepository().manager.query(
        `SELECT ${MODEL_OF_THE_SUMS}, COALESCE(SUM("log"."totalTokens"), 0) AS "total", ${CACHE_TOKEN_SUMS} FROM "LlmLog" AS "log" WHERE "log"."projectId" = $1 AND "log"."createdAt" >= $2 AND "log"."feature" = ANY($3) ${subjectClause} AND "log"."deletedAt" IS NULL ${GROUP_BY_MODEL}`,
        params,
      );

    return (rows || []).map(toUsageSum);
  }

  /*
   * Everything this project's AI has used since the given time, whatever
   * it was doing: every token of every call (any feature, any provider,
   * Ask AI included), counted as OneUptime counts them (AiTokenCount: a
   * token read from or written to the provider's prompt cache counts at
   * what the call's model charges for it), and what was billed to the
   * project's AI credits. One SQL aggregate, read on the hot path of the
   * project's own daily limits (Project Settings → AI → AI Features) - only
   * when the project has set one.
   *
   * Spend is the cost of the calls that were billed (wasBilled): only a
   * call through the OneUptime-hosted provider, with billing on, is. A call
   * that was refused or failed wrote 0 tokens and no cost, so it counts for
   * nothing. Rows are never deleted by anyone but the retention sweep
   * (LlmLog has no delete permission), which keeps 30 days on Cloud - more
   * than the one day this ever reads.
   *
   * Read by the project's daily limits when Valkey cannot count the day
   * (AiDailyUsageCounter), and by the AI Features page.
   */
  @CaptureSpan()
  public async getProjectUsageSince(data: {
    projectId: ObjectID;
    since: Date;
  }): Promise<{ totalTokens: number; billedCostInUSDCents: number }> {
    const usage: AiDayUsage = await this.getProjectUsageByModelSince(data);

    return {
      // The day's tokens as OneUptime counts them, not their raw sum.
      totalTokens: countUsageSums(usage.byModel),
      billedCostInUSDCents: usage.billedCostInUSDCents,
    };
  }

  /*
   * The same aggregate, each model's sums apart, before they are counted,
   * and the billed cents: what the running count of the project's day is
   * built from and checked against (AiDailyUsageCounter.readProjectDay).
   */
  @CaptureSpan()
  public async getProjectUsageByModelSince(data: {
    projectId: ObjectID;
    since: Date;
  }): Promise<AiDayUsage> {
    const rows: Array<{
      modelName?: string | null | undefined;
      totalTokens: SummedTokens;
      cacheRead?: SummedTokens;
      cacheWrite?: SummedTokens;
      billedCostInUSDCents: string | number | null;
    }> = await this.getRepository().manager.query(
      `SELECT ${MODEL_OF_THE_SUMS}, COALESCE(SUM("log"."totalTokens"), 0) AS "totalTokens", ${CACHE_TOKEN_SUMS}, COALESCE(SUM(CASE WHEN "log"."wasBilled" = true THEN "log"."costInUSDCents" ELSE 0 END), 0) AS "billedCostInUSDCents" FROM "LlmLog" AS "log" WHERE "log"."projectId" = $1 AND "log"."createdAt" >= $2 AND "log"."deletedAt" IS NULL ${GROUP_BY_MODEL}`,
      [data.projectId.toString(), data.since],
    );

    return {
      byModel: (rows || []).map(
        (row: {
          modelName?: string | null | undefined;
          totalTokens: SummedTokens;
          cacheRead?: SummedTokens;
          cacheWrite?: SummedTokens;
        }): AiTokenUsageSum => {
          return toUsageSum({
            modelName: row.modelName,
            total: row.totalTokens,
            cacheRead: row.cacheRead,
            cacheWrite: row.cacheWrite,
          });
        },
      ),
      billedCostInUSDCents: (rows || []).reduce(
        (
          total: number,
          row: { billedCostInUSDCents: string | number | null },
        ): number => {
          const cents: number = Number(row.billedCostInUSDCents || 0);

          return total + (Number.isFinite(cents) ? cents : 0);
        },
        0,
      ),
    };
  }

  /*
   * What one run of the server-mediated code agent has used (B4 Tier 0),
   * for its limits (issue #6440: none unless the project set them): how many
   * model calls it made, the output tokens they produced, and all their
   * tokens as OneUptime counts them (AiTokenCount, each model's at its own
   * weights) - the count the project's limit of tokens per run is held to.
   * One SQL aggregate over the run's LlmLog rows - executeWithLogging writes
   * exactly one row per call (success, error, or a refusal), so the count is
   * the honest call count and an errored call counts as one. A run's time
   * limit is at most a day, inside the 30-day cloud LlmLog retention.
   */
  @CaptureSpan()
  public async getRunCompletionUsage(data: { aiRunId: ObjectID }): Promise<{
    completionCalls: number;
    outputTokens: number;
    totalTokens: number;
  }> {
    const rows: Array<
      SummedTokensOfAModel & {
        calls: string | number | null;
        outputTokens: string | number | null;
      }
    > = await this.getRepository().manager.query(
      `SELECT ${MODEL_OF_THE_SUMS}, COUNT(*) AS "calls", COALESCE(SUM("log"."completionTokens"), 0) AS "outputTokens", COALESCE(SUM("log"."totalTokens"), 0) AS "total", ${CACHE_TOKEN_SUMS} FROM "LlmLog" AS "log" WHERE "log"."aiRunId" = $1 AND "log"."deletedAt" IS NULL ${GROUP_BY_MODEL}`,
      [data.aiRunId.toString()],
    );

    const sum: (
      read: (row: {
        calls: SummedTokens;
        outputTokens: SummedTokens;
      }) => SummedTokens,
    ) => number = (
      read: (row: {
        calls: SummedTokens;
        outputTokens: SummedTokens;
      }) => SummedTokens,
    ): number => {
      return (rows || []).reduce(
        (
          total: number,
          row: { calls: SummedTokens; outputTokens: SummedTokens },
        ): number => {
          const value: number = Number(read(row) || 0);

          return total + (Number.isFinite(value) ? value : 0);
        },
        0,
      );
    };

    return {
      completionCalls: sum(
        (row: {
          calls: SummedTokens;
          outputTokens: SummedTokens;
        }): SummedTokens => {
          return row.calls;
        },
      ),
      outputTokens: sum(
        (row: {
          calls: SummedTokens;
          outputTokens: SummedTokens;
        }): SummedTokens => {
          return row.outputTokens;
        },
      ),
      totalTokens: countSummedTokens(rows || []),
    };
  }
}

export default new Service();
