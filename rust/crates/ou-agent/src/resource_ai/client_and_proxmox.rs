//! Resource AI ingest client, data observability rounds, and Proxmox guest power task polling.

use super::*;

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

/// What a key made for one cloud account's AI agent begins with.
const CLOUD_AI_AGENT_KEY_PREFIX: &str = "ouca_";

/// HTTP client for `/resource-ai-agent-ingest/*`.
#[derive(Debug, Clone)]
pub struct ResourceAiIngestClient {
    base_url: String,
    ingestion_key: String,
    http: Client,
    agent_id: Arc<RwLock<Option<String>>>,
    agent_key: Arc<RwLock<Option<String>>>,
}

impl ResourceAiIngestClient {
    pub fn new(base_url: &str, ingestion_key: &str, http: Client) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            ingestion_key: ingestion_key.to_string(),
            http,
            agent_id: Arc::new(RwLock::new(None)),
            agent_key: Arc::new(RwLock::new(None)),
        }
    }

    /// Sets the registered `agentId` and `agentKey` sent on all post-register calls.
    pub fn set_credentials(&self, agent_id: Option<String>, agent_key: Option<String>) {
        *self.agent_id.write() = agent_id;
        *self.agent_key.write() = agent_key;
    }

    /// Returns the registered `agentId`, if any.
    pub fn agent_id(&self) -> Option<String> {
        self.agent_id.read().clone()
    }

    /// Returns the currently stored `agentKey`, if any.
    pub fn agent_key(&self) -> Option<String> {
        self.agent_key.read().clone()
    }

    fn endpoint(&self, suffix: &str) -> String {
        format!("{}/resource-ai-agent-ingest{suffix}", self.base_url)
    }

    fn auth_headers(&self) -> Result<HeaderMap, AgentError> {
        let mut headers = HeaderMap::new();
        headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
        let token = HeaderValue::from_str(&self.ingestion_key).map_err(|err| {
            AgentError::Config(ConfigError::InvalidValue {
                key: "ONEUPTIME_INGESTION_KEY".to_string(),
                reason: err.to_string(),
            })
        })?;
        headers.insert("x-oneuptime-token", token);
        Ok(headers)
    }

    fn attach_identity(&self, body: &mut Value, agent_id_fallback: Option<&str>) {
        let effective_id = agent_id_fallback
            .map(str::to_string)
            .or_else(|| self.agent_id.read().clone());
        if let Some(id) = effective_id {
            body["agentId"] = Value::String(id);
        }
        if let Some(key) = self.agent_key.read().clone() {
            body["agentKey"] = Value::String(key);
        }
    }

    pub async fn register(
        &self,
        config: &ResourceAiConfig,
        protected_targets: &[String],
    ) -> Result<ResourceRegisterResponse, AgentError> {
        self.register_with_continuity(config, protected_targets, None)
            .await
    }

    /// Registers the resource AI agent with nested `posture` and optional `previousAgentKey`,
    /// persisting the returned `agentId` & `agentKey`.
    pub async fn register_with_continuity(
        &self,
        config: &ResourceAiConfig,
        protected_targets: &[String],
        previous_agent_key: Option<&str>,
    ) -> Result<ResourceRegisterResponse, AgentError> {
        self.register_with_posture(
            config,
            protected_targets,
            config.build_posture(protected_targets),
            previous_agent_key,
        )
        .await
    }

    /// The same, with the posture as the agent built it (what its executor last saw too).
    pub async fn register_with_posture(
        &self,
        config: &ResourceAiConfig,
        protected_targets: &[String],
        posture: Value,
        previous_agent_key: Option<&str>,
    ) -> Result<ResourceRegisterResponse, AgentError> {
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
        if let Some(prev) = previous_agent_key.filter(|s| !s.trim().is_empty()) {
            body["previousAgentKey"] = Value::String(prev.to_string());
        }
        // Only an id the agent was given: which resource any other serves is OneUptime's to find,
        // by its identity, each time it registers.
        let given = config.database.resource_id.as_ref();
        if let Some(id) = given.or(config.cloud_account_id.as_ref()) {
            body["resourceId"] = json!(id);
        }
        let resp = self
            .http
            .post(self.endpoint("/register"))
            .headers(self.auth_headers()?)
            .json(&body)
            .send()
            .await
            .map_err(transport_error)?;
        let status = resp.status();
        if !status.is_success() {
            let answer: Value = resp.json().await.unwrap_or_default();
            return Err(AgentError::Http(self.describe_refusal(status, &answer)));
        }
        let parsed: ResourceRegisterResponse =
            resp.json().await.unwrap_or(ResourceRegisterResponse {
                agent_id: Some(config.agent_id.clone()),
                agent_key: None,
                resource_id: None,
            });
        let stored_id = parsed
            .agent_id
            .clone()
            .unwrap_or_else(|| config.agent_id.clone());
        *self.agent_id.write() = Some(stored_id);
        if let Some(key) = &parsed.agent_key {
            *self.agent_key.write() = Some(key.clone());
        }
        Ok(parsed)
    }

    /// Why the agent was not registered, in OneUptime's own words, which say what helps
    /// (`describeRefusal`).
    fn describe_refusal(&self, status: StatusCode, answer: &Value) -> String {
        let said = |field: &str| answer.get(field).and_then(Value::as_str);
        let Some(why) = said("message").or_else(|| said("error")) else {
            let status = status.as_u16();
            return format!("resource AI register failed with HTTP {status}");
        };
        let is_of_its_account = self.ingestion_key.starts_with(CLOUD_AI_AGENT_KEY_PREFIX);
        match (said("reason"), status) {
            (Some("agent_key_required"), _) => format!("OneUptime refused the project's telemetry ingestion key for this Cloud AI agent: {why}"),
            (Some("previous_instance_online"), _) => format!("Waiting for this resource's previous AI agent to go offline: {why}"),
            (None, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) if is_of_its_account => {
                format!("OneUptime refused the agent's key (ONEUPTIME_AI_AGENT_KEY): {why}")
            }
            (None, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) => {
                format!("OneUptime refused the agent's API key: {why}")
            }
            (None, status) if !status.is_client_error() => {
                format!("OneUptime could not register the agent: {why}")
            }
            _ => format!("OneUptime refused the registration: {why}"),
        }
    }

    pub async fn heartbeat(&self, agent_id: &str) -> Result<(), AgentError> {
        self.heartbeat_with_posture(agent_id, None, None).await
    }

    /// Sends `/heartbeat` carrying `agentId`, `agentKey`, `agentVersion`, and `posture`.
    pub async fn heartbeat_with_posture(
        &self,
        agent_id: &str,
        agent_version: Option<&str>,
        posture: Option<&Value>,
    ) -> Result<(), AgentError> {
        let mut body = json!({ "agentId": agent_id });
        self.attach_identity(&mut body, Some(agent_id));
        if let Some(ver) = agent_version {
            body["agentVersion"] = Value::String(ver.to_string());
        }
        if let Some(p) = posture {
            body["posture"] = p.clone();
        }
        let resp = self
            .http
            .post(self.endpoint("/heartbeat"))
            .headers(self.auth_headers()?)
            .json(&body)
            .send()
            .await
            .map_err(transport_error)?;
        if !resp.status().is_success() {
            return Err(AgentError::Http(format!(
                "resource AI heartbeat HTTP {}",
                resp.status().as_u16()
            )));
        }
        Ok(())
    }

    pub async fn claim_next_job(
        &self,
        agent_id: &str,
        wait_seconds: u64,
    ) -> Result<Option<ResourceCommandJob>, AgentError> {
        let mut body = json!({
            "agentId": agent_id,
            "waitSeconds": wait_seconds.min(MAX_RESOURCE_CLAIM_WAIT_SECONDS),
        });
        self.attach_identity(&mut body, Some(agent_id));
        let resp = self
            .http
            .post(self.endpoint("/claim-next-job"))
            .headers(self.auth_headers()?)
            .json(&body)
            .send()
            .await
            .map_err(transport_error)?;
        let status = resp.status();
        if status == StatusCode::NO_CONTENT {
            return Ok(None);
        }
        if status == StatusCode::TOO_MANY_REQUESTS {
            let retry = parse_retry_after(
                resp.headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok()),
                Utc::now(),
                MIN_RETRY_AFTER_SECS,
                MAX_RETRY_AFTER_SECS,
            )
            .unwrap_or(Duration::from_secs(5));
            return Err(AgentError::Http(format!(
                "claim-next-job rate limited; retry after {}s",
                retry.as_secs()
            )));
        }
        if !status.is_success() {
            return Err(AgentError::Http(format!(
                "claim-next-job HTTP {}",
                status.as_u16()
            )));
        }
        let val: Value = resp.json().await.map_err(transport_error)?;
        let job_val = val.get("job").cloned().unwrap_or(val);
        if job_val.is_null() || job_val.get("jobId").is_none() {
            return Ok(None);
        }
        let job: ResourceCommandJob = serde_json::from_value(job_val)?;
        Ok(Some(job))
    }

    /// Single-shot lease renewal wrapper around [`Self::job_heartbeat_check`] for callers
    /// that do not manage an execution cancellation channel. Logs when the server requests
    /// cancellation (`stop == true`); execution loops should call [`Self::job_heartbeat_check`]
    /// directly so they can cancel the in-flight command.
    pub async fn job_heartbeat(&self, job_id: &str, agent_id: &str) -> Result<(), AgentError> {
        let stop = self.job_heartbeat_check(job_id, agent_id).await?;
        if stop {
            tracing::warn!(
                job_id,
                agent_id,
                "resource-ai job heartbeat received stop signal on single-shot renewal"
            );
        }
        Ok(())
    }

    /// Sends `/job/:id/heartbeat` with percent-encoded `job_id`, `agentId`, and `agentKey`.
    /// Returns `Ok(true)` when the server instructs the agent to stop (`{"stop": true}` or HTTP 404).
    pub async fn job_heartbeat_check(
        &self,
        job_id: &str,
        agent_id: &str,
    ) -> Result<bool, AgentError> {
        let enc = utf8_percent_encode(job_id, PATH_SEGMENT_ENCODE_SET);
        let mut body = json!({ "agentId": agent_id });
        self.attach_identity(&mut body, Some(agent_id));
        let resp = self
            .http
            .post(self.endpoint(&format!("/job/{enc}/heartbeat")))
            .headers(self.auth_headers()?)
            .json(&body)
            .send()
            .await
            .map_err(transport_error)?;
        let status = resp.status();
        if status == StatusCode::NOT_FOUND {
            return Ok(true);
        }
        if !status.is_success() {
            return Err(AgentError::Http(format!(
                "job heartbeat HTTP {}",
                status.as_u16()
            )));
        }
        let val: Value = resp.json().await.unwrap_or(Value::Null);
        Ok(val.get("stop").and_then(Value::as_bool) == Some(true))
    }

    /// Submit a job result with `agentId`, `agentKey`, `output`/`errorMessage` (plus legacy
    /// `stdout`/`stderr`), gzipping when > 1 KiB with plain-JSON fallback on `400`/`401`/`403`/`415`.
    pub async fn submit_job_result(
        &self,
        job_id: &str,
        result: &ResourceCommandExecutionResult,
    ) -> Result<(), AgentError> {
        self.submit_job_result_with_output(
            job_id,
            result,
            crate::openstack_ai::format_resource_output(result),
        )
        .await
    }

    /// The job's result with `output` as the text OneUptime stores and the model reads.
    pub async fn submit_job_result_with_output(
        &self,
        job_id: &str,
        result: &ResourceCommandExecutionResult,
        formatted_output: String,
    ) -> Result<(), AgentError> {
        let enc = utf8_percent_encode(job_id, PATH_SEGMENT_ENCODE_SET);
        let mut wire = json!({
            "success": result.success,
            "exitCode": if result.exit_code >= 0 {
                Value::Number(result.exit_code.into())
            } else {
                Value::Null
            },
            "output": formatted_output,
            "stdout": result.stdout,
            "stderr": result.stderr,
            "truncated": result.truncated,
        });
        if let Some(err) = &result.error {
            wire["errorMessage"] = Value::String(err.clone());
            wire["error"] = Value::String(err.clone());
        }
        self.attach_identity(&mut wire, None);
        let json_bytes = serde_json::to_vec(&wire)?;
        let url = self.endpoint(&format!("/job/{enc}/result"));
        if json_bytes.len() > RESULT_GZIP_THRESHOLD_BYTES {
            let gz = gzip_bytes(&json_bytes)?;
            let mut headers = self.auth_headers()?;
            headers.insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
            let resp = self
                .http
                .post(&url)
                .headers(headers)
                .body(gz)
                .send()
                .await
                .map_err(transport_error)?;
            let status = resp.status();
            if status.is_success() {
                return Ok(());
            }
            if !matches!(
                status,
                StatusCode::BAD_REQUEST
                    | StatusCode::UNAUTHORIZED
                    | StatusCode::FORBIDDEN
                    | StatusCode::UNSUPPORTED_MEDIA_TYPE
            ) {
                return Err(AgentError::Http(format!(
                    "submit_job_result gzip HTTP {}",
                    status.as_u16()
                )));
            }
        }
        let resp = self
            .http
            .post(&url)
            .headers(self.auth_headers()?)
            .body(json_bytes)
            .send()
            .await
            .map_err(transport_error)?;
        if !resp.status().is_success() {
            return Err(AgentError::Http(format!(
                "submit_job_result HTTP {}",
                resp.status().as_u16()
            )));
        }
        Ok(())
    }

    pub async fn disconnect(&self, agent_id: &str) -> Result<(), AgentError> {
        let mut body = json!({ "agentId": agent_id });
        self.attach_identity(&mut body, Some(agent_id));
        let resp = self
            .http
            .post(self.endpoint("/disconnect"))
            .headers(self.auth_headers()?)
            .json(&body)
            .send()
            .await
            .map_err(transport_error)?;
        if !resp.status().is_success() {
            return Err(AgentError::Http(format!(
                "disconnect HTTP {}",
                resp.status().as_u16()
            )));
        }
        Ok(())
    }

    /// Asks `/data-observability/work` for this agent's due databases (`{ agentId, agentKey }`):
    /// the work items read strictly, and whether the server has no Data Observability (404,
    /// 501 or `code: api_missing`).
    pub async fn poll_data_observability_work(
        &self,
        agent_id: &str,
    ) -> Result<(Vec<DatabaseAgentWork>, bool), AgentError> {
        let mut body = json!({ "agentId": agent_id });
        self.attach_identity(&mut body, Some(agent_id));
        let resp = self
            .http
            .post(self.endpoint(DATABASE_AGENT_WORK_ROUTE))
            .headers(self.auth_headers()?)
            .json(&body)
            .send()
            .await
            .map_err(transport_error)?;
        let status = resp.status();
        if status == StatusCode::NOT_FOUND || status == StatusCode::NOT_IMPLEMENTED {
            return Ok((Vec::new(), true));
        }
        if !status.is_success() {
            return Err(AgentError::Http(format!(
                "data-observability work HTTP {}",
                status.as_u16()
            )));
        }
        let val: Value = resp.json().await.map_err(transport_error)?;
        if val.get("code").and_then(Value::as_str) == Some("api_missing") {
            return Ok((Vec::new(), true));
        }
        Ok((read_database_agent_work_list(&val), false))
    }

    /// Reports one collection to `/data-observability/result` (`{ agentId, agentKey,
    /// ...report }`), gzipped, as Node's agent sent it; plain where the server refuses gzip.
    pub async fn submit_data_observability_result(
        &self,
        report: &DatabaseAgentReport,
    ) -> Result<(), AgentError> {
        let mut wire = serde_json::to_value(report)?;
        self.attach_identity(&mut wire, None);
        let json_bytes = serde_json::to_vec(&wire)?;
        let gz = gzip_bytes(&json_bytes)?;
        let mut headers = self.auth_headers()?;
        headers.insert(CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        let resp = self
            .http
            .post(self.endpoint(DATABASE_AGENT_RESULT_ROUTE))
            .headers(headers)
            .timeout(DATA_OBSERVABILITY_REPORT_TIMEOUT)
            .body(gz)
            .send()
            .await
            .map_err(transport_error)?;
        let status = resp.status();
        if status.is_success() {
            return Ok(());
        }
        if matches!(
            status,
            StatusCode::BAD_REQUEST | StatusCode::UNSUPPORTED_MEDIA_TYPE
        ) {
            let plain = self
                .http
                .post(self.endpoint(DATABASE_AGENT_RESULT_ROUTE))
                .headers(self.auth_headers()?)
                .header(CONTENT_TYPE, "application/json")
                .timeout(DATA_OBSERVABILITY_REPORT_TIMEOUT)
                .body(json_bytes)
                .send()
                .await
                .map_err(transport_error)?;
            if plain.status().is_success() {
                return Ok(());
            }
            return Err(AgentError::Http(format!(
                "data-observability result HTTP {}",
                plain.status().as_u16()
            )));
        }
        Err(AgentError::Http(format!(
            "data-observability result HTTP {}",
            status.as_u16()
        )))
    }
}

