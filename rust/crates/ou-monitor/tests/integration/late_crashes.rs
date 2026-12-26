//! A mobile app sends its crash when it is opened again, with the time it crashed at. An
//! Exceptions monitor counts the crash when it arrives, and what it opens says when it happened.

use crate::anomalies::{around_weeks_ago, over_five_minutes, unusual, Project};
use crate::complete_monitoring::single_criteria_steps;
use chrono::{DateTime, Duration as ChronoDuration, SecondsFormat, Utc};
use ou_monitor::criteria_types::monitor_type;
use ou_telemetry::otlp_codec::{
    decode_logs_json, decode_traces_json, log_record_to_row, span_to_row, ExceptionItemV3,
    RowMaterializeContext, ScalarEntityKeys,
};
use ou_telemetry::{
    extract_exception_from_log, extract_exceptions_from_span,
    save_or_update_telemetry_exceptions_batch, TelemetryExceptionPayload,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::error::Error;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error + Send + Sync>>;

const COUNT: &str = "Exception Count";
const NEW: &str = "New Exceptions";
const BACK: &str = "Regressed Exceptions";

const ANR: &str = "device.anr";

fn is_above(check_on: &str, value: i64) -> Value {
    json!({ "checkOn": check_on, "filterType": "Greater Than", "value": value })
}

/// The step of the App Crashes recommendation.
fn app_crashes(app: Uuid, seconds: i64) -> (&'static str, Value) {
    let config = json!({
        "telemetryServiceIds": [app], "lastXSecondsOfExceptions": seconds,
        "unhandledOnly": true, "excludedExceptionTypes": ["ANR", "Hang"],
    });
    ("exceptionMonitor", config)
}

/// What an exception is found in: a log record, as OpenTelemetry's SDKs report a crash, or a span,
/// as what Sentry's SDKs report is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FoundIn {
    Log,
    Span,
}

const EITHER: [FoundIn; 2] = [FoundIn::Log, FoundIn::Span];

/// An exception as it is sent: `event` is what a mobile app calls its crash, and "" for the
/// exception of a server.
#[derive(Debug, Clone, Copy)]
struct Report<'a> {
    found_in: FoundIn,
    event: &'a str,
    message: &'a str,
    happened: DateTime<Utc>,
    arrived: DateTime<Utc>,
}

fn text(key: &str, value: &str) -> Value {
    json!({"key": key, "value": {"stringValue": value}})
}

/// The exception of a log record as it is stored.
fn of_a_log(report: Report<'_>, context: &RowMaterializeContext) -> TestResult<ExceptionItemV3> {
    let happened = report.happened.timestamp_nanos_opt().unwrap_or_default();
    let sent = json!({"resourceLogs": [{
        "resource": {"attributes": [
            text("service.name", "pos-terminal"),
            text("app.installation.id", "an install that sent no span"),
        ]},
        "scopeLogs": [{"logRecords": [{
            "timeUnixNano": happened.to_string(),
            "severityNumber": 17,
            "eventName": report.event,
            "attributes": [
                text("session.id", "a session that sent no span"),
                text("exception.type", "IllegalStateException"),
                text("exception.message", report.message),
                text("exception.escaped", "true"),
            ],
        }]}],
    }]});
    let sent = decode_logs_json(sent.to_string().as_bytes())?;
    let resource = sent.resource_logs.first().ok_or("no resource")?;
    let scope = resource.scope_logs.first().ok_or("no scope")?;
    let record = scope.log_records.first().ok_or("no record")?;
    let of_resource = resource.resource.as_ref();
    let log = log_record_to_row(record, of_resource, scope.scope.as_ref(), context);
    let (exception, _) = extract_exception_from_log(&log, &log, "key", report.arrived, 15)
        .ok_or("the record has no exception")?;
    Ok(exception)
}

