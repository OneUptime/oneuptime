//! Runs whose job comes late or twice, or whose server stops in the middle (#17239): the queue
//! hands their job out again, as Node's did, and what it does then is told by the job and by the
//! run's row.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::Uri;
use axum::Router;
use chrono::Utc;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_jobs::PgJobQueue;
use ou_workers::cron::{WorkerJobContext, WorkerJobHandler};
use ou_workers::execution::{
    InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder, JobDeadline,
    NoopBootMigrationHooks,
};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{DriverSettings, PgQueueBackend, WorkerConfig, WorkerRuntime};
use ou_workflow::engine::{enqueue_workflow_run, EnqueuedWorkflowRun, WorkflowStore};
use ou_workflow::{
    InMemoryWorkflowQueue, InMemoryWorkflowStore, PgWorkflowQueue, QueuedWorkflowJob,
    RecordingIntegrationBackend, TimeoutJobsSweeper, WorkflowEngine, WorkflowJobExecutor,
    WorkflowStatus, WORKFLOW_RUN_JOB_NAME,
};
use parking_lot::Mutex;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::AbortHandle;

use crate::workflow_engine_suite::{edge, lines_of_step, log_record, node, request, workflow};
use crate::workflow_store::{
    built_step, engine_on, seed_project, seed_workflow, start, start_of, RunRow, Store,
};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// How long a test waits for what workers do: far more than they take on a busy machine.
const WITHIN: Duration = Duration::from_secs(60);
/// A lease no busy machine lets lapse, and a look for lost jobs that never comes in a test.
pub(crate) const LONG: Duration = Duration::from_secs(600);

/// Waits until `look` finds what it looks for.
async fn eventually<F, Fut>(what: &str, look: F) -> TestResult
where
    F: Fn() -> Fut,
    Fut: Future<Output = TestResult<bool>>,
{
    let deadline = tokio::time::Instant::now() + WITHIN;
    while !look().await? {
        if tokio::time::Instant::now() >= deadline {
            return Err(format!("not within {WITHIN:?}: {what}").into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

/// What the steps of a test call. It keeps the path of every request, and answers those of one
/// path only once it is let go.
#[derive(Debug, Clone)]
struct Target {
    port: u16,
    asked: Arc<Mutex<Vec<String>>>,
    held: Arc<watch::Sender<Option<&'static str>>>,
}

async fn answer(State(target): State<Target>, uri: Uri) -> &'static str {
    target.asked.lock().push(uri.path().to_owned());
    let mut held = target.held.subscribe();
    let _ = held
        .wait_for(|held| held.is_none_or(|path| path != uri.path()))
        .await;
    "done"
}

impl Target {
    async fn holding(path: &'static str) -> TestResult<Self> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let target = Self {
            port: listener.local_addr()?.port(),
            asked: Arc::default(),
            held: Arc::new(watch::Sender::new(Some(path))),
        };
        let app = Router::new().fallback(answer).with_state(target.clone());
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(target)
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().clone()
    }

    async fn is_asked(&self, path: &str, times: usize) -> TestResult {
        eventually(&format!("{path} is asked {times} times"), || async {
            Ok(self.asked().iter().filter(|asked| *asked == path).count() >= times)
        })
        .await
    }

    /// A step that calls `path`, named after it.
    fn step(&self, path: &str) -> Value {
        let url = format!("http://127.0.0.1:{}{path}", self.port);
        built_step(path, "api-get", json!({ "url": url }))
    }
}

/// A chain of steps after a manual trigger, each on the Success or Out output of the one before.
fn chain(steps: Vec<Value>) -> Value {
    let mut nodes = vec![built_step("start", "manual", json!({}))];
    nodes.extend(steps);
    chain_of(nodes)
}

/// [`chain`] of steps that begin with their trigger.
pub(crate) fn chain_of(nodes: Vec<Value>) -> Value {
    let edges: Vec<Value> = nodes
        .windows(2)
        .map(|pair| {
            let port = match pair[0]["data"]["metadataId"].as_str() {
                Some("manual" | "api-get" | "javascript" | "json-to-text") => "success",
                _ => "out",
            };
            json!({ "source": pair[0]["id"], "sourceHandle": port, "target": pair[1]["id"] })
        })
        .collect();
    json!({ "nodes": nodes, "edges": edges })
}

/// Has a worker named `name` take the workflows' jobs, until the test ends or it is killed. Its
/// jobs are its own for `lease` at a time, and it looks for those of workers that are gone each
/// `look_for_lost`.
pub(crate) async fn work(
    store: &Store,
    name: &str,
    (lease, look_for_lost): (Duration, Duration),
) -> TestResult<AbortHandle> {
    let settings = [("APP_VERSION", "18.8.0"), ("WORKER_QUEUES", "Workflow")];
    let mut config = WorkerConfig::from_env(&EnvSource::from_pairs(settings));
    config.worker_id = name.to_owned();
    let runtime = Arc::new(WorkerRuntime::new(
        config,
        Arc::new(PgQueueBackend::new(store.pool.clone())),
        Arc::new(InMemoryCronLeaseStore::new()),
        Arc::new(LocalCacheBackend::new(16)),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            InMemoryOwnerProbeRunner::new(),
        ))),
    ));
    let mut engine = engine_on(
        store,
        &Arc::default(),
        Arc::new(RecordingIntegrationBackend::default()),
    );
    engine.queue = Arc::new(PgWorkflowQueue::new(PgJobQueue::new(store.pool.clone())));
    engine.config.ssrf_policy = SsrfPolicy {
        allowlist: vec![AllowlistEntry::ExactHost("127.0.0.1".to_string())],
        ..SsrfPolicy::default()
    };
    Arc::new(WorkflowJobExecutor::new(Arc::new(engine))).register_on(&runtime);
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;
    let settings = DriverSettings {
        lock_duration: Some(lease),
        stalled_check_every: Some(look_for_lost),
        ..DriverSettings::default()
    };
    Ok(tokio::spawn(runtime.run(settings, std::future::pending())).abort_handle())
}

