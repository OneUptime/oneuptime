//! What the server setup checklist's Backups step reads of the backups the
//! Enterprise Edition makes, from Node's tables: the last backup
//! (`readLastBackup`), the schedule it is judged by
//! (`EnterpriseBackupSchedule.read`) and what the restore drills proved
//! (`EnterpriseRestoreDrills.read`).

use chrono::{DateTime, Duration, DurationRound, Utc};
use ou_admin::server_setup_backups::{
    evaluate_backups, read_backup_schedule, read_last_backup, read_restore_drills,
    with_restore_checks, BackupFacts, BackupFrequency, BackupMadeBy, BackupsStatus, LastBackup,
    RestoreChecks,
};
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::support::TestResult;

/// Now, to the microsecond PostgreSQL keeps.
fn now() -> DateTime<Utc> {
    let now = Utc::now();
    now.duration_trunc(Duration::microseconds(1)).unwrap_or(now)
}

/// A run of `kind` (`backup` or `drill`) that ended `status`, created at
/// `created_at` and finished at `finished_at`.
async fn run(
    pool: &PgPool,
    kind: &str,
    status: &str,
    created_at: DateTime<Utc>,
    finished_at: Option<DateTime<Utc>>,
    runner_state: Option<Value>,
    error: Option<&str>,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "BackupRun"
             ("version", "kind", "trigger", "status", "createdAt", "finishedAt", "runnerState", "error")
           VALUES (1, $1, 'schedule', $2, $3, $4, $5, $6)"#,
    )
    .bind(kind)
    .bind(status)
    .bind(created_at)
    .bind(finished_at)
    .bind(runner_state)
    .bind(error)
    .execute(pool)
    .await?;
    Ok(())
}

/// The newest backup that succeeded or failed is the last backup, on every
/// edition; one that runs still, or was deleted, is not.
#[tokio::test]
async fn the_last_backup_is_the_newest_that_ended() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    assert_eq!(read_last_backup(&pool).await?, None);

    let now = now();
    run(
        &pool,
        "backup",
        "succeeded",
        now - Duration::days(2),
        Some(now - Duration::days(2)),
        None,
        None,
    )
    .await?;
    run(
        &pool,
        "backup",
        "failed",
        now - Duration::days(1),
        Some(now - Duration::days(1)),
        None,
        Some("pg_dump: connection refused"),
    )
    .await?;
    // Newer, but still running, or a drill: neither is the last backup.
    run(&pool, "backup", "running", now, None, None, None).await?;
    run(&pool, "drill", "succeeded", now, Some(now), None, None).await?;
    assert_eq!(
        read_last_backup(&pool).await?,
        Some(LastBackup {
            succeeded: false,
            finished_at: Some(now - Duration::days(1)),
            error: Some("pg_dump: connection refused".to_string()),
        })
    );

    sqlx::query(r#"UPDATE "BackupRun" SET "deletedAt" = NOW() WHERE "status" = 'failed'"#)
        .execute(&pool)
        .await?;
    assert_eq!(
        read_last_backup(&pool).await?.map(|last| last.succeeded),
        Some(true)
    );
    Ok(())
}

/// The schedule is read only where the Enterprise Edition is loaded and a
/// master admin set backups up: how often, and when the next one runs - its
/// own time, or the retry of one a restart cut short, the sooner.
#[tokio::test]
async fn the_schedule_is_the_one_a_master_admin_set_up() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    assert_eq!(read_backup_schedule(&pool, true, true).await?, None);
    assert_eq!(read_restore_drills(&pool, true, true).await?, None);

    let now = now();
    sqlx::query(
        r#"INSERT INTO "BackupSetting"
             ("version", "destinationType", "isEnabled", "frequency", "nextBackupAt", "retryBackupAt")
           VALUES (1, 'local', true, 'every-6-hours', $1, $2)"#,
    )
    .bind(now + Duration::hours(5))
    .bind(now + Duration::minutes(10))
    .execute(&pool)
    .await?;
    // The Community Edition reads none.
    assert_eq!(read_backup_schedule(&pool, false, true).await?, None);
    let schedule = read_backup_schedule(&pool, true, false)
        .await?
        .ok_or("no schedule")?;
    assert!(schedule.is_enabled);
    assert!(!schedule.is_licensed);
    assert_eq!(schedule.frequency, BackupFrequency::Every6Hours);
    assert_eq!(schedule.next_backup_at, Some(now + Duration::minutes(10)));

    sqlx::query(r#"UPDATE "BackupSetting" SET "isEnabled" = false, "frequency" = 'monthly'"#)
        .execute(&pool)
        .await?;
    let schedule = read_backup_schedule(&pool, true, true)
        .await?
        .ok_or("no schedule")?;
    assert!(!schedule.is_enabled);
    // A frequency it does not know is daily.
    assert_eq!(schedule.frequency, BackupFrequency::Daily);
    // No drill ever ran, and none is scheduled: nothing to say of them.
    assert_eq!(read_restore_drills(&pool, true, true).await?, None);
    Ok(())
}

