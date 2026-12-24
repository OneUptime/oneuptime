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
pub(super) async fn opened(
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
                let mut title = format!("{unit} is not well");
                if group_by.contains(&"time") {
                    labels["time"] = json!("boot");
                    // What the template leaves out of the series' name is added to it.
                    title.push_str(" - Time: boot");
                }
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

/// Three recommended alerts ask for the platforms of their devices with "is any of". They saw no
/// device at all.
#[tokio::test]
async fn a_managed_device_that_stops_checking_in_is_missed() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let three_days = 3 * 24 * 60;
    let mut readings = Vec::new();
    for provider in ["esper", "soti"] {
        for (device, platform, minutes) in [
            ("iPad 7", "ipados", three_days),
            ("iPhone 2", "ios", 5),
            ("Scanner 3", "android", three_days),
            ("Kiosk 1", "windows", 5),
        ] {
            let attributes = json!({
                "oneuptime.managed_device.connection.id": "connection-1",
                "oneuptime.managed_device.is_host": "false",
                "oneuptime.managed_device.provider": provider,
                "oneuptime.managed_device.platform": platform,
                "oneuptime.managed_device.name": device,
            });
            let gauge = json!({
                "name": "oneuptime.managed_device.check_in.age", "metricPointType": "Gauge",
                "value": minutes, "attributes": attributes,
            });
            let at = project.now - ChronoDuration::minutes(10);
            readings.push(project.row(Uuid::nil(), "time", at, gauge));
        }
    }
    project.insert("MetricItemV3", &readings).await?;
    let alerts = include_str!("../fixtures/managed_device_alerts.json");
    let alerts: Value = serde_json::from_str(alerts)?;
    for (alert, device) in [
        ("esper-apple-device-stopped-checking-in", "iPad 7"),
        ("soti-apple-device-stopped-checking-in", "iPad 7"),
        ("soti-device-stopped-checking-in", "Scanner 3"),
    ] {
        let steps = steps_of_template(&project.seeded, "metricMonitor", &alerts[alert])?;
        let monitor = project
            .monitor_with_steps(monitor_type::METRICS, steps)
            .await?;
        let opened: Vec<Value> = opened(&project, monitor, project.now)
            .await?
            .into_iter()
            .map(|(labels, _)| labels)
            .collect();
        let quiet = json!({ "oneuptime.managed_device.name": device });
        assert_eq!(opened, [quiet], "{alert}");
    }
    Ok(())
}

/// A grouped monitor whose units are all back is up again, whatever is open of them: an incident
/// that waits for somebody to close it, or the alert that another unit is busy. Either kept the
/// monitor offline, and its status page red, for as long as it was open.
#[tokio::test]
async fn an_open_record_does_not_keep_a_grouped_monitor_offline() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let is = |filter_type: &str, value: f64| {
        json!([{
            "checkOn": "Metric Value",
            "filterType": filter_type,
            "value": value,
            "metricMonitorOptions": { "metricAlias": "a", "metricAggregationType": "Any Value" }
        }])
    };
    let steps = json!({
        "config": {
            "rollingTime": "Past 5 Minutes",
            "metricViewConfig": {
                "queryConfigs": [{
                    "metricAliasData": { "metricVariable": "a" },
                    "metricQueryData": {
                        "filterData": { "metricName": "load", "aggegationType": "Max" },
                        "groupByAttributeKeys": ["unit"]
                    }
                }]
            }
        },
        "criteria": [
            { "_type": "MonitorCriteriaInstance", "value": {
                "id": "down",
                "name": "Down",
                "filterCondition": "All",
                "filters": is("Equal To", 0.0),
                "changeMonitorStatus": true,
                "monitorStatusId": "22222222-2222-4222-8222-222222222222",
                "createIncidents": true,
                "incidents": [{
                    "id": "down",
                    "title": "{{unit}} is down",
                    "incidentSeverityId": "33333333-3333-4333-8333-333333333333",
                    "autoResolveIncident": false,
                }],
            } },
            { "_type": "MonitorCriteriaInstance", "value": {
                "id": "busy",
                "name": "Busy",
                "filterCondition": "All",
                "filters": is("Greater Than", 80.0),
                "createAlerts": true,
                "alerts": [{
                    "id": "busy",
                    "title": "{{unit}} is busy",
                    "alertSeverityId": "44444444-4444-4444-8444-444444444444",
                    "autoResolveAlert": true,
                }],
            } },
        ]
    });
    let steps = steps_of_template(&project.seeded, "metricMonitor", &steps)?;
    let online = steps["value"]["defaultMonitorStatusId"].clone();
    let service = Uuid::new_v4();
    let monitor = project
        .monitor_with_steps(monitor_type::METRICS, steps)
        .await?;
    let mut judged = Vec::new();
    for (minutes, loads) in [(0, [0.0, 50.0]), (20, [50.0, 90.0]), (40, [50.0, 50.0])] {
        let at = project.now + ChronoDuration::minutes(minutes);
        let rows = ["a", "b"].into_iter().zip(loads).map(|(unit, load)| {
            let gauge = json!({
                "name": "load",
                "metricPointType": "Gauge",
                "value": load,
                "attributes": { "unit": unit },
            });
            project.row(service, "time", at - ChronoDuration::seconds(90), gauge)
        });
        let rows: Vec<Value> = rows.collect();
        project.insert("MetricItemV3", &rows).await?;
        judged.push(project.judge(monitor, at).await?);
    }
    let [is_down, is_busy, is_well] = &judged[..] else {
        return Err("three checks".into());
    };
    assert_eq!(is_down.incidents_opened.len(), 1);
    assert_ne!(is_down.status_changed_to, None);
    assert_ne!(is_down.status_changed_to.as_deref(), online.as_str());

    // The incident of the first unit is still open, and the second one alerts.
    assert_eq!(is_busy.incidents_resolved.len(), 0);
    assert_eq!(is_busy.alerts_opened.len(), 1);
    assert_eq!(is_busy.status_changed_to.as_deref(), online.as_str());

    assert_eq!(is_well.alerts_resolved.len(), 1);
    assert_eq!(is_well.status_changed_to, None);
    Ok(())
}
