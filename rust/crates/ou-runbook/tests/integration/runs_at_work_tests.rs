//! Runs as the servers' workers carry them out (#16939, #16981): one worker at a time is at a
//! run, however many things ask for it to go on, each of its steps is carried out once, what is
//! done of it is written as it goes, and it takes as long as its steps do (Node's
//! `RunRunbook.runExecution`, on a queue that holds one job of a run).

use async_trait::async_trait;
use axum::body::Body;
use axum::extract::State;
use axum::http::{Request, StatusCode, Uri};
use axum::Router;
use chrono::{DateTime, Utc};
use http_body_util::BodyExt as _;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::InteractionProps;
use ou_http_kit::{AllowlistEntry, SsrfPolicy};
use ou_jobs::PgJobQueue;
use ou_runbook::engine::WorkerStepExecutor;
use ou_runbook::{
    read_runbook_steps, DefaultWorkerStepExecutor, InMemoryRunbookQueue, PgRunbookServerState,
    PgRunbookStore, RegisteredRunner, Runbook, RunbookExecutionEngine, RunbookExecutionStatus,
    RunbookJobExecutor, RunbookStep, RunbookTriggerType, RunnerCapabilitySet,
    RunnerConnectionStatus, RunnerJobResult, ServerSecurityConfig, StartRunbookRequest,
};
use ou_workers::execution::{
    InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder, NoopBootMigrationHooks,
};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{
    DriverSettings, InMemoryQueueBackend, JobProcessOutcome, PgQueueBackend, WorkerConfig,
    WorkerQueueBackend, WorkerRuntime,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::types::Json;
use sqlx::PgPool;
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::watch;
use tokio::task::AbortHandle;
use tower::ServiceExt as _;
use uuid::Uuid;

pub(crate) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The key of the Runner `id`: no two have the same.
pub(crate) fn runner_key(id: Uuid) -> String {
    format!("key-of-{id}")
}

/// How long a test waits for what workers do: far more than they take on a busy machine.
const WITHIN: Duration = Duration::from_secs(60);

/// Waits until `look` finds what it looks for.
async fn eventually<T, F, Fut>(what: &str, look: F) -> TestResult<T>
where
    F: Fn() -> Fut,
    Fut: Future<Output = TestResult<Option<T>>>,
{
    let deadline = tokio::time::Instant::now() + WITHIN;
    loop {
        if let Some(found) = look().await? {
            return Ok(found);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!("not within {WITHIN:?}: {what}").into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// What the HTTP steps of a test call. It keeps the path of every request, and answers those of
/// one path only once it is let go.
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

    fn let_go(&self) {
        self.held.send_replace(None);
    }

    fn asked(&self) -> Vec<String> {
        self.asked.lock().clone()
    }

    /// Waits until `path` was asked `times` times.
    async fn is_asked(&self, path: &str, times: usize) -> TestResult {
        eventually(&format!("{path} is asked {times} times"), || async {
            let asked = self.asked().iter().filter(|asked| *asked == path).count();
            Ok((asked >= times).then_some(()))
        })
        .await
    }

    /// A step that calls `path`.
    fn step(&self, path: &str) -> Value {
        let url = format!("http://api.test:{}{path}", self.port);
        json!({
            "id": path, "title": path, "type": "HttpRequest",
            "config": { "url": url, "method": "GET", "timeoutInMs": 30_000 },
        })
    }
}

/// A server on `pool`: its routes, and the worker of its runs.
pub(crate) struct Server {
    pool: PgPool,
    pub(crate) state: PgRunbookServerState,
    runtime: Arc<WorkerRuntime>,
}

/// A worker of the runbooks' queue, `name` among those of its database.
async fn worker(
    name: &str,
    queue: Arc<dyn WorkerQueueBackend>,
    runs: RunbookJobExecutor,
) -> TestResult<Arc<WorkerRuntime>> {
    let settings = [("APP_VERSION", "18.8.0"), ("WORKER_QUEUES", "Runbook")];
    let mut config = WorkerConfig::from_env(&EnvSource::from_pairs(settings));
    config.worker_id = name.to_owned();
    let runtime = Arc::new(WorkerRuntime::new(
        config,
        queue,
        Arc::new(InMemoryCronLeaseStore::new()),
        Arc::new(LocalCacheBackend::new(16)),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            InMemoryOwnerProbeRunner::new(),
        ))),
    ));
    Arc::new(runs).register_on(&runtime);
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;
    Ok(runtime)
}

