//! The metrics people add to a Google Cloud read (Node's `CloudAddedMetrics` in
//! `GcpCloudConnector`, #9563, #9810, #14927).
//!
//! A type's addition is asked of every project that reported a resource of the type lately, in
//! one call narrowed to the type's series (`resource.type`). The resources' own of one metric
//! type are asked together, in as few calls as their labels allow ([`plan_resource_batches`]):
//! each call narrowed to its resources' own series, so Cloud Monitoring, which bills a call by
//! the series it returns, bills what one call per resource would, and the project's per-minute
//! read quota is spent once per batch, not once per resource. Not at all where a type's
//! addition of the same reads them already. A metric that is a key metric of the type is read
//! as one already, and is not asked again.
//!
//! A split addition (#9808) is read only once its busiest values are learned (#10076):
//! [`super::gcp_split`].

use super::gcp_catalog::{self, GcpReadMetric};
use super::gcp_read::TimeSeries;
use super::gcp_split::{split_read, SplitRead};
use crate::cloud_connections::CloudAddedMetric;
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// Values one `one_of()` takes at most (`GCP_MAX_ONE_OF_VALUES`).
pub const GCP_MAX_ONE_OF_VALUES: usize = 100;
/// The longest filter a call sends, as its URL writes it (`GCP_MAX_FILTER_URL_LENGTH`).
pub const GCP_MAX_FILTER_URL_LENGTH: usize = 6000;

/// A label's values a call is narrowed to: `resource.labels.<label>=one_of(...)`
/// (`GcpLabelValues`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelValues {
    /// The label.
    pub label: String,
    /// Its values.
    pub values: Vec<String>,
}

/// An added metric asked of one project (`GcpAddedMetricAsk`): as a key metric is, by its
/// metric type and aligner, and only of the resources of its type - for resources' own
/// additions, of the resources of one batch: the labels they share, the one label whose values
/// tell them apart, and each one's own labels, the only series the call's answer keeps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddedAsk {
    /// The metric, as a key metric is asked.
    pub metric: GcpReadMetric,
    /// Its resources' type.
    pub resource_type: String,
    /// The labels the batch's resources share.
    pub resource_labels: BTreeMap<String, String>,
    /// The one label whose values tell them apart.
    pub resource_label_in: Option<LabelValues>,
    /// Each resource's own labels; none for a type's addition.
    pub resources: Option<Vec<BTreeMap<String, String>>>,
    /// Split by one of its labels (#9808): its other labels added up.
    pub split: Option<SplitRead>,
    /// A split's: the values of its label the call is narrowed to, the busiest of its
    /// resources. None for a call that reads every value.
    pub metric_label_in: Option<LabelValues>,
    /// A split's: the learning its values came from.
    pub split_learn_key: Option<String>,
}

/// One call's share of the resources of a project a metric is added for (`GcpResourceBatch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResourceBatch {
    /// The labels they all have the same value of, asked as equal.
    pub labels: BTreeMap<String, String>,
    /// The one label whose values tell them apart, asked as `one_of`.
    pub label_in: Option<LabelValues>,
    /// Each resource's own labels.
    pub resources: Vec<BTreeMap<String, String>>,
}

/// Whether a Cloud Monitoring label can be named in a call's filter as it is
/// (`isGcpFilterLabel`): a key of letters, digits and "_", a value with no quote or backslash.
pub fn is_filter_label(key: &str, value: &str) -> bool {
    let mut characters = key.chars();
    characters
        .next()
        .is_some_and(|first| first.is_ascii_alphabetic())
        && characters.all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !value.contains(['"', '\\'])
}

/// An added metric as the read asks it (`toReadMetric`): its stored name is its metric type.
fn read_metric_of(added: &CloudAddedMetric) -> GcpReadMetric {
    GcpReadMetric {
        metric_type: added.name.clone(),
        aligner: added.aggregation.clone(),
        unit: added.unit.clone(),
        // Never shown: a resource's page lists an added metric on its own.
        group: "traffic".to_string(),
        read_as: None,
        metric_labels: BTreeMap::new(),
        reported_by: None,
        stored_name: added.name.clone(),
        resource_types: vec![added.resource_type.clone()],
        is_retired: false,
    }
}

