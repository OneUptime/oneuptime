//! An Exceptions monitor, end to end: what counts, for which exception, and that a check which
//! cannot read what it judges changes nothing.

use crate::anomalies::Project;
use chrono::Duration as ChronoDuration;
use ou_monitor::criteria_types::monitor_type;
use ou_telemetry::exception::extract_exceptions_from_span;
use ou_telemetry::otlp_codec::{
    decode_traces_json, span_to_row, RowMaterializeContext, ScalarEntityKeys,
};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::error::Error;
use uuid::Uuid;

type TestError = Box<dyn Error + Send + Sync>;
type TestResult = Result<(), TestError>;

/// The state of an exception. One that is not new was first seen a week ago.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct State {
    pub(super) is_resolved: bool,
    pub(super) is_archived: bool,
    pub(super) is_new: bool,
    pub(super) is_back: bool,
}

/// Keeps an exception of a service, by its fingerprint.
pub(super) async fn keep(
    project: &Project,
    (service, fingerprint): (Uuid, &str),
    state: State,
    merged_into: Option<Uuid>,
) -> Result<Uuid, TestError> {
    let id = Uuid::new_v4();
    let in_window = project.now - ChronoDuration::minutes(2);
    let a_week_ago = project.now - ChronoDuration::days(7);
    sqlx::query(
        r#"INSERT INTO "TelemetryException" (
               "_id", "version", "projectId", "primaryEntityId", "fingerprint", "message",
               "isResolved", "isArchived", "firstSeenAt", "lastSeenAt", "regressedAt",
               "mergedIntoTelemetryExceptionId"
           ) VALUES ($1, 1, $2, $3, $4, 'the disk of sda1 is full', $5, $6, $7, $8, $9, $10)"#,
    )
    .bind(id)
    .bind(project.seeded.project_id)
    .bind(service)
    .bind(fingerprint)
    .bind(state.is_resolved)
    .bind(state.is_archived)
    .bind(if state.is_new { in_window } else { a_week_ago })
    .bind(in_window)
    .bind(state.is_back.then_some(in_window))
    .bind(merged_into)
    .execute(&project.pool)
    .await?;
    Ok(id)
}

/// A time an exception happened, in the window of a check that is due now.
fn happened(project: &Project, service: Uuid, fingerprint: &str, session: &str) -> Value {
    let fields = json!({
        "fingerprint": fingerprint, "sessionId": session, "exceptionType": "TypeError",
        "message": "the disk of sda1 is full", "entityKeys": ["host-1"],
    });
    let at = project.now - ChronoDuration::minutes(2);
    project.row(service, "time", at, fields)
}

fn is_above(check_on: &str, value: i64) -> Value {
    json!({ "checkOn": check_on, "filterType": "Greater Than", "value": value })
}

/// An exception that was merged into another is part of that one. Its own state, which nobody
/// sees any more, left out what happened of it, and it was new or back beside the other one.
#[tokio::test]
async fn an_exception_counts_for_the_one_it_was_merged_into() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let open = State::default();
    let archived = State {
        is_archived: true,
        ..open
    };
    let resolved = State {
        is_resolved: true,
        ..open
    };
    let new = State {
        is_new: true,
        ..open
    };
    let back = State {
        is_back: true,
        ..open
    };
    let back_and_fixed = State {
        is_resolved: true,
        ..back
    };
    let of_service = json!({});
    let of_host = json!({ "entityKeys": ["host-1"] });
    let of_message = json!({ "message": "DISK of sda1" });
    // To PostgreSQL an underscore in a pattern is any character.
    let of_other_message = json!({ "message": "disk of sda_" });
    // (what is asked, of which exceptions, the state of the exception, of the one merged into it)
    let cases = [
        (("Exception Count", 0), &of_service, open, archived, 1),
        (("Exception Count", 0), &of_service, open, resolved, 1),
        (("Exception Count", 0), &of_service, archived, open, 0),
        (("Exception Count", 0), &of_service, resolved, open, 0),
        (("New Exceptions", 0), &of_service, open, new, 0),
        (("New Exceptions", 0), &of_service, new, open, 1),
        (("New Exceptions", 1), &of_service, new, new, 0),
        (("New Exceptions", 0), &of_host, new, open, 1),
        (("New Exceptions", 0), &of_host, new, archived, 1),
        (("New Exceptions", 0), &of_message, new, open, 1),
        (("New Exceptions", 0), &of_other_message, new, open, 0),
        (("Regressed Exceptions", 0), &of_service, open, back, 0),
        (("Regressed Exceptions", 0), &of_service, back, open, 1),
        (
            ("Regressed Exceptions", 0),
            &of_service,
            back_and_fixed,
            open,
            0,
        ),
    ];
    for (number, ((check_on, value), of, state, state_of_merged, expected)) in
        cases.into_iter().enumerate()
    {
        let service = Uuid::new_v4();
        let survivor = keep(&project, (service, "survivor"), state, None).await?;
        let merged = (service, "merged");
        keep(&project, merged, state_of_merged, Some(survivor)).await?;
        let rows = [happened(&project, service, "merged", "")];
        project.insert("ExceptionItemV3", &rows).await?;
        let mut config = of.clone();
        config["telemetryServiceIds"] = json!([service]);
        config["lastXSecondsOfExceptions"] = json!(300);
        let config = ("exceptionMonitor", config);
        let opened = project
            .incidents_of(monitor_type::EXCEPTIONS, config, is_above(check_on, value))
            .await?;
        assert_eq!(opened, expected, "case {number}: {check_on} above {value}");
    }
    Ok(())
}

