//! Axum HTTP server routes and security middleware for Runbooks, Public Webhooks,
//! Runner Ingress (`/runner-ingest/*` + legacy alias `/runbook-agent-ingest/*`),
//! Kubernetes AI Agent Ingress (`/kubernetes-ai-agent-ingest/*`), and
//! Resource AI Agent Ingress (`/resource-ai-agent-ingest/*`).

use crate::engine::{
    EngineError, ManualStepAction, RunbookExecutionEngine, RunbookExecutionStatus,
    RunnerConnectionStatus, StartRunbookRequest,
};
use crate::governance::{
    generate_webhook_secret_key, is_webhook_secret_key_shape, validate_runbook_inputs,
    RunbookInputsRefusal, RunbookStepType, RunnerJob, RunnerJobOrigin, RunnerJobResult,
    RUNBOOK_INPUTS_MAX_BYTES,
};
use crate::js_json::js_text_or_empty;
use crate::kubectl_policy::js_trim;
use axum::{
    body::Bytes,
    extract::{ConnectInfo, FromRequestParts, Path, State},
    http::{header, request::Parts, HeaderMap, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
    routing::post,
    Json, Router,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_crypto::timing_safe_equal;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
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
/// Default consecutive wrong-key attempts before `WrongComponentKeyLimit` lockout.
pub const DEFAULT_WRONG_KEY_MAX_ATTEMPTS: usize = 5;
/// Default `WrongComponentKeyLimit` lockout duration in seconds.
pub const DEFAULT_WRONG_KEY_LOCKOUT_SECS: i64 = 300;
/// Maximum bounded diagnostic log lines uploaded by a global Runner heartbeat.
pub const MAX_GLOBAL_RUNNER_LOG_LINES: usize = 500;
/// How long an online AI agent may send nothing before another registration
/// takes its place, as a refused registration tells it (Node's
/// `KUBERNETES_AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS` and
/// `RESOURCE_AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS`).
const AI_AGENT_TAKEOVER_AFTER_SILENT_SECONDS: u64 = 40;
/// Reverse proxies assumed in front of the server (Node's `TRUSTED_PROXY_HOPS` default).
pub const DEFAULT_TRUSTED_PROXY_HOPS: usize = 1;
/// Longest text read as an address (Node's `MAX_IP_CANDIDATE_LENGTH`, ClientIp.ts).
const MAX_IP_CANDIDATE_LENGTH: usize = 64;
/// Default `Retry-After` seconds when registration is refused due to live previous instance or AI agent.
pub const REGISTRATION_REFUSAL_RETRY_AFTER_SECS: u64 = 30;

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
#[derive(Debug, Clone, Serialize, Deserialize)]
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

/// Registered Kubernetes AI Agent record.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RegisteredKubernetesAiAgent {
    /// Agent UUID.
    pub id: Uuid,
    /// Owning project ID.
    pub project_id: Uuid,
    /// Cluster name / identifier.
    pub cluster_identifier: String,
    /// Secret agent key.
    pub key: String,
    /// Connection status.
    pub connection_status: RunnerConnectionStatus,
    /// Last heartbeat timestamp.
    pub last_alive: Option<DateTime<Utc>>,
    /// Reported agent version.
    pub version: Option<String>,
}

/// Registered Resource AI Agent record.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    /// Secret agent key.
    pub key: String,
    /// Connection status.
    pub connection_status: RunnerConnectionStatus,
    /// Last heartbeat timestamp.
    pub last_alive: Option<DateTime<Utc>>,
    /// Reported agent version.
    pub version: Option<String>,
}

/// Server-side `ExternalMcpServer` credential record injected for `McpProxy` jobs.
#[derive(Debug, Clone, Serialize, Deserialize)]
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
    /// Secret headers/tokens resolved ephemerally for the Project Runner.
    pub headers: HashMap<String, String>,
}

/// Telemetry ingestion key mapping to a project for k8s/resource agent registration.
#[derive(Debug, Clone)]
pub struct TelemetryIngestKeyRecord {
    /// Secret ingestion key.
    pub key: String,
    /// Owning project ID.
    pub project_id: Uuid,
}

/// Due database collection work item returned by `/resource-ai-agent-ingest/data-observability/work`.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseAgentWorkItem {
    /// Data store ID.
    pub store_id: Uuid,
    /// Store display name.
    pub store_name: String,
    /// Engine kind (`"postgres"`, `"mysql"`, `"mongodb"`, etc.).
    pub engine: String,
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
    /// Max consecutive wrong component key attempts before lockout.
    pub wrong_key_max_attempts: usize,
    /// Lockout duration in seconds.
    pub wrong_key_lockout_secs: i64,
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
            wrong_key_max_attempts: DEFAULT_WRONG_KEY_MAX_ATTEMPTS,
            wrong_key_lockout_secs: DEFAULT_WRONG_KEY_LOCKOUT_SECS,
            trusted_proxy_hops: DEFAULT_TRUSTED_PROXY_HOPS,
        }
    }
}

