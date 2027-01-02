//! Histograms that are sent as running totals, as OpenTelemetry's SDKs send them unless they are
//! told otherwise and as Prometheus counts them: each point repeats all that was measured since
//! its series began. A chart reads what was measured in the time it is asked for, on a real
//! ClickHouse (`OU_TEST_CLICKHOUSE_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use crate::grouped_metrics_live::{by_region, figure, point, rows, top, START};
use chrono::{DateTime, Duration, Utc};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{
    AggregationInterval, AggregationType, ClickHouseClient, MetricRollupRouter, MetricRoutingHints,
    TopKRankBy,
};
use serde_json::{json, Value};

type TestError = Box<dyn std::error::Error>;
type TestResult = Result<(), TestError>;

/// How the same measurements are sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sent {
    /// In one point, with buckets between given bounds.
    Explicit,
    /// In one point, with buckets each of which ends at twice its start.
    Exponential,
    /// As Prometheus does: a counter for each bucket.
    Buckets,
}

impl Sent {
    const ALL: [Self; 3] = [Self::Explicit, Self::Exponential, Self::Buckets];

    fn metric(self) -> &'static str {
        match self {
            Self::Explicit => "http.server.request.duration",
            Self::Exponential => "db.client.operation.duration",
            Self::Buckets => "http_request_duration_seconds_bucket",
        }
    }

    /// What a percentile says of requests that took 0.05 and of ones that took 3 seconds: the
    /// middle of their buckets.
    fn fast_and_slow(self) -> [f64; 2] {
        match self {
            Self::Explicit | Self::Buckets => [0.05, 3.0],
            Self::Exponential => [-4.5, 1.5].map(|power: f64| power.exp2()),
        }
    }
}

/// A point of a histogram.
struct Point<'a> {
    /// When it was sent, in seconds of the time asked for.
    at: i64,
    /// When its series began, if it says so.
    began: Option<i64>,
    temporality: &'a str,
    attributes: Value,
    /// What it holds: each value with how many there were of it.
    holds: &'a [(f64, i64)],
}

const BOUNDS: [f64; 4] = [0.1, 0.5, 1.0, 2.0];

impl Point<'_> {
    /// Its rows, as ingestion stores them.
    fn rows(&self, sent: Sent) -> Result<Vec<String>, TestError> {
        let mut common = json!({ "aggregationTemporality": self.temporality });
        if let Some(began) = self.began {
            let start = START.parse::<DateTime<Utc>>()? + Duration::seconds(began);
            common["startTime"] = json!(start.format("%Y-%m-%d %H:%M:%S%.9f").to_string());
            common["startTimeUnixNano"] = json!(start.timestamp_nanos_opt());
        }
        let row = |attributes: &Value, columns: Value| {
            let mut all = common.clone();
            if let (Some(all), Value::Object(columns)) = (all.as_object_mut(), columns) {
                all.extend(columns);
            }
            point(sent.metric(), self.at, attributes.clone(), all)
        };
        let count = |takes: &dyn Fn(f64) -> bool| -> i64 {
            let taken = self.holds.iter().filter(|(value, _)| takes(*value));
            taken.map(|(_, times)| times).sum()
        };
        if sent == Sent::Buckets {
            let mut rows = Vec::new();
            for bound in BOUNDS.into_iter().chain([f64::INFINITY]) {
                let mut attributes = self.attributes.clone();
                let le = Some(bound).filter(|bound| bound.is_finite());
                attributes["le"] = json!(le.map_or("+Inf".to_owned(), |bound| bound.to_string()));
                let counter = count(&|value| value <= bound);
                let columns = json!({ "metricPointType": "Sum", "value": counter });
                rows.push(row(&attributes, columns)?);
            }
            return Ok(rows);
        }
        let held = || self.holds.iter().filter(|(_, times)| *times > 0);
        let sum: f64 = held().map(|(value, times)| value * *times as f64).sum();
        let mut columns = json!({
            "count": count(&|_| true),
            "sum": sum,
            "value": sum,
            "min": held().map(|(value, _)| *value).reduce(f64::min),
            "max": held().map(|(value, _)| *value).reduce(f64::max),
        });
        if sent == Sent::Explicit {
            columns["metricPointType"] = json!("Histogram");
            columns["explicitBounds"] = json!(BOUNDS);
            let buckets: Vec<i64> = (0..=BOUNDS.len())
                .map(|bucket| {
                    let after = bucket
                        .checked_sub(1)
                        .map_or(f64::NEG_INFINITY, |at| BOUNDS[at]);
                    let until = BOUNDS.get(bucket).copied().unwrap_or(f64::INFINITY);
                    count(&|value| after < value && value <= until)
                })
                .collect();
            columns["bucketCounts"] = json!(buckets);
        } else {
            columns["metricPointType"] = json!("ExponentialHistogram");
            columns["scale"] = json!(0);
            columns["zeroCount"] = json!(count(&|value| value == 0.0));
            for (side, sign) in [("positive", 1.0), ("negative", -1.0)] {
                // The bucket of a value: that of 3 ends at 4, the second power of two.
                let bucket = |value: f64| (value * sign).log2().ceil() as i64 - 1;
                let of_side = || held().filter(|(value, _)| value * sign > 0.0);
                let first = of_side().map(|(value, _)| bucket(*value)).min();
                let last = of_side().map(|(value, _)| bucket(*value)).max();
                let (Some(first), Some(last)) = (first, last) else {
                    continue;
                };
                let buckets: Vec<i64> = (first..=last)
                    .map(|at| count(&|value| value * sign > 0.0 && bucket(value) == at))
                    .collect();
                columns[format!("{side}Offset")] = json!(first);
                columns[format!("{side}BucketCounts")] = json!(buckets);
            }
        }
        Ok(vec![row(&self.attributes, columns)?])
    }
}

