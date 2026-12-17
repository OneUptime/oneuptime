//! `Backup:RunBackups` (#14512), as Node's `BackupScheduler` ran it: the tick queues the
//! scheduled backup once it is due and starts it, then returns; the backup goes on in the
//! worker - holding the backup lock, saying it is alive - and its files land at the
//! destination (here an S3-compatible store on 127.0.0.1). A run whose worker stopped is
//! failed and a scheduled one runs again ten minutes later; another worker's lock, a
//! master admin's cancel and a license without backups are honoured.

#[path = "support/identity.rs"]
mod identity;

use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{header, Request, StatusCode};
use axum::routing::get;
use axum::Router;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fred::prelude::ClientLike;
use http_body_util::BodyExt;
use identity::Identities;
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_config::EnvSource;
use ou_db_ch::client::{ClickHouseClient, ClickHouseConfig};
use ou_ee::backup_scheduler::{BackupScheduler, BACKUP_LOCK_KEY, BACKUP_LOCK_NAMESPACE};
use ou_ee::governance::{
    build_pg_backup_router, PgGovernanceApiState, BACKUP_POSTGRES_BIN_DIR_ENV,
};
use ou_ee::license::{
    InMemoryLicenseInputsLoader, LicenseInputs, LicenseProvider, TrustedLicenseKeyRing,
};
use ou_ee::pg_governance::{
    backup_cancelled_message, backups_not_set_up_message, PgAuditLogRecorder, PgGovernanceStore,
    BACKUP_CANCELLED_MESSAGE, BACKUP_LICENSE_REQUIRED_MESSAGE,
};
use ou_ee::session_length::{PgSessionLengthStore, SessionLengthProvider};
use ou_ee::workers::{enterprise_job_catalog, EnterpriseJobContext, EnterpriseJobExecutor};
use ou_workers::catalog::{DomainJobExecutor, JobExecutionResult};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use parking_lot::RwLock;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

type Objects = Arc<RwLock<BTreeMap<String, Vec<u8>>>>;

/// An S3-compatible store: lists, puts, gets and deletes objects, path style.
async fn serve_s3(objects: Objects) -> Result<String, std::io::Error> {
    let app = Router::new()
        .route(
            "/{bucket}",
            get(
                |State(store): State<Objects>, Query(q): Query<BTreeMap<String, String>>| async move {
                    let prefix = q.get("prefix").cloned().unwrap_or_default();
                    let mut xml = String::from("<ListBucketResult>");
                    for key in store.read().keys().filter(|k| k.starts_with(&prefix)) {
                        xml.push_str(&format!("<Contents><Key>{key}</Key></Contents>"));
                    }
                    xml.push_str("</ListBucketResult>");
                    (StatusCode::OK, xml)
                },
            ),
        )
        .route(
            "/{bucket}/{*key}",
            get(
                |State(store): State<Objects>, AxumPath((_b, key)): AxumPath<(String, String)>| async move {
                    match store.read().get(&key).cloned() {
                        Some(bytes) => (StatusCode::OK, bytes),
                        None => (StatusCode::NOT_FOUND, Vec::new()),
                    }
                },
            )
            .put(
                |State(store): State<Objects>,
                 AxumPath((_b, key)): AxumPath<(String, String)>,
                 body: Bytes| async move {
                    store.write().insert(key, body.to_vec());
                    StatusCode::OK
                },
            )
            .delete(
                |State(store): State<Objects>, AxumPath((_b, key)): AxumPath<(String, String)>| async move {
                    store.write().remove(&key);
                    StatusCode::NO_CONTENT
                },
            ),
        )
        .with_state(objects);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(format!("http://{address}"))
}

/// `pg_dump` and `pg_restore` as a backup calls them: the dump takes `dump_seconds`.
fn postgres_tools(dir: &std::path::Path, dump_seconds: u32) -> Result<(), std::io::Error> {
    let dump = format!(
        r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "pg_dump (PostgreSQL) 18.1"
  exit 0
fi
sleep {dump_seconds}
printf "PGDMP\x01\x0e\x00scheduled-backup-payload\n"
"#
    );
    let restore = r#"#!/bin/sh
if [ "$1" = "--version" ]; then
  echo "pg_restore (PostgreSQL) 18.1"
  exit 0
fi
if [ "$1" = "--list" ]; then
  echo "; Archive created"
  echo "1; 1259 16384 TABLE public Project postgres"
  exit 0
fi
exit 0
"#;
    let dump_path = dir.join("pg_dump");
    let restore_path = dir.join("pg_restore");
    std::fs::write(&dump_path, dump)?;
    std::fs::write(&restore_path, restore)?;
    std::fs::set_permissions(&dump_path, std::fs::Permissions::from_mode(0o755))?;
    std::fs::set_permissions(&restore_path, std::fs::Permissions::from_mode(0o755))?;
    Ok(())
}

