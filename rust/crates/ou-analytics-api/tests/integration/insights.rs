//! The Insights tabs of the Traces and the Metrics Explorer describe the whole time range, however
//! much was sent in it, and say so where they describe a part of it (#20420). The first two tests
//! are on a real ClickHouse server (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`).

use crate::common::{
    inlined_statement, ndjson, owner_headers, send_json, telemetry_row, HeaderCallers,
    MockClickHouse, TEST_SERVICE_ID,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, NaiveDateTime, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Value};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const TRACES: &str = "/telemetry/traces/insights";
const METRICS: &str = "/telemetry/metrics/insights";

/// Sends more in the last minute of the hour than a list of spans or of points holds.
const BUSY: &str = TEST_SERVICE_ID;
const ROWS_OF_BUSY: i64 = 5_500;
/// Sent a little when the hour began.
const EARLY: &str = "33333333-3333-4000-8000-000000000002";
const OTHER: &str = "33333333-3333-4000-8000-000000000003";

const TOO_LARGE: &str = "Code: 158. DB::Exception: Limit for rows. (TOO_MANY_ROWS)";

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

fn with(mut of: Value, more: &Value) -> Value {
    if let (Some(of), Some(more)) = (of.as_object_mut(), more.as_object()) {
        of.extend(more.clone());
    }
    of
}

/// A span that began at `second` and took `milliseconds`.
fn span(second: i64, milliseconds: i64, more: Value) -> Result<Value, chrono::ParseError> {
    let at = at(second)?;
    let time = at.format("%Y-%m-%d %H:%M:%S").to_string();
    let span = json!({
        "startTime": time,
        "endTime": time,
        "startTimeUnixNano": at.timestamp_nanos_opt(),
        "durationUnixNano": milliseconds * 1_000_000,
    });
    Ok(telemetry_row(at, with(span, &more)))
}

/// A point of the metric `name` that `service` sent at `second`.
fn point(service: &str, second: i64, name: &str, more: Value) -> Result<Value, chrono::ParseError> {
    let point = json!({
        "primaryEntityId": service,
        "name": name,
        "metricPointType": "Gauge",
        "value": second,
    });
    Ok(telemetry_row(at(second)?, with(point, &more)))
}

/// What the tab at `path` is told of the hour from ten o'clock on.
async fn ask(
    router: &Router,
    path: &str,
    more: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    ask_as(router, &owner_headers(), path, more).await
}

async fn ask_as(
    router: &Router,
    headers: &[(&str, &str)],
    path: &str,
    more: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let hour = json!({ "startTime": "2026-05-14T10:00:00Z", "endTime": "2026-05-14T11:00:00Z" });
    let asked = Some(with(hour, &more));
    let (status, answer) = send_json(router, Method::POST, path, headers, asked).await?;
    Ok((status, serde_json::from_str(&answer)?))
}

/// A person who may read what one service sent, and no more.
fn reader_of_early() -> Vec<(&'static str, &'static str)> {
    let mut headers = owner_headers().to_vec();
    headers.push(("x-ou-readable-ids", EARLY));
    headers
}

/// `field` of each of the entries of `list`.
fn each<'a>(list: &'a Value, field: &str) -> Vec<&'a Value> {
    let entries = list.as_array().map(Vec::as_slice).unwrap_or_default();
    entries.iter().map(|entry| &entry[field]).collect()
}

fn seconds(nanoseconds: &Value) -> Option<f64> {
    let nanoseconds = nanoseconds.as_f64()?;
    Some((nanoseconds / 1_000_000.0).round() / 1_000.0)
}

