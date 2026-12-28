/*
 * KAYENTA-STYLE STATISTICAL CANARY ANALYSIS ENGINE.
 *
 * Pure, zero-dependency multi-metric scorecard that compares a live canary
 * cohort against a simultaneous baseline cohort across:
 *   - Rate metrics (error rate, exception rate) via two-proportion Z-test
 *     (with Wilson score CIs, Yates continuity correction, Cohen's h, and
 *     Poisson-rate fallback when events > total).
 *   - Sample-series metrics (latency p50/p95/p99, saturation, custom SLIs)
 *     via Mann-Whitney U and/or Welch's unequal-variance t-test.
 *
 * Guardrails against both false alarms and silent regressions:
 *   - Minimum sample size floors -> InsufficientData (never guesses on 2 spans).
 *   - Practical effect-size floors (standardized effect size + relative/absolute
 *     shift floors) so tiny statistically-significant-but-trivial shifts on
 *     high-volume services never false-fail.
 *   - Critical-metric fail-fast: any critical metric that degrades immediately
 *     produces a composite Fail verdict (score 0) regardless of other metrics'
 *     weights.
 *   - Deterministic 0-100 weighted composite score with configurable Pass and
 *     Marginal thresholds.
 */

import {
  MannWhitneyUResult,
  RateCohortInput,
  SampleSummaryStats,
  StatisticalAlternative,
  TwoProportionZTestResult,
  WelchTTestResult,
  WilsonInterval,
  computeSummaryStats,
  filterOutliersIqr,
  filterOutliersMad,
  mannWhitneyUTest,
  sanitizeSamples,
  twoProportionZTest,
  welchTTest,
} from "./CanaryStatistics";

export enum CanaryVerdict {
  Pass = "Pass",
  Marginal = "Marginal",
  Fail = "Fail",
  InsufficientData = "InsufficientData",
}

export enum CanaryMetricKind {
  SampleSeries = "SampleSeries",
  Rate = "Rate",
}

export enum CanaryMetricDirection {
  HigherIsWorse = "HigherIsWorse",
  LowerIsWorse = "LowerIsWorse",
  TwoSided = "TwoSided",
}

export enum CanaryMetricStatus {
  Pass = "Pass",
  Degraded = "Degraded",
  Improved = "Improved",
  InsufficientData = "InsufficientData",
}

export enum CanaryStatisticalTest {
  Auto = "Auto",
  MannWhitneyU = "MannWhitneyU",
  WelchTTest = "WelchTTest",
  Combined = "Combined",
  TwoProportionZTest = "TwoProportionZTest",
}

export enum CanaryOutlierFilter {
  None = "None",
  IQR = "IQR",
  MAD = "MAD",
}

export interface CanaryMetricBaseSpec {
  id: string;
  name: string;
  direction: CanaryMetricDirection;
  /**
   * Relative weight in the 0-100 composite scorecard. Defaults to 1.
   */
  weight?: number | undefined;
  /**
   * Fail-fast guardrail: if true and this metric degrades, the overall canary
   * verdict is immediately Fail regardless of other metrics' weights.
   */
  critical?: boolean | undefined;
  /**
   * Two-sided significance level alpha (0 < alpha < 1). Defaults to analyzer
   * config defaultAlpha (0.05).
   */
  alpha?: number | undefined;
  /**
   * Minimum standardized effect size floor (|rankBiserial| for Mann-Whitney U,
   * |cohensD| for Welch's t-test, |cohensH| for rate metrics). Set to 0 to
   * disable.
   */
  minEffectSize?: number | undefined;
  /**
   * Minimum relative shift floor |canary - baseline| / |baseline| (e.g. 0.05
   * for 5%). Bypassed when baseline is 0 and canary is non-zero. Set to 0 to
   * disable.
   */
  minRelativeShift?: number | undefined;
  /**
   * Minimum absolute shift floor |canary - baseline| in the metric's native
   * unit (e.g. 5 ms for latency or 0.002 for a 0.2pp rate shift). Set to 0 to
   * disable.
   */
  minAbsoluteShift?: number | undefined;
  /**
   * Minimum observations required in BOTH baseline and canary cohorts.
   * For SampleSeries: finite observations per cohort (default 10).
   * For Rate: total denominator count per cohort (default 30).
   */
  minSampleSize?: number | undefined;
  /**
   * Optional unit label for human-readable explanations (e.g. "ms", "%").
   */
  unit?: string | undefined;
}

export interface CanarySampleMetricInput extends CanaryMetricBaseSpec {
  kind: CanaryMetricKind.SampleSeries;
  baseline: ReadonlyArray<number>;
  canary: ReadonlyArray<number>;
  statisticalTest?: CanaryStatisticalTest | undefined;
  outlierFilter?: CanaryOutlierFilter | undefined;
}

