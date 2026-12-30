//! A GitHub run's conversation (Node's `AIAgentGitHubAPI`): what the worker is told of it
//! (`/ai-agent-data/get-github-task-details`), and an AI review posted on the run's own pull
//! request (`/ai-agent-data/post-github-review`). The server picks the repository and the
//! issue or pull request from the run - the worker names only the run, and sends only words.
//! That is the trust boundary: a worker can read, and post a bad review on, the conversation
//! it was given, and nothing else.

use ou_code_host::github::app::ReviewComment;
use ou_code_host::kind::CodeRepositoryType;
use serde_json::Value;

/// The longest review posted (`MAX_REVIEW_BODY_LENGTH`).
pub const MAX_REVIEW_BODY_LENGTH: usize = 60000;

/// The most inline comments posted with one review (`MAX_INLINE_REVIEW_COMMENTS`).
pub const MAX_INLINE_REVIEW_COMMENTS: usize = 25;

/// The GitHub command a review is asked with (`GitHubCommandType.Review`).
pub const REVIEW_COMMAND: &str = "Review";

/// A run that was not started from a GitHub conversation.
pub const NOT_A_GITHUB_TASK_MESSAGE: &str = "This task is not a GitHub task.";

/// A run whose repository is gone from its project.
pub const REPOSITORY_NO_LONGER_CONNECTED_MESSAGE: &str =
    "The repository for this task is no longer connected.";

/// A GitHub run that is no review of a pull request.
pub const NOT_A_REVIEW_MESSAGE: &str =
    "This task is not a pull request review, so it cannot post one.";

/// A review with nothing to say.
pub const BODY_REQUIRED_MESSAGE: &str = "body is required";

/// No GitHub App to read the run's issue or pull request with.
pub const GITHUB_APP_NOT_CONFIGURED_TO_READ_MESSAGE: &str = "This OneUptime server has no GitHub App configured (GITHUB_APP_ID and GITHUB_APP_PRIVATE_KEY are not set), so it cannot read this task's issue or pull request from GitHub.";

/// A CI repair of a pull request whose repository's connection is gone or refused.
pub const CONNECTION_NOT_REACHABLE_MESSAGE: &str =
    "The repository connection for this task is no longer reachable.";

/// The most changed files a GitHub run is told of (`MAX_PULL_REQUEST_FILES`): enough of the
/// diff to review, without trying to review a vendored lockfile.
pub const MAX_PULL_REQUEST_FILES: usize = 60;

/// The most comments of the thread it is told (`MAX_CONVERSATION_COMMENTS`).
pub const MAX_CONVERSATION_COMMENTS: usize = 30;

/// The most failing checks a CI repair names (`MAX_CI_REPAIR_CHECK_NAMES`).
const MAX_CI_REPAIR_CHECK_NAMES: usize = 20;
/// The longest name of one (`MAX_CI_REPAIR_CHECK_NAME_LENGTH`).
const MAX_CI_REPAIR_CHECK_NAME_LENGTH: usize = 200;
/// The longest failure summary (`MAX_CI_REPAIR_SUMMARY_LENGTH`).
const MAX_CI_REPAIR_SUMMARY_LENGTH: usize = 16_000;

/// The first `max` UTF-16 code units of `text`, as JavaScript's `slice` keeps them.
fn js_slice(text: &str, max: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().take(max).collect();
    String::from_utf16_lossy(&units)
}

/// A whole number JavaScript reads as a safe integer.
fn safe_integer(value: Option<&Value>) -> Option<i64> {
    let value = value?;
    value.as_i64().or_else(|| {
        value
            .as_f64()
            .filter(|n| n.fract() == 0.0 && n.abs() <= 9_007_199_254_740_991.0)
            .map(|n| n as i64)
    })
}

/// A pull request on GitLab, Forgejo or Gitea a run is about
/// (`CodeHostPullRequestTaskContext`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeHostPullRequestTaskContext {
    /// The repository's row.
    pub code_repository_id: String,
    /// The pull (or merge) request's number.
    pub number: i64,
    /// Its page, when it was known.
    pub url: Option<String>,
    /// Whether its branch is in another repository.
    pub is_from_fork: bool,
}

impl CodeHostPullRequestTaskContext {
    /// The pull request a run's `taskContext` carries (`getCodeHostPullRequestTaskContext`):
    /// whole - its repository, a host with pull requests that is not GitHub, a number - or
    /// none.
    pub fn read(task_context: Option<&Value>) -> Option<Self> {
        let pull_request = task_context?.get("codeHostPullRequest")?;
        let text = |key: &str| {
            pull_request
                .get(key)
                .and_then(Value::as_str)
                .filter(|text| !text.trim().is_empty())
                .map(str::to_string)
        };
        CodeRepositoryType::from_known(&text("provider")?)
            .filter(|host| *host != CodeRepositoryType::GitHub && host.has_production_review())?;
        Some(Self {
            code_repository_id: text("codeRepositoryId")?,
            number: safe_integer(pull_request.get("pullRequestNumber"))
                .filter(|number| *number >= 1)?,
            url: text("pullRequestUrl"),
            is_from_fork: pull_request.get("isPullRequestFromFork") == Some(&Value::Bool(true)),
        })
    }
}

