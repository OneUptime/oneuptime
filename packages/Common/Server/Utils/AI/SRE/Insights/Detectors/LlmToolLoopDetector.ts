import crypto from "crypto";
import Service from "../../../../../../Models/DatabaseModels/Service";
import {
  LlmLoopedToolEvidence,
  LlmToolLoopInsightEvidence,
} from "../../../../../../Types/AI/AIInsightEvidence";
import AIInsightSeverity from "../../../../../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../../../../../Types/AI/AIInsightType";
import AnalyticsTableName from "../../../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../../../../Types/AnalyticsDatabase/TableColumnType";
import OneUptimeDate from "../../../../../../Types/Date";
import Dictionary from "../../../../../../Types/Dictionary";
import { JSONObject } from "../../../../../../Types/JSON";
import ObjectID from "../../../../../../Types/ObjectID";
import { LlmCallKind } from "../../../../../../Types/Telemetry/LlmCallKind";
import { LlmConversationKeyUtil } from "../../../../../../Types/Telemetry/LlmConversationApi";
import { LlmToolCallArgumentsAttributeKeys } from "../../../../../../Types/Telemetry/LlmConventions";
import {
  DbJSONResponse,
  Results,
} from "../../../../../Services/AnalyticsDatabaseService";
import { IS_ANSWER_SQL } from "../../../../../Services/LlmConversationService";
import ServiceService from "../../../../../Services/ServiceService";
import SpanService from "../../../../../Services/SpanService";
import QueryHelper from "../../../../../Types/Database/QueryHelper";
import { getQuerySettings } from "../../../../AnalyticsDatabase/QuerySettingsHelper";
import { SQL, Statement } from "../../../../AnalyticsDatabase/Statement";
import LlmConversationPrivacy from "../../../../LlmObservability/LlmConversationPrivacy";
import logger from "../../../../Logger";
import TelemetryReadScopeUtil from "../../../../Telemetry/TelemetryReadScope";
import { untrustedLine } from "../../UntrustedText";
import {
  InsightCandidate,
  InsightDetector,
  InsightScanContext,
} from "../Types";

/*
 * LlmToolLoopDetector — deterministic sensor over OpenTelemetry gen_ai.*
 * spans that flags runaway AI agent loops via two signals:
 *
 *   1. Repeated identical tool calls: >= 4 identical consecutive/repeated
 *      tool calls within a single conversation. Tool arguments are hashed
 *      inside ClickHouse (cityHash64) so raw arguments NEVER leave the
 *      analytics store or appear in any insight field.
 *   2. Excessive turns-per-conversation spike: a service/agent whose recent
 *      average LLM turns per conversation jumps >= 2x its prior 24h baseline
 *      AND reaches >= 8 average turns, subject to minimum conversation floors.
 *
 * Strictly zero-LLM and privacy-preserving:
 *   - Enforces LlmConversationPrivacy.getRestrictedServiceIds (fails closed).
 *   - Never reads or emits raw prompts, completions, raw tool arguments,
 *     conversation titles, conversation IDs, or end-user PII.
 */

export const LLM_TOOL_LOOP_RECENT_WINDOW_HOURS: number = 1;
export const LLM_TOOL_LOOP_BASELINE_WINDOW_HOURS: number = 24;
export const LLM_TOOL_LOOP_MIN_REPEATED_CALLS: number = 4;
export const LLM_TOOL_LOOP_MIN_TURNS_SPIKE_MULTIPLIER: number = 2;
export const LLM_TOOL_LOOP_MIN_RECENT_AVG_TURNS: number = 8;
export const LLM_TOOL_LOOP_MIN_RECENT_CONVERSATIONS: number = 5;
export const LLM_TOOL_LOOP_MIN_BASELINE_CONVERSATIONS: number = 10;
export const LLM_TOOL_LOOP_HIGH_SEVERITY_REPEATS: number = 8;
export const LLM_TOOL_LOOP_HIGH_SEVERITY_CONVERSATIONS: number = 5;
export const LLM_TOOL_LOOP_HIGH_SEVERITY_TURNS_MULTIPLIER: number = 4;
export const LLM_TOOL_LOOP_HIGH_SEVERITY_AVG_TURNS: number = 16;
export const LLM_TOOL_LOOP_MAX_INSIGHTS: number = 5;
export const LLM_TOOL_LOOP_MAX_CONVERSATION_ROWS: number = 500;
export const LLM_TOOL_LOOP_MAX_CALLS_PER_CONVERSATION: number = 200;
export const LLM_TOOL_LOOP_MAX_TOP_TOOLS: number = 5;

const TABLE_NAME: string = AnalyticsTableName.Span;

const CONVERSATION_KEY_SQL: string = `if(llmConversationId != '', concat('${LlmConversationKeyUtil.CONVERSATION_PREFIX}', llmConversationId), concat('${LlmConversationKeyUtil.REQUEST_PREFIX}', lower(traceId)))`;

const QUERY_SETTINGS: string = getQuerySettings({
  maxExecutionTimeInSeconds: 30,
  timeoutOverflowMode: "throw",
  boundScanMemory: true,
});

const MAX_LABEL_LENGTH: number = 120;
const MAX_FINGERPRINT_PART_LENGTH: number = 80;
const HEX_DIGEST_REGEX: RegExp = /^[0-9a-f]{8,64}$/;
const HEX_TRACE_ID_REGEX: RegExp = /^[0-9a-f]{16,64}$/;

export interface LlmToolCallObservation {
  toolName: string;
  // Privacy-safe hex digest (e.g. from ClickHouse cityHash64 or hashToolCallSignature).
  signatureHash?: string | undefined;
  // True when tool arguments were present on the span and included in signatureHash.
  hasArguments?: boolean | undefined;
  startTimeUnixNano?: number | undefined;
}

export interface LlmConversationToolSequenceRow {
  serviceId: string;
  // Used strictly for grouping/counting in memory; never persisted in insights.
  conversationKey: string;
  agentName: string;
  model: string;
  provider: string;
  sampleTraceId: string;
  calls: Array<LlmToolCallObservation>;
}

export interface LlmServiceTurnsRow {
  serviceId: string;
  agentName: string;
  model: string;
  provider: string;
  recentConversationCount: number;
  recentAvgTurns: number;
  recentMaxTurns: number;
  baselineConversationCount: number;
  baselineAvgTurns: number;
  sampleTraceId: string;
}

