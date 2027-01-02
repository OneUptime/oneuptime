//! Phase 3.5 (#13719): `ServerMonitorIngest` and `IncomingRequestIngest`
//! (header sanitization, webhook signature masking, all 5 inline verification
//! handshakes, the edge secret gate and 503 backpressure).
//!
//! Monitors are found by the keys requests present through a
//! [`MonitorKeyLookup`]: [`PgMonitorKeys`] reads Node's rows and what Node
//! keeps of their keys in Valkey (`ou_monitor::edge`), as Node's endpoints
//! do; [`MemoryMonitorKeys`] holds monitors registered in memory, for tests.

#[cfg(any(test, feature = "testkit"))]
use crate::auth::MemoryJobEnqueuer;
#[cfg(any(test, feature = "testkit"))]
use crate::auth::REDACTED;
use crate::auth::{JobEnqueuer, PgJobEnqueuer};
use crate::secondary::LARGE_BODY_LIMIT;
#[cfg(any(test, feature = "testkit"))]
use crate::wire::ct_eq_bytes;
use crate::wire::SentHeaders;
use crate::wire::{
    capture_request_id, declared_body_length, header_str, hmac_sha256_hex, is_sent_plain,
    json_error_with_retry_after, json_refusal, json_refusal_with_retry_after, read_body_within,
    sha256_hex, unpack_http_body, wrong_key_client, BodyReadRefusal, ClientPeer, WireCodecError,
    NO_ROOM_RETRY_AFTER_SECONDS, UNEXPLAINED_SERVER_ERROR_MESSAGE,
};
use async_trait::async_trait;
use axum::body::{to_bytes, Body, Bytes};
use axum::extract::{DefaultBodyLimit, FromRequestParts, Path, Query, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::{DateTime, SecondsFormat, Utc};
use ou_cache::{CacheBackend, DistributedLock, LockLease};
use ou_config::js_json;
use ou_http_kit::header_texts;
use ou_monitor::edge::{EdgeKeys, SignatureMemory};
use ou_monitor::incoming_request::queued_body;
use ou_monitor::incoming_request_stores::{
    IncomingRequestPendingStore, IncomingRequestReceivedAtStore, PendingRequestLimits,
};
use ou_monitor::incoming_secrets::{
    decide, PolicyMonitor, SecretDecision, SecretPolicy, SecretProblem, SecretVerdict,
};
#[cfg(any(test, feature = "testkit"))]
use ou_monitor::incoming_secrets::{hash_secret, monitor_access, PolicySecret};
#[cfg(any(test, feature = "testkit"))]
use ou_monitor::incoming_signature::seen_key;
use ou_monitor::incoming_signature::{
    bytes_to_verify, read_presented_signatures, verify, MatchedSignature, PresentedSignature,
    SignatureProblem, SigningSecret,
};
use ou_monitor::ingest_jobs::{incoming_request_pending_job, ingest_job, jobs};
use ou_monitor::json::canonical_id;
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::server_process_watch::WatchedProcesses;
use ou_runtime::app_metrics::telemetry_ingest::IngestRoute;
use ou_runtime::ingest_metrics::{ingest_metrics_middleware, route_ending, IngestRoutes};
use ou_runtime::turns::out_of_the_way;
use ou_security::http_guards::{count_json_values, GzipRequestBody};
use ou_security::request_body::{read_webhook_body, BodyRefusal};
#[cfg(any(test, feature = "testkit"))]
use ou_security::InMemoryRateLimitStore;
use ou_security::{
    count_rate_limit_refusal, count_rate_limit_unavailable, get_ipv6_network_rate_limit,
    request_body_too_large_response, seconds_until_window_end, window_index_for,
    CacheRateLimitStore, ClientIpResolver, ClusterKeyAuthorization, DistinctRefusal,
    RateLimitClient, RateLimitGranularity, RateLimitStore, RequestBodyLimit,
    RATE_LIMIT_TTL_MULTIPLIER,
};
use ou_telemetry::decode_budget::{
    DecodeByteLease, TelemetryDecodeByteBudget, DEFAULT_DECODE_BUDGET_TIMEOUT,
    DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES,
};
use parking_lot::Mutex;
#[cfg(any(test, feature = "testkit"))]
use parking_lot::RwLock;
#[cfg(any(test, feature = "testkit"))]
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Maximum length preserved from `x-oneuptime-agent-version`.
pub const MAX_AGENT_VERSION_LENGTH: usize = 128;
/// Retry-After seconds returned on 503 queue failure.
pub const MONITOR_INGEST_RETRY_AFTER_SECS: u64 = 5;
/// Maximum presented secrets hashed from one incoming request.
pub const MAX_PRESENTED_SECRETS: usize = 10;
/// Maximum verification token/challenge length echoed in handshakes.
pub const MAX_VERIFICATION_TOKEN_LEN: usize = 512;
/// Maximum DNS hostname length echoed in CloudEvents `WebHook-Allowed-Origin`.
pub const MAX_VERIFICATION_ORIGIN_LEN: usize = 253;
/// Redacted sentinel for masked third-party webhook signature headers.
pub const REDACTED_VALUE: &str = "[REDACTED]";
/// An incoming request that takes no more memory than this to read waits for no other: a
/// heartbeat, or an alert of another tool.
const READ_AT_ONCE_BYTES: usize = 4 * 1024 * 1024;

/// Node's answer to a key check whose key names no Server monitor of an
/// active project (`ExceptionMessages.MonitorNotFound`).
pub const MONITOR_NOT_FOUND_MESSAGE: &str = "Monitor not found.";

/// Node's answer to an incoming request that could not be queued
/// (`INCOMING_REQUEST_NOT_QUEUED_MESSAGE`).
pub const INCOMING_REQUEST_NOT_QUEUED_MESSAGE: &str =
    "This request could not be queued for its monitor. Send it again.";

/// The refusal of an incoming request with a body that comes to twice what is taken once it is
/// written as text: what is no text, such as a packed file, mostly becomes longer.
pub const INCOMING_REQUEST_NOT_TEXT_MESSAGE: &str = "The body of this request is not text, or not in the character set that its Content-Type names, and it is too large to be kept as it is. Check its Content-Type, or send less at once.";

/// Node's refusal when a monitor whose project requires a secret gets a
/// request that presents none (INCOMING_REQUEST_SECRET_MISSING_MESSAGE).
pub const INCOMING_REQUEST_SECRET_MISSING_MESSAGE: &str = "This project requires a secret on every incoming request. Send one of the project's incoming request secrets in the X-OneUptime-Secret header or as a Bearer token in the Authorization header, or sign the request with one (X-OneUptime-Signature). Whoever manages them finds them under Monitors > Settings > Inbound Webhook Secrets.";

/// Node's refusal when what a request presents is not one of the project's
/// secrets, or its signature was not made with one
/// (INCOMING_REQUEST_SECRET_NOT_RECOGNIZED_MESSAGE).
pub const INCOMING_REQUEST_SECRET_NOT_RECOGNIZED_MESSAGE: &str = "The secret sent with this request is not one of this project's incoming request secrets that this monitor accepts, or its signature was not made with one. Check the value in the X-OneUptime-Secret header, the Authorization header or the signature against Monitors > Settings > Inbound Webhook Secrets, where whoever manages them can also create a new one.";

/// Node's refusal when the only signatures a request carries were made too
/// far from now to be checked (INCOMING_REQUEST_SIGNATURE_EXPIRED_MESSAGE).
pub const INCOMING_REQUEST_SIGNATURE_EXPIRED_MESSAGE: &str = "This request's signature was made more than 5 minutes away from OneUptime's clock, so it is refused: a request someone captured cannot be sent again later. Sign each request when you send it, with the current time, and check the sender's clock.";

/// Node's refusal of a signed request sent again
/// (INCOMING_REQUEST_SIGNATURE_REPLAYED_MESSAGE).
pub const INCOMING_REQUEST_SIGNATURE_REPLAYED_MESSAGE: &str = "A request with this signature was already received, so this one is refused: a signed request is accepted once. Sign each request again when you send it.";

/// What a project that requires a secret answers a request that is signed and too large to try all
/// of its secrets with it.
pub const INCOMING_REQUEST_SIGNATURE_NOT_CHECKED_MESSAGE: &str = "This request is too large to check its signature with every incoming request secret of this project, so it is refused. Send less at once, or send the secret itself in the X-OneUptime-Secret header. Whoever manages the secrets can also limit each to the monitors it is for, under Monitors > Settings > Inbound Webhook Secrets.";

/// Node's refusal of a client that sent a monitor too many different wrong
/// secrets (WRONG_INCOMING_REQUEST_SECRETS_MESSAGE).
pub const WRONG_INCOMING_REQUEST_SECRETS_MESSAGE: &str = "This address has sent too many different wrong incoming request secrets or signatures to this monitor, so its requests to this monitor are refused for now. Wait for the time in the Retry-After header, then send one of the project's incoming request secrets that this monitor accepts.";

// ============================================================================
// 1. What the endpoint reads of monitors' keys
// ============================================================================

/// A server monitor registered in memory, by its agent's key.
#[cfg(any(test, feature = "testkit"))]
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerMonitorRecord {
    /// Monitor ID.
    pub monitor_id: String,
    /// Server monitor secret key.
    pub secret_key: String,
    /// What its process filters name (`ServerProcessWatch.fromMonitorSteps`).
    pub watched_processes: WatchedProcesses,
}

/// The monitor's secret key is a credential: never printed.
#[cfg(any(test, feature = "testkit"))]
impl fmt::Debug for ServerMonitorRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerMonitorRecord")
            .field("monitor_id", &self.monitor_id)
            .field("secret_key", &REDACTED)
            .field("watched_processes", &self.watched_processes)
            .finish()
    }
}

