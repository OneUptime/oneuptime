//! How a scheduled run's record says it ended (`getScheduledJobOutcome` in
//! `Cron.ts`): timed out when it failed for its time limit after its deadline
//! passed, or was still going past its time limit and grace; failed when it
//! failed otherwise; succeeded else.

use ou_config::EnvSource;
use ou_workers::cron::{CronOptions, FnJobHandler, HandlerError, WorkerJobContext};
use ou_workers::execution::{
    execute_scheduled_job, CronLeaseStore, CronLockConfig, InMemoryCronLeaseStore,
    InMemoryRunRecorder, NoopBootMigrationHooks, ScheduledExecutionParams, ScheduledJobOutcome,
    ScheduledJobRunRecorder,
};
use ou_workers::queues::QueueName;
use ou_workers::{JobProcessOutcome, NamedJobRequest, WorkerConfig, WorkerRuntime};
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn params(job_name: &str, timeout: Duration, grace: Duration) -> ScheduledExecutionParams {
    ScheduledExecutionParams {
        job_name: job_name.to_string(),
        queue: QueueName::Worker,
        payload: json!({}),
        attempt: 1,
        max_attempts: 1,
        timeout,
        allow_overlap: false,
        owner_id: format!("{job_name}:run-1"),
        lock_config: CronLockConfig {
            lease_duration: Duration::from_secs(60),
            renew_interval: Duration::from_secs(15),
            grace_duration: grace,
        },
    }
}

fn leases() -> Arc<dyn CronLeaseStore> {
    Arc::new(InMemoryCronLeaseStore::new())
}

/// A `TimeoutException` of the job's own (an HTTP call that timed out) before
/// its deadline passed is a failure, not the run timing out.
#[tokio::test]
async fn a_run_that_fails_with_a_timeout_of_its_own_failed() -> TestResult {
    let recorder = Arc::new(InMemoryRunRecorder::new());
    let result = execute_scheduled_job(
        params(
            "Job:OwnTimeout",
            Duration::from_secs(60),
            Duration::from_secs(30),
        ),
        FnJobHandler::new("own-timeout", |_| async {
            Err(HandlerError::Timeout("the HTTP call timed out".to_string()))
        }),
        leases(),
        Some(Arc::clone(&recorder) as Arc<dyn ScheduledJobRunRecorder>),
    )
    .await;
    assert!(result.is_err());

    let records = recorder.records_for("Job:OwnTimeout");
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].outcome, ScheduledJobOutcome::Failed);
    assert_eq!(records[0].error.as_deref(), Some("the HTTP call timed out"));
    Ok(())
}

/// Failing for its time limit once the deadline passed is timing out.
#[tokio::test]
async fn a_run_that_fails_for_its_passed_deadline_timed_out() -> TestResult {
    let recorder = Arc::new(InMemoryRunRecorder::new());
    let result = execute_scheduled_job(
        params(
            "Job:OutOfTime",
            Duration::from_millis(20),
            Duration::from_secs(30),
        ),
        FnJobHandler::new("out-of-time", |ctx| async move {
            ctx.deadline.cancelled().await;
            Err(HandlerError::Timeout(
                ctx.deadline
                    .reason()
                    .map(|r| r.to_string())
                    .unwrap_or_default(),
            ))
        }),
        leases(),
        Some(Arc::clone(&recorder) as Arc<dyn ScheduledJobRunRecorder>),
    )
    .await;
    assert!(result.is_err());

    let records = recorder.records_for("Job:OutOfTime");
    assert_eq!(records[0].outcome, ScheduledJobOutcome::TimedOut);
    assert_eq!(
        records[0].error.as_deref(),
        Some("Job:OutOfTime ran out of its time limit and stopped. Its next run carries on with what is left.")
    );
    Ok(())
}

/// A run that returns, but only past its time limit and grace (it blocked its
/// thread, so nothing could cut it off), timed out: its queue job still
/// succeeds, and its record says it was still running.
#[tokio::test]
async fn a_run_that_returns_past_its_limit_and_grace_timed_out() -> TestResult {
    let recorder = Arc::new(InMemoryRunRecorder::new());
    let done = execute_scheduled_job(
        params(
            "Job:Blocking",
            Duration::from_millis(10),
            Duration::from_millis(10),
        ),
        FnJobHandler::new("blocking", |_| async {
            std::thread::sleep(Duration::from_millis(80));
            Ok(())
        }),
        leases(),
        Some(Arc::clone(&recorder) as Arc<dyn ScheduledJobRunRecorder>),
    )
    .await?;
    let late = "Job:Blocking was still running past its time limit.";
    assert_eq!(done.outcome, ScheduledJobOutcome::TimedOut);
    assert_eq!(done.error.as_deref(), Some(late));

    let records = recorder.records_for("Job:Blocking");
    assert_eq!(records[0].outcome, ScheduledJobOutcome::TimedOut);
    assert_eq!(records[0].error.as_deref(), Some(late));
    Ok(())
}

