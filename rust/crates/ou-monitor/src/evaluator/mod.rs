//! A probe's check applied to its monitor, as Node's `MonitorResource`
//! applies one on its common path: under the monitor's evaluation lock (with
//! background lease renewal in Valkey), the monitor and its probes are read
//! from Node's tables, the check is judged against the step it was made for
//! ([`crate::criteria`]), multi-probe agreement is checked across assigned
//! probes ([`crate::probe_agreement`]), the status it sets is written through
//! ou-domain-core's status timeline (to Node's `MonitorStatusTimeline` and
//! `Monitor` rows over `PgCoreStore`, including `statusChangeLog`), the
//! incidents and alerts its criteria open and resolve are written through the
//! app's shared PgService ([`crate::records`], including
//! `IncomingRequestIncidentGrouping` via [`crate::grouping`]), and the
//! evaluation log is written to ClickHouse `MonitorLogV4`
//! ([`crate::monitor_log`]).

use crate::check_secret_values::{hide_in_check, secret_values_to_hide};
use crate::criteria::recovery::{may_wait_for_series, SeriesOfCheck};
use crate::criteria::{
    cannot_run_event, changes_monitor_status, check_on, filter_type, judge_step_async,
    judge_step_async_read_only, sets_a_problem_status, stored_id, AsyncJudgeContext, JudgedMonitor,
    MetCriteria, NotJudged, PerSeriesMatch, StepVerdict,
};
use crate::criteria_filter_values::read_criteria_values;
use crate::criteria_types::{
    extra_check_on, is_check_of_trap, is_infrastructure_monitor_type, is_look_for_email,
    is_probed_monitor_type, is_telemetry_monitor_type, is_unheard_of, monitor_type,
    waits_for_window,
};
use crate::evaluation_details::{evaluation_details, DescribedCheck};
use crate::evaluation_summary::{
    MonitorEvaluationEvent, MonitorEvaluationEventType, MonitorEvaluationSummary,
    MonitorEvaluationWindow, SkippedIncomingRequestsNote,
};
use crate::evidence_redaction::{
    configured_destination_of_step, redact_json, strip_agent_credentials, to_stored_check,
};
use crate::grouping::{
    collect_recoveries, decide_for_matched_criteria, is_grouping_configured, GroupingDecision,
};
use crate::handed_out_secrets::{handed_out_with, KEPT_FOR as HANDED_OUT_KEPT_FOR};
use crate::heartbeat_state::{
    HeartbeatEvaluation, HeartbeatKind, HeartbeatWrite, MonitorHeartbeatState,
    SERVER_REPORT_WRITE_EVERY_SECONDS,
};
use crate::history::{
    ClickHouseMonitorSeriesReader, CriteriaInEffect, MonitorSeriesReader, WithThisCheck,
};
use crate::incoming_request::{to_millisecond, to_storable_json, INCOMING_REQUEST};
use crate::json::truthy;
use crate::lock_renewal::{
    DistributedLockRenewer, EvaluationLockGuard, LockLeaseRenewer, EVALUATION_LOCK_REFRESH_INTERVAL,
};
use crate::maintenance_suppression::{
    is_every_breach_under_maintenance, MaintenanceSuppressionCache,
    MonitorMaintenanceSuppressionResult,
};
use crate::metric_list::MetricList;
use crate::metric_site::MetricSite;
use crate::monitor_keys::{KeySecrets, MonitorKeyColumn, PauseReason, PresentedKey};
use crate::monitor_log::{
    compute_probe_state_fingerprint, persist_incoming_email_request,
    persist_probe_last_monitoring_log, persist_server_monitor_response_with_options,
    read_monitor_log_retention_days, ClickHouseMonitorLogWriter, MonitorLogRecord,
    MonitorLogWriter, ProbeLastLogWriteFence,
};
use crate::monitor_metrics::{extract_monitor_metric_points, MonitorMetricPoint, PortLookedBackOn};
use crate::packed_series::{self, METRIC_SERIES};
use crate::probe_agreement::{
    can_reuse_compact_verdict, check_probe_agreement, criteria_hash_of_step, read_assigned_probes,
    CacheProbeVerdictStore, CompactProbeVerdict, InMemoryProbeVerdictStore, ProbeAgreementInput,
    ProbeAgreementResult, ProbeVerdictStore, ValkeyProbeVerdictStore,
};
use crate::probe_secrets::{
    load_project_all_monitor_secrets, load_secrets_for_monitors, steps_reference_secrets,
};
use crate::receiving_coverage::ReceivingCoverage;
use crate::record_text::MonitorIdentity;
use crate::records::{
    criteria_of_step, criteria_of_steps, AutoResolveTemplates, DependencySuppression,
    MonitorRecordResources, MonitorRecords, Opening, RecordEvidence, RecordKind, RecordsError,
    Resolution, Resolving,
};
use crate::requests_at_once::{NoRoom, Room};
use crate::retry_hints::has_recovery_condition;
use crate::silent_series::CannotRunWatch;
use crate::stored_check::{with_fewer_series, CheckToKeep};
use crate::telemetry_monitor::telemetry_query;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::{CacheBackend, DistributedLock, LocalCacheBackend, ValkeyCacheBackend};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::milestones::ActivationMilestone;
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::{PgService, RealtimeEvent, RealtimeEventEmitter};
use ou_domain_core::monitors_probes::{
    MonitorStatusTimelineEngine, RecordMonitorStatusInput,
    MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE, MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE,
};
use ou_domain_core::{CoreDomainState, DomainError};
use ou_log_redaction::HiddenSecretValues;
use ou_markdown::escape::{FeedMarkdown, MarkdownArg};
use ou_model_hooks::monitoring_interval::interval_in_ms;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Node's refusals of a check (`ExceptionMessages`), answered as bad data.
pub mod refusals {
    pub const MONITOR_NOT_FOUND: &str = "Monitor not found.";
    pub const MONITOR_DISABLED: &str =
        "Monitor is disabled. Please enable it to start monitoring again.";
    pub const MONITOR_ARCHIVED: &str =
        "Monitor is archived. Unarchive it to start monitoring again.";
    pub const MONITOR_DISABLED_BY_MANUAL_INCIDENT: &str = "Monitor is disabled because an incident which is created manually is not resolved. Please resolve the incident to start monitoring again.";
    pub const MONITOR_DISABLED_BY_MAINTENANCE: &str = "Monitor is disabled because one of the maintenance events this monitor is attached to has not ended. Please end that maintenance event to start monitoring again.";
    pub const PROBE_NOT_ASSIGNED: &str = "Probe is not assigned to this monitor";
}

/// Node's per-monitor evaluation lock (`MonitorEvaluationLock`): its Redis
/// mutex's namespace, so that Node's and Rust's evaluations of one monitor
/// wait for each other on a shared Valkey.
pub const EVALUATION_LOCK_NAMESPACE: &str = "MonitorResourceUtil.monitorResource";
/// How long the lock is held at most before a refresh extends it (Node's `lockTimeout`).
pub const EVALUATION_LOCK_TTL: Duration = Duration::from_millis(5000);
/// Node's acquire window: 20 attempts, 100 ms apart.
const EVALUATION_LOCK_ATTEMPTS: u32 = 20;
const EVALUATION_LOCK_RETRY: Duration = Duration::from_millis(100);

/// How the keys start of what a check leaves the next one, which a server copies to PostgreSQL:
/// the status that each step led its monitor to, the series behind a status, and the network
/// devices that answered a connection made in place of a ping.
pub const LEFT_FOR_NEXT_CHECK: [&str; 3] = [
    status_of_steps::NAMESPACE,
    kept_status::NAMESPACE,
    without_ping::DEVICES_THAT_ANSWERED,
];

/// The key of the monitor's evaluation lock, as redis-semaphore's `Mutex`
/// names Node's (`mutex:<namespace>-<monitorId>`).
pub fn evaluation_lock_key(monitor_id: Uuid) -> String {
    format!("mutex:{EVALUATION_LOCK_NAMESPACE}-{monitor_id}")
}

/// The root causes a move back to the default status is written with
/// (`DEFAULT_STATUS_ROOT_CAUSES`).
pub mod default_status_root_causes {
    pub const NO_CRITERIA_MET: &str = "No monitoring criteria met. Change to default status. ";
    pub const NO_STATUS_CRITERIA_MET: &str =
        "No monitoring criteria that changes the status met. Change to default status.";
}

/// Why the monitor's open records are resolved when no criteria is met.
pub mod no_criteria_root_causes {
    /// The monitor goes back to its default status.
    pub const BACK_TO_DEFAULT: &str = "No monitoring criteria met. Change to default status.";
    /// The monitor has its default status already (`resolveWhatNoCriteriaHolds`).
    pub const AT_DEFAULT: &str = "No monitoring criteria met.";
    /// The monitor waits for some of its series (`keepStatusForSeriesBehindIt`).
    pub const KEPT_FOR_SERIES: &str = "No monitoring criteria met. The monitor keeps its status until the series behind it meet a criteria that brings it back.";
    /// The monitor waits for a criteria that only brings it back (`keepStatusUntilRecovered`).
    pub const KEPT_FOR_CRITERIA: &str = "No monitoring criteria met. The monitor keeps its status until a criteria that brings it back is met.";
}

