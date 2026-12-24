//! Closed-loop MCP event broadcaster (`#13949`), matching Node's
//! `packages/Common/Server/Utils/Mcp/McpEventBroadcaster.ts`:
//! - Valkey-backed webhook subscriptions (`mcp-agent-event-webhooks`, 90d TTL, per-project cap 20);
//! - Multi-replica Valkey Pub/Sub fan-out on `oneuptime:mcp:closed-loop-events`;
//! - Live tenant-scoped SSE subscriber registry with per-project (25) and global (1,000) caps
//!   and bounded per-subscriber backpressure queues (100);
//! - Real DNS-pinned SSRF-guarded outbound signed webhook delivery (`X-OneUptime-Signature-256`,
//!   24h Valkey dedup `mcp-agent-webhook-delivery`, up to 3 attempts retrying 408/429/5xx);
//! - Closed-loop producers: `publish_fix_verdict`, `publish_ci_failure`,
//!   `publish_deploy_regression`, and `publish_code_fault_insight`.

use ou_runtime::faults::caught;
use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use bytes::Bytes;
use chrono::Utc;
use futures::stream::{self, StreamExt};
use hmac::{Hmac, Mac};
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use ou_cache::{AtomicCacheBackend, CacheBackend, CacheError, PubSubBackend};
use ou_http_kit::{
    classify_ip, is_forbidden_hostname, send_pinned_request, AddressTier, RetryConfig, SsrfPolicy,
};
use parking_lot::RwLock;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::Sha256;
use subtle::ConstantTimeEq;
use url::Url;
use uuid::Uuid;

mod webhook_store;
pub use webhook_store::{AgentEventWebhookStore, CacheAgentEventWebhookStore};

use crate::closed_loop_events::{
    matches_mcp_event_filter, matches_webhook_subscription, normalize_mcp_event_severity,
    sanitize_event_for_delivery, validate_mcp_closed_loop_event,
    validate_mcp_closed_loop_event_struct, validate_webhook_subscription_input,
    AgentEventWebhookSubscription, McpClosedLoopEvent, McpClosedLoopEventSeverity,
    McpClosedLoopEventType, McpEventFilter, MCP_CLOSED_LOOP_EVENT_TYPES,
};

/// Valkey Pub/Sub channel carrying closed-loop MCP events across App replicas.
pub const MCP_EVENTS_REDIS_CHANNEL: &str = "oneuptime:mcp:closed-loop-events";
/// `GlobalCache` namespace for persisted project webhook subscriptions.
pub const AGENT_WEBHOOK_STORE_NAMESPACE: &str = "mcp-agent-event-webhooks";
/// Subscription retention TTL in Valkey (90 days).
pub const AGENT_WEBHOOK_STORE_TTL_SECONDS: u64 = 90 * 24 * 60 * 60;
/// `GlobalCache` namespace for outbound webhook delivery deduplication.
pub const AGENT_WEBHOOK_DEDUPE_NAMESPACE: &str = "mcp-agent-webhook-delivery";
/// Delivery deduplication TTL in Valkey (24 hours).
pub const AGENT_WEBHOOK_DEDUPE_TTL_SECONDS: u64 = 24 * 60 * 60;

/// HMAC-SHA256 signature header (`sha256=<hex>`).
pub const AGENT_WEBHOOK_SIGNATURE_HEADER: &str = "X-OneUptime-Signature-256";
/// Event type header.
pub const AGENT_WEBHOOK_EVENT_HEADER: &str = "X-OneUptime-Event";
/// Event delivery ID header.
pub const AGENT_WEBHOOK_DELIVERY_HEADER: &str = "X-OneUptime-Delivery";
/// Event ISO-8601 timestamp header.
pub const AGENT_WEBHOOK_TIMESTAMP_HEADER: &str = "X-OneUptime-Timestamp";
/// Outbound webhook `User-Agent` header.
pub const AGENT_WEBHOOK_USER_AGENT: &str = "OneUptime-MCP-EventWebhook/1.0";

/// Default maximum concurrent SSE subscribers per project.
pub const DEFAULT_MAX_SSE_SUBSCRIBERS_PER_PROJECT: usize = 25;
/// Default maximum total concurrent SSE subscribers per server instance.
pub const DEFAULT_MAX_TOTAL_SSE_SUBSCRIBERS: usize = 1_000;
/// Default bounded per-subscriber event queue depth.
pub const DEFAULT_MAX_SSE_QUEUE_PER_SUBSCRIBER: usize = 100;
/// Default maximum registered agent event webhooks per project.
pub const DEFAULT_MAX_WEBHOOK_SUBSCRIPTIONS_PER_PROJECT: usize = 20;

/// Default outbound webhook HTTP timeout (10 seconds).
pub const AGENT_WEBHOOK_REQUEST_TIMEOUT_MS: u64 = 10_000;
/// Maximum delivery attempts per matching webhook subscription.
pub const AGENT_WEBHOOK_MAX_ATTEMPTS: usize = 3;
/// Default retry backoff delays between attempts (1s, 4s).
pub const AGENT_WEBHOOK_RETRY_DELAYS_MS: [u64; 2] = [1_000, 4_000];

const MAX_IN_MEMORY_DEDUPE_KEYS: usize = 10_000;
const MAX_REPLAY_BUFFER_EVENTS: usize = 500;
const MAX_CONCURRENT_WEBHOOK_DELIVERIES: usize = 8;
const WEBHOOK_MUTATION_LOCK_TTL_SECONDS: u64 = 10;
const WEBHOOK_MUTATION_LOCK_ATTEMPTS: usize = 120;
const WEBHOOK_MUTATION_LOCK_RETRY_MS: u64 = 25;

/// Formats Node's `GlobalCache` key for project webhook subscriptions (`<namespace>-<projectId>`).
pub fn webhook_store_cache_key(project_id: &str) -> String {
    format!("{AGENT_WEBHOOK_STORE_NAMESPACE}-{}", project_id.trim())
}

/// Formats Node's `GlobalCache` key for outbound webhook delivery dedup (`<namespace>-<key>`).
pub fn webhook_dedupe_cache_key(dedupe_key: &str) -> String {
    format!("{AGENT_WEBHOOK_DEDUPE_NAMESPACE}-{dedupe_key}")
}

/// Returns true if an outbound webhook HTTP response status should be retried
/// (`isRetryableAgentWebhookStatus`).
pub const fn is_retryable_agent_webhook_status(status_code: u16) -> bool {
    status_code == 408 || status_code == 429 || status_code >= 500
}

/// Computes `sha256=<hex>` HMAC-SHA256 signature for `body` keyed by `secret`
/// (`signAgentWebhookPayload`).
pub fn sign_agent_webhook_payload(secret: &str, body: &str) -> String {
    match Hmac::<Sha256>::new_from_slice(secret.as_bytes()) {
        Ok(mut mac) => {
            mac.update(body.as_bytes());
            format!("sha256={}", hex::encode(mac.finalize().into_bytes()))
        }
        Err(_) => "sha256=".to_string(),
    }
}

/// Verifies `X-OneUptime-Signature-256` in constant time (`verifyAgentWebhookSignature`).
pub fn verify_agent_webhook_signature(secret: &str, body: &str, signature_header: &str) -> bool {
    if secret.is_empty() || signature_header.trim().is_empty() {
        return false;
    }
    let expected = sign_agent_webhook_payload(secret, body);
    let actual = signature_header.trim();
    if expected.len() != actual.len() {
        return false;
    }
    bool::from(expected.as_bytes().ct_eq(actual.as_bytes()))
}

fn normalize_project_key(project_id: &str) -> String {
    project_id.trim().to_ascii_lowercase()
}

fn generate_webhook_secret() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}

/// Errors returned by webhook registration or URL validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum WebhookRegistrationError {
    /// Input validation, cap exhaustion, or SSRF refusal (HTTP 400).
    #[error("{0}")]
    BadData(String),
    /// Backing persistence failure (HTTP 500).
    #[error("{0}")]
    Store(String),
}

/// Pluggable DNS lookup seam for webhook SSRF validation.
#[async_trait]
pub trait WebhookDnsResolver: Send + Sync + std::fmt::Debug {
    /// Resolves `host:port` to IP addresses.
    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String>;
}

/// Production DNS resolver using Tokio's OS resolver (`tokio::net::lookup_host`).
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemWebhookDnsResolver;

#[async_trait]
impl WebhookDnsResolver for SystemWebhookDnsResolver {
    async fn resolve(&self, host: &str, port: u16) -> Result<Vec<IpAddr>, String> {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(ip) = bare.parse::<IpAddr>() {
            return Ok(vec![ip]);
        }
        let addrs: Vec<IpAddr> = tokio::net::lookup_host((bare, port))
            .await
            .map_err(|err| format!("DNS resolution failed for '{bare}': {err}"))?
            .map(|sa| sa.ip())
            .collect();
        if addrs.is_empty() {
            return Err(format!(
                "DNS resolution returned no addresses for '{bare}'."
            ));
        }
        Ok(addrs)
    }
}

/// Deterministic DNS resolver for tests (maps hostnames to fixed IPs without network access).
#[derive(Debug, Default, Clone)]
pub struct StaticWebhookDnsResolver {
    records: HashMap<String, Vec<IpAddr>>,
}

impl StaticWebhookDnsResolver {
    /// Creates an empty static DNS table.
    pub fn new() -> Self {
        Self::default()
    }

    /// Maps `host` (case-insensitive) to `ips`.
    pub fn with_host(mut self, host: impl Into<String>, ips: Vec<IpAddr>) -> Self {
        self.records.insert(host.into().to_ascii_lowercase(), ips);
        self
    }
}

#[async_trait]
impl WebhookDnsResolver for StaticWebhookDnsResolver {
    async fn resolve(&self, host: &str, _port: u16) -> Result<Vec<IpAddr>, String> {
        let bare = host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(ip) = bare.parse::<IpAddr>() {
            return Ok(vec![ip]);
        }
        self.records
            .get(&bare.to_ascii_lowercase())
            .cloned()
            .filter(|ips| !ips.is_empty())
            .ok_or_else(|| format!("DNS resolution failed for '{bare}'"))
    }
}

