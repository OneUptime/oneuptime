//! The statistics a canary is judged by, as Node computes them (`CanaryStatistics.ts`): the mean,
//! variance and median of a series, the Mann-Whitney U test and Welch's t-test between two series,
//! and the two-proportion test between two rates. Every test asks whether the two differ at all
//! (two-sided).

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
const MAX_ITERATIONS: u32 = 300;
/// The most pairs, and observations, whose ranks are counted one by one rather than approximated
/// (`DEFAULT_EXACT_MW_THRESHOLD`, `MAX_EXACT_MW_TOTAL_N`).
const MOST_PAIRS_COUNTED: usize = 400;
const MOST_OBSERVATIONS_COUNTED: usize = 40;

/// `Math.max`, which is NaN when either is, where `f64::max` keeps the other.
fn js_max(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.max(b)
    }
}

/// `Math.min`, which is NaN when either is, where `f64::min` keeps the other.
pub(super) fn js_min(a: f64, b: f64) -> f64 {
    if a.is_nan() || b.is_nan() {
        f64::NAN
    } else {
        a.min(b)
    }
}

/// `Math.sign`, which is 0 for 0, where `f64::signum` is 1.
pub(super) fn js_sign(value: f64) -> f64 {
    if value == 0.0 {
        0.0
    } else {
        value.signum()
    }
}

/// `value` held to 0 to 1. NaN stays NaN.
fn clamp01(value: f64) -> f64 {
    value.clamp(0.0, 1.0)
}

/// How a series is spread (`computeSummaryStats`).
#[derive(Debug, Clone, Copy)]
pub(super) struct Summary {
    pub(super) count: usize,
    pub(super) mean: f64,
    pub(super) median: f64,
    variance: f64,
}

/// The middle of `sorted`, between its two middle values when their number is even
/// (`computeQuantileFromSorted` at 0.5).
fn median_of(sorted: &[f64]) -> f64 {
    let Some(last) = sorted.len().checked_sub(1) else {
        return f64::NAN;
    };
    let low = sorted.get(last / 2).copied().unwrap_or(f64::NAN);
    if last % 2 == 0 {
        return low;
    }
    let high = sorted.get(last / 2 + 1).copied().unwrap_or(f64::NAN);
    low + 0.5 * (high - low)
}

