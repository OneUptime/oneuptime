//! Incoming Request monitors' jobs against PostgreSQL (#14140): a request
//! queued on MonitorIngest as ou-ingest queues it, run by the worker as
//! Node's `processIncomingRequestFromQueue` runs it, and judged against its
//! monitor as Node judges it (`fixtures/node_incoming_request.json`); and the
//! heartbeat sweep, `IncomingRequestMonitor:CheckHeartbeat`, that judges each
//! monitor on when it last received one. Statuses are written by the core on
//! the database (`PgCoreStore`), in Node's tables.

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_cache::{CacheBackend, CacheError, DistributedLock, LocalCacheBackend, LockLease};
use ou_config::EnvSource;
use ou_crypto::{encrypt, legacy_hash_bare};
use ou_db_pg::testing::{fresh_pool, until_a_statement_waits};
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::{CoreDomainConfig, CoreDomainState, MonitorStore, PgCoreStore};
use ou_jobs::PgJobQueue;
use ou_model_hooks::latest_incoming_request::readers_copy_for;
use ou_monitor::edge::{kept_monitor_key, key_digest, known_key, KnownKeys, KNOWN_KEY_TTL};
use ou_monitor::evaluator::{
    refusals, CoreStatusWriter, Evaluation, EvaluationError, MonitorStatusWriter,
    PgMonitorEvaluator, StatusChange, StatusWrite,
};
use ou_monitor::incoming_jobs::{
    check_stamp_fence_key, register_executors, settle, sweep_lock_key, CheckHeartbeat,
    IncomingRequestJob, SweepOutcome, CHECK_HEARTBEAT, SWEEP_BATCH_SIZE, SWEEP_LOCK_TTL,
};
use ou_monitor::incoming_request::{object_id_json, INCOMING_REQUEST};
use ou_monitor::incoming_secrets::{hash_secret, SecretGate};
use ou_monitor::ingest_jobs::{ingest_job, jobs, register, IngestError, IngestJob, QUEUE};
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeyColumn, MonitorKeys, PresentedKey};
use ou_monitor::records::MonitorRecords;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::{
    DeadlineReason, InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder,
    JobDeadline, NoopBootMigrationHooks,
};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{JobProcessOutcome, PgQueueBackend, WorkerConfig, WorkerRuntime};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::error::Error;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const NODE: &str = include_str!("../fixtures/node_incoming_request.json");

// The statuses Node's steps set: Offline, and Operational (the default).
const DOWN: &str = "c0ffee00-0000-4000-8000-0000000000aa";
const UP: &str = "c0ffee00-0000-4000-8000-0000000000bb";
// The criteria the steps meet.
const OFFLINE: &str = "c0ffee00-0000-4000-8000-000000000001";
const ONLINE: &str = "c0ffee00-0000-4000-8000-000000000002";
const BODY_SAYS_DOWN: &str = "c0ffee00-0000-4000-8000-000000000003";

fn id(text: &str) -> Uuid {
    Uuid::parse_str(text).unwrap_or_default()
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Node's steps: `heartbeat` (Offline when nothing was received in a
/// minute, Online when something was) or `withBody` (and a criteria on the
/// request's body and headers before them).
fn node_steps(name: &str) -> Result<Value, Box<dyn Error>> {
    let node: Value = serde_json::from_str(NODE)?;
    Ok(node["steps"]
        .as_array()
        .ok_or("the steps")?
        .iter()
        .find(|case| case["steps"] == name)
        .ok_or("a step")?["monitorSteps"]
        .clone())
}

/// Node's root cause for a step and request it judged.
fn node_root_cause(steps: &str, request: &str) -> Result<Value, Box<dyn Error>> {
    let node: Value = serde_json::from_str(NODE)?;
    Ok(node["steps"]
        .as_array()
        .ok_or("the steps")?
        .iter()
        .find(|case| case["steps"] == steps && case["request"] == request)
        .ok_or("a step")?["result"]["rootCause"]
        .clone())
}

async fn seed_project(pool: &PgPool, with_statuses: bool) -> Result<Uuid, sqlx::Error> {
    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Project', $2)"#,
    )
    .bind(project)
    .bind(format!("project-{project}"))
    .execute(pool)
    .await?;
    if with_statuses {
        for (status, name, operational) in [(DOWN, "Offline", false), (UP, "Operational", true)] {
            sqlx::query(
                r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority", "isOperationalState")
                   VALUES ($1, 1, $2, $3, $3, '#00ff00', 1, $4)"#,
            )
            .bind(id(status))
            .bind(project)
            .bind(name)
            .bind(operational)
            .execute(pool)
            .await?;
        }
    }
    Ok(project)
}

/// An Incoming Request monitor of `project` with `steps`, at `status`.
async fn seed_monitor(
    pool: &PgPool,
    project: Uuid,
    steps: &Value,
    status: &str,
) -> Result<Uuid, Box<dyn Error>> {
    let monitor = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, $3, $3, $4, $5, $6)"#,
    )
    .bind(monitor)
    .bind(project)
    .bind(format!("monitor-{monitor}"))
    .bind(INCOMING_REQUEST)
    .bind(id(status))
    .bind(steps)
    .execute(pool)
    .await?;
    Ok(monitor)
}

/// The monitor's status, as the core reads it from its row.
async fn status_of(store: &PgCoreStore, monitor: Uuid) -> Result<String, Box<dyn Error>> {
    Ok(store
        .get_monitor(&monitor.to_string())
        .await?
        .ok_or("the monitor's status")?
        .current_monitor_status_id)
}

/// Gives the monitor a URL key, kept encrypted under `secret`.
async fn give_key(pool: &PgPool, monitor: Uuid, secret: &str) -> Result<String, sqlx::Error> {
    let key = Uuid::new_v4().to_string();
    sqlx::query(
        r#"UPDATE "Monitor" SET "incomingRequestSecretKey" = $2, "incomingRequestSecretKeyHash" = $3 WHERE "_id" = $1"#,
    )
    .bind(monitor)
    .bind(encrypt(&key, secret))
    .bind(legacy_hash_bare(&key, secret))
    .execute(pool)
    .await?;
    Ok(key)
}

/// What the monitor's row holds of its requests.
#[derive(Debug)]
struct KeptRequests {
    first_measured_at: Option<DateTime<Utc>>,
    checked_at: Option<DateTime<Utc>>,
    readers_copy: Option<Value>,
    as_received: Option<Value>,
}

async fn kept(pool: &PgPool, monitor: Uuid) -> Result<KeptRequests, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "firstMeasuredAt", "incomingRequestMonitorHeartbeatCheckedAt",
                  "incomingMonitorRequest", "incomingMonitorRequestAsReceived"
           FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(monitor)
    .fetch_one(pool)
    .await?;
    Ok(KeptRequests {
        first_measured_at: row.try_get(0)?,
        checked_at: row.try_get(1)?,
        readers_copy: row.try_get(2)?,
        as_received: row.try_get(3)?,
    })
}

