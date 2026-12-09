import { SpanStatus } from "../../../../Models/AnalyticsModels/Span";
import AIAgentTaskPullRequest from "../../../../Models/DatabaseModels/AIAgentTaskPullRequest";
import AIInsight from "../../../../Models/DatabaseModels/AIInsight";
import AIRun from "../../../../Models/DatabaseModels/AIRun";
import Service from "../../../../Models/DatabaseModels/Service";
import {
  LlmBadAnswerInsightEvidence,
  LlmCostRegressionInsightEvidence,
  LlmToolLoopInsightEvidence,
} from "../../../../Types/AI/AIInsightEvidence";
import AIInsightType from "../../../../Types/AI/AIInsightType";
import {
  LlmQualityFailureCluster,
  LlmQualityFailureMode,
  LlmQualityFixTaskContext,
  getLlmQualityFixTaskContext,
} from "../../../../Types/AI/CodeFixTaskContext";
import {
  LlmQualityFixBaseline,
  LlmQualityFixKind,
} from "../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import AnalyticsTableName from "../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../../Types/AnalyticsDatabase/TableColumnType";
import OneUptimeDate from "../../../../Types/Date";
import { JSONObject } from "../../../../Types/JSON";
import ObjectID from "../../../../Types/ObjectID";
import { LlmCallKind } from "../../../../Types/Telemetry/LlmCallKind";
import { LlmConversationKeyUtil } from "../../../../Types/Telemetry/LlmConversationApi";
import { LlmToolCallArgumentsAttributeKeys } from "../../../../Types/Telemetry/LlmConventions";
import AIInsightService from "../../../Services/AIInsightService";
import AIRunService from "../../../Services/AIRunService";
import {
  DbJSONResponse,
  Results,
} from "../../../Services/AnalyticsDatabaseService";
import { IS_ANSWER_SQL } from "../../../Services/LlmConversationService";
import ServiceService from "../../../Services/ServiceService";
import SpanService from "../../../Services/SpanService";
import { getQuerySettings } from "../../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../../AnalyticsDatabase/Statement";
import LlmConversationPrivacy from "../../LlmObservability/LlmConversationPrivacy";
import CaptureSpan from "../../Telemetry/CaptureSpan";
import LlmCountedCallsSql, {
  LlmCallFigure,
  LlmCountedCallsScope,
} from "../../Telemetry/LlmCountedCallsSql";
import LlmToolLoopDetector, {
  ConversationToolLoopMatch,
  LLM_TOOL_LOOP_MAX_CALLS_PER_CONVERSATION,
  LLM_TOOL_LOOP_MAX_CONVERSATION_ROWS,
  LLM_TOOL_LOOP_MIN_REPEATED_CALLS,
  LlmToolCallObservation,
} from "../SRE/Insights/Detectors/LlmToolLoopDetector";
import FixProductionSideEffectGuard from "./FixProductionSideEffectGuard";
import {
  FIX_TELEMETRY_READ_SECONDS,
  SERVICE_VERSION_ATTRIBUTE,
} from "./FixProductionTelemetry";
import {
  FixProductionVerdict,
  HOUR_IN_MS,
  decideDeployWait,
  isMeasureDue,
  watchedMilliseconds,
} from "./FixProductionVerdict";
import FixProductionVerifier, {
  ShippedFix,
  VerifierRun,
} from "./FixProductionVerifier";
import {
  LLM_QUALITY_FIX_THRESHOLDS,
  LlmQualityMeasure,
  decideLlmQualityBaseline,
  decideLlmQualityVerdict,
  describeLlmQualityTarget,
} from "./LlmQualityFixVerdict";

/*
 * A merged AI app quality / tool-loop / cost fix pull request (FixLlmQuality,
 * #13210, or a CodeRequest opened from an LlmBadAnswerSpike / LlmToolLoop /
 * LlmCostRegression insight), watched in production: the LlmQuality check of
 * FixProductionVerifier.
 *
 * Captures the pre-merge OpenTelemetry gen_ai.* baseline once on the first
 * check after merge, waits for the deploy shipping the fix, compares
 * post-deploy readings (bad-answer rate, tool-loop rate / turns, or cost /
 * tokens per call) alongside the LLM p99 latency non-regression guardrail,
 * runs FixProductionSideEffectGuard for service-wide regressions, and
 * resolves/reopens the originating AIInsight(s).
 *
 * Strictly privacy-safe:
 *   - Fails closed if LlmConversationPrivacy restricts the service.
 *   - Never reads prompts, completions, llmUserMessagePreview, raw tool
 *     arguments, or user identity from ClickHouse.
 */

export interface LlmQualityWatchTarget {
  kind: LlmQualityFixKind;
  serviceId: ObjectID;
  serviceName?: string | undefined;
  model?: string | undefined;
  operationName?: string | undefined;
  agentName?: string | undefined;
  provider?: string | undefined;
  loopedToolName?: string | undefined;
  loopedSignatureHash?: string | undefined;
  toolLoopMode?: "repeated_tool_call" | "turns_spike" | "both" | undefined;
  regressionDriver?:
    | "cost_per_call"
    | "tokens_per_call"
    | "cost_per_conversation"
    | "tokens_per_conversation"
    | undefined;
  insightId?: ObjectID | undefined;
  insightIds?: Array<string> | undefined;
}

const TABLE_NAME: string = AnalyticsTableName.Span;

/*
 * The settings of every read here, made when a read is built: the time
 * limit is FixProductionTelemetry's, a module of this one's import cycle, so
 * it is read on first use rather than as this module loads (#11566).
 */
function getReadSettings(): string {
  return getQuerySettings({
    maxExecutionTimeInSeconds: FIX_TELEMETRY_READ_SECONDS,
    timeoutOverflowMode: "throw",
    boundScanMemory: true,
  });
}

const IS_BAD_ANSWER_SQL: string = `(statusCode = ${SpanStatus.Error} OR notEmpty(llmIssues))`;
const MODEL_EXPR_SQL: string =
  "if(ifNull(llmRequestModel, '') != '', llmRequestModel, ifNull(llmResponseModel, ''))";
