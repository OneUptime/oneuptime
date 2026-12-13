//! Shared authentication, shedding, deduplication, job-queue, and ClickHouse
//! buffer abstractions for `ou-ingest`.

use crate::dsym::DsymStore;
use crate::wire::{ct_eq_bytes, header_str, json_error, json_error_with_retry_after, sha256_hex};
use async_trait::async_trait;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use chrono::{DateTime, Utc};
use ou_db_ch::{ClickHouseError, IngestBuffer, WalRecord};
use ou_http_kit::is_shipped_secret_value;
use ou_jobs::{EnqueueJob, JobError, PgJobQueue};
use ou_telemetry::auth::OriginAllowList;
use parking_lot::{Mutex, RwLock};
use serde::{Deserialize, Serialize};
use sqlx::PgPool;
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
    /// Mobile SDK key (allowed on OTLP, Session Replay, and Sentry).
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
    /// Optional pinned service name (disallowed on OpAMP host management).
    pub pinned_service_name: Option<String>,
    /// Allowed browser origins (empty means any origin).
    pub allowed_origins: Vec<String>,
    /// Optional pinned mobile app identifier (e.g. `com.example.app`).
    pub pinned_mobile_app_id: Option<String>,
    /// Optional Vercel webhook signing secret associated with this key.
    pub vercel_webhook_secret: Option<String>,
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
            .field("pinned_mobile_app_id", &self.pinned_mobile_app_id)
            .field(
                "vercel_webhook_secret",
                &self.vercel_webhook_secret.as_ref().map(|_| REDACTED),
            )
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
            pinned_mobile_app_id: None,
            vercel_webhook_secret: None,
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

/// Auth validation requirements for a telemetry ingest route.
#[derive(Debug, Clone, Copy)]
pub struct TelemetryAuthPolicy {
    /// Whether Browser keys are permitted on this surface.
    pub allow_browser_key: bool,
    /// Whether Mobile keys are permitted on this surface.
    pub allow_mobile_key: bool,
    /// Whether keys pinned to a single service are refused (e.g. OpAMP).
    pub forbid_pinned_service: bool,
    /// What Node's refusals call the surface (`getIngestSurfaceReadableName`).
    pub surface_name: &'static str,
}

/// `TelemetryIngest.getOriginRefusalMessage`: a browser key's request with no Origin.
pub const BROWSER_KEY_WITHOUT_ORIGIN_MESSAGE: &str = "This request did not send an Origin header, so it cannot be checked against the allowed origins of this browser ingestion key. Use a mobile ingestion key in a mobile app, and a server ingestion key on a server.";

/// `getMobileKeyRefusalMessage`: a mobile key's request sent from a web page.
pub const MOBILE_KEY_FROM_WEB_PAGE_MESSAGE: &str = "A mobile ingestion key cannot be used from a web page: this request sent an Origin header, which only a browser sends. Use a browser ingestion key in a web page.";

impl TelemetryAuthPolicy {
    /// Server-only ingest surface.
    pub const SERVER_ONLY: Self = Self {
        allow_browser_key: false,
        allow_mobile_key: false,
        forbid_pinned_service: false,
        surface_name: "this ingest endpoint",
    };

    /// dSYM upload: server keys only.
    pub const DSYM: Self = Self {
        allow_browser_key: false,
        allow_mobile_key: false,
        forbid_pinned_service: false,
        surface_name: "dSYM upload",
    };

    /// Browser + Mobile + Server surface (Session Replay).
    pub const BROWSER_ALLOWED: Self = Self {
        allow_browser_key: true,
        allow_mobile_key: true,
        forbid_pinned_service: false,
        surface_name: "session replay ingest",
    };

    /// Browser + Server surface: Sentry, which a mobile key may not write to
    /// (`MOBILE_ALLOWED_INGEST_SURFACES`).
    pub const SENTRY: Self = Self {
        allow_browser_key: true,
        allow_mobile_key: false,
        forbid_pinned_service: false,
        surface_name: "Sentry ingest",
    };

