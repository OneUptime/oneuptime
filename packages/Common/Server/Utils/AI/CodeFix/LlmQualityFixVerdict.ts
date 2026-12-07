import { LlmQualityFixKind } from "../../../../Types/AI/FixProductionBaseline";
import FixProductionStatus from "../../../../Types/AI/FixProductionStatus";
import { formatDurationMs } from "../SRE/ChangeImpact";
import {
  FIX_PRODUCTION_THRESHOLDS,
  FixProductionVerdict,
  HOUR_IN_MS,
  capitalize,
  describeDuration,
  fitVerdict,
  formatCount,
  quoteName,
  watchedMilliseconds,
} from "./FixProductionVerdict";

/*
 * Whether a merged AI app quality / tool-loop / cost fix PR (FixLlmQuality,
 * #13210, or a fix opened from an LlmBadAnswerSpike / LlmToolLoop /
 * LlmCostRegression insight) actually improved production LLM metrics WITHOUT
 * regressing latency — the pure decisions behind LlmQualityFixWatch, so every
 * threshold and guardrail is pinned by tests.
 *
 * Guardrail precedence:
 *   1. LLM p99 latency non-regression applies to ALL 3 failure modes: even if
 *      bad-answer rate, tool loops, or cost/call dropped cleanly, a p99 latency
 *      spike (>= 1.25x AND >= +250ms over sufficient spans) downgrades the
 *      verdict to Regressed.
 *   2. On CostRegression fixes, a bad-answer rate spike (>= 2x AND >= +5pp)
 *      also downgrades to Regressed so cheaper routing or tighter max_tokens
 *      cannot verify by breaking answer quality.
 */

export const LLM_QUALITY_FIX_THRESHOLDS: {
  // Rollout grace period after deploy before post-deploy LLM spans count.
  readonly rolloutGraceMinutes: number;
  // Minimum time a deployed fix runs before verifying improvement.
  readonly minWatchHours: number;
  // Longest time a deployed fix is watched before final decision.
  readonly maxWatchDays: number;
  // Pre-merge baseline window length in days.
  readonly baselineDays: number;
  // Minimum LLM calls required for BadAnswerRate and CostRegression windows.
  readonly minBaselineCalls: number;
  readonly minPostDeployCalls: number;
  // Minimum conversations required for ToolLoop windows.
  readonly minBaselineConversations: number;
  readonly minPostDeployConversations: number;
  // Bad-answer rate must drop by at least 30% relative...
  readonly minBadAnswerRelativeDrop: number;
  // ...and at least 3 percentage points (or reach <= 1% when baseline >= 3%).
  readonly minBadAnswerAbsoluteDropPoints: number;
  readonly nearZeroBadAnswerRatePercent: number;
  // Tool-loop rate must drop by at least 50% relative (or reach 0%).
  readonly minToolLoopRateRelativeDrop: number;
  // Average turns per conversation must drop by at least 25% relative.
  readonly minTurnsRelativeDrop: number;
  // Cost or tokens per call / conversation must drop by at least 15% relative.
  readonly minCostOrTokensRelativeDrop: number;
  // Latency non-regression guardrail: >= 1.25x AND >= +250ms over >= 20 spans.
  readonly p99LatencyRatio: number;
  readonly p99LatencyMinIncreaseMs: number;
  readonly minLatencySpans: number;
  // Quality guardrail on CostRegression: bad-answer jump >= 2x AND >= +5pp.
  readonly costFixBadAnswerSpikeRatio: number;
  readonly costFixBadAnswerSpikeMinPoints: number;
} = {
  rolloutGraceMinutes: FIX_PRODUCTION_THRESHOLDS.rolloutGraceMinutes,
  minWatchHours: 24,
  maxWatchDays: 7,
  baselineDays: 7,
  minBaselineCalls: 20,
  minPostDeployCalls: 20,
  minBaselineConversations: 10,
  minPostDeployConversations: 10,
  minBadAnswerRelativeDrop: 0.3,
  minBadAnswerAbsoluteDropPoints: 3,
  nearZeroBadAnswerRatePercent: 1,
  minToolLoopRateRelativeDrop: 0.5,
  minTurnsRelativeDrop: 0.25,
  minCostOrTokensRelativeDrop: 0.15,
  p99LatencyRatio: 1.25,
  p99LatencyMinIncreaseMs: 250,
  minLatencySpans: 20,
  costFixBadAnswerSpikeRatio: 2,
  costFixBadAnswerSpikeMinPoints: 5,
};

