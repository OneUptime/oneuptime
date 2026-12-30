//! A monitor whose data OneUptime has received and not stored yet: ClickHouse answers what it is
//! asked and takes nothing in (#18654).

use crate::anomalies::Project;
use chrono::Duration as ChronoDuration;
use ou_db_ch::WalConfig;
use ou_monitor::criteria_types::monitor_type;
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use ou_workers::waiting_telemetry::Telling;
use serde_json::{json, Value};
use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, SystemTime};
use tokio::sync::watch;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// Waits until `is_so` says yes.
async fn until(what: &str, is_so: impl AsyncFn() -> Result<bool, sqlx::Error>) -> TestResult {
    for _ in 0..300 {
        if is_so().await? {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Err(format!("not within 30 seconds: {what}").into())
}

/// A host reports every minute, and ClickHouse takes nothing in since five minutes ago. A check
/// for silence reads up to then, and up to now again once all is stored: the host is not silent
/// before it stops.
#[tokio::test]
async fn a_host_is_not_silent_while_what_it_sent_waits_to_be_stored() -> TestResult {
    let Some(project) = Project::with_tables(&["MetricItemV3", "MonitorLogV4"]).await? else {
        return Ok(());
    };
    let metric = "system.cpu.load_average.1m";
    let minutes_ago = |minutes: i64| project.now - ChronoDuration::minutes(minutes);
    let load = |minutes: i64| {
        let load = json!({
            "name": metric, "metricPointType": "Gauge", "value": 1.0,
            "attributes": { "resource.host.name": "web-1" },
        });
        project.row(Uuid::nil(), "time", minutes_ago(minutes), load)
    };
    let stored: Vec<Value> = (6..15).map(load).collect();
    project.insert("MetricItemV3", &stored).await?;
    // The one part it has is too many for another. The table that holds the rows knows of parts:
    // the one they are written to hands them on.
    project
        .clickhouse
        .execute("ALTER TABLE MetricItemV3Local MODIFY SETTING max_parts_in_total = 1")
        .await?;

    let folder = tempfile::tempdir()?;
    let mut config = WalBatcherConfig::new(WalConfig::new(folder.path()));
    config.retry_max_delay = Duration::from_millis(500);
    let log = Arc::new(WalBatchWriter::open(config)?);
    for minutes in (1..=5).rev() {
        let row = format!("{}\n", load(minutes)).into_bytes();
        let batch = vec![("MetricItemV3".to_string(), row, 1)];
        log.commit_request_batches(batch).await?;
    }
    let received = SystemTime::from(minutes_ago(5));
    log.wal().received_since(received).await?;
    let (_stop, stopping) = watch::channel(false);
    let flusher = log.spawn_background_flusher(project.clickhouse.clone(), stopping);
    let refused = async || Ok(log.stats().drain_failures_total > 0);
    until("ClickHouse takes nothing in", refused).await?;
    let telling = Telling::of_log(project.pool.clone(), Arc::clone(&log), false);
    let waits = async || {
        let told = r#"SELECT count(*) > 0 FROM "ou_waiting_telemetry" WHERE "kind" = 'telemetry'"#;
        sqlx::query_scalar(told).fetch_one(&project.pool).await
    };
    until("every server knows that it waits", waits).await?;

    let step = json!({
        "hostIdentifier": "web-1",
        "rollingTime": "Past 5 Minutes",
        "metricViewConfig": { "queryConfigs": [{
            "metricAliasData": { "metricVariable": "a" },
            "metricQueryData": { "filterData": {
                "metricName": metric, "aggegationType": "Avg", "attributes": {},
            } },
        }] },
    });
    let no_data = json!({
        "checkOn": "Metric Value", "filterType": "Is Empty",
        "metricMonitorOptions": { "metricAlias": "a" },
    });
    let monitor = project
        .monitor(monitor_type::HOST, ("hostMonitor", step), no_data)
        .await?;
    assert_eq!(project.incidents_opened(monitor, project.now).await?, 0);
    assert_eq!(log.stats().flushed_records_total, 0);

    project
        .clickhouse
        .execute("ALTER TABLE MetricItemV3Local RESET SETTING max_parts_in_total")
        .await?;
    until("all is stored", async || waits().await.map(|waits| !waits)).await?;
    let next = project.now + ChronoDuration::minutes(1);
    assert_eq!(project.incidents_opened(monitor, next).await?, 0);
    let after_it_stopped = project.now + ChronoDuration::minutes(10);
    let opened = project.incidents_opened(monitor, after_it_stopped).await?;
    assert_eq!(opened, 1);
    flusher.abort();
    telling.finish().await;
    Ok(())
}