export interface ConversationToolLoopMatch {
  toolName: string;
  signatureHash: string | undefined;
  hasArguments: boolean;
  maxConsecutiveRepeats: number;
  totalRepeats: number;
}

export interface LlmTurnsSpikeDecision {
  isSpike: boolean;
  turnsMultiplier: number;
  recentAvgTurns: number;
  baselineAvgTurns: number;
}

export interface LlmToolLoopFinding {
  serviceId: string;
  agentName: string;
  model: string;
  provider: string;
  detectionMode: "repeated_tool_call" | "turns_spike" | "both";
  primaryTool?: LlmLoopedToolEvidence | undefined;
  topLoopedTools: Array<LlmLoopedToolEvidence>;
  turnsRow?: LlmServiceTurnsRow | undefined;
  turnsDecision?: LlmTurnsSpikeDecision | undefined;
  sampleTraceId?: string | undefined;
  severity: AIInsightSeverity;
}

function roundTo2(value: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }

  return Math.round(value * 100) / 100;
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

function normalizeSensitivity(value: number | undefined): number {
  return value !== undefined && Number.isFinite(value) && value > 1 ? value : 1;
}

export default class LlmToolLoopDetector implements InsightDetector {
  public insightType: AIInsightType = AIInsightType.LlmToolLoop;

