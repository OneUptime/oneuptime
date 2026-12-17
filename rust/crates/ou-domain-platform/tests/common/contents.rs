//! A status page's contents as Node keeps them (#14031): rows of Node's
//! tables, seeded on PostgreSQL, with the IDs and moments a test reads
//! them back by.

use super::TestResult;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_db_pg::{run_schema_migrations, SqlMigration};
use ou_domain_platform::state::StatusPageRecord;
use ou_domain_platform::testing::TwinStore;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

/// Current incident details read severity history added after the frozen baseline.
pub async fn apply_incident_history_migration(pool: &PgPool) -> TestResult {
    run_schema_migrations(
        pool,
        &[SqlMigration {
            timestamp: 1_809_353_779_301,
            name: "AddIncidentSeverityHistory".to_string(),
            sql: include_str!(
                "../../../ou-db-pg/migrations/1809353779301-AddIncidentSeverityHistory.sql"
            )
            .to_string(),
            non_transactional: false,
        }],
    )
    .await?;
    Ok(())
}

/// A new ID.
pub fn new_id() -> String {
    Uuid::new_v4().to_string()
}

/// A moment as PostgreSQL reads it from JSON, and as Node writes it.
pub fn iso(moment: DateTime<Utc>) -> String {
    moment.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// `{"_type": "ObjectID", "value": id}`.
pub fn oid(id: &str) -> Value {
    json!({ "_type": "ObjectID", "value": id })
}

/// `{"_type": "DateTime", "value": <moment>}`.
pub fn date(moment: DateTime<Utc>) -> Value {
    json!({ "_type": "DateTime", "value": iso(moment) })
}

/// `{"_type": "Color", "value": color}`.
pub fn color(color: &str) -> Value {
    json!({ "_type": "Color", "value": color })
}

/// A public status page of `project`.
pub fn page(id: &str, project: &str, name: &str) -> StatusPageRecord {
    StatusPageRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        name: name.to_string(),
        is_public: true,
        show_announcements: true,
        show_scheduled_maintenance_events: true,
        ..StatusPageRecord::default()
    }
}

/// The rows the announcements tests read, and their IDs.
pub struct Announcements {
    pub now: DateTime<Utc>,
    pub project: String,
    /// The page read.
    pub page: String,
    /// A page of the same project.
    pub other_page: String,
    /// A page that shows no announcements.
    pub quiet_page: String,
    pub operational: String,
    pub monitor: String,
    pub archived_monitor: String,
    pub grouped_monitor: String,
    pub monitor_group: String,
    pub resource_group: String,
    /// The page's resource of `monitor`, in `resource_group`.
    pub resource: String,
    /// The page's resource of `monitor_group`.
    pub group_resource: String,
    /// The page's resource of `archived_monitor`, which it does not list.
    pub archived_resource: String,
    pub file: String,
    /// On the page, two days old, on `monitor`, with `file` attached.
    pub shown: String,
    /// On the page, older than its history.
    pub old: String,
    /// On the page, to be shown tomorrow.
    pub future: String,
    /// On the other page only.
    pub elsewhere: String,
    /// On the page, deleted.
    pub deleted: String,
}

