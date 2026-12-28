//! Exact 12-step `OtelRequestMiddleware` / `TelemetryIngest` authentication,
//! key-policy, origin-allowlist, per-key RPM, queue shedding, ingestion budget
//! hierarchy, `/otlp/v1/validate`, and `TelemetryIngestionDisabled` gate.

pub(super) use crate::ingest_attribution::BatchAttribution;
pub(super) use crate::ingest_refusals::{
    count_budget_refusal, count_key_refusal, count_unknown_key_refusal,
    TelemetryIngestRefusalReason, UnknownIngestionKeyRefusal,
};
pub(super) use crate::key_rate_limit::check_key_rate;
pub(super) use crate::key_refusals::RefusedKey;
pub(super) use async_trait::async_trait;
pub(super) use chrono::{DateTime, Duration as ChronoDuration, TimeZone, Utc};
pub(super) use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
pub(super) use parking_lot::Mutex;
pub(super) use serde::{Deserialize, Serialize};
pub(super) use std::collections::HashMap;
pub(super) use std::sync::atomic::{AtomicBool, Ordering};

mod stores;

pub use stores::*;

/// Primary OTLP ingestion key header.
pub const HEADER_ONEUPTIME_TOKEN: &str = "x-oneuptime-token";
/// Secondary OTLP ingestion key header.
pub const HEADER_ONEUPTIME_SERVICE_TOKEN: &str = "x-oneuptime-service-token";
/// Tertiary OTLP ingestion key header.
pub const HEADER_ONEUPTIME_INGESTION_KEY: &str = "x-oneuptime-ingestion-key";
/// Session replay recorder kind header (`rn-view-tree` for React Native):
/// Node's `SESSION_REPLAY_RECORDER_KIND_HEADER`.
pub const HEADER_SESSION_REPLAY_RECORDER_KIND: &str = "x-oneuptime-replay-recorder-kind";
/// Session replay mobile app identifier header (reverse-DNS bundle/package ID):
/// Node's `SESSION_REPLAY_MOBILE_APP_IDENTIFIER_HEADER`.
pub const HEADER_SESSION_REPLAY_MOBILE_APP_ID: &str = "x-oneuptime-mobile-app-identifier";
/// Session replay RUM app identifier header: Node's `SESSION_REPLAY_APP_IDENTIFIER_HEADER`.
pub const HEADER_SESSION_REPLAY_APP_ID: &str = "x-oneuptime-app-identifier";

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
/// What Node answers a failure nothing explains, such as a key lookup
/// PostgreSQL did not answer (`UNEXPLAINED_ERROR_MESSAGES.server`).
pub const UNEXPLAINED_SERVER_ERROR_MESSAGE: &str =
    "The server ran into a problem it could not explain, so this did not finish. Try again in a moment.";

/// gRPC `RESOURCE_EXHAUSTED` status code (8).
pub const GRPC_RESOURCE_EXHAUSTED_CODE: u32 = 8;
/// Protobuf type URL for `google.rpc.RetryInfo`.
pub const RETRY_INFO_TYPE_URL: &str = "type.googleapis.com/google.rpc.RetryInfo";

/// Bytes per GiB used for daily ingestion budgets.
pub const BYTES_PER_GIB: u64 = 1024 * 1024 * 1024;
/// Bytes per MiB used for per-second rate limits.
pub const BYTES_PER_MIB: u64 = 1024 * 1024;

/// Every distinct ingest endpoint family that accepts a `TelemetryIngestionKey`:
/// Node's `TelemetryIngestSurface`, in its order.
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
    /// Session replay chunk ingest, and product analytics events.
    SessionReplay,
    /// Source map uploads.
    SourceMap,
    /// An iOS app's dSYMs, uploaded after a build.
    Dsym,
    /// Syslog ingest.
    Syslog,
    /// Fluentd / Fluent Bit ingest.
    Fluent,
    /// Vercel log drains.
    VercelLogDrain,
    /// Pyroscope profiles.
    Pyroscope,
    /// Kubernetes cost allocations.
    KubernetesCost,
    /// Change events.
    ChangeEvents,
    /// OpenLineage run events.
    OpenLineage,
    /// A dbt project's manifest and run results.
    DbtArtifacts,
    /// Fivetran's and Airbyte's sync webhooks.
    SyncWebhooks,
    /// Security events ingest.
    SecurityEvents,
    /// Prometheus remote write.
    PrometheusRemoteWrite,
    /// Loki's push API.
    Loki,
    /// Splunk's HTTP Event Collector.
    SplunkHec,
    /// The Datadog Agent's and HTTP API's intake.
    Datadog,
    /// Sentry envelopes / events.
    Sentry,
    /// OTLP over gRPC (`:4317`).
    Grpc,
    /// MQTT ingest.
    Mqtt,
    /// Kubernetes agent Runner identity registration.
    KubernetesAgentRunner,
    /// Kubernetes AI agent identity registration.
    KubernetesAiAgent,
    /// Infrastructure / resource AI agent identity registration.
    ResourceAiAgent,
    /// A host's OpAMP supervisor (host collector management).
    HostCollectorManagement,
    /// The Android agent's log sessions.
    AndroidAgentLogSessions,
}

