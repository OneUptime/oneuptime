//! A report as its agent sent it: what it says of all its rows, and the row of each allocation.

use super::cluster::{CostCluster, KubernetesCostRetention};
use crate::otlp_bridge::{format_ch_datetime, format_ch_retention_date};
use chrono::{DateTime, Utc};
use ou_config::js;
use ou_db_ch::generate_time_ordered_id;
use ou_telemetry::correlation::{entity_key, EntityType};
use ou_telemetry::inventory::js::parse_js_date;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;

const MAX_TEXT_LENGTH: usize = 512;
const MAX_LABELS: usize = 100;

/// Whose cost a row is.
pub(super) const NAMES: [&str; 5] = [
    "namespace",
    "controllerKind",
    "controllerName",
    "podName",
    "containerName",
];

/// What was asked for and used.
const USAGE: [&str; 14] = [
    "cpuCoreHours",
    "cpuCoreRequestAverage",
    "cpuCoreUsageAverage",
    "cpuCoreLimitAverage",
    "gpuHours",
    "ramByteHours",
    "ramBytesRequestAverage",
    "ramBytesUsageAverage",
    "ramBytesLimitAverage",
    "ramBytesUsageMax",
    "pvByteHours",
    "cpuEfficiency",
    "ramEfficiency",
    "totalEfficiency",
];

/// What it cost, which a later reading of its window changes: the prices, what the row weighs in
/// a cost-weighted efficiency, and its efficiency times that.
pub(super) const COSTS: [&str; 11] = [
    "cpuCost",
    "gpuCost",
    "ramCost",
    "pvCost",
    "networkCost",
    "loadBalancerCost",
    "sharedCost",
    "externalCost",
    "totalCost",
    "efficiencyWeight",
    "weightedEfficiency",
];

/// The values of [`COSTS`].
pub(super) type Costs = [f64; COSTS.len()];

/// The names of [`NAMES`].
pub(super) type Names = [String; NAMES.len()];

/// One row of the table of costs, without what its report says of every row.
#[derive(Debug, Clone)]
pub(super) struct CostRow {
    /// When its window begins and ends.
    pub window: (DateTime<Utc>, DateTime<Utc>),
    pub names: Names,
    pub node: String,
    pub provider_id: String,
    pub labels: BTreeMap<String, String>,
    pub usage: [f64; USAGE.len()],
    pub costs: Costs,
    /// Whether it is what a later reading changes, rather than a reading.
    pub is_adjustment: bool,
}

impl CostRow {
    /// The row of an allocation; none for one whose window cannot be read.
    pub(super) fn read(allocation: &Value) -> Option<Self> {
        let field = |name: &str| allocation.get(name);
        let number = |name: &str| number_of(field(name));
        let mut names = NAMES.map(|name| text_of(field(name)));
        names[1] = names[1].to_lowercase();
        let weight = if is_idle(&names) {
            0.0
        } else {
            number("cpuCost").max(0.0) + number("ramCost").max(0.0)
        };
        Some(Self {
            window: (time_of(field("windowStart"))?, time_of(field("windowEnd"))?),
            names,
            node: text_of(field("nodeName")),
            provider_id: text_of(field("providerId")),
            labels: labels_of(field("labels")),
            usage: USAGE.map(number),
            costs: COSTS.map(|name| match name {
                "efficiencyWeight" => weight,
                "weightedEfficiency" => number("totalEfficiency") * weight,
                price => number(price),
            }),
            is_adjustment: false,
        })
    }

    /// Its window as the table's times are written, to the second.
    pub(super) fn window_text(&self) -> (String, String) {
        (
            format_ch_datetime(self.window.0),
            format_ch_datetime(self.window.1),
        )
    }
}

/// Whether the names are of capacity that is no workload's: a node's unused part, and what the
/// engine could not allocate.
pub(super) fn is_idle([namespace, ..]: &Names) -> bool {
    matches!(namespace.as_str(), "__idle__" | "__unallocated__")
}

/// Which engine priced a report, and where its prices come from, as far as that can be what an
/// agent sends (`readKubernetesCostEngineInfo`).
#[derive(Debug, Default)]
pub(super) struct CostEngine {
    /// `OpenCost`, `Kubecost`, or empty.
    pub name: String,
    /// The cluster's own engine the agent found, `<namespace>/<service>`.
    pub service: String,
    bundled_unused: bool,
    pricing_source: String,
    pricing_provider: String,
    memory_peaks_from: String,
}

impl CostEngine {
    fn read(says: &Map<String, Value>) -> Self {
        let text = |name: &str| says.get(name).and_then(Value::as_str).unwrap_or_default();
        let one_of = |name: &str, known: &[&str]| {
            let is_known = known.contains(&text(name));
            is_known.then(|| text(name).to_string())
        };
        let service = js::trim(text("service"));
        let provider = js::trim(text("pricingProvider"));
        let pricing_source = one_of(
            "pricingSource",
            &[
                "list-prices",
                "billing-integration",
                "rate-card",
                "default-rates",
            ],
        )
        .unwrap_or_else(|| "unknown".to_string());
        // Only a cloud's list prices are a provider's.
        let names_provider = matches!(
            pricing_source.as_str(),
            "list-prices" | "billing-integration"
        ) && is_provider_name(provider);
        Self {
            name: one_of("engine", &["OpenCost", "Kubecost"]).unwrap_or_default(),
            service: if is_service_reference(service) {
                service.to_string()
            } else {
                String::new()
            },
            bundled_unused: says.get("bundledEngineUnused") == Some(&Value::Bool(true)),
            pricing_provider: if names_provider {
                provider.to_string()
            } else {
                String::new()
            },
            pricing_source,
            memory_peaks_from: one_of("memoryPeaksFrom", &["engine", "bundled", "configured"])
                .unwrap_or_default(),
        }
    }
}

