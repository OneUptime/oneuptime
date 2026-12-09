import ChangeEvent from "../../../../../../Models/AnalyticsModels/ChangeEvent";
import Service from "../../../../../../Models/DatabaseModels/Service";
import { LlmCostRegressionInsightEvidence } from "../../../../../../Types/AI/AIInsightEvidence";
import AIInsightSeverity from "../../../../../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../../../../../Types/AI/AIInsightType";
import AnalyticsTableName from "../../../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../../../../Types/AnalyticsDatabase/TableColumnType";
import InBetween from "../../../../../../Types/BaseDatabase/InBetween";
import SortOrder from "../../../../../../Types/BaseDatabase/SortOrder";
import OneUptimeDate from "../../../../../../Types/Date";
import Dictionary from "../../../../../../Types/Dictionary";
import { JSONObject } from "../../../../../../Types/JSON";
import ObjectID from "../../../../../../Types/ObjectID";
import { LlmCallKind } from "../../../../../../Types/Telemetry/LlmCallKind";
import { LlmConversationKeyUtil } from "../../../../../../Types/Telemetry/LlmConversationApi";
import {
  ChangeEventSource,
  shortCommitSha,
} from "../../../../../../Utils/Telemetry/ChangeEventFields";
import {
  DbJSONResponse,
  Results,
} from "../../../../../Services/AnalyticsDatabaseService";
import ChangeEventService from "../../../../../Services/ChangeEventService";
import ServiceService from "../../../../../Services/ServiceService";
import SpanService from "../../../../../Services/SpanService";
import QueryHelper from "../../../../../Types/Database/QueryHelper";
import { getQuerySettings } from "../../../../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../../../../AnalyticsDatabase/Statement";
import LlmConversationPrivacy from "../../../../LlmObservability/LlmConversationPrivacy";
import logger from "../../../../Logger";
import LlmCountedCallsSql, {
  LlmCallFigure,
  LlmCountedCallsScope,
} from "../../../../Telemetry/LlmCountedCallsSql";
import TelemetryReadScopeUtil from "../../../../Telemetry/TelemetryReadScope";
import { RecordedChange, toRecordedChange } from "../../RecentChangesContext";
import { untrustedLine } from "../../UntrustedText";
import {
  InsightCandidate,
  InsightDetector,
  InsightScanContext,
} from "../Types";

/*
 * LlmCostRegressionDetector — deterministic sensor over OpenTelemetry
 * gen_ai.* spans that flags (service, model, operation) slices where
 * average USD cost or average tokens per call or per conversation jumps
 * >= 1.5x above the slice's prior 24h (or 7d fallback) baseline or after a
 * recent deploy.
 *
 * Anti-noise guardrails:
 *   - Uses LlmCountedCallsSql so agent/wrapper spans never double-count
 *     tokens or USD cost already reported by their child model calls.
 *   - Enforces meaningful USD and token floors (total recent spend, per-call
 *     and per-conversation USD/token deltas, and minimum sample counts) so
 *     tiny $0.0001 diffs never false-alarm.
 *   - Enforces LlmConversationPrivacy.getRestrictedServiceIds (fails closed)
 *     and never reads or emits prompts, completions, conversation IDs, or PII.
 */

export const LLM_COST_RECENT_WINDOW_HOURS: number = 1;
export const LLM_COST_BASELINE_24H_WINDOW_HOURS: number = 24;
export const LLM_COST_BASELINE_7D_WINDOW_DAYS: number = 7;
export const LLM_COST_DEPLOY_LOOKBACK_HOURS: number = 2;

export const LLM_COST_MIN_MULTIPLIER: number = 1.5;
export const LLM_COST_MIN_RECENT_CALLS: number = 20;
export const LLM_COST_MIN_BASELINE_CALLS: number = 20;
export const LLM_COST_MIN_RECENT_CONVERSATIONS: number = 10;
export const LLM_COST_MIN_BASELINE_CONVERSATIONS: number = 10;

export const LLM_COST_MIN_RECENT_TOTAL_COST_USD: number = 0.5;
export const LLM_COST_MIN_AVG_COST_DELTA_PER_CALL_USD: number = 0.002;
export const LLM_COST_MIN_AVG_COST_DELTA_PER_CONVERSATION_USD: number = 0.005;

export const LLM_COST_MIN_RECENT_AVG_TOKENS_PER_CALL: number = 500;
export const LLM_COST_MIN_AVG_TOKENS_DELTA_PER_CALL: number = 250;
export const LLM_COST_MIN_RECENT_AVG_TOKENS_PER_CONVERSATION: number = 1000;
export const LLM_COST_MIN_AVG_TOKENS_DELTA_PER_CONVERSATION: number = 500;

export const LLM_COST_HIGH_SEVERITY_MULTIPLIER: number = 3;
export const LLM_COST_HIGH_SEVERITY_DAILY_INCREASE_USD: number = 50;

export const LLM_COST_MAX_INSIGHTS: number = 5;
export const LLM_COST_MAX_ROWS: number = 500;
export const LLM_COST_MAX_7D_FALLBACK_SERVICES: number = 25;
export const LLM_COST_MAX_CHANGES_READ: number = 100;

const TABLE_NAME: string = AnalyticsTableName.Span;

const CONVERSATION_KEY_SQL: string = `if(llmConversationId != '', concat('${LlmConversationKeyUtil.CONVERSATION_PREFIX}', llmConversationId), concat('${LlmConversationKeyUtil.REQUEST_PREFIX}', lower(traceId)))`;

const QUERY_SETTINGS: string = getQuerySettings({
  maxExecutionTimeInSeconds: 30,
  timeoutOverflowMode: "throw",
  boundScanMemory: true,
});

const OWN_CHANGE_SOURCES: Array<string> = [
  ChangeEventSource.OneUptimeAi,
  ChangeEventSource.Runbook,
];

const MAX_LABEL_LENGTH: number = 120;
const MAX_FINGERPRINT_PART_LENGTH: number = 80;

export type LlmCostRegressionDriver =
  | "cost_per_call"
  | "tokens_per_call"
  | "cost_per_conversation"
  | "tokens_per_conversation";

export type LlmCostBaselineKind = "prior_24h" | "prior_7d" | "post_deploy";

export interface LlmCostWindowMetrics {
  callCount: number;
  conversationCount: number;
  totalCostUsd: number;
  totalTokens: number;
  inputTokens: number;
  outputTokens: number;
}

export interface LlmCostSliceRow {
  serviceId: string;
  model: string;
  operationName: string;
  provider: string;
  recent: LlmCostWindowMetrics;
  baseline24h: LlmCostWindowMetrics;
  baseline7d?: LlmCostWindowMetrics | undefined;
}

export interface LlmCostBaselineRow {
  serviceId: string;
  model: string;
  operationName: string;
  baseline: LlmCostWindowMetrics;
}

export interface LlmCostDeployContext {
  changeId: string;
  changeTime: string;
  version?: string | undefined;
  commitSha?: string | undefined;
}

