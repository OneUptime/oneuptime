//! What the Backups page asks of the server beyond reading its rows (Admin Dashboard > Settings >
//! Backups; Node's `ee/Server/Backup/API/BackupAPI.ts`). Master admins only, every route:
//!
//! - `POST /backup/test`: test a destination before it is saved ([`test_destination`]).
//! - `GET /backup/overview`: what the page's top says - the next backup, the databases' sizes,
//!   the tools, the license.
//! - `POST /backup/run-now`: queue a backup now.
//! - `POST /backup/restore-preview`: what a restore of a backup would replace.
//! - `POST /backup/restore`: queue a restore (typed confirmation, and each warning that needs it
//!   acknowledged).
//! - `POST /backup/cancel`: cancel a queued or running backup, restore or drill.
//! - `POST /backup/delete`: delete a backup (its files, then its row).
//! - `POST /backup/find`: find the backups at the destination.
//!
//! Testing a destination and making new backups need a license that includes backups. Restoring,
//! deleting, finding and reading never do: a lapsed license never stands between an installation
//! and its own data.

use crate::audit_export::merge_secret_overrides;
use crate::backup_catalog::sync_catalog;
use crate::backup_destination::BackupDestination;
use crate::backup_engine::{said, BACKUP_LICENSE_REQUIRED_MESSAGE};
use crate::backup_postgres::PostgresServerInfo;
use crate::backup_recorder::{iso, RunStop, RESTORE_STEPS_PAST_THE_LIVE_DATA};
use crate::backup_runner::{fields, sentence, BackupRunner};
use crate::backup_store::BACKUP_CANCELLED_BEFORE_START_MESSAGE;
use crate::caller::{thrown, with_callers, Caller, EeAuth};
use crate::governance::license_required_response;
use crate::license::EnterpriseFeature;
use crate::pg_governance::{
    gov_db_error, require_admin_reauthentication, PgGovernanceApiState, PgGovernanceStore,
};
use crate::restore_preview::{
    issues_text, read_acknowledged_warnings, unacknowledged_warnings, RestorePreview,
};
use axum::extract::{Extension, Json, State};
use axum::http::StatusCode;
use axum::response::Response;
use axum::routing::{get, post};
use axum::Router;
use chrono::Utc;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_workers::queues::QueueName;
use serde::Serialize;
use serde_json::{json, Value};
use std::fmt;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// What a master admin types to restore.
pub const RESTORE_CONFIRMATION_WORD: &str = "restore";

/// Why a backup or a restore is not queued now.
pub const BACKUP_ALREADY_RUNNING_MESSAGE: &str =
    "A backup or a restore is already queued or running. Wait for it to finish.";

/// How long ClickHouse's test backup may take.
const CLICKHOUSE_TEST_TIMEOUT: Duration = Duration::from_secs(2 * 60);

type Api = State<Arc<PgGovernanceApiState>>;
type Answer = Result<Json<Value>, Response>;

/// The backup routes (`/backup/*`).
pub fn build_pg_backup_router(state: Arc<PgGovernanceApiState>, auth: EeAuth) -> Router {
    let router = Router::new()
        .route("/backup/overview", get(overview))
        .route("/backup/test", post(test))
        .route("/backup/run-now", post(run_now))
        .route("/backup/restore-preview", post(restore_preview))
        .route("/backup/restore", post(restore))
        .route("/backup/cancel", post(cancel))
        .route("/backup/delete", post(delete))
        .route("/backup/find", post(find))
        .with_state(state);
    with_callers(router, auth)
}

/// A refusal, as Node's `BadDataException` answered it.
fn refuse(message: impl fmt::Display) -> Response {
    thrown(StatusCode::BAD_REQUEST, &message.to_string())
}

fn read_id(value: &Value, label: &str) -> Result<Uuid, Response> {
    value
        .as_str()
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
        .ok_or_else(|| refuse(format!("A valid {label} is required.")))
}

