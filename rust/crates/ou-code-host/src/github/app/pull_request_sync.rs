//! A fix pull request followed on GitHub until it is merged or closed (Node's
//! `GitHubUtil.getPullRequestMergeWithToken` and `getCheckRunsConclusionWithToken`, with
//! the token `SyncPullRequestStates` mints for each installation): its state, the commit it
//! merged as and when, and the check runs on its head branch rolled up to one conclusion.
//!
//! One token is minted per installation, reaching every repository the installation does,
//! that reads pull requests, check runs and metadata and nothing else. An installation that
//! has not accepted the App's Checks permission yet is refused such a token (GitHub answers
//! 422): it gets one without check runs, so its pull requests' states are still followed
//! and their CI is left unread.

use chrono::{DateTime, Utc};
use serde_json::{json, Map, Value};

use super::{encode, GitHubApp, GitHubAppError, Minted};
use crate::ci_status::{CodeHostCiSummary, FixPullRequestCiCheckRunCounts};
use crate::hosts::types::{is_commit_sha, read_moment};
use crate::pull_request_state::PullRequestState;

/// The permissions of the token an installation's fix pull requests are followed with: their
/// state, the check runs on them, and the metadata GitHub requires of every installation
/// token.
pub const PULL_REQUEST_SYNC_PERMISSIONS: &[(&str, &str)] = &[
    ("pull_requests", "read"),
    ("checks", "read"),
    ("metadata", "read"),
];

/// The same without check runs, for an installation that has not accepted the App's Checks
/// permission: the pull requests' states alone.
pub const PULL_REQUEST_STATE_PERMISSIONS: &[(&str, &str)] =
    &[("pull_requests", "read"), ("metadata", "read")];

/// The permissions of the token one commit's check runs are read with: those, and the
/// metadata GitHub requires of every installation token.
pub const CHECK_RUNS_READ_PERMISSIONS: &[(&str, &str)] =
    &[("checks", "read"), ("metadata", "read")];

/// The most check runs one page of GitHub's answer holds.
const CHECK_RUNS_PER_PAGE: usize = 100;

/// The most pages of check runs read for one branch (10,000 check runs): a server that keeps
/// answering full pages is refused rather than read for ever, and never cut short without a
/// word.
const MAX_CHECK_RUN_PAGES: usize = 100;

/// The conclusions of a completed check run that pass: GitHub counts `neutral` and `skipped`
/// as passing for required checks too. Any other - a failure, a time-out, a cancellation, or
/// one GitHub adds later - fails, so an unknown conclusion never reads as verified.
const PASSING_CHECK_RUN_CONCLUSIONS: [&str; 3] = ["success", "neutral", "skipped"];

/// An installation token the sweep reads one installation's pull requests with
/// (`InstallationTokenBundle`).
pub struct PullRequestSyncToken {
    token: String,
    /// Whether it reads check runs: `false` when the installation has not accepted the App's
    /// Checks permission, and its pull requests' CI is left unread.
    pub reads_check_runs: bool,
}

/// The token is a credential, and is never printed.
impl std::fmt::Debug for PullRequestSyncToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PullRequestSyncToken")
            .field("reads_check_runs", &self.reads_check_runs)
            .finish_non_exhaustive()
    }
}

/// A pull request's state, with the commit it merged as and when, once merged
/// (`GitHubPullRequestMerge`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestMerge {
    /// Open, closed or merged.
    pub state: PullRequestState,
    /// The commit it merged as, when GitHub says one.
    pub merge_commit_sha: Option<String>,
    /// When it merged, when GitHub says.
    pub merged_at: Option<DateTime<Utc>>,
}

/// What GitHub answered for a pull request a person linked (`getPullRequestMerge`): its state
/// and merge, or that it has none the installation sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkedPullRequestMerge {
    /// Its state, with the commit it merged as and when once merged.
    Read(PullRequestMerge),
    /// GitHub has no such pull request, or the installation cannot see it (404).
    NotFound,
}

/// The permissions `permissions` names, as GitHub's token request takes them.
fn permission_map(permissions: &[(&str, &str)]) -> Map<String, Value> {
    permissions
        .iter()
        .map(|(name, access)| ((*name).to_string(), json!(access)))
        .collect()
}