// Aggregate OpenTelemetry gen_ai.* measurements over a baseline or post-deploy window.
export interface LlmQualityMeasure {
  callCount: number;
  conversationCount?: number | undefined;
  badAnswerCount?: number | undefined;
  badAnswerRatePercent?: number | undefined;
  loopedConversationCount?: number | undefined;
  toolLoopRatePercent?: number | undefined;
  avgTurnsPerConversation?: number | undefined;
  avgCostPerCallUsd?: number | undefined;
  avgTokensPerCall?: number | undefined;
  avgCostPerConversationUsd?: number | undefined;
  avgTokensPerConversation?: number | undefined;
  p99LatencyMs?: number | undefined;
  latencySpanCount?: number | undefined;
}

export interface LlmLatencyGuardrailAssessment {
  hasRegression: boolean;
  reason?: string | undefined;
  detail?: string | undefined;
}

export interface LlmCostQualityGuardrailAssessment {
  hasRegression: boolean;
  reason?: string | undefined;
}

function formatPercent(percent: number): string {
  if (!Number.isFinite(percent)) {
    return "0%";
  }

  const rounded: number = Math.round(percent * 10) / 10;

  return `${rounded}%`;
}

function formatUsd(usd: number): string {
  if (!Number.isFinite(usd) || usd <= 0) {
    return "$0.00";
  }

  if (usd >= 1) {
    return `$${usd.toFixed(2)}`;
  }

  if (usd >= 0.01) {
    return `$${usd.toFixed(4)}`;
  }

  return `$${usd.toFixed(5)}`;
}

function formatTurns(turns: number): string {
  if (!Number.isFinite(turns) || turns <= 0) {
    return "0";
  }

  return `${Math.round(turns * 10) / 10}`;
}

function formatTokens(tokens: number): string {
  if (!Number.isFinite(tokens) || tokens <= 0) {
    return "0";
  }

  return Math.round(tokens).toLocaleString("en-US");
}

function resolveBadAnswerRatePercent(measure: LlmQualityMeasure): number {
  if (
    typeof measure.badAnswerRatePercent === "number" &&
    Number.isFinite(measure.badAnswerRatePercent)
  ) {
    return Math.max(0, Math.min(100, measure.badAnswerRatePercent));
  }

  if (
    measure.callCount > 0 &&
    typeof measure.badAnswerCount === "number" &&
    Number.isFinite(measure.badAnswerCount)
  ) {
    return Math.max(
      0,
      Math.min(100, (measure.badAnswerCount / measure.callCount) * 100),
    );
  }

  return 0;
}

function resolveToolLoopRatePercent(measure: LlmQualityMeasure): number {
  if (
    typeof measure.toolLoopRatePercent === "number" &&
    Number.isFinite(measure.toolLoopRatePercent)
  ) {
    return Math.max(0, Math.min(100, measure.toolLoopRatePercent));
  }

  const conversations: number = measure.conversationCount ?? 0;

  if (
    conversations > 0 &&
    typeof measure.loopedConversationCount === "number" &&
    Number.isFinite(measure.loopedConversationCount)
  ) {
    return Math.max(
      0,
      Math.min(100, (measure.loopedConversationCount / conversations) * 100),
    );
  }

  return 0;
}

export function describeLlmQualityTarget(data: {
  serviceName?: string | undefined;
  model?: string | undefined;
  operationName?: string | undefined;
  agentName?: string | undefined;
  loopedToolName?: string | undefined;
}): string {
  const parts: Array<string> = [];

  if (data.loopedToolName) {
    parts.push(`tool ${data.loopedToolName}`);
  }

  if (data.agentName) {
    parts.push(`agent ${data.agentName}`);
  } else if (data.operationName) {
    parts.push(data.operationName);
  }

  if (data.model) {
    parts.push(data.model);
  }

  if (parts.length > 0 && data.serviceName) {
    return `${quoteName(parts.join(" / "))} in ${quoteName(data.serviceName)}`;
  }

  if (parts.length > 0) {
    return quoteName(parts.join(" / "));
  }

  if (data.serviceName) {
    return `LLM calls in ${quoteName(data.serviceName)}`;
  }

  return "the targeted LLM calls";
}

