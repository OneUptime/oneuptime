//! Where a production review reads its pull request, and keeps its comment (Node's
//! `ProductionReviewHost`).
//!
//! A review reads the same things on every host that has pull requests - the pull request
//! (open, a draft, its head, from a fork), the files it changes with their diff, whether the
//! repository is public - and keeps one comment on it, edited in place. Only where they come
//! from differs:
//!
//! - GitHub: the GitHub App's installation the project is bound to;
//! - GitLab: the repository's connection - its access token - and GitLab's API (merge
//!   requests, their notes);
//! - Forgejo and Gitea: the repository's connection and their API (pull requests, their issue
//!   comments).
//!
//! A leak's suggested change goes on its line in each host's own review comments: a GitHub
//! review, a GitLab diff discussion, a Forgejo or Gitea review - as a block its author can
//! apply where the host applies one, else as a diff. GitLab, Forgejo and Gitea send OneUptime
//! no webhooks: their pull requests are found by the poll, which also asks the host who may
//! write to the repository ([`PolledReviewHost`]).

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_code_host::github::app::check_runs::{
    CheckRunContent, CheckRunWrite, CheckRunWritten, CHECKS_PERMISSION_MISSING_NAMESPACE,
    CHECKS_PERMISSION_MISSING_SECONDS,
};
use ou_code_host::github::app::conversation::{
    ConversationRepository, PullRequestDetails, PullRequestFile,
};
use ou_code_host::github::app::replies::{ConversationWriter, ReplyError};
use ou_code_host::github::app::{GitHubApp, GitHubAppError, ReviewComment};
use ou_code_host::github::binding::is_installation_bound_to_project;
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::hosts::http::{CodeHostHttpError, CodeHostHttpErrorKind};
use ou_code_host::hosts::reviews::applies_suggestions;
use ou_code_host::hosts::types::{
    CodeHostChangedFile, CodeHostChangedFiles, CodeHostComment, CodeHostLineComment,
    CodeHostPullRequestDetails,
};
use ou_code_host::kind::CodeRepositoryType;
use ou_db_pg::PgService;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::code_host_commits::{ConnectionCommitReader, GitHubCommitReader};
use crate::code_webhooks::github::read_app_slug;
use crate::suspect_commits::CommitReader;

/// The branches AI pushes its work to start with this (`ONEUPTIME_BRANCH_PREFIX`).
pub const ONEUPTIME_BRANCH_PREFIX: &str = "oneuptime-";

/// The open merge requests the poll reads at once on GitLab: a page (`GITLAB_POLL_PAGE_SIZE`).
pub const GITLAB_POLL_PAGE_SIZE: usize = 100;

/// The pages of pull requests the poll reads at most on Forgejo and Gitea
/// (`FORGEJO_POLL_MAX_PAGES`).
pub const FORGEJO_POLL_MAX_PAGES: i64 = 3;

/// What a suggested change on its line is written as on a host (`LineSuggestionFormat`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LineSuggestionFormat {
    /// A ```suggestion block its author can apply: GitHub's, and Forgejo's from version 18.
    Suggestion,
    /// GitLab's ```suggestion:-0+0 block.
    GitLabSuggestion,
    /// The change as a diff, where the host applies none (Gitea, Forgejo before 18).
    Diff,
}

/// One suggested change on its line: the point it is of, and the comment (`LineSuggestion`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LineSuggestion {
    pub key: String,
    pub comment: CodeHostLineComment,
}

/// The open pull requests that changed after a time - and, when the host listed them oldest
/// first and stopped at a page, the time to go on from (`UpdatedPullRequests`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UpdatedPullRequests {
    pub pull_requests: Vec<CodeHostPullRequestDetails>,
    pub continue_from: Option<DateTime<Utc>>,
}

/// What a host says of whether a pull request's author may write to the repository
/// (`AuthorWriteAccess`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorWriteAccess {
    /// Developer or more on GitLab; write, admin or owner on Forgejo and Gitea.
    CanWrite,
    /// Less than that, or not a member at all.
    CannotWrite,
    /// The host will not say: Forgejo and Gitea tell another user's permission only to the
    /// repository's administrators. The poll then goes by the pull request's branch, which only
    /// someone who can write could push.
    NotSaid,
}

/// Why a host did not do what a review asked of it: its kind, and what it said.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewHostError {
    pub kind: ReviewHostErrorKind,
    pub message: String,
}

/// What kind of refusal a host's was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewHostErrorKind {
    /// The token was refused (401).
    Unauthorized,
    /// The token may not do this (403).
    Forbidden,
    /// Nothing is there (404).
    NotFound,
    /// Anything else: the host could not be reached, refused it for another reason, or
    /// answered something else.
    Other,
}

impl std::fmt::Display for ReviewHostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ReviewHostError {}

impl ReviewHostError {
    fn other(message: impl Into<String>) -> Self {
        Self {
            kind: ReviewHostErrorKind::Other,
            message: message.into(),
        }
    }

    /// Whether the host said there is no such pull request (`isPullRequestNotFound`).
    pub fn is_not_found(&self) -> bool {
        self.kind == ReviewHostErrorKind::NotFound
    }

    /// Whether the host refused to let the token comment (403, `isCommentRefusal`): the token
    /// may not write there, which trying again does not change.
    pub fn is_comment_refusal(&self) -> bool {
        self.kind == ReviewHostErrorKind::Forbidden
    }

    /// Whether a refusal of one comment refuses every one after it
    /// (`isRefusalOfEveryComment`): the token refused (401), or not allowed to comment there
    /// (403) - unlike a line the host cannot place (400), which is that comment's alone.
    pub fn is_refusal_of_every_comment(&self) -> bool {
        matches!(
            self.kind,
            ReviewHostErrorKind::Unauthorized | ReviewHostErrorKind::Forbidden
        )
    }
}

