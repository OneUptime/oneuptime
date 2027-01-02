//! Axum HTTP server routes and security middleware for Runbooks, Public Webhooks,
//! Runner Ingress (`/runner-ingest/*` + legacy alias `/runbook-agent-ingest/*`),
//! Kubernetes AI Agent Ingress (`/kubernetes-ai-agent-ingest/*`), and
//! Resource AI Agent Ingress (`/resource-ai-agent-ingest/*`).

mod ai_agents;
mod claim_waiter;
mod helpers_and_operators;
mod in_cluster_runner;
mod runner_ingest;
mod webhook_messages;

pub use ai_agents::*;
use claim_waiter::RunnerJobWaiter;
pub use helpers_and_operators::*;
use in_cluster_runner::handle_register_kubernetes_agent;
pub use runner_ingest::*;
pub use webhook_messages::RUNBOOK_WEBHOOK_COUNTER_UNAVAILABLE_MESSAGE;

use crate::ai_output::{redact_ai_job_result, AiJobTextRedactor, ResourceCommand};
use crate::engine::{
    Runbook, RunbookExecution, RunbookExecutionEngine, RunnerConnectionStatus,
    AI_COMMANDS_OFF_CLAIM_MESSAGE, AI_COMMANDS_OFF_STOP_MESSAGE,
};
use crate::governance::{RunnerJob, RunnerJobResult};
use crate::in_cluster_runner::UnusedRunnerLooks;
use crate::linked_records::LinkedRecords;
use crate::pg_store::{
    parse_cloud_ai_agent_key, CloudAiAgentAuthResult, PgRunbookStore, PgRunbookStoreError,
};
use axum::{
    extract::DefaultBodyLimit,
    http::{header, HeaderMap, HeaderValue, StatusCode},
    middleware::from_fn,
    response::Response,
    routing::post,
    Router,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_base_api::AuthResolver;
use ou_cache::{keep_sent_lines, CacheBackend, PubSubBackend};
use ou_crypto::timing_safe_equal;
use ou_db_pg::server_products::{ProductKey, ServerProducts};
use ou_db_pg::AuditEmitter;
use ou_runtime::fleet_logs::{read_sent_lines, CHECK_IN_LINES_FIELD};
use ou_runtime::log_level::{RaisedLogLevel, RAISED_LOG_LEVEL_KEY_PREFIX};
use ou_runtime::requests::{end_with_client, spawn};
use ou_security::{
    count_client_request, seconds_until_window_end, window_index_for, ClientCounterSpec,
    FixedCounterSpec, InMemoryRateLimitStore, RateLimitStore, WrongComponentKeyLimit,
    RATE_LIMIT_TTL_MULTIPLIER,
};
use ou_telemetry::auth::{
    authorize_before_body, extract_ingestion_token, AuthRefusal, InMemoryQueueShedder, KeyLookup,
    RpmDecision, RpmRateLimiter, TelemetryIngestSurface, INVALID_INGESTION_TOKEN_MESSAGE,
    MISSING_INGESTION_TOKEN_MESSAGE, UNEXPLAINED_SERVER_ERROR_MESSAGE,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

// ============================================================================
// Constants & Limits
// ============================================================================

/// Default per-IP webhook call rate limit per minute. The addresses of one IPv6 network (`/64`)
/// have ten times that together.
pub const RUNBOOK_WEBHOOK_CALLS_PER_ADDRESS_PER_MINUTE: u64 = 120;
/// Default per-runbook webhook start rate limit per minute.
pub const RUNBOOK_WEBHOOK_RUNS_PER_MINUTE: u64 = 30;
/// Default concurrent active webhook-started executions per runbook.
pub const RUNBOOK_WEBHOOK_MAX_ACTIVE_RUNS: usize = 10;
/// Maximum decompressed JSON body size accepted on Runner and AI agent ingest routes (50 MiB,
/// matching Node's `RequestBodyLimit.ts` and `GzipRequestBodyMiddleware`).
pub const MAX_INGEST_DECOMPRESSED_BODY_BYTES: usize = 50 * 1024 * 1024;
/// How long an online AI agent may send nothing, once another one was refused its place, before
/// that one takes it (Node's `KUBERNETES_AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS` and
/// `RESOURCE_AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS`).
pub(super) const AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS: u64 = 40;
/// Longest a `claim-next-job` long-poll may wait for a pending job (`AgentClaimLongPoll.ts`).
pub const MAX_AGENT_CLAIM_WAIT_SECONDS: u64 = 25;
/// Reverse proxies assumed in front of the server (Node's `TRUSTED_PROXY_HOPS` default).
pub const DEFAULT_TRUSTED_PROXY_HOPS: usize = 1;
/// Longest text read as an address (Node's `MAX_IP_CANDIDATE_LENGTH`, ClientIp.ts).
pub(super) const MAX_IP_CANDIDATE_LENGTH: usize = 64;
/// When a Kubernetes AI agent refused because its cluster's previous in-cluster Runner is online
/// tries again (`KUBERNETES_AI_AGENT_REGISTRATION_RETRY_AFTER_SECONDS`): it clears within seconds
/// on a helm upgrade.
pub const LEGACY_RUNNER_ONLINE_RETRY_AFTER_SECS: u64 = 20;
/// How long a Runner's last heartbeat keeps it online (`RunnerLiveStatus`'s alive window,
/// `RUNNER_ALIVE_WINDOW_IN_MINUTES`).
pub(crate) const RUNNER_ALIVE_WINDOW_SECONDS: i64 = 5 * 60;
/// The requests a minute a server key makes to a registration route when its owner set none
/// (`DEFAULT_IDENTITY_REGISTRATION_REQUESTS_PER_MINUTE`): a registration is a handful of calls in
/// an agent's life, so a key hammering it is abuse, not traffic. A limit set on the key wins.
pub const DEFAULT_REGISTRATION_REQUESTS_PER_MINUTE: u64 = 30;
/// What an agent is told whose account's own key is wrong, or works no longer.
pub(super) const CLOUD_AI_AGENT_KEY_REFUSED_MESSAGE: &str = "This Cloud AI agent key is not the cloud account's: it was replaced by a newer one, revoked by Reset agent, never connected within a day of being made, or its account was removed. Run the agent's setup command again: Change on the account's AI agent page in OneUptime shows it.";
/// The most AI agents of one kind, and the most in-cluster Runners, a project holds, and the most
/// of them made in an hour (`MAX_KUBERNETES_AI_AGENTS_PER_PROJECT`,
/// `MAX_RESOURCE_AI_AGENTS_PER_PROJECT`, `MAX_KUBERNETES_AGENT_RUNNERS_PER_PROJECT`,
/// `MAX_NEW_*_PER_PROJECT_PER_HOUR`): a registration takes only an ingestion key, which
/// every collector and CI job holds, so the rows it makes are bounded like anything else a key
/// can create.
pub const MAX_AI_AGENTS_PER_PROJECT: i64 = 250;
/// See [`MAX_AI_AGENTS_PER_PROJECT`].
pub const MAX_NEW_AI_AGENTS_PER_PROJECT_PER_HOUR: i64 = 30;
/// After how many days without a word a resource AI agent makes room for a new one once the
/// project is at its cap (`RESOURCE_AI_AGENT_RECLAIM_AFTER_DAYS`).
pub const RESOURCE_AI_AGENT_RECLAIM_AFTER_DAYS: i64 = 7;

/// What an operator route answers a caller with no credentials (Node's
/// `DatabaseCommonInteractionPropsUtil.AUTHENTICATION_REQUIRED_MESSAGE`).
pub(super) const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";
/// What a refused complete, skip or cancel says (`RUNBOOK_ADVANCE_REFUSED_MESSAGE`).
pub(super) const RUNBOOK_ADVANCE_REFUSED_MESSAGE: &str =
    "You do not have permission to change runbook executions in this project.";
/// What a refused read or reset of a webhook URL says (`RunbookTriggerAccess`).
pub(super) const RUNBOOK_WEBHOOK_URL_REFUSED_MESSAGE: &str = "You do not have permission to see or reset this runbook's webhook URL. It starts runs of the runbook, so it is shown only to people who may edit the runbook and run it.";
/// What a runbook or run of another project is answered with (Node's
/// `CommonAPI.assertResourceBelongsToProject`).
pub(super) const OTHER_PROJECT_MESSAGE: &str =
    "You are not authorized to access this project's data.";

/// Payload fields forbidden on Resource AI Agent commands (credentials must stay local to agent).
pub const RESOURCE_AGENT_CREDENTIAL_PAYLOAD_FIELDS: &[&str] = &[
    "credential",
    "credentialId",
    "kubernetesCredential",
    "kubernetesCredentialId",
    "kubernetesClusterId",
    "apiServerUrl",
    "token",
    "apiToken",
    "apiKey",
    "password",
    "secret",
    "privateKey",
    "caCertificate",
    "kubeconfig",
    "keyring",
    "connectionString",
];

// ============================================================================
// Server-Side Registry Models
// ============================================================================

/// Authoritative server-granted capabilities for a Runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunnerCapabilitySet {
    /// Whether this Runner may execute runbook steps.
    pub can_run_runbooks: bool,
    /// Whether this Runner may execute AI code-fix tasks.
    pub can_run_code_fix_tasks: bool,
    /// Whether this Runner may execute AI-composed remediation/investigation commands.
    pub can_run_ai_commands: bool,
}

impl Default for RunnerCapabilitySet {
    fn default() -> Self {
        Self {
            can_run_runbooks: true,
            can_run_code_fix_tasks: false,
            can_run_ai_commands: false,
        }
    }
}

/// Registered Runner record on the server.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredRunner {
    /// Runner UUID.
    pub id: Uuid,
    /// Owning project ID (`None` for shared Global Runners).
    pub project_id: Option<Uuid>,
    /// Secret runner key compared in constant time.
    pub key: String,
    /// Whether this Runner is a shared Global Runner.
    pub is_global_runner: bool,
    /// Whether this Runner is an in-cluster kubernetes-agent Runner.
    pub is_kubernetes_agent: bool,
    /// The cluster an in-cluster kubernetes-agent Runner says it is in.
    pub cluster_identifier: Option<String>,
    /// Server-granted capabilities (authoritative upper bound).
    pub capabilities: RunnerCapabilitySet,
    /// Last reported Runner version.
    pub version: Option<String>,
    /// Last reported host metadata.
    pub host_info: Value,
    /// Whether the Runner takes AI code fixes, as it said on its last heartbeat; `None` for one
    /// that did not say, as releases before 14.0.103 do not.
    pub takes_code_fixes: Option<bool>,
    /// Current connection status.
    pub connection_status: RunnerConnectionStatus,
    /// Last heartbeat timestamp.
    pub last_alive: Option<DateTime<Utc>>,
}

