//! Kayenta-style statistical canary scorecard (`CanaryAnalyzer.ts`, `A5-T8-06`).

use super::statistics::{
    compute_summary_stats, filter_outliers_iqr, filter_outliers_mad, mann_whitney_u_test,
    sanitize_samples, two_proportion_z_test, welch_t_test, RateCohortInput, StatisticalAlternative,
};
use serde::{Deserialize, Serialize};

pub const DEFAULT_CANARY_PASS_THRESHOLD: f64 = 75.0;
pub const DEFAULT_CANARY_MARGINAL_THRESHOLD: f64 = 50.0;
pub const DEFAULT_CANARY_ALPHA: f64 = 0.05;
pub const DEFAULT_CANARY_MIN_SAMPLE_SIZE: usize = 10;
pub const DEFAULT_CANARY_MIN_RATE_SAMPLE_SIZE: usize = 30;
pub const DEFAULT_CANARY_MIN_EVALUATED_WEIGHT_FRACTION: f64 = 0.5;

const DEFAULT_MIN_EFFECT_RANK_BISERIAL: f64 = 0.15;
const DEFAULT_MIN_EFFECT_COHENS_D: f64 = 0.2;
const DEFAULT_MIN_EFFECT_COHENS_H: f64 = 0.05;
const DEFAULT_MIN_SAMPLE_RELATIVE_SHIFT: f64 = 0.05;
const DEFAULT_MIN_RATE_RELATIVE_SHIFT: f64 = 0.1;
const DEFAULT_MIN_RATE_ABSOLUTE_SHIFT: f64 = 0.002;

/// Composite statistical canary verdict (`CanaryVerdict`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CanaryVerdict {
    Pass,
    Marginal,
    Fail,
    InsufficientData,
}

/// Whether a metric evaluates a sample series or a rate (`events / total`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CanaryMetricKind {
    SampleSeries,
    Rate,
}

/// Metric degradation direction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CanaryMetricDirection {
    HigherIsWorse,
    LowerIsWorse,
    TwoSided,
}

/// Evaluation outcome of a single metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CanaryMetricStatus {
    Pass,
    Degraded,
    Improved,
    InsufficientData,
}

/// Statistical test strategy for a metric.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CanaryStatisticalTest {
    Auto,
    MannWhitneyU,
    WelchTTest,
    Combined,
    TwoProportionZTest,
}

/// Outlier filter applied prior to sample-series comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CanaryOutlierFilter {
    None,
    IQR,
    MAD,
}

/// Configurable thresholds and statistical defaults (`CanaryAnalyzerConfig`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanaryAnalyzerConfig {
    pub pass_threshold: Option<f64>,
    pub marginal_threshold: Option<f64>,
    pub default_alpha: Option<f64>,
    pub default_min_sample_size: Option<usize>,
    pub default_min_rate_sample_size: Option<usize>,
    pub default_sample_test: Option<CanaryStatisticalTest>,
    pub min_evaluated_weight_fraction: Option<f64>,
    pub require_critical_metrics_data: Option<bool>,
}

/// Common specification fields shared by sample-series and rate metrics.
#[derive(Debug, Clone)]
pub struct CanaryMetricSpec {
    pub id: String,
    pub name: String,
    pub direction: CanaryMetricDirection,
    pub weight: Option<f64>,
    pub critical: bool,
    pub alpha: Option<f64>,
    pub min_effect_size: Option<f64>,
    pub min_relative_shift: Option<f64>,
    pub min_absolute_shift: Option<f64>,
    pub min_sample_size: Option<usize>,
    pub unit: Option<String>,
}

/// Input payload for one metric to evaluate.
#[derive(Debug, Clone)]
pub enum CanaryMetricInput {
    SampleSeries {
        spec: CanaryMetricSpec,
        baseline: Vec<f64>,
        canary: Vec<f64>,
        statistical_test: Option<CanaryStatisticalTest>,
        outlier_filter: Option<CanaryOutlierFilter>,
    },
    Rate {
        spec: CanaryMetricSpec,
        baseline: RateCohortInput,
        canary: RateCohortInput,
    },
}

