//! GitHub App webhook signature verification, delivery deduplication, and event dispatch.

use super::installation_repositories::RepositoriesChange;
use super::once::{failed_just_now, once};
use super::*;
use crate::state::{CoreDomainState, GitHubInstallationRepository};
use crate::DomainError;
use async_trait::async_trait;
use axum::body::Bytes;
use axum::http::HeaderMap;
use axum::Json;
use chrono::Utc;
use ou_db_ch::{
    build_deployment_status_change_entry, build_release_change_entry,
    parse_github_deployment_status, parse_github_release, write_change_event_to_clickhouse,
    GitHubChangeRepository, ParsedChangeEventEntry, DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
};
use serde_json::{json, Value};
use uuid::Uuid;

/// Outcome of the interactive GitHub webhook handler (Node's `GitHubWebhookHandlingResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitHubWebhookHandlingResult {
    /// Whether this delivery started a run, replied, or updated a tracked PR/event.
    pub handled: bool,
    /// Machine-readable outcome code matching Node's `GitHubWebhookHandler`.
    pub outcome: String,
    /// Created `AIRun` UUID, if one was queued.
    pub ai_run_id: Option<String>,
}

impl GitHubWebhookHandlingResult {
    /// Nothing was done with the delivery, for `outcome`.
    pub fn not_handled(outcome: impl Into<String>) -> Self {
        Self {
            handled: false,
            outcome: outcome.into(),
            ai_run_id: None,
        }
    }

    /// Something was done with the delivery: `outcome`, and the run it started.
    pub fn handled(outcome: impl Into<String>, ai_run_id: Option<String>) -> Self {
        Self {
            handled: true,
            outcome: outcome.into(),
            ai_run_id,
        }
    }
}

fn is_interactive_event(event: &str) -> bool {
    matches!(
        event,
        "issue_comment"
            | "issues"
            | "pull_request"
            | "pull_request_review"
            | "pull_request_review_comment"
            | "check_suite"
            | "check_run"
            | "workflow_run"
            | "deployment_status"
            | "release"
            | "repository"
    )
}

