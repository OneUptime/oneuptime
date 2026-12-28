//! A log's level in LogQL, on a real ClickHouse server (`OU_TEST_CLICKHOUSE_URL`; skipped without
//! it unless `OU_TEST_REQUIRE_SERVICES=1`): what each matcher finds of a level nobody knows.

use crate::common::{ndjson, owner_headers, send_json, telemetry_row, HeaderCallers};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use serde_json::{json, Value};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const OPENED: &str = "2026-05-14T10:00:00Z";
const CLOSED: &str = "2026-05-14T10:10:00Z";

async fn ask(
    router: &Router,
    path: &str,
    body: Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let asked = format!("{path} {body}");
    let path = format!("/loki/loki/api/v1/{path}");
    let (status, answer) =
        send_json(router, Method::POST, &path, &owner_headers(), Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{asked}: {answer}");
    Ok(serde_json::from_str::<Value>(&answer)?["data"].take())
}

/// The lines a log query finds, in one string, sorted.
async fn lines(router: &Router, query: &str) -> Result<String, Box<dyn std::error::Error>> {
    let found = ask(
        router,
        "query_range",
        json!({ "query": query, "start": OPENED, "end": CLOSED }),
    )
    .await?;
    let mut lines: Vec<&str> = found["result"]
        .as_array()
        .into_iter()
        .flatten()
        .flat_map(|stream| stream["values"].as_array().into_iter().flatten())
        .filter_map(|entry| entry[1].as_str())
        .collect();
    lines.sort_unstable();
    Ok(lines.join(" "))
}

#[tokio::test]
async fn a_level_nobody_knows_is_matched_as_it_is_written() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let mut rows = Vec::new();
    for (minute, body, severity) in [
        (
            1,
            "error",
            json!({ "severityText": "Error", "severityNumber": 17 }),
        ),
        // `unknown`: a word Loki does not know, and no severity at all.
        (2, "odd", json!({ "severityText": "Audit" })),
        (3, "plain", json!({})),
        // Sent with a label of its own named `level`, or with its level.
        (
            4,
            "level",
            json!({ "severityNumber": 9, "attributes": { "level": "audit" } }),
        ),
        (
            5,
            "sent",
            json!({ "severityNumber": 17, "attributes": { "detected_level": "audit" } }),
        ),
    ] {
        let mut log = telemetry_row(
            OPENED.parse::<DateTime<Utc>>()? + Duration::minutes(minute),
            severity,
        );
        log["body"] = json!(body);
        log["attributes"]["resource.service.name"] = json!("api");
        rows.push(log);
    }
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", ndjson(&rows).as_bytes())
        .await?;
    let router = analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse,
        Arc::new(HeaderCallers),
    )));

    for (matcher, found) in [
        (r#"detected_level="audit""#, "sent"),
        (r#"detected_level!="audit""#, "error level odd plain"),
        (r#"detected_level=~"aud.*""#, "sent"),
        (r#"detected_level!~"aud.*""#, "error level odd plain"),
        (r#"detected_level="unknown""#, "odd plain"),
        (r#"detected_level!="unknown""#, "error level sent"),
        (r#"detected_level=~"unknown|error""#, "error odd plain"),
        (r#"detected_level!~"unknown|error""#, "level sent"),
        // Written as its level, not as a severity is.
        (r#"detected_level="error""#, "error"),
        (r#"detected_level="ERROR""#, ""),
        (r#"detected_level="err""#, ""),
        // An attribute like any other, not the log's severity.
        (r#"level="audit""#, "level"),
        (r#"level!="audit""#, "error odd plain sent"),
        (r#"level=~"aud.*""#, "level"),
        (r#"level!~"aud.*""#, "error odd plain sent"),
        (r#"level="unknown""#, ""),
        (r#"level="error""#, ""),
        (r#"severity="error""#, ""),
        (r#"severity!="audit""#, "error level odd plain sent"),
    ] {
        // Among a selector's matchers, and as a filter after them.
        for query in [
            format!(r#"{{service_name="api", {matcher}}}"#),
            format!(r#"{{service_name="api"}} | {matcher}"#),
        ] {
            assert_eq!(lines(&router, &query).await?, found, "{query}");
        }
        let counted = ask(
            &router,
            "query",
            json!({
                "query": format!(r#"sum(count_over_time({{service_name="api", {matcher}}}[10m]))"#),
                "time": CLOSED,
            }),
        )
        .await?;
        let count = found.split_whitespace().count();
        assert_eq!(
            counted["result"][0]["value"][1].as_str().unwrap_or("0"),
            count.to_string(),
            "{matcher}: {counted}"
        );
    }

    // A panel by level counts each log once, and offers the levels there are.
    let by_level = ask(
        &router,
        "query",
        json!({
            "query": r#"sum by (detected_level) (count_over_time({service_name="api"}[10m]))"#,
            "time": CLOSED,
        }),
    )
    .await?;
    let mut counts: Vec<String> = by_level["result"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|series| {
            Some(format!(
                "{} {}",
                series["metric"]["detected_level"].as_str()?,
                series["value"][1].as_str()?
            ))
        })
        .collect();
    counts.sort_unstable();
    assert_eq!(counts, ["audit 1", "error 1", "info 1", "unknown 2"]);
    for (label, values) in [
        (
            "detected_level",
            json!(["audit", "error", "info", "unknown"]),
        ),
        ("level", json!(["audit"])),
    ] {
        let path = format!("/loki/loki/api/v1/label/{label}/values?start={OPENED}&end={CLOSED}");
        let (status, answer) =
            send_json(&router, Method::GET, &path, &owner_headers(), None).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(
            serde_json::from_str::<Value>(&answer)?["data"],
            values,
            "{label}"
        );
    }
    Ok(())
}

/// Regex label matchers in ClickHouse (`#12718`, `#21435`) must match `.` across newlines (`(?s)`)
/// and stay anchored to the whole value even when the user pattern turns on `(?m)` (`\A...\z`).
#[tokio::test]
async fn regex_label_matchers_match_newlines_with_dot_and_keep_whole_value_anchors_under_multiline(
) -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["LogItemV3"]).await?);
    let mut rows = Vec::new();
    for (minute, body, service, msg) in [
        (1, "multiline", "checkout", "hello\nworld"),
        (2, "single", "checkout", "hello world"),
        (3, "middle", "api", "before\napi\nafter"),
    ] {
        let mut log = telemetry_row(
            OPENED.parse::<DateTime<Utc>>()? + Duration::minutes(minute),
            json!({ "attributes": { "msg": msg, "resource.service.name": service } }),
        );
        log["body"] = json!(body);
        rows.push(log);
    }
    clickhouse
        .insert_json_each_row_bytes("LogItemV3", ndjson(&rows).as_bytes())
        .await?;
    let router = analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse,
        Arc::new(HeaderCallers),
    )));

    assert_eq!(
        lines(&router, r#"{msg=~"hello.world"}"#).await?,
        "multiline single"
    );
    assert_eq!(
        lines(&router, r#"{service_name=~".+", msg!~"hello.world"}"#).await?,
        "middle"
    );
    assert_eq!(lines(&router, r#"{msg=~"(?m)api"}"#).await?, "");
    assert_eq!(lines(&router, r#"{msg=~"(?m)^api$"}"#).await?, "");
    assert_eq!(
        lines(&router, r#"{msg=~"(?m)before.*after"}"#).await?,
        "middle"
    );
    assert_eq!(
        lines(&router, r#"{service_name=~"check.+"}"#).await?,
        "multiline single"
    );
    Ok(())
}
