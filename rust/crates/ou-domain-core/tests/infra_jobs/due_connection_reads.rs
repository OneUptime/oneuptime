//! A minute's claim of the connections due for a read (`enqueue_due_connection_reads`) is bound
//! as Node's `DueConnectionReads.claimAndQueue` bound it (#15555): most overdue first and those
//! never read before any other, a batch cut to the room the Worker queue has left, and claims
//! that stop while the Worker queue is behind, when the tick's deadline passes and when another
//! claim took a whole batch. What a tick left due is recorded on
//! `oneuptime.connection_read.due_unclaimed`.

use crate::support::{keyless, TestResult};
use chrono::{DateTime, Duration, SubsecRound, Utc};
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::infra_jobs::connection_reads::{
    enqueue_due_connection_reads, DueConnectionReadsStop, DueConnectionReadsTick, CLOUD_DUE_READS,
    CLOUD_READ_ONE_JOB, DUE_CONNECTION_READS_BATCH_SIZE, DUE_CONNECTION_READS_MAX_WORKER_BACKLOG,
};
use ou_jobs::EnqueueJob;
use ou_runtime::app_metrics::access::CONNECTION_READ_DUE_UNCLAIMED;
use ou_testkit::TestPgDatabase;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use ou_workers::{InMemoryQueueBackend, WorkerQueueBackend};
use serde_json::{json, Value};
use sqlx::{Connection, PgConnection, PgPool};
use uuid::Uuid;

/// An AWS connection of a project, next read at `next_pull_at` (`None`: never set), read every
/// `interval` minutes.
async fn connection(
    db: &TestPgDatabase,
    next_pull_at: Option<DateTime<Utc>>,
    interval: i64,
) -> Result<Uuid, Box<dyn std::error::Error + Send + Sync>> {
    let config = json!({ "readIntervalInMinutes": interval });
    cloud_connection(db, "aws", config, next_pull_at).await
}

/// A connection of a project to an account at `provider`, with the settings `config`.
async fn cloud_connection(
    db: &TestPgDatabase,
    provider: &str,
    config: Value,
    next_pull_at: Option<DateTime<Utc>>,
) -> Result<Uuid, Box<dyn std::error::Error + Send + Sync>> {
    let id = Uuid::new_v4();
    let mut conn = keyless(db).await?;
    sqlx::query(
        r#"INSERT INTO "CloudConnection"
             ("_id", "projectId", "name", "provider", "config", "secrets", "isEnabled", "nextPullAt", "version")
           VALUES ($1, $2, 'Production', $5, $3, '{}', true, $4, 1)"#,
    )
    .bind(id)
    .bind(Uuid::new_v4())
    .bind(config)
    .bind(next_pull_at)
    .bind(provider)
    .execute(&mut conn)
    .await?;
    Ok(id)
}

async fn next_pull_at(pool: &PgPool, id: Uuid) -> Result<Option<DateTime<Utc>>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "nextPullAt" FROM "CloudConnection" WHERE "_id" = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await
}

/// A Worker queue that holds `waiting` jobs of others already.
async fn worker_queue_holding(
    waiting: i64,
) -> Result<InMemoryQueueBackend, Box<dyn std::error::Error + Send + Sync>> {
    let queue = InMemoryQueueBackend::new();
    for at in 0..waiting {
        queue
            .enqueue(&EnqueueJob::new(
                QueueName::Worker.as_str(),
                json!({ "jobName": "Something:Else", "data": { "at": at } }),
            ))
            .await?;
    }
    Ok(queue)
}

/// The connections whose reads `queue` holds, in the order they were queued.
fn queued_reads(queue: &InMemoryQueueBackend) -> Vec<String> {
    let mut jobs = queue.jobs_in_queue(QueueName::Worker);
    jobs.sort_by_key(|job| job.id);
    jobs.iter()
        .filter(|job| job.payload["jobName"] == CLOUD_READ_ONE_JOB)
        .filter_map(|job| job.payload["data"]["cloudConnectionId"].as_str())
        .map(str::to_string)
        .collect()
}

/// What the ticks of `reason` recorded on `oneuptime.connection_read.due_unclaimed`: how many
/// times, and the sum of what they left due.
fn left_due(reason: &str) -> (u64, f64) {
    let labels = [("connection.kind", "cloud"), ("reason", reason)];
    (
        CONNECTION_READ_DUE_UNCLAIMED.count_of(&labels),
        CONNECTION_READ_DUE_UNCLAIMED.sum_of(&labels),
    )
}

