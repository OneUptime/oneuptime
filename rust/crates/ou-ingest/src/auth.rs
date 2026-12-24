//! Shared authentication, shedding, deduplication, job-queue, and ClickHouse
//! buffer abstractions for `ou-ingest`.

use crate::wire::{
    ct_eq_bytes, header_str, json_error, json_error_with_retry_after, json_refusal, note_project,
    sha256_hex, UNEXPLAINED_SERVER_ERROR_MESSAGE,
};
use async_trait::async_trait;
use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as BASE64_URL_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_http_kit::is_shipped_secret_value;
use ou_runtime::ingest_metrics::IngestionSwitchedOff;
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, WrongClusterKeyLimit,
};
use ou_telemetry::auth::{
    browser_key_origin_refusal, browser_key_surface_refusal_message,
    effective_requests_per_minute_limit, mobile_key_refusal_message,
    resolve_telemetry_client_origin, InMemoryRpmLimiter, RpmRateLimiter, TelemetryIngestionKeyType,
    DISABLED_INGESTION_KEY_MESSAGE, EXPIRED_INGESTION_KEY_MESSAGE, HEADER_ONEUPTIME_INGESTION_KEY,
    HEADER_ONEUPTIME_SERVICE_TOKEN, HEADER_ONEUPTIME_TOKEN, INVALID_INGESTION_TOKEN_MESSAGE,
    MISSING_INGESTION_TOKEN_MESSAGE, RATE_LIMITED_INGESTION_KEY_MESSAGE,
};
pub use ou_telemetry::auth::{RefusalField, TelemetryIngestSurface};
use ou_telemetry::ingest_refusals::{
    count_key_refusal, count_switched_off, count_unknown_key_refusal, TelemetryIngestRefusalReason,
    UnknownIngestionKeyRefusal,
};
pub use ou_telemetry::ingestion_keys::IngestionKeyError;
use ou_telemetry::ingestion_keys::{
    secret_digest, secret_digests_match, PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE,
    PROJECT_BLOCKED_MESSAGE,
};
use ou_telemetry::key_rate_limit::check_key_rate;
use ou_telemetry::key_refusals::RefusedKey;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

mod gates_and_buffers;
pub use gates_and_buffers::*;

// ============================================================================
// 1. Telemetry Ingestion Keys, IoT Device Credentials & Cloud Stream Auth
// ============================================================================

/// Kind of telemetry ingestion key (enforces browser/mobile/server surface rules).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum KeyType {
    /// Server-side secret key (allowed on all surfaces).
    Server,
    /// Public browser key (only allowed on OTLP, Session Replay, and Sentry).
    Browser,
    /// Mobile SDK key (only allowed on OTLP and its own app's Session Replay).
    Mobile,
}

/// Resolved policy for an active telemetry ingestion key.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TelemetryKeyPolicy {
    /// Ingestion key ID (UUID).
    pub id: String,
    /// Owning project ID.
    pub project_id: String,
    /// Secret key value (compared in constant time).
    pub secret_key: String,
    /// Key type (`Server`, `Browser`, or `Mobile`).
    pub key_type: KeyType,
    /// Whether the key is enabled (disabled -> HTTP 422).
    pub enabled: bool,
    /// Whether the key has expired (expired -> HTTP 401).
    pub expired: bool,
    /// Optional pinned service name: refused on OpAMP host management, and
    /// the one app a mobile key may send session replays for.
    pub pinned_service_name: Option<String>,
    /// Allowed browser origins (empty admits none).
    pub allowed_origins: Vec<String>,
    /// Optional Vercel webhook signing secret associated with this key.
    pub vercel_webhook_secret: Option<String>,
    /// The requests a minute the key may send, when its own ceiling is set
    /// (`requestsPerMinuteLimit`).
    pub requests_per_minute_limit: Option<u64>,
}

/// The key's secret and its Vercel webhook secret are credentials: never printed.
impl std::fmt::Debug for TelemetryKeyPolicy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryKeyPolicy")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("secret_key", &REDACTED)
            .field("key_type", &self.key_type)
            .field("enabled", &self.enabled)
            .field("expired", &self.expired)
            .field("pinned_service_name", &self.pinned_service_name)
            .field("allowed_origins", &self.allowed_origins)
            .field(
                "vercel_webhook_secret",
                &self.vercel_webhook_secret.as_ref().map(|_| REDACTED),
            )
            .field("requests_per_minute_limit", &self.requests_per_minute_limit)
            .finish()
    }
}

impl TelemetryKeyPolicy {
    /// Constructs a default enabled Server key policy.
    pub fn server(
        id: impl Into<String>,
        project_id: impl Into<String>,
        secret_key: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            project_id: project_id.into(),
            secret_key: secret_key.into(),
            key_type: KeyType::Server,
            enabled: true,
            expired: false,
            pinned_service_name: None,
            allowed_origins: Vec::new(),
            vercel_webhook_secret: None,
            requests_per_minute_limit: None,
        }
    }

    /// Constructs a default enabled Browser key policy.
    pub fn browser(
        id: impl Into<String>,
        project_id: impl Into<String>,
        secret_key: impl Into<String>,
    ) -> Self {
        Self {
            key_type: KeyType::Browser,
            ..Self::server(id, project_id, secret_key)
        }
    }

    /// The requests a minute the key may send to `surface`, `None` for no
    /// ceiling (`getEffectiveRequestsPerMinuteLimit`).
    pub fn effective_rpm_limit(&self, surface: TelemetryIngestSurface) -> Option<u64> {
        let key_type = match self.key_type {
            KeyType::Server => TelemetryIngestionKeyType::Server,
            KeyType::Browser => TelemetryIngestionKeyType::Browser,
            KeyType::Mobile => TelemetryIngestionKeyType::Mobile,
        };
        effective_requests_per_minute_limit(self.requests_per_minute_limit, key_type, Some(surface))
    }
}

/// Per-device IoT MQTT credential record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IoTDeviceCredential {
    /// Credential ID (MQTT username).
    pub credential_id: String,
    /// Owning project ID.
    pub project_id: String,
    /// Fleet name (case-insensitive scope).
    pub fleet_name: String,
    /// External device ID (exact scope).
    pub external_id: String,
    /// Lowercase SHA-256 hex digest of the device secret.
    pub secret_digest: String,
    /// Whether the credential is currently enabled.
    pub enabled: bool,
}

