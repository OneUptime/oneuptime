//! Deploy Regression Responder (Node's `Utils/AI/SRE/Insights/DeployRegressionResponder.ts`).
//!
//! Connects deterministic `DeployRegression` insights to immediate remediation
//! options without an LLM in the decision loop:
//!
//!   1. Resolve offending pull (or merge) request(s) from the deploy's
//!      `commitSha` and the service's previous deploy `commitSha` via
//!      [`crate::code_host_commits::CodeHostCommits`].
//!   2. When the deploy corresponds to a Kubernetes rollout, propose a
//!      deterministic human-approved `kubectl rollout undo` action via
//!      [`super::change_rollback::propose_kubernetes_rollback`] (`Suggest` mode,
//!      never auto-executed). Otherwise build a deterministic Git revert PR
//!      proposal for one-click creation, and when `Project.enableInsightFixTasks`
//!      is `true`, queue the revert PR `CodeRequest` run automatically under
//!      open-PR cap, `CodeTaskGate`, and dedupe checks.
//!   3. When `CodeRepository.isProductionReviewEnabled` is `true`, post a
//!      structured production-regression alert comment on each offending PR,
//!      obeying `ProductionReview`'s public-repository privacy contract
//!      (link-only on public or unknown-visibility repositories unless
//!      explicitly configured to `ReviewEvenIfPublic`, and strictly aggregate
//!      telemetry).
//!   4. Handle human one-click `POST /api/ai-insight/deploy-regression-revert`
//!      with full repository permissions, `CodeTaskGate`, hidden-task privacy
//!      check, idempotent dedupe, and `ActionRequired -> FixOpened` transition.

mod compose;
#[cfg(test)]
#[path = "mod_coverage_tests.rs"]
mod coverage_tests;
mod respond;
#[cfg(test)]
mod tests;

pub use compose::*;
pub use respond::*;

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use ou_code_host::hosts::types::{
    CodeHostCommitRange, CodeHostCommitSummary, CodeHostPullRequestSummary,
};
use ou_code_host::kind::CodeRepositoryType;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use uuid::Uuid;

use crate::change_code::CodeToolRepository;
use crate::code_task::access::Repository as CodeTaskRepository;
use crate::production_review::report::{
    ProductionReviewPosting, ProductionReviewPullRequestContent,
};
use crate::recent_changes::ChangeFields;

pub const DEPLOY_REGRESSION_COMMENT_MARKER_PREFIX: &str = "<!-- oneuptime-deploy-regression:";

pub const MAX_RESOLVED_OFFENDING_PRS: usize = 10;
pub const MAX_PR_COMMENTS_PER_DEPLOY: usize = 5;
pub const MAX_COMMIT_PR_LOOKUPS: usize = 10;
pub const MAX_REVERT_COMMITS: usize = 20;

pub(super) const MAX_LISTED_IN_COMMENT: usize = 5;
pub(super) const PREVIOUS_DEPLOYS_SEARCHED: u64 = 20;
pub(super) const DEDUPE_TTL: Duration = Duration::from_secs(7 * 24 * 60 * 60);
pub(super) const PR_COMMENT_DEDUPE_NAMESPACE: &str = "deploy-regression-pr-comment";
pub(super) const REVERT_PR_DEDUPE_NAMESPACE: &str = "deploy-regression-revert-pr";

/// Persisted `evidence.deployRegression` window stats.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DeployRegressionWindowEvidence {
    #[serde(default)]
    pub span_count: u64,
    #[serde(default)]
    pub error_span_count: u64,
    #[serde(default)]
    pub p99_ms: f64,
    #[serde(default)]
    pub exception_count: u64,
    #[serde(default)]
    pub duration_minutes: u64,
}

/// Persisted new exception type entry.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeployRegressionNewExceptionEvidence {
    pub exception_type: String,
    #[serde(default)]
    pub occurrence_count: u64,
}

/// Offending pull/merge request resolved for a regressed deploy.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct OffendingPullRequestEvidence {
    pub number: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_login: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merged_at: Option<String>,
    #[serde(default)]
    pub commit_shas: Vec<String>,
}

/// Record of an alert comment posted on an offending PR.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct PostedCommentEvidence {
    pub pull_request_number: u64,
    pub comment_id: i64,
    pub comment_url: String,
    pub posting: String,
    pub posted_at: String,
}

