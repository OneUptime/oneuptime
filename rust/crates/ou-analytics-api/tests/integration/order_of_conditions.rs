//! In which order a read says which rows it is after. ClickHouse works a condition out on the rows
//! that those before it leave, so what is read fast and leaves most of them out comes before what
//! is looked up in the attributes or searched for in a text.

use axum::http::{Method, StatusCode};
use chrono::Utc;
use ou_analytics_api::entity_activity::observable_activity;
use ou_analytics_api::scope::TelemetryServiceFilter;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use serde_json::{json, Value};

use crate::common::{
    inlined_statement, owner_headers, send_json, MockClickHouse, TEST_SERVICE_ID, TEST_TENANT_ID,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Of `parts`, the first that does not stand behind those before it in what `statement` asks of
/// a row.
fn first_out_of_turn<'p>(statement: &str, parts: &[&'p str]) -> Option<&'p str> {
    let (_, mut rest) = statement.split_once(" WHERE ").unwrap_or_default();
    for part in parts {
        let Some((_, after)) = rest.split_once(part) else {
            return Some(part);
        };
        rest = after;
    }
    None
}

/// The statements that `path` sends to ClickHouse for a person who may read one service, which had
/// a request and an answer of a model, and has a million spans.
async fn statements_of(path: &str, body: Value) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let requests = json!({ "primaryEntityId": TEST_SERVICE_ID, "requests": 1 }).to_string();
    let spans = json!({ "spanCount": 1_000_000 }).to_string();
    let answers = json!({ "serviceId": TEST_SERVICE_ID, "answersRecently": 1 }).to_string();
    let known = [
        (" AS requests", requests),
        (" AS spanCount", spans),
        (" AS answersRecently", answers),
    ];
    let mock = MockClickHouse::start(move |asked| {
        let row = known.iter().find(|(named, _)| asked.contains(named));
        (200, row.map(|(_, row)| row.clone()).unwrap_or_default())
    })
    .await?;
    let mut headers = owner_headers().to_vec();
    headers.push(("x-ou-readable-ids", TEST_SERVICE_ID));
    let router = mock.router()?;
    let (status, answer) = send_json(&router, Method::POST, path, &headers, Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{path}: {answer}");
    let requests = mock.requests.lock();
    Ok(requests.iter().map(|raw| inlined_statement(raw)).collect())
}

/// A panel of a week has a step of an hour, and its windows may be five minutes long: what was
/// written between two of them counts nowhere, and is most of the logs.
#[tokio::test]
async fn nothing_is_looked_for_in_the_logs_between_two_windows() -> TestResult {
    let (start, end) = (1_778_774_767_250_i64, 1_778_796_367_250_i64);
    for (query, looked_for) in [
        (
            r#"rate({host="web-1"} |= "timeout" [5m])"#,
            vec![" AND (position(coalesce(body, ''), ", "mapKeys(attributes)"],
        ),
        (
            r#"rate({host="web-1"} | json | status="500" [5m])"#,
            vec!["mapKeys(attributes)"],
        ),
    ] {
        let asked = json!({
            "query": query, "start": format!("{start}000000"), "end": format!("{end}000000"),
            "step": "1h",
        });
        let statements = statements_of("/loki/loki/api/v1/query_range", asked).await?;
        let statement = statements.last().ok_or("no log was read")?;
        let mut parts = vec![
            "projectId = ",
            " AND time >= ",
            " AND primaryEntityId IN ",
            " % 3600000000000 < 300000000000",
        ];
        parts.extend(looked_for);
        assert_eq!(
            first_out_of_turn(statement, &parts),
            None,
            "{query}: {statement}"
        );
    }
    Ok(())
}

/// The pattern of a log is worked out of the whole of its text.
#[tokio::test]
async fn the_pattern_of_a_log_is_worked_out_last() -> TestResult {
    let path = "/telemetry/logs/error-pattern-correlation";
    let asked = json!({ "pattern": "db timeout", "bucketSizeInSeconds": 1800 });
    let statements = statements_of(path, asked).await?;
    for (panel, before) in [
        (" GROUP BY traceId ", " AND traceId != ''"),
        (
            " GROUP BY pattern ",
            " AND toStartOfInterval(time, INTERVAL 1800 SECOND) GLOBAL IN ",
        ),
    ] {
        let statement = statements.iter().find(|one| one.contains(panel));
        let statement = statement.ok_or(panel)?;
        let (_, conditions) = statement.split_once(" WHERE ").ok_or("no conditions")?;
        let place = |part: &str| conditions.find(part);
        let pattern = place("replaceRegexpAll(").ok_or("no pattern")?;
        let before = place(before).ok_or(before)?;
        assert!(before < pattern, "{statement}");
    }
    Ok(())
}

/// The ID of a trace and the attributes of a log take longer to read than of which service they are
/// and whether a span failed.
#[tokio::test]
async fn what_takes_longer_to_read_is_asked_of_the_rows_that_are_left() -> TestResult {
    let of_services = " AND primaryEntityId IN ";
    let (of_failed, of_roots) = (" AND statusCode = 2", " AND isRootSpan = true");
    for (path, parts) in [
        (
            "/telemetry/traces/insights",
            [of_services, of_failed, " AND traceId != ''"],
        ),
        (
            "/telemetry/traces/insights",
            [of_services, of_roots, " AND traceId != ''"],
        ),
        (
            "/telemetry/llm/setup-check",
            [
                " AND time <= ",
                of_services,
                "(attributes['event.name'] IN ",
            ],
        ),
    ] {
        let statements = statements_of(path, json!({})).await?;
        let found = statements
            .iter()
            .any(|one| first_out_of_turn(one, &parts).is_none());
        assert!(found, "{parts:?}: {}", statements.join("\n"));
    }
    Ok(())
}

/// Of a service with many spans a part of the traces is looked at, picked by what their ID hashes to.
#[tokio::test]
async fn the_traces_of_a_service_are_picked_among_its_spans() -> TestResult {
    let asked = json!({ "serviceId": TEST_SERVICE_ID });
    let statements = statements_of("/telemetry/traces/health", asked).await?;
    let mut of_traces = statements
        .iter()
        .filter_map(|one| one.split_once(" SELECT sum(serviceSpans)"));
    let (statement, _) = of_traces.next().ok_or("no trace was read")?;
    let parts = [
        " AND startTime <= ",
        " AND primaryEntityId IN ",
        " AND cityHash64(traceId) % 100 < 2",
    ];
    assert_eq!(first_out_of_turn(statement, &parts), None, "{statement}");
    Ok(())
}

/// The people and addresses of a case are looked for in the events of the services that its
/// reader may read.
#[tokio::test]
async fn a_case_s_values_are_looked_for_in_the_events_one_may_read() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let client = ClickHouseClient::new(ClickHouseConfig::new(mock.url.clone()))?;
    let services = TelemetryServiceFilter {
        service_ids: Some(vec![TEST_SERVICE_ID.to_string()]),
        ..TelemetryServiceFilter::default()
    };
    let window = (Utc::now() - chrono::Duration::hours(1), Utc::now());
    let values = ["203.0.113.7".to_string()];
    observable_activity(&client, TEST_TENANT_ID, &values, window, &services).await?;
    let asked = mock.last_request().ok_or("no event was read")?;
    let statement = inlined_statement(&asked);
    let parts = [" AND time <= ", " AND primaryEntityId IN ", " AND hasAny("];
    assert_eq!(first_out_of_turn(&statement, &parts), None, "{statement}");
    Ok(())
}