export interface LlmCostRegressionDecision {
  isRegression: boolean;
  regressionDriver?: LlmCostRegressionDriver | undefined;
  driverMultiplier: number;
  baselineKind: "prior_24h" | "prior_7d";
  baseline: LlmCostWindowMetrics;
  recentAvgCostPerCallUsd: number;
  baselineAvgCostPerCallUsd: number;
  costPerCallMultiplier: number;
  recentAvgTokensPerCall: number;
  baselineAvgTokensPerCall: number;
  tokensPerCallMultiplier: number;
  recentAvgInputTokensPerCall: number;
  recentAvgOutputTokensPerCall: number;
  baselineAvgInputTokensPerCall: number;
  baselineAvgOutputTokensPerCall: number;
  recentAvgCostPerConversationUsd?: number | undefined;
  baselineAvgCostPerConversationUsd?: number | undefined;
  costPerConversationMultiplier?: number | undefined;
  recentAvgTokensPerConversation?: number | undefined;
  baselineAvgTokensPerConversation?: number | undefined;
  tokensPerConversationMultiplier?: number | undefined;
  estimatedDailyCostIncreaseUsd?: number | undefined;
  costIncreasePercent?: number | undefined;
  severity: AIInsightSeverity;
}

export interface LlmCostRegressionFinding {
  row: LlmCostSliceRow;
  decision: LlmCostRegressionDecision;
  deploy?: LlmCostDeployContext | undefined;
}

function roundTo(value: number, decimals: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }

  const factor: number = Math.pow(10, decimals);

  return Math.round(value * factor) / factor;
}

function toNonNegativeInt(value: unknown): number {
  const num: number = typeof value === "number" ? value : Number(value ?? 0);

  if (!Number.isFinite(num) || num <= 0) {
    return 0;
  }

  return Math.floor(num);
}

function toNonNegativeFloat(value: unknown): number {
  const num: number = typeof value === "number" ? value : Number(value ?? 0);

  if (!Number.isFinite(num) || num <= 0) {
    return 0;
  }

  return num;
}