/// `samples`' mean and unbiased variance, by Welford's method, and their median.
pub(super) fn summarize(samples: &[f64]) -> Summary {
    let mut mean = 0.0;
    let mut squares = 0.0;
    let mut seen = 0.0;
    for value in samples {
        seen += 1.0;
        let from_old_mean = value - mean;
        mean += from_old_mean / seen;
        squares += from_old_mean * (value - mean);
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(f64::total_cmp);
    Summary {
        count: samples.len(),
        mean: if samples.is_empty() { f64::NAN } else { mean },
        median: median_of(&sorted),
        variance: match samples.len() {
            0 => f64::NAN,
            1 => 0.0,
            _ => js_max(0.0, squares / (seen - 1.0)),
        },
    }
}

/// The natural logarithm of the gamma function, by Lanczos' approximation (`logGamma`), of a
/// number above 0.
fn log_gamma(z: f64) -> f64 {
    if z < 0.5 {
        return (PI / (PI * z).sin()).ln() - log_gamma(1.0 - z);
    }
    let below = z - 1.0;
    let mut series = LANCZOS_COEFFICIENTS[0];
    for (i, coefficient) in LANCZOS_COEFFICIENTS.iter().enumerate().skip(1) {
        series += coefficient / (below + i as f64);
    }
    let t = below + LANCZOS_G + 0.5;
    0.5 * (2.0 * PI).ln() + (below + 0.5) * t.ln() - t + series.ln()
}

/// The regularized lower incomplete gamma function by its series, for `x < a + 1`
/// (`gammaPSeries`).
fn gamma_p_series(a: f64, x: f64) -> f64 {
    let mut at = a;
    let mut sum = 1.0 / a;
    let mut delta = sum;
    for _ in 0..MAX_ITERATIONS {
        at += 1.0;
        delta *= x / at;
        sum += delta;
        if delta.abs() < sum.abs() * SERIES_EPS {
            break;
        }
    }
    clamp01(sum * (-x + a * x.ln() - log_gamma(a)).exp())
}

/// `value`, or the smallest number the continued fractions divide by.
fn off_zero(value: f64) -> f64 {
    if value.abs() < FPMIN {
        FPMIN
    } else {
        value
    }
}

/// The regularized upper incomplete gamma function by its continued fraction, for `x >= a + 1`
/// (`gammaQContinuedFraction`).
fn gamma_q_fraction(a: f64, x: f64) -> f64 {
    let mut b = x + 1.0 - a;
    let mut c = 1.0 / FPMIN;
    let mut d = 1.0 / b;
    let mut h = d;
    for i in (1..=MAX_ITERATIONS).map(f64::from) {
        let an = -i * (i - a);
        b += 2.0;
        d = off_zero(an * d + b);
        c = off_zero(b + an / c);
        d = 1.0 / d;
        let delta = d * c;
        h *= delta;
        if (delta - 1.0).abs() < SERIES_EPS {
            break;
        }
    }
    clamp01((-x + a * x.ln() - log_gamma(a)).exp() * h)
}

/// The complementary error function of a number from 0 up (`erfc`), exact far into its tail.
fn erfc(x: f64) -> f64 {
    if x.is_nan() {
        return f64::NAN;
    }
    if x > 27.0 {
        return 0.0;
    }
    let squared = x * x;
    // A square that rounds to 0 is an `x` of nearly 0 (`regularizedGammaQ`).
    if squared <= 0.0 {
        1.0
    } else if squared < 1.5 {
        clamp01(1.0 - gamma_p_series(0.5, squared))
    } else {
        gamma_q_fraction(0.5, squared)
    }
}

/// How likely a standard normal value is at least `z` away from 0, on either side, for `z` from 0
/// up (`2 * normalSurvival(z)`).
fn normal_two_sided(z: f64) -> f64 {
    clamp01(2.0 * clamp01(0.5 * erfc(z / SQRT_2)))
}

/// The continued fraction of the incomplete beta function (`incompleteBetaContinuedFraction`).
fn beta_fraction(a: f64, b: f64, x: f64) -> f64 {
    let sum = a + b;
    let above = a + 1.0;
    let below = a - 1.0;
    let mut c = 1.0;
    let mut d = 1.0 / off_zero(1.0 - (sum * x) / above);
    let mut h = d;
    for m in (1..=MAX_ITERATIONS).map(f64::from) {
        let twice = 2.0 * m;
        let even = (m * (b - m) * x) / ((below + twice) * (a + twice));
        d = off_zero(1.0 + even * d);
        c = off_zero(1.0 + even / c);
        d = 1.0 / d;
        h *= d * c;

        let odd = (-(a + m) * (sum + m) * x) / ((a + twice) * (above + twice));
        d = off_zero(1.0 + odd * d);
        c = off_zero(1.0 + odd / c);
        d = 1.0 / d;
        let delta = d * c;
        h *= delta;
        if (delta - 1.0).abs() < BETA_EPS {
            break;
        }
    }
    h
}

/// The regularized incomplete beta function (`regularizedIncompleteBeta`), for `a` and `b` above
/// 0.
fn incomplete_beta(x: f64, a: f64, b: f64) -> f64 {
    if x <= 0.0 {
        return 0.0;
    }
    if x >= 1.0 {
        return 1.0;
    }
    let log = log_gamma(a + b) - log_gamma(a) - log_gamma(b) + a * x.ln() + b * (1.0 - x).ln();
    let front = log.exp();
    if x < (a + 1.0) / (a + b + 2.0) {
        clamp01((front * beta_fraction(a, b, x)) / a)
    } else {
        clamp01(1.0 - (front * beta_fraction(b, a, 1.0 - x)) / b)
    }
}

/// How likely Student's t is at least as far from 0 as `t`, on either side, with `freedom` degrees
/// of freedom (`studentTTwoSidedPValue`).
fn student_t_two_sided(t: f64, freedom: f64) -> f64 {
    if t.is_nan() || freedom.is_nan() || freedom <= 0.0 {
        return f64::NAN;
    }
    if t == 0.0 {
        return 1.0;
    }
    if !t.is_finite() {
        return 0.0;
    }
    // With this much freedom, Student's t is the normal distribution.
    if freedom > 1e7 {
        return clamp01(erfc(t.abs() / SQRT_2));
    }
    let squared = t * t;
    if !squared.is_finite() {
        return 0.0;
    }
    clamp01(incomplete_beta(
        freedom / (freedom + squared),
        freedom / 2.0,
        0.5,
    ))
}

/// What the Mann-Whitney U test says of a canary's series beside its baseline's.
#[derive(Debug, Clone, Copy)]
pub(super) struct RankTest {
    pub(super) p_value: f64,
    /// From -1, every canary value below every baseline value, to 1, every one above.
    pub(super) rank_biserial: f64,
}

/// In how many orders of `n1` and `n2` observations without ties each value of U comes up
/// (`exactMannWhitneyCounts`): a list from U = 0 to U = `n1 * n2`.
fn rank_counts(n1: usize, n2: usize) -> Vec<f64> {
    let mut above = vec![vec![1.0]; n2 + 1];
    for i in 1..=n1 {
        let mut row = vec![1.0];
        let mut rows = vec![row.clone()];
        for (j, up) in above.iter().enumerate().skip(1) {
            row = (0..=i * j)
                .map(|u| {
                    let from_up = up.get(u).copied().unwrap_or(0.0);
                    let from_left = u.checked_sub(i).and_then(|left| row.get(left));
                    from_up + from_left.copied().unwrap_or(0.0)
                })
                .collect();
            rows.push(row.clone());
        }
        above = rows;
    }
    above.pop().unwrap_or_default()
}

/// The two-sided Mann-Whitney U test (`mannWhitneyUTest`): whether the values of `canary` tend to
/// be higher or lower than those of `baseline`, neither of them empty.
pub(super) fn mann_whitney_u(baseline: &[f64], canary: &[f64]) -> RankTest {
    let mut pooled: Vec<(f64, bool)> = baseline.iter().map(|value| (*value, false)).collect();
    pooled.extend(canary.iter().map(|value| (*value, true)));
    pooled.sort_by(|a, b| a.0.total_cmp(&b.0));

    // Equal values share the middle of their ranks.
    let mut canary_ranks = 0.0;
    let mut ties = 0.0;
    let mut ranked = 0;
    for equal in pooled.chunk_by(|a, b| a.0 == b.0) {
        let first = ranked + 1;
        ranked += equal.len();
        let rank = (first + ranked) as f64 / 2.0;
        let size = equal.len() as f64;
        ties += size * size * size - size;
        for (_, is_canary) in equal {
            if *is_canary {
                canary_ranks += rank;
            }
        }
    }

    let (n1, n2) = (baseline.len() as f64, canary.len() as f64);
    let total = n1 + n2;
    let pairs = n1 * n2;
    let u = (canary_ranks - (n2 * (n2 + 1.0)) / 2.0).clamp(0.0, pairs);
    let tie_adjustment = ties / (total * (total - 1.0));
    let variance = (pairs / 12.0) * (total + 1.0 - tie_adjustment);
    let are_all_equal = ties >= total * total * total - total;
    if are_all_equal || variance <= 0.0 {
        return RankTest {
            p_value: 1.0,
            rank_biserial: 0.0,
        };
    }

    let is_counted = ties == 0.0
        && pooled.len() <= MOST_OBSERVATIONS_COUNTED
        && baseline.len() * canary.len() <= MOST_PAIRS_COUNTED;
    let p_value = if is_counted {
        let counts = rank_counts(baseline.len(), canary.len());
        let orders: f64 = counts.iter().sum();
        // Without ties U is whole.
        let at = u as usize;
        let upper: f64 = counts.iter().skip(at).sum();
        let lower: f64 = counts.iter().take(at + 1).sum();
        clamp01(2.0 * clamp01(upper / orders).min(clamp01(lower / orders)))
    } else {
        let from_mean = ((u - pairs / 2.0).abs() - 0.5).max(0.0);
        normal_two_sided(from_mean / variance.sqrt())
    };
    RankTest {
        p_value,
        rank_biserial: (2.0 * u) / pairs - 1.0,
    }
}

/// What Welch's t-test says of a canary's mean beside its baseline's.
#[derive(Debug, Clone, Copy)]
pub(super) struct MeanTest {
    pub(super) p_value: f64,
    /// The difference in standard deviations; infinite between two series that never vary.
    pub(super) cohens_d: f64,
    pub(super) difference: f64,
    /// The difference as a part of the baseline's mean; none from a baseline of 0.
    pub(super) relative_shift: Option<f64>,
}

/// `difference` as a part of `from`, none when it starts at 0.
pub(super) fn relative_to(from: f64, difference: f64) -> Option<f64> {
    if from != 0.0 {
        Some(difference / from.abs())
    } else if difference == 0.0 {
        Some(0.0)
    } else {
        None
    }
}

/// The two-sided t-test of two means whose series vary differently (`welchTTest`), of at least two
/// observations each.
pub(super) fn welch_t(baseline: &Summary, canary: &Summary) -> MeanTest {
    let (n1, n2) = (baseline.count as f64, canary.count as f64);
    let difference = canary.mean - baseline.mean;
    let relative_shift = relative_to(baseline.mean, difference);
    let of_baseline = baseline.variance / n1;
    let of_canary = canary.variance / n2;
    let error_squared = of_baseline + of_canary;
    // Two series that never vary: they are the same, or surely are not.
    if error_squared <= 0.0 {
        let are_same = difference == 0.0;
        return MeanTest {
            p_value: if are_same { 1.0 } else { 0.0 },
            cohens_d: if are_same {
                0.0
            } else {
                js_sign(difference) * f64::INFINITY
            },
            difference,
            relative_shift,
        };
    }
    let pooled = ((n1 - 1.0) * baseline.variance + (n2 - 1.0) * canary.variance) / (n1 + n2 - 2.0);
    let deviation = js_max(0.0, pooled).sqrt();
    let divisor = (of_baseline * of_baseline) / (n1 - 1.0) + (of_canary * of_canary) / (n2 - 1.0);
    let freedom = if divisor > 0.0 {
        (error_squared * error_squared) / divisor
    } else {
        n1 + n2 - 2.0
    };
    MeanTest {
        p_value: student_t_two_sided(difference / error_squared.sqrt(), freedom),
        cohens_d: if deviation > 0.0 {
            difference / deviation
        } else if difference == 0.0 {
            0.0
        } else {
            js_sign(difference) * f64::INFINITY
        },
        difference,
        relative_shift,
    }
}

/// How many of a version's requests went wrong. More can than there were requests: one request
/// may raise several exceptions.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Rate {
    pub(super) events: f64,
    pub(super) total: f64,
}

