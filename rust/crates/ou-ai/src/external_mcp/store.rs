//! What Test connection reads and writes (Node's `ExternalMcpServerService`, `RunnerService`
//! and `RunnerJobService` as `ExternalMcpServerAPI` and `McpRunnerProxyClient` use them): the
//! server the caller may update, what the test found, the Runner a server is reached through,
//! and the Runner jobs its MCP operations are sent as.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_crypto::{read_stored_value, ENCRYPTED_VALUE_PREFIX};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService, UpdateBy};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

/// The table of a project's MCP servers.
const EXTERNAL_MCP_SERVER_TABLE: &str = "ExternalMcpServer";

/// The columns a connection is made from (`EXTERNAL_MCP_SERVER_CONNECTION_SELECT`).
const CONNECTION_SELECT: [&str; 15] = [
    "_id",
    "projectId",
    "name",
    "description",
    "url",
    "authType",
    "bearerToken",
    "headers",
    "oauthTokenUrl",
    "oauthClientId",
    "oauthClientSecret",
    "oauthScope",
    "oauthAudience",
    "toolCallTimeoutInSeconds",
    "isEnabled",
];

/// A project's MCP server, as a connection is made from it, its secrets decrypted.
#[derive(Clone, PartialEq)]
pub struct StoredMcpServer {
    /// Its id.
    pub id: Uuid,
    /// Its project.
    pub project_id: Option<Uuid>,
    /// Its name.
    pub name: Option<String>,
    /// Its URL.
    pub url: Option<String>,
    /// How OneUptime signs in to it, as stored.
    pub auth_type: Option<Value>,
    /// Its bearer token.
    pub bearer_token: Option<String>,
    /// Its headers, each value decrypted, and its Runner proxy settings.
    pub headers: Option<Value>,
    /// Its OAuth token URL.
    pub oauth_token_url: Option<String>,
    /// Its OAuth client ID.
    pub oauth_client_id: Option<String>,
    /// Its OAuth client secret.
    pub oauth_client_secret: Option<String>,
    /// Its OAuth scope.
    pub oauth_scope: Option<String>,
    /// Its OAuth audience.
    pub oauth_audience: Option<String>,
    /// Its own tool call timeout.
    pub tool_call_timeout_in_seconds: Option<Value>,
    /// Whether it is turned on.
    pub is_enabled: Option<bool>,
}

impl fmt::Debug for StoredMcpServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoredMcpServer")
            .field("id", &self.id)
            .field("project_id", &self.project_id)
            .field("url", &self.url)
            .field("auth_type", &self.auth_type)
            .finish_non_exhaustive()
    }
}

impl StoredMcpServer {
    /// The server a stored row describes.
    pub fn from_row(row: &PgRow) -> Option<Self> {
        let text = |name: &str| row.get(name).and_then(Value::as_str).map(str::to_string);
        let id = |name: &str| {
            row.get(name)
                .and_then(Value::as_str)
                .and_then(|id| Uuid::parse_str(id).ok())
        };
        Some(Self {
            id: id("_id")?,
            project_id: id("projectId"),
            name: text("name"),
            url: text("url"),
            auth_type: row.get("authType").filter(|v| !v.is_null()).cloned(),
            bearer_token: text("bearerToken"),
            headers: row.get("headers").filter(|v| !v.is_null()).cloned(),
            oauth_token_url: text("oauthTokenUrl"),
            oauth_client_id: text("oauthClientId"),
            oauth_client_secret: text("oauthClientSecret"),
            oauth_scope: text("oauthScope"),
            oauth_audience: text("oauthAudience"),
            tool_call_timeout_in_seconds: row
                .get("toolCallTimeoutInSeconds")
                .filter(|v| !v.is_null())
                .cloned(),
            is_enabled: row.get("isEnabled").and_then(Value::as_bool),
        })
    }
}

/// The Runner a server is reached through, as the proxy checks it (`McpProxyTargetRunner`).
#[derive(Debug, Clone, PartialEq)]
pub struct McpProxyRunner {
    /// Its project; a global Runner has none.
    pub project_id: Option<Uuid>,
    /// Whether it is one of OneUptime's global Runners.
    pub is_global_runner: bool,
    /// Its name.
    pub name: Option<String>,
    /// What it says of its host.
    pub host_info: Option<Value>,
    /// Whether it runs jobs.
    pub can_run_runbooks: Option<bool>,
}

