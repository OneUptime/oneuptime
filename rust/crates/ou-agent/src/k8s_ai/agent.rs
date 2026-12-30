//! The AI agent of a Kubernetes cluster at work with OneUptime: what it registers with, the jobs
//! it takes, and its sentences (Node's `agents/KubernetesAIAgent/Agent.ts` and
//! `Registration.ts`). The loop is the one all AI agents share.

use super::{
    get_k8s_job_refusal, parse_claimed_k8s_job, ClaimedK8sJob, K8sAgentPosture, KubectlExecutor,
    K8S_AI_INGEST_PATH, REFUSED_PREFIX,
};
use crate::ai_agent::ingest::{as_sentence, IngestClient, IngestOutcomeKind, IngestResponse};
use crate::ai_agent::jobs::{JobReport, ReadyCommand, StopRequest};
use crate::ai_agent::session::AgentIdentity;
use crate::ai_agent::{AgentPace, AgentWords, AiAgent, AiAgentKind, RegistrationPace};
use crate::framework::{build_http_client_with_proxy, AgentResult, CollectorContext};
use async_trait::async_trait;
use reqwest::Client;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

/// How long a running command has to end once the agent is told to stop: a pod has 30 seconds
/// until it is ended.
const STOP_GRACE: Duration = Duration::from_secs(20);

/// How the agent reaches OneUptime, and how often.
pub(super) struct AgentSettings {
    pub(super) oneuptime_url: String,
    pub(super) api_key: String,
    pub(super) claim_every: Duration,
    pub(super) claim_wait_seconds: u64,
    pub(super) heartbeat_every: Duration,
    pub(super) renew_every: Duration,
    pub(super) registration: RegistrationPace,
}

/// Serves OneUptime until the agent is told to stop.
pub(super) async fn run(
    ctx: &CollectorContext,
    settings: AgentSettings,
    executor: KubectlExecutor,
    posture: K8sAgentPosture,
    stop: watch::Receiver<bool>,
) -> AgentResult<()> {
    let config = &ctx.config;
    // A redirect is not followed: the log says what to set instead.
    let http = build_http_client_with_proxy(
        config.http_proxy.as_deref(),
        config.https_proxy.as_deref(),
        config.no_proxy.as_deref(),
        Duration::from_secs(60),
        false,
    )?;
    let (url, key) = (&settings.oneuptime_url, &settings.api_key);
    let ingest = ingest_client(url, key, &config.agent_version, http);
    let pace = AgentPace {
        claim_every: settings.claim_every,
        claim_wait_seconds: settings.claim_wait_seconds,
        heartbeat_every: settings.heartbeat_every,
        renew_every: settings.renew_every,
        stop_grace: STOP_GRACE,
        registration: settings.registration,
    };
    let executor = Arc::new(executor);
    let kind = KubernetesAgent {
        executor: Arc::clone(&executor),
        posture,
        version: config.agent_version.clone(),
    };
    let health = Arc::clone(&ctx.health);
    let agent = AiAgent::new(Arc::new(kind), Arc::new(ingest), words(), pace, health);
    let ended = agent.run(stop).await;
    executor.sweep_orphaned_job_dirs();
    ended
}

/// The agent's way to OneUptime; `http` must not follow redirects.
pub(super) fn ingest_client(url: &str, key: &str, version: &str, http: Client) -> IngestClient {
    IngestClient::new(
        url,
        K8S_AI_INGEST_PATH,
        key,
        format!("oneuptime-kubernetes-ai-agent/{version}"),
        "ONEUPTIME_URL (oneuptime.url on the chart)",
        http,
    )
}

fn words() -> AgentWords {
    AgentWords {
        connected: "Connected to OneUptime as this cluster's Kubernetes AI agent.".to_string(),
        api_missing: "This OneUptime server does not have the Kubernetes AI agent API (it needs the same OneUptime version as this chart, or newer). Upgrade OneUptime, or install the chart version that matches your server.".to_string(),
        no_identity: "OneUptime accepted the registration but did not send an agent id and key. Upgrade OneUptime to the version that matches this chart.".to_string(),
        waits_for: vec![
            (
                "previous_instance_online",
                "Waiting for this cluster's previous AI agent to go offline".to_string(),
            ),
            (
                "legacy_runner_online",
                "Waiting for this cluster's previous in-cluster Runner to stop (it does during a chart upgrade)".to_string(),
            ),
        ],
        two_agents: None,
        did_not_run: "The Kubernetes AI agent did not run this command".to_string(),
        not_run_while_stopping: "The Kubernetes AI agent did not run this command: it was shutting down (a restart or a chart upgrade). Try again in a minute.".to_string(),
    }
}

struct KubernetesAgent {
    executor: Arc<KubectlExecutor>,
    posture: K8sAgentPosture,
    version: String,
}

