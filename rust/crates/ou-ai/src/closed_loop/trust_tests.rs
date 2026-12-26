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

/// Whoever may manage the lanes holds one that earned no level as any other, and lets go of it
/// whatever it earned since, also after a regression.
#[test]
fn a_lane_is_held_and_let_go_of_whatever_it_earned() {
    let now = Utc::now();
    let demotion = AutonomyDemotion {
        project_id: "p1".to_string(),
        code_repository_id: "r1".to_string(),
        task_type: CodeFixTaskType::FixPerformance,
        demoted_at: iso(now - Duration::hours(2)),
        reason: "PR #99 regressed in production".to_string(),
        regressed_pull_request_number: Some(99),
    };
    for demotion in [None, Some(&demotion)] {
        let evaluation = score(
            "p1",
            "r1",
            CodeFixTaskType::FixPerformance,
            &[],
            demotion,
            &AutonomyTrustThresholds::default(),
            now,
        );
        for (held, can_tighten, can_loosen) in [
            (None, true, false),
            (Some(AutonomyTrustLevel::Manual), false, true),
            (Some(AutonomyTrustLevel::AutoPullRequest), true, true),
        ] {
            let lane = lane_summary(&evaluation, false, held, true);
            assert_eq!(lane["activeLevel"], json!(0));
            assert_eq!(
                lane["heldLevel"],
                json!(held.map(AutonomyTrustLevel::value))
            );
            assert_eq!(lane["canTighten"], json!(can_tighten), "{held:?}");
            assert_eq!(lane["canLoosen"], json!(can_loosen), "{held:?}");

            let lane = lane_summary(&evaluation, false, held, false);
            assert_eq!(lane["canTighten"], json!(false));
            assert_eq!(lane["canLoosen"], json!(false));
        }
    }
}
