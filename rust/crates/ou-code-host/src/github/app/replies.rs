//! What the OneUptime GitHub App writes in an issue or pull request's conversation (Node's
//! `GitHubConversation` writes): a comment posted or edited, and a reaction - and what it
//! reads to answer a command: the pull request, and what its author may do in the repository.
//!
//! A write GitHub does not take fails with what GitHub answered - its status, what it
//! said, and when it asked to be asked again ([`GitHubRefusal`]) - so the caller can tell a
//! refusal for good from one that passes (`super::super::write_failure`).

use serde_json::{json, Value};

use super::conversation::{
    read_pull_request, read_pull_request_file, ConversationRepository, PullRequestDetails,
    PullRequestFile, RepositoryPermission, FILES_PER_PAGE,
};
use super::{encode, GitHubApp, ReviewComment, GITHUB_API_VERSION};

/// The permissions of the token a conversation is written with (Node's conversation
/// token, less the contents it never reads here): GitHub routes a pull request's
/// conversation comments through the issues API, a review comment's reactions through the
/// pull requests API, and every installation token needs metadata.
pub const CONVERSATION_WRITE_PERMISSIONS: &[(&str, &str)] = &[
    ("issues", "write"),
    ("pull_requests", "write"),
    ("metadata", "read"),
];

/// A reaction GitHub takes on an issue, a comment or a review comment (`GitHubReaction`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitHubReaction {
    /// Seen, working on it.
    Eyes,
    /// Done.
    Rocket,
    /// Refused, or it failed.
    Confused,
}

impl GitHubReaction {
    /// Its name on the wire.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Eyes => "eyes",
            Self::Rocket => "rocket",
            Self::Confused => "confused",
        }
    }
}

/// What kind of comment a command was written in (`GitHubCommentKind`): it decides where
/// a reaction to it goes. Stored on a run beside the comment's id, so a wire contract.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GitHubCommentKind {
    /// A comment in the issue or pull request's conversation.
    IssueComment,
    /// An inline comment on a pull request's diff.
    ReviewComment,
    /// The body of a submitted review, which has no reactions of its own.
    Review,
}

impl GitHubCommentKind {
    /// Its stored value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::IssueComment => "IssueComment",
            Self::ReviewComment => "ReviewComment",
            Self::Review => "Review",
        }
    }

    /// The kind a stored value names; a run queued before the kind was kept names none, and
    /// its comment was a conversation comment, the only kind reacted on then.
    pub fn from_stored(value: Option<&str>) -> Self {
        match value {
            Some("ReviewComment") => Self::ReviewComment,
            Some("Review") => Self::Review,
            _ => Self::IssueComment,
        }
    }
}

/// What GitHub answered a request it did not do (Node's `HTTPErrorResponse`): its status,
/// what it said, and the headers that say when to ask again.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitHubRefusal {
    /// The HTTP status.
    pub status: u16,
    /// What GitHub said (`HTTPErrorResponse.message`): empty when it said nothing.
    pub message: String,
    /// `Retry-After`: seconds, or an HTTP date.
    pub retry_after: Option<String>,
    /// `X-RateLimit-Remaining`.
    pub rate_limit_remaining: Option<String>,
    /// `X-RateLimit-Reset`: seconds since the epoch.
    pub rate_limit_reset: Option<String>,
}

/// Why a conversation write did not land.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReplyError {
    /// The App is no longer installed on the account (`GitHubInstallationNotFoundError`).
    InstallationNotFound,
    /// GitHub answered, and did not do it.
    Refused(GitHubRefusal),
    /// GitHub was not reached, the App cannot sign, or the answer was none GitHub gives.
    Failed(String),
}

impl std::fmt::Display for ReplyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InstallationNotFound => f.write_str(super::INSTALLATION_NOT_FOUND_MESSAGE),
            Self::Refused(refusal) if refusal.message.is_empty() => {
                write!(f, "GitHub answered {}", refusal.status)
            }
            Self::Refused(refusal) => {
                write!(f, "GitHub answered {}: {}", refusal.status, refusal.message)
            }
            Self::Failed(reason) => f.write_str(reason),
        }
    }
}

impl std::error::Error for ReplyError {}

