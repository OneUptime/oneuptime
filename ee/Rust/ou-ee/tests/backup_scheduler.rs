//! `Backup:RunBackups` (#14512), as Node's `BackupScheduler` ran it: the tick queues the
//! scheduled backup once it is due and starts it, then returns; the backup goes on in the
//! worker - holding the backup lock, saying it is alive. A run whose worker stopped is failed
//! and a scheduled one runs again ten minutes later; another worker's lock, a master admin's
//! cancel and a license without backups are honoured. What the runs themselves do is in
//! `backup_runs.rs`, `restore_runs.rs` and `restore_drills.rs`.

#[path = "support/backups.rs"]
mod backups;
#[path = "support/fake_clickhouse.rs"]
mod fake_clickhouse;
#[path = "support/object_storage.rs"]
mod object_storage;
#[path = "support/postgres_tools.rs"]
mod postgres_tools;

use backups::{Installation, TestResult};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use fake_clickhouse::status;
use fred::prelude::ClientLike;
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_config::EnvSource;
use ou_db_ch::client::{ClickHouseClient, ClickHouseConfig};
use ou_ee::backup_engine::BACKUP_LICENSE_REQUIRED_MESSAGE;
use ou_ee::backup_scheduler::{BackupScheduler, BACKUP_LOCK_KEY, BACKUP_LOCK_NAMESPACE};
use ou_ee::backup_store::{BACKUP_CANCELLED_BEFORE_START_MESSAGE, SCHEDULED_RETRY_STATE_KEY};
use ou_ee::pg_governance::PgGovernanceStore;
use ou_ee::workers::enterprise_job_catalog;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// A moment `minutes` from now, as the settings keep it.
fn in_minutes(minutes: i64) -> Value {
    json!(Utc::now() + ChronoDuration::minutes(minutes))
}

/// A run's kind, trigger and status.
fn run(kind: &str, trigger: &str, status: &str) -> (String, String, String) {
    (kind.to_string(), trigger.to_string(), status.to_string())
}

/// `pg_dump` takes `seconds`.
fn slow_dump(acme: &Installation, seconds: u32) -> std::io::Result<()> {
    acme.tools.write(
        "pg_dump",
        &format!(
            r#"
[ "$1" = "--version" ] && echo "pg_dump (PostgreSQL) 18.1" && exit 0
sleep {seconds}
printf 'PGDMP whole'
"#
        ),
    )
}

/// Has the database take no run that is queued, or take them again.
async fn refuse_runs(pool: &PgPool, is_refused: bool) -> Result<(), sqlx::Error> {
    let sql = match is_refused {
        true => {
            r#"ALTER TABLE "BackupRun" ADD CONSTRAINT refused CHECK (status <> 'queued') NOT VALID"#
        }
        false => r#"ALTER TABLE "BackupRun" DROP CONSTRAINT refused"#,
    };
    sqlx::query(sql).execute(pool).await.map(|_| ())
}

async fn heartbeat(pool: &PgPool, id: Uuid) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "heartbeatAt" FROM "BackupRun" WHERE _id = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn a_due_scheduled_backup_goes_on_after_the_tick_that_started_it() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    acme.change_schedule(json!({ "nextBackupAt": in_minutes(-1) }))
        .await?;
    slow_dump(&acme, 2)?;
    assert!(format!("{:?}", acme.scheduler).contains("BackupScheduler"));
    let spec = enterprise_job_catalog()
        .iter()
        .find(|spec| spec.name == "Backup:RunBackups")
        .ok_or("no Backup:RunBackups")?;
    assert!(
        spec.timeout_ms <= 4 * 60 * 1000,
        "a tick never holds a backup"
    );

    // The tick queues the scheduled backup, starts it and returns while it runs.
    let ticked = acme.tick().await?.summary;
    assert!(ticked.contains("queued the scheduled backup"), "{ticked}");
    assert!(ticked.contains("started run"), "{ticked}");
    assert_eq!(
        acme.runs().await?,
        vec![run("backup", "scheduled", "running")]
    );
    let id = acme.scheduler.current_run_id().ok_or("a run")?;

    // The next tick, while it runs, leaves it alone; it says it is alive.
    let busy = acme.tick().await?.summary;
    assert!(busy.contains("a run is going on in this worker"), "{busy}");
    let started_at = acme.run(id).await?.started_at;
    let mut alive = false;
    while !alive && acme.scheduler.current_run_id().is_some() {
        tokio::time::sleep(Duration::from_millis(50)).await;
        alive = heartbeat(&pool, id).await? > started_at;
    }
    assert!(alive, "the run's heartbeat moves while it runs");
    acme.scheduler.wait_for_current_run().await;
    let done = acme.run(id).await?;
    assert_eq!(done.status, "succeeded", "{done:?}");
    let name = done.name.ok_or("a name")?;
    assert!(acme
        .storage
        .keys()
        .contains(&format!("oneuptime/{name}/manifest.json")));

    // The schedule moved on: the next backup is at 02:00.
    let next = acme.scheduled("nextBackupAt").await?.ok_or("a next one")?;
    assert!(next > Utc::now() && next < Utc::now() + ChronoDuration::days(1));
    assert_eq!(next.format("%H:%M").to_string(), "02:00");
    let idle = acme.tick().await?;
    assert_eq!(idle.records_processed, 0, "{}", idle.summary);
    assert_eq!(acme.runs().await?.len(), 1);
    // Nothing runs in this worker: there is nothing to wait for.
    assert_eq!(acme.scheduler.current_run_id(), None);
    acme.scheduler.wait_for_current_run().await;
    Ok(())
}