/// The core on the database, where it writes monitors' statuses and their
/// timelines in Node's tables.
fn domain(pool: &PgPool) -> (Arc<PgCoreStore>, Arc<CoreDomainState>) {
    let store = Arc::new(PgCoreStore::new(pool.clone()));
    let resolver = Arc::new(InMemoryAuthResolver::new(concat!(
        "incoming", "-jobs-", "test"
    )));
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        resolver,
        store.clone(),
    ));
    (store, state)
}

/// An evaluator on `pool`, writing statuses through `status`; the project
/// has no incident severity, so no record is opened.
fn evaluator(pool: &PgPool, status: Arc<dyn MonitorStatusWriter>) -> PgMonitorEvaluator {
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let records = MonitorRecords::new(pool.clone(), Arc::new(service), &EnvSource::new());
    PgMonitorEvaluator::new(
        pool.clone(),
        status,
        records,
        Arc::new(LocalCacheBackend::new(100)),
    )
}

fn core_evaluator(pool: &PgPool, state: &Arc<CoreDomainState>) -> PgMonitorEvaluator {
    evaluator(pool, Arc::new(CoreStatusWriter::new(state.clone())))
}

/// The worker on PostgreSQL's job queue, its gate open, running `job`.
async fn worker(pool: &PgPool, job: Arc<dyn IngestJob>) -> Result<WorkerRuntime, Box<dyn Error>> {
    let config = WorkerConfig::from_env(&EnvSource::from_pairs([
        ("APP_VERSION", "18.7.0"),
        ("WORKER_QUEUES", "all"),
    ]));
    let queue = PgQueueBackend::new(pool.clone());
    queue.ensure_schema().await?;
    let runtime = WorkerRuntime::new(
        config,
        Arc::new(queue),
        Arc::new(InMemoryCronLeaseStore::new()),
        Arc::new(LocalCacheBackend::new(100)),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            InMemoryOwnerProbeRunner::new(),
        ))),
    );
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;
    register(&runtime, &[job]);
    Ok(runtime)
}

/// Queues a request for the monitor holding `key`, as ou-ingest's
/// `/incoming-request` endpoint queues it, received `ago` before now.
async fn enqueue_request(
    pool: &PgPool,
    key: &str,
    body: Value,
    ago: ChronoDuration,
) -> Result<i64, Box<dyn Error>> {
    let data = json!({
        "secretKey": key,
        "requestHeaders": { "Content-Type": "application/json", "X-Echo": format!("key={key}") },
        "requestBody": body,
        "requestMethod": "POST",
        "ingestionTimestamp": iso(Utc::now() - ago),
        "presentedSecretHashes": [],
    });
    enqueue(pool, data).await
}

async fn enqueue(pool: &PgPool, data: Value) -> Result<i64, Box<dyn Error>> {
    let job = ingest_job(jobs::INCOMING_REQUEST_INGEST, data);
    Ok(PgJobQueue::new(pool.clone())
        .enqueue(&job)
        .await?
        .ok_or("a queued job")?)
}

/// The worker runs the next request waiting; whether it succeeded.
async fn run_next(runtime: &WorkerRuntime) -> Result<bool, Box<dyn Error>> {
    match runtime.process_next_job(QUEUE).await? {
        Some(JobProcessOutcome::OneOff {
            job_name,
            succeeded,
            ..
        }) => {
            assert_eq!(job_name, jobs::INCOMING_REQUEST_INGEST);
            Ok(succeeded)
        }
        other => Err(format!("not a request's job: {other:?}").into()),
    }
}

async fn job_state(pool: &PgPool, id: i64) -> Result<(String, i32), sqlx::Error> {
    let row = sqlx::query(r#"SELECT "status", "attempts" FROM "ou_jobs" WHERE "id" = $1"#)
        .bind(id)
        .fetch_one(pool)
        .await?;
    Ok((row.try_get("status")?, row.try_get("attempts")?))
}

fn secrets() -> (String, KeySecrets) {
    let secret = format!("encryption-{}", Uuid::new_v4());
    (secret.clone(), KeySecrets::new(secret, None))
}

#[tokio::test]
async fn a_request_off_the_queue_is_judged_against_its_monitor_as_node_does() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (secret, secrets) = secrets();
    let project = seed_project(&pool, true).await?;
    let heartbeat = node_steps("heartbeat")?;
    let (store, state) = domain(&pool);
    let monitor = seed_monitor(&pool, project, &heartbeat, DOWN).await?;
    let key = give_key(&pool, monitor, &secret).await?;
    let evaluator = core_evaluator(&pool, &state);
    let keys = MonitorKeys::new(pool.clone(), secrets.clone());
    let gate = SecretGate::new(pool.clone(), secrets.clone(), None);
    let job = Arc::new(IncomingRequestJob::new(evaluator.clone(), keys, gate));
    assert_eq!(job.job_name(), "incoming-request-ingest");
    let runtime = worker(&pool, job.clone()).await?;
    assert!(runtime.driven_queues().contains(&QueueName::MonitorIngest));

    // Received half a minute ago: Online, with the key swept out of what
    // is kept of it.
    let started = Utc::now();
    let id_of_job = enqueue_request(
        &pool,
        &key.to_uppercase(),
        json!({ "status": "ok", "echo": format!("my key is {key}") }),
        ChronoDuration::seconds(30),
    )
    .await?;
    assert!(run_next(&runtime).await?);
    assert_eq!(
        job_state(&pool, id_of_job).await?,
        ("completed".to_string(), 1)
    );
    assert_eq!(status_of(&store, monitor).await?, UP);
    let row = kept(&pool, monitor).await?;
    assert!(row
        .first_measured_at
        .is_some_and(|at| at >= started - ChronoDuration::seconds(1)));
    assert!(row.checked_at.is_some());
    let as_received = row.as_received.ok_or("the request as received")?;
    assert_eq!(
        as_received["requestHeaders"],
        json!({ "Content-Type": "application/json", "X-Echo": "key=[REDACTED]" })
    );
    assert_eq!(
        as_received["requestBody"],
        json!({ "status": "ok", "echo": "my key is [REDACTED]" })
    );
    assert_eq!(as_received["requestMethod"], "POST");
    assert_eq!(as_received["monitorId"], object_id_json(monitor));
    let mut readers_actual = row.readers_copy.ok_or("the readers copy")?;
    let summary = readers_actual
        .as_object_mut()
        .and_then(|obj| obj.remove("evaluationSummary"))
        .ok_or("evaluationSummary attached to Monitor.incomingMonitorRequest")?;
    assert!(summary["criteriaResults"].is_array());
    assert!(summary["events"].is_array());
    assert!(summary["evaluatedAt"].is_string());
    assert!(summary["durationInMs"].is_number());
    assert_eq!(readers_actual, readers_copy_for(&as_received, true));
    assert!(readers_actual.get("isResponseContentOmitted").is_none());
    assert!(!as_received.to_string().contains(&key));

    // Taken two and a half minutes after it arrived: judged as of when it
    // was taken, Offline; the first measurement stays.
    let first = row.first_measured_at;
    enqueue_request(&pool, &key, json!("plain"), ChronoDuration::seconds(150)).await?;
    assert!(run_next(&runtime).await?);
    let row = kept(&pool, monitor).await?;
    assert_eq!(row.first_measured_at, first);
    assert_eq!(status_of(&store, monitor).await?, DOWN);

    // What Node refuses is dropped, and completes its job.
    for data in [
        json!({ "requestBody": "no key" }),
        json!({ "secretKey": Uuid::new_v4().to_string() }),
        json!({ "secretKey": "not a key" }),
    ] {
        let queued = enqueue(&pool, data).await?;
        assert!(run_next(&runtime).await?);
        assert_eq!(
            job_state(&pool, queued).await?,
            ("completed".to_string(), 1)
        );
    }
    assert_eq!(
        job.apply(&json!({})).await,
        Err(IngestError::Dropped("Invalid Secret Key".to_string()))
    );
    assert_eq!(
        job.apply(&json!({ "secretKey": Uuid::new_v4().to_string() }))
            .await,
        Err(IngestError::Dropped(
            refusals::MONITOR_NOT_FOUND.to_string()
        ))
    );
    Ok(())
}

