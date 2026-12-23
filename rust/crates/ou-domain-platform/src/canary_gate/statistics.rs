//! Pure statistical primitives for canary analysis (`CanaryStatistics.ts`, `A5-T8-06`):
//! Welford descriptive statistics, linear-interpolated quantiles, IQR/MAD outlier filters,
//! Lanczos log-gamma, regularized incomplete gamma/beta, Mann-Whitney U (exact DP + asymptotic),
//! Welch's unequal-variance t-test, Wilson score confidence intervals, and two-proportion /
//! Poisson-rate Z-test.

use serde::{Deserialize, Serialize};
use std::f64::consts::{PI, SQRT_2};

const LANCZOS_G: f64 = 7.0;
const LANCZOS_COEFFICIENTS: [f64; 9] = [
    0.999_999_999_999_809_9,
    676.520_368_121_885_1,
    -1_259.139_216_722_402_8,
    771.323_428_777_653_1,
    -176.615_029_162_140_6,
    12.507_343_278_686_905,
    -0.138_571_095_265_720_12,
    9.984_369_578_019_572e-6,
    1.505_632_735_149_311_6e-7,
];

const FPMIN: f64 = 1e-300;
const SERIES_EPS: f64 = 1e-15;
const BETA_EPS: f64 = 1e-14;
const MAX_ITERATIONS: usize = 300;
const MAD_TO_STD_FACTOR: f64 = 1.4826;
const MODIFIED_Z_FACTOR: f64 = 0.6745;
const DEFAULT_CONFIDENCE_Z_95: f64 = 1.959_963_984_540_054;
const DEFAULT_EXACT_MW_THRESHOLD: usize = 400;
const MAX_EXACT_MW_TOTAL_N: usize = 40;

/// Alternative hypothesis direction for two-sample statistical tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StatisticalAlternative {
    /// Two-sided test (`H1: canary != baseline`).
    TwoSided,
    /// Upper-tail test (`H1: canary > baseline`).
    Greater,
    /// Lower-tail test (`H1: canary < baseline`).
    Less,
}

/// Summary statistics for a cohort of numeric samples.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SampleSummaryStats {
    pub count: usize,
    pub dropped_count: usize,
    pub mean: f64,
    pub variance: f64,
    pub std_dev: f64,
    pub min: f64,
    pub max: f64,
    pub p25: f64,
    pub p50: f64,
    pub p75: f64,
    pub p95: f64,
    pub p99: f64,
    pub iqr: f64,
    pub mad: f64,
    pub robust_std_dev: f64,
}

/// Result of a two-sample Mann-Whitney U test.
#[derive(Debug, Clone, PartialEq)]
pub struct MannWhitneyUResult {
    pub valid: bool,
    pub method: &'static str,
    pub baseline_count: usize,
    pub canary_count: usize,
    pub u_canary: f64,
    pub u_baseline: f64,
    pub u_statistic: f64,
    pub z_score: f64,
    pub p_value: f64,
    pub rank_biserial_correlation: f64,
    pub common_language_effect_size: f64,
    pub tie_correction_term: f64,
}

/// Result of Welch's unequal-variance two-sample t-test.
#[derive(Debug, Clone, PartialEq)]
pub struct WelchTTestResult {
    pub valid: bool,
    pub baseline_count: usize,
    pub canary_count: usize,
    pub baseline_mean: f64,
    pub canary_mean: f64,
    pub baseline_variance: f64,
    pub canary_variance: f64,
    pub mean_difference: f64,
    pub relative_shift: Option<f64>,
    pub standard_error: f64,
    pub t_statistic: f64,
    pub degrees_of_freedom: f64,
    pub p_value: f64,
    pub cohens_d: f64,
}

/// Input counts for a rate cohort (`events / total`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RateCohortInput {
    pub events: f64,
    pub total: f64,
}

/// Wilson score confidence interval bounds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WilsonInterval {
    pub lower: f64,
    pub upper: f64,
}