/// Default strict public-only SSRF policy for agent event webhooks.
pub fn default_webhook_ssrf_policy() -> SsrfPolicy {
    SsrfPolicy {
        allowed_protocols: vec!["http".to_string(), "https".to_string()],
        allow_private_networks: false,
        allowlist: Vec::new(),
        opaque_errors: false,
    }
}

/// What a refusal calls the address of an agent's webhook (`targetLabel`).
const WEBHOOK_URL: &str = "Agent event webhook URL";

/// Why an address in a network of the server's own is refused, in Node's words
/// (`SSRFProtection.validateWebhookTarget`).
fn not_allowed(verb: &str, is_forbidden: bool) -> String {
    let network = if is_forbidden {
        "private, loopback, or link-local"
    } else {
        "private network"
    };
    format!("{verb} a {network} address and is not allowed.")
}

/// Validates an outbound agent event webhook URL via real DNS resolution and [`SsrfPolicy`],
/// returning the pinned destination IP addresses.
///
/// Where `policy` keeps what DNS answers to itself, a name of the server's own network is
/// refused in the same words as one that does not exist.
pub async fn validate_webhook_url(
    raw_url: &str,
    dns: &dyn WebhookDnsResolver,
    policy: &SsrfPolicy,
) -> Result<Vec<IpAddr>, WebhookRegistrationError> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return Err(WebhookRegistrationError::BadData(
            "Agent event webhook URL is required.".to_string(),
        ));
    }
    let parsed = Url::parse(trimmed).map_err(|_| {
        WebhookRegistrationError::BadData(
            "Agent event webhook URL must be a valid http or https URL.".to_string(),
        )
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(WebhookRegistrationError::BadData(
            "Agent event webhook URL must use http or https protocol.".to_string(),
        ));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(WebhookRegistrationError::BadData(
            "Agent event webhook URL must not contain embedded credentials.".to_string(),
        ));
    }
    let host = parsed.host_str().ok_or_else(|| {
        WebhookRegistrationError::BadData(
            "Agent event webhook URL must include a hostname.".to_string(),
        )
    })?;
    let refused = |why: &str| WebhookRegistrationError::BadData(format!("{WEBHOOK_URL} {why}"));
    let is_forbidden = |ip: IpAddr| classify_ip(ip) == AddressTier::Forbidden;
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if policy.validate_url(trimmed).is_err() {
        let written = bare.parse::<IpAddr>();
        let is_local = written.map_or_else(|_| is_forbidden_hostname(bare), is_forbidden);
        return Err(refused(&not_allowed("points to", is_local)));
    }
    let port = parsed
        .port_or_known_default()
        .unwrap_or(if parsed.scheme() == "https" { 443 } else { 80 });
    let ips = match dns.resolve(host, port).await {
        Ok(ips) => ips,
        Err(error) => {
            tracing::debug!(host = bare, %error, "an agent's webhook address was not found");
            Vec::new()
        }
    };
    let blocked = ips
        .iter()
        .find(|ip| policy.validate_host_and_ips(bare, &[**ip]).is_err());
    let problem = match blocked {
        Some(ip) => not_allowed("resolves to", is_forbidden(*ip)),
        None if ips.is_empty() => "hostname could not be resolved via DNS.".to_owned(),
        None => return Ok(ips),
    };
    if policy.opaque_errors {
        tracing::debug!(
            host = bare,
            problem,
            "an agent's webhook address was refused"
        );
        return Err(refused("could not be reached."));
    }
    Err(refused(&problem))
}

/// Configurable capacity caps enforced by [`McpEventBroadcaster`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BroadcasterLimits {
    /// Maximum concurrent SSE streams for any single project (default 25).
    pub max_subscribers_per_project: usize,
    /// Maximum concurrent SSE streams across all projects on this replica (default 1,000).
    pub max_total_subscribers: usize,
    /// Bounded pending event queue depth per SSE subscriber (default 100).
    pub max_sse_queue_per_subscriber: usize,
    /// Maximum agent event webhooks registered for any single project (default 20).
    pub max_webhooks_per_project: usize,
}

impl Default for BroadcasterLimits {
    fn default() -> Self {
        Self {
            max_subscribers_per_project: DEFAULT_MAX_SSE_SUBSCRIBERS_PER_PROJECT,
            max_total_subscribers: DEFAULT_MAX_TOTAL_SSE_SUBSCRIBERS,
            max_sse_queue_per_subscriber: DEFAULT_MAX_SSE_QUEUE_PER_SUBSCRIBER,
            max_webhooks_per_project: DEFAULT_MAX_WEBHOOK_SUBSCRIPTIONS_PER_PROJECT,
        }
    }
}

/// Reason a new SSE subscriber was refused (`McpSseSubscribeResult`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpSseSubscribeRefusal {
    /// Per-project stream cap reached (HTTP 429).
    ProjectLimitReached {
        /// Human-readable refusal description.
        message: String,
    },
    /// Server-wide stream cap reached (HTTP 503).
    GlobalLimitReached {
        /// Human-readable refusal description.
        message: String,
    },
}

impl McpSseSubscribeRefusal {
    /// Canonical JSON `error` code.
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::ProjectLimitReached { .. } => "project_limit_reached",
            Self::GlobalLimitReached { .. } => "global_limit_reached",
        }
    }

    /// Human-readable `error_description`.
    pub fn message(&self) -> &str {
        match self {
            Self::ProjectLimitReached { message } | Self::GlobalLimitReached { message } => message,
        }
    }
}

/// Delivery result for a single matching outbound webhook subscription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentWebhookDeliveryResult {
    /// Target subscription ID.
    pub subscription_id: String,
    /// True when the remote endpoint returned 2xx.
    pub delivered: bool,
    /// True when skipped because `(subscriptionId:eventId)` was already delivered within 24h.
    pub deduplicated: bool,
    /// Number of HTTP attempts made.
    pub attempts: usize,
    /// Last HTTP status code received, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u16>,
    /// Last failure reason, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Summary returned by [`McpEventBroadcaster::publish`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpEventPublishResult {
    /// Published event ID.
    pub event_id: String,
    /// Number of local SSE subscribers that matched this event.
    pub local_subscribers_notified: usize,
    /// True when the envelope was published to Valkey Pub/Sub.
    pub published_to_redis: bool,
    /// Number of matching enabled webhooks evaluated.
    pub webhooks_dispatched: usize,
    /// Number of webhooks that acknowledged delivery with HTTP 2xx.
    pub webhooks_delivered: usize,
    /// Per-subscription delivery outcomes.
    pub webhook_results: Vec<AgentWebhookDeliveryResult>,
}

/// Input for [`McpEventBroadcaster::register_webhook_subscription`].
#[derive(Debug, Clone)]
pub struct RegisterWebhookRequest {
    /// Owning project ID.
    pub project_id: String,
    /// Target webhook URL.
    pub url: String,
    /// Optional caller-supplied secret (32-byte random hex generated if omitted).
    pub secret: Option<String>,
    /// Optional event types (defaults to all 5 closed-loop types if omitted).
    pub event_types: Option<Vec<McpClosedLoopEventType>>,
    /// Optional service IDs filter.
    pub service_ids: Option<Vec<String>>,
    /// Optional code repository IDs filter.
    pub code_repository_ids: Option<Vec<String>>,
    /// Enabled flag (defaults to `true`).
    pub enabled: Option<bool>,
}

/// Production verification verdict emitted by `FixProductionVerifier`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FixProductionVerdict {
    /// Merged fix verified healthy in production (`fix.verified`).
    Verified,
    /// Merged fix regressed in production (`fix.regressed`).
    Regressed,
}

impl FixProductionVerdict {
    /// Node `FixProductionStatus` string value.
    pub const fn status_label(self) -> &'static str {
        match self {
            Self::Verified => "Verified",
            Self::Regressed => "Regressed",
        }
    }
}

/// Input for [`McpEventBroadcaster::publish_fix_verdict`].
#[derive(Debug, Clone)]
pub struct FixVerdictInput {
    /// Project ID.
    pub project_id: String,
    /// Verified or regressed verdict.
    pub status: FixProductionVerdict,
    /// Optional pull request record ID.
    pub pull_request_record_id: Option<String>,
    /// Optional pull request number.
    pub pull_request_number: Option<u64>,
    /// Optional pull request URL.
    pub pull_request_url: Option<String>,
    /// Optional AI run ID.
    pub ai_run_id: Option<String>,
    /// Optional service ID.
    pub service_id: Option<String>,
    /// Optional service name.
    pub service_name: Option<String>,
    /// Optional code repository ID.
    pub code_repository_id: Option<String>,
    /// Optional repository `owner/repo`.
    pub repository_full_name: Option<String>,
    /// Human-readable summary.
    pub summary: String,
    /// Extra detail entries merged into `details`.
    pub details: Map<String, Value>,
    /// Optional custom dashboard deep link.
    pub deep_link_url: Option<String>,
    /// True if originating record is private.
    pub is_private_record: bool,
    /// Optional deterministic event ID.
    pub event_id: Option<String>,
}

/// Input for [`McpEventBroadcaster::publish_ci_failure`].
#[derive(Debug, Clone)]
pub struct CiFailureInput {
    /// Project ID.
    pub project_id: String,
    /// Failing pull request number.
    pub pull_request_number: u64,
    /// Optional pull request URL.
    pub pull_request_url: Option<String>,
    /// Optional pull request record ID.
    pub pull_request_record_id: Option<String>,
    /// Optional AI run ID.
    pub ai_run_id: Option<String>,
    /// Optional service ID.
    pub service_id: Option<String>,
    /// Optional service name.
    pub service_name: Option<String>,
    /// Optional code repository ID.
    pub code_repository_id: Option<String>,
    /// Optional repository `owner/repo`.
    pub repository_full_name: Option<String>,
    /// Failing check names (capped to 10 in details, 5 in summary).
    pub failing_check_names: Vec<String>,
    /// Optional git HEAD SHA.
    pub head_sha: Option<String>,
    /// Current CI auto-repair attempt number.
    pub attempt_number: Option<u64>,
    /// Maximum CI auto-repair attempts.
    pub max_attempts: Option<u64>,
    /// Optional failure summary text.
    pub failure_summary: Option<String>,
    /// Optional custom deep link.
    pub deep_link_url: Option<String>,
    /// True if originating record is private.
    pub is_private_record: bool,
    /// Optional deterministic event ID.
    pub event_id: Option<String>,
}