impl Server {
    pub(crate) async fn new(pool: &PgPool, name: &str) -> TestResult<Self> {
        let steps = DefaultWorkerStepExecutor {
            ssrf_policy: SsrfPolicy {
                allowlist: vec![AllowlistEntry::ExactHost("api.test".to_owned())],
                ..SsrfPolicy::default()
            },
            fixed_ips: Some(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)]),
            ..DefaultWorkerStepExecutor::default()
        };
        let state = PgRunbookServerState::with_store(
            Arc::new(PgRunbookStore::new(pool.clone())),
            Arc::new(steps),
            ServerSecurityConfig::default(),
            None,
            None,
            name,
            Arc::new(LocalCacheBackend::new(16)),
        );
        let runs = RunbookJobExecutor::with_pg_store(state.engine(), state.store());
        let queue = Arc::new(PgQueueBackend::new(pool.clone()));
        Ok(Self {
            pool: pool.clone(),
            state,
            runtime: worker(name, queue, runs).await?,
        })
    }

    /// Has its worker take what is queued, until the test ends or the worker is killed. Its jobs
    /// are its own for `lease` at a time, and it looks for those of workers that are gone each
    /// `look_for_lost`.
    pub(crate) fn work(&self, lease: Duration, look_for_lost: Duration) -> AbortHandle {
        let settings = DriverSettings {
            lock_duration: Some(lease),
            stalled_check_every: Some(look_for_lost),
            ..DriverSettings::default()
        };
        let work = Arc::clone(&self.runtime).run(settings, std::future::pending());
        tokio::spawn(work).abort_handle()
    }

    /// Starts a run of a new runbook of `project` that holds `steps`.
    pub(crate) async fn start(&self, project: Uuid, steps: Value) -> TestResult<Uuid> {
        let runbook = runbook(project, steps);
        self.state.store().upsert_runbook(&runbook).await?;
        Ok(start(&self.state.engine(), runbook).await?)
    }

    /// The run's row.
    pub(crate) async fn row(&self, run: Uuid) -> TestResult<Value> {
        let sql = r#"SELECT to_jsonb(run) FROM "RunbookExecution" run WHERE "_id" = $1"#;
        let Json(row) = sqlx::query_scalar::<_, Json<Value>>(sql)
            .bind(run)
            .fetch_one(&self.pool)
            .await?;
        Ok(row)
    }

    pub(crate) async fn is(&self, run: Uuid, status: &str) -> TestResult {
        eventually(&format!("the run is {status}"), || async {
            Ok((self.row(run).await?["status"] == status).then_some(()))
        })
        .await
    }

    /// The statuses of the jobs the run's steps sent to Runners.
    async fn jobs_of(&self, run: Uuid) -> TestResult<Vec<String>> {
        let sql = r#"SELECT "status" FROM "RunnerJob" WHERE "runbookExecutionId" = $1"#;
        Ok(sqlx::query_scalar(sql)
            .bind(run)
            .fetch_all(&self.pool)
            .await?)
    }

    /// What its Runner routes answer `runner`.
    pub(crate) async fn answer_runner(
        &self,
        runner: Uuid,
        path: &str,
        mut body: Value,
    ) -> TestResult<Value> {
        body["agentId"] = json!(runner);
        body["agentKey"] = json!(runner_key(runner));
        let request = Request::post(format!("/runner-ingest/{path}"))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let response = self.state.router().oneshot(request).await?;
        let status = response.status();
        let answer = response.into_body().collect().await?.to_bytes();
        let answer: Value = serde_json::from_slice(&answer)?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        Ok(answer)
    }
}

fn runbook(project: Uuid, steps: Value) -> Runbook {
    Runbook {
        id: Uuid::new_v4(),
        project_id: project,
        name: "Recover the API".to_owned(),
        is_enabled: true,
        is_webhook_enabled: false,
        webhook_secret_key: None,
        steps: read_runbook_steps(Some(&steps)),
        next_scheduled_run_at: None,
        schedule_interval_secs: None,
    }
}

async fn start(
    engine: &RunbookExecutionEngine,
    runbook: Runbook,
) -> Result<Uuid, ou_runbook::EngineError> {
    let request = StartRunbookRequest {
        runbook_id: runbook.id,
        project_id: runbook.project_id,
        trigger_type: RunbookTriggerType::Manual,
        trigger_details: None,
        inputs_body: None,
        raw_body_len: None,
        incident_id: None,
        alert_id: None,
        scheduled_maintenance_id: None,
        triggered_by_user_id: None,
    };
    engine.upsert_runbook(runbook);
    let run = engine.start_execution(request, Utc::now()).await?;
    Ok(run.id)
}

