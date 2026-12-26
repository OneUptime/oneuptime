//! Several conditions on one attribute, such as a range (#18819): on Logs and on Traces the list,
//! the chart above it, the counts beside it and Analytics keep the same rows.

use crate::common::{ndjson, owner_headers, send_json, telemetry_row, HeaderCallers};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use serde_json::{json, Value};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The rows of a page, and the routes it reads them from.
struct Page {
    table: &'static str,
    list: &'static str,
    chart: &'static str,
    counts: &'static str,
    /// A count beside the list that every row is in.
    facet: &'static str,
    analytics: &'static str,
}

const PAGES: [Page; 2] = [
    Page {
        table: "LogItemV3",
        list: "/logs/get-list",
        chart: "/telemetry/logs/histogram",
        counts: "/telemetry/logs/facets",
        facet: "severityText",
        analytics: "/telemetry/logs/analytics",
    },
    Page {
        table: "SpanItemV3",
        list: "/span/get-list",
        chart: "/telemetry/traces/histogram",
        counts: "/telemetry/traces/facets",
        facet: "statusCode",
        analytics: "/telemetry/traces/analytics",
    },
];

/// Each row's trace, which names it here, and two of its attributes.
const ROWS: [(&str, &str, &str); 5] = [
    ("missing", "404", "/api/orders"),
    ("broken", "500", "/api/users"),
    ("busy", "503", "/web/users"),
    ("slow", "599", "/api/carts"),
    ("odd", "600", "/api/users"),
];

async fn ask(
    router: &Router,
    path: &str,
    body: Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let (status, answer) = send_json(
        router,
        Method::POST,
        path,
        &owner_headers(),
        Some(body.clone()),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{path} {body}: {answer}");
    Ok(serde_json::from_str(&answer)?)
}

/// What the rows of `answer` count together.
fn sum(rows: &Value) -> f64 {
    let rows = rows.as_array().into_iter().flatten();
    rows.filter_map(|row| row["count"].as_f64().or(row["value"].as_f64()))
        .sum()
}

#[tokio::test]
async fn several_conditions_on_one_attribute_narrow_the_list_and_all_beside_it() -> TestResult {
    let tables = PAGES.map(|page| page.table);
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let at = "2026-05-14T10:20:00Z".parse::<DateTime<Utc>>()?;
    let time = at.format("%Y-%m-%d %H:%M:%S").to_string();
    for page in &PAGES {
        let rows = ROWS.map(|(name, status, route)| {
            let of_the_page = match page.table {
                "LogItemV3" => json!({ "severityText": "Error" }),
                _ => json!({ "startTime": time, "endTime": time, "statusCode": 2 }),
            };
            let mut row = telemetry_row(at, of_the_page);
            row["_id"] = json!(name);
            row["traceId"] = json!(name);
            row["attributes"] = json!({ "http.status_code": status, "http.route": route });
            row
        });
        clickhouse
            .insert_json_each_row_bytes(page.table, ndjson(&rows).as_bytes())
            .await?;
    }
    let router = analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse,
        Arc::new(HeaderCallers),
    )));

    let at_least = |number: i64| json!({ "_type": "GreaterThanOrEqual", "value": number });
    let at_most = |number: i64| json!({ "_type": "LessThanOrEqual", "value": number });
    let like = |pattern: &str| json!({ "_type": "Wildcard", "value": [pattern] });
    for (attributes, kept) in [
        (
            json!({ "http.status_code": [at_least(500), at_most(599)] }),
            &["broken", "busy", "slow"][..],
        ),
        (
            json!({ "http.route": [like("/api/*"), like("*/users")] }),
            &["broken", "odd"],
        ),
        (
            json!({ "http.status_code": [
                at_least(500),
                { "_type": "NotEqual", "value": "503" },
            ] }),
            &["broken", "odd", "slow"],
        ),
        (
            json!({
                "http.status_code": [at_least(500), at_most(599)],
                "http.route": [like("/api/*"), like("*/users")],
            }),
            &["broken"],
        ),
        (
            json!({ "http.status_code": [at_least(500), at_most(404)] }),
            &[],
        ),
    ] {
        for page in &PAGES {
            let query = json!({
                "query": { "attributes": attributes },
                "select": { "traceId": true },
            });
            let answer = ask(&router, page.list, query).await?;
            let listed = answer["data"].as_array().ok_or("no list")?;
            let mut listed: Vec<&str> = listed
                .iter()
                .filter_map(|row| row["traceId"].as_str())
                .collect();
            listed.sort_unstable();
            assert_eq!(listed, kept, "{} {attributes}", page.list);

            let hour = json!({
                "startTime": "2026-05-14T10:00:00Z",
                "endTime": "2026-05-14T11:00:00Z",
                "bucketSizeInMinutes": 60,
                "attributes": attributes,
                "facetKeys": [page.facet],
            });
            let all_kept = u32::try_from(kept.len())?;
            for (path, rows) in [
                (page.chart, "/buckets".to_string()),
                (page.counts, format!("/facets/{}", page.facet)),
                (page.analytics, "/data".to_string()),
            ] {
                let answer = ask(&router, path, hour.clone()).await?;
                let rows = answer.pointer(&rows).ok_or("no numbers")?;
                assert_eq!(
                    sum(rows),
                    f64::from(all_kept),
                    "{path} {attributes}: {answer}"
                );
            }
        }
    }
    Ok(())
}