/// The destination the settings name: refused while backups are not set up.
async fn destination_of(runner: &BackupRunner<'_>) -> Result<BackupDestination, Response> {
    runner
        .destination("backup")
        .await
        .map_err(|stop| match stop {
            RunStop::CouldNotRun(_) => {
                refuse("Backups are not set up yet. Choose a destination first.")
            }
            other => refuse(other),
        })
}

/// Starts the queued run soon: a worker's next tick of the backup job, within a minute, does it
/// anyway (`startSoon`).
async fn start_soon(store: &PgGovernanceStore) {
    let mut job = EnqueueJob::new(
        QueueName::Worker.as_str(),
        json!({
            "jobName": "Backup:RunBackups",
            "isScheduledRun": false,
            "dueAt": Utc::now().to_rfc3339(),
            "data": {},
        }),
    );
    job.idempotency_key = Some("Backup:RunBackups-queued-run".to_string());
    if let Err(err) = PgJobQueue::new(store.pool().clone()).enqueue(&job).await {
        tracing::warn!("Backups: could not start the run at once: {err}");
    }
}

async fn overview(State(state): Api, Extension(caller): Extension<Caller>) -> Answer {
    caller.master_admin_session().await?;
    let env = state.store.backup_env();
    let runner = BackupRunner::new(&state.store, &env);
    let settings = state.store.backup_settings().await.map_err(gov_db_error)?;
    // Whichever comes first: the schedule, or the retry of one a restart cut short.
    let next_backup_at = settings
        .iter()
        .flat_map(|settings| [settings.next_backup_at, settings.retry_backup_at])
        .flatten()
        .min();
    let now = Utc::now();
    let mut overview = json!({
        "isSetUp": false,
        "isActive": state.is_feature_active(EnterpriseFeature::Backups, now).await,
        "isAvailable": state.can_configure_feature(EnterpriseFeature::Backups, now).await,
        "nextBackupAt": next_backup_at.map(iso),
        "destinationFingerprint": null,
        "postgres": null,
        "clickhouse": null,
    });
    match runner.destination("backup").await {
        Ok(destination) => {
            overview["isSetUp"] = json!(true);
            overview["destinationFingerprint"] = json!(destination.fingerprint());
            overview["location"] = json!(destination
                .storage
                .display_location(destination.storage.folder_prefix()));
        }
        Err(RunStop::CouldNotRun(_)) => {}
        Err(err) => {
            overview["isSetUp"] = json!(true);
            overview["destinationError"] = json!(sentence(err));
        }
    }
    overview["postgres"] = postgres_overview(runner.postgres.server_info().await);
    let clickhouse = async {
        Ok::<Value, String>(json!({
            "version": runner.clickhouse.server_version().await?,
            "sizeInBytes": runner.clickhouse.size_in_bytes().await?,
            "database": runner.clickhouse.database(),
        }))
    };
    overview["clickhouse"] = clickhouse
        .await
        .unwrap_or_else(|err| json!({ "error": sentence(err) }));
    Ok(Json(overview))
}

/// What the overview says of PostgreSQL: the server, and whether a restore can make its database
/// there; or why it could not be read.
fn postgres_overview(info: Result<PostgresServerInfo, sqlx::Error>) -> Value {
    match info {
        Ok(info) => json!({
            "version": info.version,
            "sizeInBytes": info.size_in_bytes,
            "database": info.database,
            "canRestore": info.is_superuser || info.can_create_databases,
            "user": info.user,
        }),
        Err(err) => json!({ "error": sentence(err) }),
    }
}

