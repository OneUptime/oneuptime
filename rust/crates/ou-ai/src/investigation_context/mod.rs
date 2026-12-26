//! What an investigation of an incident or an alert is told before its first question, beside the
//! record itself (`crate::investigation_engine::record_summary`): that the same happened before
//! and what fixed it, the infrastructure the record is linked to and the alerts on it, the SLOs
//! its users rely on, what changed shortly before, the security case behind it, what of its
//! infrastructure can be looked at directly, and what is next to the data that an alert is about.
//! The parts of Node's `IncidentInvestigationRunner` and `AlertInvestigationRunner`, in their order
//! and words.
//!
//! Everyone who may see the record reads the report, so each part is read for all of them
//! ([`RunReaders`]): what one of them may not see is not named. Any part that cannot be read is
//! logged, and the run goes on without it.
//!
//! A fix on Kubernetes clusters is told of the changes too ([`changes_before_fix`]).

mod access;
mod changes;
mod data_alert;
mod impact;
pub(crate) mod linked_infrastructure;
pub(crate) mod log_stall;
mod openstack;
mod past_records;
mod security_case;
mod suspect_commits;
mod transceivers;

#[cfg(test)]
mod tests;

use std::fmt::Display;
use std::sync::Arc;

use chrono::{DateTime, SecondsFormat, Utc};
use ou_db_pg::metadata::find_table;
use ou_db_pg::{DbError, InteractionProps, PgRow, PgService, ReadAudience};
use serde_json::{json, Value};
use sqlx::PgPool;
use tokio::sync::OnceCell;
use uuid::Uuid;

pub(crate) use self::access::{cluster_section, describe_resource, resource_section};
use self::linked_infrastructure::{
    kubernetes_cluster, resources_of, select_resources, LinkedResource,
};
use crate::ai_memory::{id_at, text_at, time_at, MemorySubjectKind};
use crate::command_reach::CommandReach;
use crate::investigation_coverage::read_covered_alert_ids;
use crate::investigation_facts::OpenStackFacts;
use crate::run_readers::RunReaders;
use crate::service_knowledge::{named_services, NamedService};
use crate::toolbox::ClickHouseQueryClient;

/// What a run is about.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RunSubject {
    pub(crate) project_id: Uuid,
    pub(crate) run_id: Uuid,
    pub(crate) kind: MemorySubjectKind,
    pub(crate) id: Uuid,
}

impl RunSubject {
    /// The subject of a run about an incident or an alert; none of a run about anything else.
    pub(crate) fn of(run_id: Uuid, project_id: Uuid, kind: &str, id: Uuid) -> Option<Self> {
        let kind = match kind {
            "incident" => MemorySubjectKind::Incident,
            "alert" => MemorySubjectKind::Alert,
            _ => return None,
        };
        Some(Self {
            project_id,
            run_id,
            kind,
            id,
        })
    }
}

/// What a run is told beside the record itself, and what it may look at.
#[derive(Debug, Default)]
pub(crate) struct StartingContext {
    /// Follows the record's own summary.
    pub(crate) text: String,
    /// What the run's activity says was read, for people.
    pub(crate) activity: Vec<Value>,
    /// What the run's instructions say of the clusters and resources it can look at.
    pub(crate) instructions: Vec<String>,
    /// The clusters and resources its commands may name.
    pub(crate) reach: CommandReach,
}

/// What the parts are read with, and for whom.
#[derive(Debug)]
struct Reads<'a> {
    db: &'a PgService,
    pool: &'a PgPool,
    clickhouse: Option<&'a Arc<dyn ClickHouseQueryClient>>,
    project_id: Uuid,
    audience: &'a ReadAudience,
}

impl<'a> Reads<'a> {
    fn of(readers: &'a RunReaders, about: RunSubject) -> Self {
        Self {
            db: readers.service(),
            pool: readers.pool(),
            clickhouse: readers.clickhouse(),
            project_id: about.project_id,
            audience: readers.audience(),
        }
    }
}

/// The investigated record, as the parts need it.
#[derive(Debug)]
struct Subject {
    kind: MemorySubjectKind,
    id: Uuid,
    title: String,
    description: String,
    root_cause: Option<String>,
    created_at: DateTime<Utc>,
    /// An incident's monitors, or an alert's one.
    monitors: Vec<(Uuid, String)>,
    /// What those monitors check.
    monitor_steps: Vec<Value>,
    labels: Vec<String>,
    services: Vec<NamedService>,
    /// The SLOs it is linked to.
    slos: Vec<Uuid>,
    /// The infrastructure and the services it is linked to.
    resources: Vec<LinkedResource>,
    /// Which series of its monitor it is about, and that series' labels.
    series: Option<String>,
    series_labels: Value,
    /// The alerts of other series that the run of an alert covers.
    covered: Vec<Uuid>,
    /// What is told of its OpenStack cloud, once it was read ([`openstack::of`]).
    openstack: OnceCell<OpenStackFacts>,
}

