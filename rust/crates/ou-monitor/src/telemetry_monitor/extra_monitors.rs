//! Server monitor ingest, incoming email ingest, and probe status monitors.

use super::*;
use crate::criteria::stored_id;
use crate::criteria_types::{is_metric_backed_monitor_type, monitor_type};
use crate::email_addresses::{mask_inbound_addresses, OwnAddress};
use crate::evaluation_summary::OnCallPageTiming;
use crate::evaluator::{
    refusals, Evaluation, EvaluationError, NotEvaluatedRecord, PgMonitorEvaluator,
};
use crate::evidence_redaction::strip_agent_credentials;
use crate::incoming_jobs::settle;
use crate::incoming_request::{iso_time, object_id_json};
use crate::infra_scoping::{
    default_metric_lookback_seconds, extract_lookback_seconds_with_default, metric_config_for_step,
    DEFAULT_EXCEPTIONS_LOOKBACK_SECONDS, DEFAULT_LLM_LOOKBACK_SECONDS,
    DEFAULT_LOGS_LOOKBACK_SECONDS, DEFAULT_PROFILES_LOOKBACK_SECONDS,
    DEFAULT_SECURITY_EVENTS_LOOKBACK_SECONDS, DEFAULT_TRACES_LOOKBACK_SECONDS,
    MAX_LLM_LOOKBACK_SECONDS,
};
use crate::ingest_jobs::{IngestError, IngestJob};
use crate::monitor_keys::{MonitorKeyColumn, MonitorKeys, MonitorOfKey, PresentedKey};
use crate::monitor_sweep::{cut_where_steps_are_large, next_page_size};
use crate::probe_behind::ProbeBehind;
use crate::probe_store::{ACTIVE_SUBSCRIPTION_STATUSES, CONNECTED};
use crate::records::{steps_of_row, MessageKey};
use crate::requests_at_once::{read_with_steps, Room, LENGTH_OF_STEPS, STEPS_UP_TO};
use crate::waiting_messages::{id_of_message, MessagePlace};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_db_pg::one_of_many;
use ou_jobs::JobError;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workflow::{run_id_of, PgRunQueue, RunRequest};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{AssertSqlSafe, PgPool, Row};
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Server Monitor & Incoming Email Ingest Jobs + CheckOnlineStatus + Probe Status
// ============================================================================

/// What a report says under `name`, when it says anything.
fn text_in<'a>(data: &'a Value, name: &str) -> Option<&'a str> {
    let text = data.get(name)?.as_str()?.trim();
    Some(text).filter(|text| !text.is_empty())
}

/// Processes queued Server monitor agent reports on `MonitorIngest`.
///
/// Unwraps both single-wrapped (`{ secretKey, serverMonitorResponse: { ... } }`)
/// and double-wrapped (`{ secretKey, serverMonitorResponse: { serverMonitorResponse: { ... } } }`)
/// envelopes, strips agent credentials (`strip_agent_credentials`), notes when the
/// report was received, and runs evaluation inside
/// [`OnCallPageTiming::run_with_check_received_at`].
#[derive(Debug, Clone)]
pub struct ServerMonitorIngestJob {
    evaluator: PgMonitorEvaluator,
    keys: MonitorKeys,
}

impl ServerMonitorIngestJob {
    /// Creates a Server monitor ingest job processor.
    pub fn new(evaluator: PgMonitorEvaluator, keys: MonitorKeys) -> Self {
        Self { evaluator, keys }
    }

    /// The monitor whose key a report came with.
    async fn monitor_of(&self, data: &Value) -> Result<Option<MonitorOfKey>, sqlx::Error> {
        let key = text_in(data, "secretKey").unwrap_or_default();
        self.keys
            .find_monitor(MonitorKeyColumn::ServerMonitor, key, monitor_type::SERVER)
            .await
    }

