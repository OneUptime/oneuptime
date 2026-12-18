//! Axum HTTP server routes and security middleware for Runbooks, Public Webhooks,
//! Runner Ingress (`/runner-ingest/*` + legacy alias `/runbook-agent-ingest/*`),
//! Kubernetes AI Agent Ingress (`/kubernetes-ai-agent-ingest/*`), and
//! Resource AI Agent Ingress (`/resource-ai-agent-ingest/*`).

use crate::ai_output::{redact_ai_job_result, AiJobTextRedactor, ResourceCommand};
use crate::engine::{
    EngineError, ManualStepAction, QueuedRunbookJob, ResolvedJobSecrets, Runbook, RunbookExecution,
    RunbookExecutionEngine, RunbookExecutionStatus, RunnerConnectionStatus, StartRunbookRequest,
    AI_COMMANDS_OFF_CLAIM_MESSAGE, AI_COMMANDS_OFF_STOP_MESSAGE,
    AI_COMMANDS_UNCONFIRMED_STOP_MESSAGE,
};
use crate::governance::{
    generate_webhook_secret_key, is_webhook_secret_key_shape, redact_secret_values,
    validate_runbook_inputs, RunbookInputsRefusal, RunbookStepType, RunnerJob, RunnerJobOrigin,
    RunnerJobResult, RUNBOOK_INPUTS_MAX_BYTES,
};
use crate::js_json::js_text_or_empty;
use crate::kubectl_policy::js_trim;
use crate::linked_records::{
    Linked, LinkedRecords, RUNBOOK_ADVANCE_GRANULAR_PERMISSIONS, RUNBOOK_RUN_GRANULAR_PERMISSIONS,
};
use crate::pg_store::{
    deterministic_cluster_uuid, deterministic_resource_uuid, parse_cloud_ai_agent_key, sha256_hex,
    AiAgentTable, CloudAiAgentAuthResult, PgRunbookStore, PgRunbookStoreError,
    DATABASE_SERVER_RESOURCE_TYPE,
};
use crate::variables::{
    get_runbook_job_variable_references, job_uses_runbook_variables, prepare_job_variables,
    PreparedJobVariables, RunbookVariableAccess, RunbookVariableScope,
    REMOVED_CREDENTIAL_COMMAND_REFUSAL, REMOVED_CREDENTIAL_STEP_REFUSAL,
};
use axum::{
    body::Bytes,
    extract::{ConnectInfo, DefaultBodyLimit, FromRequestParts, Path, State},
    http::{header, request::Parts, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use flate2::read::MultiGzDecoder;
use ou_base_api::{resolve_user_middleware, AuthRequestInput, AuthResolver};
use ou_cache::CacheBackend;
use ou_crypto::timing_safe_equal;
use ou_db_pg::props::{DbError, InteractionProps, UserType};
use ou_resource_policy::types::AiResourceType;
use ou_runtime::log_level::{RaisedLogLevel, RAISED_LOG_LEVEL_KEY_PREFIX};
use ou_security::{
    count_rate_limit_refusal, count_rate_limit_unavailable, seconds_until_window_end,
    window_index_for, ComponentKeyKind, RateLimitGranularity, RateLimitStore,
    WrongComponentKeyLimit, WrongKeyRefusal, RATE_LIMIT_TTL_MULTIPLIER,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Read as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

// ============================================================================
// Constants & Limits
// ============================================================================

/// Default per-IP webhook call rate limit per minute.
pub const RUNBOOK_WEBHOOK_CALLS_PER_ADDRESS_PER_MINUTE: usize = 120;
/// Default per-runbook webhook start rate limit per minute.
pub const RUNBOOK_WEBHOOK_RUNS_PER_MINUTE: usize = 30;
/// Default concurrent active webhook-started executions per runbook.
pub const RUNBOOK_WEBHOOK_MAX_ACTIVE_RUNS: usize = 10;
/// Maximum bounded diagnostic log lines uploaded by a global Runner heartbeat.
pub const MAX_GLOBAL_RUNNER_LOG_LINES: usize = 500;
/// Maximum decompressed JSON body size accepted on Runner and AI agent ingest routes (50 MiB,
/// matching Node's `RequestBodyLimit.ts` and `GzipRequestBodyMiddleware`).
pub const MAX_INGEST_DECOMPRESSED_BODY_BYTES: usize = 50 * 1024 * 1024;
/// How long an online AI agent may send nothing before another registration
/// takes its place, as a refused registration tells it (Node's
/// `KUBERNETES_AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS` and
/// `RESOURCE_AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS`).
const AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS: u64 = 40;
/// Longest a `claim-next-job` long-poll may wait for a pending job (`AgentClaimLongPoll.ts`).
pub const MAX_AGENT_CLAIM_WAIT_SECONDS: u64 = 25;
/// Polling sleep slice while waiting on `waitSeconds` long-poll.
const CLAIM_LONG_POLL_SLICE: Duration = Duration::from_millis(100);
/// Reverse proxies assumed in front of the server (Node's `TRUSTED_PROXY_HOPS` default).
pub const DEFAULT_TRUSTED_PROXY_HOPS: usize = 1;
/// Longest text read as an address (Node's `MAX_IP_CANDIDATE_LENGTH`, ClientIp.ts).
const MAX_IP_CANDIDATE_LENGTH: usize = 64;
/// Default `Retry-After` seconds when registration is refused due to live previous instance or AI agent.
pub const REGISTRATION_REFUSAL_RETRY_AFTER_SECS: u64 = 30;
/// When a Kubernetes AI agent refused because its cluster's previous in-cluster Runner is online
/// tries again (`KUBERNETES_AI_AGENT_REGISTRATION_RETRY_AFTER_SECONDS`): it clears within seconds
/// on a helm upgrade.
pub const LEGACY_RUNNER_ONLINE_RETRY_AFTER_SECS: u64 = 20;
/// How long a Runner's last heartbeat keeps it online (`RunnerLiveStatus`'s alive window,
/// `RUNNER_ALIVE_WINDOW_IN_MINUTES`).
const RUNNER_ALIVE_WINDOW_SECONDS: i64 = 5 * 60;
/// The requests a minute a server key makes to a registration route when its owner set none
/// (`DEFAULT_IDENTITY_REGISTRATION_REQUESTS_PER_MINUTE`): a registration is a handful of calls in
/// an agent's life, so a key hammering it is abuse, not traffic. A limit set on the key wins.
pub const DEFAULT_REGISTRATION_REQUESTS_PER_MINUTE: u64 = 30;
/// What a key past its requests a minute is told (`TelemetryIngest`'s `TooManyRequestsException`).
const INGESTION_KEY_LIMIT_MESSAGE: &str =
    "Too many telemetry requests for this ingestion key. Please retry later.";
/// The most AI agents of one kind a project holds, and the most of them made in an hour
/// (`MAX_KUBERNETES_AI_AGENTS_PER_PROJECT`, `MAX_RESOURCE_AI_AGENTS_PER_PROJECT`,
/// `MAX_NEW_*_AI_AGENTS_PER_PROJECT_PER_HOUR`): a registration takes only an ingestion key, which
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
const AUTHENTICATION_REQUIRED_MESSAGE: &str =
    "Authentication required. Please sign in to access this resource.";
/// What a refused start says (Node's `RUNBOOK_RUN_REFUSED_MESSAGE`).
const RUNBOOK_RUN_REFUSED_MESSAGE: &str =
    "You do not have permission to start runbook executions in this project.";
/// What a refused complete, skip or cancel says (`RUNBOOK_ADVANCE_REFUSED_MESSAGE`).
const RUNBOOK_ADVANCE_REFUSED_MESSAGE: &str =
    "You do not have permission to change runbook executions in this project.";
/// What a refused read or reset of a webhook URL says (`RunbookTriggerAccess`).
const RUNBOOK_WEBHOOK_URL_REFUSED_MESSAGE: &str = "You do not have permission to see or reset this runbook's webhook URL. It starts runs of the runbook, so it is shown only to people who may edit the runbook and run it.";
/// What a runbook or run of another project is answered with (Node's
/// `CommonAPI.assertResourceBelongsToProject`).
const OTHER_PROJECT_MESSAGE: &str = "You are not authorized to access this project's data.";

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
    /// Cluster identifier bound to an in-cluster kubernetes-agent Runner.
    pub cluster_identifier: Option<String>,
    /// Server-granted capabilities (authoritative upper bound).
    pub capabilities: RunnerCapabilitySet,
    /// Last reported Runner version.
    pub version: Option<String>,
    /// Last reported host metadata.
    pub host_info: Value,
    /// Whether the Runner reports accepting code fixes locally.
    pub takes_code_fixes: bool,
    /// Current connection status.
    pub connection_status: RunnerConnectionStatus,
    /// Last heartbeat timestamp.
    pub last_alive: Option<DateTime<Utc>>,
    /// Bounded diagnostic log lines uploaded by Global Runners.
    pub diagnostic_log_lines: Vec<String>,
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
            .field(
                "diagnostic_log_line_count",
                &self.diagnostic_log_lines.len(),
            )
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
    /// Whether the server is turned on; a disabled one is never handed to a Runner.
    #[serde(default = "default_true")]
    pub is_enabled: bool,
}

fn default_true() -> bool {
    true
}

/// The credential type the Runner's MCP proxy accepts (`MCP_PROXY_CREDENTIAL_TYPE`).
pub const MCP_PROXY_CREDENTIAL_TYPE: &str = "McpProxyHeaders";

/// `prepareMcpProxyClaim`'s refusals.
const MCP_PROXY_NEEDS_NEWER_RUNNER: &str = "This external MCP server routes through a Runner proxy, and this Runner is too old to proxy MCP calls, so nothing was sent. Update the Runner to your server's version (pull its image again and restart it), then try again.";
const MCP_PROXY_SERVER_NOT_FOUND_MESSAGE: &str =
    "The External MCP Server for this proxy job was not found in this project.";
const MCP_PROXY_SERVER_DISABLED_MESSAGE: &str =
    "The External MCP Server is disabled, so this proxy job was not sent to the Runner.";
const MCP_PROXY_INVALID_SERVER_MESSAGE: &str =
    "MCP proxy request did not reference a valid External MCP Server ID.";
const MCP_PROXY_AI_UNCONFIRMED_MESSAGE: &str = "OneUptime could not confirm that OneUptime AI is enabled for this project, so the MCP proxy request was not handed to the Runner.";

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
enum AiCommandMoment {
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

/// Which agent a registration mints (`TelemetryIngestSurface`'s identity registration surfaces):
/// each takes a project-wide server ingestion key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RegistrationSurface {
    /// The Kubernetes agent's Runner.
    KubernetesAgentRunner,
    /// The Kubernetes AI agent.
    KubernetesAiAgent,
    /// An infrastructure (resource or host) AI agent.
    ResourceAiAgent,
}

impl RegistrationSurface {
    /// The surface's name in a refusal (`getIngestSurfaceReadableName`).
    fn readable_name(self) -> &'static str {
        match self {
            Self::KubernetesAgentRunner => "Kubernetes agent Runner registration",
            Self::KubernetesAiAgent => "Kubernetes AI agent registration",
            Self::ResourceAiAgent => "infrastructure AI agent registration",
        }
    }

    /// Why `key` may not register this agent, if it may not (`TelemetryIngest`): a browser key,
    /// which stands in public web pages, a mobile key, which a mobile app's SDK sends, and a key
    /// pinned to one service are refused, in Node's words.
    pub fn refusal_of(
        self,
        key_type: Option<&str>,
        pinned_service_name: Option<&str>,
    ) -> Option<String> {
        let name = self.readable_name();
        match key_type {
            Some("Browser") => {
                return Some(format!(
                    "A browser ingestion key cannot be used for {name}. Use a server ingestion key."
                ))
            }
            Some("Mobile") => {
                return Some(format!(
                    "A mobile ingestion key cannot be used for {name}: it sends only a mobile app's OTLP traces, logs and metrics over HTTP, and its session replays. Use a server ingestion key here."
                ))
            }
            _ => {}
        }
        pinned_service_name.filter(|pinned| !pinned.trim().is_empty())?;
        Some(match self {
            Self::ResourceAiAgent => format!(
                "This telemetry ingestion key is pinned to a single service, so it cannot be used for {name}: that grants access to your infrastructure, not to one service's telemetry. Use an unpinned server ingestion key for the AI agent."
            ),
            _ => format!(
                "This telemetry ingestion key is pinned to a single service, so it cannot be used for {name}: that grants access to a Kubernetes cluster, not to one service's telemetry. Use an unpinned server ingestion key for the Kubernetes agent."
            ),
        })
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
    /// Per-IP webhook calls per minute.
    pub webhook_ip_per_minute: usize,
    /// Per-runbook webhook runs per minute.
    pub webhook_runbook_per_minute: usize,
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

/// Sliding 1-minute rate limiter for webhooks (IP & per-runbook buckets).
#[derive(Debug, Default)]
pub struct SlidingMinuteLimiter {
    buckets: RwLock<HashMap<String, VecDeque<DateTime<Utc>>>>,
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
    runners: RwLock<HashMap<Uuid, RegisteredRunner>>,
    /// Registered Kubernetes AI agents.
    k8s_ai_agents: RwLock<HashMap<Uuid, RegisteredKubernetesAiAgent>>,
    /// Registered Resource AI agents.
    resource_ai_agents: RwLock<HashMap<Uuid, RegisteredResourceAiAgent>>,
    /// External MCP server configs for `McpProxy` credential injection.
    external_mcp_servers: RwLock<HashMap<Uuid, ExternalMcpServerConfig>>,
    /// Telemetry ingestion keys for agent registration.
    telemetry_ingest_keys: RwLock<Vec<TelemetryIngestKeyRecord>>,
    /// In-memory Cloud AI Agent (`ouca_`) keys for unit tests without PostgreSQL.
    cloud_ai_agent_keys: RwLock<Vec<(String, CloudAiAgentAuthResult)>>,
    /// Where the log level a master admin raised for the global Runner is
    /// kept (`log-level-runner`, Node's `RaisedLogLevelStore`): the cache
    /// every replica shares. `None` answers no raise.
    raised_log_levels: Option<Arc<dyn CacheBackend>>,
    /// Legacy `/runbook-agent-ingest` agents observed (bounded to 1000).
    legacy_agents_seen: RwLock<HashSet<String>>,
    /// Webhook IP & per-runbook rate limiter.
    pub webhook_limiter: SlidingMinuteLimiter,
    /// The different wrong Runner keys each client sent (`WrongComponentKeyLimit`): in the
    /// counter every server shares, once the server hands it over.
    wrong_keys: RwLock<Arc<WrongComponentKeyLimit>>,
    /// Optional PostgreSQL persistence store for production durability.
    pg_store: Option<Arc<PgRunbookStore>>,
    /// With `pg_store`: who may start and move along a run about an incident or an alert.
    linked_records: Option<LinkedRecords>,
    /// Optional `ou-base-api` `AuthResolver` for signed-in users, API keys, and master admins.
    auth_resolver: Option<Arc<dyn AuthResolver>>,
    /// Optional shared `RateLimitStore` (e.g. Valkey `CacheRateLimitStore`) for HA rate limiting.
    rate_limit_store: Option<Arc<dyn RateLimitStore>>,
    /// Key prefix for shared `rate_limit_store` entries.
    rate_limit_prefix: String,
    /// What a Database Agent's Data Observability conversation is answered with (#11148):
    /// none answers that this server serves none.
    data_observability: RwLock<Option<Arc<dyn DatabaseAgentDataObservability>>>,
    /// The redaction a model is shown text with (`ToolResultSerializer.redact`), the last pass
    /// over an AI job's stored text (`crate::ai_output`): the server hands it over at start-up.
    ai_job_text_redactor: RwLock<Option<AiJobTextRedactor>>,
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
            .field("has_raised_log_levels", &self.raised_log_levels.is_some())
            .finish_non_exhaustive()
    }
}

impl RunbookServerState {
    /// Builds server state with default security thresholds.
    pub fn new(engine: Arc<RunbookExecutionEngine>) -> Self {
        Self::with_security(engine, ServerSecurityConfig::default())
    }

    /// Builds server state with custom security thresholds.
    pub fn with_security(
        engine: Arc<RunbookExecutionEngine>,
        security: ServerSecurityConfig,
    ) -> Self {
        Self {
            engine,
            security,
            runners: RwLock::new(HashMap::new()),
            k8s_ai_agents: RwLock::new(HashMap::new()),
            resource_ai_agents: RwLock::new(HashMap::new()),
            external_mcp_servers: RwLock::new(HashMap::new()),
            telemetry_ingest_keys: RwLock::new(Vec::new()),
            cloud_ai_agent_keys: RwLock::new(Vec::new()),
            raised_log_levels: None,
            legacy_agents_seen: RwLock::new(HashSet::new()),
            webhook_limiter: SlidingMinuteLimiter::default(),
            wrong_keys: RwLock::new(Arc::new(WrongComponentKeyLimit::in_memory())),
            pg_store: None,
            linked_records: None,
            auth_resolver: None,
            rate_limit_store: None,
            rate_limit_prefix: "runbook:".to_string(),
            data_observability: RwLock::new(None),
            ai_job_text_redactor: RwLock::new(None),
        }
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

    /// Serves a Database Agent's Data Observability conversation with `desk`.
    pub fn set_data_observability(&self, desk: Arc<dyn DatabaseAgentDataObservability>) {
        *self.data_observability.write() = Some(desk);
    }

    /// Whether a Database Agent's Data Observability conversation is served.
    pub fn serves_data_observability(&self) -> bool {
        self.data_observability.read().is_some()
    }

    /// What serves a Database Agent's Data Observability conversation, if anything does.
    fn data_observability_desk(&self) -> Option<Arc<dyn DatabaseAgentDataObservability>> {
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
    fn redact_ai_job_result(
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

    /// Returns the attached [`PgRunbookStore`], if any.
    pub fn pg_store(&self) -> Option<&Arc<PgRunbookStore>> {
        self.pg_store.as_ref()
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
    pub fn upsert_external_mcp_server(&self, cfg: ExternalMcpServerConfig) {
        self.external_mcp_servers.write().insert(cfg.id, cfg);
    }

    /// Node's `AiCommandKillSwitch` for `job`: `Ok(None)` when it may leave OneUptime (claim) or
    /// keep running (heartbeat), `Ok(Some(why))` when Enable AI holds it, `Err` when
    /// `Project.enableAi` could not be read. A runbook's own steps and Test access jobs are never
    /// held. With PostgreSQL the switch is read from the project's row each time; the
    /// in-process switch (`engine.kill_switch`) holds as well.
    async fn ai_command_refusal(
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
    async fn ai_command_claim_refusal(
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
    pub fn add_telemetry_ingest_key(&self, key: impl Into<String>, project_id: Uuid) {
        self.telemetry_ingest_keys
            .write()
            .push(TelemetryIngestKeyRecord {
                key: key.into(),
                project_id,
            });
    }

    /// Registers an in-memory `ouca_` Cloud AI Agent key for unit tests without PostgreSQL.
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
            },
        ));
    }

    /// Answers global Runners' heartbeats with the log level a master admin
    /// raised for them, kept in `cache` (`log-level-runner`) while it holds.
    pub fn with_raised_log_levels(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.raised_log_levels = Some(cache);
        self
    }

    /// Whether global Runners' heartbeats are answered with the raised log level.
    pub fn has_raised_log_levels(&self) -> bool {
        self.raised_log_levels.is_some()
    }

    /// The log level a master admin raised for the global Runner, while it
    /// holds (Node's `RaisedLogLevelStore.answerFor(Runner)`): none when the
    /// cache does not answer within a quarter of a second, so a heartbeat is
    /// never held up by it.
    async fn raised_log_level_for_runners(&self, now: DateTime<Utc>) -> Option<RaisedLogLevel> {
        let cache = self.raised_log_levels.as_ref()?;
        let key = format!("{RAISED_LOG_LEVEL_KEY_PREFIX}runner");
        let stored = tokio::time::timeout(Duration::from_millis(250), cache.get(&key))
            .await
            .ok()?
            .ok()??;
        let value = serde_json::from_str::<Value>(&stored).ok()?;
        RaisedLogLevel::parse(&value)
            .filter(|raise| raise.service == "runner" && raise.is_active(now))
    }

    /// Returns agents observed calling the legacy `/runbook-agent-ingest` alias.
    pub fn legacy_agents_seen(&self) -> HashSet<String> {
        self.legacy_agents_seen.read().clone()
    }

    /// Resolves registration credentials presented in `x-oneuptime-token`,
    /// `x-oneuptime-service-token`, or `x-oneuptime-ingestion-key`, accepting both
    /// telemetry ingestion keys (including `ou_crypto`-encrypted keys) and `ouca_`
    /// Cloud AI Agent keys (`#14470` #1/#2).
    async fn resolve_registration_auth(
        &self,
        headers: &HeaderMap,
        surface: RegistrationSurface,
    ) -> Result<(Uuid, Option<CloudAiAgentAuthResult>), Response> {
        let presented = [
            "x-oneuptime-token",
            "x-oneuptime-service-token",
            "x-oneuptime-ingestion-key",
        ]
        .iter()
        .find_map(|name| {
            headers
                .get(*name)
                .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
                .filter(|value| !value.is_empty())
        })
        .ok_or_else(|| {
            json_error(
                StatusCode::UNAUTHORIZED,
                "Missing ingestion token. Send your OneUptime telemetry ingestion key in the x-oneuptime-token header.",
            )
        })?;

        // Check `ouca_<cloudAccountId>_<64-hex>` Cloud AI Agent key first when formatted as one.
        // It registers its account's Cloud AI agent and nothing else: it is never an ingestion
        // key, so no other registration takes it (Node's ResourceAiAgentRegistrationAuthorization).
        if parse_cloud_ai_agent_key(&presented).is_some() {
            if surface != RegistrationSurface::ResourceAiAgent {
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
                return Ok((found.project_id, Some(found)));
            }
            if let Some(ref store) = self.pg_store {
                if let Ok(Some(found)) = store
                    .resolve_cloud_ai_agent_key(&presented, Utc::now())
                    .await
                {
                    return Ok((found.project_id, Some(found)));
                }
            }
            return Err(json_error(
                StatusCode::UNAUTHORIZED,
                "Invalid ingestion token. Send a valid OneUptime telemetry ingestion key in the x-oneuptime-token header.",
            ));
        }

        if let Some(project_id) = self
            .telemetry_ingest_keys
            .read()
            .iter()
            .find(|rec| timing_safe_equal(&presented, &rec.key))
            .map(|rec| rec.project_id)
        {
            return Ok((project_id, None));
        }
        if let Some(ref store) = self.pg_store {
            if let Ok(Some(key)) = store
                .resolve_telemetry_ingest_key(&presented, Utc::now())
                .await
            {
                if let Some(refusal) =
                    surface.refusal_of(key.key_type.as_deref(), key.pinned_service_name.as_deref())
                {
                    return Err(json_error(StatusCode::UNPROCESSABLE_ENTITY, &refusal));
                }
                // The key's requests a minute (`getEffectiveRequestsPerMinuteLimit`): its own
                // limit, else a registration route's default.
                let limit = key
                    .requests_per_minute_limit
                    .and_then(|limit| u64::try_from(limit).ok())
                    .filter(|limit| *limit > 0)
                    .unwrap_or(DEFAULT_REGISTRATION_REQUESTS_PER_MINUTE);
                if let Some(key_id) = key.id {
                    if let Err(retry_after) = self
                        .consume_registration_budget(key_id, limit, Utc::now())
                        .await
                    {
                        return Err(json_error_with_retry_after(
                            StatusCode::TOO_MANY_REQUESTS,
                            json!({ "message": INGESTION_KEY_LIMIT_MESSAGE }),
                            retry_after,
                        ));
                    }
                }
                return Ok((key.project_id, None));
            }
        }
        Err(json_error(
            StatusCode::UNAUTHORIZED,
            "Invalid ingestion token. Send a valid OneUptime telemetry ingestion key in the x-oneuptime-token header.",
        ))
    }

    /// The project whose telemetry ingestion key a registration presents,
    /// as Node's `TelemetryIngest` middleware reads it: the first of
    /// `x-oneuptime-token`, `x-oneuptime-service-token` and
    /// `x-oneuptime-ingestion-key` that is not empty, and nothing else.
    async fn resolve_telemetry_ingest_project(
        &self,
        headers: &HeaderMap,
    ) -> Result<Uuid, Response> {
        self.resolve_registration_auth(headers, RegistrationSurface::KubernetesAgentRunner)
            .await
            .map(|(project_id, _)| project_id)
    }

    /// Reads a runbook from PostgreSQL (if configured) and hydrates the engine, falling back to
    /// memory only where no database is configured. A runbook PostgreSQL no longer holds was
    /// deleted: what this process kept of it starts nothing, its webhook included, as Node read
    /// the row each time.
    async fn load_runbook(&self, id: Uuid) -> Result<Option<Runbook>, PgRunbookStoreError> {
        if let Some(ref store) = self.pg_store {
            match store.get_runbook(id).await {
                Ok(Some(rb)) => {
                    self.engine.upsert_runbook(rb.clone());
                    return Ok(Some(rb));
                }
                Ok(None) => {
                    self.engine.forget_runbook(id);
                    return Ok(None);
                }
                Err(err) => {
                    tracing::error!(
                        runbook_id = %id,
                        error = %err,
                        "failed to load Runbook from PostgreSQL"
                    );
                    return Err(err);
                }
            }
        }
        Ok(self.engine.get_runbook(id))
    }

    /// Reads an execution (and its runner jobs) from PostgreSQL (if configured) and hydrates the engine.
    async fn load_execution(
        &self,
        id: Uuid,
    ) -> Result<Option<RunbookExecution>, PgRunbookStoreError> {
        if let Some(ref store) = self.pg_store {
            match store.get_execution(id).await {
                Ok(Some(exec)) => {
                    self.engine.upsert_execution(exec.clone());
                    match store.list_jobs_for_execution(id).await {
                        Ok(jobs) => {
                            for (job, claimer) in jobs {
                                self.engine.upsert_job(job, claimer);
                            }
                        }
                        Err(err) => {
                            tracing::error!(
                                execution_id = %id,
                                error = %err,
                                "failed to load RunnerJobs for RunbookExecution from PostgreSQL"
                            );
                            return Err(err);
                        }
                    }
                    return Ok(Some(exec));
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::error!(
                        execution_id = %id,
                        error = %err,
                        "failed to load RunbookExecution from PostgreSQL"
                    );
                    return Err(err);
                }
            }
        }
        Ok(self.engine.get_execution(id))
    }

    /// Reads a Runner from PostgreSQL (if configured), falling back to memory only while
    /// PostgreSQL cannot be read: a Runner PostgreSQL no longer holds - deleted - is forgotten
    /// here too, so its key stops working at once on every server process.
    async fn load_runner(&self, runner_id: Uuid) -> Option<RegisteredRunner> {
        if let Some(ref store) = self.pg_store {
            match store.get_runner(runner_id).await {
                Ok(Some(runner)) => {
                    self.runners.write().insert(runner.id, runner.clone());
                    return Some(runner);
                }
                Ok(None) => {
                    self.runners.write().remove(&runner_id);
                    return None;
                }
                Err(err) => {
                    tracing::warn!(error = %err, "a Runner could not be read: its last read is used");
                }
            }
        }
        self.runners.read().get(&runner_id).cloned()
    }

    /// Reads a Kubernetes AI agent from PostgreSQL (if configured), falling back to memory only
    /// while PostgreSQL cannot be read: an agent PostgreSQL no longer holds - deleted - is
    /// forgotten here too, so its key stops working at once on every server process (Node's
    /// `KubernetesAiAgentService.invalidateAuthCache`). An edited agent is read as it now is.
    async fn load_k8s_ai_agent(&self, agent_id: Uuid) -> Option<RegisteredKubernetesAiAgent> {
        if let Some(ref store) = self.pg_store {
            match store.get_kubernetes_ai_agent(agent_id).await {
                Ok(Some(agent)) => {
                    self.k8s_ai_agents.write().insert(agent.id, agent.clone());
                    return Some(agent);
                }
                Ok(None) => {
                    self.k8s_ai_agents.write().remove(&agent_id);
                    return None;
                }
                Err(err) => {
                    tracing::warn!(error = %err, "a Kubernetes AI agent could not be read: its last read is used");
                }
            }
        }
        self.k8s_ai_agents.read().get(&agent_id).cloned()
    }

    /// Reads a Resource AI agent from PostgreSQL (if configured), falling back to memory only
    /// while PostgreSQL cannot be read: an agent PostgreSQL no longer holds - deleted - is
    /// forgotten here too, so its credentials stop working at once on every server process
    /// (Node's `ResourceAiAgentService`, which dropped its cached credentials). An edited agent
    /// is read as it now is.
    async fn load_resource_ai_agent(&self, agent_id: Uuid) -> Option<RegisteredResourceAiAgent> {
        if let Some(ref store) = self.pg_store {
            match store.get_resource_ai_agent(agent_id).await {
                Ok(Some(agent)) => {
                    self.resource_ai_agents
                        .write()
                        .insert(agent.id, agent.clone());
                    return Some(agent);
                }
                Ok(None) => {
                    self.resource_ai_agents.write().remove(&agent_id);
                    return None;
                }
                Err(err) => {
                    tracing::warn!(error = %err, "a Resource AI agent could not be read: its last read is used");
                }
            }
        }
        self.resource_ai_agents.read().get(&agent_id).cloned()
    }

    /// [`Self::consume_uncounted_webhook_budget`], its refusals counted as `counted`'s and a
    /// counter that could not be reached counted as unavailable
    /// (`oneuptime.rate_limit.rejected.count`, `.unavailable.count`).
    async fn consume_webhook_budget(
        &self,
        counted: WebhookCount,
        bucket: &str,
        limit: usize,
        now: DateTime<Utc>,
    ) -> Result<(), WebhookBudgetRefusal> {
        let consumed = self
            .consume_uncounted_webhook_budget(bucket, limit, now)
            .await;
        match &consumed {
            Ok(()) => {}
            Err(WebhookBudgetRefusal::RateLimited(_)) => {
                count_rate_limit_refusal(counted.scope(), counted.granularity());
            }
            Err(WebhookBudgetRefusal::CounterUnavailable) => count_rate_limit_unavailable(),
        }
        consumed
    }

    /// Consumes 1 webhook budget slot from the shared `RateLimitStore` when configured, else
    /// from this process's `SlidingMinuteLimiter`. While the shared counter is configured but
    /// cannot be reached, the call is refused rather than counted by this process alone, which
    /// would let a caller past the limit once per replica (Node's
    /// `RunbookWebhookRateLimitOutcome.CounterUnavailable`).
    async fn consume_uncounted_webhook_budget(
        &self,
        bucket: &str,
        limit: usize,
        now: DateTime<Utc>,
    ) -> Result<(), WebhookBudgetRefusal> {
        if let Some(ref store) = self.rate_limit_store {
            let now_ms = store.now_ms();
            let window = window_index_for(now_ms, 60);
            let key = format!("{}webhook:{bucket}:{window}", self.rate_limit_prefix);
            let ttl = 60 * RATE_LIMIT_TTL_MULTIPLIER;
            match store.increment_by(&key, 1, ttl).await {
                Ok(count) => {
                    if count > u64::try_from(limit).unwrap_or(u64::MAX) {
                        let retry_after = seconds_until_window_end(now_ms, 60).max(1);
                        return Err(WebhookBudgetRefusal::RateLimited(retry_after));
                    }
                    return Ok(());
                }
                Err(err) => {
                    tracing::warn!("The runbook webhook rate-limit store is unavailable: the call is refused: {err}");
                    return Err(WebhookBudgetRefusal::CounterUnavailable);
                }
            }
        }
        self.webhook_limiter
            .try_consume(bucket, limit, now)
            .map_err(WebhookBudgetRefusal::RateLimited)
    }

    /// Counts one request of the ingestion key `key_id` to a registration route this minute
    /// against `limit` (`TelemetryIngestionKeyRateLimiter.consume`): past it, the seconds left
    /// in the minute. Counted in the shared `RateLimitStore` when there is one, so every replica
    /// counts together; in this process otherwise.
    async fn consume_registration_budget(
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
        self.webhook_limiter
            .try_consume(&bucket, usize::try_from(limit).unwrap_or(usize::MAX), now)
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

    let runner_ingest = build_runner_ingest_router(false)
        .layer(DefaultBodyLimit::max(MAX_INGEST_DECOMPRESSED_BODY_BYTES));
    let legacy_runner_ingest = build_runner_ingest_router(true)
        .layer(DefaultBodyLimit::max(MAX_INGEST_DECOMPRESSED_BODY_BYTES));

    let k8s_ai_ingest = Router::new()
        .route("/register", post(handle_k8s_ai_register))
        .route("/heartbeat", post(handle_k8s_ai_heartbeat))
        .route("/claim-next-job", post(handle_k8s_ai_claim_next_job))
        .route("/job/{jobId}/heartbeat", post(handle_k8s_ai_job_heartbeat))
        .route("/job/{jobId}/result", post(handle_k8s_ai_job_result))
        .route("/disconnect", post(handle_k8s_ai_disconnect))
        .layer(DefaultBodyLimit::max(MAX_INGEST_DECOMPRESSED_BODY_BYTES));

    let resource_ai_ingest = Router::new()
        .route("/register", post(handle_resource_ai_register))
        .route("/heartbeat", post(handle_resource_ai_heartbeat))
        .route("/claim-next-job", post(handle_resource_ai_claim_next_job))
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
        .route("/claim-next-job", post(handle_resource_ai_claim_next_job))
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

fn build_runner_ingest_router(is_legacy: bool) -> Router<Arc<RunbookServerState>> {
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
            }),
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

// ============================================================================
// Helper Extractors & Error Mapping
// ============================================================================

/// Permissions that grant starting runbook executions (Node's `RUNBOOK_RUN_PERMISSIONS`).
const RUNBOOK_RUN_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "CreateRunbookExecution",
    "ProjectMember",
    "RunbookAdmin",
    "RunbookMember",
];

/// Permissions that grant advancing/cancelling runbook executions (`RUNBOOK_ADVANCE_PERMISSIONS`).
const RUNBOOK_ADVANCE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "CreateRunbookExecution",
    "ProjectMember",
    "RunbookAdmin",
    "RunbookMember",
    "EditRunbookExecution",
];

/// Permissions that grant editing runbook definitions (required alongside run permission for webhooks).
const RUNBOOK_EDIT_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "EditRunbook",
    "RunbookAdmin",
];

struct OperatorPrincipal {
    user_id: Uuid,
    /// The person who asks: none for an API key, whose runs and actions name no one, as Node's
    /// (`props.userId`).
    person_id: Option<Uuid>,
    project_id: Uuid,
    can_execute: bool,
    can_advance: bool,
    can_manage_webhook: bool,
    /// Who they are to the database, when this server read it (`auth_resolver`).
    props: Option<InteractionProps>,
}

fn extract_operator_principal(headers: &HeaderMap) -> Result<OperatorPrincipal, Response> {
    let user_id = headers
        .get("x-user-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| json_error(StatusCode::UNAUTHORIZED, AUTHENTICATION_REQUIRED_MESSAGE))?;

    let project_id = headers
        .get("x-project-id")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| json_error(StatusCode::BAD_REQUEST, "Project ID is required"))?;

    // The caller's runbook grants, as the gateway in front of this router
    // computed them. A caller whose grants were not given holds none (Node
    // asks RunbookExecutePermission and RunbookTriggerAccess of every
    // caller), so a request that skipped the gateway can start nothing.
    let perms = headers
        .get("x-permissions")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");

    let can_execute = perms.split(',').any(|p| p.trim() == "runbook:execute");
    let can_manage_webhook = perms
        .split(',')
        .any(|p| p.trim() == "runbook:manage-webhook");

    Ok(OperatorPrincipal {
        user_id,
        person_id: Some(user_id),
        project_id,
        can_execute,
        can_advance: can_execute,
        can_manage_webhook,
        props: None,
    })
}

fn principal_from_interaction_props(
    props: &InteractionProps,
    headers: &HeaderMap,
) -> Result<OperatorPrincipal, Response> {
    if props.user_type == UserType::Public
        && props.user_id.is_none()
        && !props.is_master_admin
        && !props.is_root
    {
        return Err(json_error(
            StatusCode::UNAUTHORIZED,
            AUTHENTICATION_REQUIRED_MESSAGE,
        ));
    }

    let user_id = props
        .user_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s).ok())
        .or_else(|| {
            props
                .api_key_id
                .as_deref()
                .and_then(|s| Uuid::parse_str(s).ok())
        })
        .ok_or_else(|| json_error(StatusCode::UNAUTHORIZED, AUTHENTICATION_REQUIRED_MESSAGE))?;

    // An API key's requests name no person (`props.userId`).
    let person_id = props
        .user_id
        .as_deref()
        .filter(|_| props.user_type != UserType::Api && props.api_key_id.is_none())
        .and_then(|s| Uuid::parse_str(s).ok());

    let project_id = props
        .tenant_id
        .as_deref()
        .or_else(|| headers.get("x-project-id").and_then(|v| v.to_str().ok()))
        .or_else(|| headers.get("projectid").and_then(|v| v.to_str().ok()))
        .or_else(|| headers.get("tenantid").and_then(|v| v.to_str().ok()))
        .and_then(|s| Uuid::parse_str(s).ok())
        .ok_or_else(|| json_error(StatusCode::BAD_REQUEST, "Project ID is required"))?;

    let in_project = Some(InteractionProps {
        tenant_id: Some(project_id.to_string()),
        ..props.clone()
    });
    if props.is_root || props.is_master_admin {
        let can_write = !props.is_read_only_credential;
        return Ok(OperatorPrincipal {
            user_id,
            person_id,
            project_id,
            can_execute: can_write,
            can_advance: can_write,
            can_manage_webhook: can_write,
            props: in_project,
        });
    }

    let project_id_str = project_id.to_string();
    let (can_execute, can_advance, can_manage_webhook) = if let Some(tp) = props
        .user_tenant_access_permission
        .get(&project_id_str)
        .filter(|tp| !tp.is_sso_sign_in_awaited)
    {
        let blocked_wide: HashSet<&str> = tp
            .permissions
            .iter()
            .filter(|p| p.is_block_permission && p.label_ids.is_empty())
            .map(|p| p.permission.as_str())
            .collect();
        let allowed: HashSet<&str> = tp
            .permissions
            .iter()
            .filter(|p| !p.is_block_permission && !blocked_wide.contains(p.permission.as_str()))
            .map(|p| p.permission.as_str())
            .collect();
        let has_any = |list: &[&str]| list.iter().any(|p| allowed.contains(*p));
        let can_write = !props.is_read_only_credential;
        let execute = can_write && has_any(RUNBOOK_RUN_PERMISSIONS);
        let advance = can_write && has_any(RUNBOOK_ADVANCE_PERMISSIONS);
        let manage_webhook = execute && has_any(RUNBOOK_EDIT_PERMISSIONS);
        (execute, advance, manage_webhook)
    } else {
        (false, false, false)
    };

    Ok(OperatorPrincipal {
        user_id,
        person_id,
        project_id,
        can_execute,
        can_advance,
        can_manage_webhook,
        props: in_project,
    })
}

