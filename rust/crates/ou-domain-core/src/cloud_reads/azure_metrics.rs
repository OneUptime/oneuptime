//! The key metrics of an Azure connection's resources (Node's `AzureCloudConnector`'s metric
//! read, `AzureMetricReads.ts`, #14927).
//!
//! Each resource type is read with the key metrics its definitions offer
//! ([`select_metrics`]): asked of a few of its resources, of different kinds where the listing
//! says, and kept a day in the connection's state (`pullState.azureMetricDefinitions`, which an
//! Azure stream's decoder reads too). A resource's metrics are asked a call per grain, each when
//! its grain's window has something new: its minute metrics every read, an hourly one once an
//! hour, a key metric marked as kept at five minutes in a five-minute call every 15 minutes.
//! How the calls are made - aggregations, batches, how many at once and asking again - is
//! [`super::azure_metric_reads`]'s. A Service Bus or Event Hubs namespace's metrics are split
//! by its entities, a key metric the catalog splits alone by its dimension. A metric Azure said
//! lately it does not serve for a resource is left out until it is asked again
//! ([`super::azure_metric_memory`]).
//!
//! Each series is written as the collector's `azure_monitor` receiver writes it: named
//! `azure_<metric>_<aggregation>`, on the resource's ARM id, name, type, group, location and
//! grain, its subscription on the OTel resource. A grain's window moves on once a call of it
//! was answered.

use super::azure_catalog::{
    is_five_minute_key_metric, key_metric_split, key_metric_split_top, key_metrics,
    max_metrics_per_resource, max_split_series_per_metric, read_metric_names, stored_metric_name,
    AzureTypeKeyMetrics, AZURE_DIMENSION_ATTRIBUTE_PREFIX, AZURE_FIVE_MINUTE_GRAIN,
    AZURE_FIVE_MINUTE_READ_MINUTES,
};
use super::azure_metric_memory::{is_unsupported_now, MetricStatus};
use super::azure_metric_reads::{MetricFailure, MetricPlace, MetricRequest};
use super::payload::{
    connection_resource_attributes, string_attribute, CloudMetric, CloudMetricDatapointSet,
    CloudMetricGroup, CloudMetricPoint, OtlpAttribute,
};
use super::windows::{metric_window, metric_window_policy, MetricWindow};
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};

/// How long after its minute Azure Monitor serves a metric (`AZURE_METRIC_DELAY_MS`).
pub const AZURE_METRIC_DELAY_MS: i64 = 4 * 60 * 1000;
/// The most resources whose metrics a read reads (`AZURE_MAX_RESOURCES_WITH_METRICS`).
pub const AZURE_MAX_RESOURCES_WITH_METRICS: usize = 2000;
/// Resources a type's definitions are read from at most (`AZURE_DEFINITION_SAMPLES`).
pub const AZURE_DEFINITION_SAMPLES: usize = 3;
/// What a kept selection holds, by release (`AZURE_SELECTION_VERSION`).
const AZURE_SELECTION_VERSION: &str = "2";
const DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// Azure Monitor's time grains, as seconds (`GRAIN_SECONDS`).
const GRAIN_SECONDS: [(&str, i64); 8] = [
    ("PT1M", 60),
    ("PT5M", 300),
    ("PT15M", 900),
    ("PT30M", 1800),
    ("PT1H", 3600),
    ("PT6H", 21600),
    ("PT12H", 43200),
    ("P1D", 86400),
];

fn grain_seconds(grain: &str) -> Option<i64> {
    let grain = grain.to_uppercase();
    GRAIN_SECONDS
        .iter()
        .find(|(name, _)| *name == grain)
        .map(|(_, seconds)| *seconds)
}