async fn insert(client: &ClickHouseClient, sent: Sent, points: &[Point<'_>]) -> TestResult {
    let mut rows = String::new();
    for point in points {
        rows.extend(point.rows(sent)?);
    }
    client
        .insert_json_each_row_bytes("MetricItemV3", rows.as_bytes())
        .await?;
    Ok(())
}

/// The figures of the ten minutes asked for, each with the minute its step begins and the value of
/// `by`, if they are told apart by one.
async fn figures(
    client: &ClickHouseClient,
    sent: Sent,
    aggregation: AggregationType,
    interval: AggregationInterval,
    by: Option<&str>,
) -> Result<Vec<(String, String, f64)>, TestError> {
    let mut request = by_region(sent.metric(), aggregation)?;
    request.aggregation_interval = Some(interval);
    request.group_by_attribute_keys = by.map(str::to_owned).into_iter().collect();
    // As the Dashboard asks for the slowest routes.
    request.top_k = by.and_then(|_| top(11, TopKRankBy::Max));
    let point_type = match sent {
        Sent::Buckets => "Sum",
        Sent::Explicit | Sent::Exponential => "Histogram",
    };
    let mut figures = Vec::new();
    for row in rows(client, &request, point_type).await? {
        let row = Value::Object(row);
        let of = by.and_then(|by| row["attributes"][by].as_str());
        let minute = row["time"].as_str().and_then(|time| time.get(14..16));
        figures.push((
            minute.ok_or("no time")?.to_owned(),
            of.unwrap_or_default().to_owned(),
            figure(&row["value"]).ok_or("no figure")?,
        ));
    }
    figures.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
    Ok(figures)
}

/// The figures of the whole time and of each five minutes of it, of one series.
async fn whole_and_halves(
    client: &ClickHouseClient,
    sent: Sent,
    aggregation: AggregationType,
) -> Result<(Vec<f64>, Vec<(String, f64)>), TestError> {
    let whole = AggregationInterval::Total;
    let whole = figures(client, sent, aggregation, whole, None).await?;
    let halves = AggregationInterval::FiveMinutes;
    let halves = figures(client, sent, aggregation, halves, None).await?;
    Ok((
        whole.into_iter().map(|(_, _, value)| value).collect(),
        halves
            .into_iter()
            .map(|(minute, _, value)| (minute, value))
            .collect(),
    ))
}

fn close(read: &[f64], expected: &[f64]) -> bool {
    let pairs = read.iter().zip(expected);
    read.len() == expected.len()
        && pairs
            .into_iter()
            .all(|(read, expected)| (read - expected).abs() < 1e-6)
}

/// A service has answered 100,000 requests at once since it was started two days ago. Five minutes
/// ago it became slow: ten requests a minute that take 3 seconds.
#[tokio::test]
async fn a_service_that_becomes_slow_after_days_reads_its_slow_requests_alone() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    for sent in Sent::ALL {
        let mut measured = vec![[(0.05, 100_000), (3.0, 0)]];
        for minute in 0..10 {
            let mut now = measured[measured.len() - 1];
            now[usize::from(minute >= 5)].1 += 10;
            measured.push(now);
        }
        let points: Vec<Point<'_>> = (-1..)
            .zip(&measured)
            .map(|(minute, holds)| Point {
                at: 60 * minute + 30,
                began: Some(-172_800),
                temporality: "Cumulative",
                attributes: json!({}),
                holds,
            })
            .collect();
        insert(&client, sent, &points).await?;

        let [fast, slow] = sent.fast_and_slow();
        // A half of the requests was fast, and so P50 is that of a fast one.
        let mut expected = vec![
            (AggregationType::P50, fast, [fast, slow]),
            (AggregationType::P90, slow, [fast, slow]),
            (AggregationType::P95, slow, [fast, slow]),
            (AggregationType::P99, slow, [fast, slow]),
        ];
        if sent != Sent::Buckets {
            expected.extend([
                (AggregationType::Count, 100.0, [50.0, 50.0]),
                (AggregationType::Sum, 152.5, [2.5, 150.0]),
                (AggregationType::Avg, 1.525, [0.05, 3.0]),
                (AggregationType::Max, 3.0, [0.05, 3.0]),
                // Only that they took longer than 2 seconds is known of the slow ones by then.
                (AggregationType::Min, 0.05, [0.05, 2.0]),
            ]);
        }
        for (aggregation, of_all, of_halves) in expected {
            let (whole, halves) = whole_and_halves(&client, sent, aggregation).await?;
            let case = format!("{aggregation:?} of {sent:?}: {whole:?} {halves:?}");
            assert!(close(&whole, &[of_all]), "{case}");
            let minutes: Vec<&str> = halves.iter().map(|(minute, _)| minute.as_str()).collect();
            assert_eq!(minutes, ["00", "05"], "{case}");
            let halves: Vec<f64> = halves.iter().map(|(_, value)| *value).collect();
            assert!(close(&halves, &of_halves), "{case}");
        }
    }
    Ok(())
}

