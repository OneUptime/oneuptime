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
use crate::cloud_connections::{
    get_cloud_added_metrics_of_type, CloudAddedMetric, CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES,
};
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
    /// A metric a person added to the reads (`CloudAddedMetrics`), after the key metrics: read
    /// in their calls while a call has room, and one kept at five minutes in the five-minute
    /// call, every 15 minutes.
    pub is_added: bool,
    /// An addition read split by one of its dimensions (#9808): in a call of its own, whose
    /// filter splits it alone, the busiest [`CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES`] values of it.
    pub split_by: Option<String>,
}

/// The additions read for every resource of a type, Azure's (`getAzureTypeAdditions`).
pub fn type_additions(added: &[CloudAddedMetric], resource_type: &str) -> Vec<CloudAddedMetric> {
    get_cloud_added_metrics_of_type(added, resource_type)
        .into_iter()
        .filter(|metric| metric.provider == "azure")
        .collect()
}

/// The additions of a resource that are its own, by its ARM id (`getAzureResourceAdditions`).
pub fn resource_additions(
    added: &[CloudAddedMetric],
    arm_id: &str,
    resource_type: &str,
) -> Vec<CloudAddedMetric> {
    added
        .iter()
        .filter(|metric| {
            metric.provider == "azure"
                && metric.scope == "resource"
                && metric.resource_type.eq_ignore_ascii_case(resource_type)
                && metric
                    .azure_resource_id
                    .as_deref()
                    .unwrap_or("")
                    .eq_ignore_ascii_case(arm_id)
        })
        .cloned()
        .collect()
}

/// The metrics added to a resource: its type's, then its own (`getAzureAdditionsOfResource`).
pub fn additions_of_resource(
    added: &[CloudAddedMetric],
    arm_id: &str,
    resource_type: &str,
) -> Vec<CloudAddedMetric> {
    let mut of_resource = type_additions(added, resource_type);
    of_resource.extend(resource_additions(added, arm_id, resource_type));
    of_resource
}

/// The added metrics of a selection, in the order they were added, each once and none that is
/// a key metric of the type: it is read as one (`getAzureAddedNames`). Lowercased.
fn added_names(key_metrics: &AzureTypeKeyMetrics, added: &[CloudAddedMetric]) -> Vec<String> {
    let key_names: HashSet<String> = read_metric_names(key_metrics)
        .into_iter()
        .map(str::to_lowercase)
        .collect();
    let mut names: Vec<String> = Vec::new();
    for metric in added {
        let name = metric.name.to_lowercase();
        if !key_names.contains(&name) && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// A selection with each addition's split as it is added now (#9808): a selection is kept a
/// day, an addition's split is read from the additions (`applyAzureSplits`).
pub fn apply_splits(
    selected: Vec<SelectedMetric>,
    added: &[CloudAddedMetric],
) -> Vec<SelectedMetric> {
    selected
        .into_iter()
        .map(|metric| {
            if !metric.is_added {
                return metric;
            }
            let split_by = added
                .iter()
                .find(|addition| addition.name.eq_ignore_ascii_case(&metric.name))
                .and_then(|addition| addition.split_by.clone())
                .filter(|split| !split.is_empty());
            SelectedMetric { split_by, ..metric }
        })
        .collect()
}

/// The aggregation a split read picks its busiest values by, as Azure Monitor's orderby names
/// it (`getAzureSplitOrder`): "sum desc" for a total.
pub fn split_order(aggregation: &str) -> String {
    let name = aggregation.trim().to_lowercase();
    let name = match name.as_str() {
        "total" => "sum",
        "" => "average",
        other => other,
    };
    format!("{name} desc")
}

/// A resource's own additions as it is read with them, after `selection`: each with the
/// aggregation and grain its definition gave when it was added, and none `selection` reads
/// already (`withAzureResourceAdditions`).
pub fn with_resource_additions(
    selection: Vec<SelectedMetric>,
    added: &[CloudAddedMetric],
) -> Vec<SelectedMetric> {
    let mut names: HashSet<String> = selection
        .iter()
        .map(|metric| metric.name.to_lowercase())
        .collect();
    let mut merged = selection;
    for metric in added {
        let grain = metric
            .grain
            .as_deref()
            .and_then(|grain| pick_grain(&[grain.to_string()]));
        let Some(grain) = grain else {
            continue;
        };
        if !names.insert(metric.name.to_lowercase()) {
            continue;
        }
        merged.push(SelectedMetric {
            name: metric.name.clone(),
            aggregation: metric.aggregation.clone(),
            grain,
            unit: metric.unit.clone(),
            supported_aggregations: Vec::new(),
            is_added: true,
            split_by: None,
        });
    }
    merged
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
/// order, at most [`max_metrics_per_resource`]; then the metrics added to it (`added`) its
/// definitions list, each with the aggregation it was added with when its definition still
/// offers it, else its primary one (`selectAzureMetrics`).
pub fn select_metrics(
    key_metrics: &AzureTypeKeyMetrics,
    definitions: &[MetricDefinition],
    added: &[CloudAddedMetric],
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
            is_added: false,
            split_by: None,
        });
        if selected.len() >= max_metrics_per_resource() {
            break;
        }
    }
    for name in added_names(key_metrics, added) {
        let Some(definition) = by_name.get(&name) else {
            continue;
        };
        let Some(grain) = pick_grain(&definition.time_grains) else {
            continue;
        };
        if definition.primary_aggregation.is_empty() {
            continue;
        }
        let wanted = added
            .iter()
            .find(|metric| metric.name.to_lowercase() == name)
            .map(|metric| metric.aggregation.as_str())
            .filter(|wanted| !wanted.is_empty());
        let supported = &definition.supported_aggregations;
        let aggregation = match wanted {
            Some(wanted)
                if supported.is_empty()
                    || supported
                        .iter()
                        .any(|aggregation| aggregation.eq_ignore_ascii_case(wanted)) =>
            {
                wanted.to_string()
            }
            _ => definition.primary_aggregation.clone(),
        };
        selected.push(SelectedMetric {
            name: definition.name.clone(),
            aggregation,
            grain,
            unit: definition.unit.clone(),
            supported_aggregations: definition.supported_aggregations.clone(),
            is_added: true,
            split_by: None,
        });
    }
    selected
}

