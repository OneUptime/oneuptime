//! The incidents and alerts a monitor's criteria open and resolve, as Node's
//! `MonitorIncident` and `MonitorAlert` open and resolve them: read from Node's
//! tables, and written through the app's shared [`PgService`] as
//! `IncidentService.create`, `AlertService.create` and the state timeline
//! services write them, so the models' hooks run there.
//!
//! Writes full record evidence (`createdStateLog`, `monitorSummary`,
//! `evaluationDetails`, `telemetryQuery`, `seriesLabels`,
//! `rolledUpSeriesFingerprints`, and `stateChangeLog` on state timelines),
//! links each record to what it is about (`SeriesResourceLinker`,
//! `MonitorResourceContext`: what its series' labels name, what the monitor's
//! configuration names, what it was linked to by hand and the network devices it
//! reports on - [`ou_workers::monitor_resources`], which Setup Health reads too),
//! and merges the owners of the network device its step watches.

use crate::criteria::stored_id;
use crate::criteria_filter_values::read_criteria_values;
use crate::criteria_types::monitor_type;
use crate::evaluation_summary::{MonitorEvaluationSummary, OnCallPageTiming};
use crate::grouping::{
    fingerprint_of_open_part, IncomingRequestRecoveries, WHOLE_MONITOR_FINGERPRINT,
};
use crate::incoming_request::{to_storable_json, INCOMING_REQUEST};
use crate::json::{is_uuid, items, truthy};
use crate::record_text::{
    js_trim, kept_title, render_markdown, render_text, storage_map, title_storage_map, Json,
    MonitorIdentity, SeriesWords, MAX_RECORD_TITLE_LENGTH,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_config::{ConfigWarning, EnvSource};
use ou_db_ch::ClickHouseClient;
use ou_db_pg::milestones::ActivationMilestone;
use ou_db_pg::on_call_run_feed::{OnCallRunFeedNews, OnCallRunFeedRelay};
use ou_db_pg::{find_table, CreateBy, DbError, InteractionProps, PgRow, PgService};
use ou_domain_core::openstack_notice_writer::{
    describe_series_with_clickhouse, prepare_for_incident_in, IncidentOnAPart,
};
use ou_domain_core::openstack_reach::openstack_scoped_rules::{self, ScopedRulesMatch};
use ou_domain_core::openstack_reach::AlertContext;
use ou_jobs::{JobError, PgJobQueue};
use ou_markdown::OPENSTACK_REACH_HEADING;
use ou_model_hooks::network_device_owners::{NetworkDeviceOwners, DEVICE_WITH_OWNERS_UNREAD};
use ou_model_hooks::told_to_others::ToldRecord;
use ou_workers::monitor_resources::{
    configured_resources, device_id_for_monitor, linked_resources, resolve_many_series,
    series_resources, ResolvedResources, ResourceKind,
};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::OnceCell;
use uuid::Uuid;

/// How many open records Node reads of a monitor (`LIMIT_PER_PROJECT`).
const OPEN_RECORDS_READ: i64 = 10_000;

/// Stored monitor evidence attached to a newly opened incident or alert
/// (`createdStateLog`, `monitorSummary`, `evaluationDetails`, `telemetryQuery`).
#[derive(Debug, Clone)]
pub struct RecordEvidence<'a> {
    pub keep_response_content: bool,
    pub configured_destination: Option<&'a str>,
    pub monitor_summary: Option<Value>,
    /// Why the criteria was met. A record of one series of a grouped check keeps none of it.
    pub evaluation_details: Option<Value>,
    pub telemetry_query: Option<Value>,
    pub probe_name: Option<&'a str>,
    /// Why the record opens, when more is known than which conditions were met.
    pub root_cause: Option<String>,
}

impl Default for RecordEvidence<'_> {
    fn default() -> Self {
        Self {
            keep_response_content: true,
            configured_destination: None,
            monitor_summary: None,
            evaluation_details: None,
            telemetry_query: None,
            probe_name: None,
            root_cause: None,
        }
    }
}

/// An incident or an alert, with the names Node gives its tables and texts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RecordKind {
    Incident,
    Alert,
}

