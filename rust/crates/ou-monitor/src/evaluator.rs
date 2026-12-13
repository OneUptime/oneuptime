//! A probe's check applied to its monitor, as Node's `MonitorResource`
//! applies one on its common path: under the monitor's evaluation lock, the
//! monitor and its probes are read from Node's tables, the check is judged
//! against the step it was made for ([`crate::criteria`]), the status it
//! sets is written through ou-domain-core's status timeline (to Node's
//! `MonitorStatusTimeline` and `Monitor` rows over `PgCoreStore`), and the
//! incidents and alerts its criteria open and resolve are written through
//! the app's shared PgService ([`crate::records`]).

use crate::criteria::{judge_step, stored_id, JudgedMonitor, MetCriteria, NotJudged};
use crate::incoming_request::{readers_copy, to_storable_json, INCOMING_REQUEST};
use crate::json::truthy;
use crate::monitor_keys::{MonitorKeyColumn, PresentedKey};
use crate::record_text::MonitorIdentity;
use crate::records::{
    criteria_of_steps, AutoResolveTemplates, DependencySuppression, MonitorRecords, Opening,
    RecordKind, RecordsError, Resolution, Resolving,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_cache::{DistributedLock, LockLease};
use ou_domain_core::monitors_probes::{
    MonitorStatusTimelineEngine, RecordMonitorStatusInput,
    MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE, MONITOR_STATUS_TIMELINE_LOCK_ERROR_MESSAGE,
};
use ou_domain_core::{CoreDomainState, DomainError};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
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
/// How long the lock is held at most (Node's `lockTimeout`; Node refreshes
/// it while it evaluates, which `DistributedLock` cannot).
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
    /// Another evaluation holds the monitor's lock, or the lock is unreachable.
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
        // Node's `statusChangeLog` (`MonitorStoredCheck.toStoredCheck`) is
        // not ported: the row has none.
        let recorded = MonitorStatusTimelineEngine::record_status_change(
            &self.state,
            RecordMonitorStatusInput {
                project_id: change.project_id,
                monitor_id: change.monitor_id,
                monitor_status_id: change.monitor_status_id,
                is_operational: change.is_operational,
                is_monitoring_off: false,
                starts_at_ms: change.starts_at.timestamp_millis(),
                state_change_log: None,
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
    current_status: Option<Uuid>,
    first_measured_at: Option<DateTime<Utc>>,
    /// The key column the check came with, as stored, when it came with one.
    stored_key: Option<String>,
    /// The flag that keeps the monitor from being checked, when one does.
    refusal: Option<&'static str>,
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

/// Whether a criteria of the monitor groups its incidents by a value in the
/// request (`IncomingRequestIncidentGrouping.isGroupingConfigured`).
fn groups_incidents(steps: &Value) -> bool {
    criteria_of_steps(steps).into_iter().any(|criteria| {
        truthy(
            criteria
                .get("incidentGrouping")
                .and_then(|grouping| grouping.get("groupByJSONPath")),
        )
    })
}

fn id_in(response: &Value, key: &str) -> Option<Uuid> {
    stored_id(response.get(key)).and_then(|id| Uuid::parse_str(&id).ok())
}

fn same_id(a: Option<&str>, b: &str) -> bool {
    a.is_some_and(|a| a.eq_ignore_ascii_case(b))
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

/// What one evaluation works with once its monitor is read.
struct Judged<'a> {
    monitor: &'a CheckedMonitor,
    monitor_id: Uuid,
    check: &'a Value,
    now: DateTime<Utc>,
    /// Every criteria of every step, by id (`criteriaInstanceMap`).
    criteria: HashMap<String, &'a Map<String, Value>>,
    templates: AutoResolveTemplates,
    /// The monitor's status as the evaluation starts
    /// (`currentMonitorStatusId`).
    current: Option<String>,
    default_status: Option<String>,
}

/// Applies probes' checks to their monitors.
#[derive(Clone)]
pub struct PgMonitorEvaluator {
    pool: PgPool,
    status: Arc<dyn MonitorStatusWriter>,
    records: MonitorRecords,
    lock: Arc<dyn DistributedLock>,
}

impl std::fmt::Debug for PgMonitorEvaluator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgMonitorEvaluator").finish_non_exhaustive()
    }
}

impl PgMonitorEvaluator {
    /// Reads from `pool`, writes statuses through `status` and records
    /// through `records`, and takes each monitor's evaluation lock on `lock`
    /// (Valkey, shared with Node's evaluations, in a running app).
    pub fn new(
        pool: PgPool,
        status: Arc<dyn MonitorStatusWriter>,
        records: MonitorRecords,
        lock: Arc<dyn DistributedLock>,
    ) -> Self {
        Self {
            pool,
            status,
            records,
            lock,
        }
    }

    /// Applies one probe's check (Node's `ProbeMonitorResponse`, as the probe
    /// sent it) to its monitor, at `now`.
    pub async fn evaluate_probe_response(
        &self,
        response: &Value,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor_id = id_in(response, "monitorId")
            .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let lease = self.hold_lock(monitor_id).await?;
        let evaluated = self.evaluate_held(monitor_id, response, now).await;
        self.release(monitor_id, &lease).await;
        evaluated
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
        let monitor_id = id_in(request, "monitorId")
            .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let lease = self.hold_lock(monitor_id).await?;
        let evaluated = self
            .evaluate_incoming_held(monitor_id, request, presented_key, now)
            .await;
        self.release(monitor_id, &lease).await;
        evaluated
    }

    async fn release(&self, monitor_id: Uuid, lease: &LockLease) {
        if let Err(error) = self.lock.release(lease).await {
            tracing::warn!(
                "{monitor_id} - The monitor's evaluation lock could not be released: {error}"
            );
        }
    }

    /// `MonitorEvaluationLock.acquire`: one evaluation of a monitor at a
    /// time; a check that cannot have it in Node's window is tried again.
    async fn hold_lock(&self, monitor_id: Uuid) -> Result<LockLease, EvaluationError> {
        let key = evaluation_lock_key(monitor_id);
        for attempt in 1..=EVALUATION_LOCK_ATTEMPTS {
            let acquired = self.lock.acquire(&key, EVALUATION_LOCK_TTL).await;
            match acquired.map_err(|error| EvaluationError::Locked(error.to_string()))? {
                Some(lease) => return Ok(lease),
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
    ) -> Result<Evaluation, EvaluationError> {
        let monitor = self.checked_monitor(monitor_id, None).await?;
        if !PROBED_MONITOR_TYPES.contains(&monitor.identity.monitor_type.as_str()) {
            return Err(EvaluationError::Refused(refusals::PROBE_NOT_ASSIGNED));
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
        let probes = self.probes_of(monitor_id).await?;
        let reporting = id_in(response, "probeId");
        if !reporting.is_some_and(|reporting| probes.iter().any(|(probe, _)| *probe == reporting)) {
            return Err(EvaluationError::Refused(refusals::PROBE_NOT_ASSIGNED));
        }
        self.stamp_first_measured(&monitor, monitor_id, now).await;
        let enabled = probes.iter().filter(|(_, enabled)| *enabled).count();
        if enabled > 1 {
            return Err(NotJudged(format!(
                "the monitor is checked by {enabled} probes, and the agreement Node waits for between them is not ported yet"
            ))
            .into());
        }
        let step_id = stored_id(response.get("monitorStepId"));
        self.judge_check(
            &monitor,
            monitor_id,
            response,
            step_id.as_deref(),
            now,
            evaluation,
        )
        .await
    }

    async fn evaluate_incoming_held(
        &self,
        monitor_id: Uuid,
        request: &Value,
        presented_key: Option<PresentedKey<'_>>,
        now: DateTime<Utc>,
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
        if is_incoming && !only_check && truthy(request.get("incomingRequestReceivedAt")) {
            // Before the request is judged, so a monitor whose criteria are
            // not judged here yet still has its latest request.
            self.keep_latest_request(monitor_id, request, now).await?;
        }
        if is_incoming && groups_incidents(&monitor.steps) {
            return Err(NotJudged(
                "a criteria that groups incidents by a value in the request (IncomingRequestIncidentGrouping) is not ported yet"
                    .to_string(),
            )
            .into());
        }
        self.judge_check(&monitor, monitor_id, request, None, now, evaluation)
            .await
    }

    /// Writes down a request as the monitor's latest
    /// (`persistLatestMonitorPayload`): when it was checked, the copy the
    /// monitor's readers see ([`readers_copy`]) and the request as it arrived,
    /// which the heartbeat sweep judges again. Node writes the same request
    /// at most every few seconds, which needs its record of arrivals in
    /// Valkey (`IncomingRequestReceivedAtStore`, not ported): each request
    /// is written here, as Node writes each when Valkey cannot be reached.
    async fn keep_latest_request(
        &self,
        monitor_id: Uuid,
        request: &Value,
        now: DateTime<Utc>,
    ) -> Result<(), EvaluationError> {
        let as_received = to_storable_json(request);
        sqlx::query(
            r#"UPDATE "Monitor" SET "incomingRequestMonitorHeartbeatCheckedAt" = $2,
                      "incomingMonitorRequest" = $3, "incomingMonitorRequestAsReceived" = $4,
                      "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $1"#,
        )
        .bind(monitor_id)
        .bind(now)
        .bind(readers_copy(&as_received))
        .bind(&as_received)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Judges a check against its step's criteria and acts on what was met.
    /// A monitor without steps changes nothing.
    async fn judge_check(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
        response: &Value,
        step_id: Option<&str>,
        now: DateTime<Utc>,
        mut evaluation: Evaluation,
    ) -> Result<Evaluation, EvaluationError> {
        let Some(step) = find_step_to_judge(&monitor.steps, step_id) else {
            return Ok(evaluation);
        };
        let judged = JudgedMonitor {
            monitor_type: &monitor.identity.monitor_type,
            now,
        };
        let verdict = judge_step(judged, step, response)?;
        // The status store's, which is the Monitor row's over PgCoreStore.
        let current = match self.status.current_status(&monitor_id.to_string()).await? {
            Some(current) => Some(current),
            None => monitor.current_status.map(|status| status.to_string()),
        };
        let judged = Judged {
            monitor,
            monitor_id,
            check: response,
            now,
            criteria: criteria_of_steps(&monitor.steps)
                .into_iter()
                .map(|criteria| (stored_id(criteria.get("id")).unwrap_or_default(), criteria))
                .collect(),
            templates: AutoResolveTemplates::of_steps(&monitor.steps),
            current,
            default_status: stored_id(monitor.steps.pointer("/value/defaultMonitorStatusId")),
        };
        let first_met = verdict
            .first_met
            .as_ref()
            .filter(|met| !met.criteria_id.is_empty());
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
                self.criteria_met(&judged, met, status_met, &mut evaluation)
                    .await?;
            }
            None => self.no_criteria_met(&judged, &mut evaluation).await?,
        }
        Ok(evaluation)
    }

    /// Node's path for a check that met a criteria: the status it sets (or
    /// the default one), then the records it resolves, then those it opens.
    async fn criteria_met(
        &self,
        judged: &Judged<'_>,
        met: &MetCriteria,
        status_met: Option<&MetCriteria>,
        evaluation: &mut Evaluation,
    ) -> Result<(), EvaluationError> {
        let criteria = judged
            .criteria
            .get(met.criteria_id.as_str())
            .copied()
            .unwrap_or(&met.criteria);
        let opens = truthy(criteria.get("createIncidents")) || truthy(criteria.get("createAlerts"));
        // setStatusOfCheck.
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
        } else if let Some(default) = judged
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
        let suppression = if opens {
            self.records
                .dependency_suppression(judged.monitor_id)
                .await?
        } else {
            DependencySuppression::default()
        };
        let incidents = self
            .resolve(
                judged,
                RecordKind::Incident,
                Some(&met.criteria_id),
                &met.root_cause,
            )
            .await?;
        let alerts = self
            .resolve(
                judged,
                RecordKind::Alert,
                Some(&met.criteria_id),
                &met.root_cause,
            )
            .await?;
        evaluation.incidents_resolved = incidents.resolved;
        evaluation.alerts_resolved = alerts.resolved;
        let opening = Opening {
            monitor: &judged.monitor.identity,
            monitor_id: judged.monitor_id,
            project_id: judged.monitor.project_id,
            criteria,
            root_cause: &met.root_cause,
            check: judged.check,
        };
        evaluation.incidents_opened = self
            .records
            .open_for_criteria(RecordKind::Incident, opening, &incidents.open, &suppression)
            .await;
        evaluation.alerts_opened = self
            .records
            .open_for_criteria(RecordKind::Alert, opening, &alerts.open, &suppression)
            .await;
        Ok(())
    }

    /// Node's path for a check that met no criteria, with a default status:
    /// the open records resolve, and the monitor goes back to its default
    /// status unless it has it.
    async fn no_criteria_met(
        &self,
        judged: &Judged<'_>,
        evaluation: &mut Evaluation,
    ) -> Result<(), EvaluationError> {
        let Some(default) = judged.default_status.as_deref() else {
            return Ok(());
        };
        let at_default = same_id(judged.current.as_deref(), default);
        let root_cause = if at_default {
            no_criteria_root_causes::AT_DEFAULT
        } else {
            no_criteria_root_causes::BACK_TO_DEFAULT
        };
        let incidents = self
            .resolve(judged, RecordKind::Incident, None, root_cause)
            .await?;
        let alerts = self
            .resolve(judged, RecordKind::Alert, None, root_cause)
            .await?;
        evaluation.incidents_resolved = incidents.resolved;
        evaluation.alerts_resolved = alerts.resolved;
        if !at_default {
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
        let resolution = self.records.resolve_open(kind, resolving).await?;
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
        let row = sqlx::query(&format!(
            r#"SELECT "projectId", "name", "description", "slug", "monitorType", "monitorSteps",
                      "currentMonitorStatusId", "firstMeasuredAt", {key_column} AS "storedKey",
                      "isArchived", "disableActiveMonitoring",
                      "disableActiveMonitoringBecauseOfManualIncident",
                      "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent"
               FROM "Monitor" WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        ))
        .bind(monitor_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let flag = |column: &str| -> Result<bool, sqlx::Error> {
            Ok(row.try_get::<Option<bool>, _>(column)?.unwrap_or(false))
        };
        // In the order Node checks them.
        let mut refusal = None;
        for (column, refused) in [
            ("isArchived", refusals::MONITOR_ARCHIVED),
            ("disableActiveMonitoring", refusals::MONITOR_DISABLED),
            (
                "disableActiveMonitoringBecauseOfManualIncident",
                refusals::MONITOR_DISABLED_BY_MANUAL_INCIDENT,
            ),
            (
                "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent",
                refusals::MONITOR_DISABLED_BY_MAINTENANCE,
            ),
        ] {
            if refusal.is_none() && flag(column)? {
                refusal = Some(refused);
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
            current_status: row.try_get("currentMonitorStatusId")?,
            first_measured_at: row.try_get("firstMeasuredAt")?,
            stored_key: row.try_get("storedKey")?,
            refusal,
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

    /// `MonitorFirstMeasured.stampIfFirst`: when the monitor was first
    /// measured, unless it was before or another writer holds its row. What
    /// Node then announces to the dashboard is not ported: the page learns
    /// it with the monitor's next change.
    async fn stamp_first_measured(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
        now: DateTime<Utc>,
    ) {
        if monitor.first_measured_at.is_some() {
            return;
        }
        let stamped = sqlx::query(
            r#"UPDATE "Monitor" SET "firstMeasuredAt" = $2 WHERE "_id" IN (
                 SELECT "_id" FROM "Monitor" WHERE "_id" = $1 AND "firstMeasuredAt" IS NULL
                 FOR UPDATE SKIP LOCKED)"#,
        )
        .bind(monitor_id)
        .bind(now)
        .execute(&self.pool)
        .await;
        if let Err(error) = stamped {
            tracing::error!(%error, "Could not record that monitor {monitor_id} has been measured. The next result records it.");
        }
    }

    /// The probes assigned to the monitor (`MonitorProbe`), and whether each is enabled.
    async fn probes_of(&self, monitor_id: Uuid) -> Result<Vec<(Uuid, bool)>, EvaluationError> {
        let rows = sqlx::query(
            r#"SELECT "probeId", COALESCE("isEnabled", true) AS "isEnabled" FROM "MonitorProbe"
               WHERE "monitorId" = $1 AND "deletedAt" IS NULL AND "probeId" IS NOT NULL"#,
        )
        .bind(monitor_id)
        .fetch_all(&self.pool)
        .await?;
        let probes = rows
            .iter()
            .map(|row| Ok((row.try_get("probeId")?, row.try_get("isEnabled")?)))
            .collect::<Result<Vec<_>, sqlx::Error>>();
        Ok(probes?)
    }
}