#[tokio::test]
async fn settings_without_a_next_backup_get_one_and_back_up_when_it_comes() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    acme.change_schedule(json!({ "nextBackupAt": null }))
        .await?;
    let first = acme.tick().await?.summary;
    assert_eq!(first, "nothing was due");
    let next = acme.scheduled("nextBackupAt").await?;
    assert!(next.is_some_and(|at| at > Utc::now()));
    // Its time comes.
    acme.change_schedule(json!({ "nextBackupAt": in_minutes(-1) }))
        .await?;
    acme.run_next().await?;
    assert_eq!(
        acme.runs().await?,
        vec![run("backup", "scheduled", "succeeded")]
    );
    Ok(())
}

#[tokio::test]
async fn without_a_license_that_includes_backups_none_is_queued_or_started() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    acme.change_schedule(
        json!({ "nextBackupAt": in_minutes(-1), "isDrillEnabled": true,
                                  "nextDrillAt": in_minutes(-1) }),
    )
    .await?;
    let manual = acme.queue_backup(false).await?;
    let ticked = acme.unlicensed().await?.tick().await?.summary;
    assert_eq!(ticked, "refused 1 queued run(s) before they started");
    // Neither the scheduled backup nor the drill was queued.
    assert_eq!(acme.runs().await?, vec![run("backup", "manual", "failed")]);
    assert_eq!(
        acme.run(manual).await?.error(),
        BACKUP_LICENSE_REQUIRED_MESSAGE
    );
    assert_eq!(acme.scheduled("nextDrillAt").await?, None);
    assert!(acme.storage.keys().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_scheduled_backup_a_restart_cut_short_runs_again_once() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    // A scheduled backup whose worker stopped five minutes ago.
    let stop = |id: Uuid| {
        sqlx::query(
            r#"UPDATE "BackupRun" SET status = 'running', trigger = 'scheduled',
                   "startedAt" = NOW() - INTERVAL '5 minutes',
                   "heartbeatAt" = NOW() - INTERVAL '5 minutes'
               WHERE _id = $1"#,
        )
        .bind(id)
        .execute(&pool)
    };
    let cut_short = acme.queue_backup(false).await?;
    stop(cut_short).await?;
    let ticked = acme.tick().await?.summary;
    assert_eq!(ticked, "failed 1 run(s) whose worker stopped");
    let error = acme.run(cut_short).await?.error().to_string();
    let retry_at = acme.scheduled("retryBackupAt").await?.ok_or("a retry")?;
    assert!(
        error.ends_with(&format!(
            " It runs again at {} UTC.",
            retry_at.format("%H:%M")
        )),
        "{error}"
    );
    let wait = retry_at - Utc::now();
    assert!(wait > ChronoDuration::minutes(9) && wait <= ChronoDuration::minutes(10));

    // The retry comes; the schedule stays as it is.
    let next = acme.setting("nextBackupAt").await?;
    acme.change_schedule(json!({ "retryBackupAt": in_minutes(-1) }))
        .await?;
    acme.tick().await?;
    let retry = acme.scheduler.current_run_id().ok_or("the retry")?;
    assert_eq!(
        acme.run(retry).await?.runner_state,
        Some(json!({ SCHEDULED_RETRY_STATE_KEY: true }))
    );
    acme.scheduler.wait_for_current_run().await;
    assert_eq!(acme.run(retry).await?.status, "succeeded");
    assert_eq!(acme.setting("nextBackupAt").await?, next);
    assert_eq!(acme.setting("retryBackupAt").await?, Value::Null);

    // Cut short again, before its manifest was written: it waits for the schedule.
    let name = acme.run(retry).await?.name.ok_or("a name")?;
    acme.storage
        .remove(&format!("oneuptime/{name}/manifest.json"));
    stop(retry).await?;
    acme.tick().await?;
    let error = acme.run(retry).await?.error().to_string();
    assert!(
        error.ends_with(" The next backup runs on the schedule."),
        "{error}"
    );
    assert_eq!(acme.setting("retryBackupAt").await?, Value::Null);
    Ok(())
}

