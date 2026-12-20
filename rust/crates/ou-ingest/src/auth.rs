//! Shared authentication, shedding, deduplication, job-queue, and ClickHouse
//! buffer abstractions for `ou-ingest`.

use crate::aws_firehose_metrics::StreamedSeriesMemory;
use crate::dsym::{DsymStore, DsymStoreBackend, DsymUploadWorker, PgDsymStore};
use crate::secondary_stores::{
    DedupClaimOutcome, DedupNamespace, DedupStore, PgSecondaryFeedStore, SecondaryFeedStore,
    ValkeyDedupStore,
};
use crate::telemetry_writer::{
    WriterSheds, DEFAULT_WRITER_CONCURRENT_INSERTS, DEFAULT_WRITER_MAX_INFLIGHT_BYTES,
    DEFAULT_WRITER_MAX_INFLIGHT_REQUESTS,
};
use crate::wire::{
    ct_eq_bytes, header_str, json_error, json_error_with_retry_after, json_refusal, sha256_hex,
    UNEXPLAINED_SERVER_ERROR_MESSAGE,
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
use ou_db_ch::{ClickHouseError, IngestBuffer, WalRecord};
use ou_http_kit::is_shipped_secret_value;
use ou_jobs::{EnqueueJob, JobError, PgJobQueue};
use ou_runtime::ingest_metrics::IngestionSwitchedOff;
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, WrongClusterKeyLimit,
};
use ou_telemetry::auth::{
    browser_key_origin_refusal, browser_key_surface_refusal_message,
    effective_requests_per_minute_limit, mobile_key_refusal_message,
    resolve_telemetry_client_origin, BudgetSignal, InMemoryRpmLimiter, IngestionBudgetGate,
    QueueShedder, RpmRateLimiter, TelemetryIngestionKeyType, DISABLED_INGESTION_KEY_MESSAGE,
    EXPIRED_INGESTION_KEY_MESSAGE, HEADER_ONEUPTIME_INGESTION_KEY, HEADER_ONEUPTIME_SERVICE_TOKEN,
    HEADER_ONEUPTIME_TOKEN, INVALID_INGESTION_TOKEN_MESSAGE, MISSING_INGESTION_TOKEN_MESSAGE,
    RATE_LIMITED_INGESTION_KEY_MESSAGE,
};
pub use ou_telemetry::auth::{RefusalField, TelemetryIngestSurface};
use ou_telemetry::cloud_stream_readings::{CloudStreamReadingsStore, ValkeyStreamReadingsStore};
use ou_telemetry::ingest_refusals::{
    count_key_refusal, count_switched_off, count_unknown_key_refusal, queue_refusal_surface,
    TelemetryIngestRefusalReason, UnknownIngestionKeyRefusal,
};
pub use ou_telemetry::ingestion_keys::IngestionKeyError;
use ou_telemetry::ingestion_keys::{
    secret_digest, secret_digests_match, PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE,
    PROJECT_BLOCKED_MESSAGE,
};
use ou_telemetry::key_rate_limit::check_key_rate;
use ou_telemetry::key_refusals::RefusedKey;
use ou_telemetry::otlp_http::OtlpIngestService;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::sync::Semaphore;
use uuid::Uuid;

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
        tokio::spawn(async move { store.mark_key_used(&key_id).await });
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

// ============================================================================
// 2. Shedding, Inflight Gate & Deduplication Ledger
// ============================================================================

/// Telemetry signal category for load shedding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IngestSignal {
    /// Logs signal.
    Logs,
    /// Metrics signal.
    Metrics,
    /// Traces signal.
    Traces,
    /// Profiles signal.
    Profiles,
    /// Security events signal.
    SecurityEvents,
}

impl IngestSignal {
    /// What Node's refusals call the signal (`getTelemetryIngestionBudgetSignalWords`).
    pub fn words(self) -> &'static str {
        match self {
            Self::Logs => "logs",
            Self::Metrics => "metrics",
            Self::Traces => "traces",
            Self::Profiles => "profiles",
            Self::SecurityEvents => "security events",
        }
    }

    /// Converts to `ou_telemetry`'s [`BudgetSignal`] for live [`QueueShedder`] checks.
    pub fn to_budget_signal(self) -> BudgetSignal {
        match self {
            Self::Logs => BudgetSignal::Logs,
            Self::Metrics => BudgetSignal::Metrics,
            Self::Traces => BudgetSignal::Traces,
            Self::Profiles => BudgetSignal::Profiles,
            Self::SecurityEvents => BudgetSignal::SecurityEvents,
        }
    }
}

/// A request the telemetry queue refuses while it is shedding a signal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShedRefusal {
    /// The signal shed.
    pub signal: IngestSignal,
    /// How long the sender is told to wait.
    pub retry_after_seconds: u64,
    /// What the sender is told.
    pub message: String,
    /// Why, in Node's words: `queue-full` or `queue-backlogged`.
    pub reason: TelemetryIngestRefusalReason,
}