    /// Judges a report as received at `now`. The time that the agent writes into it does not count:
    /// the clock of its server may be wrong.
    pub async fn apply_at(
        &self,
        data: &Value,
        now: DateTime<Utc>,
    ) -> Result<Option<Evaluation>, IngestError> {
        let secret_key = text_in(data, "secretKey")
            .ok_or_else(|| IngestError::Dropped(refusals::MONITOR_NOT_FOUND.to_string()))?;
        let found = self
            .monitor_of(data)
            .await
            .map_err(|e| IngestError::Retry(e.to_string()))?
            .ok_or_else(|| IngestError::Dropped(refusals::MONITOR_NOT_FOUND.to_string()))?;
        let unwrapped = unwrap_server_monitor_payload(data);
        let mut payload = strip_agent_credentials(&unwrapped);
        if let Some(obj) = payload.as_object_mut() {
            obj.insert(
                "monitorId".to_string(),
                Value::String(found.monitor_id.to_string()),
            );
            obj.insert(
                "projectId".to_string(),
                Value::String(found.project_id.to_string()),
            );
            for time in ["requestReceivedAt", "timeNow"] {
                obj.insert(time.to_string(), Value::String(iso_time(now)));
            }
        }
        if let Some(reason) = found.pause_reason {
            self.evaluator
                .record_not_evaluated(NotEvaluatedRecord {
                    project_id: found.project_id,
                    monitor_id: found.monitor_id,
                    monitor_type: monitor_type::SERVER,
                    keep_response_content: found.keep_response_content,
                    check_payload: &payload,
                    reason,
                    now,
                })
                .await;
            return Ok(None);
        }

        let ingestion_ts = parse_optional_timestamp(
            data.get("ingestionTimestamp")
                .or_else(|| data.get("receivedAt"))
                .or_else(|| payload.get("requestReceivedAt")),
        );

        let presented = PresentedKey {
            column: MonitorKeyColumn::ServerMonitor,
            key: secret_key,
            secrets: self.keys.secrets(),
        };
        let eval_res = OnCallPageTiming::run_with_check_received_at(
            ingestion_ts,
            now,
            self.evaluator
                .evaluate_server_monitor(&payload, Some(presented), now),
        )
        .await;
        settle(eval_res)
    }
}

#[async_trait]
impl IngestJob for ServerMonitorIngestJob {
    fn job_name(&self) -> &'static str {
        extra_ingest_jobs::SERVER_MONITOR_INGEST
    }

    async fn apply(&self, data: &Value) -> Result<Option<Evaluation>, IngestError> {
        self.apply_at(data, Utc::now()).await
    }

    async fn give_up(&self, data: &Value, error: &str) -> Result<(), JobError> {
        let found = self.monitor_of(data).await.ok().flatten();
        let monitor_id = found.map(|found| found.monitor_id);
        self.evaluator.give_up_check(monitor_id, error).await;
        Ok(())
    }
}

/// The key or the custom name in the address that a monitor's email was sent to; none of an email
/// that starts a workflow.
fn address_of(data: &Value) -> Option<&str> {
    if text_in(data, "workflowSecretKey").is_some() {
        return None;
    }
    text_in(data, "customLocalPart").or_else(|| text_in(data, "secretKey"))
}

/// Processes the emails queued on `MonitorIngest`: judges those to a monitor, and starts the
/// workflow of those to a workflow.
#[derive(Debug, Clone)]
pub struct IncomingEmailIngestJob {
    evaluator: PgMonitorEvaluator,
    keys: MonitorKeys,
    inbound_domain: Option<String>,
    workflow_runs: Option<Arc<PgRunQueue>>,
}

impl IncomingEmailIngestJob {
    /// Creates an Incoming Email ingest job processor.
    pub fn new(evaluator: PgMonitorEvaluator, keys: MonitorKeys) -> Self {
        Self {
            evaluator,
            keys,
            inbound_domain: None,
            workflow_runs: None,
        }
    }

    /// Says which domain the monitors' addresses are on (`INBOUND_EMAIL_DOMAIN`): the name of a
    /// custom address is hidden on it alone, and on every domain while none is said.
    #[must_use]
    pub fn with_inbound_domain(mut self, domain: Option<String>) -> Self {
        let domain = domain.map(|domain| domain.trim().to_string());
        self.inbound_domain = domain.filter(|domain| !domain.is_empty());
        self
    }

    /// Starts the runs of the workflows that emails are sent to with `runs`, as every other trigger
    /// does. Without it such an email fails.
    #[must_use]
    pub fn with_workflow_runs(mut self, runs: Arc<PgRunQueue>) -> Self {
        self.workflow_runs = Some(runs);
        self
    }

    /// The monitor an email was sent to: at an address of its own, or at the one with its key.
    async fn monitor_of(&self, data: &Value) -> Result<Option<MonitorOfKey>, sqlx::Error> {
        if let Some(custom_part) = text_in(data, "customLocalPart") {
            return self
                .keys
                .find_incoming_email_monitor_by_custom_local_part(custom_part)
                .await;
        }
        let key = text_in(data, "secretKey").unwrap_or_default();
        let column = MonitorKeyColumn::IncomingEmail;
        self.keys
            .find_monitor(column, key, monitor_type::INCOMING_EMAIL)
            .await
    }
}