/// The next backup's time is set, and a retry that waits is taken away, with the run that is
/// queued (#18842). Where that run cannot be written, the backup is still due.
#[tokio::test]
async fn a_backup_that_could_not_be_queued_is_queued_by_the_next_tick() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    acme.change_schedule(json!({ "nextBackupAt": in_minutes(-1),
                                  "retryBackupAt": in_minutes(-2) }))
        .await?;
    let next = acme.setting("nextBackupAt").await?;
    let retry = acme.setting("retryBackupAt").await?;

    refuse_runs(&pool, true).await?;
    assert!(acme.tick().await.is_err());
    assert_eq!(acme.setting("nextBackupAt").await?, next);
    assert_eq!(acme.setting("retryBackupAt").await?, retry);
    assert!(acme.runs().await?.is_empty());

    refuse_runs(&pool, false).await?;
    let ticked = acme.run_next().await?.summary;
    assert!(ticked.contains("queued the scheduled backup"), "{ticked}");
    assert_eq!(
        acme.runs().await?,
        [run("backup", "scheduled", "succeeded")]
    );
    assert!(acme.scheduled("nextBackupAt").await? > Some(Utc::now()));
    assert_eq!(acme.setting("retryBackupAt").await?, Value::Null);
    Ok(())
}

#[tokio::test]
async fn another_worker_holding_the_backup_lock_runs_the_tick() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    acme.change_schedule(json!({ "nextBackupAt": in_minutes(-1) }))
        .await?;
    let held = acme
        .semaphore
        .lock(LockRequest::new(BACKUP_LOCK_NAMESPACE, BACKUP_LOCK_KEY))
        .await?;
    let ticked = acme.tick().await?.summary;
    assert!(
        ticked.contains("another worker holds the backup lock"),
        "{ticked}"
    );
    assert!(acme.runs().await?.is_empty());
    acme.semaphore.release(&held).await?;
    Ok(())
}