impl ShedRefusal {
    /// Counts the refusal of `key`, the key that sent it, under the surface of the signal it
    /// refused (`QUEUE_REFUSAL_SURFACE_FOR_SIGNAL`), whatever endpoint carried it.
    pub fn count(&self, key: RefusedKey<'_>) {
        count_key_refusal(
            Some(key),
            queue_refusal_surface(self.signal.to_budget_signal()),
            self.reason,
        );
    }
}

/// Controls per-signal load shedding and telemetry-writer inflight admission.
pub struct SheddingController {
    shed_signals: RwLock<HashMap<IngestSignal, u64>>,
    queue_shedder: RwLock<Option<Arc<dyn QueueShedder>>>,
    ingestion_disabled: AtomicBool,
    writer_max_inflight_requests: AtomicUsize,
    writer_max_inflight_bytes: AtomicU64,
    writer_inflight_requests: AtomicUsize,
    writer_inflight_bytes: AtomicU64,
    writer_forwarding_enabled: AtomicBool,
}

impl std::fmt::Debug for SheddingController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SheddingController")
            .field("shed_signals", &self.shed_signals)
            .field("has_queue_shedder", &self.queue_shedder.read().is_some())
            .field("ingestion_disabled", &self.ingestion_disabled)
            .field(
                "writer_max_inflight_requests",
                &self.writer_max_inflight_requests,
            )
            .field("writer_max_inflight_bytes", &self.writer_max_inflight_bytes)
            .field("writer_inflight_requests", &self.writer_inflight_requests)
            .field("writer_inflight_bytes", &self.writer_inflight_bytes)
            .field("writer_forwarding_enabled", &self.writer_forwarding_enabled)
            .finish()
    }
}

impl Default for SheddingController {
    fn default() -> Self {
        Self::new()
    }
}

impl SheddingController {
    /// Creates a `SheddingController` with generous defaults (no shedding active).
    pub fn new() -> Self {
        Self {
            shed_signals: RwLock::new(HashMap::new()),
            queue_shedder: RwLock::new(None),
            ingestion_disabled: AtomicBool::new(false),
            writer_max_inflight_requests: AtomicUsize::new(DEFAULT_WRITER_MAX_INFLIGHT_REQUESTS),
            writer_max_inflight_bytes: AtomicU64::new(DEFAULT_WRITER_MAX_INFLIGHT_BYTES),
            writer_inflight_requests: AtomicUsize::new(0),
            writer_inflight_bytes: AtomicU64::new(0),
            writer_forwarding_enabled: AtomicBool::new(false),
        }
    }

    /// Attaches a live [`QueueShedder`] (such as `ValkeyQueueShedder`) to drive
    /// per-project and Valkey-memory load shedding across all compatible & secondary routes.
    pub fn set_queue_shedder(&self, shedder: Option<Arc<dyn QueueShedder>>) {
        *self.queue_shedder.write() = shedder;
    }

    /// Builder variant of [`Self::set_queue_shedder`].
    pub fn with_queue_shedder(self, shedder: Arc<dyn QueueShedder>) -> Self {
        self.set_queue_shedder(Some(shedder));
        self
    }

    /// Sets global `DISABLE_TELEMETRY_INGESTION` flag.
    pub fn set_ingestion_disabled(&self, disabled: bool) {
        self.ingestion_disabled.store(disabled, Ordering::SeqCst);
    }

    /// Returns whether telemetry ingestion is globally disabled.
    pub fn is_ingestion_disabled(&self) -> bool {
        self.ingestion_disabled.load(Ordering::SeqCst)
    }

    /// Enables or clears load shedding for `signal` with a `Retry-After` duration.
    pub fn set_shed(&self, signal: IngestSignal, retry_after_secs: Option<u64>) {
        let mut guard = self.shed_signals.write();
        match retry_after_secs {
            Some(secs) => {
                guard.insert(signal, secs.max(1));
            }
            None => {
                guard.remove(&signal);
            }
        }
    }

    /// Returns `Some(retry_after_secs)` if `signal` is currently shedding load via manual override.
    pub fn shed_retry_after(&self, signal: IngestSignal) -> Option<u64> {
        self.shed_signals.read().get(&signal).copied()
    }

    /// Checks both manual per-signal shedding and the live [`QueueShedder`] for
    /// `(project_id, signal)`, returning `Some((retry_after_seconds, message))` when shed.
    pub fn check_shed_for(&self, project_id: &str, signal: IngestSignal) -> Option<(u64, String)> {
        self.check_shed_refusal(project_id, signal)
            .map(|shed| (shed.retry_after_seconds, shed.message))
    }

