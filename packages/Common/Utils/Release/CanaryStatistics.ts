/*
 * PURE, ZERO-DEPENDENCY STATISTICAL PRIMITIVES FOR CANARY ANALYSIS.
 *
 * Numerically stable implementations of:
 *   - Robust descriptive statistics (Welford mean/variance, linear-interpolated
 *     quantiles p25/p50/p75/p95/p99, IQR, MAD, outlier filtering/winsorizing).
 *   - Special functions (Lanczos log-gamma, regularized incomplete gamma ->
 *     high-precision erfc & normal CDF/survival, regularized incomplete beta ->
 *     exact Student's t CDF/p-value).
 *   - Mann-Whitney U test (tie-corrected midranks, exact DP p-value for small
 *     untied cohorts, tie- and continuity-corrected normal approximation for
 *     large/tied cohorts, rank-biserial correlation & CLES effect size).
 *   - Welch's unequal-variance t-test (Welch-Satterthwaite degrees of freedom,
 *     exact Student-t p-value, Cohen's d & relative mean shift).
 *   - Two-proportion rate Z-test (pooled SE, Yates continuity correction,
 *     Wilson score confidence intervals, Cohen's h, relative/absolute lift,
 *     and Poisson-rate fallback when event rate exceeds 1.0).
 */

export enum StatisticalAlternative {
  TwoSided = "TwoSided",
  Greater = "Greater",
  Less = "Less",
}

export interface SampleSummaryStats {
  count: number;
  droppedCount: number;
  mean: number;
  variance: number;
  stdDev: number;
  min: number;
  max: number;
  p25: number;
  p50: number;
  p75: number;
  p95: number;
  p99: number;
  iqr: number;
  mad: number;
  robustStdDev: number;
}

export interface MannWhitneyUOptions {
  alternative?: StatisticalAlternative | undefined;
  /**
   * Maximum product n1 * n2 (with n1 + n2 <= 40 and no ties) for which the
   * exact Mann-Whitney U distribution is computed via dynamic programming.
   * Defaults to 400.
   */
  exactThreshold?: number | undefined;
  /**
   * Whether to apply 0.5 continuity correction when using the normal
   * approximation. Defaults to true.
   */
  useContinuityCorrection?: boolean | undefined;
}

export interface MannWhitneyUResult {
  valid: boolean;
  method: "exact" | "asymptotic" | "degenerate" | "insufficient";
  baselineCount: number;
  canaryCount: number;
  /**
   * U statistic for the canary cohort: count of (baseline, canary) pairs with
   * canary > baseline, plus 0.5 per tie. Values above (n1 * n2) / 2 indicate
   * canary tends to be larger than baseline.
   */
  uCanary: number;
  /**
   * U statistic for the baseline cohort: n1 * n2 - uCanary.
   */
  uBaseline: number;
  /**
   * Minimum of uCanary and uBaseline (conventional symmetric U statistic).
   */
  uStatistic: number;
  /**
   * Signed asymptotic Z-score (positive when canary > baseline).
   */
  zScore: number;
  pValue: number;
  /**
   * Rank-biserial correlation in [-1, 1]: (2 * uCanary) / (n1 * n2) - 1.
   * Positive when canary tends to exceed baseline; negative when canary tends
   * to be lower than baseline.
   */
  rankBiserialCorrelation: number;
  /**
   * Common-language effect size (Vargha-Delaney A12) in [0, 1]:
   * uCanary / (n1 * n2) = P(canary > baseline) + 0.5 * P(canary == baseline).
   */
  commonLanguageEffectSize: number;
  tieCorrectionTerm: number;
}

export interface WelchTTestOptions {
  alternative?: StatisticalAlternative | undefined;
}

export interface WelchTTestResult {
  valid: boolean;
  baselineCount: number;
  canaryCount: number;
  baselineMean: number;
  canaryMean: number;
  baselineVariance: number;
  canaryVariance: number;
  meanDifference: number;
  /**
   * (canaryMean - baselineMean) / |baselineMean|, or 0 when both means are 0,
   * or null when baselineMean is 0 and canaryMean is non-zero.
   */
  relativeShift: number | null;
  standardError: number;
  tStatistic: number;
  degreesOfFreedom: number;
  pValue: number;
  /**
   * Standardized mean difference (canaryMean - baselineMean) / sPooled.
   * Positive when canaryMean > baselineMean.
   */
  cohensD: number;
}

export interface RateCohortInput {
  events: number;
  total: number;
}

export interface WilsonInterval {
  lower: number;
  upper: number;
}

export interface TwoProportionZTestOptions {
  alternative?: StatisticalAlternative | undefined;
  /**
   * Whether to apply Yates' continuity correction 0.5 * (1/n1 + 1/n2).
   * Defaults to true.
   */
  useContinuityCorrection?: boolean | undefined;
  /**
   * Z critical value for Wilson confidence intervals. Defaults to 1.959963984540054 (95% CI).
   */
  confidenceZ?: number | undefined;
}