async fn resolve_operator_principal(
    state: &RunbookServerState,
    headers: &HeaderMap,
) -> Result<OperatorPrincipal, Response> {
    if let Some(ref resolver) = state.auth_resolver {
        let mut normalized_headers = headers.clone();
        normalized_headers.remove("x-user-id");
        normalized_headers.remove("x-permissions");
        if !normalized_headers.contains_key("projectid")
            && !normalized_headers.contains_key("tenantid")
        {
            if let Some(pid) = headers.get("x-project-id").cloned() {
                normalized_headers.insert(header::HeaderName::from_static("projectid"), pid);
            }
        }
        let input = AuthRequestInput {
            path_params: HashMap::new(),
            query_params: HashMap::new(),
            headers: normalized_headers,
            body: None,
        };
        let props = resolve_user_middleware(resolver.as_ref(), &input)
            .await
            .map_err(|refusal| {
                let status = StatusCode::from_u16(refusal.error.http_status())
                    .unwrap_or(StatusCode::UNAUTHORIZED);
                json_error(status, &refusal.error.to_string())
            })?;
        return principal_from_interaction_props(&props, headers);
    }
    extract_operator_principal(headers)
}

/// The address a request is attributed to for rate limits and lockouts, or
/// `None` when none can be established (Node's `resolveClientIp`).
struct ClientAddress(Option<String>);

