//! A server is as long online as its agent reports, by OneUptime's clock: the agent writes the time
//! of its own server into each report, and that clock may be wrong (#17639).

use super::complete_monitoring::{
    build_evaluator_and_store, current_status, seed_monitor, seed_project_fixture,
    single_criteria_steps, SeededProject,
};
use super::points_of_monitors::points_of;
use super::silent_servers::look_for_silent_servers;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::testing::fresh_pool;
use ou_domain_core::InMemoryCoreStore;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::evaluator::PgMonitorEvaluator;
use ou_monitor::history::ClickHouseMonitorSeriesReader;
use ou_monitor::incoming_request::iso_time;
use ou_monitor::ingest_jobs::IngestJob;
use ou_monitor::monitor_keys::{KeySecrets, MonitorKeys};
use ou_monitor::telemetry_monitor::{CheckServerOnlineStatusExecutor, ServerMonitorIngestJob};
use ou_workers::execution::JobDeadline;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

/// A Server monitor that opens an incident when its server is not online, and the key that the
/// server's agent has.
async fn watched_server(
    pool: &PgPool,
    store: &Arc<InMemoryCoreStore>,
    seeded: &SeededProject,
) -> TestResult<(Uuid, String)> {
    let is_offline = json!([{ "checkOn": "Is Online", "filterType": "False" }]);
    let steps = single_criteria_steps("step", "offline", seeded, is_offline, None);
    let kind = monitor_type::SERVER;
    let monitor = seed_monitor(pool, store, seeded, kind, steps, None, true).await?;
    let key = Uuid::new_v4().to_string();
    sqlx::query(r#"UPDATE "Monitor" SET "serverMonitorSecretKey" = $2 WHERE "_id" = $1"#)
        .bind(monitor)
        .bind(&key)
        .execute(pool)
        .await?;
    Ok((monitor, key))
}

fn reports(pool: &PgPool, evaluator: &PgMonitorEvaluator) -> ServerMonitorIngestJob {
    let keys = MonitorKeys::new(pool.clone(), KeySecrets::new("server-reports", None));
    ServerMonitorIngestJob::new(evaluator.clone(), keys)
}

/// What is queued when a report arrives at `arrived`. Inside it is what the Infrastructure Agent
/// sends from a server whose clock says `clock`.
fn report(key: &str, clock: DateTime<Utc>, arrived: DateTime<Utc>) -> Value {
    let sent = json!({
        "secretKey": key,
        "basicInfrastructureMetrics": {
            "cpuMetrics": { "percentUsed": 7.5, "cores": 4 },
            "memoryMetrics": {
                "total": 1000, "free": 400, "used": 600,
                "percentUsed": 60.0, "percentFree": 40.0,
            },
            "diskMetrics": [{
                "total": 1000, "free": 900, "used": 100, "diskPath": "/",
                "percentUsed": 10.0, "percentFree": 90.0,
            }],
        },
        "requestReceivedAt": iso_time(clock),
        "onlyCheckRequestReceivedAt": false,
        "processes": [{ "pid": 1, "name": "init", "command": "/sbin/init" }],
        "hostname": "db-1",
        "agentVersion": "11.0.0",
    });
    json!({
        "secretKey": key,
        "serverMonitorResponse": { "serverMonitorResponse": sent },
        "receivedAt": arrived,
        "ingestionTimestamp": arrived,
    })
}

#[tokio::test]
async fn a_server_that_reports_is_online_whatever_its_own_clock_says() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let tables = fresh_clickhouse_tables(&["MetricItemV3"]).await?;
    let (_tables, clickhouse) = ou_testkit::or_skip!(tables);
    let seeded = seed_project_fixture(&pool).await?;
    let lock = Arc::new(LocalCacheBackend::new(100));
    let (evaluator, store) = build_evaluator_and_store(&pool, lock)?;
    let reader = ClickHouseMonitorSeriesReader::new(clickhouse.clone());
    let evaluator = evaluator.with_series_reader(Arc::new(reader));
    let job = reports(&pool, &evaluator);

    for (clock, minutes_ahead) in [("behind", -60), ("ahead", 60)] {
        let (monitor, key) = watched_server(&pool, &store, &seeded).await?;
        let arrived = Utc::now();
        let clock_says = arrived + ChronoDuration::minutes(minutes_ahead);
        let judged = job.apply(&report(&key, clock_says, arrived)).await?;
        let judged = judged.ok_or("a judged report")?;
        assert_eq!(judged.criteria_met_id, None, "{clock}");
        assert!(judged.incidents_opened.is_empty(), "{clock}");
        let status = current_status(&store, monitor).await?;
        assert_eq!(status, seeded.online_status_id.to_string(), "{clock}");

        let points = points_of(&clickhouse, monitor).await?;
        let online: Vec<f64> = points
            .iter()
            .filter(|(name, ..)| name == "oneuptime.monitor.online")
            .map(|(_, value, _)| *value)
            .collect();
        assert_eq!(online, [1.0], "{clock}");

        let received_at: String = sqlx::query_scalar(
            r#"SELECT "serverMonitorResponse"->>'requestReceivedAt' FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .fetch_one(&pool)
        .await?;
        let received_at = DateTime::parse_from_rfc3339(&received_at)?.with_timezone(&Utc);
        let late = received_at - arrived;
        assert!(late.num_minutes().abs() < 1, "{clock}: {received_at}");
    }
    Ok(())
}

#[tokio::test]
async fn a_server_that_went_down_is_noticed_although_its_clock_was_ahead() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let seeded = seed_project_fixture(&pool).await?;
    let lock = Arc::new(LocalCacheBackend::new(100));
    let (evaluator, store) = build_evaluator_and_store(&pool, lock)?;
    let cache = Arc::new(LocalCacheBackend::new(100));
    let evaluator = evaluator.with_cache(cache.clone());
    let (monitor, key) = watched_server(&pool, &store, &seeded).await?;
    let pause = |is_paused: bool| {
        sqlx::query(
            r#"UPDATE "Monitor" SET "disableActiveMonitoringBecauseOfManualIncident" = $2
               WHERE "_id" = $1"#,
        )
        .bind(monitor)
        .bind(is_paused)
        .execute(&pool)
    };

    // An incident pauses the monitor. Four minutes ago the server reported for the last time.
    pause(true).await?;
    let arrived = Utc::now() - ChronoDuration::minutes(4);
    let clock_says = arrived + ChronoDuration::hours(1);
    let last_report = report(&key, clock_says, arrived);
    let judged = reports(&pool, &evaluator)
        .apply_at(&last_report, arrived)
        .await?;
    assert_eq!(judged, None);
    pause(false).await?;

    let sweeps = Arc::new(LocalCacheBackend::new(100));
    let job = CheckServerOnlineStatusExecutor::new(pool.clone(), evaluator, cache, sweeps);
    let looked_at = look_for_silent_servers(&job, JobDeadline::none()).await?;
    assert_eq!(looked_at.records_processed, 1, "{}", looked_at.summary);
    let status = current_status(&store, monitor).await?;
    assert_eq!(status, seeded.offline_status_id.to_string());
    let incidents: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "Incident""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(incidents, 1);
    Ok(())
}