/// The exception of a span as it is stored.
fn of_a_span(report: Report<'_>, context: &RowMaterializeContext) -> TestResult<ExceptionItemV3> {
    let happened = report.happened.timestamp_nanos_opt().unwrap_or_default();
    let mut exception = vec![
        text("exception.type", "IllegalStateException"),
        text("exception.message", report.message),
    ];
    if !report.event.is_empty() {
        exception.push(text("event.name", report.event));
    }
    // Sentry's SDK for Android does not say of an ANR whether it was handled.
    if report.event != ANR {
        exception.push(json!({"key": "exception.escaped", "value": {"boolValue": true}}));
    }
    let sent = json!({"resourceSpans": [{
        "resource": {"attributes": [
            text("service.name", "pos-terminal"),
            text("app.installation.id", "an install that sent no span"),
        ]},
        "scopeSpans": [{"spans": [{
            "traceId": "5b8efff798038103d269b633813fc60c",
            "spanId": "eee19b7ec3c1b174",
            "name": "CheckoutActivity",
            "startTimeUnixNano": happened.to_string(),
            "endTimeUnixNano": happened.to_string(),
            "attributes": [text("session.id", "a session that sent no span")],
            "events": [{
                "timeUnixNano": happened.to_string(),
                "name": "exception",
                "attributes": exception,
            }],
            "status": {"code": 2},
        }]}],
    }]});
    let sent = decode_traces_json(sent.to_string().as_bytes())?;
    let resource = sent.resource_spans.first().ok_or("no resource")?;
    let scope = resource.scope_spans.first().ok_or("no scope")?;
    let span = scope.spans.first().ok_or("no span")?;
    let of_resource = resource.resource.as_ref();
    let span = span_to_row(span, of_resource, scope.scope.as_ref(), context);
    let mut exceptions = extract_exceptions_from_span(&span, None, "key", report.arrived, 15);
    let exception = exceptions.pop().ok_or("the span has no exception")?;
    Ok(exception)
}

