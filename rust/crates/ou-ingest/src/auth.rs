//! Shared authentication, shedding, deduplication, job-queue, and ClickHouse
//! buffer abstractions for `ou-ingest`.

use crate::dsym::{DsymStore, DsymStoreBackend, DsymUploadWorker, PgDsymStore};
use crate::secondary_stores::{
    AnalyticsAppStore, DedupClaimOutcome, DedupNamespace, DedupStore, PgAnalyticsAppStore,
    PgSecondaryFeedStore, SecondaryFeedStore, ValkeyDedupStore,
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
use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_ch::{ClickHouseError, IngestBuffer, WalRecord};
use ou_http_kit::is_shipped_secret_value;
use ou_jobs::{EnqueueJob, JobError, PgJobQueue};
use ou_telemetry::auth::{
    browser_key_origin_refusal, browser_key_surface_refusal_message,
    effective_requests_per_minute_limit, mobile_key_refusal_message,
    resolve_telemetry_client_origin, InMemoryRpmLimiter, RpmRateLimiter, TelemetryIngestionKeyType,
    DISABLED_INGESTION_KEY_MESSAGE, EXPIRED_INGESTION_KEY_MESSAGE, HEADER_ONEUPTIME_INGESTION_KEY,
    HEADER_ONEUPTIME_SERVICE_TOKEN, HEADER_ONEUPTIME_TOKEN, INVALID_INGESTION_TOKEN_MESSAGE,
    MISSING_INGESTION_TOKEN_MESSAGE, RATE_LIMITED_INGESTION_KEY_MESSAGE,
};
pub use ou_telemetry::auth::{RefusalField, TelemetryIngestSurface};
pub use ou_telemetry::ingestion_keys::IngestionKeyError;
use ou_telemetry::ingestion_keys::{
    secret_digest, secret_digests_match, PAY_AS_YOU_GO_PAYMENT_REQUIRED_MESSAGE,
    PROJECT_BLOCKED_MESSAGE,
};
use ou_telemetry::key_rate_limit::check_key_rate;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::PgPool;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;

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

/// Outcome of verifying a GCP Pub/Sub OIDC bearer JWT.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OidcClaims {
    /// Token `aud` claim (stream key).
    pub audience: String,
    /// Token `email` claim (push service account).
    pub email: String,
}

/// Pluggable GCP OIDC JWT verifier hook (verified against Google JWKS in production,
/// injectable in tests).
#[async_trait]
pub trait GcpOidcVerifier: Send + Sync + std::fmt::Debug {
    /// Verifies the bearer JWT and returns its validated claims.
    async fn verify(&self, token: &str) -> Result<OidcClaims, String>;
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
    /// Node's admission of a project that sends without a key (a device, a
    /// cloud stream, each MQTT publish): blocked, then pay-as-you-go.
    async fn admit_project(&self, project_id: &str) -> Result<(), IngestionKeyError>;
    /// Records that a request with the key `key_id` was taken (`lastUsedAt`).
    async fn mark_key_used(&self, key_id: &str);
    /// Records that the device of credential `credential_id` connected
    /// (`IoTDeviceCredentialService.markConnected`).
    async fn mark_device_connected(&self, credential_id: &str);
    /// Verifies the internal cluster key header value.
    fn verify_cluster_key(&self, presented: &str) -> bool;
    /// What counts each key's requests against its per-minute ceiling
    /// (`TelemetryIngestionKeyRateLimiter`).
    fn rate_limiter(&self) -> Arc<dyn RpmRateLimiter>;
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
    blocked_projects: RwLock<HashSet<String>>,
    unpaid_projects: RwLock<HashSet<String>>,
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
        *self.cluster_key.write() = Some(key.into());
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

    async fn admit_project(&self, project_id: &str) -> Result<(), IngestionKeyError> {
        self.admit(project_id)
    }

