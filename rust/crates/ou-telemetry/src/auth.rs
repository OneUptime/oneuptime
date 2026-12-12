//! Exact 12-step `OtelRequestMiddleware` / `TelemetryIngest` authentication,
//! key-policy, origin-allowlist, per-key RPM, queue shedding, ingestion budget
//! hierarchy, `/otlp/v1/validate`, and `TelemetryIngestionDisabled` gate.

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

/// Primary OTLP ingestion key header.
pub const HEADER_ONEUPTIME_TOKEN: &str = "x-oneuptime-token";
/// Secondary OTLP ingestion key header.
pub const HEADER_ONEUPTIME_SERVICE_TOKEN: &str = "x-oneuptime-service-token";
/// Tertiary OTLP ingestion key header.
pub const HEADER_ONEUPTIME_INGESTION_KEY: &str = "x-oneuptime-ingestion-key";
/// Session replay recorder kind header (`rn-view-tree` for React Native).
pub const HEADER_SESSION_REPLAY_RECORDER_KIND: &str = "x-oneuptime-replay-recorder";
/// Session replay mobile app identifier header (reverse-DNS bundle/package ID).
pub const HEADER_SESSION_REPLAY_MOBILE_APP_ID: &str = "x-oneuptime-mobile-app-id";
/// Session replay RUM app identifier header.
pub const HEADER_SESSION_REPLAY_APP_ID: &str = "x-oneuptime-app-id";

/// Maximum length of a mobile app bundle/package identifier.
pub const MAX_MOBILE_APP_IDENTIFIER_LEN: usize = 255;

/// Default RPM limit for Browser ingestion keys when none is configured.
pub const DEFAULT_BROWSER_KEY_RPM: u64 = 6_000;
/// Default RPM limit for Mobile ingestion keys when none is configured.
pub const DEFAULT_MOBILE_KEY_RPM: u64 = 6_000;
/// Default RPM limit for server keys on identity registration surfaces.
pub const DEFAULT_IDENTITY_REGISTRATION_RPM: u64 = 30;

/// Exact missing-token message shared across HTTP and gRPC.
pub const MISSING_INGESTION_TOKEN_MESSAGE: &str =
    "Missing ingestion token. Send your OneUptime telemetry ingestion key in the x-oneuptime-token header.";
/// Exact invalid-token message shared across HTTP and gRPC.
pub const INVALID_INGESTION_TOKEN_MESSAGE: &str =
    "Invalid ingestion token. Send a valid OneUptime telemetry ingestion key in the x-oneuptime-token header.";
/// Exact disabled-key message shared across HTTP and gRPC.
pub const DISABLED_INGESTION_KEY_MESSAGE: &str = "This telemetry ingestion key has been disabled.";
/// Exact expired-key message shared across HTTP and gRPC.
pub const EXPIRED_INGESTION_KEY_MESSAGE: &str = "This telemetry ingestion key expired.";
/// Exact per-key rate-limit message shared across HTTP and gRPC.
pub const RATE_LIMITED_INGESTION_KEY_MESSAGE: &str =
    "Too many telemetry requests for this ingestion key. Please retry later.";

/// gRPC `RESOURCE_EXHAUSTED` status code (8).
pub const GRPC_RESOURCE_EXHAUSTED_CODE: u32 = 8;
/// Protobuf type URL for `google.rpc.RetryInfo`.
pub const RETRY_INFO_TYPE_URL: &str = "type.googleapis.com/google.rpc.RetryInfo";

/// Bytes per GiB used for daily ingestion budgets.
pub const BYTES_PER_GIB: u64 = 1024 * 1024 * 1024;
/// Bytes per MiB used for per-second rate limits.
pub const BYTES_PER_MIB: u64 = 1024 * 1024;

/// Every distinct ingest endpoint family that accepts a `TelemetryIngestionKey`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TelemetryIngestSurface {
    /// `/otlp/v1/traces`
    OtelTraces,
    /// `/otlp/v1/logs`
    OtelLogs,
    /// `/otlp/v1/metrics`
    OtelMetrics,
    /// `/otlp/v1/profiles`
    OtelProfiles,
    /// Session replay chunk ingest.
    SessionReplay,
    /// Sentry envelopes / events.
    Sentry,
    /// OTLP over gRPC (`:4317`).
    Grpc,
    /// Fluentd / Fluent Bit ingest.
    Fluent,
    /// Syslog ingest.
    Syslog,
    /// Security events ingest.
    SecurityEvents,
    /// Kubernetes agent Runner identity registration.
    KubernetesAgentRunner,
    /// Kubernetes AI agent identity registration.
    KubernetesAiAgent,
    /// Infrastructure / resource AI agent identity registration.
    ResourceAiAgent,
}

impl TelemetryIngestSurface {
    /// Stable wire/log slug for the surface.
    pub fn as_slug(self) -> &'static str {
        match self {
            Self::OtelTraces => "otel-traces",
            Self::OtelLogs => "otel-logs",
            Self::OtelMetrics => "otel-metrics",
            Self::OtelProfiles => "otel-profiles",
            Self::SessionReplay => "session-replay",
            Self::Sentry => "sentry",
            Self::Grpc => "grpc",
            Self::Fluent => "fluent",
            Self::Syslog => "syslog",
            Self::SecurityEvents => "security-events",
            Self::KubernetesAgentRunner => "kubernetes-agent-runner",
            Self::KubernetesAiAgent => "kubernetes-ai-agent",
            Self::ResourceAiAgent => "resource-ai-agent",
        }
    }

    /// Human-readable surface name used in refusal messages.
    pub fn readable_name(self) -> &'static str {
        match self {
            Self::OtelTraces => "OTLP trace ingest",
            Self::OtelLogs => "OTLP log ingest",
            Self::OtelMetrics => "OTLP metric ingest",
            Self::OtelProfiles => "OTLP profile ingest",
            Self::SessionReplay => "session replay ingest",
            Self::Sentry => "Sentry ingest",
            Self::Grpc => "gRPC ingest",
            Self::Fluent => "Fluentd / Fluent Bit ingest",
            Self::Syslog => "syslog ingest",
            Self::SecurityEvents => "security event ingest",
            Self::KubernetesAgentRunner => "Kubernetes agent Runner registration",
            Self::KubernetesAiAgent => "Kubernetes AI agent registration",
            Self::ResourceAiAgent => "infrastructure AI agent registration",
        }
    }

    /// Whether a Browser key is allowed on this surface.
    pub fn is_browser_allowed(self) -> bool {
        matches!(
            self,
            Self::OtelTraces
                | Self::OtelLogs
                | Self::OtelMetrics
                | Self::SessionReplay
                | Self::Sentry
        )
    }

    /// Whether a Mobile key is allowed on this surface.
    pub fn is_mobile_allowed(self) -> bool {
        matches!(
            self,
            Self::OtelTraces | Self::OtelLogs | Self::OtelMetrics | Self::SessionReplay
        )
    }

    /// Whether this surface mints an agent identity (forbids service-pinned keys).
    pub fn is_identity_registration(self) -> bool {
        matches!(
            self,
            Self::KubernetesAgentRunner | Self::KubernetesAiAgent | Self::ResourceAiAgent
        )
    }

    /// Whether this surface is one of the 4 OTLP/HTTP endpoints (uses `google.rpc.Status` error bodies).
    pub fn is_otlp_http(self) -> bool {
        matches!(
            self,
            Self::OtelTraces | Self::OtelLogs | Self::OtelMetrics | Self::OtelProfiles
        )
    }

    /// Signal metered against ingestion budgets for this surface.
    pub fn budget_signal(self) -> Option<BudgetSignal> {
        match self {
            Self::OtelTraces => Some(BudgetSignal::Traces),
            Self::OtelLogs | Self::Fluent | Self::Syslog => Some(BudgetSignal::Logs),
            Self::OtelMetrics => Some(BudgetSignal::Metrics),
            Self::OtelProfiles => Some(BudgetSignal::Profiles),
            Self::SecurityEvents => Some(BudgetSignal::SecurityEvents),
            Self::SessionReplay
            | Self::Sentry
            | Self::Grpc
            | Self::KubernetesAgentRunner
            | Self::KubernetesAiAgent
            | Self::ResourceAiAgent => None,
        }
    }
}