impl From<CodeHostHttpError> for ReviewHostError {
    fn from(error: CodeHostHttpError) -> Self {
        let kind = match error.kind {
            CodeHostHttpErrorKind::Unauthorized => ReviewHostErrorKind::Unauthorized,
            CodeHostHttpErrorKind::Forbidden => ReviewHostErrorKind::Forbidden,
            CodeHostHttpErrorKind::NotFound => ReviewHostErrorKind::NotFound,
            _ => ReviewHostErrorKind::Other,
        };
        Self {
            kind,
            message: error.message,
        }
    }
}

impl From<ReplyError> for ReviewHostError {
    fn from(error: ReplyError) -> Self {
        let kind = match &error {
            ReplyError::Refused(refusal) => match refusal.status {
                401 => ReviewHostErrorKind::Unauthorized,
                403 => ReviewHostErrorKind::Forbidden,
                404 => ReviewHostErrorKind::NotFound,
                _ => ReviewHostErrorKind::Other,
            },
            ReplyError::InstallationNotFound | ReplyError::Failed(_) => ReviewHostErrorKind::Other,
        };
        Self {
            kind,
            message: error.to_string(),
        }
    }
}

impl From<GitHubAppError> for ReviewHostError {
    fn from(error: GitHubAppError) -> Self {
        Self::other(error.to_string())
    }
}

/// Where a production review reads its pull request and posts its comment
/// (`ProductionReviewHost`).
#[async_trait]
pub trait ProductionReviewHost: Send + Sync {
    /// The host.
    fn provider(&self) -> CodeRepositoryType;

    /// The host's word for a pull request: "merge request" on GitLab.
    fn pull_request_term(&self) -> &'static str {
        self.provider().pull_request_term()
    }

    /// The pull request `number`, as it is now.
    async fn get_pull_request(
        &self,
        number: u64,
    ) -> Result<CodeHostPullRequestDetails, ReviewHostError>;

    /// The files `pull_request` changes, with their diff, as far as `max_files`.
    async fn list_files(
        &self,
        pull_request: &CodeHostPullRequestDetails,
        max_files: usize,
    ) -> Result<CodeHostChangedFiles, ReviewHostError>;

    /// Whether anyone on the internet can read the repository: none when the host could not
    /// say, which a caller deciding what to post reads as public.
    async fn is_repository_public(&self) -> Option<bool>;

    /// The review's one comment: the one there edited in place, or written when there is none,
    /// or when the one there is gone (someone deleted it, an ordinary thing to do to a bot's
    /// comment).
    async fn write_comment(
        &self,
        pull_request_number: u64,
        pull_request_url: &str,
        comment_id: Option<i64>,
        body: &str,
    ) -> Result<CodeHostComment, ReviewHostError>;

    /// What someone types on the pull request to ask for a review on the host itself
    /// ("@oneuptime production review"), or none where OneUptime reads no commands.
    async fn review_command(&self) -> Option<String> {
        None
    }

    /// GitHub only: whether the review is a check run on the pull request's head too.
    fn writes_check_runs(&self) -> bool {
        false
    }

    /// GitHub only: the review as a check run on the pull request's head - written, or the one
    /// of the same head edited in place. None when the App may not write checks there.
    async fn write_check_run(
        &self,
        check_run_id: Option<i64>,
        check_run_head_sha: Option<&str>,
        content: &CheckRunContent,
    ) -> Result<Option<CheckRunWritten>, ReviewHostError> {
        let _ = (check_run_id, check_run_head_sha, content);
        Ok(None)
    }

    /// GitLab, Forgejo and Gitea, which have no check runs OneUptime writes: whether the review
    /// writes a commit status on the pull request's head.
    fn writes_commit_statuses(&self) -> bool {
        false
    }

    /// The review's commit status on the pull request's head: success, or failed when the
    /// change leaks sensitive data the repository fails its check on.
    async fn write_commit_status(
        &self,
        head_sha: &str,
        is_failure: bool,
        name: &str,
        description: &str,
        target_url: &str,
    ) -> Result<(), ReviewHostError> {
        let _ = (head_sha, is_failure, name, description, target_url);
        Ok(())
    }

    /// Whether suggested changes go on their lines with the host's own review comments.
    fn writes_suggestions(&self) -> bool {
        false
    }

    /// Suggested changes, each on the line it changes: GitHub's and Forgejo's or Gitea's as one
    /// review of the pull request, which the host takes whole or refuses; GitLab's as a diff
    /// discussion each, which it takes or refuses one by one. Answers the keys of the
    /// suggestions the host took.
    async fn write_suggestions(
        &self,
        pull_request: &CodeHostPullRequestDetails,
        body: &str,
        suggestions: &[LineSuggestion],
    ) -> Result<Vec<String>, ReviewHostError> {
        let _ = (pull_request, body, suggestions);
        Ok(Vec::new())
    }

    /// What a suggested change on its line is written as on this host.
    async fn line_suggestion_format(&self) -> LineSuggestionFormat {
        LineSuggestionFormat::Suggestion
    }

    /// The repository's history, for the commits OneUptime suspects.
    fn commit_reader(&self) -> Option<Box<dyn CommitReader>> {
        None
    }
}

/// A host whose pull requests the poll finds: GitLab, Forgejo, Gitea (`PolledReviewHost`).
#[async_trait]
pub trait PolledReviewHost: ProductionReviewHost {
    /// The open pull requests that changed after `updated_after`.
    async fn list_updated_pull_requests(
        &self,
        updated_after: DateTime<Utc>,
    ) -> Result<UpdatedPullRequests, ReviewHostError>;