/// Kubernetes rollback proposal snapshot stored on `evidence.deployRegression.response`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RollbackProposalEvidence {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kubernetes_cluster_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kubernetes_cluster_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deployment_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_ops_warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Git revert proposal snapshot stored on `evidence.deployRegression.response`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct RevertProposalEvidence {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_repository_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_full_name: Option<String>,
    #[serde(default)]
    pub revert_commit_shas: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_commit_sha: Option<String>,
    #[serde(default)]
    pub pull_request_numbers: Vec<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_message: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ai_run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Full responder snapshot stored at `evidence.deployRegression.response`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DeployRegressionResponseEvidence {
    pub responded_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_commit_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compare_status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code_repository_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repository_full_name: Option<String>,
    #[serde(default)]
    pub offending_pull_requests: Vec<OffendingPullRequestEvidence>,
    #[serde(default)]
    pub commented_pull_requests: Vec<PostedCommentEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment_skip_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kubernetes_rollback: Option<RollbackProposalEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_revert: Option<RevertProposalEvidence>,
}

/// `evidence.deployRegression` read from `AIInsight.evidence`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct DeployRegressionEvidence {
    #[serde(default)]
    pub change_id: String,
    #[serde(default)]
    pub change_time: String,
    #[serde(default)]
    pub change_title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub commit_sha: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub environment: Option<String>,
    #[serde(default)]
    pub reasons: Vec<String>,
    #[serde(default)]
    pub before: DeployRegressionWindowEvidence,
    #[serde(default)]
    pub after: DeployRegressionWindowEvidence,
    #[serde(default)]
    pub new_exception_types: Vec<DeployRegressionNewExceptionEvidence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<DeployRegressionResponseEvidence>,
}

/// Result of automatic scan-time [`respond_to_deploy_regression`].
#[derive(Debug, Clone, Default)]
pub struct DeployRegressionResponseResult {
    pub response: Option<DeployRegressionResponseEvidence>,
    pub fix_ai_run_id: Option<Uuid>,
    pub rollback_suggestion_id: Option<Uuid>,
}

/// Result of human-triggered [`create_revert_pull_request_for_insight`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeployRegressionRevertTriggerResult {
    pub ai_run_id: Uuid,
    pub already_existed: bool,
}

/// Input to [`compose_deploy_regression_comment`].
#[derive(Debug, Clone)]
pub struct DeployRegressionCommentInput<'a> {
    pub evidence: &'a DeployRegressionEvidence,
    pub service_name: Option<&'a str>,
    pub insight_url: &'a str,
    pub product_name: &'a str,
    pub posting: ProductionReviewPosting,
    pub pull_request_term: &'a str,
    pub commit_sha: Option<&'a str>,
    pub rollback_proposal: Option<&'a RollbackProposalEvidence>,
    pub revert_proposal: Option<&'a RevertProposalEvidence>,
    pub is_public_repository: Option<bool>,
}

/// Output of [`extract_offending_pull_requests`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtractedOffendingPullRequests {
    pub pull_requests: Vec<OffendingPullRequestEvidence>,
    pub revert_commit_shas: Vec<String>,
    pub is_rollback_or_noop: bool,
}

#[derive(Debug, Clone)]
pub(super) struct LoadedInsight {
    pub(super) id: Uuid,
    pub(super) insight_type: String,
    pub(super) service_name: Option<String>,
    pub(super) telemetry_service_id: Option<Uuid>,
    pub(super) fix_ai_run_id: Option<Uuid>,
    pub(super) evidence: Option<Value>,
}

#[derive(Debug, Clone)]
pub(super) struct LoadedRepository {
    pub(super) id: Uuid,
    pub(super) name: Option<String>,
    pub(super) organization_name: Option<String>,
    pub(super) repository_name: Option<String>,
    pub(super) main_branch_name: Option<String>,
    pub(super) repository_hosted_at: Option<String>,
    pub(super) repository_url: Option<String>,
    pub(super) github_app_installation_id: Option<String>,
    pub(super) is_production_review_enabled: bool,
    pub(super) production_review_pull_request_content: ProductionReviewPullRequestContent,
    pub(super) max_open_fix_pull_requests: Option<i32>,
}

impl LoadedRepository {
    pub(super) fn provider(&self) -> CodeRepositoryType {
        CodeRepositoryType::read(self.repository_hosted_at.as_deref())
    }