impl IoTDeviceCredential {
    /// Constructs an enabled device credential by hashing `raw_secret`.
    pub fn new(
        credential_id: impl Into<String>,
        project_id: impl Into<String>,
        fleet_name: impl Into<String>,
        external_id: impl Into<String>,
        raw_secret: &str,
    ) -> Self {
        Self {
            credential_id: credential_id.into(),
            project_id: project_id.into(),
            fleet_name: fleet_name.into(),
            external_id: external_id.into(),
            secret_digest: sha256_hex(raw_secret.trim().to_ascii_lowercase().as_bytes()),
            enabled: true,
        }
    }
}

/// Cloud stream connection credentials (AWS Firehose or GCP Pub/Sub).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudStreamConnection {
    /// Connection ID.
    pub connection_id: String,
    /// Owning project ID.
    pub project_id: String,
    /// Cloud provider (`"aws"` or `"gcp"`).
    pub provider: String,
    /// SHA-256 hex digest of the stream access key.
    pub access_key_sha256: String,
    /// Expected service account email (for GCP OIDC push subscriptions).
    pub expected_service_account: Option<String>,
    /// Whether this connection is enabled.
    pub enabled: bool,
}

impl CloudStreamConnection {
    /// Creates an enabled AWS Firehose connection record for `raw_access_key`.
    pub fn aws(
        connection_id: impl Into<String>,
        project_id: impl Into<String>,
        raw_access_key: &str,
    ) -> Self {
        Self {
            connection_id: connection_id.into(),
            project_id: project_id.into(),
            provider: "aws".to_string(),
            access_key_sha256: sha256_hex(raw_access_key.trim().as_bytes()),
            expected_service_account: None,
            enabled: true,
        }
    }

    /// Creates an enabled GCP Pub/Sub connection record for `audience_key`.
    pub fn gcp(
        connection_id: impl Into<String>,
        project_id: impl Into<String>,
        audience_key: &str,
        expected_service_account: impl Into<String>,
    ) -> Self {
        Self {
            connection_id: connection_id.into(),
            project_id: project_id.into(),
            provider: "gcp".to_string(),
            access_key_sha256: sha256_hex(audience_key.trim().as_bytes()),
            expected_service_account: Some(expected_service_account.into()),
            enabled: true,
        }
    }
}

/// Maximum bearer JWT length accepted by GCP Pub/Sub (`CLOUD_STREAM_MAX_BEARER_TOKEN_LENGTH`).
pub const CLOUD_STREAM_MAX_BEARER_TOKEN_LENGTH: usize = 8192;
/// Maximum decoded JSON header/payload segment size for unverified JWT parsing.
const MAX_OIDC_SEGMENT_BYTES: usize = 4096;
/// Maximum stream key length (`CLOUD_STREAM_MAX_KEY_LENGTH`).
const MAX_CLOUD_STREAM_AUDIENCE_LENGTH: usize = 4096;

/// Reason recorded on `CloudConnection.streamSummary.lastRefusal` (`CloudStreamRefusalReason`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum CloudStreamRefusalReason {
    /// Stream key missing, malformed, or did not match a live key hash.
    #[serde(rename = "wrong-key")]
    WrongKey,
    /// Cloud connection is switched off (`isEnabled = false`).
    #[serde(rename = "turned-off")]
    TurnedOff,
    /// Project plan disallows telemetry, project is blocked, or PAYG payment required.
    #[serde(rename = "not-allowed")]
    NotAllowed,
    /// Connection exceeded its per-minute delivery ceiling.
    #[serde(rename = "throttled")]
    Throttled,
    /// Delivery or record exceeded wire/decoded byte limits.
    #[serde(rename = "too-large")]
    TooLarge,
    /// Delivery envelope or payload was malformed.
    #[serde(rename = "malformed")]
    Malformed,
    /// GCP Pub/Sub OIDC token was not validly signed by Google for the push service account.
    #[serde(rename = "wrong-token")]
    WrongToken,
}

impl CloudStreamRefusalReason {
    /// Node's wire slug stored in `CloudConnection.streamSummary.lastRefusal.reason`.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::WrongKey => "wrong-key",
            Self::TurnedOff => "turned-off",
            Self::NotAllowed => "not-allowed",
            Self::Throttled => "throttled",
            Self::TooLarge => "too-large",
            Self::Malformed => "malformed",
            Self::WrongToken => "wrong-token",
        }
    }
}

/// Source sighting recorded in `CloudConnection.streamSummary` (`CloudStreamSighting`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CloudStreamSighting {
    /// AWS account ID or GCP project ID.
    pub account_id: String,
    /// AWS Region or GCP location.
    pub region: String,
    /// CloudWatch namespaces seen in metric records.
    #[serde(default)]
    pub namespaces: Vec<String>,
    /// CloudWatch log groups or Cloud Logging log IDs seen in log records.
    #[serde(default)]
    pub log_groups: Vec<String>,
    /// Optional AWS CloudFormation stack template version.
    #[serde(default)]
    pub template_version: Option<u32>,
    /// Optional AWS stack "every metric" flag.
    #[serde(default)]
    pub every_metric: Option<bool>,
}

/// Outcome of looking up a cloud stream key before sender/plan/admission checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudStreamLookup {
    /// Key matched a live hash on a connection of the requested provider.
    Found(CloudStreamConnection),
    /// Key named a real connection that holds a stream key, but the key hash or provider did not match.
    WrongKeyForConnection(String),
    /// Key did not name any keyed connection (refused without recording a refusal on any connection).
    NotFound,
}

/// Outcome of verifying a GCP Pub/Sub OIDC bearer JWT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcClaims {
    /// Token `aud` claim (stream key).
    pub audience: String,
    /// Token `email` claim (push service account).
    pub email: String,
}

/// Reason a GCP Pub/Sub OIDC token could not be verified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OidcVerifyError {
    /// Token is malformed, expired, unsigned, or failed signature/claim validation (HTTP 401).
    Invalid(String),
    /// Google's JWKS endpoint could not be reached and no cached keys remain (HTTP 503 retryable).
    Unavailable(String),
}

impl std::fmt::Display for OidcVerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(msg) | Self::Unavailable(msg) => f.write_str(msg),
        }
    }
}

/// Unverified compact JWT parts inspected before signature verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnverifiedOidcHeader {
    /// JWS `alg` header claim.
    pub alg: String,
    /// JWS `kid` header claim (empty if absent).
    pub kid: String,
    /// JWT `aud` string claim (empty if absent or non-string).
    pub audience: String,
}

