//! Proxmox VE's own push (Node's `ProxmoxNativePush` and `ProxmoxNativeNodeLiveness`): a
//! cluster whose nodes each send their metrics themselves (Datacenter > Metric Server),
//! with no OneUptime agent.
//!
//! A push is given the series the agent's exporter sends, under the exporter's names and
//! labels, so the pages, the monitors and the inventory read one kind of cluster. And as a
//! node that died sends nothing, its siblings say it for it: each push keeps its node's
//! liveness in Valkey, and the ones still heard add `pve_up` 0 for a node that has been
//! silent for two minutes.

use super::container_host::{parse_id, InventoryWriteError};
use super::heartbeat;
use super::js::js_number_to_string;
use super::short_text;
use crate::otlp_codec::{
    AnyValue, InstrumentationScope, KeyValue, NumberDataPoint, NumberValue, OtlpMetric,
    OtlpMetricData, ResourceMetrics, ScopeMetrics,
};
use crate::pipelines::trim_js;
use crate::ttl_cache::TtlCache;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::CacheBackend;
use ou_config::EnvSource;
use parking_lot::Mutex;
use sha1::{Digest, Sha1};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// `PROXMOX_NATIVE_PUSH_SERVICE_NAME`: the `service.name` Proxmox VE sends; the push is a
/// cluster's, not a service's.
const NATIVE_PUSH_SERVICE_NAME: &str = "proxmox-ve";

/// `PROXMOX_NATIVE_PUSH_STANDALONE_CLUSTER`: the cluster name of a node in no cluster.
const STANDALONE_CLUSTER: &str = "single-node";

/// `PROXMOX_SIBLING_REPORT_SCOPE_NAME`: the scope of what siblings say of silent nodes.
pub const SIBLING_REPORT_SCOPE_NAME: &str = "oneuptime.proxmox.sibling-report";

/// `PROXMOX_INFERRED_ATTRIBUTE`: on a point no node sent.
const INFERRED_ATTRIBUTE: &str = "oneuptime.proxmox.inferred";

/// `PROXMOX_INFERRED_NOT_REPORTING`.
const INFERRED_NOT_REPORTING: &str = "not-reporting";

/// `WEIGHT_UNITS_PER_NODE`: how finely a silent node's `pve_node_info` is shared out among
/// the siblings that report it, so a sum over them counts the node once.
const WEIGHT_UNITS_PER_NODE: usize = 65_536;

const NODE_ID_PREFIX: &str = "node/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NativeScope {
    Node,
    Guest,
    Storage,
}

impl NativeScope {
    fn name(self) -> &'static str {
        match self {
            Self::Node => "node",
            Self::Guest => "guest",
            Self::Storage => "storage",
        }
    }

    fn info_metric(self) -> &'static str {
        match self {
            Self::Node => "pve_node_info",
            Self::Guest => "pve_guest_info",
            Self::Storage => "pve_storage_info",
        }
    }
}

/// The exporter's name for a series Proxmox VE pushes, and what it is of.
fn canonical_series(name: &str) -> Option<(NativeScope, &'static str)> {
    let series = match name {
        "proxmox_node_uptime" => (NativeScope::Node, "pve_uptime_seconds"),
        "proxmox_node_cpustat_cpu" => (NativeScope::Node, "pve_cpu_usage_ratio"),
        "proxmox_node_cpustat_cpus" => (NativeScope::Node, "pve_cpu_usage_limit"),
        "proxmox_node_memory_memused" => (NativeScope::Node, "pve_memory_usage_bytes"),
        "proxmox_node_memory_memtotal" => (NativeScope::Node, "pve_memory_size_bytes"),
        "proxmox_node_blockstat_used" => (NativeScope::Node, "pve_disk_usage_bytes"),
        "proxmox_node_blockstat_total" => (NativeScope::Node, "pve_disk_size_bytes"),
        "proxmox_vm_uptime" => (NativeScope::Guest, "pve_uptime_seconds"),
        "proxmox_vm_cpu" => (NativeScope::Guest, "pve_cpu_usage_ratio"),
        "proxmox_vm_cpus" => (NativeScope::Guest, "pve_cpu_usage_limit"),
        "proxmox_vm_mem" => (NativeScope::Guest, "pve_memory_usage_bytes"),
        "proxmox_vm_maxmem" => (NativeScope::Guest, "pve_memory_size_bytes"),
        "proxmox_vm_disk" => (NativeScope::Guest, "pve_disk_usage_bytes"),
        "proxmox_vm_maxdisk" => (NativeScope::Guest, "pve_disk_size_bytes"),
        "proxmox_vm_netin_total" | "proxmox_vm_netin" => {
            (NativeScope::Guest, "pve_network_receive_bytes")
        }
        "proxmox_vm_netout_total" | "proxmox_vm_netout" => {
            (NativeScope::Guest, "pve_network_transmit_bytes")
        }
        "proxmox_vm_diskread_total" | "proxmox_vm_diskread" => {
            (NativeScope::Guest, "pve_disk_read_bytes")
        }
        "proxmox_vm_diskwrite_total" | "proxmox_vm_diskwrite" => {
            (NativeScope::Guest, "pve_disk_write_bytes")
        }
        "proxmox_storage_used" => (NativeScope::Storage, "pve_disk_usage_bytes"),
        "proxmox_storage_total" => (NativeScope::Storage, "pve_disk_size_bytes"),
        "proxmox_storage_active" => (NativeScope::Storage, "pve_up"),
        _ => return None,
    };
    Some(series)
}

