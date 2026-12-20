//! ClickHouse readonly HTTP query client and PostgreSQL `RunnerJob` agent dispatch.

use super::*;
use crate::command_switches;
use async_trait::async_trait;
use bytes::Bytes;
use chrono::{Duration as ChronoDuration, Utc};
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_http_kit::{send_pinned_request_direct, AllowlistEntry, RetryConfig, SsrfPolicy};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::net::IpAddr;
use std::time::Duration;
use uuid::Uuid;

// ============================================================================
// ClickHouse Readonly HTTP Query Abstraction
// ============================================================================

/// Read-only ClickHouse JSONEachRow query interface used by telemetry AI tools.
#[async_trait]
pub trait ClickHouseQueryClient: Send + Sync + std::fmt::Debug {
    /// Executes a read-only ClickHouse SQL query and returns parsed JSON rows.
    async fn query_json_rows(&self, sql: &str) -> Result<Vec<Value>, String>;

    /// The same, with `settings` for this read alone - a budget of rows read, say. A client that
    /// cannot send them runs the read without them.
    async fn query_json_rows_with_settings(
        &self,
        sql: &str,
        settings: &[(&'static str, String)],
    ) -> Result<Vec<Value>, String> {
        let _ = settings;
        self.query_json_rows(sql).await
    }

    /// Native [`ClickHouseClient`] for parameterized analytical reads such as
    /// `query_feature_flag_impact` (`#15566`).
    fn native_client(&self) -> Option<&ClickHouseClient> {
        None
    }
}

/// HTTP ClickHouse client backed by `ou_http_kit` with `readonly=1` and
/// `default_format=JSONEachRow`.
#[derive(Debug, Clone)]
pub struct HttpClickHouseQueryClient {
    pub(super) base_url: String,
    pub(super) username: String,
    pub(super) password: String,
    pub(super) database: String,
    pub(super) host: String,
    pub(super) port: u16,
    pub(super) native: Option<ClickHouseClient>,
}

impl HttpClickHouseQueryClient {
    /// Builds an HTTP ClickHouse client from explicit connection parameters.
    pub fn new(
        base_url: impl Into<String>,
        username: impl Into<String>,
        password: impl Into<String>,
        database: impl Into<String>,
    ) -> Result<Self, String> {
        let trimmed = base_url.into().trim_end_matches('/').to_string();
        let username = username.into();
        let password = password.into();
        let database = database.into();
        let parsed =
            url::Url::parse(&trimmed).map_err(|e| format!("invalid ClickHouse URL: {e}"))?;
        let host = parsed
            .host_str()
            .ok_or_else(|| "ClickHouse URL missing host".to_string())?
            .trim_matches(|c| c == '[' || c == ']')
            .to_string();
        let port = parsed
            .port_or_known_default()
            .ok_or_else(|| "ClickHouse URL missing port".to_string())?;
        let mut native_config = ClickHouseConfig::new(trimmed.clone());
        native_config.database = database.clone();
        native_config.username = username.clone();
        native_config.password = password.clone();
        let native = ClickHouseClient::new(native_config).ok();
        Ok(Self {
            base_url: trimmed,
            username,
            password,
            database,
            host,
            port,
            native,
        })
    }

    /// Attaches an already-configured native [`ClickHouseClient`] (preserving TLS certificates,
    /// read-replica endpoint, and server read limits).
    #[must_use]
    pub fn with_native_client(mut self, client: ClickHouseClient) -> Self {
        self.native = Some(client);
        self
    }

    /// Parses a ClickHouse URL such as `http://default:password@127.0.0.1:58123/oneuptime`.
    pub fn from_url(raw_url: &str, default_database: &str) -> Result<Self, String> {
        let parsed =
            url::Url::parse(raw_url).map_err(|e| format!("invalid ClickHouse URL: {e}"))?;
        let username = if parsed.username().is_empty() {
            "default".to_string()
        } else {
            parsed.username().to_string()
        };
        let password = parsed.password().unwrap_or("").to_string();
        let db_from_path = parsed.path().trim_matches('/');
        let database = if db_from_path.is_empty() {
            default_database.to_string()
        } else {
            db_from_path.to_string()
        };
        let host = parsed
            .host_str()
            .ok_or_else(|| "ClickHouse URL missing host".to_string())?;
        let base_url = match parsed.port() {
            Some(p) => format!("{}://{host}:{p}", parsed.scheme()),
            None => format!("{}://{host}", parsed.scheme()),
        };
        Self::new(base_url, username, password, database)
    }
}

#[async_trait]
impl ClickHouseQueryClient for HttpClickHouseQueryClient {
    async fn query_json_rows(&self, sql: &str) -> Result<Vec<Value>, String> {
        self.query_json_rows_with_settings(sql, &[]).await
    }

    fn native_client(&self) -> Option<&ClickHouseClient> {
        self.native.as_ref()
    }

    /// The settings go with the request, beside `readonly=1`: ClickHouse refuses a query's own
    /// `SETTINGS` in read-only mode, and takes the request's.
    async fn query_json_rows_with_settings(
        &self,
        sql: &str,
        settings: &[(&'static str, String)],
    ) -> Result<Vec<Value>, String> {
        let extra: String = settings
            .iter()
            .map(|(name, value)| {
                format!(
                    "&{name}={}",
                    url::form_urlencoded::byte_serialize(value.as_bytes()).collect::<String>()
                )
            })
            .collect();
        let url = format!(
            "{}/?default_format=JSONEachRow&readonly=1&max_execution_time=30{extra}",
            self.base_url
        );
        let resolved_ips: Vec<IpAddr> = if let Ok(ip) = self.host.parse::<IpAddr>() {
            vec![ip]
        } else {
            tokio::net::lookup_host((self.host.as_str(), self.port))
                .await
                .map_err(|e| format!("ClickHouse host resolution failed: {e}"))?
                .map(|addr| addr.ip())
                .collect()
        };
        let mut allowlist = vec![AllowlistEntry::ExactHost(self.host.to_ascii_lowercase())];
        if let Some(parsed_entry) = AllowlistEntry::parse(&self.host) {
            allowlist.push(parsed_entry);
        }
        let policy = SsrfPolicy {
            allowed_protocols: vec!["http".to_string(), "https".to_string()],
            allow_private_networks: true,
            allowlist,
            opaque_errors: false,
        };
        let retry = RetryConfig {
            max_attempts: 2,
            base_delay: Duration::from_millis(100),
            max_delay: Duration::from_secs(2),
            request_timeout: Duration::from_secs(30),
            max_response_bytes: 8 * 1024 * 1024,
        };
        let mut headers = HeaderMap::new();
        if let Ok(v) = HeaderValue::from_str(&self.username) {
            headers.insert(HeaderName::from_static("x-clickhouse-user"), v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.password) {
            headers.insert(HeaderName::from_static("x-clickhouse-key"), v);
        }
        if let Ok(v) = HeaderValue::from_str(&self.database) {
            headers.insert(HeaderName::from_static("x-clickhouse-database"), v);
        }
        let resp = send_pinned_request_direct(
            &policy,
            &retry,
            Method::POST,
            &url,
            resolved_ips,
            headers,
            Some(Bytes::from(sql.to_string())),
        )
        .await
        .map_err(|e| format!("ClickHouse query request failed: {e}"))?;
        let status = resp.status;
        let body = String::from_utf8_lossy(&resp.body);
        if !status.is_success() {
            let preview: String = body.chars().take(300).collect();
            return Err(format!("ClickHouse returned HTTP {status}: {preview}"));
        }
        let mut rows = Vec::new();
        for line in body.lines().map(str::trim).filter(|l| !l.is_empty()) {
            let val: Value = serde_json::from_str(line)
                .map_err(|e| format!("failed to parse ClickHouse JSONEachRow: {e}"))?;
            rows.push(val);
        }
        Ok(rows)
    }
}

// ============================================================================
// PostgreSQL RunnerJob Dispatch for Kubernetes & Infrastructure AI Agents
// ============================================================================

/// Request to enqueue a Kubernetes AI Agent `kubectl` command (`RunnerJob`).
#[derive(Debug, Clone)]
pub struct EnqueueKubectlJobRequest {
    /// Owning project UUID.
    pub project_id: Uuid,
    /// Target `KubernetesCluster` UUID.
    pub cluster_id: Uuid,
    /// Full command string (e.g. `"kubectl get pods -n default"`).
    pub command: String,
    /// Origin (`"AiInvestigation"` or `"AiRemediation"`).
    pub origin: String,
    /// Policy tier (`"Read"`, `"SafeWrite"`, `"RiskyWrite"`).
    pub tier: String,
    /// Optional `AIRun` UUID.
    pub ai_run_id: Option<Uuid>,
    /// Optional `AutoRemediationSuggestion` UUID.
    pub suggestion_id: Option<Uuid>,
    /// Optional command timeout in milliseconds (clamped to `120_000`).
    pub timeout_in_ms: Option<i64>,
    /// Whether write commands are allowed for this request.
    pub allow_writes: bool,
}

/// Request to enqueue a Resource AI Agent infrastructure command (`RunnerJob`).
#[derive(Debug, Clone)]
pub struct EnqueueResourceCommandJobRequest {
    /// Owning project UUID.
    pub project_id: Uuid,
    /// Resource type (e.g. `"DockerHost"`, `"Host"`, `"ProxmoxCluster"`, `"OpenStackCloud"`).
    pub resource_type: String,
    /// Target resource UUID.
    pub resource_id: Uuid,
    /// Full command string (e.g. `"docker ps"`).
    pub command: String,
    /// Origin (`"AiInvestigation"` or `"AiRemediation"`).
    pub origin: String,
    /// Policy tier (`"Read"`, `"SafeWrite"`, `"RiskyWrite"`).
    pub tier: String,
    /// Optional `AIRun` UUID.
    pub ai_run_id: Option<Uuid>,
    /// Optional `AutoRemediationSuggestion` UUID.
    pub suggestion_id: Option<Uuid>,
    /// Optional command timeout in milliseconds (clamped to `120_000`).
    pub timeout_in_ms: Option<i64>,
    /// Whether write commands are allowed for this request.
    pub allow_writes: bool,
}

/// Outcome of enqueuing a `RunnerJob` onto PostgreSQL for an AI agent.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnqueuedAgentJob {
    /// Inserted `RunnerJob._id`.
    pub job_id: Uuid,
    /// Target `KubernetesAiAgent._id` or `ResourceAiAgent._id`.
    pub target_agent_id: Uuid,
    /// Claim deadline written on the `RunnerJob`.
    pub claim_deadline_at: chrono::DateTime<Utc>,
}

/// Result of testing AI agent access for a Kubernetes cluster or infrastructure resource.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceAiAccessTestResult {
    /// Whether a connected, recently alive AI agent is ready to serve commands.
    pub reachable: bool,
    /// Target agent UUID if found.
    pub agent_id: Option<Uuid>,
    /// Reported agent version if any.
    pub agent_version: Option<String>,
    /// Human-readable status or refusal message.
    pub message: String,
}

pub(super) const READ_ONLY_KUBECTL_VERBS: &[&str] = &[
    "get",
    "describe",
    "logs",
    "events",
    "top",
    "explain",
    "api-resources",
    "cluster-info",
    "version",
    "rollout",
    "auth",
];

pub(crate) fn validate_command_tokens(command: &str) -> Result<Vec<String>, String> {
    let trimmed = command.trim();
    if trimmed.is_empty() {
        return Err("Command cannot be empty.".to_string());
    }
    for forbidden in ["|", ";", "&&", "||", "$(", "`", "\n", "\r", ">", "<"] {
        if trimmed.contains(forbidden) {
            return Err(format!(
                "Shell operator '{forbidden}' is not allowed in AI agent commands."
            ));
        }
    }
    let tokens: Vec<String> = trimmed
        .split_whitespace()
        .map(ToString::to_string)
        .collect();
    if tokens.is_empty() {
        return Err("Command cannot be empty.".to_string());
    }
    if tokens[0].eq_ignore_ascii_case("sudo") || tokens[0].eq_ignore_ascii_case("su") {
        return Err("Privilege escalation commands are refused.".to_string());
    }
    Ok(tokens)
}

pub(super) fn validate_kubectl_command(
    command: &str,
    allow_writes: bool,
) -> Result<(String, Vec<String>), String> {
    let tokens = validate_command_tokens(command)?;
    let (program, args) = if tokens[0] == "kubectl" {
        ("kubectl".to_string(), tokens[1..].to_vec())
    } else {
        ("kubectl".to_string(), tokens)
    };
    let Some(verb) = args.first().map(String::as_str) else {
        return Err("kubectl command requires a subcommand.".to_string());
    };
    let lower_joined = args.join(" ").to_ascii_lowercase();
    if lower_joined.contains("secret") || lower_joined.contains("kubeconfig") {
        return Err("Accessing Kubernetes Secrets via AI kubectl is refused.".to_string());
    }
    if !allow_writes {
        if !READ_ONLY_KUBECTL_VERBS.contains(&verb) {
            return Err(format!(
                "kubectl subcommand '{verb}' is not allowed in read-only mode."
            ));
        }
        if verb == "rollout" {
            let sub = args.get(1).map(String::as_str).unwrap_or("");
            if !matches!(sub, "status" | "history") {
                return Err(format!(
                    "kubectl rollout '{sub}' requires write permission."
                ));
            }
        }
        if verb == "auth" && args.get(1).map(String::as_str) != Some("can-i") {
            return Err("Only 'kubectl auth can-i' is allowed in read-only mode.".to_string());
        }
    }
    Ok((program, args))
}

/// Why an AI command was not queued: Enable AI is off for its project (Node's
/// `AI_COMMANDS_OFF_ENQUEUE_MESSAGE`, AiCommandKillSwitch.ts).
pub const AI_COMMANDS_OFF_ENQUEUE_MESSAGE: &str = "OneUptime AI is turned off for this project (Enable AI, under Project Settings \u{2192} AI \u{2192} AI Features), so this command was not sent to its agent. Turn Enable AI on to let OneUptime AI run commands again.";

pub(super) async fn assert_project_ai_enabled_and_quota(
    pool: &PgPool,
    project_id: Uuid,
    ai_run_id: Option<Uuid>,
) -> Result<(), String> {
    assert_project_ai_enabled_and_quota_counting(pool, project_id, ai_run_id, 0).await
}

/// The same, with `also` commands of the run that left no job (its live cloud reads).
pub(super) async fn assert_project_ai_enabled_and_quota_counting(
    pool: &PgPool,
    project_id: Uuid,
    ai_run_id: Option<Uuid>,
    also: i64,
) -> Result<(), String> {
    let enabled: Option<bool> = sqlx::query_scalar(
        r#"SELECT COALESCE("enableAi", TRUE) FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to verify project AI kill switch: {e}"))?;
    if enabled != Some(true) {
        return Err(AI_COMMANDS_OFF_ENQUEUE_MESSAGE.to_string());
    }
    if let Some(run_id) = ai_run_id {
        let count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "RunnerJob" WHERE "aiRunId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .fetch_one(pool)
        .await
        .map_err(|e| format!("failed to check AI command quota: {e}"))?;
        if count + also >= 25 {
            return Err("AI run command quota exceeded (max 25 commands per run).".to_string());
        }
    }
    Ok(())
}

/// Enqueues a real `"RunnerJob"` in PostgreSQL targeting a connected `"KubernetesAiAgent"`,
/// enforcing the project AI kill switch, per-run quota, kubectl read/write policy, the
/// cluster's own AI settings (`command_switches`), and 2-minute `claimDeadlineAt` (`#14463`
/// Finding 3).
pub async fn enqueue_kubectl_job(
    pool: &PgPool,
    req: EnqueueKubectlJobRequest,
) -> Result<EnqueuedAgentJob, String> {
    assert_project_ai_enabled_and_quota(pool, req.project_id, req.ai_run_id).await?;
    let (program, args) = validate_kubectl_command(&req.command, req.allow_writes)?;
    let switch = command_switches::needed(pool, req.project_id, &req.origin, req.ai_run_id).await?;
    command_switches::check_cluster(pool, req.project_id, req.cluster_id, switch).await?;
    let now = Utc::now();
    let alive_cutoff = now - ChronoDuration::minutes(5);

    let agent_row = sqlx::query(
        r#"SELECT a."_id", c."clusterIdentifier"
           FROM "KubernetesAiAgent" a
           INNER JOIN "KubernetesCluster" c
             ON c."_id" = a."kubernetesClusterId" AND c."deletedAt" IS NULL
           WHERE a."projectId" = $1
             AND a."kubernetesClusterId" = $2
             AND a."deletedAt" IS NULL
             AND a."connectionStatus" = 'connected'
             AND (a."lastAliveAt" IS NULL OR a."lastAliveAt" >= $3)
           ORDER BY a."lastAliveAt" DESC NULLS LAST
           LIMIT 1"#,
    )
    .bind(req.project_id)
    .bind(req.cluster_id)
    .bind(alive_cutoff)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to look up Kubernetes AI agent: {e}"))?;

    let Some(agent_row) = agent_row else {
        return Err(
            "No connected Kubernetes AI Agent is currently online for this cluster.".to_string(),
        );
    };
    let agent_id: Uuid = agent_row
        .try_get("_id")
        .map_err(|e| format!("failed to read KubernetesAiAgent._id: {e}"))?;
    let cluster_identifier: String = agent_row
        .try_get("clusterIdentifier")
        .map_err(|e| format!("failed to read clusterIdentifier: {e}"))?;

    let job_id = Uuid::new_v4();
    let claim_deadline_at = now + ChronoDuration::seconds(AI_RUNNER_JOB_CLAIM_DEADLINE_SECS);
    let timeout_ms = req
        .timeout_in_ms
        .unwrap_or(DEFAULT_AI_COMMAND_TIMEOUT_MS)
        .clamp(1_000, MAX_AI_COMMAND_TIMEOUT_MS);
    let payload = json!({
        "clusterId": req.cluster_id.to_string(),
        "clusterIdentifier": cluster_identifier,
        "program": program,
        "args": args,
        "command": req.command,
        "tier": req.tier,
    });

    let step_id = format!("ai-kubectl-{job_id}");
    sqlx::query(
        r#"INSERT INTO "RunnerJob" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "stepId", "runsOnGlobalRunner",
               "status", "stepType", "origin", "script", "payload",
               "timeoutInMs", "claimDeadlineAt",
               "aiRunId", "autoRemediationSuggestionId",
               "kubernetesClusterId", "targetKubernetesAiAgentId"
           )
           VALUES (
               $1, $2, $2, 1, $3,
               $13, FALSE,
               'Pending', 'Kubectl', $4, $5, $6,
               $7, $8,
               $9, $10,
               $11, $12
           )"#,
    )
    .bind(job_id)
    .bind(now)
    .bind(req.project_id)
    .bind(&req.origin)
    .bind(&req.command)
    .bind(&payload)
    .bind(i32::try_from(timeout_ms).unwrap_or(60_000))
    .bind(claim_deadline_at)
    .bind(req.ai_run_id)
    .bind(req.suggestion_id)
    .bind(req.cluster_id)
    .bind(agent_id)
    .bind(&step_id)
    .execute(pool)
    .await
    .map_err(|e| format!("failed to insert Kubernetes RunnerJob: {e}"))?;

    Ok(EnqueuedAgentJob {
        job_id,
        target_agent_id: agent_id,
        claim_deadline_at,
    })
}

/// A resource command as it is queued: the policy's tier, and the argv the agent runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct JudgedResourceCommand {
    pub(super) tier: String,
    /// The policy's program and arguments, the form its own grammar writes (a cloud command's
    /// canonical words): what the job carries, so the agent reads exactly what was judged.
    pub(super) argv: Option<(String, Vec<String>, String)>,
}

/// The tier a resource command is queued with, judged as the resource's agent will judge it
/// (Node's chokepoint: `InfrastructureInvestigationToolkit` and `ResourceCommandJobRunner` asked
/// `ResourceCommandPolicy` before a job was queued, and the agent asks it again): a command its
/// policy denies, or one that would change something when the request may only read, is never
/// queued, and the tier is the policy's, never the caller's. A type whose policy the agent alone
/// carries (`has_tool_policy` false) is left to the agent. Like Node's job payload
/// (`RunnerJobService`: `program: policy.program, args: policy.args`), the job carries the argv
/// as the policy read it.
pub(super) fn judge_resource_command(
    resource_type: &str,
    command: &str,
    requested_tier: &str,
    allow_writes: bool,
) -> Result<JudgedResourceCommand, String> {
    let Some(resource_type) = ou_resource_policy::AiResourceType::parse(resource_type)
        .filter(|resource_type| ou_resource_policy::has_tool_policy(*resource_type))
    else {
        return Ok(JudgedResourceCommand {
            tier: requested_tier.to_string(),
            argv: None,
        });
    };
    let policy = ou_resource_policy::evaluate_command(resource_type, command);
    let noun = resource_type.info().sentence_name;
    if policy.tier == ou_resource_policy::ResourceCommandTier::Denied {
        return Err(format!(
            "Refused by the {noun} command policy: {}. Nothing was run.",
            policy.reason
        ));
    }
    if !allow_writes && policy.tier != ou_resource_policy::ResourceCommandTier::Read {
        return Err(format!(
            "\"{}\" would change this {noun} ({}) and this is a read-only investigation, so it was NOT run. If a change is the fix, put it in your Suggested next steps for a human.",
            policy.display_command,
            policy.tier.as_str()
        ));
    }
    Ok(JudgedResourceCommand {
        tier: policy.tier.as_str().to_string(),
        argv: Some((policy.program, policy.args, policy.display_command)),
    })
}

/// Enqueues a real `"RunnerJob"` in PostgreSQL targeting a connected `"ResourceAiAgent"`,
/// enforcing the project AI kill switch, per-run quota, command token policy, the resource's
/// own AI settings (`command_switches`), and 2-minute `claimDeadlineAt` (`#14463` Finding 3).
pub async fn enqueue_resource_command_job(
    pool: &PgPool,
    req: EnqueueResourceCommandJobRequest,
) -> Result<EnqueuedAgentJob, String> {
    assert_project_ai_enabled_and_quota(pool, req.project_id, req.ai_run_id).await?;
    let tokens = validate_command_tokens(&req.command)?;
    let program = tokens[0].clone();
    let args = tokens[1..].to_vec();
    let now = Utc::now();
    let alive_cutoff = now - ChronoDuration::minutes(5);

    let agent_row = sqlx::query(
        r#"SELECT "_id", "resourceType", "resourceIdentifier"
           FROM "ResourceAiAgent"
           WHERE "projectId" = $1
             AND "resourceId" = $2
             AND ($3 = '' OR LOWER("resourceType") = LOWER($3))
             AND "deletedAt" IS NULL
             AND "connectionStatus" = 'connected'
             AND ("lastAliveAt" IS NULL OR "lastAliveAt" >= $4)
           ORDER BY "lastAliveAt" DESC NULLS LAST
           LIMIT 1"#,
    )
    .bind(req.project_id)
    .bind(req.resource_id)
    .bind(&req.resource_type)
    .bind(alive_cutoff)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to look up Resource AI agent: {e}"))?;

    let Some(agent_row) = agent_row else {
        return Err(
            "No connected Resource AI Agent is currently online for this resource.".to_string(),
        );
    };
    let agent_id: Uuid = agent_row
        .try_get("_id")
        .map_err(|e| format!("failed to read ResourceAiAgent._id: {e}"))?;
    let resolved_type: String = agent_row
        .try_get("resourceType")
        .map_err(|e| format!("failed to read resourceType: {e}"))?;
    let resource_identifier: Option<String> = agent_row
        .try_get("resourceIdentifier")
        .map_err(|e| format!("failed to read resourceIdentifier: {e}"))?;
    let switch = command_switches::needed(pool, req.project_id, &req.origin, req.ai_run_id).await?;
    command_switches::check_resource(
        pool,
        req.project_id,
        &resolved_type,
        req.resource_id,
        switch,
    )
    .await?;
    let judged = judge_resource_command(&resolved_type, &req.command, &req.tier, req.allow_writes)?;
    let tier = judged.tier;
    let (program, args, command) = judged
        .argv
        .unwrap_or_else(|| (program, args, req.command.clone()));

    let job_id = Uuid::new_v4();
    let claim_deadline_at = now + ChronoDuration::seconds(AI_RUNNER_JOB_CLAIM_DEADLINE_SECS);
    let timeout_ms = req
        .timeout_in_ms
        .unwrap_or(DEFAULT_AI_COMMAND_TIMEOUT_MS)
        .clamp(1_000, MAX_AI_COMMAND_TIMEOUT_MS);
    let payload = json!({
        "resourceType": resolved_type,
        "resourceId": req.resource_id.to_string(),
        "resourceIdentifier": resource_identifier.unwrap_or_default(),
        "program": program,
        "args": args,
        "command": command,
        "tier": tier,
    });

    let step_id = format!("ai-resource-{job_id}");
    sqlx::query(
        r#"INSERT INTO "RunnerJob" (
               "_id", "createdAt", "updatedAt", "version", "projectId",
               "stepId", "runsOnGlobalRunner",
               "status", "stepType", "origin", "script", "payload",
               "timeoutInMs", "claimDeadlineAt",
               "aiRunId", "autoRemediationSuggestionId",
               "resourceType", "resourceId", "targetResourceAiAgentId"
           )
           VALUES (
               $1, $2, $2, 1, $3,
               $14, FALSE,
               'Pending', 'ResourceCommand', $4, $5, $6,
               $7, $8,
               $9, $10,
               $11, $12, $13
           )"#,
    )
    .bind(job_id)
    .bind(now)
    .bind(req.project_id)
    .bind(&req.origin)
    .bind(&req.command)
    .bind(&payload)
    .bind(i32::try_from(timeout_ms).unwrap_or(60_000))
    .bind(claim_deadline_at)
    .bind(req.ai_run_id)
    .bind(req.suggestion_id)
    .bind(&resolved_type)
    .bind(req.resource_id)
    .bind(agent_id)
    .bind(&step_id)
    .execute(pool)
    .await
    .map_err(|e| format!("failed to insert Resource RunnerJob: {e}"))?;

    Ok(EnqueuedAgentJob {
        job_id,
        target_agent_id: agent_id,
        claim_deadline_at,
    })
}

/// Tests whether a Kubernetes cluster or infrastructure resource has a live connected AI agent
/// ready to execute commands (exposed for `ou-domain-core` live clients / test-connection API).
pub async fn test_resource_ai_access(
    pool: &PgPool,
    project_id: Uuid,
    resource_type: &str,
    resource_id: Uuid,
) -> Result<ResourceAiAccessTestResult, String> {
    let alive_cutoff = Utc::now() - ChronoDuration::minutes(5);
    if resource_type.eq_ignore_ascii_case("KubernetesCluster") {
        let row = sqlx::query(
            r#"SELECT "_id", "agentVersion", "connectionStatus", "lastAliveAt"
               FROM "KubernetesAiAgent"
               WHERE "projectId" = $1 AND "kubernetesClusterId" = $2 AND "deletedAt" IS NULL
               ORDER BY "lastAliveAt" DESC NULLS LAST
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(resource_id)
        .fetch_optional(pool)
        .await
        .map_err(|e| format!("failed to check Kubernetes AI agent: {e}"))?;
        let Some(row) = row else {
            return Ok(ResourceAiAccessTestResult {
                reachable: false,
                agent_id: None,
                agent_version: None,
                message: "No Kubernetes AI Agent is registered for this cluster.".to_string(),
            });
        };
        let id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
        let ver: Option<String> = row.try_get("agentVersion").map_err(|e| e.to_string())?;
        let status: String = row.try_get("connectionStatus").map_err(|e| e.to_string())?;
        let last_alive: Option<chrono::DateTime<Utc>> =
            row.try_get("lastAliveAt").map_err(|e| e.to_string())?;
        let online = status == "connected" && last_alive.is_some_and(|t| t >= alive_cutoff);
        return Ok(ResourceAiAccessTestResult {
            reachable: online,
            agent_id: Some(id),
            agent_version: ver,
            message: if online {
                "Kubernetes AI Agent is connected and reachable.".to_string()
            } else {
                "Kubernetes AI Agent is registered but currently offline.".to_string()
            },
        });
    }

    let row = sqlx::query(
        r#"SELECT "_id", "agentVersion", "connectionStatus", "lastAliveAt"
           FROM "ResourceAiAgent"
           WHERE "projectId" = $1
             AND "resourceId" = $2
             AND ($3 = '' OR LOWER("resourceType") = LOWER($3))
             AND "deletedAt" IS NULL
           ORDER BY "lastAliveAt" DESC NULLS LAST
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(resource_id)
    .bind(resource_type)
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to check Resource AI agent: {e}"))?;
    let Some(row) = row else {
        return Ok(ResourceAiAccessTestResult {
            reachable: false,
            agent_id: None,
            agent_version: None,
            message: format!(
                "No Resource AI Agent is registered for {resource_type} {resource_id}."
            ),
        });
    };
    let id: Uuid = row.try_get("_id").map_err(|e| e.to_string())?;
    let ver: Option<String> = row.try_get("agentVersion").map_err(|e| e.to_string())?;
    let status: String = row.try_get("connectionStatus").map_err(|e| e.to_string())?;
    let last_alive: Option<chrono::DateTime<Utc>> =
        row.try_get("lastAliveAt").map_err(|e| e.to_string())?;
    let online = status == "connected" && last_alive.is_some_and(|t| t >= alive_cutoff);
    Ok(ResourceAiAccessTestResult {
        reachable: online,
        agent_id: Some(id),
        agent_version: ver,
        message: if online {
            format!("Resource AI Agent for {resource_type} is connected and reachable.")
        } else {
            format!("Resource AI Agent for {resource_type} is registered but currently offline.")
        },
    })
}
