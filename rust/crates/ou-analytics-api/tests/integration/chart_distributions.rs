//! What a chart shows of a metric whose points are histograms (#17229): the numbers of its
//! observations, however many points it has, and never the sum of a point as its average.

use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::Router;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use serde_json::{json, Value};

use crate::common::{
    inlined_statement, ndjson, owner_headers, send_json, HeaderCallers, MockClickHouse,
    TEST_SERVICE_ID, TEST_TENANT_ID,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const LATENCY: &str = "http.server.request.duration";

/// The answer to `aggregation` of `metrics` from ten to eleven o'clock, with `more` of what a
/// chart asks.
async fn answer_of(
    router: &Router,
    metrics: Value,
    aggregation: &str,
    more: Value,
) -> Result<Value, Box<dyn std::error::Error>> {
    let mut asked = json!({
        "query": {
            "name": metrics,
            "time": {
                "_type": "InBetween",
                "startValue": "2026-05-14T10:00:00Z",
                "endValue": "2026-05-14T11:00:00Z",
            },
        },
        "startTimestamp": "2026-05-14T10:00:00Z",
        "endTimestamp": "2026-05-14T11:00:00Z",
        "aggregationType": aggregation,
        "aggregateColumnName": "value",
        "aggregationTimestampColumnName": "time",
    });
    if let (Some(asked), Some(more)) = (asked.as_object_mut(), more.as_object()) {
        asked.extend(more.clone());
    }
    let body = json!({ "aggregateBy": asked });
    let (status, answer) = send_json(
        router,
        Method::POST,
        "/metrics/aggregate",
        &owner_headers(),
        Some(body),
    )
    .await?;
    assert_eq!(status, StatusCode::OK, "{asked}: {answer}");
    Ok(serde_json::from_str(&answer)?)
}

/// The values of that answer for the whole hour, by name.
async fn chart(
    router: &Router,
    metrics: Value,
    aggregation: &str,
    mut more: Value,
) -> Result<Vec<(String, f64)>, Box<dyn std::error::Error>> {
    more["aggregationInterval"] = json!("Total");
    let answer = answer_of(router, metrics, aggregation, more).await?;
    let mut lines: Vec<(String, f64)> = answer["data"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|row| {
            let name = row["name"].as_str().unwrap_or("all");
            Some((name.to_string(), row["value"].as_f64()?))
        })
        .collect();
    lines.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(lines)
}

/// 1,200,000 points of ten requests each that took 210 ms together: more than a lookup with the
/// limits of a suggestion may read (`CLICKHOUSE_SUGGESTION_MAX_ROWS_TO_READ`).
#[tokio::test]
async fn a_busy_histogram_is_charted_by_its_observations() -> TestResult {
    let tables = ["MetricItemV3", "MetricItemAggMV1m"];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    for (name, count, columns, values) in [
        (
            LATENCY,
            1_200_000,
            "metricPointType, count, sum, min, max, value",
            "'Histogram', 10, 210, 2, 75, 210",
        ),
        ("queue.depth", 1_000, "metricPointType, value", "'Gauge', 6"),
        // Sent as plain numbers by one service, and as histograms by another.
        ("job.duration", 900, "metricPointType, value", "'Gauge', 21"),
        (
            "job.duration",
            300,
            "metricPointType, count, sum, min, max, value",
            "'Summary', 10, 210, 2, 75, 210",
        ),
    ] {
        clickhouse
            .execute(&format!(
                "INSERT INTO MetricItemV3 (_id, createdAt, projectId, primaryEntityId, \
                 retentionDate, name, time, timeUnixNano, attributes, {columns}) \
                 SELECT toString(number), now(), '{TEST_TENANT_ID}', '{TEST_SERVICE_ID}', \
                 toDateTime('2099-01-01 00:00:00'), '{name}', \
                 toDateTime64('2026-05-14 10:00:00', 9, 'UTC') + number % 3600 AS at, \
                 toUnixTimestamp64Nano(at), map('route', '/pay'), {values} FROM numbers({count})"
            ))
            .await?;
    }
    let router = analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse,
        Arc::new(HeaderCallers),
    )));

    for (aggregation, latency, depth, jobs) in [
        ("Avg", 21.0, 6.0, 21.0),
        ("Min", 2.0, 6.0, 2.0),
        ("Max", 75.0, 6.0, 75.0),
        ("Count", 12_000_000.0, 1_000.0, 3_900.0),
        ("Sum", 252_000_000.0, 6_000.0, 81_900.0),
    ] {
        for more in [json!({}), json!({ "groupByAttributeKeys": ["route"] })] {
            let found = chart(&router, json!(LATENCY), aggregation, more.clone()).await?;
            assert_eq!(
                found,
                [("all".to_string(), latency)],
                "{aggregation} {more}"
            );
            let found = chart(&router, json!("job.duration"), aggregation, more.clone()).await?;
            assert_eq!(found, [("all".to_string(), jobs)], "{aggregation} {more}");
        }
        // One of several.
        let metrics = json!({ "_type": "Includes", "value": ["queue.depth", LATENCY] });
        let by_name = json!({ "groupBy": { "name": true } });
        let found = chart(&router, metrics, aggregation, by_name).await?;
        assert_eq!(
            found,
            [
                (LATENCY.to_string(), latency),
                ("queue.depth".to_string(), depth)
            ],
            "{aggregation}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_chart_looks_for_histograms_in_its_time_range_up_to_the_first() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let point = ndjson(&[json!({ "value": 21.0, "time": "2026-05-14 10:00:00" })]);
    let from_rollup = "MetricItemAggMV1m";
    let by_type = "isNotNull(count)";

    for (metric, answer, table, is_remembered) in [
        ("requests", (200, String::new()), from_rollup, false),
        (
            "latency",
            (200, ndjson(&[json!({ "existsFlag": 1 })])),
            by_type,
            true,
        ),
        // Unknown is not plain: each row is read by its own type.
        (
            "sizes",
            (
                500,
                "Code: 241. DB::Exception: Memory limit exceeded. (MEMORY_LIMIT_EXCEEDED)"
                    .to_string(),
            ),
            by_type,
            false,
        ),
    ] {
        let rows = point.clone();
        mock.set_responder(move |request| {
            if request.contains("existsFlag") {
                answer.clone()
            } else {
                (200, rows.clone())
            }
        });
        mock.requests.lock().clear();
        for aggregation in ["Avg", "Max"] {
            let found = chart(&router, json!(metric), aggregation, json!({})).await?;
            assert_eq!(found, [("all".to_string(), 21.0)], "{metric}");
        }

        let statements: Vec<String> = mock
            .requests
            .lock()
            .iter()
            .map(|request| inlined_statement(request))
            .collect();
        let (lookups, charts): (Vec<&String>, Vec<&String>) = statements
            .iter()
            .partition(|statement| statement.contains("existsFlag"));
        assert_eq!(
            lookups.len(),
            if is_remembered { 1 } else { 2 },
            "{metric}: {statements:?}"
        );
        for lookup in lookups {
            for part in [
                &format!("AND name = '{metric}'"),
                "AND time >= ",
                "2026-05-14 10:00:00",
                "AND time <= ",
                "2026-05-14 11:00:00",
                "AND metricPointType IN ",
                "Histogram",
                " LIMIT 1 SETTINGS ",
            ] {
                assert!(lookup.contains(part), "no {part:?} in {lookup}");
            }
            for limit in ["max_rows_to_read", "GROUP BY"] {
                assert!(!lookup.contains(limit), "{lookup}");
            }
        }
        for statement in charts {
            assert!(statement.contains(table), "{metric}: {statement}");
            assert_eq!(
                statement.contains(from_rollup),
                table == from_rollup,
                "{metric}: {statement}"
            );
        }
    }
    Ok(())
}

/// A chart that draws requests per second divides the count of each step by the step's length,
/// which the answer names. The total of a counter is no such count, and a metric whose type is
/// not known may be a counter.
#[tokio::test]
async fn the_sum_and_the_count_of_a_histogram_name_the_steps_they_were_measured_in() -> TestResult {
    let mock = MockClickHouse::start(|request| {
        if !request.contains("existsFlag") {
            let point = json!({ "value": 120.0, "time": "2026-05-14 10:00:00" });
            return (200, ndjson(&[point]));
        }
        let statement = inlined_statement(request);
        if statement.contains("'latency'") {
            (200, ndjson(&[json!({ "existsFlag": 1 })]))
        } else if statement.contains("'sizes'") {
            (
                500,
                "Code: 241. DB::Exception: Memory limit exceeded. (MEMORY_LIMIT_EXCEEDED)"
                    .to_string(),
            )
        } else {
            (200, String::new())
        }
    })
    .await?;
    let router = mock.router()?;
    let by_the_window = json!({});
    let by_the_hour = json!({ "aggregationInterval": "Hour" });
    let of_the_whole = json!({ "aggregationInterval": "Total" });

    for (metric, aggregation, more, measured_per) in [
        ("latency", "Count", &by_the_window, json!("Minute")),
        ("latency", "Sum", &by_the_hour, json!("Hour")),
        ("latency", "Count", &of_the_whole, Value::Null),
        ("latency", "Avg", &by_the_window, Value::Null),
        ("latency", "P95", &by_the_window, Value::Null),
        ("requests", "Sum", &by_the_window, Value::Null),
        ("sizes", "Count", &by_the_window, Value::Null),
    ] {
        let answer = answer_of(&router, json!(metric), aggregation, more.clone()).await?;
        assert_eq!(
            answer["measuredPer"], measured_per,
            "{aggregation} of {metric} with {more}: {answer}"
        );
    }
    Ok(())
}
