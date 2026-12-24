//! ClickHouse readonly HTTP query client and PostgreSQL `RunnerJob` agent dispatch.

use super::*;
use crate::auto_remediation::cloud_targets::{check_change, ChangeCheck, NAME_IT_AS_LISTED};
use crate::command_switches;
use crate::judged_command::JudgedCommand;
use crate::run_shared::{CommandTime, MIN_TIMEOUT_MS};
use async_trait::async_trait;
use bytes::Bytes;
use chrono::{Duration as ChronoDuration, Utc};
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_http_kit::{send_pinned_request_direct, AllowlistEntry, RetryConfig, SsrfPolicy};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool, Row};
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

/// Where a command an investigation reads with comes from (`RunnerJobOrigin.AiInvestigation`).
pub(crate) const INVESTIGATION_ORIGIN: &str = "AiInvestigation";
/// What a job of a cluster's agent runs (`RunbookStepType.Kubectl`).
const KUBECTL_STEP: &str = "Kubectl";
/// What a job of a resource's agent runs (`RunbookStepType.ResourceCommand`).
const RESOURCE_COMMAND_STEP: &str = "ResourceCommand";

/// Why an AI command was not queued: Enable AI is off for its project (Node's
/// `AI_COMMANDS_OFF_ENQUEUE_MESSAGE`, AiCommandKillSwitch.ts).
pub const AI_COMMANDS_OFF_ENQUEUE_MESSAGE: &str = "OneUptime AI is turned off for this project (Enable AI, under Project Settings \u{2192} AI \u{2192} AI Features), so this command was not sent to its agent. Turn Enable AI on to let OneUptime AI run commands again.";

/// Refuses a command while Enable AI is off for its project.
pub(super) async fn assert_project_ai_enabled(
    pool: &PgPool,
    project_id: Uuid,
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
    Ok(())
}

/// The most commands a project's investigations queue in an hour on its clusters, and as many on
/// its other resources (`MAX_AI_INVESTIGATION_COMMANDS_PER_HOUR`).
const MAX_INVESTIGATION_COMMANDS_PER_HOUR: i64 = 240;

/// Refuses a command of `lane` - `Kubectl` or `ResourceCommand` - once the project's
/// investigations have queued as many in the last hour as they may. `connection`'s transaction
/// holds the lane until the command is queued: of two runs at once, one waits for the other's.
///
/// What a fix asks for itself has limits of its own, and a connection test belongs to no run:
/// neither is counted here.
async fn hold_to_the_hour(
    connection: &mut PgConnection,
    project_id: Uuid,
    lane: &str,
) -> Result<(), String> {
    let read = |e: sqlx::Error| format!("failed to count the AI commands of the last hour: {e}");
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(format!("ai-investigation-commands:{lane}:{project_id}"))
        .execute(&mut *connection)
        .await
        .map_err(read)?;
    let in_the_last_hour: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "RunnerJob"
           WHERE "projectId" = $1 AND "origin" = $2 AND "stepType" = $3 AND "createdAt" > $4
             AND "aiRunId" IS NOT NULL AND "autoRemediationSuggestionId" IS NULL
             AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(INVESTIGATION_ORIGIN)
    .bind(lane)
    .bind(Utc::now() - ChronoDuration::hours(1))
    .fetch_one(&mut *connection)
    .await
    .map_err(read)?;
    if in_the_last_hour < MAX_INVESTIGATION_COMMANDS_PER_HOUR {
        return Ok(());
    }
    let (on, further) = match lane {
        KUBECTL_STEP => ("", "cluster"),
        _ => (" on its infrastructure", "infrastructure"),
    };
    Err(format!(
        "This project has run {in_the_last_hour} AI investigation commands{on} in the last hour, which is its limit ({MAX_INVESTIGATION_COMMANDS_PER_HOUR}). No further {further} commands can run this hour."
    ))
}

/// How long a command that asks for `asked_ms` may run, in milliseconds.
pub(crate) fn command_timeout_ms(asked_ms: Option<i64>) -> i64 {
    asked_ms
        .unwrap_or(DEFAULT_AI_COMMAND_TIMEOUT_MS)
        .clamp(MIN_TIMEOUT_MS, MAX_AI_COMMAND_TIMEOUT_MS)
}

