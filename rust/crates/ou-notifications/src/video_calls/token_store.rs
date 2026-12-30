//! Unified PostgreSQL + distributed-Valkey-locked token store for `VideoCallConnection`
//! (`#16127`, Node's `VideoCallOAuthTokenStore.ts`).
//!
//! Used across meeting creation (`ou-notifications`), OAuth sign-in / keep-alive / transcript
//! APIs (`ou-domain-platform`), and incident call transcript fetching (`ou-domain-incidents`):
//! - Acquires a per-sign-in distributed Valkey [`Semaphore`] lock (`mutex:video-call-oauth-sign-in-<key>`)
//!   with a lock in PostgreSQL ([`SharedLock`]) when no Valkey semaphore is wired (never an
//!   unbounded in-process `HashMap` lock map).
//! - Re-reads the newest `"secrets"` across all active OAuth connections sharing the same
//!   `(provider, connectedAccountId)` **inside** the lock before refreshing (Zoom refresh tokens
//!   are single-use and shared across every connection of the account).
//! - Persists rotated tokens to every active OAuth connection sharing the sign-in with 3-attempt
//!   retry backoff (`250ms * attempt`) and never swallows persistence failures.
//! - Supports `authMethod = 'AppCredentials'` for Zoom Server-to-Server OAuth, Google Meet
//!   Service Account RS256 JWT (or legacy refresh/access token), and Microsoft Teams Entra
//!   `client_credentials`.

use std::collections::HashSet;
use std::fmt;
use std::net::IpAddr;
use std::time::Duration;

use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::redis_semaphore::{HeldLock, LockRequest, Semaphore, SemaphoreError};
use ou_http_kit::proxy::{routes_domain_through_outbound_proxy, through_the_outbound_proxy};
use ou_http_kit::ssrf::{pinned_client, SsrfPolicy};
use ou_jobs::lock::SharedLock;
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use url::Url;
use uuid::Uuid;

use super::{
    encode_uri_component, format_last_error, google_delegation_hint, google_token_error,
    http_client, non_empty_str, parse_google_service_account_json, parse_json_obj, provider_title,
    raw_non_empty_str, redact_video_call_error, send_provider_request,
    sign_google_service_account_jwt, summarize_error_body, teams_token_error, zoom_api_base_url,
    zoom_token_error, ProviderHttpResponse, VideoCallProviderEndpoints, BASE64_STANDARD,
    DEFAULT_GOOGLE_TOKEN_URL, VIDEO_CALL_HTTP_TIMEOUT,
};
use base64::Engine as _;

/// Valkey lock namespace matching Node `VideoCallOAuthTokenStore.LOCK_NAMESPACE`.
pub const VIDEO_CALL_OAUTH_LOCK_NAMESPACE: &str = "video-call-oauth-sign-in";

/// Remaining lifetime required to reuse a cached OAuth access token without refreshing (2 minutes).
pub const VIDEO_CALL_ACCESS_TOKEN_REFRESH_MARGIN_SECS: i64 = 120;

/// Number of persistence attempts after an OAuth token refresh (Node `writeSignIn`).
pub const VIDEO_CALL_TOKEN_WRITE_ATTEMPTS: usize = 3;

/// Default base retry delay between failed DB persistence attempts (`250ms * attempt`).
pub const DEFAULT_VIDEO_CALL_WRITE_RETRY_BASE_DELAY: Duration = Duration::from_millis(250);

/// Default Valkey lock TTL (`LOCK_TIMEOUT_IN_MS`: 45 seconds).
const DEFAULT_VIDEO_CALL_LOCK_TIMEOUT: Duration = Duration::from_secs(45);

/// Default lock acquisition timeout (`LOCK_ACQUIRE_TIMEOUT_IN_MS`: 40 seconds).
const DEFAULT_VIDEO_CALL_LOCK_ACQUIRE_TIMEOUT: Duration = Duration::from_secs(40);

/// Canonical sign-in lock key matching Node `VideoCallOAuthTokenStore.getSignInKey`:
/// `"{provider}-{accountId}"` when `connected_account_id` is set, else `"connection-{connection_id}"`.
pub fn video_call_sign_in_key(
    provider: &str,
    connected_account_id: Option<&str>,
    connection_id: Uuid,
) -> String {
    match connected_account_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(acct) => format!("{provider}-{acct}"),
        None => format!("connection-{connection_id}"),
    }
}

/// Whether `secrets` holds an `accessToken` with more than `margin_secs` remaining before expiry.
pub fn has_fresh_access_token(secrets: &Value, now: DateTime<Utc>, margin_secs: i64) -> bool {
    let has_token = secrets
        .get("accessToken")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    if !has_token {
        return false;
    }
    let Some(exp_str) = secrets.get("accessTokenExpiresAt").and_then(Value::as_str) else {
        return false;
    };
    let Ok(exp) = DateTime::parse_from_rfc3339(exp_str) else {
        return false;
    };
    exp.with_timezone(&Utc) > now + ChronoDuration::seconds(margin_secs)
}

/// Whether an OAuth sign-in has gone at least `idle_days` without a token refresh
/// (`VideoCallOAuthTokenStore.isDueForKeepAlive`).
pub fn is_due_for_keep_alive(secrets: &Value, now: DateTime<Utc>, idle_days: i64) -> bool {
    let cutoff = now - ChronoDuration::days(idle_days.max(1));
    let refreshed_at = secrets
        .get("tokensRefreshedAt")
        .or_else(|| secrets.get("signedInAt"))
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.with_timezone(&Utc));
    refreshed_at.is_none_or(|dt| dt <= cutoff)
}

/// Structured error returned by [`UnifiedVideoCallTokenStore`].
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VideoCallTokenError {
    /// Connection row does not exist (or does not belong to the expected project).
    #[error("{0}")]
    NotFound(String),
    /// Provider OAuth app is not configured on this server (or cloud env is invalid).
    #[error("{0}")]
    NotConfigured(String),
    /// Connection is missing required OAuth refresh token or AppCredentials fields.
    #[error("{0}")]
    MissingCredential(String),
    /// Provider token endpoint responded with a non-2xx HTTP status.
    #[error("{detail}")]
    ProviderHttp {
        /// Canonical provider name (`Zoom`, `GoogleMeet`, `MicrosoftTeams`).
        provider: String,
        /// HTTP status code returned by the provider.
        status: u16,
        /// Concise redacted summary of the error body.
        summary: String,
        /// User-facing diagnostic message.
        detail: String,
    },
    /// Provider HTTP request timed out.
    #[error("{0}")]
    Timeout(String),
    /// Provider HTTP request failed at transport or SSRF validation level.
    #[error("{0}")]
    Network(String),
    /// Provider responded with invalid or incomplete JSON.
    #[error("{0}")]
    InvalidResponse(String),
    /// PostgreSQL query or persistence retry failed.
    #[error("{0}")]
    Database(String),
    /// Could not acquire the distributed sign-in lock in time.
    #[error("{0}")]
    Lock(String),
}

impl VideoCallTokenError {
    /// Formats the error for `ou-domain-platform` / `ou-app::call_transcripts` callers whose
    /// classifier matches `returned HTTP 400|401|403` and `" has no "` / `" is missing "` /
    /// `" is not set up"` / `" is not configured"`.
    pub fn to_platform_string(&self) -> String {
        match self {
            Self::ProviderHttp { status, .. } => format!("OAuth provider returned HTTP {status}"),
            other => other.to_string(),
        }
    }

    /// Formats the error for meeting creation and `VideoCallConnection.lastError`.
    pub fn to_meeting_string(&self) -> String {
        self.to_string()
    }
}

/// Ready-to-use access token and connection metadata resolved by [`UnifiedVideoCallTokenStore`].
#[derive(Clone)]
pub struct UnifiedVideoCallToken {
    /// Bearer access token.
    pub access_token: String,
    /// Optional Zoom regional API base URL (`https://api.zoom.us/v2`).
    pub api_base_url: Option<String>,
    /// Canonical provider (`Zoom`, `GoogleMeet`, `MicrosoftTeams`).
    pub provider: String,
    /// Connection `authMethod` (`OAuth` or `AppCredentials`).
    pub auth_method: String,
    /// External OAuth account identifier (for sign-in sharing & transcript revocation).
    pub connected_account_id: Option<String>,
    /// External OAuth account label (email/UPN).
    pub connected_account: Option<String>,
    /// Granted OAuth scope string, when known.
    pub granted_scope: Option<String>,
    /// Google Domain-Wide Delegation hint for Service Account error messages.
    pub google_delegation_hint: Option<String>,
    /// Microsoft Teams organizer user object ID (`config.organizerUserId`) for AppCredentials.
    pub organizer_user_id: Option<String>,
}