#[tokio::test]
async fn requests_node_does_not_judge_change_nothing() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (secret, secrets) = secrets();
    let project = seed_project(&pool, true).await?;
    let heartbeat = node_steps("heartbeat")?;
    let (_, state) = domain(&pool);
    let evaluator = core_evaluator(&pool, &state);
    let job = IncomingRequestJob::new(
        evaluator.clone(),
        MonitorKeys::new(pool.clone(), secrets.clone()),
        SecretGate::new(pool.clone(), secrets.clone(), None),
    );
    let request = |key: &str| {
        json!({
            "secretKey": key,
            "requestHeaders": {},
            "requestBody": "ok",
            "ingestionTimestamp": iso(Utc::now()),
        })
    };

    // A project that requires a secret, and a request without one.
    sqlx::query(r#"UPDATE "Project" SET "requireIncomingRequestSecret" = true WHERE "_id" = $1"#)
        .bind(project)
        .execute(&pool)
        .await?;
    let guarded = seed_monitor(&pool, project, &heartbeat, UP).await?;
    let guarded_key = give_key(&pool, guarded, &secret).await?;
    assert_eq!(job.apply(&request(&guarded_key)).await, Ok(None));
    assert_eq!(kept(&pool, guarded).await?.as_received, None);
    // With the project's secret it is judged.
    let project_secret = format!("project-secret-{}", Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "IncomingRequestSecret" ("version", "projectId", "name", "secretValue") VALUES (1, $1, 'Secret', $2)"#,
    )
    .bind(project)
    .bind(&project_secret)
    .execute(&pool)
    .await?;
    let mut with_secret = request(&guarded_key);
    with_secret["presentedSecretHashes"] = json!([hash_secret(&project_secret)]);
    let evaluation = job.apply(&with_secret).await?.ok_or("an evaluation")?;
    assert_eq!(evaluation.criteria_met_id.as_deref(), Some(ONLINE));
    sqlx::query(r#"UPDATE "Project" SET "requireIncomingRequestSecret" = false WHERE "_id" = $1"#)
        .bind(project)
        .execute(&pool)
        .await?;

    // A criteria that groups incidents by a value in the request: kept and judged.
    let mut grouped_steps = heartbeat.clone();
    grouped_steps["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]["value"]
        ["monitorCriteriaInstanceArray"][0]["value"]["incidentGrouping"] =
        json!({ "groupByJSONPath": "$.requestBody.service" });
    let grouped = seed_monitor(&pool, project, &grouped_steps, UP).await?;
    let grouped_key = give_key(&pool, grouped, &secret).await?;
    let grouped_eval = job
        .apply(&request(&grouped_key))
        .await?
        .ok_or("grouped evaluation")?;
    assert_eq!(grouped_eval.criteria_met_id.as_deref(), Some(ONLINE));
    assert!(kept(&pool, grouped).await?.as_received.is_some());

    // The database gone: tried again.
    pool.close().await;
    let Err(IngestError::Retry(_)) = job.apply(&request(&guarded_key)).await else {
        return Err("the request retried".into());
    };
    Ok(())
}

/// A master admin blocks a project, or somebody turns a monitor off, and takes it back later.
/// What reports to the monitor goes on meanwhile.
#[tokio::test]
async fn what_comes_while_nothing_is_judged_is_kept_and_counts_later() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (secret, secrets) = secrets();
    let (store, state) = domain(&pool);
    let job = IncomingRequestJob::new(
        core_evaluator(&pool, &state),
        MonitorKeys::new(pool.clone(), secrets.clone()),
        SecretGate::new(pool.clone(), secrets.clone(), None),
    );
    let project = seed_project(&pool, true).await?;
    let heartbeat = node_steps("heartbeat")?;
    let now = Utc::now();
    let arrived = now - ChronoDuration::seconds(30);
    let mut monitors = Vec::new();
    for (stop, has_evaluation) in [
        (
            r#"UPDATE "Project" SET "isBlocked" = $2
               WHERE "_id" = (SELECT "projectId" FROM "Monitor" WHERE "_id" = $1)"#,
            true,
        ),
        (
            r#"UPDATE "Monitor" SET "disableActiveMonitoring" = $2 WHERE "_id" = $1"#,
            false,
        ),
    ] {
        let monitor = seed_monitor(&pool, project, &heartbeat, UP).await?;
        let key = give_key(&pool, monitor, &secret).await?;
        set_received(&pool, monitor, Some(now - ChronoDuration::minutes(10))).await?;
        let stopped = |is_stopped: bool| {
            sqlx::query(stop)
                .bind(monitor)
                .bind(is_stopped)
                .execute(&pool)
        };

        // Kept, and not judged: the monitor was not checked.
        stopped(true).await?;
        let request = json!({
            "secretKey": key,
            "requestHeaders": {},
            "requestBody": "still here",
            "ingestionTimestamp": iso(arrived),
        });
        let evaluation = job.apply(&request).await?;
        let evaluation = evaluation.map(|one| (one.monitor_id, one.criteria_met_id));
        let nothing_met = has_evaluation.then(|| (monitor.to_string(), None));
        assert_eq!(evaluation, nothing_met, "{stop}");
        let row = kept(&pool, monitor).await?;
        assert_eq!((row.checked_at, row.first_measured_at), (None, None));
        for latest in [row.readers_copy, row.as_received] {
            let latest = latest.ok_or("the latest request")?;
            assert_eq!(latest["requestBody"], "still here", "{stop}");
            assert_eq!(latest["incomingRequestReceivedAt"], iso(arrived));
        }
        stopped(false).await?;
        monitors.push(monitor);
    }

    // The next sweep, which knows no more of them than what was kept, takes none for silent.
    let sweep = CheckHeartbeat::new(
        pool.clone(),
        core_evaluator(&pool, &state),
        Arc::new(LocalCacheBackend::new(100)),
        Arc::new(LocalCacheBackend::new(100)),
    );
    let ctx = sweep_context(JobDeadline::none());
    assert_eq!(sweep.sweep(&ctx, now).await?.judged, 2);
    for monitor in monitors {
        assert_eq!(status_of(&store, monitor).await?, UP);
    }
    Ok(())
}

/// A request that says the same as the last one is written once in a while. The first one after a
/// pause is written at once, with what came of it.
#[tokio::test]
async fn the_first_request_after_a_pause_is_shown_as_judged() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (secret, secrets) = secrets();
    let (_, state) = domain(&pool);
    let job = IncomingRequestJob::new(
        core_evaluator(&pool, &state).with_cache(Arc::new(LocalCacheBackend::new(100))),
        MonitorKeys::new(pool.clone(), secrets.clone()),
        SecretGate::new(pool.clone(), secrets.clone(), None),
    );
    let project = seed_project(&pool, true).await?;
    let monitor = seed_monitor(&pool, project, &node_steps("heartbeat")?, UP).await?;
    let key = give_key(&pool, monitor, &secret).await?;
    for is_off in [true, false] {
        sqlx::query(r#"UPDATE "Monitor" SET "disableActiveMonitoring" = $2 WHERE "_id" = $1"#)
            .bind(monitor)
            .bind(is_off)
            .execute(&pool)
            .await?;
        let request = json!({
            "secretKey": key,
            "requestHeaders": {},
            "requestBody": "ok",
            "ingestionTimestamp": iso(Utc::now()),
        });
        job.apply(&request).await?;
        let row = kept(&pool, monitor).await?;
        let latest = row.readers_copy.ok_or("the latest request")?;
        assert_eq!(latest["evaluationSummary"].is_object(), !is_off);
        assert_eq!(row.checked_at.is_some(), !is_off);
    }
    Ok(())
}

/// Keep request content is changed while a request is taken: the monitor's readers see of the
/// request what the new setting says, and not what the one it was taken under does.
#[tokio::test]
async fn a_request_goes_by_the_switch_as_it_stands_when_it_is_written() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (_, state) = domain(&pool);
    let evaluator = core_evaluator(&pool, &state);
    let project = seed_project(&pool, true).await?;
    let monitor = seed_monitor(&pool, project, &node_steps("heartbeat")?, UP).await?;
    let now = Utc::now();
    let request = json!({
        "monitorId": object_id_json(monitor),
        "requestHeaders": {},
        "requestBody": "still here",
        "incomingRequestReceivedAt": iso(now),
    });
    for keeps_content in [false, true] {
        let mut save = pool.begin().await?;
        sqlx::query(r#"UPDATE "Monitor" SET "keepResponseContent" = $2 WHERE "_id" = $1"#)
            .bind(monitor)
            .bind(keeps_content)
            .execute(&mut *save)
            .await?;
        let saves = async {
            until_a_statement_waits(&pool).await?;
            save.commit().await?;
            TestResult::Ok(())
        };
        let judges = evaluator.evaluate_incoming_request(&request, None, now);
        let (judged, saved) = tokio::join!(judges, saves);
        saved?;
        judged?;
        let row = kept(&pool, monitor).await?;
        let seen = row.readers_copy.ok_or("the latest request")?;
        let says_left_out = seen["isResponseContentOmitted"] == true;
        assert_eq!(
            (seen["requestBody"] == "still here", says_left_out),
            (keeps_content, !keeps_content),
            "{seen}"
        );
        let as_received = row.as_received.ok_or("the request as it came")?;
        assert_eq!(as_received["requestBody"], "still here");
        assert!(row.checked_at.is_some());
    }
    Ok(())
}

#[tokio::test]
async fn an_incoming_request_is_judged_as_node_judges_it() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (secret, secrets) = secrets();
    let project = seed_project(&pool, true).await?;
    let with_body = node_steps("withBody")?;
    let (_, state) = domain(&pool);
    let monitor = seed_monitor(&pool, project, &with_body, UP).await?;
    let key = give_key(&pool, monitor, &secret).await?;
    let evaluator = core_evaluator(&pool, &state);
    let now = Utc::now();
    let request = |body: Value, received: Option<DateTime<Utc>>, only_check: bool| {
        let mut request = json!({
            "projectId": object_id_json(project),
            "monitorId": object_id_json(monitor),
            "requestHeaders": { "Content-Type": "application/json", "X-Custom": "Value" },
            "requestBody": body,
            "requestMethod": "POST",
            "checkedAt": iso(now),
            "onlyCheckForIncomingRequestReceivedAt": only_check,
        });
        if let Some(received) = received {
            request["incomingRequestReceivedAt"] = json!(iso(received));
        }
        request
    };

    // A key that is no longer the monitor's is refused.
    let refused = evaluator
        .evaluate_incoming_request(
            &request(json!({}), Some(now), false),
            Some(presented("another-key", &secrets)),
            now,
        )
        .await;
    assert!(
        matches!(
            refused,
            Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))
        ),
        "{refused:?}"
    );
    assert!(matches!(
        evaluator
            .evaluate_incoming_request(&json!({}), None, now)
            .await,
        Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))
    ));

    // Checked for its arrival alone, as the heartbeat sweep checks the last
    // request again: judged on all of it, nothing kept or measured.
    let evaluation = evaluator
        .evaluate_incoming_request(
            &request(
                json!({ "status": "up" }),
                Some(now - ChronoDuration::minutes(3)),
                true,
            ),
            None,
            now,
        )
        .await?;
    assert_eq!(evaluation.criteria_met_id.as_deref(), Some(OFFLINE));
    assert_eq!(evaluation.status_changed_to.as_deref(), Some(DOWN));
    let row = kept(&pool, monitor).await?;
    assert_eq!((row.as_received, row.first_measured_at), (None, None));

    // A request saying it is down: the first criteria, in Node's words.
    let evaluation = evaluator
        .evaluate_incoming_request(
            &request(
                json!({ "status": "down" }),
                Some(now - ChronoDuration::seconds(30)),
                false,
            ),
            Some(presented(&key, &secrets)),
            now,
        )
        .await?;
    assert_eq!(evaluation.criteria_met_id.as_deref(), Some(BODY_SAYS_DOWN));
    assert_eq!(
        evaluation.root_cause.map(Value::String),
        Some(node_root_cause("withBody", "down")?)
    );
    let row = kept(&pool, monitor).await?;
    assert!(row
        .first_measured_at
        .is_some_and(|at| (at - now).num_milliseconds().abs() < 1));
    assert!(row.as_received.is_some());

    // A request that says nothing of when it arrived is judged, not kept.
    sqlx::query(
        r#"UPDATE "Monitor" SET "incomingMonitorRequestAsReceived" = NULL WHERE "_id" = $1"#,
    )
    .bind(monitor)
    .execute(&pool)
    .await?;
    let evaluation = evaluator
        .evaluate_incoming_request(
            &request(json!({ "status": "fine" }), None, false),
            None,
            now,
        )
        .await?;
    assert_eq!(evaluation.criteria_met_id, None);
    assert_eq!(kept(&pool, monitor).await?.as_received, None);

    // A monitor of another kind is not one whose request is kept.
    let manual = seed_monitor(&pool, project, &with_body, UP).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "monitorType" = 'Manual' WHERE "_id" = $1"#)
        .bind(manual)
        .execute(&pool)
        .await?;
    let mut for_manual = request(json!({}), Some(now), false);
    for_manual["monitorId"] = object_id_json(manual);
    let not_judged = evaluator
        .evaluate_incoming_request(&for_manual, None, now)
        .await;
    assert!(
        matches!(not_judged, Err(EvaluationError::NotJudged(_))),
        "{not_judged:?}"
    );
    assert_eq!(kept(&pool, manual).await?.as_received, None);

    // A monitor paused since its request was taken: handled, not judged.
    sqlx::query(r#"UPDATE "Monitor" SET "isArchived" = true WHERE "_id" = $1"#)
        .bind(monitor)
        .execute(&pool)
        .await?;
    let archived = evaluator
        .evaluate_incoming_request(&request(json!({}), Some(now), false), None, now)
        .await;
    assert!(
        matches!(
            archived,
            Err(EvaluationError::Refused(refusals::MONITOR_ARCHIVED))
        ),
        "{archived:?}"
    );
    assert_eq!(settle(archived), Ok(None));
    assert_eq!(
        settle(Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))),
        Err(IngestError::Dropped(
            refusals::MONITOR_NOT_FOUND.to_string()
        ))
    );
    let judged = Evaluation::default();
    assert_eq!(settle(Ok(judged.clone())), Ok(Some(judged)));
    Ok(())
}

