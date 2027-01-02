//! Monitors with large steps. The jobs that go over the monitors of all projects judge every one
//! of them, and hold the steps of a few at a time.

use crate::anomalies::Project;
use crate::complete_monitoring::{
    build_evaluator_and_store, current_status, seed_monitor, seed_probe_row, seed_project_fixture,
    single_criteria_steps, worker_of, SeededProject,
};
use crate::silent_servers::look_for_silent_servers;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::{DistributedLock, LocalCacheBackend};
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::InMemoryCoreStore;
use ou_jobs::PgJobQueue;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::{evaluation_lock_key, EvaluationError, PgMonitorEvaluator};
use ou_monitor::incoming_jobs::PgMonitorIngestQueueSink;
use ou_monitor::leave_no_room;
use ou_monitor::network_device_stale::run_stale_poll_sweep;
use ou_monitor::network_device_walk::{process_network_device_poll, NetworkDevicePollResult};
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_monitor::telemetry_monitor::{
    CheckServerOnlineStatusExecutor, ProbeStatusMonitorEvaluator, TELEMETRY_EVALUATION_QUEUE,
};
use ou_testkit::{or_skip, TestPgDatabase};
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use ou_workers::{JobProcessOutcome, WorkerRuntime};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tokio::task::JoinSet;
use tokio::time::{sleep, timeout, Instant};
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

const MONITORS: usize = 16;

/// What makes the steps of a monitor large: this many notes of this text in each, and how many MiB
/// a job may take for [`MONITORS`] of them.
struct Large {
    note: &'static str,
    count: i32,
    most_mib: u64,
}

/// Numbers that take a few bytes each, and 309 when PostgreSQL writes them out: 6 MiB.
const LONG: Large = Large {
    note: "1e308",
    count: 20_000,
    most_mib: 64,
};

/// Small objects, which take many times more memory than text.
const SMALL_OBJECT: &str = r#"{"": 0}"#;
const MANY: Large = Large {
    note: SMALL_OBJECT,
    count: 50_000,
    most_mib: 160,
};

/// How one criteria tells that a monitor of a type went silent, and what its step watches.
struct Silence {
    monitor_type: &'static str,
    filter: Value,
    watches: Option<(&'static str, Value)>,
}

/// A project whose monitors all went silent half an hour ago.
struct Silent {
    _database: TestPgDatabase,
    pool: PgPool,
    seeded: SeededProject,
    lock: Arc<LocalCacheBackend>,
    evaluator: PgMonitorEvaluator,
    store: Arc<InMemoryCoreStore>,
}

impl Silent {
    async fn open() -> Result<Option<Self>, TestError> {
        let Some((database, pool)) = fresh_pool().await? else {
            return Ok(None);
        };
        let seeded = seed_project_fixture(&pool).await?;
        let lock = Arc::new(LocalCacheBackend::new(100));
        let (evaluator, store) = build_evaluator_and_store(&pool, lock.clone())?;
        Ok(Some(Self {
            _database: database,
            pool,
            seeded,
            lock,
            evaluator,
            store,
        }))
    }