impl RecordKind {
    pub const fn table(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
        }
    }

    const fn state_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentState",
            Self::Alert => "AlertState",
        }
    }

    pub const fn timeline_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentStateTimeline",
            Self::Alert => "AlertStateTimeline",
        }
    }

    pub const fn current_state_column(self) -> &'static str {
        match self {
            Self::Incident => "currentIncidentStateId",
            Self::Alert => "currentAlertStateId",
        }
    }

    pub const fn timeline_record_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentId",
            Self::Alert => "alertId",
        }
    }

    pub const fn timeline_state_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentStateId",
            Self::Alert => "alertStateId",
        }
    }

    const fn severity_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentSeverity",
            Self::Alert => "AlertSeverity",
        }
    }

    const fn severity_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentSeverityId",
            Self::Alert => "alertSeverityId",
        }
    }

    pub(crate) const fn noun(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
        }
    }

    /// The column with the number a project counts its records of the kind by.
    const fn number_column(self) -> &'static str {
        match self {
            Self::Incident => "incidentNumber",
            Self::Alert => "alertNumber",
        }
    }

    /// What [`NamedRecord::of_row`] reads of the record `r`.
    fn name_columns(self) -> String {
        let number = self.number_column();
        format!(
            r#"r."_id", r."title", r."isPrivate", r."createdAt", r."{number}" AS "number", r."{number}WithPrefix" AS "numberWithPrefix""#
        )
    }

    const fn templates_key(self) -> &'static str {
        match self {
            Self::Incident => "incidents",
            Self::Alert => "alerts",
        }
    }

    /// The switch of a criteria that opens the kind.
    pub(crate) const fn creates_key(self) -> &'static str {
        match self {
            Self::Incident => "createIncidents",
            Self::Alert => "createAlerts",
        }
    }

    const fn auto_resolve_key(self) -> &'static str {
        match self {
            Self::Incident => "autoResolveIncident",
            Self::Alert => "autoResolveAlert",
        }
    }

    /// What the state timeline service refuses a state the record has with.
    pub const fn same_state_message(self) -> &'static str {
        match self {
            Self::Incident => "Incident state cannot be same as previous state.",
            Self::Alert => "Alert state cannot be same as previous state.",
        }
    }

    const fn resolved_prefix(self) -> &'static str {
        match self {
            Self::Incident => {
                "Incident autoresolved because autoresolve is set to true in monitor criteria. "
            }
            Self::Alert => {
                "Alert autoresolved because autoresolve is set to true in monitor criteria. "
            }
        }
    }

    const fn on_call_policy_join_table(self) -> &'static str {
        match self {
            Self::Incident => "IncidentOnCallDutyPolicy",
            Self::Alert => "AlertOnCallDutyPolicy",
        }
    }

    const fn triggered_by_column(self) -> &'static str {
        match self {
            Self::Incident => "triggeredByIncidentId",
            Self::Alert => "triggeredByAlertId",
        }
    }

    const fn notification_event_type(self) -> &'static str {
        match self {
            Self::Incident => "Incident Created",
            Self::Alert => "Alert Created",
        }
    }

    /// The switch that stops Node opening any (`DisableAutomatic*Creation`).
    pub const fn disabling_env(self) -> &'static str {
        match self {
            Self::Incident => "DISABLE_AUTOMATIC_INCIDENT_CREATION",
            Self::Alert => "DISABLE_AUTOMATIC_ALERT_CREATION",
        }
    }
}