export interface TwoProportionZTestResult {
  valid: boolean;
  method: "two_proportion_z" | "poisson_rate_z" | "degenerate" | "insufficient";
  baselineEvents: number;
  baselineTotal: number;
  canaryEvents: number;
  canaryTotal: number;
  baselineRate: number;
  canaryRate: number;
  baselineWilsonCI: WilsonInterval | null;
  canaryWilsonCI: WilsonInterval | null;
  absoluteLift: number;
  /**
   * (canaryRate - baselineRate) / baselineRate, or 0 when both rates are 0,
   * or null when baselineRate is 0 and canaryRate > 0.
   */
  relativeLift: number | null;
  pooledRate: number;
  standardError: number;
  zScore: number;
  pValue: number;
  /**
   * Cohen's h effect size for proportions:
   * 2 * asin(sqrt(pCanary)) - 2 * asin(sqrt(pBaseline)).
   * Null when either cohort rate exceeds 1.0 (Poisson-rate mode).
   */
  cohensH: number | null;
}

const LANCZOS_G: number = 7;
const LANCZOS_COEFFICIENTS: ReadonlyArray<number> = [
  0.99999999999980993, 676.5203681218851, -1259.1392167224028,
  771.32342877765313, -176.61502916214059, 12.507343278686905,
  -0.13857109526572012, 9.9843695780195716e-6, 1.5056327351493116e-7,
];

const FPMIN: number = 1e-300;
const SERIES_EPS: number = 1e-15;
const BETA_EPS: number = 1e-14;
const MAX_ITERATIONS: number = 300;
const MAD_TO_STD_FACTOR: number = 1.4826;
const MODIFIED_Z_FACTOR: number = 0.6745;
const DEFAULT_CONFIDENCE_Z_95: number = 1.959963984540054;
const DEFAULT_EXACT_MW_THRESHOLD: number = 400;
const MAX_EXACT_MW_TOTAL_N: number = 40;

function clamp01(value: number): number {
  if (Number.isNaN(value)) {
    return NaN;
  }

  if (value <= 0) {
    return 0;
  }

  if (value >= 1) {
    return 1;
  }

  return value;
}

/**
 * Filters out NaN, Infinity, and -Infinity without mutating the caller's array.
 */
export function sanitizeSamples(samples: ReadonlyArray<number>): Array<number> {
  const clean: Array<number> = [];

  for (let i: number = 0; i < samples.length; i++) {
    const value: number = samples[i]!;

    if (typeof value === "number" && Number.isFinite(value)) {
      clean.push(value);
    }
  }

  return clean;
}

/**
 * Computes a quantile from an already-sorted ascending array of finite numbers
 * using R-7 / NumPy linear interpolation.
 */
export function computeQuantileFromSorted(
  sorted: ReadonlyArray<number>,
  p: number,
): number {
  const n: number = sorted.length;

  if (n === 0 || Number.isNaN(p)) {
    return NaN;
  }

  if (n === 1) {
    return sorted[0]!;
  }

  const clampedP: number = clamp01(p);
  const index: number = clampedP * (n - 1);
  const lower: number = Math.floor(index);
  const upper: number = Math.ceil(index);

  if (lower === upper) {
    return sorted[lower]!;
  }

  const fraction: number = index - lower;
  const lowValue: number = sorted[lower]!;
  const highValue: number = sorted[upper]!;

  return lowValue + fraction * (highValue - lowValue);
}

/**
 * Computes the p-th quantile (p in [0, 1]) after filtering non-finite values.
 */
export function computeQuantile(
  samples: ReadonlyArray<number>,
  p: number,
): number {
  const clean: Array<number> = sanitizeSamples(samples);

  if (clean.length === 0) {
    return NaN;
  }

  clean.sort((a: number, b: number): number => {
    return a - b;
  });

  return computeQuantileFromSorted(clean, p);
}

/**
 * Computes mean, unbiased sample variance, quantiles (p25/p50/p75/p95/p99),
 * IQR, and MAD using Welford's numerically stable one-pass algorithm for mean
 * and variance.
 */
export function computeSummaryStats(
  samples: ReadonlyArray<number>,
): SampleSummaryStats {
  const clean: Array<number> = sanitizeSamples(samples);
  const count: number = clean.length;
  const droppedCount: number = samples.length - count;

  if (count === 0) {
    return {
      count: 0,
      droppedCount,
      mean: NaN,
      variance: NaN,
      stdDev: NaN,
      min: NaN,
      max: NaN,
      p25: NaN,
      p50: NaN,
      p75: NaN,
      p95: NaN,
      p99: NaN,
      iqr: NaN,
      mad: NaN,
      robustStdDev: NaN,
    };
  }

  let mean: number = 0;
  let m2: number = 0;

  for (let i: number = 0; i < count; i++) {
    const value: number = clean[i]!;
    const delta: number = value - mean;
    mean += delta / (i + 1);
    const delta2: number = value - mean;
    m2 += delta * delta2;
  }

  const variance: number = count >= 2 ? Math.max(0, m2 / (count - 1)) : 0;
  const stdDev: number = Math.sqrt(variance);

  clean.sort((a: number, b: number): number => {
    return a - b;
  });

  const min: number = clean[0]!;
  const max: number = clean[count - 1]!;
  const p25: number = computeQuantileFromSorted(clean, 0.25);
  const p50: number = computeQuantileFromSorted(clean, 0.5);
  const p75: number = computeQuantileFromSorted(clean, 0.75);
  const p95: number = computeQuantileFromSorted(clean, 0.95);
  const p99: number = computeQuantileFromSorted(clean, 0.99);
  const iqr: number = p75 - p25;

  const absDeviations: Array<number> = new Array<number>(count);

  for (let i: number = 0; i < count; i++) {
    absDeviations[i] = Math.abs(clean[i]! - p50);
  }

  absDeviations.sort((a: number, b: number): number => {
    return a - b;
  });

  const mad: number = computeQuantileFromSorted(absDeviations, 0.5);

  return {
    count,
    droppedCount,
    mean,
    variance,
    stdDev,
    min,
    max,
    p25,
    p50,
    p75,
    p95,
    p99,
    iqr,
    mad,
    robustStdDev: MAD_TO_STD_FACTOR * mad,
  };
}