/// A resource whose metrics are read.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResourceToRead {
    /// Its ARM id.
    pub arm_id: String,
    /// Its name.
    pub name: String,
    /// Its type, as the catalog spells it.
    pub resource_type: String,
    /// Its resource group.
    pub resource_group: String,
    /// Its location.
    pub location: String,
    /// Its subscription.
    pub subscription_id: String,
    /// Resource Manager's kind of it, when the listing said: resources of one type and different
    /// kinds publish different metrics.
    pub kind: String,
}

/// A metric's definition, as Azure Monitor lists it (`AzureMetricDefinition`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MetricDefinition {
    /// Its name.
    pub name: String,
    /// Its unit.
    pub unit: String,
    /// The aggregation it is read with.
    pub primary_aggregation: String,
    /// The grains it is kept at.
    pub time_grains: Vec<String>,
    /// Every aggregation it is served with.
    pub supported_aggregations: Vec<String>,
}

/// A metric a resource is read with (`SelectedMetric`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SelectedMetric {
    /// Its name.
    pub name: String,
    /// The aggregation it is read with.
    pub aggregation: String,
    /// The grain it is read at.
    pub grain: String,
    /// Its unit.
    pub unit: String,
    /// Every aggregation its definition says it is served with.
    pub supported_aggregations: Vec<String>,
}

/// A metric definitions answer, read (`getMetricDefinitions`).
pub fn read_definitions(answer: &Value) -> Vec<MetricDefinition> {
    let text = |value: Option<&Value>| {
        value
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("")
            .to_string()
    };
    answer
        .get("value")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|definition| MetricDefinition {
            name: text(definition.get("name").and_then(|name| name.get("value"))),
            unit: text(definition.get("unit")),
            primary_aggregation: text(definition.get("primaryAggregationType")),
            time_grains: definition
                .get("metricAvailabilities")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(|availability| text(availability.get("timeGrain")))
                .filter(|grain| !grain.is_empty())
                .collect(),
            supported_aggregations: definition
                .get("supportedAggregationTypes")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(|aggregation| text(Some(aggregation)))
                .filter(|aggregation| !aggregation.is_empty() && aggregation != "None")
                .collect(),
        })
        .filter(|definition| !definition.name.is_empty())
        .collect()
}

/// The finest grain from a minute up, of those a definition lists (`pickAzureGrain`).
pub fn pick_grain(grains: &[String]) -> Option<String> {
    let mut best: Option<(String, i64)> = None;
    for grain in grains {
        if let Some(seconds) = grain_seconds(grain) {
            if best.as_ref().is_none_or(|(_, kept)| seconds < *kept) {
                best = Some((grain.to_uppercase(), seconds));
            }
        }
    }
    best.map(|(grain, _)| grain)
}

/// The key metrics a resource type is read with, as its definitions allow, in the catalog's
/// order, at most [`max_metrics_per_resource`] (`selectAzureMetrics`).
pub fn select_metrics(
    key_metrics: &AzureTypeKeyMetrics,
    definitions: &[MetricDefinition],
) -> Vec<SelectedMetric> {
    let by_name: HashMap<String, &MetricDefinition> = definitions
        .iter()
        .map(|definition| (definition.name.to_lowercase(), definition))
        .collect();
    let mut selected = Vec::new();
    for name in read_metric_names(key_metrics) {
        let Some(definition) = by_name.get(&name.to_lowercase()) else {
            continue;
        };
        let Some(grain) = pick_grain(&definition.time_grains) else {
            continue;
        };
        if definition.primary_aggregation.is_empty() {
            continue;
        }
        selected.push(SelectedMetric {
            name: definition.name.clone(),
            aggregation: definition.primary_aggregation.clone(),
            grain,
            unit: definition.unit.clone(),
            supported_aggregations: definition.supported_aggregations.clone(),
        });
        if selected.len() >= max_metrics_per_resource() {
            break;
        }
    }
    selected
}

