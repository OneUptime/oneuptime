//! What a record's feed opens with, and its Slack, Microsoft Teams, Mattermost and Matrix channels:
//! what the record is, in the words each kind's service wrote in Node
//! (`IncidentService.createIncidentFeedAsync`, `AlertService.createAlertFeedAsync`,
//! `createEpisodeCreatedFeed`, `createScheduledMaintenanceFeedAsync` and the Created entries of
//! monitors and on-call policies), with links to the resources it affects
//! (`LinkedAffectedResources`).

use crate::entry_text::{first_lines_with_link, EntryText};
use crate::feed::{GREEN_500, RED_500};
use crate::record_entries::{feed_of, page_of, RecordEntry, RecordFeeds};
use crate::DashboardUrl;
use chrono::{DateTime, Utc};
use ou_db_pg::workspace_messaging::{LessDescription, WorkspaceEventType, WorkspaceRecord};
use ou_db_pg::{find_table, DbError, InteractionProps, PgRow, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::{AssertSqlSafe, PgPool};
use uuid::Uuid;

/// A relation of a record to resources of the project (`LinkedAffectedResourceRelation`).
struct Resources {
    column: &'static str,
    /// What a line calls one; none for a monitor, which goes by its name alone.
    label: Option<&'static str>,
    /// Its page in the Dashboard, before its id.
    page: &'static str,
}

const fn resources(column: &'static str, label: &'static str, page: &'static str) -> Resources {
    Resources {
        column,
        label: Some(label),
        page,
    }
}

const fn monitors(column: &'static str) -> Resources {
    Resources {
        column,
        label: None,
        page: "monitors",
    }
}

/// The resources a record can affect, in the order they are listed
/// (`LINKED_AFFECTED_RESOURCE_RELATIONS`).
const AFFECTED: [Resources; 20] = [
    monitors("monitors"),
    monitors("monitor"),
    resources("hosts", "Host", "host"),
    resources("networkDevices", "Network Device", "network-devices"),
    resources("kubernetesClusters", "Kubernetes Cluster", "kubernetes"),
    resources("dockerHosts", "Docker Host", "docker"),
    resources("podmanHosts", "Podman Host", "podman"),
    resources("proxmoxClusters", "Proxmox Cluster", "proxmox"),
    resources("openStackClouds", "OpenStack Cloud", "openstack"),
    resources("vmwareVCenters", "VMware vCenter", "vmware"),
    resources("xcpNgPools", "XCP-ng Pool", "xcp-ng"),
    resources("cephClusters", "Ceph Cluster", "ceph"),
    resources("storageArrays", "Storage Array", "storage-arrays"),
    resources(
        "dockerSwarmClusters",
        "Docker Swarm Cluster",
        "docker-swarm",
    ),
    resources("iotFleets", "IoT Fleet", "iot"),
    resources("databaseServers", "Database", "databases"),
    resources(CLOUD_RESOURCES, "Cloud Resource", "cloud"),
    resources("networkSites", "Network Site", "network-sites/view"),
    resources("services", "Service", "service"),
    resources("serviceLevelObjectives", "SLO", "slos"),
];

/// Cloud's resources and App Platforms' environments are rows of one table.
const CLOUD_RESOURCES: &str = "cloudResources";

/// How a kind of record's Created entry is written.
struct Kind {
    event_type: &'static str,
    /// The heading before the record's number, and after it.
    heading: (&'static str, &'static str),
    number: Option<&'static str>,
    title: &'static str,
    /// The relation that holds its state, and what the entry calls it.
    state: Option<(&'static str, &'static str)>,
    severity: Option<&'static str>,
    says_labels: bool,
    color: &'static str,
}

fn kind_of(record: WorkspaceEventType) -> Option<Kind> {
    let base = Kind {
        event_type: "IncidentCreated",
        heading: ("#### 🚨 Incident ", " Created:"),
        number: Some("incidentNumber"),
        title: "title",
        state: Some(("currentIncidentState", "🔴 **Incident State**: ")),
        severity: Some("incidentSeverity"),
        says_labels: false,
        color: RED_500,
    };
    let episode = ("#### Episode ", " Created");
    Some(match record {
        WorkspaceEventType::Incident => base,
        WorkspaceEventType::Alert => Kind {
            event_type: "AlertCreated",
            heading: ("#### 🚨 Alert ", " Created:"),
            number: Some("alertNumber"),
            state: Some(("currentAlertState", "🔴 **Alert State**: ")),
            severity: Some("alertSeverity"),
            ..base
        },
        WorkspaceEventType::IncidentEpisode => Kind {
            event_type: "EpisodeCreated",
            heading: episode,
            number: Some("episodeNumber"),
            state: Some(("currentIncidentState", "🔴 **Episode State**: ")),
            ..base
        },
        WorkspaceEventType::AlertEpisode => Kind {
            event_type: "EpisodeCreated",
            heading: episode,
            number: Some("episodeNumber"),
            state: Some(("currentAlertState", "🔴 **Episode State**: ")),
            severity: Some("alertSeverity"),
            ..base
        },
        WorkspaceEventType::ScheduledMaintenance => Kind {
            event_type: "ScheduledMaintenanceCreated",
            heading: ("#### 🕒 Scheduled Maintenance ", " Created:"),
            number: Some("scheduledMaintenanceNumber"),
            state: Some((
                "currentScheduledMaintenanceState",
                "⏳ **Scheduled Maintenance State**: ",
            )),
            severity: None,
            ..base
        },
        WorkspaceEventType::Monitor => Kind {
            event_type: "MonitorCreated",
            heading: ("#### 🌎 Monitor Created:", ""),
            number: None,
            title: "name",
            state: Some(("currentMonitorStatus", "➡️ **Monitor Status**: ")),
            severity: None,
            says_labels: true,
            color: GREEN_500,
        },
        WorkspaceEventType::OnCallDutyPolicy => Kind {
            event_type: "OnCallDutyPolicyCreated",
            heading: ("#### 📞 On-Call Policy Created:", ""),
            number: None,
            title: "name",
            state: None,
            severity: None,
            says_labels: true,
            color: GREEN_500,
        },
        WorkspaceEventType::SecurityCase
        | WorkspaceEventType::SecurityHunt
        | WorkspaceEventType::ServiceLevelObjective => return None,
    })
}

/// The first entry of a record's feed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreatedEntry {
    /// The entry's type.
    pub event_type: &'static str,
    /// What it says.
    pub markdown: String,
    /// What it says in a channel whose rules ask for less of the record's description; none where
    /// it says nothing of one.
    pub less_description: Option<LessDescription>,
    /// Its color in the feed.
    pub display_color: &'static str,
    /// Who created the record.
    pub user_id: Option<String>,
    /// When it was created.
    pub created_at: Option<DateTime<Utc>>,
}

