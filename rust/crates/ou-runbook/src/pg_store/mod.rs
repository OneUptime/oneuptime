//! PostgreSQL persistence store (`PgRunbookStore`) and server state builder
//! (`PgRunbookServerState`) backed by Node's exact PostgreSQL schema:
//! `"Runbook"`, `"RunbookExecution"`, `"Runner"`, `"RunnerJob"`,
//! `"KubernetesCluster"`, `"KubernetesAiAgent"`, `"ResourceAiAgent"`,
//! `"ExternalMcpServer"`, `"TelemetryIngestionKey"`, and `"RunbookSecret"`.

use crate::engine::{
    read_runbook_steps, DefaultWorkerStepExecutor, PgRunbookQueueDispatcher, Runbook,
    RunbookExecution, RunbookExecutionEngine, RunbookExecutionStatus, RunbookStepExecutionState,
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
use ou_model_hooks::code_repository::does_runner_work_in_a_repository;
use ou_model_hooks::resource_feeds::write_discovered_line_in;
use ou_model_hooks::resource_rules::{
    apply_rules_to_discovered_resource, queue_rules_of_discovered_resource,
};
use ou_model_hooks::runner::is_kubernetes_agent_runner_row;
use ou_model_hooks::DashboardUrl;
use ou_security::RateLimitStore;
use ou_telemetry::auto_create_budget::database_server_auto_create_budget;
use ou_telemetry::discovery::DiscoveredResource;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, ServiceResolutionError};
use ou_telemetry::OwnChanges;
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
    /// The resource an AI agent serves could not be added.
    #[error("the resource of an AI agent could not be added: {0}")]
    Resource(#[from] ServiceResolutionError),
}

/// How many of one project's jobs global Runners hold at once, at most
/// (`MAX_GLOBAL_RUNNER_JOBS_PER_PROJECT`), so no project keeps them to itself.
pub const MAX_GLOBAL_RUNNER_JOBS_PER_PROJECT: i64 = 3;

/// The type of a workflow variable whose value OneUptime fetches (`WorkflowVariableType.OAuth2`).
const OAUTH2_WORKFLOW_VARIABLE_TYPE: &str = "OAuth 2.0";

/// The advisory lock every global Runner's claim takes (`GLOBAL_RUNNER_CLAIM_LOCK_KEY`).
const GLOBAL_RUNNER_CLAIM_LOCK_KEY: &str = "global-runner-claim";

/// Computes lowercase SHA-256 hex digest of `secret` (matching Node's `keyHash` / `secretKeyHash`).
pub fn sha256_hex(secret: &str) -> String {
    ou_crypto::sha256_hex(secret.as_bytes())
}