/// Queues a run of a new workflow of `steps`, as whatever starts one does. Its id.
async fn queue_run(store: &Store, steps: Vec<Value>) -> TestResult<String> {
    let project = seed_project(&store.pool).await?;
    let columns = json!({ "graph": chain(steps) });
    let workflow = seed_workflow(&store.pool, &project, columns).await?;
    let jobs = PgJobQueue::new(store.pool.clone());
    jobs.ensure_schema().await?;
    let queue = PgWorkflowQueue::new(jobs);
    let run = start_of(&workflow, json!({}));
    match enqueue_workflow_run(&store.store, &queue, run, None).await? {
        EnqueuedWorkflowRun::Scheduled { workflow_log_id } => Ok(workflow_log_id),
        refused => Err(format!("{refused:?}").into()),
    }
}

pub(crate) async fn is(store: &Store, run: &str, status: &str) -> TestResult<RunRow> {
    eventually(&format!("the run is {status}"), || async {
        Ok(RunRow::read(&store.pool, run).await?.workflow_status == status)
    })
    .await?;
    Ok(RunRow::read(&store.pool, run).await?)
}

/// A run whose server is killed was left at Running for ten minutes and then failed. Another
/// server runs it again from its first step.
#[tokio::test]
async fn a_run_whose_server_is_killed_is_run_again() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let target = Target::holding("/second").await?;
    let steps = vec![
        target.step("/first"),
        target.step("/second"),
        built_step("say", "log", json!({ "value": "both answered" })),
    ];
    let run = queue_run(&store, steps).await?;
    let killed = work(&store, "killed", (Duration::from_secs(2), LONG)).await?;
    target.is_asked("/second", 1).await?;
    killed.abort();

    work(&store, "other", (LONG, Duration::from_millis(100))).await?;
    target.is_asked("/second", 2).await?;
    assert_eq!(
        RunRow::read(&store.pool, &run).await?.workflow_status,
        "Running"
    );
    target.held.send_replace(None);
    let row = is(&store, &run, "Success").await?;
    assert_eq!(target.asked(), ["/first", "/second", "/first", "/second"]);
    let last = lines_of_step(&row.logs, "say");
    assert_eq!(last, ["Value: ", "both answered"], "{}", row.logs);
    let started = "Executing Component: say";
    assert_eq!(row.logs.matches(started).count(), 1, "{}", row.logs);
    assert_eq!(row.resume_data, None);
    Ok(())
}

/// A run whose server is killed after its wait goes on from its wait once more: the steps before
/// it are not done a second time.
#[tokio::test]
async fn a_run_cut_off_after_its_wait_goes_on_from_its_wait() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let target = Target::holding("/after").await?;
    let steps = vec![
        target.step("/before"),
        built_step("found", "log", json!({ "value": "asked before the wait" })),
        built_step("wait", "sleep", json!({ "seconds": 1 })),
        target.step("/after"),
    ];
    let run = queue_run(&store, steps).await?;
    let killed = work(&store, "killed", (Duration::from_secs(2), LONG)).await?;
    target.is_asked("/after", 1).await?;
    killed.abort();

    work(&store, "other", (LONG, Duration::from_millis(100))).await?;
    target.is_asked("/after", 2).await?;
    target.held.send_replace(None);
    let row = is(&store, &run, "Success").await?;
    assert_eq!(target.asked(), ["/before", "/after", "/after"]);
    for step in ["found", "wait"] {
        let started = format!("Executing Component: {step}");
        assert_eq!(row.logs.matches(&started).count(), 1, "{}", row.logs);
    }
    assert_eq!(row.resume_data, None);
    Ok(())
}