impl std::fmt::Debug for RegisteredRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisteredRunner")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("key_set", &!self.key.is_empty())
            .field("is_global_runner", &self.is_global_runner)
            .field("is_kubernetes_agent", &self.is_kubernetes_agent)
            .field("cluster_identifier", &self.cluster_identifier)
            .field("capabilities", &self.capabilities)
            .field("version", &self.version)
            .field("takes_code_fixes", &self.takes_code_fixes)
            .field("connection_status", &self.connection_status)
            .field("last_alive", &self.last_alive)
            .finish_non_exhaustive()
    }
}

/// Registered Kubernetes AI Agent record.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredKubernetesAiAgent {
    /// Agent UUID.
    pub id: Uuid,
    /// Owning project ID.
    pub project_id: Uuid,
    /// Cluster name / identifier.
    pub cluster_identifier: String,
    /// The SHA-256 hex digest of the agent's key (`keyHash`): the key itself is never kept.
    pub key: String,
    /// Connection status.
    pub connection_status: RunnerConnectionStatus,
    /// Last heartbeat timestamp.
    pub last_alive: Option<DateTime<Utc>>,
    /// Reported agent version.
    pub version: Option<String>,
}

impl std::fmt::Debug for RegisteredKubernetesAiAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisteredKubernetesAiAgent")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("cluster_identifier", &self.cluster_identifier)
            .field("key_set", &!self.key.is_empty())
            .field("connection_status", &self.connection_status)
            .field("last_alive", &self.last_alive)
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

/// Registered Resource AI Agent record.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredResourceAiAgent {
    /// Agent UUID.
    pub id: Uuid,
    /// Owning project ID.
    pub project_id: Uuid,
    /// Resource kind (e.g., `"Docker"`, `"Host"`, `"DatabaseServer"`, `"Proxmox"`).
    pub resource_type: String,
    /// Resource identifier bound to this agent.
    pub resource_identifier: String,
    /// Human-readable resource name.
    pub resource_name: String,
    /// The SHA-256 hex digest of the agent's key (`keyHash`): the key itself is never kept.
    pub key: String,
    /// Connection status.
    pub connection_status: RunnerConnectionStatus,
    /// Last heartbeat timestamp.
    pub last_alive: Option<DateTime<Utc>>,
    /// Reported agent version.
    pub version: Option<String>,
}

impl std::fmt::Debug for RegisteredResourceAiAgent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RegisteredResourceAiAgent")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("resource_type", &self.resource_type)
            .field("resource_identifier", &self.resource_identifier)
            .field("resource_name", &self.resource_name)
            .field("key_set", &!self.key.is_empty())
            .field("connection_status", &self.connection_status)
            .field("last_alive", &self.last_alive)
            .field("version", &self.version)
            .finish_non_exhaustive()
    }
}

/// Server-side `ExternalMcpServer` credential record injected for `McpProxy` jobs.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExternalMcpServerConfig {
    /// Server UUID.
    pub id: Uuid,
    /// Owning project ID.
    pub project_id: Uuid,
    /// Transport URL (for HTTP/SSE) or command name (for stdio).
    pub endpoint: String,
    /// Transport mode (`"http"`, `"sse"`, or `"stdio"`).
    pub transport: String,
    /// The headers a call signs in with, decrypted: `Authorization: Bearer` for a bearer
    /// token, or the saved headers.
    pub headers: HashMap<String, String>,
    /// The OAuth client a call signs in with (`tokenUrl`, `clientId`, `clientSecret`, `scope`,
    /// `audience`), decrypted, for `OAuthClientCredentials`.
    #[serde(default)]
    pub oauth: Option<Value>,
    /// The secrets the Runner keeps out of a call's output: the token, the header values, the
    /// client secret.
    #[serde(default)]
    pub secret_values: Vec<String>,
    /// For a server that is a program its Runner starts: its command, arguments, working
    /// directory and environment, as the server's settings say.
    #[serde(default)]
    pub stdio: Option<Value>,
    /// Whether the server is turned on; a disabled one is never handed to a Runner.
    #[serde(default = "default_true")]
    pub is_enabled: bool,
}

pub(super) fn default_true() -> bool {
    true
}

/// The credential type the Runner's MCP proxy accepts (`MCP_PROXY_CREDENTIAL_TYPE`).
pub const MCP_PROXY_CREDENTIAL_TYPE: &str = "McpProxyHeaders";

/// `prepareMcpProxyClaim`'s refusals.
pub(super) const MCP_PROXY_NEEDS_NEWER_RUNNER: &str = "This external MCP server routes through a Runner proxy, and this Runner is too old to proxy MCP calls, so nothing was sent. Update the Runner to your server's version (pull its image again and restart it), then try again.";
pub(super) const MCP_PROXY_SERVER_NOT_FOUND_MESSAGE: &str =
    "The External MCP Server for this proxy job was not found in this project.";
