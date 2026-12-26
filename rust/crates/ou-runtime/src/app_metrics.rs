//! OneUptime's metrics about itself (Node's `Common/Server/Utils/Telemetry/AppMetrics.ts`):
//! the instruments a service records as it works, kept in this process until they are
//! sent over OTLP, as cumulative sums and histograms and gauges read when they are sent.
//!
//! Each [`Metric`] names its instrument as the Monitor OneUptime page lists it: its name,
//! kind, unit and the attributes it is recorded with. A counter and an up-down counter take
//! [`Metric::add`], a histogram [`Metric::record`], and a gauge is read by the function
//! [`Metric::observe`] gives it. [`otlp_metrics`] says every one recorded so far in
//! OTLP/JSON, and [`prometheus_text`] in Prometheus's text format, as `/metrics` serves it.
//!
//! Attributes stay bounded, as Node's do: a monitor type, an outcome, a reason, never an
//! id or an address. A metric keeps at most [`MOST_SERIES`] series, whatever it is recorded with.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use parking_lot::Mutex;
use serde_json::{json, Value};

/// What kind of instrument a metric is, as the Monitor OneUptime page names it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricKind {
    /// A sum that only grows.
    Counter,
    /// A sum that grows and shrinks, such as the requests being answered now.
    UpDownCounter,
    /// A distribution of values, in buckets.
    Histogram,
    /// A value read when the metrics are sent.
    Gauge,
}

impl MetricKind {
    /// The kind as the page's Type column says it.
    pub fn page_name(self) -> &'static str {
        match self {
            Self::Counter => "Counter",
            Self::UpDownCounter => "Up-down counter",
            Self::Histogram => "Histogram",
            Self::Gauge => "Gauge",
        }
    }
}

/// One of OneUptime's metrics about itself.
#[derive(Debug)]
pub struct Metric {
    /// Its name, such as `probe.monitor.check.count`.
    pub name: &'static str,
    /// Its kind.
    pub kind: MetricKind,
    /// Its unit: `1`, `ms` or `By`.
    pub unit: &'static str,
    /// What it measures.
    pub description: &'static str,
    /// The attributes each of its values is recorded with.
    pub attributes: &'static [&'static str],
    /// A histogram's bucket bounds.
    pub bounds: &'static [f64],
}

/// The attributes of one series, sorted by key.
pub type Attributes = Vec<(String, String)>;

/// What a gauge reads: each value, with its attributes.
type Reader = Arc<dyn Fn() -> Vec<(f64, Attributes)> + Send + Sync>;

#[derive(Debug, Clone, PartialEq)]
enum Series {
    Sum(f64),
    Histogram {
        count: u64,
        sum: f64,
        min: f64,
        max: f64,
        buckets: Vec<u64>,
    },
}

/// The series of one metric, by their attributes.
type SeriesOf = BTreeMap<Attributes, Series>;

/// The most series a metric keeps, as the Monitor OneUptime page says. What is recorded with any
/// other attributes from then on is counted in one series more, [`OVERFLOW`], so its totals stay
/// right.
const MOST_SERIES: usize = 5_000;

/// The attribute of the series that counts what came after [`MOST_SERIES`], as OpenTelemetry
/// names it.
const OVERFLOW: (&str, &str) = ("otel.metric.overflow", "true");

/// The longest value of an attribute, in characters. A longer one is cut.
const LONGEST_VALUE: usize = 256;

#[derive(Default)]
struct Registry {
    series: Mutex<BTreeMap<&'static str, (&'static Metric, SeriesOf)>>,
    readers: Mutex<BTreeMap<&'static str, (&'static Metric, Reader)>>,
}

fn registry() -> &'static Registry {
    static REGISTRY: OnceLock<Registry> = OnceLock::new();
    REGISTRY.get_or_init(Registry::default)
}

/// When this process began to record, in nanoseconds since 1970: the start of every sum.
fn started_nanos() -> u128 {
    static STARTED: OnceLock<u128> = OnceLock::new();
    *STARTED.get_or_init(|| nanos_of(SystemTime::now()))
}

fn nanos_of(time: SystemTime) -> u128 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos())
}

fn attributes_of(given: &[(&str, &str)]) -> Attributes {
    let mut attributes: Attributes = given
        .iter()
        .map(|(key, value)| {
            (
                (*key).to_string(),
                value.chars().take(LONGEST_VALUE).collect(),
            )
        })
        .collect();
    attributes.sort();
    attributes.dedup_by(|later, earlier| later.0 == earlier.0);
    attributes
}

/// The series `of_metric` counts `attributes` in: their own, made with `new` while there is room
/// for it, else the one of all the rest.
fn series_for(
    of_metric: &mut SeriesOf,
    attributes: Attributes,
    new: impl FnOnce() -> Series,
) -> &mut Series {
    let is_kept = of_metric.len() < MOST_SERIES || of_metric.contains_key(&attributes);
    let attributes = if is_kept {
        attributes
    } else {
        attributes_of(&[OVERFLOW])
    };
    of_metric.entry(attributes).or_insert_with(new)
}

impl Metric {
    /// Adds `value` to a counter's or an up-down counter's series of `attributes`. A
    /// non-finite value, a negative one for a counter, or a metric that is neither records
    /// nothing.
    pub fn add(&'static self, value: f64, attributes: &[(&str, &str)]) {
        let takes_it = match self.kind {
            MetricKind::Counter => value >= 0.0,
            MetricKind::UpDownCounter => true,
            MetricKind::Histogram | MetricKind::Gauge => false,
        };
        if !takes_it || !value.is_finite() {
            return;
        }
        started_nanos();
        let mut series = registry().series.lock();
        let (_, of_metric) = series
            .entry(self.name)
            .or_insert_with(|| (self, BTreeMap::new()));
        let series = series_for(of_metric, attributes_of(attributes), || Series::Sum(0.0));
        if let Series::Sum(sum) = series {
            *sum += value;
        }
    }

    /// Records `value` in a histogram's series of `attributes`. A non-finite value, or a
    /// metric that is no histogram, records nothing; a negative one records 0.
    pub fn record(&'static self, value: f64, attributes: &[(&str, &str)]) {
        if self.kind != MetricKind::Histogram || !value.is_finite() {
            return;
        }
        let value = value.max(0.0);
        started_nanos();
        let mut series = registry().series.lock();
        let (_, of_metric) = series
            .entry(self.name)
            .or_insert_with(|| (self, BTreeMap::new()));
        let entry = series_for(of_metric, attributes_of(attributes), || Series::Histogram {
            count: 0,
            sum: 0.0,
            min: value,
            max: value,
            buckets: vec![0; self.bounds.len() + 1],
        });
        if let Series::Histogram {
            count,
            sum,
            min,
            max,
            buckets,
        } = entry
        {
            *count += 1;
            *sum += value;
            *min = min.min(value);
            *max = max.max(value);
            // A value on a bound falls in the bucket that ends there, as OpenTelemetry's do.
            let at = self
                .bounds
                .iter()
                .take_while(|bound| value > **bound)
                .count();
            if let Some(bucket) = buckets.get_mut(at) {
                *bucket += 1;
            }
        }
    }

    /// Reads a gauge with `read` each time the metrics are sent: each value, with its
    /// attributes. A later reader of the same gauge takes the place of an earlier one.
    pub fn observe(
        &'static self,
        read: impl Fn() -> Vec<(f64, Attributes)> + Send + Sync + 'static,
    ) {
        if self.kind != MetricKind::Gauge {
            return;
        }
        registry()
            .readers
            .lock()
            .insert(self.name, (self, Arc::new(read)));
    }

    /// The sum of a counter's series of `attributes` (`0` when none was recorded).
    pub fn sum_of(&'static self, attributes: &[(&str, &str)]) -> f64 {
        match self.series_of(attributes) {
            Some(Series::Sum(sum)) => sum,
            Some(Series::Histogram { sum, .. }) => sum,
            None => 0.0,
        }
    }

    /// How many values a histogram's series of `attributes` holds (`0` when none).
    pub fn count_of(&'static self, attributes: &[(&str, &str)]) -> u64 {
        match self.series_of(attributes) {
            Some(Series::Histogram { count, .. }) => count,
            _ => 0,
        }
    }

    /// What a gauge reads now.
    pub fn read_now(&'static self) -> Vec<(f64, Attributes)> {
        let reader = registry()
            .readers
            .lock()
            .get(self.name)
            .map(|(_, read)| Arc::clone(read));
        reader.map(|read| read()).unwrap_or_default()
    }

    /// The attribute keys of every series recorded so far.
    pub fn recorded_attribute_keys(&'static self) -> BTreeSet<String> {
        let series = registry().series.lock();
        let mut keys: BTreeSet<String> = series
            .get(self.name)
            .map(|(_, of_metric)| {
                of_metric
                    .keys()
                    .flat_map(|attributes| attributes.iter().map(|(key, _)| key.clone()))
                    .collect()
            })
            .unwrap_or_default();
        drop(series);
        keys.extend(
            self.read_now()
                .into_iter()
                .flat_map(|(_, attributes)| attributes.into_iter().map(|(key, _)| key)),
        );
        keys
    }

    fn series_of(&'static self, attributes: &[(&str, &str)]) -> Option<Series> {
        registry()
            .series
            .lock()
            .get(self.name)
            .and_then(|(_, of_metric)| of_metric.get(&attributes_of(attributes)).cloned())
    }
}

fn otlp_attributes(attributes: &Attributes) -> Value {
    Value::Array(
        attributes
            .iter()
            .map(|(key, value)| json!({ "key": key, "value": { "stringValue": value } }))
            .collect(),
    )
}

/// Every metric recorded so far, and every gauge read now, as the entries of an OTLP/JSON
/// `scopeMetrics[].metrics` list: counters as cumulative monotonic sums, up-down counters as
/// cumulative sums that are not monotonic, histograms as cumulative histograms with their
/// bounds, gauges as gauges.
pub fn otlp_metrics(now: SystemTime) -> Vec<Value> {
    let start = started_nanos().to_string();
    let now = nanos_of(now).to_string();
    let mut metrics = Vec::new();
    for (metric, of_metric) in recorded() {
        let points: Vec<Value> = of_metric
            .iter()
            .map(|(attributes, series)| match series {
                Series::Sum(sum) => json!({
                    "attributes": otlp_attributes(attributes),
                    "startTimeUnixNano": start,
                    "timeUnixNano": now,
                    "asDouble": sum,
                }),
                Series::Histogram {
                    count,
                    sum,
                    min,
                    max,
                    buckets,
                } => json!({
                    "attributes": otlp_attributes(attributes),
                    "startTimeUnixNano": start,
                    "timeUnixNano": now,
                    "count": count.to_string(),
                    "sum": sum,
                    "min": min,
                    "max": max,
                    "bucketCounts": buckets.iter().map(u64::to_string).collect::<Vec<_>>(),
                    "explicitBounds": metric.bounds,
                }),
            })
            .collect();
        let data = if metric.kind == MetricKind::Histogram {
            json!({ "histogram": { "aggregationTemporality": 2, "dataPoints": points } })
        } else {
            json!({ "sum": {
                "aggregationTemporality": 2,
                "isMonotonic": metric.kind == MetricKind::Counter,
                "dataPoints": points,
            } })
        };
        metrics.push(with_identity(metric, data));
    }
    for (metric, read) in readers() {
        let points: Vec<Value> = read()
            .into_iter()
            .filter(|(value, _)| value.is_finite())
            .map(|(value, mut attributes)| {
                attributes.sort();
                json!({
                    "attributes": otlp_attributes(&attributes),
                    "timeUnixNano": now,
                    "asDouble": value,
                })
            })
            .collect();
        if !points.is_empty() {
            metrics.push(with_identity(
                metric,
                json!({ "gauge": { "dataPoints": points } }),
            ));
        }
    }
    metrics
}

fn with_identity(metric: &Metric, data: Value) -> Value {
    let mut entry = json!({
        "name": metric.name,
        "description": metric.description,
        "unit": metric.unit,
    });
    if let (Value::Object(entry), Value::Object(data)) = (&mut entry, data) {
        entry.extend(data);
    }
    entry
}

/// Every series recorded so far, by metric, copied so that no lock is held while it is
/// sent.
fn recorded() -> Vec<(&'static Metric, SeriesOf)> {
    registry()
        .series
        .lock()
        .values()
        .map(|(metric, of_metric)| (*metric, of_metric.clone()))
        .collect()
}

/// Every gauge's reader, copied so that no lock is held while they read.
fn readers() -> Vec<(&'static Metric, Reader)> {
    registry()
        .readers
        .lock()
        .values()
        .map(|(metric, read)| (*metric, Arc::clone(read)))
        .collect()
}