    /// Whether `pull_request`'s author may write to the repository.
    async fn author_write_access(
        &self,
        pull_request: &CodeHostPullRequestDetails,
    ) -> Result<AuthorWriteAccess, ReviewHostError>;

    /// Whether OneUptime opened the pull request itself: its account (the token's) wrote it, on
    /// one of the branches AI pushes.
    fn is_own_pull_request(&self, pull_request: &CodeHostPullRequestDetails) -> bool;
}

/// Whether a login is a bot's (`isBotLogin`): a GitHub-style `[bot]`, a GitLab project or
/// group access token's own user (`project_42_bot_1a2b...`), or one named as a bot
/// (`renovate-bot`, `deploy_bot`). The poll reviews no bot's pull request on its own.
pub fn is_bot_login(login: Option<&str>) -> bool {
    let name = login.unwrap_or_default().trim().to_lowercase();
    if name.is_empty() {
        return false;
    }
    if name.ends_with("[bot]") || name.ends_with("-bot") || name.ends_with("_bot") {
        return true;
    }
    // GitLab's access token users: project_<id>_bot_<hash>, group_<id>_bot_<hash>.
    ["project_", "group_"].iter().any(|prefix| {
        let Some(rest) = name.strip_prefix(prefix) else {
            return false;
        };
        let Some(underscore) = rest.find('_').filter(|at| *at > 0) else {
            return false;
        };
        rest[..underscore].bytes().all(|byte| byte.is_ascii_digit())
            && rest[underscore..].starts_with("_bot")
    })
}

/// A GitHub pull request's details, as every host gives them (`fromGitHubPullRequest`).
pub fn from_github_pull_request(
    pull_request: &PullRequestDetails,
    organization_name: &str,
    repository_name: &str,
) -> CodeHostPullRequestDetails {
    CodeHostPullRequestDetails {
        number: pull_request.number,
        title: pull_request.title.clone(),
        is_open: pull_request.state == "open",
        is_merged: pull_request.is_merged,
        is_draft: pull_request.is_draft,
        html_url: pull_request.html_url.clone(),
        author_login: pull_request.author_login.clone(),
        author_id: String::new(),
        head_sha: pull_request.head_sha.clone(),
        head_ref_name: pull_request.head_ref_name.clone(),
        base_ref_name: pull_request.base_ref_name.clone(),
        is_from_fork: pull_request.is_from_fork(organization_name, repository_name),
        changed_files_count: u64::try_from(pull_request.changed_files_count).unwrap_or(0),
        changed_line_count: u64::try_from(pull_request.additions + pull_request.deletions)
            .unwrap_or(0),
        updated_at: String::new(),
        labels: pull_request.labels.clone(),
        body: Some(pull_request.body.clone()).filter(|body| !body.is_empty()),
        diff_refs: None,
    }
}

/// A file a GitHub pull request changes, as every host gives it.
fn from_github_file(file: PullRequestFile) -> CodeHostChangedFile {
    CodeHostChangedFile {
        filename: file.filename,
        previous_filename: file.previous_filename,
        status: file.status,
        additions: u64::try_from(file.additions).unwrap_or(0),
        deletions: u64::try_from(file.deletions).unwrap_or(0),
        patch: file.patch,
    }
}

/// `files` as far as `max_files`, saying there are more when the pull request counts more.
fn with_more(listed: CodeHostChangedFiles, changed_files_count: u64) -> CodeHostChangedFiles {
    let has_more = listed.has_more
        || changed_files_count > u64::try_from(listed.files.len()).unwrap_or(u64::MAX);
    CodeHostChangedFiles {
        files: listed.files,
        has_more,
    }
}

/// A pull request's number as a host's API takes it.
fn host_number(number: u64) -> i64 {
    i64::try_from(number).unwrap_or(i64::MAX)
}

/// A GitHub repository, as the App's installation reaches it (`GitHubReviewedRepository`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubReviewedRepository {
    pub installation_id: String,
    pub organization_name: String,
    pub repository_name: String,
}

/// A GitHub repository's review host, through the App's installation
/// (`ProductionReviewHosts.gitHub`).
pub struct GitHubReviewHost {
    app: Arc<GitHubApp>,
    repository: GitHubReviewedRepository,
    /// What people type after the "@" to address the App, when known.
    app_slug: Option<String>,
    /// The App's configured name (`GITHUB_APP_NAME`): its slug is the command's when GitHub
    /// cannot say the App's own.
    app_name: Option<String>,
    /// Where an installation's refusal of Checks: write is kept a while.
    cache: Option<Arc<dyn CacheBackend>>,
}

/// The App and the cache are not printed.
impl std::fmt::Debug for GitHubReviewHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GitHubReviewHost")
            .field("repository", &self.repository)
            .finish_non_exhaustive()
    }
}

impl GitHubReviewHost {
    /// `repository`, through `app`; the review command named after `app_slug`; Checks: write
    /// refusals kept in `cache`.
    pub fn new(
        app: Arc<GitHubApp>,
        repository: GitHubReviewedRepository,
        app_slug: Option<String>,
        cache: Option<Arc<dyn CacheBackend>>,
    ) -> Self {
        Self {
            app,
            repository,
            app_slug: app_slug.filter(|slug| !slug.is_empty()),
            app_name: None,
            cache,
        }
    }

    /// Names the review command after the App's own slug, read from GitHub and kept in the
    /// cache for a day as a mention's is, or `name`'s when GitHub cannot say - when no slug was
    /// given.
    #[must_use]
    pub fn with_app_name(mut self, name: Option<String>) -> Self {
        self.app_name = name.filter(|name| !name.trim().is_empty());
        self
    }

