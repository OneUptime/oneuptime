//! The records a monitor's steps name, and whether its project has them
//! (`MonitorStepsReferenceExtractor`, `MonitorStepsProjectValidator`).
//!
//! The steps are JSON, so no foreign key holds the ids in them: the status a criteria sets, the
//! severity, policies, owners and labels of what it opens. An id copied from another project,
//! or that names nothing, was saved, and the monitor then opened incidents that paged nobody.
//!
//! Only what a write introduces is judged. A status, a label or a policy can be deleted while a
//! monitor names it, and an edit of anything else is not refused for it: the form sends the
//! steps whole.

use crate::archivable_values::{
    archivable_value_of_table, trimmed_name, ArchivableValueDefinition, ARCHIVED_COLUMN,
};
use crate::js;
use crate::monitor_steps_identity::{read_object_id, unwrap_value_obj};
use ou_db_pg::metadata::find_table;
use ou_db_pg::project_references::{validate_references_belong_to_project, ProjectScopedReference};
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService, UserType};
use ou_security::sigma::watchlists;
use ou_wire::LIMIT_MAX;
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use uuid::Uuid;

/// What a refusal calls the steps.
const SUBJECT: &str = "monitor's criteria";

/// The settings of a step that scope it to telemetry services.
const SETTINGS_WITH_SERVICES: [&str; 7] = [
    "logMonitor",
    "securityEventsMonitor",
    "llmMonitor",
    "traceMonitor",
    "exceptionMonitor",
    "profileMonitor",
    "metricMonitor",
];

/// The lists of ids incidents and alerts both have: the key, what a refusal calls a record of
/// it, its table, and how the place is named.
const LISTS_OF_IDS: [(&str, &str, &str, &str); 4] = [
    (
        "onCallPolicyIds",
        "On-Call Policy",
        "OnCallDutyPolicy",
        "on-call policy",
    ),
    ("labelIds", "Label", "Label", "label"),
    ("ownerTeamIds", "Team", "Team", "owner team"),
    ("ownerUserIds", "User", "User", "owner user"),
];

/// A record the steps name.
struct Reference {
    /// What a refusal calls it.
    model: &'static str,
    table: &'static str,
    id: String,
    /// Where in the steps, as a refusal names it.
    path: String,
    /// Whether the monitor uses it when it runs: a criteria keeps the status it would set, and
    /// what it would open, while the switch for them is off.
    is_used: bool,
}

fn list<'a>(object: &'a Map<String, Value>, key: &str) -> &'a [Value] {
    object
        .get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// The objects of a list, each out of its envelope.
fn objects<'a>(
    object: &'a Map<String, Value>,
    key: &str,
) -> impl Iterator<Item = &'a Map<String, Value>> {
    list(object, key).iter().filter_map(unwrap_value_obj)
}

fn is_on(criteria: &Map<String, Value>, switch: &str) -> bool {
    criteria.get(switch) == Some(&Value::Bool(true))
}

/// The steps as objects, each out of its envelope.
fn steps_of(monitor_steps: &Value) -> impl Iterator<Item = &Map<String, Value>> {
    unwrap_value_obj(monitor_steps)
        .into_iter()
        .flat_map(|root| objects(root, "monitorStepsInstanceArray"))
}

/// The settings a step keeps under `key`.
fn settings<'a>(step: &'a Map<String, Value>, key: &str) -> Option<&'a Map<String, Value>> {
    step.get(key).and_then(unwrap_value_obj)
}

#[derive(Default)]
struct References(Vec<Reference>);

impl References {
    fn add(
        &mut self,
        (model, table): (&'static str, &'static str),
        value: Option<&Value>,
        path: impl Into<String>,
        is_used: bool,
    ) {
        if let Some(id) = read_object_id(value) {
            self.0.push(Reference {
                model,
                table,
                id,
                path: path.into(),
                is_used,
            });
        }
    }