fn text<'a>(row: &'a PgRow, column: &str) -> &'a str {
    row.get(column)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
}

/// The name of the record a relation holds.
fn name_in<'a>(row: &'a PgRow, relation: &str) -> &'a str {
    row.get(relation)
        .and_then(|related| related.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
}

/// The records a relation holds: a list, or the one.
fn related<'a>(row: &'a PgRow, relation: &str) -> Vec<&'a Map<String, Value>> {
    match row.get(relation) {
        Some(Value::Array(related)) => related.iter().filter_map(Value::as_object).collect(),
        Some(Value::Object(related)) => vec![related],
        _ => Vec::new(),
    }
}

/// `before` and a text somebody typed, which reads as typed.
fn line(before: &str, typed: &str) -> String {
    FeedMarkdown::template(&[before, ""], &[MarkdownArg::Text(typed)]).into_string()
}

fn link(title: &str, url: &str) -> String {
    FeedMarkdown::template(
        &["- [", "](", ")"],
        &[MarkdownArg::Text(title), MarkdownArg::Text(url)],
    )
    .into_string()
}

pub(crate) fn moment(row: &PgRow, column: &str) -> Option<DateTime<Utc>> {
    let value = row.get(column)?;
    let text = value
        .as_str()
        .or_else(|| value.get("value").and_then(Value::as_str))?;
    Some(DateTime::parse_from_rfc3339(text).ok()?.with_timezone(&Utc))
}

