//! When a GitHub pull request is reviewed against production on its own (Node's
//! `ProductionReviewGitHubTrigger`).
//!
//! GitHub tells the App about every pull request in every connected repository. A production
//! review reads the project's production telemetry and may spend its AI credits, and on a public
//! repository anyone can open a pull request - so OneUptime reviews one on its own only when all
//! of this holds, cheapest first: it opened, reopened, was pushed to or was marked ready for
//! review, and is open and not a draft; neither its author nor whoever did it is a bot; its
//! repository is connected to a project through the GitHub App and has Production Review on;
//! and its author can write to the repository, and so can whoever did it - GitHub's permission
//! API is asked. Anyone else's pull request is reviewed only when someone who can write asks.
//! Nothing is said in the thread when a pull request is not reviewed.

use chrono::Utc;
use ou_code_host::github::app::conversation::{is_bot_login, ConversationRepository};
use ou_code_host::github::app::replies::ReplyError;
use ou_code_host::github::app::GitHubApp;
use ou_code_host::github::write_failure::judge;
use serde_json::Value;
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::queue::{ProductionReviewQueue, ProductionReviewRequest, ReviewedHost};
use super::report::ProductionReviewTrigger;
use crate::code_webhooks::github::database_error;
use crate::AiError;

/// The `pull_request` actions that ask for a review (`REVIEWED_ACTIONS`).
pub const REVIEWED_ACTIONS: [&str; 4] = ["opened", "reopened", "synchronize", "ready_for_review"];

/// What became of a `pull_request` delivery (`ProductionReviewTriggerResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerOutcome {
    pub handled: bool,
    pub outcome: &'static str,
    pub ai_run_id: Option<Uuid>,
}

fn not_handled(outcome: &'static str) -> TriggerOutcome {
    TriggerOutcome {
        handled: false,
        outcome,
        ai_run_id: None,
    }
}

