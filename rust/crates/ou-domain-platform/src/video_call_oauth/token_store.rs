//! PostgreSQL OAuth token persistence, refresh, Zoom webhook verification, and HTTP helpers.

use super::*;
use axum::http::{header, HeaderMap, HeaderValue};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_crypto::timing_safe_equal;
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::Mutex;
use url::Url;
use uuid::Uuid;

/// Process-local lock pool + PostgreSQL token store for `VideoCallConnection` (`#14449` F5),
/// porting Node's `VideoCallOAuthTokenStore.ts`:
/// - Acquires a per-`(provider, connectedAccountId)` lock before refreshing (Zoom refresh tokens
///   are single-use and shared across every connection of the same account).
/// - Re-reads the connection under the lock so concurrent callers reuse a token just refreshed.
/// - Writes the refreshed tokens back to EVERY active OAuth connection sharing the account.
/// - Supports `authMethod = 'AppCredentials'` connections by fetching provider app tokens.
#[derive(Debug, Clone)]
pub struct VideoCallOAuthTokenStore {
    oauth: LiveVideoCallOAuthProvider,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    locks: Arc<parking_lot::Mutex<HashMap<String, Arc<Mutex<()>>>>>,
}

/// Ready-to-use access token resolved for a `VideoCallConnection`.
#[derive(Debug, Clone)]
pub struct ResolvedVideoCallToken {
    /// Bearer access token.
    pub access_token: String,
    /// Optional Zoom regional API base URL (`https://api.zoom.us/v2`).
    pub api_base_url: Option<String>,
    /// Provider kind.
    pub provider: VideoCallOAuthProviderKind,
    /// Connected OAuth account ID (for recording `transcriptSignInAccountId`).
    pub connected_account_id: Option<String>,
}

impl VideoCallOAuthTokenStore {
    /// Creates a new token store backed by `oauth` and the server's encryption secrets.
    pub fn new(
        oauth: LiveVideoCallOAuthProvider,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        Self {
            oauth,
            encryption_secret: encryption_secret.into(),
            previous_encryption_secret,
            locks: Arc::new(parking_lot::Mutex::new(HashMap::new())),
        }
    }

    pub(super) fn account_lock(
        &self,
        provider: VideoCallOAuthProviderKind,
        account_id: &str,
    ) -> Arc<Mutex<()>> {
        let key = format!("{}:{account_id}", provider.db_value());
        let mut guard = self.locks.lock();
        guard
            .entry(key)
            .or_insert_with(|| Arc::new(Mutex::new(())))
            .clone()
    }

    pub(super) fn decrypt_json(&self, raw: Option<&str>) -> Value {
        let Some(raw) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return json!({});
        };
        let plain = ou_crypto::decrypt_with_rotation(
            raw,
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
        .unwrap_or_else(|_| raw.to_string());
        serde_json::from_str::<Value>(&plain).unwrap_or_else(|_| json!({}))
    }