/// A moment as the feed and the emails write it: "Jan 5, 2027, 10:00 AM UTC".
pub(crate) fn moment_text(at: DateTime<Utc>) -> String {
    at.format("%b %-d, %Y, %-I:%M %p UTC").to_string()
}

/// A date of the record, as the feed writes it.
pub(crate) fn date(row: &PgRow, column: &str) -> Option<String> {
    moment(row, column).map(moment_text)
}

/// A related record, as an entry reads it.
fn named() -> Value {
    json!({ "_id": true, "name": true, "projectId": true })
}

/// What to read of a record of `table` to name what it affects ([`affected_lines`]).
pub(crate) fn select_affected(table: &PgTableDescriptor) -> Map<String, Value> {
    AFFECTED
        .iter()
        .filter(|resources| ou_db_pg::find_relation(table, resources.column).is_some())
        .map(|resources| {
            let mut resource = named();
            if resources.column == CLOUD_RESOURCES {
                resource["cloudResourceKind"] = json!(true);
            }
            (resources.column.to_string(), resource)
        })
        .collect()
}

/// The resources a record affects, each linked: those of its own project, as the record is read
/// as OneUptime.
pub(crate) fn affected_lines(
    dashboard: &DashboardUrl,
    project_id: &str,
    row: &PgRow,
) -> Vec<String> {
    let mut lines = Vec::new();
    for relation in &AFFECTED {
        for resource in related(row, relation.column) {
            let of = |key: &str| {
                resource
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or_default()
            };
            let id = of("_id");
            if id.is_empty() || !of("projectId").eq_ignore_ascii_case(project_id) {
                continue;
            }
            let is_environment =
                relation.column == CLOUD_RESOURCES && of("cloudResourceKind") != "resource";
            let (label, page) = if is_environment {
                (Some("Cloud Environment"), "app-platforms")
            } else {
                (relation.label, relation.page)
            };
            let title = match label {
                Some(label) => format!("{label} {}", of("name")).trim().to_string(),
                None => of("name").to_string(),
            };
            let url = dashboard.add_route(&format!("/{project_id}/{page}/{id}"));
            lines.push(link(&title, &url));
        }
    }
    lines
}

/// Whether the messages about a kind of record say its description.
pub(crate) fn says_description(record: WorkspaceEventType) -> bool {
    kind_of(record).is_some()
}

