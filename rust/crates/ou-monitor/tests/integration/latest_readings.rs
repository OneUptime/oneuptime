//! Monitors that judge each device on what it said last, as "Device Offline" does.

use crate::anomalies::Project;
use chrono::{Duration as ChronoDuration, DurationRound as _};
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

/// What each device says of whether it is up, and at which second of one quarter of an hour.
const SAID: [(&str, &[(i64, f64)]); 5] = [
    ("always up", &[(5, 1.0), (65, 1.0)]),
    ("back at once", &[(5, 1.0), (20, 0.0), (21, 1.0)]),
    ("back later", &[(5, 0.0), (200, 1.0)]),
    ("both at once", &[(5, 1.0), (20, 0.0), (20, 1.0)]),
    ("gone at once", &[(20, 1.0), (21, 0.0)]),
];

/// A device that goes and is back within a minute is up. It was judged on the lowest reading of
/// the minute, or of the longer time that one point of a wide window stands for.
#[tokio::test]
async fn a_device_is_judged_on_what_it_said_last() -> Result<(), Box<dyn Error + Send + Sync>> {
    let Some(project) = Project::with_tables(&["MetricItemV3", "MonitorLogV4"]).await? else {
        return Ok(());
    };
    let quarter = ChronoDuration::minutes(15);
    let start = project.now.duration_trunc(quarter)? - quarter;
    let service = Uuid::new_v4();
    let of_device = |(device, said): (&str, &[(i64, f64)])| -> Vec<Value> {
        let row = |&(second, value): &(i64, f64)| {
            let reading = json!({
                "name": "iot_device_up",
                "metricPointType": "Gauge",
                "value": value,
                "attributes": { "resource.iot.fleet.name": "Plant", "device.id": device },
            });
            project.row(
                service,
                "time",
                start + ChronoDuration::seconds(second),
                reading,
            )
        };
        said.iter().map(row).collect()
    };
    let rows: Vec<Value> = SAID.into_iter().flat_map(of_device).collect();
    project.insert("MetricItemV3", &rows).await?;

    let now_down = ["both at once", "gone at once"];
    let ever_down = ["back at once", "back later", "both at once", "gone at once"];
    for (window, judges_latest, offline) in [
        ("Past 30 Minutes", true, &now_down[..]),
        ("Past 1 Day", true, &now_down),
        ("Past 30 Minutes", false, &ever_down),
    ] {
        let step = json!({
            "fleetIdentifier": "Plant",
            "judgeLatestReading": judges_latest,
            "rollingTime": window,
            "metricViewConfig": {
                "queryConfigs": [{
                    "metricAliasData": { "metricVariable": "up" },
                    "metricQueryData": {
                        "filterData": {
                            "metricName": "iot_device_up", "attributes": {}, "aggegationType": "Min",
                        },
                        "groupByAttributeKeys": ["device.id"],
                    },
                }],
                "formulaConfigs": [],
            },
        });
        let is_down = json!({
            "checkOn": "Metric Value",
            "filterType": "Less Than",
            "value": 1,
            "metricMonitorOptions": { "metricAlias": "up", "metricAggregationType": "Any Value" },
        });
        let monitor = project
            .monitor(monitor_type::IOT_DEVICE, ("iotMonitor", step), is_down)
            .await?;
        let judged = project.judge(monitor, project.now).await?;
        let devices: Vec<String> = sqlx::query_scalar(
            r#"SELECT "seriesLabels" ->> 'device.id' FROM "Incident" WHERE "_id" = ANY($1) ORDER BY 1"#,
        )
        .bind(&judged.incidents_opened)
        .fetch_all(&project.pool)
        .await?;
        assert_eq!(
            devices, offline,
            "{window}, latest reading: {judges_latest}"
        );
    }
    Ok(())
}
