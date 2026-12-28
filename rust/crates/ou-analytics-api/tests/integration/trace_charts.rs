//! What a chart of traces or logs is made of (#18126): the lines of the top values of its field,
//! the newest points when there are more than an answer holds, and the names of the hosts and
//! clusters it is split by. On a real ClickHouse server, the names on a real Postgres too; skipped
//! without them unless `OU_TEST_REQUIRE_SERVICES=1`.

use crate::common::{
    ndjson, owner_headers, send_json, telemetry_row, HeaderCallers, TEST_SERVICE_ID, TEST_TENANT_ID,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SPANS: &str = "/telemetry/traces/analytics";
const LOGS: &str = "/telemetry/logs/analytics";

fn router(clickhouse: ClickHouseClient, pool: Option<PgPool>) -> Router {
    let mut state = AnalyticsApiState::new(clickhouse, Arc::new(HeaderCallers));
    if let Some(pool) = pool {
        state = state.with_pg_pool(pool);
    }
    analytics_router(Arc::new(state))
}

/// A span of the first minute after ten o'clock, or of the `minute` after it.
fn span(minute: i64, more: Value) -> Result<Value, chrono::ParseError> {
    let at = "2026-05-14T10:00:07Z".parse::<DateTime<Utc>>()? + Duration::minutes(minute);
    let time = at.format("%Y-%m-%d %H:%M:%S").to_string();
    let mut span = telemetry_row(at, json!({ "startTime": time, "endTime": time }));
    if let (Some(span), Some(more)) = (span.as_object_mut(), more.as_object()) {
        span.extend(more.clone());
    }
    Ok(span)
}

/// What a route answers of the hour from ten o'clock on.
async fn ask(
    router: &Router,
    path: &str,
    asked: &Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let mut body = json!({
        "startTime": "2026-05-14T10:00:00Z",
        "endTime": "2026-05-14T10:59:59Z",
        "bucketSizeInMinutes": 1,
    });
    if let (Some(body), Some(asked)) = (body.as_object_mut(), asked.as_object()) {
        body.extend(asked.clone());
    }
    let (status, answer) =
        send_json(router, Method::POST, path, &owner_headers(), Some(body)).await?;
    assert_eq!(status, StatusCode::OK, "{path} {asked}: {answer}");
    Ok(serde_json::from_str(&answer)?)
}

fn data(answer: &Value) -> impl Iterator<Item = &Value> {
    answer["data"].as_array().into_iter().flatten()
}

/// What a row of a chart or a table is of, in the order of its fields.
fn group(row: &Value) -> String {
    let values: Vec<&str> = row["groupValues"]
        .as_object()
        .into_iter()
        .flat_map(Map::values)
        .filter_map(Value::as_str)
        .collect();
    values.join(" ")
}

/// The values of a field a top list or a table has, in its order.
async fn ranked(router: &Router, asked: &Value) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let answer = ask(router, SPANS, asked).await?;
    Ok(data(&answer)
        .map(|row| match row["value"].as_str() {
            Some(value) => value.to_string(),
            None => group(row),
        })
        .collect())
}

/// Twelve endpoints. The higher the number of one, the more spans it has, and the faster it is:
/// `/e12` has 48 spans of 10 ms, `/e01` four of 120 ms. Half of them came in the first minute, and
/// half of each minute's are of either method.
async fn store_endpoints(clickhouse: &ClickHouseClient) -> TestResult {
    let mut spans = Vec::new();
    for endpoint in 1..=12 {
        for number in 0..endpoint * 4 {
            spans.push(span(
                number / 2 % 2,
                json!({
                    "_id": format!("{endpoint}-{number}"),
                    "name": "GET /",
                    "durationUnixNano": (13 - endpoint) * 10_000_000,
                    "attributes": {
                        "http.route": format!("/e{endpoint:02}"),
                        "http.method": if number % 2 == 0 { "GET" } else { "POST" },
                        "tenant": "",
                    },
                }),
            )?);
        }
    }
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;
    Ok(())
}

fn endpoints(numbers: impl Iterator<Item = i64>) -> Vec<String> {
    numbers.map(|number| format!("/e{number:02}")).collect()
}

