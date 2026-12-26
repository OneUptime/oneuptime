//! What a query may be written with, on a real ClickHouse server (`OU_TEST_CLICKHOUSE_URL`;
//! skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`): texts and names in quotes in PromQL
//! and in LogQL, what the selector of a log query has to ask for (#17233), durations (#17572), and
//! the values of a label that several attributes make (#17573).

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Utc};
use ou_analytics_api::promql_loki::LabelMap;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Value};

use crate::common::{ndjson, owner_headers, send_json, telemetry_row, HeaderCallers};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// 2026-05-14 10:00:00, in seconds: when everything was sent.
const SENT: i64 = 1_778_752_800;

fn router(clickhouse: ClickHouseClient) -> Router {
    analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse,
        Arc::new(HeaderCallers),
    )))
}

/// Stores a point of each metric: its name, its attributes and its value.
async fn store_metrics(
    clickhouse: &ClickHouseClient,
    metrics: &[(&str, Value, u32)],
) -> TestResult {
    let at = DateTime::<Utc>::from_timestamp(SENT, 0).ok_or("a time")?;
    let rows: Vec<Value> = metrics
        .iter()
        .map(|(name, attributes, value)| {
            let row = json!({
                "name": name,
                "metricPointType": "Gauge",
                "attributes": attributes,
                "value": value,
            });
            telemetry_row(at, row)
        })
        .collect();
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", ndjson(&rows).as_bytes())
        .await?;
    Ok(())
}

/// What PromQL answers `query` at the time everything was sent: the labels and the value of each
/// series, without its name, or the refusal.
async fn told(router: &Router, query: &str) -> Result<String, Box<dyn std::error::Error>> {
    let (status, answer) = send_json(
        router,
        Method::POST,
        "/prometheus/api/v1/query",
        &owner_headers(),
        Some(json!({ "query": query, "time": SENT })),
    )
    .await?;
    let answer: Value = serde_json::from_str(&answer)?;
    if status != StatusCode::OK {
        let refusal = answer["error"].as_str().unwrap_or_default();
        return Ok(format!("{} {refusal}", status.as_u16()));
    }
    let mut found = Vec::new();
    for series in answer["data"]["result"].as_array().into_iter().flatten() {
        let mut labels: LabelMap = serde_json::from_value(series["metric"].clone())?;
        labels.remove("__name__");
        let labels: Vec<String> = labels
            .iter()
            .map(|(name, value)| format!("{name}={value}"))
            .collect();
        let value = series["value"][1].as_str().unwrap_or_default();
        found.push(format!("{} {value}", labels.join(" ")).trim().to_string());
    }
    found.sort_unstable();
    Ok(found.join(", "))
}

