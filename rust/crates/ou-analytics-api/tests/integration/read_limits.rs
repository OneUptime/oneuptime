//! What each read of the telemetry pages is held to beside its time. ClickHouse counts every row
//! of a range against a limit before it reads the first, so a page of a large project shows
//! nothing where a read has a limit that it needs none of.

use crate::common::{ndjson, owner_headers, send_json, MockClickHouse};
use axum::http::{Method, StatusCode};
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
    let has = |name: &str| statement.contains(&format!("{name} = "));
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

#[tokio::test]
async fn only_the_reads_named_here_are_held_to_rows_or_bytes() -> TestResult {
    use Limit::{Budget, Bytes, Newest, Rows, Time};
    let service = "33333333-3333-4000-8000-000000000001";
    let values = json!({ "attributeKey": "http.route" });
    let function = json!({ "functionName": "handleRequest" });
    let reads: [(&str, Value, &[Limit]); 51] = [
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
    ];

    let mock = MockClickHouse::start(|statement| {
        // What a route needs to go on to its other reads.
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
    })
    .await?;
    let router = mock.router()?;

    let mut named: BTreeSet<String> = OTHERS.map(ToString::to_string).into();
    let mut wrong: Vec<String> = Vec::new();
    for (route, asked, limits) in reads {
        let path = format!("/telemetry/{route}");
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
        mock.requests.lock().clear();
        let uri = path.replace("{profileId}", "profile-1");
        let (status, answer) =
            send_json(&router, method, &uri, &owner_headers(), body.clone()).await?;
        let statements = mock.requests.lock().clone();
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