#[tokio::test]
async fn a_cancelled_backup_stops_and_keeps_nothing_once_clickhouse_is_done_writing() -> TestResult
{
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(true).await?;
    let cancel = |id: Uuid| {
        sqlx::query(r#"UPDATE "BackupRun" SET "cancelRequestedAt" = NOW() WHERE _id = $1"#)
            .bind(id)
            .execute(&pool)
    };
    // A dump that would take a minute: the cancel stops it.
    slow_dump(&acme, 60)?;
    let id = acme.queue_backup(true).await?;
    acme.tick().await?;
    cancel(id).await?;
    let asked = std::time::Instant::now();
    acme.scheduler.wait_for_current_run().await;
    assert!(
        asked.elapsed() < Duration::from_secs(30),
        "the cancel stops the dump"
    );
    let cancelled = acme.run(id).await?;
    assert_eq!(cancelled.status, "cancelled");
    assert_eq!(
        cancelled.error(),
        "The backup was cancelled. Nothing it wrote was kept."
    );
    assert!(acme.storage.keys().is_empty());

    // ClickHouse does not stop for a cancel: what it wrote until it was done is deleted too.
    slow_dump(&acme, 0)?;
    let mut answers = vec![vec![status("CREATING_BACKUP", "", 1, 500)]; 15];
    answers.push(vec![status("BACKUP_CREATED", "", 2, 18)]);
    acme.clickhouse.script(answers);
    let id = acme.queue_backup(true).await?;
    acme.tick().await?;
    while acme.run(id).await?.postgres_size_in_bytes.is_none()
        && acme.scheduler.current_run_id().is_some()
    {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    cancel(id).await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    let going_on = acme.run(id).await?;
    assert_eq!(going_on.status, "running", "{going_on:?}");
    let name = going_on.name.ok_or("a name")?;
    acme.storage
        .write(&format!("oneuptime/{name}/clickhouse/data/1.bin"), "late");
    acme.scheduler.wait_for_current_run().await;
    let cancelled = acme.run(id).await?;
    assert_eq!(cancelled.status, "cancelled", "{cancelled:?}");
    let steps: Vec<String> = cancelled
        .steps()
        .into_iter()
        .map(|(_, status)| status)
        .collect();
    assert_eq!(
        steps,
        ["succeeded", "succeeded", "succeeded", "skipped", "skipped"]
    );
    assert!(acme.storage.keys().is_empty());
    Ok(())
}

#[tokio::test]
async fn the_weekly_restore_drill_follows_the_backups_and_restores_the_newest() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    // Nothing is set up, or drills are off: none is due.
    acme.tick().await?;
    acme.set_up_backups(false).await?;
    acme.tick().await?;
    assert_eq!(acme.scheduled("nextDrillAt").await?, None);
    // Drills turned on: the first drill is set for the schedule's day and time.
    acme.change_schedule(json!({ "isDrillEnabled": true }))
        .await?;
    acme.tick().await?;
    let next = acme.scheduled("nextDrillAt").await?.ok_or("a next one")?;
    assert!(next > Utc::now());
    assert_eq!(next.format("%a %H:%M").to_string(), "Sun 02:00");
    acme.tick().await?;
    assert_eq!(acme.scheduled("nextDrillAt").await?, Some(next));

    // Due while another worker makes a backup: it waits for it.
    let due = || acme.change_schedule(json!({ "nextDrillAt": in_minutes(-1) }));
    due().await?;
    let other = acme.queue_backup(false).await?;
    let mark = |status: &'static str| {
        sqlx::query(
            r#"UPDATE "BackupRun" SET status = $2, "startedAt" = NOW(), "heartbeatAt" = NOW()
               WHERE _id = $1"#,
        )
        .bind(other)
        .bind(status)
        .execute(&pool)
    };
    mark("running").await?;
    assert_eq!(acme.tick().await?.summary, "nothing was due");
    mark("failed").await?;
    // Due with no backup at the destination, or a destination that cannot be read: skipped, the
    // next drill a week on.
    assert_eq!(acme.tick().await?.summary, "nothing was due");
    assert!(acme
        .scheduled("nextDrillAt")
        .await?
        .is_some_and(|at| at > Utc::now()));
    let unreadable = r#"UPDATE "BackupSetting" SET secrets = 'enc:v2:not one'"#;
    let secrets = acme.setting("secrets").await?;
    sqlx::query(unreadable).execute(&pool).await?;
    due().await?;
    assert_eq!(acme.tick().await?.summary, "nothing was due");
    sqlx::query(r#"UPDATE "BackupSetting" SET secrets = $1"#)
        .bind(secrets.as_str())
        .execute(&pool)
        .await?;

    // A backup is made; the drill due then restores it, and finds what it counted.
    let Some((_held_db, held_pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let held = postgres_tools::database_of(&held_pool);
    held_pool.close().await;
    acme.tools.every_dump_holds(&held);
    assert_eq!(acme.back_up(false).await?.status, "succeeded");
    due().await?;
    // The drill cannot be queued: it is still due (#18842).
    let due_at = acme.scheduled("nextDrillAt").await?;
    refuse_runs(&pool, true).await?;
    assert!(acme.tick().await.is_err());
    assert_eq!(acme.scheduled("nextDrillAt").await?, due_at);
    refuse_runs(&pool, false).await?;
    let drilled = acme.run_next().await?.summary;
    assert!(
        drilled.contains("queued the weekly restore drill"),
        "{drilled}"
    );
    let why: Vec<Option<String>> =
        sqlx::query_scalar(r#"SELECT error FROM "BackupRun" WHERE kind = 'drill'"#)
            .fetch_all(&pool)
            .await?;
    assert_eq!(
        acme.runs().await?.last(),
        Some(&run("drill", "scheduled", "succeeded")),
        "{why:?}"
    );
    // Drills turned off: the next drill's time is forgotten.
    acme.change_schedule(json!({ "isDrillEnabled": false }))
        .await?;
    acme.tick().await?;
    assert_eq!(acme.scheduled("nextDrillAt").await?, None);
    Ok(())
}

#[tokio::test]
async fn backups_turned_off_drop_the_retry_and_queued_runs_go_as_their_master_admin_asked(
) -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    acme.change_schedule(json!({ "isEnabled": false, "nextBackupAt": in_minutes(-1),
                                  "retryBackupAt": in_minutes(-1) }))
        .await?;
    // One cancelled while it waited, one a master admin queued with Back up now.
    let cancelled = acme.queue_backup(false).await?;
    sqlx::query(r#"UPDATE "BackupRun" SET "cancelRequestedAt" = NOW() WHERE _id = $1"#)
        .bind(cancelled)
        .execute(&pool)
        .await?;
    let manual = acme.queue_backup(false).await?;
    let ticked = acme.run_next().await?.summary;
    assert!(
        ticked.starts_with("refused 1 queued run(s) before they started; started run "),
        "backups are off: {ticked}"
    );
    // Turning backups on starts the schedule from then.
    assert_eq!(acme.setting("retryBackupAt").await?, Value::Null);
    let cancelled = acme.run(cancelled).await?;
    assert_eq!(cancelled.status, "cancelled");
    assert_eq!(cancelled.error(), BACKUP_CANCELLED_BEFORE_START_MESSAGE);
    assert_eq!(acme.run(manual).await?.status, "succeeded");
    // Still off, with no retry waiting and no run going on: nothing to do.
    assert_eq!(acme.tick().await?.summary, "nothing was due");

    // Turned on again and due while a backup waits to start: that backup stands for it.
    acme.change_schedule(json!({ "isEnabled": true })).await?;
    let waiting = acme.queue_backup(false).await?;
    let stood_for = acme.run_next().await?.summary;
    assert!(
        !stood_for.contains("queued the scheduled backup"),
        "{stood_for}"
    );
    assert_eq!(acme.run(waiting).await?.status, "succeeded");
    assert!(acme
        .runs()
        .await?
        .iter()
        .all(|(_, trigger, _)| trigger == "manual"));
    Ok(())
}

#[tokio::test]
async fn a_run_that_moved_on_meanwhile_is_left_as_it_is() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    let stale = acme.queue_backup(false).await?;
    sqlx::query(r#"UPDATE "BackupRun" SET status = 'running' WHERE _id = $1"#)
        .bind(stale)
        .execute(&pool)
        .await?;
    // As if its worker changed its status just before the tick did.
    for statement in [
        r#"CREATE FUNCTION moved_on() RETURNS trigger AS $$
           BEGIN
             IF NEW.status <> OLD.status THEN RETURN NULL; END IF;
             RETURN NEW;
           END $$ LANGUAGE plpgsql"#,
        r#"CREATE TRIGGER moved_on BEFORE UPDATE ON "BackupRun"
           FOR EACH ROW EXECUTE FUNCTION moved_on()"#,
    ] {
        sqlx::query(statement).execute(&pool).await?;
    }
    assert_eq!(acme.tick().await?.summary, "nothing was due");
    assert_eq!(acme.run(stale).await?.status, "running");
    Ok(())
}

#[tokio::test]
async fn a_run_nobody_can_cancel_any_more_goes_on_to_its_end() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let acme = Installation::new(&pool).await?;
    acme.set_up_backups(false).await?;
    slow_dump(&acme, 1)?;
    let id = acme.queue_backup(false).await?;
    let (claimed, _) = acme.store.claim_next_backup_run(true, Utc::now()).await?;
    let claimed = claimed.ok_or("the queued run")?;
    let (heartbeat, cancel) = tokio::sync::watch::channel(false);
    drop(heartbeat);
    acme.store
        .execute_backup_run(claimed, acme.env(), Duration::from_millis(50), &cancel)
        .await?;
    assert_eq!(acme.run(id).await?.status, "succeeded");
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
