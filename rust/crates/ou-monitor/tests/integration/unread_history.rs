//! Anomaly conditions while the earlier weeks cannot be read, and while there are too few of them
//! (#17765): nobody knows then whether anything is unusual, and the log of the monitor says so.

use super::anomalies::{around_weeks_ago, averages_of, over_five_minutes, unusual, Project};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_monitor::criteria_types::monitor_type;
use ou_monitor::telemetry_monitor::TelemetryMonitorEvaluator;
use serde_json::{json, Value};
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

const UNREAD: &str =
    "What is normal at this hour of the week could not be read, so this was not judged.";
const STILL_LEARNED: &str = "OneUptime is still learning what is normal at this hour of the week, \
                             so this was not judged yet.";

/// What only the earlier weeks are read from. The current window is read from other tables.
const HISTORY_TABLES: [&str; 3] = [
    "LogCountBaseline",
    "SpanCountBaseline",
    "MetricBaselineHourly",
];

/// Whether the earlier weeks can be read.
async fn set_readable(project: &Project, is_readable: bool) -> TestResult {
    let renamed = |name: &str| {
        let away = format!("{name}Away");
        if is_readable {
            (away, name.to_string())
        } else {
            (name.to_string(), away)
        }
    };
    for table in HISTORY_TABLES {
        let (from, to) = renamed(table);
        let rename = format!("RENAME TABLE {from} TO {to}");
        project.clickhouse.execute(&rename).await?;
    }
    // Those of exceptions are read as far back as telemetry is kept.
    let (from, to) = renamed("maxTelemetryRetentionInDays");
    let rename = format!(r#"ALTER TABLE "GlobalConfig" RENAME COLUMN "{from}" TO "{to}""#);
    sqlx::query(sqlx::AssertSqlSafe(rename))
        .execute(&project.pool)
        .await?;
    Ok(())
}

/// A log, a span, an exception and a reading of a gauge, all of them at the same time.
fn one_of_each(project: &Project, service: Uuid, at: DateTime<Utc>, value: f64) -> [Value; 4] {
    let log = json!({ "severityText": "Information", "severityNumber": 9, "body": "." });
    let span = json!({
        "endTime": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
        "traceId": "t", "spanId": "s", "name": "GET /", "statusCode": 1,
        "durationUnixNano": 1_000_000,
    });
    let exception = json!({
        "fingerprint": "null", "exceptionType": "TypeError", "message": "it is null",
    });
    let gauge = json!({
        "name": "queue.size", "metricPointType": "Gauge", "value": value, "attributes": {},
    });
    [
        project.row(service, "time", at, log),
        project.row(service, "startTime", at, span),
        project.row(service, "time", at, exception),
        project.row(service, "time", at, gauge),
    ]
}

/// A service that sent twenty of each in five minutes, with values around 100, `weeks` weeks
/// long. In the five minutes before now it sent ten times as many, with values around 400, and
/// in those before `later` as many as usual.
async fn service_heard_for(
    project: &Project,
    weeks: i64,
    later: DateTime<Utc>,
) -> Result<Uuid, TestError> {
    let service = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt")
           VALUES ($1, 1, $2, $3, $3, $4)"#,
    )
    .bind(service)
    .bind(project.seeded.project_id)
    .bind(service.to_string())
    .bind(project.now - ChronoDuration::days(7 * weeks + 3))
    .execute(&project.pool)
    .await?;
    let mut tables: [Vec<Value>; 4] = Default::default();
    let mut send = |end: DateTime<Utc>, count: i32, value: f64| {
        for (number, at) in over_five_minutes(end, count).enumerate() {
            let value = value + (number % 5) as f64 - 2.0;
            let sent = one_of_each(project, service, at, value);
            for (rows, row) in tables.iter_mut().zip(sent) {
                rows.push(row);
            }
        }
    };
    for end in (1..=weeks).flat_map(|week| around_weeks_ago(project.now, week)) {
        send(end, 20, 100.0);
    }
    send(project.now, 200, 400.0);
    send(later, 20, 100.0);
    let names = ["LogItemV3", "SpanItemV3", "ExceptionItemV3", "MetricItemV3"];
    for (table, rows) in names.into_iter().zip(&tables) {
        project.insert(table, rows).await?;
    }
    Ok(service)
}

/// Each kind of telemetry an anomaly condition judges: the type of its monitors, their step for
/// the five minutes before a check, and what the condition is on.
fn kinds(service: Uuid) -> [(&'static str, (&'static str, Value), &'static str); 4] {
    let counted = |seconds: &str| json!({ "telemetryServiceIds": [service], seconds: 300 });
    [
        (
            monitor_type::LOGS,
            ("logMonitor", counted("lastXSecondsOfLogs")),
            "Log Count",
        ),
        (
            monitor_type::TRACES,
            ("traceMonitor", counted("lastXSecondsOfSpans")),
            "Span Count",
        ),
        (
            monitor_type::EXCEPTIONS,
            ("exceptionMonitor", counted("lastXSecondsOfExceptions")),
            "Exception Count",
        ),
        (
            monitor_type::METRICS,
            averages_of(service, "queue.size", &[]),
            "Metric Value",
        ),
    ]
}

/// What the log of the monitor says of its only condition in its check at a time.
async fn said(project: &Project, monitor: Uuid, at: DateTime<Utc>) -> Result<String, TestError> {
    let log = project.log_of_check(monitor, at).await?;
    let message = log.pointer("/evaluationSummary/criteriaResults/0/filters/0/message");
    Ok(message
        .and_then(Value::as_str)
        .ok_or("the condition is not in the log")?
        .to_string())
}