/// Why a check was not applied.
#[derive(Debug, thiserror::Error)]
pub enum EvaluationError {
    /// Node refuses the check with this bad-data message; retrying will not help.
    #[error("{0}")]
    Refused(&'static str),
    /// The monitor is set up in a way that cannot be judged; trying again changes nothing.
    #[error("{0}")]
    NotJudged(#[from] NotJudged),
    /// The same of one that asks for more than a server can search, hold or wait for.
    #[error("{0}")]
    OverLimit(NotJudged),
    #[error("The monitor's tables could not be read: {0}")]
    Database(#[from] sqlx::Error),
    #[error("The monitor's status could not be written: {0}")]
    Domain(#[from] DomainError),
    #[error("{0}")]
    Records(#[from] RecordsError),
    /// Another evaluation holds the monitor's lock, the lock was lost mid-flight,
    /// or the lock is unreachable.
    #[error("The monitor's evaluation lock could not be taken: {0}")]
    Locked(String),
    /// ClickHouse, or what it was asked for, did not answer.
    #[error("The telemetry this monitor checks could not be read: {0}")]
    Telemetry(String),
    /// Other checks have the memory that this one needs, and give it back once they are judged.
    #[error("Other checks hold the memory there is for what they read")]
    Busy,
    /// Others take the memory that what is judged needs.
    #[error(transparent)]
    NoRoom(#[from] NoRoom),
}

impl EvaluationError {
    /// Whether the same check may be judged a moment later.
    pub(crate) fn may_pass(&self) -> bool {
        match self {
            Self::Refused(_) | Self::NotJudged(_) | Self::OverLimit(_) => false,
            Self::Database(error) => ou_jobs::may_pass(error),
            Self::Domain(error) => matches!(
                error,
                DomainError::Internal(_)
                    | DomainError::ServiceUnavailable(_)
                    | DomainError::QueryTimeout(_)
                    | DomainError::Conflict(_)
                    | DomainError::TooManyRequests(_)
                    | DomainError::TooManyRequestsWithRetryAfter { .. }
            ),
            Self::Records(error) => error.may_pass(),
            Self::Locked(_) | Self::Telemetry(_) | Self::Busy | Self::NoRoom(_) => true,
        }
    }
}

/// Payload and metadata for [`PgMonitorEvaluator::record_not_evaluated`].
#[derive(Debug)]
pub struct NotEvaluatedRecord<'a> {
    pub project_id: Uuid,
    pub monitor_id: Uuid,
    pub monitor_type: &'a str,
    pub keep_response_content: bool,
    pub check_payload: &'a Value,
    pub reason: PauseReason,
    pub now: DateTime<Utc>,
}

struct PersistMonitorMetricsInput<'a> {
    monitor: &'a CheckedMonitor,
    monitor_id: Uuid,
    probe_id: Option<Uuid>,
    probe_name: Option<&'a str>,
    step_id: Option<&'a str>,
    response: &'a Value,
    now: DateTime<Utc>,
}

struct JudgeCheckRequest<'a> {
    monitor: &'a CheckedMonitor,
    monitor_id: Uuid,
    response: &'a Value,
    step_id: Option<&'a str>,
    now: DateTime<Utc>,
    evaluation: Evaluation,
    guard: &'a EvaluationLockGuard,
    skipped: Option<&'a SkippedIncomingRequestsNote>,
    /// The time whose telemetry `response` was read from, for the log.
    judged_window: Option<MonitorEvaluationWindow>,
    attach_incoming_summary: bool,
    /// What the check measured, which the database may not have yet.
    measured: &'a [MonitorMetricPoint],
}

struct ApplyVerdictRequest<'a> {
    monitor: &'a CheckedMonitor,
    monitor_id: Uuid,
    step: &'a Map<String, Value>,
    probe_name: Option<String>,
    response: &'a Value,
    verdict: StepVerdict,
    hold_status: bool,
    /// Whether the check only sets the status: its probes agree on nothing else.
    sets_status_only: bool,
    agreement: Option<&'a ProbeAgreementResult>,
    now: DateTime<Utc>,
    evaluation: Evaluation,
    guard: &'a EvaluationLockGuard,
    summary: MonitorEvaluationSummary,
    configured_destination: Option<String>,
    started: Instant,
    attach_incoming_summary: bool,
    /// Data checks or reconciliations watched by this step that could not run, when the check read
    /// no readings at all.
    cannot_run: Vec<CannotRunWatch>,
}

struct WriteMonitorLogRequest<'a> {
    monitor: &'a CheckedMonitor,
    monitor_id: Uuid,
    check_payload: &'a Value,
    /// The series the evaluation acted on.
    acted_on: HashSet<&'a str>,
    now: DateTime<Utc>,
    previous_status: Option<&'a str>,
    evaluation: &'a Evaluation,
    agreement: Option<&'a ProbeAgreementResult>,
    agreement_pending: bool,
    evaluation_summary: Option<MonitorEvaluationSummary>,
    configured_destination: Option<String>,
}

/// A status change a check asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusChange {
    pub project_id: String,
    pub monitor_id: String,
    pub monitor_status_id: String,
    pub is_operational: bool,
    pub starts_at: DateTime<Utc>,
    pub root_cause: String,
    /// Whether the monitor's owners know of it already. Of what a check changes
    /// they do not: the one who switched the notification on is told.
    pub is_owner_notified: bool,
    /// Stored redacted check + evaluation log written to `MonitorStatusTimeline.statusChangeLog`.
    pub status_change_log: Option<Value>,
}

/// What became of a status change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusWrite {
    /// The monitor has the status now.
    Written,
    /// A concurrent check gave it the status already
    /// (`MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE`): nothing to do.
    AlreadySet,
    /// The monitor's status lock could not be taken
    /// (`MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE`): Node skips the change,
    /// which the monitor's next check makes again.
    Locked,
}

/// Where a monitor's status is read and its changes are written.
#[async_trait]
pub trait MonitorStatusWriter: Send + Sync {
    /// The monitor's current status, when the store knows the monitor.
    async fn current_status(&self, monitor_id: &str) -> Result<Option<String>, EvaluationError>;
    /// The status of the monitor's latest status event, when that event has not ended.
    async fn last_status(&self, monitor_id: &str) -> Result<Option<String>, EvaluationError>;
    /// Records the change.
    async fn change_status(&self, change: StatusChange) -> Result<StatusWrite, EvaluationError>;
}

/// Status changes written through ou-domain-core's status timeline
/// (`MonitorStatusTimelineEngine::record_status_change`) under the
/// monitor's status lock, Node's `MonitorStatusTimeline.create` mutex, to
/// the core's store: over `PgCoreStore`, Node's `MonitorStatusTimeline`
/// rows and the monitor's `currentMonitorStatusId`.
#[derive(Clone)]
pub struct CoreStatusWriter {
    state: Arc<CoreDomainState>,
}

impl std::fmt::Debug for CoreStatusWriter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CoreStatusWriter").finish_non_exhaustive()
    }
}

impl CoreStatusWriter {
    pub fn new(state: Arc<CoreDomainState>) -> Self {
        Self { state }
    }
}

#[async_trait]
impl MonitorStatusWriter for CoreStatusWriter {
    async fn current_status(&self, monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        let monitor = self.state.store.get_monitor(monitor_id).await?;
        Ok(monitor.map(|monitor| monitor.current_monitor_status_id))
    }

    async fn last_status(&self, monitor_id: &str) -> Result<Option<String>, EvaluationError> {
        let last = self
            .state
            .store
            .latest_monitor_timeline_row(monitor_id)
            .await?;
        let last = last.filter(|event| event.ends_at_ms.is_none());
        Ok(last.map(|event| event.monitor_status_id))
    }

    async fn change_status(&self, change: StatusChange) -> Result<StatusWrite, EvaluationError> {
        let recorded = MonitorStatusTimelineEngine::record_status_change(
            &self.state,
            RecordMonitorStatusInput {
                project_id: change.project_id,
                monitor_id: change.monitor_id,
                monitor_status_id: change.monitor_status_id,
                is_operational: change.is_operational,
                is_monitoring_off: false,
                starts_at_ms: change.starts_at.timestamp_millis(),
                state_change_log: change.status_change_log,
                root_cause: Some(change.root_cause),
                is_owner_notified: change.is_owner_notified,
            },
        )
        .await;
        match recorded {
            Ok(_) => Ok(StatusWrite::Written),
            Err(DomainError::BadData(message))
                if message == MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE =>
            {
                Ok(StatusWrite::AlreadySet)
            }
            Err(DomainError::Failed(message))
                if message == MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE =>
            {
                Ok(StatusWrite::Locked)
            }
            Err(err) => Err(err.into()),
        }
    }
}