async fn traces_of_the_hour(clickhouse: &ClickHouseClient) -> TestResult {
    let mut spans = Vec::new();
    for n in 0..ROWS_OF_BUSY {
        spans.push(span(
            3_540 + n % 60,
            1,
            json!({
                "primaryEntityId": BUSY,
                "traceId": format!("busy-{}", n / 5),
                "spanId": format!("busy-{n}"),
                "isRootSpan": n % 5 == 0,
                "name": "GET /",
            }),
        )?);
    }
    for n in 0..10 {
        let trace = format!("early-{n}");
        spans.push(span(
            60 + 10 * n,
            1_000 * (n + 1),
            json!({
                "primaryEntityId": EARLY,
                "traceId": trace,
                "spanId": "root",
                "isRootSpan": true,
                // The last has none.
                "name": (n < 9).then_some("POST /checkout"),
                "statusCode": 1,
            }),
        )?);
        // By its own clock, the card service began before it was called.
        spans.push(span(
            59 + 10 * n,
            100,
            json!({
                "primaryEntityId": EARLY,
                "traceId": trace,
                "spanId": "card",
                "parentSpanId": "root",
                "name": "charge card",
                "statusCode": if n < 4 { 2 } else { 1 },
            }),
        )?);
    }
    // The root of the first trace was never sent. The second left a job behind. The last span is
    // of no trace.
    for (second, milliseconds, trace, span_id, is_root, name) in [
        (5, 20_000, "rootless", "orders", false, "SELECT orders"),
        (6, 30_000, "rootless", "items", false, "SELECT items"),
        (10, 200, "job", "root", true, "POST /orders"),
        (11, 60_000, "job", "mail", false, "send e-mails"),
        (12, 90_000, "", "alone", false, "tidy up"),
    ] {
        spans.push(span(
            second,
            milliseconds,
            json!({
                "primaryEntityId": OTHER,
                "traceId": trace,
                "spanId": span_id,
                "isRootSpan": is_root,
                "name": name,
            }),
        )?);
    }
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;
    Ok(())
}

#[tokio::test]
async fn the_traces_tab_counts_every_service_that_sent_spans_in_the_time_range() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["SpanItemV3"]).await?);
    traces_of_the_hour(&clickhouse).await?;
    let router = router(clickhouse);

    let (status, said) = ask(&router, TRACES, json!({})).await?;
    assert_eq!(status, StatusCode::OK, "{said}");
    assert_eq!(said["isWholeRange"], json!(true), "{said}");
    let services = &said["services"];
    assert_eq!(each(services, "serviceId"), [BUSY, EARLY, OTHER]);
    assert_eq!(each(services, "requestCount"), [1_100, 10, 3]);
    assert_eq!(each(services, "errorCount"), [0, 4, 0]);
    // Of ten spans of 0.1 seconds, and one of each second from the first to the tenth.
    assert_eq!(seconds(&services[1]["p50DurationNano"]), Some(0.55));
    assert_eq!(seconds(&services[1]["p95DurationNano"]), Some(9.05));
    for of_all in ["p50DurationNano", "p95DurationNano", "p99DurationNano"] {
        assert_eq!(seconds(&said[of_all]), Some(0.001), "{of_all}: {said}");
    }

    // A trace is told by its root, whichever of its spans failed, came first or took longest.
    let failed = &said["recentErrors"];
    assert_eq!(
        each(failed, "traceId"),
        ["early-3", "early-2", "early-1", "early-0"]
    );
    assert_eq!(
        failed[0],
        json!({
            "traceId": "early-3",
            "name": "POST /checkout",
            "serviceId": EARLY,
            "startTime": "2026-05-14T10:01:30.000Z",
            "statusCode": 2,
            "durationNano": 4_000_000_000.0,
        })
    );
    // Without its root, a trace is told by its first span, and took as long as its longest.
    let slowest = &said["slowest"];
    assert_eq!(
        each(slowest, "traceId"),
        ["rootless", "early-9", "early-8", "early-7", "early-6", "early-5", "early-4", "early-3"]
    );
    assert_eq!(slowest[0]["name"], json!("SELECT orders"));
    assert_eq!(slowest[0]["startTime"], json!("2026-05-14T10:00:05.000Z"));
    assert_eq!(seconds(&slowest[0]["durationNano"]), Some(30.0));
    assert_eq!(seconds(&slowest[1]["durationNano"]), Some(10.0));
    assert_eq!(slowest[1]["statusCode"], json!(1));
    assert_eq!(slowest[1]["name"], json!(""));

    let (_, scoped) = ask(&router, TRACES, json!({ "serviceIds": [EARLY] })).await?;
    assert_eq!(each(&scoped["services"], "serviceId"), [EARLY]);
    assert_eq!(seconds(&scoped["p95DurationNano"]), Some(9.05), "{scoped}");
    assert_eq!(scoped["slowest"][0]["traceId"], json!("early-9"));
    let (_, theirs) = ask_as(&router, &reader_of_early(), TRACES, json!({})).await?;
    assert_eq!(theirs, scoped);
    Ok(())
}