pub(super) fn extract_installation_id(payload: &Value) -> Option<String> {
    let raw = match payload.get("installation").and_then(|i| i.get("id")) {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => return None,
    };
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn extract_repo(payload: &Value) -> Option<(String, String)> {
    let repo = payload.get("repository")?;
    if let Some(full_name) = repo.get("full_name").and_then(Value::as_str) {
        if let Some((org, name)) = full_name.split_once('/') {
            if !org.is_empty() && !name.is_empty() {
                return Some((org.to_string(), name.to_string()));
            }
        }
    }
    let org = repo
        .get("owner")
        .and_then(|o| o.get("login"))
        .and_then(Value::as_str)?;
    let name = repo.get("name").and_then(Value::as_str)?;
    (!org.is_empty() && !name.is_empty()).then(|| (org.to_string(), name.to_string()))
}

fn extract_repo_id(repo: &Value) -> Option<String> {
    let raw = match repo.get("id") {
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.clone(),
        _ => return None,
    };
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

fn extract_repo_url(payload: &Value) -> Option<String> {
    payload
        .get("repository")
        .and_then(|r| r.get("html_url"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|url| !url.is_empty())
        .map(str::to_string)
}

fn extract_previous_repo_name(
    payload: &Value,
    current_org: &str,
    current_repo: &str,
) -> Option<(String, String)> {
    let changes = payload.get("changes")?;
    if let Some(old_name) = changes
        .get("repository")
        .and_then(|r| r.get("name"))
        .and_then(|n| n.get("from"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some((current_org.to_string(), old_name.to_string()));
    }
    let old_owner = changes
        .get("owner")
        .and_then(|o| o.get("from"))
        .and_then(|from| {
            from.get("organization")
                .or_else(|| from.get("user"))
                .and_then(|actor| actor.get("login"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some((old_owner.to_string(), current_repo.to_string()))
}

pub(super) fn extract_repos_from_payload_array(arr: &[Value]) -> Vec<GitHubInstallationRepository> {
    let mut out = Vec::new();
    for item in arr {
        let Some(full_name) = item.get("full_name").and_then(Value::as_str) else {
            continue;
        };
        let Some((org, name)) = full_name.split_once('/') else {
            continue;
        };
        if org.is_empty() || name.is_empty() {
            continue;
        }
        let default_branch = item
            .get("default_branch")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("main")
            .to_string();
        let html_url = item
            .get("html_url")
            .and_then(Value::as_str)
            .map(str::to_string)
            .unwrap_or_else(|| format!("https://github.com/{org}/{name}"));
        out.push(GitHubInstallationRepository {
            external_id: extract_repo_id(item),
            organization_name: org.to_string(),
            repository_name: name.to_string(),
            full_name: full_name.to_string(),
            description: item
                .get("description")
                .and_then(Value::as_str)
                .filter(|text| !text.is_empty())
                .map(str::to_string),
            default_branch,
            html_url,
        });
    }
    out
}

/// A GitLab, Forgejo or Gitea delivery whose secret or signature verified against its
/// repository's.
#[derive(Debug, Clone, Copy)]
pub struct VerifiedCodeHostDelivery<'a> {
    /// The server it came from.
    pub provider: CodeHostWebhookProvider,
    /// The repository's row.
    pub code_repository_id: Uuid,
    /// The event it says it is.
    pub event: &'a str,
    /// Its id, when the server gave one.
    pub delivery_id: Option<&'a str>,
    /// Its body.
    pub payload: &'a Value,
}

/// What Code does with one of a code host's events once its signature verified and it was not
/// read before (Node's `GitHubWebhookHandler` and `CodeHostWebhookHandler`): a comment that
/// mentions OneUptime, an issue handed to it, a pull request that changed, or its CI. The
/// server wires `ou_ai::code_webhooks`.
#[async_trait]
pub trait CodeWebhookHandler: Send + Sync {
    /// The GitHub App's slug, as GitHub says it: what people type after the "@", and what its
    /// install page is named by. None when no App is configured.
    async fn github_app_slug(&self) -> Option<String>;

    /// What `event` comes to. An error says the delivery was not dealt with: it is read when
    /// GitHub sends it again.
    async fn handle_github_event(
        &self,
        event: &str,
        delivery_id: Option<&str>,
        payload: &Value,
    ) -> Result<GitHubWebhookHandlingResult, DomainError>;

    /// What a GitLab, Forgejo or Gitea `delivery` comes to, as [`Self::handle_github_event`].
    async fn handle_code_host_event(
        &self,
        delivery: VerifiedCodeHostDelivery<'_>,
    ) -> Result<GitHubWebhookHandlingResult, DomainError>;
}

/// Interactive decision tree matching Node's `GitHubWebhookHandler.handleEvent`: a deployment
/// or a release is recorded as a change here, and every other interactive event is Code's
/// ([`CodeWebhookHandler`]). A delivery that failed is an error for GitHub to show, and is read
/// when it is sent again.
pub async fn handle_interactive_webhook_event(
    state: &CoreDomainState,
    event: &str,
    delivery_id: Option<&str>,
    payload: &Value,
) -> Result<GitHubWebhookHandlingResult, DomainError> {
    if !is_interactive_event(event) {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "event-not-interactive",
        ));
    }

    let delivery = delivery_id.filter(|id| !id.trim().is_empty());
    let handled = once(state, DELIVERY_DEDUPE_PREFIX, delivery, async {
        match (event, state.code_webhooks.as_ref()) {
            ("repository", _) => handle_repository_event(state, payload).await,
            ("deployment_status", _) => {
                handle_deployment_status_event(state, delivery_id, payload).await
            }
            ("release", _) => handle_release_event(state, delivery_id, payload).await,
            (_, Some(code)) => code.handle_github_event(event, delivery_id, payload).await,
            (_, None) => Ok(GitHubWebhookHandlingResult::not_handled("code-not-served")),
        }
    });
    match handled.await {
        Ok(Some(result)) => Ok(result),
        Ok(None) => Ok(GitHubWebhookHandlingResult::not_handled(
            "duplicate-delivery",
        )),
        Err(error) => {
            tracing::error!(
                "Failed to handle GitHub webhook event \"{event}\" ({}): {error}",
                delivery_id.unwrap_or("no delivery id")
            );
            Err(failed_just_now())
        }
    }
}

async fn sync_payload_repository_identity(
    state: &CoreDomainState,
    payload: &Value,
    include_previous: bool,
) -> Result<bool, DomainError> {
    let (Some((org, repo)), Some(installation_id)) =
        (extract_repo(payload), extract_installation_id(payload))
    else {
        return Ok(false);
    };
    let ext_id = payload.get("repository").and_then(extract_repo_id);
    let repo_url = extract_repo_url(payload);
    let previous = include_previous
        .then(|| extract_previous_repo_name(payload, &org, &repo))
        .flatten();
    state
        .store
        .sync_github_repository_identity(
            &installation_id,
            ext_id.as_deref(),
            &org,
            &repo,
            repo_url.as_deref(),
            previous
                .as_ref()
                .map(|(old_org, old_repo)| (old_org.as_str(), old_repo.as_str())),
        )
        .await
}

async fn handle_repository_event(
    state: &CoreDomainState,
    payload: &Value,
) -> Result<GitHubWebhookHandlingResult, DomainError> {
    let action = payload
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !matches!(action, "renamed" | "transferred") {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "repository-action-not-tracked",
        ));
    }
    if sync_payload_repository_identity(state, payload, true).await? {
        Ok(GitHubWebhookHandlingResult::handled(
            "repository-updated",
            None,
        ))
    } else {
        Ok(GitHubWebhookHandlingResult::not_handled(
            "repository-not-connected",
        ))
    }
}

async fn handle_deployment_status_event(
    state: &CoreDomainState,
    delivery_id: Option<&str>,
    payload: &Value,
) -> Result<GitHubWebhookHandlingResult, DomainError> {
    let Some(parsed_event) = parse_github_deployment_status(payload) else {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "deployment-status-not-actionable",
        ));
    };
    let (Some((org, repo)), Some(installation_id)) =
        (extract_repo(payload), extract_installation_id(payload))
    else {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "unresolvable-context",
        ));
    };
    let Some(code_repo) = state
        .store
        .find_connected_github_repository(&installation_id, &org, &repo)
        .await?
    else {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "repository-not-connected",
        ));
    };
    let dedupe_id = parsed_event
        .deployment_status_id
        .map(|id| format!("{}:{id}", code_repo.project_id))
        .or_else(|| delivery_id.map(|d| format!("{}:{d}", code_repo.project_id)));
    let gh_repo = GitHubChangeRepository {
        organization_name: org,
        repository_name: repo,
    };
    let entry =
        build_deployment_status_change_entry(&gh_repo, &parsed_event, delivery_id, Utc::now());
    let recorded = once(
        state,
        DEPLOYMENT_STATUS_DEDUPE_PREFIX,
        dedupe_id.as_deref(),
        record_change(state, "deployment_status", &code_repo.project_id, &entry),
    )
    .await?;
    Ok(match recorded {
        Some(()) => GitHubWebhookHandlingResult::handled("deployment-status-recorded", None),
        None => GitHubWebhookHandlingResult::not_handled("duplicate-deployment-status"),
    })
}

