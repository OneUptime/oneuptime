//! The Kubernetes inventory's metric mirrors (Node's `bufferKubernetesSnapshotMetric`
//! and `flushKubernetesSnapshotBuffers`): the latest CPU and memory of each pod, node
//! and container, each claim's volume usage and each node's disks, read off the
//! agent's metrics as they arrive - before pipeline rules, which decide what is kept
//! in ClickHouse, not what the cluster holds - and written onto the inventory rows
//! once per throttle window.

use crate::container_stats_percent_unit::stored_unit;
use crate::inventory::kubernetes::store::{
    self, ContainerLatestMetric, ImageFs, NodeFilesystem, ResourceLatestMetric, VolumeStats,
};
use crate::inventory::snapshot_throttle::{compute_fingerprint, FingerprintPart, SnapshotThrottle};
use crate::otlp_codec::{AnyValue, KeyValue, NumberValue, OtlpMetricData, ResourceMetrics};
use chrono::{DateTime, Utc};
use parking_lot::Mutex;
use sqlx::PgPool;
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

/// `k8s.node.allocatable_cpu`: a node's allocatable cores.
pub const K8S_NODE_ALLOCATABLE_CPU_METRIC: &str = "k8s.node.allocatable_cpu";
/// `k8s.node.allocatable_memory`: a node's allocatable bytes.
pub const K8S_NODE_ALLOCATABLE_MEMORY_METRIC: &str = "k8s.node.allocatable_memory";
/// A claim's volume capacity.
pub const K8S_VOLUME_CAPACITY_METRIC: &str = "k8s.volume.capacity";
/// A claim's volume free bytes.
pub const K8S_VOLUME_AVAILABLE_METRIC: &str = "k8s.volume.available";
/// A claim's volume inodes.
pub const K8S_VOLUME_INODES_METRIC: &str = "k8s.volume.inodes";
/// A claim's volume free inodes.
pub const K8S_VOLUME_INODES_FREE_METRIC: &str = "k8s.volume.inodes.free";
/// A node's root filesystem capacity.
pub const K8S_NODE_FS_CAPACITY_METRIC: &str = "k8s.node.filesystem.capacity";
/// A node's root filesystem free bytes.
pub const K8S_NODE_FS_AVAILABLE_METRIC: &str = "k8s.node.filesystem.available";
/// The filesystem a node's container images are on: its capacity.
pub const K8S_CONTAINER_FS_CAPACITY_METRIC: &str = "container.filesystem.capacity";
/// The filesystem a node's container images are on: its free bytes.
pub const K8S_CONTAINER_FS_AVAILABLE_METRIC: &str = "container.filesystem.available";

const NODE_FILESYSTEM_METRIC_NAMES: [&str; 4] = [
    K8S_NODE_FS_CAPACITY_METRIC,
    K8S_NODE_FS_AVAILABLE_METRIC,
    K8S_CONTAINER_FS_CAPACITY_METRIC,
    K8S_CONTAINER_FS_AVAILABLE_METRIC,
];

/// `K8S_SNAPSHOT_METRIC_NAMES`: the metrics mirrored onto the inventory.
pub const K8S_SNAPSHOT_METRIC_NAMES: [&str; 16] = [
    "k8s.pod.cpu.utilization",
    "k8s.pod.memory.usage",
    "k8s.node.cpu.utilization",
    "k8s.node.memory.usage",
    "container.cpu.utilization",
    "container.memory.usage",
    K8S_NODE_ALLOCATABLE_CPU_METRIC,
    K8S_NODE_ALLOCATABLE_MEMORY_METRIC,
    K8S_VOLUME_CAPACITY_METRIC,
    K8S_VOLUME_AVAILABLE_METRIC,
    K8S_VOLUME_INODES_METRIC,
    K8S_VOLUME_INODES_FREE_METRIC,
    K8S_NODE_FS_CAPACITY_METRIC,
    K8S_NODE_FS_AVAILABLE_METRIC,
    K8S_CONTAINER_FS_CAPACITY_METRIC,
    K8S_CONTAINER_FS_AVAILABLE_METRIC,
];

/// `NODE_ALLOCATABLE_TTL_MS`: how long a node's allocatable reading converts usage.
pub const NODE_ALLOCATABLE_TTL_MS: i64 = 30 * 60 * 1000;

/// `KUBERNETES_IMAGE_FS_DIFFERENCE_SHARE`.
const IMAGE_FS_DIFFERENCE_SHARE: f64 = 0.01;

/// `isSeparateKubernetesImageFs`: whether a node's images are on a disk of their own,
/// by one scrape's readings of both (`None` when it cannot tell).
fn is_separate_image_fs(
    root_capacity: f64,
    root_available: f64,
    image_capacity: f64,
    image_available: f64,
) -> Option<bool> {
    if root_capacity <= 0.0 || image_capacity <= 0.0 {
        return None;
    }
    #[allow(clippy::float_cmp)]
    if root_capacity != image_capacity {
        return Some(true);
    }
    Some((root_available - image_available).abs() > root_capacity * IMAGE_FS_DIFFERENCE_SHARE)
}

