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
use crate::evaluation_summary::OnCallPageTiming;
use crate::evidence_redaction::to_stored_check;
use crate::grouping::{IncomingRequestRecoveries, WHOLE_MONITOR_FINGERPRINT};
use crate::incident_lifecycle::{escalation_delay, IncidentLifecycles};
use crate::incoming_request::to_storable_json;
use crate::json::{is_uuid, items, truthy};
use crate::record_text::{
    build_series_debug_commands, js_trim, render_markdown, render_title, storage_map,
    title_storage_map, Json, MonitorIdentity,
};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use data_encoding::HEXLOWER;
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
use ou_markdown::OPENSTACK_REACH_HEADING;
use ou_workers::monitor_resources::{
    configured_resources, device_id_for_monitor, linked_resources, resolve_many_series,
    series_resources, ResolvedResources, ResourceKind,
};
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;
use tokio::sync::OnceCell;
use uuid::Uuid;

/// How many open records Node reads of a monitor (`LIMIT_PER_PROJECT`).
const OPEN_RECORDS_READ: i64 = 10_000;

/// Maximum incidents (and separately alerts) one Incoming Email monitor may
/// open from individual emails per hour (`IncomingEmailOpenForEveryEmail.MAX_OPENED_FROM_EMAILS_PER_HOUR`).
pub const MAX_OPENED_FROM_EMAILS_PER_HOUR: i64 = 60;

/// Stored monitor evidence attached to a newly opened incident or alert
/// (`createdStateLog`, `monitorSummary`, `evaluationDetails`, `telemetryQuery`,
/// `rolledUpSeriesFingerprints`).
#[derive(Debug, Clone)]
pub struct RecordEvidence<'a> {
    pub incident_lifecycles: Option<&'a IncidentLifecycles>,
    pub keep_response_content: bool,
    pub configured_destination: Option<&'a str>,
    pub monitor_summary: Option<Value>,
    pub evaluation_details: Option<Value>,
    pub telemetry_query: Option<Value>,
    pub rolled_up_fingerprints: Option<Vec<String>>,
    pub probe_name: Option<&'a str>,
}

impl Default for RecordEvidence<'_> {
    fn default() -> Self {
        Self {
            incident_lifecycles: None,
            keep_response_content: true,
            configured_destination: None,
            monitor_summary: None,
            evaluation_details: None,
            telemetry_query: None,
            rolled_up_fingerprints: None,
            probe_name: None,
        }
    }
}

/// An incident or an alert, with the names Node gives its tables and texts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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

    const fn noun(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
        }
    }

    const fn templates_key(self) -> &'static str {
        match self {
            Self::Incident => "incidents",
            Self::Alert => "alerts",
        }
    }

    const fn creates_key(self) -> &'static str {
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

/// Node's list order (`compareListOrderItems`): by number, a row without one
/// last, then by id (Node reads no creation time with the states).
fn list_order(a: &StateRow, b: &StateRow) -> Ordering {
    match (a.order, b.order) {
        (Some(a_order), Some(b_order)) if a_order != b_order => {
            a_order.partial_cmp(&b_order).unwrap_or(Ordering::Equal)
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        _ => a.id.cmp(&b.id),
    }
}

/// A project's resolved state and the states that are not resolved, as
/// Node's `ResolvedStateUtil` tells them apart: the resolved state is the
/// topmost one flagged resolved, and every state at or below it is resolved.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProjectStates {
    pub resolved: Option<String>,
    pub unresolved: Vec<String>,
}

impl ProjectStates {
    pub fn of(rows: &[StateRow]) -> Self {
        let mut sorted: Vec<&StateRow> = rows.iter().collect();
        sorted.sort_by(|a, b| list_order(a, b));
        let resolved_row = sorted.into_iter().find(|row| row.is_resolved);
        let resolved_order = resolved_row.and_then(|row| row.order);
        let is_resolved = |row: &StateRow| {
            row.is_resolved
                || matches!((row.order, resolved_order), (Some(order), Some(resolved)) if order >= resolved)
        };
        Self {
            resolved: resolved_row.map(|row| row.id.clone()),
            unresolved: rows
                .iter()
                .filter(|row| !is_resolved(row) && !row.id.is_empty())
                .map(|row| row.id.clone())
                .collect(),
        }
    }
}

/// Every criteria of every step (`MonitorAutoResolveTemplates.getCriteriaInstances`).
pub fn criteria_of_steps(steps: &Value) -> Vec<&Map<String, Value>> {
    items(steps.pointer("/value/monitorStepsInstanceArray"))
        .iter()
        .flat_map(|step| {
            items(step.pointer("/value/monitorCriteria/value/monitorCriteriaInstanceArray"))
        })
        .filter_map(|criteria| criteria.get("value").and_then(Value::as_object))
        .collect()
}

/// The templates each criteria resolves its records with when it is no
/// longer met (`MonitorAutoResolveTemplates.fromCriteriaInstances`): by
/// criteria, the ids of its templates set to resolve on their own.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AutoResolveTemplates {
    pub incidents: HashMap<String, Vec<Option<String>>>,
    pub alerts: HashMap<String, Vec<Option<String>>>,
    pub lifecycles: IncidentLifecycles,
}

