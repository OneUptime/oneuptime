//! How OneUptime's OpenTelemetry metrics are named in PromQL (Node's `PromQLMetricNames.ts`).
//!
//! A metric is stored the OpenTelemetry way: a name with dots in lower case
//! (`http.server.request.duration`), its unit apart, a histogram or a summary as one point. PromQL
//! reads it the way Prometheus' own OpenTelemetry translation names it
//! (github.com/prometheus/otlptranslator, `normalizeName`), so a query written for Prometheus
//! finds the same metric here:
//!
//! - dots and dashes become underscores;
//! - the unit is part of the name: `http.server.request.duration` in `s` is
//!   `http_server_request_duration_seconds`; a counter ends in `_total`, a gauge in `1` in
//!   `_ratio`;
//! - a histogram is three series, `_bucket` (with `le`), `_count` and `_sum`; a summary is its
//!   quantiles (with `quantile`), `_count` and `_sum`.
//!
//! Written out, a name without the unit finds the metric too.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

/// The label that holds a series' metric name.
pub(in crate::promql_loki) const METRIC_NAME_LABEL: &str = "__name__";

/// Labels a histogram's and a summary's points have made for them.
pub(in crate::promql_loki) const POINT_LABELS: [&str; 2] = ["le", "quantile"];

/// Map of metric/log label key-value pairs.
pub type LabelMap = BTreeMap<String, String>;

/// Converts a stored metric name into its Prometheus name, its unit left out
/// (`PromQLMetricNames.toPromQLMetricName`).
pub fn to_promql_metric_name(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' | ':' => c,
            _ => '_',
        })
        .collect()
}

/// Converts an OpenTelemetry attribute key into a valid Prometheus label name
/// (`PromQLMetricNames.toPromQLLabelName`).
pub fn to_promql_label_name(key: &str) -> String {
    key.chars()
        .map(|c| match c {
            'a'..='z' | 'A'..='Z' | '0'..='9' | '_' => c,
            _ => '_',
        })
        .collect()
}

/// The attributes `job` and `instance` are made of.
const SERVICE_NAME: &str = "resource.service.name";
const SERVICE_NAMESPACE: &str = "resource.service.namespace";
const SERVICE_INSTANCE: &str = "resource.service.instance.id";

/// The attributes that say nothing about their series: the raw list of an instrumentation
/// scope's attributes, and how many it dropped.
const IGNORED_ATTRIBUTES: [&str; 3] = [
    "scope.attributes",
    "scope.droppedAttributesCount",
    "scope.dropped_attributes_count",
];

/// Whether an attribute makes no label.
pub(in crate::promql_loki) fn is_ignored_attribute(key: &str) -> bool {
    IGNORED_ATTRIBUTES.contains(&key)
}

/// Whether an attribute that makes no label would make `label`.
pub(in crate::promql_loki) fn is_label_of_ignored_attribute(label: &str) -> bool {
    IGNORED_ATTRIBUTES
        .iter()
        .any(|key| to_promql_label_name(key) == label)
}

fn attribute<'a>(attributes: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    attributes
        .get(key)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
}

/// The labels a series' attributes make (`PromQLMetricNames.attributesToPromQLLabels`): each
/// attribute under its underscored key, those that name one label joined with `;`, and `job` and
/// `instance` from the resource, as Prometheus sets them. No attribute is taken for the name, nor
/// for the `le` and `quantile` a histogram's and a summary's points make.
pub fn attributes_to_promql_labels(attributes: &Map<String, Value>) -> LabelMap {
    labels_with_origins(attributes, |_, _, _| {})
}

/// [`attributes_to_promql_labels`], and tells `made_of` of each attribute a label is made of: the
/// label, then the attribute's key and its value (`buildPromQLLabels`).
pub(in crate::promql_loki) fn labels_with_origins<'a>(
    attributes: &'a Map<String, Value>,
    mut made_of: impl FnMut(&str, &'a str, &'a str),
) -> LabelMap {
    let mut labels = LabelMap::new();
    for (key, value) in attributes {
        let Some(value) = value.as_str().filter(|value| !value.is_empty()) else {
            continue;
        };
        let label = to_promql_label_name(key);
        if is_ignored_attribute(key)
            || label.is_empty()
            || label == METRIC_NAME_LABEL
            || POINT_LABELS.contains(&label.as_str())
        {
            continue;
        }
        made_of(&label, key, value);
        labels
            .entry(label)
            .and_modify(|joined| {
                joined.push(';');
                joined.push_str(value);
            })
            .or_insert_with(|| value.to_string());
    }
    if !labels.contains_key("job") {
        if let Some(service) = attribute(attributes, SERVICE_NAME) {
            let namespace = attribute(attributes, SERVICE_NAMESPACE);
            let job = match namespace {
                Some(namespace) => {
                    made_of("job", SERVICE_NAMESPACE, namespace);
                    format!("{namespace}/{service}")
                }
                None => service.to_string(),
            };
            made_of("job", SERVICE_NAME, service);
            labels.insert("job".to_string(), job);
        }
    }
    if !labels.contains_key("instance") {
        if let Some(instance) = attribute(attributes, SERVICE_INSTANCE) {
            made_of("instance", SERVICE_INSTANCE, instance);
            labels.insert("instance".to_string(), instance.to_string());
        }
    }
    labels
}

