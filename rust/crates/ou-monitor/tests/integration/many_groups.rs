//! Logs and Traces monitors with "Group By" over many groups: each one is judged on every check,
//! whatever the others send, and what is open for a group stays open while it fails.

use crate::anomalies::Project;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::telemetry_monitor::TelemetryMonitorEvaluator;
use serde_json::{json, Value};
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// The most groups that one check reads.
const MOST_READ: usize = 10_000;

/// A name that comes after those of all other hosts, with all that has to be quoted somewhere or
/// that stands between the labels of a series.
const LAST_HOST: &str = "~it's a\\b|c=\"d\" ü";

/// What is counted for each group, and by which monitors.
#[derive(Clone, Copy, PartialEq)]
enum Sent {
    Logs,
    Spans,
}

impl Sent {
    fn table(self) -> &'static str {
        match self {
            Self::Logs => "LogItemV3",
            Self::Spans => "SpanItemV3",
        }
    }

    /// Of a host, `count` times at one time.
    fn rows(self, project: &Project, host: &str, at: DateTime<Utc>, count: usize) -> Vec<Value> {
        // The fingerprint of a group has the two in another order than the monitor.
        let attributes = json!({ "host.name": host, "cloud.region": "north" });
        let (time, fields) = match self {
            Self::Logs => {
                let log = json!({
                    "severityText": "Error", "body": "failed", "attributes": attributes,
                });
                ("time", log)
            }
            Self::Spans => {
                let span = json!({
                    "endTime": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
                    "traceId": "t", "spanId": "s", "name": "Checkout", "statusCode": 1,
                    "durationUnixNano": 1_000_000, "attributes": attributes,
                });
                ("startTime", span)
            }
        };
        (0..count)
            .map(|_| project.row(Uuid::nil(), time, at, fields.clone()))
            .collect()
    }

    /// A monitor that opens an incident for each host with fewer than `least` in five minutes.
    async fn monitor_of_fewer_than(self, project: &Project, least: i64) -> Result<Uuid, TestError> {
        let (monitor_type, settings, window, check_on) = match self {
            Self::Logs => (
                monitor_type::LOGS,
                "logMonitor",
                "lastXSecondsOfLogs",
                "Log Count",
            ),
            Self::Spans => (
                monitor_type::TRACES,
                "traceMonitor",
                "lastXSecondsOfSpans",
                "Span Count",
            ),
        };
        let step = json!({
            (window): 300,
            "groupByAttributes": ["host.name", "cloud.region"],
        });
        let few = json!({ "checkOn": check_on, "filterType": "Less Than", "value": least });
        project.monitor(monitor_type, (settings, step), few).await
    }
}

/// Every one of `count` hosts, `each` times at one time.
fn hosts(
    project: &Project,
    sent: Sent,
    count: usize,
    at: DateTime<Utc>,
    each: usize,
) -> Vec<Value> {
    (1..=count)
        .flat_map(|number| sent.rows(project, &format!("host-{number}"), at, each))
        .collect()
}

/// How many groups the check of a monitor listed, and what its log says of others.
async fn listed_and_said(
    project: &Project,
    monitor: Uuid,
    at: DateTime<Utc>,
) -> Result<(Value, Vec<String>), TestError> {
    let log = project.log_of_check(monitor, at).await?;
    let events = log["evaluationSummary"]["events"].as_array();
    let left_out = events.into_iter().flatten();
    let left_out = left_out.filter(|event| event["type"] == "series-left-out");
    Ok((
        log["evaluationSummary"]["seriesJudged"].clone(),
        left_out
            .filter_map(|event| event["message"].as_str().map(str::to_string))
            .collect(),
    ))
}

/// Issue #17745: the 100 busiest groups were judged. The incident of a host resolved, although it
/// still failed, once 100 others had more.
#[tokio::test]
async fn an_incident_of_a_group_is_open_while_the_group_fails() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let least_busy = "host-150";
    for sent in [Sent::Logs, Sent::Spans] {
        let monitor = sent.monitor_of_fewer_than(&project, 2).await?;
        let checks = [0, 10, 20].map(|minutes| project.now + ChronoDuration::minutes(minutes));
        let [alone, among_others, at_last] = checks;
        let before = |check: DateTime<Utc>| check - ChronoDuration::minutes(1);

        let rows = sent.rows(&project, least_busy, before(alone), 1);
        project.insert(sent.table(), &rows).await?;
        let mut open = project.judge(monitor, alone).await?.incidents_opened;
        assert_eq!(open.len(), 1);

        // 148 others are busier. The 149th is not, and has an incident of its own.
        let mut rows = hosts(&project, sent, 148, before(among_others), 4);
        for host in ["host-149", least_busy] {
            rows.extend(sent.rows(&project, host, before(among_others), 1));
        }
        project.insert(sent.table(), &rows).await?;
        let others = project.judge(monitor, among_others).await?;
        assert_eq!(others.incidents_resolved, Vec::<Uuid>::new());
        assert_eq!(others.incidents_opened.len(), 1);
        open.extend(others.incidents_opened);

        let rows = hosts(&project, sent, 150, before(at_last), 4);
        project.insert(sent.table(), &rows).await?;
        let mut over = project.judge(monitor, at_last).await?;
        assert_eq!(over.incidents_opened, Vec::<Uuid>::new());
        over.incidents_resolved.sort();
        open.sort();
        assert_eq!(over.incidents_resolved, open);
        assert_eq!(
            listed_and_said(&project, monitor, at_last).await?,
            (json!(150), Vec::new())
        );
    }
    Ok(())
}

