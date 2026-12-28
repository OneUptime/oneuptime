//! GitLab's, Forgejo's and Gitea's events, once their secret or signature verified (Node's
//! `CodeHostWebhookHandler`):
//!
//! - a comment that mentions OneUptime - `@oneuptime`, or the account its connection acts as -
//!   asks it for something, answered in the conversation as GitHub's is;
//! - a review asked of that account starts one;
//! - one of OneUptime AI's pull (or merge) requests that merged, closed, got new commits or
//!   whose pipeline finished is recorded as such.
//!
//! The same guarantees as GitHub's: a bot is never answered, nor the connection's own account
//! (a comment OneUptime wrote comes back as a webhook); someone who cannot write to the
//! repository gets silence, never a comment, so the integration is no comment-poster any
//! account can drive; and only one run works on a command of a conversation at a time.
//!
//! A pull request that opened or changed is reviewed against production on its own when its
//! repository has Production Review on and its author (and whoever did it) can write; one is
//! reviewed when someone who can write asks with `@oneuptime production review`.

use ou_code_host::ci_status::CodeHostCiSummary;
use ou_code_host::github::command::{
    parse_github_command, GitHubCommand, GitHubCommandSurface, GitHubCommandType,
};
use ou_code_host::github::reply_composer;
use ou_code_host::hosts::connection_api::CodeHostConnectionApi;
use ou_code_host::hosts::http::CodeHostHttpErrorKind;
use ou_code_host::hosts::types::{CodeHostComment, CodeHostPullRequestDetails};
use ou_code_host::hosts::{forgejo, gitlab};
use ou_code_host::kind::CodeRepositoryType;
use ou_code_host::pull_request_state::PullRequestState;
use ou_code_host::webhooks::{
    self, CodeHostEvent, CommentAction, CommentEvent, PipelineEvent, PullRequestAction,
    PullRequestEvent, WebhookActor,
};
use ou_db_pg::server_products::{product_off_message, ProductKey};
use serde_json::{json, Value};
use sqlx::Row;
use url::Url;
use uuid::Uuid;

use super::code_host_runs::{self, conversation_prefix, NewCodeHostRun};
use super::github_runs::Enqueued;
use super::{CodeWebhooks, WebhookOutcome};
use crate::code_fix::fix_pull_request_read::{FixPullRequestRead, FixPullRequestRow, RunTaskTypes};
use crate::code_fix::github_run_reply::build_run_url;
use crate::production_review::host::{is_bot_login, ONEUPTIME_BRANCH_PREFIX};
use crate::production_review::queue::{ProductionReviewRequest, ReviewedHost};
use crate::production_review::report::ProductionReviewTrigger;
use crate::AiError;

/// What people type after the "@" on every host (`DEFAULT_CODE_HOST_MENTION_HANDLE`).
pub const DEFAULT_CODE_HOST_MENTION_HANDLE: &str = "oneuptime";

/// The most rows of one pull request read: more than any has.
const MAX_ROWS: i64 = 10;

/// The pipelines that finished (`TERMINAL_PIPELINE_STATUSES`).
const TERMINAL_PIPELINE_STATUSES: [&str; 4] = ["success", "failed", "canceled", "skipped"];

/// The server a delivery came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeHostProvider {
    /// GitLab.com, or a self-managed GitLab.
    GitLab,
    /// Forgejo.
    Forgejo,
    /// Gitea.
    Gitea,
}

impl CodeHostProvider {
    /// Its name, as a person knows it.
    pub const fn label(self) -> &'static str {
        match self {
            Self::GitLab => "GitLab",
            Self::Forgejo => "Forgejo",
            Self::Gitea => "Gitea",
        }
    }

    /// The host a repository on it is kept as: Gitea's API is Forgejo's.
    pub const fn kind(self) -> CodeRepositoryType {
        match self {
            Self::GitLab => CodeRepositoryType::GitLab,
            Self::Forgejo | Self::Gitea => CodeRepositoryType::Forgejo,
        }
    }
}

/// A delivery whose secret or signature the route verified against its repository's.
#[derive(Debug, Clone, Copy)]
pub struct CodeHostDelivery<'a> {
    /// The server it came from.
    pub provider: CodeHostProvider,
    /// The repository's row.
    pub repository_id: Uuid,
    /// The event it says it is.
    pub event: &'a str,
    /// Its id, when the server gave one.
    pub delivery_id: Option<&'a str>,
    /// Its body.
    pub payload: &'a Value,
}

/// A repository, as a command in it is carried out.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HostRepository {
    id: Uuid,
    project_id: Uuid,
    project_name: Option<String>,
    organization_name: String,
    repository_name: String,
    commands_enabled: bool,
    /// Production Review is on (`isProductionReviewEnabled`).
    production_review_enabled: bool,
}

/// What a user may do in the repository (`AuthorWriteAccess`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WriteAccess {
    Can,
    Cannot,
    /// The server does not say what its token may not ask.
    NotSaid,
}

/// A command someone who can write to the repository gave, and what answers it.
struct HostCommand<'a> {
    provider: CodeHostProvider,
    api: CodeHostConnectionApi,
    repository: HostRepository,
    surface: GitHubCommandSurface,
    number: i64,
    conversation_url: Option<String>,
    conversation_title: Option<String>,
    sender_login: String,
    comment_id: Option<i64>,
    delivery_id: Option<&'a str>,
}