#[async_trait]
impl IngestJob for IncomingEmailIngestJob {
    fn job_name(&self) -> &'static str {
        extra_ingest_jobs::INCOMING_EMAIL_INGEST
    }

    async fn apply(&self, data: &Value) -> Result<Option<Evaluation>, IngestError> {
        // 1. Workflow incoming-email trigger (`workflow-<uuid>@...`, `#14425` Finding 8).
        if let Some(workflow_secret_key) = text_in(data, "workflowSecretKey") {
            self.deliver_workflow_email(workflow_secret_key, data)
                .await?;
            return Ok(None);
        }

        // 2. A monitor's email. One that does not say when it came is like the same email sent
        // again.
        let is_told_apart = data.get("receivedAt").is_some();
        let address = address_of(data).filter(|_| is_told_apart);
        let id = address.map(|address| id_of_message(address, data));
        self.judge(data, id.as_deref()).await
    }

    fn waits_in(&self, data: &Value) -> Option<MessagePlace> {
        let queue = self.evaluator.records().queue()?;
        let address = address_of(data)?;
        let id = id_of_message(address, data);
        Some(MessagePlace::new(queue, self.job_name(), address, id))
    }

    async fn project_of(&self, data: &Value) -> Option<Uuid> {
        let found = self.monitor_of(data).await.ok().flatten();
        found.map(|found| found.project_id)
    }

    async fn judge_again(&self, data: &Value, id: &str) -> Result<Option<Evaluation>, IngestError> {
        self.judge(data, Some(id)).await
    }

    async fn give_up(&self, data: &Value, error: &str) -> Result<(), JobError> {
        // An email that starts a workflow is no check.
        if text_in(data, "workflowSecretKey").is_some() {
            return Ok(());
        }
        let found = self.monitor_of(data).await?;
        let monitor_id = found.map(|found| found.monitor_id);
        self.evaluator.give_up_message(monitor_id, error).await
    }
}

impl IncomingEmailIngestJob {
    /// Judges a monitor's email, which `id` tells from its others.
    async fn judge(
        &self,
        data: &Value,
        id: Option<&str>,
    ) -> Result<Option<Evaluation>, IngestError> {
        let retry = |error: sqlx::Error| IngestError::of_database(&error, error.to_string());
        let found = self.monitor_of(data).await.map_err(retry)?;
        let found =
            found.ok_or_else(|| IngestError::Dropped(refusals::MONITOR_NOT_FOUND.to_string()))?;
        let address = self
            .keys
            .incoming_email_address(found.monitor_id)
            .await
            .map_err(retry)?;
        let is_at_custom_address = text_in(data, "customLocalPart").is_some();
        let presented_key = text_in(data, "secretKey").filter(|_| !is_at_custom_address);
        if presented_key.is_some() && address.custom_name.is_some() {
            tracing::debug!(
                monitor_id = %found.monitor_id,
                "ignoring email to generated address because monitor uses a custom address"
            );
            return Ok(None);
        }

        // The address is what lets anyone send to the monitor, and an email repeats it in its
        // headers and texts: it is hidden before anything keeps the email or judges it.
        let email = mask_inbound_addresses(
            data,
            OwnAddress {
                key: address.key.as_deref().or(presented_key),
                custom_name: address.custom_name.as_deref(),
                domain: self.inbound_domain.as_deref(),
            },
        );
        let now = Utc::now();
        let received_at = parse_optional_timestamp(data.get("receivedAt"));
        let request =
            incoming_email_request(&email, found.monitor_id, found.project_id, received_at, now);
        let presented = presented_key.map(|key| PresentedKey {
            column: MonitorKeyColumn::IncomingEmail,
            key,
            secrets: self.keys.secrets(),
        });
        let address = address_of(data).unwrap_or_default();
        let message = id.map(|id| MessageKey::of(address, id));
        let evaluator = self.evaluator.of_message(message);
        let evaluated = OnCallPageTiming::run_with_check_received_at(
            received_at,
            now,
            evaluator.evaluate_incoming_email(&request, presented, now),
        )
        .await;
        settle(evaluated)
    }
}

/// The check of an email as Node's `IncomingEmailMonitorRequest` has it: what a monitor keeps of
/// its last email, and what its criteria are judged on.
fn incoming_email_request(
    email: &Value,
    monitor_id: Uuid,
    project_id: Uuid,
    received_at: Option<DateTime<Utc>>,
    now: DateTime<Utc>,
) -> Value {
    let mut request = json!({
        "monitorId": object_id_json(monitor_id),
        "projectId": object_id_json(project_id),
        "emailReceivedAt": iso_time(now),
        "checkedAt": iso_time(now),
        "onlyCheckForIncomingEmailReceivedAt": false,
    });
    if received_at.is_some() {
        let received_at = OnCallPageTiming::get_due_moment(received_at, now);
        request["dataReceivedAt"] = json!(iso_time(received_at));
    }
    for field in [
        "emailFrom",
        "emailTo",
        "emailSubject",
        "emailBody",
        "emailBodyHtml",
        "emailHeaders",
        "attachments",
    ] {
        if let Some(value) = email.get(field) {
            request[field] = value.clone();
        }
    }
    request
}