impl ClientAddress {
    /// What a rate limit counts the caller as: its address, lower-cased, or
    /// `"unknown"` for every caller that cannot be placed (Node's
    /// `RunbookWebhookRateLimit.getAddressKey`).
    fn key(&self) -> String {
        self.0
            .as_deref()
            .map_or_else(|| "unknown".to_string(), str::to_lowercase)
    }
}

impl FromRequestParts<Arc<RunbookServerState>> for ClientAddress {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &Arc<RunbookServerState>,
    ) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0.ip());
        Ok(Self(resolve_client_ip(
            &parts.headers,
            peer,
            state.security.trusted_proxy_hops,
        )))
    }
}

/// Node's `resolveClientIp` (ClientIp.ts). Every proxy appends the peer it
/// accepted the connection from to `X-Forwarded-For`, so only the
/// right-hand end is trustworthy: the entry `trusted_proxy_hops` in from the
/// right is the caller, and one there that is no address is no caller (the
/// entries left of it are whatever the caller sent). With fewer entries
/// than proxies the request did not come through them, and the
/// connection's own peer is the caller.
fn resolve_client_ip(
    headers: &HeaderMap,
    peer: Option<IpAddr>,
    trusted_proxy_hops: usize,
) -> Option<String> {
    let peer = peer.and_then(|ip| normalize_ip_candidate(&ip.to_string()));
    if trusted_proxy_hops == 0 {
        return peer;
    }
    // Repeated headers join in wire order; an entry is never dropped, so a
    // caller cannot slide its own value into the position read.
    let raw = headers
        .get_all("x-forwarded-for")
        .iter()
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
        .collect::<Vec<_>>()
        .join(",");
    let entries: Vec<&str> = if raw.trim().is_empty() {
        Vec::new()
    } else {
        raw.split(',').collect()
    };
    match entries.len().checked_sub(trusted_proxy_hops) {
        Some(position) => entries
            .get(position)
            .and_then(|entry| normalize_ip_candidate(entry)),
        None => peer,
    }
}

/// Node's `normalizeIpCandidate`: one `X-Forwarded-For` entry or socket
/// address as a bare IP literal (quotes, `[v6]:port`, `v4:port` and the
/// `::ffff:` mapping of an IPv4 host taken off), or `None` for anything that
/// is not an address, such as Nginx's `unknown`.
fn normalize_ip_candidate(candidate: &str) -> Option<String> {
    if candidate.is_empty() || candidate.len() > MAX_IP_CANDIDATE_LENGTH {
        return None;
    }
    let trimmed = candidate.trim();
    let unquoted = trimmed.strip_prefix('"').unwrap_or(trimmed);
    let unquoted = unquoted.strip_suffix('"').unwrap_or(unquoted).trim();
    let mut value = match unquoted
        .strip_prefix('[')
        .and_then(|rest| rest.split_once(']'))
    {
        Some((inside, "")) => inside,
        Some((inside, port))
            if port.strip_prefix(':').is_some_and(|digits| {
                !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
            }) =>
        {
            inside
        }
        _ => unquoted,
    };
    if value.contains('.') && value.matches(':').count() == 1 {
        value = value.split(':').next().unwrap_or(value);
    }
    if let Some(mapped) = value
        .get(..7)
        .filter(|prefix| prefix.eq_ignore_ascii_case("::ffff:"))
        .and_then(|_| value.get(7..))
        .filter(|tail| tail.parse::<Ipv4Addr>().is_ok())
    {
        value = mapped;
    }
    value.parse::<IpAddr>().ok().map(|_| value.to_string())
}

/// What a runbook webhook call is told while the shared counter cannot be reached (Node's
/// `RunbookWebhookMessages.counterUnavailable`).
pub const RUNBOOK_WEBHOOK_COUNTER_UNAVAILABLE_MESSAGE: &str =
    "Runbook webhooks cannot start runs right now. Try again in a minute.";

/// Why a runbook webhook call was not counted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WebhookBudgetRefusal {
    /// Past the limit: the seconds left in the minute.
    RateLimited(u64),
    /// The shared counter is configured but could not be reached.
    CounterUnavailable,
}

/// What a webhook call is counted against (`RunbookWebhookRateLimit`'s counters).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WebhookCount {
    /// The caller's address, across every runbook (`consumeForAddress`).
    Address,
    /// The runbook the call would run (`consumeForRunbook`).
    Runbook,
}

impl WebhookCount {
    /// Node's name for the counter.
    const fn scope(self) -> &'static str {
        match self {
            Self::Address => "address",
            Self::Runbook => "runbook",
        }
    }

    /// Whose count refused the call: the client's, or the runbook's own.
    const fn granularity(self) -> RateLimitGranularity {
        match self {
            Self::Address => RateLimitGranularity::Address,
            Self::Runbook => RateLimitGranularity::Fixed,
        }
    }
}

impl WebhookBudgetRefusal {
    /// `429` with `rate_limited` and `Retry-After`, or `503` while the counter is away (Node's
    /// `throwRateLimited`).
    fn into_response(self, rate_limited: &str) -> Response {
        match self {
            Self::RateLimited(retry_after) => json_error_with_retry_after(
                StatusCode::TOO_MANY_REQUESTS,
                json!({ "message": rate_limited }),
                retry_after,
            ),
            Self::CounterUnavailable => json_error(
                StatusCode::SERVICE_UNAVAILABLE,
                RUNBOOK_WEBHOOK_COUNTER_UNAVAILABLE_MESSAGE,
            ),
        }
    }
}

fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "message": message }))).into_response()
}

fn json_error_with_retry_after(status: StatusCode, body: Value, retry_after_secs: u64) -> Response {
    let mut resp = (status, Json(body)).into_response();
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(retry_after_secs));
    resp
}

/// Parses a Runner or AI agent ingest JSON request body, inflating bounded
/// `Content-Encoding: gzip` payloads (`InflatedJsonBody.ts`, `#14412`).
pub fn inflate_ingest_json_body(
    headers: &HeaderMap,
    raw: &[u8],
    max_decompressed_bytes: usize,
) -> Result<Value, Response> {
    let mut codings: Vec<String> = Vec::new();
    for val in headers.get_all(header::CONTENT_ENCODING) {
        let Ok(text) = val.to_str() else {
            return Err(json_error(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Unsupported Content-Encoding header. Only gzip is supported on this endpoint.",
            ));
        };
        for part in text.split(',') {
            let token = part.trim().to_ascii_lowercase();
            if !token.is_empty() {
                codings.push(token);
            }
        }
    }
    let is_gzip = match codings.as_slice() {
        [] => false,
        [only] if only == "identity" => false,
        [only] if only == "gzip" || only == "x-gzip" => true,
        _ => {
            return Err(json_error(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "Unsupported Content-Encoding header. Only gzip is supported on this endpoint.",
            ));
        }
    };

    let json_bytes: Cow<'_, [u8]> = if is_gzip {
        if raw.is_empty() {
            return Err(json_error(StatusCode::BAD_REQUEST, "Invalid gzip payload."));
        }
        let limit = u64::try_from(max_decompressed_bytes)
            .unwrap_or(u64::MAX - 1)
            .saturating_add(1);
        let mut decoder = MultiGzDecoder::new(raw).take(limit);
        let mut out = Vec::new();
        if decoder.read_to_end(&mut out).is_err() {
            return Err(json_error(StatusCode::BAD_REQUEST, "Invalid gzip payload."));
        }
        if out.len() > max_decompressed_bytes {
            return Err(json_error(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Decompressed request body exceeds maximum allowed size.",
            ));
        }
        Cow::Owned(out)
    } else {
        if raw.is_empty() {
            return Ok(Value::Object(Map::new()));
        }
        Cow::Borrowed(raw)
    };

    let parsed: Value = serde_json::from_slice(&json_bytes)
        .map_err(|_| json_error(StatusCode::BAD_REQUEST, "Invalid JSON payload."))?;
    if is_gzip && !parsed.is_object() {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "Request body must be a JSON object.",
        ));
    }
    Ok(parsed)
}

fn map_inputs_refusal(refusal: RunbookInputsRefusal) -> Response {
    match refusal {
        RunbookInputsRefusal::TooLarge => json_error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "The request body is larger than 64 KB, so the runbook was not started.",
        ),
        RunbookInputsRefusal::TooDeep => json_error(
            StatusCode::BAD_REQUEST,
            "The request body is nested too deeply (max 32 levels).",
        ),
        RunbookInputsRefusal::NulCharacter => json_error(
            StatusCode::BAD_REQUEST,
            "A value in the request body contains a NUL character.",
        ),
        RunbookInputsRefusal::NotAnObject => json_error(
            StatusCode::BAD_REQUEST,
            "Send a JSON object as the request body, or no body.",
        ),
    }
}

/// What an operator route answers for an engine refusal, in Node's words
/// where Node has them (RunbookAPI: "Runbook not found", "Runbook is
/// disabled", "Runbook has no steps to run").
fn map_engine_error(err: EngineError) -> Response {
    match err {
        EngineError::ProjectMismatch => {
            json_error(StatusCode::UNPROCESSABLE_ENTITY, OTHER_PROJECT_MESSAGE)
        }
        EngineError::InvalidInputs(r) => map_inputs_refusal(r),
        // A step action the run's state refuses (Node's BadDataException).
        EngineError::Conflict(msg) => json_error(StatusCode::BAD_REQUEST, &msg),
        EngineError::QueueDispatchFailed(msg) => json_error(StatusCode::SERVICE_UNAVAILABLE, &msg),
        EngineError::Storage(msg) => json_error(StatusCode::INTERNAL_SERVER_ERROR, &msg),
        // A run or step gone between its lookup and the engine's (a race),
        // and a governance refusal, which no engine call these routes make
        // returns, answer alike in the engine's words.
        EngineError::RunbookNotFound
        | EngineError::ExecutionNotFound
        | EngineError::StepNotFound => json_error(StatusCode::NOT_FOUND, &as_sentence(&err)),
        EngineError::RunbookDisabled | EngineError::NoSteps | EngineError::Governance(_) => {
            json_error(StatusCode::BAD_REQUEST, &as_sentence(&err))
        }
    }
}

/// The engine's message as a sentence ("runbook is disabled" becomes Node's
/// "Runbook is disabled").
fn as_sentence(err: &EngineError) -> String {
    let message = err.to_string();
    let mut chars = message.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

// ============================================================================
// Operator & Webhook Handlers (`/runbook/*`)
// ============================================================================

/// What an operator route answers for a refusal of the database's own.
fn refusal_of(refused: &DbError) -> Response {
    let status =
        StatusCode::from_u16(refused.http_status()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    json_error(status, &refused.to_string())
}

/// Refuses `principal` who may not move `run` along for the private record it is linked to. A
/// run of another project is left to the engine, which refuses it.
async fn check_may_advance(
    state: &RunbookServerState,
    principal: &OperatorPrincipal,
    run: Option<&RunbookExecution>,
) -> Result<(), Response> {
    let run = run.filter(|run| run.project_id == principal.project_id);
    let (Some(records), Some(props), Some(run)) = (&state.linked_records, &principal.props, run)
    else {
        return Ok(());
    };
    let linked = Linked {
        incident: run.incident_id,
        alert: run.alert_id,
        ..Linked::default()
    };
    records
        .check_may_advance(run.id, linked, props)
        .await
        .map_err(|refused| refusal_of(&refused))?;
    // Whoever may run its runbook moves a run along (`RunbookRunAccess.assertMayAdvance`).
    match records
        .reaches_runbook(
            principal.project_id,
            run.runbook_id,
            props,
            &RUNBOOK_ADVANCE_GRANULAR_PERMISSIONS,
        )
        .await
    {
        Ok(true) => Ok(()),
        Ok(false) => Err(json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            RUNBOOK_ADVANCE_REFUSED_MESSAGE,
        )),
        Err(refused) => Err(refusal_of(&refused)),
    }
}

async fn handle_operator_run_runbook(
    State(state): State<Arc<RunbookServerState>>,
    Path(runbook_id_str): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let principal = match resolve_operator_principal(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    if !principal.can_execute {
        return json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            RUNBOOK_RUN_REFUSED_MESSAGE,
        );
    }

    let Ok(runbook_id) = Uuid::parse_str(&runbook_id_str) else {
        return json_error(StatusCode::BAD_REQUEST, "Invalid runbookId UUID.");
    };

    if body.len() > RUNBOOK_INPUTS_MAX_BYTES {
        return map_inputs_refusal(RunbookInputsRefusal::TooLarge);
    }

    let parsed_body: Value = if body.is_empty() {
        Value::Object(Map::new())
    } else {
        match serde_json::from_slice(&body) {
            Ok(v) => v,
            Err(_) => return map_inputs_refusal(RunbookInputsRefusal::NotAnObject),
        }
    };

    let inputs_body = parsed_body.get("inputs").cloned();
    let incident_id = parsed_body
        .get("incidentId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let alert_id = parsed_body
        .get("alertId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());
    let scheduled_maintenance_id = parsed_body
        .get("scheduledMaintenanceId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s).ok());

    let runbook = match state.load_runbook(runbook_id).await {
        Ok(runbook) => runbook,
        Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    };
    // The runbooks the grant that lets them run reaches, by its labels and owned scope
    // (`RunbookRunAccess.assertMayStart`). One that is not there, or another project's, is the
    // engine's to refuse.
    if let (Some(_), Some(records), Some(props)) = (
        runbook.filter(|runbook| runbook.project_id == principal.project_id),
        &state.linked_records,
        &principal.props,
    ) {
        match records
            .reaches_runbook(
                principal.project_id,
                runbook_id,
                props,
                &RUNBOOK_RUN_GRANULAR_PERMISSIONS,
            )
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                return json_error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    RUNBOOK_RUN_REFUSED_MESSAGE,
                )
            }
            Err(refused) => return refusal_of(&refused),
        }
    }
    if let Some(ref store) = state.pg_store {
        if incident_id.is_some() || alert_id.is_some() || scheduled_maintenance_id.is_some() {
            match store
                .verify_linked_records_in_project(
                    principal.project_id,
                    incident_id,
                    alert_id,
                    scheduled_maintenance_id,
                )
                .await
            {
                Ok(true) => {
                    for linked_id in [incident_id, alert_id, scheduled_maintenance_id]
                        .into_iter()
                        .flatten()
                    {
                        state
                            .engine
                            .register_linked_record(linked_id, principal.project_id);
                    }
                }
                Ok(false) => {
                    return json_error(StatusCode::UNPROCESSABLE_ENTITY, OTHER_PROJECT_MESSAGE);
                }
                Err(err) => {
                    return json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string());
                }
            }
        }
    }

    // The record a run is linked to is one its starter may read, and a private one takes a run
    // only from its owners.
    if let (Some(records), Some(props)) = (&state.linked_records, &principal.props) {
        let linked = Linked {
            incident: incident_id,
            alert: alert_id,
            scheduled_maintenance: scheduled_maintenance_id,
        };
        let may_start = records.check_may_start(principal.project_id, linked, props);
        if let Err(refused) = may_start.await {
            return refusal_of(&refused);
        }
    }

    // `start_execution` writes the `RunbookExecution` row to PostgreSQL BEFORE
    // enqueueing the 1-attempt `Runbook:Execute` job (#14460 Finding 7).
    match state
        .engine
        .start_execution(
            StartRunbookRequest {
                runbook_id,
                project_id: principal.project_id,
                trigger_type: crate::engine::RunbookTriggerType::Manual,
                trigger_details: Some(format!("user:{}", principal.user_id)),
                inputs_body,
                raw_body_len: Some(body.len()),
                incident_id,
                alert_id,
                scheduled_maintenance_id,
                triggered_by_user_id: principal.person_id,
            },
            Utc::now(),
        )
        .await
    {
        Ok(exec) => (
            StatusCode::OK,
            Json(json!({
                "runbookExecutionId": exec.id,
                "status": exec.status,
            })),
        )
            .into_response(),
        Err(err) => map_engine_error(err),
    }
}