const CONVERSATION_KEY_SQL: string = `if(llmConversationId != '', concat('${LlmConversationKeyUtil.CONVERSATION_PREFIX}', llmConversationId), concat('${LlmConversationKeyUtil.REQUEST_PREFIX}', lower(traceId)))`;
const TOOL_NAME_EXPR_SQL: string =
  "if(ifNull(llmToolName, '') != '', llmToolName, ifNull(name, ''))";
const RAW_TOOL_ARGS_EXPR_SQL: string =
  LlmToolCallArgumentsAttributeKeys.reduceRight(
    (fallback: string, key: string): string => {
      return `if(attributes['${key}'] != '', attributes['${key}'], ${fallback})`;
    },
    "''",
  );
const MAX_MARKED_INSIGHTS: number = 16;

function readNonNegativeInt(value: unknown): number {
  const num: number = typeof value === "number" ? value : Number(value ?? 0);

  if (!Number.isFinite(num) || num <= 0) {
    return 0;
  }

  return Math.floor(num);
}

function readNonNegativeFloat(value: unknown): number {
  const num: number = typeof value === "number" ? value : Number(value ?? 0);

  if (!Number.isFinite(num) || num <= 0) {
    return 0;
  }

  return num;
}

function roundTo(value: number, decimals: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }

  const factor: number = Math.pow(10, decimals);

  return Math.round(value * factor) / factor;
}

function failureModeToFixKind(mode: LlmQualityFailureMode): LlmQualityFixKind {
  switch (mode) {
    case LlmQualityFailureMode.ToolLoop:
      return LlmQualityFixKind.ToolLoop;
    case LlmQualityFailureMode.CostRegression:
      return LlmQualityFixKind.CostRegression;
    case LlmQualityFailureMode.BadAnswerSpike:
    default:
      return LlmQualityFixKind.BadAnswerRate;
  }
}

function appendVersionFilter(
  statement: Statement,
  version: string | undefined,
): void {
  if (version) {
    statement.append(
      SQL` AND attributes[${{
        type: TableColumnType.Text,
        value: SERVICE_VERSION_ATTRIBUTE,
      }}] = ${{
        type: TableColumnType.Text,
        value: version,
      }}`,
    );
  }
}