/// The backup settings as the Admin Dashboard saves them: an S3-compatible bucket, daily.
async fn insert_setting(
    pool: &PgPool,
    endpoint: &str,
    next_backup_at: Option<DateTime<Utc>>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupSetting"
           (_id, version, "isEnabled", "destinationType", config, secrets, "retentionInDays",
            "includesClickhouse", frequency, "timeOfDay", "dayOfWeek", "nextBackupAt")
           VALUES ($1, 1, true, 's3-compatible', $2, $3, 30, false, 'daily', '02:00', 0, $4)"#,
    )
    .bind(id)
    .bind(json!({
        "bucket": "backups-bucket",
        "region": "us-east-1",
        "endpoint": endpoint,
        "accessKeyId": "AKIATEST",
        "folder": "oneuptime/",
    }))
    .bind(r#"{"secretAccessKey":"secret-test"}"#)
    .bind(next_backup_at)
    .execute(pool)
    .await?;
    Ok(id)
}

fn license(trial_started: DateTime<Utc>) -> Arc<LicenseProvider> {
    Arc::new(LicenseProvider::new(
        Arc::new(InMemoryLicenseInputsLoader::new(LicenseInputs {
            enterprise_edition_first_seen_at: Some(trial_started),
            ..LicenseInputs::default()
        })),
        TrustedLicenseKeyRing::empty(),
    ))
}

struct Worker {
    executor: EnterpriseJobExecutor,
    scheduler: Arc<BackupScheduler>,
    store: Arc<PgGovernanceStore>,
    semaphore: Arc<Semaphore>,
}

fn worker(
    pool: &PgPool,
    env: &EnvSource,
    license: Arc<LicenseProvider>,
) -> Result<Worker, Box<dyn std::error::Error>> {
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let store = Arc::new(PgGovernanceStore::new(pool.clone(), ch.clone(), None));
    store.set_backup_env(env.clone());
    let semaphore = Arc::new(Semaphore::in_process());
    let scheduler = Arc::new(
        BackupScheduler::new(Arc::clone(&store), Arc::clone(&semaphore))
            .with_heartbeat_interval(Duration::from_millis(300)),
    );
    let ctx = EnterpriseJobContext::new(
        pool.clone(),
        None,
        env.clone(),
        Arc::clone(&license),
        Arc::new(SessionLengthProvider::new(Arc::new(
            PgSessionLengthStore::new(pool.clone()),
        ))),
        Arc::new(PgAuditLogRecorder::new(pool.clone(), ch, license, false)),
        Arc::clone(&store),
        None,
    )
    .with_semaphore(Arc::clone(&semaphore))
    .with_backup_scheduler(Arc::clone(&scheduler));
    Ok(Worker {
        executor: EnterpriseJobExecutor::new(Arc::new(ctx)),
        scheduler,
        store,
        semaphore,
    })
}

/// One run of `Backup:RunBackups`, as the worker's schedule runs it.
async fn tick(worker: &Worker) -> Result<JobExecutionResult, Box<dyn std::error::Error>> {
    let spec = enterprise_job_catalog()
        .iter()
        .find(|spec| spec.name == "Backup:RunBackups")
        .ok_or("no Backup:RunBackups")?;
    assert!(
        spec.timeout_ms <= 4 * 60 * 1000,
        "a tick never holds a backup"
    );
    let ctx = WorkerJobContext::new(spec.name, spec.queue, json!({}), JobDeadline::none());
    Ok(worker.executor.execute(spec, &ctx).await?)
}

type RunRow = (
    String,
    Option<String>,
    Option<String>,
    Option<DateTime<Utc>>,
    Option<DateTime<Utc>>,
    Option<String>,
);

async fn run_row(pool: &PgPool, run_id: Uuid) -> Result<RunRow, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT status, name, location, "startedAt", "heartbeatAt", error
           FROM "BackupRun" WHERE _id = $1"#,
    )
    .bind(run_id)
    .fetch_one(pool)
    .await
}