/// Two pages measure how long an interaction took, one of them once, and send it again every
/// minute for as long as they are open.
#[tokio::test]
async fn what_was_measured_once_counts_once_however_often_it_is_sent() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    for sent in Sent::ALL {
        let once = [(3.0, 1)];
        let later = [(3.0, 1), (0.05, 3)];
        let page = |route: &str, minute: i64, holds| Point {
            at: 60 * minute + 10,
            began: Some(5),
            temporality: "Cumulative",
            attributes: json!({ "app.route": route }),
            holds,
        };
        let mut points = Vec::new();
        for minute in 0..10 {
            points.push(page("/checkout", minute, &once[..]));
            // The other one measures three more in its seventh minute.
            let cart = if minute < 6 { &once[..] } else { &later[..] };
            points.push(page("/cart", minute, cart));
        }
        insert(&client, sent, &points).await?;

        let (whole, halves) = (AggregationInterval::Total, AggregationInterval::FiveMinutes);
        let read = async |aggregation, interval| {
            let by = Some("app.route");
            let read = figures(&client, sent, aggregation, interval, by).await?;
            let read = read.iter().map(|(minute, route, value)| {
                format!("{minute} {route} {}", (value * 1e6).round() / 1e6)
            });
            Ok::<_, TestError>(read.collect::<Vec<_>>())
        };
        let [fast, slow] = sent
            .fast_and_slow()
            .map(|value| (value * 1e6).round() / 1e6);
        assert_eq!(
            read(AggregationType::P75, whole).await?,
            [format!("00 /cart {fast}"), format!("00 /checkout {slow}")],
            "{sent:?}"
        );
        assert_eq!(
            read(AggregationType::P75, halves).await?,
            [
                format!("00 /cart {slow}"),
                format!("00 /checkout {slow}"),
                format!("05 /cart {fast}"),
            ],
            "{sent:?}"
        );
        if sent == Sent::Buckets {
            continue;
        }
        assert_eq!(
            read(AggregationType::Count, whole).await?,
            ["00 /cart 4", "00 /checkout 1"],
            "{sent:?}"
        );
        // Nothing was measured on the other page in the second half: that is a number of 0, and
        // no average.
        assert_eq!(
            read(AggregationType::Count, halves).await?,
            [
                "00 /cart 1",
                "00 /checkout 1",
                "05 /cart 3",
                "05 /checkout 0"
            ],
            "{sent:?}"
        );
        assert_eq!(
            read(AggregationType::Avg, whole).await?,
            ["00 /cart 0.7875", "00 /checkout 3"],
            "{sent:?}"
        );
        assert_eq!(
            read(AggregationType::Avg, halves).await?,
            ["00 /cart 3", "00 /checkout 3", "05 /cart 0.05"],
            "{sent:?}"
        );
    }
    Ok(())
}

