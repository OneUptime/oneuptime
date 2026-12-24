//! The charts of a dashboard's public page (#17015): a visitor is shown the numbers, the times and
//! the order that the team is shown for the same chart, whatever kind of metric it charts.

use crate::ai_calls_pg_ch::router_of;
use crate::common::{self, send_json, TestResult};
use crate::r2_t3_p0_security_matrix::pg_state_with_executor;
use axum::http::{Method, StatusCode};
use axum::Router;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_domain_platform::state::InMemoryDataSourceExecutor;
use ou_domain_platform::testing::ensure_project;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

/// A metric of each kind: its name, the columns its points fill, and what those of a minute hold,
/// `n` minutes after the first.
const METRICS: [(&str, &str, &str); 7] = [
    (
        "queue.depth",
        "metricPointType, value",
        "'Gauge', arrayJoin([100, 120, 900])",
    ),
    (
        "bytes.sent",
        "metricPointType, aggregationTemporality, isMonotonic, value",
        "'Sum', 'Delta', true, 10 + n % 3",
    ),
    (
        "requests.total",
        "metricPointType, aggregationTemporality, isMonotonic, value",
        "'Sum', 'Cumulative', true, 10 * (n + 1)",
    ),
    (
        "latency",
        "metricPointType, aggregationTemporality, count, sum, value, min, max, explicitBounds, \
         bucketCounts",
        "'Histogram', 'Delta', 10, 210, 210, 2, 75, [5, 10, 20, 50, 100], [1, 2, 4, 2, 1, 0]",
    ),
    (
        "latency.scraped",
        "metricPointType, aggregationTemporality, count, sum, value, explicitBounds, bucketCounts",
        "'Histogram', 'Cumulative', 10 * (n + 1), 210 * (n + 1), 210 * (n + 1), \
         [5, 10, 20, 50, 100], arrayMap(c -> c * (n + 1), [1, 2, 4, 2, 1, 0])",
    ),
    (
        "latency.exponential",
        "metricPointType, aggregationTemporality, count, sum, value, min, max, scale, zeroCount, \
         positiveOffset, positiveBucketCounts",
        "'ExponentialHistogram', 'Delta', 6, 90, 90, 1, 31, 0, 0, 0, [1, 1, 1, 2, 1]",
    ),
    (
        "latency.summary",
        "metricPointType, count, sum, value, summaryQuantiles, summaryValues",
        "'Summary', 10, 500, 500, [0.5, 0.95], [45, 90]",
    ),
];

const AN_HOUR: [&str; 2] = ["2026-05-14T10:00:00.000Z", "2026-05-14T11:00:00.000Z"];
const SEVEN_DAYS: [&str; 2] = ["2026-05-07T11:00:00.000Z", "2026-05-14T11:00:00.000Z"];

/// What a chart of `metric` asks for.
fn chart(metric: &str, aggregation: &str, [start, end]: [&str; 2]) -> Value {
    json!({
        "query": {
            "name": metric,
            "time": { "_type": "InBetween", "startValue": start, "endValue": end },
        },
        "startTimestamp": start,
        "endTimestamp": end,
        "aggregationType": aggregation,
        "aggregateColumnName": "value",
        "aggregationTimestampColumnName": "time",
        "limit": 10_000,
    })
}

/// One dashboard, as the team opens it and as its public link shows it.
struct Board {
    team: Router,
    public: Router,
    public_uri: String,
}

impl Board {
    async fn answer(&self, router: &Router, uri: &str, asked: &Value) -> TestResult<Value> {
        let body = json!({ "aggregateBy": asked });
        let answer = send_json(router, Method::POST, uri, &[], &body).await?;
        assert_eq!(
            answer.status,
            StatusCode::OK,
            "{uri} {asked}: {}",
            answer.text()?
        );
        answer.json()
    }

    /// What both answer the chart with, once it is the same.
    async fn shows(&self, asked: &Value) -> TestResult<Value> {
        let team = self.answer(&self.team, "/metrics/aggregate", asked).await?;
        let visitor = self.answer(&self.public, &self.public_uri, asked).await?;
        assert_eq!(visitor, team, "{asked}");
        Ok(visitor)
    }
}

fn time_and_number(point: Option<&Value>) -> Option<(&str, f64)> {
    let point = point?;
    Some((point["timestamp"].as_str()?, point["value"].as_f64()?))
}

