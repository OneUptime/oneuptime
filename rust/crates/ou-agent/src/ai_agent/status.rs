//! What an AI agent knows about itself, for `/status` (Node's `AgentStatus.ts`): with its log the
//! first place to look when its page in OneUptime says that it is not connected. Never a key.

use super::ingest::{IngestOutcomeKind, IngestResponse};
use super::session::AgentIdentity;
use super::{stopped, AiAgent};
use crate::health::HealthState;
use crate::resource_ai::{AgentAiFixesMode, AgentAiSettings};
use chrono::{SecondsFormat, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;
use tracing::{error, info};

/// What `/status` holds of an AI agent, next to what it holds of every agent. What is not known
/// yet, or does not apply to the kind of agent, is `null`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AiAgentStatus {
    /// Whether it is registered with OneUptime right now.
    pub registered: bool,
    /// The kind of resource it serves: `DockerHost`.
    pub resource_type: Option<String>,
    /// The name it serves the resource under.
    pub resource_identifier: Option<String>,
    /// The resource in OneUptime it was registered for.
    pub resource_id: Option<String>,
    /// What that one is called there.
    pub resource_name: Option<String>,
    pub agent_version: Option<String>,
    pub last_registered_at: Option<String>,
    pub last_heartbeat_at: Option<String>,
    /// The last thing that went wrong between it and OneUptime.
    pub last_error: Option<String>,
    pub last_error_at: Option<String>,
    /// What is missing or wrong in its settings: with any of it, it does nothing.
    pub config_problems: Vec<String>,
    pub allow_writes: Option<bool>,
    pub write_targets: Option<Vec<String>>,
    pub protected_targets: Option<Vec<String>>,
    /// What answers for the resource, with its version.
    pub tool_version: Option<String>,
    /// Whether it reaches the resource.
    pub reachable: Option<bool>,
    /// Why not.
    pub reach_error: Option<String>,
    /// Whether AI may investigate through it.
    pub ai_investigation: Option<bool>,
    /// How far AI's fixes may go by themselves, as its settings write it.
    pub ai_fixes: Option<String>,
    /// Whether its own settings say so; else these are its defaults, which hold only where
    /// nobody chose on its page in OneUptime.
    pub ai_settings_configured: Option<bool>,
    /// When its last command ended.
    pub last_job_at: Option<String>,
    /// What the agent of a Kubernetes cluster says besides.
    #[serde(flatten)]
    pub cluster: Option<ClusterStatus>,
}

/// Where the agent of a Kubernetes cluster runs, and what it may change there.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClusterStatus {
    pub cluster_name: Option<String>,
    /// Whether it runs as a pod of the cluster, with a ServiceAccount.
    pub in_cluster: Option<bool>,
    /// Whether it may cordon, drain and taint nodes.
    pub allow_node_operations: Option<bool>,
    /// The namespaces it may change; an empty list stands for the whole cluster.
    pub write_namespaces: Option<Vec<String>>,
    /// The namespace of its own pod.
    pub pod_namespace: Option<String>,
    pub kubectl_version: Option<String>,
}

/// This moment, as the server writes times.
fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

impl AiAgentStatus {
    pub(crate) fn note_error(&mut self, message: &str) {
        self.last_error = Some(message.to_string());
        self.last_error_at = Some(now());
    }

    /// It is registered as `identity`, and what went wrong before that is over.
    pub(super) fn note_registered(&mut self, identity: &AgentIdentity) {
        self.registered = true;
        self.resource_id.clone_from(&identity.resource_id);
        self.resource_name.clone_from(&identity.resource_name);
        self.last_registered_at = Some(now());
        self.last_error = None;
        self.last_error_at = None;
    }

    /// Takes over what the agent reports of itself and its resource.
    pub(crate) fn take_posture(&mut self, posture: &Value) {
        let text = |name: &str| posture[name].as_str().map(str::to_string);
        let list = |name: &str| {
            let entries = posture[name].as_array()?.iter();
            Some(
                entries
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect(),
            )
        };
        self.resource_type = text("resourceType");
        self.resource_identifier = text("resourceIdentifier").or_else(|| text("clusterIdentifier"));
        self.allow_writes = posture["allowWrites"].as_bool();
        self.write_targets = list("writeTargets");
        self.protected_targets = list("protectedTargets");
        self.tool_version = text("toolVersion");
        self.reachable = posture["reachable"].as_bool();
        self.reach_error = text("reachError");
        let ai = &posture["aiSettings"];
        let fixes = ai["fixes"].as_str().and_then(AgentAiFixesMode::parse);
        self.ai_investigation = ai["investigation"].as_bool();
        self.ai_fixes = fixes.map(|fixes| fixes.setting().to_string());
        self.ai_settings_configured = ai["isConfigured"].as_bool();
        self.cluster = text("clusterIdentifier").map(|cluster| ClusterStatus {
            cluster_name: Some(cluster),
            in_cluster: posture["inCluster"].as_bool(),
            allow_node_operations: posture["allowNodeOperations"].as_bool(),
            write_namespaces: list("writeNamespaces"),
            pod_namespace: text("podNamespace"),
            kubectl_version: text("kubectlVersion"),
        });
    }
}

/// Says what keeps an agent from starting, and stays up without doing anything
/// (`stayMisconfigured`): one that ended would start over and over again. `why` says so for the
/// kind of agent.
pub(crate) async fn stay_misconfigured(
    agent: &str,
    why: &str,
    problems: Vec<String>,
    health: &HealthState,
    stop: &mut watch::Receiver<bool>,
) {
    for problem in &problems {
        error!("{problem}");
    }
    error!("The {agent} cannot start until the settings above are fixed. It stays up ({why}) but does nothing.");
    health.set_phase("misconfigured");
    health.note_ai_agent(|status| status.config_problems = problems);
    stopped(stop).await;
    health.set_phase("stopping");
}

/// Says how far OneUptime AI may go on this `noun`, and who says so.
pub(crate) fn say_what_ai_may_do(settings: &AgentAiSettings, noun: &str, set_by: &str) {
    info!(
        investigation = if settings.investigation { "on" } else { "off" },
        fixes = settings.fixes.setting(),
        %set_by,
        "What OneUptime AI may do on this {noun}"
    );
}

impl AiAgent {
    pub(super) fn note_error(&self, message: &str) {
        self.health
            .note_ai_agent(|status| status.note_error(message));
    }

    /// Takes down what the agent reports of itself in `body`.
    pub(super) fn note_report(&self, body: &Value) {
        let version = body["agentVersion"].as_str().map(str::to_string);
        self.health.note_ai_agent(|status| {
            status.agent_version = version;
            status.take_posture(&body["posture"]);
        });
    }

    /// Takes down how OneUptime answered a heartbeat.
    pub(super) fn note_heartbeat(&self, answer: &IngestResponse) {
        self.health.note_ai_agent(|status| {
            if answer.kind == IngestOutcomeKind::Ok {
                status.last_heartbeat_at = Some(now());
            } else {
                status.note_error(&answer.message);
            }
        });
    }

    pub(super) fn note_job_ended(&self) {
        self.health.set_running_job(None);
        self.health
            .note_ai_agent(|status| status.last_job_at = Some(now()));
    }
}