    /// [`Self::check_shed_for`], with the reason the queue refuses for: the manual override
    /// says the queue is nearly full, the live shedder which of its limits refused.
    pub fn check_shed_refusal(
        &self,
        project_id: &str,
        signal: IngestSignal,
    ) -> Option<ShedRefusal> {
        if let Some(retry) = self.shed_retry_after(signal) {
            let secs = retry.max(1);
            return Some(ShedRefusal {
                signal,
                retry_after_seconds: secs,
                message: shed_message(signal, secs),
                reason: TelemetryIngestRefusalReason::QueueFull,
            });
        }
        let shedder = self.queue_shedder.read().clone()?;
        let refusal = shedder.check_shed(project_id, signal.to_budget_signal())?;
        Some(ShedRefusal {
            signal,
            retry_after_seconds: refusal.retry_after_seconds.unwrap_or(30).max(1),
            reason: TelemetryIngestRefusalReason::of_budget(&refusal),
            message: refusal.message,
        })
    }

    /// Configures telemetry-writer inflight caps.
    pub fn set_writer_limits(&self, max_requests: usize, max_bytes: u64) {
        self.writer_max_inflight_requests
            .store(max_requests, Ordering::SeqCst);
        self.writer_max_inflight_bytes
            .store(max_bytes, Ordering::SeqCst);
    }

    /// Configures whether this pod forwards inserts (refusing `/telemetry-writer/insert`).
    pub fn set_writer_forwarding_enabled(&self, enabled: bool) {
        self.writer_forwarding_enabled
            .store(enabled, Ordering::SeqCst);
    }

    /// Returns true if writer forwarding is enabled on this pod.
    pub fn is_writer_forwarding_enabled(&self) -> bool {
        self.writer_forwarding_enabled.load(Ordering::SeqCst)
    }

    /// The posts the telemetry writer holds now (`InflightGate.inflight`).
    pub fn writer_inflight_requests(&self) -> usize {
        self.writer_inflight_requests.load(Ordering::SeqCst)
    }

    /// The bytes it holds now, as estimated when each was let in (`inflightBytes`).
    pub fn writer_inflight_bytes(&self) -> u64 {
        self.writer_inflight_bytes.load(Ordering::SeqCst)
    }

    /// Attempts to acquire a telemetry-writer inflight slot for `estimated_bytes`
    /// (`InflightGate.tryAcquire`): a post larger than the byte cap is let in when it is
    /// the only one, as it would never be otherwise.
    pub fn try_acquire_writer(&self, estimated_bytes: u64) -> Option<WriterAdmissionGuard<'_>> {
        let max_req = self.writer_max_inflight_requests.load(Ordering::SeqCst);
        let max_bytes = self.writer_max_inflight_bytes.load(Ordering::SeqCst);
        let cur_req = self.writer_inflight_requests.fetch_add(1, Ordering::SeqCst);
        let cur_bytes = self
            .writer_inflight_bytes
            .fetch_add(estimated_bytes, Ordering::SeqCst);
        let is_past_bytes = cur_bytes > 0 && cur_bytes.saturating_add(estimated_bytes) > max_bytes;
        if cur_req >= max_req || is_past_bytes {
            self.writer_inflight_requests.fetch_sub(1, Ordering::SeqCst);
            self.writer_inflight_bytes
                .fetch_sub(estimated_bytes, Ordering::SeqCst);
            return None;
        }
        Some(WriterAdmissionGuard {
            controller: self,
            estimated_bytes,
        })
    }
}

/// RAII release guard for an acquired telemetry-writer inflight slot.
#[derive(Debug)]
pub struct WriterAdmissionGuard<'a> {
    controller: &'a SheddingController,
    estimated_bytes: u64,
}

impl Drop for WriterAdmissionGuard<'_> {
    fn drop(&mut self) {
        self.controller
            .writer_inflight_requests
            .fetch_sub(1, Ordering::SeqCst);
        self.controller
            .writer_inflight_bytes
            .fetch_sub(self.estimated_bytes, Ordering::SeqCst);
    }
}

/// Bounded in-memory deduplication ledger with TTL expiry.
#[derive(Debug)]
pub struct DeduplicationLedger {
    entries: Mutex<HashMap<String, Instant>>,
    ttl: Duration,
    max_entries: usize,
}

impl DeduplicationLedger {
    /// Creates a deduplication ledger with given TTL and entry ceiling.
    pub fn new(ttl: Duration, max_entries: usize) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            ttl,
            max_entries: max_entries.max(16),
        }
    }

    /// Atomically claims `key`. Returns `true` if newly claimed, `false` if duplicate.
    pub fn claim(&self, key: &str) -> bool {
        let now = Instant::now();
        let mut guard = self.entries.lock();
        if guard.len() >= self.max_entries {
            guard.retain(|_, exp| *exp > now);
            if guard.len() >= self.max_entries {
                guard.clear();
            }
        }
        if let Some(exp) = guard.get(key) {
            if *exp > now {
                return false;
            }
        }
        guard.insert(key.to_string(), now + self.ttl);
        true
    }

    /// Releases a claimed key (e.g. if downstream enqueue failed).
    pub fn release(&self, key: &str) {
        self.entries.lock().remove(key);
    }
}