/// Why the monitor's records could not be read or written; the check is
/// tried again, as Node's queue tries it.
#[derive(Debug, thiserror::Error)]
pub enum RecordsError {
    /// `getResolvedStateIdForProject`: the project has no resolved state.
    #[error("No resolved state found for the project")]
    NoResolvedState,
    #[error("The monitor's incidents and alerts could not be read: {0}")]
    Database(#[from] sqlx::Error),
    #[error("The monitor's incidents and alerts could not be written: {0}")]
    Write(#[from] DbError),
    /// The incidents and alerts that wait to be written ([`waiting`]).
    #[error("The monitor's incidents and alerts that wait to be opened could not be read or written: {0}")]
    Waiting(#[from] JobError),
}

impl RecordsError {
    /// Whether the same may go through a moment later.
    pub(crate) fn may_pass(&self) -> bool {
        match self {
            Self::NoResolvedState => false,
            Self::Database(error) => ou_jobs::may_pass(error),
            Self::Write(error) => write_may_pass(error),
            Self::Waiting(error) => error.may_pass(),
        }
    }

    /// It, as the people of the monitor read it. What a database says of its failure is for the
    /// log of the server.
    pub(crate) fn in_words(&self) -> String {
        match self {
            Self::NoResolvedState => self.to_string(),
            Self::Write(error) if !write_may_pass(error) => error.to_string(),
            Self::Database(_) | Self::Write(_) | Self::Waiting(_) => {
                "The database of OneUptime failed. The server's own log says what went wrong."
                    .to_string()
            }
        }
    }
}

/// Whether a write that failed may go through a moment later. A [`DbError::Database`] says no
/// more than that PostgreSQL failed: most of them pass.
pub(crate) const fn write_may_pass(error: &DbError) -> bool {
    matches!(
        error,
        DbError::Database(_)
            | DbError::ServiceUnavailable(_)
            | DbError::QueryTimeout(_)
            | DbError::Conflict(_)
            | DbError::TooManyRequests(_)
    )
}

/// A project's incident or alert state, as Node reads one for its order.
#[derive(Debug, Clone, PartialEq)]
pub struct StateRow {
    pub id: String,
    pub order: Option<f64>,
    pub is_created: bool,
    pub is_acknowledged: bool,
    pub is_resolved: bool,
}

/// Which of two states is higher in the project's list: by number, one without a number last. Two
/// at one number are read in the list's order, and stay in it.
fn list_order(a: &StateRow, b: &StateRow) -> Ordering {
    match (a.order, b.order) {
        (Some(a_order), Some(b_order)) if a_order != b_order => {
            a_order.partial_cmp(&b_order).unwrap_or(Ordering::Equal)
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        _ => Ordering::Equal,
    }
}

/// A project's resolved state, its acknowledged one and the states that are not resolved, as
/// Node's `ResolvedStateUtil` tells them apart: the resolved state is the
/// topmost one flagged resolved, and every state at or below it is resolved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectStates {
    pub resolved: Option<String>,
    /// The topmost one flagged acknowledged, when it is not resolved.
    pub acknowledged: Option<String>,
    pub unresolved: Vec<String>,
}

impl ProjectStates {
    /// Those of `rows`, a project's states as its list has them.
    pub fn of(rows: &[StateRow]) -> Self {
        let mut sorted: Vec<&StateRow> = rows.iter().collect();
        sorted.sort_by(|a, b| list_order(a, b));
        let resolved_row = sorted.iter().find(|row| row.is_resolved).copied();
        let resolved_order = resolved_row.and_then(|row| row.order);
        let is_resolved = |row: &StateRow| {
            row.is_resolved
                || matches!((row.order, resolved_order), (Some(order), Some(resolved)) if order >= resolved)
        };
        Self {
            resolved: resolved_row.map(|row| row.id.clone()),
            acknowledged: sorted
                .iter()
                .find(|row| row.is_acknowledged && !is_resolved(row))
                .map(|row| row.id.clone()),
            unresolved: rows
                .iter()
                .filter(|row| !is_resolved(row) && !row.id.is_empty())
                .map(|row| row.id.clone())
                .collect(),
        }
    }
}

/// The steps of `row`, a monitor's as they are stored in its `monitorSteps`, with the values of
/// its criteria read ([`read_criteria_values`]); `Null` when it has none.
pub(crate) fn steps_of_row(row: &sqlx::postgres::PgRow) -> Result<Value, sqlx::Error> {
    let mut steps = row
        .try_get::<Option<Value>, _>("monitorSteps")?
        .unwrap_or(Value::Null);
    read_criteria_values(&mut steps);
    Ok(steps)
}

/// The IDs of the steps.
pub(crate) fn step_ids(steps: &Value) -> HashSet<String> {
    items(steps.pointer("/value/monitorStepsInstanceArray"))
        .iter()
        .filter_map(|step| stored_id(step.pointer("/value/id")))
        .collect()
}

/// Every criteria of every step (`MonitorAutoResolveTemplates.getCriteriaInstances`).
pub fn criteria_of_steps(steps: &Value) -> Vec<&Map<String, Value>> {
    items(steps.pointer("/value/monitorStepsInstanceArray"))
        .iter()
        .filter_map(|step| step.get("value").and_then(Value::as_object))
        .flat_map(criteria_of_step)
        .collect()
}

/// Every criteria of one step.
pub(crate) fn criteria_of_step(
    step: &Map<String, Value>,
) -> impl Iterator<Item = &Map<String, Value>> {
    let criteria = step
        .get("monitorCriteria")
        .and_then(|criteria| criteria.pointer("/value/monitorCriteriaInstanceArray"));
    items(criteria)
        .iter()
        .filter_map(|criteria| criteria.get("value").and_then(Value::as_object))
}

/// The templates each criteria resolves its records with when it is no
/// longer met (`MonitorAutoResolveTemplates.fromCriteriaInstances`): by
/// criteria, the ids of its templates set to resolve on their own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoResolveTemplates {
    pub incidents: HashMap<String, Vec<Option<String>>>,
    pub alerts: HashMap<String, Vec<Option<String>>>,
    /// The name of each criteria that has one, for what a resolution says of it.
    criteria_names: HashMap<String, String>,
}

impl AutoResolveTemplates {
    pub fn of_steps(steps: &Value) -> Self {
        let mut templates = Self::default();
        for criteria in criteria_of_steps(steps) {
            let Some(criteria_id) = stored_id(criteria.get("id")) else {
                continue;
            };
            let name = criteria.get("name").and_then(Value::as_str).map(js_trim);
            if let Some(name) = name.filter(|name| !name.is_empty()) {
                let names = &mut templates.criteria_names;
                names.insert(criteria_id.clone(), name.to_string());
            }
            for kind in [RecordKind::Incident, RecordKind::Alert] {
                let resolving: Vec<Option<String>> = items(criteria.get(kind.templates_key()))
                    .iter()
                    .filter(|template| truthy(template.get(kind.auto_resolve_key())))
                    .map(|template| {
                        template
                            .get("id")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                    .collect();
                if !resolving.is_empty() {
                    templates
                        .of_mut(kind)
                        .entry(criteria_id.clone())
                        .or_default()
                        .extend(resolving);
                }
            }
        }
        templates
    }

    /// Keeps what these criteria opened open, whatever their templates say.
    pub(crate) fn keep_open(&mut self, criteria_ids: &[String]) {
        for criteria_id in criteria_ids {
            self.incidents.remove(criteria_id);
            self.alerts.remove(criteria_id);
        }
    }

    fn of(&self, kind: RecordKind) -> &HashMap<String, Vec<Option<String>>> {
        match kind {
            RecordKind::Incident => &self.incidents,
            RecordKind::Alert => &self.alerts,
        }
    }

    fn of_mut(&mut self, kind: RecordKind) -> &mut HashMap<String, Vec<Option<String>>> {
        match kind {
            RecordKind::Incident => &mut self.incidents,
            RecordKind::Alert => &mut self.alerts,
        }
    }
}

/// An incident or an alert as what is said about it names it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NamedRecord {
    pub id: Uuid,
    pub title: Option<String>,
    /// Whether it is only for some of those who read the monitor.
    pub is_private: bool,
    pub number: Option<i64>,
    /// "INC-12".
    pub number_with_prefix: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
}

impl NamedRecord {
    /// The record as its create hands it back; `None` for one without an id.
    fn of_created(kind: RecordKind, row: &PgRow) -> Option<Self> {
        let text = |column: &str| {
            let text = row.get(column).and_then(Value::as_str);
            text.filter(|text| !text.is_empty()).map(str::to_string)
        };
        let number = kind.number_column();
        Some(Self {
            id: text("_id")?.parse().ok()?,
            title: text("title"),
            is_private: row.get("isPrivate") != Some(&Value::Bool(false)),
            number: row.get(number).and_then(Value::as_i64),
            number_with_prefix: text(&format!("{number}WithPrefix")),
            created_at: text("createdAt").and_then(|at| at.parse().ok()),
        })
    }

    /// The record of a row with [`RecordKind::name_columns`].
    fn of_row(row: &sqlx::postgres::PgRow) -> Result<Self, sqlx::Error> {
        let number: Option<i32> = row.try_get("number")?;
        Ok(Self {
            id: row.try_get("_id")?,
            title: non_empty(row, "title")?,
            is_private: row.try_get("isPrivate")?,
            number: number.map(i64::from),
            number_with_prefix: non_empty(row, "numberWithPrefix")?,
            created_at: row.try_get("createdAt")?,
        })
    }

    /// What the monitor's log names it by: its title, or its id when it has none. A private one
    /// goes by its number alone, `private incident INC-12`: whoever reads the monitor reads its
    /// log.
    pub(crate) fn name(&self, kind: RecordKind) -> String {
        let title = self.title.as_deref().filter(|title| !title.is_empty());
        let named = title.map_or_else(|| self.id.to_string(), str::to_string);
        self.told(kind).instead_of_title().unwrap_or(named)
    }

    /// The record of this `kind` as others are told of it.
    pub(crate) fn told(&self, kind: RecordKind) -> ToldRecord {
        let with_prefix = self.number_with_prefix.as_deref();
        ToldRecord::numbered(kind.table(), with_prefix, self.number, self.is_private)
    }
}

/// An incident or alert of the monitor that is not resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenRecord {
    pub named: NamedRecord,
    /// The criteria and the template it was opened for (empty as none).
    pub created_criteria_id: Option<String>,
    pub created_template_id: Option<String>,
    pub series_fingerprint: Option<String>,
    /// The labels of the series it is about.
    pub series_labels: Option<Map<String, Value>>,
    /// The series it stands for, when it is the one record of many; none for any other.
    pub rolled_up_fingerprints: Vec<String>,
}

impl OpenRecord {
    /// The series it is about; none for a record of the whole monitor or of many series.
    pub(crate) fn series(&self) -> Option<&str> {
        let own = fingerprint_of_a_series(self.series_fingerprint.as_deref());
        own.filter(|_| self.rolled_up_fingerprints.is_empty())
    }
}

/// `shouldCloseIncident` and `shouldCloseAlert` for a check judged on its
/// own: a record the criteria met did not open is resolved when the criteria
/// that opened it resolves its records on its own (an incident, when the
/// template it was opened from does).
pub fn should_close(
    kind: RecordKind,
    record: &OpenRecord,
    templates: &AutoResolveTemplates,
    criteria_id: Option<&str>,
    series_resolved_explicitly: bool,
) -> bool {
    if series_resolved_explicitly && record.series_fingerprint.is_some() {
        return false;
    }
    let Some(created) = record.created_criteria_id.as_deref() else {
        return false;
    };
    if criteria_id == Some(created) {
        return false;
    }
    let Some(resolving) = templates.of(kind).get(created) else {
        return false;
    };
    match (kind, record.created_template_id.as_deref()) {
        (RecordKind::Incident, Some(template)) => resolving
            .iter()
            .any(|resolving| resolving.as_deref() == Some(template)),
        _ => !resolving.is_empty(),
    }
}

fn is_auto_resolve_enabled(
    kind: RecordKind,
    record: &OpenRecord,
    templates: &AutoResolveTemplates,
) -> bool {
    let Some(created) = record.created_criteria_id.as_deref() else {
        return false;
    };
    let Some(resolving) = templates.of(kind).get(created) else {
        return false;
    };
    match (kind, record.created_template_id.as_deref()) {
        (RecordKind::Incident, Some(template)) => resolving
            .iter()
            .any(|resolving| resolving.as_deref() == Some(template)),
        _ => !resolving.is_empty(),
    }
}

/// What a check resolves the monitor's open records with.
#[derive(Debug, Clone, Copy)]
pub struct Resolving<'a> {
    pub monitor_id: Uuid,
    pub project_id: Uuid,
    /// The templates that resolve their records on their own.
    pub templates: &'a AutoResolveTemplates,
    /// The criteria met; none when no criteria was met.
    pub criteria_id: Option<&'a str>,
    /// Why, as the resolutions give it.
    pub root_cause: &'a str,
    /// `isSeriesResolvedExplicitly`: a record of a series resolves only
    /// when the check says so.
    pub series_resolved_explicitly: bool,
    /// The check decides the monitor's status itself: an incident it resolves
    /// does not give the monitor back to operational.
    pub status_is_decided: bool,
}

/// What resolving the monitor's open records did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resolution {
    /// The records it resolved, as they were.
    pub resolved: Vec<OpenRecord>,
    /// The records still open after it, for the criteria's dedupe.
    pub open: Vec<OpenRecord>,
    /// Which of those the check reported recovered, whose criteria resolves nothing on its own.
    pub(crate) left_open: Vec<OpenRecord>,
}