/// What a check did to its monitor.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Evaluation {
    pub monitor_id: String,
    pub project_id: String,
    /// The first criteria met, and why (`criteriaMetId`, `rootCause`).
    pub criteria_met_id: Option<String>,
    pub root_cause: Option<String>,
    /// The status the monitor was given, when it changed.
    pub status_changed_to: Option<String>,
    /// The incidents and alerts the check opened and resolved.
    pub incidents_opened: Vec<Uuid>,
    pub alerts_opened: Vec<Uuid>,
    pub incidents_resolved: Vec<Uuid>,
    pub alerts_resolved: Vec<Uuid>,
}

impl Evaluation {
    /// The records of `kind` the check opened.
    fn opened(&mut self, kind: RecordKind) -> &mut Vec<Uuid> {
        match kind {
            RecordKind::Incident => &mut self.incidents_opened,
            RecordKind::Alert => &mut self.alerts_opened,
        }
    }
}

/// The monitor a check is for, as read from Node's `Monitor` table.
#[derive(Debug)]
struct CheckedMonitor {
    project_id: Uuid,
    identity: MonitorIdentity,
    /// What its labels and custom fields say of it, for its metrics.
    resource_attributes: BTreeMap<String, String>,
    /// The site it is at itself, for its metrics.
    site: Option<MetricSite>,
    steps: Value,
    /// The memory that they take.
    _room: Room,
    monitoring_interval: Option<String>,
    current_status: Option<Uuid>,
    first_measured_at: Option<DateTime<Utc>>,
    minimum_probe_agreement: Option<i32>,
    keep_response_content: bool,
    /// The key column the check came with, as stored, when it came with one.
    stored_key: Option<String>,
    /// The flag that keeps the monitor from being checked, when one does.
    refusal: Option<&'static str>,
    /// The structured pause reason corresponding to `refusal`, when paused.
    pause_reason: Option<PauseReason>,
    /// Whether it says that no probe can check it (`noProbeCanCheckReason`).
    says_nobody_checks: bool,
    updated_at: DateTime<Utc>,
}

impl CheckedMonitor {
    /// The monitor, unless one of its flags keeps it from being checked.
    fn unless_paused(self) -> Result<Self, EvaluationError> {
        match self.refusal {
            Some(refusal) => Err(EvaluationError::Refused(refusal)),
            None => Ok(self),
        }
    }
}

/// The step a check is judged against (`findStepToJudge`): the one it was
/// made for, by its id as written, or `None` when the check names a step the
/// monitor no longer has. Falls back to the monitor's first step only when the
/// check carries no step id at all.
pub fn find_step_to_judge<'a>(
    steps: &'a Value,
    reported_step_id: Option<&str>,
) -> Option<&'a Map<String, Value>> {
    let steps: Vec<&Map<String, Value>> = steps
        .pointer("/value/monitorStepsInstanceArray")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|step| step.get("value").and_then(Value::as_object))
        .collect();
    if let Some(id) = reported_step_id.filter(|id| !id.is_empty()) {
        return steps
            .iter()
            .find(|step| stored_id(step.get("id")).as_deref() == Some(id))
            .copied();
    }
    steps.first().copied()
}

/// Extracts a destination text from a `monitorDestination` JSON value (plain string or
/// typed `{ _type, value }` wrapper).
fn destination_text(value: Option<&Value>) -> Option<String> {
    match value? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Value::Object(obj) => obj
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        _ => None,
    }
}

/// Extracts a TCP/UDP port from a `monitorDestinationPort` JSON value (integer, numeric string,
/// or typed `{ _type: "Port", value }` wrapper).
fn destination_port(value: Option<&Value>) -> Option<u16> {
    let inner = match value? {
        Value::Object(obj) => obj.get("value")?,
        other => other,
    };
    match inner {
        Value::Number(n) => n.as_u64().and_then(|p| u16::try_from(p).ok()),
        Value::String(s) => s.trim().parse::<u16>().ok(),
        _ => None,
    }
    .filter(|p| *p > 0)
}

/// Strips IPv6 brackets and extracts `(host, embedded_port)` from a Port/NTP destination.
fn split_host_and_port(destination: &str) -> (String, Option<u16>) {
    let dest = destination.trim();
    if dest.contains("://") {
        if let Ok(parsed) = url::Url::parse(dest) {
            let host = parsed
                .host_str()
                .unwrap_or_default()
                .trim_start_matches('[')
                .trim_end_matches(']')
                .to_string();
            return (host, parsed.port());
        }
    }
    if let Some((bracketed, rest)) = dest.strip_prefix('[').and_then(|s| s.split_once(']')) {
        let port = rest.strip_prefix(':').and_then(|p| p.parse::<u16>().ok());
        return (bracketed.to_string(), port);
    }
    if dest.parse::<std::net::IpAddr>().is_ok() {
        return (dest.to_string(), None);
    }
    if let Some((host, port)) = dest.rsplit_once(':') {
        if !host.contains(':') {
            if let Ok(port) = port.parse::<u16>() {
                return (host.to_string(), Some(port));
            }
        }
    }
    (dest.to_string(), None)
}

/// Matches a destination containing `{{monitorSecrets.*}}` placeholders against a concrete
/// destination by checking that all literal segments appear in order (anchoring prefix/suffix).
fn matches_secret_template(template: &str, reported: &str) -> bool {
    let mut literals = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find("{{monitorSecrets.") {
        literals.push(&rest[..start]);
        let after_open = &rest[start + 2..];
        let Some(end) = after_open.find("}}") else {
            return template.eq_ignore_ascii_case(reported);
        };
        rest = &after_open[end + 2..];
    }
    literals.push(rest);
    let Some((first, tail)) = literals.split_first() else {
        return true;
    };
    let Some(mut cursor) = reported.strip_prefix(first) else {
        return false;
    };
    if let Some((last, middle)) = tail.split_last() {
        for segment in middle {
            if segment.is_empty() {
                continue;
            }
            let Some(pos) = cursor.find(segment) else {
                return false;
            };
            cursor = &cursor[pos + segment.len()..];
        }
        return cursor.ends_with(last);
    }
    cursor.is_empty()
}

/// Whether an incoming probe result's destination still matches the step's current
/// `monitorDestination` (and `monitorDestinationPort` when both are set). Returns `true`
/// when either side has no destination so monitor types without a step destination or test
/// fixtures without an echoed destination are evaluated as usual.
pub(crate) fn check_matches_step_destination(
    monitor_type: &str,
    step: &Map<String, Value>,
    response: &Value,
) -> bool {
    let Some(configured) = configured_destination_of_step(step) else {
        return true;
    };
    let Some(reported) = destination_text(response.get("monitorDestination")) else {
        return true;
    };
    if configured.contains("{{monitorSecrets.") {
        return matches_secret_template(&configured, &reported);
    }
    if matches!(monitor_type, "Port" | "NTP") {
        let (step_host, embedded_port) = split_host_and_port(&configured);
        let (reported_host, _) = split_host_and_port(&reported);
        if !step_host.eq_ignore_ascii_case(&reported_host) {
            return false;
        }
        let step_port =
            embedded_port.or_else(|| destination_port(step.get("monitorDestinationPort")));
        let reported_port = destination_port(response.get("monitorDestinationPort"));
        if let (Some(expected), Some(actual)) = (step_port, reported_port) {
            if expected != actual {
                return false;
            }
        }
        return true;
    }
    if configured == reported {
        return true;
    }
    if let (Ok(expected_url), Ok(actual_url)) =
        (url::Url::parse(&configured), url::Url::parse(&reported))
    {
        return expected_url == actual_url;
    }
    configured.eq_ignore_ascii_case(&reported)
}

/// `check` with the `values` of secrets hidden, the destination it echoes its step's as
/// configured (`MonitorCheckSecretValues.hide`); as it came when there is nothing to hide.
fn hide_check_secret_values<'c>(
    monitor_steps: &Value,
    values: &BTreeSet<String>,
    check: &'c Value,
) -> Cow<'c, Value> {
    let hidden = HiddenSecretValues::compile(values.iter().map(String::as_str));
    if hidden.is_empty() {
        return Cow::Borrowed(check);
    }
    let step = find_step_to_judge(
        monitor_steps,
        stored_id(check.get("monitorStepId")).as_deref(),
    );
    let configured = step.and_then(|step| step.get("monitorDestination"));
    Cow::Owned(hide_in_check(check, &hidden, configured))
}

/// Whether a criteria of the monitor groups its incidents by a value in the
/// request (`IncomingRequestIncidentGrouping.isGroupingConfigured`).
fn groups_incidents(steps: &Value) -> bool {
    criteria_of_steps(steps)
        .into_iter()
        .any(is_grouping_configured)
}

/// Whether `criteria` matches incoming-request silence (`Not Recieved In Minutes`).
pub(crate) fn criteria_has_silence_filter(criteria: &Map<String, Value>) -> bool {
    criteria
        .get("filters")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|filter| {
            filter.get("checkOn").and_then(Value::as_str) == Some(check_on::INCOMING_REQUEST)
                && filter.get("filterType").and_then(Value::as_str)
                    == Some(filter_type::NOT_RECEIVED_IN_MINUTES)
        })
}

