//! PostgreSQL OAuth token persistence, refresh (delegated to
//! [`ou_notifications::video_calls::UnifiedVideoCallTokenStore`]), Zoom webhook verification,
//! and HTTP helpers.

use super::*;
use axum::http::{header, HeaderMap, HeaderValue};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::redis_semaphore::Semaphore;
use ou_crypto::timing_safe_equal;
use ou_notifications::video_calls::{UnifiedVideoCallTokenStore, VideoCallProviderEndpoints};
use serde_json::{json, Map, Value};
use std::time::Duration;
use url::Url;
use uuid::Uuid;

/// Thin adapter around [`UnifiedVideoCallTokenStore`] (`#16127`, Node 18.7.6 `VideoCallOAuthTokenStore.ts`):
/// - Serializes per-`(provider, connectedAccountId)` refreshes using a PostgreSQL session advisory
///   lock (or a distributed Valkey [`Semaphore`] when one is configured via `with_locks`) — never
///   an unbounded in-process `HashMap`.
/// - Re-reads the newest secrets across all active connections of the sign-in inside the lock.
/// - Persists rotated refresh tokens to every active connection sharing the sign-in with 3-attempt
///   retry and never swallows persistence failures.
/// - Supports `authMethod = 'AppCredentials'` across Zoom, Google Meet, and Microsoft Teams.
#[derive(Debug, Clone)]
pub struct VideoCallOAuthTokenStore {
    oauth: LiveVideoCallOAuthProvider,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    locks: Option<Semaphore>,
    write_retry_base_delay: Option<Duration>,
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
            locks: None,
            write_retry_base_delay: None,
        }
    }

    /// Configures a distributed Valkey [`Semaphore`] used to serialize per-account token refreshes.
    pub fn with_locks(mut self, locks: Semaphore) -> Self {
        self.locks = Some(locks);
        self
    }

    /// Overrides the base retry delay between failed DB persistence attempts (for fast tests).
    pub fn with_write_retry_base_delay(mut self, delay: Duration) -> Self {
        self.write_retry_base_delay = Some(delay);
        self
    }

    fn unified_store(&self) -> UnifiedVideoCallTokenStore {
        let cfg = &self.oauth.config;
        let endpoints = VideoCallProviderEndpoints {
            zoom_client_id: cfg.zoom.as_ref().map(|c| c.client_id.clone()),
            zoom_client_secret: cfg.zoom.as_ref().map(|c| c.client_secret.clone()),
            zoom_token_url: cfg.zoom_token_url.clone(),
            zoom_api_base_url: cfg.zoom_api_base_url.clone(),
            google_client_id: cfg.google_meet.as_ref().map(|c| c.client_id.clone()),
            google_client_secret: cfg.google_meet.as_ref().map(|c| c.client_secret.clone()),
            google_token_url: cfg.google_token_url.clone(),
            microsoft_client_id: cfg.microsoft_teams.as_ref().map(|c| c.client_id.clone()),
            microsoft_client_secret: cfg
                .microsoft_teams
                .as_ref()
                .map(|c| c.client_secret.clone()),
            microsoft_tenant_id: cfg
                .microsoft_teams
                .as_ref()
                .and_then(|c| c.tenant_id.clone()),
            microsoft_sign_in_origin: cfg.microsoft_sign_in_origin.clone(),
            microsoft_graph_origin: cfg.microsoft_graph_origin.clone(),
            ..VideoCallProviderEndpoints::default()
        };
        let mut store = UnifiedVideoCallTokenStore::new(
            endpoints,
            self.encryption_secret.clone(),
            self.previous_encryption_secret.clone(),
        )
        .with_ssrf_policy(cfg.ssrf_policy.clone())
        .with_microsoft_cloud_error(cfg.microsoft_cloud_error.clone());
        if let Some(ref sem) = self.locks {
            store = store.with_locks(sem.clone());
        }
        if let Some(delay) = self.write_retry_base_delay {
            store = store.with_write_retry_base_delay(delay);
        }
        store
    }

    /// Returns a fresh access token for `connection_id`, scoped to `project_id` when supplied,
    /// refreshing under distributed lock when `< 2 min` remain and saving the rotated refresh
    /// token to every connection of the same account.
    pub async fn get_access_token(
        &self,
        pool: &sqlx::PgPool,
        connection_id: Uuid,
        project_id: Option<Uuid>,
        now: DateTime<Utc>,
    ) -> Result<ResolvedVideoCallToken, String> {
        let token = self
            .unified_store()
            .get_access_token(pool, connection_id, project_id, now)
            .await
            .map_err(|err| err.to_platform_string())?;
        let provider = VideoCallOAuthProviderKind::from_db_value(&token.provider)
            .ok_or_else(|| format!("Unsupported video call provider: {}", token.provider))?;
        Ok(ResolvedVideoCallToken {
            access_token: token.access_token,
            api_base_url: token.api_base_url,
            provider,
            connected_account_id: token.connected_account_id,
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
        self.unified_store()
            .keep_sign_ins_alive(pool, idle_days, now)
            .await
            .map_err(|err| err.to_platform_string())
    }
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
