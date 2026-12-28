//! A run, from the key a person pastes to the report (`ToolImportRunExecutor`
//! and `ToolImportAPI`): a read and an import each run as a queued
//! `ToolImport:RunToolImport` Worker job, never in the request; one run at a
//! time per project; the key is kept encrypted only while the tool is read;
//! a preview lasts a day; the sweep fails a run that went quiet and expires
//! old previews; a stopped run is given up with cancel, or continued by
//! reading again, which picks up what was already made.

use super::adapters::{self, uptime_kuma};
use super::address_transport::AddressTransport;
use super::applier::{self, ApplyInput, ApplyProgress, ApplyStop};
use super::catalog::{
    decode_credentials, definition, encode_credentials, is_api_key_id, read_api_url,
    resolve_region, secrets_of, CredentialField, ToolImportCredentials,
    TOOL_IMPORT_MAX_API_KEY_ID_LENGTH,
};
use super::http::{clean_message, Pacer, ReadError, ToolImportTransport};
use super::planner::build_plan;
use super::state::{read_access, read_imported_subscriber_ids, read_state};
use super::support::{ReadContext, ReadProgress, ReadSettings};
use super::types::{
    assert_subscribers_consent, count_outcomes, read_report, read_selection, ToolImportPlan,
    ToolImportProgress, ToolImportResourceKind, ToolImportRunStatus, ToolImportSnapshot,
    ToolImportSource, TOOL_IMPORT_MAX_API_KEY_LENGTH, TOOL_IMPORT_MAX_REQUESTS,
    TOOL_IMPORT_MAX_UPLOAD_BYTES, TOOL_IMPORT_READ_TIMEOUT_MS, TOOL_IMPORT_REVIEW_EXPIRES_AFTER_MS,
};
use crate::data_observability::watched_tables::PaysAsItGoes;
use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ou_base_api::{AuthResolver, PgAuthResolver, PgAuthSettings, SubscriptionPlan};
use ou_db_pg::{DbError, InteractionProps, PgService, RbacEngine};
use ou_jobs::lock::SharedLock;
use ou_jobs::{EnqueueJob, PgJobQueue};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

/// The queue a run's job goes on.
pub const WORKER_QUEUE: &str = "Worker";
/// The job that reads a tool or imports what was chosen.
pub const RUN_TOOL_IMPORT_JOB: &str = "ToolImport:RunToolImport";
/// A run nothing was heard from for this long stopped.
pub const TOOL_IMPORT_STALE_AFTER_MS: i64 = 90 * 60 * 1000;
/// The most runs the list shows.
pub const TOOL_IMPORT_RUN_LIST_LIMIT: i64 = 20;

/// What a refusal of a request says (`NotAuthorizedException` / `BadDataException`).
pub const NOT_FOUND_MESSAGE: &str = "This import was not found.";
const CANNOT_CREATE_MESSAGE: &str = "You may not create anything an import brings over. Ask a Project Owner or Project Admin to run the import.";
const ANOTHER_RUN_MESSAGE: &str =
    "Another import is running in this project. Wait for it to finish, then try again.";
const STALE_ADMISSION_MESSAGE: &str =
    "The import stopped before it finished. Run it again to bring over the rest.";
const NOT_QUEUED_MESSAGE: &str = "The import could not be queued. Try again.";
const READ_STALE_MESSAGE: &str = "The read stopped before it finished. Read the tool again.";
const IMPORT_STALE_MESSAGE: &str = "The import stopped before it finished. What it created is kept: run the import again to bring over the rest.";
const KEY_GONE_MESSAGE: &str = "The API key is no longer here. Paste it again to read the tool.";
const SNAPSHOT_GONE_MESSAGE: &str = "What was read is no longer here. Read the tool again.";
const NO_LONGER_MEMBER_MESSAGE: &str =
    "You are no longer a member of this project, so the import was stopped.";
const PREVIEW_EXPIRED_MESSAGE: &str =
    "This preview is more than a day old. Read the tool again to import what it has now.";
const NOT_WAITING_MESSAGE: &str =
    "This import has already started, or is no longer waiting to be started.";
const NOTHING_TICKED_MESSAGE: &str = "Tick at least one thing to bring over.";
const CANNOT_CANCEL_MESSAGE: &str =
    "Only a run that is reading, waiting to be started or importing can be stopped.";

/// The settings a run reads.
#[derive(Clone, Default)]
pub struct RunSettings {
    /// `ENCRYPTION_SECRET`, the key is kept under.
    pub encryption_secret: String,
    /// `ENCRYPTION_SECRET_PREVIOUS`.
    pub previous_encryption_secret: Option<String>,
    /// `BILLING_ENABLED`.
    pub billing_enabled: bool,
    /// The plans `SUBSCRIPTION_PLAN_*` define.
    pub subscription_plans: Vec<SubscriptionPlan>,
    /// How many checked monitors a project on the Free plan may have
    /// (`ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN`).
    pub free_plan_active_monitor_limit: u64,
    /// Whether an address the person gives may not be on a private network
    /// (`DataSourceEgressGuard.shouldBlockPrivateAddresses`). Where it may, a
    /// given address may be plain http too (`allowsPlainHttpAddress`).
    pub blocks_private_addresses: bool,
    /// How a project's way to pay is read, which its checked monitors need;
    /// none where billing is off.
    pub pays_as_it_goes: Option<Arc<dyn PaysAsItGoes>>,
}

impl std::fmt::Debug for RunSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunSettings")
            .field("billing_enabled", &self.billing_enabled)
            .field("blocks_private_addresses", &self.blocks_private_addresses)
            .field("pays_as_it_goes", &self.pays_as_it_goes)
            .finish_non_exhaustive()
    }
}

/// A stored run.
#[derive(Debug, Clone)]
pub struct RunRow {
    /// Its id.
    pub id: String,
    /// Its project.
    pub project_id: String,
    /// The tool.
    pub source: String,
    /// The region.
    pub region: Option<String>,
    /// Where it is.
    pub status: String,
    /// The encrypted key, while the tool is read.
    pub api_key: Option<String>,
    /// The account read.
    pub account_name: Option<String>,
    /// What was read.
    pub snapshot: Option<Value>,
    /// What was chosen.
    pub selection: Option<Value>,
    /// How far it is.
    pub progress: Option<Value>,
    /// What became of each item.
    pub report: Option<Value>,
    /// Why it stopped.
    pub error: Option<String>,
    /// Who started it.
    pub created_by_user_id: Option<String>,
    /// When.
    pub created_at: DateTime<Utc>,
    /// When anything was last heard of it.
    pub updated_at: DateTime<Utc>,
    /// When it finished.
    pub completed_at: Option<DateTime<Utc>>,
}

fn uuid_of(id: &str) -> Result<Uuid, DbError> {
    Uuid::parse_str(id.trim()).map_err(|_| DbError::BadData(NOT_FOUND_MESSAGE.to_string()))
}

fn database_error(error: &sqlx::Error) -> DbError {
    DbError::Database(error.to_string())
}

/// Removes NUL (`\0`) characters recursively from a JSON value so PostgreSQL
/// `jsonb` / `text` columns never reject a snapshot or report for `\u0000`.
fn strip_nuls_in_value(value: &mut Value) {
    match value {
        Value::String(text) => {
            if text.contains('\0') {
                *text = text.replace('\0', "");
            }
        }
        Value::Array(items) => {
            for item in items {
                strip_nuls_in_value(item);
            }
        }
        Value::Object(map) => {
            let needs_key_clean = map.keys().any(|key| key.contains('\0'));
            if needs_key_clean {
                let entries: Vec<(String, Value)> = std::mem::take(map).into_iter().collect();
                for (key, mut entry) in entries {
                    strip_nuls_in_value(&mut entry);
                    map.insert(key.replace('\0', ""), entry);
                }
            } else {
                for entry in map.values_mut() {
                    strip_nuls_in_value(entry);
                }
            }
        }
        Value::Null | Value::Bool(_) | Value::Number(_) => {}
    }
}

fn clean_snapshot_json(snapshot: &ToolImportSnapshot) -> Value {
    let mut json = serde_json::to_value(snapshot).unwrap_or(Value::Null);
    strip_nuls_in_value(&mut json);
    json
}

fn clean_account_name(snapshot: &ToolImportSnapshot) -> Option<String> {
    snapshot
        .account_name
        .as_deref()
        .map(|name| name.replace('\0', "").chars().take(100).collect::<String>())
}

const RUN_COLUMNS: &str = r#""_id"::text AS id, "projectId"::text AS project_id, "source", "region", "status",
    "apiKey", "accountName", "snapshot", "selection", "progress", "report", "error",
    "createdByUserId"::text AS created_by_user_id, "createdAt", "updatedAt", "completedAt""#;