/// `readAttributeString`: the first usable value of `key` - text that is not white space
/// alone, trimmed, or a number as its text.
fn attribute_text(attributes: &[KeyValue], key: &str) -> Option<String> {
    attributes.iter().find_map(|attribute| {
        if attribute.key != key {
            return None;
        }
        match &attribute.value {
            AnyValue::String(text) => {
                Some(trim_js(text).to_string()).filter(|text| !text.is_empty())
            }
            AnyValue::Int(number) => Some(number.to_string()),
            AnyValue::Double(number) if number.is_finite() => Some(js_number_to_string(*number)),
            _ => None,
        }
    })
}

fn text_attribute(key: &str, value: impl Into<String>) -> KeyValue {
    KeyValue {
        key: key.to_string(),
        value: AnyValue::String(value.into()),
    }
}

fn number_points(metric: &OtlpMetric) -> &[NumberDataPoint] {
    match &metric.data {
        OtlpMetricData::Gauge(points) => points,
        OtlpMetricData::Sum { data_points, .. } => data_points,
        _ => &[],
    }
}

/// `isProxmoxNativePushResource`: the resource of a node's own push.
pub fn is_native_push(attributes: &[KeyValue]) -> bool {
    attribute_text(attributes, "proxmox.cluster").is_some()
        && attribute_text(attributes, "proxmox.node").is_some()
}

/// `resolveProxmoxNativePushClusterName`: the cluster a push belongs to - as it was told,
/// else Proxmox VE's name of it, else, for a node in no cluster, the node's own name.
fn cluster_name(attributes: &[KeyValue]) -> Option<String> {
    if let Some(explicit) = attribute_text(attributes, "proxmox.cluster.name") {
        return Some(explicit);
    }
    let cluster = attribute_text(attributes, "proxmox.cluster");
    if let Some(cluster) = cluster.as_ref().filter(|name| *name != STANDALONE_CLUSTER) {
        return Some(cluster.clone());
    }
    attribute_text(attributes, "proxmox.node").or(cluster)
}

/// What a series is of (`ResourceIdentity`).
#[derive(Debug, Clone)]
struct Identity {
    scope: NativeScope,
    id: String,
    resource_type: String,
    labels: Vec<KeyValue>,
}

impl Identity {
    /// `identityOf`.
    fn of(
        scope: NativeScope,
        point_attributes: &[KeyValue],
        resource_node: Option<&str>,
    ) -> Option<Self> {
        let node =
            attribute_text(point_attributes, "node").or_else(|| resource_node.map(str::to_string));
        match scope {
            NativeScope::Node => {
                let node = node?;
                Some(Self {
                    scope,
                    id: format!("{NODE_ID_PREFIX}{node}"),
                    resource_type: "node".to_string(),
                    labels: vec![text_attribute("name", node)],
                })
            }
            NativeScope::Guest => {
                let vmid = attribute_text(point_attributes, "vmid")?;
                let guest_type = attribute_text(point_attributes, "type")
                    .filter(|kind| kind == "qemu" || kind == "lxc")?;
                let mut labels = vec![text_attribute("type", guest_type.clone())];
                if let Some(name) = attribute_text(point_attributes, "name") {
                    labels.push(text_attribute("name", name));
                }
                if let Some(node) = node {
                    labels.push(text_attribute("node", node));
                }
                Some(Self {
                    scope,
                    id: format!("{guest_type}/{vmid}"),
                    resource_type: guest_type,
                    labels,
                })
            }
            NativeScope::Storage => {
                let storage = attribute_text(point_attributes, "storage")?;
                let node = node?;
                Some(Self {
                    scope,
                    id: format!("storage/{node}/{storage}"),
                    resource_type: "storage".to_string(),
                    labels: vec![
                        text_attribute("node", node),
                        text_attribute("storage", storage),
                    ],
                })
            }
        }
    }