/// Input for [`McpEventBroadcaster::publish_deploy_regression`].
#[derive(Debug, Clone)]
pub struct DeployRegressionInput {
    /// Project ID.
    pub project_id: String,
    /// Insight ID.
    pub insight_id: String,
    /// Optional deployment/change ID.
    pub change_id: Option<String>,
    /// Optional service ID.
    pub service_id: Option<String>,
    /// Optional service name.
    pub service_name: Option<String>,
    /// Optional code repository ID.
    pub code_repository_id: Option<String>,
    /// Optional repository `owner/repo`.
    pub repository_full_name: Option<String>,
    /// Optional pull request number.
    pub pull_request_number: Option<u64>,
    /// Optional pull request URL.
    pub pull_request_url: Option<String>,
    /// Optional raw severity string (defaults to `high`).
    pub severity: Option<String>,
    /// Optional title/summary override.
    pub title: Option<String>,
    /// Regression reasons (capped to 10).
    pub reasons: Vec<String>,
    /// Optional commit SHA.
    pub commit_sha: Option<String>,
    /// Optional deployed version.
    pub version: Option<String>,
    /// Optional previous healthy version.
    pub previous_version: Option<String>,
    /// Optional environment name.
    pub environment: Option<String>,
    /// Optional custom deep link.
    pub deep_link_url: Option<String>,
    /// True if originating record is private.
    pub is_private_record: bool,
    /// Optional deterministic event ID.
    pub event_id: Option<String>,
}

/// Input for [`McpEventBroadcaster::publish_code_fault_insight`].
#[derive(Debug, Clone)]
pub struct CodeFaultInsightInput {
    /// Project ID.
    pub project_id: String,
    /// Insight ID.
    pub insight_id: String,
    /// Optional insight type.
    pub insight_type: Option<String>,
    /// Optional raw severity string (defaults to `medium`).
    pub severity: Option<String>,
    /// Optional service ID.
    pub service_id: Option<String>,
    /// Optional service name.
    pub service_name: Option<String>,
    /// Optional code repository ID.
    pub code_repository_id: Option<String>,
    /// Optional repository `owner/repo`.
    pub repository_full_name: Option<String>,
    /// Optional insight title.
    pub title: Option<String>,
    /// Optional insight summary.
    pub summary: Option<String>,
    /// Optional telemetry exception ID.
    pub telemetry_exception_id: Option<String>,
    /// Optional trace ID.
    pub trace_id: Option<String>,
    /// Optional occurrence count.
    pub occurrence_count: Option<u64>,
    /// Optional custom deep link.
    pub deep_link_url: Option<String>,
    /// True if originating record is private.
    pub is_private_record: bool,
    /// Optional deterministic event ID.
    pub event_id: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct RedisEventEnvelope {
    origin_instance_id: String,
    event: Value,
}

struct SubscriberEntry {
    project_id: String,
    filter: McpEventFilter,
    tx: tokio::sync::mpsc::Sender<McpClosedLoopEvent>,
    dropped_count: Arc<AtomicU64>,
}

struct SubscriberRegistry {
    by_project: HashMap<String, HashMap<String, SubscriberEntry>>,
    total: usize,
}

/// Live SSE subscription handle returned by [`McpEventBroadcaster::register_sse_subscriber`].
/// Dropping this handle automatically unregisters the subscriber and frees its slot.
pub struct McpSseSubscription {
    subscriber_id: String,
    project_key: String,
    registry: Arc<RwLock<SubscriberRegistry>>,
    rx: tokio::sync::mpsc::Receiver<McpClosedLoopEvent>,
    dropped_count: Arc<AtomicU64>,
}

impl std::fmt::Debug for McpSseSubscription {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpSseSubscription")
            .field("subscriber_id", &self.subscriber_id)
            .field("project_key", &self.project_key)
            .field("dropped_count", &self.dropped_count())
            .finish()
    }
}

impl McpSseSubscription {
    /// Unique identifier for this SSE subscriber.
    pub fn subscriber_id(&self) -> &str {
        &self.subscriber_id
    }

    /// Number of events dropped due to subscriber backpressure.
    pub fn dropped_count(&self) -> u64 {
        self.dropped_count.load(Ordering::Relaxed)
    }

    /// Waits for the next matching closed-loop event.
    pub async fn recv(&mut self) -> Option<McpClosedLoopEvent> {
        self.rx.recv().await
    }
}

impl Drop for McpSseSubscription {
    fn drop(&mut self) {
        let mut reg = self.registry.write();
        let removed = if let Some(project_map) = reg.by_project.get_mut(&self.project_key) {
            let did_remove = project_map.remove(&self.subscriber_id).is_some();
            if project_map.is_empty() {
                reg.by_project.remove(&self.project_key);
            }
            did_remove
        } else {
            false
        };
        if removed {
            reg.total = reg.total.saturating_sub(1);
        }
    }
}

/// Live closed-loop event broadcaster bridging SSE streams, Valkey Pub/Sub fan-out,
/// and DNS-pinned signed outbound agent event webhooks.
pub struct McpEventBroadcaster {
    origin_instance_id: String,
    registry: Arc<RwLock<SubscriberRegistry>>,
    replay_buffer: Arc<RwLock<VecDeque<McpClosedLoopEvent>>>,
    webhook_store: Arc<dyn AgentEventWebhookStore>,
    pubsub: Option<Arc<dyn PubSubBackend>>,
    dns_resolver: Arc<dyn WebhookDnsResolver>,
    ssrf_policy: SsrfPolicy,
    limits: BroadcasterLimits,
    request_timeout: Duration,
    retry_delays: Vec<Duration>,
    dashboard_client_url: Option<String>,
}

impl std::fmt::Debug for McpEventBroadcaster {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpEventBroadcaster")
            .field("origin_instance_id", &self.origin_instance_id)
            .field("active_subscribers", &self.active_subscriber_count(None))
            .field("has_pubsub", &self.pubsub.is_some())
            .field("limits", &self.limits)
            .finish()
    }
}

impl Default for McpEventBroadcaster {
    fn default() -> Self {
        Self::new()
    }
}

impl McpEventBroadcaster {
    /// Creates a broadcaster with in-memory webhook store, strict public-only SSRF policy,
    /// system DNS lookup, and Node's default subscriber/webhook caps.
    pub fn new() -> Self {
        Self {
            origin_instance_id: Uuid::new_v4().to_string(),
            registry: Arc::new(RwLock::new(SubscriberRegistry {
                by_project: HashMap::new(),
                total: 0,
            })),
            replay_buffer: Arc::new(RwLock::new(VecDeque::new())),
            webhook_store: Arc::new(CacheAgentEventWebhookStore::in_memory()),
            pubsub: None,
            dns_resolver: Arc::new(SystemWebhookDnsResolver),
            ssrf_policy: default_webhook_ssrf_policy(),
            limits: BroadcasterLimits::default(),
            request_timeout: Duration::from_millis(AGENT_WEBHOOK_REQUEST_TIMEOUT_MS),
            retry_delays: AGENT_WEBHOOK_RETRY_DELAYS_MS
                .iter()
                .map(|&ms| Duration::from_millis(ms))
                .collect(),
            dashboard_client_url: None,
        }
    }

    /// Configures a Valkey/cache-backed webhook store and Pub/Sub backend.
    pub fn with_cache_and_pubsub(
        mut self,
        cache: Arc<dyn CacheBackend>,
        atomic_cache: Option<Arc<dyn AtomicCacheBackend>>,
        pubsub: Option<Arc<dyn PubSubBackend>>,
    ) -> Self {
        self.webhook_store = Arc::new(CacheAgentEventWebhookStore::with_cache(cache, atomic_cache));
        self.pubsub = pubsub;
        self
    }

    /// Replaces the webhook persistence store.
    pub fn with_webhook_store(mut self, store: Arc<dyn AgentEventWebhookStore>) -> Self {
        self.webhook_store = store;
        self
    }

    /// Attaches a Pub/Sub backend for cross-replica SSE fan-out.
    pub fn with_pubsub(mut self, pubsub: Arc<dyn PubSubBackend>) -> Self {
        self.pubsub = Some(pubsub);
        self
    }

    /// Overrides the DNS resolver used by webhook SSRF validation (production defaults to OS DNS).
    pub fn with_dns_resolver(mut self, resolver: Arc<dyn WebhookDnsResolver>) -> Self {
        self.dns_resolver = resolver;
        self
    }

    /// Overrides the SSRF policy (production defaults to [`default_webhook_ssrf_policy`]).
    pub fn with_ssrf_policy(mut self, policy: SsrfPolicy) -> Self {
        self.ssrf_policy = policy;
        self
    }

    /// Overrides per-project/global SSE & webhook caps.
    pub fn with_limits(mut self, limits: BroadcasterLimits) -> Self {
        self.limits = limits;
        self
    }

    /// Overrides outbound webhook retry delays (defaults to `[1000ms, 4000ms]`).
    pub fn with_retry_delays(mut self, delays: Vec<Duration>) -> Self {
        self.retry_delays = delays;
        self
    }

    /// Overrides outbound webhook request timeout (defaults to 10s).
    pub fn with_request_timeout(mut self, timeout: Duration) -> Self {
        self.request_timeout = timeout;
        self
    }

    /// Sets the base dashboard URL used to build default `deepLinkUrl` values.
    pub fn with_dashboard_client_url(mut self, url: impl Into<String>) -> Self {
        let trimmed = url.into().trim().trim_end_matches('/').to_string();
        self.dashboard_client_url = (!trimmed.is_empty()).then_some(trimmed);
        self
    }