async fn run_now(State(state): Api, Extension(caller): Extension<Caller>) -> Answer {
    let session = caller.master_admin_session().await?;
    if !state
        .can_configure_feature(EnterpriseFeature::Backups, Utc::now())
        .await
    {
        return Err(refuse(BACKUP_LICENSE_REQUIRED_MESSAGE));
    }
    let store = &state.store;
    let settings = store.backup_settings().await.map_err(gov_db_error)?;
    let Some(settings) = settings else {
        return Err(refuse(
            "Backups are not set up yet. Choose a destination first.",
        ));
    };
    if store.is_backup_run_active().await.map_err(gov_db_error)? {
        return Err(refuse(BACKUP_ALREADY_RUNNING_MESSAGE));
    }
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, "includesPostgres",
               "includesClickhouse", "createdByUserId")
           VALUES ($1, 1, 'backup', 'manual', 'queued', true, $2, $3)"#,
    )
    .bind(id)
    .bind(settings.includes_clickhouse)
    .bind(
        session
            .user_id()
            .and_then(|user| Uuid::parse_str(user).ok()),
    )
    .execute(store.pool())
    .await
    .map_err(gov_db_error)?;
    start_soon(store).await;
    Ok(Json(json!({ "backupRunId": id })))
}

/// What the restore a request names would replace.
async fn preview_of(runner: &BackupRunner<'_>, body: &Value) -> Result<RestorePreview, Response> {
    let destination = destination_of(runner).await?;
    let (id, kind, ..) = run_of(runner.store, body).await?;
    let backup = runner.backup_row(Some(id)).await.map_err(gov_db_error)?;
    let Some(backup) = backup.filter(|_| kind == "backup") else {
        return Err(refuse("Only a backup can be restored."));
    };
    Ok(runner
        .restore_preview(
            &backup,
            &destination,
            body["includesPostgres"] != json!(false),
            body["includesClickhouse"] == json!(true),
        )
        .await)
}

async fn restore_preview(
    State(state): Api,
    Extension(caller): Extension<Caller>,
    Json(body): Json<Value>,
) -> Answer {
    caller.master_admin_session().await?;
    let env = state.store.backup_env();
    let runner = BackupRunner::new(&state.store, &env);
    Ok(Json(preview_of(&runner, &body).await?.to_json()))
}

async fn restore(
    State(state): Api,
    Extension(caller): Extension<Caller>,
    Json(body): Json<Value>,
) -> Answer {
    let (user_id, session_id) = caller.master_admin_with_session().await?;
    let session = caller.session().await?;
    let confirmation = body["confirmation"].as_str().unwrap_or_default().trim();
    if !confirmation.eq_ignore_ascii_case(RESTORE_CONFIRMATION_WORD) {
        return Err(refuse(format!(
            "Type {RESTORE_CONFIRMATION_WORD} to confirm the restore."
        )));
    }
    let includes_postgres = body["includesPostgres"] != json!(false);
    let includes_clickhouse = body["includesClickhouse"] == json!(true);
    if !includes_postgres && !includes_clickhouse {
        return Err(refuse(
            "Choose what to restore: PostgreSQL, ClickHouse or both.",
        ));
    }
    require_admin_reauthentication(&state, &user_id, session_id.as_deref()).await?;
    let store = &state.store;
    if store.is_backup_run_active().await.map_err(gov_db_error)? {
        return Err(refuse(BACKUP_ALREADY_RUNNING_MESSAGE));
    }
    let env = store.backup_env();
    let runner = BackupRunner::new(store, &env);
    let preview = preview_of(&runner, &body).await?;
    if !preview.problems.is_empty() {
        return Err(refuse(issues_text(&preview.problems)));
    }
    // A backup made with another ENCRYPTION_SECRET, only once said so (#12874).
    let acknowledged = read_acknowledged_warnings(&body["acknowledgedWarnings"]);
    let unacknowledged = unacknowledged_warnings(&preview.warnings, &acknowledged);
    if !unacknowledged.is_empty() {
        return Err(refuse(format!(
            "{} Acknowledge it to restore this backup.",
            issues_text(&unacknowledged)
        )));
    }
    let mut runner_state =
        fields(json!({ "takeBackupFirst": body["takeBackupFirst"] != json!(false) }));
    if !acknowledged.is_empty() {
        runner_state.insert("acknowledgedWarnings".to_string(), json!(acknowledged));
    }
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, "includesPostgres",
               "includesClickhouse", "restoredBackupRunId", "runnerState", "createdByUserId")
           VALUES ($1, 1, 'restore', 'manual', 'queued', $2, $3, $4::uuid, $5, $6)"#,
    )
    .bind(id)
    .bind(includes_postgres)
    .bind(includes_clickhouse)
    .bind(preview.backup["id"].as_str())
    .bind(Value::Object(runner_state))
    .bind(
        session
            .user_id()
            .and_then(|user| Uuid::parse_str(user).ok()),
    )
    .execute(store.pool())
    .await
    .map_err(gov_db_error)?;
    start_soon(store).await;
    Ok(Json(json!({ "backupRunId": id })))
}

