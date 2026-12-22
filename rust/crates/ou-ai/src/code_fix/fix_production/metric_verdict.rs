//! Whether a merged AI metric fix resolved its metric problem in production (Node's
//! `MetricFixVerdict`): the pure decisions behind the MetricHealth check, so every threshold is
//! pinned by tests.
//!
//! It covers every Metrics lane insight type and `MetricDrift`:
//!
//! - HighCardinalityAttribute: an attribute's distinct values over equal 24-hour windows (the
//!   day before the merge against the latest day since the deploy). Verified once they fall by
//!   at least half - to none when the attribute is gone - while the metric still sends data
//!   points; Regressed when they did not fall at all.
//! - HighCardinalityName: the distinct metric names matching the id-collapsed pattern over
//!   equal 24-hour windows. Verified once they fall by at least half while the service still
//!   sends metrics; Regressed when they did not fall.
//! - HistogramBuckets: whether a histogram's observations no longer pile into its smallest or
//!   largest bucket, or now have buckets at all. Verified once it has explicit buckets, at most
//!   70% in an extreme one and - if it had buckets before - 20 points fewer there; Regressed
//!   while it still has no buckets, or no fewer there.
//! - MissingMetrics / MissingRequestMetrics: whether the service sends metrics (request metrics)
//!   once it handles enough spans. Verified once any arrive after a day; Regressed when enough
//!   spans arrive and none.
//! - MetricDrift: the metric's mean since the deploy against the drifted mean and the healthy
//!   mean before it. Verified once half the drift is recovered; Regressed when none is.

use chrono::{DateTime, Utc};
use ou_data_classifier::js::number_to_string;
use serde::{Deserialize, Serialize};

use super::check::FixProductionStatus;
use super::verdict::{
    capitalize, describe_duration, fit_verdict, format_count, js_round, js_to_fixed, quote_name,
    watched_milliseconds, FixProductionVerdict, FIX_PRODUCTION_THRESHOLDS, HOUR_IN_MS,
};
use crate::insight_scan::metric_insight::{histogram_value_count, MetricShapeReading};

/// What a metric fix is watched for (`MetricHealthFixKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub enum MetricHealthFixKind {
    HighCardinalityAttribute,
    HighCardinalityName,
    HistogramBuckets,
    MissingMetrics,
    MissingRequestMetrics,
    MetricDrift,
}

impl MetricHealthFixKind {
    /// The kind a stored value names, or none.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "HighCardinalityAttribute" => Some(Self::HighCardinalityAttribute),
            "HighCardinalityName" => Some(Self::HighCardinalityName),
            "HistogramBuckets" => Some(Self::HistogramBuckets),
            "MissingMetrics" => Some(Self::MissingMetrics),
            "MissingRequestMetrics" => Some(Self::MissingRequestMetrics),
            "MetricDrift" => Some(Self::MetricDrift),
            _ => None,
        }
    }

    /// Whether it compares distinct counts over equal windows (`isCardinalityKind`).
    pub fn is_cardinality(self) -> bool {
        matches!(
            self,
            Self::HighCardinalityAttribute | Self::HighCardinalityName
        )
    }
}

/// The MetricHealth check's thresholds (`METRIC_FIX_THRESHOLDS`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MetricFixThresholds {
    pub rollout_grace_minutes: i64,
    pub min_watch_hours: i64,
    pub max_watch_days: i64,
    /// The equal windows, in hours, the cardinality checks compare.
    pub cardinality_window_hours: i64,
    pub baseline_days: i64,
    pub min_data_points: f64,
    pub min_histogram_values: f64,
    pub min_service_spans: f64,
    pub min_drift_samples: f64,
    /// The least fall in distinct values or names (0.5 is half).
    pub min_cardinality_reduction: f64,
    /// The most share (0-100) in an extreme bucket of a healthy histogram.
    pub max_healthy_bucket_share: f64,
    /// The least fall, in points, of a histogram that had buckets.
    pub min_bucket_share_drop: f64,
    /// The least recovery toward the healthy mean (0.5 is half the way back).
    pub min_drift_recovery: f64,
}

/// The thresholds of a metric fix.
pub const METRIC_FIX_THRESHOLDS: MetricFixThresholds = MetricFixThresholds {
    rollout_grace_minutes: FIX_PRODUCTION_THRESHOLDS.rollout_grace_minutes,
    min_watch_hours: 24,
    max_watch_days: 7,
    cardinality_window_hours: 24,
    baseline_days: 7,
    min_data_points: 100.0,
    min_histogram_values: 100.0,
    min_service_spans: 100.0,
    min_drift_samples: 10.0,
    min_cardinality_reduction: 0.5,
    max_healthy_bucket_share: 70.0,
    min_bucket_share_drop: 20.0,
    min_drift_recovery: 0.5,
};

/// What one window measured for a metric check (`MetricMeasure`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct MetricMeasure {
    pub value: f64,
    pub sample_count: f64,
    /// HistogramBuckets only: whether the histogram has no explicit bounds; none for the
    /// other kinds and for a histogram not read.
    pub has_no_buckets: Option<bool>,
}