export interface CanaryRateMetricInput extends CanaryMetricBaseSpec {
  kind: CanaryMetricKind.Rate;
  baseline: RateCohortInput;
  canary: RateCohortInput;
}

export type CanaryMetricInput = CanarySampleMetricInput | CanaryRateMetricInput;

export interface RateCohortStats {
  events: number;
  total: number;
  rate: number;
  wilsonCI: WilsonInterval | null;
}

export interface CanaryAnalyzerConfig {
  /**
   * Minimum composite score (0-100) for Pass verdict. Defaults to 75.
   */
  passThreshold?: number | undefined;
  /**
   * Minimum composite score (0-100) for Marginal verdict (scores below this
   * Fail). Defaults to 50.
   */
  marginalThreshold?: number | undefined;
  /**
   * Default two-sided significance level alpha. Defaults to 0.05.
   */
  defaultAlpha?: number | undefined;
  /**
   * Default minimum sample size per cohort for SampleSeries metrics. Defaults to 10.
   */
  defaultMinSampleSize?: number | undefined;
  /**
   * Default minimum denominator total per cohort for Rate metrics. Defaults to 30.
   */
  defaultMinRateSampleSize?: number | undefined;
  /**
   * Default statistical test for SampleSeries metrics when a metric leaves
   * statisticalTest unset or Auto. Defaults to Combined (Bonferroni
   * Mann-Whitney U + Welch's t-test).
   */
  defaultSampleTest?:
    | CanaryStatisticalTest.MannWhitneyU
    | CanaryStatisticalTest.WelchTTest
    | CanaryStatisticalTest.Combined
    | undefined;
  /**
   * Minimum fraction of configured metric weight that must have sufficient
   * data to issue a Pass/Marginal/Fail verdict (unless a critical metric
   * already degraded). Defaults to 0.5.
   */
  minEvaluatedWeightFraction?: number | undefined;
  /**
   * When true (default), if any critical metric has InsufficientData (and no
   * critical metric degraded), the composite verdict is InsufficientData
   * rather than Pass so a blind critical guardrail never auto-promotes.
   */
  requireCriticalMetricsData?: boolean | undefined;
}

export interface CanaryMetricEvaluation {
  id: string;
  name: string;
  kind: CanaryMetricKind;
  direction: CanaryMetricDirection;
  weight: number;
  critical: boolean;
  status: CanaryMetricStatus;
  /**
   * 100 for Pass or Improved, 0 for Degraded, null for InsufficientData.
   */
  score: number | null;
  testUsed: CanaryStatisticalTest;
  pValue: number | null;
  effectSize: number | null;
  effectSizeMetric: "rankBiserial" | "cohensD" | "cohensH" | null;
  absoluteShift: number | null;
  relativeShift: number | null;
  baselineStats: SampleSummaryStats | RateCohortStats;
  canaryStats: SampleSummaryStats | RateCohortStats;
  mannWhitneyResult?: MannWhitneyUResult | undefined;
  welchResult?: WelchTTestResult | undefined;
  rateTestResult?: TwoProportionZTestResult | undefined;
  explanation: string;
}

export interface CanaryMetricCounts {
  total: number;
  passed: number;
  improved: number;
  degraded: number;
  insufficientData: number;
}

export interface CanaryAnalysisResult {
  verdict: CanaryVerdict;
  /**
   * Final composite canary score in [0, 100]. Set to 0 when a critical metric
   * degrades or when no weighted metric has sufficient data.
   */
  score: number;
  /**
   * Weighted percentage of passing/improved metrics before critical-metric
   * fail-fast override.
   */
  rawScore: number;
  passThreshold: number;
  marginalThreshold: number;
  criticalFailures: Array<string>;
  insufficientCriticalMetrics: Array<string>;
  counts: CanaryMetricCounts;
  metrics: Array<CanaryMetricEvaluation>;
  summary: string;
}

export const DEFAULT_CANARY_PASS_THRESHOLD: number = 75;
export const DEFAULT_CANARY_MARGINAL_THRESHOLD: number = 50;
export const DEFAULT_CANARY_ALPHA: number = 0.05;
export const DEFAULT_CANARY_MIN_SAMPLE_SIZE: number = 10;
export const DEFAULT_CANARY_MIN_RATE_SAMPLE_SIZE: number = 30;
export const DEFAULT_CANARY_MIN_EVALUATED_WEIGHT_FRACTION: number = 0.5;

