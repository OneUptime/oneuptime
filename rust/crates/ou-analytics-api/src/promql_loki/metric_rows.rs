//! Turns stored metric points into PromQL series (Node's `PromQLMetricRows.ts`).
//!
//! One OpenTelemetry point becomes the samples it stands for in Prometheus: a gauge's or a sum's
//! is one sample, a histogram's its cumulative buckets, its count and its sum, a summary's its
//! quantiles, its count and its sum. What was counted since the last point (a delta) is added up,
//! so that every counter is a running total, as Prometheus' are. A point with no value and no
//! count is a marker (#11647): the series it would have given a sample to ended at its time.

use std::collections::{BTreeMap, HashMap};

use serde_json::{Map, Value};

use super::label_matchers::SelectorTest;
use super::label_origins::LabelOrigins;
use super::metric_names::{
    attributes_to_promql_labels, own_point_labels, LabelMap, MetricRequest, SeriesKind,
    METRIC_NAME_LABEL,
};
use super::metric_sql::ReadWindow;
use super::{
    format_prom_value, parse_datetime_str, PromEvalError, RawSeries, SampleCount, SamplePoint,
};

/// What a point holds, by the type it is stored with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PointType {
    /// A gauge's, or one stored without a type: one number.
    Gauge,
    /// A counter's, mostly: one number too.
    Sum,
    Histogram,
    /// A count and a sum: its buckets are not stored.
    ExponentialHistogram,
    Summary,
}

impl PointType {
    fn of(stored: &str) -> Self {
        match stored {
            "Sum" => Self::Sum,
            "Histogram" => Self::Histogram,
            "ExponentialHistogram" => Self::ExponentialHistogram,
            "Summary" => Self::Summary,
            _ => Self::Gauge,
        }
    }

    const fn is_number(self) -> bool {
        matches!(self, Self::Gauge | Self::Sum)
    }

    /// Whether a point of what `kind` asks for counts what came since the last one, where its
    /// series is sent so: a gauge is a value of its own, and so is a quantile.
    fn is_counted(self, kind: SeriesKind) -> bool {
        self == Self::Sum || kind != SeriesKind::Value
    }
}

