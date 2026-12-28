//! The two clocks of a packet capture, as Node's `PacketCaptureSqlPostgres.test.ts` and
//! `SweepPacketCaptures.test.ts` pin them: the stale sweep fails what nobody will finish, with
//! the reason, and the retention sweep deletes captures past the retention period with their
//! files, a batch at a time, each capture with its file.

use crate::support::{deps, keyless, logged_while, renamed_deps, run_job, TestResult};
use chrono::{DateTime, Duration, Utc};
use ou_domain_core::infra_jobs::packet_capture::{
    delete_expired_captures, fail_stale_captures, DELETE_EXPIRED_CAPTURES, FAIL_STALE_CAPTURES,
    HEARTBEAT_TIMEOUT_MESSAGE, PACKET_CAPTURE_PICKUP_TIMEOUT_IN_MINUTES, PICKUP_TIMEOUT_MESSAGE,
    UPLOAD_TIMEOUT_MESSAGE,
};
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry, JobKind};
use ou_workers::cron::HandlerError;
use ou_workers::queues::QueueName;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

/// A capture as Node's test writes one (`insertCapture`): Pending, of a minute's duration, on
/// `eth0`, written `created` minutes ago and last written `updated` minutes ago.
#[derive(Debug, Clone, Copy)]
struct Capture {
    status: &'static str,
    created: i64,
    updated: Option<i64>,
    started: Option<i64>,
    max_duration_in_seconds: i32,
    deleted: bool,
    file: Option<Uuid>,
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            status: "Pending",
            created: 0,
            updated: None,
            started: None,
            max_duration_in_seconds: 60,
            deleted: false,
            file: None,
        }
    }
}

/// `minutes` before `now`.
fn ago(now: DateTime<Utc>, minutes: i64) -> DateTime<Utc> {
    now - Duration::minutes(minutes)
}

/// Writes `capture`, as of `now`, and says which it is.
async fn insert_capture(
    conn: &mut PgConnection,
    now: DateTime<Utc>,
    capture: Capture,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "PacketCapture"
            ("projectId", "probeId", "status", "interfaceName", "bpfFilter",
             "maxDurationInSeconds", "maxPackets", "maxFileSizeInMB",
             "createdAt", "updatedAt", "startedAt", "deletedAt", "fileId", "version")
           VALUES (gen_random_uuid(), gen_random_uuid(), $1, 'eth0', 'port 53', $2, 100000, 10,
                   $3, $4, $5, $6, $7, 1)
           RETURNING "_id""#,
    )
    .bind(capture.status)
    .bind(capture.max_duration_in_seconds)
    .bind(ago(now, capture.created))
    .bind(ago(now, capture.updated.unwrap_or(capture.created)))
    .bind(capture.started.map(|minutes| ago(now, minutes)))
    .bind(capture.deleted.then_some(now))
    .bind(capture.file)
    .fetch_one(conn)
    .await
}

/// A capture's file (`insertFile`).
async fn insert_file(conn: &mut PgConnection) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "File" ("name", "file", "fileType", "slug", "isPublic", "projectId",
             "version")
           VALUES ('capture.pcap', '\x010203'::bytea, 'application/vnd.tcpdump.pcap',
                   'capture-pcap', false, gen_random_uuid(), 1)
           RETURNING "_id""#,
    )
    .fetch_one(conn)
    .await
}

/// A capture's status and the reason it has it, or `None` once it is gone.
async fn capture(pool: &PgPool, id: Uuid) -> Result<Option<(String, Option<String>)>, sqlx::Error> {
    sqlx::query_as(r#"SELECT "status", "statusMessage" FROM "PacketCapture" WHERE "_id" = $1"#)
        .bind(id)
        .fetch_optional(pool)
        .await
}

/// A failed capture, as the sweep fails one: Failed, with `reason`.
fn failed_with(reason: &str) -> Option<(String, Option<String>)> {
    Some(("Failed".to_string(), Some(reason.to_string())))
}

/// Every file left, sorted.
async fn files(pool: &PgPool) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "_id" FROM "File" ORDER BY "_id""#)
        .fetch_all(pool)
        .await
}