/// Of more groups than a check reads it reads those first that something is open for: their
/// incidents stay open while they fail, and resolve when they do not.
#[tokio::test]
async fn a_group_with_an_incident_is_judged_among_more_than_are_read() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    for sent in [Sent::Logs, Sent::Spans] {
        let monitor = sent.monitor_of_fewer_than(&project, 2).await?;
        let alone = project.now;
        let rows = sent.rows(&project, LAST_HOST, alone - ChronoDuration::minutes(1), 1);
        project.insert(sent.table(), &rows).await?;
        let open = project.judge(monitor, alone).await?.incidents_opened;
        assert_eq!(open.len(), 1);

        let crowded = alone + ChronoDuration::minutes(10);
        let just_before = crowded - ChronoDuration::minutes(1);
        let mut rows = hosts(&project, sent, MOST_READ + 20, just_before, 2);
        rows.extend(sent.rows(&project, LAST_HOST, just_before, 1));
        project.insert(sent.table(), &rows).await?;
        let judged = project.judge(monitor, crowded).await?;
        assert_eq!(judged.incidents_opened, Vec::<Uuid>::new());
        assert_eq!(judged.incidents_resolved, Vec::<Uuid>::new());
        let (listed, said) = listed_and_said(&project, monitor, crowded).await?;
        assert_eq!(listed, MOST_READ);
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains(" 21 of them"), "{said:?}");

        // Now it sends as much as the others, and is the last of them by its name.
        let later = crowded + ChronoDuration::minutes(1);
        project
            .insert(sent.table(), &sent.rows(&project, LAST_HOST, crowded, 1))
            .await?;
        let recovered = project.judge(monitor, later).await?;
        assert_eq!(recovered.incidents_resolved, open);
        assert_eq!(recovered.incidents_opened, Vec::<Uuid>::new());
    }
    Ok(())
}

/// The log that resolves a group is read while it is in the window of a check, or never.
#[tokio::test]
async fn a_log_resolves_its_group_among_more_than_are_read() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let link = |state: &str, host: &str, at: DateTime<Utc>| {
        let attributes = json!({ "host.name": host, "link": state });
        project.row(Uuid::nil(), "time", at, json!({ "attributes": attributes }))
    };
    let step = json!({
        "lastXSecondsOfLogs": 300,
        "attributes": { "link": "down" },
        "groupByAttributes": ["host.name"],
        "resolvedByAttributes": { "link": "up" },
    });
    let any = json!({ "checkOn": "Log Count", "filterType": "Greater Than", "value": 0 });
    let step = ("logMonitor", step);
    let monitor = project.monitor(monitor_type::LOGS, step, any).await?;
    let went_down = project.now;
    let down = link("down", LAST_HOST, went_down - ChronoDuration::minutes(1));
    project.insert("LogItemV3", &[down]).await?;
    let open = project.judge(monitor, went_down).await?.incidents_opened;
    assert_eq!(open.len(), 1);

    let came_up = went_down + ChronoDuration::minutes(10);
    let just_before = came_up - ChronoDuration::minutes(1);
    let mut up: Vec<Value> = (0..MOST_READ + 20)
        .map(|number| link("up", &format!("host-{number}"), just_before))
        .collect();
    up.push(link("up", LAST_HOST, just_before));
    project.insert("LogItemV3", &up).await?;
    let judged = project.judge(monitor, came_up).await?;
    assert_eq!(judged.incidents_resolved, open);
    assert_eq!(judged.incidents_opened, Vec::<Uuid>::new());
    Ok(())
}

/// One device went silent, of a fleet with more than one check reads. While the whole fleet does,
/// it is not read any more, and its incident stays open.
#[tokio::test]
async fn a_silent_device_is_found_in_the_largest_fleet() -> TestResult {
    let Some(mut project) = Project::open().await? else {
        return Ok(());
    };
    let sent = Sent::Spans;
    let monitor = sent.monitor_of_fewer_than(&project, 1).await?;
    let now = project.now;
    let just_before = now - ChronoDuration::minutes(1);
    let mut rows = hosts(&project, sent, MOST_READ + 20, just_before, 1);
    rows.extend(sent.rows(&project, LAST_HOST, now - ChronoDuration::days(3), 1));
    project.insert(sent.table(), &rows).await?;
    let silent = project.judge(monitor, now).await?.incidents_opened;
    assert_eq!(silent.len(), 1);
    let (_, said) = listed_and_said(&project, monitor, now).await?;
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(" 20 of them"), "{said:?}");

    // An hour later one device is left that sends. What the server knew of the fleet is read
    // again, as after ten minutes.
    let outage = now + ChronoDuration::hours(1);
    let alive = sent.rows(&project, "host-1", outage - ChronoDuration::minutes(1), 1);
    project.insert(sent.table(), &alive).await?;
    let evaluator = project.telemetry.evaluator().clone();
    let (pool, clickhouse) = (project.pool.clone(), project.clickhouse.clone());
    project.telemetry = TelemetryMonitorEvaluator::new(pool, clickhouse, evaluator);
    let during = project.judge(monitor, outage).await?;
    assert_eq!(during.incidents_resolved, Vec::<Uuid>::new());
    assert!(!during.incidents_opened.is_empty());
    let (listed, said) = listed_and_said(&project, monitor, outage).await?;
    assert_eq!(listed, MOST_READ + 1);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains(" 20 of them"), "{said:?}");
    Ok(())
}