/// A GitHub user GitHub calls a bot, or whose login says it is one (`isBotUser`).
pub fn is_bot_user(user: Option<&Value>) -> bool {
    let login = user
        .and_then(|user| user.get("login"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    let kind = user
        .and_then(|user| user.get("type"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_lowercase();
    kind == "bot" || is_bot_login(login)
}

/// A repository connected through the App's installation, as a review is asked for it.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ConnectedRepository {
    id: Uuid,
    project_id: Uuid,
    is_production_review_enabled: bool,
}

/// The `pull_request` deliveries that may ask for a review.
#[derive(Debug, Clone)]
pub struct ProductionReviewGitHubTrigger {
    pool: PgPool,
    app: std::sync::Arc<GitHubApp>,
    queue: ProductionReviewQueue,
}

impl ProductionReviewGitHubTrigger {
    pub fn new(pool: PgPool, app: std::sync::Arc<GitHubApp>, queue: ProductionReviewQueue) -> Self {
        Self { pool, app, queue }
    }

    /// The repository a delivery's repository is, connected through its installation, which its
    /// project must own (`GitHubCommandAuthorizer.resolveConnectedRepository`): the oldest
    /// connection when more than one project connected it.
    async fn connected_repository(
        &self,
        installation_id: &str,
        repository_external_id: Option<&str>,
        organization_name: &str,
        repository_name: &str,
    ) -> Result<Option<ConnectedRepository>, sqlx::Error> {
        let row = sqlx::query(
            r#"SELECT cr."_id", cr."projectId", cr."isProductionReviewEnabled"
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
        .bind(repository_external_id)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            Ok(ConnectedRepository {
                id: row.try_get("_id")?,
                project_id: row.try_get("projectId")?,
                is_production_review_enabled: row
                    .try_get::<Option<bool>, _>("isProductionReviewEnabled")?
                    == Some(true),
            })
        })
        .transpose()
    }

    /// `canWrite`: whether a GitHub user may write to the repository - write, maintain or admin,
    /// the permission that may command the App. A failure answers no.
    pub async fn can_write(
        &self,
        installation_id: &str,
        organization_name: &str,
        repository_name: &str,
        login: &str,
    ) -> bool {
        let repository = ConversationRepository {
            installation_id,
            organization_name,
            repository_name,
        };
        self.may_write(repository, login).await.unwrap_or(false)
    }

    /// As [`Self::can_write`], but a failure that may pass is an error.
    async fn may_write(
        &self,
        repository: ConversationRepository<'_>,
        login: &str,
    ) -> Result<bool, AiError> {
        let asked: Result<bool, ReplyError> = async {
            let writer = self.app.conversation_writer(repository).await?;
            Ok(writer.user_permission(login).await?.can_command_app())
        }
        .await;
        asked.or_else(|error| {
            tracing::debug!("Production review: could not ask GitHub who may write: {error}");
            if judge(&error, Utc::now()).is_permanent {
                Ok(false)
            } else {
                Err(AiError::Internal(error.to_string()))
            }
        })
    }

    /// `onPullRequestChanged`: a `pull_request` delivery - a review queued when everything above
    /// holds. Says nothing in the thread. An error says the delivery was not dealt with, and may
    /// be again.
    pub async fn on_pull_request_changed(
        &self,
        payload: &Value,
    ) -> Result<TriggerOutcome, AiError> {
        let action = payload
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if !REVIEWED_ACTIONS.contains(&action) {
            return Ok(not_handled("action-not-reviewed"));
        }
        let pull_request = payload.get("pull_request");
        let Some(number) = pull_request
            .and_then(|pull_request| pull_request.get("number"))
            .and_then(Value::as_u64)
            .filter(|number| *number > 0)
        else {
            return Ok(not_handled("no-pull-request"));
        };
        if pull_request
            .and_then(|pull_request| pull_request.get("state"))
            .and_then(Value::as_str)
            != Some("open")
        {
            return Ok(not_handled("pull-request-not-open"));
        }
        if pull_request.and_then(|pull_request| pull_request.get("draft"))
            == Some(&Value::Bool(true))
        {
            return Ok(not_handled("pull-request-draft"));
        }
        let author = pull_request.and_then(|pull_request| pull_request.get("user"));
        let author_login = author
            .and_then(|author| author.get("login"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let sender = payload.get("sender");
        let sender_login = sender
            .and_then(|sender| sender.get("login"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        if author_login.is_empty()
            || sender_login.is_empty()
            || is_bot_user(author)
            || is_bot_user(sender)
        {
            return Ok(not_handled("bot-or-unknown-author"));
        }
        let full_name = payload
            .get("repository")
            .and_then(|repository| repository.get("full_name"))
            .and_then(Value::as_str)
            .unwrap_or_default();
        let installation_id = match payload
            .get("installation")
            .and_then(|installation| installation.get("id"))
        {
            Some(Value::Number(id)) => id.to_string(),
            Some(Value::String(id)) => id.clone(),
            _ => String::new(),
        };
        let Some((organization_name, repository_name)) = full_name
            .split_once('/')
            .filter(|(owner, name)| !owner.is_empty() && !name.is_empty())
        else {
            return Ok(not_handled("unresolvable-repository"));
        };
        if installation_id.is_empty() {
            return Ok(not_handled("unresolvable-repository"));
        }
        let repository_external_id = match payload
            .get("repository")
            .and_then(|repository| repository.get("id"))
        {
            Some(Value::Number(id)) => Some(id.to_string()),
            Some(Value::String(id)) if !id.trim().is_empty() => Some(id.trim().to_string()),
            _ => None,
        };
        let Some(repository) = self
            .connected_repository(
                &installation_id,
                repository_external_id.as_deref(),
                organization_name,
                repository_name,
            )
            .await
            .map_err(database_error)?
        else {
            return Ok(not_handled("repository-not-connected"));
        };
        if !repository.is_production_review_enabled {
            return Ok(not_handled("production-review-off"));
        }
        let asked_of = ConversationRepository {
            installation_id: &installation_id,
            organization_name,
            repository_name,
        };
        if !self.may_write(asked_of, author_login).await? {
            return Ok(not_handled("author-cannot-write"));
        }
        if sender_login.to_lowercase() != author_login.to_lowercase()
            && !self.may_write(asked_of, sender_login).await?
        {
            return Ok(not_handled("sender-cannot-write"));
        }
        let head = pull_request.and_then(|pull_request| pull_request.get("head"));
        let head_repository = head
            .and_then(|head| head.get("repo"))
            .and_then(|repository| repository.get("full_name"))
            .and_then(Value::as_str);
        let is_from_fork = head_repository.is_none_or(|head| {
            head.to_lowercase() != format!("{organization_name}/{repository_name}").to_lowercase()
        });
        let run = self
            .queue
            .request(&ProductionReviewRequest {
                project_id: repository.project_id,
                code_repository_id: repository.id,
                pull_request_number: number,
                pull_request_title: pull_request
                    .and_then(|pull_request| pull_request.get("title"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                head_sha: head
                    .and_then(|head| head.get("sha"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                is_from_fork,
                trigger: ProductionReviewTrigger::PullRequestChanged,
                is_author_trusted: true,
                requested_by_login: Some(sender_login.to_string()),
                requested_by_user_id: None,
                is_immediate: false,
                host: ReviewedHost::GitHub {
                    installation_id: installation_id.clone(),
                    organization_name: organization_name.to_string(),
                    repository_name: repository_name.to_string(),
                },
            })
            .await
            .map_err(database_error)?;
        tracing::debug!("Production review of {full_name}#{number} asked for ({action}).");
        Ok(TriggerOutcome {
            handled: true,
            outcome: "queued",
            ai_run_id: Some(run.id),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_bot_is_told_by_its_type_or_its_login() {
        assert!(is_bot_user(Some(
            &json!({ "login": "renovate", "type": "Bot" })
        )));
        assert!(is_bot_user(Some(
            &json!({ "login": "dependabot[bot]", "type": "User" })
        )));
        assert!(!is_bot_user(Some(
            &json!({ "login": "octocat", "type": "User" })
        )));
        assert!(!is_bot_user(None));
        assert_eq!(
            REVIEWED_ACTIONS,
            ["opened", "reopened", "synchronize", "ready_for_review"]
        );
    }
}