/// A run's kind, status and steps, as its row holds them.
async fn run_of(
    store: &PgGovernanceStore,
    body: &Value,
) -> Result<(Uuid, String, String, Option<Value>), Response> {
    let id = read_id(&body["backupRunId"], "backup ID")?;
    let run: Option<(String, String, Option<Value>)> = sqlx::query_as(
        r#"SELECT kind, status, steps FROM "BackupRun" WHERE _id = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id)
    .fetch_optional(store.pool())
    .await
    .map_err(gov_db_error)?;
    run.map(|(kind, status, steps)| (id, kind, status, steps))
        .ok_or_else(|| refuse("That backup no longer exists."))
}

/// Whether a restore is past the live data: stopping it would leave it half done.
fn is_past_the_live_data(steps: Option<&Value>) -> bool {
    let running = steps
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find(|step| step["status"] == json!("running"));
    running.is_some_and(|step| {
        RESTORE_STEPS_PAST_THE_LIVE_DATA
            .iter()
            .any(|key| step["key"] == json!(key.as_str()))
    })
}

async fn cancel(
    State(state): Api,
    Extension(caller): Extension<Caller>,
    Json(body): Json<Value>,
) -> Answer {
    caller.master_admin_session().await?;
    let pool = state.store.pool();
    let (id, kind, status, steps) = run_of(&state.store, &body).await?;
    if !matches!(status.as_str(), "queued" | "running") {
        return Err(refuse("It has already finished."));
    }
    if status == "queued" {
        let cancelled = sqlx::query(
            r#"UPDATE "BackupRun"
               SET status = 'cancelled', "cancelRequestedAt" = NOW(), "finishedAt" = NOW(),
                   error = $2, "updatedAt" = NOW()
               WHERE _id = $1 AND status = 'queued'"#,
        )
        .bind(id)
        .bind(BACKUP_CANCELLED_BEFORE_START_MESSAGE)
        .execute(pool)
        .await
        .map_err(gov_db_error)?;
        // One that started meanwhile is asked to stop, below.
        if cancelled.rows_affected() > 0 {
            return Ok(Json(json!({ "isCancelled": true })));
        }
    }
    if kind == "restore" && is_past_the_live_data(steps.as_ref()) {
        return Err(refuse("This restore is already replacing the data, and stopping now would leave it half done. It finishes on its own."));
    }
    sqlx::query(
        r#"UPDATE "BackupRun" SET "cancelRequestedAt" = NOW(), "updatedAt" = NOW() WHERE _id = $1"#,
    )
    .bind(id)
    .execute(pool)
    .await
    .map_err(gov_db_error)?;
    Ok(Json(
        json!({ "isCancelled": false, "isCancelRequested": true }),
    ))
}

async fn delete(
    State(state): Api,
    Extension(caller): Extension<Caller>,
    Json(body): Json<Value>,
) -> Answer {
    let (user_id, session_id) = caller.master_admin_with_session().await?;
    require_admin_reauthentication(&state, &user_id, session_id.as_deref()).await?;
    let store = &state.store;
    let (id, kind, status, _) = run_of(store, &body).await?;
    if matches!(status.as_str(), "queued" | "running") {
        return Err(refuse("It is still queued or running. Cancel it first."));
    }
    // A restore drill reads its backup as a restore does (#12907).
    let is_read: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (SELECT 1 FROM "BackupRun"
                          WHERE kind IN ('restore', 'drill') AND status = 'running'
                            AND "restoredBackupRunId" = $1 AND "deletedAt" IS NULL)"#,
    )
    .bind(id)
    .fetch_one(store.pool())
    .await
    .map_err(gov_db_error)?;
    if is_read {
        return Err(refuse("A restore or a restore drill is reading this backup right now. Delete it once that is done."));
    }
    let mut deleted_files = 0;
    if kind == "backup" {
        let env = store.backup_env();
        let runner = BackupRunner::new(store, &env);
        let backup = runner.backup_row(Some(id)).await.map_err(gov_db_error)?;
        let name = backup.as_ref().and_then(|backup| backup.name.clone());
        // One at a previous destination has no files OneUptime can reach any more.
        match (backup, name, runner.destination("backup").await) {
            (Some(backup), Some(name), Ok(destination))
                if destination.holds(
                    backup.destination_fingerprint.as_deref(),
                    backup.destination_type.as_deref(),
                ) =>
            {
                deleted_files = destination
                    .storage
                    .delete_prefix(&destination.folder_key(&name))
                    .await
                    .map_err(refuse)?;
            }
            (_, _, Err(RunStop::Failed(err))) => return Err(refuse(err)),
            _ => {}
        }
    }
    sqlx::query(r#"DELETE FROM "BackupRun" WHERE _id = $1"#)
        .bind(id)
        .execute(store.pool())
        .await
        .map_err(gov_db_error)?;
    Ok(Json(json!({ "deletedFiles": deleted_files })))
}

async fn find(State(state): Api, Extension(caller): Extension<Caller>) -> Answer {
    caller.master_admin_session().await?;
    let env = state.store.backup_env();
    let runner = BackupRunner::new(&state.store, &env);
    let destination = destination_of(&runner).await?;
    let synced = sync_catalog(state.store.pool(), &destination)
        .await
        .map_err(|err| refuse(sentence(err)))?;
    Ok(Json(json!(synced)))
}

// ============================================================================
// Testing a destination (`BackupDestinationTest.ts`)
// ============================================================================

/// One thing a backup will do, done once (`BackupTestCheck`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestCheck {
    /// `storage`, `postgres` or `clickhouse`.
    pub key: &'static str,
    /// Whether it worked.
    pub is_successful: bool,
    /// What it did, or what to change.
    pub message: String,
}