/// The text a step action carries in `field` (Node reads `notes` to
/// complete and `reason` to skip), when it is text; a body that is not a
/// JSON object carries none.
fn step_action_note(body: &Bytes, field: &str) -> Option<String> {
    serde_json::from_slice::<Value>(body)
        .unwrap_or(Value::Null)
        .get(field)
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

async fn handle_complete_manual_step(
    State(state): State<Arc<RunbookServerState>>,
    Path((execution_id_str, step_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle_manual_step_action(
        state,
        execution_id_str,
        step_id,
        headers,
        step_action_note(&body, "notes"),
        ManualStepAction::Complete,
    )
    .await
}

async fn handle_skip_manual_step(
    State(state): State<Arc<RunbookServerState>>,
    Path((execution_id_str, step_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    handle_manual_step_action(
        state,
        execution_id_str,
        step_id,
        headers,
        step_action_note(&body, "reason"),
        ManualStepAction::Skip,
    )
    .await
}

/// Node's RunbookAPI `advanceStep`: no version is asked of the client (the
/// run's own state guards the write), a run or step that is not there is
/// one 404, and a refused action is a 400 (`map_engine_error`).
async fn handle_manual_step_action(
    state: Arc<RunbookServerState>,
    execution_id_str: String,
    step_id: String,
    headers: HeaderMap,
    note: Option<String>,
    action: ManualStepAction,
) -> Response {
    let principal = match resolve_operator_principal(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    if !principal.can_advance {
        return json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            RUNBOOK_ADVANCE_REFUSED_MESSAGE,
        );
    }
    let Ok(execution_id) = Uuid::parse_str(&execution_id_str) else {
        return json_error(StatusCode::BAD_REQUEST, "Invalid executionId UUID.");
    };
    // Node looks the run and its step up before deciding anything: a run or
    // a step of it that is not there is one 404, whatever state the run is
    // in (another project's run is refused by the engine).
    let loaded_exec = match state.load_execution(execution_id).await {
        Ok(exec) => exec,
        Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    };
    let is_known = loaded_exec.as_ref().is_some_and(|exec| {
        exec.project_id != principal.project_id
            || exec.step_executions.iter().any(|s| s.step.id == step_id)
    });
    if !is_known {
        return json_error(StatusCode::NOT_FOUND, "Step or execution not found");
    }
    if let Err(refused) = check_may_advance(&state, &principal, loaded_exec.as_ref()).await {
        return refused;
    }

    match state
        .engine
        .complete_or_skip_manual_step(
            execution_id,
            principal.project_id,
            &step_id,
            action,
            None,
            principal.person_id,
            note,
            Utc::now(),
        )
        .await
    {
        Ok(_updated) => (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response(),
        Err(err) => map_engine_error(err),
    }
}

async fn handle_cancel_execution(
    State(state): State<Arc<RunbookServerState>>,
    Path(execution_id_str): Path<String>,
    headers: HeaderMap,
) -> Response {
    let principal = match resolve_operator_principal(&state, &headers).await {
        Ok(p) => p,
        Err(r) => return r,
    };
    if !principal.can_advance {
        return json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            RUNBOOK_ADVANCE_REFUSED_MESSAGE,
        );
    }
    let Ok(execution_id) = Uuid::parse_str(&execution_id_str) else {
        return json_error(StatusCode::BAD_REQUEST, "Invalid executionId UUID.");
    };
    let prior_exec = match state.load_execution(execution_id).await {
        Ok(exec) => exec,
        Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    };
    if let Err(refused) = check_may_advance(&state, &principal, prior_exec.as_ref()).await {
        return refused;
    }
    let now = Utc::now();

    // Node's cancelExecution answers the status the run is left in: a run
    // that already ended (the engine's only conflict here) is left as it is.
    match state.engine.cancel_execution(
        execution_id,
        principal.project_id,
        principal.person_id,
        now,
    ) {
        Ok(exec) => {
            if let Some(ref store) = state.pg_store {
                let applied = match store.upsert_execution_if_active(&exec).await {
                    Ok(applied) => applied,
                    Err(err) => {
                        if let Some(prev) = prior_exec {
                            state.engine.upsert_execution(prev);
                        }
                        tracing::error!(
                            execution_id = %execution_id,
                            error = %err,
                            "failed to persist cancelled RunbookExecution to PostgreSQL"
                        );
                        return json_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Failed to persist runbook execution cancellation.",
                        );
                    }
                };
                if let Err(err) = store.cancel_jobs_for_execution(execution_id, now).await {
                    tracing::error!(
                        execution_id = %execution_id,
                        error = %err,
                        "failed to cancel RunnerJobs for cancelled RunbookExecution in PostgreSQL"
                    );
                    return json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to cancel runner jobs for runbook execution.",
                    );
                }
                if !applied {
                    let status = match store.get_execution(execution_id).await {
                        Ok(Some(pg_exec)) => {
                            let st = pg_exec.status;
                            state.engine.upsert_execution(pg_exec);
                            st
                        }
                        _ => exec.status,
                    };
                    return (StatusCode::OK, Json(json!({ "status": status }))).into_response();
                }
            }
            (StatusCode::OK, Json(json!({ "status": exec.status }))).into_response()
        }
        Err(EngineError::Conflict(_)) => {
            let status = state
                .engine
                .get_execution(execution_id)
                .map_or(RunbookExecutionStatus::Cancelled, |exec| exec.status);
            (StatusCode::OK, Json(json!({ "status": status }))).into_response()
        }
        Err(EngineError::ExecutionNotFound) => json_error(
            StatusCode::NOT_FOUND,
            "OneUptime could not find this runbook run. It may have been deleted.",
        ),
        Err(err) => map_engine_error(err),
    }
}

/// `GET /runbook/webhook/{runbookId}/{secretKey}` -> `405 Method Not Allowed` with `Allow: POST`.
async fn handle_webhook_get_refused() -> Response {
    let mut resp = json_error(
        StatusCode::METHOD_NOT_ALLOWED,
        "Send a POST request to start this runbook. A GET request never starts it.",
    );
    resp.headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("POST"));
    resp
}

/// `POST /runbook/webhook/{runbookId}/{secretKey}` enforcing the exact 8-step security order:
/// 1. IP rate-limit
/// 2. Constant-time SHA-256 secret compare
/// 3. `404` anti-oracle on missing runbook / bad UUID / missing or mismatched secret
/// 4. `403` if webhook or runbook disabled
/// 5. 64 KiB / JSON object / depth-32 / zero-NUL input validation
/// 6. Per-runbook rate-limit
/// 7. `RUNBOOK_WEBHOOK_MAX_ACTIVE_RUNS` concurrency cap
/// 8. Start execution via `engine.start_execution`
async fn handle_webhook_post(
    State(state): State<Arc<RunbookServerState>>,
    client: ClientAddress,
    Path((runbook_id_str, secret_key)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let now = Utc::now();

    // Step 1: IP rate-limit (even for wrong keys / missing runbooks).
    if let Err(refusal) = state
        .consume_webhook_budget(
            WebhookCount::Address,
            &format!("ip:{}", client.key()),
            state.security.webhook_ip_per_minute,
            now,
        )
        .await
    {
        return refusal.into_response(
            "Too many calls to runbook webhooks from your network. Try again in a minute.",
        );
    }

    // Step 2 & 3: Constant-time SHA-256 secret compare + 404 anti-oracle.
    let runbook_id = Uuid::parse_str(&runbook_id_str).ok();
    let runbook = match runbook_id {
        Some(id) => match state.load_runbook(id).await {
            Ok(rb) => rb,
            Err(err) => return json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
        },
        None => None,
    };
    let stored_secret = runbook
        .as_ref()
        .and_then(|rb| rb.webhook_secret_key.as_deref())
        .unwrap_or("");
    let matched =
        timing_safe_equal(&secret_key, stored_secret) && is_webhook_secret_key_shape(stored_secret);

    let Some(runbook) = runbook.filter(|_| matched) else {
        return json_error(
            StatusCode::NOT_FOUND,
            "No runbook webhook answers at this URL.",
        );
    };

    // Step 4: 403 if webhook or runbook is disabled (caller holds valid secret key).
    if !runbook.is_webhook_enabled {
        return json_error(
            StatusCode::FORBIDDEN,
            "This runbook's webhook is turned off, so the runbook was not started.",
        );
    }
    if !runbook.is_enabled {
        return json_error(
            StatusCode::FORBIDDEN,
            "This runbook is turned off, so it was not started.",
        );
    }

    // Step 5: 64 KiB / JSON object / depth-32 / zero-NUL input validation.
    if body.len() > RUNBOOK_INPUTS_MAX_BYTES {
        return map_inputs_refusal(RunbookInputsRefusal::TooLarge);
    }
    let parsed_inputs = if body.is_empty() {
        None
    } else {
        match serde_json::from_slice::<Value>(&body) {
            Ok(v) => Some(v),
            Err(_) => return map_inputs_refusal(RunbookInputsRefusal::NotAnObject),
        }
    };
    if let Err(refusal) = validate_runbook_inputs(parsed_inputs.as_ref(), Some(body.len())) {
        return map_inputs_refusal(refusal);
    }

    // Step 6: Per-runbook rate-limit.
    if let Err(refusal) = state
        .consume_webhook_budget(
            WebhookCount::Runbook,
            &format!("rb:{}", runbook.id),
            state.security.webhook_runbook_per_minute,
            now,
        )
        .await
    {
        return refusal.into_response(
            "This runbook's webhook rate limit was exceeded. Try again in a minute.",
        );
    }

    // Step 7: Concurrency cap (`RUNBOOK_WEBHOOK_MAX_ACTIVE_RUNS`).
    let active_runs = match &state.pg_store {
        Some(store) => store
            .count_active_webhook_runs(runbook.id)
            .await
            .unwrap_or_else(|_| state.engine.count_active_webhook_runs(runbook.id)),
        None => state.engine.count_active_webhook_runs(runbook.id),
    };
    if active_runs >= state.security.webhook_max_active_runs {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "This runbook already has too many active runs started by its webhook.",
        );
    }

    // Step 8: Start execution through `RunbookExecutionEngine` (writes row before enqueue).
    match state
        .engine
        .start_execution(
            StartRunbookRequest {
                runbook_id: runbook.id,
                project_id: runbook.project_id,
                trigger_type: crate::engine::RunbookTriggerType::Webhook,
                trigger_details: client.0.as_deref().map(|ip| format!("webhook:{ip}")),
                inputs_body: parsed_inputs,
                raw_body_len: Some(body.len()),
                incident_id: None,
                alert_id: None,
                scheduled_maintenance_id: None,
                triggered_by_user_id: None,
            },
            now,
        )
        .await
    {
        Ok(exec) => (
            StatusCode::OK,
            Json(json!({
                "runbookExecutionId": exec.id,
                "status": exec.status,
            })),
        )
            .into_response(),
        Err(err) => map_engine_error(err),
    }
}

/// Node's `RunbookWebhookAPI.assertMayManage`: an operator of the project, a
/// runbook of that project (a bad id, a missing runbook and another
/// project's are one 404, so the route says nothing of runbooks the caller
/// cannot reach), and only then the grant to manage its webhook.
async fn authorize_webhook_key_route(
    state: &RunbookServerState,
    headers: &HeaderMap,
    runbook_id_str: &str,
) -> Result<(OperatorPrincipal, crate::engine::Runbook), Response> {
    let principal = resolve_operator_principal(state, headers).await?;
    let loaded = match Uuid::parse_str(runbook_id_str).ok() {
        Some(id) => state
            .load_runbook(id)
            .await
            .map_err(|err| json_error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()))?,
        None => None,
    };
    let runbook = loaded
        .filter(|rb| rb.project_id == principal.project_id)
        .ok_or_else(|| json_error(StatusCode::NOT_FOUND, "Runbook not found."))?;
    if !principal.can_manage_webhook {
        return Err(json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            RUNBOOK_WEBHOOK_URL_REFUSED_MESSAGE,
        ));
    }
    Ok((principal, runbook))
}

/// A webhook key route's answer, never cached.
fn no_store_json(body: Value) -> Response {
    let mut resp = (StatusCode::OK, Json(body)).into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

async fn handle_read_webhook_secret(
    State(state): State<Arc<RunbookServerState>>,
    Path(runbook_id_str): Path<String>,
    headers: HeaderMap,
) -> Response {
    let mut rb = match authorize_webhook_key_route(&state, &headers, &runbook_id_str).await {
        Ok((_, rb)) => rb,
        Err(r) => return r,
    };
    // Node's readSecretKey: only a key the server could have made is shown,
    // and a webhook that is on always has a URL to show, so its key is made
    // on the first read (RunbookService.ensureWebhookSecretKey). Made
    // without an audit entry, as Node's is: nothing a caller sent changed.
    let mut secret_key = rb
        .webhook_secret_key
        .clone()
        .filter(|key| is_webhook_secret_key_shape(key));
    if secret_key.is_none() && rb.is_webhook_enabled {
        let key = generate_webhook_secret_key();
        if let Some(ref store) = state.pg_store {
            match store
                .update_webhook_secret(rb.id, rb.project_id, &key)
                .await
            {
                Ok(true) => {}
                Ok(false) => {
                    return json_error(StatusCode::NOT_FOUND, "Runbook not found.");
                }
                Err(err) => {
                    tracing::error!(
                        runbook_id = %rb.id,
                        error = %err,
                        "failed to persist generated runbook webhook secret"
                    );
                    return json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to save runbook webhook secret.",
                    );
                }
            }
        }
        rb.webhook_secret_key = Some(key.clone());
        state.engine.upsert_runbook(rb.clone());
        secret_key = Some(key);
    }
    no_store_json(json!({
        "secretKey": secret_key,
        "isWebhookEnabled": rb.is_webhook_enabled,
    }))
}

async fn handle_reset_webhook_secret(
    State(state): State<Arc<RunbookServerState>>,
    Path(runbook_id_str): Path<String>,
    headers: HeaderMap,
) -> Response {
    let (principal, rb) = match authorize_webhook_key_route(&state, &headers, &runbook_id_str).await
    {
        Ok(found) => found,
        Err(r) => return r,
    };
    let new_key = generate_webhook_secret_key();
    if let Some(ref store) = state.pg_store {
        match store
            .update_webhook_secret(rb.id, principal.project_id, &new_key)
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                return json_error(StatusCode::NOT_FOUND, "Runbook not found.");
            }
            Err(err) => {
                tracing::error!(
                    runbook_id = %rb.id,
                    error = %err,
                    "failed to persist rotated runbook webhook secret"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to save rotated runbook webhook secret.",
                );
            }
        }
    }
    match state.engine.set_webhook_secret(
        rb.id,
        principal.project_id,
        new_key,
        Some(principal.user_id),
        Utc::now(),
    ) {
        Ok(key) => no_store_json(json!({ "secretKey": key })),
        Err(err) => map_engine_error(err),
    }
}

// ============================================================================
// Runner Ingress (`/runner-ingest/*` & legacy `/runbook-agent-ingest/*`)
// ============================================================================

/// A credential a request presents, as Node's ingress middlewares read it:
/// the body's field when the body names one (`body[field] ?? header`), else
/// the header; only a non-empty string is a credential.
fn presented_credential(
    headers: &HeaderMap,
    body: &Value,
    field: &str,
    header_name: &str,
) -> Option<String> {
    let presented = match body.get(field) {
        Some(value) if !value.is_null() => value.as_str(),
        _ => headers.get(header_name).and_then(|v| v.to_str().ok()),
    };
    presented.filter(|s| !s.is_empty()).map(ToOwned::to_owned)
}

fn record_legacy_agent_if_needed(
    state: &RunbookServerState,
    is_legacy: bool,
    raw_agent_id: Option<&str>,
) {
    if !is_legacy {
        return;
    }
    let label = raw_agent_id.unwrap_or("unknown").to_string();
    let mut seen = state.legacy_agents_seen.write();
    if seen.len() < 1_000 {
        seen.insert(label);
    }
}

/// A caller refused for the different wrong keys it sent for one Runner: 429, when it may try
/// again in `Retry-After`, and what to do (`WrongComponentKeyLimit.answerRefusal`).
fn wrong_agent_keys_refusal(refusal: &WrongKeyRefusal) -> Response {
    json_error_with_retry_after(
        StatusCode::TOO_MANY_REQUESTS,
        json!({ "message": ComponentKeyKind::Agent.refusal_message() }),
        refusal.retry_after_seconds,
    )
}

/// Node's `RunnerAuthorization.isAuthorizedAgent`: the Runner's id and key, each refused with
/// a 400 that says what was wrong. A caller may present only so many different wrong keys for
/// one Runner (`WrongComponentKeyLimit`): after that, its requests for that Runner are refused
/// until its window ends, whichever key they carry, before the key is looked up. A Runner that
/// still holds the key it had before a reset sends that one key, so it is never refused for
/// it, and an id no Runner has lets nothing in, so nothing is counted for it.
async fn authenticate_runner(
    state: &RunbookServerState,
    client: &ClientAddress,
    headers: &HeaderMap,
    body: &Value,
    is_legacy: bool,
) -> Result<RegisteredRunner, Response> {
    let raw_id = presented_credential(headers, body, "agentId", "x-agent-id");
    record_legacy_agent_if_needed(state, is_legacy, raw_id.as_deref());
    let key = presented_credential(headers, body, "agentKey", "x-agent-key");
    let (Some(raw_id), Some(key)) = (raw_id, key) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "agentId or agentKey is missing",
        ));
    };
    let Ok(id) = Uuid::parse_str(&raw_id) else {
        return Err(json_error(
            StatusCode::BAD_REQUEST,
            "agentId is not a valid identifier",
        ));
    };

    let wrong_keys = state.wrong_component_keys();
    let check = wrong_keys
        .check_before_lookup(ComponentKeyKind::Agent, &client.key(), &id.to_string())
        .await
        .map_err(|refusal| wrong_agent_keys_refusal(&refusal))?;
    let found = state.load_runner(id).await;
    let exists = found.is_some();
    let runner = found.filter(|runner| timing_safe_equal(&key, &runner.key));
    if let Some(refusal) = wrong_keys
        .check_component_key(
            &check,
            Some(&key),
            runner.is_some(),
            || async move { exists },
        )
        .await
    {
        return Err(wrong_agent_keys_refusal(&refusal));
    }
    runner.ok_or_else(invalid_runner_credentials)
}

fn invalid_runner_credentials() -> Response {
    json_error(StatusCode::BAD_REQUEST, "Invalid agentId or agentKey")
}

/// Node's `KubernetesAiAgentAuthorization` / `ResourceAiAgentAuthorization`:
/// every failure is a 401 (the agent registers again on it), a missing pair
/// saying so and anything else `invalid_message`. An agent's key is never
/// counted: it holds a fresh random key, and a wrong one is answered alike
/// however often it comes.
fn parse_ai_agent_credentials(
    headers: &HeaderMap,
    body: &Value,
    invalid_message: &str,
) -> Result<(Uuid, String), Response> {
    let id = presented_credential(headers, body, "agentId", "x-agent-id");
    let key = presented_credential(headers, body, "agentKey", "x-agent-key");
    let (Some(id), Some(key)) = (id, key) else {
        return Err(json_error(
            StatusCode::UNAUTHORIZED,
            "agentId and agentKey are required.",
        ));
    };
    let uuid =
        Uuid::parse_str(&id).map_err(|_| json_error(StatusCode::UNAUTHORIZED, invalid_message))?;
    Ok((uuid, key))
}

/// What a Runner is told when a job is no longer its own (Node's RunnerIngress).
const RUNNER_JOB_LOST_MESSAGE: &str =
    "Job is no longer owned by this agent (lease expired or job terminated).";
/// What an AI agent is told when a job is no longer its own (Node's
/// KubernetesAiAgentIngress / ResourceAiAgentIngress).
const AI_AGENT_JOB_LOST_MESSAGE: &str =
    "This job is no longer this agent's (its lease expired or it already ended).";

/// The job a lease route names. Node's AI agent ingresses refuse a malformed
/// id with this 400 (`getJobId`); its Runner ingress hands it to Postgres,
/// which refuses the cast with a 500, so the Runner routes answer as the AI
/// agent routes do.
fn parse_job_id(job_id_str: &str) -> Result<Uuid, Response> {
    Uuid::parse_str(job_id_str)
        .map_err(|_| json_error(StatusCode::BAD_REQUEST, "jobId is not a valid job id."))
}

/// Node's `prepareMcpProxyClaim` for a claimed `McpProxy` job: `Err(refusal)` when the job
/// must be failed, `Ok(Some(server))` with the server whose sign-in goes with the job, or
/// `Ok(None)` when it goes without one (a call over stdio, or a server that signs in with
/// nothing).
async fn prepare_mcp_proxy_claim(
    state: &RunbookServerState,
    job: &RunnerJob,
) -> Result<Option<ExternalMcpServerConfig>, String> {
    let request = job.payload.as_object();
    let field = |name: &str| request.and_then(|request| request.get(name));
    if field("isConnectionTest").and_then(Value::as_bool) != Some(true) {
        if let Some(store) = &state.pg_store {
            match store.is_project_ai_enabled(job.project_id).await {
                Ok(true) => {}
                Ok(false) => return Err(AI_COMMANDS_OFF_CLAIM_MESSAGE.to_string()),
                Err(error) => {
                    tracing::error!(job_id = %job.job_id, %error, "could not read Enable AI for an MCP proxy job");
                    return Err(MCP_PROXY_AI_UNCONFIRMED_MESSAGE.to_string());
                }
            }
        } else if state
            .engine
            .kill_switch
            .check_allowed(job.project_id, RunnerJobOrigin::AiInvestigation)
            .is_err()
        {
            return Err(AI_COMMANDS_OFF_CLAIM_MESSAGE.to_string());
        }
    }
    let server_id = job.external_mcp_server_id.or_else(|| {
        field("serverId")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id.trim()).ok())
    });
    let Some(server_id) = server_id else {
        return Err(MCP_PROXY_INVALID_SERVER_MESSAGE.to_string());
    };
    let mut server = state.external_mcp_servers.read().get(&server_id).cloned();
    if server.is_none() {
        if let Some(store) = &state.pg_store {
            server = store
                .get_external_mcp_server(server_id, job.project_id)
                .await
                .map_err(|error| {
                    tracing::error!(job_id = %job.job_id, %error, "could not read the External MCP Server of an MCP proxy job");
                    MCP_PROXY_SERVER_NOT_FOUND_MESSAGE.to_string()
                })?;
        }
    }
    let Some(server) = server.filter(|server| server.project_id == job.project_id) else {
        return Err(MCP_PROXY_SERVER_NOT_FOUND_MESSAGE.to_string());
    };
    if !server.is_enabled {
        return Err(MCP_PROXY_SERVER_DISABLED_MESSAGE.to_string());
    }
    // Only a call over private HTTP signs in from here; a stdio server gets its secrets
    // from the Runner's own configuration.
    let transport_mode = field("transportMode").and_then(Value::as_str);
    if transport_mode.is_some_and(|mode| mode != "PrivateHttp") {
        return Ok(None);
    }
    Ok(Some(server))
}

