//! What a series that comes by Prometheus remote write is stored as. Each test sends it as both
//! versions of the protocol write it, and as Prometheus does: every sample, every histogram and
//! every exemplar in an entry of its own.

use crate::shared_texts::{KEY, KEY_ID, PROJECT, PROTOBUF};
use axum::body::Body;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt;
use ou_cache::testing::{each_server_cache, ValkeyAway};
use ou_cache::CacheBackend;
use ou_ingest::auth::{MemoryIngestBuffer, TelemetryKeyPolicy, TelemetryState};
use ou_ingest::compatible;
use ou_ingest::compatible_decoders::PrometheusTypes;
use ou_ingest::wire::ProtoWriter;
use ou_telemetry::kept_times::keep_fixed_times;
use serde_json::{json, Value};
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;
type Labels = Vec<(&'static str, &'static str)>;

pub(crate) const VERSION_2: &str = "application/x-protobuf;proto=io.prometheus.write.v2.Request";
const NOW: i64 = 1_766_500_000_000;

/// The types of metrics, each at the number both versions have for it.
const TYPES: [&str; 8] = [
    "unknown",
    "counter",
    "gauge",
    "histogram",
    "gaugehistogram",
    "summary",
    "info",
    "stateset",
];

/// An entry of a request (`TimeSeries`).
#[derive(Debug, Default, Clone)]
pub(crate) struct Entry {
    pub(crate) labels: Labels,
    /// Its value and its time.
    pub(crate) sample: Option<(f64, i64)>,
    pub(crate) histogram: Option<Vec<u8>>,
    /// Its labels and its time.
    pub(crate) exemplar: Option<(Labels, i64)>,
    /// Its family and its type: 1.0 has a list of them, 2.0 writes the type with the entry.
    pub(crate) family: Option<(&'static str, &'static str)>,
    /// When the series began, which 2.0 alone writes.
    pub(crate) created: i64,
}

pub(crate) fn message(write: impl FnOnce(&mut ProtoWriter)) -> Vec<u8> {
    let mut writer = ProtoWriter::new();
    write(&mut writer);
    writer.into_bytes()
}

/// Writes `labels` in full, or by their numbers among the `symbols` of version 2.0.
fn write_labels(
    writer: &mut ProtoWriter,
    labels: &[(&str, &str)],
    symbols: Option<&mut Vec<String>>,
) {
    let Some(symbols) = symbols else {
        for (name, value) in labels {
            let label = message(|label| {
                label.write_string_field(1, name);
                label.write_string_field(2, value);
            });
            writer.write_bytes_field(1, &label);
        }
        return;
    };
    for text in labels.iter().flat_map(|(name, value)| [*name, *value]) {
        let known = symbols.iter().position(|symbol| symbol == text);
        let number = known.unwrap_or(symbols.len());
        if known.is_none() {
            symbols.push(text.to_string());
        }
        writer.write_varint_field(1, number as u64);
    }
}

fn type_number(name: &str) -> u64 {
    let number = TYPES.iter().position(|kind| *kind == name);
    number.unwrap_or_default() as u64
}

