//! Metrics aggregated by the value of an attribute, as a chart with a line for each region reads
//! them, on a real ClickHouse (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): every way Node's `MetricService` aggregates them answers a row
//! for each bucket of each value, with the value in its `attributes`, and a read of the top series
//! says how many there are in all.

use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    replace_entity_mutable_metrics, AggregateRequest, AggregationInterval, AggregationType,
    ClickHouseClient, ClickHouseError, LogProjectionRouter, MetricRollupRouter, MetricRouteTarget,
    MetricRoutingHints, MutableMetricPoint, SortOrder, TopKConfig, TopKRankBy,
    DISTRIBUTION_POINT_TYPES,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

type TestResult = Result<(), Box<dyn std::error::Error>>;

pub(crate) const START: &str = "2026-05-14T10:00:00Z";

/// A data point of `metric`, `seconds` into the window, with `more` of its columns.
pub(crate) fn point(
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
pub(crate) fn by_region(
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

pub(crate) fn top(count: u32, rank_by: TopKRankBy) -> Option<TopKConfig> {
    Some(TopKConfig { count, rank_by })
}

pub(crate) fn figure(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .or_else(|| value.as_str().and_then(|text| text.parse().ok()))
}

/// The rows `request` answers, for a metric whose data points are of `point_type`.
pub(crate) async fn rows(
    client: &ClickHouseClient,
    request: &AggregateRequest,
    point_type: &str,
) -> Result<Vec<Map<String, Value>>, Box<dyn std::error::Error>> {
    let plan = MetricRollupRouter::new(client.database()).route_aggregate(
        request,
        &MetricRoutingHints {
            holds_distributions: DISTRIBUTION_POINT_TYPES.contains(&point_type),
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
    // Prometheus's classic histogram: a data point for each bucket of a scrape, and those of the
    // scrape before it.
    for (le, value) in [("0.1", 5.0), ("1", 10.0), ("+Inf", 10.0)] {
        for (second, value) in [(-50, 0.0), (10, value)] {
            points.push(point(
                "request_seconds_bucket",
                second,
                json!({ "region": "eu", "le": le }),
                json!({ "value": value, "metricPointType": "Sum" }),
            )?);
        }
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

/// A chart by an attribute that the data points do not have themselves has a line for each value
/// of it that their resources send, and a filter on it takes the points of one.
#[tokio::test]
async fn a_metric_is_read_by_an_attribute_of_its_resource() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let gauge = |seconds: i64, attributes: Value, value: f64| {
        point("cpu.time", seconds, attributes, json!({ "value": value }))
    };
    let points = [
        gauge(10, json!({ "resource.region": "eu" }), 2.0)?,
        gauge(20, json!({ "resource.region": "us" }), 4.0)?,
        // What the point says itself comes first.
        gauge(30, json!({ "region": "us", "resource.region": "eu" }), 6.0)?,
    ];
    client
        .insert_json_each_row_bytes("MetricItemV3", points.concat().as_bytes())
        .await?;

    // Of the points, and of the samples that a percentile is read from.
    for aggregation_type in [AggregationType::Max, AggregationType::P99] {
        let mut request = by_region("cpu.time", aggregation_type)?;
        let (lines, _) = series(&rows(&client, &request, "Gauge").await?);
        assert_eq!(lines, ["eu 00 2", "us 00 6"], "{aggregation_type:?}");
        request
            .query
            .insert("attributes".to_owned(), json!({ "region": "eu" }));
        let (lines, _) = series(&rows(&client, &request, "Gauge").await?);
        assert_eq!(lines, ["eu 00 2"], "{aggregation_type:?}");
    }
    Ok(())
}

/// A percentile of a histogram that Prometheus sent bucket by bucket is that of the same histogram
/// sent whole, and there is none of requests that nobody sent. What else has the name of such
/// buckets is read as under any other name.
#[tokio::test]
async fn a_percentile_of_buckets_is_that_of_their_histogram() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let mut points = Vec::new();
    let mut counters = BTreeMap::new();
    // What there was more at each scrape by the time it took: up to 0.1, 0.5, 1 and 2 seconds, and
    // longer. The counters of the first ones say what there was before the time asked for.
    for (region, seconds, requests) in [
        ("eu", -50, [0, 0, 0, 0, 900]),
        ("us", -50, [900, 0, 0, 0, 0]),
        ("ap", -50, [5, 5, 5, 5, 5]),
        ("eu", 10, [70, 20, 6, 3, 1]),
        ("us", 10, [10, 10, 60, 17, 3]),
        ("us", 370, [0, 100, 0, 0, 0]),
        ("ap", 10, [0, 0, 0, 0, 0]),
    ] {
        let mut so_far = 0;
        for (le, count) in ["0.1", "0.5", "1", "2", "+Inf"].into_iter().zip(requests) {
            so_far += count;
            let sent = [
                ("request_seconds_bucket", le, so_far),
                // A bucket whose bound is no number is one that nobody can place.
                ("request_seconds_bucket", "most", 1_000_000),
            ];
            for (metric, le, count) in sent {
                let counter: &mut i64 = counters.entry((region, le)).or_default();
                *counter += count;
                points.push(point(
                    metric,
                    seconds,
                    json!({ "region": region, "le": le }),
                    json!({ "value": *counter, "metricPointType": "Sum" }),
                )?);
            }
        }
        for metric in ["request.duration", "requests_by_time_bucket"] {
            points.push(point(
                metric,
                seconds,
                json!({ "region": region }),
                json!({
                    "metricPointType": "Histogram", "count": so_far, "sum": so_far, "value": so_far,
                    "explicitBounds": [0.1, 0.5, 1.0, 2.0], "bucketCounts": requests,
                }),
            )?);
        }
    }
    // One reads the level of water, and says so in its name.
    for (second, level) in [(10, 1.0), (20, 2.0), (30, 3.0)] {
        for metric in ["water_level_bucket", "water.level"] {
            points.push(point(
                metric,
                second,
                json!({ "region": "eu" }),
                json!({ "value": level }),
            )?);
        }
    }
    client
        .insert_json_each_row_bytes("MetricItemV3", points.concat().as_bytes())
        .await?;

    let read = async |metric: &str,
                      percentile: AggregationType,
                      interval: AggregationInterval,
                      grouped: bool| {
        let mut request = by_region(metric, percentile)?;
        request.aggregation_interval = Some(interval);
        if !grouped {
            request.group_by_attribute_keys.clear();
        }
        let mut figures: Vec<(String, String, f64)> = rows(&client, &request, "Sum")
            .await?
            .into_iter()
            .map(|row| {
                let row = Value::Object(row);
                let region = row["attributes"]["region"].as_str().unwrap_or_default();
                let minute = row["time"].as_str().and_then(|time| time.get(14..16));
                let minute = minute.unwrap_or_default().to_owned();
                (
                    region.to_owned(),
                    minute,
                    figure(&row["value"]).unwrap_or(f64::NAN),
                )
            })
            .collect();
        figures.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        Ok::<_, Box<dyn std::error::Error>>(figures)
    };
    let of = |figures: &[(&str, &str, f64)]| -> Vec<(String, String, f64)> {
        let owned = |(region, minute, value): &(&str, &str, f64)| {
            (region.to_string(), minute.to_string(), *value)
        };
        figures.iter().map(owned).collect()
    };
    let bucketed = AggregationInterval::FiveMinutes;
    for metric in [
        "request_seconds_bucket",
        "request.duration",
        "requests_by_time_bucket",
    ] {
        for (percentile, all, [eu, us]) in [
            (AggregationType::P50, 0.3, [0.05, 0.75]),
            (AggregationType::P95, 1.5, [0.75, 1.5]),
            (AggregationType::P99, 3.0, [1.5, 3.0]),
        ] {
            assert_eq!(
                read(metric, percentile, bucketed, false).await?,
                of(&[("", "00", all), ("", "05", 0.3)]),
                "{percentile:?} of {metric}"
            );
            assert_eq!(
                read(metric, percentile, bucketed, true).await?,
                of(&[("eu", "00", eu), ("us", "00", us), ("us", "05", 0.3)]),
                "{percentile:?} of {metric} by region"
            );
        }
        // Over the whole window, where both scrapes of a region are one.
        let whole = AggregationInterval::Total;
        assert_eq!(
            read(metric, AggregationType::P95, whole, true).await?,
            of(&[("eu", "00", 0.75), ("us", "00", 1.5)]),
            "{metric}"
        );
    }
    for metric in ["water_level_bucket", "water.level"] {
        assert_eq!(
            read(metric, AggregationType::P50, bucketed, false).await?,
            of(&[("", "00", 2.0)]),
            "{metric}"
        );
    }
    Ok(())
}

/// Verifies that column `group_by` identifiers bind and execute cleanly against real ClickHouse
/// across every aggregate/rollup path (MV Avg, raw + topK bucketed/Total, OTel & classic weighted
/// quantile P95, distribution Histogram, and LogProjectionRouter), while malicious `group_by`
/// expressions are rejected before execution (#16092).
#[tokio::test]
async fn column_group_by_executes_safely_and_rejects_sqli_on_live_clickhouse() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let points = [
        point(
            "cpu.usage",
            10,
            json!({ "region": "eu" }),
            json!({ "value": 20.0 }),
        )?,
        point(
            "cpu.usage",
            70,
            json!({ "region": "eu" }),
            json!({ "value": 40.0 }),
        )?,
        point(
            "mem.usage",
            20,
            json!({ "region": "us" }),
            json!({ "value": 80.0 }),
        )?,
        point(
            "latency.hist",
            10,
            json!({ "region": "eu" }),
            json!({ "metricPointType": "Histogram", "count": 4, "sum": 40.0 }),
        )?,
        // The buckets of a scrape, and those of the one before it.
        point(
            "http_duration_bucket",
            -50,
            json!({ "region": "eu", "le": "0.5" }),
            json!({ "value": 0.0, "metricPointType": "Sum" }),
        )?,
        point(
            "http_duration_bucket",
            -50,
            json!({ "region": "eu", "le": "+Inf" }),
            json!({ "value": 0.0, "metricPointType": "Sum" }),
        )?,
        point(
            "http_duration_bucket",
            10,
            json!({ "region": "eu", "le": "0.5" }),
            json!({ "value": 5.0, "metricPointType": "Sum" }),
        )?,
        point(
            "http_duration_bucket",
            10,
            json!({ "region": "eu", "le": "+Inf" }),
            json!({ "value": 10.0, "metricPointType": "Sum" }),
        )?,
    ];
    client
        .insert_json_each_row_bytes("MetricItemV3", points.concat().as_bytes())
        .await?;

    let start: DateTime<Utc> = START.parse()?;
    let end = start + Duration::minutes(10);
    let moment = |at: DateTime<Utc>| json!({ "_type": "DateTime", "value": at.to_rfc3339() });
    let log_at = start + Duration::seconds(30);
    let log_rows = format!(
        "{}\n{}\n",
        json!({
            "_id": "log-1",
            "projectId": "p1",
            "primaryEntityId": "svc-a",
            "severityText": "ERROR",
            "body": "boom",
            "time": log_at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "timeUnixNano": log_at.timestamp_nanos_opt(),
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": log_at.format("%Y-%m-%d %H:%M:%S").to_string(),
        }),
        json!({
            "_id": "log-2",
            "projectId": "p1",
            "primaryEntityId": "svc-a",
            "severityText": "INFO",
            "body": "ok",
            "time": log_at.format("%Y-%m-%d %H:%M:%S%.9f").to_string(),
            "timeUnixNano": log_at.timestamp_nanos_opt(),
            "retentionDate": "2099-01-01 00:00:00",
            "createdAt": log_at.format("%Y-%m-%d %H:%M:%S").to_string(),
        })
    );
    client
        .insert_json_each_row_bytes("LogItemV3", log_rows.as_bytes())
        .await?;

    let make_req = |name_filter: Option<&str>, agg: AggregationType| AggregateRequest {
        query: {
            let mut q = Map::new();
            q.insert("projectId".to_owned(), json!("p1"));
            if let Some(n) = name_filter {
                q.insert("name".to_owned(), json!(n));
            }
            q.insert(
                "time".to_owned(),
                json!({ "_type": "InBetween", "startValue": moment(start), "endValue": moment(end) }),
            );
            q
        },
        start_timestamp: start,
        end_timestamp: end,
        aggregation_type: agg,
        aggregate_column_name: "value".to_owned(),
        aggregation_timestamp_column_name: "time".to_owned(),
        aggregation_interval: Some(AggregationInterval::FiveMinutes),
        timezone: None,
        group_by: vec!["name".to_owned()],
        group_by_attribute_keys: Vec::new(),
        include_sample_attributes: false,
        top_k: None,
        sort: Vec::new(),
        limit: 100,
        skip: 0,
    };

    // 1. Avg grouped by column `name`, plain + topK (bucketed & Total).
    let mut avg_req = make_req(None, AggregationType::Avg);
    let found = rows(&client, &avg_req, "Gauge").await?;
    assert!(found
        .iter()
        .any(|r| r.get("name") == Some(&json!("cpu.usage"))));
    assert!(found
        .iter()
        .any(|r| r.get("name") == Some(&json!("mem.usage"))));

    avg_req.top_k = top(1, TopKRankBy::Max);
    let top_bucketed = rows(&client, &avg_req, "Gauge").await?;
    assert_eq!(top_bucketed.len(), 1);
    assert_eq!(top_bucketed[0].get("name"), Some(&json!("mem.usage")));

    avg_req.aggregation_interval = Some(AggregationInterval::Total);
    let top_total = rows(&client, &avg_req, "Gauge").await?;
    assert_eq!(top_total.len(), 1);
    assert_eq!(top_total[0].get("name"), Some(&json!("mem.usage")));

    // 2. OTel P95 weighted quantile grouped by column `name` (plain + topK).
    let mut p95_req = make_req(Some("cpu.usage"), AggregationType::P95);
    let p95_rows = rows(&client, &p95_req, "Gauge").await?;
    assert_eq!(p95_rows.len(), 1);
    assert_eq!(p95_rows[0].get("name"), Some(&json!("cpu.usage")));

    p95_req.top_k = top(1, TopKRankBy::Max);
    let p95_top = rows(&client, &p95_req, "Gauge").await?;
    assert_eq!(p95_top.len(), 1);
    assert_eq!(p95_top[0].get("name"), Some(&json!("cpu.usage")));

    // 3. Classic `_bucket` P95 grouped by column `name`.
    let classic_req = make_req(Some("http_duration_bucket"), AggregationType::P95);
    let classic_rows = rows(&client, &classic_req, "Sum").await?;
    assert_eq!(classic_rows.len(), 1);
    assert_eq!(
        classic_rows[0].get("name"),
        Some(&json!("http_duration_bucket"))
    );

    // 4. Distribution Histogram Avg grouped by column `name` (plain + topK).
    let mut dist_req = make_req(Some("latency.hist"), AggregationType::Avg);
    for tk in [None, top(1, TopKRankBy::Max)] {
        dist_req.top_k = tk;
        let dist_rows = rows(&client, &dist_req, "Histogram").await?;
        assert_eq!(dist_rows.len(), 1);
        assert_eq!(dist_rows[0].get("name"), Some(&json!("latency.hist")));
        assert_eq!(dist_rows[0].get("value").and_then(figure), Some(10.0));
    }

    // 5. LogProjectionRouter grouped by column `severityText`.
    let log_req = AggregateRequest {
        query: json!({
            "projectId": "p1",
            "time": { "_type": "InBetween", "startValue": moment(start), "endValue": moment(end) },
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
        start_timestamp: start,
        end_timestamp: end,
        aggregation_type: AggregationType::Count,
        aggregate_column_name: "_id".to_owned(),
        aggregation_timestamp_column_name: "time".to_owned(),
        aggregation_interval: Some(AggregationInterval::FiveMinutes),
        timezone: None,
        group_by: vec!["severityText".to_owned()],
        group_by_attribute_keys: Vec::new(),
        include_sample_attributes: false,
        top_k: None,
        sort: Vec::new(),
        limit: 100,
        skip: 0,
    };
    let log_plan = LogProjectionRouter::new(client.database()).route_aggregate(&log_req)?;
    let log_result = client
        .query_statement_json_values(&log_plan.compiled.statement, &log_plan.compiled.settings)
        .await?;
    assert_eq!(log_result.len(), 2);

    // 6. SQLi payload in `group_by` fails cleanly before hitting ClickHouse.
    let mut sqli_req = make_req(Some("cpu.usage"), AggregationType::P95);
    sqli_req.group_by = vec!["name, (SELECT count() FROM system.tables)--".to_owned()];
    assert!(matches!(
        MetricRollupRouter::new(client.database())
            .route_aggregate(&sqli_req, &MetricRoutingHints::default()),
        Err(ClickHouseError::BadQuery(_))
    ));

    Ok(())
}

/// What `request` answers from the measurements of incidents, each row as `minute value`, with
/// the incident before it where the request groups by it. `table` is read in place of the
/// Distributed one: the rows one server holds.
async fn measured(
    client: &ClickHouseClient,
    request: &AggregateRequest,
    table: Option<&str>,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let plan = MetricRollupRouter::new(client.database())
        .route_aggregate(request, &MetricRoutingHints::default())?;
    assert_eq!(plan.target, MetricRouteTarget::MutableMetric);
    let mut statement = plan.compiled.statement;
    if let Some(table) = table {
        let read = format!(".{table} WHERE");
        statement.sql = statement.sql.replace(".MutableMetricItem WHERE", &read);
        assert!(statement.sql.contains(&read), "{}", statement.sql);
    }
    let rows = client
        .query_statement_json_values(&statement, &plan.compiled.settings)
        .await
        .map_err(|error| format!("{error}\n{}", statement.sql))?;
    Ok(rows
        .iter()
        .map(|row| {
            let of = row.get("primaryEntityId").and_then(Value::as_str);
            let time = row["time"].as_str().and_then(|time| time.get(14..16));
            format!(
                "{}{} {}",
                of.map(|id| format!("{id} ")).unwrap_or_default(),
                time.unwrap_or("?"),
                figure(&row["value"]).unwrap_or(f64::NAN)
            )
        })
        .collect())
}

/// What incidents measured is written again when it changes, and taken back when it no longer
/// holds. Whatever a chart asks, each measurement counts once, as it was last written and at the
/// time it now has: before its rows are merged and after, and from one server's table as from
/// the one over all of them.
#[tokio::test]
async fn a_measurement_written_again_counts_once_as_it_was_last_written() -> TestResult {
    const MEASURED: &str = "oneuptime.incident.time-to-acknowledge";
    let (_db, client) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["MutableMetricItem"]).await?
    );
    let start: DateTime<Utc> = START.parse()?;
    let at = |minute: i64| start + Duration::minutes(minute);
    let write = |project: &'static str, incident: &'static str, points: Vec<(&str, i64, f64)>| {
        let points: Vec<MutableMetricPoint> = points
            .into_iter()
            .map(|(id, minute, value)| MutableMetricPoint {
                name: MEASURED.to_owned(),
                metric_point_id: id.to_owned(),
                metric_point_type: "Gauge".to_owned(),
                time: at(minute),
                value,
                attributes: BTreeMap::new(),
            })
            .collect();
        let client = client.clone();
        async move {
            replace_entity_mutable_metrics(
                &client,
                project,
                "Incident",
                incident,
                &[MEASURED.to_owned()],
                &points,
                365,
            )
            .await
        }
    };
    write("p2", "inc-9", vec![("theirs", 30, 9999.0)]).await?;
    write("p1", "inc-2", vec![("late", 50, 200.0)]).await?;
    let first = vec![
        ("moved", 5, 1000.0),
        ("raised", 10, 5.0),
        ("gone", 35, 700.0),
    ];
    write("p1", "inc-1", first).await?;
    write(
        "p1",
        "inc-1",
        vec![("moved", 30, 50.0), ("raised", 10, 10.0)],
    )
    .await?;

    let request = |from: i64, to: i64, aggregation_type: AggregationType| {
        let query = json!({
            "projectId": "p1",
            "name": MEASURED,
            "time": {
                "_type": "InBetween",
                "startValue": at(from).to_rfc3339(),
                "endValue": at(to).to_rfc3339(),
            },
        });
        AggregateRequest {
            query: query.as_object().cloned().unwrap_or_default(),
            start_timestamp: at(from),
            end_timestamp: at(to),
            aggregation_type,
            aggregate_column_name: "value".to_owned(),
            aggregation_timestamp_column_name: "time".to_owned(),
            aggregation_interval: Some(AggregationInterval::Total),
            timezone: None,
            group_by: Vec::new(),
            group_by_attribute_keys: Vec::new(),
            include_sample_attributes: false,
            top_k: None,
            sort: Vec::new(),
            limit: 100,
            skip: 0,
        }
    };
    let hourly = |request: AggregateRequest| AggregateRequest {
        aggregation_interval: Some(AggregationInterval::Hour),
        ..request
    };
    let valued = |request: AggregateRequest, value: Value| {
        let mut request = request;
        request.query.insert("value".to_owned(), value);
        request
    };
    let by_incident = |request: AggregateRequest| AggregateRequest {
        group_by: vec!["primaryEntityId".to_owned()],
        sort: vec![("value".to_owned(), SortOrder::Desc)],
        ..request
    };
    use AggregationType::{Avg, Count, Max, Min, Sum, P50};
    let asked: Vec<(&str, AggregateRequest, &[&str])> = vec![
        ("all of it", request(0, 59, Sum), &["10 260"]),
        ("how many", request(0, 59, Count), &["10 3"]),
        // Where the moved one was, and what is measured no longer.
        ("before it moved", request(0, 8, Sum), &[]),
        ("what is gone", request(33, 40, Sum), &[]),
        // A window that starts and ends within the hour.
        ("a part, summed", request(20, 55, Sum), &["30 250"]),
        ("a part, on average", request(20, 55, Avg), &["30 125"]),
        ("the least of a part", request(20, 55, Min), &["30 50"]),
        ("the most of a part", request(20, 55, Max), &["30 200"]),
        ("the median of a part", request(20, 40, P50), &["30 50"]),
        (
            "a part by the hour",
            hourly(request(20, 40, Sum)),
            &["00 50"],
        ),
        (
            "its end by the hour",
            hourly(request(20, 55, Max)),
            &["00 200"],
        ),
        // By what each measured, not by what they come to.
        (
            "those over a value",
            valued(
                request(0, 59, Sum),
                json!({ "_type": "GreaterThan", "value": 40.0 }),
            ),
            &["30 250"],
        ),
        (
            "those under a value, by the hour",
            valued(
                hourly(request(0, 59, Sum)),
                json!({ "_type": "LessThan", "value": 60.0 }),
            ),
            &["00 60"],
        ),
        (
            "by incident",
            by_incident(request(0, 59, Sum)),
            &["inc-2 50 200", "inc-1 10 60"],
        ),
        (
            "a part by incident and hour",
            by_incident(hourly(request(20, 55, Sum))),
            &["inc-2 00 200", "inc-1 00 50"],
        ),
    ];
    for merged in [false, true] {
        if merged {
            let merge = "OPTIMIZE TABLE MutableMetricItemLocal FINAL";
            client.execute(merge).await?;
        }
        for table in [None, Some("MutableMetricItemLocal")] {
            for (what, request, expected) in &asked {
                assert_eq!(
                    measured(&client, request, table).await?,
                    *expected,
                    "{what}, merged: {merged}, from {table:?}"
                );
            }
        }
    }
    Ok(())
}

/// Incidents by an attribute of theirs: each once, under the value it has now, and a deleted one
/// not at all.
#[tokio::test]
async fn a_measurement_is_read_by_the_value_of_an_attribute() -> TestResult {
    const MEASURED: &str = "oneuptime.incident.time-to-acknowledge";
    let (_db, client) = ou_testkit::or_skip!(
        ou_db_ch::testing::fresh_clickhouse_tables(&["MutableMetricItem"]).await?
    );
    let start: DateTime<Utc> = START.parse()?;
    let writes = [
        ("p1", "inc-1", vec![(1, "eu", "Minor", 10.0)]),
        ("p1", "inc-1", vec![(1, "us", "Minor", 50.0)]),
        ("p1", "inc-2", vec![(2, "eu", "Major", 20.0)]),
        ("p1", "inc-3", vec![(6, "eu", "Minor", 30.0)]),
        ("p1", "inc-4", vec![(3, "us", "Major", 900.0)]),
        ("p1", "inc-4", vec![]),
        ("p2", "inc-9", vec![(1, "eu", "Major", 9999.0)]),
    ];
    for (project, incident, measured) in writes {
        let points: Vec<MutableMetricPoint> = measured
            .into_iter()
            .map(|(minute, region, severity, value)| MutableMetricPoint {
                name: MEASURED.to_owned(),
                metric_point_id: "acknowledged".to_owned(),
                metric_point_type: "Gauge".to_owned(),
                time: start + Duration::minutes(minute),
                value,
                attributes: BTreeMap::from([
                    ("region".to_owned(), region.to_owned()),
                    ("severity".to_owned(), severity.to_owned()),
                ]),
            })
            .collect();
        let managed = [MEASURED.to_owned()];
        replace_entity_mutable_metrics(
            &client, project, "Incident", incident, &managed, &points, 365,
        )
        .await?;
    }

    let of = |lines: &[&str]| lines.iter().map(ToString::to_string).collect::<Vec<_>>();
    let mut request = by_region(MEASURED, AggregationType::Avg)?;
    assert_eq!(
        series(&rows(&client, &request, "Gauge").await?),
        (of(&["eu 00 20", "eu 05 30", "us 00 50"]), None)
    );
    request.top_k = top(1, TopKRankBy::Max);
    assert_eq!(
        series(&rows(&client, &request, "Gauge").await?),
        (of(&["us 00 50"]), Some(2.0))
    );
    request.top_k = None;
    request.aggregation_interval = Some(AggregationInterval::Total);
    assert_eq!(
        series(&rows(&client, &request, "Gauge").await?),
        (of(&["eu 02 25", "us 01 50"]), None)
    );
    let minor = json!({ "severity": "Minor" });
    request.query.insert("attributes".to_owned(), minor);
    assert_eq!(
        series(&rows(&client, &request, "Gauge").await?),
        (of(&["eu 06 30", "us 01 50"]), None)
    );

    let mut sampled = by_region(MEASURED, AggregationType::Max)?;
    sampled.include_sample_attributes = true;
    let found = rows(&client, &sampled, "Gauge").await?;
    assert!(
        found
            .iter()
            .any(|row| row["attributes"] == json!({ "region": "eu", "severity": "Major" })),
        "{found:?}"
    );
    Ok(())
}