/// Renews the caller's lease on a job. A job it does not hold (missing,
/// another's, ended or its lease run out) is a 404 telling it to stop.
async fn job_heartbeat_response(
    state: &RunbookServerState,
    job_id_str: &str,
    owner_id: Uuid,
    lost_message: &str,
) -> Response {
    let job_id = match parse_job_id(job_id_str) {
        Ok(id) => id,
        Err(refusal) => return refusal,
    };
    let now = Utc::now();
    if let Some(ref store) = state.pg_store {
        match store.get_job(job_id).await {
            Ok(Some((job, assigned))) => {
                if state.engine.get_job(job_id).is_none() {
                    state.engine.upsert_job(job.clone(), assigned);
                }
                match store.heartbeat_job(job_id, owner_id, now).await {
                    Ok(true) => {
                        let _ = state.engine.heartbeat_job(job_id, owner_id, now);
                        // Enable AI, read again while the agent holds the job; unreadable, the
                        // agent is told to stop (`getStopReasonOfHeldJob`).
                        let stop = match state
                            .ai_command_refusal(&job, AiCommandMoment::Heartbeat)
                            .await
                        {
                            Ok(stop) => stop,
                            Err(error) => {
                                tracing::error!(
                                    job_id = %job_id,
                                    %error,
                                    "could not read Enable AI for an AI command its agent holds; telling the agent to stop it"
                                );
                                Some(AI_COMMANDS_UNCONFIRMED_STOP_MESSAGE)
                            }
                        };
                        if let Some(reason) = stop {
                            return (
                                StatusCode::OK,
                                Json(json!({
                                    "status": "ok",
                                    "stop": true,
                                    "reason": reason,
                                })),
                            )
                                .into_response();
                        }
                        return (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response();
                    }
                    Ok(false) => return json_error(StatusCode::NOT_FOUND, lost_message),
                    Err(err) => {
                        tracing::error!(
                            job_id = %job_id,
                            owner_id = %owner_id,
                            error = %err,
                            "failed to persist runner job heartbeat in PostgreSQL"
                        );
                        return json_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Failed to renew job lease.",
                        );
                    }
                }
            }
            Ok(None) => {}
            Err(err) => {
                tracing::error!(
                    job_id = %job_id,
                    owner_id = %owner_id,
                    error = %err,
                    "failed to load runner job for heartbeat from PostgreSQL"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to load job for heartbeat.",
                );
            }
        }
    }
    match state.engine.heartbeat_job(job_id, owner_id, now) {
        Ok(None) => (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response(),
        Ok(Some(reason)) => (
            StatusCode::OK,
            Json(json!({ "status": "ok", "stop": true, "reason": reason })),
        )
            .into_response(),
        Err(_) => json_error(StatusCode::NOT_FOUND, lost_message),
    }
}

/// Takes the caller's result for a job it holds. Node answers every result
/// `{ accepted }`: one for a job the caller does not hold is not taken. The text is stored as
/// Node's `RunnerJobService.submitResult` stores it: made storable, the secrets the job was handed
/// and the key the result came with hidden, and an AI job's credentials masked - with the rules
/// of the program a resource AI agent ran too, when `resource_agent_type` names the agent's type.
async fn job_result_response(
    state: &RunbookServerState,
    job_id_str: &str,
    owner_id: Uuid,
    owner_key: &str,
    resource_agent_type: Option<&str>,
    body: &Value,
) -> Response {
    let job_id = match parse_job_id(job_id_str) {
        Ok(id) => id,
        Err(refusal) => return refusal,
    };
    let mut result = parse_job_result_payload(body);
    let now = Utc::now();

    if let Some(ref store) = state.pg_store {
        match store.get_job(job_id).await {
            Ok(Some((job, assigned))) => {
                if state.engine.get_job(job_id).is_none() {
                    // The row's origin and payload still say how its text is stored, below.
                    state.engine.upsert_job(job.clone(), assigned);
                }
                let mut hidden: Vec<String> = state
                    .engine
                    .get_job(job_id)
                    .map(|j| j.resolved_secret_values)
                    .unwrap_or_default();
                hidden.push(owner_key.to_string());
                result.output =
                    redact_secret_values(&result.output.replace('\0', "\u{FFFD}"), &hidden);
                result.error_message = result
                    .error_message
                    .as_deref()
                    .map(|m| redact_secret_values(&m.replace('\0', "\u{FFFD}"), &hidden));
                let resource_command = resource_agent_type
                    .and_then(|resource_type| ResourceCommand::of(resource_type, &job));
                state.redact_ai_job_result(&job, resource_command.as_ref(), &mut result);

                match store
                    .submit_job_result(job_id, owner_id, &result, now)
                    .await
                {
                    Ok(Some(parent_exec_id)) => {
                        let _ = state
                            .engine
                            .submit_job_result(job_id, owner_id, Some(owner_key), result, now)
                            .await;
                        if let Some(exec_id) = parent_exec_id {
                            if let Err(err) = state
                                .engine
                                .queue
                                .enqueue(QueuedRunbookJob {
                                    runbook_execution_id: exec_id,
                                    delay: Duration::ZERO,
                                    idempotency_key: Some(format!("runbook-wake-{job_id}")),
                                    enqueued_at: now,
                                })
                                .await
                            {
                                tracing::error!(
                                    job_id = %job_id,
                                    execution_id = %exec_id,
                                    error = %err,
                                    "failed to enqueue runbook wake job after job result"
                                );
                            }
                        }
                        return (StatusCode::OK, Json(json!({ "accepted": true }))).into_response();
                    }
                    Ok(None) => {
                        return (StatusCode::OK, Json(json!({ "accepted": false })))
                            .into_response();
                    }
                    Err(err) => {
                        tracing::error!(
                            job_id = %job_id,
                            owner_id = %owner_id,
                            error = %err,
                            "failed to persist runner job result in PostgreSQL"
                        );
                        return json_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Failed to save job result.",
                        );
                    }
                }
            }
            Ok(None) => {}
            Err(err) => {
                tracing::error!(
                    job_id = %job_id,
                    owner_id = %owner_id,
                    error = %err,
                    "failed to load runner job for result submission from PostgreSQL"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to load job for result submission.",
                );
            }
        }
    }

    if let Some(job) = state.engine.get_job(job_id) {
        // In Node's order: the secrets hidden first (the engine hides them again as it takes the
        // result), then an AI job's credentials masked.
        let hidden: Vec<String> = job
            .resolved_secret_values
            .iter()
            .cloned()
            .chain(std::iter::once(owner_key.to_string()))
            .collect();
        result.output = redact_secret_values(&result.output.replace('\0', "\u{FFFD}"), &hidden);
        result.error_message = result
            .error_message
            .as_deref()
            .map(|m| redact_secret_values(&m.replace('\0', "\u{FFFD}"), &hidden));
        let resource_command =
            resource_agent_type.and_then(|resource_type| ResourceCommand::of(resource_type, &job));
        state.redact_ai_job_result(&job, resource_command.as_ref(), &mut result);
    }
    let accepted = state
        .engine
        .submit_job_result(job_id, owner_id, Some(owner_key), result, now)
        .await
        .unwrap_or(false);
    (StatusCode::OK, Json(json!({ "accepted": accepted }))).into_response()
}

async fn handle_runner_heartbeat(
    State(state): State<Arc<RunbookServerState>>,
    client: ClientAddress,
    headers: HeaderMap,
    raw_body: Bytes,
    is_legacy: bool,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let runner = match authenticate_runner(&state, &client, &headers, &body, is_legacy).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let now = Utc::now();

    // Node's RunnerIngress heartbeat: the release is `agentVersion` when it
    // is a non-empty string, and host information is kept only when it is
    // JSON's object kind (`typeof === "object"`, so an array too); otherwise
    // what was known stays.
    let version = body
        .get("agentVersion")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
        .map(ToOwned::to_owned);
    let host_info = body
        .get("hostInfo")
        .filter(|v| v.is_object() || v.is_array())
        .cloned();
    let takes_code_fixes = body
        .get("takesCodeFixes")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    state.runners.write().entry(runner.id).and_modify(|rec| {
        rec.last_alive = Some(now);
        rec.connection_status = RunnerConnectionStatus::Connected;
        if let Some(ref v) = version {
            rec.version = Some(v.clone());
        }
        if let Some(ref hi) = host_info {
            rec.host_info = hi.clone();
        }
        rec.takes_code_fixes = takes_code_fixes;

        // Global runners may upload bounded diagnostic log lines.
        if rec.is_global_runner {
            if let Some(lines) = body.get("logLines").and_then(Value::as_array) {
                rec.diagnostic_log_lines = lines
                    .iter()
                    .filter_map(Value::as_str)
                    .take(MAX_GLOBAL_RUNNER_LOG_LINES)
                    .map(ToOwned::to_owned)
                    .collect();
            }
        }
    });

    if let Some(ref store) = state.pg_store {
        if let Err(err) = store
            .record_runner_heartbeat(
                runner.id,
                now,
                version.as_deref(),
                host_info.as_ref(),
                takes_code_fixes,
            )
            .await
        {
            tracing::warn!(
                runner_id = %runner.id,
                error = %err,
                "failed to persist runner heartbeat in PostgreSQL"
            );
        }
    }

    state
        .engine
        .record_runner_heartbeat(runner.id, now, RunnerConnectionStatus::Connected);

    // Answered from the Runner as it was authenticated, as Node's
    // getHeartbeatAnswer answers from the authenticated row: a heartbeat
    // changes neither its capabilities nor whether it is global.
    let (caps, is_global) = (runner.capabilities, runner.is_global_runner);
    // Node's getHeartbeatAnswer: a project's Runner is told its
    // capabilities only; a global Runner that it is one, the step types
    // global Runners run, that it never runs AI commands, and its log level
    // while one is raised.
    let answer = if is_global {
        let mut answer = json!({
            "status": "ok",
            "isGlobalRunner": true,
            "globalStepTypes": ["JavaScript"],
            "capabilities": RunnerCapabilitySet {
                can_run_ai_commands: false,
                ..caps
            },
        });
        if let Some(raise) = state.raised_log_level_for_runners(now).await {
            answer["raisedLogLevel"] = raise.answer();
        }
        answer
    } else {
        json!({ "status": "ok", "capabilities": caps })
    };
    (StatusCode::OK, Json(answer)).into_response()
}

/// Every step type a Runner runs (Node's `RUNNER_EXECUTED_STEP_TYPES`).
const RUNNER_EXECUTED_STEP_TYPES: [RunbookStepType; 6] = [
    RunbookStepType::JavaScript,
    RunbookStepType::Bash,
    RunbookStepType::Ssh,
    RunbookStepType::Kubernetes,
    RunbookStepType::Kubectl,
    RunbookStepType::McpProxy,
];

/// `RUNNER_EXECUTED_STEP_TYPES` as a refused claim names them.
const RUNNER_EXECUTED_STEP_TYPE_NAMES: &str =
    "JavaScript, Bash, SSH, Kubernetes, Kubectl, McpProxy";

/// The kinds of work and the step types a claim may be served.
type ClaimFilters = (Vec<RunnerJobOrigin>, Vec<RunbookStepType>);

/// The kinds of work and the step types a claim may be served, as Node's
/// `RunnerIngressAPI.claimNextJob` / `claimGlobalJob` decide them, or
/// `None` when the Runner is to be served nothing.
///
/// The kinds of work come from the Runner's capabilities in OneUptime,
/// never from the claim: revoking one stops that work on the next claim.
/// The Runner may narrow its step types (`stepTypes`), and a claim naming
/// anything else is refused. The Kubernetes agent chart's in-cluster
/// Runner is served kubectl only, whatever it asks for: a shell in that pod
/// would bypass the kubectl tier policy. A global Runner is served the
/// steps global Runners run while it runs runbooks.
fn claim_filters(
    runner: &RegisteredRunner,
    body: &Value,
) -> Result<Option<ClaimFilters>, Response> {
    let caps = runner.capabilities;
    let (origins, step_types) = if runner.is_global_runner {
        let requested = parse_requested_step_types(body.get("stepTypes"))?;
        if !caps.can_run_runbooks {
            return Ok(None);
        }
        let step_types = requested
            .unwrap_or_else(|| vec![RunbookStepType::JavaScript])
            .into_iter()
            .filter(|step_type| step_type.is_global_runner_allowed())
            .collect();
        (vec![RunnerJobOrigin::Runbook], step_types)
    } else {
        let mut origins = Vec::new();
        if caps.can_run_runbooks {
            origins.push(RunnerJobOrigin::Runbook);
        }
        if caps.can_run_ai_commands {
            origins.extend([
                RunnerJobOrigin::AiRemediation,
                RunnerJobOrigin::AiInvestigation,
            ]);
        }
        if origins.is_empty() {
            return Ok(None);
        }
        let mut step_types = parse_requested_step_types(body.get("stepTypes"))?
            .unwrap_or_else(|| RUNNER_EXECUTED_STEP_TYPES.to_vec());
        if runner.is_kubernetes_agent {
            step_types.retain(|step_type| *step_type == RunbookStepType::Kubectl);
        }
        (origins, step_types)
    };
    Ok((!step_types.is_empty()).then_some((origins, step_types)))
}

/// Node's `RunnerIngressAPI.parseRequestedStepTypes`: no list is no
/// narrowing; a list may name only runner step types, each once.
fn parse_requested_step_types(
    raw: Option<&Value>,
) -> Result<Option<Vec<RunbookStepType>>, Response> {
    let items = match raw {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(items)) => items,
        Some(_) => {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "stepTypes must be an array of runner step types.",
            ))
        }
    };
    let mut step_types = Vec::new();
    for item in items {
        let step_type = item
            .as_str()
            .and_then(|_| serde_json::from_value::<RunbookStepType>(item.clone()).ok())
            .filter(|step_type| step_type.is_runner_side())
            .ok_or_else(|| {
                json_error(
                    StatusCode::BAD_REQUEST,
                    &format!(
                        "stepTypes may only name runner step types ({RUNNER_EXECUTED_STEP_TYPE_NAMES}); got {item}."
                    ),
                )
            })?;
        if !step_types.contains(&step_type) {
            step_types.push(step_type);
        }
    }
    Ok(Some(step_types))
}

/// Node's words for a kubectl script step claimed by a Runner that did not
/// say it runs one (`RunnerIngressAPI.KUBECTL_SCRIPT_NEEDS_NEWER_RUNNER`).
pub const KUBECTL_SCRIPT_NEEDS_NEWER_RUNNER: &str = "This kubectl step runs a script, and this Runner is too old to run one, so it was not run. Update the Runner to your server's version (pull its image again and restart it), then run the runbook again.";

/// Node's words for an SSH step that names the machine's host keys, claimed
/// by a Runner that did not say it checks them
/// (`RunnerIngressAPI.SSH_HOST_KEY_NEEDS_NEWER_RUNNER`).
pub const SSH_HOST_KEY_NEEDS_NEWER_RUNNER: &str = "This SSH step checks the machine's host key, and this Runner is too old to check one, so it was not run. Update the Runner to your server's version (pull its image again and restart it), then run the runbook again.";

/// Why a claimed step must not be handed to this Runner, as Node's
/// `RunnerIngress` decides it (`RunnerFeatures`). Only a runbook's own step
/// that takes variables - an SSH or kubectl script step with no runbook
/// credential (`jobUsesRunbookVariables`) - on a Runner that is not the
/// Kubernetes agent's is gated: a kubectl script step needs a Runner that
/// says "kubectl-script"; an SSH step whose Host key field names the
/// machine's keys (what its credential's `hostKeys` are made from) needs one
/// that says "ssh-host-key", since an older Runner would sign in without
/// checking them.
fn needs_newer_runner(
    job: &RunnerJob,
    runner: &RegisteredRunner,
    features: &HashSet<String>,
) -> Option<&'static str> {
    let uses_runbook_credential =
        matches!(job.payload.get("credentialId"), Some(Value::String(id)) if !id.is_empty());
    if runner.is_kubernetes_agent
        || job.origin != RunnerJobOrigin::Runbook
        || uses_runbook_credential
    {
        return None;
    }
    match job.step_type {
        RunbookStepType::Kubernetes if !features.contains("kubectl-script") => {
            Some(KUBECTL_SCRIPT_NEEDS_NEWER_RUNNER)
        }
        RunbookStepType::Ssh
            if !features.contains("ssh-host-key")
                && !js_trim(&js_text_or_empty(job.payload.get("hostKey"))).is_empty() =>
        {
            Some(SSH_HOST_KEY_NEEDS_NEWER_RUNNER)
        }
        _ => None,
    }
}

/// Fails a job that was already claimed (e.g. kill-switch refusal, runner too old,
/// or forbidden credential payload), persisting to PostgreSQL when configured.
async fn fail_claimed_job(
    state: &RunbookServerState,
    job: &RunnerJob,
    owner_id: Uuid,
    owner_key: &str,
    message: String,
    now: DateTime<Utc>,
) {
    let mut result = RunnerJobResult {
        success: false,
        output: String::new(),
        exit_code: None,
        error_message: Some(message),
    };
    // Stored as every AI job's text is, though the server wrote it (Node's submitResult).
    state.redact_ai_job_result(job, None, &mut result);
    if let Some(ref store) = state.pg_store {
        match store
            .submit_job_result(job.job_id, owner_id, &result, now)
            .await
        {
            Ok(Some(Some(exec_id))) => {
                if let Err(err) = state
                    .engine
                    .queue
                    .enqueue(QueuedRunbookJob {
                        runbook_execution_id: exec_id,
                        delay: Duration::ZERO,
                        idempotency_key: Some(format!("runbook-wake-{}", job.job_id)),
                        enqueued_at: now,
                    })
                    .await
                {
                    tracing::error!(
                        job_id = %job.job_id,
                        execution_id = %exec_id,
                        error = %err,
                        "failed to enqueue runbook wake job after failing claimed job"
                    );
                }
            }
            Ok(_) => {}
            Err(err) => {
                tracing::error!(
                    job_id = %job.job_id,
                    owner_id = %owner_id,
                    error = %err,
                    "failed to persist failure result for claimed runner job"
                );
            }
        }
    }
    let _ = state
        .engine
        .submit_job_result(job.job_id, owner_id, Some(owner_key), result, now)
        .await;
}

/// Loads `"RunbookSecret"` values from PostgreSQL into `engine` before resolving secrets
/// for a `Runbook`-origin job on a non-Kubernetes-agent Runner.
async fn hydrate_job_secrets_from_pg(
    state: &RunbookServerState,
    job: &RunnerJob,
    is_global_runner: bool,
    is_kubernetes_agent: bool,
) -> ResolvedJobSecrets {
    if !job.origin.is_ai_origin() && !is_kubernetes_agent && !job.secret_variable_names.is_empty() {
        if let Some(ref store) = state.pg_store {
            if let Ok(secrets) = store
                .load_project_secrets(job.project_id, &job.secret_variable_names, is_global_runner)
                .await
            {
                for (name, val) in secrets {
                    state.engine.set_project_secret(job.project_id, name, val);
                }
            }
        }
    }
    state
        .engine
        .resolve_secrets_for_claim(job, is_kubernetes_agent)
}

/// Reads `waitSeconds` from a `claim-next-job` request body, floored and clamped to
/// `0..=MAX_AGENT_CLAIM_WAIT_SECONDS` (`AgentClaimLongPoll.readWaitSeconds`).
fn read_claim_wait_seconds(body: &Value) -> u64 {
    let Some(raw) = body.get("waitSeconds").and_then(Value::as_f64) else {
        return 0;
    };
    if !raw.is_finite() || raw <= 0.0 {
        return 0;
    }
    (raw.floor() as u64).min(MAX_AGENT_CLAIM_WAIT_SECONDS)
}