/// An `McpProxy` Runner job to save (`RunnerJobService.enqueueMcpProxyJob`).
#[derive(Debug, Clone, PartialEq)]
pub struct McpProxyJob {
    /// Its id.
    pub id: Uuid,
    /// Its project.
    pub project_id: Uuid,
    /// The Runner that is to pick it up.
    pub runner_id: Uuid,
    /// The AI run it is sent for: what is asked and answered is read by those who read the run.
    pub ai_run_id: Option<Uuid>,
    /// `mcp-proxy-<operation>-<request>`.
    pub step_id: String,
    /// The proxied request, without what the server's settings hand the Runner when it picks the
    /// job up: the sign-in, and the program that is started.
    pub payload: Value,
    /// How long the Runner may take.
    pub timeout_in_ms: i32,
    /// By when the Runner must pick it up.
    pub claim_deadline_at: DateTime<Utc>,
}

/// A Runner job as its waiter reads it.
#[derive(Clone, PartialEq)]
pub struct RunnerJobState {
    /// `Pending`, `Claimed`, `Running`, `Succeeded`, `Failed`, `TimedOut` or `Cancelled`.
    pub status: String,
    /// What the Runner answered.
    pub output: Option<String>,
    /// Why it failed.
    pub error_message: Option<String>,
    /// By when a Runner must pick it up.
    pub claim_deadline_at: Option<DateTime<Utc>>,
    /// Until when its Runner holds it.
    pub lease_expires_at: Option<DateTime<Utc>>,
}

impl fmt::Debug for RunnerJobState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RunnerJobState")
            .field("status", &self.status)
            .field("error_message", &self.error_message)
            .finish_non_exhaustive()
    }
}

/// What Test connection reads and writes.
#[async_trait]
pub trait ExternalMcpServerStore: Send + Sync + fmt::Debug {
    /// Node's `findOneUpdatableById`: the server `id` that `props` may update - `None` when
    /// there is none they may (another project's, or none at all); a credential that only
    /// reads, or a plan without the feature, is refused as the update would be.
    async fn server_to_test(
        &self,
        id: Uuid,
        props: &InteractionProps,
    ) -> Result<Option<StoredMcpServer>, DbError>;

    /// `recordConnection`: what a test found, written as OneUptime.
    async fn record_connection(&self, id: Uuid, data: Map<String, Value>) -> Result<(), DbError>;

    /// `findServersForRun`: the servers of `project_id` that are turned on, by name, each with
    /// its sign-in and its description.
    async fn servers_for_run(
        &self,
        _project_id: Uuid,
    ) -> Result<Vec<(StoredMcpServer, Option<String>)>, String> {
        Ok(Vec::new())
    }

    /// The names of the servers of `project_id` that are turned off for OneUptime AI.
    async fn servers_turned_off(&self, _project_id: Uuid) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }

    /// Whether Enable AI is on for `project_id`: a project that is gone has it off.
    async fn is_ai_on(&self, _project_id: Uuid) -> Result<bool, String> {
        Ok(true)
    }

    /// The read-only marks Project Admins set on the tools of the server `id`: each tool's name
    /// and its fingerprint when it was marked.
    async fn read_only_marks(&self, _id: Uuid) -> Result<Vec<(String, String)>, String> {
        Ok(Vec::new())
    }

    /// The Runner `id`, read as OneUptime.
    async fn find_runner(&self, id: Uuid) -> Result<Option<McpProxyRunner>, String>;

    /// Saves `job` for its Runner to pick up.
    async fn insert_mcp_proxy_job(&self, job: &McpProxyJob) -> Result<(), String>;

    /// The Runner job `id`.
    async fn read_runner_job(&self, id: Uuid) -> Result<Option<RunnerJobState>, String>;

    /// `RunnerJobService.timeoutJob`: the job `id` timed out for `reason`, unless it has
    /// ended; then read again.
    async fn time_out_runner_job(
        &self,
        id: Uuid,
        reason: &str,
    ) -> Result<Option<RunnerJobState>, String>;
}