/// Stores a report as it is stored when it arrives. Says the fingerprint of its exception.
async fn arrives(project: &Project, app: Uuid, report: Report<'_>) -> TestResult<String> {
    let context = RowMaterializeContext {
        project_id: project.seeded.project_id.to_string(),
        primary_entity_id: app.to_string(),
        primary_entity_type: "RumApplication".to_string(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        resource_stamps: BTreeMap::new(),
        retention_days: 15,
        now: report.arrived,
    };
    let exception = match report.found_in {
        FoundIn::Log => of_a_log(report, &context)?,
        FoundIn::Span => of_a_span(report, &context)?,
    };
    let row = serde_json::to_value(&exception)?;
    project.insert("ExceptionItemV3", &[row]).await?;
    let payload = TelemetryExceptionPayload::from_exception_item(&exception);
    save_or_update_telemetry_exceptions_batch(&project.pool, &[payload], report.arrived).await?;
    // The clock of the database is that of now, and not of a report that came before.
    sqlx::query(
        r#"UPDATE "TelemetryException"
           SET "createdAt" = LEAST("createdAt", $3), "regressedAt" = LEAST("regressedAt", $3)
           WHERE "primaryEntityId" = $1 AND "fingerprint" = $2"#,
    )
    .bind(app)
    .bind(&exception.fingerprint)
    .bind(report.arrived)
    .execute(&project.pool)
    .await?;
    Ok(exception.fingerprint)
}

/// The report of a crash was kept at the time of the crash, where no check looks again: when an
/// app crashed and was opened two hours later, its monitor said nothing.
#[tokio::test]
async fn a_crash_alerts_when_the_app_is_opened_again() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let app = Uuid::new_v4();
    let arrived = project.now - ChronoDuration::seconds(30);
    let happened = arrived - ChronoDuration::hours(2);
    let an_hour_ago = project.now - ChronoDuration::hours(1);
    // What happened in between, and counted then, is not what the incident is about.
    let of_another = Report {
        found_in: FoundIn::Log,
        event: "app.crash",
        message: "there is no paper",
        happened: an_hour_ago,
        arrived: an_hour_ago,
    };
    arrives(&project, app, of_another).await?;
    let crash = Report {
        found_in: FoundIn::Log,
        event: "app.crash",
        message: "the printer is not connected",
        happened,
        arrived,
    };
    let crash = arrives(&project, app, crash).await?;
    let kind = monitor_type::EXCEPTIONS;
    let monitor = project.monitor(kind, app_crashes(app, 300), is_above(COUNT, 0));
    let monitor = monitor.await?;

    let opened = project.judge(monitor, project.now).await?;
    assert_eq!(opened.incidents_opened.len(), 1);
    let root_cause = opened.root_cause.unwrap_or_default();
    let when = format!(
        "A mobile app reported a crash, ANR or hang in this time that happened before it, at {} \
         UTC.",
        happened.format("%Y-%m-%d %H:%M:%S")
    );
    for said in ["Exception Count was 1, above the 0 threshold.", &when] {
        assert!(root_cause.contains(said), "{said} in {root_cause}");
    }
    let kept: Value =
        sqlx::query_scalar(r#"SELECT "telemetryQuery" FROM "Incident" WHERE "_id" = ANY($1)"#)
            .bind(&opened.incidents_opened)
            .fetch_one(&project.pool)
            .await?;
    let shown = &kept["telemetryQuery"];
    assert_eq!(
        shown["fingerprint"],
        json!({ "_type": "Includes", "value": [crash] })
    );
    let since = happened.to_rfc3339_opts(SecondsFormat::Millis, true);
    assert_eq!(shown["time"]["startValue"], json!(since));

    for (seconds, resolved) in [(240, 0), (300, 1)] {
        let next = project.now + ChronoDuration::seconds(seconds);
        let next = project.judge(monitor, next).await?;
        assert_eq!(next.incidents_opened.len(), 0, "{seconds} seconds later");
        assert_eq!(
            next.incidents_resolved.len(),
            resolved,
            "{seconds} seconds later"
        );
    }
    Ok(())
}

/// What a report that came a minute ago is to the check of now.
#[tokio::test]
async fn a_report_counts_once_and_only_within_a_day() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let (minute, hour, day) = (60, 3_600, 86_400);
    // (what is reported, how long before, whether it counts)
    let cases = [
        ("app.crash", 2, true),
        ("device.crash", 2 * hour, true),
        ("metrickit.diagnostic.crash", day - minute, true),
        ("app.crash", day + minute, false),
        // PostgreSQL dates a report that is older than a month at its arrival.
        ("app.crash", 45 * day, false),
        // The clock of the device is ahead.
        ("app.crash", -hour, true),
        // What a server sends late counted at its time.
        ("", 2, true),
        ("", 2 * hour, false),
    ];
    let cases = EITHER.into_iter().flat_map(|found_in| {
        let of_it = cases.into_iter();
        of_it.map(move |(event, before, counts)| (found_in, event, before, counts))
    });
    let shares = [
        "Sessions With Exceptions (in %)",
        "Installs With Exceptions (in %)",
    ];
    let asked: Vec<Value> = [COUNT, NEW]
        .iter()
        .chain(&shares)
        .map(|check_on| is_above(check_on, 0))
        .collect();
    for (found_in, event, before, counts) in cases {
        let app = Uuid::new_v4();
        let at = project.now - ChronoDuration::minutes(2);
        let spans: Vec<Value> = (0..4)
            .map(|number| {
                let span = json!({
                    "endTime": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
                    "traceId": "t", "spanId": "s", "name": "AppStart",
                    "sessionId": number.to_string(),
                    "attributes": { "resource.app.installation.id": number.to_string() },
                });
                project.row(app, "startTime", at, span)
            })
            .collect();
        project.insert("SpanItemV3", &spans).await?;
        let arrived = project.now - ChronoDuration::minutes(1);
        let report = Report {
            found_in,
            event,
            message: "the printer is not connected",
            happened: arrived - ChronoDuration::seconds(before),
            arrived,
        };
        arrives(&project, app, report).await?;

        let config = Some(app_crashes(app, 300));
        let steps = single_criteria_steps("step", "any", &project.seeded, json!(asked), config);
        let monitor = project.monitor_with_steps(monitor_type::EXCEPTIONS, steps);
        let monitor = monitor.await?;
        project.judge(monitor, project.now).await?;
        let log = project.log_of_check(monitor, project.now).await?;
        let read = [
            "exceptionCount",
            "newExceptionCount",
            "sessionsWithExceptionsPercent",
            "installsWithExceptionsPercent",
        ];
        let expected = if counts {
            [1.0, 1.0, 25.0, 25.0]
        } else {
            [0.0; 4]
        };
        assert_eq!(
            read.map(|name| log[name].as_f64()),
            expected.map(Some),
            "{event:?} in a {found_in:?} from {before} seconds before"
        );
        let is_late = counts && before >= 5 * minute;
        assert_eq!(log.get("firstLateExceptionAt").is_some(), is_late);
    }
    Ok(())
}

