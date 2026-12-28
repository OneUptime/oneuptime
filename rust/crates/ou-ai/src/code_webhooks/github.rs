//! GitHub's events, once their signature verified (Node's `GitHubWebhookHandler`,
//! `GitHubCommandAuthorizer` and `GitHubFixPullRequestEvents`):
//!
//! - a comment that mentions the App - in a conversation, on a line of a diff, or a submitted
//!   review's - asks it for something: a review, a revision, an implementation, or what it is
//!   doing here;
//! - an issue assigned to the App's bot user, or given the repository's trigger label, is
//!   handed to it (GitHub lets a bot user be assigned on few repositories, so the label is the
//!   way that always works); a review requested from it asks for one;
//! - one of OneUptime AI's pull requests that merged, closed, got new commits or finished its
//!   CI is recorded as such, and a check or workflow run that failed on one is repaired
//!   ([`crate::code_fix::ci_repair`]).
//!
//! Every command arrives from an untrusted party: a connected repository's conversations are
//! open to anyone with a GitHub account. So only someone who can write to the repository -
//! asked of GitHub, never read from the payload - is answered; a bot never is, which is also
//! what keeps the App from answering itself.
//!
//! - a pull request that opened or changed is reviewed against production on its own when
//!   [`ProductionReviewGitHubTrigger`] says so, and one is reviewed when someone who can write
//!   asks with `@oneuptime production review` (`ProductionReviewQueue`).

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_cache::CacheBackend;
use ou_code_host::ci_status::CodeHostCiSummary;
use ou_code_host::github::app::conversation::{is_bot_login, ConversationRepository};
use ou_code_host::github::app::pull_request_sync::read_pull_request_merge;
use ou_code_host::github::app::replies::{ConversationWriter, GitHubCommentKind, GitHubReaction};
use ou_code_host::github::app::{bot_login, slugify_app_name, GitHubApp};
use ou_code_host::github::command::{
    parse_github_command, GitHubCommand, GitHubCommandSurface, GitHubCommandType,
};
use ou_code_host::github::reply_composer::{self, PULL_REQUEST};
use ou_code_host::pull_request_state::PullRequestState;
use ou_db_pg::server_products::{product_off_message, ProductKey};
use serde_json::Value;
use sqlx::Row;
use uuid::Uuid;

use super::github_runs::{self, Enqueued, NewGitHubRun};
use super::{CodeWebhooks, WebhookOutcome};
use crate::code_fix::ci_repair::{
    CheckEvent, CheckFailure, CiRepairOutcome, GitHubFailureRepository,
};
use crate::code_fix::fix_pull_request_read::{FixPullRequestRead, FixPullRequestRow, RunTaskTypes};
use crate::code_fix::github_run_reply::build_run_url;
use crate::code_fix::pull_request_sync::GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES;
use crate::production_review::github_trigger::ProductionReviewGitHubTrigger;
use crate::production_review::queue::{ProductionReviewRequest, ReviewedHost};
use crate::production_review::report::ProductionReviewTrigger;
use crate::AiError;

/// The label that hands an issue to the App when the repository names no other
/// (`DEFAULT_GITHUB_TRIGGER_LABEL`).
pub const DEFAULT_GITHUB_TRIGGER_LABEL: &str = "oneuptime";

/// Where the App's slug is kept, as GitHub said it, and for how long.
const APP_SLUG_CACHE_KEY: &str = "github-app-slug";
const APP_SLUG_CACHED_FOR: Duration = Duration::from_secs(24 * 60 * 60);

/// What a person reads who asks for a review against production of a server that reviews none:
/// one without the queue reviews are asked on.
pub const PRODUCTION_REVIEW_NOT_SERVED_MESSAGE: &str = "This OneUptime server cannot review a pull request against production yet. Ask me to review it instead, and I will review the code.";

/// What a person reads who asks for a review of a pull request that is closed.
const PRODUCTION_REVIEW_PULL_REQUEST_CLOSED_MESSAGE: &str =
    "This pull request is already closed, so there is nothing for me to review.";

/// What a person reads whose pull request is closed already.
const PULL_REQUEST_CLOSED_MESSAGE: &str =
    "This pull request is already closed, so there is nothing for me to do here.";

/// What a person reads who asks for a revision of a fork's pull request.
const PULL_REQUEST_FROM_FORK_MESSAGE: &str = "This pull request comes from a fork, so I cannot push to its branch. I can still review it \u{2014} ask me to review instead, or push the branch to this repository if you want me to revise it.";

/// The most rows of one pull request read, and the most pull requests at one commit: more
/// than any has. Bounds, not targets.
const MAX_ROWS: i64 = 10;
const MAX_PULL_REQUESTS_AT_A_COMMIT: usize = 10;

/// A field of `value` as JavaScript's `toString` answers it: text, or a number's digits.
fn text_of(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
    .filter(|text| !text.is_empty())
}

/// Whether `value` is there, as JavaScript's `Boolean` reads an object.
fn is_there(value: Option<&Value>) -> bool {
    value.is_some_and(|value| !matches!(value, Value::Null | Value::Bool(false)))
}

/// Whether `sha` is a full commit id in GitHub's own writing (`COMMIT_SHA`).
fn is_full_commit_sha(sha: &str) -> bool {
    sha.len() == 40
        && sha
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// `payload.action`.
fn action_of(payload: &Value) -> String {
    text_of(payload.get("action")).unwrap_or_default()
}

/// An issue's or pull request's number (`getNumber`).
fn number_of(container: Option<&Value>) -> Option<i64> {
    container?
        .get("number")
        .and_then(Value::as_i64)
        .filter(|number| *number > 0)
}

/// The login under `key` of `payload`.
fn login_of(payload: &Value, key: &str) -> Option<String> {
    text_of(payload.get(key).and_then(|user| user.get("login")))
}

/// The installation a delivery came through (`getInstallationId`).
fn installation_of(payload: &Value) -> Option<String> {
    text_of(
        payload
            .get("installation")
            .and_then(|installation| installation.get("id")),
    )
}

/// The repository's own GitHub id (`payload.repository.id`), kept across renames and moves.
fn repository_id_of(payload: &Value) -> Option<String> {
    text_of(
        payload
            .get("repository")
            .and_then(|repository| repository.get("id")),
    )
}

/// The repository a delivery is about, `owner/repo` split at its one slash
/// (`getRepository`).
fn repository_of(payload: &Value) -> Option<(String, String)> {
    let full_name = text_of(
        payload
            .get("repository")
            .and_then(|repository| repository.get("full_name")),
    )?;
    full_name
        .split_once('/')
        .filter(|(owner, name)| !owner.is_empty() && !name.is_empty())
        .map(|(owner, name)| (owner.to_string(), name.to_string()))
}

/// Who and where a delivery is from: the repository, the installation and the person - none
/// for a malformed payload, and for a bot: the App's own comments arrive here as webhooks, and
/// so do every other bot's, and neither is a person asking for work.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Asker {
    installation_id: String,
    organization_name: String,
    repository_name: String,
    login: String,
}