#[tokio::test]
async fn a_tick_claims_the_most_overdue_first_and_stops_while_the_worker_queue_is_behind(
) -> TestResult {
    let Some((db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now().trunc_subsecs(3);
    let a_minute_late = connection(&db, Some(now - Duration::minutes(1)), 30).await?;
    let never_read = connection(&db, None, 30).await?;
    let an_hour_late = connection(&db, Some(now - Duration::hours(1)), 30).await?;
    let not_due = connection(&db, Some(now + Duration::minutes(5)), 30).await?;
    // Two jobs short of the bound: room for two reads.
    let queue = worker_queue_holding(DUE_CONNECTION_READS_MAX_WORKER_BACKLOG - 2).await?;

    let tick =
        enqueue_due_connection_reads(&pool, &queue, &CLOUD_DUE_READS, &JobDeadline::none(), now)
            .await?;
    assert_eq!(
        tick,
        DueConnectionReadsTick {
            claimed: 2,
            queued: 2,
            stopped_because: DueConnectionReadsStop::Backlog,
        }
    );
    // The one never read first, then the most overdue; each moved one interval on.
    assert_eq!(
        queued_reads(&queue),
        [never_read.to_string(), an_hour_late.to_string()]
    );
    for claimed in [never_read, an_hour_late] {
        assert_eq!(
            next_pull_at(&pool, claimed).await?,
            Some(now + Duration::minutes(30))
        );
    }
    // The rest wait, as they were, for the next minute.
    assert_eq!(
        next_pull_at(&pool, a_minute_late).await?,
        Some(now - Duration::minutes(1))
    );
    assert_eq!(
        next_pull_at(&pool, not_due).await?,
        Some(now + Duration::minutes(5))
    );
    assert_eq!(left_due("backlog"), (1, 1.0));

    // Once the workers caught up, the next minute claims what was left, and leaves none.
    let caught_up = InMemoryQueueBackend::new();
    let tick = enqueue_due_connection_reads(
        &pool,
        &caught_up,
        &CLOUD_DUE_READS,
        &JobDeadline::none(),
        now,
    )
    .await?;
    assert_eq!(
        (tick.claimed, tick.stopped_because),
        (1, DueConnectionReadsStop::Done)
    );
    assert_eq!(queued_reads(&caught_up), [a_minute_late.to_string()]);
    assert_eq!(left_due("done"), (1, 0.0));
    Ok(())
}

/// Every read of an account costs calls to its cloud's monitoring API, which charges for them.
#[tokio::test]
async fn a_cloud_account_is_read_as_often_as_its_connection_says() -> TestResult {
    let Some((db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now().trunc_subsecs(3);
    let every = |interval: Value| json!({ "readIntervalInMinutes": interval });
    let mut connections = Vec::new();
    for (provider, unsaid) in [("aws", 10), ("azure", 5), ("gcp", 5)] {
        for (config, minutes) in [
            // The Dashboard's form saves text.
            (every(json!("60")), 60),
            (every(json!("5")), 5),
            (every(json!(60)), 60),
            (every(json!("7")), unsaid),
            (json!({}), unsaid),
        ] {
            let asked = format!("{provider} {config}");
            let id = cloud_connection(&db, provider, config, None).await?;
            connections.push((asked, id, minutes));
        }
    }
    let queue = InMemoryQueueBackend::new();
    enqueue_due_connection_reads(&pool, &queue, &CLOUD_DUE_READS, &JobDeadline::none(), now)
        .await?;
    for (asked, id, minutes) in connections {
        let next = next_pull_at(&pool, id).await?;
        assert_eq!(next, Some(now + Duration::minutes(minutes)), "{asked}");
    }
    Ok(())
}

#[tokio::test]
async fn a_tick_whose_deadline_passed_claims_nothing_and_says_how_many_wait() -> TestResult {
    let Some((db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now().trunc_subsecs(3);
    for _ in 0..3 {
        connection(&db, None, 10).await?;
    }
    let queue = InMemoryQueueBackend::new();
    let passed = JobDeadline::new(Some(now - Duration::seconds(1)));
    let tick = enqueue_due_connection_reads(&pool, &queue, &CLOUD_DUE_READS, &passed, now).await?;
    assert_eq!(
        tick,
        DueConnectionReadsTick {
            claimed: 0,
            queued: 0,
            stopped_because: DueConnectionReadsStop::Deadline,
        }
    );
    assert!(queued_reads(&queue).is_empty());
    assert_eq!(left_due("deadline"), (1, 3.0));
    Ok(())
}

#[tokio::test]
async fn a_worker_backlog_that_cannot_be_read_lets_one_batch_through() -> TestResult {
    let Some((db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now().trunc_subsecs(3);
    // A full batch, and one more.
    let mut conn = keyless(&db).await?;
    sqlx::query(
        r#"INSERT INTO "CloudConnection"
             ("_id", "projectId", "name", "provider", "config", "secrets", "isEnabled", "version")
           SELECT gen_random_uuid(), gen_random_uuid(), 'AWS ' || n, 'aws', '{}', '{}', true, 1
           FROM generate_series(1, $1) AS n"#,
    )
    .bind(DUE_CONNECTION_READS_BATCH_SIZE + 1)
    .execute(&mut conn)
    .await?;
    let queue = InMemoryQueueBackend::new();
    queue.set_fail_backlog_reads(true);
    let tick =
        enqueue_due_connection_reads(&pool, &queue, &CLOUD_DUE_READS, &JobDeadline::none(), now)
            .await?;
    let batch = u64::try_from(DUE_CONNECTION_READS_BATCH_SIZE)?;
    assert_eq!(
        tick,
        DueConnectionReadsTick {
            claimed: batch,
            queued: batch,
            stopped_because: DueConnectionReadsStop::Backlog,
        }
    );
    assert_eq!(queued_reads(&queue).len(), usize::try_from(batch)?);
    assert_eq!(left_due("backlog"), (1, 1.0));
    Ok(())
}

#[tokio::test]
async fn a_batch_another_claim_holds_is_left_to_it() -> TestResult {
    let Some((db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now().trunc_subsecs(3);
    let first = connection(&db, None, 10).await?;
    let second = connection(&db, None, 10).await?;
    // Room for two reads, and both connections held by another claim.
    let queue = worker_queue_holding(DUE_CONNECTION_READS_MAX_WORKER_BACKLOG - 2).await?;
    let mut other = PgConnection::connect(db.url()).await?;
    let mut holding = other.begin().await?;
    sqlx::query(r#"SELECT "_id" FROM "CloudConnection" WHERE "_id" = ANY($1) FOR UPDATE"#)
        .bind(vec![first, second])
        .fetch_all(&mut *holding)
        .await?;

    let tick =
        enqueue_due_connection_reads(&pool, &queue, &CLOUD_DUE_READS, &JobDeadline::none(), now)
            .await?;
    assert_eq!(
        tick,
        DueConnectionReadsTick {
            claimed: 0,
            queued: 0,
            stopped_because: DueConnectionReadsStop::Contended,
        }
    );
    assert!(queued_reads(&queue).is_empty());
    assert_eq!(left_due("contended"), (1, 0.0));
    holding.rollback().await?;
    assert_eq!(next_pull_at(&pool, first).await?, None);
    Ok(())
}

#[tokio::test]
async fn claims_whose_reads_cannot_be_queued_are_handed_back() -> TestResult {
    let Some((db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now().trunc_subsecs(3);
    let never_read = connection(&db, None, 10).await?;
    let late = connection(&db, Some(now - Duration::minutes(3)), 10).await?;
    let queue = InMemoryQueueBackend::new();
    queue.set_fail_enqueues(true);

    let tick =
        enqueue_due_connection_reads(&pool, &queue, &CLOUD_DUE_READS, &JobDeadline::none(), now)
            .await?;
    assert_eq!(
        tick,
        DueConnectionReadsTick {
            claimed: 2,
            queued: 0,
            stopped_because: DueConnectionReadsStop::Error,
        }
    );
    // Due again, as they were: the next minute claims them.
    assert_eq!(next_pull_at(&pool, never_read).await?, None);
    assert_eq!(
        next_pull_at(&pool, late).await?,
        Some(now - Duration::minutes(3))
    );
    // A tick that failed said so in the log, and records nothing.
    assert_eq!(left_due("error"), (0, 0.0));
    Ok(())
}