/// The `le` and `quantile` a gauge's or a sum's own attributes carry: a classic histogram or
/// summary sent as its series (Prometheus remote write) is stored as sums and gauges, and without
/// them every bucket would be one series.
pub(in crate::promql_loki) fn own_point_labels(attributes: &Map<String, Value>) -> LabelMap {
    POINT_LABELS
        .iter()
        .filter_map(|label| Some((label.to_string(), attribute(attributes, label)?.to_string())))
        .collect()
}

/// A metric the project stores: its name, in the lower case ingest writes it in, and what its
/// exporter declared of it, which its Prometheus names carry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::promql_loki) struct StoredMetric {
    pub(in crate::promql_loki) name: String,
    /// The OpenTelemetry unit (`s`, `By/s`), empty when none was declared.
    pub(in crate::promql_loki) unit: String,
    /// Whether it only ever goes up: a counter.
    pub(in crate::promql_loki) is_monotonic: bool,
}

impl StoredMetric {
    /// A metric nothing is known of but its name.
    pub(in crate::promql_loki) fn named(name: &str) -> Self {
        Self {
            name: name.to_lowercase(),
            unit: String::new(),
            is_monotonic: false,
        }
    }
}

/// Which of a stored metric's series a name means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::promql_loki) enum SeriesKind {
    /// A gauge's or a sum's value, or a summary's quantiles.
    Value,
    /// A histogram's cumulative buckets, with `le`.
    Bucket,
    /// A histogram's or a summary's count.
    Count,
    /// A histogram's or a summary's sum.
    Sum,
}

/// A series to read: which stored metric, what of it, and the name it is given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::promql_loki) struct MetricRequest {
    pub(in crate::promql_loki) stored_name: String,
    pub(in crate::promql_loki) kind: SeriesKind,
    pub(in crate::promql_loki) series_name: String,
}

const SUFFIXES: [(&str, SeriesKind); 3] = [
    ("_bucket", SeriesKind::Bucket),
    ("_count", SeriesKind::Count),
    ("_sum", SeriesKind::Sum),
];

/// The word a unit is in a name, as otlptranslator's table has it. One it does not list is
/// written as it is.
fn unit_word(unit: &str) -> &str {
    match unit {
        "d" => "days",
        "h" => "hours",
        "min" => "minutes",
        "s" => "seconds",
        "ms" => "milliseconds",
        "us" => "microseconds",
        "ns" => "nanoseconds",
        "By" => "bytes",
        "KiBy" => "kibibytes",
        "MiBy" => "mebibytes",
        "GiBy" => "gibibytes",
        "TiBy" => "tibibytes",
        "KBy" => "kilobytes",
        "MBy" => "megabytes",
        "GBy" => "gigabytes",
        "TBy" => "terabytes",
        "m" => "meters",
        "V" => "volts",
        "A" => "amperes",
        "J" => "joules",
        "W" => "watts",
        "g" => "grams",
        "Cel" => "celsius",
        "Hz" => "hertz",
        "1" => "",
        "%" => "percent",
        other => other,
    }
}

/// The word the unit after a slash is: `By/s` is bytes per second.
fn per_unit_word(unit: &str) -> &str {
    match unit {
        "s" => "second",
        "m" => "minute",
        "h" => "hour",
        "d" => "day",
        "w" => "week",
        "mo" => "month",
        "y" => "year",
        other => other,
    }
}

/// A unit's word as a name may hold it (otlptranslator's `cleanUpUnit`).
fn clean_unit(unit: &str) -> String {
    let mut cleaned = String::with_capacity(unit.len());
    for c in unit.chars() {
        if c.is_ascii_alphanumeric() || c == ':' {
            cleaned.push(c);
        } else if !cleaned.ends_with('_') {
            cleaned.push('_');
        }
    }
    match cleaned.strip_prefix('_') {
        Some(rest) => rest.to_string(),
        None => cleaned,
    }
}

