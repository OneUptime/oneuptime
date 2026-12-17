//! Metrics aggregated by the value of an attribute, as a chart with a line for each region reads
//! them, on a real ClickHouse (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): every way Node's `MetricService` aggregates them answers a row
//! for each bucket of each value, with the value in its `attributes`, and a read of the top series
//! says how many there are in all.

use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    AggregateRequest, AggregationInterval, AggregationType, ClickHouseClient, MetricRollupRouter,
    MetricRoutingHints, TopKConfig, TopKRankBy,
};
use serde_json::{json, Map, Value};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const START: &str = "2026-05-14T10:00:00Z";

/// A data point of `metric`, `seconds` into the window, with `more` of its columns.
fn point(
    metric: &str,
    seconds: i64,
    attributes: Value,
    more: Value,
) -> Result<String, chrono::ParseError> {
    let at = START.parse::<DateTime<Utc>>()? + Duration::seconds(seconds);
    let mut row = json!({
        "_id": format!("{metric}-{seconds}-{attributes}"),
        "projectId": "p1",
        "primaryEntityId": "svc-a",
        "name": metric,
        "metricPointType": "Gauge",
        "time": at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
        "timeUnixNano": at.timestamp_nanos_opt(),
        "attributes": attributes,
        "retentionDate": "2099-01-01 00:00:00",
        "createdAt": at.format("%Y-%m-%d %H:%M:%S").to_string(),
    });
    if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
        row.extend(more.clone());
    }
    Ok(format!("{row}\n"))
}

/// `metric` over ten minutes, five at a time, by `region`.
fn by_region(
    metric: &str,
    aggregation_type: AggregationType,
) -> Result<AggregateRequest, Box<dyn std::error::Error>> {
    let start: DateTime<Utc> = START.parse()?;
    let end = start + Duration::minutes(10);
    let moment = |at: DateTime<Utc>| json!({ "_type": "DateTime", "value": at.to_rfc3339() });
    let query = json!({
        "projectId": "p1",
        "name": metric,
        "time": { "_type": "InBetween", "startValue": moment(start), "endValue": moment(end) },
    });
    Ok(AggregateRequest {
        query: query.as_object().cloned().unwrap_or_default(),
        start_timestamp: start,
        end_timestamp: end,
        aggregation_type,
        aggregate_column_name: "value".to_owned(),
        aggregation_timestamp_column_name: "time".to_owned(),
        aggregation_interval: Some(AggregationInterval::FiveMinutes),
        timezone: None,
        group_by: Vec::new(),
        group_by_attribute_keys: vec!["region".to_owned()],
        include_sample_attributes: false,
        top_k: None,
        sort: Vec::new(),
        limit: 100,
        skip: 0,
    })
}

fn top(count: u32, rank_by: TopKRankBy) -> Option<TopKConfig> {
    Some(TopKConfig { count, rank_by })
}