impl IncomingEmailIngestJob {
    /// Starts the workflow whose address, `workflow-<key>@...`, an email was sent to, if it still
    /// waits for emails: once, however often the email's job is tried. What its run is handed does
    /// not show the key (`IncomingEmailWorkflowDelivery.ts`).
    async fn deliver_workflow_email(
        &self,
        workflow_secret_key: &str,
        data: &Value,
    ) -> Result<(), IngestError> {
        let Some(workflow) = self
            .keys
            .find_workflow_by_incoming_email_key(workflow_secret_key)
            .await
            .map_err(|e| IngestError::Retry(e.to_string()))?
        else {
            tracing::debug!("incoming email addressed to unknown workflow key; ignoring");
            return Ok(());
        };
        if workflow.trigger_id.as_deref() != Some("incoming-email")
            || workflow.is_archived
            || !workflow.is_enabled
            || workflow.is_project_blocked
        {
            tracing::debug!(
                workflow_id = %workflow.workflow_id,
                "workflow cannot accept incoming email (wrong trigger, archived, disabled, or blocked)"
            );
            return Ok(());
        }
        let runs = self.workflow_runs.as_ref().ok_or_else(|| {
            IngestError::Retry("This process cannot start an email's workflow.".to_string())
        })?;

        let workflow_id = workflow.workflow_id.to_string();
        // The ingest wrote into it when it came, which tells it from the same email sent again.
        let message = id_of_message(workflow_secret_key, data);
        let run_id = run_id_of(&["incoming-email", &workflow_id, &message]);
        let email = build_workflow_trigger_email(data, workflow_secret_key, Utc::now());
        let run = RunRequest {
            workflow_id,
            return_values: match email {
                Value::Object(values) => values,
                _ => Map::new(),
            },
            record_trigger_chain: Vec::new(),
        };
        match runs.add_run_to_queue(&run_id, run).await {
            Ok(_) => Ok(()),
            Err(error) if error.is_refusal() => {
                tracing::debug!(workflow_id = %workflow.workflow_id, "{error}");
                Ok(())
            }
            Err(error) => Err(IngestError::Retry(format!(
                "An email's workflow could not be started: {error}"
            ))),
        }
    }
}

/// Extracts the configured rolling lookback window (in seconds) for any telemetry or
/// infrastructure monitor step (`TelemetryMonitorEvaluator::evaluate_monitor`).
pub fn step_lookback_seconds(mtype: &str, step: &Map<String, Value>) -> i64 {
    match mtype {
        monitor_type::LOGS => extract_lookback_seconds_with_default(
            step.get("logMonitor").and_then(Value::as_object),
            "lastXSecondsOfLogs",
            None,
            DEFAULT_LOGS_LOOKBACK_SECONDS,
        ),
        monitor_type::TRACES => extract_lookback_seconds_with_default(
            step.get("traceMonitor").and_then(Value::as_object),
            "lastXSecondsOfSpans",
            None,
            DEFAULT_TRACES_LOOKBACK_SECONDS,
        ),
        monitor_type::EXCEPTIONS => extract_lookback_seconds_with_default(
            step.get("exceptionMonitor").and_then(Value::as_object),
            "lastXSecondsOfExceptions",
            None,
            DEFAULT_EXCEPTIONS_LOOKBACK_SECONDS,
        ),
        monitor_type::PROFILES => extract_lookback_seconds_with_default(
            step.get("profileMonitor").and_then(Value::as_object),
            "lastXSecondsOfProfiles",
            None,
            DEFAULT_PROFILES_LOOKBACK_SECONDS,
        ),
        monitor_type::SECURITY_EVENTS => extract_lookback_seconds_with_default(
            step.get("securityEventsMonitor")
                .or_else(|| step.get("securityEventMonitor"))
                .and_then(Value::as_object),
            "lastXSecondsOfEvents",
            None,
            DEFAULT_SECURITY_EVENTS_LOOKBACK_SECONDS,
        ),
        monitor_type::LLM => extract_lookback_seconds_with_default(
            step.get("llmMonitor").and_then(Value::as_object),
            "lastXSecondsOfCalls",
            Some("lastXSecondsOfSpans"),
            DEFAULT_LLM_LOOKBACK_SECONDS,
        )
        .min(MAX_LLM_LOOKBACK_SECONDS),
        mt if is_metric_backed_monitor_type(mt) => extract_lookback_seconds_with_default(
            metric_config_for_step(step, mt),
            "lastXSecondsOfMetrics",
            None,
            default_metric_lookback_seconds(mt),
        ),
        _ => DEFAULT_LOOKBACK_SECONDS,
    }
}