/// The body of a request in version 1.0 or 2.0.
pub(crate) fn written(entries: &[Entry], is_v2: bool) -> Vec<u8> {
    let mut symbols = is_v2.then(|| vec![String::new()]);
    let (series_field, histogram_field, exemplar_field) = if is_v2 { (5, 3, 4) } else { (1, 4, 3) };
    let mut series = Vec::new();
    for entry in entries {
        let written = message(|series| {
            write_labels(series, &entry.labels, symbols.as_mut());
            if let Some((value, ms)) = entry.sample {
                let sample = message(|sample| {
                    sample.write_f64_field(1, value);
                    sample.write_varint_field(2, ms as u64);
                });
                series.write_bytes_field(2, &sample);
            }
            if let Some(histogram) = &entry.histogram {
                series.write_bytes_field(histogram_field, histogram);
            }
            if let Some((labels, ms)) = &entry.exemplar {
                let exemplar = message(|exemplar| {
                    write_labels(exemplar, labels, symbols.as_mut());
                    exemplar.write_f64_field(2, 0.25);
                    exemplar.write_varint_field(3, *ms as u64);
                });
                series.write_bytes_field(exemplar_field, &exemplar);
            }
            if is_v2 {
                if let Some((_, kind)) = entry.family {
                    let metadata = message(|m| m.write_varint_field(1, type_number(kind)));
                    series.write_bytes_field(5, &metadata);
                }
                series.write_varint_field(6, entry.created as u64);
            }
        });
        series.push(written);
    }
    message(|request| {
        for symbol in symbols.iter().flatten() {
            request.write_string_field(4, symbol);
        }
        for series in &series {
            request.write_bytes_field(series_field, series);
        }
        let families = entries.iter().filter_map(|entry| entry.family);
        write_types(request, families.filter(|_| !is_v2));
    })
}

/// Writes the list of families and their types that version 1.0 has.
pub(crate) fn write_types<'a>(
    request: &mut ProtoWriter,
    families: impl IntoIterator<Item = (&'a str, &'a str)>,
) {
    for (family, kind) in families {
        let metadata = message(|metadata| {
            metadata.write_varint_field(1, type_number(kind));
            metadata.write_string_field(2, family);
        });
        request.write_bytes_field(3, &metadata);
    }
}

/// What the server answers to a request, and the points it stores of it.
#[derive(Debug)]
struct Taken {
    status: StatusCode,
    text: String,
    points: Vec<Value>,
}

async fn taken(entries: &[Entry], is_v2: bool) -> TestResult<Taken> {
    keep_fixed_times();
    let (state, keys, stored, _, _) = TelemetryState::in_memory();
    keys.upsert_key(TelemetryKeyPolicy::server(KEY_ID, PROJECT, KEY));
    let request = Request::builder()
        .method(Method::POST)
        .uri("/prometheus/api/v1/write")
        .header("authorization", format!("Bearer {KEY}"))
        .header("content-type", if is_v2 { VERSION_2 } else { PROTOBUF })
        .body(Body::from(written(entries, is_v2)))?;
    let answer = compatible::router(state).oneshot(request).await?;
    let status = answer.status();
    let text = answer.into_body().collect().await?.to_bytes().to_vec();
    Ok(Taken {
        status,
        text: String::from_utf8(text)?,
        points: stored.rows_for_table("MetricItemV3"),
    })
}

/// What a point is, in a word: a count goes up only, a sum up and down, and a gauge is how
/// something is now.
fn kind_of(point: &Value) -> &'static str {
    let is = |field: &str, value: &str| point[field] == value;
    match point["isMonotonic"].as_bool() {
        Some(true)
            if is("metricPointType", "Sum") && is("aggregationTemporality", "Cumulative") =>
        {
            "count"
        }
        Some(false)
            if is("metricPointType", "Sum") && is("aggregationTemporality", "Cumulative") =>
        {
            "sum"
        }
        None if is("metricPointType", "Gauge") && point["aggregationTemporality"].is_null() => {
            "gauge"
        }
        _ => "something else",
    }
}