impl Asker {
    fn read(payload: &Value) -> Option<Self> {
        let (organization_name, repository_name) = repository_of(payload)?;
        let login = login_of(payload, "sender")?;
        let is_bot = text_of(payload.get("sender").and_then(|sender| sender.get("type")))
            .is_some_and(|kind| kind.eq_ignore_ascii_case("bot"))
            || is_bot_login(&login);
        if is_bot {
            return None;
        }
        Some(Self {
            installation_id: installation_of(payload)?,
            organization_name,
            repository_name,
            login,
        })
    }
}

/// A repository this server has connected, as a command is authorized by it
/// (`resolveConnectedRepository`).
#[derive(Debug, Clone, PartialEq, Eq)]
struct ConnectedRepository {
    id: Uuid,
    project_id: Uuid,
    project_name: Option<String>,
    /// Whether it answers GitHub commands; a repository from before the switch does.
    commands_enabled: bool,
    trigger_label: Option<String>,
}

impl ConnectedRepository {
    /// The label that hands one of its issues to the App.
    fn trigger_label(&self) -> &str {
        self.trigger_label
            .as_deref()
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .unwrap_or(DEFAULT_GITHUB_TRIGGER_LABEL)
    }
}

/// A comment that mentioned the App, in its conversation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct TriggerComment {
    number: i64,
    id: i64,
    kind: GitHubCommentKind,
}

/// A command someone who can write to the repository gave, and what it is answered with.
struct Command<'a> {
    asker: Asker,
    repository: ConnectedRepository,
    writer: ConversationWriter<'a>,
    surface: GitHubCommandSurface,
    number: i64,
    trigger_comment: Option<TriggerComment>,
    delivery_id: Option<&'a str>,
}

impl Command<'_> {
    /// Posts one comment, and never lets a comment that fails fail the delivery (`reply`).
    async fn reply(&self, body: &str) {
        if let Err(error) = self.writer.create_issue_comment(self.number, body).await {
            tracing::warn!(
                "Could not reply in {}/{}#{}: {error}",
                self.asker.organization_name,
                self.asker.repository_name,
                self.number
            );
        }
    }

    /// Says in the thread why nothing was started.
    async fn refuse(&self, reason: &str, outcome: &str) -> WebhookOutcome {
        self.reply(&reply_composer::refusal(reason)).await;
        WebhookOutcome::handled(outcome)
    }
}

/// A database failure, as the delivery reports it.
pub(crate) fn database_error(error: sqlx::Error) -> AiError {
    AiError::Internal(format!(
        "A GitHub webhook could not read or write OneUptime's database: {error}"
    ))
}

impl CodeWebhooks {
    /// What one of GitHub's events comes to. `event` is its `X-GitHub-Event`, `delivery_id`
    /// its `X-GitHub-Delivery`, and `payload` its body, whose signature the route verified and
    /// which it read once. An error says the delivery was not dealt with, and may be again.
    pub async fn handle_github_event(
        &self,
        event: &str,
        delivery_id: Option<&str>,
        payload: &Value,
    ) -> Result<WebhookOutcome, AiError> {
        match event {
            "issue_comment" | "pull_request_review_comment" | "pull_request_review" => {
                self.on_mention(event, delivery_id, payload).await
            }
            "issues" => self.on_issue(delivery_id, payload).await,
            "pull_request" => self.on_pull_request(delivery_id, payload).await,
            "check_suite" => self.on_check_suite(payload).await,
            "check_run" => {
                self.on_failed_check(CheckEvent::CheckRun, delivery_id, payload)
                    .await
            }
            "workflow_run" => {
                self.on_failed_check(CheckEvent::WorkflowRun, delivery_id, payload)
                    .await
            }
            _ => Ok(WebhookOutcome::not_handled("event-not-interactive")),
        }
    }

    /// A check run or workflow run that finished (`handleCheckRunEvent`,
    /// `handleWorkflowRunEvent`): one that failed on an open pull request of OneUptime AI's
    /// queues a repair of it.
    async fn on_failed_check(
        &self,
        event: CheckEvent,
        delivery_id: Option<&str>,
        payload: &Value,
    ) -> Result<WebhookOutcome, AiError> {
        let Some(repairs) = self.ci_repairs.as_ref() else {
            return Ok(WebhookOutcome::not_handled("ci-repair-not-configured"));
        };
        let Some(failure) = CheckFailure::read(event, payload) else {
            return Ok(WebhookOutcome::not_handled(
                CiRepairOutcome::NotFailing.as_str(),
            ));
        };
        let (Some((organization_name, repository_name)), Some(installation_id)) =
            (repository_of(payload), installation_of(payload))
        else {
            return Ok(WebhookOutcome::not_handled(
                CiRepairOutcome::NoMatchingPullRequest.as_str(),
            ));
        };
        let external_id = repository_id_of(payload);
        let result = repairs
            .on_github_failure(
                &failure,
                GitHubFailureRepository {
                    installation_id: &installation_id,
                    external_id: external_id.as_deref(),
                    organization_name: &organization_name,
                    repository_name: &repository_name,
                },
                delivery_id,
                self.app_slug().await.as_deref(),
            )
            .await?;
        Ok(WebhookOutcome {
            handled: result.outcome == CiRepairOutcome::Enqueued,
            outcome: result.outcome.as_str().to_string(),
            ai_run_id: result.ai_run_id,
        })
    }

    /// What people type after the "@" to address the App, and what its bot login is named
    /// after (`getAppSlug`): as GitHub says it, kept for a day, or the configured name's slug
    /// when GitHub cannot be asked. A cache that cannot be reached never stops the App from
    /// answering a mention.
    pub async fn app_slug(&self) -> Option<String> {
        let app = self.github_app.as_deref()?;
        read_app_slug(app, self.cache.as_ref(), self.github_app_name.as_deref()).await
    }

