//! `UserOnCallLog:TimeoutStuckExecutions`.

use crate::fixtures::{deps, run_job, run_job_failing, TestResult, WriteHooks};
use ou_workers::cron::HandlerError;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::user_on_call_log::{
    USER_LOG_HANDED_OVER_STATUS_MESSAGE, USER_LOG_TIMED_OUT_STATUS_MESSAGE,
};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

const JOB: &str = "UserOnCallLog:TimeoutStuckExecutions";

/// `count` logs in `status`, written `minutes_ago`, deleted or not. The records they
/// name are not there: what is read and written here is the log's own columns.
async fn logs(
    pool: &PgPool,
    status: &str,
    minutes_ago: i32,
    deleted: bool,
    count: i32,
) -> Result<Vec<Uuid>, sqlx::Error> {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    let ids = sqlx::query_scalar(
        r#"INSERT INTO "UserOnCallLog"
             (version, "userId", "projectId", "onCallDutyPolicyExecutionLogId", status,
              "userNotificationEventType", "onCallDutyPolicyExecutionLogTimelineId",
              "statusMessage", "createdAt", "deletedAt")
           SELECT 1, uuid_generate_v4(), uuid_generate_v4(), uuid_generate_v4(), $1,
                  'Incident Created', uuid_generate_v4(), $5,
                  now() - make_interval(mins => $2), CASE WHEN $3 THEN now() END
           FROM generate_series(1, $4)
           RETURNING _id"#,
    )
    .bind(status)
    .bind(minutes_ago)
    .bind(deleted)
    .bind(count)
    .bind(WRITTEN)
    .fetch_all(&mut *conn)
    .await?;
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    Ok(ids)
}

async fn log(
    pool: &PgPool,
    status: &str,
    minutes_ago: i32,
) -> Result<Uuid, Box<dyn std::error::Error>> {
    Ok(*logs(pool, status, minutes_ago, false, 1)
        .await?
        .first()
        .ok_or("a log was written")?)
}

async fn status_of(pool: &PgPool, id: Uuid) -> Result<(String, String), sqlx::Error> {
    sqlx::query_as(r#"SELECT status, "statusMessage" FROM "UserOnCallLog" WHERE _id = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await
}

/// The message a log is written with here.
const WRITTEN: &str = "Written.";

/// A log still Scheduled or Started five minutes to an hour after it was written
/// is handed over (Executing); one still Started after an hour has failed as
/// timed out. A log younger than five minutes, one Scheduled over an hour ago,
/// one already Executing and a deleted one are left.
#[tokio::test]
async fn stuck_logs_are_handed_over_and_old_ones_time_out() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let scheduled = log(&pool, "Scheduled", 6).await?;
    let started = log(&pool, "Started", 30).await?;
    let young = log(&pool, "Started", 4).await?;
    let timed_out = log(&pool, "Started", 61).await?;
    let old_scheduled = log(&pool, "Scheduled", 61).await?;
    let executing = log(&pool, "Executing", 10).await?;
    let deleted = *logs(&pool, "Started", 10, true, 1)
        .await?
        .first()
        .ok_or("a log was written")?;

    let (deps, _cache) = deps(&pool, Vec::new());
    let result = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 3);

    let handed_over = (
        "Executing".to_string(),
        USER_LOG_HANDED_OVER_STATUS_MESSAGE.to_string(),
    );
    assert_eq!(status_of(&pool, scheduled).await?, handed_over);
    assert_eq!(status_of(&pool, started).await?, handed_over);
    assert_eq!(
        status_of(&pool, timed_out).await?,
        (
            "Error".to_string(),
            USER_LOG_TIMED_OUT_STATUS_MESSAGE.to_string()
        )
    );
    for (left, status) in [
        (young, "Started"),
        (old_scheduled, "Scheduled"),
        (executing, "Executing"),
        (deleted, "Started"),
    ] {
        assert_eq!(
            status_of(&pool, left).await?,
            (status.to_string(), WRITTEN.to_string())
        );
    }
    Ok(())
}

/// More logs than one read takes, in both: every one is settled.
#[tokio::test]
async fn every_stuck_log_is_settled_page_after_page() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    logs(&pool, "Started", 10, false, 501).await?;
    logs(&pool, "Started", 120, false, 501).await?;

    let (deps, _cache) = deps(&pool, Vec::new());
    let result = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 1002);
    let left: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "UserOnCallLog" WHERE status = 'Started'"#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(left, 0);
    Ok(())
}

/// A log that cannot be handed over is tried again next minute, and the logs
/// after it are still handed over.
#[tokio::test]
async fn a_log_that_cannot_be_handed_over_does_not_stop_the_others() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let failing = log(&pool, "Started", 10).await?;
    let other = log(&pool, "Started", 10).await?;
    let hooks = Arc::new(WriteHooks {
        fail_after_update_of: Some(failing),
        ..WriteHooks::default()
    });

    let (deps, _cache) = deps(&pool, vec![("UserOnCallLog", hooks)]);
    let result = run_job(&deps, JOB, JobDeadline::none()).await?;
    assert_eq!(result.records_processed, 1);
    assert_eq!(status_of(&pool, other).await?.0, "Executing");
    Ok(())
}

/// A log that cannot be failed as timed out fails the run.
#[tokio::test]
async fn a_log_that_cannot_time_out_fails_the_run() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let timed_out = log(&pool, "Started", 90).await?;
    let hooks = Arc::new(WriteHooks {
        refuse_update_to_status: Some("Error"),
        ..WriteHooks::default()
    });

    let (deps, _cache) = deps(&pool, vec![("UserOnCallLog", hooks)]);
    let err = run_job_failing(&deps, JOB).await?;
    assert_eq!(
        err,
        HandlerError::Failed("the test refuses this status".to_string())
    );
    assert_eq!(status_of(&pool, timed_out).await?.0, "Started");
    Ok(())
}

/// A run whose time is up settles nothing.
#[tokio::test]
async fn a_run_past_its_time_settles_nothing() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let started = log(&pool, "Started", 10).await?;
    let deadline = JobDeadline::with_timeout(std::time::Duration::ZERO);
    deadline.end(ou_workers::execution::DeadlineReason::Timeout(
        "up".to_string(),
    ));

    let (deps, _cache) = deps(&pool, Vec::new());
    let result = run_job(&deps, JOB, deadline).await?;
    assert_eq!(result.records_processed, 0);
    assert_eq!(status_of(&pool, started).await?.0, "Started");
    Ok(())
}
