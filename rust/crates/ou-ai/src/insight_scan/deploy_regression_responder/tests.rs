use super::compose::*;
use super::*;
use crate::production_review::report::ProductionReviewPosting;
use ou_code_host::hosts::types::CodeHostCommitRange;
use std::collections::HashMap;

fn sample_evidence() -> DeployRegressionEvidence {
    DeployRegressionEvidence {
        change_id: "chg-1234--unsafe!".to_string(),
        change_time: "2026-04-01T10:00:00.000Z".to_string(),
        change_title: "Deploy checkout v2.4".to_string(),
        version: Some("v2.4".to_string()),
        previous_version: Some("v2.3".to_string()),
        commit_sha: Some("abcdef1234567890abcdef1234567890abcdef12".to_string()),
        environment: Some("production".to_string()),
        reasons: vec!["Error rate jumped from 0.2% to 12.5%".to_string()],
        before: DeployRegressionWindowEvidence {
            span_count: 1000,
            error_span_count: 2,
            p99_ms: 120.0,
            exception_count: 1,
            duration_minutes: 30,
        },
        after: DeployRegressionWindowEvidence {
            span_count: 1000,
            error_span_count: 125,
            p99_ms: 480.0,
            exception_count: 42,
            duration_minutes: 30,
        },
        new_exception_types: vec![DeployRegressionNewExceptionEvidence {
            exception_type: "TypeError".to_string(),
            occurrence_count: 42,
        }],
        response: None,
    }
}

#[test]
fn parses_pull_request_numbers_from_fields_and_urls() {
    assert_eq!(parse_pull_request_number_from_field(Some("42")), Some(42));
    assert_eq!(
        parse_pull_request_number_from_field(Some("#123")),
        Some(123)
    );
    assert_eq!(parse_pull_request_number_from_field(Some("!99")), Some(99));
    assert_eq!(
        parse_pull_request_number_from_field(Some("https://github.com/acme/api/pull/77")),
        Some(77)
    );
    assert_eq!(
        parse_pull_request_number_from_field(Some(
            "https://gitlab.example.com/team/api/-/merge_requests/314/diffs"
        )),
        Some(314)
    );
    assert_eq!(parse_pull_request_number_from_field(Some("0")), None);
    assert_eq!(parse_pull_request_number_from_field(Some("not-a-pr")), None);
}

#[test]
fn public_repo_link_comment_leaks_zero_telemetry() {
    let ev = sample_evidence();
    let comment = compose_deploy_regression_comment(&DeployRegressionCommentInput {
        evidence: &ev,
        service_name: Some("secret-billing-service"),
        insight_url: "https://oneuptime.com/dashboard/p/ai/insights/i",
        product_name: "OneUptime",
        posting: ProductionReviewPosting::Link,
        pull_request_term: "pull request",
        commit_sha: ev.commit_sha.as_deref(),
        rollback_proposal: None,
        revert_proposal: None,
        is_public_repository: Some(true),
    });
    assert!(comment.contains("<!-- oneuptime-deploy-regression:chg-1234-unsafe -->"));
    assert!(
        comment.contains("Production telemetry is not posted on public repositories by default.")
    );
    assert!(!comment.contains("secret-billing-service"));
    assert!(!comment.contains("TypeError"));
    assert!(!comment.contains("12.5%"));
}

#[test]
fn private_repo_review_comment_includes_aggregate_metrics_and_remediation() {
    let ev = sample_evidence();
    let rb = RollbackProposalEvidence {
        status: "Proposed".to_string(),
        suggestion_id: Some("sug-1".to_string()),
        ai_run_id: Some("run-1".to_string()),
        kubernetes_cluster_id: None,
        kubernetes_cluster_name: None,
        namespace: Some("prod".to_string()),
        deployment_name: Some("checkout".to_string()),
        command: Some("kubectl rollout undo deployment/checkout -n prod".to_string()),
        git_ops_warning: Some("Managed by Argo CD".to_string()),
        reason: None,
    };
    let comment = compose_deploy_regression_comment(&DeployRegressionCommentInput {
        evidence: &ev,
        service_name: Some("checkout"),
        insight_url: "https://oneuptime.com/dashboard/p/ai/insights/i",
        product_name: "OneUptime",
        posting: ProductionReviewPosting::Review,
        pull_request_term: "pull request",
        commit_sha: ev.commit_sha.as_deref(),
        rollback_proposal: Some(&rb),
        revert_proposal: None,
        is_public_repository: Some(false),
    });
    assert!(comment.contains("**checkout** regressed after deploy"));
    assert!(comment.contains("| Error rate |"));
    assert!(comment.contains("`TypeError` (42)"));
    assert!(comment.contains("kubectl rollout undo deployment/checkout -n prod"));
    assert!(comment.contains("GitOps note: Managed by Argo CD"));
}

#[test]
fn behind_or_identical_compare_range_is_rollback_or_noop() {
    let range = CodeHostCommitRange {
        status: "behind".to_string(),
        total_commits: 0,
        commits: Vec::new(),
        files: Vec::new(),
        is_truncated: false,
    };
    let extracted = extract_offending_pull_requests(
        Some(&range),
        None,
        &HashMap::new(),
        Some(42),
        Some("deadbeef"),
    );
    assert!(extracted.is_rollback_or_noop);
    assert!(extracted.pull_requests.is_empty());
    assert!(extracted.revert_commit_shas.is_empty());
}