/// Evaluated scorecard entry for one metric (`CanaryMetricEvaluation`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanaryMetricEvaluation {
    pub id: String,
    pub name: String,
    pub kind: CanaryMetricKind,
    pub direction: CanaryMetricDirection,
    pub weight: f64,
    pub critical: bool,
    pub status: CanaryMetricStatus,
    pub score: Option<f64>,
    pub test_used: CanaryStatisticalTest,
    pub p_value: Option<f64>,
    pub effect_size: Option<f64>,
    pub absolute_shift: Option<f64>,
    pub relative_shift: Option<f64>,
    pub explanation: String,
}

/// Counts of evaluated metrics by status (`CanaryMetricCounts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanaryMetricCounts {
    pub total: usize,
    pub passed: usize,
    pub improved: usize,
    pub degraded: usize,
    pub insufficient_data: usize,
}

/// Composite result returned by [`evaluate_canary`] (`CanaryAnalysisResult`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CanaryAnalysisResult {
    pub verdict: CanaryVerdict,
    pub score: f64,
    pub raw_score: f64,
    pub pass_threshold: f64,
    pub marginal_threshold: f64,
    pub critical_failures: Vec<String>,
    pub insufficient_critical_metrics: Vec<String>,
    pub counts: CanaryMetricCounts,
    pub metrics: Vec<CanaryMetricEvaluation>,
    pub summary: String,
}

struct NormalizedConfig {
    pass_threshold: f64,
    marginal_threshold: f64,
    default_alpha: f64,
    default_min_sample_size: usize,
    default_min_rate_sample_size: usize,
    default_sample_test: CanaryStatisticalTest,
    min_evaluated_weight_fraction: f64,
    require_critical_metrics_data: bool,
}

fn clamp_finite(value: f64, min: f64, max: f64) -> f64 {
    if !value.is_finite() {
        min
    } else {
        value.clamp(min, max)
    }
}

fn round_score(value: f64) -> f64 {
    if !value.is_finite() {
        return 0.0;
    }
    (clamp_finite(value, 0.0, 100.0) * 100.0).round() / 100.0
}

fn format_number(value: f64, decimals: i32) -> String {
    if !value.is_finite() {
        return value.to_string();
    }
    let factor = 10_f64.powi(decimals);
    let rounded = (value * factor).round() / factor;
    if rounded == 0.0 {
        "0".to_owned()
    } else {
        format!("{rounded}")
    }
}

fn format_percent(ratio: f64, decimals: i32) -> String {
    if !ratio.is_finite() {
        "n/a".to_owned()
    } else {
        format!("{}%", format_number(ratio * 100.0, decimals))
    }
}

fn format_p_value(p: f64) -> String {
    if !p.is_finite() {
        "n/a".to_owned()
    } else if p < 0.0001 {
        "<0.0001".to_owned()
    } else {
        format_number(p, 4)
    }
}

fn format_value_with_unit(value: f64, unit: Option<&str>) -> String {
    let formatted = format_number(value, 2);
    match unit {
        None => formatted,
        Some("%") => format!("{formatted}%"),
        Some(u) => format!("{formatted}\u{00A0}{u}"),
    }
}

fn format_relative_change(rel: Option<f64>) -> String {
    match rel {
        Some(r) if r.is_finite() => {
            let sign = if r >= 0.0 { "+" } else { "" };
            format!("{sign}{}%", format_number(r * 100.0, 1))
        }
        _ => "from zero baseline".to_owned(),
    }
}