/// The monitor's URL key, as a request presented it.
fn presented<'a>(key: &'a str, secrets: &'a KeySecrets) -> PresentedKey<'a> {
    PresentedKey {
        column: MonitorKeyColumn::IncomingRequest,
        key,
        secrets,
    }
}

/// A context for one run of the sweep, ending when `deadline` does.
fn sweep_context(deadline: JobDeadline) -> WorkerJobContext {
    WorkerJobContext::new(
        CHECK_HEARTBEAT,
        QueueName::WorkerCritical,
        json!({}),
        deadline,
    )
}

/// The sweep's lock, as a test needs it: granted, held by another sweep,
/// unreachable, or granted and then not given back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LockMode {
    Held,
    Unreachable,
    NotReleased,
}

#[derive(Debug)]
struct TestLock(LockMode);

#[async_trait]
impl DistributedLock for TestLock {
    async fn acquire(&self, key: &str, _ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        match self.0 {
            LockMode::Held => Ok(None),
            LockMode::Unreachable => Err(CacheError::Backend("unreachable".to_string())),
            LockMode::NotReleased => Ok(Some(LockLease {
                key: key.to_string(),
                token: "token".to_string(),
            })),
        }
    }

    async fn release(&self, _lease: &LockLease) -> Result<bool, CacheError> {
        Err(CacheError::Backend("unreachable".to_string()))
    }
}