/// The outcome the worker reports for a run is the one its record has: a run
/// that failed past its time limit and grace timed out in both.
#[tokio::test]
async fn the_worker_reports_the_outcome_the_record_has() -> TestResult {
    let mut config = WorkerConfig::from_env(&EnvSource::from_pairs([
        ("APP_VERSION", "18.7.0"),
        ("WORKER_QUEUES", "all"),
    ]));
    config.cron_lock.grace_duration = Duration::from_millis(10);
    let worker_queues = config.worker_queues.clone();
    let runtime = WorkerRuntime::in_memory(config);

    let mut options = CronOptions::new("* * * * *");
    options.timeout_ms = Some(10);
    options.queue_name = Some(QueueName::Worker);
    let _ = runtime.dictionary().register_cron(
        "Job:LateFailure",
        options,
        FnJobHandler::new("late-failure", |_| async {
            std::thread::sleep(Duration::from_millis(80));
            Err(HandlerError::Failed("the last page failed".to_string()))
        }),
        false,
        &worker_queues,
        false,
    );
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;
    runtime
        .enqueue_named_job(NamedJobRequest::scheduled(
            QueueName::Worker,
            "Job:LateFailure",
        ))
        .await?;

    match runtime.process_next_job(QueueName::Worker).await? {
        Some(JobProcessOutcome::Scheduled { outcome, nack, .. }) => {
            assert_eq!(outcome, ScheduledJobOutcome::TimedOut);
            assert!(nack.is_some(), "a failed run fails its queue job");
        }
        other => return Err(format!("expected a scheduled run, got {other:?}").into()),
    }
    Ok(())
}

/// A context made for a test is a first and only attempt, with an empty
/// report, until told otherwise.
#[test]
fn a_context_made_for_a_test_is_a_first_and_only_attempt() {
    let first = WorkerJobContext::new(
        "Job:Made",
        QueueName::Worker,
        json!({"data": {}}),
        ou_workers::execution::JobDeadline::none(),
    );
    assert_eq!(first.job_name, "Job:Made");
    assert_eq!((first.attempt, first.max_attempts), (1, 1));
    assert!(first.is_last_attempt());
    assert!(first.report.into_failure().is_none());
    let second = WorkerJobContext::new(
        "Job:Made",
        QueueName::Worker,
        json!({}),
        ou_workers::execution::JobDeadline::none(),
    )
    .with_attempt(2, 3);
    assert!(!second.is_last_attempt());
    assert!(second.with_attempt(3, 3).is_last_attempt());
}

/// A catalog job's successful run is recorded with what its executor said
/// it did (how many records, and its summary), so its history tells a job
/// that never finds anything to do from one that works.
#[tokio::test]
async fn a_catalog_runs_record_keeps_what_its_executor_did() -> TestResult {
    let dictionary = ou_workers::cron::JobDictionary::new();
    let (_ran, registry) = WorkerRuntime::default_in_memory_executors();
    let queues = ou_workers::queues::read_worker_queues(None, None);
    let _ = ou_workers::catalog::register_catalog(
        &dictionary,
        Arc::new(registry),
        false,
        false,
        false,
        &queues,
        false,
    );
    let job = ou_workers::catalog::core_job_catalog()
        .iter()
        .find(|spec| dictionary.has(spec.name))
        .ok_or("a job that runs")?;
    let handler = dictionary.get_handler(job.name).ok_or("its handler")?;
    let recorder = Arc::new(InMemoryRunRecorder::new());
    execute_scheduled_job(
        params(job.name, Duration::from_secs(60), Duration::from_secs(30)),
        handler,
        leases(),
        Some(Arc::clone(&recorder) as Arc<dyn ScheduledJobRunRecorder>),
    )
    .await
    .map_err(|failure| format!("{failure:?}"))?;
    let records = recorder.records_for(job.name);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].outcome, ScheduledJobOutcome::Success);
    let done = records[0].done.clone().ok_or("what it did is kept")?;
    assert_eq!(done.records_processed, 1);
    assert_eq!(
        done.summary,
        format!("executed {} ({})", job.name, job.domain)
    );
    Ok(())
}