/// The selections of several resources of a type together, each metric once - the first
/// resource to publish it keeps its aggregation and grain - in the catalog's order
/// (`mergeAzureSelections`).
pub fn merge_selections(
    key_metrics: &AzureTypeKeyMetrics,
    selections: &[Vec<SelectedMetric>],
) -> Vec<SelectedMetric> {
    let mut by_name: HashMap<String, &SelectedMetric> = HashMap::new();
    for metric in selections.iter().flatten() {
        by_name.entry(metric.name.to_lowercase()).or_insert(metric);
    }
    let mut merged = Vec::new();
    for name in read_metric_names(key_metrics) {
        if let Some(metric) = by_name.get(&name.to_lowercase()) {
            merged.push((*metric).clone());
        }
        if merged.len() >= max_metrics_per_resource() {
            break;
        }
    }
    merged
}

/// A short fingerprint of a type's key metrics: a selection made for another list of them is
/// read again (`getAzureKeyMetricsFingerprint`, Node's djb2 to the bit).
pub fn fingerprint(key_metrics: &AzureTypeKeyMetrics) -> String {
    let text = std::iter::once(format!("v{AZURE_SELECTION_VERSION}"))
        .chain(
            read_metric_names(key_metrics)
                .into_iter()
                .map(str::to_string),
        )
        .map(|name| name.to_lowercase())
        .collect::<Vec<_>>()
        .join("|");
    let mut hash: i32 = 5381;
    for unit in text.encode_utf16() {
        hash = hash
            .wrapping_shl(5)
            .wrapping_add(hash)
            .wrapping_add(i32::from(unit));
    }
    format!("{:x}", hash as u32)
}

fn is_older_than(iso: Option<&str>, age_ms: i64, now: DateTime<Utc>) -> bool {
    iso.and_then(ou_security::log_parsers::js::js_date_parse)
        .is_none_or(|at| (now - at).num_milliseconds() >= age_ms)
}

/// A selection the connection's state kept, while it holds (`readCachedSelection`): made for
/// these key metrics, and a day old at most - any age while the read does not list.
pub fn read_cached_selection(
    cached: Option<&Value>,
    fingerprint: &str,
    now: DateTime<Utc>,
    keep_stale: bool,
) -> Option<Vec<SelectedMetric>> {
    let entry = cached?.as_object()?;
    if entry.get("of").and_then(Value::as_str) != Some(fingerprint)
        || (!keep_stale && is_older_than(entry.get("at").and_then(Value::as_str), DAY_MS, now))
    {
        return None;
    }
    let text = |value: Option<&Value>| match value {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    };
    Some(
        entry
            .get("metrics")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .map(|metric| SelectedMetric {
                name: text(metric.get("name")),
                unit: text(metric.get("unit")),
                aggregation: text(metric.get("aggregation")),
                grain: text(metric.get("grain")),
                supported_aggregations: metric
                    .get("aggregations")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                    .iter()
                    .filter_map(Value::as_str)
                    .filter(|aggregation| !aggregation.is_empty())
                    .map(str::to_string)
                    .collect(),
            })
            .collect(),
    )
}

/// A selection as the connection's state keeps it (`toCachedSelection`).
pub fn to_cached_selection(
    selected: &[SelectedMetric],
    fingerprint: &str,
    now: DateTime<Utc>,
) -> Value {
    json!({
        "at": now.to_rfc3339_opts(SecondsFormat::Millis, true),
        "of": fingerprint,
        "metrics": selected
            .iter()
            .map(|metric| {
                let mut kept = json!({
                    "name": metric.name,
                    "unit": metric.unit,
                    "aggregation": metric.aggregation,
                    "grain": metric.grain,
                });
                if !metric.supported_aggregations.is_empty() {
                    kept["aggregations"] = json!(metric.supported_aggregations);
                }
                kept
            })
            .collect::<Vec<_>>(),
    })
}