fn figure(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

/// The rows `request` answers, for a metric whose data points are of `point_type`.
async fn rows(
    client: &ClickHouseClient,
    request: &AggregateRequest,
    point_type: &str,
) -> Result<Vec<Map<String, Value>>, Box<dyn std::error::Error>> {
    let plan = MetricRollupRouter::new(client.database()).route_aggregate(
        request,
        &MetricRoutingHints {
            point_type: Some(point_type.to_owned()),
            ..MetricRoutingHints::default()
        },
    )?;
    let statement = &plan.compiled.statement;
    let rows = client
        .query_statement_json_values(statement, &plan.compiled.settings)
        .await
        .map_err(|error| format!("{error}\n{}", statement.sql))?;
    Ok(rows.iter().filter_map(Value::as_object).cloned().collect())
}

/// Each row as `region minute value`, in order, and how many series there are in all.
fn series(rows: &[Map<String, Value>]) -> (Vec<String>, Option<f64>) {
    let mut lines: Vec<String> = rows
        .iter()
        .map(|row| {
            let time = row.get("time").and_then(Value::as_str).unwrap_or_default();
            format!(
                "{} {} {}",
                row["attributes"]["region"].as_str().unwrap_or("?"),
                time.get(14..16).unwrap_or_default(),
                row.get("value").and_then(figure).unwrap_or(f64::NAN)
            )
        })
        .collect();
    lines.sort();
    let total = rows.first().and_then(|row| row.get("__total_groups"));
    (lines, total.and_then(figure))
}

#[tokio::test]
async fn a_metric_is_read_by_the_value_of_an_attribute() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let gauge = |seconds: i64, attributes: Value, value: f64| {
        point("cart.size", seconds, attributes, json!({ "value": value }))
    };
    let mut points = vec![
        gauge(10, json!({ "region": "eu", "env": "prod" }), 2.0)?,
        gauge(70, json!({ "region": "eu", "env": "stage" }), 4.0)?,
        gauge(370, json!({ "region": "eu" }), 6.0)?,
        gauge(20, json!({ "region": "us" }), 10.0)?,
        gauge(380, json!({ "region": "us" }), 1.0)?,
    ];
    // The most data points, and the lowest.
    for second in 30..39 {
        points.push(gauge(second, json!({ "region": "ap" }), 1.0)?);
    }
    // A histogram's average is of what it counted, not of its data points.
    for (second, count, sum) in [(10, 10, 100.0), (20, 30, 60.0)] {
        points.push(point(
            "latency",
            second,
            json!({ "region": "eu" }),
            json!({ "metricPointType": "Histogram", "count": count, "sum": sum }),
        )?);
    }
    // Prometheus's classic histogram: a data point for each bucket of one scrape.
    for (le, value) in [("0.1", 5.0), ("1", 10.0), ("+Inf", 10.0)] {
        points.push(point(
            "request_seconds_bucket",
            10,
            json!({ "region": "eu", "le": le }),
            json!({ "value": value, "metricPointType": "Sum" }),
        )?);
    }
    client
        .insert_json_each_row_bytes("MetricItemV3", points.concat().as_bytes())
        .await?;

    let of = |lines: &[&str]| lines.iter().map(ToString::to_string).collect::<Vec<_>>();
    let mut request = by_region("cart.size", AggregationType::Avg)?;
    let every = of(&["ap 00 1", "eu 00 3", "eu 05 6", "us 00 10", "us 05 1"]);
    assert_eq!(
        series(&rows(&client, &request, "Gauge").await?),
        (every.clone(), None)
    );

    // The two that went highest, of three.
    request.top_k = top(2, TopKRankBy::Max);
    let highest = of(&["eu 00 3", "eu 05 6", "us 00 10", "us 05 1"]);
    assert_eq!(
        series(&rows(&client, &request, "Gauge").await?),
        (highest, Some(3.0))
    );
    // A count read beside it is of the same two, though another has more data points.
    let mut counted = request.clone();
    counted.aggregation_type = AggregationType::Count;
    assert_eq!(
        series(&rows(&client, &counted, "Gauge").await?),
        (of(&["eu 00 2", "eu 05 1", "us 00 1", "us 05 1"]), Some(3.0))
    );
    request.top_k = top(1, TopKRankBy::Avg);
    assert_eq!(
        series(&rows(&client, &request, "Gauge").await?),
        (of(&["us 00 10", "us 05 1"]), Some(3.0))
    );

    // Over the whole window: one row each.
    request.aggregation_interval = Some(AggregationInterval::Total);
    request.top_k = None;
    assert_eq!(
        series(&rows(&client, &request, "Gauge").await?),
        (of(&["ap 00 1", "eu 00 4", "us 00 5.5"]), None)
    );
    request.top_k = top(1, TopKRankBy::Max);
    assert_eq!(
        series(&rows(&client, &request, "Gauge").await?),
        (of(&["us 00 5.5"]), Some(3.0))
    );

    // With every attribute of the newest data point beside the grouped one.
    let mut sampled = by_region("cart.size", AggregationType::Max)?;
    sampled.include_sample_attributes = true;
    for top_k in [None, top(3, TopKRankBy::Max)] {
        sampled.top_k = top_k;
        let found = rows(&client, &sampled, "Gauge").await?;
        assert!(
            found
                .iter()
                .any(|row| row["attributes"] == json!({ "region": "eu", "env": "stage" })),
            "{found:?}"
        );
    }

    // A percentile, read from each data point's samples.
    let mut percentile = by_region("cart.size", AggregationType::P99)?;
    let peaks = of(&["ap 00 1", "eu 00 4", "eu 05 6", "us 00 10", "us 05 1"]);
    assert_eq!(
        series(&rows(&client, &percentile, "Gauge").await?),
        (peaks, None)
    );
    percentile.top_k = top(1, TopKRankBy::Max);
    assert_eq!(
        series(&rows(&client, &percentile, "Gauge").await?),
        (of(&["us 00 10", "us 05 1"]), Some(3.0))
    );
    let buckets = by_region("request_seconds_bucket", AggregationType::P99)?;
    assert_eq!(
        series(&rows(&client, &buckets, "Sum").await?),
        (of(&["eu 00 0.55"]), None)
    );

    let mut latency = by_region("latency", AggregationType::Avg)?;
    for top_k in [None, top(1, TopKRankBy::Max)] {
        latency.top_k = top_k;
        let (lines, _) = series(&rows(&client, &latency, "Histogram").await?);
        assert_eq!(lines, of(&["eu 00 4"]));
    }
    Ok(())
}