/// The windows of a check every minute meet: a crash of the last seconds of one arrives in the
/// next. It counts there, and is new there, and in the first one it is neither.
#[tokio::test]
async fn a_crash_that_arrives_after_its_window_counts_in_the_next_one_alone() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    for found_in in EITHER {
        let app = Uuid::new_v4();
        let report = Report {
            found_in,
            event: "device.crash",
            message: "the printer is not connected",
            happened: project.now - ChronoDuration::seconds(2),
            arrived: project.now + ChronoDuration::seconds(2),
        };
        arrives(&project, app, report).await?;
        let asked = json!([is_above(COUNT, 0), is_above(NEW, 0)]);
        let config = Some(app_crashes(app, 60));
        let steps = single_criteria_steps("step", "any", &project.seeded, asked, config);
        let monitor = project.monitor_with_steps(monitor_type::EXCEPTIONS, steps);
        let monitor = monitor.await?;
        for (number, times) in [(0, 0), (1, 1), (2, 0)] {
            let at = project.now + ChronoDuration::minutes(number);
            project.judge(monitor, at).await?;
            let log = project.log_of_check(monitor, at).await?;
            let read = (&log["exceptionCount"], &log["newExceptionCount"]);
            let expected = (&json!(times), &json!(times));
            assert_eq!(read, expected, "check {number} of a {found_in:?}");
        }
    }
    Ok(())
}

/// An exception that was resolved three days ago is back when a report of it comes, but a report
/// that is more than a day old opens nothing.
#[tokio::test]
async fn a_resolved_crash_is_back_only_for_a_report_that_counts() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let resolved = project.now - ChronoDuration::days(3);
    let cases = [
        ("app.crash", 2, 1),
        ("app.crash", 30, 0),
        ("app.crash", 45 * 24, 0),
        // What a server sends late is told as before.
        ("", 30, 1),
    ];
    let cases = EITHER.into_iter().flat_map(|found_in| {
        let of_it = cases.into_iter();
        of_it.map(move |(event, hours, back)| (found_in, event, hours, back))
    });
    for (found_in, event, hours, back) in cases {
        let app = Uuid::new_v4();
        let ten_days_ago = project.now - ChronoDuration::days(10);
        let arrived = project.now - ChronoDuration::minutes(1);
        let first = Report {
            found_in,
            event,
            message: "the printer is not connected",
            happened: ten_days_ago,
            arrived: ten_days_ago,
        };
        arrives(&project, app, first).await?;
        sqlx::query(
            r#"UPDATE "TelemetryException" SET "isResolved" = true, "markedAsResolvedAt" = $2
               WHERE "primaryEntityId" = $1"#,
        )
        .bind(app)
        .bind(resolved)
        .execute(&project.pool)
        .await?;
        let again = Report {
            happened: arrived - ChronoDuration::hours(hours),
            arrived,
            ..first
        };
        arrives(&project, app, again).await?;
        let config = app_crashes(app, 300);
        let monitor = project.monitor(monitor_type::EXCEPTIONS, config, is_above(BACK, 0));
        let opened = project
            .incidents_opened(monitor.await?, project.now)
            .await?;
        assert_eq!(
            opened, back,
            "{event:?} in a {found_in:?} from {hours} hours before"
        );
    }
    Ok(())
}

/// The same is so of an ANR that does not say whether it was handled, for a monitor that counts
/// what was handled too: one that is too old to count is neither new nor back.
#[tokio::test]
async fn an_anr_is_new_or_back_only_when_it_counts() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let arrived = project.now - ChronoDuration::minutes(1);
    for (check_on, hours, told) in [(NEW, 2, 1), (NEW, 45 * 24, 0), (BACK, 2, 1), (BACK, 30, 0)] {
        let app = Uuid::new_v4();
        let anr = |happened: DateTime<Utc>, arrived: DateTime<Utc>| Report {
            found_in: FoundIn::Span,
            event: ANR,
            message: "the app did not answer",
            happened,
            arrived,
        };
        if check_on == BACK {
            let ten_days_ago = project.now - ChronoDuration::days(10);
            arrives(&project, app, anr(ten_days_ago, ten_days_ago)).await?;
            sqlx::query(
                r#"UPDATE "TelemetryException" SET "isResolved" = true, "markedAsResolvedAt" = $2
                   WHERE "primaryEntityId" = $1"#,
            )
            .bind(app)
            .bind(project.now - ChronoDuration::days(3))
            .execute(&project.pool)
            .await?;
        }
        let happened = arrived - ChronoDuration::hours(hours);
        arrives(&project, app, anr(happened, arrived)).await?;
        let every_exception = json!({
            "telemetryServiceIds": [app], "lastXSecondsOfExceptions": 300,
        });
        let config = ("exceptionMonitor", every_exception);
        let monitor = project.monitor(monitor_type::EXCEPTIONS, config, is_above(check_on, 0));
        let opened = project
            .incidents_opened(monitor.await?, project.now)
            .await?;
        assert_eq!(opened, told, "{check_on} of one from {hours} hours before");
    }
    Ok(())
}