/// A cache nobody can reach.
#[derive(Debug)]
struct NoCache;

#[async_trait]
impl CacheBackend for NoCache {
    async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
        Err(CacheError::Backend("unreachable".to_string()))
    }

    async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
        Err(CacheError::Backend("unreachable".to_string()))
    }

    async fn delete(&self, _key: &str) -> Result<(), CacheError> {
        Err(CacheError::Backend("unreachable".to_string()))
    }
}

/// Statuses written through the core, but not `broken`'s, which cannot be
/// read; once `stop` is set, a status written ends `deadline`.
struct Statuses {
    inner: CoreStatusWriter,
    broken: Uuid,
    stop: AtomicBool,
    deadline: JobDeadline,
}

#[async_trait]
impl MonitorStatusWriter for Statuses {
    async fn current_status(&self, monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        if monitor_id == self.broken.to_string() {
            return Err(EvaluationError::Locked(
                "the status store is down".to_string(),
            ));
        }
        self.inner.current_status(monitor_id).await
    }

    async fn last_status(&self, monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        self.inner.last_status(monitor_id).await
    }

    async fn change_status(&self, change: StatusChange) -> Result<StatusWrite, EvaluationError> {
        let written = self.inner.change_status(change).await;
        if self.stop.load(Ordering::SeqCst) {
            self.deadline.end(DeadlineReason::Shutdown(
                "the test ends the run".to_string(),
            ));
        }
        written
    }
}