fn run_of(row: &sqlx::postgres::PgRow) -> Result<RunRow, DbError> {
    let get_error = |error: sqlx::Error| database_error(&error);
    Ok(RunRow {
        id: row.try_get("id").map_err(get_error)?,
        project_id: row.try_get("project_id").map_err(get_error)?,
        source: row.try_get("source").map_err(get_error)?,
        region: row.try_get("region").map_err(get_error)?,
        status: row.try_get("status").map_err(get_error)?,
        api_key: row.try_get("apiKey").map_err(get_error)?,
        account_name: row.try_get("accountName").map_err(get_error)?,
        snapshot: row.try_get("snapshot").map_err(get_error)?,
        selection: row.try_get("selection").map_err(get_error)?,
        progress: row.try_get("progress").map_err(get_error)?,
        report: row.try_get("report").map_err(get_error)?,
        error: row.try_get("error").map_err(get_error)?,
        created_by_user_id: row.try_get("created_by_user_id").map_err(get_error)?,
        created_at: row.try_get("createdAt").map_err(get_error)?,
        updated_at: row.try_get("updatedAt").map_err(get_error)?,
        completed_at: row.try_get("completedAt").map_err(get_error)?,
    })
}

/// The run `run_id` of `project_id`, if there is one.
pub async fn find_run(
    pool: &PgPool,
    project_id: &str,
    run_id: &str,
) -> Result<Option<RunRow>, DbError> {
    let sql = format!(
        r#"SELECT {RUN_COLUMNS} FROM "ToolImportRun"
            WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(uuid_of(run_id)?)
        .bind(uuid_of(project_id)?)
        .fetch_optional(pool)
        .await
        .map_err(|error| database_error(&error))?;
    row.as_ref().map(run_of).transpose()
}

async fn find_run_by_id(pool: &PgPool, run_id: &str) -> Result<Option<RunRow>, DbError> {
    let sql = format!(
        r#"SELECT {RUN_COLUMNS} FROM "ToolImportRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
    );
    let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(uuid_of(run_id)?)
        .fetch_optional(pool)
        .await
        .map_err(|error| database_error(&error))?;
    row.as_ref().map(run_of).transpose()
}

// ---------------------------------------------------------------------------
// Starting a read.
// ---------------------------------------------------------------------------

/// Refuses what `POST /tool-import/read` was given before anything is kept,
/// as [`start_read`] would.
pub fn check_read_request(body: &Value, settings: &RunSettings) -> Result<(), DbError> {
    read_request(body, settings).map(|_| ())
}

/// What `POST /tool-import/read` was given, checked (`validateReadRequest`).
fn read_request(
    body: &Value,
    settings: &RunSettings,
) -> Result<(ToolImportSource, Option<String>, ToolImportCredentials), DbError> {
    let bad = |message: String| DbError::BadData(message);
    let source = requested_source(body)?;
    let definition = definition(source);
    let title = definition.title;
    if definition.is_file_upload {
        return Err(bad(format!(
            "{title} is read from a file. Choose the file to read."
        )));
    }
    let region = if definition.regions.is_empty() {
        None
    } else {
        let region = resolve_region(source, body.get("region"))
            .ok_or_else(|| bad(format!("Choose one of {title}'s regions.")))?;
        Some(region.value.to_string())
    };
    let mut credentials = ToolImportCredentials::default();
    if definition
        .credential_fields
        .contains(&CredentialField::ApiUrl)
    {
        let text = body
            .get("apiUrl")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if text.is_empty() {
            return Err(bad(format!("Paste your {title} API URL.")));
        }
        let Some(address) = read_api_url(Some(&text)) else {
            return Err(bad(format!(
                "That does not look like your {title} API URL. Copy it from {title}'s settings."
            )));
        };
        // `validateApiUrl`: plain http only where the install may reach a
        // private network at all (`allowsPlainHttpAddress`); OneUptime Cloud
        // sends a key over https only. The address is kept as it was read.
        if !address.is_https && settings.blocks_private_addresses {
            return Err(bad(format!(
                "The {title} API URL must start with https://."
            )));
        }
        credentials.api_url = Some(address.url);
    }
    if definition
        .credential_fields
        .contains(&CredentialField::ApiKeyId)
    {
        let id = body
            .get("apiKeyId")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string();
        if id.is_empty() {
            return Err(bad(format!("Paste your {title} API ID.")));
        }
        if id.chars().count() > TOOL_IMPORT_MAX_API_KEY_ID_LENGTH || !is_api_key_id(&id) {
            return Err(bad(format!(
                "That does not look like your {title} API ID. Paste the ID on its own."
            )));
        }
        credentials.api_key_id = Some(id);
    }
    let api_key = body
        .get("apiKey")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string();
    if api_key.is_empty() {
        return Err(bad(format!("Paste your {title} API key.")));
    }
    if api_key.chars().count() > TOOL_IMPORT_MAX_API_KEY_LENGTH
        || api_key.chars().any(char::is_whitespace)
    {
        return Err(bad(format!(
            "That does not look like your {title} API key. Paste the key on its own."
        )));
    }
    credentials.api_key = api_key;
    Ok((source, region, credentials))
}

/// What `POST /tool-import/upload` was given, checked and read (the first half
/// of `startUpload`): a tool read from a file the person uploads (Uptime Kuma,
/// which has no API to read), and what its file holds, or Node's refusal -
/// before anything is kept. The file itself is never stored, queued or logged:
/// it can hold passwords and tokens, and only what the preview needs goes on
/// to [`keep_upload`].
pub fn read_upload(
    body: &Value,
    now: DateTime<Utc>,
) -> Result<(ToolImportSource, ToolImportSnapshot), DbError> {
    let bad = |message: &str| DbError::BadData(message.to_string());
    let source = requested_source(body)?;
    if !definition(source).is_file_upload {
        return Err(bad("This tool is read with its API key, not from a file."));
    }
    let content = body
        .get("content")
        .and_then(Value::as_str)
        .filter(|content| !ou_config::js::trim(content).is_empty())
        .ok_or_else(|| bad("Choose the file to read."))?;
    if content.len() > TOOL_IMPORT_MAX_UPLOAD_BYTES {
        return Err(bad(uptime_kuma::FILE_TOO_LARGE_MESSAGE));
    }
    let file_name = uptime_kuma::clean_upload_file_name(
        body.get("fileName")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    );
    let snapshot = uptime_kuma::read_file(content, &file_name, now).map_err(DbError::BadData)?;
    Ok((source, snapshot))
}

/// Keeps what [`read_upload`] read as a run waiting for review, ready to tick,
/// once no other import of the project is active (the second half of
/// `startUpload`); answers its id.
pub async fn keep_upload(
    pool: &PgPool,
    project_id: &str,
    user_id: &str,
    source: ToolImportSource,
    snapshot: &ToolImportSnapshot,
    now: DateTime<Utc>,
) -> Result<String, DbError> {
    let run_id = Uuid::new_v4();
    let mut transaction = pool.begin().await.map_err(|error| database_error(&error))?;
    lock_project(&mut transaction, project_id).await?;
    assert_no_active_run(&mut transaction, project_id, now).await?;
    discard_previews_of(&mut transaction, project_id, user_id, now).await?;
    sqlx::query(
        r#"INSERT INTO "ToolImportRun"
               ("_id", "createdAt", "updatedAt", "version", "projectId", "source", "status",
                "snapshot", "accountName", "createdByUserId", "createdByActorType")
           VALUES ($1, $2, $2, 1, $3, $4, 'ReadyToReview', $5, $6, $7, 'User')"#,
    )
    .bind(run_id)
    .bind(now)
    .bind(uuid_of(project_id)?)
    .bind(source.as_str())
    .bind(clean_snapshot_json(snapshot))
    .bind(clean_account_name(snapshot))
    .bind(uuid_of(user_id)?)
    .execute(&mut *transaction)
    .await
    .map_err(|error| database_error(&error))?;
    transaction
        .commit()
        .await
        .map_err(|error| database_error(&error))?;
    Ok(run_id.to_string())
}

/// The tool a read or an upload names, or Node's refusal (`isToolImportSource`).
pub fn requested_source(body: &Value) -> Result<ToolImportSource, DbError> {
    body.get("source")
        .and_then(Value::as_str)
        .and_then(ToolImportSource::parse)
        .ok_or_else(|| DbError::BadData("Choose a tool to import from.".into()))
}

/// `assertCanImportAnything`: refused unless `may_create(table)` holds for
/// every table of at least one kind `source` brings over.
pub fn assert_can_import_anything(
    source: ToolImportSource,
    may_create: impl Fn(&str) -> bool,
) -> Result<(), DbError> {
    let allowed = definition(source).kinds.iter().any(|kind| {
        let tables = super::state::create_tables(*kind);
        !tables.is_empty() && tables.iter().all(|table| may_create(table))
    });
    if allowed {
        Ok(())
    } else {
        Err(DbError::NotAuthorized(CANNOT_CREATE_MESSAGE.into()))
    }
}

async fn lock_project(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project_id: &str,
) -> Result<(), DbError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))")
        .bind(format!("tool-import:{project_id}"))
        .execute(&mut **transaction)
        .await
        .map_err(|error| database_error(&error))?;
    Ok(())
}