/// The resources a type's definitions are read from: of different kinds first, then any, at
/// most [`AZURE_DEFINITION_SAMPLES`] (`pickAzureDefinitionSamples`).
pub fn pick_definition_samples<'a>(resources: &[&'a ResourceToRead]) -> Vec<&'a ResourceToRead> {
    let mut picked: Vec<&ResourceToRead> = Vec::new();
    let mut kinds: HashSet<String> = HashSet::new();
    for resource in resources {
        let kind = resource.kind.trim().to_lowercase();
        if picked.len() < AZURE_DEFINITION_SAMPLES && kinds.insert(kind) {
            picked.push(resource);
        }
    }
    for resource in resources {
        if picked.len() >= AZURE_DEFINITION_SAMPLES {
            break;
        }
        if !picked.iter().any(|kept| std::ptr::eq(*kept, *resource)) {
            picked.push(resource);
        }
    }
    picked
}

/// One grain's calls: where its window is kept, and what it reads now (`AzureReadGroup`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadGroup {
    /// The grain its calls ask for.
    pub grain: String,
    /// Where its window is kept in the connection's state (`cursors`).
    pub cursor_key: String,
    /// What it reads now: none when nothing new is there yet, or it is not due.
    pub window: Option<MetricWindow>,
}

/// The five-minute call's cursor: five minutes, read every 15 (`AZURE_FIVE_MINUTE_CURSOR`).
pub fn five_minute_cursor() -> String {
    format!("300/{}", AZURE_FIVE_MINUTE_READ_MINUTES * 60)
}

/// Every grain's read group, and the five-minute one's, as of `now` (`getAzureReadGroups`).
pub fn read_groups(
    cursors: &Map<String, Value>,
    now: DateTime<Utc>,
) -> BTreeMap<String, ReadGroup> {
    let mut groups = BTreeMap::new();
    for (grain, seconds) in GRAIN_SECONDS {
        let cursor_key = seconds.to_string();
        let window = metric_window(
            &metric_window_policy(seconds, AZURE_METRIC_DELAY_MS, None),
            cursors.get(&cursor_key).and_then(Value::as_str),
            now,
        );
        groups.insert(
            grain.to_string(),
            ReadGroup {
                grain: grain.to_string(),
                cursor_key,
                window,
            },
        );
    }
    let cursor_key = five_minute_cursor();
    let window = metric_window(
        &metric_window_policy(
            300,
            AZURE_METRIC_DELAY_MS,
            Some(AZURE_FIVE_MINUTE_READ_MINUTES * 60 * 1000),
        ),
        cursors.get(&cursor_key).and_then(Value::as_str),
        now,
    );
    groups.insert(
        cursor_key.clone(),
        ReadGroup {
            grain: AZURE_FIVE_MINUTE_GRAIN.to_string(),
            cursor_key,
            window,
        },
    );
    groups
}

/// The read group a selected metric of the type is read in (`getAzureReadGroupKey`).
pub fn read_group_key(resource_type: &str, metric: &SelectedMetric) -> String {
    if metric.grain.eq_ignore_ascii_case(AZURE_FIVE_MINUTE_GRAIN)
        && is_five_minute_key_metric(resource_type, &metric.name)
    {
        five_minute_cursor()
    } else {
        metric.grain.to_uppercase()
    }
}

/// One call's metrics of a resource (`AzureMetricCallGroup`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallGroup {
    /// The read group it is of.
    pub group_key: String,
    /// The grain it asks for.
    pub grain: String,
    /// The window it reads.
    pub window: MetricWindow,
    /// Its metrics.
    pub metrics: Vec<SelectedMetric>,
    /// The dimension its series are split by: a resource a call, never a batch...
    pub split_by: Option<String>,
    /// The most series of each metric.
    pub top: Option<usize>,
    /// The aggregation a split read picks its busiest values by ("sum desc").
    pub order_by: Option<String>,
    /// ...but a key metric's own split: every metric of the group has the dimension, as the
    /// catalog documents it, so a batch's one filter asks each resource of it alike.
    pub batches_split: bool,
    /// Whether a split answered at its `top` says the resource has more than were read.
    pub reports_capped: bool,
}