    fn conversation(&self) -> ConversationRepository<'_> {
        ConversationRepository {
            installation_id: &self.repository.installation_id,
            organization_name: &self.repository.organization_name,
            repository_name: &self.repository.repository_name,
        }
    }

    async fn writer(&self) -> Result<ConversationWriter<'_>, ReviewHostError> {
        Ok(self.app.conversation_writer(self.conversation()).await?)
    }

    fn checks_missing_key(&self) -> String {
        format!(
            "{CHECKS_PERMISSION_MISSING_NAMESPACE}-{}",
            self.repository.installation_id
        )
    }

    /// Whether this installation refused Checks: write a while ago (`isPermissionKnownMissing`):
    /// a cache that is down asks GitHub, as if nothing were kept.
    async fn is_checks_permission_known_missing(&self) -> bool {
        let Some(cache) = &self.cache else {
            return false;
        };
        match cache.get(&self.checks_missing_key()).await {
            Ok(value) => value.is_some_and(|value| !value.is_empty()),
            Err(error) => {
                tracing::debug!(
                    "Could not read whether a GitHub App installation writes checks: {error}"
                );
                false
            }
        }
    }

    async fn note_checks_permission_missing(&self) {
        let Some(cache) = &self.cache else {
            return;
        };
        if let Err(error) = cache
            .set(
                &self.checks_missing_key(),
                "1".to_string(),
                Duration::from_secs(CHECKS_PERMISSION_MISSING_SECONDS),
            )
            .await
        {
            tracing::debug!(
                "Could not keep that a GitHub App installation writes no checks: {error}"
            );
        }
    }
}

/// The comment edited in place when there is one, else written - and written when the edit
/// fails: the comment is gone, or no longer editable (`editOrWrite`).
async fn edit_or_write<Edit, Write>(
    comment_id: Option<i64>,
    edit: Edit,
    write: Write,
) -> Result<CodeHostComment, ReviewHostError>
where
    Edit: std::future::Future<Output = Result<CodeHostComment, ReviewHostError>>,
    Write: std::future::Future<Output = Result<CodeHostComment, ReviewHostError>>,
{
    if let Some(comment_id) = comment_id {
        match edit.await {
            Ok(comment) => return Ok(comment),
            Err(error) => tracing::info!(
                "Production review: its comment {comment_id} could not be edited ({error}); writing a new one."
            ),
        }
    }
    write.await
}

#[async_trait]
impl ProductionReviewHost for GitHubReviewHost {
    fn provider(&self) -> CodeRepositoryType {
        CodeRepositoryType::GitHub
    }

    async fn get_pull_request(
        &self,
        number: u64,
    ) -> Result<CodeHostPullRequestDetails, ReviewHostError> {
        let pull_request = self
            .writer()
            .await?
            .pull_request(host_number(number))
            .await?;
        Ok(from_github_pull_request(
            &pull_request,
            &self.repository.organization_name,
            &self.repository.repository_name,
        ))
    }

    async fn list_files(
        &self,
        pull_request: &CodeHostPullRequestDetails,
        max_files: usize,
    ) -> Result<CodeHostChangedFiles, ReviewHostError> {
        let files = self
            .writer()
            .await?
            .pull_request_files(pull_request.number, max_files)
            .await?;
        Ok(with_more(
            CodeHostChangedFiles {
                files: files.into_iter().map(from_github_file).collect(),
                has_more: false,
            },
            pull_request.changed_files_count,
        ))
    }

    async fn is_repository_public(&self) -> Option<bool> {
        match self.writer().await {
            Ok(writer) => writer.is_repository_public().await,
            Err(error) => {
                tracing::debug!("Could not read whether a GitHub repository is public: {error}");
                None
            }
        }
    }

    async fn write_comment(
        &self,
        pull_request_number: u64,
        _pull_request_url: &str,
        comment_id: Option<i64>,
        body: &str,
    ) -> Result<CodeHostComment, ReviewHostError> {
        let writer = self.writer().await?;
        let written =
            |written: ou_code_host::github::app::replies::WrittenComment| CodeHostComment {
                comment_id: written.comment_id,
                html_url: written.html_url,
            };
        edit_or_write(
            comment_id,
            async {
                let id = comment_id.unwrap_or_default();
                Ok(written(writer.edit_comment(id, body).await?))
            },
            async {
                Ok(written(
                    writer
                        .post_comment(host_number(pull_request_number), body)
                        .await?,
                ))
            },
        )
        .await
    }

    async fn review_command(&self) -> Option<String> {
        // As GitHub names the App (`getAppSlug`), asked once a day where the cache is.
        let slug = match (&self.app_slug, &self.cache) {
            (Some(slug), _) => Some(slug.clone()),
            (None, Some(cache)) => {
                read_app_slug(&self.app, cache.as_ref(), self.app_name.as_deref()).await
            }
            (None, None) => None,
        };
        slug.map(|slug| format!("@{slug} production review"))
    }

    fn writes_check_runs(&self) -> bool {
        true
    }

    async fn write_check_run(
        &self,
        check_run_id: Option<i64>,
        check_run_head_sha: Option<&str>,
        content: &CheckRunContent,
    ) -> Result<Option<CheckRunWritten>, ReviewHostError> {
        if self.is_checks_permission_known_missing().await {
            return Ok(None);
        }
        match self
            .app
            .write_check_run(
                self.conversation(),
                check_run_id,
                check_run_head_sha,
                content,
            )
            .await?
        {
            CheckRunWrite::Written(written) => Ok(Some(written)),
            CheckRunWrite::PermissionMissing => {
                self.note_checks_permission_missing().await;
                tracing::debug!(
                    installation_id = %self.repository.installation_id,
                    "GitHub App installation does not grant Checks: write, so the production review writes no check run."
                );
                Ok(None)
            }
        }
    }