fn check(key: &'static str, outcome: Result<String, String>) -> TestCheck {
    TestCheck {
        key,
        is_successful: outcome.is_ok(),
        message: outcome.unwrap_or_else(sentence),
    }
}

async fn test(
    State(state): Api,
    Extension(caller): Extension<Caller>,
    Json(body): Json<Value>,
) -> Answer {
    caller.master_admin_session().await?;
    if !state
        .can_configure_feature(EnterpriseFeature::Backups, Utc::now())
        .await
    {
        return Err(license_required_response());
    }
    let env = state.store.backup_env();
    let destination = destination_to_test(&state.store, &body).await?;
    let runner = BackupRunner::new(&state.store, &env);
    let checks = test_destination(
        &runner,
        &destination,
        body["includesClickhouse"] != json!(false),
    )
    .await;
    let is_successful = checks.iter().all(|check| check.is_successful);
    Ok(Json(
        json!({ "isSuccessful": is_successful, "checks": checks }),
    ))
}

/// Configuration keys that determine where a backup destination delivers data.
/// Changing any of these in an unsaved `/backup/test` override drops stored secrets so a
/// caller cannot redirect decrypted credentials to an arbitrary endpoint (`A4-T5-06`).
const BACKUP_TARGET_KEYS: &[&str] = &[
    "endpoint",
    "bucket",
    "region",
    "accountName",
    "container",
    "cloud",
    "folder",
    "prefix",
    "host",
];

