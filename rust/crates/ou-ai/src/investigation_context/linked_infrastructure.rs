//! The infrastructure an investigated record is linked to, and the alerts on it (Node's
//! `LinkedInfrastructureContext`): a site is slow because the host behind it is out of CPU, and
//! the host's own alert says so, while the record names only the monitor that failed. The
//! resources are the record's own, named to each of its readers; an alert that one of them may
//! not read is left out, and a private one always.

use std::fmt::Write as _;

use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{DbError, PgRow};
use serde_json::{json, Map, Value};
use uuid::Uuid;

use super::{iso, of_related, openstack, relative_time, Reads, Subject};
use crate::ai_memory::{
    any_of, id_at, read_or_nothing, text_at, time_at, MemoryReader, MemorySubjectKind,
};
use crate::prompt_text::field;
use crate::service_knowledge::resolved_state_ids;

/// How long before the record an alert on its infrastructure counts.
const LOOKBACK_MINUTES: i64 = 30;
/// The most alerts listed, and the most resources named.
const MAX_ALERTS: usize = 10;
const MAX_RESOURCES: usize = 10;
const MAX_NAME_LENGTH: usize = 200;
const MAX_TITLE_LENGTH: usize = 300;
const MAX_CAUSE_LENGTH: usize = 500;

/// A kind of resource that is infrastructure (`LINKED_INFRASTRUCTURE_KINDS`).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Kind {
    /// What a record lists its resources of the kind under.
    pub(crate) relation: &'static str,
    /// Its model, which the tools take as `resourceType`.
    pub(super) model: &'static str,
    /// What a run's activity records.
    pub(crate) activity: &'static str,
    /// What one is called, and in the middle of a sentence.
    noun: &'static str,
    pub(super) in_sentence: &'static str,
}

const fn kind(
    relation: &'static str,
    model: &'static str,
    noun: &'static str,
    in_sentence: &'static str,
) -> Kind {
    Kind {
        relation,
        model,
        activity: model,
        noun,
        in_sentence,
    }
}

/// The kinds, in the order they are named.
pub(super) static KINDS: [Kind; 16] = [
    kind("hosts", "Host", "Host", "host"),
    kind(
        "networkDevices",
        "NetworkDevice",
        "Network device",
        "network device",
    ),
    kind("dockerHosts", "DockerHost", "Docker host", "Docker host"),
    kind("podmanHosts", "PodmanHost", "Podman host", "Podman host"),
    kind(
        "kubernetesClusters",
        "KubernetesCluster",
        "Kubernetes cluster",
        "Kubernetes cluster",
    ),
    kind(
        "dockerSwarmClusters",
        "DockerSwarmCluster",
        "Docker Swarm cluster",
        "Docker Swarm cluster",
    ),
    kind(
        "proxmoxClusters",
        "ProxmoxCluster",
        "Proxmox cluster",
        "Proxmox cluster",
    ),
    kind(
        "openStackClouds",
        "OpenStackCloud",
        "OpenStack cloud",
        "OpenStack cloud",
    ),
    kind(
        "vmwareVCenters",
        "VMwareVCenter",
        "VMware vCenter",
        "VMware vCenter",
    ),
    kind("xcpNgPools", "XcpNgPool", "XCP-ng pool", "XCP-ng pool"),
    kind(
        "cephClusters",
        "CephCluster",
        "Ceph cluster",
        "Ceph cluster",
    ),
    kind(
        "storageArrays",
        "StorageArray",
        "Storage array",
        "storage array",
    ),
    kind("iotFleets", "IoTFleet", "IoT fleet", "IoT fleet"),
    kind("databaseServers", "DatabaseServer", "Database", "database"),
    kind(
        "cloudResources",
        CLOUD_RESOURCE,
        "Cloud resource",
        "cloud resource",
    ),
    kind("services", SERVICE, "Service", "service"),
];
const CLOUD_RESOURCE: &str = "CloudResource";
const SERVICE: &str = "Service";
/// A place apps run, such as a Cloud Run region: kept as a cloud resource, called what it is.
static CLOUD_ENVIRONMENT: Kind = Kind {
    relation: "cloudResources",
    model: CLOUD_RESOURCE,
    activity: "CloudEnvironment",
    noun: "Cloud environment",
    in_sentence: "cloud environment",
};