    /// The repository row a delivery's repository belongs to: connected through the
    /// delivery's installation, which its project must own - a row's installation is a value
    /// stored on a record, and never by itself says the installation may act for the project.
    /// More than one project may have connected the repository: the App acts for the oldest
    /// connection, so one comment starts one run, the same on every delivery.
    async fn connected_repository(
        &self,
        installation_id: &str,
        repository_external_id: Option<&str>,
        organization_name: &str,
        repository_name: &str,
    ) -> Result<Option<ConnectedRepository>, AiError> {
        let ext_id = repository_external_id
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let row = sqlx::query(
            r#"SELECT cr."_id", cr."projectId", p."name" AS "projectName",
                      cr."isGitHubCommandsEnabled", cr."gitHubTriggerLabel",
                      cr."organizationName", cr."repositoryName", cr."codeHostRepositoryId"
               FROM "CodeRepository" cr
               INNER JOIN "Project" p ON p."_id" = cr."projectId" AND p."deletedAt" IS NULL
               WHERE cr."gitHubAppInstallationId" = $1
                 AND p."gitHubAppInstallationId" = $1
                 AND cr."repositoryHostedAt" = 'GitHub'
                 AND (
                   ($4::text IS NOT NULL AND cr."codeHostRepositoryId" = $4)
                   OR (
                     ($4::text IS NULL OR cr."codeHostRepositoryId" IS NULL)
                     AND LOWER(cr."organizationName") = LOWER($2)
                     AND LOWER(cr."repositoryName") = LOWER($3)
                   )
                 )
                 AND cr."deletedAt" IS NULL
               ORDER BY CASE WHEN $4::text IS NOT NULL AND cr."codeHostRepositoryId" = $4 THEN 0 ELSE 1 END,
                        cr."createdAt" ASC, cr."_id" ASC
               LIMIT 1"#,
        )
        .bind(installation_id)
        .bind(organization_name)
        .bind(repository_name)
        .bind(ext_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let id: Uuid = row.try_get("_id").map_err(database_error)?;
        let stored_org: String = row
            .try_get::<Option<String>, _>("organizationName")
            .map_err(database_error)?
            .unwrap_or_default();
        let stored_repo: String = row
            .try_get::<Option<String>, _>("repositoryName")
            .map_err(database_error)?
            .unwrap_or_default();
        let stored_ext_id: Option<String> = row
            .try_get::<Option<String>, _>("codeHostRepositoryId")
            .map_err(database_error)?
            .filter(|v| !v.trim().is_empty());
        let renamed = !stored_org.eq_ignore_ascii_case(organization_name)
            || !stored_repo.eq_ignore_ascii_case(repository_name);
        let needs_id = ext_id.is_some() && stored_ext_id.as_deref() != ext_id;
        if renamed || needs_id {
            let next_url = format!("https://github.com/{organization_name}/{repository_name}");
            if matches!(
                sqlx::query(
                    r#"UPDATE "CodeRepository"
                       SET "organizationName" = $2,
                           "repositoryName" = $3,
                           "repositoryUrl" = CASE WHEN $4 THEN $5 ELSE "repositoryUrl" END,
                           "codeHostRepositoryId" = COALESCE($6, "codeHostRepositoryId"),
                           "updatedAt" = now(),
                           "version" = "version" + 1
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(id)
                .bind(organization_name)
                .bind(repository_name)
                .bind(renamed)
                .bind(next_url)
                .bind(ext_id)
                .execute(&self.pool)
                .await,
                Ok(res) if res.rows_affected() > 0 && renamed
            ) {
                ou_db_pg::announce_update(
                    "CodeRepository",
                    &[id],
                    &["organizationName", "repositoryName", "repositoryUrl"],
                )
                .await;
            }
        }
        Ok(Some(ConnectedRepository {
            id,
            project_id: row.try_get("projectId").map_err(database_error)?,
            project_name: row
                .try_get::<Option<String>, _>("projectName")
                .map_err(database_error)?
                .filter(|name| !name.is_empty()),
            commands_enabled: row
                .try_get::<Option<bool>, _>("isGitHubCommandsEnabled")
                .map_err(database_error)?
                .unwrap_or(true),
            trigger_label: row.try_get("gitHubTriggerLabel").map_err(database_error)?,
        }))
    }

    /// A writer of the thread `asker` is in, once GitHub says they may write to the
    /// repository (`authorize`), or none. Someone who may not gets one reaction on the comment
    /// that asked - visible to them, the same however often they ask, and useless for making
    /// the App post for them - and no comment.
    async fn authorize<'a>(
        &self,
        app: &'a GitHubApp,
        asker: &Asker,
        trigger_comment: Option<TriggerComment>,
    ) -> Result<Option<ConversationWriter<'a>>, AiError> {
        let writer = app
            .conversation_writer(ConversationRepository {
                installation_id: &asker.installation_id,
                organization_name: &asker.organization_name,
                repository_name: &asker.repository_name,
            })
            .await
            .map_err(|error| AiError::Internal(error.to_string()))?;
        let permission = writer
            .user_permission(&asker.login)
            .await
            .map_err(|error| AiError::Internal(error.to_string()))?;
        if permission.can_command_app() {
            return Ok(Some(writer));
        }
        tracing::info!(
            "Refusing a GitHub command from {} on {}/{}: repository permission is \"{}\".",
            asker.login,
            asker.organization_name,
            asker.repository_name,
            permission.as_str()
        );
        if let Some(comment) = trigger_comment {
            writer
                .add_reaction_to_comment(
                    comment.number,
                    comment.id,
                    comment.kind,
                    GitHubReaction::Confused,
                )
                .await;
        }
        Ok(None)
    }

