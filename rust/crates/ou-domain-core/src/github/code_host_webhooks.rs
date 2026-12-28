//! GitLab, Forgejo, and Gitea webhook verification and delivery dispatch.

use super::github_webhooks::VerifiedCodeHostDelivery;
use super::once::{failed_just_now, once};
use super::*;
use crate::state::CoreDomainState;
use crate::DomainError;
use axum::body::Bytes;
use axum::http::HeaderMap;
use axum::Json;
use ou_code_host::webhooks::{self, WebhookRepository};
use ou_crypto::{read_stored_value, timing_safe_equal};
use serde_json::{json, Value};
use sqlx::Row;
use url::Url;
use uuid::Uuid;

/// Non-GitHub code hosts delivering webhooks to `/api/{gitlab,forgejo,gitea}/webhook[/:id]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CodeHostWebhookProvider {
    /// GitLab (`X-Gitlab-Token` timing-safe secret token verification).
    GitLab,
    /// Forgejo (`X-Forgejo-Signature` / `X-Gitea-Signature` / `X-Hub-Signature-256` HMAC-SHA256).
    Forgejo,
    /// Gitea (same HMAC-SHA256 signature verification as Forgejo).
    Gitea,
}

impl CodeHostWebhookProvider {
    /// Display label used in responses and logs.
    pub const fn label(self) -> &'static str {
        match self {
            Self::GitLab => "GitLab",
            Self::Forgejo => "Forgejo",
            Self::Gitea => "Gitea",
        }
    }

    /// Lowercase slug for cache keys and webhook recording.
    pub const fn slug(self) -> &'static str {
        match self {
            Self::GitLab => "gitlab",
            Self::Forgejo => "forgejo",
            Self::Gitea => "gitea",
        }
    }
}

/// Timing-safe verification of GitLab's `X-Gitlab-Token` header against the
/// repository's stored secret token (compares SHA-256 digests so secret length
/// is never leaked; fails closed when either is empty).
pub fn verify_gitlab_webhook_token(received: Option<&str>, secret: Option<&str>) -> bool {
    let (Some(token), Some(expected)) = (received, secret) else {
        return false;
    };
    if token.is_empty() || expected.trim().is_empty() {
        return false;
    }
    let received_digest = sha256_hex(token);
    let expected_digest = sha256_hex(expected);
    timing_safe_equal(&received_digest, &expected_digest)
}

/// Computes lowercase hex HMAC-SHA256 over exact raw webhook bytes.
pub fn compute_code_host_hmac_sha256(raw_body: &[u8], secret: &str) -> Option<String> {
    Some(ou_crypto::hmac_sha256_hex(secret.as_bytes(), raw_body))
}

/// Timing-safe verification of Forgejo/Gitea HMAC-SHA256 webhook signatures: every one the
/// delivery carries among `X-Forgejo-Signature`, `X-Gitea-Signature` and
/// `X-Hub-Signature-256` must be its body's, so a forged one is never passed by for another.
/// Fails closed if `raw_body` is empty, `secret` is empty, or it carries none.
pub fn verify_forgejo_webhook_signature(
    headers: &HeaderMap,
    raw_body: &[u8],
    secret: Option<&str>,
) -> bool {
    let Some(secret) = secret.filter(|s| !s.trim().is_empty()) else {
        return false;
    };
    if raw_body.is_empty() {
        return false;
    }
    let Some(expected_hex) = compute_code_host_hmac_sha256(raw_body, secret) else {
        return false;
    };
    let is_expected = |raw_sig: &str, require_prefix: bool| -> bool {
        let trimmed = raw_sig.trim();
        let has_prefix = trimmed
            .get(..7)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("sha256="));
        let hex_part = match trimmed.get(7..) {
            Some(rest) if has_prefix => rest,
            _ if require_prefix => return false,
            _ => trimmed,
        };
        if hex_part.len() != 64 || !hex_part.bytes().all(|b| b.is_ascii_hexdigit()) {
            return false;
        }
        timing_safe_equal(&hex_part.to_ascii_lowercase(), &expected_hex)
    };
    let carried: Vec<(&str, bool)> = [
        ("x-forgejo-signature", false),
        ("x-gitea-signature", false),
        ("x-hub-signature-256", true),
    ]
    .into_iter()
    .filter_map(|(name, require_prefix)| {
        headers
            .get(name)
            .and_then(|value| value.to_str().ok())
            .filter(|signature| !signature.trim().is_empty())
            .map(|signature| (signature, require_prefix))
    })
    .collect();
    !carried.is_empty()
        && carried
            .into_iter()
            .all(|(signature, require_prefix)| is_expected(signature, require_prefix))
}

