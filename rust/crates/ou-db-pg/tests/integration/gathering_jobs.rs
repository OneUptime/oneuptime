//! Jobs that gather, over a real PostgreSQL (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): while one waits, what comes for another of its name is added to
//! it, and once it runs it takes all of that, nothing left out and nothing twice (#18554). And jobs
//! that are told more as time goes on, which go on with what they were told last (#18561).

use ou_db_pg::job_with_record::{take_gathered, JobWithRecord};
use ou_db_pg::testing::fresh_pool;
use ou_jobs::{ClaimedJob, JobFailure, PgJobQueue};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::time::Duration;
use tokio::task::JoinSet;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const QUEUE: &str = "Mail";
const WORKER: &str = "worker-1";
const LEASE: Duration = Duration::from_secs(60);
/// More than any test here puts in one list.
const MANY: i32 = 1_000;

/// Queues a job for the letters `letters` that waits for `held_for`, in a transaction as a record's
/// create does.
async fn send(pool: &PgPool, letters: &[&str], held_for: Duration, most: i32) -> TestResult {
    let job = JobWithRecord {
        queue: QUEUE,
        idempotency_key: "letters-to-ana".to_string(),
        payload: json!({ "jobName": "Letters", "data": { "to": "ana", "letters": letters } }),
        held_for,
    };
    let mut tx = pool.begin().await?;
    job.gather_on(&mut tx, &["data", "letters"], most).await?;
    tx.commit().await?;
    Ok(())
}

/// Queues a job for the letters `letters` to `to`, or tells the one that is there of them.
async fn tell(pool: &PgPool, letters: &[&str], to: &str) -> TestResult {
    let job = JobWithRecord {
        queue: QUEUE,
        idempotency_key: "letters".to_string(),
        payload: json!({ "jobName": "Letters", "data": { "to": to, "letters": letters } }),
        held_for: Duration::ZERO,
    };
    let mut conn = pool.acquire().await?;
    job.queue_or_tell_on(&mut conn, &["data", "letters"])
        .await?;
    Ok(())
}

/// The letters and the status of each job, in the order they were queued.
async fn jobs(pool: &PgPool) -> TestResult<Vec<(Value, String)>> {
    let jobs = sqlx::query_as(
        r#"SELECT "payload" #> '{data,letters}', "status" FROM "ou_jobs" ORDER BY "id""#,
    )
    .fetch_all(pool)
    .await?;
    Ok(jobs)
}

async fn claim(pool: &PgPool) -> TestResult<ClaimedJob> {
    let claimed = PgJobQueue::new(pool.clone())
        .claim_next(QUEUE, WORKER, LEASE)
        .await?;
    claimed.ok_or_else(|| "no job is due".into())
}

/// The letters that a run of `job` sends.
async fn taken(pool: &PgPool, job: &ClaimedJob) -> TestResult<Option<Value>> {
    let payload = take_gathered(pool, QUEUE, &job.payload).await?;
    Ok(payload.map(|payload| payload["data"]["letters"].clone()))
}

#[tokio::test]
async fn what_comes_while_a_job_waits_is_added_to_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let due = r#"SELECT EXTRACT(EPOCH FROM "available_at" - "created_at")::float8 FROM "ou_jobs""#;

    send(&pool, &["a", "b"], Duration::from_secs(10), MANY).await?;
    send(&pool, &["c"], Duration::from_secs(300), MANY).await?;

    assert_eq!(
        jobs(&pool).await?,
        [(json!(["a", "b", "c"]), "queued".to_string())]
    );
    // It runs when it would have run without the last.
    let waits: f64 = sqlx::query_scalar(due).fetch_one(&pool).await?;
    assert!((waits - 10.0).abs() < 0.001, "{waits}");
    let none_is_due = PgJobQueue::new(pool.clone())
        .claim_next(QUEUE, WORKER, LEASE)
        .await?;
    assert!(none_is_due.is_none());
    Ok(())
}

