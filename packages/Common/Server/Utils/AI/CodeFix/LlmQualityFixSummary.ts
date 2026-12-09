import crypto from "crypto";
import AIInsight from "../../../../Models/DatabaseModels/AIInsight";
import AIInsightEvidence, {
  LlmBadAnswerInsightEvidence,
  LlmCostRegressionInsightEvidence,
  LlmFinishReasonCountEvidence,
  LlmLoopedToolEvidence,
  LlmToolLoopInsightEvidence,
} from "../../../../Types/AI/AIInsightEvidence";
import AIInsightType from "../../../../Types/AI/AIInsightType";
import {
  LlmQualityFailureCluster,
  LlmQualityFailureMode,
  LlmQualityFinishReasonSummary,
  LlmQualityFixCategory,
  LlmQualityFixTaskContext,
  LlmQualityIssueBreakdown,
  MAX_LLM_QUALITY_CLUSTERS,
  MAX_LLM_QUALITY_EVAL_NOTES,
  MAX_LLM_QUALITY_EVAL_NOTE_LENGTH,
  MAX_LLM_QUALITY_FINISH_REASONS,
  MAX_LLM_QUALITY_INSIGHT_IDS,
  MAX_LLM_QUALITY_PATHS,
  MAX_LLM_QUALITY_TOOL_ERRORS,
  MAX_LLM_QUALITY_TOOL_ERROR_LENGTH,
  getLlmQualityFixTaskContext,
} from "../../../../Types/AI/CodeFixTaskContext";
import { LlmAnswerIssue } from "../../../../Types/Telemetry/LlmAnswerIssue";
import { untrustedLine } from "../SRE/UntrustedText";
import ToolResultSerializer from "../Toolbox/Serializer";

/*
 * LlmQualityFixSummary (#13210): privacy-safe clustering and redaction of
 * production LLM failure insights (#13209) into a bounded
 * LlmQualityFixTaskContext for FixLlmQuality golden-eval synthesis and
 * prompt/tool/routing pull requests.
 *
 * Strictly privacy-preserving and zero-LLM:
 *   - NEVER reads, accepts, or copies raw end-user prompts, completions,
 *     messages, raw tool arguments, conversation titles, or conversation IDs.
 *   - Scrubs secrets, tokens, emails, phones, IPs, SSN/card-like patterns, and
 *     embedded transcript snippets from every free-text field (evalNotes,
 *     toolErrorCategories, labels).
 *   - Validates finish reasons, tool signature hashes, and trace IDs against
 *     strict allowlist regexes.
 *   - Excludes restricted company AI tool services (LlmConversationPrivacy)
 *     and enforces projectId / serviceId tenant boundaries.
 */

export interface LlmQualityInsightInput {
  insightId?: string | undefined;
  projectId?: string | undefined;
  insightType: AIInsightType;
  serviceId?: string | undefined;
  serviceName?: string | undefined;
  evidence: AIInsightEvidence;
  // Optional short categorical evaluation notes (redacted before inclusion).
  evalNotes?: ReadonlyArray<string> | undefined;
  // Optional tool schema/execution error categories (redacted before inclusion).
  toolErrorCategories?: ReadonlyArray<string> | undefined;
  // Optional candidate repository file hints (e.g. from CODEOWNERS).
  targetPaths?: ReadonlyArray<string> | undefined;
}

export interface LlmQualityFixSummaryOptions {
  // Tenant projectId boundary; insights with a mismatched projectId are dropped.
  projectId?: string | undefined;
  // Optional serviceId boundary; insights for other services are dropped.
  serviceId?: string | undefined;
  // Lowercase service IDs from LlmConversationPrivacy that must be excluded.
  restrictedServiceIds?:
    | ReadonlySet<string>
    | ReadonlyArray<string>
    | undefined;
  // Optional hint for the repository's eval/test framework (e.g. "jest", "pytest").
  evalFrameworkHint?: string | undefined;
  // Optional dashboard deep link to the originating insight.
  insightUrl?: string | undefined;
  // Optional candidate paths to merge into targetPaths.
  targetPaths?: ReadonlyArray<string> | undefined;
}

const MAX_LABEL_LENGTH: number = 120;
const MAX_CLUSTER_KEY_PART_LENGTH: number = 80;
const MAX_TITLE_LENGTH: number = 240;

const SAFE_FINISH_REASON_REGEX: RegExp = /^[a-z0-9_.-]{1,40}$/;
const SAFE_HEX_DIGEST_REGEX: RegExp = /^[0-9a-f]{8,64}$/;
const SAFE_TRACE_ID_REGEX: RegExp = /^[0-9a-f]{16,64}$/;
const EMAIL_REGEX: RegExp = /[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}/g;
const IPV4_REGEX: RegExp =
  /\b(?:(?:25[0-5]|2[0-4]\d|1?\d?\d)\.){3}(?:25[0-5]|2[0-4]\d|1?\d?\d)\b/g;
const PHONE_REGEX: RegExp =
  /(?<![A-Za-z0-9])(?:\+?\d{1,3}[\s.-]?)?(?:\(\d{3}\)|\d{3})[\s.-]\d{3}[\s.-]\d{4}(?![A-Za-z0-9])/g;
const SSN_REGEX: RegExp = /\b\d{3}-\d{2}-\d{4}\b/g;
const CARD_DIGIT_RUN_REGEX: RegExp = /\b(?:\d[ -]?){13,19}\b/g;
/*
 * A JWT, looked for once per run of the characters it is made of: at the
 * first place in the run one may begin (the run's start, or just after a
 * "-" in it, where the word boundary allowed one), with the text of the run
 * before that place put back ($1). Tried from every word boundary, a long
 * run of those characters was read again from each "eyJ" in it, in time
 * that grew with the square of the text's length (TokenPatternsGuard;
 * LogRedaction says how this redacts the same tokens).
 */
const JWT_REGEX: RegExp =
  /(?<![A-Za-z0-9_-])(?=((?:[A-Za-z0-9_-]*?-)??)eyJ)\1eyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{8,}\b/g;
const BEARER_REGEX: RegExp = /\bBearer\s+[A-Za-z0-9._~+/=-]{8,}/gi;
const PEM_REGEX: RegExp =
  /-----BEGIN [A-Z0-9 ]+-----[\s\S]*?-----END [A-Z0-9 ]+-----/g;
const SECRET_ASSIGNMENT_REGEX: RegExp =
  /\b(?:api[_-]?key|access[_-]?token|refresh[_-]?token|auth[_-]?token|secret[_-]?key|client[_-]?secret|password|passwd|private[_-]?key)\s*[:=]\s*["']?[^\s"',;]{4,}["']?/gi;
const RAW_TOKEN_PREFIX_REGEX: RegExp =
  /\b(?:sk|pk|rk|ghp|gho|ghu|ghs|ghr|xoxb|xoxp|xoxa|xoxr|AIza|AKIA)[_-]?[A-Za-z0-9_-]{10,}\b/g;
const TRANSCRIPT_MARKER_REGEX: RegExp =
  /\b(?:user\s*prompt|system\s*prompt|raw\s*prompt|raw\s*completion|assistant\s*response|assistant\s*output|tool\s*arguments|raw\s*arguments|messages\s*payload|conversation\s*transcript)\s*[:=].*$/gi;