/// What a report says of every row in it.
#[derive(Debug)]
pub(super) struct Report {
    pub project_id: String,
    pub cluster: CostCluster,
    /// The key the cluster's other telemetry is found by.
    pub cluster_key: String,
    pub currency: String,
    pub engine: CostEngine,
    /// Which delivery of its windows it belongs to; empty from an agent that does not say.
    pub shipment_id: String,
    /// Which part of that delivery it is.
    pub shipment_chunk: i32,
    /// Whether it is a later reading of windows sent before.
    pub is_correction: bool,
    pub retention: KubernetesCostRetention,
    pub received_at: DateTime<Utc>,
}

impl Report {
    pub(super) fn read(
        project_id: &str,
        cluster: CostCluster,
        report: &Map<String, Value>,
        retention: KubernetesCostRetention,
        received_at: DateTime<Utc>,
    ) -> Self {
        let name = BTreeMap::from([("k8s.cluster.name".to_string(), cluster.identifier.clone())]);
        Self {
            project_id: project_id.to_string(),
            cluster_key: entity_key(project_id, EntityType::KubernetesCluster, &name),
            cluster,
            currency: text_of(report.get("currency")),
            engine: report
                .get("costEngine")
                .and_then(Value::as_object)
                .map(CostEngine::read)
                .unwrap_or_default(),
            shipment_id: text_of(report.get("shipmentId")),
            shipment_chunk: number_of(report.get("shipmentChunk")) as i32,
            is_correction: report.get("correction") == Some(&Value::Bool(true)),
            retention,
            received_at,
        }
    }

    /// `row` as the table of costs holds it.
    pub(super) fn line(&self, row: &CostRow) -> Value {
        let (window_start, window_end) = row.window_text();
        let mut line = json!({
            "_id": generate_time_ordered_id(self.received_at),
            "createdAt": format_ch_datetime(self.received_at),
            "projectId": self.project_id,
            "kubernetesClusterId": self.cluster.id,
            "clusterName": self.cluster.identifier,
            "k8sClusterEntityKey": self.cluster_key,
            "windowStart": window_start,
            "windowEnd": window_end,
            "nodeName": row.node,
            "providerId": row.provider_id,
            "labels": row.labels,
            "labelKeys": row.labels.keys().collect::<Vec<_>>(),
            "currency": self.currency,
            "shipmentId": self.shipment_id,
            "shipmentChunk": self.shipment_chunk,
            "costEngine": self.engine.name,
            "costEngineService": self.engine.service,
            "bundledEngineUnused": self.engine.bundled_unused,
            "pricingSource": self.engine.pricing_source,
            "pricingProvider": self.engine.pricing_provider,
            "memoryPeaksFrom": self.engine.memory_peaks_from,
            "isCostAdjustment": row.is_adjustment,
            "retentionDate": format_ch_retention_date(row.window.0, self.retention.allocation_days),
        });
        if let Some(line) = line.as_object_mut() {
            let names = NAMES.iter().zip(&row.names);
            line.extend(names.map(|(name, text)| (name.to_string(), json!(text))));
            let usage = USAGE.iter().zip(&row.usage);
            let numbers = usage.chain(COSTS.iter().zip(&row.costs));
            line.extend(numbers.map(|(name, value)| (name.to_string(), js::json_number(*value))));
        }
        line
    }
}

/// A text, cut to what a row holds; empty for anything else.
fn text_of(value: Option<&Value>) -> String {
    let text = value.and_then(Value::as_str).unwrap_or_default();
    js::utf16_prefix(text, MAX_TEXT_LENGTH).to_string()
}

/// `Number(value)`, and 0 for what is no finite number.
fn number_of(value: Option<&Value>) -> f64 {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64().unwrap_or_default(),
        Some(Value::Bool(flag)) => f64::from(u8::from(*flag)),
        Some(value) => js::number(&js::value_to_string(value)),
        None => 0.0,
    };
    if number.is_finite() {
        number
    } else {
        0.0
    }
}

/// A time an agent wrote as a text, of those a column of ClickHouse holds.
fn time_of(value: Option<&Value>) -> Option<DateTime<Utc>> {
    parse_js_date(value?.as_str()?).filter(|time| u32::try_from(time.timestamp()).is_ok())
}

/// A workload's labels, whose values are kept as texts whatever they are.
fn labels_of(value: Option<&Value>) -> BTreeMap<String, String> {
    let cut = |text: &str| js::utf16_prefix(text, MAX_TEXT_LENGTH).to_string();
    let labels = value.and_then(Value::as_object).into_iter().flatten();
    labels
        .filter(|(name, _)| !name.is_empty())
        .take(MAX_LABELS)
        .map(|(name, value)| match value {
            Value::Null => (cut(name), String::new()),
            value => (cut(name), cut(&js::value_to_string(value))),
        })
        .collect()
}

/// `<namespace>/<service>`, each named as Kubernetes allows.
fn is_service_reference(text: &str) -> bool {
    let is_name = |name: &str| {
        (1..=63).contains(&name.len())
            && !name.starts_with('-')
            && !name.ends_with('-')
            && name
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    };
    text.split_once('/')
        .is_some_and(|(namespace, service)| is_name(namespace) && is_name(service))
}

/// A cloud's name as an engine writes it: a few words, never markup.
fn is_provider_name(text: &str) -> bool {
    (1..=32).contains(&text.len())
        && text.starts_with(|first: char| first.is_ascii_alphanumeric())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b" ._-".contains(&byte))
}