impl AutoResolveTemplates {
    pub fn of_steps(steps: &Value) -> Self {
        let mut templates = Self {
            lifecycles: IncidentLifecycles::of_steps(steps),
            ..Self::default()
        };
        for criteria in criteria_of_steps(steps) {
            let Some(criteria_id) = stored_id(criteria.get("id")) else {
                continue;
            };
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

/// An incident or alert of the monitor that is not resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenRecord {
    pub id: Uuid,
    /// The criteria and the template it was opened for (empty as none).
    pub created_criteria_id: Option<String>,
    pub created_template_id: Option<String>,
    pub series_fingerprint: Option<String>,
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
    if kind == RecordKind::Incident
        && criteria_id.is_some_and(|id| templates.lifecycles.keeps_open(record, id))
    {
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
}

/// What resolving the monitor's open records did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Resolution {
    pub resolved: Vec<Uuid>,
    /// The records still open after it, for the criteria's dedupe.
    pub open: Vec<OpenRecord>,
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
}

impl DependencySuppression {
    pub fn is_suppressed(&self) -> bool {
        !self.suppressing_parents.is_empty()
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
    device_owners: OnceCell<(Vec<Uuid>, Vec<Uuid>)>,
    /// Pre-resolved resources of breaching series in this evaluation, keyed by canonical
    /// series labels (`SeriesResourcesOfEvaluation.resolved`, #15517).
    series_resolved: Mutex<HashMap<String, ResolvedResources>>,
}

impl<'a> MonitorRecordResources<'a> {
    /// The record resources of one evaluation of a monitor with these steps.
    pub fn for_evaluation(monitor_steps: Option<&'a Value>) -> Self {
        Self {
            monitor_steps,
            ..Self::default()
        }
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

    /// What the monitor's configuration names (`getResourceContext`).
    async fn configured(&self, pool: &PgPool, opening: &Opening<'_>) -> &ResolvedResources {
        self.configured
            .get_or_init(|| async {
                configured_resources(
                    pool,
                    opening.project_id,
                    &opening.monitor_id.to_string(),
                    &opening.monitor.monitor_type,
                    self.monitor_steps,
                )
                .await
            })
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
    /// watches one. Its users and teams, merged into each record's owners.
    async fn device_owners(
        &self,
        records: &MonitorRecords,
        opening: &Opening<'_>,
    ) -> &(Vec<Uuid>, Vec<Uuid>) {
        self.device_owners
            .get_or_init(|| async {
                let step_id = stored_id(opening.check.get("monitorStepId")).unwrap_or_default();
                let device = device_id_for_monitor(self.monitor_steps, &step_id);
                match Uuid::parse_str(device.trim()) {
                    Ok(device) => {
                        records
                            .resolve_network_device_owners(opening.project_id, &[device])
                            .await
                    }
                    Err(_) => (Vec::new(), Vec::new()),
                }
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
/// its owners (`HandedOverOwners`, merged with any extra owner user/team IDs
/// inherited from linked resources such as `NetworkDevice`) and, for an
/// incident, the monitor's name and the roles its template gives people
/// (`MonitorCreateAdditions`).
fn misc_data_props(
    kind: RecordKind,
    opening: &Opening<'_>,
    template: &Map<String, Value>,
    extra_owner_user_ids: &[Uuid],
    extra_owner_team_ids: &[Uuid],
    (open_stack_rules, open_stack_notices): (&ScopedRulesMatch, Option<Value>),
) -> Map<String, Value> {
    let mut misc = Map::new();
    let users = merge_owner_ids(owner_ids(template, "ownerUserIds"), extra_owner_user_ids);
    let teams = merge_owner_ids(owner_ids(template, "ownerTeamIds"), extra_owner_team_ids);
    if !users.is_empty() || !teams.is_empty() {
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

fn open_record(row: &sqlx::postgres::PgRow) -> Result<OpenRecord, sqlx::Error> {
    Ok(OpenRecord {
        id: row.try_get("_id")?,
        created_criteria_id: non_empty(row, "createdCriteriaId")?,
        created_template_id: non_empty(row, "createdTemplateId")?,
        series_fingerprint: non_empty(row, "seriesFingerprint")?,
    })
}

/// Reads and writes a monitor's incidents and alerts.
#[derive(Clone)]
pub struct MonitorRecords {
    pool: PgPool,
    service: Arc<PgService>,
    clickhouse: Option<ClickHouseClient>,
    incidents_disabled: bool,
    alerts_disabled: bool,
    run_feed: OnCallRunFeedRelay,
}

impl std::fmt::Debug for MonitorRecords {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MonitorRecords")
            .field("incidents_disabled", &self.incidents_disabled)
            .field("alerts_disabled", &self.alerts_disabled)
            .finish_non_exhaustive()
    }
}

impl MonitorRecords {
    /// Records an activation milestone through the shared `PgService` (`#14805`).
    pub fn reach_milestone_in_background(
        &self,
        project_id: impl Into<String>,
        milestone: ActivationMilestone,
        reached_at: Option<DateTime<Utc>>,
    ) {
        self.service
            .reach_milestone_in_background(project_id, milestone, reached_at);
    }

    /// Reads from `pool`, writes through `service`, and opens none of a kind
    /// its `DISABLE_AUTOMATIC_*_CREATION` switch in `env` turns off.
    pub fn new(pool: PgPool, service: Arc<PgService>, env: &EnvSource) -> Self {
        let mut warnings: Vec<ConfigWarning> = Vec::new();
        let mut switch =
            |kind: RecordKind| env.parse_switch(kind.disabling_env(), false, false, &mut warnings);
        let incidents_disabled = switch(RecordKind::Incident);
        let alerts_disabled = switch(RecordKind::Alert);
        for warning in warnings {
            tracing::warn!("{}", warning.message);
        }
        Self {
            pool,
            service,
            clickhouse: None,
            incidents_disabled,
            alerts_disabled,
            run_feed: OnCallRunFeedRelay::default(),
        }
    }

    /// Reads ClickHouse metrics for OpenStack alert context (busiest instances on a hypervisor).
    #[must_use]
    pub fn with_clickhouse(mut self, clickhouse: ClickHouseClient) -> Self {
        self.clickhouse = Some(clickhouse);
        self
    }

    /// Relays on-call run starts written by the take-over path into `ou-domain-incidents`'
    /// record feed (`OnCallDutyPolicyExecutionLogService.onCreateSuccess` / `recoverWaitingFeedEntry`).
    #[must_use]
    pub fn with_run_feed(mut self, run_feed: OnCallRunFeedRelay) -> Self {
        self.run_feed = run_feed;
        self
    }

    /// `data` created in `table_name` through the shared service, as Node's
    /// services create it for OneUptime itself (`isRoot`).
    async fn create(
        &self,
        table_name: &str,
        data: PgRow,
        misc: Map<String, Value>,
    ) -> Result<PgRow, DbError> {
        let table = find_table(table_name).ok_or(DbError::NotFound(table_name.to_string()))?;
        let mut create = CreateBy::new(data, InteractionProps::root());
        create.misc_data_props = misc;
        Ok(self.service.create_with(table, create).await?.record)
    }

    fn is_disabled(&self, kind: RecordKind) -> bool {
        match kind {
            RecordKind::Incident => self.incidents_disabled,
            RecordKind::Alert => self.alerts_disabled,
        }
    }

    /// The project's states of `kind`, read as Node reads them (archived ones too).
    pub async fn project_states(
        &self,
        kind: RecordKind,
        project_id: Uuid,
    ) -> Result<ProjectStates, RecordsError> {
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id", "order", "isCreatedState", "isAcknowledgedState", "isResolvedState"
               FROM "{}" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            kind.state_table()
        )))
        .bind(project_id)
        .fetch_all(&self.pool)
        .await?;
        let rows: Result<Vec<StateRow>, sqlx::Error> = rows.iter().map(state_row).collect();
        Ok(ProjectStates::of(&rows?))
    }

    /// The monitor's records of `kind` in a state that is not resolved, the
    /// newest first.
    pub async fn open_records(
        &self,
        kind: RecordKind,
        monitor_id: Uuid,
        unresolved: &[String],
    ) -> Result<Vec<OpenRecord>, RecordsError> {
        let unresolved: Vec<Uuid> = unresolved
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        let (template, of_monitor) = match kind {
            RecordKind::Incident => (
                r#"r."createdIncidentTemplateId""#,
                r#"EXISTS (SELECT 1 FROM "IncidentMonitor" m WHERE m."incidentId" = r."_id" AND m."monitorId" = $1)"#,
            ),
            RecordKind::Alert => (r#"NULL::varchar"#, r#"r."monitorId" = $1"#),
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT r."_id", r."createdCriteriaId", {template} AS "createdTemplateId", r."seriesFingerprint"
               FROM "{table}" r
               WHERE {of_monitor} AND r."{state}" = ANY($2) AND r."deletedAt" IS NULL
               ORDER BY r."createdAt" DESC LIMIT $3"#,
            table = kind.table(),
            state = kind.current_state_column(),
        )))
        .bind(monitor_id)
        .bind(unresolved)
        .bind(OPEN_RECORDS_READ)
        .fetch_all(&self.pool)
        .await?;
        let records: Result<Vec<OpenRecord>, sqlx::Error> = rows.iter().map(open_record).collect();
        Ok(records?)
    }

    /// `checkOpen*AndCloseIfResolved`: resolves the monitor's open records of
    /// `kind` that the criteria met no longer holds open.
    pub async fn resolve_open(
        &self,
        kind: RecordKind,
        resolving: Resolving<'_>,
    ) -> Result<Resolution, RecordsError> {
        self.resolve_open_with_log(kind, resolving, None).await
    }

    /// Resolves open records of `kind`, writing `state_change_log` onto each
    /// created `IncidentStateTimeline` / `AlertStateTimeline` row when supplied.
    pub async fn resolve_open_with_log(
        &self,
        kind: RecordKind,
        resolving: Resolving<'_>,
        state_change_log: Option<&Value>,
    ) -> Result<Resolution, RecordsError> {
        let states = self.project_states(kind, resolving.project_id).await?;
        let mut resolution = Resolution::default();
        let open = self
            .open_records(kind, resolving.monitor_id, &states.unresolved)
            .await?;
        for record in open {
            if !should_close(
                kind,
                &record,
                resolving.templates,
                resolving.criteria_id,
                resolving.series_resolved_explicitly,
            ) {
                resolution.open.push(record);
                continue;
            }
            let resolved = states
                .resolved
                .as_deref()
                .ok_or(RecordsError::NoResolvedState)?;
            self.resolve_one(kind, record.id, resolving, resolved, state_change_log)
                .await?;
            resolution.resolved.push(record.id);
        }
        Ok(resolution)
    }

    /// Resolves open records matching recovered grouping keys (`IncomingRequestRecoveries`)
    /// for a grouped Incoming Request monitor.
    pub async fn resolve_grouped_recoveries(
        &self,
        kind: RecordKind,
        resolving: Resolving<'_>,
        recoveries: &IncomingRequestRecoveries,
    ) -> Result<Resolution, RecordsError> {
        self.resolve_grouped_recoveries_with_log(kind, resolving, recoveries, None)
            .await
    }

    /// Resolves open records matching recovered grouping keys, attaching `state_change_log`.
    pub async fn resolve_grouped_recoveries_with_log(
        &self,
        kind: RecordKind,
        resolving: Resolving<'_>,
        recoveries: &IncomingRequestRecoveries,
        state_change_log: Option<&Value>,
    ) -> Result<Resolution, RecordsError> {
        let states = self.project_states(kind, resolving.project_id).await?;
        let mut resolution = Resolution::default();
        let open = self
            .open_records(kind, resolving.monitor_id, &states.unresolved)
            .await?;
        for record in open {
            let should_resolve = match (
                record.created_criteria_id.as_deref(),
                record.series_fingerprint.as_deref(),
            ) {
                (Some(cid), Some(fp)) => {
                    let recovered_for_criteria = recoveries
                        .fingerprints_by_criteria_id
                        .get(cid)
                        .is_some_and(|list| list.iter().any(|r| r == fp));
                    recovered_for_criteria
                        && is_auto_resolve_enabled(kind, &record, resolving.templates)
                }
                (Some(cid), None) => {
                    let whole_recovered = recoveries
                        .whole_monitor_criteria_ids
                        .iter()
                        .any(|r| r == cid);
                    whole_recovered && is_auto_resolve_enabled(kind, &record, resolving.templates)
                }
                _ => false,
            };
            if !should_resolve {
                resolution.open.push(record);
                continue;
            }
            let resolved = states
                .resolved
                .as_deref()
                .ok_or(RecordsError::NoResolvedState)?;
            self.resolve_one(kind, record.id, resolving, resolved, state_change_log)
                .await?;
            resolution.resolved.push(record.id);
        }
        Ok(resolution)
    }

    /// Reads open records of `kind` without resolving anything (used for event-only checks
    /// such as SNMP traps where deduplication applies but non-matching traps must never resolve
    /// existing incidents or alerts).
    pub async fn load_open_without_resolving(
        &self,
        kind: RecordKind,
        project_id: Uuid,
        monitor_id: Uuid,
    ) -> Result<Resolution, RecordsError> {
        let states = self.project_states(kind, project_id).await?;
        let open = self
            .open_records(kind, monitor_id, &states.unresolved)
            .await?;
        Ok(Resolution {
            resolved: Vec::new(),
            open,
        })
    }

    /// Per-series auto-resolution (`#14430` Server `*` disks, `#14431` grouped Metrics/Infra/Logs/Traces):
    /// resolves open records whose `(createdCriteriaId, seriesFingerprint)` is no longer breaching
    /// (or, when `explicit_resolved_only` is `Some`, ONLY those explicitly listed as resolved),
    /// while leaving still-breaching peer series untouched.
    pub async fn resolve_open_per_series(
        &self,
        kind: RecordKind,
        resolving: Resolving<'_>,
        evaluated_criteria_ids: &HashSet<String>,
        breaching_by_criteria_id: &HashMap<String, HashSet<String>>,
        explicit_resolved_only: Option<&HashSet<String>>,
    ) -> Result<Resolution, RecordsError> {
        self.resolve_open_per_series_with_log(
            kind,
            resolving,
            evaluated_criteria_ids,
            breaching_by_criteria_id,
            explicit_resolved_only,
            None,
        )
        .await
    }

    /// Per-series auto-resolution attaching `state_change_log` to each timeline entry.
    pub async fn resolve_open_per_series_with_log(
        &self,
        kind: RecordKind,
        resolving: Resolving<'_>,
        evaluated_criteria_ids: &HashSet<String>,
        breaching_by_criteria_id: &HashMap<String, HashSet<String>>,
        explicit_resolved_only: Option<&HashSet<String>>,
        state_change_log: Option<&Value>,
    ) -> Result<Resolution, RecordsError> {
        let states = self.project_states(kind, resolving.project_id).await?;
        let mut resolution = Resolution::default();
        let open = self
            .open_records(kind, resolving.monitor_id, &states.unresolved)
            .await?;
        for record in open {
            let should_resolve = if let Some(explicit_fps) = explicit_resolved_only {
                let fp_matches = record
                    .series_fingerprint
                    .as_deref()
                    .is_some_and(|fp| explicit_fps.contains(fp));
                fp_matches && is_auto_resolve_enabled(kind, &record, resolving.templates)
            } else if let Some(cid) = record.created_criteria_id.as_deref() {
                let fp = record
                    .series_fingerprint
                    .as_deref()
                    .unwrap_or(WHOLE_MONITOR_FINGERPRINT);
                let still_breaching = breaching_by_criteria_id
                    .get(cid)
                    .is_some_and(|fps| fps.contains(fp));
                !still_breaching
                    && evaluated_criteria_ids.contains(cid)
                    && is_auto_resolve_enabled(kind, &record, resolving.templates)
            } else {
                false
            };

            if !should_resolve {
                resolution.open.push(record);
                continue;
            }
            let resolved = states
                .resolved
                .as_deref()
                .ok_or(RecordsError::NoResolvedState)?;
            self.resolve_one(kind, record.id, resolving, resolved, state_change_log)
                .await?;
            resolution.resolved.push(record.id);
        }
        Ok(resolution)
    }

    /// `resolveOpen*`: the record moves to the project's resolved state.
    async fn resolve_one(
        &self,
        kind: RecordKind,
        record_id: Uuid,
        resolving: Resolving<'_>,
        resolved_state: &str,
        state_change_log: Option<&Value>,
    ) -> Result<(), RecordsError> {
        let root_cause = resolving.root_cause;
        let mut data = Map::new();
        data.insert(kind.timeline_record_column().to_string(), json!(record_id));
        data.insert(
            kind.timeline_state_column().to_string(),
            json!(resolved_state),
        );
        data.insert("projectId".to_string(), json!(resolving.project_id));
        if !root_cause.is_empty() {
            data.insert(
                "rootCause".to_string(),
                json!(format!("{}{root_cause}", kind.resolved_prefix())),
            );
        }
        if let Some(log) = state_change_log.filter(|v| v.is_object()) {
            data.insert(
                "stateChangeLog".to_string(),
                to_storable_json(&strip_screenshots_from_state_log(log.clone())),
            );
        }
        match self.create(kind.timeline_table(), data, Map::new()).await {
            Ok(_) => Ok(()),
            Err(DbError::BadData(message)) if message == kind.same_state_message() => {
                let noun = kind.table();
                tracing::debug!(
                    "{record_id} - {noun} already in resolved state; skipping duplicate state timeline (concurrent race)."
                );
                Ok(())
            }
            Err(error) => Err(error.into()),
        }
    }

    /// `criteriaMetCreate*AndUpdateMonitorStatus`: opens a record of `kind`
    /// for each of the met criteria's templates that has none open (`open`:
    /// the records still open once resolved), unless the criteria opens
    /// none, the switch turns them off or a parent monitor suppresses them.
    /// A template that fails is skipped, as Node skips it.
    pub async fn open_for_criteria(
        &self,
        kind: RecordKind,
        opening: Opening<'_>,
        open: &[OpenRecord],
        suppression: &DependencySuppression,
    ) -> Vec<Uuid> {
        self.open_for_criteria_with_fingerprint(kind, opening, open, suppression, None, None)
            .await
    }

    /// Opens a record of `kind` for each template of `opening.criteria`, optionally
    /// scoped to a grouping `series_fingerprint` and template `series_labels`.
    pub async fn open_for_criteria_with_fingerprint(
        &self,
        kind: RecordKind,
        opening: Opening<'_>,
        open: &[OpenRecord],
        suppression: &DependencySuppression,
        series_fingerprint: Option<&str>,
        series_labels: Option<&Map<String, Value>>,
    ) -> Vec<Uuid> {
        self.open_for_criteria_with_series(
            kind,
            opening,
            open,
            suppression,
            series_fingerprint,
            series_labels,
            None,
        )
        .await
    }

    /// Opens a record of `kind` for each template of `opening.criteria`, scoped to a
    /// `series_fingerprint`, `series_labels`, and optional `series_context`.
    #[allow(clippy::too_many_arguments)]
    pub async fn open_for_criteria_with_series(
        &self,
        kind: RecordKind,
        opening: Opening<'_>,
        open: &[OpenRecord],
        suppression: &DependencySuppression,
        series_fingerprint: Option<&str>,
        series_labels: Option<&Map<String, Value>>,
        series_context: Option<&Map<String, Value>>,
    ) -> Vec<Uuid> {
        self.open_for_criteria_with_evidence(
            kind,
            opening,
            open,
            suppression,
            series_fingerprint,
            series_labels,
            series_context,
            None,
        )
        .await
    }

    /// Whether [`Self::open_for_criteria_with_evidence`] would attempt to create at least one
    /// new record of `kind` for `(criteria, series_fingerprint)` given `open` and `suppression`
    /// (Node's `getLabelsOfSeriesToOpen`, #10315, #15517). Used before a grouped create pass so
    /// batch series resource resolution reads only the series that will actually open a record.
    pub fn would_open_for_criteria(
        &self,
        kind: RecordKind,
        criteria: &Map<String, Value>,
        open: &[OpenRecord],
        suppression: &DependencySuppression,
        series_fingerprint: Option<&str>,
    ) -> bool {
        if !truthy(criteria.get(kind.creates_key()))
            || self.is_disabled(kind)
            || suppression.is_suppressed()
        {
            return false;
        }
        let criteria_id = stored_id(criteria.get("id"));
        let normalized_fp = series_fingerprint
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != WHOLE_MONITOR_FINGERPRINT);
        let of_criteria: Vec<&OpenRecord> = open
            .iter()
            .filter(|record| {
                record.created_criteria_id == criteria_id
                    && record.series_fingerprint.as_deref().filter(|s| {
                        let t = s.trim();
                        !t.is_empty() && t != WHOLE_MONITOR_FINGERPRINT
                    }) == normalized_fp
            })
            .collect();
        items(criteria.get(kind.templates_key()))
            .iter()
            .any(|template| {
                let template_id = template
                    .get("id")
                    .and_then(id_text)
                    .filter(|id| !id.is_empty());
                let is_open = match kind {
                    RecordKind::Incident => of_criteria.iter().any(|record| {
                        record.created_template_id.is_none()
                            || record.created_template_id == template_id
                    }),
                    RecordKind::Alert => !of_criteria.is_empty(),
                };
                !is_open
            })
    }

    /// Opens a record of `kind` for each template of `opening.criteria`, attaching
    /// full monitor evidence (`createdStateLog`, `monitorSummary`, `evaluationDetails`,
    /// `telemetryQuery`, `rolledUpSeriesFingerprints`), affected resources, and
    /// network device owners (`#14433`).
    #[allow(clippy::too_many_arguments)]
    pub async fn open_for_criteria_with_evidence(
        &self,
        kind: RecordKind,
        opening: Opening<'_>,
        open: &[OpenRecord],
        suppression: &DependencySuppression,
        series_fingerprint: Option<&str>,
        series_labels: Option<&Map<String, Value>>,
        series_context: Option<&Map<String, Value>>,
        evidence: Option<&RecordEvidence<'_>>,
    ) -> Vec<Uuid> {
        let monitor_id = opening.monitor_id;
        let noun = kind.noun();
        if !truthy(opening.criteria.get(kind.creates_key())) || self.is_disabled(kind) {
            return Vec::new();
        }
        if suppression.is_suppressed() {
            let reason = suppression.reason();
            tracing::debug!("{monitor_id} - Skipping {noun} creation: {reason}.");
            return Vec::new();
        }
        let criteria_id = stored_id(opening.criteria.get("id"));
        let normalized_fp = series_fingerprint
            .map(str::trim)
            .filter(|s| !s.is_empty() && *s != WHOLE_MONITOR_FINGERPRINT);
        let of_criteria: Vec<&OpenRecord> = open
            .iter()
            .filter(|record| {
                record.created_criteria_id == criteria_id
                    && record.series_fingerprint.as_deref().filter(|s| {
                        let t = s.trim();
                        !t.is_empty() && t != WHOLE_MONITOR_FINGERPRINT
                    }) == normalized_fp
            })
            .collect();
        let mut opened = Vec::new();
        let lifecycles = evidence
            .and_then(|e| e.incident_lifecycles)
            .filter(|_| kind == RecordKind::Incident && normalized_fp.is_none());
        let mut handled_lifecycles = HashSet::new();
        for template in items(opening.criteria.get(kind.templates_key())) {
            let template_id = template
                .get("id")
                .and_then(id_text)
                .filter(|id| !id.is_empty());
            let lifecycle_key = lifecycles
                .and_then(|links| links.key(criteria_id.as_deref()?, template_id.as_deref()?));
            if let Some(key) = lifecycle_key {
                if !handled_lifecycles.insert(key) {
                    continue;
                }
            }
            let linked = lifecycle_key.and_then(|key| {
                open.iter().find(|record| {
                    lifecycles.and_then(|links| links.record_key(record)) == Some(key)
                })
            });
            let existing = linked.or_else(|| {
                of_criteria.iter().copied().find(|record| {
                    record.created_template_id.is_none()
                        || record.created_template_id == template_id
                })
            });
            let is_open = match kind {
                RecordKind::Incident => existing.is_some(),
                RecordKind::Alert => !of_criteria.is_empty(),
            };
            if let Some(record) =
                existing.filter(|_| kind == RecordKind::Incident && normalized_fp.is_none())
            {
                if let Some(action) = template.as_object().filter(|_| {
                    linked.is_some()
                        || (record.created_template_id == template_id
                            && template_id.is_some()
                            && evidence.is_none_or(|e| e.incident_lifecycles.is_some())
                            && opening.monitor.monitor_type != "Incoming Email")
                }) {
                    if let Err(error) = self
                        .update_incident_severity(&opening, record.id, action, linked.is_some())
                        .await
                    {
                        tracing::error!(
                            "{monitor_id} - Failed to update incident severity: {error}"
                        );
                    }
                }
                continue;
            }
            if is_open {
                continue;
            }
            let Some(template) = template.as_object() else {
                tracing::error!("{monitor_id} - Failed to create {noun}.");
                continue;
            };
            match self
                .open_one(
                    kind,
                    &opening,
                    template,
                    criteria_id.as_deref(),
                    template_id,
                    normalized_fp,
                    series_labels,
                    series_context,
                    evidence,
                )
                .await
            {
                Ok(Some(id)) => opened.push(id),
                Ok(None) => {}
                Err(error) => {
                    tracing::error!("{monitor_id} - Failed to create {noun}.");
                    tracing::error!("{error}");
                }
            }
        }
        opened
    }

    /// Use the shared update so feeds, on-call rules and owner notifications still run.
    async fn update_incident_severity(
        &self,
        opening: &Opening<'_>,
        incident_id: Uuid,
        action: &Map<String, Value>,
        linked: bool,
    ) -> Result<(), RecordsError> {
        let initial =
            stored_id(action.get("incidentSeverityId")).and_then(|id| Uuid::parse_str(&id).ok());
        let target = if linked {
            self.severity(RecordKind::Incident, opening, action).await?
        } else {
            stored_id(action.get("escalationSeverityId")).and_then(|id| Uuid::parse_str(&id).ok())
        };
        let Some(target) = target else { return Ok(()) };
        let row = sqlx::query(r#"SELECT i."incidentSeverityId", i."currentIncidentStateId", i."createdAt"
            FROM "Incident" i JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
            WHERE i."_id" = $1 AND i."projectId" = $2 AND i."deletedAt" IS NULL AND s."deletedAt" IS NULL"#)
            .bind(incident_id).bind(opening.project_id).fetch_optional(&self.pool).await?;
        let Some(row) = row else { return Ok(()) };
        let current: Option<Uuid> = row.try_get("incidentSeverityId")?;
        let state: Option<Uuid> = row.try_get("currentIncidentStateId")?;
        let states = self
            .project_states(RecordKind::Incident, opening.project_id)
            .await?;
        if current == Some(target)
            || !state.is_some_and(|id| states.unresolved.contains(&id.to_string()))
        {
            return Ok(());
        }
        if !linked {
            let Some(delay) = escalation_delay(action) else {
                return Ok(());
            };
            let Some(due_before) =
                Utc::now().checked_sub_signed(ChronoDuration::milliseconds(delay))
            else {
                return Ok(());
            };
            let created: DateTime<Utc> = row.try_get("createdAt")?;
            if current != initial || created > due_before {
                return Ok(());
            }
            let status = sqlx::query(r#"SELECT t."startsAt", COALESCE(s."isOfflineState", false) AS "offline"
                FROM "MonitorStatusTimeline" t JOIN "MonitorStatus" s ON s."_id" = t."monitorStatusId"
                WHERE t."monitorId" = $1 AND t."projectId" = $2 AND t."deletedAt" IS NULL AND s."deletedAt" IS NULL
                ORDER BY t."startsAt" DESC LIMIT 1"#)
                .bind(opening.monitor_id).bind(opening.project_id).fetch_optional(&self.pool).await?;
            let Some(status) = status else { return Ok(()) };
            let is_offline: bool = status.try_get("offline")?;
            let offline_since: Option<DateTime<Utc>> = status.try_get("startsAt")?;
            if !is_offline || !offline_since.is_some_and(|at| at <= due_before) {
                return Ok(());
            }
            let upgrade: bool = sqlx::query_scalar(r#"SELECT EXISTS(SELECT 1 FROM "IncidentSeverity" a, "IncidentSeverity" b
                WHERE a."_id" = $1 AND b."_id" = $2 AND a."projectId" = $3 AND b."projectId" = $3
                AND a."deletedAt" IS NULL AND b."deletedAt" IS NULL AND NOT a."isArchived" AND NOT b."isArchived" AND b."order" < a."order")"#)
                .bind(initial).bind(target).bind(opening.project_id).fetch_one(&self.pool).await?;
            if !upgrade {
                return Ok(());
            }
        }
        let table =
            find_table("Incident").ok_or_else(|| DbError::NotFound("Incident".to_string()))?;
        let query = serde_json::from_value(json!({"_id": incident_id, "projectId": opening.project_id, "incidentSeverityId": current, "currentIncidentStateId": state})).unwrap_or_default();
        let data =
            serde_json::from_value(json!({"incidentSeverityId": target})).unwrap_or_default();
        self.service
            .update_one_by(table, query, data, &InteractionProps::root())
            .await?;
        Ok(())
    }

    /// One template's record; `None` when Node skips it.
    #[allow(clippy::too_many_arguments)]
    async fn open_one(
        &self,
        kind: RecordKind,
        opening: &Opening<'_>,
        template: &Map<String, Value>,
        criteria_id: Option<&str>,
        template_id: Option<String>,
        series_fingerprint: Option<&str>,
        series_labels: Option<&Map<String, Value>>,
        series_context: Option<&Map<String, Value>>,
        evidence: Option<&RecordEvidence<'_>>,
    ) -> Result<Option<Uuid>, RecordsError> {
        let monitor_id = opening.monitor_id;
        let project_id = opening.project_id;
        let noun = kind.noun();
        let criteria_name = opening.criteria_name();
        let mut map = storage_map(opening.monitor, opening.check);
        if let Some(labels) = series_labels {
            inject_series_labels_into_storage_map(&mut map, &opening.monitor.monitor_type, labels);
        }
        if let Some(ctx) = series_context {
            inject_flat_map_into_storage_map(&mut map, ctx);
        }
        let text = |key: &str| template.get(key).and_then(Value::as_str);
        let title_map = title_storage_map(&opening.monitor.monitor_type, &map);
        let title = render_title(text("title").unwrap_or_default(), &title_map);
        if js_trim(&title.text).is_empty() {
            tracing::error!(
                "{monitor_id} - Cannot create {noun}: rendered {noun} title is blank for criteria \"{criteria_name}\". Skipping {noun} creation."
            );
            return Ok(None);
        }
        let description = render_markdown(text("description"), &map);
        let notes = text("remediationNotes")
            .filter(|notes| !notes.is_empty())
            .map(|notes| render_markdown(Some(notes), &map));
        let Some(severity) = self.severity(kind, opening, template).await? else {
            return Ok(None);
        };

        let mut data = Map::new();
        data.insert("title".to_string(), json!(title.text));
        data.insert("description".to_string(), json!(description.text));
        data.insert(kind.severity_column().to_string(), json!(severity));
        match kind {
            RecordKind::Incident => data.insert("monitors".to_string(), json!([monitor_id])),
            RecordKind::Alert => data.insert("monitorId".to_string(), json!(monitor_id)),
        };
        data.insert("projectId".to_string(), json!(project_id));
        data.insert("rootCause".to_string(), json!(opening.root_cause));
        if let Some(criteria_id) = criteria_id {
            data.insert("createdCriteriaId".to_string(), json!(criteria_id));
        }
        if let (RecordKind::Incident, Some(template_id)) = (kind, template_id) {
            data.insert("createdIncidentTemplateId".to_string(), json!(template_id));
        }
        if let Some(fp) = series_fingerprint {
            data.insert("seriesFingerprint".to_string(), json!(fp));
        }
        if let Some(labels) = series_labels.filter(|l| !l.is_empty()) {
            data.insert("seriesLabels".to_string(), Value::Object(labels.clone()));
        }

        // Evidence columns (`#14433`): createdStateLog, monitorSummary, evaluationDetails,
        // telemetryQuery, rolledUpSeriesFingerprints. Populated whenever evaluation evidence
        // is attached (`open_for_criteria_with_evidence`); left absent for legacy fixture calls
        // to `open_for_criteria(..., None)`.
        if let Some(ev) = evidence {
            let stored_check = strip_screenshots_from_state_log(to_stored_check(
                opening.check,
                Some(&opening.monitor.monitor_type),
                ev.configured_destination,
                ev.keep_response_content,
                false,
            ));
            if stored_check.is_object() {
                data.insert(
                    "createdStateLog".to_string(),
                    to_storable_json(&stored_check),
                );
            }
            if let Some(summary) = &ev.monitor_summary {
                if summary.is_object() {
                    data.insert("monitorSummary".to_string(), to_storable_json(summary));
                }
            }
            if let Some(details) = &ev.evaluation_details {
                if details.is_object() {
                    data.insert("evaluationDetails".to_string(), to_storable_json(details));
                }
            }
            if let Some(tq) = &ev.telemetry_query {
                if tq.is_object() {
                    data.insert("telemetryQuery".to_string(), to_storable_json(tq));
                }
            }
            if let Some(rolled_up) = ev
                .rolled_up_fingerprints
                .as_ref()
                .filter(|fps| !fps.is_empty())
            {
                data.insert("rolledUpSeriesFingerprints".to_string(), json!(rolled_up));
            }
        }

        // What the record is about (`SeriesResourceLinker`, `MonitorResourceContext`): what its
        // series' labels name, what the monitor's configuration names and what it was linked
        // to by hand, merged, each once; and the owners of the network device its step watches,
        // beside the template's own.
        let about = self.resources_of(opening, series_labels).await;
        for (resource_kind, ids) in about.non_empty() {
            data.insert(resource_kind.relation().to_string(), json!(ids));
        }
        let (extra_owner_users, extra_owner_teams) =
            opening.resources.device_owners(self, opening).await.clone();

        for (key, relation, table_name, model) in [
            (
                "onCallPolicyIds",
                "onCallDutyPolicies",
                "OnCallDutyPolicy",
                "on-call policy",
            ),
            ("labelIds", "labels", "Label", "label"),
        ] {
            let usable = self
                .usable_ids(kind, opening, template.get(key), table_name, model)
                .await?;
            data.insert(relation.to_string(), json!(usable));
        }
        // What a part of an OpenStack cloud takes with it, and whose that is
        // (`OpenStackAlertContext.describeSeries`), and what the rules on the projects and domains
        // it reaches add (`OpenStackScopedRules`): their labels beside the criteria's, now, so a
        // rule further along that matches on labels sees them; their owners once it exists.
        let open_stack_cloud = about
            .ids(ResourceKind::OpenStackCloud)
            .first()
            .and_then(|id| Uuid::parse_str(id).ok());
        let open_stack_series = describe_series_with_clickhouse(
            &self.pool,
            self.clickhouse.as_ref(),
            project_id,
            open_stack_cloud,
            series_labels,
            opening.resources.monitor_steps(),
        )
        .await;
        if let Some(lines) = open_stack_series
            .as_ref()
            .map(AlertContext::to_markdown)
            .filter(|lines| !lines.is_empty())
        {
            let combined = if description.text.is_empty() {
                format!("{OPENSTACK_REACH_HEADING}\n\n{lines}")
            } else {
                format!(
                    "{}\n\n{OPENSTACK_REACH_HEADING}\n\n{lines}",
                    description.text
                )
            };
            data.insert("description".to_string(), json!(combined));
        }
        let reached = open_stack_series
            .as_ref()
            .map(AlertContext::projects_reached)
            .unwrap_or_default();
        let open_stack_rules = openstack_scoped_rules::read(
            &self.service,
            &self.pool,
            project_id,
            open_stack_cloud,
            &reached,
        )
        .await;
        openstack_scoped_rules::add_labels(&mut data, &open_stack_rules);
        data.insert("isCreatedAutomatically".to_string(), json!(true));
        if let (RecordKind::Incident, Some(shown)) =
            (kind, template.get("showIncidentOnStatusPage"))
        {
            data.insert("isVisibleOnStatusPage".to_string(), shown.clone());
        }
        if template.get("isPrivate") == Some(&Value::Bool(true)) {
            data.insert("isPrivate".to_string(), json!(true));
        }
        if let Some(probe_id) = stored_id(opening.check.get("probeId")) {
            data.insert("createdByProbeId".to_string(), json!(probe_id));
        }
        if let Some(notes) = notes {
            data.insert("remediationNotes".to_string(), json!(notes.text));
        }
        // Whoever asked to hear about a project this reaches, once they have seen who that tells
        // (`OpenStackProjectNotices.prepareForIncident`): decided now, written down by the
        // incident's first steps.
        let open_stack_notices = if kind == RecordKind::Incident {
            prepare_for_incident_in(
                &self.service,
                &self.pool,
                &IncidentOnAPart {
                    project_id,
                    cloud_id: open_stack_cloud,
                    is_private: template.get("isPrivate") == Some(&Value::Bool(true)),
                    series_labels,
                    monitor_steps: opening.resources.monitor_steps(),
                    now: Utc::now(),
                },
                open_stack_series.as_ref(),
            )
            .await
        } else {
            None
        };
        let misc = misc_data_props(
            kind,
            opening,
            template,
            &extra_owner_users,
            &extra_owner_teams,
            (&open_stack_rules, open_stack_notices),
        );
        let is_absence_check = opening.check.get("onlyCheckForIncomingRequestReceivedAt")
            == Some(&Value::Bool(true))
            || opening.check.get("onlyCheckRequestReceivedAt") == Some(&Value::Bool(true))
            || opening.check.get("onlyCheckForIncomingEmailReceivedAt") == Some(&Value::Bool(true));
        let received_at = if is_absence_check {
            None
        } else {
            OnCallPageTiming::monitor_data_received_at(opening.check)
                .or_else(ou_delivery_ledger::timing::current_monitor_data_received_at)
        };
        let created = ou_delivery_ledger::timing::run_as_monitor_triggered(
            received_at,
            self.create(kind.table(), data, misc),
        )
        .await?;
        let id = created
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok());
        if let Some(record_id) = id {
            if let Err(err) = self
                .schedule_on_call_policies_if_unstarted(kind, project_id, record_id)
                .await
            {
                tracing::error!(
                    monitor_id = %monitor_id,
                    project_id = %project_id,
                    record_id = %record_id,
                    error = %err,
                    "Failed scheduling on-call policies for monitor-created {noun}"
                );
            }
        }
        Ok(id)
    }

    /// Checks whether ANY record of `kind` (open or resolved) already exists for
    /// `monitor_id` with the given `series_fingerprint` (used by Incoming Email
    /// `openForEveryEmail` to deduplicate retried deliveries).
    pub async fn has_any_record_for_fingerprint(
        &self,
        kind: RecordKind,
        monitor_id: Uuid,
        series_fingerprint: &str,
    ) -> Result<bool, RecordsError> {
        let of_monitor = match kind {
            RecordKind::Incident => {
                r#"EXISTS (SELECT 1 FROM "IncidentMonitor" m WHERE m."incidentId" = r."_id" AND m."monitorId" = $1)"#
            }
            RecordKind::Alert => r#"r."monitorId" = $1"#,
        };
        let found: Option<i32> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT 1 FROM "{table}" r
               WHERE {of_monitor} AND r."seriesFingerprint" = $2 AND r."deletedAt" IS NULL
               LIMIT 1"#,
            table = kind.table(),
        )))
        .bind(monitor_id)
        .bind(series_fingerprint)
        .fetch_optional(&self.pool)
        .await?;
        Ok(found.is_some())
    }

    /// Finds currently open records of `kind` matching any fingerprint in `fingerprints`
    /// (used by Incoming Email `openForEveryEmail` reply threading).
    pub async fn find_open_records_by_fingerprints(
        &self,
        kind: RecordKind,
        monitor_id: Uuid,
        unresolved: &[String],
        fingerprints: &[String],
    ) -> Result<Vec<OpenRecord>, RecordsError> {
        if fingerprints.is_empty() || unresolved.is_empty() {
            return Ok(Vec::new());
        }
        let unresolved_uuids: Vec<Uuid> = unresolved
            .iter()
            .filter_map(|id| Uuid::parse_str(id).ok())
            .collect();
        if unresolved_uuids.is_empty() {
            return Ok(Vec::new());
        }
        let (template, of_monitor) = match kind {
            RecordKind::Incident => (
                r#"r."createdIncidentTemplateId""#,
                r#"EXISTS (SELECT 1 FROM "IncidentMonitor" m WHERE m."incidentId" = r."_id" AND m."monitorId" = $1)"#,
            ),
            RecordKind::Alert => (r#"NULL::varchar"#, r#"r."monitorId" = $1"#),
        };
        let rows = sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"SELECT r."_id", r."createdCriteriaId", {template} AS "createdTemplateId", r."seriesFingerprint"
               FROM "{table}" r
               WHERE {of_monitor}
                 AND r."{state}" = ANY($2)
                 AND r."seriesFingerprint" = ANY($3)
                 AND r."deletedAt" IS NULL
               ORDER BY r."createdAt" DESC LIMIT $4"#,
            table = kind.table(),
            state = kind.current_state_column(),
        )))
        .bind(monitor_id)
        .bind(unresolved_uuids)
        .bind(fingerprints)
        .bind(OPEN_RECORDS_READ)
        .fetch_all(&self.pool)
        .await?;
        let records: Result<Vec<OpenRecord>, sqlx::Error> = rows.iter().map(open_record).collect();
        Ok(records?)
    }

    /// Counts records of `kind` opened from emails (`seriesFingerprint LIKE 'email:%'`)
    /// for `monitor_id` in the past hour (`MAX_OPENED_FROM_EMAILS_PER_HOUR`).
    pub async fn count_email_opened_in_last_hour(
        &self,
        kind: RecordKind,
        monitor_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<i64, RecordsError> {
        let cutoff = now - ChronoDuration::hours(1);
        let of_monitor = match kind {
            RecordKind::Incident => {
                r#"EXISTS (SELECT 1 FROM "IncidentMonitor" m WHERE m."incidentId" = r."_id" AND m."monitorId" = $1)"#
            }
            RecordKind::Alert => r#"r."monitorId" = $1"#,
        };
        let count: i64 = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT COUNT(*)::bigint FROM "{table}" r
               WHERE {of_monitor}
                 AND r."seriesFingerprint" LIKE 'email:%'
                 AND r."createdAt" >= $2
                 AND r."deletedAt" IS NULL"#,
            table = kind.table(),
        )))
        .bind(monitor_id)
        .bind(cutoff)
        .fetch_one(&self.pool)
        .await?;
        Ok(count)
    }

    /// Appends an email reply as an internal note on an open incident or alert.
    #[allow(clippy::too_many_arguments)]
    pub async fn add_email_reply_internal_note(
        &self,
        kind: RecordKind,
        project_id: Uuid,
        record_id: Uuid,
        email_from: Option<&str>,
        email_subject: Option<&str>,
        email_body: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<(), RecordsError> {
        let table = match kind {
            RecordKind::Incident => "IncidentInternalNote",
            RecordKind::Alert => "AlertInternalNote",
        };
        let mut lines = Vec::new();
        let from = email_from.map(str::trim).filter(|s| !s.is_empty());
        let subject = email_subject.map(str::trim).filter(|s| !s.is_empty());
        match (from, subject) {
            (Some(f), Some(s)) => lines.push(format!("**Email reply from `{f}` — {s}**")),
            (Some(f), None) => lines.push(format!("**Email reply from `{f}`**")),
            (None, Some(s)) => lines.push(format!("**Email reply — {s}**")),
            (None, None) => lines.push("**Email reply received**".to_string()),
        }
        if let Some(body) = email_body.map(str::trim).filter(|s| !s.is_empty()) {
            let truncated: String = body.chars().take(4000).collect();
            lines.push(String::new());
            lines.push(truncated);
        }
        let mut data = Map::new();
        data.insert("projectId".to_string(), json!(project_id));
        data.insert(kind.timeline_record_column().to_string(), json!(record_id));
        data.insert("note".to_string(), json!(lines.join("\n")));
        data.insert("postedAt".to_string(), json!(now.to_rfc3339()));
        self.create(table, data, Map::new()).await?;
        Ok(())
    }

    /// What a record is about besides its monitor: what its series' labels name
    /// (`linkSeriesResourcesToModel`, a name byte for byte), then what the monitor's
    /// configuration names and what it was linked to by hand (`attachResolvedResources`, read
    /// once for the evaluation), each merged, never overwritten. Best effort: a read that fails
    /// links nothing from it and never fails the record's create.
    async fn resources_of(
        &self,
        opening: &Opening<'_>,
        series_labels: Option<&Map<String, Value>>,
    ) -> ResolvedResources {
        let mut about = ResolvedResources::default();
        if let Some(labels) = series_labels.filter(|labels| !labels.is_empty()) {
            if let Some(cached) = opening.resources.series_of(labels) {
                about.merge_all(&cached);
            } else {
                match series_resources(
                    &self.pool,
                    opening.project_id,
                    labels,
                    &opening.monitor.monitor_type,
                )
                .await
                {
                    Ok(of_series) => {
                        about.merge_all(&of_series);
                        opening.resources.cache_series(labels, of_series);
                    }
                    Err(error) => tracing::warn!(
                        monitor_id = %opening.monitor_id,
                        error = %error,
                        "could not read the resources a series' labels name; its record is linked to the monitor's"
                    ),
                }
            }
        }
        about.merge_all(opening.resources.configured(&self.pool, opening).await);
        about.merge_all(opening.resources.linked(&self.pool, opening).await);
        about
    }

    /// The users and teams who own these network devices in the project
    /// (`getOwnerUserIdsForDevice`, `getOwnerTeamIdsForDevice`), so the incidents and alerts
    /// of the monitor watching one are owned by them too (`#14433`).
    async fn resolve_network_device_owners(
        &self,
        project_id: Uuid,
        device_ids: &[Uuid],
    ) -> (Vec<Uuid>, Vec<Uuid>) {
        let users = sqlx::query_scalar::<_, Uuid>(
            r#"SELECT DISTINCT "userId"
               FROM "NetworkDeviceOwnerUser"
               WHERE "projectId" = $1
                 AND "networkDeviceId" = ANY($2)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(device_ids)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_else(|err| {
            tracing::debug!(error = %err, "could not read NetworkDeviceOwnerUser rows");
            Vec::new()
        });

        let teams = sqlx::query_scalar::<_, Uuid>(
            r#"SELECT DISTINCT "teamId"
               FROM "NetworkDeviceOwnerTeam"
               WHERE "projectId" = $1
                 AND "networkDeviceId" = ANY($2)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(device_ids)
        .fetch_all(&self.pool)
        .await
        .unwrap_or_else(|err| {
            tracing::debug!(error = %err, "could not read NetworkDeviceOwnerTeam rows");
            Vec::new()
        });

        (users, teams)
    }

    /// Fallback real on-call policy scheduling for monitor-opened incidents and alerts (`#14413`).
    ///
    /// When `PgService` has `ou-domain-incidents` hooks registered (the production server),
    /// `RecordHooks::on_create_success` already evaluates on-call rules, stamps
    /// `onCallPoliciesStartedAt`, and schedules real `OnCallDutyPolicyExecutionLog` rows, so this
    /// check exits immediately with zero duplicate work. When `MonitorRecords` runs against a
    /// `PgService` without those hooks, this claims `onCallPoliciesStartedAt` and schedules real
    /// (`is_test_page = false`) `OnCallDutyPolicyExecutionLog` rows for every attached policy so
    /// `OnCallDutyPolicyExecutionLog:ExecutePendingExecutions` immediately pages responders.
    async fn schedule_on_call_policies_if_unstarted(
        &self,
        kind: RecordKind,
        project_id: Uuid,
        record_id: Uuid,
    ) -> Result<(), sqlx::Error> {
        let already_started: Option<bool> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "onCallPoliciesStartedAt" IS NOT NULL
               FROM "{table}"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            table = kind.table(),
        )))
        .bind(record_id)
        .fetch_optional(&self.pool)
        .await?;
        if already_started != Some(false) {
            return Ok(());
        }

        let policy_ids: Vec<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "onCallDutyPolicyId"
               FROM "{join}"
               WHERE "{rec_col}" = $1
               ORDER BY "onCallDutyPolicyId" ASC"#,
            join = kind.on_call_policy_join_table(),
            rec_col = kind.timeline_record_column(),
        )))
        .bind(record_id)
        .fetch_all(&self.pool)
        .await?;
        if policy_ids.is_empty() {
            return Ok(());
        }

        let policies: Vec<(Uuid, bool)> = sqlx::query_as(
            r#"SELECT "_id", COALESCE("isArchived", FALSE)
               FROM "OnCallDutyPolicy"
               WHERE "projectId" = $1
                 AND "_id" = ANY($2)
                 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .bind(&policy_ids)
        .fetch_all(&self.pool)
        .await?;
        if policies.is_empty() {
            return Ok(());
        }

        let claimed: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"UPDATE "{table}"
               SET "onCallPoliciesStartedAt" = now(),
                   "updatedAt" = now()
               WHERE "_id" = $1
                 AND "onCallPoliciesStartedAt" IS NULL
                 AND "deletedAt" IS NULL
               RETURNING "_id""#,
            table = kind.table(),
        )))
        .bind(record_id)
        .fetch_optional(&self.pool)
        .await?;
        if claimed.is_none() {
            return Ok(());
        }

        let existing_runs_rows: Vec<(Uuid, Uuid, Option<String>)> =
            sqlx::query_as(sqlx::AssertSqlSafe(format!(
                r#"SELECT "_id", "onCallDutyPolicyId", "status"
                   FROM "OnCallDutyPolicyExecutionLog"
                   WHERE "{triggered_col}" = $1
                     AND "onCallDutyPolicyId" IS NOT NULL
                     AND "deletedAt" IS NULL"#,
                triggered_col = kind.triggered_by_column(),
            )))
            .bind(record_id)
            .fetch_all(&self.pool)
            .await?;
        let mut existing_runs: HashSet<Uuid> = HashSet::with_capacity(existing_runs_rows.len());
        for (existing_run_id, existing_policy_id, existing_status) in existing_runs_rows {
            existing_runs.insert(existing_policy_id);
            if existing_status.as_deref() == Some("Waiting") {
                self.run_feed.recover_waiting_run(existing_run_id).await;
            }
        }

        let insert_sql = format!(
            r#"INSERT INTO "OnCallDutyPolicyExecutionLog" (
                   "_id", "projectId", "onCallDutyPolicyId", "{triggered_col}",
                   "status", "statusMessage", "userNotificationEventType",
                   "lastExecutedEscalationRuleOrder", "executeNextEscalationRuleInMinutes",
                   "onCallPolicyExecutionRepeatCount", "pagingStartsAt",
                   "isObserverPage", "testPageWalksEscalation",
                   "version", "createdByActorType", "createdAt", "updatedAt"
               )
               VALUES (
                   $1, $2, $3, $4,
                   $5, $6, $7,
                   0, 0,
                   1, CASE WHEN $8 THEN now() ELSE NULL END,
                   FALSE, FALSE,
                   1, 'System', now(), now()
               )"#,
            triggered_col = kind.triggered_by_column(),
        );

        let archived_by_id: HashMap<Uuid, bool> = policies.into_iter().collect();
        for policy_id in policy_ids {
            if existing_runs.contains(&policy_id) {
                continue;
            }
            let Some(&is_archived) = archived_by_id.get(&policy_id) else {
                continue;
            };
            let (status, status_message, schedule_now) = if is_archived {
                (
                    "Error",
                    "Not executed: this on-call policy is archived, so it paged no one. Unarchive it to use it again.",
                    false,
                )
            } else {
                ("Scheduled", "Scheduled for execution.", true)
            };
            let run_id = Uuid::new_v4();
            let scheduled = sqlx::query(sqlx::AssertSqlSafe(insert_sql.as_str()))
                .bind(run_id)
                .bind(project_id)
                .bind(policy_id)
                .bind(record_id)
                .bind(status)
                .bind(status_message)
                .bind(kind.notification_event_type())
                .bind(schedule_now)
                .execute(&self.pool)
                .await;
            if scheduled.is_ok() {
                if !is_archived {
                    self.service.reach_milestone_in_background(
                        project_id.to_string(),
                        ActivationMilestone::FirstOnCallPolicyExecuted,
                        None,
                    );
                }
                self.run_feed
                    .tell_run(run_id, OnCallRunFeedNews::Created)
                    .await;
            } else {
                // A run that never started pages nobody: counted for OneUptime Health >
                // Delivery and Admin Health, and for whoever runs OneUptime
                // (`OnCallPolicyStartFailures.report`): a policy a record holds pages as
                // responders.
                ou_delivery_ledger::count_policy_run_not_started(Some(project_id.to_string()));
                ou_runtime::app_metrics::notification::count_policy_start_failure(
                    false,
                    Some(match kind {
                        RecordKind::Incident => {
                            ou_runtime::app_metrics::notification::TriggerType::Incident
                        }
                        RecordKind::Alert => {
                            ou_runtime::app_metrics::notification::TriggerType::Alert
                        }
                    }),
                );
            }
            scheduled?;
        }

        Ok(())
    }

    /// The template's severity when the project has it, else the project's
    /// first (`ProjectScopedReferenceValidator.isUsableInProject`, then the
    /// default Node falls back to); `None`, logged, when it has none.
    async fn severity(
        &self,
        kind: RecordKind,
        opening: &Opening<'_>,
        template: &Map<String, Value>,
    ) -> Result<Option<Uuid>, RecordsError> {
        let (monitor_id, project_id, noun) = (opening.monitor_id, opening.project_id, kind.noun());
        let wanted = template
            .get(kind.severity_column())
            .and_then(id_text)
            .filter(|id| !id.is_empty());
        if let Some(wanted) = wanted {
            if let Some(id) = self
                .usable(kind.severity_table(), &wanted, project_id)
                .await?
            {
                return Ok(Some(id));
            }
            let criteria_name = opening.criteria_name();
            tracing::error!(
                "{monitor_id} - Criteria \"{criteria_name}\" references {noun} severity {wanted}, which does not belong to project {project_id}. Falling back to this project's default severity."
            );
        }
        let first: Option<Uuid> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{}" WHERE "projectId" = $1 AND "isArchived" = false AND "deletedAt" IS NULL
               ORDER BY "order" ASC, "createdAt" ASC, "_id" ASC LIMIT 1"#,
            kind.severity_table()
        )))
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        if first.is_none() {
            let criteria_name = opening.criteria_name();
            tracing::error!(
                "{monitor_id} - Cannot create {noun}: project {project_id} has no {noun} severity configured. Skipping {noun} creation for criteria \"{criteria_name}\"."
            );
        }
        Ok(first)
    }

    /// The row of `table_name` with id `id` in the project, as Node asks for
    /// it (an id PostgreSQL does not read as one fails the read).
    async fn usable(
        &self,
        table_name: &str,
        id: &str,
        project_id: Uuid,
    ) -> Result<Option<Uuid>, RecordsError> {
        let found = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
            r#"SELECT "_id" FROM "{table_name}" WHERE "_id" = $1::uuid AND "projectId" = $2 AND "deletedAt" IS NULL"#
        )))
        .bind(id)
        .bind(project_id)
        .fetch_optional(&self.pool)
        .await?;
        Ok(found)
    }

    /// `getCriteriaIdsUsableInProject`: each id once, and only those the
    /// project has; the rest are named in an error and left out.
    async fn usable_ids(
        &self,
        kind: RecordKind,
        opening: &Opening<'_>,
        ids: Option<&Value>,
        table_name: &str,
        model: &str,
    ) -> Result<Vec<Uuid>, RecordsError> {
        let mut seen = HashSet::new();
        let mut usable = Vec::new();
        let mut dropped = Vec::new();
        for id in items(ids).iter().filter_map(id_text) {
            let key = js_trim(&id).to_lowercase();
            if key.is_empty() || !seen.insert(key.clone()) {
                continue;
            }
            let found = if is_uuid(&key) {
                self.usable(table_name, &key, opening.project_id).await?
            } else {
                None
            };
            match found {
                Some(found) => usable.push(found),
                None => dropped.push(id),
            }
        }
        if !dropped.is_empty() {
            let (monitor_id, project_id, noun) =
                (opening.monitor_id, opening.project_id, kind.noun());
            let criteria_name = opening.criteria_name();
            let dropped = dropped.join(", ");
            tracing::error!(
                "{monitor_id} - Criteria \"{criteria_name}\" references {model} {dropped}, which does not exist in project {project_id}. Creating the {noun} without it."
            );
        }
        Ok(usable)
    }

    /// The parents whose status keeps the monitor from opening records.
    pub async fn dependency_suppression(
        &self,
        monitor_id: Uuid,
    ) -> Result<DependencySuppression, RecordsError> {
        let parents = sqlx::query(
            r#"SELECT m."_id", m."name", s."_id" AS "statusId", s."name" AS "statusName",
                      COALESCE(s."isOfflineState", false) AS "isOfflineState",
                      EXISTS (SELECT 1 FROM "MonitorDependency" back
                              WHERE back."monitorId" = m."_id" AND back."dependsOnMonitorId" = $1) AS "isMutualCycle"
               FROM "Monitor" m
               LEFT JOIN "MonitorStatus" s ON s."_id" = m."currentMonitorStatusId" AND s."deletedAt" IS NULL
               WHERE m."deletedAt" IS NULL AND m."_id" <> $1
                 AND m."_id" IN (SELECT "dependsOnMonitorId" FROM "MonitorDependency" WHERE "monitorId" = $1)
               ORDER BY m."createdAt" DESC LIMIT $2"#,
        )
        .bind(monitor_id)
        .bind(OPEN_RECORDS_READ)
        .fetch_all(&self.pool)
        .await?;
        let configured: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT d."monitorStatusId" FROM "MonitorDependencySuppressionStatus" d
               JOIN "MonitorStatus" s ON s."_id" = d."monitorStatusId" AND s."deletedAt" IS NULL
               WHERE d."monitorId" = $1"#,
        )
        .bind(monitor_id)
        .fetch_all(&self.pool)
        .await?;
        let mut suppression = DependencySuppression::default();
        for parent in parents {
            let parent_id: Uuid = parent.try_get("_id")?;
            let name: Option<String> = parent.try_get("name")?;
            if parent.try_get::<bool, _>("isMutualCycle")? {
                let name = name.as_deref().unwrap_or("undefined");
                tracing::warn!(
                    "{monitor_id} - Monitor dependency cycle detected at evaluation time with parent {parent_id} (\"{name}\"). The parent is ignored for suppression so alerts still fire. Remove one side of the cycle."
                );
                continue;
            }
            let status: Option<Uuid> = parent.try_get("statusId")?;
            let suppresses = if configured.is_empty() {
                parent.try_get::<bool, _>("isOfflineState")?
            } else {
                status.is_some_and(|status| configured.contains(&status))
            };
            if suppresses {
                let status_name: Option<String> = parent.try_get("statusName")?;
                suppression.suppressing_parents.push(SuppressingParent {
                    monitor_id: parent_id,
                    monitor_name: name
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| "Unnamed monitor".to_string()),
                    status_name: status_name
                        .filter(|name| !name.is_empty())
                        .unwrap_or_else(|| "Offline".to_string()),
                });
            }
        }
        Ok(suppression)
    }
}

