//! A public dashboard shows its visitors the numbers the team's own dashboard shows (#17015): one
//! aggregation, asked signed in (`POST /metrics/aggregate`) and by a visitor
//! (`POST /dashboard/metrics-aggregate/:id`), for every kind of metric, over an hour and a week.

use crate::common::{self, send, send_json, TestResult};
use async_trait::async_trait;
use axum::http::request::Parts;
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_analytics_api::caller::CallerResolver;
use ou_analytics_api::scope::CallerContext;
use ou_analytics_api::{analytics_router, AnalyticsApiError, AnalyticsApiState};
use ou_db_ch::ClickHouseClient;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState,
};
use ou_domain_platform::testing::ensure_project;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

const METRICS: [&str; 7] = [
    "queue.size",
    "requests",
    "requests.total",
    "latency",
    "latency.cumulative",
    "latency.exponential",
    "latency.summary",
];

const AGGREGATIONS: [&str; 10] = [
    "Sum", "Avg", "Min", "Max", "Count", "P50", "P75", "P90", "P95", "P99",
];

/// Whoever asks the signed-in route is an owner of the project.
pub(crate) struct AnOwnerOf(pub(crate) Uuid);

#[async_trait]
impl CallerResolver for AnOwnerOf {
    async fn resolve_caller(
        &self,
        _request: &Parts,
        _body: Option<&Value>,
    ) -> Result<CallerContext, AnalyticsApiError> {
        Ok(CallerContext {
            tenant_id: Some(self.0.to_string()),
            user_id: Some(Uuid::new_v4().to_string()),
            permissions: ["ProjectOwner".to_string()].into(),
            ..CallerContext::default()
        })
    }
}

/// One project whose metrics a public dashboard draws, asked by its team and by a visitor.
struct PublicDashboard {
    team: Router,
    visitor: Router,
    id: Uuid,
    /// The end of the last whole minute.
    until: DateTime<Utc>,
}

impl PublicDashboard {
    async fn new(pool: &sqlx::PgPool, clickhouse: &ClickHouseClient) -> TestResult<Self> {
        let project_id = Uuid::new_v4();
        ensure_project(pool, project_id).await?;
        let id = Uuid::new_v4();
        let charts: Vec<Value> = METRICS
            .iter()
            .map(|metric| {
                json!({
                    "componentId": Uuid::new_v4().to_string(),
                    "componentType": "Chart",
                    "arguments": { "metricQueryConfig": { "metricQueryData": {
                        "filterData": { "metricName": metric },
                        "groupByAttributeKeys": ["http.method"],
                    } } },
                })
            })
            .collect();
        sqlx::query(
            r#"INSERT INTO "Dashboard" (
                   "_id", "projectId", "name", "slug", "isPublicDashboard", "isArchived",
                   "enableMasterPassword", "requireSignIn", "dashboardViewConfig",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               ) VALUES ($1, $2, 'Response times', $3, TRUE, FALSE, FALSE, FALSE, $4, 1, 'System', NOW(), NOW())"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(format!("response-times-{}", id.simple()))
        .bind(json!({ "components": charts }))
        .execute(pool)
        .await?;

        let now = Utc::now();
        let until = now - Duration::milliseconds(now.timestamp_millis().rem_euclid(60_000));
        let mut rows = String::new();
        // A point in each minute of the last hour, and every six hours of the week before.
        let half_a_minute = Duration::seconds(30);
        let week = (0..27).rev().map(|n| until - Duration::hours(2 + 6 * n));
        let minutes = (0..60).rev().map(|n| until - Duration::minutes(n));
        for (n, at) in week.chain(minutes).enumerate() {
            for row in rows_at(project_id, at - half_a_minute, i64::try_from(n)? + 1) {
                rows.push_str(&row.to_string());
                rows.push('\n');
            }
        }
        clickhouse
            .insert_json_each_row_bytes("MetricItemV3", rows.as_bytes())
            .await?;

        let config = PlatformConfig::default();
        let store = PgPlatformStore::new(pool.clone(), &config).with_clickhouse(clickhouse.clone());
        let state = PlatformDomainState::with_components(
            config,
            Arc::new(store),
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        );
        Ok(Self {
            team: analytics_router(Arc::new(AnalyticsApiState::new(
                clickhouse.clone(),
                Arc::new(AnOwnerOf(project_id)),
            ))),
            visitor: common::router(Arc::new(state)),
            id,
            until,
        })
    }

