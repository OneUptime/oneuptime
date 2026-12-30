//! A canary's scorecard (`CanaryAnalyzer.ts`): each metric of the new version beside the old one's
//! in the same window, and the verdict they add up to.
//!
//! A metric is worse only when the difference is significant and large enough to matter; on too
//! little traffic nothing is said of it. A critical metric that is worse fails the canary whatever
//! the others say, and one that could not be judged leaves the canary without a verdict. Every
//! metric of the gate is one that is better when it is lower.

use super::statistics::{
    js_min, js_sign, mann_whitney_u, relative_to, summarize, two_proportion_z, welch_t, Rate,
};
use crate::slo_feed::js_round;
use ou_config::js::number_to_string;

/// The fewest requests of each version a rate is judged on (`minSampleSize` of the gate's rates).
const FEWEST_REQUESTS: f64 = 30.0;
/// The fewest buckets of each version a series is judged on (`minSampleSize` of its series).
const FEWEST_BUCKETS: usize = 10;

/// What is too small a difference to matter, however significant (`DEFAULT_MIN_…`).
const LEAST_RANK_BISERIAL: f64 = 0.15;
const LEAST_COHENS_D: f64 = 0.2;
const LEAST_COHENS_H: f64 = 0.05;
const LEAST_RATE_RELATIVE_SHIFT: f64 = 0.1;
const LEAST_RATE_SHIFT: f64 = 0.002;

/// What of the scorecard a request may set (`CanaryAnalyzerConfig`). The fewest samples it may
/// name too are read and change nothing: each of the gate's metrics has its own.
#[derive(Debug, Clone, Copy)]
pub(super) struct Thresholds {
    /// The lowest score that passes, from 0 to 100.
    pub(super) pass: f64,
    /// The lowest score that is marginal rather than a failure, from 0 to 100.
    pub(super) marginal: f64,
    /// How unlikely a difference must be by chance to count.
    pub(super) alpha: f64,
    /// The least part of the metrics' weight there must be enough data for, from 0 to 1.
    pub(super) least_weight_judged: f64,
    /// Whether every critical metric must have enough data.
    pub(super) needs_critical_metrics: bool,
}

impl Default for Thresholds {
    fn default() -> Self {
        Self {
            pass: 75.0,
            marginal: 50.0,
            alpha: 0.05,
            least_weight_judged: 0.5,
            needs_critical_metrics: true,
        }
    }
}

/// What the canary is found to be (`CanaryVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Verdict {
    Pass,
    Marginal,
    Fail,
    InsufficientData,
}

impl Verdict {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "Pass",
            Self::Marginal => "Marginal",
            Self::Fail => "Fail",
            Self::InsufficientData => "InsufficientData",
        }
    }
}

/// What one metric is found to be (`CanaryMetricStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MetricStatus {
    Pass,
    Degraded,
    Improved,
    InsufficientData,
}

impl MetricStatus {
    pub(super) const fn as_str(self) -> &'static str {
        match self {
            Self::Pass => "Pass",
            Self::Degraded => "Degraded",
            Self::Improved => "Improved",
            Self::InsufficientData => "InsufficientData",
        }
    }
}

/// Both versions' values of a metric.
#[derive(Debug, Clone)]
pub(super) enum Samples {
    /// Of all the window's requests, how many went wrong.
    Rates { baseline: Rate, canary: Rate },
    /// A value of every bucket of the window.
    Series {
        baseline: Vec<f64>,
        canary: Vec<f64>,
        /// The unit of the values, as a sentence names it.
        unit: &'static str,
        /// The smallest shift that matters, as a part of the baseline.
        least_relative_shift: f64,
        /// The smallest shift that matters, in the unit; 0 for any.
        least_shift: f64,
    },
}

/// A metric of the scorecard (`CanaryMetricInput`).
#[derive(Debug, Clone)]
pub(super) struct Metric {
    pub(super) id: &'static str,
    pub(super) name: &'static str,
    /// Its part of the score, beside the other metrics'.
    pub(super) weight: f64,
    pub(super) is_critical: bool,
    pub(super) samples: Samples,
}

/// What is found of one metric (`CanaryMetricEvaluation`).
#[derive(Debug, Clone)]
pub(super) struct Finding {
    pub(super) id: &'static str,
    pub(super) name: &'static str,
    pub(super) weight: f64,
    pub(super) is_critical: bool,
    pub(super) status: MetricStatus,
    pub(super) p_value: Option<f64>,
    pub(super) effect_size: Option<f64>,
    pub(super) relative_shift: Option<f64>,
    pub(super) explanation: String,
}

