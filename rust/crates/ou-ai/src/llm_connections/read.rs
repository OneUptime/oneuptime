//! One read of one AI connection (Node's `LlmConnectionPullRunner.run`). A read:
//!
//! 1. holds to the project's plan: a reseller plan without telemetry features reads nothing, and
//!    nor does an installation that turned telemetry ingestion off;
//! 2. makes sure the connection has its own telemetry service;
//! 3. reads the provider through the egress guard: a provider account's days since the last read
//!    ([`super::usage::next_window`]), or the hours its connector plans (Cursor:
//!    [`super::cursor::plan`]), or a company AI tool's chats since its cursor;
//! 4. keeps what it read: usage as daily (or hourly) metrics ([`super::writer`]), chats as AI calls through
//!    the trace ingest ([`super::chat_import`]), skipping the turns already imported;
//! 5. records the outcome on the connection: when it read, what it found, the error (secrets
//!    removed) and when it reads next.
//!
//! A failure never escapes as anything but a recorded outcome, and the bookkeeping write is
//! guarded, so one connection's trouble never stops the others.
//!
//! OpenAI and Anthropic accounts, Azure OpenAI and Foundry subscriptions, Google Vertex AI
//! projects, Amazon Bedrock Regions, Cursor teams, Claude Enterprise organizations and Microsoft
//! 365 Copilot tenants are read: every provider of the catalog.

use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_runtime::job_failures::one_failed;
use ou_security_connectors::ConnectorTransport;
use ou_telemetry::project_retention::ProjectRetention;
use ou_telemetry::service_resolution::TelemetryPillar;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use super::chat_import::{import_turns, ChatSpanImporter, ImportTarget};
use super::chats::{
    ChatFetchOptions, PullState, LLM_CHAT_READ_DELAY, LLM_CHAT_READ_MAX_DURATION,
    LLM_CHAT_READ_MAX_REQUESTS,
};
use super::error::{FailureKind, LlmProviderError};
use super::usage::{
    add_days, days_between, next_window, start_of_utc_day, UsageFetch, UsageWindow,
};
use super::writer::{
    read_usage_totals, write, UsageBucket, UsageTotals, WriteStores, WriteSummary, WriteTarget,
};
use super::{
    anthropic, azure, bedrock, claude_enterprise, copilot, cursor, openai, vertex, ConnectionKind,
    Settings, TestedProvider,
};

/// The job that reads one connection (`LLM_CONNECTION_PULL_JOB`).
pub const LLM_CONNECTION_PULL_JOB: &str = "LlmObservability:PullConnection";
/// The job that queues a read of every connection that is due.
pub const LLM_CONNECTION_PULL_DUE_JOB: &str = "LlmObservability:PullDueConnections";
/// The minutes between two reads of a connection when its provider says nothing else
/// (`intervalOf`'s fallback).
pub const LLM_CONNECTION_DEFAULT_INTERVAL_MINUTES: i64 = 15;

/// The queue the reads are run from (`QueueName.Worker`).
const WORKER_QUEUE: &str = "Worker";
/// How many due connections one statement claims.
const DUE_BATCH_SIZE: i64 = 200;
/// How many names of a telemetry service are tried, the connection's own and the numbered ones,
/// before one is told apart by a random suffix.
const NUMBERED_SERVICE_NAMES: u32 = 25;

/// After a failure the next read waits at least this long (`RETRY_AFTER_FAILURE_MS`).
const RETRY_AFTER_FAILURE_MINUTES: i64 = 15;
/// After a refused credential, the next read waits this long
/// (`RETRY_AFTER_REFUSED_CREDENTIAL_MS`).
const RETRY_AFTER_REFUSED_CREDENTIAL_MINUTES: i64 = 60;
/// A read that stopped part way continues this soon (`CONTINUE_AFTER_MS`).
const CONTINUE_AFTER_MINUTES: i64 = 1;
/// What a provider account read by the hour says it used: its past 7 UTC days, today included,
/// read back from what is stored (`LLM_USAGE_SUMMARY_DAYS`).
pub const LLM_USAGE_SUMMARY_DAYS: i64 = 7;
/// A connection its plan keeps from reading is tried again a day later.
const RETRY_AFTER_PLAN_HOURS: i64 = 24;
/// What a read a plan skipped says.
pub const LLM_CONNECTION_PLAN_MESSAGE: &str =
    "AI connections are not part of this project's plan, or telemetry ingestion is turned off.";

impl TestedProvider {
    /// How often it is read (`pullIntervalInMinutes`): Cursor adds its usage up by the hour, and
    /// asks to be read at most once an hour.
    pub const fn pull_interval_minutes(self) -> i64 {
        match self {
            Self::Cursor => 60,
            Self::OpenAi
            | Self::Anthropic
            | Self::AzureOpenAi
            | Self::GoogleVertexAi
            | Self::AwsBedrock
            | Self::ClaudeEnterprise
            | Self::Microsoft365Copilot => 15,
        }
    }

    /// How far back the first read goes (`backfillDays`).
    pub const fn backfill_days(self) -> i64 {
        match self {
            Self::OpenAi
            | Self::Anthropic
            | Self::AzureOpenAi
            | Self::GoogleVertexAi
            | Self::AwsBedrock
            | Self::Cursor => 30,
            Self::ClaudeEnterprise | Self::Microsoft365Copilot => 7,
        }
    }

    /// `gen_ai.provider.name` of its calls (`genAiProviderName`).
    pub const fn gen_ai_provider_name(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic | Self::ClaudeEnterprise => "anthropic",
            Self::AzureOpenAi => "azure.ai.openai",
            Self::GoogleVertexAi => "gcp.vertex_ai",
            Self::AwsBedrock => "aws.bedrock",
            Self::Cursor => "cursor",
            Self::Microsoft365Copilot => "microsoft.copilot",
        }
    }

    /// The telemetry service a new connection's data belongs to (`defaultServiceName`).
    pub const fn default_service_name(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::Anthropic => "Anthropic",
            Self::AzureOpenAi => "Azure OpenAI",
            Self::GoogleVertexAi => "Google Vertex AI",
            Self::AwsBedrock => "Amazon Bedrock",
            Self::Cursor => "Cursor",
            Self::ClaudeEnterprise => "Claude Enterprise",
            Self::Microsoft365Copilot => "Microsoft 365 Copilot",
        }
    }
}