/// Result of a two-proportion or Poisson-rate Z-test.
#[derive(Debug, Clone, PartialEq)]
pub struct TwoProportionZTestResult {
    pub valid: bool,
    pub method: &'static str,
    pub baseline_events: f64,
    pub baseline_total: f64,
    pub canary_events: f64,
    pub canary_total: f64,
    pub baseline_rate: f64,
    pub canary_rate: f64,
    pub baseline_wilson_ci: Option<WilsonInterval>,
    pub canary_wilson_ci: Option<WilsonInterval>,
    pub absolute_lift: f64,
    pub relative_lift: Option<f64>,
    pub pooled_rate: f64,
    pub standard_error: f64,
    pub z_score: f64,
    pub p_value: f64,
    pub cohens_h: Option<f64>,
}

pub(crate) fn clamp01(value: f64) -> f64 {
    if value.is_nan() {
        f64::NAN
    } else {
        value.clamp(0.0, 1.0)
    }
}

/// Filters out `NaN`, `Infinity`, and `-Infinity`.
pub(crate) fn sanitize_samples(samples: &[f64]) -> Vec<f64> {
    samples.iter().copied().filter(|v| v.is_finite()).collect()
}

/// Computes a quantile from an already-sorted ascending slice using R-7 linear interpolation.
pub(crate) fn compute_quantile_from_sorted(sorted: &[f64], p: f64) -> f64 {
    let n = sorted.len();
    if n == 0 || p.is_nan() {
        return f64::NAN;
    }
    if n == 1 {
        return sorted[0];
    }
    let clamped_p = clamp01(p);
    let index = clamped_p * (n - 1) as f64;
    let lower = index.floor() as usize;
    let upper = index.ceil() as usize;
    if lower == upper {
        return sorted[lower];
    }
    let fraction = index - lower as f64;
    let low_value = sorted[lower];
    let high_value = sorted[upper];
    low_value + fraction * (high_value - low_value)
}

/// Computes Welford mean/variance, quantiles, IQR, and MAD.
pub(crate) fn compute_summary_stats(samples: &[f64]) -> SampleSummaryStats {
    let mut clean = sanitize_samples(samples);
    let count = clean.len();
    let dropped_count = samples.len().saturating_sub(count);
    if count == 0 {
        return SampleSummaryStats {
            count: 0,
            dropped_count,
            mean: f64::NAN,
            variance: f64::NAN,
            std_dev: f64::NAN,
            min: f64::NAN,
            max: f64::NAN,
            p25: f64::NAN,
            p50: f64::NAN,
            p75: f64::NAN,
            p95: f64::NAN,
            p99: f64::NAN,
            iqr: f64::NAN,
            mad: f64::NAN,
            robust_std_dev: f64::NAN,
        };
    }

    let mut mean = 0.0_f64;
    let mut m2 = 0.0_f64;
    for (i, &value) in clean.iter().enumerate() {
        let delta = value - mean;
        mean += delta / (i + 1) as f64;
        let delta2 = value - mean;
        m2 += delta * delta2;
    }
    let variance = if count >= 2 {
        (m2 / (count - 1) as f64).max(0.0)
    } else {
        0.0
    };
    let std_dev = variance.sqrt();

    clean.sort_by(f64::total_cmp);
    let min = clean[0];
    let max = clean[count - 1];
    let p25 = compute_quantile_from_sorted(&clean, 0.25);
    let p50 = compute_quantile_from_sorted(&clean, 0.5);
    let p75 = compute_quantile_from_sorted(&clean, 0.75);
    let p95 = compute_quantile_from_sorted(&clean, 0.95);
    let p99 = compute_quantile_from_sorted(&clean, 0.99);
    let iqr = p75 - p25;

    let mut abs_deviations: Vec<f64> = clean.iter().map(|v| (v - p50).abs()).collect();
    abs_deviations.sort_by(f64::total_cmp);
    let mad = compute_quantile_from_sorted(&abs_deviations, 0.5);

    SampleSummaryStats {
        count,
        dropped_count,
        mean,
        variance,
        std_dev,
        min,
        max,
        p25,
        p50,
        p75,
        p95,
        p99,
        iqr,
        mad,
        robust_std_dev: MAD_TO_STD_FACTOR * mad,
    }
}