    /// Returns this replica's unique origin identifier (used to ignore own Pub/Sub echoes).
    pub fn origin_instance_id(&self) -> &str {
        &self.origin_instance_id
    }

    /// Returns the number of active SSE subscribers (overall or for a single `project_id`).
    pub fn active_subscriber_count(&self, project_id: Option<&str>) -> usize {
        let reg = self.registry.read();
        match project_id {
            Some(pid) => reg
                .by_project
                .get(&normalize_project_key(pid))
                .map_or(0, HashMap::len),
            None => reg.total,
        }
    }

    /// Starts a background listener task subscribed to `oneuptime:mcp:closed-loop-events`
    /// on the configured [`PubSubBackend`]. Remote events (different `originInstanceId`) are
    /// validated, sanitized, buffered, and fanned out to local SSE subscribers.
    pub async fn start_pubsub_listener(
        &self,
    ) -> Result<Option<tokio::task::JoinHandle<()>>, CacheError> {
        let Some(pubsub) = &self.pubsub else {
            return Ok(None);
        };
        let mut rx = pubsub.subscribe(MCP_EVENTS_REDIS_CHANNEL).await?;
        let origin_id = self.origin_instance_id.clone();
        let registry = Arc::clone(&self.registry);
        let replay_buffer = Arc::clone(&self.replay_buffer);
        let handle = tokio::spawn(async move {
            while let Some(message) = rx.recv().await {
                let taken = async {
                    handle_pubsub_message(&origin_id, &registry, &replay_buffer, &message);
                };
                let _ = caught(taken).await;
            }
        });
        Ok(Some(handle))
    }

    /// Registers a tenant-scoped SSE subscriber enforcing global & per-project caps.
    pub fn register_sse_subscriber(
        &self,
        project_id: &str,
        filter: McpEventFilter,
        max_queue_size: Option<usize>,
    ) -> Result<McpSseSubscription, McpSseSubscribeRefusal> {
        let project_key = normalize_project_key(project_id);
        let mut reg = self.registry.write();

        if reg.total >= self.limits.max_total_subscribers {
            return Err(McpSseSubscribeRefusal::GlobalLimitReached {
                message: "Server MCP event stream capacity reached. Please retry shortly."
                    .to_string(),
            });
        }

        let current_project_count = reg.by_project.get(&project_key).map_or(0, HashMap::len);
        if current_project_count >= self.limits.max_subscribers_per_project {
            return Err(McpSseSubscribeRefusal::ProjectLimitReached {
                message: format!(
                    "Maximum active MCP event streams ({}) reached for this project.",
                    self.limits.max_subscribers_per_project
                ),
            });
        }

        let subscriber_id = Uuid::new_v4().to_string();
        let queue_cap = max_queue_size
            .unwrap_or(self.limits.max_sse_queue_per_subscriber)
            .max(1);
        let (tx, rx) = tokio::sync::mpsc::channel(queue_cap);
        let dropped_count = Arc::new(AtomicU64::new(0));

        reg.by_project
            .entry(project_key.clone())
            .or_default()
            .insert(
                subscriber_id.clone(),
                SubscriberEntry {
                    project_id: project_id.trim().to_string(),
                    filter,
                    tx,
                    dropped_count: Arc::clone(&dropped_count),
                },
            );
        reg.total += 1;

        Ok(McpSseSubscription {
            subscriber_id,
            project_key,
            registry: Arc::clone(&self.registry),
            rx,
            dropped_count,
        })
    }

    /// Returns buffered events for `project_id` matching `filter` that occurred strictly after
    /// `last_event_id` (for `Last-Event-ID` reconnect resume). If `last_event_id` is not present
    /// in the buffer, returns an empty list unless `last_event_id` is `None`.
    pub fn replay_after(
        &self,
        project_id: &str,
        filter: &McpEventFilter,
        last_event_id: &str,
    ) -> Vec<McpClosedLoopEvent> {
        let trimmed_last = last_event_id.trim();
        if trimmed_last.is_empty() {
            return Vec::new();
        }
        let project_key = normalize_project_key(project_id);
        let buf = self.replay_buffer.read();
        let Some(pos) = buf.iter().rposition(|ev| {
            normalize_project_key(&ev.project_id) == project_key && ev.event_id == trimmed_last
        }) else {
            return Vec::new();
        };
        buf.iter()
            .skip(pos + 1)
            .filter(|ev| {
                normalize_project_key(&ev.project_id) == project_key
                    && matches_mcp_event_filter(ev, filter)
            })
            .cloned()
            .collect()
    }

    /// Registers a project-scoped agent event webhook subscription with real DNS SSRF checks,
    /// per-project cap enforcement, and persistent Valkey/cache storage.
    pub async fn register_webhook_subscription(
        &self,
        req: RegisterWebhookRequest,
    ) -> Result<AgentEventWebhookSubscription, WebhookRegistrationError> {
        let project_id = req.project_id.trim().to_string();
        if project_id.is_empty() {
            return Err(WebhookRegistrationError::BadData(
                "The webhook subscription names no project. Register it with the ID of the project whose events it receives."
                    .to_string(),
            ));
        }

        let mut payload = Map::new();
        payload.insert("url".to_string(), Value::String(req.url));
        if let Some(secret) = req.secret {
            payload.insert("secret".to_string(), Value::String(secret));
        }
        if let Some(types) = req.event_types {
            payload.insert(
                "eventTypes".to_string(),
                Value::Array(
                    types
                        .into_iter()
                        .map(|t| Value::String(t.as_str().to_string()))
                        .collect(),
                ),
            );
        }
        if let Some(service_ids) = req.service_ids {
            payload.insert(
                "serviceIds".to_string(),
                Value::Array(service_ids.into_iter().map(Value::String).collect()),
            );
        }
        if let Some(repo_ids) = req.code_repository_ids {
            payload.insert(
                "codeRepositoryIds".to_string(),
                Value::Array(repo_ids.into_iter().map(Value::String).collect()),
            );
        }
        if let Some(enabled) = req.enabled {
            payload.insert("enabled".to_string(), Value::Bool(enabled));
        }

        let validated = validate_webhook_subscription_input(&Value::Object(payload))
            .map_err(WebhookRegistrationError::BadData)?;

        validate_webhook_url(
            &validated.url,
            self.dns_resolver.as_ref(),
            &self.ssrf_policy,
        )
        .await?;

        let subscription = AgentEventWebhookSubscription {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.clone(),
            url: validated.url,
            secret: validated.secret.unwrap_or_else(generate_webhook_secret),
            event_types: if validated.event_types.is_empty() {
                MCP_CLOSED_LOOP_EVENT_TYPES.to_vec()
            } else {
                validated.event_types
            },
            service_ids: validated.service_ids,
            code_repository_ids: validated.code_repository_ids,
            enabled: validated.enabled,
            created_at: Utc::now().to_rfc3339(),
        };

        self.webhook_store
            .add_subscription(
                &project_id,
                subscription.clone(),
                self.limits.max_webhooks_per_project,
            )
            .await?;

        Ok(subscription)
    }

    /// Lists all webhook subscriptions belonging to `project_id` with defensive tenant filtering.
    pub async fn list_webhook_subscriptions(
        &self,
        project_id: &str,
    ) -> Result<Vec<AgentEventWebhookSubscription>, String> {
        let trimmed = project_id.trim();
        if trimmed.is_empty() {
            return Ok(Vec::new());
        }
        let project_key = normalize_project_key(trimmed);
        let subs = self.webhook_store.list_by_project(trimmed).await?;
        Ok(subs
            .into_iter()
            .filter(|sub| normalize_project_key(&sub.project_id) == project_key)
            .collect())
    }

    /// Deletes `subscription_id` belonging to `project_id`. Returns `true` if deleted.
    pub async fn delete_webhook_subscription(
        &self,
        project_id: &str,
        subscription_id: &str,
    ) -> Result<bool, String> {
        let trimmed_project = project_id.trim();
        let trimmed_sub = subscription_id.trim();
        if trimmed_project.is_empty() || trimmed_sub.is_empty() {
            return Ok(false);
        }
        self.webhook_store
            .remove_subscription(trimmed_project, trimmed_sub)
            .await
    }

    /// Publishes a closed-loop event to local SSE subscribers, fans it out over Valkey Pub/Sub,
    /// and dispatches signed outbound webhooks. Best-effort: never panics or throws.
    pub async fn publish(&self, event: McpClosedLoopEvent) -> McpEventPublishResult {
        let empty = McpEventPublishResult {
            event_id: event.event_id.clone(),
            local_subscribers_notified: 0,
            published_to_redis: false,
            webhooks_dispatched: 0,
            webhooks_delivered: 0,
            webhook_results: Vec::new(),
        };

        let validated = match validate_mcp_closed_loop_event_struct(&event) {
            Ok(ev) => ev,
            Err(errors) => {
                tracing::debug!(
                    errors = %errors.join("; "),
                    "McpEventBroadcaster: ignoring invalid closed-loop event"
                );
                return empty;
            }
        };

        let sanitized = sanitize_event_for_delivery(&validated);
        record_replay(&self.replay_buffer, sanitized.clone());
        let local_subscribers_notified = dispatch_to_local_subscribers(&self.registry, &sanitized);

        let mut published_to_redis = false;
        if let Some(pubsub) = &self.pubsub {
            if let Ok(event_value) = serde_json::to_value(&sanitized) {
                let envelope = RedisEventEnvelope {
                    origin_instance_id: self.origin_instance_id.clone(),
                    event: event_value,
                };
                if let Ok(payload) = serde_json::to_string(&envelope) {
                    match pubsub.publish(MCP_EVENTS_REDIS_CHANNEL, payload).await {
                        Ok(()) => published_to_redis = true,
                        Err(err) => {
                            tracing::debug!(
                                event_id = %sanitized.event_id,
                                error = %err,
                                "McpEventBroadcaster: Pub/Sub publish failed"
                            );
                        }
                    }
                }
            }
        }

        let webhook_results = self.dispatch_webhooks(&sanitized).await;
        let webhooks_delivered = webhook_results.iter().filter(|r| r.delivered).count();

        McpEventPublishResult {
            event_id: sanitized.event_id,
            local_subscribers_notified,
            published_to_redis,
            webhooks_dispatched: webhook_results.len(),
            webhooks_delivered,
            webhook_results,
        }
    }