/// Telemetry signal tracked by daily & per-second ingestion budgets.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BudgetSignal {
    /// Logs signal.
    Logs,
    /// Traces signal.
    Traces,
    /// Metrics signal.
    Metrics,
    /// Profiles signal.
    Profiles,
    /// Security events signal.
    SecurityEvents,
}

impl BudgetSignal {
    /// Human-readable label for refusal messages.
    pub fn words(self) -> &'static str {
        match self {
            Self::Logs => "logs",
            Self::Traces => "traces",
            Self::Metrics => "metrics",
            Self::Profiles => "profiles",
            Self::SecurityEvents => "security events",
        }
    }
}

/// Type of a `TelemetryIngestionKey`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum TelemetryIngestionKeyType {
    /// Server-side backend / collector / agent key.
    Server,
    /// Public web page key (origin-restricted & rate-limited).
    Browser,
    /// Mobile application key (no `Origin` header, rate-limited).
    Mobile,
}

impl TelemetryIngestionKeyType {
    /// Whether this key is published in client-side code (`Browser` or `Mobile`).
    pub fn is_public(self) -> bool {
        matches!(self, Self::Browser | Self::Mobile)
    }
}

/// Resolved policy for an ingestion key (used on both HTTP and gRPC).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelemetryIngestionKeyPolicy {
    /// Owning project ID.
    pub project_id: String,
    /// Ingestion key ID.
    pub ingestion_key_id: String,
    /// Key type (`Server`, `Browser`, `Mobile`).
    pub key_type: TelemetryIngestionKeyType,
    /// Kill switch (`false` -> 422 / `PERMISSION_DENIED`).
    pub is_enabled: bool,
    /// Optional expiry timestamp (`<= now` -> 401 / `UNAUTHENTICATED`).
    pub expires_at: Option<DateTime<Utc>>,
    /// Allowed origins for `Browser` keys (empty fails CLOSED).
    pub allowed_origins: Vec<String>,
    /// Optional pinned `service.name` (forbids identity registration surfaces; pins Mobile replay).
    pub pinned_service_name: Option<String>,
    /// Explicit per-key RPM limit override (positive integer).
    pub requests_per_minute_limit: Option<u64>,
}

impl TelemetryIngestionKeyPolicy {
    /// Computes the effective per-minute request ceiling, or `None` for unlimited.
    pub fn effective_rpm_limit(&self, surface: Option<TelemetryIngestSurface>) -> Option<u64> {
        if let Some(explicit) = self.requests_per_minute_limit {
            if explicit > 0 {
                return Some(explicit);
            }
        }
        match self.key_type {
            TelemetryIngestionKeyType::Browser => Some(DEFAULT_BROWSER_KEY_RPM),
            TelemetryIngestionKeyType::Mobile => Some(DEFAULT_MOBILE_KEY_RPM),
            TelemetryIngestionKeyType::Server => {
                if surface.is_some_and(TelemetryIngestSurface::is_identity_registration) {
                    Some(DEFAULT_IDENTITY_REGISTRATION_RPM)
                } else {
                    None
                }
            }
        }
    }

    /// Whether the key is expired at `now`.
    pub fn is_expired_at(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_some_and(|exp| exp <= now)
    }
}

/// Global kill switch (`DISABLE_TELEMETRY_INGESTION`).
#[derive(Debug, Default)]
pub struct TelemetryIngestionSwitch {
    disabled: AtomicBool,
}

impl TelemetryIngestionSwitch {
    /// Creates a new switch with initial state.
    pub fn new(disabled: bool) -> Self {
        Self {
            disabled: AtomicBool::new(disabled),
        }
    }

    /// Returns `true` when telemetry ingestion is globally disabled.
    pub fn is_disabled(&self) -> bool {
        self.disabled.load(Ordering::Relaxed)
    }

    /// Updates the global disabled flag.
    pub fn set_disabled(&self, disabled: bool) {
        self.disabled.store(disabled, Ordering::Relaxed);
    }
}