pub(super) const MCP_PROXY_SERVER_DISABLED_MESSAGE: &str =
    "The External MCP Server is disabled, so this proxy job was not sent to the Runner.";
pub(super) const MCP_PROXY_INVALID_SERVER_MESSAGE: &str =
    "MCP proxy request did not reference a valid External MCP Server ID.";
pub(super) const MCP_PROXY_NO_PROGRAM_MESSAGE: &str =
    "The settings of the External MCP Server no longer name a program for the Runner to start, so this proxy job was not sent to the Runner. Try again.";
pub(super) const MCP_PROXY_AI_UNCONFIRMED_MESSAGE: &str = "OneUptime could not confirm that OneUptime AI is enabled for this project, so the MCP proxy request was not handed to the Runner.";

/// The values of the environment of the program `stdio` (the settings of a server that its Runner
/// starts) that are kept out of what the program answers: those long enough to be a secret.
pub(crate) fn mcp_program_secrets(stdio: Option<&Value>) -> Vec<String> {
    let environment = stdio
        .and_then(|stdio| stdio.get("env"))
        .and_then(Value::as_object);
    environment
        .into_iter()
        .flat_map(Map::values)
        .filter_map(Value::as_str)
        .filter(|value| value.len() >= 4)
        .map(str::to_string)
        .collect()
}

impl ExternalMcpServerConfig {
    /// The credential an `McpProxy` job carries to the Runner (`prepareMcpProxyClaim`):
    /// `{ credentialType: "McpProxyHeaders", headers?, oauth? }`, or none when the server signs
    /// in with nothing.
    pub fn mcp_proxy_credential(&self) -> Option<Value> {
        let headers: Map<String, Value> = self
            .headers
            .iter()
            .filter(|(name, value)| !name.trim().is_empty() && !value.trim().is_empty())
            .map(|(name, value)| (name.clone(), Value::String(value.clone())))
            .collect();
        if headers.is_empty() && self.oauth.is_none() {
            return None;
        }
        let mut credential = Map::new();
        credential.insert(
            "credentialType".to_string(),
            Value::String(MCP_PROXY_CREDENTIAL_TYPE.to_string()),
        );
        if !headers.is_empty() {
            credential.insert("headers".to_string(), Value::Object(headers));
        }
        if let Some(oauth) = &self.oauth {
            credential.insert("oauth".to_string(), oauth.clone());
        }
        Some(Value::Object(credential))
    }
}

/// When Enable AI is read for an AI command: as it leaves OneUptime, or while an agent holds it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum AiCommandMoment {
    Claim,
    Heartbeat,
}

impl std::fmt::Debug for ExternalMcpServerConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut header_names: Vec<&str> = self.headers.keys().map(String::as_str).collect();
        header_names.sort_unstable();
        f.debug_struct("ExternalMcpServerConfig")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("endpoint", &self.endpoint)
            .field("transport", &self.transport)
            .field("header_count", &self.headers.len())
            .field("header_names", &header_names)
            .finish_non_exhaustive()
    }
}

/// The requests a minute of a registration's ingestion key, counted as those of a cloud
/// account's own key are.
#[async_trait::async_trait]
impl RpmRateLimiter for RunbookServerState {
    async fn consume(&self, ingestion_key_id: &str, limit_per_minute: u64) -> RpmDecision {
        let Ok(key_id) = Uuid::parse_str(ingestion_key_id) else {
            return RpmDecision::CounterUnavailable;
        };
        match self
            .consume_registration_budget(key_id, limit_per_minute, Utc::now())
            .await
        {
            Ok(()) => RpmDecision::Allowed,
            Err(retry_after_seconds) => RpmDecision::RateLimited {
                retry_after_seconds,
                first_in_window: false,
            },
        }
    }
}

/// The ingest's refusal of a registration's ingestion key, as these routes answer one.
fn ingestion_key_refused(refusal: &AuthRefusal) -> Response {
    let mut answer = json_error(refusal.status, &refusal.message);
    if let Some(seconds) = refusal.retry_after_seconds {
        answer
            .headers_mut()
            .insert(header::RETRY_AFTER, HeaderValue::from(seconds));
    }
    answer
}

/// What an agent registers with.
pub(super) struct RegistrationAuth {
    pub(super) project_id: Uuid,
    /// The key of a cloud account's agent, when it came with one.
    pub(super) own_key: Option<CloudAiAgentAuthResult>,
    /// Else the project's ingestion key; none for one that only this server's memory knows.
    pub(super) ingestion_key_id: Option<Uuid>,
}

impl RegistrationAuth {
    fn with_own_key(key: CloudAiAgentAuthResult) -> Self {
        Self {
            project_id: key.project_id,
            own_key: Some(key),
            ingestion_key_id: None,
        }
    }

    fn with_ingestion_key(project_id: Uuid, ingestion_key_id: Option<Uuid>) -> Self {
        Self {
            project_id,
            own_key: None,
            ingestion_key_id,
        }
    }
}

/// Telemetry ingestion key mapping to a project for k8s/resource agent registration.
#[derive(Clone)]
pub struct TelemetryIngestKeyRecord {
    /// Secret ingestion key.
    pub key: String,
    /// Owning project ID.
    pub project_id: Uuid,
}

impl std::fmt::Debug for TelemetryIngestKeyRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryIngestKeyRecord")
            .field("project_id", &self.project_id)
            .field("key_set", &!self.key.is_empty())
            .finish_non_exhaustive()
    }
}

/// Rate-limit and brute-force settings on `RunbookServerState`.
#[derive(Debug, Clone)]
pub struct ServerSecurityConfig {
    /// Per-IP webhook calls per minute; the addresses of one IPv6 `/64` have ten times that
    /// together.
    pub webhook_ip_per_minute: u64,
    /// Per-runbook webhook runs per minute.
    pub webhook_runbook_per_minute: u64,
    /// Max concurrent active webhook-started runs per runbook.
    pub webhook_max_active_runs: usize,
    /// Reverse proxies in front of the server that append to `X-Forwarded-For`
    /// (Node's `TRUSTED_PROXY_HOPS`); `0` reads only the connection's peer.
    pub trusted_proxy_hops: usize,
}

impl Default for ServerSecurityConfig {
    fn default() -> Self {
        Self {
            webhook_ip_per_minute: RUNBOOK_WEBHOOK_CALLS_PER_ADDRESS_PER_MINUTE,
            webhook_runbook_per_minute: RUNBOOK_WEBHOOK_RUNS_PER_MINUTE,
            webhook_max_active_runs: RUNBOOK_WEBHOOK_MAX_ACTIVE_RUNS,
            trusted_proxy_hops: DEFAULT_TRUSTED_PROXY_HOPS,
        }
    }
}

/// Sliding 1-minute rate limiter.
#[derive(Debug, Default)]
pub struct SlidingMinuteLimiter {
    pub(super) buckets: RwLock<HashMap<String, VecDeque<DateTime<Utc>>>>,
}

impl SlidingMinuteLimiter {
    /// Counts a call against `key` at `now` when fewer than `limit` calls
    /// were counted in the minute before it; otherwise answers the seconds
    /// until the oldest of them leaves the window.
    pub fn try_consume(&self, key: &str, limit: usize, now: DateTime<Utc>) -> Result<(), u64> {
        let cutoff = now - ChronoDuration::seconds(60);
        let mut guard = self.buckets.write();
        let queue = guard.entry(key.to_string()).or_default();
        while let Some(front) = queue.front() {
            if *front <= cutoff {
                queue.pop_front();
            } else {
                break;
            }
        }
        if queue.len() >= limit {
            let retry_after = queue
                .front()
                .map(|oldest| {
                    ((*oldest + ChronoDuration::seconds(60)) - now)
                        .num_seconds()
                        .max(1) as u64
                })
                .unwrap_or(60);
            return Err(retry_after);
        }
        queue.push_back(now);
        Ok(())
    }
}