/// One stored point, as a row of an answer holds it.
#[derive(Debug)]
struct StoredPoint {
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

/// A column of numbers. One that is none keeps its place, as a number that is not one: what
/// follows it belongs to the bound or the quantile at its own place.
fn numbers(column: Option<&Value>) -> Vec<f64> {
    column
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

/// The points of a row.
enum RowPoints<'r> {
    /// Those of a whole series: each column is a list with an entry for each of them, or empty
    /// where none of them has one.
    OfSeries {
        times: &'r [Value],
        values: &'r [Value],
        counts: &'r [Value],
        sums: &'r [Value],
        bucket_counts: &'r [Value],
        bounds: &'r [Value],
        quantiles: &'r [Value],
        quantile_values: &'r [Value],
    },
    One(&'r Value),
}

impl<'r> RowPoints<'r> {
    fn of(row: &'r Value) -> Self {
        let list = |name: &str| row.get(name).and_then(Value::as_array).map(Vec::as_slice);
        let Some(times) = list("timestampsMs") else {
            return Self::One(row);
        };
        let column = |name: &str| list(name).unwrap_or_default();
        Self::OfSeries {
            times,
            values: column("values"),
            counts: column("counts"),
            sums: column("sums"),
            bucket_counts: column("bucketCounts"),
            bounds: column("explicitBounds"),
            quantiles: column("summaryQuantiles"),
            quantile_values: column("summaryValues"),
        }
    }

    fn len(&self) -> usize {
        match self {
            Self::OfSeries { times, .. } => times.len(),
            Self::One(_) => 1,
        }
    }

    /// The point at `place`, taken at `fallback_ms` if it does not say when.
    fn at(&self, place: usize, fallback_ms: i64) -> StoredPoint {
        match *self {
            Self::OfSeries {
                times,
                values,
                counts,
                sums,
                bucket_counts,
                bounds,
                quantiles,
                quantile_values,
            } => {
                let time = times.get(place);
                let time = time.and_then(|ms| ms.as_i64().or_else(|| ms.as_str()?.parse().ok()));
                StoredPoint {
                    ts_ms: time.unwrap_or(fallback_ms),
                    value: values.get(place).and_then(number),
                    count: counts.get(place).and_then(number),
                    sum: sums.get(place).and_then(number),
                    bucket_counts: numbers(bucket_counts.get(place)),
                    bounds: numbers(bounds.get(place)),
                    quantiles: numbers(quantiles.get(place)),
                    quantile_values: numbers(quantile_values.get(place)),
                }
            }
            Self::One(row) => {
                let column = |name: &str| number(row.get(name)?);
                StoredPoint {
                    ts_ms: timestamp_ms(row, fallback_ms),
                    value: column("value"),
                    count: column("histCount"),
                    sum: column("histSum"),
                    bucket_counts: numbers(row.get("bucketCounts")),
                    bounds: numbers(row.get("explicitBounds")),
                    quantiles: numbers(row.get("summaryQuantiles")),
                    quantile_values: numbers(row.get("summaryValues")),
                }
            }
        }
    }
}

impl StoredPoint {
    fn is_marker(&self) -> bool {
        self.value.is_none()
            && self.count.is_none()
            && self.sum.is_none()
            && self.bucket_counts.is_empty()
            && self.quantile_values.is_empty()
    }

    /// A histogram's buckets as Prometheus counts them: up to each bound, and all of them.
    fn buckets(&self) -> Vec<(f64, f64)> {
        let mut buckets = Vec::with_capacity(self.bucket_counts.len() + 1);
        let mut cumulative = 0.0;
        for (place, count) in self.bucket_counts.iter().enumerate() {
            cumulative += count;
            let bound = self.bounds.get(place).copied().unwrap_or(f64::INFINITY);
            buckets.push((bound, cumulative));
        }
        // One whose counts stop short of the last bucket still has its total.
        if !buckets.is_empty() && self.bucket_counts.len() <= self.bounds.len() {
            buckets.push((f64::INFINITY, self.count.unwrap_or(cumulative)));
        }
        buckets
    }

    fn quantiles(&self) -> Vec<(f64, f64)> {
        self.quantiles
            .iter()
            .copied()
            .zip(self.quantile_values.iter().copied())
            .filter(|(quantile, _)| quantile.is_finite())
            .collect()
    }
}

/// What a point has of what a request asks for.
#[derive(Debug, Clone, Copy)]
enum Part {
    /// Its one number, its count or its sum.
    Alone(fn(&StoredPoint) -> Option<f64>),
    /// A sample for each bucket or quantile, whose series are told apart by this label.
    Each {
        label: &'static str,
        of: fn(&StoredPoint) -> Vec<(f64, f64)>,
    },
}

impl Part {
    fn of(point_type: PointType, kind: SeriesKind) -> Option<Self> {
        Some(match (point_type, kind) {
            (PointType::Gauge | PointType::Sum, SeriesKind::Value) => {
                Self::Alone(|point| point.value)
            }
            (PointType::Histogram, SeriesKind::Bucket) => Self::Each {
                label: "le",
                of: StoredPoint::buckets,
            },
            (PointType::Summary, SeriesKind::Value) => Self::Each {
                label: "quantile",
                of: StoredPoint::quantiles,
            },
            (PointType::Gauge | PointType::Sum, _)
            | (_, SeriesKind::Value | SeriesKind::Bucket) => {
                return None;
            }
            (_, SeriesKind::Count) => Self::Alone(|point| point.count),
            (_, SeriesKind::Sum) => Self::Alone(|point| point.sum.or(point.value)),
        })
    }
}

/// Whether points stored as `point_type` have a series of `kind`: a histogram has none under its
/// plain name.
pub(in crate::promql_loki) fn has_series(point_type: &str, kind: SeriesKind) -> bool {
    Part::of(PointType::of(point_type), kind).is_some()
}

/// The labels that a series of `kind` has besides those its `attributes` make, of points stored
/// as `point_type`: `le` for the buckets of a histogram, `quantile` for a summary, and either as
/// an attribute of a number.
pub(in crate::promql_loki) fn labels_of_points(
    point_type: &str,
    kind: SeriesKind,
    attributes: &Map<String, Value>,
) -> Vec<String> {
    let point_type = PointType::of(point_type);
    if point_type.is_number() {
        return own_point_labels(attributes).into_keys().collect();
    }
    match Part::of(point_type, kind) {
        Some(Part::Each { label, .. }) => vec![label.to_string()],
        Some(Part::Alone(_)) | None => Vec::new(),
    }
}

/// A series as its points are gathered.
#[derive(Debug, Default)]
struct Gathered {
    labels: LabelMap,
    samples: Vec<SamplePoint>,
    /// What was counted since the point before.
    deltas: Vec<SamplePoint>,
    stale_timestamps_ms: Vec<i64>,
}

impl Gathered {
    /// The series of `window`, oldest sample first: its running total where it was sent as
    /// deltas, which is of all that were read, those just before the window too.
    fn finish(mut self, window: ReadWindow, ended_ms: &[i64]) -> Option<RawSeries> {
        self.deltas.sort_by_key(|sample| sample.ts_ms);
        let mut total = 0.0;
        for sample in &mut self.deltas {
            total += sample.value;
            sample.value = total;
        }
        let mut samples = self.deltas;
        samples.append(&mut self.samples);
        samples.retain(|sample| is_in(window, sample.ts_ms));
        samples.sort_by_key(|sample| sample.ts_ms);
        // Two points at one time are one sample, the later row's.
        samples.reverse();
        samples.dedup_by_key(|sample| sample.ts_ms);
        samples.reverse();
        if samples.is_empty() {
            return None;
        }
        self.stale_timestamps_ms.extend(ended_ms);
        self.stale_timestamps_ms.sort_unstable();
        Some(RawSeries {
            labels: self.labels,
            samples,
            stale_timestamps_ms: self.stale_timestamps_ms,
        })
    }
}

/// Whether a sample may be looked at: a window is open at its start.
const fn is_in(window: ReadWindow, ts_ms: i64) -> bool {
    window.start_ms < ts_ms && ts_ms <= window.end_ms
}

/// The series of one name that share their attributes: a histogram's buckets, a summary's
/// quantiles, or a single one.
#[derive(Debug)]
struct Family {
    labels: LabelMap,
    /// None for one the selector leaves out.
    series: Vec<Option<Gathered>>,
    /// Where each is, by the labels that tell them apart.
    places: BTreeMap<LabelMap, usize>,
    /// When all of them ended.
    ended_ms: Vec<i64>,
}

impl Family {
    /// Where the series is that is told apart by `own`.
    fn place_of(&mut self, own: LabelMap, test: &SelectorTest) -> usize {
        if let Some(place) = self.places.get(&own) {
            return *place;
        }
        let mut labels = self.labels.clone();
        labels.extend(own.clone());
        let place = self.series.len();
        self.series.push(test.accepts(&labels).then(|| Gathered {
            labels,
            ..Gathered::default()
        }));
        self.places.insert(own, place);
        place
    }

    fn series_at(&mut self, place: usize) -> Option<&mut Gathered> {
        self.series.get_mut(place)?.as_mut()
    }

    /// Adds a sample to the series at `place`, and tells how many that is: none where the
    /// selector leaves the series out.
    fn add(&mut self, place: usize, sample: SamplePoint, is_delta: bool) -> usize {
        let Some(series) = self.series_at(place) else {
            return 0;
        };
        if is_delta {
            series.deltas.push(sample);
        } else {
            series.samples.push(sample);
        }
        1
    }
}

#[derive(Debug, Default)]
struct Families {
    all: Vec<Family>,
    /// Where each is, by its labels.
    places: HashMap<LabelMap, usize>,
}

impl Families {
    fn place_of(&mut self, labels: LabelMap) -> usize {
        if let Some(place) = self.places.get(&labels) {
            return *place;
        }
        let place = self.all.len();
        self.all.push(Family {
            labels: labels.clone(),
            series: Vec::new(),
            places: BTreeMap::new(),
            ended_ms: Vec::new(),
        });
        self.places.insert(labels, place);
        place
    }
}

/// Where the samples go that a row's points have of what one request asks for.
struct Target {
    part: Part,
    is_delta: bool,
    family: usize,
    /// The bounds or quantiles of the last point, and where their series are in the family: a
    /// series' points nearly always have the same.
    told_by: Vec<f64>,
    places: Vec<usize>,
}

/// Gathers stored points into the series a selector asks for.
#[derive(Debug)]
pub(in crate::promql_loki) struct SeriesGatherer<'a> {
    test: &'a SelectorTest,
    /// What is asked of each stored metric.
    requests: HashMap<&'a str, Vec<&'a MetricRequest>>,
    window: ReadWindow,
    /// Told what the labels of the series are made of, when someone asks for that.
    origins: Option<&'a LabelOrigins>,
    families: Families,
}

impl<'a> SeriesGatherer<'a> {
    pub(in crate::promql_loki) fn new(
        test: &'a SelectorTest,
        requests: &'a [MetricRequest],
        window: ReadWindow,
        origins: Option<&'a LabelOrigins>,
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
            window,
            origins,
            families: Families::default(),
        }
    }