/// The queue is behind: the clean-up marks a run that waits for more than five minutes as failed.
/// Its job is still in the queue, and when its turn comes the workflow runs, and its log is its
/// own. So does a run whose server stopped, when no server came back for ten minutes.
#[tokio::test]
async fn a_run_the_clean_up_gave_up_runs_when_its_job_is_taken() -> TestResult {
    let Some(store) = start().await? else {
        return Ok(());
    };
    let pool = &store.pool;
    let steps = || {
        vec![built_step(
            "say",
            "log",
            json!({ "value": "late, but done" }),
        )]
    };
    let not_taken = queue_run(&store, steps()).await?;
    let lost = queue_run(&store, steps()).await?;
    sqlx::query(
        "UPDATE \"WorkflowLog\" SET \"createdAt\" = now() - interval '20 minutes', \
         \"updatedAt\" = now() - interval '20 minutes', \
         \"workflowStatus\" = CASE WHEN \"_id\" = $1::uuid THEN 'Running' ELSE 'Scheduled' END",
    )
    .bind(&lost)
    .execute(pool)
    .await?;
    // The server that had it is gone since.
    sqlx::query(
        "UPDATE \"ou_jobs\" SET \"status\" = 'running', \"locked_by\" = 'gone', \
         \"lease_expires_at\" = now() - interval '15 minutes' \
         WHERE \"payload\"->'data'->>'workflowLogId' = $1",
    )
    .bind(&lost)
    .execute(pool)
    .await?;
    let sweeper = TimeoutJobsSweeper::default();
    let swept = sweeper.run_once(&store.store, Utc::now()).await?;
    assert_eq!((swept.scheduled_timed_out, swept.running_timed_out), (1, 1));
    for run in [&not_taken, &lost] {
        let row = RunRow::read(pool, run).await?;
        assert_eq!(row.workflow_status, "Error", "{}", row.logs);
    }

    work(&store, "back", (LONG, Duration::from_millis(100))).await?;
    for run in [&not_taken, &lost] {
        let row = is(&store, run, "Success").await?;
        let steps = lines_of_step(&row.logs, "say");
        assert_eq!(steps, ["Value: ", "late, but done"], "{}", row.logs);
        assert!(!row.logs.contains("timed out"), "{}", row.logs);
    }
    Ok(())
}

/// The job, as the queue hands it out: `is_resume` as it says it, and `cut_off` where a server
/// had it before.
fn context(run: &str, is_resume: Option<bool>, cut_off: bool) -> WorkerJobContext {
    let mut payload = json!({
        "jobName": WORKFLOW_RUN_JOB_NAME,
        "data": { "workflowId": "wf", "workflowLogId": run },
    });
    if let Some(is_resume) = is_resume {
        payload["data"]["isResume"] = json!(is_resume);
    }
    if cut_off {
        payload["stalledCounter"] = json!(1);
    }
    let deadline = JobDeadline::with_timeout(WITHIN);
    WorkerJobContext::new(
        WORKFLOW_RUN_JOB_NAME,
        QueueName::Workflow,
        payload,
        deadline,
    )
}

