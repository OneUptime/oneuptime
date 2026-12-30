//! How a Google Cloud read reads an added metric split by one of its labels (Node's split reads
//! in `GcpCloudConnector` and `GcpMonitoring`, #9808, #10076, #10164, #10165, #14927).
//!
//! A split read adds the metric's other labels up - a rate by their sum, a level by their mean,
//! as Metrics Explorer does - keeping the label and the resource's own labels, so each series is
//! one value of one resource ([`SplitRead`]). Cloud Monitoring bills every time series a call
//! returns, and `timeSeries.list` has no top-N, so a split is read for the values it keeps:
//!
//! - learned first: each resource's busiest [`CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES`] values over
//!   the last hour, by a PromQL `topk` that returns - and bills - those alone
//!   ([`top_split_values_query`]). A metric PromQL cannot rank is learned from a
//!   `timeSeries.list` of the hour instead, and the refusal is remembered a day ([`Unranked`]);
//! - read ([`plan_split_reads`]): a resource that had the cap's values or more is read for its
//!   busiest alone, `metric.labels.<label>=one_of(...)`; one with fewer is read for every value,
//!   so a value it never had before is read at once, and when it has the cap's values too, that
//!   read learns its busiest ([`learn_from_read`]);
//! - learned again an hour later ([`is_learn_due`]), and a quarter of an hour later while
//!   nothing reported. A resource of a type's addition found since is learned alone at the next
//!   read ([`resources_unseen`], [`resources_to_learn`]).

use super::gcp_added::{plan_resource_batches, AddedAsk, LabelValues};
use super::gcp_read::TimeSeries;
use crate::cloud_connections::{CloudAddedMetric, CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES};
use crate::cloud_savings::cloud::CloudError;
use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};

/// How often a split's values are learned again (`GCP_SPLIT_LEARN_EVERY_MS`).
pub const GCP_SPLIT_LEARN_EVERY_MS: i64 = 60 * 60 * 1000;
/// While a learning found no value at all: learned again this soon
/// (`GCP_SPLIT_LEARN_EMPTY_EVERY_MS`).
pub const GCP_SPLIT_LEARN_EMPTY_EVERY_MS: i64 = 15 * 60 * 1000;
/// The hour a learning ranks the values over (`GCP_SPLIT_LEARN_LOOK_BACK_SECONDS`).
pub const GCP_SPLIT_LEARN_LOOK_BACK_SECONDS: i64 = 60 * 60;
/// The resources one learning keeps at most, the busiest first
/// (`GCP_SPLIT_MAX_LEARNED_RESOURCES`).
pub const GCP_SPLIT_MAX_LEARNED_RESOURCES: usize = 2000;
/// How long PromQL's refusal to rank a metric is remembered (`GCP_SPLIT_RANK_RETRY_MS`).
pub const GCP_SPLIT_RANK_RETRY_MS: i64 = 24 * 60 * 60 * 1000;

type Labels = BTreeMap<String, String>;

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn time_ms(text: &str) -> Option<i64> {
    ou_security::log_parsers::js::js_date_parse(text).map(|at| at.timestamp_millis())
}

/// A label set as one string, its labels in name order (`labelSetKey`).
fn label_set_key(labels: &Labels) -> String {
    serde_json::to_string(
        &labels
            .iter()
            .map(|(key, value)| [key.as_str(), value.as_str()])
            .collect::<Vec<_>>(),
    )
    .unwrap_or_default()
}

/// A read split by one of a metric's labels (`GcpSplitRead`): its other labels added up by
/// `reducer`, keeping the label and the monitored resource's own labels.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitRead {
    /// The label each series is one value of.
    pub label: String,
    /// How its other labels are added up (`REDUCE_SUM`, `REDUCE_MEAN`).
    pub reducer: String,
    /// The resource's labels each series keeps.
    pub resource_label_keys: Vec<String>,
}

/// A split read of an addition (`getGcpSplitRead`): a rate's other labels by their sum, a
/// level's by their mean.
pub fn split_read(added: &CloudAddedMetric) -> Option<SplitRead> {
    let label = added.split_by.clone().filter(|label| !label.is_empty())?;
    let keys = added
        .resource_label_keys
        .clone()
        .filter(|keys| !keys.is_empty())?;
    Some(SplitRead {
        label,
        reducer: if added.aggregation == "ALIGN_RATE" {
            "REDUCE_SUM".to_string()
        } else {
            "REDUCE_MEAN".to_string()
        },
        resource_label_keys: keys,
    })
}

/// The query parameters of a split read (`splitParameters`): the reducer, and each field it
/// keeps, the label first, then the resource's labels in name order.
pub fn split_parameters(split: &SplitRead) -> Vec<(&'static str, String)> {
    let mut keys = split.resource_label_keys.clone();
    keys.sort();
    std::iter::once(("aggregation.crossSeriesReducer", split.reducer.clone()))
        .chain(std::iter::once((
            "aggregation.groupByFields",
            format!("metric.label.{}", split.label),
        )))
        .chain(
            keys.into_iter()
                .map(|key| ("aggregation.groupByFields", format!("resource.label.{key}"))),
        )
        .collect()
}