/// One resource the record is linked to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct LinkedResource {
    pub(crate) kind: &'static Kind,
    pub(crate) id: Uuid,
    pub(crate) name: String,
}

impl LinkedResource {
    pub(super) fn is_service(&self) -> bool {
        self.kind.model == SERVICE
    }

    /// `Host "web-1"`: as the model is told of it.
    pub(crate) fn describe(&self) -> String {
        match self.name.trim() {
            "" => self.kind.noun.to_string(),
            name => format!("{} {}", self.kind.noun, json!(name)),
        }
    }

    /// `host web-1`: as people read it in the run's activity.
    pub(crate) fn in_sentence(&self) -> String {
        match self.name.as_str() {
            "" => self.kind.in_sentence.to_string(),
            name => format!("{} {name}", self.kind.in_sentence),
        }
    }

    /// With the id the tools take.
    pub(super) fn describe_for_tools(&self) -> String {
        let (name, id) = (self.describe(), self.id);
        if self.is_service() {
            return format!("{name} (serviceId: {id}; query_traces, search_logs, log_histogram and the profile tools take it as serviceId, query_metrics as entityId)");
        }
        let containers = match self.kind.model {
            "DockerHost" | "PodmanHost" => "; query_containers lists its containers",
            _ => "",
        };
        format!(
            "{name} (resourceType: {}, resourceId: {id}{containers})",
            self.kind.model
        )
    }
}

/// The Kubernetes cluster `id`, as one the record is linked to.
pub(super) fn kubernetes_cluster(id: Uuid) -> Option<LinkedResource> {
    let kind = KINDS
        .iter()
        .find(|kind| kind.model == "KubernetesCluster")?;
    Some(LinkedResource {
        kind,
        id,
        name: String::new(),
    })
}

/// Adds to `select`, of an incident or an alert, the infrastructure it is linked to.
pub(crate) fn select_resources(select: &mut Map<String, Value>) {
    for kind in &KINDS {
        let mut related = json!({ "_id": true, "name": true, "projectId": true });
        if kind.model == CLOUD_RESOURCE {
            related["cloudResourceKind"] = json!(true);
        }
        select.insert(kind.relation.to_string(), related);
    }
}

/// [`every_resource_of`] the record, as many as are named.
pub(super) fn resources_of(row: &PgRow, project_id: Uuid) -> Vec<LinkedResource> {
    let mut resources = every_resource_of(row, project_id);
    resources.truncate(MAX_RESOURCES);
    resources
}

/// The infrastructure `row`, an incident or an alert, is linked to. A resource of another project
/// is none of it.
pub(crate) fn every_resource_of(row: &PgRow, project_id: Uuid) -> Vec<LinkedResource> {
    let mut resources = Vec::new();
    for kind in &KINDS {
        for related in of_related(row, kind.relation) {
            let of_project = related.get("projectId").and_then(Value::as_str);
            if of_project.and_then(|id| Uuid::parse_str(id).ok()) != Some(project_id) {
                continue;
            }
            let Some(id) = id_at(related, "_id") else {
                continue;
            };
            let is_environment = kind.model == CLOUD_RESOURCE
                && text_at(related, "cloudResourceKind") == Some("environment");
            resources.push(LinkedResource {
                kind: if is_environment {
                    &CLOUD_ENVIRONMENT
                } else {
                    kind
                },
                id,
                name: text_at(related, "name").unwrap_or_default().to_string(),
            });
        }
    }
    resources
}