/// [`ExternalMcpServerStore`] on PostgreSQL: the server read through the CRUD service, so it
/// is held to the caller's permissions as an update is; the Runner and its jobs read and
/// written as Node's services write them.
#[derive(Clone)]
pub struct PgExternalMcpServerStore {
    pool: PgPool,
    service: Arc<PgService>,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
}

impl fmt::Debug for PgExternalMcpServerStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgExternalMcpServerStore")
            .finish_non_exhaustive()
    }
}

impl PgExternalMcpServerStore {
    /// The store on `pool`, the CRUD service `service`, decrypting with the deployment's
    /// `ENCRYPTION_SECRET` (and the one it replaced).
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        encryption_secret: impl Into<String>,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        Self {
            pool,
            service,
            encryption_secret: encryption_secret.into(),
            previous_encryption_secret,
        }
    }

    /// A stored secret, decrypted when it is encrypted. Undecryptable ciphertext returns an empty
    /// string rather than leaking raw `enc:v1:...` ciphertext outbound (`#21464`).
    fn decrypted(&self, text: &str) -> String {
        let trimmed = text.trim();
        if trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) {
            read_stored_value(
                trimmed,
                &self.encryption_secret,
                self.previous_encryption_secret.as_deref(),
            )
            .unwrap_or_default()
        } else {
            text.to_string()
        }
    }

    /// The headers column as Node reads it: each value decrypted (Node encrypts every value
    /// and keeps the names readable); a column encrypted whole holds their JSON, each value as it
    /// was typed; a value saved before that, or by this server's CRUD (#14588), is read as it is.
    fn decrypted_headers(&self, stored: Option<Value>) -> Option<Value> {
        match stored? {
            Value::String(text) => serde_json::from_str(&self.decrypted(&text)).ok(),
            Value::Object(headers) => Some(Value::Object(
                headers
                    .into_iter()
                    .map(|(name, value)| match value {
                        Value::String(text) => (name, Value::String(self.decrypted(&text))),
                        other => (name, other),
                    })
                    .collect(),
            )),
            other => Some(other),
        }
    }

    fn job_state(row: &sqlx::postgres::PgRow) -> Result<RunnerJobState, sqlx::Error> {
        Ok(RunnerJobState {
            status: row
                .try_get::<Option<String>, _>("status")?
                .unwrap_or_default(),
            output: row.try_get("output")?,
            error_message: row.try_get("errorMessage")?,
            claim_deadline_at: row.try_get("claimDeadlineAt")?,
            lease_expires_at: row.try_get("leaseExpiresAt")?,
        })
    }
}

/// Whether `read`, which the CRUD service has decrypted, still looks encrypted: no key of this
/// server reads it, or somebody typed it so. It is never decrypted a second time, which would read
/// out what a secret that they have seen is the ciphertext of.
fn is_still_encrypted(read: &Value) -> bool {
    read.as_str()
        .is_some_and(|text| text.trim().starts_with(ENCRYPTED_VALUE_PREFIX))
}

/// Clears each header of a server the CRUD service read that it could not decrypt, rather than
/// have the ciphertext sent or saved (#21464).
pub(crate) fn clear_unread_headers(row: &mut PgRow) {
    if let Some(Value::Object(headers)) = row.get_mut("headers") {
        for value in headers
            .values_mut()
            .filter(|value| is_still_encrypted(value))
        {
            *value = Value::String(String::new());
        }
    }
}

/// A database failure, in words a log can hold.
fn database_failure(error: sqlx::Error) -> String {
    format!("The database could not be read: {error}")
}

