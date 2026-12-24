//! Turns stored metric points into PromQL series (Node's `PromQLMetricRows.ts`).
//!
//! One OpenTelemetry point becomes the samples it stands for in Prometheus: a gauge's or a sum's
//! is one sample, a histogram's its cumulative buckets, its count and its sum, a summary's its
//! quantiles, its count and its sum. A point with no value and no count is a marker (#11647):
//! the series it would have given a sample to ended at its time.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value};

use super::label_matchers::SelectorTest;
use super::metric_names::{
    attributes_to_promql_labels, own_point_labels, LabelMap, MetricRequest, SeriesKind,
    METRIC_NAME_LABEL,
};
use super::{format_prom_value, parse_datetime_str, RawSeries, SamplePoint};

/// What a point holds, by the type it is stored with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PointType {
    /// A gauge's or a sum's, or one stored without a type: one number.
    Number,
    Histogram,
    /// A count and a sum: its buckets are not stored.
    ExponentialHistogram,
    Summary,
}

impl PointType {
    fn of(stored: &str) -> Self {
        match stored {
            "Histogram" => Self::Histogram,
            "ExponentialHistogram" => Self::ExponentialHistogram,
            "Summary" => Self::Summary,
            _ => Self::Number,
        }
    }
}

/// One stored point, as a row of an answer holds it.
#[derive(Debug)]
struct StoredPoint {
    point_type: PointType,
    is_delta: bool,
    ts_ms: i64,
    value: Option<f64>,
    count: Option<f64>,
    sum: Option<f64>,
    bucket_counts: Vec<f64>,
    bounds: Vec<f64>,
    quantiles: Vec<f64>,
    quantile_values: Vec<f64>,
}

fn number(value: &Value) -> Option<f64> {
    value.as_f64().or_else(|| value.as_str()?.parse().ok())
}

fn column(row: &Value, name: &str) -> Option<f64> {
    number(row.get(name)?)
}

/// A column of numbers. One that is none keeps its place, as a number that is not one: what
/// follows it belongs to the bound or the quantile at its own place.
fn list(row: &Value, name: &str) -> Vec<f64> {
    row.get(name)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .map(|value| number(value).unwrap_or(f64::NAN))
        .collect()
}

/// When a point was taken: to the nanosecond when its sender said, else to the second `time`
/// holds.
fn timestamp_ms(row: &Value, fallback_ms: i64) -> i64 {
    let nanoseconds = row
        .get("timeUnixNano")
        .and_then(|value| value.as_u64().or_else(|| value.as_str()?.parse().ok()))
        .filter(|nanoseconds| *nanoseconds > 0);
    if let Some(nanoseconds) = nanoseconds {
        return i64::try_from(nanoseconds / 1_000_000).unwrap_or(i64::MAX);
    }
    row.get("time")
        .and_then(Value::as_str)
        .and_then(|time| parse_datetime_str(time).ok())
        .map_or(fallback_ms, |time| time.timestamp_millis())
}

/// The value of a `le` or a `quantile` label.
fn point_label(value: f64) -> String {
    // Go writes no sign before a zero.
    format_prom_value(if value == 0.0 { 0.0 } else { value })
}

/// The one label that tells a sample's series from the others of its point.
fn told_apart_by(label: &str, value: f64) -> LabelMap {
    LabelMap::from([(label.to_string(), point_label(value))])
}

impl StoredPoint {
    fn of(row: &Value, fallback_ms: i64) -> Self {
        let text = |name: &str| row.get(name).and_then(Value::as_str).unwrap_or("");
        let temporality = text("aggregationTemporality");
        Self {
            point_type: PointType::of(text("metricPointType")),
            is_delta: temporality.eq_ignore_ascii_case("Delta") || temporality == "1",
            ts_ms: timestamp_ms(row, fallback_ms),
            value: column(row, "value"),
            count: column(row, "histCount"),
            sum: column(row, "histSum"),
            bucket_counts: list(row, "bucketCounts"),
            bounds: list(row, "explicitBounds"),
            quantiles: list(row, "summaryQuantiles"),
            quantile_values: list(row, "summaryValues"),
        }
    }

    fn is_marker(&self) -> bool {
        self.value.is_none()
            && self.count.is_none()
            && self.sum.is_none()
            && self.bucket_counts.is_empty()
            && self.quantile_values.is_empty()
    }

