import { SpanStatus } from "../../../../../../Models/AnalyticsModels/Span";
import Service from "../../../../../../Models/DatabaseModels/Service";
import {
  LlmBadAnswerInsightEvidence,
  LlmBadAnswerIssueBreakdownEvidence,
  LlmFinishReasonCountEvidence,
} from "../../../../../../Types/AI/AIInsightEvidence";
import AIInsightSeverity from "../../../../../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../../../../../Types/AI/AIInsightType";
import AnalyticsTableName from "../../../../../../Types/AnalyticsDatabase/AnalyticsTableName";
import TableColumnType from "../../../../../../Types/AnalyticsDatabase/TableColumnType";
import OneUptimeDate from "../../../../../../Types/Date";
import Dictionary from "../../../../../../Types/Dictionary";
import { JSONObject } from "../../../../../../Types/JSON";
import ObjectID from "../../../../../../Types/ObjectID";
import {
  LlmAnswerIssue,
  LlmAnswerIssueUtil,
} from "../../../../../../Types/Telemetry/LlmAnswerIssue";
import { LlmFinishReasonAttributeKeys } from "../../../../../../Types/Telemetry/LlmConventions";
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
 * LlmBadAnswerSpikeDetector — deterministic sensor over OpenTelemetry
 * gen_ai.* answer spans. Flags (service, model, operation) slices where the
 * bad-answer rate (Failed, Refused, Cut off, Empty, or Flagged by
 * gen_ai.evaluation.result) jumps >= 2x AND >= +5pp above the slice's own
 * prior 24-hour baseline, subject to minimum sample floors.
 *
 * Strictly zero-LLM and privacy-preserving:
 *   - Enforces LlmConversationPrivacy.getRestrictedServiceIds (fails closed
 *     if the privacy lookup fails; restricted company-AI-tool services are
 *     excluded in SQL AND filtered in JS).
 *   - Stage 1 reads ONLY denormalized span metadata and aggregate counters
 *     (never prompts, completions, llmUserMessagePreview, or user identity).
 *   - Stage 2 (best-effort, ONLY for regressed slices) reads finish-reason
 *     tokens and accepts only short allowlisted/regex-safe tokens.
 */

export const LLM_BAD_ANSWER_RECENT_WINDOW_HOURS: number = 1;
export const LLM_BAD_ANSWER_BASELINE_WINDOW_HOURS: number = 24;
export const LLM_BAD_ANSWER_MIN_RECENT_CALLS: number = 20;
export const LLM_BAD_ANSWER_MIN_RECENT_BAD_ANSWERS: number = 5;
export const LLM_BAD_ANSWER_MIN_BASELINE_CALLS: number = 20;
export const LLM_BAD_ANSWER_MIN_RATE_MULTIPLIER: number = 2;
export const LLM_BAD_ANSWER_MIN_RATE_DELTA_PP: number = 5;
export const LLM_BAD_ANSWER_HIGH_SEVERITY_RATE_PERCENT: number = 25;
export const LLM_BAD_ANSWER_HIGH_SEVERITY_MULTIPLIER: number = 4;
export const LLM_BAD_ANSWER_MAX_INSIGHTS: number = 5;
export const LLM_BAD_ANSWER_MAX_ROWS: number = 500;
export const LLM_BAD_ANSWER_MAX_FINISH_REASONS: number = 5;

const TABLE_NAME: string = AnalyticsTableName.Span;

const QUERY_SETTINGS: string = getQuerySettings({
  maxExecutionTimeInSeconds: 30,
  timeoutOverflowMode: "throw",
  boundScanMemory: true,
});

const IS_FAILED_SQL: string = `(statusCode = ${SpanStatus.Error} OR has(llmIssues, '${LlmAnswerIssue.Failed}'))`;
const IS_BAD_ANSWER_SQL: string = `(statusCode = ${SpanStatus.Error} OR notEmpty(llmIssues))`;

