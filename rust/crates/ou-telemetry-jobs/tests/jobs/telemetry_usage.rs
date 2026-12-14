//! `TelemetryUsage:DeleteOldTelemetryUsage`: the usage rows of the days past
//! the instance's retention go, a batch at a time, until the run's deadline.
//! The cases are Node's (`TelemetryUsage.test.ts`,
//! `TelemetryUsageMetering.test.ts`, `TelemetryUsageJobs.test.ts`), over
//! Node's tables.

use crate::common::{
    at, passed_deadline, run_job, write_unchecked, AnyError, FixedClock, TestResult,
};
use chrono::{DateTime, Duration, Utc};
use ou_telemetry_jobs::clock::{to_iso_string, to_millisecond, JobClock, SystemClock};
use ou_telemetry_jobs::telemetry_usage::jobs::{
    DeleteOldTelemetryUsage, DELETE_OLD_TELEMETRY_USAGE,
};
use ou_telemetry_jobs::telemetry_usage::retention::{
    delete_usage_older_than_retention, telemetry_usage_retention_in_days, usage_retention_in_days,
    TELEMETRY_USAGE_DEFAULT_RETENTION_IN_DAYS, TELEMETRY_USAGE_MAX_RETENTION_IN_DAYS,
    TELEMETRY_USAGE_MIN_RETENTION_IN_DAYS, TELEMETRY_USAGE_UNREPORTED_BILLING_RETENTION_IN_DAYS,
};
use ou_workers::cron::HandlerError;
use ou_workers::execution::JobDeadline;
use sqlx::PgPool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use uuid::Uuid;

/// Node's tests' time: 2026-10-23T08:00:00.000Z.
fn now() -> Result<DateTime<Utc>, AnyError> {
    at(2026, 10, 23, 8, 0)
}

/// Saves `days` as the instance's telemetry usage retention.
async fn save_retention(pool: &PgPool, days: Option<i32>) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "GlobalConfig" SET "telemetryUsageRetentionInDays" = $1 WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
    )
    .bind(days)
    .execute(pool)
    .await?;
    Ok(())
}

/// A usage row of the day `days_old` days before `now`, costing `cost` and
/// reported or not; soft-deleted when `deleted`.
async fn row_of_age(
    pool: &PgPool,
    now: DateTime<Utc>,
    days_old: i64,
    cost: f64,
    reported: bool,
    deleted: bool,
) -> Result<Uuid, AnyError> {
    let id = Uuid::new_v4();
    let created_at = now - Duration::days(days_old);
    write_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "TelemetryUsageBilling" ("_id", version, "projectId", day, "productType", "dataIngestedInGB", "totalCostInUSD", "isReportedToBillingProvider", "primaryEntityId", "createdAt", "deletedAt")
               VALUES ('{id}', 1, gen_random_uuid(), '{days_old} days ago', 'Logs', 1, {cost}, {reported}, gen_random_uuid(), '{created}', {deleted_at})"#,
            created = created_at.to_rfc3339(),
            deleted_at = if deleted { "now()" } else { "NULL" },
        ),
    )
    .await?;
    Ok(id)
}

/// The ids of the usage rows still there, sorted.
async fn kept_ids(pool: &PgPool) -> Result<Vec<Uuid>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "_id" FROM "TelemetryUsageBilling" ORDER BY "_id""#)
        .fetch_all(pool)
        .await
}

fn sorted(mut ids: Vec<Uuid>) -> Vec<Uuid> {
    ids.sort();
    ids
}

fn never() -> impl Fn() -> bool + Send + Sync {
    || false
}

#[test]
fn the_retention_is_120_days_when_nothing_is_saved() {
    assert_eq!(TELEMETRY_USAGE_DEFAULT_RETENTION_IN_DAYS, 120);
    assert_eq!(TELEMETRY_USAGE_UNREPORTED_BILLING_RETENTION_IN_DAYS, 120);
    for empty in [None, Some(0), Some(-5)] {
        assert_eq!(telemetry_usage_retention_in_days(empty), 120, "{empty:?}");
    }
}