/// The incident names the crash that counts, and not one that is new to PostgreSQL only because
/// it is too old to be dated.
#[tokio::test]
async fn an_incident_names_the_crash_that_arrived_late() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    for found_in in EITHER {
        let app = Uuid::new_v4();
        let arrived = project.now - ChronoDuration::minutes(1);
        for (message, hours) in [
            ("the printer is not connected", 2),
            ("there is no paper", 45 * 24),
        ] {
            let report = Report {
                found_in,
                event: "app.crash",
                message,
                happened: arrived - ChronoDuration::hours(hours),
                arrived,
            };
            arrives(&project, app, report).await?;
        }
        let asked = json!([is_above(NEW, 0)]);
        let config = Some(app_crashes(app, 300));
        let mut steps = single_criteria_steps("step", "new", &project.seeded, asked, config);
        let criteria = "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value\
                        /monitorCriteriaInstanceArray/0/value/incidents/0/title";
        let title = steps.pointer_mut(criteria).ok_or("no title")?;
        *title = json!("Crashed: {{#each exceptions}}{{message}}.{{/each}}");
        let monitor = project.monitor_with_steps(monitor_type::EXCEPTIONS, steps);
        let opened = project.judge(monitor.await?, project.now).await?;
        let title: String =
            sqlx::query_scalar(r#"SELECT "title" FROM "Incident" WHERE "_id" = ANY($1)"#)
                .bind(&opened.incidents_opened)
                .fetch_one(&project.pool)
                .await?;
        assert_eq!(
            title, "Crashed: the printer is not connected.",
            "{found_in:?}"
        );
    }
    Ok(())
}

/// What is usual is counted the same way: the crashes of the day before and of the same hours of
/// the weeks before, when they arrived.
#[tokio::test]
async fn late_crashes_are_compared_with_those_that_arrived_before() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    for found_in in EITHER {
        let app = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug", "createdAt")
               VALUES ($1, 1, $2, $3, $3, $4)"#,
        )
        .bind(app)
        .bind(project.seeded.project_id)
        .bind(format!("pos-terminal-{found_in:?}"))
        .bind(project.now - ChronoDuration::days(30))
        .execute(&project.pool)
        .await?;
        let crash = |arrived: DateTime<Utc>, hours: i64| {
            let fields = json!({
                "createdAt": arrived.format("%Y-%m-%d %H:%M:%S").to_string(),
                "fingerprint": "crash", "exceptionType": "IllegalStateException", "escaped": true,
                "spanName": (found_in == FoundIn::Span).then_some("CheckoutActivity"),
                "attributes": { "event.name": "app.crash" },
            });
            let happened = arrived - ChronoDuration::hours(hours);
            project.row(app, "time", happened, fields)
        };
        let weeks = [1, 2].into_iter();
        let mut rows: Vec<Value> = weeks
            .flat_map(|weeks| around_weeks_ago(project.now, weeks))
            .flat_map(|end| over_five_minutes(end, 5))
            .map(|arrived| crash(arrived, 5))
            .collect();
        // Twice as many a quarter of an hour as there are quarters of an hour in a day.
        let three_hours_ago = project.now - ChronoDuration::hours(3);
        rows.extend((0..192).map(|_| crash(three_hours_ago, 23)));
        rows.extend(over_five_minutes(project.now, 12).map(|arrived| crash(arrived, 2)));
        project.insert("ExceptionItemV3", &rows).await?;

        let kind = monitor_type::EXCEPTIONS;
        let rises = is_above("Exception Increase (in %)", 0);
        let monitor = project.monitor(kind, app_crashes(app, 900), rises).await?;
        project.judge(monitor, project.now).await?;
        let log = project.log_of_check(monitor, project.now).await?;
        let read = ["exceptionCount", "exceptionCountBaseline"].map(|name| log[name].as_f64());
        assert_eq!(read, [Some(12.0), Some(2.0)], "{found_in:?}");

        // Twelve in a quarter of an hour that had fifteen.
        let is_unusual = unusual(COUNT, "Anomalously High");
        let opened = project.incidents_of(kind, app_crashes(app, 900), is_unusual);
        assert_eq!(opened.await?, 0, "{found_in:?}");
    }
    Ok(())
}