// ============================================================================
// 3. Pluggable JobEnqueuer Trait (ou-jobs Postgres adapter + In-Memory Store)
// ============================================================================

/// Error returned when enqueuing an ingest job fails.
#[derive(Debug, Error)]
pub enum JobEnqueueError {
    /// Queue backend unavailable.
    #[error("job queue unavailable: {0}")]
    Unavailable(String),
}

impl From<JobError> for JobEnqueueError {
    fn from(err: JobError) -> Self {
        Self::Unavailable(err.to_string())
    }
}

/// Every `ou-jobs` queue the ingest routes put jobs on: the work Node queues
/// on its MonitorIngest queue, whose backlog the ingest's
/// `/metrics/queue-size` answers. The Worker, Workflow and other queues are
/// another tier's, counted by its own endpoint, as Node counts them.
pub const INGEST_JOB_QUEUES: [&str; 23] = [
    "MonitorIngest",
    "probe-offline-report",
    "probe-snmp-trap",
    "probe-monitor-test",
    "probe-network-device-poll",
    "probe-network-device-poll-batch",
    "probe-network-device-diagnostic",
    "probe-discovery-scan",
    "probe-packet-capture-capability",
    "probe-packet-capture",
    "probe-openstack-checks",
    "probe-data-security",
    "probe-data-observability",
    "probe-host-collection",
    "probe-host-test",
    "probe-vmware-collection",
    "probe-vmware-test",
    "probe-xcp-ng-collection",
    "probe-xcp-ng-test",
    "probe-storage-array-collection",
    "probe-storage-array-test",
    "probe-openstack-collection",
    "probe-openstack-test",
];

/// Pluggable job enqueuer for probe, server-monitor, incoming-request, and async ingest jobs.
#[async_trait]
pub trait JobEnqueuer: Send + Sync + std::fmt::Debug {
    /// Enqueues a durable background job, returning `Ok(Some(id))` on insert
    /// or `Ok(None)` if deduplicated by `idempotency_key`.
    async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, JobEnqueueError>;
    /// The jobs on [`INGEST_JOB_QUEUES`] still waiting for a worker, as
    /// Node's `Queue.getQueueBacklogSize` counts them for the autoscaler:
    /// waiting and delayed (a retry waiting out its backoff), never one a
    /// worker holds, which is capacity being served rather than demand.
    async fn backlog_size(&self) -> Result<u64, JobEnqueueError>;
}

/// Direct `ou-jobs` PostgreSQL adapter implementing `JobEnqueuer`.
#[derive(Debug, Clone)]
pub struct PgJobEnqueuer {
    pool: PgPool,
    queue: PgJobQueue,
}

impl PgJobEnqueuer {
    /// Enqueues on, and counts the backlog of, the `ou_jobs` table `pool` holds.
    pub fn new(pool: PgPool) -> Self {
        Self {
            queue: PgJobQueue::new(pool.clone()),
            pool,
        }
    }
}

#[async_trait]
impl JobEnqueuer for PgJobEnqueuer {
    async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, JobEnqueueError> {
        Ok(self.queue.enqueue(job).await?)
    }

    async fn backlog_size(&self) -> Result<u64, JobEnqueueError> {
        // `queued` is waiting or delayed; `running` is a worker's. `ou_jobs`
        // keeps no scheduler placeholders, which Node takes off its count.
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "ou_jobs"
               WHERE "status" = 'queued' AND "queue" = ANY($1)"#,
        )
        .bind(&INGEST_JOB_QUEUES[..])
        .fetch_one(&self.pool)
        .await
        .map_err(JobError::from)?;
        Ok(u64::try_from(count).unwrap_or(0))
    }
}

/// Thread-safe in-memory `JobEnqueuer` for unit/integration tests and single-node fallback.
#[derive(Debug, Default)]
pub struct MemoryJobEnqueuer {
    jobs: Mutex<Vec<EnqueueJob>>,
    active_idem_keys: Mutex<HashSet<(String, String)>>,
    next_id: AtomicU64,
    fail_enqueue: AtomicBool,
}

impl MemoryJobEnqueuer {
    /// Creates an empty in-memory job queue.
    pub fn new() -> Self {
        Self {
            jobs: Mutex::new(Vec::new()),
            active_idem_keys: Mutex::new(HashSet::new()),
            next_id: AtomicU64::new(1),
            fail_enqueue: AtomicBool::new(false),
        }
    }