impl fmt::Debug for UnifiedVideoCallToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnifiedVideoCallToken")
            .field("access_token", &"[REDACTED]")
            .field("api_base_url", &self.api_base_url)
            .field("provider", &self.provider)
            .field("auth_method", &self.auth_method)
            .field("connected_account_id", &self.connected_account_id)
            .field("connected_account", &self.connected_account)
            .field("granted_scope", &self.granted_scope)
            .field("google_delegation_hint", &self.google_delegation_hint)
            .field("organizer_user_id", &self.organizer_user_id)
            .finish()
    }
}

/// Single shared token store backing meeting creation, transcript fetching, OAuth token refresh,
/// and idle sign-in keep-alive across all crates.
#[derive(Clone)]
pub struct UnifiedVideoCallTokenStore {
    endpoints: VideoCallProviderEndpoints,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    locks: Option<Semaphore>,
    ssrf_policy: Option<SsrfPolicy>,
    write_retry_base_delay: Duration,
    lock_timeout: Duration,
    lock_acquire_timeout: Duration,
}

impl fmt::Debug for UnifiedVideoCallTokenStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UnifiedVideoCallTokenStore")
            .field("endpoints", &self.endpoints)
            .field("encryption_secret", &"[REDACTED]")
            .field(
                "previous_encryption_secret",
                &self
                    .previous_encryption_secret
                    .as_ref()
                    .map(|_| "[REDACTED]"),
            )
            .field("has_locks", &self.locks.is_some())
            .field("ssrf_policy", &self.ssrf_policy)
            .field("write_retry_base_delay", &self.write_retry_base_delay)
            .field("lock_timeout", &self.lock_timeout)
            .field("lock_acquire_timeout", &self.lock_acquire_timeout)
            .finish()
    }
}

impl UnifiedVideoCallTokenStore {
    /// Creates a new unified token store backed by `endpoints` and the server's encryption secret(s).
    pub fn new(
        endpoints: VideoCallProviderEndpoints,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        Self {
            endpoints,
            encryption_secret: encryption_secret.into(),
            previous_encryption_secret: previous_encryption_secret.filter(|s| !s.is_empty()),
            locks: None,
            ssrf_policy: None,
            write_retry_base_delay: DEFAULT_VIDEO_CALL_WRITE_RETRY_BASE_DELAY,
            lock_timeout: DEFAULT_VIDEO_CALL_LOCK_TIMEOUT,
            lock_acquire_timeout: DEFAULT_VIDEO_CALL_LOCK_ACQUIRE_TIMEOUT,
        }
    }

    /// Configures a distributed Valkey [`Semaphore`] used to serialize per-account token refreshes.
    pub fn with_locks(mut self, locks: Semaphore) -> Self {
        self.locks = Some(locks);
        self
    }