/// Maps a request or response-body failure to `AgentError::Http`.
pub(super) fn transport_error(err: reqwest::Error) -> AgentError {
    AgentError::Http(err.to_string())
}

pub(super) fn gzip_bytes(raw: &[u8]) -> Result<Vec<u8>, AgentError> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(raw)?;
    Ok(enc.finish()?)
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

// ---------------------------------------------------------------------------
// Proxmox Guest Power Task Poller (`pve_guest_last_power_task` OTLP gauge)
// ---------------------------------------------------------------------------

/// A stopped non-template Proxmox guest discovered from `/cluster/resources?type=vm`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoppedProxmoxGuest {
    pub id: String,
    pub guest_type: String,
    pub vmid: String,
    pub node: String,
}

/// One entry from `/nodes/{node}/tasks?vmid={vmid}&limit=25`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxmoxTaskEntry {
    pub task_type: String,
    pub user: String,
    pub status: String,
    pub node: String,
    pub start_time: i64,
    pub end_time: Option<i64>,
}

/// Selected last power task for one guest, with optional HA attribution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SelectedGuestPowerTask {
    pub task_type: String,
    pub user: String,
    pub status: String,
    pub node: String,
    pub at: i64,
}

pub(super) const STOP_TASK_TYPES: &[&str] = &[
    "qmstop",
    "qmshutdown",
    "qmsuspend",
    "vzstop",
    "vzshutdown",
    "hastop",
    "hashutdown",
];
pub(super) const LOCAL_STOP_TASK_TYPES: &[&str] = &["qmstop", "qmshutdown", "vzstop", "vzshutdown"];
pub(super) const HA_STOP_TASK_TYPES: &[&str] = &["hastop", "hashutdown"];
pub(super) const START_TASK_TYPES: &[&str] =
    &["qmstart", "qmreboot", "vzstart", "vzreboot", "hastart"];