const MAX_LABEL_LENGTH: number = 120;
const MAX_FINGERPRINT_PART_LENGTH: number = 80;
const SAFE_FINISH_REASON_REGEX: RegExp = /^[a-z0-9_.-]{1,40}$/;
const HEX_TRACE_ID_REGEX: RegExp = /^[0-9a-f]{16,64}$/;

export interface LlmBadAnswerSliceRow {
  serviceId: string;
  model: string;
  operationName: string;
  provider: string;
  recentCallCount: number;
  recentBadAnswerCount: number;
  baselineCallCount: number;
  baselineBadAnswerCount: number;
  issueBreakdown: LlmBadAnswerIssueBreakdownEvidence;
  sampleTraceId: string;
}

export interface LlmBadAnswerSpikeDecision {
  isSpike: boolean;
  recentRatePercent: number;
  baselineRatePercent: number;
  rateMultiplier: number;
  rateDeltaPercentagePoints: number;
  severity: AIInsightSeverity;
}

export interface LlmBadAnswerSpikeFinding {
  row: LlmBadAnswerSliceRow;
  decision: LlmBadAnswerSpikeDecision;
  topIssue: LlmAnswerIssue | undefined;
  topFinishReasons: Array<LlmFinishReasonCountEvidence>;
}

function roundTo4(value: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }

  return Math.round(value * 10000) / 10000;
}

