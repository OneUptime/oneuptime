//! PostgreSQL persistence store (`PgRunbookStore`) and server state builder
//! (`PgRunbookServerState`) backed by Node's exact PostgreSQL schema:
//! `"Runbook"`, `"RunbookExecution"`, `"Runner"`, `"RunnerJob"`,
//! `"KubernetesCluster"`, `"KubernetesAiAgent"`, `"ResourceAiAgent"`,
//! `"ExternalMcpServer"`, `"TelemetryIngestionKey"`, and `"RunbookSecret"`.

use crate::engine::{
    DefaultWorkerStepExecutor, PgRunbookQueueDispatcher, Runbook, RunbookExecution,
    RunbookExecutionEngine, RunbookExecutionStatus, RunbookStep, RunbookStepExecutionState,
    RunbookTriggerType, RunnerConnectionStatus, WorkerStepExecutor, DEFAULT_CLAIM_TIMEOUT_MS,
};
use crate::governance::{
    RunbookStepType, RunnerJob, RunnerJobOrigin, RunnerJobResult, RunnerJobStatus, JOB_LEASE_MS,
};
use crate::server_api::{
    ExternalMcpServerConfig, RegisteredKubernetesAiAgent, RegisteredResourceAiAgent,
    RegisteredRunner, RunbookServerState, RunnerCapabilitySet, ServerSecurityConfig,
};
use crate::variables::{RunbookVariableRecord, RunbookVariableReference, RunbookVariableScope};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_base_api::AuthResolver;
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use ou_crypto::{decrypt_with_rotation, encrypt, timing_safe_equal};
use ou_jobs::PgJobQueue;
use ou_model_hooks::resource_feeds::write_discovered_line_in;
use ou_model_hooks::resource_rules::apply_rules_to_discovered_resource;
use ou_security::RateLimitStore;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row as _};
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::sync::Arc;
use thiserror::Error;
use uuid::Uuid;

/// Errors raised by [`PgRunbookStore`].
#[derive(Debug, Error)]
pub enum PgRunbookStoreError {
    /// Database error from `sqlx`.
    #[error("postgres runbook store error: {0}")]
    Database(#[from] sqlx::Error),
    /// JSON serialization/deserialization error.
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
}

/// How many of one project's jobs global Runners hold at once, at most
/// (`MAX_GLOBAL_RUNNER_JOBS_PER_PROJECT`), so no project keeps them to itself.
pub const MAX_GLOBAL_RUNNER_JOBS_PER_PROJECT: i64 = 3;

/// The advisory lock every global Runner's claim takes (`GLOBAL_RUNNER_CLAIM_LOCK_KEY`).
const GLOBAL_RUNNER_CLAIM_LOCK_KEY: &str = "global-runner-claim";

/// Computes lowercase SHA-256 hex digest of `secret` (matching Node's `keyHash` / `secretKeyHash`).
pub fn sha256_hex(secret: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(secret.as_bytes());
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Maximum accepted character length for a Cloud AI Agent key (`CLOUD_AI_AGENT_KEY_MAX_LENGTH`).
pub const CLOUD_AI_AGENT_KEY_MAX_LENGTH: usize = 128;
/// Required hex length of the random secret portion of a Cloud AI Agent key.
const CLOUD_AI_AGENT_KEY_SECRET_LENGTH: usize = 64;
/// Lifetime of a pending Cloud AI Agent key before it expires (24 hours).
const CLOUD_AI_AGENT_PENDING_KEY_LIFETIME_HOURS: i64 = 24;

/// Successful authentication of a `ouca_<cloudAccountId>_<64-hex>` Cloud AI Agent key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloudAiAgentAuthResult {
    /// Owning project ID.
    pub project_id: Uuid,
    /// Bound `CloudAccount._id`.
    pub cloud_account_id: Uuid,
    /// Cloud provider (`"AWS"`, `"Azure"`, `"GCP"`, etc.).
    pub provider: String,
    /// Cloud provider's native account identifier.
    pub account_id: String,
}

/// Parses a `ouca_<cloudAccountId>_<64-lowercase-hex>` Cloud AI Agent key (`CloudAiAgentKey.ts`).
pub fn parse_cloud_ai_agent_key(raw: &str) -> Option<(Uuid, &str)> {
    if raw.is_empty() || raw.len() > CLOUD_AI_AGENT_KEY_MAX_LENGTH {
        return None;
    }
    let trimmed = raw.trim();
    let mut parts = trimmed.split('_');
    let prefix = parts.next()?;
    let id_part = parts.next()?;
    let secret_part = parts.next()?;
    if parts.next().is_some() || prefix != "ouca" {
        return None;
    }
    if id_part != id_part.to_ascii_lowercase() {
        return None;
    }
    let cloud_account_id = Uuid::parse_str(id_part).ok()?;
    if secret_part.len() != CLOUD_AI_AGENT_KEY_SECRET_LENGTH
        || !secret_part
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return None;
    }
    Some((cloud_account_id, secret_part))
}

/// Deterministic UUID for an in-memory cluster identity when no PostgreSQL `KubernetesCluster` row exists.
pub fn deterministic_cluster_uuid(project_id: Uuid, cluster_identifier: &str) -> Uuid {
    let mut digest = Sha256::new();
    digest.update(format!("k8s-cluster:{project_id}:{cluster_identifier}").as_bytes());
    let hash = digest.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hash[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

/// Deterministic UUID for a resource identity when no explicit resource UUID is supplied.
pub fn deterministic_resource_uuid(
    project_id: Uuid,
    resource_type: &str,
    resource_identifier: &str,
) -> Uuid {
    let mut digest = Sha256::new();
    digest.update(format!("{project_id}:{resource_type}:{resource_identifier}").as_bytes());
    let hash = digest.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&hash[..16]);
    Uuid::from_bytes(bytes)
}

/// The resource type a Database Agent registers as.
pub const DATABASE_SERVER_RESOURCE_TYPE: &str = "DatabaseServer";

/// How the row of each type of resource an AI agent serves is found by what the agent calls it
/// (Node's `findOrCreateByIdentity`): the name or identifier its telemetry reports, and a cloud
/// account by its cloud and id.
const AGENT_RESOURCE_STATEMENTS: &[(&str, &str)] = &[
    (
        "Host",
        r#"SELECT "_id" FROM "Host" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND LOWER("hostIdentifier") = LOWER($2) ORDER BY "createdAt" ASC LIMIT 1"#,
    ),
    (
        "DockerHost",
        r#"SELECT "_id" FROM "DockerHost" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND LOWER("hostIdentifier") = LOWER($2) ORDER BY "createdAt" ASC LIMIT 1"#,
    ),
    (
        "PodmanHost",
        r#"SELECT "_id" FROM "PodmanHost" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND LOWER("hostIdentifier") = LOWER($2) ORDER BY "createdAt" ASC LIMIT 1"#,
    ),
    (
        "DockerSwarmCluster",
        r#"SELECT "_id" FROM "DockerSwarmCluster" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND LOWER("name") = LOWER($2) ORDER BY "createdAt" ASC LIMIT 1"#,
    ),
    (
        "ProxmoxCluster",
        r#"SELECT "_id" FROM "ProxmoxCluster" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND LOWER("name") = LOWER($2) ORDER BY "createdAt" ASC LIMIT 1"#,
    ),
    (
        "VMwareVCenter",
        r#"SELECT "_id" FROM "VMwareVCenter" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND LOWER("name") = LOWER($2) ORDER BY "createdAt" ASC LIMIT 1"#,
    ),
    (
        "CephCluster",
        r#"SELECT "_id" FROM "CephCluster" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND LOWER("name") = LOWER($2) ORDER BY "createdAt" ASC LIMIT 1"#,
    ),
    (
        "OpenStackCloud",
        r#"SELECT "_id" FROM "OpenStackCloud" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND LOWER("name") = LOWER($2) ORDER BY "createdAt" ASC LIMIT 1"#,
    ),
    (
        "XcpNgPool",
        r#"SELECT "_id" FROM "XcpNgPool" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND (LOWER("poolIdentifier") = LOWER($2) OR LOWER("name") = LOWER($2)) ORDER BY (LOWER("poolIdentifier") = LOWER($2)) DESC NULLS LAST, "createdAt" ASC LIMIT 1"#,
    ),
    (
        "AwsAccount",
        r#"SELECT "_id" FROM "CloudAccount" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "provider" = 'aws' AND "accountId" = $2 ORDER BY "createdAt" ASC LIMIT 1"#,
    ),
    (
        "AzureSubscription",
        r#"SELECT "_id" FROM "CloudAccount" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "provider" = 'azure' AND LOWER("accountId") = LOWER($2) ORDER BY "createdAt" ASC LIMIT 1"#,
    ),
    (
        "GoogleCloudProject",
        r#"SELECT "_id" FROM "CloudAccount" WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "provider" = 'gcp' AND "accountId" = $2 ORDER BY "createdAt" ASC LIMIT 1"#,
    ),
];

/// The default port of each engine the Database Agent ships a configuration for
/// (`getDefaultDatabasePort`).
fn default_database_port(system: &str) -> Option<u16> {
    match system {
        "postgresql" | "postgres" | "pg" | "pgsql" => Some(5432),
        "mysql" | "mariadb" | "percona" => Some(3306),
        "redis" | "valkey" | "keydb" | "dragonfly" => Some(6379),
        "mongodb" | "mongo" => Some(27017),
        "microsoft.sql_server" | "sqlserver" | "sql_server" | "mssql" => Some(1433),
        "oracle.db" | "oracle" | "oracledb" => Some(1521),
        "elasticsearch" | "opensearch" => Some(9200),
        "memcached" => Some(11211),
        _ => None,
    }
}

/// The endpoint a Database Agent's identity names (`<system>|<address>[:<port>]`,
/// `parseDatabaseEndpointIdentity`), as `DatabaseServerEndpoint` keeps it: the host lower-cased,
/// with its port or its engine's default one, an IPv6 address in brackets.
pub fn database_endpoint_of_identity(identifier: &str) -> Option<String> {
    let (system, address) = identifier.split_once('|')?;
    let system = system.trim().to_lowercase();
    let address = address.trim().to_lowercase();
    if system.is_empty() || address.is_empty() || address.contains('|') {
        return None;
    }
    let (host, port) = if let Some(rest) = address.strip_prefix('[') {
        let (inside, after) = rest.split_once(']')?;
        (format!("[{inside}]"), after.strip_prefix(':'))
    } else {
        match address.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') => (host.to_string(), Some(port)),
            Some(_) => (format!("[{address}]"), None),
            None => (address.clone(), None),
        }
    };
    let host = host.trim_end_matches('.');
    if host.is_empty() {
        return None;
    }
    let port = match port.filter(|port| !port.is_empty()) {
        Some(port) => Some(port.parse::<u16>().ok().filter(|port| *port > 0)?),
        None => default_database_port(&system),
    };
    Some(match port {
        Some(port) => format!("{host}:{port}"),
        None => host.to_string(),
    })
}

fn slug_for(name: &str, id: Uuid) -> String {
    let mut slug: String = name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    while slug.contains("--") {
        slug = slug.replace("--", "-");
    }
    let trimmed = slug.trim_matches('-');
    let prefix: String = trimmed.chars().take(60).collect();
    let suffix = id.simple().to_string();
    let short_suffix = &suffix[..8];
    if prefix.is_empty() {
        format!("item-{short_suffix}")
    } else {
        format!("{prefix}-{short_suffix}")
    }
}

fn execution_status_to_str(status: RunbookExecutionStatus) -> &'static str {
    status.as_wire_str()
}

fn execution_status_from_str(raw: &str) -> RunbookExecutionStatus {
    RunbookExecutionStatus::from_wire_str(raw).unwrap_or(RunbookExecutionStatus::Scheduled)
}

fn trigger_type_from_str(raw: Option<&str>) -> RunbookTriggerType {
    match raw.unwrap_or("Manual") {
        "Webhook" => RunbookTriggerType::Webhook,
        "Schedule" => RunbookTriggerType::Schedule,
        "Incident" => RunbookTriggerType::Incident,
        "Alert" => RunbookTriggerType::Alert,
        "ScheduledMaintenance" => RunbookTriggerType::ScheduledMaintenance,
        "Workflow" => RunbookTriggerType::Workflow,
        _ => RunbookTriggerType::Manual,
    }
}

fn connection_status_to_str(status: RunnerConnectionStatus) -> &'static str {
    match status {
        RunnerConnectionStatus::Connected => "connected",
        RunnerConnectionStatus::Disconnected => "disconnected",
    }
}

fn connection_status_from_str(raw: Option<&str>) -> RunnerConnectionStatus {
    match raw.map(str::to_ascii_lowercase).as_deref() {
        Some("connected") => RunnerConnectionStatus::Connected,
        _ => RunnerConnectionStatus::Disconnected,
    }
}

fn step_type_to_str(step_type: RunbookStepType) -> &'static str {
    match step_type {
        RunbookStepType::Manual => "Manual",
        RunbookStepType::HttpRequest => "HttpRequest",
        RunbookStepType::Ai => "AI",
        RunbookStepType::JavaScript => "JavaScript",
        RunbookStepType::Bash => "Bash",
        RunbookStepType::Ssh => "SSH",
        RunbookStepType::Kubernetes => "Kubernetes",
        RunbookStepType::Kubectl => "Kubectl",
        RunbookStepType::McpProxy => "McpProxy",
        RunbookStepType::ResourceCommand => "ResourceCommand",
    }
}

fn step_type_from_str(raw: &str) -> RunbookStepType {
    match raw {
        "Manual" => RunbookStepType::Manual,
        "HttpRequest" => RunbookStepType::HttpRequest,
        "AI" | "Ai" => RunbookStepType::Ai,
        "JavaScript" => RunbookStepType::JavaScript,
        "Bash" => RunbookStepType::Bash,
        "SSH" | "Ssh" => RunbookStepType::Ssh,
        "Kubernetes" => RunbookStepType::Kubernetes,
        "Kubectl" => RunbookStepType::Kubectl,
        "McpProxy" => RunbookStepType::McpProxy,
        "ResourceCommand" => RunbookStepType::ResourceCommand,
        _ => RunbookStepType::Bash,
    }
}

fn job_status_to_str(status: RunnerJobStatus) -> &'static str {
    status.as_str()
}

fn job_status_from_str(raw: &str) -> RunnerJobStatus {
    RunnerJobStatus::from_wire_str(raw).unwrap_or(RunnerJobStatus::Pending)
}

fn job_origin_to_str(origin: RunnerJobOrigin) -> &'static str {
    match origin {
        RunnerJobOrigin::Runbook => "Runbook",
        RunnerJobOrigin::AiRemediation => "AiRemediation",
        RunnerJobOrigin::AiInvestigation => "AiInvestigation",
    }
}

fn job_origin_from_str(raw: &str) -> RunnerJobOrigin {
    match raw {
        "AiRemediation" => RunnerJobOrigin::AiRemediation,
        "AiInvestigation" => RunnerJobOrigin::AiInvestigation,
        _ => RunnerJobOrigin::Runbook,
    }
}