    pub(super) fn full_name(&self) -> String {
        match (
            self.organization_name.as_deref().filter(|s| !s.is_empty()),
            self.repository_name.as_deref().filter(|s| !s.is_empty()),
        ) {
            (Some(org), Some(repo)) => format!("{org}/{repo}"),
            _ => self
                .name
                .clone()
                .or_else(|| self.repository_name.clone())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| "repository".to_string()),
        }
    }

    pub(super) fn to_code_tool_repo(&self) -> CodeToolRepository {
        CodeToolRepository {
            id: self.id,
            name: self.name.clone(),
            organization_name: self.organization_name.clone(),
            repository_name: self.repository_name.clone(),
            hosted_at: self.provider(),
            repository_url: self.repository_url.clone(),
            main_branch_name: self.main_branch_name.clone(),
            description: None,
            github_app_installation_id: self.github_app_installation_id.clone(),
        }
    }

    pub(super) fn to_code_task_repo(&self) -> CodeTaskRepository {
        CodeTaskRepository {
            id: self.id,
            name: self.name.clone(),
            description: None,
            repository_hosted_at: self.repository_hosted_at.clone(),
            organization_name: self.organization_name.clone(),
            repository_name: self.repository_name.clone(),
            main_branch_name: self.main_branch_name.clone(),
            repository_url: self.repository_url.clone(),
            is_production_review_enabled: Some(self.is_production_review_enabled),
            is_github_commands_enabled: None,
        }
    }
}

pub(super) struct ResolvedDeployContext {
    pub(super) fields: ChangeFields,
    pub(super) commit_sha: Option<String>,
    pub(super) previous_commit_sha: Option<String>,
}

/// Parse a PR or MR number from a change event's `pullRequest` attribute
/// (`"42"`, `"#42"`, `"!42"`, or a GitHub/GitLab/Forgejo pull/merge request URL).
pub fn parse_pull_request_number_from_field(value: Option<&str>) -> Option<u64> {
    let text = value?.trim();
    if text.is_empty() || text.len() > 500 {
        return None;
    }

    let stripped = text
        .strip_prefix('#')
        .or_else(|| text.strip_prefix('!'))
        .unwrap_or(text);
    if !stripped.is_empty()
        && stripped.len() <= 9
        && !stripped.starts_with('0')
        && stripped.bytes().all(|b| b.is_ascii_digit())
    {
        return stripped.parse::<u64>().ok().filter(|&n| n > 0);
    }

    let lower = text.to_ascii_lowercase();
    for marker in ["/pull/", "/pulls/", "/merge_requests/"] {
        if let Some(pos) = lower.find(marker) {
            let after = &text[pos + marker.len()..];
            let digits_end = after.bytes().take_while(|b| b.is_ascii_digit()).count();
            let digits = &after[..digits_end];
            let rest = &after[digits_end..];
            let boundary_ok = rest.is_empty()
                || rest.starts_with('/')
                || rest.starts_with('?')
                || rest.starts_with('#');
            if boundary_ok && !digits.is_empty() && digits.len() <= 9 && !digits.starts_with('0') {
                return digits.parse::<u64>().ok().filter(|&n| n > 0);
            }
        }
    }

    None
}

/// Deterministic HTML comment marker for a change's regression comment.
pub fn build_deploy_regression_comment_marker(change_id: &str) -> String {
    let mut safe = String::with_capacity(change_id.len());
    let mut prev_dash = false;
    for ch in change_id.chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            safe.push(ch);
            prev_dash = false;
        } else if ch == '-' && !prev_dash {
            safe.push('-');
            prev_dash = true;
        }
    }
    format!("{DEPLOY_REGRESSION_COMMENT_MARKER_PREFIX}{safe} -->")
}

/// Deep-link URL to an AI Insight in the Dashboard.
pub fn build_deploy_regression_insight_url(
    project_id: Uuid,
    insight_id: Uuid,
    dashboard_url: Option<&str>,
) -> String {
    let base = dashboard_url
        .unwrap_or("https://oneuptime.com/dashboard")
        .trim_end_matches('/');
    format!("{base}/{project_id}/ai/insights/{insight_id}")
}