    async fn monitors(&self, silence: &Silence) -> Result<Vec<Uuid>, TestError> {
        let (pool, store, seeded) = (&self.pool, &self.store, &self.seeded);
        let filters = json!([silence.filter]);
        let steps = single_criteria_steps("s", "silent", seeded, filters, silence.watches.clone());
        let mut monitors = Vec::new();
        for _ in 0..MONITORS {
            let (of_type, steps) = (silence.monitor_type, steps.clone());
            monitors.push(seed_monitor(pool, store, seeded, of_type, steps, None, true).await?);
        }
        sqlx::query(r#"UPDATE "Monitor" SET "createdAt" = $2 WHERE "_id" = ANY($1)"#)
            .bind(&monitors)
            .bind(half_an_hour_ago())
            .execute(pool)
            .await?;
        Ok(monitors)
    }

    /// Has a job judge monitors with small steps, which makes ready what it needs once, and then
    /// others with `large` ones.
    async fn are_judged_by<F>(
        &self,
        silence: Silence,
        large: Large,
        job: impl Fn() -> F,
    ) -> TestResult
    where
        F: Future<Output = TestResult>,
    {
        for (count, most) in [(1, u64::MAX), (large.count, large.most_mib)] {
            let monitors = self.monitors(&silence).await?;
            add_notes(&self.pool, &monitors, large.note, count).await?;
            let taken = mib_taken_by(job()).await?;
            self.are_down(&monitors).await?;
            assert!(taken < most, "{taken} MiB");
        }
        Ok(())
    }

    async fn are_down(&self, monitors: &[Uuid]) -> TestResult {
        for monitor in monitors {
            let status = current_status(&self.store, *monitor).await?;
            assert_eq!(status, self.seeded.offline_status_id.to_string());
        }
        Ok(())
    }

    /// Looks for silent servers, and leaves them to the workers of the queue.
    async fn looks_for_silent_servers(&self) -> TestResult {
        let cache = Arc::new(LocalCacheBackend::new(1_000));
        let (pool, evaluator) = (self.pool.clone(), self.evaluator.clone());
        let queue = PgMonitorIngestQueueSink::new(pool.clone());
        let job = CheckServerOnlineStatusExecutor::new(pool, evaluator, cache.clone(), cache)
            .with_sweep_queue(Arc::new(queue));
        let run = look_for_silent_servers(&job, JobDeadline::none()).await?;
        let servers: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Monitor""#)
            .fetch_one(&self.pool)
            .await?;
        assert_eq!(i64::try_from(run.records_processed)?, servers);
        Ok(())
    }

    /// Looks for devices whose polls stopped, and for those that are gone.
    async fn looks_for_silent_devices(&self) -> TestResult {
        let coverage = ReceivingCoverage::new(self.pool.clone());
        run_stale_poll_sweep(&self.pool, &self.evaluator, &coverage, None, Utc::now(), 60).await?;
        Ok(())
    }

    /// A device, and the probe that polled it half an hour ago.
    async fn device(&self) -> Result<(Uuid, Uuid), TestError> {
        let (pool, project) = (&self.pool, self.seeded.project_id);
        let probe = seed_probe_row(pool, project, "Office", "connected", false).await?;
        let device = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "probeId", "name",
                   "slug", "hostname", "pollingIntervalInMinutes", "lastPolledAt", "createdAt")
               VALUES ($1, 1, $2, $3, 'Edge 1', $1::text, '192.0.2.1', 5, $4, $4)"#,
        )
        .bind(device)
        .bind(project)
        .bind(probe)
        .bind(half_an_hour_ago())
        .execute(pool)
        .await?;
        Ok((device, probe))
    }

    /// The monitors judge a poll that came in `received_at`, in which `probe` heard nothing of the
    /// device.
    async fn polls(
        &self,
        (device, probe): (Uuid, Uuid),
        received_at: DateTime<Utc>,
    ) -> Result<NetworkDevicePollResult, EvaluationError> {
        let report = json!({
            "networkDeviceId": device,
            "isOnline": false,
            "pingResponse": { "packetsSent": 4, "packetsReceived": 0, "packetLossPercent": 100.0,
                "isReachable": false },
        });
        let (pool, evaluator) = (&self.pool, &self.evaluator);
        process_network_device_poll(pool, None, evaluator, probe, report, received_at).await
    }

    /// A probe that is not connected, and how a monitor tells it.
    async fn probe_that_is_down(&self) -> Result<(Uuid, Silence), TestError> {
        let (pool, project) = (&self.pool, self.seeded.project_id);
        let probe = seed_probe_row(pool, project, "Office", "disconnected", false).await?;
        let silence = Silence {
            monitor_type: monitor_type::PROBE_STATUS,
            filter: json!({ "checkOn": "Disconnected Probes",
                "filterType": "Greater Than Or Equal To", "value": 1 }),
            watches: Some(("probeStatusMonitor", json!({ "probeIds": [probe] }))),
        };
        Ok((probe, silence))
    }
}

fn half_an_hour_ago() -> DateTime<Utc> {
    Utc::now() - ChronoDuration::minutes(30)
}

fn server_is_silent() -> Silence {
    Silence {
        monitor_type: monitor_type::SERVER,
        filter: json!({ "checkOn": "Is Online", "filterType": "False" }),
        watches: None,
    }
}

fn device_is_silent(device: Uuid) -> Silence {
    Silence {
        monitor_type: monitor_type::NETWORK_DEVICE,
        filter: json!({ "checkOn": "SNMP Device Is Online", "filterType": "False" }),
        watches: Some(("networkDeviceMonitor", json!({ "networkDeviceId": device }))),
    }
}

/// How many MiB more than now this process holds at any time of `job`.
#[cfg(target_os = "linux")]
async fn mib_taken_by(job: impl Future<Output = TestResult>) -> Result<u64, TestError> {
    ou_testkit::forget_most_memory()?;
    let before = ou_testkit::most_memory_kb()?;
    job.await?;
    Ok((ou_testkit::most_memory_kb()? - before) / 1024)
}