    /// A comment somewhere in an issue's or pull request's conversation (`handleMention`,
    /// `runCommandFromText`): the plain comments, an inline comment on the diff, or a
    /// submitted review - someone wrote something that may mention the App.
    async fn on_mention(
        &self,
        event: &str,
        delivery_id: Option<&str>,
        payload: &Value,
    ) -> Result<WebhookOutcome, AiError> {
        let action = action_of(payload);
        // `edited`: someone went back and added the mention, a real way people ask.
        if !matches!(action.as_str(), "created" | "edited" | "submitted") {
            return Ok(WebhookOutcome::not_handled("action-not-actionable"));
        }
        let comment = payload
            .get("comment")
            .filter(|comment| is_there(Some(comment)))
            .or_else(|| payload.get("review"));
        let Some(body) = text_of(comment.and_then(|comment| comment.get("body"))) else {
            return Ok(WebhookOutcome::not_handled("no-comment-body"));
        };
        // `issue_comment` is sent for both surfaces: a pull request is an issue with a
        // `pull_request` key. The review events are always on a pull request.
        let issue = payload.get("issue").filter(|issue| is_there(Some(issue)));
        let pull_request = payload
            .get("pull_request")
            .filter(|pull_request| is_there(Some(pull_request)));
        let surface = if pull_request.is_some()
            || is_there(issue.and_then(|issue| issue.get("pull_request")))
        {
            GitHubCommandSurface::PullRequest
        } else {
            GitHubCommandSurface::Issue
        };
        let Some(number) = number_of(issue.or(pull_request)) else {
            return Ok(WebhookOutcome::not_handled("no-conversation-number"));
        };
        let (Some(app), Some(app_slug)) = (self.github_app.as_deref(), self.app_slug().await)
        else {
            tracing::warn!(
                "A GitHub comment arrived but this server cannot resolve its own app slug \u{2014} set GITHUB_APP_NAME or check the app credentials."
            );
            return Ok(WebhookOutcome::not_handled("no-app-slug"));
        };
        // By far the common case: an ordinary comment that never mentions the App.
        let Some(command) = parse_github_command(&body, &app_slug, surface) else {
            return Ok(WebhookOutcome::not_handled("no-mention"));
        };
        // An edit to a comment that already addressed the App - a typo fixed, a sentence
        // added - was answered when the comment was written.
        if action == "edited" {
            let before = text_of(
                payload
                    .get("changes")
                    .and_then(|changes| changes.get("body"))
                    .and_then(|body| body.get("from")),
            )
            .unwrap_or_default();
            if parse_github_command(&before, &app_slug, surface).is_some() {
                return Ok(WebhookOutcome::not_handled(
                    "mention-already-there-before-edit",
                ));
            }
        }
        let trigger_comment = comment
            .and_then(|comment| comment.get("id"))
            .and_then(Value::as_i64)
            .filter(|id| *id > 0)
            .map(|id| TriggerComment {
                number,
                id,
                kind: match event {
                    "pull_request_review_comment" => GitHubCommentKind::ReviewComment,
                    "pull_request_review" => GitHubCommentKind::Review,
                    _ => GitHubCommentKind::IssueComment,
                },
            });
        let Some(asker) = Asker::read(payload) else {
            return Ok(WebhookOutcome::not_handled("unresolvable-context"));
        };
        let Some(repository) = self
            .connected_repository(
                &asker.installation_id,
                repository_id_of(payload).as_deref(),
                &asker.organization_name,
                &asker.repository_name,
            )
            .await?
        else {
            return Ok(WebhookOutcome::not_handled("unresolvable-context"));
        };
        let Some(writer) = self.authorize(app, &asker, trigger_comment).await? else {
            return Ok(WebhookOutcome::not_handled("unresolvable-context"));
        };
        let context = Command {
            asker,
            repository,
            writer,
            surface,
            number,
            trigger_comment,
            delivery_id,
        };
        if !context.repository.commands_enabled {
            return Ok(self.reply_commands_disabled(&context).await);
        }
        if !command.command_type.is_supported_on(surface) {
            context
                .reply(&reply_composer::unsupported_on_surface(
                    command.command_type,
                    PULL_REQUEST,
                ))
                .await;
            return Ok(WebhookOutcome::handled("unsupported-on-surface"));
        }
        if command.command_type == GitHubCommandType::ProductionReview {
            return self.request_github_production_review(&context).await;
        }
        if command.command_type.is_conversational() {
            return self
                .answer_conversational_command(&context, command.command_type, &app_slug)
                .await;
        }
        self.start_run(&context, &command).await
    }

    /// `help`, `status` and `cancel` (`answerConversationalCommand`): none of them costs an
    /// agent run.
    async fn answer_conversational_command(
        &self,
        context: &Command<'_>,
        command_type: GitHubCommandType,
        app_slug: &str,
    ) -> Result<WebhookOutcome, AiError> {
        let (project_id, repository_id) = (context.repository.project_id, context.repository.id);
        match command_type {
            GitHubCommandType::Status => {
                let descriptions: Vec<String> =
                    github_runs::live_runs(&self.pool, project_id, repository_id, context.number)
                        .await
                        .map_err(database_error)?
                        .iter()
                        .map(github_runs::LiveRun::describe)
                        .collect();
                context
                    .reply(&reply_composer::status(
                        &descriptions,
                        &self.project_code_url(project_id),
                    ))
                    .await;
                Ok(WebhookOutcome::handled("status"))
            }
            GitHubCommandType::Cancel => {
                let cancelled =
                    github_runs::cancel_runs(&self.pool, project_id, repository_id, context.number)
                        .await
                        .map_err(database_error)?;
                context.reply(&reply_composer::cancelled(cancelled)).await;
                Ok(WebhookOutcome::handled("cancel"))
            }
            _ => {
                context
                    .reply(&reply_composer::help(app_slug, PULL_REQUEST, true))
                    .await;
                Ok(WebhookOutcome::handled("help"))
            }
        }
    }

    /// The answer to a command in a repository that has them switched off, once the App is
    /// known to have been addressed (`replyCommandsDisabled`).
    async fn reply_commands_disabled(&self, context: &Command<'_>) -> WebhookOutcome {
        context
            .reply(&reply_composer::commands_switched_off(
                &self.product_name().await,
                Some(&self.github_commands_switch_url(
                    context.repository.project_id,
                    context.repository.id,
                )),
            ))
            .await;
        WebhookOutcome::handled("commands-disabled")
    }

    /// Queues the run a command asks for, and acknowledges it in the thread (`startRun`).
    ///
    /// A command on a pull request reads it first: its branch is captured now, and a merged or
    /// closed one has nothing left to do.
    async fn start_run(
        &self,
        context: &Command<'_>,
        command: &GitHubCommand,
    ) -> Result<WebhookOutcome, AiError> {
        let Some(task_type) = github_runs::task_type_for_command(command.command_type) else {
            return Ok(WebhookOutcome::not_handled("command-has-no-task-type"));
        };
        let Asker {
            installation_id,
            organization_name,
            repository_name,
            login,
        } = &context.asker;
        let mut pull_request_head_ref_name = None;
        let mut is_pull_request_from_fork = false;
        if context.surface == GitHubCommandSurface::PullRequest {
            let pull_request = context
                .writer
                .pull_request(context.number)
                .await
                .map_err(|error| AiError::Internal(error.to_string()))?;
            if pull_request.state != "open" {
                return Ok(context
                    .refuse(PULL_REQUEST_CLOSED_MESSAGE, "pull-request-not-open")
                    .await);
            }
            is_pull_request_from_fork =
                pull_request.is_from_fork(organization_name, repository_name);
            // A fork's branch is in a repository this installation cannot write to: refused
            // now, rather than at the end of a run that spent the project's budget.
            if command.command_type == GitHubCommandType::Revise && is_pull_request_from_fork {
                return Ok(context
                    .refuse(PULL_REQUEST_FROM_FORK_MESSAGE, "pull-request-from-fork")
                    .await);
            }
            if !is_pull_request_from_fork {
                pull_request_head_ref_name =
                    Some(pull_request.head_ref_name).filter(|branch| !branch.is_empty());
            }
        }
        // OneUptime AI starts nothing on a product switched off on the server.
        if let Some(products) = self.server_products.as_ref() {
            if let Some(off) = products.first_off_of_server_work(&[ProductKey::Code]).await {
                return Ok(context.refuse(&product_off_message(off), "refused").await);
            }
        }
        let run = NewGitHubRun {
            project_id: context.repository.project_id,
            repository_id: context.repository.id,
            installation_id: installation_id.clone(),
            organization_name: organization_name.clone(),
            repository_name: repository_name.clone(),
            command_type: command.command_type,
            instruction: command.instruction.clone(),
            surface: context.surface,
            number: context.number,
            pull_request_head_ref_name,
            is_pull_request_from_fork,
            trigger_comment: context
                .trigger_comment
                .map(|comment| (comment.id, comment.kind)),
            triggered_by_login: login.clone(),
            webhook_delivery_id: context.delivery_id.map(str::to_string),
        };
        // "Already working on this" is a normal answer, not a failure, and useless unless the
        // person who asked can read it.
        let run_id = match github_runs::enqueue(&self.pool, &run, task_type)
            .await
            .map_err(database_error)?
        {
            Enqueued::Run(run_id) => run_id,
            Enqueued::Refused(reason) => return Ok(context.refuse(&reason, "refused").await),
        };
        self.acknowledge(context, command, run_id).await;
        tracing::info!(
            "Queued a {} run ({run_id}) from GitHub for {organization_name}/{repository_name}#{}.",
            task_type.as_str(),
            context.number
        );
        Ok(WebhookOutcome {
            ai_run_id: Some(run_id),
            ..WebhookOutcome::handled("queued")
        })
    }