/// An Incoming Request monitor registered in memory, by its URL key, with
/// its project's secrets, each one for every monitor.
#[cfg(any(test, feature = "testkit"))]
#[derive(Clone, PartialEq, Eq)]
pub struct IncomingRequestMonitorPolicy {
    /// Monitor ID.
    pub monitor_id: String,
    /// URL secret key (`:secretkey`).
    pub secret_key: String,
    /// Whether this project requires an incoming request secret (`X-OneUptime-Secret`,
    /// `Authorization: Bearer`, or HMAC webhook signature).
    pub require_secret: bool,
    /// The project's secrets.
    pub project_secrets: Vec<String>,
}

/// The monitor's key and its project's secrets are credentials: never printed.
#[cfg(any(test, feature = "testkit"))]
impl fmt::Debug for IncomingRequestMonitorPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("IncomingRequestMonitorPolicy")
            .field("monitor_id", &self.monitor_id)
            .field("secret_key", &REDACTED)
            .field("require_secret", &self.require_secret)
            .field("project_secrets", &self.project_secrets.len())
            .finish()
    }
}

/// An Incoming Request monitor the endpoint placed, and what its project's
/// policy needs of it (`MonitorOfSecretKey`, `getPolicy`,
/// `getMonitorForPolicy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IncomingMonitorAtEdge {
    /// The monitor's id, as one spelling.
    pub monitor_id: String,
    /// Its project's id.
    pub project_id: String,
    /// What its project asks of its requests.
    pub policy: SecretPolicy,
    /// The monitor as the policy's secrets cover it.
    pub monitor: PolicyMonitor,
}

/// A Server monitor that the key of an agent names, as the endpoint answers
/// the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerAtEdge {
    /// The monitor's id, as one spelling.
    pub monitor_id: String,
    /// Whether its reports are judged: those to a project that is blocked or
    /// has not paid are not.
    pub is_judged: bool,
    /// What its process filters name.
    pub watched_processes: WatchedProcesses,
}

/// Why a lookup could not answer: the database, say.
pub type LookupError = Box<dyn std::error::Error + Send + Sync>;

/// Where the endpoint finds monitors by the keys requests present.
#[async_trait]
pub trait MonitorKeyLookup: Send + Sync + fmt::Debug {
    /// The Incoming Request monitor of `secret_key` (`findMonitorAtEdge`);
    /// `None` when there is none.
    async fn find_incoming(
        &self,
        secret_key: &str,
    ) -> Result<Option<IncomingMonitorAtEdge>, LookupError>;

    /// The values of the monitor's project's secrets, to check signatures
    /// with (`IncomingRequestSecretValues.getSigningSecrets`).
    async fn signing_secrets(
        &self,
        monitor: &IncomingMonitorAtEdge,
    ) -> Result<Vec<SigningSecret>, LookupError>;

    /// Remembers an accepted signature (`rememberAccepted`).
    async fn remember_accepted(&self, signature: &MatchedSignature) -> SignatureMemory;

    /// Forgets one whose request was not taken after all.
    async fn forget_accepted(&self, remembered: &LockLease);

    /// Writes down on the monitor what a refused request said of its secret
    /// (`recordRefusal`).
    async fn record_refusal(&self, monitor: &IncomingMonitorAtEdge, decision: &SecretDecision);

    /// The Server monitor that `secret_key` names; `None` when there is none.
    async fn find_server(&self, secret_key: &str) -> Result<Option<ServerAtEdge>, LookupError>;

    /// Keeps when the server of `monitor` reported, for a report that is not
    /// judged: once it is judged again, it is not taken for a silent one.
    async fn record_server_report(&self, monitor: &ServerAtEdge, received_at: DateTime<Utc>);
}

/// The id a secret registered in memory has: its place in the list.
#[cfg(any(test, feature = "testkit"))]
fn memory_secret_id(index: usize) -> String {
    format!("secret-{index}")
}

/// Monitors registered in memory: every key registered is known, and each
/// of a project's secrets is for every monitor.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct MemoryMonitorKeys {
    server_monitors: RwLock<Vec<ServerMonitorRecord>>,
    incoming_monitors: RwLock<Vec<IncomingRequestMonitorPolicy>>,
    seen_signatures: Mutex<HashSet<String>>,
}

#[cfg(any(test, feature = "testkit"))]
impl MemoryMonitorKeys {
    /// Registers a server monitor record.
    #[cfg(any(test, feature = "testkit"))]
    pub fn register_server_monitor(&self, rec: ServerMonitorRecord) {
        let mut guard = self.server_monitors.write();
        guard.retain(|m| m.monitor_id != rec.monitor_id);
        guard.push(rec);
    }

    /// Registers an incoming request monitor policy.
    #[cfg(any(test, feature = "testkit"))]
    pub fn register_incoming_monitor(&self, policy: IncomingRequestMonitorPolicy) {
        let mut guard = self.incoming_monitors.write();
        guard.retain(|m| m.monitor_id != policy.monitor_id);
        guard.push(policy);
    }