#[tokio::test]
async fn a_job_that_runs_takes_all_it_gathered_and_the_next_gathers_what_comes_later() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let queue = PgJobQueue::new(pool.clone());
    queue.ensure_schema().await?;

    send(&pool, &["a"], Duration::ZERO, 1).await?;
    let first = claim(&pool).await?;
    // It runs, and has not looked yet: however many wait, it takes them too.
    send(&pool, &["b"], Duration::ZERO, 1).await?;
    assert_eq!(taken(&pool, &first).await?, Some(json!(["a", "b"])));
    send(&pool, &["c"], Duration::ZERO, 1).await?;
    assert_eq!(
        jobs(&pool).await?,
        [
            (json!(["a", "b"]), "running".to_string()),
            (json!(["c"]), "queued".to_string()),
        ]
    );
    // Another run of the first finds that this one took them.
    assert_eq!(taken(&pool, &first).await?, None);

    // Tried again, it has the same as before, and leaves the next one its own.
    let failure = JobFailure::reason("The mail server does not answer.");
    queue
        .fail(first.id, WORKER, &failure, Duration::ZERO, Duration::ZERO)
        .await?;
    let mut sent = Vec::new();
    for _ in 0..2 {
        let job = claim(&pool).await?;
        sent.push((job.id == first.id, taken(&pool, &job).await?));
        queue.ack(job.id, WORKER).await?;
    }
    sent.sort_by_key(|(is_first, _)| !is_first);
    assert_eq!(
        sent,
        [(true, Some(json!(["a", "b"]))), (false, Some(json!(["c"]))),]
    );
    Ok(())
}

#[tokio::test]
async fn a_job_that_holds_as_many_as_it_may_is_followed_by_another() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;

    for letter in ["a", "b", "c", "d", "e"] {
        send(&pool, &[letter], Duration::ZERO, 2).await?;
    }

    let mut lists = Vec::new();
    for _ in 0..3 {
        let job = claim(&pool).await?;
        lists.extend(taken(&pool, &job).await?);
    }
    assert_eq!(lists, [json!(["a", "b"]), json!(["c", "d"]), json!(["e"])]);
    Ok(())
}

#[tokio::test]
async fn many_that_come_at_once_are_all_in_one_job() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let letters: Vec<String> = (10..60).map(|letter| letter.to_string()).collect();

    let mut sending = JoinSet::new();
    for letter in letters.clone() {
        let pool = pool.clone();
        sending.spawn(async move { send(&pool, &[&letter], Duration::ZERO, MANY).await });
    }
    while let Some(sent) = sending.join_next().await {
        sent??;
    }

    let job = claim(&pool).await?;
    let mut all: Vec<String> =
        serde_json::from_value(taken(&pool, &job).await?.unwrap_or_default())?;
    all.sort();
    assert_eq!(all, letters);
    assert_eq!(jobs(&pool).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_job_that_does_not_gather_runs_with_what_it_was_given() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let payload = json!({ "jobName": "Letters", "data": { "to": "ana", "letters": ["a"] } });
    assert_eq!(take_gathered(&pool, QUEUE, &payload).await?, Some(payload));
    Ok(())
}

#[tokio::test]
async fn a_job_goes_on_with_what_it_was_told_last() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let queue = PgJobQueue::new(pool.clone());
    queue.ensure_schema().await?;

    // The first is queued, and what it is told changes nothing else about it.
    tell(&pool, &["a"], "ana").await?;
    tell(&pool, &["a", "b"], "bob").await?;
    let job = claim(&pool).await?;
    let expected = json!({ "to": "ana", "letters": ["a", "b"] });
    assert_eq!(job.payload["data"], expected);

    // It is told while it runs, and has that when it is tried another time.
    tell(&pool, &["b"], "bob").await?;
    assert_eq!(jobs(&pool).await?, [(json!(["b"]), "running".to_string())]);
    let failure = JobFailure::reason("The mail server does not answer.");
    queue
        .fail(job.id, WORKER, &failure, Duration::ZERO, Duration::ZERO)
        .await?;
    let again = claim(&pool).await?;
    let expected = json!({ "to": "ana", "letters": ["b"] });
    assert_eq!((again.id, &again.payload["data"]), (job.id, &expected));

    // Once it is done, there is none to tell.
    queue.ack(job.id, WORKER).await?;
    tell(&pool, &["c"], "bob").await?;
    let next = claim(&pool).await?;
    let expected = json!({ "to": "bob", "letters": ["c"] });
    assert_eq!(next.payload["data"], expected);
    assert_ne!(next.id, job.id);
    Ok(())
}