type LockoutBucketMap = HashMap<String, (usize, Option<DateTime<Utc>>)>;

/// Brute-force lockout tracker (`WrongComponentKeyLimit`).
#[derive(Debug, Default)]
pub struct WrongComponentKeyLimit {
    failures: RwLock<LockoutBucketMap>,
}

impl WrongComponentKeyLimit {
    /// Checks whether `bucket` is currently locked out; returns remaining seconds if locked.
    pub fn check_locked(&self, bucket: &str, now: DateTime<Utc>) -> Option<u64> {
        let mut guard = self.failures.write();
        if let Some((_, Some(until))) = guard.get(bucket).copied() {
            if now < until {
                return Some((until - now).num_seconds().max(1) as u64);
            }
            guard.remove(bucket);
        }
        None
    }

    /// Records a failed key attempt and locks out once `max_attempts` is reached.
    pub fn record_failure(
        &self,
        bucket: &str,
        max_attempts: usize,
        lockout_secs: i64,
        now: DateTime<Utc>,
    ) -> Option<u64> {
        let mut guard = self.failures.write();
        let entry = guard.entry(bucket.to_string()).or_insert((0, None));
        entry.0 += 1;
        if entry.0 >= max_attempts {
            let until = now + ChronoDuration::seconds(lockout_secs);
            entry.1 = Some(until);
            return Some(lockout_secs.max(1) as u64);
        }
        None
    }

    /// Clears failure counter on successful authentication.
    pub fn record_success(&self, bucket: &str) {
        self.failures.write().remove(bucket);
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
#[derive(Debug)]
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
    /// Raised diagnostic log level for Global Runners.
    raised_log_level: RwLock<Option<String>>,
    /// Pending DB-agent data-observability work items per agent ID.
    db_agent_work: RwLock<HashMap<Uuid, Vec<DatabaseAgentWorkItem>>>,
    /// Collected DB-agent data-observability results.
    db_agent_results: RwLock<Vec<(Uuid, Value)>>,
    /// Legacy `/runbook-agent-ingest` agents observed (bounded to 1000).
    legacy_agents_seen: RwLock<HashSet<String>>,
    /// Webhook IP & per-runbook rate limiter.
    pub webhook_limiter: SlidingMinuteLimiter,
    /// Brute-force lockout tracker for component keys.
    pub key_lockout: WrongComponentKeyLimit,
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
            raised_log_level: RwLock::new(None),
            db_agent_work: RwLock::new(HashMap::new()),
            db_agent_results: RwLock::new(Vec::new()),
            legacy_agents_seen: RwLock::new(HashSet::new()),
            webhook_limiter: SlidingMinuteLimiter::default(),
            key_lockout: WrongComponentKeyLimit::default(),
        }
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

    /// Registers a telemetry ingestion key for agent registration routes.
    pub fn add_telemetry_ingest_key(&self, key: impl Into<String>, project_id: Uuid) {
        self.telemetry_ingest_keys
            .write()
            .push(TelemetryIngestKeyRecord {
                key: key.into(),
                project_id,
            });
    }

    /// Sets the raised diagnostic log level returned to Global Runners.
    pub fn set_raised_log_level(&self, level: Option<String>) {
        *self.raised_log_level.write() = level;
    }

    /// Sets pending DB-agent work items for a Resource AI agent.
    pub fn set_db_agent_work(&self, agent_id: Uuid, items: Vec<DatabaseAgentWorkItem>) {
        self.db_agent_work.write().insert(agent_id, items);
    }

    /// Reads collected DB-agent results.
    pub fn db_agent_results(&self) -> Vec<(Uuid, Value)> {
        self.db_agent_results.read().clone()
    }

    /// Returns agents observed calling the legacy `/runbook-agent-ingest` alias.
    pub fn legacy_agents_seen(&self) -> HashSet<String> {
        self.legacy_agents_seen.read().clone()
    }