/// Extracts the ingestion token from headers in strict precedence order:
/// 1. `x-oneuptime-token`
/// 2. `x-oneuptime-service-token`
/// 3. `x-oneuptime-ingestion-key`
///
/// Deliberately NEVER reads `Authorization: Bearer` or query strings.
pub fn extract_ingestion_token(headers: &HeaderMap) -> Option<String> {
    for name in [
        HEADER_ONEUPTIME_TOKEN,
        HEADER_ONEUPTIME_SERVICE_TOKEN,
        HEADER_ONEUPTIME_INGESTION_KEY,
    ] {
        if let Some(val) = header_non_empty(headers, name) {
            return Some(val);
        }
    }
    None
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

fn header_non_empty(headers: &HeaderMap, name: &str) -> Option<String> {
    header_str(headers, name).and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

/// Canonical client-origin allowlist matcher matching `Common/Utils/Telemetry/OriginAllowList.ts`.
#[derive(Debug, Clone, Copy)]
pub struct OriginAllowList;

impl OriginAllowList {
    /// Normalizes an origin by trimming, lowercasing, and stripping trailing slashes in O(n).
    pub fn normalize_origin(origin: &str) -> String {
        let trimmed = origin.trim().to_ascii_lowercase();
        let trimmed = trimmed.trim_end_matches('/');
        trimmed.to_string()
    }

    /// Validates a reverse-DNS mobile app identifier (e.g. `com.example.app`).
    pub fn normalize_mobile_app_identifier(identifier: &str) -> Option<String> {
        let trimmed = identifier.trim();
        if trimmed.is_empty() || trimmed.len() > MAX_MOBILE_APP_IDENTIFIER_LEN {
            return None;
        }
        if trimmed.chars().any(char::is_whitespace) {
            return None;
        }
        let lower = trimmed.to_ascii_lowercase();
        let labels: Vec<&str> = lower.split('.').collect();
        if labels.len() < 2 {
            return None;
        }
        for label in &labels {
            if label.is_empty() {
                return None;
            }
            if !label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
            {
                return None;
            }
            if label.starts_with('-')
                || label.ends_with('-')
                || label.starts_with('_')
                || label.ends_with('_')
            {
                return None;
            }
        }
        Some(lower)
    }

    /// Synthesizes `app://<normalized>` for a valid mobile app identifier.
    pub fn mobile_app_origin(identifier: &str) -> Option<String> {
        Self::normalize_mobile_app_identifier(identifier).map(|id| format!("app://{id}"))
    }

    /// Checks whether `origin` matches any entry in `allow_list`.
    /// An empty `allow_list` always returns `false` (fail closed).
    pub fn matches(origin: &str, allow_list: &[String]) -> bool {
        if allow_list.is_empty() {
            return false;
        }
        let normalized_origin = Self::normalize_origin(origin);
        if normalized_origin.is_empty() {
            return false;
        }
        for allowed in allow_list {
            let normalized_allowed = Self::normalize_origin(allowed);
            if normalized_allowed.is_empty() {
                continue;
            }
            if normalized_allowed == normalized_origin {
                return true;
            }
            // Wildcards exist only for HTTP(S) host names, as a leading "*.".
            let scheme = if normalized_allowed.starts_with("http://*.") {
                "http://"
            } else if normalized_allowed.starts_with("https://*.") {
                "https://"
            } else {
                continue;
            };
            let suffix = &normalized_allowed[scheme.len() + 1..]; // keeps leading '.'
            if normalized_origin.starts_with(scheme)
                && normalized_origin.ends_with(suffix)
                && normalized_origin.len() > scheme.len() + suffix.len()
            {
                return true;
            }
        }
        false
    }
}

/// Resolves the authoritative client origin for public (`Browser` / `Mobile`) keys.
///
/// - A real `Origin` header ALWAYS wins (even if blank or forged `app://`, which
///   becomes `Some("")` so it is refused rather than falling back to mobile headers).
/// - Only on `SessionReplay` with `rn-view-tree` and a valid mobile app ID does
///   an origin-less request synthesize `app://<mobileAppId>`.
pub fn resolve_telemetry_client_origin(
    headers: &HeaderMap,
    surface: TelemetryIngestSurface,
    is_public_key: bool,
) -> Option<String> {
    if headers.contains_key("origin") {
        let raw = header_str(headers, "origin").unwrap_or("");
        if !raw.is_empty() && OriginAllowList::normalize_origin(raw).starts_with("app://") {
            return Some(String::new());
        }
        return Some(raw.trim().to_string());
    }

    if !is_public_key || surface != TelemetryIngestSurface::SessionReplay {
        return None;
    }

    let recorder = header_str(headers, HEADER_SESSION_REPLAY_RECORDER_KIND)?.trim();
    if recorder != "rn-view-tree" {
        return None;
    }

    let mobile_app_id = header_non_empty(headers, HEADER_SESSION_REPLAY_MOBILE_APP_ID)?;
    OriginAllowList::mobile_app_origin(&mobile_app_id)
}

/// Result of looking up an ingestion token in Postgres / cache.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyLookupOutcome {
    /// Valid key row resolved (caller still enforces enabled/expiry/type/origin/RPM/budget).
    Found(TelemetryIngestionKeyPolicy),
    /// Unknown, malformed, or revoked token -> `401`.
    NotFound,
    /// Project requires payment / billing refusal -> `402`.
    PaymentRequired(String),
    /// Project is blocked -> `403`.
    ProjectBlocked(String),
}

/// Async token lookup backend (Postgres + cache in production; in-memory store in tests).
#[async_trait]
pub trait KeyLookup: Send + Sync {
    /// Resolves a secret token to a `KeyLookupOutcome`.
    async fn lookup(&self, token: &str) -> KeyLookupOutcome;
}

/// Simple in-memory `KeyLookup` implementation for tests and local wiring.
#[derive(Debug, Default)]
pub struct InMemoryKeyStore {
    entries: Mutex<HashMap<String, KeyLookupOutcome>>,
}

impl InMemoryKeyStore {
    /// Creates an empty key store.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a policy under `token`.
    pub fn insert_policy(&self, token: impl Into<String>, policy: TelemetryIngestionKeyPolicy) {
        self.entries
            .lock()
            .insert(token.into(), KeyLookupOutcome::Found(policy));
    }

    /// Registers an explicit lookup outcome (e.g. `PaymentRequired` or `ProjectBlocked`).
    pub fn insert_outcome(&self, token: impl Into<String>, outcome: KeyLookupOutcome) {
        self.entries.lock().insert(token.into(), outcome);
    }
}

#[async_trait]
impl KeyLookup for InMemoryKeyStore {
    async fn lookup(&self, token: &str) -> KeyLookupOutcome {
        self.entries
            .lock()
            .get(token)
            .cloned()
            .unwrap_or(KeyLookupOutcome::NotFound)
    }
}

/// Outcome of a per-key RPM check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RpmDecision {
    /// Admitted within the window ceiling.
    Allowed,
    /// Ceiling exceeded (`429` + `Retry-After`).
    RateLimited {
        /// Seconds until the current minute window resets.
        retry_after_seconds: u64,
    },
    /// Rate-limit backing store is down -> MUST fail open (admit request).
    CounterUnavailable,
}

/// Async per-key RPM rate limiter.
#[async_trait]
pub trait RpmRateLimiter: Send + Sync {
    /// Attempts to consume 1 request against `limit_per_minute` for `ingestion_key_id`.
    async fn consume(&self, ingestion_key_id: &str, limit_per_minute: u64) -> RpmDecision;
}

/// In-memory fixed-minute-window RPM limiter with toggleable simulated outage (fail-open testing).
#[derive(Debug, Default)]
pub struct InMemoryRpmLimiter {
    /// Maps `key_id` -> `(minute_bucket, count)`.
    counts: Mutex<HashMap<String, (i64, u64)>>,
    unavailable: AtomicBool,
}

impl InMemoryRpmLimiter {
    /// Creates a new in-memory RPM limiter.
    pub fn new() -> Self {
        Self::default()
    }