/// The job of a command its policy lets run, for the agent that runs it.
struct NewJob<'a> {
    project_id: Uuid,
    origin: &'a str,
    command: &'a str,
    payload: Value,
    ai_run_id: Option<Uuid>,
    suggestion_id: Option<Uuid>,
    /// The kind of the resource it runs on; none for a cluster.
    resource_type: Option<&'a str>,
    /// The cluster or resource it runs on.
    place: Uuid,
    agent: Uuid,
    time: CommandTime,
}

impl NewJob<'_> {
    /// Queues it, held to the limit of an hour when an investigation asks for it.
    async fn queue(self, pool: &PgPool) -> Result<EnqueuedAgentJob, String> {
        let insert = |e: sqlx::Error| format!("failed to queue the command: {e}");
        let on_a_cluster = self.resource_type.is_none();
        let (lane, step) = if on_a_cluster {
            (KUBECTL_STEP, "kubectl")
        } else {
            (RESOURCE_COMMAND_STEP, "resource")
        };
        let mut transaction = pool.begin().await.map_err(insert)?;
        let is_an_investigations = self.origin == INVESTIGATION_ORIGIN
            && self.ai_run_id.is_some()
            && self.suggestion_id.is_none();
        if is_an_investigations {
            hold_to_the_hour(&mut transaction, self.project_id, lane).await?;
        }
        let job_id = Uuid::new_v4();
        let now = Utc::now();
        let claim_deadline_at = now + ChronoDuration::milliseconds(self.time.claim_window_ms);
        sqlx::query(
            r#"INSERT INTO "RunnerJob" (
                   "_id", "createdAt", "updatedAt", "version", "projectId", "stepId",
                   "runsOnGlobalRunner", "status", "stepType", "origin", "script", "payload",
                   "timeoutInMs", "claimDeadlineAt", "aiRunId", "autoRemediationSuggestionId",
                   "kubernetesClusterId", "targetKubernetesAiAgentId",
                   "resourceType", "resourceId", "targetResourceAiAgentId"
               )
               VALUES ($1, $2, $2, 1, $3, $4, FALSE, 'Pending', $5, $6, $7, $8, $9, $10, $11, $12,
                       $13, $14, $15, $16, $17)"#,
        )
        .bind(job_id)
        .bind(now)
        .bind(self.project_id)
        .bind(format!("ai-{step}-{job_id}"))
        .bind(lane)
        .bind(self.origin)
        .bind(self.command)
        .bind(&self.payload)
        .bind(i32::try_from(self.time.timeout_ms).unwrap_or(60_000))
        .bind(claim_deadline_at)
        .bind(self.ai_run_id)
        .bind(self.suggestion_id)
        .bind(on_a_cluster.then_some(self.place))
        .bind(on_a_cluster.then_some(self.agent))
        .bind(self.resource_type)
        .bind((!on_a_cluster).then_some(self.place))
        .bind((!on_a_cluster).then_some(self.agent))
        .execute(&mut *transaction)
        .await
        .map_err(insert)?;
        transaction.commit().await.map_err(insert)?;
        Ok(EnqueuedAgentJob {
            job_id,
            target_agent_id: self.agent,
            claim_deadline_at,
        })
    }
}

/// Enqueues a real `"RunnerJob"` in PostgreSQL targeting a connected `"KubernetesAiAgent"`,
/// enforcing the project AI kill switch, the kubectl read/write policy, the cluster's own AI
/// settings (`command_switches`) and an investigation's limit of an hour, with a minute for the
/// agent to take it (`#14463` Finding 3).
pub async fn enqueue_kubectl_job(
    pool: &PgPool,
    req: EnqueueKubectlJobRequest,
) -> Result<EnqueuedAgentJob, String> {
    let time = CommandTime::whole(command_timeout_ms(req.timeout_in_ms));
    enqueue_kubectl_job_for(pool, req, time).await
}