/// Parses the unverified header (`alg`, `kid`) and payload (`aud`) of a compact
/// 3-part JWT without trusting its signature, matching Node's `readUnverifiedJwt`.
pub fn parse_unverified_oidc_header(token: &str) -> Option<UnverifiedOidcHeader> {
    if token.is_empty() || token.len() > CLOUD_STREAM_MAX_BEARER_TOKEN_LENGTH {
        return None;
    }
    let mut parts = token.split('.');
    let header_seg = parts.next().filter(|s| !s.is_empty())?;
    let payload_seg = parts.next().filter(|s| !s.is_empty())?;
    let sig_seg = parts.next().filter(|s| !s.is_empty())?;
    if parts.next().is_some() {
        return None;
    }
    let is_b64url = |seg: &str| {
        seg.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    if !is_b64url(header_seg) || !is_b64url(payload_seg) || !is_b64url(sig_seg) {
        return None;
    }
    let max_b64_len = (MAX_OIDC_SEGMENT_BYTES * 4).div_ceil(3);
    if header_seg.len() > max_b64_len || payload_seg.len() > max_b64_len {
        return None;
    }
    let header_bytes = BASE64_URL_NO_PAD.decode(header_seg).ok()?;
    let header_val: Value = serde_json::from_slice(&header_bytes).ok()?;
    let header_obj = header_val.as_object()?;
    let payload_bytes = BASE64_URL_NO_PAD.decode(payload_seg).ok()?;
    let payload_val: Value = serde_json::from_slice(&payload_bytes).ok()?;
    let payload_obj = payload_val.as_object()?;
    let alg = header_obj
        .get("alg")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let kid = header_obj
        .get("kid")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let audience = payload_obj
        .get("aud")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    Some(UnverifiedOidcHeader { alg, kid, audience })
}

/// Extracts the unverified `aud` claim string from a compact 3-part JWT without
/// trusting its signature, matching Node's `readUnverifiedJwt` so the stream key
/// is checked before any RSA/JWKS work.
pub fn extract_unverified_jwt_audience(token: &str) -> Option<String> {
    let parsed = parse_unverified_oidc_header(token)?;
    if parsed.audience.is_empty() || parsed.audience.len() > MAX_CLOUD_STREAM_AUDIENCE_LENGTH {
        return None;
    }
    Some(parsed.audience)
}

/// Pluggable GCP OIDC JWT verifier hook (verified against Google JWKS in production,
/// injectable in tests).
#[async_trait]
pub trait GcpOidcVerifier: Send + Sync + std::fmt::Debug {
    /// Verifies the bearer JWT and returns its validated claims.
    async fn verify(&self, token: &str) -> Result<OidcClaims, String>;

    /// Reads the unverified `aud` claim so Pub/Sub ingest checks the stream key
    /// before performing RSA signature / JWKS verification.
    fn peek_audience(&self, token: &str) -> Option<String> {
        extract_unverified_jwt_audience(token)
    }

    /// Verifies the bearer JWT, distinguishing invalid tokens (401) from
    /// temporary JWKS fetch outages (503, so Pub/Sub retries).
    async fn verify_for_stream(&self, token: &str) -> Result<OidcClaims, OidcVerifyError> {
        self.verify(token).await.map_err(OidcVerifyError::Invalid)
    }
}

/// Default OIDC verifier that parses an unsigned/test JWT payload when no
/// external JWKS verifier is configured, rejecting malformed tokens.
#[derive(Debug, Default)]
pub struct BasicJwtOidcVerifier {
    /// Optional required bearer prefix or shared HMAC secret for strict verification.
    pub accepted_tokens: RwLock<HashMap<String, OidcClaims>>,
}

impl BasicJwtOidcVerifier {
    /// Creates a new `BasicJwtOidcVerifier`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a valid token and its verified claims.
    pub fn register_token(&self, token: impl Into<String>, claims: OidcClaims) {
        self.accepted_tokens.write().insert(token.into(), claims);
    }
}

#[async_trait]
impl GcpOidcVerifier for BasicJwtOidcVerifier {
    async fn verify(&self, token: &str) -> Result<OidcClaims, String> {
        if let Some(claims) = self.accepted_tokens.read().get(token).cloned() {
            return Ok(claims);
        }
        Err("OIDC token signature verification failed".to_string())
    }

    fn peek_audience(&self, token: &str) -> Option<String> {
        if let Some(aud) = extract_unverified_jwt_audience(token) {
            return Some(aud);
        }
        self.accepted_tokens
            .read()
            .get(token)
            .map(|claims| claims.audience.clone())
    }
}

/// What a credential is printed as.
pub(crate) const REDACTED: &str = "[redacted]";

/// Refusal returned when telemetry authentication fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthRefusal {
    /// HTTP status code (`401`, `402`, `403`, `422`, or `500`).
    pub status: StatusCode,
    /// Human-readable message.
    pub message: String,
    /// The field the message is answered in.
    pub field: RefusalField,
    /// The seconds the client is told to wait (`Retry-After`), when told.
    pub retry_after_seconds: Option<u64>,
}

impl AuthRefusal {
    /// The key guard's own refusal, answered `{ message }` (`Response.sendErrorResponse`).
    fn guard(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            field: RefusalField::Message,
            retry_after_seconds: None,
        }
    }

    /// A key over its requests-per-minute ceiling, told to wait
    /// `retry_after_seconds` (`TooManyRequestsException`).
    fn rate_limited(retry_after_seconds: u64) -> Self {
        Self {
            retry_after_seconds: Some(retry_after_seconds),
            ..Self::guard(
                StatusCode::TOO_MANY_REQUESTS,
                RATE_LIMITED_INGESTION_KEY_MESSAGE,
            )
        }
    }

    /// The refusal answering what the key store threw.
    pub fn thrown(err: &IngestionKeyError) -> Self {
        let (status, message) = match err {
            IngestionKeyError::ProjectBlocked(message) => (StatusCode::FORBIDDEN, message.as_str()),
            IngestionKeyError::PaymentRequired(message) => {
                (StatusCode::PAYMENT_REQUIRED, message.as_str())
            }
            IngestionKeyError::Unavailable(_) => (
                StatusCode::INTERNAL_SERVER_ERROR,
                UNEXPLAINED_SERVER_ERROR_MESSAGE,
            ),
        };
        Self {
            status,
            message: message.to_string(),
            field: RefusalField::Error,
            retry_after_seconds: None,
        }
    }

    /// The answer Node gives: `{ message }` for the guard's own refusals,
    /// with the `Retry-After` it tells; `{ error }` for what the key lookup
    /// threw (Node's error handler).
    pub fn into_response(self) -> Response {
        match (self.field, self.retry_after_seconds) {
            (RefusalField::Message, Some(seconds)) => {
                json_error_with_retry_after(self.status, self.message, seconds)
            }
            (RefusalField::Message, None) => json_error(self.status, self.message),
            (RefusalField::Error, _) => json_refusal(self.status, self.message),
        }
    }
}