fn upsert_json_object_entry(entries: &mut Vec<(String, Json)>, key: String, val: Json) {
    if let Some(existing) = entries.iter_mut().find(|(ek, _)| *ek == key) {
        existing.1 = val;
    } else {
        entries.push((key, val));
    }
}

fn upsert_nested_json_path(entries: &mut Vec<(String, Json)>, segments: &[&str], val: Json) {
    let Some((first, rest)) = segments.split_first() else {
        return;
    };
    if rest.is_empty() {
        upsert_json_object_entry(entries, (*first).to_string(), val);
        return;
    }
    if let Some((_, existing)) = entries.iter_mut().find(|(ek, _)| ek == first) {
        if let Json::Object(child_entries) = existing {
            upsert_nested_json_path(child_entries, rest, val);
            return;
        }
        let mut child_entries = Vec::new();
        upsert_nested_json_path(&mut child_entries, rest, val);
        *existing = Json::Object(child_entries);
    } else {
        let mut child_entries = Vec::new();
        upsert_nested_json_path(&mut child_entries, rest, val);
        entries.push(((*first).to_string(), Json::Object(child_entries)));
    }
}

/// Injects per-series labels into a template storage map both flat AND nested
/// along `.` segments (so `{{resource.host.name}}`, `{{resource.k8s.pod.name}}`,
/// and `{{diskPath}}` all resolve cleanly), along with `seriesLabels`,
/// `seriesResourceSummary`, `seriesResourceSuffix`, and `seriesResourceBlock`.
pub(crate) fn inject_series_labels_into_storage_map(
    map: &mut Json,
    monitor_type: &str,
    labels: &Map<String, Value>,
) {
    let Json::Object(entries) = map else {
        return;
    };
    if labels.is_empty() {
        return;
    }
    let mut keys: Vec<&String> = labels.keys().collect();
    keys.sort();

    let mut summary_parts = Vec::with_capacity(keys.len());
    let mut block_lines = Vec::with_capacity(keys.len());
    let mut label_obj_entries = Vec::with_capacity(keys.len());

    for k in &keys {
        if let Some(v) = labels.get(*k) {
            let converted = Json::from(v);
            upsert_json_object_entry(entries, (*k).clone(), converted.clone());
            if k.contains('.') {
                let segs: Vec<&str> = k.split('.').filter(|s| !s.is_empty()).collect();
                if segs.len() > 1 {
                    upsert_nested_json_path(entries, &segs, converted.clone());
                }
            }
            if let Some(stripped) = k.strip_prefix("resource.") {
                upsert_json_object_entry(entries, stripped.to_string(), converted.clone());
                if stripped.contains('.') {
                    let segs: Vec<&str> = stripped.split('.').filter(|s| !s.is_empty()).collect();
                    if segs.len() > 1 {
                        upsert_nested_json_path(entries, &segs, converted.clone());
                    }
                }
            }
            label_obj_entries.push(((*k).clone(), converted));
            let val_text = match v {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            let display_k = k.strip_prefix("resource.").unwrap_or(k.as_str());
            summary_parts.push(format!("{display_k}={val_text}"));
            block_lines.push(format!("- **{display_k}**: `{val_text}`"));
        }
    }

    let summary = summary_parts.join(", ");
    let suffix = format!(" ({summary})");
    let block = block_lines.join("\n");

    upsert_json_object_entry(
        entries,
        "seriesLabels".to_string(),
        Json::Object(label_obj_entries),
    );
    upsert_json_object_entry(
        entries,
        "seriesResourceSummary".to_string(),
        Json::String(summary),
    );
    upsert_json_object_entry(
        entries,
        "seriesResourceSuffix".to_string(),
        Json::String(suffix),
    );
    upsert_json_object_entry(
        entries,
        "seriesResourceBlock".to_string(),
        Json::String(block),
    );
    let debug_commands = build_series_debug_commands(monitor_type, labels);
    upsert_json_object_entry(
        entries,
        "seriesDebugCommands".to_string(),
        Json::String(debug_commands.clone()),
    );
    upsert_json_object_entry(
        entries,
        "seriesResourceDebugCommands".to_string(),
        Json::String(debug_commands),
    );
}

fn inject_flat_map_into_storage_map(map: &mut Json, ctx: &Map<String, Value>) {
    let Json::Object(entries) = map else {
        return;
    };
    for (k, v) in ctx {
        upsert_json_object_entry(entries, k.clone(), Json::from(v));
    }
}

fn merge_owner_ids(mut existing: Vec<Value>, extra: &[Uuid]) -> Vec<Value> {
    let mut seen: HashSet<String> = existing
        .iter()
        .filter_map(id_text)
        .map(|id| id.to_lowercase())
        .collect();
    for id in extra {
        let lower = id.to_string().to_lowercase();
        if seen.insert(lower) {
            existing.push(json!({"_type": "ObjectID", "value": id.to_string()}));
        }
    }
    existing
}

/// Removes synthetic screenshots from `createdStateLog` / `stateChangeLog`
/// (`StateChangeLogScreenshots`), keeping the stored row small and matching Node.
fn strip_screenshots_from_state_log(mut value: Value) -> Value {
    if let Some(synth) = value
        .as_object_mut()
        .and_then(|obj| obj.get_mut("syntheticMonitorResponse"))
        .and_then(Value::as_array_mut)
    {
        for item in synth {
            if let Some(item_obj) = item.as_object_mut() {
                item_obj.remove("screenshots");
            }
        }
    }
    value
}

/// Computes the canonical `email:<sha256>` fingerprint for an RFC 5322 `Message-ID`.
pub fn email_message_fingerprint(raw_message_id: &str) -> Option<String> {
    let cleaned = raw_message_id
        .trim()
        .trim_start_matches('<')
        .trim_end_matches('>')
        .trim()
        .to_ascii_lowercase();
    if cleaned.is_empty() {
        return None;
    }
    let mut hasher = Sha256::new();
    hasher.update(cleaned.as_bytes());
    let digest = HEXLOWER.encode(&hasher.finalize());
    Some(format!("email:{digest}"))
}

/// Extracts `(self_message_fingerprint, ancestor_thread_fingerprints)` from
/// an incoming email's `emailHeaders` (supporting both object maps and `{name, value}` arrays).
pub fn extract_email_thread_fingerprints(headers: Option<&Value>) -> (Option<String>, Vec<String>) {
    let Some(headers) = headers else {
        return (None, Vec::new());
    };
    let message_id = header_value_ci(headers, "message-id");
    let self_fp = message_id.as_deref().and_then(email_message_fingerprint);

    let mut ancestors = Vec::new();
    let mut seen = HashSet::new();
    for header_name in ["in-reply-to", "references"] {
        if let Some(raw) = header_value_ci(headers, header_name) {
            for token in parse_message_id_tokens(&raw) {
                if let Some(fp) = email_message_fingerprint(&token) {
                    if self_fp.as_deref() != Some(fp.as_str()) && seen.insert(fp.clone()) {
                        ancestors.push(fp);
                    }
                }
            }
        }
    }
    (self_fp, ancestors)
}

/// Detects automated replies / bounces / out-of-office messages so `openForEveryEmail`
/// does not open incidents from mail loops (`IncomingEmailOpenForEveryEmail`).
pub fn is_auto_reply_email(headers: Option<&Value>) -> bool {
    let Some(headers) = headers else {
        return false;
    };
    if let Some(v) = header_value_ci(headers, "auto-submitted") {
        let lower = v.trim().to_ascii_lowercase();
        if !lower.is_empty() && lower != "no" {
            return true;
        }
    }
    if let Some(v) = header_value_ci(headers, "precedence") {
        let lower = v.trim().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "auto_reply" | "auto-reply" | "bulk" | "junk" | "list"
        ) {
            return true;
        }
    }
    for name in [
        "x-auto-response-suppress",
        "x-autoreply",
        "x-autorespond",
        "x-autoreply-from",
    ] {
        if let Some(v) = header_value_ci(headers, name) {
            let lower = v.trim().to_ascii_lowercase();
            if !lower.is_empty() && lower != "none" && lower != "no" && lower != "false" {
                return true;
            }
        }
    }
    if let Some(v) = header_value_ci(headers, "return-path") {
        let trimmed = v.trim();
        if trimmed == "<>" {
            return true;
        }
    }
    false
}

