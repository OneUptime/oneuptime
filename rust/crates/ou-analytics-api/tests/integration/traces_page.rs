//! The counts and charts beside the list of spans, on the Traces page and on the Spans tab of an
//! exception (#18125): they are of the spans the list shows. On a real ClickHouse server
//! (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use crate::common::{
    inlined_statement, ndjson, owner_headers, send_json, telemetry_row, HeaderCallers,
    MockClickHouse, TEST_SERVICE_ID,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FACETS: &str = "/telemetry/traces/facets";
const HISTOGRAM: &str = "/telemetry/traces/histogram";
const ANALYTICS: &str = "/telemetry/traces/analytics";
const SESSIONS: &str = "/telemetry/traces/session-count";

const OTHER_SERVICE: &str = "33333333-3333-4000-8000-000000000002";

fn router(clickhouse: ClickHouseClient) -> Router {
    analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse,
        Arc::new(HeaderCallers),
    )))
}

/// `second` seconds after ten o'clock.
fn at(second: i64) -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok("2026-05-14T10:00:00Z".parse::<DateTime<Utc>>()? + Duration::seconds(second))
}

/// A span, or an exception, of `trace` and `span`.
fn row(second: i64, trace: &str, span: &str, more: Value) -> Result<Value, chrono::ParseError> {
    let at = at(second)?;
    let time = at.format("%Y-%m-%d %H:%M:%S").to_string();
    let mut row = telemetry_row(at, json!({ "traceId": trace, "spanId": span }));
    if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
        if !more.contains_key("fingerprint") {
            row.insert("startTime".into(), json!(time));
            row.insert("endTime".into(), json!(time));
        }
        row.extend(more.clone());
    }
    Ok(row)
}

/// `asked` of the hour from ten o'clock on.
fn of_the_hour(asked: &Value) -> Value {
    let mut body = json!({
        "startTime": "2026-05-14T10:00:00Z",
        "endTime": "2026-05-14T11:00:00Z",
        "bucketSizeInMinutes": 60,
    });
    if let (Some(body), Some(asked)) = (body.as_object_mut(), asked.as_object()) {
        body.extend(asked.clone());
    }
    body
}

async fn ask(
    router: &Router,
    path: &str,
    asked: &Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let (status, answer) = send_json(
        router,
        Method::POST,
        path,
        &owner_headers(),
        Some(of_the_hour(asked)),
    )
    .await?;
    Ok((status, serde_json::from_str(&answer)?))
}

/// The spans with a flag and those without it.
fn both(with: u64, without: u64) -> Value {
    json!([{ "value": "true", "count": with }, { "value": "false", "count": without }])
}

/// Ten spans: two root spans, a consumer in the middle of a trace, and seven inside of services;
/// one root span and two of the inner ones have an exception.
#[tokio::test]
async fn the_page_says_how_many_spans_have_an_exception_and_how_many_there_are_of_each_type(
) -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["SpanItemV3"]).await?);
    let mut spans = Vec::new();
    for n in 0..10 {
        let kind = ["SPAN_KIND_SERVER", "SPAN_KIND_CONSUMER"].get(n);
        spans.push(row(
            i64::try_from(n)?,
            &format!("trace-{}", n % 2),
            &format!("span-{n}"),
            json!({
                "name": if n < 5 { "GET /cart" } else { "SELECT cart" },
                "kind": kind.unwrap_or(&"SPAN_KIND_INTERNAL"),
                "isRootSpan": n == 0 || n == 9,
                "isEntrySpan": n < 2 || n == 9,
                "hasException": n == 0 || n == 4 || n == 5,
                // A customer's own attribute may have the name of the column.
                "attributes": { "hasException": "maybe" },
            }),
        )?);
    }
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;
    let router = router(clickhouse);

    let cart = json!({ "spanNames": ["GET /cart"] });
    let nothing = json!({ "spanNames": ["no such span"] });
    for (asked, exceptions, roots, entries) in [
        // The type that is chosen changes the exceptions and not the numbers of the types.
        (json!({}), both(3, 7), both(2, 8), both(3, 7)),
        (
            json!({ "rootOnly": false, "entryOnly": true }),
            both(1, 2),
            both(2, 8),
            both(3, 7),
        ),
        (
            json!({ "rootOnly": true, "entryOnly": false }),
            both(1, 1),
            both(2, 8),
            both(3, 7),
        ),
        // Every other filter does.
        (cart.clone(), both(2, 3), both(1, 4), both(2, 3)),
        (
            json!({ "spanNames": ["GET /cart"], "entryOnly": true }),
            both(1, 1),
            both(1, 4),
            both(2, 3),
        ),
        (
            json!({ "hasException": true }),
            both(3, 0),
            both(1, 2),
            both(1, 2),
        ),
        (
            json!({ "hasException": false, "rootOnly": true }),
            both(0, 1),
            both(1, 6),
            both(2, 5),
        ),
        (nothing.clone(), both(0, 0), both(0, 0), both(0, 0)),
        // They are no lists that end somewhere or are searched.
        (
            json!({ "limit": 1, "facetSearchText": { "isRootSpan": "true", "hasException": "e" } }),
            both(3, 7),
            both(2, 8),
            both(3, 7),
        ),
    ] {
        let mut body = asked.clone();
        body["facetKeys"] = json!(["hasException", "isRootSpan", "isEntrySpan"]);
        let (status, answer) = ask(&router, FACETS, &body).await?;
        assert_eq!(status, StatusCode::OK, "{asked}: {answer}");
        assert_eq!(
            answer["facets"],
            json!({ "hasException": exceptions, "isRootSpan": roots, "isEntrySpan": entries }),
            "{asked}"
        );
    }

    // And a chart can be split by it.
    let split =
        json!({ "chartType": "table", "groupBy": ["hasException"], "spanNames": ["GET /cart"] });
    let (_, answer) = ask(&router, ANALYTICS, &split).await?;
    let lines: Vec<(&Value, &Value)> = answer["data"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| (&row["groupValues"]["hasException"], &row["count"]))
        .collect();
    assert_eq!(
        lines,
        [(&json!("false"), &json!(3)), (&json!("true"), &json!(2))]
    );
    Ok(())
}