/// A database failure, as the delivery reports it.
fn database_error(error: sqlx::Error) -> AiError {
    AiError::Internal(format!(
        "A code host's webhook could not read or write OneUptime's database: {error}"
    ))
}

/// The command `body` gives OneUptime, and the handle it was mentioned by (`parseCommand`):
/// `@oneuptime`, or the connection's account.
fn read_command(
    body: &str,
    surface: GitHubCommandSurface,
    account_login: Option<&str>,
) -> Option<(GitHubCommand, String)> {
    let mut handles = vec![DEFAULT_CODE_HOST_MENTION_HANDLE];
    handles.extend(
        account_login
            .map(str::trim)
            .filter(|login| !login.is_empty())
            .filter(|login| !login.eq_ignore_ascii_case(DEFAULT_CODE_HOST_MENTION_HANDLE)),
    );
    handles.into_iter().find_map(|handle| {
        parse_github_command(body, handle, surface).map(|command| (command, handle.to_string()))
    })
}

/// `url`, when it is a web page's address.
fn web_address(url: Option<&str>) -> Option<String> {
    url.filter(|url| {
        Url::parse(url).is_ok_and(|parsed| matches!(parsed.scheme(), "http" | "https"))
    })
    .map(str::to_string)
}

/// Writes one comment in a conversation, through the repository's connection.
pub(crate) async fn post_comment(
    api: &mut CodeHostConnectionApi,
    surface: GitHubCommandSurface,
    number: i64,
    conversation_url: Option<&str>,
    body: &str,
) -> Result<CodeHostComment, String> {
    let page = conversation_url.unwrap_or(&api.web_url).to_string();
    let written = match (&api.gitlab, &api.forgejo) {
        (Some(gitlab), _) => match surface {
            GitHubCommandSurface::PullRequest => {
                gitlab
                    .create_merge_request_note(&api.gitlab_project, number, body, &page)
                    .await
            }
            GitHubCommandSurface::Issue => {
                gitlab
                    .create_issue_note(&api.gitlab_project, number, body, &page)
                    .await
            }
        },
        (None, Some(forgejo)) => {
            forgejo
                .create_issue_comment(&api.owner, &api.name, number, body)
                .await
        }
        (None, None) => return Err("This repository's server takes no comments.".to_string()),
    };
    api.settle(written).await.map_err(|error| error.message)
}

impl HostCommand<'_> {
    fn term(&self) -> &'static str {
        self.provider.kind().pull_request_term()
    }

    /// Writes one comment in the conversation (`postReply`), and never lets one that fails
    /// fail the delivery.
    async fn reply(&mut self, body: &str) -> Option<CodeHostComment> {
        match post_comment(
            &mut self.api,
            self.surface,
            self.number,
            self.conversation_url.as_deref(),
            body,
        )
        .await
        {
            Ok(comment) => Some(comment),
            Err(error) => {
                tracing::warn!(
                    "Could not post reply on {}/{}{}{}: {error}",
                    self.repository.organization_name,
                    self.repository.repository_name,
                    conversation_prefix(self.provider.kind(), self.surface),
                    self.number
                );
                None
            }
        }
    }

    /// Says in the conversation why nothing was started.
    async fn refuse(&mut self, reason: &str, outcome: &str) -> WebhookOutcome {
        self.reply(&reply_composer::refusal(reason)).await;
        WebhookOutcome::handled(outcome)
    }

    /// The pull request the command is on (`fetchPullRequestDetails`).
    async fn pull_request(&mut self) -> Result<CodeHostPullRequestDetails, AiError> {
        let read = match (&self.api.gitlab, &self.api.forgejo) {
            (Some(gitlab), _) => {
                gitlab
                    .get_merge_request(&self.api.gitlab_project, self.number)
                    .await
            }
            (None, Some(forgejo)) => {
                forgejo
                    .get_pull_request(&self.api.owner, &self.api.name, self.number)
                    .await
            }
            (None, None) => {
                return Err(AiError::Internal(
                    "Code host API client is not configured.".to_string(),
                ))
            }
        };
        self.api
            .settle(read)
            .await
            .map_err(|error| AiError::Internal(error.message))
    }
}