async fn handle_release_event(
    state: &CoreDomainState,
    delivery_id: Option<&str>,
    payload: &Value,
) -> Result<GitHubWebhookHandlingResult, DomainError> {
    let Some(parsed_release) = parse_github_release(payload) else {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "release-not-actionable",
        ));
    };
    let (Some((org, repo)), Some(installation_id)) =
        (extract_repo(payload), extract_installation_id(payload))
    else {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "unresolvable-context",
        ));
    };
    let Some(code_repo) = state
        .store
        .find_connected_github_repository(&installation_id, &org, &repo)
        .await?
    else {
        return Ok(GitHubWebhookHandlingResult::not_handled(
            "repository-not-connected",
        ));
    };
    let dedupe_id = parsed_release
        .release_id
        .map(|id| format!("{}:{id}", code_repo.project_id))
        .or_else(|| delivery_id.map(|d| format!("{}:{d}", code_repo.project_id)));
    let gh_repo = GitHubChangeRepository {
        organization_name: org,
        repository_name: repo,
    };
    let entry = build_release_change_entry(&gh_repo, &parsed_release, delivery_id, Utc::now());
    let recorded = once(
        state,
        RELEASE_DEDUPE_PREFIX,
        dedupe_id.as_deref(),
        record_change(state, "release", &code_repo.project_id, &entry),
    )
    .await?;
    Ok(match recorded {
        Some(()) => GitHubWebhookHandlingResult::handled("release-recorded", None),
        None => GitHubWebhookHandlingResult::not_handled("duplicate-release"),
    })
}