/// The most rows of one repository tried for a delivery
/// (`MAX_CONNECTED_REPOSITORY_CANDIDATES`): more than one project may have connected it, each
/// with its own secret.
const MAX_CONNECTED_REPOSITORY_CANDIDATES: i64 = 10;

/// What of a repository's row a delivery is verified with.
const CANDIDATE_COLUMNS: &str = r#""_id", "organizationName", "repositoryName", "repositoryUrl",
    "gitLabProjectId", "codeHostRepositoryId", "secretToken""#;

/// A repository with a webhook secret, which a delivery may be about.
#[derive(Debug, Clone)]
struct CandidateCodeRepositoryRow {
    id: Uuid,
    organization_name: String,
    repository_name: String,
    repository_url: Option<String>,
    gitlab_project_id: Option<String>,
    code_host_repository_id: Option<String>,
    secret_token: String,
}

impl CandidateCodeRepositoryRow {
    fn read(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        let text = |column: &str| -> Result<String, sqlx::Error> {
            Ok(row
                .try_get::<Option<String>, _>(column)?
                .unwrap_or_default())
        };
        Ok(Self {
            id: row.try_get("_id")?,
            organization_name: text("organizationName")?,
            repository_name: text("repositoryName")?,
            repository_url: row.try_get("repositoryUrl")?,
            gitlab_project_id: row
                .try_get::<Option<String>, _>("gitLabProjectId")?
                .filter(|id| !id.trim().is_empty()),
            code_host_repository_id: row
                .try_get::<Option<String>, _>("codeHostRepositoryId")?
                .filter(|id| !id.trim().is_empty()),
            secret_token: text("secretToken")?,
        })
    }
}