async fn backup_runs(pool: &PgPool) -> Result<Vec<(Uuid, String, String, String)>, sqlx::Error> {
    sqlx::query_as(r#"SELECT _id, kind, trigger, status FROM "BackupRun" ORDER BY "createdAt" ASC"#)
        .fetch_all(pool)
        .await
}

#[tokio::test]
async fn a_due_scheduled_backup_runs_in_the_background_and_its_files_reach_the_destination(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let objects: Objects = Arc::new(RwLock::new(BTreeMap::new()));
    let endpoint = serve_s3(Arc::clone(&objects)).await?;
    let tools = tempfile::TempDir::new()?;
    postgres_tools(tools.path(), 2)?;
    let env = EnvSource::from_pairs([(
        BACKUP_POSTGRES_BIN_DIR_ENV,
        tools.path().to_str().ok_or("tools dir")?,
    )]);
    let now = Utc::now();
    let setting = insert_setting(&pool, &endpoint, Some(now - ChronoDuration::minutes(1))).await?;
    let worker = worker(&pool, &env, license(now - ChronoDuration::days(1)))?;

    // The tick queues the scheduled backup, starts it and returns while it runs.
    let ticked = tick(&worker).await?;
    assert!(
        ticked.summary.contains("queued the scheduled backup"),
        "{}",
        ticked.summary
    );
    assert!(ticked.summary.contains("started run"), "{}", ticked.summary);
    let runs = backup_runs(&pool).await?;
    assert_eq!(runs.len(), 1);
    let (run_id, kind, trigger, status) = runs[0].clone();
    assert_eq!((kind.as_str(), trigger.as_str()), ("backup", "scheduled"));
    assert_eq!(status, "running", "the backup outlives the tick");
    assert_eq!(worker.scheduler.current_run_id(), Some(run_id));

    // The next tick, while it runs, leaves it alone; it says it is alive.
    let busy = tick(&worker).await?;
    assert!(
        busy.summary.contains("a run is going on in this worker"),
        "{}",
        busy.summary
    );
    let (_, _, _, started_at, _, _) = run_row(&pool, run_id).await?;
    let mut alive = false;
    for _ in 0..40 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        let (status, _, _, _, heartbeat_at, _) = run_row(&pool, run_id).await?;
        if status == "running" && heartbeat_at > started_at {
            alive = true;
            break;
        }
    }
    assert!(alive, "the run's heartbeat moves while it runs");

    worker.scheduler.wait_for_current_run().await;
    let (status, name, location, _, _, error) = run_row(&pool, run_id).await?;
    assert_eq!(status, "succeeded", "{error:?}");
    let name = name.ok_or("a backup has a name")?;
    let dump_key = format!("oneuptime/{name}/postgres.dump");
    let manifest_key = format!("oneuptime/{name}/manifest.json");
    {
        let stored = objects.read();
        let dump = stored
            .get(&dump_key)
            .ok_or("the dump is at the destination")?;
        assert!(dump.starts_with(b"PGDMP"));
        assert!(String::from_utf8_lossy(dump).contains("scheduled-backup-payload"));
        let manifest: Value =
            serde_json::from_slice(stored.get(&manifest_key).ok_or("the manifest is there")?)?;
        assert_eq!(manifest["name"], json!(name));
    }
    assert!(location.is_some_and(|l| l.contains(&name)));

    // The schedule moved on: the next backup is tomorrow at 02:00.
    let next: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "nextBackupAt" FROM "BackupSetting" WHERE _id = $1"#)
            .bind(setting)
            .fetch_one(&pool)
            .await?;
    assert!(next.is_some_and(|at| at > now), "{next:?}");
    let idle = tick(&worker).await?;
    assert_eq!(idle.records_processed, 0, "{}", idle.summary);
    assert_eq!(backup_runs(&pool).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn settings_without_a_next_backup_get_one_and_back_up_when_it_comes() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let objects: Objects = Arc::new(RwLock::new(BTreeMap::new()));
    let endpoint = serve_s3(Arc::clone(&objects)).await?;
    let tools = tempfile::TempDir::new()?;
    postgres_tools(tools.path(), 0)?;
    let env = EnvSource::from_pairs([(
        BACKUP_POSTGRES_BIN_DIR_ENV,
        tools.path().to_str().ok_or("tools dir")?,
    )]);
    let now = Utc::now();
    let setting = insert_setting(&pool, &endpoint, None).await?;
    let worker = worker(&pool, &env, license(now - ChronoDuration::days(1)))?;
    let first = tick(&worker).await?;
    assert!(first.started_nothing(), "{}", first.summary);
    let next: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "nextBackupAt" FROM "BackupSetting" WHERE _id = $1"#)
            .bind(setting)
            .fetch_one(&pool)
            .await?;
    let next = next.ok_or("the schedule's next backup is set")?;
    assert!(next > now);
    // Its time comes.
    sqlx::query(r#"UPDATE "BackupSetting" SET "nextBackupAt" = $2 WHERE _id = $1"#)
        .bind(setting)
        .bind(now - ChronoDuration::seconds(5))
        .execute(&pool)
        .await?;
    let due = tick(&worker).await?;
    assert!(due.summary.contains("started run"), "{}", due.summary);
    worker.scheduler.wait_for_current_run().await;
    assert!(objects.read().keys().any(|k| k.ends_with("/postgres.dump")));
    Ok(())
}

trait StartedNothing {
    fn started_nothing(&self) -> bool;
}

impl StartedNothing for JobExecutionResult {
    fn started_nothing(&self) -> bool {
        !self.summary.contains("started run")
    }
}

#[tokio::test]
async fn without_a_license_that_includes_backups_none_is_queued_or_started() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let objects: Objects = Arc::new(RwLock::new(BTreeMap::new()));
    let endpoint = serve_s3(Arc::clone(&objects)).await?;
    let now = Utc::now();
    insert_setting(&pool, &endpoint, Some(now - ChronoDuration::minutes(1))).await?;
    let manual = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status) VALUES ($1, 1, 'backup', 'manual', 'queued')"#,
    )
    .bind(manual)
    .execute(&pool)
    .await?;
    // The trial ended long ago, and no license was installed.
    let worker = worker(
        &pool,
        &EnvSource::new(),
        license(now - ChronoDuration::days(60)),
    )?;
    let ticked = tick(&worker).await?;
    assert!(ticked.started_nothing(), "{}", ticked.summary);
    let runs = backup_runs(&pool).await?;
    assert_eq!(
        runs.len(),
        1,
        "the scheduled backup is not queued: {runs:?}"
    );
    let (status, _, _, _, _, error) = run_row(&pool, manual).await?;
    assert_eq!(status, "failed");
    assert_eq!(error.as_deref(), Some(BACKUP_LICENSE_REQUIRED_MESSAGE));
    assert!(objects.read().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_backup_whose_worker_stopped_is_failed_and_runs_again_ten_minutes_later() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let objects: Objects = Arc::new(RwLock::new(BTreeMap::new()));
    let endpoint = serve_s3(Arc::clone(&objects)).await?;
    let now = Utc::now();
    let setting = insert_setting(&pool, &endpoint, Some(now + ChronoDuration::hours(6))).await?;
    // A scheduled backup whose worker restarted mid-run: its files are half written.
    let stale = Uuid::new_v4();
    let name = "20261216T020000Z-deadbeef";
    sqlx::query(
        r#"INSERT INTO "BackupRun"
           (_id, version, kind, trigger, status, name, "destinationType", "startedAt", "heartbeatAt")
           VALUES ($1, 1, 'backup', 'scheduled', 'running', $2, 's3-compatible', $3, $3)"#,
    )
    .bind(stale)
    .bind(name)
    .bind(now - ChronoDuration::minutes(5))
    .execute(&pool)
    .await?;
    objects
        .write()
        .insert(format!("oneuptime/{name}/postgres.dump"), b"half".to_vec());
    let worker = worker(
        &pool,
        &EnvSource::new(),
        license(now - ChronoDuration::days(1)),
    )?;
    let ticked = tick(&worker).await?;
    assert!(
        ticked
            .summary
            .contains("failed 1 run(s) whose worker stopped"),
        "{}",
        ticked.summary
    );
    let (status, _, _, _, _, error) = run_row(&pool, stale).await?;
    assert_eq!(status, "failed");
    let error = error.ok_or("it says why")?;
    assert!(
        error.contains("What it had written was deleted."),
        "{error}"
    );
    assert!(error.contains("It runs again at"), "{error}");
    assert!(objects.read().is_empty(), "the half-written backup is gone");
    let retry_at: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "retryBackupAt" FROM "BackupSetting" WHERE _id = $1"#)
            .bind(setting)
            .fetch_one(&pool)
            .await?;
    let retry_at = retry_at.ok_or("a retry is set")?;
    assert!(
        retry_at > now + ChronoDuration::minutes(9) && retry_at < now + ChronoDuration::minutes(11)
    );

    // The retry comes: it is queued as a retry, which a second restart would not retry again.
    sqlx::query(r#"UPDATE "BackupSetting" SET "retryBackupAt" = $2 WHERE _id = $1"#)
        .bind(setting)
        .bind(now - ChronoDuration::seconds(1))
        .execute(&pool)
        .await?;
    let tools = tempfile::TempDir::new()?;
    postgres_tools(tools.path(), 0)?;
    let env = EnvSource::from_pairs([(
        BACKUP_POSTGRES_BIN_DIR_ENV,
        tools.path().to_str().ok_or("tools dir")?,
    )]);
    let retrying = self::worker(&pool, &env, license(now - ChronoDuration::days(1)))?;
    let again = tick(&retrying).await?;
    assert!(again.summary.contains("started run"), "{}", again.summary);
    let state: Option<Value> = sqlx::query_scalar(
        r#"SELECT "runnerState" FROM "BackupRun" WHERE _id <> $1 AND kind = 'backup'"#,
    )
    .bind(stale)
    .fetch_one(&pool)
    .await?;
    assert_eq!(state, Some(json!({ "isScheduledRetry": true })));
    retrying.scheduler.wait_for_current_run().await;
    Ok(())
}

#[tokio::test]
async fn another_worker_holding_the_backup_lock_runs_the_tick() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let objects: Objects = Arc::new(RwLock::new(BTreeMap::new()));
    let endpoint = serve_s3(Arc::clone(&objects)).await?;
    let now = Utc::now();
    insert_setting(&pool, &endpoint, Some(now - ChronoDuration::minutes(1))).await?;
    let worker = worker(
        &pool,
        &EnvSource::new(),
        license(now - ChronoDuration::days(1)),
    )?;
    let held = worker
        .semaphore
        .lock(LockRequest::new(BACKUP_LOCK_NAMESPACE, BACKUP_LOCK_KEY))
        .await?;
    let ticked = tick(&worker).await?;
    assert!(
        ticked
            .summary
            .contains("another worker holds the backup lock"),
        "{}",
        ticked.summary
    );
    assert!(backup_runs(&pool).await?.is_empty());
    worker.semaphore.release(&held).await?;
    Ok(())
}