/// Whether `actor` may write to the repository (`getActorWriteAccess`), asked of the server.
/// Fails closed: anything but a plain yes is none, and a server that does not answer just now
/// is an error.
async fn write_access(
    api: &mut CodeHostConnectionApi,
    actor: &WebhookActor,
) -> Result<WriteAccess, AiError> {
    if actor.id.is_none() && actor.login.is_empty() {
        return Ok(WriteAccess::Cannot);
    }
    let can = |yes: bool| {
        if yes {
            WriteAccess::Can
        } else {
            WriteAccess::Cannot
        }
    };
    let asked = match (&api.gitlab, &api.forgejo) {
        (Some(gitlab), _) => {
            let level = match actor.id.as_deref() {
                Some(id) => {
                    gitlab
                        .get_member_access_level(&api.gitlab_project, id)
                        .await
                }
                None => {
                    gitlab
                        .get_member_access_level_by_username(&api.gitlab_project, &actor.login)
                        .await
                }
            };
            level.map(|level| can(gitlab::can_push(level)))
        }
        (None, Some(forgejo)) => forgejo
            .get_user_permission(&api.owner, &api.name, &actor.login)
            .await
            .map(|permission| match permission {
                Some(permission) => can(forgejo::can_push(&permission)),
                None => WriteAccess::NotSaid,
            }),
        (None, None) => return Ok(WriteAccess::Cannot),
    };
    match api.settle(asked).await {
        Ok(access) => Ok(access),
        Err(error)
            if matches!(
                error.kind,
                CodeHostHttpErrorKind::Unavailable | CodeHostHttpErrorKind::RateLimited
            ) =>
        {
            Err(AiError::ServiceUnavailable(error.message))
        }
        Err(error) => {
            tracing::warn!(
                "Could not check repository write permission for {}: {}",
                actor.login,
                error.message
            );
            Ok(WriteAccess::Cannot)
        }
    }
}

impl CodeWebhooks {
    /// What one delivery comes to. An error says it was not dealt with, and may be again.
    pub async fn handle_code_host_event(
        &self,
        delivery: CodeHostDelivery<'_>,
    ) -> Result<WebhookOutcome, AiError> {
        let event = match delivery.provider {
            CodeHostProvider::GitLab => webhooks::gitlab::parse(
                &webhooks::gitlab::event_name(Some(delivery.event), delivery.payload),
                delivery.payload,
            ),
            CodeHostProvider::Forgejo | CodeHostProvider::Gitea => {
                webhooks::forgejo::parse(delivery.event, delivery.payload)
            }
        };
        if let CodeHostEvent::Unsupported(reason) = event {
            return Ok(WebhookOutcome::not_handled(reason));
        }
        let Some(repository) = self.host_repository(delivery.repository_id).await? else {
            return Ok(WebhookOutcome::not_handled("no-repository"));
        };
        match event {
            CodeHostEvent::Comment(comment) => {
                self.on_comment(&delivery, repository, *comment).await
            }
            CodeHostEvent::PullRequest(event) => {
                self.on_pull_request_event(&delivery, repository, *event)
                    .await
            }
            CodeHostEvent::Pipeline(pipeline) => self.on_pipeline(&repository, &pipeline).await,
            CodeHostEvent::Unsupported(reason) => Ok(WebhookOutcome::not_handled(reason)),
        }
    }