/// The words a unit adds to a name: its own, and the one it is per. `By/s` adds `bytes` and
/// `per_second`, `{packet}/s` only `per_second`, `1` and `{request}` nothing: a unit in braces is
/// a remark, not a unit (otlptranslator's `buildUnitSuffixes`).
fn unit_words(unit: &str) -> (String, String) {
    let (main, per) = unit.split_once('/').unwrap_or((unit, ""));
    let (main, per) = (main.trim(), per.trim());
    let main = if main.contains(['{', '}']) {
        String::new()
    } else {
        clean_unit(unit_word(main))
    };
    let per = if per.is_empty() || per.contains(['{', '}']) {
        String::new()
    } else {
        clean_unit(&format!("per_{}", per_unit_word(per)))
    };
    if per == "per_" {
        return (main, String::new());
    }
    match per.strip_suffix('_') {
        Some(trimmed) => (main, trimmed.to_string()),
        None => (main, per),
    }
}

/// `word` without the underscore that would double the one before the next word.
fn before_another(word: &str) -> &str {
    word.strip_suffix('_').unwrap_or(word)
}

/// A unit as Prometheus' metadata writes it: `s` is `seconds`, `By/s` `bytes_per_second`, `1` and
/// `{request}` nothing (`PromQLMetricNames.toPrometheusUnit`).
pub(in crate::promql_loki) fn to_prometheus_unit(unit: &str) -> String {
    let (main, per) = unit_words(unit);
    match (main.is_empty(), per.is_empty()) {
        (_, true) => main,
        (true, false) => per,
        (false, false) => format!("{}_{per}", before_another(&main)),
    }
}

/// How Prometheus names a metric, which decides what its name ends in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NamedAs {
    /// With `_ratio` when it is in `1`.
    Gauge,
    /// With `_total`.
    Counter,
    /// A histogram, a summary, or a sum that goes up and down: with its unit alone.
    Other,
}

/// A stored metric's Prometheus name, as Prometheus 3 and the OpenTelemetry Collector's exporters
/// write it (otlptranslator's `normalizeName`): its words and its unit's, then `_total` for a
/// counter and `_ratio` for a gauge in `1`.
fn prometheus_name(metric: &StoredMetric, named_as: NamedAs) -> String {
    let mut words: Vec<&str> = metric
        .name
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == ':'))
        .filter(|word| !word.is_empty())
        .collect();
    let (main, per) = unit_words(&metric.unit);
    // A unit already in the name is not written twice.
    let is_new = |word: &str| !word.is_empty() && !words.contains(&word);
    let (adds_main, adds_per) = (is_new(&main), is_new(&per));
    if adds_main {
        words.push(if adds_per {
            before_another(&main)
        } else {
            &main
        });
    }
    if adds_per {
        words.push(&per);
    }
    match named_as {
        NamedAs::Counter => {
            words.retain(|word| *word != "total");
            words.push("total");
        }
        NamedAs::Gauge if metric.unit == "1" => {
            words.retain(|word| *word != "ratio");
            words.push("ratio");
        }
        NamedAs::Gauge | NamedAs::Other => {}
    }
    let name = words.join("_");
    // A name never starts with a digit.
    if name.starts_with(|c: char| c.is_ascii_digit()) {
        format!("_{name}")
    } else {
        name
    }
}

/// Whether a stored name is already a Prometheus name. Such a metric came from a Prometheus
/// sender (remote write), or was named for one, and is that name first.
fn is_prometheus_metric_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with(|c: char| c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ':')
}

/// How a stored point type is named, with what the catalogue says of the metric.
fn named_as(point_type: Option<&str>, is_monotonic: bool) -> NamedAs {
    match point_type {
        Some("Histogram" | "ExponentialHistogram" | "Summary") => NamedAs::Other,
        Some("Sum") if !is_monotonic => NamedAs::Other,
        Some("Gauge") => NamedAs::Gauge,
        // Not known: whether it only goes up is all there is to go by.
        _ if is_monotonic => NamedAs::Counter,
        _ => NamedAs::Gauge,
    }
}

/// A stored metric's family name as Prometheus lists it (`PromQLMetricNames.toPrometheusFamilyName`):
/// with its unit and, for a counter, `_total`; a histogram's and a summary's series add their
/// suffixes to it. A metric already under a Prometheus name keeps it. What `/api/v1/metadata` keys
/// a metric by.
pub(in crate::promql_loki) fn prometheus_family_name(
    metric: &StoredMetric,
    point_type: Option<&str>,
) -> String {
    if is_prometheus_metric_name(&metric.name) {
        return metric.name.clone();
    }
    let name = prometheus_name(metric, named_as(point_type, metric.is_monotonic));
    if name.is_empty() {
        // Not a letter or a digit in it.
        return to_promql_metric_name(&metric.name);
    }
    name
}

/// The names a stored metric's series are listed under, one for each
/// (`PromQLMetricNames.prometheusSeriesNamesOf`).
pub(in crate::promql_loki) fn prometheus_series_names(
    metric: &StoredMetric,
    point_type: Option<&str>,
) -> Vec<String> {
    let family = prometheus_family_name(metric, point_type);
    let suffixed = |suffix: &str| format!("{family}{suffix}");
    match point_type {
        Some("Histogram") => vec![suffixed("_bucket"), suffixed("_count"), suffixed("_sum")],
        Some("ExponentialHistogram") => vec![suffixed("_count"), suffixed("_sum")],
        Some("Summary") => vec![suffixed("_count"), suffixed("_sum"), family],
        _ => vec![family],
    }
}