    fn incoming_where(
        &self,
        matches: impl Fn(&IncomingRequestMonitorPolicy) -> bool,
    ) -> Option<IncomingRequestMonitorPolicy> {
        self.incoming_monitors
            .read()
            .iter()
            .find(|m| matches(m))
            .cloned()
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl MonitorKeyLookup for MemoryMonitorKeys {
    async fn find_incoming(
        &self,
        secret_key: &str,
    ) -> Result<Option<IncomingMonitorAtEdge>, LookupError> {
        let found =
            self.incoming_where(|m| ct_eq_bytes(m.secret_key.as_bytes(), secret_key.as_bytes()));
        Ok(found.map(|registered| {
            let secrets = registered
                .project_secrets
                .iter()
                .enumerate()
                .map(|(index, secret)| PolicySecret {
                    secret_id: memory_secret_id(index),
                    secret_hash: hash_secret(secret),
                    monitor_access: monitor_access::ALL_MONITORS.to_string(),
                    monitor_ids: Vec::new(),
                    label_ids: Vec::new(),
                })
                .collect();
            IncomingMonitorAtEdge {
                project_id: registered.monitor_id.clone(),
                policy: SecretPolicy {
                    is_required: registered.require_secret,
                    secrets,
                },
                monitor: PolicyMonitor {
                    monitor_id: Some(registered.monitor_id.clone()),
                    label_ids: Vec::new(),
                },
                monitor_id: registered.monitor_id,
            }
        }))
    }

    async fn signing_secrets(
        &self,
        monitor: &IncomingMonitorAtEdge,
    ) -> Result<Vec<SigningSecret>, LookupError> {
        let registered = self.incoming_where(|m| m.monitor_id == monitor.monitor_id);
        Ok(registered
            .map(|registered| {
                registered
                    .project_secrets
                    .iter()
                    .enumerate()
                    .map(|(index, secret)| SigningSecret {
                        secret_id: memory_secret_id(index),
                        value: secret.trim().to_string(),
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    async fn remember_accepted(&self, signature: &MatchedSignature) -> SignatureMemory {
        let key = seen_key(signature);
        if !self.seen_signatures.lock().insert(key.clone()) {
            return SignatureMemory::SeenBefore;
        }
        let token = String::new();
        SignatureMemory::Kept(LockLease { key, token })
    }

    async fn forget_accepted(&self, remembered: &LockLease) {
        self.seen_signatures.lock().remove(&remembered.key);
    }

    /// Nothing is written down of a monitor registered in memory.
    async fn record_refusal(&self, _monitor: &IncomingMonitorAtEdge, _decision: &SecretDecision) {}

    async fn find_server(&self, secret_key: &str) -> Result<Option<ServerAtEdge>, LookupError> {
        let guard = self.server_monitors.read();
        Ok(guard
            .iter()
            .find(|rec| ct_eq_bytes(rec.secret_key.as_bytes(), secret_key.as_bytes()))
            .map(|rec| ServerAtEdge {
                monitor_id: rec.monitor_id.clone(),
                is_judged: true,
                watched_processes: rec.watched_processes.clone(),
            }))
    }

    /// Every monitor registered in memory is judged.
    async fn record_server_report(&self, _monitor: &ServerAtEdge, _received_at: DateTime<Utc>) {}
}

/// Monitors as Node keeps them: their rows in PostgreSQL, and what Node
/// keeps of their keys and their projects' secrets in Valkey.
#[derive(Debug)]
pub struct PgMonitorKeys {
    edge: EdgeKeys,
}

impl PgMonitorKeys {
    /// Finds monitors through `edge`.
    pub fn new(edge: EdgeKeys) -> Self {
        Self { edge }
    }
}

#[async_trait]
impl MonitorKeyLookup for PgMonitorKeys {
    async fn find_incoming(
        &self,
        secret_key: &str,
    ) -> Result<Option<IncomingMonitorAtEdge>, LookupError> {
        let Some(found) = self.edge.find_incoming(secret_key).await? else {
            return Ok(None);
        };
        let policy = self.edge.policy(found.project_id).await?;
        let monitor = self.edge.policy_monitor(&policy, found.monitor_id).await?;
        Ok(Some(IncomingMonitorAtEdge {
            monitor_id: found.monitor_id.to_string(),
            project_id: found.project_id.to_string(),
            policy,
            monitor,
        }))
    }

    async fn signing_secrets(
        &self,
        monitor: &IncomingMonitorAtEdge,
    ) -> Result<Vec<SigningSecret>, LookupError> {
        // The ids are this lookup's own, so they read as ids.
        let project_id = Uuid::parse_str(&monitor.project_id).unwrap_or_default();
        Ok(self
            .edge
            .signing_secrets(project_id, &monitor.policy)
            .await?)
    }

    async fn remember_accepted(&self, signature: &MatchedSignature) -> SignatureMemory {
        self.edge.remember_accepted(signature).await
    }

    async fn forget_accepted(&self, remembered: &LockLease) {
        self.edge.forget_accepted(remembered).await;
    }

    async fn record_refusal(&self, monitor: &IncomingMonitorAtEdge, decision: &SecretDecision) {
        let monitor_id = Uuid::parse_str(&monitor.monitor_id).unwrap_or_default();
        self.edge
            .record_refusal(monitor_id, decision, Utc::now())
            .await;
    }

    async fn find_server(&self, secret_key: &str) -> Result<Option<ServerAtEdge>, LookupError> {
        Ok(self
            .edge
            .find_server(secret_key)
            .await?
            .map(|monitor| ServerAtEdge {
                monitor_id: monitor.monitor_id.to_string(),
                is_judged: monitor.is_project_active,
                watched_processes: monitor.watched_processes,
            }))
    }

    async fn record_server_report(&self, monitor: &ServerAtEdge, received_at: DateTime<Utc>) {
        let monitor_id = Uuid::parse_str(&monitor.monitor_id).unwrap_or_default();
        self.edge
            .record_server_report(monitor_id, received_at)
            .await;
    }
}

/// Node's limit on the wrong secrets one client presents to one monitor
/// (`WrongIncomingRequestSecretLimit`, #8499), counted in Valkey as Node
/// counts it, so every server shares one count:
/// [`Self::PER_ADDRESS`] different wrong secrets, or signatures no secret
/// made, in a [`Self::WINDOW_SECONDS`] window; then every request the
/// client sends that monitor with a secret or a signature is refused until
/// the window ends. A private network address is never counted, and a
/// count that fails refuses nothing.
///
/// What is kept of a wrong secret is an HMAC of it with the monitor, under
/// a key derived from the installation's token signing key: never the
/// secret.
///
/// Node keeps each set as a Valkey set; `CacheRateLimitStore` keeps it as
/// JSON in a string, and the two cannot share a key. So the sets are kept
/// under [`Self::KEY_PREFIX`], next to those Node keeps under `incoming-request-secret:wrong-secrets:`,
/// and a server of each counts on its own until the store keeps Node's
/// sets.
pub struct WrongIncomingRequestSecretLimit {
    store: Arc<dyn RateLimitStore>,
    digest_key: [u8; 32],
    count_timeout: Duration,
    failure_logged_at: Mutex<Option<Instant>>,
}

/// The digest key is a secret: never printed.
impl fmt::Debug for WrongIncomingRequestSecretLimit {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WrongIncomingRequestSecretLimit")
            .field("store", &self.store)
            .field("count_timeout", &self.count_timeout)
            .finish_non_exhaustive()
    }
}

impl WrongIncomingRequestSecretLimit {
    /// Where they are kept here, in the store's encoding.
    pub const KEY_PREFIX: &'static str = "incoming-request-secret:wrong-secrets:json:";
    /// The window (`WRONG_INCOMING_REQUEST_SECRET_WINDOW_SECONDS`).
    pub const WINDOW_SECONDS: u64 = 15 * 60;
    /// Different wrong secrets one address may present to one monitor in a
    /// window (`WRONG_INCOMING_REQUEST_SECRETS_PER_ADDRESS`).
    pub const PER_ADDRESS: u64 = 10;
    /// What the limit is called, in its refusals' count (`scope`).
    pub const SCOPE: &'static str = "wrong incoming request secret";
    /// What the digest key is derived for
    /// (`WRONG_INCOMING_REQUEST_SECRET_DIGEST_LABEL`).
    pub const DIGEST_LABEL: &'static str = "oneuptime-wrong-incoming-request-secret-digest";
    /// How long a count may take before it is given up
    /// (`WRONG_KEY_COUNT_TIMEOUT_MS`).
    pub const COUNT_TIMEOUT: Duration = Duration::from_millis(2000);
    /// How often a failing count is logged (`COUNTER_FAILED_LOG_INTERVAL_MS`).
    pub const FAILURE_LOG_INTERVAL: Duration = Duration::from_secs(60);

    /// Counts in `store`, keeping digests made with a key derived from the
    /// installation's token signing key.
    pub fn new(store: Arc<dyn RateLimitStore>, signing_key: &str) -> Self {
        Self {
            store,
            digest_key: ou_crypto::derive_purpose_key(signing_key, Self::DIGEST_LABEL),
            count_timeout: Self::COUNT_TIMEOUT,
            failure_logged_at: Mutex::new(None),
        }
    }

    /// The same, giving a count up after `timeout`.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_count_timeout(self, timeout: Duration) -> Self {
        Self {
            count_timeout: timeout,
            ..self
        }
    }

    /// What is kept of a wrong secret's SHA-256, or of a signature, presented
    /// to the monitor (`digestOf`).
    pub fn digest_of(&self, monitor_id: &str, value: &str) -> String {
        let text = format!("{monitor_id}\n{}", value.to_lowercase());
        hmac_sha256_hex(&self.digest_key, text.as_bytes())
    }

    /// Before a request's secrets are compared (`checkBeforeComparing`):
    /// the seconds until `client`, a public address, may present secrets to
    /// the monitor again when it is over the limit already; nothing is
    /// counted.
    pub async fn check_before_comparing(&self, client: &str, monitor_id: &str) -> Option<u64> {
        let subject = canonical_id(monitor_id)?;
        self.check(client, &subject, None).await
    }

    /// Once none of a request's secrets was right (`countWrong`): counts
    /// each wrong one, and answers the seconds until the client may present
    /// secrets again when that took it over the limit.
    pub async fn count_wrong(
        &self,
        client: &str,
        monitor_id: &str,
        wrong_values: &[String],
    ) -> Option<u64> {
        let subject = canonical_id(monitor_id)?;
        let mut counted = HashSet::new();
        for value in wrong_values {
            if value.is_empty() || !counted.insert(value) {
                continue;
            }
            let digest = self.digest_of(&subject, value);
            if let Some(retry_after) = self.check(client, &subject, Some(&digest)).await {
                return Some(retry_after);
            }
        }
        None
    }

    /// `WrongKeyLimit.check`: the client's sets for the monitor, its
    /// address's and, for IPv6, its `/64`'s, in the current window.
    async fn check(&self, client: &str, subject: &str, wrong_key: Option<&str>) -> Option<u64> {
        let client = RateLimitClient::from_client_ip(client);
        let now_ms = self.store.now_ms();
        let index = window_index_for(now_ms, Self::WINDOW_SECONDS);
        // The monitor's id in a hash tag, so both sets share a slot.
        let key_for = |part: &str| format!("{}{{{subject}}}:{part}:{index}", Self::KEY_PREFIX);
        let address_key = key_for(&client.address);
        let network_key = client.ipv6_network_64.as_deref().map(key_for);
        let counting = self.store.check_and_add_distinct(
            &address_key,
            network_key.as_deref(),
            wrong_key,
            Self::PER_ADDRESS,
            get_ipv6_network_rate_limit(Self::PER_ADDRESS),
            Self::WINDOW_SECONDS * RATE_LIMIT_TTL_MULTIPLIER,
        );
        let first_in_window = match tokio::time::timeout(self.count_timeout, counting).await {
            Ok(Ok(DistinctRefusal::Allowed)) => return None,
            Ok(Ok(DistinctRefusal::Address { first_in_window })) => {
                count_rate_limit_refusal(Self::SCOPE, RateLimitGranularity::Address);
                first_in_window
            }
            Ok(Ok(DistinctRefusal::Ipv6Network { first_in_window })) => {
                count_rate_limit_refusal(Self::SCOPE, RateLimitGranularity::Ipv6Network);
                first_in_window
            }
            Ok(Err(_)) | Err(_) => {
                count_rate_limit_unavailable();
                self.log_count_failed();
                return None;
            }
        };
        if first_in_window {
            tracing::warn!(
                "IncomingRequestSecretGate: {} sent more than {} different wrong incoming request secrets for monitor {subject} in 15 minutes, so its requests for it are refused until the window ends",
                client.address,
                Self::PER_ADDRESS
            );
        }
        Some(seconds_until_window_end(now_ms, Self::WINDOW_SECONDS))
    }

    /// Logs a failing count, once a minute at most.
    fn log_count_failed(&self) {
        let mut logged_at = self.failure_logged_at.lock();
        if logged_at.is_some_and(|at| at.elapsed() < Self::FAILURE_LOG_INTERVAL) {
            return;
        }
        *logged_at = Some(Instant::now());
        tracing::warn!("WrongIncomingRequestSecretLimit: the wrong incoming request secret count failed, so incoming request secrets are compared without it");
    }
}

/// Shared runtime state for `ServerMonitorIngest` and `IncomingRequestIngest`.
#[derive(Debug, Clone)]
pub struct MonitorIngestState {
    /// Where monitors are found by their keys.
    pub keys: Arc<dyn MonitorKeyLookup>,
    /// Pluggable job enqueuer (`PgJobEnqueuer` or `MemoryJobEnqueuer`).
    pub job_enqueuer: Arc<dyn JobEnqueuer>,
    /// Wrong incoming request secrets, counted where Node counts them;
    /// nothing is counted without one, as in Node without Valkey.
    pub wrong_secrets: Option<Arc<WrongIncomingRequestSecretLimit>>,
    /// Who a wrong secret is counted for (`TRUSTED_PROXY_HOPS`).
    pub client_ip: ClientIpResolver,
    /// The clock a signature's time is held to, and a request's arrival
    /// read from.
    pub clock: fn() -> DateTime<Utc>,
    /// Per-monitor waiting-request store (`IncomingRequestPendingStore`), used
    /// when `coalesce_enabled` is `true` (#14207).
    pub pending_store: Option<IncomingRequestPendingStore>,
    /// Edge-recorded arrival times per monitor (`IncomingRequestReceivedAtStore`),
    /// read by `IncomingRequestMonitor:CheckHeartbeat` (#14207).
    pub received_at_store: Option<IncomingRequestReceivedAtStore>,
    /// Whether incoming requests coalesce per monitor through
    /// [`Self::pending_store`] (`INCOMING_REQUEST_INGEST_COALESCE_ENABLED`).
    pub coalesce_enabled: bool,
    /// Per-monitor waiting-request caps (`INCOMING_REQUEST_MAX_PENDING_*`).
    pub pending_limits: PendingRequestLimits,
    /// The memory for the large incoming requests that are read at the same time.
    pub requests_at_once: TelemetryDecodeByteBudget,
    /// The monitors registered in memory, when those are what it finds.
    #[cfg(any(test, feature = "testkit"))]
    memory: Option<Arc<MemoryMonitorKeys>>,
}

impl MonitorIngestState {
    /// Finds the monitors registered in memory, and counts nothing.
    #[cfg(any(test, feature = "testkit"))]
    pub fn new(job_enqueuer: Arc<dyn JobEnqueuer>) -> Self {
        let memory = Arc::new(MemoryMonitorKeys::default());
        Self {
            memory: Some(memory.clone()),
            ..Self::with_lookup(memory, job_enqueuer)
        }
    }

    /// Finds monitors through `keys`, and counts nothing.
    pub fn with_lookup(
        keys: Arc<dyn MonitorKeyLookup>,
        job_enqueuer: Arc<dyn JobEnqueuer>,
    ) -> Self {
        Self {
            keys,
            job_enqueuer,
            wrong_secrets: None,
            client_ip: ClientIpResolver::default(),
            clock: Utc::now,
            pending_store: None,
            received_at_store: None,
            coalesce_enabled: false,
            pending_limits: PendingRequestLimits::default(),
            requests_at_once: TelemetryDecodeByteBudget::new(
                DEFAULT_TELEMETRY_DECODE_MAX_INFLIGHT_BYTES,
            ),
            #[cfg(any(test, feature = "testkit"))]
            memory: None,
        }
    }

    /// Configures per-monitor coalescing through [`IncomingRequestPendingStore`]
    /// (`INCOMING_REQUEST_INGEST_COALESCE_ENABLED` and `INCOMING_REQUEST_MAX_PENDING_*`).
    pub fn with_pending_store(
        mut self,
        pending_store: IncomingRequestPendingStore,
        coalesce_enabled: bool,
        pending_limits: PendingRequestLimits,
    ) -> Self {
        self.pending_store = Some(pending_store);
        self.coalesce_enabled = coalesce_enabled;
        self.pending_limits = pending_limits;
        self
    }

    /// Configures edge arrival-time tracking (`IncomingRequestReceivedAtStore`)
    /// so `IncomingRequestMonitor:CheckHeartbeat` judges liveness from arrival
    /// time even during a queue backlog (#14207).
    pub fn with_received_at_store(
        mut self,
        received_at_store: IncomingRequestReceivedAtStore,
    ) -> Self {
        self.received_at_store = Some(received_at_store);
        self
    }

    /// Creates an in-memory `MonitorIngestState` for tests: wrong secrets
    /// are counted in this process.
    #[cfg(any(test, feature = "testkit"))]
    pub fn in_memory() -> (Self, Arc<MemoryJobEnqueuer>) {
        let jobs = Arc::new(MemoryJobEnqueuer::new());
        let signing_key = Uuid::new_v4().to_string();
        let wrong_secrets = WrongIncomingRequestSecretLimit::new(
            Arc::new(InMemoryRateLimitStore::new()),
            &signing_key,
        );
        let state = Self {
            wrong_secrets: Some(Arc::new(wrong_secrets)),
            ..Self::new(jobs.clone())
        };
        (state, jobs)
    }

    /// Node's endpoints on Node's datastores: monitors found in `pool`'s
    /// rows, their keys and secrets kept encrypted under `secrets`; what
    /// Node keeps in Valkey kept in `valkey`, where wrong secrets are
    /// counted, their digests made with a key derived from `signing_key`
    /// (the installation's token signing key), for the client
    /// `client_ip` resolves; jobs queued in `pool`. Without Valkey nothing
    /// is kept or counted, as in Node.
    pub fn on_postgres<B>(
        pool: PgPool,
        secrets: KeySecrets,
        valkey: Option<Arc<B>>,
        signing_key: &str,
        client_ip: ClientIpResolver,
    ) -> Self
    where
        B: CacheBackend + DistributedLock + 'static,
    {
        let cache = valkey.clone().map(|valkey| valkey as Arc<dyn CacheBackend>);
        let fence = valkey
            .clone()
            .map(|valkey| valkey as Arc<dyn DistributedLock>);
        let wrong_secrets = valkey.map(|valkey| {
            let store = Arc::new(CacheRateLimitStore::new(valkey));
            Arc::new(WrongIncomingRequestSecretLimit::new(store, signing_key))
        });
        let keys = PgMonitorKeys::new(EdgeKeys::new(pool.clone(), secrets, cache, fence));
        Self {
            wrong_secrets,
            client_ip,
            ..Self::with_lookup(Arc::new(keys), Arc::new(PgJobEnqueuer::new(pool)))
        }
    }

    /// Registers a server monitor in memory: `false`, and nothing
    /// registered, for a state that finds monitors in Node's rows.
    #[cfg(any(test, feature = "testkit"))]
    pub fn register_server_monitor(&self, rec: ServerMonitorRecord) -> bool {
        self.memory
            .as_ref()
            .map(|memory| memory.register_server_monitor(rec))
            .is_some()
    }

    /// Registers an incoming request monitor in memory: `false`, and
    /// nothing registered, for a state that finds monitors in Node's rows.
    #[cfg(any(test, feature = "testkit"))]
    pub fn register_incoming_monitor(&self, policy: IncomingRequestMonitorPolicy) -> bool {
        self.memory
            .as_ref()
            .map(|memory| memory.register_incoming_monitor(policy))
            .is_some()
    }
}

/// Builds the Axum router mounting `ServerMonitorIngest` under
/// `["/server-monitor-ingest", "/"]` and `IncomingRequestIngest` under
/// `["/incoming-request-ingest", "/"]`.
pub fn router(state: MonitorIngestState) -> Router {
    let server_mon = Router::new()
        .route(
            "/server-monitor/secret-key/verify/{secretkey}",
            get(verify_server_monitor_secret),
        )
        .route(
            "/server-monitor/response/ingest/{secretkey}",
            post(ingest_server_monitor_response),
        )
        .with_state(state.clone());

    let incoming_req = Router::new()
        .route(
            "/incoming-request/{secretkey}",
            post(handle_incoming_request)
                .get(handle_incoming_request)
                .options(handle_incoming_request),
        )
        .with_state(state);

    Router::new()
        .nest("/server-monitor-ingest", server_mon.clone())
        .merge(server_mon)
        .nest("/incoming-request-ingest", incoming_req.clone())
        .merge(incoming_req)
        .layer(axum::middleware::from_fn(capture_request_id))
        .layer(axum::middleware::from_fn_with_state(
            monitor_ingest_route as IngestRoutes,
            ingest_metrics_middleware,
        ))
        .layer(DefaultBodyLimit::max(64 * 1024 * 1024))
}

/// What the monitor ingest routes' requests are counted under in the telemetry ingestion
/// metrics, as Node counted them: an incoming request's heartbeat (sent with `GET` or `POST`)
/// and a server monitor's report.
fn monitor_ingest_route(method: &Method, path: &str) -> Option<IngestRoute> {
    let route = route_ending(
        path,
        &[
            (
                "/incoming-request/{secretkey}",
                IngestRoute::new("incoming-request", "incoming-request"),
            ),
            (
                "/server-monitor/response/ingest/{secretkey}",
                IngestRoute::new("server-monitor", "server-monitor"),
            ),
        ],
    )?;
    let counted = match route.signal {
        "incoming-request" => method == Method::GET || method == Method::POST,
        _ => method == Method::POST,
    };
    counted.then_some(route)
}

// ============================================================================
// 2. ServerMonitorIngest Handlers
// ============================================================================

async fn verify_server_monitor_secret(
    State(state): State<MonitorIngestState>,
    Path(secret_key): Path<String>,
) -> Response {
    let trimmed = secret_key.trim();
    if trimmed.is_empty() {
        return json_refusal(StatusCode::BAD_REQUEST, "Invalid Secret Key");
    }
    match state.keys.find_server(trimmed).await {
        // With the answer, what the monitor's process filters name, for the
        // agent to look for among every process (#12655). The key is right
        // while the project is not active, too: an agent that is started then
        // would end, and its server be silent once the project is active again.
        Ok(Some(server)) => (
            StatusCode::OK,
            Json(json!({ "watchedProcesses": server.watched_processes })),
        )
            .into_response(),
        Ok(None) => json_refusal(StatusCode::BAD_REQUEST, MONITOR_NOT_FOUND_MESSAGE),
        Err(error) => {
            tracing::error!(%error, "Could not look up a server monitor's key.");
            json_refusal(
                StatusCode::INTERNAL_SERVER_ERROR,
                UNEXPLAINED_SERVER_ERROR_MESSAGE,
            )
        }
    }
}

async fn ingest_server_monitor_response(
    State(state): State<MonitorIngestState>,
    Path(secret_key): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    let trimmed_key = secret_key.trim();
    if trimmed_key.is_empty() {
        return json_refusal(StatusCode::BAD_REQUEST, "Invalid Secret Key");
    }

    // Verify `secretkey` against the cached server monitor registry BEFORE reading
    // or decompressing up to 50 MiB of request body or inserting JSONB into
    // PostgreSQL `ou_jobs` (#16416).
    let server = match state.keys.find_server(trimmed_key).await {
        Ok(Some(server)) => server,
        Ok(None) => return json_refusal(StatusCode::BAD_REQUEST, MONITOR_NOT_FOUND_MESSAGE),
        Err(error) => {
            tracing::error!(%error, "Could not look up a server monitor's key during ingest.");
            return json_error_with_retry_after(
                StatusCode::SERVICE_UNAVAILABLE,
                "OneUptime's server monitor lookup is temporarily unavailable. Retry this server monitor report shortly.",
                MONITOR_INGEST_RETRY_AFTER_SECS,
            );
        }
    };

    let raw_body = match read_body_within(&headers, body, LARGE_BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(BodyReadRefusal::TooLarge) => {
            return json_refusal(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("Payload exceeds {LARGE_BODY_LIMIT} bytes."),
            );
        }
        Err(BodyReadRefusal::Broken) => {
            return json_refusal(StatusCode::BAD_REQUEST, "Could not read request body.");
        }
    };

    // An agent that is refused takes its key for a wrong one and reports less
    // and less often, up to every half an hour. So a report that is not judged
    // is taken, and when it came is kept: once the project is active again, its
    // servers are judged by their next reports, and none counts as silent.
    if !server.is_judged {
        state
            .keys
            .record_server_report(&server, (state.clock)())
            .await;
        return (StatusCode::OK, Json(json!({}))).into_response();
    }

    let (max_wire, max_decoded) = (LARGE_BODY_LIMIT, LARGE_BODY_LIMIT);
    let decoded = match unpack_http_body(&headers, &raw_body, max_wire, max_decoded, false).await {
        Ok(b) => b,
        Err(WireCodecError::TooLarge { max_bytes }) => {
            return json_refusal(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("Payload exceeds {max_bytes} bytes."),
            )
        }
        Err(err) => return json_refusal(StatusCode::BAD_REQUEST, err.to_string()),
    };

    if let Err(refusal) = count_json_values(&decoded, RequestBodyLimit::large()) {
        return refusal.into_response();
    }
    let mut payload: Value = match js_json::from_slice(&decoded) {
        Ok(Value::Object(obj)) => Value::Object(obj),
        Ok(_) => {
            return json_refusal(
                StatusCode::BAD_REQUEST,
                "Request body must be a JSON object.",
            )
        }
        Err(_) => return json_refusal(StatusCode::BAD_REQUEST, "Invalid JSON payload."),
    };

    // Copy `x-oneuptime-agent-version` (<= 128 chars) onto nested `serverMonitorResponse.agentVersion` if absent.
    if let Some(raw_ver) = header_str(&headers, "x-oneuptime-agent-version")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let version: String = raw_ver.chars().take(MAX_AGENT_VERSION_LENGTH).collect();
        if let Some(nested) = payload
            .get_mut("serverMonitorResponse")
            .and_then(Value::as_object_mut)
        {
            let already_set = nested
                .get("agentVersion")
                .and_then(Value::as_str)
                .is_some_and(|s| !s.trim().is_empty());
            if !already_set {
                nested.insert("agentVersion".to_string(), json!(version));
            }
        }
    }

    let now_iso = Utc::now().to_rfc3339();
    let job = ingest_job(
        ou_monitor::telemetry_monitor::extra_ingest_jobs::SERVER_MONITOR_INGEST,
        json!({
            "secretKey": trimmed_key,
            "serverMonitorResponse": payload,
            "receivedAt": now_iso,
            "ingestionTimestamp": now_iso,
        }),
    );

    match state.job_enqueuer.enqueue(&job).await {
        Ok(_) => (StatusCode::OK, Json(json!({}))).into_response(),
        Err(_) => json_error_with_retry_after(
            StatusCode::SERVICE_UNAVAILABLE,
            "OneUptime's monitoring queue is temporarily unavailable. Retry this server monitor report shortly.",
            MONITOR_INGEST_RETRY_AFTER_SECS,
        ),
    }
}

// ============================================================================
// 3. Header Sanitization, Signature Masking & All 5 Webhook Verifications
// ============================================================================

/// Result of sanitizing incoming request headers before queueing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedIncomingHeaders {
    /// Headers safe to store/queue (cluster key, cookies & `X-OneUptime-Secret` removed;
    /// third-party signatures masked with `[REDACTED]`).
    pub safe_headers: HashMap<String, String>,
    /// Deduplicated SHA-256 hex digests of presented `X-OneUptime-Secret` / Bearer secrets.
    pub presented_secret_hashes: Vec<String>,
}

/// Strips cluster-key headers, `Cookie`, `X-OneUptime-Secret`, and `X-OneUptime-Signature`,
/// replaces presented secrets with SHA-256 hex hashes, and masks third-party
/// webhook signatures (`X-Hub-Signature*`, `X-Slack-Signature`, `Stripe-Signature`).
pub fn sanitize_incoming_headers(headers: &HeaderMap) -> SanitizedIncomingHeaders {
    let mut safe_headers = HashMap::new();
    let mut presented_hashes = Vec::new();
    let mut seen_hashes = HashSet::new();
    // Neither the key OneUptime's services use among themselves nor the session of whoever opens
    // the address in a browser gets into a monitor's payload.
    let headers = ClusterKeyAuthorization::without_oneuptime_credentials(headers);

    for (lower, value) in header_texts(&headers) {
        // Hash X-OneUptime-Secret (and comma-joined proxy duplicates) and strip header
        if lower == "x-oneuptime-secret" {
            record_secret_candidates(&value, &mut presented_hashes, &mut seen_hashes);
            continue;
        }

        // Strip OneUptime's own signature header
        if lower == "x-oneuptime-signature" {
            continue;
        }

        // Extract Bearer token candidate from Authorization (keep header for criteria; worker masks if matched)
        if lower == "authorization" {
            if let Some(token) = incoming_bearer_token(&value) {
                present_secret(token, &mut presented_hashes, &mut seen_hashes);
            }
        }

        // Mask third-party webhook signature headers so stored payloads cannot be replayed
        if matches!(
            lower.as_str(),
            "x-hub-signature" | "x-hub-signature-256" | "x-slack-signature" | "stripe-signature"
        ) {
            safe_headers.insert(lower, REDACTED_VALUE.to_string());
            continue;
        }

        safe_headers.insert(lower, value);
    }

    SanitizedIncomingHeaders {
        safe_headers,
        presented_secret_hashes: presented_hashes,
    }
}

fn record_secret_candidates(raw: &str, out: &mut Vec<String>, seen: &mut HashSet<String>) {
    let mut candidates = vec![raw];
    if raw.contains(',') {
        candidates.extend(raw.split(','));
    }
    for cand in candidates {
        present_secret(cand, out, seen);
    }
}

/// Adds a presented secret's hash, as Node's `hashAll` does: at most
/// `MAX_PRESENTED_SECRETS`, none for a blank one, and each hash once.
fn present_secret(secret: &str, out: &mut Vec<String>, seen: &mut HashSet<String>) {
    let trimmed = secret.trim();
    if out.len() >= MAX_PRESENTED_SECRETS || trimmed.is_empty() {
        return;
    }
    let digest = sha256_hex(trimmed.as_bytes());
    if seen.insert(digest.clone()) {
        out.push(digest);
    }
}

/// The token of `Authorization: Bearer <token>` as Node's `getBearerToken`
/// reads it: the scheme in any case, then any whitespace, then the token.
fn incoming_bearer_token(value: &str) -> Option<&str> {
    let trimmed = value.trim();
    let scheme = trimmed.get(..6)?;
    let rest = &trimmed[6..];
    (scheme.eq_ignore_ascii_case("bearer") && rest.starts_with(char::is_whitespace))
        .then(|| rest.trim())
}

/// Recognized inline webhook verification handshake provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VerificationProvider {
    /// Azure Event Grid (`SubscriptionValidationEvent`).
    AzureEventGrid,
    /// Slack Events API (`url_verification`).
    Slack,
    /// Microsoft Graph change notifications (`?validationToken=`).
    MicrosoftGraph,
    /// Okta event hooks (`X-Okta-Verification-Challenge`).
    Okta,
    /// CloudEvents 1.0 webhook abuse protection (`OPTIONS` `WebHook-Request-Origin`).
    CloudEvents,
}

impl VerificationProvider {
    /// The provider as Node names it (`WebhookVerificationProvider`).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AzureEventGrid => "Azure Event Grid",
            Self::Slack => "Slack",
            Self::MicrosoftGraph => "Microsoft Graph",
            Self::Okta => "Okta",
            Self::CloudEvents => "CloudEvents",
        }
    }
}

/// Response payload & headers for a recognized webhook verification handshake.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerificationAnswer {
    /// Matched provider.
    pub provider: VerificationProvider,
    /// Optional JSON response body.
    pub json_body: Option<Value>,
    /// Optional `text/plain` response body.
    pub text_body: Option<String>,
    /// Extra protocol headers (`WebHook-Allowed-Origin`, `WebHook-Allowed-Rate`, `Allow`).
    pub extra_headers: Vec<(String, String)>,
}