/// What a resource asks Azure Monitor for this read (`buildAzureMetricRequest`): its metrics by
/// read group - each whose window is due - and by split. A Service Bus or Event Hubs namespace's
/// are split by its entities. A key metric the catalog splits alone is asked in a call of its
/// own, which the type's resources share in batches. A metric Azure said lately it does not
/// serve for the resource is left out until it is asked again (`status`).
pub fn build_request(
    resource: &ResourceToRead,
    selected: &[SelectedMetric],
    groups: &BTreeMap<String, ReadGroup>,
    status: Option<&MetricStatus>,
    now: DateTime<Utc>,
) -> MetricRequest {
    let type_split =
        key_metrics(&resource.resource_type).and_then(|entry| entry.split_by_dimension.clone());
    let mut calls: Vec<(String, CallGroup)> = Vec::new();
    for metric in selected {
        if is_unsupported_now(status, &metric.name, now) {
            continue;
        }
        let key = read_group_key(&resource.resource_type, metric);
        let Some(group) = groups.get(&key) else {
            continue;
        };
        // Nothing new of its grain yet, or not due: the next read reads it.
        let Some(window) = group.window else {
            continue;
        };
        let key_split = key_metric_split(&resource.resource_type, &metric.name);
        let call_key = format!("{key}\n{}\n", key_split.unwrap_or(""));
        match calls.iter_mut().find(|(existing, _)| *existing == call_key) {
            Some((_, call)) => call.metrics.push(metric.clone()),
            None => {
                // The split rides on the resource's own call, never a call per queue: a
                // namespace's by its entities. A key metric's split alone is a call of its own,
                // whose resources share batches.
                let (split_by, top, batches_split) = match (key_split, &type_split) {
                    (Some(split), _) => {
                        (Some(split.to_string()), Some(key_metric_split_top()), true)
                    }
                    (None, Some(split)) => (
                        Some(split.clone()),
                        Some(max_split_series_per_metric()),
                        false,
                    ),
                    (None, None) => (None, None, false),
                };
                calls.push((
                    call_key,
                    CallGroup {
                        group_key: key,
                        grain: group.grain.clone(),
                        window,
                        metrics: vec![metric.clone()],
                        split_by,
                        top,
                        order_by: None,
                        batches_split,
                        // A key metric's values are a few categories; a namespace's says so.
                        reports_capped: key_split.is_none(),
                    },
                ));
            }
        }
    }
    MetricRequest {
        place: MetricPlace {
            arm_id: resource.arm_id.clone(),
            subscription_id: resource.subscription_id.clone(),
            region: resource.location.clone(),
            resource_type: resource.resource_type.clone(),
        },
        groups: calls.into_iter().map(|(_, call)| call).collect(),
    }
}

/// The aggregations a call names: each of its metrics' own, once (`getCallAggregations`).
pub fn call_aggregations(metrics: &[SelectedMetric]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for metric in metrics {
        if !seen
            .iter()
            .any(|kept| kept.eq_ignore_ascii_case(metric.aggregation.trim()))
        {
            seen.push(metric.aggregation.clone());
        }
    }
    seen
}

/// One series an answer holds (`AzureMetricSeries`).
#[derive(Debug, Clone, PartialEq)]
pub struct MetricSeries {
    /// Its metric's name.
    pub metric_name: String,
    /// Its unit.
    pub unit: String,
    /// Its points.
    pub points: Vec<CloudMetricPoint>,
    /// Its dimension values, each name lowercased.
    pub dimensions: Vec<(String, String)>,
}