/// The one name each series of a stored metric has, for a selector that picks series by a pattern
/// or leaves names out (`{__name__=~"http_.+"}`): the name Prometheus gives it, with its unit. The
/// others only find it when written out, so a pattern reads no series twice and leaving a name out
/// leaves its series out (`PromQLMetricNames.canonicalPromQLNamesOf`).
///
/// The point type is not known here: a series that is not a counter is named as a gauge.
pub(in crate::promql_loki) fn canonical_names(metric: &StoredMetric) -> Vec<(String, SeriesKind)> {
    let value = prometheus_family_name(metric, None);
    let family = prometheus_family_name(metric, Some("Histogram"));
    let mut names = vec![(value, SeriesKind::Value)];
    names.extend(
        SUFFIXES
            .iter()
            .map(|(suffix, kind)| (format!("{family}{suffix}"), *kind)),
    );
    names
}

/// Whether `metric` could have `wanted` among its names, told without writing them out: each has
/// every word of the stored name but those a counter and a ratio move to the end.
fn could_be_named(metric: &StoredMetric, wanted: &str) -> bool {
    metric
        .name
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == ':'))
        .find(|word| !matches!(*word, "" | "total" | "ratio"))
        .is_none_or(|word| wanted.contains(word))
}

/// Every name a stored metric answers to when one is written out, each with the series it means
/// (`PromQLMetricNames.promQLNamesOfStoredMetric`): with the unit and without, a counter with
/// `_total` and without.
fn written_names(metric: &StoredMetric) -> Vec<(String, SeriesKind)> {
    let plain = to_promql_metric_name(&metric.name);
    let family = prometheus_name(metric, NamedAs::Other);
    let mut names = vec![
        (prometheus_name(metric, NamedAs::Counter), SeriesKind::Value),
        (prometheus_name(metric, NamedAs::Gauge), SeriesKind::Value),
        (format!("{plain}_total"), SeriesKind::Value),
    ];
    for base in [family, plain] {
        if base.is_empty() {
            continue;
        }
        names.extend(
            SUFFIXES
                .iter()
                .map(|(suffix, kind)| (format!("{base}{suffix}"), *kind)),
        );
        names.push((base, SeriesKind::Value));
    }
    names
}

/// The series a name means by the way it is written, whatever is stored: the metric of that very
/// name, and what its ending tells of - a histogram's buckets, a count, a sum or a counter.
fn meant_by_ending(wanted: &str) -> Vec<(&str, SeriesKind)> {
    let mut meant = vec![(wanted, SeriesKind::Value)];
    meant.extend(
        SUFFIXES
            .iter()
            .filter_map(|(suffix, kind)| Some((wanted.strip_suffix(suffix)?, *kind))),
    );
    meant.extend(
        wanted
            .strip_suffix("_total")
            .map(|base| (base, SeriesKind::Value)),
    );
    meant.retain(|(name, _)| !name.is_empty());
    meant
}

/// Which of a stored metric's series `wanted`, in lower case, is a name of.
fn series_named(metric: &StoredMetric, wanted: &str) -> Vec<SeriesKind> {
    let mut kinds = Vec::new();
    if metric.name == wanted {
        kinds.push(SeriesKind::Value);
    }
    if could_be_named(metric, wanted) {
        kinds.extend(
            written_names(metric)
                .into_iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case(wanted))
                .map(|(_, kind)| kind),
        );
    }
    kinds
}

/// Adds one more series to read, named as the query wrote it, unless it is read already.
fn add_request(requests: &mut Vec<MetricRequest>, queried: &str, stored: &str, kind: SeriesKind) {
    let is_known = requests
        .iter()
        .any(|request| request.stored_name == stored && request.kind == kind);
    if !is_known {
        requests.push(MetricRequest {
            stored_name: stored.to_string(),
            kind,
            series_name: queried.to_string(),
        });
    }
}

/// The stored metrics a name in a query can mean (`PromQLMetricNames.resolvePromQLMetricName`),
/// given those the project stores: `http_requests_total` means one stored under that name or
/// under `http_requests`, `x_bucket` a histogram `x` or a metric called `x_bucket`, and
/// `http_server_request_duration_seconds_bucket` the metric that is in `s`, never one in `ms`.
///
/// Ingest writes names in lower case, so they are compared in it. The name is tried as it is
/// written even when the catalogue does not list it yet.
pub(in crate::promql_loki) fn resolve_metric_name<'a>(
    queried: &str,
    stored: impl IntoIterator<Item = &'a StoredMetric>,
) -> Vec<MetricRequest> {
    let wanted = queried.to_lowercase();
    let mut requests = Vec::new();
    for (name, kind) in meant_by_ending(&wanted) {
        add_request(&mut requests, queried, name, kind);
    }
    for metric in stored {
        for kind in series_named(metric, &wanted) {
            add_request(&mut requests, queried, &metric.name, kind);
        }
    }
    requests
}