/// A series with the label it has beside its job, its family and the family's type, and what its
/// points are when the sender says the type and when it does not (`-` for not stored).
const SERIES: &str = "
    http_request_duration_seconds_bucket   le=0.5        http_request_duration_seconds   histogram       count  count
    http_request_duration_seconds_count    code=200      http_request_duration_seconds   histogram       count  count
    http_request_duration_seconds_sum      code=200      http_request_duration_seconds   histogram       sum    sum
    http_request_duration_seconds_created  code=200      http_request_duration_seconds   histogram       -      gauge
    rpc_duration_seconds                   quantile=0.9  rpc_duration_seconds            summary         gauge  gauge
    rpc_duration_seconds_count             code=200      rpc_duration_seconds            summary         count  count
    rpc_duration_seconds_sum               code=200      rpc_duration_seconds            summary         sum    sum
    rpc_duration_seconds_created           code=200      rpc_duration_seconds            summary         -      gauge
    http_server_requests_seconds_count     code=200      http_server_requests_seconds    summary         count  count
    http_server_requests_seconds_sum       code=200      http_server_requests_seconds    summary         sum    sum
    http_server_requests_seconds_max       code=200      http_server_requests_seconds_max  gauge         gauge  gauge
    http_requests_total                    code=200      http_requests                   counter         count  count
    http_requests_created                  code=200      http_requests                   counter         -      gauge
    jobs_done                              code=200      jobs_done                       counter         count  gauge
    kube_pod_created                       pod=web       kube_pod_created                gauge           gauge  gauge
    queue_items_count                      queue=mail    queue_items_count               gauge           gauge  gauge
    cart_value_sum                         cart=1        cart_value_sum                  gauge           gauge  gauge
    licenses_total                         plan=pro      licenses_total                  gauge           gauge  count
    queue_age_seconds_bucket               le=60         queue_age_seconds               gaugehistogram  gauge  count
    queue_age_seconds_gcount               queue=mail    queue_age_seconds               gaugehistogram  gauge  gauge
    queue_age_seconds_gsum                 queue=mail    queue_age_seconds               gaugehistogram  gauge  gauge
    target_info                            version=1     target                          info            gauge  gauge
    feature_enabled                        feature=beta  feature_enabled                 stateset        gauge  gauge
";

/// The columns of each of the [`SERIES`].
fn series() -> impl Iterator<Item = Vec<&'static str>> {
    let lines = SERIES.lines().map(|line| line.split_whitespace().collect());
    lines.filter(|columns: &Vec<&str>| !columns.is_empty())
}

/// The count of a histogram's or a summary's observations is a counter, which is what an SLO
/// counts, with its type and without it; and a gauge stays one whatever it is called.
#[tokio::test]
async fn a_count_is_a_counter_and_a_gauge_a_gauge_with_their_type_and_without_it() -> TestResult {
    for says in ["its type", "that it is unknown", "nothing"] {
        let mut entries = Vec::new();
        let mut expected = Vec::new();
        for columns in series() {
            let [name, label, family, kind, with_type, without] = columns[..] else {
                return Err(format!("not a series: {columns:?}").into());
            };
            let mut labels = vec![("__name__", name), ("job", "shop")];
            labels.extend(label.split_once('='));
            entries.push(Entry {
                labels,
                sample: Some((7.0, NOW)),
                family: match says {
                    "its type" => Some((family, kind)),
                    "that it is unknown" => Some((family, "unknown")),
                    _ => None,
                },
                ..Entry::default()
            });
            let point = if says == "its type" {
                with_type
            } else {
                without
            };
            if point != "-" {
                expected.push(json!([name, point, 7.0, "prometheus-remote-write"]));
            }
        }
        expected.sort_by_key(Value::to_string);
        for is_v2 in [false, true] {
            let taken = taken(&entries, is_v2).await?;
            assert_eq!(taken.status, StatusCode::NO_CONTENT, "{}", taken.text);
            let mut read: Vec<Value> = taken
                .points
                .iter()
                .map(|point| {
                    let scope = &point["attributes"]["scope.name"];
                    json!([point["name"], kind_of(point), point["value"], scope])
                })
                .collect();
            read.sort_by_key(Value::to_string);
            assert_eq!(read, expected, "says {says}, version 2.0: {is_v2}");
        }
    }
    Ok(())
}

/// The key of another project than [`PROJECT`].
const NEIGHBOUR: &str = "00000000-0000-4000-8000-0000000000dd";