/// Shared application state for the Runbook & Runner Axum HTTP server.
pub struct RunbookServerState {
    /// Core non-blocking runbook execution engine.
    pub engine: Arc<RunbookExecutionEngine>,
    /// Security limits and thresholds.
    pub security: ServerSecurityConfig,
    /// Registered Runners.
    pub(super) runners: RwLock<HashMap<Uuid, RegisteredRunner>>,
    /// Registered Kubernetes AI agents.
    pub(super) k8s_ai_agents: RwLock<HashMap<Uuid, RegisteredKubernetesAiAgent>>,
    /// When their clusters were looked at for an in-cluster Runner that nobody needs any more.
    pub(super) unused_runner_looks: UnusedRunnerLooks,
    /// Registered Resource AI agents.
    pub(super) resource_ai_agents: RwLock<HashMap<Uuid, RegisteredResourceAiAgent>>,
    /// External MCP server configs for `McpProxy` credential injection.
    pub(super) external_mcp_servers: RwLock<HashMap<Uuid, ExternalMcpServerConfig>>,
    /// Telemetry ingestion keys for agent registration.
    pub(super) telemetry_ingest_keys: RwLock<Vec<TelemetryIngestKeyRecord>>,
    /// Where the ingestion key of a registration is looked up: as the ingest looks up its own,
    /// once the server hands it over.
    pub(super) ingestion_keys: RwLock<Option<Arc<dyn KeyLookup>>>,
    /// In-memory Cloud AI Agent (`ouca_`) keys for unit tests without PostgreSQL.
    pub(super) cloud_ai_agent_keys: RwLock<Vec<(String, CloudAiAgentAuthResult)>>,
    /// The cache every replica shares. The log level a master admin raised for the global Runner
    /// is read there (`log-level-runner`, Node's `RaisedLogLevelStore`), and what global Runners
    /// logged is kept there. `None` answers no raise.
    pub(super) shared_cache: Option<Arc<dyn CacheBackend>>,
    /// Legacy `/runbook-agent-ingest` agents observed (bounded to 1000).
    pub(super) legacy_agents_seen: RwLock<HashSet<String>>,
    /// Counts registrations while no shared counter can be reached.
    pub registration_limiter: SlidingMinuteLimiter,
    /// The different wrong Runner keys each client sent (`WrongComponentKeyLimit`): in the
    /// counter every server shares, once the server hands it over.
    pub(super) wrong_keys: RwLock<Arc<WrongComponentKeyLimit>>,
    /// Optional PostgreSQL persistence store for production durability.
    pub(super) pg_store: Option<Arc<PgRunbookStore>>,
    /// With `pg_store`: who may start and move along a run about an incident or an alert.
    pub(super) linked_records: Option<LinkedRecords>,
    /// Optional `ou-base-api` `AuthResolver` for signed-in users, API keys, and master admins.
    pub(super) auth_resolver: Option<Arc<dyn AuthResolver>>,
    /// Optional shared `RateLimitStore` (e.g. Valkey `CacheRateLimitStore`) for HA rate limiting.
    pub(super) rate_limit_store: Option<Arc<dyn RateLimitStore>>,
    /// Counts webhook calls in this process, while there is no `rate_limit_store`.
    own_rate_limit_store: InMemoryRateLimitStore,
    /// Key prefix for shared `rate_limit_store` entries.
    pub(super) rate_limit_prefix: String,
    /// What a Database Agent's Data Observability conversation is answered with (#11148):
    /// none answers that this server serves none.
    pub(super) data_observability: RwLock<Option<Arc<dyn DatabaseAgentDataObservability>>>,
    /// The redaction a model is shown text with (`ToolResultSerializer.redact`), the last pass
    /// over an AI job's stored text (`crate::ai_output`): the server hands it over at start-up.
    pub(super) ai_job_text_redactor: RwLock<Option<AiJobTextRedactor>>,
    /// Optional audit log emitter recording webhook secret rotations (`AuditLogService.recordUpdate`).
    pub(super) audit_emitter: RwLock<Option<Arc<dyn AuditEmitter>>>,
    /// Optional server product switches enforcing Admin Dashboard > Settings > Products
    /// (`ServerProductRoutes.refuseWhileOff(ProductKey.Runbooks)`).
    pub(super) server_products: RwLock<Option<ServerProducts>>,
    /// Event-driven long-poll wake-up coordinator for Runners and dedicated AI agents.
    job_waiter: Arc<RunnerJobWaiter>,
}

/// What a Database Agent's Data Observability conversation is answered with (#11148, Node's
/// `DataObservabilityAgentCollect`): the agent the request authenticated is handed only the
/// databases of the server it registered as, and heard only about those.
#[async_trait::async_trait]
pub trait DatabaseAgentDataObservability: Send + Sync + std::fmt::Debug {
    /// `POST .../data-observability/work`: the agent's due databases, as `{ stores }`.
    async fn work(&self, agent_id: Uuid, project_id: Uuid) -> Result<Value, String>;

    /// `POST .../data-observability/result`: one collection's report recorded - its answer, or
    /// why it was refused (a 400) - or what failed on the server.
    async fn result(
        &self,
        agent_id: Uuid,
        project_id: Uuid,
        body: &Value,
    ) -> Result<Result<Value, String>, String>;
}

impl std::fmt::Debug for RunbookServerState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunbookServerState")
            .field("security", &self.security)
            .field("has_pg_store", &self.pg_store.is_some())
            .field("has_auth_resolver", &self.auth_resolver.is_some())
            .field("has_rate_limit_store", &self.rate_limit_store.is_some())
            .field("rate_limit_prefix", &self.rate_limit_prefix)
            .field("has_shared_cache", &self.shared_cache.is_some())
            .field("has_audit_emitter", &self.has_audit_emitter())
            .field("has_server_products", &self.has_server_products())
            .finish_non_exhaustive()
    }
}

impl RunbookServerState {
    /// Builds server state with default security thresholds.
    #[cfg(any(test, feature = "testkit"))]
    pub fn new(engine: Arc<RunbookExecutionEngine>) -> Self {
        Self::with_security(engine, ServerSecurityConfig::default())
    }

    /// Builds server state with custom security thresholds.
    pub fn with_security(
        engine: Arc<RunbookExecutionEngine>,
        security: ServerSecurityConfig,
    ) -> Self {
        let job_waiter = Arc::new(RunnerJobWaiter::new(engine.pending_job_sender()));
        Self {
            engine,
            security,
            runners: RwLock::new(HashMap::new()),
            k8s_ai_agents: RwLock::new(HashMap::new()),
            unused_runner_looks: UnusedRunnerLooks::default(),
            resource_ai_agents: RwLock::new(HashMap::new()),
            external_mcp_servers: RwLock::new(HashMap::new()),
            telemetry_ingest_keys: RwLock::new(Vec::new()),
            ingestion_keys: RwLock::new(None),
            cloud_ai_agent_keys: RwLock::new(Vec::new()),
            shared_cache: None,
            legacy_agents_seen: RwLock::new(HashSet::new()),
            registration_limiter: SlidingMinuteLimiter::default(),
            wrong_keys: RwLock::new(Arc::new(WrongComponentKeyLimit::in_memory())),
            pg_store: None,
            linked_records: None,
            auth_resolver: None,
            rate_limit_store: None,
            own_rate_limit_store: InMemoryRateLimitStore::new(),
            rate_limit_prefix: "runbook:".to_string(),
            data_observability: RwLock::new(None),
            ai_job_text_redactor: RwLock::new(None),
            audit_emitter: RwLock::new(None),
            server_products: RwLock::new(None),
            job_waiter,
        }
    }