/// `assertNoActiveRun`: a live run refuses another; one gone quiet is failed.
async fn assert_no_active_run(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project_id: &str,
    now: DateTime<Utc>,
) -> Result<(), DbError> {
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS id, "updatedAt" FROM "ToolImportRun"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL AND "status" IN ('Reading', 'Importing')"#,
    )
    .bind(uuid_of(project_id)?)
    .fetch_all(&mut **transaction)
    .await
    .map_err(|error| database_error(&error))?;
    let stale_before = now - Duration::milliseconds(TOOL_IMPORT_STALE_AFTER_MS);
    for row in rows {
        let updated_at: DateTime<Utc> = row
            .try_get("updatedAt")
            .map_err(|error| database_error(&error))?;
        if updated_at >= stale_before {
            return Err(DbError::BadData(ANOTHER_RUN_MESSAGE.into()));
        }
        let id: String = row.try_get("id").map_err(|error| database_error(&error))?;
        sqlx::query(
            r#"UPDATE "ToolImportRun" SET "status" = 'Failed', "error" = $2, "snapshot" = NULL, "apiKey" = NULL,
                   "progress" = NULL, "completedAt" = $3, "updatedAt" = $3, "version" = "version" + 1
              WHERE "_id" = $1 AND "status" IN ('Reading', 'Importing')"#,
        )
        .bind(uuid_of(&id)?)
        .bind(STALE_ADMISSION_MESSAGE)
        .bind(now)
        .execute(&mut **transaction)
        .await
        .map_err(|error| database_error(&error))?;
    }
    Ok(())
}

/// `discardPreviewsOf`: one preview per person. Reading a tool or a file again
/// discards the previews they never started, and what was read for them.
async fn discard_previews_of(
    transaction: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    project_id: &str,
    user_id: &str,
    now: DateTime<Utc>,
) -> Result<(), DbError> {
    sqlx::query(
        r#"UPDATE "ToolImportRun" SET "status" = 'Cancelled', "snapshot" = NULL, "apiKey" = NULL,
               "completedAt" = $3, "updatedAt" = $3, "version" = "version" + 1
          WHERE "projectId" = $1 AND "createdByUserId" = $2 AND "status" = 'ReadyToReview' AND "deletedAt" IS NULL"#,
    )
    .bind(uuid_of(project_id)?)
    .bind(uuid_of(user_id)?)
    .bind(now)
    .execute(&mut **transaction)
    .await
    .map_err(|error| database_error(&error))?;
    Ok(())
}

async fn enqueue(pool: &PgPool, run_id: &str, phase: &str) -> Result<(), String> {
    let mut job = EnqueueJob::new(
        WORKER_QUEUE,
        json!({ "jobName": RUN_TOOL_IMPORT_JOB, "data": { "runId": run_id } }),
    );
    job.max_attempts = 1;
    job.idempotency_key = Some(format!("{RUN_TOOL_IMPORT_JOB}:{run_id}:{phase}"));
    PgJobQueue::new(pool.clone())
        .enqueue(&job)
        .await
        .map_err(|error| error.to_string())?;
    Ok(())
}

async fn fail_unqueued(pool: &PgPool, run_id: &str, now: DateTime<Utc>) -> DbError {
    let _ = sqlx::query(
        r#"UPDATE "ToolImportRun" SET "status" = 'Failed', "error" = $2, "apiKey" = NULL, "progress" = NULL,
               "completedAt" = $3, "updatedAt" = $3, "version" = "version" + 1
          WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(run_id).unwrap_or_default())
    .bind(NOT_QUEUED_MESSAGE)
    .bind(now)
    .execute(pool)
    .await;
    DbError::BadData(NOT_QUEUED_MESSAGE.into())
}

/// `startRead`: keeps the key encrypted on a new run and queues its read.
pub async fn start_read(
    pool: &PgPool,
    settings: &RunSettings,
    project_id: &str,
    user_id: &str,
    body: &Value,
    now: DateTime<Utc>,
) -> Result<String, DbError> {
    let (source, region, credentials) = read_request(body, settings)?;
    let stored_key = ou_crypto::encrypt(
        &encode_credentials(source, &credentials),
        &settings.encryption_secret,
    );
    let run_id = Uuid::new_v4();
    let mut transaction = pool.begin().await.map_err(|error| database_error(&error))?;
    lock_project(&mut transaction, project_id).await?;
    assert_no_active_run(&mut transaction, project_id, now).await?;
    discard_previews_of(&mut transaction, project_id, user_id, now).await?;
    sqlx::query(
        r#"INSERT INTO "ToolImportRun"
               ("_id", "createdAt", "updatedAt", "version", "projectId", "source", "region", "status",
                "apiKey", "progress", "createdByUserId", "createdByActorType")
           VALUES ($1, $2, $2, 1, $3, $4, $5, 'Reading', $6, $7, $8, 'User')"#,
    )
    .bind(run_id)
    .bind(now)
    .bind(uuid_of(project_id)?)
    .bind(source.as_str())
    .bind(region)
    .bind(stored_key)
    .bind(json!({ "done": 0, "total": 0 }))
    .bind(uuid_of(user_id)?)
    .execute(&mut *transaction)
    .await
    .map_err(|error| database_error(&error))?;
    transaction
        .commit()
        .await
        .map_err(|error| database_error(&error))?;
    let run_id = run_id.to_string();
    if enqueue(pool, &run_id, "read").await.is_err() {
        return Err(fail_unqueued(pool, &run_id, now).await);
    }
    Ok(run_id)
}

// ---------------------------------------------------------------------------
// Starting an import, stopping a run.
// ---------------------------------------------------------------------------

fn is_expired(run: &RunRow, now: DateTime<Utc>) -> bool {
    run.status == ToolImportRunStatus::ReadyToReview.as_str()
        && run.updated_at < now - Duration::milliseconds(TOOL_IMPORT_REVIEW_EXPIRES_AFTER_MS)
}

/// `startImport`: what the person ticked is queued to be made.
pub async fn start_import(
    pool: &PgPool,
    project_id: &str,
    user_id: &str,
    run_id: &str,
    body: &Value,
    now: DateTime<Utc>,
) -> Result<(), DbError> {
    let selection = read_selection(body).map_err(DbError::BadData)?;
    assert_subscribers_consent(&selection).map_err(DbError::BadData)?;
    let mut transaction = pool.begin().await.map_err(|error| database_error(&error))?;
    lock_project(&mut transaction, project_id).await?;
    let run = find_run(pool, project_id, run_id)
        .await?
        .filter(|run| run.created_by_user_id.as_deref() == Some(user_id))
        .ok_or_else(|| DbError::BadData(NOT_FOUND_MESSAGE.into()))?;
    if run.status != ToolImportRunStatus::ReadyToReview.as_str() {
        return Err(DbError::BadData(NOT_WAITING_MESSAGE.into()));
    }
    if is_expired(&run, now) {
        sqlx::query(
            r#"UPDATE "ToolImportRun" SET "status" = 'Expired', "snapshot" = NULL, "completedAt" = $2,
                   "updatedAt" = $2, "version" = "version" + 1
              WHERE "_id" = $1 AND "status" = 'ReadyToReview'"#,
        )
        .bind(uuid_of(run_id)?)
        .bind(now)
        .execute(&mut *transaction)
        .await
        .map_err(|error| database_error(&error))?;
        transaction
            .commit()
            .await
            .map_err(|error| database_error(&error))?;
        return Err(DbError::BadData(PREVIEW_EXPIRED_MESSAGE.into()));
    }
    assert_no_active_run(&mut transaction, project_id, now).await?;
    if selection.selected_keys.is_empty() {
        return Err(DbError::BadData(NOTHING_TICKED_MESSAGE.into()));
    }
    let total = selection.selected_keys.len();
    let updated = sqlx::query(
        r#"UPDATE "ToolImportRun" SET "status" = 'Importing', "selection" = $2, "startedAt" = $3,
               "progress" = $4, "error" = NULL, "updatedAt" = $3, "version" = "version" + 1
          WHERE "_id" = $1 AND "status" = 'ReadyToReview'"#,
    )
    .bind(uuid_of(run_id)?)
    .bind(serde_json::to_value(&selection).unwrap_or(Value::Null))
    .bind(now)
    .bind(json!({ "done": 0, "total": total }))
    .execute(&mut *transaction)
    .await
    .map_err(|error| database_error(&error))?;
    if updated.rows_affected() == 0 {
        return Err(DbError::BadData(NOT_WAITING_MESSAGE.into()));
    }
    transaction
        .commit()
        .await
        .map_err(|error| database_error(&error))?;
    if enqueue(pool, run_id, "import").await.is_err() {
        return Err(fail_unqueued(pool, run_id, now).await);
    }
    Ok(())
}