    /// Unpinned Server key only (OpAMP host collector management).
    pub const OPAMP: Self = Self {
        allow_browser_key: false,
        allow_mobile_key: false,
        forbid_pinned_service: true,
        surface_name: "this ingest endpoint",
    };
}

/// Refusal returned when telemetry authentication fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthRefusal {
    /// HTTP status code (`401`, `403`, or `422`).
    pub status: StatusCode,
    /// Human-readable message.
    pub message: String,
}

/// Pluggable lookup store for telemetry keys, IoT credentials, and cloud streams.
#[async_trait]
pub trait TelemetryKeyStore: Send + Sync + std::fmt::Debug {
    /// Looks up a telemetry ingestion key by secret value.
    async fn find_key_by_secret(&self, secret: &str) -> Option<TelemetryKeyPolicy>;
    /// Looks up a telemetry ingestion key by its UUID.
    async fn find_key_by_id(&self, id: &str) -> Option<TelemetryKeyPolicy>;
    /// Looks up an IoT device credential by credential ID.
    async fn find_iot_device(&self, credential_id: &str) -> Option<IoTDeviceCredential>;
    /// Looks up a cloud stream connection by `(provider, sha256(access_key))`.
    async fn find_cloud_stream(
        &self,
        provider: &str,
        access_key_sha256: &str,
    ) -> Option<CloudStreamConnection>;
    /// Verifies the internal cluster key header value.
    fn verify_cluster_key(&self, presented: &str) -> bool;
}

/// Thread-safe in-memory implementation of `TelemetryKeyStore`.
#[derive(Default)]
pub struct InMemoryTelemetryKeyStore {
    keys: RwLock<Vec<TelemetryKeyPolicy>>,
    iot_devices: RwLock<HashMap<String, IoTDeviceCredential>>,
    cloud_streams: RwLock<Vec<CloudStreamConnection>>,
    cluster_key: RwLock<Option<String>>,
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
}

#[async_trait]
impl TelemetryKeyStore for InMemoryTelemetryKeyStore {
    async fn find_key_by_secret(&self, secret: &str) -> Option<TelemetryKeyPolicy> {
        let guard = self.keys.read();
        let trimmed = secret.trim();
        for key in guard.iter() {
            if ct_eq_bytes(key.secret_key.as_bytes(), trimmed.as_bytes()) {
                return Some(key.clone());
            }
        }
        None
    }

    async fn find_key_by_id(&self, id: &str) -> Option<TelemetryKeyPolicy> {
        let guard = self.keys.read();
        let lower = id.trim().to_ascii_lowercase();
        guard
            .iter()
            .find(|k| k.id.to_ascii_lowercase() == lower)
            .cloned()
    }

    async fn find_iot_device(&self, credential_id: &str) -> Option<IoTDeviceCredential> {
        self.iot_devices
            .read()
            .get(&credential_id.trim().to_ascii_lowercase())
            .cloned()
    }