/// Evaluates Probe Status monitors as Node's `ProbeStatusMonitorEvaluator` does: each
/// step on the probes it names, as its project may see them (its own probes and the
/// global ones), from their Connection Status and whether they are behind
/// ([`crate::probe_behind`]), handed to the pipeline every monitor goes through. A step
/// that names no probe, or none the project can still see, is not judged: the monitor
/// keeps the status it has rather than claim that probes nobody can see are connected.
#[derive(Debug, Clone)]
pub struct ProbeStatusMonitorEvaluator {
    pool: PgPool,
    evaluator: PgMonitorEvaluator,
}

/// Probe Status monitors read at a time (`WATCHER_PAGE_SIZE`).
const PROBE_STATUS_MONITOR_PAGE_SIZE: i64 = 100;

/// The Probe Status monitors that may be evaluated, after `$3` by id, of project `$2`
/// when one is given: enabled (`MonitorService.getEnabledMonitorQuery`), in a project
/// that is served (`ProjectService.getActiveProjectStatusQuery`).
const PROBE_STATUS_MONITORS_SQL: &str = r#"SELECT m."_id", m."projectId", m."monitorSteps"
   FROM "Monitor" m
   JOIN "Project" p ON p."_id" = m."projectId"
   WHERE m."monitorType" = $1
     AND m."deletedAt" IS NULL
     AND m."isArchived" = false
     AND m."disableActiveMonitoring" = false
     AND m."disableActiveMonitoringBecauseOfManualIncident" = false
     AND m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false
     AND p."deletedAt" IS NULL
     AND p."isBlocked" = false
     AND (p."paymentProviderSubscriptionStatus" IS NULL OR p."paymentProviderSubscriptionStatus" = ANY($5::text[]))
     AND (p."paymentProviderMeteredSubscriptionStatus" IS NULL OR p."paymentProviderMeteredSubscriptionStatus" = ANY($5::text[]))
     AND ($2::uuid IS NULL OR m."projectId" = $2::uuid)
     AND ($3::uuid IS NULL OR m."_id" > $3::uuid)
   ORDER BY m."_id" ASC
   LIMIT $4"#;

/// A Probe Status monitor as the evaluator reads it. Of its steps, which may be large, it keeps
/// only which probes each of them watches.
#[derive(Debug, Clone)]
struct ProbeStatusMonitor {
    id: Uuid,
    project_id: Uuid,
    watching: Vec<WatchingStep>,
}

/// A step that watches probes: its id, and theirs.
#[derive(Debug, Clone)]
struct WatchingStep {
    id: String,
    probe_ids: Vec<String>,
}

impl ProbeStatusMonitor {
    fn of_row(id: Uuid, row: &PgRow) -> Result<Self, sqlx::Error> {
        let steps = steps_of_row(row)?;
        let steps = monitor_step_list(&steps).into_iter();
        let watching = steps.filter_map(|step| {
            let (id, probe_ids) = (stored_id(step.get("id"))?, watched_probe_ids(step));
            (!probe_ids.is_empty()).then_some(WatchingStep { id, probe_ids })
        });
        Ok(Self {
            id,
            project_id: row.try_get("projectId")?,
            watching: watching.collect(),
        })
    }
}

/// A probe a step watches, as its project may see it.
#[derive(Debug, Clone)]
struct WatchableProbe {
    id: Uuid,
    name: Option<String>,
    is_global_probe: bool,
    connection_status: Option<String>,
    last_alive: Option<DateTime<Utc>>,
    behind: ProbeBehind,
}

/// Each probe once, in the order first given, compared without regard to case; anything
/// that is not a non-empty string is left out (`MonitorStepProbeStatusMonitorUtil.normalizeProbeIds`).
pub fn normalize_probe_ids(value: Option<&Value>) -> Vec<String> {
    let mut seen = HashSet::new();
    value
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty() && seen.insert(id.to_ascii_lowercase()))
        .map(ToString::to_string)
        .collect()
}

/// The steps of a monitor, in order, as stored
/// (`monitorSteps.data.monitorStepsInstanceArray`, each step's value).
fn monitor_step_list(steps: &Value) -> Vec<&Map<String, Value>> {
    steps
        .pointer("/value/monitorStepsInstanceArray")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|step| step.get("value").and_then(Value::as_object))
        .collect()
}