const DEFAULT_MIN_EFFECT_RANK_BISERIAL: number = 0.15;
const DEFAULT_MIN_EFFECT_COHENS_D: number = 0.2;
const DEFAULT_MIN_EFFECT_COHENS_H: number = 0.05;
const DEFAULT_MIN_SAMPLE_RELATIVE_SHIFT: number = 0.05;
const DEFAULT_MIN_RATE_RELATIVE_SHIFT: number = 0.1;
const DEFAULT_MIN_RATE_ABSOLUTE_SHIFT: number = 0.002;

interface NormalizedAnalyzerConfig {
  passThreshold: number;
  marginalThreshold: number;
  defaultAlpha: number;
  defaultMinSampleSize: number;
  defaultMinRateSampleSize: number;
  defaultSampleTest:
    | CanaryStatisticalTest.MannWhitneyU
    | CanaryStatisticalTest.WelchTTest
    | CanaryStatisticalTest.Combined;
  minEvaluatedWeightFraction: number;
  requireCriticalMetricsData: boolean;
}

function clamp(value: number, min: number, max: number): number {
  if (!Number.isFinite(value)) {
    return min;
  }

  return Math.min(max, Math.max(min, value));
}

function roundScore(value: number): number {
  if (!Number.isFinite(value)) {
    return 0;
  }

  return Math.round(clamp(value, 0, 100) * 100) / 100;
}

function formatNumber(value: number, decimals: number = 3): string {
  if (!Number.isFinite(value)) {
    return String(value);
  }

  const factor: number = Math.pow(10, decimals);

  return String(Math.round(value * factor) / factor);
}

function formatPercent(ratio: number, decimals: number = 2): string {
  if (!Number.isFinite(ratio)) {
    return "n/a";
  }

  return `${formatNumber(ratio * 100, decimals)}%`;
}

function formatPValue(pValue: number): string {
  if (!Number.isFinite(pValue)) {
    return "n/a";
  }

  if (pValue < 0.0001) {
    return "<0.0001";
  }

  return formatNumber(pValue, 4);
}

function formatValueWithUnit(value: number, unit?: string): string {
  const formatted: string = formatNumber(value, 2);

  if (!unit) {
    return formatted;
  }

  // A no-break space: a line never ends with the figure and starts with its unit.
  return unit === "%" ? `${formatted}%` : `${formatted}\u00A0${unit}`;
}

function formatRelativeChange(relativeShift: number | null): string {
  if (relativeShift === null || !Number.isFinite(relativeShift)) {
    return "from zero baseline";
  }

  const sign: string = relativeShift >= 0 ? "+" : "";

  return `${sign}${formatNumber(relativeShift * 100, 1)}%`;
}

function normalizeConfig(
  config?: CanaryAnalyzerConfig,
): NormalizedAnalyzerConfig {
  const passThreshold: number = clamp(
    config?.passThreshold ?? DEFAULT_CANARY_PASS_THRESHOLD,
    0,
    100,
  );
  const marginalThreshold: number = clamp(
    config?.marginalThreshold ?? DEFAULT_CANARY_MARGINAL_THRESHOLD,
    0,
    passThreshold,
  );
  const rawAlpha: number = config?.defaultAlpha ?? DEFAULT_CANARY_ALPHA;
  const defaultAlpha: number =
    Number.isFinite(rawAlpha) && rawAlpha > 0 && rawAlpha < 1
      ? rawAlpha
      : DEFAULT_CANARY_ALPHA;

  const rawMinSample: number =
    config?.defaultMinSampleSize ?? DEFAULT_CANARY_MIN_SAMPLE_SIZE;
  const defaultMinSampleSize: number =
    Number.isFinite(rawMinSample) && rawMinSample >= 1
      ? Math.floor(rawMinSample)
      : DEFAULT_CANARY_MIN_SAMPLE_SIZE;

  const rawMinRate: number =
    config?.defaultMinRateSampleSize ?? DEFAULT_CANARY_MIN_RATE_SAMPLE_SIZE;
  const defaultMinRateSampleSize: number =
    Number.isFinite(rawMinRate) && rawMinRate >= 1
      ? Math.floor(rawMinRate)
      : DEFAULT_CANARY_MIN_RATE_SAMPLE_SIZE;

  const minEvaluatedWeightFraction: number = clamp(
    config?.minEvaluatedWeightFraction ??
      DEFAULT_CANARY_MIN_EVALUATED_WEIGHT_FRACTION,
    0,
    1,
  );

  return {
    passThreshold,
    marginalThreshold,
    defaultAlpha,
    defaultMinSampleSize,
    defaultMinRateSampleSize,
    defaultSampleTest:
      config?.defaultSampleTest ?? CanaryStatisticalTest.Combined,
    minEvaluatedWeightFraction,
    requireCriticalMetricsData: config?.requireCriticalMetricsData ?? true,
  };
}