    /// Configures an optional [`SsrfPolicy`] enforced with pinned DNS on outbound token requests.
    pub fn with_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.ssrf_policy = Some(policy);
        self
    }

    /// Propagates a `MICROSOFT_TEAMS_CLOUD` configuration error so Teams refreshes fail cleanly.
    pub fn with_microsoft_cloud_error(mut self, err: Option<String>) -> Self {
        self.endpoints.microsoft_cloud_error = err;
        self
    }

    /// Overrides the base retry delay between failed DB persistence attempts (for fast tests).
    pub fn with_write_retry_base_delay(mut self, delay: Duration) -> Self {
        self.write_retry_base_delay = delay;
        self
    }

    /// Overrides distributed lock TTL and acquire timeout (for tests).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_lock_timeouts(
        mut self,
        lock_timeout: Duration,
        lock_acquire_timeout: Duration,
    ) -> Self {
        self.lock_timeout = lock_timeout;
        self.lock_acquire_timeout = lock_acquire_timeout;
        self
    }

    /// Decrypts `"VideoCallConnection"."secrets"` with key-rotation support into a JSON object map.
    pub fn decrypt_secrets_json(&self, raw: Option<&str>) -> Map<String, Value> {
        let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Map::new();
        };
        let Some(plain) = ou_crypto::read_stored_value(
            raw,
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        ) else {
            return Map::new();
        };
        serde_json::from_str::<Value>(&plain)
            .ok()
            .and_then(|v| v.as_object().cloned())
            .unwrap_or_default()
    }

    /// Resolves a ready-to-use access token for `connection_id`:
    /// - For `OAuth` connections: returns the cached access token when `> 2 min` remain, otherwise
    ///   acquires the distributed sign-in lock, re-reads the newest secrets across all connections
    ///   sharing `(provider, connectedAccountId)`, refreshes once, and persists the rotated tokens
    ///   with 3-attempt retry (never swallowing DB failures).
    /// - For `AppCredentials` connections: acquires an app token for Zoom S2S OAuth, Google Meet
    ///   Service Account JWT (or legacy refresh/access token), or Microsoft Teams Entra
    ///   `client_credentials`.
    pub async fn get_access_token(
        &self,
        pool: &PgPool,
        connection_id: Uuid,
        project_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<UnifiedVideoCallToken, VideoCallTokenError> {
        let conn = self
            .load_connection_row(pool, connection_id, project_id)
            .await?;
        // Also a token that is still good is sent to no cloud that nobody named.
        if conn.provider == "MicrosoftTeams" {
            self.check_microsoft_cloud()?;
        }
        let organizer_user_id = non_empty_str(&conn.config, "organizerUserId").map(str::to_owned);

        if !conn.auth_method.eq_ignore_ascii_case("OAuth") {
            let (access_token, api_base_url, google_delegation_hint) = self
                .fetch_app_credentials_token(&conn.provider, &conn.config, &conn.secrets, now)
                .await?;
            return Ok(UnifiedVideoCallToken {
                access_token,
                api_base_url,
                provider: conn.provider,
                auth_method: conn.auth_method,
                connected_account_id: conn.connected_account_id,
                connected_account: conn.connected_account,
                granted_scope: read_granted_scope(&conn.secrets),
                google_delegation_hint,
                organizer_user_id,
            });
        }

        if let Some(tok) = fresh_token_from_map(&conn.secrets, now) {
            return Ok(UnifiedVideoCallToken {
                access_token: tok,
                api_base_url: non_empty_str(&conn.secrets, "apiBaseUrl").map(str::to_owned),
                provider: conn.provider,
                auth_method: conn.auth_method,
                connected_account_id: conn.connected_account_id,
                connected_account: conn.connected_account,
                granted_scope: read_granted_scope(&conn.secrets),
                google_delegation_hint: None,
                organizer_user_id,
            });
        }

        let sign_in_key = video_call_sign_in_key(
            &conn.provider,
            conn.connected_account_id.as_deref(),
            connection_id,
        );
        let lock = self.acquire_lock(pool, &sign_in_key).await?;
        let result = self
            .refresh_oauth_under_lock(pool, connection_id, &conn, organizer_user_id, now)
            .await;
        lock.release().await;
        result
    }

    /// Refuses while `MICROSOFT_TEAMS_CLOUD` names no cloud.
    fn check_microsoft_cloud(&self) -> Result<(), VideoCallTokenError> {
        match &self.endpoints.microsoft_cloud_error {
            Some(why) => Err(VideoCallTokenError::NotConfigured(why.clone())),
            None => Ok(()),
        }
    }

    /// Acquires an `AppCredentials` access token directly from unsaved or overlaid `config` and
    /// `secrets` maps without reading or mutating any database row (`VideoCallConnectionAPI /test`).
    pub async fn get_app_credentials_access_token(
        &self,
        provider: &str,
        config: &Map<String, Value>,
        secrets: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<UnifiedVideoCallToken, VideoCallTokenError> {
        let organizer_user_id = non_empty_str(config, "organizerUserId").map(str::to_owned);
        let (access_token, api_base_url, google_delegation_hint) = self
            .fetch_app_credentials_token(provider, config, secrets, now)
            .await?;
        Ok(UnifiedVideoCallToken {
            access_token,
            api_base_url,
            provider: provider.to_owned(),
            auth_method: "AppCredentials".to_owned(),
            connected_account_id: None,
            connected_account: None,
            granted_scope: read_granted_scope(secrets),
            google_delegation_hint,
            organizer_user_id,
        })
    }

    /// Refreshes every idle OAuth `VideoCallConnection` whose tokens have not been refreshed in
    /// `idle_days` (Node `VideoCallOAuthTokenStore.keepAllAlive`).
    ///
    /// Acquires the distributed per-account lock, **re-reads `"secrets"` inside the lock** before
    /// deciding whether a refresh is still due, persists rotated tokens with 3-attempt retry, and
    /// only counts sign-ins whose refreshed secrets were actually persisted.
    pub async fn keep_sign_ins_alive(
        &self,
        pool: &PgPool,
        idle_days: i64,
        now: DateTime<Utc>,
    ) -> Result<u64, VideoCallTokenError> {
        let rows = sqlx::query(
            r#"SELECT "_id", "provider", "connectedAccountId", "secrets"
               FROM "VideoCallConnection"
               WHERE "authMethod" = 'OAuth'
                 AND "deletedAt" IS NULL
               ORDER BY "updatedAt" ASC"#,
        )
        .fetch_all(pool)
        .await
        .map_err(|e| VideoCallTokenError::Database(e.to_string()))?;

        let mut seen_keys = HashSet::new();
        let mut refreshed_count = 0u64;

        for row in rows {
            let Ok(conn_id) = row.try_get::<Uuid, _>("_id") else {
                continue;
            };
            let provider = row
                .try_get::<String, _>("provider")
                .unwrap_or_default()
                .trim()
                .to_owned();
            if !matches!(provider.as_str(), "Zoom" | "GoogleMeet" | "MicrosoftTeams") {
                continue;
            }
            let connected_account_id = row
                .try_get::<Option<String>, _>("connectedAccountId")
                .ok()
                .flatten()
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty());
            let sign_in_key =
                video_call_sign_in_key(&provider, connected_account_id.as_deref(), conn_id);
            if !seen_keys.insert(sign_in_key.clone()) {
                continue;
            }

            let secrets_raw: Option<String> = row.try_get("secrets").ok().flatten();
            let secrets_map = self.decrypt_secrets_json(secrets_raw.as_deref());
            if non_empty_str(&secrets_map, "refreshToken").is_none() {
                continue;
            }
            if !is_due_for_keep_alive(&Value::Object(secrets_map), now, idle_days) {
                continue;
            }

            let lock = match self.acquire_lock(pool, &sign_in_key).await {
                Ok(guard) => guard,
                Err(err) => {
                    tracing::warn!(
                        connection_id = %conn_id,
                        provider = %provider,
                        error = %err,
                        "Could not acquire lock to keep video call sign-in alive"
                    );
                    continue;
                }
            };

            let outcome = self
                .keep_single_sign_in_alive_under_lock(
                    pool,
                    conn_id,
                    &provider,
                    connected_account_id.as_deref(),
                    idle_days,
                    now,
                )
                .await;
            lock.release().await;

            match outcome {
                Ok(true) => refreshed_count += 1,
                Ok(false) => {}
                Err(err) => {
                    tracing::warn!(
                        connection_id = %conn_id,
                        provider = %provider,
                        error = %err,
                        "Failed keeping idle video call sign-in alive"
                    );
                    self.record_sign_in_error(
                        pool,
                        &provider,
                        connected_account_id.as_deref(),
                        conn_id,
                        &err.to_meeting_string(),
                    )
                    .await;
                }
            }
        }

        Ok(refreshed_count)
    }

    async fn load_connection_row(
        &self,
        pool: &PgPool,
        connection_id: Uuid,
        project_id: Option<Uuid>,
    ) -> Result<StoredConnectionRow, VideoCallTokenError> {
        let not_found = || {
            VideoCallTokenError::NotFound(
                "The video call connection no longer exists. Pick another one, or connect a provider again in Project Settings > Workspace > Video Calls.".to_owned(),
            )
        };
        let row = sqlx::query(
            r#"SELECT "projectId", "provider", "authMethod", "config", "secrets",
                      "connectedAccount", "connectedAccountId"
               FROM "VideoCallConnection"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(connection_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| VideoCallTokenError::Database(e.to_string()))?
        .ok_or_else(not_found)?;

        if let Some(expected_project) = project_id {
            let row_project: Option<Uuid> = row.try_get("projectId").ok();
            if row_project != Some(expected_project) {
                return Err(not_found());
            }
        }

        let provider = row
            .try_get::<Option<String>, _>("provider")
            .ok()
            .flatten()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                VideoCallTokenError::MissingCredential(
                    "Video call connection has no provider.".to_owned(),
                )
            })?;
        let auth_method = row
            .try_get::<Option<String>, _>("authMethod")
            .ok()
            .flatten()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "AppCredentials".to_owned());
        let config_val: Option<Value> = row.try_get("config").ok().flatten();
        let secrets_raw: Option<String> = row.try_get("secrets").ok().flatten();
        let connected_account = row
            .try_get::<Option<String>, _>("connectedAccount")
            .ok()
            .flatten()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());
        let connected_account_id = row
            .try_get::<Option<String>, _>("connectedAccountId")
            .ok()
            .flatten()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty());

        Ok(StoredConnectionRow {
            provider,
            auth_method,
            config: parse_json_obj(config_val.as_ref()),
            secrets: self.decrypt_secrets_json(secrets_raw.as_deref()),
            connected_account,
            connected_account_id,
        })
    }

    async fn read_newest_oauth_secrets(
        &self,
        pool: &PgPool,
        provider: &str,
        connected_account_id: Option<&str>,
        connection_id: Uuid,
    ) -> Result<Map<String, Value>, VideoCallTokenError> {
        let rows: Vec<Option<String>> = if let Some(acct_id) = connected_account_id {
            sqlx::query_scalar(
                r#"SELECT "secrets"
                   FROM "VideoCallConnection"
                   WHERE "provider" = $1
                     AND "authMethod" = 'OAuth'
                     AND "connectedAccountId" = $2
                     AND "deletedAt" IS NULL"#,
            )
            .bind(provider)
            .bind(acct_id)
            .fetch_all(pool)
            .await
            .map_err(|e| VideoCallTokenError::Database(e.to_string()))?
        } else {
            let one: Option<Option<String>> = sqlx::query_scalar(
                r#"SELECT "secrets"
                   FROM "VideoCallConnection"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(connection_id)
            .fetch_optional(pool)
            .await
            .map_err(|e| VideoCallTokenError::Database(e.to_string()))?;
            match one {
                Some(raw) => vec![raw],
                None => Vec::new(),
            }
        };

        if rows.is_empty() {
            return Err(VideoCallTokenError::NotFound(
                "Video call connection not found.".to_owned(),
            ));
        }

        let mut newest: Option<(i64, Map<String, Value>)> = None;
        for raw in rows {
            let map = self.decrypt_secrets_json(raw.as_deref());
            let stamp = secrets_refreshed_at_millis(&map);
            let replace = match &newest {
                None => true,
                Some((best_stamp, best_map)) => {
                    stamp > *best_stamp
                        || (stamp == *best_stamp
                            && non_empty_str(&map, "refreshToken").is_some()
                            && non_empty_str(best_map, "refreshToken").is_none())
                }
            };
            if replace {
                newest = Some((stamp, map));
            }
        }
        Ok(newest.map(|(_, m)| m).unwrap_or_default())
    }

    async fn refresh_oauth_under_lock(
        &self,
        pool: &PgPool,
        connection_id: Uuid,
        conn: &StoredConnectionRow,
        organizer_user_id: Option<String>,
        now: DateTime<Utc>,
    ) -> Result<UnifiedVideoCallToken, VideoCallTokenError> {
        let mut latest_secrets = self
            .read_newest_oauth_secrets(
                pool,
                &conn.provider,
                conn.connected_account_id.as_deref(),
                connection_id,
            )
            .await?;

        if let Some(fresh) = fresh_token_from_map(&latest_secrets, now) {
            return Ok(UnifiedVideoCallToken {
                access_token: fresh,
                api_base_url: non_empty_str(&latest_secrets, "apiBaseUrl").map(str::to_owned),
                provider: conn.provider.clone(),
                auth_method: conn.auth_method.clone(),
                connected_account_id: conn.connected_account_id.clone(),
                connected_account: conn.connected_account.clone(),
                granted_scope: read_granted_scope(&latest_secrets),
                google_delegation_hint: None,
                organizer_user_id,
            });
        }

        let refresh_token = non_empty_str(&latest_secrets, "refreshToken")
            .ok_or_else(|| {
                let title = provider_title(&conn.provider);
                VideoCallTokenError::MissingCredential(format!(
                    "{title} connection has no refresh token. Reconnect {title} in Project Settings > Workspace > Video Calls."
                ))
            })?
            .to_owned();
        let scope = read_granted_scope(&latest_secrets);

        let refreshed = self
            .refresh_oauth_token(&conn.provider, &refresh_token, scope.as_deref(), now)
            .await?;

        apply_refreshed_tokens(&mut latest_secrets, &refreshed, now);
        self.persist_refreshed_secrets(
            pool,
            &conn.provider,
            conn.connected_account_id.as_deref(),
            connection_id,
            &latest_secrets,
        )
        .await?;

        Ok(UnifiedVideoCallToken {
            access_token: refreshed.access_token,
            api_base_url: refreshed.api_base_url,
            provider: conn.provider.clone(),
            auth_method: conn.auth_method.clone(),
            connected_account_id: conn.connected_account_id.clone(),
            connected_account: conn.connected_account.clone(),
            granted_scope: read_granted_scope(&latest_secrets),
            google_delegation_hint: None,
            organizer_user_id,
        })
    }

    async fn keep_single_sign_in_alive_under_lock(
        &self,
        pool: &PgPool,
        connection_id: Uuid,
        provider: &str,
        connected_account_id: Option<&str>,
        idle_days: i64,
        now: DateTime<Utc>,
    ) -> Result<bool, VideoCallTokenError> {
        let mut latest_secrets = self
            .read_newest_oauth_secrets(pool, provider, connected_account_id, connection_id)
            .await?;
        let latest_val = Value::Object(latest_secrets.clone());
        if !is_due_for_keep_alive(&latest_val, now, idle_days) {
            return Ok(false);
        }
        let Some(refresh_token) = non_empty_str(&latest_secrets, "refreshToken").map(str::to_owned)
        else {
            return Ok(false);
        };
        let scope = read_granted_scope(&latest_secrets);
        let refreshed = self
            .refresh_oauth_token(provider, &refresh_token, scope.as_deref(), now)
            .await?;
        apply_refreshed_tokens(&mut latest_secrets, &refreshed, now);
        self.persist_refreshed_secrets(
            pool,
            provider,
            connected_account_id,
            connection_id,
            &latest_secrets,
        )
        .await?;
        Ok(true)
    }

    async fn persist_refreshed_secrets(
        &self,
        pool: &PgPool,
        provider: &str,
        connected_account_id: Option<&str>,
        connection_id: Uuid,
        updated_secrets: &Map<String, Value>,
    ) -> Result<(), VideoCallTokenError> {
        let serialized =
            serde_json::to_string(&Value::Object(updated_secrets.clone())).map_err(|e| {
                VideoCallTokenError::Database(format!(
                    "Failed serializing rotated video call tokens: {e}"
                ))
            })?;
        let encrypted = ou_crypto::encrypt(&serialized, &self.encryption_secret);

        let mut attempt = 1usize;
        loop {
            let res = if let Some(acct_id) = connected_account_id {
                sqlx::query(
                    r#"UPDATE "VideoCallConnection"
                       SET "secrets" = $1,
                           "lastError" = NULL,
                           "lastErrorAt" = NULL,
                           "updatedAt" = NOW(),
                           "version" = "version" + 1
                       WHERE "provider" = $2
                         AND "authMethod" = 'OAuth'
                         AND "connectedAccountId" = $3
                         AND "deletedAt" IS NULL"#,
                )
                .bind(&encrypted)
                .bind(provider)
                .bind(acct_id)
                .execute(pool)
                .await
            } else {
                sqlx::query(
                    r#"UPDATE "VideoCallConnection"
                       SET "secrets" = $1,
                           "lastError" = NULL,
                           "lastErrorAt" = NULL,
                           "updatedAt" = NOW(),
                           "version" = "version" + 1
                       WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(&encrypted)
                .bind(connection_id)
                .execute(pool)
                .await
            };

            match res {
                Ok(_) => return Ok(()),
                Err(err) => {
                    if attempt >= VIDEO_CALL_TOKEN_WRITE_ATTEMPTS {
                        return Err(VideoCallTokenError::Database(format!(
                            "Could not store refreshed {provider} sign-in after {VIDEO_CALL_TOKEN_WRITE_ATTEMPTS} attempts: {err}"
                        )));
                    }
                    tracing::warn!(
                        connection_id = %connection_id,
                        provider = %provider,
                        attempt,
                        max_attempts = VIDEO_CALL_TOKEN_WRITE_ATTEMPTS,
                        error = %err,
                        "Could not store a video call connection's sign-in; trying again."
                    );
                    let delay = self
                        .write_retry_base_delay
                        .saturating_mul(u32::try_from(attempt).unwrap_or(1));
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    attempt += 1;
                }
            }
        }
    }

    async fn record_sign_in_error(
        &self,
        pool: &PgPool,
        provider: &str,
        connected_account_id: Option<&str>,
        connection_id: Uuid,
        error: &str,
    ) {
        let formatted = format_last_error(error);
        let res = if let Some(acct_id) = connected_account_id {
            sqlx::query(
                r#"UPDATE "VideoCallConnection"
                   SET "lastError" = $1,
                       "lastErrorAt" = NOW(),
                       "updatedAt" = NOW()
                   WHERE "provider" = $2
                     AND "authMethod" = 'OAuth'
                     AND "connectedAccountId" = $3
                     AND "deletedAt" IS NULL"#,
            )
            .bind(&formatted)
            .bind(provider)
            .bind(acct_id)
            .execute(pool)
            .await
        } else {
            sqlx::query(
                r#"UPDATE "VideoCallConnection"
                   SET "lastError" = $1,
                       "lastErrorAt" = NOW(),
                       "updatedAt" = NOW()
                   WHERE "_id" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(&formatted)
            .bind(connection_id)
            .execute(pool)
            .await
        };
        if let Err(err) = res {
            tracing::error!(
                connection_id = %connection_id,
                provider = %provider,
                error = %err,
                "Could not record sign-in refresh failure on VideoCallConnection"
            );
        }
    }

    async fn acquire_lock(
        &self,
        pool: &PgPool,
        sign_in_key: &str,
    ) -> Result<SignInLockGuard, VideoCallTokenError> {
        if let Some(ref sem) = self.locks {
            let req = LockRequest {
                namespace: VIDEO_CALL_OAUTH_LOCK_NAMESPACE.to_owned(),
                key: sign_in_key.to_owned(),
                lock_timeout: Some(self.lock_timeout),
                acquire_timeout: Some(self.lock_acquire_timeout),
                ..LockRequest::default()
            };
            match sem.lock(req).await {
                Ok(held) => {
                    return Ok(SignInLockGuard::Valkey {
                        semaphore: sem.clone(),
                        held,
                    });
                }
                Err(SemaphoreError::Valkey(err)) => {
                    tracing::warn!(
                        key = %sign_in_key,
                        error = %err,
                        "Valkey unavailable for video call sign-in lock; falling back to a lock in PostgreSQL"
                    );
                }
                Err(err) => {
                    return Err(VideoCallTokenError::Lock(err.to_string()));
                }
            }
        }

        SharedLock::wait_for(
            pool,
            &shared_lock_name(sign_in_key),
            self.lock_acquire_timeout,
        )
        .await
        .map_err(|e| VideoCallTokenError::Database(e.to_string()))?
        .map(SignInLockGuard::Shared)
        .ok_or_else(|| {
            VideoCallTokenError::Lock(format!(
                "Timed out acquiring video call sign-in lock for {sign_in_key}."
            ))
        })
    }

    async fn send_token_post(
        &self,
        url: &str,
        basic_auth: Option<&str>,
        form: &[(&str, &str)],
        step_label: &str,
    ) -> Result<ProviderHttpResponse, VideoCallTokenError> {
        let client = if let Some(ref policy) = self.ssrf_policy {
            let builder = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
                .redirect(reqwest::redirect::Policy::none())
                .timeout(VIDEO_CALL_HTTP_TIMEOUT);
            if routes_domain_through_outbound_proxy(url) {
                policy
                    .validate_url(url)
                    .map_err(|err| VideoCallTokenError::Network(err.to_string()))?;
                through_the_outbound_proxy(builder)
                    .build()
                    .map_err(|e| VideoCallTokenError::Network(e.to_string()))?
            } else {
                let ips = resolve_url_ips(url)
                    .await
                    .map_err(VideoCallTokenError::Network)?;
                let validated = policy
                    .validate_url_and_ips(url, &ips)
                    .map_err(|err| VideoCallTokenError::Network(err.to_string()))?;
                pinned_client(builder, &validated, ips)
                    .build()
                    .map_err(|e| VideoCallTokenError::Network(e.to_string()))?
            }
        } else {
            http_client().map_err(VideoCallTokenError::Network)?
        };

        let mut req = client
            .post(url)
            .header("Accept", "application/json")
            .form(form);
        if let Some(basic) = basic_auth {
            req = req.header("Authorization", format!("Basic {basic}"));
        }
        send_provider_request(req, step_label).await.map_err(|msg| {
            if msg.contains("timed out") {
                VideoCallTokenError::Timeout(msg)
            } else {
                VideoCallTokenError::Network(msg)
            }
        })
    }

    async fn refresh_oauth_token(
        &self,
        provider: &str,
        refresh_token: &str,
        scope: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<RefreshedOAuthBundle, VideoCallTokenError> {
        let step_label = format!("{provider} token refresh");
        let resp = match provider {
            "Zoom" => {
                let (Some(cid), Some(csec)) = (
                    self.endpoints.zoom_client_id.as_deref(),
                    self.endpoints.zoom_client_secret.as_deref(),
                ) else {
                    return Err(VideoCallTokenError::NotConfigured(
                        "Zoom OAuth app credentials are not configured.".to_owned(),
                    ));
                };
                let basic = BASE64_STANDARD.encode(format!("{cid}:{csec}"));
                self.send_token_post(
                    &self.endpoints.zoom_token_url,
                    Some(&basic),
                    &[
                        ("grant_type", "refresh_token"),
                        ("refresh_token", refresh_token),
                    ],
                    &step_label,
                )
                .await?
            }
            "GoogleMeet" => {
                let (Some(cid), Some(csec)) = (
                    self.endpoints.google_client_id.as_deref(),
                    self.endpoints.google_client_secret.as_deref(),
                ) else {
                    return Err(VideoCallTokenError::NotConfigured(
                        "Google Meet OAuth app credentials are not configured.".to_owned(),
                    ));
                };
                self.send_token_post(
                    &self.endpoints.google_token_url,
                    None,
                    &[
                        ("grant_type", "refresh_token"),
                        ("refresh_token", refresh_token),
                        ("client_id", cid),
                        ("client_secret", csec),
                    ],
                    &step_label,
                )
                .await?
            }
            "MicrosoftTeams" => {
                self.check_microsoft_cloud()?;
                let (Some(cid), Some(csec)) = (
                    self.endpoints.microsoft_client_id.as_deref(),
                    self.endpoints.microsoft_client_secret.as_deref(),
                ) else {
                    return Err(VideoCallTokenError::NotConfigured(
                        "Microsoft Teams OAuth app credentials are not configured.".to_owned(),
                    ));
                };
                let tenant = self
                    .endpoints
                    .microsoft_tenant_id
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("organizations");
                let token_url = format!(
                    "{}/{}/oauth2/v2.0/token",
                    self.endpoints
                        .microsoft_sign_in_origin
                        .trim_end_matches('/'),
                    encode_uri_component(tenant)
                );
                let default_scope = format!(
                    "openid profile email offline_access {}/OnlineMeetings.ReadWrite",
                    self.endpoints.microsoft_graph_origin.trim_end_matches('/')
                );
                let sc = scope
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&default_scope);
                self.send_token_post(
                    &token_url,
                    None,
                    &[
                        ("grant_type", "refresh_token"),
                        ("refresh_token", refresh_token),
                        ("client_id", cid),
                        ("client_secret", csec),
                        ("scope", sc),
                    ],
                    &step_label,
                )
                .await?
            }
            other => {
                return Err(VideoCallTokenError::NotConfigured(format!(
                    "Unsupported video call provider: {other}"
                )));
            }
        };

        if !resp.ok {
            let summary = summarize_error_body(&resp);
            return Err(VideoCallTokenError::ProviderHttp {
                provider: provider.to_owned(),
                status: resp.status,
                detail: format!(
                    "{provider} token refresh returned HTTP {}: {summary}",
                    resp.status
                ),
                summary,
            });
        }

        let body = resp.json.ok_or_else(|| {
            VideoCallTokenError::InvalidResponse(format!(
                "{provider} token refresh response missing access_token."
            ))
        })?;
        let access_token = body
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                VideoCallTokenError::InvalidResponse(format!(
                    "{provider} token refresh response missing access_token."
                ))
            })?
            .to_owned();
        let new_refresh = body
            .get("refresh_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(refresh_token)
            .to_owned();
        let expires_in = body
            .get("expires_in")
            .and_then(Value::as_i64)
            .filter(|&n| n > 0)
            .unwrap_or(3600);
        let new_scope = body
            .get("scope")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let api_base_url = if provider == "Zoom" {
            Some(zoom_api_base_url(
                body.get("api_url").and_then(Value::as_str),
                &self.endpoints.zoom_api_base_url,
            ))
        } else {
            None
        };

        Ok(RefreshedOAuthBundle {
            access_token,
            refresh_token: new_refresh,
            access_token_expires_at: now + ChronoDuration::seconds(expires_in),
            scope: new_scope,
            api_base_url,
        })
    }

    async fn fetch_app_credentials_token(
        &self,
        provider: &str,
        config: &Map<String, Value>,
        secrets: &Map<String, Value>,
        now: DateTime<Utc>,
    ) -> Result<(String, Option<String>, Option<String>), VideoCallTokenError> {
        let trimmed_field = |k: &str| {
            non_empty_str(secrets, k)
                .or_else(|| non_empty_str(config, k))
                .map(str::to_owned)
        };
        let secret_field = |k: &str| {
            raw_non_empty_str(secrets, k)
                .or_else(|| raw_non_empty_str(config, k))
                .map(str::to_owned)
        };

        match provider {
            "Zoom" => {
                let account_id = trimmed_field("accountId").ok_or_else(|| {
                    VideoCallTokenError::MissingCredential(
                        "Zoom app is missing accountId.".to_owned(),
                    )
                })?;
                let client_id = trimmed_field("clientId").ok_or_else(|| {
                    VideoCallTokenError::MissingCredential(
                        "Zoom app is missing clientId.".to_owned(),
                    )
                })?;
                let client_secret = secret_field("clientSecret").ok_or_else(|| {
                    VideoCallTokenError::MissingCredential(
                        "Zoom app is missing clientSecret.".to_owned(),
                    )
                })?;
                let basic = BASE64_STANDARD.encode(format!("{client_id}:{client_secret}"));
                let resp = self
                    .send_token_post(
                        &self.endpoints.zoom_token_url,
                        Some(&basic),
                        &[
                            ("grant_type", "account_credentials"),
                            ("account_id", account_id.as_str()),
                        ],
                        "Zoom token request",
                    )
                    .await?;
                if !resp.ok {
                    let summary = summarize_error_body(&resp);
                    return Err(VideoCallTokenError::ProviderHttp {
                        provider: "Zoom".to_owned(),
                        status: resp.status,
                        detail: zoom_token_error(&resp),
                        summary,
                    });
                }
                let body = resp.json.ok_or_else(|| {
                    VideoCallTokenError::InvalidResponse(
                        "Zoom returned no access token.".to_owned(),
                    )
                })?;
                let token = body
                    .get("access_token")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        VideoCallTokenError::InvalidResponse(
                            "Zoom returned no access token.".to_owned(),
                        )
                    })?
                    .to_owned();
                let api_base = zoom_api_base_url(
                    body.get("api_url").and_then(Value::as_str),
                    &self.endpoints.zoom_api_base_url,
                );
                Ok((token, Some(api_base), None))
            }
            "GoogleMeet" => {
                if let Some(service_account_json) = secret_field("serviceAccountJson") {
                    let impersonated_email =
                        trimmed_field("impersonatedUserEmail").ok_or_else(|| {
                            VideoCallTokenError::MissingCredential(
                                "Google Meet connection is missing impersonatedUserEmail."
                                    .to_owned(),
                            )
                        })?;
                    let (key, key_pair) = parse_google_service_account_json(&service_account_json)
                        .map_err(VideoCallTokenError::MissingCredential)?;
                    let delegation_hint = google_delegation_hint(&key.client_id);
                    let assertion = sign_google_service_account_jwt(
                        &key,
                        &key_pair,
                        &impersonated_email,
                        now.timestamp(),
                    )
                    .map_err(VideoCallTokenError::MissingCredential)?;
                    let post_url = if self.endpoints.google_token_url != DEFAULT_GOOGLE_TOKEN_URL {
                        self.endpoints.google_token_url.as_str()
                    } else {
                        key.token_uri.as_str()
                    };
                    let resp = self
                        .send_token_post(
                            post_url,
                            None,
                            &[
                                ("grant_type", "urn:ietf:params:oauth:grant-type:jwt-bearer"),
                                ("assertion", assertion.as_str()),
                            ],
                            "Google token request",
                        )
                        .await?;
                    if !resp.ok {
                        let summary = summarize_error_body(&resp);
                        return Err(VideoCallTokenError::ProviderHttp {
                            provider: "GoogleMeet".to_owned(),
                            status: resp.status,
                            detail: google_token_error(
                                &resp,
                                &impersonated_email,
                                &delegation_hint,
                            ),
                            summary,
                        });
                    }
                    let body = resp.json.ok_or_else(|| {
                        VideoCallTokenError::InvalidResponse(
                            "Google returned no access token.".to_owned(),
                        )
                    })?;
                    let token = body
                        .get("access_token")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            VideoCallTokenError::InvalidResponse(
                                "Google returned no access token.".to_owned(),
                            )
                        })?
                        .to_owned();
                    return Ok((token, None, Some(delegation_hint)));
                }
                if let Some(refresh_token) = trimmed_field("refreshToken") {
                    let client_id = trimmed_field("clientId").ok_or_else(|| {
                        VideoCallTokenError::MissingCredential(
                            "Google Meet app is missing clientId.".to_owned(),
                        )
                    })?;
                    let client_secret = secret_field("clientSecret").ok_or_else(|| {
                        VideoCallTokenError::MissingCredential(
                            "Google Meet app is missing clientSecret.".to_owned(),
                        )
                    })?;
                    let resp = self
                        .send_token_post(
                            &self.endpoints.google_token_url,
                            None,
                            &[
                                ("grant_type", "refresh_token"),
                                ("refresh_token", refresh_token.as_str()),
                                ("client_id", client_id.as_str()),
                                ("client_secret", client_secret.as_str()),
                            ],
                            "Google token request",
                        )
                        .await?;
                    if !resp.ok {
                        let summary = summarize_error_body(&resp);
                        return Err(VideoCallTokenError::ProviderHttp {
                            provider: "GoogleMeet".to_owned(),
                            status: resp.status,
                            detail: format!(
                                "Google token request returned HTTP {}: {summary}",
                                resp.status
                            ),
                            summary,
                        });
                    }
                    let body = resp.json.ok_or_else(|| {
                        VideoCallTokenError::InvalidResponse(
                            "Google returned no access token.".to_owned(),
                        )
                    })?;
                    let token = body
                        .get("access_token")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| {
                            VideoCallTokenError::InvalidResponse(
                                "Google returned no access token.".to_owned(),
                            )
                        })?
                        .to_owned();
                    return Ok((token, None, None));
                }
                if let Some(access_token) = trimmed_field("accessToken") {
                    return Ok((access_token, None, None));
                }
                Err(VideoCallTokenError::MissingCredential(
                    "Service account JSON key is not valid JSON. Paste the whole key file you downloaded from Google Cloud.".to_owned(),
                ))
            }
            "MicrosoftTeams" => {
                self.check_microsoft_cloud()?;
                let tenant_id = trimmed_field("tenantId").ok_or_else(|| {
                    VideoCallTokenError::MissingCredential(
                        "Microsoft Teams app is missing tenantId.".to_owned(),
                    )
                })?;
                let client_id = trimmed_field("clientId").ok_or_else(|| {
                    VideoCallTokenError::MissingCredential(
                        "Microsoft Teams app is missing clientId.".to_owned(),
                    )
                })?;
                let client_secret = secret_field("clientSecret").ok_or_else(|| {
                    VideoCallTokenError::MissingCredential(
                        "Microsoft Teams app is missing clientSecret.".to_owned(),
                    )
                })?;
                let token_url = format!(
                    "{}/{}/oauth2/v2.0/token",
                    self.endpoints
                        .microsoft_sign_in_origin
                        .trim_end_matches('/'),
                    encode_uri_component(&tenant_id)
                );
                let scope = format!(
                    "{}/.default",
                    self.endpoints.microsoft_graph_origin.trim_end_matches('/')
                );
                let resp = self
                    .send_token_post(
                        &token_url,
                        None,
                        &[
                            ("client_id", client_id.as_str()),
                            ("client_secret", client_secret.as_str()),
                            ("scope", scope.as_str()),
                            ("grant_type", "client_credentials"),
                        ],
                        "Microsoft Entra token request",
                    )
                    .await?;
                if !resp.ok {
                    let summary = summarize_error_body(&resp);
                    return Err(VideoCallTokenError::ProviderHttp {
                        provider: "MicrosoftTeams".to_owned(),
                        status: resp.status,
                        detail: teams_token_error(&resp),
                        summary,
                    });
                }
                let body = resp.json.ok_or_else(|| {
                    VideoCallTokenError::InvalidResponse(
                        "Microsoft Entra returned no access token.".to_owned(),
                    )
                })?;
                let token = body
                    .get("access_token")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        VideoCallTokenError::InvalidResponse(
                            "Microsoft Entra returned no access token.".to_owned(),
                        )
                    })?
                    .to_owned();
                Ok((token, None, None))
            }
            other => Err(VideoCallTokenError::NotConfigured(format!(
                "Unsupported video call provider: {other}"
            ))),
        }
    }
}