/// Maximum accepted character length for a Cloud AI Agent key (`CLOUD_AI_AGENT_KEY_MAX_LENGTH`).
pub const CLOUD_AI_AGENT_KEY_MAX_LENGTH: usize = 128;
/// Required hex length of the random secret portion of a Cloud AI Agent key.
const CLOUD_AI_AGENT_KEY_SECRET_LENGTH: usize = 64;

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
    /// The SHA-256 the account keeps of the key; none for a key only this server's memory knows
    /// ([`RunbookServerState::add_cloud_ai_agent_key`]).
    pub key_hash: Option<String>,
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
/// (Node's `findOrCreateByIdentity`): the name or identifier its telemetry reports. A cloud
/// account is not among them: its agent registers for an account that is there, or not at all
/// ([`crate::cloud_account_agent`]).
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
    fn name(self) -> &'static str {
        match self {
            Self::Kubernetes => "KubernetesAiAgent",
            Self::Resource => "ResourceAiAgent",
        }
    }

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
    /// Where the people a feed names are linked to.
    dashboard: DashboardUrl,
    own_changes: Option<OwnChanges>,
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
            dashboard: DashboardUrl::from_env(&env),
            own_changes: None,
        }
    }

    /// Has every run, and every command of OneUptime AI, that ends through this store recorded
    /// as a change by `changes`.
    pub fn with_own_changes(mut self, changes: OwnChanges) -> Self {
        self.own_changes = Some(changes);
        self
    }

    /// Whether what ends through this store is recorded as a change.
    pub fn records_own_changes(&self) -> bool {
        self.own_changes.is_some()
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
        if plaintext.is_empty() || plaintext.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX) {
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
        if raw.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX) {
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
        Ok(Some(Runbook {
            id: row.try_get("_id")?,
            project_id: row.try_get("projectId")?,
            name: row.try_get("name")?,
            is_enabled: row.try_get("isEnabled")?,
            is_webhook_enabled: row.try_get("isWebhookEnabled")?,
            webhook_secret_key: self.decrypt_secret_column(row.try_get("webhookSecretKey")?),
            steps: read_runbook_steps(steps_json.as_ref()),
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
            Some(Value::Array(mut states)) => {
                // What was no object in the runbook was no step there, nor is it one here.
                states.retain(|state| state.get("step").is_some_and(Value::is_object));
                serde_json::from_value(Value::Array(states)).map_err(|err| {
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
        let trigger_details = match row.try_get("triggerDetails")? {
            Some(Value::Object(details)) => Some(details),
            _ => None,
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
            trigger_type: trigger_type_raw
                .filter(|value| !value.is_empty())
                .map(RunbookTriggerType::from),
            trigger_details,
            incident_id: row.try_get("incidentId")?,
            alert_id: row.try_get("alertId")?,
            scheduled_maintenance_id: row.try_get("scheduledMaintenanceId")?,
            triggered_by_user_id: row.try_get("triggeredByUserId")?,
            created_at: row.try_get("createdAt")?,
            started_at: row.try_get("startedAt")?,
            completed_at: row.try_get("completedAt")?,
            next_look_at: None,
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
        let trigger_details_json = exec.trigger_details.clone().map(Value::Object);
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
        .bind(exec.trigger_type.as_ref().map(RunbookTriggerType::as_str))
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

    /// Writes how far a run is, and answers the version it has now. Answers `None` and writes
    /// nothing when the run has ended or is gone, and when it was written since `read_at`, the
    /// version it was read at. What started the run and what it was given is never written again.
    pub async fn save_execution(
        &self,
        run: &RunbookExecution,
        read_at: Option<u64>,
    ) -> Result<Option<u64>, PgRunbookStoreError> {
        let read_at = read_at.map(|version| i64::try_from(version).unwrap_or(i64::MAX));
        let version: Option<i32> = sqlx::query_scalar(
            r#"
            UPDATE "RunbookExecution"
            SET "status" = $2,
                "stepExecutions" = $3,
                "startedAt" = $4,
                "completedAt" = $5,
                "failureReason" = $6,
                "stuckAfter" = $7,
                "updatedAt" = NOW(),
                "version" = "version" + 1
            WHERE "_id" = $1
              AND "deletedAt" IS NULL
              AND "status" NOT IN ('Cancelled', 'Completed', 'Failed')
              AND ($8::bigint IS NULL OR GREATEST("version", 1) = $8)
            RETURNING GREATEST("version", 1)
            "#,
        )
        .bind(run.id)
        .bind(execution_status_to_str(run.status))
        .bind(serde_json::to_value(&run.step_executions)?)
        .bind(run.started_at)
        .bind(run.completed_at)
        .bind(run.status_message.as_deref())
        .bind(run.stuck_after)
        .bind(read_at)
        .fetch_optional(&self.pool)
        .await?;
        // A run that has no start ran no step, and changed nothing: it could not be queued, or
        // was cancelled before.
        if version.is_some() && run.status.is_terminal() && run.started_at.is_some() {
            if let Some(changes) = &self.own_changes {
                changes.runbook_run_ended(run.id);
            }
        }
        Ok(version.and_then(|version| u64::try_from(version).ok()))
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

mod agents_and_secrets;
mod ai_agent_place;
mod ai_agent_settings;
mod cloud_account_agents;
mod in_cluster_runners;
mod runners_and_jobs;