#[async_trait]
impl ExternalMcpServerStore for PgExternalMcpServerStore {
    async fn server_to_test(
        &self,
        id: Uuid,
        props: &InteractionProps,
    ) -> Result<Option<StoredMcpServer>, DbError> {
        let table = ou_db_pg::metadata::find_table(EXTERNAL_MCP_SERVER_TABLE)
            .ok_or_else(|| DbError::BadData(format!("no table {EXTERNAL_MCP_SERVER_TABLE}")))?;
        let select: Map<String, Value> = CONNECTION_SELECT
            .iter()
            .map(|column| (column.to_string(), Value::Bool(true)))
            .collect();
        let mut query = Map::new();
        query.insert("_id".to_string(), json!(id.to_string()));
        let mut update_by = UpdateBy::new(query, PgRow::new(), props.clone());
        let read = self
            .service
            .find_one_row_and_hold_update_to_it(table, &mut update_by, &select)
            .await;
        let row = match read {
            Ok(read) => read.row,
            // Node's `findOneUpdatableById` answers "none" for a row the caller cannot reach.
            Err(DbError::NotFound(_)) => None,
            Err(error) => return Err(error),
        };
        let Some(mut row) = row else {
            return Ok(None);
        };
        for secret_col in ["bearerToken", "oauthClientSecret"] {
            if row.get(secret_col).is_some_and(is_still_encrypted) {
                row.remove(secret_col);
            }
        }
        if let Some(Value::String(whole)) = row.get("headers") {
            let headers = serde_json::from_str(whole).unwrap_or_default();
            row.insert("headers".to_string(), headers);
        }
        clear_unread_headers(&mut row);
        Ok(StoredMcpServer::from_row(&row))
    }

    async fn servers_for_run(
        &self,
        project_id: Uuid,
    ) -> Result<Vec<(StoredMcpServer, Option<String>)>, String> {
        let rows = sqlx::query(
            r#"SELECT "_id", "projectId", "name", "description", "url", "authType", "bearerToken",
                      "headers", "oauthTokenUrl", "oauthClientId", "oauthClientSecret",
                      "oauthScope", "oauthAudience", "toolCallTimeoutInSeconds", "isEnabled"
                 FROM "ExternalMcpServer"
                WHERE "projectId" = $1 AND "isEnabled" = TRUE AND "deletedAt" IS NULL
                ORDER BY lower("name") ASC, "_id" ASC
                LIMIT $2"#,
        )
        .bind(project_id)
        .bind(super::limits::MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT)
        .fetch_all(&self.pool)
        .await
        .map_err(database_failure)?;
        rows.iter()
            .map(|row| {
                let secret = |name: &str| -> Result<Option<String>, sqlx::Error> {
                    Ok(row
                        .try_get::<Option<String>, _>(name)?
                        .map(|stored| self.decrypted(&stored))
                        .filter(|plain| !plain.is_empty()))
                };
                Ok((
                    StoredMcpServer {
                        id: row.try_get("_id")?,
                        project_id: row.try_get("projectId")?,
                        name: row.try_get("name")?,
                        url: row.try_get("url")?,
                        auth_type: row
                            .try_get::<Option<String>, _>("authType")?
                            .map(Value::String),
                        bearer_token: secret("bearerToken")?,
                        headers: self.decrypted_headers(row.try_get("headers")?),
                        oauth_token_url: row.try_get("oauthTokenUrl")?,
                        oauth_client_id: row.try_get("oauthClientId")?,
                        oauth_client_secret: secret("oauthClientSecret")?,
                        oauth_scope: row.try_get("oauthScope")?,
                        oauth_audience: row.try_get("oauthAudience")?,
                        tool_call_timeout_in_seconds: row
                            .try_get::<Option<i32>, _>("toolCallTimeoutInSeconds")?
                            .map(Value::from),
                        is_enabled: row.try_get("isEnabled")?,
                    },
                    row.try_get("description")?,
                ))
            })
            .collect::<Result<Vec<_>, sqlx::Error>>()
            .map_err(database_failure)
    }

    async fn servers_turned_off(&self, project_id: Uuid) -> Result<Vec<String>, String> {
        sqlx::query_scalar(
            r#"SELECT "name" FROM "ExternalMcpServer"
                WHERE "projectId" = $1 AND "isEnabled" = FALSE AND "deletedAt" IS NULL
                ORDER BY lower("name") ASC, "_id" ASC
                LIMIT $2"#,
        )
        .bind(project_id)
        .bind(super::limits::MAX_EXTERNAL_MCP_SERVERS_PER_PROJECT)
        .fetch_all(&self.pool)
        .await
        .map_err(database_failure)
    }