/**
 * Removes extreme outliers outside Tukey's [Q1 - k*IQR, Q3 + k*IQR] fence.
 * When IQR is 0 (mostly constant distribution) or n < 4, returns sanitized
 * samples unchanged so constant series are never wiped out.
 */
export function filterOutliersIqr(
  samples: ReadonlyArray<number>,
  multiplier: number = 1.5,
): Array<number> {
  const clean: Array<number> = sanitizeSamples(samples);

  if (clean.length < 4 || !Number.isFinite(multiplier) || multiplier <= 0) {
    return clean;
  }

  const sorted: Array<number> = [...clean].sort(
    (a: number, b: number): number => {
      return a - b;
    },
  );
  const q1: number = computeQuantileFromSorted(sorted, 0.25);
  const q3: number = computeQuantileFromSorted(sorted, 0.75);
  const iqr: number = q3 - q1;

  if (iqr <= 0) {
    return clean;
  }

  const lowerFence: number = q1 - multiplier * iqr;
  const upperFence: number = q3 + multiplier * iqr;

  return clean.filter((value: number): boolean => {
    return value >= lowerFence && value <= upperFence;
  });
}

/**
 * Removes extreme outliers whose Iglewicz-Hoaglin modified Z-score
 * (0.6745 * |x - median| / MAD) exceeds the threshold (default 3.5).
 * When MAD is 0 or n < 3, returns sanitized samples unchanged.
 */
export function filterOutliersMad(
  samples: ReadonlyArray<number>,
  threshold: number = 3.5,
): Array<number> {
  const clean: Array<number> = sanitizeSamples(samples);

  if (clean.length < 3 || !Number.isFinite(threshold) || threshold <= 0) {
    return clean;
  }

  const stats: SampleSummaryStats = computeSummaryStats(clean);

  if (stats.mad <= 0) {
    return clean;
  }

  return clean.filter((value: number): boolean => {
    const modifiedZ: number =
      (MODIFIED_Z_FACTOR * Math.abs(value - stats.p50)) / stats.mad;
    return modifiedZ <= threshold;
  });
}

/**
 * Clamps extreme tail observations to the [lowerQuantile, upperQuantile] range
 * rather than dropping them.
 */
export function winsorizeSamples(
  samples: ReadonlyArray<number>,
  lowerQuantile: number = 0.01,
  upperQuantile: number = 0.99,
): Array<number> {
  const clean: Array<number> = sanitizeSamples(samples);

  if (clean.length < 2) {
    return clean;
  }

  const lowQ: number = clamp01(Math.min(lowerQuantile, upperQuantile));
  const highQ: number = clamp01(Math.max(lowerQuantile, upperQuantile));
  const sorted: Array<number> = [...clean].sort(
    (a: number, b: number): number => {
      return a - b;
    },
  );
  const lowerBound: number = computeQuantileFromSorted(sorted, lowQ);
  const upperBound: number = computeQuantileFromSorted(sorted, highQ);

  return clean.map((value: number): number => {
    if (value < lowerBound) {
      return lowerBound;
    }

    if (value > upperBound) {
      return upperBound;
    }

    return value;
  });
}

/**
 * Natural logarithm of the Gamma function ln(Gamma(z)) via Lanczos
 * approximation (g = 7, 9 coefficients; ~15 digits of precision for z > 0).
 */
export function logGamma(z: number): number {
  if (!Number.isFinite(z)) {
    return z === Infinity ? Infinity : NaN;
  }

  if (z <= 0) {
    if (Number.isInteger(z)) {
      return Infinity;
    }

    // Reflection formula: Gamma(z) * Gamma(1 - z) = pi / sin(pi * z)
    return (
      Math.log(Math.PI / Math.abs(Math.sin(Math.PI * z))) - logGamma(1 - z)
    );
  }

  if (z < 0.5) {
    return Math.log(Math.PI / Math.sin(Math.PI * z)) - logGamma(1 - z);
  }

  const zm1: number = z - 1;
  let x: number = LANCZOS_COEFFICIENTS[0]!;

  for (let i: number = 1; i < LANCZOS_COEFFICIENTS.length; i++) {
    x += LANCZOS_COEFFICIENTS[i]! / (zm1 + i);
  }

  const t: number = zm1 + LANCZOS_G + 0.5;

  return (
    0.5 * Math.log(2 * Math.PI) + (zm1 + 0.5) * Math.log(t) - t + Math.log(x)
  );
}

/**
 * Regularized lower incomplete gamma function P(a, x) via series expansion
 * (best for x < a + 1).
 */
function gammaPSeries(a: number, x: number): number {
  let ap: number = a;
  let sum: number = 1 / a;
  let delta: number = sum;

  for (let n: number = 1; n <= MAX_ITERATIONS; n++) {
    ap += 1;
    delta *= x / ap;
    sum += delta;

    if (Math.abs(delta) < Math.abs(sum) * SERIES_EPS) {
      break;
    }
  }

  return clamp01(sum * Math.exp(-x + a * Math.log(x) - logGamma(a)));
}

