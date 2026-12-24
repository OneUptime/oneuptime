//! A Dell PowerStore with failed parts, as its exporter reported it: the recording of
//! `packages/Common/Tests/Fixtures/DellPowerStoreExporter`, taken in as what an agent sends is.
//!
//! The exporter writes some names with capitals, `powerstore_hardware_Drive_state`, and every
//! metric is stored in lower case. A monitor that asked for the name as the exporter writes it
//! read nothing, and nobody was told that a drive had failed.

use crate::anomalies::Project;
use crate::complete_monitoring::steps_of_template;
use crate::metric_groups::opened;
use chrono::{DateTime, Duration, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_ch::WalConfig;
use ou_monitor::criteria_types::monitor_type;
use ou_telemetry::auth::{
    AuthorizedIngest, BatchCount, InMemoryBudgetGate, InMemoryKeyStore, InMemoryQueueShedder,
    InMemoryRpmLimiter, TelemetryIngestionKeyPolicy, TelemetryIngestionKeyType,
    TelemetryIngestionSwitch,
};
use ou_telemetry::otlp_codec::decode_metrics_json;
use ou_telemetry::otlp_http::{InMemoryPipelineConfigProvider, OtlpIngestService};
use ou_telemetry::pipelines::InMemoryScrubRuleStore;
use ou_telemetry::service_resolution::{PgTelemetryServiceStore, TelemetryServiceResolver};
use ou_telemetry::wal_writer::{WalBatchWriter, WalBatcherConfig};
use serde_json::{json, Value};
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;

/// What the array's collector sent over several scrapes, a request in each line.
const RECORDING: &str = include_str!(
    "../../../../../packages/Common/Tests/Fixtures/DellPowerStoreExporter/v1.0.3/collector/metrics.jsonl"
);

/// The metric's name in the query of a template.
const METRIC_NAME: &str =
    "/config/metricViewConfig/queryConfigs/0/metricQueryData/filterData/metricName";

/// Puts `change` on every time in a request.
fn change_times(value: &mut Value, change: &mut impl FnMut(i64) -> i64) {
    match value {
        Value::Array(items) => items.iter_mut().for_each(|item| change_times(item, change)),
        Value::Object(fields) => {
            for (name, field) in fields {
                let time = field.as_str().filter(|_| name.ends_with("imeUnixNano"));
                match time.and_then(|time| time.parse().ok()) {
                    Some(time) => *field = json!(change(time).to_string()),
                    None => change_times(field, change),
                }
            }
        }
        _ => {}
    }
}

/// The recording as if its last scrape had been made at `end`.
fn recorded_until(end: DateTime<Utc>) -> Result<Vec<Value>, TestError> {
    let requests: Result<Vec<Value>, _> = RECORDING.lines().map(serde_json::from_str).collect();
    let mut requests = requests?;
    let mut last = 0;
    for request in &mut requests {
        change_times(request, &mut |time| {
            last = last.max(time);
            time
        });
    }
    let later = end.timestamp_nanos_opt().unwrap_or_default() - last;
    for request in &mut requests {
        change_times(request, &mut |time| time + later);
    }
    Ok(requests)
}

/// Takes the requests in with a key of the project, as far as ClickHouse.
async fn take_in(project: &Project, requests: &[Value]) -> Result<(), TestError> {
    let wal = tempfile::tempdir()?;
    let writer = WalBatchWriter::open(WalBatcherConfig::new(WalConfig::new(wal.path())))?;
    let writer = Arc::new(writer);
    let service = OtlpIngestService {
        switch: Arc::new(TelemetryIngestionSwitch::new(false)),
        key_lookup: Arc::new(InMemoryKeyStore::default()),
        rpm_limiter: Arc::new(InMemoryRpmLimiter::default()),
        shedder: Arc::new(InMemoryQueueShedder::new()),
        budget_gate: Arc::new(InMemoryBudgetGate::default()),
        scrub_store: Arc::new(InMemoryScrubRuleStore::default()),
        pipeline_config: Arc::new(InMemoryPipelineConfigProvider::default()),
        wal_writer: Arc::clone(&writer),
        encryption_secret: "powerstore-recording-secret".to_string(),
        max_wire_bytes: 50 * 1024 * 1024,
        max_decompressed_bytes: 64 * 1024 * 1024,
        service_resolver: Arc::new(TelemetryServiceResolver::new(
            Arc::new(PgTelemetryServiceStore::new(project.pool.clone())),
            Arc::new(LocalCacheBackend::new(4096)),
        )),
    };
    let auth = AuthorizedIngest {
        policy: TelemetryIngestionKeyPolicy {
            ingestion_key_id: Uuid::new_v4().to_string(),
            project_id: project.seeded.project_id.to_string(),
            key_type: TelemetryIngestionKeyType::Server,
            pinned_service_name: None,
            is_enabled: true,
            expires_at: None,
            allowed_origins: Vec::new(),
            requests_per_minute_limit: None,
        },
        resolved_client_origin: None,
        counted: BatchCount::default(),
    };
    for request in requests {
        let request = decode_metrics_json(request.to_string().as_bytes())?;
        service.ingest_typed_metrics(&auth, &request, None).await?;
    }
    writer.flush_and_drain(&project.clickhouse).await?;
    Ok(())
}

#[tokio::test]
async fn the_recommended_alerts_name_the_failed_parts_of_a_powerstore() -> Result<(), TestError> {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    // The collector asks for the hardware every five minutes, and an alert judges ten.
    for minutes in [12, 6, 0] {
        let end = project.now - Duration::minutes(minutes) - Duration::seconds(5);
        take_in(&project, &recorded_until(end)?).await?;
    }
    let alerts: Value = serde_json::from_str(include_str!("../fixtures/powerstore_alerts.json"))?;
    for (alert, as_exported, failed) in [
        (
            "powerstore-drive-unhealthy",
            "powerstore_hardware_Drive_state",
            "Drive_0_0_7",
        ),
        (
            "powerstore-power-supply-unhealthy",
            "powerstore_hardware_Power_Supply_state",
            "BaseEnclosure-NodeB-PowerSupply",
        ),
        (
            "powerstore-fan-unhealthy",
            "powerstore_hardware_Fan_state",
            "BaseEnclosure-NodeB-Fan1",
        ),
    ] {
        let mut template = alerts[alert].clone();
        template["config"]["arrayIdentifier"] = json!("ps-prod-01");
        let as_recommended = template.pointer(METRIC_NAME).and_then(Value::as_str);
        let as_recommended = as_recommended.unwrap_or_default().to_string();
        assert_eq!(as_recommended, as_exported.to_lowercase());
        // A monitor that was made earlier has the exporter's name.
        for metric in [as_recommended.as_str(), as_exported] {
            if let Some(name) = template.pointer_mut(METRIC_NAME) {
                *name = json!(metric);
            }
            let steps = steps_of_template(&project.seeded, "storageArrayMonitor", &template)?;
            let monitor = project
                .monitor_with_steps(monitor_type::STORAGE_ARRAY, steps)
                .await?;
            let opened = opened(&project, monitor, project.now).await?;
            let labels: Vec<&Value> = opened.iter().map(|(labels, _)| labels).collect();
            assert_eq!(labels, [&json!({ "name": failed })], "{metric}");
        }
    }
    Ok(())
}