impl AiAgentKind for KubernetesAgent {
    fn registration(&self) -> Value {
        json!({
            "clusterName": self.posture.cluster_identifier,
            "agentVersion": self.version,
            "posture": self.posture,
        })
    }

    fn heartbeat(&self) -> Value {
        json!({ "agentVersion": self.version, "posture": self.posture })
    }

    fn describe_refusal(&self, refusal: &IngestResponse) -> String {
        let said = as_sentence(&refusal.said());
        let refused = format!("OneUptime refused the registration: {said}");
        match refusal.text("reason") {
            Some("cluster_name_invalid") => {
                format!("{refused} Fix clusterName on the Kubernetes agent chart.")
            }
            None if refusal.kind == IngestOutcomeKind::Auth => format!("OneUptime refused the agent's API key: {said} Check oneuptime.apiKey on the Kubernetes agent chart, it must be an unpinned telemetry ingestion key of this project."),
            _ => refused,
        }
    }

    fn identity_changed(&self, _identity: Option<&AgentIdentity>) {}

    fn prepare(
        &self,
        _identity: &AgentIdentity,
        job: &Value,
    ) -> Result<Box<dyn ReadyCommand>, String> {
        let job = parse_claimed_k8s_job(job)
            .ok_or_else(|| format!("{REFUSED_PREFIX}: the job arrived without a command."))?;
        if let Some(refusal) = get_k8s_job_refusal(&job) {
            return Err(refusal);
        }
        let args = self.executor.validate_job(&job)?;
        Ok(Box::new(KubectlCommand {
            executor: Arc::clone(&self.executor),
            shown: format!("kubectl {}", args.join(" ")),
            job,
        }))
    }
}

/// A kubectl command the agent may run on its cluster.
struct KubectlCommand {
    executor: Arc<KubectlExecutor>,
    shown: String,
    job: ClaimedK8sJob,
}

#[async_trait]
impl ReadyCommand for KubectlCommand {
    fn shown(&self) -> String {
        self.shown.clone()
    }

    fn tier(&self) -> &str {
        let tier = self.job.payload.get("tier").and_then(Value::as_str);
        tier.unwrap_or("(not said)")
    }

    async fn run(&self, _stop: StopRequest) -> JobReport {
        self.executor.execute(&self.job).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::k8s_ai::ServiceAccountPaths;
    use crate::resource_ai::{AgentAiFixesMode, AgentAiSettings};
    use serde_json::Map;
    use std::path::PathBuf;

    fn test_agent() -> KubernetesAgent {
        KubernetesAgent {
            executor: Arc::new(KubectlExecutor {
                cluster_name: "prod".to_string(),
                writes_off: None,
                allow_node_operations: false,
                write_namespaces: Vec::new(),
                pod_namespace: None,
                api_server: None,
                service_account: ServiceAccountPaths {
                    token: PathBuf::new(),
                    ca: PathBuf::new(),
                    namespace: PathBuf::new(),
                },
                kubectl_binary: "kubectl".to_string(),
                tmp_dir: PathBuf::from("/tmp"),
                spawn_path: "/usr/bin:/bin".to_string(),
            }),
            posture: K8sAgentPosture {
                cluster_identifier: "prod".to_string(),
                in_cluster: false,
                allow_writes: false,
                allow_node_operations: false,
                write_namespaces: Vec::new(),
                pod_namespace: None,
                kubectl_version: None,
                agent_chart_version: None,
                ai_settings: AgentAiSettings {
                    investigation: true,
                    fixes: AgentAiFixesMode::Disabled,
                    is_configured: false,
                },
            },
            version: "1.0.0".to_string(),
        }
    }

    #[test]
    fn describe_refusal_formats_cluster_name_auth_and_generic_reasons() {
        let agent = test_agent();

        let mut bad_cluster_body = Map::new();
        bad_cluster_body.insert("reason".to_string(), json!("cluster_name_invalid"));
        let bad_cluster = IngestResponse {
            kind: IngestOutcomeKind::Other,
            status: Some(400),
            body: Some(bad_cluster_body),
            message: "bad cluster name".to_string(),
            retry_after: None,
        };
        assert!(agent
            .describe_refusal(&bad_cluster)
            .contains("Fix clusterName on the Kubernetes agent chart."));

        let auth = IngestResponse {
            kind: IngestOutcomeKind::Auth,
            status: Some(401),
            body: None,
            message: "unauthorized".to_string(),
            retry_after: None,
        };
        assert!(agent
            .describe_refusal(&auth)
            .contains("Check oneuptime.apiKey on the Kubernetes agent chart"));

        let generic = IngestResponse {
            kind: IngestOutcomeKind::Other,
            status: Some(403),
            body: None,
            message: "project suspended".to_string(),
            retry_after: None,
        };
        let msg = agent.describe_refusal(&generic);
        assert!(msg.contains("OneUptime refused the registration:"));
        assert!(msg.contains("project suspended."));
    }
}