/// A split read's series kept, at most [`CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES`] values of each
/// resource: the busiest, by the sum of their points (`capGcpSplitSeries`).
pub fn cap_split_series(series: Vec<TimeSeries>) -> Vec<TimeSeries> {
    let total = |entry: &TimeSeries| {
        entry
            .points
            .iter()
            .map(|point| point.value.abs())
            .sum::<f64>()
    };
    let mut by_resource: Vec<(String, Vec<TimeSeries>)> = Vec::new();
    for entry in series {
        let key = label_set_key(&entry.resource_labels);
        match by_resource
            .iter_mut()
            .find(|(existing, _)| *existing == key)
        {
            Some((_, list)) => list.push(entry),
            None => by_resource.push((key, vec![entry])),
        }
    }
    let mut kept = Vec::new();
    for (_, mut list) in by_resource {
        list.sort_by(|a, b| total(b).total_cmp(&total(a)));
        kept.extend(list.into_iter().take(CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES));
    }
    kept
}

/// What tells one split metric's refusal from another's (`getGcpSplitRankKey`).
pub fn rank_key(project_id: &str, metric_type: &str, aligner: &str, label: &str) -> String {
    let text = serde_json::to_string(&json!([
        project_id,
        metric_type.to_lowercase(),
        aligner,
        label
    ]))
    .unwrap_or_default();
    hex::encode(Sha256::digest(text.as_bytes()))
        .chars()
        .take(32)
        .collect()
}

/// A split metric PromQL could not rank, remembered (`GcpSplitUnranked`, #10164).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unranked {
    /// When PromQL last could not rank it.
    pub at: String,
    /// What the hour's list returned of each resource that reported it, on average.
    pub values_per_resource: Option<u64>,
    /// Its metric.
    pub metric_type: String,
    /// Its aligner.
    pub aligner: String,
    /// Its label.
    pub label: String,
    /// Its project.
    pub project_id: String,
}

impl Unranked {
    /// As the read state keeps it, read defensively.
    pub fn read(value: &Value) -> Option<Self> {
        let text = |key: &str| value.get(key).and_then(Value::as_str).map(str::to_string);
        Some(Self {
            at: text("at")?,
            values_per_resource: value.get("valuesPerResource").and_then(Value::as_u64),
            metric_type: text("metricType").unwrap_or_default(),
            aligner: text("aligner").unwrap_or_default(),
            label: text("label").unwrap_or_default(),
            project_id: text("projectId").unwrap_or_default(),
        })
    }

    /// As the read state keeps it.
    pub fn to_json(&self) -> Value {
        let mut kept = json!({
            "at": self.at,
            "metricType": self.metric_type,
            "aligner": self.aligner,
            "label": self.label,
            "projectId": self.project_id,
        });
        if let Some(count) = self.values_per_resource {
            kept["valuesPerResource"] = json!(count);
        }
        kept
    }
}

/// Whether a split metric's learning goes straight to the list now (`isGcpSplitRankSkipped`).
pub fn is_rank_skipped(unranked: Option<&Unranked>, now: DateTime<Utc>) -> bool {
    unranked
        .and_then(|unranked| time_ms(&unranked.at))
        .is_some_and(|at| {
            let age = now.timestamp_millis() - at;
            (0..GCP_SPLIT_RANK_RETRY_MS).contains(&age)
        })
}

/// Whether PromQL's failure says it cannot rank the metric - a query it refuses (400, 422, or an
/// answer whose status is "error") - rather than that it was down, busy or unreachable
/// (`isGcpPromQlRankRefusal`).
pub fn is_promql_rank_refusal(error: &CloudError) -> bool {
    match error.status {
        None => error.message.contains(" was refused: "),
        Some(status) => status == 400 || status == 422,
    }
}

/// One value of a split's label on one resource, as a learning ranks it (`GcpSplitValue`).
#[derive(Debug, Clone, PartialEq)]
pub struct SplitValue {
    /// The resource's labels.
    pub resource_labels: Labels,
    /// The value.
    pub value: String,
    /// How busy it was.
    pub score: f64,
}

/// What the hour's list of a split returned of each resource that reported it, on average,
/// rounded up (`getGcpSplitValuesPerResource`).
pub fn values_per_resource(values: &[SplitValue]) -> Option<u64> {
    let mut per_resource: HashMap<String, HashSet<&str>> = HashMap::new();
    for value in values {
        per_resource
            .entry(label_set_key(&value.resource_labels))
            .or_default()
            .insert(value.value.as_str());
    }
    if per_resource.is_empty() {
        return None;
    }
    let total: usize = per_resource.values().map(HashSet::len).sum();
    u64::try_from(total.div_ceil(per_resource.len())).ok()
}

/// A resource's labels, the ones a split keeps alone (`splitResourceOf`).
fn split_resource_of(labels: &Labels, keys: &[String]) -> Labels {
    keys.iter()
        .filter_map(|key| labels.get(key).map(|value| (key.clone(), value.clone())))
        .collect()
}