    /// Every record the steps name. The ids of the steps themselves, of their criteria and of
    /// what these open name no record, and are left out.
    fn of(monitor_steps: &Value) -> Self {
        let mut found = Self::default();
        let Some(root) = unwrap_value_obj(monitor_steps) else {
            return found;
        };
        found.add(
            ("Monitor Status", "MonitorStatus"),
            root.get("defaultMonitorStatusId"),
            "default monitor status",
            true,
        );
        for step in steps_of(monitor_steps) {
            found.add_settings(step);
            if let Some(criteria) = settings(step, "monitorCriteria") {
                for (index, criteria) in
                    objects(criteria, "monitorCriteriaInstanceArray").enumerate()
                {
                    found.add_criteria(criteria, index);
                }
            }
        }
        found
    }

    /// What a step's own settings are about. A service or a device that is gone is measured no
    /// more, which is no reason to refuse an edit: only another project's is.
    fn add_settings(&mut self, step: &Map<String, Value>) {
        for key in SETTINGS_WITH_SERVICES {
            let Some(settings) = settings(step, key) else {
                continue;
            };
            for id in list(settings, "telemetryServiceIds") {
                self.add(
                    ("Service", "Service"),
                    Some(id),
                    "monitored telemetry service",
                    false,
                );
            }
        }
        if let Some(settings) = settings(step, "networkDeviceMonitor") {
            self.add(
                ("Network Device", "NetworkDevice"),
                settings.get("networkDeviceId"),
                "monitored network device",
                false,
            );
        }
    }

    fn add_criteria(&mut self, criteria: &Map<String, Value>, index: usize) {
        let place = match criteria.get("name").and_then(Value::as_str) {
            Some(name) if !name.is_empty() => format!("criteria \"{name}\""),
            _ => format!("criteria \"#{}\"", index + 1),
        };
        self.add(
            ("Monitor Status", "MonitorStatus"),
            criteria.get("monitorStatusId"),
            format!("{place} monitor status"),
            is_on(criteria, "changeMonitorStatus"),
        );
        let opens_incidents = is_on(criteria, "createIncidents");
        for incident in objects(criteria, "incidents") {
            self.add(
                ("Incident Severity", "IncidentSeverity"),
                incident.get("incidentSeverityId"),
                format!("{place} incident severity"),
                opens_incidents,
            );
            self.add_lists(incident, &format!("{place} incident"), opens_incidents);
            for assignment in objects(incident, "incidentMemberRoles") {
                self.add(
                    ("Incident Role", "IncidentRole"),
                    assignment.get("roleId"),
                    format!("{place} incident member role"),
                    opens_incidents,
                );
                self.add(
                    ("User", "User"),
                    assignment.get("userId"),
                    format!("{place} incident member"),
                    opens_incidents,
                );
            }
        }
        let opens_alerts = is_on(criteria, "createAlerts");
        for alert in objects(criteria, "alerts") {
            self.add(
                ("Alert Severity", "AlertSeverity"),
                alert.get("alertSeverityId"),
                format!("{place} alert severity"),
                opens_alerts,
            );
            self.add_lists(alert, &format!("{place} alert"), opens_alerts);
        }
    }

    fn add_lists(&mut self, opened: &Map<String, Value>, place: &str, is_used: bool) {
        for (key, model, table, name) in LISTS_OF_IDS {
            for id in list(opened, key) {
                self.add((model, table), Some(id), format!("{place} {name}"), is_used);
            }
        }
    }
}

/// The names `read` finds in the steps a write sends that it does not find in the stored ones,
/// each once, in whatever case it is written.
fn introduced_names(
    written: &Value,
    stored: Option<&Value>,
    read: fn(&Value) -> Vec<String>,
) -> Vec<String> {
    let mut seen: HashSet<String> = stored
        .map(read)
        .unwrap_or_default()
        .iter()
        .map(|name| name.to_lowercase())
        .collect();
    read(written)
        .into_iter()
        .filter(|name| seen.insert(name.to_lowercase()))
        .collect()
}