/// Each cluster's nodes' allocatable readings, by node: `(value, read at ms)`.
#[derive(Debug, Default)]
struct Allocatable {
    by_cluster: HashMap<String, HashMap<String, (f64, i64)>>,
}

impl Allocatable {
    /// `updateNodeAllocatable*`.
    fn update(&mut self, cluster_id: &str, node_name: &str, value: f64, at_ms: i64) {
        if node_name.is_empty() || !value.is_finite() || value <= 0.0 {
            return;
        }
        self.by_cluster
            .entry(cluster_id.to_string())
            .or_default()
            .insert(node_name.to_string(), (value, at_ms));
    }

    /// `lookupNodeAllocatable*`: the node's own reading while fresh, else the mean of
    /// the cluster's fresh readings, else `0`.
    fn lookup(&self, cluster_id: &str, node_name: &str, now_ms: i64) -> f64 {
        let Some(by_node) = self.by_cluster.get(cluster_id) else {
            return 0.0;
        };
        if !node_name.is_empty() {
            if let Some((value, at)) = by_node.get(node_name) {
                if now_ms - at <= NODE_ALLOCATABLE_TTL_MS {
                    return *value;
                }
            }
        }
        let fresh: Vec<f64> = by_node
            .values()
            .filter(|(_, at)| now_ms - at <= NODE_ALLOCATABLE_TTL_MS)
            .map(|(value, _)| *value)
            .collect();
        if fresh.is_empty() {
            return 0.0;
        }
        #[allow(clippy::cast_precision_loss)]
        let count = fresh.len() as f64;
        fresh.iter().sum::<f64>() / count
    }
}

static NODE_ALLOCATABLE_CPU: LazyLock<Mutex<Allocatable>> =
    LazyLock::new(|| Mutex::new(Allocatable::default()));
static NODE_ALLOCATABLE_MEMORY: LazyLock<Mutex<Allocatable>> =
    LazyLock::new(|| Mutex::new(Allocatable::default()));

/// `cpuCoresToPercent`: cores as a percent of the node's allocatable cores (a reading
/// already in `%` as it came), or `None` while no node's allocatable is known.
fn cpu_cores_to_percent(
    raw: f64,
    unit: Option<&str>,
    cluster_id: &str,
    node_name: &str,
    now_ms: i64,
) -> Option<f64> {
    if crate::pipelines::trim_js(unit.unwrap_or_default()) == "%" {
        return Some(raw);
    }
    let cores = NODE_ALLOCATABLE_CPU
        .lock()
        .lookup(cluster_id, node_name, now_ms);
    (cores > 0.0).then(|| raw / cores * 100.0)
}

/// `memoryBytesToPercent`.
fn memory_bytes_to_percent(
    raw: f64,
    cluster_id: &str,
    node_name: &str,
    now_ms: i64,
) -> Option<f64> {
    let bytes = NODE_ALLOCATABLE_MEMORY
        .lock()
        .lookup(cluster_id, node_name, now_ms);
    (bytes > 0.0).then(|| raw / bytes * 100.0)
}

/// A whole number of a reading, as JavaScript's `Math.trunc` keeps it, held as a
/// bigint column holds it.
#[allow(clippy::cast_possible_truncation)]
fn trunc(value: f64) -> i64 {
    value.trunc() as i64
}

/// A resource's string attribute, as Node's flattened `resource.*` read it (the last
/// of that key; anything but a string reads as `""`).
fn resource_string<'a>(attributes: &'a [KeyValue], key: &str) -> &'a str {
    attributes
        .iter()
        .rev()
        .find(|attribute| attribute.key == key)
        .map_or("", |attribute| match &attribute.value {
            AnyValue::String(value) => value.as_str(),
            _ => "",
        })
}

/// A point's time, to the millisecond as Node's `Date` held it; one without a time is
/// read as when it arrived.
fn point_time(time_unix_nano: u64, received_at: DateTime<Utc>) -> DateTime<Utc> {
    if time_unix_nano == 0 {
        return received_at;
    }
    i64::try_from(time_unix_nano / 1_000_000)
        .ok()
        .and_then(DateTime::<Utc>::from_timestamp_millis)
        .unwrap_or(received_at)
}

/// One reading of a node's filesystems, and when it was taken.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Reading {
    value: i64,
    at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq)]
struct VolumeClaimEntry {
    namespace_key: String,
    claim_name: String,
    capacity: Option<Reading>,
    available: Option<Reading>,
    inodes: Option<Reading>,
    inodes_free: Option<Reading>,
    observed_at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq)]
struct NodeFilesystemEntry {
    node_name: String,
    root_capacity: Option<Reading>,
    root_available: Option<Reading>,
    image_capacity: Option<Reading>,
    image_available: Option<Reading>,
    observed_at: DateTime<Utc>,
}