/// A metrics answer's series, each read with its metric's aggregation (`readMetricSeries`).
pub fn read_metric_series(
    answer: &Value,
    aggregation_of: &HashMap<String, String>,
) -> Vec<MetricSeries> {
    let text = |value: Option<&Value>| value.and_then(Value::as_str).unwrap_or("").to_string();
    let mut series = Vec::new();
    for metric in answer
        .get("value")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let name = text(metric.get("name").and_then(|name| name.get("value")));
        if name.is_empty() {
            continue;
        }
        let aggregation = aggregation_of
            .get(&name.to_lowercase())
            .cloned()
            .unwrap_or_default();
        // average, total, maximum, minimum, count: lowercased in the answer.
        let field = {
            let mut characters = aggregation.chars();
            characters
                .next()
                .map(|first| first.to_lowercase().chain(characters).collect::<String>())
                .unwrap_or_default()
        };
        for timeseries in metric
            .get("timeseries")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            let points: Vec<CloudMetricPoint> = timeseries
                .get("data")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(|point| {
                    let value = point
                        .get(&field)?
                        .as_f64()
                        .filter(|value| value.is_finite())?;
                    let time_ms = ou_security::log_parsers::js::js_date_parse(
                        point.get("timeStamp")?.as_str()?,
                    )?
                    .timestamp_millis();
                    Some(CloudMetricPoint { time_ms, value })
                })
                .collect();
            if points.is_empty() {
                continue;
            }
            let dimensions = timeseries
                .get("metadatavalues")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter_map(|metadata| {
                    let name = text(metadata.get("name").and_then(|name| name.get("value")))
                        .trim()
                        .to_lowercase();
                    (!name.is_empty()).then(|| (name, text(metadata.get("value"))))
                })
                .collect();
            series.push(MetricSeries {
                metric_name: name.clone(),
                unit: text(metric.get("unit")),
                points,
                dimensions,
            });
        }
    }
    series
}

/// The metrics Azure Monitor answered with an error of their own - an errorCode other than
/// Success - while it answered the call's others (`readMetricFailures`).
pub fn read_metric_failures(answer: &Value) -> Vec<MetricFailure> {
    let text = |value: Option<&Value>| value.and_then(Value::as_str).unwrap_or("").to_string();
    answer
        .get("value")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|metric| {
            let code = text(metric.get("errorCode")).trim().to_string();
            if code.is_empty() || code.eq_ignore_ascii_case("success") {
                return None;
            }
            Some(MetricFailure {
                metric_name: text(metric.get("name").and_then(|name| name.get("value"))),
                code,
                message: text(metric.get("errorMessage")),
            })
        })
        .collect()
}

/// The metrics answered with `top` series or more: there were more to read
/// (`readCappedMetrics`).
pub fn read_capped_metrics(answer: &Value, top: usize) -> Vec<String> {
    answer
        .get("value")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|metric| {
            let name = metric
                .get("name")
                .and_then(|name| name.get("value"))
                .and_then(Value::as_str)
                .unwrap_or("");
            let series = metric
                .get("timeseries")
                .and_then(Value::as_array)
                .map_or(0, Vec::len);
            (!name.is_empty() && series >= top).then(|| name.to_string())
        })
        .collect()
}

/// The azure_monitor receiver's datapoint attributes, with a split series' dimension values as
/// it names them (`datapointAttributes`).
pub fn datapoint_attributes(
    resource: &ResourceToRead,
    grain: &str,
    dimensions: &[(String, String)],
) -> Vec<OtlpAttribute> {
    let mut attributes = vec![
        string_attribute("azuremonitor.resource_id", &resource.arm_id),
        string_attribute("name", &resource.name),
        string_attribute("type", &resource.resource_type),
        string_attribute("resource_group", &resource.resource_group),
    ];
    if !resource.location.is_empty() {
        attributes.push(string_attribute("location", &resource.location));
    }
    if !grain.is_empty() {
        attributes.push(string_attribute("timegrain", grain));
    }
    for (name, value) in dimensions {
        attributes.push(string_attribute(
            &format!("{AZURE_DIMENSION_ATTRIBUTE_PREFIX}{name}"),
            value,
        ));
    }
    attributes
}