pub(crate) fn id_in(response: &Value, key: &str) -> Option<Uuid> {
    stored_id(response.get(key)).and_then(|id| Uuid::parse_str(&id).ok())
}

fn same_id(a: Option<&str>, b: &str) -> bool {
    a.is_some_and(|a| a.eq_ignore_ascii_case(b))
}

fn ensure_lock_held(guard: &EvaluationLockGuard) -> Result<(), EvaluationError> {
    guard
        .ensure_held()
        .map_err(|msg| EvaluationError::Locked(msg.to_string()))
}

/// Every metric written by a device management (MDM/Esper/Intune/Workspace ONE/SOTI)
/// connection about its devices or about its own read age (`ManagedDeviceCheckInSilence.ts`).
/// A Metrics monitor querying ONLY these metrics treats an empty window as a connection
/// outage (silence is not recovery), keeping open alerts/incidents open until readings return,
/// unless the connection was read in it ([`EVERY_MANAGED_DEVICE_WAS_READ`]).
pub const MANAGED_DEVICE_CHECK_IN_METRIC_NAMES: [&str; 6] = [
    "oneuptime.managed_device.check_in.age",
    "oneuptime.managed_device.security_patch.age",
    "oneuptime.managed_device.battery.level",
    "oneuptime.managed_device.battery.charging",
    "oneuptime.managed_device.storage.used",
    "oneuptime.managed_device.connection.read.age",
];

/// On a check that read not one managed device: whether the connections it reads devices of were
/// read, each device in service included.
pub(crate) const EVERY_MANAGED_DEVICE_WAS_READ: &str = "everyManagedDeviceWasRead";

/// Returns `true` when every configured metric query on `check` reads a managed-device
/// connection metric (`ManagedDeviceCheckInSilence.readsCheckIns`).
pub fn reads_managed_device_check_ins(check: &Value) -> bool {
    let Some(query_configs) = check
        .pointer("/metricViewConfig/queryConfigs")
        .or_else(|| check.pointer("/metricViewConfig/value/queryConfigs"))
        .and_then(Value::as_array)
        .filter(|configs| !configs.is_empty())
    else {
        return false;
    };
    query_configs.iter().all(|qc| {
        qc.pointer("/metricQueryData/filterData/metricName")
            .and_then(Value::as_str)
            .is_some_and(|name| MANAGED_DEVICE_CHECK_IN_METRIC_NAMES.contains(&name))
    })
}

fn metric_check_has_no_readings(check: &Value) -> bool {
    let Some(metric_result) = check.get("metricResult").and_then(Value::as_array) else {
        return false;
    };
    let has_data = |results: &[Value]| -> bool {
        results.iter().any(|r| {
            r.get("data")
                .and_then(Value::as_array)
                .is_some_and(|d| !d.is_empty())
        })
    };
    if has_data(metric_result) {
        return false;
    }
    let series = check.get(METRIC_SERIES).and_then(Value::as_array);
    !series.is_some_and(|series| series.iter().any(packed_series::has_data))
}

/// Returns `true` when a `Metrics` monitor reading managed-device connection metrics
/// received zero data points across all queries and series (`ManagedDeviceCheckInSilence.isQuietWindow`).
pub fn is_managed_device_quiet_window(check: &Value) -> bool {
    reads_managed_device_check_ins(check) && metric_check_has_no_readings(check)
}

/// Whether a telemetry check of an infrastructure monitor read nothing at all
/// (`MonitorResourceUtil.isSilentInfrastructureWindow`, `#14425` Finding 5,
/// `ManagedDeviceCheckInSilence`, `#16622`): agent/collector/MDM-connection
/// silence is NOT recovery, so open incidents/alerts must stay open and the
/// monitor must keep its current status until data returns. Managed devices are
/// not silent when their connection was read without them: they have left it, or
/// telemetry reports them.
pub fn is_silent_infrastructure_window(monitor_type_str: &str, check: &Value) -> bool {
    if matches!(
        monitor_type_str,
        monitor_type::TRACES | monitor_type::METRICS
    ) && check.get("isQuietWindow") == Some(&Value::Bool(true))
    {
        return true;
    }
    if monitor_type_str == monitor_type::METRICS && is_managed_device_quiet_window(check) {
        return check.get(EVERY_MANAGED_DEVICE_WAS_READ) != Some(&Value::Bool(true));
    }
    if !is_infrastructure_monitor_type(monitor_type_str) {
        return false;
    }
    metric_check_has_no_readings(check)
}

/// Whether a Network Device check carries no fresh positive measurement (`#14425` Finding 6):
/// a stale-poll sweep (`isStalePoll: true`), a ping-only unreachable sweep without SNMP data,
/// or an SNMP trap event that matched no criteria must NEVER resolve open incidents/alerts
/// or revert the monitor to Online.
pub fn is_unmeasured_network_device_check(monitor_type_str: &str, check: &Value) -> bool {
    if monitor_type_str != monitor_type::NETWORK_DEVICE {
        return false;
    }
    if check.get("isStalePoll") == Some(&Value::Bool(true)) {
        return true;
    }
    if check.get("snmpTrapResponse").is_some_and(|v| !v.is_null()) {
        return true;
    }
    let has_snmp = check.get("snmpResponse").is_some_and(|v| !v.is_null());
    if !has_snmp && check.get("isOnline") != Some(&Value::Bool(true)) {
        let ping_offline = check.get("pingResponse").is_some_and(|p| {
            p.get("isOnline") == Some(&Value::Bool(false))
                || p.get("isReachable") == Some(&Value::Bool(false))
                || p.get("packetLossPercent")
                    .and_then(Value::as_f64)
                    .is_some_and(|loss| loss >= 100.0)
        });
        if ping_offline || check.get("isOnline") == Some(&Value::Bool(false)) {
            return true;
        }
    }
    false
}

/// Of how many steps an evaluator without a shared cache remembers the series behind their
/// monitor's status.
const LOCALLY_KEPT_STEPS: u64 = 10_000;

/// What one evaluation works with once its monitor is read.
struct Judged<'a> {
    monitor: &'a CheckedMonitor,
    monitor_id: Uuid,
    check: &'a Value,
    now: DateTime<Utc>,
    /// Every criteria of every step, by id (`criteriaInstanceMap`).
    criteria: HashMap<String, &'a Map<String, Value>>,
    /// Ordered criteria list for recovery scanning.
    criteria_list: Vec<&'a Map<String, Value>>,
    templates: AutoResolveTemplates,
    /// The monitor's status as the evaluation starts
    /// (`currentMonitorStatusId`).
    current: Option<String>,
    status_of_steps: StatusOfSteps,
    default_status: Option<String>,
    /// True when multi-probe agreement agreed on primary criteria but did NOT
    /// reach agreement on status criteria (so current status is preserved).
    hold_status: bool,
    /// The series that keep the status while no criteria sets one; `None` for a monitor that is
    /// judged as a whole.
    keeping_status: Option<&'a [SeriesOfCheck]>,
    reasons: ReasonsOfCheck<'a>,
    /// Whether this is an SNMP trap and no poll: one that meets no criteria changes nothing, and
    /// none resolves what a criteria opened that looks at polls (#14428).
    is_event: bool,
    /// Configured destination on the evaluated step (preserves secret placeholders in logs).
    configured_destination: Option<String>,
    /// The monitor step being evaluated (used to attach `telemetryQuery` and step position).
    step: &'a Map<String, Value>,
    /// 1-based step index and total step count on the monitor.
    step_number: usize,
    step_count: usize,
    /// Reporting probe name, when known.
    probe_name: Option<String>,
    /// What the records the evaluation opens are about beyond their series, read once for all.
    resources: MonitorRecordResources<'a>,
    /// The series that met a criteria or keep the status: a copy of the check that has no room
    /// for all keeps them.
    acted_on: HashSet<&'a str>,
    /// Whether somebody else changed the monitor's status just then, so that the check did not.
    is_status_left: AtomicBool,
    /// Data checks or reconciliations watched by this step that could not run, when the check read
    /// no readings at all.
    cannot_run: Vec<CannotRunWatch>,
}