/// `toNodeFilesystem`: a node's latest disks; its image disk is told apart only by
/// readings of both disks from the same scrape.
fn to_node_filesystem(entry: NodeFilesystemEntry) -> NodeFilesystem {
    let mut image_fs = ImageFs::Unknown;
    if let (
        Some(root_capacity),
        Some(root_available),
        Some(image_capacity),
        Some(image_available),
    ) = (
        entry.root_capacity,
        entry.root_available,
        entry.image_capacity,
        entry.image_available,
    ) {
        if root_capacity.at == image_capacity.at && root_available.at == image_available.at {
            #[allow(clippy::cast_precision_loss)]
            match is_separate_image_fs(
                root_capacity.value as f64,
                root_available.value as f64,
                image_capacity.value as f64,
                image_available.value as f64,
            ) {
                Some(true) => {
                    image_fs = ImageFs::Separate {
                        capacity_bytes: image_capacity.value,
                        available_bytes: image_available.value,
                    };
                }
                Some(false) => image_fs = ImageFs::Same,
                None => {}
            }
        }
    }
    NodeFilesystem {
        name: entry.node_name,
        capacity_bytes: entry.root_capacity.map(|reading| reading.value),
        available_bytes: entry.root_available.map(|reading| reading.value),
        image_fs,
        observed_at: entry.observed_at,
    }
}

/// What one metrics request says of each cluster's inventory, by cluster id.
#[derive(Debug, Default)]
pub struct KubernetesMetricBatch {
    resources: BTreeMap<String, BTreeMap<String, ResourceLatestMetric>>,
    containers: BTreeMap<String, BTreeMap<String, ContainerLatestMetric>>,
    volume_claims: BTreeMap<String, BTreeMap<String, VolumeClaimEntry>>,
    node_filesystems: BTreeMap<String, BTreeMap<String, NodeFilesystemEntry>>,
}

/// One point, as `bufferKubernetesSnapshotMetric` reads it.
struct Point<'a> {
    cluster_id: &'a str,
    metric_name: &'a str,
    unit: Option<&'a str>,
    raw: f64,
    observed_at: DateTime<Utc>,
}

impl KubernetesMetricBatch {
    /// Whether the batch holds nothing to write.
    pub fn is_empty(&self) -> bool {
        self.resources.is_empty()
            && self.containers.is_empty()
            && self.volume_claims.is_empty()
            && self.node_filesystems.is_empty()
    }

    /// Reads one resource's metrics into its cluster's mirrors. `volume_claim` is the
    /// claim the ingest stamped on a volume's rows ([`super::volume_claims`]), which
    /// a volume's usage is written to in place of the one the resource names.
    pub fn observe(
        &mut self,
        cluster_id: &str,
        resource_metrics: &ResourceMetrics,
        volume_claim: Option<&str>,
        received_at: DateTime<Utc>,
    ) {
        let attributes = resource_metrics
            .resource
            .as_ref()
            .map_or(&[][..], |resource| resource.attributes.as_slice());
        for scope_metrics in &resource_metrics.scope_metrics {
            let scope_name = scope_metrics
                .scope
                .as_ref()
                .map(|scope| scope.name.as_str());
            for metric in &scope_metrics.metrics {
                let metric_name = metric.name.to_lowercase();
                if !K8S_SNAPSHOT_METRIC_NAMES.contains(&metric_name.as_str()) {
                    continue;
                }
                let unit = stored_unit(scope_name, &metric_name, Some(metric.unit.as_str()));
                let points = match &metric.data {
                    OtlpMetricData::Gauge(points) => points,
                    OtlpMetricData::Sum { data_points, .. } => data_points,
                    _ => continue,
                };
                for point in points {
                    let raw = match point.value {
                        Some(NumberValue::Double(value)) if value.is_finite() => value,
                        #[allow(clippy::cast_precision_loss)]
                        Some(NumberValue::Int(value)) => value as f64,
                        _ => continue,
                    };
                    self.observe_point(
                        &Point {
                            cluster_id,
                            metric_name: &metric_name,
                            unit,
                            raw,
                            observed_at: point_time(point.time_unix_nano, received_at),
                        },
                        attributes,
                        volume_claim,
                    );
                }
            }
        }
    }