/// Reads what the run `about` a record is told, for its `readers`.
pub(crate) async fn read(
    readers: &RunReaders,
    about: RunSubject,
) -> Result<StartingContext, DbError> {
    let (db, pool) = (readers.service(), readers.pool());
    let Some(subject) = read_subject(db, pool, about).await? else {
        return Ok(StartingContext::default());
    };
    let reads = Reads::of(readers, about);

    let mut context = StartingContext {
        text: past_records::section(&reads, &subject).await,
        ..StartingContext::default()
    };
    let linked = linked_infrastructure::section(&reads, &subject).await;
    context.add_noted(read_or_none(linked, "linked infrastructure", &subject));
    let slos = impact::section(&reads, &subject).await.map(Some);
    context.add(read_or_none(slos, "SLOs", &subject));
    let changes = changes::section(&reads, &subject).await;
    context.add_noted(read_or_none(changes, "recent changes", &subject));
    let case = security_case::section(&reads, &subject).await.map(Some);
    context.add(read_or_none(case, "security case", &subject));
    let naming = security_case::naming_section(&reads, &subject).await;
    context.add(read_or_none(
        naming.map(Some),
        "security cases that name it",
        &subject,
    ));
    let clusters = access::clusters(&reads, &subject).await.map(Some);
    let clusters = read_or_none(clusters, "clusters it can reach", &subject).unwrap_or_default();
    context.add_access(access::of_clusters(&clusters));
    let resources = access::resources(&reads, &subject).await.map(Some);
    let resources = read_or_none(resources, "resources it can reach", &subject).unwrap_or_default();
    context.add_access(access::of_resources(&resources));
    context.reach = CommandReach::new(clusters, resources);
    let optics = transceivers::section(&reads, &subject).await.map(Some);
    context.add(read_or_none(optics, "transceivers", &subject));
    let data = data_alert::section(&reads, &subject).await.map(Some);
    context.add(read_or_none(data, "data", &subject));
    Ok(context)
}

/// What a fix on the Kubernetes clusters `clusters`, which its `readers` are told of, reads of the
/// changes recorded before the incident or alert it is for: the suspects marked, and which of them
/// it can undo there. Nothing on a server without telemetry, or when they cannot be read: the fix
/// goes on without them.
pub(crate) async fn changes_before_fix(
    readers: &RunReaders,
    about: RunSubject,
    clusters: &[Uuid],
) -> Option<String> {
    readers.clickhouse()?;
    let read = read_changes_before_fix(readers, about, clusters).await;
    read.unwrap_or_else(|error| {
        tracing::error!(
            "AI: could not read the recent changes of {} {} for its fix; continuing without them: {error}",
            about.kind.as_str(),
            about.id
        );
        None
    })
}

async fn read_changes_before_fix(
    readers: &RunReaders,
    about: RunSubject,
    clusters: &[Uuid],
) -> Result<Option<String>, String> {
    let subject = read_subject(readers.service(), readers.pool(), about).await;
    let Some(mut subject) = subject.map_err(|error| error.to_string())? else {
        return Ok(None);
    };
    // What happened on the clusters it may change comes first, linked to the record or found
    // through its monitor.
    for cluster in clusters {
        let mut resources = subject.resources.iter();
        if !resources.any(|resource| resource.id == *cluster) {
            subject.resources.extend(kubernetes_cluster(*cluster));
        }
    }
    changes::section_for_fix(&Reads::of(readers, about), &subject, clusters).await
}

impl StartingContext {
    fn add(&mut self, section: Option<String>) {
        self.text.push_str(&section.unwrap_or_default());
    }

    fn add_noted(&mut self, section: Option<(String, Value)>) {
        if let Some((section, note)) = section {
            self.text.push_str(&section);
            self.activity.push(note);
        }
    }

    fn add_access(&mut self, access: Option<access::Access>) {
        if let Some(access) = access {
            self.text.push_str(&access.section);
            self.instructions.push(access.instructions);
        }
    }
}

/// What was read, or, when it could not be, nothing: the run goes on without it.
fn read_or_none<T, E: Display>(
    read: Result<Option<T>, E>,
    what: &str,
    subject: &Subject,
) -> Option<T> {
    read.unwrap_or_else(|error| {
        tracing::error!(
            "AI: could not read the {what} of {} {}; investigating it without: {error}",
            subject.kind.as_str(),
            subject.id
        );
        None
    })
}