/// What the chart, the counts and the sessions of a request for `asked` say, each as a number of
/// spans.
async fn spans_counted(
    router: &Router,
    asked: &Value,
) -> Result<Vec<(String, u64)>, Box<dyn std::error::Error>> {
    let with = |more: Value| {
        let mut body = asked.clone();
        if let (Some(body), Some(more)) = (body.as_object_mut(), more.as_object()) {
            body.extend(more.clone());
        }
        body
    };
    let sum = |rows: &Value, name: &str| -> u64 {
        let rows = rows.as_array().into_iter().flatten();
        rows.filter_map(|row| row[name].as_f64())
            .map(|count| count as u64)
            .sum()
    };
    let mut counted = Vec::new();
    for (path, more, rows, count) in [
        (HISTOGRAM, json!({}), "buckets", "count"),
        (
            ANALYTICS,
            json!({ "chartType": "timeseries" }),
            "data",
            "value",
        ),
        (
            ANALYTICS,
            json!({ "chartType": "toplist", "groupBy": ["name"] }),
            "data",
            "count",
        ),
        (
            ANALYTICS,
            json!({ "chartType": "table", "groupBy": ["name"] }),
            "data",
            "count",
        ),
    ] {
        let body = with(more);
        let (status, answer) = ask(router, path, &body).await?;
        assert_eq!(status, StatusCode::OK, "{path} {body}: {answer}");
        counted.push((
            format!("{path} {}", body["chartType"]),
            sum(&answer[rows], count),
        ));
    }
    let body = with(json!({ "facetKeys": ["name", "hasException", "isEntrySpan"] }));
    let (status, answer) = ask(router, FACETS, &body).await?;
    assert_eq!(status, StatusCode::OK, "{FACETS} {body}: {answer}");
    for facet in ["name", "hasException", "isEntrySpan"] {
        counted.push((
            format!("{FACETS} {facet}"),
            sum(&answer["facets"][facet], "count"),
        ));
    }
    let (status, answer) = ask(router, SESSIONS, asked).await?;
    assert_eq!(status, StatusCode::OK, "{SESSIONS} {asked}: {answer}");
    counted.push((
        SESSIONS.to_string(),
        answer["spans"].as_u64().unwrap_or(u64::MAX),
    ));
    Ok(counted)
}