    /// Toggles simulated backend outage to test fail-open behavior.
    pub fn set_unavailable(&self, unavailable: bool) {
        self.unavailable.store(unavailable, Ordering::Relaxed);
    }
}

#[async_trait]
impl RpmRateLimiter for InMemoryRpmLimiter {
    async fn consume(&self, ingestion_key_id: &str, limit_per_minute: u64) -> RpmDecision {
        if self.unavailable.load(Ordering::Relaxed) {
            return RpmDecision::CounterUnavailable;
        }
        let now = Utc::now();
        let bucket = now.timestamp() / 60;
        let secs_into_minute = u64::try_from(now.timestamp().rem_euclid(60)).unwrap_or(0);
        let retry_after = (60 - secs_into_minute).max(1);

        let mut guard = self.counts.lock();
        let entry = guard
            .entry(ingestion_key_id.to_string())
            .or_insert((bucket, 0));
        if entry.0 != bucket {
            *entry = (bucket, 0);
        }
        entry.1 = entry.1.saturating_add(1);
        if entry.1 > limit_per_minute {
            RpmDecision::RateLimited {
                retry_after_seconds: retry_after,
            }
        } else {
            RpmDecision::Allowed
        }
    }
}

/// Scope at which an ingestion budget refusal occurred.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BudgetScope {
    /// Project total across all signals.
    ProjectTotal,
    /// Project per-signal limit.
    ProjectSignal,
    /// Ingestion key per-signal limit.
    IngestionKey,
    /// In-memory queue shedding.
    QueueShedding,
}

/// Kind of ingestion budget or shedding refusal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BudgetRefusalKind {
    /// Retryable per-second rate or queue-shedding refusal (`429` + `Retry-After`).
    RateLimited,
    /// Non-retryable daily byte budget exhaustion (`403`, NO `Retry-After`).
    DailyBudgetExhausted,
}

/// Structured refusal from shedding or ingestion budgets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BudgetRefusal {
    /// Whether this refusal is retryable (`429`) or daily-exhausted (`403`).
    pub kind: BudgetRefusalKind,
    /// Which hierarchy level refused the request.
    pub scope: BudgetScope,
    /// Human-readable explanation.
    pub message: String,
    /// Timestamp when the counter/window resets.
    pub resets_at: DateTime<Utc>,
    /// Populated only for retryable (`RateLimited`) refusals.
    pub retry_after_seconds: Option<u64>,
}

/// In-memory queue shedding check (step 10, before body read).
pub trait QueueShedder: Send + Sync {
    /// Returns a `BudgetRefusal` (`RateLimited`) if the project/signal is currently being shed.
    fn check_shed(&self, project_id: &str, signal: BudgetSignal) -> Option<BudgetRefusal>;
}

/// In-memory configurable queue shedder.
#[derive(Debug, Default)]
pub struct InMemoryQueueShedder {
    /// `(project_id, signal)` -> `retry_after_seconds`.
    shed_map: Mutex<HashMap<(String, BudgetSignal), u64>>,
    /// Global shedding retry delay across all projects if `Some`.
    global_shed_retry_after: Mutex<Option<u64>>,
}

impl InMemoryQueueShedder {
    /// Creates an inactive queue shedder.
    pub fn new() -> Self {
        Self::default()
    }

    /// Marks `(project_id, signal)` as shedding with `retry_after_seconds`.
    pub fn shed_project(
        &self,
        project_id: impl Into<String>,
        signal: BudgetSignal,
        retry_after: u64,
    ) {
        self.shed_map
            .lock()
            .insert((project_id.into(), signal), retry_after.max(1));
    }

    /// Clears shedding for `(project_id, signal)`.
    pub fn clear_project(&self, project_id: &str, signal: BudgetSignal) {
        self.shed_map
            .lock()
            .remove(&(project_id.to_string(), signal));
    }

    /// Enables or disables global queue shedding.
    pub fn set_global_shed(&self, retry_after: Option<u64>) {
        *self.global_shed_retry_after.lock() = retry_after.map(|s| s.max(1));
    }
}

impl QueueShedder for InMemoryQueueShedder {
    fn check_shed(&self, project_id: &str, signal: BudgetSignal) -> Option<BudgetRefusal> {
        let retry = self
            .shed_map
            .lock()
            .get(&(project_id.to_string(), signal))
            .copied()
            .or_else(|| *self.global_shed_retry_after.lock())?;
        let resets_at = Utc::now() + ChronoDuration::seconds(i64::try_from(retry).unwrap_or(5));
        Some(BudgetRefusal {
            kind: BudgetRefusalKind::RateLimited,
            scope: BudgetScope::QueueShedding,
            message: format!(
                "Telemetry ingestion queue is busy for {}; please retry shortly.",
                signal.words()
            ),
            resets_at,
            retry_after_seconds: Some(retry),
        })
    }
}

/// Daily byte ceiling and per-second byte rate ceiling for one scope.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct BudgetLimits {
    /// Maximum bytes per UTC budget day (`None` = unlimited).
    pub daily_bytes: Option<u64>,
    /// Maximum bytes per second (`None` = unlimited).
    pub rate_bytes_per_sec: Option<u64>,
}

/// Async ingestion budget gate (step 12, after body read).
#[async_trait]
pub trait IngestionBudgetGate: Send + Sync {
    /// Checks and accounts `bytes` against the exact hierarchy:
    /// 1. Project total across all signals
    /// 2. Project per-signal
    /// 3. Ingestion key per-signal
    async fn admit(
        &self,
        project_id: &str,
        ingestion_key_id: &str,
        signal: BudgetSignal,
        bytes: u64,
    ) -> Result<(), BudgetRefusal>;
}

/// The three budget tiers `InMemoryBudgetGate` checks, in order.
#[derive(Debug, Clone, Copy)]
enum BudgetTier {
    ProjectTotal,
    ProjectSignal,
    IngestionKey,
}

impl BudgetTier {
    fn scope(self) -> BudgetScope {
        match self {
            Self::ProjectTotal => BudgetScope::ProjectTotal,
            Self::ProjectSignal => BudgetScope::ProjectSignal,
            Self::IngestionKey => BudgetScope::IngestionKey,
        }
    }
}

#[derive(Debug, Default)]
struct BudgetUsage {
    day_bucket: i64,
    day_bytes: u64,
    sec_bucket: i64,
    sec_bytes: u64,
}

/// In-memory ingestion budget gate implementing the exact 3-tier hierarchy:
/// project total -> project per-signal -> key per-signal.
#[derive(Debug, Default)]
pub struct InMemoryBudgetGate {
    project_total_limits: Mutex<HashMap<String, BudgetLimits>>,
    project_signal_limits: Mutex<HashMap<(String, BudgetSignal), BudgetLimits>>,
    key_signal_limits: Mutex<HashMap<(String, BudgetSignal), BudgetLimits>>,
    usage: Mutex<HashMap<String, BudgetUsage>>,
}

