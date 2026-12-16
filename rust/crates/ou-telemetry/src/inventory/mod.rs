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

pub mod container_host;
pub mod docker_swarm;
pub mod heartbeat;
pub mod js;
pub mod kubernetes;
pub mod snapshot_throttle;

use crate::otlp_codec::ResourceMetrics;
use crate::service_resolution::NonServiceResourceKind;
use chrono::{DateTime, Utc};
use container_host::{ContainerHostInventory, ContainerRuntime, DOCKER, PODMAN};
use docker_swarm::{SwarmInventory, SWARM_KIND_ATTRIBUTE};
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

/// Clamps a value to `max` UTF-16 code units, as Node's `truncateShortText` /
/// `truncateLongText` did (`String.prototype.substring`), never splitting a character.
pub fn clamp_text(value: &str, max: usize) -> String {
    let mut units = 0usize;
    let mut end = 0usize;
    for (index, ch) in value.char_indices() {
        let width = ch.len_utf16();
        if units + width > max {
            return value[..index].to_string();
        }
        units += width;
        end = index + ch.len_utf8();
    }
    value[..end].to_string()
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
    }

    /// Whether the batch holds nothing to write.
    pub fn is_empty(&self) -> bool {
        self.docker.is_empty()
            && self.podman.is_empty()
            && self.swarm.is_empty()
            && self.kubernetes.is_empty()
    }

    /// Writes what the batch holds. Never fails: each failure is logged.
    pub async fn flush(self, pool: &PgPool, project_id: &str) {
        self.docker.flush_resources(pool, project_id, DOCKER).await;
        self.podman.flush_resources(pool, project_id, PODMAN).await;
        self.swarm.flush_resources(pool, project_id).await;
        self.kubernetes.flush(pool, project_id).await;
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
    }

    /// Whether the batch holds nothing to write.
    pub fn is_empty(&self) -> bool {
        self.docker.is_empty()
            && self.podman.is_empty()
            && self.swarm.is_empty()
            && self.kubernetes.is_empty()
    }

    /// Writes what the batch holds, in Node's order. Never fails: each failure is
    /// logged.
    pub async fn flush(self, pool: &PgPool, project_id: &str) {
        self.docker.flush_readings(pool, project_id, DOCKER).await;
        self.podman.flush_readings(pool, project_id, PODMAN).await;
        self.swarm.flush_task_readings(pool, project_id).await;
        self.kubernetes.flush(pool, project_id).await;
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