/// The probes a step watches (`ProbeStatusMonitorEvaluator.getWatchedProbeIds`).
fn watched_probe_ids(step: &Map<String, Value>) -> Vec<String> {
    normalize_probe_ids(
        step.get("probeStatusMonitor")
            .and_then(|monitor| monitor.get("probeIds")),
    )
}

/// What a step's criteria judge (`ProbeStatusMonitorUtil.buildResponse`): the step's
/// probes in its order, each once, connected exactly when its Connection Status is
/// Connected, and behind only while connected; a probe named but not seen is a missing
/// probe, counted neither way.
fn probe_status_response(
    monitor: &ProbeStatusMonitor,
    step_id: &str,
    probe_ids: &[String],
    probes: &[WatchableProbe],
    checked_at: DateTime<Utc>,
) -> Value {
    let by_id: std::collections::HashMap<String, &WatchableProbe> = probes
        .iter()
        .map(|probe| (probe.id.to_string(), probe))
        .collect();
    let mut watched = Vec::new();
    let mut missing = Vec::new();
    let (mut connected, mut behind) = (0_u64, 0_u64);
    for probe_id in probe_ids {
        let Some(probe) = by_id.get(&probe_id.to_ascii_lowercase()) else {
            missing.push(Value::String(probe_id.clone()));
            continue;
        };
        let is_connected = probe.connection_status.as_deref() == Some(CONNECTED);
        let mut entry = json!({
            "probeId": probe.id.to_string(),
            "probeName": probe
                .name
                .as_deref()
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .unwrap_or("Probe"),
            "isGlobalProbe": probe.is_global_probe,
            "isConnected": is_connected,
        });
        if let Some(last_alive) = probe.last_alive {
            entry["lastAliveAt"] = json!(iso_ms(last_alive));
        }
        if let Some(since) = probe.behind.behind_since().filter(|_| is_connected) {
            entry["isBehind"] = json!(true);
            entry["behindSince"] = json!(iso_ms(since));
            entry["behindOn"] = json!(probe.behind.behind_on());
            behind += 1;
        }
        if is_connected {
            connected += 1;
        }
        watched.push(entry);
    }
    let total = watched.len() as u64;
    json!({
        "projectId": monitor.project_id.to_string(),
        "monitorId": monitor.id.to_string(),
        "monitorStepId": step_id,
        "probes": watched,
        "connectedProbeCount": connected,
        "disconnectedProbeCount": total - connected,
        "behindProbeCount": behind,
        "missingProbeIds": missing,
        "checkedAt": iso_ms(checked_at),
    })
}