/// Removes extreme outliers outside Tukey's `[Q1 - k*IQR, Q3 + k*IQR]` fence.
pub(crate) fn filter_outliers_iqr(samples: &[f64], multiplier: f64) -> Vec<f64> {
    let clean = sanitize_samples(samples);
    if clean.len() < 4 || !multiplier.is_finite() || multiplier <= 0.0 {
        return clean;
    }
    let mut sorted = clean.clone();
    sorted.sort_by(f64::total_cmp);
    let q1 = compute_quantile_from_sorted(&sorted, 0.25);
    let q3 = compute_quantile_from_sorted(&sorted, 0.75);
    let iqr = q3 - q1;
    if iqr <= 0.0 {
        return clean;
    }
    let lower = q1 - multiplier * iqr;
    let upper = q3 + multiplier * iqr;
    clean
        .into_iter()
        .filter(|&v| v >= lower && v <= upper)
        .collect()
}

/// Removes extreme outliers whose modified Z-score exceeds `threshold`.
pub(crate) fn filter_outliers_mad(samples: &[f64], threshold: f64) -> Vec<f64> {
    let clean = sanitize_samples(samples);
    if clean.len() < 3 || !threshold.is_finite() || threshold <= 0.0 {
        return clean;
    }
    let stats = compute_summary_stats(&clean);
    if stats.mad <= 0.0 {
        return clean;
    }
    clean
        .into_iter()
        .filter(|&v| (MODIFIED_Z_FACTOR * (v - stats.p50).abs()) / stats.mad <= threshold)
        .collect()
}

/// Natural logarithm of the Gamma function via Lanczos approximation (`g = 7`).
pub(crate) fn log_gamma(z: f64) -> f64 {
    if !z.is_finite() {
        return if z == f64::INFINITY {
            f64::INFINITY
        } else {
            f64::NAN
        };
    }
    if z <= 0.0 {
        if z.fract() == 0.0 {
            return f64::INFINITY;
        }
        return (PI / (PI * z).sin().abs()).ln() - log_gamma(1.0 - z);
    }
    if z < 0.5 {
        return (PI / (PI * z).sin()).ln() - log_gamma(1.0 - z);
    }
    let zm1 = z - 1.0;
    let mut x = LANCZOS_COEFFICIENTS[0];
    for (i, &coeff) in LANCZOS_COEFFICIENTS.iter().enumerate().skip(1) {
        x += coeff / (zm1 + i as f64);
    }
    let t = zm1 + LANCZOS_G + 0.5;
    0.5 * (2.0 * PI).ln() + (zm1 + 0.5) * t.ln() - t + x.ln()
}

fn gamma_p_series(a: f64, x: f64) -> f64 {
    let mut ap = a;
    let mut sum = 1.0 / a;
    let mut delta = sum;
    for _ in 1..=MAX_ITERATIONS {
        ap += 1.0;
        delta *= x / ap;
        sum += delta;
        if delta.abs() < sum.abs() * SERIES_EPS {
            break;
        }
    }
    clamp01(sum * (-x + a * x.ln() - log_gamma(a)).exp())
}

fn gamma_q_continued_fraction(a: f64, x: f64) -> f64 {
    let mut b = x + 1.0 - a;
    let mut c = 1.0 / FPMIN;
    let mut d = 1.0 / b;
    let mut h = d;
    for i in 1..=MAX_ITERATIONS {
        let i_f = i as f64;
        let an = -i_f * (i_f - a);
        b += 2.0;
        d = an * d + b;
        if d.abs() < FPMIN {
            d = FPMIN;
        }
        c = b + an / c;
        if c.abs() < FPMIN {
            c = FPMIN;
        }
        d = 1.0 / d;
        let delta = d * c;
        h *= delta;
        if (delta - 1.0).abs() < SERIES_EPS {
            break;
        }
    }
    clamp01((-x + a * x.ln() - log_gamma(a)).exp() * h)
}

pub(crate) fn regularized_gamma_q(a: f64, x: f64) -> f64 {
    if !a.is_finite() || a <= 0.0 || x.is_nan() {
        return f64::NAN;
    }
    if x <= 0.0 {
        return 1.0;
    }
    if !x.is_finite() {
        return 0.0;
    }
    if x < a + 1.0 {
        clamp01(1.0 - gamma_p_series(a, x))
    } else {
        gamma_q_continued_fraction(a, x)
    }
}

