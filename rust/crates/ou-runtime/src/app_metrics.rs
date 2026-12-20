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
//! id or an address.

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
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect();
    attributes.sort();
    attributes.dedup_by(|later, earlier| later.0 == earlier.0);
    attributes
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
        if let Series::Sum(sum) = of_metric
            .entry(attributes_of(attributes))
            .or_insert(Series::Sum(0.0))
        {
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
        let entry = of_metric
            .entry(attributes_of(attributes))
            .or_insert_with(|| Series::Histogram {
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

/// The HTTP requests a OneUptime server answers, and those it makes to other servers, as
/// AppMetrics.ts defines them. `http.route` is the route's pattern, such as
/// `/api/monitor/:id`, or [`UNMATCHED_ROUTE`] for a request no route took: never the address
/// itself.
pub mod http {
    use super::{
        counter, histogram, up_down_counter, Metric, HTTP_BODY_SIZE_BUCKETS_IN_BYTES,
        HTTP_DURATION_BUCKETS_IN_MS,
    };

    /// The route of a request that matched none (`UNMATCHED_HTTP_ROUTE`).
    pub const UNMATCHED_ROUTE: &str = "unmatched";

    const ANSWERED: &[&str] = &[
        "http.request.method",
        "http.route",
        "http.response.status_code",
        "status_class",
    ];

    pub static SERVER_REQUEST_COUNT: Metric = counter(
        "http.server.request.count",
        "1",
        ANSWERED,
        "Number of HTTP requests handled by the server, partitioned by method, route and status class.",
    );
    pub static SERVER_REQUEST_DURATION: Metric = histogram(
        "http.server.request.duration",
        "ms",
        ANSWERED,
        HTTP_DURATION_BUCKETS_IN_MS,
        "Duration of HTTP server requests.",
    );
    pub static SERVER_ACTIVE_REQUESTS: Metric = up_down_counter(
        "http.server.active_requests",
        "1",
        &["http.request.method"],
        "Number of HTTP requests currently being processed.",
    );
    pub static SERVER_REQUEST_BODY_SIZE: Metric = histogram(
        "http.server.request.body.size",
        "By",
        &["http.request.method", "http.route"],
        HTTP_BODY_SIZE_BUCKETS_IN_BYTES,
        "Size of HTTP server request bodies.",
    );
    pub static SERVER_RESPONSE_BODY_SIZE: Metric = histogram(
        "http.server.response.body.size",
        "By",
        &["http.request.method", "http.route", "status_class"],
        HTTP_BODY_SIZE_BUCKETS_IN_BYTES,
        "Size of HTTP server response bodies.",
    );
    pub static CLIENT_REQUEST_COUNT: Metric = counter(
        "http.client.request.count",
        "1",
        &[
            "http.request.method",
            "http.response.status_code",
            "http.response.status_class",
            "http.client.target",
            "http.client.library",
        ],
        "Number of outbound HTTP requests made by OneUptime server processes, partitioned by method, status code/class, target (internal or external), and client library.",
    );
    pub static CLIENT_REQUEST_DURATION: Metric = histogram(
        "http.client.request.duration",
        "ms",
        &[
            "http.request.method",
            "http.response.status_class",
            "http.client.target",
            "http.client.library",
        ],
        HTTP_DURATION_BUCKETS_IN_MS,
        "Duration of outbound HTTP requests made by OneUptime server processes.",
    );

    /// Every HTTP metric the Monitor OneUptime page lists, in its order.
    pub static ALL: [&Metric; 7] = [
        &SERVER_REQUEST_COUNT,
        &SERVER_REQUEST_DURATION,
        &SERVER_ACTIVE_REQUESTS,
        &SERVER_REQUEST_BODY_SIZE,
        &SERVER_RESPONSE_BODY_SIZE,
        &CLIENT_REQUEST_COUNT,
        &CLIENT_REQUEST_DURATION,
    ];

    /// Those this release does not record yet: none.
    pub static NOT_RECORDED: [&Metric; 0] = [];

    /// A status code's class, as the metrics say it: `2xx` to `5xx`, or `unknown` for none.
    pub fn status_class(status_code: u16) -> String {
        if (100..600).contains(&status_code) {
            format!("{}xx", status_code / 100)
        } else {
            "unknown".to_string()
        }
    }

    /// Whether an outbound HTTP request went to one of OneUptime's own services or outside
    /// (`http.client.target`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ClientTarget {
        /// One of OneUptime's own hosts (`internal`).
        Internal,
        /// Any other server (`external`).
        External,
    }

    impl ClientTarget {
        /// The target label as Node records it.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Internal => "internal",
                Self::External => "external",
            }
        }
    }

    /// A client status code's class, as Node's `TraceContextPropagation.recordHttpClientMetrics`
    /// records it: `2xx` to `5xx`, or `error` for transport failures and anything outside 200..600.
    pub const fn client_status_class(status_code: u16) -> &'static str {
        match status_code {
            200..=299 => "2xx",
            300..=399 => "3xx",
            400..=499 => "4xx",
            500..=599 => "5xx",
            _ => "error",
        }
    }

    /// Records one outbound HTTP request (`TraceContextPropagation.recordHttpClientMetrics`).
    pub fn record_client_request(
        method: &str,
        status_code: u16,
        target: ClientTarget,
        library: &str,
        duration: std::time::Duration,
    ) {
        let method = if method.trim().is_empty() {
            "GET".to_string()
        } else {
            method.trim().to_ascii_uppercase()
        };
        let status_code_str = status_code.to_string();
        let status_class = client_status_class(status_code);
        let library = if library.trim().is_empty() {
            "reqwest"
        } else {
            library.trim()
        };
        let target_str = target.as_str();
        CLIENT_REQUEST_COUNT.add(
            1.0,
            &[
                ("http.request.method", method.as_str()),
                ("http.response.status_code", status_code_str.as_str()),
                ("http.response.status_class", status_class),
                ("http.client.target", target_str),
                ("http.client.library", library),
            ],
        );
        CLIENT_REQUEST_DURATION.record(
            (duration.as_secs_f64() * 1000.0).max(0.0),
            &[
                ("http.request.method", method.as_str()),
                ("http.response.status_class", status_class),
                ("http.client.target", target_str),
                ("http.client.library", library),
            ],
        );
    }
}

/// The jobs OneUptime queues and runs in the background, as AppMetrics.ts defines them.
/// `messaging.destination.name` is the queue and `messaging.operation.name` the job;
/// `messaging.system` is `bullmq`, Node's name for its job queue.
pub mod worker {
    use std::collections::BTreeMap;
    use std::sync::{Once, OnceLock};

    use parking_lot::Mutex;

    use super::{
        attributes_of, counter, gauge, histogram, up_down_counter, Attributes, Metric,
        WORKER_JOB_DURATION_BUCKETS_IN_MS,
    };

    /// `messaging.system`, as Node named its job queue.
    pub const SYSTEM: &str = "bullmq";

    const JOB: &[&str] = &[
        "messaging.system",
        "messaging.destination.name",
        "messaging.operation.name",
    ];
    const RUN: &[&str] = &[
        "messaging.system",
        "messaging.destination.name",
        "messaging.operation.name",
        "outcome",
    ];
    const QUEUE: &[&str] = &["messaging.system", "messaging.destination.name"];

    pub static JOB_COUNT: Metric = counter(
        "worker.job.count",
        "1",
        RUN,
        "Number of background worker jobs processed, partitioned by queue, job name and outcome.",
    );
    pub static JOB_DURATION: Metric = histogram(
        "worker.job.duration",
        "ms",
        RUN,
        WORKER_JOB_DURATION_BUCKETS_IN_MS,
        "Duration of background worker job execution.",
    );
    pub static JOB_ACTIVE: Metric = up_down_counter(
        "worker.job.active",
        "1",
        JOB,
        "Number of worker jobs currently executing.",
    );
    pub static JOB_WAIT_DURATION: Metric = histogram(
        "worker.job.wait.duration",
        "ms",
        JOB,
        WORKER_JOB_DURATION_BUCKETS_IN_MS,
        "Queue wait time from a BullMQ job becoming eligible until a worker starts executing it.",
    );
    pub static JOB_RETRY_COUNT: Metric = counter(
        "worker.job.retry.count",
        "1",
        JOB,
        "Number of BullMQ job retries started (attemptsMade > 0), partitioned by queue and job name.",
    );
    pub static JOB_STALLED_COUNT: Metric = counter(
        "worker.job.stalled.count",
        "1",
        QUEUE,
        "Number of BullMQ jobs detected as stalled (lock expired before completion), partitioned by queue.",
    );
    pub static ERROR_COUNT: Metric = counter(
        "worker.error.count",
        "1",
        QUEUE,
        "Number of BullMQ worker-level errors (connection or fetch-loop failures), partitioned by queue.",
    );
    pub static ENQUEUE_COUNT: Metric = counter(
        "queue.enqueue.count",
        "1",
        &["messaging.system", "messaging.destination.name", "outcome"],
        "Number of jobs added to BullMQ queues, partitioned by destination queue and outcome.",
    );
    pub static QUEUE_SIZE: Metric = gauge(
        "queue.size",
        "1",
        &["messaging.system", "messaging.destination.name", "state"],
        "Number of BullMQ jobs in each queue, partitioned by job state.",
    );

    /// Every background-job metric the Monitor OneUptime page lists, in its order.
    pub static ALL: [&Metric; 9] = [
        &JOB_COUNT,
        &JOB_DURATION,
        &JOB_ACTIVE,
        &JOB_WAIT_DURATION,
        &JOB_RETRY_COUNT,
        &JOB_STALLED_COUNT,
        &ERROR_COUNT,
        &ENQUEUE_COUNT,
        &QUEUE_SIZE,
    ];

    /// Those this release does not record: none.
    pub static NOT_RECORDED: [&Metric; 0] = [];

    /// How adding a job to a queue went (`outcome` of `queue.enqueue.count`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Enqueued {
        /// The job was added.
        Enqueued,
        /// A job of the same key was already waiting or running: none was added.
        Deduplicated,
        /// It could not be added.
        Error,
    }

    impl Enqueued {
        /// The outcome's name, as the metrics say it.
        pub fn as_str(self) -> &'static str {
            match self {
                Self::Enqueued => "enqueued",
                Self::Deduplicated => "deduplicated",
                Self::Error => "error",
            }
        }

        /// How an insert that skips a job whose key is already active went: one row inserted
        /// is a job added, none one deduplicated, and a failed insert an error.
        pub fn of_insert<E>(inserted: &Result<u64, E>) -> Self {
            match inserted {
                Ok(0) => Self::Deduplicated,
                Ok(_) => Self::Enqueued,
                Err(_) => Self::Error,
            }
        }
    }

    /// Counts a job added to `queue`, by how that went (`recordQueueEnqueueMetric` in Node's
    /// Queue.ts). A scheduled job's next run is not counted: Node's queue added those itself.
    pub fn count_enqueue(queue: &str, outcome: Enqueued) {
        ENQUEUE_COUNT.add(
            1.0,
            &[
                ("messaging.system", SYSTEM),
                ("messaging.destination.name", queue),
                ("outcome", outcome.as_str()),
            ],
        );
    }

    /// How many jobs a queue holds now, by the `state` of `queue.size`, as Node's
    /// `readQueueStats` counted a BullMQ queue's.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct QueueSizes {
        /// Ready to run, waiting for a worker (`waiting`, BullMQ's prioritized jobs among them).
        pub waiting: u64,
        /// Running now (`active`).
        pub active: u64,
        /// Waiting for their time, such as a retry after its backoff (`delayed`).
        pub delayed: u64,
        /// A scheduled job's next run, queued ahead of its time (`scheduled`).
        pub scheduled: u64,
        /// Failed for good, kept as long as the queue keeps a failed job (`failed`).
        pub failed: u64,
    }

    impl QueueSizes {
        /// Each state's count, by its name in `queue.size`, in Node's order.
        pub fn by_state(&self) -> [(&'static str, u64); 5] {
            [
                ("waiting", self.waiting),
                ("active", self.active),
                ("delayed", self.delayed),
                ("scheduled", self.scheduled),
                ("failed", self.failed),
            ]
        }

        /// Adds `other`'s counts to these.
        pub fn add(&mut self, other: &QueueSizes) {
            self.waiting += other.waiting;
            self.active += other.active;
            self.delayed += other.delayed;
            self.scheduled += other.scheduled;
            self.failed += other.failed;
        }
    }

    /// Each queue's sizes as read last, by the queue's name.
    fn queue_sizes() -> &'static Mutex<BTreeMap<String, QueueSizes>> {
        static SIZES: OnceLock<Mutex<BTreeMap<String, QueueSizes>>> = OnceLock::new();
        SIZES.get_or_init(Mutex::default)
    }

    /// Keeps `sizes`, by queue, as what `queue.size` reports until the next reading. A queue
    /// left out is reported as nothing, as Node observed nothing of a queue it could not read.
    pub fn set_queue_sizes(sizes: BTreeMap<String, QueueSizes>) {
        static OBSERVED: Once = Once::new();
        OBSERVED.call_once(|| QUEUE_SIZE.observe(observed_queue_sizes));
        *queue_sizes().lock() = sizes;
    }

    /// What `queue.size` reads: each queue's count in each state.
    fn observed_queue_sizes() -> Vec<(f64, Attributes)> {
        queue_sizes()
            .lock()
            .iter()
            .flat_map(|(queue, sizes)| {
                sizes.by_state().map(|(state, count)| {
                    let attributes = attributes_of(&[
                        ("messaging.system", SYSTEM),
                        ("messaging.destination.name", queue.as_str()),
                        ("state", state),
                    ]);
                    (count as f64, attributes)
                })
            })
            .collect()
    }

    /// How a job's run ended (`outcome`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Outcome {
        /// It ran to its end.
        Success,
        /// It failed.
        Failure,
        /// It failed for its time limit.
        Timeout,
        /// It went back to its queue, to run later.
        Delayed,
    }

    impl Outcome {
        /// The outcome's name, as the metrics say it.
        pub fn as_str(self) -> &'static str {
            match self {
                Self::Success => "success",
                Self::Failure => "failure",
                Self::Timeout => "timeout",
                Self::Delayed => "delayed",
            }
        }
    }

    /// Whether `text` is a UUID, in either case.
    fn is_uuid(text: &str) -> bool {
        text.len() == 36
            && text.char_indices().all(|(at, c)| match at {
                8 | 13 | 18 | 23 => c == '-',
                _ => c.is_ascii_hexdigit(),
            })
    }

    /// A job's name as the metrics say it (`getMetricJobName` in QueueWorker.ts), so the names
    /// stay a few: a job named by a workflow run's id is `ExecuteWorkflow` on the `Workflow`
    /// queue, and one that resumes a run `ResumeWorkflow`; on another queue, `dynamic`.
    pub fn job_name(queue: &str, raw: &str) -> String {
        let name = if raw.is_empty() { "unknown" } else { raw };
        let split = name
            .len()
            .checked_sub("-resume".len())
            .and_then(|at| Some((name.get(..at)?, name.get(at..)?)));
        let (id, resumes) = match split {
            Some((id, suffix)) if suffix.eq_ignore_ascii_case("-resume") && is_uuid(id) => {
                (id, true)
            }
            _ => (name, false),
        };
        if !is_uuid(id) {
            return name.to_string();
        }
        match (queue == "Workflow", resumes) {
            (true, true) => "ResumeWorkflow".to_string(),
            (true, false) => "ExecuteWorkflow".to_string(),
            (false, _) => "dynamic".to_string(),
        }
    }
}

/// The jobs OneUptime runs on a schedule, as AppMetrics.ts defines them. `cron.job` is the
/// job's name, and `cron.runner` what started the run, by Node's names: `bullmq` for a run the
/// workers take from the job queue, `node_cron` for one a server starts on its own timer.
pub mod cron {
    use std::time::Duration;

    use super::{counter, histogram, Metric, WORKER_JOB_DURATION_BUCKETS_IN_MS};

    const RUN: &[&str] = &["cron.job", "cron.runner", "outcome"];

    pub static RUN_COUNT: Metric = counter(
        "oneuptime.cron.run.count",
        "1",
        RUN,
        "Number of scheduled cron job runs, partitioned by job name, runner (bullmq or node_cron), and outcome.",
    );
    pub static RUN_DURATION: Metric = histogram(
        "oneuptime.cron.run.duration",
        "ms",
        RUN,
        WORKER_JOB_DURATION_BUCKETS_IN_MS,
        "Duration of scheduled cron job executions.",
    );
    pub static SKIPPED_COUNT: Metric = counter(
        "oneuptime.cron.skipped.count",
        "1",
        &["cron.job", "reason"],
        "Number of scheduled cron job ticks skipped (for example because a previous run still held the CronLock).",
    );

    /// Every scheduled-job metric the Monitor OneUptime page lists, in its order.
    pub static ALL: [&Metric; 3] = [&RUN_COUNT, &RUN_DURATION, &SKIPPED_COUNT];

    /// The `reason` of a run skipped because the previous run still held the job's lock.
    pub const HELD_BY_ANOTHER_RUN: &str = "held_by_another_run";