impl VerificationAnswer {
    /// Converts the verification answer into an HTTP 200 response with `no-store` and `nosniff`.
    pub fn into_response(self) -> Response {
        let mut resp = if let Some(j) = self.json_body {
            (StatusCode::OK, Json(j)).into_response()
        } else if let Some(t) = self.text_body {
            (
                StatusCode::OK,
                [(header::CONTENT_TYPE, "text/plain; charset=utf-8")],
                t,
            )
                .into_response()
        } else {
            StatusCode::OK.into_response()
        };

        resp.headers_mut()
            .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
        resp.headers_mut().insert(
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        );
        for (k, v) in self.extra_headers {
            if let (Ok(hn), Ok(hv)) = (
                header::HeaderName::from_bytes(k.as_bytes()),
                HeaderValue::from_str(&v),
            ) {
                resp.headers_mut().insert(hn, hv);
            }
        }
        resp
    }
}

/// Recognizes all 5 supported inline webhook verification handshakes.
pub fn recognize_webhook_verification(
    method: &Method,
    headers: &HeaderMap,
    query: &HashMap<String, String>,
    parsed_body: &Value,
    raw_body_empty: bool,
) -> Option<VerificationAnswer> {
    match *method {
        Method::POST => recognize_event_grid(headers, parsed_body)
            .or_else(|| recognize_slack(parsed_body))
            .or_else(|| recognize_microsoft_graph(query, raw_body_empty)),
        Method::GET => recognize_okta(headers),
        Method::OPTIONS => recognize_cloudevents(headers),
        _ => None,
    }
}

