//! How long a run may take (`WORKFLOW_TIMEOUT_IN_MS`), from its job on the queue to what its log
//! says. The tests play the time: tokio's clock goes on to what is waited for next.

use std::sync::Arc;
use std::time::Duration;

use chrono::{TimeDelta, Utc};
use ou_config::EnvSource;
use ou_jobs::EnqueueJob;
use ou_runtime::shared_memory::SharedMemory;
use ou_workers::execution::NoopBootMigrationHooks;
use ou_workers::queues::QueueName;
use ou_workers::{JobProcessOutcome, WorkerConfig, WorkerRuntime};
use ou_workflow::{
    enqueue_workflow_run, ExecuteWorkflowRequest, InMemoryWorkflowQueue, InMemoryWorkflowStore,
    PgWorkflowQueue, WorkflowEngine, WorkflowEngineConfig, WorkflowJobExecutor, WorkflowLogRecord,
    WorkflowStatus, WorkflowStore, WORKFLOW_TIMEOUT_JOB_NAME,
};
use serde_json::json;

use crate::workflow_engine_suite::{
    edge, engine_with, log_record, node, request, said, workflow, SlowBackend,
};

type Fallible<T> = Result<T, Box<dyn std::error::Error>>;
type TestResult = Fallible<()>;

const MINUTE: Duration = Duration::from_secs(60);
const TEN_MINUTES_MS: u64 = 600_000;

/// The engine of a server whose `WORKFLOW_TIMEOUT_IN_MS` is `limit_ms`, with a workflow of `steps`
/// steps that take `each`.
fn told(
    limit_ms: u64,
    steps: usize,
    each: Duration,
) -> (WorkflowEngine, Arc<InMemoryWorkflowStore>) {
    let mail = |at: usize| {
        let to = json!({ "to": "a@example.com" });
        node(&format!("step-{at}"), "send-email", to)
    };
    let mut nodes = vec![node("start", "manual", json!({}))];
    nodes.extend((1..=steps).map(mail));
    let edges = nodes
        .windows(2)
        .map(|pair| edge(&pair[0].id, "success", &pair[1].id))
        .collect();
    let (mut engine, store) = engine_with(vec![workflow("slow", nodes, edges)]);
    engine.config = WorkflowEngineConfig::from_lookup(|key| {
        (key == "WORKFLOW_TIMEOUT_IN_MS").then(|| limit_ms.to_string())
    });
    engine.integration_backend = Arc::new(SlowBackend(each));
    (engine, store)
}

/// Has a worker of that server take `job` from the queue, and bring it to its end.
async fn work(engine: WorkflowEngine, job: &EnqueueJob) -> TestResult {
    let runtime = WorkerRuntime::in_memory(WorkerConfig::from_env(&EnvSource::new()));
    Arc::new(WorkflowJobExecutor::new(Arc::new(engine))).register_on(&runtime);
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;
    runtime.queue_backend().enqueue(job).await?;
    let ended = runtime.process_next_job(QueueName::Workflow).await?;
    let is_done = matches!(
        ended,
        Some(JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        })
    );
    assert!(is_done, "{ended:?}");
    Ok(())
}

/// What a run of the workflow of [`told`] comes to that asks for `asked_ms`.
async fn run(
    (engine, store): (WorkflowEngine, Arc<InMemoryWorkflowStore>),
    asked_ms: Option<u64>,
) -> Fallible<WorkflowLogRecord> {
    let queue = InMemoryWorkflowQueue::default();
    let asked = ExecuteWorkflowRequest {
        timeout_ms: asked_ms,
        ..request("slow")
    };
    enqueue_workflow_run(store.as_ref(), &queue, asked, None).await?;
    let job = queue.pop_front().ok_or("no job")?;
    work(engine, &PgWorkflowQueue::build_enqueue_job(&job)).await?;
    let mut runs = store.list_logs_for_workflow("slow", 10).await?;
    Ok(runs.pop().ok_or("no run")?)
}

/// The job that ends the runs whose server is gone.
fn look_for_abandoned_runs() -> EnqueueJob {
    let payload = json!({ "jobName": WORKFLOW_TIMEOUT_JOB_NAME, "isScheduledRun": false });
    EnqueueJob::new(QueueName::Workflow.as_str(), payload)
}

fn why_it_timed_out(limit_ms: u64) -> String {
    format!("Workflow execution time was more than {limit_ms}ms and workflow timed-out.")
}