/// A repair of a pull request's failing CI a run carries (`CiFailureAutoRepairTaskContext`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiRepairTaskContext {
    /// The repair attempt, from 1.
    pub attempt_number: i64,
    /// The most attempts the pull request gets.
    pub max_attempts: i64,
    /// How the failing CI was found: `github_check_run`, `github_workflow_run` or `polling`.
    pub trigger_source: String,
    /// The pull request's branch, which the repair is pushed to.
    pub head_ref_name: String,
    /// The head commit seen when CI failed, when known.
    pub head_sha: Option<String>,
    /// The failing checks, jobs or stages.
    pub failing_check_names: Vec<String>,
    /// What they said, cut short (untrusted: redacted before it leaves the server).
    pub failure_summary: String,
}

impl CiRepairTaskContext {
    /// The CI repair a run's `taskContext` carries (`getCiFailureAutoRepairTaskContext`): none
    /// when it is partial, empty or malformed, so nothing acts on a half-built record.
    pub fn read(task_context: Option<&Value>) -> Option<Self> {
        let repair = task_context?
            .get("ciFailureAutoRepair")
            .filter(|repair| repair.is_object())?;
        let trimmed = |key: &str| {
            repair
                .get(key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string)
        };
        let at_least_one = |key: &str| safe_integer(repair.get(key)).filter(|n| *n >= 1);
        trimmed("pullRequestRecordId")?;
        trimmed("codeRepositoryId")?;
        at_least_one("pullRequestNumber")?;
        let trigger_source = repair
            .get("triggerSource")
            .and_then(Value::as_str)
            .filter(|source| {
                matches!(
                    *source,
                    "github_check_run" | "github_workflow_run" | "polling"
                )
            })?
            .to_string();
        Some(Self {
            attempt_number: at_least_one("attemptNumber")?,
            max_attempts: at_least_one("maxAttempts")?,
            trigger_source,
            head_ref_name: trimmed("headRefName")?,
            head_sha: trimmed("headSha"),
            failing_check_names: repair
                .get("failingCheckNames")
                .and_then(Value::as_array)
                .map(|names| {
                    names
                        .iter()
                        .filter_map(Value::as_str)
                        .filter(|name| !name.trim().is_empty())
                        .take(MAX_CI_REPAIR_CHECK_NAMES)
                        .map(|name| js_slice(name.trim(), MAX_CI_REPAIR_CHECK_NAME_LENGTH))
                        .collect()
                })
                .unwrap_or_default(),
            failure_summary: repair
                .get("failureSummary")
                .and_then(Value::as_str)
                .map(|summary| js_slice(summary, MAX_CI_REPAIR_SUMMARY_LENGTH))
                .unwrap_or_default(),
        })
    }
}

/// The GitHub conversation a run was started from (`GitHubTaskContext`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubTaskContext {
    /// The OneUptime repository the conversation belongs to.
    pub code_repository_id: String,
    /// The installation of the App the repository is reached through.
    pub installation_id: String,
    /// The account the repository is in.
    pub organization_name: String,
    /// The repository's name.
    pub repository_name: String,
    /// What was asked (`GitHubCommandType`).
    pub command_type: String,
    /// The issue it was asked on, when it was an issue.
    pub issue_number: Option<i64>,
    /// The pull request it was asked on, when it was a pull request.
    pub pull_request_number: Option<i64>,
}

impl GitHubTaskContext {
    /// The conversation a run's `taskContext` names (`getGitHubTaskContext`): none when it is
    /// partial, empty or malformed - a run that cannot name its repository and its issue or
    /// pull request is none, and one that names both is a bug.
    pub fn read(task_context: Option<&Value>) -> Option<Self> {
        let github = task_context?.get("github")?;
        let text = |key: &str| {
            github
                .get(key)
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .map(str::to_string)
        };
        let issue_number = github.get("issueNumber").and_then(Value::as_i64);
        let pull_request_number = github.get("pullRequestNumber").and_then(Value::as_i64);
        if issue_number.is_some() == pull_request_number.is_some() {
            return None;
        }
        Some(Self {
            code_repository_id: text("codeRepositoryId")?,
            installation_id: text("installationId")?,
            organization_name: text("organizationName")?,
            repository_name: text("repositoryName")?,
            command_type: text("commandType")?,
            issue_number,
            pull_request_number,
        })
    }
}