async fn set_received(
    pool: &PgPool,
    monitor: Uuid,
    received: Option<DateTime<Utc>>,
) -> Result<(), sqlx::Error> {
    let as_received = received.map(|received| {
        json!({
            "requestHeaders": { "a": "b" },
            "requestBody": "ok",
            "requestMethod": "GET",
            "incomingRequestReceivedAt": iso(received),
            "checkedAt": iso(received),
            "onlyCheckForIncomingRequestReceivedAt": false,
        })
    });
    sqlx::query(r#"UPDATE "Monitor" SET "incomingMonitorRequestAsReceived" = $2 WHERE "_id" = $1"#)
        .bind(monitor)
        .bind(as_received)
        .execute(pool)
        .await?;
    Ok(())
}

#[tokio::test]
async fn the_heartbeat_sweep_judges_each_monitor_on_its_last_request_as_node_does() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (store, state) = domain(&pool);
    let deadline = JobDeadline::none();
    let statuses = Arc::new(Statuses {
        inner: CoreStatusWriter::new(state.clone()),
        broken: Uuid::nil(),
        stop: AtomicBool::new(false),
        deadline: deadline.clone(),
    });
    let evaluator = evaluator(&pool, statuses.clone());
    let fences = Arc::new(LocalCacheBackend::new(100));
    let lock: Arc<dyn DistributedLock> = Arc::new(LocalCacheBackend::new(100));
    let sweep = CheckHeartbeat::new(
        pool.clone(),
        evaluator.clone(),
        fences.clone(),
        lock.clone(),
    );
    assert!(format!("{sweep:?}").starts_with("CheckHeartbeat"));
    let now = Utc::now();

    // Nothing to sweep.
    let ctx = sweep_context(deadline.clone());
    assert_eq!(
        sweep.sweep(&ctx, now).await?,
        SweepOutcome {
            skipped: false,
            judged: 0,
            dispatched_to_queue: 0,
        }
    );

    let project = seed_project(&pool, true).await?;
    let heartbeat = node_steps("heartbeat")?;
    // Silent for two and a half minutes, received from half a minute ago,
    // and never received from since made ten minutes ago.
    let silent = seed_monitor(&pool, project, &heartbeat, UP).await?;
    set_received(&pool, silent, Some(now - ChronoDuration::seconds(150))).await?;
    let fresh = seed_monitor(&pool, project, &heartbeat, DOWN).await?;
    set_received(&pool, fresh, Some(now - ChronoDuration::seconds(30))).await?;
    let never = seed_monitor(&pool, project, &heartbeat, UP).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "createdAt" = $2 WHERE "_id" = $1"#)
        .bind(never)
        .bind(now - ChronoDuration::minutes(10))
        .execute(&pool)
        .await?;
    // A time still to come is as of now.
    let ahead = seed_monitor(&pool, project, &heartbeat, DOWN).await?;
    set_received(&pool, ahead, Some(now + ChronoDuration::minutes(5))).await?;
    // Criteria that do not ask when a request came: stamped, not judged.
    let mut body_only = node_steps("withBody")?;
    let instances = body_only["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]
        ["value"]["monitorCriteriaInstanceArray"]
        .as_array_mut()
        .ok_or("the criteria")?;
    instances.truncate(1);
    let unasked = seed_monitor(&pool, project, &body_only, UP).await?;
    // No steps, paused, another kind, and a blocked or unpaid project's:
    // not swept.
    let stepless = seed_monitor(&pool, project, &Value::Null, UP).await?;
    let disabled = seed_monitor(&pool, project, &heartbeat, UP).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "disableActiveMonitoring" = true WHERE "_id" = $1"#)
        .bind(disabled)
        .execute(&pool)
        .await?;
    let manual = seed_monitor(&pool, project, &heartbeat, UP).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "monitorType" = 'Manual' WHERE "_id" = $1"#)
        .bind(manual)
        .execute(&pool)
        .await?;
    let blocked_project = seed_project(&pool, false).await?;
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE "_id" = $1"#)
        .bind(blocked_project)
        .execute(&pool)
        .await?;
    let blocked = seed_monitor(&pool, blocked_project, &heartbeat, UP).await?;
    let unpaid_project = seed_project(&pool, false).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'canceled' WHERE "_id" = $1"#,
    )
    .bind(unpaid_project)
    .execute(&pool)
    .await?;
    let unpaid = seed_monitor(&pool, unpaid_project, &heartbeat, UP).await?;
    // Criteria that group incidents by a value in the request: stamped and judged
    // (silence counts for the whole monitor).
    let mut grouped_steps = heartbeat.clone();
    grouped_steps["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]["value"]
        ["monitorCriteriaInstanceArray"][0]["value"]["incidentGrouping"] =
        json!({ "groupByJSONPath": "$.requestBody.service" });
    let grouped = seed_monitor(&pool, project, &grouped_steps, UP).await?;
    set_received(&pool, grouped, Some(now - ChronoDuration::seconds(150))).await?;
    // A whole page of monitors without steps, ahead of all the others: the
    // sweep reads on to the next page.
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId")
           SELECT ('00000000-0000-4000-8000-' || lpad(n::text, 12, '0'))::uuid, 1, $1,
                  'filler-' || n, 'filler-' || n, $2, $3
           FROM generate_series(1::bigint, $4) AS n"#,
    )
    .bind(project)
    .bind(INCOMING_REQUEST)
    .bind(id(UP))
    .bind(SWEEP_BATCH_SIZE)
    .execute(&pool)
    .await?;

    let ctx = sweep_context(deadline.clone());
    let outcome = sweep.sweep(&ctx, now).await?;
    assert_eq!(
        outcome,
        SweepOutcome {
            skipped: false,
            judged: 5,
            dispatched_to_queue: 0,
        }
    );
    assert!(!ctx.report.has_failed());
    assert_eq!(status_of(&store, silent).await?, DOWN);
    assert_eq!(status_of(&store, fresh).await?, UP);
    assert_eq!(status_of(&store, never).await?, DOWN);
    assert_eq!(status_of(&store, ahead).await?, UP);
    assert_eq!(status_of(&store, unasked).await?, UP);
    assert_eq!(status_of(&store, grouped).await?, DOWN);
    for stamped in [silent, fresh, never, ahead, unasked, grouped] {
        let row = kept(&pool, stamped).await?;
        assert!(row.checked_at.is_some(), "{stamped}");
        // Judged as it came; nothing kept of the sweep's own request.
        assert_eq!(row.first_measured_at, None, "{stamped}");
    }
    assert_eq!(
        kept(&pool, never).await?.as_received,
        None,
        "the sweep keeps no request of its own"
    );
    for swept_past in [stepless, disabled, manual, blocked, unpaid] {
        assert_eq!(
            kept(&pool, swept_past).await?.checked_at,
            None,
            "{swept_past}"
        );
    }

    // Within five minutes of a stamp, none is written again.
    sqlx::query(r#"UPDATE "Monitor" SET "incomingRequestMonitorHeartbeatCheckedAt" = NULL"#)
        .execute(&pool)
        .await?;
    let ctx = sweep_context(deadline.clone());
    assert_eq!(sweep.sweep(&ctx, now).await?.judged, 5);
    assert_eq!(kept(&pool, silent).await?.checked_at, None);
    assert!(fences.get(&check_stamp_fence_key(silent)).await?.is_some());

    // Another sweep running: this one skips its tick.
    let held = lock
        .acquire(&sweep_lock_key(CHECK_HEARTBEAT), SWEEP_LOCK_TTL)
        .await?
        .ok_or("the sweep lock")?;
    assert_eq!(
        sweep.sweep(&sweep_context(deadline.clone()), now).await?,
        SweepOutcome {
            skipped: true,
            judged: 0,
            dispatched_to_queue: 0,
        }
    );
    lock.release(&held).await?;
    let held_elsewhere = CheckHeartbeat::new(
        pool.clone(),
        evaluator.clone(),
        fences.clone(),
        Arc::new(TestLock(LockMode::Held)),
    );
    let mut executors = DomainExecutorRegistry::ported_only();
    register_executors(&mut executors, held_elsewhere);
    assert_eq!(executors.job_overrides(), vec![CHECK_HEARTBEAT]);
    let spec = find_job_spec(CHECK_HEARTBEAT, false).ok_or("the sweep's job")?;
    let result = executors
        .resolve(spec)
        .execute(spec, &sweep_context(deadline.clone()))
        .await?;
    assert_eq!(result.records_processed, 0);
    assert_eq!(
        result.summary,
        format!("{CHECK_HEARTBEAT}: another sweep was running")
    );
    // Run as the worker runs it.
    let mut executors = DomainExecutorRegistry::ported_only();
    register_executors(&mut executors, sweep.clone());
    let result = executors
        .resolve(spec)
        .execute(spec, &sweep_context(deadline.clone()))
        .await?;
    assert_eq!(result.records_processed, 5);
    assert_eq!(
        result.summary,
        format!("{CHECK_HEARTBEAT}: 5 monitors judged")
    );

    // A lock that cannot be asked fails the run; one not given back is let go.
    let unreachable = CheckHeartbeat::new(
        pool.clone(),
        evaluator.clone(),
        fences.clone(),
        Arc::new(TestLock(LockMode::Unreachable)),
    );
    let Err(err @ (HandlerError::Failed(_) | HandlerError::Caused { .. })) = unreachable
        .sweep(&sweep_context(deadline.clone()), now)
        .await
    else {
        return Err("the run failed".into());
    };
    assert!(err.message().contains("sweep lock"), "{err}");
    let unreleased = CheckHeartbeat::new(
        pool.clone(),
        evaluator.clone(),
        Arc::new(NoCache),
        Arc::new(TestLock(LockMode::NotReleased)),
    );
    // Without the fences' store, each stamp is written.
    let ctx = sweep_context(deadline.clone());
    assert_eq!(unreleased.sweep(&ctx, now).await?.judged, 5);
    assert!(kept(&pool, silent).await?.checked_at.is_some());
    Ok(())
}

/// Issue #17026: a heartbeat that does not come takes the network device down that its monitor
/// speaks for, and has the device's site rolled up.
#[tokio::test]
async fn a_missed_heartbeat_takes_its_network_device_down() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (_store, state) = domain(&pool);
    let project = seed_project(&pool, true).await?;
    sqlx::query(r#"UPDATE "MonitorStatus" SET "isOfflineState" = NOT "isOperationalState""#)
        .execute(&pool)
        .await?;
    let now = Utc::now();
    let monitor = seed_monitor(&pool, project, &node_steps("heartbeat")?, UP).await?;
    set_received(&pool, monitor, Some(now - ChronoDuration::seconds(150))).await?;
    let site: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkSite" ("projectId", "name", "slug", "nextRollupDueAt", "version")
           VALUES ($1, 'Berlin', 'berlin', now() + interval '12 hours', 1) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("projectId", "siteId", "name", "slug", "hostname",
             "monitoringMethod", "monitorId", "currentMonitorStatusId", "isReachable", "version")
           VALUES ($1, $2, 'Gateway', 'gateway', '10.0.0.1', 'Monitor', $3, $4, TRUE, 1)"#,
    )
    .bind(project)
    .bind(site)
    .bind(monitor)
    .bind(id(UP))
    .execute(&pool)
    .await?;

    let sweep = CheckHeartbeat::new(
        pool.clone(),
        core_evaluator(&pool, &state),
        Arc::new(LocalCacheBackend::new(100)),
        Arc::new(LocalCacheBackend::new(100)),
    );
    sweep
        .sweep(&sweep_context(JobDeadline::none()), now)
        .await?;

    let shown: (Option<Uuid>, Option<bool>, bool) = sqlx::query_as(
        r#"SELECT d."currentMonitorStatusId", d."isReachable", s."nextRollupDueAt" <= now()
           FROM "NetworkDevice" d JOIN "NetworkSite" s ON s."_id" = d."siteId""#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(shown, (Some(id(DOWN)), Some(false), true));
    Ok(())
}

/// Criteria that ask when a request came in another spelling (#16968), as the API and scripts
/// have stored them, are judged as the ones the Dashboard stores.
#[tokio::test]
async fn the_heartbeat_sweep_reads_criteria_written_another_way() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (store, state) = domain(&pool);
    let now = Utc::now();
    let project = seed_project(&pool, true).await?;
    let steps: Value = serde_json::from_str(
        &node_steps("heartbeat")?
            .to_string()
            .replace("Incoming Request", "incomingRequest")
            .replace("Not Recieved In Minutes", "NOT_RECIEVED_IN_MINUTES")
            .replace("\"Any\"", "\"or\""),
    )?;
    let silent = seed_monitor(&pool, project, &steps, UP).await?;
    set_received(&pool, silent, Some(now - ChronoDuration::seconds(150))).await?;
    let sweep = CheckHeartbeat::new(
        pool.clone(),
        core_evaluator(&pool, &state),
        Arc::new(LocalCacheBackend::new(100)),
        Arc::new(LocalCacheBackend::new(100)),
    );
    let outcome = sweep
        .sweep(&sweep_context(JobDeadline::none()), now)
        .await?;
    assert_eq!(outcome.judged, 1);
    assert_eq!(status_of(&store, silent).await?, DOWN);
    Ok(())
}