/// Twenty spans of a service. One exception was recorded in two of them and, before it was merged
/// into it, another one in a third.
#[tokio::test]
async fn the_spans_tab_of_an_exception_counts_the_spans_it_was_recorded_in() -> TestResult {
    let (_db, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["SpanItemV3", "ExceptionItemV3"]).await?);
    let mut spans = Vec::new();
    for n in 0..20 {
        spans.push(row(
            n,
            &format!("trace-{n}"),
            "span-1",
            json!({ "name": "GET /cart", "sessionId": format!("session-{n}") }),
        )?);
        // The same trace has spans without it.
        spans.push(row(
            n,
            &format!("trace-{n}"),
            "span-2",
            json!({ "name": "SELECT" }),
        )?);
    }
    let mut exceptions = Vec::new();
    for (second, trace, fingerprint, service) in [
        (1, "trace-1", "sold-out", TEST_SERVICE_ID),
        // The same span had it twice.
        (2, "trace-1", "sold-out", TEST_SERVICE_ID),
        // Its span ran for an hour.
        (3_602, "trace-2", "sold-out", TEST_SERVICE_ID),
        (3, "trace-3", "out-of-stock", TEST_SERVICE_ID),
        (4, "trace-4", "timeout", TEST_SERVICE_ID),
        // Another service has an exception with the same fingerprint.
        (5, "trace-5", "sold-out", OTHER_SERVICE),
        // An hour later it was in a span that is none of this hour's.
        (7_200, "trace-6", "sold-out", TEST_SERVICE_ID),
    ] {
        exceptions.push(row(
            second,
            trace,
            "span-1",
            json!({ "fingerprint": fingerprint, "primaryEntityId": service }),
        )?);
    }
    for (table, rows) in [("SpanItemV3", &spans), ("ExceptionItemV3", &exceptions)] {
        clickhouse
            .insert_json_each_row_bytes(table, ndjson(rows).as_bytes())
            .await?;
    }
    let router = router(clickhouse);

    let service = json!({ "_type": "ObjectID", "value": TEST_SERVICE_ID });
    for (scope, spans) in [
        (json!(null), 40),
        (
            json!({ "fingerprint": "sold-out", "primaryEntityId": TEST_SERVICE_ID }),
            2,
        ),
        (
            json!({ "fingerprint": "sold-out", "primaryEntityId": service }),
            2,
        ),
        (
            json!({ "fingerprint": "sold-out", "primaryEntityId": TEST_SERVICE_ID,
                "mergedFingerprints": ["out-of-stock"] }),
            3,
        ),
        // Of whichever service.
        (json!({ "fingerprint": "sold-out" }), 3),
        (json!({ "fingerprint": "never-seen" }), 0),
    ] {
        let asked = json!({ "exceptionScope": scope });
        for (counted, found) in spans_counted(&router, &asked).await? {
            assert_eq!(found, spans, "{counted} {asked}");
        }
    }
    let asked = json!({ "exceptionScope": { "fingerprint": "sold-out" },
        "serviceIds": [TEST_SERVICE_ID], "spanNames": ["SELECT"] });
    for (counted, found) in spans_counted(&router, &asked).await? {
        assert_eq!(
            found, 0,
            "{counted}: it narrows the other filters and takes none away"
        );
    }

    // Without its exception the request would count every span under the exception's name.
    for malformed in [
        json!({}),
        json!({ "fingerprint": " " }),
        json!({ "fingerprint": "sold-out", "primaryEntityId": "web" }),
        json!("sold-out"),
        json!([]),
    ] {
        for path in [HISTOGRAM, ANALYTICS, FACETS, SESSIONS] {
            let (status, answer) =
                ask(&router, path, &json!({ "exceptionScope": malformed })).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {malformed}");
            assert_eq!(
                answer["message"],
                "exceptionScope must have a fingerprint and, optionally, a primaryEntityId UUID.",
                "{path} {malformed}"
            );
        }
    }
    Ok(())
}

/// What the page's code writes into a request between `from` and `until`: `payload["name"]`,
/// `payload[NAME]` with the constant's text, and `payload[key]` for each key of the list above it.
fn names_written(
    source: &str,
    from: &str,
    until: &str,
    constants: &[String],
) -> Result<BTreeSet<String>, String> {
    let start = source
        .find(from)
        .ok_or_else(|| format!("`{from}` is gone"))?;
    let code = &source[start..];
    let end = code
        .find(until)
        .ok_or_else(|| format!("`{until}` is gone"))?;
    let code = &code[..end];
    let quoted = |text: &str| -> Vec<String> {
        let texts = text.split('"').skip(1).step_by(2);
        texts.map(ToString::to_string).collect()
    };
    let mut names = BTreeSet::new();
    for (at, call) in code.match_indices("payload[") {
        let written = &code[at + call.len()..];
        let written = written.split(']').next().unwrap_or_default().trim();
        if written.starts_with('"') {
            names.extend(quoted(written));
        } else if written == "key" {
            let keys = code[..at].rsplit("= [").next().unwrap_or_default();
            names.extend(quoted(keys.split(']').next().unwrap_or_default()));
        } else {
            let declared = format!("export const {written}: string =");
            let text = constants.iter().find_map(|source| {
                let value = source.split(&declared).nth(1)?.split(';').next()?;
                quoted(value).pop()
            });
            names.insert(text.ok_or_else(|| format!("what is `{written}`?"))?);
        }
    }
    Ok(names)
}