/// A series counts from zero again when what sends it is started again, and nobody knows what was
/// measured before a first point that does not say since when it counts.
#[tokio::test]
async fn a_series_that_starts_again_counts_from_zero() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let day = 86_400;
    let histories = [
        // It says when it started: 4 before that, and 7 since.
        (
            "says",
            vec![
                (-30, Some(-day), 900),
                (30, Some(-day), 904),
                (90, Some(60), 5),
                (150, Some(60), 7),
            ],
            11.0,
        ),
        // It says nothing, and its count falls: the same.
        (
            "falls",
            vec![
                (-30, None, 900),
                (30, None, 904),
                (90, None, 5),
                (150, None, 7),
            ],
            11.0,
        ),
        // It begins at its first point, as a Collector says of what it sees for the first time.
        (
            "first seen",
            vec![(30, Some(30), 5_000), (90, Some(30), 5_004)],
            4.0,
        ),
        // The same without a word about it.
        (
            "first point",
            vec![(30, None, 5_000), (90, None, 5_004)],
            4.0,
        ),
        // It began long ago, and nothing was read of it for hours.
        (
            "silent before",
            vec![
                (-7_200, Some(-day), 10),
                (30, Some(-day), 5_000),
                (90, Some(-day), 5_004),
            ],
            4.0,
        ),
    ];
    for sent in Sent::ALL {
        for (pod, history, _) in &histories {
            for (at, began, times) in history {
                let point = Point {
                    at: *at,
                    began: *began,
                    temporality: "Cumulative",
                    attributes: json!({ "pod": pod }),
                    holds: &[(3.0, *times)],
                };
                insert(&client, sent, &[point]).await?;
            }
        }
        if sent == Sent::Buckets {
            continue;
        }
        let interval = AggregationInterval::Total;
        for (aggregation, times) in [(AggregationType::Count, 1.0), (AggregationType::Sum, 3.0)] {
            let mut expected: Vec<(String, String, f64)> = histories
                .iter()
                .map(|(pod, _, count)| ("00".to_owned(), pod.to_string(), count * times))
                .collect();
            expected.sort_by(|a, b| a.1.cmp(&b.1));
            let read = figures(&client, sent, aggregation, interval, Some("pod")).await?;
            assert_eq!(read, expected, "{aggregation:?} of {sent:?}");
        }
    }
    // The buckets of Prometheus are judged each by itself: all of them say 3 seconds.
    let interval = AggregationInterval::Total;
    let read = figures(
        &client,
        Sent::Buckets,
        AggregationType::P50,
        interval,
        Some("pod"),
    )
    .await?;
    assert_eq!(read.len(), histories.len(), "{read:?}");
    assert!(read.iter().all(|(_, _, value)| *value == 3.0), "{read:?}");
    Ok(())
}

/// A point that holds what was measured since the one before it is read as it is.
#[tokio::test]
async fn what_is_sent_point_by_point_is_added_up_as_it_is() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    for sent in [Sent::Explicit, Sent::Exponential] {
        for temporality in ["Delta", ""] {
            let pod = json!({ "pod": temporality });
            let points = [(0, 40), (1, 10), (6, 10)].map(|(minute, times)| Point {
                at: 60 * minute + 10,
                began: Some(60 * minute - 50),
                temporality,
                attributes: pod.clone(),
                holds: match times {
                    40 => &[(0.05, 40)],
                    _ => &[(3.0, 10)],
                },
            });
            insert(&client, sent, &points).await?;
        }
        let [fast, slow] = sent.fast_and_slow();
        for (aggregation, of_all, of_halves) in [
            (AggregationType::Count, 120.0, [100.0, 20.0]),
            (AggregationType::Sum, 124.0, [64.0, 60.0]),
            (AggregationType::Avg, 124.0 / 120.0, [0.64, 3.0]),
            (AggregationType::Min, 0.05, [0.05, 3.0]),
            (AggregationType::Max, 3.0, [3.0, 3.0]),
            (AggregationType::P50, fast, [fast, slow]),
            (AggregationType::P95, slow, [slow, slow]),
        ] {
            let (whole, halves) = whole_and_halves(&client, sent, aggregation).await?;
            let halves: Vec<f64> = halves.into_iter().map(|(_, value)| value).collect();
            let case = format!("{aggregation:?} of {sent:?}: {whole:?} {halves:?}");
            assert!(close(&whole, &[of_all]), "{case}");
            assert!(close(&halves, &of_halves), "{case}");
        }
    }
    Ok(())
}