/// `GcpMonitoring.buildFilter`: the metric type, each metric label it is read with, in name
/// order, then - for an added metric - its resources' type and the labels its call is narrowed
/// to, in name order.
pub fn build_filter(metric: &GcpReadMetric, added: Option<&AddedAsk>) -> String {
    let mut parts = vec![format!("metric.type=\"{}\"", metric.metric_type)];
    for (name, value) in &metric.metric_labels {
        parts.push(format!("metric.labels.{name}=\"{value}\""));
    }
    let Some(added) = added else {
        return parts.join(" AND ");
    };
    // A split addition's values: only the series of these values of the label.
    if let Some(label_in) = added
        .metric_label_in
        .as_ref()
        .filter(|label_in| !label_in.values.is_empty())
    {
        parts.push(match label_in.values.as_slice() {
            [one] => format!("metric.labels.{}=\"{one}\"", label_in.label),
            values => format!(
                "metric.labels.{}=one_of({})",
                label_in.label,
                values
                    .iter()
                    .map(|value| format!("\"{value}\""))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        });
    }
    if !added.resource_type.is_empty() {
        parts.push(format!("resource.type=\"{}\"", added.resource_type));
    }
    let mut resource_parts: Vec<(String, String)> = added
        .resource_labels
        .iter()
        .map(|(name, value)| (name.clone(), format!("resource.labels.{name}=\"{value}\"")))
        .collect();
    if let Some(label_in) = added
        .resource_label_in
        .as_ref()
        .filter(|label_in| !label_in.values.is_empty())
    {
        let part = match label_in.values.as_slice() {
            [one] => format!("resource.labels.{}=\"{one}\"", label_in.label),
            values => format!(
                "resource.labels.{}=one_of({})",
                label_in.label,
                values
                    .iter()
                    .map(|value| format!("\"{value}\""))
                    .collect::<Vec<_>>()
                    .join(",")
            ),
        };
        resource_parts.push((label_in.label.clone(), part));
    }
    resource_parts.sort();
    parts.extend(resource_parts.into_iter().map(|(_, part)| part));
    parts.join(" AND ")
}

/// How long a filter is as a call's URL writes it, encoded (`getFilterUrlLength`).
fn filter_url_length(filter: &str) -> usize {
    crate::cloud_costs::gcp::encode(filter).len()
}

/// A label set as one string, its labels in name order: equal sets, equal text.
fn label_set_key(labels: &BTreeMap<String, String>) -> String {
    labels
        .iter()
        .map(|(key, value)| format!("{key}\u{0}{value}"))
        .collect::<Vec<_>>()
        .join("\u{1}")
}

/// How a read asks for a metric added for several resources of a project
/// (`planGcpResourceBatches`, #9810): of the resources with the same labels, the one label with
/// the most values among them tells them apart; the resources whose other labels are all equal
/// share a call that asks for them as equal and for that label as `one_of(...)`. A batch holds
/// at most [`GCP_MAX_ONE_OF_VALUES`] values, and no more than keeps its filter within
/// [`GCP_MAX_FILTER_URL_LENGTH`]. A resource whose labels a filter cannot quote is asked of no
/// call.
pub fn plan_resource_batches(
    metric_type: &str,
    resource_type: &str,
    resources: &[BTreeMap<String, String>],
) -> Vec<ResourceBatch> {
    let mut unique: Vec<BTreeMap<String, String>> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for labels in resources {
        if labels.is_empty()
            || !labels
                .iter()
                .all(|(key, value)| is_filter_label(key, value))
        {
            continue;
        }
        if seen.insert(label_set_key(labels)) {
            unique.push(labels.clone());
        }
    }
    // Resources known by the same labels: one plan each.
    let mut by_keys: Vec<(String, Vec<BTreeMap<String, String>>)> = Vec::new();
    for labels in unique {
        let keys = labels.keys().cloned().collect::<Vec<_>>().join("|");
        match by_keys.iter_mut().find(|(existing, _)| *existing == keys) {
            Some((_, group)) => group.push(labels),
            None => by_keys.push((keys, vec![labels])),
        }
    }
    // The metric as a filter names it, to measure the filters of a batch.
    let probe = GcpReadMetric {
        metric_type: metric_type.to_string(),
        aligner: String::new(),
        unit: String::new(),
        group: String::new(),
        read_as: None,
        metric_labels: BTreeMap::new(),
        reported_by: None,
        stored_name: metric_type.to_string(),
        resource_types: vec![resource_type.to_string()],
        is_retired: false,
    };
    let mut batches: Vec<ResourceBatch> = Vec::new();
    for (_, group) in by_keys {
        let Some(first) = group.first() else {
            continue;
        };
        let keys: Vec<String> = first.keys().cloned().collect();
        let mut pivot = keys.first().cloned().unwrap_or_default();
        let mut most = 0usize;
        for key in &keys {
            let values: BTreeSet<&str> = group
                .iter()
                .filter_map(|labels| labels.get(key).map(String::as_str))
                .collect();
            if values.len() > most {
                most = values.len();
                pivot = key.clone();
            }
        }
        // The resources whose every other label is the same: one call's worth.
        let mut by_others: Vec<(String, Vec<BTreeMap<String, String>>)> = Vec::new();
        for labels in &group {
            let mut others = labels.clone();
            others.remove(&pivot);
            let key = label_set_key(&others);
            match by_others.iter_mut().find(|(existing, _)| *existing == key) {
                Some((_, members)) => members.push(labels.clone()),
                None => by_others.push((key, vec![labels.clone()])),
            }
        }
        for (_, mut members) in by_others {
            let Some(first) = members.first() else {
                continue;
            };
            let mut fixed = first.clone();
            fixed.remove(&pivot);
            members.sort_by(|a, b| a.get(&pivot).cmp(&b.get(&pivot)));
            let filter_length = |resources: &[BTreeMap<String, String>]| {
                filter_url_length(&build_filter(
                    &probe,
                    Some(&AddedAsk {
                        metric: probe.clone(),
                        resource_type: resource_type.to_string(),
                        resource_labels: fixed.clone(),
                        resource_label_in: Some(LabelValues {
                            label: pivot.clone(),
                            values: resources
                                .iter()
                                .filter_map(|labels| labels.get(&pivot).cloned())
                                .collect(),
                        }),
                        resources: None,
                        split: None,
                        metric_label_in: None,
                        split_learn_key: None,
                    }),
                ))
            };
            let mut current: Vec<BTreeMap<String, String>> = Vec::new();
            let close = |current: &mut Vec<BTreeMap<String, String>>,
                         batches: &mut Vec<ResourceBatch>| {
                match current.as_slice() {
                    [] => {}
                    [only] => batches.push(ResourceBatch {
                        labels: only.clone(),
                        label_in: None,
                        resources: current.clone(),
                    }),
                    many => batches.push(ResourceBatch {
                        labels: fixed.clone(),
                        label_in: Some(LabelValues {
                            label: pivot.clone(),
                            values: many
                                .iter()
                                .filter_map(|labels| labels.get(&pivot).cloned())
                                .collect(),
                        }),
                        resources: current.clone(),
                    }),
                }
                current.clear();
            };
            for labels in members {
                if !current.is_empty() {
                    let mut with = current.clone();
                    with.push(labels.clone());
                    if current.len() >= GCP_MAX_ONE_OF_VALUES
                        || filter_length(&with) > GCP_MAX_FILTER_URL_LENGTH
                    {
                        close(&mut current, &mut batches);
                    }
                }
                current.push(labels);
            }
            close(&mut current, &mut batches);
        }
    }
    batches
}

/// Whether a series is one of `resources`: every label of one of them, its value
/// (`isGcpSeriesOfResources`).
pub fn is_series_of_resources(series: &TimeSeries, resources: &[BTreeMap<String, String>]) -> bool {
    resources.iter().any(|labels| {
        labels
            .iter()
            .all(|(key, value)| series.resource_labels.get(key) == Some(value))
    })
}

/// Which added metrics a read asks one project for (`getGcpAddedMetricsToAsk`): a type's of
/// every project that reported a resource of the type lately; resources' own of the project
/// they are in, in batches, and not at all where a type's addition of the same reads them
/// already.
pub fn added_metrics_to_ask(
    added: &[CloudAddedMetric],
    project_id: &str,
    seen_resource_types: &HashSet<String>,
) -> Vec<AddedAsk> {
    let key_metric_names: HashSet<String> = gcp_catalog::read_metrics()
        .iter()
        .map(|metric| metric.stored_name.to_lowercase())
        .collect();
    let call_key = |metric: &CloudAddedMetric| {
        let split = split_read(metric);
        format!(
            "{}\n{}\n{}\n{}\n{}",
            metric.resource_type,
            metric.name,
            metric.aggregation,
            split
                .as_ref()
                .map(|split| split.label.as_str())
                .unwrap_or(""),
            split
                .as_ref()
                .map(|split| split.resource_label_keys.join(","))
                .unwrap_or_default()
        )
    };
    let mut asks: Vec<AddedAsk> = Vec::new();
    // What a type's addition reads already.
    let mut type_wide: HashSet<String> = HashSet::new();
    // The resources' own, by what one call can read them with.
    type Owned = (
        String,
        GcpReadMetric,
        Vec<BTreeMap<String, String>>,
        Option<SplitRead>,
    );
    let mut owned: Vec<Owned> = Vec::new();
    for metric in added {
        if metric.provider != "gcp" || key_metric_names.contains(&metric.name.to_lowercase()) {
            continue;
        }
        let key = call_key(metric);
        if metric.scope == "type" {
            if !seen_resource_types.contains(&metric.resource_type) || !type_wide.insert(key) {
                continue;
            }
            asks.push(AddedAsk {
                metric: read_metric_of(metric),
                resource_type: metric.resource_type.clone(),
                resource_labels: BTreeMap::new(),
                resource_label_in: None,
                resources: None,
                split: split_read(metric),
                metric_label_in: None,
                split_learn_key: None,
            });
            continue;
        }
        let Some(labels) = metric
            .resource_labels
            .as_ref()
            .filter(|labels| !labels.is_empty())
        else {
            continue;
        };
        if metric.account_id.as_deref() != Some(project_id) {
            continue;
        }
        match owned
            .iter_mut()
            .find(|(existing, _, _, _)| *existing == key)
        {
            Some((_, _, resources, _)) => resources.push(labels.clone()),
            None => owned.push((
                key,
                read_metric_of(metric),
                vec![labels.clone()],
                split_read(metric),
            )),
        }
    }
    for (key, metric, resources, split) in owned {
        if type_wide.contains(&key) {
            continue;
        }
        let resource_type = metric.resource_types.first().cloned().unwrap_or_default();
        for batch in plan_resource_batches(&metric.metric_type, &resource_type, &resources) {
            asks.push(AddedAsk {
                metric: metric.clone(),
                resource_type: resource_type.clone(),
                resource_labels: batch.labels,
                resource_label_in: batch.label_in,
                resources: Some(batch.resources),
                split: split.clone(),
                metric_label_in: None,
                split_learn_key: None,
            });
        }
    }
    asks
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
            .collect()
    }

    fn addition(
        scope: &str,
        name: &str,
        resource: Option<BTreeMap<String, String>>,
    ) -> CloudAddedMetric {
        CloudAddedMetric {
            key: format!("{scope}|gce_instance|||{name}"),
            provider: "gcp".to_string(),
            scope: scope.to_string(),
            resource_type: "gce_instance".to_string(),
            cloud_resource_id: resource.as_ref().map(|_| "c1".to_string()),
            azure_resource_id: None,
            account_id: resource.as_ref().map(|_| "web-project".to_string()),
            region: None,
            dimensions: None,
            resource_labels: resource,
            namespace: None,
            name: name.to_string(),
            aggregation: "ALIGN_MEAN".to_string(),
            grain: None,
            unit: "1".to_string(),
            split_by: None,
            resource_label_keys: None,
            added_at: "2026-12-18T09:00:00.000Z".to_string(),
            added_by_user_id: None,
        }
    }

    #[test]
    fn resources_of_one_place_share_a_call_by_the_label_that_tells_them_apart() {
        let vm = |zone: &str, id: &str| {
            labels(&[
                ("instance_id", id),
                ("project_id", "web-project"),
                ("zone", zone),
            ])
        };
        let batches = plan_resource_batches(
            "compute.googleapis.com/instance/disk/read_ops_count",
            "gce_instance",
            &[
                vm("europe-west1-b", "2"),
                vm("europe-west1-b", "1"),
                vm("europe-west1-c", "3"),
                vm("europe-west1-b", "1"),
                labels(&[("instance_id", "bad\"id")]),
            ],
        );
        assert_eq!(batches.len(), 2, "{batches:?}");
        assert_eq!(
            batches[0].label_in,
            Some(LabelValues {
                label: "instance_id".to_string(),
                values: vec!["1".to_string(), "2".to_string()],
            })
        );
        assert_eq!(
            batches[0].labels,
            labels(&[("project_id", "web-project"), ("zone", "europe-west1-b")])
        );
        // One alone is asked by all its labels.
        assert_eq!(batches[1].labels, vm("europe-west1-c", "3"));
        assert_eq!(batches[1].label_in, None);
        let filter = build_filter(
            &read_metric_of(&addition(
                "resource",
                "compute.googleapis.com/instance/disk/read_ops_count",
                None,
            )),
            Some(&AddedAsk {
                metric: read_metric_of(&addition("resource", "m", None)),
                resource_type: "gce_instance".to_string(),
                resource_labels: batches[0].labels.clone(),
                resource_label_in: batches[0].label_in.clone(),
                resources: None,
                split: None,
                metric_label_in: None,
                split_learn_key: None,
            }),
        );
        assert_eq!(
            filter,
            "metric.type=\"compute.googleapis.com/instance/disk/read_ops_count\" AND resource.type=\"gce_instance\" AND resource.labels.instance_id=one_of(\"1\",\"2\") AND resource.labels.project_id=\"web-project\" AND resource.labels.zone=\"europe-west1-b\""
        );
    }

    #[test]
    fn a_project_is_asked_its_types_additions_and_its_resources_own_once() {
        let seen: HashSet<String> = HashSet::from(["gce_instance".to_string()]);
        let vm = labels(&[
            ("instance_id", "1"),
            ("project_id", "web-project"),
            ("zone", "z"),
        ]);
        let asks = added_metrics_to_ask(
            &[
                addition(
                    "type",
                    "compute.googleapis.com/instance/disk/max_read_ops_count",
                    None,
                ),
                addition(
                    "type",
                    "compute.googleapis.com/instance/disk/max_read_ops_count",
                    None,
                ),
                // Read by the type's addition already.
                addition(
                    "resource",
                    "compute.googleapis.com/instance/disk/max_read_ops_count",
                    Some(vm.clone()),
                ),
                addition(
                    "resource",
                    "compute.googleapis.com/instance/disk/max_write_ops_count",
                    Some(vm.clone()),
                ),
                // A key metric of the type: read as one already.
                addition(
                    "type",
                    "compute.googleapis.com/instance/disk/read_ops_count",
                    None,
                ),
                // Of another project.
                {
                    let mut other = addition("resource", "x.googleapis.com/y", Some(vm.clone()));
                    other.account_id = Some("other-project".to_string());
                    other
                },
                // Split by a label: read by it, its other labels added up.
                {
                    let mut split = addition("type", "z.googleapis.com/split", None);
                    split.split_by = Some("response_code".to_string());
                    split.resource_label_keys = Some(vec![
                        "project_id".to_string(),
                        "instance_id".to_string(),
                        "zone".to_string(),
                    ]);
                    split
                },
                // Split, with no resource labels to keep: read as it is.
                {
                    let mut split = addition("type", "z.googleapis.com/unkeyed", None);
                    split.split_by = Some("response_code".to_string());
                    split
                },
            ],
            "web-project",
            &seen,
        );
        let summary: Vec<(String, bool, Option<String>)> = asks
            .iter()
            .map(|ask| {
                (
                    ask.metric.metric_type.clone(),
                    ask.resources.is_some(),
                    ask.split.as_ref().map(|split| split.label.clone()),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    "compute.googleapis.com/instance/disk/max_read_ops_count".to_string(),
                    false,
                    None
                ),
                (
                    "z.googleapis.com/split".to_string(),
                    false,
                    Some("response_code".to_string())
                ),
                ("z.googleapis.com/unkeyed".to_string(), false, None),
                (
                    "compute.googleapis.com/instance/disk/max_write_ops_count".to_string(),
                    true,
                    None
                ),
            ]
        );
        assert!(added_metrics_to_ask(
            &[addition(
                "type",
                "compute.googleapis.com/instance/disk/max_read_ops_count",
                None
            )],
            "web-project",
            &HashSet::new()
        )
        .is_empty());
        assert!(is_filter_label("instance_id", "123"));
        assert!(!is_filter_label("1abc", "x"));
        assert!(!is_filter_label("zone", "a\\b"));
    }
}