struct StoredConnectionRow {
    provider: String,
    auth_method: String,
    config: Map<String, Value>,
    secrets: Map<String, Value>,
    connected_account: Option<String>,
    connected_account_id: Option<String>,
}

struct RefreshedOAuthBundle {
    access_token: String,
    refresh_token: String,
    access_token_expires_at: DateTime<Utc>,
    scope: Option<String>,
    api_base_url: Option<String>,
}

enum SignInLockGuard {
    Valkey {
        semaphore: Semaphore,
        held: HeldLock,
    },
    /// Where there is no Valkey, or it does not answer.
    Shared(SharedLock),
}

impl SignInLockGuard {
    async fn release(self) {
        match self {
            Self::Valkey { semaphore, held } => {
                if let Err(err) = semaphore.release(&held).await {
                    tracing::warn!(
                        key = %held.key(),
                        error = %err,
                        "Could not release Valkey video call sign-in lock"
                    );
                }
            }
            Self::Shared(lock) => lock.release().await,
        }
    }
}

fn fresh_token_from_map(secrets: &Map<String, Value>, now: DateTime<Utc>) -> Option<String> {
    let val = Value::Object(secrets.clone());
    if !has_fresh_access_token(&val, now, VIDEO_CALL_ACCESS_TOKEN_REFRESH_MARGIN_SECS) {
        return None;
    }
    non_empty_str(secrets, "accessToken").map(str::to_owned)
}