/// What each kind of job does with a run, by how far its row says it is.
#[tokio::test]
async fn a_job_runs_nothing_a_second_time() -> TestResult {
    let state = || json!({ "pendingStack": ["after"], "executedComponents": ["t", "wait"] });
    let steps = [Some("t"), Some("wait"), None];
    let rest = [Some("after"), None, None];
    let nothing: [Option<&str>; 3] = [None, None, None];
    let (starts, wakes, unsaid) = (Some(false), Some(true), None);
    let (again, first) = (true, false);
    let error = "Dec 3, 2026, 09:05:01 UTC: Step 'x' failed: no answer";
    let lost = "Dec 3, 2026, 09:05:01 UTC: Workflow execution timed out because the worker stopped before completing it.";
    let late =
        "Dec 3, 2026, 09:05:01 UTC: Workflow was not picked up by the runner and has timed out.";

    type Case<'a> = (
        (WorkflowStatus, &'a str, Option<Value>),
        (Option<bool>, bool),
        [Option<&'a str>; 3],
    );
    let mut cases: Vec<Case<'_>> = Vec::new();
    // A run that has ended is never run again, whatever comes for it.
    for (status, logs) in [
        (WorkflowStatus::Success, "Value: sent"),
        (WorkflowStatus::Timeout, "Workflow Timed out."),
        (WorkflowStatus::Error, error),
        (WorkflowStatus::WorkflowCountExceeded, "No plan for it."),
    ] {
        for is_resume in [starts, wakes, unsaid] {
            for cut_off in [first, again] {
                cases.push(((status, logs, None), (is_resume, cut_off), nothing));
            }
        }
    }
    let running = WorkflowStatus::Running;
    let waiting = WorkflowStatus::Waiting;
    cases.extend([
        // One that is at work is left to its server, unless that server is gone.
        ((running, "", None), (starts, first), nothing),
        ((running, "", None), (starts, again), steps),
        ((running, "", None), (unsaid, first), nothing),
        ((running, "", None), (unsaid, again), steps),
        ((running, "", None), (wakes, again), nothing),
        ((running, "", Some(state())), (wakes, first), nothing),
        ((running, "", Some(state())), (wakes, again), rest),
        ((running, "", Some(state())), (unsaid, again), rest),
        // It has gone on since the job that started it.
        ((running, "", Some(state())), (starts, again), nothing),
        // One that waits is woken by the job for that, not by one that started it.
        ((waiting, "", Some(state())), (starts, again), nothing),
        ((waiting, "", Some(state())), (wakes, first), rest),
        ((waiting, "", Some(state())), (wakes, again), rest),
        ((waiting, "", Some(state())), (unsaid, first), rest),
        // The clean-up gave it up, but here is its job.
        ((WorkflowStatus::Error, late, None), (starts, first), steps),
        ((WorkflowStatus::Error, late, None), (unsaid, first), steps),
        ((WorkflowStatus::Error, lost, None), (starts, again), steps),
        ((WorkflowStatus::Error, lost, None), (wakes, again), nothing),
    ]);

    for ((status, logs, resume_data), (is_resume, cut_off), ran) in cases {
        let case = format!("{status:?} {logs:?} {resume_data:?}: {is_resume:?} {cut_off}");
        let store = Arc::new(InMemoryWorkflowStore::default());
        store.upsert_workflow(workflow(
            "wf",
            vec![
                node("t", "manual", json!({})),
                node("wait", "sleep", json!({ "minutes": 5 })),
                node("after", "log", json!({ "value": "after" })),
            ],
            vec![edge("t", "success", "wait"), edge("wait", "out", "after")],
        ));
        let mut log = log_record("run", "wf", status);
        log.logs = logs.to_string();
        log.resume_data = resume_data;
        store.save_log(log.clone()).await?;
        let queue = Arc::new(InMemoryWorkflowQueue::default());
        let engine = WorkflowEngine::in_memory(Arc::clone(&store) as _, Arc::clone(&queue) as _);
        let executor = WorkflowJobExecutor::new(Arc::new(engine));
        executor.run(context("run", is_resume, cut_off)).await?;

        let now = store.get_log("run").await?.ok_or("no run")?;
        let done: Vec<&str> = now.step_trace.iter().map(|s| s.node_id.as_str()).collect();
        assert_eq!(
            done,
            ran.into_iter().flatten().collect::<Vec<_>>(),
            "{case}"
        );
        if ran == nothing {
            assert_eq!(
                (now.workflow_status, now.logs),
                (status, log.logs),
                "{case}"
            );
            assert_eq!(now.resume_data, log.resume_data, "{case}");
        }
        let wakes_later: Vec<bool> = queue
            .queued_jobs()
            .iter()
            .map(|job| job.is_resume)
            .collect();
        let expected: &[bool] = if ran == steps { &[true] } else { &[] };
        assert_eq!(wakes_later, expected, "{case}");
    }
    Ok(())
}

/// The job of a run says whether it starts the run or wakes it, as Node's does.
#[test]
fn a_runs_job_says_whether_it_starts_or_wakes_the_run() {
    for is_resume in [false, true] {
        let job = PgWorkflowQueue::build_enqueue_job(&QueuedWorkflowJob {
            request: request("wf"),
            delay_ms: 0,
            idempotency_key: None,
            is_resume,
        });
        assert_eq!(job.payload["data"]["isResume"], json!(is_resume));
    }
}

/// A job that wakes a run whose row is gone starts no run of its own.
#[tokio::test]
async fn a_job_that_wakes_a_run_that_is_gone_starts_none() -> TestResult {
    let store = Arc::new(InMemoryWorkflowStore::default());
    store.upsert_workflow(workflow(
        "wf",
        vec![node("t", "manual", json!({}))],
        Vec::new(),
    ));
    let engine = WorkflowEngine::in_memory(
        Arc::clone(&store) as _,
        Arc::new(InMemoryWorkflowQueue::default()) as _,
    );
    let executor = WorkflowJobExecutor::new(Arc::new(engine));
    let woken = executor.run(context("gone", Some(true), false)).await;
    let why = woken.err().map(|err| err.to_string()).unwrap_or_default();
    assert!(why.contains("execution state not found"), "{why}");
    assert!(store.get_log("gone").await?.is_none());
    Ok(())
}