function normalizeWeight(weight: number | undefined): number {
  if (weight === undefined) {
    return 1;
  }

  if (!Number.isFinite(weight) || weight < 0) {
    return 0;
  }

  return weight;
}

function normalizeAlpha(alpha: number | undefined, fallback: number): number {
  if (alpha !== undefined && Number.isFinite(alpha) && alpha > 0 && alpha < 1) {
    return alpha;
  }

  return fallback;
}

function normalizeFloor(value: number | undefined, fallback: number): number {
  if (value !== undefined && Number.isFinite(value) && value >= 0) {
    return value;
  }

  return fallback;
}

function applyOutlierFilter(
  samples: ReadonlyArray<number>,
  filter: CanaryOutlierFilter,
): Array<number> {
  switch (filter) {
    case CanaryOutlierFilter.IQR:
      return filterOutliersIqr(samples);
    case CanaryOutlierFilter.MAD:
      return filterOutliersMad(samples);
    default:
      return sanitizeSamples(samples);
  }
}

function classifyDirectionStatus(data: {
  direction: CanaryMetricDirection;
  shiftSign: number;
  isSignificant: boolean;
  meetsEffectFloor: boolean;
}): CanaryMetricStatus {
  if (!data.isSignificant || !data.meetsEffectFloor || data.shiftSign === 0) {
    return CanaryMetricStatus.Pass;
  }

  if (data.direction === CanaryMetricDirection.HigherIsWorse) {
    return data.shiftSign > 0
      ? CanaryMetricStatus.Degraded
      : CanaryMetricStatus.Improved;
  }

  if (data.direction === CanaryMetricDirection.LowerIsWorse) {
    return data.shiftSign < 0
      ? CanaryMetricStatus.Degraded
      : CanaryMetricStatus.Improved;
  }

  // TwoSided: any statistically and practically significant shift degrades.
  return CanaryMetricStatus.Degraded;
}

function meetsPracticalFloors(data: {
  effectSize: number | null;
  minEffectSize: number;
  relativeShift: number | null;
  minRelativeShift: number;
  absoluteShift: number;
  minAbsoluteShift: number;
}): boolean {
  if (
    data.minEffectSize > 0 &&
    data.effectSize !== null &&
    Math.abs(data.effectSize) < data.minEffectSize
  ) {
    return false;
  }

  /*
   * When relativeShift is null, baseline was 0 and canary was non-zero
   * (infinite relative change), which satisfies any finite relative floor.
   */
  if (
    data.minRelativeShift > 0 &&
    data.relativeShift !== null &&
    Math.abs(data.relativeShift) < data.minRelativeShift
  ) {
    return false;
  }

  if (
    data.minAbsoluteShift > 0 &&
    Math.abs(data.absoluteShift) < data.minAbsoluteShift
  ) {
    return false;
  }

  return true;
}