#[test]
fn the_retention_is_what_is_saved_inside_its_bounds() {
    assert_eq!(telemetry_usage_retention_in_days(Some(30)), 30);
    assert_eq!(telemetry_usage_retention_in_days(Some(365)), 365);
    assert_eq!(telemetry_usage_retention_in_days(Some(1095)), 1095);
    assert_eq!(TELEMETRY_USAGE_MIN_RETENTION_IN_DAYS, 30);
    assert_eq!(TELEMETRY_USAGE_MAX_RETENTION_IN_DAYS, 1095);
    assert_eq!(telemetry_usage_retention_in_days(Some(1)), 30);
    assert_eq!(telemetry_usage_retention_in_days(Some(29)), 30);
    assert_eq!(telemetry_usage_retention_in_days(Some(1096)), 1095);
    assert_eq!(telemetry_usage_retention_in_days(Some(100_000)), 1095);
}

#[test]
fn the_clock_reads_the_time_as_a_javascript_date_holds_it() -> TestResult {
    let read = SystemClock.now();
    assert_eq!(read, to_millisecond(read));
    assert!((Utc::now() - read) < Duration::seconds(5));
    let precise = now()? + Duration::nanoseconds(1_234_567);
    assert_eq!(to_millisecond(precise), now()? + Duration::milliseconds(1));
    assert_eq!(to_iso_string(precise), "2026-10-23T08:00:00.001Z");
    Ok(())
}

#[tokio::test]
async fn the_retention_is_read_from_the_instance_settings() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    save_retention(&pool, None).await?;
    assert_eq!(usage_retention_in_days(&pool).await?, 120);
    save_retention(&pool, Some(60)).await?;
    assert_eq!(usage_retention_in_days(&pool).await?, 60);
    save_retention(&pool, Some(3)).await?;
    assert_eq!(usage_retention_in_days(&pool).await?, 30);
    // Without the settings' row, nothing is saved.
    sqlx::query(r#"DELETE FROM "GlobalConfig""#)
        .execute(&pool)
        .await?;
    assert_eq!(usage_retention_in_days(&pool).await?, 120);
    Ok(())
}

#[tokio::test]
async fn a_retention_of_120_days_or_more_deletes_every_row_past_it_owed_or_not() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = now()?;
    save_retention(&pool, Some(200)).await?;
    row_of_age(&pool, now, 210, 2.0, false, false).await?;
    // A hard delete purges a soft-deleted row too.
    row_of_age(&pool, now, 210, 0.0, false, true).await?;
    let kept = vec![
        row_of_age(&pool, now, 150, 2.0, false, false).await?,
        row_of_age(&pool, now, 150, 0.0, false, false).await?,
    ];

    let result = delete_usage_older_than_retention(&pool, &FixedClock(now), &never()).await?;

    assert_eq!(kept_ids(&pool).await?, sorted(kept));
    assert_eq!(result.deleted, 2);
    assert_eq!(result.retention_in_days, 200);
    assert_eq!(result.cutoff, now - Duration::days(200));
    Ok(())
}

#[tokio::test]
async fn a_shorter_retention_keeps_what_billing_has_yet_to_charge_for_120_days() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = now()?;
    save_retention(&pool, Some(30)).await?;
    // Past the 30 days: metered at no cost, billed and reported, still owed.
    row_of_age(&pool, now, 40, 0.0, false, false).await?;
    row_of_age(&pool, now, 40, 2.0, true, false).await?;
    let owed = row_of_age(&pool, now, 40, 2.0, false, false).await?;
    // Owed, but past the 120 days every row was kept for: deleted as before.
    row_of_age(&pool, now, 130, 2.0, false, false).await?;
    let recent = row_of_age(&pool, now, 20, 0.0, false, false).await?;

    let result = delete_usage_older_than_retention(&pool, &FixedClock(now), &never()).await?;

    assert_eq!(kept_ids(&pool).await?, sorted(vec![owed, recent]));
    assert_eq!(result.deleted, 3);
    assert_eq!(result.retention_in_days, 30);
    assert_eq!(result.cutoff, now - Duration::days(30));
    Ok(())
}

#[tokio::test]
async fn where_billing_is_off_a_shorter_retention_deletes_every_row_past_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = now()?;
    save_retention(&pool, Some(30)).await?;
    row_of_age(&pool, now, 31, 0.0, false, false).await?;
    row_of_age(&pool, now, 90, 0.0, false, false).await?;
    let recent = row_of_age(&pool, now, 29, 0.0, false, false).await?;

    let result = delete_usage_older_than_retention(&pool, &FixedClock(now), &never()).await?;

    assert_eq!(kept_ids(&pool).await?, vec![recent]);
    assert_eq!(result.deleted, 2);
    Ok(())
}