#[tokio::test]
async fn a_promql_query_has_its_texts_and_names_in_quotes() -> TestResult {
    let tables = ["MetricItemV3", "MutableMetricItem"];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let route = |route: &str, more: (&str, &str)| json!({ "http.route": route, more.0: more.1 });
    store_metrics(
        &clickhouse,
        &[
            (
                "http.requests",
                route("/checkout", ("city", "\u{c5}rhus")),
                3,
            ),
            ("http.requests", route("/pay", ("city", "Oslo")), 5),
            (
                "route.limit",
                route("/checkout", ("route.owner", "shop")),
                10,
            ),
            ("route.limit", route("/pay", ("route.owner", "bank")), 20),
        ],
    )
    .await?;
    let router = router(clickhouse);

    let left = "http_route=/checkout 7, http_route=/pay 15";
    let owned = "city=Oslo http_route=/pay route_owner=bank 100, \
                 city=\u{c5}rhus http_route=/checkout route_owner=shop 30";
    for (query, found) in [
        // The documentation's example.
        (r#"sum({"http.requests", "http.route"="/checkout"})"#, "3"),
        (r"sum({`http.requests`, 'http.route'=~`/p\w+`})", "5"),
        // Each of these is the letter Å, and a slash.
        (r#"sum(http_requests{city="\u00c5rhus"})"#, "3"),
        (r#"sum(http_requests{city="\U000000c5rhus"})"#, "3"),
        (r#"sum(http_requests{city="\xc3\x85rhus"})"#, "3"),
        (r#"sum(http_requests{city="\303\205rhus"})"#, "3"),
        (r#"sum(http_requests{http_route="\x2fpay"})"#, "5"),
        (r#"sum(http_requests{http_route='\057pay'})"#, "5"),
        (r#"sum(http_requests{city=~"\\w+"})"#, "5"),
        // Names in quotes among labels.
        (
            r#"sum by ("http.route") (http_requests)"#,
            "http_route=/checkout 3, http_route=/pay 5",
        ),
        (
            r#"sum(http_requests) by ('http.route', city)"#,
            "city=Oslo http_route=/pay 5, city=\u{c5}rhus http_route=/checkout 3",
        ),
        (
            r#"sum without ("http.route") (http_requests)"#,
            "city=Oslo 5, city=\u{c5}rhus 3",
        ),
        (r#"route_limit - on ("http.route") http_requests"#, left),
        (
            r#"route_limit - ignoring ("route.owner", city) http_requests"#,
            left,
        ),
        (
            r#"http_requests * on ("http.route") group_left ("route.owner") route_limit"#,
            owned,
        ),
        (
            r#"route_limit * on (http_route) group_right ("route.owner") http_requests"#,
            owned,
        ),
        // How many series are kept.
        ("sum(topk(1.9, http_requests))", "5"),
        ("sum(topk(Inf, http_requests))", "8"),
        ("topk(0.5, http_requests)", ""),
        (
            "topk(NaN, http_requests)",
            "422 The number of series topk() keeps is not a number.",
        ),
        // There is no such metric, so its number is none.
        (
            "bottomk(scalar(nothing), http_requests)",
            "422 The number of series bottomk() keeps is not a number.",
        ),
        // What cannot be read.
        (
            r#"http_requests_total{code=~"5\d\d"}"#,
            r#"400 Unknown escape "\d" at position 29. Write a backslash as \\."#,
        ),
        (
            r#"http_requests{city="Oslo}"#,
            "400 The string that starts at position 20 is not closed. End it with \".",
        ),
        (
            r#"{"http.requests", "route.limit"}"#,
            r#"400 The metric name is written twice: "http.requests" and "route.limit". Keep one."#,
        ),
        (
            r#"{"http.requests", __name__="route.limit"}"#,
            r#"400 The metric name is written twice: "http.requests" and "route.limit". Keep one."#,
        ),
        (
            r#"http_requests{"route.limit"}"#,
            r#"400 The metric name is written twice: "http_requests" and "route.limit". Keep one."#,
        ),
    ] {
        assert_eq!(told(&router, query).await?, found, "{query}");
    }
    Ok(())
}

/// The lines a log query finds, or its refusal.
async fn lines(router: &Router, query: &str) -> Result<String, Box<dyn std::error::Error>> {
    let (status, answer) = send_json(
        router,
        Method::POST,
        "/loki/loki/api/v1/query_range",
        &owner_headers(),
        Some(json!({ "query": query, "start": SENT - 60, "end": SENT + 60 })),
    )
    .await?;
    if status != StatusCode::OK {
        return Ok(format!("{} {}", status.as_u16(), answer.trim_end()));
    }
    let answer: Value = serde_json::from_str(&answer)?;
    let streams = answer["data"]["result"].as_array().into_iter().flatten();
    let mut lines: Vec<&str> = streams
        .flat_map(|stream| stream["values"].as_array().into_iter().flatten())
        .filter_map(|line| line[1].as_str())
        .collect();
    lines.sort_unstable();
    Ok(lines.join(", "))
}

const NO_VALUE_ASKED_FOR: &str = "queries require at least one regexp or equality matcher that \
     does not have an empty-compatible value. For instance, app=~\".*\" does not meet this \
     requirement, but app=~\".+\" will";

#[tokio::test]
async fn a_logql_query_has_its_texts_in_quotes_and_asks_for_a_value() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let at = DateTime::<Utc>::from_timestamp(SENT, 0).ok_or("a time")?;
    let rows = [("web", "took 12ms"), ("api", "took dms")].map(|(service, body)| {
        let attributes = json!({ "resource.service.name": service });
        telemetry_row(at, json!({ "body": body, "attributes": attributes }))
    });
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", ndjson(&rows).as_bytes())
        .await?;
    let router = router(clickhouse);

    let nothing_asked =
        |column: u32| format!("400 parse error at line 1, col {column}: {NO_VALUE_ASKED_FOR}");
    let too_large = "a{1000}".repeat(1_000);
    let too_large = format!(r#"{{service_name="web"}} |~ "{too_large}""#);
    for (query, found) in [
        (r#"{service_name=~".+"}"#, "took 12ms, took dms".to_string()),
        (
            r#"{env="", service_name=~".+"} |~ "\\d+ms""#,
            "took 12ms".to_string(),
        ),
        (r"{service_name=~`\w+`} |~ `\d+ms`", "took 12ms".to_string()),
        (
            r#"{service_name="\x61pi"} |= "\u0064ms" or "\061ms""#,
            "took dms".to_string(),
        ),
        (
            r#"{service_name="web"} |~ "\d+ms""#,
            r"400 parse error at line 1, col 26: a string has an escape that is not one: \d."
                .to_string(),
        ),
        (
            "{service_name=\"web\"}\n  |= `took",
            "400 parse error at line 2, col 6: a string has no closing backtick.".to_string(),
        ),
        (r#"{service_name=~".*"}"#, nothing_asked(1)),
        (
            r#"{service_name=~".*", service_name!="web"}"#,
            nothing_asked(1),
        ),
        (r#"{service_name=""}"#, nothing_asked(1)),
        ("{}", nothing_asked(1)),
        (
            r#"sum(count_over_time({service_name=~".*"}[5m]))"#,
            nothing_asked(21),
        ),
        (
            r#"{service_name=~"("}"#,
            "400 parse error at line 1, col 1: \"(\" is not a regular expression the label \
             \"service_name\" can be matched with: a \"(\" in it is not closed."
                .to_string(),
        ),
        (
            r#"{service_name="web"} | logfmt | status=~"5(" or status="404""#,
            "400 parse error at line 1, col 41: \"5(\" is not a regular expression the label \
             \"status\" can be matched with: a \"(\" in it is not closed."
                .to_string(),
        ),
        (
            r#"{service_name="web"} |~ "took" or "ms)""#,
            "400 parse error at line 1, col 35: \"ms)\" is not a regular expression that lines \
             can be searched with: a \")\" in it closes nothing."
                .to_string(),
        ),
        // What RE2 does not read is refused by Loki too.
        (
            r#"{service_name="web"} |~ "(?!took)""#,
            "400 parse error at line 1, col 25: \"(?!took)\" is not a regular expression that \
             lines can be searched with: it looks ahead or behind with \"(?!\", which RE2 does \
             not do."
                .to_string(),
        ),
        (
            r"{service_name=~`(w)\1`}",
            "400 parse error at line 1, col 1: \"(w)\\1\" is not a regular expression the label \
             \"service_name\" can be matched with: \"\\1\" in it is no escape that RE2 reads."
                .to_string(),
        ),
        (
            r#"{service_name="web"} |~ "a{1001}""#,
            "400 parse error at line 1, col 25: \"a{1001}\" is not a regular expression that \
             lines can be searched with: \"{1001}\" in it repeats something more than 1000 times."
                .to_string(),
        ),
        (
            too_large.as_str(),
            "400 parse error at line 1, col 25: The regular expressions of this query are too \
             large together. Use fewer or shorter ones, or = where a label has to have one value."
                .to_string(),
        ),
        (
            r#"{service_name=~".+"} | line_format "{{.service_name}}: {{__line__}}""#,
            "api: took dms, web: took 12ms".to_string(),
        ),
        (
            r#"{service_name=~".+"} | line_format "{{.service_name | ToUpper}}""#,
            "400 parse error at line 1, col 36: line_format reads {{.label}} and {{__line__}} \
             only, and \"{{.service_name | ToUpper}}\" is neither: write each label as {{.name}}."
                .to_string(),
        ),
        // A name in quotes is PromQL's.
        (
            r#"{"service_name"="web"}"#,
            r#"400 expected identifier at "\"service_name\"=\"web\"}""#.to_string(),
        ),
    ] {
        assert_eq!(lines(&router, query).await?, found, "{query}");
    }
    Ok(())
}

#[tokio::test]
async fn a_duration_has_its_units_from_the_largest_to_the_smallest_each_once() -> TestResult {
    let tables = ["MetricItemV3", "MutableMetricItem", "LogItemV3"];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    store_metrics(&clickhouse, &[("up", json!({}), 1)]).await?;
    let router = router(clickhouse);

    let no_duration = |text: &str, what: &str| {
        format!("400 \"{text}\" is not a duration. Write the {what} as 30s, 5m, 1h or 1h30m.")
    };
    for (query, found) in [
        ("count_over_time(up[1h5m])", "1".to_string()),
        // A number alone is seconds.
        ("count_over_time(up[300])", "1".to_string()),
        ("count_over_time(up[1h:60])", "1".to_string()),
        ("up offset 0", "1".to_string()),
        ("rate(up[5m1h])", no_duration("5m1h", "range")),
        ("rate(up[1m1m])", no_duration("1m1m", "range")),
        ("max_over_time(up[5m1h:1m])", no_duration("5m1h", "range")),
        (
            "max_over_time(up[1h:5s1m])",
            no_duration("5s1m", "subquery step"),
        ),
        ("up offset 5m1h", no_duration("5m1h", "offset")),
        (
            "rate(up[0s])",
            "400 The range must be longer than zero.".to_string(),
        ),
        (
            "max_over_time(up[1h:0s])",
            "400 The subquery step must be longer than zero.".to_string(),
        ),
    ] {
        assert_eq!(told(&router, query).await?, found, "{query}");
    }

    for (query, column, refusal) in [
        (
            r#"count_over_time({service_name="web"}[5m1h])"#,
            38,
            r#""5m1h" is not a duration a range can be, such as 5m or 1h."#,
        ),
        (
            r#"count_over_time({service_name="web"}[ 300 ])"#,
            39,
            r#""300" is not a duration a range can be, such as 5m or 1h."#,
        ),
        (
            r#"count_over_time({service_name="web"}[0s])"#,
            38,
            r#""0s" is not a duration a range can be, such as 5m or 1h."#,
        ),
        (
            r#"count_over_time({service_name="web"}[5m] offset 5m1h)"#,
            49,
            r#""5m1h" is not a duration."#,
        ),
    ] {
        let refusal = format!("400 parse error at line 1, col {column}: {refusal}");
        assert_eq!(lines(&router, query).await?, refusal, "{query}");
    }
    Ok(())
}

#[tokio::test]
async fn a_series_is_found_by_the_label_it_is_shown_with() -> TestResult {
    let tables = ["MetricItemV3", "MutableMetricItem"];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let both = |old: &str, new: &str| json!({ "http.method": old, "http_method": new });
    store_metrics(
        &clickhouse,
        &[
            ("up", both("GET", "GET"), 1),
            ("up", both("GET", "POST"), 2),
            ("up", json!({ "http_method": "GET" }), 3),
        ],
    )
    .await?;
    let router = router(clickhouse);

    let joined = "http_method=GET;GET 1, http_method=GET;POST 2";
    for (query, found) in [
        ("up", format!("http_method=GET 3, {joined}").as_str()),
        (r#"up{http_method="GET;GET"}"#, "http_method=GET;GET 1"),
        (r#"up{http_method="GET"}"#, "http_method=GET 3"),
        (r#"up{http_method!="GET"}"#, joined),
        (r#"up{http_method=~"GET;.+"}"#, joined),
    ] {
        assert_eq!(told(&router, query).await?, found, "{query}");
    }
    Ok(())
}