    fn writes_suggestions(&self) -> bool {
        true
    }

    async fn write_suggestions(
        &self,
        pull_request: &CodeHostPullRequestDetails,
        body: &str,
        suggestions: &[LineSuggestion],
    ) -> Result<Vec<String>, ReviewHostError> {
        let comments: Vec<ReviewComment> = suggestions
            .iter()
            .map(|suggestion| ReviewComment {
                path: suggestion.comment.path.clone(),
                line: suggestion.comment.line,
                body: suggestion.comment.body.clone(),
            })
            .collect();
        self.writer()
            .await?
            .create_review_of_lines(pull_request.number, &pull_request.head_sha, body, &comments)
            .await?;
        Ok(suggestions
            .iter()
            .map(|suggestion| suggestion.key.clone())
            .collect())
    }

    async fn line_suggestion_format(&self) -> LineSuggestionFormat {
        LineSuggestionFormat::Suggestion
    }

    fn commit_reader(&self) -> Option<Box<dyn CommitReader>> {
        Some(Box::new(GitHubCommitReader::new(
            Arc::clone(&self.app),
            &self.repository.installation_id,
            &self.repository.organization_name,
            &self.repository.repository_name,
        )))
    }
}

/// A GitLab project's, or a Forgejo or Gitea repository's, review host, through its
/// connection's access token (`ProductionReviewHosts.gitLab`, `.forgejo`): one call at a time,
/// each answer settled on the connection.
pub struct ConnectionReviewHost {
    api: Arc<Mutex<CodeHostConnectionApi>>,
    provider: CodeRepositoryType,
    account_login: Option<String>,
}

impl std::fmt::Debug for ConnectionReviewHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ConnectionReviewHost")
            .field("provider", &self.provider)
            .finish_non_exhaustive()
    }
}

impl ConnectionReviewHost {
    /// The host `api`'s repository is on: GitLab's or Forgejo's API; none for any other.
    pub fn new(api: CodeHostConnectionApi) -> Option<Self> {
        let provider = if api.gitlab.is_some() {
            CodeRepositoryType::GitLab
        } else if api.forgejo.is_some() {
            CodeRepositoryType::Forgejo
        } else {
            return None;
        };
        Some(Self {
            account_login: api.account_login.clone(),
            provider,
            api: Arc::new(Mutex::new(api)),
        })
    }
}

/// What a connection's API has none of.
fn not_on_this_host() -> ReviewHostError {
    ReviewHostError::other("This repository's Git server has no API OneUptime reads that with.")
}

#[async_trait]
impl ProductionReviewHost for ConnectionReviewHost {
    fn provider(&self) -> CodeRepositoryType {
        self.provider
    }

    async fn get_pull_request(
        &self,
        number: u64,
    ) -> Result<CodeHostPullRequestDetails, ReviewHostError> {
        Ok(self
            .api
            .lock()
            .await
            .pull_request(host_number(number))
            .await?)
    }

    async fn list_files(
        &self,
        pull_request: &CodeHostPullRequestDetails,
        max_files: usize,
    ) -> Result<CodeHostChangedFiles, ReviewHostError> {
        let listed = self
            .api
            .lock()
            .await
            .pull_request_files(pull_request.number, max_files)
            .await?;
        Ok(with_more(listed, pull_request.changed_files_count))
    }

    async fn is_repository_public(&self) -> Option<bool> {
        let api = self.api.lock().await;
        match (&api.gitlab, &api.forgejo) {
            (Some(gitlab), _) => gitlab.is_project_public(&api.gitlab_project).await,
            (None, Some(forgejo)) => forgejo.is_repository_public(&api.owner, &api.name).await,
            (None, None) => None,
        }
    }

    async fn write_comment(
        &self,
        pull_request_number: u64,
        pull_request_url: &str,
        comment_id: Option<i64>,
        body: &str,
    ) -> Result<CodeHostComment, ReviewHostError> {
        let number = host_number(pull_request_number);
        let api = &self.api;
        edit_or_write(
            comment_id,
            async {
                let id = comment_id.unwrap_or_default();
                let mut api = api.lock().await;
                let edited = match (&api.gitlab, &api.forgejo) {
                    (Some(gitlab), _) => {
                        gitlab
                            .update_merge_request_note(
                                &api.gitlab_project,
                                number,
                                id,
                                body,
                                pull_request_url,
                            )
                            .await
                    }
                    (None, Some(forgejo)) => {
                        forgejo
                            .update_issue_comment(&api.owner, &api.name, id, body)
                            .await
                    }
                    (None, None) => return Err(not_on_this_host()),
                };
                Ok(api.settle(edited).await?)
            },
            async {
                let mut api = api.lock().await;
                let written = match (&api.gitlab, &api.forgejo) {
                    (Some(gitlab), _) => {
                        gitlab
                            .create_merge_request_note(
                                &api.gitlab_project,
                                number,
                                body,
                                pull_request_url,
                            )
                            .await
                    }
                    (None, Some(forgejo)) => {
                        forgejo
                            .create_issue_comment(&api.owner, &api.name, number, body)
                            .await
                    }
                    (None, None) => return Err(not_on_this_host()),
                };
                Ok(api.settle(written).await?)
            },
        )
        .await
    }

    fn writes_commit_statuses(&self) -> bool {
        true
    }

