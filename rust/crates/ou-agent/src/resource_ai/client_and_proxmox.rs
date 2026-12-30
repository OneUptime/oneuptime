//! Resource AI ingest client and data observability rounds.

use super::*;
use crate::ai_agent::ingest::{
    refused_gzipped_body, Ingest, IngestCall, IngestClient, IngestOutcomeKind,
};
use crate::ai_agent::session::AgentIdentity;

/// Registration response returned by `/resource-ai-agent-ingest/register`.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceRegisterResponse {
    #[serde(default)]
    pub agent_id: Option<String>,
    #[serde(default)]
    pub agent_key: Option<String>,
    #[serde(default)]
    pub resource_id: Option<String>,
}

/// Reads one work item for Data Observability: the agent's own reading of its database
/// ([`ou_database_agent::reader::collect_database`]), or a test's.
#[async_trait]
pub trait DataObservabilityCollect: Send + Sync + std::fmt::Debug {
    /// What the work item's database holds, or why it could not be read; never fails.
    async fn collect(&self, work: &DatabaseAgentWork) -> DatabaseAgentReport;
}

/// The agent's own reading, with the logins and endpoint of its environment.
#[derive(Debug, Clone)]
pub struct DatabaseAgentCollect {
    settings: DataObservabilitySettings,
    target: (Option<String>, Option<u16>),
}

impl DatabaseAgentCollect {
    /// Reads with `settings`, reporting the database as `env` names it.
    pub fn new(settings: DataObservabilitySettings, env: &EnvSource) -> Self {
        let target = report_target(env, &settings);
        Self { settings, target }
    }
}

#[async_trait]
impl DataObservabilityCollect for DatabaseAgentCollect {
    async fn collect(&self, work: &DatabaseAgentWork) -> DatabaseAgentReport {
        collect_database(
            work,
            self.settings.reader.as_ref(),
            self.target.0.clone(),
            self.target.1,
        )
        .await
    }
}

/// What the agent registers with: who it is, and what it reports of itself.
pub(super) fn registration_body(
    config: &ResourceAiConfig,
    protected_targets: &[String],
    posture: Value,
) -> Value {
    let mut body = json!({
        "agentId": config.agent_id,
        "agentVersion": config.agent_version,
        "resourceType": config.resource_type.map(|rt| rt.info().wire_name),
        "resourceIdentifier": config.resource_identifier,
        "resourceName": config.resource_identifier,
        "allowWrites": config.allow_writes,
        "writeTargets": config.write_targets,
        "protectedTargets": protected_targets,
        "posture": posture,
    });
    // Only an id the agent was given: which resource any other serves is OneUptime's to find,
    // by its identity, each time it registers.
    let given = config.database.resource_id.as_ref();
    if let Some(id) = given.or(config.cloud_account_id.as_ref()) {
        body["resourceId"] = json!(id);
    }
    body
}

/// The path of the resource AI agents' API on the server.
const RESOURCE_AI_INGEST_PATH: &str = "/resource-ai-agent-ingest";

/// A resource AI agent's way to `/resource-ai-agent-ingest`, with the identity it has there.
#[derive(Debug, Clone)]
pub struct ResourceAiIngestClient {
    ingest: IngestClient,
    /// What it was given when it registered.
    identity: Arc<RwLock<Option<AgentIdentity>>>,
}

impl ResourceAiIngestClient {
    /// Asks the server at `base_url` with `ingestion_key` to register.
    #[cfg(any(test, feature = "testkit"))]
    pub fn new(base_url: &str, ingestion_key: &str, http: Client) -> Self {
        Self::of_version(base_url, ingestion_key, "", http)
    }

    /// The same, as an agent of this version.
    pub(super) fn of_version(
        base_url: &str,
        ingestion_key: &str,
        version: &str,
        http: Client,
    ) -> Self {
        let version = if version.is_empty() { "dev" } else { version };
        Self {
            ingest: IngestClient::new(
                base_url,
                RESOURCE_AI_INGEST_PATH,
                ingestion_key,
                format!("oneuptime-resource-ai-agent/{version}"),
                "ONEUPTIME_URL",
                http,
            ),
            identity: Arc::new(RwLock::new(None)),
        }
    }

    /// The way to OneUptime alone, for the loop, which keeps the identity itself.
    pub(super) fn ingest(&self) -> Arc<IngestClient> {
        Arc::new(self.ingest.clone())
    }

    /// What every call after registering is signed with; `None` while the agent is not
    /// registered.
    pub(super) fn set_identity(&self, identity: Option<AgentIdentity>) {
        *self.identity.write() = identity;
    }

    /// The id the agent was given when it registered.
    pub fn agent_id(&self) -> Option<String> {
        let identity = self.identity.read();
        identity.as_ref().map(|identity| identity.agent_id.clone())
    }

    fn signed(&self, agent_id: &str, mut body: Value) -> Value {
        body["agentId"] = json!(agent_id);
        if let Some(identity) = &*self.identity.read() {
            body["agentKey"] = json!(identity.agent_key);
        }
        body
    }

    pub async fn register(
        &self,
        config: &ResourceAiConfig,
        protected_targets: &[String],
    ) -> Result<ResourceRegisterResponse, AgentError> {
        self.register_with_continuity(config, protected_targets, None)
            .await
    }

