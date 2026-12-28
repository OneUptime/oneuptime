//! How much a PromQL query may read of a project's metrics, and what it is told beyond that
//! (#17230); and what it makes of counters that say what they counted since the last point
//! (#17090).

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::DateTime;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::ClickHouseClient;
use serde_json::{json, Value};

use crate::common::{
    inlined_statement, ndjson, owner_headers, send_json, telemetry_row, HeaderCallers,
    MockClickHouse, TEST_SERVICE_ID, TEST_TENANT_ID, TIMED_OUT,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// 2026-05-14 16:06:00, in seconds.
const BEGUN: i64 = 1_778_774_760;

const TOO_MANY_SAMPLES: &str = "The query needs more than 5,000,000 samples. Shorten the time \
     range, add label matchers, or use a larger step.";

/// What `query` is answered, at one time or at each step of a range.
async fn ask(
    router: &Router,
    query: &str,
    times: Value,
) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
    let route = if times.get("time").is_some() {
        "query"
    } else {
        "query_range"
    };
    let mut body = times;
    body["query"] = json!(query);
    let path = format!("/prometheus/api/v1/{route}");
    let (status, answer) =
        send_json(router, Method::POST, &path, &owner_headers(), Some(body)).await?;
    Ok((status, serde_json::from_str(&answer)?))
}

/// A sample: when, in seconds, and its value.
type Sample = (f64, f64);

/// The samples of each series in the answer to `query`, by its labels.
async fn series(
    router: &Router,
    query: &str,
    times: Value,
) -> Result<BTreeMap<String, Vec<Sample>>, Box<dyn std::error::Error>> {
    let (status, answer) = ask(router, query, times).await?;
    assert_eq!(status, StatusCode::OK, "{query}: {answer}");
    let sample = |sample: &Value| {
        Some((
            sample[0].as_f64()?,
            sample[1].as_str()?.parse::<f64>().ok()?,
        ))
    };
    let found = answer["data"]["result"].as_array().into_iter().flatten();
    Ok(found
        .map(|series| {
            let samples = match series["values"].as_array() {
                Some(values) => values.iter().filter_map(sample).collect(),
                None => sample(&series["value"]).into_iter().collect(),
            };
            (series["metric"].to_string(), samples)
        })
        .collect())
}

fn refused(kind: &str, sentence: &str) -> Value {
    json!({ "status": "error", "errorType": kind, "error": sentence })
}

fn router(clickhouse: &ClickHouseClient) -> Router {
    analytics_router(Arc::new(AnalyticsApiState::new(
        clickhouse.clone(),
        Arc::new(HeaderCallers),
    )))
}

