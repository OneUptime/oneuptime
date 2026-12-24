//! The four metrics of a cluster's costs (Node's `KubernetesCostMetrics`): what each window cost
//! the cluster, the part of it no workload used, what each workload cost, and how much of what it
//! reserves each workload used. A cost is a Delta Sum in the report's currency, one point a window
//! at the window's start; efficiency is a Gauge in percent.

use super::corrections::SMALLEST_CHANGE;
use super::rows::{is_idle, CostRow, Names, Report};
use crate::otlp_bridge::{format_ch_datetime, format_ch_retention_date};
use chrono::{DateTime, Utc};
use ou_config::js;
use ou_db_ch::generate_time_ordered_id;
use ou_telemetry::metric_catalog::MetricTypeEntry;
use ou_telemetry::service_resolution::KUBERNETES_CLUSTER_ENTITY_TYPE;
use serde_json::{json, Value};
use std::collections::BTreeMap;

const TOTAL: &str = "oneuptime.kubernetes.cost.total";
const IDLE: &str = "oneuptime.kubernetes.cost.idle";
const WORKLOAD: &str = "oneuptime.kubernetes.cost.workload";
const EFFICIENCY: &str = "oneuptime.kubernetes.cost.efficiency";

/// Each metric and what the catalog says it is.
const METRICS: [(&str, &str); 4] = [
    (TOTAL, "What the Kubernetes cluster cost in each allocation window (an hour by default), idle capacity included, as its cost engine priced it. Sum it over a day for the day's cost."),
    (IDLE, "The part of the cluster's cost in each window that no workload used: node capacity nothing requested or used, and cost the engine could not allocate. Divide by oneuptime.kubernetes.cost.total for the idle share."),
    (WORKLOAD, "What each workload (a Deployment, StatefulSet, DaemonSet, Job and so on) cost in each window, by k8s.namespace.name and the workload's own name. Sum it by namespace for a namespace's cost."),
    (EFFICIENCY, "How much of the CPU and memory each workload reserved it used in each window, weighted by what each part cost, in percent: 100 is all of it, above 100 more than it reserved."),
];

type Attributes = BTreeMap<String, String>;

#[derive(Default)]
struct WindowSums {
    total: f64,
    idle: f64,
    workloads: BTreeMap<Attributes, WorkloadSums>,
}

#[derive(Default)]
struct WorkloadSums {
    cost: f64,
    weight: f64,
    weighted_efficiency: f64,
}

/// The metrics' rows of the rows a report stored.
///
/// A window that arrives in several parts makes points of each part, which add up. Of a correction
/// only the costs count: how much of a reservation was used is its first reading's to say.
pub(super) fn lines(report: &Report, stored: &[CostRow]) -> Vec<Value> {
    let mut windows: BTreeMap<_, WindowSums> = BTreeMap::new();
    for row in stored {
        let window = windows.entry(row.window).or_default();
        let [.., cost, weight, weighted_efficiency] = row.costs;
        window.total += cost;
        if is_idle(&row.names) {
            window.idle += cost;
            continue;
        }
        let Some(attributes) = workload_attributes(&report.cluster.identifier, &row.names) else {
            continue;
        };
        let workload = window.workloads.entry(attributes).or_default();
        workload.cost += cost;
        workload.weight += weight;
        workload.weighted_efficiency += weighted_efficiency;
    }
    let mut lines = Vec::new();
    let mut push = |name: &str, begins, attributes: &Attributes, value: f64| {
        let is_cost = name != EFFICIENCY;
        if !report.is_correction || (is_cost && value.abs() >= SMALLEST_CHANGE) {
            lines.push(line(report, name, is_cost, begins, attributes, value));
        }
    };
    for ((begins, _), window) in windows {
        let cluster = cluster_attributes(&report.cluster.identifier);
        push(TOTAL, begins, &cluster, window.total);
        push(IDLE, begins, &cluster, window.idle);
        for (attributes, workload) in &window.workloads {
            push(WORKLOAD, begins, attributes, workload.cost);
            if workload.weight > 0.0 {
                let efficiency = workload.weighted_efficiency / workload.weight;
                push(EFFICIENCY, begins, attributes, efficiency * 100.0);
            }
        }
    }
    lines
}