const ROLE_TRANSCRIPT_REGEX: RegExp =
  /\b(?:user|assistant|human|customer)\s*:\s*["'`].*$/gi;
const INLINE_JSON_ARGS_REGEX: RegExp = /\{[^{}]{24,}\}/g;
const CUTOFF_FINISH_REASONS: ReadonlySet<string> = new Set<string>([
  "length",
  "max_tokens",
  "max_output_tokens",
  "token_limit",
]);
const REFUSAL_FINISH_REASONS: ReadonlySet<string> = new Set<string>([
  "content_filter",
  "safety",
  "recitation",
  "refusal",
  "blocklist",
]);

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

function roundTo(value: number, decimals: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }

  const factor: number = Math.pow(10, decimals);

  return Math.round(value * factor) / factor;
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

function normalizeId(value: string | undefined | null): string {
  return typeof value === "string" ? value.trim().toLowerCase() : "";
}

function toRestrictedSet(
  input: ReadonlySet<string> | ReadonlyArray<string> | undefined,
): Set<string> {
  const result: Set<string> = new Set<string>();

  if (!input) {
    return result;
  }

  for (const id of input) {
    const normalized: string = normalizeId(id);

    if (normalized) {
      result.add(normalized);
    }
  }

  return result;
}

function normalizeClusterKeyPart(value: string | undefined): string {
  if (!value) {
    return "any";
  }

  const normalized: string = value
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9._:/-]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, MAX_CLUSTER_KEY_PART_LENGTH);

  return normalized || "any";
}