impl InMemoryBudgetGate {
    /// Creates an empty budget gate (unlimited by default).
    pub fn new() -> Self {
        Self::default()
    }

    /// Configures project-total limits across all signals.
    pub fn set_project_total_limits(&self, project_id: impl Into<String>, limits: BudgetLimits) {
        self.project_total_limits
            .lock()
            .insert(project_id.into(), limits);
    }

    /// Configures project per-signal limits.
    pub fn set_project_signal_limits(
        &self,
        project_id: impl Into<String>,
        signal: BudgetSignal,
        limits: BudgetLimits,
    ) {
        self.project_signal_limits
            .lock()
            .insert((project_id.into(), signal), limits);
    }

    /// Configures key per-signal limits.
    pub fn set_key_signal_limits(
        &self,
        ingestion_key_id: impl Into<String>,
        signal: BudgetSignal,
        limits: BudgetLimits,
    ) {
        self.key_signal_limits
            .lock()
            .insert((ingestion_key_id.into(), signal), limits);
    }

    fn check_tier(
        usage_map: &mut HashMap<String, BudgetUsage>,
        usage_key: &str,
        limits: BudgetLimits,
        tier: BudgetTier,
        signal: BudgetSignal,
        bytes: u64,
        now: DateTime<Utc>,
    ) -> Result<(), BudgetRefusal> {
        if limits.daily_bytes.is_none() && limits.rate_bytes_per_sec.is_none() {
            return Ok(());
        }
        let day_bucket = now.timestamp() / 86_400;
        let sec_bucket = now.timestamp();
        let next_day_ts = (day_bucket + 1) * 86_400;
        // The next UTC midnight and second after `Utc::now()` are always representable.
        let next_day = Utc
            .timestamp_opt(next_day_ts, 0)
            .single()
            .unwrap_or(now + ChronoDuration::hours(24));
        let next_sec = Utc
            .timestamp_opt(sec_bucket + 1, 0)
            .single()
            .unwrap_or(now + ChronoDuration::seconds(1));

        let entry = usage_map.entry(usage_key.to_string()).or_default();
        if entry.day_bucket != day_bucket {
            entry.day_bucket = day_bucket;
            entry.day_bytes = 0;
        }
        if entry.sec_bucket != sec_bucket {
            entry.sec_bucket = sec_bucket;
            entry.sec_bytes = 0;
        }

        // Daily budget checked first (non-retryable 403, no Retry-After)
        if let Some(daily_cap) = limits.daily_bytes {
            if entry.day_bytes.saturating_add(bytes) > daily_cap {
                let label = match tier {
                    BudgetTier::ProjectTotal => {
                        "project's total daily telemetry budget".to_string()
                    }
                    BudgetTier::ProjectSignal => {
                        format!("project's daily {} budget", signal.words())
                    }
                    BudgetTier::IngestionKey => {
                        format!("ingestion key's daily {} budget", signal.words())
                    }
                };
                return Err(BudgetRefusal {
                    kind: BudgetRefusalKind::DailyBudgetExhausted,
                    scope: tier.scope(),
                    message: format!(
                        "Daily ingestion budget exceeded for the {label}. Telemetry will resume after reset."
                    ),
                    resets_at: next_day,
                    retry_after_seconds: None,
                });
            }
        }

        // Per-second rate checked second (retryable 429 + Retry-After)
        if let Some(rate_cap) = limits.rate_bytes_per_sec {
            if entry.sec_bytes.saturating_add(bytes) > rate_cap {
                let label = match tier {
                    BudgetTier::ProjectTotal => "project's total ingestion rate limit".to_string(),
                    BudgetTier::ProjectSignal => {
                        format!("project's {} ingestion rate limit", signal.words())
                    }
                    BudgetTier::IngestionKey => {
                        format!("ingestion key's {} ingestion rate limit", signal.words())
                    }
                };
                return Err(BudgetRefusal {
                    kind: BudgetRefusalKind::RateLimited,
                    scope: tier.scope(),
                    message: format!(
                        "Ingestion rate limit exceeded for the {label}. Please retry shortly."
                    ),
                    resets_at: next_sec,
                    retry_after_seconds: Some(1),
                });
            }
        }

        Ok(())
    }

    fn record_usage(
        usage_map: &mut HashMap<String, BudgetUsage>,
        usage_key: &str,
        bytes: u64,
        now: DateTime<Utc>,
    ) {
        let day_bucket = now.timestamp() / 86_400;
        let sec_bucket = now.timestamp();
        let entry = usage_map.entry(usage_key.to_string()).or_default();
        if entry.day_bucket != day_bucket {
            entry.day_bucket = day_bucket;
            entry.day_bytes = 0;
        }
        if entry.sec_bucket != sec_bucket {
            entry.sec_bucket = sec_bucket;
            entry.sec_bytes = 0;
        }
        entry.day_bytes = entry.day_bytes.saturating_add(bytes);
        entry.sec_bytes = entry.sec_bytes.saturating_add(bytes);
    }
}

#[async_trait]
impl IngestionBudgetGate for InMemoryBudgetGate {
    async fn admit(
        &self,
        project_id: &str,
        ingestion_key_id: &str,
        signal: BudgetSignal,
        bytes: u64,
    ) -> Result<(), BudgetRefusal> {
        let now = Utc::now();
        let proj_total = self
            .project_total_limits
            .lock()
            .get(project_id)
            .copied()
            .unwrap_or_default();
        let proj_signal = self
            .project_signal_limits
            .lock()
            .get(&(project_id.to_string(), signal))
            .copied()
            .unwrap_or_default();
        let key_signal = self
            .key_signal_limits
            .lock()
            .get(&(ingestion_key_id.to_string(), signal))
            .copied()
            .unwrap_or_default();

        let total_key = format!("proj:{project_id}:total");
        let proj_sig_key = format!("proj:{project_id}:sig:{signal:?}");
        let key_sig_key = format!("key:{ingestion_key_id}:sig:{signal:?}");

        let mut usage = self.usage.lock();
        // Hierarchy: 1. Project total -> 2. Project per-signal -> 3. Key per-signal
        Self::check_tier(
            &mut usage,
            &total_key,
            proj_total,
            BudgetTier::ProjectTotal,
            signal,
            bytes,
            now,
        )?;
        Self::check_tier(
            &mut usage,
            &proj_sig_key,
            proj_signal,
            BudgetTier::ProjectSignal,
            signal,
            bytes,
            now,
        )?;
        Self::check_tier(
            &mut usage,
            &key_sig_key,
            key_signal,
            BudgetTier::IngestionKey,
            signal,
            bytes,
            now,
        )?;

        Self::record_usage(&mut usage, &total_key, bytes, now);
        Self::record_usage(&mut usage, &proj_sig_key, bytes, now);
        Self::record_usage(&mut usage, &key_sig_key, bytes, now);
        Ok(())
    }
}