async fn count_captures(pool: &PgPool) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT COUNT(*) FROM "PacketCapture""#)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn the_jobs_are_node_s_and_both_run_on_a_server() -> TestResult {
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_core::register_executors(&mut registry, &deps(&pool));
    // RunCron's options: every minute and every hour, neither on startup, on the Worker
    // queue with the default time limit.
    for (job, schedule) in [
        (FAIL_STALE_CAPTURES, "* * * * *"),
        (DELETE_EXPIRED_CAPTURES, "0 * * * *"),
    ] {
        let spec = find_job_spec(job, false).ok_or("the catalog has the job")?;
        assert!(registry.runs(spec), "{job}");
        assert_eq!(
            spec.kind,
            JobKind::ScheduledCron {
                schedule,
                dev_schedule: None,
                run_on_startup: false
            }
        );
        assert_eq!(spec.queue, QueueName::Worker);
        assert_eq!(spec.timeout_ms, 300_000);
    }
    Ok(())
}

#[test]
fn the_pickup_reason_names_the_pickup_timeout() {
    assert!(PICKUP_TIMEOUT_MESSAGE.contains(&format!(
        "within {PACKET_CAPTURE_PICKUP_TIMEOUT_IN_MINUTES} minutes."
    )));
}

#[tokio::test]
async fn the_stale_sweep_fails_what_nobody_will_finish_with_the_reason_and_leaves_the_rest(
) -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    let not_picked_up = insert_capture(
        &mut rows,
        now,
        Capture {
            created: 6,
            ..Capture::default()
        },
    )
    .await?;
    let waiting = insert_capture(
        &mut rows,
        now,
        Capture {
            created: 1,
            ..Capture::default()
        },
    )
    .await?;
    let running = Capture {
        status: "Running",
        updated: Some(0),
        ..Capture::default()
    };
    let silent = insert_capture(
        &mut rows,
        now,
        Capture {
            started: Some(4),
            updated: Some(3),
            max_duration_in_seconds: 1800,
            ..running
        },
    )
    .await?;
    let past_deadline = insert_capture(
        &mut rows,
        now,
        Capture {
            started: Some(12),
            ..running
        },
    )
    .await?;
    let healthy = insert_capture(
        &mut rows,
        now,
        Capture {
            started: Some(5),
            max_duration_in_seconds: 1800,
            ..running
        },
    )
    .await?;
    let uploading = insert_capture(
        &mut rows,
        now,
        Capture {
            started: Some(9),
            ..running
        },
    )
    .await?;
    let deleted_stale = insert_capture(
        &mut rows,
        now,
        Capture {
            created: 30,
            deleted: true,
            ..Capture::default()
        },
    )
    .await?;

    assert_eq!(
        fail_stale_captures(&pool, HEARTBEAT_TIMEOUT_MESSAGE, now).await?,
        3
    );

    assert_eq!(
        capture(&pool, not_picked_up).await?,
        failed_with(PICKUP_TIMEOUT_MESSAGE)
    );
    assert_eq!(
        capture(&pool, silent).await?,
        failed_with(HEARTBEAT_TIMEOUT_MESSAGE)
    );
    assert_eq!(
        capture(&pool, past_deadline).await?,
        failed_with(UPLOAD_TIMEOUT_MESSAGE)
    );
    for id in [waiting, deleted_stale] {
        assert_eq!(
            capture(&pool, id).await?.map(|row| row.0),
            Some("Pending".into())
        );
    }
    for id in [healthy, uploading] {
        assert_eq!(
            capture(&pool, id).await?.map(|row| row.0),
            Some("Running".into())
        );
    }
    // A failed capture is finished, and was written now.
    let (completed, written): (Option<DateTime<Utc>>, DateTime<Utc>) = sqlx::query_as(
        r#"SELECT "completedAt", "updatedAt" FROM "PacketCapture" WHERE "_id" = $1"#,
    )
    .bind(silent)
    .fetch_one(&pool)
    .await?;
    assert_eq!(completed, Some(written));
    assert!(written > ago(now, 1));

    // A second run finds nothing more to fail.
    assert_eq!(
        fail_stale_captures(&pool, HEARTBEAT_TIMEOUT_MESSAGE, now).await?,
        0
    );
    Ok(())
}

#[tokio::test]
async fn a_capture_its_probe_stopped_naming_is_failed_with_the_reason_it_is_given() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    let silent = insert_capture(
        &mut rows,
        now,
        Capture {
            status: "Running",
            started: Some(4),
            updated: Some(3),
            max_duration_in_seconds: 1800,
            ..Capture::default()
        },
    )
    .await?;
    // The heartbeat reason as an installation named Acme Watch writes it.
    let renamed = "The probe stopped reporting on this capture. It may have restarted or lost its connection to Acme Watch.";
    assert_eq!(fail_stale_captures(&pool, renamed, now).await?, 1);
    assert_eq!(capture(&pool, silent).await?, failed_with(renamed));
    Ok(())
}