    /// Forces subsequent `enqueue` calls to return `JobEnqueueError::Unavailable`.
    pub fn set_fail_enqueue(&self, fail: bool) {
        self.fail_enqueue.store(fail, Ordering::SeqCst);
    }

    /// Returns a snapshot of all enqueued jobs in FIFO order.
    pub fn snapshot(&self) -> Vec<EnqueueJob> {
        self.jobs.lock().clone()
    }

    /// Clears stored jobs and active idempotency keys.
    pub fn clear(&self) {
        self.jobs.lock().clear();
        self.active_idem_keys.lock().clear();
    }
}

#[async_trait]
impl JobEnqueuer for MemoryJobEnqueuer {
    async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, JobEnqueueError> {
        if self.fail_enqueue.load(Ordering::SeqCst) {
            return Err(JobEnqueueError::Unavailable(
                "simulated queue outage".to_string(),
            ));
        }
        if let Some(ref idem) = job.idempotency_key {
            let mut keys = self.active_idem_keys.lock();
            if !keys.insert((job.queue.clone(), idem.clone())) {
                return Ok(None);
            }
        }
        if let Some(ref wkey) = job.waiting_dedup_key {
            let mut jobs = self.jobs.lock();
            if let Some(existing) = jobs.iter_mut().find(|j| {
                j.queue == job.queue && j.waiting_dedup_key.as_deref() == Some(wkey.as_str())
            }) {
                existing.payload = job.payload.clone();
                existing.priority = existing.priority.max(job.priority);
                existing.delay = existing.delay.min(job.delay);
                return Ok(Some(0));
            }
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst) as i64;
        self.jobs.lock().push(job.clone());
        Ok(Some(id))
    }

    /// Every job held waits, as none is ever claimed: those on the ingest
    /// queues are the backlog, as `PgJobEnqueuer` counts it.
    async fn backlog_size(&self) -> Result<u64, JobEnqueueError> {
        let jobs = self.jobs.lock();
        let waiting = jobs
            .iter()
            .filter(|job| INGEST_JOB_QUEUES.contains(&job.queue.as_str()));
        Ok(waiting.count() as u64)
    }
}

// ============================================================================
// 4. In-Memory ClickHouse IngestBuffer (for tests & lightweight setups)
// ============================================================================

/// Thread-safe in-memory implementation of `ou_db_ch::IngestBuffer`.
#[derive(Debug, Default)]
pub struct MemoryIngestBuffer {
    records: Mutex<Vec<WalRecord>>,
    total_bytes: AtomicU64,
    backpressure_status: Mutex<Option<u16>>,
}

impl MemoryIngestBuffer {
    /// Creates an empty `MemoryIngestBuffer`.
    pub fn new() -> Self {
        Self::default()
    }

    /// Forces `append` to return `ClickHouseError::Backpressure` with `status`.
    pub fn set_backpressure(&self, status: Option<u16>) {
        *self.backpressure_status.lock() = status;
    }

    /// Returns all records appended to `table`, parsed as JSON rows.
    pub fn rows_for_table(&self, table: &str) -> Vec<serde_json::Value> {
        let guard = self.records.lock();
        let mut out = Vec::new();
        for rec in guard.iter().filter(|r| r.table == table) {
            if let Ok(text) = std::str::from_utf8(&rec.payload) {
                for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(line) {
                        out.push(val);
                    }
                }
            }
        }
        out
    }

    /// Clears all buffered records.
    pub fn clear(&self) {
        self.records.lock().clear();
        self.total_bytes.store(0, Ordering::SeqCst);
    }
}

#[async_trait]
impl IngestBuffer for MemoryIngestBuffer {
    async fn append(&self, record: &WalRecord) -> Result<(), ClickHouseError> {
        if let Some(status_code) = *self.backpressure_status.lock() {
            return Err(ClickHouseError::Backpressure {
                status_code,
                used_bytes: self.total_bytes.load(Ordering::SeqCst),
                incoming_bytes: record.payload.len() as u64,
                max_bytes: 0,
            });
        }
        let len = record.payload.len() as u64;
        self.records.lock().push(record.clone());
        self.total_bytes.fetch_add(len, Ordering::SeqCst);
        Ok(())
    }

    async fn read_pending(&self) -> Result<Vec<WalRecord>, ClickHouseError> {
        Ok(self.records.lock().clone())
    }

    fn buffered_bytes(&self) -> u64 {
        self.total_bytes.load(Ordering::SeqCst)
    }
}

