//! A probe's check applied to its monitor, as Node's `MonitorResource`
//! applies one on its common path: the monitor and its probes are read from
//! Node's tables, the check is judged against the step it was made for
//! ([`crate::criteria`]), and the status the criteria met sets is written
//! through ou-domain-core's status timeline.
//!
//! Incidents and alerts the criteria opens or resolves are named in the
//! [`Evaluation`] but not written: ou-domain-incidents has no flow that opens
//! one from a monitor's criteria yet.

use crate::criteria::{changes_monitor_status, judge_step, stored_id, JudgedMonitor, NotJudged};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_domain_core::monitors_probes::{MonitorStatusTimelineEngine, RecordMonitorStatusInput};
use ou_domain_core::{CoreDomainState, DomainError};
use serde_json::{Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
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
}

/// A status change a met criteria asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusChange {
    pub project_id: String,
    pub monitor_id: String,
    pub monitor_status_id: String,
    pub is_operational: bool,
    pub starts_at: DateTime<Utc>,
    pub root_cause: String,
}

/// Where a monitor's status is read and its changes are written.
#[async_trait]
pub trait MonitorStatusWriter: Send + Sync {
    /// The monitor's current status, when the store knows the monitor.
    async fn current_status(&self, monitor_id: &str) -> Result<Option<String>, EvaluationError>;
    /// Records the change; `false` when the monitor already has that status.
    async fn change_status(&self, change: StatusChange) -> Result<bool, EvaluationError>;
}

/// Status changes written through ou-domain-core's status timeline
/// (`MonitorStatusTimelineEngine::record_status_change`).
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

    async fn change_status(&self, change: StatusChange) -> Result<bool, EvaluationError> {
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
                ..RecordMonitorStatusInput::default()
            },
        )
        .await;
        match recorded {
            Ok(_) => Ok(true),
            // Node: a concurrent check already set it; nothing to do.
            Err(DomainError::BadData(message))
                if message
                    == ou_domain_core::monitors_probes::MONITOR_STATUS_SAME_AS_PREVIOUS_ERROR_MESSAGE =>
            {
                Ok(false)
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
    /// Incident and alert templates the first criteria met opens (not written
    /// yet: see the module's note).
    pub incidents_to_open: Vec<Value>,
    pub alerts_to_open: Vec<Value>,
}

/// The monitor a check is for, as read from Node's `Monitor` table.
#[derive(Debug, Clone)]
struct CheckedMonitor {
    project_id: Uuid,
    monitor_type: String,
    steps: Value,
}

fn id_in(response: &Value, key: &str) -> Option<Uuid> {
    stored_id(response.get(key)).and_then(|id| Uuid::parse_str(&id).ok())
}

fn templates(criteria: &Map<String, Value>, flag: &str, key: &str) -> Vec<Value> {
    let wanted = criteria.get(flag).and_then(Value::as_bool).unwrap_or(false);
    let listed = criteria
        .get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    if wanted {
        listed
    } else {
        Vec::new()
    }
}

/// Applies probes' checks to their monitors.
#[derive(Clone)]
pub struct PgMonitorEvaluator {
    pool: PgPool,
    status: Arc<dyn MonitorStatusWriter>,
}

impl std::fmt::Debug for PgMonitorEvaluator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgMonitorEvaluator").finish_non_exhaustive()
    }
}