    /// A histogram's buckets as Prometheus counts them: up to each bound, and all of them.
    fn buckets(&self) -> Vec<(LabelMap, f64)> {
        let mut buckets = Vec::with_capacity(self.bucket_counts.len() + 1);
        let mut cumulative = 0.0;
        for (place, count) in self.bucket_counts.iter().enumerate() {
            cumulative += count;
            let bound = self.bounds.get(place).copied().unwrap_or(f64::INFINITY);
            buckets.push((told_apart_by("le", bound), cumulative));
        }
        // One whose counts stop short of the last bucket still has its total.
        if !buckets.is_empty() && self.bucket_counts.len() <= self.bounds.len() {
            let total = self.count.unwrap_or(cumulative);
            buckets.push((told_apart_by("le", f64::INFINITY), total));
        }
        buckets
    }

    /// The samples the point has of what `kind` asks for, each with the labels that tell its
    /// series from the others of the point: `own`, those a number's own attributes carry, or the
    /// `le` or `quantile` it is for.
    fn samples(&self, kind: SeriesKind, own: &LabelMap) -> Vec<(LabelMap, f64)> {
        let alone = |value: Option<f64>| -> Vec<(LabelMap, f64)> {
            value
                .map(|value| (own.clone(), value))
                .into_iter()
                .collect()
        };
        match (self.point_type, kind) {
            (PointType::Number, SeriesKind::Value) => alone(self.value),
            (PointType::Histogram, SeriesKind::Bucket) => self.buckets(),
            (PointType::Summary, SeriesKind::Value) => self
                .quantiles
                .iter()
                .zip(&self.quantile_values)
                .filter(|(quantile, _)| quantile.is_finite())
                .map(|(quantile, value)| (told_apart_by("quantile", *quantile), *value))
                .collect(),
            (PointType::Number, _) | (_, SeriesKind::Value | SeriesKind::Bucket) => Vec::new(),
            (_, SeriesKind::Count) => alone(self.count),
            (_, SeriesKind::Sum) => alone(self.sum.or(self.value)),
        }
    }