/// `cancel`: discards a preview, or stops a read or an import. What an
/// import made is kept; reading the tool again picks up where it stopped.
pub async fn cancel(
    pool: &PgPool,
    project_id: &str,
    user_id: &str,
    run_id: &str,
    now: DateTime<Utc>,
) -> Result<(), DbError> {
    let run = find_run(pool, project_id, run_id)
        .await?
        .filter(|run| run.created_by_user_id.as_deref() == Some(user_id))
        .ok_or_else(|| DbError::BadData(NOT_FOUND_MESSAGE.into()))?;
    let updated = sqlx::query(
        r#"UPDATE "ToolImportRun" SET "status" = 'Cancelled', "snapshot" = NULL, "apiKey" = NULL, "progress" = NULL,
               "completedAt" = $2, "updatedAt" = $2, "version" = "version" + 1
          WHERE "_id" = $1 AND "status" IN ('Reading', 'ReadyToReview', 'Importing')"#,
    )
    .bind(uuid_of(&run.id)?)
    .bind(now)
    .execute(pool)
    .await
    .map_err(|error| database_error(&error))?;
    if updated.rows_affected() == 0 {
        return Err(DbError::BadData(CANNOT_CANCEL_MESSAGE.into()));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// What the page shows.
// ---------------------------------------------------------------------------

async fn user_names(
    pool: &PgPool,
    user_ids: &[String],
) -> Result<std::collections::HashMap<String, String>, DbError> {
    let ids: Vec<Uuid> = user_ids
        .iter()
        .filter_map(|id| Uuid::parse_str(id).ok())
        .collect();
    if ids.is_empty() {
        return Ok(std::collections::HashMap::new());
    }
    let rows = sqlx::query(
        r#"SELECT "_id"::text AS id, "name", "email" FROM "User" WHERE "_id" = ANY($1)"#,
    )
    .bind(ids)
    .fetch_all(pool)
    .await
    .map_err(|error| database_error(&error))?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let id: String = row.try_get("id").ok()?;
            let name: Option<String> = row
                .try_get("name")
                .ok()
                .flatten()
                .filter(|name: &String| !name.trim().is_empty());
            let email: Option<String> = row.try_get("email").ok().flatten();
            Some((id, name.or(email)?))
        })
        .collect())
}

fn iso(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()
}

/// `toView`: what the page shows of a run.
pub fn view(run: &RunRow, user_id: &str, user_name: Option<&String>, now: DateTime<Utc>) -> Value {
    let mut view = Map::new();
    view.insert("id".into(), json!(run.id));
    view.insert("source".into(), json!(run.source));
    let status = if is_expired(run, now) {
        "Expired"
    } else {
        run.status.as_str()
    };
    view.insert("status".into(), json!(status));
    view.insert("createdAt".into(), json!(iso(run.created_at)));
    if let Some(completed_at) = run.completed_at {
        view.insert("completedAt".into(), json!(iso(completed_at)));
    }
    if let Some(account_name) = &run.account_name {
        view.insert("accountName".into(), json!(account_name));
    }
    if let Some(region) = &run.region {
        view.insert("region".into(), json!(region));
    }
    if let Some(name) = user_name {
        view.insert("createdByUserName".into(), json!(name));
    }
    view.insert(
        "isMine".into(),
        json!(run.created_by_user_id.as_deref() == Some(user_id)),
    );
    if let Some(progress) = run.progress.as_ref().and_then(ToolImportProgress::read) {
        view.insert(
            "progress".into(),
            serde_json::to_value(progress).unwrap_or(Value::Null),
        );
    }
    if let Some(error) = &run.error {
        view.insert("error".into(), json!(error));
    }
    if let Some(report) = &run.report {
        view.insert(
            "counts".into(),
            Value::Object(count_outcomes(&read_report(report))),
        );
    }
    Value::Object(view)
}

/// `GET /tool-import/runs`: the project's latest runs; a person who is not
/// an owner or an admin sees their own.
pub async fn list_runs(
    pool: &PgPool,
    project_id: &str,
    user_id: &str,
    sees_all: bool,
    now: DateTime<Utc>,
) -> Result<Value, DbError> {
    let sql = format!(
        r#"SELECT {RUN_COLUMNS} FROM "ToolImportRun"
            WHERE "projectId" = $1 AND "deletedAt" IS NULL AND ($2 OR "createdByUserId" = $3)
            ORDER BY "createdAt" DESC LIMIT $4"#
    );
    let rows = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(uuid_of(project_id)?)
        .bind(sees_all)
        .bind(uuid_of(user_id)?)
        .bind(TOOL_IMPORT_RUN_LIST_LIMIT)
        .fetch_all(pool)
        .await
        .map_err(|error| database_error(&error))?;
    let runs: Vec<RunRow> = rows.iter().map(run_of).collect::<Result<_, _>>()?;
    let creators: Vec<String> = runs
        .iter()
        .filter_map(|run| run.created_by_user_id.clone())
        .collect();
    let names = user_names(pool, &creators).await?;
    let views: Vec<Value> = runs
        .iter()
        .map(|run| {
            view(
                run,
                user_id,
                run.created_by_user_id.as_ref().and_then(|id| names.get(id)),
                now,
            )
        })
        .collect();
    Ok(json!({ "runs": views }))
}

/// `GET /tool-import/run/:runId`: the run, its preview while it waits for
/// its maker, and its report once there is one.
#[allow(clippy::too_many_arguments)]
pub async fn get_run(
    pool: &PgPool,
    rbac: &RbacEngine,
    settings: &RunSettings,
    props: &InteractionProps,
    project_id: &str,
    user_id: &str,
    sees_all: bool,
    run_id: &str,
    now: DateTime<Utc>,
) -> Result<Value, DbError> {
    if Uuid::parse_str(run_id.trim()).is_err() {
        return Err(DbError::BadData(NOT_FOUND_MESSAGE.into()));
    }
    let run = find_run(pool, project_id, run_id)
        .await?
        .filter(|run| sees_all || run.created_by_user_id.as_deref() == Some(user_id))
        .ok_or_else(|| DbError::BadData(NOT_FOUND_MESSAGE.into()))?;
    let names = user_names(
        pool,
        &run.created_by_user_id.iter().cloned().collect::<Vec<_>>(),
    )
    .await?;
    let run_view = view(
        &run,
        user_id,
        run.created_by_user_id.as_ref().and_then(|id| names.get(id)),
        now,
    );
    let mut answer = Map::new();
    answer.insert("run".into(), run_view);
    let is_mine = run.created_by_user_id.as_deref() == Some(user_id);
    if run.status == ToolImportRunStatus::ReadyToReview.as_str()
        && is_mine
        && !is_expired(&run, now)
    {
        if let Some(snapshot) = run.snapshot.as_ref().and_then(ToolImportSnapshot::read) {
            let source = snapshot.source;
            let state = read_state(pool, project_id, source).await?;
            let access = read_access(pool, rbac, settings, project_id, source, props).await?;
            let plan = build_plan(&snapshot, &state, &access);
            answer.insert(
                "plan".into(),
                serde_json::to_value(plan).unwrap_or(Value::Null),
            );
        }
    }
    if let Some(report) = &run.report {
        answer.insert(
            "report".into(),
            serde_json::to_value(read_report(report)).unwrap_or(Value::Null),
        );
    }
    Ok(Value::Object(answer))
}

// ---------------------------------------------------------------------------
// On a worker.
// ---------------------------------------------------------------------------

/// What a run needs on a worker.
#[derive(Clone)]
pub struct ExecuteDeps {
    /// The primary database.
    pub pool: PgPool,
    /// The records' service, hooks and all.
    pub service: Arc<PgService>,
    /// The settings.
    pub settings: RunSettings,
    /// How requests reach the tools.
    pub transport: Arc<dyn ToolImportTransport>,
    /// Whether a tool whose address the person gives is read through the
    /// egress guard, at that address only (`transportFactory` with
    /// `isAddressGiven`), rather than through `transport`. A test's
    /// `transport` stands in for every tool, so it says no.
    pub guards_given_addresses: bool,
    /// The clock and the waits.
    pub pacer: Arc<dyn Pacer>,
}

impl std::fmt::Debug for ExecuteDeps {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecuteDeps")
            .field("settings", &self.settings)
            .field("transport", &self.transport)
            .finish_non_exhaustive()
    }
}

/// What a worker did with a job.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExecuteOutcome {
    /// The tool was read; the preview waits.
    Read,
    /// What was chosen was made; the report is kept.
    Imported,
    /// The run failed, and says why.
    Failed(String),
    /// The run was stopped while it ran.
    Stopped,
    /// Nothing to do: the run is not reading or importing, or another worker has it.
    Nothing,
}

fn now_of(deps: &ExecuteDeps) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(deps.pacer.now_ms()).unwrap_or_else(Utc::now)
}

/// `executeRun`: reads the tool or makes what was chosen, as the run says.
pub async fn execute_run(deps: &ExecuteDeps, run_id: &str) -> Result<ExecuteOutcome, DbError> {
    let run_uuid = uuid_of(run_id)?;
    let Some(lock) = SharedLock::try_hold(&deps.pool, &format!("tool-import-run:{run_uuid}"))
        .await
        .map_err(|error| database_error(&error))?
    else {
        return Ok(ExecuteOutcome::Nothing);
    };
    let outcome = match find_run_by_id(&deps.pool, run_id).await {
        Ok(Some(run)) if run.status == ToolImportRunStatus::Reading.as_str() => {
            match read_run(deps, &run).await {
                Ok(outcome) => Ok(outcome),
                Err(error) => {
                    let message = describe_failure(&ReadError::Read(error.to_string()), &[]);
                    fail(deps, &run, ToolImportRunStatus::Reading, &message, None).await
                }
            }
        }
        Ok(Some(run)) if run.status == ToolImportRunStatus::Importing.as_str() => {
            match import_run(deps, &run).await {
                Ok(outcome) => Ok(outcome),
                Err(error) => {
                    let message = describe_failure(&ReadError::Read(error.to_string()), &[]);
                    fail(deps, &run, ToolImportRunStatus::Importing, &message, None).await
                }
            }
        }
        Ok(_) => Ok(ExecuteOutcome::Nothing),
        Err(error) => Err(error),
    };
    lock.release().await;
    outcome
}