/// A parent monitor whose status keeps this one from opening records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SuppressingParent {
    pub monitor_id: Uuid,
    pub monitor_name: String,
    pub status_name: String,
}

/// `MonitorDependencySuppression.getDependencySuppression`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DependencySuppression {
    pub suppressing_parents: Vec<SuppressingParent>,
    /// The series of a grouped monitor the parents speak for, when those are not all of them.
    pub(crate) only_series: Option<SeriesOfParents>,
}

impl DependencySuppression {
    pub fn is_suppressed(&self) -> bool {
        !self.suppressing_parents.is_empty()
    }

    /// Whether the parents keep the monitor from opening anything
    /// (`MonitorDependencyRule.isWholeMonitorSuppressed`).
    pub(crate) fn is_of_every_series(&self) -> bool {
        self.is_suppressed() && self.only_series.is_none()
    }

    /// Whether nothing is to be opened for the series with `labels`, or for a check that is not
    /// split into series (`MonitorDependencyRule.isSeriesSuppressed`).
    pub(crate) fn speaks_for(&self, labels: Option<&Map<String, Value>>) -> bool {
        let of_some = self.only_series.as_ref().zip(labels);
        self.is_suppressed() && of_some.is_none_or(|(series, labels)| series.include(labels))
    }

    /// `MonitorDependencyRule.buildSuppressionReason`.
    pub fn reason(&self) -> String {
        let parts: Vec<String> = self
            .suppressing_parents
            .iter()
            .map(|parent| format!("\"{}\" is {}", parent.monitor_name, parent.status_name))
            .collect();
        let plural = if parts.len() > 1 { "s" } else { "" };
        format!("parent monitor{plural} {}", parts.join(", "))
    }
}