    /// `identityAttributes`.
    fn attributes(&self) -> Vec<KeyValue> {
        let bare_id = self.id.split_once('/').map_or("", |(_, rest)| rest);
        vec![
            text_attribute("id", self.id.clone()),
            text_attribute("pve.scope", self.scope.name()),
            text_attribute("pve.type", self.resource_type.clone()),
            text_attribute("pve.id", bare_id),
        ]
    }
}

fn gauge_point(
    value: NumberValue,
    time_unix_nano: u64,
    attributes: Vec<KeyValue>,
) -> NumberDataPoint {
    NumberDataPoint {
        attributes,
        time_unix_nano,
        value: Some(value),
        ..NumberDataPoint::default()
    }
}

/// The exporter's series worked out of one scope of a push (`DerivedSeries`), in the order
/// they were first met.
#[derive(Debug, Default)]
struct DerivedSeries {
    points: Vec<(&'static str, Vec<NumberDataPoint>)>,
    seen: HashSet<String>,
    /// When the node's first reading was taken.
    node_time: Option<u64>,
}

impl DerivedSeries {
    fn add(&mut self, metric: &'static str, point: NumberDataPoint) {
        match self.points.iter_mut().find(|(name, _)| *name == metric) {
            Some((_, points)) => points.push(point),
            None => self.points.push((metric, vec![point])),
        }
    }

    /// `markSeen`: the resource's identity once, and that a node that pushes is up.
    fn mark_seen(&mut self, identity: &Identity, time_unix_nano: u64) {
        if !self
            .seen
            .insert(format!("{}|{}", identity.scope.name(), identity.id))
        {
            return;
        }
        let mut labels = identity.attributes();
        labels.extend(identity.labels.iter().cloned());
        self.add(
            identity.scope.info_metric(),
            gauge_point(NumberValue::Int(1), time_unix_nano, labels),
        );
        if identity.scope == NativeScope::Node {
            self.node_time.get_or_insert(time_unix_nano);
            self.add(
                "pve_up",
                gauge_point(NumberValue::Int(1), time_unix_nano, identity.attributes()),
            );
        }
    }