/// Builds the empty `claim-next-job` response (`{ "job": null }`, adding `"pollAfterSeconds": 0`
/// after a `waitSeconds` long-poll timeout per `AgentClaimLongPoll.toResponseBody`).
fn empty_claim_response(waited: bool) -> Response {
    if waited {
        (
            StatusCode::OK,
            Json(json!({ "job": null, "pollAfterSeconds": 0 })),
        )
            .into_response()
    } else {
        (StatusCode::OK, Json(json!({ "job": null }))).into_response()
    }
}

/// Returns `true` when an online agent has been silent for at least
/// `AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS` (40s), allowing a restarted instance to take over
/// seamlessly without `previousAgentKey`.
fn is_silent_takeover_allowed(last_alive: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    match last_alive {
        None => true,
        Some(ts) => {
            now.signed_duration_since(ts)
                >= ChronoDuration::seconds(AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS as i64)
        }
    }
}

async fn handle_runner_claim_next_job(
    State(state): State<Arc<RunbookServerState>>,
    client: ClientAddress,
    headers: HeaderMap,
    raw_body: Bytes,
    is_legacy: bool,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let runner = match authenticate_runner(&state, &client, &headers, &body, is_legacy).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };

    let (allowed_origins, allowed_step_types) = match claim_filters(&runner, &body) {
        Ok(Some(filters)) => filters,
        Ok(None) => return empty_claim_response(false),
        Err(refusal) => return refusal,
    };

    let features: HashSet<String> = body
        .get("features")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default();

    let cluster_identifier = body
        .get("clusterIdentifier")
        .and_then(Value::as_str)
        .or(runner.cluster_identifier.as_deref());

    let wait_seconds = read_claim_wait_seconds(&body);
    let waited = wait_seconds > 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_seconds);

    let claimed: Option<(RunnerJob, ResolvedJobSecrets)> = loop {
        let now = Utc::now();
        let attempt: Option<(RunnerJob, ResolvedJobSecrets)> = if let Some(ref store) =
            state.pg_store
        {
            let mut selected = None;
            for _ in 0..8 {
                match store
                    .claim_next_runner_job(
                        runner.id,
                        runner.project_id,
                        runner.is_global_runner,
                        &allowed_origins,
                        &allowed_step_types,
                        cluster_identifier,
                        now,
                    )
                    .await
                {
                    Ok(Some(mut job)) => {
                        let refusal = match state.ai_command_claim_refusal(&job, runner.id).await {
                            Ok(refusal) => refusal,
                            Err(response) => return response,
                        };
                        if let Some(refusal) = refusal {
                            state.engine.upsert_job(job.clone(), Some(runner.id));
                            fail_claimed_job(
                                &state,
                                &job,
                                runner.id,
                                &runner.key,
                                refusal.to_string(),
                                now,
                            )
                            .await;
                            continue;
                        }
                        let resolved = hydrate_job_secrets_from_pg(
                            &state,
                            &job,
                            runner.is_global_runner,
                            runner.is_kubernetes_agent,
                        )
                        .await;
                        job.resolved_secret_values = resolved.secret_values.clone();
                        state.engine.upsert_job(job.clone(), Some(runner.id));
                        selected = Some((job, resolved));
                        break;
                    }
                    Ok(None) => break,
                    Err(err) => {
                        tracing::error!(
                            runner_id = %runner.id,
                            error = %err,
                            "failed to claim next runner job from PostgreSQL"
                        );
                        return json_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Failed to claim next runner job.",
                        );
                    }
                }
            }
            selected
        } else {
            state.engine.claim_next_runner_job(
                runner.id,
                runner.is_global_runner,
                runner.is_kubernetes_agent,
                &allowed_origins,
                &allowed_step_types,
                cluster_identifier,
                now,
            )
        };

        if attempt.is_some() {
            break attempt;
        }
        let now_instant = tokio::time::Instant::now();
        if !waited || now_instant >= deadline {
            break None;
        }
        let sleep_for = (deadline - now_instant).min(CLAIM_LONG_POLL_SLICE);
        tokio::time::sleep(sleep_for).await;
    };

    let Some((job, resolved)) = claimed else {
        return empty_claim_response(waited);
    };

    // Node's `RunnerIngressAPI.claimNextJob`: a job that still names a removed runbook
    // credential (`payload.credentialId`) is failed with what to do, never run.
    if job
        .payload
        .get("credentialId")
        .and_then(Value::as_str)
        .is_some_and(|id| !id.is_empty())
    {
        let refusal = if job.origin.is_ai_origin() {
            REMOVED_CREDENTIAL_COMMAND_REFUSAL
        } else {
            REMOVED_CREDENTIAL_STEP_REFUSAL
        };
        fail_claimed_job(
            &state,
            &job,
            runner.id,
            &runner.key,
            refusal.to_string(),
            Utc::now(),
        )
        .await;
        return (StatusCode::OK, Json(json!({ "job": null }))).into_response();
    }

    if let Some(refusal) = needs_newer_runner(&job, &runner, &features) {
        fail_claimed_job(
            &state,
            &job,
            runner.id,
            &runner.key,
            refusal.to_string(),
            Utc::now(),
        )
        .await;
        return (StatusCode::OK, Json(json!({ "job": null }))).into_response();
    }

    // Resolve `RunbookVariable` references (`{{global.variables.X}}`, `{{local.variables.X}}`,
    // `{{runbookSecrets.X}}`) and build SSH / kubeconfig credentials at claim time (#14102).
    // NEVER for AI-composed commands or in-cluster kubernetes-agent Runners.
    let mut script_to_send = resolved.script;
    let mut payload_to_send = resolved.payload;
    let mut credential_json: Option<Value> = None;
    let mut secret_values = resolved.secret_values;

    if !runner.is_kubernetes_agent
        && !job.origin.is_ai_origin()
        && job_uses_runbook_variables(job.step_type, &job.payload)
    {
        let references = get_runbook_job_variable_references(&job);
        let needs_variable_prep = !references.is_empty()
            || matches!(
                job.step_type,
                RunbookStepType::Ssh | RunbookStepType::Kubernetes
            );
        if needs_variable_prep {
            let names_local = references
                .iter()
                .any(|r| r.scope == RunbookVariableScope::Local);
            let runbook_id = if names_local {
                if let Some(exec_id) = job.runbook_execution_id {
                    let from_pg = if let Some(ref store) = state.pg_store {
                        store
                            .get_execution_runbook_id(exec_id, job.project_id)
                            .await
                            .ok()
                            .flatten()
                    } else {
                        None
                    };
                    from_pg.or_else(|| {
                        state
                            .engine
                            .get_execution_runbook_id(exec_id, job.project_id)
                    })
                } else {
                    None
                }
            } else {
                None
            };

            let mut records = if let Some(ref store) = state.pg_store {
                store
                    .load_runbook_variables(job.project_id, runbook_id, &references)
                    .await
                    .unwrap_or_default()
            } else {
                Vec::new()
            };
            let existing_ids: HashSet<Uuid> = records.iter().map(|r| r.id).collect();
            for mem_rec in state
                .engine
                .get_runbook_variables_for_project(job.project_id)
            {
                if !existing_ids.contains(&mem_rec.id) {
                    records.push(mem_rec);
                }
            }

            let access = if runner.is_global_runner {
                RunbookVariableAccess::GlobalRunner
            } else {
                RunbookVariableAccess::ProjectRunner {
                    runner_id: runner.id,
                }
            };

            let mut job_for_prep = job.clone();
            job_for_prep.script = script_to_send.clone();
            job_for_prep.payload = payload_to_send.clone();

            match prepare_job_variables(&job_for_prep, job.project_id, runbook_id, access, &records)
            {
                PreparedJobVariables::Refused { refusal } => {
                    fail_claimed_job(&state, &job, runner.id, &runner.key, refusal, Utc::now())
                        .await;
                    return (StatusCode::OK, Json(json!({ "job": null }))).into_response();
                }
                PreparedJobVariables::Ready {
                    script,
                    payload,
                    credential,
                    secret_values: var_secrets,
                } => {
                    script_to_send = script;
                    payload_to_send = payload;
                    credential_json = credential;
                    for secret in var_secrets {
                        if !secret.is_empty() && !secret_values.contains(&secret) {
                            secret_values.push(secret);
                        }
                    }
                    state
                        .engine
                        .set_job_resolved_secrets(job.job_id, secret_values.clone());
                }
            }
        }
    }

    // Inject `ExternalMcpServer` credentials for `McpProxy` (Project Runners only).
    if job.step_type == RunbookStepType::McpProxy {
        let refusal = if runner.is_kubernetes_agent {
            Some("An in-cluster Kubernetes agent Runner cannot execute MCP proxy jobs.")
        } else if runner.is_global_runner {
            Some("Global Runners cannot proxy private-network or stdio MCP servers. Select one of your project's own Runners.")
        } else if !features.contains("mcp-proxy") {
            Some(MCP_PROXY_NEEDS_NEWER_RUNNER)
        } else {
            None
        };
        if let Some(refusal) = refusal {
            fail_claimed_job(
                &state,
                &job,
                runner.id,
                &runner.key,
                refusal.to_string(),
                Utc::now(),
            )
            .await;
            return (StatusCode::OK, Json(json!({ "job": null }))).into_response();
        }
        // Node's `prepareMcpProxyClaim`: held to Enable AI except Test connection, the server
        // must be this project's and turned on, and only a private HTTP call signs in.
        match prepare_mcp_proxy_claim(&state, &job).await {
            Ok(Some(cfg)) => {
                if let Some(credential) = cfg.mcp_proxy_credential() {
                    secret_values.extend(
                        cfg.secret_values
                            .iter()
                            .filter(|value| !value.is_empty())
                            .cloned(),
                    );
                    state
                        .engine
                        .set_job_resolved_secrets(job.job_id, secret_values.clone());
                    credential_json = Some(credential);
                }
            }
            Ok(None) => {}
            Err(refusal) => {
                fail_claimed_job(&state, &job, runner.id, &runner.key, refusal, Utc::now()).await;
                return (StatusCode::OK, Json(json!({ "job": null }))).into_response();
            }
        }
    }

    (
        StatusCode::OK,
        Json(json!({
            "job": {
                "jobId": job.job_id,
                "runbookExecutionId": job.runbook_execution_id,
                "origin": job.origin,
                "stepId": job.step_id,
                "stepType": job.step_type,
                "script": script_to_send,
                "payload": payload_to_send,
                "credential": credential_json,
                "inputs": job.inputs,
                "trigger": job.trigger,
                "timeoutInMs": job.timeout_in_ms,
                "leaseExpiresAt": job.lease_expires_at,
                "secretValues": secret_values,
            }
        })),
    )
        .into_response()
}

async fn handle_runner_job_heartbeat(
    State(state): State<Arc<RunbookServerState>>,
    client: ClientAddress,
    Path(job_id_str): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
    is_legacy: bool,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let runner = match authenticate_runner(&state, &client, &headers, &body, is_legacy).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    job_heartbeat_response(&state, &job_id_str, runner.id, RUNNER_JOB_LOST_MESSAGE).await
}

async fn handle_runner_job_result(
    State(state): State<Arc<RunbookServerState>>,
    client: ClientAddress,
    Path(job_id_str): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
    is_legacy: bool,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let runner = match authenticate_runner(&state, &client, &headers, &body, is_legacy).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    job_result_response(&state, &job_id_str, runner.id, &runner.key, None, &body).await
}

async fn handle_runner_disconnect(
    State(state): State<Arc<RunbookServerState>>,
    client: ClientAddress,
    headers: HeaderMap,
    raw_body: Bytes,
    is_legacy: bool,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let runner = match authenticate_runner(&state, &client, &headers, &body, is_legacy).await {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let now = Utc::now();
    state.runners.write().entry(runner.id).and_modify(|rec| {
        rec.connection_status = RunnerConnectionStatus::Disconnected;
    });
    if let Some(ref store) = state.pg_store {
        if let Err(err) = store.mark_runner_disconnected(runner.id, now).await {
            tracing::warn!(
                runner_id = %runner.id,
                error = %err,
                "failed to persist runner disconnect in PostgreSQL"
            );
        }
    }
    state
        .engine
        .record_runner_heartbeat(runner.id, now, RunnerConnectionStatus::Disconnected);
    (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response()
}

async fn handle_register_kubernetes_agent(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let project_id = match state.resolve_telemetry_ingest_project(&headers).await {
        Ok(project_id) => project_id,
        Err(refusal) => return refusal,
    };
    let Some(cluster_name) = body
        .get("clusterName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error(StatusCode::BAD_REQUEST, "clusterName is required.");
    };
    let prev_key = body
        .get("previousRunnerKey")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty());
    let version = body
        .get("agentVersion")
        .and_then(Value::as_str)
        .filter(|version| !version.is_empty())
        .map(ToOwned::to_owned);

    // Check if superseded by a live Kubernetes AI Agent for the same cluster.
    let mut superseded = state.k8s_ai_agents.read().values().any(|a| {
        a.project_id == project_id
            && a.cluster_identifier == cluster_name
            && a.connection_status == RunnerConnectionStatus::Connected
    });
    if !superseded {
        if let Some(ref store) = state.pg_store {
            match store
                .find_kubernetes_ai_agent_by_cluster(project_id, cluster_name)
                .await
            {
                Ok(Some(pg_agent)) => {
                    superseded = pg_agent.connection_status == RunnerConnectionStatus::Connected;
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::error!(
                        project_id = %project_id,
                        cluster = %cluster_name,
                        error = %err,
                        "failed to check Kubernetes AI agent supersession in PostgreSQL"
                    );
                    return json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to verify cluster agent registration state.",
                    );
                }
            }
        }
    }
    if superseded {
        return json_error_with_retry_after(
            StatusCode::FORBIDDEN,
            json!({
                "message": "This cluster is managed by an online Kubernetes AI agent.",
                "reason": "superseded_by_ai_agent",
                "retryAfterSeconds": REGISTRATION_REFUSAL_RETRY_AFTER_SECS,
            }),
            REGISTRATION_REFUSAL_RETRY_AFTER_SECS,
        );
    }

    // Check for an existing live kubernetes-agent Runner for this cluster (PostgreSQL-first).
    let now = Utc::now();
    let mut existing = if let Some(ref store) = state.pg_store {
        match store
            .find_kubernetes_agent_runner(project_id, cluster_name)
            .await
        {
            Ok(found) => found,
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    cluster = %cluster_name,
                    error = %err,
                    "failed to query existing kubernetes-agent Runner in PostgreSQL"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to load kubernetes-agent Runner registration.",
                );
            }
        }
    } else {
        None
    };
    if existing.is_none() {
        existing = state
            .runners
            .read()
            .values()
            .find(|r| {
                r.project_id == Some(project_id)
                    && r.is_kubernetes_agent
                    && r.cluster_identifier.as_deref() == Some(cluster_name)
            })
            .cloned();
    }

    if let Some(mut ex) = existing {
        let continuity_ok = prev_key.is_some_and(|pk| timing_safe_equal(pk, &ex.key));
        let silent_takeover = is_silent_takeover_allowed(ex.last_alive, now);
        if ex.connection_status == RunnerConnectionStatus::Connected
            && !continuity_ok
            && !silent_takeover
        {
            return json_error_with_retry_after(
                StatusCode::FORBIDDEN,
                json!({
                    "message": "A previous kubernetes-agent Runner instance for this cluster is still online.",
                    "reason": "previous_instance_online",
                    "retryAfterSeconds": REGISTRATION_REFUSAL_RETRY_AFTER_SECS,
                }),
                REGISTRATION_REFUSAL_RETRY_AFTER_SECS,
            );
        }
        let new_key = generate_webhook_secret_key();
        ex.key = new_key.clone();
        if version.is_some() {
            ex.version = version;
        }
        ex.connection_status = RunnerConnectionStatus::Connected;
        ex.last_alive = Some(now);
        if let Some(ref store) = state.pg_store {
            if let Err(err) = store.upsert_runner(&ex).await {
                tracing::error!(
                    runner_id = %ex.id,
                    project_id = %project_id,
                    cluster = %cluster_name,
                    error = %err,
                    "failed to persist rotated kubernetes-agent Runner key in PostgreSQL"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to save kubernetes-agent Runner registration.",
                );
            }
        }
        state.upsert_runner(ex.clone());
        return kubernetes_agent_runner_identity(ex.id, &new_key, cluster_name, "already_bound");
    }

    // It gives OneUptime AI kubectl access to its cluster, and never runs
    // runbooks or code fixes (Node's KubernetesClusterAiAccessService).
    let runner_id = Uuid::new_v4();
    let runner_key = generate_webhook_secret_key();
    let created = RegisteredRunner {
        id: runner_id,
        project_id: Some(project_id),
        key: runner_key.clone(),
        is_global_runner: false,
        is_kubernetes_agent: true,
        cluster_identifier: Some(cluster_name.to_string()),
        capabilities: RunnerCapabilitySet {
            can_run_runbooks: false,
            can_run_code_fix_tasks: false,
            can_run_ai_commands: true,
        },
        version,
        host_info: Value::Object(Map::new()),
        takes_code_fixes: false,
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(now),
        diagnostic_log_lines: Vec::new(),
    };
    if let Some(ref store) = state.pg_store {
        if let Err(err) = store.upsert_runner(&created).await {
            tracing::error!(
                runner_id = %runner_id,
                project_id = %project_id,
                cluster = %cluster_name,
                error = %err,
                "failed to persist new kubernetes-agent Runner in PostgreSQL"
            );
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to save kubernetes-agent Runner registration.",
            );
        }
    }
    state.upsert_runner(created);
    state
        .engine
        .record_runner_heartbeat(runner_id, now, RunnerConnectionStatus::Connected);
    kubernetes_agent_runner_identity(runner_id, &runner_key, cluster_name, "first_bind")
}

/// What Node's `registerKubernetesAgentRunner` answers: the Runner's
/// identity, its cluster's binding, and the capabilities it is told. The
/// port keeps no cluster rows, so the cluster is known by its name and the
/// in-cluster Runner is bound to it by that name: on its first registration
/// (`first_bind`) and on every re-key after (`already_bound`).
fn kubernetes_agent_runner_identity(
    runner_id: Uuid,
    runner_key: &str,
    cluster_name: &str,
    binding_state: &str,
) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "runnerId": runner_id,
            "runnerKey": runner_key,
            "clusterId": cluster_name,
            "isBoundToCluster": true,
            "bindingState": binding_state,
            "capabilities": {
                "canRunRunbooks": false,
                "canRunCodeFixTasks": false,
                "canRunAiCommands": true,
            },
        })),
    )
        .into_response()
}

// ============================================================================
// Kubernetes AI Agent Ingress (`/kubernetes-ai-agent-ingest/*`)
// ============================================================================

const K8S_AI_AGENT_INVALID_KEY_MESSAGE: &str = "This Kubernetes AI agent's id or key is not valid (the agent may have been reset or registered again). Register again.";
const RESOURCE_AI_AGENT_INVALID_KEY_MESSAGE: &str = "This resource AI agent's id or key is not valid (the agent may have been reset or registered again). Register again.";

async fn authenticate_k8s_ai_agent(
    state: &RunbookServerState,
    headers: &HeaderMap,
    body: &Value,
) -> Result<(RegisteredKubernetesAiAgent, String), Response> {
    let (id, key) = parse_ai_agent_credentials(headers, body, K8S_AI_AGENT_INVALID_KEY_MESSAGE)?;
    let agent = state
        .load_k8s_ai_agent(id)
        .await
        .filter(|a| PgRunbookStore::verify_agent_key(&key, &a.key))
        .ok_or_else(|| json_error(StatusCode::UNAUTHORIZED, K8S_AI_AGENT_INVALID_KEY_MESSAGE))?;
    Ok((agent, key))
}

/// A registration refused for a reason the agent must fix (Node's
/// `ResourceAiAgentRegistrationRefusedException`): a 403 with the reason, and no time to try again.
fn registration_refused(reason: &str, message: &str) -> Response {
    (
        StatusCode::FORBIDDEN,
        Json(json!({ "message": message, "reason": reason })),
    )
        .into_response()
}