    async fn dispatch_webhooks(
        &self,
        event: &McpClosedLoopEvent,
    ) -> Vec<AgentWebhookDeliveryResult> {
        let subscriptions = match self.list_webhook_subscriptions(&event.project_id).await {
            Ok(subs) => subs,
            Err(err) => {
                tracing::debug!(
                    project_id = %event.project_id,
                    error = %err,
                    "McpEventBroadcaster: failed to list webhook subscriptions"
                );
                return Vec::new();
            }
        };

        let matching: Vec<AgentEventWebhookSubscription> = subscriptions
            .into_iter()
            .filter(|sub| matches_webhook_subscription(event, sub))
            .collect();

        stream::iter(matching)
            .map(|sub| async move { self.deliver_webhook_to_subscription(event, &sub).await })
            .buffer_unordered(MAX_CONCURRENT_WEBHOOK_DELIVERIES)
            .collect()
            .await
    }

    async fn deliver_webhook_to_subscription(
        &self,
        event: &McpClosedLoopEvent,
        subscription: &AgentEventWebhookSubscription,
    ) -> AgentWebhookDeliveryResult {
        let dedupe_key = format!("{}:{}", subscription.id, event.event_id);
        match self
            .webhook_store
            .claim_delivery_dedupe_key(
                &dedupe_key,
                Duration::from_secs(AGENT_WEBHOOK_DEDUPE_TTL_SECONDS),
            )
            .await
        {
            Ok(false) => {
                return AgentWebhookDeliveryResult {
                    subscription_id: subscription.id.clone(),
                    delivered: false,
                    deduplicated: true,
                    attempts: 0,
                    status_code: None,
                    error: None,
                };
            }
            Ok(true) => {}
            Err(err) => {
                tracing::debug!(
                    subscription_id = %subscription.id,
                    error = %err,
                    "McpEventBroadcaster: dedupe check failed, proceeding best-effort"
                );
            }
        }

        let ips = match validate_webhook_url(
            &subscription.url,
            self.dns_resolver.as_ref(),
            &self.ssrf_policy,
        )
        .await
        {
            Ok(ips) => ips,
            Err(err) => {
                let message = err.to_string();
                tracing::warn!(
                    subscription_id = %subscription.id,
                    project_id = %event.project_id,
                    error = %message,
                    "McpEventBroadcaster: refused outbound webhook by SSRF/egress guard"
                );
                return AgentWebhookDeliveryResult {
                    subscription_id: subscription.id.clone(),
                    delivered: false,
                    deduplicated: false,
                    attempts: 0,
                    status_code: None,
                    error: Some(message),
                };
            }
        };

        let raw_body = match serde_json::to_string(event) {
            Ok(body) => body,
            Err(err) => {
                return AgentWebhookDeliveryResult {
                    subscription_id: subscription.id.clone(),
                    delivered: false,
                    deduplicated: false,
                    attempts: 0,
                    status_code: None,
                    error: Some(err.to_string()),
                };
            }
        };

        let signature = sign_agent_webhook_payload(&subscription.secret, &raw_body);
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        headers.insert(
            http::header::USER_AGENT,
            HeaderValue::from_static(AGENT_WEBHOOK_USER_AGENT),
        );
        if let Ok(val) = HeaderValue::from_str(event.event_type.as_str()) {
            headers.insert(HeaderName::from_static("x-oneuptime-event"), val);
        }
        if let Ok(val) = HeaderValue::from_str(&event.event_id) {
            headers.insert(HeaderName::from_static("x-oneuptime-delivery"), val);
        }
        if let Ok(val) = HeaderValue::from_str(&event.timestamp) {
            headers.insert(HeaderName::from_static("x-oneuptime-timestamp"), val);
        }
        if let Ok(val) = HeaderValue::from_str(&signature) {
            headers.insert(HeaderName::from_static("x-oneuptime-signature-256"), val);
        }

        let single_attempt_retry = RetryConfig {
            max_attempts: 1,
            base_delay: Duration::ZERO,
            max_delay: Duration::ZERO,
            request_timeout: self.request_timeout,
            max_response_bytes: ou_http_kit::WEBHOOK_MAX_RESPONSE_BYTES,
        };

        let mut attempts = 0usize;
        let mut last_status_code: Option<u16> = None;
        let mut last_error: Option<String> = None;

        while attempts < AGENT_WEBHOOK_MAX_ATTEMPTS {
            if attempts > 0 {
                if let Some(&delay) = self.retry_delays.get(attempts - 1) {
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                }
            }
            attempts += 1;

            match send_pinned_request(
                &self.ssrf_policy,
                &single_attempt_retry,
                Method::POST,
                &subscription.url,
                ips.clone(),
                headers.clone(),
                Some(Bytes::from(raw_body.clone())),
            )
            .await
            {
                Ok(resp) => {
                    let status = resp.status.as_u16();
                    last_status_code = Some(status);
                    if (200..300).contains(&status) {
                        return AgentWebhookDeliveryResult {
                            subscription_id: subscription.id.clone(),
                            delivered: true,
                            deduplicated: false,
                            attempts,
                            status_code: Some(status),
                            error: None,
                        };
                    }
                    last_error = Some(format!("HTTP {status}"));
                    if !is_retryable_agent_webhook_status(status) {
                        break;
                    }
                }
                Err(err) => {
                    last_error = Some(err.to_string());
                }
            }
        }

        tracing::warn!(
            event_id = %event.event_id,
            subscription_id = %subscription.id,
            attempts,
            error = %last_error.as_deref().unwrap_or("unknown error"),
            "McpEventBroadcaster: failed to deliver webhook event"
        );

        AgentWebhookDeliveryResult {
            subscription_id: subscription.id.clone(),
            delivered: false,
            deduplicated: false,
            attempts,
            status_code: last_status_code,
            error: last_error,
        }
    }

    fn build_dashboard_link(&self, path: &str) -> String {
        match &self.dashboard_client_url {
            Some(base) => {
                if path.starts_with('/') {
                    format!("{base}{path}")
                } else {
                    format!("{base}/{path}")
                }
            }
            None => String::new(),
        }
    }