  public static sanitizeLabel(
    value: string | undefined | null,
    maxLength: number = MAX_LABEL_LENGTH,
  ): string {
    if (!value) {
      return "";
    }

    return untrustedLine(value, maxLength).replace(/`/g, "'");
  }

  public static sanitizeTraceId(
    value: string | undefined | null,
  ): string | undefined {
    if (!value) {
      return undefined;
    }

    const normalized: string = value.trim().toLowerCase();

    return HEX_TRACE_ID_REGEX.test(normalized) ? normalized : undefined;
  }

  /*
   * Compute a privacy-safe irreversible signature hash for a tool invocation.
   * Never returns any substring of rawArguments.
   */
  public static hashToolCallSignature(
    toolName: string,
    rawArguments?: string | undefined,
  ): string {
    const normalizedTool: string = toolName.trim().toLowerCase();
    const normalizedArgs: string = (rawArguments || "")
      .replace(/\s+/g, " ")
      .trim();
    const digest: string = crypto
      .createHash("sha256")
      .update(`${normalizedTool}\u0000${normalizedArgs}`)
      .digest("hex")
      .slice(0, 16);

    return `sig:${digest}`;
  }

  public static sanitizeSignatureHash(
    raw: string | undefined | null,
  ): string | undefined {
    if (!raw) {
      return undefined;
    }

    const trimmed: string = raw.trim().toLowerCase();
    const stripped: string = trimmed.startsWith("sig:")
      ? trimmed.slice(4)
      : trimmed;

    return HEX_DIGEST_REGEX.test(stripped)
      ? `sig:${stripped.slice(0, 16)}`
      : undefined;
  }

  public static normalizeFingerprintPart(
    value: string | undefined | null,
  ): string {
    const sanitized: string = LlmToolLoopDetector.sanitizeLabel(
      value,
      MAX_FINGERPRINT_PART_LENGTH,
    )
      .toLowerCase()
      .replace(/[^a-z0-9._:/-]+/g, "-")
      .replace(/^-+|-+$/g, "");

    return sanitized || "default";
  }

  public static buildFingerprint(input: {
    serviceId: string;
    agentName?: string | undefined;
    toolName?: string | undefined;
  }): string {
    const serviceKey: string = input.serviceId.trim().toLowerCase();
    const agentKey: string = LlmToolLoopDetector.normalizeFingerprintPart(
      input.agentName,
    );

    if (input.toolName && input.toolName.trim()) {
      const toolKey: string = LlmToolLoopDetector.normalizeFingerprintPart(
        input.toolName,
      );
      return `llm-tool-loop:${serviceKey}:${agentKey}:tool:${toolKey}`;
    }

    return `llm-tool-loop:${serviceKey}:${agentKey}:turns-spike`;
  }

  public static getEffectiveMinRepeats(
    sensitivityMultiplier?: number | undefined,
  ): number {
    return Math.ceil(
      LLM_TOOL_LOOP_MIN_REPEATED_CALLS *
        normalizeSensitivity(sensitivityMultiplier),
    );
  }

  /*
   * Pure per-conversation tool-sequence analyzer.
   *
   * - Sorts tool calls by startTimeUnixNano (preserving original order on ties).
   * - Counts both longest consecutive streak AND total occurrences per
   *   (toolName, signatureHash).
   * - When arguments were captured (hasArguments = true), flags either
   *   >= minRepeats consecutive OR >= minRepeats total identical calls in the
   *   conversation (catching alternating retry loops).
   * - When arguments were NOT captured (hasArguments = false), requires
   *   >= minRepeats consecutive calls to the same tool so ordinary interleaved
   *   tool use does not false-alarm.
   */
  public static analyzeConversationToolSequence(input: {
    calls: ReadonlyArray<LlmToolCallObservation>;
    minRepeats?: number | undefined;
  }): Array<ConversationToolLoopMatch> {
    const minRepeats: number = Math.max(
      2,
      Math.floor(input.minRepeats ?? LLM_TOOL_LOOP_MIN_REPEATED_CALLS),
    );

    if (input.calls.length < minRepeats) {
      return [];
    }

    interface IndexedToolCall {
      index: number;
      toolName: string;
      normalizedTool: string;
      signatureHash: string | undefined;
      hasArguments: boolean;
      startTimeUnixNano: number;
      key: string;
    }

    const indexed: Array<IndexedToolCall> = [];

    for (let i: number = 0; i < input.calls.length; i++) {
      const call: LlmToolCallObservation = input.calls[i]!;
      const toolName: string = LlmToolLoopDetector.sanitizeLabel(call.toolName);

      if (!toolName) {
        continue;
      }

      const normalizedTool: string = toolName.toLowerCase();
      const signatureHash: string | undefined =
        LlmToolLoopDetector.sanitizeSignatureHash(call.signatureHash);
      const hasArguments: boolean = Boolean(call.hasArguments && signatureHash);
      const key: string = `${normalizedTool}\u0000${hasArguments ? signatureHash! : ""}`;

      indexed.push({
        index: i,
        toolName,
        normalizedTool,
        signatureHash: hasArguments ? signatureHash : undefined,
        hasArguments,
        startTimeUnixNano: toNonNegativeFloat(call.startTimeUnixNano),
        key,
      });
    }

    if (indexed.length < minRepeats) {
      return [];
    }

    indexed.sort((a: IndexedToolCall, b: IndexedToolCall): number => {
      if (a.startTimeUnixNano !== b.startTimeUnixNano) {
        return a.startTimeUnixNano - b.startTimeUnixNano;
      }

      return a.index - b.index;
    });

    interface KeyStats {
      toolName: string;
      signatureHash: string | undefined;
      hasArguments: boolean;
      maxConsecutiveRepeats: number;
      totalRepeats: number;
    }

    const statsByKey: Map<string, KeyStats> = new Map<string, KeyStats>();
    let previousKey: string | null = null;
    let currentStreak: number = 0;

    for (const item of indexed) {
      if (item.key === previousKey) {
        currentStreak++;
      } else {
        previousKey = item.key;
        currentStreak = 1;
      }

      const existing: KeyStats | undefined = statsByKey.get(item.key);

      if (existing) {
        existing.totalRepeats++;
        if (currentStreak > existing.maxConsecutiveRepeats) {
          existing.maxConsecutiveRepeats = currentStreak;
        }
      } else {
        statsByKey.set(item.key, {
          toolName: item.toolName,
          signatureHash: item.signatureHash,
          hasArguments: item.hasArguments,
          maxConsecutiveRepeats: currentStreak,
          totalRepeats: 1,
        });
      }
    }

    const matches: Array<ConversationToolLoopMatch> = [];

    for (const stats of statsByKey.values()) {
      const triggered: boolean =
        stats.maxConsecutiveRepeats >= minRepeats ||
        (stats.hasArguments && stats.totalRepeats >= minRepeats);

      if (triggered) {
        matches.push({
          toolName: stats.toolName,
          signatureHash: stats.signatureHash,
          hasArguments: stats.hasArguments,
          maxConsecutiveRepeats: stats.maxConsecutiveRepeats,
          totalRepeats: stats.totalRepeats,
        });
      }
    }

    matches.sort(
      (a: ConversationToolLoopMatch, b: ConversationToolLoopMatch): number => {
        if (b.maxConsecutiveRepeats !== a.maxConsecutiveRepeats) {
          return b.maxConsecutiveRepeats - a.maxConsecutiveRepeats;
        }

        if (b.totalRepeats !== a.totalRepeats) {
          return b.totalRepeats - a.totalRepeats;
        }

        return compareAscii(a.toolName.toLowerCase(), b.toolName.toLowerCase());
      },
    );

    return matches;
  }

  public static evaluateTurnsSpike(input: {
    recentConversationCount: number;
    recentAvgTurns: number;
    baselineConversationCount: number;
    baselineAvgTurns: number;
    sensitivityMultiplier?: number | undefined;
  }): LlmTurnsSpikeDecision {
    const effectiveSensitivity: number = normalizeSensitivity(
      input.sensitivityMultiplier,
    );
    const recentConversations: number = toNonNegativeInt(
      input.recentConversationCount,
    );
    const baselineConversations: number = toNonNegativeInt(
      input.baselineConversationCount,
    );
    const recentAvgTurns: number = roundTo2(
      toNonNegativeFloat(input.recentAvgTurns),
    );
    const baselineAvgTurns: number = roundTo2(
      toNonNegativeFloat(input.baselineAvgTurns),
    );

    const turnsMultiplier: number =
      baselineAvgTurns > 0 ? roundTo2(recentAvgTurns / baselineAvgTurns) : 0;

    const minMultiplier: number =
      LLM_TOOL_LOOP_MIN_TURNS_SPIKE_MULTIPLIER * effectiveSensitivity;

    const isSpike: boolean =
      recentConversations >= LLM_TOOL_LOOP_MIN_RECENT_CONVERSATIONS &&
      baselineConversations >= LLM_TOOL_LOOP_MIN_BASELINE_CONVERSATIONS &&
      baselineAvgTurns > 0 &&
      recentAvgTurns >= LLM_TOOL_LOOP_MIN_RECENT_AVG_TURNS &&
      turnsMultiplier >= minMultiplier;

    return {
      isSpike,
      turnsMultiplier,
      recentAvgTurns,
      baselineAvgTurns,
    };
  }

  public static computeSeverity(input: {
    detectionMode: "repeated_tool_call" | "turns_spike" | "both";
    primaryTool?: LlmLoopedToolEvidence | undefined;
    turnsDecision?: LlmTurnsSpikeDecision | undefined;
  }): AIInsightSeverity {
    if (input.detectionMode === "both") {
      return AIInsightSeverity.High;
    }

    if (
      input.primaryTool &&
      (input.primaryTool.maxConsecutiveRepeats >=
        LLM_TOOL_LOOP_HIGH_SEVERITY_REPEATS ||
        input.primaryTool.maxRepeatedCallsInConversation >=
          LLM_TOOL_LOOP_HIGH_SEVERITY_REPEATS ||
        input.primaryTool.affectedConversationCount >=
          LLM_TOOL_LOOP_HIGH_SEVERITY_CONVERSATIONS)
    ) {
      return AIInsightSeverity.High;
    }

    if (
      input.turnsDecision &&
      (input.turnsDecision.turnsMultiplier >=
        LLM_TOOL_LOOP_HIGH_SEVERITY_TURNS_MULTIPLIER ||
        input.turnsDecision.recentAvgTurns >=
          LLM_TOOL_LOOP_HIGH_SEVERITY_AVG_TURNS)
    ) {
      return AIInsightSeverity.High;
    }

    return AIInsightSeverity.Medium;
  }

  public static evaluateDetectorData(input: {
    conversationRows: ReadonlyArray<LlmConversationToolSequenceRow>;
    turnsRows: ReadonlyArray<LlmServiceTurnsRow>;
    restrictedServiceIds?: ReadonlySet<string> | undefined;
    sensitivityMultiplier?: number | undefined;
  }): Array<LlmToolLoopFinding> {
    const restricted: ReadonlySet<string> =
      input.restrictedServiceIds || new Set<string>();
    const minRepeats: number = LlmToolLoopDetector.getEffectiveMinRepeats(
      input.sensitivityMultiplier,
    );

    interface ToolAggregate {
      toolName: string;
      signatureHash: string | undefined;
      maxConsecutiveRepeats: number;
      maxRepeatedCallsInConversation: number;
      conversationKeys: Set<string>;
      totalLoopToolCalls: number;
      sampleTraceId: string | undefined;
      model: string;
      provider: string;
    }

    interface ScopeAggregate {
      serviceId: string;
      agentName: string;
      model: string;
      provider: string;
      toolsByKey: Map<string, ToolAggregate>;
      sampleTraceId: string | undefined;
    }

    const scopesByKey: Map<string, ScopeAggregate> = new Map<
      string,
      ScopeAggregate
    >();

    for (const row of input.conversationRows) {
      const normalizedServiceId: string = row.serviceId.trim().toLowerCase();

      if (!normalizedServiceId || restricted.has(normalizedServiceId)) {
        continue;
      }

      const matches: Array<ConversationToolLoopMatch> =
        LlmToolLoopDetector.analyzeConversationToolSequence({
          calls: row.calls,
          minRepeats,
        });

      if (matches.length === 0) {
        continue;
      }

      const safeAgent: string = LlmToolLoopDetector.sanitizeLabel(
        row.agentName,
      );
      const scopeKey: string = `${normalizedServiceId}\u0000${safeAgent.toLowerCase()}`;
      let scope: ScopeAggregate | undefined = scopesByKey.get(scopeKey);

      if (!scope) {
        scope = {
          serviceId: row.serviceId.trim(),
          agentName: safeAgent,
          model: LlmToolLoopDetector.sanitizeLabel(row.model),
          provider: LlmToolLoopDetector.sanitizeLabel(row.provider),
          toolsByKey: new Map<string, ToolAggregate>(),
          sampleTraceId: LlmToolLoopDetector.sanitizeTraceId(row.sampleTraceId),
        };
        scopesByKey.set(scopeKey, scope);
      } else {
        if (!scope.model && row.model) {
          scope.model = LlmToolLoopDetector.sanitizeLabel(row.model);
        }
        if (!scope.provider && row.provider) {
          scope.provider = LlmToolLoopDetector.sanitizeLabel(row.provider);
        }
        if (!scope.sampleTraceId && row.sampleTraceId) {
          scope.sampleTraceId = LlmToolLoopDetector.sanitizeTraceId(
            row.sampleTraceId,
          );
        }
      }

      const convId: string =
        row.conversationKey ||
        row.sampleTraceId ||
        `conv-${scope.toolsByKey.size}`;

      for (const match of matches) {
        const toolKey: string = match.toolName.toLowerCase();
        const existing: ToolAggregate | undefined =
          scope.toolsByKey.get(toolKey);
        const traceId: string | undefined = LlmToolLoopDetector.sanitizeTraceId(
          row.sampleTraceId,
        );

        if (existing) {
          if (match.maxConsecutiveRepeats > existing.maxConsecutiveRepeats) {
            existing.maxConsecutiveRepeats = match.maxConsecutiveRepeats;
            if (match.signatureHash) {
              existing.signatureHash = match.signatureHash;
            }
            if (traceId) {
              existing.sampleTraceId = traceId;
            }
          }

          if (match.totalRepeats > existing.maxRepeatedCallsInConversation) {
            existing.maxRepeatedCallsInConversation = match.totalRepeats;
            if (!existing.signatureHash && match.signatureHash) {
              existing.signatureHash = match.signatureHash;
            }
          }

          existing.conversationKeys.add(convId);
          existing.totalLoopToolCalls += match.totalRepeats;
        } else {
          scope.toolsByKey.set(toolKey, {
            toolName: match.toolName,
            signatureHash: match.signatureHash,
            maxConsecutiveRepeats: match.maxConsecutiveRepeats,
            maxRepeatedCallsInConversation: match.totalRepeats,
            conversationKeys: new Set<string>([convId]),
            totalLoopToolCalls: match.totalRepeats,
            sampleTraceId: traceId,
            model: LlmToolLoopDetector.sanitizeLabel(row.model),
            provider: LlmToolLoopDetector.sanitizeLabel(row.provider),
          });
        }
      }
    }

    // Evaluate turns spikes per (serviceId, agentName).
    const turnsSpikesByScope: Map<
      string,
      { row: LlmServiceTurnsRow; decision: LlmTurnsSpikeDecision }
    > = new Map();

    for (const row of input.turnsRows) {
      const normalizedServiceId: string = row.serviceId.trim().toLowerCase();

      if (!normalizedServiceId || restricted.has(normalizedServiceId)) {
        continue;
      }

      const decision: LlmTurnsSpikeDecision =
        LlmToolLoopDetector.evaluateTurnsSpike({
          recentConversationCount: row.recentConversationCount,
          recentAvgTurns: row.recentAvgTurns,
          baselineConversationCount: row.baselineConversationCount,
          baselineAvgTurns: row.baselineAvgTurns,
          sensitivityMultiplier: input.sensitivityMultiplier,
        });

      if (!decision.isSpike) {
        continue;
      }

      const safeAgent: string = LlmToolLoopDetector.sanitizeLabel(
        row.agentName,
      );
      const scopeKey: string = `${normalizedServiceId}\u0000${safeAgent.toLowerCase()}`;
      turnsSpikesByScope.set(scopeKey, { row, decision });
    }

    const findings: Array<LlmToolLoopFinding> = [];
    const consumedTurnsScopes: Set<string> = new Set<string>();

    // Emit one finding per looping scope (merging turns spike when co-occurring).
    for (const [scopeKey, scope] of scopesByKey.entries()) {
      const rankedTools: Array<ToolAggregate> = Array.from(
        scope.toolsByKey.values(),
      ).sort((a: ToolAggregate, b: ToolAggregate): number => {
        if (b.conversationKeys.size !== a.conversationKeys.size) {
          return b.conversationKeys.size - a.conversationKeys.size;
        }

        if (b.maxConsecutiveRepeats !== a.maxConsecutiveRepeats) {
          return b.maxConsecutiveRepeats - a.maxConsecutiveRepeats;
        }

        if (
          b.maxRepeatedCallsInConversation !== a.maxRepeatedCallsInConversation
        ) {
          return (
            b.maxRepeatedCallsInConversation - a.maxRepeatedCallsInConversation
          );
        }

        return compareAscii(a.toolName.toLowerCase(), b.toolName.toLowerCase());
      });

      const primaryAgg: ToolAggregate | undefined = rankedTools[0];

      if (!primaryAgg) {
        continue;
      }

      const topLoopedTools: Array<LlmLoopedToolEvidence> = rankedTools
        .slice(0, LLM_TOOL_LOOP_MAX_TOP_TOOLS)
        .map((agg: ToolAggregate): LlmLoopedToolEvidence => {
          return {
            toolName: agg.toolName,
            ...(agg.signatureHash ? { signatureHash: agg.signatureHash } : {}),
            maxConsecutiveRepeats: agg.maxConsecutiveRepeats,
            maxRepeatedCallsInConversation: agg.maxRepeatedCallsInConversation,
            affectedConversationCount: agg.conversationKeys.size,
            totalLoopToolCalls: agg.totalLoopToolCalls,
          };
        });

      const primaryTool: LlmLoopedToolEvidence = topLoopedTools[0]!;
      const turnsMatch:
        | { row: LlmServiceTurnsRow; decision: LlmTurnsSpikeDecision }
        | undefined = turnsSpikesByScope.get(scopeKey);

      if (turnsMatch) {
        consumedTurnsScopes.add(scopeKey);
      }

      const detectionMode: "repeated_tool_call" | "turns_spike" | "both" =
        turnsMatch ? "both" : "repeated_tool_call";

      findings.push({
        serviceId: scope.serviceId,
        agentName: scope.agentName,
        model:
          primaryAgg.model ||
          scope.model ||
          LlmToolLoopDetector.sanitizeLabel(turnsMatch?.row.model),
        provider:
          primaryAgg.provider ||
          scope.provider ||
          LlmToolLoopDetector.sanitizeLabel(turnsMatch?.row.provider),
        detectionMode,
        primaryTool,
        topLoopedTools,
        turnsRow: turnsMatch?.row,
        turnsDecision: turnsMatch?.decision,
        sampleTraceId:
          primaryAgg.sampleTraceId ||
          scope.sampleTraceId ||
          LlmToolLoopDetector.sanitizeTraceId(turnsMatch?.row.sampleTraceId),
        severity: LlmToolLoopDetector.computeSeverity({
          detectionMode,
          primaryTool,
          turnsDecision: turnsMatch?.decision,
        }),
      });
    }

    // Emit standalone turns-per-conversation spikes that had no repeated-tool loop.
    for (const [scopeKey, turnsMatch] of turnsSpikesByScope.entries()) {
      if (consumedTurnsScopes.has(scopeKey)) {
        continue;
      }

      const safeAgent: string = LlmToolLoopDetector.sanitizeLabel(
        turnsMatch.row.agentName,
      );

      findings.push({
        serviceId: turnsMatch.row.serviceId.trim(),
        agentName: safeAgent,
        model: LlmToolLoopDetector.sanitizeLabel(turnsMatch.row.model),
        provider: LlmToolLoopDetector.sanitizeLabel(turnsMatch.row.provider),
        detectionMode: "turns_spike",
        topLoopedTools: [],
        turnsRow: turnsMatch.row,
        turnsDecision: turnsMatch.decision,
        sampleTraceId: LlmToolLoopDetector.sanitizeTraceId(
          turnsMatch.row.sampleTraceId,
        ),
        severity: LlmToolLoopDetector.computeSeverity({
          detectionMode: "turns_spike",
          turnsDecision: turnsMatch.decision,
        }),
      });
    }

    const modeRank: (mode: LlmToolLoopFinding["detectionMode"]) => number = (
      mode: LlmToolLoopFinding["detectionMode"],
    ): number => {
      if (mode === "both") {
        return 0;
      }
      if (mode === "repeated_tool_call") {
        return 1;
      }
      return 2;
    };

    const severityRank: (severity: AIInsightSeverity) => number = (
      severity: AIInsightSeverity,
    ): number => {
      return severity === AIInsightSeverity.High ? 0 : 1;
    };

    findings.sort((a: LlmToolLoopFinding, b: LlmToolLoopFinding): number => {
      const sevDelta: number =
        severityRank(a.severity) - severityRank(b.severity);

      if (sevDelta !== 0) {
        return sevDelta;
      }

      const mDelta: number =
        modeRank(a.detectionMode) - modeRank(b.detectionMode);

      if (mDelta !== 0) {
        return mDelta;
      }

      const convA: number =
        a.primaryTool?.affectedConversationCount ??
        a.turnsRow?.recentConversationCount ??
        0;
      const convB: number =
        b.primaryTool?.affectedConversationCount ??
        b.turnsRow?.recentConversationCount ??
        0;

      if (convB !== convA) {
        return convB - convA;
      }

      const repA: number = a.primaryTool?.maxRepeatedCallsInConversation ?? 0;
      const repB: number = b.primaryTool?.maxRepeatedCallsInConversation ?? 0;

      if (repB !== repA) {
        return repB - repA;
      }

      const multA: number = a.turnsDecision?.turnsMultiplier ?? 0;
      const multB: number = b.turnsDecision?.turnsMultiplier ?? 0;

      if (multB !== multA) {
        return multB - multA;
      }

      return compareAscii(
        LlmToolLoopDetector.buildFingerprint({
          serviceId: a.serviceId,
          agentName: a.agentName,
          toolName: a.primaryTool?.toolName,
        }),
        LlmToolLoopDetector.buildFingerprint({
          serviceId: b.serviceId,
          agentName: b.agentName,
          toolName: b.primaryTool?.toolName,
        }),
      );
    });

    return findings.slice(0, LLM_TOOL_LOOP_MAX_INSIGHTS);
  }

  public static readConversationToolSequenceRow(
    raw: JSONObject,
  ): LlmConversationToolSequenceRow {
    const toolNames: Array<unknown> = Array.isArray(raw["toolNames"])
      ? (raw["toolNames"] as Array<unknown>)
      : [];
    const signatureHashes: Array<unknown> = Array.isArray(
      raw["signatureHashes"],
    )
      ? (raw["signatureHashes"] as Array<unknown>)
      : [];
    const hasArgsList: Array<unknown> = Array.isArray(raw["hasArgsList"])
      ? (raw["hasArgsList"] as Array<unknown>)
      : [];
    const startNanos: Array<unknown> = Array.isArray(raw["startNanos"])
      ? (raw["startNanos"] as Array<unknown>)
      : [];

    const calls: Array<LlmToolCallObservation> = [];

    for (let i: number = 0; i < toolNames.length; i++) {
      const toolName: string = readStringValue(toolNames[i]);

      if (!toolName) {
        continue;
      }

      const hasArgs: boolean =
        hasArgsList[i] === 1 ||
        hasArgsList[i] === true ||
        hasArgsList[i] === "1";

      calls.push({
        toolName,
        signatureHash: readStringValue(signatureHashes[i]) || undefined,
        hasArguments: hasArgs,
        startTimeUnixNano: toNonNegativeFloat(startNanos[i]),
      });
    }

    return {
      serviceId: readStringValue(raw["serviceId"]),
      conversationKey: readStringValue(raw["conversationKey"]),
      agentName: readStringValue(raw["agentName"]),
      model: readStringValue(raw["model"]),
      provider: readStringValue(raw["provider"]),
      sampleTraceId: readStringValue(raw["sampleTraceId"]),
      calls,
    };
  }

  public static readServiceTurnsRow(raw: JSONObject): LlmServiceTurnsRow {
    return {
      serviceId: readStringValue(raw["serviceId"]),
      agentName: readStringValue(raw["agentName"]),
      model: readStringValue(raw["model"]),
      provider: readStringValue(raw["provider"]),
      recentConversationCount: toNonNegativeInt(raw["recentConversationCount"]),
      recentAvgTurns: toNonNegativeFloat(raw["recentAvgTurns"]),
      recentMaxTurns: toNonNegativeInt(raw["recentMaxTurns"]),
      baselineConversationCount: toNonNegativeInt(
        raw["baselineConversationCount"],
      ),
      baselineAvgTurns: toNonNegativeFloat(raw["baselineAvgTurns"]),
      sampleTraceId: readStringValue(raw["sampleTraceId"]),
    };
  }

  /*
   * Query recent tool calls grouped by (service, conversationKey), hashing
   * tool arguments INSIDE ClickHouse via cityHash64 so raw arguments never
   * leave the database.
   */
  public static buildToolSequenceStatement(data: {
    projectId: ObjectID;
    recentStart: Date;
    now: Date;
    minRepeats: number;
    excludedServiceIds?: Array<ObjectID> | undefined;
  }): Statement {
    const statement: Statement = new Statement();
    const rawArgsExpr: string = LlmToolCallArgumentsAttributeKeys.reduceRight(
      (fallback: string, key: string): string => {
        return `if(attributes['${key}'] != '', attributes['${key}'], ${fallback})`;
      },
      "''",
    );
    const toolNameExpr: string =
      "if(ifNull(llmToolName, '') != '', llmToolName, ifNull(name, ''))";
    const maxCalls: number = LLM_TOOL_LOOP_MAX_CALLS_PER_CONVERSATION;

    statement.append(
      `SELECT serviceId, conversationKey, ` +
        `anyIf(agentName, agentName != '') AS agentName, ` +
        `anyIf(model, model != '') AS model, ` +
        `anyIf(provider, provider != '') AS provider, ` +
        `argMin(traceId, startTimeUnixNano) AS sampleTraceId, ` +
        `groupArray(${maxCalls})(toolName) AS toolNames, ` +
        `groupArray(${maxCalls})(signatureHash) AS signatureHashes, ` +
        `groupArray(${maxCalls})(hasArgs) AS hasArgsList, ` +
        `groupArray(${maxCalls})(startTimeUnixNano) AS startNanos ` +
        `FROM (SELECT toString(primaryEntityId) AS serviceId, ` +
        `${CONVERSATION_KEY_SQL} AS conversationKey, ` +
        `ifNull(llmAgentName, '') AS agentName, ` +
        `if(ifNull(llmRequestModel, '') != '', llmRequestModel, ifNull(llmResponseModel, '')) AS model, ` +
        `ifNull(llmSystem, '') AS provider, ` +
        `traceId, startTimeUnixNano, ` +
        `${toolNameExpr} AS toolName, ` +
        `if(${rawArgsExpr} != '', 1, 0) AS hasArgs, ` +
        `lower(hex(cityHash64(${toolNameExpr}, ${rawArgsExpr}))) AS signatureHash ` +
        `FROM ${TABLE_NAME}`,
    );

    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND isLlmSpan = 1 AND (llmCallKind = '${LlmCallKind.Tool}' OR ifNull(llmToolName, '') != '') AND startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.now,
      }} AND retentionDate >= now()`,
    );

    TelemetryReadScopeUtil.appendServiceFilter(statement, {
      excludedServiceIds: data.excludedServiceIds,
    });

    statement.append(
      `) WHERE toolName != '' GROUP BY serviceId, conversationKey` +
        ` HAVING count() >= ${Math.max(2, Math.floor(data.minRepeats))}` +
        ` ORDER BY count() DESC, serviceId ASC, conversationKey ASC` +
        ` LIMIT ${LLM_TOOL_LOOP_MAX_CONVERSATION_ROWS}`,
    );
    statement.append(QUERY_SETTINGS);

    return statement;
  }

  /*
   * Query per-(service, agent) average LLM turns per conversation in the
   * recent 1h window vs the prior 24h baseline. Reads zero prompts,
   * completions, or attributes.
   */
  public static buildTurnsSpikeStatement(data: {
    projectId: ObjectID;
    recentStart: Date;
    baselineStart: Date;
    now: Date;
    excludedServiceIds?: Array<ObjectID> | undefined;
  }): Statement {
    const statement: Statement = new Statement();

    statement.append(
      `SELECT serviceId, agentName, ` +
        `countIf(window = 'recent') AS recentConversationCount, ` +
        `avgIf(turnCount, window = 'recent') AS recentAvgTurns, ` +
        `maxIf(turnCount, window = 'recent') AS recentMaxTurns, ` +
        `countIf(window = 'baseline') AS baselineConversationCount, ` +
        `avgIf(turnCount, window = 'baseline') AS baselineAvgTurns, ` +
        `argMaxIf(sampleTraceId, turnCount, window = 'recent') AS sampleTraceId, ` +
        `anyIf(model, window = 'recent' AND model != '') AS model, ` +
        `anyIf(provider, window = 'recent' AND provider != '') AS provider ` +
        `FROM (SELECT toString(primaryEntityId) AS serviceId, ` +
        `ifNull(llmAgentName, '') AS agentName, ` +
        `${CONVERSATION_KEY_SQL} AS conversationKey, `,
    );

    statement.append(
      SQL`if(min(startTime) >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }}, 'recent', 'baseline') AS window, `,
    );

    statement.append(
      `countIf(${IS_ANSWER_SQL}) AS turnCount, ` +
        `argMin(traceId, startTimeUnixNano) AS sampleTraceId, ` +
        `anyIf(if(ifNull(llmRequestModel, '') != '', llmRequestModel, ifNull(llmResponseModel, '')), llmRequestModel != '' OR llmResponseModel != '') AS model, ` +
        `anyIf(ifNull(llmSystem, ''), ifNull(llmSystem, '') != '') AS provider ` +
        `FROM ${TABLE_NAME}`,
    );

    statement.append(
      SQL` WHERE projectId = ${{
        type: TableColumnType.ObjectID,
        value: data.projectId,
      }} AND isLlmSpan = 1 AND startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.baselineStart,
      }} AND startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.now,
      }} AND retentionDate >= now() AND ${IS_ANSWER_SQL}`,
    );

    TelemetryReadScopeUtil.appendServiceFilter(statement, {
      excludedServiceIds: data.excludedServiceIds,
    });

    statement.append(
      ` GROUP BY serviceId, agentName, conversationKey)` +
        ` GROUP BY serviceId, agentName` +
        ` HAVING recentConversationCount >= ${LLM_TOOL_LOOP_MIN_RECENT_CONVERSATIONS}` +
        ` ORDER BY recentAvgTurns DESC, serviceId ASC, agentName ASC` +
        ` LIMIT ${LLM_TOOL_LOOP_MAX_CONVERSATION_ROWS}`,
    );
    statement.append(QUERY_SETTINGS);

    return statement;
  }

  public static buildCandidate(data: {
    finding: LlmToolLoopFinding;
    serviceName: string | undefined;
    windowStart: Date;
    windowEnd: Date;
    baselineStart: Date;
    baselineEnd: Date;
  }): InsightCandidate {
    const { finding } = data;
    const serviceId: string = finding.serviceId.trim();
    const safeServiceName: string | undefined =
      LlmToolLoopDetector.sanitizeLabel(data.serviceName) || undefined;
    const safeAgent: string | undefined =
      LlmToolLoopDetector.sanitizeLabel(finding.agentName) || undefined;
    const safeModel: string | undefined =
      LlmToolLoopDetector.sanitizeLabel(finding.model) || undefined;
    const safeProvider: string | undefined =
      LlmToolLoopDetector.sanitizeLabel(finding.provider) || undefined;
    const safeTraceId: string | undefined = LlmToolLoopDetector.sanitizeTraceId(
      finding.sampleTraceId,
    );

    const serviceLabel: string = safeServiceName || serviceId;
    const agentSuffix: string = safeAgent ? ` (agent ${safeAgent})` : "";

    let title: string;
    if (
      finding.detectionMode === "both" &&
      finding.primaryTool &&
      finding.turnsDecision
    ) {
      title = `AI tool loop on ${finding.primaryTool.toolName} (${finding.primaryTool.maxRepeatedCallsInConversation}x repeats) and ${finding.turnsDecision.recentAvgTurns.toFixed(1)} avg turns in ${serviceLabel}`;
    } else if (finding.primaryTool) {
      title = `AI tool loop: ${finding.primaryTool.toolName} repeated ${finding.primaryTool.maxRepeatedCallsInConversation}x in ${serviceLabel}${agentSuffix}`;
    } else {
      const avgTurns: string = (
        finding.turnsDecision?.recentAvgTurns ?? 0
      ).toFixed(1);
      const mult: string = (
        finding.turnsDecision?.turnsMultiplier ?? 0
      ).toFixed(1);
      title = `AI agent turns spiked ${mult}x to ${avgTurns} avg turns/conversation in ${serviceLabel}${agentSuffix}`;
    }

    const detailLines: Array<string> = [
      "**AI agent tool loop / excessive turns detected**",
      "",
      `- Service: ${serviceLabel}`,
    ];

    if (safeAgent) {
      detailLines.push(`- Agent: \`${safeAgent}\``);
    }
    if (safeModel) {
      detailLines.push(`- Model: \`${safeModel}\``);
    }
    if (safeProvider) {
      detailLines.push(`- Provider: \`${safeProvider}\``);
    }

    if (finding.primaryTool) {
      detailLines.push(
        `- Looped tool: \`${finding.primaryTool.toolName}\`${
          finding.primaryTool.signatureHash
            ? ` (redacted signature \`${finding.primaryTool.signatureHash}\`)`
            : ""
        }`,
        `- Max repeats in one conversation: ${finding.primaryTool.maxRepeatedCallsInConversation} (${finding.primaryTool.maxConsecutiveRepeats} consecutive)`,
        `- Affected conversations (last ${LLM_TOOL_LOOP_RECENT_WINDOW_HOURS}h): ${finding.primaryTool.affectedConversationCount} (${finding.primaryTool.totalLoopToolCalls} loop tool calls)`,
      );

      if (finding.topLoopedTools.length > 1) {
        detailLines.push(
          `- Other looped tools: ${finding.topLoopedTools
            .slice(1)
            .map((tool: LlmLoopedToolEvidence): string => {
              return `\`${tool.toolName}\` (${tool.maxRepeatedCallsInConversation}x in ${tool.affectedConversationCount} conversations)`;
            })
            .join(", ")}`,
        );
      }
    }

    if (finding.turnsRow && finding.turnsDecision) {
      detailLines.push(
        `- Recent turns per conversation (last ${LLM_TOOL_LOOP_RECENT_WINDOW_HOURS}h): ${finding.turnsDecision.recentAvgTurns.toFixed(1)} avg, ${finding.turnsRow.recentMaxTurns} max across ${finding.turnsRow.recentConversationCount} conversations`,
        `- Baseline turns per conversation (prior ${LLM_TOOL_LOOP_BASELINE_WINDOW_HOURS}h): ${finding.turnsDecision.baselineAvgTurns.toFixed(1)} avg across ${finding.turnsRow.baselineConversationCount} conversations`,
        `- Turns multiplier: ${finding.turnsDecision.turnsMultiplier.toFixed(1)}x`,
      );
    }

    if (safeTraceId) {
      detailLines.push(`- Representative trace: \`${safeTraceId}\``);
    }

    const evidence: LlmToolLoopInsightEvidence = {
      serviceId: serviceId || undefined,
      serviceName: safeServiceName,
      agentName: safeAgent,
      model: safeModel,
      provider: safeProvider,
      detectionMode: finding.detectionMode,
      windowStartTime: data.windowStart.toISOString(),
      windowEndTime: data.windowEnd.toISOString(),
      ...(finding.turnsDecision
        ? {
            baselineStartTime: data.baselineStart.toISOString(),
            baselineEndTime: data.baselineEnd.toISOString(),
          }
        : {}),
      ...(finding.primaryTool
        ? {
            loopedToolName: finding.primaryTool.toolName,
            loopedSignatureHash: finding.primaryTool.signatureHash,
            maxConsecutiveRepeats: finding.primaryTool.maxConsecutiveRepeats,
            maxRepeatedCallsInConversation:
              finding.primaryTool.maxRepeatedCallsInConversation,
            affectedConversationCount:
              finding.primaryTool.affectedConversationCount,
            totalLoopToolCalls: finding.primaryTool.totalLoopToolCalls,
            topLoopedTools: finding.topLoopedTools,
          }
        : {}),
      ...(finding.turnsRow && finding.turnsDecision
        ? {
            recentConversationCount: finding.turnsRow.recentConversationCount,
            recentAvgTurnsPerConversation: finding.turnsDecision.recentAvgTurns,
            recentMaxTurnsPerConversation: finding.turnsRow.recentMaxTurns,
            baselineConversationCount:
              finding.turnsRow.baselineConversationCount,
            baselineAvgTurnsPerConversation:
              finding.turnsDecision.baselineAvgTurns,
            turnsMultiplier: finding.turnsDecision.turnsMultiplier,
          }
        : {}),
      sampleTraceId: safeTraceId,
    };

    return {
      insightType: AIInsightType.LlmToolLoop,
      fingerprint: LlmToolLoopDetector.buildFingerprint({
        serviceId,
        agentName: safeAgent,
        toolName: finding.primaryTool?.toolName,
      }),
      title,
      detailMarkdown: detailLines.join("\n"),
      severity: finding.severity,
      serviceName: safeServiceName,
      telemetryServiceId: ObjectID.isValidUUID(serviceId)
        ? new ObjectID(serviceId)
        : undefined,
      traceId: safeTraceId,
      evidence: {
        llmToolLoop: evidence,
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
      -1 * LLM_TOOL_LOOP_RECENT_WINDOW_HOURS,
    );
    const baselineWindowStart: Date = OneUptimeDate.addRemoveHours(
      recentWindowStart,
      -1 * LLM_TOOL_LOOP_BASELINE_WINDOW_HOURS,
    );
    const minRepeats: number = LlmToolLoopDetector.getEffectiveMinRepeats(
      context.sensitivityMultiplier,
    );

    const [toolResult, turnsResult]: [Results, Results] = await Promise.all([
      SpanService.executeQuery(
        LlmToolLoopDetector.buildToolSequenceStatement({
          projectId: context.projectId,
          recentStart: recentWindowStart,
          now: context.now,
          minRepeats,
          excludedServiceIds,
        }),
      ),
      SpanService.executeQuery(
        LlmToolLoopDetector.buildTurnsSpikeStatement({
          projectId: context.projectId,
          recentStart: recentWindowStart,
          baselineStart: baselineWindowStart,
          now: context.now,
          excludedServiceIds,
        }),
      ),
    ]);

    const [toolResponse, turnsResponse]: [DbJSONResponse, DbJSONResponse] =
      await Promise.all([
        toolResult.json<{ data?: Array<JSONObject> }>(),
        turnsResult.json<{ data?: Array<JSONObject> }>(),
      ]);

    const rawToolRows: Array<JSONObject> = (toolResponse.data ||
      []) as Array<JSONObject>;
    const rawTurnsRows: Array<JSONObject> = (turnsResponse.data ||
      []) as Array<JSONObject>;

    if (rawToolRows.length === 0 && rawTurnsRows.length === 0) {
      return [];
    }

    const conversationRows: Array<LlmConversationToolSequenceRow> =
      rawToolRows.map(LlmToolLoopDetector.readConversationToolSequenceRow);
    const turnsRows: Array<LlmServiceTurnsRow> = rawTurnsRows.map(
      LlmToolLoopDetector.readServiceTurnsRow,
    );

    const findings: Array<LlmToolLoopFinding> =
      LlmToolLoopDetector.evaluateDetectorData({
        conversationRows,
        turnsRows,
        restrictedServiceIds,
        sensitivityMultiplier: context.sensitivityMultiplier,
      });

    if (findings.length === 0) {
      return [];
    }

    const serviceNames: Dictionary<string> = await this.readServiceNames(
      context.projectId,
      findings.map((finding: LlmToolLoopFinding): string => {
        return finding.serviceId;
      }),
    );

    return findings.map((finding: LlmToolLoopFinding): InsightCandidate => {
      return LlmToolLoopDetector.buildCandidate({
        finding,
        serviceName: serviceNames[finding.serviceId.trim().toLowerCase()],
        windowStart: recentWindowStart,
        windowEnd: context.now,
        baselineStart: baselineWindowStart,
        baselineEnd: recentWindowStart,
      });
    });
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
        `LlmToolLoopDetector: could not resolve service names for project ${projectId.toString()}: ${error}`,
      );
    }

    return names;
  }
}