#[tokio::test]
async fn a_public_chart_shows_what_the_team_sees() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let tables = ["MetricItemV3", "MetricItemAggMV1m", "MetricItemAggMV1m_mv"];
    let (_ch, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let project = Uuid::new_v4();
    ensure_project(&pool, project).await?;
    for (metric, columns, values) in METRICS {
        clickhouse
            .execute(&format!(
                "INSERT INTO MetricItemV3 (_id, createdAt, projectId, primaryEntityId, \
                 retentionDate, name, time, timeUnixNano, attributes, {columns}) \
                 SELECT toString(n), now(), '{project}', 'checkout', \
                 toDateTime('2099-01-01 00:00:00'), '{metric}', \
                 toDateTime64('2026-05-07 11:00:00', 9, 'UTC') + 60 * n AS at, \
                 toUnixTimestamp64Nano(at), map('route', if(n % 2 = 0, '/pay', '/cart')), \
                 {values} FROM (SELECT number AS n FROM numbers(10080))"
            ))
            .await?;
    }
    let widgets = METRICS.map(|(metric, ..)| {
        json!({
            "componentId": metric,
            "componentType": "Chart",
            "arguments": { "metricQueryConfig": { "metricQueryData": {
                "filterData": { "metricName": metric },
                "groupByAttributeKeys": ["route"],
            } } },
        })
    });
    let dashboard = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Dashboard" ("_id", "projectId", "name", "slug", "isPublicDashboard",
                                    "dashboardViewConfig", "version")
           VALUES ($1, $2, 'Service levels', 'service-levels', TRUE, $3, 1)"#,
    )
    .bind(dashboard)
    .bind(project)
    .bind(json!({ "components": widgets }))
    .execute(&pool)
    .await?;
    let board = Board {
        team: router_of(clickhouse.clone(), project),
        public: common::router(pg_state_with_executor(
            pool,
            Some(clickhouse),
            Arc::new(InMemoryDataSourceExecutor::default()),
        )),
        public_uri: format!("/api/dashboard/metrics-aggregate/{dashboard}"),
    };

    // The ten requests of a minute took 2 to 75 ms, 210 ms together, and are stored as one row.
    for (metric, aggregation, number) in [
        ("latency", "Avg", 21.0),
        ("latency", "Min", 2.0),
        ("latency", "Max", 75.0),
        ("latency", "Count", 10.0),
        ("latency", "P50", 15.0),
        ("latency", "P90", 35.0),
        ("latency", "P95", 75.0),
        ("latency.scraped", "Avg", 21.0),
        ("latency.scraped", "P95", 75.0),
        ("latency.exponential", "Avg", 15.0),
        ("latency.summary", "Avg", 50.0),
        ("latency.summary", "Count", 10.0),
        ("latency.summary", "P95", 90.0),
        ("queue.depth", "P90", 900.0),
        ("queue.depth", "P95", 900.0),
    ] {
        let shown = board.shows(&chart(metric, aggregation, AN_HOUR)).await?;
        let points = shown["data"].as_array().ok_or("no points")?;
        assert_eq!(points.len(), 60, "{metric} {aggregation}");
        let newest = time_and_number(points.first());
        assert_eq!(
            newest,
            Some(("2026-05-14T10:59:00.000Z", number)),
            "{metric} {aggregation}"
        );
        let oldest = time_and_number(points.last());
        assert_eq!(
            oldest,
            Some(("2026-05-14T10:00:00.000Z", number)),
            "{metric} {aggregation}"
        );
    }

    for (metric, ..) in METRICS {
        for aggregation in [
            "Sum", "Avg", "Min", "Max", "Count", "P50", "P75", "P90", "P95", "P99",
        ] {
            for window in [AN_HOUR, SEVEN_DAYS] {
                let shown = board.shows(&chart(metric, aggregation, window)).await?;
                let points = shown["data"].as_array().ok_or("no points")?;
                let times: Vec<&str> = points
                    .iter()
                    .filter_map(|point| Some(time_and_number(Some(point))?.0))
                    .collect();
                assert!(
                    times.len() == points.len()
                        && times.len() > 1
                        && times.is_sorted_by(|newer, older| newer > older),
                    "{metric} {aggregation} from {window:?}: {points:?}"
                );
            }
        }
    }

    // By route, the one with the highest number alone, and the oldest point first, as it asks.
    let mut by_route = chart("requests.total", "Max", AN_HOUR);
    by_route["groupByAttributeKeys"] = json!(["route"]);
    by_route["topK"] = json!({ "count": 1, "rankBy": "max" });
    by_route["sort"] = json!({ "time": "ASC" });
    let shown = board.shows(&by_route).await?;
    assert_eq!(
        (&shown["totalGroups"], &shown["truncated"]),
        (&json!(2), &json!(true))
    );
    let points = shown["data"].as_array().ok_or("no points")?;
    assert_eq!(points.len(), 30);
    assert_eq!(points[0]["attributes"], json!({ "route": "/cart" }));
    assert_eq!(
        time_and_number(points.first()),
        Some(("2026-05-14T10:01:00.000Z", 100_220.0))
    );
    Ok(())
}