#[tokio::test]
async fn a_chart_split_by_a_field_has_the_top_values_of_it() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["SpanItemV3"]).await?);
    store_endpoints(&clickhouse).await?;
    let router = router(clickhouse, None);

    for (asked, found) in [
        // Ten, when the request does not say how many.
        (json!({}), endpoints(3..=12)),
        (json!({ "limit": 3 }), endpoints(10..=12)),
        // A dashboard's widget holds its numbers as text.
        (json!({ "limit": "3" }), endpoints(10..=12)),
        (json!({ "limit": 20 }), endpoints(1..=12)),
        // The slowest, where the chart is of durations.
        (
            json!({ "limit": 3, "metric": "p95Duration" }),
            endpoints(1..=3),
        ),
        (
            json!({ "limit": 2, "metric": "avgDuration" }),
            endpoints(1..=2),
        ),
        // No endpoint has an error: the busiest.
        (
            json!({ "limit": 3, "metric": "errorCount" }),
            endpoints(10..=12),
        ),
    ] {
        let mut asked = asked;
        asked["groupBy"] = json!(["http.route"]);
        let answer = ask(&router, SPANS, &asked).await?;
        let mut lines: BTreeMap<String, Vec<(&str, f64)>> = BTreeMap::new();
        for point in data(&answer) {
            let time = point["time"].as_str().and_then(|time| time.get(11..16));
            let value = point["value"].as_f64().unwrap_or(f64::NAN);
            lines
                .entry(group(point))
                .or_default()
                .push((time.unwrap_or("(no time)"), value));
        }
        assert_eq!(lines.keys().cloned().collect::<Vec<_>>(), found, "{asked}");
        // Each of them with all its points, from left to right.
        for (line, points) in &lines {
            let endpoint: f64 = line.trim_start_matches("/e").parse()?;
            let value = match asked["metric"].as_str() {
                None => endpoint * 2.0,
                Some("errorCount") => 0.0,
                Some(_) => (13.0 - endpoint) * 10.0,
            };
            assert_eq!(points, &[("10:00", value), ("10:01", value)], "{asked}");
        }
    }

    // Of the first field only: each line of it is split by the second.
    for (fields, limit, found) in [
        (
            ["http.route", "http.method"],
            2,
            vec!["/e11 GET", "/e11 POST", "/e12 GET", "/e12 POST"],
        ),
        (
            ["http.method", "http.route"],
            1,
            vec![
                "GET /e01", "GET /e02", "GET /e03", "GET /e04", "GET /e05", "GET /e06", "GET /e07",
                "GET /e08", "GET /e09", "GET /e10", "GET /e11", "GET /e12",
            ],
        ),
    ] {
        let asked = json!({ "groupBy": fields, "limit": limit });
        let answer = ask(&router, SPANS, &asked).await?;
        let lines: BTreeSet<String> = data(&answer)
            .map(|point| {
                fields
                    .iter()
                    .filter_map(|field| point["groupValues"][field].as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            })
            .collect();
        assert_eq!(lines.into_iter().collect::<Vec<_>>(), found, "{asked}");
    }

    // No span has a value of these, so there is no top one: all of them are one line.
    for field in ["parentSpanId", "tenant"] {
        let asked = json!({ "groupBy": [field] });
        let answer = ask(&router, SPANS, &asked).await?;
        let points: Vec<(String, Option<f64>)> = data(&answer)
            .map(|point| (group(point), point["value"].as_f64()))
            .collect();
        assert_eq!(
            points,
            [(String::new(), Some(156.0)), (String::new(), Some(156.0))],
            "{asked}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_table_is_in_the_order_it_is_asked_for() -> TestResult {
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["SpanItemV3"]).await?);
    store_endpoints(&clickhouse).await?;
    let router = router(clickhouse, None);

    let busiest = ["/e12", "/e11", "/e10"];
    let slowest = ["/e01", "/e02", "/e03"];
    for (asked, found) in [
        (json!({ "chartType": "toplist" }), busiest),
        (
            json!({ "chartType": "toplist", "metric": "maxDuration" }),
            slowest,
        ),
        (
            json!({ "chartType": "toplist", "metric": "errorCount" }),
            busiest,
        ),
        (json!({}), busiest),
        (
            json!({ "tableSort": { "column": "count", "direction": "asc" } }),
            slowest,
        ),
        (
            json!({ "tableSort": { "column": "p99", "direction": "desc" } }),
            slowest,
        ),
        (
            json!({ "tableSort": { "column": "group", "direction": "asc" } }),
            slowest,
        ),
        (
            json!({ "tableSort": { "column": "group", "direction": "desc" } }),
            busiest,
        ),
        // They are all the same in this.
        (
            json!({ "tableSort": { "column": "errorCount", "direction": "asc" } }),
            busiest,
        ),
        // No order of a table.
        (json!({ "tableSort": { "column": "avg" } }), busiest),
        (
            json!({ "tableSort": { "column": "name", "direction": "asc" } }),
            busiest,
        ),
    ] {
        let mut body = json!({ "chartType": "table", "groupBy": ["http.route"], "limit": 3 });
        if let (Some(body), Some(asked)) = (body.as_object_mut(), asked.as_object()) {
            body.extend(asked.clone());
        }
        assert_eq!(ranked(&router, &body).await?, found, "{body}");
    }

    let asked = json!({ "chartType": "table", "groupBy": ["http.route"], "limit": 1 });
    let answer = ask(&router, SPANS, &asked).await?;
    assert_eq!(
        answer["data"],
        json!([{
            "groupValues": { "http.route": "/e12" },
            "count": 48,
            "errorCount": 0,
            "avgDurationMs": 10.0,
            "p50DurationMs": 10.0,
            "p90DurationMs": 10.0,
            "p95DurationMs": 10.0,
            "p99DurationMs": 10.0,
            "minDurationMs": 10.0,
            "maxDurationMs": 10.0,
        }])
    );
    Ok(())
}