/// An alert on the linked infrastructure.
#[derive(Debug)]
struct RelatedAlert<'a> {
    id: Uuid,
    /// `Alert #12`, or `Alert ALT-12`.
    named: String,
    title: String,
    severity: Option<String>,
    state: Option<String>,
    is_open: bool,
    opened_at: DateTime<Utc>,
    on: Vec<&'a LinkedResource>,
    root_cause: Option<String>,
    monitor: Option<String>,
}

/// The "# Linked infrastructure" section, and what the run's activity says of it; none for a
/// record that is linked to no infrastructure.
pub(super) async fn section(
    reads: &Reads<'_>,
    subject: &Subject,
) -> Result<Option<(String, Value)>, DbError> {
    if subject.resources.is_empty() {
        return Ok(None);
    }
    let window_start = subject.created_at - Duration::minutes(LOOKBACK_MINUTES);
    let (alerts, has_more) = alerts_on(reads, subject, window_start).await?;
    let openstack = &openstack::of(reads.audience, subject).await.text;
    let text = write(subject, openstack, &alerts, has_more, window_start);
    Ok(Some((text, activity(subject, &alerts, has_more))))
}

/// The alerts on the record's infrastructure that opened since `window_start` or are still open,
/// newest first, and whether there are more than are listed (`readAlertsFor`). Read one kind of
/// resource after the other, since each is a relation of its own.
async fn alerts_on<'a>(
    reads: &Reads<'_>,
    subject: &'a Subject,
    window_start: DateTime<Utc>,
) -> Result<(Vec<RelatedAlert<'a>>, bool), DbError> {
    let open = open_state_ids(reads).await?;
    let mut alerts: Vec<RelatedAlert<'a>> = Vec::new();
    let mut has_more = false;
    for kind in &KINDS {
        let linked: Vec<&LinkedResource> = subject
            .resources
            .iter()
            .filter(|resource| resource.kind.relation == kind.relation)
            .collect();
        if linked.is_empty() {
            continue;
        }
        let ids: Vec<Uuid> = linked.iter().map(|resource| resource.id).collect();
        let (recent, older) = tokio::try_join!(
            find_alerts(
                reads,
                kind,
                &ids,
                [("createdAt", since("GreaterThanOrEqual", window_start))].into(),
            ),
            async {
                if open.is_empty() {
                    return Ok(Vec::new());
                }
                let still_open = [
                    ("createdAt", since("LessThan", window_start)),
                    ("currentAlertStateId", any_of(&open)),
                ];
                find_alerts(reads, kind, &ids, still_open.into()).await
            },
        )?;
        has_more = has_more || recent.len() > MAX_ALERTS || older.len() > MAX_ALERTS;
        for row in recent.iter().chain(&older) {
            add(&mut alerts, row, subject, &linked, &open);
        }
    }
    alerts.sort_by_key(|alert| std::cmp::Reverse(alert.opened_at));
    has_more = has_more || alerts.len() > MAX_ALERTS;
    alerts.truncate(MAX_ALERTS);
    Ok((alerts, has_more))
}

fn since(operator: &str, at: DateTime<Utc>) -> Value {
    json!({ "_type": operator, "value": iso(at) })
}

/// The project's alert states in which an alert is open.
async fn open_state_ids(reads: &Reads<'_>) -> Result<Vec<Uuid>, DbError> {
    let resolved = resolved_state_ids(reads.pool, "AlertState", reads.project_id).await?;
    let states: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "AlertState" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(reads.project_id)
    .fetch_all(reads.pool)
    .await
    .map_err(|error| DbError::Database(format!("Reading the alert states failed: {error}")))?;
    Ok(states
        .into_iter()
        .filter(|state| !resolved.contains(state))
        .collect())
}