function readStringValue(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

function compareAscii(a: string, b: string): number {
  if (a < b) {
    return -1;
  }

  if (a > b) {
    return 1;
  }

  return 0;
}

function toExcludedObjectIds(
  serviceIds: ReadonlyArray<string>,
): Array<ObjectID> {
  const valid: Array<ObjectID> = [];

  for (const id of serviceIds) {
    const trimmed: string = id.trim();

    if (trimmed && ObjectID.isValidUUID(trimmed)) {
      valid.push(new ObjectID(trimmed));
    }
  }

  return valid;
}

function sliceKey(row: {
  serviceId: string;
  model: string;
  operationName: string;
}): string {
  return `${row.serviceId.trim().toLowerCase()}\u0000${row.model.trim().toLowerCase()}\u0000${row.operationName.trim().toLowerCase()}`;
}

function emptyWindowMetrics(): LlmCostWindowMetrics {
  return {
    callCount: 0,
    conversationCount: 0,
    totalCostUsd: 0,
    totalTokens: 0,
    inputTokens: 0,
    outputTokens: 0,
  };
}

function normalizeWindowMetrics(
  raw: LlmCostWindowMetrics | undefined,
): LlmCostWindowMetrics {
  if (!raw) {
    return emptyWindowMetrics();
  }

  const inputTokens: number = toNonNegativeInt(raw.inputTokens);
  const outputTokens: number = toNonNegativeInt(raw.outputTokens);
  const rawTotal: number = toNonNegativeInt(raw.totalTokens);
  const totalTokens: number =
    rawTotal > 0 ? rawTotal : inputTokens + outputTokens;

  return {
    callCount: toNonNegativeInt(raw.callCount),
    conversationCount: toNonNegativeInt(raw.conversationCount),
    totalCostUsd: toNonNegativeFloat(raw.totalCostUsd),
    totalTokens,
    inputTokens,
    outputTokens,
  };
}

function formatUsd(value: number): string {
  if (!Number.isFinite(value) || value <= 0) {
    return "$0.00";
  }

  if (value >= 1) {
    return `$${value.toFixed(2)}`;
  }

  if (value >= 0.01) {
    return `$${value.toFixed(4)}`;
  }

  return `$${value.toFixed(5)}`;
}

export default class LlmCostRegressionDetector implements InsightDetector {
  public insightType: AIInsightType = AIInsightType.LlmCostRegression;

  public static sanitizeLabel(
    value: string | undefined | null,
    maxLength: number = MAX_LABEL_LENGTH,
  ): string {
    if (!value) {
      return "";
    }

    return untrustedLine(value, maxLength).replace(/`/g, "'");
  }

  public static normalizeFingerprintPart(
    value: string | undefined | null,
  ): string {
    const sanitized: string = LlmCostRegressionDetector.sanitizeLabel(
      value,
      MAX_FINGERPRINT_PART_LENGTH,
    )
      .toLowerCase()
      .replace(/[^a-z0-9._:/-]+/g, "-")
      .replace(/^-+|-+$/g, "");

    return sanitized || "any";
  }

  public static buildFingerprint(input: {
    serviceId: string;
    model?: string | undefined;
    operationName?: string | undefined;
  }): string {
    const serviceKey: string = input.serviceId.trim().toLowerCase();
    const modelKey: string = LlmCostRegressionDetector.normalizeFingerprintPart(
      input.model,
    );
    const operationKey: string =
      LlmCostRegressionDetector.normalizeFingerprintPart(input.operationName);

    return `llm-cost-regression:${serviceKey}:${modelKey}:${operationKey}`;
  }

  /*
   * Decide whether a (service, model, operation) slice needs a 7-day
   * fallback baseline: it has credible recent traffic (calls or
   * conversations) yet insufficient samples in the prior 24h window.
   */
  public static needsSevenDayBaseline(row: LlmCostSliceRow): boolean {
    const recent: LlmCostWindowMetrics = normalizeWindowMetrics(row.recent);
    const b24: LlmCostWindowMetrics = normalizeWindowMetrics(row.baseline24h);

    const needsForCalls: boolean =
      recent.callCount >= LLM_COST_MIN_RECENT_CALLS &&
      b24.callCount < LLM_COST_MIN_BASELINE_CALLS;
    const needsForConversations: boolean =
      recent.conversationCount >= LLM_COST_MIN_RECENT_CONVERSATIONS &&
      b24.conversationCount < LLM_COST_MIN_BASELINE_CONVERSATIONS;

    return needsForCalls || needsForConversations;
  }

  public static attachSevenDayBaselines(
    rows: ReadonlyArray<LlmCostSliceRow>,
    baselines: ReadonlyArray<LlmCostBaselineRow>,
  ): Array<LlmCostSliceRow> {
    if (baselines.length === 0) {
      return [...rows];
    }

    const byKey: Map<string, LlmCostWindowMetrics> = new Map<
      string,
      LlmCostWindowMetrics
    >();

    for (const item of baselines) {
      byKey.set(sliceKey(item), item.baseline);
    }

    return rows.map((row: LlmCostSliceRow): LlmCostSliceRow => {
      const b7: LlmCostWindowMetrics | undefined = byKey.get(sliceKey(row));

      return b7 ? { ...row, baseline7d: b7 } : row;
    });
  }

  /*
   * Pure decision: checks per-call and per-conversation USD cost and token
   * averages against the prior 24h baseline (falling back to 7d baseline when
   * 24h lacks samples). Enforces BOTH relative jump (>= 1.5x * sensitivity)
   * AND meaningful USD/token floors so $0.0001 noise never false-alarms.
   */
  public static evaluateCostRegression(input: {
    recent: LlmCostWindowMetrics;
    baseline24h: LlmCostWindowMetrics;
    baseline7d?: LlmCostWindowMetrics | undefined;
    sensitivityMultiplier?: number | undefined;
  }): LlmCostRegressionDecision {
    const effectiveSensitivity: number =
      input.sensitivityMultiplier !== undefined &&
      Number.isFinite(input.sensitivityMultiplier) &&
      input.sensitivityMultiplier > 1
        ? input.sensitivityMultiplier
        : 1;
    const minMultiplier: number =
      LLM_COST_MIN_MULTIPLIER * effectiveSensitivity;

    const recent: LlmCostWindowMetrics = normalizeWindowMetrics(input.recent);
    const b24: LlmCostWindowMetrics = normalizeWindowMetrics(input.baseline24h);
    const b7: LlmCostWindowMetrics | undefined = input.baseline7d
      ? normalizeWindowMetrics(input.baseline7d)
      : undefined;

    const use7dForCalls: boolean =
      b24.callCount < LLM_COST_MIN_BASELINE_CALLS &&
      Boolean(b7 && b7.callCount >= LLM_COST_MIN_BASELINE_CALLS);
    const use7dForConvs: boolean =
      b24.conversationCount < LLM_COST_MIN_BASELINE_CONVERSATIONS &&
      Boolean(
        b7 && b7.conversationCount >= LLM_COST_MIN_BASELINE_CONVERSATIONS,
      );

    const callBaseline: LlmCostWindowMetrics = use7dForCalls && b7 ? b7 : b24;
    const convBaseline: LlmCostWindowMetrics = use7dForConvs && b7 ? b7 : b24;

    const recentAvgCostPerCallUsd: number =
      recent.callCount > 0
        ? roundTo(recent.totalCostUsd / recent.callCount, 6)
        : 0;
    const baselineAvgCostPerCallUsd: number =
      callBaseline.callCount > 0
        ? roundTo(callBaseline.totalCostUsd / callBaseline.callCount, 6)
        : 0;
    const costPerCallMultiplier: number =
      baselineAvgCostPerCallUsd > 0
        ? roundTo(recentAvgCostPerCallUsd / baselineAvgCostPerCallUsd, 4)
        : 0;

    const recentAvgTokensPerCall: number =
      recent.callCount > 0
        ? roundTo(recent.totalTokens / recent.callCount, 2)
        : 0;
    const baselineAvgTokensPerCall: number =
      callBaseline.callCount > 0
        ? roundTo(callBaseline.totalTokens / callBaseline.callCount, 2)
        : 0;
    const tokensPerCallMultiplier: number =
      baselineAvgTokensPerCall > 0
        ? roundTo(recentAvgTokensPerCall / baselineAvgTokensPerCall, 4)
        : 0;

    const recentAvgInputTokensPerCall: number =
      recent.callCount > 0
        ? roundTo(recent.inputTokens / recent.callCount, 2)
        : 0;
    const recentAvgOutputTokensPerCall: number =
      recent.callCount > 0
        ? roundTo(recent.outputTokens / recent.callCount, 2)
        : 0;
    const baselineAvgInputTokensPerCall: number =
      callBaseline.callCount > 0
        ? roundTo(callBaseline.inputTokens / callBaseline.callCount, 2)
        : 0;
    const baselineAvgOutputTokensPerCall: number =
      callBaseline.callCount > 0
        ? roundTo(callBaseline.outputTokens / callBaseline.callCount, 2)
        : 0;

    const hasConversations: boolean =
      recent.conversationCount > 0 && convBaseline.conversationCount > 0;

    const recentAvgCostPerConversationUsd: number | undefined = hasConversations
      ? roundTo(recent.totalCostUsd / recent.conversationCount, 6)
      : undefined;
    const baselineAvgCostPerConversationUsd: number | undefined =
      hasConversations
        ? roundTo(convBaseline.totalCostUsd / convBaseline.conversationCount, 6)
        : undefined;
    const costPerConversationMultiplier: number | undefined =
      recentAvgCostPerConversationUsd !== undefined &&
      baselineAvgCostPerConversationUsd !== undefined &&
      baselineAvgCostPerConversationUsd > 0
        ? roundTo(
            recentAvgCostPerConversationUsd / baselineAvgCostPerConversationUsd,
            4,
          )
        : undefined;

    const recentAvgTokensPerConversation: number | undefined = hasConversations
      ? roundTo(recent.totalTokens / recent.conversationCount, 2)
      : undefined;
    const baselineAvgTokensPerConversation: number | undefined =
      hasConversations
        ? roundTo(convBaseline.totalTokens / convBaseline.conversationCount, 2)
        : undefined;
    const tokensPerConversationMultiplier: number | undefined =
      recentAvgTokensPerConversation !== undefined &&
      baselineAvgTokensPerConversation !== undefined &&
      baselineAvgTokensPerConversation > 0
        ? roundTo(
            recentAvgTokensPerConversation / baselineAvgTokensPerConversation,
            4,
          )
        : undefined;

    const costPerCallOk: boolean =
      recent.callCount >= LLM_COST_MIN_RECENT_CALLS &&
      callBaseline.callCount >= LLM_COST_MIN_BASELINE_CALLS &&
      baselineAvgCostPerCallUsd > 0 &&
      recent.totalCostUsd >= LLM_COST_MIN_RECENT_TOTAL_COST_USD &&
      recentAvgCostPerCallUsd - baselineAvgCostPerCallUsd >=
        LLM_COST_MIN_AVG_COST_DELTA_PER_CALL_USD &&
      costPerCallMultiplier >= minMultiplier;

    const costPerConversationOk: boolean =
      recent.conversationCount >= LLM_COST_MIN_RECENT_CONVERSATIONS &&
      convBaseline.conversationCount >= LLM_COST_MIN_BASELINE_CONVERSATIONS &&
      recentAvgCostPerConversationUsd !== undefined &&
      baselineAvgCostPerConversationUsd !== undefined &&
      baselineAvgCostPerConversationUsd > 0 &&
      costPerConversationMultiplier !== undefined &&
      recent.totalCostUsd >= LLM_COST_MIN_RECENT_TOTAL_COST_USD &&
      recentAvgCostPerConversationUsd - baselineAvgCostPerConversationUsd >=
        LLM_COST_MIN_AVG_COST_DELTA_PER_CONVERSATION_USD &&
      costPerConversationMultiplier >= minMultiplier;

    const tokensPerCallOk: boolean =
      recent.callCount >= LLM_COST_MIN_RECENT_CALLS &&
      callBaseline.callCount >= LLM_COST_MIN_BASELINE_CALLS &&
      baselineAvgTokensPerCall > 0 &&
      recentAvgTokensPerCall >= LLM_COST_MIN_RECENT_AVG_TOKENS_PER_CALL &&
      recentAvgTokensPerCall - baselineAvgTokensPerCall >=
        LLM_COST_MIN_AVG_TOKENS_DELTA_PER_CALL &&
      tokensPerCallMultiplier >= minMultiplier;

    const tokensPerConversationOk: boolean =
      recent.conversationCount >= LLM_COST_MIN_RECENT_CONVERSATIONS &&
      convBaseline.conversationCount >= LLM_COST_MIN_BASELINE_CONVERSATIONS &&
      recentAvgTokensPerConversation !== undefined &&
      baselineAvgTokensPerConversation !== undefined &&
      baselineAvgTokensPerConversation > 0 &&
      tokensPerConversationMultiplier !== undefined &&
      recentAvgTokensPerConversation >=
        LLM_COST_MIN_RECENT_AVG_TOKENS_PER_CONVERSATION &&
      recentAvgTokensPerConversation - baselineAvgTokensPerConversation >=
        LLM_COST_MIN_AVG_TOKENS_DELTA_PER_CONVERSATION &&
      tokensPerConversationMultiplier >= minMultiplier;

    let regressionDriver: LlmCostRegressionDriver | undefined = undefined;
    let driverMultiplier: number = 0;

    // Prefer USD cost drivers when USD cost itself regressed.
    if (costPerCallOk || costPerConversationOk) {
      const convMult: number = costPerConversationOk
        ? costPerConversationMultiplier || 0
        : 0;
      const callMult: number = costPerCallOk ? costPerCallMultiplier : 0;

      if (convMult > callMult) {
        regressionDriver = "cost_per_conversation";
        driverMultiplier = convMult;
      } else {
        regressionDriver = "cost_per_call";
        driverMultiplier = callMult;
      }
    } else if (tokensPerCallOk || tokensPerConversationOk) {
      const convMult: number = tokensPerConversationOk
        ? tokensPerConversationMultiplier || 0
        : 0;
      const callMult: number = tokensPerCallOk ? tokensPerCallMultiplier : 0;

      if (convMult > callMult) {
        regressionDriver = "tokens_per_conversation";
        driverMultiplier = convMult;
      } else {
        regressionDriver = "tokens_per_call";
        driverMultiplier = callMult;
      }
    }

    const isRegression: boolean = regressionDriver !== undefined;
    const isConversationDriver: boolean =
      regressionDriver === "cost_per_conversation" ||
      regressionDriver === "tokens_per_conversation";
    const used7d: boolean = isConversationDriver
      ? use7dForConvs
      : use7dForCalls;
    const chosenBaseline: LlmCostWindowMetrics = isConversationDriver
      ? convBaseline
      : callBaseline;

    let estimatedDailyCostIncreaseUsd: number | undefined = undefined;

    if (recent.totalCostUsd > 0) {
      let extraRecentCostUsd: number = 0;

      if (
        isConversationDriver &&
        baselineAvgCostPerConversationUsd !== undefined
      ) {
        extraRecentCostUsd = Math.max(
          0,
          recent.totalCostUsd -
            baselineAvgCostPerConversationUsd * recent.conversationCount,
        );
      } else if (baselineAvgCostPerCallUsd > 0) {
        extraRecentCostUsd = Math.max(
          0,
          recent.totalCostUsd - baselineAvgCostPerCallUsd * recent.callCount,
        );
      }

      if (extraRecentCostUsd > 0) {
        estimatedDailyCostIncreaseUsd = roundTo(
          extraRecentCostUsd * (24 / LLM_COST_RECENT_WINDOW_HOURS),
          2,
        );
      }
    }

    const costIncreasePercent: number | undefined =
      driverMultiplier > 1
        ? roundTo((driverMultiplier - 1) * 100, 2)
        : undefined;

    const severity: AIInsightSeverity =
      driverMultiplier >= LLM_COST_HIGH_SEVERITY_MULTIPLIER ||
      (estimatedDailyCostIncreaseUsd !== undefined &&
        estimatedDailyCostIncreaseUsd >=
          LLM_COST_HIGH_SEVERITY_DAILY_INCREASE_USD)
        ? AIInsightSeverity.High
        : AIInsightSeverity.Medium;

    return {
      isRegression,
      regressionDriver,
      driverMultiplier,
      baselineKind: used7d ? "prior_7d" : "prior_24h",
      baseline: chosenBaseline,
      recentAvgCostPerCallUsd,
      baselineAvgCostPerCallUsd,
      costPerCallMultiplier,
      recentAvgTokensPerCall,
      baselineAvgTokensPerCall,
      tokensPerCallMultiplier,
      recentAvgInputTokensPerCall,
      recentAvgOutputTokensPerCall,
      baselineAvgInputTokensPerCall,
      baselineAvgOutputTokensPerCall,
      recentAvgCostPerConversationUsd,
      baselineAvgCostPerConversationUsd,
      costPerConversationMultiplier,
      recentAvgTokensPerConversation,
      baselineAvgTokensPerConversation,
      tokensPerConversationMultiplier,
      estimatedDailyCostIncreaseUsd,
      costIncreasePercent,
      severity,
    };
  }

  public static evaluateRows(input: {
    rows: ReadonlyArray<LlmCostSliceRow>;
    restrictedServiceIds?: ReadonlySet<string> | undefined;
    sensitivityMultiplier?: number | undefined;
    deploysByServiceId?: ReadonlyMap<string, LlmCostDeployContext> | undefined;
  }): Array<LlmCostRegressionFinding> {
    const restricted: ReadonlySet<string> =
      input.restrictedServiceIds || new Set<string>();
    const findings: Array<LlmCostRegressionFinding> = [];

    for (const row of input.rows) {
      const normalizedServiceId: string = row.serviceId.trim().toLowerCase();

      if (!normalizedServiceId || restricted.has(normalizedServiceId)) {
        continue;
      }

      const decision: LlmCostRegressionDecision =
        LlmCostRegressionDetector.evaluateCostRegression({
          recent: row.recent,
          baseline24h: row.baseline24h,
          baseline7d: row.baseline7d,
          sensitivityMultiplier: input.sensitivityMultiplier,
        });

      if (!decision.isRegression) {
        continue;
      }

      findings.push({
        row,
        decision,
        deploy: input.deploysByServiceId?.get(normalizedServiceId),
      });
    }

    findings.sort(
      (a: LlmCostRegressionFinding, b: LlmCostRegressionFinding): number => {
        const dailyA: number = a.decision.estimatedDailyCostIncreaseUsd ?? 0;
        const dailyB: number = b.decision.estimatedDailyCostIncreaseUsd ?? 0;

        if (dailyB !== dailyA) {
          return dailyB - dailyA;
        }

        if (b.decision.driverMultiplier !== a.decision.driverMultiplier) {
          return b.decision.driverMultiplier - a.decision.driverMultiplier;
        }

        if (b.row.recent.totalCostUsd !== a.row.recent.totalCostUsd) {
          return b.row.recent.totalCostUsd - a.row.recent.totalCostUsd;
        }

        return compareAscii(
          LlmCostRegressionDetector.buildFingerprint({
            serviceId: a.row.serviceId,
            model: a.row.model,
            operationName: a.row.operationName,
          }),
          LlmCostRegressionDetector.buildFingerprint({
            serviceId: b.row.serviceId,
            model: b.row.model,
            operationName: b.row.operationName,
          }),
        );
      },
    );

    return findings.slice(0, LLM_COST_MAX_INSIGHTS);
  }

  public static readSliceRow(raw: JSONObject): LlmCostSliceRow {
    return {
      serviceId: readStringValue(raw["serviceId"]),
      model: readStringValue(raw["model"]),
      operationName: readStringValue(raw["operationName"]),
      provider: readStringValue(raw["provider"]),
      recent: {
        callCount: toNonNegativeInt(raw["recentCallCount"]),
        conversationCount: toNonNegativeInt(raw["recentConversationCount"]),
        totalCostUsd: toNonNegativeFloat(raw["recentTotalCostUsd"]),
        totalTokens: toNonNegativeInt(raw["recentTotalTokens"]),
        inputTokens: toNonNegativeInt(raw["recentInputTokens"]),
        outputTokens: toNonNegativeInt(raw["recentOutputTokens"]),
      },
      baseline24h: {
        callCount: toNonNegativeInt(raw["baselineCallCount"]),
        conversationCount: toNonNegativeInt(raw["baselineConversationCount"]),
        totalCostUsd: toNonNegativeFloat(raw["baselineTotalCostUsd"]),
        totalTokens: toNonNegativeInt(raw["baselineTotalTokens"]),
        inputTokens: toNonNegativeInt(raw["baselineInputTokens"]),
        outputTokens: toNonNegativeInt(raw["baselineOutputTokens"]),
      },
    };
  }

  public static readBaselineRow(raw: JSONObject): LlmCostBaselineRow {
    return {
      serviceId: readStringValue(raw["serviceId"]),
      model: readStringValue(raw["model"]),
      operationName: readStringValue(raw["operationName"]),
      baseline: {
        callCount: toNonNegativeInt(raw["baselineCallCount"]),
        conversationCount: toNonNegativeInt(raw["baselineConversationCount"]),
        totalCostUsd: toNonNegativeFloat(raw["baselineTotalCostUsd"]),
        totalTokens: toNonNegativeInt(raw["baselineTotalTokens"]),
        inputTokens: toNonNegativeInt(raw["baselineInputTokens"]),
        outputTokens: toNonNegativeInt(raw["baselineOutputTokens"]),
      },
    };
  }

  /*
   * Stage 1 ClickHouse query: recent 1h + prior 24h baseline per
   * (service, model, operation), with LlmCountedCallsSql wrapper
   * deduplication so parent agent spans never double-count child calls.
   */
  public static buildRecentAnd24hStatement(data: {
    projectId: ObjectID;
    recentStart: Date;
    baselineStart: Date;
    now: Date;
    excludedServiceIds?: Array<ObjectID> | undefined;
  }): Statement {
    const scope: LlmCountedCallsScope = {
      projectId: data.projectId,
      startTime: data.baselineStart,
      endTime: data.now,
      excludedServiceIds: data.excludedServiceIds,
    };
    const statement: Statement = new Statement();

    statement.append(
      `SELECT serviceId, model, operationName, ` +
        `anyIf(provider, provider != '') AS provider, `,
    );

    statement.append(
      SQL`countIf(startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND isCountedCall) AS recentCallCount, `,
    );
    statement.append(
      SQL`uniqIf(conversationKey, startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND isCountedCall) AS recentConversationCount, `,
    );
    statement.append(
      SQL`sumIf(countedCost, startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }}) AS recentTotalCostUsd, `,
    );
    statement.append(
      SQL`sumIf(countedTotalTokens, startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }}) AS recentTotalTokens, `,
    );
    statement.append(
      SQL`sumIf(countedInputTokens, startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }}) AS recentInputTokens, `,
    );
    statement.append(
      SQL`sumIf(countedOutputTokens, startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }}) AS recentOutputTokens, `,
    );

    statement.append(
      SQL`countIf(startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND isCountedCall) AS baselineCallCount, `,
    );
    statement.append(
      SQL`uniqIf(conversationKey, startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND isCountedCall) AS baselineConversationCount, `,
    );
    statement.append(
      SQL`sumIf(countedCost, startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }}) AS baselineTotalCostUsd, `,
    );
    statement.append(
      SQL`sumIf(countedTotalTokens, startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }}) AS baselineTotalTokens, `,
    );
    statement.append(
      SQL`sumIf(countedInputTokens, startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }}) AS baselineInputTokens, `,
    );
    statement.append(
      SQL`sumIf(countedOutputTokens, startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }}) AS baselineOutputTokens `,
    );

    LlmCostRegressionDetector.appendCountedCallsSubquery(statement, {
      scope,
      startTime: data.baselineStart,
      endTime: data.now,
      excludedServiceIds: data.excludedServiceIds,
    });

    statement.append(
      ` GROUP BY serviceId, model, operationName` +
        ` HAVING recentCallCount >= ${LLM_COST_MIN_RECENT_CALLS} OR recentConversationCount >= ${LLM_COST_MIN_RECENT_CONVERSATIONS}` +
        ` ORDER BY recentTotalCostUsd DESC, recentTotalTokens DESC, serviceId ASC, model ASC, operationName ASC` +
        ` LIMIT ${LLM_COST_MAX_ROWS}`,
    );
    statement.append(QUERY_SETTINGS);

    return statement;
  }

  /*
   * Stage 1b ClickHouse query: prior 7-day baseline, run ONLY for services
   * that have credible recent traffic yet lacked enough prior-24h samples.
   */
  public static buildSevenDayBaselineStatement(data: {
    projectId: ObjectID;
    baselineStart: Date;
    baselineEnd: Date;
    serviceIds: Array<ObjectID>;
    excludedServiceIds?: Array<ObjectID> | undefined;
  }): Statement {
    const scope: LlmCountedCallsScope = {
      projectId: data.projectId,
      startTime: data.baselineStart,
      endTime: data.baselineEnd,
      serviceIds: data.serviceIds,
      excludedServiceIds: data.excludedServiceIds,
    };
    const statement: Statement = new Statement();

    statement.append(
      `SELECT serviceId, model, operationName, ` +
        `countIf(isCountedCall) AS baselineCallCount, ` +
        `uniqIf(conversationKey, isCountedCall) AS baselineConversationCount, ` +
        `sum(countedCost) AS baselineTotalCostUsd, ` +
        `sum(countedTotalTokens) AS baselineTotalTokens, ` +
        `sum(countedInputTokens) AS baselineInputTokens, ` +
        `sum(countedOutputTokens) AS baselineOutputTokens `,
    );

    LlmCostRegressionDetector.appendCountedCallsSubquery(statement, {
      scope,
      startTime: data.baselineStart,
      endTime: data.baselineEnd,
      serviceIds: data.serviceIds,
      excludedServiceIds: data.excludedServiceIds,
    });

    statement.append(
      ` GROUP BY serviceId, model, operationName` +
        ` HAVING baselineCallCount >= ${LLM_COST_MIN_BASELINE_CALLS} OR baselineConversationCount >= ${LLM_COST_MIN_BASELINE_CONVERSATIONS}` +
        ` LIMIT ${LLM_COST_MAX_ROWS}`,
    );
    statement.append(QUERY_SETTINGS);

    return statement;
  }

  private static appendCountedCallsSubquery(
    statement: Statement,
    data: {
      scope: LlmCountedCallsScope;
      startTime: Date;
      endTime: Date;
      serviceIds?: Array<ObjectID> | undefined;
      excludedServiceIds?: Array<ObjectID> | undefined;
    },
  ): void {
    statement.append(
      `FROM (SELECT toString(primaryEntityId) AS serviceId, ` +
        `if(ifNull(llmRequestModel, '') != '', llmRequestModel, ifNull(llmResponseModel, '')) AS model, ` +
        `ifNull(llmOperation, '') AS operationName, ` +
        `ifNull(llmSystem, '') AS provider, ` +
        `startTime, ${CONVERSATION_KEY_SQL} AS conversationKey, ` +
        `if(tokensCovered, 0, if(llmTotalTokens > 0, llmTotalTokens, llmInputTokens + llmOutputTokens)) AS countedTotalTokens, ` +
        `if(tokensCovered, 0, llmInputTokens) AS countedInputTokens, ` +
        `if(tokensCovered, 0, llmOutputTokens) AS countedOutputTokens, ` +
        `if(costCovered, 0, llmCost) AS countedCost, ` +
        `if(llmCallKind = '${LlmCallKind.Agent}' AND (tokensCovered = 1 OR costCovered = 1), 0, if(tokensCovered = 1 AND costCovered = 1, 0, 1)) AS isCountedCall ` +
        `FROM (SELECT primaryEntityId, llmRequestModel, llmResponseModel, llmOperation, llmSystem, startTime, traceId, llmConversationId, llmCallKind, llmInputTokens, llmOutputTokens, llmTotalTokens, llmCost, ` +
        `if(llmInputTokens > 0 OR llmOutputTokens > 0 OR llmTotalTokens > 0, `,
    );
    statement.append(
      LlmCountedCallsSql.buildCoveredCondition(
        data.scope,
        LlmCallFigure.Tokens,
      ),
    );
    statement.append(`, 0) AS tokensCovered, if(llmCost > 0, `);
    statement.append(
      LlmCountedCallsSql.buildCoveredCondition(data.scope, LlmCallFigure.Cost),
    );
    statement.append(`, 0) AS costCovered FROM ${TABLE_NAME}`);

    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.scope.projectId,
      }} AND isLlmSpan = 1 AND (llmCost > 0 OR llmTotalTokens > 0 OR llmInputTokens > 0 OR llmOutputTokens > 0) AND startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.startTime,
      }} AND startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.endTime,
      }} AND retentionDate >= now()`,
    );

    TelemetryReadScopeUtil.appendServiceFilter(statement, {
      serviceIds: data.serviceIds,
      excludedServiceIds: data.excludedServiceIds,
    });

    statement.append("))");
  }

  public static selectLatestDeploysByService(
    changes: ReadonlyArray<RecordedChange>,
  ): Map<string, LlmCostDeployContext> {
    const byService: Map<
      string,
      { timeMs: number; deploy: LlmCostDeployContext }
    > = new Map();

    for (const change of changes) {
      if (
        !change.serviceId ||
        OWN_CHANGE_SOURCES.includes(change.fields.source || "")
      ) {
        continue;
      }

      const serviceKey: string = change.serviceId.trim().toLowerCase();
      const timeMs: number = change.time.getTime();
      const existing:
        | { timeMs: number; deploy: LlmCostDeployContext }
        | undefined = byService.get(serviceKey);

      if (existing && existing.timeMs >= timeMs) {
        continue;
      }

      const safeVersion: string | undefined = change.fields.version
        ? LlmCostRegressionDetector.sanitizeLabel(change.fields.version, 60) ||
          undefined
        : undefined;
      const safeCommit: string | undefined = change.fields.commitSha
        ? shortCommitSha(change.fields.commitSha)
        : undefined;

      byService.set(serviceKey, {
        timeMs,
        deploy: {
          changeId: change.id,
          changeTime: change.time.toISOString(),
          version: safeVersion,
          commitSha: safeCommit,
        },
      });
    }

    const result: Map<string, LlmCostDeployContext> = new Map();

    for (const [serviceKey, entry] of byService.entries()) {
      result.set(serviceKey, entry.deploy);
    }

    return result;
  }

  public static buildCandidate(data: {
    finding: LlmCostRegressionFinding;
    serviceName: string | undefined;
    windowStart: Date;
    windowEnd: Date;
    baseline24hStart: Date;
    baseline7dStart: Date;
  }): InsightCandidate {
    const { finding } = data;
    const { row, decision, deploy } = finding;

    const serviceId: string = row.serviceId.trim();
    const safeServiceName: string | undefined =
      LlmCostRegressionDetector.sanitizeLabel(data.serviceName) || undefined;
    const safeModel: string | undefined =
      LlmCostRegressionDetector.sanitizeLabel(row.model) || undefined;
    const safeOperation: string | undefined =
      LlmCostRegressionDetector.sanitizeLabel(row.operationName) || undefined;
    const safeProvider: string | undefined =
      LlmCostRegressionDetector.sanitizeLabel(row.provider) || undefined;

    const serviceLabel: string = safeServiceName || serviceId;
    const subjectParts: Array<string> = [];
    if (safeModel) {
      subjectParts.push(safeModel);
    }
    if (safeOperation) {
      subjectParts.push(safeOperation);
    }
    const subjectLabel: string =
      subjectParts.length > 0 ? subjectParts.join(" ") : "LLM calls";

    const effectiveBaselineKind: LlmCostBaselineKind = deploy
      ? "post_deploy"
      : decision.baselineKind;
    const baselineStart: Date =
      decision.baselineKind === "prior_7d"
        ? data.baseline7dStart
        : data.baseline24hStart;
    const baselineWindowLabel: string =
      decision.baselineKind === "prior_7d"
        ? `prior ${LLM_COST_BASELINE_7D_WINDOW_DAYS}d`
        : `prior ${LLM_COST_BASELINE_24H_WINDOW_HOURS}h`;

    const driverLabel: string =
      decision.regressionDriver === "cost_per_call"
        ? "cost per call"
        : decision.regressionDriver === "cost_per_conversation"
          ? "cost per conversation"
          : decision.regressionDriver === "tokens_per_conversation"
            ? "tokens per conversation"
            : "tokens per call";

    const deploySuffix: string = deploy
      ? deploy.version
        ? ` after deploy ${deploy.version}`
        : " after a deploy"
      : "";

    const title: string = `AI ${driverLabel} jumped ${decision.driverMultiplier.toFixed(1)}x on ${subjectLabel} in ${serviceLabel}${deploySuffix}`;

    const detailLines: Array<string> = [
      "**AI cost / token regression detected**",
      "",
      `- Service: ${serviceLabel}`,
    ];

    if (safeModel) {
      detailLines.push(`- Model: \`${safeModel}\``);
    }
    if (safeOperation) {
      detailLines.push(`- Operation: \`${safeOperation}\``);
    }
    if (safeProvider) {
      detailLines.push(`- Provider: \`${safeProvider}\``);
    }

    detailLines.push(
      `- Regression driver: ${driverLabel} (${decision.driverMultiplier.toFixed(1)}x vs ${baselineWindowLabel} baseline)`,
      `- Avg cost per call: ${formatUsd(decision.recentAvgCostPerCallUsd)} vs ${formatUsd(decision.baselineAvgCostPerCallUsd)} (${decision.costPerCallMultiplier.toFixed(1)}x) across ${row.recent.callCount} recent calls (${decision.baseline.callCount} baseline)`,
      `- Avg tokens per call: ${decision.recentAvgTokensPerCall.toFixed(0)} (${decision.recentAvgInputTokensPerCall.toFixed(0)} in / ${decision.recentAvgOutputTokensPerCall.toFixed(0)} out) vs ${decision.baselineAvgTokensPerCall.toFixed(0)} baseline (${decision.tokensPerCallMultiplier.toFixed(1)}x)`,
    );

    if (
      decision.recentAvgCostPerConversationUsd !== undefined &&
      decision.baselineAvgCostPerConversationUsd !== undefined &&
      decision.costPerConversationMultiplier !== undefined
    ) {
      detailLines.push(
        `- Avg cost per conversation: ${formatUsd(decision.recentAvgCostPerConversationUsd)} vs ${formatUsd(decision.baselineAvgCostPerConversationUsd)} (${decision.costPerConversationMultiplier.toFixed(1)}x) across ${row.recent.conversationCount} recent conversations`,
      );
    }

    if (
      decision.recentAvgTokensPerConversation !== undefined &&
      decision.baselineAvgTokensPerConversation !== undefined &&
      decision.tokensPerConversationMultiplier !== undefined
    ) {
      detailLines.push(
        `- Avg tokens per conversation: ${decision.recentAvgTokensPerConversation.toFixed(0)} vs ${decision.baselineAvgTokensPerConversation.toFixed(0)} (${decision.tokensPerConversationMultiplier.toFixed(1)}x)`,
      );
    }

    if (row.recent.totalCostUsd > 0) {
      detailLines.push(
        `- Recent total spend (last ${LLM_COST_RECENT_WINDOW_HOURS}h): ${formatUsd(row.recent.totalCostUsd)}${
          decision.estimatedDailyCostIncreaseUsd !== undefined
            ? ` (est. +${formatUsd(decision.estimatedDailyCostIncreaseUsd)}/day above baseline)`
            : ""
        }`,
      );
    }

    if (deploy) {
      detailLines.push(
        `- Recent deploy: ${
          deploy.version
            ? `\`${deploy.version}\``
            : `change \`${deploy.changeId}\``
        }${deploy.commitSha ? ` (commit \`${deploy.commitSha}\`)` : ""} at ${deploy.changeTime}`,
      );
    }

    const evidence: LlmCostRegressionInsightEvidence = {
      serviceId: serviceId || undefined,
      serviceName: safeServiceName,
      model: safeModel,
      operationName: safeOperation,
      provider: safeProvider,
      regressionDriver: decision.regressionDriver || "cost_per_call",
      baselineKind: effectiveBaselineKind,
      windowStartTime: data.windowStart.toISOString(),
      windowEndTime: data.windowEnd.toISOString(),
      baselineStartTime: baselineStart.toISOString(),
      baselineEndTime: data.windowStart.toISOString(),
      recentCallCount: row.recent.callCount,
      baselineCallCount: decision.baseline.callCount,
      ...(row.recent.conversationCount > 0
        ? { recentConversationCount: row.recent.conversationCount }
        : {}),
      ...(decision.baseline.conversationCount > 0
        ? { baselineConversationCount: decision.baseline.conversationCount }
        : {}),
      recentTotalCostUsd: roundTo(row.recent.totalCostUsd, 6),
      baselineTotalCostUsd: roundTo(decision.baseline.totalCostUsd, 6),
      recentAvgCostPerCallUsd: decision.recentAvgCostPerCallUsd,
      baselineAvgCostPerCallUsd: decision.baselineAvgCostPerCallUsd,
      costPerCallMultiplier: decision.costPerCallMultiplier,
      recentAvgTokensPerCall: decision.recentAvgTokensPerCall,
      baselineAvgTokensPerCall: decision.baselineAvgTokensPerCall,
      tokensPerCallMultiplier: decision.tokensPerCallMultiplier,
      recentAvgInputTokensPerCall: decision.recentAvgInputTokensPerCall,
      recentAvgOutputTokensPerCall: decision.recentAvgOutputTokensPerCall,
      baselineAvgInputTokensPerCall: decision.baselineAvgInputTokensPerCall,
      baselineAvgOutputTokensPerCall: decision.baselineAvgOutputTokensPerCall,
      ...(decision.recentAvgCostPerConversationUsd !== undefined
        ? {
            recentAvgCostPerConversationUsd:
              decision.recentAvgCostPerConversationUsd,
            baselineAvgCostPerConversationUsd:
              decision.baselineAvgCostPerConversationUsd,
            costPerConversationMultiplier:
              decision.costPerConversationMultiplier,
          }
        : {}),
      ...(decision.recentAvgTokensPerConversation !== undefined
        ? {
            recentAvgTokensPerConversation:
              decision.recentAvgTokensPerConversation,
            baselineAvgTokensPerConversation:
              decision.baselineAvgTokensPerConversation,
            tokensPerConversationMultiplier:
              decision.tokensPerConversationMultiplier,
          }
        : {}),
      ...(decision.estimatedDailyCostIncreaseUsd !== undefined
        ? {
            estimatedDailyCostIncreaseUsd:
              decision.estimatedDailyCostIncreaseUsd,
          }
        : {}),
      ...(decision.costIncreasePercent !== undefined
        ? { costIncreasePercent: decision.costIncreasePercent }
        : {}),
      ...(deploy
        ? {
            deployChangeId: deploy.changeId,
            ...(deploy.version ? { deployVersion: deploy.version } : {}),
            ...(deploy.commitSha ? { deployCommitSha: deploy.commitSha } : {}),
            deployTime: deploy.changeTime,
          }
        : {}),
    };

    return {
      insightType: AIInsightType.LlmCostRegression,
      fingerprint: LlmCostRegressionDetector.buildFingerprint({
        serviceId,
        model: safeModel,
        operationName: safeOperation,
      }),
      title,
      detailMarkdown: detailLines.join("\n"),
      severity: decision.severity,
      serviceName: safeServiceName,
      telemetryServiceId: ObjectID.isValidUUID(serviceId)
        ? new ObjectID(serviceId)
        : undefined,
      evidence: {
        llmCostRegression: evidence,
      },
    };
  }

  public async detect(
    context: InsightScanContext,
  ): Promise<Array<InsightCandidate>> {
    /*
     * Fail-closed privacy check: leave restricted company AI tool services
     * (Claude Enterprise, Microsoft 365 Copilot) out before any span read.
     */
    const restrictedServiceList: Array<string> =
      await LlmConversationPrivacy.getRestrictedServiceIds(context.projectId);
    const restrictedServiceIds: Set<string> = new Set<string>(
      restrictedServiceList.map((id: string): string => {
        return id.trim().toLowerCase();
      }),
    );
    const excludedServiceIds: Array<ObjectID> = toExcludedObjectIds(
      restrictedServiceList,
    );

    const recentWindowStart: Date = OneUptimeDate.addRemoveHours(
      context.now,
      -1 * LLM_COST_RECENT_WINDOW_HOURS,
    );
    const baseline24hStart: Date = OneUptimeDate.addRemoveHours(
      recentWindowStart,
      -1 * LLM_COST_BASELINE_24H_WINDOW_HOURS,
    );
    const baseline7dStart: Date = OneUptimeDate.addRemoveDurationInDays(
      recentWindowStart,
      -1 * LLM_COST_BASELINE_7D_WINDOW_DAYS,
    );

    // Stage 1: recent 1h vs prior 24h baseline (single ClickHouse pass).
    const stage1Statement: Statement =
      LlmCostRegressionDetector.buildRecentAnd24hStatement({
        projectId: context.projectId,
        recentStart: recentWindowStart,
        baselineStart: baseline24hStart,
        now: context.now,
        excludedServiceIds,
      });

    const stage1Result: Results =
      await SpanService.executeQuery(stage1Statement);
    const stage1Response: DbJSONResponse = await stage1Result.json<{
      data?: Array<JSONObject>;
    }>();
    const rawStage1Rows: Array<JSONObject> = (stage1Response.data ||
      []) as Array<JSONObject>;

    if (rawStage1Rows.length === 0) {
      return [];
    }

    let sliceRows: Array<LlmCostSliceRow> = rawStage1Rows
      .map(LlmCostRegressionDetector.readSliceRow)
      .filter((row: LlmCostSliceRow): boolean => {
        const key: string = row.serviceId.trim().toLowerCase();
        return Boolean(key) && !restrictedServiceIds.has(key);
      });

    if (sliceRows.length === 0) {
      return [];
    }

    // Stage 1b: 7-day baseline fallback ONLY for services needing more baseline samples.
    const fallbackServiceIds: Array<ObjectID> = [];
    const seenFallbackIds: Set<string> = new Set<string>();

    for (const row of sliceRows) {
      if (!LlmCostRegressionDetector.needsSevenDayBaseline(row)) {
        continue;
      }

      const normalized: string = row.serviceId.trim().toLowerCase();

      if (
        !seenFallbackIds.has(normalized) &&
        ObjectID.isValidUUID(row.serviceId) &&
        fallbackServiceIds.length < LLM_COST_MAX_7D_FALLBACK_SERVICES
      ) {
        seenFallbackIds.add(normalized);
        fallbackServiceIds.push(new ObjectID(row.serviceId));
      }
    }

    if (fallbackServiceIds.length > 0) {
      try {
        const baseline7dStatement: Statement =
          LlmCostRegressionDetector.buildSevenDayBaselineStatement({
            projectId: context.projectId,
            baselineStart: baseline7dStart,
            baselineEnd: recentWindowStart,
            serviceIds: fallbackServiceIds,
            excludedServiceIds,
          });
        const baseline7dResult: Results =
          await SpanService.executeQuery(baseline7dStatement);
        const baseline7dResponse: DbJSONResponse = await baseline7dResult.json<{
          data?: Array<JSONObject>;
        }>();
        const baseline7dRows: Array<LlmCostBaselineRow> = (
          (baseline7dResponse.data || []) as Array<JSONObject>
        ).map(LlmCostRegressionDetector.readBaselineRow);

        sliceRows = LlmCostRegressionDetector.attachSevenDayBaselines(
          sliceRows,
          baseline7dRows,
        );
      } catch (error) {
        logger.debug(
          `LlmCostRegressionDetector: could not read 7d fallback baseline for project ${context.projectId.toString()}: ${error}`,
        );
      }
    }

    const preliminaryFindings: Array<LlmCostRegressionFinding> =
      LlmCostRegressionDetector.evaluateRows({
        rows: sliceRows,
        restrictedServiceIds,
        sensitivityMultiplier: context.sensitivityMultiplier,
      });

    if (preliminaryFindings.length === 0) {
      return [];
    }

    const affectedServiceIds: Array<string> = preliminaryFindings.map(
      (finding: LlmCostRegressionFinding): string => {
        return finding.row.serviceId;
      },
    );

    const [serviceNames, deploysByServiceId]: [
      Dictionary<string>,
      Map<string, LlmCostDeployContext>,
    ] = await Promise.all([
      this.readServiceNames(context.projectId, affectedServiceIds),
      this.readRecentDeploys({
        projectId: context.projectId,
        serviceIds: affectedServiceIds,
        now: context.now,
      }),
    ]);

    return preliminaryFindings.map(
      (finding: LlmCostRegressionFinding): InsightCandidate => {
        const serviceKey: string = finding.row.serviceId.trim().toLowerCase();
        const enrichedFinding: LlmCostRegressionFinding = {
          ...finding,
          deploy: deploysByServiceId.get(serviceKey) || finding.deploy,
        };

        return LlmCostRegressionDetector.buildCandidate({
          finding: enrichedFinding,
          serviceName: serviceNames[serviceKey],
          windowStart: recentWindowStart,
          windowEnd: context.now,
          baseline24hStart,
          baseline7dStart,
        });
      },
    );
  }

  private async readRecentDeploys(data: {
    projectId: ObjectID;
    serviceIds: Array<string>;
    now: Date;
  }): Promise<Map<string, LlmCostDeployContext>> {
    const validIds: Set<string> = new Set<string>();

    for (const id of data.serviceIds) {
      const normalized: string = id.trim().toLowerCase();
      if (normalized && ObjectID.isValidUUID(id)) {
        validIds.add(normalized);
      }
    }

    if (validIds.size === 0) {
      return new Map<string, LlmCostDeployContext>();
    }

    try {
      const deployWindowStart: Date = OneUptimeDate.addRemoveHours(
        data.now,
        -1 * LLM_COST_DEPLOY_LOOKBACK_HOURS,
      );

      const rows: Array<ChangeEvent> = await ChangeEventService.findBy({
        query: {
          projectId: data.projectId,
          time: new InBetween(deployWindowStart, data.now),
        } as never,
        select: {
          _id: true,
          time: true,
          eventType: true,
          title: true,
          primaryEntityId: true,
          attributes: true,
        } as never,
        sort: { time: SortOrder.Descending } as never,
        limit: LLM_COST_MAX_CHANGES_READ,
        skip: 0,
        props: { isRoot: true },
      });

      const recorded: Array<RecordedChange> = rows
        .map(toRecordedChange)
        .filter((change: RecordedChange | null): change is RecordedChange => {
          return (
            change !== null &&
            Boolean(change.serviceId) &&
            validIds.has(change.serviceId!.trim().toLowerCase())
          );
        });

      return LlmCostRegressionDetector.selectLatestDeploysByService(recorded);
    } catch (error) {
      logger.debug(
        `LlmCostRegressionDetector: could not read recent deploys for project ${data.projectId.toString()}: ${error}`,
      );
      return new Map<string, LlmCostDeployContext>();
    }
  }

  private async readServiceNames(
    projectId: ObjectID,
    serviceIds: Array<string>,
  ): Promise<Dictionary<string>> {
    const uniqueIds: Array<ObjectID> = [];
    const seen: Set<string> = new Set<string>();

    for (const rawId of serviceIds) {
      const normalized: string = rawId.trim().toLowerCase();

      if (normalized && !seen.has(normalized) && ObjectID.isValidUUID(rawId)) {
        seen.add(normalized);
        uniqueIds.push(new ObjectID(rawId));
      }
    }

    const names: Dictionary<string> = {};

    if (uniqueIds.length === 0) {
      return names;
    }

    try {
      const services: Array<Service> = await ServiceService.findBy({
        query: {
          projectId,
          _id: QueryHelper.any(uniqueIds),
        } as never,
        select: { _id: true, name: true },
        limit: uniqueIds.length,
        skip: 0,
        props: { isRoot: true },
      });

      for (const service of services) {
        if (service._id && service.name) {
          names[service._id.toString().toLowerCase()] = service.name;
        }
      }
    } catch (error) {
      logger.debug(
        `LlmCostRegressionDetector: could not resolve service names for project ${projectId.toString()}: ${error}`,
      );
    }

    return names;
  }
}