impl TelemetryIngestSurface {
    /// Every surface, in Node's order.
    pub const ALL: [Self; 29] = [
        Self::OtelTraces,
        Self::OtelLogs,
        Self::OtelMetrics,
        Self::OtelProfiles,
        Self::SessionReplay,
        Self::SourceMap,
        Self::Dsym,
        Self::Syslog,
        Self::Fluent,
        Self::VercelLogDrain,
        Self::Pyroscope,
        Self::KubernetesCost,
        Self::ChangeEvents,
        Self::OpenLineage,
        Self::DbtArtifacts,
        Self::SyncWebhooks,
        Self::SecurityEvents,
        Self::PrometheusRemoteWrite,
        Self::Loki,
        Self::SplunkHec,
        Self::Datadog,
        Self::Sentry,
        Self::Grpc,
        Self::Mqtt,
        Self::KubernetesAgentRunner,
        Self::KubernetesAiAgent,
        Self::ResourceAiAgent,
        Self::HostCollectorManagement,
        Self::AndroidAgentLogSessions,
    ];

    /// Stable wire/log slug for the surface (the Node enum's value).
    pub fn as_slug(self) -> &'static str {
        match self {
            Self::OtelTraces => "otel-traces",
            Self::OtelLogs => "otel-logs",
            Self::OtelMetrics => "otel-metrics",
            Self::OtelProfiles => "otel-profiles",
            Self::SessionReplay => "session-replay",
            Self::SourceMap => "source-map",
            Self::Dsym => "dsym",
            Self::Syslog => "syslog",
            Self::Fluent => "fluent",
            Self::VercelLogDrain => "vercel-log-drain",
            Self::Pyroscope => "pyroscope",
            Self::KubernetesCost => "kubernetes-cost",
            Self::ChangeEvents => "change-events",
            Self::OpenLineage => "openlineage",
            Self::DbtArtifacts => "dbt-artifacts",
            Self::SyncWebhooks => "sync-webhooks",
            Self::SecurityEvents => "security-events",
            Self::PrometheusRemoteWrite => "prometheus-remote-write",
            Self::Loki => "loki",
            Self::SplunkHec => "splunk-hec",
            Self::Datadog => "datadog",
            Self::Sentry => "sentry",
            Self::Grpc => "grpc",
            Self::Mqtt => "mqtt",
            Self::KubernetesAgentRunner => "kubernetes-agent-runner",
            Self::KubernetesAiAgent => "kubernetes-ai-agent",
            Self::ResourceAiAgent => "resource-ai-agent",
            Self::HostCollectorManagement => "host-collector-management",
            Self::AndroidAgentLogSessions => "android-agent-log-sessions",
        }
    }

    /// Human-readable surface name used in refusal messages
    /// (`getIngestSurfaceReadableName`).
    pub fn readable_name(self) -> &'static str {
        match self {
            Self::OtelTraces => "OTLP trace ingest",
            Self::OtelLogs => "OTLP log ingest",
            Self::OtelMetrics => "OTLP metric ingest",
            Self::OtelProfiles => "OTLP profile ingest",
            Self::SessionReplay => "session replay ingest",
            Self::SourceMap => "source map upload",
            Self::Dsym => "dSYM upload",
            Self::Syslog => "syslog ingest",
            Self::Fluent => "Fluentd / Fluent Bit ingest",
            Self::VercelLogDrain => "Vercel log drain ingest",
            Self::Pyroscope => "Pyroscope profile ingest",
            Self::KubernetesCost => "Kubernetes cost ingest",
            Self::ChangeEvents => "change event ingest",
            Self::OpenLineage => "OpenLineage event ingest",
            Self::DbtArtifacts => "dbt artifacts upload",
            Self::SyncWebhooks => "Fivetran and Airbyte sync webhooks",
            Self::SecurityEvents => "security event ingest",
            Self::PrometheusRemoteWrite => "Prometheus remote write",
            Self::Loki => "Loki push",
            Self::SplunkHec => "Splunk HTTP Event Collector",
            Self::Datadog => "Datadog intake",
            Self::Sentry => "Sentry ingest",
            Self::Grpc => "gRPC ingest",
            Self::Mqtt => "MQTT ingest",
            Self::KubernetesAgentRunner => "Kubernetes agent Runner registration",
            Self::KubernetesAiAgent => "Kubernetes AI agent registration",
            Self::ResourceAiAgent => "infrastructure AI agent registration",
            Self::HostCollectorManagement => "host collector management (OpAMP)",
            Self::AndroidAgentLogSessions => "Android agent log sessions",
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

    /// Whether this surface writes project-wide, cluster-wide, or identity data
    /// rather than one service's telemetry, and therefore forbids service-pinned
    /// server ingestion keys.
    pub fn forbids_pinned_key(self) -> bool {
        self.is_identity_registration()
            || matches!(
                self,
                Self::SecurityEvents
                    | Self::KubernetesCost
                    | Self::OpenLineage
                    | Self::DbtArtifacts
                    | Self::SyncWebhooks
                    | Self::AndroidAgentLogSessions
                    | Self::Mqtt
            )
    }

    /// Whether this surface is one of the 4 OTLP/HTTP endpoints (uses `google.rpc.Status` error bodies).
    pub fn is_otlp_http(self) -> bool {
        matches!(
            self,
            Self::OtelTraces | Self::OtelLogs | Self::OtelMetrics | Self::OtelProfiles
        )
    }

    /// Signal metered against ingestion budgets for this surface
    /// (`getTelemetryIngestionBudgetSignalForSurface`). Splunk HEC, Datadog
    /// and Sentry may carry several signals in one request, so each part is
    /// counted on its own and the surface names none.
    pub fn budget_signal(self) -> Option<BudgetSignal> {
        match self {
            Self::OtelTraces => Some(BudgetSignal::Traces),
            Self::OtelLogs | Self::Fluent | Self::Syslog | Self::VercelLogDrain | Self::Loki => {
                Some(BudgetSignal::Logs)
            }
            Self::OtelMetrics | Self::PrometheusRemoteWrite => Some(BudgetSignal::Metrics),
            Self::OtelProfiles | Self::Pyroscope => Some(BudgetSignal::Profiles),
            Self::SecurityEvents => Some(BudgetSignal::SecurityEvents),
            Self::SessionReplay
            | Self::SourceMap
            | Self::Dsym
            | Self::KubernetesCost
            | Self::ChangeEvents
            | Self::OpenLineage
            | Self::DbtArtifacts
            | Self::SyncWebhooks
            | Self::SplunkHec
            | Self::Datadog
            | Self::Sentry
            | Self::Grpc
            | Self::Mqtt
            | Self::KubernetesAgentRunner
            | Self::KubernetesAiAgent
            | Self::ResourceAiAgent
            | Self::HostCollectorManagement
            | Self::AndroidAgentLogSessions => None,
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
    /// Every budgeted signal, in Node's order.
    pub const ALL: [Self; 5] = [
        Self::Logs,
        Self::Traces,
        Self::Metrics,
        Self::Profiles,
        Self::SecurityEvents,
    ];

    /// Stable Valkey / metric slug (`getTelemetryIngestionBudgetSignalSlug`).
    pub fn slug(self) -> &'static str {
        match self {
            Self::Logs => "logs",
            Self::Traces => "traces",
            Self::Metrics => "metrics",
            Self::Profiles => "profiles",
            Self::SecurityEvents => "security-events",
        }
    }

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

/// The ceiling a key of `key_type` whose own is `explicit` is held to on
/// `surface`, `None` for none (`getEffectiveRequestsPerMinuteLimit`): its
/// own when it has one; a browser or mobile key's default, as such a key is
/// published; and on an identity registration surface, that surface's.
pub fn effective_requests_per_minute_limit(
    explicit: Option<u64>,
    key_type: TelemetryIngestionKeyType,
    surface: Option<TelemetryIngestSurface>,
) -> Option<u64> {
    if let Some(explicit) = explicit.filter(|limit| *limit > 0) {
        return Some(explicit);
    }
    match key_type {
        TelemetryIngestionKeyType::Browser => Some(DEFAULT_BROWSER_KEY_RPM),
        TelemetryIngestionKeyType::Mobile => Some(DEFAULT_MOBILE_KEY_RPM),
        TelemetryIngestionKeyType::Server => surface
            .filter(|surface| surface.is_identity_registration())
            .map(|_| DEFAULT_IDENTITY_REGISTRATION_RPM),
    }
}

impl TelemetryIngestionKeyPolicy {
    /// Computes the effective per-minute request ceiling, or `None` for unlimited.
    pub fn effective_rpm_limit(&self, surface: Option<TelemetryIngestSurface>) -> Option<u64> {
        effective_requests_per_minute_limit(self.requests_per_minute_limit, self.key_type, surface)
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
    #[cfg(any(test, feature = "testkit"))]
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

    if parse_session_replay_recorder_kind(headers) != Some("rn-view-tree") {
        return None;
    }

    let mobile_app_id = header_non_empty(headers, HEADER_SESSION_REPLAY_MOBILE_APP_ID)?;
    OriginAllowList::mobile_app_origin(&mobile_app_id)
}

/// `getOriginRefusalMessage`: a browser key's request that sent no Origin.
pub const BROWSER_KEY_WITHOUT_ORIGIN_MESSAGE: &str = "This request did not send an Origin header, so it cannot be checked against the allowed origins of this browser ingestion key. Use a mobile ingestion key in a mobile app, and a server ingestion key on a server.";
/// `getMobileKeyRefusalMessage`: a mobile key's request sent from a web page.
pub const MOBILE_KEY_FROM_WEB_PAGE_MESSAGE: &str = "A mobile ingestion key cannot be used from a web page: this request sent an Origin header, which only a browser sends. Use a browser ingestion key in a web page.";
/// `MOBILE_KEY_SESSION_REPLAY_WEB_RECORDER_MESSAGE`: a mobile key's replay
/// that is not from the React Native recorder.
pub const MOBILE_KEY_SESSION_REPLAY_WEB_RECORDER_MESSAGE: &str = "A mobile ingestion key can send session replays only from a React Native app's recorder. Use a browser ingestion key in a web page.";
/// `MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE`: a mobile key's replay for
/// an app other than the one it is pinned to.
pub const MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE: &str = "A mobile ingestion key can send session replays only for the app it is pinned to. Set the recorder's appIdentifier to the key's Pinned Service Name, or send with that app's own mobile ingestion key.";
/// A browser key's session replay, or product analytics events, for an application other than
/// the one it is pinned to.
pub const BROWSER_KEY_OTHER_APP_MESSAGE: &str = "This browser ingestion key can send session replays and product analytics events only for the application it is pinned to. Set the recorder's appIdentifier to the key's Pinned Service Name, or send with a key of the application you record.";

/// Refusal message when a service-pinned server ingestion key is used on a surface
/// that writes project-wide, cluster-wide, or identity data rather than one service's
/// telemetry, or `None` when the surface accepts service-pinned keys (or applies its own
/// dedicated pinned-service enforcement).
pub fn pinned_key_refusal_message(surface: TelemetryIngestSurface) -> Option<String> {
    if !surface.forbids_pinned_key() {
        return None;
    }
    let message = match surface {
        TelemetryIngestSurface::ResourceAiAgent => format!(
            "This telemetry ingestion key is pinned to a single service, so it cannot be used for {}: that grants access to your infrastructure, not to one service's telemetry. Use an unpinned server ingestion key for the AI agent.",
            surface.readable_name()
        ),
        TelemetryIngestSurface::KubernetesAgentRunner
        | TelemetryIngestSurface::KubernetesAiAgent => format!(
            "This telemetry ingestion key is pinned to a single service, so it cannot be used for {}: that grants access to a Kubernetes cluster, not to one service's telemetry. Use an unpinned server ingestion key for the Kubernetes agent.",
            surface.readable_name()
        ),
        _ => format!(
            "This telemetry ingestion key is pinned to a single service, so it cannot be used for {}: that writes project-wide data rather than one service's telemetry. Use an unpinned server ingestion key.",
            surface.readable_name()
        ),
    };
    Some(message)
}
/// What Node's refusals call a route that names no surface.
pub const UNNAMED_SURFACE_READABLE_NAME: &str = "this ingest endpoint";

/// `parseSessionReplayRecorderKindHeader`: no header is the DOM recorder,
/// `dom` and `rn-view-tree` are themselves, anything else is no recorder
/// OneUptime knows (`None`).
pub fn parse_session_replay_recorder_kind(headers: &HeaderMap) -> Option<&'static str> {
    match headers
        .get(HEADER_SESSION_REPLAY_RECORDER_KIND)
        .map(HeaderValue::as_bytes)
    {
        None | Some(b"dom") => Some("dom"),
        Some(b"rn-view-tree") => Some("rn-view-tree"),
        Some(_) => None,
    }
}

/// `isMobileKeyPinnedToApp`: the key names an app, and it is the one the
/// request names, in any case.
pub fn is_mobile_key_pinned_to_app(
    pinned_service_name: Option<&str>,
    app_identifier: Option<&str>,
) -> bool {
    let pinned = pinned_service_name.unwrap_or("").trim().to_lowercase();
    let named = app_identifier.unwrap_or("").trim().to_lowercase();
    !pinned.is_empty() && pinned == named
}

/// Whether a browser key is pinned to one application and the request names another, compared as
/// a mobile key's app is. A key without a pinned name is every application's, and a request that
/// names none is told so by its route.
pub fn is_browser_key_pinned_to_another_app(
    pinned_service_name: Option<&str>,
    app_identifier: Option<&str>,
) -> bool {
    let is_named = |name: Option<&str>| name.is_some_and(|name| !name.trim().is_empty());
    is_named(pinned_service_name)
        && is_named(app_identifier)
        && !is_mobile_key_pinned_to_app(pinned_service_name, app_identifier)
}

/// `getMobileKeySessionReplayRefusalMessage`: why a mobile key may not send
/// this replay, or `None` when it may. Only the React Native recorder, and
/// only for the app the key is pinned to.
pub fn mobile_key_session_replay_refusal(
    pinned_service_name: Option<&str>,
    app_identifier: Option<&str>,
    recorder_kind: Option<&str>,
) -> Option<&'static str> {
    if recorder_kind != Some("rn-view-tree") {
        return Some(MOBILE_KEY_SESSION_REPLAY_WEB_RECORDER_MESSAGE);
    }
    if !is_mobile_key_pinned_to_app(pinned_service_name, app_identifier) {
        return Some(MOBILE_KEY_SESSION_REPLAY_OTHER_APP_MESSAGE);
    }
    None
}

/// `getMobileKeySurfaceRefusalMessage`: a mobile key on a surface it may not
/// write to (`None` is a route that names no surface).
pub fn mobile_key_surface_refusal_message(surface: Option<TelemetryIngestSurface>) -> String {
    let name = surface.map_or(
        UNNAMED_SURFACE_READABLE_NAME,
        TelemetryIngestSurface::readable_name,
    );
    format!(
        "A mobile ingestion key cannot be used for {name}: it sends only a mobile app's OTLP traces, logs and metrics over HTTP, and its session replays. Use a server ingestion key here."
    )
}

/// The refusal of a browser key on a surface it may not write to.
pub fn browser_key_surface_refusal_message(surface: TelemetryIngestSurface) -> String {
    format!(
        "A browser ingestion key cannot be used for {}. Use a server ingestion key.",
        surface.readable_name()
    )
}

/// `getOriginRefusalMessage`: why a browser key may not send from the
/// request's origin (as `resolve_telemetry_client_origin` resolved it), or
/// `None` when it may. An empty allow list admits no origin.
pub fn browser_key_origin_refusal(
    origin: Option<&str>,
    allowed_origins: &[String],
) -> Option<String> {
    match origin.filter(|o| !o.is_empty()) {
        None => Some(BROWSER_KEY_WITHOUT_ORIGIN_MESSAGE.to_string()),
        Some(origin) if !OriginAllowList::matches(origin, allowed_origins) => Some(format!(
            "Origin {origin} is not allowed for this browser ingestion key."
        )),
        Some(_) => None,
    }
}

/// Why a browser key may not send this request, by the reason it is counted under and in words,
/// or `None` when it may. Only the surfaces a web page sends to, only from an origin the key
/// allows, and, pinned to one application, session replays and product analytics events only of
/// that one (what it sends over OTLP is filed under the pinned name).
pub fn browser_key_refusal(
    headers: &HeaderMap,
    surface: TelemetryIngestSurface,
    allowed_origins: &[String],
    pinned_service_name: Option<&str>,
) -> Option<(TelemetryIngestRefusalReason, String)> {
    if !surface.is_browser_allowed() {
        return Some((
            TelemetryIngestRefusalReason::BrowserKeyNotAllowedHere,
            browser_key_surface_refusal_message(surface),
        ));
    }
    let origin = resolve_telemetry_client_origin(headers, surface, true);
    if let Some(message) = browser_key_origin_refusal(origin.as_deref(), allowed_origins) {
        return Some((TelemetryIngestRefusalReason::OriginNotAllowed, message));
    }
    let app_identifier = header_str(headers, HEADER_SESSION_REPLAY_APP_ID);
    if surface == TelemetryIngestSurface::SessionReplay
        && is_browser_key_pinned_to_another_app(pinned_service_name, app_identifier)
    {
        return Some((
            TelemetryIngestRefusalReason::KeyPinnedToAnotherApp,
            BROWSER_KEY_OTHER_APP_MESSAGE.to_string(),
        ));
    }
    None
}

/// `getMobileKeyRefusalMessage`: why a mobile key may not send this request,
/// or `None` when it may. Only the surfaces a mobile app's SDK sends to,
/// never from a web page (an Origin header), and for session replay only
/// its own app's React Native recordings.
pub fn mobile_key_refusal_message(
    headers: &HeaderMap,
    surface: TelemetryIngestSurface,
    pinned_service_name: Option<&str>,
) -> Option<String> {
    if !surface.is_mobile_allowed() {
        return Some(mobile_key_surface_refusal_message(Some(surface)));
    }
    if header_non_empty(headers, "origin").is_some() {
        return Some(MOBILE_KEY_FROM_WEB_PAGE_MESSAGE.to_string());
    }
    if surface == TelemetryIngestSurface::SessionReplay {
        return mobile_key_session_replay_refusal(
            pinned_service_name,
            header_str(headers, HEADER_SESSION_REPLAY_APP_ID),
            parse_session_replay_recorder_kind(headers),
        )
        .map(str::to_string);
    }
    None
}

/// Authorized context produced after steps 1–10 succeed (prior to body read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthorizedIngest {
    /// Authenticated key policy.
    pub policy: TelemetryIngestionKeyPolicy,
    /// Resolved client origin (for public keys).
    pub resolved_client_origin: Option<String>,
    /// What step 12 counted the batch at, once its body is read.
    pub counted: BatchCount,
}