    /// What started a run (`cron.runner`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Runner {
        /// The workers took it from the job queue, where its schedule put it (`bullmq`).
        Queue,
        /// A server started it on its own timer, as Node's `BasicCron` did (`node_cron`).
        Timer,
    }

    impl Runner {
        /// The runner's name, as the metrics say it.
        pub fn as_str(self) -> &'static str {
            match self {
                Self::Queue => "bullmq",
                Self::Timer => "node_cron",
            }
        }
    }

    /// How a run ended (`outcome`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Outcome {
        /// It ran to its end.
        Success,
        /// It failed, or was stopped at its time limit.
        Error,
        /// It did not run: the previous run still held the job's lock.
        Skipped,
    }

    impl Outcome {
        /// The outcome's name, as the metrics say it.
        pub fn as_str(self) -> &'static str {
            match self {
                Self::Success => "success",
                Self::Error => "error",
                Self::Skipped => "skipped",
            }
        }
    }

    /// Records one run of `job`: counted by how it ended, and how long it took unless it was
    /// skipped (`recordCronMetrics` in Cron.ts, `runInstrumentedCronTick` in BasicCron.ts).
    pub fn record_run(job: &str, runner: Runner, outcome: Outcome, took: Duration) {
        let attributes = [
            ("cron.job", job),
            ("cron.runner", runner.as_str()),
            ("outcome", outcome.as_str()),
        ];
        RUN_COUNT.add(1.0, &attributes);
        if outcome != Outcome::Skipped {
            RUN_DURATION.record(took.as_secs_f64() * 1000.0, &attributes);
        }
        // Scheduled jobs taken from the BullMQ queue are already counted once by `CountedJob`.
        if runner == Runner::Timer && outcome == Outcome::Error {
            super::health::record_fault(super::health::FaultClass::CodeFault, "CronJobError");
        }
    }

    /// Records a run of `job` the workers skipped because the previous run still held the
    /// job's lock: a skip for that reason, and a skipped run.
    pub fn record_skipped_for_held_lock(job: &str) {
        SKIPPED_COUNT.add(1.0, &[("cron.job", job), ("reason", HELD_BY_ANOTHER_RUN)]);
        record_run(job, Runner::Queue, Outcome::Skipped, Duration::ZERO);
    }
}

/// The answers to the status checks, the lines OneUptime logs and the errors it meets, as
/// StatusAPI.ts, Logger.ts, Telemetry.ts and LogExportQueue.ts define them.
pub mod health {
    use tracing::Level;

    use super::{counter, gauge, Metric};

    pub static CHECK_SUCCESS: Metric = counter(
        "status.check.success",
        "1",
        &[],
        "Status check success counter",
    );
    pub static READY_SUCCESS: Metric = counter(
        "status.ready.success",
        "1",
        &[],
        "Ready check success counter",
    );
    pub static READY_FAILED: Metric = counter(
        "status.ready.failed",
        "1",
        &[],
        "Ready check failure counter",
    );
    pub static LIVE_SUCCESS: Metric = counter(
        "status.live.success",
        "1",
        &[],
        "Live check success counter",
    );
    pub static LIVE_FAILED: Metric =
        counter("status.live.failed", "1", &[], "Live check failure counter");
    pub static DEPENDENCY_CHECK_COUNT: Metric = counter(
        "status.dependency.check.count",
        "1",
        &["dependency", "outcome"],
        "Number of datastore dependency health checks handled (/status/database, /status/analytics-database, /status/global-cache), partitioned by dependency and outcome.",
    );
    pub static LOG_COUNT: Metric = counter(
        "oneuptime.log.count",
        "1",
        &["severity"],
        "Number of log records emitted by this service, partitioned by severity.",
    );
    pub static FAULT_COUNT: Metric = counter(
        "oneuptime.fault.count",
        "1",
        &["error.class", "error.type"],
        "Faults by fault domain and type, including the ones deliberately kept out of the Issues list.",
    );
    pub static LOG_PROCESSED: Metric = counter(
        "otel.sdk.processor.log.processed",
        "1",
        &["error.type"],
        "Number of log records processed by the OTLP log export queue, including queue-full drops and export failures.",
    );
    pub static LOG_QUEUE_SIZE: Metric = gauge(
        "otel.sdk.processor.log.queue.size",
        "1",
        &[],
        "Number of log records currently buffered in the OTLP log export queue.",
    );
    pub static LOG_QUEUE_CAPACITY: Metric = gauge(
        "otel.sdk.processor.log.queue.capacity",
        "1",
        &[],
        "Maximum number of log records the OTLP log export queue can buffer before dropping.",
    );

    /// Every metric of the page's health checks, logs and faults table, in its order.
    pub static ALL: [&Metric; 11] = [
        &CHECK_SUCCESS,
        &READY_SUCCESS,
        &READY_FAILED,
        &LIVE_SUCCESS,
        &LIVE_FAILED,
        &DEPENDENCY_CHECK_COUNT,
        &LOG_COUNT,
        &FAULT_COUNT,
        &LOG_PROCESSED,
        &LOG_QUEUE_SIZE,
        &LOG_QUEUE_CAPACITY,
    ];

    /// Every health-check, log, fault and OTLP log export metric is recorded.
    pub static NOT_RECORDED: [&Metric; 0] = [];

    /// A datastore `/status/...` checks (`dependency`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Dependency {
        /// PostgreSQL, at `/status/database`.
        Database,
        /// ClickHouse, at `/status/analytics-database`.
        AnalyticsDatabase,
        /// Valkey, at `/status/global-cache`.
        GlobalCache,
    }

    impl Dependency {
        /// The dependency's name, as the metrics say it.
        pub fn as_str(self) -> &'static str {
            match self {
                Self::Database => "database",
                Self::AnalyticsDatabase => "analytics_database",
                Self::GlobalCache => "global_cache",
            }
        }
    }

    /// Counts one answer to `dependency`'s check: a success when it answered.
    pub fn record_dependency_check(dependency: Dependency, answered: bool) {
        let outcome = if answered { "success" } else { "failure" };
        DEPENDENCY_CHECK_COUNT.add(
            1.0,
            &[("dependency", dependency.as_str()), ("outcome", outcome)],
        );
    }

    /// Counts one line logged at `level`, by its severity in lower case, as Node's logger
    /// counted each record it emitted.
    pub fn record_log_line(level: &Level) {
        let severity = match level.as_str() {
            "ERROR" => "error",
            "WARN" => "warn",
            "INFO" => "info",
            "DEBUG" => "debug",
            _ => "trace",
        };
        LOG_COUNT.add(1.0, &[("severity", severity)]);
    }

    /// Counts `count` log records processed by the OTLP log export queue
    /// (`otel.sdk.processor.log.processed`): without `error.type` when sent, or with
    /// `error.type` (`"queue_full"` or `"export_failed"`) when lost.
    pub fn record_log_processed(count: usize, error_type: Option<&str>) {
        if count == 0 {
            return;
        }
        match error_type {
            Some(reason) => LOG_PROCESSED.add(count as f64, &[("error.type", reason)]),
            None => LOG_PROCESSED.add(count as f64, &[]),
        }
    }

    /// Reads the OTLP log export queue's current `(size, capacity)` when active, or `None`
    /// while no OTLP log exporter is exporting.
    pub fn observe_log_export_queue<F>(read: F)
    where
        F: Fn() -> Option<(usize, usize)> + Send + Sync + 'static,
    {
        let read = std::sync::Arc::new(read);
        let for_size = std::sync::Arc::clone(&read);
        LOG_QUEUE_SIZE.observe(move || {
            for_size()
                .map(|(size, _)| vec![(size as f64, Vec::new())])
                .unwrap_or_default()
        });
        LOG_QUEUE_CAPACITY.observe(move || {
            read()
                .map(|(_, capacity)| vec![(capacity as f64, Vec::new())])
                .unwrap_or_default()
        });
    }

    /// Fault domain of an error, matching Node's `Types/Telemetry/ErrorClass.ts`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum FaultClass {
        /// Defect in OneUptime's own code (`code-fault`).
        CodeFault,
        /// Invalid caller input or missing user resource (`user-error`).
        UserError,
        /// Expected refusal: auth, permissions, rate limit, billing, conflict (`expected-denial`).
        ExpectedDenial,
        /// Environmental or transient dependency failure (`infrastructure`).
        Infrastructure,
        /// Unclassified failure (`unknown`).
        Unknown,
    }

    impl FaultClass {
        /// The fault class as Node records it on `oneuptime.fault.count`.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::CodeFault => "code-fault",
                Self::UserError => "user-error",
                Self::ExpectedDenial => "expected-denial",
                Self::Infrastructure => "infrastructure",
                Self::Unknown => "unknown",
            }
        }
    }

    /// Marker extension attached to an Axum `Response` once its fault has already been counted
    /// in `oneuptime.fault.count`, so outer middleware never double-counts the same error.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct RecordedFault;

    /// Counts one fault in `oneuptime.fault.count`, by fault domain (`error.class`) and
    /// bounded error type (`error.type`) (`Telemetry.incrementFaultCounter`).
    pub fn record_fault(class: FaultClass, error_type: &str) {
        let trimmed = error_type.trim();
        let bounded = if trimmed.is_empty() {
            "Error"
        } else {
            let mut end = trimmed.len().min(64);
            while !trimmed.is_char_boundary(end) {
                end = end.saturating_sub(1);
            }
            &trimmed[..end]
        };
        FAULT_COUNT.add(
            1.0,
            &[("error.class", class.as_str()), ("error.type", bounded)],
        );
    }

    /// Maps an HTTP error status code (`>= 400`) to Node's `(ErrorClass, exceptionType)` pair
    /// for routes that did not attach a more specific fault via `ou-base-api`.
    pub const fn fault_for_http_status(status: u16) -> Option<(FaultClass, &'static str)> {
        match status {
            400 => Some((FaultClass::UserError, "BadDataException")),
            401 => Some((FaultClass::ExpectedDenial, "NotAuthenticatedException")),
            402 => Some((FaultClass::ExpectedDenial, "PaymentRequiredException")),
            403 => Some((FaultClass::ExpectedDenial, "ForbiddenException")),
            404 => Some((FaultClass::UserError, "NotFoundException")),
            405 => Some((FaultClass::UserError, "TenantNotFoundException")),
            406 => Some((FaultClass::ExpectedDenial, "SsoAuthorizationException")),
            408 => Some((FaultClass::Infrastructure, "TimeoutException")),
            409 => Some((FaultClass::ExpectedDenial, "ConflictException")),
            413 => Some((FaultClass::UserError, "PayloadTooLargeException")),
            415 => Some((FaultClass::Infrastructure, "UnableToReachServerException")),
            422 => Some((FaultClass::ExpectedDenial, "NotAuthorizedException")),
            429 => Some((FaultClass::ExpectedDenial, "TooManyRequestsException")),
            500 => Some((FaultClass::CodeFault, "ServerException")),
            502 | 503 => Some((FaultClass::Infrastructure, "ServiceUnavailableException")),
            504 => Some((FaultClass::Infrastructure, "QueryTimeoutException")),
            _ if matches!(status, 400..=499) => {
                Some((FaultClass::UserError, "BadRequestException"))
            }
            _ if matches!(status, 500..=599) => Some((FaultClass::CodeFault, "ServerException")),
            _ => None,
        }
    }
}

/// OneUptime's own PostgreSQL, ClickHouse and Valkey datastores, as AppMetrics.ts defines them.
pub mod database {
    use std::sync::Arc;
    use std::time::Duration;

    use super::{counter, gauge, histogram, Metric, DB_DURATION_BUCKETS_IN_MS};

    const OPERATION_ATTRS: &[&str] = &[
        "db.system.name",
        "db.operation.name",
        "db.pool.role",
        "outcome",
    ];

    pub static OPERATION_COUNT: Metric = counter(
        "db.client.operation.count",
        "1",
        OPERATION_ATTRS,
        "Number of datastore operations executed against OneUptime's own Postgres, ClickHouse, and Redis instances, partitioned by system, operation, pool role, and outcome.",
    );
    pub static OPERATION_DURATION: Metric = histogram(
        "db.client.operation.duration",
        "ms",
        OPERATION_ATTRS,
        DB_DURATION_BUCKETS_IN_MS,
        "Duration of datastore operations executed against OneUptime's own Postgres, ClickHouse, and Redis instances.",
    );
    pub static ERROR_COUNT: Metric = counter(
        "db.client.error.count",
        "1",
        &[
            "db.system.name",
            "db.operation.name",
            "db.pool.role",
            "error.type",
        ],
        "Number of failed datastore operations or pool errors, partitioned by system, operation, pool role, and error type.",
    );
    pub static SLOW_QUERY_COUNT: Metric = counter(
        "db.client.slow_query.count",
        "1",
        &["db.system.name", "cause"],
        "Number of slow database queries exceeding the configured threshold, partitioned by system and cause (database or event_loop).",
    );
    pub static LOCK_CONTENTION_COUNT: Metric = counter(
        "db.client.lock_contention.count",
        "1",
        &["db.system.name", "db.response.status_code"],
        "Number of Postgres lock_not_available (55P03) or deadlock_detected (40P01) errors encountered.",
    );
    pub static TIMEOUT_COUNT: Metric = counter(
        "db.client.timeout.count",
        "1",
        &["db.system.name", "reason"],
        "Number of datastore query or connection-acquire timeouts, partitioned by system and reason.",
    );
    pub static CONNECTION_COUNT: Metric = gauge(
        "db.client.connection.count",
        "1",
        &["db.system.name", "db.pool.role", "state"],
        "Number of Postgres pool connections by role (primary or replica) and state (used, idle, pending).",
    );
    pub static READ_REPLICA_READ_COUNT: Metric = counter(
        "oneuptime.db.read_replica.read.count",
        "1",
        &["db.system.name", "outcome"],
        "Number of API reads the Postgres read replica could serve, partitioned by outcome: served by the replica, or kept on the primary by a recent write, a lagging replica or unavailable marks.",
    );
    pub static QUEUE_JOB_CONNECTIONS_RUNNING: Metric = gauge(
        "oneuptime.db.queue_job_connections.running",
        "1",
        &[],
        "Number of Postgres connections currently held by background queue jobs under the QueueJobConnections share limit.",
    );
    pub static QUEUE_JOB_CONNECTIONS_WAITING: Metric = gauge(
        "oneuptime.db.queue_job_connections.waiting",
        "1",
        &[],
        "Number of background queue jobs currently waiting for a Postgres connection slot under QueueJobConnections.",
    );

    /// Every metric of the page's Databases table, in its order.
    pub static ALL: [&Metric; 10] = [
        &OPERATION_COUNT,
        &OPERATION_DURATION,
        &ERROR_COUNT,
        &SLOW_QUERY_COUNT,
        &LOCK_CONTENTION_COUNT,
        &TIMEOUT_COUNT,
        &CONNECTION_COUNT,
        &READ_REPLICA_READ_COUNT,
        &QUEUE_JOB_CONNECTIONS_RUNNING,
        &QUEUE_JOB_CONNECTIONS_WAITING,
    ];

    /// Those this release does not record yet: none.
    pub static NOT_RECORDED: [&Metric; 0] = [];