    /// Returns a fresh access token for `connection_id`, refreshing under lock when `< 2 min`
    /// remain and saving the rotated refresh token to every connection of the same account.
    pub async fn get_access_token(
        &self,
        pool: &sqlx::PgPool,
        connection_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<ResolvedVideoCallToken, String> {
        let row = sqlx::query(
            r#"SELECT "provider", "authMethod", "config", "secrets", "connectedAccountId"
               FROM "VideoCallConnection"
               WHERE "_id" = $1 AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(connection_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "Video call connection not found.".to_string())?;

        let provider_str: String = row.try_get("provider").unwrap_or_default();
        let provider = VideoCallOAuthProviderKind::from_db_value(&provider_str)
            .ok_or_else(|| format!("Unsupported video call provider: {provider_str}"))?;
        let auth_method: String = row
            .try_get::<Option<String>, _>("authMethod")
            .ok()
            .flatten()
            .unwrap_or_default();
        let config: Value = row
            .try_get::<Option<Value>, _>("config")
            .ok()
            .flatten()
            .unwrap_or_else(|| json!({}));
        let secrets_raw: Option<String> = row.try_get("secrets").ok().flatten();
        let connected_account_id: Option<String> = row.try_get("connectedAccountId").ok().flatten();

        if !auth_method.eq_ignore_ascii_case("OAuth") {
            let secrets = self.decrypt_json(secrets_raw.as_deref());
            let tokens = self
                .oauth
                .fetch_app_credentials_token(provider, &config, &secrets, now)
                .await?;
            return Ok(ResolvedVideoCallToken {
                access_token: tokens.access_token,
                api_base_url: tokens.api_base_url,
                provider,
                connected_account_id,
            });
        }

        let secrets = self.decrypt_json(secrets_raw.as_deref());
        if has_fresh_access_token(&secrets, now, ACCESS_TOKEN_REFRESH_MARGIN_SECS) {
            if let Some(tok) = secrets
                .get("accessToken")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return Ok(ResolvedVideoCallToken {
                    access_token: tok.to_string(),
                    api_base_url: secrets
                        .get("apiBaseUrl")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    provider,
                    connected_account_id,
                });
            }
        }

        let lock_id = connected_account_id
            .clone()
            .unwrap_or_else(|| connection_id.to_string());
        let mutex = self.account_lock(provider, &lock_id);
        let _guard = mutex.lock().await;

        // Re-read under lock in case a concurrent caller already rotated the token.
        let latest_raw: Option<String> = sqlx::query_scalar(
            r#"SELECT "secrets" FROM "VideoCallConnection"
               WHERE "_id" = $1 AND "deletedAt" IS NULL LIMIT 1"#,
        )
        .bind(connection_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| e.to_string())?
        .flatten();
        let mut latest_secrets = self.decrypt_json(latest_raw.as_deref());
        if has_fresh_access_token(&latest_secrets, now, ACCESS_TOKEN_REFRESH_MARGIN_SECS) {
            if let Some(tok) = latest_secrets
                .get("accessToken")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                return Ok(ResolvedVideoCallToken {
                    access_token: tok.to_string(),
                    api_base_url: latest_secrets
                        .get("apiBaseUrl")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    provider,
                    connected_account_id,
                });
            }
        }

        let refresh_token = latest_secrets
            .get("refreshToken")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                format!(
                    "{} connection has no refresh token. Reconnect {} in Project Settings > Workspace > Video Calls.",
                    provider.display_name(),
                    provider.display_name()
                )
            })?
            .to_string();
        let scope = latest_secrets
            .get("scope")
            .and_then(Value::as_str)
            .map(ToString::to_string);

        let refreshed = self
            .oauth
            .refresh_tokens(provider, &refresh_token, scope.as_deref(), now)
            .await?;

        let map = latest_secrets.as_object_mut();
        let mut updated = map.cloned().unwrap_or_default();
        updated.insert(
            "accessToken".to_string(),
            Value::String(refreshed.access_token.clone()),
        );
        updated.insert(
            "refreshToken".to_string(),
            Value::String(refreshed.refresh_token.clone()),
        );
        updated.insert(
            "accessTokenExpiresAt".to_string(),
            Value::String(refreshed.access_token_expires_at.to_rfc3339()),
        );
        updated.insert(
            "tokensRefreshedAt".to_string(),
            Value::String(now.to_rfc3339()),
        );
        if let Some(ref sc) = refreshed.scope {
            updated.insert("scope".to_string(), Value::String(sc.clone()));
        }
        if let Some(ref api_base) = refreshed.api_base_url {
            updated.insert("apiBaseUrl".to_string(), Value::String(api_base.clone()));
        }
        let serialized = serde_json::to_string(&Value::Object(updated))
            .map_err(|e| format!("Failed serializing refreshed tokens: {e}"))?;
        let encrypted = ou_crypto::encrypt(&serialized, &self.encryption_secret);

        if let Some(ref acct_id) = connected_account_id {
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
            .bind(provider.db_value())
            .bind(acct_id)
            .execute(pool)
            .await
            .map_err(|e| e.to_string())?;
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
            .map_err(|e| e.to_string())?;
        }

        Ok(ResolvedVideoCallToken {
            access_token: refreshed.access_token,
            api_base_url: refreshed.api_base_url,
            provider,
            connected_account_id,
        })
    }

    /// Refreshes every idle OAuth `VideoCallConnection` whose tokens haven't been refreshed
    /// in `idle_days` (default 7 days, matching Node's `KeepVideoCallSignInsAlive` job, `#14449` F4).
    pub async fn keep_sign_ins_alive(
        &self,
        pool: &sqlx::PgPool,
        idle_days: i64,
        now: DateTime<Utc>,
    ) -> Result<u64, String> {
        let rows = sqlx::query(
            r#"SELECT "_id", "provider", "connectedAccountId", "secrets"
               FROM "VideoCallConnection"
               WHERE "authMethod" = 'OAuth'
                 AND "connectedAccountId" IS NOT NULL
                 AND "deletedAt" IS NULL
               ORDER BY "updatedAt" ASC"#,
        )
        .fetch_all(pool)
        .await
        .map_err(|e| e.to_string())?;

        let cutoff = now - ChronoDuration::days(idle_days.max(1));
        let mut seen_accounts = HashSet::new();
        let mut refreshed_count = 0u64;
        for row in rows {
            let conn_id: Uuid = match row.try_get("_id") {
                Ok(id) => id,
                Err(_) => continue,
            };
            let provider_str: String = row.try_get("provider").unwrap_or_default();
            let Some(provider) = VideoCallOAuthProviderKind::from_db_value(&provider_str) else {
                continue;
            };
            let acct_id: String = row
                .try_get::<Option<String>, _>("connectedAccountId")
                .ok()
                .flatten()
                .unwrap_or_default();
            if acct_id.is_empty() || !seen_accounts.insert((provider.db_value(), acct_id.clone())) {
                continue;
            }
            let secrets_raw: Option<String> = row.try_get("secrets").ok().flatten();
            let secrets = self.decrypt_json(secrets_raw.as_deref());
            let refreshed_at = secrets
                .get("tokensRefreshedAt")
                .or_else(|| secrets.get("signedInAt"))
                .and_then(Value::as_str)
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .map(|dt| dt.with_timezone(&Utc));
            if refreshed_at.is_some_and(|dt| dt > cutoff) {
                continue;
            }
            let Some(refresh_token) = secrets
                .get("refreshToken")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let scope = secrets.get("scope").and_then(Value::as_str);
            let mutex = self.account_lock(provider, &acct_id);
            let _guard = mutex.lock().await;
            match self
                .oauth
                .refresh_tokens(provider, refresh_token, scope, now)
                .await
            {
                Ok(tokens) => {
                    let mut updated = secrets.as_object().cloned().unwrap_or_default();
                    updated.insert(
                        "accessToken".to_string(),
                        Value::String(tokens.access_token),
                    );
                    updated.insert(
                        "refreshToken".to_string(),
                        Value::String(tokens.refresh_token),
                    );
                    updated.insert(
                        "accessTokenExpiresAt".to_string(),
                        Value::String(tokens.access_token_expires_at.to_rfc3339()),
                    );
                    updated.insert(
                        "tokensRefreshedAt".to_string(),
                        Value::String(now.to_rfc3339()),
                    );
                    if let Some(sc) = tokens.scope {
                        updated.insert("scope".to_string(), Value::String(sc));
                    }
                    if let Some(api_base) = tokens.api_base_url {
                        updated.insert("apiBaseUrl".to_string(), Value::String(api_base));
                    }
                    if let Ok(serialized) = serde_json::to_string(&Value::Object(updated)) {
                        let encrypted = ou_crypto::encrypt(&serialized, &self.encryption_secret);
                        let _ = sqlx::query(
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
                        .bind(provider.db_value())
                        .bind(&acct_id)
                        .execute(pool)
                        .await;
                        refreshed_count += 1;
                    }
                }
                Err(err) => {
                    tracing::warn!(
                        connection_id = %conn_id,
                        provider = provider.db_value(),
                        error = %err,
                        "Failed refreshing idle video call sign-in"
                    );
                    let _ = sqlx::query(
                        r#"UPDATE "VideoCallConnection"
                           SET "lastError" = $1,
                               "lastErrorAt" = NOW(),
                               "updatedAt" = NOW()
                           WHERE "provider" = $2
                             AND "authMethod" = 'OAuth'
                             AND "connectedAccountId" = $3
                             AND "deletedAt" IS NULL"#,
                    )
                    .bind(&err)
                    .bind(provider.db_value())
                    .bind(&acct_id)
                    .execute(pool)
                    .await;
                }
            }
        }
        Ok(refreshed_count)
    }
}