fn normalize_config(config: Option<&CanaryAnalyzerConfig>) -> NormalizedConfig {
    let pass_threshold = clamp_finite(
        config
            .and_then(|c| c.pass_threshold)
            .unwrap_or(DEFAULT_CANARY_PASS_THRESHOLD),
        0.0,
        100.0,
    );
    let marginal_threshold = clamp_finite(
        config
            .and_then(|c| c.marginal_threshold)
            .unwrap_or(DEFAULT_CANARY_MARGINAL_THRESHOLD),
        0.0,
        pass_threshold,
    );
    let raw_alpha = config
        .and_then(|c| c.default_alpha)
        .unwrap_or(DEFAULT_CANARY_ALPHA);
    let default_alpha = if raw_alpha.is_finite() && raw_alpha > 0.0 && raw_alpha < 1.0 {
        raw_alpha
    } else {
        DEFAULT_CANARY_ALPHA
    };
    let default_min_sample_size = config
        .and_then(|c| c.default_min_sample_size)
        .filter(|&n| n >= 1)
        .unwrap_or(DEFAULT_CANARY_MIN_SAMPLE_SIZE);
    let default_min_rate_sample_size = config
        .and_then(|c| c.default_min_rate_sample_size)
        .filter(|&n| n >= 1)
        .unwrap_or(DEFAULT_CANARY_MIN_RATE_SAMPLE_SIZE);
    let default_sample_test = match config.and_then(|c| c.default_sample_test) {
        Some(CanaryStatisticalTest::MannWhitneyU) => CanaryStatisticalTest::MannWhitneyU,
        Some(CanaryStatisticalTest::WelchTTest) => CanaryStatisticalTest::WelchTTest,
        _ => CanaryStatisticalTest::Combined,
    };
    let min_evaluated_weight_fraction = clamp_finite(
        config
            .and_then(|c| c.min_evaluated_weight_fraction)
            .unwrap_or(DEFAULT_CANARY_MIN_EVALUATED_WEIGHT_FRACTION),
        0.0,
        1.0,
    );
    let require_critical_metrics_data = config
        .and_then(|c| c.require_critical_metrics_data)
        .unwrap_or(true);

    NormalizedConfig {
        pass_threshold,
        marginal_threshold,
        default_alpha,
        default_min_sample_size,
        default_min_rate_sample_size,
        default_sample_test,
        min_evaluated_weight_fraction,
        require_critical_metrics_data,
    }
}

fn normalize_weight(weight: Option<f64>) -> f64 {
    match weight {
        None => 1.0,
        Some(w) if w.is_finite() && w >= 0.0 => w,
        Some(_) => 0.0,
    }
}

fn normalize_alpha(alpha: Option<f64>, fallback: f64) -> f64 {
    match alpha {
        Some(a) if a.is_finite() && a > 0.0 && a < 1.0 => a,
        _ => fallback,
    }
}

fn normalize_floor(value: Option<f64>, fallback: f64) -> f64 {
    match value {
        Some(v) if v.is_finite() && v >= 0.0 => v,
        _ => fallback,
    }
}

fn apply_outlier_filter(samples: &[f64], filter: CanaryOutlierFilter) -> Vec<f64> {
    match filter {
        CanaryOutlierFilter::IQR => filter_outliers_iqr(samples, 1.5),
        CanaryOutlierFilter::MAD => filter_outliers_mad(samples, 3.5),
        CanaryOutlierFilter::None => sanitize_samples(samples),
    }
}

fn sign_i8(v: f64) -> i8 {
    if !v.is_finite() || v == 0.0 {
        0
    } else if v > 0.0 {
        1
    } else {
        -1
    }
}

fn classify_direction_status(
    direction: CanaryMetricDirection,
    shift_sign: i8,
    is_significant: bool,
    meets_effect_floor: bool,
) -> CanaryMetricStatus {
    if !is_significant || !meets_effect_floor || shift_sign == 0 {
        return CanaryMetricStatus::Pass;
    }
    match direction {
        CanaryMetricDirection::HigherIsWorse => {
            if shift_sign > 0 {
                CanaryMetricStatus::Degraded
            } else {
                CanaryMetricStatus::Improved
            }
        }
        CanaryMetricDirection::LowerIsWorse => {
            if shift_sign < 0 {
                CanaryMetricStatus::Degraded
            } else {
                CanaryMetricStatus::Improved
            }
        }
        CanaryMetricDirection::TwoSided => CanaryMetricStatus::Degraded,
    }
}