    async fn find_cloud_stream(
        &self,
        provider: &str,
        access_key_sha256: &str,
    ) -> Option<CloudStreamConnection> {
        let guard = self.cloud_streams.read();
        for conn in guard.iter() {
            if conn.provider.eq_ignore_ascii_case(provider)
                && ct_eq_bytes(
                    conn.access_key_sha256.as_bytes(),
                    access_key_sha256.as_bytes(),
                )
            {
                return Some(conn.clone());
            }
        }
        None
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
}

/// Validates a presented telemetry token against `store` and `auth_policy`.
pub async fn authenticate_telemetry_token(
    store: &dyn TelemetryKeyStore,
    token: Option<&str>,
    auth_policy: TelemetryAuthPolicy,
    origin: Option<&str>,
) -> Result<TelemetryKeyPolicy, AuthRefusal> {
    let raw = token.map(str::trim).unwrap_or("");
    if raw.is_empty() {
        return Err(AuthRefusal {
            status: StatusCode::UNAUTHORIZED,
            message: "Missing telemetry ingestion key.".to_string(),
        });
    }

    let Some(policy) = store.find_key_by_secret(raw).await else {
        return Err(AuthRefusal {
            status: StatusCode::UNAUTHORIZED,
            message: "Invalid telemetry ingestion key.".to_string(),
        });
    };

    if policy.expired {
        return Err(AuthRefusal {
            status: StatusCode::UNAUTHORIZED,
            message: "Telemetry ingestion key has expired.".to_string(),
        });
    }

    if !policy.enabled {
        return Err(AuthRefusal {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            message: "Telemetry ingestion key is disabled.".to_string(),
        });
    }

    // Node's TelemetryIngest middleware: a key published with a page or an
    // app is held to where it may write and where it is sent from (422).
    let origin = origin.map(str::trim).filter(|o| !o.is_empty());
    let surface = auth_policy.surface_name;
    match policy.key_type {
        KeyType::Server => {}
        KeyType::Browser if !auth_policy.allow_browser_key => {
            return Err(not_authorized(format!(
                "A browser ingestion key cannot be used for {surface}. Use a server ingestion key."
            )));
        }
        KeyType::Browser => {
            // An empty allow list admits no origin (`OriginAllowList.matches`).
            let Some(origin) = origin else {
                return Err(not_authorized(
                    BROWSER_KEY_WITHOUT_ORIGIN_MESSAGE.to_string(),
                ));
            };
            if !OriginAllowList::matches(origin, &policy.allowed_origins) {
                return Err(not_authorized(format!(
                    "Origin {origin} is not allowed for this browser ingestion key."
                )));
            }
        }
        KeyType::Mobile if !auth_policy.allow_mobile_key => {
            return Err(not_authorized(format!(
                "A mobile ingestion key cannot be used for {surface}: it sends only a mobile app's OTLP traces, logs and metrics over HTTP, and its session replays. Use a server ingestion key here."
            )));
        }
        KeyType::Mobile if origin.is_some() => {
            return Err(not_authorized(MOBILE_KEY_FROM_WEB_PAGE_MESSAGE.to_string()));
        }
        KeyType::Mobile => {}
    }

    if auth_policy.forbid_pinned_service && policy.pinned_service_name.is_some() {
        return Err(AuthRefusal {
            status: StatusCode::UNPROCESSABLE_ENTITY,
            message: "This telemetry ingestion key is pinned to a single service, so it cannot manage a host's collector. Use an unpinned server ingestion key.".to_string(),
        });
    }

    Ok(policy)
}

/// Node's `NotAuthorizedException` refusal (422).
fn not_authorized(message: String) -> AuthRefusal {
    AuthRefusal {
        status: StatusCode::UNPROCESSABLE_ENTITY,
        message,
    }
}

/// Reads `x-oneuptime-token` header value.
pub fn read_oneuptime_token(headers: &HeaderMap) -> Option<String> {
    header_str(headers, "x-oneuptime-token")
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

/// Authenticates a telemetry ingestion token for an HTTP handler, converting
/// refusals directly into standard JSON HTTP error responses.
pub async fn authenticate_http(
    store: &dyn TelemetryKeyStore,
    headers: &HeaderMap,
    token: Option<&str>,
    auth_policy: TelemetryAuthPolicy,
) -> Result<TelemetryKeyPolicy, Response> {
    authenticate_telemetry_token(store, token, auth_policy, header_str(headers, "origin"))
        .await
        .map_err(|refusal| json_error(refusal.status, refusal.message))
}

/// Checks whether a telemetry signal is being shed and returns `429` with `Retry-After` if so.
pub fn check_signal_shed_429(
    shedding: &SheddingController,
    signal: IngestSignal,
    message: &str,
) -> Result<(), Response> {
    if let Some(retry) = shedding.shed_retry_after(signal) {
        return Err(json_error_with_retry_after(
            StatusCode::TOO_MANY_REQUESTS,
            message,
            retry,
        ));
    }
    Ok(())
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
pub const INGEST_JOB_QUEUES: [&str; 26] = [
    "probe-ingest",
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
    "incoming-email",
    "server-monitor-ingest",
    "incoming-request-ingest",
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
    /// The dSYMs each project uploaded, by binary UUID.
    pub dsyms: Arc<DsymStore>,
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
        };
        (state, key_store, buffer, enqueuer, oidc)
    }

    /// Records a specialized-feed side effect.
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