#[tokio::test]
async fn the_retention_sweep_deletes_expired_captures_with_their_files_and_keeps_the_rest(
) -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    let old_file = insert_file(&mut rows).await?;
    let new_file = insert_file(&mut rows).await?;
    let completed = Capture {
        status: "Completed",
        ..Capture::default()
    };
    let expired = insert_capture(
        &mut rows,
        now,
        Capture {
            created: 8 * 24 * 60,
            file: Some(old_file),
            ..completed
        },
    )
    .await?;
    let expired_deleted = insert_capture(
        &mut rows,
        now,
        Capture {
            created: 8 * 24 * 60,
            deleted: true,
            ..Capture::default()
        },
    )
    .await?;
    let kept = insert_capture(
        &mut rows,
        now,
        Capture {
            created: 6 * 24 * 60,
            file: Some(new_file),
            ..completed
        },
    )
    .await?;

    assert_eq!(delete_expired_captures(&pool, now).await?, 2);
    assert_eq!(capture(&pool, expired).await?, None);
    assert_eq!(capture(&pool, expired_deleted).await?, None);
    assert!(capture(&pool, kept).await?.is_some());
    assert_eq!(files(&pool).await?, [new_file]);
    Ok(())
}

#[tokio::test]
async fn the_retention_sweep_works_through_a_backlog_a_batch_at_a_time() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    // One more than a batch: the first batch is full, so a second one is read.
    for minutes in 0..201 {
        insert_capture(
            &mut rows,
            now,
            Capture {
                created: 8 * 24 * 60 + minutes,
                ..Capture::default()
            },
        )
        .await?;
    }
    let kept = insert_capture(
        &mut rows,
        now,
        Capture {
            created: 6 * 24 * 60,
            ..Capture::default()
        },
    )
    .await?;
    assert_eq!(delete_expired_captures(&pool, now).await?, 201);
    assert_eq!(count_captures(&pool).await?, 1);
    assert!(capture(&pool, kept).await?.is_some());
    Ok(())
}

#[tokio::test]
async fn a_file_something_else_holds_refuses_its_delete_and_the_whole_batch_stays() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    // A table holding a file, as Node's test makes one: its key refuses the file's delete.
    sqlx::query(
        r#"CREATE TABLE "FileHolder" ("_id" uuid PRIMARY KEY,
             "fileId" uuid NOT NULL REFERENCES "File"("_id"))"#,
    )
    .execute(&pool)
    .await?;
    let held_file = insert_file(&mut rows).await?;
    let other_file = insert_file(&mut rows).await?;
    let completed = Capture {
        status: "Completed",
        ..Capture::default()
    };
    let held = insert_capture(
        &mut rows,
        now,
        Capture {
            created: 9 * 24 * 60,
            file: Some(held_file),
            ..completed
        },
    )
    .await?;
    let other = insert_capture(
        &mut rows,
        now,
        Capture {
            created: 8 * 24 * 60,
            file: Some(other_file),
            ..completed
        },
    )
    .await?;
    sqlx::query(r#"INSERT INTO "FileHolder" ("_id", "fileId") VALUES (gen_random_uuid(), $1)"#)
        .bind(held_file)
        .execute(&pool)
        .await?;

    let refused = delete_expired_captures(&pool, now).await;
    let Err(error) = refused else {
        return Err(format!("the held file was deleted: {refused:?}").into());
    };
    assert!(
        error
            .to_string()
            .contains("violates foreign key constraint"),
        "{error}"
    );
    // Nothing of the batch committed: no capture lost its file, no file its capture.
    assert!(capture(&pool, held).await?.is_some());
    assert!(capture(&pool, other).await?.is_some());
    let mut both = vec![held_file, other_file];
    both.sort();
    assert_eq!(files(&pool).await?, both);

    // Let go, the next sweep deletes both, with their files.
    sqlx::query(r#"DELETE FROM "FileHolder""#)
        .execute(&pool)
        .await?;
    assert_eq!(delete_expired_captures(&pool, now).await?, 2);
    assert_eq!(count_captures(&pool).await?, 0);
    assert_eq!(files(&pool).await?, Vec::<Uuid>::new());
    Ok(())
}

#[tokio::test]
async fn two_retention_sweeps_at_once_delete_each_capture_and_file_once() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    for minutes in 0..30 {
        let file = insert_file(&mut rows).await?;
        insert_capture(
            &mut rows,
            now,
            Capture {
                status: "Completed",
                created: 8 * 24 * 60 + minutes,
                file: Some(file),
                ..Capture::default()
            },
        )
        .await?;
    }
    let (first, second) = tokio::join!(
        delete_expired_captures(&pool, now),
        delete_expired_captures(&pool, now)
    );
    assert_eq!(first? + second?, 30);
    assert_eq!(count_captures(&pool).await?, 0);
    assert_eq!(files(&pool).await?, Vec::<Uuid>::new());
    Ok(())
}

