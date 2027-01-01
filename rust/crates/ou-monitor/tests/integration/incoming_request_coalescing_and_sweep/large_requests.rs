//! What the large requests of monitors take of the server's memory while it judges them.

use super::{
    build_domain, build_evaluator, build_worker_runtime, pending_job, queued_pending_jobs,
    request_saying, seed_monitor_with_key, seed_project_with_statuses, status_of,
    ungrouped_body_steps, TestResult, DOWN, UP,
};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::PgCoreStore;
use ou_monitor::evaluator::{CoreStatusWriter, PgMonitorEvaluator};
use ou_monitor::incoming_jobs::{MonitorIngestQueueSink, PgMonitorIngestQueueSink};
use ou_monitor::incoming_request_stores::{IncomingRequestPendingStore, PendingRequestLimits};
use ou_monitor::ingest_jobs::{incoming_request_pending_job, QUEUE};
use ou_monitor::monitor_keys::KeySecrets;
use ou_testkit::{
    forget_most_memory, most_memory_kb, or_skip, TestClickHouseDatabase, TestPgDatabase,
};
use ou_workers::WorkerRuntime;
use serde_json::Value;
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

    /// A worker for the requests that wait for their monitors.
    async fn worker(&self) -> Result<WorkerRuntime, Box<dyn Error>> {
        let key_secrets = KeySecrets::new(self.key_secret.clone(), None);
        let waiting = self.waiting(&self.pool);
        let pools = (&self.pool, &self.pool);
        let job = pending_job(pools.0, pools.1, &self.evaluator, &key_secrets, waiting);
        build_worker_runtime(&self.pool, &[job]).await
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
        let jobs = [(); MONITORS].map(|()| {
            let (worker, pool) = (Arc::clone(&worker), server.pool.clone());
            tokio::spawn(async move {
                // One that there was no memory for comes back to the queue.
                while queued_pending_jobs(&pool)
                    .await
                    .map_err(|e| e.to_string())?
                    > 0
                {
                    let ran = worker.process_next_job(QUEUE).await;
                    ran.map_err(|error| error.to_string())?;
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                Ok::<_, String>(())
            })
        });
        for job in jobs {
            job.await??;
        }
        let grown = grown_since(before)?;
        server.are_down(&monitors).await?;
        assert!(grown < most, "{grown} MiB");
    }
    Ok(())
}
