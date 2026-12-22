//! GitHub App webhook signature verification, delivery deduplication, and event dispatch.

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
    GitHubChangeRepository, DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
};
use serde_json::{json, Value};
use std::time::Duration;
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
    )
}

fn extract_installation_id(payload: &Value) -> Option<String> {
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
            organization_name: org.to_string(),
            repository_name: name.to_string(),
            full_name: full_name.to_string(),
            default_branch,
            html_url,
        });
    }
    out
}

async fn import_installation_repos_for_linked_projects(
    state: &CoreDomainState,
    installation_id: &str,
    payload_repos: &[GitHubInstallationRepository],
) {
    let Ok(project_ids) = state
        .store
        .list_project_ids_for_github_installation(installation_id)
        .await
    else {
        return;
    };
    if project_ids.is_empty() {
        return;
    }
    let repos = if !payload_repos.is_empty() {
        payload_repos.to_vec()
    } else {
        match state
            .github_client
            .list_installation_repositories(installation_id)
            .await
        {
            Ok(repos) => repos,
            Err(err) => {
                // Logged, not read as "no repository": the next installation event, or
                // connecting again, imports them.
                tracing::error!(
                    %installation_id,
                    error = %err,
                    "GitHub webhook: could not list the installation's repositories"
                );
                return;
            }
        }
    };
    if repos.is_empty() {
        return;
    }
    for project_id in project_ids {
        if let Err(err) = state
            .store
            .import_github_repositories_for_project(&project_id, installation_id, &repos)
            .await
        {
            tracing::error!(
                %project_id,
                %installation_id,
                error = %err,
                "GitHub webhook: could not import the installation's repositories"
            );
        }
    }
}

pub(super) async fn claim_dedupe_key(state: &CoreDomainState, prefix: &str, id: &str) -> bool {
    let Some(atomic) = state.atomic_cache.as_ref() else {
        return true;
    };
    let key = format!("{prefix}{id}");
    atomic
        .set_if_absent(
            &key,
            "1".to_string(),
            Duration::from_secs(DELIVERY_DEDUPE_TTL_SECS),
        )
        .await
        .unwrap_or(true)
}