    /// The aggregation a chart of `metric` asks for over the last `window`, with `more` of its
    /// fields.
    fn chart(
        &self,
        (metric, aggregation): (&str, &str),
        (window, interval): (Duration, &str),
        more: Value,
    ) -> Value {
        let date = |at: DateTime<Utc>| json!({ "_type": "DateTime", "value": at.to_rfc3339_opts(SecondsFormat::Millis, true) });
        let from = self.until - window;
        let mut aggregate_by = json!({
            "query": {
                "name": metric,
                "time": {
                    "_type": "InBetween",
                    "startValue": date(from),
                    "endValue": date(self.until),
                },
            },
            "aggregationType": aggregation,
            "aggregateColumnName": "value",
            "aggregationTimestampColumnName": "time",
            "aggregationInterval": interval,
            "startTimestamp": date(from),
            "endTimestamp": date(self.until),
            "limit": 10_000,
            "skip": 0,
        });
        if let (Some(fields), Value::Object(more)) = (aggregate_by.as_object_mut(), more) {
            fields.extend(more);
        }
        json!({ "aggregateBy": aggregate_by })
    }

    /// What the team and what a visitor is answered to `asked`.
    async fn answers(&self, asked: &Value) -> TestResult<(Value, Value)> {
        let team = send_json(&self.team, Method::POST, "/metrics/aggregate", &[], asked).await?;
        assert_eq!(team.status, StatusCode::OK, "{}", team.text()?);
        let uri = format!("/api/dashboard/metrics-aggregate/{}", self.id);
        let visitor = send_json(&self.visitor, Method::POST, &uri, &[], asked).await?;
        assert_eq!(visitor.status, StatusCode::OK, "{}", visitor.text()?);
        Ok((team.json()?, visitor.json()?))
    }
}

/// The rows of every metric at `at`, the `n`th point in time, as ingest stores them: the value of
/// a histogram or a summary is the sum of what it counts.
fn rows_at(project_id: Uuid, at: DateTime<Utc>, n: i64) -> Vec<Value> {
    let row = |name: &str, method: &str, columns: Value| {
        let mut row = json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
            "projectId": project_id.to_string(),
            "primaryEntityId": "11111111-1111-4111-8111-111111111111",
            "name": name,
            "time": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "timeUnixNano": at.timestamp_nanos_opt(),
            "attributes": { "http.method": method },
            "attributeKeys": ["http.method"],
            "retentionDate": "2099-01-01 00:00:00",
        });
        if let (Some(row), Value::Object(columns)) = (row.as_object_mut(), columns) {
            row.extend(columns);
        }
        row
    };
    // Ten requests that took 2 to 75 ms, 210 ms together.
    let histogram = |temporality: &str, times: i64| {
        json!({
            "metricPointType": "Histogram",
            "aggregationTemporality": temporality,
            "value": 210 * times,
            "sum": 210 * times,
            "count": 10 * times,
            "min": 2,
            "max": 75,
            "explicitBounds": [5, 10, 20, 50, 100],
            "bucketCounts": [2 * times, 2 * times, 3 * times, 2 * times, times, 0],
        })
    };
    let sum = |temporality: &str, value: i64| {
        json!({
            "metricPointType": "Sum",
            "aggregationTemporality": temporality,
            "isMonotonic": true,
            "value": value,
        })
    };
    let gauge = |value: i64| json!({ "metricPointType": "Gauge", "value": value });
    vec![
        row("queue.size", "GET", gauge(100)),
        row("queue.size", "POST", gauge(120)),
        row("queue.size", "PUT", gauge(900)),
        row("requests", "GET", sum("Delta", 7)),
        row("requests.total", "GET", sum("Cumulative", 7 * n)),
        row("latency", "GET", histogram("Delta", 1)),
        row("latency.cumulative", "GET", histogram("Cumulative", n)),
        row(
            "latency.exponential",
            "GET",
            json!({
                "metricPointType": "ExponentialHistogram",
                "aggregationTemporality": "Delta",
                "value": 30,
                "sum": 30,
                "count": 6,
                "min": 3,
                "max": 7,
                "scale": 1,
                "zeroCount": 0,
                "positiveOffset": 2,
                "positiveBucketCounts": [1, 2, 2, 1],
            }),
        ),
        row(
            "latency.summary",
            "GET",
            json!({
                "metricPointType": "Summary",
                "value": 500,
                "sum": 500,
                "count": 10,
                "summaryQuantiles": [0.5, 0.95, 0.99],
                "summaryValues": [40, 90, 95],
            }),
        ),
    ]
}