    /// `deriveScopeMetrics`.
    fn of(scope_metrics: &ScopeMetrics, resource_node: Option<&str>) -> Self {
        let mut derived = Self::default();
        for metric in &scope_metrics.metrics {
            let Some((scope, canonical)) = canonical_series(&metric.name) else {
                continue;
            };
            for point in number_points(metric) {
                let Some(value) = point.value.filter(|value| value.as_f64().is_finite()) else {
                    continue;
                };
                let Some(identity) = Identity::of(scope, &point.attributes, resource_node) else {
                    continue;
                };
                derived.mark_seen(&identity, point.time_unix_nano);
                derived.add(
                    canonical,
                    gauge_point(value, point.time_unix_nano, identity.attributes()),
                );
                // A guest that runs has an uptime; one that is down pushes 0.
                if metric.name == "proxmox_vm_uptime" {
                    let is_up = i64::from(value.as_f64() > 0.0);
                    derived.add(
                        "pve_up",
                        gauge_point(
                            NumberValue::Int(is_up),
                            point.time_unix_nano,
                            identity.attributes(),
                        ),
                    );
                }
            }
        }
        derived
    }
}

/// `versionInfoLabels`: Proxmox VE's version (`8.4.1/abcdef12`), as the exporter labels it.
fn version_labels(attributes: &[KeyValue]) -> Vec<KeyValue> {
    let Some(text) = attribute_text(attributes, "service.version") else {
        return Vec::new();
    };
    let (version, repoid) = text
        .split_once('/')
        .map_or((text.as_str(), ""), |(version, repoid)| (version, repoid));
    let (version, repoid) = (trim_js(version), trim_js(repoid));
    if version.is_empty() {
        return Vec::new();
    }
    let mut labels = vec![text_attribute("version", version)];
    if !repoid.is_empty() {
        labels.push(text_attribute("repoid", repoid));
    }
    labels
}

/// `normalizeProxmoxNativePushInPlace`: gives a node's own push the cluster's name and the
/// exporter's series beside its own, and takes away the service name that would file it
/// under a service. A batch that holds the exporter's series already keeps what it has.
/// Whether it was a native push.
pub fn normalize(resource_metrics: &mut ResourceMetrics) -> bool {
    let Some(resource) = resource_metrics.resource.as_mut() else {
        return false;
    };
    if !is_native_push(&resource.attributes) {
        return false;
    }
    if let Some(name) = cluster_name(&resource.attributes) {
        let value = AnyValue::String(name);
        match resource
            .attributes
            .iter_mut()
            .find(|attribute| attribute.key == "proxmox.cluster.name")
        {
            Some(attribute) => attribute.value = value,
            None => resource.attributes.push(KeyValue {
                key: "proxmox.cluster.name".to_string(),
                value,
            }),
        }
    }
    resource.attributes.retain(|attribute| {
        !(attribute.key == "service.name"
            && attribute_text(std::slice::from_ref(attribute), "service.name").as_deref()
                == Some(NATIVE_PUSH_SERVICE_NAME))
    });
    let has_exporter_series = resource_metrics.scope_metrics.iter().any(|scope_metrics| {
        scope_metrics
            .metrics
            .iter()
            .any(|metric| metric.name.starts_with("pve_"))
    });
    if has_exporter_series {
        return true;
    }
    let node = attribute_text(&resource.attributes, "proxmox.node");
    let version = version_labels(&resource.attributes);
    for scope_metrics in &mut resource_metrics.scope_metrics {
        let mut derived = DerivedSeries::of(scope_metrics, node.as_deref());
        if let Some(time) = derived.node_time.filter(|_| !version.is_empty()) {
            derived.add(
                "pve_version_info",
                gauge_point(NumberValue::Int(1), time, version.clone()),
            );
        }
        scope_metrics
            .metrics
            .extend(derived.points.into_iter().map(|(name, points)| OtlpMetric {
                name: name.to_string(),
                data: OtlpMetricData::Gauge(points),
                ..OtlpMetric::default()
            }));
    }
    true
}

/// `readProxmoxNativeNodeStatus`: the node a push is of, and when it says it was up.
fn node_status(resource_metrics: &ResourceMetrics) -> Option<(String, Vec<u64>)> {
    let attributes = &resource_metrics.resource.as_ref()?.attributes;
    if !is_native_push(attributes) {
        return None;
    }
    let node = attribute_text(attributes, "proxmox.node")?;
    let own_id = format!("{NODE_ID_PREFIX}{node}");
    let times: Vec<u64> = resource_metrics
        .scope_metrics
        .iter()
        .filter(|scope_metrics| !is_sibling_report(scope_metrics))
        .flat_map(|scope_metrics| &scope_metrics.metrics)
        .filter(|metric| metric.name == "pve_up")
        .flat_map(number_points)
        .filter(|point| attribute_text(&point.attributes, "id").as_deref() == Some(&own_id))
        .map(|point| point.time_unix_nano)
        .collect();
    (!times.is_empty()).then_some((node, times))
}

/// `isProxmoxSiblingReportScope`.
fn is_sibling_report(scope_metrics: &ScopeMetrics) -> bool {
    scope_metrics
        .scope
        .as_ref()
        .is_some_and(|scope| scope.name == SIBLING_REPORT_SCOPE_NAME)
}

/// `splitProxmoxSiblingInfoWeights`: each silent node's share of `pve_node_info` a
/// reporter sends, so the reporters' shares add up to one a node.
fn sibling_weights(silent_nodes: &[String], reporter_count: usize) -> Vec<(&str, f64)> {
    if silent_nodes.is_empty() || reporter_count < 1 {
        return Vec::new();
    }
    let total = (silent_nodes.len() * WEIGHT_UNITS_PER_NODE).div_ceil(reporter_count);
    let base = total / silent_nodes.len();
    let remainder = total - base * silent_nodes.len();
    silent_nodes
        .iter()
        .enumerate()
        .map(|(index, node)| {
            let units = base + usize::from(index < remainder);
            // Far below f64's exact integers.
            #[allow(clippy::cast_precision_loss)]
            (node.as_str(), units as f64 / WEIGHT_UNITS_PER_NODE as f64)
        })
        .collect()
}

/// `appendProxmoxSiblingReportsInPlace`: the silent nodes as down, beside the push of a
/// node that is up.
fn append_sibling_reports(
    resource_metrics: &mut ResourceMetrics,
    silent_nodes: &[String],
    reporter_count: usize,
    times: &[u64],
) {
    if silent_nodes.is_empty()
        || times.is_empty()
        || resource_metrics.scope_metrics.iter().any(is_sibling_report)
    {
        return;
    }
    let inferred = text_attribute(INFERRED_ATTRIBUTE, INFERRED_NOT_REPORTING);
    let mut up_points = Vec::new();
    let mut info_points = Vec::new();
    for (node, weight) in sibling_weights(silent_nodes, reporter_count) {
        let Some(identity) = Identity::of(NativeScope::Node, &[], Some(node)) else {
            continue;
        };
        for time in times {
            let mut up_labels = identity.attributes();
            up_labels.push(inferred.clone());
            up_points.push(gauge_point(NumberValue::Int(0), *time, up_labels));
            let mut info_labels = identity.attributes();
            info_labels.extend(identity.labels.iter().cloned());
            info_labels.push(inferred.clone());
            info_points.push(gauge_point(NumberValue::Double(weight), *time, info_labels));
        }
    }
    if up_points.is_empty() {
        return;
    }
    let metric = |name: &str, points: Vec<NumberDataPoint>| OtlpMetric {
        name: name.to_string(),
        data: OtlpMetricData::Gauge(points),
        ..OtlpMetric::default()
    };
    resource_metrics.scope_metrics.push(ScopeMetrics {
        scope: Some(InstrumentationScope {
            name: SIBLING_REPORT_SCOPE_NAME.to_string(),
            version: "1".to_string(),
            ..InstrumentationScope::default()
        }),
        metrics: vec![
            metric("pve_up", up_points),
            metric("pve_node_info", info_points),
        ],
        ..ScopeMetrics::default()
    });
}

// --- which nodes are silent ---

/// `PROXMOX_NODE_SILENCE_MS`: a node not heard for this long is silent.
pub const NODE_SILENCE_MS: i64 = 120_000;

/// `PROXMOX_MONITOR_WINDOW_MS`: while nobody is established, a node marked silent within
/// this long stays silent.
const MONITOR_WINDOW_MS: i64 = 5 * 60_000;

/// `PROXMOX_NODE_STREAK_GAP_MS`: a node's pushes further apart than this start its streak
/// again.
const NODE_STREAK_GAP_MS: i64 = 60_000;

const LIVENESS_NAMESPACE: &str = "proxmox-native-node-live";
const ROSTER_CACHE_TTL: Duration = Duration::from_secs(30);

/// How long a node has pushed without a gap, and when it last did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeLiveness {
    /// `streakStartMs`.
    pub streak_start_ms: i64,
    /// `lastPushMs`.
    pub last_push_ms: i64,
}