impl MetricMeasure {
    /// A measure of a value over its samples.
    pub fn of(value: f64, sample_count: f64) -> Self {
        Self {
            value,
            sample_count,
            has_no_buckets: None,
        }
    }

    fn has_no_buckets(&self) -> bool {
        self.has_no_buckets == Some(true)
    }
}

/// A histogram's worst extreme-bucket share (0-100) and its observations
/// (`measureHistogramShape`): its smallest bucket is the first whose bound is above 0, as the
/// Metrics lane reads it, its largest the +Inf one, and the larger of their shares is kept, so
/// buckets corrected too far do not pass.
pub fn measure_histogram_shape(shape: Option<&MetricShapeReading>) -> MetricMeasure {
    let nothing = MetricMeasure::of(0.0, 0.0);
    let Some(shape) = shape.filter(|shape| shape.point_type == "Histogram") else {
        return nothing;
    };
    let value_count = histogram_value_count(shape);
    if value_count <= 0.0 {
        return nothing;
    }
    let bounds = &shape.bounds;
    let counts = &shape.bucket_counts;
    if bounds.is_empty() {
        return MetricMeasure {
            value: 100.0,
            sample_count: value_count,
            has_no_buckets: Some(true),
        };
    }
    let is_valid = bounds
        .iter()
        .enumerate()
        .all(|(index, bound)| bound.is_finite() && (index == 0 || *bound > bounds[index - 1]))
        && counts.len() == bounds.len() + 1
        && counts
            .iter()
            .all(|count| count.is_finite() && *count >= 0.0);
    if !is_valid {
        return nothing;
    }
    let total: f64 = counts.iter().sum();
    if total <= 0.0 {
        return nothing;
    }
    let smallest = bounds
        .iter()
        .position(|bound| *bound > 0.0)
        .unwrap_or(bounds.len() - 1);
    let smallest_share = counts.get(smallest).copied().unwrap_or(0.0) / total * 100.0;
    let largest_share = counts.get(bounds.len()).copied().unwrap_or(0.0) / total * 100.0;
    MetricMeasure {
        value: js_round(smallest_share.max(largest_share) * 10.0) / 10.0,
        sample_count: value_count,
        has_no_buckets: Some(false),
    }
}

/// What a summary calls the check's subject (`describeMetricSubject`).
pub fn describe_metric_subject(
    kind: MetricHealthFixKind,
    metric_name: Option<&str>,
    attribute_key: Option<&str>,
    name_pattern: Option<&str>,
    service_name: Option<&str>,
) -> String {
    let named = |value: Option<&str>| value.filter(|value| !value.is_empty()).map(quote_name);
    match kind {
        MetricHealthFixKind::HighCardinalityAttribute => {
            match (named(attribute_key), named(metric_name)) {
                (Some(key), Some(metric)) => format!("attribute {key} on metric {metric}"),
                (_, Some(metric)) => format!("metric {metric}"),
                (_, None) => "the high-cardinality attribute".to_string(),
            }
        }
        MetricHealthFixKind::HighCardinalityName => named(name_pattern).map_or_else(
            || "the high-cardinality metric names".to_string(),
            |pattern| format!("metric names matching {pattern}"),
        ),
        MetricHealthFixKind::HistogramBuckets => named(metric_name).map_or_else(
            || "the histogram's buckets".to_string(),
            |metric| format!("histogram {metric}"),
        ),
        MetricHealthFixKind::MissingMetrics => named(service_name).map_or_else(
            || "the service's metrics".to_string(),
            |service| format!("metrics from {service}"),
        ),
        MetricHealthFixKind::MissingRequestMetrics => named(service_name).map_or_else(
            || "the service's request metrics".to_string(),
            |service| format!("request metrics from {service}"),
        ),
        MetricHealthFixKind::MetricDrift => named(metric_name).map_or_else(
            || "the drifted metric".to_string(),
            |metric| format!("metric {metric}"),
        ),
    }
}

/// A mean as a summary says it: whole counts from 100 on, else to two places
/// (`formatNumber`).
fn format_number(value: f64) -> String {
    if !value.is_finite() {
        return "0".to_string();
    }
    if value.abs() >= 100.0 {
        return format_count(value);
    }
    number_to_string(js_to_fixed(value, 2).parse::<f64>().unwrap_or(0.0))
}

/// "0%", "3.5%", "42%" (`formatPercent`).
fn format_percent(percent: f64) -> String {
    if !percent.is_finite() || percent <= 0.0 {
        return "0%".to_string();
    }
    if percent < 10.0 {
        return format!("{}%", js_to_fixed(percent, 1));
    }
    format!("{}%", number_to_string(js_round(percent)))
}

fn verdict(status: FixProductionStatus, summary: String) -> FixProductionVerdict {
    fit_verdict(FixProductionVerdict::new(status, &summary))
}