/// What GitHub answered one request, with the headers a refusal is judged by.
struct Answered {
    status: u16,
    body: Value,
    retry_after: Option<String>,
    rate_limit_remaining: Option<String>,
    rate_limit_reset: Option<String>,
}

impl Answered {
    fn is_success(&self) -> bool {
        (200..300).contains(&self.status)
    }

    fn refusal(self) -> ReplyError {
        ReplyError::Refused(GitHubRefusal {
            status: self.status,
            message: stated_message(&self.body),
            retry_after: self.retry_after,
            rate_limit_remaining: self.rate_limit_remaining,
            rate_limit_reset: self.rate_limit_reset,
        })
    }
}

/// What an error's body says (`HTTPErrorResponse.message`): the first of `data`, `message`
/// and `error` that says something - text, the text under a `message` or `error` in it,
/// or the JSON of what it holds.
pub fn stated_message(body: &Value) -> String {
    for key in ["data", "message", "error"] {
        let said = match body.get(key) {
            None | Some(Value::Null) => String::new(),
            Some(Value::String(text)) => text.clone(),
            Some(Value::Object(nested)) => {
                let message = nested
                    .get("message")
                    .filter(|message| !message.is_null())
                    .or_else(|| nested.get("error"));
                match message {
                    Some(Value::String(text)) if !text.is_empty() => text.clone(),
                    _ => Value::Object(nested.clone()).to_string(),
                }
            }
            Some(other) => other.to_string(),
        };
        if !said.is_empty() {
            return said;
        }
    }
    String::new()
}

/// A header's value, trimmed, when it is text.
fn header(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|value| value.to_str().ok())
        .map(|value| value.trim().to_string())
}

impl GitHubApp {
    /// Sends `request` as every request to GitHub's REST API is sent, and reads the answer
    /// with the headers that say when to ask again.
    async fn send_reading_limits(
        &self,
        request: reqwest::RequestBuilder,
        doing: &str,
    ) -> Result<Answered, ReplyError> {
        let response = request
            .header("Accept", "application/vnd.github+json")
            .header("X-GitHub-Api-Version", GITHUB_API_VERSION)
            .send()
            .await
            .map_err(|error| {
                ReplyError::Failed(format!("{doing} GitHub could not be reached: {error}"))
            })?;
        let status = response.status().as_u16();
        let headers = response.headers().clone();
        let text = response.text().await.unwrap_or_default();
        Ok(Answered {
            status,
            body: serde_json::from_str(&text).unwrap_or(Value::Null),
            retry_after: header(&headers, "retry-after"),
            rate_limit_remaining: header(&headers, "x-ratelimit-remaining"),
            rate_limit_reset: header(&headers, "x-ratelimit-reset"),
        })
    }

    /// A writer of the conversations of `repository`, with a token of its installation
    /// that can write issues and pull requests' conversations (Node's conversation token),
    /// which never leaves this server.
    pub async fn conversation_writer<'a>(
        &'a self,
        repository: ConversationRepository<'_>,
    ) -> Result<ConversationWriter<'a>, ReplyError> {
        let jwt = self
            .app_jwt()
            .map_err(|error| ReplyError::Failed(error.to_string()))?;
        let permissions: serde_json::Map<String, Value> = CONVERSATION_WRITE_PERMISSIONS
            .iter()
            .map(|(name, access)| ((*name).to_string(), json!(access)))
            .collect();
        let installation_id = repository.installation_id;
        let doing =
            format!("OneUptime asked GitHub for a token of installation {installation_id}, and");
        let http = self
            .http()
            .map_err(|error| ReplyError::Failed(error.to_string()))?;
        let answered = self
            .send_reading_limits(
                http.post(format!(
                    "{}/app/installations/{}/access_tokens",
                    self.api_base,
                    encode(installation_id)
                ))
                .bearer_auth(jwt)
                .json(&json!({ "permissions": permissions })),
                &doing,
            )
            .await?;
        if answered.status == 404 {
            return Err(ReplyError::InstallationNotFound);
        }
        if !answered.is_success() {
            return Err(answered.refusal());
        }
        let token = answered
            .body
            .get("token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .map(str::to_string)
            .ok_or_else(|| {
                ReplyError::Failed(format!(
                    "GitHub answered no token for installation {installation_id}."
                ))
            })?;
        Ok(ConversationWriter {
            app: self,
            token,
            repository_url: format!(
                "{}/repos/{}/{}",
                self.api_base,
                encode(repository.organization_name),
                encode(repository.repository_name)
            ),
        })
    }
}

