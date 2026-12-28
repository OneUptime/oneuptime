//! The charts, tables and top lists of logs and spans, and what their fields name (#16952,
//! #17236), on a real ClickHouse server (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`). The numbers are those of Node's
//! `LogAggregationService` and `TraceAggregationService` for the same rows.

use crate::common::{
    ndjson, owner_headers, send_json, telemetry_row, HeaderCallers, MockClickHouse,
    TEST_SERVICE_ID, TEST_TENANT_ID,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Map, Value};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A field of the rows, and what they hold in it.
type Field<'a> = (&'a str, &'a str);

const LOGS: &str = "/telemetry/logs/analytics";
const SPANS: &str = "/telemetry/traces/analytics";

fn router(clickhouse: ClickHouseClient) -> Router {
    analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse,
        Arc::new(HeaderCallers),
    )))
}

/// A row with these attributes, `second` seconds after ten o'clock.
fn row(second: i64, attributes: Value, more: Value) -> Result<Value, chrono::ParseError> {
    let at = "2026-05-14T10:00:00Z".parse::<DateTime<Utc>>()? + Duration::seconds(second);
    let keys: Vec<&String> = attributes
        .as_object()
        .into_iter()
        .flat_map(Map::keys)
        .collect();
    let time = at.format("%Y-%m-%d %H:%M:%S").to_string();
    let mut row = telemetry_row(
        at,
        json!({ "attributes": attributes, "attributeKeys": keys, "startTime": time,
            "endTime": time }),
    );
    if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
        row.extend(more.clone());
    }
    Ok(row)
}

/// What a route answers of the hour from ten o'clock on.
async fn ask(
    router: &Router,
    path: &str,
    asked: &Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let mut body = json!({
        "startTime": "2026-05-14T10:00:00Z",
        "endTime": "2026-05-14T10:59:59Z",
        "bucketSizeInMinutes": 60,
    });
    if let (Some(body), Some(asked)) = (body.as_object_mut(), asked.as_object()) {
        body.extend(asked.clone());
    }
    let (status, answer) =
        send_json(router, Method::POST, path, &owner_headers(), Some(body)).await?;
    Ok((status, serde_json::from_str(&answer)?))
}

/// The rows of a chart, each as the values of its fields and then its number.
async fn lines(
    router: &Router,
    path: &str,
    asked: Value,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let (status, answer) = ask(router, path, &asked).await?;
    assert_eq!(status, StatusCode::OK, "{path} {asked}: {answer}");
    let measured = if path == SPANS && asked["chartType"] != "table" {
        ["metricValue", "value"]
    } else {
        ["count", "count"]
    };
    Ok(answer["data"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| {
            let mut line: Vec<String> = row["groupValues"]
                .as_object()
                .into_iter()
                .flat_map(Map::values)
                .chain((asked["chartType"] == "toplist").then(|| &row["value"]))
                .map(|value| value.as_str().unwrap_or("(no text)").to_string())
                .collect();
            let number = measured
                .iter()
                .find_map(|name| row[name].as_f64())
                .unwrap_or(f64::NAN);
            // A percentile is worked out in between two values.
            line.push(((number * 1000.0).round() / 1000.0).to_string());
            line.join(" ")
        })
        .collect())
}

/// 120 logs of an hour: twenty with a `duration_ms` from 100 to 157, some with one that is no
/// number, most with none.
fn shop_logs() -> Result<Vec<Value>, chrono::ParseError> {
    let mut logs = Vec::new();
    for second in 0..120 {
        let severity = if second % 4 == 3 { "Error" } else { "Info" };
        let mut attributes = json!({});
        if second < 80 && second % 4 == 0 {
            attributes["duration_ms"] = json!((100 + second / 4 * 3).to_string());
        }
        if second % 4 == 1 {
            let user = ["ada", "bo", "cy"][usize::try_from(second / 4 % 3).unwrap_or(0)];
            attributes["user.id"] = json!(user);
            attributes["plan"] = json!("pro");
        }
        if second == 2 {
            attributes["plan"] = json!("free");
        }
        for (at, no_number) in [
            (82, "n/a"),
            (86, "12ms"),
            (90, "nan"),
            (94, "inf"),
            (98, ""),
        ] {
            if second == at {
                attributes["duration_ms"] = json!(no_number);
            }
        }
        logs.push(row(
            second,
            attributes,
            json!({ "severityText": severity, "body": "paid" }),
        )?);
    }
    Ok(logs)
}

