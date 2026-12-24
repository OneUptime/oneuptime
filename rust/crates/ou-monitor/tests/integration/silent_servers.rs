//! `ServerMonitor:CheckOnlineStatus`, the job that looks for servers whose agent went silent:
//! however many are silent already, one more that goes down is noticed by the next run, and a run
//! that is cut off is carried on by the one after it (#17543).

use crate::complete_monitoring::{
    build_evaluator_and_store, seed_project_fixture, single_criteria_steps, SeededProject,
};
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_cache::{CacheError, DistributedLock, LocalCacheBackend, LockLease};
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::{InMemoryCoreStore, MonitorRecord, MonitorStore};
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::PgMonitorEvaluator;
use ou_monitor::incoming_jobs::{
    MonitorIngestQueueSink, MonitorSweepEvaluationJob, PgMonitorIngestQueueSink,
};
use ou_monitor::ingest_jobs::{monitor_sweep_evaluation_job, IngestJob};
use ou_monitor::telemetry_monitor::{
    CheckServerOnlineStatusExecutor, SERVER_MONITOR_CHECK_ONLINE_STATUS_JOB,
};
use ou_testkit::TestPgDatabase;
use ou_workers::catalog::{find_job_spec, DomainJobExecutor, JobExecutionResult};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::{DeadlineReason, JobDeadline};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::ops::RangeInclusive;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{Barrier, Notify};
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// One run of the job, until it is through or `deadline` ends it.
pub(super) async fn look_for_silent_servers(
    job: &CheckServerOnlineStatusExecutor,
    deadline: JobDeadline,
) -> Result<JobExecutionResult, HandlerError> {
    let spec = find_job_spec(SERVER_MONITOR_CHECK_ONLINE_STATUS_JOB, false)
        .ok_or_else(|| HandlerError::Failed("the catalog does not have the job".to_string()))?;
    let ctx = WorkerJobContext::new(spec.name, spec.queue, json!({}), deadline);
    job.execute(spec, &ctx).await
}

/// A project with servers, whose monitors have their numbers as ids.
struct Servers {
    _database: TestPgDatabase,
    pool: PgPool,
    project: SeededProject,
    store: Arc<InMemoryCoreStore>,
    evaluator: PgMonitorEvaluator,
    cache: Arc<LocalCacheBackend>,
}

impl Servers {
    /// `lock` is the one that an evaluation takes for its monitor.
    async fn open(lock: Arc<dyn DistributedLock>) -> Result<Option<Self>, TestError> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        PgJobQueue::new(pool.clone()).ensure_schema().await?;
        let project = seed_project_fixture(&pool).await?;
        let (evaluator, store) = build_evaluator_and_store(&pool, lock)?;
        let cache = Arc::new(LocalCacheBackend::new(100));
        Ok(Some(Self {
            _database: database,
            pool,
            project,
            store,
            evaluator: evaluator.with_cache(cache.clone()),
            cache,
        }))
    }

    /// Steps that open an incident once `check_on` says that the server is not online.
    fn steps(&self, check_on: &str) -> Value {
        let conditions = json!([{ "checkOn": check_on, "filterType": "False" }]);
        single_criteria_steps("step", "offline", &self.project, conditions, None)
    }

    /// Adds servers that were set up a day ago and never reported.
    async fn add(&self, project: Uuid, numbers: RangeInclusive<u128>, steps: &Value) -> TestResult {
        let ids: Vec<Uuid> = numbers.map(Uuid::from_u128).collect();
        let online = self.project.online_status_id;
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
                   "currentMonitorStatusId", "monitorSteps", "createdAt")
               SELECT id, 1, $2, 'Server', id::text, $3, $4, $5, now() - interval '1 day'
               FROM UNNEST($1::uuid[]) AS id"#,
        )
        .bind(&ids)
        .bind(project)
        .bind(monitor_type::SERVER)
        .bind(online)
        .bind(steps)
        .execute(&self.pool)
        .await?;
        for id in ids {
            self.store
                .upsert_monitor(MonitorRecord {
                    id: id.to_string(),
                    project_id: project.to_string(),
                    name: "Server".to_string(),
                    monitor_type: monitor_type::SERVER.to_string(),
                    current_monitor_status_id: online.to_string(),
                    is_active: true,
                    ..MonitorRecord::default()
                })
                .await?;
        }
        Ok(())
    }

    /// The job as a worker has it that came up just now.
    fn job(&self) -> CheckServerOnlineStatusExecutor {
        CheckServerOnlineStatusExecutor::new(
            self.pool.clone(),
            self.evaluator.clone(),
            self.cache.clone(),
            Arc::new(LocalCacheBackend::new(100)),
        )
    }

    async fn is_offline(&self, number: u128) -> Result<bool, TestError> {
        let id = Uuid::from_u128(number).to_string();
        let monitor = self.store.get_monitor(&id).await?.ok_or("the monitor")?;
        Ok(monitor.current_monitor_status_id == self.project.offline_status_id.to_string())
    }
}