/// A writer of one repository's conversations: the App, with a token of its installation.
pub struct ConversationWriter<'a> {
    app: &'a GitHubApp,
    token: String,
    repository_url: String,
}

/// The token is a credential: only the repository is printed.
impl std::fmt::Debug for ConversationWriter<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConversationWriter")
            .field("repository", &self.repository_url)
            .finish_non_exhaustive()
    }
}

impl ConversationWriter<'_> {
    /// Sends `body` to `path` of the repository with `method`, and fails with what GitHub
    /// said when it did not do it.
    async fn write(
        &self,
        method: reqwest::Method,
        path: &str,
        body: &Value,
        doing: &str,
    ) -> Result<Value, ReplyError> {
        let http = self
            .app
            .http()
            .map_err(|error| ReplyError::Failed(error.to_string()))?;
        let answered = self
            .app
            .send_reading_limits(
                http.request(method, format!("{}{path}", self.repository_url))
                    .bearer_auth(&self.token)
                    .json(body),
                doing,
            )
            .await?;
        if !answered.is_success() {
            return Err(answered.refusal());
        }
        Ok(answered.body)
    }

    /// What GitHub answered for `path` of the repository, or what it said when it refused.
    async fn read(&self, path: &str, doing: &str) -> Result<Value, ReplyError> {
        let http = self
            .app
            .http()
            .map_err(|error| ReplyError::Failed(error.to_string()))?;
        let answered = self
            .app
            .send_reading_limits(
                http.get(format!("{}{path}", self.repository_url))
                    .bearer_auth(&self.token),
                doing,
            )
            .await?;
        if !answered.is_success() {
            return Err(answered.refusal());
        }
        Ok(answered.body)
    }

    /// The pull request `number` (`getPullRequestDetails`).
    pub async fn pull_request(&self, number: i64) -> Result<PullRequestDetails, ReplyError> {
        let pull_request = self
            .read(
                &format!("/pulls/{number}"),
                &format!("OneUptime asked GitHub for pull request #{number}, and"),
            )
            .await?;
        Ok(read_pull_request(&pull_request, number))
    }

    /// What `login` may do in the repository (`getUserRepositoryPermission`): the question
    /// every command is authorized by, as anyone with a GitHub account can comment. GitHub
    /// not answering it is none: a command denied for that is a bad minute, one run for it
    /// a breach.
    pub async fn user_permission(&self, login: &str) -> RepositoryPermission {
        let answered = self
            .read(
                &format!("/collaborators/{}/permission", encode(login)),
                "OneUptime asked GitHub what a person may do in the repository, and",
            )
            .await;
        match answered {
            Ok(answer) => RepositoryPermission::read(&answer),
            Err(error) => {
                // 404 is GitHub's answer for "not a collaborator": no error worth a warning.
                if !matches!(&error, ReplyError::Refused(refusal) if refusal.status == 404) {
                    tracing::warn!(
                        "Could not read the GitHub repository permission for {login}: {error}"
                    );
                }
                RepositoryPermission::None
            }
        }
    }

    /// Posts `body` as a comment on the issue or pull request `number` (`createIssueComment`)
    /// and answers the comment's id.
    pub async fn create_issue_comment(&self, number: i64, body: &str) -> Result<i64, ReplyError> {
        let comment = self
            .write(
                reqwest::Method::POST,
                &format!("/issues/{number}/comments"),
                &json!({ "body": body }),
                "OneUptime asked GitHub to post a comment, and",
            )
            .await?;
        Ok(comment.get("id").and_then(Value::as_i64).unwrap_or(0))
    }

    /// Replaces the text of the App's own comment `comment_id` (`updateIssueComment`): one
    /// comment per command, edited as the run moves, not a status log.
    pub async fn update_issue_comment(
        &self,
        comment_id: i64,
        body: &str,
    ) -> Result<(), ReplyError> {
        self.write(
            reqwest::Method::PATCH,
            &format!("/issues/comments/{comment_id}"),
            &json!({ "body": body }),
            "OneUptime asked GitHub to edit its comment, and",
        )
        .await
        .map(|_| ())
    }

    /// Reacts on the comment `comment_id` of `kind`, written on the issue or pull request
    /// `number` (`addReactionToComment`): a review comment's reactions are on the pull
    /// requests API, and a submitted review has none, so its reaction goes on the pull
    /// request. A reaction is never worth failing anything over: whether it landed is all
    /// this answers.
    pub async fn add_reaction_to_comment(
        &self,
        number: i64,
        comment_id: i64,
        kind: GitHubCommentKind,
        reaction: GitHubReaction,
    ) -> bool {
        let comments = match kind {
            GitHubCommentKind::Review => return self.add_reaction_to_issue(number, reaction).await,
            GitHubCommentKind::ReviewComment => "pulls/comments",
            GitHubCommentKind::IssueComment => "issues/comments",
        };
        self.react(&format!("/{comments}/{comment_id}/reactions"), reaction)
            .await
    }

    /// Reacts on the issue or pull request `number` itself (`addReactionToIssue`).
    pub async fn add_reaction_to_issue(&self, number: i64, reaction: GitHubReaction) -> bool {
        self.react(&format!("/issues/{number}/reactions"), reaction)
            .await
    }

    async fn react(&self, path: &str, reaction: GitHubReaction) -> bool {
        match self
            .write(
                reqwest::Method::POST,
                path,
                &json!({ "content": reaction.as_str() }),
                "OneUptime asked GitHub to add a reaction, and",
            )
            .await
        {
            Ok(_) => true,
            Err(error) => {
                tracing::debug!("Could not add a GitHub reaction: {error}");
                false
            }
        }
    }
}

