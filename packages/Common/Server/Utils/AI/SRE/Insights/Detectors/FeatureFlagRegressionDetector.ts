import AIInsightEvidence, {
  FeatureFlagVariantEvidence,
} from "../../../../../../Types/AI/AIInsightEvidence";
import AIInsightSeverity from "../../../../../../Types/AI/AIInsightSeverity";
import AIInsightType from "../../../../../../Types/AI/AIInsightType";
import OneUptimeDate from "../../../../../../Types/Date";
import ObjectID from "../../../../../../Types/ObjectID";
import {
  FeatureFlagCohortComparison,
  FeatureFlagComparisonVerdict,
  FeatureFlagVariantMetrics,
  FeatureFlagVariantRegression,
  formatFlagLatencyMs,
  formatFlagRatePercent,
} from "../../../../../../Utils/Telemetry/FeatureFlagAttributes";
import logger from "../../../../Logger";
import FeatureFlagCohortAnalyzer, {
  FeatureFlagCohortAnalysisRequest,
  FeatureFlagCohortAnalysisResult,
} from "../../../../Telemetry/FeatureFlagCohortAnalyzer";
import { untrustedLine } from "../../UntrustedText";
import {
  InsightCandidate,
  InsightDetector,
  InsightScanContext,
} from "../Types";

/*
 * FeatureFlagRegressionDetector (#13214).
 *
 * Zero-LLM deterministic sensor scanning OpenTelemetry `feature_flag.*`
 * cohorts per service over the last hour. When a suspect variant degrades
 * error rate, p99 latency, exception rate, or RUM error session rate relative
 * to the flag's baseline/control cohort beyond sample and effect-size floors
 * (scaled by `context.sensitivityMultiplier`), this emits a deduplicated
 * `FeatureFlagRegression` insight keyed by `(serviceId, flagKey, suspectVariant)`.
 */

export const FEATURE_FLAG_REGRESSION_WINDOW_MINUTES: number = 60;
export const FEATURE_FLAG_REGRESSION_MAX_CANDIDATES_PER_SCAN: number = 10;
export const FEATURE_FLAG_REGRESSION_HIGH_ERROR_RATE: number = 0.1;
export const FEATURE_FLAG_REGRESSION_HIGH_EXCEPTION_RATE: number = 0.1;
export const FEATURE_FLAG_REGRESSION_HIGH_P99_RATIO: number = 3.0;
export const FEATURE_FLAG_REGRESSION_HIGH_P99_DELTA_MS: number = 500;

const MAX_QUOTED_TEXT_LENGTH: number = 120;
const MAX_FINGERPRINT_SEGMENT_LENGTH: number = 80;

function normalizeFingerprintSegment(value: string): string {
  const cleaned: string = value
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9._-]+/g, "_")
    .replace(/^_+|_+$/g, "");

  if (!cleaned) {
    return "unknown";
  }

  return cleaned.length > MAX_FINGERPRINT_SEGMENT_LENGTH
    ? cleaned.slice(0, MAX_FINGERPRINT_SEGMENT_LENGTH)
    : cleaned;
}

function codeSpan(text: string): string {
  return `\`${untrustedLine(text, MAX_QUOTED_TEXT_LENGTH).replace(/`/g, "'")}\``;
}

function roundPercent(numerator: number, denominator: number): number {
  if (denominator <= 0) {
    return 0;
  }
  return Math.round((numerator / denominator) * 10_000) / 100;
}