fn entry_of(
    record: WorkspaceEventType,
    record_id: &str,
    kind: &Kind,
    dashboard: &DashboardUrl,
    row: &PgRow,
) -> CreatedEntry {
    let project_id = text(row, "projectId");
    let is_episode = matches!(
        record,
        WorkspaceEventType::IncidentEpisode | WorkspaceEventType::AlertEpisode
    );
    let number = kind.number.map_or_else(String::new, |number| {
        let prefixed = text(row, &format!("{number}WithPrefix"));
        if prefixed.is_empty() {
            let plain = row.get(number).map(ToString::to_string).unwrap_or_default();
            format!("#{}", plain.trim_matches('"'))
        } else {
            prefixed.to_string()
        }
    });
    let title = match (text(row, kind.title), kind.title) {
        ("", "name") => "No name provided.",
        ("", _) => "No title provided.",
        (title, _) => title,
    };
    let heading = FeedMarkdown::template(
        &[kind.heading.0, kind.heading.1],
        &[MarkdownArg::Text(&number)],
    );
    let title = FeedMarkdown::template(&["**", "**"], &[MarkdownArg::Text(title)]);
    let mut entry = EntryText::default();
    entry.push_str(&format!("{heading}\n\n{title}"));
    let description = match text(row, "description") {
        "" if is_episode => None,
        "" => Some("No description provided."),
        description => Some(description),
    };
    if let Some(description) = description {
        let record = WorkspaceRecord::new(project_id, record, record_id);
        let first_lines = first_lines_with_link(description, &page_of(dashboard, &record));
        let after_title = if is_episode { "\n\n" } else { ":\n\n" };
        let less = LessDescription {
            first_lines: format!("{after_title}{first_lines}"),
            none: String::new(),
        };
        entry.push_description(&format!("{after_title}{description}"), &less);
    }
    let mut said: Vec<String> = Vec::new();
    if is_episode && row.get("isManuallyCreated") == Some(&json!(true)) {
        said.push("This episode was manually created.".to_string());
    }
    if record == WorkspaceEventType::ScheduledMaintenance {
        for (column, before) in [
            ("startsAt", "**Starts At**: "),
            ("endsAt", "**Ends At**: "),
            ("publishOnStatusPageAt", "**Publish on Status Page At**: "),
        ] {
            said.extend(date(row, column).map(|at| line(before, &at)));
        }
    }
    if let Some((relation, before)) = kind.state {
        let state = name_in(row, relation);
        if !state.is_empty() {
            said.push(line(before, state));
        }
    }
    if let Some(severity) = kind.severity.map(|relation| name_in(row, relation)) {
        if !severity.is_empty() {
            said.push(line("⚠️ **Severity**: ", severity));
        }
    }
    if record == WorkspaceEventType::Monitor && !text(row, "monitorType").is_empty() {
        said.push(line("⚙️ **Monitor Type**: ", text(row, "monitorType")));
    }
    if kind.says_labels {
        let labels: Vec<String> = related(row, "labels")
            .iter()
            .filter_map(|label| label.get("name").and_then(Value::as_str))
            .map(|name| line("- ", name))
            .collect();
        if !labels.is_empty() {
            said.push(format!("🏷️ **Labels**:\n{}", labels.join("\n")));
        }
    } else {
        let affected = affected_lines(dashboard, project_id, row);
        if !affected.is_empty() {
            said.push(format!(
                "🌎 **Resources Affected**:\n{}",
                affected.join("\n")
            ));
        }
    }
    if row.get("isScopedToStatusPages") == Some(&json!(true)) {
        let pages: Vec<String> = related(row, "statusPages")
            .iter()
            .filter_map(|page| {
                let name = page
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|name| !name.trim().is_empty())
                    .unwrap_or("Untitled status page");
                let id = page.get("_id").and_then(Value::as_str)?;
                Some(link(
                    name,
                    &dashboard.add_route(&format!("/{project_id}/status-pages/{id}")),
                ))
            })
            .collect();
        said.push(format!(
            "📣 **Limited to Status Pages**:\n{}",
            if pages.is_empty() {
                "- None: the status pages it was limited to have been deleted, so it is not shown on any status page.".to_string()
            } else {
                pages.join("\n")
            }
        ));
    }
    for (column, heading) in [
        ("rootCause", "📄 **Root Cause**:"),
        ("remediationNotes", "🎯 **Remediation Notes**:"),
    ] {
        // An episode's are written once it is under way: its Created entry has none.
        let written = text(row, column);
        if !is_episode && !written.is_empty() {
            said.push(format!("{heading}\n\n{written}"));
        }
    }
    for paragraph in said {
        entry.push_str(&format!("\n\n{paragraph}"));
    }
    CreatedEntry {
        event_type: kind.event_type,
        markdown: entry.markdown,
        less_description: entry.less_description,
        display_color: kind.color,
        user_id: Some(text(row, "createdByUserId"))
            .filter(|user_id| !user_id.is_empty())
            .map(str::to_string),
        created_at: moment(row, "createdAt"),
    }
}