/// KSCrash and MetricKit both report one crash of an iPhone app: the second report names the
/// first. Such an app reached the threshold of its monitor with half of the crashes.
#[tokio::test]
async fn a_crash_that_two_reporters_sent_happened_once() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    keep(&project, (service, "crash"), State::default(), None).await?;
    let first = happened(&project, service, "crash", "");
    let mut second = happened(&project, service, "crash", "");
    second["duplicateOf"] = first["_id"].clone();
    let rows = [first, second];
    project.insert("ExceptionItemV3", &rows).await?;
    let config = json!({ "telemetryServiceIds": [service], "lastXSecondsOfExceptions": 300 });
    for (value, expected) in [(0, 1), (1, 0)] {
        let config = ("exceptionMonitor", config.clone());
        let asked = is_above("Exception Count", value);
        let opened = project
            .incidents_of(monitor_type::EXCEPTIONS, config, asked)
            .await?;
        assert_eq!(opened, expected, "above {value}");
    }
    Ok(())
}

/// A crash in nine of ten sessions, and a resolved exception in the tenth. At most 10,000 of the
/// sessions were counted once anything of a project was resolved.
#[tokio::test]
async fn a_crash_of_many_sessions_has_its_whole_share() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    keep(&project, (service, "crash"), State::default(), None).await?;
    let resolved = State {
        is_resolved: true,
        ..State::default()
    };
    keep(&project, (service, "resolved"), resolved, None).await?;
    let sessions = 0..12_000;
    let at = project.now - ChronoDuration::minutes(2);
    let spans: Vec<Value> = sessions
        .clone()
        .map(|session| {
            let span = json!({
                "endTime": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
                "traceId": "t", "spanId": "s", "name": "AppStart",
                "sessionId": session.to_string(),
            });
            project.row(service, "startTime", at, span)
        })
        .collect();
    project.insert("SpanItemV3", &spans).await?;
    let exceptions: Vec<Value> = sessions
        .map(|session| {
            let is_resolved = session % 10 == 0;
            let fingerprint = if is_resolved { "resolved" } else { "crash" };
            happened(&project, service, fingerprint, &session.to_string())
        })
        .collect();
    project.insert("ExceptionItemV3", &exceptions).await?;
    let config = json!({ "telemetryServiceIds": [service], "lastXSecondsOfExceptions": 300 });
    for (value, expected) in [(89, 1), (90, 0)] {
        let config = ("exceptionMonitor", config.clone());
        let asked = is_above("Sessions With Exceptions (in %)", value);
        let opened = project
            .incidents_of(monitor_type::EXCEPTIONS, config, asked)
            .await?;
        assert_eq!(opened, expected, "more than {value} percent");
    }
    Ok(())
}

