//! What the large requests and emails of monitors take of the server's memory while it judges
//! them: those that have just come, and the last ones of monitors that may have gone silent.

use super::{
    build_domain, build_evaluator, build_worker_runtime, heartbeat_steps, iso, pending_job,
    request_saying, seed_monitor_with_key, seed_project_with_statuses, status_of, sweep_context,
    ungrouped_body_steps, TestResult, DOWN, UP,
};
use crate::large_steps::{add_small_objects, work_off};
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::PgCoreStore;
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator};
use ou_monitor::incoming_email_sweep::IncomingEmailOnlineStatusExecutor;
use ou_monitor::incoming_jobs::{
    CheckHeartbeat, MonitorIngestQueueSink, MonitorSweepEvaluationJob, PgMonitorIngestQueueSink,
    MAX_ATTEMPTS_PER_REQUEST,
};
use ou_monitor::incoming_request_stores::{IncomingRequestPendingStore, PendingRequestLimits};
use ou_monitor::ingest_jobs::{incoming_request_pending_job, IngestError, IngestJob, QUEUE};
use ou_monitor::leave_no_room;
use ou_monitor::monitor_keys::KeySecrets;
use ou_testkit::{
    forget_most_memory, most_memory_kb, or_skip, TestClickHouseDatabase, TestPgDatabase,
};
use ou_workers::catalog::{find_job_spec, DomainJobExecutor};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::{JobProcessOutcome, WorkerRuntime};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

const MIB: usize = 1024 * 1024;

/// A server whose monitors are all up, and in one project.
struct Server {
    db: TestPgDatabase,
    _log: TestClickHouseDatabase,
    pool: PgPool,
    project: Uuid,
    key_secret: String,
    store: Arc<PgCoreStore>,
    evaluator: PgMonitorEvaluator,
}