/// Fails `run` with `message` (`fail`), if it is still `status`.
async fn fail(
    deps: &ExecuteDeps,
    run: &RunRow,
    status: ToolImportRunStatus,
    message: &str,
    report: Option<Value>,
) -> Result<ExecuteOutcome, DbError> {
    let now = now_of(deps);
    let clean_msg = message.replace('\0', "");
    sqlx::query(
        r#"UPDATE "ToolImportRun" SET "status" = 'Failed', "error" = $3, "snapshot" = NULL, "apiKey" = NULL,
               "progress" = NULL, "report" = COALESCE($4, "report"), "completedAt" = $5, "updatedAt" = $5,
               "version" = "version" + 1
          WHERE "_id" = $1 AND "status" = $2"#,
    )
    .bind(uuid_of(&run.id)?)
    .bind(status.as_str())
    .bind(&clean_msg)
    .bind(report)
    .bind(now)
    .execute(&deps.pool)
    .await
    .map_err(|error| database_error(&error))?;
    Ok(ExecuteOutcome::Failed(clean_msg))
}

struct ReadProgressWriter {
    pool: PgPool,
    run_id: Uuid,
}

#[async_trait]
impl ReadProgress for ReadProgressWriter {
    async fn reading(&self, kind: ToolImportResourceKind) {
        let _ = sqlx::query(
            r#"UPDATE "ToolImportRun" SET "progress" = $2, "updatedAt" = now()
              WHERE "_id" = $1 AND "status" = 'Reading'"#,
        )
        .bind(self.run_id)
        .bind(json!({ "done": 0, "total": 0, "kind": kind.as_str() }))
        .execute(&self.pool)
        .await;
    }
}

async fn read_run(deps: &ExecuteDeps, run: &RunRow) -> Result<ExecuteOutcome, DbError> {
    let Some(source) = ToolImportSource::parse(&run.source) else {
        return fail(
            deps,
            run,
            ToolImportRunStatus::Reading,
            "Choose a tool to import from.",
            None,
        )
        .await;
    };
    let decrypted = run.api_key.as_deref().and_then(|stored| {
        ou_crypto::decrypt_with_rotation(
            stored,
            &deps.settings.encryption_secret,
            deps.settings.previous_encryption_secret.as_deref(),
        )
        .ok()
    });
    let Some(credentials) = decode_credentials(source, decrypted.as_deref()) else {
        return fail(
            deps,
            run,
            ToolImportRunStatus::Reading,
            KEY_GONE_MESSAGE,
            None,
        )
        .await;
    };
    let secrets = secrets_of(Some(&credentials));
    // A tool whose address the person gives is read at that host only, through
    // the egress guard (`createToolImportAddressTransport`).
    let definition = definition(source);
    let transport: Arc<dyn ToolImportTransport> = if definition.is_address_given() {
        let Some(address) = read_api_url(credentials.api_url.as_deref()) else {
            let message = format!(
                "The {} API URL is no longer here. Read the tool again.",
                definition.title
            );
            return fail(deps, run, ToolImportRunStatus::Reading, &message, None).await;
        };
        if deps.guards_given_addresses {
            let blocks_private = deps.settings.blocks_private_addresses;
            Arc::new(AddressTransport::new(
                vec![address.hostname],
                definition.title,
                !blocks_private,
                blocks_private,
            ))
        } else {
            Arc::clone(&deps.transport)
        }
    } else {
        Arc::clone(&deps.transport)
    };
    let read_settings = ReadSettings {
        source,
        credentials,
        region: run.region.clone().unwrap_or_default(),
    };
    // The subscribers earlier imports brought over are read past, so a page
    // with more of them than one read collects comes over one import after
    // another.
    let imported_subscriber_ids = if definition
        .kinds
        .contains(&ToolImportResourceKind::StatusPageSubscriber)
    {
        match read_imported_subscriber_ids(&deps.pool, &run.project_id, source).await {
            Ok(ids) => Some(Arc::new(ids)),
            Err(error) => {
                let message = describe_failure(&ReadError::Read(error.to_string()), &secrets);
                return fail(deps, run, ToolImportRunStatus::Reading, &message, None).await;
            }
        }
    } else {
        None
    };
    let context = ReadContext {
        transport,
        pacer: Arc::clone(&deps.pacer),
        max_requests: TOOL_IMPORT_MAX_REQUESTS,
        deadline_at_ms: deps.pacer.now_ms() + TOOL_IMPORT_READ_TIMEOUT_MS,
        request_timeout_ms: 0,
        progress: Some(Arc::new(ReadProgressWriter {
            pool: deps.pool.clone(),
            run_id: uuid_of(&run.id)?,
        })),
        imported_subscriber_ids,
    };
    match adapters::read(&read_settings, &context).await {
        Ok(snapshot) => {
            let now = now_of(deps);
            let save_result = sqlx::query(
                r#"UPDATE "ToolImportRun" SET "status" = 'ReadyToReview', "snapshot" = $2, "accountName" = $3,
                       "apiKey" = NULL, "progress" = NULL, "error" = NULL, "updatedAt" = $4,
                       "version" = "version" + 1
                  WHERE "_id" = $1 AND "status" = 'Reading'"#,
            )
            .bind(uuid_of(&run.id)?)
            .bind(clean_snapshot_json(&snapshot))
            .bind(clean_account_name(&snapshot))
            .bind(now)
            .execute(&deps.pool)
            .await;
            match save_result {
                Ok(updated) => {
                    if updated.rows_affected() == 0 {
                        return Ok(ExecuteOutcome::Stopped);
                    }
                    Ok(ExecuteOutcome::Read)
                }
                Err(error) => {
                    let message = describe_failure(&ReadError::Read(error.to_string()), &secrets);
                    fail(deps, run, ToolImportRunStatus::Reading, &message, None).await
                }
            }
        }
        Err(error) => {
            let message = describe_failure(&error, &secrets);
            fail(deps, run, ToolImportRunStatus::Reading, &message, None).await
        }
    }
}

/// `describeFailure`: the person's words for a failed read, no secret in them.
fn describe_failure(error: &ReadError, secrets: &[String]) -> String {
    let message = clean_message(error.message(), secrets);
    if message.is_empty() {
        "Something went wrong.".to_string()
    } else {
        message
    }
}

/// The person who started a run, as the server knows them in its project
/// now (`getMemberProps`), or none when they are no longer a member.
pub async fn member_props(
    pool: &PgPool,
    settings: &RunSettings,
    project_id: &str,
    user_id: &str,
) -> Result<Option<InteractionProps>, DbError> {
    let resolver = PgAuthResolver::with_signing_key(
        pool.clone(),
        PgAuthSettings {
            encryption_secret: Some(settings.encryption_secret.clone()),
            previous_encryption_secret: settings.previous_encryption_secret.clone(),
            billing_enabled: settings.billing_enabled,
            subscription_plans: settings.subscription_plans.clone(),
            ..PgAuthSettings::default()
        },
        String::new(),
    );
    let Some(tenant) = resolver
        .get_user_tenant_permissions(user_id, project_id)
        .await?
    else {
        return Ok(None);
    };
    let mut props = InteractionProps::for_user(user_id, Some(project_id));
    props
        .user_tenant_access_permission
        .insert(project_id.trim().to_ascii_lowercase(), tenant);
    props.user_team_ids = resolver.get_user_team_ids(user_id, project_id).await?;
    props.user_global_access_permission =
        Some(resolver.get_user_global_permissions(user_id).await?);
    if let Some(plan) = resolver.get_current_plan(project_id).await? {
        props.current_plan = Some(plan.plan);
        props.is_subscription_unpaid = plan.is_subscription_unpaid;
    }
    Ok(Some(props))
}

struct ImportProgressWriter {
    pool: PgPool,
    run_id: Uuid,
}

#[async_trait]
impl ApplyProgress for ImportProgressWriter {
    async fn progress(&self, done: u64, total: u64, kind: Option<ToolImportResourceKind>) -> bool {
        let mut progress = json!({ "done": done, "total": total });
        if let (Some(kind), Value::Object(map)) = (kind, &mut progress) {
            map.insert("kind".into(), json!(kind.as_str()));
        }
        // A run cancelled or failed by the sweep is no longer importing: the
        // write reaches nothing, and the import stops.
        match sqlx::query(
            r#"UPDATE "ToolImportRun" SET "progress" = $2, "updatedAt" = now()
              WHERE "_id" = $1 AND "status" = 'Importing'"#,
        )
        .bind(self.run_id)
        .bind(progress)
        .execute(&self.pool)
        .await
        {
            Ok(result) => result.rows_affected() > 0,
            Err(_) => true,
        }
    }
}