/// A server that has `cache` with others, and what it stores. `KEY` is the project's.
fn server_with(cache: &Arc<dyn CacheBackend>, project: &str) -> (Router, Arc<MemoryIngestBuffer>) {
    keep_fixed_times();
    let (mut state, keys, stored, _, _) = TelemetryState::in_memory();
    let neighbour = format!("{project}-neighbour");
    keys.upsert_key(TelemetryKeyPolicy::server(KEY_ID, project, KEY));
    keys.upsert_key(TelemetryKeyPolicy::server("n", &neighbour, NEIGHBOUR));
    state.prometheus_types = Arc::new(PrometheusTypes::new(Arc::clone(cache)));
    (compatible::router(state), stored)
}

/// Sends `body` in version 1.0 with `key`; all of it is taken.
async fn send(server: &Router, key: &str, body: Vec<u8>) -> TestResult {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/prometheus/api/v1/write")
        .header("authorization", format!("Bearer {key}"))
        .header("content-type", PROTOBUF)
        .body(Body::from(body))?;
    let answer = server.clone().oneshot(request).await?;
    assert_eq!(answer.status(), StatusCode::NO_CONTENT);
    Ok(())
}

/// A request with one point of the series `name`, which has the `label` too and says no type.
fn alone(name: &'static str, label: &'static str) -> Vec<u8> {
    let mut labels = vec![("__name__", name)];
    labels.extend(label.split_once('='));
    let entry = Entry {
        labels,
        sample: Some((7.0, NOW)),
        ..Entry::default()
    };
    written(&[entry], false)
}

/// The points in the order they were stored in: the name of each, and what it is.
fn points(stored: &MemoryIngestBuffer) -> Vec<(String, &'static str)> {
    let points = stored.rows_for_table("MetricItemV3").into_iter();
    let named = points.map(|point| {
        let name = point["name"].as_str().unwrap_or_default();
        (name.to_string(), kind_of(&point))
    });
    named.collect()
}

/// Version 1.0 sends the types about once a minute in requests of their own. They hold for the
/// project's series from then on, in whatever requests and on whichever server these arrive.
#[tokio::test]
async fn a_type_that_was_sent_alone_holds_for_the_series_after_it_on_every_server() -> TestResult {
    for cache in each_server_cache().await? {
        let cache: Arc<dyn CacheBackend> = cache;
        let project = Uuid::new_v4().to_string();
        let (first, stored_by_first) = server_with(&cache, &project);
        let (second, stored_by_second) = server_with(&cache, &project);

        send(&first, KEY, alone("jobs_done", "code=200")).await?;
        let types = message(|request| {
            write_types(request, series().map(|columns| (columns[2], columns[3])));
        });
        send(&first, KEY, types).await?;
        send(&first, KEY, alone("jobs_done", "code=200")).await?;
        let expected = ["gauge", "count"].map(|kind| ("jobs_done".to_string(), kind));
        assert_eq!(points(&stored_by_first), expected);

        let mut expected = Vec::new();
        for columns in series() {
            send(&second, KEY, alone(columns[0], columns[1])).await?;
            if columns[4] != "-" {
                expected.push((columns[0].to_string(), columns[4]));
            }
        }
        send(&second, NEIGHBOUR, alone("jobs_done", "code=200")).await?;
        expected.push(("jobs_done".to_string(), "gauge"));
        assert_eq!(points(&stored_by_second), expected);
    }
    Ok(())
}

/// While the cache does not answer, a server goes by the types that it took itself.
#[tokio::test]
async fn a_type_holds_on_the_server_that_took_it_while_the_cache_is_away() -> TestResult {
    let cache: Arc<dyn CacheBackend> = Arc::new(ValkeyAway);
    let (server, stored) = server_with(&cache, PROJECT);
    let types = message(|request| write_types(request, [("jobs_done", "counter")]));
    send(&server, KEY, types).await?;
    send(&server, KEY, alone("jobs_done", "code=200")).await?;
    assert_eq!(points(&stored), [("jobs_done".to_string(), "count")]);
    Ok(())
}