impl AuthorizedIngest {
    /// The same request, its batch counted at `counted`.
    pub fn counted(self, counted: BatchCount) -> Self {
        Self { counted, ..self }
    }
}

/// The field a refusal's words are answered in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalField {
    /// `{ "message": ... }`: a refusal the key guard sends itself (`Response.sendErrorResponse`).
    Message,
    /// `{ "error": ... }`: what the key lookup throws, answered by Node's
    /// Express error handler: a blocked or unpaid project, or a failure.
    Error,
}

/// Seconds senders are asked to wait before retrying when an ingestion key lookup
/// cannot reach PostgreSQL (`503 Service Unavailable`, #21746).
pub const KEY_LOOKUP_UNAVAILABLE_RETRY_AFTER_SECONDS: u64 = 5;

/// HTTP refusal produced by any step of the 12-step middleware.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthRefusal {
    /// HTTP status code (`401`, `402`, `403`, `422`, `429`, `500`).
    pub status: StatusCode,
    /// Human-readable refusal message.
    pub message: String,
    /// Optional `Retry-After` header seconds.
    pub retry_after_seconds: Option<u64>,
    /// Optional structured budget/shedding refusal for protocol-specific formatting.
    pub budget_refusal: Option<BudgetRefusal>,
    /// The field the message is answered in, when it is not a budget refusal.
    pub field: RefusalField,
}