pub(super) const RESTORE_TASK_TYPES: &[&str] = &["qmrestore", "vzrestore"];

/// Whether `task_type` is a recognized Proxmox guest power task.
pub fn is_proxmox_power_task_type(task_type: &str) -> bool {
    STOP_TASK_TYPES.contains(&task_type)
        || START_TASK_TYPES.contains(&task_type)
        || RESTORE_TASK_TYPES.contains(&task_type)
}

/// Parse stopped non-template `qemu`/`lxc` guests from `/cluster/resources?type=vm`.
pub fn parse_stopped_proxmox_guests(resources: &[Value]) -> Vec<StoppedProxmoxGuest> {
    let mut out = Vec::new();
    for item in resources {
        let Some(guest_type) = item.get("type").and_then(Value::as_str) else {
            continue;
        };
        if !matches!(guest_type, "qemu" | "lxc") {
            continue;
        }
        if item.get("template").and_then(Value::as_u64).unwrap_or(0) != 0 {
            continue;
        }
        if item.get("status").and_then(Value::as_str) != Some("stopped") {
            continue;
        }
        let Some(node) = item
            .get("node")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let vmid = match item.get("vmid") {
            Some(Value::Number(n)) => n.to_string(),
            Some(Value::String(s)) if !s.trim().is_empty() => s.trim().to_string(),
            _ => continue,
        };
        out.push(StoppedProxmoxGuest {
            id: format!("{guest_type}/{vmid}"),
            guest_type: guest_type.to_string(),
            vmid,
            node: node.to_string(),
        });
    }
    out
}

