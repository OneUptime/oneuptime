//! Monitors whose stored steps cannot be read. The jobs that go over the monitors of all projects
//! say so in the log, leave them out and judge the others: what went silent after them is told as
//! ever.

use crate::complete_monitoring::{
    build_evaluator_and_store, current_status, seed_monitor, seed_probe_row, seed_project_fixture,
    single_criteria_steps, SeededProject,
};
use crate::silent_servers::look_for_silent_servers;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::InMemoryCoreStore;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::PgMonitorEvaluator;
use ou_monitor::incoming_email_sweep::IncomingEmailOnlineStatusExecutor;
use ou_monitor::incoming_jobs::{CheckHeartbeat, CHECK_HEARTBEAT};
use ou_monitor::incoming_request::INCOMING_REQUEST;
use ou_monitor::network_device_stale::run_stale_poll_sweep;
use ou_monitor::receiving_coverage::ReceivingCoverage;
use ou_monitor::telemetry_monitor::{CheckServerOnlineStatusExecutor, ProbeStatusMonitorEvaluator};
use ou_testkit::{or_skip, TestPgDatabase};
use ou_wire::SERDE_JSON_KEY;
use ou_workers::catalog::{find_job_spec, DomainJobExecutor as _};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::queues::QueueName;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// More monitors than any of the jobs reads at a time.
const MANY: i32 = 501;

/// A project whose monitors all went silent half an hour ago.
struct Silent {
    _database: TestPgDatabase,
    pool: PgPool,
    seeded: SeededProject,
    evaluator: PgMonitorEvaluator,
    store: Arc<InMemoryCoreStore>,
}

/// How one criteria tells that a monitor of a type went silent, and what else its step says.
struct Silence {
    monitor_type: &'static str,
    filter: Value,
    step: Option<(&'static str, Value)>,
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

    /// Many monitors that cannot be read, the first ones by their ids. After them, one whose step
    /// holds a key that serde_json keeps for itself, and one as the dashboard saves it: these two
    /// are answered.
    async fn monitors(&self, silence: Silence) -> Result<[Uuid; 2], TestError> {
        let Silence {
            monitor_type,
            filter,
            step,
        } = silence;
        let steps = single_criteria_steps("step", "silent", &self.seeded, json!([filter]), step);
        // A number that no reader of JSON here has room for, as an `UPDATE` by hand can write it.
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug",
                   "monitorType", "currentMonitorStatusId", "monitorSteps", "createdAt")
               SELECT lpad(to_hex(n), 32, '0')::uuid, 1, $1, 'Unreadable', 'unreadable-' || n,
                   $2, $3,
                   jsonb_set($4, '{value,monitorStepsInstanceArray,0,value,note}', '1e400'), $5
               FROM generate_series(1, $6) AS n"#,
        )
        .bind(self.seeded.project_id)
        .bind(monitor_type)
        .bind(self.seeded.online_status_id)
        .bind(&steps)
        .bind(half_an_hour_ago())
        .bind(MANY)
        .execute(&self.pool)
        .await?;
        let mut with_the_key = steps.clone();
        with_the_key["value"]["monitorStepsInstanceArray"][0]["value"]["note"] =
            json!({ SERDE_JSON_KEY: 5 });
        Ok([
            self.monitor(monitor_type, with_the_key).await?,
            self.monitor(monitor_type, steps).await?,
        ])
    }

    async fn monitor(&self, monitor_type: &str, steps: Value) -> Result<Uuid, TestError> {
        let (pool, store, seeded) = (&self.pool, &self.store, &self.seeded);
        let id = seed_monitor(pool, store, seeded, monitor_type, steps, None, true).await?;
        sqlx::query(r#"UPDATE "Monitor" SET "createdAt" = $2 WHERE "_id" = $1"#)
            .bind(id)
            .bind(half_an_hour_ago())
            .execute(pool)
            .await?;
        Ok(id)
    }

    async fn went_offline(&self, monitors: [Uuid; 2]) -> TestResult {
        for (monitor, which) in monitors.into_iter().zip(["with the key", "ordinary"]) {
            let status = current_status(&self.store, monitor).await?;
            assert_eq!(status, self.seeded.offline_status_id.to_string(), "{which}");
        }
        Ok(())
    }

    /// Looks for devices whose polls stopped, and for those that are gone.
    async fn looks_for_silent_devices(&self) -> TestResult {
        let coverage = ReceivingCoverage::new(self.pool.clone());
        run_stale_poll_sweep(&self.pool, &self.evaluator, &coverage, None, Utc::now(), 60).await?;
        Ok(())
    }
}

fn half_an_hour_ago() -> DateTime<Utc> {
    Utc::now() - ChronoDuration::minutes(30)
}

fn device_is_silent(device: Uuid) -> Silence {
    Silence {
        monitor_type: monitor_type::NETWORK_DEVICE,
        filter: json!({ "checkOn": "SNMP Device Is Online", "filterType": "False" }),
        step: Some(("networkDeviceMonitor", json!({ "networkDeviceId": device }))),
    }
}