/// What a read reads with and writes to.
#[derive(Clone, Copy)]
pub struct ReadStores<'a> {
    /// The database.
    pub pool: &'a PgPool,
    /// The model service: credentials are decrypted, and a new telemetry service made, through
    /// it.
    pub service: &'a PgService,
    /// The metric table's database; without it nothing can be kept, and the read fails.
    pub clickhouse: Option<&'a ClickHouseClient>,
    /// The shared cache the metric catalog's fences are kept in.
    pub valkey: Option<&'a ou_cache::ValkeyCacheBackend>,
    /// What providers are asked through: the egress guard on a server.
    pub transport: &'a dyn ConnectorTransport,
    /// Where a company AI tool's chats are kept: the trace ingest. Without it no chat is read.
    pub chat_importer: Option<&'a dyn ChatSpanImporter>,
    /// Whether this installation turned telemetry ingestion off (`TelemetryIngestionDisabled`).
    pub telemetry_ingestion_disabled: bool,
}

impl std::fmt::Debug for ReadStores<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadStores")
            .field("has_clickhouse", &self.clickhouse.is_some())
            .field("imports_chats", &self.chat_importer.is_some())
            .field(
                "telemetry_ingestion_disabled",
                &self.telemetry_ingestion_disabled,
            )
            .finish_non_exhaustive()
    }
}

/// How a read ended (`LlmConnectionPullStatus`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReadStatus {
    /// It read the whole window.
    Success,
    /// A bound stopped it part way: the rest is read a minute later.
    Partial,
    /// It did not work.
    Failed,
    /// It did not read: the connection is off, or the plan keeps it from reading.
    Skipped,
}

impl ReadStatus {
    /// Its name, as kept on the connection.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Partial => "partial",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }
}

/// What a read did (`LlmConnectionPullOutcome`).
#[derive(Debug, Clone, PartialEq)]
pub struct ReadOutcome {
    /// How it ended.
    pub status: ReadStatus,
    /// What it found, as kept on the connection (`lastPullResult`).
    pub result: Map<String, Value>,
    /// Why it failed or did not read.
    pub error: Option<String>,
}

impl ReadOutcome {
    fn skipped(reason: &str, error: Option<String>) -> Self {
        let mut result = Map::new();
        result.insert("reason".to_string(), json!(reason));
        Self {
            status: ReadStatus::Skipped,
            result,
            error,
        }
    }
}

/// `at` as JavaScript's `toISOString` writes it.
fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// A time read off a JSON value; none for anything else.
fn time_of(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let text = value?.as_str().filter(|text| !text.is_empty())?;
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|at| at.with_timezone(&Utc))
}

/// When a connection that just read is read next (`nextPullAt`).
pub fn next_pull_at(
    now: DateTime<Utc>,
    interval_minutes: i64,
    status: ReadStatus,
    failure_kind: Option<FailureKind>,
) -> DateTime<Utc> {
    if status == ReadStatus::Partial {
        return now + Duration::minutes(CONTINUE_AFTER_MINUTES);
    }
    let interval = interval_minutes.max(1);
    if status == ReadStatus::Failed {
        let wait = match failure_kind {
            Some(FailureKind::Authentication | FailureKind::Permission) => {
                RETRY_AFTER_REFUSED_CREDENTIAL_MINUTES
            }
            _ => interval.max(RETRY_AFTER_FAILURE_MINUTES),
        };
        return now + Duration::minutes(wait);
    }
    now + Duration::minutes(interval)
}

/// What a provider account's reads have covered so far (`getUsageCoverage`): the newest day it
/// ever read usage on, this read's or an earlier one's, and the first day it read.
pub fn usage_coverage(
    previous: Option<&Map<String, Value>>,
    window: UsageWindow,
    records: &[super::usage::UsageRecord],
) -> (Option<DateTime<Utc>>, DateTime<Utc>) {
    let mut newest = previous.and_then(|previous| time_of(previous.get("newestUsageDay")));
    for record in records {
        let used = record.input_tokens > 0.0
            || record.output_tokens > 0.0
            || record.requests.unwrap_or(0.0) > 0.0
            || record.cost_usd.unwrap_or(0.0) > 0.0;
        if used && newest.is_none_or(|newest| record.day > newest) {
            newest = Some(start_of_utc_day(record.day));
        }
    }
    let window_since = start_of_utc_day(window.start_day);
    let since = match previous.and_then(|previous| time_of(previous.get("readSince"))) {
        Some(previous_since) => previous_since.min(window_since),
        None => window_since,
    };
    (newest, since)
}

/// What a failed read keeps of the result before it (`getKeptAfterFailure`): what the
/// account's reads have covered, and its people's counts. A failed read reads nothing, so it
/// changes none of them.
pub fn kept_after_failure(previous: Option<&Map<String, Value>>) -> Map<String, Value> {
    let mut kept = Map::new();
    let Some(previous) = previous else {
        return kept;
    };
    for key in ["newestUsageDay", "readSince"] {
        if let Some(value) = previous
            .get(key)
            .filter(|value| time_of(Some(value)).is_some())
        {
            kept.insert(key.to_string(), value.clone());
        }
    }
    for key in ["members", "activeMembers"] {
        if let Some(value) = previous.get(key).filter(|value| {
            value
                .as_f64()
                .is_some_and(|count| count.is_finite() && count >= 0.0)
        }) {
            kept.insert(key.to_string(), value.clone());
        }
    }
    kept
}

/// Whether a connection's reads start over (`readsStartOver`): its last read found no resource
/// to read, which releases before #12551 took for a quiet account.
pub fn reads_start_over(previous: Option<&Map<String, Value>>) -> bool {
    previous
        .and_then(|previous| previous.get("resources"))
        .and_then(Value::as_f64)
        == Some(0.0)
}

/// Where the last read got to (`readPullState`'s `cursor`).
fn cursor_of(pull_state: Option<&Value>) -> Option<String> {
    pull_state?
        .get("cursor")?
        .as_str()
        .filter(|cursor| !cursor.is_empty())
        .map(str::to_string)
}