export default class CanaryAnalyzer {
  public static evaluate(
    metrics: ReadonlyArray<CanaryMetricInput>,
    config?: CanaryAnalyzerConfig,
  ): CanaryAnalysisResult {
    const normalized: NormalizedAnalyzerConfig = normalizeConfig(config);
    const evaluations: Array<CanaryMetricEvaluation> = metrics.map(
      (metric: CanaryMetricInput): CanaryMetricEvaluation => {
        return metric.kind === CanaryMetricKind.Rate
          ? CanaryAnalyzer.evaluateRateMetric(metric, normalized)
          : CanaryAnalyzer.evaluateSampleMetric(metric, normalized);
      },
    );

    const counts: CanaryMetricCounts = {
      total: evaluations.length,
      passed: 0,
      improved: 0,
      degraded: 0,
      insufficientData: 0,
    };

    let totalWeight: number = 0;
    let evaluatedWeight: number = 0;
    let passingWeight: number = 0;
    const criticalFailures: Array<string> = [];
    const insufficientCriticalMetrics: Array<string> = [];

    for (const evaluation of evaluations) {
      totalWeight += evaluation.weight;

      switch (evaluation.status) {
        case CanaryMetricStatus.Pass:
          counts.passed += 1;
          evaluatedWeight += evaluation.weight;
          passingWeight += evaluation.weight;
          break;
        case CanaryMetricStatus.Improved:
          counts.improved += 1;
          evaluatedWeight += evaluation.weight;
          passingWeight += evaluation.weight;
          break;
        case CanaryMetricStatus.Degraded:
          counts.degraded += 1;
          evaluatedWeight += evaluation.weight;
          if (evaluation.critical) {
            criticalFailures.push(evaluation.id);
          }
          break;
        case CanaryMetricStatus.InsufficientData:
          counts.insufficientData += 1;
          if (evaluation.critical) {
            insufficientCriticalMetrics.push(evaluation.id);
          }
          break;
      }
    }

    const rawScore: number =
      evaluatedWeight > 0
        ? roundScore((passingWeight / evaluatedWeight) * 100)
        : 0;

    // 1. Critical metric fail-fast takes top precedence.
    if (criticalFailures.length > 0) {
      const names: Array<string> = evaluations
        .filter((e: CanaryMetricEvaluation): boolean => {
          return criticalFailures.includes(e.id);
        })
        .map((e: CanaryMetricEvaluation): string => {
          return e.name;
        });

      return {
        verdict: CanaryVerdict.Fail,
        score: 0,
        rawScore,
        passThreshold: normalized.passThreshold,
        marginalThreshold: normalized.marginalThreshold,
        criticalFailures,
        insufficientCriticalMetrics,
        counts,
        metrics: evaluations,
        summary: `Canary failed immediately because critical metric${names.length === 1 ? "" : "s"} degraded: ${names.join(", ")}.`,
      };
    }

    // 2. Check data sufficiency before issuing Pass/Marginal/Fail.
    const evaluatedWeightFraction: number =
      totalWeight > 0 ? evaluatedWeight / totalWeight : 0;
    const missingCriticalData: boolean =
      normalized.requireCriticalMetricsData &&
      insufficientCriticalMetrics.length > 0;

    if (
      evaluations.length === 0 ||
      evaluatedWeight <= 0 ||
      missingCriticalData ||
      evaluatedWeightFraction < normalized.minEvaluatedWeightFraction
    ) {
      const reason: string =
        evaluations.length === 0
          ? "No canary metrics were configured for evaluation."
          : missingCriticalData
            ? `Critical metric${insufficientCriticalMetrics.length === 1 ? "" : "s"} (${insufficientCriticalMetrics.join(", ")}) lacked sufficient data to evaluate safely.`
            : `Insufficient telemetry across canary and baseline cohorts (${counts.insufficientData}/${counts.total} metrics below minimum sample floor).`;

      return {
        verdict: CanaryVerdict.InsufficientData,
        score: 0,
        rawScore,
        passThreshold: normalized.passThreshold,
        marginalThreshold: normalized.marginalThreshold,
        criticalFailures,
        insufficientCriticalMetrics,
        counts,
        metrics: evaluations,
        summary: reason,
      };
    }

    // 3. Weighted composite scorecard verdict.
    const score: number = rawScore;
    let verdict: CanaryVerdict;
    let summary: string;

    if (score >= normalized.passThreshold) {
      verdict = CanaryVerdict.Pass;
      summary = `Canary passed with score ${formatNumber(score, 2)}/100 (threshold >= ${formatNumber(normalized.passThreshold, 2)}; ${counts.passed + counts.improved} passed, ${counts.degraded} degraded, ${counts.insufficientData} insufficient data).`;
    } else if (score >= normalized.marginalThreshold) {
      verdict = CanaryVerdict.Marginal;
      summary = `Canary is marginal with score ${formatNumber(score, 2)}/100 (marginal band ${formatNumber(normalized.marginalThreshold, 2)}-${formatNumber(normalized.passThreshold, 2)}; ${counts.degraded} metric${counts.degraded === 1 ? "" : "s"} degraded).`;
    } else {
      verdict = CanaryVerdict.Fail;
      summary = `Canary failed with score ${formatNumber(score, 2)}/100 (below marginal threshold ${formatNumber(normalized.marginalThreshold, 2)}; ${counts.degraded} metric${counts.degraded === 1 ? "" : "s"} degraded).`;
    }

    return {
      verdict,
      score,
      rawScore,
      passThreshold: normalized.passThreshold,
      marginalThreshold: normalized.marginalThreshold,
      criticalFailures,
      insufficientCriticalMetrics,
      counts,
      metrics: evaluations,
      summary,
    };
  }