/// A split's learning (`GcpSplitLearned`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Learned {
    /// When they were learned.
    pub at: String,
    /// How: `promql` or `list`.
    pub via: String,
    /// The resources that had the cap's values or more, each with its busiest.
    pub capped: Vec<(Labels, Vec<String>)>,
    /// The others it saw, with fewer values: read for every value.
    pub others: Vec<Labels>,
    /// A type's resources the read it was learned in found by their key metrics, but it did
    /// not see.
    pub checked: Vec<Labels>,
    /// A type's resources a read found since, which the next read learns alone.
    pub pending: Vec<Labels>,
}

fn labels_of(value: &Value) -> Labels {
    value
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(key, value)| value.as_str().map(|text| (key.clone(), text.to_string())))
        .collect()
}

fn labels_json(labels: &Labels) -> Value {
    Value::Object(
        labels
            .iter()
            .map(|(key, value)| (key.clone(), json!(value)))
            .collect::<Map<String, Value>>(),
    )
}

impl Learned {
    /// As the read state keeps it, read defensively.
    pub fn read(value: &Value) -> Option<Self> {
        let at = value.get("at").and_then(Value::as_str)?.to_string();
        let list = |key: &str| -> Vec<Labels> {
            value
                .get(key)
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(labels_of)
                .collect()
        };
        Some(Self {
            at,
            via: value
                .get("via")
                .and_then(Value::as_str)
                .unwrap_or("promql")
                .to_string(),
            capped: value
                .get("capped")
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .map(|entry| {
                    (
                        labels_of(&entry["resource"]),
                        entry["values"]
                            .as_array()
                            .map(Vec::as_slice)
                            .unwrap_or_default()
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect(),
                    )
                })
                .collect(),
            others: list("others"),
            checked: list("checked"),
            pending: list("pending"),
        })
    }

    /// As the read state keeps it.
    pub fn to_json(&self) -> Value {
        let mut kept = json!({
            "at": self.at,
            "via": self.via,
            "capped": self.capped.iter().map(|(resource, values)| json!({
                "resource": labels_json(resource),
                "values": values,
            })).collect::<Vec<_>>(),
            "others": self.others.iter().map(labels_json).collect::<Vec<_>>(),
        });
        if !self.checked.is_empty() {
            kept["checked"] = Value::Array(self.checked.iter().map(labels_json).collect());
        }
        if !self.pending.is_empty() {
            kept["pending"] = Value::Array(self.pending.iter().map(labels_json).collect());
        }
        kept
    }
}

/// What tells one split call's learning from another's (`getGcpSplitLearnKey`): the project,
/// the metric and how it is read and split, and the resources the call is narrowed to.
pub fn learn_key(project_id: &str, ask: &AddedAsk) -> String {
    let split = ask.split.as_ref();
    let mut keys = split
        .map(|split| split.resource_label_keys.clone())
        .unwrap_or_default();
    keys.sort();
    let label_in = ask.resource_label_in.as_ref().map(|label_in| {
        let mut values = label_in.values.clone();
        values.sort();
        json!([label_in.label, values])
    });
    let text = serde_json::to_string(&json!([
        project_id,
        ask.resource_type,
        ask.metric.metric_type,
        ask.metric.aligner,
        split.map(|split| split.label.as_str()).unwrap_or(""),
        keys,
        label_set_key(&ask.resource_labels),
        label_in,
    ]))
    .unwrap_or_default();
    hex::encode(Sha256::digest(text.as_bytes()))
        .chars()
        .take(32)
        .collect()
}

/// Whether a split's values are to be learned now (`isGcpSplitLearnDue`): never learned,
/// learned an hour ago while some resource is read for its busiest alone, or a quarter of an
/// hour ago while nothing reported.
pub fn is_learn_due(learned: Option<&Learned>, now: DateTime<Utc>) -> bool {
    let Some(learned) = learned else {
        return true;
    };
    let Some(age) = time_ms(&learned.at).map(|at| now.timestamp_millis() - at) else {
        return true;
    };
    if age < 0 {
        return true;
    }
    if learned.capped.is_empty() {
        return learned.others.is_empty() && age >= GCP_SPLIT_LEARN_EMPTY_EVERY_MS;
    }
    age >= GCP_SPLIT_LEARN_EVERY_MS
}

/// One resource's values as a learning ranks them: its key, its labels, each value with its
/// score, the busiest first, and their total.
type RankedResource = (String, Labels, Vec<(String, f64)>, f64);