/// Only Linux tells it. Elsewhere `job` has to do its work, in as much memory as it likes.
#[cfg(not(target_os = "linux"))]
async fn mib_taken_by(job: impl Future<Output = TestResult>) -> Result<u64, TestError> {
    job.await?;
    Ok(0)
}

/// Adds `count` notes, small objects, to the steps of each of the `monitors`.
pub(crate) async fn add_small_objects(
    pool: &PgPool,
    monitors: &[Uuid],
    count: i32,
) -> Result<(), sqlx::Error> {
    add_notes(pool, monitors, SMALL_OBJECT, count).await
}

async fn add_notes(
    pool: &PgPool,
    monitors: &[Uuid],
    note: &str,
    count: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "Monitor" SET "monitorSteps" = "monitorSteps" || jsonb_build_object(
               'notes', (SELECT jsonb_agg($2::text::jsonb) FROM generate_series(1, $3)))
           WHERE "_id" = ANY($1)"#,
    )
    .bind(monitors)
    .bind(note)
    .bind(count)
    .execute(pool)
    .await?;
    Ok(())
}

/// Has `worker` do what waits in its `queue`, `at_once` jobs side by side.
pub(crate) async fn work_off(
    worker: &Arc<WorkerRuntime>,
    pool: &PgPool,
    queue: QueueName,
    at_once: usize,
) -> Result<(), String> {
    let mut places = JoinSet::new();
    for _ in 0..at_once {
        let (worker, pool) = (Arc::clone(worker), pool.clone());
        places.spawn(async move {
            // A job that there was no memory for comes back to the queue.
            while waiting_in(&pool, queue).await.map_err(|e| e.to_string())? > 0 {
                let ran = worker.process_next_job(queue).await;
                ran.map_err(|error| error.to_string())?;
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Ok::<_, String>(())
        });
    }
    while let Some(place) = places.join_next().await {
        place.map_err(|error| error.to_string())??;
    }
    Ok(())
}

async fn waiting_in(pool: &PgPool, queue: QueueName) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "queue" = $1 AND "status" = 'queued'"#,
    )
    .bind(queue.as_str())
    .fetch_one(pool)
    .await
}

#[tokio::test(flavor = "multi_thread")]
async fn servers_with_large_steps_are_looked_at_a_few_at_a_time() -> TestResult {
    let silent = or_skip!(Silent::open().await?);
    PgJobQueue::new(silent.pool.clone()).ensure_schema().await?;
    for (count, most) in [(1, u64::MAX), (LONG.count, LONG.most_mib)] {
        let servers = silent.monitors(&server_is_silent()).await?;
        add_notes(&silent.pool, &servers, LONG.note, count).await?;
        let taken = mib_taken_by(silent.looks_for_silent_servers()).await?;
        assert!(taken < most, "{taken} MiB");
    }
    Ok(())
}

