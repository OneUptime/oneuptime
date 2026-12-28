//! The inventories written from telemetry (#14502): what the agents' snapshots and
//! readings say each cluster, host, pool and fleet holds, upserted into the inventory
//! tables the infrastructure pages read, as Node's ingest did
//! (`OtelLogsIngestService` / `OtelMetricsIngestService` and each resource service's
//! `bulkUpsert`).
//!
//! An ingest request collects what its records say into a [`LogInventoryBatch`] or a
//! [`MetricInventoryBatch`], keyed by the parent row the resolver found or created for
//! each resource ([`crate::service_resolution::ResolvedPrimaryEntity::infra_ids`]), and
//! writes it once the request's rows are stored. Writing an inventory never fails the
//! ingest request: a failure is logged, and the next snapshot writes it again.

pub mod ceph;
pub mod cloud_instances;
pub mod container_host;
pub mod counts;
pub mod docker_swarm;
pub mod heartbeat;
pub mod iot;
pub mod js;
pub mod kubernetes;
pub mod openstack;
pub mod proxmox;
pub mod proxmox_native;
pub(crate) mod proxmox_notifications;
pub mod received_names;
pub mod settings;
pub mod snapshot;
pub mod snapshot_throttle;
pub mod storage_array;
pub mod vmware;
pub mod xcp_ng;

use crate::otlp_codec::{KeyValue, NumberDataPoint, ResourceMetrics};
use crate::service_resolution::NonServiceResourceKind;
use chrono::{DateTime, Utc};
use container_host::{ContainerHostInventory, ContainerRuntime, DOCKER, PODMAN};
use docker_swarm::{SwarmInventory, SWARM_KIND_ATTRIBUTE};
use ou_db_pg::{storable_json, storable_text};
use proxmox_notifications::ProxmoxNotifications;
use serde_json::Value;
use sqlx::PgPool;
use std::collections::BTreeMap;

/// The parent rows a resource's telemetry belongs to, by kind (row ids).
pub type InfraIds = BTreeMap<NonServiceResourceKind, String>;

/// `ColumnLength.ShortText`: the bound of the inventories' short text columns.
pub const SHORT_TEXT_MAX_LENGTH: usize = 100;

/// `ColumnLength.LongText`: the bound of the inventories' long text columns.
pub const LONG_TEXT_MAX_LENGTH: usize = 500;

/// `UPSERT_BATCH_SIZE`: the rows one inventory statement writes at most.
pub const UPSERT_BATCH_SIZE: usize = 500;

/// Cleans NUL bytes via [`ou_db_pg::storable_text`] and clamps a value to `max` UTF-16 code units,
/// as Node's `truncateShortText` / `truncateLongText` did (`String.prototype.substring`), never
/// splitting a character.
pub fn clamp_text(value: &str, max: usize) -> String {
    let cleaned = storable_text(value);
    let mut units = 0usize;
    let mut end = 0usize;
    for (index, ch) in cleaned.char_indices() {
        let width = ch.len_utf16();
        if units + width > max {
            return cleaned[..index].to_string();
        }
        units += width;
        end = index + ch.len_utf8();
    }
    cleaned[..end].to_string()
}

/// Serializes `value` as NUL-free JSON text suitable for PostgreSQL `::jsonb` casts.
pub fn storable_json_string(value: &Value) -> String {
    storable_json(value).to_string()
}

/// Returns `true` for connection, pool, shutdown, resource, or concurrency PostgreSQL errors
/// where falling back from a batch statement to row-by-row inserts would only repeat the outage.
pub(crate) fn is_transient_pg_error(err: &sqlx::Error) -> bool {
    let Some(db_err) = err.as_database_error() else {
        return true;
    };
    let Some(code) = db_err.code() else {
        return true;
    };
    code.starts_with("08")
        || code.starts_with("40")
        || code.starts_with("53")
        || code.starts_with("57")
}

/// [`clamp_text`] with `ColumnLength.ShortText`.
pub fn short_text(value: &str) -> String {
    clamp_text(value, SHORT_TEXT_MAX_LENGTH)
}

/// [`clamp_text`] with `ColumnLength.LongText`.
pub fn long_text(value: &str) -> String {
    clamp_text(value, LONG_TEXT_MAX_LENGTH)
}