function computeClusterId(parts: ReadonlyArray<string>): string {
  const joined: string = parts.join("|");
  const hash: string = crypto
    .createHash("sha256")
    .update(joined)
    .digest("hex")
    .slice(0, 12);

  return `llm-cluster:${parts[0] || "unknown"}:${hash}`;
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

function dedupeStrings(
  items: ReadonlyArray<string>,
  maxCount: number,
): Array<string> {
  const seen: Set<string> = new Set<string>();
  const out: Array<string> = [];

  for (const item of items) {
    const trimmed: string = item.trim();

    if (!trimmed) {
      continue;
    }

    const key: string = trimmed.toLowerCase();

    if (!seen.has(key)) {
      seen.add(key);
      out.push(trimmed);

      if (out.length >= maxCount) {
        break;
      }
    }
  }

  return out;
}

function dedupeCategories(
  categories: ReadonlyArray<LlmQualityFixCategory>,
): Array<LlmQualityFixCategory> {
  const out: Array<LlmQualityFixCategory> = [];

  for (const category of categories) {
    if (!out.includes(category)) {
      out.push(category);
    }
  }

  return out;
}

function sanitizeSafePath(raw: string): string | null {
  const trimmed: string = raw.trim().replace(/\\/g, "/");

  if (
    !trimmed ||
    trimmed.length > 300 ||
    trimmed.startsWith("/") ||
    trimmed.includes("..") ||
    trimmed.includes("\n") ||
    trimmed.includes("\r") ||
    trimmed.includes("\u0000") ||
    trimmed.includes(" ")
  ) {
    return null;
  }

  return trimmed;
}

interface MutableCluster {
  clusterId: string;
  failureMode: LlmQualityFailureMode;
  insightType: string;
  insightIds: Array<string>;
  model?: string | undefined;
  operationName?: string | undefined;
  agentName?: string | undefined;
  provider?: string | undefined;
  callCount: number;
  badAnswerCount: number;
  weightedBaselineBadAnswerRateNumerator: number;
  weightedBaselineCalls: number;
  maxRateMultiplier: number;
  issueBreakdown: LlmQualityIssueBreakdown;
  finishReasonCounts: Map<string, number>;
  evalNotes: Array<string>;
  toolErrorCategories: Array<string>;
  toolLoopMode?: "repeated_tool_call" | "turns_spike" | "both" | undefined;
  loopedToolName?: string | undefined;
  loopedSignatureHash?: string | undefined;
  maxConsecutiveRepeats: number;
  maxRepeatedCallsInConversation: number;
  affectedConversationCount: number;
  recentConversationCount: number;
  weightedRecentTurnsNumerator: number;
  weightedBaselineTurnsNumerator: number;
  baselineConversationCount: number;
  regressionDriver?:
    | "cost_per_call"
    | "tokens_per_call"
    | "cost_per_conversation"
    | "tokens_per_conversation"
    | undefined;
  recentTotalCostUsd: number;
  baselineTotalCostUsd: number;
  costBaselineCalls: number;
  recentTotalTokens: number;
  baselineTotalTokens: number;
  recentInputTokens: number;
  recentOutputTokens: number;
  recentAvgCostPerConversationUsd?: number | undefined;
  baselineAvgCostPerConversationUsd?: number | undefined;
  recentAvgTokensPerConversation?: number | undefined;
  baselineAvgTokensPerConversation?: number | undefined;
  estimatedDailyCostIncreaseUsd: number;
  sampleTraceId?: string | undefined;
}

export default class LlmQualityFixSummary {
  /*
   * Redacts secrets, PII, and raw prompt/completion/argument snippets from any
   * telemetry label or categorical note before it enters AIRun.taskContext or
   * a Runner prompt.
   */
  public static redactText(
    raw: string | undefined | null,
    maxLength: number = MAX_LLM_QUALITY_EVAL_NOTE_LENGTH,
  ): string {
    if (!raw || typeof raw !== "string") {
      return "";
    }

    let text: string = ToolResultSerializer.redactAndOmitEmbeddedData(raw).text;

    text = text.replace(PEM_REGEX, "[redacted-secret]");
    text = text.replace(JWT_REGEX, "$1[redacted-secret]");
    text = text.replace(BEARER_REGEX, "Bearer [redacted-secret]");
    text = text.replace(SECRET_ASSIGNMENT_REGEX, "[redacted-secret]");
    text = text.replace(RAW_TOKEN_PREFIX_REGEX, "[redacted-secret]");
    text = text.replace(EMAIL_REGEX, "[redacted-email]");
    text = text.replace(SSN_REGEX, "[redacted-pii]");
    text = text.replace(PHONE_REGEX, "[redacted-phone]");
    text = text.replace(IPV4_REGEX, "[redacted-ip]");
    text = text.replace(CARD_DIGIT_RUN_REGEX, "[redacted-pii]");
    text = text.replace(TRANSCRIPT_MARKER_REGEX, "[redacted-content]");
    text = text.replace(ROLE_TRANSCRIPT_REGEX, "[redacted-content]");
    text = text.replace(INLINE_JSON_ARGS_REGEX, "{[redacted-payload]}");

    return untrustedLine(text, maxLength).replace(/`/g, "'").trim();
  }

  public static sanitizeLabel(
    raw: string | undefined | null,
    maxLength: number = MAX_LABEL_LENGTH,
  ): string {
    return LlmQualityFixSummary.redactText(raw, maxLength);
  }

  public static sanitizeFinishReason(
    raw: string | undefined | null,
  ): string | undefined {
    if (!raw || typeof raw !== "string") {
      return undefined;
    }

    const token: string = raw.trim().toLowerCase();

    return SAFE_FINISH_REASON_REGEX.test(token) ? token : undefined;
  }

  public static sanitizeSignatureHash(
    raw: string | undefined | null,
  ): string | undefined {
    if (!raw || typeof raw !== "string") {
      return undefined;
    }

    const trimmed: string = raw.trim().toLowerCase();
    const stripped: string = trimmed.startsWith("sig:")
      ? trimmed.slice(4)
      : trimmed;

    return SAFE_HEX_DIGEST_REGEX.test(stripped)
      ? `sig:${stripped.slice(0, 16)}`
      : undefined;
  }

  public static sanitizeTraceId(
    raw: string | undefined | null,
  ): string | undefined {
    if (!raw || typeof raw !== "string") {
      return undefined;
    }

    const normalized: string = raw.trim().toLowerCase();

    return SAFE_TRACE_ID_REGEX.test(normalized) ? normalized : undefined;
  }

  public static pickTopIssue(
    breakdown: LlmQualityIssueBreakdown,
  ): string | undefined {
    const entries: Array<[LlmAnswerIssue, number]> = [
      [LlmAnswerIssue.Failed, breakdown.failed],
      [LlmAnswerIssue.Refused, breakdown.refused],
      [LlmAnswerIssue.CutOff, breakdown.cutOff],
      [LlmAnswerIssue.Empty, breakdown.empty],
      [LlmAnswerIssue.Flagged, breakdown.flagged],
    ];

    let top: LlmAnswerIssue | undefined;
    let bestCount: number = 0;

    for (const [issue, count] of entries) {
      if (count > bestCount) {
        bestCount = count;
        top = issue;
      }
    }

    return top;
  }

  public static recommendFixCategoriesForCluster(data: {
    failureMode: LlmQualityFailureMode;
    topIssue?: string | undefined;
    finishReasons?: ReadonlyArray<LlmQualityFinishReasonSummary> | undefined;
    toolLoopMode?: "repeated_tool_call" | "turns_spike" | "both" | undefined;
    regressionDriver?:
      | "cost_per_call"
      | "tokens_per_call"
      | "cost_per_conversation"
      | "tokens_per_conversation"
      | undefined;
    recentAvgInputTokensPerCall?: number | undefined;
    recentAvgOutputTokensPerCall?: number | undefined;
  }): Array<LlmQualityFixCategory> {
    const categories: Array<LlmQualityFixCategory> = [];

    if (data.failureMode === LlmQualityFailureMode.BadAnswerSpike) {
      const hasCutOffReason: boolean = Boolean(
        data.topIssue === LlmAnswerIssue.CutOff ||
          (data.finishReasons || []).some(
            (item: LlmQualityFinishReasonSummary): boolean => {
              return CUTOFF_FINISH_REASONS.has(item.reason);
            },
          ),
      );
      const hasRefusalReason: boolean = Boolean(
        data.topIssue === LlmAnswerIssue.Refused ||
          data.topIssue === LlmAnswerIssue.Flagged ||
          (data.finishReasons || []).some(
            (item: LlmQualityFinishReasonSummary): boolean => {
              return REFUSAL_FINISH_REASONS.has(item.reason);
            },
          ),
      );

      if (hasCutOffReason) {
        categories.push(
          LlmQualityFixCategory.MaxTokensAdjustment,
          LlmQualityFixCategory.PromptRefinement,
          LlmQualityFixCategory.OutputValidation,
        );
      } else if (hasRefusalReason) {
        categories.push(
          LlmQualityFixCategory.PromptRefinement,
          LlmQualityFixCategory.OutputValidation,
        );
      } else {
        categories.push(
          LlmQualityFixCategory.PromptRefinement,
          LlmQualityFixCategory.OutputValidation,
          LlmQualityFixCategory.ModelRouting,
        );
      }

      return dedupeCategories(categories);
    }

    if (data.failureMode === LlmQualityFailureMode.ToolLoop) {
      if (data.toolLoopMode === "turns_spike") {
        categories.push(
          LlmQualityFixCategory.LoopCircuitBreaker,
          LlmQualityFixCategory.PromptRefinement,
        );
      } else {
        categories.push(
          LlmQualityFixCategory.ToolSchemaFix,
          LlmQualityFixCategory.LoopCircuitBreaker,
          LlmQualityFixCategory.PromptRefinement,
        );
      }

      return dedupeCategories(categories);
    }

    // CostRegression
    const isConversationDriver: boolean =
      data.regressionDriver === "cost_per_conversation" ||
      data.regressionDriver === "tokens_per_conversation";
    const outputHeavy: boolean =
      (data.recentAvgOutputTokensPerCall ?? 0) > 0 &&
      (data.recentAvgOutputTokensPerCall ?? 0) >=
        (data.recentAvgInputTokensPerCall ?? 0) * 0.5;

    categories.push(LlmQualityFixCategory.PromptRefinement);

    if (outputHeavy) {
      categories.push(LlmQualityFixCategory.MaxTokensAdjustment);
    }

    categories.push(LlmQualityFixCategory.ModelRouting);

    if (isConversationDriver) {
      categories.push(LlmQualityFixCategory.LoopCircuitBreaker);
    }

    return dedupeCategories(categories);
  }

  /*
   * Convenience builder from one persisted AIInsight row (#13209).
   */
  public static fromInsight(
    insight: Pick<
      AIInsight,
      | "id"
      | "_id"
      | "projectId"
      | "insightType"
      | "telemetryServiceId"
      | "serviceName"
      | "evidence"
    >,
    options?: LlmQualityFixSummaryOptions & {
      evalNotes?: ReadonlyArray<string> | undefined;
      toolErrorCategories?: ReadonlyArray<string> | undefined;
    },
  ): LlmQualityFixTaskContext | null {
    if (!insight.insightType || !insight.evidence) {
      return null;
    }

    const insightId: string | undefined =
      insight.id?.toString() || (insight._id ? String(insight._id) : undefined);

    return LlmQualityFixSummary.buildSummary(
      [
        {
          insightId,
          projectId: insight.projectId?.toString(),
          insightType: insight.insightType,
          serviceId: insight.telemetryServiceId?.toString(),
          serviceName: insight.serviceName,
          evidence: insight.evidence,
          evalNotes: options?.evalNotes,
          toolErrorCategories: options?.toolErrorCategories,
          targetPaths: options?.targetPaths,
        },
      ],
      {
        ...options,
        projectId: options?.projectId ?? insight.projectId?.toString(),
      },
    );
  }

  /*
   * Clusters and redacts one or more #13209 LLM insights into a single
   * privacy-safe LlmQualityFixTaskContext. Returns null if no valid,
   * non-restricted LLM failure evidence remains (fail-closed).
   */
  public static buildSummary(
    inputs: ReadonlyArray<LlmQualityInsightInput>,
    options: LlmQualityFixSummaryOptions = {},
  ): LlmQualityFixTaskContext | null {
    const expectedProjectId: string = normalizeId(options.projectId);
    const expectedServiceId: string = normalizeId(options.serviceId);
    const restrictedServiceIds: Set<string> = toRestrictedSet(
      options.restrictedServiceIds,
    );

    const clusterMap: Map<string, MutableCluster> = new Map<
      string,
      MutableCluster
    >();
    const allInsightIds: Array<string> = [];
    const allTargetPaths: Array<string> = [];

    for (const rawPath of options.targetPaths || []) {
      const safePath: string | null = sanitizeSafePath(rawPath);

      if (safePath) {
        allTargetPaths.push(safePath);
      }
    }

    let resolvedServiceId: string | undefined = expectedServiceId || undefined;
    let resolvedServiceName: string | undefined;

    for (const input of inputs) {
      if (!input || !input.evidence) {
        continue;
      }

      const inputProjectId: string = normalizeId(input.projectId);

      if (
        expectedProjectId &&
        inputProjectId &&
        inputProjectId !== expectedProjectId
      ) {
        continue;
      }

      const extractedServiceId: string =
        LlmQualityFixSummary.extractServiceId(input);

      if (extractedServiceId && restrictedServiceIds.has(extractedServiceId)) {
        continue;
      }

      if (
        expectedServiceId &&
        extractedServiceId &&
        extractedServiceId !== expectedServiceId
      ) {
        continue;
      }

      if (!resolvedServiceId && extractedServiceId) {
        resolvedServiceId = extractedServiceId;
      } else if (
        resolvedServiceId &&
        extractedServiceId &&
        resolvedServiceId !== extractedServiceId
      ) {
        // Keep a single FixLlmQuality run scoped to one service.
        continue;
      }

      const extractedServiceName: string =
        LlmQualityFixSummary.extractServiceName(input);

      if (!resolvedServiceName && extractedServiceName) {
        resolvedServiceName = extractedServiceName;
      }

      for (const rawPath of input.targetPaths || []) {
        const safePath: string | null = sanitizeSafePath(rawPath);

        if (safePath) {
          allTargetPaths.push(safePath);
        }
      }

      const safeEvalNotes: Array<string> = dedupeStrings(
        (input.evalNotes || [])
          .map((note: string): string => {
            return LlmQualityFixSummary.redactText(
              note,
              MAX_LLM_QUALITY_EVAL_NOTE_LENGTH,
            );
          })
          .filter(Boolean),
        MAX_LLM_QUALITY_EVAL_NOTES,
      );
      const safeToolErrors: Array<string> = dedupeStrings(
        (input.toolErrorCategories || [])
          .map((cat: string): string => {
            return LlmQualityFixSummary.redactText(
              cat,
              MAX_LLM_QUALITY_TOOL_ERROR_LENGTH,
            );
          })
          .filter(Boolean),
        MAX_LLM_QUALITY_TOOL_ERRORS,
      );
      const safeInsightId: string = input.insightId?.trim() || "";

      if (
        input.insightType === AIInsightType.LlmBadAnswerSpike &&
        input.evidence.llmBadAnswer
      ) {
        LlmQualityFixSummary.mergeBadAnswerEvidence({
          clusterMap,
          evidence: input.evidence.llmBadAnswer,
          insightId: safeInsightId,
          evalNotes: safeEvalNotes,
          toolErrorCategories: safeToolErrors,
        });

        if (safeInsightId) {
          allInsightIds.push(safeInsightId);
        }
      } else if (
        input.insightType === AIInsightType.LlmToolLoop &&
        input.evidence.llmToolLoop
      ) {
        LlmQualityFixSummary.mergeToolLoopEvidence({
          clusterMap,
          evidence: input.evidence.llmToolLoop,
          insightId: safeInsightId,
          evalNotes: safeEvalNotes,
          toolErrorCategories: safeToolErrors,
        });

        if (safeInsightId) {
          allInsightIds.push(safeInsightId);
        }
      } else if (
        input.insightType === AIInsightType.LlmCostRegression &&
        input.evidence.llmCostRegression
      ) {
        LlmQualityFixSummary.mergeCostRegressionEvidence({
          clusterMap,
          evidence: input.evidence.llmCostRegression,
          insightId: safeInsightId,
          evalNotes: safeEvalNotes,
          toolErrorCategories: safeToolErrors,
        });

        if (safeInsightId) {
          allInsightIds.push(safeInsightId);
        }
      }
    }

    if (clusterMap.size === 0) {
      return null;
    }

    const finalizedClusters: Array<LlmQualityFailureCluster> = Array.from(
      clusterMap.values(),
    )
      .map(LlmQualityFixSummary.finalizeCluster)
      .sort(LlmQualityFixSummary.compareClusters)
      .slice(0, MAX_LLM_QUALITY_CLUSTERS);

    const primary: LlmQualityFailureCluster = finalizedClusters[0]!;
    const dedupedInsightIds: Array<string> = dedupeStrings(
      allInsightIds,
      MAX_LLM_QUALITY_INSIGHT_IDS,
    );
    const dedupedTargetPaths: Array<string> = dedupeStrings(
      allTargetPaths,
      MAX_LLM_QUALITY_PATHS,
    );

    const combinedCategories: Array<LlmQualityFixCategory> = [];

    for (const cluster of finalizedClusters) {
      for (const category of cluster.recommendedFixCategories) {
        if (!combinedCategories.includes(category)) {
          combinedCategories.push(category);
        }
      }
    }

    const title: string = LlmQualityFixSummary.buildTitle({
      primary,
      clusterCount: finalizedClusters.length,
      serviceName: resolvedServiceName,
    });
    const request: string = LlmQualityFixSummary.renderRequestMarkdown({
      serviceName: resolvedServiceName,
      clusters: finalizedClusters,
      recommendedFixCategories: combinedCategories,
    });
    const evalFrameworkHint: string = options.evalFrameworkHint
      ? LlmQualityFixSummary.sanitizeLabel(options.evalFrameworkHint, 60)
      : "";

    const rawContext: LlmQualityFixTaskContext = {
      title,
      request,
      primaryFailureMode: primary.failureMode,
      clusters: finalizedClusters,
      recommendedFixCategories: combinedCategories,
      privacyRedacted: true,
      ...(resolvedServiceId ? { serviceId: resolvedServiceId } : {}),
      ...(resolvedServiceName ? { serviceName: resolvedServiceName } : {}),
      ...(primary.model ? { model: primary.model } : {}),
      ...(primary.operationName
        ? { operationName: primary.operationName }
        : {}),
      ...(primary.agentName ? { agentName: primary.agentName } : {}),
      ...(primary.provider ? { provider: primary.provider } : {}),
      ...(primary.insightId || dedupedInsightIds[0]
        ? { primaryInsightId: primary.insightId || dedupedInsightIds[0] }
        : {}),
      ...(dedupedInsightIds.length > 0
        ? { insightIds: dedupedInsightIds }
        : {}),
      ...(dedupedTargetPaths.length > 0
        ? { targetPaths: dedupedTargetPaths }
        : {}),
      ...(evalFrameworkHint ? { evalFrameworkHint } : {}),
      ...(options.insightUrl ? { insightUrl: options.insightUrl } : {}),
    };

    // Round-trip through defensive parser so wire invariants are guaranteed.
    return getLlmQualityFixTaskContext(rawContext);
  }

  private static extractServiceId(input: LlmQualityInsightInput): string {
    const candidate: string | undefined =
      input.serviceId ||
      input.evidence.llmBadAnswer?.serviceId ||
      input.evidence.llmToolLoop?.serviceId ||
      input.evidence.llmCostRegression?.serviceId;

    return normalizeId(candidate);
  }

  private static extractServiceName(input: LlmQualityInsightInput): string {
    const candidate: string | undefined =
      input.serviceName ||
      input.evidence.llmBadAnswer?.serviceName ||
      input.evidence.llmToolLoop?.serviceName ||
      input.evidence.llmCostRegression?.serviceName;

    return LlmQualityFixSummary.sanitizeLabel(candidate);
  }

  private static getOrCreateCluster(
    clusterMap: Map<string, MutableCluster>,
    data: {
      key: string;
      clusterId: string;
      failureMode: LlmQualityFailureMode;
      insightType: string;
      model?: string | undefined;
      operationName?: string | undefined;
      agentName?: string | undefined;
      provider?: string | undefined;
    },
  ): MutableCluster {
    const existing: MutableCluster | undefined = clusterMap.get(data.key);

    if (existing) {
      if (!existing.provider && data.provider) {
        existing.provider = data.provider;
      }

      return existing;
    }

    const created: MutableCluster = {
      clusterId: data.clusterId,
      failureMode: data.failureMode,
      insightType: data.insightType,
      insightIds: [],
      model: data.model,
      operationName: data.operationName,
      agentName: data.agentName,
      provider: data.provider,
      callCount: 0,
      badAnswerCount: 0,
      weightedBaselineBadAnswerRateNumerator: 0,
      weightedBaselineCalls: 0,
      maxRateMultiplier: 0,
      issueBreakdown: {
        failed: 0,
        refused: 0,
        cutOff: 0,
        empty: 0,
        flagged: 0,
      },
      finishReasonCounts: new Map<string, number>(),
      evalNotes: [],
      toolErrorCategories: [],
      maxConsecutiveRepeats: 0,
      maxRepeatedCallsInConversation: 0,
      affectedConversationCount: 0,
      recentConversationCount: 0,
      weightedRecentTurnsNumerator: 0,
      weightedBaselineTurnsNumerator: 0,
      baselineConversationCount: 0,
      recentTotalCostUsd: 0,
      baselineTotalCostUsd: 0,
      costBaselineCalls: 0,
      recentTotalTokens: 0,
      baselineTotalTokens: 0,
      recentInputTokens: 0,
      recentOutputTokens: 0,
      estimatedDailyCostIncreaseUsd: 0,
    };

    clusterMap.set(data.key, created);

    return created;
  }

  private static mergeBadAnswerEvidence(data: {
    clusterMap: Map<string, MutableCluster>;
    evidence: LlmBadAnswerInsightEvidence;
    insightId: string;
    evalNotes: Array<string>;
    toolErrorCategories: Array<string>;
  }): void {
    const ev: LlmBadAnswerInsightEvidence = data.evidence;
    const model: string | undefined =
      LlmQualityFixSummary.sanitizeLabel(ev.model) || undefined;
    const operationName: string | undefined =
      LlmQualityFixSummary.sanitizeLabel(ev.operationName) || undefined;
    const provider: string | undefined =
      LlmQualityFixSummary.sanitizeLabel(ev.provider) || undefined;
    const keyParts: Array<string> = [
      "bad-answer",
      normalizeClusterKeyPart(model),
      normalizeClusterKeyPart(operationName),
    ];
    const key: string = keyParts.join(":");
    const cluster: MutableCluster = LlmQualityFixSummary.getOrCreateCluster(
      data.clusterMap,
      {
        key,
        clusterId: computeClusterId(keyParts),
        failureMode: LlmQualityFailureMode.BadAnswerSpike,
        insightType: AIInsightType.LlmBadAnswerSpike,
        model,
        operationName,
        provider,
      },
    );

    if (data.insightId) {
      cluster.insightIds.push(data.insightId);
    }

    const recentCalls: number = toNonNegativeInt(ev.recentCallCount);
    const recentBad: number = Math.min(
      recentCalls > 0 ? recentCalls : Number.MAX_SAFE_INTEGER,
      toNonNegativeInt(ev.recentBadAnswerCount),
    );
    const baselineCalls: number = toNonNegativeInt(ev.baselineCallCount);
    const baselineRate: number = Math.min(
      100,
      toNonNegativeFloat(ev.baselineBadAnswerRatePercent),
    );

    cluster.callCount += recentCalls;
    cluster.badAnswerCount += recentBad;

    if (baselineCalls > 0) {
      cluster.weightedBaselineBadAnswerRateNumerator +=
        baselineRate * baselineCalls;
      cluster.weightedBaselineCalls += baselineCalls;
    } else if (baselineRate > 0 && cluster.weightedBaselineCalls === 0) {
      cluster.weightedBaselineBadAnswerRateNumerator += baselineRate;
      cluster.weightedBaselineCalls += 1;
    }

    cluster.maxRateMultiplier = Math.max(
      cluster.maxRateMultiplier,
      toNonNegativeFloat(ev.rateMultiplier),
    );

    if (ev.issueBreakdown) {
      cluster.issueBreakdown.failed += toNonNegativeInt(
        ev.issueBreakdown.failed,
      );
      cluster.issueBreakdown.refused += toNonNegativeInt(
        ev.issueBreakdown.refused,
      );
      cluster.issueBreakdown.cutOff += toNonNegativeInt(
        ev.issueBreakdown.cutOff,
      );
      cluster.issueBreakdown.empty += toNonNegativeInt(ev.issueBreakdown.empty);
      cluster.issueBreakdown.flagged += toNonNegativeInt(
        ev.issueBreakdown.flagged,
      );
    }

    for (const item of ev.topFinishReasons || []) {
      const reason: string | undefined =
        LlmQualityFixSummary.sanitizeFinishReason(
          (item as LlmFinishReasonCountEvidence)?.reason,
        );
      const count: number = toNonNegativeInt(
        (item as LlmFinishReasonCountEvidence)?.count,
      );

      if (reason && count > 0) {
        cluster.finishReasonCounts.set(
          reason,
          (cluster.finishReasonCounts.get(reason) || 0) + count,
        );
      }
    }

    cluster.evalNotes.push(...data.evalNotes);
    cluster.toolErrorCategories.push(...data.toolErrorCategories);

    if (!cluster.sampleTraceId) {
      cluster.sampleTraceId = LlmQualityFixSummary.sanitizeTraceId(
        ev.sampleTraceId,
      );
    }
  }

  private static mergeToolLoopEvidence(data: {
    clusterMap: Map<string, MutableCluster>;
    evidence: LlmToolLoopInsightEvidence;
    insightId: string;
    evalNotes: Array<string>;
    toolErrorCategories: Array<string>;
  }): void {
    const ev: LlmToolLoopInsightEvidence = data.evidence;
    const model: string | undefined =
      LlmQualityFixSummary.sanitizeLabel(ev.model) || undefined;
    const agentName: string | undefined =
      LlmQualityFixSummary.sanitizeLabel(ev.agentName) || undefined;
    const provider: string | undefined =
      LlmQualityFixSummary.sanitizeLabel(ev.provider) || undefined;
    const primaryTool: LlmLoopedToolEvidence | undefined =
      ev.topLoopedTools?.[0];
    const loopedToolName: string | undefined =
      LlmQualityFixSummary.sanitizeLabel(
        ev.loopedToolName || primaryTool?.toolName,
      ) || undefined;
    const loopedSignatureHash: string | undefined =
      LlmQualityFixSummary.sanitizeSignatureHash(
        ev.loopedSignatureHash || primaryTool?.signatureHash,
      );

    const keyParts: Array<string> = [
      "tool-loop",
      normalizeClusterKeyPart(agentName),
      normalizeClusterKeyPart(loopedToolName),
      normalizeClusterKeyPart(loopedSignatureHash),
    ];
    const key: string = keyParts.join(":");
    const cluster: MutableCluster = LlmQualityFixSummary.getOrCreateCluster(
      data.clusterMap,
      {
        key,
        clusterId: computeClusterId(keyParts),
        failureMode: LlmQualityFailureMode.ToolLoop,
        insightType: AIInsightType.LlmToolLoop,
        model,
        agentName,
        provider,
      },
    );

    if (data.insightId) {
      cluster.insightIds.push(data.insightId);
    }

    if (!cluster.loopedToolName && loopedToolName) {
      cluster.loopedToolName = loopedToolName;
    }

    if (!cluster.loopedSignatureHash && loopedSignatureHash) {
      cluster.loopedSignatureHash = loopedSignatureHash;
    }

    if (!cluster.toolLoopMode) {
      cluster.toolLoopMode = ev.detectionMode;
    } else if (cluster.toolLoopMode !== ev.detectionMode) {
      cluster.toolLoopMode = "both";
    }

    const totalLoopCalls: number = toNonNegativeInt(
      ev.totalLoopToolCalls ?? primaryTool?.totalLoopToolCalls,
    );

    cluster.callCount += totalLoopCalls;
    cluster.maxConsecutiveRepeats = Math.max(
      cluster.maxConsecutiveRepeats,
      toNonNegativeInt(
        ev.maxConsecutiveRepeats ?? primaryTool?.maxConsecutiveRepeats,
      ),
    );
    cluster.maxRepeatedCallsInConversation = Math.max(
      cluster.maxRepeatedCallsInConversation,
      toNonNegativeInt(
        ev.maxRepeatedCallsInConversation ??
          primaryTool?.maxRepeatedCallsInConversation,
      ),
    );
    cluster.affectedConversationCount += toNonNegativeInt(
      ev.affectedConversationCount ?? primaryTool?.affectedConversationCount,
    );

    const recentConvs: number = toNonNegativeInt(ev.recentConversationCount);
    const recentAvgTurns: number = toNonNegativeFloat(
      ev.recentAvgTurnsPerConversation,
    );

    if (recentConvs > 0 && recentAvgTurns > 0) {
      cluster.recentConversationCount += recentConvs;
      cluster.weightedRecentTurnsNumerator += recentAvgTurns * recentConvs;
    } else if (recentAvgTurns > 0 && cluster.recentConversationCount === 0) {
      cluster.recentConversationCount += 1;
      cluster.weightedRecentTurnsNumerator += recentAvgTurns;
    }

    const baselineConvs: number = toNonNegativeInt(
      ev.baselineConversationCount,
    );
    const baselineAvgTurns: number = toNonNegativeFloat(
      ev.baselineAvgTurnsPerConversation,
    );

    if (baselineConvs > 0 && baselineAvgTurns > 0) {
      cluster.baselineConversationCount += baselineConvs;
      cluster.weightedBaselineTurnsNumerator +=
        baselineAvgTurns * baselineConvs;
    } else if (
      baselineAvgTurns > 0 &&
      cluster.baselineConversationCount === 0
    ) {
      cluster.baselineConversationCount += 1;
      cluster.weightedBaselineTurnsNumerator += baselineAvgTurns;
    }

    cluster.evalNotes.push(...data.evalNotes);
    cluster.toolErrorCategories.push(...data.toolErrorCategories);

    if (!cluster.sampleTraceId) {
      cluster.sampleTraceId = LlmQualityFixSummary.sanitizeTraceId(
        ev.sampleTraceId,
      );
    }
  }

  private static mergeCostRegressionEvidence(data: {
    clusterMap: Map<string, MutableCluster>;
    evidence: LlmCostRegressionInsightEvidence;
    insightId: string;
    evalNotes: Array<string>;
    toolErrorCategories: Array<string>;
  }): void {
    const ev: LlmCostRegressionInsightEvidence = data.evidence;
    const model: string | undefined =
      LlmQualityFixSummary.sanitizeLabel(ev.model) || undefined;
    const operationName: string | undefined =
      LlmQualityFixSummary.sanitizeLabel(ev.operationName) || undefined;
    const provider: string | undefined =
      LlmQualityFixSummary.sanitizeLabel(ev.provider) || undefined;
    const keyParts: Array<string> = [
      "cost-regression",
      normalizeClusterKeyPart(model),
      normalizeClusterKeyPart(operationName),
      normalizeClusterKeyPart(ev.regressionDriver),
    ];
    const key: string = keyParts.join(":");
    const cluster: MutableCluster = LlmQualityFixSummary.getOrCreateCluster(
      data.clusterMap,
      {
        key,
        clusterId: computeClusterId(keyParts),
        failureMode: LlmQualityFailureMode.CostRegression,
        insightType: AIInsightType.LlmCostRegression,
        model,
        operationName,
        provider,
      },
    );

    if (data.insightId) {
      cluster.insightIds.push(data.insightId);
    }

    if (!cluster.regressionDriver) {
      cluster.regressionDriver = ev.regressionDriver;
    }

    const recentCalls: number = toNonNegativeInt(ev.recentCallCount);
    const baselineCalls: number = toNonNegativeInt(ev.baselineCallCount);
    const recentCost: number =
      toNonNegativeFloat(ev.recentTotalCostUsd) ||
      toNonNegativeFloat(ev.recentAvgCostPerCallUsd) * Math.max(1, recentCalls);
    const baselineCost: number =
      toNonNegativeFloat(ev.baselineTotalCostUsd) ||
      toNonNegativeFloat(ev.baselineAvgCostPerCallUsd) *
        Math.max(1, baselineCalls);

    cluster.callCount += recentCalls;
    cluster.costBaselineCalls += baselineCalls;
    cluster.recentTotalCostUsd += recentCost;
    cluster.baselineTotalCostUsd += baselineCost;
    cluster.recentTotalTokens +=
      toNonNegativeFloat(ev.recentAvgTokensPerCall) * Math.max(1, recentCalls);
    cluster.baselineTotalTokens +=
      toNonNegativeFloat(ev.baselineAvgTokensPerCall) *
      Math.max(1, baselineCalls);
    cluster.recentInputTokens +=
      toNonNegativeFloat(ev.recentAvgInputTokensPerCall) *
      Math.max(1, recentCalls);
    cluster.recentOutputTokens +=
      toNonNegativeFloat(ev.recentAvgOutputTokensPerCall) *
      Math.max(1, recentCalls);
    cluster.estimatedDailyCostIncreaseUsd += toNonNegativeFloat(
      ev.estimatedDailyCostIncreaseUsd,
    );

    if (
      ev.recentAvgCostPerConversationUsd !== undefined &&
      toNonNegativeFloat(ev.recentAvgCostPerConversationUsd) > 0
    ) {
      cluster.recentAvgCostPerConversationUsd = Math.max(
        cluster.recentAvgCostPerConversationUsd ?? 0,
        toNonNegativeFloat(ev.recentAvgCostPerConversationUsd),
      );
    }

    if (
      ev.baselineAvgCostPerConversationUsd !== undefined &&
      toNonNegativeFloat(ev.baselineAvgCostPerConversationUsd) > 0
    ) {
      cluster.baselineAvgCostPerConversationUsd = Math.max(
        cluster.baselineAvgCostPerConversationUsd ?? 0,
        toNonNegativeFloat(ev.baselineAvgCostPerConversationUsd),
      );
    }

    if (
      ev.recentAvgTokensPerConversation !== undefined &&
      toNonNegativeFloat(ev.recentAvgTokensPerConversation) > 0
    ) {
      cluster.recentAvgTokensPerConversation = Math.max(
        cluster.recentAvgTokensPerConversation ?? 0,
        toNonNegativeFloat(ev.recentAvgTokensPerConversation),
      );
    }

    if (
      ev.baselineAvgTokensPerConversation !== undefined &&
      toNonNegativeFloat(ev.baselineAvgTokensPerConversation) > 0
    ) {
      cluster.baselineAvgTokensPerConversation = Math.max(
        cluster.baselineAvgTokensPerConversation ?? 0,
        toNonNegativeFloat(ev.baselineAvgTokensPerConversation),
      );
    }

    cluster.evalNotes.push(...data.evalNotes);
    cluster.toolErrorCategories.push(...data.toolErrorCategories);
  }

  private static finalizeCluster(c: MutableCluster): LlmQualityFailureCluster {
    const insightIds: Array<string> = dedupeStrings(
      c.insightIds,
      MAX_LLM_QUALITY_INSIGHT_IDS,
    );
    const finishReasons: Array<LlmQualityFinishReasonSummary> = Array.from(
      c.finishReasonCounts.entries(),
    )
      .map(
        ([reason, count]: [string, number]): LlmQualityFinishReasonSummary => {
          return { reason, count };
        },
      )
      .sort(
        (
          a: LlmQualityFinishReasonSummary,
          b: LlmQualityFinishReasonSummary,
        ): number => {
          if (b.count !== a.count) {
            return b.count - a.count;
          }

          return compareAscii(a.reason, b.reason);
        },
      )
      .slice(0, MAX_LLM_QUALITY_FINISH_REASONS);

    const evalNotes: Array<string> = dedupeStrings(
      c.evalNotes,
      MAX_LLM_QUALITY_EVAL_NOTES,
    );
    const toolErrorCategories: Array<string> = dedupeStrings(
      c.toolErrorCategories,
      MAX_LLM_QUALITY_TOOL_ERRORS,
    );

    const hasIssueBreakdown: boolean =
      c.issueBreakdown.failed +
        c.issueBreakdown.refused +
        c.issueBreakdown.cutOff +
        c.issueBreakdown.empty +
        c.issueBreakdown.flagged >
      0;
    const topIssue: string | undefined = hasIssueBreakdown
      ? LlmQualityFixSummary.pickTopIssue(c.issueBreakdown)
      : undefined;

    const badAnswerRatePercent: number | undefined =
      c.failureMode === LlmQualityFailureMode.BadAnswerSpike && c.callCount > 0
        ? roundTo((c.badAnswerCount / c.callCount) * 100, 2)
        : undefined;
    const baselineBadAnswerRatePercent: number | undefined =
      c.failureMode === LlmQualityFailureMode.BadAnswerSpike &&
      c.weightedBaselineCalls > 0
        ? roundTo(
            c.weightedBaselineBadAnswerRateNumerator / c.weightedBaselineCalls,
            2,
          )
        : undefined;

    const recentAvgTurnsPerConversation: number | undefined =
      c.failureMode === LlmQualityFailureMode.ToolLoop &&
      c.recentConversationCount > 0 &&
      c.weightedRecentTurnsNumerator > 0
        ? roundTo(c.weightedRecentTurnsNumerator / c.recentConversationCount, 2)
        : undefined;
    const baselineAvgTurnsPerConversation: number | undefined =
      c.failureMode === LlmQualityFailureMode.ToolLoop &&
      c.baselineConversationCount > 0 &&
      c.weightedBaselineTurnsNumerator > 0
        ? roundTo(
            c.weightedBaselineTurnsNumerator / c.baselineConversationCount,
            2,
          )
        : undefined;

    const recentCallDivisor: number = Math.max(1, c.callCount);
    const baselineCallDivisor: number = Math.max(1, c.costBaselineCalls);
    const recentAvgCostPerCallUsd: number | undefined =
      c.failureMode === LlmQualityFailureMode.CostRegression &&
      c.recentTotalCostUsd > 0
        ? roundTo(c.recentTotalCostUsd / recentCallDivisor, 6)
        : undefined;
    const baselineAvgCostPerCallUsd: number | undefined =
      c.failureMode === LlmQualityFailureMode.CostRegression &&
      c.baselineTotalCostUsd > 0
        ? roundTo(c.baselineTotalCostUsd / baselineCallDivisor, 6)
        : undefined;
    const recentAvgTokensPerCall: number | undefined =
      c.failureMode === LlmQualityFailureMode.CostRegression &&
      c.recentTotalTokens > 0
        ? roundTo(c.recentTotalTokens / recentCallDivisor, 2)
        : undefined;
    const baselineAvgTokensPerCall: number | undefined =
      c.failureMode === LlmQualityFailureMode.CostRegression &&
      c.baselineTotalTokens > 0
        ? roundTo(c.baselineTotalTokens / baselineCallDivisor, 2)
        : undefined;
    const recentAvgInputTokensPerCall: number | undefined =
      c.failureMode === LlmQualityFailureMode.CostRegression &&
      c.recentInputTokens > 0
        ? roundTo(c.recentInputTokens / recentCallDivisor, 2)
        : undefined;
    const recentAvgOutputTokensPerCall: number | undefined =
      c.failureMode === LlmQualityFailureMode.CostRegression &&
      c.recentOutputTokens > 0
        ? roundTo(c.recentOutputTokens / recentCallDivisor, 2)
        : undefined;

    const recommendedFixCategories: Array<LlmQualityFixCategory> =
      LlmQualityFixSummary.recommendFixCategoriesForCluster({
        failureMode: c.failureMode,
        topIssue,
        finishReasons,
        toolLoopMode: c.toolLoopMode,
        regressionDriver: c.regressionDriver,
        recentAvgInputTokensPerCall,
        recentAvgOutputTokensPerCall,
      });

    return {
      clusterId: c.clusterId,
      failureMode: c.failureMode,
      insightType: c.insightType,
      callCount: c.callCount,
      recommendedFixCategories,
      ...(insightIds[0] ? { insightId: insightIds[0] } : {}),
      ...(insightIds.length > 0 ? { insightIds } : {}),
      ...(c.model ? { model: c.model } : {}),
      ...(c.operationName ? { operationName: c.operationName } : {}),
      ...(c.agentName ? { agentName: c.agentName } : {}),
      ...(c.provider ? { provider: c.provider } : {}),
      ...(c.failureMode === LlmQualityFailureMode.BadAnswerSpike
        ? {
            badAnswerCount: c.badAnswerCount,
            ...(badAnswerRatePercent !== undefined
              ? { badAnswerRatePercent }
              : {}),
            ...(baselineBadAnswerRatePercent !== undefined
              ? { baselineBadAnswerRatePercent }
              : {}),
            ...(c.maxRateMultiplier > 0
              ? { rateMultiplier: roundTo(c.maxRateMultiplier, 2) }
              : {}),
            ...(topIssue ? { topIssue } : {}),
            ...(hasIssueBreakdown ? { issueBreakdown: c.issueBreakdown } : {}),
          }
        : {}),
      ...(finishReasons.length > 0 ? { finishReasons } : {}),
      ...(evalNotes.length > 0 ? { evalNotes } : {}),
      ...(toolErrorCategories.length > 0 ? { toolErrorCategories } : {}),
      ...(c.toolLoopMode ? { toolLoopMode: c.toolLoopMode } : {}),
      ...(c.loopedToolName ? { loopedToolName: c.loopedToolName } : {}),
      ...(c.loopedSignatureHash
        ? { loopedSignatureHash: c.loopedSignatureHash }
        : {}),
      ...(c.maxConsecutiveRepeats > 0
        ? { maxConsecutiveRepeats: c.maxConsecutiveRepeats }
        : {}),
      ...(c.maxRepeatedCallsInConversation > 0
        ? {
            maxRepeatedCallsInConversation: c.maxRepeatedCallsInConversation,
          }
        : {}),
      ...(c.affectedConversationCount > 0
        ? { affectedConversationCount: c.affectedConversationCount }
        : {}),
      ...(c.recentConversationCount > 0
        ? { recentConversationCount: c.recentConversationCount }
        : {}),
      ...(recentAvgTurnsPerConversation !== undefined
        ? { recentAvgTurnsPerConversation }
        : {}),
      ...(baselineAvgTurnsPerConversation !== undefined
        ? { baselineAvgTurnsPerConversation }
        : {}),
      ...(c.regressionDriver ? { regressionDriver: c.regressionDriver } : {}),
      ...(recentAvgCostPerCallUsd !== undefined
        ? { recentAvgCostPerCallUsd }
        : {}),
      ...(baselineAvgCostPerCallUsd !== undefined
        ? { baselineAvgCostPerCallUsd }
        : {}),
      ...(recentAvgTokensPerCall !== undefined
        ? { recentAvgTokensPerCall }
        : {}),
      ...(baselineAvgTokensPerCall !== undefined
        ? { baselineAvgTokensPerCall }
        : {}),
      ...(recentAvgInputTokensPerCall !== undefined
        ? { recentAvgInputTokensPerCall }
        : {}),
      ...(recentAvgOutputTokensPerCall !== undefined
        ? { recentAvgOutputTokensPerCall }
        : {}),
      ...(c.recentAvgCostPerConversationUsd !== undefined
        ? {
            recentAvgCostPerConversationUsd: roundTo(
              c.recentAvgCostPerConversationUsd,
              6,
            ),
          }
        : {}),
      ...(c.baselineAvgCostPerConversationUsd !== undefined
        ? {
            baselineAvgCostPerConversationUsd: roundTo(
              c.baselineAvgCostPerConversationUsd,
              6,
            ),
          }
        : {}),
      ...(c.recentAvgTokensPerConversation !== undefined
        ? {
            recentAvgTokensPerConversation: roundTo(
              c.recentAvgTokensPerConversation,
              2,
            ),
          }
        : {}),
      ...(c.baselineAvgTokensPerConversation !== undefined
        ? {
            baselineAvgTokensPerConversation: roundTo(
              c.baselineAvgTokensPerConversation,
              2,
            ),
          }
        : {}),
      ...(c.estimatedDailyCostIncreaseUsd > 0
        ? {
            estimatedDailyCostIncreaseUsd: roundTo(
              c.estimatedDailyCostIncreaseUsd,
              2,
            ),
          }
        : {}),
      ...(c.sampleTraceId ? { sampleTraceId: c.sampleTraceId } : {}),
    };
  }

  private static clusterImpactScore(cluster: LlmQualityFailureCluster): number {
    if (cluster.failureMode === LlmQualityFailureMode.BadAnswerSpike) {
      return (
        (cluster.badAnswerRatePercent ?? 0) * 10 +
        (cluster.badAnswerCount ?? 0) * 2
      );
    }

    if (cluster.failureMode === LlmQualityFailureMode.ToolLoop) {
      return (
        (cluster.maxRepeatedCallsInConversation ?? 0) * 25 +
        (cluster.affectedConversationCount ?? 0) * 15 +
        (cluster.recentAvgTurnsPerConversation ?? 0) * 10
      );
    }

    return (
      (cluster.estimatedDailyCostIncreaseUsd ?? 0) * 5 +
      (cluster.recentAvgTokensPerCall ?? 0) / 100
    );
  }

  private static compareClusters(
    a: LlmQualityFailureCluster,
    b: LlmQualityFailureCluster,
  ): number {
    const scoreDiff: number =
      LlmQualityFixSummary.clusterImpactScore(b) -
      LlmQualityFixSummary.clusterImpactScore(a);

    if (scoreDiff !== 0) {
      return scoreDiff;
    }

    return compareAscii(a.clusterId, b.clusterId);
  }

  private static buildTitle(data: {
    primary: LlmQualityFailureCluster;
    clusterCount: number;
    serviceName?: string | undefined;
  }): string {
    const p: LlmQualityFailureCluster = data.primary;
    const scopeParts: Array<string> = [];

    if (p.operationName) {
      scopeParts.push(p.operationName);
    } else if (p.agentName) {
      scopeParts.push(p.agentName);
    } else if (p.loopedToolName) {
      scopeParts.push(p.loopedToolName);
    }

    if (p.model) {
      scopeParts.push(p.model);
    }

    const scopeLabel: string =
      scopeParts.join(" on ") || data.serviceName || "AI application";

    let rawTitle: string;

    if (p.failureMode === LlmQualityFailureMode.BadAnswerSpike) {
      const issueLabel: string = p.topIssue ? ` (${p.topIssue})` : "";
      rawTitle = `Fix LLM bad-answer spike${issueLabel} for ${scopeLabel} and add golden eval test`;
    } else if (p.failureMode === LlmQualityFailureMode.ToolLoop) {
      rawTitle = p.loopedToolName
        ? `Fix agent tool loop on ${p.loopedToolName} and add golden eval test`
        : `Fix excessive agent turns in ${scopeLabel} and add golden eval test`;
    } else {
      rawTitle = `Fix LLM cost/token regression for ${scopeLabel} and add golden eval test`;
    }

    if (data.clusterCount > 1) {
      rawTitle = `${rawTitle} (+${data.clusterCount - 1} related clusters)`;
    }

    return untrustedLine(rawTitle, MAX_TITLE_LENGTH);
  }

  private static renderRequestMarkdown(data: {
    serviceName?: string | undefined;
    clusters: ReadonlyArray<LlmQualityFailureCluster>;
    recommendedFixCategories: ReadonlyArray<LlmQualityFixCategory>;
  }): string {
    const lines: Array<string> = [
      `Synthesize deterministic golden eval regression tests and apply a minimal, scoped fix for the clustered production LLM failure signatures below${
        data.serviceName ? ` in service "${data.serviceName}"` : ""
      }.`,
      "",
      "All telemetry signals below are aggregate statistics and privacy-redacted metadata (zero raw end-user prompts, completions, raw tool arguments, or PII).",
      "",
    ];

    for (let i: number = 0; i < data.clusters.length; i++) {
      const c: LlmQualityFailureCluster = data.clusters[i]!;
      const headingTarget: string =
        [c.model, c.operationName, c.agentName, c.loopedToolName]
          .filter(Boolean)
          .join(" / ") || c.clusterId;

      lines.push(`### Cluster ${i + 1}: ${c.failureMode} (${headingTarget})`);

      if (c.provider) {
        lines.push(`- Provider: ${c.provider}`);
      }

      if (c.failureMode === LlmQualityFailureMode.BadAnswerSpike) {
        lines.push(
          `- Bad-answer rate: ${(c.badAnswerRatePercent ?? 0).toFixed(1)}% (${c.badAnswerCount ?? 0}/${c.callCount} calls) vs baseline ${(c.baselineBadAnswerRatePercent ?? 0).toFixed(1)}%`,
        );

        if (c.topIssue) {
          lines.push(`- Dominant issue: ${c.topIssue}`);
        }

        if (c.finishReasons && c.finishReasons.length > 0) {
          lines.push(
            `- Finish reasons: ${c.finishReasons
              .map((fr: LlmQualityFinishReasonSummary): string => {
                return `${fr.reason} (${fr.count})`;
              })
              .join(", ")}`,
          );
        }
      } else if (c.failureMode === LlmQualityFailureMode.ToolLoop) {
        if (c.loopedToolName) {
          lines.push(
            `- Looped tool: ${c.loopedToolName}${
              c.loopedSignatureHash
                ? ` (signature ${c.loopedSignatureHash})`
                : ""
            }`,
          );
          lines.push(
            `- Repeat counts: up to ${c.maxRepeatedCallsInConversation ?? 0} calls/conversation (${c.maxConsecutiveRepeats ?? 0} consecutive) across ${c.affectedConversationCount ?? 0} conversations`,
          );
        }

        if (c.recentAvgTurnsPerConversation !== undefined) {
          lines.push(
            `- Turns per conversation: ${c.recentAvgTurnsPerConversation.toFixed(1)} avg vs baseline ${(c.baselineAvgTurnsPerConversation ?? 0).toFixed(1)} avg`,
          );
        }
      } else {
        lines.push(
          `- Regression driver: ${c.regressionDriver || "cost_per_call"}`,
        );

        if (c.recentAvgCostPerCallUsd !== undefined) {
          lines.push(
            `- Avg cost per call: ${formatUsd(c.recentAvgCostPerCallUsd)} vs baseline ${formatUsd(c.baselineAvgCostPerCallUsd ?? 0)}`,
          );
        }

        if (c.recentAvgTokensPerCall !== undefined) {
          lines.push(
            `- Avg tokens per call: ${Math.round(c.recentAvgTokensPerCall)} total${
              c.recentAvgInputTokensPerCall !== undefined ||
              c.recentAvgOutputTokensPerCall !== undefined
                ? ` (${Math.round(c.recentAvgInputTokensPerCall ?? 0)} input / ${Math.round(c.recentAvgOutputTokensPerCall ?? 0)} output)`
                : ""
            } vs baseline ${Math.round(c.baselineAvgTokensPerCall ?? 0)}`,
          );
        }

        if (
          c.estimatedDailyCostIncreaseUsd !== undefined &&
          c.estimatedDailyCostIncreaseUsd > 0
        ) {
          lines.push(
            `- Estimated daily spend increase: +${formatUsd(c.estimatedDailyCostIncreaseUsd)}/day`,
          );
        }
      }

      if (c.toolErrorCategories && c.toolErrorCategories.length > 0) {
        lines.push(
          `- Tool error categories: ${c.toolErrorCategories.join("; ")}`,
        );
      }

      if (c.evalNotes && c.evalNotes.length > 0) {
        lines.push(`- Redacted eval notes: ${c.evalNotes.join("; ")}`);
      }

      lines.push(
        `- Recommended fix levers: ${c.recommendedFixCategories.join(", ")}`,
      );
      lines.push("");
    }

    lines.push(
      `Recommended fix levers overall: ${data.recommendedFixCategories.join(", ")}.`,
    );

    return lines.join("\n").trim();
  }
}