/// An agent may send any text as the name of its host and as its version.
#[tokio::test(flavor = "multi_thread")]
async fn servers_with_very_long_names_are_looked_at_by_the_start_of_them() -> TestResult {
    let silent = or_skip!(Silent::open().await?);
    PgJobQueue::new(silent.pool.clone()).ensure_schema().await?;
    for (bytes, most) in [(10, u64::MAX), (3 * 1024 * 1024, 64)] {
        let servers = silent.monitors(&server_is_silent()).await?;
        sqlx::query(
            r#"UPDATE "Monitor" SET "serverMonitorResponse" = jsonb_build_object(
                   'hostname', repeat('h', $2), 'agentVersion', repeat('1', $2))
               WHERE "_id" = ANY($1)"#,
        )
        .bind(&servers)
        .bind(bytes)
        .execute(&silent.pool)
        .await?;
        let taken = mib_taken_by(silent.looks_for_silent_servers()).await?;
        assert!(taken < most, "{taken} MiB");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread")]
async fn probe_status_monitors_with_large_steps_are_judged_a_few_at_a_time() -> TestResult {
    let silent = or_skip!(Silent::open().await?);
    let (_, silence) = silent.probe_that_is_down().await?;
    let job = ProbeStatusMonitorEvaluator::new(silent.pool.clone(), silent.evaluator.clone());
    let round = || async {
        let none = JobDeadline::none();
        let (_, failed) = job.evaluate_due_monitors(Utc::now(), &none).await?;
        assert_eq!(failed, 0);
        Ok(())
    };
    silent.are_judged_by(silence, LONG, round).await
}

/// The same of those that watch a probe which went down just now.
#[tokio::test(flavor = "multi_thread")]
async fn those_that_watch_a_probe_are_judged_a_few_at_a_time() -> TestResult {
    let silent = or_skip!(Silent::open().await?);
    let (probe, silence) = silent.probe_that_is_down().await?;
    let job = ProbeStatusMonitorEvaluator::new(silent.pool.clone(), silent.evaluator.clone());
    let went_down = || async {
        job.evaluate_monitors_watching_probe(probe, Utc::now())
            .await;
        Ok(())
    };
    silent.are_judged_by(silence, LONG, went_down).await
}

#[tokio::test(flavor = "multi_thread")]
async fn monitors_of_a_silent_device_are_judged_a_few_at_a_time() -> TestResult {
    let silent = or_skip!(Silent::open().await?);
    let (device, _) = silent.device().await?;
    let (silence, look) = (device_is_silent(device), || {
        silent.looks_for_silent_devices()
    });
    silent.are_judged_by(silence, LONG, look).await
}

/// Every poll and every trap of a device is judged by all the monitors that watch it.
#[tokio::test(flavor = "multi_thread")]
async fn a_poll_of_a_device_is_judged_by_a_few_monitors_at_a_time() -> TestResult {
    let silent = or_skip!(Silent::open().await?);
    let (device, probe) = silent.device().await?;
    let poll = || async {
        silent.polls((device, probe), Utc::now()).await?;
        Ok(())
    };
    let silence = device_is_silent(device);
    silent.are_judged_by(silence, MANY, poll).await
}

/// A monitor of `device` with a criteria for each of its `ports`, besides one for the device.
fn steps_of_switch(
    silent: &Silent,
    device: Uuid,
    ports: usize,
) -> Result<(&'static str, Value), TestError> {
    let Silence {
        monitor_type,
        filter,
        watches,
    } = device_is_silent(device);
    let filters = json!([filter]);
    let mut steps = single_criteria_steps("s", "silent", &silent.seeded, filters, watches);
    let criteria = steps
        .pointer_mut("/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray")
        .and_then(Value::as_array_mut)
        .ok_or("the step has no criteria")?;
    for port in 1..=ports {
        let mut of_port = criteria[0].clone();
        let down = &mut of_port["value"];
        down["id"] = json!(Uuid::new_v4());
        down["name"] = json!(format!("Port {port} is down"));
        down["filters"] = json!([{
            "checkOn": "SNMP Interface Is Down", "filterType": "True",
            "snmpMonitorOptions": { "interfaceName": format!("GigabitEthernet1/0/{port}") },
        }]);
        criteria.push(of_port);
    }
    Ok((monitor_type, steps))
}

/// Switches that are watched port by port and polled at the same time have larger settings than
/// there is memory for at once. Nothing repeats a poll, so each is judged a moment later.
#[tokio::test(flavor = "multi_thread")]
async fn polls_of_many_switches_that_come_together_are_all_judged() -> TestResult {
    const SWITCHES: usize = 60;
    let silent = Arc::new(or_skip!(Silent::open().await?));
    let (pool, store, seeded) = (&silent.pool, &silent.store, &silent.seeded);
    let (mut switches, mut monitors) = (Vec::new(), Vec::new());
    for _ in 0..SWITCHES {
        let switch = silent.device().await?;
        let (of_type, steps) = steps_of_switch(&silent, switch.0, 192)?;
        monitors.push(seed_monitor(pool, store, seeded, of_type, steps, None, true).await?);
        switches.push(switch);
    }
    let mut polls = JoinSet::new();
    for switch in switches {
        let silent = Arc::clone(&silent);
        polls.spawn(async move { silent.polls(switch, Utc::now()).await });
    }
    let mut judged = 0;
    while let Some(poll) = polls.join_next().await {
        judged += poll??.monitors_evaluated;
    }
    assert_eq!(judged, SWITCHES);
    silent.are_down(&monitors).await
}

/// How the device is now is what a later poll says, which is judged by a job of its own.
#[tokio::test(flavor = "multi_thread")]
async fn a_poll_that_waits_is_left_when_a_later_one_came() -> TestResult {
    let silent = or_skip!(Silent::open().await?);
    let (device, probe) = silent.device().await?;
    let monitors = silent.monitors(&device_is_silent(device)).await?;
    add_small_objects(&silent.pool, &monitors, 10_000).await?;
    let _all_taken = leave_no_room(None).await?;
    let a_later_one_comes = async {
        let sql = r#"UPDATE "NetworkDevice" SET "lastPollReceivedAt" = now() + interval '1 minute'
                     WHERE "_id" = $1 AND "lastPollReceivedAt" IS NOT NULL"#;
        loop {
            let update = sqlx::query(sql).bind(device).execute(&silent.pool);
            if update.await?.rows_affected() > 0 {
                return Ok::<_, EvaluationError>(());
            }
            sleep(Duration::from_millis(50)).await;
        }
    };
    let both =
        async { tokio::try_join!(silent.polls((device, probe), Utc::now()), a_later_one_comes) };
    let (poll, ()) = timeout(Duration::from_secs(40), both).await??;
    assert_eq!(poll.monitors_evaluated, 0);
    Ok(())
}

/// A monitor may watch many devices, whose polls it judges one after the other.
#[tokio::test(flavor = "multi_thread")]
async fn a_poll_waits_for_a_monitor_that_is_busy() -> TestResult {
    let silent = or_skip!(Silent::open().await?);
    let (device, probe) = silent.device().await?;
    let monitors = silent.monitors(&device_is_silent(device)).await?;
    let key = evaluation_lock_key(monitors[0]);
    let busy = silent.lock.acquire(&key, Duration::from_secs(3)).await?;
    assert!(busy.is_some());
    let began = Instant::now();
    let poll = silent.polls((device, probe), Utc::now()).await?;
    assert_eq!(poll.monitors_evaluated, MONITORS);
    assert!(began.elapsed() > Duration::from_secs(2), "it was not busy");
    silent.are_down(&monitors).await
}

#[tokio::test(flavor = "multi_thread")]
async fn monitors_of_devices_that_are_gone_are_judged_a_few_at_a_time() -> TestResult {
    let silent = or_skip!(Silent::open().await?);
    let look = || silent.looks_for_silent_devices();
    let gone = device_is_silent(Uuid::new_v4());
    silent.are_judged_by(gone, LONG, look).await
}

/// Monitors that are down when nothing logs, and their checks in the queue.
async fn queue_checks_of_logs(
    project: &Project,
    checks: usize,
    objects: i32,
) -> Result<Vec<Uuid>, TestError> {
    let mut monitors = Vec::new();
    for _ in 0..checks {
        let logs = ("logMonitor", json!({ "lastXSecondsOfLogs": 60 }));
        let none = json!({ "checkOn": "Log Count", "filterType": "Equal To", "value": 0 });
        monitors.push(project.monitor(monitor_type::LOGS, logs, none).await?);
    }
    add_small_objects(&project.pool, &monitors, objects).await?;
    // No log is on its way any more.
    let due_at = project.now - ChronoDuration::hours(1);
    let queued = project.telemetry.enqueue_all_due_monitors(due_at).await?;
    assert_eq!(queued, checks);
    Ok(monitors)
}

/// A check of telemetry holds the steps of its monitor while it asks for the logs, and once more
/// while it judges them.
#[tokio::test(flavor = "multi_thread")]
async fn checks_of_telemetry_hold_the_steps_of_a_few_monitors_at_a_time() -> TestResult {
    const CHECKS: usize = 8;
    let project = or_skip!(Project::with_tables(&["LogItemV3", "MonitorLogV4"]).await?);
    let worker = Arc::new(worker_of(Arc::new(project.telemetry.clone())).await?);
    for (objects, most) in [(500, u64::MAX), (50_000, 250)] {
        let monitors = queue_checks_of_logs(&project, CHECKS, objects).await?;
        let taken = mib_taken_by(async {
            work_off(&worker, &project.pool, TELEMETRY_EVALUATION_QUEUE, CHECKS).await?;
            Ok(())
        })
        .await?;
        for monitor in monitors {
            let status = current_status(&project.store, monitor).await?;
            assert_eq!(status, project.seeded.offline_status_id.to_string());
        }
        assert!(taken < most, "{taken} MiB");
    }
    Ok(())
}

/// One that finds no memory for the steps did not fail: it runs a moment later.
#[tokio::test]
async fn a_check_of_telemetry_that_finds_no_memory_runs_later() -> TestResult {
    let project = or_skip!(Project::with_tables(&["LogItemV3", "MonitorLogV4"]).await?);
    let worker = worker_of(Arc::new(project.telemetry.clone())).await?;
    queue_checks_of_logs(&project, 1, 50_000).await?;
    let _all_taken = leave_no_room(None).await?;
    let ran = worker.process_next_job(TELEMETRY_EVALUATION_QUEUE).await?;
    assert!(
        matches!(ran, Some(JobProcessOutcome::WaitsItsTurn { .. })),
        "{ran:?}"
    );
    Ok(())
}
