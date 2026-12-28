//! `PgRunbookQueueDispatcher` against a real Postgres: what the engine
//! queues lands on the `Runbook` queue the way the Runbook worker reads it
//! (Node: `packages/App/FeatureSet/Runbook/Services/QueueRunbook.ts`).

use chrono::{TimeZone as _, Utc};
use ou_jobs::{NackOutcome, PgJobQueue};
use ou_runbook::{PgRunbookQueueDispatcher, QueuedRunbookJob, RunbookQueueDispatcher as _};
use ou_testkit::TestPgDatabase;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const LEASE: Duration = Duration::from_secs(60);

async fn job_queue() -> Result<Option<(TestPgDatabase, PgJobQueue)>, Box<dyn std::error::Error>> {
    match TestPgDatabase::create_empty().await? {
        Some(db) => {
            let queue = PgJobQueue::new(db.connect().await?);
            Ok(Some((db, queue)))
        }
        None => Ok(None),
    }
}

fn queued(id: Uuid, delay: Duration) -> QueuedRunbookJob {
    QueuedRunbookJob {
        runbook_execution_id: id,
        delay,
        enqueued_at: Utc
            .with_ymd_and_hms(2026, 3, 4, 5, 6, 7)
            .single()
            .unwrap_or_default(),
    }
}

#[tokio::test]
async fn a_queued_run_lands_on_the_runbook_queue_with_its_execution() -> TestResult {
    let (_db, queue) = ou_testkit::or_skip!(job_queue().await?);
    queue.ensure_schema().await?;
    let dispatcher = PgRunbookQueueDispatcher::new(queue.clone());

    let execution_id = Uuid::new_v4();
    dispatcher
        .enqueue(queued(execution_id, Duration::ZERO))
        .await?;

    // Nothing lands on any other queue.
    assert!(queue.claim_next("Workflow", "w", LEASE).await?.is_none());
    let claimed = queue
        .claim_next("Runbook", "w", LEASE)
        .await?
        .ok_or("the run is not on the Runbook queue")?;
    assert_eq!(claimed.queue, "Runbook");
    assert_eq!(
        claimed.payload["runbookExecutionId"],
        execution_id.to_string()
    );
    assert_eq!(claimed.payload["enqueuedAt"], "2026-03-04T05:06:07Z");
    assert_eq!(claimed.attempts, 1);
    assert!(queue.claim_next("Runbook", "w", LEASE).await?.is_none());
    Ok(())
}

/// The run whose job is there to be worked on, if one is: the job and the run.
async fn next_run(queue: &PgJobQueue) -> Result<Option<(i64, Uuid)>, Box<dyn std::error::Error>> {
    let Some(job) = queue.claim_next("Runbook", "w", LEASE).await? else {
        return Ok(None);
    };
    let run = job.payload["runbookExecutionId"]
        .as_str()
        .ok_or("a job without its run")?;
    Ok(Some((job.id, Uuid::parse_str(run)?)))
}

#[tokio::test]
async fn a_run_has_one_job_and_never_two_at_work() -> TestResult {
    let (_db, queue) = ou_testkit::or_skip!(job_queue().await?);
    queue.ensure_schema().await?;
    let dispatcher = PgRunbookQueueDispatcher::new(queue.clone());
    let run = Uuid::new_v4();
    let now = Duration::ZERO;
    let next_look = Duration::from_secs(3_600);

    // A run that looks at its Runner's job an hour from now is not there to run yet. The Runner's
    // answer has it go on now, as the same one job, and a look asked for later does not put that
    // off.
    dispatcher.enqueue(queued(run, next_look)).await?;
    assert_eq!(next_run(&queue).await?, None);
    dispatcher.enqueue(queued(run, now)).await?;
    dispatcher.enqueue(queued(run, next_look)).await?;
    let (at_work, taken) = next_run(&queue).await?.ok_or("the run is not queued")?;
    assert_eq!(taken, run);

    // While it is worked on, whatever else asks for it is one job that waits until that is done:
    // a Runner's answer, the end of a window, a person's approval, the sweep for lost runs.
    for delay in [now, next_look, now, now] {
        dispatcher.enqueue(queued(run, delay)).await?;
    }
    assert_eq!(next_run(&queue).await?, None);
    // It holds up no other run.
    let other = Uuid::new_v4();
    dispatcher.enqueue(queued(other, now)).await?;
    assert_eq!(next_run(&queue).await?.map(|(_, taken)| taken), Some(other));

    assert!(queue.ack(at_work, "w").await?);
    let (again, taken) = next_run(&queue).await?.ok_or("the run is not queued")?;
    assert_eq!(taken, run);
    assert!(queue.ack(again, "w").await?);
    assert_eq!(next_run(&queue).await?, None);
    Ok(())
}

#[tokio::test]
async fn a_run_that_fails_is_not_tried_again() -> TestResult {
    let (_db, queue) = ou_testkit::or_skip!(job_queue().await?);
    queue.ensure_schema().await?;
    let dispatcher = PgRunbookQueueDispatcher::new(queue.clone());
    dispatcher
        .enqueue(queued(Uuid::new_v4(), Duration::ZERO))
        .await?;

    let claimed = queue
        .claim_next("Runbook", "w", LEASE)
        .await?
        .ok_or("the run is not on the Runbook queue")?;
    assert_eq!(claimed.max_attempts, 1);
    // Node queues every run with `attempts: 1` (RunbookExecutionJob.ts): a
    // failed run is not retried; the execution is queued again by its
    // Runner's result, its next look or the stuck-execution sweep.
    let outcome = queue
        .nack(
            claimed.id,
            "w",
            "worker crashed",
            Duration::from_secs(1),
            Duration::from_secs(1),
        )
        .await?;
    assert_eq!(outcome, NackOutcome::DeadLettered);
    Ok(())
}

#[tokio::test]
async fn queueing_fails_where_the_job_tables_are_missing() -> TestResult {
    let (_db, queue) = ou_testkit::or_skip!(job_queue().await?);
    // No `ensure_schema`: the database has no `ou_jobs` table.
    let dispatcher = PgRunbookQueueDispatcher::new(queue);
    let refused = dispatcher
        .enqueue(queued(Uuid::new_v4(), Duration::ZERO))
        .await;
    let message = refused.err().ok_or("queueing without a job table worked")?;
    assert!(
        message.contains("ou_jobs"),
        "the error names the missing table: {message}"
    );
    Ok(())
}