/// Shared runtime state injected across `ou-ingest` telemetry routers.
#[derive(Clone)]
pub struct TelemetryState {
    /// Telemetry key & cloud stream store.
    pub key_store: Arc<dyn TelemetryKeyStore>,
    /// ClickHouse ingest buffer (`LocalDiskWal` or `MemoryIngestBuffer`).
    pub ingest_buffer: Arc<dyn IngestBuffer>,
    /// Durable job queue (`PgJobEnqueuer` or `MemoryJobEnqueuer`).
    pub job_enqueuer: Arc<dyn JobEnqueuer>,
    /// Shedding & telemetry-writer inflight controller.
    pub shedding: Arc<SheddingController>,
    /// GCP OIDC JWT verifier hook.
    pub gcp_oidc: Arc<dyn GcpOidcVerifier>,
    /// AWS Firehose `X-Amz-Firehose-Request-Id` deduplication ledger.
    pub firehose_dedup: Arc<DeduplicationLedger>,
    /// GCP Pub/Sub `messageId` deduplication ledger.
    pub pubsub_dedup: Arc<DeduplicationLedger>,
    /// Optional OpenLineage / dbt / Android session store for inspection.
    pub side_effects: Arc<Mutex<Vec<SideEffectRecord>>>,
    /// The dSYMs each project uploaded, by binary UUID (in-memory fallback / tests).
    pub dsyms: Arc<DsymStore>,
    /// Optional production dSYM backend (e.g. [`PgDsymStore`]); overrides `dsyms` when set.
    pub dsym_store: Option<Arc<dyn DsymStoreBackend>>,
    /// Serialized off-loop worker bounding concurrent dSYM uploads (429 + Retry-After).
    pub dsym_worker: Arc<DsymUploadWorker>,
    /// Optional distributed deduplication store (e.g. [`ValkeyDedupStore`]); overrides in-memory ledgers when set.
    pub distributed_dedup: Option<Arc<dyn DedupStore>>,
    /// Optional production specialized-feed store (e.g. [`PgSecondaryFeedStore`]); overrides `side_effects` when set.
    pub feed_store: Option<Arc<dyn SecondaryFeedStore>>,
    /// Optional Vercel Marketplace integration client secret (`VERCEL_MARKETPLACE_CLIENT_SECRET`).
    pub vercel_marketplace_client_secret: Option<String>,
    /// Optional unified OTLP ingest service (`ou-telemetry`): when wired in production,
    /// compatible & secondary protocols run through the full OTLP pipeline (service resolution,
    /// retention, special log parsers, span repairs, drop filters, fail-closed scrub rules,
    /// pipelines, exception extraction, entity correlation, and WAL).
    pub otlp_service: Option<Arc<OtlpIngestService>>,
    /// Optional project/key telemetry ingestion budget gate (daily/rate byte limits).
    pub budget_gate: Option<Arc<dyn IngestionBudgetGate>>,
    /// Optional PostgreSQL pool (populated by `TelemetryState::postgres`) for resolving
    /// clusters/services on non-OTLP tables (`KubernetesCostAllocationV1`, `ChangeEventV1`, etc.).
    pub pg_pool: Option<PgPool>,
    /// The most files one multipart dSYM upload may carry
    /// (`SOURCE_MAP_MAX_FILES_PER_REQUEST`, default and most 50).
    pub upload_max_files_per_request: usize,
    /// The posts the telemetry writers refused as they were full, for KEDA.
    pub writer_sheds: WriterSheds,
    /// The turns of the posts a telemetry writer inserts at once
    /// (`TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS`, default 4).
    pub writer_insert_turns: Arc<Semaphore>,
    /// What a request that names one of the project's connections hands its alerts to: the
    /// app's security connections (`PushedConnectionAlerts`). `None` keeps them as the project's
    /// events.
    pub pushed_alerts: Option<Arc<dyn crate::pushed_alerts::PushedConnectionAlerts>>,
    /// Per-process memory of each connection's resources' fewest streamed AWS dimensions
    /// (`StreamedSeriesMemory`, 1h TTL, 20,000 entries).
    pub aws_stream_series_memory: Arc<Mutex<StreamedSeriesMemory>>,
    /// Optional Valkey/in-memory store for AWS metric stream reading minutes
    /// (`CloudStreamReadings`).
    pub stream_readings: Option<Arc<dyn CloudStreamReadingsStore>>,
}

impl std::fmt::Debug for TelemetryState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryState")
            .field("buffered_bytes", &self.ingest_buffer.buffered_bytes())
            .field("shedding", &self.shedding)
            .finish()
    }
}

/// Recorded side-effect event from specialized feeds (OpenLineage, dbt, Fivetran, Airbyte, Android).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SideEffectRecord {
    /// Feed name (e.g. `"openlineage"`, `"dbt"`, `"fivetran"`, `"airbyte"`, `"android-log-sessions"`).
    pub kind: String,
    /// Project ID.
    pub project_id: String,
    /// Timestamp recorded.
    pub recorded_at: DateTime<Utc>,
    /// Structured summary payload.
    pub payload: serde_json::Value,
}

