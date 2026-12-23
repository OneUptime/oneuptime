//! Grouped metric monitors whose series stop: silence of what sends them is not recovery.

use crate::anomalies::Project;
use crate::complete_monitoring::single_criteria_steps;
use chrono::Duration as ChronoDuration;
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// Where the steps of a monitor with one step have its criteria.
const CRITERIA: &str =
    "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray";

/// The state of Ceph's daemons, one series each, over the five minutes before a check.
fn slow_operations_by_daemon() -> (&'static str, Value) {
    let config = json!({
        "clusterIdentifier": "ceph-1",
        "rollingTime": "Past 5 Minutes",
        "metricViewConfig": {
            "queryConfigs": [{
                "metricAliasData": { "metricVariable": "a" },
                "metricQueryData": {
                    "filterData": {
                        "metricName": "ceph_daemon_health_metrics",
                        "aggegationType": "Max",
                        "attributes": { "type": "SLOW_OPS" }
                    },
                    "groupByAttributeKeys": ["ceph_daemon"]
                }
            }],
            "formulaConfigs": []
        }
    });
    ("cephMonitor", config)
}

fn slow_operations(filter_type: &str, options: Value) -> Value {
    let mut condition = json!({
        "checkOn": "Metric Value",
        "filterType": filter_type,
        "value": 0,
        "metricMonitorOptions": { "metricAlias": "a", "metricAggregationType": "Any Value" }
    });
    if let (Some(own), Some(more)) = (
        condition["metricMonitorOptions"].as_object_mut(),
        options.as_object(),
    ) {
        own.extend(more.clone());
    }
    condition
}

/// The templates of storage and virtualization platforms bring a monitor back when a check is 0,
/// and count one that is gone as 0. With the agent stopped every series is gone too: that used to
/// resolve all incidents and turn the monitor green, in the middle of the outage.
#[tokio::test]
async fn an_agent_that_stops_brings_no_monitor_back() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let gauge = |name: &str, own: Value, value: f64, at| {
        let mut attributes = json!({ "resource.ceph.cluster.name": "ceph-1" });
        if let (Some(all), Some(own)) = (attributes.as_object_mut(), own.as_object()) {
            all.extend(own.clone());
        }
        let gauge = json!({
            "name": name, "metricPointType": "Gauge", "value": value, "attributes": attributes,
        });
        project.row(service, "time", at, gauge)
    };
    let slow = json!([slow_operations("Greater Than", json!({}))]);
    let mut steps = single_criteria_steps(
        "step",
        "slow",
        &project.seeded,
        slow,
        Some(slow_operations_by_daemon()),
    );
    let online = steps["value"]["defaultMonitorStatusId"].clone();
    let fast = slow_operations("Equal To", json!({ "onNoDataPolicy": "Treat As Zero" }));
    steps
        .pointer_mut(CRITERIA)
        .and_then(Value::as_array_mut)
        .ok_or("the criteria of the step")?
        .push(json!({ "_type": "MonitorCriteriaInstance", "value": {
            "id": "fast",
            "name": "No slow operations",
            "filterCondition": "All",
            "filters": [fast],
            "changeMonitorStatus": true,
            "monitorStatusId": online,
        } }));
    let monitor = project
        .monitor_with_steps(monitor_type::CEPH, steps)
        .await?;

    let reading = project.now - ChronoDuration::seconds(90);
    let osd = |name: &str, slow: f64| {
        let labels = json!({ "ceph_daemon": name, "type": "SLOW_OPS" });
        gauge("ceph_daemon_health_metrics", labels, slow, reading)
    };
    project
        .insert("MetricItemV3", &[osd("osd.3", 7.0), osd("osd.4", 0.0)])
        .await?;
    let slow = project.judge(monitor, project.now).await?;
    assert_eq!(slow.incidents_opened.len(), 1);
    assert!(slow.status_changed_to.is_some());

    // Nothing arrives any more, of the daemons or of the cluster.
    let silent = project.now + ChronoDuration::minutes(15);
    let judged = project.judge(monitor, silent).await?;
    assert_eq!(judged.incidents_resolved.len(), 0);
    assert_eq!(judged.status_changed_to, None);

    // The cluster reports, and no daemon has slow operations to report.
    let back = project.now + ChronoDuration::minutes(30);
    let answers = back - ChronoDuration::seconds(90);
    project
        .insert(
            "MetricItemV3",
            &[gauge("ceph_health_status", json!({}), 0.0, answers)],
        )
        .await?;
    let judged = project.judge(monitor, back).await?;
    assert_eq!(judged.incidents_resolved.len(), 1);
    assert_eq!(judged.status_changed_to.as_deref(), online.as_str());
    Ok(())
}