/**
 * Regularized upper incomplete gamma function Q(a, x) via Modified Lentz
 * continued fraction (best for x >= a + 1).
 */
function gammaQContinuedFraction(a: number, x: number): number {
  let b: number = x + 1 - a;
  let c: number = 1 / FPMIN;
  let d: number = 1 / b;
  let h: number = d;

  for (let i: number = 1; i <= MAX_ITERATIONS; i++) {
    const an: number = -i * (i - a);
    b += 2;
    d = an * d + b;

    if (Math.abs(d) < FPMIN) {
      d = FPMIN;
    }

    c = b + an / c;

    if (Math.abs(c) < FPMIN) {
      c = FPMIN;
    }

    d = 1 / d;
    const delta: number = d * c;
    h *= delta;

    if (Math.abs(delta - 1) < SERIES_EPS) {
      break;
    }
  }

  return clamp01(Math.exp(-x + a * Math.log(x) - logGamma(a)) * h);
}

/**
 * Regularized upper incomplete gamma function Q(a, x) = 1 - P(a, x).
 */
export function regularizedGammaQ(a: number, x: number): number {
  if (!Number.isFinite(a) || a <= 0 || Number.isNaN(x)) {
    return NaN;
  }

  if (x <= 0) {
    return 1;
  }

  if (!Number.isFinite(x)) {
    return 0;
  }

  if (x < a + 1) {
    return clamp01(1 - gammaPSeries(a, x));
  }

  return gammaQContinuedFraction(a, x);
}

/**
 * Complementary error function erfc(x) = 1 - erf(x), full double precision
 * even deep in the positive tail via Q(1/2, x^2).
 */
export function erfc(x: number): number {
  if (Number.isNaN(x)) {
    return NaN;
  }

  if (x === 0) {
    return 1;
  }

  if (x < 0) {
    return 2 - erfc(-x);
  }

  if (x > 27) {
    return 0;
  }

  return regularizedGammaQ(0.5, x * x);
}

/**
 * Standard normal cumulative distribution function Phi(z) = P(Z <= z).
 */
export function normalCdf(z: number): number {
  if (Number.isNaN(z)) {
    return NaN;
  }

  if (z === Infinity) {
    return 1;
  }

  if (z === -Infinity) {
    return 0;
  }

  if (z >= 0) {
    return clamp01(1 - 0.5 * erfc(z / Math.SQRT2));
  }

  return clamp01(0.5 * erfc(-z / Math.SQRT2));
}

/**
 * Standard normal upper tail (survival) probability P(Z >= z), computed
 * directly without 1 - CDF cancellation in the extreme right tail.
 */
export function normalSurvival(z: number): number {
  if (Number.isNaN(z)) {
    return NaN;
  }

  if (z === Infinity) {
    return 0;
  }

  if (z === -Infinity) {
    return 1;
  }

  if (z >= 0) {
    return clamp01(0.5 * erfc(z / Math.SQRT2));
  }

  return clamp01(1 - 0.5 * erfc(-z / Math.SQRT2));
}

/**
 * Continued fraction for the regularized incomplete beta function I_x(a, b)
 * (Numerical Recipes Modified Lentz algorithm).
 */
function incompleteBetaContinuedFraction(
  a: number,
  b: number,
  x: number,
): number {
  const qab: number = a + b;
  const qap: number = a + 1;
  const qam: number = a - 1;

  let c: number = 1;
  let d: number = 1 - (qab * x) / qap;

  if (Math.abs(d) < FPMIN) {
    d = FPMIN;
  }

  d = 1 / d;
  let h: number = d;

  for (let m: number = 1; m <= MAX_ITERATIONS; m++) {
    const m2: number = 2 * m;

    // Even step
    let aa: number = (m * (b - m) * x) / ((qam + m2) * (a + m2));
    d = 1 + aa * d;

    if (Math.abs(d) < FPMIN) {
      d = FPMIN;
    }

    c = 1 + aa / c;

    if (Math.abs(c) < FPMIN) {
      c = FPMIN;
    }

    d = 1 / d;
    h *= d * c;

    // Odd step
    aa = (-(a + m) * (qab + m) * x) / ((a + m2) * (qap + m2));
    d = 1 + aa * d;

    if (Math.abs(d) < FPMIN) {
      d = FPMIN;
    }

    c = 1 + aa / c;

    if (Math.abs(c) < FPMIN) {
      c = FPMIN;
    }

    d = 1 / d;
    const delta: number = d * c;
    h *= delta;

    if (Math.abs(delta - 1) < BETA_EPS) {
      break;
    }
  }

  return h;
}

/**
 * Regularized incomplete beta function I_x(a, b) for x in [0, 1], a > 0, b > 0.
 */
export function regularizedIncompleteBeta(
  x: number,
  a: number,
  b: number,
): number {
  if (
    Number.isNaN(x) ||
    !Number.isFinite(a) ||
    !Number.isFinite(b) ||
    a <= 0 ||
    b <= 0
  ) {
    return NaN;
  }

  if (x <= 0) {
    return 0;
  }

  if (x >= 1) {
    return 1;
  }

  const logBt: number =
    logGamma(a + b) -
    logGamma(a) -
    logGamma(b) +
    a * Math.log(x) +
    b * Math.log(1 - x);
  const bt: number = Math.exp(logBt);

  if (x < (a + 1) / (a + b + 2)) {
    return clamp01((bt * incompleteBetaContinuedFraction(a, b, x)) / a);
  }

  return clamp01(1 - (bt * incompleteBetaContinuedFraction(b, a, 1 - x)) / b);
}