/// 100 pods that send how long they have been up every 15 seconds make 600,000 points in 25
/// hours. With those of their disks it is more than a million.
#[tokio::test]
async fn a_query_reads_up_to_a_million_points() -> TestResult {
    let tables = ["MetricItemV3", "MutableMetricItem"];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    for (name, count) in [("up_seconds_total", 600_000), ("disk_bytes_total", 500_000)] {
        clickhouse
            .execute(&format!(
                "INSERT INTO MetricItemV3 (_id, createdAt, projectId, primaryEntityId, \
                 retentionDate, name, metricPointType, aggregationTemporality, isMonotonic, \
                 attributes, value, time, timeUnixNano) \
                 SELECT toString(number), now(), '{TEST_TENANT_ID}', '{TEST_SERVICE_ID}', \
                 toDateTime('2099-01-01 00:00:00'), '{name}', 'Sum', 'Cumulative', true, \
                 map('pod', concat('pod-', toString(number % 100)), 'region', 'eu-west-1'), \
                 intDiv(number, 100) * 15, \
                 toDateTime64({BEGUN} + intDiv(number, 100) * 15, 9, 'UTC') AS at, \
                 toUnixTimestamp64Nano(at) FROM numbers({count})"
            ))
            .await?;
    }
    let router = router(&clickhouse);
    let day = json!({ "start": BEGUN + 600, "end": BEGUN + 89_700, "step": "300s" });

    let chart = series(&router, "sum(rate(up_seconds_total[5m]))", day.clone()).await?;
    let samples = chart.values().next().ok_or("a series")?;
    assert_eq!(samples.len(), 298);
    // Each of them is up for a second a second.
    let is_up = |(_, pods): &Sample| (pods - 100.0).abs() < 1e-6;
    assert!(samples.iter().all(is_up), "{samples:?}");

    // What a series is was sent once, or once for each hundred thousand points: not 600,000
    // times.
    clickhouse.execute("SYSTEM FLUSH LOGS query_log").await?;
    let rows = clickhouse
        .execute(&format!(
            "SELECT max(result_rows) FROM system.query_log WHERE event_date >= yesterday() \
             AND current_database = '{}' AND type = 'QueryFinish' AND is_initial_query \
             AND query LIKE '%groupArray((timestampMs%'",
            clickhouse.database()
        ))
        .await?;
    let rows: u64 = rows.trim().parse()?;
    assert!((100..=700).contains(&rows), "{rows}");

    let both = r#"sum(rate({__name__=~"up_.+|disk_.+"}[5m]))"#;
    let (status, answer) = ask(&router, both, day).await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let sentence = "The query reads more than 1,000,000 metric points. Add label matchers, \
         shorten the time range, or use a larger step.";
    assert_eq!(answer, refused("execution", sentence));
    Ok(())
}

/// Five million samples are the most for one query, wherever they come from.
#[tokio::test]
async fn a_query_is_refused_for_all_the_samples_it_needs() -> TestResult {
    // 2,000 points of a histogram with a thousand buckets.
    let histogram = |name: &str| {
        let bounds: Vec<i64> = (1..1_000).collect();
        let times: Vec<i64> = (0..2_000).map(|place| BEGUN * 1_000 - place).collect();
        ndjson(&[json!({
            "name": name,
            "metricPointType": "Histogram",
            "aggregationTemporality": "Cumulative",
            "attributes": { "route": "/pay" },
            "timestampsMs": times,
            "values": [],
            "counts": vec![1_000; 2_000],
            "sums": vec![5; 2_000],
            "bucketCounts": vec![vec![1; 1_000]; 2_000],
            "explicitBounds": vec![bounds; 2_000],
            "summaryQuantiles": [],
            "summaryValues": [],
        })])
    };
    let pods: Vec<Value> = (0..500)
        .map(|pod| {
            json!({
                "name": "pods_up",
                "metricPointType": "Gauge",
                "attributes": { "pod": pod.to_string() },
                "timestampsMs": [BEGUN * 1_000],
                "values": [1],
            })
        })
        .collect();
    let sizes = ["a_size", "b_size", "c_size"].map(|name| (name, histogram(name)));
    let pods = ndjson(&pods);
    let mock = MockClickHouse::start(move |request| {
        if request.contains("pods_up") {
            return (200, pods.clone());
        }
        let size = sizes.iter().find(|(name, _)| request.contains(*name));
        (200, size.map_or_else(String::new, |(_, row)| row.clone()))
    })
    .await?;
    let router = mock.router()?;
    let now = json!({ "time": BEGUN });
    let steps = |count: i64| {
        let end = BEGUN as f64 + (count - 1) as f64 * 0.02;
        json!({ "start": BEGUN, "end": end, "step": "20ms" })
    };

    for (query, times, answered) in [
        ("count(a_size_bucket)", now.clone(), Some(1_000.0)),
        // Of three selectors, 2,000,000 each.
        (
            "count(a_size_bucket) + count(b_size_bucket) + count(c_size_bucket)",
            now.clone(),
            None,
        ),
        // Of the steps of a subquery.
        (
            "count_over_time(vector(1)[10d:1s])",
            now.clone(),
            Some(864_000.0),
        ),
        ("count_over_time(vector(1)[60d:1s])", now, None),
        // Of what it answers: of 500 series, or of their sum.
        ("sum(pods_up)", steps(11_000), Some(500.0)),
        ("pods_up", steps(11_000), None),
    ] {
        if let Some(value) = answered {
            let found = series(&router, query, times).await?;
            let samples = found.values().next().ok_or("a series")?;
            assert!(samples.iter().all(|(_, found)| *found == value), "{query}");
            continue;
        }
        let (status, answer) = ask(&router, query, times).await?;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{query}");
        assert_eq!(answer, refused("execution", TOO_MANY_SAMPLES), "{query}");
    }
    Ok(())
}