/// The review's inline comments (`parseReviewComments`): each on a file's path and a line,
/// saying something. A malformed one is dropped, not refused - one bad anchor must not cost
/// the whole review - and at most [`MAX_INLINE_REVIEW_COMMENTS`] are kept.
pub fn parse_review_comments(raw: Option<&Value>) -> Vec<ReviewComment> {
    let Some(entries) = raw.and_then(Value::as_array) else {
        return Vec::new();
    };
    entries
        .iter()
        .filter_map(|entry| {
            let path = entry
                .get("path")
                .and_then(Value::as_str)
                .filter(|path| !path.trim().is_empty())?;
            let line = entry
                .get("line")
                .and_then(Value::as_u64)
                .filter(|line| *line > 0)?;
            let body = entry
                .get("body")
                .and_then(Value::as_str)
                .filter(|body| !body.trim().is_empty())?;
            Some(ReviewComment {
                path: path.to_string(),
                line,
                body: body.to_string(),
            })
        })
        .take(MAX_INLINE_REVIEW_COMMENTS)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn github(number: Value) -> Value {
        let mut github = json!({
            "codeRepositoryId": "repo-1",
            "installationId": "4242",
            "organizationName": "acme",
            "repositoryName": "web",
            "commandType": "Review",
            "instruction": "",
        });
        if let Some(map) = github.as_object_mut() {
            if let Some(number) = number.as_object() {
                map.extend(number.clone());
            }
        }
        json!({ "github": github })
    }

    #[test]
    fn a_conversation_names_its_repository_and_one_issue_or_pull_request() {
        assert_eq!(
            GitHubTaskContext::read(Some(&github(json!({ "pullRequestNumber": 7 })))),
            Some(GitHubTaskContext {
                code_repository_id: "repo-1".to_string(),
                installation_id: "4242".to_string(),
                organization_name: "acme".to_string(),
                repository_name: "web".to_string(),
                command_type: "Review".to_string(),
                issue_number: None,
                pull_request_number: Some(7),
            })
        );
        assert_eq!(GitHubTaskContext::read(Some(&github(json!({})))), None);
        assert_eq!(
            GitHubTaskContext::read(Some(&github(
                json!({ "pullRequestNumber": 7, "issueNumber": 3 })
            ))),
            None
        );
        let mut nameless = github(json!({ "issueNumber": 3 }));
        nameless["github"]["repositoryName"] = json!(" ");
        assert_eq!(GitHubTaskContext::read(Some(&nameless)), None);
        assert_eq!(GitHubTaskContext::read(Some(&json!({}))), None);
        assert_eq!(GitHubTaskContext::read(None), None);
    }

    #[test]
    fn a_ci_repair_is_read_whole_or_not_at_all() {
        let repair = json!({
            "ciFailureAutoRepair": {
                "pullRequestRecordId": "pr-row",
                "codeRepositoryId": "repo",
                "pullRequestNumber": 12,
                "headRefName": " oneuptime/fix-1 ",
                "headSha": "",
                "attemptNumber": 1,
                "maxAttempts": 2,
                "triggerSource": "github_check_run",
                "failingCheckNames": ["build", " ", 3, "test"],
                "failureSummary": "error[E0308]: mismatched types",
            }
        });
        assert_eq!(
            CiRepairTaskContext::read(Some(&repair)),
            Some(CiRepairTaskContext {
                attempt_number: 1,
                max_attempts: 2,
                trigger_source: "github_check_run".to_string(),
                head_ref_name: "oneuptime/fix-1".to_string(),
                head_sha: None,
                failing_check_names: vec!["build".to_string(), "test".to_string()],
                failure_summary: "error[E0308]: mismatched types".to_string(),
            })
        );
        let mut unknown_source = repair.clone();
        unknown_source["ciFailureAutoRepair"]["triggerSource"] = json!("webhook");
        assert_eq!(CiRepairTaskContext::read(Some(&unknown_source)), None);
        let mut no_attempt = repair.clone();
        no_attempt["ciFailureAutoRepair"]["attemptNumber"] = json!(0);
        assert_eq!(CiRepairTaskContext::read(Some(&no_attempt)), None);
        assert_eq!(CiRepairTaskContext::read(Some(&json!({}))), None);
    }

    #[test]
    fn malformed_inline_comments_are_dropped_and_at_most_twenty_five_kept() {
        let comments = parse_review_comments(Some(&json!([
            { "path": "src/a.ts", "line": 3, "body": "Null here." },
            { "path": " ", "line": 3, "body": "No path." },
            { "path": "src/a.ts", "line": 0, "body": "No line." },
            { "path": "src/a.ts", "line": 2.5, "body": "Not a line." },
            { "path": "src/a.ts", "line": 4, "body": "" },
            "not an object",
        ])));
        assert_eq!(
            comments,
            vec![ReviewComment {
                path: "src/a.ts".to_string(),
                line: 3,
                body: "Null here.".to_string(),
            }]
        );
        let many: Vec<Value> = (1..=30)
            .map(|line| json!({ "path": "a", "line": line, "body": "b" }))
            .collect();
        assert_eq!(
            parse_review_comments(Some(&Value::Array(many))).len(),
            MAX_INLINE_REVIEW_COMMENTS
        );
        assert!(parse_review_comments(Some(&json!({}))).is_empty());
        assert!(parse_review_comments(None).is_empty());
    }
}