/// 70 pods with a log and a span in each of 800 minutes: 56,000 points.
#[tokio::test]
async fn a_chart_with_more_points_than_an_answer_holds_loses_its_beginning() -> TestResult {
    let tables = ["LogItemV3", "SpanItemV3"];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    for (table, columns, values) in [
        (
            "LogItemV3",
            "time, timeUnixNano, severityText",
            "at, toUnixTimestamp64Nano(at), pod",
        ),
        (
            "SpanItemV3",
            "startTime, startTimeUnixNano, name",
            "at, toUnixTimestamp64Nano(at), 'GET /'",
        ),
    ] {
        clickhouse
            .execute(&format!(
                "INSERT INTO {table} (_id, createdAt, projectId, primaryEntityId, retentionDate, \
                 attributes, {columns}) \
                 WITH concat('pod-', toString(100 + number % 70)) AS pod, \
                 toDateTime64('2026-05-14 00:00:07', 9, 'UTC') + 60 * intDiv(number, 70) AS at \
                 SELECT toString(number), now(), '{TEST_TENANT_ID}', '{TEST_SERVICE_ID}', \
                 toDateTime('2099-01-01 00:00:00'), map('pod', pod), {values} FROM numbers(56000)"
            ))
            .await?;
    }
    let router = router(clickhouse, None);

    let first = "2026-05-14T00:00:00Z".parse::<DateTime<Utc>>()?;
    let minute = |minute: i64| {
        (first + Duration::minutes(minute))
            .format("%Y-%m-%dT%H:%M:00.000Z")
            .to_string()
    };
    for (path, bars, from, minutes) in [
        // 714 bars of 70 points are what there is room for. The 715th would lack some of its lines.
        (SPANS, "data", 0, 86..800),
        (LOGS, "data", 0, 86..800),
        ("/telemetry/logs/histogram", "buckets", 0, 86..800),
        // Nothing is left out where there is room for all of it.
        (SPANS, "data", 700, 700..800),
        (LOGS, "data", 700, 700..800),
    ] {
        let answer = ask(
            &router,
            path,
            &json!({
                "startTime": first + Duration::minutes(from),
                "endTime": first + Duration::minutes(800),
                "groupBy": ["pod"],
                "limit": 70,
            }),
        )
        .await?;
        let times: Vec<&str> = answer[bars]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|point| point["time"].as_str())
            .collect();
        let expected: Vec<String> = minutes
            .flat_map(|at| std::iter::repeat_n(minute(at), 70))
            .collect();
        assert_eq!(times.len(), expected.len(), "{path} from {from}");
        assert!(times == expected, "{path} from {from}");
    }
    Ok(())
}

const WEB: &str = "bbbbbbbb-0000-4000-8000-000000000001";
const OTHER_WEB: &str = "cccccccc-0000-4000-8000-000000000002";
const UNNAMED: &str = "bbbbbbbb-0000-4000-8000-000000000003";
const DELETED: &str = "bbbbbbbb-0000-4000-8000-000000000004";
const FORGOTTEN: &str = "bbbbbbbb-0000-4000-8000-000000000005";
const ELSEWHERE: &str = "bbbbbbbb-0000-4000-8000-000000000006";
const CLUSTER: &str = "dddddddd-0000-4000-8000-000000000001";
const OTHER_PROJECT: &str = "44444444-4444-4444-4444-444444444444";