/// The newest alerts on the resources `ids` of `kind` that `conditions` keep, one more than are
/// listed, as each reader of the record may read them.
async fn find_alerts(
    reads: &Reads<'_>,
    kind: &Kind,
    ids: &[Uuid],
    conditions: Vec<(&str, Value)>,
) -> Result<Vec<PgRow>, DbError> {
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(reads.project_id.to_string()));
    query.insert(kind.relation.to_string(), any_of(ids));
    for (column, condition) in conditions {
        query.insert(column.to_string(), condition);
    }
    let mut select = json!({
        "_id": true, "alertNumber": true, "alertNumberWithPrefix": true, "title": true,
        "createdAt": true, "isPrivate": true, "rootCause": true, "currentAlertStateId": true,
        "currentAlertState": { "name": true }, "alertSeverity": { "name": true },
        "monitor": { "name": true },
    });
    select[kind.relation] = json!({ "_id": true });
    read_or_nothing(
        reads.db,
        "Alert",
        query,
        select.as_object().cloned().unwrap_or_default(),
        Some(("createdAt", "DESC")),
        u32::try_from(MAX_ALERTS + 1).unwrap_or(u32::MAX),
        MemoryReader::Audience(reads.audience),
    )
    .await
}

/// Adds the alert `row` that was found on some of `linked`, or, when another kind of resource
/// found it already, what it is on as well (`addAlert`).
fn add<'a>(
    alerts: &mut Vec<RelatedAlert<'a>>,
    row: &PgRow,
    subject: &Subject,
    linked: &[&'a LinkedResource],
    open: &[Uuid],
) {
    let (Some(id), Some(opened_at)) = (id_at(row, "_id"), time_at(row, "createdAt")) else {
        return;
    };
    let is_subject = subject.kind == MemorySubjectKind::Alert && id == subject.id;
    if is_subject || row.get("isPrivate") == Some(&Value::Bool(true)) {
        return;
    }
    let relation = linked.first().map_or("", |resource| resource.kind.relation);
    let named: Vec<Uuid> = of_related(row, relation)
        .filter_map(|related| id_at(related, "_id"))
        .collect();
    let on = linked
        .iter()
        .copied()
        .filter(|resource| named.contains(&resource.id));
    if let Some(known) = alerts.iter_mut().find(|alert| alert.id == id) {
        for resource in on {
            if !known.on.contains(&resource) {
                known.on.push(resource);
            }
        }
        return;
    }
    let name_of = |relation: &str| {
        let related = of_related(row, relation).next()?;
        text_at(related, "name")
            .filter(|name| !name.is_empty())
            .map(str::to_string)
    };
    let prefixed = text_at(row, "alertNumberWithPrefix").filter(|number| !number.is_empty());
    let number = row.get("alertNumber").and_then(Value::as_i64);
    alerts.push(RelatedAlert {
        id,
        named: match (prefixed, number) {
            (Some(number), _) => format!("Alert {number}"),
            (None, Some(number)) => format!("Alert #{number}"),
            (None, None) => "An alert".to_string(),
        },
        title: text_at(row, "title").unwrap_or_default().to_string(),
        severity: name_of("alertSeverity"),
        state: name_of("currentAlertState"),
        is_open: id_at(row, "currentAlertStateId").is_some_and(|state| open.contains(&state)),
        opened_at,
        on: on.collect(),
        root_cause: text_at(row, "rootCause")
            .filter(|cause| !cause.is_empty())
            .map(str::to_string),
        monitor: name_of("monitor"),
    });
}