fn meets_practical_floors(
    effect_size: Option<f64>,
    min_effect_size: f64,
    relative_shift: Option<f64>,
    min_relative_shift: f64,
    absolute_shift: f64,
    min_absolute_shift: f64,
) -> bool {
    if min_effect_size > 0.0 {
        if let Some(es) = effect_size {
            if es.abs() < min_effect_size {
                return false;
            }
        }
    }
    if min_relative_shift > 0.0 {
        if let Some(rel) = relative_shift {
            if rel.abs() < min_relative_shift {
                return false;
            }
        }
    }
    !(min_absolute_shift > 0.0 && absolute_shift.abs() < min_absolute_shift)
}

fn evaluate_sample_metric(
    spec: &CanaryMetricSpec,
    baseline: &[f64],
    canary: &[f64],
    statistical_test: Option<CanaryStatisticalTest>,
    outlier_filter: Option<CanaryOutlierFilter>,
    config: &NormalizedConfig,
) -> CanaryMetricEvaluation {
    let weight = normalize_weight(spec.weight);
    let alpha = normalize_alpha(spec.alpha, config.default_alpha);
    let min_sample_size = spec
        .min_sample_size
        .filter(|&n| n >= 1)
        .unwrap_or(config.default_min_sample_size);
    let filter = outlier_filter.unwrap_or(CanaryOutlierFilter::None);
    let clean_baseline = apply_outlier_filter(baseline, filter);
    let clean_canary = apply_outlier_filter(canary, filter);
    let baseline_stats = compute_summary_stats(&clean_baseline);
    let canary_stats = compute_summary_stats(&clean_canary);

    let requested_test = match statistical_test {
        None | Some(CanaryStatisticalTest::Auto | CanaryStatisticalTest::TwoProportionZTest) => {
            config.default_sample_test
        }
        Some(t) => t,
    };
    let min_required = if requested_test == CanaryStatisticalTest::WelchTTest {
        min_sample_size.max(2)
    } else {
        min_sample_size
    };

    if baseline_stats.count < min_required || canary_stats.count < min_required {
        return CanaryMetricEvaluation {
            id: spec.id.clone(),
            name: spec.name.clone(),
            kind: CanaryMetricKind::SampleSeries,
            direction: spec.direction,
            weight,
            critical: spec.critical,
            status: CanaryMetricStatus::InsufficientData,
            score: None,
            test_used: requested_test,
            p_value: None,
            effect_size: None,
            absolute_shift: None,
            relative_shift: None,
            explanation: format!(
                "{} has insufficient samples (baseline n={}, canary n={}; minimum required n={}).",
                spec.name, baseline_stats.count, canary_stats.count, min_required
            ),
        };
    }

    let mw = mann_whitney_u_test(
        &clean_baseline,
        &clean_canary,
        StatisticalAlternative::TwoSided,
    );
    let welch = welch_t_test(
        &clean_baseline,
        &clean_canary,
        StatisticalAlternative::TwoSided,
    );
    let min_relative_shift =
        normalize_floor(spec.min_relative_shift, DEFAULT_MIN_SAMPLE_RELATIVE_SHIFT);
    let min_absolute_shift = normalize_floor(spec.min_absolute_shift, 0.0);

    let (
        test_used,
        p_value,
        effect_size,
        is_rank_biserial,
        default_effect_floor,
        baseline_center,
        canary_center,
        shift_sign,
    ) = match requested_test {
        CanaryStatisticalTest::MannWhitneyU => (
            CanaryStatisticalTest::MannWhitneyU,
            mw.p_value,
            mw.rank_biserial_correlation,
            true,
            DEFAULT_MIN_EFFECT_RANK_BISERIAL,
            baseline_stats.p50,
            canary_stats.p50,
            sign_i8(mw.rank_biserial_correlation),
        ),
        CanaryStatisticalTest::WelchTTest => (
            CanaryStatisticalTest::WelchTTest,
            welch.p_value,
            welch.cohens_d,
            false,
            DEFAULT_MIN_EFFECT_COHENS_D,
            baseline_stats.mean,
            canary_stats.mean,
            sign_i8(welch.mean_difference),
        ),
        _ => {
            let welch_valid = welch.valid;
            let welch_stronger =
                welch_valid && welch.cohens_d.is_finite() && welch.p_value < mw.p_value;
            let raw_min_p = if welch_valid {
                mw.p_value.min(welch.p_value)
            } else {
                mw.p_value
            };
            let bonferroni_p = if welch_valid {
                (2.0 * raw_min_p).min(1.0)
            } else {
                mw.p_value
            };
            if welch_stronger {
                (
                    CanaryStatisticalTest::Combined,
                    bonferroni_p,
                    welch.cohens_d,
                    false,
                    DEFAULT_MIN_EFFECT_COHENS_D,
                    baseline_stats.mean,
                    canary_stats.mean,
                    sign_i8(welch.mean_difference),
                )
            } else {
                (
                    CanaryStatisticalTest::Combined,
                    bonferroni_p,
                    mw.rank_biserial_correlation,
                    true,
                    DEFAULT_MIN_EFFECT_RANK_BISERIAL,
                    baseline_stats.p50,
                    canary_stats.p50,
                    sign_i8(mw.rank_biserial_correlation),
                )
            }
        }
    };

    let absolute_shift = canary_center - baseline_center;
    let relative_shift = if baseline_center != 0.0 {
        Some(absolute_shift / baseline_center.abs())
    } else if absolute_shift == 0.0 {
        Some(0.0)
    } else {
        None
    };

    let (floor_abs, floor_rel) = if absolute_shift == 0.0
        && shift_sign != 0
        && welch.valid
        && welch.mean_difference != 0.0
    {
        (welch.mean_difference, welch.relative_shift)
    } else {
        (absolute_shift, relative_shift)
    };

    let min_effect_size = normalize_floor(spec.min_effect_size, default_effect_floor);
    let is_significant = p_value < alpha;
    let meets_floor = meets_practical_floors(
        Some(effect_size),
        min_effect_size,
        floor_rel,
        min_relative_shift,
        floor_abs,
        min_absolute_shift,
    );
    let status = classify_direction_status(spec.direction, shift_sign, is_significant, meets_floor);
    let score = if status == CanaryMetricStatus::Degraded {
        0.0
    } else {
        100.0
    };

    let center_label = if is_rank_biserial { "median" } else { "mean" };
    let base_text = format_value_with_unit(baseline_center, spec.unit.as_deref());
    let canary_text = format_value_with_unit(canary_center, spec.unit.as_deref());
    let delta_text = format_relative_change(floor_rel);
    let effect_label = if is_rank_biserial {
        format!("r={}", format_number(effect_size, 3))
    } else {
        format!("d={}", format_number(effect_size, 3))
    };
    let p_text = format_p_value(p_value);
    let explanation = match status {
        CanaryMetricStatus::Degraded => format!(
            "{} degraded: canary {center_label} {canary_text} vs baseline {base_text} ({delta_text}, p={p_text}, {effect_label}).",
            spec.name
        ),
        CanaryMetricStatus::Improved => format!(
            "{} improved: canary {center_label} {canary_text} vs baseline {base_text} ({delta_text}, p={p_text}, {effect_label}).",
            spec.name
        ),
        _ if is_significant && !meets_floor => format!(
            "{} passed (below practical effect-size floor): canary {center_label} {canary_text} vs baseline {base_text} ({delta_text}, p={p_text}, {effect_label}).",
            spec.name
        ),
        _ => format!(
            "{} passed: canary {center_label} {canary_text} vs baseline {base_text} ({delta_text}, p={p_text}, {effect_label}).",
            spec.name
        ),
    };

    CanaryMetricEvaluation {
        id: spec.id.clone(),
        name: spec.name.clone(),
        kind: CanaryMetricKind::SampleSeries,
        direction: spec.direction,
        weight,
        critical: spec.critical,
        status,
        score: Some(score),
        test_used,
        p_value: Some(p_value),
        effect_size: effect_size.is_finite().then_some(effect_size),
        absolute_shift: floor_abs.is_finite().then_some(floor_abs),
        relative_shift: floor_rel.filter(|v| v.is_finite()),
        explanation,
    }
}