/// The answer to what the key store threw, as Node's error handler gives it.
pub fn thrown_refusal(err: &IngestionKeyError) -> Response {
    AuthRefusal::thrown(err).into_response()
}

/// Pluggable lookup store for telemetry keys, IoT credentials, and cloud
/// streams. What it throws is Node's: a usable key whose project is blocked
/// or unpaid, and a datastore that cannot be read.
#[async_trait]
pub trait TelemetryKeyStore: Send + Sync + std::fmt::Debug {
    /// The key `secret` is, enabled or not (`getPolicyFromSecretKey`); a
    /// usable key's project is held to the admission.
    async fn find_key_by_secret(
        &self,
        secret: &str,
    ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError>;
    /// The key with this id and its secret, read now (Fivetran's signature check).
    async fn find_key_by_id(
        &self,
        id: &str,
    ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError>;
    /// The key with this id as it stands, when its secret's digest is still
    /// `secret_digest` (`getCurrentPolicyById`): for an MQTT session.
    async fn current_key(
        &self,
        id: &str,
        secret_digest: &str,
    ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError>;
    /// The enabled IoT device credential with this id (`getCredentialContext`).
    async fn find_iot_device(
        &self,
        credential_id: &str,
    ) -> Result<Option<IoTDeviceCredential>, IngestionKeyError>;
    /// The `provider` cloud stream connection `access_key` is a live key of.
    async fn find_cloud_stream(
        &self,
        provider: &str,
        access_key: &str,
    ) -> Result<Option<CloudStreamConnection>, IngestionKeyError>;
    /// Looks up a cloud stream key, distinguishing a wrong key for a real keyed
    /// connection (`WrongKeyForConnection`) from an unknown/unkeyed id (`NotFound`).
    async fn lookup_cloud_stream(
        &self,
        provider: &str,
        access_key: &str,
    ) -> Result<CloudStreamLookup, IngestionKeyError> {
        Ok(match self.find_cloud_stream(provider, access_key).await? {
            Some(conn) => CloudStreamLookup::Found(conn),
            None => CloudStreamLookup::NotFound,
        })
    }
    /// Whether `project_id`'s plan includes telemetry (`LlmConnectionPullRunner.isTelemetryAllowed`).
    async fn is_project_telemetry_allowed(
        &self,
        _project_id: &str,
    ) -> Result<bool, IngestionKeyError> {
        Ok(true)
    }
    /// Ensures a cloud stream connection has its owning telemetry `Service` row and returns
    /// its service name (`CloudStreamAuthenticator.ensureService`).
    async fn ensure_cloud_stream_service(
        &self,
        _connection_id: &str,
    ) -> Result<Option<String>, IngestionKeyError> {
        Ok(Some("Cloud".to_string()))
    }
    /// Notes a refused cloud stream delivery on `connection_id` (`CloudStreamActivity.noteRefusal`).
    fn note_cloud_stream_refusal(&self, _connection_id: &str, _reason: CloudStreamRefusalReason) {}
    /// Notes an accepted cloud stream delivery on `connection_id` (`CloudStreamActivity.noteDelivery`).
    fn note_cloud_stream_delivery(
        &self,
        _connection_id: &str,
        _sightings: Vec<CloudStreamSighting>,
    ) {
    }
    /// Flushes any pending cloud stream activity summaries to storage (for tests/shutdown).
    async fn flush_cloud_stream_activity(&self) {}
    /// Node's admission of a project that sends without a key (a device, a
    /// cloud stream, each MQTT publish): blocked, then pay-as-you-go.
    async fn admit_project(&self, project_id: &str) -> Result<(), IngestionKeyError>;
    /// Records that a request with the key `key_id` was taken (`lastUsedAt`).
    async fn mark_key_used(&self, key_id: &str);
    /// The project and id of the key `secret` is, after a lookup that refused it for its
    /// project's billing: the key the refusal is counted against, when that is known.
    fn refused_key_of(&self, _secret: &str) -> Option<(String, String)> {
        None
    }
    /// Records that the device of credential `credential_id` connected
    /// (`IoTDeviceCredentialService.markConnected`).
    async fn mark_device_connected(&self, credential_id: &str);
    /// Verifies the internal cluster key header value.
    fn verify_cluster_key(&self, presented: &str) -> bool;
    /// Shared [`ClusterKeyAuthorization`] middleware enforcing URL rejection,
    /// shipped-secret refusal, header precedence, and wrong-key rate limiting.
    fn cluster_key_authorization(&self) -> Arc<ClusterKeyAuthorization>;
    /// What counts each key's requests against its per-minute ceiling
    /// (`TelemetryIngestionKeyRateLimiter`).
    fn rate_limiter(&self) -> Arc<dyn RpmRateLimiter>;
}

fn default_in_memory_cluster_auth(
    configured_secret: Option<String>,
) -> Arc<ClusterKeyAuthorization> {
    Arc::new(ClusterKeyAuthorization::new(
        configured_secret,
        Uuid::new_v4().simple().to_string(),
        Arc::new(WrongClusterKeyLimit::new(Arc::new(
            InMemoryRateLimitStore::new(),
        ))),
        ClientIpResolver::default(),
    ))
}

struct StoreClusterAuth(RwLock<Arc<ClusterKeyAuthorization>>);

impl Default for StoreClusterAuth {
    fn default() -> Self {
        Self(RwLock::new(default_in_memory_cluster_auth(None)))
    }
}

/// The limiter a store counts its keys' requests with: one in memory,
/// counting this process's requests, until another is set.
struct StoreRateLimiter(RwLock<Arc<dyn RpmRateLimiter>>);

impl Default for StoreRateLimiter {
    fn default() -> Self {
        Self(RwLock::new(Arc::new(InMemoryRpmLimiter::new())))
    }
}

/// Thread-safe in-memory implementation of `TelemetryKeyStore`.
#[derive(Default)]
pub struct InMemoryTelemetryKeyStore {
    keys: RwLock<Vec<TelemetryKeyPolicy>>,
    iot_devices: RwLock<HashMap<String, IoTDeviceCredential>>,
    cloud_streams: RwLock<Vec<CloudStreamConnection>>,
    cluster_key: RwLock<Option<String>>,
    cluster_auth: StoreClusterAuth,
    blocked_projects: RwLock<HashSet<String>>,
    unpaid_projects: RwLock<HashSet<String>>,
    disallowed_telemetry_projects: RwLock<HashSet<String>>,
    cloud_stream_services: RwLock<HashMap<String, String>>,
    cloud_stream_refusals: Mutex<Vec<(String, CloudStreamRefusalReason)>>,
    cloud_stream_deliveries: Mutex<Vec<(String, Vec<CloudStreamSighting>)>>,
    used_keys: Mutex<Vec<String>>,
    connected_devices: Mutex<Vec<String>>,
    rate_limiter: StoreRateLimiter,
}

/// The store holds every key's secret and the cluster key: only how many it holds is printed.
impl std::fmt::Debug for InMemoryTelemetryKeyStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("InMemoryTelemetryKeyStore")
            .field("keys", &self.keys.read().len())
            .field("iot_devices", &self.iot_devices.read().len())
            .field("cloud_streams", &self.cloud_streams.read().len())
            .field("cluster_key_set", &self.cluster_key.read().is_some())
            .finish()
    }
}

impl InMemoryTelemetryKeyStore {
    /// Creates an empty in-memory key store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Inserts or replaces a telemetry ingestion key policy.
    pub fn upsert_key(&self, policy: TelemetryKeyPolicy) {
        let mut guard = self.keys.write();
        guard.retain(|k| k.id != policy.id);
        guard.push(policy);
    }