function toVariantEvidence(
  metrics: FeatureFlagVariantMetrics,
): FeatureFlagVariantEvidence {
  return {
    variant: untrustedLine(metrics.variant, MAX_QUOTED_TEXT_LENGTH),
    spanCount: metrics.spanCount,
    errorSpanCount: metrics.errorSpanCount,
    errorRatePercent: roundPercent(metrics.errorSpanCount, metrics.spanCount),
    p99LatencyMs: Math.round(metrics.p99LatencyMs * 100) / 100,
    exceptionCount: metrics.exceptionCount,
    exceptionRatePercent: roundPercent(
      metrics.exceptionCount,
      metrics.spanCount,
    ),
    ...(metrics.rumSessionCount !== undefined
      ? {
          rumSessionCount: metrics.rumSessionCount,
          rumErrorSessionCount: metrics.rumErrorSessionCount || 0,
        }
      : {}),
  };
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

export type FeatureFlagAnalyzeFn = (
  request: FeatureFlagCohortAnalysisRequest,
) => Promise<FeatureFlagCohortAnalysisResult>;

export default class FeatureFlagRegressionDetector implements InsightDetector {
  public insightType: AIInsightType = AIInsightType.FeatureFlagRegression;
  private readonly analyzeFn: FeatureFlagAnalyzeFn;

  public constructor(options?: {
    analyzeFn?: FeatureFlagAnalyzeFn | undefined;
  }) {
    this.analyzeFn = options?.analyzeFn || FeatureFlagCohortAnalyzer.analyze;
  }

  // Stable dedupe key: one insight per (serviceId, flagKey, suspectVariant).
  public static buildFingerprint(
    serviceId: string,
    flagKey: string,
    suspectVariant: string,
  ): string {
    const normalizedService: string =
      serviceId.trim().toLowerCase() || "project";
    const normalizedFlag: string = normalizeFingerprintSegment(flagKey);
    const normalizedVariant: string =
      normalizeFingerprintSegment(suspectVariant);
    return `feature-flag-regression:${normalizedService}:${normalizedFlag}:${normalizedVariant}`;
  }

  public static severityFor(
    regression: FeatureFlagVariantRegression,
  ): AIInsightSeverity {
    const isMultiSignal: boolean = regression.signals.length >= 2;
    const isHighErrorRate: boolean =
      regression.errorRateSuspect >= FEATURE_FLAG_REGRESSION_HIGH_ERROR_RATE;
    const isHighExceptionRate: boolean =
      regression.exceptionRateSuspect >=
      FEATURE_FLAG_REGRESSION_HIGH_EXCEPTION_RATE;
    const isSevereLatency: boolean =
      regression.p99Ratio !== null &&
      regression.p99Ratio >= FEATURE_FLAG_REGRESSION_HIGH_P99_RATIO &&
      regression.p99DeltaMs >= FEATURE_FLAG_REGRESSION_HIGH_P99_DELTA_MS;

    return isMultiSignal ||
      isHighErrorRate ||
      isHighExceptionRate ||
      isSevereLatency
      ? AIInsightSeverity.High
      : AIInsightSeverity.Medium;
  }

  public static buildCandidate(data: {
    comparison: FeatureFlagCohortComparison;
    regression: FeatureFlagVariantRegression;
    windowStart: Date;
    windowEnd: Date;
  }): InsightCandidate {
    const { comparison, regression, windowStart, windowEnd } = data;
    const rawServiceId: string = comparison.serviceId || "project";
    const safeService: string = untrustedLine(
      comparison.serviceName || "A service",
      MAX_QUOTED_TEXT_LENGTH,
    );
    const safeFlagKey: string = untrustedLine(
      comparison.flagKey,
      MAX_QUOTED_TEXT_LENGTH,
    );
    const safeSuspect: string = untrustedLine(
      regression.suspectVariant,
      MAX_QUOTED_TEXT_LENGTH,
    );
    const safeBaseline: string = untrustedLine(
      regression.baselineVariant,
      MAX_QUOTED_TEXT_LENGTH,
    );
    const safeProvider: string | undefined = comparison.providerName
      ? untrustedLine(comparison.providerName, MAX_QUOTED_TEXT_LENGTH)
      : undefined;

    const lines: Array<string> = [
      `**Feature flag ${codeSpan(safeFlagKey)} degraded ${safeService} for variant ${codeSpan(safeSuspect)}**`,
      "",
      `- Flag: ${codeSpan(safeFlagKey)}`,
      `- Suspect variant: ${codeSpan(safeSuspect)} vs baseline ${codeSpan(safeBaseline)}`,
    ];

    if (safeProvider) {
      lines.push(`- Provider: ${codeSpan(safeProvider)}`);
    }

    lines.push(
      `- Window: ${windowStart.toISOString()} to ${windowEnd.toISOString()} (${FEATURE_FLAG_REGRESSION_WINDOW_MINUTES} minutes)`,
      "",
      "**Measured cohort degradation:**",
      "",
      ...regression.reasons.map((reason: string): string => {
        return `- ${reason}`;
      }),
      "",
      `| Metric | Baseline (${safeBaseline.replace(/\|/g, "/")}) | Suspect (${safeSuspect.replace(/\|/g, "/")}) |`,
      "| --- | --- | --- |",
      `| Spans | ${regression.baselineMetrics.spanCount} | ${regression.suspectMetrics.spanCount} |`,
      `| Span error rate | ${formatFlagRatePercent(regression.errorRateBaseline)} | ${formatFlagRatePercent(regression.errorRateSuspect)} |`,
      `| p99 latency | ${formatFlagLatencyMs(regression.p99BaselineMs)} | ${formatFlagLatencyMs(regression.p99SuspectMs)} |`,
      `| Exceptions | ${regression.baselineMetrics.exceptionCount} (${formatFlagRatePercent(regression.exceptionRateBaseline)}) | ${regression.suspectMetrics.exceptionCount} (${formatFlagRatePercent(regression.exceptionRateSuspect)}) |`,
    );

    if (
      regression.rumErrorRateBaseline !== undefined &&
      regression.rumErrorRateSuspect !== undefined
    ) {
      lines.push(
        `| RUM error sessions | ${regression.baselineMetrics.rumErrorSessionCount || 0}/${regression.baselineMetrics.rumSessionCount || 0} (${formatFlagRatePercent(regression.rumErrorRateBaseline)}) | ${regression.suspectMetrics.rumErrorSessionCount || 0}/${regression.suspectMetrics.rumSessionCount || 0} (${formatFlagRatePercent(regression.rumErrorRateSuspect)}) |`,
      );
    }

    lines.push(
      "",
      `Disabling or rolling back feature flag ${codeSpan(safeFlagKey)} from variant ${codeSpan(safeSuspect)} to ${codeSpan(safeBaseline)} is usually the fastest mitigation.`,
    );

    const sampleTraceId: string | undefined =
      regression.suspectMetrics.sampleTraceId;

    const evidence: AIInsightEvidence = {
      featureFlagRegression: {
        serviceId: rawServiceId,
        flagKey: safeFlagKey,
        ...(safeProvider ? { providerName: safeProvider } : {}),
        suspectVariant: safeSuspect,
        baselineVariant: safeBaseline,
        windowStartTime: windowStart.toISOString(),
        windowEndTime: windowEnd.toISOString(),
        signals: [...regression.signals],
        reasons: [...regression.reasons],
        suspect: toVariantEvidence(regression.suspectMetrics),
        baseline: toVariantEvidence(regression.baselineMetrics),
        ...(sampleTraceId ? { sampleTraceId } : {}),
        variantCount: comparison.variants.length,
      },
    };

    const telemetryServiceId: ObjectID | undefined = ObjectID.isValidUUID(
      rawServiceId,
    )
      ? new ObjectID(rawServiceId)
      : undefined;

    return {
      insightType: AIInsightType.FeatureFlagRegression,
      fingerprint: FeatureFlagRegressionDetector.buildFingerprint(
        rawServiceId,
        comparison.flagKey,
        regression.suspectVariant,
      ),
      title: `Feature flag "${safeFlagKey}" (${safeSuspect}) regressed ${safeService}`,
      detailMarkdown: lines.join("\n"),
      severity: FeatureFlagRegressionDetector.severityFor(regression),
      serviceName: safeService,
      ...(telemetryServiceId ? { telemetryServiceId } : {}),
      ...(sampleTraceId ? { traceId: sampleTraceId } : {}),
      evidence,
    };
  }

  public async detect(
    context: InsightScanContext,
  ): Promise<Array<InsightCandidate>> {
    const windowEnd: Date = context.now;
    const windowStart: Date = OneUptimeDate.addRemoveMinutes(
      windowEnd,
      -FEATURE_FLAG_REGRESSION_WINDOW_MINUTES,
    );

    let result: FeatureFlagCohortAnalysisResult;
    try {
      result = await this.analyzeFn({
        projectId: context.projectId,
        startTime: windowStart,
        endTime: windowEnd,
        includeRum: true,
        groupByService: true,
        ...(context.sensitivityMultiplier !== undefined
          ? { sensitivityMultiplier: context.sensitivityMultiplier }
          : {}),
      });
    } catch (error) {
      logger.debug(
        `AI Insights: FeatureFlagRegressionDetector failed for project ${context.projectId.toString()}; returning no findings: ${error}`,
      );
      return [];
    }

    const suppressed: Set<string> = new Set<string>(
      context.suppressedFingerprints || [],
    );

    const ranked: Array<{
      candidate: InsightCandidate;
      severityScore: number;
    }> = [];
    const seenFingerprints: Set<string> = new Set<string>();

    for (const comparison of result.comparisons) {
      if (comparison.verdict !== FeatureFlagComparisonVerdict.Regression) {
        continue;
      }

      for (const regression of comparison.regressions) {
        const candidate: InsightCandidate =
          FeatureFlagRegressionDetector.buildCandidate({
            comparison,
            regression,
            windowStart,
            windowEnd,
          });

        if (
          suppressed.has(candidate.fingerprint) ||
          seenFingerprints.has(candidate.fingerprint)
        ) {
          continue;
        }

        seenFingerprints.add(candidate.fingerprint);
        ranked.push({
          candidate,
          severityScore: regression.severityScore,
        });
      }
    }

    ranked.sort(
      (
        a: { candidate: InsightCandidate; severityScore: number },
        b: { candidate: InsightCandidate; severityScore: number },
      ): number => {
        if (a.severityScore !== b.severityScore) {
          return b.severityScore - a.severityScore;
        }
        return compareAscii(a.candidate.fingerprint, b.candidate.fingerprint);
      },
    );

    return ranked
      .slice(0, FEATURE_FLAG_REGRESSION_MAX_CANDIDATES_PER_SCAN)
      .map(
        (entry: {
          candidate: InsightCandidate;
          severityScore: number;
        }): InsightCandidate => {
          return entry.candidate;
        },
      );
  }
}