/// The metrics are read for half a minute, and nobody is shown what ClickHouse says of it.
#[tokio::test]
async fn a_read_that_takes_too_long_is_told_in_plain_words() -> TestResult {
    let mock = MockClickHouse::start(|_| (408, TIMED_OUT.to_string())).await?;
    let router = mock.router()?;
    let too_long = "Reading the metrics took longer than 30 seconds. Shorten the time range or \
         add label matchers.";
    for times in [
        json!({ "time": BEGUN }),
        json!({ "start": BEGUN, "end": BEGUN + 60, "step": "15s" }),
    ] {
        let (status, answer) = ask(&router, r#"up{job="web"}"#, times).await?;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(answer, refused("timeout", too_long));
    }

    let statement = inlined_statement(&mock.last_request().ok_or("a statement")?);
    // A series is a row, with its points as lists, or a few rows if it is long.
    let grouped = "GROUP BY name, metricPointType, aggregationTemporality, attributes, \
         intDiv(rowNumberInAllBlocks(), 100000))";
    for part in [
        "groupArray((timestampMs, value, count, sum, bucketCounts, explicitBounds, \
         summaryQuantiles, summaryValues))",
        grouped,
        "LIMIT 1000001",
        "max_execution_time = 30",
    ] {
        assert!(statement.contains(part), "{part}: {statement}");
    }
    assert!(!statement.contains("max_result_rows"), "{statement}");
    Ok(())
}

/// A counter and a histogram of an exporter that sends what it counted since the last point. The
/// numbers are those of the Node server for the same points.
#[tokio::test]
async fn what_was_counted_since_the_last_point_is_a_running_total() -> TestResult {
    let tables = ["MetricItemV3", "MutableMetricItem"];
    let (_db, clickhouse) = ou_testkit::or_skip!(fresh_clickhouse_tables(&tables).await?);
    let mut points = Vec::new();
    let mut add = |name: &str, second: i64, more: Value| -> TestResult {
        let at = DateTime::from_timestamp(BEGUN + second, 0).ok_or("a time")?;
        let mut point = telemetry_row(at, more);
        point["_id"] = json!(format!("{name}-{second}"));
        point["name"] = json!(name);
        point["aggregationTemporality"] = json!("Delta");
        point["attributes"] = json!({ "host": "web-1" });
        points.push(point);
        Ok(())
    };
    let counted =
        |value: i64| json!({ "metricPointType": "Sum", "isMonotonic": true, "value": value });
    for minute in 1..=10 {
        add("jobs_done", minute * 60, counted(5))?;
        let requests = json!({
            "metricPointType": "Histogram", "count": 10, "sum": 2.5,
            "bucketCounts": [9, 1], "explicitBounds": [1.0],
        });
        add("req_time", minute * 60, requests)?;
    }
    for (second, value) in [(570, 30), (600, 30)] {
        add("bursts_total", second, counted(value))?;
    }
    for (second, value) in [(60, 4), (120, 0), (180, 7), (240, 1), (250, 9), (420, 3)] {
        add("uneven_total", second, counted(value))?;
    }
    clickhouse
        .insert_json_each_row_bytes("MetricItemV3", ndjson(&points).as_bytes())
        .await?;
    let router = router(&clickhouse);
    let now = json!({ "time": BEGUN + 600 });

    for (selector, totals) in [
        (
            "jobs_done_total[10m]",
            vec![5.0, 10.0, 15.0, 20.0, 25.0, 30.0, 35.0, 40.0, 45.0, 50.0],
        ),
        ("uneven_total[10m]", vec![4.0, 4.0, 11.0, 12.0, 21.0, 24.0]),
    ] {
        let found = series(&router, selector, now.clone()).await?;
        let samples = found.into_values().next().ok_or("a series")?;
        let values: Vec<f64> = samples.into_iter().map(|(_, value)| value).collect();
        assert_eq!(values, totals, "{selector}");
    }
    for (query, expected) in [
        ("jobs_done_total", 30.0),
        ("max_over_time(jobs_done_total[10m])", 50.0),
        ("rate(jobs_done_total[10m])", 0.083_333_333_333_333_34),
        ("increase(jobs_done_total[10m])", 50.0),
        ("increase(jobs_done_total[5m])", 25.0),
        ("irate(jobs_done_total[10m])", 0.083_333_333_333_333_33),
        ("resets(jobs_done_total[10m])", 0.0),
        ("jobs_done_total - jobs_done_total offset 5m", 25.0),
        ("deriv(jobs_done_total[10m])", 0.083_333_333_333_333_33),
        ("req_time_count", 60.0),
        (r#"req_time_bucket{le="1"}"#, 54.0),
        ("req_time_sum", 15.0),
        ("rate(req_time_count[5m])", 0.166_666_666_666_666_66),
        ("increase(req_time_count[5m])", 50.0),
        ("resets(req_time_count[5m])", 0.0),
        ("irate(req_time_sum[5m])", 0.041_666_666_666_666_664),
        (
            "histogram_quantile(0.5, rate(req_time_bucket[5m]))",
            0.555_555_555_555_555_6,
        ),
        ("increase(bursts_total[5m])", 45.0),
        ("rate(bursts_total[5m])", 0.15),
        ("irate(bursts_total[5m])", 1.0),
        ("increase(uneven_total[10m])", 25.333_333_333_333_332),
        ("rate(uneven_total[10m])", 0.042_222_222_222_222_22),
        ("irate(uneven_total[10m])", 0.017_647_058_823_529_41),
        ("resets(uneven_total[10m])", 0.0),
        ("delta(uneven_total[10m])", 25.333_333_333_333_332),
        ("idelta(uneven_total[10m])", 3.0),
    ] {
        let found = series(&router, query, now.clone()).await?;
        let values: Vec<f64> = found
            .into_values()
            .flatten()
            .map(|(_, value)| value)
            .collect();
        let is_expected = matches!(values[..], [value] if (value - expected).abs() < 1e-9);
        assert!(is_expected, "{query}: {values:?}, not {expected}");
    }
    Ok(())
}

#[tokio::test]
async fn subquery_dos_and_count_values_explosion_are_refused_quickly() -> TestResult {
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let router = mock.router()?;
    let now = json!({ "time": BEGUN });

    // 1. Empty-selector huge subquery (`[100y:1ms]`) must fail in O(1) without spinning until timeout.
    let started = std::time::Instant::now();
    let (status, answer) = ask(
        &router,
        r#"sum_over_time(up{job="nonexistent"}[100y:1ms])"#,
        now.clone(),
    )
    .await?;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{answer}");
    assert_eq!(answer, refused("execution", TOO_MANY_SAMPLES));
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "empty subquery took {:?}",
        started.elapsed()
    );

    // 2. High-cardinality subquery over count_values (`[2h:1ms]` and `[1h:1ms]`) is bounded in
    //    both steps and distinct series / structural memory without multi-GB allocation.
    for query in [
        "sum(count_over_time(count_values(\"a\", vector(time() - 1700000000))[2h:1ms]))",
        "sum(count_over_time(count_values(\"a\", vector(time() - 1700000000))[1h:1ms]))",
    ] {
        let started = std::time::Instant::now();
        let (status, answer) = ask(&router, query, now.clone()).await?;
        assert_eq!(
            status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{query}: {answer}"
        );
        assert_eq!(answer["errorType"], "execution", "{query}: {answer}");
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{query} took {:?}",
            started.elapsed()
        );
    }
    Ok(())
}