/// A baseline too thin to compare with: Unverifiable at once, before any deploy
/// (`decideMetricBaseline`).
pub fn decide_metric_baseline(
    kind: MetricHealthFixKind,
    baseline: MetricMeasure,
    target_value: Option<f64>,
    subject_label: &str,
) -> Option<FixProductionVerdict> {
    let thresholds = METRIC_FIX_THRESHOLDS;
    let unverifiable = |summary: String| Some(verdict(FixProductionStatus::Unverifiable, summary));
    match kind {
        MetricHealthFixKind::HighCardinalityAttribute => {
            if baseline.value > 0.0 && baseline.sample_count >= thresholds.min_data_points {
                return None;
            }
            unverifiable(format!(
                "{} had {} distinct values across {} data points before the fix merged: too little baseline data to compare against.",
                capitalize(subject_label),
                format_count(baseline.value),
                format_count(baseline.sample_count)
            ))
        }
        MetricHealthFixKind::HighCardinalityName => {
            if baseline.value > 1.0 && baseline.sample_count >= thresholds.min_data_points {
                return None;
            }
            unverifiable(format!(
                "{} had {} distinct names across {} data points before the fix merged: too little baseline data to compare against.",
                capitalize(subject_label),
                format_count(baseline.value),
                format_count(baseline.sample_count)
            ))
        }
        MetricHealthFixKind::HistogramBuckets => {
            if baseline.sample_count >= thresholds.min_histogram_values
                && (baseline.has_no_buckets()
                    || baseline.value > thresholds.max_healthy_bucket_share)
            {
                return None;
            }
            unverifiable(format!(
                "{} did not show a clear bucket problem before the fix merged ({} observations, {} in an extreme bucket), so it cannot be verified.",
                capitalize(subject_label),
                format_count(baseline.sample_count),
                format_percent(baseline.value)
            ))
        }
        MetricHealthFixKind::MissingMetrics | MetricHealthFixKind::MissingRequestMetrics => {
            if baseline.sample_count >= thresholds.min_service_spans {
                return None;
            }
            unverifiable(format!(
                "The service recorded only {} spans before the fix merged: too little traffic to verify {subject_label}.",
                format_count(baseline.sample_count)
            ))
        }
        MetricHealthFixKind::MetricDrift => {
            let drift = match target_value {
                Some(target) if target.is_finite() && baseline.value.is_finite() => {
                    (baseline.value - target).abs()
                }
                _ => 0.0,
            };
            if drift > 0.0 && baseline.sample_count >= thresholds.min_drift_samples {
                return None;
            }
            unverifiable(format!(
                "{} had insufficient baseline drift data ({} samples) before the fix merged to verify recovery.",
                capitalize(subject_label),
                format_count(baseline.sample_count)
            ))
        }
    }
}

/// What a deployed metric fix's verdict is decided on (`decideMetricVerdict`'s input).
#[derive(Debug, Clone, Copy)]
pub struct MetricVerdictInput<'a> {
    pub kind: MetricHealthFixKind,
    pub deployed_at: DateTime<Utc>,
    pub now: DateTime<Utc>,
    pub baseline: MetricMeasure,
    pub target_value: Option<f64>,
    /// None until the deployed fix has run a day.
    pub since_deploy: Option<MetricMeasure>,
    pub deploy_label: &'a str,
    pub subject_label: &'a str,
}