    /// Adds a row of an answer, its samples counted in `counted`: how many points it has. One
    /// that does not say when it was taken is of the end of the window.
    pub(in crate::promql_loki) fn add(
        &mut self,
        row: &Value,
        counted: &SampleCount,
    ) -> Result<usize, PromEvalError> {
        let points = RowPoints::of(row);
        let text = |name: &str| row.get(name).and_then(Value::as_str).unwrap_or("");
        let Some(requests) = self.requests.get(text("name")) else {
            return Ok(points.len());
        };
        let nothing = Map::new();
        let attributes = row
            .get("attributes")
            .and_then(Value::as_object)
            .unwrap_or(&nothing);
        let point_type = PointType::of(text("metricPointType"));
        let temporality = text("aggregationTemporality");
        let is_delta = temporality.eq_ignore_ascii_case("Delta") || temporality == "1";
        let shared = attributes_to_promql_labels(attributes);
        let own = if point_type.is_number() {
            own_point_labels(attributes)
        } else {
            LabelMap::new()
        };

        let mut targets = Vec::with_capacity(requests.len());
        for request in requests {
            let Some(part) = Part::of(point_type, request.kind) else {
                continue;
            };
            let mut labels = shared.clone();
            labels.insert(METRIC_NAME_LABEL.to_string(), request.series_name.clone());
            let family = self.families.place_of(labels);
            let places = match part {
                Part::Alone(_) => vec![self.families.all[family].place_of(own.clone(), self.test)],
                Part::Each { .. } => Vec::new(),
            };
            targets.push(Target {
                part,
                is_delta: is_delta && point_type.is_counted(request.kind),
                family,
                told_by: Vec::new(),
                places,
            });
        }
        let mut is_picked = false;
        for place in 0..points.len() {
            let point = points.at(place, self.window.end_ms);
            for target in &mut targets {
                let samples = self.add_point(&point, target);
                is_picked |= samples > 0;
                counted.add(samples)?;
            }
        }
        if let (true, Some(origins), Some(attributes)) =
            (is_picked, self.origins, row.get("attributes"))
        {
            origins.record(attributes);
        }
        Ok(points.len())
    }