    /// Inserts or replaces an IoT device credential.
    pub fn upsert_iot_device(&self, cred: IoTDeviceCredential) {
        self.iot_devices
            .write()
            .insert(cred.credential_id.to_ascii_lowercase(), cred);
    }

    /// Removes the telemetry ingestion key with this id, as deleting it does.
    pub fn remove_key(&self, id: &str) {
        self.keys.write().retain(|k| k.id != id);
    }

    /// Removes an IoT device credential, as deleting it does.
    pub fn remove_iot_device(&self, credential_id: &str) {
        self.iot_devices
            .write()
            .remove(&credential_id.to_ascii_lowercase());
    }

    /// Inserts or replaces a cloud stream connection.
    pub fn upsert_cloud_stream(&self, conn: CloudStreamConnection) {
        let mut guard = self.cloud_streams.write();
        guard.retain(|c| c.connection_id != conn.connection_id);
        guard.push(conn);
    }

    /// Sets the installation's internal cluster key.
    pub fn set_cluster_key(&self, key: impl Into<String>) {
        let key = key.into();
        *self.cluster_key.write() = Some(key.clone());
        *self.cluster_auth.0.write() = default_in_memory_cluster_auth(Some(key));
    }

    /// Replaces the [`ClusterKeyAuthorization`] middleware used for internal cluster routes.
    pub fn set_cluster_key_authorization(&self, auth: Arc<ClusterKeyAuthorization>) {
        *self.cluster_auth.0.write() = auth;
    }

    /// Marks `project_id`'s plan as excluding telemetry (reseller plan without telemetry).
    pub fn disallow_telemetry_plan(&self, project_id: &str) {
        self.disallowed_telemetry_projects
            .write()
            .insert(project_id.to_ascii_lowercase());
    }

    /// Sets the telemetry service name for cloud stream `connection_id`.
    pub fn set_cloud_stream_service(&self, connection_id: &str, service_name: impl Into<String>) {
        self.cloud_stream_services
            .write()
            .insert(connection_id.to_ascii_lowercase(), service_name.into());
    }

    /// Returns all cloud stream refusals recorded in order.
    pub fn cloud_stream_refusals(&self) -> Vec<(String, CloudStreamRefusalReason)> {
        self.cloud_stream_refusals.lock().clone()
    }

    /// Returns all cloud stream deliveries recorded in order.
    pub fn cloud_stream_deliveries(&self) -> Vec<(String, Vec<CloudStreamSighting>)> {
        self.cloud_stream_deliveries.lock().clone()
    }

    /// Blocks a project, as a master admin does.
    pub fn block_project(&self, project_id: &str) {
        self.blocked_projects
            .write()
            .insert(project_id.to_ascii_lowercase());
    }

    /// Has pay-as-you-go billing refuse a project.
    pub fn refuse_payment(&self, project_id: &str) {
        self.unpaid_projects
            .write()
            .insert(project_id.to_ascii_lowercase());
    }

    /// The ids of the keys requests were taken with, in order.
    pub fn used_keys(&self) -> Vec<String> {
        self.used_keys.lock().clone()
    }

    /// The credentials devices connected with, in order.
    pub fn connected_devices(&self) -> Vec<String> {
        self.connected_devices.lock().clone()
    }

    /// Counts the keys' requests with `limiter` from now on.
    pub fn set_rate_limiter(&self, limiter: Arc<dyn RpmRateLimiter>) {
        *self.rate_limiter.0.write() = limiter;
    }