    /// Registers the agent as it is configured, with the key it had before if it had one, and
    /// keeps the `agentId` and `agentKey` it is given.
    pub async fn register_with_continuity(
        &self,
        config: &ResourceAiConfig,
        protected_targets: &[String],
        previous_agent_key: Option<&str>,
    ) -> Result<ResourceRegisterResponse, AgentError> {
        let posture = config.build_posture(protected_targets);
        let mut body = registration_body(config, protected_targets, posture);
        if let Some(previous) = previous_agent_key {
            body["previousAgentKey"] = json!(previous);
        }
        let call = IngestCall::new("/register", body).with_settings_key();
        let answer = self.ingest.post(call).await;
        if answer.kind != IngestOutcomeKind::Ok {
            return Err(AgentError::Http(answer.said()));
        }
        let body = Value::Object(answer.body.unwrap_or_default());
        let registered: ResourceRegisterResponse = serde_json::from_value(body)?;
        let given = registered
            .agent_id
            .clone()
            .zip(registered.agent_key.clone());
        self.set_identity(given.map(|(agent_id, agent_key)| AgentIdentity {
            agent_id,
            agent_key,
            resource_id: registered.resource_id.clone(),
            resource_name: None,
        }));
        Ok(registered)
    }

    /// Asks `/data-observability/work` for this agent's due databases (`{ agentId, agentKey }`):
    /// the work items read strictly, and whether the server has no Data Observability (404,
    /// 501 or `code: api_missing`).
    pub async fn poll_data_observability_work(
        &self,
        agent_id: &str,
    ) -> Result<(Vec<DatabaseAgentWork>, bool), AgentError> {
        let body = self.signed(agent_id, json!({}));
        let call = IngestCall::new(DATABASE_AGENT_WORK_ROUTE, body);
        let answer = self.ingest.post(call).await;
        let is_missing = answer.kind == IngestOutcomeKind::ApiMissing
            || answer.status == Some(501)
            || answer.text("code") == Some("api_missing");
        if is_missing {
            return Ok((Vec::new(), true));
        }
        if answer.kind != IngestOutcomeKind::Ok {
            return Err(AgentError::Http(answer.message));
        }
        let body = Value::Object(answer.body.unwrap_or_default());
        Ok((read_database_agent_work_list(&body), false))
    }

    /// Reports one collection to `/data-observability/result` (`{ agentId, agentKey,
    /// ...report }`), compressed, as Node's agent sent it; as it is where the server cannot
    /// read it so.
    pub async fn submit_data_observability_result(
        &self,
        report: &DatabaseAgentReport,
    ) -> Result<(), AgentError> {
        let agent_id = self.agent_id().unwrap_or_default();
        let body = self.signed(&agent_id, serde_json::to_value(report)?);
        let mut call = IngestCall::new(DATABASE_AGENT_RESULT_ROUTE, body)
            .within(DATA_OBSERVABILITY_REPORT_TIMEOUT);
        call.is_compressed = true;
        let mut answer = self.ingest.post(call.clone()).await;
        if refused_gzipped_body(&answer) {
            call.is_compressed = false;
            answer = self.ingest.post(call).await;
        }
        if answer.kind == IngestOutcomeKind::Ok {
            return Ok(());
        }
        Err(AgentError::Http(answer.message))
    }
}

/// The Data Observability rounds of an agent (`DataObservabilityCollector.start`), one at a
/// time until `shutdown`: the first a little after start-up, then `interval` after each ends. A
/// server that has no Data Observability is said so once and left for
/// [`DATA_OBS_API_MISSING_BACKOFF`]; an agent not registered yet asks for nothing.
pub async fn run_data_observability_rounds(
    client: ResourceAiIngestClient,
    collect: Arc<dyn DataObservabilityCollect>,
    mut shutdown: watch::Receiver<bool>,
    first_round_delay: Duration,
    interval: Duration,
) {
    let mut has_said_missing = false;
    let mut wait = first_round_delay;
    loop {
        tokio::select! {
            // Stop on `true`, and also once the shutdown sender is gone.
            _ = async { shutdown.wait_for(|stop| *stop).await.map(drop) } => return,
            () = tokio::time::sleep(wait) => {}
        }
        wait = interval;
        let Some(agent_id) = client.agent_id() else {
            continue;
        };
        let round = tokio::select! {
            _ = async { shutdown.wait_for(|stop| *stop).await.map(drop) } => return,
            round = run_data_observability_round(&client, &agent_id, collect.as_ref()) => round,
        };
        match round {
            Ok((_, Some(backoff))) => {
                wait = backoff;
                if !has_said_missing {
                    has_said_missing = true;
                    warn!(
                        route = DATABASE_AGENT_WORK_ROUTE,
                        "This OneUptime server hands out no Data Observability work: upgrade it to this agent's version. Asking again every five minutes."
                    );
                }
            }
            Ok((_, None)) => has_said_missing = false,
            Err(err) => {
                debug!(error = %err, "could not ask OneUptime for Data Observability work");
            }
        }
    }
}

/// One Data Observability round (`DataObservabilityCollector.round`): ask for work, read each
/// database handed out, and report each - every database handed out is answered, so its page
/// says why it was not read. Returns how many were reported, and how long to leave a server
/// that has no Data Observability ([`DATA_OBS_API_MISSING_BACKOFF`]).
pub async fn run_data_observability_round(
    client: &ResourceAiIngestClient,
    agent_id: &str,
    collect: &dyn DataObservabilityCollect,
) -> Result<(usize, Option<Duration>), AgentError> {
    let (work_items, api_missing) = client.poll_data_observability_work(agent_id).await?;
    if api_missing {
        return Ok((0, Some(DATA_OBS_API_MISSING_BACKOFF)));
    }
    let mut submitted = 0usize;
    for item in &work_items {
        let report = collect.collect(item).await;
        if let Err(err) = client.submit_data_observability_result(&report).await {
            warn!(
                data_store_id = %report.data_store_id,
                error = %err,
                "OneUptime did not accept the Data Observability collection of a database"
            );
            continue;
        }
        submitted += 1;
    }
    Ok((submitted, None))
}