/// A database that holds a project, with the queue's tables; `None` to skip.
pub(crate) async fn database() -> TestResult<Option<(ou_testkit::TestPgDatabase, PgPool, Uuid)>> {
    let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    PgJobQueue::new(pool.clone()).ensure_schema().await?;
    let project = json!({ "name": "Acme", "slug": "acme" });
    let project = crate::run_access_pg_tests::row(&pool, "Project", project).await?;
    Ok(Some((db, pool, project)))
}

/// The project's Runner.
pub(crate) async fn runner(server: &Server, project: Uuid) -> TestResult<Uuid> {
    let runner = Uuid::new_v4();
    server
        .state
        .store()
        .upsert_runner(&RegisteredRunner {
            id: runner,
            project_id: Some(project),
            key: runner_key(runner),
            is_global_runner: false,
            is_kubernetes_agent: false,
            cluster_identifier: None,
            capabilities: RunnerCapabilitySet {
                can_run_runbooks: true,
                can_run_code_fix_tasks: false,
                can_run_ai_commands: false,
            },
            version: Some("18.8.0".to_owned()),
            host_info: json!({}),
            takes_code_fixes: None,
            connection_status: RunnerConnectionStatus::Connected,
            last_alive: Some(Utc::now()),
            diagnostic_log_lines: Vec::new(),
        })
        .await?;
    Ok(runner)
}

/// A lease no busy machine lets lapse, and a look for lost jobs that never comes in a test.
pub(crate) const LONG: Duration = Duration::from_secs(600);