/// Prometheus sends an exemplar as an entry of its own, which has the labels of its series and
/// says no type, and may come in a request before the scrape that counted it.
#[tokio::test]
async fn an_exemplar_is_on_the_nearest_point_of_its_series_and_on_no_other() -> TestResult {
    const FAR: &str = "11111111111111111111111111111111";
    const NEAR: &str = "4bf92f3577b34da6a3ce929d0e0e4736";
    const HALFWAY: &str = "33333333333333333333333333333333";
    let labels = |code| vec![("__name__", "jobs_done"), ("job", "shop"), ("code", code)];
    let sample = |code, seconds: i64| Entry {
        labels: labels(code),
        sample: Some((5.0, NOW + seconds * 1000)),
        family: Some(("jobs_done", "counter")),
        ..Entry::default()
    };
    let exemplar = |code, of: Labels, ms: i64| Entry {
        labels: labels(code),
        exemplar: Some((of, NOW + ms)),
        ..Entry::default()
    };
    let span = ("span_id", "00f067aa0ba902b7");
    let entries = [
        exemplar("500", vec![("trace_id", FAR), span], 10_000),
        exemplar("500", vec![("traceID", NEAR), span, ("user", "jo")], 14_900),
        sample("500", 0),
        sample("500", 15),
        sample("500", 30),
        sample("200", 15),
        sample("404", 15),
        // Halfway between two scrapes it was counted by the later one.
        exemplar("500", vec![("trace_id", HALFWAY)], 22_500),
        // A trace's id may be of 64 bits.
        exemplar("500", vec![("TraceId", "a3ce929d0e0e4736")], 1_000),
        // These name no trace.
        exemplar("200", vec![("request_id", "r-42")], 15_000),
        exemplar("200", vec![("trace_id", "none"), span], 15_000),
        exemplar(
            "200",
            vec![("trace_id", "00000000000000000000000000000000")],
            15_000,
        ),
    ];
    let expected = json!([
        ["200", 15, "count", null, null],
        ["404", 15, "count", null, null],
        ["500", 0, "count", "0000000000000000a3ce929d0e0e4736", null],
        ["500", 15, "count", NEAR, span.1],
        ["500", 30, "count", HALFWAY, null],
    ]);
    for is_v2 in [false, true] {
        let taken = taken(&entries, is_v2).await?;
        assert_eq!(taken.status, StatusCode::NO_CONTENT, "{}", taken.text);
        let mut read: Vec<Value> = taken
            .points
            .iter()
            .map(|point| {
                let nanos = point["timeUnixNano"].as_i64().unwrap_or_default();
                json!([
                    point["attributes"]["code"],
                    (nanos / 1_000_000 - NOW) / 1000,
                    kind_of(point),
                    point["traceId"],
                    point["spanId"],
                ])
            })
            .collect();
        read.sort_by_key(|point| (point[0].to_string(), point[1].as_i64()));
        assert_eq!(json!(read), expected, "version 2.0: {is_v2}");
    }
    Ok(())
}

/// A native histogram whose counts are fractions, or whole ones when `is_whole`.
#[derive(Debug, Clone)]
struct Native {
    schema: i32,
    /// How far each span is from the one before it, and its length.
    spans: Vec<(i32, u64)>,
    counts: Vec<f64>,
    bounds: Vec<f64>,
    count: f64,
    sum: f64,
    is_whole: bool,
}