export default class LlmQualityFixWatch {
  @CaptureSpan()
  public static async verify(
    fix: AIAgentTaskPullRequest,
    run: VerifierRun,
  ): Promise<void> {
    const mergedAt: Date = FixProductionVerifier.mergedAtOf(fix, run);
    let baseline: LlmQualityFixBaseline | undefined =
      fix.productionBaseline?.llmQuality;

    if (!baseline) {
      const target: LlmQualityWatchTarget | FixProductionVerdict =
        await LlmQualityFixWatch.readTarget(fix);

      if ("status" in target) {
        await FixProductionVerifier.settle(fix, run, target);
        return;
      }

      // Fail-closed privacy check before reading any OpenTelemetry gen_ai.* span.
      const isRestricted: boolean =
        await LlmQualityFixWatch.isServiceRestricted(
          fix.projectId!,
          target.serviceId,
        );

      if (isRestricted) {
        await FixProductionVerifier.settle(fix, run, {
          status: FixProductionStatus.Unverifiable,
          summary:
            "This service's AI conversations are restricted, so automated post-deploy LLM quality verification was skipped.",
        });
        return;
      }

      const from: Date = OneUptimeDate.addRemoveDurationInDays(
        mergedAt,
        -LLM_QUALITY_FIX_THRESHOLDS.baselineDays,
      );
      const measure: LlmQualityMeasure | null =
        await FixProductionVerifier.readOrSettle({
          fix,
          run,
          isOver: Boolean(decideDeployWait({ mergedAt, now: run.now })),
          summary:
            "The pre-merge OpenTelemetry gen_ai.* baseline could not be read in the 14 days after the AI quality fix merged, so improvement cannot be verified.",
          read: (): Promise<LlmQualityMeasure> => {
            return LlmQualityFixWatch.measureWindow({
              projectId: fix.projectId!,
              target,
              from,
              to: mergedAt,
            });
          },
        });

      if (!measure) {
        return;
      }

      baseline = {
        kind: target.kind,
        serviceId: target.serviceId.toString(),
        ...(target.serviceName ? { serviceName: target.serviceName } : {}),
        ...(target.model ? { model: target.model } : {}),
        ...(target.operationName
          ? { operationName: target.operationName }
          : {}),
        ...(target.agentName ? { agentName: target.agentName } : {}),
        ...(target.provider ? { provider: target.provider } : {}),
        ...(target.loopedToolName
          ? { loopedToolName: target.loopedToolName }
          : {}),
        ...(target.loopedSignatureHash
          ? { loopedSignatureHash: target.loopedSignatureHash }
          : {}),
        ...(target.toolLoopMode ? { toolLoopMode: target.toolLoopMode } : {}),
        ...(target.regressionDriver
          ? { regressionDriver: target.regressionDriver }
          : {}),
        ...(target.insightId ? { insightId: target.insightId.toString() } : {}),
        ...(target.insightIds && target.insightIds.length > 0
          ? { insightIds: target.insightIds.slice(0, MAX_MARKED_INSIGHTS) }
          : {}),
        callCount: measure.callCount,
        ...(measure.conversationCount !== undefined
          ? { conversationCount: measure.conversationCount }
          : {}),
        ...(measure.badAnswerCount !== undefined
          ? { badAnswerCount: measure.badAnswerCount }
          : {}),
        ...(measure.badAnswerRatePercent !== undefined
          ? { badAnswerRatePercent: measure.badAnswerRatePercent }
          : {}),
        ...(measure.loopedConversationCount !== undefined
          ? { loopedConversationCount: measure.loopedConversationCount }
          : {}),
        ...(measure.toolLoopRatePercent !== undefined
          ? { toolLoopRatePercent: measure.toolLoopRatePercent }
          : {}),
        ...(measure.avgTurnsPerConversation !== undefined
          ? { avgTurnsPerConversation: measure.avgTurnsPerConversation }
          : {}),
        ...(measure.avgCostPerCallUsd !== undefined
          ? { avgCostPerCallUsd: measure.avgCostPerCallUsd }
          : {}),
        ...(measure.avgTokensPerCall !== undefined
          ? { avgTokensPerCall: measure.avgTokensPerCall }
          : {}),
        ...(measure.avgCostPerConversationUsd !== undefined
          ? { avgCostPerConversationUsd: measure.avgCostPerConversationUsd }
          : {}),
        ...(measure.avgTokensPerConversation !== undefined
          ? { avgTokensPerConversation: measure.avgTokensPerConversation }
          : {}),
        ...(measure.p99LatencyMs !== undefined
          ? { p99LatencyMs: measure.p99LatencyMs }
          : {}),
        ...(measure.latencySpanCount !== undefined
          ? { latencySpanCount: measure.latencySpanCount }
          : {}),
        from: from.toISOString(),
        to: mergedAt.toISOString(),
      };

      await FixProductionVerifier.saveBaseline(fix, { llmQuality: baseline });

      const thin: FixProductionVerdict | null = decideLlmQualityBaseline({
        kind: baseline.kind,
        baseline: measure,
        targetLabel: describeLlmQualityTarget(baseline),
        toolLoopMode: baseline.toolLoopMode,
        regressionDriver: baseline.regressionDriver,
      });

      if (thin) {
        await FixProductionVerifier.settle(fix, run, thin);
        return;
      }
    }

    if (!ObjectID.isValidUUID(baseline.serviceId)) {
      await FixProductionVerifier.settle(fix, run, {
        status: FixProductionStatus.Unverifiable,
        summary:
          "This AI quality fix baseline has no valid service ID, so post-deploy LLM spans cannot be measured.",
      });
      return;
    }

    const serviceId: ObjectID = new ObjectID(baseline.serviceId);

    // Re-check privacy before any post-deploy read (fail-closed if connection changed).
    if (
      await LlmQualityFixWatch.isServiceRestricted(fix.projectId!, serviceId)
    ) {
      await FixProductionVerifier.settle(fix, run, {
        status: FixProductionStatus.Unverifiable,
        summary:
          "This service's AI conversations are restricted, so automated post-deploy LLM quality verification was skipped.",
      });
      return;
    }

    const shipped: ShippedFix | null = await FixProductionVerifier.awaitDeploy({
      fix,
      run,
      serviceId,
      mergedAt,
    });

    if (!shipped) {
      return;
    }

    const watchedMs: number = watchedMilliseconds({
      deployedAt: shipped.deployedAt,
      now: run.now,
      rolloutGraceMinutes: LLM_QUALITY_FIX_THRESHOLDS.rolloutGraceMinutes,
    });
    const hasRunADay: boolean =
      watchedMs >= LLM_QUALITY_FIX_THRESHOLDS.minWatchHours * HOUR_IN_MS;

    if (
      hasRunADay &&
      !shipped.isNew &&
      !isMeasureDue({
        watchedMs,
        minWatchHours: LLM_QUALITY_FIX_THRESHOLDS.minWatchHours,
        maxWatchDays: LLM_QUALITY_FIX_THRESHOLDS.maxWatchDays,
      })
    ) {
      return;
    }

    let sinceDeploy: LlmQualityMeasure | null = null;

    if (hasRunADay) {
      const measured: LlmQualityFixBaseline = baseline;
      const target: LlmQualityWatchTarget =
        LlmQualityFixWatch.targetFromBaseline(measured);

      sinceDeploy = await FixProductionVerifier.readOrSettle({
        fix,
        run,
        isOver:
          watchedMs >=
          LLM_QUALITY_FIX_THRESHOLDS.maxWatchDays * 24 * HOUR_IN_MS,
        summary:
          "Post-deploy OpenTelemetry gen_ai.* metrics could not be read before the watch ended, so AI quality improvement cannot be verified.",
        read: async (): Promise<LlmQualityMeasure> => {
          const version: string | undefined =
            await FixProductionVerifier.versionToRead({
              projectId: fix.projectId!,
              serviceId,
              shipped,
              now: run.now,
            });

          return LlmQualityFixWatch.measureWindow({
            projectId: fix.projectId!,
            target,
            from: FixProductionVerifier.sinceDeployWindowStart({
              shipped,
              version,
            }),
            to: run.now,
            version,
          });
        },
      });

      if (!sinceDeploy) {
        return;
      }
    }

    const targetVerdict: FixProductionVerdict = decideLlmQualityVerdict({
      kind: baseline.kind,
      deployedAt: shipped.deployedAt,
      now: run.now,
      baseline: {
        callCount: baseline.callCount,
        conversationCount: baseline.conversationCount,
        badAnswerCount: baseline.badAnswerCount,
        badAnswerRatePercent: baseline.badAnswerRatePercent,
        loopedConversationCount: baseline.loopedConversationCount,
        toolLoopRatePercent: baseline.toolLoopRatePercent,
        avgTurnsPerConversation: baseline.avgTurnsPerConversation,
        avgCostPerCallUsd: baseline.avgCostPerCallUsd,
        avgTokensPerCall: baseline.avgTokensPerCall,
        avgCostPerConversationUsd: baseline.avgCostPerConversationUsd,
        avgTokensPerConversation: baseline.avgTokensPerConversation,
        p99LatencyMs: baseline.p99LatencyMs,
        latencySpanCount: baseline.latencySpanCount,
      },
      sinceDeploy,
      deployLabel: FixProductionVerifier.deployLabelOf(shipped),
      targetLabel: describeLlmQualityTarget(baseline),
      toolLoopMode: baseline.toolLoopMode,
      regressionDriver: baseline.regressionDriver,
    });

    const verdict: FixProductionVerdict =
      await FixProductionSideEffectGuard.guardVerdict({
        verdict: targetVerdict,
        projectId: fix.projectId!,
        serviceId,
        shipped,
        now: run.now,
      });

    await FixProductionVerifier.settle(
      fix,
      run,
      verdict,
      shipped.isNew ? shipped : undefined,
    );

    if (
      verdict.status === FixProductionStatus.Verified ||
      verdict.status === FixProductionStatus.Regressed
    ) {
      await LlmQualityFixWatch.markInsights({
        fix,
        baseline,
        status: verdict.status,
      });
    }
  }

