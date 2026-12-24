//! A trace monitor of a fleet, one group for each device: one that goes silent is told by its name,
//! however many others report, and an app that goes silent as a whole pages for none of them.

use crate::anomalies::Project;
use crate::complete_monitoring::single_criteria_steps;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_monitor::criteria_types::monitor_type;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

/// Where the steps of a monitor with one step have the title of its incidents.
const TITLE: &str = "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value\
                     /monitorCriteriaInstanceArray/0/value/incidents/0/title";

/// Issue #17308: at most a hundred groups are judged in one check, and the busiest ones took all
/// of the places. In a fleet of 130, no device that stopped was ever noticed.
#[tokio::test]
async fn one_silent_device_of_a_large_fleet_is_told_by_its_name(
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    let span = |kiosk: i64, at: DateTime<Utc>| {
        let attributes = json!({
            "resource.app.installation.id": format!("install-{kiosk}"),
            "resource.host.name": format!("Store {kiosk}"),
            "resource.device.model.identifier": "iPad13,4",
        });
        let span = json!({
            "endTime": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "traceId": "t", "spanId": "s", "name": "Checkout", "statusCode": 1,
            "durationUnixNano": 1_000_000, "attributes": attributes,
        });
        project.row(service, "startTime", at, span)
    };
    // Two spans of each kiosk in the window of a check, but `of_the_dead` of number 42.
    let reports = |check: DateTime<Utc>, of_the_dead: i64| -> Vec<Value> {
        let sent = (1..=130).flat_map(|kiosk| {
            let spans = if kiosk == 42 { of_the_dead } else { 2 };
            (1..=spans).map(move |minutes| (kiosk, minutes))
        });
        sent.map(|(kiosk, minutes)| span(kiosk, check - ChronoDuration::minutes(minutes)))
            .collect()
    };
    let config = json!({
        "telemetryServiceIds": [service.to_string()],
        "lastXSecondsOfSpans": 300,
        "groupByAttributes": ["resource.app.installation.id"],
    });
    let silent = json!([{ "checkOn": "Span Count", "filterType": "Less Than", "value": 1 }]);
    let config = Some(("traceMonitor", config));
    let mut steps = single_criteria_steps("step", "silent", &project.seeded, silent, config);
    *steps.pointer_mut(TITLE).ok_or("the title")? =
        json!("{{device.name}}, an {{device.model.name}}");
    let monitor = project
        .monitor_with_steps(monitor_type::TRACES, steps)
        .await?;

    // An hour ago all of them reported. Now one does not, and is the only one that is told.
    let now = project.now;
    let mut spans = reports(now - ChronoDuration::hours(1), 2);
    spans.extend(reports(now, 0));
    project.insert("SpanItemV3", &spans).await?;
    let dead = project.judge(monitor, now).await?.incidents_opened;
    let titles: Vec<String> =
        sqlx::query_scalar(r#"SELECT "title" FROM "Incident" WHERE "_id" = ANY($1)"#)
            .bind(&dead)
            .fetch_all(&project.pool)
            .await?;
    // The install, by which the devices are told apart, is what the template does not name.
    assert_eq!(titles, ["Store 42, an iPad13,4 - Install: install-42"]);
    // The number of spans is that of all devices, not of the ones that are listed.
    let log = project.log_of_check(monitor, now).await?;
    assert_eq!(log["spanCount"], 129 * 2);

    // Then the gateway of all of them is down: that is no news of any one device.
    let outage = now + ChronoDuration::minutes(10);
    let during = project.judge(monitor, outage).await?;
    assert_eq!(during.incidents_opened, Vec::<Uuid>::new());
    assert_eq!(during.incidents_resolved, Vec::<Uuid>::new());
    assert_eq!(during.status_changed_to, None);

    // With all of them back the incident resolves, though its kiosk is the least busy one.
    let back = outage + ChronoDuration::minutes(10);
    project.insert("SpanItemV3", &reports(back, 1)).await?;
    let back = project.judge(monitor, back).await?;
    assert_eq!(back.incidents_opened, Vec::<Uuid>::new());
    assert_eq!(back.incidents_resolved, dead);
    Ok(())
}