async fn send(
    app: &Router,
    uri: &str,
    header: (&'static str, &'static str),
    body: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let request = Request::builder()
        .method("POST")
        .uri(uri)
        .header(header.0, header.1)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(serde_json::to_vec(&body)?))?;
    let response = app.clone().oneshot(request).await?;
    let status = response.status();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    ))
}

#[tokio::test]
async fn a_master_admin_cancels_a_running_backup_and_nothing_it_wrote_is_kept() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let objects: Objects = Arc::new(RwLock::new(BTreeMap::new()));
    let endpoint = serve_s3(Arc::clone(&objects)).await?;
    let tools = tempfile::TempDir::new()?;
    // A dump that would take a minute: the cancel stops it.
    postgres_tools(tools.path(), 60)?;
    let env = EnvSource::from_pairs([(
        BACKUP_POSTGRES_BIN_DIR_ENV,
        tools.path().to_str().ok_or("tools dir")?,
    )]);
    let now = Utc::now();
    insert_setting(&pool, &endpoint, Some(now - ChronoDuration::minutes(1))).await?;
    let lic = license(now - ChronoDuration::days(1));
    let worker = worker(&pool, &env, Arc::clone(&lic))?;
    let ticked = tick(&worker).await?;
    assert!(ticked.summary.contains("started run"), "{}", ticked.summary);
    let run_id = worker
        .scheduler
        .current_run_id()
        .ok_or("a run is going on")?;

    let ids = Identities::new();
    let router = build_pg_backup_router(
        Arc::new(PgGovernanceApiState {
            is_billing_enabled: false,
            license: lic,
            internal_service_secret: "secret".to_string(),
            store: Arc::clone(&worker.store),
        }),
        ids.auth(),
    );
    let (status, body) = send(
        &router,
        "/backup/cancel",
        ids.master_admin()?,
        json!({ "backupRunId": run_id.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["isCancelRequested"], json!(true));
    assert_eq!(body["isCancelled"], json!(false));

    let started = std::time::Instant::now();
    worker.scheduler.wait_for_current_run().await;
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "the cancel stops the dump"
    );
    let (status, name, _, _, _, error) = run_row(&pool, run_id).await?;
    assert_eq!(status, "cancelled");
    assert_eq!(error.as_deref(), Some(BACKUP_CANCELLED_MESSAGE));
    let name = name.ok_or("it had a name")?;
    assert!(
        !objects.read().keys().any(|k| k.contains(&name)),
        "nothing it wrote is kept"
    );

    // A queued run is cancelled at once; a finished one cannot be.
    let queued = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status) VALUES ($1, 1, 'backup', 'manual', 'queued')"#,
    )
    .bind(queued)
    .execute(&pool)
    .await?;
    let (status, body) = send(
        &router,
        "/backup/cancel",
        ids.master_admin()?,
        json!({ "backupRunId": queued.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["isCancelled"], json!(true));
    let (status, _) = send(
        &router,
        "/backup/cancel",
        ids.master_admin()?,
        json!({ "backupRunId": run_id.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    // A running restore is past cancelling: it writes into the live data from its first step.
    let restore = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, "startedAt", "heartbeatAt")
           VALUES ($1, 1, 'restore', 'manual', 'running', now(), now())"#,
    )
    .bind(restore)
    .execute(&pool)
    .await?;
    let (status, body) = send(
        &router,
        "/backup/cancel",
        ids.master_admin()?,
        json!({ "backupRunId": restore.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    Ok(())
}

#[tokio::test]
async fn the_weekly_restore_drill_follows_the_backups_and_restores_the_newest() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let objects: Objects = Arc::new(RwLock::new(BTreeMap::new()));
    let endpoint = serve_s3(Arc::clone(&objects)).await?;
    let tools = tempfile::TempDir::new()?;
    postgres_tools(tools.path(), 0)?;
    let env = EnvSource::from_pairs([(
        BACKUP_POSTGRES_BIN_DIR_ENV,
        tools.path().to_str().ok_or("tools dir")?,
    )]);
    let now = Utc::now();
    let setting = insert_setting(&pool, &endpoint, Some(now + ChronoDuration::hours(6))).await?;
    sqlx::query(r#"UPDATE "BackupSetting" SET "isDrillEnabled" = true WHERE _id = $1"#)
        .bind(setting)
        .execute(&pool)
        .await?;
    let worker = worker(&pool, &env, license(now - ChronoDuration::days(1)))?;
    assert!(format!("{:?}", worker.scheduler).contains("BackupScheduler"));
    let next_drill = || async {
        sqlx::query_scalar::<_, Option<DateTime<Utc>>>(
            r#"SELECT "nextDrillAt" FROM "BackupSetting" WHERE _id = $1"#,
        )
        .bind(setting)
        .fetch_one(&pool)
        .await
    };
    // Drills turned on: the first drill is set for the schedule's day and time.
    tick(&worker).await?;
    assert!(next_drill().await?.is_some_and(|at| at > now));
    let due = |at: DateTime<Utc>| {
        let pool = pool.clone();
        async move {
            sqlx::query(r#"UPDATE "BackupSetting" SET "nextDrillAt" = $2 WHERE _id = $1"#)
                .bind(setting)
                .bind(at)
                .execute(&pool)
                .await
        }
    };
    // Due while a run is queued: it waits for it.
    due(now - ChronoDuration::minutes(1)).await?;
    let other = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, "startedAt", "heartbeatAt")
           VALUES ($1, 1, 'backup', 'manual', 'running', now(), now())"#,
    )
    .bind(other)
    .execute(&pool)
    .await?;
    let waiting = tick(&worker).await?;
    assert!(
        !waiting.summary.contains("restore drill"),
        "{}",
        waiting.summary
    );
    assert!(
        waiting.started_nothing(),
        "another worker's run is going on"
    );
    sqlx::query(r#"UPDATE "BackupRun" SET status = 'failed' WHERE _id = $1"#)
        .bind(other)
        .execute(&pool)
        .await?;
    // Due with no backup at the destination: skipped, the next drill a week on.
    let skipped = tick(&worker).await?;
    assert!(
        !skipped.summary.contains("restore drill"),
        "{}",
        skipped.summary
    );
    assert!(next_drill().await?.is_some_and(|at| at > now));
    // A backup is made; the drill due then restores it.
    sqlx::query(r#"UPDATE "BackupSetting" SET "nextBackupAt" = $2 WHERE _id = $1"#)
        .bind(setting)
        .bind(now - ChronoDuration::minutes(1))
        .execute(&pool)
        .await?;
    tick(&worker).await?;
    worker.scheduler.wait_for_current_run().await;
    due(now - ChronoDuration::minutes(1)).await?;
    let drilled = tick(&worker).await?;
    assert!(
        drilled.summary.contains("queued the weekly restore drill"),
        "{}",
        drilled.summary
    );
    worker.scheduler.wait_for_current_run().await;
    let drill: (String, String) =
        sqlx::query_as(r#"SELECT status, trigger FROM "BackupRun" WHERE kind = 'drill'"#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(drill, ("succeeded".to_string(), "scheduled".to_string()));
    // Drills turned off: the next drill's time is forgotten.
    sqlx::query(r#"UPDATE "BackupSetting" SET "isDrillEnabled" = false WHERE _id = $1"#)
        .bind(setting)
        .execute(&pool)
        .await?;
    tick(&worker).await?;
    assert_eq!(next_drill().await?, None);
    Ok(())
}

#[tokio::test]
async fn backups_turned_off_drop_the_retry_and_queued_runs_go_as_their_master_admin_asked(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let objects: Objects = Arc::new(RwLock::new(BTreeMap::new()));
    let endpoint = serve_s3(Arc::clone(&objects)).await?;
    let tools = tempfile::TempDir::new()?;
    postgres_tools(tools.path(), 0)?;
    let env = EnvSource::from_pairs([(
        BACKUP_POSTGRES_BIN_DIR_ENV,
        tools.path().to_str().ok_or("tools dir")?,
    )]);
    let now = Utc::now();
    let setting = insert_setting(&pool, &endpoint, Some(now - ChronoDuration::minutes(1))).await?;
    sqlx::query(
        r#"UPDATE "BackupSetting" SET "isEnabled" = false, "retryBackupAt" = $2 WHERE _id = $1"#,
    )
    .bind(setting)
    .bind(now - ChronoDuration::minutes(1))
    .execute(&pool)
    .await?;
    // One cancelled while it waited, one a master admin queued with Back up now.
    let cancelled = Uuid::new_v4();
    let manual = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, "cancelRequestedAt", "createdAt")
           VALUES ($1, 1, 'backup', 'manual', 'queued', now(), now() - interval '2 minutes'),
                  ($2, 1, 'backup', 'manual', 'queued', NULL, now() - interval '1 minute')"#,
    )
    .bind(cancelled)
    .bind(manual)
    .execute(&pool)
    .await?;
    let worker = worker(&pool, &env, license(now - ChronoDuration::days(1)))?;
    let ticked = tick(&worker).await?;
    assert!(
        ticked.summary.contains("refused 1 queued run(s)"),
        "{}",
        ticked.summary
    );
    assert!(
        !ticked.summary.contains("queued the scheduled backup"),
        "backups are off"
    );
    let retry: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "retryBackupAt" FROM "BackupSetting" WHERE _id = $1"#)
            .bind(setting)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        retry, None,
        "turning backups on starts the schedule from then"
    );
    let (status, _, _, _, _, error) = run_row(&pool, cancelled).await?;
    assert_eq!(status, "cancelled");
    assert_eq!(
        error.as_deref(),
        Some("Cancelled by a master admin before it started.")
    );
    worker.scheduler.wait_for_current_run().await;
    assert_eq!(run_row(&pool, manual).await?.0, "succeeded");

    // Still off, with no retry waiting and no run going on: nothing to do.
    let quiet = tick(&worker).await?;
    assert!(
        quiet.summary.contains("nothing was due"),
        "{}",
        quiet.summary
    );
    worker.scheduler.wait_for_current_run().await;

    // Turned on again and due while a backup waits to start: that backup stands for it.
    sqlx::query(r#"UPDATE "BackupSetting" SET "isEnabled" = true WHERE _id = $1"#)
        .bind(setting)
        .execute(&pool)
        .await?;
    let waiting = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status) VALUES ($1, 1, 'backup', 'manual', 'queued')"#,
    )
    .bind(waiting)
    .execute(&pool)
    .await?;
    let stood_for = tick(&worker).await?;
    assert!(
        !stood_for.summary.contains("queued the scheduled backup"),
        "{}",
        stood_for.summary
    );
    worker.scheduler.wait_for_current_run().await;
    assert_eq!(run_row(&pool, waiting).await?.0, "succeeded");
    let scheduled: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "BackupRun" WHERE trigger = 'scheduled'"#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(scheduled, 0);

    // With no backup settings at all, a queued backup fails saying so.
    sqlx::query(r#"DELETE FROM "BackupSetting""#)
        .execute(&pool)
        .await?;
    let unset = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status) VALUES ($1, 1, 'backup', 'manual', 'queued')"#,
    )
    .bind(unset)
    .execute(&pool)
    .await?;
    tick(&worker).await?;
    worker.scheduler.wait_for_current_run().await;
    let (status, _, _, _, _, error) = run_row(&pool, unset).await?;
    assert_eq!(status, "failed");
    assert_eq!(error.as_deref(), Some(backups_not_set_up_message("backup")));
    assert_ne!(
        backups_not_set_up_message("restore"),
        backups_not_set_up_message("backup")
    );
    assert_ne!(
        backup_cancelled_message("drill"),
        backup_cancelled_message("backup")
    );
    Ok(())
}

#[tokio::test]
async fn a_run_that_moved_on_meanwhile_is_left_as_it_is() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let stale = Uuid::new_v4();
    let queued = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, "startedAt", "heartbeatAt")
           VALUES ($1, 1, 'backup', 'manual', 'running', $3, $3),
                  ($2, 1, 'backup', 'manual', 'queued', NULL, NULL)"#,
    )
    .bind(stale)
    .bind(queued)
    .bind(now - ChronoDuration::minutes(5))
    .execute(&pool)
    .await?;
    // As if its worker, or another tick, changed each run's status just before this did.
    sqlx::query(
        r#"CREATE FUNCTION moved_on() RETURNS trigger AS $$
           BEGIN
             IF NEW.status <> OLD.status THEN RETURN NULL; END IF;
             RETURN NEW;
           END $$ LANGUAGE plpgsql"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"CREATE TRIGGER moved_on BEFORE UPDATE ON "BackupRun"
           FOR EACH ROW EXECUTE FUNCTION moved_on()"#,
    )
    .execute(&pool)
    .await?;
    let lic = license(now - ChronoDuration::days(1));
    let worker = worker(&pool, &EnvSource::new(), Arc::clone(&lic))?;
    let recovered = worker
        .store
        .recover_stale_backup_runs(None, true, now)
        .await?;
    assert_eq!(recovered, 0);
    assert_eq!(run_row(&pool, stale).await?.0, "running");

    // A queued run that started meanwhile is asked to stop, as a running one is.
    let ids = Identities::new();
    let router = build_pg_backup_router(
        Arc::new(PgGovernanceApiState {
            is_billing_enabled: false,
            license: lic,
            internal_service_secret: "secret".to_string(),
            store: Arc::clone(&worker.store),
        }),
        ids.auth(),
    );
    let (status, body) = send(
        &router,
        "/backup/cancel",
        ids.master_admin()?,
        json!({ "backupRunId": queued.to_string() }),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["isCancelled"], json!(false));
    assert_eq!(body["isCancelRequested"], json!(true));
    let requested: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "cancelRequestedAt" FROM "BackupRun" WHERE _id = $1"#)
            .bind(queued)
            .fetch_one(&pool)
            .await?;
    assert!(requested.is_some());
    Ok(())
}