  private static async isServiceRestricted(
    projectId: ObjectID,
    serviceId: ObjectID,
  ): Promise<boolean> {
    const restrictedIds: Array<string> =
      await LlmConversationPrivacy.getRestrictedServiceIds(projectId);
    const normalized: string = serviceId.toString().trim().toLowerCase();

    return restrictedIds.some((id: string): boolean => {
      return id.trim().toLowerCase() === normalized;
    });
  }

  private static async markInsights(data: {
    fix: AIAgentTaskPullRequest;
    baseline: LlmQualityFixBaseline;
    status: FixProductionStatus.Verified | FixProductionStatus.Regressed;
  }): Promise<void> {
    const ids: Array<string> = [];
    const seen: Set<string> = new Set<string>();

    for (const candidate of [
      data.baseline.insightId,
      ...(data.baseline.insightIds || []),
    ]) {
      if (!candidate || !ObjectID.isValidUUID(candidate)) {
        continue;
      }

      const key: string = candidate.trim().toLowerCase();

      if (!seen.has(key) && ids.length < MAX_MARKED_INSIGHTS) {
        seen.add(key);
        ids.push(candidate.trim());
      }
    }

    for (const id of ids) {
      await FixProductionVerifier.markInsight({
        fix: data.fix,
        insightId: new ObjectID(id),
        status: data.status,
      });
    }
  }

  public static targetFromBaseline(
    baseline: LlmQualityFixBaseline,
  ): LlmQualityWatchTarget {
    return {
      kind: baseline.kind,
      serviceId: new ObjectID(baseline.serviceId),
      ...(baseline.serviceName ? { serviceName: baseline.serviceName } : {}),
      ...(baseline.model ? { model: baseline.model } : {}),
      ...(baseline.operationName
        ? { operationName: baseline.operationName }
        : {}),
      ...(baseline.agentName ? { agentName: baseline.agentName } : {}),
      ...(baseline.provider ? { provider: baseline.provider } : {}),
      ...(baseline.loopedToolName
        ? { loopedToolName: baseline.loopedToolName }
        : {}),
      ...(baseline.loopedSignatureHash
        ? { loopedSignatureHash: baseline.loopedSignatureHash }
        : {}),
      ...(baseline.toolLoopMode ? { toolLoopMode: baseline.toolLoopMode } : {}),
      ...(baseline.regressionDriver
        ? { regressionDriver: baseline.regressionDriver }
        : {}),
      ...(baseline.insightId && ObjectID.isValidUUID(baseline.insightId)
        ? { insightId: new ObjectID(baseline.insightId) }
        : {}),
      ...(baseline.insightIds ? { insightIds: baseline.insightIds } : {}),
    };
  }