/**
 * Two-sided p-value P(|T_df| >= |t|) for Student's t distribution with df > 0.
 */
export function studentTTwoSidedPValue(t: number, df: number): number {
  if (Number.isNaN(t) || Number.isNaN(df) || df <= 0) {
    return NaN;
  }

  if (t === 0) {
    return 1;
  }

  if (!Number.isFinite(t)) {
    return 0;
  }

  // For very large df, Student's t is indistinguishable from standard normal.
  if (!Number.isFinite(df) || df > 1e7) {
    return clamp01(erfc(Math.abs(t) / Math.SQRT2));
  }

  const tSq: number = t * t;

  if (!Number.isFinite(tSq)) {
    return 0;
  }

  const x: number = df / (df + tSq);

  return clamp01(regularizedIncompleteBeta(x, df / 2, 0.5));
}

/**
 * Student's t cumulative distribution function P(T_df <= t).
 */
export function studentTCdf(t: number, df: number): number {
  if (Number.isNaN(t) || Number.isNaN(df) || df <= 0) {
    return NaN;
  }

  if (t === 0) {
    return 0.5;
  }

  const halfTwoSided: number = 0.5 * studentTTwoSidedPValue(t, df);

  return t > 0 ? clamp01(1 - halfTwoSided) : clamp01(halfTwoSided);
}

/**
 * Exact Mann-Whitney U count distribution for n1 baseline and n2 canary
 * observations with no ties, using the recurrence:
 *   W(i, j, u) = W(i - 1, j, u) + W(i, j - 1, u - i)
 * where u is the number of (baseline, canary) pairs with baseline < canary.
 */
function exactMannWhitneyCounts(n1: number, n2: number): Array<number> {
  let prev: Array<Array<number>> = new Array<Array<number>>(n2 + 1);

  for (let j: number = 0; j <= n2; j++) {
    prev[j] = [1];
  }

  for (let i: number = 1; i <= n1; i++) {
    const next: Array<Array<number>> = new Array<Array<number>>(n2 + 1);
    next[0] = [1];

    for (let j: number = 1; j <= n2; j++) {
      const maxU: number = i * j;
      const row: Array<number> = new Array<number>(maxU + 1);
      const prevRow: Array<number> = prev[j]!;
      const leftRow: Array<number> = next[j - 1]!;

      for (let u: number = 0; u <= maxU; u++) {
        const fromUp: number = u < prevRow.length ? prevRow[u]! : 0;
        const fromLeft: number =
          u >= i && u - i < leftRow.length ? leftRow[u - i]! : 0;
        row[u] = fromUp + fromLeft;
      }

      next[j] = row;
    }

    prev = next;
  }

  return prev[n2]!;
}

/**
 * Two-sample Mann-Whitney U (Wilcoxon rank-sum) test comparing canary vs
 * baseline samples.
 *
 * Sign convention:
 *   - `uCanary > (n1 * n2) / 2`, `zScore > 0`, and `rankBiserialCorrelation > 0`
 *     mean canary values tend to be HIGHER than baseline values.
 *   - `alternative = Greater` tests H1: canary > baseline.
 *   - `alternative = Less` tests H1: canary < baseline.
 *   - `alternative = TwoSided` tests H1: canary != baseline.
 */