/// The record with what it is linked to, read as OneUptime itself; `None` when it is gone.
async fn read_subject(
    db: &PgService,
    pool: &PgPool,
    about: RunSubject,
) -> Result<Option<Subject>, DbError> {
    let (table, monitors) = match about.kind {
        MemorySubjectKind::Incident => ("Incident", "monitors"),
        MemorySubjectKind::Alert => ("Alert", "monitor"),
    };
    let table = find_table(table)
        .ok_or_else(|| DbError::Database(format!("No table is named {table}.")))?;
    let mut select = json!({
        "_id": true, "projectId": true, "title": true, "description": true, "rootCause": true,
        "createdAt": true, "seriesFingerprint": true, "seriesLabels": true,
        "labels": { "name": true }, "serviceLevelObjectives": { "_id": true },
    });
    select[monitors] = json!({ "_id": true, "name": true, "monitorSteps": true });
    if let Some(select) = select.as_object_mut() {
        select_resources(select);
    }
    let root = InteractionProps::root();
    let row = db
        .find_one_by_id(table, about.id, select.as_object(), &root)
        .await?;
    let Some(row) = row.filter(|row| id_at(row, "projectId") == Some(about.project_id)) else {
        return Ok(None);
    };
    let covered = match about.kind {
        MemorySubjectKind::Incident => Vec::new(),
        MemorySubjectKind::Alert => {
            let covered = read_covered_alert_ids(pool, about.run_id).await;
            covered.map_err(|error| {
                DbError::Database(format!("Reading the run's covered alerts failed: {error}"))
            })?
        }
    };
    let text = |key: &str| text_at(&row, key).unwrap_or_default().to_string();
    let present = |key: &str| Some(text(key)).filter(|text| !text.is_empty());
    Ok(Some(Subject {
        kind: about.kind,
        id: about.id,
        title: text("title"),
        description: text("description"),
        root_cause: present("rootCause"),
        created_at: time_at(&row, "createdAt").unwrap_or_else(Utc::now),
        monitors: of_related(&row, monitors).filter_map(id_and_name).collect(),
        monitor_steps: of_related(&row, monitors)
            .filter_map(|monitor| monitor.get("monitorSteps").cloned())
            .collect(),
        labels: names_in(&row, "labels"),
        services: named_services(&row, "services"),
        slos: of_related(&row, "serviceLevelObjectives")
            .filter_map(|slo| id_at(slo, "_id"))
            .collect(),
        resources: resources_of(&row, about.project_id),
        series: present("seriesFingerprint"),
        series_labels: row.get("seriesLabels").cloned().unwrap_or_default(),
        covered,
        openstack: OnceCell::new(),
    }))
}

/// The id and the name of a related record.
fn id_and_name(related: &PgRow) -> Option<(Uuid, String)> {
    let name = text_at(related, "name").unwrap_or_default();
    Some((id_at(related, "_id")?, name.to_string()))
}

/// The names of the records `row` relates in `key`.
fn names_in(row: &PgRow, key: &str) -> Vec<String> {
    of_related(row, key)
        .filter_map(|related| text_at(related, "name"))
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .collect()
}

/// The records `row` relates in `key`: a list of them, or one.
fn of_related<'a>(row: &'a PgRow, key: &str) -> impl Iterator<Item = &'a PgRow> {
    let related = match row.get(key) {
        Some(Value::Array(related)) => related.as_slice(),
        Some(one) => std::slice::from_ref(one),
        None => &[],
    };
    related.iter().filter_map(Value::as_object)
}

/// A moment as the tools take it.
pub(crate) fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// [`time_beside`] the record.
fn relative_time(at: DateTime<Utc>, subject: &Subject) -> String {
    time_beside(at, subject.created_at, subject.kind)
}

/// How long before or after a record, created at `created_at`, something was
/// (`describeRelativeTime`).
pub(crate) fn time_beside(
    at: DateTime<Utc>,
    created_at: DateTime<Utc>,
    kind: MemorySubjectKind,
) -> String {
    let this = kind.as_str();
    let seconds = (at - created_at).num_milliseconds();
    let minutes = (seconds.abs() + 30_000) / 60_000;
    if minutes == 0 {
        return format!("within a minute of this {this}");
    }
    let unit = if minutes == 1 { "minute" } else { "minutes" };
    let side = if seconds > 0 { "after" } else { "before" };
    format!("{minutes} {unit} {side} this {this}")
}