/// What one log request's records say of the inventories, written by [`Self::flush`].
#[derive(Debug, Default)]
pub struct LogInventoryBatch {
    docker: ContainerHostInventory,
    podman: ContainerHostInventory,
    swarm: SwarmInventory,
    kubernetes: kubernetes::KubernetesLogBatch,
    proxmox_notifications: ProxmoxNotifications,
}

impl LogInventoryBatch {
    /// An empty batch.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads one stored log record (its flattened attributes and its stored body) into
    /// the inventories of the parents `infra_ids` names. `seen_at` is when the record
    /// says it was seen: its own time, or when it arrived when it carries only an
    /// observed time (the agents' clocks are not the server's).
    pub fn observe_log(
        &mut self,
        infra_ids: &InfraIds,
        attributes: &BTreeMap<String, String>,
        body: &str,
        seen_at: DateTime<Utc>,
    ) {
        for (kind, runtime, inventory) in [
            (NonServiceResourceKind::DockerHost, DOCKER, &mut self.docker),
            (NonServiceResourceKind::PodmanHost, PODMAN, &mut self.podman),
        ] {
            observe_host_log(
                inventory,
                runtime,
                infra_ids.get(&kind),
                attributes,
                body,
                seen_at,
            );
        }
        if let Some(cluster_id) = infra_ids.get(&NonServiceResourceKind::DockerSwarmCluster) {
            if let Some(resource) = attributes
                .get(SWARM_KIND_ATTRIBUTE)
                .and_then(|kind| docker_swarm::extract_swarm_resource(kind, body, seen_at))
            {
                self.swarm
                    .resources
                    .entry(cluster_id.clone())
                    .or_default()
                    .push(resource);
            }
        }
        self.kubernetes
            .observe(infra_ids, attributes, body, seen_at);
        if let Some(cluster_id) = infra_ids.get(&NonServiceResourceKind::ProxmoxCluster) {
            self.proxmox_notifications
                .observe(cluster_id, attributes, body, seen_at);
        }
    }

    /// Whether the batch holds nothing to write.
    pub fn is_empty(&self) -> bool {
        self.docker.is_empty()
            && self.podman.is_empty()
            && self.swarm.is_empty()
            && self.kubernetes.is_empty()
            && self.proxmox_notifications.is_empty()
    }

    /// Writes what the batch holds. Never fails: each failure is logged.
    pub async fn flush(self, pool: &PgPool, project_id: &str) {
        self.docker.flush_resources(pool, project_id, DOCKER).await;
        self.podman.flush_resources(pool, project_id, PODMAN).await;
        self.swarm.flush_resources(pool, project_id).await;
        self.kubernetes.flush(pool, project_id).await;
        self.proxmox_notifications.flush(pool, project_id).await;
    }
}

/// A Docker or Podman host's snapshot record (`oneuptime.docker.kind`), read into
/// its host's inventory.
fn observe_host_log(
    inventory: &mut ContainerHostInventory,
    runtime: ContainerRuntime,
    host_id: Option<&String>,
    attributes: &BTreeMap<String, String>,
    body: &str,
    seen_at: DateTime<Utc>,
) {
    let Some(host_id) = host_id else {
        return;
    };
    let Some(kind) = attributes
        .get(runtime.kind_attribute)
        .filter(|kind| container_host::is_inventoried_kind(kind))
    else {
        return;
    };
    if let Some(resource) = container_host::extract_host_resource(kind, body, seen_at) {
        inventory
            .resources
            .entry(host_id.clone())
            .or_default()
            .push(resource);
    }
}

/// What one metrics request's readings say of the inventories, written by [`Self::flush`].
#[derive(Debug, Default)]
pub struct MetricInventoryBatch {
    docker: ContainerHostInventory,
    podman: ContainerHostInventory,
    swarm: SwarmInventory,
    kubernetes: kubernetes::metrics::KubernetesMetricBatch,
    /// The Proxmox clusters, with the nodes a native push found silent
    /// ([`proxmox_native::append_silent_node_reports`]).
    pub proxmox: proxmox::ProxmoxInventory,
    vmware: vmware::VMwareInventory,
    ceph: ceph::CephInventory,
    storage_arrays: storage_array::StorageArrayInventory,
    xcp_ng: xcp_ng::XcpNgInventory,
    iot: iot::IoTInventory,
    openstack: openstack::OpenStackInventory,
    cloud_instances: cloud_instances::CloudInstanceInventory,
}