    /// Emits `fix.regressed` or `fix.verified` when a merged fix PR settles its production
    /// verdict (`McpEventBroadcaster.publishFixVerdict`).
    pub async fn publish_fix_verdict(&self, input: FixVerdictInput) -> McpEventPublishResult {
        let project_id = input.project_id.trim().to_string();
        let event_type = match input.status {
            FixProductionVerdict::Regressed => McpClosedLoopEventType::FixRegressed,
            FixProductionVerdict::Verified => McpClosedLoopEventType::FixVerified,
        };
        let severity = match input.status {
            FixProductionVerdict::Regressed => McpClosedLoopEventSeverity::High,
            FixProductionVerdict::Verified => McpClosedLoopEventSeverity::Info,
        };
        let deep_link_url = input.deep_link_url.unwrap_or_else(|| {
            if let Some(ai_run_id) = input.ai_run_id.as_deref().filter(|s| !s.trim().is_empty()) {
                if !project_id.is_empty() {
                    return self.build_dashboard_link(&format!(
                        "/{project_id}/ai/runs/{}",
                        ai_run_id.trim()
                    ));
                }
            }
            if !project_id.is_empty() {
                self.build_dashboard_link(&format!("/{project_id}/ai"))
            } else {
                String::new()
            }
        });

        let mut details = input.details;
        details.insert(
            "productionStatus".to_string(),
            Value::String(input.status.status_label().to_string()),
        );
        if let Some(pr_id) = input
            .pull_request_record_id
            .filter(|s| !s.trim().is_empty())
        {
            details.insert("pullRequestRecordId".to_string(), Value::String(pr_id));
        }
        if let Some(run_id) = input.ai_run_id.filter(|s| !s.trim().is_empty()) {
            details.insert("aiRunId".to_string(), Value::String(run_id));
        }

        self.publish(McpClosedLoopEvent {
            event_id: input
                .event_id
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| Uuid::new_v4().to_string()),
            event_type,
            timestamp: Utc::now().to_rfc3339(),
            project_id,
            service_id: input.service_id,
            service_name: input.service_name,
            code_repository_id: input.code_repository_id,
            repository_full_name: input.repository_full_name,
            pull_request_number: input.pull_request_number,
            pull_request_url: input.pull_request_url,
            severity: Some(severity),
            summary: input.summary,
            details,
            deep_link_url,
            is_private_record: input.is_private_record,
        })
        .await
    }

    /// Emits `pr.ci_failed` when CI checks fail on an open pull request
    /// (`McpEventBroadcaster.publishCiFailure`).
    pub async fn publish_ci_failure(&self, input: CiFailureInput) -> McpEventPublishResult {
        let project_id = input.project_id.trim().to_string();
        let failing_checks: Vec<String> = input.failing_check_names.into_iter().take(10).collect();
        let repo_label = match input
            .repository_full_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            Some(repo) => format!("{repo}#{}", input.pull_request_number),
            None => format!("PR #{}", input.pull_request_number),
        };
        let checks_text = if failing_checks.is_empty() {
            String::new()
        } else {
            format!(
                ": {}",
                failing_checks
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        let severity = match (input.attempt_number, input.max_attempts) {
            (Some(a), Some(m)) if a >= m => McpClosedLoopEventSeverity::High,
            _ => McpClosedLoopEventSeverity::Medium,
        };
        let deep_link_url = input.deep_link_url.unwrap_or_else(|| {
            if let Some(ai_run_id) = input.ai_run_id.as_deref().filter(|s| !s.trim().is_empty()) {
                if !project_id.is_empty() {
                    return self.build_dashboard_link(&format!(
                        "/{project_id}/ai/runs/{}",
                        ai_run_id.trim()
                    ));
                }
            }
            if let Some(pr_url) = input
                .pull_request_url
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                return pr_url.to_string();
            }
            if !project_id.is_empty() {
                self.build_dashboard_link(&format!("/{project_id}/ai"))
            } else {
                String::new()
            }
        });

        let mut details = Map::new();
        if let Some(pr_id) = input
            .pull_request_record_id
            .filter(|s| !s.trim().is_empty())
        {
            details.insert("pullRequestRecordId".to_string(), Value::String(pr_id));
        }
        if let Some(run_id) = input.ai_run_id.filter(|s| !s.trim().is_empty()) {
            details.insert("aiRunId".to_string(), Value::String(run_id));
        }
        if let Some(sha) = input.head_sha.filter(|s| !s.trim().is_empty()) {
            details.insert("headSha".to_string(), Value::String(sha));
        }
        if let Some(attempt) = input.attempt_number {
            details.insert("attemptNumber".to_string(), Value::from(attempt));
        }
        if let Some(max_attempts) = input.max_attempts {
            details.insert("maxAttempts".to_string(), Value::from(max_attempts));
        }
        if !failing_checks.is_empty() {
            details.insert(
                "failingCheckNames".to_string(),
                Value::Array(failing_checks.into_iter().map(Value::String).collect()),
            );
        }
        if let Some(failure_summary) = input.failure_summary.filter(|s| !s.trim().is_empty()) {
            details.insert("failureSummary".to_string(), Value::String(failure_summary));
        }

        self.publish(McpClosedLoopEvent {
            event_id: input
                .event_id
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| Uuid::new_v4().to_string()),
            event_type: McpClosedLoopEventType::PrCiFailed,
            timestamp: Utc::now().to_rfc3339(),
            project_id,
            service_id: input.service_id,
            service_name: input.service_name,
            code_repository_id: input.code_repository_id,
            repository_full_name: input.repository_full_name,
            pull_request_number: Some(input.pull_request_number),
            pull_request_url: input.pull_request_url,
            severity: Some(severity),
            summary: format!("CI checks failed on {repo_label}{checks_text}"),
            details,
            deep_link_url,
            is_private_record: input.is_private_record,
        })
        .await
    }

    /// Emits `deploy.regressed` when a post-deploy regression insight is processed
    /// (`McpEventBroadcaster.publishDeployRegression`).
    pub async fn publish_deploy_regression(
        &self,
        input: DeployRegressionInput,
    ) -> McpEventPublishResult {
        let project_id = input.project_id.trim().to_string();
        let insight_id = input.insight_id.trim().to_string();
        let severity = input
            .severity
            .as_deref()
            .and_then(normalize_mcp_event_severity)
            .unwrap_or(McpClosedLoopEventSeverity::High);
        let service_label = input
            .service_name
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Service");
        let summary = input
            .title
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(
                || match input.version.as_deref().filter(|s| !s.trim().is_empty()) {
                    Some(ver) => format!("Deploy regression detected on {service_label} ({ver})"),
                    None => format!("Deploy regression detected on {service_label}"),
                },
            );
        let deep_link_url = input.deep_link_url.unwrap_or_else(|| {
            if !project_id.is_empty() && !insight_id.is_empty() {
                self.build_dashboard_link(&format!("/{project_id}/ai/insights/{insight_id}"))
            } else {
                String::new()
            }
        });

        let mut details = Map::new();
        details.insert("insightId".to_string(), Value::String(insight_id));
        if let Some(change_id) = input.change_id.filter(|s| !s.trim().is_empty()) {
            details.insert("changeId".to_string(), Value::String(change_id));
        }
        if let Some(sha) = input.commit_sha.filter(|s| !s.trim().is_empty()) {
            details.insert("commitSha".to_string(), Value::String(sha));
        }
        if let Some(version) = input.version.filter(|s| !s.trim().is_empty()) {
            details.insert("version".to_string(), Value::String(version));
        }
        if let Some(prev) = input.previous_version.filter(|s| !s.trim().is_empty()) {
            details.insert("previousVersion".to_string(), Value::String(prev));
        }
        if let Some(env) = input.environment.filter(|s| !s.trim().is_empty()) {
            details.insert("environment".to_string(), Value::String(env));
        }
        let reasons: Vec<Value> = input
            .reasons
            .into_iter()
            .take(10)
            .map(Value::String)
            .collect();
        if !reasons.is_empty() {
            details.insert("reasons".to_string(), Value::Array(reasons));
        }

        self.publish(McpClosedLoopEvent {
            event_id: input
                .event_id
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| Uuid::new_v4().to_string()),
            event_type: McpClosedLoopEventType::DeployRegressed,
            timestamp: Utc::now().to_rfc3339(),
            project_id,
            service_id: input.service_id,
            service_name: input.service_name,
            code_repository_id: input.code_repository_id,
            repository_full_name: input.repository_full_name,
            pull_request_number: input.pull_request_number,
            pull_request_url: input.pull_request_url,
            severity: Some(severity),
            summary,
            details,
            deep_link_url,
            is_private_record: input.is_private_record,
        })
        .await
    }

    /// Emits `insight.code_fault` when AI triage classifies a production insight as a code fault
    /// (`McpEventBroadcaster.publishCodeFaultInsight`).
    pub async fn publish_code_fault_insight(
        &self,
        input: CodeFaultInsightInput,
    ) -> McpEventPublishResult {
        let project_id = input.project_id.trim().to_string();
        let insight_id = input.insight_id.trim().to_string();
        let severity = input
            .severity
            .as_deref()
            .and_then(normalize_mcp_event_severity)
            .unwrap_or(McpClosedLoopEventSeverity::Medium);
        let summary = input
            .summary
            .filter(|s| !s.trim().is_empty())
            .or_else(|| input.title.filter(|s| !s.trim().is_empty()))
            .unwrap_or_else(|| {
                match input
                    .service_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                {
                    Some(svc) => format!("Code-fault AI insight detected on {svc}"),
                    None => "Code-fault AI insight detected".to_string(),
                }
            });
        let deep_link_url = input.deep_link_url.unwrap_or_else(|| {
            if !project_id.is_empty() && !insight_id.is_empty() {
                self.build_dashboard_link(&format!("/{project_id}/ai/insights/{insight_id}"))
            } else {
                String::new()
            }
        });

        let mut details = Map::new();
        details.insert("insightId".to_string(), Value::String(insight_id));
        details.insert(
            "classification".to_string(),
            Value::String("code-fault".to_string()),
        );
        if let Some(itype) = input.insight_type.filter(|s| !s.trim().is_empty()) {
            details.insert("insightType".to_string(), Value::String(itype));
        }
        if let Some(ex_id) = input
            .telemetry_exception_id
            .filter(|s| !s.trim().is_empty())
        {
            details.insert("telemetryExceptionId".to_string(), Value::String(ex_id));
        }
        if let Some(trace_id) = input.trace_id.filter(|s| !s.trim().is_empty()) {
            details.insert("traceId".to_string(), Value::String(trace_id));
        }
        if let Some(count) = input.occurrence_count {
            details.insert("occurrenceCount".to_string(), Value::from(count));
        }

        self.publish(McpClosedLoopEvent {
            event_id: input
                .event_id
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| Uuid::new_v4().to_string()),
            event_type: McpClosedLoopEventType::InsightCodeFault,
            timestamp: Utc::now().to_rfc3339(),
            project_id,
            service_id: input.service_id,
            service_name: input.service_name,
            code_repository_id: input.code_repository_id,
            repository_full_name: input.repository_full_name,
            pull_request_number: None,
            pull_request_url: None,
            severity: Some(severity),
            summary,
            details,
            deep_link_url,
            is_private_record: input.is_private_record,
        })
        .await
    }
}

fn record_replay(buffer: &RwLock<VecDeque<McpClosedLoopEvent>>, event: McpClosedLoopEvent) {
    let mut guard = buffer.write();
    guard.push_back(event);
    while guard.len() > MAX_REPLAY_BUFFER_EVENTS {
        guard.pop_front();
    }
}

fn dispatch_to_local_subscribers(
    registry: &RwLock<SubscriberRegistry>,
    event: &McpClosedLoopEvent,
) -> usize {
    let project_key = normalize_project_key(&event.project_id);
    let reg = registry.read();
    let Some(project_map) = reg.by_project.get(&project_key) else {
        return 0;
    };
    let mut notified = 0usize;
    for entry in project_map.values() {
        if normalize_project_key(&entry.project_id) != project_key {
            continue;
        }
        if !matches_mcp_event_filter(event, &entry.filter) {
            continue;
        }
        match entry.tx.try_send(event.clone()) {
            Ok(()) => notified += 1,
            Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                entry.dropped_count.fetch_add(1, Ordering::Relaxed);
                notified += 1;
            }
            Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {}
        }
    }
    notified
}