  private static evaluateSampleMetric(
    metric: CanarySampleMetricInput,
    config: NormalizedAnalyzerConfig,
  ): CanaryMetricEvaluation {
    const weight: number = normalizeWeight(metric.weight);
    const critical: boolean = Boolean(metric.critical);
    const alpha: number = normalizeAlpha(metric.alpha, config.defaultAlpha);
    const minSampleSize: number =
      metric.minSampleSize !== undefined &&
      Number.isFinite(metric.minSampleSize) &&
      metric.minSampleSize >= 1
        ? Math.floor(metric.minSampleSize)
        : config.defaultMinSampleSize;

    const filter: CanaryOutlierFilter =
      metric.outlierFilter ?? CanaryOutlierFilter.None;
    const cleanBaseline: Array<number> = applyOutlierFilter(
      metric.baseline,
      filter,
    );
    const cleanCanary: Array<number> = applyOutlierFilter(
      metric.canary,
      filter,
    );

    const baselineStats: SampleSummaryStats =
      computeSummaryStats(cleanBaseline);
    const canaryStats: SampleSummaryStats = computeSummaryStats(cleanCanary);

    const requestedTest: CanaryStatisticalTest =
      metric.statisticalTest === undefined ||
      metric.statisticalTest === CanaryStatisticalTest.Auto ||
      metric.statisticalTest === CanaryStatisticalTest.TwoProportionZTest
        ? config.defaultSampleTest
        : metric.statisticalTest;

    const minRequiredForTest: number =
      requestedTest === CanaryStatisticalTest.WelchTTest
        ? Math.max(2, minSampleSize)
        : minSampleSize;

    if (
      baselineStats.count < minRequiredForTest ||
      canaryStats.count < minRequiredForTest
    ) {
      return {
        id: metric.id,
        name: metric.name,
        kind: metric.kind,
        direction: metric.direction,
        weight,
        critical,
        status: CanaryMetricStatus.InsufficientData,
        score: null,
        testUsed: requestedTest,
        pValue: null,
        effectSize: null,
        effectSizeMetric: null,
        absoluteShift: null,
        relativeShift: null,
        baselineStats,
        canaryStats,
        explanation: `${metric.name} has insufficient samples (baseline n=${baselineStats.count}, canary n=${canaryStats.count}; minimum required n=${minRequiredForTest}).`,
      };
    }

    const mwResult: MannWhitneyUResult = mannWhitneyUTest(
      cleanBaseline,
      cleanCanary,
      { alternative: StatisticalAlternative.TwoSided },
    );
    const welchResult: WelchTTestResult = welchTTest(
      cleanBaseline,
      cleanCanary,
      { alternative: StatisticalAlternative.TwoSided },
    );

    const minRelativeShift: number = normalizeFloor(
      metric.minRelativeShift,
      DEFAULT_MIN_SAMPLE_RELATIVE_SHIFT,
    );
    const minAbsoluteShift: number = normalizeFloor(metric.minAbsoluteShift, 0);

    let testUsed: CanaryStatisticalTest = requestedTest;
    let pValue: number;
    let effectSize: number;
    let effectSizeMetric: "rankBiserial" | "cohensD";
    let defaultEffectFloor: number;
    let baselineCenter: number;
    let canaryCenter: number;
    let shiftSign: number;

    if (requestedTest === CanaryStatisticalTest.MannWhitneyU) {
      pValue = mwResult.pValue;
      effectSize = mwResult.rankBiserialCorrelation;
      effectSizeMetric = "rankBiserial";
      defaultEffectFloor = DEFAULT_MIN_EFFECT_RANK_BISERIAL;
      baselineCenter = baselineStats.p50;
      canaryCenter = canaryStats.p50;
      shiftSign = Math.sign(mwResult.rankBiserialCorrelation);
    } else if (requestedTest === CanaryStatisticalTest.WelchTTest) {
      pValue = welchResult.pValue;
      effectSize = welchResult.cohensD;
      effectSizeMetric = "cohensD";
      defaultEffectFloor = DEFAULT_MIN_EFFECT_COHENS_D;
      baselineCenter = baselineStats.mean;
      canaryCenter = canaryStats.mean;
      shiftSign = Math.sign(welchResult.meanDifference);
    } else {
      // Combined: Bonferroni-adjusted min(p_MW, p_Welch) guarantees FWER <= alpha.
      const welchIsValid: boolean = welchResult.valid;
      const welchIsStronger: boolean =
        welchIsValid &&
        Number.isFinite(welchResult.cohensD) &&
        welchResult.pValue < mwResult.pValue;
      const rawMinP: number = welchIsValid
        ? Math.min(mwResult.pValue, welchResult.pValue)
        : mwResult.pValue;
      pValue = welchIsValid ? Math.min(1, 2 * rawMinP) : mwResult.pValue;

      if (welchIsStronger) {
        testUsed = CanaryStatisticalTest.Combined;
        effectSize = welchResult.cohensD;
        effectSizeMetric = "cohensD";
        defaultEffectFloor = DEFAULT_MIN_EFFECT_COHENS_D;
        baselineCenter = baselineStats.mean;
        canaryCenter = canaryStats.mean;
        shiftSign = Math.sign(welchResult.meanDifference);
      } else {
        testUsed = CanaryStatisticalTest.Combined;
        effectSize = mwResult.rankBiserialCorrelation;
        effectSizeMetric = "rankBiserial";
        defaultEffectFloor = DEFAULT_MIN_EFFECT_RANK_BISERIAL;
        baselineCenter = baselineStats.p50;
        canaryCenter = canaryStats.p50;
        shiftSign = Math.sign(mwResult.rankBiserialCorrelation);
      }
    }

    const absoluteShift: number = canaryCenter - baselineCenter;
    let relativeShift: number | null;

    if (baselineCenter !== 0) {
      relativeShift = absoluteShift / Math.abs(baselineCenter);
    } else if (absoluteShift === 0) {
      relativeShift = 0;
    } else {
      relativeShift = null;
    }

    /*
     * If medians were tied while ranks still shifted (e.g. upper-tail shift in
     * discrete values), fall back to mean shift for practical floor evaluation
     * so a genuine tail shift is not mistakenly zeroed out.
     */
    let floorAbsoluteShift: number = absoluteShift;
    let floorRelativeShift: number | null = relativeShift;

    if (
      absoluteShift === 0 &&
      shiftSign !== 0 &&
      welchResult.valid &&
      welchResult.meanDifference !== 0
    ) {
      floorAbsoluteShift = welchResult.meanDifference;
      floorRelativeShift = welchResult.relativeShift;
    }

    const minEffectSize: number = normalizeFloor(
      metric.minEffectSize,
      defaultEffectFloor,
    );
    const isSignificant: boolean = pValue < alpha;
    const meetsFloor: boolean = meetsPracticalFloors({
      effectSize,
      minEffectSize,
      relativeShift: floorRelativeShift,
      minRelativeShift,
      absoluteShift: floorAbsoluteShift,
      minAbsoluteShift,
    });

    const status: CanaryMetricStatus = classifyDirectionStatus({
      direction: metric.direction,
      shiftSign,
      isSignificant,
      meetsEffectFloor: meetsFloor,
    });

    const score: number = status === CanaryMetricStatus.Degraded ? 0 : 100;
    const centerLabel: string =
      effectSizeMetric === "rankBiserial" ? "median" : "mean";
    const baseText: string = formatValueWithUnit(baselineCenter, metric.unit);
    const canaryText: string = formatValueWithUnit(canaryCenter, metric.unit);
    const deltaText: string = formatRelativeChange(floorRelativeShift);
    const effectLabel: string =
      effectSizeMetric === "rankBiserial"
        ? `r=${formatNumber(effectSize, 3)}`
        : `d=${formatNumber(effectSize, 3)}`;

    let explanation: string;

    if (status === CanaryMetricStatus.Degraded) {
      explanation = `${metric.name} degraded: canary ${centerLabel} ${canaryText} vs baseline ${baseText} (${deltaText}, p=${formatPValue(pValue)}, ${effectLabel}).`;
    } else if (status === CanaryMetricStatus.Improved) {
      explanation = `${metric.name} improved: canary ${centerLabel} ${canaryText} vs baseline ${baseText} (${deltaText}, p=${formatPValue(pValue)}, ${effectLabel}).`;
    } else if (isSignificant && !meetsFloor) {
      explanation = `${metric.name} passed (below practical effect-size floor): canary ${centerLabel} ${canaryText} vs baseline ${baseText} (${deltaText}, p=${formatPValue(pValue)}, ${effectLabel}).`;
    } else {
      explanation = `${metric.name} passed: canary ${centerLabel} ${canaryText} vs baseline ${baseText} (${deltaText}, p=${formatPValue(pValue)}, ${effectLabel}).`;
    }

    return {
      id: metric.id,
      name: metric.name,
      kind: metric.kind,
      direction: metric.direction,
      weight,
      critical,
      status,
      score,
      testUsed,
      pValue,
      effectSize,
      effectSizeMetric,
      absoluteShift: floorAbsoluteShift,
      relativeShift: floorRelativeShift,
      baselineStats,
      canaryStats,
      mannWhitneyResult: mwResult,
      welchResult,
      explanation,
    };
  }

