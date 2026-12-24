//! The part of its resource that a monitor is narrowed to: a host, a project, a volume. Each
//! metric is read by the label that it names that part with, or nothing is found and nobody told.

use crate::anomalies::Project;
use chrono::Duration as ChronoDuration;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::infra_scoping::resolve_infra_scope;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use std::error::Error;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// Settings of monitors, and the filters by which the Dashboard takes each to read its metric.
/// `RustMonitorReadsGuard.test.ts` writes them down.
const CHARTED: &str = include_str!("../fixtures/monitor_reads.json");

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Charted {
    monitor_type: String,
    settings: Value,
    metric_name: Option<String>,
    reads: Map<String, Value>,
}

/// A monitor of OpenStack or of a storage array asked for labels that were guessed from its
/// metric's name, and most of them were wrong (#17967).
#[tokio::test]
async fn a_monitor_reads_its_metric_as_the_dashboard_charts_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let cases: Vec<Charted> = serde_json::from_str(CHARTED)?;
    assert!(cases.len() > 100, "{} cases", cases.len());
    for case in cases {
        let (kind, metric) = (case.monitor_type.as_str(), case.metric_name.as_deref());
        let settings = case.settings.as_object();
        let scope = resolve_infra_scope(&pool, Uuid::new_v4(), kind, settings, metric).await;
        let of = format!("{kind}: {metric:?}: {}", case.settings);
        assert_eq!(scope.applied_attributes, case.reads, "{of}");
        assert_eq!(scope.sql_clauses.len(), case.reads.len(), "{of}");
    }
    Ok(())
}

/// A monitor that watches one part reads that part alone. The parts together are well below its
/// threshold.
#[tokio::test]
async fn a_monitor_that_watches_one_part_opens_an_incident_for_it() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let cloud = |filters: Value| json!({ "cloudIdentifier": "cloud", "resourceFilters": filters });
    let array = |system: &str, filters: Value| {
        json!({
            "arrayIdentifier": "array", "storageSystem": system, "resourceFilters": filters,
        })
    };
    let (openstack, storage) = (monitor_type::OPENSTACK, monitor_type::STORAGE_ARRAY);
    // (the monitor, its settings, its metric, the labels its part has there, and another part's)
    for (kind, settings, metric, watched, other) in [
        (
            openstack,
            cloud(json!({
                "hypervisorName": "compute-1", "serviceName": "nova-compute",
                "availabilityZone": "az-1",
            })),
            "openstack_nova_agent_state",
            json!({ "hostname": "compute-1", "service": "nova-compute", "zone": "az-1" }),
            json!({ "hostname": "compute-2", "service": "nova-compute", "zone": "az-1" }),
        ),
        (
            openstack,
            cloud(json!({ "projectId": "shop" })),
            "openstack_cinder_volume_gb",
            json!({ "tenant_id": "shop" }),
            json!({ "tenant_id": "lab" }),
        ),
        (
            openstack,
            cloud(json!({ "projectId": "shop" })),
            "openstack.instance.cpu.utilization",
            json!({ "openstack.project.id": "shop" }),
            json!({ "openstack.project.id": "lab" }),
        ),
        (
            storage,
            array("netapp.ontap", json!({ "volumeName": "db" })),
            "netapp_volume_size_used_percent",
            json!({ "volume": "db" }),
            json!({ "volume": "logs" }),
        ),
        (
            storage,
            array("dell.powermax", json!({ "componentName": "FA-1D" })),
            "powermax_director_busy_percent",
            json!({ "component": "FA-1D" }),
            json!({ "component": "FA-2D" }),
        ),
        // Both filters are on the name, which is the volume's there.
        (
            storage,
            array(
                "purestorage.flasharray",
                json!({ "volumeName": "shop::db", "podName": "shop" }),
            ),
            "purefa_volume_performance_latency_usec",
            json!({ "name": "shop::db" }),
            json!({ "name": "shop::logs" }),
        ),
    ] {
        let (key, resource) = match kind {
            monitor_type::OPENSTACK => ("openstackMonitor", "resource.openstack.cloud.name"),
            _ => ("storageArrayMonitor", "resource.storage.array.name"),
        };
        let name = settings["cloudIdentifier"].as_str().unwrap_or("array");
        let of_resource = |labels: &Value| {
            let mut attributes = labels.clone();
            attributes[resource] = json!(name);
            attributes
        };
        let point = |labels: &Value, value: i64| {
            let point = json!({
                "name": metric, "metricPointType": "Gauge", "value": value,
                "attributes": of_resource(labels),
            });
            let at = project.now - ChronoDuration::seconds(90);
            project.row(Uuid::nil(), "time", at, point)
        };
        let points = [point(&watched, 95), point(&other, 10)];
        project.insert("MetricItemV3", &points).await?;

        let mut step = settings;
        step["rollingTime"] = json!("Past 5 Minutes");
        step["metricViewConfig"] = json!({ "queryConfigs": [{
            "metricAliasData": { "metricVariable": "a" },
            "metricQueryData": { "filterData": { "metricName": metric, "aggegationType": "Avg" } },
        }] });
        let above = json!({
            "checkOn": "Metric Value", "filterType": "Greater Than", "value": 90,
            "metricMonitorOptions": { "metricAlias": "a" },
        });
        let monitor = project.monitor(kind, (key, step), above).await?;
        assert_eq!(
            project.incidents_opened(monitor, project.now).await?,
            1,
            "{metric}"
        );
        let check = project.log_of_check(monitor, project.now).await?;
        let read = check.pointer("/metricResult/0/data/0/value");
        let read = read.and_then(Value::as_f64);
        assert_eq!(read, Some(95.0), "{metric}: {check}");
    }
    Ok(())
}