/// The selections of several resources of a type together, each metric once - the first
/// resource to publish it keeps its aggregation and grain - in the catalog's order, at most
/// [`max_metrics_per_resource`]; then the metrics added to the type (`added`), in the order
/// they were added (`mergeAzureSelections`).
pub fn merge_selections(
    key_metrics: &AzureTypeKeyMetrics,
    selections: &[Vec<SelectedMetric>],
    added: &[CloudAddedMetric],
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
    for name in added_names(key_metrics, added) {
        if let Some(metric) = by_name.get(&name) {
            merged.push(SelectedMetric {
                is_added: true,
                ..(*metric).clone()
            });
        }
    }
    merged
}

/// How many metrics a type's selection holds once every one its key metrics and additions name
/// is found: the other samples would add nothing.
pub fn selection_size(key_metrics: &AzureTypeKeyMetrics, added: &[CloudAddedMetric]) -> usize {
    read_metric_names(key_metrics)
        .len()
        .min(max_metrics_per_resource())
        + added_names(key_metrics, added).len()
}

/// A short fingerprint of a type's key metrics, and of the metrics added to it: a selection made
/// for another list of them is read again, so a release that adds metrics - or a person who
/// adds one - reads them from the next read, not a day later (`getAzureKeyMetricsFingerprint`,
/// Node's djb2 to the bit).
pub fn fingerprint(key_metrics: &AzureTypeKeyMetrics, added: &[CloudAddedMetric]) -> String {
    let text = std::iter::once(format!("v{AZURE_SELECTION_VERSION}"))
        .chain(
            read_metric_names(key_metrics)
                .into_iter()
                .map(str::to_string),
        )
        .chain(added.iter().map(|metric| format!("+{}", metric.name)))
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
                is_added: metric.get("added") == Some(&Value::Bool(true)),
                split_by: None,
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
                if metric.is_added {
                    kept["added"] = json!(true);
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

/// The read group a selected metric of the type is read in (`getAzureReadGroupKey`): the
/// five-minute call's for a metric marked as read at five minutes that its definition offers at
/// five minutes at its finest - and for an added one kept at five minutes, which a call of its
/// own every read would cost a call a resource each read - else its grain's.
pub fn read_group_key(resource_type: &str, metric: &SelectedMetric) -> String {
    if metric.grain.eq_ignore_ascii_case(AZURE_FIVE_MINUTE_GRAIN)
        && (metric.is_added || is_five_minute_key_metric(resource_type, &metric.name))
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
        let order_by = metric
            .split_by
            .as_ref()
            .map(|_| split_order(&metric.aggregation));
        // A key metric split alone; never an addition, which has its own.
        let key_split = if metric.is_added {
            None
        } else {
            key_metric_split(&resource.resource_type, &metric.name)
        };
        let call_key = format!(
            "{key}\n{}\n{}",
            metric.split_by.as_deref().or(key_split).unwrap_or(""),
            order_by.as_deref().unwrap_or("")
        );
        match calls.iter_mut().find(|(existing, _)| *existing == call_key) {
            Some((_, call)) => call.metrics.push(metric.clone()),
            None => {
                // The split rides on the resource's own call, never a call per queue: an
                // addition's by its own dimension, a namespace's by its entities. A key metric's
                // split alone is a call of its own, whose resources share batches.
                let (split_by, top, batches_split) =
                    match (&metric.split_by, key_split, &type_split) {
                        (Some(split), _, _) => (
                            Some(split.clone()),
                            Some(CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES),
                            false,
                        ),
                        (None, Some(split), _) => {
                            (Some(split.to_string()), Some(key_metric_split_top()), true)
                        }
                        (None, None, Some(split)) => (
                            Some(split.clone()),
                            Some(max_split_series_per_metric()),
                            false,
                        ),
                        (None, None, None) => (None, None, false),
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
                        order_by,
                        batches_split,
                        // An added metric's split stops at its cap by design, and a key metric's
                        // values are a few categories; a namespace's says so.
                        reports_capped: metric.split_by.is_none() && key_split.is_none(),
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
            ..SelectedMetric::default()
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
        let selected = select_metrics(vm, &definitions, &[]);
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
                    ..SelectedMetric::default()
                },
                SelectedMetric {
                    name: "Network In Total".to_string(),
                    aggregation: "Total".to_string(),
                    grain: "PT1H".to_string(),
                    unit: "Bytes".to_string(),
                    supported_aggregations: Vec::new(),
                    ..SelectedMetric::default()
                },
            ]
        );
        // Kept and read back as the state keeps it.
        let now = Utc::now();
        let print = fingerprint(vm, &[]);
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

    fn addition(
        name: &str,
        scope: &str,
        overrides: impl FnOnce(&mut CloudAddedMetric),
    ) -> CloudAddedMetric {
        let mut metric = CloudAddedMetric {
            key: String::new(),
            provider: "azure".to_string(),
            scope: scope.to_string(),
            resource_type: "Microsoft.Compute/virtualMachines".to_string(),
            cloud_resource_id: (scope == "resource").then(|| "c1".to_string()),
            azure_resource_id: (scope == "resource").then(|| "/subscriptions/s/resourceGroups/g/providers/Microsoft.Compute/virtualMachines/a".to_string()),
            account_id: None,
            region: None,
            dimensions: None,
            resource_labels: None,
            namespace: None,
            name: name.to_string(),
            aggregation: "Average".to_string(),
            grain: Some("PT1M".to_string()),
            unit: "BytesPerSecond".to_string(),
            split_by: None,
            resource_label_keys: None,
            added_at: "2026-12-18T10:00:00.000Z".to_string(),
            added_by_user_id: None,
        };
        overrides(&mut metric);
        metric
    }

    #[test]
    fn an_addition_is_read_after_the_key_metrics_with_the_aggregation_it_was_added_with() {
        let Some(vm) = key_metrics("Microsoft.Compute/virtualMachines") else {
            return;
        };
        let definitions = read_definitions(&json!({ "value": [
            { "name": { "value": "Data Disk Read Bytes/sec" }, "unit": "BytesPerSecond", "primaryAggregationType": "Average",
              "supportedAggregationTypes": ["Average", "Maximum"], "metricAvailabilities": [{ "timeGrain": "PT1M" }] },
            { "name": { "value": "Queue Depth" }, "unit": "Count", "primaryAggregationType": "Average",
              "supportedAggregationTypes": ["Average"], "metricAvailabilities": [{ "timeGrain": "PT1M" }] },
            { "name": { "value": "Percentage CPU" }, "unit": "Percent", "primaryAggregationType": "Average",
              "metricAvailabilities": [{ "timeGrain": "PT1M" }] }
        ]}));
        let added = vec![
            addition("Data Disk Read Bytes/sec", "type", |metric| {
                metric.aggregation = "Maximum".to_string()
            }),
            addition("Queue Depth", "type", |metric| {
                metric.aggregation = "Total".to_string()
            }),
            // A key metric added is read as one.
            addition("percentage cpu", "type", |_| {}),
            addition("Not Published", "type", |_| {}),
        ];
        let selected = select_metrics(vm, &definitions, &added);
        let summary: Vec<(String, String, bool)> = selected
            .iter()
            .map(|metric| {
                (
                    metric.name.clone(),
                    metric.aggregation.clone(),
                    metric.is_added,
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                ("Percentage CPU".to_string(), "Average".to_string(), false),
                (
                    "Data Disk Read Bytes/sec".to_string(),
                    "Maximum".to_string(),
                    true
                ),
                ("Queue Depth".to_string(), "Average".to_string(), true),
            ]
        );
        // Merged, the additions follow the key metrics; kept, they stay additions.
        let merged = merge_selections(vm, std::slice::from_ref(&selected), &added);
        assert_eq!(merged, selected);
        assert_eq!(
            selection_size(vm, &added),
            read_metric_names(vm).len().min(max_metrics_per_resource()) + 3
        );
        let now = Utc::now();
        let print = fingerprint(vm, &added);
        assert_ne!(
            print,
            fingerprint(vm, &[]),
            "an addition reads the definitions again"
        );
        let cached = to_cached_selection(&selected, &print, now);
        assert_eq!(
            read_cached_selection(Some(&cached), &print, now, false),
            Some(selected)
        );
    }

    #[test]
    fn a_resources_own_additions_follow_its_selection_at_a_grain_a_call_can_ask() {
        let selection = vec![metric("Percentage CPU", "Average", &[])];
        let merged = with_resource_additions(
            selection.clone(),
            &[
                addition("percentage cpu", "resource", |_| {}),
                addition("Data Disk Read Bytes/sec", "resource", |_| {}),
                addition("Data Disk Read Bytes/sec", "resource", |metric| {
                    metric.aggregation = "Maximum".to_string()
                }),
                addition("No Grain", "resource", |metric| {
                    metric.grain = Some("P7D".to_string())
                }),
            ],
        );
        assert_eq!(merged.len(), 2);
        assert_eq!(merged[1].name, "Data Disk Read Bytes/sec");
        assert_eq!(merged[1].aggregation, "Average");
        assert!(merged[1].is_added);
        // Its split is the one it has now.
        let split = apply_splits(
            merged,
            &[addition("data disk read bytes/sec", "type", |metric| {
                metric.split_by = Some("LUN".to_string())
            })],
        );
        assert_eq!(split[1].split_by.as_deref(), Some("LUN"));
        assert_eq!(split[0].split_by, None);
        assert_eq!(split_order("Total"), "sum desc");
        assert_eq!(split_order("Maximum"), "maximum desc");
        assert_eq!(split_order(""), "average desc");
        // Of a resource: the type's, then its own, by its ARM id.
        let own = addition("Own", "resource", |_| {});
        let other = addition("Other", "resource", |metric| {
            metric.azure_resource_id = Some("/subscriptions/s/x".to_string())
        });
        let of = additions_of_resource(
            &[own.clone(), other, addition("Typed", "type", |_| {})],
            "/SUBSCRIPTIONS/s/resourceGroups/g/providers/Microsoft.Compute/virtualMachines/a",
            "microsoft.compute/virtualmachines",
        );
        assert_eq!(
            of.iter()
                .map(|metric| metric.name.as_str())
                .collect::<Vec<_>>(),
            vec!["Typed", "Own"]
        );
    }

    #[test]
    fn a_split_addition_is_a_call_of_its_own_and_one_kept_at_five_minutes_rides_the_five_minute_call(
    ) {
        let resource = ResourceToRead {
            arm_id:
                "/subscriptions/s/resourceGroups/g/providers/Microsoft.Compute/virtualMachines/a"
                    .to_string(),
            name: "a".to_string(),
            resource_type: "Microsoft.Compute/virtualMachines".to_string(),
            location: "westeurope".to_string(),
            subscription_id: "s".to_string(),
            ..ResourceToRead::default()
        };
        let now = DateTime::parse_from_rfc3339("2026-12-18T10:07:30Z")
            .map(|at| at.with_timezone(&Utc))
            .unwrap_or_default();
        let groups = read_groups(&Map::new(), now);
        let mut split = metric("Data Disk Read Bytes/sec", "Total", &[]);
        split.is_added = true;
        split.split_by = Some("LUN".to_string());
        let mut five = metric("Five Minute Only", "Average", &[]);
        five.is_added = true;
        five.grain = "PT5M".to_string();
        let request = build_request(
            &resource,
            &[metric("Percentage CPU", "Average", &[]), split, five],
            &groups,
            None,
            now,
        );
        // A call group's read group, split, top, order and whether it reports a cap.
        type Shape = (String, Option<String>, Option<usize>, Option<String>, bool);
        let calls: Vec<Shape> = request
            .groups
            .iter()
            .map(|group| {
                (
                    group.group_key.clone(),
                    group.split_by.clone(),
                    group.top,
                    group.order_by.clone(),
                    group.reports_capped,
                )
            })
            .collect();
        assert_eq!(
            calls,
            vec![
                ("PT1M".to_string(), None, None, None, true),
                (
                    "PT1M".to_string(),
                    Some("LUN".to_string()),
                    Some(CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES),
                    Some("sum desc".to_string()),
                    false
                ),
                (five_minute_cursor(), None, None, None, true),
            ]
        );
    }
}
