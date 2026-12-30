//! Whose turn it is in the queue of the records' follow-up jobs, which all projects share, over a
//! real PostgreSQL (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): the
//! projects take turns, so that a project with one new incident does not wait behind the alert
//! storm of another (#18534).

use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::workspace_messaging::RECORD_FOLLOW_UP_QUEUE;
use ou_jobs::PgJobQueue;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::ops::Range;
use std::time::Duration;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

const STORMING: &str = "5c6a5b5e-0000-4000-8000-000000000001";
const QUIET: &str = "5c6a5b5e-0000-4000-8000-000000000002";

/// The ways a job is queued with a record.
#[derive(Debug, Clone, Copy)]
enum Way {
    Once,
    Latest,
    Gathering,
}

/// Queues a job of `queue` called `name` that is told `data`, in a transaction of its own as the
/// create of a record does.
async fn queue_in(
    queue: &'static str,
    way: Way,
    pool: &PgPool,
    name: &str,
    data: Value,
) -> TestResult {
    let job = JobWithRecord {
        queue,
        idempotency_key: name.to_string(),
        payload: json!({ "jobName": "RecordCreatedFollowUp", "data": data }),
        held_for: Duration::ZERO,
    };
    let mut tx = pool.begin().await?;
    match way {
        Way::Once => job.queue_on(&mut tx).await?,
        Way::Latest => job.queue_latest_on(&mut tx).await?,
        Way::Gathering => job.gather_on(&mut tx, &["data", "records"], 10).await?,
    }
    tx.commit().await?;
    Ok(())
}

/// Queues the follow-up job of the record `name` of `project`.
async fn queue_by(way: Way, pool: &PgPool, project: &str, name: &str) -> TestResult {
    let data = json!({ "projectId": project, "records": [name] });
    queue_in(RECORD_FOLLOW_UP_QUEUE, way, pool, name, data).await
}

async fn queue(pool: &PgPool, project: &str, name: &str) -> TestResult {
    queue_by(Way::Once, pool, project, name).await
}

/// Queues a job for each of the alerts `alerts` of the project with the storm.
async fn storm(pool: &PgPool, alerts: Range<usize>) -> TestResult {
    for alert in alerts {
        queue(pool, STORMING, &format!("alert {alert}")).await?;
    }
    Ok(())
}

/// The records of the next `count` jobs that workers take, which are at work from then on.
async fn taken(pool: &PgPool, count: usize) -> TestResult<Vec<String>> {
    let queue = PgJobQueue::new(pool.clone());
    let mut records = Vec::new();
    for _ in 0..count {
        let job = queue
            .claim_next(RECORD_FOLLOW_UP_QUEUE, "worker-1", Duration::from_secs(60))
            .await?
            .ok_or("no job is due")?;
        let record = job.payload["data"]["records"][0].as_str();
        records.push(record.ok_or("a job without a record")?.to_string());
    }
    Ok(records)
}

async fn empty(pool: &PgPool) -> TestResult {
    sqlx::query(r#"DELETE FROM "ou_jobs""#)
        .execute(pool)
        .await?;
    Ok(())
}

/// Its job is the next that a worker takes, or the one after where none of the storm is at work
/// yet, however many of them wait and however they were queued.
#[tokio::test]
async fn an_incident_does_not_wait_behind_the_storm_of_another_project() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    for (way, alerts) in [(Way::Once, 200), (Way::Latest, 30), (Way::Gathering, 30)] {
        for (at_work, turns) in [(0, 2), (1, 1), (20, 1)] {
            empty(&pool).await?;
            for alert in 0..alerts {
                queue_by(way, &pool, STORMING, &format!("alert {alert}")).await?;
            }
            taken(&pool, at_work).await?;

            queue_by(way, &pool, QUIET, "the incident").await?;

            let next = taken(&pool, turns).await?;
            assert_eq!(
                next.last().map(String::as_str),
                Some("the incident"),
                "{way:?} with {at_work} at work: {next:?}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn projects_take_turns_and_each_keeps_the_order_of_its_records() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    storm(&pool, 0..4).await?;
    for incident in ["incident 0", "incident 1", "incident 2"] {
        queue(&pool, QUIET, incident).await?;
    }
    storm(&pool, 4..6).await?;

    assert_eq!(
        taken(&pool, 9).await?,
        [
            "alert 0",
            "incident 0",
            "alert 1",
            "incident 1",
            "alert 2",
            "incident 2",
            "alert 3",
            "alert 4",
            "alert 5",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_project_without_a_new_record_for_ten_minutes_starts_at_the_front_again() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    for (minutes, next) in [(9, "alert 1"), (11, "one more")] {
        empty(&pool).await?;
        storm(&pool, 0..30).await?;
        assert_eq!(taken(&pool, 1).await?, ["alert 0"]);
        sqlx::query(
            r#"UPDATE "ou_jobs" SET "created_at" = "created_at" - make_interval(mins => $1)"#,
        )
        .bind(minutes)
        .execute(&pool)
        .await?;

        queue(&pool, STORMING, "one more").await?;

        assert_eq!(taken(&pool, 1).await?, [next], "after {minutes} minutes");
    }
    Ok(())
}

#[tokio::test]
async fn servers_count_the_records_of_a_project_together() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let other_server = db.connect().await?;
    storm(&pool, 0..5).await?;
    storm(&other_server, 5..10).await?;
    queue(&pool, QUIET, "the incident").await?;

    let mut expected: Vec<String> = (0..10).map(|alert| format!("alert {alert}")).collect();
    expected.insert(1, "the incident".to_string());
    assert_eq!(taken(&other_server, 11).await?, expected);
    Ok(())
}

#[tokio::test]
async fn other_queues_and_jobs_of_no_project_go_by_their_time_alone() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    for (queue, data) in [
        ("Worker", json!({ "projectId": STORMING })),
        (RECORD_FOLLOW_UP_QUEUE, json!({})),
    ] {
        for job in 0..3 {
            queue_in(queue, Way::Once, &pool, &format!("job {job}"), data.clone()).await?;
        }
    }
    let turns: Vec<i32> = sqlx::query_scalar(r#"SELECT "priority" FROM "ou_jobs""#)
        .fetch_all(&pool)
        .await?;
    assert_eq!(turns, [0; 6]);
    Ok(())
}