/// The filters a request for the chart and the counts of the Traces page may hold
/// (`buildAggregationRequest` in `TracesViewer.tsx`).
fn filters_the_page_sends() -> Result<BTreeSet<String>, Box<dyn std::error::Error>> {
    let packages = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../packages");
    let read = |path: &str| std::fs::read_to_string(packages.join(path));
    let traces = "App/FeatureSet/Dashboard/src/Components/Traces";
    let viewer = read(&format!("{traces}/TracesViewer.tsx"))?;
    let compile = read(&format!("{traces}/TracesSearchCompile.ts"))?;
    let constants = [
        read("Common/Types/Telemetry/ExceptionSpanScope.ts")?,
        read("Common/Types/Telemetry/ResourceEntityFacet.ts")?,
    ];

    let mut names = names_written(
        &viewer,
        "const buildAggregationRequest",
        "const aggregationRequest",
        &constants,
    )?;
    for helper in [
        "export const applyTraceDurationToPayload",
        "export const applyTraceExclusionsToPayload",
    ] {
        names.extend(names_written(&compile, helper, "\n};", &constants)?);
    }
    // What it starts the request with: the window and the type of the spans.
    let types = read("Common/Types/Telemetry/TraceSpanType.ts")?;
    let flags = types
        .split("function getTraceSpanTypeRequestFlags")
        .nth(1)
        .and_then(|function| function.split("return {").nth(1))
        .and_then(|flags| flags.split('}').next())
        .ok_or("getTraceSpanTypeRequestFlags is gone")?;
    names.extend(
        flags
            .lines()
            .filter_map(|line| line.split_once(':'))
            .map(|(flag, _)| flag.trim().to_string()),
    );
    names.extend(["startTime", "endTime"].map(ToString::to_string));
    Ok(names)
}

/// A filter that the page sends and a route does not know makes the chart count spans that the
/// list beside it leaves out.
#[tokio::test]
async fn every_filter_that_the_traces_page_sends_changes_what_is_counted() -> TestResult {
    let values: Map<String, Value> = serde_json::from_value(json!({
        "startTime": "2026-05-14T09:00:00Z",
        "endTime": "2026-05-14T12:00:00Z",
        "rootOnly": true,
        "entryOnly": true,
        "serviceIds": [TEST_SERVICE_ID],
        "excludedServiceIds": [TEST_SERVICE_ID],
        "resourceFilters": { "hostId": [TEST_SERVICE_ID] },
        "excludedResourceFilters": { "hostId": [TEST_SERVICE_ID] },
        "entityKeys": ["host-key"],
        "attributes": { "http.route": "/cart" },
        "attributeSearches": { "http.route": "cart" },
        "statusCodes": [2],
        "excludedStatusCodes": [1],
        "spanKinds": ["SPAN_KIND_SERVER"],
        "excludedSpanKinds": ["SPAN_KIND_CLIENT"],
        "spanNames": ["GET /cart", "GET /checkout"],
        "excludedSpanNames": ["GET /health"],
        "spanNameSearches": ["cart"],
        "nameSearchText": "cart",
        "statusMessages": ["sold out", "timeout"],
        "statusMessageSearchText": "sold",
        "traceIds": ["trace-1"],
        "spanIds": ["span-1"],
        "hasException": true,
        "exceptionScope": { "fingerprint": "sold-out" },
        "minDurationNano": 1,
        "maxDurationNano": 2,
        "exactDurationNano": 3,
        "atLeastDurationNano": 4,
        "atMostDurationNano": 5,
    }))?;
    let sent = filters_the_page_sends()?;
    let known: BTreeSet<String> = values.keys().cloned().collect();
    assert_eq!(
        sent, known,
        "the page sends other filters than this test has values for: teach the routes the new ones"
    );

    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    for (path, more) in [
        (HISTOGRAM, json!({})),
        (FACETS, json!({ "facetKeys": ["hasException"] })),
        (ANALYTICS, json!({ "chartType": "timeseries" })),
        (
            ANALYTICS,
            json!({ "chartType": "toplist", "groupBy": ["name"] }),
        ),
        (
            ANALYTICS,
            json!({ "chartType": "table", "groupBy": ["name"] }),
        ),
        (SESSIONS, json!({})),
    ] {
        let statement_of = |body: Value| {
            let (mock, router) = (&mock, &router);
            async move {
                let (status, answer) = ask(router, path, &body).await?;
                assert_eq!(status, StatusCode::OK, "{path} {body}: {answer}");
                let statement = mock.last_request().ok_or("no statement")?;
                Ok::<_, Box<dyn std::error::Error>>(inlined_statement(&statement))
            }
        };
        let without = statement_of(more.clone()).await?;
        for (filter, value) in &values {
            let mut body = more.clone();
            body[filter] = value.clone();
            assert_ne!(
                statement_of(body).await?,
                without,
                "{path} {more} does not read {filter}"
            );
        }
    }
    Ok(())
}