/// How many metrics were found to be what (`CanaryMetricCounts`).
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Counts {
    pub(super) total: usize,
    pub(super) passed: usize,
    pub(super) improved: usize,
    pub(super) degraded: usize,
    pub(super) insufficient_data: usize,
}

/// The scorecard (`CanaryAnalysisResult`).
#[derive(Debug, Clone)]
pub(super) struct Analysis {
    pub(super) verdict: Verdict,
    /// From 0 to 100; 0 when a critical metric is worse, or there is no verdict.
    pub(super) score: f64,
    /// The score before either of those.
    pub(super) raw_score: f64,
    pub(super) critical_failures: Vec<&'static str>,
    pub(super) critical_without_data: Vec<&'static str>,
    pub(super) counts: Counts,
    pub(super) findings: Vec<Finding>,
    pub(super) summary: String,
}

/// `value` to at most `decimals` decimals, as JavaScript writes it (`formatNumber`).
fn number(value: f64, decimals: i32) -> String {
    if !value.is_finite() {
        return number_to_string(value);
    }
    let factor = 10_f64.powi(decimals);
    number_to_string(js_round(value * factor) / factor)
}

/// A rate as a percentage (`formatPercent`).
fn percent(rate: f64) -> String {
    if rate.is_finite() {
        format!("{}%", number(rate * 100.0, 3))
    } else {
        "n/a".to_string()
    }
}

/// How likely a difference is by chance, as a sentence says it (`formatPValue`).
fn p_text(p_value: f64) -> String {
    if !p_value.is_finite() {
        "n/a".to_string()
    } else if p_value < 0.0001 {
        "<0.0001".to_string()
    } else {
        number(p_value, 4)
    }
}

/// A value and its unit, with a no-break space between them (`formatValueWithUnit`).
fn with_unit(value: f64, unit: &str) -> String {
    format!("{}\u{a0}{unit}", number(value, 2))
}

/// How far a metric moved from its baseline (`formatRelativeChange`).
fn change(relative_shift: Option<f64>) -> String {
    match relative_shift.filter(|shift| shift.is_finite()) {
        Some(shift) => format!(
            "{}{}%",
            if shift >= 0.0 { "+" } else { "" },
            number(shift * 100.0, 1)
        ),
        None => "from zero baseline".to_string(),
    }
}

/// `s` after a noun that is not one alone.
const fn plural(count: usize) -> &'static str {
    if count == 1 {
        ""
    } else {
        "s"
    }
}

/// A difference between the two versions, and the least of it that matters. A shift from a
/// baseline of 0 has no relative size, and is large enough.
struct Difference {
    p_value: f64,
    /// Above 0 when the canary's values are higher, below when they are lower, 0 for neither.
    direction: f64,
    effect_size: Option<f64>,
    least_effect_size: f64,
    relative_shift: Option<f64>,
    least_relative_shift: f64,
    shift: f64,
    least_shift: f64,
}

impl Difference {
    /// Whether it is large enough to matter (`meetsPracticalFloors`).
    fn matters(&self) -> bool {
        let is_below = |value: Option<f64>, least: f64| {
            least > 0.0 && value.is_some_and(|value| value.abs() < least)
        };
        !is_below(self.effect_size, self.least_effect_size)
            && !is_below(self.relative_shift, self.least_relative_shift)
            && !is_below(Some(self.shift), self.least_shift)
    }

    /// What it makes of the metric (`classifyDirectionStatus`), and what a sentence says of it.
    fn status(&self, alpha: f64) -> (MetricStatus, &'static str) {
        let is_significant = self.p_value < alpha;
        let matters = self.matters();
        if is_significant && matters && self.direction != 0.0 {
            if self.direction > 0.0 {
                (MetricStatus::Degraded, "degraded")
            } else {
                (MetricStatus::Improved, "improved")
            }
        } else if is_significant && !matters {
            (
                MetricStatus::Pass,
                "passed (below practical effect-size floor)",
            )
        } else {
            (MetricStatus::Pass, "passed")
        }
    }
}

impl Metric {
    fn finding(&self, status: MetricStatus, explanation: String) -> Finding {
        Finding {
            id: self.id,
            name: self.name,
            weight: self.weight,
            is_critical: self.is_critical,
            status,
            p_value: None,
            effect_size: None,
            relative_shift: None,
            explanation,
        }
    }