#[tokio::test]
async fn the_retention_job_says_how_many_it_deleted_and_nothing_when_there_was_nothing(
) -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = deps(&pool);

    // Nothing to do: nothing is said.
    let (expired, lines) = logged_while(run_job(&deps, DELETE_EXPIRED_CAPTURES)).await?;
    assert_eq!(expired??.records_processed, 0);
    assert_eq!(lines, Vec::<String>::new());

    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    for _ in 0..2 {
        insert_capture(
            &mut rows,
            now,
            Capture {
                created: 8 * 24 * 60,
                ..Capture::default()
            },
        )
        .await?;
    }
    let (expired, lines) = logged_while(run_job(&deps, DELETE_EXPIRED_CAPTURES)).await?;
    let expired = expired??;
    assert_eq!(expired.records_processed, 2);
    assert_eq!(
        expired.summary,
        "PacketCapture: deleted 2 expired capture(s) and their files."
    );
    assert_eq!(
        lines,
        [" INFO PacketCapture: deleted 2 expired capture(s) and their files."]
    );
    Ok(())
}

#[tokio::test]
async fn a_retention_sweep_that_fails_is_logged_and_fails_the_job() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = deps(&pool);
    pool.close().await;
    let (outcome, lines) = logged_while(run_job(&deps, DELETE_EXPIRED_CAPTURES)).await?;
    let outcome = outcome?;
    assert!(
        matches!(outcome, Err(HandlerError::Failed(_))),
        "{outcome:?}"
    );
    assert_eq!(lines, ["ERROR PacketCapture: the retention sweep failed."]);
    Ok(())
}

#[tokio::test]
async fn the_stale_sweep_job_writes_the_heartbeat_reason_in_the_installation_s_name() -> TestResult
{
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    // Nothing stale: nothing is said.
    let (ran, lines) = logged_while(run_job(&deps(&pool), FAIL_STALE_CAPTURES)).await?;
    assert_eq!(ran??.records_processed, 0);
    assert_eq!(lines, Vec::<String>::new());
    let mut rows = keyless(&db).await?;
    let now = Utc::now();
    let silent = insert_capture(
        &mut rows,
        now,
        Capture {
            status: "Running",
            created: 10,
            updated: Some(3),
            started: Some(9),
            max_duration_in_seconds: 3600,
            ..Capture::default()
        },
    )
    .await?;
    let (ran, lines) = logged_while(run_job(
        &renamed_deps(&pool, "Acme Watch"),
        FAIL_STALE_CAPTURES,
    ))
    .await?;
    let ran = ran??;
    assert_eq!(ran.records_processed, 1);
    assert_eq!(ran.summary, "PacketCapture: failed 1 stale capture(s).");
    assert_eq!(lines, [" INFO PacketCapture: failed 1 stale capture(s)."]);
    assert_eq!(
        capture(&pool, silent).await?,
        failed_with(&HEARTBEAT_TIMEOUT_MESSAGE.replace("OneUptime", "Acme Watch"))
    );
    Ok(())
}

#[tokio::test]
async fn a_stale_sweep_that_fails_is_logged_and_fails_the_run() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let deps = deps(&pool);
    pool.close().await;
    let (ran, lines) = logged_while(run_job(&deps, FAIL_STALE_CAPTURES)).await?;
    let ran = ran?;
    assert!(matches!(ran, Err(HandlerError::Failed(_))), "{ran:?}");
    assert_eq!(
        lines,
        ["ERROR PacketCapture: the stale capture sweep failed."]
    );
    Ok(())
}