impl PgMonitorEvaluator {
    pub fn new(pool: PgPool, status: Arc<dyn MonitorStatusWriter>) -> Self {
        Self { pool, status }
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
        let monitor = self.checked_monitor(monitor_id).await?;
        if !PROBED_MONITOR_TYPES.contains(&monitor.monitor_type.as_str()) {
            return Err(EvaluationError::Refused(refusals::PROBE_NOT_ASSIGNED));
        }
        let probes = self.probes_of(monitor_id).await?;
        let reporting = id_in(response, "probeId");
        if !reporting.is_some_and(|reporting| probes.iter().any(|(probe, _)| *probe == reporting)) {
            return Err(EvaluationError::Refused(refusals::PROBE_NOT_ASSIGNED));
        }
        let enabled = probes.iter().filter(|(_, enabled)| *enabled).count();
        if enabled > 1 {
            return Err(NotJudged(format!(
                "the monitor is checked by {enabled} probes, and the agreement Node waits for between them is not ported yet"
            ))
            .into());
        }

        let step_id = stored_id(response.get("monitorStepId")).unwrap_or_default();
        let step = monitor
            .steps
            .pointer("/value/monitorStepsInstanceArray")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|step| step.get("value").and_then(Value::as_object))
            .find(|step| {
                stored_id(step.get("id")).is_some_and(|id| id.eq_ignore_ascii_case(&step_id))
            });
        let mut evaluation = Evaluation {
            monitor_id: monitor_id.to_string(),
            project_id: monitor.project_id.to_string(),
            ..Evaluation::default()
        };
        // Node: a check for a step the monitor no longer has changes nothing.
        let Some(step) = step else {
            return Ok(evaluation);
        };
        let judged = JudgedMonitor {
            monitor_type: &monitor.monitor_type,
            now,
        };
        let verdict = judge_step(judged, step, response)?;
        for first in verdict.first_met.iter() {
            evaluation.criteria_met_id = Some(first.criteria_id.clone());
            evaluation.root_cause = Some(first.root_cause.clone());
            evaluation.incidents_to_open =
                templates(&first.criteria, "createIncidents", "incidents");
            evaluation.alerts_to_open = templates(&first.criteria, "createAlerts", "alerts");
        }
        for met in verdict
            .status_met
            .iter()
            .filter(|met| changes_monitor_status(&met.criteria))
        {
            evaluation.status_changed_to =
                self.apply_status(&monitor, monitor_id, met, now).await?;
        }
        Ok(evaluation)
    }

    /// Node's `MonitorStatusTimelineUtil.updateMonitorStatusTimeline`: the
    /// monitor takes the criteria's status unless it has it already, and only
    /// a status of the monitor's project.
    async fn apply_status(
        &self,
        monitor: &CheckedMonitor,
        monitor_id: Uuid,
        met: &crate::criteria::MetCriteria,
        now: DateTime<Utc>,
    ) -> Result<Option<String>, EvaluationError> {
        let wanted =
            stored_id(met.criteria.get("monitorStatusId")).and_then(|id| Uuid::parse_str(&id).ok());
        let current = self.status.current_status(&monitor_id.to_string()).await?;
        let has_it = |wanted: &Uuid| {
            current
                .as_deref()
                .is_some_and(|current| current.eq_ignore_ascii_case(&wanted.to_string()))
        };
        let Some(wanted) = wanted.filter(|wanted| !has_it(wanted)) else {
            return Ok(None);
        };
        let operational: Option<Option<bool>> = sqlx::query_scalar(
            r#"SELECT "isOperationalState" FROM "MonitorStatus"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(wanted)
        .bind(monitor.project_id)
        .fetch_optional(&self.pool)
        .await?;
        let Some(is_operational) = operational else {
            let name = met
                .criteria
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let project_id = monitor.project_id;
            tracing::error!(
                "{monitor_id} - Criteria \"{name}\" changes the monitor status to {wanted}, which does not exist in project {project_id}. Skipping the status change. Please pick a monitor status that exists in this project."
            );
            return Ok(None);
        };
        let changed = self
            .status
            .change_status(StatusChange {
                project_id: monitor.project_id.to_string(),
                monitor_id: monitor_id.to_string(),
                monitor_status_id: wanted.to_string(),
                is_operational: is_operational.unwrap_or(false),
                starts_at: now,
                root_cause: met.root_cause.clone(),
            })
            .await?;
        Ok(changed.then(|| wanted.to_string()))
    }

    async fn checked_monitor(&self, monitor_id: Uuid) -> Result<CheckedMonitor, EvaluationError> {
        let row = sqlx::query(
            r#"SELECT "projectId", "monitorType", "monitorSteps", "isArchived", "disableActiveMonitoring",
                      "disableActiveMonitoringBecauseOfManualIncident",
                      "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent"
               FROM "Monitor" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_id)
        .fetch_optional(&self.pool)
        .await?
        .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let flag = |column: &str| -> Result<bool, sqlx::Error> {
            Ok(row.try_get::<Option<bool>, _>(column)?.unwrap_or(false))
        };
        // In the order Node checks them.
        for (column, refusal) in [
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
            if flag(column)? {
                return Err(EvaluationError::Refused(refusal));
            }
        }
        Ok(CheckedMonitor {
            project_id: row.try_get("projectId")?,
            monitor_type: row
                .try_get::<Option<String>, _>("monitorType")?
                .unwrap_or_default(),
            steps: row
                .try_get::<Option<Value>, _>("monitorSteps")?
                .unwrap_or(Value::Null),
        })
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