    /// Connects this server's `claim-next-job` long-poll waiter to `pubsub` on channel
    /// `runner-job:pending` so waiting Runners and AI agents wake on new jobs instead of
    /// polling PostgreSQL continuously.
    pub fn attach_job_pubsub(&self, pubsub: Arc<dyn PubSubBackend>) {
        self.job_waiter.attach_pubsub(pubsub);
    }

    /// Connects this server's `claim-next-job` long-poll waiter to PostgreSQL `LISTEN` on
    /// `ou_runner_job_pending` so direct SQL `RunnerJob` inserts and installs without Valkey
    /// wake waiting Runners and AI agents within milliseconds too.
    pub fn attach_job_pg_listener(&self, pool: sqlx::PgPool) {
        self.job_waiter.attach_pg_listener(pool);
    }

    /// Attaches [`ServerProducts`] so operator Runbook API routes refuse requests while
    /// `ProductKey::Runbooks` is switched off (`ServerProductRoutes.refuseWhileOff`).
    pub fn with_server_products(self, products: ServerProducts) -> Self {
        *self.server_products.write() = Some(products);
        self
    }

    /// Sets [`ServerProducts`] enforcing `ProductKey::Runbooks` on operator Runbook routes.
    pub fn set_server_products(&self, products: ServerProducts) {
        *self.server_products.write() = Some(products);
    }

    /// Returns whether [`ServerProducts`] is wired on this runbook server state.
    pub fn has_server_products(&self) -> bool {
        self.server_products.read().is_some()
    }

    pub(super) fn server_products(&self) -> Option<ServerProducts> {
        self.server_products.read().clone()
    }

    /// Attaches an [`AuditEmitter`] so webhook secret rotations are recorded in the project's
    /// audit log (Node's `AuditLogService.recordUpdate`).
    pub fn with_audit_emitter(self, emitter: Arc<dyn AuditEmitter>) -> Self {
        *self.audit_emitter.write() = Some(emitter);
        self
    }

    /// Sets the [`AuditEmitter`] recording webhook secret rotations after construction.
    pub fn set_audit_emitter(&self, emitter: Arc<dyn AuditEmitter>) {
        *self.audit_emitter.write() = Some(emitter);
    }

    /// Returns whether an [`AuditEmitter`] is wired on this runbook server state.
    pub fn has_audit_emitter(&self) -> bool {
        self.audit_emitter.read().is_some()
    }

    pub(super) fn audit_emitter(&self) -> Option<Arc<dyn AuditEmitter>> {
        self.audit_emitter.read().clone()
    }

    /// Counts the different wrong Runner keys each client sends in `limit` (the counter every
    /// server shares, in production), as every other route that takes a Runner's or an AI
    /// agent's key counts them.
    pub fn set_wrong_component_keys(&self, limit: Arc<WrongComponentKeyLimit>) {
        *self.wrong_keys.write() = limit;
    }

    /// Where the different wrong Runner keys each client sent are counted.
    pub fn wrong_component_keys(&self) -> Arc<WrongComponentKeyLimit> {
        Arc::clone(&self.wrong_keys.read())
    }

    /// Has the ingestion key of a registration looked up in `keys`, the ingest's own look-up: by
    /// its hash, with what it remembers, and with the project's blocking and billing.
    pub fn set_ingestion_keys(&self, keys: Arc<dyn KeyLookup>) {
        *self.ingestion_keys.write() = Some(keys);
    }

    /// Whether the ingestion key of a registration is looked up as the ingest looks up its own.
    pub fn looks_up_ingestion_keys(&self) -> bool {
        self.ingestion_keys.read().is_some()
    }

    /// Serves a Database Agent's Data Observability conversation with `desk`.
    pub fn set_data_observability(&self, desk: Arc<dyn DatabaseAgentDataObservability>) {
        *self.data_observability.write() = Some(desk);
    }

    /// Whether a Database Agent's Data Observability conversation is served.
    pub fn serves_data_observability(&self) -> bool {
        self.data_observability.read().is_some()
    }

    /// What serves a Database Agent's Data Observability conversation, if anything does.
    pub(super) fn data_observability_desk(
        &self,
    ) -> Option<Arc<dyn DatabaseAgentDataObservability>> {
        self.data_observability.read().clone()
    }

    /// Has every AI job's stored text also go through `redactor`, the redaction a model is shown
    /// text with (Node's `ToolResultSerializer.redact`, in the AI crate).
    pub fn set_ai_job_text_redactor(&self, redactor: AiJobTextRedactor) {
        *self.ai_job_text_redactor.write() = Some(redactor);
    }

    /// Whether an AI job's stored text also goes through the redaction a model is shown text with.
    pub fn redacts_ai_job_text_for_models(&self) -> bool {
        self.ai_job_text_redactor.read().is_some()
    }

    /// `result` as an AI job's result is stored: its credentials masked (`crate::ai_output`).
    pub(super) fn redact_ai_job_result(
        &self,
        job: &RunnerJob,
        resource_command: Option<&ResourceCommand>,
        result: &mut RunnerJobResult,
    ) {
        let for_models = *self.ai_job_text_redactor.read();
        redact_ai_job_result(job, resource_command, for_models, result);
    }

    /// Attaches a PostgreSQL [`PgRunbookStore`] for durable read-through / write-through persistence.
    pub fn with_pg_store(mut self, store: Arc<PgRunbookStore>) -> Self {
        self.engine.set_pg_store(store.clone());
        self.linked_records = Some(LinkedRecords::new(store.pool().clone()));
        self.pg_store = Some(store);
        self
    }

    /// Attaches an [`ou_base_api::AuthResolver`] so operator routes accept real signed-in users,
    /// API keys, and master admins in addition to gateway headers.
    pub fn with_auth_resolver(mut self, resolver: Arc<dyn AuthResolver>) -> Self {
        self.auth_resolver = Some(resolver);
        self
    }