  private static evaluateRateMetric(
    metric: CanaryRateMetricInput,
    config: NormalizedAnalyzerConfig,
  ): CanaryMetricEvaluation {
    const weight: number = normalizeWeight(metric.weight);
    const critical: boolean = Boolean(metric.critical);
    const alpha: number = normalizeAlpha(metric.alpha, config.defaultAlpha);
    const minSampleSize: number =
      metric.minSampleSize !== undefined &&
      Number.isFinite(metric.minSampleSize) &&
      metric.minSampleSize >= 1
        ? Math.floor(metric.minSampleSize)
        : config.defaultMinRateSampleSize;

    const rateResult: TwoProportionZTestResult = twoProportionZTest(
      metric.baseline,
      metric.canary,
      { alternative: StatisticalAlternative.TwoSided },
    );

    const baselineStats: RateCohortStats = {
      events: rateResult.baselineEvents,
      total: rateResult.baselineTotal,
      rate: rateResult.baselineRate,
      wilsonCI: rateResult.baselineWilsonCI,
    };
    const canaryStats: RateCohortStats = {
      events: rateResult.canaryEvents,
      total: rateResult.canaryTotal,
      rate: rateResult.canaryRate,
      wilsonCI: rateResult.canaryWilsonCI,
    };

    if (
      !rateResult.valid ||
      rateResult.baselineTotal < minSampleSize ||
      rateResult.canaryTotal < minSampleSize
    ) {
      return {
        id: metric.id,
        name: metric.name,
        kind: metric.kind,
        direction: metric.direction,
        weight,
        critical,
        status: CanaryMetricStatus.InsufficientData,
        score: null,
        testUsed: CanaryStatisticalTest.TwoProportionZTest,
        pValue: null,
        effectSize: null,
        effectSizeMetric: null,
        absoluteShift: null,
        relativeShift: null,
        baselineStats,
        canaryStats,
        rateTestResult: rateResult,
        explanation: `${metric.name} has insufficient traffic (baseline n=${rateResult.baselineTotal}, canary n=${rateResult.canaryTotal}; minimum required n=${minSampleSize}).`,
      };
    }

    const minEffectSize: number = normalizeFloor(
      metric.minEffectSize,
      DEFAULT_MIN_EFFECT_COHENS_H,
    );
    const minRelativeShift: number = normalizeFloor(
      metric.minRelativeShift,
      DEFAULT_MIN_RATE_RELATIVE_SHIFT,
    );
    const minAbsoluteShift: number = normalizeFloor(
      metric.minAbsoluteShift,
      DEFAULT_MIN_RATE_ABSOLUTE_SHIFT,
    );

    const isSignificant: boolean = rateResult.pValue < alpha;
    const meetsFloor: boolean = meetsPracticalFloors({
      effectSize: rateResult.cohensH,
      minEffectSize,
      relativeShift: rateResult.relativeLift,
      minRelativeShift,
      absoluteShift: rateResult.absoluteLift,
      minAbsoluteShift,
    });

    const shiftSign: number = Math.sign(rateResult.absoluteLift);
    const status: CanaryMetricStatus = classifyDirectionStatus({
      direction: metric.direction,
      shiftSign,
      isSignificant,
      meetsEffectFloor: meetsFloor,
    });

    const score: number = status === CanaryMetricStatus.Degraded ? 0 : 100;
    const baseText: string = formatPercent(rateResult.baselineRate, 3);
    const canaryText: string = formatPercent(rateResult.canaryRate, 3);
    const deltaText: string = formatRelativeChange(rateResult.relativeLift);
    const effectText: string =
      rateResult.cohensH !== null
        ? `, h=${formatNumber(rateResult.cohensH, 3)}`
        : "";

    let explanation: string;

    if (status === CanaryMetricStatus.Degraded) {
      explanation = `${metric.name} degraded: canary ${canaryText} (${rateResult.canaryEvents}/${rateResult.canaryTotal}) vs baseline ${baseText} (${rateResult.baselineEvents}/${rateResult.baselineTotal}; ${deltaText}, p=${formatPValue(rateResult.pValue)}${effectText}).`;
    } else if (status === CanaryMetricStatus.Improved) {
      explanation = `${metric.name} improved: canary ${canaryText} (${rateResult.canaryEvents}/${rateResult.canaryTotal}) vs baseline ${baseText} (${rateResult.baselineEvents}/${rateResult.baselineTotal}; ${deltaText}, p=${formatPValue(rateResult.pValue)}${effectText}).`;
    } else if (isSignificant && !meetsFloor) {
      explanation = `${metric.name} passed (below practical effect-size floor): canary ${canaryText} vs baseline ${baseText} (${deltaText}, p=${formatPValue(rateResult.pValue)}${effectText}).`;
    } else {
      explanation = `${metric.name} passed: canary ${canaryText} (${rateResult.canaryEvents}/${rateResult.canaryTotal}) vs baseline ${baseText} (${rateResult.baselineEvents}/${rateResult.baselineTotal}; ${deltaText}, p=${formatPValue(rateResult.pValue)}${effectText}).`;
    }

    return {
      id: metric.id,
      name: metric.name,
      kind: metric.kind,
      direction: metric.direction,
      weight,
      critical,
      status,
      score,
      testUsed: CanaryStatisticalTest.TwoProportionZTest,
      pValue: rateResult.pValue,
      effectSize: rateResult.cohensH,
      effectSizeMetric: rateResult.cohensH !== null ? "cohensH" : null,
      absoluteShift: rateResult.absoluteLift,
      relativeShift: rateResult.relativeLift,
      baselineStats,
      canaryStats,
      rateTestResult: rateResult,
      explanation,
    };
  }
}