#[tokio::test]
async fn a_silent_heartbeat_is_told_after_monitors_that_cannot_be_read() -> TestResult {
    let silent = or_skip!(Silent::open().await?);
    let monitors = silent
        .monitors(Silence {
            monitor_type: INCOMING_REQUEST,
            filter: json!({ "checkOn": "Incoming Request",
                "filterType": "Not Recieved In Minutes", "value": 10 }),
            step: None,
        })
        .await?;
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let (pool, evaluator) = (silent.pool.clone(), silent.evaluator.clone());
    let job = CheckHeartbeat::new(pool, evaluator, cache.clone(), cache);
    let ctx = WorkerJobContext::new(
        CHECK_HEARTBEAT,
        QueueName::WorkerCritical,
        json!({}),
        JobDeadline::none(),
    );
    job.sweep(&ctx, Utc::now()).await?;
    silent.went_offline(monitors).await
}

#[tokio::test]
async fn a_silent_server_is_told_after_monitors_that_cannot_be_read() -> TestResult {
    let silent = or_skip!(Silent::open().await?);
    let monitors = silent
        .monitors(Silence {
            monitor_type: monitor_type::SERVER,
            filter: json!({ "checkOn": "Is Online", "filterType": "False" }),
            step: None,
        })
        .await?;
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let (pool, evaluator) = (silent.pool.clone(), silent.evaluator.clone());
    let job = CheckServerOnlineStatusExecutor::new(pool, evaluator, cache.clone(), cache);
    look_for_silent_servers(&job, JobDeadline::none()).await?;
    silent.went_offline(monitors).await
}

#[tokio::test]
async fn a_silent_mailbox_is_told_after_monitors_that_cannot_be_read() -> TestResult {
    let silent = or_skip!(Silent::open().await?);
    let monitors = silent
        .monitors(Silence {
            monitor_type: monitor_type::INCOMING_EMAIL,
            filter: json!({ "checkOn": "Email Received",
                "filterType": "Not Recieved In Minutes", "value": 5 }),
            step: None,
        })
        .await?;
    let spec = find_job_spec("IncomingEmailMonitor:CheckOnlineStatus", false)
        .ok_or("the catalog has the job")?;
    let ctx = WorkerJobContext::new(spec.name, spec.queue, json!({}), JobDeadline::none());
    let (pool, evaluator) = (silent.pool.clone(), silent.evaluator.clone());
    let job = IncomingEmailOnlineStatusExecutor::new(pool, evaluator);
    job.execute(spec, &ctx).await?;
    silent.went_offline(monitors).await
}

#[tokio::test]
async fn a_device_that_is_gone_is_told_after_monitors_that_cannot_be_read() -> TestResult {
    let silent = or_skip!(Silent::open().await?);
    let monitors = silent.monitors(device_is_silent(Uuid::new_v4())).await?;
    silent.looks_for_silent_devices().await?;
    silent.went_offline(monitors).await
}

#[tokio::test]
async fn a_silent_device_is_told_beside_monitors_of_it_that_cannot_be_read() -> TestResult {
    let silent = or_skip!(Silent::open().await?);
    let project = silent.seeded.project_id;
    let probe = seed_probe_row(&silent.pool, project, "Office", "connected", false).await?;
    let device = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "probeId", "name", "slug",
               "hostname", "pollingIntervalInMinutes", "lastPolledAt", "createdAt")
           VALUES ($1, 1, $2, $3, 'Edge 1', $1::text, '192.0.2.1', 5, $4, $4)"#,
    )
    .bind(device)
    .bind(project)
    .bind(probe)
    .bind(half_an_hour_ago())
    .execute(&silent.pool)
    .await?;
    let monitors = silent.monitors(device_is_silent(device)).await?;
    silent.looks_for_silent_devices().await?;
    silent.went_offline(monitors).await
}

#[tokio::test]
async fn a_probe_that_is_down_is_told_after_monitors_that_cannot_be_read() -> TestResult {
    let silent = or_skip!(Silent::open().await?);
    let project = silent.seeded.project_id;
    let probe = seed_probe_row(&silent.pool, project, "Office", "disconnected", false).await?;
    let monitors = silent
        .monitors(Silence {
            monitor_type: monitor_type::PROBE_STATUS,
            filter: json!({ "checkOn": "Disconnected Probes",
                "filterType": "Greater Than Or Equal To", "value": 1 }),
            step: Some(("probeStatusMonitor", json!({ "probeIds": [probe] }))),
        })
        .await?;
    let job = ProbeStatusMonitorEvaluator::new(silent.pool.clone(), silent.evaluator.clone());
    let none = JobDeadline::none();
    job.evaluate_due_monitors(Utc::now(), &none).await?;
    silent.went_offline(monitors).await
}