    fn observe_point(
        &mut self,
        point: &Point<'_>,
        attributes: &[KeyValue],
        volume_claim: Option<&str>,
    ) {
        let read = |key: &str| resource_string(attributes, key);
        let namespace = read("k8s.namespace.name");
        let node_name = read("k8s.node.name");
        let now_ms = Utc::now().timestamp_millis();
        let name = point.metric_name;

        if name == K8S_NODE_ALLOCATABLE_CPU_METRIC {
            NODE_ALLOCATABLE_CPU
                .lock()
                .update(point.cluster_id, node_name, point.raw, now_ms);
            return;
        }
        if name == K8S_NODE_ALLOCATABLE_MEMORY_METRIC {
            NODE_ALLOCATABLE_MEMORY
                .lock()
                .update(point.cluster_id, node_name, point.raw, now_ms);
            return;
        }
        if NODE_FILESYSTEM_METRIC_NAMES.contains(&name) {
            if !node_name.is_empty() {
                self.fold_node_filesystem(point, node_name);
            }
            return;
        }
        if name.starts_with("k8s.volume.") {
            let claim_name = volume_claim.unwrap_or_else(|| read("k8s.persistentvolumeclaim.name"));
            if !claim_name.is_empty() && !namespace.is_empty() {
                self.fold_volume_claim(point, namespace, claim_name);
            }
            return;
        }

        let is_cpu = name.ends_with(".cpu.utilization");
        let is_memory = name.ends_with(".memory.usage");
        let cpu_percent = || {
            is_cpu
                .then(|| {
                    cpu_cores_to_percent(point.raw, point.unit, point.cluster_id, node_name, now_ms)
                })
                .flatten()
        };
        let memory_bytes = is_memory.then(|| trunc(point.raw).max(0));
        let memory_percent = || {
            (is_memory && point.raw >= 0.0)
                .then(|| memory_bytes_to_percent(point.raw, point.cluster_id, node_name, now_ms))
                .flatten()
        };

        if name.starts_with("container.") {
            let pod_name = read("k8s.pod.name");
            let container_name = read("k8s.container.name");
            if pod_name.is_empty() || container_name.is_empty() {
                return;
            }
            self.fold_container(
                ContainerLatestMetric {
                    pod_namespace_key: namespace.to_string(),
                    pod_name: pod_name.to_string(),
                    name: container_name.to_string(),
                    cpu_percent: cpu_percent(),
                    memory_bytes,
                    observed_at: point.observed_at,
                },
                point.cluster_id,
            );
            return;
        }
        if name.starts_with("k8s.pod.") {
            let pod_name = read("k8s.pod.name");
            if pod_name.is_empty() {
                return;
            }
            let deployment = read("k8s.deployment.name");
            let cron_job = read("k8s.cronjob.name");
            self.fold_resource(
                ResourceLatestMetric {
                    kind: "Pod".to_string(),
                    namespace_key: namespace.to_string(),
                    name: pod_name.to_string(),
                    cpu_percent: cpu_percent(),
                    memory_bytes,
                    memory_percent: memory_percent(),
                    observed_at: point.observed_at,
                    controller_deployment_name: (!deployment.is_empty())
                        .then(|| deployment.to_string()),
                    controller_cron_job_name: (!cron_job.is_empty()).then(|| cron_job.to_string()),
                },
                point.cluster_id,
            );
            return;
        }
        if name.starts_with("k8s.node.") && !node_name.is_empty() {
            self.fold_resource(
                ResourceLatestMetric {
                    kind: "Node".to_string(),
                    // Nodes are cluster-scoped.
                    namespace_key: String::new(),
                    name: node_name.to_string(),
                    cpu_percent: cpu_percent(),
                    memory_bytes,
                    memory_percent: memory_percent(),
                    observed_at: point.observed_at,
                    controller_deployment_name: None,
                    controller_cron_job_name: None,
                },
                point.cluster_id,
            );
        }
    }

    /// `foldResourceSnapshot`: each reading the latest of its own; the controller
    /// names the first said.
    fn fold_resource(&mut self, incoming: ResourceLatestMetric, cluster_id: &str) {
        let by_key = self.resources.entry(cluster_id.to_string()).or_default();
        let key = format!(
            "{}|{}|{}",
            incoming.kind, incoming.namespace_key, incoming.name
        );
        let Some(existing) = by_key.get_mut(&key) else {
            by_key.insert(key, incoming);
            return;
        };
        let newer = incoming.observed_at >= existing.observed_at;
        if incoming.cpu_percent.is_some() && newer {
            existing.cpu_percent = incoming.cpu_percent;
        }
        if incoming.memory_bytes.is_some() && newer {
            existing.memory_bytes = incoming.memory_bytes;
        }
        if incoming.memory_percent.is_some() && newer {
            existing.memory_percent = incoming.memory_percent;
        }
        if incoming.observed_at > existing.observed_at {
            existing.observed_at = incoming.observed_at;
        }
        if existing.controller_deployment_name.is_none() {
            existing.controller_deployment_name = incoming.controller_deployment_name;
        }
        if existing.controller_cron_job_name.is_none() {
            existing.controller_cron_job_name = incoming.controller_cron_job_name;
        }
    }

    /// `foldContainerSnapshot`.
    fn fold_container(&mut self, incoming: ContainerLatestMetric, cluster_id: &str) {
        let by_key = self.containers.entry(cluster_id.to_string()).or_default();
        let key = format!(
            "{}|{}|{}",
            incoming.pod_namespace_key, incoming.pod_name, incoming.name
        );
        let Some(existing) = by_key.get_mut(&key) else {
            by_key.insert(key, incoming);
            return;
        };
        let newer = incoming.observed_at >= existing.observed_at;
        if incoming.cpu_percent.is_some() && newer {
            existing.cpu_percent = incoming.cpu_percent;
        }
        if incoming.memory_bytes.is_some() && newer {
            existing.memory_bytes = incoming.memory_bytes;
        }
        if incoming.observed_at > existing.observed_at {
            existing.observed_at = incoming.observed_at;
        }
    }