/// Parse task entries from `/nodes/{node}/tasks`.
pub fn parse_proxmox_task_entries(tasks: &[Value], default_node: &str) -> Vec<ProxmoxTaskEntry> {
    tasks
        .iter()
        .filter_map(|item| {
            let task_type = item.get("type").and_then(Value::as_str)?.trim().to_string();
            let user = item
                .get("user")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let status = item
                .get("status")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_string();
            let node = item
                .get("node")
                .and_then(Value::as_str)
                .unwrap_or(default_node)
                .trim()
                .to_string();
            let start_time = item.get("starttime").and_then(Value::as_i64)?;
            let end_time = item.get("endtime").and_then(Value::as_i64);
            Some(ProxmoxTaskEntry {
                task_type,
                user,
                status,
                node,
                start_time,
                end_time,
            })
        })
        .collect()
}

/// Select the newest finished power task for a guest, applying Proxmox HA
/// attribution when a local `root@pam` stop coincides with `hastop`/`hashutdown`
/// within `PROXMOX_HA_REQUEST_WINDOW_SECONDS` (600s).
pub fn select_proxmox_guest_power_task(
    tasks: &[ProxmoxTaskEntry],
) -> Option<SelectedGuestPowerTask> {
    let mut finished: Vec<&ProxmoxTaskEntry> = tasks
        .iter()
        .filter(|t| t.end_time.is_some() && is_proxmox_power_task_type(&t.task_type))
        .collect();
    finished.sort_by_key(|t| std::cmp::Reverse(t.end_time.unwrap_or(t.start_time)));

    let newest = *finished.first()?;
    let newest_at = newest.end_time.unwrap_or(newest.start_time);

    if LOCAL_STOP_TASK_TYPES.contains(&newest.task_type.as_str()) && newest.user == "root@pam" {
        if let Some(ha_task) = finished.iter().copied().find(|candidate| {
            HA_STOP_TASK_TYPES.contains(&candidate.task_type.as_str())
                && (newest_at - candidate.start_time).abs() <= PROXMOX_HA_REQUEST_WINDOW_SECONDS
        }) {
            return Some(SelectedGuestPowerTask {
                task_type: ha_task.task_type.clone(),
                user: ha_task.user.clone(),
                status: newest.status.clone(),
                node: newest.node.clone(),
                at: newest_at,
            });
        }
    }

    Some(SelectedGuestPowerTask {
        task_type: newest.task_type.clone(),
        user: newest.user.clone(),
        status: newest.status.clone(),
        node: newest.node.clone(),
        at: newest_at,
    })
}

