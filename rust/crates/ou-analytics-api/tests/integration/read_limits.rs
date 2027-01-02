//! What each read of the telemetry pages is held to beside its time: the services that its reader
//! may read, and a number of rows or bytes where it needs one. ClickHouse counts every row of a
//! range against a limit before it reads the first, so a page of a large project shows nothing
//! where a read has a limit that it needs none of.

use crate::common::{
    inlined_statement, ndjson, owner_headers, send_json, MockClickHouse, TEST_SERVICE_ID,
    TEST_TENANT_ID,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use ou_analytics_api::scope::{TelemetryReadScope, NO_RESOURCE_ID};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Limit {
    /// Nothing but the time.
    Time,
    /// Its rows, its bytes and the length of its answer.
    Rows,
    /// Its bytes and the length of its answer. It stops at its `LIMIT`, however many rows there are.
    Bytes,
    /// A number of rows after which it answers what it found.
    Budget,
    /// Its rows. Of a range that has more, it reads the newest part.
    Newest,
}

fn limit_of(statement: &str) -> Option<Limit> {
    // ClickHouse takes 0 for no limit.
    let has = |name: &str| {
        statement
            .split_once(&format!("{name} = "))
            .is_some_and(|(_, value)| !value.starts_with('0'))
    };
    if statement.contains("read_overflow_mode = 'break'") {
        return Some(Limit::Budget);
    }
    match (
        has("max_rows_to_read"),
        has("max_bytes_to_read"),
        has("max_result_rows"),
    ) {
        (false, false, false) => Some(Limit::Time),
        (true, true, true) => Some(Limit::Rows),
        (false, true, true) => Some(Limit::Bytes),
        (true, false, false) => Some(Limit::Newest),
        _ => None,
    }
}

/// The routes behind the pages of logs, traces, metrics, exceptions and profiles.
fn routes_of_the_pages() -> std::io::Result<BTreeSet<String>> {
    let router = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/telemetry_api/mod.rs");
    let is_of_a_page = |path: &&str| {
        ["logs", "traces", "metrics", "exceptions", "profiles"]
            .iter()
            .any(|page| path.starts_with(&format!("/telemetry/{page}/")))
    };
    Ok(std::fs::read_to_string(router)?
        .split('"')
        .filter(is_of_a_page)
        .map(ToString::to_string)
        .collect())
}

/// These read no telemetry.
const OTHERS: [&str; 4] = [
    "/telemetry/logs/hashed-address-search",
    "/telemetry/traces/hashed-address-search",
    "/telemetry/exceptions/hashed-address-search",
    "/telemetry/exceptions/resolve-stack-trace",
];

/// What the routes behind the pages are asked, in every way that reads otherwise, and what their
/// reads are held to.
fn reads_of_the_pages() -> Vec<(&'static str, Value, &'static [Limit])> {
    use Limit::{Budget, Bytes, Newest, Rows, Time};
    let service = TEST_SERVICE_ID;
    let values = json!({ "attributeKey": "http.route" });
    let function = json!({ "functionName": "handleRequest" });
    vec![
        ("logs/histogram", json!({}), &[Time]),
        (
            "logs/facets",
            json!({ "facetKeys": ["severityText", "hostId", "k8s.pod.name"] }),
            &[Time],
        ),
        (
            "logs/analytics",
            json!({ "chartType": "timeseries" }),
            &[Time],
        ),
        (
            "logs/analytics",
            json!({ "chartType": "toplist", "groupBy": ["severityText"] }),
            &[Time],
        ),
        (
            "logs/analytics",
            json!({ "chartType": "table", "groupBy": ["severityText"] }),
            &[Time],
        ),
        ("logs/error-patterns", json!({}), &[Time]),
        (
            "logs/error-pattern-correlation",
            json!({ "pattern": "db timeout" }),
            &[Time],
        ),
        ("logs/monitor-preview", json!({}), &[Time]),
        ("logs/export", json!({ "format": "csv" }), &[Bytes]),
        (
            "logs/context",
            json!({ "time": "2026-05-01T10:00:00Z", "serviceId": service }),
            &[Bytes],
        ),
        (
            "logs/drop-filter-estimate",
            json!({ "filterQuery": "body LIKE 'ready'" }),
            &[Rows],
        ),
        ("logs/get-attributes", json!({}), &[Budget]),
        ("logs/get-attribute-values", values.clone(), &[Budget]),
        ("traces/histogram", json!({}), &[Rows]),
        // The kinds, names and attributes are counted in the newest spans.
        (
            "traces/facets",
            json!({ "facetKeys": ["statusCode", "hasException", "isRootSpan"] }),
            &[Rows],
        ),
        (
            "traces/facets",
            json!({ "facetKeys": ["kind", "name", "http.route"] }),
            &[Bytes],
        ),
        (
            "traces/analytics",
            json!({ "chartType": "timeseries" }),
            &[Rows],
        ),
        (
            "traces/analytics",
            json!({ "chartType": "toplist", "groupBy": ["name"] }),
            &[Rows],
        ),
        (
            "traces/analytics",
            json!({ "chartType": "table", "groupBy": ["name"] }),
            &[Rows],
        ),
        // The counts, and then the latencies and the traces of the part that was counted.
        ("traces/insights", json!({}), &[Newest, Time]),
        ("traces/session-count", json!({}), &[Rows]),
        ("traces/health", json!({ "serviceId": service }), &[Time]),
        ("traces/monitor-preview", json!({}), &[Time]),
        ("traces/get-attributes", json!({}), &[Budget]),
        ("traces/get-attribute-values", values.clone(), &[Budget]),
        ("metrics/facets", json!({}), &[Rows]),
        ("metrics/insights", json!({}), &[Time]),
        (
            "metrics/for-trace",
            json!({ "traceId": "trace-1" }),
            &[Rows],
        ),
        (
            "metrics/has-exemplars",
            json!({ "metricName": "http.server.duration" }),
            &[Time],
        ),
        ("metrics/get-attributes", json!({}), &[Budget]),
        ("metrics/get-attribute-values", values.clone(), &[Budget]),
        // The measurements of incidents and alerts are read whole: of a part, a value may be old.
        (
            "metrics/explain-empty-query",
            json!({ "query": "http_server_duration" }),
            &[Budget, Time],
        ),
        // How often the metric is sent as well. Which metrics there are was read just before.
        (
            "metrics/explain-empty-query",
            json!({ "query": "rate(http_server_duration[$__rate_interval])" }),
            &[Budget],
        ),
        ("exceptions/histogram", json!({}), &[Time]),
        ("exceptions/facets", json!({}), &[Time]),
        ("exceptions/session-count", json!({}), &[Time]),
        ("exceptions/monitor-preview", json!({}), &[Time]),
        ("exceptions/monitor-preview/list", json!({}), &[Time]),
        ("exceptions/get-attributes", json!({}), &[Budget]),
        ("exceptions/get-attribute-values", values, &[Budget]),
        ("profiles/flamegraph", json!({}), &[Rows]),
        ("profiles/function-list", json!({}), &[Rows]),
        (
            "profiles/service-hot-spots",
            json!({ "serviceIds": [service] }),
            &[Rows],
        ),
        ("profiles/service-activity", json!({}), &[Rows]),
        (
            "profiles/diff-flamegraph",
            json!({
                "baselineStartTime": "2026-05-01T08:00:00Z",
                "baselineEndTime": "2026-05-01T09:00:00Z",
                "comparisonStartTime": "2026-05-01T10:00:00Z",
                "comparisonEndTime": "2026-05-01T11:00:00Z",
            }),
            &[Rows],
        ),
        ("profiles/function-focus", function.clone(), &[Rows]),
        (
            "profiles/breakdown",
            json!({ "breakdownBy": "service" }),
            &[Rows],
        ),
        (
            "profiles/function-comparison",
            json!({
                "beforeStartTime": "2026-05-01T08:00:00Z",
                "beforeEndTime": "2026-05-01T09:00:00Z",
                "afterStartTime": "2026-05-01T10:00:00Z",
                "afterEndTime": "2026-05-01T11:00:00Z",
            }),
            &[Rows],
        ),
        ("profiles/profile-types", json!({}), &[Rows]),
        (
            "profiles/trace-presence",
            json!({ "traceIds": ["trace-1"] }),
            &[Rows],
        ),
        // Of the profiles, and of the samples of the function.
        ("profiles/monitor-preview", function, &[Time, Rows]),
        ("profiles/get-attributes", json!({}), &[Budget]),
        ("profiles/{profileId}/pprof", Value::Null, &[Time]),
    ]
}

/// What ClickHouse answers `statement`: what a route needs to go on to its other reads.
fn what_a_route_goes_on_with(statement: &str) -> (u16, String) {
    let rows = if statement.contains("AS spanCount") {
        vec![json!({ "spanCount": 1 })]
    } else if statement.contains("AS profileCount") {
        vec![json!({ "profileCount": 1 })]
    } else if statement.contains("AS windowTotal") {
        vec![json!({ "windowTotal": 1, "windowSamples": 1 })]
    } else if statement.contains("AS requests") {
        vec![json!({ "requests": 1 })]
    } else if statement.contains("periodType") {
        vec![json!({ "profileId": "profile-1" })]
    } else {
        Vec::new()
    };
    (200, ndjson(&rows))
}

/// The answer of `/telemetry/{route}` to `asked` about an hour, and the statements it sent.
async fn read(
    mock: &MockClickHouse,
    router: &Router,
    headers: &[(&str, &str)],
    (route, asked): (&str, Value),
) -> Result<(StatusCode, String, Vec<String>), Box<dyn std::error::Error>> {
    let (method, body) = match asked {
        Value::Object(mut body) => {
            for (name, at) in [
                ("startTime", "2026-05-01T10:00:00Z"),
                ("endTime", "2026-05-01T11:00:00Z"),
            ] {
                body.insert(name.to_string(), json!(at));
            }
            (Method::POST, Some(Value::Object(body)))
        }
        _ => (Method::GET, None),
    };
    let uri = format!("/telemetry/{}", route.replace("{profileId}", "profile-1"));
    mock.requests.lock().clear();
    let (status, answer) = send_json(router, method, &uri, headers, body).await?;
    let statements = mock.requests.lock().clone();
    Ok((status, answer, statements))
}

#[tokio::test]
async fn only_the_reads_named_here_are_held_to_rows_or_bytes() -> TestResult {
    let mock = MockClickHouse::start(what_a_route_goes_on_with).await?;
    let router = mock.router()?;

    let mut named: BTreeSet<String> = OTHERS.map(ToString::to_string).into();
    let mut wrong: Vec<String> = Vec::new();
    for (route, asked, limits) in reads_of_the_pages() {
        let path = format!("/telemetry/{route}");
        let (status, answer, statements) =
            read(&mock, &router, &owner_headers(), (route, asked)).await?;
        let found: BTreeSet<Option<Limit>> = statements.iter().map(|sql| limit_of(sql)).collect();
        let expected: BTreeSet<Option<Limit>> = limits.iter().copied().map(Some).collect();
        if status != StatusCode::OK {
            wrong.push(format!("{path} answers {status}: {answer}"));
        } else if found != expected {
            wrong.push(format!(
                "{path} is held to {found:?}, not {expected:?}: {statements:#?}"
            ));
        }
        named.insert(path);
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    assert_eq!(
        named,
        routes_of_the_pages()?,
        "say here what a new route's reads are held to"
    );
    Ok(())
}

/// A dashboard also asks how often a metric is sent, for a query with Grafana's `$__rate_interval`.
/// That is held to what a list is that people choose from, to less time, and to the services that
/// the dashboard may show.
#[tokio::test]
async fn how_often_a_metric_is_sent_is_read_within_a_budget() -> TestResult {
    let mine = "33333333-3333-4000-8000-000000000002";
    let hour = (Utc::now() - Duration::hours(1), Utc::now());
    let mock = MockClickHouse::start(what_a_route_goes_on_with).await?;
    let state = mock.state()?;
    for (readable, blocked, of) in [
        (Some(mine), None, format!("IN ['{mine}']")),
        (None, Some(mine), format!("NOT IN ['{mine}']")),
        (Some(mine), Some(mine), NO_RESOURCE_ID.to_string()),
    ] {
        let scope = TelemetryReadScope {
            readable_ids: readable.map(|id| vec![id.to_string()]),
            blocked_ids: blocked.iter().map(ToString::to_string).collect(),
        };
        let filter = scope.to_service_filter(None, None);
        mock.requests.lock().clear();
        let query = "rate(http_server_duration[$__rate_interval])";
        state
            .fill_in_grafana_macros(TEST_TENANT_ID, &filter, query, hour, 15)
            .await;
        // Of its newest points, which do not tell, and of all in the hour.
        let statements = mock.requests.lock().clone();
        assert_eq!(statements.len(), 2, "{scope:?}");
        for statement in statements {
            assert_eq!(limit_of(&statement), Some(Limit::Budget), "{statement}");
            for limit in ["max_rows_to_read = 1000000", "max_execution_time = 3"] {
                assert!(statement.contains(limit), "{limit} in {statement}");
            }
            let statement = inlined_statement(&statement);
            assert!(statement.contains(&of), "{of} in {statement}");
        }
    }
    Ok(())
}

/// What a reader looks for in the rows, and not each page for itself.
const FILTERED_BY: [&str; 12] = [
    "attributes",
    "body",
    "message",
    "traceId",
    "spanId",
    "sessionId",
    "profileId",
    "fingerprint",
    "functionName",
    "match(",
    "LIKE",
    "position",
];

/// Every statement that the pages send ClickHouse names the services that their reader is limited
/// to, or the one that is kept from them, also where the request asks for another. It does so
/// before it says what the reader looks for.
#[tokio::test]
async fn every_read_of_the_pages_keeps_to_the_services_its_reader_may_read() -> TestResult {
    let mine = "33333333-3333-4000-8000-000000000002";
    let mock = MockClickHouse::start(what_a_route_goes_on_with).await?;
    let router = mock.router()?;
    let of_the_llm_pages = [
        ("llm/conversations", json!({})),
        ("llm/conversation", json!({ "key": "c:conversation-1" })),
        ("llm/answer-stats", json!({})),
        ("llm/metric-usage", json!({})),
        ("llm/usage", json!({})),
        ("llm/setup-check", json!({})),
    ];
    let reads: Vec<(&str, Value)> = reads_of_the_pages()
        .into_iter()
        .map(|(route, asked, _)| (route, asked))
        .chain(of_the_llm_pages)
        .collect();

    let mut unlimited = Vec::new();
    let mut named_late = Vec::new();
    for (limit, of) in [
        (("x-ou-readable-ids", mine), format!("IN ['{mine}']")),
        (
            ("x-ou-blocked-ids", TEST_SERVICE_ID),
            format!("NOT IN ['{TEST_SERVICE_ID}']"),
        ),
    ] {
        let mut headers = owner_headers().to_vec();
        headers.push(limit);
        for asked in &reads {
            let (_, _, statements) = read(&mock, &router, &headers, asked.clone()).await?;
            for statement in statements.iter().map(|raw| inlined_statement(raw)) {
                let Some((before, _)) = statement.split_once(&of) else {
                    if !statement.contains(NO_RESOURCE_ID) {
                        unlimited.push(format!("{} with {limit:?}: {statement}", asked.0));
                    }
                    continue;
                };
                let (_, asked_before) = before.rsplit_once(" WHERE ").ok_or("no conditions")?;
                if FILTERED_BY.iter().any(|by| asked_before.contains(by)) {
                    named_late.push(format!("{} with {limit:?}: {statement}", asked.0));
                }
            }
        }
    }
    assert!(unlimited.is_empty(), "{}", unlimited.join("\n\n"));
    assert!(named_late.is_empty(), "{}", named_late.join("\n\n"));
    Ok(())
}