    /// `foldVolumeClaimSnapshot`: each of the four readings the latest of its own.
    fn fold_volume_claim(&mut self, point: &Point<'_>, namespace: &str, claim_name: &str) {
        if !point.raw.is_finite() || point.raw < 0.0 {
            return;
        }
        let by_key = self
            .volume_claims
            .entry(point.cluster_id.to_string())
            .or_default();
        let entry = by_key
            .entry(format!("{namespace}|{claim_name}"))
            .or_insert_with(|| VolumeClaimEntry {
                namespace_key: namespace.to_string(),
                claim_name: claim_name.to_string(),
                capacity: None,
                available: None,
                inodes: None,
                inodes_free: None,
                observed_at: point.observed_at,
            });
        let reading = match point.metric_name {
            K8S_VOLUME_CAPACITY_METRIC => &mut entry.capacity,
            K8S_VOLUME_AVAILABLE_METRIC => &mut entry.available,
            K8S_VOLUME_INODES_METRIC => &mut entry.inodes,
            K8S_VOLUME_INODES_FREE_METRIC => &mut entry.inodes_free,
            _ => return,
        };
        if reading.is_none_or(|current| point.observed_at >= current.at) {
            *reading = Some(Reading {
                value: trunc(point.raw),
                at: point.observed_at,
            });
        }
        if point.observed_at > entry.observed_at {
            entry.observed_at = point.observed_at;
        }
    }

    /// `foldNodeFilesystemSnapshot`.
    fn fold_node_filesystem(&mut self, point: &Point<'_>, node_name: &str) {
        if !point.raw.is_finite() || point.raw < 0.0 {
            return;
        }
        let by_node = self
            .node_filesystems
            .entry(point.cluster_id.to_string())
            .or_default();
        let entry = by_node
            .entry(node_name.to_string())
            .or_insert_with(|| NodeFilesystemEntry {
                node_name: node_name.to_string(),
                root_capacity: None,
                root_available: None,
                image_capacity: None,
                image_available: None,
                observed_at: point.observed_at,
            });
        let reading = match point.metric_name {
            K8S_NODE_FS_CAPACITY_METRIC => &mut entry.root_capacity,
            K8S_NODE_FS_AVAILABLE_METRIC => &mut entry.root_available,
            K8S_CONTAINER_FS_CAPACITY_METRIC => &mut entry.image_capacity,
            K8S_CONTAINER_FS_AVAILABLE_METRIC => &mut entry.image_available,
            _ => return,
        };
        if reading.is_none_or(|current| point.observed_at >= current.at) {
            *reading = Some(Reading {
                value: trunc(point.raw),
                at: point.observed_at,
            });
        }
        if point.observed_at > entry.observed_at {
            entry.observed_at = point.observed_at;
        }
    }