/// What a met criteria opens its records with.
#[derive(Debug, Clone, Copy)]
pub struct Opening<'a> {
    pub monitor: &'a MonitorIdentity,
    pub monitor_id: Uuid,
    pub project_id: Uuid,
    pub criteria: &'a Map<String, Value>,
    pub root_cause: &'a str,
    /// The check, as its templates read it.
    pub check: &'a Value,
    /// What every record of the evaluation is about beyond its series, read once for all.
    pub resources: &'a MonitorRecordResources<'a>,
}

/// Canonical JSON value with object keys sorted, so [`MonitorRecordResources`] keys a
/// series' resolved resources deterministically regardless of map insertion order.
fn canonicalize_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let sorted: BTreeMap<&str, Value> = map
                .iter()
                .map(|(k, v)| (k.as_str(), canonicalize_value(v)))
                .collect();
            let mut out = Map::with_capacity(sorted.len());
            for (k, v) in sorted {
                out.insert(k.to_owned(), v);
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_value).collect()),
        other => other.clone(),
    }
}

fn series_cache_key(labels: &Map<String, Value>) -> String {
    let canonical = canonicalize_value(&Value::Object(labels.clone()));
    serde_json::to_string(&canonical).unwrap_or_default()
}

/// What the incidents and alerts one evaluation of a monitor opens are about (`MonitorRecordResources`,
/// `MonitorResourceContextUtil.forEvaluation`, `SeriesResourcesOfEvaluation` #10315, #15517):
/// the resources its configuration names, those it was linked to by hand and the network devices
/// it reports on, who owns the network device its step watches, AND the series resources resolved
/// together for the evaluation's breaching series. Each is read once for every incident and alert
/// of the evaluation (#8118): an evaluation that opens nothing reads none of it.
#[derive(Debug, Default)]
pub struct MonitorRecordResources<'a> {
    /// The monitor's steps, as the evaluation read them.
    monitor_steps: Option<&'a Value>,
    configured: OnceCell<ResolvedResources>,
    linked: OnceCell<ResolvedResources>,
    device_owners: OnceCell<Result<NetworkDeviceOwners, Uuid>>,
    /// Pre-resolved resources of breaching series in this evaluation, keyed by canonical
    /// series labels (`SeriesResourcesOfEvaluation.resolved`, #15517).
    series_resolved: Mutex<HashMap<String, ResolvedResources>>,
    /// The exceptions that the texts of the records being opened can place
    /// ([`NamedExceptions`]). Only an Exceptions monitor has some.
    exceptions: Mutex<Vec<Json>>,
}

impl<'a> MonitorRecordResources<'a> {
    /// The record resources of one evaluation of a monitor with these steps.
    pub fn for_evaluation(monitor_steps: Option<&'a Value>) -> Self {
        Self {
            monitor_steps,
            ..Self::default()
        }
    }