fn evaluate_rate_metric(
    spec: &CanaryMetricSpec,
    baseline: RateCohortInput,
    canary: RateCohortInput,
    config: &NormalizedConfig,
) -> CanaryMetricEvaluation {
    let weight = normalize_weight(spec.weight);
    let alpha = normalize_alpha(spec.alpha, config.default_alpha);
    let min_sample_size = spec
        .min_sample_size
        .filter(|&n| n >= 1)
        .unwrap_or(config.default_min_rate_sample_size);

    let rate = two_proportion_z_test(baseline, canary, StatisticalAlternative::TwoSided);
    if !rate.valid
        || rate.baseline_total < min_sample_size as f64
        || rate.canary_total < min_sample_size as f64
    {
        return CanaryMetricEvaluation {
            id: spec.id.clone(),
            name: spec.name.clone(),
            kind: CanaryMetricKind::Rate,
            direction: spec.direction,
            weight,
            critical: spec.critical,
            status: CanaryMetricStatus::InsufficientData,
            score: None,
            test_used: CanaryStatisticalTest::TwoProportionZTest,
            p_value: None,
            effect_size: None,
            absolute_shift: None,
            relative_shift: None,
            explanation: format!(
                "{} has insufficient traffic (baseline n={}, canary n={}; minimum required n={}).",
                spec.name, rate.baseline_total as u64, rate.canary_total as u64, min_sample_size
            ),
        };
    }

    let min_effect_size = normalize_floor(spec.min_effect_size, DEFAULT_MIN_EFFECT_COHENS_H);
    let min_relative_shift =
        normalize_floor(spec.min_relative_shift, DEFAULT_MIN_RATE_RELATIVE_SHIFT);
    let min_absolute_shift =
        normalize_floor(spec.min_absolute_shift, DEFAULT_MIN_RATE_ABSOLUTE_SHIFT);

    let is_significant = rate.p_value < alpha;
    let meets_floor = meets_practical_floors(
        rate.cohens_h,
        min_effect_size,
        rate.relative_lift,
        min_relative_shift,
        rate.absolute_lift,
        min_absolute_shift,
    );
    let shift_sign = sign_i8(rate.absolute_lift);
    let status = classify_direction_status(spec.direction, shift_sign, is_significant, meets_floor);
    let score = if status == CanaryMetricStatus::Degraded {
        0.0
    } else {
        100.0
    };

    let base_text = format_percent(rate.baseline_rate, 3);
    let canary_text = format_percent(rate.canary_rate, 3);
    let delta_text = format_relative_change(rate.relative_lift);
    let effect_text = rate
        .cohens_h
        .map(|h| format!(", h={}", format_number(h, 3)))
        .unwrap_or_default();
    let p_text = format_p_value(rate.p_value);
    let explanation = match status {
        CanaryMetricStatus::Degraded => format!(
            "{} degraded: canary {canary_text} ({}/{}) vs baseline {base_text} ({}/{}; {delta_text}, p={p_text}{effect_text}).",
            spec.name,
            rate.canary_events as u64,
            rate.canary_total as u64,
            rate.baseline_events as u64,
            rate.baseline_total as u64
        ),
        CanaryMetricStatus::Improved => format!(
            "{} improved: canary {canary_text} ({}/{}) vs baseline {base_text} ({}/{}; {delta_text}, p={p_text}{effect_text}).",
            spec.name,
            rate.canary_events as u64,
            rate.canary_total as u64,
            rate.baseline_events as u64,
            rate.baseline_total as u64
        ),
        _ if is_significant && !meets_floor => format!(
            "{} passed (below practical effect-size floor): canary {canary_text} vs baseline {base_text} ({delta_text}, p={p_text}{effect_text}).",
            spec.name
        ),
        _ => format!(
            "{} passed: canary {canary_text} ({}/{}) vs baseline {base_text} ({}/{}; {delta_text}, p={p_text}{effect_text}).",
            spec.name,
            rate.canary_events as u64,
            rate.canary_total as u64,
            rate.baseline_events as u64,
            rate.baseline_total as u64
        ),
    };

    CanaryMetricEvaluation {
        id: spec.id.clone(),
        name: spec.name.clone(),
        kind: CanaryMetricKind::Rate,
        direction: spec.direction,
        weight,
        critical: spec.critical,
        status,
        score: Some(score),
        test_used: CanaryStatisticalTest::TwoProportionZTest,
        p_value: Some(rate.p_value),
        effect_size: rate.cohens_h.filter(|v| v.is_finite()),
        absolute_shift: rate.absolute_lift.is_finite().then_some(rate.absolute_lift),
        relative_shift: rate.relative_lift.filter(|v| v.is_finite()),
        explanation,
    }
}