/// A learning's answer as the read keeps it (`toGcpSplitLearned`): each resource that had the
/// cap's values or more, with its busiest (the ones a filter can quote), and the others; each in
/// label order, the busiest resources first past [`GCP_SPLIT_MAX_LEARNED_RESOURCES`].
pub fn to_learned(values: &[SplitValue], label: &str, at: DateTime<Utc>, via: &str) -> Learned {
    let mut by_resource: BTreeMap<String, (Labels, Vec<(String, f64)>)> = BTreeMap::new();
    for entry in values {
        let found = by_resource
            .entry(label_set_key(&entry.resource_labels))
            .or_insert_with(|| (entry.resource_labels.clone(), Vec::new()));
        match found.1.iter_mut().find(|(value, _)| *value == entry.value) {
            Some((_, score)) => *score += entry.score.abs(),
            None => found.1.push((entry.value.clone(), entry.score.abs())),
        }
    }
    let mut resources: Vec<RankedResource> = by_resource
        .into_iter()
        .map(|(key, (resource, mut values))| {
            values.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let total = values.iter().map(|(_, score)| score).sum();
            (key, resource, values, total)
        })
        .collect();
    // Past the most kept, the busiest resources stay.
    resources.sort_by(|a, b| b.3.total_cmp(&a.3).then_with(|| a.0.cmp(&b.0)));
    resources.truncate(GCP_SPLIT_MAX_LEARNED_RESOURCES);
    resources.sort_by(|a, b| a.0.cmp(&b.0));
    let mut learned = Learned {
        at: iso(at),
        via: via.to_string(),
        ..Learned::default()
    };
    for (_, resource, values, _) in resources {
        if values.len() >= CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES {
            let busiest = values
                .into_iter()
                .map(|(value, _)| value)
                .filter(|value| super::gcp_added::is_filter_label(label, value))
                .take(CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES)
                .collect();
            learned.capped.push((resource, busiest));
        } else {
            learned.others.push(resource);
        }
    }
    learned
}

/// A split read's series, as values a learning ranks (`getGcpSplitValuesOfSeries`): each
/// series' sum, by its resource.
pub fn values_of_series(series: &[TimeSeries], split: &SplitRead) -> Vec<SplitValue> {
    series
        .iter()
        .filter_map(|entry| {
            let value = entry.metric_labels.get(&split.label)?;
            Some(SplitValue {
                resource_labels: split_resource_of(
                    &entry.resource_labels,
                    &split.resource_label_keys,
                ),
                value: value.clone(),
                score: entry.points.iter().map(|point| point.value.abs()).sum(),
            })
        })
        .collect()
}

/// The calls a split ask is read in, once its values are learned (`planGcpSplitReads`): with no
/// resource that had the cap's values, the ask as it is. Else each that had is read for its
/// busiest alone - the ones of the same values together, others joined while all of their values
/// stay within the cap - and the rest of the ask's resources read for every value, narrowed to
/// them.
pub fn plan_split_reads(ask: &AddedAsk, learned: &Learned) -> Vec<AddedAsk> {
    let Some(split) = ask.split.as_ref() else {
        return vec![ask.clone()];
    };
    if learned.capped.is_empty() {
        return vec![ask.clone()];
    }
    let in_ask = |resource: &Labels| match &ask.resources {
        None => true,
        Some(resources) => resources.iter().any(|labels| {
            let own = split_resource_of(labels, &split.resource_label_keys);
            own.iter()
                .all(|(key, value)| resource.get(key) == Some(value))
        }),
    };
    let capped: Vec<&(Labels, Vec<String>)> = learned
        .capped
        .iter()
        .filter(|(resource, values)| !values.is_empty() && in_ask(resource))
        .collect();
    let capped_keys: HashSet<String> = capped
        .iter()
        .map(|(resource, _)| label_set_key(resource))
        .collect();
    // Resources of the same values first, then joined while within the cap.
    let mut by_set: BTreeMap<String, (Vec<String>, Vec<Labels>)> = BTreeMap::new();
    for (resource, values) in &capped {
        let values: Vec<String> = values
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let key = serde_json::to_string(&values).unwrap_or_default();
        by_set
            .entry(key)
            .or_insert_with(|| (values, Vec::new()))
            .1
            .push(resource.clone());
    }
    let mut groups: Vec<(BTreeSet<String>, Vec<Labels>)> = Vec::new();
    for (_, (values, resources)) in by_set {
        let into = groups.iter_mut().find(|(group, _)| {
            group
                .iter()
                .chain(values.iter())
                .collect::<HashSet<_>>()
                .len()
                <= CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES
        });
        match into {
            Some((group, members)) => {
                group.extend(values);
                members.extend(resources);
            }
            None => groups.push((values.into_iter().collect(), resources)),
        }
    }
    let mut planned: Vec<AddedAsk> = Vec::new();
    let mut narrowed = |resources: &[Labels], values: Option<Vec<String>>| {
        for batch in plan_resource_batches(&ask.metric.metric_type, &ask.resource_type, resources) {
            planned.push(AddedAsk {
                metric: ask.metric.clone(),
                resource_type: ask.resource_type.clone(),
                resource_labels: batch.labels,
                resource_label_in: batch.label_in,
                resources: Some(batch.resources),
                split: Some(split.clone()),
                metric_label_in: values.clone().map(|values| LabelValues {
                    label: split.label.clone(),
                    values,
                }),
                split_learn_key: None,
            });
        }
    };
    for (values, resources) in &groups {
        narrowed(resources, Some(values.iter().cloned().collect()));
    }
    // The rest, every value: a batch's own resources, a type's the learning saw.
    let rest: Vec<Labels> = match &ask.resources {
        Some(resources) => resources
            .iter()
            .map(|labels| split_resource_of(labels, &split.resource_label_keys))
            .collect(),
        None => learned.others.clone(),
    }
    .into_iter()
    .filter(|resource| !resource.is_empty() && !capped_keys.contains(&label_set_key(resource)))
    .collect();
    if !rest.is_empty() {
        narrowed(&rest, None);
    }
    planned
}