fn read_granted_scope(secrets: &Map<String, Value>) -> Option<String> {
    non_empty_str(secrets, "grantedScope")
        .or_else(|| non_empty_str(secrets, "scope"))
        .map(str::to_owned)
}

fn secrets_refreshed_at_millis(secrets: &Map<String, Value>) -> i64 {
    secrets
        .get("tokensRefreshedAt")
        .or_else(|| secrets.get("signedInAt"))
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map(|dt| dt.timestamp_millis())
        .unwrap_or(i64::MIN)
}

fn apply_refreshed_tokens(
    secrets: &mut Map<String, Value>,
    refreshed: &RefreshedOAuthBundle,
    now: DateTime<Utc>,
) {
    secrets.insert(
        "accessToken".to_owned(),
        Value::String(refreshed.access_token.clone()),
    );
    secrets.insert(
        "refreshToken".to_owned(),
        Value::String(refreshed.refresh_token.clone()),
    );
    secrets.insert(
        "accessTokenExpiresAt".to_owned(),
        Value::String(refreshed.access_token_expires_at.to_rfc3339()),
    );
    secrets.insert(
        "tokensRefreshedAt".to_owned(),
        Value::String(now.to_rfc3339()),
    );
    if let Some(ref sc) = refreshed.scope {
        secrets.insert("scope".to_owned(), Value::String(sc.clone()));
    }
    if let Some(ref api_base) = refreshed.api_base_url {
        secrets.insert("apiBaseUrl".to_owned(), Value::String(api_base.clone()));
    }
}