/// Longest cluster name a Kubernetes AI agent may register with (Node's
/// `MAX_KUBERNETES_AI_AGENT_CLUSTER_NAME_LENGTH`, `ColumnLength.ShortText`).
const MAX_K8S_AI_AGENT_CLUSTER_NAME_LENGTH: usize = 100;

/// Node's `KubernetesAiAgentService.getValidClusterName`: the trimmed name,
/// or a 403 `cluster_name_invalid` refusal saying what to set on the chart.
/// Nothing about it clears on its own, so it names no time to try again.
fn valid_k8s_ai_agent_cluster_name(body: &Value) -> Result<&str, Response> {
    let refusal = |message: String| {
        (
            StatusCode::FORBIDDEN,
            Json(json!({ "message": message, "reason": "cluster_name_invalid" })),
        )
            .into_response()
    };
    let cluster_name = body
        .get("clusterName")
        .and_then(Value::as_str)
        .map_or("", str::trim);
    if cluster_name.is_empty() {
        return Err(refusal(
            "The Kubernetes AI agent did not send a cluster name. Set clusterName on the kubernetes-agent chart.".to_string(),
        ));
    }
    // A JavaScript string's length: UTF-16 code units.
    let length = cluster_name.encode_utf16().count();
    if length > MAX_K8S_AI_AGENT_CLUSTER_NAME_LENGTH {
        return Err(refusal(format!(
            "The cluster name is {length} characters long; the limit is {MAX_K8S_AI_AGENT_CLUSTER_NAME_LENGTH}. Set a shorter clusterName on the kubernetes-agent chart."
        )));
    }
    Ok(cluster_name)
}

/// Whether a Runner is online now (`KubernetesClusterAiAccessService.isRunnerOnline`): it
/// heartbeated within the alive window and has not signed off since.
fn is_runner_online(
    last_alive: Option<DateTime<Utc>>,
    status: RunnerConnectionStatus,
    now: DateTime<Utc>,
) -> bool {
    let heard_lately = last_alive.is_some_and(|at| {
        now.signed_duration_since(at) < ChronoDuration::seconds(RUNNER_ALIVE_WINDOW_SECONDS)
    });
    heard_lately && status != RunnerConnectionStatus::Disconnected
}

/// Refuses a Kubernetes AI agent's registration while its cluster's previous in-cluster Runner -
/// the kubernetes-agent chart's ai-runner, which this agent replaces - is online
/// (`KubernetesAiAgentService.assertLegacyRunnerIsNotOnline`): during a helm upgrade the old pod
/// stops within seconds of the new one starting, so the agent is only asked to wait, and an
/// ingestion key alone never takes a cluster away from a Runner that is still working. A lookup
/// that fails refuses too: the agent retries.
async fn assert_legacy_runner_is_not_online(
    store: &PgRunbookStore,
    project_id: Uuid,
    cluster_name: &str,
) -> Result<(), Response> {
    let runner = store
        .find_kubernetes_agent_runner(project_id, cluster_name)
        .await
        .map_err(|err| {
            tracing::error!(
                project_id = %project_id,
                cluster = %cluster_name,
                error = %err,
                "failed to look up the previous in-cluster Runner of a Kubernetes AI agent's cluster"
            );
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Failed to load Kubernetes AI agent registration.",
            )
        })?;
    let Some(runner) = runner else {
        return Ok(());
    };
    if !is_runner_online(runner.last_alive, runner.connection_status, Utc::now()) {
        return Ok(());
    }
    tracing::info!(
        project_id = %project_id,
        cluster = %cluster_name,
        runner_id = %runner.id,
        "asked a Kubernetes AI agent to wait: its cluster's previous in-cluster Runner is still online"
    );
    Err(json_error_with_retry_after(
        StatusCode::FORBIDDEN,
        json!({
            "message": format!(
                "The previous in-cluster Runner of cluster \"{cluster_name}\" is still online. This is normal for a few seconds during a helm upgrade, and the agent retries on its own. If it lasts, remove the old ai-runner pod."
            ),
            "reason": "legacy_runner_online",
            "retryAfterSeconds": LEGACY_RUNNER_ONLINE_RETRY_AFTER_SECS,
        }),
        LEGACY_RUNNER_ONLINE_RETRY_AFTER_SECS,
    ))
}

/// Refuses a new agent row of `table` once the project holds [`MAX_AI_AGENTS_PER_PROJECT`] of
/// them, or [`MAX_NEW_AI_AGENTS_PER_PROJECT_PER_HOUR`] were made in the last hour
/// (`assertAgentMayBeCreated`): a 403 that says which, `agent_cap_reached`. At its cap, a
/// project's resource AI agents not heard from in [`RESOURCE_AI_AGENT_RECLAIM_AFTER_DAYS`] make
/// room first; removing them is best-effort.
async fn assert_agent_may_be_created(
    store: &PgRunbookStore,
    table: AiAgentTable,
    project_id: Uuid,
    named: &str,
) -> Result<(), Response> {
    let failed = |err: PgRunbookStoreError| {
        tracing::error!(
            project_id = %project_id,
            agent = %named,
            error = %err,
            "failed to count a project's AI agents before registering a new one"
        );
        json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to save AI agent registration.",
        )
    };
    let hour_ago = Utc::now() - ChronoDuration::hours(1);
    let (mut total, mut last_hour) = store
        .count_ai_agents(table, project_id, hour_ago)
        .await
        .map_err(failed)?;
    if table == AiAgentTable::Resource && total >= MAX_AI_AGENTS_PER_PROJECT {
        let silent_since = Utc::now() - ChronoDuration::days(RESOURCE_AI_AGENT_RECLAIM_AFTER_DAYS);
        match store
            .reclaim_resource_ai_agents_silent_since(project_id, silent_since)
            .await
        {
            Ok(0) => {}
            Ok(removed) => {
                tracing::info!(
                    project_id = %project_id,
                    removed,
                    "removed resource AI agents not heard from in {RESOURCE_AI_AGENT_RECLAIM_AFTER_DAYS} days, to make room for a new one"
                );
                (total, last_hour) = store
                    .count_ai_agents(table, project_id, hour_ago)
                    .await
                    .map_err(failed)?;
            }
            Err(err) => tracing::error!(
                project_id = %project_id,
                error = %err,
                "could not remove the long-offline resource AI agents of a project"
            ),
        }
    }
    let (kind, room) = match table {
        AiAgentTable::Kubernetes => (
            "Kubernetes AI agents",
            "Delete the clusters you no longer use under Kubernetes; the agent then connects on its next retry.".to_string(),
        ),
        AiAgentTable::Resource => (
            "resource AI agents",
            format!("An agent not heard from in {RESOURCE_AI_AGENT_RECLAIM_AFTER_DAYS} days makes room for a new one; to make room now, delete the resources you no longer use in OneUptime. The agent connects on its next retry."),
        ),
    };
    let refused = |message: String| {
        tracing::warn!(project_id = %project_id, agent = %named, "refused to create an AI agent: {message}");
        (
            StatusCode::FORBIDDEN,
            Json(json!({ "message": message, "reason": "agent_cap_reached" })),
        )
            .into_response()
    };
    if total >= MAX_AI_AGENTS_PER_PROJECT {
        return Err(refused(format!(
            "This project already has {total} {kind}, which is its limit ({MAX_AI_AGENTS_PER_PROJECT}). {room}"
        )));
    }
    if last_hour >= MAX_NEW_AI_AGENTS_PER_PROJECT_PER_HOUR {
        return Err(refused(format!(
            "{last_hour} {kind} connected to this project in the last hour, which is its limit ({MAX_NEW_AI_AGENTS_PER_PROJECT_PER_HOUR}). The agent connects on a later retry."
        )));
    }
    Ok(())
}

async fn handle_k8s_ai_register(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (project_id, _cloud_auth) = match state
        .resolve_registration_auth(&headers, RegistrationSurface::KubernetesAiAgent)
        .await
    {
        Ok(auth) => auth,
        Err(refusal) => return refusal,
    };
    let cluster_name = match valid_k8s_ai_agent_cluster_name(&body) {
        Ok(cluster_name) => cluster_name,
        Err(refusal) => return refusal,
    };
    let prev_key = body
        .get("previousAgentKey")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty());
    let version = body
        .get("agentVersion")
        .and_then(Value::as_str)
        .filter(|version| !version.is_empty())
        .map(ToOwned::to_owned);
    let now = Utc::now();

    if let Some(ref store) = state.pg_store {
        if let Err(refusal) =
            assert_legacy_runner_is_not_online(store, project_id, cluster_name).await
        {
            return refusal;
        }
    }

    // PostgreSQL-first read so restarts/other replicas always observe authoritative liveness (#14471).
    let mut existing = if let Some(ref store) = state.pg_store {
        match store
            .find_kubernetes_ai_agent_by_cluster(project_id, cluster_name)
            .await
        {
            Ok(found) => found,
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    cluster = %cluster_name,
                    error = %err,
                    "failed to query existing Kubernetes AI agent in PostgreSQL"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to load Kubernetes AI agent registration.",
                );
            }
        }
    } else {
        None
    };
    if existing.is_none() {
        existing = state
            .k8s_ai_agents
            .read()
            .values()
            .find(|a| a.project_id == project_id && a.cluster_identifier == cluster_name)
            .cloned();
    }

    // Node's KubernetesAiAgentService.register: the cluster's agent is
    // re-keyed in place, so the key it held stops letting anyone in; while
    // it is online only a registration presenting that key is admitted,
    // unless the previous instance has been silent for >= 40 seconds.
    if let Some(mut ex) = existing {
        let continuity = prev_key.is_some_and(|pk| PgRunbookStore::verify_agent_key(pk, &ex.key));
        let silent_takeover = is_silent_takeover_allowed(ex.last_alive, now);
        if ex.connection_status == RunnerConnectionStatus::Connected
            && !continuity
            && !silent_takeover
        {
            return json_error_with_retry_after(
                StatusCode::FORBIDDEN,
                json!({
                    "message": format!(
                        "Another Kubernetes AI agent for cluster \"{cluster_name}\" is online. If it is the pod this one replaces, this agent takes its place as soon as it signs off, or once it has sent nothing for {AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS} seconds (a pod that was deleted with --force, OOM-killed or lost with its node); the agent retries on its own. If it lasts, make sure only one kubernetes-agent release uses clusterName \"{cluster_name}\"."
                    ),
                    "reason": "previous_instance_online",
                    "retryAfterSeconds": REGISTRATION_REFUSAL_RETRY_AFTER_SECS,
                }),
                REGISTRATION_REFUSAL_RETRY_AFTER_SECS,
            );
        }
        let agent_key = generate_webhook_secret_key();
        ex.key = sha256_hex(&agent_key);
        ex.connection_status = RunnerConnectionStatus::Connected;
        ex.last_alive = Some(now);
        if version.is_some() {
            ex.version = version;
        }
        let cluster_id = if let Some(ref store) = state.pg_store {
            match store.upsert_kubernetes_ai_agent(&ex, &agent_key).await {
                Ok(cid) => cid,
                Err(err) => {
                    tracing::error!(
                        agent_id = %ex.id,
                        project_id = %project_id,
                        cluster = %cluster_name,
                        error = %err,
                        "failed to persist rotated Kubernetes AI agent key in PostgreSQL"
                    );
                    return json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to save Kubernetes AI agent registration.",
                    );
                }
            }
        } else {
            deterministic_cluster_uuid(project_id, cluster_name)
        };
        state.upsert_kubernetes_ai_agent(ex.clone());
        return k8s_ai_agent_identity(ex.id, &agent_key, cluster_id);
    }

    if let Some(ref store) = state.pg_store {
        let named = format!("cluster \"{cluster_name}\"");
        if let Err(refusal) =
            assert_agent_may_be_created(store, AiAgentTable::Kubernetes, project_id, &named).await
        {
            return refusal;
        }
    }
    let agent_id = Uuid::new_v4();
    let agent_key = generate_webhook_secret_key();
    let created = RegisteredKubernetesAiAgent {
        id: agent_id,
        project_id,
        cluster_identifier: cluster_name.to_string(),
        key: sha256_hex(&agent_key),
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(now),
        version,
    };
    let cluster_id = if let Some(ref store) = state.pg_store {
        match store.upsert_kubernetes_ai_agent(&created, &agent_key).await {
            Ok(cid) => cid,
            Err(err) => {
                tracing::error!(
                    agent_id = %agent_id,
                    project_id = %project_id,
                    cluster = %cluster_name,
                    error = %err,
                    "failed to persist new Kubernetes AI agent in PostgreSQL"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to save Kubernetes AI agent registration.",
                );
            }
        }
    } else {
        deterministic_cluster_uuid(project_id, cluster_name)
    };
    state.upsert_kubernetes_ai_agent(created);
    k8s_ai_agent_identity(agent_id, &agent_key, cluster_id)
}

fn k8s_ai_agent_identity(agent_id: Uuid, agent_key: &str, cluster_id: Uuid) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "agentId": agent_id,
            "agentKey": agent_key,
            "clusterId": cluster_id,
        })),
    )
        .into_response()
}

async fn handle_k8s_ai_heartbeat(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, _) = match authenticate_k8s_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let now = Utc::now();
    state
        .k8s_ai_agents
        .write()
        .entry(agent.id)
        .and_modify(|slot| {
            slot.last_alive = Some(now);
            slot.connection_status = RunnerConnectionStatus::Connected;
        });
    if let Some(ref store) = state.pg_store {
        if let Err(err) = store.heartbeat_kubernetes_ai_agent(agent.id, now).await {
            tracing::warn!(
                agent_id = %agent.id,
                error = %err,
                "failed to persist Kubernetes AI agent heartbeat in PostgreSQL"
            );
        }
    }
    (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response()
}

async fn handle_k8s_ai_claim_next_job(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, agent_key) = match authenticate_k8s_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let wait_seconds = read_claim_wait_seconds(&body);
    let waited = wait_seconds > 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_seconds);

    let job = loop {
        let now = Utc::now();
        let attempt = if let Some(ref store) = state.pg_store {
            let mut selected = None;
            for _ in 0..8 {
                match store
                    .claim_next_dedicated_ai_agent_job(
                        agent.id,
                        agent.project_id,
                        true,
                        &agent.cluster_identifier,
                        now,
                    )
                    .await
                {
                    Ok(Some(job)) => {
                        state.engine.upsert_job(job.clone(), Some(agent.id));
                        let refusal = match state.ai_command_claim_refusal(&job, agent.id).await {
                            Ok(refusal) => refusal,
                            Err(response) => return response,
                        };
                        if let Some(refusal) = refusal {
                            fail_claimed_job(
                                &state,
                                &job,
                                agent.id,
                                &agent_key,
                                refusal.to_string(),
                                now,
                            )
                            .await;
                            continue;
                        }
                        selected = Some(job);
                        break;
                    }
                    Ok(None) => break,
                    Err(err) => {
                        tracing::error!(
                            agent_id = %agent.id,
                            error = %err,
                            "failed to claim next Kubernetes AI agent job from PostgreSQL"
                        );
                        return json_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Failed to claim next Kubernetes AI agent job.",
                        );
                    }
                }
            }
            selected
        } else {
            state.engine.claim_next_dedicated_ai_agent_job(
                agent.id,
                true,
                &agent.cluster_identifier,
                now,
            )
        };
        if attempt.is_some() {
            break attempt;
        }
        let now_instant = tokio::time::Instant::now();
        if !waited || now_instant >= deadline {
            break None;
        }
        let sleep_for = (deadline - now_instant).min(CLAIM_LONG_POLL_SLICE);
        tokio::time::sleep(sleep_for).await;
    };
    let Some(job) = job else {
        return empty_claim_response(waited);
    };

    (
        StatusCode::OK,
        Json(json!({
            "job": {
                "jobId": job.job_id,
                "origin": job.origin,
                "stepId": job.step_id,
                "stepType": job.step_type,
                "timeoutInMs": job.timeout_in_ms,
                "leaseExpiresAt": job.lease_expires_at,
                "payload": job.payload,
            }
        })),
    )
        .into_response()
}

async fn handle_k8s_ai_job_heartbeat(
    State(state): State<Arc<RunbookServerState>>,
    Path(job_id_str): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, _) = match authenticate_k8s_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    job_heartbeat_response(&state, &job_id_str, agent.id, AI_AGENT_JOB_LOST_MESSAGE).await
}

async fn handle_k8s_ai_job_result(
    State(state): State<Arc<RunbookServerState>>,
    Path(job_id_str): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, agent_key) = match authenticate_k8s_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    job_result_response(&state, &job_id_str, agent.id, &agent_key, None, &body).await
}

async fn handle_k8s_ai_disconnect(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, _) = match authenticate_k8s_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    state
        .k8s_ai_agents
        .write()
        .entry(agent.id)
        .and_modify(|slot| {
            slot.connection_status = RunnerConnectionStatus::Disconnected;
        });
    if let Some(ref store) = state.pg_store {
        if let Err(err) = store.disconnect_kubernetes_ai_agent(agent.id).await {
            tracing::warn!(
                agent_id = %agent.id,
                error = %err,
                "failed to persist Kubernetes AI agent disconnect in PostgreSQL"
            );
        }
    }
    (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response()
}

// ============================================================================
// Resource AI Agent Ingress (`/resource-ai-agent-ingest/*`)
// ============================================================================

async fn authenticate_resource_ai_agent(
    state: &RunbookServerState,
    headers: &HeaderMap,
    body: &Value,
) -> Result<(RegisteredResourceAiAgent, String), Response> {
    let (id, key) =
        parse_ai_agent_credentials(headers, body, RESOURCE_AI_AGENT_INVALID_KEY_MESSAGE)?;
    let agent = state
        .load_resource_ai_agent(id)
        .await
        .filter(|a| PgRunbookStore::verify_agent_key(&key, &a.key))
        .ok_or_else(|| {
            json_error(
                StatusCode::UNAUTHORIZED,
                RESOURCE_AI_AGENT_INVALID_KEY_MESSAGE,
            )
        })?;
    Ok((agent, key))
}

async fn handle_host_ai_register(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    register_resource_ai_agent_inner(state, headers, raw_body, Some("Host")).await
}

async fn handle_resource_ai_register(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    register_resource_ai_agent_inner(state, headers, raw_body, None).await
}

/// Why a Database Agent given a database's id is refused one that is not its project's
/// (`resolveDatabaseServerId`).
fn unknown_database_server(pinned: &str) -> String {
    let shown: String = pinned.chars().take(64).collect();
    format!("DATABASE_SERVER_ID \"{shown}\" is not a database in this project. Copy the id from the database's page in OneUptime, or unset DATABASE_SERVER_ID to register the database by its endpoint.")
}

/// The row of the resource a registering agent serves (Node's `resolveResource`): the one whose
/// id it was given, or the one its identity names; none while OneUptime has not seen it - the
/// agent is tied to it at a heartbeat once it has ([`PgRunbookStore::tie_agent_to_resource`]).
async fn resource_row_of_agent(
    store: &PgRunbookStore,
    project_id: Uuid,
    resource_type: &str,
    resource_identifier: &str,
    explicit: Option<Uuid>,
) -> Result<Option<Uuid>, Response> {
    let failed = |error: PgRunbookStoreError| {
        tracing::error!(
            project_id = %project_id,
            resource_type = %resource_type,
            error = %error,
            "could not look up the resource an AI agent registers for"
        );
        json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to load the resource this AI agent serves.",
        )
    };
    if resource_type == DATABASE_SERVER_RESOURCE_TYPE {
        let pinned = explicit.or_else(|| Uuid::parse_str(resource_identifier).ok());
        if let Some(pinned) = pinned.map(|id| id.to_string()) {
            return match store
                .find_agent_resource(project_id, resource_type, &pinned)
                .await
            {
                Ok(Some(found)) => Ok(Some(found)),
                Ok(None) => Err((
                    StatusCode::FORBIDDEN,
                    Json(json!({
                        "message": unknown_database_server(&pinned),
                        "reason": "resource_not_found",
                    })),
                )
                    .into_response()),
                Err(error) => Err(failed(error)),
            };
        }
    }
    if explicit.is_some() {
        return Ok(explicit);
    }
    store
        .find_agent_resource(project_id, resource_type, resource_identifier)
        .await
        .map_err(failed)
}