impl NodeLiveness {
    /// `parseProxmoxNodeLiveness`.
    fn parse(text: &str) -> Option<Self> {
        let (start, last) = text.split_once(',')?;
        let streak_start_ms = start.trim().parse().ok()?;
        let last_push_ms = last.split(',').next()?.trim().parse().ok()?;
        (streak_start_ms <= last_push_ms).then_some(Self {
            streak_start_ms,
            last_push_ms,
        })
    }

    fn text(self) -> String {
        format!("{},{}", self.streak_start_ms, self.last_push_ms)
    }

    /// `nextProxmoxNodeLiveness`.
    fn after_push(previous: Option<Self>, now_ms: i64) -> Self {
        match previous {
            Some(previous) if now_ms - previous.last_push_ms <= NODE_STREAK_GAP_MS => Self {
                streak_start_ms: previous.streak_start_ms,
                last_push_ms: previous.last_push_ms.max(now_ms),
            },
            _ => Self {
                streak_start_ms: now_ms,
                last_push_ms: now_ms,
            },
        }
    }

    /// `isAliveProxmoxNode`.
    fn is_alive(self, now_ms: i64) -> bool {
        now_ms - self.last_push_ms <= NODE_SILENCE_MS
    }

    /// `isEligibleProxmoxReporter`: heard without a gap for as long as silence takes, so
    /// what it did not hear of its siblings means something.
    fn is_established(self, now_ms: i64) -> bool {
        now_ms - self.last_push_ms <= NODE_STREAK_GAP_MS
            && now_ms - self.streak_start_ms >= NODE_SILENCE_MS
    }
}