    /// Which of OneUptime's own datastores answered (`db.system.name`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum DbSystem {
        /// PostgreSQL (`postgresql`).
        Postgres,
        /// ClickHouse (`clickhouse`).
        ClickHouse,
        /// Valkey / Redis (`redis`).
        Redis,
    }

    impl DbSystem {
        /// Exact `db.system.name` attribute value matching Node's `DatabaseSystemName`.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Postgres => "postgresql",
                Self::ClickHouse => "clickhouse",
                Self::Redis => "redis",
            }
        }
    }

    /// Which PostgreSQL pool served the operation (`db.pool.role`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum DbPoolRole {
        /// Primary PostgreSQL pool (`primary`).
        Primary,
        /// Read-replica PostgreSQL pool (`replica`).
        Replica,
        /// Single/default pool role for ClickHouse and Valkey (`default`).
        Default,
    }

    impl DbPoolRole {
        /// Exact `db.pool.role` attribute value matching Node's `DatabaseClientSpan`.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Primary => "primary",
                Self::Replica => "replica",
                Self::Default => "default",
            }
        }
    }

    /// Why a statement crossed the slow-query threshold (`cause`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SlowQueryCause {
        /// The database itself took at least the slow threshold (`database`).
        Database,
        /// The process's event loop delayed reading the response (`event_loop`).
        EventLoop,
    }

    impl SlowQueryCause {
        /// Exact `cause` label matching Node's `PostgresQueryLogger`.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Database => "database",
                Self::EventLoop => "event_loop",
            }
        }
    }

    /// Where an eligible read went when a PostgreSQL read replica is configured
    /// (`oneuptime.db.read_replica.read.count`, Node's `ReadReplicaRoutingOutcome`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ReadReplicaOutcome {
        /// Served by the read replica (`replica`).
        Replica,
        /// Kept on primary due to a write within the read-your-writes window (`primary_recent_write`).
        PrimaryRecentWrite,
        /// Kept on primary because the replica lagged or could not answer (`primary_replica_behind`).
        PrimaryReplicaBehind,
        /// Kept on primary because write marks in Valkey were unavailable (`primary_marks_unavailable`).
        PrimaryMarksUnavailable,
    }

    impl ReadReplicaOutcome {
        /// Exact `outcome` label matching Node's `ReadReplicaRouting`.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Replica => "replica",
                Self::PrimaryRecentWrite => "primary_recent_write",
                Self::PrimaryReplicaBehind => "primary_replica_behind",
                Self::PrimaryMarksUnavailable => "primary_marks_unavailable",
            }
        }
    }

    /// Current connection counts for one PostgreSQL pool role (`db.client.connection.count`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct PostgresPoolSnapshot {
        /// `Primary` or `Replica`.
        pub role: DbPoolRole,
        /// Connections checked out and in use (`state="used"`).
        pub used: u64,
        /// Connections idle in the pool (`state="idle"`).
        pub idle: u64,
        /// Queries currently waiting for a connection (`state="pending"`).
        pub pending: u64,
    }

    /// Current queue-job connection share counts (`oneuptime.db.queue_job_connections.*`).
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct QueueJobConnectionsSnapshot {
        /// Background queue jobs currently holding a share slot.
        pub running: u64,
        /// Background queue jobs currently waiting for a share slot.
        pub waiting: u64,
    }

    /// Records one datastore operation's count and duration (`recordDatabaseCallMetrics`).
    pub fn record_operation(
        system: DbSystem,
        operation: &str,
        role: DbPoolRole,
        success: bool,
        duration: Duration,
    ) {
        let operation = if operation.trim().is_empty() {
            "UNKNOWN"
        } else {
            operation.trim()
        };
        let outcome = if success { "success" } else { "error" };
        let attrs = [
            ("db.system.name", system.as_str()),
            ("db.operation.name", operation),
            ("db.pool.role", role.as_str()),
            ("outcome", outcome),
        ];
        OPERATION_COUNT.add(1.0, &attrs);
        OPERATION_DURATION.record((duration.as_secs_f64() * 1000.0).max(0.0), &attrs);
    }

    /// Records one failed datastore operation or pool error (`db.client.error.count`).
    pub fn record_error(system: DbSystem, operation: &str, role: DbPoolRole, error_type: &str) {
        let operation = if operation.trim().is_empty() {
            "UNKNOWN"
        } else {
            operation.trim()
        };
        let trimmed = error_type.trim();
        let error_type = if trimmed.is_empty() {
            "Error"
        } else {
            let mut end = trimmed.len().min(64);
            while !trimmed.is_char_boundary(end) {
                end = end.saturating_sub(1);
            }
            &trimmed[..end]
        };
        ERROR_COUNT.add(
            1.0,
            &[
                ("db.system.name", system.as_str()),
                ("db.operation.name", operation),
                ("db.pool.role", role.as_str()),
                ("error.type", error_type),
            ],
        );
    }

    /// Records one slow query exceeding the threshold (`db.client.slow_query.count`).
    pub fn record_slow_query(system: DbSystem, cause: SlowQueryCause) {
        SLOW_QUERY_COUNT.add(
            1.0,
            &[
                ("db.system.name", system.as_str()),
                ("cause", cause.as_str()),
            ],
        );
    }

    /// Records a PostgreSQL lock timeout (`55P03`) or deadlock (`40P01`)
    /// (`db.client.lock_contention.count`).
    pub fn record_lock_contention(sqlstate: &str) {
        if sqlstate == "55P03" || sqlstate == "40P01" {
            LOCK_CONTENTION_COUNT.add(
                1.0,
                &[
                    ("db.system.name", DbSystem::Postgres.as_str()),
                    ("db.response.status_code", sqlstate),
                ],
            );
        }
    }

    /// Records a datastore query or connection-acquire timeout (`db.client.timeout.count`).
    pub fn record_timeout(system: DbSystem, reason: &str) {
        let reason = if reason.trim().is_empty() {
            "timeout"
        } else {
            reason.trim()
        };
        TIMEOUT_COUNT.add(
            1.0,
            &[("db.system.name", system.as_str()), ("reason", reason)],
        );
    }

    /// Records where an API read eligible for the PostgreSQL read replica went
    /// (`oneuptime.db.read_replica.read.count`).
    pub fn record_read_replica_read(outcome: ReadReplicaOutcome) {
        READ_REPLICA_READ_COUNT.add(
            1.0,
            &[
                ("db.system.name", DbSystem::Postgres.as_str()),
                ("outcome", outcome.as_str()),
            ],
        );
    }

    /// Registers a live reader for `db.client.connection.count` (`registerPostgresPoolGauges`).
    /// A later call replaces an earlier reader.
    pub fn observe_postgres_pools(
        read: impl Fn() -> Vec<PostgresPoolSnapshot> + Send + Sync + 'static,
    ) {
        CONNECTION_COUNT.observe(move || {
            let pools = read();
            let mut out = Vec::with_capacity(pools.len() * 3);
            for pool in pools {
                for (state, count) in [
                    ("used", pool.used),
                    ("idle", pool.idle),
                    ("pending", pool.pending),
                ] {
                    out.push((
                        count as f64,
                        vec![
                            ("db.pool.role".to_string(), pool.role.as_str().to_string()),
                            (
                                "db.system.name".to_string(),
                                DbSystem::Postgres.as_str().to_string(),
                            ),
                            ("state".to_string(), state.to_string()),
                        ],
                    ));
                }
            }
            out
        });
    }

    /// Registers a live reader for `oneuptime.db.queue_job_connections.{running,waiting}`
    /// (`registerQueueJobConnectionGauges`). A later call replaces an earlier reader.
    pub fn observe_queue_job_connections(
        read: impl Fn() -> Option<QueueJobConnectionsSnapshot> + Send + Sync + 'static,
    ) {
        let read = Arc::new(read);
        let running_read = Arc::clone(&read);
        QUEUE_JOB_CONNECTIONS_RUNNING.observe(move || {
            running_read()
                .map(|snap| vec![(snap.running as f64, Vec::new())])
                .unwrap_or_default()
        });
        QUEUE_JOB_CONNECTIONS_WAITING.observe(move || {
            read()
                .map(|snap| vec![(snap.waiting as f64, Vec::new())])
                .unwrap_or_default()
        });
    }

    /// Extracts the bounded SQL operation keyword (`SELECT`, `INSERT`, `UPDATE`, `DELETE`,
    /// `MERGE`, `START TRANSACTION`, `CREATE`, `ALTER`, `DROP`, `BEGIN`, `COMMIT`, `ROLLBACK`,
    /// `SHOW`, `SET`, `TRUNCATE`, `COPY`, `EXPLAIN`, or `UNKNOWN`) from `sql`, skipping leading
    /// comments and parenthesized CTE bodies (`DatabaseClientSpan.summarizeStatement`).
    pub fn summarize_sql_operation(sql: &str) -> &'static str {
        const MAX_SCAN: usize = 64 * 1024;
        let mut end = sql.len().min(MAX_SCAN);
        while !sql.is_char_boundary(end) {
            end = end.saturating_sub(1);
        }
        let bytes = &sql.as_bytes()[..end];
        let mut pos = 0;

        skip_insignificant(bytes, &mut pos, true);
        let Some(first) = read_word(bytes, &mut pos) else {
            return "UNKNOWN";
        };
        if first.eq_ignore_ascii_case("START") {
            skip_insignificant(bytes, &mut pos, false);
            if let Some(second) = read_word(bytes, &mut pos) {
                if second.eq_ignore_ascii_case("TRANSACTION") {
                    return "START TRANSACTION";
                }
            }
            return "START";
        }
        if first.eq_ignore_ascii_case("WITH") {
            if let Some(main_op) = find_first_top_level_dml(bytes, &mut pos) {
                return main_op;
            }
            return "WITH";
        }
        canonical_sql_verb(first)
    }

    fn canonical_sql_verb(word: &str) -> &'static str {
        if word.eq_ignore_ascii_case("SELECT") {
            "SELECT"
        } else if word.eq_ignore_ascii_case("INSERT") {
            "INSERT"
        } else if word.eq_ignore_ascii_case("UPDATE") {
            "UPDATE"
        } else if word.eq_ignore_ascii_case("DELETE") {
            "DELETE"
        } else if word.eq_ignore_ascii_case("MERGE") {
            "MERGE"
        } else if word.eq_ignore_ascii_case("CREATE") {
            "CREATE"
        } else if word.eq_ignore_ascii_case("ALTER") {
            "ALTER"
        } else if word.eq_ignore_ascii_case("DROP") {
            "DROP"
        } else if word.eq_ignore_ascii_case("BEGIN") {
            "BEGIN"
        } else if word.eq_ignore_ascii_case("COMMIT") {
            "COMMIT"
        } else if word.eq_ignore_ascii_case("ROLLBACK") {
            "ROLLBACK"
        } else if word.eq_ignore_ascii_case("SHOW") {
            "SHOW"
        } else if word.eq_ignore_ascii_case("SET") {
            "SET"
        } else if word.eq_ignore_ascii_case("TRUNCATE") {
            "TRUNCATE"
        } else if word.eq_ignore_ascii_case("COPY") {
            "COPY"
        } else if word.eq_ignore_ascii_case("EXPLAIN") {
            "EXPLAIN"
        } else if word.eq_ignore_ascii_case("OPTIMIZE") {
            "OPTIMIZE"
        } else if word.eq_ignore_ascii_case("DESCRIBE") || word.eq_ignore_ascii_case("DESC") {
            "DESCRIBE"
        } else if word.eq_ignore_ascii_case("EXISTS") {
            "EXISTS"
        } else if word.eq_ignore_ascii_case("SYSTEM") {
            "SYSTEM"
        } else {
            "UNKNOWN"
        }
    }

    fn is_word_byte(b: u8) -> bool {
        b.is_ascii_alphabetic() || b == b'_'
    }

    fn skip_insignificant(bytes: &[u8], pos: &mut usize, skip_open_parens: bool) {
        while *pos < bytes.len() {
            let b = bytes[*pos];
            if b.is_ascii_whitespace() || (skip_open_parens && b == b'(') {
                *pos += 1;
                continue;
            }
            if b == b'-' && bytes.get(*pos + 1) == Some(&b'-') {
                *pos += 2;
                while *pos < bytes.len() && bytes[*pos] != b'\n' {
                    *pos += 1;
                }
                continue;
            }
            if b == b'/' && bytes.get(*pos + 1) == Some(&b'*') {
                *pos += 2;
                while *pos + 1 < bytes.len() {
                    if bytes[*pos] == b'*' && bytes[*pos + 1] == b'/' {
                        *pos += 2;
                        break;
                    }
                    *pos += 1;
                }
                continue;
            }
            break;
        }
    }

    fn skip_quoted(bytes: &[u8], pos: &mut usize, quote: u8) {
        *pos += 1;
        while *pos < bytes.len() {
            if bytes[*pos] == quote {
                *pos += 1;
                if bytes.get(*pos) == Some(&quote) {
                    *pos += 1;
                    continue;
                }
                return;
            }
            if quote == b'\'' && bytes[*pos] == b'\\' && *pos + 1 < bytes.len() {
                *pos += 2;
                continue;
            }
            *pos += 1;
        }
    }

    fn read_word<'a>(bytes: &'a [u8], pos: &mut usize) -> Option<&'a str> {
        let start = *pos;
        while *pos < bytes.len() && is_word_byte(bytes[*pos]) {
            *pos += 1;
        }
        if *pos == start {
            None
        } else {
            std::str::from_utf8(&bytes[start..*pos]).ok()
        }
    }

    fn find_first_top_level_dml(bytes: &[u8], pos: &mut usize) -> Option<&'static str> {
        let mut depth: usize = 0;
        while *pos < bytes.len() {
            skip_insignificant(bytes, pos, false);
            if *pos >= bytes.len() {
                break;
            }
            let b = bytes[*pos];
            match b {
                b'\'' | b'"' | b'`' => skip_quoted(bytes, pos, b),
                b'(' => {
                    depth = depth.saturating_add(1);
                    *pos += 1;
                }
                b')' => {
                    depth = depth.saturating_sub(1);
                    *pos += 1;
                }
                _ if is_word_byte(b) => {
                    if let Some(word) = read_word(bytes, pos) {
                        if depth == 0 {
                            if word.eq_ignore_ascii_case("SELECT") {
                                return Some("SELECT");
                            } else if word.eq_ignore_ascii_case("INSERT") {
                                return Some("INSERT");
                            } else if word.eq_ignore_ascii_case("UPDATE") {
                                return Some("UPDATE");
                            } else if word.eq_ignore_ascii_case("DELETE") {
                                return Some("DELETE");
                            } else if word.eq_ignore_ascii_case("MERGE") {
                                return Some("MERGE");
                            }
                        }
                    }
                }
                _ => *pos += 1,
            }
        }
        None
    }
}

/// The telemetry OneUptime takes in for its projects, as AppMetrics.ts defines it.
/// `telemetry.signal` is the kind, such as `logs` or `traces`, and `telemetry.surface` how it
/// came: an OTLP route, a compatible endpoint, an upload, gRPC or MQTT.
pub mod telemetry_ingest {
    use super::{
        counter, gauge, histogram, up_down_counter, Metric, FANIN_BATCH_ROWS_BUCKETS,
        INGEST_DURATION_BUCKETS_IN_MS, INGEST_PAYLOAD_SIZE_BUCKETS_IN_BYTES,
    };

    const SIGNAL_SURFACE: &[&str] = &["telemetry.signal", "telemetry.surface"];
    const SIGNAL: &[&str] = &["telemetry.signal"];
    const TABLE: &[&str] = &["db.collection.name"];
    const TABLE_OUTCOME: &[&str] = &["db.collection.name", "outcome"];