async fn import_run(deps: &ExecuteDeps, run: &RunRow) -> Result<ExecuteOutcome, DbError> {
    let Some(snapshot) = run.snapshot.as_ref().and_then(ToolImportSnapshot::read) else {
        return fail(
            deps,
            run,
            ToolImportRunStatus::Importing,
            SNAPSHOT_GONE_MESSAGE,
            None,
        )
        .await;
    };
    let Some(user_id) = run.created_by_user_id.clone() else {
        return fail(
            deps,
            run,
            ToolImportRunStatus::Importing,
            NO_LONGER_MEMBER_MESSAGE,
            None,
        )
        .await;
    };
    let Some(props) = member_props(&deps.pool, &deps.settings, &run.project_id, &user_id).await?
    else {
        return fail(
            deps,
            run,
            ToolImportRunStatus::Importing,
            NO_LONGER_MEMBER_MESSAGE,
            None,
        )
        .await;
    };
    let selection = run
        .selection
        .as_ref()
        .and_then(|selection| read_selection(selection).ok())
        .unwrap_or(super::types::ToolImportSelection {
            selected_keys: Vec::new(),
            invite_team_id: None,
            subscribers_consent: None,
        });
    let rbac = RbacEngine::new().with_billing_enabled(deps.settings.billing_enabled);
    let state = read_state(&deps.pool, &run.project_id, snapshot.source).await?;
    let access = read_access(
        &deps.pool,
        &rbac,
        &deps.settings,
        &run.project_id,
        snapshot.source,
        &props,
    )
    .await?;
    let plan: ToolImportPlan = build_plan(&snapshot, &state, &access);
    let invite_team_id = selection
        .invite_team_id
        .clone()
        .filter(|id| plan.invite_teams.iter().any(|team| &team.id == id));
    let progress = ImportProgressWriter {
        pool: deps.pool.clone(),
        run_id: uuid_of(&run.id)?,
    };
    let result = applier::apply(ApplyInput {
        service: &deps.service,
        pool: &deps.pool,
        props,
        project_id: run.project_id.clone(),
        run_id: run.id.clone(),
        source: snapshot.source,
        snapshot: &snapshot,
        plan: &plan,
        selected_keys: selection
            .selected_keys
            .iter()
            .cloned()
            .collect::<HashSet<String>>(),
        invite_team_id,
        is_limited_to_one_level_per_policy: access.is_limited_to_one_level_per_policy,
        subscribers_consent: selection.subscribers_consent == Some(true),
        can_let_subscribers_choose_resources: access.subscriber_choice_refusal.is_none(),
        can_create_status_page_groups: access.status_page_group_refusal.is_none(),
        now: now_of(deps),
        progress: Some(&progress),
    })
    .await;
    match result {
        Ok(report) => {
            let now = now_of(deps);
            let updated = sqlx::query(
                r#"UPDATE "ToolImportRun" SET "status" = 'Completed', "report" = $2, "snapshot" = NULL,
                       "progress" = NULL, "completedAt" = $3, "updatedAt" = $3, "version" = "version" + 1
                  WHERE "_id" = $1 AND "status" = 'Importing'"#,
            )
            .bind(uuid_of(&run.id)?)
            .bind(serde_json::to_value(&report).unwrap_or(Value::Null))
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(|error| database_error(&error))?;
            if updated.rows_affected() == 0 {
                return Ok(ExecuteOutcome::Stopped);
            }
            Ok(ExecuteOutcome::Imported)
        }
        Err(ApplyStop::Stopped) => Ok(ExecuteOutcome::Stopped),
        Err(ApplyStop::Failed(message)) => {
            let message = applier::to_error_message(&message);
            fail(deps, run, ToolImportRunStatus::Importing, &message, None).await
        }
    }
}

/// What a sweep did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SweepSummary {
    /// Runs failed because nothing was heard from them.
    pub failed: u64,
    /// Previews expired.
    pub expired: u64,
}

/// `sweep`: fails a read or an import nothing was heard from for 90
/// minutes (clearing what was read and the key), and expires previews left
/// for more than a day.
pub async fn sweep(pool: &PgPool, now: DateTime<Utc>) -> Result<SweepSummary, DbError> {
    let stale_before = now - Duration::milliseconds(TOOL_IMPORT_STALE_AFTER_MS);
    let failed = sqlx::query(
        r#"UPDATE "ToolImportRun"
              SET "error" = CASE WHEN "status" = 'Reading' THEN $2 ELSE $3 END,
                  "status" = 'Failed', "snapshot" = NULL, "apiKey" = NULL, "progress" = NULL,
                  "completedAt" = $4, "updatedAt" = $4, "version" = "version" + 1
            WHERE "status" IN ('Reading', 'Importing') AND "updatedAt" < $1 AND "deletedAt" IS NULL"#,
    )
    .bind(stale_before)
    .bind(READ_STALE_MESSAGE)
    .bind(IMPORT_STALE_MESSAGE)
    .bind(now)
    .execute(pool)
    .await
    .map_err(|error| database_error(&error))?
    .rows_affected();
    let expired = sqlx::query(
        r#"UPDATE "ToolImportRun"
              SET "status" = 'Expired', "snapshot" = NULL, "apiKey" = NULL, "completedAt" = $2,
                  "updatedAt" = $2, "version" = "version" + 1
            WHERE "status" = 'ReadyToReview' AND "updatedAt" < $1 AND "deletedAt" IS NULL"#,
    )
    .bind(now - Duration::milliseconds(TOOL_IMPORT_REVIEW_EXPIRES_AFTER_MS))
    .bind(now)
    .execute(pool)
    .await
    .map_err(|error| database_error(&error))?
    .rows_affected();
    Ok(SweepSummary { failed, expired })
}

/// The run a job names (`{ runId }`).
pub fn run_id_of(payload: &Value) -> Option<String> {
    let data = payload.get("data").unwrap_or(payload);
    data.get("runId")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .filter(|id| Uuid::parse_str(id).is_ok())
}

#[cfg(test)]
mod tests {
    //! What a read is given, checked as `ToolImportRunExecutor.test.ts` checks
    //! `validateReadRequest`. The runs themselves are tested against PostgreSQL
    //! in `ou-app`.

    use super::*;
    use crate::state::blocks_private_addresses_from_env;
    use crate::tool_import::adapters::fixture_api::{
        context as fixture_context, json as ok_json, FixtureApi,
    };
    use crate::tool_import::types::item_key;
    use ou_config::EnvSource;
    use ou_db_pg::hooks::PgHookRegistry;
    use ou_db_pg::props::{PlanType, UserPermission, UserTenantAccessPermission};
    use ou_db_pg::{PgServiceConfig, SqlxPgExecutor};
    use ou_model_hooks::{register_model_hooks, ModelHookDeps};

    type TestResult = Result<(), Box<dyn std::error::Error>>;
    type LiveResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

    /// The settings of a server that keeps off private networks, as OneUptime
    /// Cloud does, or of one that may reach its own.
    fn settings(blocks_private_addresses: bool) -> RunSettings {
        RunSettings {
            blocks_private_addresses,
            ..RunSettings::default()
        }
    }

    /// The words `body` is refused with.
    fn refusal(body: &Value, settings: &RunSettings) -> Result<String, Box<dyn std::error::Error>> {
        match read_request(body, settings) {
            Err(DbError::BadData(message)) => Ok(message),
            Err(other) => Err(format!("{body}: refused as {other}, not as bad data").into()),
            Ok(_) => Err(format!("{body}: not refused").into()),
        }
    }

    #[test]
    fn pagerduty_takes_a_key_and_one_of_its_two_regions() -> TestResult {
        let (source, region, credentials) = read_request(
            &json!({ "source": "PagerDuty", "region": "EU", "apiKey": " pd-key " }),
            &settings(true),
        )?;
        assert_eq!(source, ToolImportSource::PagerDuty);
        assert_eq!(region.as_deref(), Some("EU"));
        assert_eq!(credentials.api_key, "pd-key");
        assert_eq!(
            refusal(
                &json!({ "source": "PagerDuty", "region": "APAC", "apiKey": "pd-key" }),
                &settings(true)
            )?,
            "Choose one of PagerDuty's regions."
        );
        Ok(())
    }

    #[test]
    fn splunk_on_call_takes_its_api_id_with_the_key_each_on_its_own() -> TestResult {
        let (_, region, credentials) = read_request(
            &json!({ "source": "SplunkOnCall", "region": "", "apiKeyId": " 4ef1a9c2 ", "apiKey": "vo-key" }),
            &settings(true),
        )?;
        assert_eq!(region, None);
        assert_eq!(credentials.api_key_id.as_deref(), Some("4ef1a9c2"));
        assert_eq!(credentials.api_key, "vo-key");
        let no_id = "Paste your Splunk On-Call API ID.";
        for (id, message) in [
            (Value::Null, no_id),
            (json!("   "), no_id),
            (
                json!("two words"),
                "That does not look like your Splunk On-Call API ID. Paste the ID on its own.",
            ),
        ] {
            let body = json!({ "source": "SplunkOnCall", "apiKeyId": id, "apiKey": "vo-key" });
            assert_eq!(refusal(&body, &settings(true))?, message, "{body}");
        }
        Ok(())
    }