    async fn mark_key_used(&self, key_id: &str) {
        self.used_keys.lock().push(key_id.to_string());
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
    let raw = token.unwrap_or("");
    if raw.is_empty() {
        return Err(AuthRefusal::guard(
            StatusCode::UNAUTHORIZED,
            MISSING_INGESTION_TOKEN_MESSAGE,
        ));
    }

    let found = store
        .find_key_by_secret(raw)
        .await
        .map_err(|err| AuthRefusal::thrown(&err))?;
    let Some(policy) = found else {
        return Err(AuthRefusal::guard(
            StatusCode::UNAUTHORIZED,
            INVALID_INGESTION_TOKEN_MESSAGE,
        ));
    };

    if !policy.enabled {
        return Err(not_authorized(DISABLED_INGESTION_KEY_MESSAGE.to_string()));
    }

    if policy.expired {
        return Err(AuthRefusal::guard(
            StatusCode::UNAUTHORIZED,
            EXPIRED_INGESTION_KEY_MESSAGE,
        ));
    }

    // A key published with a page or an app is held to where it may write
    // and where it is sent from.
    match policy.key_type {
        KeyType::Server => {}
        KeyType::Browser => {
            if !surface.is_browser_allowed() {
                return Err(not_authorized(browser_key_surface_refusal_message(surface)));
            }
            let origin = resolve_telemetry_client_origin(headers, surface, true);
            if let Some(message) =
                browser_key_origin_refusal(origin.as_deref(), &policy.allowed_origins)
            {
                return Err(not_authorized(message));
            }
        }
        KeyType::Mobile => {
            if let Some(message) =
                mobile_key_refusal_message(headers, surface, policy.pinned_service_name.as_deref())
            {
                return Err(not_authorized(message));
            }
        }
    }

    // A key held to a ceiling, by its own or by its type, counts the request
    // against it; one over it is told how long to wait.
    if let Some(limit) = policy.effective_rpm_limit(surface) {
        let limiter = store.rate_limiter();
        if let Some(retry_after_seconds) = check_key_rate(limiter.as_ref(), &policy.id, limit).await
        {
            return Err(AuthRefusal::rate_limited(retry_after_seconds));
        }
    }

    note_taken_key(&policy.id);
    Ok(policy)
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
    let message = shed_message(signal, retry_after_seconds);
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
}

/// Controls per-signal load shedding and telemetry-writer inflight admission.
#[derive(Debug)]
pub struct SheddingController {
    shed_signals: RwLock<HashMap<IngestSignal, u64>>,
    ingestion_disabled: AtomicBool,
    writer_max_inflight_requests: AtomicUsize,
    writer_max_inflight_bytes: AtomicU64,
    writer_inflight_requests: AtomicUsize,
    writer_inflight_bytes: AtomicU64,
    writer_shed_count: AtomicU64,
    writer_forwarding_enabled: AtomicBool,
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
            ingestion_disabled: AtomicBool::new(false),
            writer_max_inflight_requests: AtomicUsize::new(64),
            writer_max_inflight_bytes: AtomicU64::new(256 * 1024 * 1024),
            writer_inflight_requests: AtomicUsize::new(0),
            writer_inflight_bytes: AtomicU64::new(0),
            writer_shed_count: AtomicU64::new(0),
            writer_forwarding_enabled: AtomicBool::new(false),
        }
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

    /// Returns `Some(retry_after_secs)` if `signal` is currently shedding load.
    pub fn shed_retry_after(&self, signal: IngestSignal) -> Option<u64> {
        self.shed_signals.read().get(&signal).copied()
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

    /// Attempts to acquire a telemetry-writer inflight slot for `estimated_bytes`.
    pub fn try_acquire_writer(&self, estimated_bytes: u64) -> Option<WriterAdmissionGuard<'_>> {
        let max_req = self.writer_max_inflight_requests.load(Ordering::SeqCst);
        let max_bytes = self.writer_max_inflight_bytes.load(Ordering::SeqCst);
        let cur_req = self.writer_inflight_requests.fetch_add(1, Ordering::SeqCst);
        let cur_bytes = self
            .writer_inflight_bytes
            .fetch_add(estimated_bytes, Ordering::SeqCst);
        if cur_req >= max_req || cur_bytes.saturating_add(estimated_bytes) > max_bytes {
            self.writer_inflight_requests.fetch_sub(1, Ordering::SeqCst);
            self.writer_inflight_bytes
                .fetch_sub(estimated_bytes, Ordering::SeqCst);
            self.writer_shed_count.fetch_add(1, Ordering::SeqCst);
            return None;
        }
        Some(WriterAdmissionGuard {
            controller: self,
            estimated_bytes,
        })
    }

