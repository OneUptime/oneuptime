//! The incidents and alerts a monitor's criteria open and resolve, as Node's
//! `MonitorIncident` and `MonitorAlert` open and resolve them for a check
//! judged on its own (no series): read from Node's tables, and written
//! through the app's shared [`PgService`] as `IncidentService.create`,
//! `AlertService.create` and the state timeline services write them, so the
//! models' hooks run there.
//!
//! Not written yet, each for want of a port: the stored copy of the check
//! (`createdStateLog`, `stateChangeLog`: `MonitorStoredCheck`), the
//! monitor's summary and the evaluation's details (`monitorSummary`,
//! `evaluationDetails`), and the resources a record links to.

use crate::criteria::stored_id;
use crate::grouping::{IncomingRequestRecoveries, WHOLE_MONITOR_FINGERPRINT};
use crate::json::{is_uuid, items, truthy};
use crate::record_text::{
    js_trim, render_markdown, render_title, storage_map, Json, MonitorIdentity,
};
use ou_config::{ConfigWarning, EnvSource};
use ou_db_pg::{find_table, CreateBy, DbError, InteractionProps, PgRow, PgService};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use uuid::Uuid;

/// How many open records Node reads of a monitor (`LIMIT_PER_PROJECT`).
const OPEN_RECORDS_READ: i64 = 10_000;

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
}

impl AutoResolveTemplates {
    pub fn of_steps(steps: &Value) -> Self {
        let mut templates = Self::default();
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
/// its owners (`HandedOverOwners`) and, for an incident, the monitor's name
/// and the roles its template gives people (`MonitorCreateAdditions`).
fn misc_data_props(
    kind: RecordKind,
    opening: &Opening<'_>,
    template: &Map<String, Value>,
) -> Map<String, Value> {
    let mut misc = Map::new();
    let users = owner_ids(template, "ownerUserIds");
    let teams = owner_ids(template, "ownerTeamIds");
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
        if !member_roles.is_empty() {
            let mut additions = Map::new();
            if let Some(name) = opening
                .monitor
                .name
                .as_deref()
                .filter(|name| !name.is_empty())
            {
                additions.insert("monitorName".to_string(), json!(name));
            }
            additions.insert("memberRoles".to_string(), Value::Array(member_roles));
            misc.insert(
                "monitorCreateAdditions".to_string(),
                Value::Object(additions),
            );
        }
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
    incidents_disabled: bool,
    alerts_disabled: bool,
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
            incidents_disabled,
            alerts_disabled,
        }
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
            self.resolve_one(kind, record.id, resolving, resolved)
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
            self.resolve_one(kind, record.id, resolving, resolved)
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
            self.resolve_one(kind, record.id, resolving, resolved)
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
        for template in items(opening.criteria.get(kind.templates_key())) {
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
    ) -> Result<Option<Uuid>, RecordsError> {
        let monitor_id = opening.monitor_id;
        let project_id = opening.project_id;
        let noun = kind.noun();
        let criteria_name = opening.criteria_name();
        let mut map = storage_map(opening.monitor, opening.check);
        if let Some(labels) = series_labels {
            inject_series_labels_into_storage_map(&mut map, labels);
        }
        if let Some(ctx) = series_context {
            inject_flat_map_into_storage_map(&mut map, ctx);
        }
        let text = |key: &str| template.get(key).and_then(Value::as_str);
        let title = render_title(text("title").unwrap_or_default(), &map);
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
        let misc = misc_data_props(kind, opening, template);
        let created = self.create(kind.table(), data, misc).await?;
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

        let existing_runs: HashSet<Uuid> =
            sqlx::query_scalar::<_, Uuid>(sqlx::AssertSqlSafe(format!(
                r#"SELECT DISTINCT "onCallDutyPolicyId"
                   FROM "OnCallDutyPolicyExecutionLog"
                   WHERE "{triggered_col}" = $1
                     AND "onCallDutyPolicyId" IS NOT NULL
                     AND "deletedAt" IS NULL"#,
                triggered_col = kind.triggered_by_column(),
            )))
            .bind(record_id)
            .fetch_all(&self.pool)
            .await?
            .into_iter()
            .collect();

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
            sqlx::query(sqlx::AssertSqlSafe(insert_sql.as_str()))
                .bind(Uuid::new_v4())
                .bind(project_id)
                .bind(policy_id)
                .bind(record_id)
                .bind(status)
                .bind(status_message)
                .bind(kind.notification_event_type())
                .bind(schedule_now)
                .execute(&self.pool)
                .await?;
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
pub(crate) fn inject_series_labels_into_storage_map(map: &mut Json, labels: &Map<String, Value>) {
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
}

fn inject_flat_map_into_storage_map(map: &mut Json, ctx: &Map<String, Value>) {
    let Json::Object(entries) = map else {
        return;
    };
    for (k, v) in ctx {
        upsert_json_object_entry(entries, k.clone(), Json::from(v));
    }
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
}