/// Deterministically resolve offending PRs and commit SHAs from a host compare
/// range or single commit (`extractOffendingPullRequests`).
pub fn extract_offending_pull_requests(
    range: Option<&CodeHostCommitRange>,
    single_commit: Option<&CodeHostCommitSummary>,
    pull_requests_by_commit: &HashMap<String, Vec<CodeHostPullRequestSummary>>,
    explicit_pull_request_number: Option<u64>,
    fallback_commit_sha: Option<&str>,
) -> ExtractedOffendingPullRequests {
    if let Some(r) = range {
        if r.status == "behind" || r.status == "identical" {
            return ExtractedOffendingPullRequests {
                pull_requests: Vec::new(),
                revert_commit_shas: Vec::new(),
                is_rollback_or_noop: true,
            };
        }
    }

    let commits: Vec<&CodeHostCommitSummary> = if let Some(r) = range {
        r.commits.iter().collect()
    } else if let Some(single) = single_commit {
        vec![single]
    } else {
        Vec::new()
    };

    let mut revert_commit_shas: Vec<String> = Vec::new();
    let mut seen_shas: HashSet<String> = HashSet::new();

    for commit in &commits {
        let sha = commit.sha.trim();
        if sha.is_empty() || !seen_shas.insert(sha.to_ascii_lowercase()) {
            continue;
        }
        if revert_commit_shas.len() < MAX_REVERT_COMMITS {
            revert_commit_shas.push(sha.to_string());
        }
    }

    if revert_commit_shas.is_empty() {
        if let Some(sha) = fallback_commit_sha.map(str::trim).filter(|s| !s.is_empty()) {
            revert_commit_shas.push(sha.to_string());
        }
    }

    let mut order: Vec<u64> = Vec::new();
    let mut by_number: HashMap<u64, OffendingPullRequestEvidence> = HashMap::new();

    let mut record_pr = |number: u64,
                         title: Option<&str>,
                         url: Option<&str>,
                         author_login: Option<&str>,
                         merged_at: Option<&str>,
                         commit_sha: Option<&str>| {
        if number == 0 {
            return;
        }
        if let Some(existing) = by_number.get_mut(&number) {
            if existing.title.is_none() {
                existing.title = title.filter(|s| !s.is_empty()).map(str::to_string);
            }
            if existing.url.is_none() {
                existing.url = url.filter(|s| !s.is_empty()).map(str::to_string);
            }
            if existing.author_login.is_none() {
                existing.author_login = author_login.filter(|s| !s.is_empty()).map(str::to_string);
            }
            if existing.merged_at.is_none() {
                existing.merged_at = merged_at.filter(|s| !s.is_empty()).map(str::to_string);
            }
            if let Some(sha) = commit_sha.filter(|s| !s.is_empty()) {
                if !existing.commit_shas.iter().any(|s| s == sha) {
                    existing.commit_shas.push(sha.to_string());
                }
            }
            return;
        }
        if by_number.len() >= MAX_RESOLVED_OFFENDING_PRS {
            return;
        }
        order.push(number);
        by_number.insert(
            number,
            OffendingPullRequestEvidence {
                number,
                title: title.filter(|s| !s.is_empty()).map(str::to_string),
                url: url.filter(|s| !s.is_empty()).map(str::to_string),
                author_login: author_login.filter(|s| !s.is_empty()).map(str::to_string),
                merged_at: merged_at.filter(|s| !s.is_empty()).map(str::to_string),
                commit_shas: commit_sha
                    .filter(|s| !s.is_empty())
                    .map(|s| vec![s.to_string()])
                    .unwrap_or_default(),
            },
        );
    };

    for commit in &commits {
        let sha = commit.sha.trim();
        if let Some(summaries) = pull_requests_by_commit.get(sha) {
            for s in summaries {
                record_pr(
                    s.number,
                    Some(s.title.as_str()),
                    Some(s.url.as_str()),
                    s.author_login.as_deref(),
                    s.merged_at.as_deref(),
                    Some(sha),
                );
            }
        }
        for &pr_num in &commit.pull_request_numbers {
            record_pr(pr_num, None, None, None, None, Some(sha));
        }
    }

    if commits.is_empty() {
        if let Some(fallback_sha) = fallback_commit_sha.map(str::trim).filter(|s| !s.is_empty()) {
            if let Some(summaries) = pull_requests_by_commit.get(fallback_sha) {
                for s in summaries {
                    record_pr(
                        s.number,
                        Some(s.title.as_str()),
                        Some(s.url.as_str()),
                        s.author_login.as_deref(),
                        s.merged_at.as_deref(),
                        Some(fallback_sha),
                    );
                }
            }
        }
    }

    if let Some(num) = explicit_pull_request_number.filter(|&n| n > 0) {
        let first_sha = revert_commit_shas.first().map(String::as_str);
        record_pr(num, None, None, None, None, first_sha);
    }

    let pull_requests = order
        .into_iter()
        .filter_map(|num| by_number.remove(&num))
        .collect();

    ExtractedOffendingPullRequests {
        pull_requests,
        revert_commit_shas,
        is_rollback_or_noop: false,
    }
}