/// The same, with the `time` its agent has to take and to run it.
pub(crate) async fn enqueue_kubectl_job_for(
    pool: &PgPool,
    req: EnqueueKubectlJobRequest,
    time: CommandTime,
) -> Result<EnqueuedAgentJob, String> {
    assert_project_ai_enabled(pool, req.project_id).await?;
    let judged = JudgedCommand::of_kubectl_typed_for_a_shell(&req.command)
        .map_err(|reason| format!("Refused by the kubectl policy: {reason}. Nothing was run."))?;
    let judged = if req.allow_writes {
        judged
    } else {
        judged.that_only_reads("the cluster")?
    };
    let switch = command_switches::needed(pool, req.project_id, &req.origin, req.ai_run_id).await?;
    command_switches::check_cluster(pool, req.project_id, req.cluster_id, switch).await?;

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
    .bind(Utc::now() - ChronoDuration::minutes(5))
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to look up Kubernetes AI agent: {e}"))?;

    let Some(agent_row) = agent_row else {
        return Err(
            "No connected Kubernetes AI Agent is currently online for this cluster.".to_string(),
        );
    };
    let agent: Uuid = agent_row
        .try_get("_id")
        .map_err(|e| format!("failed to read KubernetesAiAgent._id: {e}"))?;
    let cluster_identifier: String = agent_row
        .try_get("clusterIdentifier")
        .map_err(|e| format!("failed to read clusterIdentifier: {e}"))?;
    let job = NewJob {
        project_id: req.project_id,
        origin: &req.origin,
        command: &req.command,
        payload: judged.into_payload(json!({
            "clusterId": req.cluster_id.to_string(),
            "clusterIdentifier": cluster_identifier,
        })),
        ai_run_id: req.ai_run_id,
        suggestion_id: req.suggestion_id,
        resource_type: None,
        place: req.cluster_id,
        agent,
        time,
    };
    job.queue(pool).await
}

/// Enqueues a real `"RunnerJob"` in PostgreSQL targeting a connected `"ResourceAiAgent"`,
/// enforcing the project AI kill switch, the resource's command policy, its own AI settings
/// (`command_switches`) and an investigation's limit of an hour, with a minute for the agent to
/// take it (`#14463` Finding 3).
pub async fn enqueue_resource_command_job(
    pool: &PgPool,
    req: EnqueueResourceCommandJobRequest,
) -> Result<EnqueuedAgentJob, String> {
    let time = CommandTime::whole(command_timeout_ms(req.timeout_in_ms));
    enqueue_resource_command_job_for(pool, req, time).await
}

/// The same, with the `time` its agent has to take and to run it.
pub(crate) async fn enqueue_resource_command_job_for(
    pool: &PgPool,
    req: EnqueueResourceCommandJobRequest,
    time: CommandTime,
) -> Result<EnqueuedAgentJob, String> {
    assert_project_ai_enabled(pool, req.project_id).await?;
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
    .bind(Utc::now() - ChronoDuration::minutes(5))
    .fetch_optional(pool)
    .await
    .map_err(|e| format!("failed to look up Resource AI agent: {e}"))?;

    let Some(agent_row) = agent_row else {
        return Err(
            "No connected Resource AI Agent is currently online for this resource.".to_string(),
        );
    };
    let agent: Uuid = agent_row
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
    let kind = ou_resource_policy::AiResourceType::parse(&resolved_type).ok_or_else(|| {
        format!("A resource command needs a resource type; \"{resolved_type}\" is not one.")
    })?;
    let noun = kind.info().sentence_name;
    // What the policy denies is never queued, and nothing is changed for an investigation (Node's
    // `InfrastructureInvestigationToolkit`).
    let judged = JudgedCommand::of_resource(kind, &req.command).map_err(|reason| {
        format!("Refused by the {noun} command policy: {reason}. Nothing was run.")
    })?;
    let judged = if req.allow_writes {
        judged
    } else {
        judged.that_only_reads(&format!("this {noun}"))?
    };
    // A dry run in a cloud account names what the change it checks could change there.
    match check_change(pool, req.project_id, kind, req.resource_id, &req.command).await {
        Ok(ChangeCheck::NoChange | ChangeCheck::Listed(_)) => {}
        Ok(ChangeCheck::Refused(why)) => {
            return Err(format!("{why} {NAME_IT_AS_LISTED} Nothing was run."));
        }
        Err(error) => return Err(format!("failed to read the {noun}'s inventory: {error}")),
    }
    let job = NewJob {
        project_id: req.project_id,
        origin: &req.origin,
        command: &req.command,
        payload: judged.into_payload(json!({
            "resourceType": resolved_type,
            "resourceId": req.resource_id.to_string(),
            "resourceIdentifier": resource_identifier.unwrap_or_default(),
        })),
        ai_run_id: req.ai_run_id,
        suggestion_id: req.suggestion_id,
        resource_type: Some(&resolved_type),
        place: req.resource_id,
        agent,
        time,
    };
    job.queue(pool).await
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