/// A name as OpenTelemetry's Prometheus exporter writes it: `_` for each character
/// Prometheus does not take, such as `.`.
fn prometheus_name(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

fn prometheus_labels(attributes: &Attributes, le: Option<&str>) -> String {
    let mut labels: Vec<String> = attributes
        .iter()
        .map(|(key, value)| {
            let value = value
                .replace('\\', "\\\\")
                .replace('"', "\\\"")
                .replace('\n', "\\n");
            format!("{}=\"{value}\"", prometheus_name(key))
        })
        .collect();
    if let Some(le) = le {
        labels.push(format!("le=\"{le}\""));
    }
    if labels.is_empty() {
        String::new()
    } else {
        format!("{{{}}}", labels.join(","))
    }
}

/// Every metric recorded so far, and every gauge read now, in Prometheus's text format, as
/// OpenTelemetry's Prometheus exporter writes them: `_` for each `.` of a name or an
/// attribute, a counter's name ending in `_total`, an up-down counter as a gauge, a
/// histogram as its `_bucket`s, `_sum` and `_count`, and no unit in a name.
pub fn prometheus_text() -> String {
    let mut out = String::new();
    let mut family = |name: &str, kind: &str, help: &str, lines: Vec<String>| {
        if lines.is_empty() {
            return;
        }
        let help = help.replace('\\', "\\\\").replace('\n', "\\n");
        out.push_str(&format!("# HELP {name} {help}\n# TYPE {name} {kind}\n"));
        for line in lines {
            out.push_str(&line);
            out.push('\n');
        }
    };
    for (metric, of_metric) in recorded() {
        let base = prometheus_name(metric.name);
        let mut lines = Vec::new();
        for (attributes, series) in &of_metric {
            match series {
                Series::Sum(sum) => {
                    let suffix = if metric.kind == MetricKind::Counter {
                        "_total"
                    } else {
                        ""
                    };
                    lines.push(format!(
                        "{base}{suffix}{} {sum}",
                        prometheus_labels(attributes, None)
                    ));
                }
                Series::Histogram {
                    count,
                    sum,
                    buckets,
                    ..
                } => {
                    let mut below = 0u64;
                    for (at, in_bucket) in buckets.iter().enumerate() {
                        below += in_bucket;
                        let le = metric
                            .bounds
                            .get(at)
                            .map_or_else(|| "+Inf".to_string(), f64::to_string);
                        lines.push(format!(
                            "{base}_bucket{} {below}",
                            prometheus_labels(attributes, Some(&le))
                        ));
                    }
                    lines.push(format!(
                        "{base}_sum{} {sum}",
                        prometheus_labels(attributes, None)
                    ));
                    lines.push(format!(
                        "{base}_count{} {count}",
                        prometheus_labels(attributes, None)
                    ));
                }
            }
        }
        match metric.kind {
            MetricKind::Histogram => family(&base, "histogram", metric.description, lines),
            MetricKind::UpDownCounter => family(&base, "gauge", metric.description, lines),
            MetricKind::Counter | MetricKind::Gauge => family(
                &format!("{base}_total"),
                "counter",
                metric.description,
                lines,
            ),
        }
    }
    for (metric, read) in readers() {
        let base = prometheus_name(metric.name);
        let lines = read()
            .into_iter()
            .filter(|(value, _)| value.is_finite())
            .map(|(value, mut attributes)| {
                attributes.sort();
                format!("{base}{} {value}", prometheus_labels(&attributes, None))
            })
            .collect();
        family(&base, "gauge", metric.description, lines);
    }
    out
}

/// Bucket bounds of a probe's monitor checks and network device polls, in ms
/// (`PROBE_CHECK_DURATION_BUCKETS_IN_MS`).
pub const PROBE_CHECK_DURATION_BUCKETS_IN_MS: &[f64] = &[
    10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 10000.0, 30000.0, 60000.0,
    120000.0,
];
/// Bucket bounds of a request's time, in ms (`HTTP_DURATION_BUCKETS_IN_MS`).
pub const HTTP_DURATION_BUCKETS_IN_MS: &[f64] = &[
    5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 10000.0, 30000.0, 60000.0,
    120000.0,
];
/// Bucket bounds of a request's or an answer's body, in bytes
/// (`HTTP_BODY_SIZE_BUCKETS_IN_BYTES`).
pub const HTTP_BODY_SIZE_BUCKETS_IN_BYTES: &[f64] = &[
    128.0, 512.0, 1024.0, 4096.0, 16384.0, 65536.0, 262144.0, 1048576.0, 4194304.0, 16777216.0,
    67108864.0,
];
/// Bucket bounds of the results in a probe's batch (`PROBE_INGEST_BATCH_SIZE_BUCKETS`).
pub const PROBE_INGEST_BATCH_SIZE_BUCKETS: &[f64] =
    &[1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0, 200.0];
/// Bucket bounds of a probe request's wait for a scheduling slot, in ms
/// (`PROBE_SCHEDULING_SLOT_WAIT_BUCKETS_IN_MS`).
pub const PROBE_SCHEDULING_SLOT_WAIT_BUCKETS_IN_MS: &[f64] = &[
    1.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0, 30000.0,
];
/// Bucket bounds of how late a monitor or a Test Monitor run was handed out, in ms
/// (`PROBE_LATENESS_BUCKETS_IN_MS`).
pub const PROBE_LATENESS_BUCKETS_IN_MS: &[f64] = &[
    500.0, 1000.0, 2000.0, 5000.0, 10000.0, 15000.0, 20000.0, 30000.0, 45000.0, 60000.0, 90000.0,
    120000.0, 300000.0, 600000.0, 1800000.0, 3600000.0,
];
/// Bucket bounds of a job's run, in ms (`WORKER_JOB_DURATION_BUCKETS_IN_MS`).
pub const WORKER_JOB_DURATION_BUCKETS_IN_MS: &[f64] = &[
    10.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 10000.0, 30000.0, 60000.0, 120000.0,
    300000.0, 600000.0,
];

/// Bucket bounds of an ingestion request's, a flush's or a write's time, in ms
/// (`INGEST_DURATION_BUCKETS_IN_MS`).
pub const INGEST_DURATION_BUCKETS_IN_MS: &[f64] = &[
    1.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 10000.0, 30000.0,
    60000.0,
];
/// Bucket bounds of an ingestion payload, in bytes, from a 256-byte ping to a 64 MiB batch
/// (`INGEST_PAYLOAD_SIZE_BUCKETS_IN_BYTES`).
pub const INGEST_PAYLOAD_SIZE_BUCKETS_IN_BYTES: &[f64] = &[
    256.0, 1024.0, 4096.0, 16384.0, 65536.0, 262144.0, 1048576.0, 4194304.0, 16777216.0, 67108864.0,
];
/// Bucket bounds of the rows in a batch written to ClickHouse (`FANIN_BATCH_ROWS_BUCKETS`).
pub const FANIN_BATCH_ROWS_BUCKETS: &[f64] = &[
    1.0, 10.0, 50.0, 100.0, 500.0, 1000.0, 2500.0, 5000.0, 10000.0, 25000.0, 50000.0, 100000.0,
];

/// The bucket bounds OpenTelemetry's SDK gives a histogram that names none.
pub const OTEL_DEFAULT_HISTOGRAM_BUCKETS: &[f64] = &[
    0.0, 5.0, 10.0, 25.0, 50.0, 75.0, 100.0, 250.0, 500.0, 750.0, 1000.0, 2500.0, 5000.0, 7500.0,
    10000.0,
];

/// Bucket bounds of a pass of the daily metered usage report, in s
/// (`BILLING_METERED_REPORT_PASS_DURATION_BUCKETS_IN_SECONDS`).
pub const BILLING_METERED_REPORT_PASS_DURATION_BUCKETS_IN_SECONDS: &[f64] = &[
    600.0, 1800.0, 3600.0, 7200.0, 14400.0, 28800.0, 43200.0, 86400.0, 172800.0, 345600.0,
];

/// Bucket bounds of an attempt to take a lock or a permit, in ms
/// (`SEMAPHORE_ACQUIRE_DURATION_BUCKETS_IN_MS`).
pub const SEMAPHORE_ACQUIRE_DURATION_BUCKETS_IN_MS: &[f64] = &[
    1.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 10000.0, 30000.0,
];

/// Bucket bounds of an answer from the other servers to who follows a change, in ms
/// (`REALTIME_CLUSTER_RPC_BUCKETS_IN_MS`).
pub const REALTIME_CLUSTER_RPC_BUCKETS_IN_MS: &[f64] = &[
    1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0,
];

/// Bucket bounds of a write's wait to learn who could read what it changes, in ms
/// (`getRealtimeBeforeWriteDecisionDuration`'s).
pub const REALTIME_BEFORE_WRITE_DECISION_BUCKETS_IN_MS: &[f64] = &[
    1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2000.0, 5000.0,
];

/// Bucket bounds of a provider call that sends a notification, in ms, up to two minutes
/// (`NOTIFICATION_SEND_DURATION_BUCKETS_IN_MS`).
pub const NOTIFICATION_SEND_DURATION_BUCKETS_IN_MS: &[f64] = &[
    5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 10000.0, 30000.0, 60000.0,
    120000.0,
];

/// Bucket bounds of an on-call page's time to send, in ms, from a quarter of a second to an
/// hour (`NOTIFICATION_TIME_TO_SEND_BUCKETS_IN_MS`).
pub const NOTIFICATION_TIME_TO_SEND_BUCKETS_IN_MS: &[f64] = &[
    250.0, 500.0, 1000.0, 2000.0, 5000.0, 10000.0, 15000.0, 30000.0, 60000.0, 120000.0, 300000.0,
    600000.0, 1800000.0, 3600000.0,
];

/// Bucket bounds of how late a notification sent later went out, in ms, from a second to an
/// hour (`NOTIFICATION_SEND_LAG_BUCKETS_IN_MS`).
pub const NOTIFICATION_SEND_LAG_BUCKETS_IN_MS: &[f64] = &[
    1000.0, 5000.0, 10000.0, 15000.0, 30000.0, 45000.0, 60000.0, 75000.0, 90000.0, 120000.0,
    180000.0, 300000.0, 600000.0, 1800000.0, 3600000.0,
];

/// Bucket bounds of a notification's time to its final status, in ms, from half a second to a
/// day (`NOTIFICATION_DELIVERY_DURATION_BUCKETS_IN_MS`).
pub const NOTIFICATION_DELIVERY_DURATION_BUCKETS_IN_MS: &[f64] = &[
    500.0, 1000.0, 2000.0, 5000.0, 10000.0, 15000.0, 30000.0, 60000.0, 120000.0, 300000.0,
    600000.0, 1800000.0, 3600000.0, 14400000.0, 86400000.0,
];

/// Bucket bounds of an on-call calendar feed's render, in ms
/// (`ON_CALL_CALENDAR_RENDER_DURATION_BUCKETS_IN_MS`).
pub const ON_CALL_CALENDAR_RENDER_DURATION_BUCKETS_IN_MS: &[f64] = &[
    5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 10000.0, 30000.0, 60000.0,
];

/// Bucket bounds of the events in an on-call calendar feed
/// (`ON_CALL_CALENDAR_RENDER_EVENTS_BUCKETS`).
pub const ON_CALL_CALENDAR_RENDER_EVENTS_BUCKETS: &[f64] = &[
    1.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 10000.0,
];

/// Bucket bounds of a call to an AI model, in ms (`GEN_AI_DURATION_BUCKETS_IN_MS`).
pub const GEN_AI_DURATION_BUCKETS_IN_MS: &[f64] = &[
    50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 10000.0, 20000.0, 30000.0, 60000.0,
    120000.0, 300000.0,
];

/// Bucket bounds of a datastore operation against PostgreSQL, ClickHouse or Valkey, in ms
/// (`DB_DURATION_BUCKETS_IN_MS`).
pub const DB_DURATION_BUCKETS_IN_MS: &[f64] = &[
    0.5, 1.0, 2.5, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0, 1000.0, 2500.0, 5000.0, 10000.0,
    30000.0, 60000.0,
];

const fn counter(
    name: &'static str,
    unit: &'static str,
    attributes: &'static [&'static str],
    description: &'static str,
) -> Metric {
    Metric {
        name,
        kind: MetricKind::Counter,
        unit,
        description,
        attributes,
        bounds: &[],
    }
}

const fn up_down_counter(
    name: &'static str,
    unit: &'static str,
    attributes: &'static [&'static str],
    description: &'static str,
) -> Metric {
    Metric {
        name,
        kind: MetricKind::UpDownCounter,
        unit,
        description,
        attributes,
        bounds: &[],
    }
}

const fn histogram(
    name: &'static str,
    unit: &'static str,
    attributes: &'static [&'static str],
    bounds: &'static [f64],
    description: &'static str,
) -> Metric {
    Metric {
        name,
        kind: MetricKind::Histogram,
        unit,
        description,
        attributes,
        bounds,
    }
}

const fn gauge(
    name: &'static str,
    unit: &'static str,
    attributes: &'static [&'static str],
    description: &'static str,
) -> Metric {
    Metric {
        name,
        kind: MetricKind::Gauge,
        unit,
        description,
        attributes,
        bounds: &[],
    }
}