    /// Acknowledges a run in its thread (`GitHubRunReply.acknowledge`): a reaction on the
    /// comment that asked, instant and unmistakably the App's, and one comment with the link to
    /// the run, kept on it so the outcome edits that comment. Best effort: the run is queued,
    /// and does its work whether or not GitHub took this; at worst its outcome is one comment
    /// more.
    async fn acknowledge(&self, context: &Command<'_>, command: &GitHubCommand, run_id: Uuid) {
        match context.trigger_comment {
            Some(comment) => {
                context
                    .writer
                    .add_reaction_to_comment(
                        context.number,
                        comment.id,
                        comment.kind,
                        GitHubReaction::Eyes,
                    )
                    .await
            }
            None => {
                context
                    .writer
                    .add_reaction_to_issue(context.number, GitHubReaction::Eyes)
                    .await
            }
        };
        let body = reply_composer::acknowledgement(
            command.command_type.as_str(),
            PULL_REQUEST,
            &build_run_url(&self.dashboard_url, context.repository.project_id, run_id),
            &command.instruction,
            context.repository.project_name.as_deref(),
        );
        match context
            .writer
            .create_issue_comment(context.number, &body)
            .await
        {
            Ok(comment_id) if comment_id > 0 => {
                if let Err(error) =
                    github_runs::record_acknowledgement(&self.pool, run_id, comment_id).await
                {
                    tracing::warn!(
                        "Could not record the acknowledgement comment for run {run_id}: {error}"
                    );
                }
            }
            Ok(_) => {}
            Err(error) => tracing::error!(
                "Could not post the GitHub acknowledgement for run {run_id}: {error}"
            ),
        }
    }

    /// An issue assigned to the App's bot user, or given the repository's trigger label
    /// (`handleIssuesEvent`). The cheap questions first: most issue events are opened, edited
    /// or closed, and asking GitHub about each would spend the installation's rate limit.
    async fn on_issue(
        &self,
        delivery_id: Option<&str>,
        payload: &Value,
    ) -> Result<WebhookOutcome, AiError> {
        let issue = payload.get("issue");
        let Some(number) = number_of(issue) else {
            return Ok(WebhookOutcome::not_handled("no-issue-number"));
        };
        // A pull request arrives on its own event; this is its alias.
        if is_there(issue.and_then(|issue| issue.get("pull_request"))) {
            return Ok(WebhookOutcome::not_handled("issue-is-pull-request"));
        }
        let action = action_of(payload);
        if !matches!(action.as_str(), "assigned" | "labeled") {
            return Ok(WebhookOutcome::not_handled("action-not-actionable"));
        }
        if action == "assigned" && !self.is_this_app(login_of(payload, "assignee")).await {
            return Ok(WebhookOutcome::not_handled("assignee-is-not-this-app"));
        }
        let (Some(app), Some(asker)) = (self.github_app.as_deref(), Asker::read(payload)) else {
            return Ok(WebhookOutcome::not_handled("unresolvable-context"));
        };
        let Some(repository) = self
            .connected_repository(
                &asker.installation_id,
                repository_id_of(payload).as_deref(),
                &asker.organization_name,
                &asker.repository_name,
            )
            .await?
        else {
            return Ok(WebhookOutcome::not_handled("unresolvable-context"));
        };
        if action == "labeled" {
            let added = text_of(payload.get("label").and_then(|label| label.get("name")))
                .unwrap_or_default();
            // GitHub keeps a label's case, and tells no two apart by it.
            if added.trim().to_lowercase() != repository.trigger_label().to_lowercase() {
                return Ok(WebhookOutcome::not_handled(
                    "label-is-not-the-trigger-label",
                ));
            }
        }
        let Some(writer) = self.authorize(app, &asker, None).await? else {
            return Ok(WebhookOutcome::not_handled("unresolvable-context"));
        };
        let context = Command {
            asker,
            repository,
            writer,
            surface: GitHubCommandSurface::Issue,
            number,
            trigger_comment: None,
            delivery_id,
        };
        if !context.repository.commands_enabled {
            return Ok(self.reply_commands_disabled(&context).await);
        }
        // Neither carries words: the agent reads the issue, rather than a sentence nobody
        // wrote.
        self.start_run(
            &context,
            &GitHubCommand {
                command_type: GitHubCommandType::Implement,
                instruction: String::new(),
            },
        )
        .await
    }

    /// Whether `login` is the App's bot user.
    async fn is_this_app(&self, login: Option<String>) -> bool {
        let Some(login) = login else {
            return false;
        };
        self.app_slug()
            .await
            .is_some_and(|slug| login.to_lowercase() == bot_login(&slug))
    }

