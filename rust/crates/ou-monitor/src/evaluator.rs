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

use crate::check_secret_values::{hide_in_check, secret_values_to_hide, HiddenSecretValues};
use crate::criteria::{
    check_on, filter_type, judge_step_async, stored_id, AsyncJudgeContext, JudgedMonitor,
    MetCriteria, NotJudged, PerSeriesMatch, StepVerdict,
};
use crate::criteria_types::{
    is_infrastructure_monitor_type, is_telemetry_monitor_type, monitor_type,
};
use crate::evaluation_summary::{
    MonitorEvaluationEvent, MonitorEvaluationSummary, SkippedIncomingRequestsNote,
};
use crate::evidence_redaction::{
    redact_json, redact_text, redact_url, strip_agent_credentials, to_stored_check,
};
use crate::grouping::{
    collect_recoveries, decide_for_matched_criteria, is_grouping_configured, GroupingDecision,
    WHOLE_MONITOR_FINGERPRINT,
};
use crate::heartbeat_state::{
    HeartbeatEvaluation, HeartbeatKind, HeartbeatWrite, MonitorHeartbeatState,
    SERVER_REPORT_WRITE_EVERY_SECONDS,
};
use crate::history::{ClickHouseMonitorSeriesReader, CriteriaInEffect, MonitorSeriesReader};
use crate::incoming_request::{
    readers_copy_for, to_millisecond, to_storable_json, INCOMING_REQUEST,
};
use crate::json::truthy;
use crate::lock_renewal::{
    DistributedLockRenewer, EvaluationLockGuard, LockLeaseRenewer, ValkeyLockRenewer,
    EVALUATION_LOCK_REFRESH_INTERVAL,
};
use crate::monitor_keys::{KeySecrets, MonitorKeyColumn, PauseReason, PresentedKey};
use crate::monitor_log::{
    compute_probe_state_fingerprint, persist_incoming_email_request,
    persist_probe_last_monitoring_log, persist_server_monitor_response_with_options,
    read_monitor_log_retention_days, ClickHouseMonitorLogWriter, MonitorLogRecord,
    MonitorLogWriter, ProbeLastLogWriteFence,
};
use crate::monitor_metrics::extract_monitor_metric_points;
use crate::probe_agreement::{
    can_reuse_compact_verdict, check_probe_agreement, criteria_hash_of_step, read_assigned_probes,
    CacheProbeVerdictStore, CompactProbeVerdict, InMemoryProbeVerdictStore, ProbeAgreementResult,
    ProbeVerdictStore, ValkeyProbeVerdictStore,
};
use crate::probe_secrets::{
    load_project_all_monitor_secrets, load_secrets_for_monitors, steps_reference_secrets,
    DecryptedMonitorSecret, MonitorSecretCache,
};
use crate::receiving_coverage::ReceivingCoverage;
use crate::record_text::MonitorIdentity;
use crate::records::{
    criteria_of_steps, email_message_fingerprint, extract_email_thread_fingerprints,
    is_auto_reply_email, AutoResolveTemplates, DependencySuppression, MonitorRecordResources,
    MonitorRecords, Opening, RecordEvidence, RecordKind, RecordsError, Resolution, Resolving,
    MAX_OPENED_FROM_EMAILS_PER_HOUR,
};
use crate::retry_hints::has_recovery_condition;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use fred::prelude::Client as ValkeyClient;
use ou_cache::{CacheBackend, DistributedLock};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::milestones::ActivationMilestone;
use ou_db_pg::monitor_metric_retention::MonitorMetricRetention;
use ou_db_pg::{RealtimeEvent, RealtimeEventEmitter};
use ou_domain_core::monitors_probes::{
    MonitorStatusTimelineEngine, RecordMonitorStatusInput,
    MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE, MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE,
};
use ou_domain_core::{CoreDomainState, DomainError};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

/// Cache namespace for stale probe result ordering (`MonitorProbeResultOrder.NAMESPACE`).
const PROBE_RESULT_ORDER_NAMESPACE: &str = "monitor-probe-result-newest";
/// TTL in seconds for probe result ordering (`MonitorProbeResultOrder.EXPIRES_IN_SECONDS`).
const PROBE_RESULT_ORDER_TTL: Duration = Duration::from_secs(60 * 60);

/// Tracks the newest probe check timestamp (`monitoredAt`/`checkedAt` epoch ms)
/// seen per `(monitor_id, probe_id)` so older backlogged probe results that wait
/// behind a newer check from the same probe are dropped cleanly instead of
/// reverting the monitor to an earlier state (`MonitorProbeResultOrder`, `#14433`).
#[derive(Clone, Default)]
pub struct ProbeResultOrderTracker {
    cache: Option<Arc<dyn CacheBackend>>,
    local: Arc<Mutex<HashMap<(Uuid, Uuid), i64>>>,
}

impl std::fmt::Debug for ProbeResultOrderTracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProbeResultOrderTracker")
            .field("has_cache", &self.cache.is_some())
            .finish_non_exhaustive()
    }
}

impl ProbeResultOrderTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_cache(cache: Arc<dyn CacheBackend>) -> Self {
        Self {
            cache: Some(cache),
            local: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn cache_key(monitor_id: Uuid, probe_id: Uuid) -> String {
        format!(
            "{PROBE_RESULT_ORDER_NAMESPACE}:{}-{}",
            monitor_id.to_string().to_ascii_lowercase(),
            probe_id.to_string().to_ascii_lowercase()
        )
    }

    /// Records `checked_at_ms` as seen for `(monitor_id, probe_id)` (monotonic max).
    /// Never fails evaluation if cache is unreachable.
    pub async fn record(&self, monitor_id: Uuid, probe_id: Uuid, checked_at_ms: i64) {
        {
            let mut map = self.local.lock();
            let entry = map.entry((monitor_id, probe_id)).or_insert(checked_at_ms);
            if checked_at_ms > *entry {
                *entry = checked_at_ms;
            }
        }
        let Some(cache) = &self.cache else {
            return;
        };
        let key = Self::cache_key(monitor_id, probe_id);
        let current = match cache.get(&key).await {
            Ok(Some(raw)) => raw.trim().parse::<i64>().ok(),
            Ok(None) => None,
            Err(err) => {
                tracing::debug!(error = %err, "could not read probe result order cache");
                return;
            }
        };
        if current.is_some_and(|existing| existing >= checked_at_ms) {
            return;
        }
        if let Err(err) = cache
            .set(&key, checked_at_ms.to_string(), PROBE_RESULT_ORDER_TTL)
            .await
        {
            tracing::debug!(error = %err, "could not write probe result order cache");
        }
    }

    /// Returns `true` iff a strictly newer check from `probe_id` for `monitor_id`
    /// has already been recorded. Fails open (`false`) when cache is unreachable.
    pub async fn is_superseded(
        &self,
        monitor_id: Uuid,
        probe_id: Uuid,
        checked_at_ms: i64,
    ) -> bool {
        let local_newest = self.local.lock().get(&(monitor_id, probe_id)).copied();
        if local_newest.is_some_and(|newest| newest > checked_at_ms) {
            return true;
        }
        let Some(cache) = &self.cache else {
            return false;
        };
        let key = Self::cache_key(monitor_id, probe_id);
        match cache.get(&key).await {
            Ok(Some(raw)) => raw
                .trim()
                .parse::<i64>()
                .ok()
                .is_some_and(|newest| newest > checked_at_ms),
            Ok(None) => false,
            Err(err) => {
                tracing::debug!(error = %err, "could not read probe result order cache");
                false
            }
        }
    }
}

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

/// The monitor types a probe checks (`MonitorTypeHelper.isProbableMonitor`).
pub const PROBED_MONITOR_TYPES: [&str; 15] = [
    "API",
    "Website",
    "IP",
    "Ping",
    "Port",
    "SSL Certificate",
    "Synthetic Monitor",
    "Custom JavaScript Code",
    "DNS",
    "DNSSEC",
    "NTP",
    "Domain",
    "SQL Query",
    "Database",
    "External Status Page",
];

/// Node's per-monitor evaluation lock (`MonitorEvaluationLock`): its Redis
/// mutex's namespace, so that Node's and Rust's evaluations of one monitor
/// wait for each other on a shared Valkey.
pub const EVALUATION_LOCK_NAMESPACE: &str = "MonitorResourceUtil.monitorResource";
/// How long the lock is held at most before a refresh extends it (Node's `lockTimeout`).
pub const EVALUATION_LOCK_TTL: Duration = Duration::from_millis(5000);
/// Node's acquire window: 20 attempts, 100 ms apart.
const EVALUATION_LOCK_ATTEMPTS: u32 = 20;
const EVALUATION_LOCK_RETRY: Duration = Duration::from_millis(100);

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
}