impl AuthRefusal {
    fn simple(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
            retry_after_seconds: None,
            budget_refusal: None,
            field: RefusalField::Message,
        }
    }

    /// What a key lookup threw, answered as Node's error handler answers it.
    fn thrown(status: StatusCode, message: impl Into<String>) -> Self {
        Self {
            field: RefusalField::Error,
            ..Self::simple(status, message)
        }
    }

    /// The refusal for a lookup that did not find a usable key's answer:
    /// `None` when it found a key.
    fn of_lookup(outcome: KeyLookupOutcome) -> Result<TelemetryIngestionKeyPolicy, Option<Self>> {
        match outcome {
            KeyLookupOutcome::Found(policy) => Ok(policy),
            KeyLookupOutcome::NotFound => Err(None),
            KeyLookupOutcome::PaymentRequired(msg) => {
                Err(Some(Self::thrown(StatusCode::PAYMENT_REQUIRED, msg)))
            }
            KeyLookupOutcome::ProjectBlocked(msg) => {
                Err(Some(Self::thrown(StatusCode::FORBIDDEN, msg)))
            }
            KeyLookupOutcome::Unavailable(why) => {
                ou_runtime::requests::failed_because(&why);
                Err(Some(Self {
                    retry_after_seconds: Some(KEY_LOOKUP_UNAVAILABLE_RETRY_AFTER_SECONDS),
                    ..Self::thrown(
                        StatusCode::SERVICE_UNAVAILABLE,
                        UNEXPLAINED_SERVER_ERROR_MESSAGE,
                    )
                }))
            }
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
            field: RefusalField::Message,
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
/// - The key guard's own refusals -> `{"message": "<message>"}` (+ `Retry-After` on 429), as
///   `Response.sendErrorResponse` sends them; what the key lookup throws (a blocked or unpaid
///   project, a failure) -> `{"error": "<message>"}`, as Node's error handler answers it.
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

    let field = match refusal.field {
        RefusalField::Message => "message",
        RefusalField::Error => "error",
    };
    let mut obj = serde_json::Map::new();
    let request_ref = valid_request_id_reference(request_headers);
    if matches!(
        refusal.status,
        StatusCode::INTERNAL_SERVER_ERROR | StatusCode::SERVICE_UNAVAILABLE
    ) && refusal.message == UNEXPLAINED_SERVER_ERROR_MESSAGE
    {
        if let Some(reference) = request_ref {
            obj.insert(
                field.to_string(),
                serde_json::Value::String(format!(
                    "The server ran into a problem it could not explain, so this did not finish. Try again, and if it keeps failing, give this reference to your administrator or OneUptime support: {reference}."
                )),
            );
            obj.insert(
                "reference".to_string(),
                serde_json::Value::String(reference),
            );
        } else {
            obj.insert(
                field.to_string(),
                serde_json::Value::String(refusal.message.clone()),
            );
        }
    } else {
        obj.insert(
            field.to_string(),
            serde_json::Value::String(refusal.message.clone()),
        );
        if (500..=599).contains(&refusal.status.as_u16()) {
            if let Some(reference) = request_ref {
                obj.insert(
                    "reference".to_string(),
                    serde_json::Value::String(reference),
                );
            }
        }
    }
    FormattedRefusalResponse {
        status: refusal.status,
        content_type: "application/json",
        headers,
        body: serde_json::to_vec(&serde_json::Value::Object(obj)).unwrap_or_default(),
    }
}

fn valid_request_id_reference(headers: &HeaderMap) -> Option<String> {
    let raw = header_str(headers, "x-request-id")?.trim();
    let bytes = raw.as_bytes();
    if bytes.len() < 8 || bytes.len() > 128 {
        return None;
    }
    if !bytes[..8].iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    if !bytes[8..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
    {
        return None;
    }
    let reference: String = raw[..8].to_ascii_lowercase();
    Some(reference)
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
///
/// Each refusal of a sender is counted in `telemetry.ingest.rejected.count` as Node counted it
/// ([`crate::ingest_refusals`]): a missing or unknown key, or the reason its key was refused. A
/// key that could not be read refuses nobody, and is not counted.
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
        count_unknown_key_refusal(surface, UnknownIngestionKeyRefusal::Missing);
        return Err(AuthRefusal::simple(
            StatusCode::UNAUTHORIZED,
            MISSING_INGESTION_TOKEN_MESSAGE,
        ));
    };

    // Steps 2 & 3: Resolve key (unknown/revoked -> 401; what the lookup
    // throws: billing -> 402, blocked -> 403, a failure -> 500)
    let looked_up = key_lookup.lookup(&token).await;
    let billing = match &looked_up {
        KeyLookupOutcome::NotFound => {
            count_unknown_key_refusal(surface, UnknownIngestionKeyRefusal::Unknown);
            None
        }
        KeyLookupOutcome::PaymentRequired(_) => Some(TelemetryIngestRefusalReason::PaymentRequired),
        KeyLookupOutcome::ProjectBlocked(_) => Some(TelemetryIngestRefusalReason::ProjectBlocked),
        KeyLookupOutcome::Found(_) | KeyLookupOutcome::Unavailable(_) => None,
    };
    if let Some(reason) = billing {
        // Counted against the key the lookup refused, when it says which.
        let refused_key = key_lookup.refused_key_of(&token);
        let key = refused_key
            .as_ref()
            .map(|(project_id, ingestion_key_id)| RefusedKey {
                project_id,
                ingestion_key_id,
            });
        count_key_refusal(key, surface, reason);
    }
    let policy = AuthRefusal::of_lookup(looked_up).map_err(|refusal| {
        refusal.unwrap_or_else(|| {
            AuthRefusal::simple(StatusCode::UNAUTHORIZED, INVALID_INGESTION_TOKEN_MESSAGE)
        })
    })?;

    // The refusal of the key, counted under its reason, and against it.
    let key = RefusedKey {
        project_id: &policy.project_id,
        ingestion_key_id: &policy.ingestion_key_id,
    };
    let refused = |reason: TelemetryIngestRefusalReason, refusal: AuthRefusal| {
        count_key_refusal(Some(key), surface, reason);
        refusal
    };

    // Step 4: Disabled key -> 422
    if !policy.is_enabled {
        return Err(refused(
            TelemetryIngestRefusalReason::KeyDisabled,
            AuthRefusal::simple(
                StatusCode::UNPROCESSABLE_ENTITY,
                DISABLED_INGESTION_KEY_MESSAGE,
            ),
        ));
    }

    // Step 5: Expired key -> 401
    if policy.is_expired_at(now) {
        return Err(refused(
            TelemetryIngestRefusalReason::KeyExpired,
            AuthRefusal::simple(StatusCode::UNAUTHORIZED, EXPIRED_INGESTION_KEY_MESSAGE),
        ));
    }

    let resolved_client_origin =
        resolve_telemetry_client_origin(headers, surface, policy.key_type.is_public());

    // Step 6: Browser key surface + origin allowlist (empty fails closed) + replay's
    // application -> 422
    if policy.key_type == TelemetryIngestionKeyType::Browser {
        if let Some((reason, message)) = browser_key_refusal(
            headers,
            surface,
            &policy.allowed_origins,
            policy.pinned_service_name.as_deref(),
        ) {
            return Err(refused(
                reason,
                AuthRefusal::simple(StatusCode::UNPROCESSABLE_ENTITY, message),
            ));
        }
    }

    // Step 7: Mobile key surface + reject Origin header (+ replay checks) -> 422
    if policy.key_type == TelemetryIngestionKeyType::Mobile {
        if let Some(message) =
            mobile_key_refusal_message(headers, surface, policy.pinned_service_name.as_deref())
        {
            return Err(refused(
                TelemetryIngestRefusalReason::MobileKeyNotAllowedHere,
                AuthRefusal::simple(StatusCode::UNPROCESSABLE_ENTITY, message),
            ));
        }
    }

    // Step 8: Service-pinned key rejected on identity registration and project-wide surfaces -> 422
    if policy
        .pinned_service_name
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        if let Some(msg) = pinned_key_refusal_message(surface) {
            return Err(refused(
                TelemetryIngestRefusalReason::PinnedKeyNotAllowedHere,
                AuthRefusal::simple(StatusCode::UNPROCESSABLE_ENTITY, msg),
            ));
        }
    }

    // Step 9: Per-key RPM limit (fails open if counter unavailable) -> 429 + Retry-After
    if let Some(rpm_limit) = policy.effective_rpm_limit(Some(surface)) {
        if let Some(retry_after_seconds) =
            check_key_rate(rpm_limiter, &policy.ingestion_key_id, rpm_limit).await
        {
            return Err(refused(
                TelemetryIngestRefusalReason::KeyRequestsPerMinute,
                AuthRefusal {
                    retry_after_seconds: Some(retry_after_seconds),
                    ..AuthRefusal::simple(
                        StatusCode::TOO_MANY_REQUESTS,
                        RATE_LIMITED_INGESTION_KEY_MESSAGE,
                    )
                },
            ));
        }
    }

    // Step 10: In-memory queue shedding -> 429 + Retry-After, counted under the signal's own
    // surface.
    if let Some(signal) = surface.budget_signal() {
        if let Some(shed_refusal) = shedder.check_shed(&policy.project_id, signal) {
            count_budget_refusal(Some(key), surface, signal, &shed_refusal);
            return Err(AuthRefusal::from_budget(shed_refusal));
        }
    }

    Ok(AuthorizedIngest {
        policy,
        resolved_client_origin,
        counted: BatchCount::default(),
    })
}