    pub static REQUEST_COUNT: Metric = counter(
        "telemetry.ingest.request.count",
        "1",
        &[
            "telemetry.signal",
            "telemetry.surface",
            "outcome",
            "drop.reason",
        ],
        "Number of telemetry ingestion requests received, partitioned by signal, surface and outcome.",
    );
    pub static REQUEST_DURATION: Metric = histogram(
        "telemetry.ingest.request.duration",
        "ms",
        &["telemetry.signal", "telemetry.surface", "outcome"],
        INGEST_DURATION_BUCKETS_IN_MS,
        "Duration of telemetry ingestion request handling.",
    );
    pub static REQUEST_PAYLOAD_SIZE: Metric = histogram(
        "telemetry.ingest.request.payload.size",
        "By",
        SIGNAL_SURFACE,
        INGEST_PAYLOAD_SIZE_BUCKETS_IN_BYTES,
        "Size of telemetry ingestion request payloads as received, before decompression.",
    );
    pub static BYTES: Metric = counter(
        "telemetry.ingest.bytes",
        "By",
        SIGNAL_SURFACE,
        "Total bytes of telemetry payloads received at ingestion endpoints, before decompression, partitioned by signal and surface.",
    );
    pub static DECODED_BYTES: Metric = counter(
        "telemetry.ingest.decoded.bytes",
        "By",
        SIGNAL,
        "Total decompressed/decoded telemetry payload bytes processed by ingestion workers, partitioned by signal.",
    );
    pub static DECODED_SIZE: Metric = histogram(
        "telemetry.ingest.decoded.size",
        "By",
        SIGNAL,
        INGEST_PAYLOAD_SIZE_BUCKETS_IN_BYTES,
        "Distribution of decompressed/decoded telemetry payload sizes processed by ingestion workers, partitioned by signal.",
    );
    pub static RECORDS: Metric = counter(
        "telemetry.ingest.records",
        "1",
        SIGNAL,
        "Total number of telemetry records (logs, spans, metrics, profiles, exceptions, events, replay chunks) processed during ingestion, partitioned by signal.",
    );
    pub static PERSISTED_ROWS: Metric = counter(
        "telemetry.ingest.persisted.rows",
        "1",
        TABLE,
        "Total rows persisted to ClickHouse during telemetry ingestion, partitioned by table.",
    );
    pub static PERSISTED_BYTES: Metric = counter(
        "telemetry.ingest.persisted.bytes",
        "By",
        TABLE,
        "Total encoded bytes persisted to ClickHouse during telemetry ingestion, partitioned by table.",
    );
    pub static REJECTED_COUNT: Metric = counter(
        "telemetry.ingest.rejected.count",
        "1",
        &["telemetry.signal", "telemetry.surface", "reason"],
        "Number of telemetry ingestion requests or batches rejected, shed, or dropped before persistence, partitioned by signal, surface and reason.",
    );
    pub static DROPPED_COUNT: Metric = counter(
        "oneuptime.telemetry.ingest.dropped.count",
        "1",
        &[
            "telemetry.signal",
            "oneuptime.drop_filter.action",
            "oneuptime.project.id",
            "oneuptime.drop_filter.id",
        ],
        "Number of telemetry records discarded by a project's drop filters, partitioned by signal, action, project and filter.",
    );
    pub static MQTT_ACTIVE_CONNECTIONS: Metric = up_down_counter(
        "oneuptime.telemetry.mqtt.active_connections",
        "1",
        &[],
        "Number of active MQTT telemetry client connections on this pod.",
    );
    pub static FANIN_FLUSH_COUNT: Metric = counter(
        "oneuptime.telemetry.fanin.flush.count",
        "1",
        TABLE_OUTCOME,
        "Number of ClickHouse batch flushes executed by TelemetryFanInWriter, partitioned by table and outcome.",
    );
    pub static FANIN_FLUSH_DURATION: Metric = histogram(
        "oneuptime.telemetry.fanin.flush.duration",
        "ms",
        TABLE_OUTCOME,
        INGEST_DURATION_BUCKETS_IN_MS,
        "Duration of TelemetryFanInWriter batch flushes to ClickHouse or telemetry-writer, partitioned by table and outcome.",
    );
    pub static FANIN_BATCH_ROWS: Metric = histogram(
        "oneuptime.telemetry.fanin.batch.rows",
        "1",
        TABLE,
        FANIN_BATCH_ROWS_BUCKETS,
        "Number of rows per TelemetryFanInWriter batch flush, partitioned by table.",
    );
    pub static FANIN_BATCH_BYTES: Metric = histogram(
        "oneuptime.telemetry.fanin.batch.bytes",
        "By",
        TABLE,
        INGEST_PAYLOAD_SIZE_BUCKETS_IN_BYTES,
        "Estimated JSON byte size per TelemetryFanInWriter batch flush, partitioned by table.",
    );
    pub static FANIN_RETRY_COUNT: Metric = counter(
        "oneuptime.telemetry.fanin.retry.count",
        "1",
        &["db.collection.name", "oneuptime.fanin.held"],
        "Number of transient insert retries in TelemetryFanInWriter, partitioned by table.",
    );
    pub static FANIN_TOO_MANY_PARTITIONS_ROWS: Metric = counter(
        "oneuptime.telemetry.fanin.too_many_partitions.rows",
        "1",
        TABLE,
        "Rows of inserts ClickHouse refused for falling in too many partitions, inserted again synchronously by TelemetryFanInWriter, partitioned by table.",
    );
    pub static FANIN_BUFFERED_ROWS: Metric = gauge(
        "oneuptime.telemetry.fanin.buffered_rows",
        "1",
        TABLE,
        "Rows currently buffered in TelemetryFanInWriter waiting for batch flush, partitioned by table.",
    );
    pub static FANIN_PENDING_BYTES: Metric = gauge(
        "oneuptime.telemetry.fanin.pending_bytes",
        "By",
        &[],
        "Total estimated bytes currently buffered or in flight in TelemetryFanInWriter.",
    );
    pub static FANIN_ACTIVE_INSERTS: Metric = gauge(
        "oneuptime.telemetry.fanin.active_inserts",
        "1",
        &[],
        "Number of ClickHouse batch inserts currently in flight in TelemetryFanInWriter.",
    );
    pub static FANIN_CAPACITY_WAITERS: Metric = gauge(
        "oneuptime.telemetry.fanin.capacity_waiters",
        "1",
        &[],
        "Number of TelemetryFanInWriter submissions currently blocked waiting for buffer capacity.",
    );
    pub static WRITER_REQUEST_COUNT: Metric = counter(
        "oneuptime.telemetry.writer.request.count",
        "1",
        TABLE_OUTCOME,
        "Number of internal telemetry-writer insert requests handled, partitioned by table and outcome.",
    );
    pub static WRITER_REQUEST_DURATION: Metric = histogram(
        "oneuptime.telemetry.writer.request.duration",
        "ms",
        TABLE_OUTCOME,
        INGEST_DURATION_BUCKETS_IN_MS,
        "Duration of internal telemetry-writer insert request handling, partitioned by table and outcome.",
    );
    pub static WRITER_SHED_COUNT: Metric = counter(
        "oneuptime.telemetry.writer.shed.count",
        "1",
        &[],
        "Number of insert requests shed with 429 by the telemetry-writer admission gate.",
    );
    pub static WRITER_FORWARD_BYTES: Metric = counter(
        "oneuptime.telemetry.writer.forward.bytes",
        "By",
        &["db.collection.name", "encoding"],
        "Total bytes forwarded from worker pods to the telemetry-writer tier, partitioned by table and encoding (raw or gzip).",
    );
    pub static WRITER_FORWARD_SPLITS_COUNT: Metric = counter(
        "oneuptime.telemetry.writer.forward.splits.count",
        "1",
        TABLE,
        "Number of oversized telemetry-writer batches split in half before forwarding, partitioned by table.",
    );
    pub static WRITER_INFLIGHT: Metric = gauge(
        "oneuptime.telemetry.writer.inflight",
        "1",
        &[],
        "Number of insert requests currently in flight on this telemetry-writer pod.",
    );
    pub static WRITER_INFLIGHT_BYTES: Metric = gauge(
        "oneuptime.telemetry.writer.inflight_bytes",
        "By",
        &[],
        "Estimated bytes currently in flight on this telemetry-writer pod.",
    );
    pub static BODY_STORE_OPERATION_COUNT: Metric = counter(
        "oneuptime.telemetry.body_store.operation.count",
        "1",
        &["operation", "outcome"],
        "Number of TelemetryBodyStore operations (store, read, delete), partitioned by operation and outcome.",
    );
    pub static BODY_STORE_OPERATION_DURATION: Metric = histogram(
        "oneuptime.telemetry.body_store.operation.duration",
        "ms",
        &["operation"],
        INGEST_DURATION_BUCKETS_IN_MS,
        "Duration of TelemetryBodyStore operations (store, read, delete).",
    );
    pub static BODY_STORE_BYTES: Metric = counter(
        "oneuptime.telemetry.body_store.bytes",
        "By",
        &["operation"],
        "Total payload bytes stored in or read from TelemetryBodyStore, partitioned by operation (store, read). compress_in and compress_out are an uncompressed body's bytes before and after the queue zstd-codes it for the store.",
    );
    pub static DECODE_BUDGET_WAIT_DURATION: Metric = histogram(
        "oneuptime.telemetry.decode_budget.wait.duration",
        "ms",
        &[],
        INGEST_DURATION_BUCKETS_IN_MS,
        "Time worker jobs waited for memory admission in TelemetryDecodeByteBudget.",
    );
    pub static DECODE_BUDGET_INFLIGHT_BYTES: Metric = gauge(
        "oneuptime.telemetry.decode_budget.inflight_bytes",
        "By",
        &[],
        "Bytes currently leased by active telemetry payload decodes on this worker.",
    );
    pub static DECODE_BUDGET_WAITING: Metric = gauge(
        "oneuptime.telemetry.decode_budget.waiting",
        "1",
        &[],
        "Number of telemetry decode jobs currently waiting for decode byte budget.",
    );
    pub static ADDRESS_VAULT_WRITE_COUNT: Metric = counter(
        "oneuptime.security.address_vault.write.count",
        "1",
        &[
            "oneuptime.telemetry.signal",
            "oneuptime.security.address_vault.outcome",
        ],
        "Addresses an IP Address Hash scrub rule hid that ingest wrote to Security Events' address vault, partitioned by signal and outcome (written, failed, skipped).",
    );
    pub static USER_VAULT_WRITE_COUNT: Metric = counter(
        "oneuptime.security.user_vault.write.count",
        "1",
        &[
            "oneuptime.telemetry.signal",
            "oneuptime.security.user_vault.outcome",
        ],
        "Users a Hash scrub rule hid that ingest wrote to Security Events' user vault, partitioned by signal and outcome (written, failed, skipped, refused).",
    );

    /// Every metric of the page's telemetry ingestion table, in its order.
    pub static ALL: [&Metric; 37] = [
        &REQUEST_COUNT,
        &REQUEST_DURATION,
        &REQUEST_PAYLOAD_SIZE,
        &BYTES,
        &DECODED_BYTES,
        &DECODED_SIZE,
        &RECORDS,
        &PERSISTED_ROWS,
        &PERSISTED_BYTES,
        &REJECTED_COUNT,
        &DROPPED_COUNT,
        &MQTT_ACTIVE_CONNECTIONS,
        &FANIN_FLUSH_COUNT,
        &FANIN_FLUSH_DURATION,
        &FANIN_BATCH_ROWS,
        &FANIN_BATCH_BYTES,
        &FANIN_RETRY_COUNT,
        &FANIN_TOO_MANY_PARTITIONS_ROWS,
        &FANIN_BUFFERED_ROWS,
        &FANIN_PENDING_BYTES,
        &FANIN_ACTIVE_INSERTS,
        &FANIN_CAPACITY_WAITERS,
        &WRITER_REQUEST_COUNT,
        &WRITER_REQUEST_DURATION,
        &WRITER_SHED_COUNT,
        &WRITER_FORWARD_BYTES,
        &WRITER_FORWARD_SPLITS_COUNT,
        &WRITER_INFLIGHT,
        &WRITER_INFLIGHT_BYTES,
        &BODY_STORE_OPERATION_COUNT,
        &BODY_STORE_OPERATION_DURATION,
        &BODY_STORE_BYTES,
        &DECODE_BUDGET_WAIT_DURATION,
        &DECODE_BUDGET_INFLIGHT_BYTES,
        &DECODE_BUDGET_WAITING,
        &ADDRESS_VAULT_WRITE_COUNT,
        &USER_VAULT_WRITE_COUNT,
    ];

    /// Those this release does not record yet: none.
    pub static NOT_RECORDED: [&Metric; 0] = [];

    /// Those of what a Rust server does not have: Node's queue (it decodes each payload while it
    /// answers its request, and keeps none waiting, Node's `TelemetryBodyStore` and
    /// `TelemetryDecodeByteBudget`); a write held for room in the buffer (it refuses one when the
    /// buffer is full); and Security Events' vaults (it keeps no address or user a scrub rule hid).
    pub static NO_COUNTERPART: [&Metric; 9] = [
        &BODY_STORE_OPERATION_COUNT,
        &BODY_STORE_OPERATION_DURATION,
        &BODY_STORE_BYTES,
        &DECODE_BUDGET_WAIT_DURATION,
        &DECODE_BUDGET_INFLIGHT_BYTES,
        &DECODE_BUDGET_WAITING,
        &FANIN_CAPACITY_WAITERS,
        &ADDRESS_VAULT_WRITE_COUNT,
        &USER_VAULT_WRITE_COUNT,
    ];

    /// The signal and surface a route's requests are counted under (Node's
    /// `ingestMetricsMiddleware(signal, surface)`): `telemetry.signal`, such as `logs`, and
    /// `telemetry.surface`, such as `fluent` or `otel-logs`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct IngestRoute {
        /// `telemetry.signal`.
        pub signal: &'static str,
        /// `telemetry.surface`.
        pub surface: &'static str,
    }

    impl IngestRoute {
        /// The route of `signal`, arriving by `surface`.
        pub const fn new(signal: &'static str, surface: &'static str) -> Self {
            Self { signal, surface }
        }
    }

    /// What an answer says of the request (`outcome`): `accepted` for 2xx, `rejected` for 4xx,
    /// and `error` for anything else, a client that left before any answer among them: its
    /// sender saw no success, and will send it again.
    pub fn outcome_of(status_code: u16) -> &'static str {
        match status_code {
            200..=299 => "accepted",
            400..=499 => "rejected",
            _ => "error",
        }
    }

    /// Records a payload as it was received, before its coding is undone (`emitPayloadBytes`):
    /// its size, and the bytes taken in. An empty one records nothing.
    pub fn record_payload(route: IngestRoute, bytes: u64) {
        if bytes == 0 {
            return;
        }
        let attributes = [
            ("telemetry.signal", route.signal),
            ("telemetry.surface", route.surface),
        ];
        REQUEST_PAYLOAD_SIZE.record(bytes as f64, &attributes);
        BYTES.add(bytes as f64, &attributes);
    }

    /// Records one request a route or a protocol took in
    /// (`IngestRequestMetrics.recordProtocolIngest`): counted, and timed, by `outcome`, with
    /// its payload as it was received.
    pub fn record_request(route: IngestRoute, outcome: &str, duration_ms: f64, payload_bytes: u64) {
        record_payload(route, payload_bytes);
        record_answer(route, outcome, duration_ms, &[]);
    }

    /// Counts one request or batch refused, shed or dropped before it was stored
    /// (`telemetry.ingest.rejected.count`), by its `signal` (`all` for a refusal of its key,
    /// which every signal shares), the `surface` it came by and Node's `reason`.
    pub fn count_rejected(signal: &str, surface: &str, reason: &str) {
        REJECTED_COUNT.add(
            1.0,
            &[
                ("telemetry.signal", signal),
                ("telemetry.surface", surface),
                ("reason", reason),
            ],
        );
    }

    /// Counts and times one request by `outcome`, with any `more` attributes it is counted
    /// under (session replay's gate reason).
    pub fn record_answer(
        route: IngestRoute,
        outcome: &str,
        duration_ms: f64,
        more: &[(&str, &str)],
    ) {
        let mut attributes = vec![
            ("telemetry.signal", route.signal),
            ("telemetry.surface", route.surface),
            ("outcome", outcome),
        ];
        attributes.extend_from_slice(more);
        REQUEST_COUNT.add(1.0, &attributes);
        REQUEST_DURATION.record(duration_ms.max(0.0), &attributes);
    }
}

/// Workflows, runbooks, the runner and AI, as AppMetrics.ts defines them: each run and step,
/// each call to an AI model and the tokens it used, and each tool OneUptime AI and its MCP
/// server ran.
pub mod automation {
    use super::{
        counter, histogram, up_down_counter, Metric, GEN_AI_DURATION_BUCKETS_IN_MS,
        HTTP_DURATION_BUCKETS_IN_MS, WORKER_JOB_DURATION_BUCKETS_IN_MS,
    };

    const RUN: &[&str] = &["outcome", "mode"];
    const COMPONENT: &[&str] = &["workflow.component.id", "outcome"];
    const STEP: &[&str] = &["runbook.step.type", "outcome"];
    const RUNNER_JOB: &[&str] = &["job.kind", "job.subtype", "outcome"];
    const GEN_AI: &[&str] = &[
        "gen_ai.provider.name",
        "gen_ai.request.model",
        "gen_ai.operation.name",
        "outcome",
    ];
    const AI_TOOL: &[&str] = &["ai.tool.name", "outcome"];
    const MCP_TOOL: &[&str] = &["mcp.tool.name", "outcome"];

    pub static WORKFLOW_RUN_COUNT: Metric = counter(
        "oneuptime.workflow.run.count",
        "1",
        RUN,
        "Number of workflow executions completed, partitioned by outcome and execution mode.",
    );
    pub static WORKFLOW_RUN_DURATION: Metric = histogram(
        "oneuptime.workflow.run.duration",
        "ms",
        RUN,
        WORKER_JOB_DURATION_BUCKETS_IN_MS,
        "Duration of workflow executions.",
    );
    pub static WORKFLOW_COMPONENT_COUNT: Metric = counter(
        "oneuptime.workflow.component.count",
        "1",
        COMPONENT,
        "Number of workflow components executed, partitioned by component id and outcome.",
    );
    pub static WORKFLOW_COMPONENT_DURATION: Metric = histogram(
        "oneuptime.workflow.component.duration",
        "ms",
        COMPONENT,
        HTTP_DURATION_BUCKETS_IN_MS,
        "Duration of individual workflow component executions.",
    );
    pub static RUNBOOK_EXECUTION_COUNT: Metric = counter(
        "oneuptime.runbook.execution.count",
        "1",
        &["outcome"],
        "Number of runbook executions processed, partitioned by outcome.",
    );
    pub static RUNBOOK_EXECUTION_DURATION: Metric = histogram(
        "oneuptime.runbook.execution.duration",
        "ms",
        &["outcome"],
        WORKER_JOB_DURATION_BUCKETS_IN_MS,
        "Duration of runbook execution passes.",
    );
    pub static RUNBOOK_STEP_COUNT: Metric = counter(
        "oneuptime.runbook.step.count",
        "1",
        STEP,
        "Number of runbook steps executed, partitioned by step type and outcome.",
    );
    pub static RUNBOOK_STEP_DURATION: Metric = histogram(
        "oneuptime.runbook.step.duration",
        "ms",
        STEP,
        WORKER_JOB_DURATION_BUCKETS_IN_MS,
        "Duration of individual runbook step executions.",
    );
    pub static RUNNER_JOB_COUNT: Metric = counter(
        "oneuptime.runner.job.count",
        "1",
        RUNNER_JOB,
        "Number of jobs executed by the OneUptime Runner, partitioned by kind (runbook or code_fix), subtype, and outcome.",
    );
    pub static RUNNER_JOB_DURATION: Metric = histogram(
        "oneuptime.runner.job.duration",
        "ms",
        RUNNER_JOB,
        WORKER_JOB_DURATION_BUCKETS_IN_MS,
        "Duration of jobs executed by the OneUptime Runner.",
    );
    pub static RUNNER_JOB_ACTIVE: Metric = up_down_counter(
        "oneuptime.runner.job.active",
        "1",
        &["job.kind"],
        "Number of jobs currently executing on this OneUptime Runner, partitioned by kind.",
    );
    pub static GEN_AI_OPERATION_COUNT: Metric = counter(
        "gen_ai.client.operation.count",
        "1",
        GEN_AI,
        "Number of LLM / GenAI client calls made by OneUptime, partitioned by provider, model, operation, and outcome.",
    );
    pub static GEN_AI_OPERATION_DURATION: Metric = histogram(
        "gen_ai.client.operation.duration",
        "ms",
        GEN_AI,
        GEN_AI_DURATION_BUCKETS_IN_MS,
        "Duration of LLM / GenAI client calls made by OneUptime.",
    );
    pub static GEN_AI_TOKEN_USAGE: Metric = counter(
        "gen_ai.client.token.usage",
        "1",
        &[
            "gen_ai.provider.name",
            "gen_ai.request.model",
            "gen_ai.token.type",
        ],
        "Number of tokens consumed by OneUptime LLM calls, partitioned by provider, model, and token type (input, output, cache_read, cache_creation).",
    );
    pub static AI_TOOL_CALL_COUNT: Metric = counter(
        "oneuptime.ai.tool.call.count",
        "1",
        AI_TOOL,
        "Number of AI chat agent tool executions, partitioned by tool name and outcome.",
    );
    pub static AI_TOOL_CALL_DURATION: Metric = histogram(
        "oneuptime.ai.tool.call.duration",
        "ms",
        AI_TOOL,
        HTTP_DURATION_BUCKETS_IN_MS,
        "Duration of AI chat agent tool executions.",
    );
    pub static MCP_TOOL_CALL_COUNT: Metric = counter(
        "oneuptime.mcp.tool.call.count",
        "1",
        MCP_TOOL,
        "Number of MCP tool calls handled, partitioned by tool name and outcome.",
    );
    pub static MCP_TOOL_CALL_DURATION: Metric = histogram(
        "oneuptime.mcp.tool.call.duration",
        "ms",
        MCP_TOOL,
        HTTP_DURATION_BUCKETS_IN_MS,
        "Duration of MCP tool call executions.",
    );