    #[test]
    fn grafana_oncall_takes_the_address_of_its_api_cleaned_and_over_https_on_oneuptime_cloud(
    ) -> TestResult {
        let address = "https://oncall-prod-us-central-0.grafana.net/oncall";
        let (_, region, credentials) = read_request(
            &json!({ "source": "GrafanaOnCall", "apiUrl": format!("{address}/api/v1/"), "apiKey": "token" }),
            &settings(true),
        )?;
        assert_eq!(region, None);
        assert_eq!(credentials.api_url.as_deref(), Some(address));
        assert_eq!(credentials.api_key, "token");
        let no_address = "Paste your Grafana OnCall API URL.";
        let not_an_address = "That does not look like your Grafana OnCall API URL. Copy it from Grafana OnCall's settings.";
        for (api_url, message) in [
            (Value::Null, no_address),
            (json!(""), no_address),
            (json!("oncall.example.com"), not_an_address),
            (
                json!("https://user:pass@oncall.example.com"),
                not_an_address,
            ),
            (
                json!("http://oncall.example.com"),
                "The Grafana OnCall API URL must start with https://.",
            ),
        ] {
            let body = json!({ "source": "GrafanaOnCall", "apiUrl": api_url, "apiKey": "token" });
            assert_eq!(refusal(&body, &settings(true))?, message, "{body}");
        }
        Ok(())
    }