    async fn is_ai_on(&self, project_id: Uuid) -> Result<bool, String> {
        sqlx::query_scalar::<_, bool>(
            r#"SELECT COALESCE("enableAi", TRUE) FROM "Project"
                WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await
        .map(Option::unwrap_or_default)
        .map_err(database_failure)
    }

    async fn read_only_marks(&self, id: Uuid) -> Result<Vec<(String, String)>, String> {
        sqlx::query_as::<_, (String, String)>(
            r#"SELECT "toolName", "toolFingerprint" FROM "ExternalMcpToolReadOnlyMark"
                WHERE "externalMcpServerId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_all(&self.pool)
        .await
        .map_err(database_failure)
    }

    async fn record_connection(&self, id: Uuid, data: Map<String, Value>) -> Result<(), DbError> {
        let table = ou_db_pg::metadata::find_table(EXTERNAL_MCP_SERVER_TABLE)
            .ok_or_else(|| DbError::BadData(format!("no table {EXTERNAL_MCP_SERVER_TABLE}")))?;
        self.service
            .update_one_by_id(table, id, data, None, &InteractionProps::root())
            .await
            .map(|_| ())
    }

    async fn find_runner(&self, id: Uuid) -> Result<Option<McpProxyRunner>, String> {
        let row = sqlx::query(
            r#"SELECT "projectId", "isGlobalRunner", "name", "hostInfo", "canRunRunbooks"
               FROM "Runner"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_failure)?;
        let Some(row) = row else {
            return Ok(None);
        };
        let read = || -> Result<McpProxyRunner, sqlx::Error> {
            Ok(McpProxyRunner {
                project_id: row.try_get("projectId")?,
                is_global_runner: row
                    .try_get::<Option<bool>, _>("isGlobalRunner")?
                    .unwrap_or(false),
                name: row.try_get("name")?,
                host_info: row.try_get("hostInfo")?,
                can_run_runbooks: row.try_get("canRunRunbooks")?,
            })
        };
        read().map(Some).map_err(database_failure)
    }

    async fn insert_mcp_proxy_job(&self, job: &McpProxyJob) -> Result<(), String> {
        sqlx::query(
            r#"INSERT INTO "RunnerJob" (
                   "_id", "createdAt", "updatedAt", "version", "projectId",
                   "origin", "stepId", "stepType", "targetAgentId", "runsOnGlobalRunner",
                   "script", "payload", "timeoutInMs", "status", "claimDeadlineAt",
                   "aiRunId", "createdByActorType"
               )
               VALUES (
                   $1, NOW(), NOW(), 1, $2,
                   'Runbook', $3, 'McpProxy', $4, FALSE,
                   '', $5, $6, 'Pending', $7,
                   $8, 'System'
               )"#,
        )
        .bind(job.id)
        .bind(job.project_id)
        .bind(&job.step_id)
        .bind(job.runner_id)
        .bind(&job.payload)
        .bind(job.timeout_in_ms)
        .bind(job.claim_deadline_at)
        .bind(job.ai_run_id)
        .execute(&self.pool)
        .await
        .map_err(|error| format!("Could not enqueue the MCP proxy job on the Runner: {error}"))?;
        let _ = sqlx::query("SELECT pg_notify('ou_runner_job_pending', $1)")
            .bind(format!("runner:{}", job.runner_id))
            .execute(&self.pool)
            .await;
        Ok(())
    }

    async fn read_runner_job(&self, id: Uuid) -> Result<Option<RunnerJobState>, String> {
        let row = sqlx::query(
            r#"SELECT "status", "output", "errorMessage", "claimDeadlineAt", "leaseExpiresAt"
               FROM "RunnerJob"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_failure)?;
        row.as_ref()
            .map(Self::job_state)
            .transpose()
            .map_err(database_failure)
    }

    async fn time_out_runner_job(
        &self,
        id: Uuid,
        reason: &str,
    ) -> Result<Option<RunnerJobState>, String> {
        sqlx::query(
            r#"UPDATE "RunnerJob"
               SET "status" = 'TimedOut',
                   "errorMessage" = $1,
                   "completedAt" = NOW(),
                   "updatedAt" = NOW(),
                   "version" = "version" + 1
               WHERE "_id" = $2
                 AND "status" NOT IN ('Succeeded', 'Failed', 'TimedOut', 'Cancelled')"#,
        )
        .bind(reason)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(database_failure)?;
        self.read_runner_job(id).await
    }
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod coverage_tests;