    /// Every metric of the page's workflows, runbooks, runner and AI table, in its order.
    pub static ALL: [&Metric; 18] = [
        &WORKFLOW_RUN_COUNT,
        &WORKFLOW_RUN_DURATION,
        &WORKFLOW_COMPONENT_COUNT,
        &WORKFLOW_COMPONENT_DURATION,
        &RUNBOOK_EXECUTION_COUNT,
        &RUNBOOK_EXECUTION_DURATION,
        &RUNBOOK_STEP_COUNT,
        &RUNBOOK_STEP_DURATION,
        &RUNNER_JOB_COUNT,
        &RUNNER_JOB_DURATION,
        &RUNNER_JOB_ACTIVE,
        &GEN_AI_OPERATION_COUNT,
        &GEN_AI_OPERATION_DURATION,
        &GEN_AI_TOKEN_USAGE,
        &AI_TOOL_CALL_COUNT,
        &AI_TOOL_CALL_DURATION,
        &MCP_TOOL_CALL_COUNT,
        &MCP_TOOL_CALL_DURATION,
    ];

    /// Every workflow, runbook, runner and AI metric is recorded.
    pub static NOT_RECORDED: [&Metric; 0] = [];

    /// Kind of job executed by the OneUptime Runner (`job.kind` on `oneuptime.runner.job.*`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum RunnerJobKind {
        /// A runbook or AI command step (`runbook`).
        Runbook,
        /// An AI code-fix task (`code_fix`).
        CodeFix,
    }

    impl RunnerJobKind {
        /// The job kind as Node's Runner records it (`job.kind`).
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Runbook => "runbook",
                Self::CodeFix => "code_fix",
            }
        }
    }

    /// RAII guard incrementing `oneuptime.runner.job.active` by `+1` on start and `-1` on drop
    /// so active runner job counts stay balanced even on early return or error.
    #[derive(Debug)]
    pub struct RunnerJobActiveGuard {
        kind: RunnerJobKind,
    }

    impl Drop for RunnerJobActiveGuard {
        fn drop(&mut self) {
            RUNNER_JOB_ACTIVE.add(-1.0, &[("job.kind", self.kind.as_str())]);
        }
    }

    /// Marks one runner job of `kind` as active in `oneuptime.runner.job.active` until the
    /// returned guard is dropped (Node's `AppMetrics.getRunnerJobsActive()`).
    pub fn start_runner_job(kind: RunnerJobKind) -> RunnerJobActiveGuard {
        RUNNER_JOB_ACTIVE.add(1.0, &[("job.kind", kind.as_str())]);
        RunnerJobActiveGuard { kind }
    }

    /// Records one finished runner job in `oneuptime.runner.job.count` and
    /// `oneuptime.runner.job.duration` (`RunbookExecutor.ts` / `PollCodeFixWork.ts`).
    pub fn record_runner_job(kind: RunnerJobKind, subtype: &str, outcome: &str, duration_ms: f64) {
        let subtype = bounded_name(subtype);
        let outcome = bounded_name(outcome);
        record(
            &RUNNER_JOB_COUNT,
            &RUNNER_JOB_DURATION,
            duration_ms,
            &[
                ("job.kind", kind.as_str()),
                ("job.subtype", &subtype),
                ("outcome", &outcome),
            ],
        );
    }

    /// The name a value is counted under, as Node cut it: at most 64 characters, `unknown` for
    /// none.
    pub fn bounded_name(name: &str) -> String {
        let name = name.trim();
        if name.is_empty() {
            return "unknown".to_string();
        }
        name.chars().take(64).collect()
    }

    /// Counts and times a run or a call: `count` once and `duration` by `duration_ms`, under
    /// `attributes`.
    pub fn record(
        count: &'static Metric,
        duration: &'static Metric,
        duration_ms: f64,
        attributes: &[(&str, &str)],
    ) {
        count.add(1.0, attributes);
        duration.record(duration_ms.max(0.0), attributes);
    }
}

/// Sign-ins, limits, billing and integrations, as AppMetrics.ts defines them: each sign-in
/// attempt, each request a rate limit refused, and the billing, license, marketplace and
/// connection reads' runs.
pub mod access {
    use super::{
        counter, gauge, histogram, Metric, BILLING_METERED_REPORT_PASS_DURATION_BUCKETS_IN_SECONDS,
        OTEL_DEFAULT_HISTOGRAM_BUCKETS,
    };

    pub static AUTH_ATTEMPT_COUNT: Metric = counter(
        "oneuptime.auth.attempt.count",
        "1",
        &["auth.method", "outcome"],
        "Number of authentication attempts handled by Identity endpoints, partitioned by method and outcome.",
    );
    pub static RATE_LIMIT_REJECTED_COUNT: Metric = counter(
        "oneuptime.rate_limit.rejected.count",
        "1",
        &["rate_limit.scope", "rate_limit.granularity"],
        "Number of requests refused by Redis-backed rate limiters, partitioned by scope and granularity.",
    );
    pub static RATE_LIMIT_UNAVAILABLE_COUNT: Metric = counter(
        "oneuptime.rate_limit.unavailable.count",
        "1",
        &[],
        "Number of rate-limit evaluations that failed due to Redis unavailability or unexpected pipeline responses.",
    );
    pub static CONNECTION_READ_DUE_UNCLAIMED: Metric = histogram(
        "oneuptime.connection_read.due_unclaimed",
        "1",
        &["connection.kind", "reason"],
        OTEL_DEFAULT_HISTOGRAM_BUCKETS,
        "Number of connections due for a scheduled read that a scheduler tick left for the next minute, partitioned by connection kind and the reason the tick stopped.",
    );
    pub static LICENSE_SYNC_COUNT: Metric = counter(
        "oneuptime.license.sync.count",
        "1",
        &["outcome"],
        "Number of enterprise license sync / user-count report runs, partitioned by outcome.",
    );
    pub static BILLING_WEBHOOK_COUNT: Metric = counter(
        "oneuptime.billing.webhook.count",
        "1",
        &["billing.event.type", "outcome"],
        "Number of billing provider webhook events processed, partitioned by event type and outcome.",
    );
    pub static BILLING_METERED_REPORT_COUNT: Metric = counter(
        "oneuptime.billing.metered_report.count",
        "1",
        &["billing.product", "outcome"],
        "Number of metered billing usage reports submitted per product, partitioned by product and outcome.",
    );
    pub static BILLING_METERED_REPORT_PASS_COUNT: Metric = counter(
        "oneuptime.billing.metered_report.pass.count",
        "1",
        &["event"],
        "Passes of the daily metered usage report over every project, partitioned by event (started, finished).",
    );
    pub static BILLING_METERED_REPORT_PASS_DURATION: Metric = histogram(
        "oneuptime.billing.metered_report.pass.duration",
        "s",
        &[],
        BILLING_METERED_REPORT_PASS_DURATION_BUCKETS_IN_SECONDS,
        "How long a pass of the daily metered usage report took, from its start to its last project, over all of its runs.",
    );
    pub static BILLING_METERED_REPORT_PASS_PROJECTS_LEFT: Metric = gauge(
        "oneuptime.billing.metered_report.pass.projects_left",
        "1",
        &[],
        "Projects the daily metered usage report's pass under way has still to report, as its last run on this server left it.",
    );
    pub static MARKETPLACE_USAGE_REPORT_COUNT: Metric = counter(
        "oneuptime.marketplace.usage_report.count",
        "1",
        &["marketplace.provider", "outcome"],
        "Number of cloud marketplace usage reports dispatched, partitioned by marketplace provider and outcome.",
    );

    /// Every metric of the page's sign-ins, limits, billing and integrations table, in its order.
    pub static ALL: [&Metric; 11] = [
        &AUTH_ATTEMPT_COUNT,
        &RATE_LIMIT_REJECTED_COUNT,
        &RATE_LIMIT_UNAVAILABLE_COUNT,
        &CONNECTION_READ_DUE_UNCLAIMED,
        &LICENSE_SYNC_COUNT,
        &BILLING_WEBHOOK_COUNT,
        &BILLING_METERED_REPORT_COUNT,
        &BILLING_METERED_REPORT_PASS_COUNT,
        &BILLING_METERED_REPORT_PASS_DURATION,
        &BILLING_METERED_REPORT_PASS_PROJECTS_LEFT,
        &MARKETPLACE_USAGE_REPORT_COUNT,
    ];

    /// Every sign-in, rate-limit, integration-read, license, billing and marketplace metric
    /// is recorded.
    pub static NOT_RECORDED: [&Metric; 0] = [];

    /// How a sign-in attempt was made (`auth.method`, Node's `AuthMetricMethod`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum AuthMethod {
        /// An email and its password.
        Password,
        /// A passkey.
        Passkey,
        /// A link sent by email.
        MagicLink,
        /// A new account.
        SignUp,
        /// A session's refresh token.
        RefreshToken,
    }

    impl AuthMethod {
        /// The method as Node counts it.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Password => "password",
                Self::Passkey => "passkey",
                Self::MagicLink => "magic_link",
                Self::SignUp => "signup",
                Self::RefreshToken => "refresh_token",
            }
        }
    }

    /// Counts one sign-in attempt answered with `status_code` (`trackAuthAttempt`): `success`
    /// for 2xx and 3xx, `failure` for anything else.
    pub fn count_auth_attempt(method: AuthMethod, status_code: u16) {
        let outcome = if (200..400).contains(&status_code) {
            "success"
        } else {
            "failure"
        };
        AUTH_ATTEMPT_COUNT.add(
            1.0,
            &[("auth.method", method.as_str()), ("outcome", outcome)],
        );
    }

    /// Which count of a client refused it (`rate_limit.granularity`): its address, its IPv6
    /// `/64`, or a fixed count of its own.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum RateLimitGranularity {
        /// The client's address.
        Address,
        /// The IPv6 `/64` it is in.
        Ipv6Network,
        /// A count that is not the client's address (an account, a key).
        Fixed,
    }

    impl RateLimitGranularity {
        /// The granularity as Node counts it.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Address => "address",
                Self::Ipv6Network => "ipv6_network",
                Self::Fixed => "fixed",
            }
        }
    }

    /// Counts a request a rate limit refused (`ClientRateLimitCounter.recordRefusal`): by the
    /// limit's scope, cut to 64 characters as Node cut it, and its granularity.
    pub fn count_rate_limit_refusal(scope: &str, granularity: RateLimitGranularity) {
        let scope = if scope.is_empty() { "unknown" } else { scope };
        let scope: String = scope.chars().take(64).collect();
        RATE_LIMIT_REJECTED_COUNT.add(
            1.0,
            &[
                ("rate_limit.scope", scope.as_str()),
                ("rate_limit.granularity", granularity.as_str()),
            ],
        );
    }

    /// Counts a rate limit that could not be counted, its store not answering
    /// (`ClientRateLimitCounter.recordUnavailable`).
    pub fn count_rate_limit_unavailable() {
        RATE_LIMIT_UNAVAILABLE_COUNT.add(1.0, &[]);
    }

    /// Outcome of an enterprise license user-count sync run (`oneuptime.license.sync.count`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum LicenseSyncOutcome {
        Success,
        Error,
        DowngradeRefused,
        Empty,
    }

    impl LicenseSyncOutcome {
        /// The outcome label as Node's `ReportUserCount.ts` records it.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Success => "success",
                Self::Error => "error",
                Self::DowngradeRefused => "downgrade_refused",
                Self::Empty => "empty",
            }
        }
    }

    /// Counts one enterprise license sync / user-count report run (`oneuptime.license.sync.count`).
    pub fn count_license_sync(outcome: LicenseSyncOutcome) {
        LICENSE_SYNC_COUNT.add(1.0, &[("outcome", outcome.as_str())]);
    }

    /// Outcome of processing a Stripe billing webhook event (`oneuptime.billing.webhook.count`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum BillingWebhookOutcome {
        Processed,
        Ignored,
        Error,
    }

    impl BillingWebhookOutcome {
        /// The outcome label as Node's `StripeBillingProvider.ts` records it.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Processed => "processed",
                Self::Ignored => "ignored",
                Self::Error => "error",
            }
        }
    }

    /// Counts one billing provider webhook event (`oneuptime.billing.webhook.count`).
    pub fn count_billing_webhook(event_type: &str, outcome: BillingWebhookOutcome) {
        let event_type = if event_type.trim().is_empty() {
            "unknown"
        } else {
            event_type.trim()
        };
        BILLING_WEBHOOK_COUNT.add(
            1.0,
            &[
                ("billing.event.type", event_type),
                ("outcome", outcome.as_str()),
            ],
        );
    }

    /// Counts one metered billing usage submission per product (`oneuptime.billing.metered_report.count`).
    pub fn count_billing_metered_report(product: &str, success: bool) {
        let product = if product.trim().is_empty() {
            "unknown"
        } else {
            product.trim()
        };
        let outcome = if success { "success" } else { "error" };
        BILLING_METERED_REPORT_COUNT
            .add(1.0, &[("billing.product", product), ("outcome", outcome)]);
    }

    /// Counts the start of a daily metered usage report pass (`oneuptime.billing.metered_report.pass.count`).
    pub fn count_billing_metered_report_pass_started() {
        BILLING_METERED_REPORT_PASS_COUNT.add(1.0, &[("event", "started")]);
    }

    /// Counts the completion of a daily metered usage report pass and records its total duration
    /// in seconds (`oneuptime.billing.metered_report.pass.{count,duration}`).
    pub fn record_billing_metered_report_pass_finished(duration_seconds: f64) {
        BILLING_METERED_REPORT_PASS_COUNT.add(1.0, &[("event", "finished")]);
        if duration_seconds.is_finite() {
            BILLING_METERED_REPORT_PASS_DURATION.record(duration_seconds.max(0.0), &[]);
        }
    }

    /// How long the last `projects_left` measurement stays reported (`PROJECTS_LEFT_REPORTED_FOR_MS`, 2h).
    const METERED_PROJECTS_LEFT_TTL: std::time::Duration =
        std::time::Duration::from_secs(2 * 60 * 60);

    /// Records how many projects remain in the current metered usage report pass on this server
    /// (`oneuptime.billing.metered_report.pass.projects_left`), staying observable for up to two
    /// hours after the last run (matching `MeteredReportPass.ts`).
    pub fn set_billing_metered_report_pass_projects_left(count: u64) {
        static LAST_PROJECTS_LEFT: std::sync::OnceLock<
            parking_lot::Mutex<Option<(u64, std::time::Instant)>>,
        > = std::sync::OnceLock::new();
        static REGISTERED: std::sync::Once = std::sync::Once::new();
        let state = LAST_PROJECTS_LEFT.get_or_init(|| parking_lot::Mutex::new(None));
        *state.lock() = Some((count, std::time::Instant::now()));
        REGISTERED.call_once(|| {
            BILLING_METERED_REPORT_PASS_PROJECTS_LEFT.observe(move || {
                let Some((left, measured_at)) = *state.lock() else {
                    return Vec::new();
                };
                if measured_at.elapsed() > METERED_PROJECTS_LEFT_TTL {
                    return Vec::new();
                }
                vec![(left as f64, Vec::new())]
            });
        });
    }

    /// Outcome of dispatching one cloud marketplace usage report (`oneuptime.marketplace.usage_report.count`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum MarketplaceUsageReportOutcome {
        Expired,
        Accepted,
        Retry,
        Failed,
    }

    impl MarketplaceUsageReportOutcome {
        /// The outcome label as Node's `MarketplaceUsageReporter.ts` records it.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Expired => "expired",
                Self::Accepted => "accepted",
                Self::Retry => "retry",
                Self::Failed => "failed",
            }
        }
    }

    /// Counts one cloud marketplace usage report dispatch (`oneuptime.marketplace.usage_report.count`).
    pub fn count_marketplace_usage_report(provider: &str, outcome: MarketplaceUsageReportOutcome) {
        let provider = if provider.trim().is_empty() {
            "unknown"
        } else {
            provider.trim()
        };
        MARKETPLACE_USAGE_REPORT_COUNT.add(
            1.0,
            &[
                ("marketplace.provider", provider),
                ("outcome", outcome.as_str()),
            ],
        );
    }
}

/// The metrics of the page's Valkey, caches and locks table, as AppMetrics.ts defines them:
/// the connection to Valkey, the lookups of the caches, and the locks and permits shared
/// through it.
pub mod cache {
    use super::{counter, gauge, histogram, Metric, SEMAPHORE_ACQUIRE_DURATION_BUCKETS_IN_MS};

    pub static REDIS_RECONNECT_COUNT: Metric = counter(
        "oneuptime.redis.reconnect.count",
        "1",
        &["redis.client"],
        "Number of Valkey/Redis reconnect attempts, partitioned by client role (primary, bullmq, bullmq-fail-fast or job-data).",
    );
    pub static REDIS_CONNECTED: Metric = gauge(
        "oneuptime.redis.connected",
        "1",
        &["redis.client"],
        "Whether the Valkey/Redis client is in the ready state (1 = connected, 0 = disconnected), partitioned by client role.",
    );
    pub static CACHE_REQUEST_COUNT: Metric = counter(
        "oneuptime.cache.request.count",
        "1",
        &["cache.tier", "outcome"],
        "Number of cache lookups, partitioned by tier (redis, memory_ttl, memory_lru) and outcome (hit, miss, error).",
    );
    pub static CACHE_EVICTION_COUNT: Metric = counter(
        "oneuptime.cache.eviction.count",
        "1",
        &["cache.tier", "reason"],
        "Number of in-memory cache evictions or rejections, partitioned by tier and reason (capacity, ttl, oversized).",
    );
    pub static CACHE_RULE_SET_GENERATION_COUNT: Metric = counter(
        "oneuptime.cache.rule_set.generation.count",
        "1",
        &["scope", "cause"],
        "Number of new generations of the projects' kept rules, partitioned by scope (project, every_project) and cause (rule, named_record_deleted, named_record_written, unknown). An every_project generation makes every process read every project's rules again.",
    );
    pub static SEMAPHORE_ACQUIRE_COUNT: Metric = counter(
        "oneuptime.semaphore.acquire.count",
        "1",
        &["semaphore.kind", "semaphore.namespace", "outcome"],
        "Number of distributed Redis lock/permit acquisition attempts, partitioned by kind, namespace, and outcome.",
    );
    pub static SEMAPHORE_ACQUIRE_DURATION: Metric = histogram(
        "oneuptime.semaphore.acquire.duration",
        "ms",
        &["semaphore.kind", "semaphore.namespace", "outcome"],
        SEMAPHORE_ACQUIRE_DURATION_BUCKETS_IN_MS,
        "Duration of distributed Redis lock/permit acquisitions, partitioned by kind, namespace, and outcome.",
    );
    pub static SEMAPHORE_LOCK_LOST_COUNT: Metric = counter(
        "oneuptime.semaphore.lock_lost.count",
        "1",
        &["semaphore.kind", "semaphore.namespace"],
        "Number of held distributed locks or permits lost before release, partitioned by kind and namespace.",
    );

