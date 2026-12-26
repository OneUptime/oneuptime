//! The Kubernetes inventory (`KubernetesResource`, `KubernetesContainer`) written from
//! the agent's telemetry, as Node's ingest wrote it: the k8sobjects receiver's records
//! (each object's snapshot, and a watch's `DELETED` events) through
//! `KubernetesInventoryBatch`, and the kubelet's readings through the metric mirrors
//! ([`metrics`]).

pub mod metrics;
pub mod store;
pub mod volume_claims;

use crate::inventory::InfraIds;
use crate::service_resolution::NonServiceResourceKind;
use chrono::{DateTime, Utc};
use ou_kubernetes::inventory::{
    extract_inventory_resource, is_inventoried_resource_type, ExtractedRecord, ParsedContainerRow,
    ParsedResource,
};
use ou_kubernetes::object_refresh::refresh_interval_attribute;
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};
use store::ObjectRef;

/// The record attribute the k8sobjects receiver names an object's resource type with
/// (the plural lowercase kind: `pods`, `deployments`, ...).
pub const K8S_RESOURCE_NAME_ATTRIBUTE: &str = "k8s.resource.name";

/// The cluster a resource's telemetry belongs to, when the resolver found one.
pub fn cluster_id(infra_ids: &InfraIds) -> Option<&str> {
    infra_ids
        .get(&NonServiceResourceKind::KubernetesCluster)
        .map(String::as_str)
        .filter(|id| !id.is_empty())
}

/// `KubernetesInventoryBatch`: each cluster's objects in one log request, the latest
/// record of each by its row's key.
#[derive(Debug, Default)]
pub struct KubernetesLogBatch {
    clusters: BTreeMap<String, BTreeMap<String, ExtractedRecord>>,
}

impl KubernetesLogBatch {
    /// Reads one stored log record: a k8sobjects record of an inventoried resource
    /// type, from a cluster the resolver found, is kept to be written.
    pub fn observe(
        &mut self,
        infra_ids: &InfraIds,
        attributes: &BTreeMap<String, String>,
        body: &str,
        seen_at: DateTime<Utc>,
    ) {
        let Some(cluster_id) = cluster_id(infra_ids) else {
            return;
        };
        if body.is_empty() {
            return;
        }
        let Some(resource_type) = attributes.get(K8S_RESOURCE_NAME_ATTRIBUTE) else {
            return;
        };
        if !is_inventoried_resource_type(resource_type) {
            return;
        }
        let Some(record) = extract_inventory_resource(
            resource_type,
            body,
            seen_at,
            refresh_interval_attribute(attributes),
        ) else {
            return;
        };
        self.clusters
            .entry(cluster_id.to_string())
            .or_default()
            .insert(store::resource_key(&record.resource), record);
    }

    /// Whether the batch holds nothing to write.
    pub fn is_empty(&self) -> bool {
        self.clusters.is_empty()
    }

    /// Writes each cluster's objects: those only seen again are touched
    /// (`touchUnchanged`), the others written in full, the deleted ones deleted with
    /// their pods' containers, the cluster's own counts brought up to date, and every
    /// pod's containers upserted. Each step's failure is logged; the next snapshot
    /// writes it again.
    pub async fn flush(self, pool: &PgPool, project_id: &str) {
        for (cluster_id, objects) in self.clusters {
            let seen: Vec<ParsedResource> = objects
                .values()
                .filter(|record| {
                    !record.deleted
                        && record
                            .resource
                            .resource_version
                            .as_deref()
                            .is_some_and(|version| !version.is_empty())
                })
                .map(|record| record.resource.clone())
                .collect();
            let mut unchanged = BTreeSet::new();
            if !seen.is_empty() {
                match store::touch_unchanged(pool, project_id, &cluster_id, &seen).await {
                    Ok(touched) => unchanged = touched,
                    Err(err) => tracing::error!(
                        cluster_id,
                        error = %err,
                        "Error writing unchanged KubernetesResource inventory"
                    ),
                }
            }

            let mut changed: Vec<ParsedResource> = Vec::new();
            let mut deleted: Vec<ObjectRef> = Vec::new();
            let mut containers: Vec<ParsedContainerRow> = Vec::new();
            for (key, record) in objects {
                if record.deleted {
                    deleted.push(ObjectRef {
                        kind: record.resource.kind,
                        namespace_key: record.resource.namespace_key,
                        name: record.resource.name,
                        uid: record.resource.uid,
                    });
                    continue;
                }
                containers.extend(record.containers);
                if !unchanged.contains(&key) {
                    changed.push(record.resource);
                }
            }

            let is_counted = changed.iter().any(|object| store::is_counted(&object.kind))
                || deleted.iter().any(|object| store::is_counted(&object.kind));
            if !changed.is_empty() {
                if let Err(err) = store::bulk_upsert(pool, project_id, &cluster_id, changed).await {
                    tracing::error!(
                        cluster_id,
                        error = %err,
                        "Error upserting KubernetesResource inventory"
                    );
                }
            }

            if !deleted.is_empty() {
                if let Err(err) = delete_objects(pool, project_id, &cluster_id, &deleted).await {
                    tracing::error!(
                        cluster_id,
                        error = %err,
                        "Error deleting KubernetesResource inventory"
                    );
                }
            }

            // Every object is written in full once an hour, so the counts of a cluster in which
            // nothing comes or goes are right within the hour, too.
            if is_counted {
                let cluster = std::slice::from_ref(&cluster_id);
                if let Err(err) = store::refresh_counts(pool, cluster).await {
                    tracing::error!(
                        cluster_id,
                        error = %err,
                        "Error writing how much a KubernetesCluster holds"
                    );
                }
            }

            if !containers.is_empty() {
                if let Err(err) =
                    store::upsert_containers(pool, project_id, &cluster_id, containers).await
                {
                    tracing::error!(
                        cluster_id,
                        error = %err,
                        "Error upserting KubernetesContainer inventory"
                    );
                }
            }
        }
    }
}

/// The objects a watch said were deleted go, and with each pod that went, its
/// containers.
async fn delete_objects(
    pool: &PgPool,
    project_id: &str,
    cluster_id: &str,
    deleted: &[ObjectRef],
) -> Result<(), sqlx::Error> {
    let gone = store::delete_objects(pool, project_id, cluster_id, deleted).await?;
    let pods: Vec<(String, String)> = gone
        .into_iter()
        .filter(|object| object.kind == "Pod")
        .map(|object| (object.namespace_key, object.name))
        .collect();
    if !pods.is_empty() {
        store::delete_containers_for_pods(pool, project_id, cluster_id, &pods).await?;
    }
    Ok(())
}