/// Seeds the announcements tests' rows.
pub async fn seed_announcements(store: &TwinStore) -> TestResult<Announcements> {
    let now = Utc::now();
    let world = Announcements {
        now,
        project: new_id(),
        page: new_id(),
        other_page: new_id(),
        quiet_page: new_id(),
        operational: new_id(),
        monitor: new_id(),
        archived_monitor: new_id(),
        grouped_monitor: new_id(),
        monitor_group: new_id(),
        resource_group: new_id(),
        resource: new_id(),
        group_resource: new_id(),
        archived_resource: new_id(),
        file: new_id(),
        shown: new_id(),
        old: new_id(),
        future: new_id(),
        elsewhere: new_id(),
        deleted: new_id(),
    };
    let project = world.project.as_str();
    store
        .seed_status_page(page(&world.page, project, "Announced"))
        .await?;
    store
        .seed_status_page(page(&world.other_page, project, "Elsewhere"))
        .await?;
    store
        .seed_status_page(StatusPageRecord {
            show_announcements: false,
            ..page(&world.quiet_page, project, "Quiet")
        })
        .await?;
    store
        .seed_row(
            "MonitorStatus",
            json!({
                "_id": world.operational, "projectId": project, "name": "Operational",
                "color": "#2ecc71", "priority": 1, "isOperationalState": true,
            }),
        )
        .await?;
    for (monitor, name, is_archived) in [
        (&world.monitor, "API", false),
        (&world.archived_monitor, "Retired", true),
        (&world.grouped_monitor, "Worker", false),
    ] {
        store
            .seed_row(
                "Monitor",
                json!({
                    "_id": monitor, "projectId": project, "name": name,
                    "monitorType": "Manual", "currentMonitorStatusId": world.operational,
                    "isArchived": is_archived, "disableActiveMonitoring": false,
                }),
            )
            .await?;
    }
    store
        .seed_row(
            "MonitorGroup",
            json!({ "_id": world.monitor_group, "projectId": project, "name": "Backend" }),
        )
        .await?;
    for (member, monitor) in [
        (new_id(), &world.grouped_monitor),
        (new_id(), &world.archived_monitor),
    ] {
        store
            .seed_row(
                "MonitorGroupResource",
                json!({
                    "_id": member, "projectId": project,
                    "monitorGroupId": world.monitor_group, "monitorId": monitor,
                }),
            )
            .await?;
    }
    store
        .seed_row(
            "StatusPageGroup",
            json!({
                "_id": world.resource_group, "projectId": project, "statusPageId": world.page,
                "name": "Services", "order": 1, "viewMode": "List",
            }),
        )
        .await?;
    for (resource, minutes_ago, extra) in [
        (
            &world.resource,
            30,
            json!({ "monitorId": world.monitor, "statusPageGroupId": world.resource_group,
                    "displayName": "Public API", "displayDescription": "The **API**",
                    "displayTooltip": "Answers requests" }),
        ),
        (
            &world.group_resource,
            20,
            json!({ "monitorGroupId": world.monitor_group, "displayName": "Backend" }),
        ),
        (
            &world.archived_resource,
            10,
            json!({ "monitorId": world.archived_monitor, "displayName": "Retired" }),
        ),
    ] {
        let mut row = json!({
            "_id": resource, "projectId": project, "statusPageId": world.page, "order": 1,
            "createdAt": iso(now - Duration::minutes(minutes_ago)),
        });
        if let (Some(row), Some(extra)) = (row.as_object_mut(), extra.as_object()) {
            row.extend(extra.clone());
        }
        store.seed_row("StatusPageResource", row).await?;
    }
    store
        .seed_row(
            "File",
            json!({
                "_id": world.file, "projectId": project, "name": "notes.pdf",
                "fileType": "application/pdf", "file": "\\x6869", "isPublic": false,
            }),
        )
        .await?;
    for (announcement, title, shown_at, pages, deleted) in [
        (
            &world.shown,
            "Maintenance window moved",
            now - Duration::days(2),
            vec![&world.page],
            false,
        ),
        (
            &world.old,
            "Old news",
            now - Duration::days(20),
            vec![&world.page],
            false,
        ),
        (
            &world.future,
            "Coming soon",
            now + Duration::days(1),
            vec![&world.page],
            false,
        ),
        (
            &world.elsewhere,
            "Elsewhere",
            now - Duration::days(1),
            vec![&world.other_page],
            false,
        ),
        (
            &world.deleted,
            "Taken back",
            now - Duration::days(1),
            vec![&world.page],
            true,
        ),
    ] {
        store
            .seed_row(
                "StatusPageAnnouncement",
                json!({
                    "_id": announcement, "projectId": project, "title": title,
                    "description": format!("{title}, in **Markdown**"),
                    "showAnnouncementAt": iso(shown_at),
                    "endAnnouncementAt": iso(shown_at + Duration::days(7)),
                    "createdAt": iso(shown_at),
                    "deletedAt": if deleted { Value::String(iso(now)) } else { Value::Null },
                }),
            )
            .await?;
        for page in pages {
            store
                .seed_row(
                    "AnnouncementStatusPage",
                    json!({ "announcementId": announcement, "statusPageId": page }),
                )
                .await?;
        }
    }
    store
        .seed_row(
            "AnnouncementMonitor",
            json!({ "announcementId": world.shown, "monitorId": world.monitor }),
        )
        .await?;
    store
        .seed_row(
            "StatusPageAnnouncementFile",
            json!({ "statusPageAnnouncementId": world.shown, "fileId": world.file }),
        )
        .await?;
    Ok(world)
}