#[tokio::test]
async fn a_run_nobody_can_cancel_any_more_goes_on_to_its_end() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let objects: Objects = Arc::new(RwLock::new(BTreeMap::new()));
    let endpoint = serve_s3(Arc::clone(&objects)).await?;
    let tools = tempfile::TempDir::new()?;
    postgres_tools(tools.path(), 1)?;
    let env = EnvSource::from_pairs([(
        BACKUP_POSTGRES_BIN_DIR_ENV,
        tools.path().to_str().ok_or("tools dir")?,
    )]);
    let now = Utc::now();
    insert_setting(&pool, &endpoint, None).await?;
    sqlx::query(
        r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status) VALUES ($1, 1, 'backup', 'manual', 'queued')"#,
    )
    .bind(Uuid::new_v4())
    .execute(&pool)
    .await?;
    let worker = worker(&pool, &env, license(now - ChronoDuration::days(1)))?;
    let (claimed, _) = worker.store.claim_next_backup_run(true, now).await?;
    let run = claimed.ok_or("the queued run")?;
    let (heartbeat, cancel) = tokio::sync::watch::channel(false);
    drop(heartbeat);
    worker.store.execute_backup_run(&run, &env, cancel).await?;
    assert_eq!(run_row(&pool, run.id).await?.0, "succeeded");
    Ok(())
}