    #[test]
    fn a_self_hosted_oneuptime_reads_its_own_network_over_plain_http_unless_its_operator_said_not_to(
    ) -> TestResult {
        let body = json!({ "source": "GrafanaOnCall", "apiUrl": "http://oncall-engine:8080", "apiKey": "token" });
        let nothing_said = EnvSource::new();
        let kept_off = EnvSource::from_pairs([("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "true")]);

        assert!(!blocks_private_addresses_from_env(&nothing_said, false));
        let (_, _, credentials) = read_request(&body, &settings(false))?;
        assert_eq!(
            credentials.api_url.as_deref(),
            Some("http://oncall-engine:8080")
        );

        // The operator's switch, and OneUptime Cloud whatever the switch says.
        assert!(blocks_private_addresses_from_env(&kept_off, false));
        assert!(blocks_private_addresses_from_env(&nothing_said, true));
        assert_eq!(
            refusal(&body, &settings(true))?,
            "The Grafana OnCall API URL must start with https://."
        );
        Ok(())
    }

    #[test]
    fn a_tool_that_needs_no_id_or_address_ignores_one_sent_anyway() -> TestResult {
        let (_, region, credentials) = read_request(
            &json!({
                "source": "OpsGenie", "region": "US", "apiKey": "og-key",
                "apiKeyId": "ignored", "apiUrl": "https://elsewhere.example"
            }),
            &settings(true),
        )?;
        assert_eq!(region.as_deref(), Some("US"));
        assert_eq!(
            credentials,
            ToolImportCredentials {
                api_key: "og-key".to_string(),
                ..ToolImportCredentials::default()
            }
        );
        Ok(())
    }

    #[test]
    fn unit_check_read_upload_permissions_and_helpers_cover_validation_paths() -> TestResult {
        let s = settings(true);
        assert!(format!("{s:?}").contains("RunSettings"));
        check_read_request(
            &json!({ "source": "PagerDuty", "region": "US", "apiKey": "pd-key" }),
            &s,
        )?;
        assert!(check_read_request(&json!({ "source": "Unknown" }), &s).is_err());
        assert!(check_read_request(&json!({ "source": "UptimeKuma", "apiKey": "k" }), &s).is_err());
        assert!(check_read_request(
            &json!({ "source": "PagerDuty", "region": "US", "apiKey": "" }),
            &s
        )
        .is_err());
        assert!(check_read_request(
            &json!({ "source": "PagerDuty", "region": "US", "apiKey": "has space" }),
            &s
        )
        .is_err());

        let now = Utc::now();
        // read_upload validation + success with valid Uptime Kuma metrics export
        assert!(read_upload(&json!({ "source": "PagerDuty" }), now).is_err());
        assert!(read_upload(&json!({ "source": "UptimeKuma", "content": "   " }), now).is_err());
        let valid_kuma = "monitor_status{monitor_name=\"Web\",monitor_type=\"http\",monitor_url=\"https://kuma.example.com\"} 1\n";
        let (src, snap) = read_upload(
            &json!({ "source": "UptimeKuma", "fileName": "metrics.txt", "content": valid_kuma }),
            now,
        )?;
        assert_eq!(src, ToolImportSource::UptimeKuma);
        assert_eq!(snap.monitors.len(), 1);

        // assert_can_import_anything
        assert!(assert_can_import_anything(ToolImportSource::PagerDuty, |_| true).is_ok());
        assert!(assert_can_import_anything(ToolImportSource::PagerDuty, |_| false).is_err());

        // run_id_of + describe_failure
        let id = Uuid::new_v4();
        assert_eq!(
            run_id_of(&json!({ "data": { "runId": id.to_string() } })).as_deref(),
            Some(id.to_string().as_str())
        );
        assert_eq!(
            run_id_of(&json!({ "runId": id.to_string() })).as_deref(),
            Some(id.to_string().as_str())
        );
        assert_eq!(run_id_of(&json!({ "runId": "not-a-uuid" })), None);
        assert_eq!(
            describe_failure(&ReadError::Read(String::new()), &[]),
            "Something went wrong."
        );
        assert_eq!(
            describe_failure(
                &ReadError::Read("leaked secret-key-123".into()),
                &["secret-key-123".into()]
            ),
            "leaked [REDACTED]"
        );
        Ok(())
    }

    #[tokio::test]
    async fn live_pg_runs_lifecycle_read_upload_import_cancel_and_sweep() -> LiveResult {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(
            &mut hooks,
            &ModelHookDeps::default().with_postgres(pool.clone()),
        )?;
        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        ));

        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let other_user_id = Uuid::new_v4();
        let team_id = Uuid::new_v4();
        let now = Utc::now();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
               VALUES ($1, 1, 'Runs Co', $2)"#,
        )
        .bind(project_id)
        .bind(format!("runs-{}", project_id.simple()))
        .execute(&pool)
        .await?;
        for (uid, name, email) in [
            (user_id, "Alice", "alice@runs.test"),
            (other_user_id, "Bob", "bob@runs.test"),
        ] {
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
                   VALUES ($1, 1, $2, $3, $4)"#,
            )
            .bind(uid)
            .bind(name)
            .bind(email)
            .bind(format!("u-{}", uid.simple()))
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
               VALUES ($1, 1, $2, 'Owners', 'owners')"#,
        )
        .bind(team_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2, $3, $4, TRUE)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .bind(user_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "TeamPermission" ("_id", "version", "projectId", "teamId", "permission", "isBlockPermission", "scope")
               VALUES ($1, 1, $2, $3, 'ProjectOwner', FALSE, 'All')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(team_id)
        .execute(&pool)
        .await?;

        let run_settings = RunSettings {
            encryption_secret: "tool-import-runs-test-secret".into(),
            billing_enabled: false,
            blocks_private_addresses: false,
            ..RunSettings::default()
        };
        let proj_str = project_id.to_string();
        let user_str = user_id.to_string();
        let other_str = other_user_id.to_string();

        // 1. start_read + active-run rejection + execute_run (read phase via FixtureApi!)
        let api = Arc::new(FixtureApi::new());
        api.route(
            "/users",
            vec![ok_json(json!({ "users": [], "more": false }))],
        )
        .route(
            "/teams",
            vec![ok_json(json!({
                "teams": [{ "id": "T1", "name": "Imported SRE", "description": "Oncall" }],
                "more": false
            }))],
        )
        .route(
            "/schedules",
            vec![ok_json(json!({ "schedules": [], "more": false }))],
        )
        .route("/v3/schedules", vec![ok_json(json!({ "schedules": [] }))])
        .route(
            "/escalation_policies",
            vec![ok_json(json!({ "escalation_policies": [], "more": false }))],
        )
        .route(
            "/services",
            vec![ok_json(json!({ "services": [], "more": false }))],
        );

        let (fixture_ctx, _) = fixture_context(&api, now.timestamp_millis());
        let deps = ExecuteDeps {
            pool: pool.clone(),
            service: Arc::clone(&service),
            settings: run_settings.clone(),
            transport: fixture_ctx.transport,
            guards_given_addresses: false,
            pacer: fixture_ctx.pacer,
        };
        assert!(format!("{deps:?}").contains("ExecuteDeps"));

        let run_id = start_read(
            &pool,
            &run_settings,
            &proj_str,
            &user_str,
            &json!({ "source": "PagerDuty", "region": "US", "apiKey": "pd-live-key" }),
            now,
        )
        .await?;
        // Second active read in the same project is refused while the first is Reading.
        assert!(start_read(
            &pool,
            &run_settings,
            &proj_str,
            &user_str,
            &json!({ "source": "PagerDuty", "region": "US", "apiKey": "pd-live-key" }),
            now,
        )
        .await
        .is_err());

        let outcome = execute_run(&deps, &run_id).await?;
        assert_eq!(outcome, ExecuteOutcome::Read);

        // 2. list_runs + get_run (returns ReadyToReview + plan!)
        let listed = list_runs(&pool, &proj_str, &user_str, true, now).await?;
        assert_eq!(listed["runs"].as_array().map(Vec::len), Some(1));
        assert_eq!(listed["runs"][0]["createdByUserName"], json!("Alice"));
        let listed_other = list_runs(&pool, &proj_str, &other_str, false, now).await?;
        assert_eq!(listed_other["runs"].as_array().map(Vec::len), Some(0));

        let rbac = RbacEngine::new();
        let mut props = InteractionProps::for_user(user_str.clone(), Some(proj_str.clone()));
        props.current_plan = Some(PlanType::Enterprise);
        props.user_tenant_access_permission.insert(
            proj_str.clone(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        assert!(get_run(
            &pool,
            &rbac,
            &run_settings,
            &props,
            &proj_str,
            &user_str,
            true,
            "bad-id",
            now
        )
        .await
        .is_err());
        let preview = get_run(
            &pool,
            &rbac,
            &run_settings,
            &props,
            &proj_str,
            &user_str,
            true,
            &run_id,
            now,
        )
        .await?;
        assert_eq!(preview["run"]["status"], json!("ReadyToReview"));
        assert!(preview["plan"].is_object());

        // 3. start_import errors (nothing ticked) + valid start_import + execute_run (import phase!)
        assert!(start_import(
            &pool,
            &proj_str,
            &user_str,
            &run_id,
            &json!({ "selectedKeys": [] }),
            now,
        )
        .await
        .is_err());
        start_import(
            &pool,
            &proj_str,
            &user_str,
            &run_id,
            &json!({ "selectedKeys": [item_key(ToolImportResourceKind::Team, "T1")] }),
            now,
        )
        .await?;
        // Cannot start_import twice (not waiting)
        assert!(start_import(
            &pool,
            &proj_str,
            &user_str,
            &run_id,
            &json!({ "selectedKeys": [item_key(ToolImportResourceKind::Team, "T1")] }),
            now,
        )
        .await
        .is_err());

        let import_outcome = execute_run(&deps, &run_id).await?;
        assert_eq!(import_outcome, ExecuteOutcome::Imported);
        // Running again on Completed run returns Nothing; cancel on Completed returns error.
        assert_eq!(execute_run(&deps, &run_id).await?, ExecuteOutcome::Nothing);
        assert!(cancel(&pool, &proj_str, &user_str, &run_id, now)
            .await
            .is_err());

        let completed_view = get_run(
            &pool,
            &rbac,
            &run_settings,
            &props,
            &proj_str,
            &user_str,
            true,
            &run_id,
            now,
        )
        .await?;
        assert_eq!(completed_view["run"]["status"], json!("Completed"));
        assert!(completed_view["report"].is_object());

        // 4. keep_upload + cancel + expired preview + stale run admission + sweep
        let snap = ToolImportSnapshot::empty(ToolImportSource::UptimeKuma, now.to_rfc3339());
        let upload_run_1 = keep_upload(
            &pool,
            &proj_str,
            &user_str,
            ToolImportSource::UptimeKuma,
            &snap,
            now,
        )
        .await?;
        // A second keep_upload discards the previous preview of the same user.
        let upload_run_2 = keep_upload(
            &pool,
            &proj_str,
            &user_str,
            ToolImportSource::UptimeKuma,
            &snap,
            now,
        )
        .await?;
        let discarded = find_run(&pool, &proj_str, &upload_run_1)
            .await?
            .ok_or("upload_run_1")?;
        assert_eq!(discarded.status, "Cancelled");
        // Cancel upload_run_2
        cancel(&pool, &proj_str, &user_str, &upload_run_2, now).await?;

        // Expired preview fails start_import and marks Expired
        let old_time = now - Duration::milliseconds(TOOL_IMPORT_REVIEW_EXPIRES_AFTER_MS + 60_000);
        let expired_run = keep_upload(
            &pool,
            &proj_str,
            &user_str,
            ToolImportSource::UptimeKuma,
            &snap,
            old_time,
        )
        .await?;
        assert!(start_import(
            &pool,
            &proj_str,
            &user_str,
            &expired_run,
            &json!({ "selectedKeys": ["Monitor:m1"] }),
            now,
        )
        .await
        .is_err());
        assert_eq!(
            find_run(&pool, &proj_str, &expired_run)
                .await?
                .ok_or("expired")?
                .status,
            "Expired"
        );

        // Edge failures in execute_run: missing apiKey on Reading, missing snapshot on Importing, non-member on Importing
        let bad_read_id = Uuid::new_v4();
        let bad_imp_snap_id = Uuid::new_v4();
        let bad_imp_member_id = Uuid::new_v4();
        let stale_read_id = Uuid::new_v4();
        let stale_preview_id = Uuid::new_v4();
        let stale_time = now - Duration::milliseconds(TOOL_IMPORT_STALE_AFTER_MS + 60_000);
        for (rid, src, st, snap_v, uid, ts) in [
            (
                bad_read_id,
                "PagerDuty",
                "Reading",
                Value::Null,
                user_id,
                now,
            ),
            (
                bad_imp_snap_id,
                "PagerDuty",
                "Importing",
                Value::Null,
                user_id,
                now,
            ),
            (
                bad_imp_member_id,
                "PagerDuty",
                "Importing",
                serde_json::to_value(&snap)?,
                other_user_id,
                now,
            ),
            (
                stale_read_id,
                "PagerDuty",
                "Reading",
                Value::Null,
                user_id,
                stale_time,
            ),
            (
                stale_preview_id,
                "UptimeKuma",
                "ReadyToReview",
                serde_json::to_value(&snap)?,
                user_id,
                old_time,
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "ToolImportRun"
                       ("_id", "createdAt", "updatedAt", "version", "projectId", "source", "status",
                        "snapshot", "createdByUserId", "createdByActorType")
                   VALUES ($1, $6, $6, 1, $2, $3, $4, $5, $7, 'System')"#,
            )
            .bind(rid)
            .bind(project_id)
            .bind(src)
            .bind(st)
            .bind(if snap_v.is_null() { None } else { Some(snap_v) })
            .bind(ts)
            .bind(uid)
            .execute(&pool)
            .await?;
        }
        assert!(matches!(
            execute_run(&deps, &bad_read_id.to_string()).await?,
            ExecuteOutcome::Failed(m) if m == KEY_GONE_MESSAGE
        ));
        assert!(matches!(
            execute_run(&deps, &bad_imp_snap_id.to_string()).await?,
            ExecuteOutcome::Failed(m) if m == SNAPSHOT_GONE_MESSAGE
        ));
        assert!(matches!(
            execute_run(&deps, &bad_imp_member_id.to_string()).await?,
            ExecuteOutcome::Failed(m) if m == NO_LONGER_MEMBER_MESSAGE
        ));
        // Sweep fails stale_read_id and expires stale_preview_id!
        let summary = sweep(&pool, now).await?;
        assert_eq!(
            summary,
            SweepSummary {
                failed: 1,
                expired: 1
            }
        );

        // Stale active run auto-failed during admission of a new run
        let stale_imp_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ToolImportRun"
                   ("_id", "createdAt", "updatedAt", "version", "projectId", "source", "status",
                    "createdByUserId", "createdByActorType")
               VALUES ($1, $3, $3, 1, $2, 'PagerDuty', 'Importing', $4, 'System')"#,
        )
        .bind(stale_imp_id)
        .bind(project_id)
        .bind(stale_time)
        .bind(user_id)
        .execute(&pool)
        .await?;
        let admitted = keep_upload(
            &pool,
            &proj_str,
            &user_str,
            ToolImportSource::UptimeKuma,
            &snap,
            now,
        )
        .await?;
        assert!(!admitted.is_empty());
        assert_eq!(
            find_run(&pool, &proj_str, &stale_imp_id.to_string())
                .await?
                .ok_or("stale_imp")?
                .status,
            "Failed"
        );

        // `fail_unqueued` marks an unqueued run Failed, wipes apiKey/progress, and returns BadData.
        let unqueued_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "ToolImportRun"
                   ("_id", "createdAt", "updatedAt", "version", "projectId", "source", "status",
                    "apiKey", "progress", "createdByUserId", "createdByActorType")
               VALUES ($1, $3, $3, 1, $2, 'PagerDuty', 'Reading', 'enc-key', '{"step":"read"}'::jsonb, $4, 'System')"#,
        )
        .bind(unqueued_id)
        .bind(project_id)
        .bind(now)
        .bind(user_id)
        .execute(&pool)
        .await?;
        let err = fail_unqueued(&pool, &unqueued_id.to_string(), now).await;
        assert!(matches!(err, DbError::BadData(ref msg) if msg == NOT_QUEUED_MESSAGE));
        let row: (String, Option<String>, Option<String>, Option<Value>) = sqlx::query_as(
            r#"SELECT "status", "error", "apiKey", "progress"
               FROM "ToolImportRun" WHERE "_id" = $1"#,
        )
        .bind(unqueued_id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(row.0, "Failed");
        assert_eq!(row.1.as_deref(), Some(NOT_QUEUED_MESSAGE));
        assert_eq!(row.2, None);
        assert_eq!(row.3, None);
        Ok(())
    }
}