    /// `requestProductionReview`: a review against production of the pull request someone who
    /// can write asked one for, now - any pull request, a fork's, a bot's or anyone's, which is
    /// never reviewed on its own. Its author's next pushes are reviewed on their own only when
    /// the author is trusted as the trigger trusts one.
    async fn request_github_production_review(
        &self,
        context: &Command<'_>,
    ) -> Result<WebhookOutcome, AiError> {
        let (Some(queue), Some(app)) = (self.production_reviews.as_ref(), self.github_app.as_ref())
        else {
            return Ok(context
                .refuse(
                    PRODUCTION_REVIEW_NOT_SERVED_MESSAGE,
                    "production-review-not-served",
                )
                .await);
        };
        let pull_request = context
            .writer
            .pull_request(context.number)
            .await
            .map_err(|error| AiError::Internal(error.to_string()))?;
        if pull_request.state != "open" {
            return Ok(context
                .refuse(
                    PRODUCTION_REVIEW_PULL_REQUEST_CLOSED_MESSAGE,
                    "pull-request-not-open",
                )
                .await);
        }
        let Asker {
            installation_id,
            organization_name,
            repository_name,
            login,
        } = &context.asker;
        let trigger =
            ProductionReviewGitHubTrigger::new(self.pool.clone(), Arc::clone(app), queue.clone());
        let is_author_trusted = pull_request.author_login.to_lowercase() == login.to_lowercase()
            || (!is_bot_login(&pull_request.author_login)
                && trigger
                    .can_write(
                        installation_id,
                        organization_name,
                        repository_name,
                        &pull_request.author_login,
                    )
                    .await);
        let run = queue
            .request(&ProductionReviewRequest {
                project_id: context.repository.project_id,
                code_repository_id: context.repository.id,
                pull_request_number: u64::try_from(context.number).unwrap_or(0),
                pull_request_title: pull_request.title.clone(),
                head_sha: pull_request.head_sha.clone(),
                is_from_fork: pull_request.is_from_fork(organization_name, repository_name),
                trigger: ProductionReviewTrigger::GitHubCommand,
                is_author_trusted,
                requested_by_login: Some(login.clone()),
                requested_by_user_id: None,
                is_immediate: true,
                host: ReviewedHost::GitHub {
                    installation_id: installation_id.clone(),
                    organization_name: organization_name.clone(),
                    repository_name: repository_name.clone(),
                },
            })
            .await
            .map_err(database_error)?;
        if let Some(comment) = context.trigger_comment {
            context
                .writer
                .add_reaction_to_comment(
                    context.number,
                    comment.id,
                    comment.kind,
                    GitHubReaction::Eyes,
                )
                .await;
        }
        Ok(WebhookOutcome {
            ai_run_id: Some(run.id),
            ..WebhookOutcome::handled("production-review-queued")
        })
    }

    /// A pull request that changed, or a review requested from the App's bot user
    /// (`handlePullRequestEvent`).
    async fn on_pull_request(
        &self,
        delivery_id: Option<&str>,
        payload: &Value,
    ) -> Result<WebhookOutcome, AiError> {
        if action_of(payload) != "review_requested" {
            // One of OneUptime AI's pull requests is recorded first; then the pull request may
            // be reviewed against production on its own.
            let recorded = self.on_fix_pull_request_changed(payload).await;
            let (Some(queue), Some(app)) =
                (self.production_reviews.as_ref(), self.github_app.as_ref())
            else {
                return recorded;
            };
            // A delivery that cannot be recorded goes on to the review all the same
            // (`recordFixPullRequestEvent`): the sweep reads the pull request within a day, as
            // it does one whose delivery never arrives.
            let fix = match recorded {
                Ok(fix) => Some(fix).filter(|fix| fix.handled),
                Err(error) => {
                    tracing::error!("Could not record a GitHub pull request event against OneUptime's AI agent pull requests; the next sync reads it: {error}");
                    None
                }
            };
            let review = ProductionReviewGitHubTrigger::new(
                self.pool.clone(),
                Arc::clone(app),
                queue.clone(),
            )
            .on_pull_request_changed(payload)
            .await?;
            return Ok(match fix {
                Some(fix) if !review.handled => fix,
                _ => WebhookOutcome {
                    handled: review.handled,
                    outcome: review.outcome.to_string(),
                    ai_run_id: review.ai_run_id,
                },
            });
        }
        let Some(number) = number_of(payload.get("pull_request")) else {
            return Ok(WebhookOutcome::not_handled("no-pull-request-number"));
        };
        if !self
            .is_this_app(login_of(payload, "requested_reviewer"))
            .await
        {
            return Ok(WebhookOutcome::not_handled("reviewer-is-not-this-app"));
        }
        let (Some(app), Some(asker)) = (self.github_app.as_deref(), Asker::read(payload)) else {
            return Ok(WebhookOutcome::not_handled("unresolvable-context"));
        };
        let Some(repository) = self
            .connected_repository(
                &asker.installation_id,
                repository_id_of(payload).as_deref(),
                &asker.organization_name,
                &asker.repository_name,
            )
            .await?
        else {
            return Ok(WebhookOutcome::not_handled("unresolvable-context"));
        };
        let Some(writer) = self.authorize(app, &asker, None).await? else {
            return Ok(WebhookOutcome::not_handled("unresolvable-context"));
        };
        let context = Command {
            asker,
            repository,
            writer,
            surface: GitHubCommandSurface::PullRequest,
            number,
            trigger_comment: None,
            delivery_id,
        };
        if !context.repository.commands_enabled {
            return Ok(self.reply_commands_disabled(&context).await);
        }
        self.start_run(
            &context,
            &GitHubCommand {
                command_type: GitHubCommandType::Review,
                instruction: String::new(),
            },
        )
        .await
    }