    /// The project whose telemetry ingestion key a registration presents,
    /// as Node's `TelemetryIngest` middleware reads it: the first of
    /// `x-oneuptime-token`, `x-oneuptime-service-token` and
    /// `x-oneuptime-ingestion-key` that is not empty, and nothing else.
    fn resolve_telemetry_ingest_project(&self, headers: &HeaderMap) -> Result<Uuid, Response> {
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
        self.telemetry_ingest_keys
            .read()
            .iter()
            .find(|rec| timing_safe_equal(&presented, &rec.key))
            .map(|rec| rec.project_id)
            .ok_or_else(|| {
                json_error(
                    StatusCode::UNAUTHORIZED,
                    "Invalid ingestion token. Send a valid OneUptime telemetry ingestion key in the x-oneuptime-token header.",
                )
            })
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

    let runner_ingest = build_runner_ingest_router(false);
    let legacy_runner_ingest = build_runner_ingest_router(true);

    let k8s_ai_ingest = Router::new()
        .route("/register", post(handle_k8s_ai_register))
        .route("/heartbeat", post(handle_k8s_ai_heartbeat))
        .route("/claim-next-job", post(handle_k8s_ai_claim_next_job))
        .route("/job/{jobId}/heartbeat", post(handle_k8s_ai_job_heartbeat))
        .route("/job/{jobId}/result", post(handle_k8s_ai_job_result))
        .route("/disconnect", post(handle_k8s_ai_disconnect));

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
        .route("/data-observability/result", post(handle_db_agent_result));

    Router::new()
        .nest("/runbook", runbook_routes)
        .nest("/runner-ingest", runner_ingest)
        .nest("/runbook-agent-ingest", legacy_runner_ingest)
        .nest("/kubernetes-ai-agent-ingest", k8s_ai_ingest)
        .nest("/resource-ai-agent-ingest", resource_ai_ingest)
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

struct OperatorPrincipal {
    user_id: Uuid,
    project_id: Uuid,
    can_execute: bool,
    can_manage_webhook: bool,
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
        project_id,
        can_execute,
        can_manage_webhook,
    })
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

fn json_error(status: StatusCode, message: &str) -> Response {
    (status, Json(json!({ "message": message }))).into_response()
}

fn json_error_with_retry_after(status: StatusCode, body: Value, retry_after_secs: u64) -> Response {
    let mut resp = (status, Json(body)).into_response();
    resp.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(retry_after_secs));
    resp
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

async fn handle_operator_run_runbook(
    State(state): State<Arc<RunbookServerState>>,
    Path(runbook_id_str): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let principal = match extract_operator_principal(&headers) {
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
                triggered_by_user_id: Some(principal.user_id),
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
    let principal = match extract_operator_principal(&headers) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if !principal.can_execute {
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
    let is_known = state
        .engine
        .get_execution(execution_id)
        .is_some_and(|exec| {
            exec.project_id != principal.project_id
                || exec.step_executions.iter().any(|s| s.step.id == step_id)
        });
    if !is_known {
        return json_error(StatusCode::NOT_FOUND, "Step or execution not found");
    }

    match state
        .engine
        .complete_or_skip_manual_step(
            execution_id,
            principal.project_id,
            &step_id,
            action,
            None,
            Some(principal.user_id),
            note,
            Utc::now(),
        )
        .await
    {
        Ok(_) => (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response(),
        Err(err) => map_engine_error(err),
    }
}

async fn handle_cancel_execution(
    State(state): State<Arc<RunbookServerState>>,
    Path(execution_id_str): Path<String>,
    headers: HeaderMap,
) -> Response {
    let principal = match extract_operator_principal(&headers) {
        Ok(p) => p,
        Err(r) => return r,
    };
    if !principal.can_execute {
        return json_error(
            StatusCode::UNPROCESSABLE_ENTITY,
            RUNBOOK_ADVANCE_REFUSED_MESSAGE,
        );
    }
    let Ok(execution_id) = Uuid::parse_str(&execution_id_str) else {
        return json_error(StatusCode::BAD_REQUEST, "Invalid executionId UUID.");
    };

    // Node's cancelExecution answers the status the run is left in: a run
    // that already ended (the engine's only conflict here) is left as it is.
    match state.engine.cancel_execution(
        execution_id,
        principal.project_id,
        Some(principal.user_id),
        Utc::now(),
    ) {
        Ok(exec) => (StatusCode::OK, Json(json!({ "status": exec.status }))).into_response(),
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
    if let Err(retry_after) = state.webhook_limiter.try_consume(
        &format!("ip:{}", client.key()),
        state.security.webhook_ip_per_minute,
        now,
    ) {
        return json_error_with_retry_after(
            StatusCode::TOO_MANY_REQUESTS,
            json!({ "message": "Too many calls to runbook webhooks from your network. Try again in a minute." }),
            retry_after,
        );
    }

    // Step 2 & 3: Constant-time SHA-256 secret compare + 404 anti-oracle.
    let runbook_id = Uuid::parse_str(&runbook_id_str).ok();
    let runbook = runbook_id.and_then(|id| state.engine.get_runbook(id));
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
    if let Err(retry_after) = state.webhook_limiter.try_consume(
        &format!("rb:{}", runbook.id),
        state.security.webhook_runbook_per_minute,
        now,
    ) {
        return json_error_with_retry_after(
            StatusCode::TOO_MANY_REQUESTS,
            json!({ "message": "This runbook's webhook rate limit was exceeded. Try again in a minute." }),
            retry_after,
        );
    }

    // Step 7: Concurrency cap (`RUNBOOK_WEBHOOK_MAX_ACTIVE_RUNS`).
    let active_runs = state.engine.count_active_webhook_runs(runbook.id);
    if active_runs >= state.security.webhook_max_active_runs {
        return json_error(
            StatusCode::TOO_MANY_REQUESTS,
            "This runbook already has too many active runs started by its webhook.",
        );
    }

    // Step 8: Start execution through `RunbookExecutionEngine`.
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
fn authorize_webhook_key_route(
    state: &RunbookServerState,
    headers: &HeaderMap,
    runbook_id_str: &str,
) -> Result<(OperatorPrincipal, crate::engine::Runbook), Response> {
    let principal = extract_operator_principal(headers)?;
    let runbook = Uuid::parse_str(runbook_id_str)
        .ok()
        .and_then(|id| state.engine.get_runbook(id))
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
    let mut rb = match authorize_webhook_key_route(&state, &headers, &runbook_id_str) {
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
    let (principal, rb) = match authorize_webhook_key_route(&state, &headers, &runbook_id_str) {
        Ok(found) => found,
        Err(r) => return r,
    };
    state
        .engine
        .set_webhook_secret(
            rb.id,
            principal.project_id,
            generate_webhook_secret_key(),
            Some(principal.user_id),
            Utc::now(),
        )
        .map_or_else(map_engine_error, |key| {
            no_store_json(json!({ "secretKey": key }))
        })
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

/// What a caller locked out for its wrong keys is told (Node's
/// `WRONG_AGENT_KEYS_MESSAGE`, WrongComponentKeyLimit.ts).
const WRONG_AGENT_KEYS_MESSAGE: &str = "This address has sent too many different wrong keys for this Runner, so its requests for this Runner are refused for now. Wait for the time in the Retry-After header, then send the key the Runner has in OneUptime.";

fn wrong_agent_keys_refusal(retry_after_secs: u64) -> Response {
    json_error_with_retry_after(
        StatusCode::TOO_MANY_REQUESTS,
        json!({ "message": WRONG_AGENT_KEYS_MESSAGE }),
        retry_after_secs,
    )
}

/// Node's `RunnerAuthorization.isAuthorizedAgent`: the Runner's id and key,
/// each refused with a 400 that says what was wrong, and a caller that sent
/// too many wrong keys for one Runner refused before its key is looked at
/// (`WrongComponentKeyLimit`). An id no Runner has lets nothing in, so it is
/// never counted.
fn authenticate_runner(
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

    let now = Utc::now();
    let bucket = format!("runner:{}:{id}", client.key());
    if let Some(retry_after) = state.key_lockout.check_locked(&bucket, now) {
        return Err(wrong_agent_keys_refusal(retry_after));
    }
    let found = state.runners.read().get(&id).cloned();
    match found {
        Some(runner) if timing_safe_equal(&key, &runner.key) => {
            state.key_lockout.record_success(&bucket);
            Ok(runner)
        }
        Some(_) => match state.key_lockout.record_failure(
            &bucket,
            state.security.wrong_key_max_attempts,
            state.security.wrong_key_lockout_secs,
            now,
        ) {
            Some(retry_after) => Err(wrong_agent_keys_refusal(retry_after)),
            None => Err(invalid_runner_credentials()),
        },
        None => Err(invalid_runner_credentials()),
    }
}

fn invalid_runner_credentials() -> Response {
    json_error(StatusCode::BAD_REQUEST, "Invalid agentId or agentKey")
}

/// Node's `KubernetesAiAgentAuthorization` / `ResourceAiAgentAuthorization`:
/// every failure is a 401 (the agent registers again on it), a missing pair
/// saying so and anything else `invalid_message`. An agent's key is never
/// counted: it holds a fresh random key, and a wrong one is answered alike
/// however often it comes.
fn authenticate_ai_agent<T>(
    headers: &HeaderMap,
    body: &Value,
    invalid_message: &str,
    lookup: impl FnOnce(Uuid) -> Option<(String, T)>,
) -> Result<T, Response> {
    let id = presented_credential(headers, body, "agentId", "x-agent-id");
    let key = presented_credential(headers, body, "agentKey", "x-agent-key");
    let (Some(id), Some(key)) = (id, key) else {
        return Err(json_error(
            StatusCode::UNAUTHORIZED,
            "agentId and agentKey are required.",
        ));
    };
    Uuid::parse_str(&id)
        .ok()
        .and_then(lookup)
        .filter(|(expected, _)| timing_safe_equal(&key, expected))
        .map(|(_, agent)| agent)
        .ok_or_else(|| json_error(StatusCode::UNAUTHORIZED, invalid_message))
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

/// Renews the caller's lease on a job. A job it does not hold (missing,
/// another's, ended or its lease run out) is a 404 telling it to stop.
fn job_heartbeat_response(
    engine: &RunbookExecutionEngine,
    job_id_str: &str,
    owner_id: Uuid,
    lost_message: &str,
) -> Response {
    let job_id = match parse_job_id(job_id_str) {
        Ok(id) => id,
        Err(refusal) => return refusal,
    };
    match engine.heartbeat_job(job_id, owner_id, Utc::now()) {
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
/// `{ accepted }`: one for a job the caller does not hold is not taken.
async fn job_result_response(
    engine: &RunbookExecutionEngine,
    job_id_str: &str,
    owner_id: Uuid,
    owner_key: &str,
    body: &Value,
) -> Response {
    let job_id = match parse_job_id(job_id_str) {
        Ok(id) => id,
        Err(refusal) => return refusal,
    };
    let result = parse_job_result_payload(body);
    let accepted = engine
        .submit_job_result(job_id, owner_id, Some(owner_key), result, Utc::now())
        .await
        .unwrap_or(false);
    (StatusCode::OK, Json(json!({ "accepted": accepted }))).into_response()
}

async fn handle_runner_heartbeat(
    State(state): State<Arc<RunbookServerState>>,
    client: ClientAddress,
    headers: HeaderMap,
    Json(body): Json<Value>,
    is_legacy: bool,
) -> Response {
    let runner = match authenticate_runner(&state, &client, &headers, &body, is_legacy) {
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
        if let Some(v) = version {
            rec.version = Some(v);
        }
        if let Some(hi) = host_info {
            rec.host_info = hi;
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
        if let Some(level) = state.raised_log_level.read().clone() {
            answer["raisedLogLevel"] = json!(level);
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

async fn handle_runner_claim_next_job(
    State(state): State<Arc<RunbookServerState>>,
    client: ClientAddress,
    headers: HeaderMap,
    Json(body): Json<Value>,
    is_legacy: bool,
) -> Response {
    let runner = match authenticate_runner(&state, &client, &headers, &body, is_legacy) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let now = Utc::now();

    let (allowed_origins, allowed_step_types) = match claim_filters(&runner, &body) {
        Ok(Some(filters)) => filters,
        Ok(None) => return (StatusCode::OK, Json(json!({ "job": null }))).into_response(),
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

    let Some((job, resolved)) = state.engine.claim_next_runner_job(
        runner.id,
        runner.is_global_runner,
        runner.is_kubernetes_agent,
        &allowed_origins,
        &allowed_step_types,
        cluster_identifier,
        now,
    ) else {
        return (StatusCode::OK, Json(json!({ "job": null }))).into_response();
    };

    if let Some(refusal) = needs_newer_runner(&job, &runner, &features) {
        let _ = state
            .engine
            .submit_job_result(
                job.job_id,
                runner.id,
                Some(&runner.key),
                RunnerJobResult {
                    success: false,
                    output: String::new(),
                    exit_code: None,
                    error_message: Some(refusal.to_string()),
                },
                now,
            )
            .await;
        return (StatusCode::OK, Json(json!({ "job": null }))).into_response();
    }

    // Inject `ExternalMcpServer` credentials for `McpProxy` (Project Runners only).
    let mut credential_json: Option<Value> = None;
    let mut secret_values = resolved.secret_values;
    if job.step_type == RunbookStepType::McpProxy {
        if !features.contains("mcp-proxy") || runner.is_global_runner || runner.is_kubernetes_agent
        {
            let _ = state
                .engine
                .submit_job_result(
                    job.job_id,
                    runner.id,
                    Some(&runner.key),
                    RunnerJobResult {
                        success: false,
                        output: String::new(),
                        exit_code: None,
                        error_message: Some(
                            "Runner cannot proxy ExternalMcpServer calls.".to_string(),
                        ),
                    },
                    now,
                )
                .await;
            return (StatusCode::OK, Json(json!({ "job": null }))).into_response();
        }
        if let Some(mcp_id) = job.external_mcp_server_id {
            if let Some(cfg) = state.external_mcp_servers.read().get(&mcp_id).cloned() {
                if cfg.project_id == job.project_id {
                    for val in cfg.headers.values() {
                        if !val.is_empty() {
                            secret_values.push(val.clone());
                        }
                    }
                    credential_json = Some(json!({
                        "type": "ExternalMcpServer",
                        "endpoint": cfg.endpoint,
                        "transport": cfg.transport,
                        "headers": cfg.headers,
                    }));
                }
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
                "script": resolved.script,
                "payload": resolved.payload,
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
    Json(body): Json<Value>,
    is_legacy: bool,
) -> Response {
    let runner = match authenticate_runner(&state, &client, &headers, &body, is_legacy) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    job_heartbeat_response(
        &state.engine,
        &job_id_str,
        runner.id,
        RUNNER_JOB_LOST_MESSAGE,
    )
}

async fn handle_runner_job_result(
    State(state): State<Arc<RunbookServerState>>,
    client: ClientAddress,
    Path(job_id_str): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
    is_legacy: bool,
) -> Response {
    let runner = match authenticate_runner(&state, &client, &headers, &body, is_legacy) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    job_result_response(&state.engine, &job_id_str, runner.id, &runner.key, &body).await
}

async fn handle_runner_disconnect(
    State(state): State<Arc<RunbookServerState>>,
    client: ClientAddress,
    headers: HeaderMap,
    Json(body): Json<Value>,
    is_legacy: bool,
) -> Response {
    let runner = match authenticate_runner(&state, &client, &headers, &body, is_legacy) {
        Ok(r) => r,
        Err(resp) => return resp,
    };
    let now = Utc::now();
    state.runners.write().entry(runner.id).and_modify(|rec| {
        rec.connection_status = RunnerConnectionStatus::Disconnected;
    });
    state
        .engine
        .record_runner_heartbeat(runner.id, now, RunnerConnectionStatus::Disconnected);
    (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response()
}

async fn handle_register_kubernetes_agent(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let project_id = match state.resolve_telemetry_ingest_project(&headers) {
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
    let superseded = state.k8s_ai_agents.read().values().any(|a| {
        a.project_id == project_id
            && a.cluster_identifier == cluster_name
            && a.connection_status == RunnerConnectionStatus::Connected
    });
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

    // Check for an existing live kubernetes-agent Runner for this cluster.
    let now = Utc::now();
    let existing = state
        .runners
        .read()
        .values()
        .find(|r| {
            r.project_id == Some(project_id)
                && r.is_kubernetes_agent
                && r.cluster_identifier.as_deref() == Some(cluster_name)
        })
        .cloned();

    if let Some(ex) = existing {
        let continuity_ok = prev_key.is_some_and(|pk| timing_safe_equal(pk, &ex.key));
        if ex.connection_status == RunnerConnectionStatus::Connected && !continuity_ok {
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
        state.runners.write().entry(ex.id).and_modify(|slot| {
            slot.key = new_key.clone();
            if version.is_some() {
                slot.version = version;
            }
            slot.connection_status = RunnerConnectionStatus::Connected;
            slot.last_alive = Some(now);
        });
        return kubernetes_agent_runner_identity(ex.id, &new_key, cluster_name, "already_bound");
    }

    // It gives OneUptime AI kubectl access to its cluster, and never runs
    // runbooks or code fixes (Node's KubernetesClusterAiAccessService).
    let runner_id = Uuid::new_v4();
    let runner_key = generate_webhook_secret_key();
    state.upsert_runner(RegisteredRunner {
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
    });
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

fn authenticate_k8s_ai_agent(
    state: &RunbookServerState,
    headers: &HeaderMap,
    body: &Value,
) -> Result<RegisteredKubernetesAiAgent, Response> {
    authenticate_ai_agent(
        headers,
        body,
        "This Kubernetes AI agent's id or key is not valid (the agent may have been reset or registered again). Register again.",
        |id| {
            state
                .k8s_ai_agents
                .read()
                .get(&id)
                .cloned()
                .map(|a| (a.key.clone(), a))
        },
    )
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

async fn handle_k8s_ai_register(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let project_id = match state.resolve_telemetry_ingest_project(&headers) {
        Ok(project_id) => project_id,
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

    let existing = state
        .k8s_ai_agents
        .read()
        .values()
        .find(|a| a.project_id == project_id && a.cluster_identifier == cluster_name)
        .cloned();

    // Node's KubernetesAiAgentService.register: the cluster's agent is
    // re-keyed in place, so the key it held stops letting anyone in; while
    // it is online only a registration presenting that key is admitted.
    if let Some(ex) = existing {
        let continuity = prev_key.is_some_and(|pk| timing_safe_equal(pk, &ex.key));
        if ex.connection_status == RunnerConnectionStatus::Connected && !continuity {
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
        state.k8s_ai_agents.write().entry(ex.id).and_modify(|slot| {
            slot.key = agent_key.clone();
            slot.connection_status = RunnerConnectionStatus::Connected;
            slot.last_alive = Some(now);
            if version.is_some() {
                slot.version = version;
            }
        });
        return k8s_ai_agent_identity(ex.id, &agent_key, cluster_name);
    }

    let agent_id = Uuid::new_v4();
    let agent_key = generate_webhook_secret_key();
    state.upsert_kubernetes_ai_agent(RegisteredKubernetesAiAgent {
        id: agent_id,
        project_id,
        cluster_identifier: cluster_name.to_string(),
        key: agent_key.clone(),
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(now),
        version,
    });
    k8s_ai_agent_identity(agent_id, &agent_key, cluster_name)
}

fn k8s_ai_agent_identity(agent_id: Uuid, agent_key: &str, cluster_name: &str) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "agentId": agent_id,
            "agentKey": agent_key,
            "clusterId": cluster_name,
        })),
    )
        .into_response()
}

async fn handle_k8s_ai_heartbeat(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let agent = match authenticate_k8s_ai_agent(&state, &headers, &body) {
        Ok(a) => a,
        Err(r) => return r,
    };
    state
        .k8s_ai_agents
        .write()
        .entry(agent.id)
        .and_modify(|slot| {
            slot.last_alive = Some(Utc::now());
            slot.connection_status = RunnerConnectionStatus::Connected;
        });
    (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response()
}

async fn handle_k8s_ai_claim_next_job(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let agent = match authenticate_k8s_ai_agent(&state, &headers, &body) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let Some(job) = state.engine.claim_next_dedicated_ai_agent_job(
        agent.id,
        true,
        &agent.cluster_identifier,
        Utc::now(),
    ) else {
        return (StatusCode::OK, Json(json!({ "job": null }))).into_response();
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
    Json(body): Json<Value>,
) -> Response {
    let agent = match authenticate_k8s_ai_agent(&state, &headers, &body) {
        Ok(a) => a,
        Err(r) => return r,
    };
    job_heartbeat_response(
        &state.engine,
        &job_id_str,
        agent.id,
        AI_AGENT_JOB_LOST_MESSAGE,
    )
}

async fn handle_k8s_ai_job_result(
    State(state): State<Arc<RunbookServerState>>,
    Path(job_id_str): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let agent = match authenticate_k8s_ai_agent(&state, &headers, &body) {
        Ok(a) => a,
        Err(r) => return r,
    };
    job_result_response(&state.engine, &job_id_str, agent.id, &agent.key, &body).await
}

async fn handle_k8s_ai_disconnect(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let agent = match authenticate_k8s_ai_agent(&state, &headers, &body) {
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
    (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response()
}

// ============================================================================
// Resource AI Agent Ingress (`/resource-ai-agent-ingest/*`)
// ============================================================================

fn authenticate_resource_ai_agent(
    state: &RunbookServerState,
    headers: &HeaderMap,
    body: &Value,
) -> Result<RegisteredResourceAiAgent, Response> {
    authenticate_ai_agent(
        headers,
        body,
        "This resource AI agent's id or key is not valid (the agent may have been reset or registered again). Register again.",
        |id| {
            state
                .resource_ai_agents
                .read()
                .get(&id)
                .cloned()
                .map(|a| (a.key.clone(), a))
        },
    )
}

async fn handle_resource_ai_register(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let project_id = match state.resolve_telemetry_ingest_project(&headers) {
        Ok(project_id) => project_id,
        Err(refusal) => return refusal,
    };
    let Some(resource_type) = body
        .get("resourceType")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error(StatusCode::BAD_REQUEST, "resourceType is required.");
    };
    let Some(resource_identifier) = body
        .get("resourceIdentifier")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error(StatusCode::BAD_REQUEST, "resourceIdentifier is required.");
    };
    let resource_name = body
        .get("resourceName")
        .and_then(Value::as_str)
        .unwrap_or(resource_identifier)
        .to_string();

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
    // re-keyed in place, so the key it held stops letting anyone in; while
    // it is online only a registration presenting that key is admitted.
    let existing = state
        .resource_ai_agents
        .read()
        .values()
        .find(|a| {
            a.project_id == project_id
                && a.resource_type == resource_type
                && a.resource_identifier == resource_identifier
        })
        .cloned();
    if let Some(ex) = existing {
        let continuity = prev_key.is_some_and(|pk| timing_safe_equal(pk, &ex.key));
        if ex.connection_status == RunnerConnectionStatus::Connected && !continuity {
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
        state
            .resource_ai_agents
            .write()
            .entry(ex.id)
            .and_modify(|slot| {
                slot.key = agent_key.clone();
                slot.resource_name = resource_name.clone();
                slot.connection_status = RunnerConnectionStatus::Connected;
                slot.last_alive = Some(now);
                if version.is_some() {
                    slot.version = version;
                }
            });
        return resource_ai_agent_identity(ex.id, &agent_key, resource_identifier, &resource_name);
    }

    let agent_id = Uuid::new_v4();
    let agent_key = generate_webhook_secret_key();
    state.upsert_resource_ai_agent(RegisteredResourceAiAgent {
        id: agent_id,
        project_id,
        resource_type: resource_type.to_string(),
        resource_identifier: resource_identifier.to_string(),
        resource_name: resource_name.clone(),
        key: agent_key.clone(),
        connection_status: RunnerConnectionStatus::Connected,
        last_alive: Some(now),
        version,
    });
    resource_ai_agent_identity(agent_id, &agent_key, resource_identifier, &resource_name)
}

fn resource_ai_agent_identity(
    agent_id: Uuid,
    agent_key: &str,
    resource_identifier: &str,
    resource_name: &str,
) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "agentId": agent_id,
            "agentKey": agent_key,
            "resourceId": resource_identifier,
            "resourceName": resource_name,
        })),
    )
        .into_response()
}

async fn handle_resource_ai_heartbeat(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let agent = match authenticate_resource_ai_agent(&state, &headers, &body) {
        Ok(a) => a,
        Err(r) => return r,
    };
    state
        .resource_ai_agents
        .write()
        .entry(agent.id)
        .and_modify(|slot| {
            slot.last_alive = Some(Utc::now());
            slot.connection_status = RunnerConnectionStatus::Connected;
        });
    (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response()
}

async fn handle_resource_ai_claim_next_job(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let agent = match authenticate_resource_ai_agent(&state, &headers, &body) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let now = Utc::now();
    let Some(job) = state.engine.claim_next_dedicated_ai_agent_job(
        agent.id,
        false,
        &agent.resource_identifier,
        now,
    ) else {
        return (StatusCode::OK, Json(json!({ "job": null }))).into_response();
    };

    // Refuse any ResourceCommand payload that carries credential fields.
    if payload_carries_credential_field(&job.payload) {
        let _ = state
            .engine
            .submit_job_result(
                job.job_id,
                agent.id,
                Some(&agent.key),
                RunnerJobResult {
                    success: false,
                    output: String::new(),
                    exit_code: None,
                    error_message: Some(RESOURCE_AGENT_CREDENTIAL_REFUSAL.to_string()),
                },
                now,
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
    Json(body): Json<Value>,
) -> Response {
    let agent = match authenticate_resource_ai_agent(&state, &headers, &body) {
        Ok(a) => a,
        Err(r) => return r,
    };
    job_heartbeat_response(
        &state.engine,
        &job_id_str,
        agent.id,
        AI_AGENT_JOB_LOST_MESSAGE,
    )
}

async fn handle_resource_ai_job_result(
    State(state): State<Arc<RunbookServerState>>,
    Path(job_id_str): Path<String>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let agent = match authenticate_resource_ai_agent(&state, &headers, &body) {
        Ok(a) => a,
        Err(r) => return r,
    };
    job_result_response(&state.engine, &job_id_str, agent.id, &agent.key, &body).await
}

async fn handle_resource_ai_disconnect(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let agent = match authenticate_resource_ai_agent(&state, &headers, &body) {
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
    (StatusCode::OK, Json(json!({ "status": "ok" }))).into_response()
}

async fn handle_db_agent_work(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let agent = match authenticate_resource_ai_agent(&state, &headers, &body) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let stores = state
        .db_agent_work
        .read()
        .get(&agent.id)
        .cloned()
        .unwrap_or_default();
    (StatusCode::OK, Json(json!({ "stores": stores }))).into_response()
}

async fn handle_db_agent_result(
    State(state): State<Arc<RunbookServerState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Response {
    let agent = match authenticate_resource_ai_agent(&state, &headers, &body) {
        Ok(a) => a,
        Err(r) => return r,
    };
    state.db_agent_results.write().push((agent.id, body));
    (StatusCode::OK, Json(json!({ "accepted": true }))).into_response()
}

fn parse_job_result_payload(body: &Value) -> RunnerJobResult {
    RunnerJobResult {
        success: body
            .get("success")
            .and_then(Value::as_bool)
            .unwrap_or(false),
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