    /// Every metric of the page's Valkey, caches and locks table, in its order.
    pub static ALL: [&Metric; 8] = [
        &REDIS_RECONNECT_COUNT,
        &REDIS_CONNECTED,
        &CACHE_REQUEST_COUNT,
        &CACHE_EVICTION_COUNT,
        &CACHE_RULE_SET_GENERATION_COUNT,
        &SEMAPHORE_ACQUIRE_COUNT,
        &SEMAPHORE_ACQUIRE_DURATION,
        &SEMAPHORE_LOCK_LOST_COUNT,
    ];

    /// Those this release does not record yet: none.
    pub static NOT_RECORDED: [&Metric; 0] = [];

    /// Those a Rust server has nothing to record of: it keeps no project's rules between the
    /// incidents and alerts it creates, reading them each time, so no generation of them starts.
    pub static NO_COUNTERPART: [&Metric; 1] = [&CACHE_RULE_SET_GENERATION_COUNT];

    /// Counts a reconnection of the Valkey client `client` (`redis.client`: `primary`).
    pub fn count_valkey_reconnect(client: &str) {
        REDIS_RECONNECT_COUNT.add(1.0, &[("redis.client", client)]);
    }

    /// Reads whether the Valkey client `client` is connected with `is_connected`, `1` or `0`,
    /// each time the metrics are sent (`registerRedisConnectionGauge`). A later reader takes the
    /// place of an earlier one.
    pub fn observe_valkey_connection(
        client: &'static str,
        is_connected: impl Fn() -> bool + Send + Sync + 'static,
    ) {
        REDIS_CONNECTED.observe(move || {
            let connected = if is_connected() { 1.0 } else { 0.0 };
            vec![(
                connected,
                vec![("redis.client".to_string(), client.to_string())],
            )]
        });
    }

    /// What a lookup of a cache found (`outcome`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum CacheOutcome {
        /// The value was there.
        Hit,
        /// It was not.
        Miss,
        /// The cache could not be asked.
        Error,
    }

    impl CacheOutcome {
        /// The outcome as Node counts it.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Hit => "hit",
                Self::Miss => "miss",
                Self::Error => "error",
            }
        }
    }

    /// Which cache tier answered a lookup or evicted an entry (`cache.tier`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum CacheTier {
        /// Shared Valkey / Redis cache (`redis`).
        Redis,
        /// In-memory TTL cache (`memory_ttl`).
        MemoryTtl,
        /// In-memory LRU / byte-bounded cache (`memory_lru`).
        MemoryLru,
    }

    impl CacheTier {
        /// Exact `cache.tier` label matching Node's `GlobalCache`, `InMemoryTTLCache`, and
        /// `InMemoryLruCache`.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Redis => "redis",
                Self::MemoryTtl => "memory_ttl",
                Self::MemoryLru => "memory_lru",
            }
        }
    }

    /// Why an in-memory cache dropped or refused an entry (`reason`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum EvictionReason {
        /// Evicted to stay within max entries or max bytes (`capacity`).
        Capacity,
        /// Expired past its time-to-live (`ttl`).
        Ttl,
        /// Refused on write because the entry exceeded the cache's size limit (`oversized`).
        Oversized,
    }

    impl EvictionReason {
        /// Exact `reason` label matching Node's `InMemoryTTLCache` and `InMemoryLruCache`.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Capacity => "capacity",
                Self::Ttl => "ttl",
                Self::Oversized => "oversized",
            }
        }
    }

    /// Counts `count` lookups of `tier` that ended with `outcome` (`oneuptime.cache.request.count`).
    pub fn count_cache_lookups(tier: CacheTier, outcome: CacheOutcome, count: u64) {
        if count == 0 {
            return;
        }
        CACHE_REQUEST_COUNT.add(
            count as f64,
            &[("cache.tier", tier.as_str()), ("outcome", outcome.as_str())],
        );
    }

    /// Counts `count` lookups of the cache every server shares, Valkey (`cache.tier`: `redis`),
    /// that found `outcome` (`GlobalCache.recordCacheMetric`).
    pub fn count_shared_cache_lookups(outcome: CacheOutcome, count: u64) {
        count_cache_lookups(CacheTier::Redis, outcome, count);
    }

    /// Counts `count` entries dropped or refused by an in-memory cache of `tier` for `reason`
    /// (`oneuptime.cache.eviction.count`).
    pub fn count_cache_eviction(tier: CacheTier, reason: EvictionReason, count: u64) {
        if count == 0 {
            return;
        }
        CACHE_EVICTION_COUNT.add(
            count as f64,
            &[("cache.tier", tier.as_str()), ("reason", reason.as_str())],
        );
    }

    /// What was taken: a lock, held by one at a time, or a permit of a pool (`semaphore.kind`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SemaphoreKind {
        /// A lock (`Semaphore.lock`).
        Lock,
        /// A permit (`Semaphore.acquirePermit`).
        Permit,
    }

    impl SemaphoreKind {
        /// The kind as Node counts it.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Lock => "lock",
                Self::Permit => "permit",
            }
        }
    }

    /// How an attempt to take a lock or a permit ended (`outcome`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SemaphoreOutcome {
        /// It was taken.
        Acquired,
        /// Someone else held it for as long as it was tried for.
        Timeout,
        /// Valkey could not be asked.
        Error,
    }

    impl SemaphoreOutcome {
        /// The outcome as Node counts it.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Acquired => "acquired",
                Self::Timeout => "timeout",
                Self::Error => "error",
            }
        }
    }

    /// The namespace a lock or a permit is counted under (`boundedSemaphoreNamespace`): `dynamic`
    /// for one that is empty or holds an id, so the series stay few, else cut to 64 characters.
    pub fn semaphore_namespace(namespace: &str) -> String {
        if namespace.is_empty() || holds_uuid(namespace) {
            return "dynamic".to_string();
        }
        namespace.chars().take(64).collect()
    }

    /// Whether `text` holds a UUID anywhere, in either case (Node's `UUID_PATTERN`).
    fn holds_uuid(text: &str) -> bool {
        const GROUPS: [usize; 5] = [8, 4, 4, 4, 12];
        let bytes = text.as_bytes();
        (0..bytes.len()).any(|start| {
            let mut at = start;
            GROUPS.iter().enumerate().all(|(group, &length)| {
                if group > 0 {
                    if bytes.get(at) != Some(&b'-') {
                        return false;
                    }
                    at += 1;
                }
                let hex = bytes
                    .get(at..at + length)
                    .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit));
                at += length;
                hex
            })
        })
    }

    /// Counts one attempt to take a lock or a permit of `namespace`, and how long it took
    /// (`recordSemaphoreAcquire`).
    pub fn record_semaphore_acquire(
        kind: SemaphoreKind,
        namespace: &str,
        outcome: SemaphoreOutcome,
        duration_ms: f64,
    ) {
        let namespace = semaphore_namespace(namespace);
        let attributes = [
            ("semaphore.kind", kind.as_str()),
            ("semaphore.namespace", namespace.as_str()),
            ("outcome", outcome.as_str()),
        ];
        SEMAPHORE_ACQUIRE_COUNT.add(1.0, &attributes);
        SEMAPHORE_ACQUIRE_DURATION.record(duration_ms.max(0.0), &attributes);
    }

    /// Counts a lock or a permit of `namespace` lost before it was given back
    /// (`recordSemaphoreLockLost`).
    pub fn count_semaphore_lock_lost(kind: SemaphoreKind, namespace: &str) {
        let namespace = semaphore_namespace(namespace);
        SEMAPHORE_LOCK_LOST_COUNT.add(
            1.0,
            &[
                ("semaphore.kind", kind.as_str()),
                ("semaphore.namespace", namespace.as_str()),
            ],
        );
    }
}

/// The metrics of the page's live updates table, as AppMetrics.ts defines them: the pages
/// connected, what they follow, and the changes told to them.
pub mod realtime {
    use super::{
        counter, gauge, histogram, Metric, REALTIME_BEFORE_WRITE_DECISION_BUCKETS_IN_MS,
        REALTIME_CLUSTER_RPC_BUCKETS_IN_MS,
    };
    use std::sync::Arc;

    const TABLE: &str = "oneuptime.realtime.table";
    const EVENT_TYPE: &str = "oneuptime.realtime.event_type";
    const OUTCOME: &str = "oneuptime.realtime.outcome";
    const TRANSPORT: &str = "oneuptime.realtime.transport";

    pub static CONNECTIONS_ACTIVE: Metric = gauge(
        "oneuptime.realtime.connections.active",
        "1",
        &[],
        "Number of active Socket.IO client connections on this pod.",
    );
    pub static ROOMS_ACTIVE: Metric = gauge(
        "oneuptime.realtime.rooms.active",
        "1",
        &[],
        "Number of active Realtime model-event room scopes held on this pod.",
    );
    pub static PENDING_EVENTS: Metric = gauge(
        "oneuptime.realtime.pending_events",
        "1",
        &[],
        "Number of model events currently queued waiting for Realtime delivery on this pod.",
    );
    pub static JOIN_COUNT: Metric = counter(
        "oneuptime.realtime.join.count",
        "1",
        &[OUTCOME],
        "Number of Realtime room subscription requests handled, partitioned by outcome.",
    );
    pub static CONNECTION_COUNT: Metric = counter(
        "oneuptime.realtime.connection.count",
        "1",
        &[TRANSPORT],
        "Number of live updates connections accepted, partitioned by the transport they opened on (websocket or polling), and of long-polling connections that upgraded to WebSocket.",
    );
    pub static EVENT_COUNT: Metric = counter(
        "oneuptime.realtime.event.count",
        "1",
        &[TABLE, EVENT_TYPE, OUTCOME],
        "Number of Realtime model events enqueued, delivered, or dropped, partitioned by table, event type, and outcome.",
    );
    pub static CLUSTER_RPC_DURATION: Metric = histogram(
        "oneuptime.realtime.cluster.rpc.duration",
        "ms",
        &[OUTCOME],
        REALTIME_CLUSTER_RPC_BUCKETS_IN_MS,
        "Duration of cross-pod Socket.IO listener-discovery cluster RPCs, partitioned by outcome.",
    );
    pub static CLUSTER_RPC_TIMEOUT_COUNT: Metric = counter(
        "oneuptime.realtime.cluster.rpc.timeout.count",
        "1",
        &[],
        "Number of cross-pod Socket.IO listener-discovery cluster RPCs that timed out waiting for peer answers.",
    );
    pub static BEFORE_WRITE_DECISION_DURATION: Metric = histogram(
        "oneuptime.realtime.before_write.decision.duration",
        "ms",
        &[TABLE, EVENT_TYPE, OUTCOME],
        REALTIME_BEFORE_WRITE_DECISION_BUCKETS_IN_MS,
        "Time a write waited, before it was made, to learn who could read the records it changes or deletes, partitioned by table, kind of write and outcome.",
    );
    pub static BEFORE_WRITE_DECISION_SKIPPED_COUNT: Metric = counter(
        "oneuptime.realtime.before_write.decision.skipped.count",
        "1",
        &[TABLE, EVENT_TYPE],
        "Decisions of who could read a record before a write that were not made, because no read is narrowed by the columns the write names, partitioned by table and kind of write.",
    );

    /// Every metric of the page's live updates table, in its order.
    pub static ALL: [&Metric; 10] = [
        &CONNECTIONS_ACTIVE,
        &ROOMS_ACTIVE,
        &PENDING_EVENTS,
        &JOIN_COUNT,
        &CONNECTION_COUNT,
        &EVENT_COUNT,
        &CLUSTER_RPC_DURATION,
        &CLUSTER_RPC_TIMEOUT_COUNT,
        &BEFORE_WRITE_DECISION_DURATION,
        &BEFORE_WRITE_DECISION_SKIPPED_COUNT,
    ];

    /// Those this release does not record yet: none.
    pub static NOT_RECORDED: [&Metric; 0] = [];

    /// Those a Rust server has nothing to record of: it does not look for the pages listening on
    /// the other servers. It sends each change to them all, and each tells its own pages; before
    /// a write that may take a record away from someone, it asks them all who among their own
    /// pages could read it (`BEFORE_WRITE_DECISION_DURATION`).
    pub static NO_COUNTERPART: [&Metric; 2] = [&CLUSTER_RPC_DURATION, &CLUSTER_RPC_TIMEOUT_COUNT];

    /// A gauge of what live updates hold, and its value of it.
    type LiveUpdatesGauge = (&'static Metric, fn(LiveUpdatesNow) -> usize);

    /// What live updates hold on this server now: the pages connected, the scopes (a project's
    /// table) they follow, and the changes waiting to be told.
    #[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
    pub struct LiveUpdatesNow {
        /// Connections (`clientsCount`).
        pub connections: usize,
        /// Scopes followed (`activeRoomScopeCounts.size`).
        pub rooms: usize,
        /// Changes waiting (`pendingEvents`).
        pub pending_events: usize,
    }

    /// Reads what live updates hold with `read` each time the metrics are sent
    /// (`registerRealtimeGauges`); `None` once there is nothing to read. A later reader takes
    /// the place of an earlier one.
    pub fn observe_live_updates(read: impl Fn() -> Option<LiveUpdatesNow> + Send + Sync + 'static) {
        let read = Arc::new(read);
        let gauges: [LiveUpdatesGauge; 3] = [
            (&CONNECTIONS_ACTIVE, |now| now.connections),
            (&ROOMS_ACTIVE, |now| now.rooms),
            (&PENDING_EVENTS, |now| now.pending_events),
        ];
        for (metric, value_of) in gauges {
            let read = Arc::clone(&read);
            metric.observe(move || {
                read()
                    .map(|now| vec![(value_of(now) as f64, Vec::new())])
                    .unwrap_or_default()
            });
        }
    }

    /// Counts a request to follow records, answered with `outcome` (`recordJoin`), in Node's
    /// words (`ListenToModelEventOutcome`).
    pub fn count_join(outcome: &str) {
        JOIN_COUNT.add(1.0, &[(OUTCOME, outcome)]);
    }

    /// Counts a connection taken on `transport` (`websocket` or `polling`), or a long-polling
    /// one's upgrade (`upgraded`) (`RealtimeTransports.record`).
    pub fn count_connection(transport: &str) {
        CONNECTION_COUNT.add(1.0, &[(TRANSPORT, transport)]);
    }

    /// What became of a change to tell the pages (`oneuptime.realtime.outcome`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum EventOutcome {
        /// Queued to be told.
        Enqueued,
        /// Told to at least one page.
        Delivered,
        /// Not queued: too many of its kind were waiting.
        Dropped,
    }

    impl EventOutcome {
        /// The outcome as Node counts it.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Enqueued => "enqueued",
                Self::Delivered => "delivered",
                Self::Dropped => "dropped",
            }
        }
    }

    /// Counts `count` changes of `table` of `event_type` (`Create`, `Update` or `Delete`) that
    /// came to `outcome` (`recordEvent`).
    pub fn count_events(table: &str, event_type: &str, outcome: EventOutcome, count: u64) {
        if count == 0 {
            return;
        }
        EVENT_COUNT.add(
            count as f64,
            &[
                (TABLE, table),
                (EVENT_TYPE, event_type),
                (OUTCOME, outcome.as_str()),
            ],
        );
    }

    /// How a decision of who could read a write's records before it ended
    /// (`oneuptime.realtime.outcome`, Node's `BeforeWriteDecisionOutcome`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum BeforeWriteOutcome {
        /// Nobody listening could read the records.
        NobodyCouldRead,
        /// Someone listening could: they hear of the write too.
        SomeoneCouldRead,
        /// Not decided in time: the write went ahead without it.
        TimedOut,
        /// Could not be decided.
        Failed,
    }

    impl BeforeWriteOutcome {
        /// The outcome as Node records it.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::NobodyCouldRead => "nobody_could_read",
                Self::SomeoneCouldRead => "someone_could_read",
                Self::TimedOut => "timed_out",
                Self::Failed => "failed",
            }
        }
    }

    /// Records how long a write of `table` (`Update` or `Delete`) waited, before it was made, to
    /// learn who could read its records, and how that ended (`recordBeforeWriteDecision`).
    pub fn record_before_write_decision(
        table: &str,
        event_type: &str,
        outcome: BeforeWriteOutcome,
        waited: std::time::Duration,
    ) {
        BEFORE_WRITE_DECISION_DURATION.record(
            waited.as_secs_f64() * 1000.0,
            &[
                (TABLE, table),
                (EVENT_TYPE, event_type),
                (OUTCOME, outcome.as_str()),
            ],
        );
    }

    /// Counts `decisions` of who could read a write's records before it that were not made: the
    /// write names no column any read of `table` is narrowed by
    /// (`recordBeforeWriteDecisionsSkipped`).
    pub fn count_before_write_decisions_skipped(table: &str, event_type: &str, decisions: u64) {
        if decisions == 0 {
            return;
        }
        BEFORE_WRITE_DECISION_SKIPPED_COUNT.add(
            decisions as f64,
            &[(TABLE, table), (EVENT_TYPE, event_type)],
        );
    }
}