    /// Has the records that are opened next say these exceptions.
    pub(crate) fn name_exceptions(&self, exceptions: Vec<Json>) {
        *self.exceptions.lock() = exceptions;
    }

    fn exceptions(&self) -> Vec<Json> {
        self.exceptions.lock().clone()
    }

    /// The monitor's steps, as the evaluation read them.
    pub fn monitor_steps(&self) -> Option<&'a Value> {
        self.monitor_steps
    }

    /// Resolves, together, every non-empty breaching series not yet cached in this evaluation
    /// (`SeriesResourcesOfEvaluation.resolve`, #10315, #15517): one read per resource kind by id
    /// and one by name across the whole pass. A series whose identifiers fail `is_read_together`
    /// (invalid UUID, NUL byte in name, or database endpoint) is left uncached so its record
    /// falls back to a per-series read; a failed batch read logs and leaves every series to fall
    /// back individually without failing the evaluation.
    pub async fn resolve_series(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        monitor_type: &str,
        series_labels: &[&Map<String, Value>],
    ) {
        let mut unresolved: Vec<&Map<String, Value>> = Vec::new();
        let mut keys: Vec<String> = Vec::new();
        {
            let guard = self.series_resolved.lock();
            let mut batch_seen: HashSet<String> = HashSet::new();
            for labels in series_labels {
                if labels.is_empty() {
                    continue;
                }
                let key = series_cache_key(labels);
                if guard.contains_key(&key) || !batch_seen.insert(key.clone()) {
                    continue;
                }
                unresolved.push(*labels);
                keys.push(key);
            }
        }
        if unresolved.is_empty() {
            return;
        }
        match resolve_many_series(pool, project_id, &unresolved, monitor_type).await {
            Ok(resolved_list) => {
                let mut guard = self.series_resolved.lock();
                for (key, resolved) in keys.into_iter().zip(resolved_list) {
                    if let Some(resolved) = resolved {
                        guard.insert(key, resolved);
                    }
                }
            }
            Err(error) => {
                tracing::error!(
                    project_id = %project_id,
                    series_count = unresolved.len(),
                    error = %error,
                    "Could not read the resources of {} series together; each is read on its own as its record is created.",
                    unresolved.len()
                );
            }
        }
    }

    /// Whether a series' resources are already cached in this evaluation without a read of its
    /// own (`SeriesResourcesOfEvaluation.isResolved`).
    pub fn is_series_resolved(&self, labels: &Map<String, Value>) -> bool {
        if labels.is_empty() {
            return true;
        }
        let key = series_cache_key(labels);
        self.series_resolved.lock().contains_key(&key)
    }

    fn series_of(&self, labels: &Map<String, Value>) -> Option<ResolvedResources> {
        let key = series_cache_key(labels);
        self.series_resolved.lock().get(&key).cloned()
    }

    fn cache_series(&self, labels: &Map<String, Value>, resolved: ResolvedResources) {
        let key = series_cache_key(labels);
        self.series_resolved.lock().insert(key, resolved);
    }

    /// What the monitor's configuration names (`getResourceContext`), shared across
    /// maintenance suppression and record creation within a single evaluation.
    pub(crate) async fn resolve_configured(
        &self,
        pool: &PgPool,
        project_id: Uuid,
        monitor_id: Uuid,
        monitor_type: &str,
    ) -> &ResolvedResources {
        self.configured
            .get_or_init(|| async {
                configured_resources(
                    pool,
                    project_id,
                    &monitor_id.to_string(),
                    monitor_type,
                    self.monitor_steps,
                )
                .await
            })
            .await
    }

    /// What the monitor's configuration names (`getResourceContext`).
    async fn configured(&self, pool: &PgPool, opening: &Opening<'_>) -> &ResolvedResources {
        self.resolve_configured(
            pool,
            opening.project_id,
            opening.monitor_id,
            &opening.monitor.monitor_type,
        )
        .await
    }

    /// What the monitor was linked to by hand, and the network devices it reports on
    /// (`getLinkedResources`).
    async fn linked(&self, pool: &PgPool, opening: &Opening<'_>) -> &ResolvedResources {
        self.linked
            .get_or_init(|| async {
                linked_resources(pool, opening.project_id, &opening.monitor_id.to_string()).await
            })
            .await
    }

    /// Who owns the network device the monitor's step watches (`readNetworkDeviceOwners`,
    /// `getDeviceOwnersForMonitor`): the step the check was made for, else the first that
    /// watches one. They own each record too. `Err` is the device, when they could not be read: the
    /// create of each record reads them then.
    async fn device_owners(
        &self,
        pool: &PgPool,
        opening: &Opening<'_>,
    ) -> &Result<NetworkDeviceOwners, Uuid> {
        self.device_owners
            .get_or_init(|| async {
                let step_id = stored_id(opening.check.get("monitorStepId")).unwrap_or_default();
                let device = device_id_for_monitor(self.monitor_steps, &step_id);
                let Ok(device) = Uuid::parse_str(device.trim()) else {
                    return Ok(NetworkDeviceOwners::default());
                };
                let owners = NetworkDeviceOwners::read(pool, opening.project_id, device).await;
                owners.map_err(|error| {
                    tracing::warn!(
                        monitor_id = %opening.monitor_id,
                        network_device_id = %device,
                        %error,
                        "the owners of the network device a monitor watches could not be read: the create of each record it opens reads them"
                    );
                    device
                })
            })
            .await
    }
}