/// The name of a sign-in's lock in PostgreSQL, short however long the account's id is: its FNV-1a
/// hash, the same in every process.
fn shared_lock_name(sign_in_key: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for byte in sign_in_key.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("{VIDEO_CALL_OAUTH_LOCK_NAMESPACE}:{hash:016x}")
}

/// Waits for a refresh of the sign-in `sign_in_key` that is under way, and lets no other begin
/// before the lock is released: a new sign-in is saved in between. None when the lock cannot be
/// had, and the new sign-in is saved all the same.
pub async fn hold_video_call_sign_in(pool: &PgPool, sign_in_key: &str) -> Option<SharedLock> {
    let held = SharedLock::wait_for(
        pool,
        &shared_lock_name(sign_in_key),
        DEFAULT_VIDEO_CALL_LOCK_ACQUIRE_TIMEOUT,
    )
    .await;
    let reason = match held {
        Ok(Some(lock)) => return Some(lock),
        Ok(None) => "others held it all the time".to_owned(),
        Err(error) => error.to_string(),
    };
    tracing::warn!("Saving the video call sign-in {sign_in_key} without its lock: {reason}");
    None
}

async fn resolve_url_ips(raw_url: &str) -> Result<Vec<IpAddr>, String> {
    let parsed = Url::parse(raw_url).map_err(|err| format!("Invalid URL: {err}"))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "URL has no host.".to_owned())?;
    let port = parsed
        .port_or_known_default()
        .ok_or_else(|| "URL has no port.".to_owned())?;
    if let Ok(ip) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
        return Ok(vec![ip]);
    }
    let addrs = tokio::net::lookup_host((host, port)).await.map_err(|err| {
        format!(
            "DNS resolution failed for {host}: {}",
            redact_video_call_error(&err.to_string())
        )
    })?;
    let ips: Vec<IpAddr> = addrs.map(|sa| sa.ip()).collect();
    if ips.is_empty() {
        return Err(format!("DNS returned no addresses for {host}."));
    }
    Ok(ips)
}