pub(crate) fn erfc(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    if x == 0.0 {
        return 1.0;
    }
    if x < 0.0 {
        return 2.0 - erfc(-x);
    }
    if x > 27.0 {
        return 0.0;
    }
    regularized_gamma_q(0.5, x * x)
}

pub(crate) fn normal_cdf(z: f64) -> f64 {
    if z.is_nan() {
        return f64::NAN;
    }
    if z == f64::INFINITY {
        return 1.0;
    }
    if z == f64::NEG_INFINITY {
        return 0.0;
    }
    if z >= 0.0 {
        clamp01(1.0 - 0.5 * erfc(z / SQRT_2))
    } else {
        clamp01(0.5 * erfc(-z / SQRT_2))
    }
}

pub(crate) fn normal_survival(z: f64) -> f64 {
    if z.is_nan() {
        return f64::NAN;
    }
    if z == f64::INFINITY {
        return 0.0;
    }
    if z == f64::NEG_INFINITY {
        return 1.0;
    }
    if z >= 0.0 {
        clamp01(0.5 * erfc(z / SQRT_2))
    } else {
        clamp01(1.0 - 0.5 * erfc(-z / SQRT_2))
    }
}

fn incomplete_beta_continued_fraction(a: f64, b: f64, x: f64) -> f64 {
    let qab = a + b;
    let qap = a + 1.0;
    let qam = a - 1.0;
    let mut c = 1.0;
    let mut d = 1.0 - (qab * x) / qap;
    if d.abs() < FPMIN {
        d = FPMIN;
    }
    d = 1.0 / d;
    let mut h = d;
    for m in 1..=MAX_ITERATIONS {
        let mf = m as f64;
        let m2 = 2.0 * mf;
        let aa_even = (mf * (b - mf) * x) / ((qam + m2) * (a + m2));
        d = 1.0 + aa_even * d;
        if d.abs() < FPMIN {
            d = FPMIN;
        }
        c = 1.0 + aa_even / c;
        if c.abs() < FPMIN {
            c = FPMIN;
        }
        d = 1.0 / d;
        h *= d * c;

        let aa_odd = (-(a + mf) * (qab + mf) * x) / ((a + m2) * (qap + m2));
        d = 1.0 + aa_odd * d;
        if d.abs() < FPMIN {
            d = FPMIN;
        }
        c = 1.0 + aa_odd / c;
        if c.abs() < FPMIN {
            c = FPMIN;
        }
        d = 1.0 / d;
        let delta = d * c;
        h *= delta;
        if (delta - 1.0).abs() < BETA_EPS {
            break;
        }
    }
    h
}

pub(crate) fn regularized_incomplete_beta(x: f64, a: f64, b: f64) -> f64 {
    if x.is_nan() || !a.is_finite() || !b.is_finite() || a <= 0.0 || b <= 0.0 {
        return f64::NAN;
    }
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let log_bt = log_gamma(a + b) - log_gamma(a) - log_gamma(b) + a * x.ln() + b * (1.0 - x).ln();
    let bt = log_bt.exp();
    if x < (a + 1.0) / (a + b + 2.0) {
        clamp01((bt * incomplete_beta_continued_fraction(a, b, x)) / a)
    } else {
        clamp01(1.0 - (bt * incomplete_beta_continued_fraction(b, a, 1.0 - x)) / b)
    }
}

pub(crate) fn student_t_two_sided_p_value(t: f64, df: f64) -> f64 {
    if t.is_nan() || df.is_nan() || df <= 0.0 {
        return f64::NAN;
    }
    if t == 0.0 {
        return 1.0;
    }
    if !t.is_finite() {
        return 0.0;
    }
    if !df.is_finite() || df > 1e7 {
        return clamp01(erfc(t.abs() / SQRT_2));
    }
    let t_sq = t * t;
    if !t_sq.is_finite() {
        return 0.0;
    }
    let x = df / (df + t_sq);
    clamp01(regularized_incomplete_beta(x, df / 2.0, 0.5))
}

