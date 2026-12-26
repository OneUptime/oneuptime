//! The clusters and resources the commands of an investigation may name (Node's
//! `InvestigationAccessForAudience`).
//!
//! An investigation may look for itself, the way an on-call engineer opens a terminal: read-only
//! kubectl through a cluster's Kubernetes AI agent, read-only commands through the agent of a
//! host, a hypervisor or a database. What it may look at is what its incident or alert is linked
//! to - never whatever else of the project is connected - and of that only what everyone who may
//! read its report may see: the names of the records, and what the commands print, reach the
//! report. [`crate::investigation_context`] works out both, and tells the model of them.

use crate::auto_remediation::target_access::{ClusterAiAccessStatus, ResourceAiAccessStatus};
use crate::toolbox::{AI_RUNNER_JOB_CLAIM_DEADLINE_SECS, DEFAULT_AI_COMMAND_TIMEOUT_MS};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use uuid::Uuid;

/// The least time a command is given to run.
const MIN_COMMAND_TIMEOUT_MS: i64 = 1_000;
/// What a command takes beside its own time, in milliseconds: the wait for its agent to take it,
/// and for what it printed.
const AROUND_A_COMMAND_MS: i64 = AI_RUNNER_JOB_CLAIM_DEADLINE_SECS * 1_000 + 16_000;

/// What a run's commands may reach, and until when. An empty one reaches nothing.
#[derive(Debug, Clone, Default)]
pub(crate) struct CommandReach {
    clusters: Vec<ClusterAiAccessStatus>,
    resources: Vec<ResourceAiAccessStatus>,
    /// When the run's time is up.
    ends_at: Option<DateTime<Utc>>,
}

impl CommandReach {
    /// Of `clusters` and `resources`, those whose agent answers.
    pub(crate) fn new(
        mut clusters: Vec<ClusterAiAccessStatus>,
        mut resources: Vec<ResourceAiAccessStatus>,
    ) -> Self {
        clusters.retain(|status| status.is_investigation_ready);
        resources.retain(|status| status.is_investigation_ready);
        Self {
            clusters,
            resources,
            ends_at: None,
        }
    }

    /// The same, for a run whose time is up at `ends_at`.
    #[must_use]
    pub(crate) fn until(mut self, ends_at: Option<DateTime<Utc>>) -> Self {
        self.ends_at = ends_at;
        self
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

    /// What `list_command_targets` answers, and how many it names.
    pub(crate) fn targets(&self) -> (Value, usize) {
        let clusters: Vec<Value> = self
            .clusters
            .iter()
            .map(|status| {
                json!({
                    "clusterId": status.cluster_id,
                    "name": status.cluster_name,
                    "clusterIdentifier": status.cluster_identifier,
                })
            })
            .collect();
        let resources: Vec<Value> = self
            .resources
            .iter()
            .map(|status| {
                json!({
                    "resourceType": status.resource_type.as_str(),
                    "resourceId": status.resource_id,
                    "name": status.resource_name,
                    "programs": status.resource_type.to_policy_type().info().programs,
                })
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
        if clusters.any(|status| status.cluster_id == cluster_id) {
            return Ok(());
        }
        Err("clusterId is not one of the clusters OneUptime AI may inspect for this signal. Use list_command_targets.".to_string())
    }

    /// How long a command may run, in milliseconds, for which the model asked `requested`: no
    /// longer than lets its agent take it, run it and answer before the run's time is up (Node's
    /// `KubectlWaitBudget`).
    ///
    /// # Errors
    ///
    /// Too little of the run is left for a command: what the model is told.
    pub(crate) fn time_for_command(
        &self,
        requested: Option<i64>,
        now: DateTime<Utc>,
    ) -> Result<Option<i64>, String> {
        let Some(ends_at) = self.ends_at else {
            return Ok(requested);
        };
        let left = (ends_at - now).num_milliseconds();
        let longest = left - AROUND_A_COMMAND_MS;
        if longest < MIN_COMMAND_TIMEOUT_MS {
            return Err(format!(
                "Not enough time is left before this investigation's time limit to run another command (about {} seconds remain; a command needs at least {} seconds, with the wait for its agent). Nothing was run. Finish your analysis with what you have.",
                left.max(0) / 1_000,
                (AROUND_A_COMMAND_MS + MIN_COMMAND_TIMEOUT_MS) / 1_000
            ));
        }
        let requested = requested.unwrap_or(DEFAULT_AI_COMMAND_TIMEOUT_MS);
        Ok(Some(requested.min(longest)))
    }

    /// The type of the resource, whatever type the model said it is.
    ///
    /// # Errors
    ///
    /// The resource is none a command may name: what the model is told.
    pub(crate) fn type_of_resource(&self, resource_id: Uuid) -> Result<&'static str, String> {
        self.resources
            .iter()
            .find(|status| status.resource_id == resource_id)
            .map(|status| status.resource_type.as_str())
            .ok_or_else(|| {
                "resourceId is not one of the resources OneUptime AI may inspect for this signal. Use list_command_targets.".to_string()
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Duration;

    #[test]
    fn a_command_ends_before_its_runs_time_is_up() {
        let now = Utc::now();
        // Nothing holds one of a run without a time limit.
        let reach = CommandReach::default();
        assert_eq!(reach.time_for_command(Some(90_000), now), Ok(Some(90_000)));
        assert_eq!(reach.time_for_command(None, now), Ok(None));

        // Well inside the limit it has the time it asked for, or the default.
        let reach = CommandReach::default().until(Some(now + Duration::minutes(120)));
        let later = now + Duration::minutes(90);
        assert_eq!(
            reach.time_for_command(Some(90_000), later),
            Ok(Some(90_000))
        );
        assert_eq!(reach.time_for_command(None, later), Ok(Some(60_000)));

        // Near the limit it has what is left once its agent took it.
        let near = now + Duration::minutes(117);
        assert_eq!(reach.time_for_command(Some(90_000), near), Ok(Some(44_000)));

        // Later than that nothing is run, and the model is told to finish.
        for late in [118, 121] {
            let refused = reach
                .time_for_command(Some(1_000), now + Duration::minutes(late))
                .err()
                .unwrap_or_default();
            assert!(
                refused
                    .starts_with("Not enough time is left before this investigation's time limit"),
                "{late}: {refused}"
            );
        }
    }
}