pub(super) fn has_fresh_access_token(
    secrets: &Value,
    now: DateTime<Utc>,
    margin_secs: i64,
) -> bool {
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

// ============================================================================
// Zoom Webhook Crypto Helpers (`ZoomOAuthEvents.ts`)
// ============================================================================

/// Pure-Rust RFC 2104 HMAC-SHA256 returning lowercase hex.
pub fn hmac_sha256_hex(secret: &str, message: &str) -> String {
    ou_crypto::hmac_sha256_hex(secret.as_bytes(), message.as_bytes())
}

/// Computes Zoom's `x-zm-signature` header value (`v0=<hex>`).
pub fn sign_zoom_event(secret_token: &str, timestamp: &str, raw_body: &str) -> String {
    let payload = format!("v0:{timestamp}:{raw_body}");
    format!("v0={}", hmac_sha256_hex(secret_token, &payload))
}

/// Verifies Zoom's `x-zm-signature` and `x-zm-request-timestamp` replay window
/// in constant time (`ZoomOAuthEvents.isSignedByZoom`).
pub fn is_signed_by_zoom(
    secret_token: &str,
    timestamp: Option<&str>,
    signature: Option<&str>,
    raw_body: &str,
    now: DateTime<Utc>,
) -> bool {
    let (Some(ts), Some(sig)) = (timestamp, signature) else {
        return false;
    };
    if secret_token.is_empty()
        || ts.is_empty()
        || ts.len() > 16
        || !ts.bytes().all(|b| b.is_ascii_digit())
    {
        return false;
    }
    let Ok(sent_at) = ts.parse::<i64>() else {
        return false;
    };
    let sent_at_secs = if sent_at > 1_000_000_000_000 {
        sent_at / 1000
    } else {
        sent_at
    };
    let now_secs = now.timestamp();
    if (now_secs - sent_at_secs).abs() > ZOOM_EVENT_MAX_AGE_IN_SECONDS {
        return false;
    }
    let expected = sign_zoom_event(secret_token, ts, raw_body);
    timing_safe_equal(&expected, sig)
}

/// Builds the `endpoint.url_validation` response `{ plainToken, encryptedToken }`
/// when `plain_token` matches `^[A-Za-z0-9_-]{1,256}$`.
pub fn zoom_url_validation_answer(secret_token: &str, plain_token: Option<&str>) -> Option<Value> {
    let token = plain_token?;
    if token.is_empty()
        || token.len() > 256
        || !token
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
    {
        return None;
    }
    Some(json!({
        "plainToken": token,
        "encryptedToken": hmac_sha256_hex(secret_token, token),
    }))
}

/// Reads `payload.user_id` from a Zoom `app_deauthorized` event when `client_id`
/// matches this server's Zoom app.
pub fn read_zoom_deauthorization(body: &Value, expected_client_id: &str) -> Option<String> {
    if body.get("event").and_then(Value::as_str) != Some(ZOOM_DEAUTHORIZED_EVENT) {
        return None;
    }
    let payload = body.get("payload")?.as_object()?;
    let cid = payload.get("client_id").and_then(Value::as_str)?;
    if cid != expected_client_id {
        return None;
    }
    let user_id = payload.get("user_id").and_then(Value::as_str)?;
    (!user_id.is_empty()).then(|| user_id.to_string())
}

// ============================================================================
// Internal Parsing Helpers
// ============================================================================

pub(super) fn insert_header(headers: &mut HeaderMap, name: header::HeaderName, value: &str) {
    if let Ok(val) = HeaderValue::from_str(value) {
        headers.insert(name, val);
    }
}

pub(super) fn form_urlencoded_body(pairs: &[(&str, &str)]) -> String {
    let mut serializer = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        serializer.append_pair(k, v);
    }
    serializer.finish()
}