/// What a kind of record's entry reads of it.
fn select_of(
    record: WorkspaceEventType,
    table: &PgTableDescriptor,
    kind: &Kind,
) -> Map<String, Value> {
    let mut select = Map::new();
    let mut read = |column: &str, value: Value| {
        let is_there = table.find_column(column).is_some()
            || table
                .relations()
                .iter()
                .any(|relation| relation.property_name == column);
        if is_there {
            select.insert(column.to_string(), value);
        }
    };
    for column in [
        "projectId",
        "createdAt",
        "createdByUserId",
        "description",
        "rootCause",
        "remediationNotes",
        "isManuallyCreated",
        "isScopedToStatusPages",
        kind.title,
    ] {
        read(column, json!(true));
    }
    if let Some(number) = kind.number {
        read(number, json!(true));
        read(&format!("{number}WithPrefix"), json!(true));
    }
    for relation in kind
        .state
        .iter()
        .map(|(relation, _)| *relation)
        .chain(kind.severity)
    {
        read(relation, json!({ "_id": true, "name": true }));
    }
    match record {
        WorkspaceEventType::Incident => read("statusPages", named()),
        WorkspaceEventType::ScheduledMaintenance => {
            for column in ["startsAt", "endsAt", "publishOnStatusPageAt"] {
                read(column, json!(true));
            }
        }
        WorkspaceEventType::Monitor => read("monitorType", json!(true)),
        _ => {}
    }
    if kind.says_labels {
        read("labels", named());
    } else {
        select.extend(select_affected(table));
    }
    select
}

/// The entry a record's feed opens with, as the record is now; none for a record that is gone, or
/// of a kind whose feed opens with none.
pub async fn created_entry(
    service: &PgService,
    dashboard: &DashboardUrl,
    record: WorkspaceEventType,
    record_id: &str,
) -> Result<Option<CreatedEntry>, DbError> {
    let (Some(kind), Some(table)) = (kind_of(record), record.table().and_then(find_table)) else {
        return Ok(None);
    };
    let query = Map::from_iter([("_id".to_string(), json!(record_id))]);
    let found = service
        .find_by(
            table,
            query,
            Some(&select_of(record, table, &kind)),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    Ok(found
        .rows
        .first()
        .map(|row| entry_of(record, record_id, &kind, dashboard, row)))
}

impl RecordFeeds {
    /// Writes what a new record's feed opens with, as of when it was created. Its channels hear it
    /// from the record's follow-up job ([`crate::record_follow_up`]).
    pub async fn write_created(
        &self,
        service: &PgService,
        record: &WorkspaceRecord,
        props: &InteractionProps,
    ) {
        match created_entry(service, &self.dashboard_url, record.event_type, &record.id).await {
            Ok(Some(created)) => {
                let mut entry = RecordEntry::new(created.event_type, created.markdown)
                    .color(created.display_color)
                    .made_by(created.user_id.as_deref(), props);
                if let Some(created_at) = created.created_at {
                    entry = entry.at(created_at);
                }
                self.write(service, record, entry).await;
            }
            Ok(None) => {}
            Err(error) => tracing::error!(
                record_id = %record.id,
                event_type = record.event_type.as_str(),
                error = %error,
                "a new record could not be read for what its feed opens with"
            ),
        }
    }

    /// Whether a record's feed says that it was created. An episode's says which grouping rule
    /// opened it in an entry of the same type, which is not this one.
    pub async fn has_created_entry(
        &self,
        service: &PgService,
        record: &WorkspaceRecord,
    ) -> Result<bool, DbError> {
        let Some(kind) = kind_of(record.event_type) else {
            return Ok(false);
        };
        let heading = heading_told_by(record.event_type, &kind);
        self.has_entry(service, record, kind.event_type, |said| {
            said.starts_with(heading)
        })
        .await
    }
}

/// What the entry that says a record was created begins with, where another entry is of the same
/// type: an episode's feed says in one which grouping rule opened it.
fn heading_told_by(record: WorkspaceEventType, kind: &Kind) -> &'static str {
    match record {
        WorkspaceEventType::IncidentEpisode | WorkspaceEventType::AlertEpisode => kind.heading.0,
        _ => "",
    }
}