fn exact_mann_whitney_counts(n1: usize, n2: usize) -> Vec<f64> {
    let mut prev: Vec<Vec<f64>> = vec![vec![1.0]; n2 + 1];
    for i in 1..=n1 {
        let mut next: Vec<Vec<f64>> = Vec::with_capacity(n2 + 1);
        next.push(vec![1.0]);
        for j in 1..=n2 {
            let max_u = i * j;
            let mut row = vec![0.0; max_u + 1];
            let prev_row = &prev[j];
            let left_row = &next[j - 1];
            for (u, cell) in row.iter_mut().enumerate() {
                let from_up = prev_row.get(u).copied().unwrap_or(0.0);
                let from_left = if u >= i {
                    left_row.get(u - i).copied().unwrap_or(0.0)
                } else {
                    0.0
                };
                *cell = from_up + from_left;
            }
            next.push(row);
        }
        prev = next;
    }
    prev.pop().unwrap_or_default()
}

/// Two-sample Mann-Whitney U (Wilcoxon rank-sum) test comparing `canary` vs `baseline`.
pub(crate) fn mann_whitney_u_test(
    baseline: &[f64],
    canary: &[f64],
    alternative: StatisticalAlternative,
) -> MannWhitneyUResult {
    let clean_baseline = sanitize_samples(baseline);
    let clean_canary = sanitize_samples(canary);
    let n1 = clean_baseline.len();
    let n2 = clean_canary.len();
    if n1 == 0 || n2 == 0 {
        return MannWhitneyUResult {
            valid: false,
            method: "insufficient",
            baseline_count: n1,
            canary_count: n2,
            u_canary: 0.0,
            u_baseline: 0.0,
            u_statistic: 0.0,
            z_score: 0.0,
            p_value: 1.0,
            rank_biserial_correlation: 0.0,
            common_language_effect_size: 0.5,
            tie_correction_term: 0.0,
        };
    }

    let total_n = n1 + n2;
    let mut pooled: Vec<(f64, bool)> = Vec::with_capacity(total_n);
    for v in clean_baseline {
        pooled.push((v, false));
    }
    for v in clean_canary {
        pooled.push((v, true));
    }
    pooled.sort_by(|a, b| a.0.total_cmp(&b.0));

    let mut rank_sum_canary = 0.0_f64;
    let mut tie_correction_term = 0.0_f64;
    let mut index = 0usize;
    while index < total_n {
        let mut end = index + 1;
        let cur = pooled[index].0;
        while end < total_n && pooled[end].0 == cur {
            end += 1;
        }
        let group_size = (end - index) as f64;
        let mid_rank = (index + 1 + end) as f64 / 2.0;
        if end - index > 1 {
            tie_correction_term += group_size * group_size * group_size - group_size;
        }
        for &(_, is_canary) in &pooled[index..end] {
            if is_canary {
                rank_sum_canary += mid_rank;
            }
        }
        index = end;
    }

    let n1_f = n1 as f64;
    let n2_f = n2 as f64;
    let n1n2 = n1_f * n2_f;
    let u_canary = (rank_sum_canary - (n2_f * (n2_f + 1.0)) / 2.0).clamp(0.0, n1n2);
    let u_baseline = n1n2 - u_canary;
    let u_statistic = u_canary.min(u_baseline);
    let rank_biserial_correlation = (2.0 * u_canary) / n1n2 - 1.0;
    let common_language_effect_size = u_canary / n1n2;

    let total_f = total_n as f64;
    let mean_u = n1n2 / 2.0;
    let tie_adjustment = if total_n > 1 {
        tie_correction_term / (total_f * (total_f - 1.0))
    } else {
        0.0
    };
    let variance_u = (n1n2 / 12.0) * (total_f + 1.0 - tie_adjustment);
    let all_tied = total_n > 1 && tie_correction_term >= total_f * total_f * total_f - total_f;

    if all_tied || variance_u <= 0.0 {
        return MannWhitneyUResult {
            valid: true,
            method: "degenerate",
            baseline_count: n1,
            canary_count: n2,
            u_canary,
            u_baseline,
            u_statistic,
            z_score: 0.0,
            p_value: 1.0,
            rank_biserial_correlation: 0.0,
            common_language_effect_size: 0.5,
            tie_correction_term,
        };
    }

    let sigma_u = variance_u.sqrt();
    let z_score = (u_canary - mean_u) / sigma_u;

    if tie_correction_term == 0.0
        && total_n <= MAX_EXACT_MW_TOTAL_N
        && n1.saturating_mul(n2) <= DEFAULT_EXACT_MW_THRESHOLD
    {
        let counts = exact_mann_whitney_counts(n1, n2);
        let total_arrangements: f64 = counts.iter().sum();
        let u_int = u_canary.round() as usize;
        let tail_upper: f64 = counts.iter().skip(u_int).sum();
        let tail_lower: f64 = counts.iter().take(u_int + 1).sum();
        let p_greater = clamp01(tail_upper / total_arrangements);
        let p_less = clamp01(tail_lower / total_arrangements);
        let p_value = match alternative {
            StatisticalAlternative::Greater => p_greater,
            StatisticalAlternative::Less => p_less,
            StatisticalAlternative::TwoSided => clamp01(2.0 * p_greater.min(p_less)),
        };
        return MannWhitneyUResult {
            valid: true,
            method: "exact",
            baseline_count: n1,
            canary_count: n2,
            u_canary,
            u_baseline,
            u_statistic,
            z_score,
            p_value,
            rank_biserial_correlation,
            common_language_effect_size,
            tie_correction_term,
        };
    }

    let cc = 0.5;
    let p_value = match alternative {
        StatisticalAlternative::Greater => normal_survival((u_canary - mean_u - cc) / sigma_u),
        StatisticalAlternative::Less => normal_cdf((u_canary - mean_u + cc) / sigma_u),
        StatisticalAlternative::TwoSided => {
            let z_mag = ((u_canary - mean_u).abs() - cc).max(0.0) / sigma_u;
            clamp01(2.0 * normal_survival(z_mag))
        }
    };

    MannWhitneyUResult {
        valid: true,
        method: "asymptotic",
        baseline_count: n1,
        canary_count: n2,
        u_canary,
        u_baseline,
        u_statistic,
        z_score,
        p_value,
        rank_biserial_correlation,
        common_language_effect_size,
        tie_correction_term,
    }
}