/// Result of resolving which Runner executes a runbook step (`RunnerChoice.ts`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StepRunnerResolution {
    /// Dispatch to an explicit or project-default Runner of the project.
    Custom(Uuid),
    /// Dispatch to the server's shared Global Runners (`runner_id = None`).
    Global,
    /// Step cannot be dispatched; fail with Node's exact `describeRunnerChoiceRefusal` sentence.
    Refused(String),
}

/// Prefix of OpenSSL / `SaltedAES` base64 ciphertext (`base64("Salted__")`).
const SALTED_AES_PREFIX: &str = "U2FsdGVkX1";

/// A telemetry ingestion key presented to register an agent: the project it is of, its type
/// (`Server`, `Browser`, `Mobile`), the service it is pinned to, if any, and the requests a
/// minute it may make (`TelemetryIngestionKeyPolicy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PresentedIngestKey {
    /// The key's own id (`TelemetryIngestionKey._id`), what its requests are counted under.
    pub id: Option<Uuid>,
    /// The key's project.
    pub project_id: Uuid,
    /// `TelemetryIngestionKey.keyType`; none on keys made before types, which are server keys.
    pub key_type: Option<String>,
    /// `TelemetryIngestionKey.pinnedServiceName`, when the key is held to one service.
    pub pinned_service_name: Option<String>,
    /// `TelemetryIngestionKey.requestsPerMinuteLimit`, when its owner set one.
    pub requests_per_minute_limit: Option<i64>,
}

impl PresentedIngestKey {
    fn of_row(project_id: Uuid, row: &sqlx::postgres::PgRow) -> Self {
        let text = |column: &str| {
            row.try_get::<Option<String>, _>(column)
                .ok()
                .flatten()
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty())
        };
        Self {
            id: row.try_get::<Option<Uuid>, _>("_id").ok().flatten(),
            project_id,
            key_type: text("keyType"),
            pinned_service_name: text("pinnedServiceName"),
            requests_per_minute_limit: row
                .try_get::<Option<i32>, _>("requestsPerMinuteLimit")
                .ok()
                .flatten()
                .map(i64::from),
        }
    }
}

/// The AI agents a registration makes rows of, each kept in a table of its own
/// (`KubernetesAiAgent`, `ResourceAiAgent`), whose rows an ingestion key may create only so many
/// of (`MAX_*_AI_AGENTS_PER_PROJECT`, `MAX_NEW_*_AI_AGENTS_PER_PROJECT_PER_HOUR`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiAgentTable {
    /// `KubernetesAiAgent`: one per cluster.
    Kubernetes,
    /// `ResourceAiAgent`: one per resource, of every resource type together.
    Resource,
}

impl AiAgentTable {
    fn counts_sql(self) -> &'static str {
        match self {
            Self::Kubernetes => {
                r#"SELECT COUNT(*) AS "total", COUNT(*) FILTER (WHERE "createdAt" > $2) AS "lastHour"
                   FROM "KubernetesAiAgent" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#
            }
            Self::Resource => {
                r#"SELECT COUNT(*) AS "total", COUNT(*) FILTER (WHERE "createdAt" > $2) AS "lastHour"
                   FROM "ResourceAiAgent" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#
            }
        }
    }
}

/// PostgreSQL-backed store for Runbooks, Executions, Runners, RunnerJobs,
/// Kubernetes AI Agents, Resource AI Agents, External MCP Servers, Telemetry
/// Ingestion Keys, Runbook Variables, and Runbook Secrets.
#[derive(Clone)]
pub struct PgRunbookStore {
    pool: PgPool,
    encryption_secret: Option<String>,
    previous_encryption_secret: Option<String>,
}

/// Encryption secrets are never printed in `{:?}` output (#13915).
impl fmt::Debug for PgRunbookStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgRunbookStore")
            .field("pool", &self.pool)
            .field(
                "encryption_secret_set",
                &self
                    .encryption_secret
                    .as_deref()
                    .is_some_and(|s| !s.is_empty()),
            )
            .field(
                "previous_encryption_secret_set",
                &self
                    .previous_encryption_secret
                    .as_deref()
                    .is_some_and(|s| !s.is_empty()),
            )
            .finish_non_exhaustive()
    }
}