/// Writes what the GitHub event `event` changed to the project's changes.
async fn record_change(
    state: &CoreDomainState,
    event: &str,
    project_id: &str,
    entry: &ParsedChangeEventEntry,
) -> Result<(), DomainError> {
    let Some(clickhouse) = state.clickhouse.as_ref() else {
        return Ok(());
    };
    let retention = DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS;
    write_change_event_to_clickhouse(clickhouse, project_id, entry, None, retention, None)
        .await
        .map(drop)
        .map_err(|error| {
            DomainError::Internal(format!(
                "Failed to write GitHub {event} change event to ClickHouse: {error}"
            ))
        })
}

/// `POST /api/github/webhook` (#14164, #13889).
pub async fn handle_github_webhook(
    state: &CoreDomainState,
    headers: &HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let signature = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("Missing webhook signature".to_string()))?;

    let secret = state
        .config
        .github_webhook_secret
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("Invalid webhook signature".to_string()))?;

    if !ou_http_kit::verify_sha256_signature(secret, &body, signature) {
        return Err(DomainError::BadData(
            "Invalid webhook signature".to_string(),
        ));
    }

    let event_name = headers
        .get("x-github-event")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unknown");
    let delivery_id = headers
        .get("x-github-delivery")
        .and_then(|v| v.to_str().ok());

    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| DomainError::BadData("Invalid GitHub webhook JSON payload.".to_string()))?;

    // Record the verified delivery (handles `installation.deleted` in PgCoreStore too).
    state
        .store
        .record_github_webhook(event_name, payload.clone())
        .await?;

    // Sync connected repository identity from any verified delivery carrying repository +
    // installation (backfilling codeHostRepositoryId on first delivery and following renames
    // or transfers even if a `repository` event was missed).
    let is_repo_rename = event_name == "repository"
        && matches!(
            payload.get("action").and_then(Value::as_str),
            Some("renamed" | "transferred")
        );
    if !is_repo_rename {
        if let Err(error) = sync_payload_repository_identity(state, &payload, false).await {
            tracing::warn!(%error, "GitHub webhook: failed to sync repository identity");
        }
    }

    // The repositories of an installation: what an uninstalled one had is cleared already
    // (`record_github_webhook`).
    if let Some(change) = RepositoriesChange::of(event_name, &payload) {
        change.make(state).await?;
    }

    let interactive =
        handle_interactive_webhook_event(state, event_name, delivery_id, &payload).await?;

    Ok(Json(json!({
        "success": true,
        "message": "Webhook received",
        "handled": interactive.handled,
        "outcome": interactive.outcome,
    })))
}

// ============================================================================
// GitLab, Forgejo & Gitea Webhooks (`CodeHostWebhookAPI`, #14455 Finding 5)
// ============================================================================