/// The OTel resource of a subscription's metrics (`resourceAttributes`).
pub fn resource_attributes(
    service_name: &str,
    connection_id: &str,
    subscription_id: &str,
    tenant_id: &str,
) -> Vec<OtlpAttribute> {
    let mut attributes = connection_resource_attributes(service_name, connection_id, "azure");
    attributes.push(string_attribute(
        "azuremonitor.subscription_id",
        subscription_id,
    ));
    if !tenant_id.is_empty() {
        attributes.push(string_attribute("azuremonitor.tenant_id", tenant_id));
    }
    attributes
}

/// The series of a resource, filed into its subscription's group: one metric per stored name.
pub fn file_series(
    groups: &mut Vec<(String, CloudMetricGroup)>,
    resource: &ResourceToRead,
    selected: &[SelectedMetric],
    series: &MetricSeries,
    grain: &str,
    make_resource_attributes: impl FnOnce() -> Vec<OtlpAttribute>,
) {
    let Some(metric) = selected
        .iter()
        .find(|metric| metric.name.eq_ignore_ascii_case(&series.metric_name))
    else {
        return;
    };
    let key = resource.subscription_id.to_lowercase();
    let at = match groups.iter().position(|(existing, _)| *existing == key) {
        Some(at) => at,
        None => {
            groups.push((
                key,
                CloudMetricGroup {
                    resource_attributes: make_resource_attributes(),
                    metrics: Vec::new(),
                },
            ));
            groups.len() - 1
        }
    };
    let Some((_, group)) = groups.get_mut(at) else {
        return;
    };
    let name = stored_metric_name(&metric.name, &metric.aggregation);
    let index = match group
        .metrics
        .iter()
        .position(|candidate| candidate.name == name)
    {
        Some(index) => index,
        None => {
            group.metrics.push(CloudMetric {
                name,
                unit: if metric.unit.is_empty() {
                    series.unit.clone()
                } else {
                    metric.unit.clone()
                },
                datapoint_sets: Vec::new(),
            });
            group.metrics.len() - 1
        }
    };
    if let Some(entry) = group.metrics.get_mut(index) {
        entry.datapoint_sets.push(CloudMetricDatapointSet {
            attributes: datapoint_attributes(resource, grain, &series.dimensions),
            points: series.points.clone(),
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metric(name: &str, aggregation: &str, supported: &[&str]) -> SelectedMetric {
        SelectedMetric {
            name: name.to_string(),
            aggregation: aggregation.to_string(),
            grain: "PT1M".to_string(),
            unit: "Count".to_string(),
            supported_aggregations: supported.iter().map(|s| (*s).to_string()).collect(),
        }
    }

    #[test]
    fn a_selection_takes_the_key_metrics_the_definitions_offer() {
        let vm = key_metrics("Microsoft.Compute/virtualMachines");
        assert!(vm.is_some(), "the catalog holds virtual machines");
        let Some(vm) = vm else {
            return;
        };
        let definitions = read_definitions(&json!({ "value": [
            { "name": { "value": "Percentage CPU" }, "unit": "Percent", "primaryAggregationType": "Average",
              "supportedAggregationTypes": ["None", "Average", "Minimum", "Maximum"],
              "metricAvailabilities": [{ "timeGrain": "PT5M" }, { "timeGrain": "PT1M" }] },
            { "name": { "value": "Network In Total" }, "unit": "Bytes", "primaryAggregationType": "Total",
              "metricAvailabilities": [{ "timeGrain": "PT1H" }] },
            { "name": { "value": "Not A Key Metric" }, "primaryAggregationType": "Average",
              "metricAvailabilities": [{ "timeGrain": "PT1M" }] },
            { "name": { "value": "Disk Read Bytes" }, "primaryAggregationType": "",
              "metricAvailabilities": [{ "timeGrain": "PT1M" }] }
        ]}));
        let selected = select_metrics(vm, &definitions);
        assert_eq!(
            selected,
            vec![
                SelectedMetric {
                    name: "Percentage CPU".to_string(),
                    aggregation: "Average".to_string(),
                    grain: "PT1M".to_string(),
                    unit: "Percent".to_string(),
                    supported_aggregations: vec![
                        "Average".to_string(),
                        "Minimum".to_string(),
                        "Maximum".to_string()
                    ],
                },
                SelectedMetric {
                    name: "Network In Total".to_string(),
                    aggregation: "Total".to_string(),
                    grain: "PT1H".to_string(),
                    unit: "Bytes".to_string(),
                    supported_aggregations: Vec::new(),
                },
            ]
        );
        // Kept and read back as the state keeps it.
        let now = Utc::now();
        let print = fingerprint(vm);
        let cached = to_cached_selection(&selected, &print, now);
        assert_eq!(
            read_cached_selection(Some(&cached), &print, now, false),
            Some(selected.clone())
        );
        assert_eq!(
            read_cached_selection(Some(&cached), "other", now, false),
            None
        );
        assert_eq!(
            read_cached_selection(
                Some(&cached),
                &print,
                now + chrono::Duration::days(2),
                false
            ),
            None
        );
        assert!(read_cached_selection(
            Some(&cached),
            &print,
            now + chrono::Duration::days(2),
            true
        )
        .is_some());
    }

    #[test]
    fn a_call_names_each_aggregation_once_and_failures_and_caps_are_read() {
        assert_eq!(
            call_aggregations(&[metric("A", "Average", &[]), metric("B", "average", &[])]),
            vec!["Average".to_string()]
        );
        let answer = json!({ "value": [
            { "name": { "value": "Requests" }, "errorCode": "Success", "timeseries": [{}, {}] },
            { "name": { "value": "Hits" }, "errorCode": "BadRequest", "errorMessage": "Sampling type is not found." },
            { "name": { "value": "Bytes" }, "timeseries": [{}] }
        ]});
        assert_eq!(
            read_metric_failures(&answer),
            vec![MetricFailure {
                metric_name: "Hits".to_string(),
                code: "BadRequest".to_string(),
                message: "Sampling type is not found.".to_string(),
            }]
        );
        assert_eq!(
            read_capped_metrics(&answer, 2),
            vec!["Requests".to_string()]
        );
    }

    #[test]
    fn grains_and_groups_follow_the_catalog() {
        assert_eq!(
            pick_grain(&["PT1H".to_string(), "pt5m".to_string()]),
            Some("PT5M".to_string())
        );
        assert_eq!(pick_grain(&["PT2M".to_string()]), None);
        let now = DateTime::parse_from_rfc3339("2026-12-18T10:07:30Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        let groups = read_groups(&Map::new(), now);
        let minute = groups.get("PT1M").and_then(|group| group.window);
        assert_eq!(
            minute.map(|window| window.end.to_rfc3339()),
            Some("2026-12-18T10:03:00+00:00".to_string())
        );
        let series = read_metric_series(
            &json!({ "value": [{ "name": { "value": "IncomingMessages" }, "unit": "Count", "timeseries": [
                { "metadatavalues": [{ "name": { "value": "EntityName" }, "value": "orders" }],
                  "data": [{ "timeStamp": "2026-12-18T10:00:00Z", "total": 4.0 }, { "timeStamp": "2026-12-18T10:01:00Z" }] }
            ]}]}),
            &HashMap::from([("incomingmessages".to_string(), "Total".to_string())]),
        );
        assert_eq!(series.len(), 1);
        assert_eq!(series[0].points.len(), 1);
        assert_eq!(
            series[0].dimensions,
            vec![("entityname".to_string(), "orders".to_string())]
        );
    }
}