/// A connection as a read sees it.
struct Connection {
    id: Uuid,
    project_id: Uuid,
    name: String,
    provider: String,
    secrets: Map<String, Value>,
    config: Map<String, Value>,
    service_id: Option<Uuid>,
    pull_state: Option<Value>,
    last_pull_result: Option<Map<String, Value>>,
    /// "Keep what was written": on unless it was turned off (`storeConversationText !== false`).
    store_conversation_text: bool,
}

fn uuid_at(row: &PgRow, column: &str) -> Option<Uuid> {
    row.get(column)
        .and_then(Value::as_str)
        .and_then(|text| Uuid::parse_str(text).ok())
}

/// The connection, decrypted, when it is enabled.
async fn read_enabled_connection(
    service: &PgService,
    connection_id: Uuid,
) -> Result<Option<Connection>, String> {
    let table = find_table("LlmObservabilityConnection")
        .ok_or_else(|| "No table is named LlmObservabilityConnection.".to_string())?;
    let select: Map<String, Value> = [
        "_id",
        "projectId",
        "name",
        "provider",
        "config",
        "secrets",
        "isEnabled",
        "serviceId",
        "pullState",
        "lastPullResult",
        "storeConversationText",
    ]
    .into_iter()
    .map(|column| (column.to_string(), json!(true)))
    .collect();
    let row = service
        .find_one_by_id(
            table,
            connection_id,
            Some(&select),
            &InteractionProps::root(),
        )
        .await
        .map_err(|error| error.to_string())?;
    let Some(row) = row else {
        return Ok(None);
    };
    if row.get("isEnabled").and_then(Value::as_bool) != Some(true) {
        return Ok(None);
    }
    let Some(project_id) = uuid_at(&row, "projectId") else {
        return Ok(None);
    };
    let parse = |column: &str, label: &str| {
        ou_security_connectors::settings::parse_json_object(row.get(column), label)
    };
    Ok(Some(Connection {
        id: connection_id,
        project_id,
        name: row
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        provider: row
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        // A credential that does not read fails the read in its words, as Node's did.
        secrets: parse("secrets", "Credentials").unwrap_or_default(),
        config: parse("config", "Settings").unwrap_or_default(),
        service_id: uuid_at(&row, "serviceId"),
        pull_state: row
            .get("pullState")
            .cloned()
            .filter(|state| !state.is_null()),
        last_pull_result: row
            .get("lastPullResult")
            .and_then(Value::as_object)
            .cloned(),
        store_conversation_text: row.get("storeConversationText").and_then(Value::as_bool)
            != Some(false),
    }))
}

