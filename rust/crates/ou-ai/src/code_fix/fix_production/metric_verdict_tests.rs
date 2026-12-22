use chrono::{Duration, Utc};

use super::super::check::FixProductionStatus;
use super::{decide_metric_verdict, MetricHealthFixKind, MetricMeasure, MetricVerdictInput};

#[test]
fn decide_metric_verdict_covers_histogram_missing_metrics_and_drift_branches() {
    let now = Utc::now();
    let day_two = now - Duration::hours(48);
    let week_plus = now - Duration::days(8);

    // HistogramBuckets: insufficient samples (watching vs over), no buckets (regressed),
    // improved slightly (watching vs over), still >= baseline (regressed), verified from no buckets.
    let hist_base = MetricMeasure {
        value: 85.0,
        sample_count: 500.0,
        has_no_buckets: Some(false),
    };
    let low_samples = MetricMeasure {
        value: 40.0,
        sample_count: 10.0,
        has_no_buckets: Some(false),
    };
    assert_eq!(
        decide_metric_verdict(&MetricVerdictInput {
            kind: MetricHealthFixKind::HistogramBuckets,
            deployed_at: day_two,
            now,
            baseline: hist_base,
            target_value: None,
            since_deploy: Some(low_samples),
            deploy_label: "v2",
            subject_label: "http.latency",
        })
        .status,
        FixProductionStatus::Watching
    );
    assert_eq!(
        decide_metric_verdict(&MetricVerdictInput {
            kind: MetricHealthFixKind::HistogramBuckets,
            deployed_at: week_plus,
            now,
            baseline: hist_base,
            target_value: None,
            since_deploy: Some(low_samples),
            deploy_label: "v2",
            subject_label: "http.latency",
        })
        .status,
        FixProductionStatus::Unverifiable
    );

    let slight_drop = MetricMeasure {
        value: 80.0,
        sample_count: 300.0,
        has_no_buckets: Some(false),
    };
    assert_eq!(
        decide_metric_verdict(&MetricVerdictInput {
            kind: MetricHealthFixKind::HistogramBuckets,
            deployed_at: day_two,
            now,
            baseline: hist_base,
            target_value: None,
            since_deploy: Some(slight_drop),
            deploy_label: "v2",
            subject_label: "http.latency",
        })
        .status,
        FixProductionStatus::Watching
    );
    assert_eq!(
        decide_metric_verdict(&MetricVerdictInput {
            kind: MetricHealthFixKind::HistogramBuckets,
            deployed_at: week_plus,
            now,
            baseline: hist_base,
            target_value: None,
            since_deploy: Some(slight_drop),
            deploy_label: "v2",
            subject_label: "http.latency",
        })
        .status,
        FixProductionStatus::Unverifiable
    );

    // MissingMetrics / MissingRequestMetrics: watching vs over -> Unverifiable, regressed with spans, verified
    let zero_low_spans = MetricMeasure::of(0.0, 20.0);
    assert_eq!(
        decide_metric_verdict(&MetricVerdictInput {
            kind: MetricHealthFixKind::MissingMetrics,
            deployed_at: day_two,
            now,
            baseline: MetricMeasure::of(0.0, 500.0),
            target_value: None,
            since_deploy: Some(zero_low_spans),
            deploy_label: "v2",
            subject_label: "metrics",
        })
        .status,
        FixProductionStatus::Watching
    );
    assert_eq!(
        decide_metric_verdict(&MetricVerdictInput {
            kind: MetricHealthFixKind::MissingRequestMetrics,
            deployed_at: week_plus,
            now,
            baseline: MetricMeasure::of(0.0, 500.0),
            target_value: None,
            since_deploy: Some(zero_low_spans),
            deploy_label: "v2",
            subject_label: "request metrics",
        })
        .status,
        FixProductionStatus::Unverifiable
    );
    assert_eq!(
        decide_metric_verdict(&MetricVerdictInput {
            kind: MetricHealthFixKind::MissingRequestMetrics,
            deployed_at: day_two,
            now,
            baseline: MetricMeasure::of(0.0, 500.0),
            target_value: None,
            since_deploy: Some(MetricMeasure::of(0.0, 200.0)),
            deploy_label: "v2",
            subject_label: "request metrics",
        })
        .status,
        FixProductionStatus::Regressed
    );

    // MetricDrift: too few samples watching vs over
    assert_eq!(
        decide_metric_verdict(&MetricVerdictInput {
            kind: MetricHealthFixKind::MetricDrift,
            deployed_at: day_two,
            now,
            baseline: MetricMeasure::of(90.0, 50.0),
            target_value: Some(50.0),
            since_deploy: Some(MetricMeasure::of(55.0, 3.0)),
            deploy_label: "v2",
            subject_label: "cpu.usage",
        })
        .status,
        FixProductionStatus::Watching
    );
    assert_eq!(
        decide_metric_verdict(&MetricVerdictInput {
            kind: MetricHealthFixKind::MetricDrift,
            deployed_at: week_plus,
            now,
            baseline: MetricMeasure::of(90.0, 50.0),
            target_value: Some(50.0),
            since_deploy: Some(MetricMeasure::of(55.0, 3.0)),
            deploy_label: "v2",
            subject_label: "cpu.usage",
        })
        .status,
        FixProductionStatus::Unverifiable
    );
}