pub(super) fn parse_token_response(
    json: &Value,
    now: DateTime<Utc>,
) -> Result<VideoCallOAuthTokens, ExchangeFailure> {
    parse_token_response_with_fallback(json, None, now)
}

pub(super) fn parse_token_response_with_fallback(
    json: &Value,
    previous_refresh_token: Option<&str>,
    now: DateTime<Utc>,
) -> Result<VideoCallOAuthTokens, ExchangeFailure> {
    let access_token = json
        .get("access_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            ExchangeFailure::CouldNotFinish("OAuth response missing access_token.".to_string())
        })?
        .to_string();
    let refresh_token = json
        .get("refresh_token")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .or(previous_refresh_token)
        .ok_or_else(|| {
            ExchangeFailure::CouldNotFinish("OAuth response missing refresh_token.".to_string())
        })?
        .to_string();
    let expires_in = json
        .get("expires_in")
        .and_then(Value::as_i64)
        .filter(|&n| n > 0)
        .unwrap_or(3600);
    let scope = json
        .get("scope")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    Ok(VideoCallOAuthTokens {
        access_token,
        access_token_expires_at: now + ChronoDuration::seconds(expires_in),
        refresh_token,
        scope,
        api_base_url: None,
    })
}

pub(super) fn decode_id_token_claims(
    id_token: Option<&str>,
    expected_client_id: &str,
    provider_title: &str,
) -> Result<Map<String, Value>, ExchangeFailure> {
    let token = id_token.ok_or_else(|| {
        ExchangeFailure::CouldNotFinish(format!("{provider_title} returned no id_token."))
    })?;
    let payload_b64 = token.split('.').nth(1).ok_or_else(|| {
        ExchangeFailure::CouldNotFinish(format!("{provider_title} returned malformed id_token."))
    })?;
    let bytes = URL_SAFE_NO_PAD
        .decode(payload_b64.trim_end_matches('='))
        .map_err(|_| {
            ExchangeFailure::CouldNotFinish(format!(
                "{provider_title} id_token payload could not be decoded."
            ))
        })?;
    let claims = serde_json::from_slice::<Value>(&bytes)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .ok_or_else(|| {
            ExchangeFailure::CouldNotFinish(format!(
                "{provider_title} id_token payload is not a JSON object."
            ))
        })?;

    // Verify `aud` matches this app's client_id (string or array containing client_id).
    let aud_ok = match claims.get("aud") {
        Some(Value::String(s)) => s == expected_client_id,
        Some(Value::Array(arr)) => arr.iter().any(|v| v.as_str() == Some(expected_client_id)),
        _ => false,
    };
    if !aud_ok {
        return Err(ExchangeFailure::CouldNotFinish(format!(
            "{provider_title} id_token audience does not match this server's client_id."
        )));
    }
    Ok(claims)
}

pub(super) fn resolve_zoom_api_base(api_url: Option<&str>, default_base: &str) -> String {
    let Some(raw) = api_url.map(str::trim).filter(|s| !s.is_empty()) else {
        return default_base.to_string();
    };
    let Ok(parsed) = Url::parse(raw) else {
        return default_base.to_string();
    };
    let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
    if parsed.scheme() == "https"
        && (host == "api.zoom.us"
            || host.ends_with(".zoom.us")
            || host == "api.zoomgov.com"
            || host.ends_with(".zoomgov.com"))
    {
        format!("https://{host}/v2")
    } else {
        default_base.to_string()
    }
}