    /// What a marker ends of what `kind` asks for: every series of the point's, one of them, or
    /// none.
    fn ends(&self, kind: SeriesKind) -> Option<Ended> {
        match (self.point_type, kind) {
            (PointType::Number, SeriesKind::Value) => Some(Ended::One),
            (PointType::Histogram, SeriesKind::Bucket)
            | (PointType::Summary, SeriesKind::Value) => Some(Ended::All),
            (PointType::Number, _) | (_, SeriesKind::Value | SeriesKind::Bucket) => None,
            (_, SeriesKind::Count | SeriesKind::Sum) => Some(Ended::One),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Ended {
    One,
    /// A marker names no bucket and no quantile: all of them ended.
    All,
}

/// The series of one name that share their attributes: a histogram's buckets, a summary's
/// quantiles, or a single one.
#[derive(Debug)]
struct Family {
    labels: LabelMap,
    /// By the labels that tell them apart. None for one the selector leaves out.
    series: BTreeMap<LabelMap, Option<RawSeries>>,
    /// When all of them ended.
    ended_ms: Vec<i64>,
}

impl Family {
    /// The series told apart by `own`, unless the selector leaves it out.
    fn told_apart_by(
        &mut self,
        own: LabelMap,
        test: &SelectorTest,
        is_delta: bool,
    ) -> Option<&mut RawSeries> {
        let shared = &self.labels;
        self.series
            .entry(own)
            .or_insert_with_key(|own| {
                let mut labels = shared.clone();
                labels.extend(own.clone());
                test.accepts(&labels).then(|| RawSeries {
                    labels,
                    samples: Vec::new(),
                    stale_timestamps_ms: Vec::new(),
                    is_delta,
                })
            })
            .as_mut()
    }
}

#[derive(Debug, Default)]
struct Families {
    all: Vec<Family>,
    /// Where each is, by its labels.
    places: HashMap<LabelMap, usize>,
}

impl Families {
    fn of(&mut self, labels: LabelMap) -> &mut Family {
        let place = match self.places.get(&labels) {
            Some(place) => *place,
            None => {
                let place = self.all.len();
                self.all.push(Family {
                    labels: labels.clone(),
                    series: BTreeMap::new(),
                    ended_ms: Vec::new(),
                });
                self.places.insert(labels, place);
                place
            }
        };
        &mut self.all[place]
    }
}

/// Gathers stored points into the series a selector asks for.
#[derive(Debug)]
pub(in crate::promql_loki) struct SeriesGatherer<'a> {
    test: &'a SelectorTest,
    /// What is asked of each stored metric.
    requests: HashMap<&'a str, Vec<&'a MetricRequest>>,
    families: Families,
}

impl<'a> SeriesGatherer<'a> {
    pub(in crate::promql_loki) fn new(
        test: &'a SelectorTest,
        requests: &'a [MetricRequest],
    ) -> Self {
        let mut by_name: HashMap<&str, Vec<&MetricRequest>> = HashMap::new();
        for request in requests {
            by_name
                .entry(request.stored_name.as_str())
                .or_default()
                .push(request);
        }
        Self {
            test,
            requests: by_name,
            families: Families::default(),
        }
    }

    /// Adds a row of an answer: a point, taken at `fallback_ms` if the row does not say when.
    /// Whether it is of a series that the selector picks.
    pub(in crate::promql_loki) fn add(&mut self, row: &Value, fallback_ms: i64) -> bool {
        let name = row.get("name").and_then(Value::as_str).unwrap_or("");
        let Some(requests) = self.requests.get(name) else {
            return false;
        };
        let mut is_of_a_series = false;
        let nothing = Map::new();
        let attributes = row
            .get("attributes")
            .and_then(Value::as_object)
            .unwrap_or(&nothing);
        let point = StoredPoint::of(row, fallback_ms);
        let shared = attributes_to_promql_labels(attributes);
        let own = match point.point_type {
            PointType::Number => own_point_labels(attributes),
            _ => LabelMap::new(),
        };
        for request in requests {
            let mut labels = shared.clone();
            labels.insert(METRIC_NAME_LABEL.to_string(), request.series_name.clone());
            if point.is_marker() {
                match point.ends(request.kind) {
                    Some(Ended::All) => self.families.of(labels).ended_ms.push(point.ts_ms),
                    Some(Ended::One) => {
                        let family = self.families.of(labels);
                        let ended = family.told_apart_by(own.clone(), self.test, point.is_delta);
                        if let Some(series) = ended {
                            series.stale_timestamps_ms.push(point.ts_ms);
                        }
                    }
                    None => {}
                }
                continue;
            }
            let samples = point.samples(request.kind, &own);
            if samples.is_empty() {
                continue;
            }
            let family = self.families.of(labels);
            for (own, value) in samples {
                if let Some(series) = family.told_apart_by(own, self.test, point.is_delta) {
                    series.samples.push(SamplePoint {
                        ts_ms: point.ts_ms,
                        value,
                    });
                    is_of_a_series = true;
                }
            }
        }
        is_of_a_series
    }

    /// The series gathered that have a sample, by their labels, each oldest sample first.
    pub(in crate::promql_loki) fn finish(self) -> Vec<RawSeries> {
        let mut gathered = Vec::new();
        for family in self.families.all {
            for mut series in family.series.into_values().flatten() {
                if series.samples.is_empty() {
                    continue;
                }
                series.samples.sort_by_key(|sample| sample.ts_ms);
                if !series.is_delta {
                    // Two points at one time are one sample, the later row's. What a delta
                    // counts is counted in each of them.
                    series.samples.reverse();
                    series.samples.dedup_by_key(|sample| sample.ts_ms);
                    series.samples.reverse();
                }
                series.stale_timestamps_ms.extend(&family.ended_ms);
                series.stale_timestamps_ms.sort_unstable();
                gathered.push(series);
            }
        }
        gathered.sort_by(|a, b| a.labels.cmp(&b.labels));
        gathered
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::promql_loki::{parse_promql, PromExpr};
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn request(stored_name: &str, kind: SeriesKind, series_name: &str) -> MetricRequest {
        MetricRequest {
            stored_name: stored_name.to_string(),
            kind,
            series_name: series_name.to_string(),
        }
    }

    /// What `selector` reads of `rows`, a line for each series: its labels, its samples as
    /// `seconds=value`, and when it ended.
    fn read(
        selector: &str,
        requests: &[MetricRequest],
        rows: &[Value],
    ) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let PromExpr::VectorSelector(selector) = parse_promql(selector)? else {
            return Err("not a selector".into());
        };
        let test = SelectorTest::of(&selector)?;
        let mut gatherer = SeriesGatherer::new(&test, requests);
        for row in rows {
            gatherer.add(row, 0);
        }
        Ok(gatherer
            .finish()
            .iter()
            .map(|series| {
                let labels: Vec<String> = series
                    .labels
                    .iter()
                    .map(|(label, value)| format!("{label}={value}"))
                    .collect();
                let samples: Vec<String> = series
                    .samples
                    .iter()
                    .map(|sample| format!("{}={}", sample.ts_ms / 1000, sample.value))
                    .collect();
                let ended: Vec<i64> = series
                    .stale_timestamps_ms
                    .iter()
                    .map(|ms| ms / 1000)
                    .collect();
                format!("{} [{}] {ended:?}", labels.join(","), samples.join(" "))
            })
            .collect())
    }

    /// A row of `name` taken `second` seconds after 1970.
    fn row(name: &str, point_type: &str, second: i64, more: Value) -> Value {
        let mut row = json!({
            "name": name,
            "metricPointType": point_type,
            "timeUnixNano": second * 1_000_000_000,
        });
        if let (Some(row), Some(more)) = (row.as_object_mut(), more.as_object()) {
            row.extend(more.clone());
        }
        row
    }

    #[test]
    fn a_histogram_is_its_cumulative_buckets_its_count_and_its_sum() -> TestResult {
        let rows = [
            row(
                "http.duration",
                "Histogram",
                1,
                json!({ "histCount": 7, "histSum": 12.5, "bucketCounts": [2, 3, 2],
                        "explicitBounds": [0.5, 1.0], "attributes": { "http.route": "/a" } }),
            ),
            // Counts that stop short of the last bucket: the count is the total.
            row(
                "http.duration",
                "Histogram",
                1,
                json!({ "histCount": 9, "histSum": 3, "bucketCounts": [2, 3],
                        "explicitBounds": [0.5, 1.0], "attributes": { "http.route": "/b" } }),
            ),
        ];
        let of = |kind, name: &str| [request("http.duration", kind, name)];
        assert_eq!(
            read("d_bucket", &of(SeriesKind::Bucket, "d_bucket"), &rows)?,
            [
                "__name__=d_bucket,http_route=/a,le=+Inf [1=7] []",
                "__name__=d_bucket,http_route=/a,le=0.5 [1=2] []",
                "__name__=d_bucket,http_route=/a,le=1 [1=5] []",
                "__name__=d_bucket,http_route=/b,le=+Inf [1=9] []",
                "__name__=d_bucket,http_route=/b,le=0.5 [1=2] []",
                "__name__=d_bucket,http_route=/b,le=1 [1=5] []",
            ]
        );
        assert_eq!(
            read(
                r#"d_bucket{le!~"1|\\+Inf", http_route="/a"}"#,
                &of(SeriesKind::Bucket, "d_bucket"),
                &rows
            )?,
            ["__name__=d_bucket,http_route=/a,le=0.5 [1=2] []"]
        );
        assert_eq!(
            read("d_count", &of(SeriesKind::Count, "d_count"), &rows[..1])?,
            ["__name__=d_count,http_route=/a [1=7] []"]
        );
        assert_eq!(
            read("d_sum", &of(SeriesKind::Sum, "d_sum"), &rows[..1])?,
            ["__name__=d_sum,http_route=/a [1=12.5] []"]
        );
        // A histogram has no series of its own name.
        assert!(read("d", &of(SeriesKind::Value, "d"), &rows)?.is_empty());
        Ok(())
    }

    #[test]
    fn a_summary_is_its_quantiles_its_count_and_its_sum() -> TestResult {
        // ClickHouse writes a number that is not one as null.
        let rows = [row(
            "rpc.latency",
            "Summary",
            1,
            json!({ "histCount": 4, "histSum": 2.0, "summaryQuantiles": [0.0, 0.5, 0.99],
                    "summaryValues": [null, 0.2, 0.9] }),
        )];
        assert_eq!(
            read(
                "l",
                &[request("rpc.latency", SeriesKind::Value, "l")],
                &rows
            )?,
            [
                "__name__=l,quantile=0 [1=NaN] []",
                "__name__=l,quantile=0.5 [1=0.2] []",
                "__name__=l,quantile=0.99 [1=0.9] []",
            ]
        );
        assert_eq!(
            read(
                "l_count",
                &[request("rpc.latency", SeriesKind::Count, "l_count")],
                &rows
            )?,
            ["__name__=l_count [1=4] []"]
        );
        assert!(read(
            "l_bucket",
            &[request("rpc.latency", SeriesKind::Bucket, "l_bucket")],
            &rows
        )?
        .is_empty());
        Ok(())
    }

    /// A classic histogram sent as its series (Prometheus remote write) carries `le` itself.
    #[test]
    fn a_bucket_sent_as_a_series_keeps_its_own_le() -> TestResult {
        let bucket = |le: &str, second: i64, value: Value| {
            row(
                "d_bucket",
                "Sum",
                second,
                json!({ "value": value, "attributes": { "le": le, "code": "200" } }),
            )
        };
        let requests = [request("d_bucket", SeriesKind::Value, "d_bucket")];
        let rows = [
            bucket("0.5", 1, json!(3)),
            bucket("+Inf", 1, json!(4)),
            // One of them ended, the other did not.
            bucket("0.5", 2, Value::Null),
        ];
        assert_eq!(
            read("d_bucket", &requests, &rows)?,
            [
                "__name__=d_bucket,code=200,le=+Inf [1=4] []",
                "__name__=d_bucket,code=200,le=0.5 [1=3] [2]",
            ]
        );
        assert_eq!(
            read(r#"{__name__="d_bucket", le="0.5"}"#, &requests, &rows)?,
            ["__name__=d_bucket,code=200,le=0.5 [1=3] [2]"]
        );
        Ok(())
    }

    #[test]
    fn a_marker_ends_the_series_of_its_own_metric_and_no_others() -> TestResult {
        let histogram = |name: &str, second: i64, more: Value| row(name, "Histogram", second, more);
        let counted =
            json!({ "histCount": 1, "histSum": 1, "bucketCounts": [1, 0], "explicitBounds": [1] });
        let rows = [
            histogram("a", 1, counted.clone()),
            histogram("b", 1, counted),
            histogram("a", 2, json!({})),
        ];
        let requests = [
            request("a", SeriesKind::Bucket, "a_bucket"),
            request("a", SeriesKind::Count, "a_count"),
            request("b", SeriesKind::Bucket, "b_bucket"),
            request("b", SeriesKind::Count, "b_count"),
        ];
        assert_eq!(
            read(r#"{__name__=~".+"}"#, &requests, &rows)?,
            [
                "__name__=a_bucket,le=+Inf [1=1] [2]",
                "__name__=a_bucket,le=1 [1=1] [2]",
                "__name__=a_count [1=1] [2]",
                "__name__=b_bucket,le=+Inf [1=1] []",
                "__name__=b_bucket,le=1 [1=1] []",
                "__name__=b_count [1=1] []",
            ]
        );
        // One the window holds only a marker of has nothing to read.
        assert!(read("a_count", &requests[1..2], &rows[2..])?.is_empty());
        Ok(())
    }

    #[test]
    fn two_points_at_one_time_are_one_sample_but_for_a_delta() -> TestResult {
        let requests = [request("x", SeriesKind::Value, "x")];
        let point = |second: i64, value: f64, temporality: &str| {
            row(
                "x",
                "Sum",
                second,
                json!({ "value": value, "aggregationTemporality": temporality }),
            )
        };
        // Out of order, as rows of one second may come.
        assert_eq!(
            read(
                "x",
                &requests,
                &[
                    point(2, 5.0, "Cumulative"),
                    point(1, 3.0, "Cumulative"),
                    point(2, 6.0, "Cumulative"),
                ]
            )?,
            ["__name__=x [1=3 2=6] []"]
        );
        assert_eq!(
            read(
                "x",
                &requests,
                &[point(1, 3.0, "Delta"), point(1, 4.0, "Delta")]
            )?,
            ["__name__=x [1=3 1=4] []"]
        );
        Ok(())
    }

    #[test]
    fn a_point_is_at_the_time_its_row_says() {
        for (row, ms) in [
            (
                json!({ "timeUnixNano": 1_700_000_000_250_000_000_u64 }),
                1_700_000_000_250,
            ),
            (
                json!({ "timeUnixNano": "1700000000250000000" }),
                1_700_000_000_250,
            ),
            (
                json!({ "timeUnixNano": 0, "time": "2020-01-01 00:00:00.000000000" }),
                1_577_836_800_000,
            ),
            (json!({}), 42),
        ] {
            assert_eq!(timestamp_ms(&row, 42), ms, "{row}");
        }
    }
}