#[tokio::test]
async fn the_metrics_tab_names_every_metric_that_was_sent_in_the_time_range() -> TestResult {
    let tables = ["MetricItemV3", "MetricItemAggMV1m", "MetricItemAggMV1m_mv"];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let mut points = Vec::new();
    for n in 0..ROWS_OF_BUSY {
        let name = if n % 2 == 0 {
            "cpu.time"
        } else {
            "memory.used"
        };
        points.push(point(BUSY, 3_540 + n % 60, name, json!({ "value": n }))?);
    }
    let north = json!({ "attributes": { "shop": "north" } });
    points.push(point(EARLY, 70, "orders.placed", json!({}))?);
    points.push(point(EARLY, 71, "orders.failed", north.clone())?);
    points.push(point(EARLY, 72, "orders.value", json!({}))?);
    points.push(point(EARLY, -600, "orders.sent.before", north.clone())?);
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", ndjson(&points).as_bytes())
        .await?;
    let router = router(clickhouse);

    let of_early = |names: Value| json!([{ "serviceId": EARLY, "metricNames": names }]);
    for (asked, services) in [
        (
            json!({}),
            json!([
                { "serviceId": BUSY, "metricNames": ["cpu.time", "memory.used"] },
                {
                    "serviceId": EARLY,
                    "metricNames": ["orders.failed", "orders.placed", "orders.value"],
                },
            ]),
        ),
        (
            json!({ "serviceIds": [EARLY] }),
            of_early(json!(["orders.failed", "orders.placed", "orders.value"])),
        ),
        (
            json!({ "metricNames": ["Orders.Placed"] }),
            of_early(json!(["orders.placed"])),
        ),
        // Only the points know their attributes.
        (north, of_early(json!(["orders.failed"]))),
    ] {
        let (status, said) = ask(&router, METRICS, asked.clone()).await?;
        assert_eq!(status, StatusCode::OK, "{asked}: {said}");
        assert_eq!(
            said,
            json!({
                "startTime": "2026-05-14T10:00:00.000Z",
                "isWholeRange": true,
                "services": services,
            }),
            "{asked}"
        );
    }
    let (_, theirs) = ask_as(&router, &reader_of_early(), METRICS, json!({})).await?;
    assert_eq!(each(&theirs["services"], "serviceId"), [EARLY], "{theirs}");
    Ok(())
}

/// The time range that `statement` reads.
fn window_of(statement: &str) -> Option<(NaiveDateTime, NaiveDateTime)> {
    let after = |comparison: &str| {
        let (_, value) = statement.split_once(comparison)?;
        NaiveDateTime::parse_from_str(value.get(..19)?, "%Y-%m-%d %H:%M:%S").ok()
    };
    Some((after(" >= ")?, after(" <= ")?))
}

#[tokio::test]
async fn of_a_range_that_is_too_large_the_newest_part_is_described() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    for path in [TRACES, METRICS] {
        // Where the newest part has nothing in it, what lies before it is read.
        for (sent, since) in [
            (at(50 * 60)?, "2026-05-14T10:45:00.000Z"),
            (at(20 * 60)?, "2026-05-14T10:18:59.062Z"),
        ] {
            mock.set_responder(move |request| {
                let statement = inlined_statement(request);
                let Some((start, end)) = window_of(&statement) else {
                    return (500, format!("reads no time range: {statement}"));
                };
                if end - start > Duration::minutes(20) {
                    return (500, TOO_LARGE.to_string());
                }
                let is_sent_in_it = (start..=end).contains(&sent.naive_utc());
                let of_services =
                    statement.contains(" AS requests") || statement.contains(" AS names");
                let row = json!({
                    "primaryEntityId": EARLY,
                    "requests": 1,
                    "names": ["orders.placed"],
                });
                let rows = vec![row; usize::from(is_sent_in_it && of_services)];
                (200, ndjson(&rows))
            });
            let (status, said) = ask(&router, path, json!({})).await?;
            assert_eq!(status, StatusCode::OK, "{path}: {said}");
            assert_eq!(said["isWholeRange"], json!(false), "{path}: {said}");
            assert_eq!(said["startTime"], json!(since), "{path}: {said}");
            assert_eq!(each(&said["services"], "serviceId"), [EARLY], "{path}");
        }

        // A range that was read whole and has nothing in it.
        mock.set_responder(|_| (200, String::new()));
        let (_, said) = ask(&router, path, json!({})).await?;
        assert_eq!(said["isWholeRange"], json!(true), "{path}: {said}");
        assert_eq!(said["services"], json!([]), "{path}: {said}");

        mock.set_responder(|_| (500, TOO_LARGE.to_string()));
        let (status, said) = ask(&router, path, json!({})).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {said}");
        assert!(said.to_string().contains("shorter time range"), "{said}");
    }
    Ok(())
}