/// The server that a queued check is of.
fn server_of(check: &Value) -> Option<u128> {
    let id = check["monitorId"].as_str()?;
    Uuid::parse_str(id).ok().map(|id| id.as_u128())
}

/// 600 servers were never heard of. Of one more the agent stopped four minutes ago: the next run
/// finds it all the same, and its incident pages.
#[tokio::test]
async fn a_server_that_goes_down_is_noticed_behind_six_hundred_silent_ones() -> TestResult {
    let Some(servers) = Servers::open(Arc::new(LocalCacheBackend::new(100))).await? else {
        return Ok(());
    };
    let project = servers.project.project_id;
    let asks = servers.steps("Is Online");
    servers.add(project, 1..=600, &asks).await?;

    // These are not looked at: they do not ask whether the server is online, or their project has
    // no active subscription.
    let asks_other = servers.steps("CPU Usage (in %)");
    servers.add(project, 601..=720, &asks_other).await?;
    let canceled = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "paymentProviderSubscriptionStatus")
           VALUES ($1, 1, 'Canceled', $2, 'canceled')"#,
    )
    .bind(canceled)
    .bind(canceled.to_string())
    .execute(&servers.pool)
    .await?;
    servers.add(canceled, 721..=840, &asks).await?;

    let policy = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2, 'Servers', 'servers')"#,
    )
    .bind(policy)
    .bind(project)
    .execute(&servers.pool)
    .await?;
    let mut pages = asks.clone();
    let step = &mut pages["value"]["monitorStepsInstanceArray"][0]["value"];
    let criteria = &mut step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0];
    criteria["value"]["incidents"][0]["onCallPolicyIds"] = json!([policy.to_string()]);
    servers.add(project, 841..=841, &pages).await?;
    let went_down = Uuid::from_u128(841);
    let last_report = Utc::now() - ChronoDuration::minutes(4);
    sqlx::query(r#"UPDATE "Monitor" SET "serverMonitorRequestReceivedAt" = $2 WHERE "_id" = $1"#)
        .bind(went_down)
        .bind(last_report)
        .execute(&servers.pool)
        .await?;
    let arrivals = servers.evaluator.heartbeat_state().ok_or("arrivals")?;
    arrivals.record_server_report(went_down, last_report).await;

    let queue = Arc::new(PgMonitorIngestQueueSink::new(servers.pool.clone()));
    let job = servers.job().with_sweep_queue(queue);
    let run = look_for_silent_servers(&job, JobDeadline::none()).await?;

    // A worker of the queue comes to its check.
    let checks: Vec<Value> = sqlx::query_scalar(
        r#"SELECT "payload"->'data' FROM "ou_jobs" WHERE "queue" = 'MonitorIngest' ORDER BY "id""#,
    )
    .fetch_all(&servers.pool)
    .await?;
    let worker = MonitorSweepEvaluationJob::new(servers.evaluator.clone());
    for check in checks.iter().filter(|check| server_of(check) == Some(841)) {
        worker.apply(check).await?;
    }
    assert!(servers.is_offline(841).await?, "{}", run.summary);
    let paged: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT e."onCallDutyPolicyId" FROM "OnCallDutyPolicyExecutionLog" e
           JOIN "IncidentMonitor" m ON m."incidentId" = e."triggeredByIncidentId"
           WHERE m."monitorId" = $1"#,
    )
    .bind(Uuid::from_u128(841))
    .fetch_all(&servers.pool)
    .await?;
    assert_eq!(paged, [policy]);

    // The run looked at every other silent server too, once.
    let looked_at: Vec<u128> = checks.iter().filter_map(server_of).collect();
    assert_eq!(looked_at, (1..=600).chain([841]).collect::<Vec<u128>>());
    assert_eq!(run.records_processed, 601);
    Ok(())
}

/// The queue of a run that comes to an end with the check of one of the servers.
#[derive(Debug)]
struct EndingQueue {
    taken: Mutex<Vec<u128>>,
    ends_with: u128,
    end: End,
}

#[derive(Debug)]
enum End {
    /// The run's time is over.
    OutOfTime(JobDeadline),
    /// The worker is gone.
    WorkerGone(Notify),
}

impl EndingQueue {
    fn new(ends_with: u128, end: End) -> Arc<Self> {
        Arc::new(Self {
            taken: Mutex::default(),
            ends_with,
            end,
        })
    }
}

#[async_trait]
impl MonitorIngestQueueSink for EndingQueue {
    async fn enqueue(&self, job: &EnqueueJob) -> Result<Option<i64>, String> {
        self.enqueue_many(std::slice::from_ref(job)).await?;
        Ok(None)
    }

    async fn enqueue_many(&self, jobs: &[EnqueueJob]) -> Result<u64, String> {
        let servers: Vec<u128> = jobs
            .iter()
            .filter_map(|job| server_of(&job.payload["data"]))
            .collect();
        let ends = servers.contains(&self.ends_with);
        self.taken.lock().extend(servers);
        match &self.end {
            End::OutOfTime(deadline) if ends => {
                deadline.end(DeadlineReason::Timeout("out of time".to_string()));
            }
            End::WorkerGone(gone) if ends => {
                gone.notify_one();
                std::future::pending::<()>().await;
            }
            _ => {}
        }
        Ok(jobs.len() as u64)
    }
}