#[tokio::test]
async fn a_number_of_an_attribute_is_read_of_the_logs_that_have_it() -> TestResult {
    let (_db, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3", "SpanItemV3"]).await?);
    let logs = shop_logs()?;
    let spans: Vec<Value> = logs
        .iter()
        .map(|log| {
            let mut span = log.clone();
            span["name"] = json!("pay");
            span["durationUnixNano"] = json!(2_000_000);
            span
        })
        .collect();
    for (table, rows) in [("LogItemV3", &logs), ("SpanItemV3", &spans)] {
        clickhouse
            .insert_json_each_row_bytes(table, ndjson(rows).as_bytes())
            .await?;
    }
    let router = router(clickhouse);

    for (aggregation, value) in [
        ("avg", "128.5"),
        ("min", "100"),
        ("max", "157"),
        ("sum", "2570"),
        ("p50", "128.5"),
        ("p90", "151.3"),
        ("p95", "154.15"),
        ("p99", "156.43"),
    ] {
        let of_duration = json!({ "aggregation": aggregation, "aggregationField": "duration_ms" });
        let mut asked = of_duration.clone();
        assert_eq!(
            lines(&router, LOGS, asked.clone()).await?,
            [value],
            "{asked}"
        );
        // No error log has a duration, so there is no group of them.
        asked["groupBy"] = json!(["severityText"]);
        for chart in ["timeseries", "table", "toplist"] {
            asked["chartType"] = json!(chart);
            assert_eq!(
                lines(&router, LOGS, asked.clone()).await?,
                [format!("Info {value}")],
                "{asked}"
            );
        }
        // Nor a bar where no log has one.
        let mut asked = of_duration;
        asked["bucketSizeInMinutes"] = json!(1);
        assert_eq!(
            lines(&router, LOGS, asked.clone()).await?.len(),
            2,
            "{asked}"
        );
        asked["attributes"] = json!({ "plan": "free" });
        assert_eq!(
            lines(&router, LOGS, asked.clone()).await?,
            Vec::<String>::new(),
            "{asked}"
        );
    }

    for (asked, found) in [
        // Three users, and logs of nobody, who is no fourth.
        (
            json!({ "aggregation": "unique", "aggregationField": "user.id" }),
            &["3"][..],
        ),
        (
            json!({ "aggregation": "unique", "aggregationField": "severityText" }),
            &["2"],
        ),
        // Of nothing in particular, the logs.
        (json!({ "aggregation": "unique" }), &["120"]),
        // The logs without a plan are no plan, and take no place in the list.
        (
            json!({ "chartType": "toplist", "groupBy": ["plan"] }),
            &["pro 30", "free 1"],
        ),
        (
            json!({ "chartType": "toplist", "groupBy": ["plan"], "limit": 1 }),
            &["pro 30"],
        ),
        // Numbers are text in the settings of a dashboard's widget.
        (
            json!({ "chartType": "toplist", "groupBy": ["plan"], "limit": "1" }),
            &["pro 30"],
        ),
        (
            json!({ "chartType": "toplist", "groupBy": ["plan"], "limit": -3 }),
            &["pro 30"],
        ),
        // A table has a row for them.
        (
            json!({ "chartType": "table", "groupBy": ["plan"] }),
            &[" 89", "pro 30", "free 1"],
        ),
    ] {
        assert_eq!(lines(&router, LOGS, asked.clone()).await?, found, "{asked}");
    }
    for (asked, found) in [
        (
            json!({ "chartType": "toplist", "groupBy": ["plan"] }),
            &["pro 30", "free 1"][..],
        ),
        (
            json!({ "chartType": "toplist", "groupBy": ["plan"], "limit": 1 }),
            &["pro 30"],
        ),
        (
            json!({ "metric": "avgDuration", "groupBy": ["plan"] }),
            &["free 2", "pro 2"],
        ),
    ] {
        let mut found_lines = lines(&router, SPANS, asked.clone()).await?;
        if asked["chartType"] != "toplist" {
            found_lines.sort();
        }
        assert_eq!(found_lines, found, "{asked}");
    }

    // Ten rows, unless more are asked for.
    for (path, chart) in [
        (LOGS, "toplist"),
        (LOGS, "table"),
        (SPANS, "toplist"),
        (SPANS, "table"),
    ] {
        for (limit, rows) in [(json!(null), 10), (json!(20), 20), (json!(5000), 25)] {
            let asked = json!({ "chartType": chart, "groupBy": ["duration_ms"], "limit": limit });
            let found = lines(&router, path, asked.clone()).await?;
            // The table of the logs has a row for those without it too, and one for the empty text.
            let all = match (path, chart) {
                (LOGS, "table") | (SPANS, "table") if rows == 25 => 25,
                _ => rows.min(24),
            };
            assert_eq!(found.len(), all, "{path} {asked}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_chart_nobody_can_draw_is_refused_with_its_reason() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let needs_a_field = "A sum, an average, a minimum, a maximum or a percentile reads a numeric log attribute. Set aggregationField to its key, such as duration_ms.";
    let no_number = "A sum, an average, a minimum, a maximum or a percentile reads a numeric log attribute, such as duration_ms. A log's severity, service, trace and span hold no number.";
    for (path, asked, refusal) in [
        (LOGS, json!({ "chartType": "pie" }), "Invalid chartType"),
        (LOGS, json!({ "chartType": 5 }), "Invalid chartType"),
        (
            LOGS,
            json!({ "aggregation": "median" }),
            "Invalid aggregation",
        ),
        (LOGS, json!({ "aggregation": "avg" }), needs_a_field),
        (
            LOGS,
            json!({ "aggregation": "p95", "aggregationField": "severityText" }),
            no_number,
        ),
        (
            LOGS,
            json!({ "aggregation": "max", "aggregationField": "hostId" }),
            no_number,
        ),
        (
            LOGS,
            json!({ "chartType": "toplist" }),
            "groupBy with at least one dimension is required for top list",
        ),
        (
            LOGS,
            json!({ "chartType": "table", "groupBy": [] }),
            "groupBy with at least one dimension is required for table",
        ),
        (
            LOGS,
            json!({ "groupBy": ["a", "b", "c"] }),
            "groupBy supports at most 2 dimensions",
        ),
        (SPANS, json!({ "chartType": "pie" }), "Invalid chartType"),
        (SPANS, json!({ "metric": "errorRate" }), "Invalid metric"),
        (SPANS, json!({ "metric": "requestRate" }), "Invalid metric"),
        (
            SPANS,
            json!({ "chartType": "toplist" }),
            "groupBy with at least one dimension is required for top list",
        ),
        (
            SPANS,
            json!({ "chartType": "table" }),
            "groupBy with at least one dimension is required for table",
        ),
        (
            SPANS,
            json!({ "chartType": "table", "groupBy": ["a", "b", "c"] }),
            "groupBy supports at most 2 dimensions",
        ),
    ] {
        let (status, answer) = ask(&router, path, &asked).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path} {asked}: {answer}");
        assert_eq!(answer["message"], refusal, "{path} {asked}");
    }
    assert_eq!(mock.request_count(), 0);
    Ok(())
}

/// A shop's own attributes may be called like OneUptime's columns.
#[tokio::test]
async fn a_field_is_an_attribute_unless_the_pages_offer_the_column() -> TestResult {
    let tables = ["LogItemV3", "SpanItemV3", "ExceptionItemV3", "MetricItemV3"];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let ids = json!({ "traceId": "t-1", "spanId": "s-1", "primaryEntityType": "OpenTelemetry" });
    let with_ids = |more: Value| {
        let mut row = ids.clone();
        if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
            row.extend(more.clone());
        }
        row
    };
    for (table, attributes, more) in [
        (
            "LogItemV3",
            json!({ "sessionId": "c-4711", "body": "paid", "time": "noon", "flags": "red" }),
            json!({ "severityText": "Info", "body": "the whole line", "sessionId": "replay-1" }),
        ),
        (
            "SpanItemV3",
            json!({ "events": "sale", "links": "shop", "sessionId": "c-4711", "traceState": "on" }),
            json!({ "name": "pay", "kind": "SPAN_KIND_SERVER", "statusCode": 2,
                "parentSpanId": "s-0", "isRootSpan": true, "isEntrySpan": true,
                "hasException": true,
                "sessionId": "replay-1" }),
        ),
        (
            "ExceptionItemV3",
            json!({ "message": "sold out", "sessionId": "c-4711" }),
            json!({ "exceptionType": "PayError", "environment": "live", "fingerprint": "f-1",
                "escaped": true, "release": "1.2", "message": "the whole message" }),
        ),
        (
            "MetricItemV3",
            json!({ "count": "many", "value": "high", "sum": "all" }),
            json!({ "name": "carts", "value": 1.0 }),
        ),
    ] {
        clickhouse
            .insert_json_each_row_bytes(
                table,
                ndjson(&[
                    row(1, attributes.clone(), with_ids(more.clone()))?,
                    row(2, attributes, with_ids(more))?,
                ])
                .as_bytes(),
            )
            .await?;
    }
    let router = router(clickhouse);
    let service = TEST_SERVICE_ID;

    // The attribute, though a column has its name; and the columns the pages offer.
    let fields: [(&str, &str, &[Field<'_>]); 4] = [
        (
            "/telemetry/logs/facets",
            LOGS,
            &[
                ("sessionId", "c-4711"),
                ("body", "paid"),
                ("time", "noon"),
                ("flags", "red"),
                ("severityText", "Info"),
                ("primaryEntityId", service),
                ("traceId", "t-1"),
                ("spanId", "s-1"),
            ],
        ),
        (
            "/telemetry/traces/facets",
            SPANS,
            &[
                ("events", "sale"),
                ("links", "shop"),
                ("sessionId", "c-4711"),
                ("traceState", "on"),
                ("primaryEntityId", service),
                ("traceId", "t-1"),
                ("spanId", "s-1"),
                ("parentSpanId", "s-0"),
                ("name", "pay"),
                ("kind", "SPAN_KIND_SERVER"),
                ("statusCode", "2"),
                ("isRootSpan", "true"),
                ("isEntrySpan", "true"),
                ("hasException", "true"),
            ],
        ),
        (
            "/telemetry/exceptions/facets",
            "",
            &[
                ("message", "sold out"),
                ("sessionId", "c-4711"),
                ("primaryEntityId", service),
                ("exceptionType", "PayError"),
                ("environment", "live"),
                ("fingerprint", "f-1"),
                ("traceId", "t-1"),
                ("spanId", "s-1"),
                ("escaped", "true"),
                ("release", "1.2"),
            ],
        ),
        (
            "/telemetry/metrics/facets",
            "",
            &[
                ("count", "many"),
                ("value", "high"),
                ("sum", "all"),
                ("primaryEntityId", service),
                ("name", "carts"),
            ],
        ),
    ];
    for (facets, analytics, fields) in fields {
        for (field, value) in fields {
            let asked = json!({ "facetKeys": [field] });
            let (status, answer) = ask(&router, facets, &asked).await?;
            assert_eq!(status, StatusCode::OK, "{facets} {field}: {answer}");
            let mut counts = json!([{ "value": value, "count": 2 }]);
            if ["isRootSpan", "isEntrySpan", "hasException"].contains(field) {
                // Those without it are counted too.
                counts = json!([counts[0], { "value": "false", "count": 0 }]);
            }
            assert_eq!(answer["facets"][field], counts, "{facets} {field}");
            if analytics.is_empty() {
                continue;
            }
            for chart in ["timeseries", "table", "toplist"] {
                let asked = json!({ "chartType": chart, "groupBy": [field] });
                assert_eq!(
                    lines(&router, analytics, asked).await?,
                    [format!("{value} 2")],
                    "{analytics} {chart} {field}"
                );
            }
        }
    }
    // One session of the shop's, not one session replay.
    let asked = json!({ "aggregation": "unique", "aggregationField": "sessionId" });
    assert_eq!(lines(&router, LOGS, asked).await?, ["1"]);
    let asked = json!({ "facetKeys": ["body"], "facetSearchText": { "body": "whole line" } });
    let (_, answer) = ask(&router, "/telemetry/logs/facets", &asked).await?;
    assert_eq!(answer["facets"]["body"], json!([]));
    Ok(())
}

/// Hosts, clusters and applications send logs too, and some logs name nothing that sent them:
/// these are filed under the project.
#[tokio::test]
async fn logs_are_charted_by_everything_that_sent_them() -> TestResult {
    const HOST: &str = "55555555-0000-4000-8000-000000000001";
    const CLUSTER: &str = "55555555-0000-4000-8000-000000000002";
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let mut logs = Vec::new();
    for (sender, kind, severity, count) in [
        (HOST, "Host", "Error", 3),
        (HOST, "Host", "Info", 1),
        (TEST_SERVICE_ID, "OpenTelemetry", "Info", 2),
        (TEST_SERVICE_ID, "OpenTelemetry", "Error", 1),
        (CLUSTER, "KubernetesCluster", "Warning", 2),
        (TEST_TENANT_ID, "Unknown", "Info", 1),
    ] {
        for _ in 0..count {
            let columns = json!({ "primaryEntityId": sender, "primaryEntityType": kind,
                "severityText": severity, "body": "disk is full" });
            logs.push(row(i64::try_from(logs.len())?, json!({}), columns)?);
        }
    }
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", ndjson(&logs).as_bytes())
        .await?;
    let router = router(clickhouse);

    let by_sender = [
        format!("{HOST} 4"),
        format!("{TEST_SERVICE_ID} 3"),
        format!("{CLUSTER} 2"),
        format!("{TEST_TENANT_ID} 1"),
    ];
    let asked = json!({ "chartType": "toplist", "groupBy": ["primaryEntityId"] });
    assert_eq!(lines(&router, LOGS, asked).await?, by_sender);
    let asked = json!({ "chartType": "timeseries", "groupBy": ["primaryEntityId"] });
    let mut drawn = lines(&router, LOGS, asked).await?;
    drawn.sort_by_key(|line| by_sender.iter().position(|sender| sender == line));
    assert_eq!(drawn, by_sender);
    // What Logs Insights asks for.
    let asked = json!({ "chartType": "table", "groupBy": ["primaryEntityId", "severityText"] });
    let mut sources = lines(&router, LOGS, asked).await?;
    sources.sort();
    assert_eq!(
        sources,
        [
            format!("{TEST_TENANT_ID} Info 1"),
            format!("{TEST_SERVICE_ID} Error 1"),
            format!("{TEST_SERVICE_ID} Info 2"),
            format!("{HOST} Error 3"),
            format!("{HOST} Info 1"),
            format!("{CLUSTER} Warning 2"),
        ]
    );
    // One host's logs.
    let asked = json!({ "chartType": "toplist", "groupBy": ["primaryEntityId"],
        "resourceFilters": { "hostId": [HOST] } });
    assert_eq!(lines(&router, LOGS, asked).await?, by_sender[..1]);
    // By a kind, those of its resources.
    let asked = json!({ "chartType": "toplist", "groupBy": ["kubernetesClusterId"] });
    assert_eq!(lines(&router, LOGS, asked).await?, by_sender[2..3]);

    // The filter by service offers services.
    let asked = json!({ "facetKeys": ["primaryEntityId"] });
    let (_, sidebar) = ask(&router, "/telemetry/logs/facets", &asked).await?;
    assert_eq!(
        sidebar["facets"]["primaryEntityId"],
        json!([{ "value": TEST_SERVICE_ID, "count": 3 }])
    );
    Ok(())
}