async fn register_resource_ai_agent_inner(
    state: Arc<RunbookServerState>,
    headers: HeaderMap,
    raw_body: Bytes,
    default_resource_type: Option<&str>,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (project_id, cloud_auth) = match state
        .resolve_registration_auth(&headers, RegistrationSurface::ResourceAiAgent)
        .await
    {
        Ok(auth) => auth,
        Err(refusal) => return refusal,
    };

    // The kind of resource, as Node's getValidResourceType read it: an enum value in any case or
    // an agent alias, stored as the enum value; anything else is refused.
    let named_type = body
        .get("resourceType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|raw| !raw.is_empty());
    // The host AI agent's own route serves hosts when the agent names no kind.
    let parsed_type = match named_type {
        Some(raw) => AiResourceType::parse(raw),
        None => default_resource_type.and_then(AiResourceType::parse),
    };
    let Some(parsed_type) = parsed_type else {
        let aliases: Vec<&str> = AiResourceType::ALL
            .iter()
            .map(|known| known.info().agent_alias)
            .collect();
        return registration_refused(
            "resource_type_invalid",
            &format!(
                "The agent did not say which kind of resource it serves{}. Set ONEUPTIME_AI_AGENT_RESOURCE_TYPE on the agent to one of: {}.",
                named_type.map_or_else(String::new, |raw| format!(
                    " (\"{}\" is not one OneUptime knows)",
                    ou_resource_policy::core::utf16_prefix(raw, 64)
                )),
                aliases.join(", ")
            ),
        );
    };
    // A Cloud AI agent's key connects a Cloud AI agent, and nothing else.
    if cloud_auth.is_some() && !parsed_type.is_cloud() {
        return registration_refused(
            "resource_type_invalid",
            &format!(
                "This key was made for a cloud account's Cloud AI agent, and connects no {}'s agent. Set ONEUPTIME_AI_AGENT_RESOURCE_TYPE to the cloud of the account it was made for, or give the agent the telemetry ingestion key its collector uses.",
                parsed_type.info().sentence_name
            ),
        );
    }
    let resource_type = parsed_type.info().wire_name;

    let resource_identifier_owned: String = match body
        .get("resourceIdentifier")
        .or_else(|| body.get("hostIdentifier"))
        .or_else(|| body.get("hostName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(ident) => ident.to_string(),
        None => match cloud_auth.as_ref() {
            Some(ca) => ca.account_id.clone(),
            None => {
                return json_error(StatusCode::BAD_REQUEST, "resourceIdentifier is required.");
            }
        },
    };
    let resource_identifier = resource_identifier_owned.as_str();
    let resource_name = body
        .get("resourceName")
        .or_else(|| body.get("hostName"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(resource_identifier)
        .to_string();

    // Determine explicit resource UUID (CloudAccount key binds to its own cloudAccountId).
    let body_resource_id = body
        .get("resourceId")
        .and_then(Value::as_str)
        .and_then(|s| Uuid::parse_str(s.trim()).ok());
    let explicit_resource_id = if let Some(ref ca) = cloud_auth {
        if let Some(req_rid) = body_resource_id {
            if req_rid != ca.cloud_account_id {
                return json_error(
                    StatusCode::FORBIDDEN,
                    "This Cloud AI agent key only registers its own cloud account.",
                );
            }
        }
        Some(ca.cloud_account_id)
    } else {
        body_resource_id
    };

    // The row of the resource the agent names, so its page shows it and what it may serve is
    // known: a database an agent was given by its id must be the project's.
    let explicit_resource_id = if cloud_auth.is_some() {
        explicit_resource_id
    } else if let Some(ref store) = state.pg_store {
        match resource_row_of_agent(
            store,
            project_id,
            resource_type,
            resource_identifier,
            explicit_resource_id,
        )
        .await
        {
            Ok(found) => found,
            Err(refusal) => return refusal,
        }
    } else {
        explicit_resource_id
    };

    let prev_key = body
        .get("previousAgentKey")
        .and_then(Value::as_str)
        .filter(|key| !key.is_empty());
    let version = body
        .get("agentVersion")
        .and_then(Value::as_str)
        .filter(|version| !version.is_empty())
        .map(ToOwned::to_owned);
    let now = Utc::now();

    // Node's ResourceAiAgentService.register: one agent per resource,
    // re-keyed in place, so the key it held stops letting anyone in;
    // PostgreSQL-first read + 40s silent reconnect takeover (#14471).
    let mut existing = if let Some(ref store) = state.pg_store {
        match store
            .find_resource_ai_agent(
                project_id,
                resource_type,
                resource_identifier,
                explicit_resource_id,
            )
            .await
        {
            Ok(found) => found,
            Err(err) => {
                tracing::error!(
                    project_id = %project_id,
                    resource_type = %resource_type,
                    resource_identifier = %resource_identifier,
                    error = %err,
                    "failed to query existing Resource AI agent in PostgreSQL"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to load Resource AI agent registration.",
                );
            }
        }
    } else {
        None
    };
    if existing.is_none() {
        existing = state
            .resource_ai_agents
            .read()
            .values()
            .find(|a| {
                a.project_id == project_id
                    && a.resource_type == resource_type
                    && a.resource_identifier == resource_identifier
            })
            .cloned();
    }
    if let Some(mut ex) = existing {
        let continuity = prev_key.is_some_and(|pk| PgRunbookStore::verify_agent_key(pk, &ex.key));
        let silent_takeover = is_silent_takeover_allowed(ex.last_alive, now);
        if ex.connection_status == RunnerConnectionStatus::Connected
            && !continuity
            && !silent_takeover
        {
            return json_error_with_retry_after(
                StatusCode::FORBIDDEN,
                json!({
                    "message": format!(
                        "Another resource AI agent for the {resource_type} \"{resource_identifier}\" is online. If it is the one this agent replaces, this agent takes its place as soon as it signs off, or once it has sent nothing for {AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS} seconds (a container that was removed with rm -f, killed or crashed); the agent retries on its own. If it lasts, make sure only one resource AI agent is installed for \"{resource_identifier}\"."
                    ),
                    "reason": "previous_instance_online",
                    "retryAfterSeconds": REGISTRATION_REFUSAL_RETRY_AFTER_SECS,
                }),
                REGISTRATION_REFUSAL_RETRY_AFTER_SECS,
            );
        }
        let agent_key = generate_webhook_secret_key();
        ex.key = sha256_hex(&agent_key);
        ex.resource_identifier = resource_identifier.to_string();
        ex.resource_name = resource_name.clone();
        ex.connection_status = RunnerConnectionStatus::Connected;
        ex.last_alive = Some(now);
        if version.is_some() {
            ex.version = version;
        }
        let resource_id = if let Some(ref store) = state.pg_store {
            match store
                .upsert_resource_ai_agent(&ex, &agent_key, explicit_resource_id)
                .await
            {
                Ok(rid) => rid,
                Err(err) => {
                    tracing::error!(
                        agent_id = %ex.id,
                        project_id = %project_id,
                        resource_type = %resource_type,
                        resource_identifier = %resource_identifier,
                        error = %err,
                        "failed to persist rotated Resource AI agent key in PostgreSQL"
                    );
                    return json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Failed to save Resource AI agent registration.",
                    );
                }
            }
        } else {
            explicit_resource_id.unwrap_or_else(|| {
                deterministic_resource_uuid(project_id, resource_type, resource_identifier)
            })
        };
        state.upsert_resource_ai_agent(ex.clone());
        keep_agent_posture(&state, &ex, body.get("posture")).await;
        return resource_ai_agent_identity(ex.id, &agent_key, resource_id, &resource_name);
    }

    if let Some(ref store) = state.pg_store {
        let named = format!("{resource_type} \"{resource_identifier}\"");
        if let Err(refusal) =
            assert_agent_may_be_created(store, AiAgentTable::Resource, project_id, &named).await
        {
            return refusal;
        }
    }
    let agent_id = Uuid::new_v4();
    let agent_key = generate_webhook_secret_key();
    let created = RegisteredResourceAiAgent {
        id: agent_id,
        project_id,
        resource_type: resource_type.to_string(),
        resource_identifier: resource_identifier.to_string(),
        resource_name: resource_name.clone(),
        key: sha256_hex(&agent_key),
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(now),
        version,
    };
    let resource_id = if let Some(ref store) = state.pg_store {
        match store
            .upsert_resource_ai_agent(&created, &agent_key, explicit_resource_id)
            .await
        {
            Ok(rid) => rid,
            Err(err) => {
                tracing::error!(
                    agent_id = %agent_id,
                    project_id = %project_id,
                    resource_type = %resource_type,
                    resource_identifier = %resource_identifier,
                    error = %err,
                    "failed to persist new Resource AI agent in PostgreSQL"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to save Resource AI agent registration.",
                );
            }
        }
    } else {
        explicit_resource_id.unwrap_or_else(|| {
            deterministic_resource_uuid(project_id, resource_type, resource_identifier)
        })
    };
    state.upsert_resource_ai_agent(created.clone());
    // A registration that says nothing of itself keeps a posture that allows nothing.
    keep_agent_posture(
        &state,
        &created,
        Some(body.get("posture").unwrap_or(&Value::Null)),
    )
    .await;
    resource_ai_agent_identity(agent_id, &agent_key, resource_id, &resource_name)
}

fn resource_ai_agent_identity(
    agent_id: Uuid,
    agent_key: &str,
    resource_id: Uuid,
    resource_name: &str,
) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "agentId": agent_id,
            "agentKey": agent_key,
            "resourceId": resource_id,
            "resourceName": resource_name,
        })),
    )
        .into_response()
}

async fn handle_resource_ai_heartbeat(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, _) = match authenticate_resource_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let now = Utc::now();
    state
        .resource_ai_agents
        .write()
        .entry(agent.id)
        .and_modify(|slot| {
            slot.last_alive = Some(now);
            slot.connection_status = RunnerConnectionStatus::Connected;
        });
    if let Some(ref store) = state.pg_store {
        if let Err(err) = store.heartbeat_resource_ai_agent(agent.id, now).await {
            tracing::warn!(
                agent_id = %agent.id,
                error = %err,
                "failed to persist Resource AI agent heartbeat in PostgreSQL"
            );
        }
    }
    keep_agent_posture(&state, &agent, body.get("posture")).await;
    if let Some(ref store) = state.pg_store {
        // An agent that registered before its resource was seen is tied to it once it is.
        if let Err(err) = store.tie_agent_to_resource(agent.id).await {
            tracing::warn!(agent_id = %agent.id, error = %err, "could not tie an AI agent to its resource");
        }
    }
    (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response()
}

async fn handle_resource_ai_claim_next_job(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, agent_key) = match authenticate_resource_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    let wait_seconds = read_claim_wait_seconds(&body);
    let waited = wait_seconds > 0;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(wait_seconds);

    let job = loop {
        let now = Utc::now();
        let attempt = if let Some(ref store) = state.pg_store {
            let mut selected = None;
            for _ in 0..8 {
                match store
                    .claim_next_dedicated_ai_agent_job(
                        agent.id,
                        agent.project_id,
                        false,
                        &agent.resource_identifier,
                        now,
                    )
                    .await
                {
                    Ok(Some(job)) => {
                        state.engine.upsert_job(job.clone(), Some(agent.id));
                        let refusal = match state.ai_command_claim_refusal(&job, agent.id).await {
                            Ok(refusal) => refusal,
                            Err(response) => return response,
                        };
                        if let Some(refusal) = refusal {
                            fail_claimed_job(
                                &state,
                                &job,
                                agent.id,
                                &agent_key,
                                refusal.to_string(),
                                now,
                            )
                            .await;
                            continue;
                        }
                        selected = Some(job);
                        break;
                    }
                    Ok(None) => break,
                    Err(err) => {
                        tracing::error!(
                            agent_id = %agent.id,
                            error = %err,
                            "failed to claim next Resource AI agent job from PostgreSQL"
                        );
                        return json_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Failed to claim next Resource AI agent job.",
                        );
                    }
                }
            }
            selected
        } else {
            state.engine.claim_next_dedicated_ai_agent_job(
                agent.id,
                false,
                &agent.resource_identifier,
                now,
            )
        };
        if attempt.is_some() {
            break attempt;
        }
        let now_instant = tokio::time::Instant::now();
        if !waited || now_instant >= deadline {
            break None;
        }
        let sleep_for = (deadline - now_instant).min(CLAIM_LONG_POLL_SLICE);
        tokio::time::sleep(sleep_for).await;
    };
    let Some(job) = job else {
        return empty_claim_response(waited);
    };

    // Refuse any ResourceCommand payload that carries credential fields.
    if payload_carries_credential_field(&job.payload) {
        fail_claimed_job(
            &state,
            &job,
            agent.id,
            &agent_key,
            RESOURCE_AGENT_CREDENTIAL_REFUSAL.to_string(),
            Utc::now(),
        )
        .await;
        return (StatusCode::OK, Json(json!({ "job": null }))).into_response();
    }

    (
        StatusCode::OK,
        Json(json!({
            "job": {
                "jobId": job.job_id,
                "origin": job.origin,
                "stepId": job.step_id,
                "stepType": job.step_type,
                "timeoutInMs": job.timeout_in_ms,
                "leaseExpiresAt": job.lease_expires_at,
                "payload": job.payload,
            }
        })),
    )
        .into_response()
}

async fn handle_resource_ai_job_heartbeat(
    State(state): State<Arc<RunbookServerState>>,
    Path(job_id_str): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, _) = match authenticate_resource_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    job_heartbeat_response(&state, &job_id_str, agent.id, AI_AGENT_JOB_LOST_MESSAGE).await
}

async fn handle_resource_ai_job_result(
    State(state): State<Arc<RunbookServerState>>,
    Path(job_id_str): Path<String>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, agent_key) = match authenticate_resource_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    // The program it ran is read with its own rules too, whatever the agent did (Node's
    // getResourceCommandOf).
    job_result_response(
        &state,
        &job_id_str,
        agent.id,
        &agent_key,
        Some(&agent.resource_type),
        &body,
    )
    .await
}

async fn handle_resource_ai_disconnect(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let (agent, _) = match authenticate_resource_ai_agent(&state, &headers, &body).await {
        Ok(a) => a,
        Err(r) => return r,
    };
    state
        .resource_ai_agents
        .write()
        .entry(agent.id)
        .and_modify(|slot| {
            slot.connection_status = RunnerConnectionStatus::Disconnected;
        });
    if let Some(ref store) = state.pg_store {
        if let Err(err) = store.disconnect_resource_ai_agent(agent.id).await {
            tracing::warn!(
                agent_id = %agent.id,
                error = %err,
                "failed to persist Resource AI agent disconnect in PostgreSQL"
            );
        }
    }
    (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response()
}

/// What a Database Agent asking for its databases' Data Observability work, or reporting
/// what it read, is answered once it is who it says it is, where no desk serves the
/// conversation (a server built without one): 501 with `code: api_missing` is what an agent
/// reads as "this server has no Data Observability", and it asks again later.
pub const DATA_OBSERVABILITY_NOT_SERVED_MESSAGE: &str =
    "Data Observability is not served by this OneUptime server yet.";

/// `POST /resource-ai-agent-ingest/data-observability/work` and the host agent's: the agent's
/// due databases, claimed for it (`{ stores: DatabaseAgentWork[] }`).
async fn handle_db_agent_work(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let agent = match authenticate_resource_ai_agent(&state, &headers, &body).await {
        Ok((agent, _)) => agent,
        Err(refused) => return refused,
    };
    let Some(desk) = state.data_observability_desk() else {
        return data_observability_not_served();
    };
    match desk.work(agent.id, agent.project_id).await {
        Ok(answer) => (StatusCode::OK, Json(answer)).into_response(),
        Err(error) => {
            tracing::error!(agent_id = %agent.id, error = %error, "Data Observability work could not be handed out");
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "Data Observability work could not be handed out.",
            )
        }
    }
}

/// `POST /resource-ai-agent-ingest/data-observability/result` and the host agent's: what one
/// collection read, recorded for a database of the agent's own server and project.
async fn handle_db_agent_result(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    raw_body: Bytes,
) -> Response {
    let body =
        match inflate_ingest_json_body(&headers, &raw_body, MAX_INGEST_DECOMPRESSED_BODY_BYTES) {
            Ok(v) => v,
            Err(resp) => return resp,
        };
    let agent = match authenticate_resource_ai_agent(&state, &headers, &body).await {
        Ok((agent, _)) => agent,
        Err(refused) => return refused,
    };
    let Some(desk) = state.data_observability_desk() else {
        return data_observability_not_served();
    };
    match desk.result(agent.id, agent.project_id, &body).await {
        Ok(Ok(answer)) => (StatusCode::OK, Json(answer)).into_response(),
        Ok(Err(refusal)) => json_error(StatusCode::BAD_REQUEST, &refusal),
        Err(error) => {
            tracing::error!(agent_id = %agent.id, error = %error, "a Data Observability collection could not be recorded");
            json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "The Data Observability collection could not be recorded.",
            )
        }
    }
}

fn data_observability_not_served() -> Response {
    (
        StatusCode::NOT_IMPLEMENTED,
        Json(json!({
            "message": DATA_OBSERVABILITY_NOT_SERVED_MESSAGE,
            "code": "api_missing",
        })),
    )
        .into_response()
}

/// Keeps what an agent reports about itself on its row, read strictly
/// ([`crate::agent_posture::stored_posture`]); a heartbeat without a posture keeps the one
/// stored (`ResourceAiAgentService.heartbeat`).
async fn keep_agent_posture(
    state: &RunbookServerState,
    agent: &RegisteredResourceAiAgent,
    reported: Option<&Value>,
) {
    let (Some(store), Some(reported)) = (&state.pg_store, reported) else {
        return;
    };
    let posture = crate::agent_posture::stored_posture(
        reported,
        &agent.resource_type,
        &agent.resource_identifier,
    );
    if let Err(err) = store
        .set_resource_ai_agent_posture(agent.id, &posture)
        .await
    {
        tracing::warn!(agent_id = %agent.id, error = %err, "could not keep what an AI agent reports about itself");
    }
}

fn parse_job_result_payload(body: &Value) -> RunnerJobResult {
    let success = body
        .get("success")
        .and_then(Value::as_bool)
        .or_else(|| {
            body.get("status")
                .and_then(Value::as_str)
                .map(|s| s.eq_ignore_ascii_case("Succeeded") || s.eq_ignore_ascii_case("Completed"))
        })
        .unwrap_or(false);
    RunnerJobResult {
        success,
        output: body
            .get("output")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        exit_code: body
            .get("exitCode")
            .and_then(Value::as_i64)
            .and_then(|v| i32::try_from(v).ok()),
        error_message: body
            .get("errorMessage")
            .or_else(|| body.get("error"))
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    }
}

/// Why a resource command carrying a credential is failed instead of served
/// (Node's `ResourceAiAgentIngressAPI.CREDENTIAL_REFUSAL`).
const RESOURCE_AGENT_CREDENTIAL_REFUSAL: &str = "This command carries a credential, and a resource AI agent runs commands only with the credentials of its own environment. It was not run.";

/// Node's `getClaimRefusal`: a credential field carries one unless it is
/// absent, `null` or the empty string.
fn payload_carries_credential_field(payload: &Value) -> bool {
    let Some(obj) = payload.as_object() else {
        return false;
    };
    RESOURCE_AGENT_CREDENTIAL_PAYLOAD_FIELDS
        .iter()
        .any(|field| {
            obj.get(*field)
                .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
        })
}