#[tokio::test]
async fn the_rows_are_deleted_in_batches_until_none_is_left() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = now()?;
    save_retention(&pool, None).await?;
    // A batch is LIMIT_MAX (10,000) rows: two batches' worth, and one kept.
    write_unchecked(
        &pool,
        &format!(
            r#"INSERT INTO "TelemetryUsageBilling" (version, "projectId", day, "productType", "dataIngestedInGB", "totalCostInUSD", "primaryEntityId", "createdAt")
               SELECT 1, gen_random_uuid(), 'old', 'Logs', 1, 0, gen_random_uuid(), '{old}' FROM generate_series(1, 10012)"#,
            old = (now - Duration::days(121)).to_rfc3339(),
        ),
    )
    .await?;
    let recent = row_of_age(&pool, now, 1, 0.0, false, false).await?;
    let batches = Arc::new(AtomicUsize::new(0));
    let counted = Arc::clone(&batches);
    let counting = move || {
        counted.fetch_add(1, Ordering::SeqCst);
        false
    };

    let result = delete_usage_older_than_retention(&pool, &FixedClock(now), &counting).await?;

    assert_eq!(result.deleted, 10_012);
    // A full batch, a part one, and one that found none.
    assert_eq!(batches.load(Ordering::SeqCst), 3);
    assert_eq!(kept_ids(&pool).await?, vec![recent]);
    Ok(())
}

#[tokio::test]
async fn no_batch_starts_once_the_deadline_has_passed_the_one_in_flight_finishes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = now()?;
    save_retention(&pool, Some(60)).await?;
    row_of_age(&pool, now, 70, 2.0, true, false).await?;
    let free = row_of_age(&pool, now, 70, 0.0, false, false).await?;
    let old = row_of_age(&pool, now, 130, 2.0, false, false).await?;
    // The deadline passes as the first batch runs.
    let looks = Arc::new(AtomicUsize::new(0));
    let looked = Arc::clone(&looks);
    let passes_after_one = move || looked.fetch_add(1, Ordering::SeqCst) >= 1;

    let result =
        delete_usage_older_than_retention(&pool, &FixedClock(now), &passes_after_one).await?;

    // The reported row's batch finished; none of the shorter retention's
    // other two deletes started.
    assert_eq!(result.deleted, 1);
    assert_eq!(kept_ids(&pool).await?, sorted(vec![free, old]));
    Ok(())
}

#[tokio::test]
async fn the_job_deletes_past_the_retention_and_says_how_many() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = now()?;
    save_retention(&pool, None).await?;
    row_of_age(&pool, now, 121, 0.0, false, false).await?;
    let recent = row_of_age(&pool, now, 119, 2.0, false, false).await?;
    let job = DeleteOldTelemetryUsage::new(pool.clone(), Arc::new(FixedClock(now)));

    let done = run_job(&job, DELETE_OLD_TELEMETRY_USAGE, JobDeadline::none()).await??;

    assert_eq!(done.records_processed, 1);
    assert_eq!(
        done.summary,
        "TelemetryUsage:DeleteOldTelemetryUsage: deleted 1 usage row(s) of the days before 2026-06-25T08:00:00.000Z (kept 120 days)."
    );
    assert_eq!(kept_ids(&pool).await?, vec![recent]);
    Ok(())
}

#[tokio::test]
async fn a_job_whose_deadline_has_passed_deletes_nothing_and_leaves_the_rest_to_the_next(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let now = now()?;
    save_retention(&pool, None).await?;
    let old = row_of_age(&pool, now, 200, 0.0, false, false).await?;
    let job = DeleteOldTelemetryUsage::new(pool.clone(), Arc::new(FixedClock(now)));

    let done = run_job(&job, DELETE_OLD_TELEMETRY_USAGE, passed_deadline()).await??;

    assert_eq!(done.records_processed, 0);
    assert_eq!(
        done.summary,
        "TelemetryUsage:DeleteOldTelemetryUsage: deleted 0 usage row(s) of the days before 2026-06-25T08:00:00.000Z (kept 120 days); its deadline passed, and its next run deletes the rest."
    );
    assert_eq!(kept_ids(&pool).await?, vec![old]);
    Ok(())
}

#[tokio::test]
async fn a_job_whose_database_cannot_be_read_fails() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    pool.close().await;
    let job = DeleteOldTelemetryUsage::new(pool.clone(), Arc::new(SystemClock));

    let failed = run_job(&job, DELETE_OLD_TELEMETRY_USAGE, JobDeadline::none()).await?;

    assert!(matches!(failed, Err(HandlerError::Failed(_))), "{failed:?}");
    Ok(())
}