/// What a split's call read for every value says of its resources' values
/// (`learnGcpSplitFromRead`): one that had the cap's values or more is read for its busiest from
/// the next read on; one it never saw is kept with the others. `None` when it changes nothing.
pub fn learn_from_read(
    learned: &Learned,
    series: &[TimeSeries],
    split: &SplitRead,
) -> Option<Learned> {
    let at = ou_security::log_parsers::js::js_date_parse(&learned.at).unwrap_or_default();
    let read = to_learned(
        &values_of_series(series, split),
        &split.label,
        at,
        &learned.via,
    );
    let capped_keys: HashSet<String> = learned
        .capped
        .iter()
        .map(|(resource, _)| label_set_key(resource))
        .collect();
    let other_keys: HashSet<String> = learned.others.iter().map(label_set_key).collect();
    let newly_capped: Vec<(Labels, Vec<String>)> = read
        .capped
        .into_iter()
        .filter(|(resource, _)| !capped_keys.contains(&label_set_key(resource)))
        .collect();
    let new_others: Vec<Labels> = read
        .others
        .into_iter()
        .filter(|resource| {
            let key = label_set_key(resource);
            !capped_keys.contains(&key) && !other_keys.contains(&key)
        })
        .collect();
    if newly_capped.is_empty() && new_others.is_empty() {
        return None;
    }
    let now_capped: HashSet<String> = newly_capped
        .iter()
        .map(|(resource, _)| label_set_key(resource))
        .collect();
    let mut capped = learned.capped.clone();
    capped.extend(newly_capped);
    capped.truncate(GCP_SPLIT_MAX_LEARNED_RESOURCES);
    let mut others: Vec<Labels> = learned
        .others
        .iter()
        .filter(|resource| !now_capped.contains(&label_set_key(resource)))
        .cloned()
        .collect();
    others.extend(new_others);
    others.truncate(GCP_SPLIT_MAX_LEARNED_RESOURCES);
    Some(Learned {
        capped,
        others,
        ..learned.clone()
    })
}

/// Each resource a read found by its key metrics, once, by the split's resource labels
/// (`getGcpSplitResourcesFound`).
fn resources_found(split: &SplitRead, found: &[Labels]) -> BTreeMap<String, Labels> {
    found
        .iter()
        .map(|labels| split_resource_of(labels, &split.resource_label_keys))
        .filter(|resource| resource.len() == split.resource_label_keys.len())
        .map(|resource| (label_set_key(&resource), resource))
        .collect()
}

/// The resources a learning saw (`getGcpSplitResourcesLearned`).
fn resources_learned(learned: &Learned) -> HashSet<String> {
    learned
        .capped
        .iter()
        .map(|(resource, _)| label_set_key(resource))
        .chain(learned.others.iter().map(label_set_key))
        .collect()
}

/// The resources of a type's split addition that the read it was learned in found by their key
/// metrics, but the learning did not see (`getGcpSplitResourcesChecked`).
pub fn resources_checked(learned: &Learned, split: &SplitRead, found: &[Labels]) -> Vec<Labels> {
    let known = resources_learned(learned);
    let room = GCP_SPLIT_MAX_LEARNED_RESOURCES
        .saturating_sub(learned.capped.len())
        .saturating_sub(learned.others.len());
    resources_found(split, found)
        .into_iter()
        .filter(|(key, _)| !known.contains(key))
        .take(room)
        .map(|(_, resource)| resource)
        .collect()
}

/// The resources of a type's split addition, read for some resources' busiest values, that the
/// read found by their key metrics and its learning does not know (`getGcpSplitResourcesUnseen`):
/// the next read learns them alone. None while every resource is read for every value.
pub fn resources_unseen(learned: &Learned, split: &SplitRead, found: &[Labels]) -> Vec<Labels> {
    let room = GCP_SPLIT_MAX_LEARNED_RESOURCES
        .saturating_sub(learned.capped.len())
        .saturating_sub(learned.others.len())
        .saturating_sub(learned.checked.len())
        .saturating_sub(learned.pending.len());
    if learned.capped.is_empty() || room == 0 {
        return Vec::new();
    }
    let mut known = resources_learned(learned);
    known.extend(
        learned
            .checked
            .iter()
            .chain(&learned.pending)
            .map(label_set_key),
    );
    resources_found(split, found)
        .into_iter()
        .filter(|(key, _)| !known.contains(key))
        .take(room)
        .map(|(_, resource)| resource)
        .collect()
}

/// The resources of a type's split a read learns alone while its whole is not due
/// (`getGcpSplitResourcesToLearn`): the ones a read found since it was learned, then the ones
/// its read found without the metric, each once.
pub fn resources_to_learn(learned: Option<&Learned>) -> Vec<Labels> {
    let Some(learned) = learned else {
        return Vec::new();
    };
    let mut seen: HashSet<String> = HashSet::new();
    learned
        .pending
        .iter()
        .chain(&learned.checked)
        .filter(|resource| seen.insert(label_set_key(resource)))
        .cloned()
        .collect()
}