fn is_opaque_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_VERIFICATION_TOKEN_LEN
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'~' | b'+' | b'/' | b'=' | b'-')
        })
}

fn is_graph_text_token(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_VERIFICATION_TOKEN_LEN
        && s.trim() == s
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(
                    b,
                    b' ' | b'.'
                        | b'_'
                        | b'~'
                        | b'+'
                        | b'/'
                        | b'='
                        | b':'
                        | b';'
                        | b','
                        | b'('
                        | b')'
                        | b'@'
                        | b'!'
                        | b'?'
                        | b'#'
                        | b'*'
                        | b'$'
                        | b'%'
                        | b'['
                        | b']'
                        | b'{'
                        | b'}'
                        | b'|'
                        | b'^'
                        | b'-'
                )
        })
}

fn is_valid_hostname(s: &str) -> bool {
    if s.is_empty() || s.len() > MAX_VERIFICATION_ORIGIN_LEN {
        return false;
    }
    s.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    })
}

fn recognize_event_grid(headers: &HeaderMap, body: &Value) -> Option<VerificationAnswer> {
    if header_str(headers, "aeg-event-type")?.trim() != "SubscriptionValidation" {
        return None;
    }
    let arr = body.as_array()?;
    if arr.len() != 1 {
        return None;
    }
    let ev = arr[0].as_object()?;
    if ev.get("eventType").and_then(Value::as_str)?
        != "Microsoft.EventGrid.SubscriptionValidationEvent"
    {
        return None;
    }
    let code = ev
        .get("data")
        .and_then(Value::as_object)?
        .get("validationCode")
        .and_then(Value::as_str)?;
    if !is_opaque_token(code) {
        return None;
    }
    Some(VerificationAnswer {
        provider: VerificationProvider::AzureEventGrid,
        json_body: Some(json!({ "validationResponse": code })),
        text_body: None,
        extra_headers: Vec::new(),
    })
}