/// Runs step 12 (ingestion budget hierarchy) AFTER step 11 (body read & decompression):
/// what the batch was counted at. A refusal is counted under `surface`, the one the batch came
/// by, as Node counted it.
pub async fn authorize_budget_after_body(
    authorized: &AuthorizedIngest,
    surface: TelemetryIngestSurface,
    signal: BudgetSignal,
    body_bytes: u64,
    budget_gate: &dyn IngestionBudgetGate,
) -> Result<BatchCount, AuthRefusal> {
    let charge = budget_gate
        .admit(
            &authorized.policy.project_id,
            &authorized.policy.ingestion_key_id,
            signal,
            body_bytes,
        )
        .await
        .map_err(|refusal| {
            count_budget_refusal(
                Some(RefusedKey {
                    project_id: &authorized.policy.project_id,
                    ingestion_key_id: &authorized.policy.ingestion_key_id,
                }),
                surface,
                signal,
                &refusal,
            );
            AuthRefusal::from_budget(refusal)
        })?;
    Ok(BatchCount {
        bytes: body_bytes,
        charge,
    })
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
/// What the key lookup throws (a blocked or unpaid project, a failure) is the
/// error: Node's route hands it to its error handler, which answers `{ "error" }`.
pub async fn evaluate_validate_endpoint(
    headers: &HeaderMap,
    key_lookup: &dyn KeyLookup,
    now: DateTime<Utc>,
) -> Result<(StatusCode, ValidateTokenResponse), AuthRefusal> {
    let Some(token) = extract_ingestion_token(headers) else {
        return Ok((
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
        ));
    };

    let policy = match AuthRefusal::of_lookup(key_lookup.lookup(&token).await) {
        Ok(policy) => policy,
        Err(Some(thrown)) => return Err(thrown),
        Err(None) => {
            return Ok((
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
            ));
        }
    };

    let is_expired = policy.is_expired_at(now);
    if !policy.is_enabled || is_expired {
        return Ok((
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
        ));
    }

    let message = match policy.key_type {
        TelemetryIngestionKeyType::Browser => "Ingestion token is valid, but it is a BROWSER ingestion key. It is accepted only from a browser, only from one of its allowed origins, and only for OTLP traces, logs and metrics, session replays, and events from a Sentry browser SDK. Use a server ingestion key in a collector, an agent, or any backend service.",
        TelemetryIngestionKeyType::Mobile => "Ingestion token is valid. It is a MOBILE ingestion key: it is accepted only from a mobile app, without an Origin header, and only for OTLP traces, logs and metrics over HTTP and the app's session replays, all filed under the app it is pinned to. Use a server ingestion key in a collector, an agent, or any backend service, and a browser ingestion key in a web page.",
        TelemetryIngestionKeyType::Server => "Ingestion token is valid.",
    };

    Ok((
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
    ))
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

/// Base64 decoded as Node's `Buffer.from(text, "base64")` decodes it: accepts
/// both standard (`+/`) and URL-safe (`-_`) alphabets, stops at the first `=`,
/// skips any non-alphabet characters, accepts padded or unpadded input, allows
/// non-zero trailing bits, and drops a lone trailing symbol that holds less
/// than a byte.
pub fn decode_base64_like_node(text: &str) -> Vec<u8> {
    const LENIENT: base64::engine::GeneralPurpose = base64::engine::GeneralPurpose::new(
        &base64::alphabet::STANDARD,
        base64::engine::GeneralPurposeConfig::new()
            .with_decode_padding_mode(base64::engine::DecodePaddingMode::Indifferent)
            .with_decode_allow_trailing_bits(true),
    );
    let mut symbols: Vec<u8> = Vec::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'=' => break,
            b'-' => symbols.push(b'+'),
            b'_' => symbols.push(b'/'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/' => symbols.push(byte),
            _ => {}
        }
    }
    if symbols.len() % 4 == 1 {
        symbols.pop();
    }
    base64::Engine::decode(&LENIENT, &symbols).unwrap_or_default()
}

#[cfg(test)]
mod base64_tests {
    use super::decode_base64_like_node;

    #[test]
    fn decode_base64_like_node_matches_node_buffer_semantics() {
        // Standard padded and unpadded.
        assert_eq!(decode_base64_like_node("dXNlcjpwYXNz"), b"user:pass");
        assert_eq!(decode_base64_like_node("YQ=="), b"a");
        assert_eq!(decode_base64_like_node("YQ"), b"a");
        assert_eq!(decode_base64_like_node("YWI="), b"ab");
        assert_eq!(decode_base64_like_node("YWI"), b"ab");
        // Stops at first `=` even if more valid base64 follows.
        assert_eq!(decode_base64_like_node("YQ==YWI="), b"a");
        // URL-safe `-` and `_` alphabet plus ignored whitespace/punctuation.
        assert_eq!(decode_base64_like_node(" - _ \n"), &[0xfb]);
        // Lone trailing character is dropped.
        assert_eq!(decode_base64_like_node("dXNlcjpwYXNzA"), b"user:pass");
        assert!(decode_base64_like_node("A").is_empty());
        assert!(decode_base64_like_node("!!!").is_empty());
    }
}