/// A comment the App wrote, as GitHub answered it (`GitHubIssueComment`): its id and its page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenComment {
    pub comment_id: i64,
    pub html_url: String,
}

/// A comment as GitHub answered one it wrote; an answer naming no comment is none.
fn read_written_comment(comment: &Value) -> Result<WrittenComment, ReplyError> {
    let comment_id = comment
        .get("id")
        .and_then(Value::as_i64)
        .filter(|id| *id > 0)
        .ok_or_else(|| {
            ReplyError::Failed("GitHub did not say which comment it wrote.".to_string())
        })?;
    Ok(WrittenComment {
        comment_id,
        html_url: comment
            .get("html_url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
    })
}

/// Whether anyone on the internet can read a repository, as GitHub answers it
/// (`readIsPublic`): `visibility` says public, private or internal; older answers carry only
/// `private`. None when it says neither.
pub fn read_is_public(repository: &Value) -> Option<bool> {
    match repository
        .get("visibility")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_lowercase()
        .as_str()
    {
        "public" => Some(true),
        "private" | "internal" => Some(false),
        _ => repository
            .get("private")
            .and_then(Value::as_bool)
            .map(|is_private| !is_private),
    }
}

impl ConversationWriter<'_> {
    /// Posts `body` as a comment on the issue or pull request `number` (`createIssueComment`),
    /// answering the comment with its page.
    pub async fn post_comment(
        &self,
        number: i64,
        body: &str,
    ) -> Result<WrittenComment, ReplyError> {
        let comment = self
            .write(
                reqwest::Method::POST,
                &format!("/issues/{number}/comments"),
                &json!({ "body": body }),
                "OneUptime asked GitHub to post a comment, and",
            )
            .await?;
        read_written_comment(&comment)
    }

    /// Replaces the text of the App's own comment `comment_id` (`updateIssueComment`),
    /// answering it with its page.
    pub async fn edit_comment(
        &self,
        comment_id: i64,
        body: &str,
    ) -> Result<WrittenComment, ReplyError> {
        let comment = self
            .write(
                reqwest::Method::PATCH,
                &format!("/issues/comments/{comment_id}"),
                &json!({ "body": body }),
                "OneUptime asked GitHub to edit its comment, and",
            )
            .await?;
        read_written_comment(&comment)
    }

    /// The first `max_files` files the pull request `number` changes (`listPullRequestFiles`).
    pub async fn pull_request_files(
        &self,
        number: i64,
        max_files: usize,
    ) -> Result<Vec<PullRequestFile>, ReplyError> {
        let mut files: Vec<PullRequestFile> = Vec::new();
        let mut page = 1;
        while files.len() < max_files {
            let answered = self
                .read(
                    &format!("/pulls/{number}/files?per_page={FILES_PER_PAGE}&page={page}"),
                    &format!("OneUptime asked GitHub for the files of pull request #{number}, and"),
                )
                .await?;
            let page_files = answered.as_array().cloned().unwrap_or_default();
            files.extend(page_files.iter().map(read_pull_request_file));
            if page_files.len() < FILES_PER_PAGE {
                break;
            }
            page += 1;
        }
        files.truncate(max_files);
        Ok(files)
    }

    /// Whether anyone on the internet can read the repository (`isRepositoryPublic`): none
    /// when GitHub could not say, which a caller deciding what to post reads as public.
    pub async fn is_repository_public(&self) -> Option<bool> {
        match self
            .read(
                "",
                "OneUptime asked GitHub whether the repository is public, and",
            )
            .await
        {
            Ok(repository) => read_is_public(&repository),
            Err(error) => {
                tracing::debug!("Could not read whether a GitHub repository is public: {error}");
                None
            }
        }
    }

    /// A review whose comments are all it is for (`createPullRequestReview` with
    /// `isOnlyItsComments`): each comment on its line of the pull request `number` at
    /// `commit_sha`, a comment only. It is never posted without them: GitHub refusing one
    /// (422) refuses the review. Answers where it is read.
    pub async fn create_review_of_lines(
        &self,
        number: i64,
        commit_sha: &str,
        body: &str,
        comments: &[ReviewComment],
    ) -> Result<String, ReplyError> {
        let mut review = json!({
            "body": body,
            "event": "COMMENT",
            "comments": comments
                .iter()
                .map(|comment| json!({
                    "path": comment.path,
                    "line": comment.line,
                    "side": "RIGHT",
                    "body": comment.body,
                }))
                .collect::<Vec<_>>(),
        });
        if !commit_sha.is_empty() {
            if let Some(fields) = review.as_object_mut() {
                fields.insert("commit_id".to_string(), json!(commit_sha));
            }
        }
        let answer = self
            .write(
                reqwest::Method::POST,
                &format!("/pulls/{number}/reviews"),
                &review,
                "OneUptime asked GitHub to post the suggested changes, and",
            )
            .await?;
        Ok(answer
            .get("html_url")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_github_said_is_read_as_node_reads_an_error_response() {
        assert_eq!(
            stated_message(&json!({ "message": "Not Found", "documentation_url": "x" })),
            "Not Found"
        );
        assert_eq!(
            stated_message(&json!({ "error": { "message": "Bad gateway" } })),
            "Bad gateway"
        );
        assert_eq!(
            stated_message(&json!({ "error": { "code": 42 } })),
            r#"{"code":42}"#
        );
        assert_eq!(stated_message(&json!({ "message": 3 })), "3");
        assert_eq!(stated_message(&json!({ "message": "" })), "");
        assert_eq!(stated_message(&Value::Null), "");
    }

    #[test]
    fn a_comment_kind_is_read_from_what_a_run_keeps() {
        assert_eq!(
            GitHubCommentKind::from_stored(Some("ReviewComment")),
            GitHubCommentKind::ReviewComment
        );
        assert_eq!(
            GitHubCommentKind::from_stored(Some("Review")),
            GitHubCommentKind::Review
        );
        assert_eq!(
            GitHubCommentKind::from_stored(None),
            GitHubCommentKind::IssueComment
        );
        assert_eq!(
            GitHubCommentKind::from_stored(Some("Other")),
            GitHubCommentKind::IssueComment
        );
        assert_eq!(GitHubReaction::Rocket.as_str(), "rocket");
    }

    #[test]
    fn a_refusal_reads_as_github_answered_it() {
        let refusal = ReplyError::Refused(GitHubRefusal {
            status: 502,
            ..GitHubRefusal::default()
        });
        assert_eq!(refusal.to_string(), "GitHub answered 502");
        let said = ReplyError::Refused(GitHubRefusal {
            status: 404,
            message: "Not Found".to_string(),
            ..GitHubRefusal::default()
        });
        assert_eq!(said.to_string(), "GitHub answered 404: Not Found");
    }
}