    fn judge(&self, alpha: f64) -> Finding {
        match &self.samples {
            Samples::Rates { baseline, canary } => self.judge_rates(*baseline, *canary, alpha),
            Samples::Series {
                baseline,
                canary,
                unit,
                least_relative_shift,
                least_shift,
            } => self.judge_series(
                baseline,
                canary,
                unit,
                (*least_relative_shift, *least_shift),
                alpha,
            ),
        }
    }

    /// `evaluateRateMetric`.
    fn judge_rates(&self, baseline: Rate, canary: Rate, alpha: f64) -> Finding {
        if baseline.total < FEWEST_REQUESTS || canary.total < FEWEST_REQUESTS {
            return self.finding(
                MetricStatus::InsufficientData,
                format!(
                    "{} has insufficient traffic (baseline n={}, canary n={}; minimum required n={FEWEST_REQUESTS}).",
                    self.name,
                    number_to_string(baseline.total),
                    number_to_string(canary.total),
                ),
            );
        }
        let test = two_proportion_z(baseline, canary);
        let difference = Difference {
            p_value: test.p_value,
            direction: js_sign(test.difference),
            effect_size: test.cohens_h,
            least_effect_size: LEAST_COHENS_H,
            relative_shift: test.relative_shift,
            least_relative_shift: LEAST_RATE_RELATIVE_SHIFT,
            shift: test.difference,
            least_shift: LEAST_RATE_SHIFT,
        };
        let (status, said) = difference.status(alpha);
        let (canary_rate, baseline_rate) = (percent(test.canary_rate), percent(test.baseline_rate));
        let figures = format!(
            "{}, p={}{}",
            change(test.relative_shift),
            p_text(test.p_value),
            test.cohens_h
                .map_or_else(String::new, |h| format!(", h={}", number(h, 3))),
        );
        let explanation = if test.p_value < alpha && !difference.matters() {
            format!(
                "{} {said}: canary {canary_rate} vs baseline {baseline_rate} ({figures}).",
                self.name
            )
        } else {
            let of = |rate: Rate| {
                format!(
                    "{}/{}",
                    number_to_string(rate.events),
                    number_to_string(rate.total)
                )
            };
            format!(
                "{} {said}: canary {canary_rate} ({}) vs baseline {baseline_rate} ({}; {figures}).",
                self.name,
                of(canary),
                of(baseline),
            )
        };
        Finding {
            p_value: Some(test.p_value),
            effect_size: test.cohens_h,
            relative_shift: test.relative_shift,
            ..self.finding(status, explanation)
        }
    }

    /// `evaluateSampleMetric`, by the test it uses unless told otherwise (`Combined`): the rank
    /// test and the mean test, the stronger of the two held to both (Bonferroni).
    fn judge_series(
        &self,
        baseline: &[f64],
        canary: &[f64],
        unit: &str,
        (least_relative_shift, least_shift): (f64, f64),
        alpha: f64,
    ) -> Finding {
        if baseline.len() < FEWEST_BUCKETS || canary.len() < FEWEST_BUCKETS {
            return self.finding(
                MetricStatus::InsufficientData,
                format!(
                    "{} has insufficient samples (baseline n={}, canary n={}; minimum required n={FEWEST_BUCKETS}).",
                    self.name,
                    baseline.len(),
                    canary.len(),
                ),
            );
        }
        let of_baseline = summarize(baseline);
        let of_canary = summarize(canary);
        let ranks = mann_whitney_u(baseline, canary);
        let means = welch_t(&of_baseline, &of_canary);
        let p_value = js_min(1.0, 2.0 * js_min(ranks.p_value, means.p_value));

        let is_by_means = means.cohens_d.is_finite() && means.p_value < ranks.p_value;
        let (effect_size, least_effect_size, direction) = if is_by_means {
            (means.cohens_d, LEAST_COHENS_D, js_sign(means.difference))
        } else {
            (
                ranks.rank_biserial,
                LEAST_RANK_BISERIAL,
                js_sign(ranks.rank_biserial),
            )
        };
        let (center, from, to) = if is_by_means {
            ("mean", of_baseline.mean, of_canary.mean)
        } else {
            ("median", of_baseline.median, of_canary.median)
        };
        // Medians can be the same while the slower half moved: the means then say how far.
        let shift = to - from;
        let (shift, relative_shift) = if shift == 0.0 && direction != 0.0 && means.difference != 0.0
        {
            (means.difference, means.relative_shift)
        } else {
            (shift, relative_to(from, shift))
        };

        let (status, said) = Difference {
            p_value,
            direction,
            effect_size: Some(effect_size),
            least_effect_size,
            relative_shift,
            least_relative_shift,
            shift,
            least_shift,
        }
        .status(alpha);
        let explanation = format!(
            "{} {said}: canary {center} {} vs baseline {} ({}, p={}, {}={}).",
            self.name,
            with_unit(to, unit),
            with_unit(from, unit),
            change(relative_shift),
            p_text(p_value),
            if is_by_means { "d" } else { "r" },
            number(effect_size, 3),
        );
        Finding {
            p_value: Some(p_value),
            effect_size: Some(effect_size),
            relative_shift,
            ..self.finding(status, explanation)
        }
    }
}