/// The probes the Probe Status steps watch.
fn watched_probes(monitor_steps: &Value) -> Vec<String> {
    steps_of(monitor_steps)
        .filter_map(|step| settings(step, "probeStatusMonitor"))
        .flat_map(|settings| list(settings, "probeIds"))
        .filter_map(|probe| read_object_id(Some(probe)))
        .collect()
}

/// The watchlists the Security Events steps read, by name.
fn read_watchlists(monitor_steps: &Value) -> Vec<String> {
    steps_of(monitor_steps)
        .filter_map(|step| settings(step, "securityEventsMonitor"))
        .flat_map(|settings| list(settings, "watchlistFilters"))
        .filter_map(|filter| filter.get("watchlist").and_then(Value::as_str))
        .map(js::trim)
        .filter(|name| watchlists::is_watchlist_name(name))
        .map(ToString::to_string)
        .collect()
}

/// What the checks read and who for.
struct Check<'a> {
    service: &'a PgService,
    project_id: &'a str,
}

impl Check<'_> {
    /// The rows of `table` a query finds, read as OneUptime.
    async fn find(
        &self,
        table: &str,
        query: Value,
        columns: &[&str],
    ) -> Result<Vec<PgRow>, DbError> {
        let table = find_table(table)
            .ok_or_else(|| DbError::Database(format!("No table is named {table}.")))?;
        let query = query.as_object().cloned().unwrap_or_default();
        let select: Map<String, Value> = columns
            .iter()
            .map(|column| ((*column).to_string(), Value::Bool(true)))
            .collect();
        let found = self
            .service
            .find_by(
                table,
                query,
                Some(&select),
                None,
                0,
                LIMIT_MAX,
                &InteractionProps::root(),
                false,
            )
            .await?;
        Ok(found.rows)
    }

    /// A monitor watches the probes it could run on: the project's own and the global ones
    /// (`validateWatchedProbesBelongToProject`).
    async fn probes(&self, introduced: &[String]) -> Result<(), DbError> {
        if introduced.is_empty() {
            return Ok(());
        }
        let is_id = |probe: &&String| Uuid::parse_str(probe).is_ok();
        if let Some(name) = introduced.iter().find(|probe| !is_id(probe)) {
            return Err(DbError::BadData(format!(
                "\"{name}\" is not a probe ID. A Probe Status monitor watches probes by their ID."
            )));
        }
        let ids = json!({ "_type": "Includes", "value": introduced });
        let mut watchable = self
            .find(
                "Probe",
                json!({ "_id": ids, "isGlobalProbe": true }),
                &["_id"],
            )
            .await?;
        let own = json!({ "_id": ids, "isGlobalProbe": false, "projectId": self.project_id });
        watchable.extend(self.find("Probe", own, &["_id"]).await?);
        let watchable: HashSet<String> = watchable
            .iter()
            .filter_map(|probe| read_object_id(probe.get("_id")))
            .map(|id| id.to_lowercase())
            .collect();
        let refused: Vec<&str> = introduced
            .iter()
            .filter(|probe| !watchable.contains(&probe.to_lowercase()))
            .map(String::as_str)
            .collect();
        if refused.is_empty() {
            return Ok(());
        }
        Err(DbError::BadData(format!(
            "A Probe Status monitor can watch this project's own probes and the global probes. This project has no probe with the ID {}.",
            refused.join(", ")
        )))
    }

    /// The watchlists the steps start to read are the project's
    /// (`SecurityWatchlists.assertProjectHas`).
    async fn watchlists(&self, introduced: Vec<String>) -> Result<(), DbError> {
        if introduced.is_empty() {
            return Ok(());
        }
        let query = json!({ "projectId": self.project_id });
        let kept: HashSet<String> = self
            .find("SecurityWatchlist", query, &["_id", "name"])
            .await?
            .iter()
            .filter_map(|list| list.get("name").and_then(Value::as_str))
            .map(watchlists::name_key)
            .collect();
        let missing: Vec<String> = introduced
            .into_iter()
            .filter(|name| !kept.contains(&watchlists::name_key(name)))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        Err(DbError::BadData(watchlists::missing_message(&missing)))
    }

    /// Nobody picks an archived value for a criteria that uses it: a monitor that has one keeps
    /// it (`refuseIntroducedArchivedValues`).
    async fn archived_values(&self, introduced: &[&Reference]) -> Result<(), DbError> {
        let mut sentences: Vec<String> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        for reference in introduced.iter().filter(|reference| reference.is_used) {
            let Some(definition) = archivable_value_of_table(reference.table) else {
                continue;
            };
            if !seen.insert(reference.table) {
                continue;
            }
            let ids: Vec<&str> = introduced
                .iter()
                .filter(|other| other.is_used && other.table == reference.table)
                .map(|other| other.id.as_str())
                .filter(|id| Uuid::parse_str(id).is_ok())
                .collect();
            let query = json!({
                "_id": { "_type": "Includes", "value": ids },
                "projectId": self.project_id,
                (ARCHIVED_COLUMN): true,
            });
            let archived = self.find(reference.table, query, &["_id", "name"]).await?;
            if !archived.is_empty() {
                sentences.push(archived_values_refusal(definition, &archived));
            }
        }
        if sentences.is_empty() {
            return Ok(());
        }
        Err(DbError::BadData(sentences.join(" ")))
    }
}