/// The rows a delivery may be about (`findCandidateRepositories`): the one its address names,
/// else those of the project or path its payload does - the oldest connection first. One
/// without a webhook secret is none: nothing could verify the delivery.
async fn candidate_repositories(
    pool: &sqlx::PgPool,
    provider: CodeHostWebhookProvider,
    code_repository_id: Option<&str>,
    payload_repository: Option<&WebhookRepository>,
) -> Result<Vec<CandidateCodeRepositoryRow>, sqlx::Error> {
    // A repository on Gitea is kept as Forgejo's, whose API it has.
    let hosts: &[&str] = match provider {
        CodeHostWebhookProvider::GitLab => &["GitLab"],
        CodeHostWebhookProvider::Forgejo | CodeHostWebhookProvider::Gitea => &["Forgejo", "Gitea"],
    };
    let of = |condition: &str| {
        sqlx::AssertSqlSafe(format!(
            r#"SELECT {CANDIDATE_COLUMNS} FROM "CodeRepository"
               WHERE "repositoryHostedAt" = ANY($1) AND "deletedAt" IS NULL
                 AND COALESCE("secretToken", '') <> '' AND {condition}
               ORDER BY "createdAt" ASC, "_id" ASC
               LIMIT {MAX_CONNECTED_REPOSITORY_CANDIDATES}"#
        ))
    };
    let read = |rows: Vec<sqlx::postgres::PgRow>| {
        rows.iter()
            .map(CandidateCodeRepositoryRow::read)
            .collect::<Result<Vec<_>, _>>()
    };
    if let Some(id) = code_repository_id {
        let Ok(id) = Uuid::parse_str(id.trim()) else {
            return Ok(Vec::new());
        };
        return read(
            sqlx::query(of(r#""_id" = $2"#))
                .bind(hosts)
                .bind(id)
                .fetch_all(pool)
                .await?,
        );
    }
    let Some(named) = payload_repository else {
        return Ok(Vec::new());
    };
    if let (CodeHostWebhookProvider::GitLab, Some(project_id)) =
        (provider, named.external_id.as_deref())
    {
        let by_project = sqlx::query(of(r#""gitLabProjectId" = $2"#))
            .bind(hosts)
            .bind(project_id)
            .fetch_all(pool)
            .await?;
        if !by_project.is_empty() {
            return read(by_project);
        }
    }
    if let (CodeHostWebhookProvider::Forgejo | CodeHostWebhookProvider::Gitea, Some(repo_id)) =
        (provider, named.external_id.as_deref())
    {
        let by_host_id = sqlx::query(of(r#""codeHostRepositoryId" = $2"#))
            .bind(hosts)
            .bind(repo_id)
            .fetch_all(pool)
            .await?;
        if !by_host_id.is_empty() {
            return read(by_host_id);
        }
    }
    read(
        sqlx::query(of(
            r#"LOWER("organizationName") = LOWER($2) AND LOWER("repositoryName") = LOWER($3)"#,
        ))
        .bind(hosts)
        .bind(&named.organization_name)
        .bind(&named.repository_name)
        .fetch_all(pool)
        .await?,
    )
}

fn url_origin(raw: Option<&str>) -> Option<String> {
    let parsed = Url::parse(raw?.trim()).ok()?;
    let host = parsed.host_str()?.to_ascii_lowercase();
    let scheme = parsed.scheme().to_ascii_lowercase();
    match parsed.port() {
        Some(p) => Some(format!("{scheme}://{host}:{p}")),
        None => Some(format!("{scheme}://{host}")),
    }
}

/// Whether a delivery's repository is `candidate` (`doesRepositoryMatchPayload`): on the same
/// server, and the same GitLab project, or of the same path.
fn code_repo_matches_payload(
    provider: CodeHostWebhookProvider,
    candidate: &CandidateCodeRepositoryRow,
    named: &WebhookRepository,
) -> bool {
    if let (Some(payload_origin), Some(stored_origin)) = (
        url_origin(named.web_url.as_deref()),
        url_origin(candidate.repository_url.as_deref()),
    ) {
        if payload_origin != stored_origin {
            return false;
        }
    }
    if let (CodeHostWebhookProvider::GitLab, Some(stored), Some(said)) = (
        provider,
        candidate.gitlab_project_id.as_deref(),
        named.external_id.as_deref(),
    ) {
        return stored.trim() == said.trim();
    }
    if let (
        CodeHostWebhookProvider::Forgejo | CodeHostWebhookProvider::Gitea,
        Some(stored),
        Some(said),
    ) = (
        provider,
        candidate.code_host_repository_id.as_deref(),
        named.external_id.as_deref(),
    ) {
        return stored.trim() == said.trim();
    }
    let same = |stored: &str, said: &str| {
        !stored.trim().is_empty() && stored.trim().eq_ignore_ascii_case(said.trim())
    };
    same(&candidate.organization_name, &named.organization_name)
        && same(&candidate.repository_name, &named.repository_name)
}

fn decrypt_repo_secret(state: &CoreDomainState, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let secret = read_stored_value(
        trimmed,
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
    );
    if secret.is_none() {
        tracing::warn!("Could not decrypt stored code repository webhook secret; refusing webhook");
    }
    secret
}

/// `POST /api/{gitlab,forgejo,gitea}/webhook[/{codeRepositoryId}]` (`#14455` Finding 5).
///
/// Authenticates each incoming webhook against the connected `"CodeRepository"`'s
/// encrypted `secretToken` (`X-Gitlab-Token` for GitLab; HMAC-SHA256 over exact raw
/// body bytes for Forgejo/Gitea), fails closed when unconfigured or invalid, and hands a
/// delivery read for the first time to Code ([`CodeWebhookHandler::handle_code_host_event`]).
pub async fn handle_code_host_webhook(
    state: &CoreDomainState,
    provider: CodeHostWebhookProvider,
    code_repository_id: Option<&str>,
    headers: &HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    if provider == CodeHostWebhookProvider::GitLab {
        let has_token = headers
            .get("x-gitlab-token")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| !s.is_empty());
        if !has_token {
            return Err(DomainError::BadData("Missing webhook token.".to_string()));
        }
    } else {
        let has_sig = [
            "x-forgejo-signature",
            "x-gitea-signature",
            "x-hub-signature-256",
        ]
        .iter()
        .any(|h| {
            headers
                .get(*h)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|s| !s.trim().is_empty())
        });
        if !has_sig {
            return Err(DomainError::BadData(
                "Missing webhook signature.".to_string(),
            ));
        }
        if body.is_empty() {
            return Err(DomainError::BadData(
                "Could not verify webhook signature.".to_string(),
            ));
        }
    }

    let payload: Value = serde_json::from_slice(&body).map_err(|_| {
        DomainError::BadData(format!(
            "Invalid {} webhook JSON payload.",
            provider.label()
        ))
    })?;

    let refused = || {
        DomainError::BadData(
            if provider == CodeHostWebhookProvider::GitLab {
                "Invalid webhook token."
            } else {
                "Invalid webhook signature."
            }
            .to_string(),
        )
    };
    let Some(pool) = state.store.pg_pool() else {
        return Err(refused());
    };
    let named = match provider {
        CodeHostWebhookProvider::GitLab => webhooks::gitlab::repository(&payload),
        CodeHostWebhookProvider::Forgejo | CodeHostWebhookProvider::Gitea => {
            webhooks::forgejo::repository(&payload)
        }
    };
    let header = |names: &[&str]| -> Option<&str> {
        names.iter().find_map(|name| {
            headers
                .get(*name)
                .and_then(|value| value.to_str().ok())
                .map(str::trim)
                .filter(|value| !value.is_empty())
        })
    };
    let candidates = candidate_repositories(pool, provider, code_repository_id, named.as_ref())
        .await
        .map_err(|error| DomainError::Internal(error.to_string()))?;
    let matched = candidates
        .into_iter()
        .filter(|candidate| {
            named
                .as_ref()
                .is_none_or(|named| code_repo_matches_payload(provider, candidate, named))
        })
        .find(|candidate| {
            let Some(secret) = decrypt_repo_secret(state, &candidate.secret_token) else {
                return false;
            };
            match provider {
                CodeHostWebhookProvider::GitLab => {
                    let token = headers.get("x-gitlab-token").and_then(|v| v.to_str().ok());
                    verify_gitlab_webhook_token(token, Some(&secret))
                }
                CodeHostWebhookProvider::Forgejo | CodeHostWebhookProvider::Gitea => {
                    verify_forgejo_webhook_signature(headers, &body, Some(&secret))
                }
            }
        })
        .ok_or_else(refused)?;
    let repository_id = matched.id;
    if let Some(named) = named.as_ref() {
        sync_verified_code_host_repository(pool, provider, &matched, named).await;
    }

    let (event, delivery_id) = match provider {
        CodeHostWebhookProvider::GitLab => (
            header(&["x-gitlab-event"])
                .or_else(|| payload.get("object_kind").and_then(Value::as_str))
                .unwrap_or("unknown"),
            header(&["x-gitlab-event-uuid"]),
        ),
        CodeHostWebhookProvider::Forgejo | CodeHostWebhookProvider::Gitea => (
            header(&["x-forgejo-event", "x-gitea-event", "x-github-event"]).unwrap_or("unknown"),
            header(&[
                "x-forgejo-delivery",
                "x-gitea-delivery",
                "x-github-delivery",
            ]),
        ),
    };
    let outcome = handle_verified_code_host_event(
        state,
        VerifiedCodeHostDelivery {
            provider,
            code_repository_id: repository_id,
            event,
            delivery_id,
            payload: &payload,
        },
    )
    .await?;
    Ok(Json(json!({
        "success": true,
        "message": "Webhook received",
        "provider": provider.label(),
        "codeRepositoryId": repository_id.to_string(),
        "handled": outcome.handled,
        "outcome": outcome.outcome,
    })))
}

/// Backfills `codeHostRepositoryId` (Forgejo/Gitea) on the first verified delivery and keeps
/// `organizationName`, `repositoryName`, and `repositoryUrl` synced after a rename or move.
async fn sync_verified_code_host_repository(
    pool: &sqlx::PgPool,
    provider: CodeHostWebhookProvider,
    candidate: &CandidateCodeRepositoryRow,
    named: &WebhookRepository,
) {
    let ext_id = named
        .external_id
        .as_deref()
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let needs_host_id = matches!(
        provider,
        CodeHostWebhookProvider::Forgejo | CodeHostWebhookProvider::Gitea
    ) && ext_id.is_some()
        && candidate.code_host_repository_id.as_deref() != ext_id;
    let renamed = !named.organization_name.trim().is_empty()
        && !named.repository_name.trim().is_empty()
        && (!candidate
            .organization_name
            .eq_ignore_ascii_case(named.organization_name.trim())
            || !candidate
                .repository_name
                .eq_ignore_ascii_case(named.repository_name.trim()));
    if !needs_host_id && !renamed {
        return;
    }
    let next_org = if renamed {
        named.organization_name.trim()
    } else {
        candidate.organization_name.as_str()
    };
    let next_repo = if renamed {
        named.repository_name.trim()
    } else {
        candidate.repository_name.as_str()
    };
    let next_url = if renamed {
        named
            .web_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .or(candidate.repository_url.as_deref())
    } else {
        candidate.repository_url.as_deref()
    };
    let next_host_id = if needs_host_id {
        ext_id
    } else {
        candidate.code_host_repository_id.as_deref()
    };
    match sqlx::query(
        r#"UPDATE "CodeRepository"
           SET "organizationName" = $2,
               "repositoryName" = $3,
               "repositoryUrl" = COALESCE($4, "repositoryUrl"),
               "codeHostRepositoryId" = COALESCE($5, "codeHostRepositoryId"),
               "updatedAt" = now(),
               "version" = "version" + 1
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(candidate.id)
    .bind(next_org)
    .bind(next_repo)
    .bind(next_url)
    .bind(next_host_id)
    .execute(pool)
    .await
    {
        Ok(res) if res.rows_affected() > 0 && renamed => {
            ou_db_pg::announce_update(
                "CodeRepository",
                &[candidate.id],
                &["organizationName", "repositoryName", "repositoryUrl"],
            )
            .await;
        }
        Ok(_) => {}
        Err(error) => {
            tracing::warn!(
                code_repository_id = %candidate.id,
                %error,
                "Could not sync renamed code-host repository metadata"
            );
        }
    }
}

/// What a verified delivery comes to, read once (`CodeHostWebhookHandler.handleEvent`): a
/// redelivery is not read again, but for one that failed, which is an error for the host to show.
async fn handle_verified_code_host_event(
    state: &CoreDomainState,
    delivery: VerifiedCodeHostDelivery<'_>,
) -> Result<GitHubWebhookHandlingResult, DomainError> {
    let event = delivery.delivery_id.map(|id| {
        format!(
            "{}:{}:{id}",
            delivery.provider.slug(),
            delivery.code_repository_id
        )
    });
    let handled = once(
        state,
        CODE_HOST_DELIVERY_DEDUPE_PREFIX,
        event.as_deref(),
        async {
            let _ = state
                .store
                .record_github_webhook(
                    &format!("{}:{}", delivery.provider.slug(), delivery.event),
                    delivery.payload.clone(),
                )
                .await;
            match state.code_webhooks.as_ref() {
                Some(code) => code.handle_code_host_event(delivery).await,
                None => Ok(GitHubWebhookHandlingResult::not_handled("code-not-served")),
            }
        },
    );
    match handled.await {
        Ok(Some(outcome)) => Ok(outcome),
        Ok(None) => Ok(GitHubWebhookHandlingResult::not_handled(
            "duplicate-delivery",
        )),
        Err(error) => {
            tracing::error!(
                code_repository_id = %delivery.code_repository_id,
                "Failed to handle {} webhook ({}): {error}",
                delivery.provider.label(),
                delivery.delivery_id.unwrap_or("no-delivery-id")
            );
            Err(failed_just_now())
        }
    }
}

// ============================================================================
// LiveGitHubClient (backed by ou-code-host::github::oauth::GitHubOAuthClient)
// ============================================================================