/// The notifications OneUptime sends and the on-call work around them, as AppMetrics.ts and
/// `OnCallShiftReminderRunner` define them: the page's notifications and on-call table. What
/// each `notification.*` metric counts is `NotificationDeliveryMetrics`'s, recorded by
/// `ou-delivery-ledger`, which every sender tells what it sends.
pub mod notification {
    use super::{
        counter, histogram, Metric, NOTIFICATION_DELIVERY_DURATION_BUCKETS_IN_MS,
        NOTIFICATION_SEND_DURATION_BUCKETS_IN_MS, NOTIFICATION_SEND_LAG_BUCKETS_IN_MS,
        NOTIFICATION_TIME_TO_SEND_BUCKETS_IN_MS, ON_CALL_CALENDAR_RENDER_DURATION_BUCKETS_IN_MS,
        ON_CALL_CALENDAR_RENDER_EVENTS_BUCKETS,
    };

    /// The way a message went: `sms`, `call`, `push`, `custom_channel` and the rest.
    pub const CHANNEL: &str = "notification.channel";
    /// What it was handed to: `twilio`, `expo`, `smtp`, or `none` when it was not.
    pub const PROVIDER: &str = "notification.provider";
    /// Whose account it went out on: `global`, the server's own, or `project`.
    pub const PROVIDER_CONFIG: &str = "notification.provider.config";
    /// Whether it was a notification of an on-call page: `true` or `false`.
    pub const ON_CALL_PAGE: &str = "notification.on_call_page";
    /// How it went: `success`, `failure` or `not_sent`; for a final status, the status.
    pub const OUTCOME: &str = "outcome";
    /// Where a chat message went, or that a webhook went to a status page subscriber.
    pub const DESTINATION: &str = "notification.destination";
    /// The custom channel's id.
    pub const CUSTOM_CHANNEL_ID: &str = "notification.custom_channel.id";
    /// The custom channel's name.
    pub const CUSTOM_CHANNEL_NAME: &str = "notification.custom_channel.name";
    /// The kind of record that triggered notifications.
    pub const TRIGGER_TYPE: &str = "notification.trigger.type";
    /// Whether a monitor or a person created it.
    pub const TRIGGER_SOURCE: &str = "notification.trigger.source";
    /// The type of the monitor that created it.
    pub const MONITOR_TYPE: &str = "monitor.type";
    /// What an on-call page's time to send is measured from.
    pub const PAGE_START: &str = "notification.page.start";
    /// Which wait a notification sent later was due after.
    pub const SCHEDULE: &str = "notification.schedule";

    pub static TRIGGER_COUNT: Metric = counter(
        "notification.trigger.count",
        "1",
        &[TRIGGER_TYPE, TRIGGER_SOURCE, MONITOR_TYPE],
        "Number of records created that notify people - incidents, alerts and their episodes - partitioned by type, by whether a monitor or a person created them, and by the type of the monitor that triggered them.",
    );
    pub static SEND_COUNT: Metric = counter(
        "notification.send.count",
        "1",
        &[
            CHANNEL,
            PROVIDER,
            PROVIDER_CONFIG,
            ON_CALL_PAGE,
            OUTCOME,
            DESTINATION,
            CUSTOM_CHANNEL_ID,
            CUSTOM_CHANNEL_NAME,
        ],
        "Number of notifications handed to a provider (Twilio, an SMS and call gateway, a mail service, Expo, a custom channel and the like), partitioned by channel, provider and outcome: success, failure, or not_sent when the project deliberately did not send it.",
    );
    pub static SEND_DURATION: Metric = histogram(
        "notification.send.duration",
        "ms",
        &[
            CHANNEL,
            PROVIDER,
            PROVIDER_CONFIG,
            ON_CALL_PAGE,
            OUTCOME,
            DESTINATION,
            CUSTOM_CHANNEL_ID,
            CUSTOM_CHANNEL_NAME,
        ],
        NOTIFICATION_SEND_DURATION_BUCKETS_IN_MS,
        "Duration of notification dispatch calls to their provider, partitioned by channel, provider and outcome.",
    );
    pub static TIME_TO_SEND: Metric = histogram(
        "notification.time_to_send",
        "ms",
        &[
            CHANNEL,
            PAGE_START,
            TRIGGER_TYPE,
            CUSTOM_CHANNEL_ID,
            CUSTOM_CHANNEL_NAME,
        ],
        NOTIFICATION_TIME_TO_SEND_BUCKETS_IN_MS,
        "Time from an on-call page's trigger - the incident, alert or episode being created, or the page being started later - to its provider accepting the notification, for the notifications due as the page starts. Partitioned by channel and trigger type.",
    );
    pub static SEND_LAG: Metric = histogram(
        "notification.send.lag",
        "ms",
        &[
            CHANNEL,
            SCHEDULE,
            TRIGGER_TYPE,
            CUSTOM_CHANNEL_ID,
            CUSTOM_CHANNEL_NAME,
        ],
        NOTIFICATION_SEND_LAG_BUCKETS_IN_MS,
        "Time from when an on-call notification sent later was due - a person's on-call rule that waits, a push repeated until acknowledged, a later escalation level, the policy repeating - to its provider accepting it: how far behind the workers that send them are. Partitioned by channel, schedule and trigger type.",
    );
    pub static DELIVERY_COUNT: Metric = counter(
        "notification.delivery.count",
        "1",
        &[CHANNEL, PROVIDER, PROVIDER_CONFIG, ON_CALL_PAGE, OUTCOME],
        "Number of final delivery statuses providers reported for notifications they accepted - an SMS delivered, undelivered or failed, a call answered, not answered or failed, a push delivered, undelivered or failed, a WhatsApp message delivered or failed - partitioned by channel, provider and outcome. Each message is counted once.",
    );
    pub static DELIVERY_DURATION: Metric = histogram(
        "notification.delivery.duration",
        "ms",
        &[CHANNEL, PROVIDER, PROVIDER_CONFIG, ON_CALL_PAGE, OUTCOME],
        NOTIFICATION_DELIVERY_DURATION_BUCKETS_IN_MS,
        "Time from a provider accepting a notification to its final status - an SMS or WhatsApp message delivered or not, a call picked up (to the moment it was answered) or ended unanswered - partitioned by channel, provider and outcome. Push receipts do not say when they were delivered and are not timed.",
    );
    pub static ON_CALL_POLICY_START_FAILURE_COUNT: Metric = counter(
        "oneuptime.on_call.policy_start.failure.count",
        "1",
        &["on_call.page.role", TRIGGER_TYPE],
        "Number of on-call policies a new incident, alert or episode was to page whose run could not be started, so the policy paged nobody about it. Partitioned by the kind of record and by whether the policy pages as responders or observers.",
    );
    pub static CREATE_CHAIN_UNFINISHED_AT_SHUTDOWN_COUNT: Metric = counter(
        "oneuptime.create_chain.unfinished_at_shutdown.count",
        "1",
        &[TRIGGER_TYPE],
        "Number of incident, alert and episode create chains (rules, on-call pages, workspace channels) still running when a shutting-down server stopped waiting for them, partitioned by the kind of record.",
    );
    pub static SCHEDULED_MAINTENANCE_STATE_CHANGE_FAILURE_COUNT: Metric = counter(
        "oneuptime.scheduled_maintenance.state_change.failure.count",
        "1",
        &["scheduled_maintenance.state_change"],
        "Number of scheduled maintenance events the worker could not move into their ongoing or ended state when their time came, partitioned by the state it was moving them to. Each is tried again on the next run.",
    );
    pub static ON_CALL_SHIFT_REMINDERS: Metric = counter(
        "oncall_shift_reminders",
        "1",
        &["oneuptime.oncall_shift_reminder.outcome"],
        "On-call shift reminders and change notices by outcome (sent, skipped late, claim retry, ...).",
    );
    pub static ON_CALL_CALENDAR_RENDER_DURATION: Metric = histogram(
        "oncall_calendar_render_duration_ms",
        "ms",
        &["oneuptime.oncall_calendar.feed_kind"],
        ON_CALL_CALENDAR_RENDER_DURATION_BUCKETS_IN_MS,
        "Time taken to render an on-call calendar feed body on a cache miss, partitioned by feed kind.",
    );
    pub static ON_CALL_CALENDAR_RENDER_EVENTS: Metric = histogram(
        "oncall_calendar_render_events",
        "1",
        &["oneuptime.oncall_calendar.feed_kind"],
        ON_CALL_CALENDAR_RENDER_EVENTS_BUCKETS,
        "Number of calendar events in a rendered on-call calendar feed, partitioned by feed kind.",
    );

    /// Every metric of the page's notifications and on-call table, in its order.
    pub static ALL: [&Metric; 13] = [
        &TRIGGER_COUNT,
        &SEND_COUNT,
        &SEND_DURATION,
        &TIME_TO_SEND,
        &SEND_LAG,
        &DELIVERY_COUNT,
        &DELIVERY_DURATION,
        &ON_CALL_POLICY_START_FAILURE_COUNT,
        &CREATE_CHAIN_UNFINISHED_AT_SHUTDOWN_COUNT,
        &SCHEDULED_MAINTENANCE_STATE_CHANGE_FAILURE_COUNT,
        &ON_CALL_SHIFT_REMINDERS,
        &ON_CALL_CALENDAR_RENDER_DURATION,
        &ON_CALL_CALENDAR_RENDER_EVENTS,
    ];

    /// Every metric of the notifications and on-call table that has a Rust counterpart is
    /// recorded now.
    pub static NOT_RECORDED: [&Metric; 0] = [];

    /// Those a Rust server has nothing to record of: before it answers a create, it has run the
    /// record's rules, written its on-call policies' runs and queued the job that opens its
    /// channels, which runs even if that server stops, so nothing a create sets off is lost when a
    /// server stops.
    pub static NO_COUNTERPART: [&Metric; 1] = [&CREATE_CHAIN_UNFINISHED_AT_SHUTDOWN_COUNT];

    /// The kind of record that calls for notifications (`NotificationTriggerType`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum TriggerType {
        Incident,
        Alert,
        IncidentEpisode,
        AlertEpisode,
    }

    impl TriggerType {
        /// As `notification.trigger.type` says it.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Incident => "incident",
                Self::Alert => "alert",
                Self::IncidentEpisode => "incident_episode",
                Self::AlertEpisode => "alert_episode",
            }
        }
    }

    /// What an on-call page's `notification.time_to_send` runs from (`OnCallPageStart`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum PageStartKind {
        /// When OneUptime received the monitor data that tripped the incident or alert.
        MonitorDataReceived,
        /// When the incident, alert or episode was created.
        RecordCreated,
        /// When a page started later (or when a held page / page again came due).
        PageStarted,
    }

    impl PageStartKind {
        /// As `notification.page.start` says it.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::MonitorDataReceived => "monitor_data_received",
                Self::RecordCreated => "record_created",
                Self::PageStarted => "page_started",
            }
        }

        /// Reads a serialized `notification.page.start` value.
        pub fn parse(raw: &str) -> Option<Self> {
            match raw {
                "monitor_data_received" => Some(Self::MonitorDataReceived),
                "record_created" => Some(Self::RecordCreated),
                "page_started" => Some(Self::PageStarted),
                _ => None,
            }
        }
    }

    /// Which wait a notification sent later was due after (`NotificationSchedule`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum SendSchedule {
        /// A person's on-call notification rule that waits (`notifyAfterMinutes`).
        RuleWait,
        /// A push notification repeated until acknowledged (`repeatEveryMinutes`).
        Repeat,
        /// A later escalation level, once the prior level's wait ran out or someone passed on.
        Escalation,
        /// The policy repeating from its first escalation level.
        PolicyRepeat,
    }

    impl SendSchedule {
        /// As `notification.schedule` says it.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::RuleWait => "rule_wait",
                Self::Repeat => "repeat",
                Self::Escalation => "escalation",
                Self::PolicyRepeat => "policy_repeat",
            }
        }

        /// Reads a serialized `notification.schedule` value.
        pub fn parse(raw: &str) -> Option<Self> {
            match raw {
                "rule_wait" => Some(Self::RuleWait),
                "repeat" => Some(Self::Repeat),
                "escalation" => Some(Self::Escalation),
                "policy_repeat" => Some(Self::PolicyRepeat),
                _ => None,
            }
        }
    }

    /// How an on-call shift reminder or change notice went (`ShiftReminderOutcome`).
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum ShiftReminderOutcome {
        Sent,
        SkippedLate,
        SkippedAlreadySent,
        SkippedInFlight,
        SkippedNoPolicy,
        ClaimCollision,
        ClaimRetry,
        SendFailed,
        MissingSettings,
        CatchUpSent,
        ReassignedSent,
    }

    impl ShiftReminderOutcome {
        /// As `oneuptime.oncall_shift_reminder.outcome` says it.
        pub const fn as_str(self) -> &'static str {
            match self {
                Self::Sent => "sent",
                Self::SkippedLate => "skipped_late",
                Self::SkippedAlreadySent => "skipped_already_sent",
                Self::SkippedInFlight => "skipped_in_flight",
                Self::SkippedNoPolicy => "skipped_no_policy",
                Self::ClaimCollision => "claim_collision",
                Self::ClaimRetry => "claim_retry",
                Self::SendFailed => "send_failed",
                Self::MissingSettings => "missing_settings",
                Self::CatchUpSent => "catch_up_sent",
                Self::ReassignedSent => "reassigned_sent",
            }
        }
    }

    /// Records an on-call calendar feed built on a cache miss: how long it took to work out the
    /// shifts and write the body, and how many events it holds (`recordMetrics`). `feed_kind` is
    /// `user`, `schedule` or `project` (`getKindSegment`).
    pub fn record_calendar_render(feed_kind: &str, took: std::time::Duration, events: usize) {
        let attributes = [("oneuptime.oncall_calendar.feed_kind", feed_kind)];
        ON_CALL_CALENDAR_RENDER_DURATION.record(took.as_secs_f64() * 1000.0, &attributes);
        ON_CALL_CALENDAR_RENDER_EVENTS.record(events as f64, &attributes);
    }

    /// Counts one on-call shift reminder or change notice by how it went
    /// (`OnCallShiftReminderRunner.recordMetric`).
    pub fn count_shift_reminder(outcome: ShiftReminderOutcome) {
        ON_CALL_SHIFT_REMINDERS.add(
            1.0,
            &[("oneuptime.oncall_shift_reminder.outcome", outcome.as_str())],
        );
    }

    /// Counts one on-call policy a new record was to page whose run could not be started, so it
    /// paged nobody about it (`OnCallPolicyStartFailures.report`): by whether the policy pages
    /// as observers or responders, and the kind of record.
    pub fn count_policy_start_failure(is_observer: bool, kind: Option<TriggerType>) {
        let mut attributes = vec![(
            "on_call.page.role",
            if is_observer { "observer" } else { "responder" },
        )];
        if let Some(kind) = kind {
            attributes.push((TRIGGER_TYPE, kind.as_str()));
        }
        ON_CALL_POLICY_START_FAILURE_COUNT.add(1.0, &attributes);
    }

    /// Counts one scheduled maintenance event the worker could not move into its ongoing or
    /// ended state when its time came; it is tried again on the next run
    /// (`ScheduledMaintenanceStateChangeFailures`). `to_ongoing` says which move it was.
    pub fn count_maintenance_state_change_failure(to_ongoing: bool) {
        SCHEDULED_MAINTENANCE_STATE_CHANGE_FAILURE_COUNT.add(
            1.0,
            &[(
                "scheduled_maintenance.state_change",
                if to_ongoing { "ongoing" } else { "ended" },
            )],
        );
    }

    /// Counts one record created that notifies people (`recordTrigger`): by its kind, whether
    /// a monitor or a grouping rule created it (`automatic`) or a person (`manual`), and the
    /// type of the monitor that did, when one did. A monitor's type is one of a fixed set.
    pub fn count_trigger(kind: TriggerType, is_automatic: bool, monitor_type: Option<&str>) {
        let mut attributes = vec![
            (TRIGGER_TYPE, kind.as_str()),
            (
                TRIGGER_SOURCE,
                if is_automatic { "automatic" } else { "manual" },
            ),
        ];
        if let Some(monitor_type) = monitor_type.map(str::trim).filter(|t| !t.is_empty()) {
            attributes.push((MONITOR_TYPE, monitor_type));
        }
        TRIGGER_COUNT.add(1.0, &attributes);
    }

    /// Records how long after its trigger an on-call page's notification reached its provider
    /// (`NotificationDeliveryMetrics.recordTimeToSend`). Negative times (clock skew across
    /// servers) are clamped to zero; non-finite values are ignored.
    pub fn record_time_to_send(
        channel: &str,
        page_start: PageStartKind,
        trigger_type: Option<TriggerType>,
        custom_channel: Option<(&str, Option<&str>)>,
        time_to_send_ms: f64,
    ) {
        if !time_to_send_ms.is_finite() {
            return;
        }
        let mut attributes = vec![(CHANNEL, channel), (PAGE_START, page_start.as_str())];
        if let Some(kind) = trigger_type {
            attributes.push((TRIGGER_TYPE, kind.as_str()));
        }
        if let Some((id, name)) = custom_channel {
            attributes.push((CUSTOM_CHANNEL_ID, id));
            if let Some(name) = name {
                attributes.push((CUSTOM_CHANNEL_NAME, name));
            }
        }
        TIME_TO_SEND.record(time_to_send_ms.max(0.0), &attributes);
    }

    /// Records how long after it was due a delayed on-call notification reached its provider
    /// (`NotificationDeliveryMetrics.recordSendLag`). Negative lags (clock skew across servers)
    /// are clamped to zero; non-finite values are ignored.
    pub fn record_send_lag(
        channel: &str,
        schedule: SendSchedule,
        trigger_type: Option<TriggerType>,
        custom_channel: Option<(&str, Option<&str>)>,
        lag_ms: f64,
    ) {
        if !lag_ms.is_finite() {
            return;
        }
        let mut attributes = vec![(CHANNEL, channel), (SCHEDULE, schedule.as_str())];
        if let Some(kind) = trigger_type {
            attributes.push((TRIGGER_TYPE, kind.as_str()));
        }
        if let Some((id, name)) = custom_channel {
            attributes.push((CUSTOM_CHANNEL_ID, id));
            if let Some(name) = name {
                attributes.push((CUSTOM_CHANNEL_NAME, name));
            }
        }
        SEND_LAG.record(lag_ms.max(0.0), &attributes);
    }
}