/// Authorized context produced after steps 1–10 succeed (prior to body read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedIngest {
    /// Authenticated key policy.
    pub policy: TelemetryIngestionKeyPolicy,
    /// Resolved client origin (for public keys).
    pub resolved_client_origin: Option<String>,
}

/// HTTP refusal produced by any step of the 12-step middleware.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthRefusal {
    /// HTTP status code (`401`, `402`, `403`, `422`, `429`).
    pub status: StatusCode,
    /// Human-readable refusal message.
    pub message: String,
    /// Optional `Retry-After` header seconds.
    pub retry_after_seconds: Option<u64>,
    /// Optional structured budget/shedding refusal for protocol-specific formatting.
    pub budget_refusal: Option<BudgetRefusal>,
}

impl AuthRefusal {
    fn simple(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            retry_after_seconds: None,
            budget_refusal: None,
        }
    }

    fn from_budget(refusal: BudgetRefusal) -> Self {
        let status = match refusal.kind {
            BudgetRefusalKind::RateLimited => StatusCode::TOO_MANY_REQUESTS,
            BudgetRefusalKind::DailyBudgetExhausted => StatusCode::FORBIDDEN,
        };
        Self {
            status,
            message: refusal.message.clone(),
            retry_after_seconds: refusal.retry_after_seconds,
            budget_refusal: Some(refusal),
        }
    }
}

/// Formatted HTTP error response ready to send on the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormattedRefusalResponse {
    /// HTTP status code.
    pub status: StatusCode,
    /// `Content-Type` header value.
    pub content_type: &'static str,
    /// Additional response headers (e.g. `Retry-After`).
    pub headers: Vec<(HeaderName, HeaderValue)>,
    /// Raw response body bytes.
    pub body: Vec<u8>,
}

/// Returns `true` when the request uses OTLP protobuf content type (or omits Content-Type).
pub fn is_protobuf_request(headers: &HeaderMap) -> bool {
    match header_str(headers, "content-type") {
        None => true,
        Some(ct) => {
            let lower = ct.to_ascii_lowercase();
            lower.is_empty()
                || lower.contains("application/x-protobuf")
                || lower.contains("application/protobuf")
        }
    }
}

/// Formats an `AuthRefusal` using exact OneUptime OTLP/non-OTLP response rules:
/// - Budget/shedding refusal on OTLP/HTTP protobuf -> `Content-Type: application/x-protobuf`, raw protobuf `google.rpc.Status { code: 8, message }`.
/// - Budget/shedding refusal on OTLP/HTTP JSON -> `{"code":8,"message":"..."}`.
/// - Budget/shedding refusal on non-OTLP surface -> `{"error":...,"message":...,"resetsAt":...,"retryAfterSeconds"?:...}`.
/// - All other auth/policy/RPM refusals -> `{"error": "<message>"}` (+ `Retry-After` on 429).
pub fn format_refusal_response(
    refusal: &AuthRefusal,
    surface: TelemetryIngestSurface,
    request_headers: &HeaderMap,
) -> FormattedRefusalResponse {
    let mut headers = Vec::new();
    if let Some(secs) = refusal.retry_after_seconds {
        headers.push((http::header::RETRY_AFTER, HeaderValue::from(secs)));
    }

    if let Some(budget) = &refusal.budget_refusal {
        if surface.is_otlp_http() {
            if is_protobuf_request(request_headers) {
                return FormattedRefusalResponse {
                    status: refusal.status,
                    content_type: "application/x-protobuf",
                    headers,
                    body: encode_google_rpc_status(
                        GRPC_RESOURCE_EXHAUSTED_CODE,
                        &budget.message,
                        None,
                    ),
                };
            }
            let json = serde_json::json!({
                "code": GRPC_RESOURCE_EXHAUSTED_CODE,
                "message": budget.message,
            });
            return FormattedRefusalResponse {
                status: refusal.status,
                content_type: "application/json",
                headers,
                body: serde_json::to_vec(&json).unwrap_or_default(),
            };
        }

        let mut obj = serde_json::Map::new();
        obj.insert(
            "error".to_string(),
            serde_json::Value::String(match budget.kind {
                BudgetRefusalKind::RateLimited => "rate-limited".to_string(),
                BudgetRefusalKind::DailyBudgetExhausted => "daily-budget-exhausted".to_string(),
            }),
        );
        obj.insert(
            "message".to_string(),
            serde_json::Value::String(budget.message.clone()),
        );
        obj.insert(
            "resetsAt".to_string(),
            serde_json::Value::String(budget.resets_at.to_rfc3339()),
        );
        if let Some(retry) = budget.retry_after_seconds {
            obj.insert("retryAfterSeconds".to_string(), serde_json::json!(retry));
        }
        return FormattedRefusalResponse {
            status: refusal.status,
            content_type: "application/json",
            headers,
            body: serde_json::to_vec(&serde_json::Value::Object(obj)).unwrap_or_default(),
        };
    }

    let json = serde_json::json!({
        "error": refusal.message,
    });
    FormattedRefusalResponse {
        status: refusal.status,
        content_type: "application/json",
        headers,
        body: serde_json::to_vec(&json).unwrap_or_default(),
    }
}