    /// Adds the samples that `point` has for `target`, and tells how many they are.
    fn add_point(&mut self, point: &StoredPoint, target: &mut Target) -> usize {
        let family = &mut self.families.all[target.family];
        let is_in_window = is_in(self.window, point.ts_ms);
        if point.is_marker() {
            if !is_in_window {
                return 0;
            }
            match target.part {
                Part::Alone(_) => {
                    let ended = target.places.first();
                    if let Some(series) = ended.and_then(|place| family.series_at(*place)) {
                        series.stale_timestamps_ms.push(point.ts_ms);
                    }
                }
                // It names no bucket and no quantile: all of them ended.
                Part::Each { .. } => family.ended_ms.push(point.ts_ms),
            }
            return 0;
        }
        // What a delta counted before the window is in the total the window begins with.
        if !is_in_window && !target.is_delta {
            return 0;
        }
        let sample = |value: f64| SamplePoint {
            ts_ms: point.ts_ms,
            value,
        };
        match target.part {
            Part::Alone(of) => match (of(point), target.places.first()) {
                (Some(value), Some(place)) => family.add(*place, sample(value), target.is_delta),
                _ => 0,
            },
            Part::Each { label, of } => {
                let samples = of(point);
                let told_by = samples.iter().map(|(told_by, _)| *told_by);
                if !told_by.clone().eq(target.told_by.iter().copied()) {
                    target.told_by = told_by.collect();
                    target.places.clear();
                    for told_by in &target.told_by {
                        let own = LabelMap::from([(label.to_string(), point_label(*told_by))]);
                        target.places.push(family.place_of(own, self.test));
                    }
                }
                samples
                    .iter()
                    .zip(&target.places)
                    .map(|((_, value), place)| family.add(*place, sample(*value), target.is_delta))
                    .sum()
            }
        }
    }