impl Native {
    /// Its message, which is the same in both versions.
    fn written(&self) -> Vec<u8> {
        let zigzag = |value: i64| ((value << 1) ^ (value >> 63)) as u64;
        let doubles = |values: &[f64]| -> Vec<u8> {
            values
                .iter()
                .flat_map(|value| value.to_le_bytes())
                .collect()
        };
        message(|histogram| {
            histogram.write_f64_field(3, self.sum);
            histogram.write_varint_field(4, zigzag(i64::from(self.schema)));
            for (offset, length) in &self.spans {
                let span = message(|span| {
                    span.write_varint_field(1, zigzag(i64::from(*offset)));
                    span.write_varint_field(2, *length);
                });
                histogram.write_bytes_field(11, &span);
            }
            if self.is_whole {
                histogram.write_varint_field(1, self.count as u64);
                let mut before = 0;
                for count in &self.counts {
                    let count = *count as i64;
                    histogram.write_varint_field(12, zigzag(count - before));
                    before = count;
                }
            } else {
                histogram.write_f64_field(2, self.count);
                histogram.write_bytes_field(13, &doubles(&self.counts));
            }
            histogram.write_varint_field(15, NOW as u64);
            histogram.write_bytes_field(16, &doubles(&self.bounds));
        })
    }

    fn entry(&self) -> Entry {
        Entry {
            labels: vec![("__name__", "checkout_seconds"), ("job", "shop")],
            histogram: Some(self.written()),
            created: NOW - 60_000,
            ..Entry::default()
        }
    }
}

/// One with bounds of its own (custom buckets), whose first, third and last bucket are empty.
fn of_custom_buckets() -> Native {
    Native {
        schema: -53,
        spans: vec![(1, 1), (1, 1)],
        counts: vec![3.0, 7.0],
        bounds: vec![0.1, 0.5, 1.0, 5.0],
        count: 10.0,
        sum: 21.5,
        is_whole: false,
    }
}

/// One whose buckets grow by a factor.
fn of_a_schema() -> Native {
    Native {
        schema: 2,
        spans: vec![(1, 2), (2, 1)],
        counts: vec![3.0, 2.0, 4.0],
        bounds: Vec::new(),
        count: 9.0,
        sum: 12.5,
        is_whole: false,
    }
}

/// Each count of a native histogram stays in its bucket, the empty ones before, between and
/// after the others too.
#[tokio::test]
async fn every_count_of_a_native_histogram_is_in_its_bucket() -> TestResult {
    let started = |is_v2: bool| is_v2.then_some((NOW - 60_000) * 1_000_000);
    for is_v2 in [false, true] {
        for is_whole in [false, true] {
            let custom = Native {
                is_whole,
                ..of_custom_buckets()
            };
            let of_a_schema = Native {
                is_whole,
                ..of_a_schema()
            };
            let taken = taken(&[custom.entry(), of_a_schema.entry()], is_v2).await?;
            assert_eq!(taken.status, StatusCode::NO_CONTENT, "{}", taken.text);
            let fields = |kind: &str, names: &[&str]| -> Vec<Value> {
                let points = taken.points.iter();
                points
                    .filter(|point| point["metricPointType"] == kind)
                    .map(|point| names.iter().map(|name| point[*name].clone()).collect())
                    .collect()
            };
            let of_all = [
                "aggregationTemporality",
                "count",
                "sum",
                "startTimeUnixNano",
            ];
            let names = [&of_all[..], &["bucketCounts", "explicitBounds"]].concat();
            assert_eq!(
                fields("Histogram", &names),
                [json!([
                    "Cumulative",
                    10,
                    21.5,
                    started(is_v2),
                    [0, 3, 0, 7, 0],
                    [0.1, 0.5, 1.0, 5.0]
                ])],
                "version 2.0: {is_v2}"
            );
            // OpenTelemetry counts the buckets from one less.
            let names = [
                &of_all[..],
                &["scale", "positiveOffset", "positiveBucketCounts"],
            ]
            .concat();
            assert_eq!(
                fields("ExponentialHistogram", &names),
                [json!([
                    "Cumulative",
                    9,
                    12.5,
                    started(is_v2),
                    2,
                    0,
                    [3, 2, 0, 0, 4]
                ])],
                "version 2.0: {is_v2}"
            );
        }
    }
    Ok(())
}

