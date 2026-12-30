use std::collections::HashMap;

use ou_code_host::hosts::types::{
    CodeHostCommitRange, CodeHostCommitSummary, CodeHostPullRequestSummary,
};
use ou_code_host::kind::CodeRepositoryType;
use uuid::Uuid;

use super::*;

#[test]
fn deploy_regression_mod_helpers_cover_repo_wrappers_pr_parsing_and_extraction() {
    let repo = LoadedRepository {
        id: Uuid::new_v4(),
        name: Some("Billing".to_string()),
        organization_name: Some("acme".to_string()),
        repository_name: Some("billing".to_string()),
        main_branch_name: Some("main".to_string()),
        repository_hosted_at: Some("GitHub".to_string()),
        repository_url: Some("https://github.com/acme/billing".to_string()),
        github_app_installation_id: Some("999".to_string()),
        is_production_review_enabled: true,
        production_review_pull_request_content: ProductionReviewPullRequestContent::Review,
        max_open_fix_pull_requests: Some(5),
    };
    assert_eq!(repo.provider(), CodeRepositoryType::GitHub);
    assert_eq!(repo.full_name(), "acme/billing");
    assert_eq!(repo.to_code_tool_repo().id, repo.id);
    assert_eq!(repo.to_code_task_repo().id, repo.id);

    let unnamed = LoadedRepository {
        organization_name: None,
        repository_name: None,
        name: None,
        ..repo
    };
    assert_eq!(unnamed.full_name(), "repository");

    // PR number parsing from raw strings, #/!, GitHub/GitLab/Forgejo URLs, and invalid inputs
    assert_eq!(parse_pull_request_number_from_field(None), None);
    assert_eq!(parse_pull_request_number_from_field(Some("")), None);
    assert_eq!(parse_pull_request_number_from_field(Some("0")), None);
    assert_eq!(parse_pull_request_number_from_field(Some("42")), Some(42));
    assert_eq!(
        parse_pull_request_number_from_field(Some("#108")),
        Some(108)
    );
    assert_eq!(parse_pull_request_number_from_field(Some("!77")), Some(77));
    assert_eq!(
        parse_pull_request_number_from_field(Some("https://github.com/acme/api/pull/512/files")),
        Some(512)
    );
    assert_eq!(
        parse_pull_request_number_from_field(Some(
            "https://gitlab.example.com/acme/api/-/merge_requests/89?tab=diffs"
        )),
        Some(89)
    );
    assert_eq!(
        parse_pull_request_number_from_field(Some(
            "https://code.example.com/acme/api/pulls/33#top"
        )),
        Some(33)
    );
    assert_eq!(
        parse_pull_request_number_from_field(Some("https://github.com/acme/api/pull/007")),
        None
    );

    // Comment marker sanitization & insight URL
    assert_eq!(
        build_deploy_regression_comment_marker("chg--123!@#_ok"),
        "<!-- oneuptime-deploy-regression:chg-123_ok -->"
    );
    let pid = Uuid::new_v4();
    let iid = Uuid::new_v4();
    assert_eq!(
        build_deploy_regression_insight_url(pid, iid, Some("https://app.example.com/dashboard/")),
        format!("https://app.example.com/dashboard/{pid}/ai/insights/{iid}")
    );
    assert!(build_deploy_regression_insight_url(pid, iid, None)
        .starts_with("https://oneuptime.com/dashboard/"));

    // extract_offending_pull_requests: behind/identical -> rollback_or_noop
    let behind = CodeHostCommitRange {
        status: "behind".to_string(),
        total_commits: 0,
        commits: Vec::new(),
        files: Vec::new(),
        is_truncated: false,
    };
    let noop = extract_offending_pull_requests(Some(&behind), None, &HashMap::new(), None, None);
    assert!(noop.is_rollback_or_noop);

    // Single commit + duplicate PR merging metadata + explicit PR + fallback sha
    let c1 = CodeHostCommitSummary {
        sha: "aaaa1111".to_string(),
        message: "fix (#10)".to_string(),
        author_name: "Alice".to_string(),
        author_login: Some("alice".to_string()),
        date: None,
        pull_request_numbers: vec![10, 0],
    };
    let c2 = CodeHostCommitSummary {
        sha: "bbbb2222".to_string(),
        message: "more (#10)".to_string(),
        author_name: String::new(),
        author_login: None,
        date: None,
        pull_request_numbers: vec![10],
    };
    let ahead = CodeHostCommitRange {
        status: "ahead".to_string(),
        total_commits: 2,
        commits: vec![c1.clone(), c1.clone(), c2],
        files: Vec::new(),
        is_truncated: false,
    };
    let mut pr_map = HashMap::new();
    pr_map.insert(
        "aaaa1111".to_string(),
        vec![CodeHostPullRequestSummary {
            number: 10,
            title: String::new(),
            url: String::new(),
            author_login: None,
            merged_at: None,
        }],
    );
    pr_map.insert(
        "bbbb2222".to_string(),
        vec![CodeHostPullRequestSummary {
            number: 10,
            title: "Retry pool".to_string(),
            url: "https://github.com/acme/api/pull/10".to_string(),
            author_login: Some("alice".to_string()),
            merged_at: Some("2026-12-18T00:00:00Z".to_string()),
        }],
    );
    let extracted = extract_offending_pull_requests(Some(&ahead), None, &pr_map, Some(99), None);
    assert!(!extracted.is_rollback_or_noop);
    assert_eq!(extracted.revert_commit_shas, vec!["aaaa1111", "bbbb2222"]);
    assert_eq!(extracted.pull_requests.len(), 2);
    assert_eq!(
        extracted.pull_requests[0].title.as_deref(),
        Some("Retry pool")
    );
    assert_eq!(extracted.pull_requests[0].commit_shas.len(), 2);
    assert_eq!(extracted.pull_requests[1].number, 99);

    // Fallback commit SHA path when commits is empty
    let fb = extract_offending_pull_requests(None, None, &pr_map, None, Some("bbbb2222"));
    assert_eq!(fb.revert_commit_shas, vec!["bbbb2222"]);
    assert_eq!(fb.pull_requests.len(), 1);
    assert_eq!(fb.pull_requests[0].number, 10);

    // Single commit path
    let single = extract_offending_pull_requests(None, Some(&c1), &HashMap::new(), None, None);
    assert_eq!(single.revert_commit_shas, vec!["aaaa1111"]);
    assert_eq!(single.pull_requests.len(), 1);
}