    /// The series gathered that have a sample, by their labels, each oldest sample first.
    pub(in crate::promql_loki) fn finish(self) -> Vec<RawSeries> {
        let window = self.window;
        let mut gathered: Vec<RawSeries> = Vec::new();
        for family in self.families.all {
            let series = family.series.into_iter().flatten();
            gathered.extend(series.filter_map(|series| series.finish(window, &family.ended_ms)));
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

    /// It begins after the first half of a second.
    const WINDOW: ReadWindow = ReadWindow {
        start_ms: 500,
        end_ms: 1_000_000,
    };

    /// What `selector` reads of `rows`, a line for each series: its labels, its samples as
    /// `seconds=value`, and when it ended. It is the same for a row for each point and a row for
    /// each series.
    fn read(
        selector: &str,
        requests: &[MetricRequest],
        rows: &[Value],
    ) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let read = read_rows(selector, requests, rows)?;
        assert_eq!(read, read_rows(selector, requests, &by_series(rows))?);
        Ok(read)
    }

    /// A row for each series of `rows`, with its points in lists, as ClickHouse answers them.
    fn by_series(rows: &[Value]) -> Vec<Value> {
        let own = [
            "name",
            "metricPointType",
            "aggregationTemporality",
            "attributes",
        ];
        let mut series: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
        for row in rows {
            let of = json!(own.map(|column| &row[column]));
            series.entry(of.to_string()).or_default().push(row);
        }
        let series = series.into_values().map(|mut points| {
            points.sort_by_key(|row| timestamp_ms(row, 0));
            let mut series = Map::new();
            for column in own {
                series.insert(column.to_string(), points[0][column].clone());
            }
            let times = points.iter().map(|row| timestamp_ms(row, 0).to_string());
            series.insert("timestampsMs".to_string(), times.collect());
            for (list, column) in [
                ("values", "value"),
                ("counts", "histCount"),
                ("sums", "histSum"),
                ("bucketCounts", "bucketCounts"),
                ("explicitBounds", "explicitBounds"),
                ("summaryQuantiles", "summaryQuantiles"),
                ("summaryValues", "summaryValues"),
            ] {
                let entries = points.iter().map(|row| row[column].clone());
                // What no point has is not sent.
                let entries: Vec<Value> = if points.iter().all(|row| row[column].is_null()) {
                    Vec::new()
                } else {
                    entries.collect()
                };
                series.insert(list.to_string(), entries.into());
            }
            Value::Object(series)
        });
        series.collect()
    }

    fn read_rows(
        selector: &str,
        requests: &[MetricRequest],
        rows: &[Value],
    ) -> Result<Vec<String>, Box<dyn std::error::Error>> {
        let PromExpr::VectorSelector(selector) = parse_promql(selector)? else {
            return Err("not a selector".into());
        };
        let test = SelectorTest::of(&selector)?;
        let mut gatherer = SeriesGatherer::new(&test, requests, WINDOW, None);
        for row in rows {
            gatherer.add(row, &SampleCount::default())?;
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

    /// A point of the counter `x`.
    fn counter_point(second: i64, value: f64, temporality: &str) -> Value {
        let more = json!({ "value": value, "aggregationTemporality": temporality });
        row("x", "Sum", second, more)
    }

    #[test]
    fn two_points_at_one_time_are_one_sample_but_for_a_delta() -> TestResult {
        let requests = [request("x", SeriesKind::Value, "x")];
        // Out of order, as rows of one second may come.
        let rows = [
            counter_point(2, 5.0, "Cumulative"),
            counter_point(1, 3.0, "Cumulative"),
            counter_point(2, 6.0, "Cumulative"),
        ];
        let expected = ["__name__=x [1=3 2=6] []"];
        assert_eq!(read("x", &requests, &rows)?, expected);
        // Both were counted.
        let rows = [
            counter_point(1, 3.0, "Delta"),
            counter_point(1, 4.0, "Delta"),
        ];
        assert_eq!(read("x", &requests, &rows)?, ["__name__=x [1=7] []"]);
        Ok(())
    }

    #[test]
    fn what_was_counted_since_the_last_point_is_added_up() -> TestResult {
        let requests = [request("x", SeriesKind::Value, "x")];
        for temporality in ["Delta", "DELTA", "1"] {
            let mut rows: Vec<Value> = [4, 2, 1, 3]
                .map(|second| counter_point(second, 5.0, temporality))
                .into();
            let expected = ["__name__=x [1=5 2=10 3=15 4=20] []"];
            assert_eq!(read("x", &requests, &rows)?, expected, "{temporality}");
            // One at the start of the window is no sample of it, but it was counted.
            rows[3]["timeUnixNano"] = json!(500_000_000);
            let expected = ["__name__=x [1=10 2=15 4=20] []"];
            assert_eq!(read("x", &requests, &rows)?, expected, "{temporality}");
        }

        // The series ended, and went on from its total.
        let ended = row("x", "Sum", 2, json!({ "aggregationTemporality": "Delta" }));
        let rows = [
            counter_point(1, 5.0, "Delta"),
            ended,
            counter_point(3, 1.0, "Delta"),
        ];
        assert_eq!(read("x", &requests, &rows)?, ["__name__=x [1=5 3=6] [2]"]);

        // A gauge is a value of its own, whatever its points say.
        let gauge = |second: i64| {
            let more = json!({ "value": 5, "aggregationTemporality": "Delta" });
            row("x", "Gauge", second, more)
        };
        let expected = ["__name__=x [1=5 2=5] []"];
        assert_eq!(read("x", &requests, &[gauge(1), gauge(2)])?, expected);
        Ok(())
    }

    #[test]
    fn the_buckets_the_count_and_the_sum_of_deltas_are_added_up() -> TestResult {
        let histogram = |second: i64, counts: [i64; 3], sum: f64| {
            row(
                "d",
                "Histogram",
                second,
                json!({ "histCount": counts.iter().sum::<i64>(), "histSum": sum,
                        "bucketCounts": counts, "explicitBounds": [0.5, 1.0],
                        "aggregationTemporality": "Delta" }),
            )
        };
        let rows = [histogram(1, [2, 3, 2], 12.5), histogram(2, [1, 0, 0], 0.25)];
        let requests = [
            request("d", SeriesKind::Bucket, "d_bucket"),
            request("d", SeriesKind::Count, "d_count"),
            request("d", SeriesKind::Sum, "d_sum"),
        ];
        assert_eq!(
            read(r#"{__name__=~".+"}"#, &requests, &rows)?,
            [
                "__name__=d_bucket,le=+Inf [1=7 2=8] []",
                "__name__=d_bucket,le=0.5 [1=2 2=3] []",
                "__name__=d_bucket,le=1 [1=5 2=6] []",
                "__name__=d_count [1=7 2=8] []",
                "__name__=d_sum [1=12.5 2=12.75] []",
            ]
        );

        // The quantiles of a summary are values of their own.
        let summary = |second: i64| {
            row(
                "s",
                "Summary",
                second,
                json!({ "histCount": 4, "histSum": 2, "summaryQuantiles": [0.5],
                        "summaryValues": [0.2], "aggregationTemporality": "Delta" }),
            )
        };
        let requests = [
            request("s", SeriesKind::Value, "s"),
            request("s", SeriesKind::Count, "s_count"),
        ];
        assert_eq!(
            read(r#"{__name__=~".+"}"#, &requests, &[summary(1), summary(2)])?,
            [
                "__name__=s,quantile=0.5 [1=0.2 2=0.2] []",
                "__name__=s_count [1=4 2=8] []",
            ]
        );
        Ok(())
    }

    /// A query that needs more samples than one may have is refused while its points are read.
    #[test]
    fn every_sample_of_a_series_is_counted() -> TestResult {
        let PromExpr::VectorSelector(selector) = parse_promql("d_bucket")? else {
            return Err("not a selector".into());
        };
        let test = SelectorTest::of(&selector)?;
        let requests = [request("d", SeriesKind::Bucket, "d_bucket")];
        let bounds: Vec<i64> = (1..1_000).collect();
        let counts = vec![1; 1_000];
        let histogram = row(
            "d",
            "Histogram",
            1,
            json!({ "bucketCounts": counts, "explicitBounds": bounds }),
        );
        // Those of the other selectors of the query.
        let counted = SampleCount::default();
        counted.add(4_999_000)?;
        let mut gatherer = SeriesGatherer::new(&test, &requests, WINDOW, None);
        gatherer.add(&histogram, &counted)?;
        let refused = gatherer.add(&histogram, &counted);
        assert!(matches!(refused, Err(PromEvalError::Execution(_))));
        Ok(())
    }

    #[test]
    fn which_series_and_labels_points_have_is_told_by_their_type() {
        let mut attributes = Map::new();
        for name in ["job", "le"] {
            attributes.insert(name.to_string(), json!("a value"));
        }
        for (point_type, kind, labels) in [
            ("Histogram", SeriesKind::Bucket, Some(&["le"][..])),
            ("Histogram", SeriesKind::Count, Some(&[])),
            ("Histogram", SeriesKind::Value, None),
            // Its buckets are not stored.
            ("ExponentialHistogram", SeriesKind::Bucket, None),
            ("ExponentialHistogram", SeriesKind::Sum, Some(&[])),
            ("Summary", SeriesKind::Value, Some(&["quantile"])),
            ("Summary", SeriesKind::Sum, Some(&[])),
            // A classic histogram, sent as its series: `le` is an attribute of each.
            ("Sum", SeriesKind::Value, Some(&["le"])),
            ("Sum", SeriesKind::Bucket, None),
            // Stored without a type: a number.
            ("", SeriesKind::Value, Some(&["le"])),
        ] {
            let told = has_series(point_type, kind)
                .then(|| labels_of_points(point_type, kind, &attributes));
            let labels = labels.map(|labels| labels.iter().map(ToString::to_string).collect());
            assert_eq!(told, labels, "{point_type} {kind:?}");
        }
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