fn recognize_slack(body: &Value) -> Option<VerificationAnswer> {
    let obj = body.as_object()?;
    if obj.get("type").and_then(Value::as_str)? != "url_verification" {
        return None;
    }
    let challenge = obj.get("challenge").and_then(Value::as_str)?;
    if !is_opaque_token(challenge) {
        return None;
    }
    Some(VerificationAnswer {
        provider: VerificationProvider::Slack,
        json_body: Some(json!({ "challenge": challenge })),
        text_body: None,
        extra_headers: Vec::new(),
    })
}

fn recognize_microsoft_graph(
    query: &HashMap<String, String>,
    raw_body_empty: bool,
) -> Option<VerificationAnswer> {
    if !raw_body_empty {
        return None;
    }
    let token = query.get("validationToken")?;
    if !is_graph_text_token(token) {
        return None;
    }
    Some(VerificationAnswer {
        provider: VerificationProvider::MicrosoftGraph,
        json_body: None,
        text_body: Some(token.clone()),
        extra_headers: Vec::new(),
    })
}

fn recognize_okta(headers: &HeaderMap) -> Option<VerificationAnswer> {
    let challenge = header_str(headers, "x-okta-verification-challenge")?.trim();
    if !is_opaque_token(challenge) {
        return None;
    }
    Some(VerificationAnswer {
        provider: VerificationProvider::Okta,
        json_body: Some(json!({ "verification": challenge })),
        text_body: None,
        extra_headers: Vec::new(),
    })
}

fn recognize_cloudevents(headers: &HeaderMap) -> Option<VerificationAnswer> {
    if header_str(headers, "access-control-request-method").is_some() {
        return None;
    }
    let origin = header_str(headers, "webhook-request-origin")?.trim();
    if !is_valid_hostname(origin) {
        return None;
    }
    Some(VerificationAnswer {
        provider: VerificationProvider::CloudEvents,
        json_body: None,
        text_body: None,
        extra_headers: vec![
            ("WebHook-Allowed-Origin".to_string(), origin.to_string()),
            ("WebHook-Allowed-Rate".to_string(), "*".to_string()),
            ("Allow".to_string(), "GET, POST, OPTIONS".to_string()),
        ],
    })
}

// ============================================================================
// 4. IncomingRequestIngest Handler (`POST|GET|OPTIONS /incoming-request/{secretkey}`)
// ============================================================================

