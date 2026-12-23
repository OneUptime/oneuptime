//! Metrics aggregated by the value of an attribute, as a chart with a line for each region reads
//! them, on a real ClickHouse (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): every way Node's `MetricService` aggregates them answers a row
//! for each bucket of each value, with the value in its `attributes`, and a read of the top series
//! says how many there are in all.

use chrono::{DateTime, Duration, Utc};
use ou_db_ch::{
    insert_mutable_metric_points, AggregateRequest, AggregationInterval, AggregationType,
    ClickHouseClient, ClickHouseError, LogProjectionRouter, MetricRollupRouter, MetricRouteTarget,
    MetricRoutingHints, MutableMetricPoint, QuerySettings, TopKConfig, TopKRankBy,
};
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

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

/// Regression test for A5-T4-03: MutableMetricItem aggregates must qualify outer WHERE predicates
/// (`time`, `value`, `isDeleted`, `retentionDate`) with `mutable_metric_latest.` so:
/// 1. `AggregationInterval::Total` (`min(time) as time`) with a `time` filter does not fail with
///    ClickHouse `Code: 184 ILLEGAL_AGGREGATION`.
/// 2. Filtering on `value` (`GreaterThan` / `LessThan`) does not fail with `ILLEGAL_AGGREGATION`.
/// 3. Bucketed intervals (`OneHour`) filter `mutable_metric_latest.time` rather than the bucket
///    timestamp alias, accurately excluding points outside a sub-hour `[start, end]` window.
#[tokio::test]
async fn live_mutable_metric_outer_where_qualified_total_value_and_bucket_bounds() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse().await?);
    let project_id = "11111111-1111-4000-8000-0000000000a3";
    let metric_name = "oneuptime.incident.time_to_acknowledge";
    // Anchor at a whole-hour boundary in the near past so points inside the same hour test
    // bucketed boundary filtering against `toStartOfHour(time) as time`.
    let now = Utc::now();
    let hour_start = now
        - Duration::minutes(i64::from(now.format("%M").to_string().parse::<u32>()?))
        - Duration::seconds(i64::from(now.format("%S").to_string().parse::<u32>()?))
        - Duration::hours(1);
    let t_early = hour_start + Duration::minutes(10);
    let t_mid = hour_start + Duration::minutes(30);
    let t_late = hour_start + Duration::minutes(50);

    let pts = vec![
        MutableMetricPoint {
            name: metric_name.to_string(),
            metric_point_id: "p-early".to_string(),
            metric_point_type: "Gauge".to_string(),
            time: t_early,
            value: 10.0,
            attributes: BTreeMap::new(),
        },
        MutableMetricPoint {
            name: metric_name.to_string(),
            metric_point_id: "p-mid".to_string(),
            metric_point_type: "Gauge".to_string(),
            time: t_mid,
            value: 50.0,
            attributes: BTreeMap::new(),
        },
        MutableMetricPoint {
            name: metric_name.to_string(),
            metric_point_id: "p-late".to_string(),
            metric_point_type: "Gauge".to_string(),
            time: t_late,
            value: 200.0,
            attributes: BTreeMap::new(),
        },
    ];
    insert_mutable_metric_points(&client, project_id, "Incident", "inc-a3", &pts, 365).await?;

    let router = MetricRollupRouter::new(client.database());

    let iso = |dt: DateTime<Utc>| dt.to_rfc3339();
    // 1. Total interval + time InBetween + value GreaterThan (previously threw ILLEGAL_AGGREGATION).
    let win_start = hour_start + Duration::minutes(20);
    let win_end = hour_start + Duration::minutes(55);
    let total_req = AggregateRequest {
        query: json!({
            "projectId": project_id,
            "name": metric_name,
            "time": { "_type": "InBetween", "startValue": iso(win_start), "endValue": iso(win_end) },
            "value": { "_type": "GreaterThan", "value": 100.0 },
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
        start_timestamp: win_start,
        end_timestamp: win_end,
        aggregation_type: AggregationType::Sum,
        aggregate_column_name: "value".into(),
        aggregation_timestamp_column_name: "time".into(),
        aggregation_interval: Some(AggregationInterval::Total),
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![],
        limit: 100,
        skip: 0,
    };
    let total_plan = router.route_aggregate(&total_req, &MetricRoutingHints::default())?;
    assert_eq!(total_plan.target, MetricRouteTarget::MutableMetric);
    let sql = &total_plan.compiled.statement.sql;
    assert!(
        sql.contains("mutable_metric_latest.isDeleted = false")
            && sql.contains("mutable_metric_latest.retentionDate >= now()")
            && total_plan
                .compiled
                .statement
                .params
                .values()
                .any(|v| v == "mutable_metric_latest"),
        "expected qualified mutable_metric_latest outer WHERE, got: {sql}"
    );
    let total_rows = client
        .query_statement_json_values(&total_plan.compiled.statement, &QuerySettings::interactive())
        .await?;
    assert_eq!(total_rows.len(), 1);
    assert_eq!(total_rows[0].get("value").and_then(figure), Some(200.0));

    // 2. Bucketed OneHour interval with sub-hour window [hour_start+20m, hour_start+40m]:
    // With unqualified `time`, ClickHouse compared `toStartOfHour(time)` (== hour_start) against
    // `>= hour_start+20m` and dropped every point! With `mutable_metric_latest.time`, only p-mid (50.0) matches.
    let sub_start = hour_start + Duration::minutes(20);
    let sub_end = hour_start + Duration::minutes(40);
    let bucket_req = AggregateRequest {
        query: json!({
            "projectId": project_id,
            "name": metric_name,
            "time": { "_type": "InBetween", "startValue": iso(sub_start), "endValue": iso(sub_end) },
        })
        .as_object()
        .cloned()
        .unwrap_or_default(),
        start_timestamp: sub_start,
        end_timestamp: sub_end,
        aggregation_type: AggregationType::Sum,
        aggregate_column_name: "value".into(),
        aggregation_timestamp_column_name: "time".into(),
        aggregation_interval: Some(AggregationInterval::Hour),
        timezone: None,
        group_by: vec![],
        group_by_attribute_keys: vec![],
        include_sample_attributes: false,
        top_k: None,
        sort: vec![],
        limit: 100,
        skip: 0,
    };
    let bucket_plan = router.route_aggregate(&bucket_req, &MetricRoutingHints::default())?;
    assert_eq!(bucket_plan.target, MetricRouteTarget::MutableMetric);
    let bucket_rows = client
        .query_statement_json_values(&bucket_plan.compiled.statement, &QuerySettings::interactive())
        .await?;
    assert_eq!(bucket_rows.len(), 1, "sub-hour window must match p-mid");
    assert_eq!(bucket_rows[0].get("value").and_then(figure), Some(50.0));

    Ok(())
}