/// The probes' metrics, and those the `app` servers record of the work they hand the
/// probes, as AppMetrics.ts defines them.
pub mod probe {
    use super::{
        counter, gauge, histogram, Metric, HTTP_DURATION_BUCKETS_IN_MS,
        PROBE_CHECK_DURATION_BUCKETS_IN_MS, PROBE_INGEST_BATCH_SIZE_BUCKETS,
        PROBE_LATENESS_BUCKETS_IN_MS, PROBE_SCHEDULING_SLOT_WAIT_BUCKETS_IN_MS,
    };

    const CHECK: &[&str] = &["monitor.type", "outcome"];
    const POLL: &[&str] = &["poll_mode", "outcome"];
    const OUTCOME: &[&str] = &["outcome"];
    const REASON: &[&str] = &["reason"];
    const LANE: &[&str] = &["lane"];
    const NONE: &[&str] = &[];

    /// `probe.monitor.check.count`.
    pub static MONITOR_CHECK_COUNT: Metric = counter(
        "probe.monitor.check.count",
        "1",
        CHECK,
        "Number of monitor checks executed by the probe, partitioned by monitor type and outcome.",
    );
    /// `probe.monitor.check.duration`.
    pub static MONITOR_CHECK_DURATION: Metric = histogram(
        "probe.monitor.check.duration",
        "ms",
        CHECK,
        PROBE_CHECK_DURATION_BUCKETS_IN_MS,
        "Duration of probe monitor checks.",
    );
    /// `probe.monitor.check.overlap.count`.
    pub static MONITOR_CHECK_OVERLAP_COUNT: Metric = counter("probe.monitor.check.overlap.count", "1", CHECK, "Number of monitors handed out to the probe while a check of them was still running, partitioned by monitor type and outcome (deferred, superseded).");
    /// `probe.network_device.poll.count`.
    pub static NETWORK_DEVICE_POLL_COUNT: Metric = counter("probe.network_device.poll.count", "1", POLL, "Number of network device polls executed by the probe, partitioned by poll mode (ping or snmp) and outcome.");
    /// `probe.network_device.poll.duration`.
    pub static NETWORK_DEVICE_POLL_DURATION: Metric = histogram(
        "probe.network_device.poll.duration",
        "ms",
        POLL,
        PROBE_CHECK_DURATION_BUCKETS_IN_MS,
        "Duration of network device polls executed by the probe.",
    );
    /// `probe.network_device.poll.slots.in_use`.
    pub static NETWORK_DEVICE_POLL_SLOTS_IN_USE: Metric = gauge(
        "probe.network_device.poll.slots.in_use",
        "1",
        NONE,
        "Number of network device poll concurrency slots currently in use on this probe.",
    );
    /// `probe.network_device.poll.slots.capacity`.
    pub static NETWORK_DEVICE_POLL_SLOTS_CAPACITY: Metric = gauge(
        "probe.network_device.poll.slots.capacity",
        "1",
        NONE,
        "Configured PROBE_NETWORK_DEVICE_POLL_CONCURRENCY capacity on this probe.",
    );
    /// `probe.network_device.poll.slots.waiting`.
    pub static NETWORK_DEVICE_POLL_SLOTS_WAITING: Metric = gauge("probe.network_device.poll.slots.waiting", "1", NONE, "Number of network device poll fetchers or polls waiting for a free concurrency slot on this probe.");
    /// `probe.certificate_revocation.cache.lookup.count`.
    pub static CERTIFICATE_REVOCATION_CACHE_LOOKUP_COUNT: Metric = counter(
        "probe.certificate_revocation.cache.lookup.count",
        "1",
        &["cache", "result"],
        "Lookups of the probe's certificate revocation caches, partitioned by cache (ocsp, crl) and result (hit, miss, not_modified, joined).",
    );
    /// `probe.certificate_revocation.crl_cache.size`.
    pub static CERTIFICATE_REVOCATION_CRL_CACHE_SIZE: Metric = gauge(
        "probe.certificate_revocation.crl_cache.size",
        "1",
        NONE,
        "Number of certificate revocation lists the probe keeps now, current or past their time.",
    );
    /// `probe.certificate_revocation.crl_cache.bytes`.
    pub static CERTIFICATE_REVOCATION_CRL_CACHE_BYTES: Metric = gauge(
        "probe.certificate_revocation.crl_cache.bytes",
        "By",
        NONE,
        "Memory the certificate revocation lists the probe keeps now take, counted against PROBE_CRL_CACHE_MAX_MB.",
    );
    /// `probe.ingest.batch.count`.
    pub static INGEST_BATCH_COUNT: Metric = counter(
        "probe.ingest.batch.count",
        "1",
        OUTCOME,
        "Number of probe response batches flushed to OneUptime, partitioned by outcome.",
    );
    /// `probe.ingest.batch.duration`.
    pub static INGEST_BATCH_DURATION: Metric = histogram(
        "probe.ingest.batch.duration",
        "ms",
        OUTCOME,
        HTTP_DURATION_BUCKETS_IN_MS,
        "Duration of probe response batch flush requests to OneUptime.",
    );
    /// `probe.ingest.batch.size`.
    pub static INGEST_BATCH_SIZE: Metric = histogram(
        "probe.ingest.batch.size",
        "1",
        OUTCOME,
        PROBE_INGEST_BATCH_SIZE_BUCKETS,
        "Number of monitor check results per flushed probe batch.",
    );
    /// `probe.ingest.batch.bytes`.
    pub static INGEST_BATCH_BYTES: Metric = counter(
        "probe.ingest.batch.bytes",
        "By",
        OUTCOME,
        "Estimated payload bytes flushed by ProbeResponseBatcher to OneUptime.",
    );
    /// `probe.ingest.dropped.count`.
    pub static INGEST_DROPPED_COUNT: Metric = counter("probe.ingest.dropped.count", "1", REASON, "Number of probe check results rejected or undeliverable in ProbeResponseBatcher, partitioned by reason.");
    /// `probe.ingest.queue.size`.
    pub static INGEST_QUEUE_SIZE: Metric = gauge(
        "probe.ingest.queue.size",
        "1",
        NONE,
        "Number of probe check results currently buffered in ProbeResponseBatcher.",
    );
    /// `probe.ingest.queue.bytes`.
    pub static INGEST_QUEUE_BYTES: Metric = gauge(
        "probe.ingest.queue.bytes",
        "By",
        NONE,
        "Estimated bytes currently buffered in ProbeResponseBatcher.",
    );
    /// `probe.network_device.ingest.batch.count`.
    pub static NETWORK_DEVICE_INGEST_BATCH_COUNT: Metric = counter(
        "probe.network_device.ingest.batch.count",
        "1",
        OUTCOME,
        "Number of network device poll batches flushed to OneUptime, partitioned by outcome.",
    );
    /// `probe.network_device.ingest.batch.duration`.
    pub static NETWORK_DEVICE_INGEST_BATCH_DURATION: Metric = histogram(
        "probe.network_device.ingest.batch.duration",
        "ms",
        OUTCOME,
        HTTP_DURATION_BUCKETS_IN_MS,
        "Duration of network device poll batch flush requests to OneUptime.",
    );
    /// `probe.network_device.ingest.batch.size`.
    pub static NETWORK_DEVICE_INGEST_BATCH_SIZE: Metric = histogram(
        "probe.network_device.ingest.batch.size",
        "1",
        OUTCOME,
        PROBE_INGEST_BATCH_SIZE_BUCKETS,
        "Number of network device poll results per flushed probe batch.",
    );
    /// `probe.network_device.ingest.batch.bytes`.
    pub static NETWORK_DEVICE_INGEST_BATCH_BYTES: Metric = counter(
        "probe.network_device.ingest.batch.bytes",
        "By",
        OUTCOME,
        "Estimated payload bytes flushed by NetworkDeviceResponseBatcher to OneUptime.",
    );
    /// `probe.network_device.ingest.dropped.count`.
    pub static NETWORK_DEVICE_INGEST_DROPPED_COUNT: Metric = counter("probe.network_device.ingest.dropped.count", "1", REASON, "Number of network device poll results rejected or undeliverable in NetworkDeviceResponseBatcher, partitioned by reason.");
    /// `probe.network_device.ingest.queue.size`.
    pub static NETWORK_DEVICE_INGEST_QUEUE_SIZE: Metric = gauge(
        "probe.network_device.ingest.queue.size",
        "1",
        NONE,
        "Number of network device poll results currently buffered in NetworkDeviceResponseBatcher.",
    );
    /// `probe.network_device.ingest.queue.bytes`.
    pub static NETWORK_DEVICE_INGEST_QUEUE_BYTES: Metric = gauge(
        "probe.network_device.ingest.queue.bytes",
        "By",
        NONE,
        "Estimated bytes currently buffered in NetworkDeviceResponseBatcher.",
    );
    /// `probe.synthetic.slots.running`.
    pub static SYNTHETIC_SLOTS_RUNNING: Metric = gauge(
        "probe.synthetic.slots.running",
        "1",
        NONE,
        "Number of synthetic monitor checks currently executing.",
    );
    /// `probe.synthetic.slots.waiting`.
    pub static SYNTHETIC_SLOTS_WAITING: Metric = gauge(
        "probe.synthetic.slots.waiting",
        "1",
        NONE,
        "Number of synthetic monitor checks queued waiting for a synthetic slot.",
    );
    /// `probe.synthetic.rejected.count`.
    pub static SYNTHETIC_REJECTED_COUNT: Metric = counter("probe.synthetic.rejected.count", "1", REASON, "Number of synthetic monitor checks or claim iterations rejected due to synthetic queue backpressure.");
    /// `probe.traceroute.skipped.count`.
    pub static TRACEROUTE_SKIPPED_COUNT: Metric = counter("probe.traceroute.skipped.count", "1", NONE, "Number of post-failure network path traceroutes skipped because concurrent traceroute capacity was saturated.");
    /// `probe.scheduling.waiting`.
    pub static SCHEDULING_WAITING: Metric = gauge("probe.scheduling.waiting", "1", LANE, "Probe requests for work waiting now for a slot of this App server's probe scheduling limit - its queue depth - partitioned by lane.");
    /// `probe.scheduling.running`.
    pub static SCHEDULING_RUNNING: Metric = gauge("probe.scheduling.running", "1", LANE, "Probe requests for work running now under this App server's probe scheduling limit, partitioned by lane.");
    /// `probe.scheduling.slot_wait`.
    pub static SCHEDULING_SLOT_WAIT: Metric = histogram("probe.scheduling.slot_wait", "ms", LANE, PROBE_SCHEDULING_SLOT_WAIT_BUCKETS_IN_MS, "How long a probe's request for work waited for a slot of this App server's probe scheduling limit before it ran, partitioned by lane: work (monitors, network devices and the rest) or monitor-tests.");
    /// `probe.scheduling.refused.count`.
    pub static SCHEDULING_REFUSED_COUNT: Metric = counter("probe.scheduling.refused.count", "1", &["lane", "reason"], "Probe requests for work answered busy by this App server's probe scheduling limit, partitioned by lane and by reason: queue-full (the queue was full when it arrived) or waited-too-long. Nothing is lost: what it would have been handed stays due.");
    /// `probe.scheduling.reconnect.count`.
    pub static SCHEDULING_RECONNECT_COUNT: Metric = counter("probe.scheduling.reconnect.count", "1", LANE, "Answers to probe requests that asked the probe's connection to reconnect (Connection: close), because requests were waiting for one of this App server's probe scheduling slots, partitioned by lane. At most one an answer of a lane every 100 ms: the probes' next requests open new connections, which may go to an App server with room.");
    /// `probe.dispatch.lag`.
    pub static DISPATCH_LAG: Metric = histogram("probe.dispatch.lag", "ms", NONE, PROBE_LATENESS_BUCKETS_IN_MS, "How late each monitor was handed to its probe, past the moment its interval made it due. A value of a whole interval or more is a check that was skipped.");
    /// `probe.monitor_test.wait`.
    pub static MONITOR_TEST_WAIT: Metric = histogram("probe.monitor_test.wait", "ms", NONE, PROBE_LATENESS_BUCKETS_IN_MS, "How long each Test Monitor run waited, from the moment someone asked for it to the moment a probe was handed it.");

    /// Every probe metric the Monitor OneUptime page lists, in its order.
    pub static ALL: [&Metric; 36] = [
        &MONITOR_CHECK_COUNT,
        &MONITOR_CHECK_DURATION,
        &MONITOR_CHECK_OVERLAP_COUNT,
        &NETWORK_DEVICE_POLL_COUNT,
        &NETWORK_DEVICE_POLL_DURATION,
        &NETWORK_DEVICE_POLL_SLOTS_IN_USE,
        &NETWORK_DEVICE_POLL_SLOTS_CAPACITY,
        &NETWORK_DEVICE_POLL_SLOTS_WAITING,
        &CERTIFICATE_REVOCATION_CACHE_LOOKUP_COUNT,
        &CERTIFICATE_REVOCATION_CRL_CACHE_SIZE,
        &CERTIFICATE_REVOCATION_CRL_CACHE_BYTES,
        &INGEST_BATCH_COUNT,
        &INGEST_BATCH_DURATION,
        &INGEST_BATCH_SIZE,
        &INGEST_BATCH_BYTES,
        &INGEST_DROPPED_COUNT,
        &INGEST_QUEUE_SIZE,
        &INGEST_QUEUE_BYTES,
        &NETWORK_DEVICE_INGEST_BATCH_COUNT,
        &NETWORK_DEVICE_INGEST_BATCH_DURATION,
        &NETWORK_DEVICE_INGEST_BATCH_SIZE,
        &NETWORK_DEVICE_INGEST_BATCH_BYTES,
        &NETWORK_DEVICE_INGEST_DROPPED_COUNT,
        &NETWORK_DEVICE_INGEST_QUEUE_SIZE,
        &NETWORK_DEVICE_INGEST_QUEUE_BYTES,
        &SYNTHETIC_SLOTS_RUNNING,
        &SYNTHETIC_SLOTS_WAITING,
        &SYNTHETIC_REJECTED_COUNT,
        &TRACEROUTE_SKIPPED_COUNT,
        &SCHEDULING_WAITING,
        &SCHEDULING_RUNNING,
        &SCHEDULING_SLOT_WAIT,
        &SCHEDULING_REFUSED_COUNT,
        &SCHEDULING_RECONNECT_COUNT,
        &DISPATCH_LAG,
        &MONITOR_TEST_WAIT,
    ];

    /// Those this release does not record: none. Each probe metric the page lists is recorded.
    pub static NOT_RECORDED: [&Metric; 0] = [];
}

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

    /// The lines of each language's `page` just before the table that starts with `first_row`.
    fn notes_before_each_table_on(page: &str, first_row: &str) -> Vec<(String, String)> {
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

    #[test]
    fn the_monitor_oneuptime_page_says_which_of_its_tables_this_release_records() {
        let text = page_text("en");
        let defined: BTreeSet<&str> = http::ALL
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
            .map(|metric| metric.name)
            .collect();
        let note = text
            .lines()
            .find(|line| line.starts_with("This release records the tables of"))
            .unwrap_or_default()
            .to_lowercase();
        let split_at = note
            .find("the node.js processes table is")
            .unwrap_or(note.len());
        let (recorded, not_recorded) = note.split_at(split_at);
        let metrics = text
            .split("\n## The metrics\n")
            .nth(1)
            .and_then(|after| after.split("\n## ").next())
            .unwrap_or_default();
        let headings: Vec<&str> = metrics
            .lines()
            .filter(|line| line.starts_with("### "))
            .collect();
        assert!(headings.len() >= 12, "{headings:?}");
        for heading in headings {
            let table = heading.trim_start_matches("### ").to_lowercase();
            let records_some = rows_under(heading)
                .iter()
                .any(|(name, ..)| defined.contains(name.as_str()));
            let (says_so, other) = if records_some {
                (recorded, not_recorded)
            } else {
                (not_recorded, recorded)
            };
            assert!(says_so.contains(&table), "{table}: {note}");
            assert!(!other.contains(&table), "{table}: {note}");
        }
        // And in every language, word for word until it is translated.
        for (language, _) in notes_before_each_table("| `http.server.request.count`") {
            assert!(
                page_text(&language).contains(
                    text.lines()
                        .find(|line| line.starts_with("This release records the tables of"))
                        .unwrap_or("absent")
                ),
                "{language}"
            );
        }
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

    #[test]
    fn ee_access_and_otlp_log_queue_helpers_record_exact_attributes() {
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
}
