//! What a grouped metric monitor tells its series apart by.

use crate::anomalies::Project;
use crate::complete_monitoring::{single_criteria_steps, steps_of_template};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error + Send + Sync>>;

/// The labels, in order, and the title of each incident that the check of a monitor opened.
async fn opened(
    project: &Project,
    monitor: Uuid,
    at: DateTime<Utc>,
) -> Result<Vec<(Value, String)>, Box<dyn Error + Send + Sync>> {
    let judged = project.judge(monitor, at).await?;
    Ok(sqlx::query_as(
        r#"SELECT "seriesLabels", "title" FROM "Incident"
           WHERE "_id" = ANY($1) ORDER BY "seriesLabels"::text"#,
    )
    .bind(&judged.incidents_opened)
    .fetch_all(&project.pool)
    .await?)
}

/// `name` is the systemd unit, the container and the volume of an array. A monitor grouped by it
/// was not grouped at all: the highest value of all units is 1 while any of them runs, so the
/// stopped one was never told, and neither was a second one beside it.
#[tokio::test]
async fn an_attribute_called_name_tells_series_apart() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    // The metric, how its values are put together, when one is bad, and a good and a bad value.
    let is_up = ("Less Than", 1.0, [1.0, 0.0]);
    let is_in_order = ("Greater Than", 0.0, [0.0, 2.0]);
    let rules = [
        ("up.max", "Max", is_up),
        ("up.sum", "Sum", is_up),
        ("up.min", "Min", is_up),
        ("up.avg", "Avg", is_up),
        // A state of which 0 is the good one, as a witness of PowerStore has.
        ("state.min", "Min", is_in_order),
    ];
    let units = ["cron.service", "nginx.service", "ssh.service"];
    let read_at = |at: DateTime<Utc>, bad: &[&str]| {
        let mut rows = Vec::new();
        for (metric, _, (_, _, [good_value, bad_value])) in rules {
            rows.extend(units.iter().map(|unit| {
                let value = if bad.contains(unit) {
                    bad_value
                } else {
                    good_value
                };
                let gauge = json!({
                    "name": metric,
                    "metricPointType": "Gauge",
                    "value": value,
                    "attributes": { "name": unit, "time": "boot" },
                });
                project.row(service, "time", at, gauge)
            }));
        }
        rows
    };
    let later = project.now + ChronoDuration::minutes(20);
    let reading = ChronoDuration::seconds(90);
    let mut rows = read_at(project.now - reading, &["nginx.service"]);
    rows.extend(read_at(later - reading, &["nginx.service", "ssh.service"]));
    project.insert("MetricItemV3", &rows).await?;

    for (metric, aggregation, (filter_type, threshold, _)) in rules {
        for group_by in [&["name"][..], &["time", "name"]] {
            let config = json!({
                "rollingTime": "Past 5 Minutes",
                "metricViewConfig": {
                    "queryConfigs": [{
                        "metricAliasData": { "metricVariable": "a" },
                        "metricQueryData": {
                            "filterData": { "metricName": metric, "aggegationType": aggregation },
                            "groupByAttributeKeys": group_by
                        }
                    }]
                }
            });
            let is_bad = json!([{
                "checkOn": "Metric Value",
                "filterType": filter_type,
                "value": threshold,
                "metricMonitorOptions": { "metricAlias": "a", "metricAggregationType": "Any Value" }
            }]);
            let config = ("metricMonitor", config);
            let mut steps =
                single_criteria_steps("step", "bad", &project.seeded, is_bad, Some(config));
            steps["value"]["monitorStepsInstanceArray"][0]["value"]["monitorCriteria"]["value"]
                ["monitorCriteriaInstanceArray"][0]["value"]["incidents"][0]["title"] =
                json!("{{name}} is not well");
            let monitor = project
                .monitor_with_steps(monitor_type::METRICS, steps)
                .await?;
            for (at, unit) in [(project.now, "nginx.service"), (later, "ssh.service")] {
                let mut labels = json!({ "name": unit });
                if group_by.contains(&"time") {
                    labels["time"] = json!("boot");
                }
                let title = format!("{unit} is not well");
                assert_eq!(
                    opened(&project, monitor, at).await?,
                    [(labels, title)],
                    "{aggregation} of {metric} by {group_by:?}"
                );
            }
        }
    }
    Ok(())
}

/// The recommended alerts of an array say which volume, NAS server or witness it is. With one of
/// them well, the alert never came.
#[tokio::test]
async fn a_powerstore_alert_names_what_is_not_well() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let alerts: Value = serde_json::from_str(include_str!("../fixtures/powerstore_alerts.json"))?;
    for (alert, metric, [good, bad]) in [
        (
            "powerstore-volume-not-ready",
            "powerstore_volume_state",
            [1.0, 0.0],
        ),
        (
            "powerstore-nas-server-not-started",
            "powerstore_nas_server_operational_status",
            [1.0, 0.0],
        ),
        (
            "powerstore-metro-witness-not-ok",
            "powerstore_metro_witness_status",
            [0.0, 2.0],
        ),
    ] {
        let mut rows = Vec::new();
        for (name, value) in [("one", good), ("two", bad)] {
            rows.extend((0..18).map(|minutes| {
                let gauge = json!({
                    "name": metric,
                    "metricPointType": "Gauge",
                    "value": value,
                    "attributes": { "resource.storage.array.name": "array-1", "name": name },
                });
                let at = project.now - ChronoDuration::seconds(60 * minutes + 5);
                project.row(service, "time", at, gauge)
            }));
        }
        project.insert("MetricItemV3", &rows).await?;
        let steps = steps_of_template(&project.seeded, "storageArrayMonitor", &alerts[alert])?;
        let monitor = project
            .monitor_with_steps(monitor_type::STORAGE_ARRAY, steps)
            .await?;
        let opened: Vec<Value> = opened(&project, monitor, project.now)
            .await?
            .into_iter()
            .map(|(labels, _)| labels)
            .collect();
        assert_eq!(opened, [json!({ "name": "two" })], "{alert}");
    }
    Ok(())
}