/// What writing the inventories worked out that is stored as metrics too.
#[derive(Debug, Default)]
pub struct WorkedOutMetrics {
    /// How fast the vCenters' machines swap.
    pub swap_rates: Vec<vmware::SwapRate>,
    /// How many instances the large OpenStack clouds hold, by status and by project.
    pub openstack_summaries: Vec<ResourceMetrics>,
}

/// What `map` holds for `id`, empty at first.
fn slot<'a, T: Default>(map: &'a mut BTreeMap<String, T>, id: &str) -> &'a mut T {
    map.entry(id.to_string()).or_default()
}

/// A resource's attributes.
pub fn attributes_of(resource_metrics: &ResourceMetrics) -> &[KeyValue] {
    resource_metrics
        .resource
        .as_ref()
        .map_or(&[], |resource| resource.attributes.as_slice())
}

impl MetricInventoryBatch {
    /// An empty batch.
    pub fn new() -> Self {
        Self::default()
    }

    /// Reads one resource's metrics (as received, before pipeline rules) into the
    /// inventories of the parents `infra_ids` names. `volume_claim` is the claim the
    /// ingest stamped on a Kubernetes volume's rows
    /// ([`kubernetes::volume_claims::name_volume_claim`]).
    pub fn observe_resource_metrics(
        &mut self,
        infra_ids: &InfraIds,
        resource_metrics: &ResourceMetrics,
        volume_claim: Option<&str>,
        received_at: DateTime<Utc>,
    ) {
        for (kind, inventory) in [
            (NonServiceResourceKind::DockerHost, &mut self.docker),
            (NonServiceResourceKind::PodmanHost, &mut self.podman),
        ] {
            if let Some(host_id) = infra_ids.get(&kind) {
                container_host::observe_container_metrics(
                    inventory.readings.entry(host_id.clone()).or_default(),
                    resource_metrics,
                    received_at,
                );
            }
        }
        if let Some(cluster_id) = infra_ids.get(&NonServiceResourceKind::DockerSwarmCluster) {
            docker_swarm::observe_task_metrics(
                self.swarm
                    .task_readings
                    .entry(cluster_id.clone())
                    .or_default(),
                resource_metrics,
                received_at,
            );
        }
        if let Some(cluster_id) = kubernetes::cluster_id(infra_ids) {
            self.kubernetes
                .observe(cluster_id, resource_metrics, volume_claim, received_at);
        }
        if let Some(environment_id) = infra_ids.get(&NonServiceResourceKind::CloudResource) {
            self.cloud_instances
                .observe(environment_id, resource_metrics, received_at);
        }
        if let Some(array_id) = infra_ids.get(&NonServiceResourceKind::StorageArray) {
            self.storage_arrays
                .observe(array_id, resource_metrics, received_at);
        }
        self.observe_platform_snapshots(infra_ids, resource_metrics, received_at);
    }