/// #16939: the look at a Runner's job that comes when its claim window ends, the Runner's answer
/// and a person's click each asked for the run to go on, and each was a job of its own. While one
/// of them waited for a slow address, the next sent the same request again.
#[tokio::test]
async fn a_request_is_sent_once_whatever_asks_for_its_run_meanwhile() -> TestResult {
    let (_db, pool, project) = ou_testkit::or_skip!(database().await?);
    let target = Target::holding("/slow").await?;
    let first = Server::new(&pool, "first").await?;
    let second = Server::new(&pool, "second").await?;
    first.work(LONG, LONG);
    second.work(LONG, LONG);
    let runner = runner(&first, project).await?;
    let restart = json!({
        "id": "restart", "title": "Restart", "type": "Bash",
        "config": { "script": "echo ok", "agentId": runner, "claimTimeoutInMs": 1_000 },
    });
    let steps = json!([restart, target.step("/slow"), target.step("/after")]);
    let run = first.start(project, steps).await?;

    // The Runner takes the job in its window, and answers another server than gave it out.
    let job = eventually("the Runner has a job", || async {
        let taken = first.answer_runner(runner, "claim-next-job", json!({}));
        Ok(taken.await?["job"]["jobId"].as_str().map(str::to_owned))
    })
    .await?;
    let window_ends = Utc::now() + Duration::from_secs(1);
    let result = json!({ "success": true, "output": "ok", "exitCode": 0 });
    let kept = second
        .answer_runner(runner, &format!("job/{job}/result"), result)
        .await?;
    assert_eq!(kept["accepted"], json!(true), "{kept}");

    // The slow address is asked. While it takes its time the window ends, a second after which
    // the run was to look at its job, and other things ask for the run to go on.
    target.is_asked("/slow", 1).await?;
    let queue = PgQueueBackend::new(pool.clone());
    let mut asked_again = 0;
    while asked_again < 5 || Utc::now() < window_ends + Duration::from_secs(2) {
        let again = ou_jobs::runbook_execution_job(run, Utc::now(), Duration::ZERO);
        queue.enqueue(&again).await?;
        asked_again += 1;
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    assert_eq!(target.asked(), ["/slow"]);

    target.let_go();
    second.is(run, "Completed").await?;
    assert_eq!(target.asked(), ["/slow", "/after"]);
    // Whatever asked for the run is dealt with, and the run is as it ended.
    let ended = second.row(run).await?;
    eventually("the queue is empty", || async {
        let waiting = queue.backlog_size(QueueName::Runbook).await?;
        Ok((waiting == 0).then_some(()))
    })
    .await?;
    assert_eq!(
        second.row(run).await?["stepExecutions"],
        ended["stepExecutions"]
    );
    assert_eq!(target.asked().len(), 2);
    Ok(())
}

/// #16981: nothing of a run could be seen before the whole of it ended.
#[tokio::test]
async fn how_far_a_run_is_can_be_read_while_its_step_works() -> TestResult {
    let (_db, pool, project) = ou_testkit::or_skip!(database().await?);
    let target = Target::holding("/slow").await?;
    let server = Server::new(&pool, "server").await?;
    server.work(LONG, LONG);
    let steps = ["/first", "/slow", "/after"].map(|path| target.step(path));
    let run = server.start(project, json!(steps)).await?;

    target.is_asked("/slow", 1).await?;
    let row = server.row(run).await?;
    let step = |index: usize| &row["stepExecutions"][index];
    assert_eq!(row["status"], "Running", "{row}");
    assert!(row["startedAt"].is_string(), "{row}");
    assert!(row["completedAt"].is_null(), "{row}");
    assert_eq!(step(0)["status"], "Completed", "{row}");
    assert!(step(0)["completedAt"].is_string(), "{row}");
    let output = step(0)["output"].as_str().unwrap_or_default();
    assert!(output.contains("done"), "{row}");
    assert_eq!(step(1)["status"], "Running", "{row}");
    assert!(step(1)["completedAt"].is_null(), "{row}");
    assert_eq!(step(2)["status"], "Pending", "{row}");
    // The sweep for stuck runs leaves it alone until the step at work has had all of its time.
    let time = |value: &Value| -> TestResult<DateTime<Utc>> {
        let text = value.as_str().ok_or("not a time")?;
        Ok(DateTime::parse_from_rfc3339(text)?.with_timezone(&Utc))
    };
    let had_its_time = time(&step(1)["startedAt"])? + Duration::from_secs(30);
    assert!(time(&row["stuckAfter"])? > had_its_time, "{row}");

    target.let_go();
    server.is(run, "Completed").await?;
    let row = server.row(run).await?;
    assert!(row["completedAt"].is_string(), "{row}");
    assert!(row["stuckAfter"].is_null(), "{row}");
    assert_eq!(target.asked(), ["/first", "/slow", "/after"]);
    Ok(())
}

/// #16981: a run whose server was killed began again from its first step.
#[tokio::test]
async fn a_run_whose_server_is_killed_goes_on_from_its_last_step() -> TestResult {
    let (_db, pool, project) = ou_testkit::or_skip!(database().await?);
    let target = Target::holding("/second").await?;
    let killed = Server::new(&pool, "killed").await?;
    let work = killed.work(Duration::from_secs(2), LONG);
    let steps = ["/first", "/second", "/third"].map(|path| target.step(path));
    let run = killed.start(project, json!(steps)).await?;
    target.is_asked("/second", 1).await?;
    work.abort();

    // Another server finds the job nobody works on any more. The step that is done stays done;
    // the one that was at work is carried out again, as nobody knows what came of it.
    let other = Server::new(&pool, "other").await?;
    other.work(LONG, Duration::from_millis(100));
    target.is_asked("/second", 2).await?;
    target.let_go();
    other.is(run, "Completed").await?;
    assert_eq!(target.asked(), ["/first", "/second", "/second", "/third"]);
    Ok(())
}

/// A run cancelled in the moment one of its steps is being sent to a Runner: no job is left that
/// a Runner would take.
#[tokio::test]
async fn a_run_cancelled_as_its_step_is_sent_leaves_no_job_to_take() -> TestResult {
    let (_db, pool, project) = ou_testkit::or_skip!(database().await?);
    let server = Server::new(&pool, "server").await?;
    server.work(LONG, LONG);
    let runner = runner(&server, project).await?;

    // Every new job waits for a lock the test holds.
    let mut lock = pool.acquire().await?;
    sqlx::raw_sql(
        r#"
        SELECT pg_advisory_lock(16939);
        CREATE FUNCTION wait_to_send() RETURNS trigger LANGUAGE plpgsql AS
            $$ BEGIN PERFORM pg_advisory_xact_lock_shared(16939); RETURN NEW; END $$;
        CREATE TRIGGER wait_to_send BEFORE INSERT ON "RunnerJob"
            FOR EACH ROW EXECUTE FUNCTION wait_to_send();
        "#,
    )
    .execute(&mut *lock)
    .await?;
    let step = json!({
        "id": "restart", "title": "Restart", "type": "Bash",
        "config": { "script": "echo ok", "agentId": runner },
    });
    let run = server.start(project, json!([step])).await?;
    eventually("the step's job is being written", || async {
        let sql = "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND objid = 16939 \
                   AND NOT granted";
        let waiting: i64 = sqlx::query_scalar(sql).fetch_one(&server.pool).await?;
        Ok((waiting > 0).then_some(()))
    })
    .await?;

    let engine = server.state.engine();
    let cancelled = engine
        .cancel_execution(run, project, &InteractionProps::root(), Utc::now())
        .await?;
    assert_eq!(cancelled.status, RunbookExecutionStatus::Cancelled);
    sqlx::raw_sql("SELECT pg_advisory_unlock(16939)")
        .execute(&mut *lock)
        .await?;

    eventually("the job that was sent is called back", || async {
        Ok((server.jobs_of(run).await? == ["Cancelled"]).then_some(()))
    })
    .await?;
    let taken = server
        .answer_runner(runner, "claim-next-job", json!({}))
        .await?;
    assert_eq!(taken["job"], Value::Null);
    let row = server.row(run).await?;
    assert_eq!(row["status"], "Cancelled", "{row}");
    assert_eq!(row["stepExecutions"][0]["status"], "Cancelled", "{row}");
    Ok(())
}

/// A worker whose requests and agents take as long as their steps say, and one that never ends.
#[derive(Debug)]
struct SlowSteps;

impl SlowSteps {
    async fn carry_out(step: &RunbookStep) -> RunnerJobResult {
        match step.payload["takesMs"].as_u64() {
            Some(takes) => tokio::time::sleep(Duration::from_millis(takes)).await,
            None => std::future::pending().await,
        }
        RunnerJobResult {
            success: true,
            output: "done".to_owned(),
            structured_output: None,
            exit_code: None,
            error_message: None,
        }
    }
}

#[async_trait]
impl WorkerStepExecutor for SlowSteps {
    async fn execute_http_step(&self, step: &RunbookStep) -> RunnerJobResult {
        Self::carry_out(step).await
    }

    async fn execute_ai_step(
        &self,
        step: &RunbookStep,
        _inputs: &Map<String, Value>,
    ) -> RunnerJobResult {
        Self::carry_out(step).await
    }
}

/// #16981: a run was cut off when its steps had taken two minutes together, one step or many.
#[tokio::test(start_paused = true)]
async fn a_run_takes_as_long_as_its_steps() -> TestResult {
    let minutes = |minutes: u64| minutes * 60_000;
    let request = |takes: Value, limit: u64| {
        json!({
            "id": Uuid::new_v4(), "title": "Call", "type": "HttpRequest",
            "continueOnFailure": takes.is_null(),
            "config": { "url": "http://api.test/", "takesMs": takes, "timeoutInMs": limit },
        })
    };
    let ask = json!({
        "id": "ask", "title": "Ask", "type": "AI",
        "config": { "prompt": "Why?", "takesMs": minutes(50) },
    });
    let steps = json!([
        request(json!(100_000), minutes(2)),
        request(json!(100_000), minutes(2)),
        request(json!(minutes(9)), minutes(10)),
        // One that never ends is given up, and those after it still run.
        request(Value::Null, 30_000),
        ask,
        request(json!(1_000), 30_000),
    ]);

    let engine =
        RunbookExecutionEngine::new(Arc::new(InMemoryRunbookQueue::new()), Arc::new(SlowSteps));
    let engine = Arc::new(engine);
    let queue = Arc::new(InMemoryQueueBackend::new());
    let runs = RunbookJobExecutor::new(Arc::clone(&engine));
    let runtime = worker("worker", queue.clone(), runs).await?;
    let run = start(&engine, runbook(Uuid::new_v4(), steps)).await?;
    queue
        .enqueue(&ou_jobs::runbook_execution_job(
            run,
            Utc::now(),
            Duration::ZERO,
        ))
        .await?;

    let done = runtime.process_next_job(QueueName::Runbook).await?;
    assert!(
        matches!(
            done,
            Some(JobProcessOutcome::OneOff {
                succeeded: true,
                ..
            })
        ),
        "{done:?}"
    );
    let run = engine.get_execution(run).ok_or("the run is gone")?;
    let failures: Vec<Option<&str>> = run
        .step_executions
        .iter()
        .map(|state| state.error_message.as_deref())
        .collect();
    let given_up = Some("This step did not finish within its time limit (30s).");
    assert_eq!(failures, [None, None, None, given_up, None, None]);
    assert_eq!(run.status, RunbookExecutionStatus::Completed);
    Ok(())
}