    /// Returns total shed events counted by the telemetry-writer gate.
    pub fn writer_shed_count(&self) -> u64 {
        self.writer_shed_count.load(Ordering::SeqCst)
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
    /// Product Analytics `batchId` deduplication ledger.
    pub analytics_dedup: Arc<DeduplicationLedger>,
    /// Optional OpenLineage / dbt / Android session store for inspection.
    pub side_effects: Arc<Mutex<Vec<SideEffectRecord>>>,
    /// Configured product analytics application gates keyed by lowercase `appIdentifier`.
    pub analytics_apps: Arc<RwLock<HashMap<String, ProductAnalyticsAppPolicy>>>,
    /// The dSYMs each project uploaded, by binary UUID (in-memory fallback / tests).
    pub dsyms: Arc<DsymStore>,
    /// Optional production dSYM backend (e.g. [`PgDsymStore`]); overrides `dsyms` when set.
    pub dsym_store: Option<Arc<dyn DsymStoreBackend>>,
    /// Serialized off-loop worker bounding concurrent dSYM uploads (429 + Retry-After).
    pub dsym_worker: Arc<DsymUploadWorker>,
    /// Optional production Product Analytics app store (e.g. [`PgAnalyticsAppStore`]); overrides `analytics_apps` when set.
    pub analytics_app_store: Option<Arc<dyn AnalyticsAppStore>>,
    /// Optional distributed deduplication store (e.g. [`ValkeyDedupStore`]); overrides in-memory ledgers when set.
    pub distributed_dedup: Option<Arc<dyn DedupStore>>,
    /// Optional production specialized-feed store (e.g. [`PgSecondaryFeedStore`]); overrides `side_effects` when set.
    pub feed_store: Option<Arc<dyn SecondaryFeedStore>>,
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

/// Application policy governing `/session-replay/v1/events` (Product Analytics).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProductAnalyticsAppPolicy {
    /// Owning project ID.
    pub project_id: String,
    /// Application identifier.
    pub app_identifier: String,
    /// Whether product analytics is enabled (false -> 204 stop).
    pub enabled: bool,
    /// Whether consent is required before accepting events (missing consent -> 409).
    pub require_consent: bool,
    /// Allowed origins for browser requests (empty -> allow all).
    pub allowed_origins: Vec<String>,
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
            analytics_dedup: Arc::new(DeduplicationLedger::new(Duration::from_secs(3600), 10_000)),
            side_effects: Arc::new(Mutex::new(Vec::new())),
            analytics_apps: Arc::new(RwLock::new(HashMap::new())),
            dsyms: Arc::new(DsymStore::new()),
            dsym_store: None,
            dsym_worker: Arc::new(DsymUploadWorker::new()),
            analytics_app_store: None,
            distributed_dedup: None,
            feed_store: None,
        };
        (state, key_store, buffer, enqueuer, oidc)
    }

    /// Constructs a production `TelemetryState` backed by PostgreSQL (`PgJobEnqueuer`,
    /// `PgDsymStore`, `PgAnalyticsAppStore`, `PgSecondaryFeedStore`) and Valkey
    /// (`ValkeyDedupStore`) with zero in-memory production stores.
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
        let analytics_app_store: Arc<dyn AnalyticsAppStore> =
            Arc::new(PgAnalyticsAppStore::from_pool(pool.clone(), valkey));
        let dsym_store: Arc<dyn DsymStoreBackend> = Arc::new(PgDsymStore::new(pool.clone()));
        let feed_store: Arc<dyn SecondaryFeedStore> =
            Arc::new(PgSecondaryFeedStore::new(pool.clone()));
        let job_enqueuer: Arc<dyn JobEnqueuer> = Arc::new(PgJobEnqueuer::new(pool));
        Self {
            key_store,
            ingest_buffer,
            job_enqueuer,
            shedding,
            gcp_oidc,
            firehose_dedup: Arc::new(DeduplicationLedger::new(Duration::from_secs(3600), 10_000)),
            pubsub_dedup: Arc::new(DeduplicationLedger::new(Duration::from_secs(3600), 10_000)),
            analytics_dedup: Arc::new(DeduplicationLedger::new(Duration::from_secs(600), 10_000)),
            side_effects: Arc::new(Mutex::new(Vec::new())),
            analytics_apps: Arc::new(RwLock::new(HashMap::new())),
            dsyms: Arc::new(DsymStore::new()),
            dsym_store: Some(dsym_store),
            dsym_worker: Arc::new(DsymUploadWorker::new()),
            analytics_app_store: Some(analytics_app_store),
            distributed_dedup,
            feed_store: Some(feed_store),
        }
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
            DedupNamespace::ProductAnalytics => &self.analytics_dedup,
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
            DedupNamespace::ProductAnalytics => &self.analytics_dedup,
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