fn handle_pubsub_message(
    origin_instance_id: &str,
    registry: &RwLock<SubscriberRegistry>,
    replay_buffer: &RwLock<VecDeque<McpClosedLoopEvent>>,
    message: &str,
) {
    let Ok(envelope) = serde_json::from_str::<RedisEventEnvelope>(message) else {
        return;
    };
    if envelope.origin_instance_id == origin_instance_id {
        return;
    }
    let Ok(validated) = validate_mcp_closed_loop_event(&envelope.event) else {
        return;
    };
    let sanitized = sanitize_event_for_delivery(&validated);
    record_replay(replay_buffer, sanitized.clone());
    dispatch_to_local_subscribers(registry, &sanitized);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;
    use std::sync::atomic::AtomicUsize;

    use axum::http::StatusCode;
    use axum::routing::post;
    use axum::Router;
    use ou_cache::CacheError;
    use ou_http_kit::AllowlistEntry;
    use serde_json::json;
    use tokio::net::TcpListener;

    #[derive(Debug)]
    struct FailingPubSub;

    #[async_trait]
    impl PubSubBackend for FailingPubSub {
        async fn publish(&self, _channel: &str, _message: String) -> Result<(), CacheError> {
            Err(CacheError::Backend("pubsub down".to_string()))
        }
        async fn subscribe(
            &self,
            _channel: &str,
        ) -> Result<tokio::sync::mpsc::Receiver<String>, CacheError> {
            Err(CacheError::Backend("subscribe down".to_string()))
        }
    }

    struct FailingWebhookStore {
        fail_list: bool,
        fail_dedupe: bool,
        subs: Vec<AgentEventWebhookSubscription>,
    }

    #[async_trait]
    impl AgentEventWebhookStore for FailingWebhookStore {
        async fn list_by_project(
            &self,
            _project_id: &str,
        ) -> Result<Vec<AgentEventWebhookSubscription>, String> {
            if self.fail_list {
                return Err("store list boom".to_string());
            }
            Ok(self.subs.clone())
        }
        async fn save_for_project(
            &self,
            _project_id: &str,
            _subscriptions: &[AgentEventWebhookSubscription],
        ) -> Result<(), String> {
            Ok(())
        }
        async fn claim_delivery_dedupe_key(
            &self,
            _dedupe_key: &str,
            _ttl: Duration,
        ) -> Result<bool, String> {
            if self.fail_dedupe {
                return Err("dedupe store boom".to_string());
            }
            Ok(true)
        }
    }

    fn valid_event(id: &str, project_id: &str) -> McpClosedLoopEvent {
        McpClosedLoopEvent {
            event_id: id.to_string(),
            event_type: McpClosedLoopEventType::FixVerified,
            timestamp: Utc::now().to_rfc3339(),
            project_id: project_id.to_string(),
            service_id: Some("svc-1".to_string()),
            service_name: Some("api".to_string()),
            code_repository_id: Some("repo-1".to_string()),
            repository_full_name: Some("acme/api".to_string()),
            pull_request_number: Some(7),
            pull_request_url: Some("https://github.com/acme/api/pull/7".to_string()),
            severity: Some(McpClosedLoopEventSeverity::Info),
            summary: "Fix verified".to_string(),
            details: Map::new(),
            deep_link_url: "https://oneuptime.example/dashboard/p/ai".to_string(),
            is_private_record: false,
        }
    }

    #[tokio::test]
    async fn signature_dns_url_validation_and_broadcaster_basics_cover_all_error_branches() {
        assert!(!verify_agent_webhook_signature("", "body", "sha256=abc"));
        assert!(!verify_agent_webhook_signature("secret", "body", "   "));
        assert!(!verify_agent_webhook_signature(
            "secret",
            "body",
            "sha256=short"
        ));
        let sig = sign_agent_webhook_payload("my-secret", "payload");
        assert!(verify_agent_webhook_signature("my-secret", "payload", &sig));
        assert!(!verify_agent_webhook_signature(
            "other-secret",
            "payload",
            &sig
        ));
        assert!(is_retryable_agent_webhook_status(408));
        assert!(is_retryable_agent_webhook_status(429));
        assert!(is_retryable_agent_webhook_status(503));
        assert!(!is_retryable_agent_webhook_status(400));

        // SystemWebhookDnsResolver & StaticWebhookDnsResolver
        let sys_ip = SystemWebhookDnsResolver
            .resolve("127.0.0.1", 80)
            .await
            .unwrap_or_default();
        assert_eq!(sys_ip, vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]);
        assert!(SystemWebhookDnsResolver
            .resolve("nonexistent.invalid.oneuptime.test", 443)
            .await
            .is_err());

        let static_dns = StaticWebhookDnsResolver::new().with_host(
            "good.example",
            vec![IpAddr::V4(Ipv4Addr::new(93, 184, 216, 34))],
        );
        assert_eq!(
            static_dns
                .resolve("127.0.0.1", 80)
                .await
                .unwrap_or_default(),
            vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]
        );
        assert!(static_dns.resolve("missing.example", 443).await.is_err());

        let static_dns = static_dns
            .with_host("inside.example", vec![IpAddr::from([10, 0, 0, 5])])
            .with_host("loopback.example", vec![IpAddr::from([127, 0, 0, 1])]);
        let policy = default_webhook_ssrf_policy();
        let quiet = SsrfPolicy {
            opaque_errors: true,
            ..default_webhook_ssrf_policy()
        };
        let private = "points to a private network address and is not allowed.";
        let local = "points to a private, loopback, or link-local address and is not allowed.";
        // What each address is refused with, and whether that says what DNS answered.
        for (url, why, is_of_dns) in [
            ("   ", "is required.", false),
            ("not-a-url", "must be a valid http or https URL.", false),
            (
                "ftp://good.example/hook",
                "must use http or https protocol.",
                false,
            ),
            (
                "https://user:pass@good.example/hook",
                "must not contain embedded credentials.",
                false,
            ),
            ("http://10.0.0.5/hook", private, false),
            ("http://[fd00::1]:8080/hook", private, false),
            ("http://127.0.0.1/hook", local, false),
            ("http://169.254.169.254/latest/meta-data/", local, false),
            ("http://localhost:3000/hook", local, false),
            (
                "https://missing.example/hook",
                "hostname could not be resolved via DNS.",
                true,
            ),
            (
                "https://inside.example/hook",
                "resolves to a private network address and is not allowed.",
                true,
            ),
            (
                "https://loopback.example/hook",
                "resolves to a private, loopback, or link-local address and is not allowed.",
                true,
            ),
        ] {
            let told = if is_of_dns {
                "could not be reached."
            } else {
                why
            };
            for (policy, why) in [(&policy, why), (&quiet, told)] {
                let refused = validate_webhook_url(url, &static_dns, policy).await;
                let refused = refused.map_err(|error| error.to_string());
                assert_eq!(
                    refused,
                    Err(format!("Agent event webhook URL {why}")),
                    "{url}"
                );
            }
        }
        for policy in [&policy, &quiet] {
            let public = validate_webhook_url("https://good.example/hook", &static_dns, policy);
            assert_eq!(public.await, Ok(vec![IpAddr::from([93, 184, 216, 34])]));
        }

        // Broadcaster Debug, Default, builder methods, global limit, replay_after, empty project guards
        let broadcaster = McpEventBroadcaster::default()
            .with_pubsub(Arc::new(FailingPubSub))
            .with_request_timeout(Duration::from_secs(2))
            .with_dashboard_client_url("https://dash.example/")
            .with_limits(BroadcasterLimits {
                max_subscribers_per_project: 2,
                max_total_subscribers: 1,
                max_sse_queue_per_subscriber: 1,
                max_webhooks_per_project: 5,
            });
        assert!(format!("{broadcaster:?}").contains("McpEventBroadcaster"));
        assert!(!broadcaster.origin_instance_id().is_empty());
        assert_eq!(broadcaster.active_subscriber_count(None), 0);
        assert!(broadcaster.start_pubsub_listener().await.is_err());
        assert!(McpEventBroadcaster::new()
            .start_pubsub_listener()
            .await
            .is_ok_and(|h| h.is_none()));

        let sub1 = broadcaster
            .register_sse_subscriber("proj-a", McpEventFilter::default(), Some(1))
            .ok();
        assert!(sub1.is_some());
        if let Some(ref s1) = sub1 {
            assert!(format!("{s1:?}").contains("McpSseSubscription"));
            assert!(!s1.subscriber_id().is_empty());
            assert_eq!(s1.dropped_count(), 0);
        }
        assert_eq!(broadcaster.active_subscriber_count(None), 1);
        assert!(matches!(
            broadcaster.register_sse_subscriber("proj-b", McpEventFilter::default(), None),
            Err(McpSseSubscribeRefusal::GlobalLimitReached { .. })
        ));

        // Queue-full dropped_count & replay_after empty/miss + invalid event publish + pubsub failure
        let _ = broadcaster.publish(valid_event("ev-1", "proj-a")).await;
        let _ = broadcaster.publish(valid_event("ev-2", "proj-a")).await;
        if let Some(ref s1) = sub1 {
            assert_eq!(s1.dropped_count(), 1);
        }
        assert!(broadcaster
            .replay_after("proj-a", &McpEventFilter::default(), "  ")
            .is_empty());
        assert!(broadcaster
            .replay_after("proj-a", &McpEventFilter::default(), "missing-id")
            .is_empty());
        assert_eq!(
            broadcaster
                .replay_after("proj-a", &McpEventFilter::default(), "ev-1")
                .len(),
            1
        );

        let mut bad_ev = valid_event(" ", "proj-a");
        bad_ev.summary = String::new();
        let bad_res = broadcaster.publish(bad_ev).await;
        assert_eq!(bad_res.local_subscribers_notified, 0);

        // Empty project guards on webhook register/list/delete
        assert!(broadcaster
            .register_webhook_subscription(RegisterWebhookRequest {
                project_id: "   ".to_string(),
                url: "https://good.example/hook".to_string(),
                secret: None,
                event_types: None,
                service_ids: None,
                code_repository_ids: None,
                enabled: None,
            })
            .await
            .is_err());
        assert!(broadcaster
            .list_webhook_subscriptions("  ")
            .await
            .unwrap_or_default()
            .is_empty());
        assert!(!broadcaster
            .delete_webhook_subscription("  ", "sub-1")
            .await
            .unwrap_or(true));
        assert!(!broadcaster
            .delete_webhook_subscription("proj-a", "  ")
            .await
            .unwrap_or(true));

        // record_replay eviction past MAX_REPLAY_BUFFER_EVENTS + handle_pubsub_message invalid JSON / invalid event / own origin
        let replay = RwLock::new(VecDeque::new());
        for i in 0..=MAX_REPLAY_BUFFER_EVENTS {
            record_replay(&replay, valid_event(&format!("r-{i}"), "proj-a"));
        }
        assert_eq!(replay.read().len(), MAX_REPLAY_BUFFER_EVENTS);

        let reg = RwLock::new(SubscriberRegistry {
            by_project: HashMap::new(),
            total: 0,
        });
        handle_pubsub_message("origin-1", &reg, &replay, "not-json");
        handle_pubsub_message(
            "origin-1",
            &reg,
            &replay,
            &json!({ "originInstanceId": "origin-1", "event": {} }).to_string(),
        );
        handle_pubsub_message(
            "origin-1",
            &reg,
            &replay,
            &json!({ "originInstanceId": "origin-2", "event": { "invalid": true } }).to_string(),
        );

        // build_dashboard_link with and without leading slash + without base URL
        assert_eq!(
            broadcaster.build_dashboard_link("no-slash"),
            "https://dash.example/no-slash"
        );
        assert_eq!(McpEventBroadcaster::new().build_dashboard_link("/x"), "");
    }

    #[tokio::test]
    async fn webhook_delivery_retries_4xx_ssrf_store_errors_and_publish_helpers_cover_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let retry_hits = Arc::new(AtomicUsize::new(0));
        let retry_hits_srv = Arc::clone(&retry_hits);
        let router = Router::new()
            .route(
                "/retry-then-fail",
                post(move || {
                    let hits = Arc::clone(&retry_hits_srv);
                    async move {
                        hits.fetch_add(1, Ordering::SeqCst);
                        StatusCode::INTERNAL_SERVER_ERROR
                    }
                }),
            )
            .route("/bad-request", post(|| async { StatusCode::BAD_REQUEST }));

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, router).await;
        });

        // Pick an unbound port for transport error coverage
        let dead_listener = TcpListener::bind("127.0.0.1:0").await?;
        let dead_port = dead_listener.local_addr()?.port();
        drop(dead_listener);

        let ssrf = SsrfPolicy {
            allowed_protocols: vec!["http".to_string(), "https".to_string()],
            allow_private_networks: true,
            allowlist: vec![AllowlistEntry::ExactHost("hook.test".to_string())],
            opaque_errors: false,
        };
        let dns = Arc::new(
            StaticWebhookDnsResolver::new()
                .with_host("hook.test", vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
        );

        // 1. Failing webhook store list error returns 0 dispatched without panic
        let list_err_b =
            McpEventBroadcaster::new().with_webhook_store(Arc::new(FailingWebhookStore {
                fail_list: true,
                fail_dedupe: false,
                subs: Vec::new(),
            }));
        let r = list_err_b.publish(valid_event("ev-list-err", "p1")).await;
        assert_eq!(r.webhooks_dispatched, 0);

        // 2. Failing dedupe proceeds best-effort + SSRF refusal + 500 retry w/ non-zero delay + 400 non-retryable + transport err
        let subs = vec![
            AgentEventWebhookSubscription {
                id: "sub-ssrf".to_string(),
                project_id: "p1".to_string(),
                url: "https://blocked.invalid/hook".to_string(),
                secret: "s".repeat(20),
                event_types: vec![McpClosedLoopEventType::FixVerified],
                service_ids: None,
                code_repository_ids: None,
                enabled: true,
                created_at: Utc::now().to_rfc3339(),
            },
            AgentEventWebhookSubscription {
                id: "sub-500".to_string(),
                project_id: "p1".to_string(),
                url: format!("http://hook.test:{port}/retry-then-fail"),
                secret: "s".repeat(20),
                event_types: vec![McpClosedLoopEventType::FixVerified],
                service_ids: None,
                code_repository_ids: None,
                enabled: true,
                created_at: Utc::now().to_rfc3339(),
            },
            AgentEventWebhookSubscription {
                id: "sub-400".to_string(),
                project_id: "p1".to_string(),
                url: format!("http://hook.test:{port}/bad-request"),
                secret: "s".repeat(20),
                event_types: vec![McpClosedLoopEventType::FixVerified],
                service_ids: None,
                code_repository_ids: None,
                enabled: true,
                created_at: Utc::now().to_rfc3339(),
            },
            AgentEventWebhookSubscription {
                id: "sub-conn-err".to_string(),
                project_id: "p1".to_string(),
                url: format!("http://hook.test:{dead_port}/dead?token=s3cr3t"),
                secret: "s".repeat(20),
                event_types: vec![McpClosedLoopEventType::FixVerified],
                service_ids: None,
                code_repository_ids: None,
                enabled: true,
                created_at: Utc::now().to_rfc3339(),
            },
        ];
        let b = McpEventBroadcaster::new()
            .with_webhook_store(Arc::new(FailingWebhookStore {
                fail_list: false,
                fail_dedupe: true,
                subs,
            }))
            .with_dns_resolver(dns)
            .with_ssrf_policy(ssrf)
            .with_retry_delays(vec![Duration::from_millis(1), Duration::from_millis(1)])
            .with_request_timeout(Duration::from_secs(2))
            .with_dashboard_client_url("https://dash.example");
        let pub_res = b.publish(valid_event("ev-matrix", "p1")).await;
        assert_eq!(pub_res.webhooks_dispatched, 4);
        assert_eq!(pub_res.webhooks_delivered, 0);
        assert_eq!(
            retry_hits.load(Ordering::SeqCst),
            AGENT_WEBHOOK_MAX_ATTEMPTS
        );
        // What is logged of a webhook that cannot be reached: not its address, which may hold a
        // token.
        let unreached = pub_res
            .webhook_results
            .iter()
            .find(|result| result.subscription_id == "sub-conn-err")
            .and_then(|result| result.error.clone());
        assert_eq!(
            unreached,
            Some(format!(
                "HTTP request failed: connect ECONNREFUSED 127.0.0.1:{dead_port}"
            ))
        );

        // 3. All 4 publish_* convenience helpers covering optional/fallback branches
        let helpers_b =
            McpEventBroadcaster::new().with_dashboard_client_url("https://dash.example");
        let _ = helpers_b
            .publish_fix_verdict(FixVerdictInput {
                event_id: None,
                project_id: "p1".to_string(),
                status: FixProductionVerdict::Regressed,
                summary: "Regressed".to_string(),
                service_id: None,
                service_name: None,
                code_repository_id: None,
                repository_full_name: None,
                pull_request_number: None,
                pull_request_url: None,
                pull_request_record_id: None,
                ai_run_id: None,
                details: Map::new(),
                deep_link_url: None,
                is_private_record: false,
            })
            .await;
        let _ = helpers_b
            .publish_ci_failure(CiFailureInput {
                event_id: None,
                project_id: "p1".to_string(),
                pull_request_number: 12,
                pull_request_url: None,
                pull_request_record_id: Some("pr-rec-1".to_string()),
                ai_run_id: None,
                service_id: None,
                service_name: None,
                code_repository_id: None,
                repository_full_name: None,
                head_sha: Some("abc123".to_string()),
                failing_check_names: Vec::new(),
                failure_summary: Some("unit failed".to_string()),
                attempt_number: Some(1),
                max_attempts: Some(3),
                deep_link_url: None,
                is_private_record: false,
            })
            .await;
        let _ = helpers_b
            .publish_ci_failure(CiFailureInput {
                event_id: Some("ci-2".to_string()),
                project_id: "p1".to_string(),
                pull_request_number: 13,
                pull_request_url: Some("https://github.com/a/b/pull/13".to_string()),
                pull_request_record_id: None,
                ai_run_id: None,
                service_id: None,
                service_name: None,
                code_repository_id: None,
                repository_full_name: Some("a/b".to_string()),
                head_sha: None,
                failing_check_names: vec!["lint".to_string()],
                failure_summary: None,
                attempt_number: Some(3),
                max_attempts: Some(3),
                deep_link_url: None,
                is_private_record: false,
            })
            .await;
        let _ = helpers_b
            .publish_deploy_regression(DeployRegressionInput {
                event_id: None,
                project_id: "p1".to_string(),
                insight_id: "ins-1".to_string(),
                title: None,
                severity: Some("low".to_string()),
                service_id: None,
                service_name: Some("checkout".to_string()),
                code_repository_id: None,
                repository_full_name: None,
                pull_request_number: None,
                pull_request_url: None,
                change_id: Some("chg-1".to_string()),
                commit_sha: Some("deadbeef".to_string()),
                version: None,
                previous_version: Some("v1".to_string()),
                environment: Some("prod".to_string()),
                reasons: vec!["error spike".to_string()],
                deep_link_url: None,
                is_private_record: false,
            })
            .await;
        let _ = helpers_b
            .publish_deploy_regression(DeployRegressionInput {
                event_id: None,
                project_id: "p1".to_string(),
                insight_id: String::new(),
                title: None,
                severity: None,
                service_id: None,
                service_name: None,
                code_repository_id: None,
                repository_full_name: None,
                pull_request_number: None,
                pull_request_url: None,
                change_id: None,
                commit_sha: None,
                version: Some("v2".to_string()),
                previous_version: None,
                environment: None,
                reasons: Vec::new(),
                deep_link_url: None,
                is_private_record: false,
            })
            .await;
        let _ = helpers_b
            .publish_code_fault_insight(CodeFaultInsightInput {
                event_id: None,
                project_id: "p1".to_string(),
                insight_id: "ins-2".to_string(),
                title: None,
                summary: None,
                severity: None,
                insight_type: Some("ErrorSpike".to_string()),
                service_id: None,
                service_name: None,
                code_repository_id: None,
                repository_full_name: None,
                telemetry_exception_id: Some("ex-1".to_string()),
                trace_id: Some("tr-1".to_string()),
                occurrence_count: Some(9),
                deep_link_url: None,
                is_private_record: false,
            })
            .await;
        let _ = helpers_b
            .publish_code_fault_insight(CodeFaultInsightInput {
                event_id: None,
                project_id: "p1".to_string(),
                insight_id: String::new(),
                title: None,
                summary: None,
                severity: Some("critical".to_string()),
                insight_type: None,
                service_id: None,
                service_name: Some("billing".to_string()),
                code_repository_id: None,
                repository_full_name: None,
                telemetry_exception_id: None,
                trace_id: None,
                occurrence_count: None,
                deep_link_url: None,
                is_private_record: false,
            })
            .await;

        srv.abort();
        Ok(())
    }
}