    /// Writes each cluster's mirrors, those the throttle finds due. A failed write is
    /// logged and its claims let go, so the next batch writes it again.
    pub async fn flush(self, pool: &PgPool, project_id: &str) {
        let throttle = SnapshotThrottle::global();

        for (cluster_id, by_key) in self.resources {
            let selection = throttle
                .filter_due(
                    "k8s-resource",
                    by_key.into_values().collect(),
                    |e: &ResourceLatestMetric| {
                        format!("{cluster_id}:{}:{}:{}", e.kind, e.namespace_key, e.name)
                    },
                    |e: &ResourceLatestMetric| {
                        compute_fingerprint(&[
                            FingerprintPart::from(e.controller_deployment_name.as_deref()),
                            FingerprintPart::from(e.controller_cron_job_name.as_deref()),
                        ])
                    },
                )
                .await;
            if selection.due.is_empty() {
                continue;
            }
            match store::update_latest_metrics(pool, project_id, &cluster_id, &selection.due).await
            {
                Ok(()) => selection.commit(),
                Err(err) => {
                    selection.release().await;
                    tracing::warn!(cluster_id, error = %err, "K8s snapshot writeback (resource) failed");
                }
            }
        }

        for (cluster_id, by_key) in self.containers {
            let selection = throttle
                .filter_due(
                    "k8s-container",
                    by_key.into_values().collect(),
                    |e: &ContainerLatestMetric| {
                        format!(
                            "{cluster_id}:{}:{}:{}",
                            e.pod_namespace_key, e.pod_name, e.name
                        )
                    },
                    |_: &ContainerLatestMetric| "1".to_string(),
                )
                .await;
            if selection.due.is_empty() {
                continue;
            }
            match store::update_container_latest_metrics(
                pool,
                project_id,
                &cluster_id,
                &selection.due,
            )
            .await
            {
                Ok(()) => selection.commit(),
                Err(err) => {
                    selection.release().await;
                    tracing::warn!(cluster_id, error = %err, "K8s snapshot writeback (container) failed");
                }
            }
        }

        for (cluster_id, by_key) in self.volume_claims {
            let selection = throttle
                .filter_due(
                    "k8s-volume-claim",
                    by_key.into_values().collect(),
                    |e: &VolumeClaimEntry| {
                        format!("{cluster_id}:{}:{}", e.namespace_key, e.claim_name)
                    },
                    |_: &VolumeClaimEntry| "1".to_string(),
                )
                .await;
            if selection.due.is_empty() {
                continue;
            }
            let volumes: Vec<VolumeStats> = selection
                .due
                .iter()
                .map(|e| VolumeStats {
                    namespace_key: e.namespace_key.clone(),
                    name: e.claim_name.clone(),
                    capacity_bytes: e.capacity.map(|r| r.value),
                    available_bytes: e.available.map(|r| r.value),
                    inodes: e.inodes.map(|r| r.value),
                    inodes_free: e.inodes_free.map(|r| r.value),
                    observed_at: e.observed_at,
                })
                .collect();
            match store::update_latest_volume_stats(pool, project_id, &cluster_id, &volumes).await {
                Ok(()) => selection.commit(),
                Err(err) => {
                    selection.release().await;
                    tracing::warn!(cluster_id, error = %err, "K8s snapshot writeback (volume claim) failed");
                }
            }
        }

        for (cluster_id, by_node) in self.node_filesystems {
            let nodes: Vec<NodeFilesystem> =
                by_node.into_values().map(to_node_filesystem).collect();
            let selection = throttle
                .filter_due(
                    "k8s-node-fs",
                    nodes,
                    |node: &NodeFilesystem| format!("{cluster_id}:{}", node.name),
                    |node: &NodeFilesystem| {
                        compute_fingerprint(&[FingerprintPart::Text(node.image_fs.state())])
                    },
                )
                .await;
            if selection.due.is_empty() {
                continue;
            }
            match store::update_latest_node_filesystems(
                pool,
                project_id,
                &cluster_id,
                &selection.due,
            )
            .await
            {
                Ok(()) => selection.commit(),
                Err(err) => {
                    selection.release().await;
                    tracing::warn!(
                        cluster_id,
                        error = %err,
                        "K8s snapshot writeback (node filesystem) failed"
                    );
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::otlp_codec::{NumberDataPoint, OtlpMetric, OtlpResource, ScopeMetrics};
    use uuid::Uuid;

    fn resource(pairs: &[(&str, &str)]) -> Option<OtlpResource> {
        Some(OtlpResource {
            attributes: pairs
                .iter()
                .map(|(key, value)| KeyValue {
                    key: (*key).to_string(),
                    value: AnyValue::String((*value).to_string()),
                })
                .collect(),
            dropped_attributes_count: 0,
        })
    }

    fn gauge(name: &str, unit: &str, value: NumberValue, at_ms: u64) -> OtlpMetric {
        OtlpMetric {
            name: name.to_string(),
            description: String::new(),
            unit: unit.to_string(),
            data: OtlpMetricData::Gauge(vec![NumberDataPoint {
                time_unix_nano: at_ms * 1_000_000,
                value: Some(value),
                ..NumberDataPoint::default()
            }]),
        }
    }

    fn metrics(pairs: &[(&str, &str)], list: Vec<OtlpMetric>) -> ResourceMetrics {
        ResourceMetrics {
            resource: resource(pairs),
            scope_metrics: vec![ScopeMetrics {
                scope: None,
                metrics: list,
                schema_url: String::new(),
            }],
            schema_url: String::new(),
        }
    }

    const AT: u64 = 1_800_000_000_000;

    #[test]
    fn converts_cores_to_a_share_of_the_nodes_allocatable() {
        let cluster = "cluster-cores";
        let mut batch = KubernetesMetricBatch::default();
        let now = Utc::now();
        batch.observe(
            cluster,
            &metrics(
                &[("k8s.node.name", "node-a")],
                vec![
                    gauge(
                        K8S_NODE_ALLOCATABLE_CPU_METRIC,
                        "{cpu}",
                        NumberValue::Double(4.0),
                        AT,
                    ),
                    gauge(
                        K8S_NODE_ALLOCATABLE_MEMORY_METRIC,
                        "By",
                        NumberValue::Int(8_000),
                        AT,
                    ),
                ],
            ),
            None,
            now,
        );
        batch.observe(
            cluster,
            &metrics(
                &[
                    ("k8s.node.name", "node-a"),
                    ("k8s.namespace.name", "shop"),
                    ("k8s.pod.name", "web-0"),
                    ("k8s.deployment.name", "web"),
                ],
                vec![
                    gauge("k8s.pod.cpu.utilization", "1", NumberValue::Double(1.0), AT),
                    gauge(
                        "K8s.Pod.Memory.Usage",
                        "By",
                        NumberValue::Int(2_000),
                        AT + 5,
                    ),
                ],
            ),
            None,
            now,
        );
        let pods = &batch.resources[cluster];
        let pod = &pods["Pod|shop|web-0"];
        assert_eq!(pod.cpu_percent, Some(25.0));
        assert_eq!(pod.memory_bytes, Some(2_000));
        assert_eq!(pod.memory_percent, Some(25.0));
        assert_eq!(pod.controller_deployment_name.as_deref(), Some("web"));
        assert_eq!(
            pod.observed_at.timestamp_millis(),
            i64::try_from(AT + 5).unwrap_or(0)
        );
        // The allocatable readings themselves are no row of the inventory.
        assert_eq!(pods.len(), 1);
    }

    #[test]
    fn leaves_cpu_unknown_until_a_node_says_its_allocatable() {
        let mut batch = KubernetesMetricBatch::default();
        batch.observe(
            "cluster-unknown",
            &metrics(
                &[("k8s.node.name", "node-z")],
                vec![
                    gauge(
                        "k8s.node.cpu.utilization",
                        "1",
                        NumberValue::Double(0.5),
                        AT,
                    ),
                    gauge("k8s.node.memory.usage", "By", NumberValue::Int(-5), AT),
                ],
            ),
            None,
            Utc::now(),
        );
        let node = &batch.resources["cluster-unknown"]["Node||node-z"];
        assert_eq!(node.cpu_percent, None);
        assert_eq!(node.memory_bytes, Some(0));
        assert_eq!(node.memory_percent, None);
        // A reading already in percent is taken as it came.
        assert_eq!(
            cpu_cores_to_percent(42.0, Some(" % "), "cluster-unknown", "", 0),
            Some(42.0)
        );
    }

    #[test]
    fn folds_the_latest_reading_of_each_volume_metric() {
        let mut batch = KubernetesMetricBatch::default();
        let attributes = [
            ("k8s.namespace.name", "shop"),
            ("k8s.persistentvolumeclaim.name", "data-web-0"),
        ];
        batch.observe(
            "cluster-volumes",
            &metrics(
                &attributes,
                vec![
                    gauge(
                        K8S_VOLUME_CAPACITY_METRIC,
                        "By",
                        NumberValue::Int(1_000),
                        AT + 10,
                    ),
                    gauge(K8S_VOLUME_CAPACITY_METRIC, "By", NumberValue::Int(900), AT),
                    gauge(
                        K8S_VOLUME_AVAILABLE_METRIC,
                        "By",
                        NumberValue::Double(250.9),
                        AT,
                    ),
                    gauge(K8S_VOLUME_INODES_METRIC, "1", NumberValue::Double(-1.0), AT),
                ],
            ),
            None,
            Utc::now(),
        );
        let claim = &batch.volume_claims["cluster-volumes"]["shop|data-web-0"];
        assert_eq!(claim.capacity.map(|r| r.value), Some(1_000));
        assert_eq!(claim.available.map(|r| r.value), Some(250));
        assert_eq!(claim.inodes, None);
        assert_eq!(
            claim.observed_at.timestamp_millis(),
            i64::try_from(AT + 10).unwrap_or(0)
        );

        // A stamped ephemeral claim is the one written.
        let mut stamped = KubernetesMetricBatch::default();
        stamped.observe(
            "cluster-volumes",
            &metrics(
                &[
                    ("k8s.namespace.name", "shop"),
                    ("k8s.volume.name", "scratch"),
                ],
                vec![gauge(
                    K8S_VOLUME_CAPACITY_METRIC,
                    "By",
                    NumberValue::Int(5),
                    AT,
                )],
            ),
            Some("web-0-scratch"),
            Utc::now(),
        );
        assert!(stamped.volume_claims["cluster-volumes"].contains_key("shop|web-0-scratch"));
    }

    #[test]
    fn tells_a_separate_image_disk_only_from_one_scrape() {
        let at = DateTime::<Utc>::from_timestamp_millis(1_800_000_000_000).unwrap_or_default();
        let later = at + chrono::Duration::seconds(1);
        let reading = |value: i64, at: DateTime<Utc>| Some(Reading { value, at });
        let entry = |image_at: DateTime<Utc>, image_capacity: i64| NodeFilesystemEntry {
            node_name: "node-a".into(),
            root_capacity: reading(100_000, at),
            root_available: reading(40_000, at),
            image_capacity: reading(image_capacity, image_at),
            image_available: reading(40_000, image_at),
            observed_at: at,
        };
        assert_eq!(
            to_node_filesystem(entry(at, 200_000)).image_fs,
            ImageFs::Separate {
                capacity_bytes: 200_000,
                available_bytes: 40_000
            }
        );
        assert_eq!(
            to_node_filesystem(entry(at, 100_000)).image_fs,
            ImageFs::Same
        );
        assert_eq!(
            to_node_filesystem(entry(later, 200_000)).image_fs,
            ImageFs::Unknown
        );
        let node = to_node_filesystem(entry(at, 100_000));
        assert_eq!(node.capacity_bytes, Some(100_000));
        assert_eq!(node.available_bytes, Some(40_000));
    }

    #[tokio::test]
    async fn covers_allocatable_mean_container_folding_and_live_flush(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(is_separate_image_fs(0.0, 0.0, 100.0, 50.0), None);
        assert_eq!(is_separate_image_fs(100.0, 50.0, 100.0, 10.0), Some(true));

        let mut alloc = Allocatable::default();
        alloc.update("c1", "", 4.0, 1000);
        alloc.update("c1", "n1", -1.0, 1000);
        alloc.update("c1", "n1", 4.0, 1000);
        alloc.update("c1", "n2", 8.0, 1000);
        // Unknown node falls back to fresh cluster mean (6.0); expired -> 0.0.
        assert_eq!(alloc.lookup("c1", "n-other", 2000), 6.0);
        assert_eq!(
            alloc.lookup("c1", "n1", 1000 + NODE_ALLOCATABLE_TTL_MS + 1),
            0.0
        );

        assert_eq!(point_time(0, Utc::now()).timestamp_millis() > 0, true);

        let mut batch = KubernetesMetricBatch::default();
        assert!(batch.is_empty());
        let cluster_id = Uuid::new_v4().to_string();
        let now = Utc::now();
        // Container + Pod (cronjob) + Node + Node FS + Volume + ignored non-snapshot metric.
        batch.observe(
            &cluster_id,
            &metrics(
                &[
                    ("k8s.node.name", "node-1"),
                    ("k8s.namespace.name", "ns"),
                    ("k8s.pod.name", "job-0"),
                    ("k8s.container.name", "main"),
                    ("k8s.cronjob.name", "nightly"),
                ],
                vec![
                    gauge("unknown.metric", "1", NumberValue::Double(1.0), AT),
                    gauge(
                        "container.cpu.utilization",
                        "%",
                        NumberValue::Double(12.5),
                        AT,
                    ),
                    gauge(
                        "container.memory.usage",
                        "By",
                        NumberValue::Int(4096),
                        AT + 1,
                    ),
                    gauge(
                        "k8s.pod.cpu.utilization",
                        "%",
                        NumberValue::Double(15.0),
                        AT,
                    ),
                    gauge("k8s.pod.memory.usage", "By", NumberValue::Int(8192), AT + 1),
                    gauge(
                        K8S_NODE_FS_CAPACITY_METRIC,
                        "By",
                        NumberValue::Int(100_000),
                        AT,
                    ),
                    gauge(
                        K8S_NODE_FS_AVAILABLE_METRIC,
                        "By",
                        NumberValue::Int(50_000),
                        AT,
                    ),
                    gauge(
                        K8S_CONTAINER_FS_CAPACITY_METRIC,
                        "By",
                        NumberValue::Int(200_000),
                        AT,
                    ),
                    gauge(
                        K8S_CONTAINER_FS_AVAILABLE_METRIC,
                        "By",
                        NumberValue::Int(80_000),
                        AT + 1,
                    ),
                ],
            ),
            None,
            now,
        );
        batch.observe(
            &cluster_id,
            &metrics(
                &[
                    ("k8s.namespace.name", "ns"),
                    ("k8s.persistentvolumeclaim.name", "pvc-1"),
                ],
                vec![
                    gauge(K8S_VOLUME_INODES_METRIC, "1", NumberValue::Int(1000), AT),
                    gauge(
                        K8S_VOLUME_INODES_FREE_METRIC,
                        "1",
                        NumberValue::Int(800),
                        AT + 1,
                    ),
                ],
            ),
            None,
            now,
        );
        assert!(!batch.is_empty());

        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4().to_string();
        // Flush valid UUIDs against live PG (0 matching rows, exercises all 4 update queries).
        batch.flush(&pool, &project_id).await;

        // Flush invalid UUIDs exercises all 4 warning/release error branches.
        let mut bad = KubernetesMetricBatch::default();
        bad.observe(
            "bad-cluster",
            &metrics(
                &[
                    ("k8s.node.name", "n1"),
                    ("k8s.namespace.name", "ns"),
                    ("k8s.pod.name", "p1"),
                    ("k8s.container.name", "c1"),
                    ("k8s.persistentvolumeclaim.name", "pvc-1"),
                ],
                vec![
                    gauge("container.memory.usage", "By", NumberValue::Int(1), AT),
                    gauge("k8s.pod.memory.usage", "By", NumberValue::Int(1), AT),
                    gauge(K8S_VOLUME_CAPACITY_METRIC, "By", NumberValue::Int(1), AT),
                    gauge(K8S_NODE_FS_CAPACITY_METRIC, "By", NumberValue::Int(1), AT),
                ],
            ),
            None,
            now,
        );
        bad.flush(&pool, "bad-project").await;
        Ok(())
    }
}