    async fn host_repository(
        &self,
        repository_id: Uuid,
    ) -> Result<Option<HostRepository>, AiError> {
        let row = sqlx::query(
            r#"SELECT cr."_id", cr."projectId", p."name" AS "projectName", cr."organizationName",
                      cr."repositoryName", cr."isGitHubCommandsEnabled", cr."isProductionReviewEnabled"
               FROM "CodeRepository" cr
               INNER JOIN "Project" p ON p."_id" = cr."projectId" AND p."deletedAt" IS NULL
               WHERE cr."_id" = $1 AND cr."deletedAt" IS NULL"#,
        )
        .bind(repository_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        row.map(|row| {
            Ok(HostRepository {
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
                project_name: row
                    .try_get::<Option<String>, _>("projectName")?
                    .filter(|name| !name.is_empty()),
                organization_name: row
                    .try_get::<Option<String>, _>("organizationName")?
                    .unwrap_or_default(),
                repository_name: row
                    .try_get::<Option<String>, _>("repositoryName")?
                    .unwrap_or_default(),
                commands_enabled: row
                    .try_get::<Option<bool>, _>("isGitHubCommandsEnabled")?
                    .unwrap_or(true),
                production_review_enabled: row
                    .try_get::<Option<bool>, _>("isProductionReviewEnabled")?
                    == Some(true),
            })
        })
        .transpose()
        .map_err(database_error)
    }

    /// The repository's server, through its connection - or none while it cannot be reached
    /// that way.
    async fn connection_api(
        &self,
        repository_id: Uuid,
    ) -> Result<Option<CodeHostConnectionApi>, AiError> {
        match self.code_hosts.as_ref() {
            Some(code_hosts) => code_hosts.connection_api(&repository_id.to_string()).await,
            None => Ok(None),
        }
    }

    /// A comment that may mention OneUptime (`handleCommentEvent`).
    async fn on_comment(
        &self,
        delivery: &CodeHostDelivery<'_>,
        repository: HostRepository,
        comment: CommentEvent,
    ) -> Result<WebhookOutcome, AiError> {
        let provider = delivery.provider;
        if comment.is_system_note {
            return Ok(WebhookOutcome::not_handled("system-note"));
        }
        if !matches!(
            comment.action,
            CommentAction::Created | CommentAction::Edited
        ) {
            return Ok(WebhookOutcome::not_handled("action-not-actionable"));
        }
        if comment.body.trim().is_empty() {
            return Ok(WebhookOutcome::not_handled("no-comment-body"));
        }
        if comment.sender.login.is_empty() || comment.sender.is_bot {
            return Ok(WebhookOutcome::not_handled("bot-sender"));
        }
        // Most comments mention nobody: nothing is asked of the server for one.
        if !comment.body.contains('@') {
            return Ok(WebhookOutcome::not_handled("no-mention"));
        }
        let Some(mut api) = self.connection_api(repository.id).await? else {
            return Ok(WebhookOutcome::not_handled("repository-not-reachable"));
        };
        let account_login = api.account_login.clone();
        // A comment by the account OneUptime writes as is its own.
        if account_login
            .as_deref()
            .is_some_and(|login| login.eq_ignore_ascii_case(&comment.sender.login))
        {
            return Ok(WebhookOutcome::not_handled("self-sender"));
        }
        let read = |body: &str| read_command(body, comment.surface, account_login.as_deref());
        let Some((command, handle)) = read(&comment.body) else {
            return Ok(WebhookOutcome::not_handled("no-mention"));
        };
        if comment
            .body_before_edit
            .as_deref()
            .is_some_and(|before| read(before).is_some())
        {
            return Ok(WebhookOutcome::not_handled(
                "mention-already-there-before-edit",
            ));
        }
        // Asked before anything is answered: an outsider on a public repository hears nothing.
        let access = write_access(&mut api, &comment.sender).await?;
        if access != WriteAccess::Can {
            tracing::info!(
                "Refusing {} command from {} on {}/{}: write access is \"{access:?}\".",
                provider.label(),
                comment.sender.login,
                repository.organization_name,
                repository.repository_name
            );
            return Ok(WebhookOutcome::not_handled("insufficient-permission"));
        }
        let context = HostCommand {
            provider,
            api,
            repository,
            surface: comment.surface,
            number: comment.conversation_number,
            conversation_url: web_address(comment.conversation_url.as_deref()),
            conversation_title: comment.conversation_title,
            sender_login: comment.sender.login,
            comment_id: comment.comment_id,
            delivery_id: delivery.delivery_id,
        };
        self.carry_out(context, command, &handle).await
    }

    /// Carries out a command of someone who can write to the repository.
    async fn carry_out(
        &self,
        mut context: HostCommand<'_>,
        command: GitHubCommand,
        handle: &str,
    ) -> Result<WebhookOutcome, AiError> {
        let (project_id, repository_id) = (context.repository.project_id, context.repository.id);
        let (surface, number, term) = (context.surface, context.number, context.term());
        if !context.repository.commands_enabled {
            let body = reply_composer::commands_switched_off(
                &self.product_name().await,
                Some(&self.github_commands_switch_url(project_id, repository_id)),
            );
            context.reply(&body).await;
            return Ok(WebhookOutcome::handled("commands-disabled"));
        }
        if !command.command_type.is_supported_on(surface) {
            let body = reply_composer::unsupported_on_surface(command.command_type, term);
            context.reply(&body).await;
            return Ok(WebhookOutcome::handled("unsupported-on-surface"));
        }
        match command.command_type {
            GitHubCommandType::ProductionReview => {
                self.request_code_host_production_review(context).await
            }
            GitHubCommandType::Help => {
                context
                    .reply(&reply_composer::help(handle, term, false))
                    .await;
                Ok(WebhookOutcome::handled("help"))
            }
            GitHubCommandType::Status => {
                let descriptions: Vec<String> = code_host_runs::live_runs(
                    &self.pool,
                    project_id,
                    repository_id,
                    surface,
                    number,
                )
                .await
                .map_err(database_error)?
                .iter()
                .map(|run| run.describe(term))
                .collect();
                let body =
                    reply_composer::status(&descriptions, &self.project_code_url(project_id));
                context.reply(&body).await;
                Ok(WebhookOutcome::handled("status"))
            }
            GitHubCommandType::Cancel => {
                let cancelled = code_host_runs::cancel_runs(
                    &self.pool,
                    project_id,
                    repository_id,
                    surface,
                    number,
                    context.provider.label(),
                )
                .await
                .map_err(database_error)?;
                context.reply(&reply_composer::cancelled(cancelled)).await;
                Ok(WebhookOutcome::handled("cancel"))
            }
            GitHubCommandType::Implement
            | GitHubCommandType::Revise
            | GitHubCommandType::Review => self.start_command_run(context, command).await,
        }
    }

    /// Queues the run a command asks for, and acknowledges it in the conversation
    /// (`startCommandRun`).
    async fn start_command_run(
        &self,
        mut context: HostCommand<'_>,
        command: GitHubCommand,
    ) -> Result<WebhookOutcome, AiError> {
        let term = context.term();
        let mut pull_request = None;
        if context.surface == GitHubCommandSurface::PullRequest {
            let details = context.pull_request().await?;
            if let Some(url) = web_address(Some(&details.html_url)) {
                context.conversation_url = Some(url);
            }
            if !details.title.is_empty() {
                context.conversation_title = Some(details.title.clone());
            }
            if !details.is_open {
                let reason = format!(
                    "This {term} is already closed, so there is nothing for me to do here."
                );
                return Ok(context.refuse(&reason, "pull-request-not-open").await);
            }
            if command.command_type == GitHubCommandType::Revise && details.is_from_fork {
                let reason = format!(
                    "This {term} comes from a fork, so I cannot push to its branch. I can still review it \u{2014} ask me to review instead, or push the branch to this repository if you want me to revise it."
                );
                return Ok(context.refuse(&reason, "pull-request-from-fork").await);
            }
            pull_request = Some(details);
        }
        if let Some(products) = self.server_products.as_ref() {
            if let Some(off) = products.first_off_of_server_work(&[ProductKey::Code]).await {
                return Ok(context.refuse(&product_off_message(off), "refused").await);
            }
        }
        let run = NewCodeHostRun {
            project_id: context.repository.project_id,
            repository_id: context.repository.id,
            provider: context.provider.kind(),
            host_label: context.provider.label(),
            organization_name: context.repository.organization_name.clone(),
            repository_name: context.repository.repository_name.clone(),
            command_type: command.command_type,
            instruction: command.instruction.clone(),
            surface: context.surface,
            number: context.number,
            conversation_url: context.conversation_url.clone(),
            conversation_title: context.conversation_title.clone(),
            pull_request,
            trigger_comment_id: context.comment_id,
            triggered_by_login: context.sender_login.clone(),
            webhook_delivery_id: context.delivery_id.map(str::to_string),
        };
        let run_id = match code_host_runs::enqueue(&self.pool, &run)
            .await
            .map_err(database_error)?
        {
            Enqueued::Run(run_id) => run_id,
            Enqueued::Refused(reason) => return Ok(context.refuse(&reason, "refused").await),
        };
        let body = reply_composer::acknowledgement(
            command.command_type.as_str(),
            term,
            &build_run_url(&self.dashboard_url, context.repository.project_id, run_id),
            &command.instruction,
            context.repository.project_name.as_deref(),
        );
        if let Some(comment) = context.reply(&body).await {
            if let Err(error) =
                code_host_runs::record_acknowledgement(&self.pool, run_id, comment.comment_id).await
            {
                tracing::warn!(
                    "Could not record the acknowledgement comment for run {run_id}: {error}"
                );
            }
        }
        tracing::info!(
            "Queued a {} run ({run_id}) from {} for {}/{}{}{}.",
            command.command_type.as_str(),
            context.provider.label(),
            context.repository.organization_name,
            context.repository.repository_name,
            conversation_prefix(context.provider.kind(), context.surface),
            context.number
        );
        Ok(WebhookOutcome {
            ai_run_id: Some(run_id),
            ..WebhookOutcome::handled("queued")
        })
    }

    /// A pull (or merge) request that changed (`handlePullRequestEvent`).
    async fn on_pull_request_event(
        &self,
        delivery: &CodeHostDelivery<'_>,
        repository: HostRepository,
        event: PullRequestEvent,
    ) -> Result<WebhookOutcome, AiError> {
        // One of OneUptime AI's pull requests is recorded first (`recordFixPullRequestEvent`).
        // One that cannot be goes on to the production review all the same: the sweep reads
        // the pull request within a day.
        let fix = match event.action {
            PullRequestAction::Closed
            | PullRequestAction::Merged
            | PullRequestAction::Reopened
            | PullRequestAction::Synchronize => match self
                .on_fix_pull_request_event(delivery.provider, &repository, &event)
                .await
            {
                Ok(fix) => Some(fix),
                Err(error) => {
                    tracing::error!(
                        "Could not record {} pull request event against AI agent pull requests: {error}",
                        delivery.provider.label()
                    );
                    None
                }
            },
            _ => None,
        };
        if event.action == PullRequestAction::ReviewRequested {
            return self.on_review_requested(delivery, repository, event).await;
        }
        let review = self
            .review_changed_pull_request(delivery.provider, &repository, &event)
            .await?;
        if review.handled {
            return Ok(review);
        }
        Ok(fix.filter(|fix| fix.handled).unwrap_or(review))
    }

    /// `handlePullRequestProductionReview`: a pull request that opened, reopened, was pushed to
    /// or was marked ready, reviewed against production on its own - when it is open and not a
    /// draft, not a fork's, not a bot's nor OneUptime's own, its repository has Production Review
    /// on, and its author, and whoever did it, can write. GitLab's server must say so; Forgejo's
    /// and Gitea's may not say what their token cannot ask.
    async fn review_changed_pull_request(
        &self,
        provider: CodeHostProvider,
        repository: &HostRepository,
        event: &PullRequestEvent,
    ) -> Result<WebhookOutcome, AiError> {
        if !matches!(
            event.action,
            PullRequestAction::Opened
                | PullRequestAction::Reopened
                | PullRequestAction::Synchronize
                | PullRequestAction::ReadyForReview
        ) {
            return Ok(WebhookOutcome::not_handled("action-not-reviewed"));
        }
        if !event.is_open || event.head_sha.is_empty() {
            return Ok(WebhookOutcome::not_handled("pull-request-not-open"));
        }
        if event.is_draft {
            return Ok(WebhookOutcome::not_handled("pull-request-draft"));
        }
        if event.is_from_fork {
            return Ok(WebhookOutcome::not_handled("pull-request-from-fork"));
        }
        if event.sender.is_bot
            || event.author.is_bot
            || is_bot_login(Some(&event.sender.login))
            || is_bot_login(Some(&event.author.login))
        {
            return Ok(WebhookOutcome::not_handled("bot-or-unknown-author"));
        }
        if !repository.production_review_enabled {
            return Ok(WebhookOutcome::not_handled("production-review-off"));
        }
        let Some(queue) = self.production_reviews.as_ref() else {
            return Ok(WebhookOutcome::not_handled("production-review-not-served"));
        };
        let Some(mut api) = self.connection_api(repository.id).await? else {
            return Ok(WebhookOutcome::not_handled("repository-not-reachable"));
        };
        let is_own = api.account_login.as_deref().is_some_and(|login| {
            !event.author.login.is_empty()
                && event.author.login.to_lowercase() == login.to_lowercase()
        }) && event
            .head_ref_name
            .to_lowercase()
            .starts_with(ONEUPTIME_BRANCH_PREFIX);
        if is_own {
            return Ok(WebhookOutcome::not_handled("own-pull-request"));
        }
        let author = if event.author.id.is_some() || !event.author.login.is_empty() {
            &event.author
        } else {
            &event.sender
        };
        let says_no = |access: WriteAccess| {
            access == WriteAccess::Cannot
                || (access == WriteAccess::NotSaid && provider.kind() == CodeRepositoryType::GitLab)
        };
        if says_no(write_access(&mut api, author).await?) {
            return Ok(WebhookOutcome::not_handled("author-cannot-write"));
        }
        let is_different_sender = matches!(
            (event.sender.id.as_deref(), author.id.as_deref()),
            (Some(sender), Some(by)) if !sender.is_empty() && !by.is_empty() && sender != by
        ) || (!event.sender.login.is_empty()
            && !author.login.is_empty()
            && event.sender.login.to_lowercase() != author.login.to_lowercase());
        if is_different_sender && says_no(write_access(&mut api, &event.sender).await?) {
            return Ok(WebhookOutcome::not_handled("sender-cannot-write"));
        }
        let requested_by = [&event.sender.login, &event.author.login]
            .into_iter()
            .find(|login| !login.is_empty())
            .cloned();
        let run = queue
            .request(&ProductionReviewRequest {
                project_id: repository.project_id,
                code_repository_id: repository.id,
                pull_request_number: u64::try_from(event.number).unwrap_or(0),
                pull_request_title: event.title.clone(),
                head_sha: event.head_sha.clone(),
                is_from_fork: false,
                trigger: ProductionReviewTrigger::PullRequestChanged,
                is_author_trusted: true,
                requested_by_login: requested_by,
                requested_by_user_id: None,
                is_immediate: false,
                host: ReviewedHost::CodeHost {
                    provider: provider.kind(),
                    pull_request_url: web_address(event.html_url.as_deref()),
                },
            })
            .await
            .map_err(database_error)?;
        Ok(WebhookOutcome {
            ai_run_id: Some(run.id),
            ..WebhookOutcome::handled("production-review-queued")
        })
    }

    /// `requestProductionReview`: a review against production of the pull request someone who
    /// can write asked one for, now - any pull request, which is never reviewed on its own
    /// unless its author is trusted.
    async fn request_code_host_production_review(
        &self,
        mut context: HostCommand<'_>,
    ) -> Result<WebhookOutcome, AiError> {
        let term = context.term();
        let Some(queue) = self.production_reviews.as_ref() else {
            let reason = format!(
                "This OneUptime server cannot review a {term} against production yet. Ask me to review it instead, and I will review the code."
            );
            return Ok(context
                .refuse(&reason, "production-review-not-served")
                .await);
        };
        let pull_request = context.pull_request().await?;
        let page = web_address(Some(&pull_request.html_url)).or(context.conversation_url.clone());
        if !pull_request.is_open {
            context.conversation_url = page;
            let reason =
                format!("This {term} is already closed, so there is nothing for me to review.");
            return Ok(context.refuse(&reason, "pull-request-not-open").await);
        }
        let is_same_author = !pull_request.author_login.is_empty()
            && pull_request.author_login.to_lowercase() == context.sender_login.to_lowercase();
        let is_author_trusted = is_same_author
            || (!is_bot_login(Some(&pull_request.author_login))
                && write_access(
                    &mut context.api,
                    &WebhookActor {
                        id: Some(pull_request.author_id.clone()).filter(|id| !id.is_empty()),
                        login: pull_request.author_login.clone(),
                        is_bot: is_bot_login(Some(&pull_request.author_login)),
                    },
                )
                .await?
                    == WriteAccess::Can);
        let run = queue
            .request(&ProductionReviewRequest {
                project_id: context.repository.project_id,
                code_repository_id: context.repository.id,
                pull_request_number: u64::try_from(context.number).unwrap_or(0),
                pull_request_title: pull_request.title.clone(),
                head_sha: pull_request.head_sha.clone(),
                is_from_fork: pull_request.is_from_fork,
                trigger: ProductionReviewTrigger::GitHubCommand,
                is_author_trusted,
                requested_by_login: Some(context.sender_login.clone()),
                requested_by_user_id: None,
                is_immediate: true,
                host: ReviewedHost::CodeHost {
                    provider: context.provider.kind(),
                    pull_request_url: page,
                },
            })
            .await
            .map_err(database_error)?;
        tracing::info!(
            "Queued immediate production review ({}) from a command on {}/{}{}{}.",
            run.id,
            context.repository.organization_name,
            context.repository.repository_name,
            conversation_prefix(context.provider.kind(), context.surface),
            context.number
        );
        Ok(WebhookOutcome {
            ai_run_id: Some(run.id),
            ..WebhookOutcome::handled("production-review-queued")
        })
    }

    /// A review asked of the connection's account (`handleReviewRequestedEvent`).
    async fn on_review_requested(
        &self,
        delivery: &CodeHostDelivery<'_>,
        repository: HostRepository,
        event: PullRequestEvent,
    ) -> Result<WebhookOutcome, AiError> {
        let Some(reviewer) = event.requested_reviewer_login.as_deref() else {
            return Ok(WebhookOutcome::not_handled("reviewer-is-not-this-app"));
        };
        if event.sender.login.is_empty() || event.sender.is_bot {
            return Ok(WebhookOutcome::not_handled("bot-sender"));
        }
        let Some(mut api) = self.connection_api(repository.id).await? else {
            return Ok(WebhookOutcome::not_handled("reviewer-is-not-this-app"));
        };
        if !api
            .account_login
            .as_deref()
            .is_some_and(|login| login.eq_ignore_ascii_case(reviewer))
        {
            return Ok(WebhookOutcome::not_handled("reviewer-is-not-this-app"));
        }
        if write_access(&mut api, &event.sender).await? != WriteAccess::Can {
            return Ok(WebhookOutcome::not_handled("insufficient-permission"));
        }
        let context = HostCommand {
            provider: delivery.provider,
            api,
            repository,
            surface: GitHubCommandSurface::PullRequest,
            number: event.number,
            conversation_url: web_address(event.html_url.as_deref()),
            conversation_title: Some(event.title).filter(|title| !title.is_empty()),
            sender_login: event.sender.login,
            comment_id: None,
            delivery_id: delivery.delivery_id,
        };
        self.carry_out(
            context,
            GitHubCommand {
                command_type: GitHubCommandType::Review,
                instruction: String::new(),
            },
            DEFAULT_CODE_HOST_MENTION_HANDLE,
        )
        .await
    }

    /// One of OneUptime AI's pull requests that merged, closed, reopened or got new commits
    /// (`recordFixPullRequestEvent`).
    async fn on_fix_pull_request_event(
        &self,
        provider: CodeHostProvider,
        repository: &HostRepository,
        event: &PullRequestEvent,
    ) -> Result<WebhookOutcome, AiError> {
        let is_reopened = event.action == PullRequestAction::Reopened;
        let is_merged = event.is_merged || event.action == PullRequestAction::Merged;
        let include_closed = is_reopened || is_merged;
        let rows = self
            .fix_rows(repository.id, Some(event.number), None, include_closed)
            .await?;
        if rows.is_empty() {
            return Ok(WebhookOutcome::not_handled("no-fix-pull-request"));
        }
        if is_reopened {
            self.reopen_rows(&rows).await?;
            return Ok(WebhookOutcome::handled("fix-pull-request-reopened"));
        }
        if event.action == PullRequestAction::Synchronize {
            self.mark_due_for_read(&rows).await?;
            return Ok(WebhookOutcome::handled("fix-pull-request-due-for-read"));
        }
        let state = if is_merged {
            PullRequestState::Merged
        } else {
            PullRequestState::Closed
        };
        let ci = self
            .read_ci_best_effort(repository.id, event.number, &event.head_sha)
            .await;
        let label = format!(
            "{}/{}{}{}",
            repository.organization_name,
            repository.repository_name,
            conversation_prefix(provider.kind(), GitHubCommandSurface::PullRequest),
            event.number
        );
        let mut task_types = RunTaskTypes::new();
        for row in &rows {
            self.reads
                .record(
                    row,
                    FixPullRequestRead {
                        state,
                        merge_commit_sha: event.merge_commit_sha.clone(),
                        merged_at: event.merged_at,
                        ci,
                        label: label.clone(),
                    },
                    None,
                    &mut task_types,
                )
                .await?;
        }
        Ok(WebhookOutcome::handled("fix-pull-request-closed"))
    }

    /// A pipeline that finished on one of OneUptime AI's merge requests
    /// (`handlePipelineEvent`): by the merge request it ran for, else by its branch.
    async fn on_pipeline(
        &self,
        repository: &HostRepository,
        pipeline: &PipelineEvent,
    ) -> Result<WebhookOutcome, AiError> {
        if !TERMINAL_PIPELINE_STATUSES.contains(&pipeline.status.as_str()) {
            return Ok(WebhookOutcome::not_handled("pipeline-not-completed"));
        }
        let branch = Some(pipeline.reference.as_str()).filter(|branch| !branch.is_empty());
        if pipeline.pull_request_number.is_none() && branch.is_none() {
            return Ok(WebhookOutcome::not_handled("no-pipeline-target"));
        }
        let rows = self
            .open_rows(repository.id, pipeline.pull_request_number, branch)
            .await?;
        if rows.is_empty() {
            return Ok(WebhookOutcome::not_handled("no-fix-pull-request"));
        }
        let ci = gitlab::summarize_pipeline(Some(&json!({ "status": pipeline.status })));
        let mut task_types = RunTaskTypes::new();
        for row in &rows {
            self.reads
                .record(
                    row,
                    FixPullRequestRead {
                        state: PullRequestState::Open,
                        merge_commit_sha: None,
                        merged_at: None,
                        ci: Some(ci),
                        label: format!(
                            "{}/{}!{}",
                            repository.organization_name,
                            repository.repository_name,
                            row.number.unwrap_or_default()
                        ),
                    },
                    None,
                    &mut task_types,
                )
                .await?;
        }
        Ok(WebhookOutcome::handled("fix-pull-request-ci-read"))
    }

    /// OneUptime AI's open rows of a pull request of the repository: by its number, or else by
    /// its branch.
    async fn open_rows(
        &self,
        repository_id: Uuid,
        number: Option<i64>,
        branch: Option<&str>,
    ) -> Result<Vec<FixPullRequestRow>, AiError> {
        self.fix_rows(repository_id, number, branch, false).await
    }

    /// OneUptime AI's rows of a pull request of the repository: open only, or open and closed
    /// (for reopening a closed pull request or merging one whose reopening was missed).
    async fn fix_rows(
        &self,
        repository_id: Uuid,
        number: Option<i64>,
        branch: Option<&str>,
        include_closed: bool,
    ) -> Result<Vec<FixPullRequestRow>, AiError> {
        let number = match number.map(i32::try_from) {
            Some(Ok(number)) => Some(number),
            Some(Err(_)) => return Ok(Vec::new()),
            None => None,
        };
        let states: &[&str] = if include_closed {
            &["open", "closed"]
        } else {
            &["open"]
        };
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "aiRunId", "pullRequestNumber", "ciStatus"
               FROM "AIAgentTaskPullRequest"
               WHERE "codeRepositoryId" = $1
                 AND "pullRequestState" = ANY($5)
                 AND "deletedAt" IS NULL
                 AND CASE WHEN $2::int IS NOT NULL THEN "pullRequestNumber" = $2
                          ELSE "headRefName" = $3 END
               ORDER BY "createdAt" ASC, "_id" ASC
               LIMIT $4"#,
        )
        .bind(repository_id)
        .bind(number)
        .bind(branch)
        .bind(MAX_ROWS)
        .bind(states)
        .fetch_all(&self.pool)
        .await
        .map_err(database_error)?;
        rows.iter()
            .map(|row| {
                Ok(FixPullRequestRow {
                    id: row.try_get("_id")?,
                    project_id: row.try_get("projectId")?,
                    ai_run_id: row.try_get("aiRunId")?,
                    number: row
                        .try_get::<Option<i32>, _>("pullRequestNumber")?
                        .map(i64::from),
                    ci_status: row.try_get("ciStatus")?,
                })
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(database_error)
    }

    /// The CI on a pull request as it closed (`readPullRequestCiBestEffort`): none when it
    /// cannot be read, and its CI stays as last read.
    async fn read_ci_best_effort(
        &self,
        repository_id: Uuid,
        number: i64,
        head_sha: &str,
    ) -> Option<CodeHostCiSummary> {
        let mut api = match self.connection_api(repository_id).await {
            Ok(api) => api?,
            Err(error) => {
                tracing::debug!("Could not read CI status for pull request {number}: {error}");
                return None;
            }
        };
        let read = match (&api.gitlab, &api.forgejo) {
            (Some(gitlab), _) => gitlab
                .get_merge_request_state(&api.gitlab_project, number)
                .await
                .map(|state| state.ci),
            (None, Some(forgejo)) if !head_sha.is_empty() => forgejo
                .get_ci_summary(&api.owner, &api.name, head_sha)
                .await
                .map(Some),
            _ => return None,
        };
        match api.settle(read).await {
            Ok(ci) => ci,
            Err(error) => {
                tracing::debug!(
                    "Could not read CI status for pull request {number}: {}",
                    error.message
                );
                None
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oneuptime_is_addressed_by_its_handle_or_its_connections_account() {
        let read = |body: &str, account: Option<&str>| {
            read_command(body, GitHubCommandSurface::Issue, account)
                .map(|(command, handle)| (command.command_type, handle))
        };
        assert_eq!(
            read("@oneuptime help", Some("ai-user")),
            Some((GitHubCommandType::Help, "oneuptime".to_string()))
        );
        assert_eq!(
            read("@AI-User status", Some("ai-user")),
            Some((GitHubCommandType::Status, "ai-user".to_string()))
        );
        assert_eq!(read("@ai-user status", None), None);
        assert_eq!(read("@someone status", Some(" ")), None);
    }

    #[test]
    fn only_a_web_pages_address_is_linked() {
        assert_eq!(
            web_address(Some("https://gitlab.test/acme/web/-/issues/3")).as_deref(),
            Some("https://gitlab.test/acme/web/-/issues/3")
        );
        for url in ["javascript:alert(1)", "", "not a url"] {
            assert_eq!(web_address(Some(url)), None, "{url}");
        }
        assert_eq!(web_address(None), None);
    }
}

#[cfg(test)]
#[path = "code_host_tests.rs"]
mod coverage_tests;