export function mannWhitneyUTest(
  baseline: ReadonlyArray<number>,
  canary: ReadonlyArray<number>,
  options?: MannWhitneyUOptions,
): MannWhitneyUResult {
  const cleanBaseline: Array<number> = sanitizeSamples(baseline);
  const cleanCanary: Array<number> = sanitizeSamples(canary);
  const n1: number = cleanBaseline.length;
  const n2: number = cleanCanary.length;

  if (n1 === 0 || n2 === 0) {
    return {
      valid: false,
      method: "insufficient",
      baselineCount: n1,
      canaryCount: n2,
      uCanary: 0,
      uBaseline: 0,
      uStatistic: 0,
      zScore: 0,
      pValue: 1,
      rankBiserialCorrelation: 0,
      commonLanguageEffectSize: 0.5,
      tieCorrectionTerm: 0,
    };
  }

  const alternative: StatisticalAlternative =
    options?.alternative ?? StatisticalAlternative.TwoSided;
  const exactThreshold: number =
    options?.exactThreshold ?? DEFAULT_EXACT_MW_THRESHOLD;
  const useContinuityCorrection: boolean =
    options?.useContinuityCorrection ?? true;

  const totalN: number = n1 + n2;
  const pooled: Array<{ value: number; isCanary: boolean }> = new Array<{
    value: number;
    isCanary: boolean;
  }>(totalN);

  for (let i: number = 0; i < n1; i++) {
    pooled[i] = { value: cleanBaseline[i]!, isCanary: false };
  }

  for (let i: number = 0; i < n2; i++) {
    pooled[n1 + i] = { value: cleanCanary[i]!, isCanary: true };
  }

  pooled.sort(
    (
      a: { value: number; isCanary: boolean },
      b: { value: number; isCanary: boolean },
    ): number => {
      return a.value - b.value;
    },
  );

  // Assign 1-based midranks for ties and accumulate tie correction sum(t^3 - t).
  let rankSumCanary: number = 0;
  let tieCorrectionTerm: number = 0;
  let index: number = 0;

  while (index < totalN) {
    let end: number = index + 1;
    const currentValue: number = pooled[index]!.value;

    while (end < totalN && pooled[end]!.value === currentValue) {
      end++;
    }

    const groupSize: number = end - index;
    // Average of 1-based ranks (index + 1) through end:
    const midRank: number = (index + 1 + end) / 2;

    if (groupSize > 1) {
      tieCorrectionTerm += groupSize * groupSize * groupSize - groupSize;
    }

    for (let k: number = index; k < end; k++) {
      if (pooled[k]!.isCanary) {
        rankSumCanary += midRank;
      }
    }

    index = end;
  }

  const n1n2: number = n1 * n2;
  const uCanary: number = Math.max(
    0,
    Math.min(n1n2, rankSumCanary - (n2 * (n2 + 1)) / 2),
  );
  const uBaseline: number = n1n2 - uCanary;
  const uStatistic: number = Math.min(uCanary, uBaseline);
  const rankBiserialCorrelation: number = (2 * uCanary) / n1n2 - 1;
  const commonLanguageEffectSize: number = uCanary / n1n2;

  const meanU: number = n1n2 / 2;
  const tieAdjustment: number =
    totalN > 1 ? tieCorrectionTerm / (totalN * (totalN - 1)) : 0;
  const varianceU: number = (n1n2 / 12) * (totalN + 1 - tieAdjustment);

  const allTied: boolean =
    totalN > 1 && tieCorrectionTerm >= totalN * totalN * totalN - totalN;

  if (allTied || varianceU <= 0) {
    // Every value across both cohorts is identical.
    return {
      valid: true,
      method: "degenerate",
      baselineCount: n1,
      canaryCount: n2,
      uCanary,
      uBaseline,
      uStatistic,
      zScore: 0,
      pValue: 1,
      rankBiserialCorrelation: 0,
      commonLanguageEffectSize: 0.5,
      tieCorrectionTerm,
    };
  }

  const sigmaU: number = Math.sqrt(varianceU);
  const zScore: number = (uCanary - meanU) / sigmaU;

  // Use exact DP distribution for small untied cohorts.
  if (
    tieCorrectionTerm === 0 &&
    totalN <= MAX_EXACT_MW_TOTAL_N &&
    n1n2 <= exactThreshold
  ) {
    const counts: Array<number> = exactMannWhitneyCounts(n1, n2);
    let totalArrangements: number = 0;

    for (let u: number = 0; u < counts.length; u++) {
      totalArrangements += counts[u]!;
    }

    const uInt: number = Math.round(uCanary);
    let tailUpperCount: number = 0;
    let tailLowerCount: number = 0;

    for (let u: number = uInt; u < counts.length; u++) {
      tailUpperCount += counts[u]!;
    }

    for (let u: number = 0; u <= uInt; u++) {
      tailLowerCount += counts[u]!;
    }

    const pGreater: number = clamp01(tailUpperCount / totalArrangements);
    const pLess: number = clamp01(tailLowerCount / totalArrangements);
    let pValue: number;

    if (alternative === StatisticalAlternative.Greater) {
      pValue = pGreater;
    } else if (alternative === StatisticalAlternative.Less) {
      pValue = pLess;
    } else {
      pValue = clamp01(2 * Math.min(pGreater, pLess));
    }

    return {
      valid: true,
      method: "exact",
      baselineCount: n1,
      canaryCount: n2,
      uCanary,
      uBaseline,
      uStatistic,
      zScore,
      pValue,
      rankBiserialCorrelation,
      commonLanguageEffectSize,
      tieCorrectionTerm,
    };
  }

  // Asymptotic tie-corrected normal approximation with optional continuity correction.
  const cc: number = useContinuityCorrection ? 0.5 : 0;
  let pValue: number;

  if (alternative === StatisticalAlternative.Greater) {
    pValue = normalSurvival((uCanary - meanU - cc) / sigmaU);
  } else if (alternative === StatisticalAlternative.Less) {
    pValue = normalCdf((uCanary - meanU + cc) / sigmaU);
  } else {
    const zMag: number = Math.max(0, Math.abs(uCanary - meanU) - cc) / sigmaU;
    pValue = clamp01(2 * normalSurvival(zMag));
  }

  return {
    valid: true,
    method: "asymptotic",
    baselineCount: n1,
    canaryCount: n2,
    uCanary,
    uBaseline,
    uStatistic,
    zScore,
    pValue,
    rankBiserialCorrelation,
    commonLanguageEffectSize,
    tieCorrectionTerm,
  };
}

/**
 * Welch's unequal-variance two-sample t-test with Welch-Satterthwaite degrees
 * of freedom and exact Student-t p-values via the regularized incomplete beta
 * function.
 *
 * Sign convention:
 *   - `meanDifference = canaryMean - baselineMean` (positive when canary > baseline).
 *   - `alternative = Greater` tests H1: canaryMean > baselineMean.
 *   - `alternative = Less` tests H1: canaryMean < baselineMean.
 *   - `alternative = TwoSided` tests H1: canaryMean != baselineMean.
 */