fn normalized_backup_target_field(
    cfg: &serde_json::Map<String, Value>,
    key: &str,
) -> Option<Value> {
    let value = cfg.get(key).filter(|v| !v.is_null())?;
    if let Some(s) = value.as_str() {
        let trimmed = s.trim();
        return (!trimmed.is_empty()).then(|| Value::String(trimmed.to_string()));
    }
    Some(value.clone())
}

fn backup_target_changed(
    stored: &serde_json::Map<String, Value>,
    effective: &serde_json::Map<String, Value>,
) -> bool {
    BACKUP_TARGET_KEYS.iter().any(|key| {
        normalized_backup_target_field(stored, key)
            != normalized_backup_target_field(effective, key)
    })
}

/// The destination a test names: the edit form's unsaved values, over the saved settings when it
/// names them (`settingId`).
async fn destination_to_test(
    store: &PgGovernanceStore,
    body: &Value,
) -> Result<BackupDestination, Response> {
    let mut destination_type = String::new();
    let mut config = serde_json::Map::new();
    let mut stored_config = serde_json::Map::new();
    let mut secrets = serde_json::Map::new();
    // The form of settings not saved yet has none.
    let setting_id = &body["settingId"];
    if !setting_id.is_null() && *setting_id != json!("") {
        read_id(setting_id, "settings ID")?;
        let Some(stored) = store.backup_settings().await.map_err(gov_db_error)? else {
            return Err(refuse("The backup settings no longer exist."));
        };
        secrets = store.backup_secrets(&stored).map_err(refuse)?;
        destination_type = stored.destination_type;
        config = stored.config.unwrap_or_default();
        stored_config.clone_from(&config);
    }
    if let Some(given) = body["destinationType"].as_str() {
        // Another storage's credentials are none of this one's.
        if given != destination_type {
            secrets.clear();
        }
        destination_type = given.to_string();
    }
    if let Some(given) = body["config"].as_object() {
        if !secrets.is_empty() && backup_target_changed(&stored_config, given) {
            secrets.clear();
        }
        config.clone_from(given);
    }
    let secrets = merge_secret_overrides(&secrets, body["secrets"].as_object());
    store
        .backup_destination(&destination_type, config, secrets)
        .map_err(refuse)
}

/// Everything a backup will do at `destination`, done once, small, and removed again
/// (`testBackupDestination`): OneUptime writes a test file under the folder, reads it back, lists
/// the folder and deletes it; pg_dump fits this PostgreSQL server; and ClickHouse writes its
/// tables' definitions alone to the same storage, from its own network.
pub async fn test_destination(
    runner: &BackupRunner<'_>,
    destination: &BackupDestination,
    includes_clickhouse: bool,
) -> Vec<TestCheck> {
    let folder = format!(
        "{}oneuptime-backup-test/{}/",
        destination.storage.folder_prefix(),
        Uuid::new_v4()
    );
    let location = destination.storage.display_location(&folder);
    let storage = check(
        "storage",
        test_storage(destination, &folder, &location).await,
    );
    let mut checks = vec![storage, check("postgres", test_postgres(runner).await)];
    if includes_clickhouse && checks[0].is_successful {
        checks.push(check(
            "clickhouse",
            test_clickhouse(runner, destination, &folder).await,
        ));
    }
    // Whatever the test wrote goes, whichever check stopped it; its folder says what it is.
    let _ = destination.storage.delete_prefix(&folder).await;
    checks
}