/// The restore drills say when one last passed and how long its restores
/// took, and a drill since that failed or could not run; scheduled while
/// drills and backups are on and the license includes backups.
#[tokio::test]
async fn the_restore_drills_say_what_they_proved() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    sqlx::query(
        r#"INSERT INTO "BackupSetting" ("version", "destinationType", "isEnabled", "isDrillEnabled")
           VALUES (1, 'local', true, true)"#,
    )
    .execute(&pool)
    .await?;
    // Scheduled, though none ran yet.
    assert_eq!(
        read_restore_drills(&pool, true, true).await?,
        Some(RestoreChecks {
            is_scheduled: true,
            ..RestoreChecks::default()
        })
    );
    assert_eq!(read_restore_drills(&pool, false, true).await?, None);

    let now = now();
    let first = now - Duration::days(20);
    let passed = now - Duration::days(6);
    let failed = now - Duration::days(1);
    run(
        &pool,
        "drill",
        "failed",
        first,
        Some(first),
        Some(json!({})),
        None,
    )
    .await?;
    run(
        &pool,
        "drill",
        "succeeded",
        passed,
        Some(passed),
        Some(json!({ "restoreSeconds": 95 })),
        None,
    )
    .await?;
    run(
        &pool,
        "drill",
        "failed",
        failed,
        Some(failed),
        Some(json!({ "couldNotRun": true })),
        None,
    )
    .await?;
    // One running still says nothing.
    run(&pool, "drill", "running", now, None, None, None).await?;
    assert_eq!(
        read_restore_drills(&pool, true, true).await?,
        Some(RestoreChecks {
            is_scheduled: true,
            first_at: Some(first),
            passed: Some((passed, Some(95))),
            not_passed: Some((failed, true)),
        })
    );
    // Without the license nothing queues them: not scheduled, but what they proved stands.
    let unlicensed = read_restore_drills(&pool, true, false)
        .await?
        .ok_or("no drills")?;
    assert!(!unlicensed.is_scheduled);
    assert_eq!(unlicensed.passed, Some((passed, Some(95))));

    // A drill that passed since says nothing of the one that failed before it.
    let again = now - Duration::hours(1);
    run(&pool, "drill", "succeeded", again, Some(again), None, None).await?;
    let drills = read_restore_drills(&pool, true, true)
        .await?
        .ok_or("no drills")?;
    assert_eq!(drills.passed, Some((again, None)));
    assert_eq!(drills.not_passed, None);
    Ok(())
}

/// The step judges a backup the server made by the schedule that made it,
/// and says what its drills proved, from what these read.
#[tokio::test]
async fn a_scheduled_backup_is_judged_from_the_tables() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let now = now();
    let finished = now - Duration::hours(3);
    run(
        &pool,
        "backup",
        "succeeded",
        finished,
        Some(finished),
        None,
        None,
    )
    .await?;
    run(
        &pool,
        "drill",
        "succeeded",
        finished,
        Some(finished),
        Some(json!({ "restoreSeconds": 30 })),
        None,
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "BackupSetting"
             ("version", "destinationType", "isEnabled", "isDrillEnabled", "frequency", "nextBackupAt")
           VALUES (1, 'local', true, true, 'daily', $1)"#,
    )
    .bind(now + Duration::hours(21))
    .execute(&pool)
    .await?;
    let facts = BackupFacts {
        last_backup: read_last_backup(&pool).await?,
        schedule: read_backup_schedule(&pool, true, true).await?,
        restore_drills: read_restore_drills(&pool, true, true).await?,
        has_scheduled_backups: true,
        ..BackupFacts::default()
    };
    let check = with_restore_checks(evaluate_backups(&facts, now), &facts, now);
    assert_eq!(check.status, BackupsStatus::Done);
    assert_eq!(check.made_by, Some(BackupMadeBy::Schedule));
    assert_eq!(check.time, Some(finished));
    assert_eq!(check.next_backup_at, Some(now + Duration::hours(21)));
    assert_eq!(
        check.restore_checks.and_then(|checks| checks.passed),
        Some((finished, Some(30)))
    );

    // A master admin turned scheduled backups off: out of date, and why.
    sqlx::query(r#"UPDATE "BackupSetting" SET "isEnabled" = false"#)
        .execute(&pool)
        .await?;
    let facts = BackupFacts {
        schedule: read_backup_schedule(&pool, true, true).await?,
        ..facts
    };
    let check = evaluate_backups(&facts, now);
    assert_eq!(check.status, BackupsStatus::Stale);
    assert_eq!(
        check.schedule_stop.map(|stop| stop.as_str()),
        Some("turned-off")
    );
    Ok(())
}