    async fn write_commit_status(
        &self,
        head_sha: &str,
        is_failure: bool,
        name: &str,
        description: &str,
        target_url: &str,
    ) -> Result<(), ReviewHostError> {
        let mut api = self.api.lock().await;
        let written = match (&api.gitlab, &api.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .set_commit_status(
                        &api.gitlab_project,
                        head_sha,
                        is_failure,
                        name,
                        description,
                        target_url,
                    )
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .set_commit_status(
                        &api.owner,
                        &api.name,
                        head_sha,
                        is_failure,
                        name,
                        description,
                        target_url,
                    )
                    .await
            }
            (None, None) => return Err(not_on_this_host()),
        };
        Ok(api.settle(written).await?)
    }

    fn writes_suggestions(&self) -> bool {
        true
    }

    /// GitLab: each suggestion as a discussion on its line of the diff the review read, one at
    /// a time - one GitLab refuses is left to the comment's diff, the rest still posted; a
    /// token GitLab refuses, or that may not comment there, posts none after it. Forgejo and
    /// Gitea: one review of the head the review read, its comments each on its line.
    async fn write_suggestions(
        &self,
        pull_request: &CodeHostPullRequestDetails,
        body: &str,
        suggestions: &[LineSuggestion],
    ) -> Result<Vec<String>, ReviewHostError> {
        let mut api = self.api.lock().await;
        if api.gitlab.is_some() {
            let Some(diff_refs) = pull_request.diff_refs.clone() else {
                tracing::info!(
                    "Production review: GitLab did not say which diff merge request !{} is, so its suggested changes stay in its comment.",
                    pull_request.number
                );
                return Ok(Vec::new());
            };
            let mut posted = Vec::new();
            for suggestion in suggestions {
                let started = match &api.gitlab {
                    Some(gitlab) => {
                        gitlab
                            .create_merge_request_diff_discussion(
                                &api.gitlab_project,
                                pull_request.number,
                                &suggestion.comment.body,
                                &diff_refs,
                                &suggestion.comment,
                            )
                            .await
                    }
                    None => break,
                };
                match api.settle(started).await {
                    Ok(discussion) => {
                        if !discussion.is_on_its_line {
                            tracing::info!(
                                "Production review: GitLab started the suggestion for {}:{} on merge request !{} as a thread of its own, not on its line.",
                                suggestion.comment.path,
                                suggestion.comment.line,
                                pull_request.number
                            );
                        }
                        posted.push(suggestion.key.clone());
                    }
                    Err(error) => {
                        tracing::info!(
                            "Production review: GitLab did not take the suggestion for {}:{} on merge request !{}, so its comment holds it alone: {error}",
                            suggestion.comment.path,
                            suggestion.comment.line,
                            pull_request.number
                        );
                        if ReviewHostError::from(error).is_refusal_of_every_comment() {
                            break;
                        }
                    }
                }
            }
            return Ok(posted);
        }
        let comments: Vec<CodeHostLineComment> = suggestions
            .iter()
            .map(|suggestion| suggestion.comment.clone())
            .collect();
        let written = match &api.forgejo {
            Some(forgejo) => {
                forgejo
                    .create_pull_request_review(
                        &api.owner,
                        &api.name,
                        pull_request.number,
                        &pull_request.head_sha,
                        body,
                        &comments,
                    )
                    .await
            }
            None => return Err(not_on_this_host()),
        };
        api.settle(written).await?;
        Ok(suggestions
            .iter()
            .map(|suggestion| suggestion.key.clone())
            .collect())
    }

    /// GitLab's own suggestion block; Forgejo's from version 18, else - Gitea, an older
    /// Forgejo - the change as a diff.
    async fn line_suggestion_format(&self) -> LineSuggestionFormat {
        let api = self.api.lock().await;
        if api.gitlab.is_some() {
            return LineSuggestionFormat::GitLabSuggestion;
        }
        match &api.forgejo {
            Some(forgejo) if applies_suggestions(&forgejo.get_server_info().await) => {
                LineSuggestionFormat::Suggestion
            }
            _ => LineSuggestionFormat::Diff,
        }
    }

    fn commit_reader(&self) -> Option<Box<dyn CommitReader>> {
        Some(Box::new(ConnectionCommitReader::shared(
            Arc::clone(&self.api),
            self.provider,
        )))
    }
}

#[async_trait]
impl PolledReviewHost for ConnectionReviewHost {
    async fn list_updated_pull_requests(
        &self,
        updated_after: DateTime<Utc>,
    ) -> Result<UpdatedPullRequests, ReviewHostError> {
        let mut api = self.api.lock().await;
        if api.gitlab.is_some() {
            let listed = match &api.gitlab {
                Some(gitlab) => {
                    gitlab
                        .list_updated_merge_requests(
                            &api.gitlab_project,
                            updated_after,
                            i64::try_from(GITLAB_POLL_PAGE_SIZE).unwrap_or(100),
                        )
                        .await
                }
                None => return Err(not_on_this_host()),
            };
            let pull_requests = api.settle(listed).await?;
            // Oldest first: a full page may stop short of the newest, which the next poll goes
            // on from.
            let continue_from = (pull_requests.len() >= GITLAB_POLL_PAGE_SIZE)
                .then(|| pull_requests.last())
                .flatten()
                .and_then(|last| DateTime::parse_from_rfc3339(&last.updated_at).ok())
                .map(|at| at.with_timezone(&Utc));
            return Ok(UpdatedPullRequests {
                pull_requests,
                continue_from,
            });
        }
        let listed = match &api.forgejo {
            Some(forgejo) => {
                forgejo
                    .list_updated_pull_requests(
                        &api.owner,
                        &api.name,
                        updated_after,
                        FORGEJO_POLL_MAX_PAGES,
                    )
                    .await
            }
            None => return Err(not_on_this_host()),
        };
        // Newest first, as far as a few pages: what changed since the last poll.
        Ok(UpdatedPullRequests {
            pull_requests: api.settle(listed).await?,
            continue_from: None,
        })
    }