impl Opening<'_> {
    /// The criteria's name as Node's messages write it.
    fn criteria_name(&self) -> String {
        match self.criteria.get("name") {
            None => "undefined".to_string(),
            Some(Value::String(name)) => name.clone(),
            Some(other) => other.to_string(),
        }
    }
}

/// An id as `ObjectID.toString()` gives it: the text, or an `ObjectID`'s value.
fn id_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Object(_) => stored_id(Some(value)),
        Value::Null | Value::Bool(false) => None,
        other => Some(other.to_string()),
    }
}

/// `mergeOwnerIds`: each owner once, as Node hands owners over to a record.
fn owner_ids(template: &Map<String, Value>, key: &str) -> Vec<Value> {
    let mut seen = HashSet::new();
    items(template.get(key))
        .iter()
        .filter_map(id_text)
        .filter(|id| !id.is_empty() && seen.insert(id.clone()))
        .map(|id| json!({"_type": "ObjectID", "value": id}))
        .collect()
}

/// What Node hands a record's create beside the record (`miscDataProps`):
/// its owners (`HandedOverOwners`, merged with those of the network device the
/// monitor watches, or the device when they could not be read) and, for an
/// incident, the monitor's name and the roles its template gives people
/// (`MonitorCreateAdditions`).
fn misc_data_props(
    kind: RecordKind,
    opening: &Opening<'_>,
    template: &Map<String, Value>,
    device_owners: &Result<NetworkDeviceOwners, Uuid>,
    (open_stack_rules, open_stack_notices): (&ScopedRulesMatch, Option<Value>),
) -> Map<String, Value> {
    let mut misc = Map::new();
    let mut users = owner_ids(template, "ownerUserIds");
    let mut teams = owner_ids(template, "ownerTeamIds");
    match device_owners {
        Ok(owners) => {
            users = merge_owner_ids(users, &owners.user_ids);
            teams = merge_owner_ids(teams, &owners.team_ids);
        }
        Err(device) => {
            misc.insert(DEVICE_WITH_OWNERS_UNREAD.to_string(), json!(device));
        }
    }
    if !users.is_empty() || !teams.is_empty() || device_owners.is_err() {
        misc.insert("ownerUsers".to_string(), Value::Array(users));
        misc.insert("ownerTeams".to_string(), Value::Array(teams));
        misc.insert("notifyOwners".to_string(), Value::Bool(true));
    }
    if kind == RecordKind::Incident {
        let member_roles: Vec<Value> = items(template.get("incidentMemberRoles"))
            .iter()
            .filter_map(|role| {
                let user = role
                    .get("userId")
                    .and_then(id_text)
                    .filter(|id| is_uuid(id))?;
                let role = role
                    .get("roleId")
                    .and_then(id_text)
                    .filter(|id| is_uuid(id))?;
                Some(json!({"userId": user, "roleId": role}))
            })
            .collect();
        let has_rules = open_stack_rules.has_anything();
        if !member_roles.is_empty() || open_stack_notices.is_some() || has_rules {
            let mut additions = Map::new();
            if let Some(name) = opening
                .monitor
                .name
                .as_deref()
                .filter(|name| !name.is_empty())
            {
                additions.insert("monitorName".to_string(), json!(name));
            }
            if !member_roles.is_empty() {
                additions.insert("memberRoles".to_string(), Value::Array(member_roles));
            }
            // What the rules on an OpenStack project or domain it reaches add (`openStackRules`).
            if has_rules {
                additions.insert("openStackRules".to_string(), open_stack_rules.to_json());
            }
            // Who is to be told of an incident on an OpenStack part (`openStackNotices`).
            if let Some(notices) = open_stack_notices {
                additions.insert("openStackNotices".to_string(), notices);
            }
            misc.insert(
                "monitorCreateAdditions".to_string(),
                Value::Object(additions),
            );
        }
    } else if open_stack_rules.has_anything() {
        // An alert's: what the rules on an OpenStack project or domain it reaches add.
        let additions = json!({ "openStackRules": open_stack_rules.to_json() });
        misc.insert("monitorCreateAdditions".to_string(), additions);
    }
    misc
}

/// A state as Node reads it for its order.
fn state_row(row: &sqlx::postgres::PgRow) -> Result<StateRow, sqlx::Error> {
    Ok(StateRow {
        id: row.try_get::<Uuid, _>("_id")?.to_string(),
        order: row.try_get::<Option<i16>, _>("order")?.map(f64::from),
        is_created: row.try_get("isCreatedState")?,
        is_acknowledged: row.try_get("isAcknowledgedState")?,
        is_resolved: row.try_get("isResolvedState")?,
    })
}

/// A text column, none when empty (as Node reads `||`).
fn non_empty(row: &sqlx::postgres::PgRow, column: &str) -> Result<Option<String>, sqlx::Error> {
    let text: Option<String> = row.try_get(column)?;
    Ok(text.filter(|text| !text.is_empty()))
}