/// A request for a monitor, as the endpoint read it.
struct SentRequest {
    headers: HeaderMap,
    /// As it came, for its signatures, but unpacked.
    body: Bytes,
    /// The field its body is queued in, and the body's text.
    queued: (&'static str, String),
    /// The body, where that is JSON.
    json: Option<Value>,
    /// What it takes of the memory for large requests, until it is answered.
    _room: Option<DecodeByteLease>,
}

/// How long `text` is within JSON.
fn length_in_json(text: &str) -> usize {
    let length_of = |byte: u8| match byte {
        b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => 2,
        0x00..=0x1f => 6,
        _ => 1,
    };
    text.bytes().map(length_of).sum()
}

/// Reads a request for a monitor of the project once there is memory for it.
async fn read_request(
    budget: &TelemetryDecodeByteBudget,
    project_id: Option<&str>,
    request: Request,
) -> Result<SentRequest, Response> {
    let limit = RequestBodyLimit::large();
    let guard = GzipRequestBody::new(limit);
    let (request, memory) = guard.receive(request).await?;
    let mut room = None;
    if memory > READ_AT_ONCE_BYTES {
        // Its text is held four times while it is kept: as it is, as what is kept of it, and twice
        // by the connection to PostgreSQL. To read it takes no more.
        let bytes = memory.saturating_mul(2);
        let timeout = Some(DEFAULT_DECODE_BUDGET_TIMEOUT);
        let waited = budget.acquire_of(project_id, bytes, timeout).await;
        room = Some(waited.map_err(|no_room| {
            json_refusal_with_retry_after(
                StatusCode::SERVICE_UNAVAILABLE,
                no_room.to_string(),
                NO_ROOM_RETRY_AFTER_SECONDS,
            )
        })?);
    }
    let (mut parts, body) = guard.unpacked(request).await?.into_parts();
    let Ok(SentHeaders(headers)) = SentHeaders::from_request_parts(&mut parts, &()).await;
    let unreadable = |error: String| json_refusal(StatusCode::BAD_REQUEST, error);
    let mut body = to_bytes(body, LARGE_BODY_LIMIT)
        .await
        .map_err(|error| unreadable(error.to_string()))?;
    if !is_sent_plain(&headers) {
        let most = LARGE_BODY_LIMIT;
        let unpacked = unpack_http_body(&headers, &body, most, most, false).await;
        body = Bytes::from(unpacked.map_err(|error| match error {
            WireCodecError::TooLarge { .. } => request_body_too_large_response(most),
            error => unreadable(error.to_string()),
        })?);
    }
    let read = || -> Result<_, BodyRefusal> {
        let (field, text, json) = queued_body(read_webhook_body(&headers, &body, limit)?);
        let length = match &json {
            Some(_) => text.len(),
            None => length_in_json(&text),
        };
        Ok((length, (field, text), json))
    };
    let (length, queued, json) = out_of_the_way(body.len(), read)
        .await
        .map_err(BodyRefusal::into_response)?;
    if length > 2 * LARGE_BODY_LIMIT {
        return Err(json_refusal(
            StatusCode::PAYLOAD_TOO_LARGE,
            INCOMING_REQUEST_NOT_TEXT_MESSAGE,
        ));
    }
    Ok(SentRequest {
        headers,
        body,
        queued,
        json,
        _room: room,
    })
}

async fn handle_incoming_request(
    State(state): State<MonitorIngestState>,
    Path(secret_key): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    ClientPeer(peer): ClientPeer,
    request: Request,
) -> Result<Response, Response> {
    let received_at = (state.clock)();
    let method = request.method().clone();
    let trimmed_key = secret_key.trim();
    if trimmed_key.is_empty() {
        return Err(json_refusal(StatusCode::BAD_REQUEST, "Invalid Secret Key"));
    }
    let declared = declared_body_length(request.headers());
    if declared.is_some_and(|length| length > LARGE_BODY_LIMIT as u64) {
        return Err(request_body_too_large_response(LARGE_BODY_LIMIT));
    }

    // Anybody can send a request here, so the key in its address is looked up before its body is
    // read. Nothing is kept of a request with a key that no monitor has, and its answer does not
    // tell that there is none.
    let Some(monitor) = state.keys.find_incoming(trimmed_key).await.transpose() else {
        GzipRequestBody::new(RequestBodyLimit::large())
            .read_past(request.into_body())
            .await?;
        return Ok((StatusCode::OK, Json(json!({}))).into_response());
    };
    let project_id = monitor.as_ref().ok().map(|found| found.project_id.clone());
    let sent = read_request(&state.requests_at_once, project_id.as_deref(), request).await?;
    let SentRequest {
        headers,
        body,
        queued: (body_field, body_text),
        json,
        _room,
    } = sent;
    let sanitized = sanitize_incoming_headers(&headers);
    let json = json.unwrap_or_default();
    let verification =
        recognize_webhook_verification(&method, &headers, &query, &json, body.is_empty());
    drop(json);

    // A project that requires a secret refuses a request without one here,
    // before anything about it is recorded; a request whose monitor could not
    // be looked up goes on, and the worker decides.
    let client = wrong_key_client(&headers, peer, &state.client_ip);
    let edge = EdgeRequest {
        monitor,
        presented: &sanitized.presented_secret_hashes,
        client: client.as_deref(),
        headers: &headers,
        body: &body,
        now_seconds: received_at.timestamp(),
    };
    let decision = match decide_at_edge(&state, edge).await {
        Ok(decision) => decision,
        Err(EdgeRefusal::TooManyWrongSecrets {
            retry_after_seconds,
        }) => {
            return Err(json_refusal_with_retry_after(
                StatusCode::TOO_MANY_REQUESTS,
                WRONG_INCOMING_REQUEST_SECRETS_MESSAGE,
                retry_after_seconds,
            ))
        }
        Err(EdgeRefusal::NotAuthenticated(message)) => {
            return Err(json_refusal(StatusCode::UNAUTHORIZED, message))
        }
    };
    drop(body);

    // A handshake is answered only for a monitor's key, once its project's
    // requirement lets it through.
    let answered = verification.filter(|_| decision.may_record_arrival);
    let probe_id = sanitized
        .safe_headers
        .get("oneuptime-probe-id")
        .filter(|id| !id.is_empty())
        .cloned();

    // CloudEvents OPTIONS validation does not enqueue a monitor heartbeat
    let is_for_monitor = method != Method::OPTIONS;
    if is_for_monitor {
        // A signature checked here presents the secret it was made with.
        let mut all_hashes = sanitized.presented_secret_hashes.clone();
        if let Some(signed) = &decision.signed_with_secret_hash {
            if !all_hashes.contains(signed) {
                all_hashes.push(signed.clone());
            }
        }
        // On MonitorIngest, in Node's fields (`IncomingRequestIngestJobData`).
        // With coalescing on (`INCOMING_REQUEST_INGEST_COALESCE_ENABLED=true`,
        // the default in production), the request is stored in
        // `IncomingRequestPendingStore` BEFORE the deduplicated
        // `incoming-request-pending` job is enqueued (#14207). With coalescing
        // off, or when it cannot be stored, each request is queued as its own
        // `incoming-request-ingest` job.
        let mut data = json!({
            "secretKey": trimmed_key,
            "requestHeaders": sanitized.safe_headers,
            "requestMethod": method.as_str(),
            "ingestionTimestamp": received_at.to_rfc3339_opts(SecondsFormat::Millis, true),
            "presentedSecretHashes": all_hashes,
        });
        data[body_field] = Value::String(body_text);
        if let Some(probe_id) = &probe_id {
            data["receivedViaProbeId"] = json!(probe_id);
        }
        if let Some(problem) = decision.signature_problem {
            data["signatureProblem"] = json!(problem.as_str());
        }
        // A probe that relayed the request has answered its sender itself.
        if let (Some(answer), None) = (&answered, &probe_id) {
            data["answeredVerification"] = json!(answer.provider.as_str());
        }

        let project = project_id.and_then(|id| id.parse().ok());
        if !is_taken(&state, trimmed_key, project, data, &decision).await {
            // Its sender is asked to send it again, and may have signed it once for all (#17511).
            for remembered in &decision.remembered_signatures {
                state.keys.forget_accepted(remembered).await;
            }
            return Err(json_refusal_with_retry_after(
                StatusCode::SERVICE_UNAVAILABLE,
                INCOMING_REQUEST_NOT_QUEUED_MESSAGE,
                MONITOR_INGEST_RETRY_AFTER_SECS,
            ));
        }

        // Record arrival at the edge (best effort — never fails the request) so
        // `IncomingRequestMonitor:CheckHeartbeat` judges liveness from arrival
        // time even during a queue backlog (#14207). Only once the request is
        // known to count; an untracked request is recorded by the worker once
        // accepted.
        if decision.may_record_arrival {
            if let Some(store) = &state.received_at_store {
                store.advance_if_tracked(trimmed_key, received_at).await;
            }
        }
    }

    if let Some(answer) = answered {
        return Ok(answer.into_response());
    }

    Ok((StatusCode::OK, Json(json!({}))).into_response())
}

/// Keeps a request with the others that wait for its monitor and queues the one job for them, or
/// queues it on its own: `false` when it is lost unless its sender sends it again.
async fn is_taken(
    state: &MonitorIngestState,
    secret_key: &str,
    project: Option<Uuid>,
    data: Value,
    decision: &EdgeDecision,
) -> bool {
    if let Some(pending) = state
        .pending_store
        .as_ref()
        .filter(|_| state.coalesce_enabled)
    {
        let request_id = Uuid::new_v4().to_string();
        let limits = Some(state.pending_limits);
        match pending.push(secret_key, &request_id, &data, limits).await {
            Ok(kept) => {
                if kept.skipped > 0 {
                    tracing::debug!(
                        skipped = kept.skipped,
                        "Incoming request kept; older waiting request(s) of its monitor were skipped to stay within the limit."
                    );
                }
                let hash = IncomingRequestPendingStore::get_secret_key_hash(secret_key);
                let job = incoming_request_pending_job(&hash, project, Duration::ZERO);
                let Err(error) = state.job_enqueuer.enqueue(&job).await else {
                    return true;
                };
                tracing::warn!(%error, "No job could be queued to evaluate an incoming request.");
                // It waits until the sweep of the heartbeats queues one (#17511). One whose
                // signature could not be checked would be refused then.
                if !decision.has_unchecked_signature {
                    return true;
                }
                if let Err(error) = pending.remove(&hash, &request_id).await {
                    tracing::warn!(%error, "An incoming request that was not taken still waits. It is evaluated also when its sender sends it again.");
                }
                return false;
            }
            Err(error) => tracing::warn!(
                %error,
                "An incoming request is not kept with its monitor's waiting ones: it is queued on its own."
            ),
        }
    }
    let job = ingest_job(jobs::INCOMING_REQUEST_INGEST, data);
    state.job_enqueuer.enqueue(&job).await.is_ok()
}

/// What the endpoint decided of a request it lets through
/// (`IncomingRequestSecretEdgeDecision`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EdgeDecision {
    /// Whether the request is known to count for its monitor: a handshake
    /// is answered only then.
    pub may_record_arrival: bool,
    /// The SHA-256 of the secret a signature checked here was made with.
    pub signed_with_secret_hash: Option<String>,
    /// Why a signature checked here was not accepted, when no secret made
    /// one.
    pub signature_problem: Option<SecretProblem>,
    /// The signatures it was accepted on, as they are remembered.
    pub remembered_signatures: Vec<LockLease>,
    /// It has a signature that could not be checked here, and nothing checks it later.
    pub has_unchecked_signature: bool,
}