fn iso_ms(time: DateTime<Utc>) -> String {
    time.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

impl ProbeStatusMonitorEvaluator {
    /// Creates a `Probe Status` monitor evaluator.
    pub fn new(pool: PgPool, evaluator: PgMonitorEvaluator) -> Self {
        Self { pool, evaluator }
    }

    /// The probes, of those named, that `project_id` may watch: the global probes and
    /// its own, not deleted (`findWatchableProbes`). A probe of another project is never
    /// read, so naming one tells this project nothing about it.
    async fn find_watchable_probes(
        &self,
        project_id: Uuid,
        probe_ids: &[String],
    ) -> Result<Vec<WatchableProbe>, sqlx::Error> {
        let ids: Vec<Uuid> = probe_ids
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "isGlobalProbe", "connectionStatus", "lastAlive",
                      "checksLateSince", "checksLastLateAt", "checksLastLateDueAt",
                      "devicePollsLateSince", "devicePollsLastLateAt", "devicePollsLastLateDueAt"
               FROM "Probe"
               WHERE "_id" = ANY($1::uuid[])
                 AND "deletedAt" IS NULL
                 AND ("projectId" = $2 OR ("isGlobalProbe" = true AND "projectId" IS NULL))"#,
        )
        .bind(&ids)
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                Ok(WatchableProbe {
                    id: row.try_get("_id")?,
                    name: row.try_get("name")?,
                    is_global_probe: row.try_get("isGlobalProbe")?,
                    connection_status: row.try_get("connectionStatus")?,
                    last_alive: row.try_get("lastAlive")?,
                    behind: ProbeBehind::from_row(row)?,
                })
            })
            .collect()
    }

    /// What each of the monitor's steps is judged on now (`buildResponses`): its step id
    /// and the response its criteria read, for the steps that watch a probe the project
    /// can see.
    async fn build_responses(
        &self,
        monitor: &ProbeStatusMonitor,
        checked_at: DateTime<Utc>,
    ) -> Result<Vec<(String, Value)>, sqlx::Error> {
        let mut responses = Vec::new();
        for WatchingStep {
            id: step_id,
            probe_ids,
        } in &monitor.watching
        {
            let probes = self
                .find_watchable_probes(monitor.project_id, probe_ids)
                .await?;
            if probes.is_empty() {
                tracing::debug!(
                    monitor_id = %monitor.id,
                    step_id = %step_id,
                    "Probe Status monitor watches no probe it can still see in this step. Leaving its status as it is."
                );
                continue;
            }
            let response = probe_status_response(monitor, step_id, probe_ids, &probes, checked_at);
            responses.push((step_id.clone(), response));
        }
        Ok(responses)
    }

    /// Evaluates one monitor, step by step (`evaluateMonitor`): one evaluation for each
    /// step judged.
    async fn evaluate(
        &self,
        monitor: &ProbeStatusMonitor,
        now: DateTime<Utc>,
    ) -> Result<Vec<Evaluation>, EvaluationError> {
        let mut evaluations = Vec::new();
        for (step_id, response) in self.build_responses(monitor, now).await? {
            evaluations.push(
                self.evaluator
                    .evaluate_probe_status_step(monitor.id, &step_id, &response, now)
                    .await?,
            );
        }
        Ok(evaluations)
    }

    /// Evaluates the Probe Status monitor `monitor_id` as it is stored now, one
    /// evaluation for each step judged (`evaluateMonitorById`). A monitor of another type
    /// is refused.
    pub async fn evaluate_monitor(
        &self,
        monitor_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Vec<Evaluation>, EvaluationError> {
        let sql = format!(
            r#"SELECT "projectId", "monitorType", {STEPS_UP_TO} FROM "Monitor" {LENGTH_OF_STEPS}
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        );
        let (row, room) = read_with_steps(&self.pool, Room::for_steps(), &sql, monitor_id)
            .await?
            .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let monitor_type: Option<String> = row.try_get("monitorType")?;
        if monitor_type.as_deref() != Some(monitor_type::PROBE_STATUS) {
            return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
        }
        let monitor = ProbeStatusMonitor::of_row(monitor_id, &row)?;
        // The evaluator reads the steps again, and waits for memory of its own.
        drop((row, room));
        self.evaluate(&monitor, now).await
    }

    /// A page of the Probe Status monitors that may be evaluated, `page_size` of them at the most,
    /// and the id that the next one starts after with its size; `None` when this is the last. It is
    /// that of a monitor which cannot be read, too.
    async fn monitor_page(
        &self,
        project_id: Option<Uuid>,
        after: Option<Uuid>,
        page_size: i64,
    ) -> Result<(Vec<ProbeStatusMonitor>, Option<(Uuid, i64)>), sqlx::Error> {
        let page_sql = cut_where_steps_are_large(PROBE_STATUS_MONITORS_SQL);
        let rows = sqlx::query(AssertSqlSafe(page_sql))
            .bind(monitor_type::PROBE_STATUS)
            .bind(project_id)
            .bind(after)
            .bind(page_size)
            .bind(
                ACTIVE_SUBSCRIPTION_STATUSES
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<_>>(),
            )
            .fetch_all(&self.pool)
            .await?;
        let read = |row: &PgRow| ProbeStatusMonitor::of_row(row.try_get("_id")?, row);
        let monitors = rows
            .iter()
            .filter_map(|row| one_of_many("monitor", row.try_get("_id").ok(), read(row)));
        let last = rows.last().map(|row| row.try_get("_id")).transpose()?;
        let next_size = next_page_size(&rows, page_size, PROBE_STATUS_MONITOR_PAGE_SIZE)?;
        Ok((monitors.collect(), last.zip(next_size)))
    }

    /// Evaluates every Probe Status monitor that may be evaluated, a page at a time,
    /// until none is left or `deadline` passes (`ProbeStatusMonitor:CheckProbeStatus`).
    /// A monitor whose evaluation fails is logged, and the sweep comes back to it a
    /// minute later; the monitors evaluated and those that failed are returned.
    pub async fn evaluate_due_monitors(
        &self,
        now: DateTime<Utc>,
        deadline: &ou_workers::execution::JobDeadline,
    ) -> Result<(u64, u64), EvaluationError> {
        let (mut evaluated, mut failed) = (0_u64, 0_u64);
        let (mut after, mut page_size) = (None, PROBE_STATUS_MONITOR_PAGE_SIZE);
        loop {
            if deadline.has_passed() {
                break;
            }
            let (page, next) = self.monitor_page(None, after, page_size).await?;
            for monitor in &page {
                if deadline.has_passed() {
                    break;
                }
                match self.evaluate(monitor, now).await {
                    Ok(_) => evaluated += 1,
                    Err(EvaluationError::Refused(_) | EvaluationError::NotJudged(_)) => {}
                    Err(error) => {
                        failed += 1;
                        tracing::warn!(
                            monitor_id = %monitor.id,
                            error = %error,
                            "ProbeStatusMonitor:CheckProbeStatus evaluation failed"
                        );
                    }
                }
            }
            let Some((last, next_size)) = next else {
                break;
            };
            (after, page_size) = (Some(last), next_size);
        }
        Ok((evaluated, failed))
    }

    /// Evaluates the Probe Status monitors that watch `probe_id`, a page at a time: a project's own
    /// probe only from its project, a global probe from any (`findMonitorsWatchingProbe`).
    async fn evaluate_watchers(
        &self,
        probe_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        let probe: Option<(Option<Uuid>, bool)> = sqlx::query_as(
            r#"SELECT "projectId", "isGlobalProbe" FROM "Probe"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(probe_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some((project_id, is_global_probe)) = probe else {
            return Ok(());
        };
        if !is_global_probe && project_id.is_none() {
            return Ok(());
        }
        let scope = if is_global_probe { None } else { project_id };
        let key = probe_id.to_string();
        let (mut after, mut page_size) = (None, PROBE_STATUS_MONITOR_PAGE_SIZE);
        loop {
            let (page, next) = self.monitor_page(scope, after, page_size).await?;
            let watchers = page.iter().filter(|monitor| {
                let mut watched = monitor.watching.iter().flat_map(|step| &step.probe_ids);
                watched.any(|id| id.eq_ignore_ascii_case(&key))
            });
            for monitor in watchers {
                match self.evaluate(monitor, now).await {
                    Ok(_) | Err(EvaluationError::Refused(_) | EvaluationError::NotJudged(_)) => {}
                    Err(error) => tracing::error!(
                        probe_id = %probe_id,
                        monitor_id = %monitor.id,
                        error = %error,
                        "A Probe Status monitor watching a probe could not be evaluated. The minute sweep evaluates it."
                    ),
                }
            }
            let Some((last, next_size)) = next else {
                return Ok(());
            };
            (after, page_size) = (Some(last), next_size);
        }
    }

    /// A probe's connection status flipped, or it fell behind or caught up: every monitor
    /// watching it is evaluated now (`evaluateMonitorsWatchingProbe`). Never fails: the
    /// minute sweep catches anything missed here.
    pub async fn evaluate_monitors_watching_probe(&self, probe_id: Uuid, now: DateTime<Utc>) {
        if let Err(error) = self.evaluate_watchers(probe_id, now).await {
            tracing::error!(
                probe_id = %probe_id,
                error = %error,
                "The Probe Status monitors watching a probe could not be read. The minute sweep evaluates them."
            );
        }
    }
}