/// Whether JavaScript reads `value` as true (`if (value)`).
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(switch)) => *switch,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// A pull request's state as GitHub answered it (`mapGitHubPullRequestToState`): merged once
/// it has a merge time or says it merged, closed when it says so, open otherwise.
pub fn read_pull_request_state(pull_request: &Value) -> PullRequestState {
    if is_truthy(pull_request.get("merged_at"))
        || pull_request.get("merged") == Some(&Value::Bool(true))
    {
        return PullRequestState::Merged;
    }
    if pull_request.get("state").and_then(Value::as_str) == Some("closed") {
        return PullRequestState::Closed;
    }
    PullRequestState::Open
}

/// A pull request as GitHub answered it, with the commit it merged as - a full or abbreviated
/// SHA - and when, once merged (`readPullRequestMerge`).
pub fn read_pull_request_merge(pull_request: &Value) -> PullRequestMerge {
    let state = read_pull_request_state(pull_request);
    if state != PullRequestState::Merged {
        return PullRequestMerge {
            state,
            merge_commit_sha: None,
            merged_at: None,
        };
    }
    PullRequestMerge {
        state,
        merge_commit_sha: pull_request
            .get("merge_commit_sha")
            .and_then(Value::as_str)
            .filter(|sha| is_commit_sha(sha))
            .map(str::to_string),
        merged_at: read_moment(pull_request.get("merged_at")),
    }
}

/// A branch's check runs counted and rolled up to one conclusion (`summarizeCheckRuns`): a
/// check run is pending until it completes, and a completed one fails unless its conclusion
/// passes ([`PASSING_CHECK_RUN_CONCLUSIONS`]).
pub fn summarize_check_runs(check_runs: &[Value]) -> CodeHostCiSummary {
    let mut completed = 0_u32;
    let mut failed = 0_u32;
    let mut pending = 0_u32;
    for check_run in check_runs {
        if check_run.get("status").and_then(Value::as_str) != Some("completed") {
            pending = pending.saturating_add(1);
            continue;
        }
        completed = completed.saturating_add(1);
        let conclusion = check_run.get("conclusion").and_then(Value::as_str);
        if !conclusion.is_some_and(|conclusion| PASSING_CHECK_RUN_CONCLUSIONS.contains(&conclusion))
        {
            failed = failed.saturating_add(1);
        }
    }
    CodeHostCiSummary::of(FixPullRequestCiCheckRunCounts {
        total: u32::try_from(check_runs.len()).unwrap_or(u32::MAX),
        completed,
        failed,
        pending,
    })
}

impl GitHubApp {
    /// The token the sweep reads an installation's fix pull requests with
    /// (`mintInstallationTokenBundle`): one that reads their check runs too, else - the
    /// installation having not accepted the App's Checks permission (GitHub answers 422), or
    /// any other refusal but an uninstalled App's - one that reads their states alone.
    pub async fn pull_request_sync_token(
        &self,
        installation_id: &str,
    ) -> Result<PullRequestSyncToken, GitHubAppError> {
        let with_checks = json!({ "permissions": permission_map(PULL_REQUEST_SYNC_PERMISSIONS) });
        let refusal = match self.mint(installation_id, &with_checks).await {
            Ok(Minted::Token(minted)) => {
                return Ok(PullRequestSyncToken {
                    token: minted.token,
                    reads_check_runs: true,
                })
            }
            // Uninstalled: none of its pull requests can be read.
            Err(GitHubAppError::InstallationNotFound) => {
                return Err(GitHubAppError::InstallationNotFound)
            }
            Ok(Minted::Unprocessable(description)) => description,
            Err(error) => error.to_string(),
        };
        tracing::warn!(
            installation_id,
            "GitHub gave installation {installation_id} no token that reads check runs ({refusal}), so its fix pull requests' states are read without their CI. Grant the GitHub App \"Checks: Read-only\" to read their CI."
        );
        let without_checks =
            json!({ "permissions": permission_map(PULL_REQUEST_STATE_PERMISSIONS) });
        match self.mint(installation_id, &without_checks).await? {
            Minted::Token(minted) => Ok(PullRequestSyncToken {
                token: minted.token,
                reads_check_runs: false,
            }),
            Minted::Unprocessable(description) => Err(GitHubAppError::Failed(format!(
                "GitHub refused a token for installation {installation_id}. {description}"
            ))),
        }
    }

    /// What GitHub answered for `path` of the repository, read with `token`, or what it said
    /// when it refused.
    async fn read_repository(
        &self,
        token: &PullRequestSyncToken,
        organization_name: &str,
        repository_name: &str,
        path: &str,
        what: &str,
    ) -> Result<Value, GitHubAppError> {
        let url = format!(
            "{}/repos/{}/{}{path}",
            self.api_base,
            encode(organization_name),
            encode(repository_name)
        );
        let doing = format!(
            "OneUptime asked GitHub for {what} of {organization_name}/{repository_name}, and"
        );
        let answer = self
            .send(self.http()?.get(url).bearer_auth(&token.token), &doing)
            .await?;
        if !answer.is_success() {
            return Err(GitHubAppError::Failed(format!(
                "GitHub did not answer {what} of {organization_name}/{repository_name}. {}",
                answer.describe()
            )));
        }
        Ok(answer.body)
    }