/// A column of the open records of the monitor `$1`: whether that watches a network device.
pub(crate) const IS_OF_NETWORK_DEVICE: &str = r#"EXISTS (SELECT 1 FROM "Monitor" WHERE "_id" = $1
    AND "monitorType" = 'Network Device') AS "isOfNetworkDevice""#;

/// The series that an open record is about, by the fingerprint that the checks of today give it.
/// The row has [`IS_OF_NETWORK_DEVICE`].
pub(crate) fn series_of_open_record(
    row: &sqlx::postgres::PgRow,
) -> Result<Option<String>, sqlx::Error> {
    let stored = non_empty(row, "seriesFingerprint")?;
    let labels: Option<Value> = row.try_get("seriesLabels")?;
    let is_of_device: bool = row.try_get("isOfNetworkDevice")?;
    let labels = labels.as_ref().and_then(Value::as_object);
    Ok(match (stored, labels.filter(|_| is_of_device)) {
        (Some(stored), Some(labels)) => Some(fingerprint_of_open_part(stored, labels)),
        (stored, _) => stored,
    })
}

fn open_record(row: &sqlx::postgres::PgRow) -> Result<OpenRecord, sqlx::Error> {
    let rolled_up: Option<Value> = row.try_get("rolledUpSeriesFingerprints")?;
    let labels: Option<Value> = row.try_get("seriesLabels")?;
    Ok(OpenRecord {
        named: NamedRecord::of_row(row)?,
        created_criteria_id: non_empty(row, "createdCriteriaId")?,
        created_template_id: non_empty(row, "createdTemplateId")?,
        series_fingerprint: series_of_open_record(row)?,
        series_labels: labels.as_ref().and_then(Value::as_object).cloned(),
        // A JSON column holds whatever was written to it: what is no fingerprint is left out.
        rolled_up_fingerprints: items(rolled_up.as_ref())
            .iter()
            .filter_map(Value::as_str)
            .filter(|series| !series.is_empty())
            .map(str::to_string)
            .collect(),
    })
}

mod named_exceptions;
pub(crate) use named_exceptions::NamedExceptions;

mod cloud_parents;
mod data_alerts;
mod emails;
mod formatting;
mod message;
mod series_pass;
mod series_rollup;
mod store;
mod waiting;

use cloud_parents::SeriesOfParents;
pub(crate) use emails::{EmailRecord, EmailRecords};
use formatting::*;
pub(crate) use message::MessageKey;
use series_pass::fingerprint_of_a_series;
pub(crate) use series_pass::{Opened, OwnRecords, RecordToOpen, SeriesToOpen};
pub(crate) use series_rollup::{name_of_series, MAX_SERIES_RECORDS_PER_EVALUATION};
pub(crate) use store::read_project_states;
pub use store::MonitorRecords;
use waiting::{is_written, NewRecord};
pub(crate) use waiting::{WaitingRecord, WAITING_RECORDS_QUEUE};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_ids_as_node_writes_them() {
        assert_eq!(id_text(&json!("a")), Some("a".to_string()));
        assert_eq!(
            id_text(&json!({"_type": "ObjectID", "value": "b"})),
            Some("b".to_string())
        );
        assert_eq!(id_text(&Value::Null), None);
        assert_eq!(id_text(&json!(false)), None);
        assert_eq!(id_text(&json!(5)), Some("5".to_string()));
        assert!(is_uuid("6A0F1C2E-3d4a-4b5c-8d6e-7f8091a2b3c4"));
        assert!(!is_uuid("6a0f1c2e3d4a4b5c8d6e7f8091a2b3c4"));
        assert!(!is_uuid("6a0f1c2e-3d4a-4b5c-8d6e-7f8091a2b3cg"));
    }

    #[test]
    fn says_which_parents_suppress() {
        let parent = |name: &str| SuppressingParent {
            monitor_id: Uuid::nil(),
            monitor_name: name.to_string(),
            status_name: "Offline".to_string(),
        };
        let one = DependencySuppression {
            suppressing_parents: vec![parent("Database")],
            ..DependencySuppression::default()
        };
        assert_eq!(one.reason(), "parent monitor \"Database\" is Offline");
        let two = DependencySuppression {
            suppressing_parents: vec![parent("Database"), parent("Cache")],
            ..DependencySuppression::default()
        };
        assert_eq!(
            two.reason(),
            "parent monitors \"Database\" is Offline, \"Cache\" is Offline"
        );
        assert!(!DependencySuppression::default().is_suppressed());
    }

    #[tokio::test]
    async fn prefetch_series_tolerates_closed_pool_error() {
        if let Ok(closed_pool) = sqlx::postgres::PgPoolOptions::new()
            .max_connections(1)
            .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/nonexistent")
        {
            closed_pool.close().await;
            let resources = MonitorRecordResources::for_evaluation(None);
            let mut labels = Map::new();
            labels.insert("resource.host.name".to_string(), json!("web-1"));
            resources
                .resolve_series(&closed_pool, Uuid::new_v4(), "Server", &[&labels])
                .await;
            assert!(!resources.is_series_resolved(&labels));
            assert!(resources.is_series_resolved(&Map::new()));
        }
    }
}
