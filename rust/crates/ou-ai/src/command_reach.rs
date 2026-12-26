//! The clusters and resources the commands of an investigation may name (Node's
//! `InvestigationAccessForAudience`), and what the model is told of commands on them
//! (`InfrastructureInvestigationToolkit`).
//!
//! An investigation may look for itself, the way an on-call engineer opens a terminal: read-only
//! kubectl through a cluster's Kubernetes AI agent or the Runner in it, read-only commands
//! through the agent of a host, a hypervisor or a database, and live reads of a cloud account,
//! which run on this server through the account's read-only connection and need no agent. What it
//! may look at is what its incident or alert is linked to - never whatever else of the project is
//! connected - and of that only what everyone who may read its report may see: the names of the
//! records, and what the commands print, reach the report. [`crate::investigation_context`] works
//! out both, and tells the model of them. A turn of a chat has the same, for the person who asks
//! ([`crate::ask_ai::page_infrastructure`]).

use crate::agent_command::Place;
use crate::auto_remediation::resource_type::AiResourceType;
use crate::auto_remediation::target_access::{ClusterAiAccessStatus, ResourceAiAccessStatus};
use crate::governance::READ_TOOL_OUTPUT_TOOL_NAME;
use crate::llm::LLMToolDefinition;
use crate::run_shared::RunShared;
use crate::toolbox::{DEFAULT_AI_COMMAND_TIMEOUT_MS, MAX_AI_COMMAND_TIMEOUT_MS};
use ou_resource_policy::{get_read_command_guide, tool_policy, AiResourceType as PolicyKind};
use serde_json::{json, Value};
use uuid::Uuid;

/// Whether `tool` looks at infrastructure: it runs a read-only command, lists what one may name,
/// or reads on in what one printed.
pub(crate) fn is_command_tool(tool: &str) -> bool {
    matches!(
        tool,
        "list_command_targets"
            | "run_kubectl"
            | "run_infrastructure_command"
            | READ_TOOL_OUTPUT_TOOL_NAME
    )
}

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
    /// Of `clusters` and `resources`, those that can be looked at: their agent answers, or the
    /// server reads the cloud account itself. An investigation's, and a chat's.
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

    /// What a run with this reach is told of its tools in place of the toolbox's own words, which
    /// know neither what it may name nor what that accepts.
    pub(crate) fn definitions(&self) -> Vec<LLMToolDefinition> {
        let mut definitions = Vec::new();
        if !(self.clusters.is_empty() && self.resources.is_empty()) {
            definitions.push(LLMToolDefinition {
                name: "list_command_targets".to_string(),
                description: "List the Kubernetes clusters and the infrastructure resources linked to this signal that OneUptime AI may inspect with read-only commands, with their clusterId or resourceId and the programs each resource runs. Call this once before run_kubectl or run_infrastructure_command if you are unsure which one to target.".to_string(),
                input_schema: json!({ "type": "object", "properties": {} }),
            });
        }
        if !self.resources.is_empty() {
            definitions.push(self.command_definition());
        }
        definitions
    }

    /// `run_infrastructure_command`: each resource it may name, and what each kind of them
    /// accepts.
    fn command_definition(&self) -> LLMToolDefinition {
        let resources: Vec<String> = self
            .resources
            .iter()
            .map(|resource| {
                let kind = resource.kind.to_policy_type().info();
                format!(
                    "- {} \"{}\" — resourceId: {} — programs: {}",
                    kind.display_name,
                    resource.name,
                    resource.id,
                    kind.programs.join(", ")
                )
            })
            .collect();
        let timeout = format!("Timeout in milliseconds (default {DEFAULT_AI_COMMAND_TIMEOUT_MS}, max {MAX_AI_COMMAND_TIMEOUT_MS}). Shortened automatically when the investigation's time limit is close.");
        LLMToolDefinition {
            name: "run_infrastructure_command".to_string(),
            description: format!("Run ONE read-only command on a linked infrastructure resource and get its output. The resources you may inspect:\n{}\n\nWhat each kind of resource accepts:\n\n{}\n\nOne command per call, written as the program followed by its arguments — never a shell line: pipes, redirects, ;, &&, $( ) and sudo are refused. Anything that changes a resource is refused here — this is an investigation — and so is anything that would read credentials; credential-looking values (passwords, tokens, keys, connection strings) are redacted from every output before you see it, so do not spend commands on them. Output is never cut off: a long output shows its first page and tells you how to read the rest with {READ_TOOL_OUTPUT_TOOL_NAME}. Run as many commands as the investigation needs.", resources.join("\n"), self.read_command_guides()),
            input_schema: json!({
                "type": "object",
                "properties": {
                    "resourceId": {
                        "type": "string",
                        "description": "The resourceId of the linked resource to inspect (from the context or list_command_targets)."
                    },
                    "command": {
                        "type": "string",
                        "description": "The command, starting with one of the resource's programs, as the list of what its kind accepts writes it. One line, no shell operators."
                    },
                    "rationale": {
                        "type": "string",
                        "description": "One sentence on what you expect this command to tell you — shown to humans on the timeline."
                    },
                    "timeoutInMs": { "type": "integer", "description": timeout }
                },
                "required": ["resourceId", "command", "rationale"]
            }),
        }
    }

    /// The read commands of each kind of resource, once for kinds that one policy judges: a
    /// Docker and a Podman host share theirs.
    fn read_command_guides(&self) -> String {
        let mut by_policy: Vec<(&'static str, Vec<PolicyKind>)> = Vec::new();
        for kind in PolicyKind::ALL {
            let mut resources = self.resources.iter();
            if !resources.any(|resource| resource.kind.to_policy_type() == kind) {
                continue;
            }
            let policy = tool_policy(kind).name();
            match by_policy.iter_mut().find(|(known, _)| *known == policy) {
                Some((_, kinds)) => kinds.push(kind),
                None => by_policy.push((policy, vec![kind])),
            }
        }
        let guides: Vec<String> = by_policy
            .iter()
            .filter_map(|(_, kinds)| {
                let names: Vec<&str> = kinds.iter().map(|kind| kind.info().display_name).collect();
                let guide = get_read_command_guide(*kinds.first()?);
                Some(format!(
                    "{} — read-only commands:\n{guide}",
                    names.join(" / ")
                ))
            })
            .collect();
        guides.join("\n\n")
    }
}

#[cfg(test)]
#[path = "command_reach_tests.rs"]
mod tests;