fn header_value_ci(headers: &Value, target_lower: &str) -> Option<String> {
    match headers {
        Value::Object(map) => {
            for (k, v) in map {
                if k.eq_ignore_ascii_case(target_lower) {
                    return match v {
                        Value::String(s) => Some(s.clone()),
                        Value::Array(arr) => {
                            let joined: Vec<&str> = arr.iter().filter_map(Value::as_str).collect();
                            (!joined.is_empty()).then(|| joined.join(" "))
                        }
                        _ => None,
                    };
                }
            }
            None
        }
        Value::Array(items) => {
            for item in items {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let name = obj
                    .get("name")
                    .or_else(|| obj.get("key"))
                    .and_then(Value::as_str);
                if name.is_some_and(|n| n.eq_ignore_ascii_case(target_lower)) {
                    if let Some(val) = obj.get("value").and_then(Value::as_str) {
                        return Some(val.to_string());
                    }
                }
            }
            None
        }
        _ => None,
    }
}

fn parse_message_id_tokens(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut rest = raw;
    while let Some(start) = rest.find('<') {
        let after = &rest[start + 1..];
        if let Some(end) = after.find('>') {
            let candidate = after[..end].trim();
            if !candidate.is_empty() {
                tokens.push(candidate.to_string());
            }
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    if tokens.is_empty() {
        for part in raw.split_whitespace() {
            let cleaned = part.trim_matches(|c| c == '<' || c == '>' || c == ',');
            if cleaned.contains('@') {
                tokens.push(cleaned.to_string());
            }
        }
    }
    tokens
}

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
        };
        assert_eq!(one.reason(), "parent monitor \"Database\" is Offline");
        let two = DependencySuppression {
            suppressing_parents: vec![parent("Database"), parent("Cache")],
        };
        assert_eq!(
            two.reason(),
            "parent monitors \"Database\" is Offline, \"Cache\" is Offline"
        );
        assert!(!DependencySuppression::default().is_suppressed());
    }

    #[test]
    fn incoming_email_fingerprints_threading_and_auto_reply_detection() {
        let headers = json!({
            "Message-ID": " <MSG-123@Example.COM> ",
            "In-Reply-To": "<root-1@example.com>",
            "References": "<root-1@example.com> <mid-2@example.com>",
        });
        let (self_fp, ancestors) = extract_email_thread_fingerprints(Some(&headers));
        assert_eq!(self_fp, email_message_fingerprint("msg-123@example.com"));
        assert!(self_fp.as_deref().is_some_and(|s| s.starts_with("email:")));
        assert_eq!(ancestors.len(), 2);
        assert_eq!(
            ancestors.first(),
            email_message_fingerprint("root-1@example.com").as_ref()
        );
        assert!(!is_auto_reply_email(Some(&headers)));

        assert!(is_auto_reply_email(Some(&json!({
            "Auto-Submitted": "auto-replied"
        }))));
        assert!(!is_auto_reply_email(Some(&json!({
            "Auto-Submitted": "no"
        }))));
        assert!(is_auto_reply_email(Some(&json!({
            "Precedence": "bulk"
        }))));
        assert!(is_auto_reply_email(Some(&json!({
            "Return-Path": "<>"
        }))));
    }

    #[test]
    fn series_labels_inject_debug_commands_for_k8s_and_hosts() {
        let mut map = Json::Object(Vec::new());
        let mut labels = Map::new();
        labels.insert("resource.k8s.pod.name".to_string(), json!("api-7f9b"));
        labels.insert("resource.k8s.namespace.name".to_string(), json!("prod"));
        inject_series_labels_into_storage_map(&mut map, "Kubernetes", &labels);
        let rendered = render_markdown(Some("{{seriesResourceDebugCommands}}"), &map);
        assert!(
            rendered
                .text
                .contains("kubectl describe pod api-7f9b -n prod"),
            "expected kubectl debug command, got: {}",
            rendered.text
        );
    }
}