/// The tables the numbers of a metric are read from.
async fn metric_tables(
) -> TestResult<Option<(ou_testkit::TestClickHouseDatabase, ClickHouseClient)>> {
    Ok(ou_db_ch::testing::fresh_clickhouse_tables(&[
        "MetricItemV3",
        "MetricItemAggMV1m",
        "MetricItemAggMV1m_mv",
    ])
    .await?)
}

fn first_value(answer: &Value) -> Option<f64> {
    answer["data"][0]["value"].as_f64()
}

/// Every kind of metric, aggregated every way, reads the same to a visitor and to the team, over
/// an hour and over a week; and the numbers are those of the observations.
#[tokio::test]
async fn a_visitor_sees_the_numbers_the_team_sees() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(metric_tables().await?);
    let dashboard = PublicDashboard::new(&pool, &clickhouse).await?;

    let mut differ = Vec::new();
    for metric in METRICS {
        for aggregation in AGGREGATIONS {
            for (window, interval, at_least) in [
                (Duration::hours(1), "Minute", 60),
                (Duration::days(7), "Hour", 28),
            ] {
                let asked = dashboard.chart((metric, aggregation), (window, interval), Value::Null);
                let (team, visitor) = dashboard.answers(&asked).await?;
                let points = team["data"].as_array().map_or(0, Vec::len);
                // What was measured before the first point of a running total is not known.
                let at_least = at_least - usize::from(metric == "latency.cumulative");
                assert!(
                    points >= at_least,
                    "{metric} {aggregation} {interval}: {points} points"
                );
                if visitor != team {
                    differ.push(format!(
                        "{metric} {aggregation} {interval}: {:?} instead of {:?}",
                        first_value(&visitor),
                        first_value(&team)
                    ));
                }
            }
        }
    }
    assert!(differ.is_empty(), "{}", differ.join("\n"));

    // The numbers themselves.
    for (metric, aggregation, expected) in [
        ("latency", "Avg", 21.0),
        ("latency", "Min", 2.0),
        ("latency", "Max", 75.0),
        ("latency", "Count", 10.0),
        ("latency", "P50", 15.0),
        ("latency", "P90", 35.0),
        ("latency", "P95", 75.0),
        // Of a histogram that repeats what it had, what was measured in the minute.
        ("latency.cumulative", "Sum", 210.0),
        ("latency.cumulative", "Count", 10.0),
        ("latency.cumulative", "Min", 2.0),
        ("latency.cumulative", "Max", 75.0),
        ("latency.cumulative", "Avg", 21.0),
        ("latency.cumulative", "P95", 75.0),
        ("latency.exponential", "Avg", 5.0),
        ("latency.exponential", "P95", 6.727_171_322_029_716),
        ("latency.summary", "Avg", 50.0),
        ("latency.summary", "P95", 90.0),
        ("latency.summary", "Count", 10.0),
        ("queue.size", "P90", 900.0),
        ("queue.size", "P95", 900.0),
    ] {
        let hour = (Duration::hours(1), "Minute");
        let asked = dashboard.chart((metric, aggregation), hour, Value::Null);
        let (_, visitor) = dashboard.answers(&asked).await?;
        let shown = first_value(&visitor).ok_or("a value")?;
        assert!(
            (shown - expected).abs() < 1e-6,
            "{metric} {aggregation}: {shown} instead of {expected}"
        );
    }
    pool.close().await;
    Ok(())
}