impl Server {
    async fn start() -> Result<Option<Self>, Box<dyn Error>> {
        let Some((db, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let Some((log, clickhouse)) = fresh_clickhouse_tables(&["MonitorLogV4"]).await? else {
            return Ok(None);
        };
        let (project, _, _) = seed_project_with_statuses(&pool).await?;
        let (store, state) = build_domain(&pool);
        let evaluator = build_evaluator(&pool, Arc::new(CoreStatusWriter::new(state)), None)?
            .with_clickhouse(clickhouse);
        Ok(Some(Self {
            db,
            _log: log,
            pool,
            project,
            key_secret: format!("enc-{}", Uuid::new_v4()),
            store,
            evaluator,
        }))
    }

    /// A monitor and its key.
    async fn monitor(&self, steps: &Value) -> Result<(Uuid, String), sqlx::Error> {
        seed_monitor_with_key(&self.pool, self.project, steps, UP, &self.key_secret).await
    }

    fn waiting(&self, pool: &PgPool) -> IncomingRequestPendingStore {
        IncomingRequestPendingStore::postgres(pool.clone(), PendingRequestLimits::default())
    }

    /// The job that judges the requests that wait for their monitors, and a worker for it.
    fn judges_requests(&self) -> Arc<dyn IngestJob> {
        let key_secrets = KeySecrets::new(self.key_secret.clone(), None);
        let waiting = self.waiting(&self.pool);
        let pools = (&self.pool, &self.pool);
        pending_job(pools.0, pools.1, &self.evaluator, &key_secrets, waiting)
    }

    async fn worker(&self) -> Result<WorkerRuntime, Box<dyn Error>> {
        build_worker_runtime(&self.pool, &[self.judges_requests()]).await
    }

    /// `requests` come in, each with its key, over connections that are closed afterwards.
    async fn receives(&self, requests: impl IntoIterator<Item = (String, Value)>) -> TestResult {
        let pool = self.db.connect().await?;
        for (key, request) in requests {
            let id = Uuid::new_v4().to_string();
            self.waiting(&pool).push(&key, &id, &request, None).await?;
            let hash = IncomingRequestPendingStore::get_secret_key_hash(&key);
            PgMonitorIngestQueueSink::new(pool.clone())
                .enqueue(&incoming_request_pending_job(
                    &hash,
                    Some(self.project),
                    Duration::ZERO,
                ))
                .await?;
        }
        pool.close().await;
        Ok(())
    }

    /// `count` monitors of a `monitor_type` whose `column` has held `mebibytes` of text in the
    /// field `text` since half an hour ago, when their last request or email came, `received_at`.
    async fn silent_monitors(
        &self,
        count: usize,
        (monitor_type, steps): (&str, &Value),
        (column, text, received_at): (&str, &str, &str),
        mebibytes: usize,
    ) -> Result<Vec<Uuid>, Box<dyn Error>> {
        let mut monitors = Vec::new();
        for _ in 0..count {
            let (monitor, _) = self.monitor(steps).await?;
            sqlx::query(sqlx::AssertSqlSafe(format!(
                r#"UPDATE "Monitor" SET "monitorType" = $2, "{column}" =
                       jsonb_build_object($3::text, $4::text, $5::text, repeat('x', $6))
                   WHERE "_id" = $1"#
            )))
            .bind(monitor)
            .bind(monitor_type)
            .bind(received_at)
            .bind(iso(Utc::now() - ChronoDuration::minutes(30)))
            .bind(text)
            .bind(i32::try_from(mebibytes * MIB)?)
            .execute(&self.pool)
            .await?;
            monitors.push(monitor);
        }
        Ok(monitors)
    }

    /// The sweep of silent monitors, which leaves them to the workers.
    fn sweep(&self) -> CheckHeartbeat {
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let (pool, evaluator) = (self.pool.clone(), self.evaluator.clone());
        CheckHeartbeat::new(pool, evaluator, cache.clone(), cache)
            .with_sweep_queue(Arc::new(PgMonitorIngestQueueSink::new(self.pool.clone())))
    }

    /// The monitors so far are nobody's business any more.
    async fn are_done(&self) -> TestResult {
        sqlx::query(r#"UPDATE "Monitor" SET "disableActiveMonitoring" = TRUE"#)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn are_down(&self, monitors: &[Uuid]) -> TestResult {
        for monitor in monitors {
            assert_eq!(status_of(&self.store, *monitor).await?, DOWN);
        }
        Ok(())
    }
}

/// A request that says `down` and has a body of `mebibytes`, as the endpoint keeps it: in `field`.
fn large_request(key: &str, field: &str, mebibytes: usize) -> Value {
    let filler = "x".repeat(mebibytes * MIB);
    let mut request = request_saying(key, "down");
    if let Some(fields) = request.as_object_mut() {
        fields.remove("requestBody");
        let body = format!(r#"{{"status":"down","filler":"{filler}"}}"#);
        fields.insert(field.to_string(), body.into());
    }
    request
}

/// What this process has come to hold, in MiB, since [`most_memory_kb`] said `before`.
fn grown_since(before: u64) -> Result<usize, Box<dyn Error>> {
    Ok(usize::try_from((most_memory_kb()? - before) / 1024)?)
}

/// A monitor's request is read, its secrets are hidden, and it is judged and kept, and the log
/// has it too: all of that is done with a few copies of its body at a time.
#[tokio::test(flavor = "multi_thread")]
async fn a_large_request_is_judged_with_few_copies_of_it() -> TestResult {
    const LARGE: usize = 16;
    let server = or_skip!(Server::start().await?);
    let worker = server.worker().await?;
    // A body that is JSON is kept as its text, and read from it: twice as much as a text.
    for (field, copies) in [("requestBody", 9), ("requestBodyText", 12)] {
        // What is made only once is made first.
        for (mebibytes, most) in [(1, usize::MAX), (LARGE, copies * LARGE)] {
            let (monitor, key) = server.monitor(&ungrouped_body_steps()).await?;
            let request = large_request(&key, field, mebibytes);
            server.receives([(key, request)]).await?;
            forget_most_memory()?;
            let before = most_memory_kb()?;
            assert!(worker.process_next_job(QUEUE).await?.is_some());
            let grown = grown_since(before)?;
            server.are_down(&[monitor]).await?;
            assert!(grown < most, "{field}: {grown} MiB");
        }
    }
    Ok(())
}

/// Each monitor has a job of its own, and a hundred of them run side by side. Those of large
/// requests wait for the memory that others take.
#[tokio::test(flavor = "multi_thread")]
async fn large_requests_of_several_monitors_are_judged_a_few_at_a_time() -> TestResult {
    const LARGE: usize = 12;
    const MONITORS: usize = 3;
    let server = or_skip!(Server::start().await?);
    let worker = Arc::new(server.worker().await?);
    for (mebibytes, most) in [(1, usize::MAX), (LARGE, 300)] {
        let (mut monitors, mut requests) = (Vec::new(), Vec::new());
        for _ in 0..MONITORS {
            let (monitor, key) = server.monitor(&ungrouped_body_steps()).await?;
            monitors.push(monitor);
            let request = large_request(&key, "requestBody", mebibytes);
            requests.push((key, request));
        }
        server.receives(requests).await?;
        forget_most_memory()?;
        let before = most_memory_kb()?;
        work_off(&worker, &server.pool, QUEUE, MONITORS).await?;
        let grown = grown_since(before)?;
        server.are_down(&monitors).await?;
        assert!(grown < most, "{grown} MiB");
    }
    Ok(())
}

/// A request that finds no memory for the steps of its monitor was not judged, and so did not fail
/// either: it waits for as long as that lasts.
#[tokio::test]
async fn a_request_waits_while_there_is_no_memory_for_the_steps() -> TestResult {
    let server = or_skip!(Server::start().await?);
    let (monitor, key) = server.monitor(&ungrouped_body_steps()).await?;
    add_small_objects(&server.pool, &[monitor], 50_000).await?;
    let hash = IncomingRequestPendingStore::get_secret_key_hash(&key);
    let job = json!({ "secretKeyHash": hash });
    server
        .receives([(key.clone(), request_saying(&key, "down"))])
        .await?;
    let judges = server.judges_requests();
    let all_taken = leave_no_room(None).await?;
    for _ in 0..=MAX_ATTEMPTS_PER_REQUEST {
        let judged = judges.apply(&job).await;
        assert!(
            matches!(judged, Err(IngestError::NotItsTurn(_))),
            "{judged:?}"
        );
    }
    drop(all_taken);
    judges.apply(&job).await?;
    server.are_down(&[monitor]).await
}

/// The last request of a silent monitor waits for the large ones of its project, and not for those
/// of another.
#[tokio::test]
async fn the_last_request_of_a_silent_monitor_waits_for_those_of_its_project() -> TestResult {
    let server = or_skip!(Server::start().await?);
    let of_type = ("Incoming Request", &heartbeat_steps(1));
    let silent = server
        .silent_monitors(1, of_type, LATEST_REQUEST, 1)
        .await?;
    let context = sweep_context(JobDeadline::none());
    server.sweep().sweep(&context, Utc::now()).await?;
    let job = Arc::new(MonitorSweepEvaluationJob::new(server.evaluator.clone()));
    let worker = build_worker_runtime(&server.pool, &[job]).await?;
    let own = leave_no_room(Some(server.project)).await?;
    let ran = worker.process_next_job(QUEUE).await?;
    assert!(
        matches!(ran, Some(JobProcessOutcome::WaitsItsTurn { .. })),
        "{ran:?}"
    );
    drop(own);
    let _others = leave_no_room(Some(Uuid::new_v4())).await?;
    sqlx::query(r#"UPDATE "ou_jobs" SET "available_at" = now()"#)
        .execute(&server.pool)
        .await?;
    worker.process_next_job(QUEUE).await?;
    server.are_down(&silent).await
}

/// Where a monitor keeps its latest request: the column, and in it the body and when it came.
const LATEST_REQUEST: (&str, &str, &str) = (
    "incomingMonitorRequestAsReceived",
    "requestBody",
    "incomingRequestReceivedAt",
);

/// Steps of a monitor that is down when all of `filters` are met.
fn steps_with(filters: Value) -> Value {
    let mut steps = heartbeat_steps(1);
    steps["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]["value"]
        ["monitorCriteriaInstanceArray"][0]["value"]["filters"] = filters;
    steps
}

/// The sweep looks at a page of monitors of all projects at once. It needs to know when their
/// last requests came, and only the job that judges one of them reads the request itself.
#[tokio::test(flavor = "multi_thread")]
async fn the_heartbeat_sweep_leaves_the_last_requests_where_they_are() -> TestResult {
    const LARGE: usize = 6;
    const MONITORS: usize = 8;
    let server = or_skip!(Server::start().await?);
    let steps = steps_with(json!([
        { "checkOn": "Incoming Request", "filterType": "Not Recieved In Minutes", "value": 1 },
        { "checkOn": "Request Body", "filterType": "Contains", "value": "x" },
    ]));
    let sweep = server.sweep();
    let job = Arc::new(MonitorSweepEvaluationJob::new(server.evaluator.clone()));
    let worker = build_worker_runtime(&server.pool, &[job]).await?;
    for (mebibytes, most_of_sweep, most_of_job) in [(1, usize::MAX, usize::MAX), (LARGE, 24, 70)] {
        let of_type = ("Incoming Request", &steps);
        let silent = server
            .silent_monitors(MONITORS, of_type, LATEST_REQUEST, mebibytes)
            .await?;
        forget_most_memory()?;
        let before = most_memory_kb()?;
        let context = sweep_context(JobDeadline::none());
        let swept = sweep.sweep(&context, Utc::now()).await?;
        assert_eq!(swept.dispatched_to_queue, MONITORS as u64);
        let grown = grown_since(before)?;
        assert!(grown < most_of_sweep, "the sweep: {grown} MiB");

        forget_most_memory()?;
        let before = most_memory_kb()?;
        for _ in 0..MONITORS {
            assert!(worker.process_next_job(QUEUE).await?.is_some());
        }
        let grown = grown_since(before)?;
        server.are_down(&silent).await?;
        assert!(grown < most_of_job, "its jobs: {grown} MiB");
        server.are_done().await?;
    }
    Ok(())
}

/// It needs a page's steps, which take much more memory than their text. Where they are large, the
/// page has few monitors, and the others come with the next ones.
#[tokio::test(flavor = "multi_thread")]
async fn the_heartbeat_sweep_reads_large_steps_of_a_few_monitors_at_a_time() -> TestResult {
    const MONITORS: usize = 16;
    let server = or_skip!(Server::start().await?);
    let sweep = server.sweep();
    let of_type = ("Incoming Request", &heartbeat_steps(1));
    for (notes, most) in [(500, usize::MAX), (50_000, 200)] {
        let silent = server
            .silent_monitors(MONITORS, of_type, LATEST_REQUEST, 0)
            .await?;
        add_small_objects(&server.pool, &silent, notes).await?;
        forget_most_memory()?;
        let before = most_memory_kb()?;
        let context = sweep_context(JobDeadline::none());
        let swept = sweep.sweep(&context, Utc::now()).await?;
        assert_eq!(swept.dispatched_to_queue, MONITORS as u64);
        let grown = grown_since(before)?;
        assert!(grown < most, "{grown} MiB");
        server.are_done().await?;
    }
    Ok(())
}

/// The jobs that judge these monitors run side by side, and each needs the steps of its own.
#[tokio::test(flavor = "multi_thread")]
async fn monitors_with_large_steps_are_judged_a_few_at_a_time() -> TestResult {
    const MONITORS: usize = 12;
    let server = or_skip!(Server::start().await?);
    let job = Arc::new(MonitorSweepEvaluationJob::new(server.evaluator.clone()));
    let worker = Arc::new(build_worker_runtime(&server.pool, &[job]).await?);
    let of_type = ("Incoming Request", &heartbeat_steps(1));
    // Without the limit it is more than 700. With it, most is what the system's allocator keeps for
    // the threads that gave it back: up to 360 here, and 10 when they share one store.
    for (notes, most) in [(500, usize::MAX), (50_000, 500)] {
        let silent = server
            .silent_monitors(MONITORS, of_type, LATEST_REQUEST, 0)
            .await?;
        add_small_objects(&server.pool, &silent, notes).await?;
        let context = sweep_context(JobDeadline::none());
        server.sweep().sweep(&context, Utc::now()).await?;
        forget_most_memory()?;
        let before = most_memory_kb()?;
        work_off(&worker, &server.pool, QUEUE, MONITORS).await?;
        let grown = grown_since(before)?;
        server.are_down(&silent).await?;
        assert!(grown < most, "{grown} MiB");
        server.are_done().await?;
    }
    Ok(())
}

/// The same of the monitors that wait for emails, whose sweep judges each of them itself.
#[tokio::test(flavor = "multi_thread")]
async fn the_sweep_of_mailboxes_reads_one_email_at_a_time() -> TestResult {
    const LARGE: usize = 6;
    const MONITORS: usize = 8;
    let server = or_skip!(Server::start().await?);
    let steps = steps_with(json!([
        { "checkOn": "Email Received", "filterType": "Not Recieved In Minutes", "value": 1 },
    ]));
    let stored = (
        "incomingEmailMonitorRequest",
        "emailBody",
        "emailReceivedAt",
    );
    let spec = find_job_spec("IncomingEmailMonitor:CheckOnlineStatus", false)
        .ok_or("the catalog has the job")?;
    let sweep =
        IncomingEmailOnlineStatusExecutor::new(server.pool.clone(), server.evaluator.clone());
    for (mebibytes, most) in [(1, usize::MAX), (LARGE, 60)] {
        let of_type = ("Incoming Email", &steps);
        let silent = server
            .silent_monitors(MONITORS, of_type, stored, mebibytes)
            .await?;
        forget_most_memory()?;
        let before = most_memory_kb()?;
        let none = JobDeadline::none();
        let context = WorkerJobContext::new(spec.name, spec.queue, json!({}), none);
        let swept = sweep.execute(spec, &context).await?;
        assert_eq!(swept.records_processed, MONITORS as u64);
        let grown = grown_since(before)?;
        server.are_down(&silent).await?;
        assert!(grown < most, "{grown} MiB");
        server.are_done().await?;
    }
    Ok(())
}