impl TelemetryState {
    /// Constructs a `TelemetryState` backed by in-memory stores for tests or local dev.
    pub fn in_memory() -> (
        Self,
        Arc<InMemoryTelemetryKeyStore>,
        Arc<MemoryIngestBuffer>,
        Arc<MemoryJobEnqueuer>,
        Arc<BasicJwtOidcVerifier>,
    ) {
        let key_store = Arc::new(InMemoryTelemetryKeyStore::new());
        let buffer = Arc::new(MemoryIngestBuffer::new());
        let enqueuer = Arc::new(MemoryJobEnqueuer::new());
        let oidc = Arc::new(BasicJwtOidcVerifier::new());
        let state = Self {
            key_store: key_store.clone(),
            ingest_buffer: buffer.clone(),
            job_enqueuer: enqueuer.clone(),
            shedding: Arc::new(SheddingController::new()),
            gcp_oidc: oidc.clone(),
            firehose_dedup: Arc::new(DeduplicationLedger::new(Duration::from_secs(3600), 10_000)),
            pubsub_dedup: Arc::new(DeduplicationLedger::new(Duration::from_secs(3600), 10_000)),
            side_effects: Arc::new(Mutex::new(Vec::new())),
            dsyms: Arc::new(DsymStore::new()),
            dsym_store: None,
            dsym_worker: Arc::new(DsymUploadWorker::new()),
            distributed_dedup: None,
            feed_store: None,
            vercel_marketplace_client_secret: None,
            otlp_service: None,
            budget_gate: None,
            pg_pool: None,
            upload_max_files_per_request: crate::source_maps::DEFAULT_MAX_FILES_PER_REQUEST,
            writer_sheds: WriterSheds::default(),
            writer_insert_turns: Arc::new(Semaphore::new(DEFAULT_WRITER_CONCURRENT_INSERTS)),
            pushed_alerts: None,
            aws_stream_series_memory: Arc::new(Mutex::new(StreamedSeriesMemory::new())),
            stream_readings: None,
        };
        (state, key_store, buffer, enqueuer, oidc)
    }

    /// Constructs a `TelemetryState` backed by PostgreSQL (`PgJobEnqueuer`,
    /// `PgDsymStore`, `PgSecondaryFeedStore`) and optional Valkey
    /// (`ValkeyDedupStore`, `ValkeyStreamReadingsStore`), falling back to local
    /// in-memory dedup/stream ledgers when Valkey is unconfigured.
    pub fn postgres(
        key_store: Arc<dyn TelemetryKeyStore>,
        ingest_buffer: Arc<dyn IngestBuffer>,
        pool: PgPool,
        valkey: Option<fred::prelude::Client>,
        gcp_oidc: Arc<dyn GcpOidcVerifier>,
        shedding: Arc<SheddingController>,
    ) -> Self {
        let distributed_dedup: Option<Arc<dyn DedupStore>> = valkey
            .as_ref()
            .map(|c| Arc::new(ValkeyDedupStore::new(c.clone())) as Arc<dyn DedupStore>);
        let stream_readings: Option<Arc<dyn CloudStreamReadingsStore>> = valkey.as_ref().map(|c| {
            Arc::new(ValkeyStreamReadingsStore::new(c.clone())) as Arc<dyn CloudStreamReadingsStore>
        });
        let dsym_store: Arc<dyn DsymStoreBackend> = Arc::new(PgDsymStore::new(pool.clone()));
        let feed_store: Arc<dyn SecondaryFeedStore> =
            Arc::new(PgSecondaryFeedStore::new(pool.clone()));
        let job_enqueuer: Arc<dyn JobEnqueuer> = Arc::new(PgJobEnqueuer::new(pool.clone()));
        Self {
            key_store,
            ingest_buffer,
            job_enqueuer,
            shedding,
            gcp_oidc,
            firehose_dedup: Arc::new(DeduplicationLedger::new(Duration::from_secs(3600), 10_000)),
            pubsub_dedup: Arc::new(DeduplicationLedger::new(Duration::from_secs(3600), 10_000)),
            side_effects: Arc::new(Mutex::new(Vec::new())),
            dsyms: Arc::new(DsymStore::new()),
            dsym_store: Some(dsym_store),
            dsym_worker: Arc::new(DsymUploadWorker::new()),
            distributed_dedup,
            feed_store: Some(feed_store),
            vercel_marketplace_client_secret: None,
            otlp_service: None,
            budget_gate: None,
            pg_pool: Some(pool),
            upload_max_files_per_request: crate::source_maps::DEFAULT_MAX_FILES_PER_REQUEST,
            writer_sheds: WriterSheds::default(),
            writer_insert_turns: Arc::new(Semaphore::new(DEFAULT_WRITER_CONCURRENT_INSERTS)),
            pushed_alerts: None,
            aws_stream_series_memory: Arc::new(Mutex::new(StreamedSeriesMemory::new())),
            stream_readings,
        }
    }