/// The scorecard of `metrics` (`CanaryAnalyzer.evaluate`).
pub(super) fn weigh(metrics: &[Metric], thresholds: &Thresholds) -> Analysis {
    let findings: Vec<Finding> = metrics
        .iter()
        .map(|metric| metric.judge(thresholds.alpha))
        .collect();

    let mut counts = Counts {
        total: findings.len(),
        ..Counts::default()
    };
    let (mut whole_weight, mut judged_weight, mut passing_weight) = (0.0, 0.0, 0.0);
    let mut critical_failures = Vec::new();
    let mut critical_without_data = Vec::new();
    for finding in &findings {
        whole_weight += finding.weight;
        match finding.status {
            MetricStatus::Pass | MetricStatus::Improved => {
                judged_weight += finding.weight;
                passing_weight += finding.weight;
                if finding.status == MetricStatus::Pass {
                    counts.passed += 1;
                } else {
                    counts.improved += 1;
                }
            }
            MetricStatus::Degraded => {
                counts.degraded += 1;
                judged_weight += finding.weight;
                if finding.is_critical {
                    critical_failures.push(finding);
                }
            }
            MetricStatus::InsufficientData => {
                counts.insufficient_data += 1;
                if finding.is_critical {
                    critical_without_data.push(finding.id);
                }
            }
        }
    }
    let raw_score = if judged_weight > 0.0 {
        js_round(passing_weight / judged_weight * 100.0 * 100.0) / 100.0
    } else {
        0.0
    };

    let marginal = thresholds.marginal.min(thresholds.pass);
    let lacks_critical_data =
        thresholds.needs_critical_metrics && !critical_without_data.is_empty();
    let lacks_data =
        judged_weight <= 0.0 || judged_weight / whole_weight < thresholds.least_weight_judged;
    let score_text = number(raw_score, 2);
    let degraded = format!(
        "{} metric{} degraded",
        counts.degraded,
        plural(counts.degraded)
    );
    let (verdict, score, summary) = if !critical_failures.is_empty() {
        let names: Vec<&str> = critical_failures
            .iter()
            .map(|finding| finding.name)
            .collect();
        (
            Verdict::Fail,
            0.0,
            format!(
                "Canary failed immediately because critical metric{} degraded: {}.",
                plural(names.len()),
                names.join(", ")
            ),
        )
    } else if lacks_critical_data {
        (
            Verdict::InsufficientData,
            0.0,
            format!(
                "Critical metric{} ({}) lacked sufficient data to evaluate safely.",
                plural(critical_without_data.len()),
                critical_without_data.join(", ")
            ),
        )
    } else if lacks_data {
        (
            Verdict::InsufficientData,
            0.0,
            format!(
                "Insufficient telemetry across canary and baseline cohorts ({}/{} metrics below minimum sample floor).",
                counts.insufficient_data, counts.total
            ),
        )
    } else if raw_score >= thresholds.pass {
        (
            Verdict::Pass,
            raw_score,
            format!(
                "Canary passed with score {score_text}/100 (threshold >= {}; {} passed, {} degraded, {} insufficient data).",
                number(thresholds.pass, 2),
                counts.passed + counts.improved,
                counts.degraded,
                counts.insufficient_data
            ),
        )
    } else if raw_score >= marginal {
        (
            Verdict::Marginal,
            raw_score,
            format!(
                "Canary is marginal with score {score_text}/100 (marginal band {}-{}; {degraded}).",
                number(marginal, 2),
                number(thresholds.pass, 2)
            ),
        )
    } else {
        (
            Verdict::Fail,
            raw_score,
            format!(
                "Canary failed with score {score_text}/100 (below marginal threshold {}; {degraded}).",
                number(marginal, 2)
            ),
        )
    };
    Analysis {
        verdict,
        score,
        raw_score,
        critical_failures: critical_failures.iter().map(|finding| finding.id).collect(),
        critical_without_data,
        counts,
        findings,
        summary,
    }
}
