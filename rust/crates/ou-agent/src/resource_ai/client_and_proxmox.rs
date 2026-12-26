//! Resource AI ingest client, data observability rounds, and Proxmox guest power task polling.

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