/// A node of the cluster's inventory (`ProxmoxRosterNode`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RosterNode {
    /// `nodeName`.
    pub name: String,
    /// `lastSeenAt`.
    pub last_seen_at: DateTime<Utc>,
    /// `isUp`.
    pub is_up: Option<bool>,
    /// `notReportingMarkedAt`.
    pub not_reporting_marked_at: Option<DateTime<Utc>>,
}

/// What [`decide_silent_nodes`] reads.
#[derive(Debug, Clone, Copy)]
pub struct SilenceQuestion<'a> {
    /// The node whose push this is.
    pub self_node: &'a str,
    /// When that push says it was taken.
    pub reporter_time_ms: i64,
    /// Now.
    pub now_ms: i64,
    /// The cluster's nodes, as its inventory holds them.
    pub roster: &'a [RosterNode],
    /// What is known of each node's pushes.
    pub liveness: &'a BTreeMap<String, NodeLiveness>,
    /// When the roster was read.
    pub roster_read_at_ms: i64,
}

/// `decideProxmoxSilentNodes`: the silent nodes a push reports, sorted, and how many nodes
/// report them.
pub fn decide_silent_nodes(question: &SilenceQuestion<'_>) -> Option<(Vec<String>, usize)> {
    let alive = |name: &str| {
        question
            .liveness
            .get(name)
            .is_some_and(|liveness| liveness.is_alive(question.now_ms))
    };
    if !alive(question.self_node) {
        return None;
    }
    let mut nodes: BTreeMap<&str, Option<&RosterNode>> = question
        .roster
        .iter()
        .map(|node| (node.name.as_str(), Some(node)))
        .collect();
    nodes.entry(question.self_node).or_insert(None);
    if nodes.len() < 2 {
        return None;
    }
    let silent_before_ms = question.reporter_time_ms - NODE_SILENCE_MS;
    let is_established = nodes.keys().any(|name| {
        question
            .liveness
            .get(*name)
            .is_some_and(|liveness| liveness.is_established(question.now_ms))
    });
    let silent: Vec<String> = nodes
        .iter()
        .filter_map(|(name, node)| {
            let node = (*node)?;
            let is_silent = *name != question.self_node
                && !alive(name)
                && node.last_seen_at.timestamp_millis() < silent_before_ms;
            // After a pause of the whole cluster nobody is established yet: only a node
            // marked silent just before it stays silent.
            let is_reported = is_established
                || (node.is_up == Some(false)
                    && node.not_reporting_marked_at.is_some_and(|marked_at| {
                        question.roster_read_at_ms - marked_at.timestamp_millis()
                            <= MONITOR_WINDOW_MS
                    }));
            (is_silent && is_reported).then(|| (*name).to_string())
        })
        .collect();
    if silent.is_empty() {
        return None;
    }
    let reporter_count = nodes.len() - silent.len();
    Some((silent, reporter_count))
}

/// The nodes a request's pushes found silent (`ProxmoxSilentNodeReport`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SilentNodeReport {
    /// `nodeNames`.
    pub nodes: BTreeSet<String>,
    /// `silentBefore`: a node seen since is not marked.
    pub silent_before: DateTime<Utc>,
}

/// `isProxmoxSilentNodeDetectionEnabled` (`PVE_NATIVE_NODE_SILENCE_DETECTION`).
fn is_silent_node_detection_enabled() -> bool {
    static ENABLED: LazyLock<bool> = LazyLock::new(|| {
        !EnvSource::new()
            .get_non_empty("PVE_NATIVE_NODE_SILENCE_DETECTION")
            .is_some_and(|raw| raw.trim().eq_ignore_ascii_case("false"))
    });
    *ENABLED
}

/// `getSilentNodeRetentionHours` (`PVE_SILENT_NODE_RETENTION_HOURS`): how long a node that
/// stopped pushing stays on the cluster's roster.
fn silent_node_retention_hours() -> i64 {
    static HOURS: LazyLock<i64> = LazyLock::new(|| {
        EnvSource::new()
            .get_non_empty("PVE_SILENT_NODE_RETENTION_HOURS")
            .and_then(|raw| super::js::js_parse_int(&raw))
            .filter(|hours| *hours >= 1.0 && *hours <= 1_000_000.0)
            // In range, checked above.
            .map_or(7 * 24, |hours| hours as i64)
    });
    *HOURS
}