export function welchTTest(
  baseline: ReadonlyArray<number>,
  canary: ReadonlyArray<number>,
  options?: WelchTTestOptions,
): WelchTTestResult {
  const baselineStats: SampleSummaryStats = computeSummaryStats(baseline);
  const canaryStats: SampleSummaryStats = computeSummaryStats(canary);
  const n1: number = baselineStats.count;
  const n2: number = canaryStats.count;

  if (n1 < 2 || n2 < 2) {
    return {
      valid: false,
      baselineCount: n1,
      canaryCount: n2,
      baselineMean: baselineStats.mean,
      canaryMean: canaryStats.mean,
      baselineVariance: baselineStats.variance,
      canaryVariance: canaryStats.variance,
      meanDifference:
        n1 > 0 && n2 > 0 ? canaryStats.mean - baselineStats.mean : NaN,
      relativeShift: null,
      standardError: NaN,
      tStatistic: 0,
      degreesOfFreedom: 0,
      pValue: 1,
      cohensD: 0,
    };
  }

  const alternative: StatisticalAlternative =
    options?.alternative ?? StatisticalAlternative.TwoSided;

  const mean1: number = baselineStats.mean;
  const mean2: number = canaryStats.mean;
  const var1: number = baselineStats.variance;
  const var2: number = canaryStats.variance;
  const meanDifference: number = mean2 - mean1;

  let relativeShift: number | null;

  if (mean1 !== 0) {
    relativeShift = meanDifference / Math.abs(mean1);
  } else if (meanDifference === 0) {
    relativeShift = 0;
  } else {
    relativeShift = null;
  }

  const pooledVariance: number =
    ((n1 - 1) * var1 + (n2 - 1) * var2) / (n1 + n2 - 2);
  const pooledStdDev: number = Math.sqrt(Math.max(0, pooledVariance));

  const v1: number = var1 / n1;
  const v2: number = var2 / n2;
  const seSq: number = v1 + v2;

  // Handle zero-variance (constant) cohorts without producing NaN.
  if (seSq <= 0) {
    if (meanDifference === 0) {
      return {
        valid: true,
        baselineCount: n1,
        canaryCount: n2,
        baselineMean: mean1,
        canaryMean: mean2,
        baselineVariance: var1,
        canaryVariance: var2,
        meanDifference: 0,
        relativeShift: 0,
        standardError: 0,
        tStatistic: 0,
        degreesOfFreedom: n1 + n2 - 2,
        pValue: 1,
        cohensD: 0,
      };
    }

    const sign: number = meanDifference > 0 ? 1 : -1;
    let pValue: number;

    if (alternative === StatisticalAlternative.TwoSided) {
      pValue = 0;
    } else if (alternative === StatisticalAlternative.Greater) {
      pValue = sign > 0 ? 0 : 1;
    } else {
      pValue = sign < 0 ? 0 : 1;
    }

    return {
      valid: true,
      baselineCount: n1,
      canaryCount: n2,
      baselineMean: mean1,
      canaryMean: mean2,
      baselineVariance: var1,
      canaryVariance: var2,
      meanDifference,
      relativeShift,
      standardError: 0,
      tStatistic: sign * Infinity,
      degreesOfFreedom: n1 + n2 - 2,
      pValue,
      cohensD: sign * Infinity,
    };
  }

  const standardError: number = Math.sqrt(seSq);
  const tStatistic: number = meanDifference / standardError;
  const dfDenom: number = (v1 * v1) / (n1 - 1) + (v2 * v2) / (n2 - 1);
  const degreesOfFreedom: number =
    dfDenom > 0 ? (seSq * seSq) / dfDenom : n1 + n2 - 2;

  const cohensD: number =
    pooledStdDev > 0
      ? meanDifference / pooledStdDev
      : meanDifference === 0
        ? 0
        : Math.sign(meanDifference) * Infinity;

  const twoSidedP: number = studentTTwoSidedPValue(
    tStatistic,
    degreesOfFreedom,
  );
  let pValue: number;

  if (alternative === StatisticalAlternative.TwoSided) {
    pValue = twoSidedP;
  } else if (alternative === StatisticalAlternative.Greater) {
    pValue =
      tStatistic >= 0 ? clamp01(0.5 * twoSidedP) : clamp01(1 - 0.5 * twoSidedP);
  } else {
    pValue =
      tStatistic <= 0 ? clamp01(0.5 * twoSidedP) : clamp01(1 - 0.5 * twoSidedP);
  }

  return {
    valid: true,
    baselineCount: n1,
    canaryCount: n2,
    baselineMean: mean1,
    canaryMean: mean2,
    baselineVariance: var1,
    canaryVariance: var2,
    meanDifference,
    relativeShift,
    standardError,
    tStatistic,
    degreesOfFreedom,
    pValue,
    cohensD,
  };
}

/**
 * Wilson score confidence interval for a binomial proportion events / total.
 * Remains well-behaved at the 0% and 100% boundaries and on small samples.
 */
export function wilsonConfidenceInterval(
  events: number,
  total: number,
  z: number = DEFAULT_CONFIDENCE_Z_95,
): WilsonInterval {
  if (
    !Number.isFinite(events) ||
    !Number.isFinite(total) ||
    total <= 0 ||
    events < 0 ||
    events > total ||
    !Number.isFinite(z) ||
    z < 0
  ) {
    return { lower: NaN, upper: NaN };
  }

  const p: number = events / total;
  const z2: number = z * z;
  const denom: number = 1 + z2 / total;
  const center: number = (p + z2 / (2 * total)) / denom;
  const margin: number =
    (z * Math.sqrt((p * (1 - p) + z2 / (4 * total)) / total)) / denom;

  return {
    lower: events === 0 ? 0 : clamp01(center - margin),
    upper: events === total ? 1 : clamp01(center + margin),
  };
}