    /// Attaches a shared [`ou_security::RateLimitStore`] (such as Valkey `CacheRateLimitStore`)
    /// for distributed webhook rate limits and wrong-key lockouts.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_rate_limit_store(mut self, store: Arc<dyn RateLimitStore>) -> Self {
        self.rate_limit_store = Some(store);
        self
    }

    /// Attaches a shared [`ou_security::RateLimitStore`] with a custom key prefix (e.g. per-test isolation).
    pub fn with_rate_limit_store_and_prefix(
        mut self,
        store: Arc<dyn RateLimitStore>,
        prefix: impl Into<String>,
    ) -> Self {
        self.rate_limit_store = Some(store);
        self.rate_limit_prefix = prefix.into();
        self
    }

    /// Registers or updates a Runner record.
    pub fn upsert_runner(&self, runner: RegisteredRunner) {
        self.runners.write().insert(runner.id, runner);
    }

    /// Reads a Runner record by ID.
    pub fn get_runner(&self, runner_id: Uuid) -> Option<RegisteredRunner> {
        self.runners.read().get(&runner_id).cloned()
    }

    /// Registers or updates a Kubernetes AI agent.
    pub fn upsert_kubernetes_ai_agent(&self, agent: RegisteredKubernetesAiAgent) {
        self.k8s_ai_agents.write().insert(agent.id, agent);
    }

    /// Reads a Kubernetes AI agent by ID.
    pub fn get_kubernetes_ai_agent(&self, agent_id: Uuid) -> Option<RegisteredKubernetesAiAgent> {
        self.k8s_ai_agents.read().get(&agent_id).cloned()
    }

    /// Registers or updates a Resource AI agent.
    pub fn upsert_resource_ai_agent(&self, agent: RegisteredResourceAiAgent) {
        self.resource_ai_agents.write().insert(agent.id, agent);
    }

    /// Reads a Resource AI agent by ID.
    pub fn get_resource_ai_agent(&self, agent_id: Uuid) -> Option<RegisteredResourceAiAgent> {
        self.resource_ai_agents.read().get(&agent_id).cloned()
    }

    /// Registers an `ExternalMcpServer` configuration for `McpProxy` jobs.
    #[cfg(any(test, feature = "testkit"))]
    pub fn upsert_external_mcp_server(&self, cfg: ExternalMcpServerConfig) {
        self.external_mcp_servers.write().insert(cfg.id, cfg);
    }

    /// Node's `AiCommandKillSwitch` for `job`: `Ok(None)` when it may leave OneUptime (claim) or
    /// keep running (heartbeat), `Ok(Some(why))` when Enable AI holds it, `Err` when
    /// `Project.enableAi` could not be read. A runbook's own steps and Test access jobs are never
    /// held. With PostgreSQL the switch is read from the project's row each time; the
    /// in-process switch (`engine.kill_switch`) holds as well.
    pub(super) async fn ai_command_refusal(
        &self,
        job: &RunnerJob,
        moment: AiCommandMoment,
    ) -> Result<Option<&'static str>, PgRunbookStoreError> {
        if !job.origin.is_ai_origin() {
            return Ok(None);
        }
        let off_message = match moment {
            AiCommandMoment::Claim => AI_COMMANDS_OFF_CLAIM_MESSAGE,
            AiCommandMoment::Heartbeat => AI_COMMANDS_OFF_STOP_MESSAGE,
        };
        if let Some(store) = &self.pg_store {
            if store.is_ai_access_test_job(job.job_id).await? {
                return Ok(None);
            }
        }
        if self
            .engine
            .kill_switch
            .check_allowed(job.project_id, job.origin)
            .is_err()
        {
            return Ok(Some(off_message));
        }
        match &self.pg_store {
            Some(store) if !store.is_project_ai_enabled(job.project_id).await? => {
                Ok(Some(off_message))
            }
            _ => Ok(None),
        }
    }

    /// The kill switch at claim: the refusal to fail the job with, or `Err` with the response to
    /// answer when Enable AI could not be read (the job is not handed out).
    pub(super) async fn ai_command_claim_refusal(
        &self,
        job: &RunnerJob,
        agent_id: Uuid,
    ) -> Result<Option<&'static str>, Response> {
        self.ai_command_refusal(job, AiCommandMoment::Claim)
            .await
            .map_err(|error| {
                tracing::error!(
                    job_id = %job.job_id,
                    agent_id = %agent_id,
                    %error,
                    "could not read Enable AI for an AI command at claim; the job was not handed out"
                );
                json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Could not confirm that OneUptime AI is on for this project.",
                )
            })
    }

    /// Registers a telemetry ingestion key for agent registration routes.
    #[cfg(any(test, feature = "testkit"))]
    pub fn add_telemetry_ingest_key(&self, key: impl Into<String>, project_id: Uuid) {
        self.telemetry_ingest_keys
            .write()
            .push(TelemetryIngestKeyRecord {
                key: key.into(),
                project_id,
            });
    }

    /// Registers an in-memory `ouca_` Cloud AI Agent key for unit tests without PostgreSQL.
    #[cfg(any(test, feature = "testkit"))]
    pub fn add_cloud_ai_agent_key(
        &self,
        key: impl Into<String>,
        project_id: Uuid,
        cloud_account_id: Uuid,
    ) {
        self.cloud_ai_agent_keys.write().push((
            key.into(),
            CloudAiAgentAuthResult {
                project_id,
                cloud_account_id,
                provider: "AWS".to_string(),
                account_id: cloud_account_id.to_string(),
                key_hash: None,
            },
        ));
    }

    /// Answers global Runners' heartbeats with the log level a master admin raised for them, kept
    /// in `cache` (`log-level-runner`) while it holds, and keeps there what they logged.
    pub fn with_raised_log_levels(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.shared_cache = Some(cache);
        self
    }

    /// Whether global Runners' heartbeats are answered with the raised log level.
    pub fn has_raised_log_levels(&self) -> bool {
        self.shared_cache.is_some()
    }

    /// Keeps the warnings and errors a global Runner sent with its `heartbeat`, where OneUptime
    /// Health's Diagnostic Logs and the support bundle show them. The heartbeat does not wait.
    pub(super) fn keep_lines_of_global_runner(&self, heartbeat: &Value, now: DateTime<Utc>) {
        let lines = read_sent_lines("runner", &heartbeat[CHECK_IN_LINES_FIELD], now);
        if lines.is_empty() {
            return;
        }
        let cache = self.shared_cache.clone();
        spawn(async move { keep_sent_lines(cache.as_deref(), lines).await });
    }

    /// The log level a master admin raised for the global Runner, while it
    /// holds (Node's `RaisedLogLevelStore.answerFor(Runner)`): none when the
    /// cache does not answer within a quarter of a second, so a heartbeat is
    /// never held up by it.
    pub(super) async fn raised_log_level_for_runners(
        &self,
        now: DateTime<Utc>,
    ) -> Option<RaisedLogLevel> {
        let cache = self.shared_cache.as_ref()?;
        let key = format!("{RAISED_LOG_LEVEL_KEY_PREFIX}runner");
        let stored = tokio::time::timeout(Duration::from_millis(250), cache.get(&key))
            .await
            .ok()?
            .ok()??;
        RaisedLogLevel::stored_for("runner", &stored).filter(|raise| raise.is_active(now))
    }

    /// Whether a project's `runner` is told to ask for AI code fixes: while a code repository
    /// works on it (`RunnerIngressAPI.isPickedByACodeRepository`), and never the one the
    /// Kubernetes agent chart installed. Without a database, as `runner` says.
    pub(super) async fn works_in_a_code_repository(
        &self,
        runner: &RegisteredRunner,
    ) -> Result<bool, PgRunbookStoreError> {
        if runner.is_kubernetes_agent {
            return Ok(false);
        }
        match (&self.pg_store, runner.project_id) {
            (Some(store), Some(project_id)) => {
                store
                    .does_runner_work_in_a_repository(project_id, runner.id)
                    .await
            }
            (Some(_), None) => Ok(false),
            (None, _) => Ok(runner.capabilities.can_run_code_fix_tasks),
        }
    }

    /// Returns agents observed calling the legacy `/runbook-agent-ingest` alias.
    #[cfg(any(test, feature = "testkit"))]
    pub fn legacy_agents_seen(&self) -> HashSet<String> {
        self.legacy_agents_seen.read().clone()
    }

    /// What a registration presents in `x-oneuptime-token`, `x-oneuptime-service-token` or
    /// `x-oneuptime-ingestion-key`: the key of a cloud account's own agent (`ouca_`), else a
    /// telemetry ingestion key, which the ingest's own check finds, holds to its type, its limit
    /// and its project's standing, and refuses in the same words ([`authorize_before_body`]).
    pub(super) async fn resolve_registration_auth(
        &self,
        headers: &HeaderMap,
        surface: TelemetryIngestSurface,
    ) -> Result<RegistrationAuth, Response> {
        let presented = extract_ingestion_token(headers)
            .ok_or_else(|| json_error(StatusCode::UNAUTHORIZED, MISSING_INGESTION_TOKEN_MESSAGE))?;

        let unread = |error| storage_failed(&error, "Failed to check the ingestion token.");
        // Check `ouca_<cloudAccountId>_<64-hex>` Cloud AI Agent key first when formatted as one.
        // It registers its account's Cloud AI agent and nothing else: it is never an ingestion
        // key, so no other registration takes it (Node's ResourceAiAgentRegistrationAuthorization).
        if parse_cloud_ai_agent_key(&presented).is_some() {
            if surface != TelemetryIngestSurface::ResourceAiAgent {
                return Err(json_error(
                    StatusCode::UNAUTHORIZED,
                    "Invalid ingestion token. Send a valid OneUptime telemetry ingestion key in the x-oneuptime-token header.",
                ));
            }
            if let Some(found) = self
                .cloud_ai_agent_keys
                .read()
                .iter()
                .find(|(k, _)| timing_safe_equal(presented.trim(), k.trim()))
                .map(|(_, auth)| auth.clone())
            {
                return Ok(RegistrationAuth::with_own_key(found));
            }
            if let Some(ref store) = self.pg_store {
                let now = Utc::now();
                let found = store
                    .resolve_cloud_ai_agent_key(&presented, now)
                    .await
                    .map_err(unread)?;
                if let Some(found) = found {
                    let limit = DEFAULT_REGISTRATION_REQUESTS_PER_MINUTE;
                    return match self
                        .consume_registration_budget(found.cloud_account_id, limit, now)
                        .await
                    {
                        Ok(()) => Ok(RegistrationAuth::with_own_key(found)),
                        Err(retry_after) => Err(json_error_with_retry_after(
                            StatusCode::TOO_MANY_REQUESTS,
                            serde_json::json!({ "message": format!("This Cloud AI agent registered more than {limit} times in the last minute, so OneUptime refuses it for now. Wait for the time in the Retry-After header; if it lasts, check that only one agent runs for the account.") }),
                            retry_after,
                        )),
                    };
                }
            }
            return Err(json_error(
                StatusCode::UNAUTHORIZED,
                CLOUD_AI_AGENT_KEY_REFUSED_MESSAGE,
            ));
        }

        if let Some(project_id) = self
            .telemetry_ingest_keys
            .read()
            .iter()
            .find(|rec| timing_safe_equal(&presented, &rec.key))
            .map(|rec| rec.project_id)
        {
            return Ok(RegistrationAuth::with_ingestion_key(project_id, None));
        }
        let keys = self.ingestion_keys.read().clone();
        let Some(keys) = keys else {
            if self.pg_store.is_none() {
                return Err(json_error(
                    StatusCode::UNAUTHORIZED,
                    INVALID_INGESTION_TOKEN_MESSAGE,
                ));
            }
            tracing::error!(
                "an agent could not register: this server was given no look-up of ingestion keys"
            );
            return Err(json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                UNEXPLAINED_SERVER_ERROR_MESSAGE,
            ));
        };
        // A registration waits in no queue, so nothing sheds it.
        let queues = InMemoryQueueShedder::new();
        let policy =
            authorize_before_body(headers, surface, keys.as_ref(), self, &queues, Utc::now())
                .await
                .map_err(|refusal| ingestion_key_refused(&refusal))?
                .policy;
        let project_id = Uuid::parse_str(&policy.project_id).map_err(|error| {
            tracing::error!(%error, "an agent could not register: its ingestion key names no project");
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                UNEXPLAINED_SERVER_ERROR_MESSAGE,
            )
        })?;
        let key_id = Uuid::parse_str(&policy.ingestion_key_id).ok();
        Ok(RegistrationAuth::with_ingestion_key(project_id, key_id))
    }

    /// The project whose telemetry ingestion key a registration presents,
    /// as Node's `TelemetryIngest` middleware reads it: the first of
    /// `x-oneuptime-token`, `x-oneuptime-service-token` and
    /// `x-oneuptime-ingestion-key` that is not empty, and nothing else.
    pub(super) async fn resolve_telemetry_ingest_project(
        &self,
        headers: &HeaderMap,
    ) -> Result<Uuid, Response> {
        self.resolve_registration_auth(headers, TelemetryIngestSurface::KubernetesAgentRunner)
            .await
            .map(|auth| auth.project_id)
    }

    /// The runbook as it stands. PostgreSQL is read each time, as on Node: a runbook that was
    /// deleted starts nothing any more, its webhook included.
    pub(super) async fn load_runbook(
        &self,
        id: Uuid,
    ) -> Result<Option<Runbook>, PgRunbookStoreError> {
        match &self.pg_store {
            Some(store) => store.get_runbook(id).await,
            None => Ok(self.engine.get_runbook(id)),
        }
    }

    /// Gives the webhook of `runbook` the key `key`. Answers whether the runbook was still there.
    pub(super) async fn change_webhook_secret(
        &self,
        runbook: &Runbook,
        key: &str,
    ) -> Result<bool, PgRunbookStoreError> {
        let (id, project_id) = (runbook.id, runbook.project_id);
        match &self.pg_store {
            Some(store) => store.update_webhook_secret(id, project_id, key).await,
            None => Ok(self
                .engine
                .set_webhook_secret(id, project_id, key.to_string())
                .is_ok()),
        }
    }

    /// The run as it stands.
    pub(super) async fn load_execution(
        &self,
        id: Uuid,
    ) -> Result<Option<RunbookExecution>, PgRunbookStoreError> {
        match &self.pg_store {
            Some(store) => store.get_execution(id).await,
            None => Ok(self.engine.get_execution(id)),
        }
    }

    /// A Runner as PostgreSQL holds it now, so that a deleted one's key stops working at once on
    /// every server process. Memory answers only where no database is configured, as it does for
    /// the AI agents below: a read that failed says nothing of whose key it is.
    pub(super) async fn load_runner(
        &self,
        runner_id: Uuid,
    ) -> Result<Option<RegisteredRunner>, PgRunbookStoreError> {
        match &self.pg_store {
            Some(store) => store.get_runner(runner_id).await,
            None => Ok(self.get_runner(runner_id)),
        }
    }

    /// A Kubernetes AI agent as PostgreSQL holds it now.
    pub(super) async fn load_k8s_ai_agent(
        &self,
        agent_id: Uuid,
    ) -> Result<Option<RegisteredKubernetesAiAgent>, PgRunbookStoreError> {
        match &self.pg_store {
            Some(store) => store.get_kubernetes_ai_agent(agent_id).await,
            None => Ok(self.get_kubernetes_ai_agent(agent_id)),
        }
    }

    /// A Resource AI agent as PostgreSQL holds it now.
    pub(super) async fn load_resource_ai_agent(
        &self,
        agent_id: Uuid,
    ) -> Result<Option<RegisteredResourceAiAgent>, PgRunbookStoreError> {
        match &self.pg_store {
            Some(store) => store.get_resource_ai_agent(agent_id).await,
            None => Ok(self.get_resource_ai_agent(agent_id)),
        }
    }

    /// Counts one webhook call this minute, in the shared `RateLimitStore` when there is one and
    /// in this process's own otherwise. While the shared counter is configured but cannot be
    /// reached, the call is refused rather than counted by this process alone, which would let a
    /// caller past the limit once per replica (Node's
    /// `RunbookWebhookRateLimitOutcome.CounterUnavailable`).
    async fn count_webhook_call(
        &self,
        counted: WebhookCount<'_>,
    ) -> Result<(), WebhookBudgetRefusal> {
        let shared = self.rate_limit_store.as_deref();
        let store = shared.unwrap_or(&self.own_rate_limit_store);
        let now_ms = store.now_ms();
        let window_index = window_index_for(now_ms, 60);
        let ttl = 60 * RATE_LIMIT_TTL_MULTIPLIER;
        let prefix = &self.rate_limit_prefix;
        let refused = match counted {
            WebhookCount::Caller(address) => {
                let counter = ClientCounterSpec {
                    scope: "address",
                    limit: self.security.webhook_ip_per_minute,
                    ipv6_network_limit: None,
                    key_prefix: format!("{prefix}webhook:ip:"),
                    window_index,
                };
                count_client_request(store, address, ttl, &[], &[counter]).await
            }
            WebhookCount::Runbook(id) => {
                let counter = FixedCounterSpec {
                    scope: "runbook",
                    key: format!("{prefix}webhook:rb:{id}:{window_index}"),
                    limit: self.security.webhook_runbook_per_minute,
                };
                count_client_request(store, "", ttl, &[counter], &[]).await
            }
        };
        match refused {
            Ok(None) => Ok(()),
            Ok(Some(_)) => Err(WebhookBudgetRefusal::RateLimited(seconds_until_window_end(
                now_ms, 60,
            ))),
            Err(error) => {
                tracing::warn!(%error, "The runbook webhook rate-limit store is unavailable: the call is refused");
                Err(WebhookBudgetRefusal::CounterUnavailable)
            }
        }
    }

    /// Counts one request of the ingestion key `key_id` to a registration route this minute
    /// against `limit` (`TelemetryIngestionKeyRateLimiter.consume`): past it, the seconds left
    /// in the minute. Counted in the shared `RateLimitStore` when there is one, so every replica
    /// counts together; in this process otherwise.
    pub(super) async fn consume_registration_budget(
        &self,
        key_id: Uuid,
        limit: u64,
        now: DateTime<Utc>,
    ) -> Result<(), u64> {
        let bucket = format!("ingestion-key-registration:{key_id}");
        if let Some(ref store) = self.rate_limit_store {
            let now_ms = store.now_ms();
            let window = window_index_for(now_ms, 60);
            let key = format!("{}{bucket}:{window}", self.rate_limit_prefix);
            match store
                .increment_by(&key, 1, 60 * RATE_LIMIT_TTL_MULTIPLIER)
                .await
            {
                Ok(count) if count > limit => {
                    return Err(seconds_until_window_end(now_ms, 60).max(1));
                }
                Ok(_) => return Ok(()),
                Err(err) => {
                    tracing::warn!("Registration rate-limit store unavailable, falling back to this process's count: {err}");
                }
            }
        }
        self.registration_limiter.try_consume(
            &bucket,
            usize::try_from(limit).unwrap_or(usize::MAX),
            now,
        )
    }
}