#[tokio::test]
async fn a_restore_or_drill_whose_worker_stopped_is_failed_saying_what_it_may_have_left(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();
    for kind in ["restore", "drill"] {
        sqlx::query(
            r#"INSERT INTO "BackupRun" (_id, version, kind, trigger, status, "startedAt")
               VALUES ($1, 1, $2, 'manual', 'running', $3)"#,
        )
        .bind(Uuid::new_v4())
        .bind(kind)
        .bind(now - ChronoDuration::minutes(10))
        .execute(&pool)
        .await?;
    }
    let worker = worker(
        &pool,
        &EnvSource::new(),
        license(now - ChronoDuration::days(1)),
    )?;
    let ticked = tick(&worker).await?;
    assert!(
        ticked.summary.contains("failed 2 run(s)"),
        "{}",
        ticked.summary
    );
    let errors: Vec<String> = sqlx::query_scalar(
        r#"SELECT error FROM "BackupRun" WHERE status = 'failed' ORDER BY kind"#,
    )
    .fetch_all(&pool)
    .await?;
    assert!(errors[0].contains("restore drill"), "{errors:?}");
    assert!(
        errors[1].contains("It may have restored part of the backup"),
        "{errors:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_tick_whose_lock_or_database_cannot_be_asked_fails_its_run() -> TestResult {
    let Some(url) = std::env::var("OU_TEST_VALKEY_URL").ok() else {
        return Ok(());
    };
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    // Valkey not reached: no stale run was failed, nothing queued or started.
    let client = fred::types::Builder::from_config(fred::types::config::Config::from_url(&url)?)
        .with_performance_config(|performance| {
            performance.default_command_timeout = Duration::from_millis(300);
        })
        .build()?;
    client.init().await?;
    client.quit().await?;
    let ch = ClickHouseClient::new(ClickHouseConfig::new("http://127.0.0.1:1"))?;
    let store = Arc::new(PgGovernanceStore::new(pool.clone(), ch.clone(), None));
    let unreachable = BackupScheduler::new(Arc::clone(&store), Arc::new(Semaphore::new(client)));
    let failed = unreachable.tick(&EnvSource::new(), true, Utc::now()).await;
    assert!(
        failed
            .as_ref()
            .is_err_and(|err| err.contains("could not take the backup lock")),
        "{failed:?}"
    );
    // The database not reached: the tick fails, and gives the lock back.
    let closed = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy_with(sqlx::postgres::PgConnectOptions::new());
    closed.close().await;
    let semaphore = Arc::new(Semaphore::in_process());
    let broken = BackupScheduler::new(
        Arc::new(PgGovernanceStore::new(closed, ch, None)),
        Arc::clone(&semaphore),
    );
    let failed = broken.tick(&EnvSource::new(), true, Utc::now()).await;
    assert!(failed.is_err_and(|err| err.contains("the tick failed")));
    let lock = semaphore
        .lock(LockRequest::new(BACKUP_LOCK_NAMESPACE, BACKUP_LOCK_KEY))
        .await?;
    semaphore.release(&lock).await?;
    Ok(())
}