/// A type's learning with what learning some of its new resources alone found
/// (`addGcpSplitResourcesLearned`): each that reported is the learning's own, each that did not
/// is kept with the ones found without the metric. The learning keeps its hour.
pub fn add_resources_learned(learned: &Learned, resources: &[Labels], added: &Learned) -> Learned {
    let known = resources_learned(learned);
    let mut capped = learned.capped.clone();
    capped.extend(
        added
            .capped
            .iter()
            .filter(|(resource, _)| !known.contains(&label_set_key(resource)))
            .cloned(),
    );
    capped.truncate(GCP_SPLIT_MAX_LEARNED_RESOURCES);
    let mut others = learned.others.clone();
    others.extend(
        added
            .others
            .iter()
            .filter(|resource| !known.contains(&label_set_key(resource)))
            .cloned(),
    );
    others.truncate(GCP_SPLIT_MAX_LEARNED_RESOURCES);
    let reported = resources_learned(added);
    let learned_now: HashSet<String> = resources.iter().map(label_set_key).collect();
    let mut checked: Vec<Labels> = Vec::new();
    let mut checked_keys: HashSet<String> = HashSet::new();
    for resource in learned.checked.iter().chain(resources) {
        let key = label_set_key(resource);
        if !known.contains(&key) && !reported.contains(&key) && checked_keys.insert(key) {
            checked.push(resource.clone());
        }
    }
    checked.truncate(
        GCP_SPLIT_MAX_LEARNED_RESOURCES
            .saturating_sub(capped.len())
            .saturating_sub(others.len()),
    );
    let pending = learned
        .pending
        .iter()
        .filter(|resource| !learned_now.contains(&label_set_key(resource)))
        .cloned()
        .collect();
    Learned {
        at: learned.at.clone(),
        via: learned.via.clone(),
        capped,
        others,
        checked,
        pending,
    }
}

/// A PromQL string literal, quoted as Go quotes one (`promQlString`).
fn promql_string(value: &str) -> String {
    format!("\"{}\"", value.replace('\\', "\\\\").replace('"', "\\\""))
}

/// An RE2 pattern that matches a value alone (`escapeRegExp`).
fn escape_regexp(value: &str) -> String {
    let mut escaped = String::new();
    for c in value.chars() {
        if ".*+?^${}()|[]\\".contains(c) {
            escaped.push('\\');
        }
        escaped.push(c);
    }
    escaped
}

/// The label a PromQL query names a metric label by: its key, or "metric_" and its key where the
/// monitored resource has a label of the same key (`getGcpPromQlMetricLabel`).
pub fn promql_metric_label(label: &str, resource_label_keys: &[String]) -> String {
    if resource_label_keys.iter().any(|key| key == label) {
        format!("metric_{label}")
    } else {
        label.to_string()
    }
}

/// The PromQL query of a split's busiest values of each resource (`buildTopSplitValuesQuery`).
pub fn top_split_values_query(
    project_id: &str,
    ask: &AddedAsk,
    split: &SplitRead,
    top: usize,
    look_back_seconds: i64,
) -> String {
    let mut matchers = vec![
        format!("__name__={}", promql_string(&ask.metric.metric_type)),
        format!("monitored_resource={}", promql_string(&ask.resource_type)),
        format!("project_id={}", promql_string(project_id)),
    ];
    for (name, value) in &ask.resource_labels {
        if name != "project_id" {
            matchers.push(format!("{name}={}", promql_string(value)));
        }
    }
    if let Some(label_in) = ask
        .resource_label_in
        .as_ref()
        .filter(|label_in| !label_in.values.is_empty())
    {
        matchers.push(format!(
            "{}=~{}",
            label_in.label,
            promql_string(
                &label_in
                    .values
                    .iter()
                    .map(|value| escape_regexp(value))
                    .collect::<Vec<_>>()
                    .join("|")
            )
        ));
    }
    let mut keys = split.resource_label_keys.clone();
    keys.sort();
    let label = promql_metric_label(&split.label, &keys);
    let per_series = if ask.metric.aligner == "ALIGN_RATE" {
        "rate"
    } else {
        "avg_over_time"
    };
    let across = if split.reducer == "REDUCE_SUM" {
        "sum"
    } else {
        "avg"
    };
    let mut by = keys.clone();
    by.push(label);
    format!(
        "topk by ({}) ({}, {across} by ({}) ({per_series}({{{}}}[{}s])))",
        keys.join(", "),
        top.max(1),
        by.join(", "),
        matchers.join(", "),
        look_back_seconds.max(60)
    )
}

/// A PromQL instant query's answer: its vector, each series' labels and value
/// (`readPromQlVector`). A query Prometheus refused ("status": "error") is an error.
pub fn read_promql_vector(response: &Value, step: &str) -> Result<Vec<(Labels, f64)>, CloudError> {
    if response.get("status").and_then(Value::as_str) != Some("success") {
        let reason = response
            .get("error")
            .and_then(Value::as_str)
            .filter(|reason| !reason.is_empty())
            .unwrap_or("no reason given");
        let mut error = CloudError::settings(format!(
            "Google Cloud Monitoring {step} was refused: {reason}"
        ));
        error.kind = crate::cloud_savings::cloud::FailureKind::Other;
        return Err(error);
    }
    Ok(response["data"]["result"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|entry| {
            let value = match &entry["value"][1] {
                Value::String(text) => text.parse::<f64>().unwrap_or(f64::NAN),
                Value::Number(number) => number.as_f64().unwrap_or(f64::NAN),
                _ => f64::NAN,
            };
            (labels_of(&entry["metric"]), value)
        })
        .collect())
}