/// `buildContextSection`.
fn write(
    subject: &Subject,
    openstack: &str,
    alerts: &[RelatedAlert<'_>],
    has_more: bool,
    window_start: DateTime<Utc>,
) -> String {
    let kind = subject.kind.as_str();
    let since = format!(
        "from {} ({LOOKBACK_MINUTES} minutes before this {kind}) to now",
        iso(window_start)
    );
    let mut text = format!("\n\n# Linked infrastructure\nThis {kind} is linked to this infrastructure (its Affected Resources, from its monitors' linked resources and configuration):\n");
    for resource in &subject.resources {
        let _ = writeln!(text, "- {}", resource.describe_for_tools());
    }
    text.push_str(openstack);
    text.push('\n');
    if alerts.is_empty() {
        let _ = writeln!(
            text,
            "No alert on these resources opened {since}, and none of them has an alert still open."
        );
    } else {
        let _ = writeln!(
            text,
            "Alerts on these resources that opened {since}, or are still open, newest first:"
        );
        for alert in alerts {
            let _ = writeln!(text, "- {}", describe(alert, subject));
        }
        if has_more {
            let _ = writeln!(
                text,
                "- (more alerts matched than the {MAX_ALERTS} listed; query_alerts lists the rest)"
            );
        }
    }
    text.push_str("\nAn alert on the infrastructure behind a failing monitor often names the cause: read these alerts first, then the resources' own telemetry around the incident (query_resource_telemetry; for a Docker or Podman host, query_containers for its busiest containers and the ones that stopped reporting). Host metrics such as system.cpu.utilization are reported per state: read them per state, never as one average.");
    text
}

/// One alert on a line (`describeAlert`).
fn describe(alert: &RelatedAlert<'_>, subject: &Subject) -> String {
    let mut line = format!(
        "{} {}",
        alert.named,
        json!(field(Some(&alert.title), MAX_TITLE_LENGTH, None))
    );
    let on: Vec<String> = alert
        .on
        .iter()
        .map(|resource| resource.describe())
        .collect();
    if !on.is_empty() {
        let _ = write!(line, " on {}", on.join(", "));
    }
    let mut facts: Vec<String> = alert.severity.iter().cloned().collect();
    let state = alert.state.as_ref().map(|state| format!(" ({state})"));
    facts.push(format!(
        "{}{}",
        if alert.is_open {
            "still open"
        } else {
            "resolved"
        },
        state.unwrap_or_default()
    ));
    facts.push(format!(
        "opened {} ({})",
        iso(alert.opened_at),
        relative_time(alert.opened_at, subject)
    ));
    if let Some(monitor) = &alert.monitor {
        facts.push(format!(
            "monitor {}",
            json!(field(Some(monitor), MAX_NAME_LENGTH, None))
        ));
    }
    let _ = write!(line, ": {}.", facts.join(", "));
    if let Some(cause) = &alert.root_cause {
        let cause = field(Some(cause), MAX_CAUSE_LENGTH, None);
        let _ = write!(line, " Root cause recorded: {cause}");
    }
    line
}

/// What the run's activity says it read, for people (`buildActivityNote`): the dashboard words it
/// in the reader's language, `message` is the English.
fn activity(subject: &Subject, alerts: &[RelatedAlert<'_>], has_more: bool) -> Value {
    let resources: Vec<Value> = subject
        .resources
        .iter()
        .map(|resource| json!({ "kind": resource.kind.activity, "name": resource.name }))
        .collect();
    let named: Vec<String> = subject
        .resources
        .iter()
        .take(3)
        .map(LinkedResource::in_sentence)
        .collect();
    let more = subject.resources.len() - named.len();
    let on = match named.split_last() {
        Some(_) if more > 0 => format!("{} and {more} more", named.join(", ")),
        Some((last, before)) if !before.is_empty() => format!("{} and {last}", before.join(", ")),
        _ => named.concat(),
    };
    let message = match alerts.len() {
        0 => format!("No open or recent alerts on {on}"),
        count if has_more => format!("Read the {count} newest open or recent alerts on {on}"),
        1 => format!("Read 1 open or recent alert on {on}"),
        count => format!("Read {count} open or recent alerts on {on}"),
    };
    json!({
        "message": message,
        "severity": "Info",
        "linkedInfrastructure": {
            "resources": resources,
            "alertCount": alerts.len(),
            "openAlertCount": alerts.iter().filter(|alert| alert.is_open).count(),
            "hasMoreAlerts": has_more,
            "lookbackMinutes": LOOKBACK_MINUTES,
        },
    })
}