/// When the sessions could not be read their share was unknown, which no condition meets: the
/// incident resolved itself while the app went on crashing.
#[tokio::test]
async fn a_check_that_cannot_read_what_it_judges_changes_nothing() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    let service = Uuid::new_v4();
    keep(&project, (service, "crash"), State::default(), None).await?;
    let at = project.now - ChronoDuration::minutes(2);
    let span = json!({
        "endTime": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
        "traceId": "t", "spanId": "s", "name": "AppStart", "sessionId": "1",
    });
    let spans = [project.row(service, "startTime", at, span)];
    project.insert("SpanItemV3", &spans).await?;
    let exceptions = [happened(&project, service, "crash", "1")];
    project.insert("ExceptionItemV3", &exceptions).await?;
    let config = json!({ "telemetryServiceIds": [service], "lastXSecondsOfExceptions": 300 });
    let monitor = |asked: Value| {
        let config = ("exceptionMonitor", config.clone());
        project.monitor(monitor_type::EXCEPTIONS, config, asked)
    };
    let of_sessions = monitor(is_above("Sessions With Exceptions (in %)", 50)).await?;
    let of_count = monitor(is_above("Exception Count", 0)).await?;
    let opened = project.judge(of_sessions, project.now).await?;
    assert_eq!(opened.incidents_opened.len(), 1);

    let drop = "DROP TABLE SpanItemV3 SYNC";
    project.clickhouse.execute(drop).await?;
    let next = project.now + ChronoDuration::minutes(1);
    assert!(project.judge(of_sessions, next).await.is_err());
    let is_open: bool = sqlx::query_scalar(
        r#"SELECT NOT state."isResolvedState" FROM "Incident" incident
           JOIN "IncidentState" state ON state."_id" = incident."currentIncidentStateId"
           WHERE incident."_id" = ANY($1)"#,
    )
    .bind(&opened.incidents_opened)
    .fetch_one(&project.pool)
    .await?;
    assert!(is_open);
    // A monitor that only counts exceptions does not read the sessions.
    assert_eq!(project.incidents_opened(of_count, project.now).await?, 1);
    let log = project.log_of_check(of_count, project.now).await?;
    assert_eq!(log["exceptionCount"], 1);
    assert_eq!(log.get("sessionCount"), None);
    Ok(())
}

/// The rows of the exceptions in a span that a Python app sends: its SDK writes whether an
/// exception left the span as the text of a boolean, `True` or `False`.
fn of_a_python_span(
    project: &Project,
    service: Uuid,
    escaped: &str,
) -> Result<Vec<Value>, TestError> {
    let at = project.now - ChronoDuration::minutes(2);
    let nanos = at.timestamp_nanos_opt().unwrap_or_default().to_string();
    let text = |key: &str, value: &str| json!({"key": key, "value": {"stringValue": value}});
    let sent = json!({"resourceSpans": [{
        "resource": {"attributes": [
            text("telemetry.sdk.language", "python"),
            text("service.name", "checkout"),
        ]},
        "scopeSpans": [{"spans": [{
            "traceId": "0af7651916cd43dd8448eb211c80319c",
            "spanId": "b7ad6b7169203331",
            "name": "charge",
            "kind": 1,
            "startTimeUnixNano": nanos,
            "endTimeUnixNano": nanos,
            "status": {"code": 2, "message": "ValueError: no such card"},
            "events": [{
                "name": "exception",
                "timeUnixNano": nanos,
                "attributes": [
                    text("exception.type", "ValueError"),
                    text("exception.message", "no such card"),
                    text("exception.escaped", escaped),
                ],
            }],
        }]}],
    }]});
    let context = RowMaterializeContext {
        project_id: project.seeded.project_id.to_string(),
        primary_entity_id: service.to_string(),
        primary_entity_type: "OpenTelemetry".to_string(),
        entity_keys: Vec::new(),
        scalar_entity_keys: ScalarEntityKeys::default(),
        resource_stamps: BTreeMap::new(),
        retention_days: 15,
        now: project.now,
    };
    let mut rows = Vec::new();
    for resource in &decode_traces_json(sent.to_string().as_bytes())?.resource_spans {
        for scope in &resource.scope_spans {
            for span in &scope.spans {
                let resource = resource.resource.as_ref();
                let row = span_to_row(span, resource, scope.scope.as_ref(), &context);
                for exception in extract_exceptions_from_span(&row, None, "key", project.now, 15) {
                    rows.push(serde_json::to_value(exception)?);
                }
            }
        }
    }
    Ok(rows)
}

/// A monitor of unhandled exceptions counted none of a Python app's.
#[tokio::test]
async fn an_exception_that_nothing_caught_in_a_python_app_is_unhandled() -> TestResult {
    let Some(project) = Project::open().await? else {
        return Ok(());
    };
    for (escaped, unhandled) in [("True", 1), ("False", 0)] {
        let service = Uuid::new_v4();
        let rows = of_a_python_span(&project, service, escaped)?;
        assert_eq!(rows.len(), 1);
        let fingerprint = rows[0]["fingerprint"].as_str().unwrap_or_default();
        keep(&project, (service, fingerprint), State::default(), None).await?;
        project.insert("ExceptionItemV3", &rows).await?;
        for (unhandled_only, expected) in [(false, 1), (true, unhandled)] {
            let config = json!({
                "telemetryServiceIds": [service],
                "lastXSecondsOfExceptions": 300,
                "unhandledOnly": unhandled_only,
            });
            let asked = is_above("Exception Count", 0);
            let opened = project
                .incidents_of(
                    monitor_type::EXCEPTIONS,
                    ("exceptionMonitor", config),
                    asked,
                )
                .await?;
            assert_eq!(
                opened, expected,
                "{escaped}, only unhandled: {unhandled_only}"
            );
        }
    }
    Ok(())
}
