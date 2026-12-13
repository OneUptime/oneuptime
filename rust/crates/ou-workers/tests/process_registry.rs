//! Schedule claims on PostgreSQL, as Node keeps them in Valkey: one row per
//! schedule saying which release runs it, the last to claim it having it,
//! lapsing ten minutes after its last renewal.

use ou_jobs::EnqueueJob;
use ou_testkit::TestPgDatabase;
use ou_workers::execution::ProcessRegistry;
use ou_workers::process_registry::{schedule_claim_row, SCHEDULE_CLAIM_PREFIX};
use ou_workers::queues::QueueName;
use ou_workers::{PgProcessRegistry, PgQueueBackend, WorkerQueueBackend};
use serde_json::json;
use sqlx::{PgPool, Row};
use std::time::Duration;

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;
type TestResult = Fallible<()>;

const LONG: Duration = Duration::from_secs(600);

/// A database of the test's own holding the queue's tables; `None` to skip.
async fn queue_db() -> Fallible<Option<(TestPgDatabase, PgPool)>> {
    ou_testkit::trace_everything();
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    PgQueueBackend::new(pool.clone()).ensure_schema().await?;
    Ok(Some((db, pool)))
}

/// A claim's row: who holds it, and for how many more seconds.
async fn claim_row(pool: &PgPool, row: &str) -> Result<Option<(String, f64)>, sqlx::Error> {
    let found = sqlx::query(
        r#"SELECT "owner_id", EXTRACT(EPOCH FROM ("lease_expires_at" - NOW()))::float8 AS "left"
           FROM "ou_cron_leases" WHERE "job_name" = $1"#,
    )
    .bind(row)
    .fetch_optional(pool)
    .await?;
    found
        .map(|found| Ok((found.try_get("owner_id")?, found.try_get("left")?)))
        .transpose()
}

/// Claims: the last release to claim a schedule has it, a lapsed claim is
/// no one's, and the releases claiming any schedule are each named once.
#[tokio::test]
async fn the_last_release_to_claim_a_schedule_has_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let registry = PgProcessRegistry::new(pool.clone());
    assert_eq!(
        registry
            .get_schedule_claim(QueueName::Worker, "Job:A")
            .await?,
        None
    );
    assert!(registry.active_releases().await?.is_empty());

    registry
        .claim_schedule(QueueName::Worker, "Job:A", "18.7.0", LONG)
        .await?;
    registry
        .claim_schedule(QueueName::Worker, "Job:A", "18.8.0", LONG)
        .await?;
    registry
        .claim_schedule(QueueName::WorkerCritical, "Job:B", "18.7.0", LONG)
        .await?;
    registry
        .claim_schedule(
            QueueName::Worker,
            "Job:C",
            "18.6.0",
            Duration::from_millis(1),
        )
        .await?;
    tokio::time::sleep(Duration::from_millis(20)).await;

    assert_eq!(
        registry
            .get_schedule_claim(QueueName::Worker, "Job:A")
            .await?,
        Some("18.8.0".to_string())
    );
    assert_eq!(
        registry
            .get_schedule_claim(QueueName::WorkerCritical, "Job:A")
            .await?,
        None
    );
    assert_eq!(
        registry
            .get_schedule_claim(QueueName::Worker, "Job:C")
            .await?,
        None
    );
    assert_eq!(registry.active_releases().await?, vec!["18.7.0", "18.8.0"]);

    let (owner, left) = claim_row(&pool, "schedule-claim:Worker:Job:A")
        .await?
        .ok_or("a row")?;
    assert_eq!(owner, "18.8.0");
    assert!((595.0..=600.0).contains(&left), "{left}");
    assert_eq!(
        schedule_claim_row(QueueName::Worker, "Job:A"),
        "schedule-claim:Worker:Job:A"
    );
    assert_eq!(SCHEDULE_CLAIM_PREFIX, "schedule-claim:");
    Ok(())
}

/// Retiring a schedule removes its queued runs on its queue, and nothing else.
#[tokio::test]
async fn retiring_a_schedule_removes_its_queued_runs() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let backend = PgQueueBackend::new(pool.clone());
    let run = |job_name: &str| json!({"jobName": job_name, "isScheduledRun": true, "data": {}});
    for (queue, payload) in [
        ("Worker", run("Job:Retired")),
        ("Worker", run("Job:Retired")),
        ("WorkerCritical", run("Job:Retired")),
        ("Worker", run("Job:Kept")),
        ("Worker", json!({"jobName": "Job:Retired", "data": {}})),
    ] {
        backend.enqueue(&EnqueueJob::new(queue, payload)).await?;
    }
    let registry = PgProcessRegistry::new(pool.clone());
    assert_eq!(
        registry
            .retire_schedule(QueueName::Worker, "Job:Retired", "18.7.0")
            .await?,
        2
    );
    let left: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_jobs""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(left, 3);
    Ok(())
}

/// Without its database a registry says what failed.
#[tokio::test]
async fn a_registry_without_its_database_says_so() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let registry = PgProcessRegistry::new(pool.clone());
    pool.close().await;
    assert!(registry
        .claim_schedule(QueueName::Worker, "Job:A", "18.7.0", LONG)
        .await
        .is_err());
    assert!(registry
        .get_schedule_claim(QueueName::Worker, "Job:A")
        .await
        .is_err());
    assert!(registry
        .retire_schedule(QueueName::Worker, "Job:A", "18.7.0")
        .await
        .is_err());
    assert!(registry.active_releases().await.is_err());
    Ok(())
}