    async fn author_write_access(
        &self,
        pull_request: &CodeHostPullRequestDetails,
    ) -> Result<AuthorWriteAccess, ReviewHostError> {
        let mut api = self.api.lock().await;
        if api.gitlab.is_some() {
            let level = match &api.gitlab {
                Some(gitlab) => {
                    gitlab
                        .get_member_access_level(&api.gitlab_project, &pull_request.author_id)
                        .await
                }
                None => return Err(not_on_this_host()),
            };
            let level = api.settle(level).await?;
            return Ok(if ou_code_host::hosts::gitlab::can_push(level) {
                AuthorWriteAccess::CanWrite
            } else {
                AuthorWriteAccess::CannotWrite
            });
        }
        let permission = match &api.forgejo {
            Some(forgejo) => {
                forgejo
                    .get_user_permission(&api.owner, &api.name, &pull_request.author_login)
                    .await
            }
            None => return Err(not_on_this_host()),
        };
        Ok(match api.settle(permission).await? {
            None => AuthorWriteAccess::NotSaid,
            Some(permission) if ou_code_host::hosts::forgejo::can_push(&permission) => {
                AuthorWriteAccess::CanWrite
            }
            Some(_) => AuthorWriteAccess::CannotWrite,
        })
    }

    /// A pull request OneUptime opened (`isOwn`): by its connection's account, from a branch
    /// AI pushes. A person who connected with their own token keeps their own pull requests
    /// reviewed: only AI's branches are OneUptime's.
    fn is_own_pull_request(&self, pull_request: &CodeHostPullRequestDetails) -> bool {
        self.account_login.as_deref().is_some_and(|login| {
            pull_request.author_login.to_lowercase() == login.to_lowercase()
                && pull_request
                    .head_ref_name
                    .starts_with(ONEUPTIME_BRANCH_PREFIX)
        })
    }
}

/// What review hosts are opened with (`ProductionReviewHosts`): GitHub's through the OneUptime
/// GitHub App, every other through the repository's connection.
#[derive(Clone)]
pub struct ProductionReviewHosts {
    db: Arc<PgService>,
    github_app: Option<Arc<GitHubApp>>,
    app_slug: Option<String>,
    app_name: Option<String>,
    code_hosts: Option<crate::code_fix::pull_request_opener::CodeHosts>,
    cache: Option<Arc<dyn CacheBackend>>,
}

/// The stores and the App are not printed.
impl std::fmt::Debug for ProductionReviewHosts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProductionReviewHosts")
            .field("reaches_github", &self.github_app.is_some())
            .field("reaches_connections", &self.code_hosts.is_some())
            .finish_non_exhaustive()
    }
}

/// A repository, as a review host is opened for it (`CODE_HOST_REPOSITORY_SELECT`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewedRepository {
    pub id: Uuid,
    pub provider: CodeRepositoryType,
    pub github_app_installation_id: Option<String>,
}

impl ProductionReviewHosts {
    /// Hosts of the repositories `db` holds, reaching none until told how.
    pub fn new(db: Arc<PgService>) -> Self {
        Self {
            db,
            github_app: None,
            app_slug: None,
            app_name: None,
            code_hosts: None,
            cache: None,
        }
    }

    /// Reaches GitHub's repositories through the GitHub App `app`, whose slug - what people type
    /// after the "@" - is `app_slug`.
    #[must_use]
    pub fn with_github_app(mut self, app: Arc<GitHubApp>, app_slug: Option<String>) -> Self {
        self.github_app = Some(app);
        self.app_slug = app_slug;
        self
    }

    /// Names the review command, when no slug was given, after the App's slug as GitHub says
    /// it - kept in the cache - or after `name` (`GITHUB_APP_NAME`) when GitHub cannot say.
    #[must_use]
    pub fn with_github_app_name(mut self, name: Option<String>) -> Self {
        self.app_name = name;
        self
    }

    /// Reaches GitLab's, Forgejo's and Gitea's repositories through their connections.
    #[must_use]
    pub fn with_code_hosts(
        mut self,
        code_hosts: crate::code_fix::pull_request_opener::CodeHosts,
    ) -> Self {
        self.code_hosts = Some(code_hosts);
        self
    }