/*
 * Latency non-regression guardrail: flags when post-deploy LLM p99 latency
 * increased by BOTH >= p99LatencyRatio AND >= p99LatencyMinIncreaseMs across
 * sufficient spans on both sides.
 */
export function assessLlmLatencyGuardrail(data: {
  baseline: LlmQualityMeasure;
  sinceDeploy: LlmQualityMeasure;
}): LlmLatencyGuardrailAssessment {
  const thresholds: typeof LLM_QUALITY_FIX_THRESHOLDS =
    LLM_QUALITY_FIX_THRESHOLDS;
  const baseSpans: number =
    data.baseline.latencySpanCount ?? data.baseline.callCount;
  const afterSpans: number =
    data.sinceDeploy.latencySpanCount ?? data.sinceDeploy.callCount;
  const baseP99Ms: number | undefined = data.baseline.p99LatencyMs;
  const afterP99Ms: number | undefined = data.sinceDeploy.p99LatencyMs;

  if (
    baseP99Ms === undefined ||
    afterP99Ms === undefined ||
    !Number.isFinite(baseP99Ms) ||
    !Number.isFinite(afterP99Ms) ||
    baseP99Ms <= 0 ||
    baseSpans < thresholds.minLatencySpans ||
    afterSpans < thresholds.minLatencySpans
  ) {
    return { hasRegression: false };
  }

  const increaseMs: number = afterP99Ms - baseP99Ms;
  const ratio: number = afterP99Ms / baseP99Ms;
  const detail: string = `LLM p99 latency ${formatDurationMs(baseP99Ms)} -> ${formatDurationMs(afterP99Ms)}`;

  if (
    ratio >= thresholds.p99LatencyRatio &&
    increaseMs >= thresholds.p99LatencyMinIncreaseMs
  ) {
    return {
      hasRegression: true,
      detail,
      reason: `LLM p99 latency regressed from ${formatDurationMs(baseP99Ms)} to ${formatDurationMs(afterP99Ms)} (${ratio.toFixed(2)}x, +${formatDurationMs(increaseMs)})`,
    };
  }

  return { hasRegression: false, detail };
}

/*
 * Secondary answer-quality guardrail for CostRegression fixes: prevents a
 * model-routing or max_tokens cut from settling as Verified when bad-answer
 * rate spiked sharply after deploy.
 */
export function assessCostFixQualityGuardrail(data: {
  baseline: LlmQualityMeasure;
  sinceDeploy: LlmQualityMeasure;
}): LlmCostQualityGuardrailAssessment {
  const thresholds: typeof LLM_QUALITY_FIX_THRESHOLDS =
    LLM_QUALITY_FIX_THRESHOLDS;

  if (
    data.baseline.badAnswerRatePercent === undefined ||
    data.sinceDeploy.badAnswerRatePercent === undefined ||
    data.baseline.callCount < thresholds.minBaselineCalls ||
    data.sinceDeploy.callCount < thresholds.minPostDeployCalls
  ) {
    return { hasRegression: false };
  }

  const beforeRate: number = resolveBadAnswerRatePercent(data.baseline);
  const afterRate: number = resolveBadAnswerRatePercent(data.sinceDeploy);
  const deltaPoints: number = afterRate - beforeRate;
  const floorRate: number = Math.max(
    beforeRate,
    (0.5 / Math.max(1, data.baseline.callCount)) * 100,
    0.1,
  );
  const ratio: number = afterRate / floorRate;

  if (
    deltaPoints >= thresholds.costFixBadAnswerSpikeMinPoints &&
    ratio >= thresholds.costFixBadAnswerSpikeRatio
  ) {
    return {
      hasRegression: true,
      reason: `bad-answer rate jumped from ${formatPercent(beforeRate)} to ${formatPercent(afterRate)} (+${formatPercent(deltaPoints)})`,
    };
  }

  return { hasRegression: false };
}

