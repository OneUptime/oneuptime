//! What the chart sets for the AI agent of a cluster, and what is missing or wrong in it (Node's
//! `parseConfig`), in the words of its log and of `/status`. With anything missing the agent
//! stays up, does nothing and sends its key nowhere.

use super::{resolve_k8s_ai_agent_key, resolve_k8s_cluster_name, K8sAgentPosture};
use crate::ai_agent::ingest::{is_http_address, without_login};
use crate::ai_agent::status::{say_what_ai_may_do, ClusterStatus};
use crate::health::HealthState;
use ou_config::EnvSource;
use serde_json::json;
use tracing::{info, warn};

/// Whether kubectl may change the cluster.
pub(super) const ALLOW_WRITES_ENV: &str = "ONEUPTIME_KUBECTL_ALLOW_WRITES";
/// Whether it may cordon, drain and taint nodes too.
pub(super) const ALLOW_NODE_OPERATIONS_ENV: &str = "ONEUPTIME_KUBECTL_ALLOW_NODE_OPERATIONS";
/// The version of the chart that runs the agent.
pub(super) const CHART_VERSION_ENV: &str = "ONEUPTIME_KUBERNETES_AGENT_CHART_VERSION";

/// Where the agent finds OneUptime, its key, and the cluster it serves. What is not set is empty.
pub(super) struct ChartSettings {
    pub(super) oneuptime_url: String,
    pub(super) api_key: String,
    pub(super) cluster_name: String,
}

impl ChartSettings {
    pub(super) fn of(env: &EnvSource) -> Self {
        Self {
            oneuptime_url: env.get_non_empty("ONEUPTIME_URL").unwrap_or_default(),
            api_key: resolve_k8s_ai_agent_key(env).unwrap_or_default(),
            cluster_name: resolve_k8s_cluster_name(env).unwrap_or_default(),
        }
    }

    /// Says in the log and on `/status` which agent this is.
    pub(super) fn introduce(&self, env: &EnvSource, agent_version: &str, health: &HealthState) {
        let cluster = Some(&self.cluster_name).filter(|name| !name.is_empty());
        let chart_version = env.get_non_empty(CHART_VERSION_ENV);
        info!(
            cluster = cluster.map(String::as_str),
            oneuptime_url = %without_login(&self.oneuptime_url),
            agent_version,
            chart_version = chart_version.as_deref(),
            "Starting the Kubernetes AI agent"
        );
        health.note_ai_agent(|status| {
            status.agent_version = Some(agent_version.to_string());
            status.resource_identifier = cluster.cloned();
            status.cluster = Some(ClusterStatus {
                cluster_name: cluster.cloned(),
                ..ClusterStatus::default()
            });
        });
    }

    /// What keeps the agent from starting, each with what to set on the chart.
    pub(super) fn problems(&self) -> Vec<String> {
        let url = &self.oneuptime_url;
        let address = if url.is_empty() {
            Some(
                "ONEUPTIME_URL is not set. Set oneuptime.url on the Kubernetes agent chart."
                    .to_string(),
            )
        } else {
            let shown = without_login(url);
            (!is_http_address(url)).then(|| format!("ONEUPTIME_URL=\"{shown}\" is not an http(s) URL. Set oneuptime.url on the Kubernetes agent chart to your OneUptime address, e.g. https://oneuptime.com."))
        };
        let key = self.api_key.is_empty().then(|| "ONEUPTIME_INGESTION_KEY (or legacy ONEUPTIME_API_KEY) is not set. Set oneuptime.ingestionKey on the Kubernetes agent chart (the same telemetry ingestion key the collector uses).".to_string());
        let cluster = self.cluster_name.is_empty().then(|| "ONEUPTIME_KUBERNETES_CLUSTER_NAME is not set. Set clusterName on the Kubernetes agent chart.".to_string());
        [address, key, cluster].into_iter().flatten().collect()
    }
}

/// What to say of the switches that are set to neither "true" nor "false", and so are off.
pub(super) fn switch_warnings(env: &EnvSource) -> impl Iterator<Item = String> + '_ {
    let switches = [
        (ALLOW_WRITES_ENV, "kubectl writes"),
        (ALLOW_NODE_OPERATIONS_ENV, "node operations"),
    ];
    switches.into_iter().filter_map(move |(name, what)| {
        let value = env.get_non_empty(name)?;
        let is_known = ["true", "false"]
            .iter()
            .any(|known| value.eq_ignore_ascii_case(known));
        (!is_known).then(|| format!("{name}=\"{value}\" is not \"true\" or \"false\", so {what} stay off. Set it to \"true\" to allow them."))
    })
}

/// Says once, as the agent starts, what it reaches of its cluster and what it may change there
/// (`logPosture`), and takes that down for `/status`.
pub(super) fn say_posture(posture: &K8sAgentPosture, health: &HealthState) {
    health.note_ai_agent(|status| status.take_posture(&json!(posture)));
    let writes = if !posture.allow_writes {
        "off (read-only)".to_string()
    } else if posture.write_namespaces.is_empty() {
        "whole cluster".to_string()
    } else {
        posture.write_namespaces.join(",")
    };
    info!(
        in_cluster = posture.in_cluster,
        %writes,
        node_operations = posture.allow_node_operations,
        pod_namespace = posture.pod_namespace.as_deref(),
        kubectl = posture.kubectl_version.as_deref(),
        "Cluster access"
    );
    let set_by = if posture.ai_settings.is_configured {
        "the chart (aiAgent.investigation, aiAgent.fixes)"
    } else {
        "the agent's defaults: this release sets neither aiAgent.investigation nor aiAgent.fixes, so the settings chosen on this cluster's AI agent page are kept"
    };
    say_what_ai_may_do(&posture.ai_settings, "cluster", set_by);
    if !posture.in_cluster {
        warn!("This agent is not running as a pod with a mounted ServiceAccount token (KUBERNETES_SERVICE_HOST/PORT or the token is missing), so it will refuse every kubectl command. Run it through the Kubernetes agent chart.");
    }
    if posture.kubectl_version.is_none() {
        warn!("kubectl was not found on PATH; every kubectl command will fail. Use the oneuptime/agent image, which includes it.");
    }
}