/// Applies checks from probes, webhooks, servers, emails, network devices,
/// probe-status checks, and scheduled telemetry queries to their monitors.
#[derive(Clone)]
pub struct PgMonitorEvaluator {
    pool: PgPool,
    status: Arc<dyn MonitorStatusWriter>,
    records: MonitorRecords,
    lock: Arc<dyn DistributedLock>,
    monitor_log: Option<Arc<dyn MonitorLogWriter>>,
    lock_renewer: Option<Arc<dyn LockLeaseRenewer>>,
    verdict_store: Option<Arc<dyn ProbeVerdictStore>>,
    series_reader: Option<Arc<dyn MonitorSeriesReader>>,
    heartbeat_state: Option<MonitorHeartbeatState>,
    receiving_coverage: Option<ReceivingCoverage>,
    realtime_emitter: Option<Arc<dyn RealtimeEventEmitter>>,
    probe_result_order: ProbeResultOrder,
    /// What the monitors' secrets are encrypted with, to hide their values in the checks made
    /// with them.
    key_secrets: Option<KeySecrets>,
    /// Optional steady-state write fence throttling redundant `MonitorProbe.lastMonitoringLog`
    /// JSONB TOAST updates (`MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_SECONDS`, `#14693`).
    last_log_fence: Option<ProbeLastLogWriteFence>,
    /// The projects' lists of the metrics that checks and polls store.
    metric_list: MetricList,
    /// Which projects have a rule that hashes addresses, as far as it was asked of late.
    hashing_projects: Arc<HashingProjects>,
    /// Per-project generation-keyed cache of resources inside ongoing scheduled maintenance
    /// windows (`MonitorMaintenanceSuppression`, `#11746`).
    maintenance_suppression: MaintenanceSuppressionCache,
    /// Remembers which incidents and alerts the replies to emails were added to, and which
    /// criteria could not be judged.
    cache: Option<Arc<dyn CacheBackend>>,
    /// Where the series behind the monitors' statuses are kept between two checks, and the status
    /// that each step of a monitor with several led to.
    series_behind_status: Arc<dyn CacheBackend>,
}

impl std::fmt::Debug for PgMonitorEvaluator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgMonitorEvaluator")
            .field("has_monitor_log", &self.monitor_log.is_some())
            .field("has_lock_renewer", &self.lock_renewer.is_some())
            .field("has_verdict_store", &self.verdict_store.is_some())
            .field("has_series_reader", &self.series_reader.is_some())
            .field("has_heartbeat_state", &self.heartbeat_state.is_some())
            .field("has_receiving_coverage", &self.receiving_coverage.is_some())
            .field("has_realtime_emitter", &self.realtime_emitter.is_some())
            .field("reads_monitor_secrets", &self.key_secrets.is_some())
            .finish_non_exhaustive()
    }
}

impl PgMonitorEvaluator {
    /// Reads from `pool`, writes statuses through `status` and records
    /// through `records`, and takes each monitor's evaluation lock on `lock`
    /// (Valkey, shared with Node's evaluations, in a running app).
    ///
    /// Defaults to an in-process [`InMemoryProbeVerdictStore`], so that without
    /// Valkey too the other probes' last checks are not judged again for every
    /// result, and a [`ReceivingCoverage`] reader backed by `pool` (failing open to
    /// no gaps when the ledgers are empty).
    pub fn new(
        pool: PgPool,
        status: Arc<dyn MonitorStatusWriter>,
        records: MonitorRecords,
        lock: Arc<dyn DistributedLock>,
    ) -> Self {
        let lock_renewer = lock.supports_extend().then(|| {
            Arc::new(DistributedLockRenewer::new(Arc::clone(&lock))) as Arc<dyn LockLeaseRenewer>
        });
        let receiving_coverage = Some(ReceivingCoverage::new(pool.clone()));
        let metric_list = MetricList::new(pool.clone(), Arc::clone(records.service()));
        Self {
            pool,
            status,
            records,
            lock,
            monitor_log: None,
            lock_renewer,
            verdict_store: Some(Arc::new(InMemoryProbeVerdictStore::new())),
            series_reader: None,
            heartbeat_state: None,
            receiving_coverage,
            realtime_emitter: None,
            probe_result_order: ProbeResultOrder::default(),
            key_secrets: None,
            last_log_fence: None,
            metric_list,
            hashing_projects: Arc::default(),
            maintenance_suppression: MaintenanceSuppressionCache::new(),
            cache: None,
            series_behind_status: Arc::new(LocalCacheBackend::new(LOCALLY_KEPT_STEPS)),
        }
    }

    /// What reads and writes the monitors' incidents and alerts.
    pub(crate) fn records(&self) -> &MonitorRecords {
        &self.records
    }

    /// This, for judging the message with this key, which comes once ([`crate::records::MessageKey`]): when it is
    /// judged again it opens what it did not the first time, and nothing twice. None for a check
    /// that nothing tells from the same one made again.
    #[must_use]
    pub(crate) fn of_message(&self, message: Option<crate::records::MessageKey>) -> Self {
        Self {
            records: self.records.of_message(message),
            ..self.clone()
        }
    }

    /// Reads the monitors' secrets with `key_secrets`, so that the values of the Text secrets
    /// a monitor's steps name are hidden in each check made with them before anything reads it
    /// (`MonitorCheckSecretValues`, #10825). Without it, a check is read as it came. The tokens
    /// that a scrub rule leaves in the place of addresses are made with them too.
    pub fn with_secret_values_hidden(mut self, key_secrets: KeySecrets) -> Self {
        self.key_secrets = Some(key_secrets);
        self
    }

    /// Attaches a ClickHouse `MonitorLogV4` writer (or custom sink) that records
    /// every completed evaluation with `monitorSummary`, `evaluationDetails`,
    /// and `evaluationSummary`.
    pub fn with_monitor_log_writer(mut self, writer: Arc<dyn MonitorLogWriter>) -> Self {
        self.monitor_log = Some(writer);
        self
    }

    /// Attaches a ClickHouse or in-memory series reader for `EvaluateOverTime`
    /// and `CriteriaFilterMatchHistory` filters.
    pub fn with_series_reader(mut self, reader: Arc<dyn MonitorSeriesReader>) -> Self {
        self.series_reader = Some(reader);
        self
    }

    /// Wires ClickHouse `MonitorLogV4` logging ([`ClickHouseMonitorLogWriter`]),
    /// ClickHouse series/match-history reads ([`ClickHouseMonitorSeriesReader`]),
    /// and OpenStack alert context reads on [`MonitorRecords`].
    pub fn with_clickhouse(mut self, client: ClickHouseClient) -> Self {
        self.records = self.records.with_clickhouse(client.clone());
        self.monitor_log = Some(Arc::new(ClickHouseMonitorLogWriter::new(client.clone())));
        self.series_reader = Some(Arc::new(ClickHouseMonitorSeriesReader::new(client)));
        self
    }

