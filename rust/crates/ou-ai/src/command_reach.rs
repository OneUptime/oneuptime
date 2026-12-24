//! The clusters and resources the commands of an investigation may name (Node's
//! `InvestigationAccessForAudience`).
//!
//! An investigation may look for itself, the way an on-call engineer opens a terminal: read-only
//! kubectl through a cluster's Kubernetes AI agent or the Runner in it, read-only commands
//! through the agent of a host, a hypervisor or a database. What it may look at is what its
//! incident or alert is linked to - never whatever else of the project is connected - and of that
//! only what everyone who may read its report may see: the names of the records, and what the
//! commands print, reach the report. [`crate::investigation_context`] works out both, and tells
//! the model of them.

use crate::agent_command::Place;
use crate::auto_remediation::resource_type::AiResourceType;
use crate::auto_remediation::target_access::{ClusterAiAccessStatus, ResourceAiAccessStatus};
use crate::run_shared::RunShared;
use serde_json::{json, Value};
use uuid::Uuid;

/// A cluster a run's commands may name.
#[derive(Debug, Clone)]
pub(crate) struct ReachedCluster {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    pub(crate) identifier: String,
    /// The Runner in it that runs its commands, by its name; none where its Kubernetes AI agent
    /// does.
    pub(crate) runner: Option<String>,
}

impl ReachedCluster {
    /// Where its commands run, as what is said of them names it.
    fn place(&self) -> Place {
        Place::cluster(self.id, Some(self.name.clone())).through_a_runner(self.runner.is_some())
    }
}

/// Anything else they may name.
#[derive(Debug, Clone)]
pub(crate) struct ReachedResource {
    pub(crate) kind: AiResourceType,
    pub(crate) id: Uuid,
    pub(crate) name: String,
}

/// What a run's commands may reach. An empty one reaches nothing.
#[derive(Debug, Clone, Default)]
pub(crate) struct CommandReach {
    clusters: Vec<ReachedCluster>,
    resources: Vec<ReachedResource>,
}

impl CommandReach {
    /// Of `clusters` and `resources`, those whose agent answers: an investigation's.
    pub(crate) fn new(
        clusters: Vec<ClusterAiAccessStatus>,
        resources: Vec<ResourceAiAccessStatus>,
    ) -> Self {
        let clusters = clusters
            .into_iter()
            .filter(|status| status.is_investigation_ready)
            .map(|status| ReachedCluster {
                id: status.cluster_id,
                name: status.cluster_name,
                identifier: status.cluster_identifier,
                runner: status
                    .runner
                    .filter(|runner| runner.is_legacy_runner)
                    .map(|runner| runner.name),
            });
        let resources = resources
            .into_iter()
            .filter(|status| status.is_investigation_ready)
            .map(|status| ReachedResource {
                kind: status.resource_type,
                id: status.resource_id,
                name: status.resource_name,
            });
        Self::on(clusters.collect(), resources.collect())
    }

    /// All of `clusters` and `resources`: a fix looks at what it acts on.
    pub(crate) fn on(clusters: Vec<ReachedCluster>, resources: Vec<ReachedResource>) -> Self {
        Self {
            clusters,
            resources,
        }
    }

    /// The tools a run with this reach is offered: none for what it cannot reach, since a tool
    /// that always fails would only use up the run.
    pub(crate) fn tools(&self) -> Vec<&'static str> {
        let has_cluster = !self.clusters.is_empty();
        let has_resource = !self.resources.is_empty();
        [
            (has_cluster || has_resource, "list_command_targets"),
            (has_cluster, "run_kubectl"),
            (has_resource, "run_infrastructure_command"),
        ]
        .into_iter()
        .filter_map(|(is_offered, tool)| is_offered.then_some(tool))
        .collect()
    }

    /// What `list_command_targets` answers in `run`, and how many it names. One whose agent left
    /// a command of the run unanswered is named as that.
    pub(crate) fn targets(&self, run: &RunShared) -> (Value, usize) {
        let named = |mut target: Value, place: Place| {
            if run.waited_in_vain_ms(place.id()).is_some() {
                target["access"] = json!(place.unreachable_note());
            }
            target
        };
        let clusters: Vec<Value> = self
            .clusters
            .iter()
            .map(|cluster| {
                let mut target = json!({
                    "clusterId": cluster.id,
                    "name": cluster.name,
                    "clusterIdentifier": cluster.identifier,
                });
                if let Some(runner) = &cluster.runner {
                    target["runner"] = json!(runner);
                }
                named(target, cluster.place())
            })
            .collect();
        let resources: Vec<Value> = self
            .resources
            .iter()
            .map(|resource| {
                let kind = resource.kind.to_policy_type();
                let target = json!({
                    "resourceType": resource.kind.as_str(),
                    "resourceId": resource.id,
                    "name": resource.name,
                    "programs": kind.info().programs,
                });
                let name = Some(resource.name.clone());
                named(target, Place::resource(kind, resource.id, name))
            })
            .collect();
        let count = clusters.len() + resources.len();
        let targets = json!({
            "kubernetesClusters": clusters,
            "infrastructureResources": resources,
            "count": count,
        });
        (targets, count)
    }

    /// # Errors
    ///
    /// The cluster is none a command may name: what the model is told.
    pub(crate) fn check_cluster(&self, cluster_id: Uuid) -> Result<(), String> {
        let mut clusters = self.clusters.iter();
        if clusters.any(|cluster| cluster.id == cluster_id) {
            return Ok(());
        }
        Err("clusterId is not one of the clusters OneUptime AI may inspect for this signal. Use list_command_targets.".to_string())
    }

    /// The type of the resource, whatever type the model said it is.
    ///
    /// # Errors
    ///
    /// The resource is none a command may name: what the model is told.
    pub(crate) fn type_of_resource(&self, resource_id: Uuid) -> Result<&'static str, String> {
        self.resources
            .iter()
            .find(|resource| resource.id == resource_id)
            .map(|resource| resource.kind.as_str())
            .ok_or_else(|| {
                "resourceId is not one of the resources OneUptime AI may inspect for this signal. Use list_command_targets.".to_string()
            })
    }
}