/// Whether `queried` is one of a stored metric's names.
pub(in crate::promql_loki) fn is_name_of(queried: &str, metric: &StoredMetric) -> bool {
    !series_named(metric, &queried.to_lowercase()).is_empty()
}

/// What a name that no catalogued metric has most likely means, as OpenTelemetry writes names:
/// `oneuptime_monitor_response_time` is `oneuptime.monitor.response.time`.
pub(in crate::promql_loki) fn dotted_requests(queried: &str) -> Vec<MetricRequest> {
    let wanted = queried.to_lowercase();
    let mut requests = Vec::new();
    for (name, kind) in meant_by_ending(&wanted) {
        add_request(&mut requests, queried, &name.replace('_', "."), kind);
    }
    requests
}

/// The units a metric that the catalogue does not list may be in, for a name that holds one.
const LIKELY_UNITS: [&str; 14] = [
    "s", "ms", "us", "ns", "min", "h", "d", "By", "KiBy", "MiBy", "GiBy", "By/s", "1", "%",
];

/// The metrics a name means among some that the catalogue does not list. Nobody knows their unit,
/// so a name with a unit in it finds them too, unless one of them has that very name.
pub(in crate::promql_loki) fn resolve_unlisted_name(
    queried: &str,
    unlisted: &[StoredMetric],
) -> Vec<MetricRequest> {
    let wanted = queried.to_lowercase();
    let mut requests = Vec::new();
    for metric in unlisted {
        for kind in series_named(metric, &wanted) {
            add_request(&mut requests, queried, &metric.name, kind);
        }
    }
    if !requests.is_empty() {
        return requests;
    }
    for metric in unlisted {
        if !could_be_named(metric, &wanted) {
            continue;
        }
        for unit in LIKELY_UNITS {
            let in_unit = StoredMetric {
                unit: unit.to_string(),
                ..metric.clone()
            };
            for kind in series_named(&in_unit, &wanted) {
                add_request(&mut requests, queried, &metric.name, kind);
            }
        }
    }
    requests
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn metric(name: &str, unit: &str) -> StoredMetric {
        StoredMetric {
            unit: unit.to_string(),
            ..StoredMetric::named(name)
        }
    }

    fn counter(name: &str, unit: &str) -> StoredMetric {
        StoredMetric {
            is_monotonic: true,
            ..metric(name, unit)
        }
    }

    fn labels(attributes: Value) -> Value {
        let attributes = attributes.as_object().cloned().unwrap_or_default();
        json!(attributes_to_promql_labels(&attributes))
    }

    /// `stored name:kind` of each request for a series named `queried`, sorted.
    fn asked(queried: &str, requests: &[MetricRequest]) -> Vec<String> {
        let mut asked: Vec<String> = requests
            .iter()
            .map(|request| {
                assert_eq!(request.series_name, queried);
                format!("{}:{:?}", request.stored_name, request.kind).to_lowercase()
            })
            .collect();
        asked.sort();
        asked
    }

    /// What `queried` means among the metrics a catalogue lists.
    fn requests(queried: &str, stored: &[StoredMetric]) -> Vec<String> {
        asked(queried, &resolve_metric_name(queried, stored))
    }

    #[test]
    fn names_and_labels_keep_only_what_prometheus_allows() {
        for (stored, named) in [
            (
                "http.server.request.duration",
                "http_server_request_duration",
            ),
            ("job:requests:rate5m", "job:requests:rate5m"),
            ("k8s.pod-memory", "k8s_pod_memory"),
            ("already_valid", "already_valid"),
        ] {
            assert_eq!(to_promql_metric_name(stored), named);
        }
        for (key, label) in [
            ("resource.service.name", "resource_service_name"),
            ("a:b", "a_b"),
            ("code", "code"),
        ] {
            assert_eq!(to_promql_label_name(key), label);
        }
    }

    #[test]
    fn a_series_has_its_attributes_as_labels_and_job_and_instance_from_the_resource() {
        assert_eq!(
            labels(json!({
                "http.method": "GET",
                "resource.service.name": "checkout",
                "resource.service.namespace": "shop",
                "resource.service.instance.id": "pod-7",
            })),
            json!({
                "http_method": "GET",
                "resource_service_name": "checkout",
                "resource_service_namespace": "shop",
                "resource_service_instance_id": "pod-7",
                "job": "shop/checkout",
                "instance": "pod-7",
            })
        );
        // An attribute of that name wins over the one worked out.
        assert_eq!(
            labels(json!({
                "job": "node-exporter",
                "instance": "10.0.0.1:9100",
                "resource.service.name": "otel-collector",
            })),
            json!({
                "job": "node-exporter",
                "instance": "10.0.0.1:9100",
                "resource_service_name": "otel-collector",
            })
        );
        // A host is not the instance of a service.
        assert_eq!(
            labels(json!({ "resource.host.name": "web-1" })),
            json!({ "resource_host_name": "web-1" })
        );
        // Keys that name one label join their values, in key order, equal ones too.
        for (attributes, joined) in [
            (json!({ "a.b": "x", "a_b": "y" }), "x;y"),
            (json!({ "a.b": "x", "a_b": "x" }), "x;x"),
            (json!({ "a.b": "x", "a/b": "x", "a_b": "y" }), "x;x;y"),
        ] {
            assert_eq!(labels(attributes), json!({ "a_b": joined }));
        }
        assert_eq!(
            labels(json!({
                "empty": "",
                "scope.attributes": "[{...}]",
                "scope.name": "io.opentelemetry.http",
                "le": "0.5",
                "quantile": "0.9",
                "__name__": "spoofed",
            })),
            json!({ "scope_name": "io.opentelemetry.http" })
        );
        let own = json!({ "le": "0.5", "quantile": "", "code": "200" });
        assert_eq!(
            own_point_labels(own.as_object().unwrap_or(&Map::new())),
            LabelMap::from([("le".to_string(), "0.5".to_string())])
        );
    }

    /// Node's own expectations, worked out from OpenTelemetry's compatibility rules as
    /// Prometheus' otlptranslator applies them.
    #[test]
    fn a_unit_is_the_word_prometheus_writes() {
        for (unit, word) in [
            ("s", "seconds"),
            ("ms", "milliseconds"),
            ("us", "microseconds"),
            ("ns", "nanoseconds"),
            ("min", "minutes"),
            ("h", "hours"),
            ("d", "days"),
            ("By", "bytes"),
            ("KiBy", "kibibytes"),
            ("MiBy", "mebibytes"),
            ("GiBy", "gibibytes"),
            ("TiBy", "tibibytes"),
            ("KBy", "kilobytes"),
            ("MBy", "megabytes"),
            ("GBy", "gigabytes"),
            ("TBy", "terabytes"),
            ("m", "meters"),
            ("V", "volts"),
            ("A", "amperes"),
            ("J", "joules"),
            ("W", "watts"),
            ("g", "grams"),
            ("Cel", "celsius"),
            ("Hz", "hertz"),
            ("%", "percent"),
            ("By/s", "bytes_per_second"),
            ("m/h", "meters_per_hour"),
            ("By/m", "bytes_per_minute"),
            ("By/d", "bytes_per_day"),
            ("By/w", "bytes_per_week"),
            ("By/mo", "bytes_per_month"),
            ("By/y", "bytes_per_year"),
            // Not in the table of units after a slash: written as it is.
            ("By/min", "bytes_per_min"),
            ("{packet}/s", "per_second"),
            ("1/s", "per_second"),
            ("By/{batch}", "bytes"),
            ("km", "km"),
            ("foo.bar", "foo_bar"),
            (" s ", "seconds"),
        ] {
            assert_eq!(to_prometheus_unit(unit), word, "{unit}");
            assert_eq!(
                prometheus_name(&metric("x.duration", unit), NamedAs::Other),
                format!("x_duration_{word}"),
                "{unit}"
            );
        }
        for unit in ["", "1", "{request}", "{a}/{b}"] {
            assert_eq!(to_prometheus_unit(unit), "", "{unit}");
            assert_eq!(
                prometheus_name(&metric("x.duration", unit), NamedAs::Other),
                "x_duration",
                "{unit}"
            );
        }
    }

    #[test]
    fn a_name_is_put_together_as_prometheus_does() {
        use NamedAs::{Counter, Gauge, Other};
        for (name, unit, kind, expected) in [
            (
                "system.cpu.utilization",
                "1",
                Gauge,
                "system_cpu_utilization_ratio",
            ),
            (
                "system.cpu.utilization",
                "1",
                Other,
                "system_cpu_utilization",
            ),
            ("k8s.pod.restarts", "1", Counter, "k8s_pod_restarts_total"),
            ("x.rate", "1/s", Gauge, "x_rate_per_second"),
            (
                "system.network.packets",
                "{packets}",
                Counter,
                "system_network_packets_total",
            ),
            // Its own word is in the name already: only what it is per is added.
            ("x.requests", "requests/mo", Gauge, "x_requests_per_month"),
            (
                "process.cpu.seconds",
                "s",
                Counter,
                "process_cpu_seconds_total",
            ),
            ("x.bytes.sent", "By", Other, "x_bytes_sent"),
            ("http.requests.total", "", Counter, "http_requests_total"),
            ("a.total.b", "", Counter, "a_b_total"),
            ("cache.hit.ratio", "1", Gauge, "cache_hit_ratio"),
            ("x..y-z", "", Gauge, "x_y_z"),
            ("5xx.responses", "", Counter, "_5xx_responses_total"),
            ("job:rate:5m", "", Gauge, "job:rate:5m"),
        ] {
            assert_eq!(prometheus_name(&metric(name, unit), kind), expected);
        }
    }

    #[test]
    fn a_name_finds_the_metrics_it_can_mean() {
        let stored = [
            StoredMetric::named("http.server.request.duration"),
            StoredMetric::named("http_requests"),
            StoredMetric::named("system.cpu.utilization"),
            StoredMetric::named("queue_depth_bucket"),
        ];
        for (queried, expected) in [
            (
                "system_cpu_utilization",
                vec![
                    "system.cpu.utilization:value",
                    "system_cpu_utilization:value",
                ],
            ),
            (
                "http_server_request_duration_bucket",
                vec![
                    "http.server.request.duration:bucket",
                    "http_server_request_duration:bucket",
                    "http_server_request_duration_bucket:value",
                ],
            ),
            (
                "http_server_request_duration_count",
                vec![
                    "http.server.request.duration:count",
                    "http_server_request_duration:count",
                    "http_server_request_duration_count:value",
                ],
            ),
            (
                "http_server_request_duration_sum",
                vec![
                    "http.server.request.duration:sum",
                    "http_server_request_duration:sum",
                    "http_server_request_duration_sum:value",
                ],
            ),
            (
                "http_requests_total",
                vec!["http_requests:value", "http_requests_total:value"],
            ),
            (
                "queue_depth_bucket",
                vec!["queue_depth:bucket", "queue_depth_bucket:value"],
            ),
            // A name in quotes, as Prometheus 3 takes one, is the name as it is stored.
            (
                "http.server.request.duration",
                vec!["http.server.request.duration:value"],
            ),
            // Names are stored in lower case.
            (
                "System_CPU_Utilization",
                vec![
                    "system.cpu.utilization:value",
                    "system_cpu_utilization:value",
                ],
            ),
            ("brand_new_metric", vec!["brand_new_metric:value"]),
        ] {
            assert_eq!(requests(queried, &stored), expected, "{queried}");
        }
    }

    #[test]
    fn a_name_with_a_unit_finds_only_the_metric_in_that_unit() {
        let stored = [
            metric("http.server.request.duration", "s"),
            metric("system.memory.usage", "By"),
            metric("system.cpu.utilization", "1"),
            counter("system.network.io", "By"),
            metric("rpc.server.duration", "ms"),
            counter("total.errors", ""),
        ];
        let finds = |queried: &str, found: &str| {
            requests(queried, &stored)
                .iter()
                .any(|request| request == found)
        };
        for suffix in ["bucket", "count", "sum"] {
            let found = format!("http.server.request.duration:{suffix}");
            for name in [
                "http_server_request_duration_seconds",
                "http_server_request_duration",
            ] {
                assert!(finds(&format!("{name}_{suffix}"), &found), "{name}");
            }
        }
        for (queried, found) in [
            ("system_memory_usage_bytes", "system.memory.usage:value"),
            (
                "system_cpu_utilization_ratio",
                "system.cpu.utilization:value",
            ),
            ("system_cpu_utilization", "system.cpu.utilization:value"),
            ("system_network_io_bytes_total", "system.network.io:value"),
            ("system_network_io", "system.network.io:value"),
            (
                "rpc_server_duration_milliseconds_bucket",
                "rpc.server.duration:bucket",
            ),
            // The word a counter moves to the end was its first.
            ("errors_total", "total.errors:value"),
        ] {
            assert!(finds(queried, found), "{queried}");
        }
        for (queried, missed) in [
            (
                "rpc_server_duration_seconds_bucket",
                "rpc.server.duration:bucket",
            ),
            ("system_memory_usage_seconds", "system.memory.usage:value"),
        ] {
            assert!(!finds(queried, missed), "{queried}");
        }
        // Without its unit in the catalogue, a name with one finds nothing.
        assert!(!requests(
            "system_memory_usage_bytes",
            &[StoredMetric::named("system.memory.usage")]
        )
        .contains(&"system.memory.usage:value".to_string()));
    }

    #[test]
    fn a_name_is_told_to_be_a_listed_metrics_or_not() {
        let duration = metric("http.server.request.duration", "s");
        for (queried, is_its_name) in [
            ("http_server_request_duration_seconds_bucket", true),
            ("http_server_request_duration_count", true),
            ("HTTP_Server_Request_Duration_sum", true),
            ("http.server.request.duration", true),
            ("http_server_request_duration_milliseconds_bucket", false),
            ("http_server_request", false),
        ] {
            assert_eq!(is_name_of(queried, &duration), is_its_name, "{queried}");
        }
    }

    #[test]
    fn a_name_no_metric_is_listed_under_is_looked_for_as_opentelemetry_writes_it() {
        assert_eq!(
            asked(
                "oneuptime_monitor_response_time",
                &dotted_requests("oneuptime_monitor_response_time")
            ),
            ["oneuptime.monitor.response.time:value"]
        );
        assert_eq!(
            asked("Rpc_Calls_total", &dotted_requests("Rpc_Calls_total")),
            ["rpc.calls.total:value", "rpc.calls:value"]
        );
        assert_eq!(
            asked("rpc_duration_sum", &dotted_requests("rpc_duration_sum")),
            ["rpc.duration.sum:value", "rpc.duration:sum"]
        );
    }

    #[test]
    fn a_name_finds_a_metric_whose_unit_nobody_declared() {
        let unlisted = [
            StoredMetric::named("http.server.request.duration"),
            StoredMetric::named("k8s.pod-memory.usage"),
            StoredMetric::named("disk.usage"),
            StoredMetric::named("disk.usage.bytes"),
        ];
        for (queried, expected) in [
            // Its own name, written with underscores.
            ("k8s_pod_memory_usage", vec!["k8s.pod-memory.usage:value"]),
            // One with a unit in it.
            (
                "http_server_request_duration_seconds_bucket",
                vec!["http.server.request.duration:bucket"],
            ),
            (
                "k8s_pod_memory_usage_bytes",
                vec!["k8s.pod-memory.usage:value"],
            ),
            // One of them has that very name.
            ("disk_usage_bytes", vec!["disk.usage.bytes:value"]),
            ("http_client_request_duration_seconds_bucket", vec![]),
        ] {
            assert_eq!(
                asked(queried, &resolve_unlisted_name(queried, &unlisted)),
                expected,
                "{queried}"
            );
        }
    }

    #[test]
    fn a_series_has_one_name_for_a_pattern() {
        assert_eq!(
            canonical_names(&metric("http.server.request.duration", "s")),
            [
                ("http_server_request_duration_seconds", SeriesKind::Value),
                (
                    "http_server_request_duration_seconds_bucket",
                    SeriesKind::Bucket
                ),
                (
                    "http_server_request_duration_seconds_count",
                    SeriesKind::Count
                ),
                ("http_server_request_duration_seconds_sum", SeriesKind::Sum),
            ]
            .map(|(name, kind)| (name.to_string(), kind))
        );
        for (metric, value) in [
            (
                counter("system.network.io", "By"),
                "system_network_io_bytes_total",
            ),
            (
                metric("system.cpu.utilization", "1"),
                "system_cpu_utilization_ratio",
            ),
            // Sent under a Prometheus name, it keeps it, counter or not.
            (
                counter("http_request_duration_seconds_bucket", "seconds"),
                "http_request_duration_seconds_bucket",
            ),
            (metric("温度", ""), "__"),
        ] {
            assert_eq!(
                canonical_names(&metric)
                    .first()
                    .map(|(name, _)| name.as_str()),
                Some(value)
            );
        }
    }

    #[test]
    fn a_metric_is_listed_under_the_names_of_its_series() {
        for (metric, point_type, expected) in [
            (
                metric("http.server.request.duration", "s"),
                Some("Histogram"),
                vec![
                    "http_server_request_duration_seconds_bucket",
                    "http_server_request_duration_seconds_count",
                    "http_server_request_duration_seconds_sum",
                ],
            ),
            (
                metric("rpc.latency", "ms"),
                Some("ExponentialHistogram"),
                vec![
                    "rpc_latency_milliseconds_count",
                    "rpc_latency_milliseconds_sum",
                ],
            ),
            (
                metric("rpc.latency", "ms"),
                Some("Summary"),
                vec![
                    "rpc_latency_milliseconds",
                    "rpc_latency_milliseconds_count",
                    "rpc_latency_milliseconds_sum",
                ],
            ),
            (
                counter("http.server.requests", "{request}"),
                None,
                vec!["http_server_requests_total"],
            ),
            (
                metric("system.cpu.utilization", "1"),
                None,
                vec!["system_cpu_utilization_ratio"],
            ),
            (metric("queue.size", "1"), Some("Sum"), vec!["queue_size"]),
            // Remote-written series keep their names, never adding `_total`.
            (
                counter("http_request_duration_seconds_bucket", "seconds"),
                None,
                vec!["http_request_duration_seconds_bucket"],
            ),
        ] {
            let mut names = prometheus_series_names(&metric, point_type);
            names.sort();
            assert_eq!(names, expected, "{metric:?}");
        }
        assert_eq!(
            prometheus_family_name(&counter("node_cpu_seconds_total", ""), None),
            "node_cpu_seconds_total"
        );
    }
}