    /// The pull request `pull_request_number`'s state, with the commit it merged as and when
    /// once merged (`getPullRequestMergeWithToken`).
    pub async fn pull_request_merge(
        &self,
        token: &PullRequestSyncToken,
        organization_name: &str,
        repository_name: &str,
        pull_request_number: i64,
    ) -> Result<PullRequestMerge, GitHubAppError> {
        let pull_request = self
            .read_repository(
                token,
                organization_name,
                repository_name,
                &format!("/pulls/{pull_request_number}"),
                &format!("pull request #{pull_request_number}"),
            )
            .await?;
        Ok(read_pull_request_merge(&pull_request))
    }

    /// The pull request `pull_request_number` a person linked, read with a token of its own
    /// that reads pull requests and metadata and nothing else (`GitHubUtil.getPullRequestMerge`):
    /// its state, with the commit it merged as and when once merged, or that GitHub has none
    /// the installation sees.
    pub async fn linked_pull_request_merge(
        &self,
        installation_id: &str,
        organization_name: &str,
        repository_name: &str,
        pull_request_number: i64,
    ) -> Result<LinkedPullRequestMerge, GitHubAppError> {
        let request = json!({ "permissions": permission_map(PULL_REQUEST_STATE_PERMISSIONS) });
        let token = match self.mint(installation_id, &request).await? {
            Minted::Token(minted) => minted.token,
            Minted::Unprocessable(description) => {
                return Err(GitHubAppError::Failed(format!(
                    "GitHub refused a token for installation {installation_id}. {description}"
                )))
            }
        };
        let url = format!(
            "{}/repos/{}/{}/pulls/{pull_request_number}",
            self.api_base,
            encode(organization_name),
            encode(repository_name)
        );
        let doing = format!(
            "OneUptime asked GitHub for pull request #{pull_request_number} of {organization_name}/{repository_name}, and"
        );
        let answer = self
            .send(self.http()?.get(url).bearer_auth(&token), &doing)
            .await?;
        if answer.status == 404 {
            return Ok(LinkedPullRequestMerge::NotFound);
        }
        if !answer.is_success() {
            return Err(GitHubAppError::Failed(format!(
                "GitHub did not answer pull request #{pull_request_number} of {organization_name}/{repository_name}. {}",
                answer.describe()
            )));
        }
        Ok(LinkedPullRequestMerge::Read(read_pull_request_merge(
            &answer.body,
        )))
    }

    /// The check runs on the newest commit of branch `head_ref_name`, every page of them,
    /// rolled up to one conclusion (`getCheckRunsConclusionWithToken`): GitHub answers the
    /// newest run of each check, the conclusion a reviewer sees on the pull request. With a
    /// token that reads no check runs, none are asked for, and the call fails saying so.
    pub async fn check_runs_conclusion(
        &self,
        token: &PullRequestSyncToken,
        organization_name: &str,
        repository_name: &str,
        head_ref_name: &str,
    ) -> Result<CodeHostCiSummary, GitHubAppError> {
        if !token.reads_check_runs {
            return Err(GitHubAppError::Failed(
                "The installation's token reads no check runs: the GitHub App has no \"Checks: Read-only\" permission there."
                    .to_string(),
            ));
        }
        let mut check_runs: Vec<Value> = Vec::new();
        for page in 1..=MAX_CHECK_RUN_PAGES {
            let answered = self
                .read_repository(
                    token,
                    organization_name,
                    repository_name,
                    &format!(
                        "/commits/{}/check-runs?per_page={CHECK_RUNS_PER_PAGE}&page={page}",
                        encode(head_ref_name)
                    ),
                    &format!("the check runs of {head_ref_name}"),
                )
                .await?;
            let page_runs = answered
                .get("check_runs")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let is_last = page_runs.len() < CHECK_RUNS_PER_PAGE;
            check_runs.extend(page_runs);
            if is_last {
                return Ok(summarize_check_runs(&check_runs));
            }
        }
        Err(GitHubAppError::Failed(format!(
            "GitHub answered more than {} check runs for {head_ref_name} of {organization_name}/{repository_name}, so OneUptime did not read them all.",
            MAX_CHECK_RUN_PAGES * CHECK_RUNS_PER_PAGE
        )))
    }