pub(super) async fn release_dedupe_key(state: &CoreDomainState, prefix: &str, id: &str) {
    if let Some(cache) = state.cache.as_ref() {
        let _ = cache.delete(&format!("{prefix}{id}")).await;
    }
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

    /// What `event` comes to. An error says the delivery was not dealt with: its fence is
    /// released, so GitHub's redelivery of it is read again.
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
/// ([`CodeWebhookHandler`]). Never throws: internal failures release the delivery fence and
/// return `{ handled: false, outcome: "error" }`.
pub async fn handle_interactive_webhook_event(
    state: &CoreDomainState,
    event: &str,
    delivery_id: Option<&str>,
    payload: &Value,
) -> GitHubWebhookHandlingResult {
    if !is_interactive_event(event) {
        return GitHubWebhookHandlingResult::not_handled("event-not-interactive");
    }

    if let Some(did) = delivery_id.filter(|d| !d.trim().is_empty()) {
        if !claim_dedupe_key(state, DELIVERY_DEDUPE_PREFIX, did).await {
            return GitHubWebhookHandlingResult::not_handled("duplicate-delivery");
        }
    }

    let result = match (event, state.code_webhooks.as_ref()) {
        ("deployment_status", _) => {
            handle_deployment_status_event(state, delivery_id, payload).await
        }
        ("release", _) => handle_release_event(state, delivery_id, payload).await,
        (_, Some(code)) => code.handle_github_event(event, delivery_id, payload).await,
        (_, None) => Ok(GitHubWebhookHandlingResult::not_handled("code-not-served")),
    };

    match result {
        Ok(res) => res,
        Err(error) => {
            tracing::error!(
                "Failed to handle GitHub webhook event \"{event}\" ({}): {error}",
                delivery_id.unwrap_or("no delivery id")
            );
            if let Some(did) = delivery_id.filter(|d| !d.trim().is_empty()) {
                release_dedupe_key(state, DELIVERY_DEDUPE_PREFIX, did).await;
            }
            GitHubWebhookHandlingResult::not_handled("error")
        }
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
    if let Some(ref ds_id) = dedupe_id {
        if !claim_dedupe_key(state, DEPLOYMENT_STATUS_DEDUPE_PREFIX, ds_id).await {
            return Ok(GitHubWebhookHandlingResult::not_handled(
                "duplicate-deployment-status",
            ));
        }
    }
    let gh_repo = GitHubChangeRepository {
        organization_name: org,
        repository_name: repo,
    };
    let entry =
        build_deployment_status_change_entry(&gh_repo, &parsed_event, delivery_id, Utc::now());
    if let Some(ch) = state.clickhouse.as_ref() {
        if let Err(err) = write_change_event_to_clickhouse(
            ch,
            &code_repo.project_id,
            &entry,
            None,
            DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
            None,
        )
        .await
        {
            if let Some(ref ds_id) = dedupe_id {
                release_dedupe_key(state, DEPLOYMENT_STATUS_DEDUPE_PREFIX, ds_id).await;
            }
            return Err(DomainError::Internal(format!(
                "Failed to write GitHub deployment_status change event to ClickHouse: {err}"
            )));
        }
    }
    Ok(GitHubWebhookHandlingResult::handled(
        "deployment-status-recorded",
        None,
    ))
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
    if let Some(ref rel_id) = dedupe_id {
        if !claim_dedupe_key(state, RELEASE_DEDUPE_PREFIX, rel_id).await {
            return Ok(GitHubWebhookHandlingResult::not_handled(
                "duplicate-release",
            ));
        }
    }
    let gh_repo = GitHubChangeRepository {
        organization_name: org,
        repository_name: repo,
    };
    let entry = build_release_change_entry(&gh_repo, &parsed_release, delivery_id, Utc::now());
    if let Some(ch) = state.clickhouse.as_ref() {
        if let Err(err) = write_change_event_to_clickhouse(
            ch,
            &code_repo.project_id,
            &entry,
            None,
            DEFAULT_CHANGE_EVENT_RETENTION_IN_DAYS,
            None,
        )
        .await
        {
            if let Some(ref rel_id) = dedupe_id {
                release_dedupe_key(state, RELEASE_DEDUPE_PREFIX, rel_id).await;
            }
            return Err(DomainError::Internal(format!(
                "Failed to write GitHub release change event to ClickHouse: {err}"
            )));
        }
    }
    Ok(GitHubWebhookHandlingResult::handled(
        "release-recorded",
        None,
    ))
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

    // Installation lifecycle: created -> import repos; deleted -> already cleared in record_github_webhook.
    if event_name == "installation" {
        let action = payload
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or_default();
        if action == "created" {
            if let Some(installation_id) = extract_installation_id(&payload) {
                let payload_repos = payload
                    .get("repositories")
                    .and_then(Value::as_array)
                    .map(|arr| extract_repos_from_payload_array(arr))
                    .unwrap_or_default();
                import_installation_repos_for_linked_projects(
                    state,
                    &installation_id,
                    &payload_repos,
                )
                .await;
            }
        }
    }

    // Installation repositories lifecycle: added -> import; removed -> remove.
    if event_name == "installation_repositories" {
        if let Some(installation_id) = extract_installation_id(&payload) {
            if let Some(added) = payload
                .get("repositories_added")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
            {
                let repos = extract_repos_from_payload_array(added);
                import_installation_repos_for_linked_projects(state, &installation_id, &repos)
                    .await;
            }
            if let Some(removed) = payload
                .get("repositories_removed")
                .and_then(Value::as_array)
                .filter(|a| !a.is_empty())
            {
                let full_names: Vec<String> = removed
                    .iter()
                    .filter_map(|r| r.get("full_name").and_then(Value::as_str))
                    .map(str::to_string)
                    .collect();
                let _ = state
                    .store
                    .remove_github_repositories_for_installation(&installation_id, &full_names)
                    .await;
            }
        }
    }

    // Interactive surface (never throws).
    let interactive =
        handle_interactive_webhook_event(state, event_name, delivery_id, &payload).await;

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