/// Why a check was not applied.
#[derive(Debug, thiserror::Error)]
pub enum EvaluationError {
    /// Node refuses the check with this bad-data message; retrying will not help.
    #[error("{0}")]
    Refused(&'static str),
    /// Node judges the check with something not ported yet; nothing changed.
    #[error("{0}")]
    NotJudged(#[from] NotJudged),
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
    /// Node writes a move back to the default status as told to the
    /// monitor's owners already, so they are not told of it.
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
    /// The status of the monitor's latest status timeline row.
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
        Ok(last.map(|row| row.monitor_status_id))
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
            Err(DomainError::Internal(message))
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

/// The monitor a check is for, as read from Node's `Monitor` table.
#[derive(Debug, Clone)]
struct CheckedMonitor {
    project_id: Uuid,
    identity: MonitorIdentity,
    steps: Value,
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
/// made for, by its id as written, or the monitor's first step when it was
/// made for none or for a step the monitor no longer has.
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
    let reported = reported_step_id.filter(|id| !id.is_empty()).and_then(|id| {
        steps
            .iter()
            .find(|step| stored_id(step.get("id")).as_deref() == Some(id))
    });
    reported.or(steps.first()).copied()
}

/// `check` with the values of `secrets` that `monitor_steps` name hidden, the destination it
/// echoes its step's as configured (`MonitorCheckSecretValues.hide`); as it came when there is
/// nothing to hide.
fn hide_check_secret_values<'c>(
    monitor_steps: &Value,
    secrets: &[DecryptedMonitorSecret],
    check: &'c Value,
) -> Cow<'c, Value> {
    let values = secret_values_to_hide(monitor_steps, secrets);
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
fn criteria_has_silence_filter(criteria: &Map<String, Value>) -> bool {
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

fn id_in(response: &Value, key: &str) -> Option<Uuid> {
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

/// Why the monitor's status changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StatusMove {
    /// A met criteria sets it (`updateMonitorStatusTimeline`).
    Criteria,
    /// The monitor goes back to its default status (`moveToDefaultStatus`),
    /// which its owners are told of already.
    BackToDefault,
}

impl StatusMove {
    /// What Node says it skips when the status lock cannot be taken.
    const fn skipped(self) -> &'static str {
        match self {
            Self::Criteria => "this status change",
            Self::BackToDefault => "revert to default status",
        }
    }
}

/// Whether a telemetry check of an infrastructure monitor read nothing at all
/// (`MonitorResourceUtil.isSilentInfrastructureWindow`, `#14425` Finding 5):
/// agent/collector silence is NOT recovery, so open incidents/alerts must stay
/// open and the monitor must keep its current status until data returns.
pub fn is_silent_infrastructure_window(monitor_type_str: &str, check: &Value) -> bool {
    if matches!(
        monitor_type_str,
        monitor_type::TRACES | monitor_type::METRICS
    ) && check.get("isQuietWindow") == Some(&Value::Bool(true))
    {
        return true;
    }
    if !is_infrastructure_monitor_type(monitor_type_str) {
        return false;
    }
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
    let series_has_data = check
        .get("seriesBreakdown")
        .and_then(Value::as_array)
        .is_some_and(|series| {
            series.iter().any(|s| {
                s.get("aggregatedResults")
                    .and_then(Value::as_array)
                    .is_some_and(|res| has_data(res))
            })
        });
    !series_has_data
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
    default_status: Option<String>,
    /// True when multi-probe agreement agreed on primary criteria but did NOT
    /// reach agreement on status criteria (so current status is preserved).
    hold_status: bool,
    /// True when this check is an asynchronous discrete event (such as an SNMP trap)
    /// that can open records or set status when matched, but must NEVER auto-resolve
    /// existing open records or revert the monitor to default status (`#14428` Finding 5).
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
    probe_result_order: ProbeResultOrderTracker,
    /// What reads the monitors' secrets, to hide their values in the checks made with them.
    secret_reader: Option<MonitorSecretReader>,
    /// Optional steady-state write fence throttling redundant `MonitorProbe.lastMonitoringLog`
    /// JSONB TOAST updates (`MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_SECONDS`, `#14693`).
    last_log_fence: Option<ProbeLastLogWriteFence>,
}

/// What reads the monitors' secrets for [`PgMonitorEvaluator`]: the keys they are encrypted
/// with, and the short-lived copy Node's `MonitorSecretService` keeps of them.
#[derive(Clone)]
struct MonitorSecretReader {
    key_secrets: KeySecrets,
    cache: Arc<MonitorSecretCache>,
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
            .field("reads_monitor_secrets", &self.secret_reader.is_some())
            .finish_non_exhaustive()
    }
}

impl PgMonitorEvaluator {
    /// Reads from `pool`, writes statuses through `status` and records
    /// through `records`, and takes each monitor's evaluation lock on `lock`
    /// (Valkey, shared with Node's evaluations, in a running app).
    ///
    /// Defaults to an in-process [`InMemoryProbeVerdictStore`] so multi-probe
    /// agreement works on single-node deployments even when `keepResponseContent`
    /// is `false` and no Valkey cache is attached, and a [`ReceivingCoverage`]
    /// reader backed by `pool` (failing open to no gaps when the ledgers are empty).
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
            probe_result_order: ProbeResultOrderTracker::new(),
            secret_reader: None,
            last_log_fence: None,
        }
    }

    /// Reads the monitors' secrets with `key_secrets`, so that the values of the Text secrets
    /// a monitor's steps name are hidden in each check made with them before anything reads it
    /// (`MonitorCheckSecretValues`, #10825). Without it, a check is read as it came.
    pub fn with_secret_values_hidden(mut self, key_secrets: KeySecrets) -> Self {
        self.secret_reader = Some(MonitorSecretReader {
            key_secrets,
            cache: Arc::new(MonitorSecretCache::new()),
        });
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
    pub fn with_lock_renewer(mut self, renewer: Arc<dyn LockLeaseRenewer>) -> Self {
        self.lock_renewer = Some(renewer);
        self
    }

    /// Attaches a compact per-probe verdict cache used during multi-probe agreement.
    pub fn with_probe_verdict_store(mut self, store: Arc<dyn ProbeVerdictStore>) -> Self {
        self.verdict_store = Some(store);
        self
    }

    /// Attaches a shared [`CacheBackend`] for compact probe verdicts
    /// ([`CacheProbeVerdictStore`]), heartbeat fencing ([`MonitorHeartbeatState`]),
    /// and stale probe result ordering ([`ProbeResultOrderTracker`]).
    pub fn with_cache(mut self, cache: Arc<dyn CacheBackend>) -> Self {
        self.verdict_store = Some(Arc::new(CacheProbeVerdictStore::new(Arc::clone(&cache))));
        self.heartbeat_state = Some(MonitorHeartbeatState::with_cache(Arc::clone(&cache)));
        self.probe_result_order = ProbeResultOrderTracker::with_cache(cache);
        self
    }

    /// Attaches a heartbeat write fencer and arrival tracker ([`MonitorHeartbeatState`]).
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

    /// Wires both Valkey background lease renewal ([`ValkeyLockRenewer`]) and
    /// Valkey compact probe verdict caching ([`ValkeyProbeVerdictStore`]).
    pub fn with_valkey(mut self, client: ValkeyClient) -> Self {
        self.lock_renewer = Some(Arc::new(ValkeyLockRenewer::new(client.clone())));
        self.verdict_store = Some(Arc::new(ValkeyProbeVerdictStore::new(client)));
        self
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
    /// - preserves the arrival timestamp in [`MonitorHeartbeatState`] so post-pause
    ///   heartbeats do not false-alert;
    /// - writes a `MonitorLogV4` row with `isNotEvaluated: true` and
    ///   `evaluationSummary.events = [{ type: "not-evaluated", notEvaluatedReason, ... }]`,
    ///   respecting `keep_response_content` redaction.
    ///
    /// Best-effort: never fails or alters the caller's refusal outcome.
    #[allow(clippy::too_many_arguments)]
    pub async fn record_not_evaluated(
        &self,
        project_id: Uuid,
        monitor_id: Uuid,
        monitor_type_str: &str,
        keep_response_content: bool,
        check_payload: &Value,
        reason: PauseReason,
        now: DateTime<Utc>,
    ) {
        if !is_sent_from_outside(monitor_type_str) || is_own_sweep_check(check_payload) {
            return;
        }

        if let Some(hb) = &self.heartbeat_state {
            if monitor_type_str == INCOMING_REQUEST {
                let received_at =
                    parse_payload_timestamp(check_payload.get("incomingRequestReceivedAt"))
                        .unwrap_or(now);
                hb.record_incoming_request(monitor_id, received_at).await;
            } else if monitor_type_str == monitor_type::SERVER {
                let received_at =
                    parse_payload_timestamp(check_payload.get("requestReceivedAt")).unwrap_or(now);
                hb.record_server_report(monitor_id, received_at).await;
            }
        }

        let Some(writer) = &self.monitor_log else {
            return;
        };
        let retention_days = read_monitor_log_retention_days(&self.pool).await;
        let evaluation_summary = MonitorEvaluationSummary::not_evaluated_for_pause(now, reason);
        let monitor_summary = json!({
            "monitorId": monitor_id.to_string(),
            "monitorType": monitor_type_str,
            "projectId": project_id.to_string(),
            "evaluatedAt": now.to_rfc3339(),
            "isNotEvaluated": true,
        });
        let evaluation_details = json!({
            "notEvaluatedReason": reason.as_str(),
            "isNotEvaluated": true,
        });
        let record = MonitorLogRecord {
            project_id,
            monitor_id,
            evaluated_at: now,
            keep_response_content,
            retention_days,
            check_payload: check_payload.clone(),
            monitor_summary,
            evaluation_details,
            evaluation_summary: Some(evaluation_summary),
            monitor_type: Some(monitor_type_str.to_string()),
            configured_destination: None,
            is_not_evaluated: true,
        };
        if let Err(err) = writer.write_log(&record).await {
            tracing::warn!(
                monitor_id = %monitor_id,
                reason = reason.as_str(),
                error = %err,
                "failed to write not-evaluated MonitorLogV4 row"
            );
        }
    }

    /// `check`, made for the monitor `monitor_id` with `monitor_steps`, with the values of the
    /// Text secrets its steps name hidden (`MonitorCheckSecretValues.hideInMonitorCheck`): of the
    /// secrets the monitor may use. As it came when its steps name none - which costs no query -
    /// or when this evaluator reads no secrets.
    async fn with_monitor_secret_values_hidden<'c>(
        &self,
        monitor_id: Uuid,
        monitor_steps: &Value,
        check: &'c Value,
    ) -> Result<Cow<'c, Value>, EvaluationError> {
        let Some(reader) = &self.secret_reader else {
            return Ok(Cow::Borrowed(check));
        };
        if !steps_reference_secrets(monitor_steps) {
            return Ok(Cow::Borrowed(check));
        }
        let secrets = load_secrets_for_monitors(
            &self.pool,
            &reader.key_secrets,
            Some(&reader.cache),
            &[monitor_id],
            None,
        )
        .await?
        .remove(&monitor_id)
        .unwrap_or_default();
        Ok(hide_check_secret_values(monitor_steps, &secrets, check))
    }

    /// A Test Monitor run's `check` with the values of the secrets it ran with hidden
    /// (`MonitorCheckSecretValues.hideInMonitorTestCheck`), as its probe's fetch filled them in
    /// (`loadSecretsForMonitorTest`): its monitor's while the monitor is in the test's project,
    /// and for a monitor not saved yet those every monitor of the project may use. As it came
    /// when its steps name none, or when this evaluator reads no secrets.
    pub async fn hide_monitor_test_secret_values(
        &self,
        project_id: Uuid,
        monitor_id: Option<Uuid>,
        monitor_steps: &Value,
        check: &Value,
    ) -> Result<Value, EvaluationError> {
        let Some(reader) = &self.secret_reader else {
            return Ok(check.clone());
        };
        if !steps_reference_secrets(monitor_steps) {
            return Ok(check.clone());
        }
        let secrets = match monitor_id {
            Some(monitor_id) => load_secrets_for_monitors(
                &self.pool,
                &reader.key_secrets,
                None,
                &[monitor_id],
                Some(project_id),
            )
            .await?
            .remove(&monitor_id)
            .unwrap_or_default(),
            None => {
                load_project_all_monitor_secrets(&self.pool, &reader.key_secrets, project_id)
                    .await?
            }
        };
        Ok(hide_check_secret_values(monitor_steps, &secrets, check).into_owned())
    }

    /// Applies one probe's check (Node's `ProbeMonitorResponse`, as the probe
    /// sent it) to its monitor, at `now`.
    ///
    /// Orders checks per `(monitor_id, probe_id)` by `monitoredAt`/`checkedAt`
    /// (`MonitorProbeResultOrder`, `#14433`): if a newer result from the same
    /// probe was seen while waiting for (or failing to acquire) the per-monitor
    /// lock, the stale check is dropped cleanly instead of reverting the monitor.
    pub async fn evaluate_probe_response(
        &self,
        response: &Value,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor_id = id_in(response, "monitorId")
            .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let probe_id = id_in(response, "probeId");
        let checked_at_ms = parse_payload_timestamp(
            response
                .get("monitoredAt")
                .or_else(|| response.get("checkedAt")),
        )
        .map(|dt| dt.timestamp_millis());
        if let (Some(pid), Some(ts)) = (probe_id, checked_at_ms) {
            self.probe_result_order.record(monitor_id, pid, ts).await;
        }
        let guard = match self.hold_lock(monitor_id).await {
            Ok(guard) => guard,
            Err(EvaluationError::Locked(msg)) => {
                if let (Some(pid), Some(ts)) = (probe_id, checked_at_ms) {
                    if self
                        .probe_result_order
                        .is_superseded(monitor_id, pid, ts)
                        .await
                    {
                        tracing::debug!(
                            monitor_id = %monitor_id,
                            probe_id = %pid,
                            checked_at_ms = ts,
                            "dropping stale probe response superseded while waiting for lock"
                        );
                        return Ok(Evaluation {
                            monitor_id: monitor_id.to_string(),
                            ..Evaluation::default()
                        });
                    }
                }
                return Err(EvaluationError::Locked(msg));
            }
            Err(err) => return Err(err),
        };
        if let (Some(pid), Some(ts)) = (probe_id, checked_at_ms) {
            if self
                .probe_result_order
                .is_superseded(monitor_id, pid, ts)
                .await
            {
                guard.release().await;
                tracing::debug!(
                    monitor_id = %monitor_id,
                    probe_id = %pid,
                    checked_at_ms = ts,
                    "dropping stale probe response superseded after acquiring lock"
                );
                return Ok(Evaluation {
                    monitor_id: monitor_id.to_string(),
                    ..Evaluation::default()
                });
            }
        }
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
        let Some(step) = find_step_to_judge(monitor_steps, step_id) else {
            return Ok(json!({
                "criteriaMetId": Value::Null,
                "rootCause": Value::Null,
                "monitorStatusId": Value::Null,
                "perSeriesMode": false,
                "evaluationSummary": MonitorEvaluationSummary::new(now).to_json_value(),
            }));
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
            monitor_steps,
            keep_response_content: true,
            series_reader: self.series_reader.as_deref(),
            criteria_in_effect: None,
            receiving_coverage: self.receiving_coverage.as_ref(),
        };
        let (verdict, summary) = judge_step_async(&async_ctx, step, response).await?;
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
    pub async fn evaluate_telemetry_response(
        &self,
        monitor_id: Uuid,
        step_id: Option<&str>,
        response: &Value,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        let guard = self.hold_lock(monitor_id).await?;
        let evaluated = self
            .evaluate_telemetry_held(monitor_id, step_id, response, now, &guard)
            .await;
        guard.release().await;
        evaluated
    }

    /// `MonitorEvaluationLock.acquire`: one evaluation of a monitor at a
    /// time; a check that cannot have it in Node's window is tried again.
    /// Starts background lease renewal when a [`LockLeaseRenewer`] is configured.
    async fn hold_lock(&self, monitor_id: Uuid) -> Result<EvaluationLockGuard, EvaluationError> {
        let key = evaluation_lock_key(monitor_id);
        for attempt in 1..=EVALUATION_LOCK_ATTEMPTS {
            let acquired = self.lock.acquire(&key, EVALUATION_LOCK_TTL).await;
            match acquired.map_err(|error| EvaluationError::Locked(error.to_string()))? {
                Some(lease) => {
                    return Ok(EvaluationLockGuard::start(
                        Arc::clone(&self.lock),
                        lease,
                        EVALUATION_LOCK_TTL,
                        EVALUATION_LOCK_REFRESH_INTERVAL,
                        self.lock_renewer.clone(),
                    ));
                }
                None if attempt < EVALUATION_LOCK_ATTEMPTS => {
                    tokio::time::sleep(EVALUATION_LOCK_RETRY).await
                }
                None => {}
            }
        }
        tracing::debug!(
            "{monitor_id} - Could not acquire per-monitor processing lock within the acquire window; another worker is processing this monitor. Deferring to retry to preserve serialization."
        );
        Err(EvaluationError::Locked(
            "another evaluation of the monitor holds it".to_string(),
        ))
    }

    async fn evaluate_held(
        &self,
        monitor_id: Uuid,
        response: &Value,
        now: DateTime<Utc>,
        guard: &EvaluationLockGuard,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor = self.checked_monitor(monitor_id, None).await?;
        if !PROBED_MONITOR_TYPES.contains(&monitor.identity.monitor_type.as_str()) {
            return Err(EvaluationError::Refused(refusals::PROBE_NOT_ASSIGNED));
        }
        let monitor = monitor.unless_paused()?;
        // What the check carries of the secrets the monitor's steps name is hidden before
        // anything reads it (`MonitorCheckSecretValues.hideInMonitorCheck`, #10825).
        let hidden = self
            .with_monitor_secret_values_hidden(monitor_id, &monitor.steps, response)
            .await?;
        let response: &Value = &hidden;
        let evaluation = Evaluation {
            monitor_id: monitor_id.to_string(),
            project_id: monitor.project_id.to_string(),
            ..Evaluation::default()
        };
        if self.is_project_blocked(monitor.project_id).await? {
            return Ok(evaluation);
        }
        let probes = read_assigned_probes(&self.pool, monitor_id).await?;
        let Some(reporting_probe_id) = id_in(response, "probeId")
            .filter(|reporting| probes.iter().any(|p| p.probe_id == *reporting))
        else {
            return Err(EvaluationError::Refused(refusals::PROBE_NOT_ASSIGNED));
        };
        self.stamp_first_measured(&monitor, monitor_id, now).await;

        let reported_step_id = stored_id(response.get("monitorStepId"));
        let Some(step) = find_step_to_judge(&monitor.steps, reported_step_id.as_deref()) else {
            return Ok(evaluation);
        };
        let effective_step_id = stored_id(step.get("id"))
            .or(reported_step_id)
            .unwrap_or_else(|| "default".to_string());

        // Persist the reporting probe's latest check to MonitorProbe.lastMonitoringLog
        // so peer probes and UI readers observe it — unless the steady-state write fence
        // (MONITOR_PROBE_LAST_LOG_PERSIST_INTERVAL_SECONDS, #14693) throttles an unchanged
        // probe response while compact verdict caching is active.
        let can_reuse_verdict = self.verdict_store.is_some() && can_reuse_compact_verdict(step);
        let probe_state_fingerprint = compute_probe_state_fingerprint(response);
        let was_last_log_throttled = match (&self.last_log_fence, can_reuse_verdict) {
            (Some(fence), true) => {
                !fence
                    .should_persist(
                        monitor_id,
                        reporting_probe_id,
                        &effective_step_id,
                        &probe_state_fingerprint,
                    )
                    .await
            }
            _ => false,
        };
        if !was_last_log_throttled {
            persist_probe_last_monitoring_log(
                &self.pool,
                monitor_id,
                reporting_probe_id,
                &effective_step_id,
                response,
                monitor.keep_response_content,
                now,
            )
            .await?;
        }

        // Persist `oneuptime.monitor.*` / `custom.monitor.*` metrics to ClickHouse BEFORE
        // judging criteria so over-time windows include the current check (`#14430` Finding 1).
        let reporting_probe_name = probes
            .iter()
            .find(|p| p.probe_id == reporting_probe_id)
            .map(|p| p.probe_name.as_str());
        self.persist_monitor_metrics(
            &monitor,
            monitor_id,
            Some(reporting_probe_id),
            reporting_probe_name,
            Some(&effective_step_id),
            response,
            now,
        )
        .await;

        let started = Instant::now();
        let configured_dest = configured_destination_of_step(step);
        let criteria_in_effect = self
            .load_criteria_in_effect_if_needed(&monitor, monitor_id, step)
            .await;
        let async_ctx = AsyncJudgeContext {
            monitor: JudgedMonitor {
                monitor_type: &monitor.identity.monitor_type,
                now,
            },
            project_id: monitor.project_id,
            monitor_id,
            probe_id: Some(reporting_probe_id),
            monitoring_interval: monitor.monitoring_interval.as_deref(),
            monitor_steps: &monitor.steps,
            keep_response_content: monitor.keep_response_content,
            series_reader: self.series_reader.as_deref(),
            criteria_in_effect: criteria_in_effect.as_ref(),
            receiving_coverage: self.receiving_coverage.as_ref(),
        };
        let (verdict, mut summary) = judge_step_async(&async_ctx, step, response).await?;

        // If a steady-state write was throttled before judging, flush lastMonitoringLog now
        // whenever the evaluated verdict changed (e.g. response body changed at HTTP 200),
        // and keep the compact verdict cache updated for both single- and multi-probe monitors
        // (Node's `MonitorResource.ts`, `#14693`).
        if let Some(store) = self.verdict_store.as_deref().filter(|_| can_reuse_verdict) {
            let criteria_hash = criteria_hash_of_step(step);
            let monitor_id_str = monitor_id.to_string();
            let probe_id_str = reporting_probe_id.to_string();
            let probe_id_lower = probe_id_str.to_ascii_lowercase();
            let current_criteria_id = verdict
                .first_met
                .as_ref()
                .filter(|m| !m.criteria_id.is_empty())
                .map(|m| m.criteria_id.clone());
            let current_status_id = verdict
                .status_met
                .as_ref()
                .filter(|m| !m.criteria_id.is_empty())
                .map(|m| m.criteria_id.clone());

            if was_last_log_throttled {
                let prev = store
                    .get_verdicts(
                        &monitor_id_str,
                        &effective_step_id,
                        std::slice::from_ref(&probe_id_str),
                        &criteria_hash,
                    )
                    .await;
                let verdict_changed = match prev.get(&probe_id_lower) {
                    Some(previous) if previous.has_result => {
                        previous.criteria_met_id != current_criteria_id
                            || previous.status_criteria_id != current_status_id
                    }
                    _ => true,
                };
                if verdict_changed {
                    persist_probe_last_monitoring_log(
                        &self.pool,
                        monitor_id,
                        reporting_probe_id,
                        &effective_step_id,
                        response,
                        monitor.keep_response_content,
                        now,
                    )
                    .await?;
                    if let Some(fence) = &self.last_log_fence {
                        fence
                            .refresh(
                                monitor_id,
                                reporting_probe_id,
                                &effective_step_id,
                                &probe_state_fingerprint,
                            )
                            .await;
                    }
                }
            }

            let checked_at = parse_payload_timestamp(
                response
                    .get("monitoredAt")
                    .or_else(|| response.get("checkedAt")),
            )
            .map(|dt| dt.timestamp_millis())
            .unwrap_or_else(|| now.timestamp_millis());
            store
                .set_verdicts(&[CompactProbeVerdict {
                    probe_id: probe_id_lower,
                    monitor_id: monitor_id_str.to_ascii_lowercase(),
                    step_id: effective_step_id.clone(),
                    criteria_hash,
                    has_result: true,
                    criteria_met_id: current_criteria_id,
                    status_criteria_id: current_status_id,
                    root_cause: verdict.first_met.as_ref().map(|m| m.root_cause.clone()),
                    status_root_cause: verdict.status_met.as_ref().map(|m| m.root_cause.clone()),
                    checked_at,
                }])
                .await;
        }

        let active_probes_count = probes.iter().filter(|p| p.is_active()).count();
        if active_probes_count > 1 {
            let agreement = check_probe_agreement(
                monitor_id,
                &monitor.identity.monitor_type,
                monitor.minimum_probe_agreement,
                step,
                reporting_probe_id,
                &verdict,
                &probes,
                self.verdict_store.as_deref(),
                now,
            )
            .await;

            if !agreement.has_agreement {
                let previous_status = self.read_current_status(&monitor, monitor_id).await?;
                populate_summary_events(
                    &mut summary,
                    &evaluation,
                    Some(&agreement),
                    true,
                    now,
                    started,
                );
                self.write_monitor_log(
                    &monitor,
                    monitor_id,
                    response,
                    now,
                    previous_status.as_deref(),
                    &evaluation,
                    Some(&agreement),
                    true,
                    Some(summary),
                    configured_dest,
                )
                .await;
                return Ok(evaluation);
            }

            let agreed_verdict = build_agreed_verdict(&monitor.steps, &verdict, &agreement);
            let hold_status = !agreement.status_agreement.has_agreement;
            return self
                .apply_verdict(
                    &monitor,
                    monitor_id,
                    step,
                    reporting_probe_name.map(str::to_string),
                    response,
                    agreed_verdict,
                    hold_status,
                    Some(&agreement),
                    now,
                    evaluation,
                    guard,
                    summary,
                    configured_dest,
                    started,
                    true,
                )
                .await;
        }

        self.apply_verdict(
            &monitor,
            monitor_id,
            step,
            reporting_probe_name.map(str::to_string),
            response,
            verdict,
            false,
            None,
            now,
            evaluation,
            guard,
            summary,
            configured_dest,
            started,
            true,
        )
        .await
    }

    async fn evaluate_incoming_held(
        &self,
        monitor_id: Uuid,
        request: &Value,
        presented_key: Option<PresentedKey<'_>>,
        skipped: Option<&SkippedIncomingRequestsNote>,
        now: DateTime<Utc>,
        guard: &EvaluationLockGuard,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor = self
            .checked_monitor(monitor_id, presented_key.map(|key| key.column))
            .await?;
        if let Some(key) = presented_key {
            if !key.secrets.holds(key.key, monitor.stored_key.as_deref()) {
                tracing::debug!(
                    "{monitor_id} - The secret key this result came in with is no longer the monitor's."
                );
                return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
            }
        }
        if let Some(reason) = monitor.pause_reason {
            self.record_not_evaluated(
                monitor.project_id,
                monitor_id,
                &monitor.identity.monitor_type,
                monitor.keep_response_content,
                request,
                reason,
                now,
            )
            .await;
        }
        let monitor = monitor.unless_paused()?;
        let evaluation = Evaluation {
            monitor_id: monitor_id.to_string(),
            project_id: monitor.project_id.to_string(),
            ..Evaluation::default()
        };
        if self.is_project_blocked(monitor.project_id).await? {
            return Ok(evaluation);
        }
        let only_check =
            request.get("onlyCheckForIncomingRequestReceivedAt") == Some(&Value::Bool(true));
        if !only_check {
            self.stamp_first_measured(&monitor, monitor_id, now).await;
        }
        let is_incoming = monitor.identity.monitor_type == INCOMING_REQUEST;
        let mut wrote_latest_request = false;
        if is_incoming && !only_check && truthy(request.get("incomingRequestReceivedAt")) {
            let received_at =
                parse_payload_timestamp(request.get("incomingRequestReceivedAt")).unwrap_or(now);
            if let Some(hb) = &self.heartbeat_state {
                hb.record_incoming_request(monitor_id, received_at).await;
                let fp = MonitorHeartbeatState::get_incoming_request_fingerprint(
                    request,
                    &monitor.steps,
                );
                let write_due = skipped.is_some()
                    || hb
                        .is_write_due(monitor_id, HeartbeatWrite::IncomingRequest, Some(&fp))
                        .await;
                if write_due {
                    self.keep_latest_request(
                        monitor_id,
                        request,
                        monitor.keep_response_content,
                        now,
                    )
                    .await?;
                    hb.mark_written(
                        monitor_id,
                        HeartbeatWrite::IncomingRequest,
                        Some(&fp),
                        MonitorHeartbeatState::get_incoming_request_write_every_seconds(
                            &monitor.steps,
                        ),
                    )
                    .await;
                    wrote_latest_request = true;
                } else {
                    tracing::debug!(
                        "{monitor_id} - Incoming request not written: the same request was written moments ago."
                    );
                }
            } else {
                // Before the request is judged, so a monitor whose criteria are
                // not judged here still has its latest request.
                self.keep_latest_request(monitor_id, request, monitor.keep_response_content, now)
                    .await?;
                wrote_latest_request = true;
            }
        }
        let result = self
            .judge_check_with_options(
                &monitor,
                monitor_id,
                request,
                None,
                now,
                evaluation,
                guard,
                skipped,
                only_check || wrote_latest_request,
            )
            .await?;
        if is_incoming {
            self.mark_heartbeat_evaluated(&monitor, monitor_id, request, &result)
                .await;
        }
        Ok(result)
    }

    async fn evaluate_server_held(
        &self,
        monitor_id: Uuid,
        response: &Value,
        presented_key: Option<PresentedKey<'_>>,
        now: DateTime<Utc>,
        guard: &EvaluationLockGuard,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor = self
            .checked_monitor(monitor_id, presented_key.map(|key| key.column))
            .await?;
        if let Some(key) = presented_key {
            if !key.secrets.holds(key.key, monitor.stored_key.as_deref()) {
                return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
            }
        }
        if monitor.identity.monitor_type != monitor_type::SERVER {
            return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
        }
        let clean_response = strip_agent_credentials(response);
        if let Some(reason) = monitor.pause_reason {
            self.record_not_evaluated(
                monitor.project_id,
                monitor_id,
                &monitor.identity.monitor_type,
                monitor.keep_response_content,
                &clean_response,
                reason,
                now,
            )
            .await;
        }
        let monitor = monitor.unless_paused()?;
        let evaluation = Evaluation {
            monitor_id: monitor_id.to_string(),
            project_id: monitor.project_id.to_string(),
            ..Evaluation::default()
        };
        if self.is_project_blocked(monitor.project_id).await? {
            return Ok(evaluation);
        }
        let only_check =
            clean_response.get("onlyCheckRequestReceivedAt") == Some(&Value::Bool(true));
        if !only_check {
            self.stamp_first_measured(&monitor, monitor_id, now).await;
            if let Some(hb) = &self.heartbeat_state {
                hb.record_server_report(monitor_id, now).await;
                if hb
                    .is_write_due(monitor_id, HeartbeatWrite::ServerReport, None)
                    .await
                {
                    persist_server_monitor_response_with_options(
                        &self.pool,
                        monitor_id,
                        &clean_response,
                        monitor.keep_response_content,
                        now,
                    )
                    .await?;
                    hb.mark_written(
                        monitor_id,
                        HeartbeatWrite::ServerReport,
                        None,
                        SERVER_REPORT_WRITE_EVERY_SECONDS,
                    )
                    .await;
                }
            } else {
                persist_server_monitor_response_with_options(
                    &self.pool,
                    monitor_id,
                    &clean_response,
                    monitor.keep_response_content,
                    now,
                )
                .await?;
            }
            let first_step_id =
                find_step_to_judge(&monitor.steps, None).and_then(|s| stored_id(s.get("id")));
            self.persist_monitor_metrics(
                &monitor,
                monitor_id,
                None,
                None,
                first_step_id.as_deref(),
                &clean_response,
                now,
            )
            .await;
        }
        self.judge_check(
            &monitor,
            monitor_id,
            &clean_response,
            None,
            now,
            evaluation,
            guard,
        )
        .await
    }

    async fn evaluate_incoming_email_held(
        &self,
        monitor_id: Uuid,
        request: &Value,
        presented_key: Option<PresentedKey<'_>>,
        now: DateTime<Utc>,
        guard: &EvaluationLockGuard,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor = self
            .checked_monitor(monitor_id, presented_key.map(|key| key.column))
            .await?;
        if let Some(key) = presented_key {
            if !key.secrets.holds(key.key, monitor.stored_key.as_deref()) {
                return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
            }
        }
        if monitor.identity.monitor_type != monitor_type::INCOMING_EMAIL {
            return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
        }
        if let Some(reason) = monitor.pause_reason {
            self.record_not_evaluated(
                monitor.project_id,
                monitor_id,
                &monitor.identity.monitor_type,
                monitor.keep_response_content,
                request,
                reason,
                now,
            )
            .await;
        }
        let monitor = monitor.unless_paused()?;
        let evaluation = Evaluation {
            monitor_id: monitor_id.to_string(),
            project_id: monitor.project_id.to_string(),
            ..Evaluation::default()
        };
        if self.is_project_blocked(monitor.project_id).await? {
            return Ok(evaluation);
        }
        let only_check =
            request.get("onlyCheckForIncomingEmailReceivedAt") == Some(&Value::Bool(true));
        if !only_check {
            self.stamp_first_measured(&monitor, monitor_id, now).await;
            persist_incoming_email_request(
                &self.pool,
                monitor_id,
                request,
                monitor.keep_response_content,
                now,
            )
            .await?;
        }
        let result = self
            .judge_check(&monitor, monitor_id, request, None, now, evaluation, guard)
            .await?;
        self.mark_heartbeat_evaluated(&monitor, monitor_id, request, &result)
            .await;
        Ok(result)
    }

    async fn evaluate_network_device_held(
        &self,
        monitor_id: Uuid,
        response: &Value,
        now: DateTime<Utc>,
        guard: &EvaluationLockGuard,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor = self.checked_monitor(monitor_id, None).await?;
        if monitor.identity.monitor_type != monitor_type::NETWORK_DEVICE {
            return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
        }
        let monitor = monitor.unless_paused()?;
        let evaluation = Evaluation {
            monitor_id: monitor_id.to_string(),
            project_id: monitor.project_id.to_string(),
            ..Evaluation::default()
        };
        if self.is_project_blocked(monitor.project_id).await? {
            return Ok(evaluation);
        }
        self.stamp_first_measured(&monitor, monitor_id, now).await;
        let is_event = response
            .get("snmpTrapResponse")
            .is_some_and(|v| !v.is_null());
        let reported_step_id = stored_id(response.get("monitorStepId"));
        if !is_event {
            let probe_id = id_in(response, "probeId");
            if let Some(probe_id) = probe_id {
                let step_key = reported_step_id
                    .clone()
                    .unwrap_or_else(|| "default".to_string());
                let _ = persist_probe_last_monitoring_log(
                    &self.pool,
                    monitor_id,
                    probe_id,
                    &step_key,
                    response,
                    monitor.keep_response_content,
                    now,
                )
                .await;
            }
            let effective_step_id = reported_step_id.clone().or_else(|| {
                find_step_to_judge(&monitor.steps, None).and_then(|s| stored_id(s.get("id")))
            });
            self.persist_monitor_metrics(
                &monitor,
                monitor_id,
                probe_id,
                None,
                effective_step_id.as_deref(),
                response,
                now,
            )
            .await;
        }
        self.judge_check(
            &monitor,
            monitor_id,
            response,
            reported_step_id.as_deref(),
            now,
            evaluation,
            guard,
        )
        .await
    }

    async fn evaluate_typed_held(
        &self,
        monitor_id: Uuid,
        expected_type: Option<&str>,
        step_id: Option<&str>,
        response: &Value,
        now: DateTime<Utc>,
        guard: &EvaluationLockGuard,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor = self.checked_monitor(monitor_id, None).await?;
        if let Some(expected) = expected_type {
            if monitor.identity.monitor_type != expected {
                return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
            }
        }
        let monitor = monitor.unless_paused()?;
        let evaluation = Evaluation {
            monitor_id: monitor_id.to_string(),
            project_id: monitor.project_id.to_string(),
            ..Evaluation::default()
        };
        if self.is_project_blocked(monitor.project_id).await? {
            return Ok(evaluation);
        }
        self.stamp_first_measured(&monitor, monitor_id, now).await;
        if monitor.identity.monitor_type == monitor_type::PROBE_STATUS {
            let effective_step_id = step_id.map(ToString::to_string).or_else(|| {
                find_step_to_judge(&monitor.steps, step_id).and_then(|s| stored_id(s.get("id")))
            });
            self.persist_monitor_metrics(
                &monitor,
                monitor_id,
                None,
                None,
                effective_step_id.as_deref(),
                response,
                now,
            )
            .await;
        }
        self.judge_check(
            &monitor, monitor_id, response, step_id, now, evaluation, guard,
        )
        .await
    }

    async fn evaluate_telemetry_held(
        &self,
        monitor_id: Uuid,
        step_id: Option<&str>,
        response: &Value,
        now: DateTime<Utc>,
        guard: &EvaluationLockGuard,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor = self.checked_monitor(monitor_id, None).await?;
        if !is_telemetry_monitor_type(&monitor.identity.monitor_type) {
            return Err(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND));
        }
        let monitor = monitor.unless_paused()?;
        let evaluation = Evaluation {
            monitor_id: monitor_id.to_string(),
            project_id: monitor.project_id.to_string(),
            ..Evaluation::default()
        };
        if self.is_project_blocked(monitor.project_id).await? {
            return Ok(evaluation);
        }
        self.stamp_first_measured(&monitor, monitor_id, now).await;
        self.judge_check(
            &monitor, monitor_id, response, step_id, now, evaluation, guard,
        )
        .await
    }

    /// Best-effort persistence of `oneuptime.monitor.*` / `custom.monitor.*` metrics
    /// to ClickHouse `MetricItemV3` BEFORE evaluating criteria (`#14430` Finding 1).
    #[allow(clippy::too_many_arguments)]
    async fn persist_monitor_metrics(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
        probe_id: Option<Uuid>,
        probe_name: Option<&str>,
        step_id: Option<&str>,
        response: &Value,
        now: DateTime<Utc>,
    ) {
        let Some(reader) = &self.series_reader else {
            return;
        };
        let retention_days = MonitorMetricRetention::shared()
            .retention_days(&self.pool, now)
            .await;
        let points = extract_monitor_metric_points(
            &monitor.identity.monitor_type,
            monitor.project_id,
            monitor_id,
            monitor.identity.name.as_deref(),
            probe_id,
            probe_name,
            step_id,
            response,
            now,
            retention_days,
        );
        if points.is_empty() {
            return;
        }
        if let Err(err) = reader.write_monitor_metrics(&points).await {
            tracing::warn!(
                monitor_id = %monitor_id,
                point_count = points.len(),
                error = %err,
                "failed to persist monitor metrics to ClickHouse"
            );
        }
    }

    /// Writes down a request as the monitor's latest
    /// (`persistLatestMonitorPayload`): when it was checked, the copy the
    /// monitor's readers see ([`readers_copy_for`], honoring `keep_response_content`)
    /// and the request as it arrived, which the heartbeat sweep judges again.
    async fn keep_latest_request(
        &self,
        monitor_id: Uuid,
        request: &Value,
        keep_response_content: bool,
        now: DateTime<Utc>,
    ) -> Result<(), EvaluationError> {
        let as_received = to_storable_json(request);
        let stored_readers_copy = readers_copy_for(&as_received, keep_response_content);
        sqlx::query(
            r#"UPDATE "Monitor" SET "incomingRequestMonitorHeartbeatCheckedAt" = $2,
                      "incomingMonitorRequest" = $3, "incomingMonitorRequestAsReceived" = $4,
                      "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $1"#,
        )
        .bind(monitor_id)
        .bind(now)
        .bind(stored_readers_copy)
        .bind(&as_received)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Attaches the completed [`MonitorEvaluationSummary`] onto
    /// `"Monitor"."incomingMonitorRequest"` so Dashboard's monitor summary card
    /// displays criteria & event results alongside the latest request (#14211).
    async fn attach_incoming_evaluation_summary(
        &self,
        monitor_id: Uuid,
        summary: &MonitorEvaluationSummary,
    ) {
        let summary_json = to_storable_json(&redact_json(&summary.to_json_value()));
        let res = sqlx::query(
            r#"UPDATE "Monitor"
               SET "incomingMonitorRequest" = jsonb_set(
                       "incomingMonitorRequest",
                       '{evaluationSummary}',
                       $2::jsonb,
                       true
                   )
               WHERE "_id" = $1
                 AND "incomingMonitorRequest" IS NOT NULL"#,
        )
        .bind(monitor_id)
        .bind(summary_json)
        .execute(&self.pool)
        .await;
        if let Err(err) = res {
            tracing::warn!(
                monitor_id = %monitor_id,
                error = %err,
                "failed to attach evaluationSummary to Monitor.incomingMonitorRequest"
            );
        }
    }

    async fn read_current_status(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
    ) -> Result<Option<String>, EvaluationError> {
        Ok(
            match self.status.current_status(&monitor_id.to_string()).await? {
                Some(current) => Some(current),
                None => monitor.current_status.map(|status| status.to_string()),
            },
        )
    }

    /// Judges a check against its step's criteria and acts on what was met.
    /// A monitor without steps changes nothing.
    #[allow(clippy::too_many_arguments)]
    async fn judge_check(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
        response: &Value,
        step_id: Option<&str>,
        now: DateTime<Utc>,
        evaluation: Evaluation,
        guard: &EvaluationLockGuard,
    ) -> Result<Evaluation, EvaluationError> {
        self.judge_check_with_options(
            monitor, monitor_id, response, step_id, now, evaluation, guard, None, true,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn judge_check_with_options(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
        response: &Value,
        step_id: Option<&str>,
        now: DateTime<Utc>,
        evaluation: Evaluation,
        guard: &EvaluationLockGuard,
        skipped: Option<&SkippedIncomingRequestsNote>,
        attach_incoming_summary: bool,
    ) -> Result<Evaluation, EvaluationError> {
        let Some(step) = find_step_to_judge(&monitor.steps, step_id) else {
            return Ok(evaluation);
        };
        let started = Instant::now();
        let configured_dest = configured_destination_of_step(step);
        let criteria_in_effect = self
            .load_criteria_in_effect_if_needed(monitor, monitor_id, step)
            .await;
        let probe_id = id_in(response, "probeId");
        let async_ctx = AsyncJudgeContext {
            monitor: JudgedMonitor {
                monitor_type: &monitor.identity.monitor_type,
                now,
            },
            project_id: monitor.project_id,
            monitor_id,
            probe_id,
            monitoring_interval: monitor.monitoring_interval.as_deref(),
            monitor_steps: &monitor.steps,
            keep_response_content: monitor.keep_response_content,
            series_reader: self.series_reader.as_deref(),
            criteria_in_effect: criteria_in_effect.as_ref(),
            receiving_coverage: self.receiving_coverage.as_ref(),
        };
        let (verdict, mut summary) = judge_step_async(&async_ctx, step, response).await?;
        if let Some(note) = skipped {
            let mut skipped_events =
                MonitorEvaluationSummary::describe_skipped_incoming_requests(note, now);
            skipped_events.append(&mut summary.events);
            summary.events = skipped_events;
        }
        let probe_name = match probe_id {
            Some(pid) => self.lookup_probe_name(pid).await,
            None => None,
        };
        self.apply_verdict(
            monitor,
            monitor_id,
            step,
            probe_name,
            response,
            verdict,
            false,
            None,
            now,
            evaluation,
            guard,
            summary,
            configured_dest,
            started,
            attach_incoming_summary,
        )
        .await
    }

    /// Records what a heartbeat monitor evaluation judged in [`MonitorHeartbeatState`] so
    /// subsequent sweeps skip it while unchanged and within its shortest heartbeat window.
    async fn mark_heartbeat_evaluated(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
        request: &Value,
        evaluation: &Evaluation,
    ) {
        let Some(hb) = &self.heartbeat_state else {
            return;
        };
        let (kind, received_at) = if monitor.identity.monitor_type == INCOMING_REQUEST {
            (
                HeartbeatKind::IncomingRequest,
                parse_payload_timestamp(request.get("incomingRequestReceivedAt")),
            )
        } else if monitor.identity.monitor_type == monitor_type::INCOMING_EMAIL {
            (
                HeartbeatKind::IncomingEmail,
                parse_payload_timestamp(request.get("emailReceivedAt")),
            )
        } else {
            return;
        };
        let status_owned = evaluation
            .status_changed_to
            .clone()
            .or_else(|| monitor.current_status.map(|s| s.to_string()));
        hb.mark_evaluated(&HeartbeatEvaluation {
            kind,
            monitor_id,
            received_at,
            monitor_steps: &monitor.steps,
            monitor_status_id: status_owned.as_deref(),
        })
        .await;
    }

    async fn lookup_probe_name(&self, probe_id: Uuid) -> Option<String> {
        sqlx::query_scalar::<_, Option<String>>(
            r#"SELECT "name" FROM "Probe" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(probe_id)
        .fetch_optional(&self.pool)
        .await
        .ok()
        .flatten()
        .flatten()
        .filter(|s| !s.trim().is_empty())
    }

    async fn load_criteria_in_effect_if_needed(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
        step: &Map<String, Value>,
    ) -> Option<CriteriaInEffect> {
        if !step_needs_criteria_in_effect(step) {
            return None;
        }
        let current = self
            .read_current_status(monitor, monitor_id)
            .await
            .ok()
            .flatten();
        match CriteriaInEffect::load_for_monitor(
            &self.pool,
            monitor.project_id,
            monitor_id,
            current,
        )
        .await
        {
            Ok(cie) => Some(cie),
            Err(err) => {
                tracing::debug!(
                    monitor_id = %monitor_id,
                    error = %err,
                    "could not load CriteriaInEffect for recovery evaluation"
                );
                None
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn apply_verdict(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
        step: &Map<String, Value>,
        probe_name: Option<String>,
        response: &Value,
        verdict: StepVerdict,
        hold_status: bool,
        agreement: Option<&ProbeAgreementResult>,
        now: DateTime<Utc>,
        mut evaluation: Evaluation,
        guard: &EvaluationLockGuard,
        mut summary: MonitorEvaluationSummary,
        configured_destination: Option<String>,
        started: Instant,
        attach_incoming_summary: bool,
    ) -> Result<Evaluation, EvaluationError> {
        ensure_lock_held(guard)?;
        let current = self.read_current_status(monitor, monitor_id).await?;
        let previous_status = current.clone();
        let criteria_list = criteria_of_steps(&monitor.steps);
        let criteria_map: HashMap<String, &Map<String, Value>> = criteria_list
            .iter()
            .copied()
            .map(|criteria| (stored_id(criteria.get("id")).unwrap_or_default(), criteria))
            .collect();
        let is_event = monitor.identity.monitor_type == monitor_type::NETWORK_DEVICE
            && response
                .get("snmpTrapResponse")
                .is_some_and(|v| !v.is_null());
        let (step_number, step_count) = step_position(&monitor.steps, step);
        let mut templates = AutoResolveTemplates::of_steps(&monitor.steps);
        if verdict.per_series_mode
            || is_event
            || (monitor.identity.monitor_type == INCOMING_REQUEST
                && groups_incidents(&monitor.steps))
            || monitor.identity.monitor_type == monitor_type::INCOMING_EMAIL
        {
            templates.lifecycles = Default::default();
        }
        let judged = Judged {
            monitor,
            monitor_id,
            check: response,
            now,
            criteria: criteria_map,
            criteria_list,
            templates,
            current,
            default_status: stored_id(monitor.steps.pointer("/value/defaultMonitorStatusId")),
            hold_status,
            is_event,
            configured_destination: configured_destination.clone(),
            step,
            step_number,
            step_count,
            probe_name,
            resources: MonitorRecordResources::for_evaluation(Some(&monitor.steps)),
        };
        let mut record_fingerprints: HashMap<Uuid, String> = HashMap::new();

        if verdict.per_series_mode {
            self.apply_per_series_verdict(
                &judged,
                &verdict,
                &summary,
                &mut evaluation,
                &mut record_fingerprints,
                guard,
            )
            .await?;
        } else {
            let first_met = verdict
                .first_met
                .as_ref()
                .filter(|met| !met.criteria_id.is_empty());

            // For grouped Incoming Request monitors, resolve any explicitly recovered
            // grouping keys first before opening new records or changing status.
            let is_grouped_incoming = monitor.identity.monitor_type == INCOMING_REQUEST
                && groups_incidents(&monitor.steps);
            if is_grouped_incoming {
                let recoveries = collect_recoveries(
                    response,
                    &judged.criteria_list,
                    first_met.map(|m| m.criteria_id.as_str()),
                );
                if !recoveries.fingerprints.is_empty()
                    || !recoveries.whole_monitor_criteria_ids.is_empty()
                {
                    ensure_lock_held(guard)?;
                    let recovery_cause = first_met
                        .map(|m| m.root_cause.as_str())
                        .unwrap_or("Incoming request reported recovery.");
                    let state_log = build_state_change_log(&judged);
                    let inc_rec = self
                        .records
                        .resolve_grouped_recoveries_with_log(
                            RecordKind::Incident,
                            Resolving {
                                monitor_id: judged.monitor_id,
                                project_id: judged.monitor.project_id,
                                templates: &judged.templates,
                                criteria_id: first_met.map(|m| m.criteria_id.as_str()),
                                root_cause: recovery_cause,
                                series_resolved_explicitly: true,
                            },
                            &recoveries,
                            Some(&state_log),
                        )
                        .await?;
                    let alert_rec = self
                        .records
                        .resolve_grouped_recoveries_with_log(
                            RecordKind::Alert,
                            Resolving {
                                monitor_id: judged.monitor_id,
                                project_id: judged.monitor.project_id,
                                templates: &judged.templates,
                                criteria_id: first_met.map(|m| m.criteria_id.as_str()),
                                root_cause: recovery_cause,
                                series_resolved_explicitly: true,
                            },
                            &recoveries,
                            Some(&state_log),
                        )
                        .await?;
                    evaluation.incidents_resolved.extend(inc_rec.resolved);
                    evaluation.alerts_resolved.extend(alert_rec.resolved);
                }
            }

            // Node acts on a met criteria with its root cause
            // (`criteriaMetId && rootCause`); the root cause of one is never
            // empty (`render_root_cause`).
            match first_met {
                Some(met) => {
                    evaluation.criteria_met_id = Some(met.criteria_id.clone());
                    evaluation.root_cause = Some(met.root_cause.clone());
                    let status_met = verdict
                        .status_met
                        .as_ref()
                        .filter(|status| !status.criteria_id.is_empty());
                    self.criteria_met(&judged, met, status_met, &summary, &mut evaluation, guard)
                        .await?;
                }
                None => {
                    self.no_criteria_met(&judged, &mut evaluation, guard)
                        .await?
                }
            }
        }

        populate_summary_events_with_series(
            &mut summary,
            &evaluation,
            agreement,
            false,
            &record_fingerprints,
            now,
            started,
        );
        if monitor.identity.monitor_type == INCOMING_REQUEST && attach_incoming_summary {
            self.attach_incoming_evaluation_summary(monitor_id, &summary)
                .await;
        }
        self.write_monitor_log(
            monitor,
            monitor_id,
            response,
            now,
            previous_status.as_deref(),
            &evaluation,
            agreement,
            false,
            Some(summary),
            configured_destination,
        )
        .await;

        Ok(evaluation)
    }

    /// Per-series evaluation application (`#14430` Server `*` wildcard disks,
    /// `#14431` Metric/Infra `seriesBreakdown` and Logs/Traces `groupBreakdown`/`resolvedGroups`):
    /// priority-claims each `seriesFingerprint` across criteria so higher-priority
    /// criteria suppress lower-priority ones for the same series, resolves only
    /// recovered/explicitly-resolved series while keeping breaching peer series open,
    /// opens independent incidents/alerts with `seriesFingerprint` + `seriesLabels`,
    /// and preserves monitor status while any per-series record remains open.
    async fn apply_per_series_verdict(
        &self,
        judged: &Judged<'_>,
        verdict: &StepVerdict,
        summary: &MonitorEvaluationSummary,
        evaluation: &mut Evaluation,
        record_fingerprints: &mut HashMap<Uuid, String>,
        guard: &EvaluationLockGuard,
    ) -> Result<(), EvaluationError> {
        let mut claimed_fingerprints: HashSet<String> = HashSet::new();
        let mut winning_matches: Vec<&PerSeriesMatch> = Vec::new();
        let mut breaching_by_criteria_id: HashMap<String, HashSet<String>> = HashMap::new();

        for m in &verdict.series_matches {
            if claimed_fingerprints.insert(m.fingerprint.clone()) {
                winning_matches.push(m);
                if !m.criteria_id.is_empty() {
                    breaching_by_criteria_id
                        .entry(m.criteria_id.clone())
                        .or_default()
                        .insert(m.fingerprint.clone());
                }
            }
        }

        if let Some(first_met) = verdict
            .first_met
            .as_ref()
            .filter(|m| !m.criteria_id.is_empty())
        {
            evaluation.criteria_met_id = Some(first_met.criteria_id.clone());
            evaluation.root_cause = Some(first_met.root_cause.clone());
        }

        let preserve_on_silence = judged.is_event
            || is_silent_infrastructure_window(&judged.monitor.identity.monitor_type, judged.check)
            || is_unmeasured_network_device_check(
                &judged.monitor.identity.monitor_type,
                judged.check,
            );

        if winning_matches.is_empty()
            && verdict.explicit_resolved_fingerprints.is_none()
            && preserve_on_silence
        {
            return Ok(());
        }

        let evaluated_set: HashSet<String> = verdict
            .evaluated_criteria_ids
            .iter()
            .filter(|id| !id.is_empty())
            .cloned()
            .collect();
        let explicit_resolved_set: Option<HashSet<String>> = verdict
            .explicit_resolved_fingerprints
            .as_ref()
            .map(|fps| fps.iter().cloned().collect());

        let resolve_root_cause = if explicit_resolved_set.is_some() {
            "Matching resolution event received for this series."
        } else if winning_matches.is_empty() {
            no_criteria_root_causes::BACK_TO_DEFAULT
        } else {
            "Series condition is no longer met."
        };

        ensure_lock_held(guard)?;
        let (incidents, alerts) = if judged.is_event {
            let inc = self
                .records
                .load_open_without_resolving(
                    RecordKind::Incident,
                    judged.monitor.project_id,
                    judged.monitor_id,
                )
                .await?;
            let al = self
                .records
                .load_open_without_resolving(
                    RecordKind::Alert,
                    judged.monitor.project_id,
                    judged.monitor_id,
                )
                .await?;
            (inc, al)
        } else {
            let state_log = build_state_change_log(judged);
            let inc = self
                .records
                .resolve_open_per_series_with_log(
                    RecordKind::Incident,
                    Resolving {
                        monitor_id: judged.monitor_id,
                        project_id: judged.monitor.project_id,
                        templates: &judged.templates,
                        criteria_id: None,
                        root_cause: resolve_root_cause,
                        series_resolved_explicitly: explicit_resolved_set.is_some(),
                    },
                    &evaluated_set,
                    &breaching_by_criteria_id,
                    explicit_resolved_set.as_ref(),
                    Some(&state_log),
                )
                .await?;
            let al = self
                .records
                .resolve_open_per_series_with_log(
                    RecordKind::Alert,
                    Resolving {
                        monitor_id: judged.monitor_id,
                        project_id: judged.monitor.project_id,
                        templates: &judged.templates,
                        criteria_id: None,
                        root_cause: resolve_root_cause,
                        series_resolved_explicitly: explicit_resolved_set.is_some(),
                    },
                    &evaluated_set,
                    &breaching_by_criteria_id,
                    explicit_resolved_set.as_ref(),
                    Some(&state_log),
                )
                .await?;
            (inc, al)
        };
        evaluation.incidents_resolved.extend(incidents.resolved);
        evaluation.alerts_resolved.extend(alerts.resolved);

        let any_opens = winning_matches.iter().any(|m| {
            let criteria = judged
                .criteria
                .get(m.criteria_id.as_str())
                .copied()
                .unwrap_or(&m.criteria);
            truthy(criteria.get("createIncidents")) || truthy(criteria.get("createAlerts"))
        });
        let suppression = if any_opens {
            self.records
                .dependency_suppression(judged.monitor_id)
                .await?
        } else {
            DependencySuppression::default()
        };

        ensure_lock_held(guard)?;
        // Resolve every breaching series that will open an incident or alert together in one
        // batched read per resource kind, shared by both incidents and alerts of this evaluation
        // (Node's `SeriesResourcesOfEvaluation.resolve`, #10315, #15517).
        if any_opens && !suppression.is_suppressed() {
            let to_resolve: Vec<&Map<String, Value>> = winning_matches
                .iter()
                .filter(|m| !m.labels.is_empty())
                .filter(|m| {
                    let criteria = judged
                        .criteria
                        .get(m.criteria_id.as_str())
                        .copied()
                        .unwrap_or(&m.criteria);
                    let fp_opt = (m.fingerprint != WHOLE_MONITOR_FINGERPRINT)
                        .then_some(m.fingerprint.as_str());
                    self.records.would_open_for_criteria(
                        RecordKind::Incident,
                        criteria,
                        &incidents.open,
                        &suppression,
                        fp_opt,
                    ) || self.records.would_open_for_criteria(
                        RecordKind::Alert,
                        criteria,
                        &alerts.open,
                        &suppression,
                        fp_opt,
                    )
                })
                .map(|m| &m.labels)
                .collect();
            if !to_resolve.is_empty() {
                judged
                    .resources
                    .resolve_series(
                        &self.pool,
                        judged.monitor.project_id,
                        &judged.monitor.identity.monitor_type,
                        &to_resolve,
                    )
                    .await;
            }
        }
        for m in &winning_matches {
            let criteria = judged
                .criteria
                .get(m.criteria_id.as_str())
                .copied()
                .unwrap_or(&m.criteria);
            let opening = Opening {
                monitor: &judged.monitor.identity,
                monitor_id: judged.monitor_id,
                project_id: judged.monitor.project_id,
                criteria,
                root_cause: &m.root_cause,
                check: judged.check,
                resources: &judged.resources,
            };
            let fp_opt =
                (m.fingerprint != WHOLE_MONITOR_FINGERPRINT).then_some(m.fingerprint.as_str());
            let labels_opt = (!m.labels.is_empty()).then_some(&m.labels);
            let evidence = build_record_evidence(judged, criteria, summary, None);
            let opened_inc = self
                .records
                .open_for_criteria_with_evidence(
                    RecordKind::Incident,
                    opening,
                    &incidents.open,
                    &suppression,
                    fp_opt,
                    labels_opt,
                    m.context.as_ref(),
                    Some(&evidence),
                )
                .await;
            let opened_alerts = self
                .records
                .open_for_criteria_with_evidence(
                    RecordKind::Alert,
                    opening,
                    &alerts.open,
                    &suppression,
                    fp_opt,
                    labels_opt,
                    m.context.as_ref(),
                    Some(&evidence),
                )
                .await;
            if let Some(fp) = fp_opt {
                for id in &opened_inc {
                    record_fingerprints.insert(*id, fp.to_string());
                }
                for id in &opened_alerts {
                    record_fingerprints.insert(*id, fp.to_string());
                }
            }
            evaluation.incidents_opened.extend(opened_inc);
            evaluation.alerts_opened.extend(opened_alerts);
        }

        if !judged.hold_status {
            ensure_lock_held(guard)?;
            let status_met = verdict
                .status_met
                .as_ref()
                .filter(|s| !s.criteria_id.is_empty());
            let status_criteria = status_met.and_then(|status| {
                judged
                    .criteria
                    .get(status.criteria_id.as_str())
                    .map(|criteria| (status, *criteria))
            });
            if let Some((status, status_criteria)) = status_criteria {
                let root_cause = Some(status.root_cause.as_str())
                    .filter(|cause| !cause.is_empty())
                    .or(evaluation.root_cause.as_deref())
                    .unwrap_or("Per-series criteria met.");
                evaluation.status_changed_to = self
                    .apply_status(judged, status_criteria, root_cause)
                    .await?;
            } else if !preserve_on_silence
                && incidents.open.is_empty()
                && alerts.open.is_empty()
                && evaluation.incidents_opened.is_empty()
                && evaluation.alerts_opened.is_empty()
            {
                if let Some(default) = judged
                    .default_status
                    .as_deref()
                    .filter(|default| !same_id(judged.current.as_deref(), default))
                {
                    let cause = if winning_matches.is_empty() {
                        default_status_root_causes::NO_CRITERIA_MET
                    } else {
                        default_status_root_causes::NO_STATUS_CRITERIA_MET
                    };
                    evaluation.status_changed_to =
                        self.move_to_default(judged, default, cause).await?;
                }
            }
        }

        Ok(())
    }

    /// Node's path for a check that met a criteria: the status it sets (or
    /// the default one), then the records it resolves, then those it opens.
    async fn criteria_met(
        &self,
        judged: &Judged<'_>,
        met: &MetCriteria,
        status_met: Option<&MetCriteria>,
        summary: &MonitorEvaluationSummary,
        evaluation: &mut Evaluation,
        guard: &EvaluationLockGuard,
    ) -> Result<(), EvaluationError> {
        let criteria = judged
            .criteria
            .get(met.criteria_id.as_str())
            .copied()
            .unwrap_or(&met.criteria);

        let is_grouped_criteria = judged.monitor.identity.monitor_type == INCOMING_REQUEST
            && is_grouping_configured(criteria);
        let grouping_decision = if is_grouped_criteria {
            let matched_on_silence = criteria_has_silence_filter(criteria);
            Some(decide_for_matched_criteria(
                judged.check,
                criteria,
                matched_on_silence,
            ))
        } else {
            None
        };

        let opens = !matches!(grouping_decision, Some(GroupingDecision::NoNew))
            && (truthy(criteria.get("createIncidents")) || truthy(criteria.get("createAlerts")));

        let suppression = if opens {
            self.records
                .dependency_suppression(judged.monitor_id)
                .await?
        } else {
            DependencySuppression::default()
        };

        ensure_lock_held(guard)?;
        let (incidents, alerts) = if judged.is_event {
            let inc = self
                .records
                .load_open_without_resolving(
                    RecordKind::Incident,
                    judged.monitor.project_id,
                    judged.monitor_id,
                )
                .await?;
            let al = self
                .records
                .load_open_without_resolving(
                    RecordKind::Alert,
                    judged.monitor.project_id,
                    judged.monitor_id,
                )
                .await?;
            (inc, al)
        } else {
            let inc = self
                .resolve(
                    judged,
                    RecordKind::Incident,
                    Some(&met.criteria_id),
                    &met.root_cause,
                )
                .await?;
            let al = self
                .resolve(
                    judged,
                    RecordKind::Alert,
                    Some(&met.criteria_id),
                    &met.root_cause,
                )
                .await?;
            (inc, al)
        };
        evaluation.incidents_resolved.extend(incidents.resolved);
        evaluation.alerts_resolved.extend(alerts.resolved);

        // When a grouped Incoming Request reported only recoveries (`NoNew`), do not
        // drive the monitor into an error status: revert to default once all grouped
        // records are resolved, otherwise keep the current status while peer keys remain open.
        if matches!(grouping_decision, Some(GroupingDecision::NoNew)) {
            if !judged.hold_status && incidents.open.is_empty() && alerts.open.is_empty() {
                if let Some(default) = judged
                    .default_status
                    .as_deref()
                    .filter(|default| !same_id(judged.current.as_deref(), default))
                {
                    ensure_lock_held(guard)?;
                    evaluation.status_changed_to = self
                        .move_to_default(
                            judged,
                            default,
                            "All grouped incidents resolved. Change to default status.",
                        )
                        .await?;
                }
            }
            return Ok(());
        }

        // setStatusOfCheck.
        let preserve_status_on_alert_only = judged.is_event
            || is_silent_infrastructure_window(&judged.monitor.identity.monitor_type, judged.check)
            || is_unmeasured_network_device_check(
                &judged.monitor.identity.monitor_type,
                judged.check,
            );
        if !judged.hold_status {
            ensure_lock_held(guard)?;
            let status_criteria = status_met.and_then(|status| {
                judged
                    .criteria
                    .get(status.criteria_id.as_str())
                    .map(|criteria| (status, *criteria))
            });
            if let Some((status, status_criteria)) = status_criteria {
                // `statusRootCause || rootCause`.
                let root_cause = Some(&status.root_cause)
                    .filter(|cause| !cause.is_empty())
                    .unwrap_or(&met.root_cause);
                evaluation.status_changed_to = self
                    .apply_status(judged, status_criteria, root_cause)
                    .await?;
            } else if !preserve_status_on_alert_only {
                if let Some(default) = judged
                    .default_status
                    .as_deref()
                    .filter(|default| !same_id(judged.current.as_deref(), default))
                {
                    evaluation.status_changed_to = self
                        .move_to_default(
                            judged,
                            default,
                            default_status_root_causes::NO_STATUS_CRITERIA_MET,
                        )
                        .await?;
                }
            }
        }

        ensure_lock_held(guard)?;
        let mut evidence = build_record_evidence(judged, criteria, summary, None);
        if !judged.is_event
            && judged.monitor.identity.monitor_type != monitor_type::INCOMING_EMAIL
            && !groups_incidents(&judged.monitor.steps)
        {
            evidence.incident_lifecycles = Some(&judged.templates.lifecycles);
        }
        let is_open_for_every_email = judged.monitor.identity.monitor_type
            == monitor_type::INCOMING_EMAIL
            && judged.check.get("onlyCheckForIncomingEmailReceivedAt") != Some(&Value::Bool(true))
            && truthy(criteria.get("openForEveryEmail"));

        if is_open_for_every_email {
            self.open_for_every_email(
                judged,
                criteria,
                &met.root_cause,
                &suppression,
                &evidence,
                evaluation,
            )
            .await?;
            return Ok(());
        }

        match grouping_decision {
            Some(GroupingDecision::PerKeys(matches)) => {
                if opens && !suppression.is_suppressed() {
                    let to_resolve: Vec<&Map<String, Value>> = matches
                        .iter()
                        .filter(|per_key| !per_key.labels.is_empty())
                        .filter(|per_key| {
                            self.records.would_open_for_criteria(
                                RecordKind::Incident,
                                criteria,
                                &incidents.open,
                                &suppression,
                                Some(&per_key.fingerprint),
                            ) || self.records.would_open_for_criteria(
                                RecordKind::Alert,
                                criteria,
                                &alerts.open,
                                &suppression,
                                Some(&per_key.fingerprint),
                            )
                        })
                        .map(|per_key| &per_key.labels)
                        .collect();
                    if !to_resolve.is_empty() {
                        judged
                            .resources
                            .resolve_series(
                                &self.pool,
                                judged.monitor.project_id,
                                &judged.monitor.identity.monitor_type,
                                &to_resolve,
                            )
                            .await;
                    }
                }
                for per_key in matches {
                    let combined_cause = format!("{} {}", met.root_cause, per_key.root_cause);
                    let opening = Opening {
                        monitor: &judged.monitor.identity,
                        monitor_id: judged.monitor_id,
                        project_id: judged.monitor.project_id,
                        criteria,
                        root_cause: &combined_cause,
                        check: judged.check,
                        resources: &judged.resources,
                    };
                    let opened_inc = self
                        .records
                        .open_for_criteria_with_evidence(
                            RecordKind::Incident,
                            opening,
                            &incidents.open,
                            &suppression,
                            Some(&per_key.fingerprint),
                            Some(&per_key.labels),
                            None,
                            Some(&evidence),
                        )
                        .await;
                    let opened_alerts = self
                        .records
                        .open_for_criteria_with_evidence(
                            RecordKind::Alert,
                            opening,
                            &alerts.open,
                            &suppression,
                            Some(&per_key.fingerprint),
                            Some(&per_key.labels),
                            None,
                            Some(&evidence),
                        )
                        .await;
                    evaluation.incidents_opened.extend(opened_inc);
                    evaluation.alerts_opened.extend(opened_alerts);
                }
            }
            Some(GroupingDecision::WholeMonitor { root_cause_note }) => {
                let combined_cause = match root_cause_note {
                    Some(note) => format!("{} {note}", met.root_cause),
                    None => met.root_cause.clone(),
                };
                let opening = Opening {
                    monitor: &judged.monitor.identity,
                    monitor_id: judged.monitor_id,
                    project_id: judged.monitor.project_id,
                    criteria,
                    root_cause: &combined_cause,
                    check: judged.check,
                    resources: &judged.resources,
                };
                evaluation.incidents_opened = self
                    .records
                    .open_for_criteria_with_evidence(
                        RecordKind::Incident,
                        opening,
                        &incidents.open,
                        &suppression,
                        None,
                        None,
                        None,
                        Some(&evidence),
                    )
                    .await;
                evaluation.alerts_opened = self
                    .records
                    .open_for_criteria_with_evidence(
                        RecordKind::Alert,
                        opening,
                        &alerts.open,
                        &suppression,
                        None,
                        None,
                        None,
                        Some(&evidence),
                    )
                    .await;
            }
            Some(GroupingDecision::NoNew) => {}
            None => {
                let opening = Opening {
                    monitor: &judged.monitor.identity,
                    monitor_id: judged.monitor_id,
                    project_id: judged.monitor.project_id,
                    criteria,
                    root_cause: &met.root_cause,
                    check: judged.check,
                    resources: &judged.resources,
                };
                evaluation.incidents_opened = self
                    .records
                    .open_for_criteria_with_evidence(
                        RecordKind::Incident,
                        opening,
                        &incidents.open,
                        &suppression,
                        None,
                        None,
                        None,
                        Some(&evidence),
                    )
                    .await;
                evaluation.alerts_opened = self
                    .records
                    .open_for_criteria_with_evidence(
                        RecordKind::Alert,
                        opening,
                        &alerts.open,
                        &suppression,
                        None,
                        None,
                        None,
                        Some(&evidence),
                    )
                    .await;
            }
        }
        Ok(())
    }

    /// Implements `IncomingEmailOpenForEveryEmail` (`#14433`):
    /// - skips automated replies / bounces (`Auto-Submitted`, `Precedence: bulk|auto_reply`, etc.)
    /// - computes `email:<sha256>` fingerprint from `Message-ID` (or deterministic fallback)
    /// - deduplicates redeliveries against ANY existing record (open or resolved)
    /// - threads replies (`In-Reply-To` / `References`) as private internal notes onto open records
    /// - enforces `MAX_OPENED_FROM_EMAILS_PER_HOUR` per monitor & record kind
    /// - opens an independent record for each distinct incoming email.
    async fn open_for_every_email(
        &self,
        judged: &Judged<'_>,
        criteria: &Map<String, Value>,
        root_cause: &str,
        suppression: &DependencySuppression,
        evidence: &RecordEvidence<'_>,
        evaluation: &mut Evaluation,
    ) -> Result<(), EvaluationError> {
        let headers = judged.check.get("emailHeaders");
        if is_auto_reply_email(headers) {
            tracing::debug!(
                monitor_id = %judged.monitor_id,
                "skipping openForEveryEmail for auto-reply / bounce email"
            );
            return Ok(());
        }
        let (msg_fp, ancestor_fps) = extract_email_thread_fingerprints(headers);
        let email_from = judged.check.get("emailFrom").and_then(Value::as_str);
        let email_subject = judged.check.get("emailSubject").and_then(Value::as_str);
        let email_body = judged.check.get("emailBody").and_then(Value::as_str);
        let email_received_at = judged
            .check
            .get("emailReceivedAt")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let fallback_key = format!(
            "{}|{}|{}",
            email_from.unwrap_or_default(),
            email_subject.unwrap_or_default(),
            email_received_at
        );
        let Some(fp) = msg_fp.or_else(|| email_message_fingerprint(&fallback_key)) else {
            return Ok(());
        };

        let opening = Opening {
            monitor: &judged.monitor.identity,
            monitor_id: judged.monitor_id,
            project_id: judged.monitor.project_id,
            criteria,
            root_cause,
            check: judged.check,
            resources: &judged.resources,
        };

        for kind in [RecordKind::Incident, RecordKind::Alert] {
            if !truthy(criteria.get(match kind {
                RecordKind::Incident => "createIncidents",
                RecordKind::Alert => "createAlerts",
            })) {
                continue;
            }
            if self
                .records
                .has_any_record_for_fingerprint(kind, judged.monitor_id, &fp)
                .await?
            {
                continue;
            }
            if !ancestor_fps.is_empty() {
                let states = self
                    .records
                    .project_states(kind, judged.monitor.project_id)
                    .await?;
                let thread_open = self
                    .records
                    .find_open_records_by_fingerprints(
                        kind,
                        judged.monitor_id,
                        &states.unresolved,
                        &ancestor_fps,
                    )
                    .await?;
                if !thread_open.is_empty() {
                    for existing in thread_open {
                        if let Err(err) = self
                            .records
                            .add_email_reply_internal_note(
                                kind,
                                judged.monitor.project_id,
                                existing.id,
                                email_from,
                                email_subject,
                                email_body,
                                judged.now,
                            )
                            .await
                        {
                            tracing::warn!(
                                monitor_id = %judged.monitor_id,
                                record_id = %existing.id,
                                error = %err,
                                "failed adding email reply note to open thread record"
                            );
                        }
                    }
                    continue;
                }
            }
            let recent_count = self
                .records
                .count_email_opened_in_last_hour(kind, judged.monitor_id, judged.now)
                .await?;
            if recent_count >= MAX_OPENED_FROM_EMAILS_PER_HOUR {
                tracing::warn!(
                    monitor_id = %judged.monitor_id,
                    recent_count,
                    limit = MAX_OPENED_FROM_EMAILS_PER_HOUR,
                    "skipping openForEveryEmail: hourly rate limit reached"
                );
                continue;
            }
            let opened = self
                .records
                .open_for_criteria_with_evidence(
                    kind,
                    opening,
                    &[],
                    suppression,
                    Some(&fp),
                    None,
                    None,
                    Some(evidence),
                )
                .await;
            match kind {
                RecordKind::Incident => evaluation.incidents_opened.extend(opened),
                RecordKind::Alert => evaluation.alerts_opened.extend(opened),
            }
        }
        Ok(())
    }

    /// Node's path for a check that met no criteria, with a default status:
    /// the open records resolve, and the monitor goes back to its default
    /// status unless it has it.
    async fn no_criteria_met(
        &self,
        judged: &Judged<'_>,
        evaluation: &mut Evaluation,
        guard: &EvaluationLockGuard,
    ) -> Result<(), EvaluationError> {
        // Discrete events (SNMP traps), silence on an infrastructure monitor, or an
        // unmeasured/stale Network Device sweep are NOT recovery (`#14425` Findings 5 & 6,
        // `#14428` Finding 5): keep open incidents and alerts open and preserve status.
        if judged.is_event
            || is_silent_infrastructure_window(&judged.monitor.identity.monitor_type, judged.check)
            || is_unmeasured_network_device_check(
                &judged.monitor.identity.monitor_type,
                judged.check,
            )
        {
            return Ok(());
        }
        let Some(default) = judged.default_status.as_deref() else {
            return Ok(());
        };
        let at_default = same_id(judged.current.as_deref(), default);
        let root_cause = if at_default {
            no_criteria_root_causes::AT_DEFAULT
        } else {
            no_criteria_root_causes::BACK_TO_DEFAULT
        };
        ensure_lock_held(guard)?;
        let incidents = self
            .resolve(judged, RecordKind::Incident, None, root_cause)
            .await?;
        let alerts = self
            .resolve(judged, RecordKind::Alert, None, root_cause)
            .await?;
        evaluation.incidents_resolved.extend(incidents.resolved);
        evaluation.alerts_resolved.extend(alerts.resolved);

        // If grouped incoming-request records remain open, keep current status until they recover.
        let has_open_grouped = judged.monitor.identity.monitor_type == INCOMING_REQUEST
            && (incidents
                .open
                .iter()
                .any(|r| r.series_fingerprint.is_some())
                || alerts.open.iter().any(|r| r.series_fingerprint.is_some()));

        if !at_default && !judged.hold_status && !has_open_grouped {
            ensure_lock_held(guard)?;
            evaluation.status_changed_to = self
                .move_to_default(judged, default, default_status_root_causes::NO_CRITERIA_MET)
                .await?;
        }
        Ok(())
    }

    async fn resolve(
        &self,
        judged: &Judged<'_>,
        kind: RecordKind,
        criteria_id: Option<&str>,
        root_cause: &str,
    ) -> Result<Resolution, EvaluationError> {
        // isSeriesResolvedExplicitly: an Incoming Request monitor's series
        // resolve when a request says so; no monitor a probe checks resolves
        // its series by itself.
        let resolving = Resolving {
            monitor_id: judged.monitor_id,
            project_id: judged.monitor.project_id,
            templates: &judged.templates,
            criteria_id,
            root_cause,
            series_resolved_explicitly: judged.monitor.identity.monitor_type == INCOMING_REQUEST,
        };
        let state_log = build_state_change_log(judged);
        let resolution = self
            .records
            .resolve_open_with_log(kind, resolving, Some(&state_log))
            .await?;
        Ok(resolution)
    }

    /// The monitor's status `status_id` of its project, and whether it is an
    /// operational one; `None` when the project has no such status.
    async fn status_of_project(
        &self,
        status_id: Uuid,
        project_id: Uuid,
    ) -> Result<Option<bool>, EvaluationError> {
        let operational: Option<Option<bool>> = sqlx::query_scalar(
            r#"SELECT "isOperationalState" FROM "MonitorStatus"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(status_id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(operational.map(|operational| operational.unwrap_or(false)))
    }

    /// Node's `MonitorStatusTimelineUtil.updateMonitorStatusTimeline`: the
    /// monitor takes the criteria's status unless its latest timeline row
    /// has it already, and only a status of the monitor's project.
    async fn apply_status(
        &self,
        judged: &Judged<'_>,
        criteria: &Map<String, Value>,
        root_cause: &str,
    ) -> Result<Option<String>, EvaluationError> {
        let monitor_id = judged.monitor_id;
        // A criteria that sets the status names one (`changes_monitor_status`).
        let wanted = stored_id(criteria.get("monitorStatusId")).unwrap_or_default();
        let last = self.status.last_status(&monitor_id.to_string()).await?;
        if same_id(last.as_deref(), &wanted) {
            return Ok(None);
        }
        let project_id = judged.monitor.project_id;
        // An id that is no UUID is no status of the project either.
        let status = match Uuid::parse_str(&wanted) {
            Ok(status) => self
                .status_of_project(status, project_id)
                .await?
                .map(|operational| (status, operational)),
            Err(_) => None,
        };
        let Some((status, is_operational)) = status else {
            let name = criteria
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            tracing::error!(
                "{monitor_id} - Criteria \"{name}\" changes the monitor status to {wanted}, which does not exist in project {project_id}. Skipping the status change. Please pick a monitor status that exists in this project."
            );
            return Ok(None);
        };
        self.change_status(
            judged,
            status,
            is_operational,
            root_cause,
            StatusMove::Criteria,
        )
        .await
    }

    /// Node's `moveToDefaultStatus`: the monitor takes its default status,
    /// unless its latest status is that already, or its project has no such
    /// status.
    async fn move_to_default(
        &self,
        judged: &Judged<'_>,
        default: &str,
        root_cause: &str,
    ) -> Result<Option<String>, EvaluationError> {
        let monitor_id = judged.monitor_id;
        let last = self.status.last_status(&monitor_id.to_string()).await?;
        if same_id(last.as_deref(), default) {
            return Ok(None);
        }
        let project_id = judged.monitor.project_id;
        let status = match Uuid::parse_str(default) {
            Ok(status) => self
                .status_of_project(status, project_id)
                .await?
                .map(|operational| (status, operational)),
            Err(_) => None,
        };
        let Some((status, is_operational)) = status else {
            tracing::error!(
                "{monitor_id} - The default monitor status {default} does not exist in project {project_id}. Skipping revert to default status. Please pick a default monitor status that exists in this project."
            );
            return Ok(None);
        };
        self.change_status(
            judged,
            status,
            is_operational,
            root_cause,
            StatusMove::BackToDefault,
        )
        .await
    }

    /// The status written, `None` when it was not.
    async fn change_status(
        &self,
        judged: &Judged<'_>,
        status: Uuid,
        is_operational: bool,
        root_cause: &str,
        why: StatusMove,
    ) -> Result<Option<String>, EvaluationError> {
        let monitor_id = judged.monitor_id;
        let redacted_check = to_stored_check(
            judged.check,
            Some(&judged.monitor.identity.monitor_type),
            judged.configured_destination.as_deref(),
            judged.monitor.keep_response_content,
            false,
        );
        let written = self
            .status
            .change_status(StatusChange {
                project_id: judged.monitor.project_id.to_string(),
                monitor_id: monitor_id.to_string(),
                monitor_status_id: status.to_string(),
                is_operational,
                starts_at: judged.now,
                root_cause: root_cause.to_string(),
                is_owner_notified: why == StatusMove::BackToDefault,
                status_change_log: Some(redacted_check),
            })
            .await?;
        match written {
            StatusWrite::Written => Ok(Some(status.to_string())),
            StatusWrite::AlreadySet => Ok(None),
            StatusWrite::Locked => {
                let skipped = why.skipped();
                tracing::error!(
                    "{monitor_id} - Could not acquire the monitor status timeline lock; skipping {skipped}. It will be retried on the next probe result."
                );
                Ok(None)
            }
        }
    }

    /// Writes a `MonitorLogV4` entry with `monitorSummary`, `evaluationDetails`,
    /// and `evaluationSummary` when a [`MonitorLogWriter`] is attached
    /// (best-effort; never fails evaluation).
    #[allow(clippy::too_many_arguments)]
    async fn write_monitor_log(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
        check_payload: &Value,
        now: DateTime<Utc>,
        previous_status: Option<&str>,
        evaluation: &Evaluation,
        agreement: Option<&ProbeAgreementResult>,
        agreement_pending: bool,
        evaluation_summary: Option<MonitorEvaluationSummary>,
        configured_destination: Option<String>,
    ) {
        let Some(writer) = &self.monitor_log else {
            return;
        };
        let retention_days = read_monitor_log_retention_days(&self.pool).await;
        let agreement_json = agreement.map(|ag| {
            json!({
                "hasAgreement": ag.has_agreement,
                "agreementCount": ag.agreement_count,
                "requiredCount": ag.required_count,
                "totalActiveProbes": ag.total_active_probes,
                "agreedCriteriaId": ag.agreed_criteria_id,
                "agreedProbeNames": ag.agreed_probe_names,
            })
        });
        let monitor_summary = json!({
            "monitorId": monitor_id.to_string(),
            "monitorName": monitor.identity.name,
            "monitorType": monitor.identity.monitor_type,
            "projectId": monitor.project_id.to_string(),
            "previousStatusId": previous_status,
            "newStatusId": evaluation.status_changed_to,
            "evaluatedAt": now.to_rfc3339(),
            "probeAgreement": agreement_json,
        });
        let evaluation_details = json!({
            "criteriaMetId": evaluation.criteria_met_id,
            "rootCause": evaluation.root_cause,
            "statusChangedTo": evaluation.status_changed_to,
            "incidentsOpened": evaluation.incidents_opened.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            "alertsOpened": evaluation.alerts_opened.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            "incidentsResolved": evaluation.incidents_resolved.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            "alertsResolved": evaluation.alerts_resolved.iter().map(Uuid::to_string).collect::<Vec<_>>(),
            "agreementPending": agreement_pending,
        });
        let record = MonitorLogRecord {
            project_id: monitor.project_id,
            monitor_id,
            evaluated_at: now,
            keep_response_content: monitor.keep_response_content,
            retention_days,
            check_payload: check_payload.clone(),
            monitor_summary,
            evaluation_details,
            evaluation_summary,
            monitor_type: Some(monitor.identity.monitor_type.clone()),
            configured_destination,
            is_not_evaluated: false,
        };
        if let Err(err) = writer.write_log(&record).await {
            tracing::warn!(
                monitor_id = %monitor_id,
                error = %err,
                "failed to write MonitorLogV4 row"
            );
        } else {
            self.records.reach_milestone_in_background(
                monitor.project_id.to_string(),
                ActivationMilestone::FirstCheckResultReceived,
                Some(now),
            );
        }
    }

    /// The monitor a check is for, with the key column `key` when the check
    /// came with a key; a monitor that is not there is refused.
    async fn checked_monitor(
        &self,
        monitor_id: Uuid,
        key: Option<MonitorKeyColumn>,
    ) -> Result<CheckedMonitor, EvaluationError> {
        let key_column = key.map_or("NULL::text".to_string(), |key| {
            format!(r#""{}""#, key.column())
        });
        let row = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "projectId", "name", "description", "slug", "monitorType", "monitorSteps",
                      "monitoringInterval",
                      "currentMonitorStatusId", "firstMeasuredAt", "minimumProbeAgreement",
                      COALESCE("keepResponseContent", true) AS "keepResponseContent",
                      {key_column} AS "storedKey",
                      "isArchived", "disableActiveMonitoring",
                      "disableActiveMonitoringBecauseOfManualIncident",
                      "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent"
               FROM "Monitor" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        )))
        .bind(monitor_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let flag = |column: &str| -> Result<bool, sqlx::Error> {
            Ok(row.try_get::<Option<bool>, _>(column)?.unwrap_or(false))
        };
        // In the order Node checks them.
        let mut refusal = None;
        let mut pause_reason = None;
        for (column, refused, reason) in [
            (
                "isArchived",
                refusals::MONITOR_ARCHIVED,
                PauseReason::Archived,
            ),
            (
                "disableActiveMonitoring",
                refusals::MONITOR_DISABLED,
                PauseReason::Disabled,
            ),
            (
                "disableActiveMonitoringBecauseOfManualIncident",
                refusals::MONITOR_DISABLED_BY_MANUAL_INCIDENT,
                PauseReason::ManualIncident,
            ),
            (
                "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
                refusals::MONITOR_DISABLED_BY_MAINTENANCE,
                PauseReason::ScheduledMaintenance,
            ),
        ] {
            if refusal.is_none() && flag(column)? {
                refusal = Some(refused);
                pause_reason = Some(reason);
            }
        }
        Ok(CheckedMonitor {
            project_id: row.try_get("projectId")?,
            identity: MonitorIdentity {
                id: monitor_id.to_string(),
                name: row.try_get("name")?,
                description: row.try_get("description")?,
                slug: row.try_get("slug")?,
                monitor_type: row
                    .try_get::<Option<String>, _>("monitorType")?
                    .unwrap_or_default(),
            },
            steps: row
                .try_get::<Option<Value>, _>("monitorSteps")?
                .unwrap_or(Value::Null),
            monitoring_interval: row.try_get("monitoringInterval")?,
            current_status: row.try_get("currentMonitorStatusId")?,
            first_measured_at: row.try_get("firstMeasuredAt")?,
            minimum_probe_agreement: row.try_get("minimumProbeAgreement")?,
            keep_response_content: row.try_get("keepResponseContent")?,
            stored_key: row.try_get("storedKey")?,
            refusal,
            pause_reason,
        })
    }

    /// Whether the monitor's project is blocked, which no check of it is
    /// judged for (`ProjectService.isProjectBlocked`).
    async fn is_project_blocked(&self, project_id: Uuid) -> Result<bool, EvaluationError> {
        let blocked: Option<Option<bool>> = sqlx::query_scalar(
            r#"SELECT "isBlocked" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(blocked.flatten().unwrap_or(false))
    }

    /// `MonitorFirstMeasured.stampIfFirst`: stamps `firstMeasuredAt` to exact
    /// millisecond precision (matching JavaScript `Date`), guarded on being
    /// `NULL` with `FOR UPDATE SKIP LOCKED`, and announces the `Monitor` update
    /// via `realtime_emitter` when the stamp actually took (`rows_affected() > 0`).
    async fn stamp_first_measured(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
        now: DateTime<Utc>,
    ) {
        if monitor.first_measured_at.is_some() {
            return;
        }
        let stamped_at = to_millisecond(now);
        let stamped = sqlx::query(
            r#"UPDATE "Monitor" SET "firstMeasuredAt" = $2 WHERE "_id" IN (
                 SELECT "_id" FROM "Monitor" WHERE "_id" = $1 AND "firstMeasuredAt" IS NULL
                 FOR UPDATE SKIP LOCKED)"#,
        )
        .bind(monitor_id)
        .bind(stamped_at)
        .execute(&self.pool)
        .await;
        match stamped {
            Ok(result) => {
                if result.rows_affected() > 0 {
                    if let Some(emitter) = &self.realtime_emitter {
                        emitter
                            .emit_realtime(RealtimeEvent {
                                table_name: "Monitor".to_string(),
                                event_type: "update".to_string(),
                                record_id: monitor_id.to_string(),
                                tenant_id: Some(monitor.project_id.to_string()),
                            })
                            .await;
                    }
                }
            }
            Err(error) => {
                tracing::error!(%error, "Could not record that monitor {monitor_id} has been measured. The next result records it.");
            }
        }
    }
}

/// Monitor types whose payloads arrive from outside OneUptime (`SENT_FROM_OUTSIDE`).
fn is_sent_from_outside(monitor_type_str: &str) -> bool {
    matches!(
        monitor_type_str,
        INCOMING_REQUEST | monitor_type::INCOMING_EMAIL | monitor_type::SERVER
    )
}

/// Whether `payload` is OneUptime's own heartbeat/online re-check (`MonitorNotEvaluated.isOwnCheck`).
fn is_own_sweep_check(payload: &Value) -> bool {
    payload.get("onlyCheckForIncomingRequestReceivedAt") == Some(&Value::Bool(true))
        || payload.get("onlyCheckForIncomingEmailReceivedAt") == Some(&Value::Bool(true))
        || payload.get("onlyCheckRequestReceivedAt") == Some(&Value::Bool(true))
}

fn parse_payload_timestamp(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let val = value?;
    let text = val.get("value").unwrap_or(val).as_str()?;
    DateTime::parse_from_rfc3339(text.trim())
        .ok()
        .map(|dt| dt.with_timezone(&Utc))
}

/// Converts a consensus [`ProbeAgreementResult`] back into a [`StepVerdict`]
/// so the evaluator acts on the agreed criteria (even if the reporting probe
/// itself voted for a minority outcome).
fn build_agreed_verdict(
    steps: &Value,
    reporting_verdict: &StepVerdict,
    agreement: &ProbeAgreementResult,
) -> StepVerdict {
    let all_criteria = criteria_of_steps(steps);
    let lookup_criteria = |cid: &str| -> Map<String, Value> {
        all_criteria
            .iter()
            .find(|c| stored_id(c.get("id")).as_deref() == Some(cid))
            .map(|c| (*c).clone())
            .or_else(|| {
                reporting_verdict
                    .first_met
                    .as_ref()
                    .filter(|m| m.criteria_id == cid)
                    .map(|m| m.criteria.clone())
            })
            .or_else(|| {
                reporting_verdict
                    .status_met
                    .as_ref()
                    .filter(|m| m.criteria_id == cid)
                    .map(|m| m.criteria.clone())
            })
            .unwrap_or_default()
    };

    let first_met = agreement.agreed_criteria_id.as_ref().map(|cid| {
        let rc = agreement
            .agreed_root_cause
            .clone()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Multi-probe agreement met criteria.".to_string());
        MetCriteria {
            criteria_id: cid.clone(),
            root_cause: rc,
            criteria: lookup_criteria(cid),
        }
    });

    let status_met = if agreement.status_agreement.has_agreement {
        agreement
            .status_agreement
            .agreed_criteria_id
            .as_ref()
            .map(|scid| {
                let src = agreement
                    .status_agreement
                    .agreed_root_cause
                    .clone()
                    .filter(|s| !s.is_empty())
                    .or_else(|| agreement.agreed_root_cause.clone())
                    .unwrap_or_else(|| "Multi-probe agreement met status criteria.".to_string());
                MetCriteria {
                    criteria_id: scid.clone(),
                    root_cause: src,
                    criteria: lookup_criteria(scid),
                }
            })
    } else {
        None
    };

    let met = first_met.iter().cloned().collect();
    StepVerdict {
        first_met,
        status_met,
        met,
        ..StepVerdict::default()
    }
}

/// Extracts the configured destination string (URL / Hostname / IP) on `step`
/// so stored check evidence preserves `{{monitorSecrets.*}}` templates instead
/// of leaking resolved destination secrets.
fn configured_destination_of_step(step: &Map<String, Value>) -> Option<String> {
    let dest = step.get("monitorDestination")?;
    match dest {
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

fn step_position(steps: &Value, current_step: &Map<String, Value>) -> (usize, usize) {
    let list: Vec<&Map<String, Value>> = steps
        .pointer("/value/monitorStepsInstanceArray")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|s| s.get("value").and_then(Value::as_object))
        .collect();
    let count = list.len().max(1);
    let current_id = stored_id(current_step.get("id"));
    let idx = current_id
        .as_deref()
        .and_then(|cid| {
            list.iter()
                .position(|s| stored_id(s.get("id")).as_deref() == Some(cid))
        })
        .unwrap_or(0);
    (idx + 1, count)
}

fn build_state_change_log(judged: &Judged<'_>) -> Value {
    to_stored_check(
        judged.check,
        Some(&judged.monitor.identity.monitor_type),
        judged.configured_destination.as_deref(),
        judged.monitor.keep_response_content,
        false,
    )
}

/// Builds `RecordEvidence` (`monitorSummary`, `evaluationDetails`, `telemetryQuery`,
/// `rolledUpSeriesFingerprints`) matching Node's `MonitorSummarySnapshotUtil` and
/// `MonitorEvaluationDetailsUtil` schemas (`#14433`).
fn build_record_evidence<'a>(
    judged: &'a Judged<'_>,
    criteria: &Map<String, Value>,
    summary: &MonitorEvaluationSummary,
    rolled_up_fingerprints: Option<Vec<String>>,
) -> RecordEvidence<'a> {
    let monitor_summary = build_monitor_summary_snapshot(judged, summary);
    let evaluation_details = build_evaluation_details(judged, criteria, summary);
    let telemetry_query = extract_telemetry_query(judged.step);
    RecordEvidence {
        incident_lifecycles: None,
        keep_response_content: judged.monitor.keep_response_content,
        configured_destination: judged.configured_destination.as_deref(),
        monitor_summary,
        evaluation_details,
        telemetry_query,
        rolled_up_fingerprints,
        probe_name: judged.probe_name.as_deref(),
    }
}

fn build_monitor_summary_snapshot(
    judged: &Judged<'_>,
    summary: &MonitorEvaluationSummary,
) -> Option<Value> {
    let mtype = judged.monitor.identity.monitor_type.as_str();
    if mtype.is_empty() || mtype == "Manual" {
        return None;
    }
    let stored_check = to_stored_check(
        judged.check,
        Some(mtype),
        judged.configured_destination.as_deref(),
        judged.monitor.keep_response_content,
        false,
    );
    let mut snap = Map::new();
    snap.insert("version".to_string(), json!(1));
    snap.insert("source".to_string(), json!("Captured"));
    snap.insert("monitorType".to_string(), json!(mtype));
    snap.insert(
        "monitorId".to_string(),
        json!(judged.monitor_id.to_string()),
    );
    if let Some(name) = judged
        .monitor
        .identity
        .name
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        snap.insert("monitorName".to_string(), json!(name));
    }
    snap.insert("capturedAt".to_string(), json!(judged.now.to_rfc3339()));
    if let Some(pname) = judged.probe_name.as_deref().filter(|s| !s.is_empty()) {
        snap.insert("probeName".to_string(), json!(pname));
    }

    if is_telemetry_monitor_type(mtype) {
        let mut tel = Map::new();
        tel.insert("monitoredAt".to_string(), json!(judged.now.to_rfc3339()));
        for (key, title) in [
            ("logCount", "Log Records"),
            ("securityEventCount", "Security Events"),
            ("llmBadAnswerCount", "Bad AI Answers"),
            ("spanCount", "Spans"),
            ("exceptionCount", "Exceptions"),
            ("profileCount", "Profiles"),
        ] {
            if let Some(count) = judged.check.get(key).and_then(Value::as_f64) {
                tel.insert("observedCount".to_string(), json!(count));
                tel.insert("observedCountTitle".to_string(), json!(title));
                break;
            }
        }
        snap.insert("telemetryMonitorSummary".to_string(), Value::Object(tel));
    } else if mtype == monitor_type::SERVER {
        snap.insert("serverMonitorResponse".to_string(), stored_check);
    } else if mtype == INCOMING_REQUEST {
        snap.insert("incomingMonitorRequest".to_string(), stored_check);
    } else if mtype == monitor_type::INCOMING_EMAIL {
        snap.insert("incomingEmailMonitorRequest".to_string(), stored_check);
    } else if mtype == monitor_type::PROBE_STATUS {
        snap.insert("probeStatusMonitorResponse".to_string(), stored_check);
    } else {
        if let Some(pid) = stored_id(judged.check.get("probeId")) {
            snap.insert("probeId".to_string(), json!(pid));
        }
        snap.insert("probeMonitorResponse".to_string(), stored_check);
    }

    snap.insert(
        "evaluationSummary".to_string(),
        redact_json(&summary.to_json_value()),
    );
    if !judged.monitor.keep_response_content
        && matches!(mtype, "Website" | "API" | "Incoming Request")
    {
        snap.insert("isResponseContentOmitted".to_string(), json!(true));
    }
    Some(Value::Object(snap))
}

fn build_evaluation_details(
    judged: &Judged<'_>,
    criteria: &Map<String, Value>,
    summary: &MonitorEvaluationSummary,
) -> Option<Value> {
    let mtype = judged.monitor.identity.monitor_type.as_str();
    if mtype.is_empty() || mtype == "Manual" {
        return None;
    }
    let criteria_id = stored_id(criteria.get("id"));
    let criteria_name = criteria
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let filter_condition = criteria
        .get("filterCondition")
        .and_then(Value::as_str)
        .unwrap_or("All")
        .to_string();

    let matched_summary = criteria_id.as_deref().and_then(|cid| {
        summary
            .criteria_results
            .iter()
            .find(|cr| cr.criteria_id.as_deref() == Some(cid))
    });

    let mut filters: Vec<Value> = Vec::new();
    if let Some(cr) = matched_summary {
        for f in cr.filters.iter().take(20) {
            let mut fobj = Map::new();
            fobj.insert("checkOn".to_string(), json!(f.check_on));
            if !f.filter_type.is_empty() {
                fobj.insert("filterType".to_string(), json!(f.filter_type));
            }
            if let Some(val) = &f.value {
                match val {
                    Value::String(s) => {
                        let truncated: String = redact_text(s).chars().take(300).collect();
                        fobj.insert("value".to_string(), json!(truncated));
                    }
                    Value::Number(n) => {
                        fobj.insert("value".to_string(), Value::Number(n.clone()));
                    }
                    _ => {}
                }
            }
            fobj.insert("met".to_string(), json!(f.met));
            let msg: String = redact_text(&f.message).chars().take(1000).collect();
            fobj.insert("message".to_string(), json!(msg));
            filters.push(Value::Object(fobj));
        }
    } else if let Some(raw_filters) = criteria.get("filters").and_then(Value::as_array) {
        for rf in raw_filters.iter().take(20) {
            let Some(check_on_str) = rf.get("checkOn").and_then(Value::as_str) else {
                continue;
            };
            let mut fobj = Map::new();
            fobj.insert("checkOn".to_string(), json!(check_on_str));
            if let Some(ft) = rf.get("filterType").and_then(Value::as_str) {
                fobj.insert("filterType".to_string(), json!(ft));
            }
            if let Some(v) = rf.get("value") {
                match v {
                    Value::String(s) => {
                        let truncated: String = redact_text(s).chars().take(300).collect();
                        fobj.insert("value".to_string(), json!(truncated));
                    }
                    Value::Number(n) => {
                        fobj.insert("value".to_string(), Value::Number(n.clone()));
                    }
                    _ => {}
                }
            }
            fobj.insert("met".to_string(), json!(true));
            fobj.insert("message".to_string(), json!(format!("{check_on_str} met")));
            filters.push(Value::Object(fobj));
        }
    }

    if filters.is_empty() {
        return None;
    }

    let mut details = Map::new();
    details.insert("version".to_string(), json!(1));
    details.insert("monitorType".to_string(), json!(mtype));
    details.insert("evaluatedAt".to_string(), json!(judged.now.to_rfc3339()));
    if let Some(pname) = judged.probe_name.as_deref().filter(|s| !s.is_empty()) {
        details.insert("probeName".to_string(), json!(pname));
    }
    if judged.step_count > 1 {
        details.insert("stepNumber".to_string(), json!(judged.step_number));
        details.insert("stepCount".to_string(), json!(judged.step_count));
    }
    if let Some(cid) = criteria_id {
        details.insert("criteriaId".to_string(), json!(cid));
    }
    if let Some(cname) = criteria_name {
        details.insert("criteriaName".to_string(), json!(cname));
    }
    details.insert("filterCondition".to_string(), json!(filter_condition));
    let total_filters = matched_summary
        .map(|cr| cr.filters.len())
        .or_else(|| {
            criteria
                .get("filters")
                .and_then(Value::as_array)
                .map(Vec::len)
        })
        .unwrap_or(filters.len());
    if total_filters > 20 {
        details.insert("areFiltersTruncated".to_string(), json!(true));
    }
    details.insert("filters".to_string(), Value::Array(filters));

    // Request block
    let mut req = Map::new();
    if let Some(method) = judged
        .check
        .get("requestHttpMethod")
        .or_else(|| judged.step.get("requestType"))
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    {
        req.insert("method".to_string(), json!(method));
    }
    if let Some(dest) = judged.configured_destination.as_deref() {
        if dest.contains("://") {
            let safe_url: String = redact_url(dest).chars().take(500).collect();
            req.insert("url".to_string(), json!(safe_url));
        } else {
            let safe_dest: String = redact_text(dest).chars().take(500).collect();
            req.insert("destination".to_string(), json!(safe_dest));
        }
    }
    if let Some(port) = judged
        .step
        .get("monitorDestinationPort")
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.get("value").and_then(Value::as_u64))
                .or_else(|| {
                    v.get("value")
                        .and_then(Value::as_str)
                        .and_then(|s| s.parse::<u64>().ok())
                })
        })
        .filter(|&p| p > 0)
    {
        req.insert("port".to_string(), json!(port));
    }
    if !req.is_empty() {
        details.insert("request".to_string(), Value::Object(req));
    }

    // Response block
    let mut resp = Map::new();
    if let Some(code) = judged.check.get("responseCode").and_then(Value::as_i64) {
        resp.insert("statusCode".to_string(), json!(code));
    }
    if let Some(rt) = judged.check.get("responseTimeInMs").and_then(Value::as_f64) {
        resp.insert("responseTimeInMs".to_string(), json!(rt));
    }
    if let Some(online) = judged.check.get("isOnline").and_then(Value::as_bool) {
        resp.insert("isOnline".to_string(), json!(online));
    }
    if let Some(timeout) = judged.check.get("isTimeout").and_then(Value::as_bool) {
        resp.insert("isTimeout".to_string(), json!(timeout));
    }
    if let Some(cause) = judged
        .check
        .get("failureCause")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    {
        let safe: String = redact_text(cause).chars().take(500).collect();
        resp.insert("failureCause".to_string(), json!(safe));
    }
    if !resp.is_empty() {
        details.insert("response".to_string(), Value::Object(resp));
    }

    if !judged.monitor.keep_response_content
        && matches!(mtype, "Website" | "API" | "Incoming Request")
    {
        details.insert("areResponseExcerptsOff".to_string(), json!(true));
    }

    Some(Value::Object(details))
}

fn extract_telemetry_query(step: &Map<String, Value>) -> Option<Value> {
    for key in [
        "logMonitor",
        "traceMonitor",
        "metricMonitor",
        "exceptionMonitor",
        "profileMonitor",
        "securityEventMonitor",
        "llmMonitor",
    ] {
        if let Some(val) = step.get(key).filter(|v| v.is_object()) {
            return Some(json!({ key: val }));
        }
    }
    None
}

/// Returns `true` when any enabled criteria on `step` configures recovery filters,
/// so we only query `CriteriaInEffect` when needed.
fn step_needs_criteria_in_effect(step: &Map<String, Value>) -> bool {
    step.get("monitorCriteria")
        .and_then(|mc| mc.pointer("/value/monitorCriteriaInstanceArray"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|inst| inst.get("value").and_then(Value::as_object))
        .any(|c| c.get("isEnabled") != Some(&Value::Bool(false)) && has_recovery_condition(c))
}

/// Records structured outcome events and duration onto [`MonitorEvaluationSummary`].
fn populate_summary_events(
    summary: &mut MonitorEvaluationSummary,
    evaluation: &Evaluation,
    agreement: Option<&ProbeAgreementResult>,
    agreement_pending: bool,
    now: DateTime<Utc>,
    started: Instant,
) {
    let empty_fps = HashMap::new();
    populate_summary_events_with_series(
        summary,
        evaluation,
        agreement,
        agreement_pending,
        &empty_fps,
        now,
        started,
    );
}

fn populate_summary_events_with_series(
    summary: &mut MonitorEvaluationSummary,
    evaluation: &Evaluation,
    agreement: Option<&ProbeAgreementResult>,
    agreement_pending: bool,
    record_fingerprints: &HashMap<Uuid, String>,
    now: DateTime<Utc>,
    started: Instant,
) {
    summary.duration_in_ms = Some(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));

    if let Some(ag) = agreement {
        let (event_type, title) = if agreement_pending {
            ("probe-agreement-pending", "Waiting for probe agreement")
        } else {
            ("probe-agreement-reached", "Probe agreement reached")
        };
        summary.push_event(MonitorEvaluationEvent {
            event_type: event_type.to_string(),
            title: title.to_string(),
            message: Some(format!(
                "{} of {} active probes agreed (required {}).",
                ag.agreement_count, ag.total_active_probes, ag.required_count
            )),
            at: Some(now),
            related_status_id: None,
            related_incident_id: None,
            related_alert_id: None,
            series_fingerprint: None,
            not_evaluated_reason: None,
        });
    }

    if let Some(status_id) = &evaluation.status_changed_to {
        summary.push_event(MonitorEvaluationEvent {
            event_type: "status-changed".to_string(),
            title: "Monitor status changed".to_string(),
            message: evaluation.root_cause.clone(),
            at: Some(now),
            related_status_id: Some(status_id.clone()),
            related_incident_id: None,
            related_alert_id: None,
            series_fingerprint: None,
            not_evaluated_reason: None,
        });
    }

    for inc_id in &evaluation.incidents_opened {
        summary.push_event(MonitorEvaluationEvent {
            event_type: "incident-opened".to_string(),
            title: "Incident created".to_string(),
            message: evaluation.root_cause.clone(),
            at: Some(now),
            related_status_id: None,
            related_incident_id: Some(inc_id.to_string()),
            related_alert_id: None,
            series_fingerprint: record_fingerprints.get(inc_id).cloned(),
            not_evaluated_reason: None,
        });
    }

    for alert_id in &evaluation.alerts_opened {
        summary.push_event(MonitorEvaluationEvent {
            event_type: "alert-opened".to_string(),
            title: "Alert created".to_string(),
            message: evaluation.root_cause.clone(),
            at: Some(now),
            related_status_id: None,
            related_incident_id: None,
            related_alert_id: Some(alert_id.to_string()),
            series_fingerprint: record_fingerprints.get(alert_id).cloned(),
            not_evaluated_reason: None,
        });
    }

    for inc_id in &evaluation.incidents_resolved {
        summary.push_event(MonitorEvaluationEvent {
            event_type: "incident-resolved".to_string(),
            title: "Incident resolved".to_string(),
            message: evaluation.root_cause.clone(),
            at: Some(now),
            related_status_id: None,
            related_incident_id: Some(inc_id.to_string()),
            related_alert_id: None,
            series_fingerprint: record_fingerprints.get(inc_id).cloned(),
            not_evaluated_reason: None,
        });
    }

    for alert_id in &evaluation.alerts_resolved {
        summary.push_event(MonitorEvaluationEvent {
            event_type: "alert-resolved".to_string(),
            title: "Alert resolved".to_string(),
            message: evaluation.root_cause.clone(),
            at: Some(now),
            related_status_id: None,
            related_incident_id: None,
            related_alert_id: Some(alert_id.to_string()),
            series_fingerprint: record_fingerprints.get(alert_id).cloned(),
            not_evaluated_reason: None,
        });
    }
}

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

    #[tokio::test]
    async fn probe_result_order_tracker_drops_older_checks_from_same_probe() {
        let tracker = ProbeResultOrderTracker::new();
        let monitor_id = Uuid::new_v4();
        let probe_a = Uuid::new_v4();
        let probe_b = Uuid::new_v4();

        tracker.record(monitor_id, probe_a, 1_000).await;
        assert!(!tracker.is_superseded(monitor_id, probe_a, 1_000).await);

        // Newer check arrives from same probe -> older check is superseded!
        tracker.record(monitor_id, probe_a, 2_000).await;
        assert!(tracker.is_superseded(monitor_id, probe_a, 1_000).await);
        assert!(!tracker.is_superseded(monitor_id, probe_a, 2_000).await);

        // Older check recording later must not lower the watermark.
        tracker.record(monitor_id, probe_a, 1_500).await;
        assert!(tracker.is_superseded(monitor_id, probe_a, 1_500).await);
        assert!(!tracker.is_superseded(monitor_id, probe_a, 2_000).await);

        // Independent probe is unaffected.
        assert!(!tracker.is_superseded(monitor_id, probe_b, 500).await);
    }
}