/// The marker of a series that ended, a native histogram without a sum, counts as written like
/// that of a sample, and like the time a count began at: a sender that hears of fewer than it
/// sent reports a failure. None of them is stored.
#[tokio::test]
async fn what_is_taken_and_not_stored_counts_as_written() -> TestResult {
    let labels = |name| vec![("__name__", name), ("job", "shop")];
    let sample = |name, value: f64, ms: i64| Entry {
        labels: labels(name),
        sample: Some((value, ms)),
        family: Some(("jobs_done", "counter")),
        ..Entry::default()
    };
    let ended = Native {
        sum: f64::NAN,
        count: 0.0,
        spans: Vec::new(),
        counts: Vec::new(),
        ..of_a_schema()
    };
    let entries = [
        ended.entry(),
        sample("jobs_done", f64::NAN, NOW),
        sample("jobs_done_created", 1_766_400_000.0, NOW),
        // Refused, so that the answer says what is taken.
        sample("jobs_done", 1.0, -1),
    ];
    for is_v2 in [false, true] {
        let taken = taken(&entries, is_v2).await?;
        assert_eq!(taken.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            taken.text,
            "Refused 1 sample with a negative timestamp. The rest of the request (2 samples and \
             1 native histograms) was accepted."
        );
        assert_eq!(taken.points, Vec::<Value>::new());
    }
    Ok(())
}

/// A native histogram whose parts do not fit each other is refused, not read as another one.
#[tokio::test]
async fn a_native_histogram_whose_parts_do_not_fit_is_refused_alone() -> TestResult {
    let with = |change: fn(&mut Native)| {
        let mut native = of_custom_buckets();
        change(&mut native);
        native.entry()
    };
    let unreadable = [
        // Fewer counts than its spans have buckets, and more.
        with(|native| native.counts = vec![3.0]),
        with(|native| native.counts = vec![3.0, 7.0, 1.0]),
        with(|native| native.counts = vec![3.0, f64::NAN]),
        // A span that begins before the end of the one before it.
        with(|native| native.spans = vec![(1, 1), (-1, 1)]),
        // A bucket past the last bound, and one before the first.
        with(|native| native.spans = vec![(4, 2)]),
        with(|native| native.spans = vec![(-1, 2)]),
        with(|native| native.bounds = vec![0.1, 0.5, 1.0, f64::INFINITY]),
        with(|native| native.count = -1.0),
        // More buckets than any histogram has.
        with(|native| native.spans = vec![(1, 1), (20_000, 1)]),
        with(|native| native.schema = 9),
        with(|native| native.schema = -5),
    ];
    let mut entries = vec![of_custom_buckets().entry()];
    entries.extend(unreadable.iter().cloned());
    for is_v2 in [false, true] {
        let taken = taken(&entries, is_v2).await?;
        assert_eq!(taken.status, StatusCode::BAD_REQUEST);
        assert_eq!(
            taken.text,
            format!(
                "Refused {} native histograms whose buckets cannot be read. The rest of the \
                 request (0 samples and 1 native histograms) was accepted.",
                unreadable.len()
            )
        );
        assert_eq!(taken.points.len(), 1);
    }
    Ok(())
}

/// When a series began is on the points of what is counted since then, not on a gauge's, and not
/// when it is later than the point.
#[tokio::test]
async fn a_counter_says_when_it_began() -> TestResult {
    let began = |kind, ms: i64| Entry {
        labels: vec![("__name__", "jobs_done"), ("job", "shop")],
        sample: Some((5.0, NOW)),
        family: Some(("jobs_done", kind)),
        created: NOW + ms,
        ..Entry::default()
    };
    for (entry, expected) in [
        (began("counter", -60_000), Some(NOW - 60_000)),
        (began("counter", 0), Some(NOW)),
        (began("counter", 60_000), None),
        (began("gauge", -60_000), None),
    ] {
        let taken = taken(&[entry], true).await?;
        let read: Vec<Option<i64>> = taken
            .points
            .iter()
            .map(|point| point["startTimeUnixNano"].as_i64())
            .collect();
        assert_eq!(read, [expected.map(|ms| ms * 1_000_000)]);
    }
    Ok(())
}