/// What the two-proportion test says of a canary's rate beside its baseline's.
#[derive(Debug, Clone, Copy)]
pub(super) struct RateTest {
    pub(super) p_value: f64,
    pub(super) baseline_rate: f64,
    pub(super) canary_rate: f64,
    pub(super) difference: f64,
    /// The difference as a part of the baseline's rate; none from a rate of 0.
    pub(super) relative_shift: Option<f64>,
    /// The size of the difference; none when a rate is above 1, and so no proportion.
    pub(super) cohens_h: Option<f64>,
}

/// The two-sided test of two rates (`twoProportionZTest`), of at least one request each: as
/// proportions, or as rates of a Poisson process when one is above 1.
pub(super) fn two_proportion_z(baseline: Rate, canary: Rate) -> RateTest {
    let baseline_rate = baseline.events / baseline.total;
    let canary_rate = canary.events / canary.total;
    let difference = canary_rate - baseline_rate;
    let are_proportions = baseline.events <= baseline.total && canary.events <= canary.total;
    let cohens_h = are_proportions.then(|| {
        2.0 * clamp01(canary_rate).sqrt().asin() - 2.0 * clamp01(baseline_rate).sqrt().asin()
    });
    let pooled = (baseline.events + canary.events) / (baseline.total + canary.total);
    let inverses = 1.0 / baseline.total + 1.0 / canary.total;
    let variance = if are_proportions {
        (pooled * (1.0 - pooled)).max(0.0) * inverses
    } else {
        pooled.max(0.0) * inverses
    };
    let is_the_same = variance <= 0.0
        || (baseline.events == 0.0 && canary.events == 0.0)
        || (are_proportions && baseline.events == baseline.total && canary.events == canary.total);
    let relative_shift = relative_to(baseline_rate, difference);
    if is_the_same {
        return RateTest {
            p_value: 1.0,
            baseline_rate,
            canary_rate,
            difference,
            relative_shift,
            cohens_h: cohens_h.map(|_| 0.0),
        };
    }
    let from_same = (difference.abs() - 0.5 * inverses).max(0.0);
    RateTest {
        p_value: normal_two_sided(from_same / variance.sqrt()),
        baseline_rate,
        canary_rate,
        difference,
        relative_shift,
        cohens_h,
    }
}