/// `getNodeRoster`: the cluster's nodes seen within the retention.
async fn read_roster(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
) -> Result<Vec<RosterNode>, InventoryWriteError> {
    let rows = sqlx::query(
        r#"SELECT "externalId", "lastSeenAt", "isUp", "notReportingMarkedAt"
           FROM "ProxmoxResource"
           WHERE "projectId" = $1 AND "proxmoxClusterId" = $2
             AND "kind" = 'Node' AND "deletedAt" IS NULL AND "lastSeenAt" >= $3"#,
    )
    .bind(parse_id(project_id)?)
    .bind(parse_id(cluster_id)?)
    .bind(Utc::now() - ChronoDuration::hours(silent_node_retention_hours()))
    .fetch_all(pool)
    .await?;
    let mut roster = Vec::with_capacity(rows.len());
    for row in rows {
        let external_id: String = row.try_get("externalId")?;
        if let Some(name) = external_id
            .strip_prefix(NODE_ID_PREFIX)
            .filter(|name| !name.is_empty())
        {
            roster.push(RosterNode {
                name: name.to_string(),
                last_seen_at: row.try_get("lastSeenAt")?,
                is_up: row.try_get("isUp")?,
                not_reporting_marked_at: row.try_get("notReportingMarkedAt")?,
            });
        }
    }
    Ok(roster)
}

type CachedRoster = (Vec<RosterNode>, i64);
static ROSTERS: LazyLock<Mutex<TtlCache<CachedRoster>>> =
    LazyLock::new(|| Mutex::new(TtlCache::new(5_000)));

/// `clearProxmoxNodeRosterCache`, for tests.
pub fn clear_roster_cache() {
    ROSTERS.lock().clear();
}

/// `recordProxmoxNodePushAndFindSilentNodes`: keeps this node's push, and the siblings it
/// finds silent. Without Valkey nothing is known of the siblings, so nothing is said.
async fn record_push_and_find_silent_nodes(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    self_node: &str,
    reporter_time_ms: i64,
) -> Result<Option<(Vec<String>, usize)>, InventoryWriteError> {
    let Some(valkey) = heartbeat::valkey() else {
        return Ok(None);
    };
    let now_ms = Utc::now().timestamp_millis();
    let key = |node: &str| format!("{LIVENESS_NAMESPACE}-{project_id}:{cluster_id}:{node}");
    let Ok(previous) = valkey.get(&key(self_node)).await else {
        return Ok(None);
    };
    let current =
        NodeLiveness::after_push(previous.as_deref().and_then(NodeLiveness::parse), now_ms);
    let kept_for = Duration::from_millis(NODE_SILENCE_MS.unsigned_abs());
    if valkey
        .set(&key(self_node), current.text(), kept_for)
        .await
        .is_err()
    {
        return Ok(None);
    }
    let roster_key = format!("{project_id}:{cluster_id}");
    let cached = ROSTERS.lock().get(&roster_key, Instant::now());
    let (roster, roster_read_at_ms) = match cached {
        Some(cached) => cached,
        None => {
            let read = (read_roster(pool, project_id, cluster_id).await?, now_ms);
            ROSTERS
                .lock()
                .set(&roster_key, read.clone(), ROSTER_CACHE_TTL, Instant::now());
            read
        }
    };
    if !roster.iter().any(|node| node.name != self_node) {
        return Ok(None);
    }
    let mut liveness = BTreeMap::from([(self_node.to_string(), current)]);
    for node in roster.iter().filter(|node| node.name != self_node) {
        let Ok(text) = valkey.get(&key(&node.name)).await else {
            return Ok(None);
        };
        if let Some(known) = text.as_deref().and_then(NodeLiveness::parse) {
            liveness.insert(node.name.clone(), known);
        }
    }
    Ok(decide_silent_nodes(&SilenceQuestion {
        self_node,
        reporter_time_ms,
        now_ms,
        roster: &roster,
        liveness: &liveness,
        roster_read_at_ms,
    }))
}