#[tokio::test]
async fn a_sweep_reports_what_failed_and_stops_at_its_deadline() -> TestResult {
    ou_testkit::trace_everything();
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let now = Utc::now();
    let (store, state) = domain(&pool);
    let project = seed_project(&pool, true).await?;
    let heartbeat = node_steps("heartbeat")?;
    let mut monitors = Vec::new();
    for _ in 0..4 {
        let monitor = seed_monitor(&pool, project, &heartbeat, UP).await?;
        set_received(&pool, monitor, Some(now - ChronoDuration::seconds(150))).await?;
        monitors.push(monitor);
    }
    monitors.sort();
    // The first monitor's stamp cannot be written, the second's status
    // cannot be read.
    sqlx::query(
        r#"CREATE FUNCTION refuse_stamp() RETURNS trigger LANGUAGE plpgsql AS $body$
           BEGIN RAISE EXCEPTION 'the stamp is refused'; END $body$"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"CREATE TRIGGER refuse_stamp BEFORE UPDATE ON "Monitor" FOR EACH ROW
           WHEN (NEW."_id" = '{}' AND NEW."incomingRequestMonitorHeartbeatCheckedAt" IS NOT NULL)
           EXECUTE FUNCTION refuse_stamp()"#,
        monitors[0]
    )))
    .execute(&pool)
    .await?;
    let deadline = JobDeadline::none();
    let statuses = Arc::new(Statuses {
        inner: CoreStatusWriter::new(state.clone()),
        broken: monitors[1],
        stop: AtomicBool::new(false),
        deadline: deadline.clone(),
    });
    let evaluator = evaluator(&pool, statuses.clone());
    let sweep = CheckHeartbeat::new(
        pool.clone(),
        evaluator,
        Arc::new(LocalCacheBackend::new(100)),
        Arc::new(LocalCacheBackend::new(100)),
    )
    .with_inline_concurrency(1);
    let ctx = sweep_context(deadline.clone());
    let outcome = sweep.sweep(&ctx, now).await?;
    // Neither fails the others.
    assert_eq!(outcome.judged, 2);
    assert_eq!(status_of(&store, monitors[0]).await?, UP);
    assert_eq!(status_of(&store, monitors[1]).await?, UP);
    assert_eq!(status_of(&store, monitors[2]).await?, DOWN);
    let failure = ctx.report.into_failure().ok_or("a failed run")?;
    let failure = failure.to_string();
    assert!(
        failure.contains("1 of 4 status check time writes failed"),
        "{failure}"
    );
    assert!(failure.contains("1 of 3 monitors failed"), "{failure}");

    // The run's deadline passing stops the sweep where it is: after the
    // monitor whose status it wrote, before the last.
    for monitor in &monitors {
        set_received(&pool, *monitor, Some(now - ChronoDuration::seconds(30))).await?;
    }
    statuses.stop.store(true, Ordering::SeqCst);
    let ctx = sweep_context(deadline.clone());
    let outcome = sweep.sweep(&ctx, now).await?;
    assert_eq!(outcome.judged, 1);
    assert!(deadline.has_passed());
    assert_eq!(status_of(&store, monitors[2]).await?, UP);
    assert_eq!(status_of(&store, monitors[3]).await?, DOWN);
    let ctx = sweep_context(deadline.clone());
    assert_eq!(
        sweep.sweep(&ctx, now).await?,
        SweepOutcome {
            skipped: false,
            judged: 0,
            dispatched_to_queue: 0,
        }
    );

    // The database gone: the run fails.
    pool.close().await;
    let ctx = sweep_context(JobDeadline::none());
    let Err(HandlerError::Failed(_) | HandlerError::Caused { .. }) = sweep.sweep(&ctx, now).await
    else {
        return Err("the run failed".into());
    };
    Ok(())
}