/// Classify the human-readable stop cause from a selected power task.
pub fn get_proxmox_guest_stop_cause(task: Option<&SelectedGuestPowerTask>) -> &'static str {
    let Some(t) = task else {
        return "unknown";
    };
    if HA_STOP_TASK_TYPES.contains(&t.task_type.as_str()) {
        "ha_stop"
    } else if STOP_TASK_TYPES.contains(&t.task_type.as_str()) {
        "manual_stop"
    } else if START_TASK_TYPES.contains(&t.task_type.as_str()) {
        "crashed_or_exited_after_start"
    } else if RESTORE_TASK_TYPES.contains(&t.task_type.as_str()) {
        "restored_stopped"
    } else {
        "unknown"
    }
}

/// Build the OTLP JSON metrics payload emitting `pve_guest_last_power_task` gauge.
pub fn build_guest_task_metrics(
    cluster_name: &str,
    entries: &[(StoppedProxmoxGuest, Option<SelectedGuestPowerTask>)],
    now: DateTime<Utc>,
) -> Value {
    let time_ns = now.timestamp_nanos_opt().unwrap_or(0).max(0).to_string();

    let kv = |k: &str, v: &str| json!({ "key": k, "value": { "stringValue": v } });

    let mut data_points = Vec::with_capacity(entries.len());
    for (guest, task) in entries {
        let (task_type, user, status, node, val) = match task {
            Some(t) => (
                t.task_type.as_str(),
                t.user.as_str(),
                t.status.as_str(),
                t.node.as_str(),
                t.at as f64,
            ),
            None => ("", "", "", "", 0.0),
        };
        data_points.push(json!({
            "attributes": [
                kv("id", &guest.id),
                kv("pve.scope", "guest"),
                kv("pve.type", &guest.guest_type),
                kv("pve.id", &guest.vmid),
                kv("node", &guest.node),
                kv("pve.task.type", task_type),
                kv("pve.task.user", user),
                kv("pve.task.status", status),
                kv("pve.task.node", node),
            ],
            "timeUnixNano": time_ns,
            "asDouble": val,
        }));
    }

    json!({
        "resourceMetrics": [{
            "resource": {
                "attributes": [
                    kv("proxmox.cluster.name", cluster_name),
                    kv("proxmox.report.source", "task-log"),
                ]
            },
            "scopeMetrics": [{
                "scope": {
                    "name": "oneuptime-proxmox-guest-tasks",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "metrics": [{
                    "name": "pve_guest_last_power_task",
                    "unit": "s",
                    "gauge": {
                        "dataPoints": data_points,
                    }
                }]
            }]
        }]
    })
}

/// Poll stopped Proxmox guests (max 100 per round, concurrency 4) and emit
/// `pve_guest_last_power_task` gauges through `OtlpExporter`.
pub async fn poll_proxmox_guest_power_tasks_once(
    pve: &ProxmoxClient,
    cluster_name: &str,
    exporter: &OtlpExporter,
) -> Result<usize, AgentError> {
    let mut cursor = 0usize;
    poll_proxmox_guest_power_tasks_round_robin(pve, cluster_name, exporter, &mut cursor).await
}

/// Selects up to `max_per_round` stopped guests starting at `*cursor` (wrapping around),
/// advancing `*cursor` so clusters with >100 stopped guests rotate fairly across rounds.
pub fn select_round_robin_guests(
    all_guests: &[StoppedProxmoxGuest],
    cursor: &mut usize,
    max_per_round: usize,
) -> Vec<StoppedProxmoxGuest> {
    if all_guests.is_empty() || max_per_round == 0 {
        *cursor = 0;
        return Vec::new();
    }
    let total = all_guests.len();
    let start = *cursor % total;
    let take = total.min(max_per_round);
    let mut out = Vec::with_capacity(take);
    for offset in 0..take {
        out.push(all_guests[(start + offset) % total].clone());
    }
    *cursor = (start + take) % total;
    out
}

/// Round-robin variant of [`poll_proxmox_guest_power_tasks_once`] that cycles through all
/// stopped guests in batches of 100 across rounds instead of starving guests past #100.
pub async fn poll_proxmox_guest_power_tasks_round_robin(
    pve: &ProxmoxClient,
    cluster_name: &str,
    exporter: &OtlpExporter,
    cursor: &mut usize,
) -> Result<usize, AgentError> {
    let Some(candidate) = pve.select_quorate_node(None).await else {
        return Ok(0);
    };
    let resources_resp = pve
        .get_api_json(&candidate, "/cluster/resources?type=vm")
        .await?;
    let resources = resources_resp
        .get("data")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let all_guests = parse_stopped_proxmox_guests(resources);
    let guests = select_round_robin_guests(&all_guests, cursor, PROXMOX_MAX_GUESTS_PER_ROUND);
    if guests.is_empty() {
        return Ok(0);
    }

    let sem = Arc::new(Semaphore::new(PROXMOX_TASK_CONCURRENCY));
    let mut handles = Vec::with_capacity(guests.len());
    for guest in guests {
        let pve_clone = pve.clone();
        let cand_clone = candidate.clone();
        let sem_clone = Arc::clone(&sem);
        let path = format!("/nodes/{}/tasks?vmid={}&limit=25", guest.node, guest.vmid);
        let node = guest.node.clone();
        let task = tokio::spawn(async move {
            let _permit = sem_clone.acquire_owned().await.ok();
            let val = pve_clone.get_api_json(&cand_clone, &path).await.ok()?;
            let entries = parse_proxmox_task_entries(
                val.get("data")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]),
                &node,
            );
            select_proxmox_guest_power_task(&entries)
        });
        handles.push((guest, task));
    }

    let mut collected = Vec::with_capacity(handles.len());
    for (guest, task) in handles {
        collected.push((guest, task.await.ok().flatten()));
    }
    let count = collected.len();
    let payload = build_guest_task_metrics(cluster_name, &collected, Utc::now());
    exporter.export_metrics(&payload, count as u64).await?;
    Ok(count)
}

// ---------------------------------------------------------------------------
// Native Multi-Resource Executors (All 13 AiResourceType Variants)