/// Some senders also send a point where nothing was measured: here of a route nobody asked for,
/// and of both routes in the last five minutes. It is no request that took 0 seconds.
#[tokio::test]
async fn a_point_that_measured_nothing_is_no_measurement_of_0() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    for sent in [Sent::Explicit, Sent::Exponential] {
        for (route, times) in [("/pay", 10), ("/cart", 0)] {
            let points = [(0, times), (6, 0)].map(|(minute, times)| Point {
                at: 60 * minute + 10,
                began: Some(60 * minute - 50),
                temporality: "Delta",
                attributes: json!({ "route": route }),
                holds: match times {
                    0 => &[],
                    _ => &[(3.0, 10)],
                },
            });
            insert(&client, sent, &points).await?;
        }
        let [_, slow] = sent.fast_and_slow();
        for (aggregation, of_all, of_halves) in [
            (AggregationType::Count, 10.0, vec![10.0, 0.0]),
            (AggregationType::Sum, 30.0, vec![30.0, 0.0]),
            (AggregationType::Avg, 3.0, vec![3.0]),
            (AggregationType::Min, 3.0, vec![3.0]),
            (AggregationType::Max, 3.0, vec![3.0]),
            (AggregationType::P95, slow, vec![slow]),
        ] {
            let (whole, halves) = whole_and_halves(&client, sent, aggregation).await?;
            let halves: Vec<f64> = halves.into_iter().map(|(_, value)| value).collect();
            let case = format!("{aggregation:?} of {sent:?}: {whole:?} {halves:?}");
            assert!(close(&whole, &[of_all]), "{case}");
            assert!(close(&halves, &of_halves), "{case}");
        }
    }
    Ok(())
}

/// 950 queries returned nothing and 50 returned 8 rows. An exponential histogram counts the first
/// in a bucket of their own, and what is below 0 in others.
#[tokio::test]
async fn a_percentile_counts_the_values_that_were_0_and_those_below() -> TestResult {
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let by = Some("sent");
    // The middle of the bucket from 4 to 8, and of the one from -2 to -1.
    let (eight, below) = (2.5_f64.exp2(), -(0.5_f64.exp2()));
    let queries: [&[(f64, i64)]; 2] = [&[(0.0, 700), (8.0, 20)], &[(0.0, 950), (8.0, 50)]];
    let more: [&[(f64, i64)]; 2] = [&[(0.0, 700), (8.0, 20)], &[(0.0, 250), (8.0, 30)]];
    let mut points = Vec::new();
    for (temporality, holds) in [("Cumulative", queries), ("Delta", more)] {
        points.extend([10, 70].into_iter().zip(holds).map(|(at, holds)| Point {
            at,
            began: Some(5),
            temporality,
            attributes: json!({ "sent": temporality }),
            holds,
        }));
    }
    // A minute that held nothing but zeros counts with all of them.
    let minutes: [&[(f64, i64)]; 2] = [&[(0.0, 600)], &[(8.0, 400)]];
    // Six in ten are below 0.
    let signs: [&[(f64, i64)]; 2] = [&[(-2.0, 60), (0.0, 10)], &[(8.0, 30)]];
    for (sent, holds) in [("zeros", minutes), ("signs", signs)] {
        points.extend([10, 70].into_iter().zip(holds).map(|(at, holds)| Point {
            at,
            began: None,
            temporality: "Delta",
            attributes: json!({ "sent": sent }),
            holds,
        }));
    }
    insert(&client, Sent::Exponential, &points).await?;

    for (percentile, expected) in [
        (AggregationType::P50, [0.0, 0.0, below, 0.0]),
        (AggregationType::P75, [0.0, 0.0, eight, eight]),
        (AggregationType::P90, [0.0, 0.0, eight, eight]),
        (AggregationType::P99, [eight; 4]),
    ] {
        let whole = AggregationInterval::Total;
        let read = figures(&client, Sent::Exponential, percentile, whole, by).await?;
        let of: Vec<&str> = read.iter().map(|(_, of, _)| of.as_str()).collect();
        assert_eq!(of, ["Cumulative", "Delta", "signs", "zeros"]);
        let read: Vec<f64> = read.iter().map(|(_, _, value)| *value).collect();
        assert!(close(&read, &expected), "{percentile:?}: {read:?}");
    }
    Ok(())
}