pub mod access;
pub mod automation;
pub mod cache;
pub mod cron;
pub mod database;
pub mod health;
pub mod http;
pub mod notification;
pub mod probe;
pub mod process;
pub mod realtime;
pub mod telemetry_ingest;
pub mod worker;

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    static TEST_COUNTER: Metric = Metric {
        name: "test.app_metrics.count",
        kind: MetricKind::Counter,
        unit: "1",
        description: "A test counter.",
        attributes: &["outcome"],
        bounds: &[],
    };
    static TEST_HISTOGRAM: Metric = Metric {
        name: "test.app_metrics.duration",
        kind: MetricKind::Histogram,
        unit: "ms",
        description: "A test histogram.",
        attributes: &["outcome"],
        bounds: &[10.0, 100.0],
    };
    static TEST_GAUGE: Metric = Metric {
        name: "test.app_metrics.size",
        kind: MetricKind::Gauge,
        unit: "1",
        description: "A test gauge.",
        attributes: &[],
        bounds: &[],
    };

    fn exported(name: &str) -> Option<Value> {
        otlp_metrics(SystemTime::now())
            .into_iter()
            .find(|entry| entry["name"] == name)
    }

    #[test]
    fn counters_histograms_and_gauges_are_sent_as_opentelemetry_sends_them() {
        TEST_COUNTER.add(2.0, &[("outcome", "online")]);
        TEST_COUNTER.add(1.0, &[("outcome", "online")]);
        TEST_COUNTER.add(-5.0, &[("outcome", "online")]);
        TEST_COUNTER.add(f64::NAN, &[("outcome", "online")]);
        TEST_COUNTER.record(9.0, &[("outcome", "online")]);
        assert_eq!(TEST_COUNTER.sum_of(&[("outcome", "online")]), 3.0);
        let counter = exported("test.app_metrics.count").unwrap_or_default();
        assert_eq!(counter["unit"], "1");
        assert_eq!(counter["sum"]["isMonotonic"], true);
        assert_eq!(counter["sum"]["aggregationTemporality"], 2);
        assert_eq!(counter["sum"]["dataPoints"][0]["asDouble"], 3.0);
        assert_eq!(
            counter["sum"]["dataPoints"][0]["attributes"],
            json!([{ "key": "outcome", "value": { "stringValue": "online" } }])
        );

        for value in [10.0, 50.0, 500.0, -1.0] {
            TEST_HISTOGRAM.record(value, &[("outcome", "online")]);
        }
        assert_eq!(TEST_HISTOGRAM.count_of(&[("outcome", "online")]), 4);
        let histogram = exported("test.app_metrics.duration").unwrap_or_default();
        let point = &histogram["histogram"]["dataPoints"][0];
        assert_eq!(point["count"], "4");
        assert_eq!(point["bucketCounts"], json!(["2", "1", "1"]));
        assert_eq!(point["explicitBounds"], json!([10.0, 100.0]));
        assert_eq!((&point["min"], &point["max"]), (&json!(0.0), &json!(500.0)));

        TEST_GAUGE.observe(|| vec![(1.0, Vec::new())]);
        TEST_GAUGE.observe(|| vec![(7.0, Vec::new())]);
        assert_eq!(TEST_GAUGE.read_now(), vec![(7.0, Vec::new())]);
        let gauge = exported("test.app_metrics.size").unwrap_or_default();
        assert_eq!(gauge["gauge"]["dataPoints"][0]["asDouble"], 7.0);
        assert!(TEST_GAUGE.recorded_attribute_keys().is_empty());
        assert_eq!(
            TEST_COUNTER.recorded_attribute_keys(),
            BTreeSet::from(["outcome".to_string()])
        );
    }

    #[test]
    fn a_metric_keeps_so_many_series_and_counts_the_rest_in_one_more() {
        static COUNTED: Metric = counter("test.limited.count", "1", &["place"], "desc");
        static ACTIVE: Metric = up_down_counter("test.limited.active", "1", &["place"], "desc");
        static TIMED: Metric =
            histogram("test.limited.duration", "ms", &["place"], &[10.0], "desc");
        assert!(page_text("en").contains("at most 5,000 series"));
        assert_eq!(MOST_SERIES, 5_000);

        let places: Vec<String> = (0..MOST_SERIES + 3).map(|at| at.to_string()).collect();
        for place in &places {
            COUNTED.add(1.0, &[("place", place)]);
            ACTIVE.add(1.0, &[("place", place)]);
            TIMED.record(5.0, &[("place", place)]);
        }
        // A series that is kept goes on, and what has none of its own ends where it began.
        let (first, last) = (places[0].as_str(), places[MOST_SERIES + 2].as_str());
        for place in [first, last] {
            COUNTED.add(1.0, &[("place", place)]);
            ACTIVE.add(-1.0, &[("place", place)]);
            TIMED.record(20.0, &[("place", place)]);
        }
        let of = |metric: &'static Metric| {
            let sums = [("place", first), ("place", last), OVERFLOW];
            sums.map(|attribute| metric.sum_of(&[attribute]))
        };
        assert_eq!(of(&COUNTED), [2.0, 0.0, 4.0]);
        assert_eq!(of(&ACTIVE), [0.0, 0.0, 2.0]);
        assert_eq!(of(&TIMED), [25.0, 0.0, 35.0]);
        assert_eq!(TIMED.count_of(&[OVERFLOW]), 4);

        // Sent and scraped with the rest, so the totals are right.
        let counted = exported("test.limited.count").unwrap_or_default();
        let points = counted["sum"]["dataPoints"].as_array().cloned();
        let points = points.unwrap_or_default();
        assert_eq!(points.len(), MOST_SERIES + 1);
        let total: f64 = points
            .iter()
            .filter_map(|one| one["asDouble"].as_f64())
            .sum();
        assert_eq!(total, (MOST_SERIES + 5) as f64);
        let rest = json!([{ "key": "otel.metric.overflow", "value": { "stringValue": "true" } }]);
        assert!(points.iter().any(|one| one["attributes"] == rest));
        let text = prometheus_text();
        let line = "test_limited_count_total{otel_metric_overflow=\"true\"} 4\n";
        assert!(text.contains(line));
    }

    #[test]
    fn a_long_value_of_an_attribute_is_cut() {
        static NAMED: Metric = counter("test.named.count", "1", &["name"], "desc");
        let long = "ä".repeat(LONGEST_VALUE + 40);
        NAMED.add(1.0, &[("name", long.as_str())]);
        let cut = "ä".repeat(LONGEST_VALUE);
        assert_eq!(NAMED.sum_of(&[("name", cut.as_str())]), 1.0);
        let named = exported("test.named.count").unwrap_or_default();
        let value = &named["sum"]["dataPoints"][0]["attributes"][0]["value"]["stringValue"];
        assert_eq!(value, &json!(cut));
    }

    /// The attributes whose values the code has a list of.
    const LISTED: &str = "auth.method billing.product cache cache.tier cause connection.kind \
        cron.job cron.runner db.operation.name db.pool.role db.system.name dependency drop.reason \
        encoding error.class error.type event gen_ai.operation.name gen_ai.provider.name \
        gen_ai.token.type http.client.library http.client.target http.request.method \
        http.response.status_class http.route job.kind job.subtype lane marketplace.provider \
        mcp.tool.name messaging.destination.name messaging.system mode monitor.type \
        notification.channel notification.destination notification.on_call_page \
        notification.page.start notification.provider notification.provider.config \
        notification.schedule notification.trigger.source notification.trigger.type \
        on_call.page.role oneuptime.drop_filter.action oneuptime.fanin.held \
        oneuptime.oncall_calendar.feed_kind oneuptime.oncall_shift_reminder.outcome \
        oneuptime.realtime.event_type oneuptime.realtime.outcome oneuptime.realtime.table \
        oneuptime.realtime.transport oneuptime.security.address_vault.outcome \
        oneuptime.security.user_vault.outcome oneuptime.telemetry.signal operation outcome \
        poll_mode quantile rate_limit.granularity rate_limit.scope reason reason.detail \
        redis.client result runbook.step.type scheduled_maintenance.state_change scope \
        semaphore.kind severity state status_class telemetry.signal telemetry.surface";

    /// Those that say what somebody signed in saved, or what another system answered. Only
    /// [`MOST_SERIES`] holds them.
    const HELD_BY_THE_LIMIT: &str = "ai.tool.name billing.event.type db.collection.name \
        db.response.status_code gen_ai.request.model http.response.status_code \
        messaging.operation.name notification.custom_channel.id \
        notification.custom_channel.name oneuptime.drop_filter.id oneuptime.project.id \
        semaphore.namespace workflow.component.id";

    /// An attribute that is new belongs in one of the two lists. Its value is never one a
    /// request, a webhook or a telemetry payload made up, as it came.
    #[test]
    fn what_holds_the_values_of_each_attribute_to_a_few_is_known() {
        let attributes: BTreeSet<&str> = every_metric()
            .into_iter()
            .flat_map(|metric| metric.attributes.iter().copied())
            .collect();
        let known: Vec<&str> = [LISTED, HELD_BY_THE_LIMIT]
            .into_iter()
            .flat_map(str::split_whitespace)
            .collect();
        assert_eq!(known.iter().copied().collect::<BTreeSet<_>>(), attributes);
        assert_eq!(known.len(), attributes.len(), "one stands in both");
    }

    #[test]
    fn prometheus_reads_them_as_opentelemetry_s_exporter_writes_them() {
        static SCRAPED_COUNTER: Metric = Metric {
            name: "test.scraped.count",
            kind: MetricKind::Counter,
            unit: "1",
            description: "Scraped\ncount.",
            attributes: &["monitor.type"],
            bounds: &[],
        };
        static SCRAPED_HISTOGRAM: Metric = Metric {
            name: "test.scraped.duration",
            kind: MetricKind::Histogram,
            unit: "ms",
            description: "Scraped duration.",
            attributes: &[],
            bounds: &[10.0, 100.0],
        };
        static SCRAPED_GAUGE: Metric = Metric {
            name: "test.scraped.size",
            kind: MetricKind::Gauge,
            unit: "1",
            description: "Scraped size.",
            attributes: &["lane"],
            bounds: &[],
        };
        SCRAPED_COUNTER.add(2.0, &[("monitor.type", "Website \"A\"")]);
        for value in [5.0, 50.0, 500.0] {
            SCRAPED_HISTOGRAM.record(value, &[]);
        }
        SCRAPED_GAUGE.observe(|| vec![(3.0, vec![("lane".to_string(), "work".to_string())])]);
        let text = prometheus_text();
        assert!(
            text.contains(
                "# HELP test_scraped_count_total Scraped\\ncount.\n\
                 # TYPE test_scraped_count_total counter\n\
                 test_scraped_count_total{monitor_type=\"Website \\\"A\\\"\"} 2\n"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "# TYPE test_scraped_duration histogram\n\
                 test_scraped_duration_bucket{le=\"10\"} 1\n\
                 test_scraped_duration_bucket{le=\"100\"} 2\n\
                 test_scraped_duration_bucket{le=\"+Inf\"} 3\n\
                 test_scraped_duration_sum 555\n\
                 test_scraped_duration_count 3\n"
            ),
            "{text}"
        );
        assert!(
            text.contains("# TYPE test_scraped_size gauge\ntest_scraped_size{lane=\"work\"} 3\n"),
            "{text}"
        );
    }

    #[test]
    fn an_up_down_counter_is_a_sum_that_is_not_monotonic_and_scraped_as_a_gauge() {
        static IN_FLIGHT: Metric = Metric {
            name: "test.app_metrics.active",
            kind: MetricKind::UpDownCounter,
            unit: "1",
            description: "A test up-down counter.",
            attributes: &["http.request.method"],
            bounds: &[],
        };
        IN_FLIGHT.add(3.0, &[("http.request.method", "GET")]);
        IN_FLIGHT.add(-2.0, &[("http.request.method", "GET")]);
        IN_FLIGHT.add(f64::INFINITY, &[("http.request.method", "GET")]);
        IN_FLIGHT.record(5.0, &[("http.request.method", "GET")]);
        assert_eq!(IN_FLIGHT.sum_of(&[("http.request.method", "GET")]), 1.0);
        let sent = exported("test.app_metrics.active").unwrap_or_default();
        assert_eq!(sent["sum"]["isMonotonic"], false);
        assert_eq!(sent["sum"]["aggregationTemporality"], 2);
        assert_eq!(sent["sum"]["dataPoints"][0]["asDouble"], 1.0);
        let text = prometheus_text();
        assert!(
            text.contains(
                "# TYPE test_app_metrics_active gauge\n\
                 test_app_metrics_active{http_request_method=\"GET\"} 1\n"
            ),
            "{text}"
        );
        // As the page's Type column names it.
        assert_eq!(MetricKind::UpDownCounter.page_name(), "Up-down counter");
    }

    #[test]
    fn a_status_code_has_its_class() {
        assert_eq!(http::status_class(200), "2xx");
        assert_eq!(http::status_class(404), "4xx");
        assert_eq!(http::status_class(599), "5xx");
        assert_eq!(http::status_class(0), "unknown");
        assert_eq!(http::status_class(600), "unknown");
    }

    fn content_dir() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../packages/App/FeatureSet/Docs/Content")
    }

    fn page_text(language: &str) -> String {
        let page = content_dir()
            .join(language)
            .join("self-hosted/monitor-oneuptime.md");
        let text = std::fs::read_to_string(&page).unwrap_or_default();
        assert!(!text.is_empty(), "{} is not readable", page.display());
        text
    }

    /// The rows of a table of the Monitor OneUptime page whose metrics' names start with
    /// `prefix`: name, type, unit and attributes.
    fn page_rows(prefix: &str) -> Vec<(String, String, String, Vec<String>)> {
        let row_start = format!("| `{prefix}");
        page_text("en")
            .lines()
            .filter(|line| line.starts_with(&row_start))
            .map(row_of)
            .collect()
    }

    /// The rows of the table under `heading` on the English page: name, type, unit and
    /// attributes.
    fn rows_under(heading: &str) -> Vec<(String, String, String, Vec<String>)> {
        let text = page_text("en");
        let at = text.find(&format!("\n{heading}\n")).unwrap_or_default();
        text[at + 1..]
            .lines()
            .skip(1)
            .take_while(|line| !line.starts_with('#'))
            .filter(|line| line.starts_with("| `"))
            .map(row_of)
            .collect()
    }

    /// A metric's row of the page: name, type, unit and attributes.
    fn row_of(line: &str) -> (String, String, String, Vec<String>) {
        let cell = |text: &str| text.trim().trim_matches('`').to_string();
        let cells: Vec<&str> = line.split('|').map(str::trim).collect();
        let attributes = cells
            .get(4)
            .map(|given| {
                given
                    .split(',')
                    .map(cell)
                    .filter(|name| !name.is_empty() && name != "—")
                    .collect()
            })
            .unwrap_or_default();
        (
            cell(cells.get(1).copied().unwrap_or_default()),
            cell(cells.get(2).copied().unwrap_or_default()),
            cell(cells.get(3).copied().unwrap_or_default()),
            attributes,
        )
    }

    fn defined_rows(metrics: &[&'static Metric]) -> Vec<(String, String, String, Vec<String>)> {
        metrics
            .iter()
            .map(|metric| {
                (
                    metric.name.to_string(),
                    metric.kind.page_name().to_string(),
                    metric.unit.to_string(),
                    metric
                        .attributes
                        .iter()
                        .map(|name| (*name).to_string())
                        .collect(),
                )
            })
            .collect()
    }

    #[test]
    fn each_http_metric_is_the_one_the_monitor_oneuptime_page_lists() {
        assert_eq!(page_rows("http."), defined_rows(&http::ALL));
        for metric in http::ALL {
            assert_eq!(
                metric.kind == MetricKind::Histogram,
                !metric.bounds.is_empty(),
                "{}",
                metric.name
            );
        }
    }

    /// The lines of each language's Monitor OneUptime page just before the table that starts
    /// with `first_row`.
    fn notes_before_each_table(first_row: &str) -> Vec<(String, String)> {
        notes_before_each_table_on("self-hosted/monitor-oneuptime.md", first_row)
    }

    /// The languages `page` is there in.
    fn languages_of(page: &str) -> Vec<String> {
        let mut languages: Vec<String> = std::fs::read_dir(content_dir())
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| entry.path().join(page).is_file())
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        languages.sort();
        assert!(languages.len() >= 17, "{languages:?}");
        languages
    }

    /// The lines of each language's `page` just before the table that starts with `first_row`.
    fn notes_before_each_table_on(page: &str, first_row: &str) -> Vec<(String, String)> {
        languages_of(page)
            .into_iter()
            .map(|language| {
                let text = std::fs::read_to_string(content_dir().join(&language).join(page))
                    .unwrap_or_default();
                let at = text.find(first_row).unwrap_or_default();
                let before_table: Vec<&str> = text[..at]
                    .lines()
                    .rev()
                    .skip_while(|line| line.starts_with('|') || line.trim().is_empty())
                    .take(3)
                    .collect();
                (language, before_table.join("\n"))
            })
            .collect()
    }

    #[test]
    fn each_monitor_oneuptime_page_says_what_this_release_leaves_out_of_the_http_metrics() {
        for (language, note) in notes_before_each_table("| `http.server.request.count`") {
            for metric in http::ALL {
                let named = note.contains(&format!("`{}`", metric.name));
                let left_out = http::NOT_RECORDED
                    .iter()
                    .any(|not_recorded| not_recorded.name == metric.name);
                assert_eq!(named, left_out, "{language}: {}\n{note}", metric.name);
            }
            if http::NOT_RECORDED.is_empty() {
                assert!(!note.contains("not yet"), "{language}: {note}");
            }
        }
    }

    #[test]
    fn each_worker_metric_is_the_one_the_monitor_oneuptime_page_lists() {
        let mut rows = page_rows("worker.");
        rows.extend(page_rows("queue."));
        assert_eq!(rows, defined_rows(&worker::ALL));
        for metric in worker::ALL {
            assert_eq!(
                metric.kind == MetricKind::Histogram,
                !metric.bounds.is_empty(),
                "{}",
                metric.name
            );
        }
    }

    #[test]
    fn each_monitor_oneuptime_page_says_what_this_release_leaves_out_of_the_worker_metrics() {
        for (language, note) in notes_before_each_table("| `worker.job.count`") {
            for metric in worker::ALL {
                let named = note.contains(&format!("`{}`", metric.name));
                let left_out = worker::NOT_RECORDED
                    .iter()
                    .any(|not_recorded| not_recorded.name == metric.name);
                assert_eq!(named, left_out, "{language}: {}\n{note}", metric.name);
            }
            // Nor does the backlog alert, which reads `queue.size`, say it is not recorded.
            assert!(
                !page_text(&language).contains("does not record `queue.size`"),
                "{language}"
            );
        }
    }

    fn every_metric() -> Vec<&'static Metric> {
        http::ALL
            .iter()
            .chain(worker::ALL.iter())
            .chain(cron::ALL.iter())
            .chain(database::ALL.iter())
            .chain(health::ALL.iter())
            .chain(telemetry_ingest::ALL.iter())
            .chain(automation::ALL.iter())
            .chain(access::ALL.iter())
            .chain(cache::ALL.iter())
            .chain(realtime::ALL.iter())
            .chain(notification::ALL.iter())
            .chain(probe::ALL.iter())
            .chain(process::ALL.iter())
            .copied()
            .collect()
    }

    /// Those this release records: none a table's list says it leaves out.
    fn recorded_metrics() -> Vec<&'static Metric> {
        let left_out: BTreeSet<&str> = cache::NO_COUNTERPART
            .iter()
            .chain(telemetry_ingest::NO_COUNTERPART.iter())
            .chain(notification::NO_COUNTERPART.iter())
            .chain(realtime::NO_COUNTERPART.iter())
            .map(|metric| metric.name)
            .collect();
        let mut metrics = every_metric();
        metrics.retain(|metric| !left_out.contains(metric.name));
        metrics
    }

    /// The metrics a PromQL query in `text` reads: each name before a `{` or a `[`, and the one
    /// Grafana's `label_values` takes.
    fn metrics_read_in(text: &str) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for (at, _) in text.match_indices(['{', '[', ',']) {
            let before = &text[..at];
            let start = before
                .rfind(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .map_or(0, |last| last + 1);
            let (rest, name) = before.split_at(start);
            if !name.contains('_')
                || (text[at..].starts_with(',') && !rest.ends_with("label_values("))
            {
                continue;
            }
            names.insert(name.to_string());
        }
        names
    }

    fn repository_file(path: &str) -> String {
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../..")
            .join(path);
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        assert!(!text.is_empty(), "{} is not readable", file.display());
        text
    }

    #[test]
    fn what_the_shipped_dashboards_and_alerts_read_is_recorded() {
        let metrics = recorded_metrics();
        let scraped: BTreeSet<String> = metrics
            .iter()
            .flat_map(|metric| {
                let name = prometheus_name(metric.name);
                match metric.kind {
                    MetricKind::Counter => vec![format!("{name}_total")],
                    MetricKind::UpDownCounter | MetricKind::Gauge => vec![name],
                    MetricKind::Histogram => ["bucket", "sum", "count"]
                        .iter()
                        .map(|suffix| format!("{name}_{suffix}"))
                        .collect(),
                }
            })
            .collect();
        for (file, reads_at_least) in [
            (
                "HelmChart/Public/oneuptime/files/grafana-dashboard.json",
                15,
            ),
            ("HelmChart/Public/oneuptime/files/prometheus-rules.yaml", 6),
            (
                "rust/crates/ou-admin/src/admin_self_monitoring/starter_monitors.json",
                5,
            ),
            (
                "packages/App/FeatureSet/Docs/Content/en/self-hosted/monitor-oneuptime.md",
                6,
            ),
        ] {
            let queries: String = repository_file(file)
                .lines()
                .filter(|line| !file.contains("starter") || line.contains("\"promQLQuery\": "))
                .map(|line| format!("{line}\n"))
                .collect();
            let read = metrics_read_in(&queries);
            assert!(read.len() >= reads_at_least, "{file}: {read:?}");
            let missing: Vec<&String> = read.difference(&scraped).collect();
            assert!(missing.is_empty(), "{file}: {missing:?}");
        }

        // The dashboard of the project that watches this OneUptime.
        let templates: Value = serde_json::from_str(&repository_file(
            "rust/crates/ou-model-hooks/src/dashboard_templates.json",
        ))
        .unwrap_or_default();
        let mut asked = 0;
        for widget in templates["OneUptime"]["components"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let query = &widget["arguments"]["metricQueryConfig"]["metricQueryData"];
            let Some(name) = query["filterData"]["metricName"].as_str() else {
                continue;
            };
            asked += 1;
            let metric = metrics.iter().find(|metric| metric.name == name);
            assert!(metric.is_some(), "{name}: {widget}");
            let recorded_with = metric.map(|metric| metric.attributes).unwrap_or_default();
            let filtered = query["filterData"]["attributes"].as_object();
            let grouped = query["groupByAttributeKeys"].as_array();
            for key in filtered
                .into_iter()
                .flat_map(|filters| filters.keys().map(String::as_str))
                .chain(grouped.into_iter().flatten().filter_map(Value::as_str))
                .filter(|key| !key.starts_with("resource."))
            {
                assert!(recorded_with.contains(&key), "{name} has no {key}");
            }
        }
        assert!(asked >= 15, "{asked}");
    }

    #[test]
    fn each_process_metric_is_the_one_the_monitor_oneuptime_page_lists() {
        assert_eq!(rows_under("### Processes"), defined_rows(&process::ALL));
        // Each language's page names those only a Node.js server recorded, which people may watch.
        let ended = [
            "memory.heap.used",
            "memory.heap.total",
            "memory.heap.limit",
            "memory.heap.utilization",
            "memory.external",
            "memory.array_buffers",
            "gc.duration",
            "active_resources",
        ];
        let first_row = format!("| `{}`", process::EVENT_LOOP_LAG.name);
        for (language, note) in notes_before_each_table(&first_row) {
            for name in ended {
                let name = format!("`process.runtime.nodejs.{name}`");
                assert!(note.contains(&name), "{language}: {name}");
            }
        }
    }

    #[test]
    fn this_release_records_each_table_of_the_monitor_oneuptime_page() {
        let text = page_text("en");
        let recorded: BTreeSet<&str> = recorded_metrics()
            .iter()
            .map(|metric| metric.name)
            .collect();
        let headings: Vec<&str> = text
            .split("\n## The metrics\n")
            .nth(1)
            .and_then(|after| after.split("\n## ").next())
            .unwrap_or_default()
            .lines()
            .filter(|line| line.starts_with("### "))
            .collect();
        assert!(headings.len() >= 12, "{headings:?}");
        for heading in headings {
            assert!(
                rows_under(heading)
                    .iter()
                    .any(|(name, ..)| recorded.contains(name.as_str())),
                "{heading}"
            );
        }
        assert!(text.contains("\nThis release records all of them, "));
    }

    #[test]
    fn each_telemetry_ingestion_metric_is_the_one_the_monitor_oneuptime_page_lists() {
        assert_eq!(
            rows_under("### Telemetry ingestion"),
            defined_rows(&telemetry_ingest::ALL)
        );
        for metric in telemetry_ingest::ALL {
            assert_eq!(
                metric.kind == MetricKind::Histogram,
                !metric.bounds.is_empty(),
                "{}",
                metric.name
            );
        }
    }

    #[test]
    fn each_monitor_oneuptime_page_says_what_this_release_leaves_out_of_telemetry_ingestion() {
        for (language, note) in notes_before_each_table("| `telemetry.ingest.request.count`") {
            for metric in telemetry_ingest::ALL {
                let named = note.contains(&format!("`{}`", metric.name));
                let left_out = telemetry_ingest::NOT_RECORDED
                    .iter()
                    .chain(telemetry_ingest::NO_COUNTERPART.iter())
                    .any(|not_recorded| not_recorded.name == metric.name);
                assert_eq!(named, left_out, "{language}: {}\n{note}", metric.name);
            }
        }
    }

    /// People write alerts from these rows, so a value that is counted and not named stays unseen.
    #[test]
    fn each_monitor_oneuptime_page_names_what_a_replay_chunk_is_counted_under() {
        for language in languages_of("self-hosted/monitor-oneuptime.md") {
            let text = page_text(&language);
            let row = |name: &str| {
                let starts = format!("| `{name}` |");
                let row = text.lines().find(|line| line.starts_with(&starts));
                row.unwrap_or_default().to_string()
            };
            let counted = row(telemetry_ingest::REQUEST_COUNT.name);
            for outcome in ["accepted", "refused", "rejected", "error", "dropped"] {
                assert!(
                    counted.contains(&format!("`{outcome}`")),
                    "{language}: {outcome} {counted}"
                );
            }
            for metric in [
                &telemetry_ingest::REQUEST_COUNT,
                &telemetry_ingest::REQUEST_DURATION,
            ] {
                let row = row(metric.name);
                for attribute in metric.attributes {
                    let named = row.contains(&format!("`{attribute}`"));
                    assert!(named, "{language}: {attribute} {row}");
                }
            }
        }
    }

    #[test]
    fn a_request_taken_in_is_counted_by_its_route_and_outcome_with_its_payload() {
        let route = telemetry_ingest::IngestRoute::new("profiles", "pyroscope");
        telemetry_ingest::record_request(route, "accepted", 12.0, 2048);
        telemetry_ingest::record_request(route, "rejected", -3.0, 0);
        let surface = [
            ("telemetry.signal", "profiles"),
            ("telemetry.surface", "pyroscope"),
        ];
        let outcome = |outcome: &'static str| {
            [
                ("telemetry.signal", "profiles"),
                ("telemetry.surface", "pyroscope"),
                ("outcome", outcome),
            ]
        };
        assert_eq!(
            telemetry_ingest::REQUEST_COUNT.sum_of(&outcome("accepted")),
            1.0
        );
        assert_eq!(
            telemetry_ingest::REQUEST_COUNT.sum_of(&outcome("rejected")),
            1.0
        );
        assert_eq!(
            telemetry_ingest::REQUEST_DURATION.count_of(&outcome("rejected")),
            1
        );
        // A refusal with no payload measures none.
        assert_eq!(telemetry_ingest::REQUEST_PAYLOAD_SIZE.count_of(&surface), 1);
        assert_eq!(telemetry_ingest::BYTES.sum_of(&surface), 2048.0);
        telemetry_ingest::MQTT_ACTIVE_CONNECTIONS.add(1.0, &[]);
        telemetry_ingest::MQTT_ACTIVE_CONNECTIONS.add(1.0, &[]);
        telemetry_ingest::MQTT_ACTIVE_CONNECTIONS.add(-1.0, &[]);
        assert_eq!(telemetry_ingest::MQTT_ACTIVE_CONNECTIONS.sum_of(&[]), 1.0);
    }

    #[test]
    fn each_workflow_runbook_and_ai_metric_is_the_one_the_monitor_oneuptime_page_lists() {
        assert_eq!(
            rows_under("### Workflows, runbooks, the runner and AI"),
            defined_rows(&automation::ALL)
        );
        for metric in automation::ALL {
            assert_eq!(
                metric.kind == MetricKind::Histogram,
                !metric.bounds.is_empty(),
                "{}",
                metric.name
            );
        }
    }

    #[test]
    fn each_monitor_oneuptime_page_says_what_this_release_leaves_out_of_workflows_and_ai() {
        for (language, note) in notes_before_each_table("| `oneuptime.workflow.run.count`") {
            for metric in automation::ALL {
                let named = note.contains(&format!("`{}`", metric.name));
                let left_out = automation::NOT_RECORDED
                    .iter()
                    .any(|not_recorded| not_recorded.name == metric.name);
                assert_eq!(named, left_out, "{language}: {}\n{note}", metric.name);
            }
            if automation::NOT_RECORDED.is_empty() {
                for leaves_out in ["This release", "not yet"] {
                    assert!(!note.contains(leaves_out), "{language}: {note}");
                }
            }
        }
    }

    #[test]
    fn runner_job_helpers_track_active_count_and_duration_and_every_table_is_recorded() {
        assert!(http::NOT_RECORDED.is_empty());
        assert!(worker::NOT_RECORDED.is_empty());
        assert!(database::NOT_RECORDED.is_empty());
        assert!(health::NOT_RECORDED.is_empty());
        assert!(telemetry_ingest::NOT_RECORDED.is_empty());
        assert!(automation::NOT_RECORDED.is_empty());
        assert!(access::NOT_RECORDED.is_empty());
        assert!(cache::NOT_RECORDED.is_empty());
        assert!(realtime::NOT_RECORDED.is_empty());
        assert!(notification::NOT_RECORDED.is_empty());
        assert!(probe::NOT_RECORDED.is_empty());

        let active_before = automation::RUNNER_JOB_ACTIVE.sum_of(&[("job.kind", "runbook")]);
        {
            let _guard = automation::start_runner_job(automation::RunnerJobKind::Runbook);
            assert_eq!(
                automation::RUNNER_JOB_ACTIVE.sum_of(&[("job.kind", "runbook")]),
                active_before + 1.0
            );
        }
        assert_eq!(
            automation::RUNNER_JOB_ACTIVE.sum_of(&[("job.kind", "runbook")]),
            active_before
        );

        let count_before = automation::RUNNER_JOB_COUNT.sum_of(&[
            ("job.kind", "code_fix"),
            ("job.subtype", "FixException"),
            ("outcome", "no_fix_found"),
        ]);
        let dur_before = automation::RUNNER_JOB_DURATION.count_of(&[
            ("job.kind", "code_fix"),
            ("job.subtype", "FixException"),
            ("outcome", "no_fix_found"),
        ]);
        automation::record_runner_job(
            automation::RunnerJobKind::CodeFix,
            "FixException",
            "no_fix_found",
            125.5,
        );
        assert_eq!(
            automation::RUNNER_JOB_COUNT.sum_of(&[
                ("job.kind", "code_fix"),
                ("job.subtype", "FixException"),
                ("outcome", "no_fix_found"),
            ]),
            count_before + 1.0
        );
        assert_eq!(
            automation::RUNNER_JOB_DURATION.count_of(&[
                ("job.kind", "code_fix"),
                ("job.subtype", "FixException"),
                ("outcome", "no_fix_found"),
            ]),
            dur_before + 1
        );
    }

    #[test]
    fn each_sign_in_limit_billing_and_integration_metric_is_the_one_the_monitor_oneuptime_page_lists(
    ) {
        assert_eq!(
            rows_under("### Sign-ins, limits, billing and integrations"),
            defined_rows(&access::ALL)
        );
        for metric in access::ALL {
            assert_eq!(
                metric.kind == MetricKind::Histogram,
                !metric.bounds.is_empty(),
                "{}",
                metric.name
            );
        }
    }

    #[test]
    fn each_monitor_oneuptime_page_says_what_this_release_leaves_out_of_sign_ins_and_billing() {
        for (language, note) in notes_before_each_table("| `oneuptime.auth.attempt.count`") {
            for metric in access::ALL {
                let named = note.contains(&format!("`{}`", metric.name));
                let left_out = access::NOT_RECORDED
                    .iter()
                    .any(|not_recorded| not_recorded.name == metric.name);
                assert_eq!(named, left_out, "{language}: {}\n{note}", metric.name);
            }
            if access::NOT_RECORDED.is_empty() {
                for leaves_out in ["This release", "not yet"] {
                    assert!(!note.contains(leaves_out), "{language}: {note}");
                }
            }
        }
    }

    #[test]
    fn each_valkey_cache_and_lock_metric_is_the_one_the_monitor_oneuptime_page_lists() {
        assert_eq!(
            rows_under("### Valkey, caches and locks"),
            defined_rows(&cache::ALL)
        );
        for metric in cache::ALL {
            assert_eq!(
                metric.kind == MetricKind::Histogram,
                !metric.bounds.is_empty(),
                "{}",
                metric.name
            );
        }
    }

    #[test]
    fn each_monitor_oneuptime_page_says_what_this_release_leaves_out_of_valkey_and_locks() {
        for (language, note) in notes_before_each_table("| `oneuptime.redis.reconnect.count`") {
            for metric in cache::ALL {
                let named = note.contains(&format!("`{}`", metric.name));
                let left_out = cache::NOT_RECORDED
                    .iter()
                    .chain(cache::NO_COUNTERPART.iter())
                    .any(|not_recorded| not_recorded.name == metric.name);
                assert_eq!(named, left_out, "{language}: {}\n{note}", metric.name);
            }
        }
    }

    #[test]
    fn valkey_its_lookups_and_its_locks_are_counted_as_node_counted_them() {
        cache::count_valkey_reconnect("primary");
        assert_eq!(
            cache::REDIS_RECONNECT_COUNT.sum_of(&[("redis.client", "primary")]),
            1.0
        );
        cache::observe_valkey_connection("primary", || true);
        assert_eq!(
            cache::REDIS_CONNECTED.read_now(),
            vec![(
                1.0,
                vec![("redis.client".to_string(), "primary".to_string())]
            )]
        );

        cache::count_shared_cache_lookups(cache::CacheOutcome::Hit, 3);
        cache::count_shared_cache_lookups(cache::CacheOutcome::Miss, 0);
        let lookups = |outcome: &str| {
            cache::CACHE_REQUEST_COUNT.sum_of(&[("cache.tier", "redis"), ("outcome", outcome)])
        };
        assert_eq!(lookups("hit"), 3.0);
        assert_eq!(lookups("miss"), 0.0);

        // A namespace that names a project is one series for all of them; a long one is cut.
        assert_eq!(cache::semaphore_namespace(""), "dynamic");
        assert_eq!(
            cache::semaphore_namespace("project-5F1C1B9E-6A0E-4A8E-9D55-0B6C8A3E2F10-sync"),
            "dynamic"
        );
        assert_eq!(cache::semaphore_namespace("5f1c1b9e-6a0e"), "5f1c1b9e-6a0e");
        assert_eq!(cache::semaphore_namespace(&"n".repeat(80)), "n".repeat(64));

        cache::record_semaphore_acquire(
            cache::SemaphoreKind::Lock,
            "cron",
            cache::SemaphoreOutcome::Acquired,
            12.0,
        );
        cache::record_semaphore_acquire(
            cache::SemaphoreKind::Permit,
            "cron",
            cache::SemaphoreOutcome::Timeout,
            -1.0,
        );
        cache::count_semaphore_lock_lost(cache::SemaphoreKind::Lock, "cron");
        let acquired = [
            ("semaphore.kind", "lock"),
            ("semaphore.namespace", "cron"),
            ("outcome", "acquired"),
        ];
        let timed_out = [
            ("semaphore.kind", "permit"),
            ("semaphore.namespace", "cron"),
            ("outcome", "timeout"),
        ];
        assert_eq!(cache::SEMAPHORE_ACQUIRE_COUNT.sum_of(&acquired), 1.0);
        assert_eq!(cache::SEMAPHORE_ACQUIRE_DURATION.sum_of(&acquired), 12.0);
        assert_eq!(cache::SEMAPHORE_ACQUIRE_DURATION.sum_of(&timed_out), 0.0);
        assert_eq!(cache::SEMAPHORE_ACQUIRE_DURATION.count_of(&timed_out), 1);
        assert_eq!(
            cache::SEMAPHORE_LOCK_LOST_COUNT
                .sum_of(&[("semaphore.kind", "lock"), ("semaphore.namespace", "cron")]),
            1.0
        );
    }

    #[test]
    fn each_live_updates_metric_is_the_one_the_monitor_oneuptime_page_lists() {
        assert_eq!(rows_under("### Live updates"), defined_rows(&realtime::ALL));
        for metric in realtime::ALL {
            assert_eq!(
                metric.kind == MetricKind::Histogram,
                !metric.bounds.is_empty(),
                "{}",
                metric.name
            );
        }
    }

    #[test]
    fn each_notification_metric_is_the_one_the_monitor_oneuptime_page_lists() {
        assert_eq!(
            rows_under("### Notifications and on-call"),
            defined_rows(&notification::ALL)
        );
        for metric in notification::ALL {
            assert_eq!(
                metric.kind == MetricKind::Histogram,
                !metric.bounds.is_empty(),
                "{}",
                metric.name
            );
        }
    }

    #[test]
    fn a_policy_run_that_never_started_and_a_maintenance_move_that_failed_are_counted() {
        notification::count_policy_start_failure(true, Some(notification::TriggerType::Alert));
        notification::count_policy_start_failure(false, None);
        assert_eq!(
            notification::ON_CALL_POLICY_START_FAILURE_COUNT.sum_of(&[
                ("on_call.page.role", "observer"),
                ("notification.trigger.type", "alert"),
            ]),
            1.0
        );
        assert_eq!(
            notification::ON_CALL_POLICY_START_FAILURE_COUNT
                .sum_of(&[("on_call.page.role", "responder")]),
            1.0
        );
        notification::count_shift_reminder(notification::ShiftReminderOutcome::CatchUpSent);
        assert_eq!(
            notification::ON_CALL_SHIFT_REMINDERS
                .sum_of(&[("oneuptime.oncall_shift_reminder.outcome", "catch_up_sent")]),
            1.0
        );
        notification::record_calendar_render("schedule", std::time::Duration::from_millis(40), 12);
        let schedule = [("oneuptime.oncall_calendar.feed_kind", "schedule")];
        assert_eq!(
            notification::ON_CALL_CALENDAR_RENDER_DURATION.sum_of(&schedule),
            40.0
        );
        assert_eq!(
            notification::ON_CALL_CALENDAR_RENDER_EVENTS.sum_of(&schedule),
            12.0
        );
        notification::count_maintenance_state_change_failure(false);
        assert_eq!(
            notification::SCHEDULED_MAINTENANCE_STATE_CHANGE_FAILURE_COUNT
                .sum_of(&[("scheduled_maintenance.state_change", "ended")]),
            1.0
        );
    }

    #[test]
    fn a_record_that_notifies_people_is_counted_by_its_kind_source_and_monitor_type() {
        notification::count_trigger(
            notification::TriggerType::Alert,
            true,
            Some(" Incoming Request "),
        );
        notification::count_trigger(notification::TriggerType::IncidentEpisode, false, None);
        notification::count_trigger(notification::TriggerType::IncidentEpisode, false, Some(""));
        assert_eq!(
            notification::TRIGGER_COUNT.sum_of(&[
                ("notification.trigger.type", "alert"),
                ("notification.trigger.source", "automatic"),
                ("monitor.type", "Incoming Request"),
            ]),
            1.0
        );
        assert_eq!(
            notification::TRIGGER_COUNT.sum_of(&[
                ("notification.trigger.type", "incident_episode"),
                ("notification.trigger.source", "manual"),
            ]),
            2.0
        );
    }

    #[test]
    fn on_call_time_to_send_and_send_lag_record_with_clamping_and_custom_channel() {
        notification::record_time_to_send(
            "sms",
            notification::PageStartKind::MonitorDataReceived,
            Some(notification::TriggerType::Incident),
            None,
            1_250.0,
        );
        notification::record_time_to_send(
            "custom_channel",
            notification::PageStartKind::PageStarted,
            None,
            Some(("cc-tts", Some("Ops Pager"))),
            -40.0,
        );
        notification::record_time_to_send(
            "sms",
            notification::PageStartKind::RecordCreated,
            Some(notification::TriggerType::Alert),
            None,
            f64::NAN,
        );
        let sms_tts = [
            ("notification.channel", "sms"),
            ("notification.page.start", "monitor_data_received"),
            ("notification.trigger.type", "incident"),
        ];
        assert_eq!(notification::TIME_TO_SEND.count_of(&sms_tts), 1);
        assert_eq!(notification::TIME_TO_SEND.sum_of(&sms_tts), 1_250.0);
        let custom_tts = [
            ("notification.channel", "custom_channel"),
            ("notification.page.start", "page_started"),
            ("notification.custom_channel.id", "cc-tts"),
            ("notification.custom_channel.name", "Ops Pager"),
        ];
        assert_eq!(notification::TIME_TO_SEND.count_of(&custom_tts), 1);
        assert_eq!(notification::TIME_TO_SEND.sum_of(&custom_tts), 0.0);
        assert_eq!(
            notification::TIME_TO_SEND.count_of(&[
                ("notification.channel", "sms"),
                ("notification.page.start", "record_created"),
                ("notification.trigger.type", "alert"),
            ]),
            0
        );

        notification::record_send_lag(
            "push",
            notification::SendSchedule::Repeat,
            Some(notification::TriggerType::AlertEpisode),
            None,
            18_500.0,
        );
        notification::record_send_lag(
            "custom_channel",
            notification::SendSchedule::PolicyRepeat,
            Some(notification::TriggerType::IncidentEpisode),
            Some(("cc-lag", Some("Bridge"))),
            -12.0,
        );
        notification::record_send_lag(
            "email",
            notification::SendSchedule::RuleWait,
            Some(notification::TriggerType::Incident),
            None,
            f64::INFINITY,
        );
        let push_lag = [
            ("notification.channel", "push"),
            ("notification.schedule", "repeat"),
            ("notification.trigger.type", "alert_episode"),
        ];
        assert_eq!(notification::SEND_LAG.count_of(&push_lag), 1);
        assert_eq!(notification::SEND_LAG.sum_of(&push_lag), 18_500.0);
        let custom_lag = [
            ("notification.channel", "custom_channel"),
            ("notification.schedule", "policy_repeat"),
            ("notification.trigger.type", "incident_episode"),
            ("notification.custom_channel.id", "cc-lag"),
            ("notification.custom_channel.name", "Bridge"),
        ];
        assert_eq!(notification::SEND_LAG.count_of(&custom_lag), 1);
        assert_eq!(notification::SEND_LAG.sum_of(&custom_lag), 0.0);
        assert_eq!(
            notification::SEND_LAG.count_of(&[
                ("notification.channel", "email"),
                ("notification.schedule", "rule_wait"),
                ("notification.trigger.type", "incident"),
            ]),
            0
        );
    }

    #[test]
    fn each_notification_delivery_metrics_page_says_what_this_release_leaves_out() {
        for (language, note) in notes_before_each_table_on(
            "self-hosted/notification-delivery-metrics.md",
            "| `notification.trigger.count`",
        ) {
            for metric in notification::ALL
                .iter()
                .filter(|metric| metric.name.starts_with("notification."))
            {
                let named = note.contains(&format!("`{}`", metric.name));
                let left_out = notification::NOT_RECORDED
                    .iter()
                    .any(|not_recorded| not_recorded.name == metric.name);
                assert_eq!(named, left_out, "{language}: {}\n{note}", metric.name);
            }
        }
    }

    #[test]
    fn each_monitor_oneuptime_page_says_what_this_release_leaves_out_of_notifications() {
        for (language, note) in notes_before_each_table("| `notification.trigger.count`") {
            for metric in notification::ALL {
                let named = note.contains(&format!("`{}`", metric.name));
                let left_out = notification::NOT_RECORDED
                    .iter()
                    .chain(notification::NO_COUNTERPART.iter())
                    .any(|not_recorded| not_recorded.name == metric.name);
                assert_eq!(named, left_out, "{language}: {}\n{note}", metric.name);
            }
        }
    }

    #[test]
    fn each_monitor_oneuptime_page_says_what_this_release_leaves_out_of_live_updates() {
        for (language, note) in notes_before_each_table("| `oneuptime.realtime.connections.active`")
        {
            for metric in realtime::ALL {
                let named = note.contains(&format!("`{}`", metric.name));
                let left_out = realtime::NOT_RECORDED
                    .iter()
                    .chain(realtime::NO_COUNTERPART.iter())
                    .any(|not_recorded| not_recorded.name == metric.name);
                assert_eq!(named, left_out, "{language}: {}\n{note}", metric.name);
            }
        }
    }

    #[test]
    fn the_pages_live_updates_hold_and_what_they_are_told_are_counted_as_node_counted_them() {
        realtime::observe_live_updates(|| {
            Some(realtime::LiveUpdatesNow {
                connections: 3,
                rooms: 2,
                pending_events: 7,
            })
        });
        assert_eq!(
            realtime::CONNECTIONS_ACTIVE.read_now(),
            vec![(3.0, Vec::new())]
        );
        assert_eq!(realtime::ROOMS_ACTIVE.read_now(), vec![(2.0, Vec::new())]);
        assert_eq!(realtime::PENDING_EVENTS.read_now(), vec![(7.0, Vec::new())]);
        // Once there is nothing to read, nothing is sent.
        realtime::observe_live_updates(|| None);
        assert!(realtime::CONNECTIONS_ACTIVE.read_now().is_empty());

        realtime::count_join("Joined");
        realtime::count_connection("polling");
        realtime::count_connection("upgraded");
        assert_eq!(
            realtime::JOIN_COUNT.sum_of(&[("oneuptime.realtime.outcome", "Joined")]),
            1.0
        );
        assert_eq!(
            realtime::CONNECTION_COUNT.sum_of(&[("oneuptime.realtime.transport", "upgraded")]),
            1.0
        );

        realtime::count_events("Incident", "Create", realtime::EventOutcome::Delivered, 4);
        realtime::count_events("Incident", "Create", realtime::EventOutcome::Dropped, 0);
        let events = |outcome: &str| {
            realtime::EVENT_COUNT.sum_of(&[
                ("oneuptime.realtime.table", "Incident"),
                ("oneuptime.realtime.event_type", "Create"),
                ("oneuptime.realtime.outcome", outcome),
            ])
        };
        assert_eq!(events("delivered"), 4.0);
        assert_eq!(events("dropped"), 0.0);
    }

    #[test]
    fn a_sign_in_and_a_rate_limits_refusal_are_counted_as_node_counted_them() {
        access::count_auth_attempt(access::AuthMethod::Password, 200);
        access::count_auth_attempt(access::AuthMethod::Password, 302);
        access::count_auth_attempt(access::AuthMethod::Password, 401);
        access::count_auth_attempt(access::AuthMethod::RefreshToken, 500);
        let attempts = |method: &str, outcome: &str| {
            access::AUTH_ATTEMPT_COUNT.sum_of(&[("auth.method", method), ("outcome", outcome)])
        };
        assert_eq!(attempts("password", "success"), 2.0);
        assert_eq!(attempts("password", "failure"), 1.0);
        assert_eq!(attempts("refresh_token", "failure"), 1.0);

        access::count_rate_limit_refusal(
            &"s".repeat(80),
            access::RateLimitGranularity::Ipv6Network,
        );
        access::count_rate_limit_refusal("", access::RateLimitGranularity::Fixed);
        access::count_rate_limit_unavailable();
        assert_eq!(
            access::RATE_LIMIT_REJECTED_COUNT.sum_of(&[
                ("rate_limit.scope", "s".repeat(64).as_str()),
                ("rate_limit.granularity", "ipv6_network"),
            ]),
            1.0
        );
        assert_eq!(
            access::RATE_LIMIT_REJECTED_COUNT.sum_of(&[
                ("rate_limit.scope", "unknown"),
                ("rate_limit.granularity", "fixed"),
            ]),
            1.0
        );
        assert_eq!(access::RATE_LIMIT_UNAVAILABLE_COUNT.sum_of(&[]), 1.0);
    }

    #[test]
    fn a_run_a_call_and_a_name_are_counted_as_node_counted_them() {
        automation::record(
            &automation::MCP_TOOL_CALL_COUNT,
            &automation::MCP_TOOL_CALL_DURATION,
            -5.0,
            &[("mcp.tool.name", "list_incidents"), ("outcome", "refused")],
        );
        let attributes = [("mcp.tool.name", "list_incidents"), ("outcome", "refused")];
        assert_eq!(automation::MCP_TOOL_CALL_COUNT.sum_of(&attributes), 1.0);
        assert_eq!(automation::MCP_TOOL_CALL_DURATION.count_of(&attributes), 1);
        assert_eq!(automation::MCP_TOOL_CALL_DURATION.sum_of(&attributes), 0.0);
        assert_eq!(automation::bounded_name("  "), "unknown");
        assert_eq!(automation::bounded_name(&"x".repeat(80)).len(), 64);
        assert_eq!(automation::bounded_name("http"), "http");
    }

    #[test]
    fn each_health_metric_is_the_one_the_monitor_oneuptime_page_lists() {
        assert_eq!(
            rows_under("### Health checks, logs and faults"),
            defined_rows(&health::ALL)
        );
        for metric in health::ALL {
            assert!(metric.bounds.is_empty(), "{}", metric.name);
        }
    }

    #[test]
    fn each_monitor_oneuptime_page_says_what_this_release_leaves_out_of_the_health_metrics() {
        for (language, note) in notes_before_each_table("| `status.check.success`") {
            for metric in health::ALL {
                let named = note.contains(&format!("`{}`", metric.name));
                let left_out = health::NOT_RECORDED
                    .iter()
                    .any(|not_recorded| not_recorded.name == metric.name);
                assert_eq!(named, left_out, "{language}: {}\n{note}", metric.name);
            }
            if health::NOT_RECORDED.is_empty() {
                for leaves_out in ["This release", "not yet"] {
                    assert!(!note.contains(leaves_out), "{language}: {note}");
                }
            }
        }
    }

    #[test]
    fn a_dependency_check_and_a_log_line_are_counted_by_what_the_page_names() {
        health::record_dependency_check(health::Dependency::AnalyticsDatabase, false);
        health::record_dependency_check(health::Dependency::GlobalCache, true);
        assert_eq!(
            health::DEPENDENCY_CHECK_COUNT
                .sum_of(&[("dependency", "analytics_database"), ("outcome", "failure"),]),
            1.0
        );
        assert_eq!(
            health::DEPENDENCY_CHECK_COUNT
                .sum_of(&[("dependency", "global_cache"), ("outcome", "success")]),
            1.0
        );
        assert_eq!(health::Dependency::Database.as_str(), "database");
        for (level, severity) in [
            (tracing::Level::ERROR, "error"),
            (tracing::Level::WARN, "warn"),
            (tracing::Level::INFO, "info"),
            (tracing::Level::DEBUG, "debug"),
            (tracing::Level::TRACE, "trace"),
        ] {
            let before = health::LOG_COUNT.sum_of(&[("severity", severity)]);
            health::record_log_line(&level);
            assert_eq!(
                health::LOG_COUNT.sum_of(&[("severity", severity)]) - before,
                1.0,
                "{severity}"
            );
        }
    }

    #[test]
    fn a_job_queued_is_counted_by_how_its_insert_went() {
        assert_eq!(
            worker::Enqueued::of_insert::<()>(&Ok(1)),
            worker::Enqueued::Enqueued
        );
        assert_eq!(
            worker::Enqueued::of_insert::<()>(&Ok(0)),
            worker::Enqueued::Deduplicated
        );
        assert_eq!(
            worker::Enqueued::of_insert(&Err("away")),
            worker::Enqueued::Error
        );
        worker::count_enqueue("Workflow", worker::Enqueued::Enqueued);
        worker::count_enqueue("Workflow", worker::Enqueued::Deduplicated);
        worker::count_enqueue("Workflow", worker::Enqueued::Enqueued);
        let counted = |outcome: &str| {
            worker::ENQUEUE_COUNT.sum_of(&[
                ("messaging.system", "bullmq"),
                ("messaging.destination.name", "Workflow"),
                ("outcome", outcome),
            ])
        };
        assert_eq!(counted("enqueued"), 2.0);
        assert_eq!(counted("deduplicated"), 1.0);
        assert_eq!(counted("error"), 0.0);
    }

    #[test]
    fn each_queue_is_reported_by_state_until_a_reading_leaves_it_out() {
        let sized = worker::QueueSizes {
            waiting: 3,
            active: 1,
            delayed: 2,
            scheduled: 4,
            failed: 5,
        };
        worker::set_queue_sizes(BTreeMap::from([
            ("Test:Sized".to_string(), sized),
            ("Test:Empty".to_string(), worker::QueueSizes::default()),
        ]));
        let text = prometheus_text();
        assert!(text.contains("# TYPE queue_size gauge\n"), "{text}");
        for (state, count) in sized.by_state() {
            assert!(
                text.contains(&format!(
                    "queue_size{{messaging_destination_name=\"Test:Sized\",messaging_system=\"bullmq\",state=\"{state}\"}} {count}\n"
                )),
                "{text}"
            );
        }
        // A queue with no job is reported too, at zero, as Node reported each queue it had.
        assert!(
            text.contains(
                "queue_size{messaging_destination_name=\"Test:Empty\",messaging_system=\"bullmq\",state=\"waiting\"} 0\n"
            ),
            "{text}"
        );
        let sent = exported("queue.size").unwrap_or_default();
        assert_eq!(
            sent["gauge"]["dataPoints"].as_array().map(Vec::len),
            Some(10)
        );
        assert_eq!(sent["unit"], "1");

        // A queue the last reading left out, as one that could not be read, is reported as
        // nothing rather than as its last size.
        worker::set_queue_sizes(BTreeMap::from([("Test:Sized".to_string(), sized)]));
        assert!(!prometheus_text().contains("Test:Empty"));
        worker::set_queue_sizes(BTreeMap::new());
        assert!(!prometheus_text().contains("queue_size{"));
        assert!(exported("queue.size").is_none());

        let mut sum = sized;
        sum.add(&sized);
        assert_eq!(sum.failed, 10);
        assert_eq!(sum.waiting, 6);
    }

    #[test]
    fn a_job_is_named_as_node_named_it_for_the_metrics() {
        let run = "0b5e6a3c-1f2d-4e5f-8a9b-0c1d2e3f4a5b";
        assert_eq!(worker::job_name("Workflow", run), "ExecuteWorkflow");
        assert_eq!(
            worker::job_name("Workflow", &format!("{run}-resume")),
            "ResumeWorkflow"
        );
        assert_eq!(
            worker::job_name("Workflow", &format!("{}-RESUME", run.to_uppercase())),
            "ResumeWorkflow"
        );
        assert_eq!(worker::job_name("Worker", run), "dynamic");
        assert_eq!(
            worker::job_name("Worker", "Incident:SendNotifications"),
            "Incident:SendNotifications"
        );
        assert_eq!(worker::job_name("Worker", ""), "unknown");
        assert_eq!(
            worker::job_name("Worker", "not-a-uuid-resume"),
            "not-a-uuid-resume"
        );
        assert_eq!(worker::job_name("Worker", "é-resume"), "é-resume");
        assert_eq!(worker::Outcome::Delayed.as_str(), "delayed");
    }

    #[test]
    fn each_cron_metric_is_the_one_the_monitor_oneuptime_page_lists() {
        assert_eq!(page_rows("oneuptime.cron."), defined_rows(&cron::ALL));
        for metric in cron::ALL {
            assert_eq!(
                metric.kind == MetricKind::Histogram,
                !metric.bounds.is_empty(),
                "{}",
                metric.name
            );
        }
    }

    /// With the probes' scheduled jobs counted too, no language's page says this release leaves
    /// a job out.
    #[test]
    fn no_monitor_oneuptime_page_says_a_scheduled_job_is_not_counted() {
        for (language, note) in notes_before_each_table("| `oneuptime.cron.run.count`") {
            for leaves_out in ["This release", "not yet"] {
                assert!(!note.contains(leaves_out), "{language}: {note}");
            }
        }
    }

    #[test]
    fn a_scheduled_run_is_counted_by_how_it_ended_and_a_skipped_one_has_no_duration() {
        let job = "Test:CronRuns";
        cron::record_run(
            job,
            cron::Runner::Timer,
            cron::Outcome::Success,
            Duration::from_millis(1500),
        );
        cron::record_run(
            job,
            cron::Runner::Timer,
            cron::Outcome::Error,
            Duration::from_millis(20),
        );
        cron::record_skipped_for_held_lock(job);
        let of = |runner: &'static str, outcome: &'static str| {
            [
                ("cron.job", job),
                ("cron.runner", runner),
                ("outcome", outcome),
            ]
        };
        assert_eq!(cron::RUN_COUNT.sum_of(&of("node_cron", "success")), 1.0);
        assert_eq!(
            cron::RUN_DURATION.sum_of(&of("node_cron", "success")),
            1500.0
        );
        assert_eq!(cron::RUN_COUNT.sum_of(&of("node_cron", "error")), 1.0);
        assert_eq!(cron::RUN_DURATION.count_of(&of("node_cron", "error")), 1);
        assert_eq!(cron::RUN_COUNT.sum_of(&of("bullmq", "skipped")), 1.0);
        assert_eq!(cron::RUN_DURATION.count_of(&of("bullmq", "skipped")), 0);
        assert_eq!(
            cron::SKIPPED_COUNT.sum_of(&[("cron.job", job), ("reason", "held_by_another_run")]),
            1.0
        );
        // Scraped as the page's alert reads it.
        let text = prometheus_text();
        assert!(
            text.contains(
                "oneuptime_cron_run_count_total{cron_job=\"Test:CronRuns\",cron_runner=\"node_cron\",outcome=\"error\"} 1\n"
            ),
            "{text}"
        );
    }

    #[test]
    fn each_probe_metric_is_the_one_the_monitor_oneuptime_page_lists() {
        let rows = page_rows("probe.");
        let defined: Vec<(String, String, String, Vec<String>)> = probe::ALL
            .iter()
            .map(|metric| {
                (
                    metric.name.to_string(),
                    metric.kind.page_name().to_string(),
                    metric.unit.to_string(),
                    metric
                        .attributes
                        .iter()
                        .map(|name| (*name).to_string())
                        .collect(),
                )
            })
            .collect();
        assert_eq!(rows, defined);
        for metric in probe::ALL {
            assert_eq!(
                metric.kind == MetricKind::Histogram,
                !metric.bounds.is_empty(),
                "{}",
                metric.name
            );
        }
    }

    #[test]
    fn each_monitor_oneuptime_page_says_what_this_release_leaves_out_of_the_probe_metrics() {
        let mut languages: Vec<String> = std::fs::read_dir(content_dir())
            .map(|entries| {
                entries
                    .flatten()
                    .filter(|entry| {
                        entry
                            .path()
                            .join("self-hosted/monitor-oneuptime.md")
                            .is_file()
                    })
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        languages.sort();
        assert!(languages.len() >= 17, "{languages:?}");
        for language in languages {
            let text = page_text(&language);
            let at = text
                .find("| `probe.monitor.check.count`")
                .unwrap_or_default();
            let before_table: Vec<&str> = text[..at]
                .lines()
                .rev()
                .skip_while(|line| line.starts_with('|') || line.trim().is_empty())
                .take(3)
                .collect();
            let note = before_table.join("\n");
            for metric in probe::NOT_RECORDED {
                assert!(
                    note.contains(&format!("`{}`", metric.name)),
                    "{language}: {}",
                    metric.name
                );
            }
            // With every probe metric recorded, and sent over OTLP by the probes and the
            // `app` servers alike, no page says this release leaves one out.
            if probe::NOT_RECORDED.is_empty() {
                for leaves_out in ["This release", "over OTLP yet", "does not record"] {
                    assert!(!note.contains(leaves_out), "{language}: {note}");
                }
            }
        }
    }

    #[tokio::test(start_paused = true)]
    async fn ee_access_and_otlp_log_queue_helpers_record_exact_attributes() {
        access::count_license_sync(access::LicenseSyncOutcome::Success);
        access::count_license_sync(access::LicenseSyncOutcome::DowngradeRefused);
        access::count_license_sync(access::LicenseSyncOutcome::Empty);
        access::count_license_sync(access::LicenseSyncOutcome::Error);
        assert!(access::LICENSE_SYNC_COUNT.sum_of(&[("outcome", "success")]) >= 1.0);
        assert!(access::LICENSE_SYNC_COUNT.sum_of(&[("outcome", "downgrade_refused")]) >= 1.0);
        assert!(access::LICENSE_SYNC_COUNT.sum_of(&[("outcome", "empty")]) >= 1.0);
        assert!(access::LICENSE_SYNC_COUNT.sum_of(&[("outcome", "error")]) >= 1.0);

        access::count_billing_webhook("invoice.paid", access::BillingWebhookOutcome::Processed);
        access::count_billing_webhook(" ", access::BillingWebhookOutcome::Ignored);
        access::count_billing_webhook(
            "customer.subscription.updated",
            access::BillingWebhookOutcome::Error,
        );
        assert!(
            access::BILLING_WEBHOOK_COUNT.sum_of(&[
                ("billing.event.type", "invoice.paid"),
                ("outcome", "processed")
            ]) >= 1.0
        );
        assert!(
            access::BILLING_WEBHOOK_COUNT
                .sum_of(&[("billing.event.type", "unknown"), ("outcome", "ignored")])
                >= 1.0
        );
        assert!(
            access::BILLING_WEBHOOK_COUNT.sum_of(&[
                ("billing.event.type", "customer.subscription.updated"),
                ("outcome", "error"),
            ]) >= 1.0
        );

        access::count_billing_metered_report("Logs", true);
        access::count_billing_metered_report("", false);
        assert!(
            access::BILLING_METERED_REPORT_COUNT
                .sum_of(&[("billing.product", "Logs"), ("outcome", "success")])
                >= 1.0
        );
        assert!(
            access::BILLING_METERED_REPORT_COUNT
                .sum_of(&[("billing.product", "unknown"), ("outcome", "error")])
                >= 1.0
        );

        access::count_billing_metered_report_pass_started();
        access::record_billing_metered_report_pass_finished(42.5);
        access::set_billing_metered_report_pass_projects_left(7);
        assert!(access::BILLING_METERED_REPORT_PASS_COUNT.sum_of(&[("event", "started")]) >= 1.0);
        assert!(access::BILLING_METERED_REPORT_PASS_COUNT.sum_of(&[("event", "finished")]) >= 1.0);
        assert!(access::BILLING_METERED_REPORT_PASS_DURATION.count_of(&[]) >= 1);
        assert_eq!(
            access::BILLING_METERED_REPORT_PASS_PROJECTS_LEFT.read_now(),
            vec![(7.0, Vec::new())]
        );
        // The next run, an hour later, may be another server's: its count is the one that holds.
        for (minutes, left) in [(65, vec![(7.0, Vec::new())]), (10, Vec::new())] {
            tokio::time::advance(std::time::Duration::from_secs(minutes * 60)).await;
            assert_eq!(
                access::BILLING_METERED_REPORT_PASS_PROJECTS_LEFT.read_now(),
                left
            );
        }

        access::count_marketplace_usage_report(
            "AWS",
            access::MarketplaceUsageReportOutcome::Accepted,
        );
        access::count_marketplace_usage_report(
            "Azure",
            access::MarketplaceUsageReportOutcome::Expired,
        );
        access::count_marketplace_usage_report("GCP", access::MarketplaceUsageReportOutcome::Retry);
        access::count_marketplace_usage_report("", access::MarketplaceUsageReportOutcome::Failed);
        assert!(
            access::MARKETPLACE_USAGE_REPORT_COUNT
                .sum_of(&[("marketplace.provider", "AWS"), ("outcome", "accepted")])
                >= 1.0
        );
        assert!(
            access::MARKETPLACE_USAGE_REPORT_COUNT
                .sum_of(&[("marketplace.provider", "Azure"), ("outcome", "expired")])
                >= 1.0
        );
        assert!(
            access::MARKETPLACE_USAGE_REPORT_COUNT
                .sum_of(&[("marketplace.provider", "GCP"), ("outcome", "retry")])
                >= 1.0
        );
        assert!(
            access::MARKETPLACE_USAGE_REPORT_COUNT
                .sum_of(&[("marketplace.provider", "unknown"), ("outcome", "failed")])
                >= 1.0
        );

        health::record_log_processed(3, None);
        health::record_log_processed(2, Some("queue_full"));
        health::record_log_processed(4, Some("export_failed"));
        health::record_log_processed(0, None);
        assert!(health::LOG_PROCESSED.sum_of(&[]) >= 3.0);
        assert!(health::LOG_PROCESSED.sum_of(&[("error.type", "queue_full")]) >= 2.0);
        assert!(health::LOG_PROCESSED.sum_of(&[("error.type", "export_failed")]) >= 4.0);

        health::observe_log_export_queue(|| Some((5, 16_384)));
        assert_eq!(health::LOG_QUEUE_SIZE.read_now(), vec![(5.0, Vec::new())]);
        assert_eq!(
            health::LOG_QUEUE_CAPACITY.read_now(),
            vec![(16_384.0, Vec::new())]
        );
        health::observe_log_export_queue(|| None);
        assert!(health::LOG_QUEUE_SIZE.read_now().is_empty());
        assert!(health::LOG_QUEUE_CAPACITY.read_now().is_empty());
    }

    #[test]
    fn each_database_metric_is_the_one_the_monitor_oneuptime_page_lists() {
        assert_eq!(rows_under("### Databases"), defined_rows(&database::ALL));
        for metric in database::ALL {
            assert_eq!(
                metric.kind == MetricKind::Histogram,
                !metric.bounds.is_empty(),
                "{}",
                metric.name
            );
        }
    }

    #[test]
    fn each_monitor_oneuptime_page_says_what_this_release_leaves_out_of_databases() {
        for (language, note) in notes_before_each_table("| `db.client.operation.count`") {
            for metric in database::ALL {
                let named = note.contains(&format!("`{}`", metric.name));
                let left_out = database::NOT_RECORDED
                    .iter()
                    .any(|not_recorded| not_recorded.name == metric.name);
                assert_eq!(named, left_out, "{language}: {}\n{note}", metric.name);
            }
            if database::NOT_RECORDED.is_empty() {
                assert!(!note.contains("not yet"), "{language}: {note}");
            }
        }
    }

    #[test]
    fn database_http_client_fault_and_in_memory_cache_helpers_record_exact_attributes() {
        assert_eq!(
            database::summarize_sql_operation("SELECT * FROM \"Project\""),
            "SELECT"
        );
        assert_eq!(
            database::summarize_sql_operation("/* comment */ -- line\n  insert into t values (1)"),
            "INSERT"
        );
        assert_eq!(
            database::summarize_sql_operation(
                "WITH cte AS (SELECT 1 FROM \"A\") DELETE FROM \"B\" WHERE id = 1"
            ),
            "DELETE"
        );
        assert_eq!(
            database::summarize_sql_operation("START TRANSACTION ISOLATION LEVEL SERIALIZABLE"),
            "START TRANSACTION"
        );
        assert_eq!(database::summarize_sql_operation("   "), "UNKNOWN");

        database::record_operation(
            database::DbSystem::Postgres,
            "SELECT",
            database::DbPoolRole::Primary,
            true,
            std::time::Duration::from_millis(12),
        );
        let op_attrs = [
            ("db.system.name", "postgresql"),
            ("db.operation.name", "SELECT"),
            ("db.pool.role", "primary"),
            ("outcome", "success"),
        ];
        assert!(database::OPERATION_COUNT.sum_of(&op_attrs) >= 1.0);
        assert!(database::OPERATION_DURATION.count_of(&op_attrs) >= 1);

        database::record_error(
            database::DbSystem::Postgres,
            "UPDATE",
            database::DbPoolRole::Primary,
            "40P01",
        );
        database::record_lock_contention("40P01");
        database::record_lock_contention("23505");
        assert!(
            database::ERROR_COUNT.sum_of(&[
                ("db.system.name", "postgresql"),
                ("db.operation.name", "UPDATE"),
                ("db.pool.role", "primary"),
                ("error.type", "40P01"),
            ]) >= 1.0
        );
        assert!(
            database::LOCK_CONTENTION_COUNT.sum_of(&[
                ("db.system.name", "postgresql"),
                ("db.response.status_code", "40P01"),
            ]) >= 1.0
        );
        assert_eq!(
            database::LOCK_CONTENTION_COUNT.sum_of(&[
                ("db.system.name", "postgresql"),
                ("db.response.status_code", "23505"),
            ]),
            0.0
        );

        database::record_timeout(database::DbSystem::ClickHouse, "max_execution_time");
        assert!(
            database::TIMEOUT_COUNT.sum_of(&[
                ("db.system.name", "clickhouse"),
                ("reason", "max_execution_time"),
            ]) >= 1.0
        );

        database::record_read_replica_read(database::ReadReplicaOutcome::Replica);
        assert!(
            database::READ_REPLICA_READ_COUNT
                .sum_of(&[("db.system.name", "postgresql"), ("outcome", "replica"),])
                >= 1.0
        );

        database::observe_postgres_pools(|| {
            vec![database::PostgresPoolSnapshot {
                role: database::DbPoolRole::Primary,
                used: 3,
                idle: 7,
                pending: 2,
            }]
        });
        let pool_readings = database::CONNECTION_COUNT.read_now();
        assert!(pool_readings.iter().any(|(v, attrs)| {
            *v == 2.0
                && attrs
                    .iter()
                    .any(|(k, val)| k == "state" && val == "pending")
        }));

        database::observe_queue_job_connections(|| {
            Some(database::QueueJobConnectionsSnapshot {
                running: 4,
                waiting: 1,
            })
        });
        assert_eq!(
            database::QUEUE_JOB_CONNECTIONS_RUNNING.read_now(),
            vec![(4.0, Vec::new())]
        );
        assert_eq!(
            database::QUEUE_JOB_CONNECTIONS_WAITING.read_now(),
            vec![(1.0, Vec::new())]
        );

        http::record_client_request(
            "post",
            502,
            http::ClientTarget::External,
            "reqwest",
            std::time::Duration::from_millis(85),
        );
        http::record_client_request(
            "get",
            0,
            http::ClientTarget::Internal,
            "reqwest",
            std::time::Duration::from_millis(5),
        );
        assert!(
            http::CLIENT_REQUEST_COUNT.sum_of(&[
                ("http.request.method", "POST"),
                ("http.response.status_code", "502"),
                ("http.response.status_class", "5xx"),
                ("http.client.target", "external"),
                ("http.client.library", "reqwest"),
            ]) >= 1.0
        );
        assert!(
            http::CLIENT_REQUEST_COUNT.sum_of(&[
                ("http.request.method", "GET"),
                ("http.response.status_code", "0"),
                ("http.response.status_class", "error"),
                ("http.client.target", "internal"),
                ("http.client.library", "reqwest"),
            ]) >= 1.0
        );
        assert!(
            http::CLIENT_REQUEST_DURATION.count_of(&[
                ("http.request.method", "POST"),
                ("http.response.status_class", "5xx"),
                ("http.client.target", "external"),
                ("http.client.library", "reqwest"),
            ]) >= 1
        );

        cache::count_cache_lookups(cache::CacheTier::MemoryTtl, cache::CacheOutcome::Hit, 2);
        cache::count_cache_eviction(
            cache::CacheTier::MemoryLru,
            cache::EvictionReason::Oversized,
            1,
        );
        assert!(
            cache::CACHE_REQUEST_COUNT.sum_of(&[("cache.tier", "memory_ttl"), ("outcome", "hit")])
                >= 2.0
        );
        assert!(
            cache::CACHE_EVICTION_COUNT
                .sum_of(&[("cache.tier", "memory_lru"), ("reason", "oversized")])
                >= 1.0
        );

        health::record_fault(health::FaultClass::ExpectedDenial, "NotAuthorizedException");
        assert!(
            health::FAULT_COUNT.sum_of(&[
                ("error.class", "expected-denial"),
                ("error.type", "NotAuthorizedException"),
            ]) >= 1.0
        );
    }

    #[test]
    fn app_metrics_submodules_cover_enums_fallbacks_and_sql_summarizer() {
        // Core Metric kind guards & overflow bucket.
        static TEST_COUNTER: Metric = counter("test.counter", "{item}", &[], "desc");
        static TEST_UDC: Metric = up_down_counter("test.udc", "{item}", &[], "desc");
        static TEST_HIST: Metric = histogram("test.hist", "ms", &[], &[1.0, 10.0], "desc");
        static TEST_GAUGE: Metric = gauge("test.gauge", "{item}", &[], "desc");
        assert_eq!(TEST_COUNTER.kind, MetricKind::Counter);
        assert_eq!(TEST_UDC.kind, MetricKind::UpDownCounter);
        assert_eq!(TEST_HIST.kind, MetricKind::Histogram);
        assert_eq!(TEST_GAUGE.kind, MetricKind::Gauge);
        TEST_HIST.add(1.0, &[]); // ignored on histogram
        TEST_COUNTER.observe(Vec::new); // ignored on counter
        TEST_HIST.record(999.0, &[]); // falls into +Inf bucket
        assert!(TEST_HIST.count_of(&[]) >= 1);

        // Database enums, SQL verb catalog, comments, quoted escapes, and fallbacks.
        assert_eq!(database::DbPoolRole::Replica.as_str(), "replica");
        assert_eq!(database::SlowQueryCause::EventLoop.as_str(), "event_loop");
        assert_eq!(
            database::ReadReplicaOutcome::PrimaryRecentWrite.as_str(),
            "primary_recent_write"
        );
        assert_eq!(
            database::ReadReplicaOutcome::PrimaryReplicaBehind.as_str(),
            "primary_replica_behind"
        );
        assert_eq!(
            database::ReadReplicaOutcome::PrimaryMarksUnavailable.as_str(),
            "primary_marks_unavailable"
        );

        database::record_operation(
            database::DbSystem::Postgres,
            "   ",
            database::DbPoolRole::Replica,
            true,
            Duration::from_millis(2),
        );
        let multibyte_err = "é".repeat(120);
        database::record_error(
            database::DbSystem::Postgres,
            "   ",
            database::DbPoolRole::Primary,
            "   ",
        );
        database::record_error(
            database::DbSystem::Postgres,
            "SELECT",
            database::DbPoolRole::Primary,
            &multibyte_err,
        );
        database::record_timeout(database::DbSystem::Postgres, "   ");
        database::record_slow_query(
            database::DbSystem::Postgres,
            database::SlowQueryCause::EventLoop,
        );
        database::record_read_replica_read(database::ReadReplicaOutcome::PrimaryRecentWrite);

        let multibyte_sql = format!("/* {} */ SELECT 1", "é".repeat(33_000));
        assert_eq!(database::summarize_sql_operation(&multibyte_sql), "UNKNOWN");
        assert_eq!(database::summarize_sql_operation("START"), "START");
        assert_eq!(
            database::summarize_sql_operation("WITH a AS (SELECT 'it''s \\'ok') SELECT * FROM a"),
            "SELECT"
        );
        assert_eq!(
            database::summarize_sql_operation("WITH a AS (SELECT 1) INSERT INTO b VALUES (1)"),
            "INSERT"
        );
        assert_eq!(
            database::summarize_sql_operation("WITH a AS (SELECT 1) UPDATE b SET x = 1"),
            "UPDATE"
        );
        assert_eq!(
            database::summarize_sql_operation("WITH a AS (SELECT 1) MERGE INTO b"),
            "MERGE"
        );
        assert_eq!(
            database::summarize_sql_operation("WITH a AS (SELECT 1) VALUES (1)"),
            "WITH"
        );
        assert_eq!(
            database::summarize_sql_operation("WITH a AS (SELECT 'unterminated"),
            "WITH"
        );
        for (sql, expected) in [
            ("UPDATE t SET a = 1", "UPDATE"),
            ("DELETE FROM t", "DELETE"),
            ("MERGE INTO t", "MERGE"),
            ("CREATE TABLE t (a INT)", "CREATE"),
            ("ALTER TABLE t ADD COLUMN b INT", "ALTER"),
            ("DROP TABLE t", "DROP"),
            ("BEGIN", "BEGIN"),
            ("COMMIT", "COMMIT"),
            ("ROLLBACK", "ROLLBACK"),
            ("SHOW TABLES", "SHOW"),
            ("SET x = 1", "SET"),
            ("TRUNCATE t", "TRUNCATE"),
            ("COPY t FROM STDIN", "COPY"),
            ("EXPLAIN SELECT 1", "EXPLAIN"),
            ("OPTIMIZE TABLE t", "OPTIMIZE"),
            ("DESCRIBE t", "DESCRIBE"),
            ("DESC t", "DESCRIBE"),
            ("EXISTS TABLE t", "EXISTS"),
            ("SYSTEM RELOAD DICTIONARY", "SYSTEM"),
            ("VACUUM t", "UNKNOWN"),
        ] {
            assert_eq!(database::summarize_sql_operation(sql), expected, "{sql}");
        }

        // Realtime metrics.
        realtime::count_events("Incident", "create", realtime::EventOutcome::Enqueued, 1);
        realtime::count_events("Incident", "create", realtime::EventOutcome::Dropped, 1);
        for outcome in [
            realtime::BeforeWriteOutcome::NobodyCouldRead,
            realtime::BeforeWriteOutcome::SomeoneCouldRead,
            realtime::BeforeWriteOutcome::TimedOut,
            realtime::BeforeWriteOutcome::Failed,
        ] {
            realtime::record_before_write_decision(
                "Incident",
                "update",
                outcome,
                Duration::from_millis(5),
            );
        }
        realtime::count_before_write_decisions_skipped("Incident", "update", 0);
        realtime::count_before_write_decisions_skipped("Incident", "update", 3);

        // Notification enums & parsers.
        for raw in ["monitor_data_received", "record_created", "page_started"] {
            let parsed = notification::PageStartKind::parse(raw);
            assert_eq!(parsed.map(notification::PageStartKind::as_str), Some(raw));
        }
        assert_eq!(notification::PageStartKind::parse("bogus"), None);
        for raw in ["rule_wait", "repeat", "escalation", "policy_repeat"] {
            let parsed = notification::SendSchedule::parse(raw);
            assert_eq!(parsed.map(notification::SendSchedule::as_str), Some(raw));
        }
        assert_eq!(notification::SendSchedule::parse("bogus"), None);
        for outcome in [
            notification::ShiftReminderOutcome::Sent,
            notification::ShiftReminderOutcome::SkippedLate,
            notification::ShiftReminderOutcome::SkippedAlreadySent,
            notification::ShiftReminderOutcome::SkippedInFlight,
            notification::ShiftReminderOutcome::SkippedNoPolicy,
            notification::ShiftReminderOutcome::ClaimCollision,
            notification::ShiftReminderOutcome::ClaimRetry,
            notification::ShiftReminderOutcome::SendFailed,
            notification::ShiftReminderOutcome::MissingSettings,
            notification::ShiftReminderOutcome::CatchUpSent,
            notification::ShiftReminderOutcome::ReassignedSent,
        ] {
            assert!(!outcome.as_str().is_empty());
        }
        notification::record_time_to_send(
            "email",
            notification::PageStartKind::RecordCreated,
            Some(notification::TriggerType::Incident),
            Some(("cid-1", Some("Pager"))),
            15.0,
        );
        notification::record_send_lag(
            "sms",
            notification::SendSchedule::Escalation,
            Some(notification::TriggerType::Incident),
            Some(("cid-2", Some("Ops"))),
            12.0,
        );

        // Health fault classes, blank/multibyte truncation, and every HTTP status code.
        health::record_fault(health::FaultClass::Unknown, "   ");
        health::record_fault(health::FaultClass::CodeFault, &"é".repeat(120));
        for code in [
            200, 400, 401, 402, 403, 404, 405, 406, 408, 409, 413, 415, 418, 422, 429, 500, 502,
            503, 504, 507,
        ] {
            let res = health::fault_for_http_status(code);
            assert_eq!(res.is_some(), code >= 400, "status {code}");
        }

        // Telemetry ingest, access, http client, and worker enums.
        telemetry_ingest::count_rejected("logs", "otlp", "over_limit");
        for m in [
            access::AuthMethod::Password,
            access::AuthMethod::Passkey,
            access::AuthMethod::MagicLink,
            access::AuthMethod::SignUp,
            access::AuthMethod::RefreshToken,
        ] {
            assert!(!m.as_str().is_empty());
        }
        assert_eq!(access::RateLimitGranularity::Address.as_str(), "address");
        access::record_billing_metered_report_pass_finished(1.5);

        for status in [200u16, 302, 404, 500] {
            http::record_client_request(
                "   ",
                status,
                http::ClientTarget::External,
                "   ",
                Duration::from_millis(4),
            );
        }
        for outcome in [
            worker::Outcome::Success,
            worker::Outcome::Failure,
            worker::Outcome::Timeout,
            worker::Outcome::Delayed,
        ] {
            assert!(!outcome.as_str().is_empty());
        }
    }
}