    fn admit(&self, project_id: &str) -> Result<(), IngestionKeyError> {
        let project_id = project_id.to_ascii_lowercase();
        if self.blocked_projects.read().contains(&project_id) {
            return Err(IngestionKeyError::ProjectBlocked(
                PROJECT_BLOCKED_MESSAGE.to_string(),
            ));
        }
        if self.unpaid_projects.read().contains(&project_id) {
            return Err(IngestionKeyError::PaymentRequired(
                PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE.to_string(),
            ));
        }
        Ok(())
    }
}

#[async_trait]
impl TelemetryKeyStore for InMemoryTelemetryKeyStore {
    async fn find_key_by_secret(
        &self,
        secret: &str,
    ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError> {
        let found = self
            .keys
            .read()
            .iter()
            .find(|key| ct_eq_bytes(key.secret_key.as_bytes(), secret.as_bytes()))
            .cloned();
        if let Some(key) = &found {
            if key.enabled && !key.expired {
                self.admit(&key.project_id)?;
            }
        }
        Ok(found)
    }

    async fn find_key_by_id(
        &self,
        id: &str,
    ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError> {
        let lower = id.trim().to_ascii_lowercase();
        Ok(self
            .keys
            .read()
            .iter()
            .find(|k| k.id.to_ascii_lowercase() == lower)
            .cloned())
    }

    async fn current_key(
        &self,
        id: &str,
        digest: &str,
    ) -> Result<Option<TelemetryKeyPolicy>, IngestionKeyError> {
        Ok(self
            .find_key_by_id(id)
            .await?
            .filter(|key| secret_digests_match(&secret_digest(&key.secret_key), digest)))
    }

    async fn find_iot_device(
        &self,
        credential_id: &str,
    ) -> Result<Option<IoTDeviceCredential>, IngestionKeyError> {
        Ok(self
            .iot_devices
            .read()
            .get(&credential_id.trim().to_ascii_lowercase())
            .filter(|cred| cred.enabled)
            .cloned())
    }

    async fn find_cloud_stream(
        &self,
        provider: &str,
        access_key: &str,
    ) -> Result<Option<CloudStreamConnection>, IngestionKeyError> {
        let access_key_sha256 = sha256_hex(access_key.trim().as_bytes());
        Ok(self
            .cloud_streams
            .read()
            .iter()
            .find(|conn| {
                conn.provider.eq_ignore_ascii_case(provider)
                    && ct_eq_bytes(
                        conn.access_key_sha256.as_bytes(),
                        access_key_sha256.as_bytes(),
                    )
            })
            .cloned())
    }

    async fn lookup_cloud_stream(
        &self,
        provider: &str,
        access_key: &str,
    ) -> Result<CloudStreamLookup, IngestionKeyError> {
        if let Some(conn) = self.find_cloud_stream(provider, access_key).await? {
            return Ok(CloudStreamLookup::Found(conn));
        }
        if let Some(connection_id) = crate::pg_key_store::parse_cloud_stream_key(access_key) {
            let known = self
                .cloud_streams
                .read()
                .iter()
                .any(|c| c.connection_id.eq_ignore_ascii_case(&connection_id));
            if known {
                return Ok(CloudStreamLookup::WrongKeyForConnection(connection_id));
            }
        }
        Ok(CloudStreamLookup::NotFound)
    }

    async fn is_project_telemetry_allowed(
        &self,
        project_id: &str,
    ) -> Result<bool, IngestionKeyError> {
        Ok(!self
            .disallowed_telemetry_projects
            .read()
            .contains(&project_id.to_ascii_lowercase()))
    }

    async fn ensure_cloud_stream_service(
        &self,
        connection_id: &str,
    ) -> Result<Option<String>, IngestionKeyError> {
        let lower = connection_id.to_ascii_lowercase();
        let mut guard = self.cloud_stream_services.write();
        if let Some(name) = guard.get(&lower) {
            return Ok(Some(name.clone()));
        }
        let default_name = format!("cloud-{connection_id}");
        guard.insert(lower, default_name.clone());
        Ok(Some(default_name))
    }

    fn note_cloud_stream_refusal(&self, connection_id: &str, reason: CloudStreamRefusalReason) {
        self.cloud_stream_refusals
            .lock()
            .push((connection_id.to_string(), reason));
    }

    fn note_cloud_stream_delivery(&self, connection_id: &str, sightings: Vec<CloudStreamSighting>) {
        self.cloud_stream_deliveries
            .lock()
            .push((connection_id.to_string(), sightings));
    }

    async fn admit_project(&self, project_id: &str) -> Result<(), IngestionKeyError> {
        self.admit(project_id)
    }

    async fn mark_key_used(&self, key_id: &str) {
        self.used_keys.lock().push(key_id.to_string());
    }

    fn refused_key_of(&self, secret: &str) -> Option<(String, String)> {
        self.keys
            .read()
            .iter()
            .find(|key| ct_eq_bytes(key.secret_key.as_bytes(), secret.as_bytes()))
            .map(|key| (key.project_id.clone(), key.id.clone()))
    }

    async fn mark_device_connected(&self, credential_id: &str) {
        self.connected_devices
            .lock()
            .push(credential_id.to_string());
    }

    fn verify_cluster_key(&self, presented: &str) -> bool {
        let guard = self.cluster_key.read();
        let Some(expected) = guard.as_deref() else {
            return false;
        };
        if is_shipped_secret_value(Some(expected)) {
            return false;
        }
        let decoded = percent_encoding::percent_decode_str(presented.trim()).decode_utf8_lossy();
        ct_eq_bytes(expected.as_bytes(), decoded.as_bytes())
    }

    fn cluster_key_authorization(&self) -> Arc<ClusterKeyAuthorization> {
        Arc::clone(&self.cluster_auth.0.read())
    }

    fn rate_limiter(&self) -> Arc<dyn RpmRateLimiter> {
        Arc::clone(&self.rate_limiter.0.read())
    }
}

/// Node's `TelemetryIngest.forSurface` key check: whether `token` may write
/// to `surface`, refused in Node's order and words. A missing or unknown key
/// is 401; a disabled one 422, checked first, so switching a leaked key off
/// stops it whatever else is true of it; an expired one 401; a browser or
/// mobile key where it may not write, or from where it may not send, 422;
/// and a key over its requests-per-minute ceiling 429, with how long to
/// wait. The key is looked up as `token` holds it, as Node looks it up: a header's
/// value comes trimmed (HTTP's own spacing), a key a route hands on as the
/// route read it.
pub async fn authenticate_telemetry_token(
    store: &dyn TelemetryKeyStore,
    headers: &HeaderMap,
    token: Option<&str>,
    surface: TelemetryIngestSurface,
) -> Result<TelemetryKeyPolicy, AuthRefusal> {
    let policy = check_telemetry_token(store, headers, token, surface).await?;

    // A key held to a ceiling, by its own or by its type, counts the request
    // against it; one over it is told how long to wait.
    if let Some(limit) = policy.effective_rpm_limit(surface) {
        let limiter = store.rate_limiter();
        if let Some(retry_after_seconds) = check_key_rate(limiter.as_ref(), &policy.id, limit).await
        {
            count_key_refusal(
                Some(refused_key(&policy)),
                surface,
                TelemetryIngestRefusalReason::KeyRequestsPerMinute,
            );
            return Err(AuthRefusal::rate_limited(retry_after_seconds));
        }
    }

    note_taken_key(&policy.id);
    Ok(policy)
}

/// [`authenticate_telemetry_token`] without counting the request against the key's ceiling: the
/// key read and refused as Node refuses it - missing or unknown, switched off, expired, of a type
/// that may not write here or sent from where it may not be - for a route that checks its
/// caller's key before it reads a byte of the body (`RequestBodyAfterAuthentication`), and then
/// authenticates again, counting, once it reads it.
///
/// Each refusal of a sender is counted in `telemetry.ingest.rejected.count` as Node counted it: a
/// missing or unknown key, or the reason its key was refused. A key store that could not be read
/// refuses nobody, and is not counted.
pub async fn check_telemetry_token(
    store: &dyn TelemetryKeyStore,
    headers: &HeaderMap,
    token: Option<&str>,
    surface: TelemetryIngestSurface,
) -> Result<TelemetryKeyPolicy, AuthRefusal> {
    let raw = token.unwrap_or("");
    if raw.is_empty() {
        count_unknown_key_refusal(surface, UnknownIngestionKeyRefusal::Missing);
        return Err(AuthRefusal::guard(
            StatusCode::UNAUTHORIZED,
            MISSING_INGESTION_TOKEN_MESSAGE,
        ));
    }

    let found = store.find_key_by_secret(raw).await.map_err(|err| {
        let billing = match err {
            IngestionKeyError::ProjectBlocked(_) => {
                Some(TelemetryIngestRefusalReason::ProjectBlocked)
            }
            IngestionKeyError::PaymentRequired(_) => {
                Some(TelemetryIngestRefusalReason::PaymentRequired)
            }
            IngestionKeyError::Unavailable(_) => None,
        };
        if let Some(reason) = billing {
            // Counted against the key the store refused, when it says which.
            let billed = store.refused_key_of(raw);
            let key = billed
                .as_ref()
                .map(|(project_id, ingestion_key_id)| RefusedKey {
                    project_id,
                    ingestion_key_id,
                });
            count_key_refusal(key, surface, reason);
        }
        AuthRefusal::thrown(&err)
    })?;
    let Some(policy) = found else {
        count_unknown_key_refusal(surface, UnknownIngestionKeyRefusal::Unknown);
        return Err(AuthRefusal::guard(
            StatusCode::UNAUTHORIZED,
            INVALID_INGESTION_TOKEN_MESSAGE,
        ));
    };

    // The refusal of the key, counted under its reason, and against it.
    let key = refused_key(&policy);
    let refused = |reason: TelemetryIngestRefusalReason, refusal: AuthRefusal| {
        count_key_refusal(Some(key), surface, reason);
        refusal
    };

    if !policy.enabled {
        return Err(refused(
            TelemetryIngestRefusalReason::KeyDisabled,
            not_authorized(DISABLED_INGESTION_KEY_MESSAGE.to_string()),
        ));
    }

    if policy.expired {
        return Err(refused(
            TelemetryIngestRefusalReason::KeyExpired,
            AuthRefusal::guard(StatusCode::UNAUTHORIZED, EXPIRED_INGESTION_KEY_MESSAGE),
        ));
    }

    // A key published with a page or an app is held to where it may write
    // and where it is sent from.
    match policy.key_type {
        KeyType::Server => {}
        KeyType::Browser => {
            if !surface.is_browser_allowed() {
                return Err(refused(
                    TelemetryIngestRefusalReason::BrowserKeyNotAllowedHere,
                    not_authorized(browser_key_surface_refusal_message(surface)),
                ));
            }
            let origin = resolve_telemetry_client_origin(headers, surface, true);
            if let Some(message) =
                browser_key_origin_refusal(origin.as_deref(), &policy.allowed_origins)
            {
                return Err(refused(
                    TelemetryIngestRefusalReason::OriginNotAllowed,
                    not_authorized(message),
                ));
            }
        }
        KeyType::Mobile => {
            if let Some(message) =
                mobile_key_refusal_message(headers, surface, policy.pinned_service_name.as_deref())
            {
                return Err(refused(
                    TelemetryIngestRefusalReason::MobileKeyNotAllowedHere,
                    not_authorized(message),
                ));
            }
        }
    }
    note_project(&policy.project_id);
    Ok(policy)
}

/// The key `policy` is, as a refusal is counted against it.
pub fn refused_key(policy: &TelemetryKeyPolicy) -> RefusedKey<'_> {
    RefusedKey {
        project_id: &policy.project_id,
        ingestion_key_id: &policy.id,
    }
}

/// Node's `NotAuthorizedException` refusal (422).
fn not_authorized(message: String) -> AuthRefusal {
    AuthRefusal::guard(StatusCode::UNPROCESSABLE_ENTITY, message)
}

/// The value of header `name`, trimmed, when it holds one.
fn header_token(headers: &HeaderMap, name: &str) -> Option<String> {
    header_str(headers, name)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// The key a request carries in `x-oneuptime-token` alone: where a route
/// hands on a key it read elsewhere only when that header holds none.
pub fn read_token_header(headers: &HeaderMap) -> Option<String> {
    header_token(headers, HEADER_ONEUPTIME_TOKEN)
}

/// The ingestion key a request carries, read as Node's `TelemetryIngest`
/// reads it: `x-oneuptime-token`, then `x-oneuptime-service-token`, then
/// `x-oneuptime-ingestion-key`.
pub fn read_oneuptime_token(headers: &HeaderMap) -> Option<String> {
    [
        HEADER_ONEUPTIME_TOKEN,
        HEADER_ONEUPTIME_SERVICE_TOKEN,
        HEADER_ONEUPTIME_INGESTION_KEY,
    ]
    .into_iter()
    .find_map(|name| header_token(headers, name))
}

/// The token of `Authorization: Bearer <token>`, the scheme written so and
/// the token as sent: what Node's source map and dSYM routes hand on
/// (`mapBearerTokenMiddleware`).
pub fn bearer_as_sent(headers: &HeaderMap) -> Option<String> {
    header_str(headers, "authorization")
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(ToString::to_string)
}

/// The key of a route that also takes it from elsewhere (`elsewhere`: a
/// Bearer token, a path), read as Node's route hands it on: into
/// `x-oneuptime-token` when that header holds none, so before the other two.
pub fn read_token_or(headers: &HeaderMap, elsewhere: Option<String>) -> Option<String> {
    read_token_header(headers)
        .or(elsewhere.filter(|key| !key.trim().is_empty()))
        .or_else(|| read_oneuptime_token(headers))
}

/// Authenticates a telemetry ingestion token for an HTTP handler, a refusal
/// answered as Node answers it ([`AuthRefusal::into_response`]).
pub async fn authenticate_http(
    store: &dyn TelemetryKeyStore,
    headers: &HeaderMap,
    token: Option<&str>,
    surface: TelemetryIngestSurface,
) -> Result<TelemetryKeyPolicy, Response> {
    authenticate_telemetry_token(store, headers, token, surface)
        .await
        .map_err(AuthRefusal::into_response)
}

tokio::task_local! {
    // The key the request being answered was taken with.
    static TAKEN_KEY: RefCell<Option<String>>;
}

/// Notes the key the request being answered was taken with, for [`stamp_key_use`].
fn note_taken_key(key_id: &str) {
    let _ = TAKEN_KEY.try_with(|taken| *taken.borrow_mut() = Some(key_id.to_string()));
}

/// The layer that records a key's use once its request is answered 2xx, as
/// Node's guard does (`TelemetryIngestionKeyLastUsed.stampWhenAccepted`),
/// without holding the answer for it.
pub async fn stamp_key_use(
    State(store): State<Arc<dyn TelemetryKeyStore>>,
    request: Request,
    next: Next,
) -> Response {
    let (response, taken) = TAKEN_KEY
        .scope(RefCell::new(None), async {
            let response = next.run(request).await;
            let taken = TAKEN_KEY.with(|taken| taken.borrow_mut().take());
            (response, taken)
        })
        .await;
    if let Some(key_id) = taken.filter(|_| response.status().is_success()) {
        ou_runtime::requests::spawn(async move { store.mark_key_used(&key_id).await });
    }
    response
}

/// Node's refusal while OneUptime catches up with `signal`
/// (`TelemetryIngestShedding`'s queue-full refusal, answered by
/// `sendTelemetryIngestionBudgetRefusal` on a surface that is not OTLP):
/// 429 with a Retry-After, and `{ error, message, resetsAt, retryAfterSeconds }`.
pub fn shed_refusal(signal: IngestSignal, retry_after_seconds: u64) -> Response {
    let retry_after_seconds = retry_after_seconds.max(1);
    shed_refusal_with_message(
        retry_after_seconds,
        shed_message(signal, retry_after_seconds),
    )
}

/// Queue-full 429 response with a custom refusal message (from [`QueueShedder`]).
pub fn shed_refusal_with_message(retry_after_seconds: u64, message: String) -> Response {
    let retry_after_seconds = retry_after_seconds.max(1);
    let resets_at = i64::try_from(retry_after_seconds)
        .ok()
        .and_then(chrono::TimeDelta::try_seconds)
        .and_then(|wait| Utc::now().checked_add_signed(wait))
        .unwrap_or(DateTime::<Utc>::MAX_UTC);
    let mut resp = (
        StatusCode::TOO_MANY_REQUESTS,
        Json(json!({
            "error": "queue-full",
            "message": message,
            "resetsAt": resets_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            "retryAfterSeconds": retry_after_seconds,
        })),
    )
        .into_response();
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(retry_after_seconds));
    resp
}

/// What Node's queue-full refusal says while OneUptime catches up with `signal`.
pub fn shed_message(signal: IngestSignal, retry_after_seconds: u64) -> String {
    format!(
        "OneUptime's telemetry queue is nearly full, so it is not taking {} for now. Retry in {} seconds.",
        signal.words(),
        retry_after_seconds.max(1)
    )
}

/// Refuses a request carrying `signal` while it is being shed ([`shed_refusal`]).
pub fn check_signal_shed_429(
    shedding: &SheddingController,
    signal: IngestSignal,
) -> Result<(), Response> {
    match shedding.shed_retry_after(signal) {
        Some(retry) => Err(shed_refusal(signal, retry)),
        None => Ok(()),
    }
}

/// Refuses a request the key `policy` sent carrying `signal` while either the manual
/// override or the live [`QueueShedder`] (Valkey memory / per-project `ou_jobs`
/// backlog) is shedding its project, counted against the key under the signal's own surface
/// ([`ShedRefusal::count`]).
pub fn check_project_signal_shed_429(
    shedding: &SheddingController,
    policy: &TelemetryKeyPolicy,
    signal: IngestSignal,
) -> Result<(), Response> {
    match shedding.check_shed_refusal(&policy.project_id, signal) {
        Some(shed) => {
            shed.count(refused_key(policy));
            Err(shed_refusal_with_message(
                shed.retry_after_seconds,
                shed.message,
            ))
        }
        None => Ok(()),
    }
}

/// Node's `TelemetryIngestionDisabled.middleware` answer (`200 {}`). Node gave it before a
/// route's metrics were mounted, so it is marked as not a request taken in
/// ([`IngestionSwitchedOff`]), and counted as one refused.
pub fn ingestion_disabled_ok_response() -> Response {
    count_switched_off();
    let mut response = (StatusCode::OK, Json(json!({}))).into_response();
    response.extensions_mut().insert(IngestionSwitchedOff);
    response
}

#[cfg(test)]
mod refusal_reason_tests {
    use super::CloudStreamRefusalReason;

    /// Node's `CLOUD_STREAM_REFUSAL_REASONS`: a stored refusal whose reason is not one of these
    /// is dropped when the summary is read, and the connection's page never says it.
    const NODE_REASONS: [&str; 9] = [
        "wrong-key",
        "turned-off",
        "not-allowed",
        "too-large",
        "malformed",
        "throttled",
        "wrong-token",
        "no-access",
        "unreachable",
    ];

    #[test]
    fn every_refusal_is_stored_in_nodes_words() {
        for reason in [
            CloudStreamRefusalReason::WrongKey,
            CloudStreamRefusalReason::TurnedOff,
            CloudStreamRefusalReason::NotAllowed,
            CloudStreamRefusalReason::Throttled,
            CloudStreamRefusalReason::TooLarge,
            CloudStreamRefusalReason::Malformed,
            CloudStreamRefusalReason::WrongToken,
        ] {
            assert!(NODE_REASONS.contains(&reason.as_str()), "{reason:?}");
            assert_eq!(
                serde_json::to_value(reason).ok(),
                Some(serde_json::Value::from(reason.as_str()))
            );
        }
    }
}