/// The busiest values a PromQL answer names (`listTopSplitValues`): each value with the labels of
/// the resource it is of, and how busy it was.
pub fn top_values_of(vector: &[(Labels, f64)], split: &SplitRead) -> Vec<SplitValue> {
    let label = promql_metric_label(&split.label, &split.resource_label_keys);
    vector
        .iter()
        .filter_map(|(labels, value)| {
            let found = labels.get(&label)?;
            Some(SplitValue {
                resource_labels: split
                    .resource_label_keys
                    .iter()
                    .filter_map(|key| labels.get(key).map(|value| (key.clone(), value.clone())))
                    .collect(),
                value: found.clone(),
                score: if value.is_finite() { value.abs() } else { 0.0 },
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::gcp_catalog::GcpReadMetric;
    use super::super::payload::CloudMetricPoint;
    use super::*;
    use crate::cloud_savings::cloud::FailureKind;

    fn labels(pairs: &[(&str, &str)]) -> Labels {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    #[test]
    fn gcp_split_learning_planning_merging_unseen_and_promql_cover_full_lifecycle() {
        let now = DateTime::parse_from_rfc3339("2026-11-16T12:00:00Z")
            .ok()
            .map(|d| d.with_timezone(&Utc))
            .unwrap_or_default();

        let added = CloudAddedMetric {
            key: "k1".to_string(),
            provider: "gcp".to_string(),
            scope: "type".to_string(),
            resource_type: "cloud_run_revision".to_string(),
            cloud_resource_id: None,
            azure_resource_id: None,
            account_id: Some("proj-1".to_string()),
            region: None,
            dimensions: None,
            resource_labels: None,
            namespace: None,
            name: "run.googleapis.com/request_count".to_string(),
            aggregation: "ALIGN_RATE".to_string(),
            grain: None,
            unit: "1".to_string(),
            split_by: Some("response_code_class".to_string()),
            resource_label_keys: Some(vec!["service_name".to_string(), "location".to_string()]),
            added_at: iso(now),
            added_by_user_id: None,
        };
        let split = split_read(&added);
        assert!(split.is_some());
        let split = split.unwrap_or(SplitRead {
            label: "response_code_class".to_string(),
            reducer: "REDUCE_SUM".to_string(),
            resource_label_keys: vec!["service_name".to_string(), "location".to_string()],
        });
        assert_eq!(split.reducer, "REDUCE_SUM");
        let params = split_parameters(&split);
        assert!(params
            .iter()
            .any(|(k, v)| *k == "aggregation.crossSeriesReducer" && v == "REDUCE_SUM"));
        assert!(params
            .iter()
            .any(|(k, v)| *k == "aggregation.groupByFields"
                && v == "metric.label.response_code_class"));

        // Unranked + PromQL rank refusal checks
        let rk = rank_key(
            "proj-1",
            "run.googleapis.com/request_count",
            "ALIGN_RATE",
            "response_code_class",
        );
        assert_eq!(rk.len(), 32);
        let unranked = Unranked {
            at: iso(now - chrono::Duration::hours(2)),
            values_per_resource: Some(15),
            metric_type: "run.googleapis.com/request_count".to_string(),
            aligner: "ALIGN_RATE".to_string(),
            label: "response_code_class".to_string(),
            project_id: "proj-1".to_string(),
        };
        assert_eq!(Unranked::read(&unranked.to_json()), Some(unranked.clone()));
        assert!(is_rank_skipped(Some(&unranked), now));
        assert!(!is_rank_skipped(
            Some(&unranked),
            now + chrono::Duration::days(2)
        ));
        assert!(is_promql_rank_refusal(&CloudError::from_status(
            "bad",
            400,
            String::new()
        )));
        assert!(is_promql_rank_refusal(&CloudError::from_status(
            "bad",
            422,
            String::new()
        )));
        assert!(!is_promql_rank_refusal(&CloudError::from_status(
            "busy",
            503,
            String::new()
        )));

        // Construct enough split values for res_a to exceed CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES (capped)
        // and res_b to remain uncapped (others)
        let res_a = labels(&[("service_name", "api"), ("location", "us-central1")]);
        let res_b = labels(&[("service_name", "worker"), ("location", "us-central1")]);
        let res_c = labels(&[("service_name", "cron"), ("location", "us-central1")]);
        let mut split_vals = Vec::new();
        for i in 0..(CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES + 3) {
            split_vals.push(SplitValue {
                resource_labels: res_a.clone(),
                value: format!("code_{i:02}"),
                score: (100 - i) as f64,
            });
        }
        split_vals.push(SplitValue {
            resource_labels: res_b.clone(),
            value: "2xx".to_string(),
            score: 50.0,
        });
        assert!(values_per_resource(&split_vals).is_some());
        assert_eq!(values_per_resource(&[]), None);

        let learned = to_learned(&split_vals, &split.label, now, "promql");
        assert_eq!(learned.capped.len(), 1);
        assert_eq!(learned.others.len(), 1);

        // JSON round-trip of Learned + due checks
        let learned_json = learned.to_json();
        let reread = Learned::read(&learned_json);
        assert!(reread.is_some());
        assert!(!is_learn_due(
            Some(&learned),
            now + chrono::Duration::minutes(10)
        ));
        assert!(is_learn_due(
            Some(&learned),
            now + chrono::Duration::hours(2)
        ));

        // Plan split reads splits capped resources (with metric_label_in) from uncapped rest
        let ask = AddedAsk {
            metric: GcpReadMetric {
                metric_type: "run.googleapis.com/request_count".to_string(),
                aligner: "ALIGN_RATE".to_string(),
                unit: "1".to_string(),
                group: "traffic".to_string(),
                read_as: None,
                metric_labels: BTreeMap::new(),
                reported_by: None,
                stored_name: "run.googleapis.com/request_count".to_string(),
                resource_types: vec!["cloud_run_revision".to_string()],
                is_retired: false,
            },
            resource_type: "cloud_run_revision".to_string(),
            resource_labels: labels(&[("location", "us-central1")]),
            resource_label_in: Some(LabelValues {
                label: "service_name".to_string(),
                values: vec!["api".to_string(), "worker".to_string()],
            }),
            resources: Some(vec![res_a.clone(), res_b.clone()]),
            split: Some(split.clone()),
            metric_label_in: None,
            split_learn_key: Some("sk-1".to_string()),
        };
        let planned = plan_split_reads(&ask, &learned);
        assert!(planned.len() >= 2);
        assert!(planned.iter().any(|p| p.metric_label_in.is_some()));
        assert!(planned.iter().any(|p| p.metric_label_in.is_none()));

        // cap_split_series + values_of_series + learn_from_read
        let mut series_list = Vec::new();
        for i in 0..(CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES + 2) {
            series_list.push(TimeSeries {
                metric_type: "run.googleapis.com/request_count".to_string(),
                resource_type: "cloud_run_revision".to_string(),
                resource_labels: res_c.clone(),
                metric_labels: labels(&[("response_code_class", &format!("v{i}"))]),
                metadata_name: "cron".to_string(),
                points: vec![CloudMetricPoint {
                    time_ms: now.timestamp_millis(),
                    value: (i + 1) as f64,
                }],
            });
        }
        assert_eq!(
            cap_split_series(series_list.clone()).len(),
            CLOUD_ADDED_METRIC_MAX_SPLIT_VALUES
        );
        let updated = learn_from_read(&learned, &series_list, &split);
        assert!(updated.is_some());
        let updated = updated.unwrap_or_default();
        assert_eq!(updated.capped.len(), 2);

        // resources_checked, resources_unseen, resources_to_learn, add_resources_learned
        let res_d = labels(&[("service_name", "billing"), ("location", "us-central1")]);
        let checked = resources_checked(&learned, &split, &[res_a.clone(), res_c.clone()]);
        assert_eq!(checked, vec![res_c.clone()]);
        let unseen = resources_unseen(&learned, &split, &[res_a.clone(), res_d.clone()]);
        assert_eq!(unseen, vec![res_d.clone()]);
        let mut with_pending = learned.clone();
        with_pending.pending.push(res_d.clone());
        assert_eq!(resources_to_learn(Some(&with_pending)), vec![res_d.clone()]);
        assert!(resources_to_learn(None).is_empty());
        let added_empty = to_learned(&[], &split.label, now, "promql");
        let merged =
            add_resources_learned(&with_pending, std::slice::from_ref(&res_d), &added_empty);
        assert!(merged.pending.is_empty());
        assert_eq!(merged.checked, vec![res_d]);

        // PromQL query building & vector parsing
        let q = top_split_values_query("proj-1", &ask, &split, 10, 3600);
        assert!(q.contains("topk by (location, service_name) (10, sum by"));
        assert!(q.contains("service_name=~\"api|worker\""));
        assert_eq!(
            promql_metric_label("location", &["location".to_string()]),
            "metric_location"
        );
        let ok_resp = json!({
            "status": "success",
            "data": {
                "result": [{
                    "metric": {"service_name": "api", "location": "us-central1", "response_code_class": "2xx"},
                    "value": [1700000000, "42.5"]
                }]
            }
        });
        let vec = read_promql_vector(&ok_resp, "rank")
            .ok()
            .unwrap_or_default();
        assert_eq!(vec.len(), 1);
        let top_vals = top_values_of(&vec, &split);
        assert_eq!(top_vals.len(), 1);
        assert_eq!(top_vals[0].value, "2xx");

        let err_resp = json!({"status": "error", "error": "invalid query"});
        let err = read_promql_vector(&err_resp, "rank");
        assert!(err.is_err());
        if let Err(e) = err {
            assert_eq!(e.kind, FailureKind::Other);
            assert!(is_promql_rank_refusal(&e));
        }
    }
}
