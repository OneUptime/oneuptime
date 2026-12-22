use chrono::{Duration, Utc};

use super::super::check::FixProductionStatus;
use super::{decide_log_verdict, LogMeasure, LogPatternFixKind, LogVerdictInput};

fn measure(matched_count: f64, total_count: f64) -> LogMeasure {
    LogMeasure {
        matched_count,
        total_count,
    }
}

#[test]
fn decide_log_verdict_covers_noisy_partial_drop_no_trace_low_logs_and_silent_failure_inconclusive()
{
    let now = Utc::now();
    let day_two = now - Duration::hours(48);
    let week_plus = now - Duration::days(8);

    // NoisyPattern: slight drop (< min reduction) while watching vs when watch is over -> Unverifiable
    let noisy_base = measure(600.0, 1000.0);
    let noisy_slight = measure(500.0, 1000.0);
    assert_eq!(
        decide_log_verdict(&LogVerdictInput {
            kind: LogPatternFixKind::NoisyPattern,
            deployed_at: day_two,
            now,
            baseline: noisy_base,
            baseline_hours: Some(168.0),
            since_deploy: Some(noisy_slight),
            deploy_label: "v1.2",
            subject_label: "noisy health log",
        })
        .status,
        FixProductionStatus::Watching
    );
    let noisy_over = decide_log_verdict(&LogVerdictInput {
        kind: LogPatternFixKind::NoisyPattern,
        deployed_at: week_plus,
        now,
        baseline: noisy_base,
        baseline_hours: Some(168.0),
        since_deploy: Some(noisy_slight),
        deploy_label: "v1.2",
        subject_label: "noisy health log",
    });
    assert_eq!(noisy_over.status, FixProductionStatus::Unverifiable);
    assert!(noisy_over.summary.contains("too small a drop"));

    // NoTraceContext: too few logs while watching vs over -> Unverifiable
    let low_logs = measure(2.0, 5.0);
    assert_eq!(
        decide_log_verdict(&LogVerdictInput {
            kind: LogPatternFixKind::NoTraceContext,
            deployed_at: day_two,
            now,
            baseline: measure(0.0, 500.0),
            baseline_hours: Some(168.0),
            since_deploy: Some(low_logs),
            deploy_label: "v1.2",
            subject_label: "trace context",
        })
        .status,
        FixProductionStatus::Watching
    );
    let trace_over = decide_log_verdict(&LogVerdictInput {
        kind: LogPatternFixKind::NoTraceContext,
        deployed_at: week_plus,
        now,
        baseline: measure(0.0, 500.0),
        baseline_hours: Some(168.0),
        since_deploy: Some(low_logs),
        deploy_label: "v1.2",
        subject_label: "trace context",
    });
    assert_eq!(trace_over.status, FixProductionStatus::Unverifiable);
    assert!(trace_over
        .summary
        .contains("too few to check trace context"));

    // SilentFailures: partial logs (<50%) on few failures while watching vs over -> inconclusive Unverifiable
    let partial_fail = measure(1.0, 4.0);
    assert_eq!(
        decide_log_verdict(&LogVerdictInput {
            kind: LogPatternFixKind::SilentFailures,
            deployed_at: day_two,
            now,
            baseline: measure(0.0, 50.0),
            baseline_hours: Some(168.0),
            since_deploy: Some(partial_fail),
            deploy_label: "v1.2",
            subject_label: "POST /checkout",
        })
        .status,
        FixProductionStatus::Watching
    );
    let silent_over = decide_log_verdict(&LogVerdictInput {
        kind: LogPatternFixKind::SilentFailures,
        deployed_at: week_plus,
        now,
        baseline: measure(0.0, 50.0),
        baseline_hours: Some(168.0),
        since_deploy: Some(partial_fail),
        deploy_label: "v1.2",
        subject_label: "POST /checkout",
    });
    assert_eq!(silent_over.status, FixProductionStatus::Unverifiable);
    assert!(silent_over.summary.contains("inconclusive"));
}