function toNonNegativeInt(value: unknown): number {
  const num: number = typeof value === "number" ? value : Number(value ?? 0);

  if (!Number.isFinite(num) || num <= 0) {
    return 0;
  }

  return Math.floor(num);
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

export default class LlmBadAnswerSpikeDetector implements InsightDetector {
  public insightType: AIInsightType = AIInsightType.LlmBadAnswerSpike;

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
   * Parse finish reasons strictly into short, token-shaped codes (e.g.
   * "length", "content_filter", "max_tokens", "error"). Any free-text or
   * PII-bearing string is dropped outright.
   */
  public static parseFinishReasons(raw: unknown): Array<string> {
    if (!raw) {
      return [];
    }

    let candidates: Array<string> = [];

    if (Array.isArray(raw)) {
      candidates = raw
        .filter((entry: unknown): entry is string => {
          return typeof entry === "string";
        })
        .map((entry: string): string => {
          return entry.trim().toLowerCase();
        });
    } else if (typeof raw === "string") {
      const trimmed: string = raw.trim();

      if (!trimmed) {
        return [];
      }

      if (trimmed.startsWith("[")) {
        try {
          const parsed: unknown = JSON.parse(trimmed);

          if (Array.isArray(parsed)) {
            candidates = parsed
              .filter((entry: unknown): entry is string => {
                return typeof entry === "string";
              })
              .map((entry: string): string => {
                return entry.trim().toLowerCase();
              });
          }
        } catch {
          return [];
        }
      } else if (trimmed.includes(",")) {
        candidates = trimmed.split(",").map((part: string): string => {
          return part.trim().toLowerCase();
        });
      } else {
        candidates = [trimmed.toLowerCase()];
      }
    }

    const valid: Array<string> = [];

    for (const token of candidates) {
      if (SAFE_FINISH_REASON_REGEX.test(token)) {
        valid.push(token);
      }
    }

    return valid;
  }

  public static normalizeFingerprintPart(
    value: string | undefined | null,
  ): string {
    const sanitized: string = LlmBadAnswerSpikeDetector.sanitizeLabel(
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
    const modelKey: string = LlmBadAnswerSpikeDetector.normalizeFingerprintPart(
      input.model,
    );
    const operationKey: string =
      LlmBadAnswerSpikeDetector.normalizeFingerprintPart(input.operationName);

    return `llm-bad-answer:${serviceKey}:${modelKey}:${operationKey}`;
  }

  /*
   * Pure decision: bad-answer spike iff
   *   recentCallCount >= LLM_BAD_ANSWER_MIN_RECENT_CALLS
   *   AND recentBadAnswerCount >= LLM_BAD_ANSWER_MIN_RECENT_BAD_ANSWERS
   *   AND baselineCallCount >= LLM_BAD_ANSWER_MIN_BASELINE_CALLS
   *   AND rateDeltaPercentagePoints >= LLM_BAD_ANSWER_MIN_RATE_DELTA_PP
   *   AND rateMultiplier >= LLM_BAD_ANSWER_MIN_RATE_MULTIPLIER * effectiveSensitivity
   *
   * When baselineBadAnswerCount === 0 (0% baseline bad answers over >= 20
   * calls), a continuity floor of max(0.5 / baselineCallCount, 0.001) keeps
   * rateMultiplier finite and JSON-serializable while requiring a genuine
   * jump.
   */
  public static evaluateSpike(input: {
    recentCallCount: number;
    recentBadAnswerCount: number;
    baselineCallCount: number;
    baselineBadAnswerCount: number;
    sensitivityMultiplier?: number | undefined;
  }): LlmBadAnswerSpikeDecision {
    const effectiveSensitivity: number =
      input.sensitivityMultiplier !== undefined &&
      Number.isFinite(input.sensitivityMultiplier) &&
      input.sensitivityMultiplier > 1
        ? input.sensitivityMultiplier
        : 1;

    const recentCalls: number = toNonNegativeInt(input.recentCallCount);
    const recentBad: number = Math.min(
      recentCalls,
      toNonNegativeInt(input.recentBadAnswerCount),
    );
    const baselineCalls: number = toNonNegativeInt(input.baselineCallCount);
    const baselineBad: number = Math.min(
      baselineCalls,
      toNonNegativeInt(input.baselineBadAnswerCount),
    );

    const recentRatePercent: number =
      recentCalls > 0 ? roundTo4((recentBad / recentCalls) * 100) : 0;
    const baselineRatePercent: number =
      baselineCalls > 0 ? roundTo4((baselineBad / baselineCalls) * 100) : 0;
    const rateDeltaPercentagePoints: number = roundTo4(
      recentRatePercent - baselineRatePercent,
    );

    let rateMultiplier: number = 0;

    if (recentCalls > 0 && baselineCalls > 0 && recentBad > 0) {
      if (baselineRatePercent > 0) {
        rateMultiplier = roundTo4(recentRatePercent / baselineRatePercent);
      } else {
        const floorRatePercent: number = Math.max(
          (0.5 / baselineCalls) * 100,
          0.1,
        );
        rateMultiplier = roundTo4(recentRatePercent / floorRatePercent);
      }
    }

    const minMultiplier: number =
      LLM_BAD_ANSWER_MIN_RATE_MULTIPLIER * effectiveSensitivity;

    const isSpike: boolean =
      recentCalls >= LLM_BAD_ANSWER_MIN_RECENT_CALLS &&
      recentBad >= LLM_BAD_ANSWER_MIN_RECENT_BAD_ANSWERS &&
      baselineCalls >= LLM_BAD_ANSWER_MIN_BASELINE_CALLS &&
      rateDeltaPercentagePoints >= LLM_BAD_ANSWER_MIN_RATE_DELTA_PP &&
      rateMultiplier >= minMultiplier;

    const severity: AIInsightSeverity =
      recentRatePercent >= LLM_BAD_ANSWER_HIGH_SEVERITY_RATE_PERCENT ||
      rateMultiplier >= LLM_BAD_ANSWER_HIGH_SEVERITY_MULTIPLIER
        ? AIInsightSeverity.High
        : AIInsightSeverity.Medium;

    return {
      isSpike,
      recentRatePercent,
      baselineRatePercent,
      rateMultiplier,
      rateDeltaPercentagePoints,
      severity,
    };
  }

  public static pickTopIssue(
    breakdown: LlmBadAnswerIssueBreakdownEvidence,
  ): LlmAnswerIssue | undefined {
    const counts: Array<[LlmAnswerIssue, number]> = [
      [LlmAnswerIssue.Failed, toNonNegativeInt(breakdown.failed)],
      [LlmAnswerIssue.Refused, toNonNegativeInt(breakdown.refused)],
      [LlmAnswerIssue.CutOff, toNonNegativeInt(breakdown.cutOff)],
      [LlmAnswerIssue.Empty, toNonNegativeInt(breakdown.empty)],
      [LlmAnswerIssue.Flagged, toNonNegativeInt(breakdown.flagged)],
    ];

    let bestIssue: LlmAnswerIssue | undefined = undefined;
    let bestCount: number = 0;

    for (const [issue, count] of counts) {
      if (count > bestCount) {
        bestCount = count;
        bestIssue = issue;
      }
    }

    return bestIssue;
  }

  public static evaluateRows(input: {
    rows: ReadonlyArray<LlmBadAnswerSliceRow>;
    restrictedServiceIds?: ReadonlySet<string> | undefined;
    sensitivityMultiplier?: number | undefined;
  }): Array<LlmBadAnswerSpikeFinding> {
    const restricted: ReadonlySet<string> =
      input.restrictedServiceIds || new Set<string>();
    const findings: Array<LlmBadAnswerSpikeFinding> = [];

    for (const row of input.rows) {
      const normalizedServiceId: string = row.serviceId.trim().toLowerCase();

      if (!normalizedServiceId || restricted.has(normalizedServiceId)) {
        continue;
      }

      const decision: LlmBadAnswerSpikeDecision =
        LlmBadAnswerSpikeDetector.evaluateSpike({
          recentCallCount: row.recentCallCount,
          recentBadAnswerCount: row.recentBadAnswerCount,
          baselineCallCount: row.baselineCallCount,
          baselineBadAnswerCount: row.baselineBadAnswerCount,
          sensitivityMultiplier: input.sensitivityMultiplier,
        });

      if (!decision.isSpike) {
        continue;
      }

      findings.push({
        row,
        decision,
        topIssue: LlmBadAnswerSpikeDetector.pickTopIssue(row.issueBreakdown),
        topFinishReasons: [],
      });
    }

    findings.sort(
      (a: LlmBadAnswerSpikeFinding, b: LlmBadAnswerSpikeFinding): number => {
        if (
          b.decision.rateDeltaPercentagePoints !==
          a.decision.rateDeltaPercentagePoints
        ) {
          return (
            b.decision.rateDeltaPercentagePoints -
            a.decision.rateDeltaPercentagePoints
          );
        }

        if (b.row.recentBadAnswerCount !== a.row.recentBadAnswerCount) {
          return b.row.recentBadAnswerCount - a.row.recentBadAnswerCount;
        }

        if (b.decision.rateMultiplier !== a.decision.rateMultiplier) {
          return b.decision.rateMultiplier - a.decision.rateMultiplier;
        }

        return compareAscii(
          LlmBadAnswerSpikeDetector.buildFingerprint({
            serviceId: a.row.serviceId,
            model: a.row.model,
            operationName: a.row.operationName,
          }),
          LlmBadAnswerSpikeDetector.buildFingerprint({
            serviceId: b.row.serviceId,
            model: b.row.model,
            operationName: b.row.operationName,
          }),
        );
      },
    );

    return findings.slice(0, LLM_BAD_ANSWER_MAX_INSIGHTS);
  }

  public static readRow(raw: JSONObject): LlmBadAnswerSliceRow {
    return {
      serviceId: readStringValue(raw["serviceId"]),
      model: readStringValue(raw["model"]),
      operationName: readStringValue(raw["operationName"]),
      provider: readStringValue(raw["provider"]),
      recentCallCount: toNonNegativeInt(raw["recentCallCount"]),
      recentBadAnswerCount: toNonNegativeInt(raw["recentBadAnswerCount"]),
      baselineCallCount: toNonNegativeInt(raw["baselineCallCount"]),
      baselineBadAnswerCount: toNonNegativeInt(raw["baselineBadAnswerCount"]),
      issueBreakdown: {
        failed: toNonNegativeInt(raw["failedCount"]),
        refused: toNonNegativeInt(raw["refusedCount"]),
        cutOff: toNonNegativeInt(raw["cutOffCount"]),
        empty: toNonNegativeInt(raw["emptyCount"]),
        flagged: toNonNegativeInt(raw["flaggedCount"]),
      },
      sampleTraceId: readStringValue(raw["sampleTraceId"]),
    };
  }

  public static aggregateFinishReasonRows(
    rows: ReadonlyArray<JSONObject>,
  ): Array<LlmFinishReasonCountEvidence> {
    const countsByReason: Map<string, number> = new Map<string, number>();

    for (const row of rows) {
      const rowCount: number = toNonNegativeInt(row["reasonCount"]);

      if (rowCount <= 0) {
        continue;
      }

      const reasons: Array<string> =
        LlmBadAnswerSpikeDetector.parseFinishReasons(row["rawFinishReason"]);

      for (const reason of reasons) {
        countsByReason.set(
          reason,
          (countsByReason.get(reason) || 0) + rowCount,
        );
      }
    }

    return Array.from(countsByReason.entries())
      .map(
        ([reason, count]: [string, number]): LlmFinishReasonCountEvidence => {
          return { reason, count };
        },
      )
      .sort(
        (
          a: LlmFinishReasonCountEvidence,
          b: LlmFinishReasonCountEvidence,
        ): number => {
          if (b.count !== a.count) {
            return b.count - a.count;
          }

          return compareAscii(a.reason, b.reason);
        },
      )
      .slice(0, LLM_BAD_ANSWER_MAX_FINISH_REASONS);
  }

  public static buildQueryStatement(data: {
    projectId: ObjectID;
    recentStart: Date;
    baselineStart: Date;
    now: Date;
    excludedServiceIds?: Array<ObjectID> | undefined;
  }): Statement {
    const statement: Statement = new Statement();

    statement.append(
      `SELECT toString(primaryEntityId) AS serviceId, ` +
        `if(ifNull(llmRequestModel, '') != '', llmRequestModel, ifNull(llmResponseModel, '')) AS model, ` +
        `ifNull(llmOperation, '') AS operationName, ` +
        `anyIf(ifNull(llmSystem, ''), ifNull(llmSystem, '') != '') AS provider, `,
    );

    statement.append(
      SQL`countIf(startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }}) AS recentCallCount, `,
    );
    statement.append(
      SQL`countIf(startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND `,
    );
    statement.append(`${IS_BAD_ANSWER_SQL}) AS recentBadAnswerCount, `);

    statement.append(
      SQL`countIf(startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }}) AS baselineCallCount, `,
    );
    statement.append(
      SQL`countIf(startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND `,
    );
    statement.append(`${IS_BAD_ANSWER_SQL}) AS baselineBadAnswerCount, `);

    statement.append(
      SQL`countIf(startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND `,
    );
    statement.append(`${IS_FAILED_SQL}) AS failedCount, `);

    statement.append(
      SQL`countIf(startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND `,
    );
    statement.append(
      `has(llmIssues, '${LlmAnswerIssue.Refused}')) AS refusedCount, `,
    );

    statement.append(
      SQL`countIf(startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND `,
    );
    statement.append(
      `has(llmIssues, '${LlmAnswerIssue.CutOff}')) AS cutOffCount, `,
    );

    statement.append(
      SQL`countIf(startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND `,
    );
    statement.append(
      `has(llmIssues, '${LlmAnswerIssue.Empty}')) AS emptyCount, `,
    );

    statement.append(
      SQL`countIf(startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND `,
    );
    statement.append(
      `has(llmIssues, '${LlmAnswerIssue.Flagged}')) AS flaggedCount, `,
    );

    statement.append(
      SQL`argMaxIf(traceId, startTimeUnixNano, startTime >= ${{
        type: TableColumnType.DateTime64,
        value: data.recentStart,
      }} AND `,
    );
    statement.append(
      `${IS_BAD_ANSWER_SQL}) AS sampleTraceId FROM ${TABLE_NAME}`,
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
      ` GROUP BY serviceId, model, operationName` +
        ` HAVING recentCallCount >= ${LLM_BAD_ANSWER_MIN_RECENT_CALLS}` +
        ` AND recentBadAnswerCount >= ${LLM_BAD_ANSWER_MIN_RECENT_BAD_ANSWERS}` +
        ` ORDER BY recentBadAnswerCount DESC, serviceId ASC, model ASC, operationName ASC` +
        ` LIMIT ${LLM_BAD_ANSWER_MAX_ROWS}`,
    );
    statement.append(QUERY_SETTINGS);

    return statement;
  }

  public static buildFinishReasonsStatement(data: {
    projectId: ObjectID;
    recentStart: Date;
    now: Date;
    serviceId: ObjectID;
    model: string;
    operationName: string;
    excludedServiceIds?: Array<ObjectID> | undefined;
  }): Statement {
    const statement: Statement = new Statement();
    const coalesceExpr: string = LlmFinishReasonAttributeKeys.reduceRight(
      (fallback: string, key: string): string => {
        return `if(attributes['${key}'] != '', attributes['${key}'], ${fallback})`;
      },
      "''",
    );

    statement.append(
      `SELECT ${coalesceExpr} AS rawFinishReason, count() AS reasonCount FROM ${TABLE_NAME}`,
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
        value: data.recentStart,
      }} AND startTime < ${{
        type: TableColumnType.DateTime64,
        value: data.now,
      }} AND retentionDate >= now() AND ${IS_ANSWER_SQL} AND ${IS_BAD_ANSWER_SQL}`,
    );

    if (data.model) {
      statement.append(
        SQL` AND if(ifNull(llmRequestModel, '') != '', llmRequestModel, ifNull(llmResponseModel, '')) = ${{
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

    TelemetryReadScopeUtil.appendServiceFilter(statement, {
      excludedServiceIds: data.excludedServiceIds,
    });

    statement.append(
      ` GROUP BY rawFinishReason HAVING rawFinishReason != '' ORDER BY reasonCount DESC LIMIT 20`,
    );
    statement.append(QUERY_SETTINGS);

    return statement;
  }

  public static buildCandidate(data: {
    finding: LlmBadAnswerSpikeFinding;
    serviceName: string | undefined;
    windowStart: Date;
    windowEnd: Date;
    baselineStart: Date;
    baselineEnd: Date;
  }): InsightCandidate {
    const { finding } = data;
    const { row, decision, topIssue, topFinishReasons } = finding;

    const serviceId: string = row.serviceId.trim();
    const safeServiceName: string | undefined =
      LlmBadAnswerSpikeDetector.sanitizeLabel(data.serviceName) || undefined;
    const safeModel: string | undefined =
      LlmBadAnswerSpikeDetector.sanitizeLabel(row.model) || undefined;
    const safeOperation: string | undefined =
      LlmBadAnswerSpikeDetector.sanitizeLabel(row.operationName) || undefined;
    const safeProvider: string | undefined =
      LlmBadAnswerSpikeDetector.sanitizeLabel(row.provider) || undefined;
    const safeTraceId: string | undefined =
      LlmBadAnswerSpikeDetector.sanitizeTraceId(row.sampleTraceId);

    const subjectParts: Array<string> = [];
    if (safeModel) {
      subjectParts.push(safeModel);
    }
    if (safeOperation) {
      subjectParts.push(safeOperation);
    }
    const subjectLabel: string =
      subjectParts.length > 0 ? subjectParts.join(" ") : "LLM calls";
    const serviceLabel: string = safeServiceName || serviceId;

    const issueParts: Array<string> = [];
    for (const issue of LlmAnswerIssueUtil.getAllIssues()) {
      const count: number =
        issue === LlmAnswerIssue.Failed
          ? row.issueBreakdown.failed
          : issue === LlmAnswerIssue.Refused
            ? row.issueBreakdown.refused
            : issue === LlmAnswerIssue.CutOff
              ? row.issueBreakdown.cutOff
              : issue === LlmAnswerIssue.Empty
                ? row.issueBreakdown.empty
                : row.issueBreakdown.flagged;

      if (count > 0) {
        issueParts.push(`${LlmAnswerIssueUtil.getInfo(issue).title}: ${count}`);
      }
    }

    const detailLines: Array<string> = [
      "**AI bad-answer rate spike detected**",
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
      `- Recent bad-answer rate (last ${LLM_BAD_ANSWER_RECENT_WINDOW_HOURS}h): ${decision.recentRatePercent.toFixed(1)}% (${row.recentBadAnswerCount}/${row.recentCallCount} calls)`,
      `- Baseline bad-answer rate (prior ${LLM_BAD_ANSWER_BASELINE_WINDOW_HOURS}h): ${decision.baselineRatePercent.toFixed(1)}% (${row.baselineBadAnswerCount}/${row.baselineCallCount} calls)`,
      `- Jump: ${decision.rateMultiplier.toFixed(1)}x (+${decision.rateDeltaPercentagePoints.toFixed(1)}pp)`,
    );

    if (issueParts.length > 0) {
      detailLines.push(`- Bad-answer breakdown: ${issueParts.join(", ")}`);
    }

    if (topFinishReasons.length > 0) {
      detailLines.push(
        `- Top finish reasons: ${topFinishReasons
          .map((item: LlmFinishReasonCountEvidence): string => {
            return `\`${item.reason}\` (${item.count})`;
          })
          .join(", ")}`,
      );
    }

    if (safeTraceId) {
      detailLines.push(`- Representative trace: \`${safeTraceId}\``);
    }

    const evidence: LlmBadAnswerInsightEvidence = {
      serviceId: serviceId || undefined,
      serviceName: safeServiceName,
      model: safeModel,
      operationName: safeOperation,
      provider: safeProvider,
      windowStartTime: data.windowStart.toISOString(),
      windowEndTime: data.windowEnd.toISOString(),
      baselineStartTime: data.baselineStart.toISOString(),
      baselineEndTime: data.baselineEnd.toISOString(),
      recentCallCount: row.recentCallCount,
      recentBadAnswerCount: row.recentBadAnswerCount,
      recentBadAnswerRatePercent: decision.recentRatePercent,
      baselineCallCount: row.baselineCallCount,
      baselineBadAnswerCount: row.baselineBadAnswerCount,
      baselineBadAnswerRatePercent: decision.baselineRatePercent,
      rateMultiplier: decision.rateMultiplier,
      rateDeltaPercentagePoints: decision.rateDeltaPercentagePoints,
      issueBreakdown: {
        failed: row.issueBreakdown.failed,
        refused: row.issueBreakdown.refused,
        cutOff: row.issueBreakdown.cutOff,
        empty: row.issueBreakdown.empty,
        flagged: row.issueBreakdown.flagged,
      },
      topIssue,
      ...(topFinishReasons.length > 0 ? { topFinishReasons } : {}),
      sampleTraceId: safeTraceId,
    };

    const topIssueTitle: string = topIssue
      ? ` (${LlmAnswerIssueUtil.getInfo(topIssue).title})`
      : "";

    return {
      insightType: AIInsightType.LlmBadAnswerSpike,
      fingerprint: LlmBadAnswerSpikeDetector.buildFingerprint({
        serviceId,
        model: safeModel,
        operationName: safeOperation,
      }),
      title: `AI bad answers spiked to ${decision.recentRatePercent.toFixed(1)}%${topIssueTitle} on ${subjectLabel} in ${serviceLabel}`,
      detailMarkdown: detailLines.join("\n"),
      severity: decision.severity,
      serviceName: safeServiceName,
      telemetryServiceId: ObjectID.isValidUUID(serviceId)
        ? new ObjectID(serviceId)
        : undefined,
      traceId: safeTraceId,
      evidence: {
        llmBadAnswer: evidence,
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
      -1 * LLM_BAD_ANSWER_RECENT_WINDOW_HOURS,
    );
    const baselineWindowStart: Date = OneUptimeDate.addRemoveHours(
      recentWindowStart,
      -1 * LLM_BAD_ANSWER_BASELINE_WINDOW_HOURS,
    );

    const statement: Statement = LlmBadAnswerSpikeDetector.buildQueryStatement({
      projectId: context.projectId,
      recentStart: recentWindowStart,
      baselineStart: baselineWindowStart,
      now: context.now,
      excludedServiceIds,
    });

    const result: Results = await SpanService.executeQuery(statement);
    const response: DbJSONResponse = await result.json<{
      data?: Array<JSONObject>;
    }>();
    const rawRows: Array<JSONObject> = (response.data ||
      []) as Array<JSONObject>;

    if (rawRows.length === 0) {
      return [];
    }

    const sliceRows: Array<LlmBadAnswerSliceRow> = rawRows.map(
      LlmBadAnswerSpikeDetector.readRow,
    );

    const findings: Array<LlmBadAnswerSpikeFinding> =
      LlmBadAnswerSpikeDetector.evaluateRows({
        rows: sliceRows,
        restrictedServiceIds,
        sensitivityMultiplier: context.sensitivityMultiplier,
      });

    if (findings.length === 0) {
      return [];
    }

    // Best-effort Stage 2: sanitized finish-reason breakdown for regressed slices only.
    await this.enrichFinishReasons({
      projectId: context.projectId,
      recentStart: recentWindowStart,
      now: context.now,
      excludedServiceIds,
      findings,
    });

    const serviceNames: Dictionary<string> = await this.readServiceNames(
      context.projectId,
      findings.map((finding: LlmBadAnswerSpikeFinding): string => {
        return finding.row.serviceId;
      }),
    );

    return findings.map(
      (finding: LlmBadAnswerSpikeFinding): InsightCandidate => {
        return LlmBadAnswerSpikeDetector.buildCandidate({
          finding,
          serviceName: serviceNames[finding.row.serviceId.trim().toLowerCase()],
          windowStart: recentWindowStart,
          windowEnd: context.now,
          baselineStart: baselineWindowStart,
          baselineEnd: recentWindowStart,
        });
      },
    );
  }

  private async enrichFinishReasons(data: {
    projectId: ObjectID;
    recentStart: Date;
    now: Date;
    excludedServiceIds: Array<ObjectID>;
    findings: Array<LlmBadAnswerSpikeFinding>;
  }): Promise<void> {
    for (const finding of data.findings) {
      const serviceId: string = finding.row.serviceId.trim();

      if (!ObjectID.isValidUUID(serviceId)) {
        continue;
      }

      try {
        const statement: Statement =
          LlmBadAnswerSpikeDetector.buildFinishReasonsStatement({
            projectId: data.projectId,
            recentStart: data.recentStart,
            now: data.now,
            serviceId: new ObjectID(serviceId),
            model: finding.row.model,
            operationName: finding.row.operationName,
            excludedServiceIds: data.excludedServiceIds,
          });
        const result: Results = await SpanService.executeQuery(statement);
        const response: DbJSONResponse = await result.json<{
          data?: Array<JSONObject>;
        }>();
        finding.topFinishReasons =
          LlmBadAnswerSpikeDetector.aggregateFinishReasonRows(
            (response.data || []) as Array<JSONObject>,
          );
      } catch (error) {
        logger.debug(
          `LlmBadAnswerSpikeDetector: could not read finish reasons for service ${serviceId} in project ${data.projectId.toString()}: ${error}`,
        );
      }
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
        `LlmBadAnswerSpikeDetector: could not resolve service names for project ${projectId.toString()}: ${error}`,
      );
    }

    return names;
  }
}