#[tokio::test(start_paused = true)]
async fn a_run_may_take_as_long_as_the_server_is_told() -> TestResult {
    let of_four_minutes = |steps| told(TEN_MINUTES_MS, steps, 4 * MINUTE);
    for steps in [1, 2] {
        let log = run(of_four_minutes(steps), None).await?;
        assert_eq!(log.workflow_status, WorkflowStatus::Success, "{}", log.logs);
        assert_eq!(log.step_trace.len(), steps + 1);
    }

    let log = run(of_four_minutes(4), None).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Timeout, "{}", log.logs);
    let ran = log.step_trace.iter().map(|step| step.node_id.as_str());
    let ran: Vec<&str> = ran.collect();
    assert_eq!(ran, ["start", "step-1", "step-2", "step-3"]);
    let (lines, why) = (said(&log), why_it_timed_out(TEN_MINUTES_MS));
    let second = "Completed Execution Component: step-2";
    assert!(lines.contains(&second), "{lines:?}");
    let last = [why.as_str(), "Workflow Timed out."];
    assert!(lines.ends_with(&last), "{lines:?}");
    Ok(())
}

/// The engine ends a run whose time is up, and writes its log. The run's job is not over before,
/// whatever the limit is, also when the run waited for memory as long as one may.
#[tokio::test(start_paused = true)]
async fn the_job_of_a_run_is_never_over_before_the_run() -> TestResult {
    for limit in [
        Duration::from_secs(1),
        2 * MINUTE,
        10 * MINUTE,
        600 * MINUTE,
    ] {
        // The memory that all runs share is one place, which another run has for five minutes.
        let shared: &'static SharedMemory = Box::leak(Box::new(SharedMemory::of_megabytes(1, 0)));
        let mut other = shared.share();
        other.hold(8 * 1024 * 1024, Duration::ZERO).await?;
        let gives_back = async {
            tokio::time::sleep(Duration::from_secs(299)).await;
            drop(other);
        };
        let limit_ms = u64::try_from(limit.as_millis())?;
        let (mut engine, store) = told(limit_ms, 1, limit + Duration::from_secs(5));
        engine.config.shared_memory = shared;
        // A run may ask for less time than the server gives, not for an hour more.
        let asked_ms = Some(limit_ms + 3_600_000);

        let (log, ()) = tokio::join!(run((engine, store), asked_ms), gives_back);

        let (log, why) = (log?, why_it_timed_out(limit_ms));
        assert_eq!(log.workflow_status, WorkflowStatus::Timeout, "{}", log.logs);
        assert!(said(&log).contains(&why.as_str()), "{}", log.logs);
        let waited = "The run waited 299 seconds for memory that other runs held.";
        assert!(said(&log).contains(&waited), "{}", log.logs);
    }
    Ok(())
}

#[tokio::test]
async fn a_run_has_twice_its_time_before_it_counts_as_abandoned() -> TestResult {
    let (engine, store) = told(TEN_MINUTES_MS, 0, MINUTE);
    let now = Utc::now();
    let silent_for = [11, 19, 21].map(|minutes| (minutes, format!("silent-for-{minutes}")));
    for (minutes, id) in &silent_for {
        let mut log = log_record(id, "slow", WorkflowStatus::Running);
        log.updated_at = now - TimeDelta::minutes(*minutes);
        store.save_log(log).await?;
    }

    work(engine, &look_for_abandoned_runs()).await?;

    let mut statuses = Vec::new();
    for (_, id) in &silent_for {
        statuses.push(store.get_log(id).await?.map(|log| log.workflow_status));
    }
    let [running, ended] = [WorkflowStatus::Running, WorkflowStatus::Error].map(Some);
    assert_eq!(statuses, [running, running, ended]);
    Ok(())
}

/// A number that stands for no limit is as good as none, for the runs and for the look for those
/// whose server is gone.
#[tokio::test(start_paused = true)]
async fn a_limit_past_all_dates_is_no_limit() -> TestResult {
    let limit_ms = 9_999_999_999_999_999;
    let log = run(told(limit_ms, 1, 600 * MINUTE), None).await?;
    assert_eq!(log.workflow_status, WorkflowStatus::Success, "{}", log.logs);

    let (engine, store) = told(limit_ms, 0, MINUTE);
    let at_work = log_record("at-work", "slow", WorkflowStatus::Running);
    store.save_log(at_work).await?;
    work(engine, &look_for_abandoned_runs()).await?;
    let log = store.get_log("at-work").await?.ok_or("no run")?;
    assert_eq!(log.workflow_status, WorkflowStatus::Running, "{}", log.logs);
    Ok(())
}