    /// Keeps an installation's refusal of Checks: write, and the App's slug, in `cache` for a
    /// while.
    #[must_use]
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.cache = Some(cache);
        self
    }

    /// `ProductionReviewHosts.gitHub`: a GitHub repository, through the App's installation.
    pub fn github(&self, repository: GitHubReviewedRepository) -> Option<GitHubReviewHost> {
        let app = self.github_app.as_ref()?;
        Some(
            GitHubReviewHost::new(
                Arc::clone(app),
                repository,
                self.app_slug.clone(),
                self.cache.clone(),
            )
            .with_app_name(self.app_name.clone()),
        )
    }

    /// `ProductionReviewHosts.open`: the host a review reads and posts through, or none when
    /// OneUptime no longer reaches the repository the way the review needs - a GitHub
    /// repository no longer connected through the installation the review was asked on (the
    /// installation id on a row is never trusted on its own), or a GitLab, Forgejo or Gitea one
    /// whose connection is gone, refused, or not reached from OneUptime's server. `github` is
    /// the GitHub pull request's repository as the task names it.
    pub async fn open(
        &self,
        project_id: Uuid,
        repository: &ReviewedRepository,
        provider: CodeRepositoryType,
        github: Option<&GitHubReviewedRepository>,
    ) -> Result<Option<Box<dyn ProductionReviewHost>>, ou_db_pg::DbError> {
        if repository.provider != provider {
            // The task was asked on another host than the repository is on now.
            return Ok(None);
        }
        if provider == CodeRepositoryType::GitHub {
            let (Some(github), Some(installation)) =
                (github, repository.github_app_installation_id.as_deref())
            else {
                return Ok(None);
            };
            if installation.is_empty()
                || installation != github.installation_id
                || !is_installation_bound_to_project(&self.db, project_id, installation).await?
            {
                return Ok(None);
            }
            return Ok(self
                .github(github.clone())
                .map(|host| Box::new(host) as Box<dyn ProductionReviewHost>));
        }
        Ok(self
            .open_polled(repository.id)
            .await?
            .map(|host| Box::new(host) as Box<dyn ProductionReviewHost>))
    }

    /// `ProductionReviewHosts.openPolled`: a GitLab, Forgejo or Gitea repository's host, for the
    /// poll and its reviews - or none when its connection is not usable from OneUptime's server.
    pub async fn open_polled(
        &self,
        repository_id: Uuid,
    ) -> Result<Option<ConnectionReviewHost>, ou_db_pg::DbError> {
        let Some(code_hosts) = &self.code_hosts else {
            return Ok(None);
        };
        let api = CodeHostConnectionApi::for_repository(
            Arc::clone(code_hosts.db()),
            Arc::clone(code_hosts.transport()),
            repository_id,
        )
        .await?;
        Ok(api.and_then(ConnectionReviewHost::new))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_bots_login_is_told_by_its_marks_and_gitlabs_token_users() {
        for login in [
            "dependabot[bot]",
            "Renovate-Bot",
            "deploy_bot",
            "project_42_bot_1a2b3c",
            "group_7_bot_ffee",
            " project_42_bot ",
        ] {
            assert!(is_bot_login(Some(login)), "{login}");
        }
        for login in [
            "",
            "octocat",
            "robotics",
            "project_x_bot_1",
            "project__bot_1",
            "group_7_robot",
            "botanist",
        ] {
            assert!(!is_bot_login(Some(login)), "{login}");
        }
        assert!(!is_bot_login(None));
    }

    #[test]
    fn a_github_pull_request_reads_as_every_hosts_with_its_labels_and_body() {
        let pull_request = PullRequestDetails {
            number: 7,
            title: "Fix checkout".to_string(),
            body: "Closes #3".to_string(),
            state: "open".to_string(),
            html_url: "https://github.com/acme/shop/pull/7".to_string(),
            author_login: "octocat".to_string(),
            head_ref_name: "fix".to_string(),
            head_sha: "abc".to_string(),
            base_ref_name: "main".to_string(),
            head_repository_full_name: Some("someone/shop".to_string()),
            is_draft: false,
            is_merged: false,
            changed_files_count: 4,
            additions: 10,
            deletions: 3,
            labels: vec!["hotfix".to_string()],
        };
        let read = from_github_pull_request(&pull_request, "acme", "shop");
        assert!(read.is_open && read.is_from_fork && !read.is_draft);
        assert_eq!((read.changed_files_count, read.changed_line_count), (4, 13));
        assert_eq!(read.labels, ["hotfix"]);
        assert_eq!(read.body.as_deref(), Some("Closes #3"));
        let closed = PullRequestDetails {
            state: "closed".to_string(),
            body: String::new(),
            head_repository_full_name: Some("acme/shop".to_string()),
            ..pull_request
        };
        let read = from_github_pull_request(&closed, "acme", "shop");
        assert!(!read.is_open && !read.is_from_fork && read.body.is_none());
    }

    #[test]
    fn a_pull_request_has_more_files_when_it_counts_more_than_were_read() {
        let file = CodeHostChangedFile {
            filename: "a.ts".to_string(),
            previous_filename: None,
            status: "modified".to_string(),
            additions: 1,
            deletions: 0,
            patch: None,
        };
        let listed = CodeHostChangedFiles {
            files: vec![file.clone()],
            has_more: false,
        };
        assert!(with_more(listed.clone(), 2).has_more);
        assert!(!with_more(listed.clone(), 1).has_more);
        assert!(
            with_more(
                CodeHostChangedFiles {
                    files: vec![file],
                    has_more: true
                },
                0
            )
            .has_more
        );
    }

    #[test]
    fn a_refusal_of_the_token_or_its_rights_refuses_every_comment_after_it() {
        let of =
            |kind: CodeHostHttpErrorKind| ReviewHostError::from(CodeHostHttpError::new(kind, "no"));
        assert!(of(CodeHostHttpErrorKind::Unauthorized).is_refusal_of_every_comment());
        assert!(of(CodeHostHttpErrorKind::Forbidden).is_refusal_of_every_comment());
        assert!(of(CodeHostHttpErrorKind::Forbidden).is_comment_refusal());
        assert!(!of(CodeHostHttpErrorKind::Rejected).is_refusal_of_every_comment());
        assert!(of(CodeHostHttpErrorKind::NotFound).is_not_found());
        let refused = |status: u16| {
            ReviewHostError::from(ReplyError::Refused(
                ou_code_host::github::app::replies::GitHubRefusal {
                    status,
                    ..Default::default()
                },
            ))
        };
        assert!(refused(404).is_not_found());
        assert!(refused(403).is_comment_refusal());
        assert!(!refused(422).is_refusal_of_every_comment());
        assert!(!ReviewHostError::from(ReplyError::InstallationNotFound).is_not_found());
    }
}

#[cfg(test)]
#[path = "host_tests.rs"]
mod coverage_tests;