    /// The check runs on commit `head_sha`, rolled up to one conclusion, read with a token of
    /// that one repository that reads check runs and nothing else (`readCiOnce`): by the
    /// commit, as its branch may be deleted with the merge. Fails where the installation has
    /// not accepted the App's Checks permission.
    pub async fn commit_check_runs_conclusion(
        &self,
        installation_id: &str,
        organization_name: &str,
        repository_name: &str,
        head_sha: &str,
    ) -> Result<CodeHostCiSummary, GitHubAppError> {
        let token = self
            .repository_token(
                installation_id,
                organization_name,
                repository_name,
                CHECK_RUNS_READ_PERMISSIONS,
            )
            .await?;
        self.check_runs_conclusion(
            &PullRequestSyncToken {
                token,
                reads_check_runs: true,
            },
            organization_name,
            repository_name,
            head_sha,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ci_status::FixPullRequestCiStatus;

    #[test]
    fn a_pull_request_is_merged_closed_or_open_as_node_reads_it() {
        let merged = read_pull_request_merge(&json!({
            "state": "closed",
            "merged_at": "2026-12-16T10:00:00Z",
            "merge_commit_sha": "0123456789abcdef0123456789abcdef01234567",
        }));
        assert_eq!(merged.state, PullRequestState::Merged);
        assert_eq!(
            merged.merge_commit_sha.as_deref(),
            Some("0123456789abcdef0123456789abcdef01234567")
        );
        assert_eq!(
            merged.merged_at.map(|at| at.to_rfc3339()),
            Some("2026-12-16T10:00:00+00:00".to_string())
        );
        // `merged` alone says it merged; a SHA that is none and a time that is none are left
        // out.
        let merged = read_pull_request_merge(&json!({
            "state": "closed",
            "merged": true,
            "merged_at": null,
            "merge_commit_sha": "not-a-sha",
        }));
        assert_eq!(merged.state, PullRequestState::Merged);
        assert_eq!(merged.merge_commit_sha, None);
        assert_eq!(merged.merged_at, None);
        // A closed one names no merge commit, even when GitHub sends its test merge's.
        let closed = read_pull_request_merge(&json!({
            "state": "closed",
            "merged_at": null,
            "merge_commit_sha": "0123456789abcdef0123456789abcdef01234567",
        }));
        assert_eq!(
            closed,
            PullRequestMerge {
                state: PullRequestState::Closed,
                merge_commit_sha: None,
                merged_at: None,
            }
        );
        assert_eq!(
            read_pull_request_state(&json!({ "state": "open", "merged_at": "" })),
            PullRequestState::Open
        );
        assert_eq!(read_pull_request_state(&json!({})), PullRequestState::Open);
    }

    #[test]
    fn check_runs_roll_up_pending_first_and_an_unknown_conclusion_fails() {
        let completed =
            |conclusion: &str| json!({ "status": "completed", "conclusion": conclusion });
        let summary = summarize_check_runs(&[
            completed("success"),
            completed("neutral"),
            completed("skipped"),
        ]);
        assert_eq!(summary.conclusion, FixPullRequestCiStatus::Green);
        assert_eq!(
            (summary.total, summary.completed, summary.failed),
            (3, 3, 0)
        );
        let summary = summarize_check_runs(&[completed("success"), completed("stale")]);
        assert_eq!(summary.conclusion, FixPullRequestCiStatus::Red);
        assert_eq!(summary.failed, 1);
        let summary = summarize_check_runs(&[
            completed("failure"),
            json!({ "status": "in_progress", "conclusion": null }),
        ]);
        assert_eq!(summary.conclusion, FixPullRequestCiStatus::Pending);
        assert_eq!((summary.pending, summary.failed), (1, 1));
        let summary = summarize_check_runs(&[json!({ "status": "completed" })]);
        assert_eq!(summary.conclusion, FixPullRequestCiStatus::Red);
        assert_eq!(
            summarize_check_runs(&[]).conclusion,
            FixPullRequestCiStatus::NoCiConfigured
        );
    }

    #[test]
    fn the_sync_token_is_never_printed() {
        let token = PullRequestSyncToken {
            token: "ghs_secret".to_string(),
            reads_check_runs: false,
        };
        let printed = format!("{token:?}");
        assert!(!printed.contains("ghs_secret"), "{printed}");
        assert!(printed.contains("reads_check_runs: false"), "{printed}");
    }
}