/// The points come newest first, each at the time as Node writes it, unless the chart asks for
/// another order; and a grouped chart keeps its busiest series and says how many there are.
#[tokio::test]
async fn a_visitors_points_come_in_the_teams_order_and_with_its_top_series() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch, clickhouse) = ou_testkit::or_skip!(metric_tables().await?);
    let dashboard = PublicDashboard::new(&pool, &clickhouse).await?;
    let hour = (Duration::hours(1), "Minute");

    let asked = dashboard.chart(("queue.size", "Max"), hour, Value::Null);
    let (team, visitor) = dashboard.answers(&asked).await?;
    assert_eq!(visitor, team);
    let times: Vec<&str> = visitor["data"]
        .as_array()
        .ok_or("points")?
        .iter()
        .filter_map(|point| point["timestamp"].as_str())
        .collect();
    let expected: Vec<String> = (1..=60)
        .map(|minute| {
            (dashboard.until - Duration::minutes(minute))
                .to_rfc3339_opts(SecondsFormat::Millis, true)
        })
        .collect();
    assert_eq!(times, expected);

    // The newest of them when there are more than it asks for.
    let asked = dashboard.chart(("queue.size", "Max"), hour, json!({ "limit": 3 }));
    let (team, visitor) = dashboard.answers(&asked).await?;
    assert_eq!(visitor, team);
    assert_eq!(visitor["data"][0]["timestamp"], json!(expected[0]));
    assert_eq!(visitor["data"].as_array().map(Vec::len), Some(3));
    assert_eq!(visitor["truncated"], json!(true));

    let oldest_first = json!({ "sort": { "time": "ASC" } });
    let asked = dashboard.chart(("queue.size", "Max"), hour, oldest_first);
    let (team, visitor) = dashboard.answers(&asked).await?;
    assert_eq!(visitor, team);
    assert_eq!(visitor["data"][0]["timestamp"], json!(expected[59]));

    // By several columns: by the one the chart names first.
    let two_columns = json!({ "sort": { "time": "DESC", "value": "ASC" } });
    let asked = dashboard.chart(("requests.total", "Max"), hour, two_columns);
    let by_value_first = asked.to_string().replace(
        r#"{"time":"DESC","value":"ASC"}"#,
        r#"{"value":"ASC","time":"DESC"}"#,
    );
    let visitors = format!("/api/dashboard/metrics-aggregate/{}", dashboard.id);
    for (router, uri) in [
        (&dashboard.team, "/metrics/aggregate"),
        (&dashboard.visitor, visitors.as_str()),
    ] {
        let by_time = send_json(router, Method::POST, uri, &[], &asked).await?;
        assert_eq!(by_time.json()?["data"][0]["timestamp"], json!(expected[0]));
        let json_body = [("content-type", "application/json")];
        let body = Some(by_value_first.clone().into_bytes());
        let by_value = send(router, Method::POST, uri, &json_body, body).await?;
        // The values grow with the time.
        assert_eq!(
            by_value.json()?["data"][0]["timestamp"],
            json!(expected[59])
        );
    }

    let top_series = json!({
        "groupByAttributeKeys": ["http.method"],
        "topK": { "count": 1, "rankBy": "max" },
    });
    let asked = dashboard.chart(("queue.size", "Avg"), hour, top_series);
    let (team, visitor) = dashboard.answers(&asked).await?;
    assert_eq!(visitor, team);
    assert_eq!(visitor["totalGroups"], json!(3));
    assert_eq!(visitor["truncated"], json!(true));
    let series: Vec<&Value> = visitor["data"]
        .as_array()
        .ok_or("points")?
        .iter()
        .map(|point| &point["attributes"]["http.method"])
        .collect();
    assert_eq!(series, vec![&json!("PUT"); 60]);

    // A visitor sorts by what the points hold.
    let by_attributes = json!({ "sort": { "attributes": "DESC" } });
    let asked = dashboard.chart(("queue.size", "Max"), hour, by_attributes);
    let uri = format!("/api/dashboard/metrics-aggregate/{}", dashboard.id);
    let refused = send_json(&dashboard.visitor, Method::POST, &uri, &[], &asked).await?;
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused.json()?["message"],
        json!("The points of this dashboard are sorted by time or by value.")
    );
    pool.close().await;
    Ok(())
}