    /// Attaches a background lease renewer for long-running evaluations.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_lock_renewer(mut self, renewer: Arc<dyn LockLeaseRenewer>) -> Self {
        self.lock_renewer = Some(renewer);
        self
    }

    /// Attaches a compact per-probe verdict cache used during multi-probe agreement.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_probe_verdict_store(mut self, store: Arc<dyn ProbeVerdictStore>) -> Self {
        self.verdict_store = Some(store);
        self
    }

    /// Attaches a shared [`CacheBackend`] for compact probe verdicts
    /// ([`CacheProbeVerdictStore`]), heartbeat fencing ([`MonitorHeartbeatState`]),
    /// the order of each probe's results, the replies to emails, and the criteria that could not
    /// be judged.
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.verdict_store = Some(Arc::new(CacheProbeVerdictStore::new(Arc::clone(&cache))));
        self.heartbeat_state = Some(MonitorHeartbeatState::with_cache(Arc::clone(&cache)));
        self.maintenance_suppression = MaintenanceSuppressionCache::with_cache(Arc::clone(&cache));
        self.probe_result_order = ProbeResultOrder::with_cache(Arc::clone(&cache));
        self.series_behind_status = Arc::clone(&cache);
        self.cache = Some(cache);
        self
    }

    /// Attaches a heartbeat write fencer and arrival tracker ([`MonitorHeartbeatState`]).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_heartbeat_state(mut self, state: MonitorHeartbeatState) -> Self {
        self.heartbeat_state = Some(state);
        self
    }

    /// Attaches a [`ProbeLastLogWriteFence`] honoring
    /// `MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_SECONDS` (`#14693`).
    pub fn with_last_log_fence(mut self, fence: ProbeLastLogWriteFence) -> Self {
        self.last_log_fence = Some(fence);
        self
    }

    /// Overrides the [`ReceivingCoverage`] reader used to exclude OneUptime
    /// non-receiving stretches from silence evaluations.
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_receiving_coverage(mut self, coverage: ReceivingCoverage) -> Self {
        self.receiving_coverage = Some(coverage);
        self
    }

    /// Attaches a [`RealtimeEventEmitter`] used to announce `Monitor` updates
    /// when a monitor receives its first measurement (`MonitorFirstMeasured`, #14215).
    pub fn with_realtime_emitter(mut self, emitter: Arc<dyn RealtimeEventEmitter>) -> Self {
        self.realtime_emitter = Some(emitter);
        self
    }

    /// Wires Valkey's compact probe verdict caching ([`ValkeyProbeVerdictStore`]), and what the
    /// servers know of each other's entries in the lists of metrics.
    pub fn with_valkey(mut self, valkey: ValkeyCacheBackend) -> Self {
        let client = valkey.client().clone();
        self.verdict_store = Some(Arc::new(ValkeyProbeVerdictStore::new(client)));
        self.metric_list = self.metric_list.with_valkey(valkey);
        self
    }

    /// What writes records with their hooks, as a person's writes are.
    pub(crate) fn service(&self) -> &PgService {
        self.records.service()
    }

    /// The projects' lists of the metrics that checks and polls store.
    pub(crate) fn metric_list(&self) -> &MetricList {
        &self.metric_list
    }

    pub(crate) fn is_billing_enabled(&self) -> bool {
        self.records.is_billing_enabled()
    }

    /// Whether a `MonitorLogV4` writer is currently attached.
    pub fn has_monitor_log_writer(&self) -> bool {
        self.monitor_log.is_some()
    }

    /// Whether a ClickHouse/in-memory series reader is currently attached.
    pub fn has_series_reader(&self) -> bool {
        self.series_reader.is_some()
    }

    /// Background lease renewer attached to this evaluator, if any.
    pub fn lock_renewer(&self) -> Option<Arc<dyn LockLeaseRenewer>> {
        self.lock_renewer.clone()
    }

    /// Returns the configured [`MonitorHeartbeatState`], if any.
    pub fn heartbeat_state(&self) -> Option<&MonitorHeartbeatState> {
        self.heartbeat_state.as_ref()
    }

    /// Returns the configured [`ReceivingCoverage`] reader, if any.
    pub fn receiving_coverage(&self) -> Option<&ReceivingCoverage> {
        self.receiving_coverage.as_ref()
    }

    /// Returns the PostgreSQL pool used by this evaluator.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Lists a check sent from outside (Incoming Request, Incoming Email, or
    /// Server report) that reached a paused monitor (`MonitorNotEvaluated.record`,
    /// issue #11141 / #14213):
    /// - ignores internal sweep re-evaluations (`onlyCheck* == true`) and non-external types;
    /// - preserves the arrival timestamp of a Server report in [`MonitorHeartbeatState`] so
    ///   post-pause heartbeats do not false-alert (requests and emails are kept as they come);
    /// - writes a `MonitorLogV4` row with `isNotEvaluated: true` and
    ///   `evaluationSummary.events = [{ type: "not-evaluated", notEvaluatedReason, ... }]`,
    ///   respecting `keep_response_content` redaction.
    ///
    /// Best-effort: never fails or alters the caller's refusal outcome.
    pub async fn record_not_evaluated(&self, record: NotEvaluatedRecord<'_>) {
        let NotEvaluatedRecord {
            project_id,
            monitor_id,
            monitor_type: monitor_type_str,
            keep_response_content,
            check_payload,
            reason,
            now,
        } = record;
        if !is_sent_from_outside(monitor_type_str) || is_own_sweep_check(check_payload) {
            return;
        }

        if let Some(hb) = &self.heartbeat_state {
            if monitor_type_str == monitor_type::SERVER {
                let received_at =
                    parse_payload_timestamp(check_payload.get("requestReceivedAt")).unwrap_or(now);
                hb.record_server_report(monitor_id, received_at).await;
            }
        }

        let summary = MonitorEvaluationSummary::not_evaluated_for_pause(now, reason);
        let check = (check_payload, keep_response_content);
        self.log_not_evaluated((project_id, monitor_id), monitor_type_str, check, summary)
            .await;
    }

    /// Lists a check that cannot be judged as its monitor is set up in the log of the monitor,
    /// where somebody finds what to correct.
    pub(crate) async fn record_not_judged(
        &self,
        (project_id, monitor_id): (Uuid, Uuid),
        monitor_type: &str,
        reason: &NotJudged,
        now: DateTime<Utc>,
    ) {
        tracing::warn!(monitor = %monitor_id, %reason, "a monitor cannot be judged as it is set up");
        let summary = MonitorEvaluationSummary::not_judged(now, reason);
        let nothing_read = json!({});
        let check = (&nothing_read, true);
        self.log_not_evaluated((project_id, monitor_id), monitor_type, check, summary)
            .await;
    }

    /// Gives up a check, whose evaluation failed with `error` on its last attempt: says so in
    /// the log of the server and in the one of its monitor, as far as that is known.
    pub(crate) async fn give_up_check(&self, monitor_id: Option<Uuid>, error: &str) {
        tracing::error!(
            monitor = ?monitor_id,
            error,
            "a check could not be evaluated and was given up"
        );
        if let Some(monitor_id) = monitor_id {
            let summary = MonitorEvaluationSummary::given_up(Utc::now());
            self.log_check_without_verdict(monitor_id, summary).await;
        }
    }

    /// Lists a check that was not judged in the log of its monitor, as far as that is known.
    async fn log_check_without_verdict(&self, monitor_id: Uuid, summary: MonitorEvaluationSummary) {
        let monitor: Result<Option<(Uuid, Option<String>)>, sqlx::Error> = sqlx::query_as(
            r#"SELECT "projectId", "monitorType" FROM "Monitor"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_id)
        .fetch_optional(&self.pool)
        .await;
        match monitor {
            Ok(Some((project_id, monitor_type))) => {
                let ids = (project_id, monitor_id);
                let monitor_type = monitor_type.unwrap_or_default();
                self.log_not_evaluated(ids, &monitor_type, (&json!({}), true), summary)
                    .await;
            }
            Ok(None) => {}
            Err(error) => tracing::warn!(
                monitor = %monitor_id,
                %error,
                "a check that was not judged could not be listed in its monitor's log"
            ),
        }
    }

    /// Writes the log entry of a check that judged nothing, whose content may be kept or not.
    async fn log_not_evaluated(
        &self,
        (project_id, monitor_id): (Uuid, Uuid),
        monitor_type: &str,
        (check, keep_response_content): (&Value, bool),
        summary: MonitorEvaluationSummary,
    ) {
        let Some(writer) = &self.monitor_log else {
            return;
        };
        let evaluated_at = summary.evaluated_at;
        let monitor_summary = json!({
            "monitorId": monitor_id.to_string(),
            "monitorType": monitor_type,
            "projectId": project_id.to_string(),
            "evaluatedAt": evaluated_at.to_rfc3339(),
            "isNotEvaluated": true,
        });
        let reason = summary
            .events
            .iter()
            .find_map(|event| event.not_evaluated_reason.as_deref());
        let evaluation_details = json!({ "notEvaluatedReason": reason, "isNotEvaluated": true });
        let record = MonitorLogRecord {
            project_id,
            monitor_id,
            evaluated_at,
            keep_response_content,
            retention_days: read_monitor_log_retention_days(&self.pool).await,
            check_payload: check.clone(),
            monitor_summary,
            evaluation_details,
            evaluation_summary: Some(summary),
            monitor_type: Some(monitor_type.to_string()),
            configured_destination: None,
            is_not_evaluated: true,
        };
        if let Err(err) = writer.write_log(&record).await {
            tracing::warn!(
                monitor_id = %monitor_id,
                error = %err,
                "failed to write not-evaluated MonitorLogV4 row"
            );
        }
    }

    /// `check`, made for the monitor `monitor_id`, with the values of the Text secrets it was
    /// made with hidden (`MonitorCheckSecretValues.hideInMonitorCheck`): those that its probe was
    /// handed, and those that its steps name, of the secrets the monitor may use, as they are
    /// now. As it came when there are none, or when this evaluator reads no secrets.
    async fn with_monitor_secret_values_hidden<'c>(
        &self,
        monitor_id: Uuid,
        monitor: &CheckedMonitor,
        check: &'c Value,
        now: DateTime<Utc>,
    ) -> Result<Cow<'c, Value>, EvaluationError> {
        let Some(key_secrets) = &self.key_secrets else {
            return Ok(Cow::Borrowed(check));
        };
        let names_secrets = steps_reference_secrets(&monitor.steps);
        // A check that was made before the steps were changed may have been made with one.
        let unchanged_for = (now - monitor.updated_at).to_std().unwrap_or_default();
        if !names_secrets && unchanged_for > HANDED_OUT_KEPT_FOR {
            return Ok(Cow::Borrowed(check));
        }
        let mut values = match id_in(check, "probeId") {
            Some(probe_id) => {
                let ids = (monitor_id, probe_id);
                self.values_handed_out(key_secrets, ids, now).await?
            }
            None => BTreeSet::new(),
        };
        if names_secrets {
            let secrets = load_secrets_for_monitors(&self.pool, key_secrets, &[monitor_id], None)
                .await?
                .remove(&monitor_id)
                .unwrap_or_default();
            values.extend(secret_values_to_hide(&monitor.steps, &secrets));
        }
        Ok(hide_check_secret_values(&monitor.steps, &values, check))
    }

    /// The values of secrets that a probe was handed of late with a monitor or a monitor test,
    /// both by their ids. A read that fails fails the check, and it is tried again.
    async fn values_handed_out(
        &self,
        key_secrets: &KeySecrets,
        ids: (Uuid, Uuid),
        now: DateTime<Utc>,
    ) -> Result<BTreeSet<String>, EvaluationError> {
        let cache = self.series_behind_status.as_ref();
        let values = handed_out_with(cache, key_secrets, ids, now).await;
        values.map_err(|error| {
            EvaluationError::Telemetry(format!("the secrets it was made with: {error}"))
        })
    }

    /// A Test Monitor run's `check` with the values of the secrets it ran with hidden
    /// (`MonitorCheckSecretValues.hideInMonitorTestCheck`): those that its probe was handed, and
    /// those that it would be handed now (`loadSecretsForMonitorTest`), its monitor's while the
    /// monitor is in the test's project, and for a monitor not saved yet those every monitor of
    /// the project may use. As it came when its steps name none, or when this evaluator reads no
    /// secrets.
    pub async fn hide_monitor_test_secret_values(
        &self,
        (test_id, probe_id): (Uuid, Uuid),
        project_id: Uuid,
        monitor_id: Option<Uuid>,
        monitor_steps: &Value,
        check: &Value,
    ) -> Result<Value, EvaluationError> {
        let Some(key_secrets) = &self.key_secrets else {
            return Ok(check.clone());
        };
        if !steps_reference_secrets(monitor_steps) {
            return Ok(check.clone());
        }
        let secrets = match monitor_id {
            Some(monitor_id) => {
                load_secrets_for_monitors(&self.pool, key_secrets, &[monitor_id], Some(project_id))
                    .await?
                    .remove(&monitor_id)
                    .unwrap_or_default()
            }
            None => load_project_all_monitor_secrets(&self.pool, key_secrets, project_id).await?,
        };
        let ids = (test_id, probe_id);
        let mut values = self.values_handed_out(key_secrets, ids, Utc::now()).await?;
        values.extend(secret_values_to_hide(monitor_steps, &secrets));
        Ok(hide_check_secret_values(monitor_steps, &values, check).into_owned())
    }

    /// Applies one probe's check (Node's `ProbeMonitorResponse`, as the probe
    /// sent it) to its monitor, at `now`.
    ///
    /// It is dropped when a newer one of the same probe came in before it was its turn
    /// (see `result_order`).
    pub async fn evaluate_probe_response(
        &self,
        response: &Value,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor_id = id_in(response, "monitorId")
            .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let result = ProbeResult::of_check(monitor_id, response, now);
        if let Some(result) = &result {
            self.probe_result_order.record(result, now).await;
        }
        let guard = self.hold_lock(monitor_id).await;
        if matches!(guard, Ok(_) | Err(EvaluationError::Locked(_)))
            && self.is_old_result(result.as_ref(), now).await
        {
            if let Ok(guard) = guard {
                guard.release().await;
            }
            return Ok(Evaluation {
                monitor_id: monitor_id.to_string(),
                ..Evaluation::default()
            });
        }
        let guard = guard?;
        let evaluated = self.evaluate_held(monitor_id, response, now, &guard).await;
        guard.release().await;
        evaluated
    }

    /// Evaluates a probe check for **Test Monitor** (`MonitorTest`, `#14433`) against
    /// `monitor_steps` WITHOUT mutating monitor status, incidents, or alerts.
    /// Returns a structured evaluation result (`criteriaMetId`, `rootCause`,
    /// `monitorStatusId`, `perSeriesMode`, `evaluationSummary`) suitable for storing
    /// alongside `MonitorTest.monitorStepProbeResponse`.
    #[allow(clippy::too_many_arguments)]
    pub async fn evaluate_monitor_test_response(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
        monitor_type_str: &str,
        monitor_steps: &Value,
        step_id: Option<&str>,
        response: &Value,
        now: DateTime<Utc>,
    ) -> Result<Value, EvaluationError> {
        let mut monitor_steps = monitor_steps.clone();
        read_criteria_values(&mut monitor_steps);
        let judges_nothing = |summary: MonitorEvaluationSummary| {
            json!({
                "criteriaMetId": Value::Null,
                "rootCause": Value::Null,
                "monitorStatusId": Value::Null,
                "perSeriesMode": false,
                "evaluationSummary": summary.to_json_value(),
            })
        };
        if says_nothing(response) {
            return Ok(judges_nothing(summary_of(response, now)));
        }
        let Some(step) = find_step_to_judge(&monitor_steps, step_id) else {
            return Ok(judges_nothing(MonitorEvaluationSummary::new(now)));
        };
        let async_ctx = AsyncJudgeContext {
            monitor: JudgedMonitor {
                monitor_type: monitor_type_str,
                now,
            },
            project_id,
            monitor_id,
            probe_id: id_in(response, "probeId"),
            monitoring_interval: None,
            monitor_steps: &monitor_steps,
            keep_response_content: true,
            series_reader: self.series_reader.as_deref(),
            criteria_in_effect: None,
            receiving_coverage: self.receiving_coverage.as_ref(),
        };
        // A test is no check of the monitor's: its history stays as it is.
        let (verdict, summary) = judge_step_async_read_only(&async_ctx, step, response).await?;
        let criteria_met_id = verdict
            .first_met
            .as_ref()
            .filter(|m| !m.criteria_id.is_empty())
            .map(|m| m.criteria_id.clone());
        let root_cause = verdict
            .first_met
            .as_ref()
            .filter(|m| !m.root_cause.is_empty())
            .map(|m| m.root_cause.clone());
        let monitor_status_id = verdict
            .status_met
            .as_ref()
            .and_then(|s| stored_id(s.criteria.get("monitorStatusId")));
        Ok(json!({
            "criteriaMetId": criteria_met_id,
            "rootCause": root_cause,
            "monitorStatusId": monitor_status_id,
            "perSeriesMode": verdict.per_series_mode,
            "evaluationSummary": summary.to_json_value(),
        }))
    }

    /// Applies a request for an Incoming Request monitor (Node's
    /// `IncomingMonitorRequest`, [`crate::incoming_request`]) to its monitor,
    /// at `now`: one that arrived, which is written down as the monitor's
    /// latest, or the heartbeat sweep's check of when one last did
    /// (`onlyCheckForIncomingRequestReceivedAt`). A request that came with a
    /// key is refused when the key is no longer the monitor's.
    pub async fn evaluate_incoming_request(
        &self,
        request: &Value,
        presented_key: Option<PresentedKey<'_>>,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        self.evaluate_incoming_request_with_options(request, presented_key, None, now)
            .await
    }

    /// Judges an Incoming Request monitor again on the latest request it got, for when that came:
    /// the heartbeat sweep's `check`, which says as of when, and when the sweep knew the last one
    /// to have come. The request may be large, and is read once there is memory for it.
    pub async fn evaluate_latest_request(
        &self,
        check: &Value,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor_id = id_in(check, "monitorId")
            .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let project = id_in(check, "projectId");
        let mut room = Room::for_request();
        loop {
            let guard = self.hold_lock(monitor_id).await?;
            let evaluated = self
                .evaluate_latest_request_held(monitor_id, check, &room, now, &guard)
                .await;
            guard.release().await;
            match evaluated? {
                ControlFlow::Break(evaluation) => return Ok(evaluation),
                ControlFlow::Continue(needed) => room.become_of(needed, project).await?,
            }
        }
    }

    /// Like [`Self::evaluate_incoming_request`], carrying an optional
    /// [`SkippedIncomingRequestsNote`] recorded at the top of the evaluation's
    /// summary events (Node's `MonitorResourceOptions.skippedIncomingRequests`).
    pub async fn evaluate_incoming_request_with_options(
        &self,
        request: &Value,
        presented_key: Option<PresentedKey<'_>>,
        skipped: Option<&SkippedIncomingRequestsNote>,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor_id = id_in(request, "monitorId")
            .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let guard = self.hold_lock(monitor_id).await?;
        let evaluated = self
            .evaluate_incoming_held(monitor_id, request, presented_key, skipped, now, &guard)
            .await;
        guard.release().await;
        evaluated
    }

    /// Applies a Server monitor report (infrastructure agent metrics & running processes)
    /// to its monitor, persisting `serverMonitorResponse` and `serverMonitorRequestReceivedAt`.
    pub async fn evaluate_server_monitor(
        &self,
        response: &Value,
        presented_key: Option<PresentedKey<'_>>,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor_id = id_in(response, "monitorId")
            .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let guard = self.hold_lock(monitor_id).await?;
        let evaluated = self
            .evaluate_server_held(monitor_id, response, presented_key, now, &guard)
            .await;
        guard.release().await;
        evaluated
    }

    /// Applies an Incoming Email monitor check to its monitor, persisting
    /// `incomingEmailMonitorRequest` and `incomingEmailMonitorLastEmailReceivedAt`.
    pub async fn evaluate_incoming_email(
        &self,
        request: &Value,
        presented_key: Option<PresentedKey<'_>>,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor_id = id_in(request, "monitorId")
            .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let guard = self.hold_lock(monitor_id).await?;
        let evaluated = self
            .evaluate_incoming_email_held(monitor_id, request, presented_key, now, &guard)
            .await;
        guard.release().await;
        evaluated
    }

    /// Applies a Network Device check (SNMP poll, ICMP ping, or SNMP trap) to its monitor.
    pub async fn evaluate_network_device(
        &self,
        response: &Value,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor_id = id_in(response, "monitorId")
            .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let guard = self.hold_lock(monitor_id).await?;
        let evaluated = self
            .evaluate_network_device_held(monitor_id, response, now, &guard)
            .await;
        guard.release().await;
        evaluated
    }

    /// Applies a Probe Status evaluation of one step - the step's probes and their counts
    /// (`connectedProbeCount`, `disconnectedProbeCount`, `behindProbeCount`) - to a
    /// `Probe Status` monitor, judged by that step's criteria (`MonitorResourceUtil.monitorResource`).
    pub async fn evaluate_probe_status_step(
        &self,
        monitor_id: Uuid,
        step_id: &str,
        response: &Value,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        let guard = self.hold_lock(monitor_id).await?;
        let evaluated = self
            .evaluate_typed_held(
                monitor_id,
                Some(monitor_type::PROBE_STATUS),
                Some(step_id),
                response,
                now,
                &guard,
            )
            .await;
        guard.release().await;
        evaluated
    }

    /// Applies a pre-queried telemetry or infrastructure evaluation response (Logs, Traces,
    /// Exceptions, Profiles, Security Events, AI / LLM, Metrics, Kubernetes, Docker, Host,
    /// Podman, Docker Swarm, Proxmox, OpenStack, VMware, XCP-ng, Ceph, Storage Array,
    /// IoT Device) to its monitor.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn evaluate_telemetry_response(
        &self,
        monitor_id: Uuid,
        step_id: Option<&str>,
        response: &Value,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        self.evaluate_telemetry_window(monitor_id, step_id, response, None, now)
            .await
    }

    /// Applies what was read of `judged_window` to its monitor at `now`, which is later than the
    /// window's end when the check runs late: the log says which window it was.
    pub(crate) async fn evaluate_telemetry_window(
        &self,
        monitor_id: Uuid,
        step_id: Option<&str>,
        response: &Value,
        judged_window: Option<MonitorEvaluationWindow>,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        let guard = self.hold_lock(monitor_id).await?;
        let evaluated = self
            .evaluate_telemetry_held(monitor_id, step_id, response, judged_window, now, &guard)
            .await;
        guard.release().await;
        evaluated
    }
}