/// Runs steps 1–10 of the exact 12-step `OtelRequestMiddleware` / `TelemetryIngest`
/// gate BEFORE reading the request body.
///
/// Order:
/// 1. Missing token -> `401`
/// 2. Unknown / revoked token -> `401`
/// 3. Billing refusal -> `402`, Blocked project -> `403`
/// 4. Disabled key -> `422`
/// 5. Expired key -> `401`
/// 6. Browser key: surface allowlist + origin allowlist (empty fails closed; `rn-view-tree` on `session-replay` synthesizes `app://`) -> `422`
/// 7. Mobile key: surface allowlist + reject `Origin` header (+ replay app/recorder checks) -> `422`
/// 8. Service-pinned key rejected on identity registration surfaces -> `422`
/// 9. Per-key RPM limit (fails open if counter unavailable) -> `429` + `Retry-After`
/// 10. In-memory queue shedding -> `429` + `Retry-After`
#[allow(clippy::too_many_arguments)]
pub async fn authorize_before_body(
    headers: &HeaderMap,
    surface: TelemetryIngestSurface,
    key_lookup: &dyn KeyLookup,
    rpm_limiter: &dyn RpmRateLimiter,
    shedder: &dyn QueueShedder,
    now: DateTime<Utc>,
) -> Result<AuthorizedIngest, AuthRefusal> {
    // Step 1: Missing token -> 401
    let Some(token) = extract_ingestion_token(headers) else {
        return Err(AuthRefusal::simple(
            StatusCode::UNAUTHORIZED,
            MISSING_INGESTION_TOKEN_MESSAGE,
        ));
    };

    // Steps 2 & 3: Resolve key (unknown/revoked -> 401, billing -> 402, blocked -> 403)
    let policy = match key_lookup.lookup(&token).await {
        KeyLookupOutcome::Found(policy) => policy,
        KeyLookupOutcome::NotFound => {
            return Err(AuthRefusal::simple(
                StatusCode::UNAUTHORIZED,
                INVALID_INGESTION_TOKEN_MESSAGE,
            ));
        }
        KeyLookupOutcome::PaymentRequired(msg) => {
            return Err(AuthRefusal::simple(StatusCode::PAYMENT_REQUIRED, msg));
        }
        KeyLookupOutcome::ProjectBlocked(msg) => {
            return Err(AuthRefusal::simple(StatusCode::FORBIDDEN, msg));
        }
    };

    // Step 4: Disabled key -> 422
    if !policy.is_enabled {
        return Err(AuthRefusal::simple(
            StatusCode::UNPROCESSABLE_ENTITY,
            DISABLED_INGESTION_KEY_MESSAGE,
        ));
    }

    // Step 5: Expired key -> 401
    if policy.is_expired_at(now) {
        return Err(AuthRefusal::simple(
            StatusCode::UNAUTHORIZED,
            EXPIRED_INGESTION_KEY_MESSAGE,
        ));
    }

    let resolved_client_origin =
        resolve_telemetry_client_origin(headers, surface, policy.key_type.is_public());

    // Step 6: Browser key surface + origin allowlist (empty fails closed) -> 422
    if policy.key_type == TelemetryIngestionKeyType::Browser {
        if !surface.is_browser_allowed() {
            return Err(AuthRefusal::simple(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "A browser ingestion key cannot be used for {}. Use a server ingestion key.",
                    surface.readable_name()
                ),
            ));
        }
        match resolved_client_origin.as_deref() {
            None | Some("") => {
                return Err(AuthRefusal::simple(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "This request did not send an Origin header, so it cannot be checked against the allowed origins of this browser ingestion key. Use a mobile ingestion key in a mobile app, and a server ingestion key on a server.",
                ));
            }
            Some(origin) => {
                if policy.allowed_origins.is_empty()
                    || !OriginAllowList::matches(origin, &policy.allowed_origins)
                {
                    return Err(AuthRefusal::simple(
                        StatusCode::UNPROCESSABLE_ENTITY,
                        format!("Origin {origin} is not allowed for this browser ingestion key."),
                    ));
                }
            }
        }
    }

    // Step 7: Mobile key surface + reject Origin header (+ replay checks) -> 422
    if policy.key_type == TelemetryIngestionKeyType::Mobile {
        if !surface.is_mobile_allowed() {
            return Err(AuthRefusal::simple(
                StatusCode::UNPROCESSABLE_ENTITY,
                format!(
                    "A mobile ingestion key cannot be used for {}: it sends only a mobile app's OTLP traces, logs and metrics over HTTP, and its session replays. Use a server ingestion key here.",
                    surface.readable_name()
                ),
            ));
        }
        if header_non_empty(headers, "origin").is_some() {
            return Err(AuthRefusal::simple(
                StatusCode::UNPROCESSABLE_ENTITY,
                "A mobile ingestion key cannot be used from a web page: this request sent an Origin header, which only a browser sends. Use a browser ingestion key in a web page.",
            ));
        }
        if surface == TelemetryIngestSurface::SessionReplay {
            let recorder = header_str(headers, HEADER_SESSION_REPLAY_RECORDER_KIND)
                .map(str::trim)
                .unwrap_or("");
            if recorder != "rn-view-tree" {
                return Err(AuthRefusal::simple(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "A mobile ingestion key can send session replays only from a React Native app's recorder. Use a browser ingestion key in a web page.",
                ));
            }
            let pinned = policy
                .pinned_service_name
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .to_ascii_lowercase();
            let app_id = header_str(headers, HEADER_SESSION_REPLAY_APP_ID)
                .map(str::trim)
                .unwrap_or("")
                .to_ascii_lowercase();
            if pinned.is_empty() || pinned != app_id {
                return Err(AuthRefusal::simple(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "A mobile ingestion key can send session replays only for the app it is pinned to. Set the recorder's appIdentifier to the key's Pinned Service Name, or send with that app's own mobile ingestion key.",
                ));
            }
        }
    }

    // Step 8: Service-pinned key rejected on identity registration surfaces -> 422
    if surface.is_identity_registration()
        && policy
            .pinned_service_name
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
    {
        let msg = if surface == TelemetryIngestSurface::ResourceAiAgent {
            format!(
                "This telemetry ingestion key is pinned to a single service, so it cannot be used for {}: that grants access to your infrastructure, not to one service's telemetry. Use an unpinned server ingestion key for the AI agent.",
                surface.readable_name()
            )
        } else {
            format!(
                "This telemetry ingestion key is pinned to a single service, so it cannot be used for {}: that grants access to a Kubernetes cluster, not to one service's telemetry. Use an unpinned server ingestion key for the Kubernetes agent.",
                surface.readable_name()
            )
        };
        return Err(AuthRefusal::simple(StatusCode::UNPROCESSABLE_ENTITY, msg));
    }

    // Step 9: Per-key RPM limit (fails open if counter unavailable) -> 429 + Retry-After
    if let Some(rpm_limit) = policy.effective_rpm_limit(Some(surface)) {
        match rpm_limiter
            .consume(&policy.ingestion_key_id, rpm_limit)
            .await
        {
            RpmDecision::Allowed | RpmDecision::CounterUnavailable => {}
            RpmDecision::RateLimited {
                retry_after_seconds,
            } => {
                return Err(AuthRefusal {
                    status: StatusCode::TOO_MANY_REQUESTS,
                    message: RATE_LIMITED_INGESTION_KEY_MESSAGE.to_string(),
                    retry_after_seconds: Some(retry_after_seconds),
                    budget_refusal: None,
                });
            }
        }
    }

    // Step 10: In-memory queue shedding -> 429 + Retry-After
    if let Some(signal) = surface.budget_signal() {
        if let Some(shed_refusal) = shedder.check_shed(&policy.project_id, signal) {
            return Err(AuthRefusal::from_budget(shed_refusal));
        }
    }

    Ok(AuthorizedIngest {
        policy,
        resolved_client_origin,
    })
}

/// Runs step 12 (ingestion budget hierarchy) AFTER step 11 (body read & decompression).
pub async fn authorize_budget_after_body(
    authorized: &AuthorizedIngest,
    signal: BudgetSignal,
    body_bytes: u64,
    budget_gate: &dyn IngestionBudgetGate,
) -> Result<(), AuthRefusal> {
    budget_gate
        .admit(
            &authorized.policy.project_id,
            &authorized.policy.ingestion_key_id,
            signal,
            body_bytes,
        )
        .await
        .map_err(AuthRefusal::from_budget)
}