/// Why the endpoint refused a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeRefusal {
    /// 401, in these words.
    NotAuthenticated(&'static str),
    /// 429: the client sent the monitor too many different wrong secrets.
    TooManyWrongSecrets { retry_after_seconds: u64 },
}

/// A request as the endpoint decides on it.
struct EdgeRequest<'a> {
    /// Its monitor, or why that could not be looked up.
    monitor: Result<IncomingMonitorAtEdge, LookupError>,
    /// The SHA-256 of each secret it presents.
    presented: &'a [String],
    /// Its client, when that is a public address.
    client: Option<&'a str>,
    headers: &'a HeaderMap,
    /// The body as it came, for its signatures.
    body: &'a [u8],
    now_seconds: i64,
}

/// What a project that requires a secret answers a request it refuses
/// (`getRefusalMessage`).
pub fn refusal_message(verdict: SecretVerdict, problem: Option<SecretProblem>) -> &'static str {
    match (verdict, problem) {
        (SecretVerdict::NotRecognized, Some(SecretProblem::ExpiredSignature)) => {
            INCOMING_REQUEST_SIGNATURE_EXPIRED_MESSAGE
        }
        (SecretVerdict::NotRecognized, _) => INCOMING_REQUEST_SECRET_NOT_RECOGNIZED_MESSAGE,
        _ => INCOMING_REQUEST_SECRET_MISSING_MESSAGE,
    }
}

/// What a signature that was not accepted means for the request
/// (`toSecretProblem`).
fn to_secret_problem(problem: Option<SignatureProblem>) -> Option<SecretProblem> {
    problem.map(|problem| match problem {
        SignatureProblem::NoMatch | SignatureProblem::TooMuchToTry => SecretProblem::WrongSecret,
        SignatureProblem::Expired => SecretProblem::ExpiredSignature,
    })
}

/// A header's values as Node's HTTP parser hands them on: joined with `", "`.
fn joined_header(headers: &HeaderMap, name: &str) -> Option<String> {
    let values: Vec<&str> = headers
        .get_all(name)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .collect();
    (!values.is_empty()).then(|| values.join(", "))
}

/// The edge could not decide - PostgreSQL unreachable, say: the worker
/// decides on the job, and nothing is answered as for the monitor.
fn could_not_decide(error: &LookupError, signatures: &[PresentedSignature]) -> EdgeDecision {
    tracing::error!(%error, "Could not check an incoming request against its project's secret requirement at the endpoint. The worker checks it.");
    EdgeDecision {
        has_unchecked_signature: !signatures.is_empty(),
        ..EdgeDecision::default()
    }
}

/// The project's decision on the request, at the endpoint
/// (`IncomingRequestSecretGate.decideAtEdge`): a request whose monitor could
/// not be looked up goes on undecided, one its project's requirement refuses
/// is refused, and a client that sent the monitor too many different wrong
/// secrets is refused until its window ends.
async fn decide_at_edge(
    state: &MonitorIngestState,
    request: EdgeRequest<'_>,
) -> Result<EdgeDecision, EdgeRefusal> {
    let signatures = read_presented_signatures(|name| joined_header(request.headers, name));
    let monitor = match request.monitor {
        Ok(monitor) => monitor,
        Err(error) => return Ok(could_not_decide(&error, &signatures)),
    };
    let policy = &monitor.policy;
    let presents_credential = !request.presented.is_empty() || !signatures.is_empty();
    // Only a refusal can be guessed against: only then is it counted.
    let counter = state
        .wrong_secrets
        .as_deref()
        .zip(request.client)
        .filter(|_| policy.is_required && presents_credential);
    if let Some((limit, client)) = counter {
        if let Some(retry_after_seconds) = limit
            .check_before_comparing(client, &monitor.monitor_id)
            .await
        {
            return Err(EdgeRefusal::TooManyWrongSecrets {
                retry_after_seconds,
            });
        }
    }
    let verification = if signatures.is_empty() || policy.secrets.is_empty() {
        None
    } else {
        let mut secrets = match state.keys.signing_secrets(&monitor).await {
            Ok(secrets) => secrets,
            Err(error) => return Ok(could_not_decide(&error, &signatures)),
        };
        policy.put_first_for(&monitor.monitor, &mut secrets);
        let bytes = bytes_to_verify(&signatures, request.body, &secrets);
        let verify = || verify(&signatures, request.body, &secrets, request.now_seconds);
        Some(out_of_the_way(bytes, verify).await)
    };
    let matched_secret = verification
        .as_ref()
        .and_then(|verification| verification.matched_secret_id.as_deref());
    let signed_with_secret_hash = matched_secret
        .and_then(|id| policy.secrets.iter().find(|secret| secret.secret_id == id))
        .map(|secret| secret.secret_hash.clone());
    let problem = verification.as_ref().and_then(|one| one.problem);
    let signature_problem = to_secret_problem(problem);
    let mut presented = request.presented.to_vec();
    presented.extend(signed_with_secret_hash.clone());
    let decision = decide(policy, &presented, &monitor.monitor, signature_problem);

    // A request the requirement accepts on its signature alone is accepted
    // once: the same signed request sent again is refused.
    let accepted_signatures = verification
        .as_ref()
        .map(|verification| verification.matched_signatures.as_slice())
        .filter(|_| policy.is_required && decision.verdict == SecretVerdict::Accepted)
        .unwrap_or_default();
    let accepted_without_signature = || {
        !request.presented.is_empty()
            && decide(policy, request.presented, &monitor.monitor, None).verdict
                == SecretVerdict::Accepted
    };
    let mut remembered_signatures = Vec::new();
    if !accepted_signatures.is_empty() && !accepted_without_signature() {
        // Without a time, the same body has the same signature each time it is sent. Another
        // signature with a new time says then that it is sent anew.
        let has_time = accepted_signatures.iter().any(|one| one.has_timestamp);
        for signature in accepted_signatures {
            match state.keys.remember_accepted(signature).await {
                SignatureMemory::SeenBefore if signature.has_timestamp || !has_time => {
                    return Err(EdgeRefusal::NotAuthenticated(
                        INCOMING_REQUEST_SIGNATURE_REPLAYED_MESSAGE,
                    ));
                }
                SignatureMemory::Kept(remembered) => remembered_signatures.push(remembered),
                SignatureMemory::SeenBefore | SignatureMemory::NotKept => {}
            }
        }
    }

    if decision.verdict.is_refused() {
        // Each secret it presented, and each signature no secret made.
        let mut wrong_values = decision.wrong_secret_hashes.clone();
        wrong_values.extend(verification.map(|v| v.wrong_digests).unwrap_or_default());
        let counted = counter.filter(|_| !wrong_values.is_empty());
        if let Some((limit, client)) = counted {
            if let Some(retry_after_seconds) = limit
                .count_wrong(client, &monitor.monitor_id, &wrong_values)
                .await
            {
                state.keys.record_refusal(&monitor, &decision).await;
                return Err(EdgeRefusal::TooManyWrongSecrets {
                    retry_after_seconds,
                });
            }
        }
        // It never reaches the worker: the monitor learns of it here.
        state.keys.record_refusal(&monitor, &decision).await;
        let message = match problem {
            Some(SignatureProblem::TooMuchToTry) if presented.is_empty() => {
                INCOMING_REQUEST_SIGNATURE_NOT_CHECKED_MESSAGE
            }
            _ => refusal_message(decision.verdict, decision.problem),
        };
        return Err(EdgeRefusal::NotAuthenticated(message));
    }

    Ok(EdgeDecision {
        may_record_arrival: true,
        signature_problem: signature_problem.filter(|_| signed_with_secret_hash.is_none()),
        signed_with_secret_hash,
        remembered_signatures,
        has_unchecked_signature: false,
    })
}