/// Two hosts of one name, one without a name, one that was deleted and one of another project; and
/// a cluster.
async fn store_resources(pool: &PgPool) -> TestResult {
    for (id, slug) in [(TEST_TENANT_ID, "shop"), (OTHER_PROJECT, "other")] {
        sqlx::query(
            r#"INSERT INTO "Project" (_id, version, name, slug) VALUES ($1::uuid, 1, $2, $2)"#,
        )
        .bind(id)
        .bind(slug)
        .execute(pool)
        .await?;
    }
    for (table, identifier, id, project, name, deleted) in [
        ("Host", "hostIdentifier", WEB, TEST_TENANT_ID, "web", false),
        (
            "Host",
            "hostIdentifier",
            OTHER_WEB,
            TEST_TENANT_ID,
            "web",
            false,
        ),
        ("Host", "hostIdentifier", UNNAMED, TEST_TENANT_ID, "", false),
        (
            "Host",
            "hostIdentifier",
            DELETED,
            TEST_TENANT_ID,
            "retired",
            true,
        ),
        (
            "Host",
            "hostIdentifier",
            ELSEWHERE,
            OTHER_PROJECT,
            "elsewhere",
            false,
        ),
        (
            "KubernetesCluster",
            "clusterIdentifier",
            CLUSTER,
            TEST_TENANT_ID,
            "Production EU",
            false,
        ),
    ] {
        let statement = format!(
            r#"INSERT INTO "{table}" (_id, version, "projectId", name, slug, "{identifier}", "deletedAt")
               VALUES ($1::uuid, 1, $2::uuid, $3, $1, 'ip-' || right($1, 4),
                       CASE WHEN $4 THEN now() END)"#
        );
        sqlx::query(sqlx::AssertSqlSafe(statement.as_str()))
            .bind(id)
            .bind(project)
            .bind(name)
            .bind(deleted)
            .execute(pool)
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn a_chart_and_a_table_by_host_or_cluster_say_their_names() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["SpanItemV3"]).await?);
    store_resources(&pool).await?;
    let mut spans = Vec::new();
    // The first has the most spans.
    let hosts = [
        (WEB, "web (bbbbbbbb)"),
        (OTHER_WEB, "web (cccccccc)"),
        (UNNAMED, "ip-0003"),
        (DELETED, DELETED),
        (FORGOTTEN, FORGOTTEN),
        (ELSEWHERE, ELSEWHERE),
    ];
    let of_each = hosts
        .iter()
        .zip((1..=hosts.len()).rev())
        .map(|((id, _), count)| (*id, "Host", count))
        .chain([
            (CLUSTER, "KubernetesCluster", 2),
            (TEST_SERVICE_ID, "OpenTelemetry", 3),
        ]);
    for (id, kind, count) in of_each {
        for number in 0..count {
            spans.push(span(
                0,
                json!({
                    "_id": format!("{id}-{number}"),
                    "primaryEntityId": id,
                    "primaryEntityType": kind,
                    "name": "GET /",
                }),
            )?);
        }
    }
    clickhouse
        .insert_json_each_row_bytes("SpanItemV3", ndjson(&spans).as_bytes())
        .await?;
    let router = router(clickhouse, Some(pool.clone()));

    let ids = hosts.map(|(id, _)| id.to_string());
    let names = hosts.map(|(_, name)| name.to_string());
    let by_host = |chart: &str| json!({ "chartType": chart, "groupBy": ["hostId"] });
    assert_eq!(ranked(&router, &by_host("table")).await?, names);
    // A top list keeps them by ID.
    assert_eq!(ranked(&router, &by_host("toplist")).await?, ids);
    let answer = ask(&router, SPANS, &by_host("timeseries")).await?;
    let lines: BTreeMap<String, Option<f64>> = data(&answer)
        .map(|point| (group(point), point["value"].as_f64()))
        .collect();
    assert_eq!(
        lines,
        names
            .iter()
            .zip([6.0, 5.0, 4.0, 3.0, 2.0, 1.0])
            .map(|(name, spans)| (name.clone(), Some(spans)))
            .collect::<BTreeMap<_, _>>()
    );

    for (field, chart, found) in [
        ("kubernetesClusterId", "timeseries", "Production EU"),
        ("kubernetesClusterId", "table", "Production EU"),
        ("kubernetesClusterId", "toplist", CLUSTER),
        // The pages name the services by themselves.
        ("primaryEntityId", "timeseries", TEST_SERVICE_ID),
        ("primaryEntityId", "table", TEST_SERVICE_ID),
    ] {
        let asked = json!({ "chartType": chart, "groupBy": [field, "name"] });
        let answer = ask(&router, SPANS, &asked).await?;
        let named: Vec<&str> = data(&answer)
            .filter_map(|row| match chart {
                "toplist" => row["value"].as_str(),
                _ => row["groupValues"][field].as_str(),
            })
            .collect();
        assert_eq!(named, [found], "{asked}");
        if chart != "toplist" {
            assert_eq!(answer["data"][0]["groupValues"]["name"], "GET /", "{asked}");
        }
    }

    // The numbers are right without the names.
    pool.close().await;
    assert_eq!(ranked(&router, &by_host("table")).await?, ids);
    Ok(())
}