/// Whether the project may read AI connections (`isTelemetryAllowed`): not while the
/// installation turned telemetry ingestion off, nor under a reseller plan without telemetry
/// features.
async fn is_telemetry_allowed(stores: &ReadStores<'_>, project_id: Uuid) -> Result<bool, String> {
    if stores.telemetry_ingestion_disabled {
        return Ok(false);
    }
    let row = sqlx::query(
        r#"SELECT p."resellerId", r."enableTelemetryFeatures"
             FROM "Project" p
             LEFT JOIN "Reseller" r ON r."_id" = p."resellerId" AND r."deletedAt" IS NULL
            WHERE p."_id" = $1 AND p."deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(stores.pool)
    .await
    .map_err(|error| error.to_string())?;
    let Some(row) = row else {
        return Ok(false);
    };
    let reseller: Option<Uuid> = row
        .try_get("resellerId")
        .map_err(|error| error.to_string())?;
    if reseller.is_none() {
        return Ok(true);
    }
    let features: Option<bool> = row
        .try_get("enableTelemetryFeatures")
        .map_err(|error| error.to_string())?;
    Ok(features == Some(true))
}

/// The connection's telemetry service: the one it has, or a new one named after the connection,
/// never a service the project already has, so a connection never writes into, or restricts, an
/// app's own service (`ensureTelemetryService`). Named as telemetry finds it, also when a person
/// calls it otherwise. Says whether it was made now.
async fn ensure_telemetry_service(
    stores: &ReadStores<'_>,
    connection: &Connection,
    default_name: &str,
) -> Result<(Uuid, String, bool), String> {
    if let Some(service_id) = connection.service_id {
        let name: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT COALESCE("telemetryServiceName", "name") FROM "Service" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(service_id)
        .fetch_optional(stores.pool)
        .await
        .map_err(|error| error.to_string())?;
        if let Some(name) = name.flatten().filter(|name| !name.is_empty()) {
            return Ok((service_id, name, false));
        }
    }
    let base_name = Some(connection.name.trim())
        .filter(|name| !name.is_empty())
        .unwrap_or(default_name);
    let table = find_table("Service").ok_or_else(|| "No table is named Service.".to_string())?;
    let mut first = 1;
    let (created, name) = loop {
        let (number, name) =
            pick_telemetry_service_name(stores.pool, connection.project_id, base_name, first)
                .await?;
        let shown_name = if connection.name.is_empty() {
            name.as_str()
        } else {
            connection.name.as_str()
        };
        let mut data = Map::new();
        data.insert(
            "projectId".to_string(),
            json!(connection.project_id.to_string()),
        );
        data.insert("name".to_string(), json!(name));
        data.insert(
            "description".to_string(),
            json!(format!(
                "What the AI connection \"{shown_name}\" brings in."
            )),
        );
        match stores
            .service
            .create(table, data, &InteractionProps::root(), Vec::new())
            .await
        {
            Ok(created) => break (created, name),
            // Another connection read at the same moment took it, or a deleted service has it.
            Err(DbError::NameTaken { .. }) if number <= NUMBERED_SERVICE_NAMES => {
                first = number + 1;
            }
            Err(error) => return Err(format!("Its telemetry service could not be made: {error}")),
        }
    };
    let service_id = uuid_at(&created.record, "_id")
        .ok_or_else(|| "The telemetry service made has no id.".to_string())?;
    sqlx::query(r#"UPDATE "LlmObservabilityConnection" SET "serviceId" = $2 WHERE "_id" = $1"#)
        .bind(connection.id)
        .bind(service_id)
        .execute(stores.pool)
        .await
        .map_err(|error| error.to_string())?;
    Ok((service_id, name, true))
}

/// A service name the project does not have yet, and its number: the base, then the base numbered
/// from two on, then the base and a random suffix (`pickTelemetryServiceName`). Those before the
/// `first` are left out.
async fn pick_telemetry_service_name(
    pool: &PgPool,
    project_id: Uuid,
    base_name: &str,
    first: u32,
) -> Result<(u32, String), String> {
    let base: String = base_name.trim().chars().take(90).collect();
    let base = if base.is_empty() {
        "AI".to_string()
    } else {
        base
    };
    for number in first..=NUMBERED_SERVICE_NAMES {
        let candidate = if number == 1 {
            base.clone()
        } else {
            format!("{base} {number}")
        };
        let taken: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "Service"
                WHERE "projectId" = $1 AND "deletedAt" IS NULL
                  AND LOWER(BTRIM($2)) IN (LOWER(BTRIM("name")), LOWER(BTRIM("telemetryServiceName")))
                ORDER BY "createdAt" ASC LIMIT 1"#,
        )
        .bind(project_id)
        .bind(&candidate)
        .fetch_optional(pool)
        .await
        .map_err(|error| error.to_string())?;
        if taken.is_none() {
            return Ok((number, candidate));
        }
    }
    let suffix: String = Uuid::new_v4()
        .simple()
        .to_string()
        .chars()
        .take(8)
        .collect();
    Ok((NUMBERED_SERVICE_NAMES + 1, format!("{base} {suffix}")))
}

/// How long the service keeps metrics, in days (`resolveTelemetryRetentionInDays` for metrics).
async fn metric_retention_days(
    pool: &PgPool,
    project_id: Uuid,
    service_id: Uuid,
) -> Result<i64, String> {
    let service: Option<(Option<i32>, Option<Value>)> = sqlx::query_as(
        r#"SELECT "retainTelemetryDataForDays", "telemetryRetentionConfig" FROM "Service" WHERE "_id" = $1"#,
    )
    .bind(service_id)
    .fetch_optional(pool)
    .await
    .map_err(|error| error.to_string())?;
    let (days, config) = service.unwrap_or_default();
    let project = ProjectRetention::read(pool, project_id)
        .await
        .map_err(|error| error.to_string())?;
    let days = days.map(i64::from);
    Ok(project.days_of(TelemetryPillar::Metrics, config.as_ref(), days))
}

/// What a read records on its connection.
#[derive(Debug, Default)]
struct Record {
    last_pulled_at: Option<DateTime<Utc>>,
    last_successful_pull_at: Option<DateTime<Utc>>,
    /// `Some(None)` clears it.
    last_error: Option<Option<String>>,
    last_pull_result: Option<Map<String, Value>>,
    /// `Some(None)` clears it: the next read is a first read.
    pull_state: Option<Option<Value>>,
    next_pull_at: Option<DateTime<Utc>>,
}

/// The bookkeeping write (`record`): guarded, so a failure to record never escapes.
async fn record(pool: &PgPool, connection_id: Uuid, data: Record) {
    let written = sqlx::query(
        r#"UPDATE "LlmObservabilityConnection"
              SET "lastPulledAt" = COALESCE($2, "lastPulledAt"),
                  "lastSuccessfulPullAt" = COALESCE($3, "lastSuccessfulPullAt"),
                  "lastError" = CASE WHEN $4 THEN $5 ELSE "lastError" END,
                  "lastPullResult" = COALESCE($6, "lastPullResult"),
                  "pullState" = CASE WHEN $7 THEN $8 ELSE "pullState" END,
                  "nextPullAt" = COALESCE($9, "nextPullAt"),
                  "updatedAt" = now()
            WHERE "_id" = $1"#,
    )
    .bind(connection_id)
    .bind(data.last_pulled_at)
    .bind(data.last_successful_pull_at)
    .bind(data.last_error.is_some())
    .bind(data.last_error.flatten())
    .bind(data.last_pull_result.map(Value::Object))
    .bind(data.pull_state.is_some())
    .bind(data.pull_state.flatten())
    .bind(data.next_pull_at)
    .execute(pool)
    .await;
    if let Err(error) = written {
        tracing::error!(
            %connection_id,
            "AI connection: the read's outcome could not be recorded: {error}"
        );
    }
}

/// What a connection of a provider no catalog lists says (`getDefinitionOrThrow`).
pub const LLM_CONNECTION_UNKNOWN_PROVIDER_MESSAGE: &str =
    "Provider must be one of the AI providers and AI tools OneUptime can connect to.";

/// Reads one connection now and records what came of it (`LlmConnectionPullRunner.run`).
pub async fn read_connection(
    stores: &ReadStores<'_>,
    connection_id: Uuid,
    now: DateTime<Utc>,
) -> ReadOutcome {
    let started = std::time::Instant::now();
    let connection = match read_enabled_connection(stores.service, connection_id).await {
        Ok(Some(connection)) => connection,
        Ok(None) => return ReadOutcome::skipped("not enabled", None),
        Err(error) => {
            tracing::error!(%connection_id, "AI connection: could not be read: {error}");
            return ReadOutcome {
                status: ReadStatus::Failed,
                result: Map::new(),
                error: Some(error),
            };
        }
    };
    match is_telemetry_allowed(stores, connection.project_id).await {
        Ok(true) => {}
        Ok(false) => {
            record(
                stores.pool,
                connection.id,
                Record {
                    last_pulled_at: Some(now),
                    last_error: Some(Some(LLM_CONNECTION_PLAN_MESSAGE.to_string())),
                    next_pull_at: Some(now + Duration::hours(RETRY_AFTER_PLAN_HOURS)),
                    ..Record::default()
                },
            )
            .await;
            return ReadOutcome::skipped("plan", Some(LLM_CONNECTION_PLAN_MESSAGE.to_string()));
        }
        Err(error) => {
            tracing::error!(%connection_id, "AI connection: the project's plan could not be read: {error}");
            return ReadOutcome {
                status: ReadStatus::Failed,
                result: Map::new(),
                error: Some(error),
            };
        }
    }
    let Some(provider) = TestedProvider::of(&connection.provider) else {
        return record_not_read(stores.pool, &connection, now).await;
    };
    let starts_over = reads_start_over(connection.last_pull_result.as_ref());
    let previous = if starts_over {
        None
    } else {
        connection.last_pull_result.clone()
    };
    let settings = Settings {
        provider,
        config: connection.config.clone(),
        secrets: connection.secrets.clone(),
    };
    let elapsed = || u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let read = match provider.kind() {
        ConnectionKind::ProviderAccount => {
            read_usage(
                stores,
                &connection,
                provider,
                &settings,
                starts_over,
                previous.as_ref(),
                now,
            )
            .await
        }
        ConnectionKind::CompanyTool => {
            read_chats(stores, &connection, provider, &settings, starts_over, now).await
        }
    };
    match read {
        Ok((mut result, next_state, status)) => {
            result.insert("durationMs".to_string(), json!(elapsed()));
            result.insert("finishedAt".to_string(), json!(iso(Utc::now())));
            result.insert("status".to_string(), json!(status.as_str()));
            record(
                stores.pool,
                connection.id,
                Record {
                    last_pulled_at: Some(now),
                    last_successful_pull_at: Some(now),
                    last_error: Some(None),
                    last_pull_result: Some(result.clone()),
                    pull_state: Some(Some(next_state)),
                    next_pull_at: Some(next_pull_at(
                        now,
                        provider.pull_interval_minutes(),
                        status,
                        None,
                    )),
                },
            )
            .await;
            ReadOutcome {
                status,
                result,
                error: None,
            }
        }
        Err(failure) => {
            let mut result = kept_after_failure(previous.as_ref());
            result.insert("status".to_string(), json!(ReadStatus::Failed.as_str()));
            result.insert("failureKind".to_string(), json!(failure.kind));
            result.insert("durationMs".to_string(), json!(elapsed()));
            result.insert("finishedAt".to_string(), json!(iso(Utc::now())));
            record(
                stores.pool,
                connection.id,
                Record {
                    last_pulled_at: Some(now),
                    last_error: Some(Some(failure.message.clone())),
                    last_pull_result: Some(result.clone()),
                    // A failed read leaves the cursor where it was, unless the reads start
                    // over, which the next read must then do too.
                    pull_state: starts_over.then_some(None),
                    next_pull_at: Some(next_pull_at(
                        now,
                        provider.pull_interval_minutes(),
                        ReadStatus::Failed,
                        Some(failure.kind),
                    )),
                    ..Record::default()
                },
            )
            .await;
            ReadOutcome {
                status: ReadStatus::Failed,
                result,
                error: Some(failure.message),
            }
        }
    }
}

/// The read itself: the result it keeps and where the next read starts.
async fn read_usage(
    stores: &ReadStores<'_>,
    connection: &Connection,
    provider: TestedProvider,
    settings: &Settings,
    starts_over: bool,
    previous: Option<&Map<String, Value>>,
    now: DateTime<Utc>,
) -> Result<(Map<String, Value>, Value, ReadStatus), LlmProviderError> {
    let secrets = settings.secret_values();
    let unreachable =
        |reason: String| LlmProviderError::unreachable(provider.title(), "read", &reason, &secrets);
    let (service_id, service_name, _) =
        ensure_telemetry_service(stores, connection, provider.default_service_name())
            .await
            .map_err(unreachable)?;
    super::validate_connector_settings(settings)
        .map_err(|message| LlmProviderError::new(&message, FailureKind::Settings, &secrets))?;
    let cursor = if starts_over {
        None
    } else {
        cursor_of(connection.pull_state.as_ref())
    };
    let window = next_window(now, cursor.as_deref(), provider.backfill_days());
    // A read by the hour (Cursor) plans its own hours, covers what it read in full, and says
    // where the next read resumes and how many people the team has.
    let mut hourly: Option<cursor::CursorFetch> = None;
    // The provider's own failure, its secrets removed already: the key is the only secret.
    let fetched: UsageFetch = match provider {
        TestedProvider::Cursor => {
            let state = PullState::read(if starts_over {
                None
            } else {
                connection.pull_state.as_ref()
            });
            let read = cursor::fetch_usage(
                stores.transport,
                settings,
                &state,
                now,
                &cursor::RealPacing,
                None,
            )
            .await?;
            let fetched = UsageFetch {
                records: read.records.clone(),
                request_count: read.request_count,
                warnings: read.warnings.clone(),
                resources: None,
            };
            hourly = Some(read);
            fetched
        }
        TestedProvider::OpenAi => {
            let mut client = openai::client(stores.transport, &settings.admin_key(), None, None);
            openai::fetch_usage(&mut client, window).await?
        }
        TestedProvider::Anthropic => {
            let mut client = anthropic::client(stores.transport, &settings.admin_key(), None, None);
            anthropic::fetch_usage(&mut client, window).await?
        }
        TestedProvider::AzureOpenAi => {
            let mut client =
                azure::MonitorClient::new(stores.transport, settings, None).map_err(|message| {
                    LlmProviderError::new(&message, FailureKind::Settings, &secrets)
                })?;
            azure::fetch_usage(&mut client, &settings.config_text("subscriptionId"), window).await?
        }
        TestedProvider::GoogleVertexAi => {
            let mut client = vertex::MonitoringClient::new(stores.transport, settings, None)
                .map_err(|message| {
                    LlmProviderError::new(&message, FailureKind::Settings, &secrets)
                })?;
            vertex::fetch_usage(&mut client, window, now).await?
        }
        TestedProvider::AwsBedrock => {
            bedrock::fetch_usage(stores.transport, settings, window, None, now).await?
        }
        TestedProvider::ClaudeEnterprise | TestedProvider::Microsoft365Copilot => {
            return Err(unreachable(
                "this provider has no usage to read".to_string(),
            ))
        }
    };
    let clickhouse = stores.clickhouse.ok_or_else(|| {
        unreachable("this server keeps no telemetry to write the usage to".to_string())
    })?;
    let target = WriteTarget {
        project_id: connection.project_id,
        connection_id: connection.id,
        connection_name: if connection.name.is_empty() {
            provider.title().to_string()
        } else {
            connection.name.clone()
        },
        gen_ai_provider_name: provider.gen_ai_provider_name().to_string(),
        service_id,
        service_name,
        retention_in_days: metric_retention_days(stores.pool, connection.project_id, service_id)
            .await
            .map_err(unreachable)?,
        // A provider that names no cost has its tokens priced at the project's prices, then
        // the list prices (`loadProjectPrices`).
        price_overrides: if provider.cost_is_estimated() {
            Some(
                ou_telemetry::pipeline_config::read_llm_prices(
                    stores.pool.clone(),
                    connection.project_id,
                )
                .await
                .map_err(|error| unreachable(error.to_string()))?,
            )
        } else {
            None
        },
    };
    // A read a bound stopped writes only what it read in full: the rest is read a minute later.
    let (covered, bucket, complete) = match &hourly {
        Some(read) => (read.covered_window, UsageBucket::Hour, read.complete),
        None => (window, UsageBucket::Day, true),
    };
    let written: WriteSummary = write(
        WriteStores {
            clickhouse,
            pool: stores.pool,
            service: stores.service,
            valkey: stores.valkey,
        },
        &target,
        covered,
        &fetched.records,
        now,
        bucket,
    )
    .await
    .map_err(unreachable)?;
    let next_state = match &hourly {
        Some(read) => read.next_state.to_value(),
        None => json!({ "cursor": iso(start_of_utc_day(now)) }),
    };
    let (newest_usage_day, read_since) = usage_coverage(previous, covered, &fetched.records);
    // A provider read by the hour reads a few hours at a time: what its connection says it used
    // is its past 7 days, as stored.
    let totals: Option<UsageTotals> = match bucket {
        UsageBucket::Day => None,
        UsageBucket::Hour => Some(
            read_usage_totals(
                clickhouse,
                &target,
                add_days(start_of_utc_day(now), -(LLM_USAGE_SUMMARY_DAYS - 1)),
                if covered.end_day > now {
                    covered.end_day
                } else {
                    now + Duration::milliseconds(1)
                },
            )
            .await
            .map_err(unreachable)?,
        ),
    };
    // The team's people: this read's count, else the last one kept (`getUsageMembers`).
    let count = |value: Option<&Value>| {
        value
            .and_then(Value::as_f64)
            .filter(|count| count.is_finite() && *count >= 0.0)
            .map(|count| count.round() as u64)
    };
    let (members, active_members) = match hourly.as_ref().and_then(|read| read.members) {
        Some(members) => (
            Some(members as u64),
            hourly
                .as_ref()
                .and_then(|read| read.active_members)
                .map(|active| active as u64),
        ),
        None => (
            count(previous.and_then(|previous| previous.get("members"))),
            count(previous.and_then(|previous| previous.get("activeMembers"))),
        ),
    };
    let mut result = Map::new();
    result.insert("kind".to_string(), json!("usage"));
    result.insert(
        "days".to_string(),
        json!(if totals.is_some() {
            LLM_USAGE_SUMMARY_DAYS
        } else {
            days_between(window.start_day, window.end_day)
        }),
    );
    if let Some(newest) = newest_usage_day {
        result.insert("newestUsageDay".to_string(), json!(iso(newest)));
    }
    result.insert("readSince".to_string(), json!(iso(read_since)));
    if let Some(resources) = fetched.resources {
        result.insert("resources".to_string(), json!(resources));
    }
    if bucket == UsageBucket::Hour {
        result.insert("bucket".to_string(), json!("hour"));
        result.insert(
            "hoursRead".to_string(),
            json!(
                ((covered.end_day - covered.start_day).num_milliseconds() as f64 / 3_600_000.0)
                    .round() as i64
            ),
        );
        result.insert("complete".to_string(), json!(complete));
    }
    result.insert(
        "daysWithUsage".to_string(),
        json!(totals.map_or(written.days_with_usage, |totals| totals.days_with_usage)),
    );
    result.insert("series".to_string(), json!(written.series_count));
    result.insert("pointsWritten".to_string(), json!(written.points_written));
    let (input_tokens, output_tokens, requests, cost_usd) = match totals {
        Some(totals) => (
            totals.input_tokens,
            totals.output_tokens,
            totals.requests,
            totals.cost_usd,
        ),
        None => (
            written.input_tokens,
            written.output_tokens,
            written.requests,
            written.cost_usd,
        ),
    };
    result.insert("inputTokens".to_string(), json!(input_tokens));
    result.insert("outputTokens".to_string(), json!(output_tokens));
    result.insert("requests".to_string(), json!(requests));
    result.insert("costUsd".to_string(), json!(cost_usd));
    if let Some(members) = members {
        result.insert("members".to_string(), json!(members));
    }
    if let Some(active_members) = active_members {
        result.insert("activeMembers".to_string(), json!(active_members));
    }
    result.insert("requestCount".to_string(), json!(fetched.request_count));
    result.insert("warnings".to_string(), json!(fetched.warnings));
    let status = if complete {
        ReadStatus::Success
    } else {
        ReadStatus::Partial
    };
    Ok((result, next_state, status))
}

/// A company AI tool's chats since its cursor, kept as AI calls (`run`'s company-tool branch): up
/// to [`LLM_CHAT_READ_DELAY`] ago, within [`LLM_CHAT_READ_MAX_REQUESTS`] requests and
/// [`LLM_CHAT_READ_MAX_DURATION`]. The result it keeps, where the next read starts, and whether
/// it read everything.
async fn read_chats(
    stores: &ReadStores<'_>,
    connection: &Connection,
    provider: TestedProvider,
    settings: &Settings,
    starts_over: bool,
    now: DateTime<Utc>,
) -> Result<(Map<String, Value>, Value, ReadStatus), LlmProviderError> {
    let secrets = settings.secret_values();
    let unreachable =
        |reason: String| LlmProviderError::unreachable(provider.title(), "read", &reason, &secrets);
    let (service_id, service_name, service_is_new) =
        ensure_telemetry_service(stores, connection, provider.default_service_name())
            .await
            .map_err(unreachable)?;
    // Before anything is stored in it: who reads its conversations outlives the connection.
    ou_db_pg::ai_tool_services::list_ai_tool_service(
        stores.pool,
        connection.project_id,
        connection.id,
        service_id,
    )
    .await
    .map_err(|error| unreachable(error.to_string()))?;
    super::validate_connector_settings(settings)
        .map_err(|message| LlmProviderError::new(&message, FailureKind::Settings, &secrets))?;
    // Conversations are kept only where the project's scrub rules can be applied to them.
    let (Some(clickhouse), Some(importer)) = (stores.clickhouse, stores.chat_importer) else {
        return Err(unreachable(
            "this server keeps no telemetry to import the conversations into".to_string(),
        ));
    };
    let state = PullState::read(if starts_over {
        None
    } else {
        connection.pull_state.as_ref()
    });
    // A service made just now is private to owners and admins only once every server has
    // looked again at whose conversations are restricted, which each keeps for half a minute
    // (`LlmConversationPrivacy`): its first conversations are imported by the next read, a
    // minute later, never before.
    if service_is_new {
        let mut result = conversations_result(0, 0, 0, 0, false, 0, &[]);
        result.insert(
            "warnings".to_string(),
            json!(["The connection's telemetry service was just made; its conversations are imported by the next read, in a minute."]),
        );
        return Ok((result, state.to_value(), ReadStatus::Partial));
    }
    let options = ChatFetchOptions {
        transport: stores.transport,
        now,
        state,
        backfill_start: now - Duration::days(provider.backfill_days()),
        window_end: now - LLM_CHAT_READ_DELAY,
        max_requests: LLM_CHAT_READ_MAX_REQUESTS,
        max_duration: LLM_CHAT_READ_MAX_DURATION,
        timeout: None,
    };
    let fetched = match provider {
        TestedProvider::ClaudeEnterprise => {
            claude_enterprise::fetch_chats(settings, &options).await?
        }
        TestedProvider::Microsoft365Copilot => copilot::fetch_chats(settings, &options).await?,
        TestedProvider::OpenAi
        | TestedProvider::Anthropic
        | TestedProvider::AzureOpenAi
        | TestedProvider::GoogleVertexAi
        | TestedProvider::AwsBedrock
        | TestedProvider::Cursor => {
            return Err(unreachable(
                "this provider has no conversations to read".to_string(),
            ))
        }
    };
    let connection_name = if connection.name.is_empty() {
        provider.title().to_string()
    } else {
        connection.name.clone()
    };
    let imported = import_turns(
        clickhouse,
        importer,
        &ImportTarget {
            project_id: connection.project_id,
            connection_id: connection.id,
            connection_name: &connection_name,
            service_id,
            service_name: &service_name,
            gen_ai_provider_name: provider.gen_ai_provider_name(),
            keep_text: connection.store_conversation_text,
        },
        &fetched.turns,
    )
    .await
    .map_err(unreachable)?;
    let result = conversations_result(
        fetched.turns.len(),
        imported.turns,
        imported.conversations,
        fetched.deleted_conversation_ids.len(),
        fetched.complete,
        fetched.request_count,
        &fetched.warnings,
    );
    let status = if fetched.complete {
        ReadStatus::Success
    } else {
        ReadStatus::Partial
    };
    Ok((result, fetched.next_state.to_value(), status))
}

/// What a company AI tool's read found, as kept on the connection (`lastPullResult`).
fn conversations_result(
    turns_read: usize,
    turns_imported: usize,
    conversations_imported: usize,
    deleted_conversations: usize,
    complete: bool,
    request_count: usize,
    warnings: &[String],
) -> Map<String, Value> {
    let mut result = Map::new();
    result.insert("kind".to_string(), json!("conversations"));
    result.insert("turnsRead".to_string(), json!(turns_read));
    result.insert("turnsImported".to_string(), json!(turns_imported));
    result.insert(
        "conversationsImported".to_string(),
        json!(conversations_imported),
    );
    result.insert(
        "deletedConversations".to_string(),
        json!(deleted_conversations),
    );
    result.insert("complete".to_string(), json!(complete));
    result.insert("requestCount".to_string(), json!(request_count));
    result.insert("warnings".to_string(), json!(warnings));
    result
}

/// Records, on a connection of a provider no catalog lists, the read no connector can make:
/// the attempt, why it failed (which the connections table shows as "Not working"), a failed
/// result kept over what earlier reads covered, and the next attempt a day later. It never
/// stamps `lastSuccessfulPullAt`. (Node's read threw; a recorded failure tells the person.)
async fn record_not_read(
    pool: &PgPool,
    connection: &Connection,
    now: DateTime<Utc>,
) -> ReadOutcome {
    let message = LLM_CONNECTION_UNKNOWN_PROVIDER_MESSAGE.to_string();
    let mut result = connection.last_pull_result.clone().unwrap_or_default();
    result.insert("status".to_string(), json!(ReadStatus::Failed.as_str()));
    result.insert("failureKind".to_string(), json!(FailureKind::Other));
    result.insert("durationMs".to_string(), json!(0));
    result.insert("finishedAt".to_string(), json!(iso(now)));
    record(
        pool,
        connection.id,
        Record {
            last_pulled_at: Some(now),
            last_error: Some(Some(message.clone())),
            last_pull_result: Some(result.clone()),
            next_pull_at: Some(now + Duration::hours(RETRY_AFTER_PLAN_HOURS)),
            ..Record::default()
        },
    )
    .await;
    ReadOutcome {
        status: ReadStatus::Failed,
        result,
        error: Some(message),
    }
}

/// The queue's job that reads `connection_id`: its payload is the id and nothing else, and at
/// most one job per connection waits or runs (`LlmConnectionScheduler.jobOf`, its
/// deduplication id), so two ticks, two servers or a "Read now" never read one connection twice
/// at once.
fn read_job(connection_id: Uuid) -> EnqueueJob {
    let mut job = EnqueueJob::new(
        WORKER_QUEUE,
        json!({
            "jobName": LLM_CONNECTION_PULL_JOB,
            "data": { "connectionId": connection_id.to_string() },
        }),
    );
    job.max_attempts = 1;
    job.idempotency_key = Some(format!("llm-connection-pull-{connection_id}"));
    job
}

/// Queues a read of one connection now ("Read now", `LlmConnectionScheduler.enqueue`). A read
/// of it that waits already is the one that runs.
///
/// # Errors
///
/// When the queue cannot be written.
pub async fn enqueue_read(pool: &PgPool, connection_id: Uuid) -> Result<(), String> {
    PgJobQueue::new(pool.clone())
        .enqueue(&read_job(connection_id))
        .await
        .map(|_| ())
        .map_err(|error| format!("The read could not be queued: {error}"))
}

/// Claims every enabled connection whose next read is due - or never set: a new connection, or
/// one whose settings just changed - moves its next read one interval on, and queues its read
/// (`LlmConnectionScheduler.enqueueDueConnections`). Answers how many it queued; stops early
/// when `out_of_time` says so, and the next tick goes on.
///
/// # Errors
///
/// When the connections cannot be read.
pub async fn enqueue_due_reads(
    pool: &PgPool,
    now: DateTime<Utc>,
    out_of_time: &(dyn Fn() -> bool + Send + Sync),
) -> Result<u64, String> {
    let queue = PgJobQueue::new(pool.clone());
    let mut queued = 0u64;
    loop {
        if out_of_time() {
            break;
        }
        // Claimed and moved on in one statement, so two servers never claim one connection.
        let claimed: Vec<(Uuid, String)> = sqlx::query_as(
            r#"UPDATE "LlmObservabilityConnection" c
                  SET "nextPullAt" = $1 + make_interval(mins => $2)
                 FROM (SELECT "_id" FROM "LlmObservabilityConnection"
                        WHERE "deletedAt" IS NULL AND "isEnabled" = TRUE
                          AND ("nextPullAt" IS NULL OR "nextPullAt" <= $1)
                        ORDER BY "nextPullAt" ASC NULLS FIRST, "_id" ASC
                        LIMIT $3
                        FOR UPDATE SKIP LOCKED) due
                WHERE c."_id" = due."_id"
            RETURNING c."_id", c."provider""#,
        )
        .bind(now)
        .bind(i32::try_from(LLM_CONNECTION_DEFAULT_INTERVAL_MINUTES).unwrap_or(15))
        .bind(DUE_BATCH_SIZE)
        .fetch_all(pool)
        .await
        .map_err(|error| format!("The due AI connections could not be read: {error}"))?;
        let claimed_count = claimed.len();
        for (connection_id, provider) in claimed {
            // A provider whose reads come at another pace is moved on at its own.
            if let Some(provider) = TestedProvider::of(&provider) {
                let interval = provider.pull_interval_minutes();
                if interval != LLM_CONNECTION_DEFAULT_INTERVAL_MINUTES {
                    let _ = sqlx::query(
                        r#"UPDATE "LlmObservabilityConnection" SET "nextPullAt" = $2 WHERE "_id" = $1"#,
                    )
                    .bind(connection_id)
                    .bind(now + Duration::minutes(interval))
                    .execute(pool)
                    .await;
                }
            }
            match queue.enqueue(&read_job(connection_id)).await {
                Ok(_) => queued += 1,
                Err(error) => {
                    tracing::warn!(
                        %connection_id,
                        "AI connections: a due read could not be queued: {error}"
                    );
                    one_failed("AI connections", &error);
                }
            }
        }
        if i64::try_from(claimed_count).unwrap_or(i64::MAX) < DUE_BATCH_SIZE {
            break;
        }
    }
    Ok(queued)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
    }

    #[test]
    fn a_read_is_followed_on_its_interval_and_a_failure_waits_longer() {
        let now = day("2026-12-18T05:00:00Z");
        assert_eq!(
            next_pull_at(now, 15, ReadStatus::Success, None),
            day("2026-12-18T05:15:00Z")
        );
        assert_eq!(
            next_pull_at(now, 5, ReadStatus::Failed, Some(FailureKind::Unavailable)),
            day("2026-12-18T05:15:00Z")
        );
        assert_eq!(
            next_pull_at(
                now,
                15,
                ReadStatus::Failed,
                Some(FailureKind::Authentication)
            ),
            day("2026-12-18T06:00:00Z")
        );
        assert_eq!(
            next_pull_at(now, 15, ReadStatus::Failed, Some(FailureKind::Permission)),
            day("2026-12-18T06:00:00Z")
        );
        // A read that stopped part way continues in a minute.
        assert_eq!(
            next_pull_at(now, 15, ReadStatus::Partial, None),
            day("2026-12-18T05:01:00Z")
        );
    }

    #[test]
    fn what_a_failed_read_keeps_and_when_reads_start_over() {
        let previous = serde_json::json!({
            "newestUsageDay": "2026-12-10T00:00:00.000Z",
            "readSince": "2026-11-18T00:00:00.000Z",
            "members": 4,
            "activeMembers": -1,
            "costUsd": 12.5,
            "resources": 0
        });
        let previous = previous.as_object().cloned().unwrap_or_default();
        let kept = kept_after_failure(Some(&previous));
        assert_eq!(
            Value::Object(kept),
            serde_json::json!({
                "newestUsageDay": "2026-12-10T00:00:00.000Z",
                "readSince": "2026-11-18T00:00:00.000Z",
                "members": 4
            })
        );
        assert!(reads_start_over(Some(&previous)));
        assert!(!reads_start_over(None));
    }

    #[test]
    fn coverage_keeps_the_newest_usage_and_the_first_day_read() {
        let window = UsageWindow {
            start_day: day("2026-12-16T00:00:00Z"),
            end_day: day("2026-12-19T00:00:00Z"),
        };
        let record = |at: &str, input: f64| super::super::usage::UsageRecord {
            day: day(at),
            model: "gpt-4o".to_string(),
            person: String::new(),
            project: String::new(),
            api_key: String::new(),
            input_tokens: input,
            output_tokens: 0.0,
            cache_read_tokens: 0.0,
            cache_write_tokens: 0.0,
            requests: None,
            cost_usd: None,
        };
        let previous = serde_json::json!({
            "newestUsageDay": "2026-12-10T00:00:00.000Z",
            "readSince": "2026-11-18T00:00:00.000Z"
        });
        let previous = previous.as_object().cloned();
        let (newest, since) = usage_coverage(
            previous.as_ref(),
            window,
            &[
                record("2026-12-17T00:00:00Z", 5.0),
                record("2026-12-18T00:00:00Z", 0.0),
            ],
        );
        assert_eq!(newest, Some(day("2026-12-17T00:00:00Z")));
        assert_eq!(since, day("2026-11-18T00:00:00Z"));
        let (newest, since) = usage_coverage(None, window, &[]);
        assert_eq!((newest, since), (None, day("2026-12-16T00:00:00Z")));
    }
}

#[cfg(test)]
#[path = "read_coverage_tests.rs"]
mod coverage_tests;