async fn test_storage(
    destination: &BackupDestination,
    folder: &str,
    location: &str,
) -> Result<String, String> {
    let storage = &destination.storage;
    let key = format!("{folder}oneuptime-backup-test.txt");
    let body = format!(
        "OneUptime wrote this file to check it can back up here. It is deleted right away; if it is still here, delete it.\n{}\n",
        Utc::now().to_rfc3339()
    );
    storage
        .put_bytes(&key, body.clone().into_bytes(), "text/plain")
        .await?;
    let read = storage.get_bytes(&key, body.len()).await?;
    if read.as_deref() != Some(body.as_bytes()) {
        return Err(format!(
            "The test file read back from {} is not the one written",
            storage.display_location(&key)
        ));
    }
    if !storage.list_prefix(folder).await?.contains(&key) {
        return Err(format!(
            "The test file was written, but listing {location} does not show it"
        ));
    }
    storage.delete_prefix(folder).await?;
    Ok(format!(
        "OneUptime wrote, read, listed and deleted a test file at {location}."
    ))
}

async fn test_postgres(runner: &BackupRunner<'_>) -> Result<String, String> {
    let tools = runner.postgres_tools(0).await.map_err(said)?;
    let info = tools.info;
    Ok(format!(
        "pg_dump {} is ready for PostgreSQL {}.{}",
        tools.set.version,
        info.version,
        restore_note(&info)
    ))
}

/// What the PostgreSQL test adds when the user OneUptime connects as may not make the database a
/// restore restores into.
fn restore_note(info: &PostgresServerInfo) -> String {
    if info.is_superuser || info.can_create_databases {
        return String::new();
    }
    let user = &info.user;
    format!(" Restoring needs one more thing: the database user {user} may not create databases (ALTER USER {user} CREATEDB;).")
}

async fn test_clickhouse(
    runner: &BackupRunner<'_>,
    destination: &BackupDestination,
    folder: &str,
) -> Result<String, String> {
    let key = format!("{folder}clickhouse/");
    let id = Uuid::new_v4().to_string();
    let engine = destination.storage.clickhouse_engine(&key);
    runner.clickhouse.start_backup(&engine, &id, true).await?;
    tokio::time::timeout(CLICKHOUSE_TEST_TIMEOUT, runner.clickhouse.wait(&id).done())
        .await
        .unwrap_or(Err("Stopped while ClickHouse was still working".to_string()))?;
    Ok(format!(
        "ClickHouse wrote a test backup (its tables' definitions, no data) to {}, then it was removed.",
        destination.storage.display_location(&key)
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_postgresql_test_says_what_a_restore_would_still_need() {
        let mut info = PostgresServerInfo {
            major: 18,
            version: "18.1".to_string(),
            database: "oneuptimedb".to_string(),
            size_in_bytes: 0,
            user: "oneuptime".to_string(),
            is_superuser: false,
            can_create_databases: false,
            encoding: "UTF8".to_string(),
        };
        assert_eq!(
            restore_note(&info),
            " Restoring needs one more thing: the database user oneuptime may not create databases (ALTER USER oneuptime CREATEDB;)."
        );
        info.is_superuser = true;
        assert_eq!(restore_note(&info), "");
    }

    #[test]
    fn the_overview_says_what_postgresql_is_or_why_it_could_not_be_read() {
        let info = PostgresServerInfo {
            major: 18,
            version: "18.1".to_string(),
            database: "oneuptimedb".to_string(),
            size_in_bytes: 4096,
            user: "oneuptime".to_string(),
            is_superuser: false,
            can_create_databases: true,
            encoding: "UTF8".to_string(),
        };
        assert_eq!(
            postgres_overview(Ok(info)),
            json!({ "version": "18.1", "sizeInBytes": 4096, "database": "oneuptimedb",
                    "canRestore": true, "user": "oneuptime" })
        );
        assert_eq!(
            postgres_overview(Err(sqlx::Error::PoolTimedOut)),
            json!({ "error": "pool timed out while waiting for an open connection." })
        );
    }
}