    /// The platforms whose snapshot is a batch of number readings.
    fn observe_platform_snapshots(
        &mut self,
        infra_ids: &InfraIds,
        resource_metrics: &ResourceMetrics,
        received_at: DateTime<Utc>,
    ) {
        let attributes = attributes_of(resource_metrics);
        let proxmox_cluster = infra_ids.get(&NonServiceResourceKind::ProxmoxCluster);
        let ceph_cluster = infra_ids.get(&NonServiceResourceKind::CephCluster);
        let xcp_ng_pool = infra_ids.get(&NonServiceResourceKind::XcpNgPool);
        let openstack_cloud = infra_ids.get(&NonServiceResourceKind::OpenStackCloud);
        let vsphere_object = infra_ids
            .get(&NonServiceResourceKind::VMwareVCenter)
            .and_then(|vcenter_id| Some((vcenter_id, vmware::resolve_identity(attributes)?)));
        if let Some(pool_id) = xcp_ng_pool {
            slot(&mut self.xcp_ng.pools, pool_id).name(xcp_ng::ReportedNames::of(attributes));
        }
        if proxmox_cluster.is_none()
            && ceph_cluster.is_none()
            && xcp_ng_pool.is_none()
            && openstack_cloud.is_none()
            && vsphere_object.is_none()
        {
            return;
        }
        let is_proxmox_push = proxmox_native::is_native_push(attributes);
        snapshot::for_each_reading(resource_metrics, received_at, |reading| {
            if let Some(cluster_id) = proxmox_cluster {
                if proxmox::is_snapshot_metric(reading.metric)
                    && reading.scope != proxmox_native::SIBLING_REPORT_SCOPE_NAME
                {
                    slot(&mut self.proxmox.clusters, cluster_id).observe(reading, is_proxmox_push);
                }
            }
            if let Some((vcenter_id, identity)) = &vsphere_object {
                slot(&mut self.vmware.vcenters, vcenter_id).observe(identity, reading);
            }
            if let Some(cluster_id) = ceph_cluster {
                if ceph::is_snapshot_metric(reading.metric) {
                    slot(&mut self.ceph.clusters, cluster_id).observe(reading);
                }
            }
            if let Some(pool_id) = xcp_ng_pool {
                if xcp_ng::is_snapshot_metric(reading.metric) {
                    slot(&mut self.xcp_ng.pools, pool_id).observe(reading);
                }
            }
            if let Some(cloud_id) = openstack_cloud {
                slot(&mut self.openstack.clouds, cloud_id).observe(reading);
            }
        });
    }

    /// Reads one reading of an IoT fleet's devices. Unlike the platforms' snapshots it is
    /// read once the project's pipeline rules have kept it, as Node's was: a rule that
    /// drops a device's readings keeps the device out of the fleet's inventory too.
    pub fn observe_iot_point(
        &mut self,
        fleet_id: &str,
        metric: &str,
        point: &NumberDataPoint,
        received_at: DateTime<Utc>,
    ) {
        if let Some(reading) = snapshot::reading_of("", metric, point, received_at) {
            slot(&mut self.iot.fleets, fleet_id).observe(&reading, received_at);
        }
    }

    /// Whether the batch holds nothing to write.
    pub fn is_empty(&self) -> bool {
        self.docker.is_empty()
            && self.podman.is_empty()
            && self.swarm.is_empty()
            && self.kubernetes.is_empty()
            && self.proxmox.is_empty()
            && self.vmware.is_empty()
            && self.ceph.is_empty()
            && self.storage_arrays.is_empty()
            && self.xcp_ng.is_empty()
            && self.iot.is_empty()
            && self.openstack.is_empty()
            && self.cloud_instances.is_empty()
    }

    /// Writes what the batch holds, in Node's order. Never fails: each failure is logged.
    pub async fn flush(self, pool: &PgPool, project_id: &str) -> WorkedOutMetrics {
        self.docker.flush_readings(pool, project_id, DOCKER).await;
        self.podman.flush_readings(pool, project_id, PODMAN).await;
        self.swarm.flush_task_readings(pool, project_id).await;
        self.kubernetes.flush(pool, project_id).await;
        self.cloud_instances.flush(pool, project_id).await;
        self.proxmox.flush(pool, project_id).await;
        let openstack_summaries = self.openstack.flush(pool, project_id).await;
        let swap_rates = self.vmware.flush(pool, project_id).await;
        self.ceph.flush(pool, project_id).await;
        self.storage_arrays.flush(pool, project_id).await;
        self.xcp_ng.flush(pool, project_id).await;
        self.iot.flush(pool, project_id).await;
        WorkedOutMetrics {
            swap_rates,
            openstack_summaries,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_by_utf16_units_without_splitting_a_character() {
        assert_eq!(clamp_text("abcdef", 3), "abc");
        assert_eq!(clamp_text("ab", 3), "ab");
        // "😀" is two UTF-16 units: it does not fit in the third unit.
        assert_eq!(clamp_text("ab😀c", 3), "ab");
        assert_eq!(clamp_text("ab😀c", 4), "ab😀");
        assert_eq!(short_text(&"x".repeat(150)).len(), SHORT_TEXT_MAX_LENGTH);
        assert_eq!(long_text(&"y".repeat(600)).len(), LONG_TEXT_MAX_LENGTH);
    }
}