/// A histogram may be sent with thousands of buckets. ClickHouse before 26.8 copies a list that a
/// lambda takes from outside once for each element it goes through: of as many buckets, that is
/// the square of their number.
#[tokio::test]
async fn a_histogram_of_many_buckets_is_read_in_memory_in_line_with_their_number() -> TestResult {
    const BUCKETS: i64 = 4_000;
    let (_db, client) = ou_testkit::or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let (bounds, powers, counters) = ("sizes", "powers", "sizes_bucket");
    let times = |count: i64, buckets: i64| vec![count; buckets as usize];
    let histogram = |metric: &str, at: i64, counts: Vec<i64>, mut columns: Value| {
        let count: i64 = counts.iter().sum();
        let of_kind = match metric {
            "powers" => ("ExponentialHistogram", "positiveBucketCounts"),
            _ => ("Histogram", "bucketCounts"),
        };
        columns["metricPointType"] = json!(of_kind.0);
        columns[of_kind.1] = json!(counts);
        columns["aggregationTemporality"] = json!("Cumulative");
        columns["count"] = json!(count);
        columns["sum"] = json!(count);
        point(metric, at, json!({}), columns)
    };
    // Each bucket holds one value more than at the point before the time asked for. Of the powers,
    // two buckets were made one since.
    let limits: Vec<i64> = (1..BUCKETS).collect();
    let mut points = vec![
        histogram(
            bounds,
            -50,
            times(1, BUCKETS),
            json!({ "explicitBounds": limits }),
        )?,
        histogram(
            bounds,
            10,
            times(2, BUCKETS),
            json!({ "explicitBounds": limits }),
        )?,
        histogram(powers, -50, times(1, 2 * BUCKETS), json!({ "scale": 5 }))?,
        histogram(powers, 10, times(3, BUCKETS), json!({ "scale": 4 }))?,
    ];
    for (at, holds) in [(-50, 1), (10, 2)] {
        for bound in 1..=BUCKETS {
            let counter = json!({ "metricPointType": "Sum", "value": holds * bound });
            points.push(point(
                counters,
                at,
                json!({ "le": bound.to_string() }),
                counter,
            )?);
        }
    }
    client
        .insert_json_each_row_bytes("MetricItemV3", points.concat().as_bytes())
        .await?;

    let power = |bucket: f64| (bucket / 16.0).exp2();
    let (middle, last) = (BUCKETS as f64 / 2.0, BUCKETS as f64);
    for (metric, aggregation, expected) in [
        (bounds, AggregationType::P50, middle),
        (bounds, AggregationType::Max, (last - 1.0) * 1.5),
        (powers, AggregationType::P50, power(middle)),
        (powers, AggregationType::Max, power(last)),
        (counters, AggregationType::P50, middle),
    ] {
        let mut request = by_region(metric, aggregation)?;
        request.aggregation_interval = Some(AggregationInterval::Total);
        request.group_by_attribute_keys = Vec::new();
        let hints = MetricRoutingHints {
            holds_distributions: metric != counters,
            ..MetricRoutingHints::default()
        };
        let mut compiled = MetricRollupRouter::new(client.database())
            .route_aggregate(&request, &hints)?
            .compiled;
        // The statement ends with its settings.
        let statement = compiled
            .statement
            .push_sql(", enable_lazy_columns_replication = 0, max_memory_usage = 134217728");
        let rows = client
            .query_statement_json_values(statement, &compiled.settings)
            .await?;
        let read = rows.first().and_then(|row| figure(&row["value"]));
        // Half a bucket is as near as a percentile comes.
        assert!(
            read.is_some_and(|read| (read / expected - 1.0).abs() < 0.03),
            "{metric} {aggregation:?}: {read:?}, not {expected}"
        );
    }
    Ok(())
}