#[cfg(test)]
mod token_store_unit_tests {
    use super::*;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::Router;
    use ou_http_kit::ssrf::AllowlistEntry;
    use ou_http_kit::testing::{is_behind_a_proxy, run_behind_a_proxy, TestError};
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn a_token_is_renewed_through_a_proxy_named_by_its_host_name() -> Result<(), TestError> {
        if is_behind_a_proxy() {
            let policy = SsrfPolicy {
                allowlist: AllowlistEntry::parse("localhost").into_iter().collect(),
                ..SsrfPolicy::default()
            };
            let endpoints = VideoCallProviderEndpoints::default();
            UnifiedVideoCallTokenStore::new(endpoints, "secret", None)
                .with_ssrf_policy(policy)
                .send_token_post(
                    "http://localhost:8092/token",
                    None,
                    &[("grant_type", "refresh_token")],
                    "Zoom token refresh",
                )
                .await?;
            return Ok(());
        }
        let asked = run_behind_a_proxy(
            "video_calls::token_store::token_store_unit_tests::a_token_is_renewed_through_a_proxy_named_by_its_host_name",
            "",
        )
        .await?;
        assert_eq!(asked, ["POST http://localhost:8092/token"]);
        Ok(())
    }

    #[tokio::test]
    async fn token_store_helpers_missing_tokens_lock_timeout_and_idle_failure(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // provider_title all arms
        assert_eq!(provider_title("Zoom"), "Zoom");
        assert_eq!(provider_title("GoogleMeet"), "Google Meet");
        assert_eq!(provider_title("MicrosoftTeams"), "Microsoft Teams");
        assert_eq!(provider_title("Custom"), "Custom");

        // resolve_url_ips IP literal, localhost DNS, invalid DNS, invalid URL, no host
        assert_eq!(
            resolve_url_ips("http://127.0.0.1:8080/tok").await?,
            vec!["127.0.0.1".parse::<IpAddr>()?]
        );
        assert!(!resolve_url_ips("http://localhost:8080/tok")
            .await?
            .is_empty());
        assert!(
            resolve_url_ips("https://nonexistent.invalid.oneuptime.test/tok")
                .await
                .is_err_and(|e| e.contains("DNS resolution failed"))
        );
        assert!(resolve_url_ips("not a url").await.is_err());
        assert!(resolve_url_ips("mailto:a@b.com").await.is_err());

        // Mock token endpoint that returns HTTP 200 `{}` (missing access_token) or non-JSON text
        let return_non_json = Arc::new(AtomicBool::new(false));
        let app = Router::new().fallback(any({
            let return_non_json = Arc::clone(&return_non_json);
            move || {
                let return_non_json = Arc::clone(&return_non_json);
                async move {
                    if return_non_json.load(Ordering::SeqCst) {
                        (StatusCode::OK, "not-json")
                    } else {
                        (StatusCode::OK, "{}")
                    }
                }
            }
        }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            srv.abort();
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'VC Token Test', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project_id)
        .bind(format!("vc-tok-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        let secret = "0123456789abcdef0123456789abcdef";
        let policy = SsrfPolicy {
            allow_private_networks: true,
            allowlist: AllowlistEntry::parse("127.0.0.1")
                .into_iter()
                .chain(AllowlistEntry::parse("localhost"))
                .collect(),
            ..SsrfPolicy::default()
        };
        let endpoints = VideoCallProviderEndpoints {
            zoom_client_id: Some("z-cid".to_owned()),
            zoom_client_secret: Some("z-csec".to_owned()),
            zoom_token_url: format!("{base}/zoom/token"),
            google_client_id: Some("g-cid".to_owned()),
            google_client_secret: Some("g-csec".to_owned()),
            google_token_url: format!("{base}/google/token"),
            microsoft_client_id: Some("m-cid".to_owned()),
            microsoft_client_secret: Some("m-csec".to_owned()),
            microsoft_sign_in_origin: base.clone(),
            ..VideoCallProviderEndpoints::default()
        };
        let store = UnifiedVideoCallTokenStore::new(endpoints.clone(), secret, None)
            .with_ssrf_policy(policy.clone())
            .with_lock_timeouts(Duration::from_secs(5), Duration::from_millis(120));

        // 1. NotFound on nonexistent connection
        let missing = store
            .get_access_token(&pool, Uuid::new_v4(), Some(project_id), Utc::now())
            .await;
        assert!(matches!(missing, Err(VideoCallTokenError::NotFound(_))));

        let insert_conn = |id: Uuid,
                           provider: &str,
                           auth_method: &str,
                           acct: Option<&str>,
                           secrets_val: Value| {
            let pool = pool.clone();
            let provider = provider.to_owned();
            let auth_method = auth_method.to_owned();
            let acct = acct.map(str::to_owned);
            async move {
                let enc = ou_crypto::encrypt(&secrets_val.to_string(), secret);
                sqlx::query(
                    r#"INSERT INTO "VideoCallConnection"
                       ("_id", "projectId", "name", "provider", "authMethod", "connectedAccountId", "secrets", "createdAt", "updatedAt", "version")
                       VALUES ($1, $2, 'Test', $3, $4, $5, $6, NOW(), NOW(), 1)"#,
                )
                .bind(id)
                .bind(project_id)
                .bind(provider)
                .bind(auth_method)
                .bind(acct)
                .bind(enc)
                .execute(&pool)
                .await?;
                Ok::<_, Box<dyn std::error::Error>>(())
            }
        };

        // 2. Blank provider -> MissingCredential
        let blank_prov_id = Uuid::new_v4();
        insert_conn(blank_prov_id, "   ", "OAuth", None, json!({})).await?;
        assert!(matches!(
            store
                .get_access_token(&pool, blank_prov_id, Some(project_id), Utc::now())
                .await,
            Err(VideoCallTokenError::MissingCredential(_))
        ));

        // 3. OAuth missing refreshToken -> MissingCredential (uses provider_title)
        let no_refresh_id = Uuid::new_v4();
        insert_conn(
            no_refresh_id,
            "GoogleMeet",
            "OAuth",
            Some("g-acct-1"),
            json!({}),
        )
        .await?;
        assert!(matches!(
            store
                .get_access_token(&pool, no_refresh_id, Some(project_id), Utc::now())
                .await,
            Err(VideoCallTokenError::MissingCredential(_))
        ));

        // 4. Zoom / Google / Teams OAuth + AppCredentials token endpoints returning 200 {} -> InvalidResponse + NotFound
        assert!(matches!(
            store
                .get_access_token(&pool, Uuid::new_v4(), Some(project_id), Utc::now())
                .await,
            Err(VideoCallTokenError::NotFound(_))
        ));
        for (prov, auth_method, acct, sec) in [
            (
                "Zoom",
                "OAuth",
                "z-empty",
                json!({ "refreshToken": "rt-1", "accessToken": "old", "accessTokenExpiresAt": "2020-01-01T00:00:00Z" }),
            ),
            (
                "Zoom",
                "AppCredentials",
                "z-app-empty",
                json!({ "accountId": "acct-1", "clientId": "cid-1", "clientSecret": "csec-1" }),
            ),
            (
                "GoogleMeet",
                "OAuth",
                "g-empty",
                json!({ "refreshToken": "rt-1", "accessToken": "old", "accessTokenExpiresAt": "2020-01-01T00:00:00Z" }),
            ),
            (
                "MicrosoftTeams",
                "OAuth",
                "m-empty",
                json!({ "refreshToken": "rt-1", "accessToken": "old", "accessTokenExpiresAt": "2020-01-01T00:00:00Z" }),
            ),
            (
                "MicrosoftTeams",
                "AppCredentials",
                "m-app-empty",
                json!({ "tenantId": "t-1", "clientId": "cid-1", "clientSecret": "csec-1" }),
            ),
        ] {
            let cid = Uuid::new_v4();
            insert_conn(cid, prov, auth_method, Some(acct), sec).await?;
            let err = store
                .get_access_token(&pool, cid, Some(project_id), Utc::now())
                .await;
            assert!(
                matches!(err, Err(VideoCallTokenError::InvalidResponse(_))),
                "expected InvalidResponse for {prov}/{auth_method}, got {err:?}"
            );
        }

        // 5. Google AppCredentials legacy refresh token returning 200 {} -> InvalidResponse,
        //    plus non-JSON 200 responses for Zoom/Google/Teams AppCredentials!
        let g_app_id = Uuid::new_v4();
        insert_conn(
            g_app_id,
            "GoogleMeet",
            "AppCredentials",
            None,
            json!({ "refreshToken": "rt-app", "clientId": "c", "clientSecret": "s" }),
        )
        .await?;
        assert!(matches!(
            store
                .get_access_token(&pool, g_app_id, Some(project_id), Utc::now())
                .await,
            Err(VideoCallTokenError::InvalidResponse(_))
        ));

        return_non_json.store(true, Ordering::SeqCst);
        for (prov, sec) in [
            (
                "Zoom",
                json!({ "accountId": "acct-nj", "clientId": "cid-nj", "clientSecret": "csec-nj" }),
            ),
            (
                "GoogleMeet",
                json!({ "refreshToken": "rt-nj", "clientId": "c-nj", "clientSecret": "s-nj" }),
            ),
            (
                "MicrosoftTeams",
                json!({ "tenantId": "t-nj", "clientId": "cid-nj", "clientSecret": "csec-nj" }),
            ),
        ] {
            let cid = Uuid::new_v4();
            insert_conn(cid, prov, "AppCredentials", None, sec).await?;
            assert!(matches!(
                store
                    .get_access_token(&pool, cid, Some(project_id), Utc::now())
                    .await,
                Err(VideoCallTokenError::InvalidResponse(_))
            ));
        }
        return_non_json.store(false, Ordering::SeqCst);

        // 6. Teams OAuth not configured -> NotConfigured
        let unconf_endpoints = VideoCallProviderEndpoints {
            microsoft_client_id: None,
            microsoft_client_secret: None,
            ..endpoints.clone()
        };
        let unconf_store = UnifiedVideoCallTokenStore::new(unconf_endpoints, secret, None);
        let m_unconf_id = Uuid::new_v4();
        insert_conn(
            m_unconf_id,
            "MicrosoftTeams",
            "OAuth",
            Some("m-unconf"),
            json!({ "refreshToken": "rt-1" }),
        )
        .await?;
        assert!(matches!(
            unconf_store
                .get_access_token(&pool, m_unconf_id, Some(project_id), Utc::now())
                .await,
            Err(VideoCallTokenError::NotConfigured(_))
        ));

        // 7. Lock timeout while another process holds the sign-in
        let locked_id = Uuid::new_v4();
        insert_conn(
            locked_id,
            "Zoom",
            "OAuth",
            Some("z-contended"),
            json!({ "refreshToken": "rt-locked" }),
        )
        .await?;
        let sign_in_key = video_call_sign_in_key("Zoom", Some("z-contended"), locked_id);
        let holder = SharedLock::try_hold(&pool, &shared_lock_name(&sign_in_key))
            .await?
            .ok_or("nobody else holds the sign-in")?;
        let lock_err = store
            .get_access_token(&pool, locked_id, Some(project_id), Utc::now())
            .await;
        assert!(matches!(lock_err, Err(VideoCallTokenError::Lock(_))));

        // 8. keep_idle_sign_ins_alive hits both lock-acquire failure (on z-contended) and refresh failure!
        let stale_at = Utc::now() - ChronoDuration::days(30);
        sqlx::query(r#"UPDATE "VideoCallConnection" SET "updatedAt" = $1 WHERE "projectId" = $2"#)
            .bind(stale_at)
            .bind(project_id)
            .execute(&pool)
            .await?;
        let _summary = store.keep_sign_ins_alive(&pool, 10, Utc::now()).await?;

        holder.release().await;

        // 9. Network failure on closed port (with pinned-DNS SSRF client via localhost)
        let dead_endpoints = VideoCallProviderEndpoints {
            zoom_token_url: "http://localhost:1/zoom/token".to_owned(),
            ..endpoints
        };
        let dead_store =
            UnifiedVideoCallTokenStore::new(dead_endpoints, secret, None).with_ssrf_policy(policy);
        let net_err = dead_store
            .get_access_token(&pool, locked_id, Some(project_id), Utc::now())
            .await;
        assert!(matches!(net_err, Err(VideoCallTokenError::Network(_))));

        // 10. Closed pool returns Database error cleanly
        pool.close().await;
        assert!(matches!(
            dead_store
                .get_access_token(&pool, locked_id, Some(project_id), Utc::now())
                .await,
            Err(VideoCallTokenError::Database(_))
        ));

        srv.abort();
        Ok(())
    }
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::{UnifiedVideoCallToken, UnifiedVideoCallTokenStore};
    use crate::video_calls::VideoCallProviderEndpoints;

    #[test]
    fn video_call_token_and_store_redact_secrets_in_debug() {
        let token = UnifiedVideoCallToken {
            access_token: "video-bearer-secret-21433".to_owned(),
            api_base_url: Some("https://api.zoom.us/v2".to_owned()),
            provider: "Zoom".to_owned(),
            auth_method: "OAuth".to_owned(),
            connected_account_id: None,
            connected_account: None,
            granted_scope: None,
            google_delegation_hint: None,
            organizer_user_id: None,
        };
        let token_dbg = format!("{token:?}");
        assert!(token_dbg.contains("access_token: \"[REDACTED]\""));
        assert!(!token_dbg.contains("video-bearer-secret-21433"));

        let endpoints = VideoCallProviderEndpoints {
            zoom_client_secret: Some("zoom-client-secret-21433".to_owned()),
            google_client_secret: Some("google-client-secret-21433".to_owned()),
            microsoft_client_secret: Some("ms-client-secret-21433".to_owned()),
            ..VideoCallProviderEndpoints::default()
        };
        let store = UnifiedVideoCallTokenStore::new(
            endpoints,
            "enc-secret-current-21433",
            Some("enc-secret-prev-21433".to_owned()),
        );
        let store_dbg = format!("{store:?}");
        assert!(store_dbg.contains("encryption_secret: \"[REDACTED]\""));
        assert!(store_dbg.contains("previous_encryption_secret: Some(\"[REDACTED]\")"));
        assert!(!store_dbg.contains("enc-secret-current-21433"));
        assert!(!store_dbg.contains("enc-secret-prev-21433"));
        assert!(!store_dbg.contains("zoom-client-secret-21433"));
        assert!(!store_dbg.contains("google-client-secret-21433"));
        assert!(!store_dbg.contains("ms-client-secret-21433"));
    }
}