#[tokio::test]
async fn the_worker_tells_the_endpoint_which_keys_are_real_as_node_does() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (secret, secrets) = secrets();
    let project = seed_project(&pool, true).await?;
    sqlx::query(r#"UPDATE "Project" SET "requireIncomingRequestSecret" = true WHERE "_id" = $1"#)
        .bind(project)
        .execute(&pool)
        .await?;
    let heartbeat = node_steps("heartbeat")?;
    let (_, state) = domain(&pool);
    let cache = Arc::new(LocalCacheBackend::new(100));
    let known = KnownKeys::new(cache.clone());
    assert!(format!("{known:?}").starts_with("KnownKeys"));
    let job = IncomingRequestJob::new(
        core_evaluator(&pool, &state),
        MonitorKeys::new(pool.clone(), secrets.clone()),
        SecretGate::new(pool.clone(), secrets.clone(), None),
    )
    .with_known_keys(known.clone());
    let request = |key: &str| {
        json!({
            "secretKey": key,
            "requestHeaders": {},
            "requestBody": "ok",
            "ingestionTimestamp": iso(Utc::now()),
        })
    };

    // A key its monitor holds is remembered for a day, even when its
    // request is refused for want of the project's secret.
    let monitor = seed_monitor(&pool, project, &heartbeat, UP).await?;
    let key = give_key(&pool, monitor, &secret).await?;
    assert_eq!(job.apply(&request(&key)).await, Ok(None));
    let digest = key_digest(&key).ok_or("a digest")?;
    assert_eq!(cache.get(&known_key(&digest)).await?, Some("1".to_string()));
    assert_eq!(KNOWN_KEY_TTL, Duration::from_secs(86_400));

    // A key no monitor holds is forgotten, with the monitor kept for it.
    let gone = Uuid::new_v4().to_string();
    let gone_digest = key_digest(&gone).ok_or("a digest")?;
    for kept in [known_key(&gone_digest), kept_monitor_key(&gone_digest)] {
        cache
            .set(&kept, "1".to_string(), Duration::from_secs(60))
            .await?;
    }
    assert_eq!(
        job.apply(&request(&gone)).await,
        Err(IngestError::Dropped(
            refusals::MONITOR_NOT_FOUND.to_string()
        ))
    );
    for kept in [known_key(&gone_digest), kept_monitor_key(&gone_digest)] {
        assert_eq!(cache.get(&kept).await?, None, "{kept}");
    }

    // Each key once, in any case; an empty one not at all.
    let other = Uuid::new_v4().to_string();
    let upper = other.to_uppercase();
    known
        .remember(&["", " ", other.as_str(), upper.as_str()])
        .await;
    let other_digest = key_digest(&other).ok_or("a digest")?;
    assert_eq!(
        cache.get(&known_key(&other_digest)).await?,
        Some("1".to_string())
    );
    known.forget(" ").await;
    assert_eq!(
        cache.get(&known_key(&other_digest)).await?,
        Some("1".to_string())
    );

    // A cache nobody can reach: the request is still applied.
    let unreachable = IncomingRequestJob::new(
        core_evaluator(&pool, &state),
        MonitorKeys::new(pool.clone(), secrets.clone()),
        SecretGate::new(pool.clone(), secrets.clone(), None),
    )
    .with_known_keys(KnownKeys::new(Arc::new(NoCache)));
    assert_eq!(unreachable.apply(&request(&key)).await, Ok(None));
    assert_eq!(
        unreachable.apply(&request(&gone)).await,
        Err(IngestError::Dropped(
            refusals::MONITOR_NOT_FOUND.to_string()
        ))
    );
    Ok(())
}

#[tokio::test]
async fn the_heartbeat_sweep_tells_the_endpoint_every_monitors_key_as_node_does() -> TestResult {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(());
    };
    let (secret, secrets) = secrets();
    let (_, state) = domain(&pool);
    let project = seed_project(&pool, true).await?;
    let heartbeat = node_steps("heartbeat")?;
    // Judged, not judged for want of steps, and not swept at all.
    let judged = seed_monitor(&pool, project, &heartbeat, UP).await?;
    let judged_key = give_key(&pool, judged, &secret).await?;
    let stepless = seed_monitor(&pool, project, &Value::Null, UP).await?;
    let stepless_key = give_key(&pool, stepless, &secret).await?;
    let paused = seed_monitor(&pool, project, &heartbeat, UP).await?;
    let paused_key = give_key(&pool, paused, &secret).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "disableActiveMonitoring" = true WHERE "_id" = $1"#)
        .bind(paused)
        .execute(&pool)
        .await?;
    // And one whose key cannot be read.
    let unreadable = seed_monitor(&pool, project, &heartbeat, UP).await?;
    give_key(&pool, unreadable, &format!("other-{secret}")).await?;

    let known = Arc::new(LocalCacheBackend::new(100));
    let sweep = CheckHeartbeat::new(
        pool.clone(),
        core_evaluator(&pool, &state),
        Arc::new(LocalCacheBackend::new(100)),
        Arc::new(LocalCacheBackend::new(100)),
    )
    .with_known_keys(KnownKeys::new(known.clone()), secrets.clone());
    let outcome = sweep
        .sweep(&sweep_context(JobDeadline::none()), Utc::now())
        .await?;
    assert!(!outcome.skipped);
    for (key, is_known) in [
        (&judged_key, true),
        (&stepless_key, true),
        (&paused_key, false),
    ] {
        let digest = key_digest(key).ok_or("a digest")?;
        assert_eq!(
            known.get(&known_key(&digest)).await?.is_some(),
            is_known,
            "{key}"
        );
    }

    // A cache nobody can reach: the sweep still judges.
    let unreachable = CheckHeartbeat::new(
        pool.clone(),
        core_evaluator(&pool, &state),
        Arc::new(LocalCacheBackend::new(100)),
        Arc::new(LocalCacheBackend::new(100)),
    )
    .with_known_keys(KnownKeys::new(Arc::new(NoCache)), secrets);
    let outcome = unreachable
        .sweep(&sweep_context(JobDeadline::none()), Utc::now())
        .await?;
    assert!(!outcome.skipped);
    Ok(())
}