/*
 * Rejects an unverifiable pre-merge baseline immediately before waiting for a
 * deploy — no later check can add spans to the week before the PR merged.
 */
export function decideLlmQualityBaseline(data: {
  kind: LlmQualityFixKind;
  baseline: LlmQualityMeasure;
  targetLabel: string;
  toolLoopMode?: "repeated_tool_call" | "turns_spike" | "both" | undefined;
  regressionDriver?:
    | "cost_per_call"
    | "tokens_per_call"
    | "cost_per_conversation"
    | "tokens_per_conversation"
    | undefined;
}): FixProductionVerdict | null {
  const thresholds: typeof LLM_QUALITY_FIX_THRESHOLDS =
    LLM_QUALITY_FIX_THRESHOLDS;

  if (data.kind === LlmQualityFixKind.BadAnswerRate) {
    if (data.baseline.callCount < thresholds.minBaselineCalls) {
      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.targetLabel)} recorded ${formatCount(
          data.baseline.callCount,
        )} LLM calls in the ${thresholds.baselineDays} days before the fix merged: too few to measure bad-answer rate against.`,
      });
    }

    const baselineRate: number = resolveBadAnswerRatePercent(data.baseline);

    if (baselineRate <= 0) {
      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.targetLabel)} had 0% bad answers in the ${thresholds.baselineDays} days before the fix merged, leaving no baseline failure rate to verify a drop against.`,
      });
    }

    return null;
  }

  if (data.kind === LlmQualityFixKind.ToolLoop) {
    const conversations: number = data.baseline.conversationCount ?? 0;

    if (conversations < thresholds.minBaselineConversations) {
      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.targetLabel)} recorded ${formatCount(
          conversations,
        )} conversations in the ${thresholds.baselineDays} days before the fix merged: too few to measure tool-loop rate against.`,
      });
    }

    const mode: "repeated_tool_call" | "turns_spike" | "both" =
      data.toolLoopMode || "repeated_tool_call";
    const loopRate: number = resolveToolLoopRatePercent(data.baseline);
    const avgTurns: number = data.baseline.avgTurnsPerConversation ?? 0;

    if (mode === "repeated_tool_call" && loopRate <= 0) {
      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.targetLabel)} had 0% looped conversations in the ${thresholds.baselineDays} days before the fix merged, leaving no tool-loop baseline to verify against.`,
      });
    }

    if (mode === "turns_spike" && avgTurns <= 0) {
      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.targetLabel)} had no baseline turns-per-conversation data before the fix merged, so turn reduction cannot be verified.`,
      });
    }

    if (mode === "both" && loopRate <= 0 && avgTurns <= 0) {
      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `${capitalize(data.targetLabel)} had no baseline tool-loop or turn-count signal before the fix merged, so improvement cannot be verified.`,
      });
    }

    return null;
  }

  // CostRegression
  const isConvDriver: boolean =
    data.regressionDriver === "cost_per_conversation" ||
    data.regressionDriver === "tokens_per_conversation";

  if (
    isConvDriver &&
    (data.baseline.conversationCount ?? 0) >=
      thresholds.minBaselineConversations
  ) {
    const hasConvSignal: boolean =
      (data.baseline.avgCostPerConversationUsd ?? 0) > 0 ||
      (data.baseline.avgTokensPerConversation ?? 0) > 0;

    if (hasConvSignal) {
      return null;
    }
  }

  if (data.baseline.callCount < thresholds.minBaselineCalls) {
    return fitVerdict({
      status: FixProductionStatus.Unverifiable,
      summary: `${capitalize(data.targetLabel)} recorded ${formatCount(
        data.baseline.callCount,
      )} LLM calls in the ${thresholds.baselineDays} days before the fix merged: too few to measure cost or tokens per call against.`,
    });
  }

  const hasCallSignal: boolean =
    (data.baseline.avgCostPerCallUsd ?? 0) > 0 ||
    (data.baseline.avgTokensPerCall ?? 0) > 0;

  if (!hasCallSignal) {
    return fitVerdict({
      status: FixProductionStatus.Unverifiable,
      summary: `${capitalize(data.targetLabel)} reported no baseline cost or token usage before the fix merged, so cost/token reduction cannot be verified.`,
    });
  }

  return null;
}

interface CostMetricPair {
  label: string;
  baselineValue: number;
  afterValue: number;
  format: (value: number) => string;
}

function selectCostMetricPair(data: {
  baseline: LlmQualityMeasure;
  sinceDeploy: LlmQualityMeasure;
  regressionDriver?:
    | "cost_per_call"
    | "tokens_per_call"
    | "cost_per_conversation"
    | "tokens_per_conversation"
    | undefined;
}): CostMetricPair | null {
  const b: LlmQualityMeasure = data.baseline;
  const a: LlmQualityMeasure = data.sinceDeploy;
  const minConvs: number =
    LLM_QUALITY_FIX_THRESHOLDS.minPostDeployConversations;
  const hasConvs: boolean =
    (b.conversationCount ?? 0) >=
      LLM_QUALITY_FIX_THRESHOLDS.minBaselineConversations &&
    (a.conversationCount ?? 0) >= minConvs;

  if (
    data.regressionDriver === "cost_per_conversation" &&
    hasConvs &&
    (b.avgCostPerConversationUsd ?? 0) > 0 &&
    a.avgCostPerConversationUsd !== undefined
  ) {
    return {
      label: "avg cost per conversation",
      baselineValue: b.avgCostPerConversationUsd!,
      afterValue: a.avgCostPerConversationUsd,
      format: formatUsd,
    };
  }

  if (
    data.regressionDriver === "tokens_per_conversation" &&
    hasConvs &&
    (b.avgTokensPerConversation ?? 0) > 0 &&
    a.avgTokensPerConversation !== undefined
  ) {
    return {
      label: "avg tokens per conversation",
      baselineValue: b.avgTokensPerConversation!,
      afterValue: a.avgTokensPerConversation,
      format: formatTokens,
    };
  }

  if (
    data.regressionDriver === "tokens_per_call" &&
    (b.avgTokensPerCall ?? 0) > 0 &&
    a.avgTokensPerCall !== undefined
  ) {
    return {
      label: "avg tokens per call",
      baselineValue: b.avgTokensPerCall!,
      afterValue: a.avgTokensPerCall,
      format: formatTokens,
    };
  }

  if ((b.avgCostPerCallUsd ?? 0) > 0 && a.avgCostPerCallUsd !== undefined) {
    return {
      label: "avg cost per call",
      baselineValue: b.avgCostPerCallUsd!,
      afterValue: a.avgCostPerCallUsd,
      format: formatUsd,
    };
  }

  if ((b.avgTokensPerCall ?? 0) > 0 && a.avgTokensPerCall !== undefined) {
    return {
      label: "avg tokens per call",
      baselineValue: b.avgTokensPerCall!,
      afterValue: a.avgTokensPerCall,
      format: formatTokens,
    };
  }

  return null;
}

/*
 * Pure post-deploy verdict for FixLlmQuality (and LLM insight fixes):
 *   - Watches until minWatchHours after deploy rollout grace.
 *   - Requires sufficient post-deploy calls or conversations (Unverifiable
 *     after maxWatchDays if traffic never reached the floor).
 *   - Enforces the p99 latency non-regression guardrail across ALL 3 modes.
 *   - Verifies meaningful reduction on the target metric (bad-answer rate,
 *     tool-loop rate / turns per conversation, or cost/tokens per call) and
 *     marks flat/worse outcomes as Regressed.
 */
export function decideLlmQualityVerdict(data: {
  kind: LlmQualityFixKind;
  deployedAt: Date;
  now: Date;
  baseline: LlmQualityMeasure;
  sinceDeploy: LlmQualityMeasure | null;
  deployLabel: string;
  targetLabel: string;
  toolLoopMode?: "repeated_tool_call" | "turns_spike" | "both" | undefined;
  regressionDriver?:
    | "cost_per_call"
    | "tokens_per_call"
    | "cost_per_conversation"
    | "tokens_per_conversation"
    | undefined;
}): FixProductionVerdict {
  const thresholds: typeof LLM_QUALITY_FIX_THRESHOLDS =
    LLM_QUALITY_FIX_THRESHOLDS;
  const watchedMs: number = watchedMilliseconds({
    deployedAt: data.deployedAt,
    now: data.now,
    rolloutGraceMinutes: thresholds.rolloutGraceMinutes,
  });
  const isOver: boolean =
    watchedMs >= thresholds.maxWatchDays * 24 * HOUR_IN_MS;

  const watching: (reason: string) => FixProductionVerdict = (
    reason: string,
  ): FixProductionVerdict => {
    return fitVerdict({
      status: FixProductionStatus.Watching,
      summary: `${capitalize(data.deployLabel)} shipped the AI quality fix for ${data.targetLabel}; ${reason}`,
    });
  };

  if (watchedMs < thresholds.minWatchHours * HOUR_IN_MS || !data.sinceDeploy) {
    return watching(
      "LLM metrics and latency guardrails will be compared once the fix has run for a day.",
    );
  }

  const since: LlmQualityMeasure = data.sinceDeploy;
  const sinceWindowWords: string = `in the ${describeDuration(watchedMs)} since ${data.deployLabel} shipped the fix`;

  // Check sample floor for the active failure mode.
  if (data.kind === LlmQualityFixKind.ToolLoop) {
    const afterConvs: number = since.conversationCount ?? 0;

    if (afterConvs < thresholds.minPostDeployConversations) {
      if (isOver) {
        return fitVerdict({
          status: FixProductionStatus.Unverifiable,
          summary: `${capitalize(data.targetLabel)} recorded ${formatCount(
            afterConvs,
          )} conversations ${sinceWindowWords}: too few to verify tool-loop recovery.`,
        });
      }

      return watching(
        "there are not enough post-deploy conversations yet to compare tool loops.",
      );
    }
  } else {
    const isConvCostDriver: boolean =
      data.kind === LlmQualityFixKind.CostRegression &&
      (data.regressionDriver === "cost_per_conversation" ||
        data.regressionDriver === "tokens_per_conversation");
    const hasEnoughConvs: boolean =
      isConvCostDriver &&
      (since.conversationCount ?? 0) >= thresholds.minPostDeployConversations;

    if (!hasEnoughConvs && since.callCount < thresholds.minPostDeployCalls) {
      if (isOver) {
        return fitVerdict({
          status: FixProductionStatus.Unverifiable,
          summary: `${capitalize(data.targetLabel)} recorded ${formatCount(
            since.callCount,
          )} LLM calls ${sinceWindowWords}: too few to verify improvement.`,
        });
      }

      return watching(
        "there are not enough post-deploy LLM calls yet to compare.",
      );
    }
  }

  // Latency non-regression guardrail takes precedence across ALL 3 failure modes.
  const latencyGuardrail: LlmLatencyGuardrailAssessment =
    assessLlmLatencyGuardrail({
      baseline: data.baseline,
      sinceDeploy: since,
    });

  if (latencyGuardrail.hasRegression) {
    return fitVerdict({
      status: FixProductionStatus.Regressed,
      summary: `Latency guardrail failed for ${data.targetLabel} ${sinceWindowWords}: ${latencyGuardrail.reason}.`,
    });
  }

  const latencyClause: string = latencyGuardrail.detail
    ? ` (${latencyGuardrail.detail} — within latency guardrail)`
    : "";

  // Mode 1: Bad-answer rate spike fix.
  if (data.kind === LlmQualityFixKind.BadAnswerRate) {
    const beforeRate: number = resolveBadAnswerRatePercent(data.baseline);
    const afterRate: number = resolveBadAnswerRatePercent(since);
    const dropPoints: number = beforeRate - afterRate;
    const relativeDrop: number = beforeRate > 0 ? dropPoints / beforeRate : 0;
    const isVerified: boolean =
      relativeDrop >= thresholds.minBadAnswerRelativeDrop &&
      (dropPoints >= thresholds.minBadAnswerAbsoluteDropPoints ||
        afterRate <= thresholds.nearZeroBadAnswerRatePercent);

    if (isVerified) {
      return fitVerdict({
        status: FixProductionStatus.Verified,
        summary: `Bad-answer rate for ${data.targetLabel} fell from ${formatPercent(
          beforeRate,
        )} to ${formatPercent(afterRate)} ${sinceWindowWords} (${formatCount(
          since.callCount,
        )} calls)${latencyClause}.`,
      });
    }

    if (afterRate >= beforeRate) {
      return fitVerdict({
        status: FixProductionStatus.Regressed,
        summary: `Bad-answer rate for ${data.targetLabel} is ${formatPercent(
          afterRate,
        )} ${sinceWindowWords} (${formatCount(
          since.callCount,
        )} calls), vs ${formatPercent(beforeRate)} before merge, so the fix did not reduce bad answers.`,
      });
    }

    if (isOver) {
      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `Bad-answer rate for ${data.targetLabel} moved from ${formatPercent(
          beforeRate,
        )} to ${formatPercent(afterRate)} ${sinceWindowWords}: a ${Math.round(
          relativeDrop * 100,
        )}% drop, too small to confirm a lasting fix.`,
      });
    }

    return watching(
      `bad-answer rate improved from ${formatPercent(beforeRate)} to ${formatPercent(afterRate)}, but has not yet reached the ${Math.round(
        thresholds.minBadAnswerRelativeDrop * 100,
      )}% reduction target.`,
    );
  }

  // Mode 2: Agent tool-loop / excessive-turns fix.
  if (data.kind === LlmQualityFixKind.ToolLoop) {
    const mode: "repeated_tool_call" | "turns_spike" | "both" =
      data.toolLoopMode || "repeated_tool_call";
    const beforeLoopRate: number = resolveToolLoopRatePercent(data.baseline);
    const afterLoopRate: number = resolveToolLoopRatePercent(since);
    const beforeTurns: number = data.baseline.avgTurnsPerConversation ?? 0;
    const afterTurns: number = since.avgTurnsPerConversation ?? 0;
    const convCount: number = since.conversationCount ?? 0;

    const checksLoops: boolean =
      (mode === "repeated_tool_call" || mode === "both") && beforeLoopRate > 0;
    const checksTurns: boolean =
      (mode === "turns_spike" || mode === "both") && beforeTurns > 0;

    const loopDropRatio: number =
      beforeLoopRate > 0
        ? (beforeLoopRate - afterLoopRate) / beforeLoopRate
        : 0;
    const turnsDropRatio: number =
      beforeTurns > 0 ? (beforeTurns - afterTurns) / beforeTurns : 0;

    const loopImproved: boolean =
      !checksLoops ||
      afterLoopRate === 0 ||
      loopDropRatio >= thresholds.minToolLoopRateRelativeDrop;
    const turnsImproved: boolean =
      !checksTurns || turnsDropRatio >= thresholds.minTurnsRelativeDrop;

    const loopRegressed: boolean =
      checksLoops && afterLoopRate >= beforeLoopRate && afterLoopRate > 0;
    const turnsRegressed: boolean = checksTurns && afterTurns >= beforeTurns;

    if (loopRegressed || turnsRegressed) {
      const reasons: Array<string> = [];

      if (loopRegressed) {
        reasons.push(
          `tool-loop rate stayed at ${formatPercent(afterLoopRate)} vs ${formatPercent(beforeLoopRate)} baseline`,
        );
      }

      if (turnsRegressed) {
        reasons.push(
          `avg turns stayed at ${formatTurns(afterTurns)} vs ${formatTurns(beforeTurns)} baseline`,
        );
      }

      return fitVerdict({
        status: FixProductionStatus.Regressed,
        summary: `Agent loop metrics for ${data.targetLabel} did not improve ${sinceWindowWords} (${formatCount(
          convCount,
        )} conversations): ${reasons.join("; ")}.`,
      });
    }

    if (loopImproved && turnsImproved && (checksLoops || checksTurns)) {
      const details: Array<string> = [];

      if (checksLoops) {
        details.push(
          `tool-loop rate fell from ${formatPercent(beforeLoopRate)} to ${formatPercent(afterLoopRate)}`,
        );
      }

      if (checksTurns) {
        details.push(
          `avg turns fell from ${formatTurns(beforeTurns)} to ${formatTurns(afterTurns)}`,
        );
      }

      return fitVerdict({
        status: FixProductionStatus.Verified,
        summary: `Agent loop fix verified for ${data.targetLabel} ${sinceWindowWords} (${formatCount(
          convCount,
        )} conversations): ${details.join(" and ")}${latencyClause}.`,
      });
    }

    if (isOver) {
      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `Agent loop metrics for ${data.targetLabel} improved only slightly ${sinceWindowWords} (tool-loop rate ${formatPercent(
          beforeLoopRate,
        )} -> ${formatPercent(afterLoopRate)}, avg turns ${formatTurns(
          beforeTurns,
        )} -> ${formatTurns(afterTurns)}): too small to confirm a lasting fix.`,
      });
    }

    return watching(
      "tool-loop and turn counts are trending lower, but have not yet crossed the verification threshold.",
    );
  }

  // Mode 3: Cost / token regression fix.
  const qualityGuardrail: LlmCostQualityGuardrailAssessment =
    assessCostFixQualityGuardrail({
      baseline: data.baseline,
      sinceDeploy: since,
    });

  if (qualityGuardrail.hasRegression) {
    return fitVerdict({
      status: FixProductionStatus.Regressed,
      summary: `Answer-quality guardrail failed for ${data.targetLabel} ${sinceWindowWords}: ${qualityGuardrail.reason}.`,
    });
  }

  const metricPair: CostMetricPair | null = selectCostMetricPair({
    baseline: data.baseline,
    sinceDeploy: since,
    regressionDriver: data.regressionDriver,
  });

  if (!metricPair) {
    if (isOver) {
      return fitVerdict({
        status: FixProductionStatus.Unverifiable,
        summary: `Post-deploy cost and token metrics for ${data.targetLabel} were unavailable ${sinceWindowWords}, so cost reduction cannot be verified.`,
      });
    }

    return watching(
      "waiting for post-deploy cost and token metrics to populate.",
    );
  }

  const dropRatio: number =
    metricPair.baselineValue > 0
      ? (metricPair.baselineValue - metricPair.afterValue) /
        metricPair.baselineValue
      : 0;

  if (dropRatio >= thresholds.minCostOrTokensRelativeDrop) {
    return fitVerdict({
      status: FixProductionStatus.Verified,
      summary: `${capitalize(metricPair.label)} for ${data.targetLabel} fell from ${metricPair.format(
        metricPair.baselineValue,
      )} to ${metricPair.format(metricPair.afterValue)} (-${Math.round(
        dropRatio * 100,
      )}%) ${sinceWindowWords} (${formatCount(since.callCount)} calls)${latencyClause}.`,
    });
  }

  if (metricPair.afterValue >= metricPair.baselineValue) {
    return fitVerdict({
      status: FixProductionStatus.Regressed,
      summary: `${capitalize(metricPair.label)} for ${data.targetLabel} is ${metricPair.format(
        metricPair.afterValue,
      )} ${sinceWindowWords} (${formatCount(
        since.callCount,
      )} calls), vs ${metricPair.format(metricPair.baselineValue)} before merge, so cost/tokens did not drop.`,
    });
  }

  if (isOver) {
    return fitVerdict({
      status: FixProductionStatus.Unverifiable,
      summary: `${capitalize(metricPair.label)} for ${data.targetLabel} fell from ${metricPair.format(
        metricPair.baselineValue,
      )} to ${metricPair.format(metricPair.afterValue)} (-${Math.round(
        dropRatio * 100,
      )}%) ${sinceWindowWords}: below the ${Math.round(
        thresholds.minCostOrTokensRelativeDrop * 100,
      )}% verification threshold.`,
    });
  }

  return watching(
    `${metricPair.label} moved from ${metricPair.format(metricPair.baselineValue)} to ${metricPair.format(metricPair.afterValue)}, not yet at the ${Math.round(
      thresholds.minCostOrTokensRelativeDrop * 100,
    )}% reduction target.`,
  );
}
