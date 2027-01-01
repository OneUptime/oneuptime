//! Monitors with large steps. The jobs that go over the monitors of all projects judge every one
//! of them, and hold the steps of a few at a time.

use crate::complete_monitoring::{
    build_evaluator_and_store, current_status, seed_monitor, seed_probe_row, seed_project_fixture,
    single_criteria_steps, SeededProject,
};
use crate::silent_servers::look_for_silent_servers;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::InMemoryCoreStore;
use ou_jobs::PgJobQueue;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::PgMonitorEvaluator;
use ou_monitor::incoming_jobs::PgMonitorIngestQueueSink;
use ou_monitor::network_device_stale::run_stale_poll_sweep;
use ou_monitor::network_device_walk::process_network_device_poll;
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_monitor::telemetry_monitor::{CheckServerOnlineStatusExecutor, ProbeStatusMonitorEvaluator};
use ou_testkit::{forget_most_memory, most_memory_kb, or_skip, TestPgDatabase};
use ou_workers::execution::JobDeadline;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::future::Future;
use std::sync::Arc;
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
        let (evaluator, store) = build_evaluator_and_store(&pool, lock)?;
        Ok(Some(Self {
            _database: database,
            pool,
            seeded,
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
            for monitor in monitors {
                let status = current_status(&self.store, monitor).await?;
                assert_eq!(status, self.seeded.offline_status_id.to_string());
            }
            assert!(taken < most, "{taken} MiB");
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
async fn mib_taken_by(job: impl Future<Output = TestResult>) -> Result<u64, TestError> {
    forget_most_memory()?;
    let before = most_memory_kb()?;
    job.await?;
    Ok((most_memory_kb()? - before) / 1024)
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
        let report = json!({
            "networkDeviceId": device,
            "isOnline": false,
            "pingResponse": { "packetsSent": 4, "packetsReceived": 0, "packetLossPercent": 100.0,
                "isReachable": false },
        });
        let (pool, evaluator) = (&silent.pool, &silent.evaluator);
        process_network_device_poll(pool, None, evaluator, probe, report, Utc::now()).await?;
        Ok(())
    };
    let silence = device_is_silent(device);
    silent.are_judged_by(silence, MANY, poll).await
}

#[tokio::test(flavor = "multi_thread")]
async fn monitors_of_devices_that_are_gone_are_judged_a_few_at_a_time() -> TestResult {
    let silent = or_skip!(Silent::open().await?);
    let look = || silent.looks_for_silent_devices();
    let gone = device_is_silent(Uuid::new_v4());
    silent.are_judged_by(gone, LONG, look).await
}