    /// Attaches a [`CloudStreamReadingsStore`] (used by tests to inspect or inject AWS streamed
    /// readings).
    pub fn with_stream_readings(mut self, store: Arc<dyn CloudStreamReadingsStore>) -> Self {
        self.stream_readings = Some(store);
        self
    }

    /// Hands each data pipeline the PostgreSQL specialized-feed store records for the first
    /// time to `first_seen` - the project's data pipeline owner rules, in production.
    pub fn with_data_pipeline_first_seen(
        mut self,
        first_seen: Arc<dyn crate::secondary_stores::DataPipelineFirstSeen>,
    ) -> Self {
        if let Some(pool) = self.pg_pool.clone() {
            self.feed_store = Some(Arc::new(
                PgSecondaryFeedStore::new(pool).with_data_pipeline_first_seen(first_seen),
            ));
        }
        self
    }

    /// Hands the alerts of a request that names one of the project's connections to
    /// `pushed_alerts`: the app's security connections, in production.
    pub fn with_pushed_connection_alerts(
        mut self,
        pushed_alerts: Arc<dyn crate::pushed_alerts::PushedConnectionAlerts>,
    ) -> Self {
        self.pushed_alerts = Some(pushed_alerts);
        self
    }

    /// Wires the production [`OtlpIngestService`] so every compatible and secondary
    /// protocol executes project drop filters, fail-closed scrub rules, pipelines,
    /// service resolution, retention config, exception extraction, and WAL durability.
    pub fn with_otlp_service(mut self, service: Arc<OtlpIngestService>) -> Self {
        self.otlp_service = Some(service);
        self
    }

    /// Wires an [`IngestionBudgetGate`] to enforce per-project and per-key byte budgets
    /// on compatible and secondary ingest surfaces.
    pub fn with_budget_gate(mut self, gate: Arc<dyn IngestionBudgetGate>) -> Self {
        self.budget_gate = Some(gate);
        self
    }

    /// Configures `VERCEL_MARKETPLACE_CLIENT_SECRET` used to verify Vercel Marketplace log drain signatures.
    pub fn with_vercel_marketplace_client_secret(mut self, secret: Option<String>) -> Self {
        self.vercel_marketplace_client_secret = secret
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        self
    }

    /// Holds a multipart dSYM upload to `max_files` files
    /// (`SOURCE_MAP_MAX_FILES_PER_REQUEST`).
    pub fn with_upload_max_files_per_request(mut self, max_files: usize) -> Self {
        self.upload_max_files_per_request = max_files.max(1);
        self
    }

    /// Counts the posts this telemetry writer refuses in `sheds`, the whole tier's.
    pub fn with_writer_sheds(mut self, sheds: WriterSheds) -> Self {
        self.writer_sheds = sheds;
        self
    }

    /// Has this telemetry writer insert at most `inserts` posts at once
    /// (`TELEMETRY_FANIN_MAX_CONCURRENT_INSERTS`).
    pub fn with_writer_concurrent_inserts(mut self, inserts: usize) -> Self {
        self.writer_insert_turns = Arc::new(Semaphore::new(inserts.max(1)));
        self
    }

    /// Claims a deduplication key using `distributed_dedup` (Valkey) when configured,
    /// falling back to the per-feed in-memory [`DeduplicationLedger`] otherwise.
    pub async fn claim_dedup(&self, namespace: DedupNamespace, key: &str) -> DedupClaimOutcome {
        if let Some(ref store) = self.distributed_dedup {
            return store.claim(namespace, key, namespace.default_ttl()).await;
        }
        let ledger = match namespace {
            DedupNamespace::Firehose => &self.firehose_dedup,
            DedupNamespace::PubSub => &self.pubsub_dedup,
        };
        if ledger.claim(key) {
            DedupClaimOutcome::Claimed
        } else {
            DedupClaimOutcome::Duplicate
        }
    }

    /// Releases a claimed deduplication key in `distributed_dedup` (Valkey) or the
    /// in-memory fallback ledger.
    pub async fn release_dedup(&self, namespace: DedupNamespace, key: &str) {
        if let Some(ref store) = self.distributed_dedup {
            store.release(namespace, key).await;
            return;
        }
        let ledger = match namespace {
            DedupNamespace::Firehose => &self.firehose_dedup,
            DedupNamespace::PubSub => &self.pubsub_dedup,
        };
        ledger.release(key);
    }

    /// Records a specialized-feed side effect (in-memory fallback / tests).
    pub fn record_side_effect(
        &self,
        kind: impl Into<String>,
        project_id: impl Into<String>,
        payload: serde_json::Value,
    ) {
        self.side_effects.lock().push(SideEffectRecord {
            kind: kind.into(),
            project_id: project_id.into(),
            recorded_at: Utc::now(),
            payload,
        });
    }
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