/// Cron-triggered sweep executor for `Probe Status` monitors
/// (`ProbeStatusMonitor:CheckProbeStatus`).
#[derive(Debug, Clone)]
pub struct ProbeStatusMonitorSweepExecutor {
    evaluator: Arc<ProbeStatusMonitorEvaluator>,
}

impl ProbeStatusMonitorSweepExecutor {
    /// Creates a `ProbeStatusMonitor:CheckProbeStatus` sweep executor.
    pub fn new(evaluator: Arc<ProbeStatusMonitorEvaluator>) -> Self {
        Self { evaluator }
    }
}

#[async_trait]
impl DomainJobExecutor for ProbeStatusMonitorSweepExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let (evaluated, failed) = self
            .evaluator
            .evaluate_due_monitors(Utc::now(), &ctx.deadline)
            .await
            .map_err(|err| HandlerError::caused_by(&err))?;
        // A monitor whose evaluation failed fails the run, once the rest were evaluated (#13052).
        ctx.report.partial("monitors", failed, evaluated, None);
        Ok(JobExecutionResult {
            records_processed: evaluated,
            summary: format!(
                "{PROBE_STATUS_MONITOR_CHECK_JOB}: evaluated {evaluated} probe status monitors"
            ),
        })
    }
}

/// Registers [`ProbeStatusMonitorSweepExecutor`] on `registry` under
/// `"ProbeStatusMonitor:CheckProbeStatus"`.
pub fn register_probe_status_monitor_executor(
    registry: &mut DomainExecutorRegistry,
    evaluator: Arc<ProbeStatusMonitorEvaluator>,
) {
    registry.register_job(
        PROBE_STATUS_MONITOR_CHECK_JOB,
        Arc::new(ProbeStatusMonitorSweepExecutor::new(evaluator)),
    );
}