fn line(
    report: &Report,
    name: &str,
    is_cost: bool,
    begins: DateTime<Utc>,
    attributes: &Attributes,
    value: f64,
) -> Value {
    let time = format_ch_datetime(begins);
    let unix_nano = (i128::from(begins.timestamp_millis()) * 1_000_000).to_string();
    json!({
        "_id": generate_time_ordered_id(report.received_at),
        "createdAt": format_ch_datetime(report.received_at),
        "projectId": report.project_id,
        "primaryEntityId": report.cluster.id,
        "primaryEntityType": KUBERNETES_CLUSTER_ENTITY_TYPE,
        "entityKeys": [report.cluster_key],
        "k8sClusterEntityKey": report.cluster_key,
        "name": name,
        "aggregationTemporality": is_cost.then_some("Delta"),
        "metricPointType": if is_cost { "Sum" } else { "Gauge" },
        "time": time,
        "startTime": time,
        "timeUnixNano": unix_nano,
        "startTimeUnixNano": unix_nano,
        "attributes": attributes,
        "attributeKeys": attributes.keys().collect::<Vec<_>>(),
        // A refund can bring a window's cost down.
        "isMonotonic": is_cost.then_some(false),
        "count": null,
        "sum": null,
        "min": null,
        "max": null,
        "bucketCounts": [],
        "explicitBounds": [],
        "value": js::json_number(value),
        "retentionDate": format_ch_retention_date(begins, report.retention.metrics_days),
    })
}

fn cluster_attributes(cluster: &str) -> Attributes {
    BTreeMap::from([("resource.k8s.cluster.name".to_string(), cluster.to_string())])
}

/// What tells a workload's points from another's, as the agent's own metrics name it: its
/// namespace, and its controller under its kind or, without one, its pod. None for a row that
/// names nothing.
fn workload_attributes(cluster: &str, names: &Names) -> Option<Attributes> {
    let [namespace, kind, controller, pod, _] = names;
    let (namespace, controller, pod) = (js::trim(namespace), js::trim(controller), js::trim(pod));
    if namespace.is_empty() && controller.is_empty() && pod.is_empty() {
        return None;
    }
    let mut attributes = cluster_attributes(cluster);
    let mut name = |attribute: String, value: &str| attributes.insert(attribute, value.to_string());
    if !namespace.is_empty() {
        name("resource.k8s.namespace.name".to_string(), namespace);
    }
    // The kind becomes part of a name: its letters only.
    let kind: String = kind.chars().filter(char::is_ascii_lowercase).collect();
    if !controller.is_empty() && !kind.is_empty() {
        name(format!("resource.k8s.{kind}.name"), controller);
    } else if !pod.is_empty() {
        name("resource.k8s.pod.name".to_string(), pod);
    }
    Some(attributes)
}

/// The metrics as the project's catalog lists them, where charts, dashboards and monitors pick
/// them.
pub(super) fn catalog(currency: &str) -> Vec<MetricTypeEntry> {
    let currency = js::trim(currency).to_uppercase();
    let is_code = currency.len() == 3 && currency.bytes().all(|byte| byte.is_ascii_uppercase());
    let currency = if is_code { currency } else { "USD".to_string() };
    let entry = |(name, description): &(&str, &str)| {
        let is_cost = *name != EFFICIENCY;
        MetricTypeEntry {
            name: (*name).to_string(),
            description: Some((*description).to_string()),
            unit: Some(if is_cost {
                currency.clone()
            } else {
                "%".to_string()
            }),
            is_monotonic: is_cost.then_some(false),
            aggregation_temporality: is_cost.then(|| "Delta".to_string()),
            service_ids: Vec::new(),
        }
    };
    METRICS.iter().map(entry).collect()
}