/// Welch's unequal-variance two-sample t-test.
pub(crate) fn welch_t_test(
    baseline: &[f64],
    canary: &[f64],
    alternative: StatisticalAlternative,
) -> WelchTTestResult {
    let baseline_stats = compute_summary_stats(baseline);
    let canary_stats = compute_summary_stats(canary);
    let n1 = baseline_stats.count;
    let n2 = canary_stats.count;
    if n1 < 2 || n2 < 2 {
        return WelchTTestResult {
            valid: false,
            baseline_count: n1,
            canary_count: n2,
            baseline_mean: baseline_stats.mean,
            canary_mean: canary_stats.mean,
            baseline_variance: baseline_stats.variance,
            canary_variance: canary_stats.variance,
            mean_difference: if n1 > 0 && n2 > 0 {
                canary_stats.mean - baseline_stats.mean
            } else {
                f64::NAN
            },
            relative_shift: None,
            standard_error: f64::NAN,
            t_statistic: 0.0,
            degrees_of_freedom: 0.0,
            p_value: 1.0,
            cohens_d: 0.0,
        };
    }

    let mean1 = baseline_stats.mean;
    let mean2 = canary_stats.mean;
    let var1 = baseline_stats.variance;
    let var2 = canary_stats.variance;
    let mean_difference = mean2 - mean1;
    let relative_shift = if mean1 != 0.0 {
        Some(mean_difference / mean1.abs())
    } else if mean_difference == 0.0 {
        Some(0.0)
    } else {
        None
    };

    let n1_f = n1 as f64;
    let n2_f = n2 as f64;
    let pooled_variance = ((n1_f - 1.0) * var1 + (n2_f - 1.0) * var2) / (n1_f + n2_f - 2.0);
    let pooled_std_dev = pooled_variance.max(0.0).sqrt();
    let v1 = var1 / n1_f;
    let v2 = var2 / n2_f;
    let se_sq = v1 + v2;

    if se_sq <= 0.0 {
        if mean_difference == 0.0 {
            return WelchTTestResult {
                valid: true,
                baseline_count: n1,
                canary_count: n2,
                baseline_mean: mean1,
                canary_mean: mean2,
                baseline_variance: var1,
                canary_variance: var2,
                mean_difference: 0.0,
                relative_shift: Some(0.0),
                standard_error: 0.0,
                t_statistic: 0.0,
                degrees_of_freedom: n1_f + n2_f - 2.0,
                p_value: 1.0,
                cohens_d: 0.0,
            };
        }
        let sign = if mean_difference > 0.0 { 1.0 } else { -1.0 };
        let p_value = match alternative {
            StatisticalAlternative::TwoSided => 0.0,
            StatisticalAlternative::Greater => {
                if sign > 0.0 {
                    0.0
                } else {
                    1.0
                }
            }
            StatisticalAlternative::Less => {
                if sign < 0.0 {
                    0.0
                } else {
                    1.0
                }
            }
        };
        return WelchTTestResult {
            valid: true,
            baseline_count: n1,
            canary_count: n2,
            baseline_mean: mean1,
            canary_mean: mean2,
            baseline_variance: var1,
            canary_variance: var2,
            mean_difference,
            relative_shift,
            standard_error: 0.0,
            t_statistic: sign * f64::INFINITY,
            degrees_of_freedom: n1_f + n2_f - 2.0,
            p_value,
            cohens_d: sign * f64::INFINITY,
        };
    }

    let standard_error = se_sq.sqrt();
    let t_statistic = mean_difference / standard_error;
    let df_denom = (v1 * v1) / (n1_f - 1.0) + (v2 * v2) / (n2_f - 1.0);
    let degrees_of_freedom = if df_denom > 0.0 {
        (se_sq * se_sq) / df_denom
    } else {
        n1_f + n2_f - 2.0
    };
    let cohens_d = if pooled_std_dev > 0.0 {
        mean_difference / pooled_std_dev
    } else if mean_difference == 0.0 {
        0.0
    } else {
        mean_difference.signum() * f64::INFINITY
    };

    let two_sided_p = student_t_two_sided_p_value(t_statistic, degrees_of_freedom);
    let p_value = match alternative {
        StatisticalAlternative::TwoSided => two_sided_p,
        StatisticalAlternative::Greater => {
            if t_statistic >= 0.0 {
                clamp01(0.5 * two_sided_p)
            } else {
                clamp01(1.0 - 0.5 * two_sided_p)
            }
        }
        StatisticalAlternative::Less => {
            if t_statistic <= 0.0 {
                clamp01(0.5 * two_sided_p)
            } else {
                clamp01(1.0 - 0.5 * two_sided_p)
            }
        }
    };

    WelchTTestResult {
        valid: true,
        baseline_count: n1,
        canary_count: n2,
        baseline_mean: mean1,
        canary_mean: mean2,
        baseline_variance: var1,
        canary_variance: var2,
        mean_difference,
        relative_shift,
        standard_error,
        t_statistic,
        degrees_of_freedom,
        p_value,
        cohens_d,
    }
}