/// `appendProxmoxSilentNodeReports`: what a node's push says of its silent siblings, added
/// to the push before its rows are made, and to `reports` for the inventory.
pub async fn append_silent_node_reports(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    resource_metrics: &mut ResourceMetrics,
    reports: &mut BTreeMap<String, SilentNodeReport>,
) {
    if !is_silent_node_detection_enabled() {
        return;
    }
    let Some((node, times)) = node_status(resource_metrics) else {
        return;
    };
    let reporter_time_ms = times
        .iter()
        .filter(|time| **time > 0)
        .min()
        .and_then(|time| i64::try_from(time / 1_000_000).ok())
        .unwrap_or_else(|| Utc::now().timestamp_millis());
    let found =
        record_push_and_find_silent_nodes(pool, project_id, cluster_id, &node, reporter_time_ms)
            .await;
    let (silent_nodes, reporter_count) = match found {
        Ok(Some(found)) => found,
        Ok(None) => return,
        Err(err) => {
            tracing::warn!("Proxmox silent-node report failed for cluster {cluster_id}: {err}");
            return;
        }
    };
    append_sibling_reports(resource_metrics, &silent_nodes, reporter_count, &times);
    let silent_before = DateTime::<Utc>::from_timestamp_millis(reporter_time_ms - NODE_SILENCE_MS)
        .unwrap_or_default();
    reports
        .entry(cluster_id.to_string())
        .and_modify(|report| {
            report.nodes.extend(silent_nodes.iter().cloned());
            report.silent_before = report.silent_before.min(silent_before);
        })
        .or_insert_with(|| SilentNodeReport {
            nodes: silent_nodes.iter().cloned().collect(),
            silent_before,
        });
}

/// `markProxmoxSilentNodesOffline`: the silent nodes' rows say they do not report, once a
/// half minute across every process. Never fails: a failure is logged.
pub async fn mark_silent_nodes_offline(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    report: &SilentNodeReport,
) {
    let names: Vec<&str> = report.nodes.iter().map(String::as_str).collect();
    let fence = format!(
        "proxmox-silent-node-mark-{cluster_id}:{}",
        hex::encode(Sha1::digest(names.join("\n").as_bytes()))
    );
    if heartbeat::claim_once(&fence, Duration::from_secs(30)).await == Some(false) {
        return;
    }
    let marked = async {
        let marked_at = Utc::now();
        let external_ids: Vec<String> = names
            .iter()
            .map(|name| short_text(&format!("{NODE_ID_PREFIX}{name}")))
            .collect();
        sqlx::query(
            r#"UPDATE "ProxmoxResource"
               SET "isUp" = false, "uptimeSeconds" = NULL, "isNativePush" = true,
                   "notReportingMarkedAt" = $5, "updatedAt" = now()
               WHERE "projectId" = $1 AND "proxmoxClusterId" = $2
                 AND "kind" = 'Node' AND "externalId" = ANY($3)
                 AND "deletedAt" IS NULL AND "lastSeenAt" < $4
                 AND ("isUp" IS DISTINCT FROM false
                      OR "isNativePush" IS DISTINCT FROM true
                      OR "notReportingMarkedAt" IS NULL
                      OR "notReportingMarkedAt" < $6)"#,
        )
        .bind(parse_id(project_id)?)
        .bind(parse_id(cluster_id)?)
        .bind(external_ids)
        .bind(report.silent_before)
        .bind(marked_at)
        .bind(marked_at - ChronoDuration::seconds(60))
        .execute(pool)
        .await?;
        Ok::<(), InventoryWriteError>(())
    }
    .await;
    if let Err(err) = marked {
        tracing::warn!(
            "Proxmox silent-node inventory write failed for cluster {cluster_id}: {err}"
        );
    }
}

/// `adoptProxmoxNodesAsNativePush`: the nodes an agent listed before the cluster pushed
/// itself are the push's now, so one that stops is told apart from one the agent no longer
/// sees. Once ten minutes a cluster. Never fails: a failure is logged.
pub async fn adopt_nodes(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    seen_up_to: DateTime<Utc>,
) {
    let fence = format!("proxmox-native-adopt-{cluster_id}");
    let claimed = heartbeat::claim_once(&fence, Duration::from_secs(600)).await;
    if claimed == Some(false) {
        return;
    }
    let adopted = async {
        sqlx::query(
            r#"UPDATE "ProxmoxResource" SET "isNativePush" = true
               WHERE "projectId" = $1 AND "proxmoxClusterId" = $2
                 AND "kind" = 'Node' AND "deletedAt" IS NULL
                 AND "isNativePush" IS DISTINCT FROM true AND "lastSeenAt" <= $3"#,
        )
        .bind(parse_id(project_id)?)
        .bind(parse_id(cluster_id)?)
        .bind(seen_up_to)
        .execute(pool)
        .await?;
        Ok::<(), InventoryWriteError>(())
    }
    .await;
    if let Err(err) = adopted {
        if claimed == Some(true) {
            heartbeat::release_claim(&fence).await;
        }
        tracing::warn!("Proxmox native-push node adoption failed for cluster {cluster_id}: {err}");
    }
}