/// A deployed metric fix, measured (`decideMetricVerdict`): Watching for its first day (or
/// while too little arrives); then Verified, Regressed, or Unverifiable once the week is over.
pub fn decide_metric_verdict(input: &MetricVerdictInput<'_>) -> FixProductionVerdict {
    let thresholds = METRIC_FIX_THRESHOLDS;
    let watched = watched_milliseconds(
        input.deployed_at,
        input.now,
        thresholds.rollout_grace_minutes,
    );
    let watched_hours = watched as f64 / HOUR_IN_MS as f64;
    let is_over = watched_hours >= (thresholds.max_watch_days * 24) as f64;
    let subject = input.subject_label;
    let watching = |reason: &str| {
        verdict(
            FixProductionStatus::Watching,
            format!(
                "{} shipped the fix; watching {subject} ({reason}).",
                capitalize(input.deploy_label)
            ),
        )
    };
    let since = match input.since_deploy {
        Some(since) if watched_hours >= thresholds.min_watch_hours as f64 => since,
        _ => return watching("it is compared again once the fix has run for a day"),
    };
    let since_words = format!(
        "in the {} since {} shipped the fix",
        describe_duration(watched),
        input.deploy_label
    );
    let baseline = input.baseline;
    let subject_capitalized = capitalize(subject);
    match input.kind {
        MetricHealthFixKind::HighCardinalityAttribute
        | MetricHealthFixKind::HighCardinalityName => {
            let noun = if input.kind == MetricHealthFixKind::HighCardinalityAttribute {
                "distinct values"
            } else {
                "distinct names"
            };
            if since.sample_count < thresholds.min_data_points {
                if is_over {
                    return verdict(
                        FixProductionStatus::Unverifiable,
                        format!(
                            "Only {} data points arrived {since_words}: too few to check {subject}.",
                            format_count(since.sample_count)
                        ),
                    );
                }
                return watching("not enough metric data points have arrived yet");
            }
            let safe_since = if since.value.is_finite() {
                since.value.max(0.0)
            } else {
                baseline.value
            };
            let ratio = if baseline.value > 0.0 {
                safe_since / baseline.value
            } else {
                1.0
            };
            if ratio <= 1.0 - thresholds.min_cardinality_reduction {
                return verdict(
                    FixProductionStatus::Verified,
                    format!(
                        "{subject_capitalized} fell from {} to {} {noun} {since_words}.",
                        format_count(baseline.value),
                        format_count(safe_since)
                    ),
                );
            }
            if ratio >= 1.0 {
                return verdict(
                    FixProductionStatus::Regressed,
                    format!(
                        "{subject_capitalized} still had {} {noun} {since_words}, against {} before the fix merged.",
                        format_count(safe_since),
                        format_count(baseline.value)
                    ),
                );
            }
            if is_over {
                return verdict(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "{subject_capitalized} fell from {} to {} {noun} {since_words}: {}% lower, too little to confirm the cardinality fix.",
                        format_count(baseline.value),
                        format_count(safe_since),
                        number_to_string(js_round((1.0 - ratio) * 100.0))
                    ),
                );
            }
            watching(&format!(
                "cardinality is lower since, but not yet by {}%",
                number_to_string(js_round(thresholds.min_cardinality_reduction * 100.0))
            ))
        }
        MetricHealthFixKind::HistogramBuckets => {
            if since.sample_count < thresholds.min_histogram_values {
                if is_over {
                    return verdict(
                        FixProductionStatus::Unverifiable,
                        format!(
                            "{subject_capitalized} recorded {} observations {since_words}: too few to check its buckets.",
                            format_count(since.sample_count)
                        ),
                    );
                }
                return watching("not enough histogram observations yet to compare");
            }
            if since.has_no_buckets() {
                return verdict(
                    FixProductionStatus::Regressed,
                    format!(
                        "{subject_capitalized} still has no explicit bucket bounds {since_words}."
                    ),
                );
            }
            let drop = baseline.value - since.value;
            if since.value <= thresholds.max_healthy_bucket_share
                && (baseline.has_no_buckets() || drop >= thresholds.min_bucket_share_drop)
            {
                let summary = if baseline.has_no_buckets() {
                    format!(
                        "{subject_capitalized} now reports explicit buckets with at most {} in an extreme bucket {since_words}.",
                        format_percent(since.value)
                    )
                } else {
                    format!(
                        "{subject_capitalized}'s extreme-bucket share fell from {} to {} {since_words}.",
                        format_percent(baseline.value),
                        format_percent(since.value)
                    )
                };
                return verdict(FixProductionStatus::Verified, summary);
            }
            if since.value >= baseline.value {
                return verdict(
                    FixProductionStatus::Regressed,
                    format!(
                        "{subject_capitalized} still puts {} of observations in an extreme bucket {since_words}, against {} before the fix merged.",
                        format_percent(since.value),
                        format_percent(baseline.value)
                    ),
                );
            }
            if is_over {
                return verdict(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "{subject_capitalized}'s extreme-bucket share moved from {} to {} {since_words}: too small a change to confirm the fix.",
                        format_percent(baseline.value),
                        format_percent(since.value)
                    ),
                );
            }
            watching("bucket distribution improved slightly, still watching")
        }
        MetricHealthFixKind::MissingMetrics | MetricHealthFixKind::MissingRequestMetrics => {
            if since.value > 0.0 {
                return verdict(
                    FixProductionStatus::Verified,
                    format!(
                        "{subject_capitalized} are now arriving ({} data points {since_words}).",
                        format_count(since.value)
                    ),
                );
            }
            if since.sample_count >= thresholds.min_service_spans {
                let missing = if input.kind == MetricHealthFixKind::MissingRequestMetrics {
                    "request metrics"
                } else {
                    "metrics"
                };
                return verdict(
                    FixProductionStatus::Regressed,
                    format!(
                        "The service handled {} spans {since_words} with no {missing} arriving, so the fix did not emit them.",
                        format_count(since.sample_count)
                    ),
                );
            }
            if is_over {
                return verdict(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "The service handled only {} spans {since_words}: too little traffic to confirm {subject}.",
                        format_count(since.sample_count)
                    ),
                );
            }
            watching("waiting for traffic to confirm metrics arrive")
        }
        MetricHealthFixKind::MetricDrift => {
            if since.sample_count < thresholds.min_drift_samples {
                if is_over {
                    return verdict(
                        FixProductionStatus::Unverifiable,
                        format!(
                            "{subject_capitalized} reported {} samples {since_words}: too few to check drift recovery.",
                            format_count(since.sample_count)
                        ),
                    );
                }
                return watching("not enough metric samples yet to check recovery");
            }
            let target = input.target_value.unwrap_or(baseline.value);
            let drift = (baseline.value - target).abs();
            let remaining_drift = (since.value - target).abs();
            let recovery = if drift > 0.0 {
                1.0 - remaining_drift / drift
            } else {
                0.0
            };
            if recovery >= thresholds.min_drift_recovery {
                return verdict(
                    FixProductionStatus::Verified,
                    format!(
                        "{subject_capitalized} recovered from {} to {} (prior baseline {}) {since_words}.",
                        format_number(baseline.value),
                        format_number(since.value),
                        format_number(target)
                    ),
                );
            }
            if recovery <= 0.0 {
                return verdict(
                    FixProductionStatus::Regressed,
                    format!(
                        "{subject_capitalized} remained at {} {since_words}, against {} before merge (prior baseline {}).",
                        format_number(since.value),
                        format_number(baseline.value),
                        format_number(target)
                    ),
                );
            }
            if is_over {
                return verdict(
                    FixProductionStatus::Unverifiable,
                    format!(
                        "{subject_capitalized} moved from {} to {} {since_words}: {}% recovery toward {}, too little to confirm the fix.",
                        format_number(baseline.value),
                        format_number(since.value),
                        number_to_string(js_round(recovery * 100.0)),
                        format_number(target)
                    ),
                );
            }
            watching(&format!(
                "moving back toward {}, not yet by {}%",
                format_number(target),
                number_to_string(js_round(thresholds.min_drift_recovery * 100.0))
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::{Duration, TimeZone};

    fn deployed_at() -> DateTime<Utc> {
        Utc.with_ymd_and_hms(2026, 11, 1, 10, 0, 0)
            .single()
            .unwrap_or_default()
    }

    fn after_grace(hours: i64) -> DateTime<Utc> {
        deployed_at()
            + Duration::minutes(METRIC_FIX_THRESHOLDS.rollout_grace_minutes)
            + Duration::hours(hours)
    }

    fn histogram(bounds: &[f64], bucket_counts: &[f64]) -> MetricShapeReading {
        MetricShapeReading {
            point_type: "Histogram".to_string(),
            temporality: "Delta".to_string(),
            bounds: bounds.to_vec(),
            bucket_counts: bucket_counts.to_vec(),
            count_sum: 1000.0,
            count_max: 100.0,
            min_value: Some(0.002),
            max_value: Some(2.1),
            data_point_count: 50.0,
            overflow_data_point_count: 0.0,
        }
    }

    fn healthy_histogram() -> MetricShapeReading {
        histogram(
            &[0.01, 0.05, 0.1, 0.5, 1.0],
            &[100.0, 300.0, 300.0, 200.0, 80.0, 20.0],
        )
    }

    fn measure(value: f64, sample_count: f64) -> MetricMeasure {
        MetricMeasure::of(value, sample_count)
    }

    fn buckets(value: f64, sample_count: f64, has_no_buckets: bool) -> MetricMeasure {
        MetricMeasure {
            value,
            sample_count,
            has_no_buckets: Some(has_no_buckets),
        }
    }

    fn decide(
        kind: MetricHealthFixKind,
        hours: i64,
        baseline: MetricMeasure,
        target_value: Option<f64>,
        since_deploy: Option<MetricMeasure>,
        deploy_label: &str,
        subject_label: &str,
    ) -> FixProductionVerdict {
        decide_metric_verdict(&MetricVerdictInput {
            kind,
            deployed_at: deployed_at(),
            now: after_grace(hours),
            baseline,
            target_value,
            since_deploy,
            deploy_label,
            subject_label,
        })
    }

    #[test]
    fn the_thresholds_are_nodes() {
        assert_eq!(
            METRIC_FIX_THRESHOLDS,
            MetricFixThresholds {
                rollout_grace_minutes: 10,
                min_watch_hours: 24,
                max_watch_days: 7,
                cardinality_window_hours: 24,
                baseline_days: 7,
                min_data_points: 100.0,
                min_histogram_values: 100.0,
                min_service_spans: 100.0,
                min_drift_samples: 10.0,
                min_cardinality_reduction: 0.5,
                max_healthy_bucket_share: 70.0,
                min_bucket_share_drop: 20.0,
                min_drift_recovery: 0.5,
            }
        );
        for kind in [
            "HighCardinalityAttribute",
            "HighCardinalityName",
            "HistogramBuckets",
            "MissingMetrics",
            "MissingRequestMetrics",
            "MetricDrift",
        ] {
            let parsed = MetricHealthFixKind::parse(kind);
            assert_eq!(
                parsed.map(|kind| serde_json::to_value(kind).ok()),
                Some(Some(serde_json::json!(kind)))
            );
        }
        assert_eq!(MetricHealthFixKind::parse("Latency"), None);
    }

    #[test]
    fn a_histogram_that_is_not_one_or_whose_bounds_do_not_rise_measures_nothing() {
        let mut gauge = healthy_histogram();
        gauge.point_type = "Gauge".to_string();
        assert_eq!(measure_histogram_shape(Some(&gauge)), measure(0.0, 0.0));
        let falling = histogram(&[10.0, 5.0], &[100.0, 300.0, 300.0]);
        assert_eq!(measure_histogram_shape(Some(&falling)), measure(0.0, 0.0));
        assert_eq!(measure_histogram_shape(None), measure(0.0, 0.0));
    }

    #[test]
    fn a_histogram_without_bounds_has_no_buckets_and_all_of_it_in_one() {
        assert_eq!(
            measure_histogram_shape(Some(&histogram(&[], &[]))),
            buckets(100.0, 1000.0, true)
        );
    }

    #[test]
    fn the_worse_of_the_smallest_and_the_largest_buckets_share_is_measured() {
        // 95% in the smallest bucket above 0.
        assert_eq!(
            measure_histogram_shape(Some(&histogram(
                &[0.0, 5.0, 10.0, 100.0],
                &[0.0, 950.0, 30.0, 15.0, 5.0]
            ))),
            buckets(95.0, 1000.0, false)
        );
        // 92% in the +Inf bucket: buckets corrected too far.
        assert_eq!(
            measure_histogram_shape(Some(&histogram(
                &[0.001, 0.005, 0.01],
                &[10.0, 20.0, 50.0, 920.0]
            ))),
            buckets(92.0, 1000.0, false)
        );
        // Healthy: the larger of 10% and 2%.
        assert_eq!(
            measure_histogram_shape(Some(&healthy_histogram())),
            buckets(10.0, 1000.0, false)
        );
    }

    #[test]
    fn every_kinds_subject_is_named() {
        use MetricHealthFixKind as Kind;
        assert_eq!(
            describe_metric_subject(
                Kind::HighCardinalityAttribute,
                Some("http.server.duration"),
                Some("user.id"),
                None,
                None
            ),
            "attribute \"user.id\" on metric \"http.server.duration\""
        );
        assert_eq!(
            describe_metric_subject(
                Kind::HighCardinalityName,
                None,
                None,
                Some("job.{id}.duration"),
                None
            ),
            "metric names matching \"job.{id}.duration\""
        );
        assert_eq!(
            describe_metric_subject(
                Kind::HistogramBuckets,
                Some("db.query.duration"),
                None,
                None,
                None
            ),
            "histogram \"db.query.duration\""
        );
        assert_eq!(
            describe_metric_subject(Kind::MissingMetrics, None, None, None, Some("checkout")),
            "metrics from \"checkout\""
        );
        assert_eq!(
            describe_metric_subject(
                Kind::MissingRequestMetrics,
                None,
                None,
                None,
                Some("checkout")
            ),
            "request metrics from \"checkout\""
        );
        assert_eq!(
            describe_metric_subject(Kind::MetricDrift, Some("jvm.memory.used"), None, None, None),
            "metric \"jvm.memory.used\""
        );
        assert_eq!(
            describe_metric_subject(
                Kind::HighCardinalityAttribute,
                Some("orders.count"),
                None,
                None,
                None
            ),
            "metric \"orders.count\""
        );
        assert_eq!(
            describe_metric_subject(Kind::MissingMetrics, None, None, None, None),
            "the service's metrics"
        );
    }

    #[test]
    fn a_cardinality_baseline_with_too_few_points_or_one_name_is_unverifiable() {
        assert_eq!(
            decide_metric_baseline(
                MetricHealthFixKind::HighCardinalityAttribute,
                measure(2000.0, 50.0),
                None,
                "attribute \"user.id\""
            ),
            Some(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "Attribute \"user.id\" had 2,000 distinct values across 50 data points before the fix merged: too little baseline data to compare against."
            ))
        );
        assert_eq!(
            decide_metric_baseline(
                MetricHealthFixKind::HighCardinalityName,
                measure(1.0, 500.0),
                None,
                "metric names matching \"job.{id}.duration\""
            )
            .map(|verdict| verdict.status),
            Some(FixProductionStatus::Unverifiable)
        );
        assert_eq!(
            decide_metric_baseline(
                MetricHealthFixKind::HighCardinalityAttribute,
                measure(5000.0, 10000.0),
                None,
                "attribute \"user.id\""
            ),
            None
        );
    }

    #[test]
    fn cardinality_down_by_half_verifies_unchanged_regresses_and_a_little_lower_ends_unverifiable()
    {
        let kind = MetricHealthFixKind::HighCardinalityAttribute;
        let subject = "attribute \"user.id\" on metric \"orders.count\"";
        let base = measure(5000.0, 10000.0);
        let early = decide(kind, 10, base, None, None, "version 3.0.0", subject);
        assert_eq!(
            early,
            FixProductionVerdict::new(
                FixProductionStatus::Watching,
                "Version 3.0.0 shipped the fix; watching attribute \"user.id\" on metric \"orders.count\" (it is compared again once the fix has run for a day)."
            )
        );
        let removed = decide(
            kind,
            24,
            base,
            None,
            Some(measure(0.0, 8000.0)),
            "version 3.0.0",
            subject,
        );
        assert_eq!(
            removed,
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "Attribute \"user.id\" on metric \"orders.count\" fell from 5,000 to 0 distinct values in the 24 hours since version 3.0.0 shipped the fix."
            )
        );
        let names = decide(
            MetricHealthFixKind::HighCardinalityName,
            24,
            measure(100.0, 5000.0),
            None,
            Some(measure(10.0, 4000.0)),
            "version 3.0.0",
            "metric names matching \"job.{id}.duration\"",
        );
        assert_eq!(
            names,
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "Metric names matching \"job.{id}.duration\" fell from 100 to 10 distinct names in the 24 hours since version 3.0.0 shipped the fix."
            )
        );
        let regressed = decide(
            kind,
            24,
            base,
            None,
            Some(measure(5200.0, 9000.0)),
            "version 3.0.0",
            subject,
        );
        assert_eq!(
            regressed,
            FixProductionVerdict::new(
                FixProductionStatus::Regressed,
                "Attribute \"user.id\" on metric \"orders.count\" still had 5,200 distinct values in the 24 hours since version 3.0.0 shipped the fix, against 5,000 before the fix merged."
            )
        );
        let marginal = decide(
            kind,
            48,
            base,
            None,
            Some(measure(4000.0, 9000.0)),
            "version 3.0.0",
            subject,
        );
        assert_eq!(
            marginal,
            FixProductionVerdict::new(
                FixProductionStatus::Watching,
                "Version 3.0.0 shipped the fix; watching attribute \"user.id\" on metric \"orders.count\" (cardinality is lower since, but not yet by 50%)."
            )
        );
        let over = decide(
            kind,
            METRIC_FIX_THRESHOLDS.max_watch_days * 24,
            base,
            None,
            Some(measure(4000.0, 9000.0)),
            "version 3.0.0",
            subject,
        );
        assert_eq!(over.status, FixProductionStatus::Unverifiable);
        assert!(
            over.summary
                .ends_with(": 20% lower, too little to confirm the cardinality fix."),
            "{}",
            over.summary
        );
        let thin = decide(
            kind,
            METRIC_FIX_THRESHOLDS.max_watch_days * 24,
            base,
            None,
            Some(measure(0.0, 40.0)),
            "version 3.0.0",
            subject,
        );
        assert_eq!(thin.status, FixProductionStatus::Unverifiable);
        assert!(
            thin.summary
                .starts_with("Only 40 data points arrived in the "),
            "{}",
            thin.summary
        );
    }

    #[test]
    fn a_histogram_with_buckets_now_or_far_fewer_in_its_extremes_verifies() {
        let kind = MetricHealthFixKind::HistogramBuckets;
        let subject = "histogram \"http.server.request.duration\"";
        let fixed_no_buckets = decide(
            kind,
            24,
            buckets(100.0, 2000.0, true),
            None,
            Some(buckets(25.0, 1500.0, false)),
            "version 3.1.0",
            subject,
        );
        assert_eq!(
            fixed_no_buckets,
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "Histogram \"http.server.request.duration\" now reports explicit buckets with at most 25% in an extreme bucket in the 24 hours since version 3.1.0 shipped the fix."
            )
        );
        let fixed_skew = decide(
            kind,
            24,
            buckets(96.0, 2000.0, false),
            None,
            Some(buckets(22.0, 1500.0, false)),
            "version 3.1.0",
            subject,
        );
        assert_eq!(
            fixed_skew,
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "Histogram \"http.server.request.duration\"'s extreme-bucket share fell from 96% to 22% in the 24 hours since version 3.1.0 shipped the fix."
            )
        );
    }

    #[test]
    fn a_histogram_still_without_buckets_or_as_piled_up_regresses() {
        let kind = MetricHealthFixKind::HistogramBuckets;
        let subject = "histogram \"http.server.request.duration\"";
        let still_none = decide(
            kind,
            24,
            buckets(100.0, 2000.0, true),
            None,
            Some(buckets(100.0, 1500.0, true)),
            "version 3.1.0",
            subject,
        );
        assert_eq!(
            still_none,
            FixProductionVerdict::new(
                FixProductionStatus::Regressed,
                "Histogram \"http.server.request.duration\" still has no explicit bucket bounds in the 24 hours since version 3.1.0 shipped the fix."
            )
        );
        let still_skewed = decide(
            kind,
            24,
            buckets(95.0, 2000.0, false),
            None,
            Some(buckets(96.0, 1500.0, false)),
            "version 3.1.0",
            subject,
        );
        assert_eq!(
            still_skewed,
            FixProductionVerdict::new(
                FixProductionStatus::Regressed,
                "Histogram \"http.server.request.duration\" still puts 96% of observations in an extreme bucket in the 24 hours since version 3.1.0 shipped the fix, against 95% before the fix merged."
            )
        );
        assert_eq!(
            decide_metric_baseline(kind, buckets(30.0, 2000.0, false), None, subject),
            Some(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "Histogram \"http.server.request.duration\" did not show a clear bucket problem before the fix merged (2,000 observations, 30% in an extreme bucket), so it cannot be verified."
            ))
        );
        assert_eq!(
            decide_metric_baseline(kind, buckets(100.0, 2000.0, true), None, subject),
            None
        );
    }

    #[test]
    fn missing_metrics_arriving_verify_spans_without_them_regress_and_no_traffic_ends_unverifiable()
    {
        let kind = MetricHealthFixKind::MissingRequestMetrics;
        let subject = "request metrics from \"api\"";
        assert_eq!(
            decide_metric_baseline(kind, measure(0.0, 50.0), None, subject),
            Some(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "The service recorded only 50 spans before the fix merged: too little traffic to verify request metrics from \"api\"."
            ))
        );
        let base = measure(0.0, 5000.0);
        let verified = decide(
            kind,
            24,
            base,
            None,
            Some(measure(420.0, 1200.0)),
            "version 4.0.0",
            subject,
        );
        assert_eq!(
            verified,
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "Request metrics from \"api\" are now arriving (420 data points in the 24 hours since version 4.0.0 shipped the fix)."
            )
        );
        let regressed = decide(
            kind,
            24,
            base,
            None,
            Some(measure(0.0, 500.0)),
            "version 4.0.0",
            subject,
        );
        assert_eq!(
            regressed,
            FixProductionVerdict::new(
                FixProductionStatus::Regressed,
                "The service handled 500 spans in the 24 hours since version 4.0.0 shipped the fix with no request metrics arriving, so the fix did not emit them."
            )
        );
        let unverifiable = decide(
            kind,
            METRIC_FIX_THRESHOLDS.max_watch_days * 24,
            base,
            None,
            Some(measure(0.0, 10.0)),
            "version 4.0.0",
            subject,
        );
        assert_eq!(unverifiable.status, FixProductionStatus::Unverifiable);
        assert!(
            unverifiable
                .summary
                .starts_with("The service handled only 10 spans in the "),
            "{}",
            unverifiable.summary
        );
    }

    #[test]
    fn a_drift_half_recovered_either_way_verifies_and_none_regresses() {
        let kind = MetricHealthFixKind::MetricDrift;
        let subject = "metric \"process.cpu.utilization\"";
        let upward = decide(
            kind,
            24,
            measure(60.0, 500.0),
            Some(20.0),
            Some(measure(35.0, 200.0)),
            "version 5.0.0",
            subject,
        );
        assert_eq!(
            upward,
            FixProductionVerdict::new(
                FixProductionStatus::Verified,
                "Metric \"process.cpu.utilization\" recovered from 60 to 35 (prior baseline 20) in the 24 hours since version 5.0.0 shipped the fix."
            )
        );
        let downward = decide(
            kind,
            24,
            measure(40.0, 500.0),
            Some(100.0),
            Some(measure(75.0, 200.0)),
            "version 5.0.0",
            subject,
        );
        assert_eq!(downward.status, FixProductionStatus::Verified);
        let regressed = decide(
            kind,
            24,
            measure(60.0, 500.0),
            Some(20.0),
            Some(measure(65.0, 200.0)),
            "version 5.0.0",
            subject,
        );
        assert_eq!(
            regressed,
            FixProductionVerdict::new(
                FixProductionStatus::Regressed,
                "Metric \"process.cpu.utilization\" remained at 65 in the 24 hours since version 5.0.0 shipped the fix, against 60 before merge (prior baseline 20)."
            )
        );
        let partial = decide(
            kind,
            METRIC_FIX_THRESHOLDS.max_watch_days * 24,
            measure(60.0, 500.0),
            Some(20.0),
            Some(measure(50.0, 200.0)),
            "version 5.0.0",
            subject,
        );
        assert_eq!(partial.status, FixProductionStatus::Unverifiable);
        assert!(
            partial
                .summary
                .ends_with(": 25% recovery toward 20, too little to confirm the fix."),
            "{}",
            partial.summary
        );
        let moving = decide(
            kind,
            48,
            measure(60.0, 500.0),
            Some(20.0),
            Some(measure(50.0, 200.0)),
            "version 5.0.0",
            subject,
        );
        assert_eq!(
            moving.summary,
            "Version 5.0.0 shipped the fix; watching metric \"process.cpu.utilization\" (moving back toward 20, not yet by 50%)."
        );
    }

    #[test]
    fn a_drift_baseline_needs_a_drift_and_enough_samples() {
        let subject = "metric \"process.cpu.utilization\"";
        assert_eq!(
            decide_metric_baseline(
                MetricHealthFixKind::MetricDrift,
                measure(60.0, 500.0),
                Some(60.0),
                subject
            ),
            Some(FixProductionVerdict::new(
                FixProductionStatus::Unverifiable,
                "Metric \"process.cpu.utilization\" had insufficient baseline drift data (500 samples) before the fix merged to verify recovery."
            ))
        );
        assert!(decide_metric_baseline(
            MetricHealthFixKind::MetricDrift,
            measure(60.0, 5.0),
            Some(20.0),
            subject
        )
        .is_some());
        assert!(decide_metric_baseline(
            MetricHealthFixKind::MetricDrift,
            measure(60.0, 500.0),
            None,
            subject
        )
        .is_some());
        assert_eq!(
            decide_metric_baseline(
                MetricHealthFixKind::MetricDrift,
                measure(60.0, 500.0),
                Some(20.0),
                subject
            ),
            None
        );
    }

    #[test]
    fn means_and_percents_are_said_as_node_says_them() {
        assert_eq!(format_number(0.125), "0.13");
        assert_eq!(format_number(12.5), "12.5");
        assert_eq!(format_number(20.0), "20");
        assert_eq!(format_number(1234.4), "1,234");
        assert_eq!(format_number(f64::NAN), "0");
        assert_eq!(format_percent(0.0), "0%");
        assert_eq!(format_percent(4.25), "4.3%");
        assert_eq!(format_percent(71.6), "72%");
    }
}

#[cfg(test)]
#[path = "metric_verdict_tests.rs"]
mod coverage_tests;