  /*
   * Resolves the LLM watch target either from AIRun.taskContext.llmQualityFix
   * (FixLlmQuality recipe) or from the originating AIInsight (CodeRequest
   * opened from LlmBadAnswerSpike / LlmToolLoop / LlmCostRegression).
   */
  public static async readTarget(
    fix: AIAgentTaskPullRequest,
  ): Promise<LlmQualityWatchTarget | FixProductionVerdict> {
    const aiRun: AIRun | null = await FixProductionVerifier.readRun(fix);

    if (!aiRun) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The AI run that opened this LLM quality pull request could not be found, so post-deploy improvement cannot be verified.",
      };
    }

    // Path 1: dedicated FixLlmQuality recipe carrying taskContext.llmQualityFix.
    const ctx: LlmQualityFixTaskContext | null = getLlmQualityFixTaskContext(
      aiRun.taskContext?.llmQualityFix,
    );

    if (ctx) {
      const primary: LlmQualityFailureCluster = ctx.clusters[0]!;
      const resolvedServiceId: string | undefined =
        ctx.serviceId && ObjectID.isValidUUID(ctx.serviceId)
          ? ctx.serviceId
          : await LlmQualityFixWatch.resolveServiceIdByName(
              fix.projectId!,
              ctx.serviceName,
            );

      if (!resolvedServiceId) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "This LLM quality fix has no telemetry service ID in its context, so post-deploy OpenTelemetry gen_ai.* spans cannot be measured.",
        };
      }

      const insightIdStr: string | undefined =
        ctx.primaryInsightId || primary.insightId || ctx.insightIds?.[0];

      return {
        kind: failureModeToFixKind(ctx.primaryFailureMode),
        serviceId: new ObjectID(resolvedServiceId),
        ...(ctx.serviceName ? { serviceName: ctx.serviceName } : {}),
        ...(primary.model || ctx.model
          ? { model: primary.model || ctx.model }
          : {}),
        ...(primary.operationName || ctx.operationName
          ? { operationName: primary.operationName || ctx.operationName }
          : {}),
        ...(primary.agentName || ctx.agentName
          ? { agentName: primary.agentName || ctx.agentName }
          : {}),
        ...(primary.provider || ctx.provider
          ? { provider: primary.provider || ctx.provider }
          : {}),
        ...(primary.loopedToolName
          ? { loopedToolName: primary.loopedToolName }
          : {}),
        ...(primary.loopedSignatureHash
          ? { loopedSignatureHash: primary.loopedSignatureHash }
          : {}),
        ...(primary.toolLoopMode ? { toolLoopMode: primary.toolLoopMode } : {}),
        ...(primary.regressionDriver
          ? { regressionDriver: primary.regressionDriver }
          : {}),
        ...(insightIdStr && ObjectID.isValidUUID(insightIdStr)
          ? { insightId: new ObjectID(insightIdStr) }
          : {}),
        ...(ctx.insightIds && ctx.insightIds.length > 0
          ? { insightIds: ctx.insightIds }
          : {}),
      };
    }

    // Path 2: CodeRequest opened directly from an LLM AIInsight (#13209).
    let insightId: ObjectID | undefined = aiRun.triggeredByAiInsightId;
    const runId: string = aiRun.id?.toString() || String(aiRun._id || "");

    if (
      !insightId &&
      aiRun.codeTaskId &&
      aiRun.codeTaskId.toString() !== runId
    ) {
      const firstTurn: AIRun | null = await AIRunService.findOneBy({
        query: {
          _id: aiRun.codeTaskId.toString(),
          projectId: fix.projectId!,
        },
        select: {
          _id: true,
          triggeredByAiInsightId: true,
        },
        props: { isRoot: true },
      });

      insightId = firstTurn?.triggeredByAiInsightId;
    }

    if (!insightId) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "This AI quality fix has neither a stored failure summary nor a linked LLM insight, so post-deploy improvement cannot be verified.",
      };
    }

    const insight: AIInsight | null = await AIInsightService.findOneBy({
      query: {
        _id: insightId.toString(),
        projectId: fix.projectId!,
      },
      select: {
        _id: true,
        insightType: true,
        telemetryServiceId: true,
        serviceName: true,
        evidence: true,
      },
      props: { isRoot: true },
    });

    if (!insight || !insight.evidence) {
      return {
        status: FixProductionStatus.Unverifiable,
        summary:
          "The originating LLM insight for this pull request is no longer available, so post-deploy improvement cannot be verified.",
      };
    }

    if (
      insight.insightType === AIInsightType.LlmBadAnswerSpike &&
      insight.evidence.llmBadAnswer
    ) {
      const ev: LlmBadAnswerInsightEvidence = insight.evidence.llmBadAnswer;
      const serviceIdStr: string | undefined =
        ev.serviceId || insight.telemetryServiceId?.toString();

      if (!serviceIdStr || !ObjectID.isValidUUID(serviceIdStr)) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "The originating bad-answer insight has no service ID, so post-deploy LLM spans cannot be measured.",
        };
      }

      return {
        kind: LlmQualityFixKind.BadAnswerRate,
        serviceId: new ObjectID(serviceIdStr),
        serviceName: ev.serviceName || insight.serviceName,
        model: ev.model,
        operationName: ev.operationName,
        provider: ev.provider,
        insightId,
      };
    }

    if (
      insight.insightType === AIInsightType.LlmToolLoop &&
      insight.evidence.llmToolLoop
    ) {
      const ev: LlmToolLoopInsightEvidence = insight.evidence.llmToolLoop;
      const serviceIdStr: string | undefined =
        ev.serviceId || insight.telemetryServiceId?.toString();

      if (!serviceIdStr || !ObjectID.isValidUUID(serviceIdStr)) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "The originating tool-loop insight has no service ID, so post-deploy LLM spans cannot be measured.",
        };
      }

      return {
        kind: LlmQualityFixKind.ToolLoop,
        serviceId: new ObjectID(serviceIdStr),
        serviceName: ev.serviceName || insight.serviceName,
        model: ev.model,
        agentName: ev.agentName,
        provider: ev.provider,
        loopedToolName: ev.loopedToolName || ev.topLoopedTools?.[0]?.toolName,
        loopedSignatureHash:
          ev.loopedSignatureHash || ev.topLoopedTools?.[0]?.signatureHash,
        toolLoopMode: ev.detectionMode,
        insightId,
      };
    }

    if (
      insight.insightType === AIInsightType.LlmCostRegression &&
      insight.evidence.llmCostRegression
    ) {
      const ev: LlmCostRegressionInsightEvidence =
        insight.evidence.llmCostRegression;
      const serviceIdStr: string | undefined =
        ev.serviceId || insight.telemetryServiceId?.toString();

      if (!serviceIdStr || !ObjectID.isValidUUID(serviceIdStr)) {
        return {
          status: FixProductionStatus.Unverifiable,
          summary:
            "The originating LLM cost insight has no service ID, so post-deploy LLM spans cannot be measured.",
        };
      }

      return {
        kind: LlmQualityFixKind.CostRegression,
        serviceId: new ObjectID(serviceIdStr),
        serviceName: ev.serviceName || insight.serviceName,
        model: ev.model,
        operationName: ev.operationName,
        provider: ev.provider,
        regressionDriver: ev.regressionDriver,
        insightId,
      };
    }

    return {
      status: FixProductionStatus.Unverifiable,
      summary:
        "The linked AI insight does not carry LLM quality, tool-loop, or cost regression evidence.",
    };
  }

  private static async resolveServiceIdByName(
    projectId: ObjectID,
    serviceName: string | undefined,
  ): Promise<string | undefined> {
    if (!serviceName || !serviceName.trim()) {
      return undefined;
    }

    const service: Service | null = await ServiceService.findOneBy({
      query: {
        projectId,
        name: serviceName.trim(),
      },
      select: {
        _id: true,
      },
      props: { isRoot: true },
    });

    return service?.id?.toString();
  }

  // ClickHouse query for BadAnswerRate + LLM p99 latency.
  public static buildBadAnswerWindowStatement(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    from: Date;
    to: Date;
    model?: string | undefined;
    operationName?: string | undefined;
    version?: string | undefined;
  }): Statement {
    const statement: Statement = new Statement();

    statement.append(
      `SELECT count() AS callCount, ` +
        `countIf(${IS_BAD_ANSWER_SQL}) AS badAnswerCount, ` +
        `quantileTDigest(0.99)(durationUnixNano) / 1000000 AS p99LatencyMs, ` +
        `countIf(durationUnixNano > 0) AS latencySpanCount ` +
        `FROM ${TABLE_NAME}`,
    );

    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND primaryEntityId = ${{
        type: TableColumnType.ObjectID,
        value: data.serviceId,
      }} AND isLlmSpan = 1 AND startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.from,
      }} AND startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.to,
      }} AND retentionDate >= now() AND ${IS_ANSWER_SQL}`,
    );

    if (data.model) {
      statement.append(
        SQL` AND ${MODEL_EXPR_SQL} = ${{
          type: TableColumnType.Text,
          value: data.model,
        }}`,
      );
    }

    if (data.operationName) {
      statement.append(
        SQL` AND ifNull(llmOperation, '') = ${{
          type: TableColumnType.Text,
          value: data.operationName,
        }}`,
      );
    }

    appendVersionFilter(statement, data.version);
    statement.append(getReadSettings());

    return statement;
  }

  // ClickHouse query for ToolLoop conversation count, avg turns, and LLM p99 latency.
  public static buildToolLoopTurnsStatement(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    from: Date;
    to: Date;
    agentName?: string | undefined;
    model?: string | undefined;
    version?: string | undefined;
  }): Statement {
    const statement: Statement = new Statement();

    statement.append(
      `SELECT count() AS conversationCount, ` +
        `sum(turnCount) AS callCount, ` +
        `avg(turnCount) AS avgTurnsPerConversation, ` +
        `quantileTDigest(0.99)(convP99Ms) AS p99LatencyMs, ` +
        `sum(latencySpans) AS latencySpanCount ` +
        `FROM (SELECT ${CONVERSATION_KEY_SQL} AS conversationKey, ` +
        `count() AS turnCount, ` +
        `quantileTDigest(0.99)(durationUnixNano) / 1000000 AS convP99Ms, ` +
        `countIf(durationUnixNano > 0) AS latencySpans ` +
        `FROM ${TABLE_NAME}`,
    );

    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND primaryEntityId = ${{
        type: TableColumnType.ObjectID,
        value: data.serviceId,
      }} AND isLlmSpan = 1 AND startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.from,
      }} AND startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.to,
      }} AND retentionDate >= now() AND ${IS_ANSWER_SQL}`,
    );

    if (data.agentName) {
      statement.append(
        SQL` AND ifNull(llmAgentName, '') = ${{
          type: TableColumnType.Text,
          value: data.agentName,
        }}`,
      );
    }

    if (data.model) {
      statement.append(
        SQL` AND ${MODEL_EXPR_SQL} = ${{
          type: TableColumnType.Text,
          value: data.model,
        }}`,
      );
    }

    appendVersionFilter(statement, data.version);
    statement.append(` GROUP BY conversationKey)`);
    statement.append(getReadSettings());

    return statement;
  }

  /*
   * ClickHouse query for ToolLoop repeated tool calls: hashes tool arguments
   * with cityHash64 inside ClickHouse so raw tool arguments never leave storage.
   */
  public static buildToolLoopConversationsStatement(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    from: Date;
    to: Date;
    agentName?: string | undefined;
    version?: string | undefined;
  }): Statement {
    const statement: Statement = new Statement();
    const maxCalls: number = LLM_TOOL_LOOP_MAX_CALLS_PER_CONVERSATION;

    statement.append(
      `SELECT conversationKey, ` +
        `groupArray(${maxCalls})(toolName) AS toolNames, ` +
        `groupArray(${maxCalls})(signatureHash) AS signatureHashes, ` +
        `groupArray(${maxCalls})(hasArgs) AS hasArgsList, ` +
        `groupArray(${maxCalls})(startTimeUnixNano) AS startNanos ` +
        `FROM (SELECT ${CONVERSATION_KEY_SQL} AS conversationKey, ` +
        `startTimeUnixNano, ` +
        `${TOOL_NAME_EXPR_SQL} AS toolName, ` +
        `if(${RAW_TOOL_ARGS_EXPR_SQL} != '', 1, 0) AS hasArgs, ` +
        `lower(hex(cityHash64(${TOOL_NAME_EXPR_SQL}, ${RAW_TOOL_ARGS_EXPR_SQL}))) AS signatureHash ` +
        `FROM ${TABLE_NAME}`,
    );

    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND primaryEntityId = ${{
        type: TableColumnType.ObjectID,
        value: data.serviceId,
      }} AND isLlmSpan = 1 AND (llmCallKind = '${LlmCallKind.Tool}' OR ifNull(llmToolName, '') != '') AND startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.from,
      }} AND startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.to,
      }} AND retentionDate >= now()`,
    );

    if (data.agentName) {
      statement.append(
        SQL` AND ifNull(llmAgentName, '') = ${{
          type: TableColumnType.Text,
          value: data.agentName,
        }}`,
      );
    }

    appendVersionFilter(statement, data.version);

    statement.append(
      `) WHERE toolName != '' GROUP BY conversationKey` +
        ` HAVING count() >= ${LLM_TOOL_LOOP_MIN_REPEATED_CALLS}` +
        ` ORDER BY count() DESC, conversationKey ASC` +
        ` LIMIT ${LLM_TOOL_LOOP_MAX_CONVERSATION_ROWS}`,
    );
    statement.append(getReadSettings());

    return statement;
  }

  /*
   * ClickHouse query for CostRegression using LlmCountedCallsSql so wrapper /
   * agent spans are never double-counted, while capturing answer-quality rate
   * and LLM p99 latency on the same pass.
   */
  public static buildCostRegressionWindowStatement(data: {
    projectId: ObjectID;
    serviceId: ObjectID;
    from: Date;
    to: Date;
    model?: string | undefined;
    operationName?: string | undefined;
    version?: string | undefined;
  }): Statement {
    const scope: LlmCountedCallsScope = {
      projectId: data.projectId,
      startTime: data.from,
      endTime: data.to,
      serviceIds: [data.serviceId],
    };
    const statement: Statement = new Statement();

    statement.append(
      `SELECT countIf(isCountedCall) AS callCount, ` +
        `uniqIf(conversationKey, isCountedCall) AS conversationCount, ` +
        `sum(countedCost) AS totalCostUsd, ` +
        `sum(countedTotalTokens) AS totalTokens, ` +
        `countIf(isAnswerSpan) AS answerCallCount, ` +
        `countIf(isAnswerSpan AND isBadAnswer) AS badAnswerCount, ` +
        `quantileTDigestIf(0.99)(durationUnixNano, isCountedCall AND durationUnixNano > 0) / 1000000 AS p99LatencyMs, ` +
        `countIf(isCountedCall AND durationUnixNano > 0) AS latencySpanCount ` +
        `FROM (SELECT ${CONVERSATION_KEY_SQL} AS conversationKey, ` +
        `durationUnixNano, ` +
        `if(${IS_ANSWER_SQL}, 1, 0) AS isAnswerSpan, ` +
        `if(${IS_BAD_ANSWER_SQL}, 1, 0) AS isBadAnswer, ` +
        `if(tokensCovered, 0, if(llmTotalTokens > 0, llmTotalTokens, llmInputTokens + llmOutputTokens)) AS countedTotalTokens, ` +
        `if(costCovered, 0, llmCost) AS countedCost, ` +
        `if(llmCallKind = '${LlmCallKind.Agent}' AND (tokensCovered = 1 OR costCovered = 1), 0, if(tokensCovered = 1 AND costCovered = 1, 0, 1)) AS isCountedCall ` +
        `FROM (SELECT traceId, spanId, parentSpanId, llmConversationId, llmCallKind, llmInputTokens, llmOutputTokens, llmTotalTokens, llmCost, durationUnixNano, statusCode, llmIssues, llmOperation, ` +
        `if(llmInputTokens > 0 OR llmOutputTokens > 0 OR llmTotalTokens > 0, `,
    );
    statement.append(
      LlmCountedCallsSql.buildCoveredCondition(scope, LlmCallFigure.Tokens),
    );
    statement.append(`, 0) AS tokensCovered, if(llmCost > 0, `);
    statement.append(
      LlmCountedCallsSql.buildCoveredCondition(scope, LlmCallFigure.Cost),
    );
    statement.append(`, 0) AS costCovered FROM ${TABLE_NAME}`);

    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND primaryEntityId = ${{
        type: TableColumnType.ObjectID,
        value: data.serviceId,
      }} AND isLlmSpan = 1 AND (llmCost > 0 OR llmTotalTokens > 0 OR llmInputTokens > 0 OR llmOutputTokens > 0) AND startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.from,
      }} AND startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.to,
      }} AND retentionDate >= now()`,
    );

    if (data.model) {
      statement.append(
        SQL` AND ${MODEL_EXPR_SQL} = ${{
          type: TableColumnType.Text,
          value: data.model,
        }}`,
      );
    }

    if (data.operationName) {
      statement.append(
        SQL` AND ifNull(llmOperation, '') = ${{
          type: TableColumnType.Text,
          value: data.operationName,
        }}`,
      );
    }

    appendVersionFilter(statement, data.version);
    statement.append("))");
    statement.append(getReadSettings());

    return statement;
  }

  @CaptureSpan()
  public static async measureWindow(data: {
    projectId: ObjectID;
    target: LlmQualityWatchTarget;
    from: Date;
    to: Date;
    version?: string | undefined;
  }): Promise<LlmQualityMeasure> {
    if (data.to.getTime() <= data.from.getTime()) {
      return { callCount: 0 };
    }

    if (data.target.kind === LlmQualityFixKind.BadAnswerRate) {
      const stmt: Statement = LlmQualityFixWatch.buildBadAnswerWindowStatement({
        projectId: data.projectId,
        serviceId: data.target.serviceId,
        from: data.from,
        to: data.to,
        model: data.target.model,
        operationName: data.target.operationName,
        version: data.version,
      });
      const result: Results = await SpanService.executeQuery(stmt);
      const json: DbJSONResponse = await result.json<{
        data?: Array<JSONObject>;
      }>();
      const row: JSONObject = (json.data?.[0] || {}) as JSONObject;
      const callCount: number = readNonNegativeInt(row["callCount"]);
      const badAnswerCount: number = Math.min(
        callCount,
        readNonNegativeInt(row["badAnswerCount"]),
      );
      const badAnswerRatePercent: number =
        callCount > 0 ? roundTo((badAnswerCount / callCount) * 100, 2) : 0;
      const latencySpanCount: number = readNonNegativeInt(
        row["latencySpanCount"],
      );
      const p99LatencyMs: number = roundTo(
        readNonNegativeFloat(row["p99LatencyMs"]),
        2,
      );

      return {
        callCount,
        badAnswerCount,
        badAnswerRatePercent,
        ...(latencySpanCount > 0 && p99LatencyMs > 0
          ? { p99LatencyMs, latencySpanCount }
          : {}),
      };
    }

    if (data.target.kind === LlmQualityFixKind.ToolLoop) {
      const turnsStmt: Statement =
        LlmQualityFixWatch.buildToolLoopTurnsStatement({
          projectId: data.projectId,
          serviceId: data.target.serviceId,
          from: data.from,
          to: data.to,
          agentName: data.target.agentName,
          model: data.target.model,
          version: data.version,
        });
      const convsStmt: Statement =
        LlmQualityFixWatch.buildToolLoopConversationsStatement({
          projectId: data.projectId,
          serviceId: data.target.serviceId,
          from: data.from,
          to: data.to,
          agentName: data.target.agentName,
          version: data.version,
        });

      const [turnsRes, convsRes]: [Results, Results] = await Promise.all([
        SpanService.executeQuery(turnsStmt),
        SpanService.executeQuery(convsStmt),
      ]);
      const turnsJson: DbJSONResponse = await turnsRes.json<{
        data?: Array<JSONObject>;
      }>();
      const convsJson: DbJSONResponse = await convsRes.json<{
        data?: Array<JSONObject>;
      }>();

      const turnsRow: JSONObject = (turnsJson.data?.[0] || {}) as JSONObject;
      const conversationCount: number = readNonNegativeInt(
        turnsRow["conversationCount"],
      );
      const callCount: number = readNonNegativeInt(turnsRow["callCount"]);
      const avgTurnsPerConversation: number = roundTo(
        readNonNegativeFloat(turnsRow["avgTurnsPerConversation"]),
        2,
      );
      const latencySpanCount: number = readNonNegativeInt(
        turnsRow["latencySpanCount"],
      );
      const p99LatencyMs: number = roundTo(
        readNonNegativeFloat(turnsRow["p99LatencyMs"]),
        2,
      );

      const targetToolLower: string = (data.target.loopedToolName || "")
        .trim()
        .toLowerCase();
      let loopedConversationCount: number = 0;

      for (const rawConv of (convsJson.data || []) as Array<JSONObject>) {
        const toolNames: Array<unknown> = Array.isArray(rawConv["toolNames"])
          ? (rawConv["toolNames"] as Array<unknown>)
          : [];
        const sigs: Array<unknown> = Array.isArray(rawConv["signatureHashes"])
          ? (rawConv["signatureHashes"] as Array<unknown>)
          : [];
        const hasArgsList: Array<unknown> = Array.isArray(
          rawConv["hasArgsList"],
        )
          ? (rawConv["hasArgsList"] as Array<unknown>)
          : [];
        const startNanos: Array<unknown> = Array.isArray(rawConv["startNanos"])
          ? (rawConv["startNanos"] as Array<unknown>)
          : [];

        const calls: Array<LlmToolCallObservation> = [];

        for (let i: number = 0; i < toolNames.length; i++) {
          const toolName: string =
            typeof toolNames[i] === "string" ? String(toolNames[i]) : "";

          if (!toolName) {
            continue;
          }

          calls.push({
            toolName,
            signatureHash:
              typeof sigs[i] === "string" ? String(sigs[i]) : undefined,
            hasArguments: Number(hasArgsList[i] ?? 0) === 1,
            startTimeUnixNano: readNonNegativeFloat(startNanos[i]),
          });
        }

        const matches: Array<ConversationToolLoopMatch> =
          LlmToolLoopDetector.analyzeConversationToolSequence({
            calls,
            minRepeats: LLM_TOOL_LOOP_MIN_REPEATED_CALLS,
          });

        const matchedTarget: boolean = targetToolLower
          ? matches.some((m: ConversationToolLoopMatch): boolean => {
              return m.toolName.trim().toLowerCase() === targetToolLower;
            })
          : matches.length > 0;

        if (matchedTarget) {
          loopedConversationCount++;
        }
      }

      const effectiveConversations: number = Math.max(
        conversationCount,
        loopedConversationCount,
      );
      const toolLoopRatePercent: number =
        effectiveConversations > 0
          ? roundTo((loopedConversationCount / effectiveConversations) * 100, 2)
          : 0;

      return {
        callCount,
        conversationCount: effectiveConversations,
        loopedConversationCount,
        toolLoopRatePercent,
        avgTurnsPerConversation,
        ...(latencySpanCount > 0 && p99LatencyMs > 0
          ? { p99LatencyMs, latencySpanCount }
          : {}),
      };
    }

    // CostRegression
    const stmt: Statement =
      LlmQualityFixWatch.buildCostRegressionWindowStatement({
        projectId: data.projectId,
        serviceId: data.target.serviceId,
        from: data.from,
        to: data.to,
        model: data.target.model,
        operationName: data.target.operationName,
        version: data.version,
      });
    const result: Results = await SpanService.executeQuery(stmt);
    const json: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();
    const row: JSONObject = (json.data?.[0] || {}) as JSONObject;
    const callCount: number = readNonNegativeInt(row["callCount"]);
    const conversationCount: number = readNonNegativeInt(
      row["conversationCount"],
    );
    const totalCostUsd: number = readNonNegativeFloat(row["totalCostUsd"]);
    const totalTokens: number = readNonNegativeFloat(row["totalTokens"]);
    const answerCallCount: number = readNonNegativeInt(row["answerCallCount"]);
    const badAnswerCount: number = Math.min(
      answerCallCount,
      readNonNegativeInt(row["badAnswerCount"]),
    );
    const latencySpanCount: number = readNonNegativeInt(
      row["latencySpanCount"],
    );
    const p99LatencyMs: number = roundTo(
      readNonNegativeFloat(row["p99LatencyMs"]),
      2,
    );

    const avgCostPerCallUsd: number | undefined =
      callCount > 0 && totalCostUsd > 0
        ? roundTo(totalCostUsd / callCount, 6)
        : callCount > 0
          ? 0
          : undefined;
    const avgTokensPerCall: number | undefined =
      callCount > 0 && totalTokens > 0
        ? roundTo(totalTokens / callCount, 2)
        : callCount > 0
          ? 0
          : undefined;
    const avgCostPerConversationUsd: number | undefined =
      conversationCount > 0 && totalCostUsd > 0
        ? roundTo(totalCostUsd / conversationCount, 6)
        : conversationCount > 0
          ? 0
          : undefined;
    const avgTokensPerConversation: number | undefined =
      conversationCount > 0 && totalTokens > 0
        ? roundTo(totalTokens / conversationCount, 2)
        : conversationCount > 0
          ? 0
          : undefined;
    const badAnswerRatePercent: number | undefined =
      answerCallCount > 0
        ? roundTo((badAnswerCount / answerCallCount) * 100, 2)
        : undefined;

    return {
      callCount,
      ...(conversationCount > 0 ? { conversationCount } : {}),
      ...(avgCostPerCallUsd !== undefined ? { avgCostPerCallUsd } : {}),
      ...(avgTokensPerCall !== undefined ? { avgTokensPerCall } : {}),
      ...(avgCostPerConversationUsd !== undefined
        ? { avgCostPerConversationUsd }
        : {}),
      ...(avgTokensPerConversation !== undefined
        ? { avgTokensPerConversation }
        : {}),
      ...(badAnswerRatePercent !== undefined
        ? { badAnswerCount, badAnswerRatePercent }
        : {}),
      ...(latencySpanCount > 0 && p99LatencyMs > 0
        ? { p99LatencyMs, latencySpanCount }
        : {}),
    };
  }
}