impl PgRunbookStore {
    /// Creates a new `PgRunbookStore` bound to `pool`, reading `ENCRYPTION_SECRET` and
    /// `ENCRYPTION_SECRET_PREVIOUS` via `ou_config::EnvSource` when set.
    pub fn new(pool: PgPool) -> Self {
        let env = EnvSource::from_process_env().unwrap_or_default();
        let encryption_secret = env.encryption_secret().or_else(|| {
            env.get("ONEUPTIME_SECRET")
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned)
        });
        let previous_encryption_secret = env.previous_encryption_secret();
        Self {
            pool,
            encryption_secret,
            previous_encryption_secret,
        }
    }

    /// Sets the `ENCRYPTION_SECRET` used to encrypt/decrypt `"RunbookVariable"."secretValue"`.
    pub fn with_encryption_secret(mut self, secret: impl Into<String>) -> Self {
        let s = secret.into();
        self.encryption_secret = (!s.is_empty()).then_some(s);
        self
    }

    /// Sets current and previous encryption secrets for key-rotation decryption.
    pub fn with_encryption_secrets(
        mut self,
        current: impl Into<String>,
        previous: Option<String>,
    ) -> Self {
        let s = current.into();
        self.encryption_secret = (!s.is_empty()).then_some(s);
        self.previous_encryption_secret = previous.filter(|p| !p.is_empty());
        self
    }

    fn encrypt_secret_column(&self, plaintext: &str) -> String {
        if plaintext.is_empty() || plaintext.starts_with(SALTED_AES_PREFIX) {
            return plaintext.to_string();
        }
        match self.encryption_secret.as_deref() {
            Some(secret) => encrypt(plaintext, secret),
            None => plaintext.to_string(),
        }
    }

    fn decrypt_secret_column(&self, stored: Option<String>) -> Option<String> {
        let raw = stored?;
        if raw.is_empty() {
            return Some(String::new());
        }
        if raw.starts_with(SALTED_AES_PREFIX) {
            let current = self.encryption_secret.as_deref()?;
            return decrypt_with_rotation(
                &raw,
                current,
                self.previous_encryption_secret.as_deref(),
            )
            .ok();
        }
        Some(raw)
    }

    /// Returns a reference to the underlying PostgreSQL pool.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    // ========================================================================
    // Runbook (`"Runbook"`)
    // ========================================================================

    /// Reads a non-deleted `Runbook` by ID.
    pub async fn get_runbook(&self, id: Uuid) -> Result<Option<Runbook>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "name", "isEnabled", "isWebhookEnabled",
                   "webhookSecretKey", "steps", "scheduleNextRunAt"
            FROM "Runbook"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let steps_json: Option<Value> = row.try_get("steps")?;
        let steps: Vec<RunbookStep> = match steps_json {
            Some(Value::Array(arr)) => {
                serde_json::from_value(Value::Array(arr)).map_err(|err| {
                    tracing::error!(
                        runbook_id = %id,
                        error = %err,
                        "failed to deserialize Runbook.steps JSON from PostgreSQL"
                    );
                    PgRunbookStoreError::Json(err)
                })?
            }
            Some(Value::Null) | None => Vec::new(),
            Some(other) => {
                tracing::error!(
                    runbook_id = %id,
                    "unexpected non-array JSON in Runbook.steps column"
                );
                serde_json::from_value(other)?
            }
        };
        Ok(Some(Runbook {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            name: row.try_get("name")?,
            is_enabled: row.try_get("isEnabled")?,
            is_webhook_enabled: row.try_get("isWebhookEnabled")?,
            webhook_secret_key: self.decrypt_secret_column(row.try_get("webhookSecretKey")?),
            steps,
            next_scheduled_run_at: row.try_get("scheduleNextRunAt")?,
            schedule_interval_secs: None,
        }))
    }

    /// Inserts or updates a `Runbook` row in PostgreSQL.
    pub async fn upsert_runbook(&self, runbook: &Runbook) -> Result<(), PgRunbookStoreError> {
        let steps_json = serde_json::to_value(&runbook.steps)?;
        let slug = slug_for(&runbook.name, runbook.id);
        let is_schedule_enabled = runbook.next_scheduled_run_at.is_some();

        let encrypted_webhook_secret = runbook
            .webhook_secret_key
            .as_deref()
            .map(|s| self.encrypt_secret_column(s));

        sqlx::query(
            r#"
            INSERT INTO "Runbook" (
                "_id", "createdAt", "updatedAt", "version", "projectId",
                "name", "slug", "isEnabled", "steps", "isScheduleEnabled",
                "scheduleNextRunAt", "isWebhookEnabled", "webhookSecretKey"
            )
            VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7, $8, $9, $10)
            ON CONFLICT ("_id") DO UPDATE SET
                "updatedAt" = NOW(),
                "version" = "Runbook"."version" + 1,
                "name" = EXCLUDED."name",
                "isEnabled" = EXCLUDED."isEnabled",
                "steps" = EXCLUDED."steps",
                "isScheduleEnabled" = EXCLUDED."isScheduleEnabled",
                "scheduleNextRunAt" = EXCLUDED."scheduleNextRunAt",
                "isWebhookEnabled" = EXCLUDED."isWebhookEnabled",
                "webhookSecretKey" = EXCLUDED."webhookSecretKey"
            "#,
        )
        .bind(runbook.id)
        .bind(runbook.project_id)
        .bind(&runbook.name)
        .bind(&slug)
        .bind(runbook.is_enabled)
        .bind(&steps_json)
        .bind(is_schedule_enabled)
        .bind(runbook.next_scheduled_run_at)
        .bind(runbook.is_webhook_enabled)
        .bind(encrypted_webhook_secret.as_deref())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Updates `"Runbook"."webhookSecretKey"` scoped to `project_id`.
    pub async fn update_webhook_secret(
        &self,
        runbook_id: Uuid,
        project_id: Uuid,
        secret_key: &str,
    ) -> Result<bool, PgRunbookStoreError> {
        let stored_secret = self.encrypt_secret_column(secret_key);
        let res = sqlx::query(
            r#"
            UPDATE "Runbook"
            SET "webhookSecretKey" = $3,
                "updatedAt" = NOW(),
                "version" = "version" + 1
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL
            "#,
        )
        .bind(runbook_id)
        .bind(project_id)
        .bind(&stored_secret)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    // ========================================================================
    // RunbookExecution (`"RunbookExecution"`)
    // ========================================================================

    /// Reads a non-deleted `RunbookExecution` by ID.
    pub async fn get_execution(
        &self,
        id: Uuid,
    ) -> Result<Option<RunbookExecution>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT "_id", "createdAt", "version", "projectId", "runbookId",
                   "runbookNameSnapshot", "status", "stepExecutions",
                   "triggeredByUserId", "startedAt", "completedAt", "failureReason",
                   "incidentId", "alertId", "scheduledMaintenanceId",
                   "triggerType", "triggerDetails", "inputs", "stuckAfter"
            FROM "RunbookExecution"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(Self::row_to_execution(&row)?))
    }

    /// Reads only the current `"status"` of a non-deleted `RunbookExecution` by ID.
    /// Used at step boundaries to detect cross-replica cancellations quickly.
    pub async fn get_execution_status(
        &self,
        id: Uuid,
    ) -> Result<Option<RunbookExecutionStatus>, PgRunbookStoreError> {
        let status_raw: Option<String> = sqlx::query_scalar(
            r#"
            SELECT "status"
            FROM "RunbookExecution"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(status_raw.as_deref().map(execution_status_from_str))
    }

    fn row_to_execution(
        row: &sqlx::postgres::PgRow,
    ) -> Result<RunbookExecution, PgRunbookStoreError> {
        let exec_id: Uuid = row.try_get("_id")?;
        let status_raw: String = row.try_get("status")?;
        let version_i32: i32 = row.try_get("version")?;
        let step_execs_json: Option<Value> = row.try_get("stepExecutions")?;
        let step_executions: Vec<RunbookStepExecutionState> = match step_execs_json {
            Some(Value::Array(arr)) => {
                serde_json::from_value(Value::Array(arr)).map_err(|err| {
                    tracing::error!(
                        execution_id = %exec_id,
                        error = %err,
                        "failed to deserialize RunbookExecution.stepExecutions JSON from PostgreSQL"
                    );
                    PgRunbookStoreError::Json(err)
                })?
            }
            Some(Value::Null) | None => Vec::new(),
            Some(other) => {
                tracing::error!(
                    execution_id = %exec_id,
                    "unexpected non-array JSON in RunbookExecution.stepExecutions column"
                );
                serde_json::from_value(other)?
            }
        };
        let inputs_json: Option<Value> = row.try_get("inputs")?;
        let inputs: Map<String, Value> = match inputs_json {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        let trigger_type_raw: Option<String> = row.try_get("triggerType")?;
        let trigger_details_json: Option<Value> = row.try_get("triggerDetails")?;
        let (trigger_details, next_look_at) = match trigger_details_json {
            Some(Value::String(s)) => (Some(s), None),
            Some(Value::Object(ref obj)) => {
                let text = obj
                    .get("text")
                    .and_then(Value::as_str)
                    .map(ToOwned::to_owned);
                let next_look = obj
                    .get("nextLookAt")
                    .and_then(Value::as_str)
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.with_timezone(&Utc));
                (text, next_look)
            }
            _ => (None, None),
        };

        Ok(RunbookExecution {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            runbook_id: row.try_get("runbookId")?,
            runbook_name_snapshot: row.try_get("runbookNameSnapshot")?,
            status: execution_status_from_str(&status_raw),
            version: u64::try_from(version_i32.max(1)).unwrap_or(1),
            step_executions,
            inputs,
            trigger_type: trigger_type_from_str(trigger_type_raw.as_deref()),
            trigger_details,
            incident_id: row.try_get("incidentId")?,
            alert_id: row.try_get("alertId")?,
            scheduled_maintenance_id: row.try_get("scheduledMaintenanceId")?,
            triggered_by_user_id: row.try_get("triggeredByUserId")?,
            created_at: row.try_get("createdAt")?,
            started_at: row.try_get("startedAt")?,
            completed_at: row.try_get("completedAt")?,
            next_look_at,
            stuck_after: row.try_get("stuckAfter")?,
            status_message: row.try_get("failureReason")?,
        })
    }

    /// Inserts a new `RunbookExecution` or updates an active one in PostgreSQL.
    ///
    /// Returns `Ok(true)` if the row was inserted or updated, and `Ok(false)` if the
    /// existing row already reached a terminal state (`Cancelled`, `Completed`, `Failed`),
    /// preventing stale worker snapshots from overwriting a cross-replica Cancel (#14460).
    /// Also refuses to overwrite a non-empty stored `stepExecutions` array with `[]`.
    pub async fn upsert_execution_if_active(
        &self,
        exec: &RunbookExecution,
    ) -> Result<bool, PgRunbookStoreError> {
        let step_executions_json = serde_json::to_value(&exec.step_executions)?;
        let inputs_json = Value::Object(exec.inputs.clone());
        let trigger_details_json = if exec.trigger_details.is_some() || exec.next_look_at.is_some()
        {
            let mut obj = Map::new();
            if let Some(ref text) = exec.trigger_details {
                obj.insert("text".to_string(), Value::String(text.clone()));
            }
            if let Some(next_look) = exec.next_look_at {
                obj.insert(
                    "nextLookAt".to_string(),
                    Value::String(next_look.to_rfc3339()),
                );
            }
            Some(Value::Object(obj))
        } else {
            None
        };
        let version_i32 = i32::try_from(exec.version).unwrap_or(i32::MAX);
        let name_snap: String = exec.runbook_name_snapshot.chars().take(100).collect();

        let res = sqlx::query(
            r#"
            INSERT INTO "RunbookExecution" (
                "_id", "createdAt", "updatedAt", "version", "projectId", "runbookId",
                "runbookNameSnapshot", "status", "stepExecutions", "triggeredByUserId",
                "startedAt", "completedAt", "failureReason", "incidentId", "alertId",
                "scheduledMaintenanceId", "triggerType", "triggerDetails", "inputs",
                "stuckAfter"
            )
            VALUES (
                $1, $2, NOW(), $3, $4, $5, $6, $7, $8, $9,
                $10, $11, $12, $13, $14, $15, $16, $17, $18, $19
            )
            ON CONFLICT ("_id") DO UPDATE SET
                "updatedAt" = NOW(),
                "version" = GREATEST("RunbookExecution"."version" + 1, EXCLUDED."version"),
                "status" = EXCLUDED."status",
                "stepExecutions" = CASE
                    WHEN EXCLUDED."stepExecutions" = '[]'::jsonb
                         AND jsonb_typeof("RunbookExecution"."stepExecutions") = 'array'
                         AND "RunbookExecution"."stepExecutions" <> '[]'::jsonb
                    THEN "RunbookExecution"."stepExecutions"
                    ELSE EXCLUDED."stepExecutions"
                END,
                "startedAt" = COALESCE("RunbookExecution"."startedAt", EXCLUDED."startedAt"),
                "completedAt" = EXCLUDED."completedAt",
                "failureReason" = EXCLUDED."failureReason",
                "triggerDetails" = EXCLUDED."triggerDetails",
                "stuckAfter" = EXCLUDED."stuckAfter"
            WHERE "RunbookExecution"."status" NOT IN ('Cancelled', 'Completed', 'Failed')
            "#,
        )
        .bind(exec.id)
        .bind(exec.created_at)
        .bind(version_i32)
        .bind(exec.project_id)
        .bind(exec.runbook_id)
        .bind(&name_snap)
        .bind(execution_status_to_str(exec.status))
        .bind(&step_executions_json)
        .bind(exec.triggered_by_user_id)
        .bind(exec.started_at)
        .bind(exec.completed_at)
        .bind(exec.status_message.as_deref())
        .bind(exec.incident_id)
        .bind(exec.alert_id)
        .bind(exec.scheduled_maintenance_id)
        .bind(exec.trigger_type.as_str())
        .bind(&trigger_details_json)
        .bind(&inputs_json)
        .bind(exec.stuck_after)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Inserts or updates a `RunbookExecution` row in PostgreSQL, preserving any
    /// already-terminal row (`Cancelled`, `Completed`, `Failed`).
    pub async fn upsert_execution(
        &self,
        exec: &RunbookExecution,
    ) -> Result<(), PgRunbookStoreError> {
        let _ = self.upsert_execution_if_active(exec).await?;
        Ok(())
    }

    /// Counts active webhook-started executions for `runbook_id` in PostgreSQL.
    pub async fn count_active_webhook_runs(
        &self,
        runbook_id: Uuid,
    ) -> Result<usize, PgRunbookStoreError> {
        let count: i64 = sqlx::query_scalar(
            r#"
            SELECT COUNT(*)
            FROM "RunbookExecution"
            WHERE "runbookId" = $1
              AND "triggerType" = 'Webhook'
              AND "status" IN ('Scheduled', 'Running', 'WaitingForManualStep', 'WaitingOnRunner')
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(runbook_id)
        .fetch_one(&self.pool)
        .await?;
        Ok(usize::try_from(count.max(0)).unwrap_or(0))
    }

    /// Verifies that any provided linked incident, alert, or scheduled maintenance
    /// belongs to `project_id` and is not soft-deleted.
    pub async fn verify_linked_records_in_project(
        &self,
        project_id: Uuid,
        incident_id: Option<Uuid>,
        alert_id: Option<Uuid>,
        scheduled_maintenance_id: Option<Uuid>,
    ) -> Result<bool, PgRunbookStoreError> {
        if let Some(id) = incident_id {
            let ok: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(SELECT 1 FROM "Incident" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL)"#,
            )
            .bind(id)
            .bind(project_id)
            .fetch_one(&self.pool)
            .await?;
            if !ok {
                return Ok(false);
            }
        }
        if let Some(id) = alert_id {
            let ok: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(SELECT 1 FROM "Alert" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL)"#,
            )
            .bind(id)
            .bind(project_id)
            .fetch_one(&self.pool)
            .await?;
            if !ok {
                return Ok(false);
            }
        }
        if let Some(id) = scheduled_maintenance_id {
            let ok: bool = sqlx::query_scalar(
                r#"SELECT EXISTS(SELECT 1 FROM "ScheduledMaintenance" WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL)"#,
            )
            .bind(id)
            .bind(project_id)
            .fetch_one(&self.pool)
            .await?;
            if !ok {
                return Ok(false);
            }
        }
        Ok(true)
    }

    // ========================================================================
    // Runner (`"Runner"` + `"KubernetesCluster"`)
    // ========================================================================

    /// Reads a non-deleted `Runner` row by ID, enriching in-cluster kubernetes-agent metadata
    /// from `"KubernetesCluster"."aiAccessRunnerId"` (and `hostInfo`) when present.
    pub async fn get_runner(
        &self,
        runner_id: Uuid,
    ) -> Result<Option<RegisteredRunner>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT r."_id", r."projectId", r."key", r."isGlobalRunner",
                   r."canRunRunbooks", r."canRunCodeFixes", r."canRunAiCommands",
                   r."agentVersion", r."hostInfo", r."takesCodeFixes",
                   r."connectionStatus", r."lastAlive",
                   kc."clusterIdentifier" AS "boundClusterIdentifier"
            FROM "Runner" r
            LEFT JOIN "KubernetesCluster" kc
              ON kc."aiAccessRunnerId" = r."_id" AND kc."deletedAt" IS NULL
            WHERE r."_id" = $1 AND r."deletedAt" IS NULL
            LIMIT 1
            "#,
        )
        .bind(runner_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(self.row_to_runner(&row)?))
    }

    /// Resolves which Runner may execute a runbook step following Node's
    /// `decideRunnerByDefaultOrder` (`packages/Common/Types/Runner/RunnerChoice.ts`):
    /// picked Runner -> project default Runner -> Global Runner (only when the
    /// step type permits it, `Project.useGlobalRunners` is true, and a global
    /// Runner that can run runbooks exists).
    pub async fn resolve_step_runner(
        &self,
        project_id: Uuid,
        step_type: RunbookStepType,
        chosen_runner_id: Option<Uuid>,
    ) -> Result<StepRunnerResolution, PgRunbookStoreError> {
        let step_label = match step_type {
            RunbookStepType::JavaScript => "JavaScript",
            RunbookStepType::Bash => "Bash",
            RunbookStepType::Ssh => "SSH",
            RunbookStepType::Kubernetes => "Kubernetes",
            RunbookStepType::Kubectl => "Kubectl",
            RunbookStepType::McpProxy => "MCP",
            _ => "runbook",
        };
        let step_subject = format!("This {step_label} step");

        if let Some(rid) = chosen_runner_id {
            let exists: bool = sqlx::query_scalar(
                r#"
                SELECT EXISTS(
                    SELECT 1 FROM "Runner"
                    WHERE "_id" = $1
                      AND "deletedAt" IS NULL
                      AND ("projectId" = $2 OR "isGlobalRunner" = TRUE)
                )
                "#,
            )
            .bind(rid)
            .bind(project_id)
            .fetch_one(&self.pool)
            .await?;
            if !exists {
                return Ok(StepRunnerResolution::Refused(format!(
                    "{step_subject} picked a Runner that is not one of this project's Runners any more. It may have been deleted. Open the step and pick another Runner."
                )));
            }
            return Ok(StepRunnerResolution::Custom(rid));
        }

        // Check project default Runner (`Runner.isProjectDefault = TRUE`).
        let project_default: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT "_id" FROM "Runner"
            WHERE "projectId" = $1
              AND "isProjectDefault" = TRUE
              AND "deletedAt" IS NULL
            ORDER BY "createdAt" ASC
            LIMIT 1
            "#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        if let Some(default_id) = project_default {
            return Ok(StepRunnerResolution::Custom(default_id));
        }

        if !step_type.is_global_runner_allowed() {
            return Ok(StepRunnerResolution::Refused(format!(
                "{step_subject} has no Runner. {step_label} steps run on a Runner of your own, inside your network: global Runners run JavaScript steps only. Pick one of your Runners for the step, or make one the project's default Runner under Runbooks → Runners."
            )));
        }

        let uses_global: bool = sqlx::query_scalar(
            r#"
            SELECT COALESCE("useGlobalRunners", TRUE)
            FROM "Project"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?
        .unwrap_or(true);
        if !uses_global {
            return Ok(StepRunnerResolution::Refused(format!(
                "{step_subject} has no Runner of its own, and this project does not use global Runners. Pick one of your Runners for the step, make one the project's default Runner, or turn global Runners on under Runbooks → Runners."
            )));
        }

        let has_global: bool = sqlx::query_scalar(
            r#"
            SELECT EXISTS(
                SELECT 1 FROM "Runner"
                WHERE "isGlobalRunner" = TRUE
                  AND "canRunRunbooks" = TRUE
                  AND "deletedAt" IS NULL
            )
            "#,
        )
        .fetch_one(&self.pool)
        .await?;
        if !has_global {
            return Ok(StepRunnerResolution::Refused(format!(
                "{step_subject} has no Runner of its own, and there is no global Runner to run it. Pick one of your Runners for the step, or make one the project's default Runner under Runbooks → Runners."
            )));
        }

        Ok(StepRunnerResolution::Global)
    }

    /// Finds an existing in-cluster kubernetes-agent Runner bound to `(project_id, cluster_identifier)`.
    pub async fn find_kubernetes_agent_runner(
        &self,
        project_id: Uuid,
        cluster_identifier: &str,
    ) -> Result<Option<RegisteredRunner>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT r."_id", r."projectId", r."key", r."isGlobalRunner",
                   r."canRunRunbooks", r."canRunCodeFixes", r."canRunAiCommands",
                   r."agentVersion", r."hostInfo", r."takesCodeFixes",
                   r."connectionStatus", r."lastAlive",
                   kc."clusterIdentifier" AS "boundClusterIdentifier"
            FROM "Runner" r
            INNER JOIN "KubernetesCluster" kc
              ON kc."aiAccessRunnerId" = r."_id"
             AND kc."projectId" = $1
             AND kc."clusterIdentifier" = $2
             AND kc."deletedAt" IS NULL
            WHERE r."projectId" = $1 AND r."deletedAt" IS NULL
            LIMIT 1
            "#,
        )
        .bind(project_id)
        .bind(cluster_identifier)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(self.row_to_runner(&row)?))
    }

    fn row_to_runner(
        &self,
        row: &sqlx::postgres::PgRow,
    ) -> Result<RegisteredRunner, PgRunbookStoreError> {
        let host_info: Value = row
            .try_get::<Option<Value>, _>("hostInfo")?
            .unwrap_or_else(|| Value::Object(Map::new()));
        let bound_cluster: Option<String> = row.try_get("boundClusterIdentifier")?;
        let host_cluster = host_info
            .get("clusterIdentifier")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned);
        let cluster_identifier = bound_cluster.clone().or(host_cluster);
        let is_kubernetes_agent = bound_cluster.is_some()
            || host_info
                .get("isKubernetesAgentMode")
                .and_then(Value::as_bool)
                .unwrap_or(false);
        let conn_status_raw: Option<String> = row.try_get("connectionStatus")?;
        let takes_code_fixes: Option<bool> = row.try_get("takesCodeFixes")?;
        let diagnostic_log_lines = host_info
            .get("diagnosticLogLines")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(ToOwned::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        let raw_key: String = row.try_get("key")?;
        let key = self
            .decrypt_secret_column(Some(raw_key.clone()))
            .unwrap_or(raw_key);

        Ok(RegisteredRunner {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            key,
            is_global_runner: row.try_get("isGlobalRunner")?,
            is_kubernetes_agent,
            cluster_identifier,
            capabilities: RunnerCapabilitySet {
                can_run_runbooks: row.try_get("canRunRunbooks")?,
                can_run_code_fix_tasks: row.try_get("canRunCodeFixes")?,
                can_run_ai_commands: row.try_get("canRunAiCommands")?,
            },
            version: row.try_get("agentVersion")?,
            host_info,
            takes_code_fixes: takes_code_fixes.unwrap_or(false),
            connection_status: connection_status_from_str(conn_status_raw.as_deref()),
            last_alive: row.try_get("lastAlive")?,
            diagnostic_log_lines,
        })
    }

    /// Inserts or updates a `Runner` row (and binds `"KubernetesCluster"."aiAccessRunnerId"`
    /// when `runner.is_kubernetes_agent` and `runner.cluster_identifier` are set).
    pub async fn upsert_runner(
        &self,
        runner: &RegisteredRunner,
    ) -> Result<(), PgRunbookStoreError> {
        let name = if let Some(ref cluster) = runner.cluster_identifier {
            format!("k8s-runner-{cluster}")
        } else if runner.is_global_runner {
            "global-runner".to_string()
        } else {
            "runner".to_string()
        };
        let short_name: String = name.chars().take(100).collect();
        let slug = slug_for(&short_name, runner.id);
        let mut host_info = runner.host_info.clone();
        if let Some(obj) = host_info.as_object_mut() {
            if runner.is_kubernetes_agent {
                obj.insert("isKubernetesAgentMode".to_string(), Value::Bool(true));
            }
            if let Some(ref cluster) = runner.cluster_identifier {
                obj.insert(
                    "clusterIdentifier".to_string(),
                    Value::String(cluster.clone()),
                );
            }
            if !runner.diagnostic_log_lines.is_empty() {
                obj.insert(
                    "diagnosticLogLines".to_string(),
                    json!(runner.diagnostic_log_lines),
                );
            }
        }
        let agent_version: Option<String> = runner
            .version
            .as_deref()
            .map(|v| v.chars().take(30).collect());
        let stored_key = if runner.key.starts_with(SALTED_AES_PREFIX) {
            runner.key.clone()
        } else {
            self.encrypt_secret_column(&runner.key)
        };

        sqlx::query(
            r#"
            INSERT INTO "Runner" (
                "_id", "createdAt", "updatedAt", "version", "projectId",
                "name", "slug", "key", "agentVersion", "lastAlive",
                "connectionStatus", "hostInfo", "canRunRunbooks",
                "canRunAiCommands", "isGlobalRunner", "takesCodeFixes",
                "canRunCodeFixes"
            )
            VALUES (
                $1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7,
                $8, $9, $10, $11, $12, $13, $14
            )
            ON CONFLICT ("_id") DO UPDATE SET
                "updatedAt" = NOW(),
                "version" = "Runner"."version" + 1,
                "key" = EXCLUDED."key",
                "agentVersion" = COALESCE(EXCLUDED."agentVersion", "Runner"."agentVersion"),
                "lastAlive" = COALESCE(EXCLUDED."lastAlive", "Runner"."lastAlive"),
                "connectionStatus" = EXCLUDED."connectionStatus",
                "hostInfo" = EXCLUDED."hostInfo",
                "canRunRunbooks" = EXCLUDED."canRunRunbooks",
                "canRunAiCommands" = EXCLUDED."canRunAiCommands",
                "isGlobalRunner" = EXCLUDED."isGlobalRunner",
                "takesCodeFixes" = EXCLUDED."takesCodeFixes",
                "canRunCodeFixes" = EXCLUDED."canRunCodeFixes"
            "#,
        )
        .bind(runner.id)
        .bind(runner.project_id)
        .bind(&short_name)
        .bind(&slug)
        .bind(&stored_key)
        .bind(agent_version.as_deref())
        .bind(runner.last_alive)
        .bind(connection_status_to_str(runner.connection_status))
        .bind(&host_info)
        .bind(runner.capabilities.can_run_runbooks)
        .bind(runner.capabilities.can_run_ai_commands)
        .bind(runner.is_global_runner)
        .bind(runner.takes_code_fixes)
        .bind(runner.capabilities.can_run_code_fix_tasks)
        .execute(&self.pool)
        .await?;

        if runner.is_kubernetes_agent {
            if let (Some(project_id), Some(cluster_identifier)) =
                (runner.project_id, runner.cluster_identifier.as_deref())
            {
                let cluster_id = self
                    .ensure_kubernetes_cluster(project_id, cluster_identifier)
                    .await?;
                sqlx::query(
                    r#"
                    UPDATE "KubernetesCluster"
                    SET "aiAccessRunnerId" = $2,
                        "aiAccessRunnerBoundAt" = COALESCE("aiAccessRunnerBoundAt", NOW()),
                        "updatedAt" = NOW()
                    WHERE "_id" = $1
                    "#,
                )
                .bind(cluster_id)
                .bind(runner.id)
                .execute(&self.pool)
                .await?;
            }
        }
        Ok(())
    }

    /// Updates a `Runner`'s live heartbeat fields in PostgreSQL.
    pub async fn record_runner_heartbeat(
        &self,
        runner_id: Uuid,
        now: DateTime<Utc>,
        version: Option<&str>,
        host_info: Option<&Value>,
        takes_code_fixes: bool,
    ) -> Result<(), PgRunbookStoreError> {
        let short_ver: Option<String> = version.map(|v| v.chars().take(30).collect());
        sqlx::query(
            r#"
            UPDATE "Runner"
            SET "lastAlive" = $2,
                "connectionStatus" = 'connected',
                "agentVersion" = COALESCE($3, "agentVersion"),
                "hostInfo" = COALESCE($4, "hostInfo"),
                "takesCodeFixes" = $5,
                "markedOfflineAt" = NULL,
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(runner_id)
        .bind(now)
        .bind(short_ver.as_deref())
        .bind(host_info)
        .bind(takes_code_fixes)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Marks a `Runner` disconnected in PostgreSQL.
    pub async fn mark_runner_disconnected(
        &self,
        runner_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<(), PgRunbookStoreError> {
        sqlx::query(
            r#"
            UPDATE "Runner"
            SET "connectionStatus" = 'disconnected',
                "markedOfflineAt" = $2,
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(runner_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Finds or creates a `"KubernetesCluster"` row for `(project_id, cluster_identifier)`.
    pub async fn ensure_kubernetes_cluster(
        &self,
        project_id: Uuid,
        cluster_identifier: &str,
    ) -> Result<Uuid, PgRunbookStoreError> {
        if let Some(existing) = sqlx::query_scalar::<_, Uuid>(
            r#"
            SELECT "_id"
            FROM "KubernetesCluster"
            WHERE "projectId" = $1 AND "clusterIdentifier" = $2 AND "deletedAt" IS NULL
            LIMIT 1
            "#,
        )
        .bind(project_id)
        .bind(cluster_identifier)
        .fetch_optional(&self.pool)
        .await?
        {
            return Ok(existing);
        }

        let id = Uuid::new_v4();
        let short_name: String = cluster_identifier.chars().take(100).collect();
        let slug = slug_for(&short_name, id);
        sqlx::query(
            r#"
            INSERT INTO "KubernetesCluster" (
                "_id", "createdAt", "updatedAt", "version", "projectId",
                "name", "slug", "clusterIdentifier"
            )
            VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5)
            "#,
        )
        .bind(id)
        .bind(project_id)
        .bind(&short_name)
        .bind(&slug)
        .bind(&short_name)
        .execute(&self.pool)
        .await?;
        // Its feed says how it came, as `KubernetesClusterService` wrote it when an agent's
        // registration made one, and its project's label and owner rules are applied
        // (`onCreateSuccess`).
        let record = id.to_string();
        write_discovered_line_in(&self.pool, "KubernetesCluster", &record).await;
        apply_rules_to_discovered_resource(
            &self.pool,
            "KubernetesCluster",
            &project_id.to_string(),
            &record,
        )
        .await;
        Ok(id)
    }

    // ========================================================================
    // RunnerJob (`"RunnerJob"`)
    // ========================================================================

    /// Reads a `RunnerJob` and its `assignedAgentId` from PostgreSQL.
    pub async fn get_job(
        &self,
        job_id: Uuid,
    ) -> Result<Option<(RunnerJob, Option<Uuid>)>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT j."_id", j."createdAt", j."projectId", j."runbookExecutionId",
                   j."stepId", j."assignedAgentId", j."status", j."script",
                   j."timeoutInMs", j."output", j."exitCode", j."errorMessage",
                   j."claimedAt", j."leaseExpiresAt", j."stepType", j."targetAgentId",
                   j."payload", j."origin", j."targetKubernetesAiAgentId",
                   j."targetResourceAiAgentId", j."runsOnGlobalRunner",
                   kc."clusterIdentifier" AS "clusterIdentifier",
                   ra."resourceIdentifier" AS "resourceIdentifier"
            FROM "RunnerJob" j
            LEFT JOIN "KubernetesCluster" kc ON kc."_id" = j."kubernetesClusterId"
            LEFT JOIN "ResourceAiAgent" ra ON ra."_id" = j."targetResourceAiAgentId"
            WHERE j."_id" = $1 AND j."deletedAt" IS NULL
            "#,
        )
        .bind(job_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let assigned: Option<Uuid> = row.try_get("assignedAgentId")?;
        let job = self.hydrate_job_from_row(&row).await?;
        Ok(Some((job, assigned)))
    }

    /// Loads all non-deleted `RunnerJob`s belonging to `execution_id`.
    pub async fn list_jobs_for_execution(
        &self,
        execution_id: Uuid,
    ) -> Result<Vec<(RunnerJob, Option<Uuid>)>, PgRunbookStoreError> {
        let rows = sqlx::query(
            r#"
            SELECT j."_id", j."createdAt", j."projectId", j."runbookExecutionId",
                   j."stepId", j."assignedAgentId", j."status", j."script",
                   j."timeoutInMs", j."output", j."exitCode", j."errorMessage",
                   j."claimedAt", j."leaseExpiresAt", j."stepType", j."targetAgentId",
                   j."payload", j."origin", j."targetKubernetesAiAgentId",
                   j."targetResourceAiAgentId", j."runsOnGlobalRunner",
                   kc."clusterIdentifier" AS "clusterIdentifier",
                   ra."resourceIdentifier" AS "resourceIdentifier"
            FROM "RunnerJob" j
            LEFT JOIN "KubernetesCluster" kc ON kc."_id" = j."kubernetesClusterId"
            LEFT JOIN "ResourceAiAgent" ra ON ra."_id" = j."targetResourceAiAgentId"
            WHERE j."runbookExecutionId" = $1 AND j."deletedAt" IS NULL
            ORDER BY j."createdAt" ASC
            "#,
        )
        .bind(execution_id)
        .fetch_all(&self.pool)
        .await?;

        let mut out = Vec::with_capacity(rows.len());
        for row in &rows {
            let assigned: Option<Uuid> = row.try_get("assignedAgentId")?;
            let job = self.hydrate_job_from_row(row).await?;
            out.push((job, assigned));
        }
        Ok(out)
    }

    async fn hydrate_job_from_row(
        &self,
        row: &sqlx::postgres::PgRow,
    ) -> Result<RunnerJob, PgRunbookStoreError> {
        let status_raw: String = row.try_get("status")?;
        let status = job_status_from_str(&status_raw);
        let step_type_raw: String = row.try_get("stepType")?;
        let origin_raw: String = row.try_get("origin")?;
        let timeout_i32: i32 = row.try_get("timeoutInMs")?;
        let output: Option<String> = row.try_get("output")?;
        let exit_code: Option<i32> = row.try_get("exitCode")?;
        let error_message: Option<String> = row.try_get("errorMessage")?;
        let payload: Value = row
            .try_get::<Option<Value>, _>("payload")?
            .unwrap_or_else(|| Value::Object(Map::new()));
        let runbook_execution_id: Option<Uuid> = row.try_get("runbookExecutionId")?;
        let step_id: String = row.try_get("stepId")?;

        let result = if status.is_terminal()
            || output.is_some()
            || exit_code.is_some()
            || error_message.is_some()
        {
            Some(RunnerJobResult {
                success: status == RunnerJobStatus::Completed,
                output: output.unwrap_or_default(),
                exit_code,
                error_message,
            })
        } else {
            None
        };

        let mut cluster_identifier: Option<String> = row.try_get("clusterIdentifier")?;
        if cluster_identifier.is_none() {
            cluster_identifier = payload
                .get("clusterIdentifier")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
        }
        let mut resource_identifier: Option<String> = row.try_get("resourceIdentifier")?;
        if resource_identifier.is_none() {
            resource_identifier = payload
                .get("resourceIdentifier")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
        }

        // Hydrate inputs, trigger, secret_variable_names, external_mcp_server_id from parent execution if present.
        let mut inputs = Value::Object(Map::new());
        let mut trigger = None;
        let mut secret_variable_names = Vec::new();
        let mut external_mcp_server_id = None;
        if let Some(exec_id) = runbook_execution_id {
            if let Ok(Some(exec)) = self.get_execution(exec_id).await {
                inputs = Value::Object(exec.inputs);
                trigger = Some(exec.trigger_type.as_str().to_string());
                if let Some(step_state) = exec.step_executions.iter().find(|s| s.step.id == step_id)
                {
                    secret_variable_names = step_state.step.secret_variable_names.clone();
                    external_mcp_server_id = step_state.step.external_mcp_server_id;
                    if cluster_identifier.is_none() {
                        cluster_identifier = step_state.step.cluster_identifier.clone();
                    }
                    if resource_identifier.is_none() {
                        resource_identifier = step_state.step.resource_identifier.clone();
                    }
                }
            }
        }

        Ok(RunnerJob {
            job_id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            runbook_execution_id,
            runner_id: row.try_get("targetAgentId")?,
            kubernetes_ai_agent_id: row.try_get("targetKubernetesAiAgentId")?,
            resource_ai_agent_id: row.try_get("targetResourceAiAgentId")?,
            cluster_identifier,
            resource_identifier,
            origin: job_origin_from_str(&origin_raw),
            step_id,
            step_type: step_type_from_str(&step_type_raw),
            status,
            script: row.try_get("script")?,
            payload,
            secret_variable_names,
            external_mcp_server_id,
            inputs,
            trigger,
            timeout_in_ms: u64::try_from(timeout_i32.max(1)).unwrap_or(30_000),
            created_at: row.try_get("createdAt")?,
            claimed_at: row.try_get("claimedAt")?,
            lease_expires_at: row.try_get("leaseExpiresAt")?,
            resolved_secret_values: Vec::new(),
            result,
        })
    }

    /// Inserts or updates a `RunnerJob` in PostgreSQL.
    pub async fn upsert_job(
        &self,
        job: &RunnerJob,
        assigned_agent_id: Option<Uuid>,
        claim_deadline_at: Option<DateTime<Utc>>,
    ) -> Result<(), PgRunbookStoreError> {
        let cluster_uuid = match job.cluster_identifier.as_deref() {
            Some(cid) if !cid.is_empty() => {
                Some(self.ensure_kubernetes_cluster(job.project_id, cid).await?)
            }
            _ => None,
        };
        let deadline = claim_deadline_at.unwrap_or_else(|| {
            job.created_at + ChronoDuration::milliseconds(DEFAULT_CLAIM_TIMEOUT_MS as i64)
        });
        let timeout_i32 = i32::try_from(job.timeout_in_ms).unwrap_or(30_000);
        let runs_on_global = job.runner_id.is_none()
            && job.kubernetes_ai_agent_id.is_none()
            && job.resource_ai_agent_id.is_none()
            && job.step_type.is_global_runner_allowed();
        let output = job.result.as_ref().map(|r| r.output.as_str());
        let exit_code = job.result.as_ref().and_then(|r| r.exit_code);
        let error_message = job.result.as_ref().and_then(|r| r.error_message.as_deref());
        let completed_at = if job.status.is_terminal() {
            Some(Utc::now())
        } else {
            None
        };
        let step_id_short: String = job.step_id.chars().take(100).collect();

        sqlx::query(
            r#"
            INSERT INTO "RunnerJob" (
                "_id", "createdAt", "updatedAt", "version", "projectId",
                "runbookExecutionId", "stepId", "assignedAgentId", "status",
                "script", "timeoutInMs", "output", "exitCode", "errorMessage",
                "claimDeadlineAt", "claimedAt", "leaseExpiresAt", "completedAt",
                "stepType", "targetAgentId", "payload", "origin",
                "kubernetesClusterId", "targetKubernetesAiAgentId",
                "targetResourceAiAgentId", "runsOnGlobalRunner"
            )
            VALUES (
                $1, $2, NOW(), 1, $3, $4, $5, $6, $7, $8,
                $9, $10, $11, $12, $13, $14, $15, $16, $17, $18,
                $19, $20, $21, $22, $23, $24
            )
            ON CONFLICT ("_id") DO UPDATE SET
                "updatedAt" = NOW(),
                "version" = "RunnerJob"."version" + 1,
                "assignedAgentId" = COALESCE(EXCLUDED."assignedAgentId", "RunnerJob"."assignedAgentId"),
                "status" = EXCLUDED."status",
                "output" = COALESCE(EXCLUDED."output", "RunnerJob"."output"),
                "exitCode" = COALESCE(EXCLUDED."exitCode", "RunnerJob"."exitCode"),
                "errorMessage" = COALESCE(EXCLUDED."errorMessage", "RunnerJob"."errorMessage"),
                "claimedAt" = COALESCE(EXCLUDED."claimedAt", "RunnerJob"."claimedAt"),
                "leaseExpiresAt" = EXCLUDED."leaseExpiresAt",
                "completedAt" = COALESCE(EXCLUDED."completedAt", "RunnerJob"."completedAt")
            WHERE "RunnerJob"."status" NOT IN ('Succeeded', 'Completed', 'Failed', 'Cancelled', 'TimedOut')
            "#,
        )
        .bind(job.job_id)
        .bind(job.created_at)
        .bind(job.project_id)
        .bind(job.runbook_execution_id)
        .bind(&step_id_short)
        .bind(assigned_agent_id)
        .bind(job_status_to_str(job.status))
        .bind(&job.script)
        .bind(timeout_i32)
        .bind(output)
        .bind(exit_code)
        .bind(error_message)
        .bind(deadline)
        .bind(job.claimed_at)
        .bind(job.lease_expires_at)
        .bind(completed_at)
        .bind(step_type_to_str(job.step_type))
        .bind(job.runner_id)
        .bind(&job.payload)
        .bind(job_origin_to_str(job.origin))
        .bind(cluster_uuid)
        .bind(job.kubernetes_ai_agent_id)
        .bind(job.resource_ai_agent_id)
        .bind(runs_on_global)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Atomically claims the next eligible `Pending` `RunnerJob` using PostgreSQL
    /// `FOR UPDATE SKIP LOCKED`, enforcing `claimDeadlineAt > now` and project scoping,
    /// and setting `status = 'Claimed'`, `assignedAgentId`, `claimedAt`, and `leaseExpiresAt`.
    #[allow(clippy::too_many_arguments)]
    pub async fn claim_next_runner_job(
        &self,
        runner_id: Uuid,
        project_id: Option<Uuid>,
        is_global_runner: bool,
        allowed_origins: &[RunnerJobOrigin],
        allowed_step_types: &[RunbookStepType],
        cluster_identifier: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Option<RunnerJob>, PgRunbookStoreError> {
        let origins: Vec<&str> = allowed_origins
            .iter()
            .copied()
            .map(job_origin_to_str)
            .collect();
        let step_types: Vec<&str> = allowed_step_types
            .iter()
            .copied()
            .map(step_type_to_str)
            .collect();
        let lease_expires_at = now + ChronoDuration::milliseconds(JOB_LEASE_MS as i64);

        let claimed_id: Option<Uuid> = if is_global_runner {
            // Node's `claimNextGlobalJob`: never a job of a project that has turned global
            // Runners off, read on this claim, and never more than
            // `MAX_GLOBAL_RUNNER_JOBS_PER_PROJECT` of one project's jobs at once. One global
            // claim at a time, under a transaction's advisory lock, so two claims made at the
            // same moment cannot both read room in one project's count.
            let mut tx = self.pool.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
                .bind(GLOBAL_RUNNER_CLAIM_LOCK_KEY)
                .execute(&mut *tx)
                .await?;
            let claimed: Option<Uuid> = sqlx::query_scalar(
                r#"
                WITH next_job AS (
                    SELECT j."_id"
                    FROM "RunnerJob" j
                    WHERE j."status" = 'Pending'
                      AND j."deletedAt" IS NULL
                      AND j."claimDeadlineAt" > $4
                      AND (j."runsOnGlobalRunner" = true OR j."targetAgentId" = $1)
                      AND (j."targetAgentId" IS NULL OR j."targetAgentId" = $1)
                      AND j."origin" = ANY($2)
                      AND j."stepType" = ANY($3)
                      AND EXISTS (
                          SELECT 1 FROM "Project" p
                          WHERE p."_id" = j."projectId"
                            AND p."useGlobalRunners" = true
                            AND p."deletedAt" IS NULL
                      )
                      AND (
                          SELECT COUNT(*) FROM "RunnerJob" r
                          WHERE r."projectId" = j."projectId"
                            AND r."runsOnGlobalRunner" = true
                            AND r."status" IN ('Claimed', 'Running')
                            AND r."deletedAt" IS NULL
                      ) < $6
                    ORDER BY j."createdAt" ASC, j."_id" ASC
                    FOR UPDATE OF j SKIP LOCKED
                    LIMIT 1
                )
                UPDATE "RunnerJob" j
                SET "status" = 'Claimed',
                    "assignedAgentId" = $1,
                    "claimedAt" = $4,
                    "leaseExpiresAt" = $5,
                    "updatedAt" = NOW(),
                    "version" = j."version" + 1
                FROM next_job
                WHERE j."_id" = next_job."_id"
                RETURNING j."_id"
                "#,
            )
            .bind(runner_id)
            .bind(&origins)
            .bind(&step_types)
            .bind(now)
            .bind(lease_expires_at)
            .bind(MAX_GLOBAL_RUNNER_JOBS_PER_PROJECT)
            .fetch_optional(&mut *tx)
            .await?;
            tx.commit().await?;
            claimed
        } else {
            sqlx::query_scalar(
                r#"
                WITH next_job AS (
                    SELECT j."_id"
                    FROM "RunnerJob" j
                    LEFT JOIN "KubernetesCluster" kc ON kc."_id" = j."kubernetesClusterId"
                    WHERE j."status" = 'Pending'
                      AND j."deletedAt" IS NULL
                      AND j."claimDeadlineAt" > $4
                      AND ($7::uuid IS NULL OR j."projectId" = $7)
                      AND j."targetAgentId" = $1
                      AND j."origin" = ANY($2)
                      AND j."stepType" = ANY($3)
                      AND (
                          j."stepType" <> 'Kubectl'
                          OR j."kubernetesClusterId" IS NULL
                          OR kc."clusterIdentifier" = $6
                      )
                    ORDER BY j."createdAt" ASC, j."_id" ASC
                    FOR UPDATE OF j SKIP LOCKED
                    LIMIT 1
                )
                UPDATE "RunnerJob" j
                SET "status" = 'Claimed',
                    "assignedAgentId" = $1,
                    "claimedAt" = $4,
                    "leaseExpiresAt" = $5,
                    "updatedAt" = NOW(),
                    "version" = j."version" + 1
                FROM next_job
                WHERE j."_id" = next_job."_id"
                RETURNING j."_id"
                "#,
            )
            .bind(runner_id)
            .bind(&origins)
            .bind(&step_types)
            .bind(now)
            .bind(lease_expires_at)
            .bind(cluster_identifier)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?
        };

        let Some(job_id) = claimed_id else {
            return Ok(None);
        };
        Ok(self.get_job(job_id).await?.map(|(job, _)| job))
    }

    /// Atomically claims the next `Pending` AI-origin job for a dedicated Kubernetes AI agent or
    /// Resource AI agent using `FOR UPDATE SKIP LOCKED`, enforcing `claimDeadlineAt > now`,
    /// project scoping (`j."projectId" = project_id`), and AI-only origins.
    pub async fn claim_next_dedicated_ai_agent_job(
        &self,
        agent_id: Uuid,
        project_id: Uuid,
        is_kubernetes_ai_agent: bool,
        expected_identifier: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<RunnerJob>, PgRunbookStoreError> {
        let lease_expires_at = now + ChronoDuration::milliseconds(JOB_LEASE_MS as i64);

        let claimed_id: Option<Uuid> = if is_kubernetes_ai_agent {
            sqlx::query_scalar(
                r#"
                WITH next_job AS (
                    SELECT j."_id"
                    FROM "RunnerJob" j
                    INNER JOIN "KubernetesCluster" kc ON kc."_id" = j."kubernetesClusterId"
                    WHERE j."status" = 'Pending'
                      AND j."deletedAt" IS NULL
                      AND j."claimDeadlineAt" > $3
                      AND j."projectId" = $5
                      AND kc."projectId" = $5
                      AND j."origin" = ANY(ARRAY['AiRemediation', 'AiInvestigation'])
                      AND j."targetKubernetesAiAgentId" = $1
                      AND j."stepType" = 'Kubectl'
                      AND kc."clusterIdentifier" = $2
                    ORDER BY j."createdAt" ASC, j."_id" ASC
                    FOR UPDATE OF j SKIP LOCKED
                    LIMIT 1
                )
                UPDATE "RunnerJob" j
                SET "status" = 'Claimed',
                    "assignedAgentId" = $1,
                    "claimedAt" = $3,
                    "leaseExpiresAt" = $4,
                    "updatedAt" = NOW(),
                    "version" = j."version" + 1
                FROM next_job
                WHERE j."_id" = next_job."_id"
                RETURNING j."_id"
                "#,
            )
            .bind(agent_id)
            .bind(expected_identifier)
            .bind(now)
            .bind(lease_expires_at)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?
        } else {
            sqlx::query_scalar(
                r#"
                WITH next_job AS (
                    SELECT j."_id"
                    FROM "RunnerJob" j
                    INNER JOIN "ResourceAiAgent" ra ON ra."_id" = j."targetResourceAiAgentId"
                    WHERE j."status" = 'Pending'
                      AND j."deletedAt" IS NULL
                      AND j."claimDeadlineAt" > $3
                      AND j."projectId" = $5
                      AND ra."projectId" = $5
                      AND j."origin" = ANY(ARRAY['AiRemediation', 'AiInvestigation'])
                      AND j."targetResourceAiAgentId" = $1
                      AND j."stepType" = 'ResourceCommand'
                      AND ra."resourceIdentifier" = $2
                    ORDER BY j."createdAt" ASC, j."_id" ASC
                    FOR UPDATE OF j SKIP LOCKED
                    LIMIT 1
                )
                UPDATE "RunnerJob" j
                SET "status" = 'Claimed',
                    "assignedAgentId" = $1,
                    "claimedAt" = $3,
                    "leaseExpiresAt" = $4,
                    "updatedAt" = NOW(),
                    "version" = j."version" + 1
                FROM next_job
                WHERE j."_id" = next_job."_id"
                RETURNING j."_id"
                "#,
            )
            .bind(agent_id)
            .bind(expected_identifier)
            .bind(now)
            .bind(lease_expires_at)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?
        };

        let Some(job_id) = claimed_id else {
            return Ok(None);
        };
        Ok(self.get_job(job_id).await?.map(|(job, _)| job))
    }

    /// Renews a `RunnerJob`'s lease in PostgreSQL if still owned by `owner_id` and not expired.
    pub async fn heartbeat_job(
        &self,
        job_id: Uuid,
        owner_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<bool, PgRunbookStoreError> {
        let next_lease = now + ChronoDuration::milliseconds(JOB_LEASE_MS as i64);
        let res = sqlx::query(
            r#"
            UPDATE "RunnerJob"
            SET "status" = 'Running',
                "startedAt" = COALESCE("startedAt", $3),
                "leaseExpiresAt" = $4,
                "updatedAt" = NOW(),
                "version" = "version" + 1
            WHERE "_id" = $1
              AND "assignedAgentId" = $2
              AND "status" IN ('Claimed', 'Running')
              AND ("leaseExpiresAt" IS NULL OR "leaseExpiresAt" >= $3)
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(job_id)
        .bind(owner_id)
        .bind(now)
        .bind(next_lease)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected() > 0)
    }

    /// Records a terminal result for a `RunnerJob` in PostgreSQL if held by `owner_id`.
    /// Returns `Ok(Some(runbook_execution_id))` if accepted, `Ok(None)` if not held or already terminal.
    pub async fn submit_job_result(
        &self,
        job_id: Uuid,
        owner_id: Uuid,
        result: &RunnerJobResult,
        now: DateTime<Utc>,
    ) -> Result<Option<Option<Uuid>>, PgRunbookStoreError> {
        let final_status = if result.success {
            job_status_to_str(RunnerJobStatus::Completed)
        } else {
            job_status_to_str(RunnerJobStatus::Failed)
        };
        let row = sqlx::query(
            r#"
            UPDATE "RunnerJob"
            SET "status" = $3,
                "output" = $4,
                "exitCode" = $5,
                "errorMessage" = $6,
                "leaseExpiresAt" = NULL,
                "completedAt" = $7,
                "updatedAt" = NOW(),
                "version" = "version" + 1
            WHERE "_id" = $1
              AND "assignedAgentId" = $2
              AND "status" IN ('Claimed', 'Running')
              AND "deletedAt" IS NULL
            RETURNING "runbookExecutionId"
            "#,
        )
        .bind(job_id)
        .bind(owner_id)
        .bind(final_status)
        .bind(&result.output)
        .bind(result.exit_code)
        .bind(result.error_message.as_deref())
        .bind(now)
        .fetch_optional(&self.pool)
        .await?;

        match row {
            Some(r) => Ok(Some(r.try_get("runbookExecutionId")?)),
            None => Ok(None),
        }
    }

    /// Cancels all non-terminal `RunnerJob`s belonging to `execution_id`.
    pub async fn cancel_jobs_for_execution(
        &self,
        execution_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<u64, PgRunbookStoreError> {
        let res = sqlx::query(
            r#"
            UPDATE "RunnerJob"
            SET "status" = 'Cancelled',
                "errorMessage" = 'Runbook execution was cancelled.',
                "leaseExpiresAt" = NULL,
                "completedAt" = $2,
                "updatedAt" = NOW(),
                "version" = "version" + 1
            WHERE "runbookExecutionId" = $1
              AND "status" IN ('Pending', 'Claimed', 'Running')
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(execution_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(res.rows_affected())
    }

    // ========================================================================
    // Kubernetes AI Agent (`"KubernetesAiAgent"`)
    // ========================================================================

    /// Reads a `KubernetesAiAgent` by ID. Note: `agent.key` holds the stored `"keyHash"`
    /// when loaded from PostgreSQL; authenticate using [`Self::verify_agent_key`].
    pub async fn get_kubernetes_ai_agent(
        &self,
        agent_id: Uuid,
    ) -> Result<Option<RegisteredKubernetesAiAgent>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT a."_id", a."projectId", kc."clusterIdentifier", a."keyHash",
                   a."connectionStatus", a."lastAliveAt", a."agentVersion"
            FROM "KubernetesAiAgent" a
            INNER JOIN "KubernetesCluster" kc ON kc."_id" = a."kubernetesClusterId"
            WHERE a."_id" = $1 AND a."deletedAt" IS NULL
            "#,
        )
        .bind(agent_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let conn_raw: String = row.try_get("connectionStatus")?;
        let key_hash: Option<String> = row.try_get("keyHash")?;
        Ok(Some(RegisteredKubernetesAiAgent {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            cluster_identifier: row.try_get("clusterIdentifier")?,
            key: key_hash.unwrap_or_default(),
            connection_status: connection_status_from_str(Some(&conn_raw)),
            last_alive: row.try_get("lastAliveAt")?,
            version: row.try_get("agentVersion")?,
        }))
    }

    /// Finds the `KubernetesAiAgent` registered for `(project_id, cluster_identifier)`.
    pub async fn find_kubernetes_ai_agent_by_cluster(
        &self,
        project_id: Uuid,
        cluster_identifier: &str,
    ) -> Result<Option<RegisteredKubernetesAiAgent>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT a."_id", a."projectId", kc."clusterIdentifier", a."keyHash",
                   a."connectionStatus", a."lastAliveAt", a."agentVersion"
            FROM "KubernetesAiAgent" a
            INNER JOIN "KubernetesCluster" kc ON kc."_id" = a."kubernetesClusterId"
            WHERE a."projectId" = $1
              AND kc."clusterIdentifier" = $2
              AND a."deletedAt" IS NULL
            LIMIT 1
            "#,
        )
        .bind(project_id)
        .bind(cluster_identifier)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let conn_raw: String = row.try_get("connectionStatus")?;
        let key_hash: Option<String> = row.try_get("keyHash")?;
        Ok(Some(RegisteredKubernetesAiAgent {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            cluster_identifier: row.try_get("clusterIdentifier")?,
            key: key_hash.unwrap_or_default(),
            connection_status: connection_status_from_str(Some(&conn_raw)),
            last_alive: row.try_get("lastAliveAt")?,
            version: row.try_get("agentVersion")?,
        }))
    }

    /// Inserts or updates a `KubernetesAiAgent` row, storing `sha256_hex(plaintext_key)` in `"keyHash"`,
    /// and returns the bound `"KubernetesCluster"."_id"` UUID.
    pub async fn upsert_kubernetes_ai_agent(
        &self,
        agent: &RegisteredKubernetesAiAgent,
        plaintext_key: &str,
    ) -> Result<Uuid, PgRunbookStoreError> {
        let cluster_id = self
            .ensure_kubernetes_cluster(agent.project_id, &agent.cluster_identifier)
            .await?;
        let key_hash = sha256_hex(plaintext_key);
        let now = agent.last_alive.unwrap_or_else(Utc::now);

        sqlx::query(
            r#"
            INSERT INTO "KubernetesAiAgent" (
                "_id", "createdAt", "updatedAt", "version", "projectId",
                "kubernetesClusterId", "keyHash", "agentVersion",
                "lastAliveAt", "connectionStatus", "lastRegisteredAt"
            )
            VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7, $6)
            ON CONFLICT ("_id") DO UPDATE SET
                "updatedAt" = NOW(),
                "version" = "KubernetesAiAgent"."version" + 1,
                "keyHash" = EXCLUDED."keyHash",
                "agentVersion" = COALESCE(EXCLUDED."agentVersion", "KubernetesAiAgent"."agentVersion"),
                "lastAliveAt" = EXCLUDED."lastAliveAt",
                "connectionStatus" = EXCLUDED."connectionStatus",
                "lastRegisteredAt" = EXCLUDED."lastRegisteredAt"
            "#,
        )
        .bind(agent.id)
        .bind(agent.project_id)
        .bind(cluster_id)
        .bind(&key_hash)
        .bind(agent.version.as_deref())
        .bind(now)
        .bind(connection_status_to_str(agent.connection_status))
        .execute(&self.pool)
        .await?;
        Ok(cluster_id)
    }

    /// How many agents of `table` the project holds, and how many of them were created since
    /// `since` (`assertAgentMayBeCreated`'s two counts).
    pub async fn count_ai_agents(
        &self,
        table: AiAgentTable,
        project_id: Uuid,
        since: DateTime<Utc>,
    ) -> Result<(i64, i64), PgRunbookStoreError> {
        let row = sqlx::query(table.counts_sql())
            .bind(project_id)
            .bind(since)
            .fetch_one(&self.pool)
            .await?;
        Ok((row.try_get("total")?, row.try_get("lastHour")?))
    }

    /// Removes the project's resource AI agents not heard from since `before`, or never
    /// (`ResourceAiAgentService.reclaimLongOfflineAgents`): how many.
    pub async fn reclaim_resource_ai_agents_silent_since(
        &self,
        project_id: Uuid,
        before: DateTime<Utc>,
    ) -> Result<u64, PgRunbookStoreError> {
        let removed = sqlx::query(
            r#"UPDATE "ResourceAiAgent" SET "deletedAt" = NOW(), "updatedAt" = NOW()
               WHERE "projectId" = $1 AND "deletedAt" IS NULL
                 AND ("lastAliveAt" IS NULL OR "lastAliveAt" < $2)"#,
        )
        .bind(project_id)
        .bind(before)
        .execute(&self.pool)
        .await?;
        Ok(removed.rows_affected())
    }

    /// Updates `KubernetesAiAgent` liveness timestamp & connected status.
    pub async fn heartbeat_kubernetes_ai_agent(
        &self,
        agent_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<(), PgRunbookStoreError> {
        sqlx::query(
            r#"
            UPDATE "KubernetesAiAgent"
            SET "lastAliveAt" = $2,
                "connectionStatus" = 'connected',
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(agent_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Marks `KubernetesAiAgent` disconnected.
    pub async fn disconnect_kubernetes_ai_agent(
        &self,
        agent_id: Uuid,
    ) -> Result<(), PgRunbookStoreError> {
        sqlx::query(
            r#"
            UPDATE "KubernetesAiAgent"
            SET "connectionStatus" = 'disconnected',
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(agent_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    // ========================================================================
    // Resource AI Agent (`"ResourceAiAgent"`)
    // ========================================================================

    /// Reads a `ResourceAiAgent` by ID (`agent.key` holds `"keyHash"`).
    pub async fn get_resource_ai_agent(
        &self,
        agent_id: Uuid,
    ) -> Result<Option<RegisteredResourceAiAgent>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "resourceType", "resourceIdentifier",
                   "keyHash", "connectionStatus", "lastAliveAt", "agentVersion"
            FROM "ResourceAiAgent"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(agent_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let conn_raw: String = row.try_get("connectionStatus")?;
        let resource_identifier: String = row
            .try_get::<Option<String>, _>("resourceIdentifier")?
            .unwrap_or_default();
        let key_hash: Option<String> = row.try_get("keyHash")?;
        Ok(Some(RegisteredResourceAiAgent {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            resource_type: row.try_get("resourceType")?,
            resource_identifier: resource_identifier.clone(),
            resource_name: resource_identifier,
            key: key_hash.unwrap_or_default(),
            connection_status: connection_status_from_str(Some(&conn_raw)),
            last_alive: row.try_get("lastAliveAt")?,
            version: row.try_get("agentVersion")?,
        }))
    }

    /// Finds the `ResourceAiAgent` registered for `(project_id, resource_type, resource_identifier)`.
    ///
    /// The agent of the resource `resource_id` comes first, whatever name it registered under:
    /// a resource has one agent.
    pub async fn find_resource_ai_agent(
        &self,
        project_id: Uuid,
        resource_type: &str,
        resource_identifier: &str,
        resource_id: Option<Uuid>,
    ) -> Result<Option<RegisteredResourceAiAgent>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "resourceType", "resourceIdentifier",
                   "keyHash", "connectionStatus", "lastAliveAt", "agentVersion"
            FROM "ResourceAiAgent"
            WHERE "projectId" = $1
              AND "resourceType" = $2
              AND ("resourceIdentifier" = $3 OR "resourceId" = $4)
              AND "deletedAt" IS NULL
            ORDER BY ("resourceId" IS NOT DISTINCT FROM $4) DESC, "createdAt" ASC
            LIMIT 1
            "#,
        )
        .bind(project_id)
        .bind(resource_type)
        .bind(resource_identifier)
        .bind(resource_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let conn_raw: String = row.try_get("connectionStatus")?;
        let ident: String = row
            .try_get::<Option<String>, _>("resourceIdentifier")?
            .unwrap_or_default();
        let key_hash: Option<String> = row.try_get("keyHash")?;
        Ok(Some(RegisteredResourceAiAgent {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            resource_type: row.try_get("resourceType")?,
            resource_identifier: ident.clone(),
            resource_name: ident,
            key: key_hash.unwrap_or_default(),
            connection_status: connection_status_from_str(Some(&conn_raw)),
            last_alive: row.try_get("lastAliveAt")?,
            version: row.try_get("agentVersion")?,
        }))
    }

    /// Reads the stored `"resourceId"` UUID of a `ResourceAiAgent`.
    pub async fn get_resource_ai_agent_resource_id(
        &self,
        agent_id: Uuid,
    ) -> Result<Option<Uuid>, PgRunbookStoreError> {
        let row: Option<Uuid> = sqlx::query_scalar(
            r#"
            SELECT "resourceId"
            FROM "ResourceAiAgent"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            LIMIT 1
            "#,
        )
        .bind(agent_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(row)
    }

    /// Inserts or updates a `ResourceAiAgent` row, storing `sha256_hex(plaintext_key)` in `"keyHash"`,
    /// and returns the bound `"resourceId"` UUID.
    pub async fn upsert_resource_ai_agent(
        &self,
        agent: &RegisteredResourceAiAgent,
        plaintext_key: &str,
        explicit_resource_id: Option<Uuid>,
    ) -> Result<Uuid, PgRunbookStoreError> {
        let key_hash = sha256_hex(plaintext_key);
        let now = agent.last_alive.unwrap_or_else(Utc::now);
        let resource_id = match explicit_resource_id {
            Some(rid) => rid,
            None => self
                .get_resource_ai_agent_resource_id(agent.id)
                .await?
                .unwrap_or_else(|| {
                    deterministic_resource_uuid(
                        agent.project_id,
                        &agent.resource_type,
                        &agent.resource_identifier,
                    )
                }),
        };

        sqlx::query(
            r#"
            INSERT INTO "ResourceAiAgent" (
                "_id", "createdAt", "updatedAt", "version", "projectId",
                "resourceType", "resourceId", "resourceIdentifier", "keyHash",
                "agentVersion", "lastAliveAt", "connectionStatus", "lastRegisteredAt"
            )
            VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7, $8, $9, $8)
            ON CONFLICT ("_id") DO UPDATE SET
                "updatedAt" = NOW(),
                "version" = "ResourceAiAgent"."version" + 1,
                "keyHash" = EXCLUDED."keyHash",
                "resourceId" = EXCLUDED."resourceId",
                "resourceIdentifier" = EXCLUDED."resourceIdentifier",
                "agentVersion" = COALESCE(EXCLUDED."agentVersion", "ResourceAiAgent"."agentVersion"),
                "lastAliveAt" = EXCLUDED."lastAliveAt",
                "connectionStatus" = EXCLUDED."connectionStatus",
                "lastRegisteredAt" = EXCLUDED."lastRegisteredAt"
            "#,
        )
        .bind(agent.id)
        .bind(agent.project_id)
        .bind(&agent.resource_type)
        .bind(resource_id)
        .bind(&agent.resource_identifier)
        .bind(&key_hash)
        .bind(agent.version.as_deref())
        .bind(now)
        .bind(connection_status_to_str(agent.connection_status))
        .execute(&self.pool)
        .await?;
        Ok(resource_id)
    }

    /// The row of the resource an agent names itself by, in its project (Node's
    /// `resolveResource`); none while OneUptime has not seen that resource, or for a type it
    /// keeps no rows of.
    pub async fn find_agent_resource(
        &self,
        project_id: Uuid,
        resource_type: &str,
        resource_identifier: &str,
    ) -> Result<Option<Uuid>, PgRunbookStoreError> {
        if resource_type == DATABASE_SERVER_RESOURCE_TYPE {
            return self
                .find_database_server_of_agent(project_id, resource_identifier)
                .await;
        }
        let Some((_, statement)) = AGENT_RESOURCE_STATEMENTS
            .iter()
            .find(|(of, _)| *of == resource_type)
        else {
            return Ok(None);
        };
        Ok(sqlx::query_scalar(*statement)
            .bind(project_id)
            .bind(resource_identifier.trim())
            .fetch_optional(&self.pool)
            .await?)
    }

    /// The database a Database Agent serves (`resolveDatabaseServerId`): the one whose id it
    /// was given (`DATABASE_SERVER_ID`), or the one that owns the endpoint it names as
    /// `<system>|<address>[:<port>]`.
    async fn find_database_server_of_agent(
        &self,
        project_id: Uuid,
        resource_identifier: &str,
    ) -> Result<Option<Uuid>, PgRunbookStoreError> {
        let identifier = resource_identifier.trim();
        if let Ok(pinned) = Uuid::parse_str(identifier) {
            return Ok(sqlx::query_scalar(
                r#"SELECT "_id" FROM "DatabaseServer"
                   WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
            )
            .bind(pinned)
            .bind(project_id)
            .fetch_optional(&self.pool)
            .await?);
        }
        let endpoint = database_endpoint_of_identity(identifier);
        Ok(sqlx::query_scalar(
            r#"SELECT ds."_id" FROM "DatabaseServer" ds
               LEFT JOIN "DatabaseServerEndpoint" de
                 ON de."databaseServerId" = ds."_id" AND de."deletedAt" IS NULL
                AND de."projectId" = ds."projectId" AND de."endpoint" = $3
               WHERE ds."projectId" = $1 AND ds."deletedAt" IS NULL
                 AND (de."_id" IS NOT NULL OR LOWER(ds."databaseIdentifier") = LOWER($2))
               ORDER BY (de."_id" IS NOT NULL) DESC, ds."createdAt" ASC
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(identifier)
        .bind(endpoint.unwrap_or_default())
        .fetch_optional(&self.pool)
        .await?)
    }

    /// Keeps `posture` on the agent's row, when it differs from the one there.
    pub async fn set_resource_ai_agent_posture(
        &self,
        agent_id: Uuid,
        posture: &Value,
    ) -> Result<(), PgRunbookStoreError> {
        sqlx::query(
            r#"UPDATE "ResourceAiAgent" SET "posture" = $2
               WHERE "_id" = $1 AND "deletedAt" IS NULL AND "posture" IS DISTINCT FROM $2"#,
        )
        .bind(agent_id)
        .bind(posture)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Ties an agent that registered before OneUptime had seen its resource to the resource's
    /// row, once there is one; an agent whose resource is known is left as it is.
    pub async fn tie_agent_to_resource(
        &self,
        agent_id: Uuid,
    ) -> Result<Option<Uuid>, PgRunbookStoreError> {
        let Some(row) = sqlx::query(
            r#"SELECT "projectId", "resourceType", "resourceIdentifier", "resourceId"
               FROM "ResourceAiAgent" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(agent_id)
        .fetch_optional(&self.pool)
        .await?
        else {
            return Ok(None);
        };
        let project_id: Uuid = row.try_get("projectId")?;
        let resource_type: String = row.try_get("resourceType")?;
        let identifier: Option<String> = row.try_get("resourceIdentifier")?;
        let resource_id: Uuid = row.try_get("resourceId")?;
        let identifier = identifier.unwrap_or_default();
        // Only the id made up for a resource nobody had seen is replaced.
        if identifier.trim().is_empty()
            || resource_id != deterministic_resource_uuid(project_id, &resource_type, &identifier)
        {
            return Ok(Some(resource_id));
        }
        let Some(found) = self
            .find_agent_resource(project_id, &resource_type, &identifier)
            .await?
            .filter(|found| *found != resource_id)
        else {
            return Ok(Some(resource_id));
        };
        // A resource has one agent: where another holds it already, this one keeps its own id.
        let tied = sqlx::query(
            r#"UPDATE "ResourceAiAgent" AS agent SET "resourceId" = $2
               WHERE agent."_id" = $1
                 AND NOT EXISTS (
                   SELECT 1 FROM "ResourceAiAgent" other
                   WHERE other."projectId" = agent."projectId"
                     AND other."resourceType" = agent."resourceType"
                     AND other."resourceId" = $2
                     AND other."deletedAt" IS NULL)"#,
        )
        .bind(agent_id)
        .bind(found)
        .execute(&self.pool)
        .await?;
        Ok(Some(if tied.rows_affected() == 1 {
            found
        } else {
            resource_id
        }))
    }

    /// Updates `ResourceAiAgent` liveness timestamp & connected status.
    pub async fn heartbeat_resource_ai_agent(
        &self,
        agent_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<(), PgRunbookStoreError> {
        sqlx::query(
            r#"
            UPDATE "ResourceAiAgent"
            SET "lastAliveAt" = $2,
                "connectionStatus" = 'connected',
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(agent_id)
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Marks `ResourceAiAgent` disconnected.
    pub async fn disconnect_resource_ai_agent(
        &self,
        agent_id: Uuid,
    ) -> Result<(), PgRunbookStoreError> {
        sqlx::query(
            r#"
            UPDATE "ResourceAiAgent"
            SET "connectionStatus" = 'disconnected',
                "updatedAt" = NOW()
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(agent_id)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Constant-time check of a presented AI agent key against the agent's stored `keyHash`: the
    /// hash of what was presented must be it, as Node's `KubernetesAiAgentService` and
    /// `ResourceAiAgentService` compared, so the stored hash itself lets nobody in.
    pub fn verify_agent_key(presented: &str, stored_key_hash: &str) -> bool {
        !presented.is_empty()
            && !stored_key_hash.is_empty()
            && timing_safe_equal(&sha256_hex(presented), stored_key_hash)
    }

    // ========================================================================
    // ExternalMcpServer, TelemetryIngestionKey, RunbookSecret
    // ========================================================================

    /// Whether `Project.enableAi` is on for `project_id` (Node's `AiCommandKillSwitch.isAiOff`,
    /// negated): a project that is gone may not run AI commands.
    pub async fn is_project_ai_enabled(
        &self,
        project_id: Uuid,
    ) -> Result<bool, PgRunbookStoreError> {
        let enabled: Option<Option<bool>> = sqlx::query_scalar(
            r#"
            SELECT "enableAi"
            FROM "Project"
            WHERE "_id" = $1 AND "deletedAt" IS NULL
            "#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        // `enableAi === false` is off; a row without a value is on, as in Node.
        Ok(enabled.is_some_and(|enabled| enabled != Some(false)))
    }

    /// Whether the job `job_id` is a Test access job (`AiCommandKillSwitch.isAccessTestJob`): an
    /// `AiInvestigation` command no AI run and no remediation suggestion sent, which Enable AI
    /// never holds.
    pub async fn is_ai_access_test_job(&self, job_id: Uuid) -> Result<bool, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT "origin", "aiRunId", "autoRemediationSuggestionId"
            FROM "RunnerJob"
            WHERE "_id" = $1
            "#,
        )
        .bind(job_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(false);
        };
        let origin: Option<String> = row.try_get("origin")?;
        let ai_run_id: Option<Uuid> = row.try_get("aiRunId")?;
        let suggestion_id: Option<Uuid> = row.try_get("autoRemediationSuggestionId")?;
        Ok(origin.as_deref() == Some("AiInvestigation")
            && ai_run_id.is_none()
            && suggestion_id.is_none())
    }

    /// A stored secret, decrypted, trimmed; `None` when empty or not readable with this
    /// server's `ENCRYPTION_SECRET`.
    fn decrypted_secret(&self, stored: Option<String>) -> Option<String> {
        self.decrypt_secret_column(stored)
            .map(|plain| plain.trim().to_string())
            .filter(|plain| !plain.is_empty())
    }

    /// The saved headers of an `ExternalMcpServer` (`readExternalMcpServerHeaders`), each value
    /// decrypted: Node encrypts every value and keeps the names readable; a value written before
    /// that, or by this server's CRUD, is read as it is. The proxy's own metadata
    /// (`_oneuptimeRunnerProxy`, an object) and empty values are left out.
    fn decrypted_mcp_headers(&self, stored: Option<Value>) -> Vec<(String, String)> {
        let map = match stored {
            Some(Value::Object(map)) => map,
            // A column encrypted whole holds the JSON of the headers.
            Some(Value::String(text)) => match self
                .decrypt_secret_column(Some(text))
                .and_then(|plain| serde_json::from_str::<Value>(&plain).ok())
            {
                Some(Value::Object(map)) => map,
                _ => return Vec::new(),
            },
            _ => return Vec::new(),
        };
        let mut headers = Vec::new();
        for (name, value) in map {
            let Value::String(value) = value else {
                continue;
            };
            let name = name.trim().to_string();
            let Some(value) = self.decrypted_secret(Some(value)) else {
                continue;
            };
            if !name.is_empty() {
                headers.push((name, value));
            }
        }
        headers
    }

    /// Loads an `ExternalMcpServer` of `project_id` for an `McpProxy` job, its sign-in secrets
    /// decrypted (Node's `prepareMcpProxyClaim`): the headers to send - `Authorization: Bearer`
    /// for `BearerToken`, the saved headers for `Headers` - or the OAuth client for
    /// `OAuthClientCredentials`, and the values to keep out of the job's output. `None` when
    /// there is no such server in the project; a disabled server is returned with
    /// `is_enabled: false`.
    pub async fn get_external_mcp_server(
        &self,
        id: Uuid,
        project_id: Uuid,
    ) -> Result<Option<ExternalMcpServerConfig>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT "_id", "projectId", "url", "authType", "bearerToken", "headers",
                   "transport", "isEnabled", "oauthTokenUrl", "oauthClientId",
                   "oauthClientSecret", "oauthScope", "oauthAudience"
            FROM "ExternalMcpServer"
            WHERE "_id" = $1
              AND "projectId" = $2
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let text = |name: &str| -> Result<Option<String>, PgRunbookStoreError> {
            Ok(row
                .try_get::<Option<String>, _>(name)?
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty()))
        };
        let auth_type = text("authType")?.unwrap_or_default();
        let mut headers: HashMap<String, String> = HashMap::new();
        let mut secret_values = Vec::new();
        let mut oauth = None;
        match auth_type.as_str() {
            // "Bearer" is how rows written by the first Rust releases name it.
            "BearerToken" | "Bearer" => {
                if let Some(token) = self.decrypted_secret(row.try_get("bearerToken")?) {
                    headers.insert("Authorization".to_string(), format!("Bearer {token}"));
                    secret_values.push(token);
                }
            }
            "Headers" => {
                for (name, value) in self.decrypted_mcp_headers(row.try_get("headers")?) {
                    secret_values.push(value.clone());
                    headers.insert(name, value);
                }
            }
            "OAuthClientCredentials" => {
                let client_secret = self.decrypted_secret(row.try_get("oauthClientSecret")?);
                if let (Some(token_url), Some(client_id), Some(client_secret)) = (
                    text("oauthTokenUrl")?,
                    text("oauthClientId")?,
                    client_secret,
                ) {
                    let mut client = Map::new();
                    client.insert("tokenUrl".to_string(), Value::String(token_url));
                    client.insert("clientId".to_string(), Value::String(client_id));
                    client.insert(
                        "clientSecret".to_string(),
                        Value::String(client_secret.clone()),
                    );
                    if let Some(scope) = text("oauthScope")? {
                        client.insert("scope".to_string(), Value::String(scope));
                    }
                    if let Some(audience) = text("oauthAudience")? {
                        client.insert("audience".to_string(), Value::String(audience));
                    }
                    oauth = Some(Value::Object(client));
                    secret_values.push(client_secret);
                }
            }
            _ => {}
        }
        let transport = text("transport")?.unwrap_or_else(|| "http".to_string());

        Ok(Some(ExternalMcpServerConfig {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            endpoint: row.try_get("url")?,
            transport,
            headers,
            oauth,
            secret_values,
            is_enabled: row.try_get::<Option<bool>, _>("isEnabled")?.unwrap_or(true),
        }))
    }

    /// Resolves a `"TelemetryIngestionKey"` token to its owning `projectId`
    /// (checking enabled status, expiry, SHA-256 hash, raw key, and `ou_crypto`-encrypted
    /// `SaltedAES` `secretKey` columns using `encryption_secret`/`previous_encryption_secret`
    /// in constant time, `#14470` #1).
    pub async fn resolve_telemetry_ingest_project(
        &self,
        token: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<Uuid>, PgRunbookStoreError> {
        Ok(self
            .resolve_telemetry_ingest_key(token, now)
            .await?
            .map(|key| key.project_id))
    }

    /// The telemetry ingestion key `token` is, as an agent's registration presents it: its
    /// project, its type and the service it is pinned to (`TelemetryIngest`'s policy).
    pub async fn resolve_telemetry_ingest_key(
        &self,
        token: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<PresentedIngestKey>, PgRunbookStoreError> {
        let token_hash = sha256_hex(token);
        let rows = sqlx::query(
            r#"
            SELECT "_id", "projectId", "secretKey", "secretKeyHash", "keyType", "pinnedServiceName",
                   "requestsPerMinuteLimit"
            FROM "TelemetryIngestionKey"
            WHERE "isEnabled" = true
              AND "deletedAt" IS NULL
              AND ("expiresAt" IS NULL OR "expiresAt" > $1)
              AND ("secretKeyHash" = $2 OR "secretKey" = $3)
            LIMIT 4
            "#,
        )
        .bind(now)
        .bind(&token_hash)
        .bind(token)
        .fetch_all(&self.pool)
        .await?;

        for row in rows {
            let project_id: Uuid = row.try_get("projectId")?;
            let secret_key: String = row.try_get("secretKey")?;
            let secret_key_hash: Option<String> = row.try_get("secretKeyHash")?;
            let hash_matches = secret_key_hash
                .as_deref()
                .is_some_and(|h| timing_safe_equal(&token_hash, h));
            let decrypted_matches = self
                .decrypt_secret_column(Some(secret_key.clone()))
                .is_some_and(|plain| timing_safe_equal(token, &plain));
            if hash_matches || timing_safe_equal(token, &secret_key) || decrypted_matches {
                return Ok(Some(PresentedIngestKey::of_row(project_id, &row)));
            }
        }

        // Encrypted-at-rest fallback: when `"secretKey"` holds a `SaltedAES` ciphertext
        // (`U2FsdGVkX1...`) without a populated `"secretKeyHash"`, decrypt with `ou_crypto`
        // (honoring `encryption_secret` + `previous_encryption_secret` rotation).
        if self.encryption_secret.is_some() {
            let enc_rows = sqlx::query(
                r#"
                SELECT "_id", "projectId", "secretKey", "keyType", "pinnedServiceName",
                       "requestsPerMinuteLimit"
                FROM "TelemetryIngestionKey"
                WHERE "isEnabled" = true
                  AND "deletedAt" IS NULL
                  AND ("expiresAt" IS NULL OR "expiresAt" > $1)
                  AND "secretKey" LIKE 'U2FsdGVkX1%'
                "#,
            )
            .bind(now)
            .fetch_all(&self.pool)
            .await?;

            for row in enc_rows {
                let project_id: Uuid = row.try_get("projectId")?;
                let secret_key: String = row.try_get("secretKey")?;
                if let Some(plain) = self.decrypt_secret_column(Some(secret_key)) {
                    if timing_safe_equal(token, &plain) {
                        return Ok(Some(PresentedIngestKey::of_row(project_id, &row)));
                    }
                }
            }
        }
        Ok(None)
    }

    /// Authenticates a `ouca_<cloudAccountId>_<64-hex>` Cloud AI Agent key against
    /// `"CloudAccount"."aiAgentKeys"` (matching `CloudAiAgentKeyAuthentication.ts`, `#14470` #2).
    ///
    /// Promotes a matched non-expired `pending` key to `current` and sets
    /// `isOwnKeyRequired = true` on `"CloudAccount"."aiAgentKeys"`.
    pub async fn resolve_cloud_ai_agent_key(
        &self,
        presented_key: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<CloudAiAgentAuthResult>, PgRunbookStoreError> {
        let Some((cloud_account_id, _)) = parse_cloud_ai_agent_key(presented_key) else {
            return Ok(None);
        };
        let row = sqlx::query(
            r#"
            SELECT ca."_id", ca."projectId", ca."provider", ca."accountId", ca."aiAgentKeys"
            FROM "CloudAccount" ca
            INNER JOIN "Project" p ON p."_id" = ca."projectId"
            WHERE ca."_id" = $1
              AND ca."deletedAt" IS NULL
              AND p."deletedAt" IS NULL
              AND p."isBlocked" = false
            LIMIT 1
            "#,
        )
        .bind(cloud_account_id)
        .fetch_optional(&self.pool)
        .await?;

        let Some(row) = row else {
            return Ok(None);
        };
        let project_id: Uuid = row.try_get("projectId")?;
        let provider: String = row.try_get("provider")?;
        let account_id: String = row.try_get("accountId")?;
        let Some(mut keys_val) = row.try_get::<Option<Value>, _>("aiAgentKeys")? else {
            return Ok(None);
        };
        let Some(keys_obj) = keys_val.as_object_mut() else {
            return Ok(None);
        };

        let presented_hash = sha256_hex(presented_key.trim());

        // 1. Check `current.hash`.
        let matched_current = keys_obj
            .get("current")
            .and_then(Value::as_object)
            .and_then(|c| c.get("hash"))
            .and_then(Value::as_str)
            .is_some_and(|h| timing_safe_equal(&presented_hash, h));

        if matched_current {
            return Ok(Some(CloudAiAgentAuthResult {
                project_id,
                cloud_account_id,
                provider,
                account_id,
            }));
        }

        // 2. Check non-expired `pending` keys (within 24h of `madeAt`/`createdAt`).
        let cutoff = now - ChronoDuration::hours(CLOUD_AI_AGENT_PENDING_KEY_LIFETIME_HOURS);
        let matched_pending_idx =
            keys_obj
                .get("pending")
                .and_then(Value::as_array)
                .and_then(|arr| {
                    arr.iter().position(|entry| {
                        let Some(obj) = entry.as_object() else {
                            return false;
                        };
                        let Some(h) = obj.get("hash").and_then(Value::as_str) else {
                            return false;
                        };
                        let not_expired = obj
                            .get("madeAt")
                            .or_else(|| obj.get("createdAt"))
                            .and_then(Value::as_str)
                            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                            .map(|dt| dt.with_timezone(&Utc))
                            .is_none_or(|made_at| made_at >= cutoff);
                        not_expired && timing_safe_equal(&presented_hash, h)
                    })
                });

        let Some(idx) = matched_pending_idx else {
            return Ok(None);
        };

        // Promote matched pending key to `current` and enforce `isOwnKeyRequired = true`.
        if let Some(pending_arr) = keys_obj.get_mut("pending").and_then(Value::as_array_mut) {
            let mut promoted = pending_arr.remove(idx);
            if let Some(obj) = promoted.as_object_mut() {
                obj.entry("firstUsedAt".to_string())
                    .or_insert_with(|| Value::String(now.to_rfc3339()));
            }
            keys_obj.insert("current".to_string(), promoted);
            keys_obj.insert("isOwnKeyRequired".to_string(), Value::Bool(true));
            keys_obj.remove("revokedAt");
            sqlx::query(
                r#"
                UPDATE "CloudAccount"
                SET "aiAgentKeys" = $2,
                    "updatedAt" = NOW(),
                    "version" = "version" + 1
                WHERE "_id" = $1 AND "deletedAt" IS NULL
                "#,
            )
            .bind(cloud_account_id)
            .bind(&keys_val)
            .execute(&self.pool)
            .await?;
        }

        Ok(Some(CloudAiAgentAuthResult {
            project_id,
            cloud_account_id,
            provider,
            account_id,
        }))
    }

    /// Loads ephemeral `"RunbookSecret"` values for `project_id` and `names` at claim time.
    /// When `is_global_runner` is `true`, only secrets with `"isAvailableToGlobalRunners" = true`
    /// are returned.
    pub async fn load_project_secrets(
        &self,
        project_id: Uuid,
        names: &[String],
        is_global_runner: bool,
    ) -> Result<HashMap<String, String>, PgRunbookStoreError> {
        if names.is_empty() {
            return Ok(HashMap::new());
        }
        let rows = sqlx::query(
            r#"
            SELECT "name", "secretValue"
            FROM "RunbookSecret"
            WHERE "projectId" = $1
              AND "name" = ANY($2)
              AND "deletedAt" IS NULL
              AND ($3 = false OR "isAvailableToGlobalRunners" = true)
            "#,
        )
        .bind(project_id)
        .bind(names)
        .bind(is_global_runner)
        .fetch_all(&self.pool)
        .await?;

        let mut out = HashMap::with_capacity(rows.len());
        for row in rows {
            let name: String = row.try_get("name")?;
            let val: Option<String> = row.try_get("secretValue")?;
            if let Some(secret) = self.decrypt_secret_column(val) {
                out.insert(name, secret);
            }
        }
        Ok(out)
    }

    /// Reads the `runbookId` of `execution_id` when it belongs to `project_id`.
    pub async fn get_execution_runbook_id(
        &self,
        execution_id: Uuid,
        project_id: Uuid,
    ) -> Result<Option<Uuid>, PgRunbookStoreError> {
        let row = sqlx::query(
            r#"
            SELECT "runbookId"
            FROM "RunbookExecution"
            WHERE "_id" = $1
              AND "projectId" = $2
              AND "deletedAt" IS NULL
            "#,
        )
        .bind(execution_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;

        Ok(match row {
            Some(r) => r.try_get::<Option<Uuid>, _>("runbookId")?,
            None => None,
        })
    }

    /// Inserts or updates a `"RunbookVariable"` row and replaces its `"RunbookVariableRunner"`
    /// assignments inside a single transaction. Encrypts `"secretValue"` when `encryption_secret`
    /// is configured.
    pub async fn upsert_runbook_variable(
        &self,
        var: &RunbookVariableRecord,
    ) -> Result<(), PgRunbookStoreError> {
        let stored_value = if var.is_secret {
            None
        } else {
            var.value.clone()
        };
        let stored_secret = if var.is_secret {
            var.secret_value
                .as_deref()
                .map(|v| self.encrypt_secret_column(v))
        } else {
            None
        };

        let mut tx = self.pool.begin().await?;
        sqlx::query(
            r#"
            INSERT INTO "RunbookVariable" (
                "_id", "createdAt", "updatedAt", "version",
                "projectId", "runbookId", "name", "isSecret",
                "value", "secretValue", "isAvailableToGlobalRunners"
            )
            VALUES ($1, NOW(), NOW(), 1, $2, $3, $4, $5, $6, $7, $8)
            ON CONFLICT ("_id") DO UPDATE SET
                "updatedAt" = NOW(),
                "version" = "RunbookVariable"."version" + 1,
                "runbookId" = EXCLUDED."runbookId",
                "name" = EXCLUDED."name",
                "isSecret" = EXCLUDED."isSecret",
                "value" = EXCLUDED."value",
                "secretValue" = EXCLUDED."secretValue",
                "isAvailableToGlobalRunners" = EXCLUDED."isAvailableToGlobalRunners",
                "deletedAt" = NULL
            "#,
        )
        .bind(var.id)
        .bind(var.project_id)
        .bind(var.runbook_id)
        .bind(&var.name)
        .bind(var.is_secret)
        .bind(stored_value)
        .bind(stored_secret)
        .bind(var.is_available_to_global_runners)
        .execute(&mut *tx)
        .await?;

        sqlx::query(
            r#"
            DELETE FROM "RunbookVariableRunner"
            WHERE "runbookVariableId" = $1
            "#,
        )
        .bind(var.id)
        .execute(&mut *tx)
        .await?;

        for runner_id in &var.runner_ids {
            sqlx::query(
                r#"
                INSERT INTO "RunbookVariableRunner" ("runbookVariableId", "runnerId")
                VALUES ($1, $2)
                ON CONFLICT DO NOTHING
                "#,
            )
            .bind(var.id)
            .bind(runner_id)
            .execute(&mut *tx)
            .await?;
        }

        tx.commit().await?;
        Ok(())
    }

    /// Loads referenced `"RunbookVariable"` rows (plus their `"RunbookVariableRunner"` ACLs),
    /// falling back to project-global `"WorkflowVariable"` rows for missing globals as Node's
    /// `RunbookVariableResolver` does, decrypting secret columns with key-rotation support.
    pub async fn load_runbook_variables(
        &self,
        project_id: Uuid,
        runbook_id: Option<Uuid>,
        references: &[RunbookVariableReference],
    ) -> Result<Vec<RunbookVariableRecord>, PgRunbookStoreError> {
        if references.is_empty() {
            return Ok(Vec::new());
        }

        let mut global_names: Vec<String> = Vec::new();
        let mut local_names: Vec<String> = Vec::new();
        for reference in references {
            match reference.scope {
                RunbookVariableScope::Global => {
                    if !global_names.contains(&reference.name) {
                        global_names.push(reference.name.clone());
                    }
                }
                RunbookVariableScope::Local => {
                    if runbook_id.is_some() && !local_names.contains(&reference.name) {
                        local_names.push(reference.name.clone());
                    }
                }
            }
        }

        let mut records: Vec<RunbookVariableRecord> = Vec::new();
        let mut found_globals: HashSet<String> = HashSet::new();

        if !global_names.is_empty() {
            let rows = sqlx::query(
                r#"
                SELECT "_id", "projectId", "runbookId", "name", "isSecret",
                       "value", "secretValue", "isAvailableToGlobalRunners"
                FROM "RunbookVariable"
                WHERE "projectId" = $1
                  AND "runbookId" IS NULL
                  AND "name" = ANY($2)
                  AND "deletedAt" IS NULL
                "#,
            )
            .bind(project_id)
            .bind(&global_names)
            .fetch_all(&self.pool)
            .await?;

            for row in rows {
                let id: Uuid = row.try_get("_id")?;
                let name: String = row.try_get("name")?;
                let is_secret: bool = row.try_get("isSecret")?;
                let value: Option<String> = row.try_get("value")?;
                let raw_secret: Option<String> = row.try_get("secretValue")?;
                let secret_value = if is_secret {
                    self.decrypt_secret_column(raw_secret)
                } else {
                    None
                };
                let is_available_to_global_runners: bool =
                    row.try_get("isAvailableToGlobalRunners")?;
                found_globals.insert(name.clone());
                records.push(RunbookVariableRecord {
                    id,
                    project_id,
                    runbook_id: None,
                    name,
                    is_secret,
                    value,
                    secret_value,
                    is_available_to_global_runners,
                    runner_ids: Vec::new(),
                });
            }
        }

        if let Some(rid) = runbook_id {
            if !local_names.is_empty() {
                let rows = sqlx::query(
                    r#"
                    SELECT "_id", "projectId", "runbookId", "name", "isSecret",
                           "value", "secretValue", "isAvailableToGlobalRunners"
                    FROM "RunbookVariable"
                    WHERE "projectId" = $1
                      AND "runbookId" = $2
                      AND "name" = ANY($3)
                      AND "deletedAt" IS NULL
                    "#,
                )
                .bind(project_id)
                .bind(rid)
                .bind(&local_names)
                .fetch_all(&self.pool)
                .await?;

                for row in rows {
                    let id: Uuid = row.try_get("_id")?;
                    let name: String = row.try_get("name")?;
                    let is_secret: bool = row.try_get("isSecret")?;
                    let value: Option<String> = row.try_get("value")?;
                    let raw_secret: Option<String> = row.try_get("secretValue")?;
                    let secret_value = if is_secret {
                        self.decrypt_secret_column(raw_secret)
                    } else {
                        None
                    };
                    let is_available_to_global_runners: bool =
                        row.try_get("isAvailableToGlobalRunners")?;
                    records.push(RunbookVariableRecord {
                        id,
                        project_id,
                        runbook_id: Some(rid),
                        name,
                        is_secret,
                        value,
                        secret_value,
                        is_available_to_global_runners,
                        runner_ids: Vec::new(),
                    });
                }
            }
        }

        if !records.is_empty() {
            let var_ids: Vec<Uuid> = records.iter().map(|r| r.id).collect();
            let join_rows = sqlx::query(
                r#"
                SELECT "runbookVariableId", "runnerId"
                FROM "RunbookVariableRunner"
                WHERE "runbookVariableId" = ANY($1)
                "#,
            )
            .bind(&var_ids)
            .fetch_all(&self.pool)
            .await?;

            let mut runner_map: HashMap<Uuid, Vec<Uuid>> = HashMap::new();
            for row in join_rows {
                let var_id: Uuid = row.try_get("runbookVariableId")?;
                let runner_id: Uuid = row.try_get("runnerId")?;
                runner_map.entry(var_id).or_default().push(runner_id);
            }
            for rec in &mut records {
                if let Some(ids) = runner_map.remove(&rec.id) {
                    rec.runner_ids = ids;
                }
            }
        }

        // Fallback for missing global names to shared project-level `"WorkflowVariable"` rows,
        // matching Node's `RunbookVariableResolver.resolve` (non-secret or OAuth/secret globals).
        let missing_globals: Vec<String> = global_names
            .iter()
            .filter(|name| !found_globals.contains(name.as_str()))
            .cloned()
            .collect();
        if !missing_globals.is_empty() {
            if let Ok(wf_rows) = sqlx::query(
                r#"
                SELECT "_id", "name", "isSecret", "content"
                FROM "WorkflowVariable"
                WHERE "projectId" = $1
                  AND "workflowId" IS NULL
                  AND "name" = ANY($2)
                  AND "deletedAt" IS NULL
                "#,
            )
            .bind(project_id)
            .bind(&missing_globals)
            .fetch_all(&self.pool)
            .await
            {
                for row in wf_rows {
                    let Ok(id) = row.try_get::<Uuid, _>("_id") else {
                        continue;
                    };
                    let Ok(name) = row.try_get::<String, _>("name") else {
                        continue;
                    };
                    let is_secret = row.try_get::<bool, _>("isSecret").unwrap_or(false);
                    let raw_content = row.try_get::<Option<String>, _>("content").ok().flatten();
                    let resolved_content = if is_secret {
                        self.decrypt_secret_column(raw_content)
                    } else {
                        raw_content
                    };
                    records.push(RunbookVariableRecord {
                        id,
                        project_id,
                        runbook_id: None,
                        name,
                        is_secret,
                        value: (!is_secret).then(|| resolved_content.clone()).flatten(),
                        secret_value: is_secret.then_some(resolved_content).flatten(),
                        // WorkflowVariable secrets are never available to shared Global Runners.
                        is_available_to_global_runners: false,
                        runner_ids: Vec::new(),
                    });
                }
            }
        }

        Ok(records)
    }
}

/// Complete PostgreSQL + Valkey + `AuthResolver`-backed Runbook server state assembly.
///
/// Wires [`PgRunbookStore`], [`PgRunbookQueueDispatcher`], `AuthResolver`, `RateLimitStore`
/// and the cache the raised log levels are kept in cleanly into [`RunbookServerState`] and
/// [`crate::server_api::build_router`].
#[derive(Debug, Clone)]
pub struct PgRunbookServerState {
    store: Arc<PgRunbookStore>,
    engine: Arc<RunbookExecutionEngine>,
    server_state: Arc<RunbookServerState>,
}

impl PgRunbookServerState {
    /// Constructs a production [`PgRunbookServerState`] backed by `pool`, using
    /// [`PgRunbookQueueDispatcher`] over `ou_jobs::PgJobQueue` and [`DefaultWorkerStepExecutor`].
    pub fn new(
        pool: PgPool,
        auth_resolver: Option<Arc<dyn AuthResolver>>,
        rate_limit_store: Option<Arc<dyn RateLimitStore>>,
        raised_log_levels: Arc<dyn CacheBackend>,
    ) -> Self {
        Self::with_options(
            pool,
            Arc::new(DefaultWorkerStepExecutor::default()),
            ServerSecurityConfig::default(),
            auth_resolver,
            rate_limit_store,
            "runbook:",
            raised_log_levels,
        )
    }

    /// Constructs a [`PgRunbookServerState`] with custom worker step executor, security limits,
    /// and rate-limit key prefix.
    pub fn with_options(
        pool: PgPool,
        worker_executor: Arc<dyn WorkerStepExecutor>,
        security: ServerSecurityConfig,
        auth_resolver: Option<Arc<dyn AuthResolver>>,
        rate_limit_store: Option<Arc<dyn RateLimitStore>>,
        rate_limit_prefix: impl Into<String>,
        raised_log_levels: Arc<dyn CacheBackend>,
    ) -> Self {
        Self::with_store(
            Arc::new(PgRunbookStore::new(pool)),
            worker_executor,
            security,
            auth_resolver,
            rate_limit_store,
            rate_limit_prefix,
            raised_log_levels,
        )
    }

    /// Constructs a [`PgRunbookServerState`] around a caller-configured [`PgRunbookStore`]
    /// (for example with explicit encryption secrets). Global Runners' heartbeats are
    /// answered with the log level a master admin raised for them, kept in
    /// `raised_log_levels` (the cache every replica shares).
    pub fn with_store(
        store: Arc<PgRunbookStore>,
        worker_executor: Arc<dyn WorkerStepExecutor>,
        security: ServerSecurityConfig,
        auth_resolver: Option<Arc<dyn AuthResolver>>,
        rate_limit_store: Option<Arc<dyn RateLimitStore>>,
        rate_limit_prefix: impl Into<String>,
        raised_log_levels: Arc<dyn CacheBackend>,
    ) -> Self {
        let queue = Arc::new(PgRunbookQueueDispatcher::new(PgJobQueue::new(
            store.pool().clone(),
        )));
        let engine = Arc::new(
            RunbookExecutionEngine::new(queue, worker_executor).with_pg_store(store.clone()),
        );

        let mut state = RunbookServerState::with_security(engine.clone(), security)
            .with_pg_store(store.clone())
            .with_raised_log_levels(raised_log_levels);
        if let Some(resolver) = auth_resolver {
            state = state.with_auth_resolver(resolver);
        }
        if let Some(rl) = rate_limit_store {
            state = state.with_rate_limit_store_and_prefix(rl, rate_limit_prefix);
        }

        Self {
            store,
            engine,
            server_state: Arc::new(state),
        }
    }

    /// Returns the underlying [`PgRunbookStore`].
    pub fn store(&self) -> Arc<PgRunbookStore> {
        self.store.clone()
    }

    /// Returns the underlying [`RunbookExecutionEngine`].
    pub fn engine(&self) -> Arc<RunbookExecutionEngine> {
        self.engine.clone()
    }

    /// Returns the underlying [`RunbookServerState`].
    pub fn server_state(&self) -> Arc<RunbookServerState> {
        self.server_state.clone()
    }

    /// Builds the Axum [`axum::Router`] wired to this PostgreSQL-backed state.
    pub fn router(&self) -> axum::Router {
        crate::server_api::build_router(self.server_state.clone())
    }
}