// ============================================================================
// Router Construction
// ============================================================================

/// Builds the complete Runbook, Webhook, Runner, and AI Agent HTTP `Router`.
///
/// Mounts:
/// - `/runbook/*` (operator start, manual complete/skip, cancel, public webhook, webhook secret)
/// - `/runner-ingest/*` AND legacy alias `/runbook-agent-ingest/*`
/// - `/kubernetes-ai-agent-ingest/*`
/// - `/resource-ai-agent-ingest/*`
pub fn build_router(state: Arc<RunbookServerState>) -> Router {
    let runbook_routes = Router::new()
        .route("/run/{runbookId}", post(handle_operator_run_runbook))
        .route(
            "/execution/{executionId}/step/{stepId}/complete",
            post(handle_complete_manual_step),
        )
        .route(
            "/execution/{executionId}/step/{stepId}/skip",
            post(handle_skip_manual_step),
        )
        .route(
            "/execution/{executionId}/cancel",
            post(handle_cancel_execution),
        )
        .route(
            "/webhook/{runbookId}/{secretKey}",
            post(handle_webhook_post).get(handle_webhook_get_refused),
        )
        .route(
            "/webhook-secret/{runbookId}",
            post(handle_read_webhook_secret),
        )
        .route(
            "/webhook-secret/{runbookId}/reset",
            post(handle_reset_webhook_secret),
        );

    // A claim that waits for a job ends with its agent, so none is handed to nobody
    // (`AgentClaimLongPoll.abortWhenClientLeaves`).
    let runner_ingest = build_runner_ingest_router(false)
        .layer(DefaultBodyLimit::max(MAX_INGEST_DECOMPRESSED_BODY_BYTES));
    let legacy_runner_ingest = build_runner_ingest_router(true)
        .layer(DefaultBodyLimit::max(MAX_INGEST_DECOMPRESSED_BODY_BYTES));

    let k8s_ai_ingest = Router::new()
        .route("/register", post(handle_k8s_ai_register))
        .route("/heartbeat", post(handle_k8s_ai_heartbeat))
        .route(
            "/claim-next-job",
            post(handle_k8s_ai_claim_next_job).layer(from_fn(end_with_client)),
        )
        .route("/job/{jobId}/heartbeat", post(handle_k8s_ai_job_heartbeat))
        .route("/job/{jobId}/result", post(handle_k8s_ai_job_result))
        .route("/disconnect", post(handle_k8s_ai_disconnect))
        .layer(DefaultBodyLimit::max(MAX_INGEST_DECOMPRESSED_BODY_BYTES));

    let resource_ai_ingest = Router::new()
        .route("/register", post(handle_resource_ai_register))
        .route("/heartbeat", post(handle_resource_ai_heartbeat))
        .route(
            "/claim-next-job",
            post(handle_resource_ai_claim_next_job).layer(from_fn(end_with_client)),
        )
        .route(
            "/job/{jobId}/heartbeat",
            post(handle_resource_ai_job_heartbeat),
        )
        .route("/job/{jobId}/result", post(handle_resource_ai_job_result))
        .route("/disconnect", post(handle_resource_ai_disconnect))
        .route("/data-observability/work", post(handle_db_agent_work))
        .route("/data-observability/result", post(handle_db_agent_result))
        .layer(DefaultBodyLimit::max(MAX_INGEST_DECOMPRESSED_BODY_BYTES));

    let host_ai_ingest = Router::new()
        .route("/register", post(handle_host_ai_register))
        .route("/heartbeat", post(handle_resource_ai_heartbeat))
        .route(
            "/claim-next-job",
            post(handle_resource_ai_claim_next_job).layer(from_fn(end_with_client)),
        )
        .route(
            "/job/{jobId}/heartbeat",
            post(handle_resource_ai_job_heartbeat),
        )
        .route("/job/{jobId}/result", post(handle_resource_ai_job_result))
        .route("/disconnect", post(handle_resource_ai_disconnect))
        .route("/data-observability/work", post(handle_db_agent_work))
        .route("/data-observability/result", post(handle_db_agent_result))
        .layer(DefaultBodyLimit::max(MAX_INGEST_DECOMPRESSED_BODY_BYTES));

    Router::new()
        .nest("/runbook", runbook_routes)
        .nest("/runner-ingest", runner_ingest)
        .nest("/runbook-agent-ingest", legacy_runner_ingest)
        .nest("/kubernetes-ai-agent-ingest", k8s_ai_ingest)
        .nest("/resource-ai-agent-ingest", resource_ai_ingest)
        .nest("/host-ai-agent-ingest", host_ai_ingest)
        .with_state(state)
}

pub(super) fn build_runner_ingest_router(is_legacy: bool) -> Router<Arc<RunbookServerState>> {
    Router::new()
        .route(
            "/heartbeat",
            post(move |st, client, hdrs, body| {
                handle_runner_heartbeat(st, client, hdrs, body, is_legacy)
            }),
        )
        .route(
            "/claim-next-job",
            post(move |st, client, hdrs, body| {
                handle_runner_claim_next_job(st, client, hdrs, body, is_legacy)
            })
            .layer(from_fn(end_with_client)),
        )
        .route(
            "/job/{jobId}/heartbeat",
            post(move |st, client, path, hdrs, body| {
                handle_runner_job_heartbeat(st, client, path, hdrs, body, is_legacy)
            }),
        )
        .route(
            "/job/{jobId}/result",
            post(move |st, client, path, hdrs, body| {
                handle_runner_job_result(st, client, path, hdrs, body, is_legacy)
            }),
        )
        .route(
            "/disconnect",
            post(move |st, client, hdrs, body| {
                handle_runner_disconnect(st, client, hdrs, body, is_legacy)
            }),
        )
        .route(
            "/register-kubernetes-agent",
            post(handle_register_kubernetes_agent),
        )
}