/**
 * Two-proportion Z-test (with pooled SE, Yates continuity correction, Wilson
 * score CIs, and Cohen's h effect size) for comparing error or exception rates
 * between baseline and canary cohorts.
 *
 * When either cohort has events > total (e.g. multiple exceptions per request),
 * automatically uses the two-sample Poisson-rate Z-test so the variance never
 * goes negative.
 */
export function twoProportionZTest(
  baseline: RateCohortInput,
  canary: RateCohortInput,
  options?: TwoProportionZTestOptions,
): TwoProportionZTestResult {
  const bEvents: number = baseline.events;
  const bTotal: number = baseline.total;
  const cEvents: number = canary.events;
  const cTotal: number = canary.total;

  if (
    !Number.isFinite(bEvents) ||
    !Number.isFinite(bTotal) ||
    !Number.isFinite(cEvents) ||
    !Number.isFinite(cTotal) ||
    bTotal <= 0 ||
    cTotal <= 0 ||
    bEvents < 0 ||
    cEvents < 0
  ) {
    return {
      valid: false,
      method: "insufficient",
      baselineEvents: Number.isFinite(bEvents) ? bEvents : 0,
      baselineTotal: Number.isFinite(bTotal) ? bTotal : 0,
      canaryEvents: Number.isFinite(cEvents) ? cEvents : 0,
      canaryTotal: Number.isFinite(cTotal) ? cTotal : 0,
      baselineRate: NaN,
      canaryRate: NaN,
      baselineWilsonCI: null,
      canaryWilsonCI: null,
      absoluteLift: NaN,
      relativeLift: null,
      pooledRate: NaN,
      standardError: NaN,
      zScore: 0,
      pValue: 1,
      cohensH: null,
    };
  }

  const alternative: StatisticalAlternative =
    options?.alternative ?? StatisticalAlternative.TwoSided;
  const useContinuityCorrection: boolean =
    options?.useContinuityCorrection ?? true;
  const confidenceZ: number = options?.confidenceZ ?? DEFAULT_CONFIDENCE_Z_95;

  const p1: number = bEvents / bTotal;
  const p2: number = cEvents / cTotal;
  const absoluteLift: number = p2 - p1;

  let relativeLift: number | null;

  if (p1 > 0) {
    relativeLift = absoluteLift / p1;
  } else if (p2 === 0) {
    relativeLift = 0;
  } else {
    relativeLift = null;
  }

  const isTrueProportion: boolean = bEvents <= bTotal && cEvents <= cTotal;
  const baselineWilsonCI: WilsonInterval | null = isTrueProportion
    ? wilsonConfidenceInterval(bEvents, bTotal, confidenceZ)
    : null;
  const canaryWilsonCI: WilsonInterval | null = isTrueProportion
    ? wilsonConfidenceInterval(cEvents, cTotal, confidenceZ)
    : null;
  const cohensH: number | null = isTrueProportion
    ? 2 * Math.asin(Math.sqrt(clamp01(p2))) -
      2 * Math.asin(Math.sqrt(clamp01(p1)))
    : null;

  const pooledRate: number = (bEvents + cEvents) / (bTotal + cTotal);
  const invSum: number = 1 / bTotal + 1 / cTotal;
  const variance: number = isTrueProportion
    ? Math.max(0, pooledRate * (1 - pooledRate)) * invSum
    : Math.max(0, pooledRate) * invSum;

  const isAllZeroOrAllOne: boolean =
    (bEvents === 0 && cEvents === 0) ||
    (isTrueProportion && bEvents === bTotal && cEvents === cTotal);

  if (isAllZeroOrAllOne || variance <= 0) {
    return {
      valid: true,
      method: "degenerate",
      baselineEvents: bEvents,
      baselineTotal: bTotal,
      canaryEvents: cEvents,
      canaryTotal: cTotal,
      baselineRate: p1,
      canaryRate: p2,
      baselineWilsonCI,
      canaryWilsonCI,
      absoluteLift,
      relativeLift,
      pooledRate,
      standardError: 0,
      zScore: 0,
      pValue: 1,
      cohensH: cohensH !== null ? 0 : null,
    };
  }

  const standardError: number = Math.sqrt(variance);
  const zScore: number = absoluteLift / standardError;
  const cc: number = useContinuityCorrection ? 0.5 * invSum : 0;

  let pValue: number;

  if (alternative === StatisticalAlternative.Greater) {
    pValue = normalSurvival((absoluteLift - cc) / standardError);
  } else if (alternative === StatisticalAlternative.Less) {
    pValue = normalCdf((absoluteLift + cc) / standardError);
  } else {
    const zMag: number =
      Math.max(0, Math.abs(absoluteLift) - cc) / standardError;
    pValue = clamp01(2 * normalSurvival(zMag));
  }

  return {
    valid: true,
    method: isTrueProportion ? "two_proportion_z" : "poisson_rate_z",
    baselineEvents: bEvents,
    baselineTotal: bTotal,
    canaryEvents: cEvents,
    canaryTotal: cTotal,
    baselineRate: p1,
    canaryRate: p2,
    baselineWilsonCI,
    canaryWilsonCI,
    absoluteLift,
    relativeLift,
    pooledRate,
    standardError,
    zScore,
    pValue,
    cohensH,
  };
}
