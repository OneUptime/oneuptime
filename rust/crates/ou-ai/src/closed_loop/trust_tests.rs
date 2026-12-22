use chrono::{Duration, Utc};
use ou_code_host::task_type::CodeFixTaskType;

use super::*;

#[test]
fn lane_labels_demotion_cooldown_and_trust_evaluation_cover_all_variants() {
    for task_type in [
        CodeFixTaskType::FixException,
        CodeFixTaskType::FixSensitiveDataInTelemetry,
        CodeFixTaskType::ImproveExceptionHandling,
        CodeFixTaskType::WriteRegressionTest,
        CodeFixTaskType::FixPerformance,
        CodeFixTaskType::FixFromIncident,
        CodeFixTaskType::GitHubIssueFix,
        CodeFixTaskType::GitHubPullRequestRevision,
        CodeFixTaskType::GitHubPullRequestReview,
        CodeFixTaskType::GitHubPullRequestProductionReview,
        CodeFixTaskType::CodeRequest,
        CodeFixTaskType::FixInfrastructureCode,
        CodeFixTaskType::FixRumUx,
        CodeFixTaskType::FixCostOptimization,
        CodeFixTaskType::FixLlmQuality,
    ] {
        assert!(!lane_label(task_type).is_empty());
        assert_eq!(parse_task_type(task_type.as_str()), Some(task_type));
    }
    assert_eq!(parse_task_type("UnknownTaskType"), None);

    let now = Utc::now();
    let demotion = AutonomyDemotion {
        project_id: "p1".to_string(),
        code_repository_id: "r1".to_string(),
        task_type: CodeFixTaskType::FixException,
        demoted_at: iso(now - Duration::hours(2)),
        reason: "PR #99 regressed in production".to_string(),
        regressed_pull_request_number: Some(99),
    };
    assert!(demotion.demoted_at_time().is_some());

    let eval = score(
        "p1",
        "r1",
        CodeFixTaskType::FixException,
        &[],
        Some(&demotion),
        &AutonomyTrustThresholds::looking_back(30),
        now,
    );
    assert!(eval.is_demoted);
    let card = lane_summary(&eval, true, None, true);
    assert!(card.is_object());
}