    /// One of OneUptime AI's pull requests that merged, closed or got new commits
    /// (`onPullRequestEvent`): the sweep used to ask GitHub about every open one every half
    /// hour, and GitHub says it here. Merged or closed, its row says so now, with its CI read
    /// once by the head commit, which outlives a deleted branch. New commits: the sweep reads
    /// the CI that runs for them.
    async fn on_fix_pull_request_changed(
        &self,
        payload: &Value,
    ) -> Result<WebhookOutcome, AiError> {
        let installation_id = installation_of(payload);
        // The installation's pull request webhooks reach this server, whatever the action.
        if let Some(installation_id) = installation_id.as_deref() {
            self.deliveries.mark_pull_request(installation_id).await;
        }
        let action = action_of(payload);
        if !matches!(action.as_str(), "closed" | "synchronize" | "reopened") {
            return Ok(WebhookOutcome::not_handled("not-tracked"));
        }
        let pull_request = payload.get("pull_request");
        let (Some(installation_id), Some((organization, name)), Some(number)) = (
            installation_id,
            repository_of(payload),
            number_of(pull_request),
        ) else {
            return Ok(WebhookOutcome::not_handled("not-tracked"));
        };
        let repo_ext_id = repository_id_of(payload);
        if action == "reopened" {
            let rows = self
                .fix_pull_requests(
                    &installation_id,
                    repo_ext_id.as_deref(),
                    &organization,
                    &name,
                    number,
                    true,
                )
                .await?;
            if rows.is_empty() {
                return Ok(WebhookOutcome::not_handled("no-fix-pull-request"));
            }
            self.reopen_rows(&rows).await?;
            return Ok(WebhookOutcome::handled("fix-pull-request-reopened"));
        }
        if action == "synchronize" {
            let rows = self
                .fix_pull_requests(
                    &installation_id,
                    repo_ext_id.as_deref(),
                    &organization,
                    &name,
                    number,
                    false,
                )
                .await?;
            if rows.is_empty() {
                return Ok(WebhookOutcome::not_handled("no-fix-pull-request"));
            }
            let label = format!("{organization}/{name}#{number}");
            self.mark_due_for_read(&rows).await?;
            tracing::debug!(
                "AI agent pull request {label} has new commits; the next sweep reads its CI."
            );
            return Ok(WebhookOutcome::handled("fix-pull-request-due-for-read"));
        }
        let merge = read_pull_request_merge(pull_request.unwrap_or(&Value::Null));
        if merge.state == PullRequestState::Open {
            return Ok(WebhookOutcome::not_handled("no-fix-pull-request"));
        }
        let rows = self
            .fix_pull_requests(
                &installation_id,
                repo_ext_id.as_deref(),
                &organization,
                &name,
                number,
                merge.state == PullRequestState::Merged,
            )
            .await?;
        if rows.is_empty() {
            return Ok(WebhookOutcome::not_handled("no-fix-pull-request"));
        }
        let label = format!("{organization}/{name}#{number}");
        let head_sha = text_of(
            pull_request
                .and_then(|pull_request| pull_request.get("head"))
                .and_then(|head| head.get("sha")),
        );
        let ci = self
            .read_ci_once(
                &installation_id,
                &organization,
                &name,
                head_sha.as_deref(),
                &format!("{label} as it closed"),
                "its CI stays as last read",
            )
            .await;
        let mut task_types = RunTaskTypes::new();
        for row in &rows {
            self.reads
                .record(
                    row,
                    FixPullRequestRead {
                        state: merge.state,
                        merge_commit_sha: merge.merge_commit_sha.clone(),
                        merged_at: merge.merged_at,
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

    /// A check suite that completed on a commit (`onCheckSuiteEvent`): an open pull request of
    /// OneUptime AI's whose head is that commit has its CI read once, by the commit, and
    /// recorded, and is read again a day later. A commit's CI may be several check suites, one
    /// for each app that checks it: each that completes reads it again, and the last finds it
    /// settled.
    async fn on_check_suite(&self, payload: &Value) -> Result<WebhookOutcome, AiError> {
        if action_of(payload) != "completed" {
            return Ok(WebhookOutcome::not_handled("not-tracked"));
        }
        let installation_id = installation_of(payload);
        if let Some(installation_id) = installation_id.as_deref() {
            self.deliveries.mark_check_suite(installation_id).await;
        }
        let check_suite = payload.get("check_suite");
        let head_sha = text_of(check_suite.and_then(|suite| suite.get("head_sha")))
            .filter(|sha| is_full_commit_sha(sha));
        let (Some(installation_id), Some((organization, name)), Some(head_sha)) =
            (installation_id, repository_of(payload), head_sha)
        else {
            return Ok(WebhookOutcome::not_handled("not-tracked"));
        };
        // The pull requests GitHub lists on the suite whose head is its commit: those whose
        // branch is in the repository itself, where OneUptime AI pushes.
        let numbers: BTreeSet<i64> = check_suite
            .and_then(|suite| suite.get("pull_requests"))
            .and_then(Value::as_array)
            .map(|listed| {
                listed
                    .iter()
                    .filter(|pull_request| {
                        pull_request
                            .get("head")
                            .and_then(|head| head.get("sha"))
                            .and_then(Value::as_str)
                            == Some(head_sha.as_str())
                    })
                    .filter_map(|pull_request| number_of(Some(pull_request)))
                    .take(MAX_PULL_REQUESTS_AT_A_COMMIT)
                    .collect()
            })
            .unwrap_or_default();
        if numbers.is_empty() {
            return Ok(WebhookOutcome::not_handled("not-tracked"));
        }
        let now = Utc::now();
        let mut task_types = RunTaskTypes::new();
        // The commit's CI, read once for all its pull requests, and when they are read next.
        let mut read: Option<(Option<CodeHostCiSummary>, Option<DateTime<Utc>>)> = None;
        let mut outcome = WebhookOutcome::not_handled("no-fix-pull-request");
        let repo_ext_id = repository_id_of(payload);
        for number in numbers {
            let rows = self
                .fix_pull_requests(
                    &installation_id,
                    repo_ext_id.as_deref(),
                    &organization,
                    &name,
                    number,
                    false,
                )
                .await?;
            if rows.is_empty() {
                continue;
            }
            let label = format!("{organization}/{name}#{number}");
            let (ci, next_read_at) = match read {
                Some(read) => read,
                None => {
                    let ci = self
                        .read_ci_once(
                            &installation_id,
                            &organization,
                            &name,
                            Some(&head_sha),
                            &format!("{label} as its check suite completed"),
                            "the next sweep reads it",
                        )
                        .await;
                    // A day later, where the sweep is not reading it on every run for its
                    // state.
                    let next_read_at = self
                        .deliveries
                        .has_pull_request(&installation_id)
                        .await
                        .then(|| {
                            now + chrono::Duration::minutes(
                                GITHUB_PULL_REQUEST_READ_INTERVAL_MINUTES,
                            )
                        });
                    *read.insert((ci, next_read_at))
                }
            };
            if ci.is_none() {
                self.mark_due_for_read(&rows).await?;
                outcome = WebhookOutcome::handled("fix-pull-request-due-for-read");
                continue;
            }
            for row in &rows {
                self.reads
                    .record(
                        row,
                        FixPullRequestRead {
                            state: PullRequestState::Open,
                            merge_commit_sha: None,
                            merged_at: None,
                            ci,
                            label: label.clone(),
                        },
                        next_read_at,
                        &mut task_types,
                    )
                    .await?;
            }
            outcome = WebhookOutcome::handled("fix-pull-request-ci-read");
        }
        Ok(outcome)
    }

    /// OneUptime AI's rows of a pull request (`findOpenFixPullRequests`, extended to include
    /// closed rows for reopening or a merge whose reopening was missed): in each repository row
    /// connected through this installation whose project owns it.
    async fn fix_pull_requests(
        &self,
        installation_id: &str,
        repository_external_id: Option<&str>,
        organization_name: &str,
        repository_name: &str,
        number: i64,
        include_closed: bool,
    ) -> Result<Vec<FixPullRequestRow>, AiError> {
        let Ok(number) = i32::try_from(number) else {
            return Ok(Vec::new());
        };
        let ext_id = repository_external_id
            .map(str::trim)
            .filter(|id| !id.is_empty());
        let states: &[&str] = if include_closed {
            &["open", "closed"]
        } else {
            &["open"]
        };
        let rows = sqlx::query(
            r#"SELECT pr."_id", pr."projectId", pr."aiRunId", pr."pullRequestNumber", pr."ciStatus"
               FROM "AIAgentTaskPullRequest" pr
               INNER JOIN "CodeRepository" cr
                 ON cr."_id" = pr."codeRepositoryId" AND cr."deletedAt" IS NULL
               INNER JOIN "Project" p ON p."_id" = cr."projectId" AND p."deletedAt" IS NULL
               WHERE cr."gitHubAppInstallationId" = $1
                 AND p."gitHubAppInstallationId" = $1
                 AND cr."repositoryHostedAt" = 'GitHub'
                 AND (
                   ($6::text IS NOT NULL AND cr."codeHostRepositoryId" = $6)
                   OR (
                     ($6::text IS NULL OR cr."codeHostRepositoryId" IS NULL)
                     AND LOWER(cr."organizationName") = LOWER($2)
                     AND LOWER(cr."repositoryName") = LOWER($3)
                   )
                 )
                 AND pr."pullRequestNumber" = $4
                 AND pr."pullRequestState" = ANY($7)
                 AND pr."deletedAt" IS NULL
               ORDER BY pr."createdAt" ASC, pr."_id" ASC
               LIMIT $5"#,
        )
        .bind(installation_id)
        .bind(organization_name)
        .bind(repository_name)
        .bind(number)
        .bind(MAX_ROWS)
        .bind(ext_id)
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

    /// Reopens closed AI agent pull request rows and marks them due for a sync read.
    pub(super) async fn reopen_rows(&self, rows: &[FixPullRequestRow]) -> Result<(), AiError> {
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        sqlx::query(
            r#"UPDATE "AIAgentTaskPullRequest"
               SET "pullRequestState" = 'open',
                   "nextSyncAt" = now(),
                   "version" = "version" + 1,
                   "updatedAt" = now()
               WHERE "_id" = ANY($1)
                 AND "pullRequestState" IN ('open', 'closed')
                 AND "deletedAt" IS NULL"#,
        )
        .bind(&ids)
        .execute(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(())
    }

    /// Makes the sweep read `rows` on its next run.
    pub(super) async fn mark_due_for_read(
        &self,
        rows: &[FixPullRequestRow],
    ) -> Result<(), AiError> {
        let ids: Vec<Uuid> = rows.iter().map(|row| row.id).collect();
        sqlx::query(
            r#"UPDATE "AIAgentTaskPullRequest"
               SET "nextSyncAt" = now(), "version" = "version" + 1, "updatedAt" = now()
               WHERE "_id" = ANY($1) AND "pullRequestState" = 'open' AND "deletedAt" IS NULL"#,
        )
        .bind(&ids)
        .execute(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(())
    }

    /// The CI on a pull request's last commit (`readCiOnce`): by the commit, not the branch,
    /// which may be deleted with the merge. None when it cannot be read - no Checks
    /// permission, GitHub down, no App.
    async fn read_ci_once(
        &self,
        installation_id: &str,
        organization_name: &str,
        repository_name: &str,
        head_sha: Option<&str>,
        label: &str,
        otherwise: &str,
    ) -> Option<CodeHostCiSummary> {
        let head_sha = head_sha.filter(|sha| is_full_commit_sha(sha))?;
        let app = self.github_app.as_deref()?;
        match app
            .commit_check_runs_conclusion(
                installation_id,
                organization_name,
                repository_name,
                head_sha,
            )
            .await
        {
            Ok(summary) => Some(summary),
            Err(error) => {
                tracing::warn!(
                    "Could not read the CI of AI agent pull request {label}; {otherwise}: {error}"
                );
                None
            }
        }
    }
}

/// What people type after the "@" to address the App `app` (`getAppSlug`): as GitHub says it,
/// kept in `cache` for a day, or the slug of `github_app_name` (`GITHUB_APP_NAME`) when GitHub
/// cannot be asked. A cache that cannot be reached never stops it.
pub async fn read_app_slug(
    app: &GitHubApp,
    cache: &dyn CacheBackend,
    github_app_name: Option<&str>,
) -> Option<String> {
    match cache.get(APP_SLUG_CACHE_KEY).await {
        Ok(Some(slug)) if !slug.is_empty() => return Some(slug),
        Ok(_) => {}
        Err(error) => {
            tracing::debug!("Could not read the cached GitHub App slug: {error}");
        }
    }
    match app.read_slug().await {
        Ok(Some(slug)) => {
            if let Err(error) = cache
                .set(APP_SLUG_CACHE_KEY, slug.clone(), APP_SLUG_CACHED_FOR)
                .await
            {
                tracing::debug!("Could not cache the GitHub App slug: {error}");
            }
            return Some(slug);
        }
        Ok(None) => {}
        Err(error) => tracing::debug!(
            "Could not resolve the GitHub App slug from GitHub, falling back to GITHUB_APP_NAME: {error}"
        ),
    }
    github_app_name.and_then(slugify_app_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_payload_names_its_repository_installation_and_sender() {
        let payload = json!({
            "installation": { "id": 4242 },
            "repository": { "full_name": "acme/web" },
            "sender": { "login": "octo", "type": "User" },
        });
        assert_eq!(
            Asker::read(&payload),
            Some(Asker {
                installation_id: "4242".to_string(),
                organization_name: "acme".to_string(),
                repository_name: "web".to_string(),
                login: "octo".to_string(),
            })
        );
        for (path, value) in [
            ("installation", json!({})),
            ("repository", json!({ "full_name": "acme" })),
            ("repository", json!({ "full_name": "/web" })),
            ("sender", json!({})),
            // The App's own comments, and every other bot's, are nobody asking.
            ("sender", json!({ "login": "oneuptime[bot]" })),
            ("sender", json!({ "login": "octo", "type": "Bot" })),
        ] {
            let mut malformed = payload.clone();
            malformed[path] = value.clone();
            assert_eq!(Asker::read(&malformed), None, "{path}: {value}");
        }
    }

    #[test]
    fn a_number_and_a_commit_are_read_strictly() {
        assert_eq!(number_of(Some(&json!({ "number": 12 }))), Some(12));
        for value in [json!({ "number": "12" }), json!({ "number": 0 }), json!({})] {
            assert_eq!(number_of(Some(&value)), None, "{value}");
        }
        assert_eq!(number_of(None), None);
        assert!(is_full_commit_sha(&"a1".repeat(20)));
        for sha in ["a1", &"A1".repeat(20), &"g1".repeat(20)] {
            assert!(!is_full_commit_sha(sha), "{sha}");
        }
    }

    #[test]
    fn a_repository_names_its_trigger_label_or_takes_the_default() {
        let repository = |label: Option<&str>| ConnectedRepository {
            id: Uuid::nil(),
            project_id: Uuid::nil(),
            project_name: None,
            commands_enabled: true,
            trigger_label: label.map(str::to_string),
        };
        assert_eq!(repository(None).trigger_label(), "oneuptime");
        assert_eq!(repository(Some("  ")).trigger_label(), "oneuptime");
        assert_eq!(repository(Some(" ai-fix ")).trigger_label(), "ai-fix");
    }
}

#[cfg(test)]
#[path = "github_tests.rs"]
mod coverage_tests;