mod every_email;
pub use every_email::REPLY_MEMORY_NAMESPACE;
mod given_up;
mod held;
mod helpers;
mod kept_status;
mod not_judged;
mod opening;
mod reasons;
mod result_order;
mod silent;
mod status_of_steps;
mod verdict;
mod without_ping;

mod hashed_addresses;
use hashed_addresses::HashingProjects;
pub(crate) use hashed_addresses::{HashedAddresses, LookedFor};
use helpers::*;
use reasons::ReasonsOfCheck;
use result_order::{ProbeResult, ProbeResultOrder};
use status_of_steps::StatusOfSteps;
pub(crate) use without_ping::says_nothing;
use without_ping::summary_of;

#[cfg(test)]
mod silent_window_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn silent_infrastructure_window_protects_infra_and_quiet_telemetry_monitors() {
        // Host monitor with empty metricResult -> silent window (do NOT auto-resolve open incidents).
        assert!(is_silent_infrastructure_window(
            "Host",
            &json!({ "metricResult": [{ "alias": "a", "data": [] }] })
        ));
        assert!(is_silent_infrastructure_window(
            "Kubernetes",
            &json!({ "metricResult": [] })
        ));
        // Host monitor with real points -> NOT silent.
        assert!(!is_silent_infrastructure_window(
            "Host",
            &json!({ "metricResult": [{ "alias": "a", "data": [{ "value": 42.0 }] }] })
        ));
        // Non-infra Website monitor is never treated as a silent infrastructure window.
        assert!(!is_silent_infrastructure_window(
            "Website",
            &json!({ "isOnline": true })
        ));
        // Traces/Metrics monitor with explicit isQuietWindow: true -> silent.
        assert!(is_silent_infrastructure_window(
            "Traces",
            &json!({ "isQuietWindow": true })
        ));
    }

    #[test]
    fn unmeasured_network_device_check_protects_stale_and_unmatched_sweeps() {
        // Stale poll sweep without fresh SNMP measurement -> unmeasured.
        assert!(is_unmeasured_network_device_check(
            "Network Device",
            &json!({ "isStalePoll": true, "pingResponse": { "isOnline": false } })
        ));
        // Ping-only offline payload lacking snmpResponse -> unmeasured.
        assert!(is_unmeasured_network_device_check(
            "Network Device",
            &json!({ "pingResponse": { "isOnline": false } })
        ));
        // Fresh poll with snmpResponse -> measured (normal recovery allowed).
        assert!(!is_unmeasured_network_device_check(
            "Network Device",
            &json!({ "snmpResponse": { "isOnline": true } })
        ));
        // Unmatched SNMP trap -> unmeasured.
        assert!(is_unmeasured_network_device_check(
            "Network Device",
            &json!({ "snmpTrapResponse": { "oid": "1.3.6.1.4.1.9" } })
        ));
    }

    #[test]
    fn is_silent_infrastructure_window_checks_series_breakdown_data() {
        assert!(!is_silent_infrastructure_window(
            monitor_type::KUBERNETES,
            &json!({
                "metricResult": [],
                "seriesBreakdown": [{ "aggregatedResults": [{ "data": [{ "value": 1.0 }] }] }]
            })
        ));
        assert!(is_silent_infrastructure_window(
            monitor_type::KUBERNETES,
            &json!({
                "metricResult": [],
                "seriesBreakdown": [{ "aggregatedResults": [{ "data": [] }] }]
            })
        ));
    }

    #[test]
    fn managed_device_check_in_silence_protects_all_six_mdm_metrics_only_when_empty() {
        for metric_name in MANAGED_DEVICE_CHECK_IN_METRIC_NAMES {
            // Empty window on any managed-device metric -> silent (preserve open alerts).
            let empty = json!({
                "metricResult": [{ "alias": "a", "data": [] }],
                "seriesBreakdown": [],
                "metricViewConfig": {
                    "queryConfigs": [{
                        "metricQueryData": { "filterData": { "metricName": metric_name } }
                    }]
                }
            });
            assert!(
                reads_managed_device_check_ins(&empty),
                "expected reads_managed_device_check_ins for {metric_name}"
            );
            assert!(
                is_managed_device_quiet_window(&empty),
                "expected quiet window for {metric_name}"
            );
            assert!(
                is_silent_infrastructure_window(monitor_type::METRICS, &empty),
                "expected silent window for Metrics monitor reading {metric_name}"
            );

            // Non-empty reading in metricResult -> NOT silent (normal resolution allowed).
            let with_data = json!({
                "metricResult": [{ "alias": "a", "data": [{ "value": 0.0 }] }],
                "metricViewConfig": {
                    "queryConfigs": [{
                        "metricQueryData": { "filterData": { "metricName": metric_name } }
                    }]
                }
            });
            assert!(!is_silent_infrastructure_window(
                monitor_type::METRICS,
                &with_data
            ));

            // Non-empty reading in seriesBreakdown -> NOT silent.
            let with_series = json!({
                "metricResult": [],
                "seriesBreakdown": [{ "aggregatedResults": [{ "data": [{ "value": 5.0 }] }] }],
                "metricViewConfig": {
                    "queryConfigs": [{
                        "metricQueryData": { "filterData": { "metricName": metric_name } }
                    }]
                }
            });
            assert!(!is_silent_infrastructure_window(
                monitor_type::METRICS,
                &with_series
            ));
        }

        // Mixed query (managed-device metric + ordinary metric) -> NOT treated as MDM-only silence.
        let mixed = json!({
            "metricResult": [{ "alias": "a", "data": [] }, { "alias": "b", "data": [] }],
            "metricViewConfig": {
                "queryConfigs": [
                    { "metricQueryData": { "filterData": { "metricName": "oneuptime.managed_device.check_in.age" } } },
                    { "metricQueryData": { "filterData": { "metricName": "system.cpu.utilization" } } }
                ]
            }
        });
        assert!(!reads_managed_device_check_ins(&mixed));
        assert!(!is_silent_infrastructure_window(
            monitor_type::METRICS,
            &mixed
        ));

        // Ordinary Metrics monitor with empty metricResult -> NOT treated as silent.
        let ordinary = json!({
            "metricResult": [{ "alias": "a", "data": [] }],
            "metricViewConfig": {
                "queryConfigs": [
                    { "metricQueryData": { "filterData": { "metricName": "http.server.duration" } } }
                ]
            }
        });
        assert!(!is_silent_infrastructure_window(
            monitor_type::METRICS,
            &ordinary
        ));

        // Missing metricResult array -> NOT quiet.
        let no_result = json!({
            "metricViewConfig": {
                "queryConfigs": [
                    { "metricQueryData": { "filterData": { "metricName": "oneuptime.managed_device.check_in.age" } } }
                ]
            }
        });
        assert!(!is_managed_device_quiet_window(&no_result));
    }
}