/// While the weeks before cannot be read, what an anomaly opened stays open, and so does the
/// status it set. One that begins then opens its incident as soon as they can be read again.
#[tokio::test]
async fn an_anomaly_is_neither_over_nor_begun_while_the_weeks_before_cannot_be_read() -> TestResult
{
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let later = project.now + ChronoDuration::minutes(6);
    let service = service_heard_for(&project, 2, later).await?;
    let mut monitors = Vec::new();
    for (monitor_type, step, check_on) in kinds(service) {
        let condition = unusual(check_on, "Anomalously High");
        let mut added = [Uuid::nil(); 2];
        for monitor in &mut added {
            let (step, condition) = (step.clone(), condition.clone());
            *monitor = project.monitor(monitor_type, step, condition).await?;
        }
        let [is_open, is_new] = added;
        let opened = project.incidents_opened(is_open, project.now).await?;
        assert_eq!(opened, 1, "{check_on}");
        monitors.push((check_on, is_open, is_new));
    }

    // What an earlier check read is kept for an hour, so this is a OneUptime that just started.
    let telemetry = TelemetryMonitorEvaluator::new(
        project.pool.clone(),
        project.clickhouse.clone(),
        project.telemetry.evaluator().clone(),
    );
    set_readable(&project, false).await?;
    for (check_on, is_open, is_new) in &monitors {
        for (monitor, at) in [(*is_open, later), (*is_new, project.now)] {
            let check = telemetry.evaluate_monitor(monitor, at).await?;
            assert!(check.incidents_opened.is_empty(), "{check_on}");
            assert!(check.incidents_resolved.is_empty(), "{check_on}");
            assert_eq!(check.status_changed_to, None, "{check_on}");
            assert_eq!(said(&project, monitor, at).await?, UNREAD, "{check_on}");
        }
    }

    set_readable(&project, true).await?;
    for (check_on, is_open, is_new) in monitors {
        let second = ChronoDuration::seconds(1);
        let check = telemetry.evaluate_monitor(is_open, later + second).await?;
        assert_eq!(check.incidents_resolved.len(), 1, "{check_on}");
        let check = telemetry.evaluate_monitor(is_new, project.now + second);
        assert_eq!(check.await?.incidents_opened.len(), 1, "{check_on}");
    }
    Ok(())
}

/// With one week only nothing is unusual yet, and the log says that this is why.
#[tokio::test]
async fn a_condition_that_still_learns_says_so() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let later = project.now + ChronoDuration::minutes(6);
    let service = service_heard_for(&project, 1, later).await?;
    for (monitor_type, step, check_on) in kinds(service) {
        let condition = unusual(check_on, "Anomalously High");
        let monitor = project.monitor(monitor_type, step, condition).await?;
        let opened = project.incidents_opened(monitor, project.now).await?;
        assert_eq!(opened, 0, "{check_on}");
        let message = said(&project, monitor, project.now).await?;
        assert_eq!(message, STILL_LEARNED, "{check_on}");
    }
    Ok(())
}

/// Nobody reads the log of a monitor that is quiet. Its owners are told after an hour, once, and
/// again when it starts anew.
#[tokio::test]
async fn owners_are_told_once_of_a_criteria_that_was_not_judged_for_an_hour() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let step = json!({ "telemetryServiceIds": [Uuid::new_v4()], "lastXSecondsOfLogs": 300 });
    let condition = unusual("Log Count", "Anomalous");
    let monitor = project
        .monitor(monitor_type::LOGS, ("logMonitor", step), condition)
        .await?;
    let cache = Arc::new(LocalCacheBackend::new(100));
    let evaluator = project.telemetry.evaluator().clone().with_cache(cache);
    // What the check of a minute queues for the owners, who are told of it at once. Each is made
    // by a OneUptime that just started: what one reads of the earlier weeks is kept for an hour.
    let told_at = async |minute: i64| -> Result<Vec<Value>, TestError> {
        let at = project.now + ChronoDuration::minutes(minute);
        TelemetryMonitorEvaluator::new(
            project.pool.clone(),
            project.clickhouse.clone(),
            evaluator.clone(),
        )
        .evaluate_monitor(monitor, at)
        .await?;
        let queued = sqlx::query_scalar(
            r#"DELETE FROM "ou_jobs" WHERE "payload"->>'jobName' LIKE 'Monitor:Say%'
               RETURNING "payload""#,
        );
        Ok(queued.fetch_all(&project.pool).await?)
    };
    let job = json!({
        "jobName": "Monitor:SayWhichCriteriaAreNotJudged",
        "data": { "monitorId": monitor, "criteria": ["Trigger Offline"] },
    });

    set_readable(&project, false).await?;
    for minute in [0, 20, 40, 59] {
        assert!(told_at(minute).await?.is_empty(), "minute {minute}");
    }
    assert_eq!(told_at(60).await?, std::slice::from_ref(&job));
    for minute in [61, 121, 181] {
        assert!(told_at(minute).await?.is_empty(), "minute {minute}");
    }

    set_readable(&project, true).await?;
    assert!(told_at(182).await?.is_empty());
    set_readable(&project, false).await?;
    for minute in [183, 242] {
        assert!(told_at(minute).await?.is_empty(), "minute {minute}");
    }
    assert_eq!(told_at(243).await?, [job]);
    Ok(())
}