/// Wilson score confidence interval for a binomial proportion `events / total`.
pub(crate) fn wilson_confidence_interval(events: f64, total: f64, z: f64) -> WilsonInterval {
    if !events.is_finite()
        || !total.is_finite()
        || total <= 0.0
        || events < 0.0
        || events > total
        || !z.is_finite()
        || z < 0.0
    {
        return WilsonInterval {
            lower: f64::NAN,
            upper: f64::NAN,
        };
    }
    let p = events / total;
    let z2 = z * z;
    let denom = 1.0 + z2 / total;
    let center = (p + z2 / (2.0 * total)) / denom;
    let margin = (z * ((p * (1.0 - p) + z2 / (4.0 * total)) / total).sqrt()) / denom;
    WilsonInterval {
        lower: if events == 0.0 {
            0.0
        } else {
            clamp01(center - margin)
        },
        upper: if events == total {
            1.0
        } else {
            clamp01(center + margin)
        },
    }
}

/// Two-proportion Z-test (with Wilson CIs, Yates continuity correction, Cohen's h, and
/// Poisson-rate fallback when `events > total`).
pub(crate) fn two_proportion_z_test(
    baseline: RateCohortInput,
    canary: RateCohortInput,
    alternative: StatisticalAlternative,
) -> TwoProportionZTestResult {
    let (b_events, b_total) = (baseline.events, baseline.total);
    let (c_events, c_total) = (canary.events, canary.total);
    if !b_events.is_finite()
        || !b_total.is_finite()
        || !c_events.is_finite()
        || !c_total.is_finite()
        || b_total <= 0.0
        || c_total <= 0.0
        || b_events < 0.0
        || c_events < 0.0
    {
        return TwoProportionZTestResult {
            valid: false,
            method: "insufficient",
            baseline_events: if b_events.is_finite() { b_events } else { 0.0 },
            baseline_total: if b_total.is_finite() { b_total } else { 0.0 },
            canary_events: if c_events.is_finite() { c_events } else { 0.0 },
            canary_total: if c_total.is_finite() { c_total } else { 0.0 },
            baseline_rate: f64::NAN,
            canary_rate: f64::NAN,
            baseline_wilson_ci: None,
            canary_wilson_ci: None,
            absolute_lift: f64::NAN,
            relative_lift: None,
            pooled_rate: f64::NAN,
            standard_error: f64::NAN,
            z_score: 0.0,
            p_value: 1.0,
            cohens_h: None,
        };
    }

    let p1 = b_events / b_total;
    let p2 = c_events / c_total;
    let absolute_lift = p2 - p1;
    let relative_lift = if p1 > 0.0 {
        Some(absolute_lift / p1)
    } else if p2 == 0.0 {
        Some(0.0)
    } else {
        None
    };

    let is_true_proportion = b_events <= b_total && c_events <= c_total;
    let baseline_wilson_ci = is_true_proportion
        .then(|| wilson_confidence_interval(b_events, b_total, DEFAULT_CONFIDENCE_Z_95));
    let canary_wilson_ci = is_true_proportion
        .then(|| wilson_confidence_interval(c_events, c_total, DEFAULT_CONFIDENCE_Z_95));
    let cohens_h = is_true_proportion
        .then(|| 2.0 * clamp01(p2).sqrt().asin() - 2.0 * clamp01(p1).sqrt().asin());

    let pooled_rate = (b_events + c_events) / (b_total + c_total);
    let inv_sum = 1.0 / b_total + 1.0 / c_total;
    let variance = if is_true_proportion {
        (pooled_rate * (1.0 - pooled_rate)).max(0.0) * inv_sum
    } else {
        pooled_rate.max(0.0) * inv_sum
    };

    let is_all_zero_or_all_one = (b_events == 0.0 && c_events == 0.0)
        || (is_true_proportion && b_events == b_total && c_events == c_total);
    if is_all_zero_or_all_one || variance <= 0.0 {
        return TwoProportionZTestResult {
            valid: true,
            method: "degenerate",
            baseline_events: b_events,
            baseline_total: b_total,
            canary_events: c_events,
            canary_total: c_total,
            baseline_rate: p1,
            canary_rate: p2,
            baseline_wilson_ci,
            canary_wilson_ci,
            absolute_lift,
            relative_lift,
            pooled_rate,
            standard_error: 0.0,
            z_score: 0.0,
            p_value: 1.0,
            cohens_h: cohens_h.map(|_| 0.0),
        };
    }

    let standard_error = variance.sqrt();
    let z_score = absolute_lift / standard_error;
    let cc = 0.5 * inv_sum;
    let p_value = match alternative {
        StatisticalAlternative::Greater => normal_survival((absolute_lift - cc) / standard_error),
        StatisticalAlternative::Less => normal_cdf((absolute_lift + cc) / standard_error),
        StatisticalAlternative::TwoSided => {
            let z_mag = (absolute_lift.abs() - cc).max(0.0) / standard_error;
            clamp01(2.0 * normal_survival(z_mag))
        }
    };

    TwoProportionZTestResult {
        valid: true,
        method: if is_true_proportion {
            "two_proportion_z"
        } else {
            "poisson_rate_z"
        },
        baseline_events: b_events,
        baseline_total: b_total,
        canary_events: c_events,
        canary_total: c_total,
        baseline_rate: p1,
        canary_rate: p2,
        baseline_wilson_ci,
        canary_wilson_ci,
        absolute_lift,
        relative_lift,
        pooled_rate,
        standard_error,
        z_score,
        p_value,
        cohens_h,
    }
}