/// Why archived values of one kind can't be picked, and the two ways on
/// (`getArchivedValueRefusalSentence`).
fn archived_values_refusal(definition: &ArchivableValueDefinition, rows: &[PgRow]) -> String {
    let mut names: Vec<String> = Vec::new();
    for name in rows.iter().filter_map(trimmed_name) {
        let name = format!("\"{name}\"");
        if !names.contains(&name) {
            names.push(name);
        }
    }
    let ArchivableValueDefinition {
        singular,
        plural,
        settings_path,
        ..
    } = definition;
    let subject = match names.as_slice() {
        [] => format!("This {singular} is archived"),
        [name] => format!("{name} is an archived {singular}"),
        [first @ .., last] => {
            return format!("{} and {last} are archived {plural} and can't be picked. Choose others, or unarchive them in {settings_path}.", first.join(", "));
        }
    };
    format!("{subject} and can't be picked. Choose another, or unarchive it in {settings_path}.")
}

/// Refuses steps that start to name records their project `project_id` does not have
/// (`validateMonitorStepsBelongToProject`). `stored` are the steps the monitor or template has
/// now, on an update. A person's or a key's write may not start to use an archived value
/// either: OneUptime's own writes and a workflow's keep what they were set up with.
pub(super) async fn check(
    service: &PgService,
    project_id: Option<&str>,
    written: &Value,
    stored: Option<&Value>,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let Some(project_id) = project_id else {
        return Ok(());
    };
    let check = Check {
        service,
        project_id,
    };
    check
        .probes(&introduced_names(written, stored, watched_probes))
        .await?;
    check
        .watchlists(introduced_names(written, stored, read_watchlists))
        .await?;

    let held: HashSet<String> = stored
        .map(References::of)
        .unwrap_or_default()
        .0
        .iter()
        .map(|reference| reference.id.to_lowercase())
        .collect();
    let named = References::of(written).0;
    let introduced: Vec<&Reference> = named
        .iter()
        .filter(|reference| !held.contains(&reference.id.to_lowercase()))
        .collect();
    if introduced.is_empty() {
        return Ok(());
    }
    let references: Vec<ProjectScopedReference> = introduced
        .iter()
        .map(|reference| ProjectScopedReference {
            must_exist: reference.is_used,
            ..ProjectScopedReference::new(
                format!("{} ({})", reference.model, reference.path),
                reference.id.clone(),
                reference.table,
            )
        })
        .collect();
    validate_references_belong_to_project(service, Some(project_id), &references, Some(SUBJECT))
        .await?;
    if props.is_root || props.user_type == UserType::Workflow {
        return Ok(());
    }
    check.archived_values(&introduced).await
}
