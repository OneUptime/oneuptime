//! An AI review posted on the run's own pull request (Node's `AIAgentGitHubAPI`,
//! `/ai-agent-data/post-github-review`). The server picks the repository and the pull
//! request from the run - the worker sends only words - and posts the review on GitHub as
//! the OneUptime GitHub App, as a comment. That is the trust boundary: a worker can post a
//! bad review on the pull request it was given, and nothing else.

use ou_code_host::github::app::ReviewComment;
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