/// The records of a kind created from `since` until `until` whose feed does not say so
/// ([`RecordFeeds::has_created_entry`]), each with its project: their creates came to no end.
///
/// # Errors
///
/// When the database cannot be read.
pub async fn records_without_created_entry(
    pool: &PgPool,
    record: WorkspaceEventType,
    since: DateTime<Utc>,
    until: DateTime<Utc>,
) -> Result<Vec<(Uuid, Uuid)>, sqlx::Error> {
    let (Some(kind), Some(feed), Some(table)) = (kind_of(record), feed_of(record), record.table())
    else {
        return Ok(Vec::new());
    };
    // Project by project, as the tables are indexed.
    sqlx::query_as(AssertSqlSafe(format!(
        r#"SELECT p."_id", r."_id" FROM "Project" p CROSS JOIN LATERAL (
               SELECT "_id" FROM "{table}" r
               WHERE r."projectId" = p."_id" AND r."createdAt" >= $1 AND r."createdAt" < $2
                 AND r."deletedAt" IS NULL
                 AND NOT EXISTS (
                     SELECT 1 FROM "{feed_table}" f
                     WHERE f."{record_column}" = r."_id" AND f."{event_type_column}" = $3
                       AND starts_with(f."feedInfoInMarkdown", $4) AND f."deletedAt" IS NULL
                 )
           ) r WHERE p."deletedAt" IS NULL"#,
        feed_table = feed.table,
        record_column = feed.record_column,
        event_type_column = feed.event_type_column,
    )))
    .bind(since)
    .bind(until)
    .bind(kind.event_type)
    .bind(heading_told_by(record, &kind))
    .fetch_all(pool)
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";

    fn entry(record: WorkspaceEventType, row: Value) -> CreatedEntry {
        let mut row = row.as_object().cloned().unwrap_or_default();
        row.insert("projectId".to_string(), json!(PROJECT));
        let Some(kind) = kind_of(record) else {
            unreachable!("every record with a feed has its kind");
        };
        let dashboard = DashboardUrl::new(true, "ou.test");
        entry_of(record, "r1", &kind, &dashboard, &row)
    }

    #[test]
    fn an_incident_is_told_with_what_it_affects() {
        let said = entry(
            WorkspaceEventType::Incident,
            json!({
                "title": "Checkout *is* down",
                "description": "500s since **10:00**",
                "incidentNumber": 42,
                "incidentNumberWithPrefix": "INC-42",
                "currentIncidentState": { "name": "Identified" },
                "incidentSeverity": { "name": "Critical" },
                "monitors": [
                    { "_id": "m1", "name": "API", "projectId": PROJECT },
                    { "_id": "m2", "name": "Elsewhere", "projectId": "other" },
                ],
                "cloudResources": [
                    { "_id": "c1", "name": "prod", "projectId": PROJECT, "cloudResourceKind": "environment" },
                ],
                "rootCause": "A bad deploy",
                "createdByUserId": "ana",
            }),
        );
        assert_eq!(
            said.markdown,
            format!(
                "#### 🚨 Incident INC-42 Created:\n\n**Checkout \\*is\\* down**:\n\n\
                 500s since **10:00**\n\n🔴 **Incident State**: Identified\n\n\
                 ⚠️ **Severity**: Critical\n\n🌎 **Resources Affected**:\n\
                 - [API](https://ou.test/dashboard/{PROJECT}/monitors/m1)\n\
                 - [Cloud Environment prod](https://ou.test/dashboard/{PROJECT}/app-platforms/c1)\n\n\
                 📄 **Root Cause**:\n\nA bad deploy"
            )
        );
        assert_eq!(said.event_type, "IncidentCreated");
        assert_eq!(said.user_id.as_deref(), Some("ana"));
        let scoped = entry(
            WorkspaceEventType::Incident,
            json!({ "incidentNumber": 7, "isScopedToStatusPages": true }),
        );
        assert!(
            scoped
                .markdown
                .starts_with("#### 🚨 Incident #7 Created:\n\n**No title provided.**:\n\nNo description provided."),
            "{}",
            scoped.markdown
        );
        assert!(scoped.markdown.contains("- None: the status pages"));
    }

    #[test]
    fn a_record_is_told_with_as_much_of_its_description_as_a_rule_asks_for() {
        let told = |record: WorkspaceEventType, description: &str| {
            let row = json!({
                "title": "Checkout is down", "name": "Checkout is down",
                "incidentNumberWithPrefix": "INC-42", "episodeNumber": 3,
                "description": description,
                "currentIncidentState": { "name": "Identified" },
                "rootCause": "A bad deploy",
            });
            let said = entry(record, row);
            let less = said.less_description.unwrap_or_default();
            [said.markdown, less.first_lines, less.none]
        };
        let incident = WorkspaceEventType::Incident;
        let heading = "#### 🚨 Incident INC-42 Created:\n\n**Checkout is down**";
        let rest = "🔴 **Incident State**: Identified\n\n📄 **Root Cause**:\n\nA bad deploy";
        let page = format!("https://ou.test/dashboard/{PROJECT}/incidents/r1");
        assert_eq!(
            told(incident, "1\n2\n3\n4\n5\n6"),
            [
                format!("{heading}:\n\n1\n2\n3\n4\n5\n6\n\n{rest}"),
                format!(
                    "{heading}:\n\n1\n2\n3\n4\n5\n\n[Read the full description]({page})\n\n{rest}"
                ),
                format!("{heading}\n\n{rest}"),
            ]
        );
        // A short one is all there, and only a rule that asks for it hears that there is none.
        let short = format!("{heading}:\n\n500s\n\n{rest}");
        let without = format!("{heading}\n\n{rest}");
        assert_eq!(
            told(incident, "500s"),
            [short.clone(), short, without.clone()]
        );
        let empty = format!("{heading}:\n\nNo description provided.\n\n{rest}");
        assert_eq!(told(incident, " "), [empty.clone(), empty, without]);
        // An episode without one never says so.
        let episode = entry(
            WorkspaceEventType::IncidentEpisode,
            json!({ "title": "Down" }),
        );
        assert_eq!(episode.less_description, None);

        for kind in WorkspaceEventType::ALL
            .into_iter()
            .filter(|kind| says_description(*kind))
        {
            let [all, first_lines, none] = told(kind, "1\n2\n3\n4\n5\n6 is the last");
            assert!(all.contains("6 is the last"), "{all}");
            assert!(
                first_lines.contains("5\n\n[Read the full description](https://ou.test/")
                    && !first_lines.contains("6 is the last"),
                "{first_lines}"
            );
            assert!(
                !none.contains("5\n") && none.contains("**Checkout is down**"),
                "{none}"
            );
        }
    }

    #[test]
    fn each_kind_is_told_in_its_own_words() {
        assert_eq!(
            entry(
                WorkspaceEventType::AlertEpisode,
                json!({
                    "title": "Latency", "episodeNumber": 3, "isManuallyCreated": true,
                    "currentAlertState": { "name": "Created" }, "rootCause": "later",
                }),
            )
            .markdown,
            "#### Episode #3 Created\n\n**Latency**\n\nThis episode was manually created.\n\n\
             🔴 **Episode State**: Created"
        );
        assert_eq!(
            entry(
                WorkspaceEventType::ScheduledMaintenance,
                json!({
                    "title": "Upgrade", "scheduledMaintenanceNumberWithPrefix": "SM-9",
                    "startsAt": "2026-12-20T10:00:00.000Z",
                    "endsAt": { "_type": "DateTime", "value": "2026-12-20T11:30:00.000Z" },
                    "currentScheduledMaintenanceState": { "name": "Scheduled" },
                }),
            )
            .markdown,
            "#### 🕒 Scheduled Maintenance SM-9 Created:\n\n**Upgrade**:\n\n\
             No description provided.\n\n**Starts At**: Dec 20, 2026, 10:00 AM UTC\n\n\
             **Ends At**: Dec 20, 2026, 11:30 AM UTC\n\n\
             ⏳ **Scheduled Maintenance State**: Scheduled"
        );
        let monitor = entry(
            WorkspaceEventType::Monitor,
            json!({
                "name": "API", "monitorType": "Website",
                "currentMonitorStatus": { "name": "Operational" },
                "labels": [{ "_id": "l", "name": "eu" }],
            }),
        );
        assert_eq!(
            monitor.markdown,
            "#### 🌎 Monitor Created:\n\n**API**:\n\nNo description provided.\n\n\
             ➡️ **Monitor Status**: Operational\n\n⚙️ **Monitor Type**: Website\n\n\
             🏷️ **Labels**:\n- eu"
        );
        assert_eq!(monitor.display_color, GREEN_500);
        assert!(kind_of(WorkspaceEventType::SecurityHunt).is_none());

        // Scoped status pages (populated, untitled, and empty-deleted), Alert single-object relation,
        // ScheduledMaintenance publishOnStatusPageAt + remediationNotes, and IncidentEpisode suppression.
        let scoped_inc = entry(
            WorkspaceEventType::Incident,
            json!({
                "title": "Edge outage",
                "isScopedToStatusPages": true,
                "statusPages": [
                    { "_id": "sp1", "name": "Main Status" },
                    { "_id": "sp2", "name": "   " }
                ],
                "remediationNotes": "Rollback v2",
                "createdAt": "2026-12-20T10:00:00Z"
            }),
        );
        assert!(scoped_inc.markdown.contains("Main Status"));
        assert!(scoped_inc.markdown.contains("Untitled status page"));
        assert!(scoped_inc.markdown.contains("Rollback v2"));
        assert!(scoped_inc.created_at.is_some());

        let scoped_empty = entry(
            WorkspaceEventType::Incident,
            json!({
                "title": "Hidden outage",
                "isScopedToStatusPages": true,
                "statusPages": []
            }),
        );
        assert!(scoped_empty
            .markdown
            .contains("not shown on any status page"));

        let alert = entry(
            WorkspaceEventType::Alert,
            json!({
                "title": "CPU high",
                "alertNumber": 9,
                "monitor": { "_id": "m1", "name": "Worker", "projectId": PROJECT },
                "currentAlertState": { "name": "Triggered" },
                "alertSeverity": { "name": "Warning" },
                "isManuallyCreated": true
            }),
        );
        assert!(alert.markdown.contains("Worker"));
        assert!(alert.markdown.contains("#9"));

        let episode = entry(
            WorkspaceEventType::IncidentEpisode,
            json!({
                "title": "Episode 1",
                "episodeNumber": 3,
                "rootCause": "Ignored on episode create",
                "remediationNotes": "Also ignored"
            }),
        );
        assert!(!episode.markdown.contains("Ignored on episode create"));

        let maint = entry(
            WorkspaceEventType::ScheduledMaintenance,
            json!({
                "title": "DB Upgrade",
                "startsAt": "2026-12-20T10:00:00Z",
                "endsAt": "2026-12-20T11:30:00Z",
                "publishOnStatusPageAt": "2026-12-19T10:00:00Z"
            }),
        );
        assert!(maint.markdown.contains("Dec 19, 2026"));

        let policy = entry(
            WorkspaceEventType::OnCallDutyPolicy,
            json!({
                "name": "Primary",
                "labels": [{ "_id": "l1", "name": "core" }]
            }),
        );
        assert!(policy.markdown.contains("Primary"));
    }

    #[test]
    fn what_an_entry_reads_is_there_to_read() {
        for record in WorkspaceEventType::ALL {
            let (Some(kind), Some(table)) = (kind_of(record), record.table().and_then(find_table))
            else {
                continue;
            };
            let select = select_of(record, table, &kind);
            assert!(select.contains_key(kind.title), "{record:?}");
            if let Some((state, _)) = kind.state {
                assert!(select.contains_key(state), "{record:?} {state}");
            }
            if let Some(severity) = kind.severity {
                assert!(select.contains_key(severity), "{record:?} {severity}");
            }
            assert_eq!(
                select.contains_key("monitors") || select.contains_key("monitor"),
                matches!(
                    record,
                    WorkspaceEventType::Incident
                        | WorkspaceEventType::Alert
                        | WorkspaceEventType::ScheduledMaintenance
                ),
                "{record:?}"
            );
        }
    }
}