/// Response payload for `GET /otlp/v1/validate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValidateTokenResponse {
    /// Whether a token header was supplied.
    pub token_provided: bool,
    /// Whether ingest would accept this key.
    pub valid: bool,
    /// Project ID (deliberately omitted when unknown, disabled, or expired).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// Key type (present when the token resolved).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key_type: Option<TelemetryIngestionKeyType>,
    /// Enabled flag (present when the token resolved).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_enabled: Option<bool>,
    /// Expired flag (present when the token resolved).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_expired: Option<bool>,
    /// Actionable diagnostic message.
    pub message: String,
}

/// Evaluates `GET /otlp/v1/validate`, returning exact `(StatusCode, ValidateTokenResponse)`
/// and omitting `projectId` whenever the key is missing, unknown, disabled, or expired.
pub async fn evaluate_validate_endpoint(
    headers: &HeaderMap,
    key_lookup: &dyn KeyLookup,
    now: DateTime<Utc>,
) -> (StatusCode, ValidateTokenResponse) {
    let Some(token) = extract_ingestion_token(headers) else {
        return (
            StatusCode::UNAUTHORIZED,
            ValidateTokenResponse {
                token_provided: false,
                valid: false,
                project_id: None,
                key_type: None,
                is_enabled: None,
                is_expired: None,
                message: "No ingestion token provided. Send it in the x-oneuptime-token header."
                    .to_string(),
            },
        );
    };

    let policy = match key_lookup.lookup(&token).await {
        KeyLookupOutcome::Found(policy) => policy,
        KeyLookupOutcome::NotFound => {
            return (
                StatusCode::UNAUTHORIZED,
                ValidateTokenResponse {
                    token_provided: true,
                    valid: false,
                    project_id: None,
                    key_type: None,
                    is_enabled: None,
                    is_expired: None,
                    message: "This ingestion token is unknown or has been revoked. Create or copy a live key from Project Settings > Telemetry & APM > Ingestion Keys, then re-deploy the agent with it.".to_string(),
                },
            );
        }
        KeyLookupOutcome::PaymentRequired(msg) => {
            return (
                StatusCode::PAYMENT_REQUIRED,
                ValidateTokenResponse {
                    token_provided: true,
                    valid: false,
                    project_id: None,
                    key_type: None,
                    is_enabled: None,
                    is_expired: None,
                    message: msg,
                },
            );
        }
        KeyLookupOutcome::ProjectBlocked(msg) => {
            return (
                StatusCode::FORBIDDEN,
                ValidateTokenResponse {
                    token_provided: true,
                    valid: false,
                    project_id: None,
                    key_type: None,
                    is_enabled: None,
                    is_expired: None,
                    message: msg,
                },
            );
        }
    };

    let is_expired = policy.is_expired_at(now);
    if !policy.is_enabled || is_expired {
        return (
            StatusCode::UNAUTHORIZED,
            ValidateTokenResponse {
                token_provided: true,
                valid: false,
                project_id: None,
                key_type: Some(policy.key_type),
                is_enabled: Some(policy.is_enabled),
                is_expired: Some(is_expired),
                message: if !policy.is_enabled {
                    "This ingestion key has been disabled. Re-enable it, or create a new key, in Project Settings > Telemetry & APM > Ingestion Keys.".to_string()
                } else {
                    "This ingestion key has expired. Extend its expiry, or create a new key, in Project Settings > Telemetry & APM > Ingestion Keys.".to_string()
                },
            },
        );
    }

    let message = match policy.key_type {
        TelemetryIngestionKeyType::Browser => "Ingestion token is valid, but it is a BROWSER ingestion key. It is accepted only from a browser, only from one of its allowed origins, and only for OTLP traces, logs and metrics, session replays, and events from a Sentry browser SDK. Use a server ingestion key in a collector, an agent, or any backend service.",
        TelemetryIngestionKeyType::Mobile => "Ingestion token is valid. It is a MOBILE ingestion key: it is accepted only from a mobile app, without an Origin header, and only for OTLP traces, logs and metrics over HTTP and the app's session replays, all filed under the app it is pinned to. Use a server ingestion key in a collector, an agent, or any backend service, and a browser ingestion key in a web page.",
        TelemetryIngestionKeyType::Server => "Ingestion token is valid.",
    };

    (
        StatusCode::OK,
        ValidateTokenResponse {
            token_provided: true,
            valid: true,
            project_id: Some(policy.project_id),
            key_type: Some(policy.key_type),
            is_enabled: Some(policy.is_enabled),
            is_expired: Some(false),
            message: message.to_string(),
        },
    )
}

// ============================================================================
// Pure-Rust Protobuf Encoder for `google.rpc.Status` + `google.rpc.RetryInfo`
// ============================================================================

fn encode_varint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 0x80 {
        out.push(((value as u8) & 0x7f) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

fn encode_varint_field(field_number: u32, value: u64, out: &mut Vec<u8>) {
    if value == 0 {
        return;
    }
    encode_varint(u64::from(field_number) << 3, out);
    encode_varint(value, out);
}

fn encode_bytes_field(field_number: u32, value: &[u8], out: &mut Vec<u8>) {
    encode_varint((u64::from(field_number) << 3) | 2, out);
    encode_varint(value.len() as u64, out);
    out.extend_from_slice(value);
}

/// Encodes a `google.rpc.RetryInfo { Duration retry_delay = 1; }` protobuf message.
pub fn encode_retry_info(retry_delay_seconds: u64) -> Vec<u8> {
    let mut duration = Vec::new();
    encode_varint_field(1, retry_delay_seconds, &mut duration);
    let mut out = Vec::new();
    encode_bytes_field(1, &duration, &mut out);
    out
}

/// Encodes a `google.rpc.Status { int32 code = 1; string message = 2; repeated Any details = 3; }`
/// protobuf message with optional `google.rpc.RetryInfo` detail.
pub fn encode_google_rpc_status(
    code: u32,
    message: &str,
    retry_delay_seconds: Option<u64>,
) -> Vec<u8> {
    let mut out = Vec::new();
    encode_varint_field(1, u64::from(code), &mut out);
    encode_bytes_field(2, message.as_bytes(), &mut out);

    if let Some(secs) = retry_delay_seconds {
        if secs > 0 {
            let mut any_msg = Vec::new();
            encode_bytes_field(1, RETRY_INFO_TYPE_URL.as_bytes(), &mut any_msg);
            encode_bytes_field(2, &encode_retry_info(secs), &mut any_msg);
            encode_bytes_field(3, &any_msg, &mut out);
        }
    }

    out
}