/// With more silent servers than fit into one run, a run does not start with the same ones again:
/// it goes on after those that the one before had begun with, also when that one died.
#[tokio::test]
async fn a_run_that_is_cut_off_is_carried_on_by_the_next() -> TestResult {
    let Some(servers) = Servers::open(Arc::new(LocalCacheBackend::new(100))).await? else {
        return Ok(());
    };
    let project = servers.project.project_id;
    servers
        .add(project, 1..=23, &servers.steps("Is Online"))
        .await?;
    let run = |queue: &Arc<EndingQueue>| {
        let job = servers.job().with_page_size(5);
        job.with_sweep_queue(queue.clone())
    };

    let deadline = JobDeadline::none();
    let queue = EndingQueue::new(10, End::OutOfTime(deadline.clone()));
    let first = look_for_silent_servers(&run(&queue), deadline).await?;
    assert_eq!(*queue.taken.lock(), (1..=10).collect::<Vec<u128>>());
    assert_eq!(first.records_processed, 10);
    assert!(
        first.summary.ends_with("13 left to the next run"),
        "{}",
        first.summary
    );

    let queue = EndingQueue::new(15, End::WorkerGone(Notify::new()));
    let End::WorkerGone(gone) = &queue.end else {
        return Err("the worker goes".into());
    };
    let job = run(&queue);
    tokio::select! {
        ended = look_for_silent_servers(&job, JobDeadline::none()) => {
            return Err(format!("the worker was gone: {ended:?}").into());
        }
        () = gone.notified() => {}
    }
    assert_eq!(*queue.taken.lock(), (11..=15).collect::<Vec<u128>>());

    // One with time for all comes round to the first ones.
    let deadline = JobDeadline::none();
    let queue = EndingQueue::new(0, End::OutOfTime(deadline.clone()));
    let last = look_for_silent_servers(&run(&queue), deadline).await?;
    assert_eq!(
        *queue.taken.lock(),
        (16..=23).chain(1..=15).collect::<Vec<u128>>()
    );
    assert_eq!(last.records_processed, 23);
    assert!(!last.summary.contains("left"), "{}", last.summary);
    Ok(())
}

/// The lock of evaluations that go on only once ten of them are there.
struct TenAtOnce {
    there: Barrier,
    lock: LocalCacheBackend,
}

#[async_trait]
impl DistributedLock for TenAtOnce {
    async fn acquire(&self, key: &str, ttl: Duration) -> Result<Option<LockLease>, CacheError> {
        self.there.wait().await;
        self.lock.acquire(key, ttl).await
    }

    async fn release(&self, lease: &LockLease) -> Result<bool, CacheError> {
        self.lock.release(lease).await
    }
}

/// Without the queue a run judges the servers itself, ten side by side: hundreds of them fit into
/// its time.
#[tokio::test]
async fn servers_are_judged_ten_side_by_side() -> TestResult {
    let lock = Arc::new(TenAtOnce {
        there: Barrier::new(10),
        lock: LocalCacheBackend::new(100),
    });
    let Some(servers) = Servers::open(lock).await? else {
        return Ok(());
    };
    let project = servers.project.project_id;
    servers
        .add(project, 1..=20, &servers.steps("Is Online"))
        .await?;

    let job = servers.job();
    let run = look_for_silent_servers(&job, JobDeadline::none());
    let run = tokio::time::timeout(Duration::from_secs(60), run)
        .await
        .map_err(|_| "ten are never judged at once")??;
    assert_eq!(run.records_processed, 20);
    for number in 1..=20 {
        assert!(servers.is_offline(number).await?, "server {number}");
    }
    Ok(())
}

/// A report that comes while a check for silence waits in the queue is not taken for silence.
#[tokio::test]
async fn a_report_that_comes_while_a_check_waits_keeps_the_server_online() -> TestResult {
    let Some(servers) = Servers::open(Arc::new(LocalCacheBackend::new(100))).await? else {
        return Ok(());
    };
    let project = servers.project.project_id;
    servers
        .add(project, 1..=2, &servers.steps("Is Online"))
        .await?;
    let now = Utc::now();
    let iso = |at: DateTime<Utc>| at.to_rfc3339_opts(SecondsFormat::Millis, true);
    let check_of = |number: u128| {
        let check = json!({
            "requestReceivedAt": iso(now - ChronoDuration::minutes(4)),
            "timeNow": iso(now),
        });
        monitor_sweep_evaluation_job("server-monitor", Uuid::from_u128(number), project, check)
    };

    let arrivals = servers.evaluator.heartbeat_state().ok_or("arrivals")?;
    arrivals.record_server_report(Uuid::from_u128(1), now).await;
    let worker = MonitorSweepEvaluationJob::new(servers.evaluator.clone());
    for number in [1, 2] {
        worker.apply(&check_of(number).payload["data"]).await?;
    }
    assert!(!servers.is_offline(1).await?, "it reported");
    assert!(servers.is_offline(2).await?, "it is silent");
    Ok(())
}