/// Evaluates a slice of canary metrics into a composite scorecard (`CanaryAnalyzer.evaluate`).
pub fn evaluate_canary(
    metrics: &[CanaryMetricInput],
    config: Option<&CanaryAnalyzerConfig>,
) -> CanaryAnalysisResult {
    let normalized = normalize_config(config);
    let evaluations: Vec<CanaryMetricEvaluation> = metrics
        .iter()
        .map(|metric| match metric {
            CanaryMetricInput::Rate {
                spec,
                baseline,
                canary,
            } => evaluate_rate_metric(spec, *baseline, *canary, &normalized),
            CanaryMetricInput::SampleSeries {
                spec,
                baseline,
                canary,
                statistical_test,
                outlier_filter,
            } => evaluate_sample_metric(
                spec,
                baseline,
                canary,
                *statistical_test,
                *outlier_filter,
                &normalized,
            ),
        })
        .collect();

    let mut counts = CanaryMetricCounts {
        total: evaluations.len(),
        ..CanaryMetricCounts::default()
    };
    let mut total_weight = 0.0_f64;
    let mut evaluated_weight = 0.0_f64;
    let mut passing_weight = 0.0_f64;
    let mut critical_failures = Vec::new();
    let mut insufficient_critical_metrics = Vec::new();

    for ev in &evaluations {
        total_weight += ev.weight;
        match ev.status {
            CanaryMetricStatus::Pass => {
                counts.passed += 1;
                evaluated_weight += ev.weight;
                passing_weight += ev.weight;
            }
            CanaryMetricStatus::Improved => {
                counts.improved += 1;
                evaluated_weight += ev.weight;
                passing_weight += ev.weight;
            }
            CanaryMetricStatus::Degraded => {
                counts.degraded += 1;
                evaluated_weight += ev.weight;
                if ev.critical {
                    critical_failures.push(ev.id.clone());
                }
            }
            CanaryMetricStatus::InsufficientData => {
                counts.insufficient_data += 1;
                if ev.critical {
                    insufficient_critical_metrics.push(ev.id.clone());
                }
            }
        }
    }

    let raw_score = if evaluated_weight > 0.0 {
        round_score((passing_weight / evaluated_weight) * 100.0)
    } else {
        0.0
    };

    // 1. Critical metric fail-fast takes top precedence.
    if !critical_failures.is_empty() {
        let names: Vec<&str> = evaluations
            .iter()
            .filter(|e| critical_failures.contains(&e.id))
            .map(|e| e.name.as_str())
            .collect();
        let plural = if names.len() == 1 { "" } else { "s" };
        let summary = format!(
            "Canary failed immediately because critical metric{plural} degraded: {}.",
            names.join(", ")
        );
        return CanaryAnalysisResult {
            verdict: CanaryVerdict::Fail,
            score: 0.0,
            raw_score,
            pass_threshold: normalized.pass_threshold,
            marginal_threshold: normalized.marginal_threshold,
            critical_failures,
            insufficient_critical_metrics,
            counts,
            metrics: evaluations,
            summary,
        };
    }

    // 2. Data sufficiency check before issuing Pass/Marginal/Fail.
    let evaluated_weight_fraction = if total_weight > 0.0 {
        evaluated_weight / total_weight
    } else {
        0.0
    };
    let missing_critical_data =
        normalized.require_critical_metrics_data && !insufficient_critical_metrics.is_empty();

    if evaluations.is_empty()
        || evaluated_weight <= 0.0
        || missing_critical_data
        || evaluated_weight_fraction < normalized.min_evaluated_weight_fraction
    {
        let summary = if evaluations.is_empty() {
            "No canary metrics were configured for evaluation.".to_owned()
        } else if missing_critical_data {
            let plural = if insufficient_critical_metrics.len() == 1 {
                ""
            } else {
                "s"
            };
            format!(
                "Critical metric{plural} ({}) lacked sufficient data to evaluate safely.",
                insufficient_critical_metrics.join(", ")
            )
        } else {
            format!(
                "Insufficient telemetry across canary and baseline cohorts ({}/{} metrics below minimum sample floor).",
                counts.insufficient_data, counts.total
            )
        };
        return CanaryAnalysisResult {
            verdict: CanaryVerdict::InsufficientData,
            score: 0.0,
            raw_score,
            pass_threshold: normalized.pass_threshold,
            marginal_threshold: normalized.marginal_threshold,
            critical_failures,
            insufficient_critical_metrics,
            counts,
            metrics: evaluations,
            summary,
        };
    }

    // 3. Weighted composite scorecard verdict.
    let score = raw_score;
    let (verdict, summary) = if score >= normalized.pass_threshold {
        (
            CanaryVerdict::Pass,
            format!(
                "Canary passed with score {}/100 (threshold >= {}; {} passed, {} degraded, {} insufficient data).",
                format_number(score, 2),
                format_number(normalized.pass_threshold, 2),
                counts.passed + counts.improved,
                counts.degraded,
                counts.insufficient_data
            ),
        )
    } else if score >= normalized.marginal_threshold {
        let plural = if counts.degraded == 1 { "" } else { "s" };
        (
            CanaryVerdict::Marginal,
            format!(
                "Canary is marginal with score {}/100 (marginal band {}-{}; {} metric{plural} degraded).",
                format_number(score, 2),
                format_number(normalized.marginal_threshold, 2),
                format_number(normalized.pass_threshold, 2),
                counts.degraded
            ),
        )
    } else {
        let plural = if counts.degraded == 1 { "" } else { "s" };
        (
            CanaryVerdict::Fail,
            format!(
                "Canary failed with score {}/100 (below marginal threshold {}; {} metric{plural} degraded).",
                format_number(score, 2),
                format_number(normalized.marginal_threshold, 2),
                counts.degraded
            ),
        )
    };

    CanaryAnalysisResult {
        verdict,
        score,
        raw_score,
        pass_threshold: normalized.pass_threshold,
        marginal_threshold: normalized.marginal_threshold,
        critical_failures,
        insufficient_critical_metrics,
        counts,
        metrics: evaluations,
        summary,
    }
}
