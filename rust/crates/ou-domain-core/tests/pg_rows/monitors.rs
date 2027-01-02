//! Monitors and what hangs off them: rows Node's `MonitorService`,
//! `MonitorProbeService`, `MonitorStatusTimelineService`,
//! `MonitorTemplateService`, `MonitorGroupService`, `ProbeService` and
//! `PacketCaptureService` write, read by `PgCoreStore`, and what it writes,
//! as they write it.

use super::{node_project, node_user, pool, TestResult, PROJECT, USER};
use chrono::{DateTime, Utc};
use ou_db_pg::{AuditEvent, AuditUpdate, InteractionProps, RecordingAuditEmitter};
use ou_domain_core::monitor_lifecycle::refresh_monitor_current_status;
use ou_domain_core::pg_store::{
    PgCoreStore, NOT_A_UUID_MESSAGE, REFERS_TO_NOTHING_MESSAGE, STORE_UNAVAILABLE_MESSAGE,
};
use ou_domain_core::{
    AuditLogEntry, DomainError, MonitorRecord, MonitorStatusTimelineRow, MonitorStore,
    MonitorTemplateChangeRecord, MonitorTemplateRecord, ProjectRecord, ProjectStore,
};
use ou_testkit::or_skip;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
const UP: &str = "5a000000-0000-4000-8000-0000000000a1";
const DOWN: &str = "5a000000-0000-4000-8000-0000000000a2";
const API_MONITOR: &str = "40000000-0000-4000-8000-0000000000a1";
const SITE_MONITOR: &str = "40000000-0000-4000-8000-0000000000a2";
const MANUAL_MONITOR: &str = "40000000-0000-4000-8000-0000000000a3";
const SECOND_API_MONITOR: &str = "40000000-0000-4000-8000-0000000000a4";
const OTHER_PROJECTS_MONITOR: &str = "40000000-0000-4000-8000-0000000000b1";
const FROM_PROBE: &str = "31000000-0000-4000-8000-0000000000f1";
const TO_PROBE: &str = "31000000-0000-4000-8000-0000000000f2";
const LABEL: &str = "6c000000-0000-4000-8000-0000000000a1";
const OTHER_LABEL: &str = "6c000000-0000-4000-8000-0000000000a2";
const TEMPLATE: &str = "7e000000-0000-4000-8000-0000000000a1";
const CHANGE: &str = "7c000000-0000-4000-8000-0000000000a1";
const GROUP: &str = "6a000000-0000-4000-8000-0000000000a1";
const CAPTURE: &str = "9c000000-0000-4000-8000-0000000000a1";
const EVENT: &str = "e0000000-0000-4000-8000-0000000000a1";
const NEXT_EVENT: &str = "e0000000-0000-4000-8000-0000000000a2";
const NODES_EVENT: &str = "e0000000-0000-4000-8000-0000000000a3";
const UNSAVED_EVENT: &str = "e0000000-0000-4000-8000-0000000000a4";
const MISSING: &str = "99999999-9999-4999-8999-999999999999";
/// 2026-01-01T00:00:00Z.
const JANUARY_FIRST_MS: i64 = 1_767_225_600_000;

fn id(raw: &str) -> Result<Uuid, uuid::Error> {
    Uuid::parse_str(raw)
}

fn time(raw: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    Ok(DateTime::parse_from_rfc3339(raw)?.with_timezone(&Utc))
}

fn not_a_uuid<T>(result: Result<T, DomainError>) -> bool {
    matches!(result, Err(DomainError::BadData(m)) if m == NOT_A_UUID_MESSAGE)
}

fn refers_to_nothing<T>(result: Result<T, DomainError>) -> bool {
    matches!(result, Err(DomainError::BadData(m)) if m == REFERS_TO_NOTHING_MESSAGE)
}

/// A project's monitor status, as `MonitorStatusService` makes one.
async fn node_status(pool: &PgPool, status: &str, project: &str, up: bool) -> TestResult {
    let (name, color, priority) = if up {
        ("Operational", "#2ecc71", 1_i32)
    } else {
        ("Offline", "#e74c3c", 2_i32)
    };
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color",
           "isOperationalState", "isOfflineState", "priority", "version")
           VALUES ($1, $2, $3, lower($3), $4, $5, NOT $5, $6, 1)"#,
    )
    .bind(id(status)?)
    .bind(id(project)?)
    .bind(name)
    .bind(color)
    .bind(up)
    .bind(priority)
    .execute(pool)
    .await?;
    Ok(())
}

/// A probe as `ProbeService.create` makes one: a global one is no project's.
async fn node_probe(pool: &PgPool, probe: &str, project: Option<&str>, name: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "key", "name", "slug", "probeVersion", "projectId",
           "isGlobalProbe", "connectionStatus", "version")
           VALUES ($1, $2, $3, lower($3), '1.0.0', $4, $5, 'connected', 1)"#,
    )
    .bind(id(probe)?)
    .bind(Uuid::new_v4().simple().to_string())
    .bind(name)
    .bind(project.map(id).transpose()?)
    .bind(project.is_none())
    .execute(pool)
    .await?;
    Ok(())
}

/// A label of `project`, as `LabelService` makes one.
async fn node_label(pool: &PgPool, label: &str, project: &str, name: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
           VALUES ($1, $2, $3, lower($3), '#000000', 1)"#,
    )
    .bind(id(label)?)
    .bind(id(project)?)
    .bind(name)
    .execute(pool)
    .await?;
    Ok(())
}

/// A monitor as `MonitorService.create` makes one, of type `kind`, in status
/// `status`.
async fn node_monitor(
    pool: &PgPool,
    monitor: &str,
    project: &str,
    name: &str,
    kind: &str,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
           "currentMonitorStatusId", "version", "createdByActorType")
           VALUES ($1, $2, $3, lower($3), $4, $5, 1, 'User')"#,
    )
    .bind(id(monitor)?)
    .bind(id(project)?)
    .bind(name)
    .bind(kind)
    .bind(id(UP)?)
    .execute(pool)
    .await?;
    Ok(())
}

/// Probe `probe` added to monitor `monitor` at `at`, as
/// `MonitorProbeService` adds one.
async fn node_monitor_probe(pool: &PgPool, monitor: &str, probe: &str, at: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("projectId", "probeId", "monitorId", "isEnabled",
           "lastPingAt", "nextPingAt", "version", "createdAt", "updatedAt")
           SELECT m."projectId", $2, m."_id", true, $3, $3, 1, $3, $3
           FROM "Monitor" m WHERE m."_id" = $1"#,
    )
    .bind(id(monitor)?)
    .bind(id(probe)?)
    .bind(time(at)?)
    .execute(pool)
    .await?;
    Ok(())
}

/// A template as `MonitorTemplateService.create` makes one.
async fn node_template(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "MonitorTemplate" ("_id", "projectId", "templateName", "slug",
           "monitorType", "version") VALUES ($1, $2, 'API checks', 'api-checks', 'API', 1)"#,
    )
    .bind(id(TEMPLATE)?)
    .bind(id(PROJECT)?)
    .execute(pool)
    .await?;
    Ok(())
}

async fn monitor_version(pool: &PgPool, monitor: &str) -> Result<i32, Box<dyn std::error::Error>> {
    Ok(
        sqlx::query_scalar(r#"SELECT "version" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(id(monitor)?)
            .fetch_one(pool)
            .await?,
    )
}

/// The rows of a monitor's probes, oldest first: the probe, its project,
/// and whether it is enabled and due.
async fn probe_rows(
    pool: &PgPool,
    monitor: &str,
) -> Result<Vec<(Uuid, Uuid, bool, bool)>, Box<dyn std::error::Error>> {
    Ok(sqlx::query_as(
        r#"SELECT "probeId", "projectId", "isEnabled", "nextPingAt" IS NOT NULL
           FROM "MonitorProbe" WHERE "monitorId" = $1 ORDER BY "createdAt", "_id""#,
    )
    .bind(id(monitor)?)
    .fetch_all(pool)
    .await?)
}

async fn label_rows(
    pool: &PgPool,
    table: &str,
    column: &str,
    owner: &str,
) -> Result<Vec<Uuid>, Box<dyn std::error::Error>> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "labelId" FROM "{table}" WHERE "{column}" = $1 ORDER BY "labelId""#
    )))
    .bind(id(owner)?)
    .fetch_all(pool)
    .await?)
}

/// A status event as written: its ID, when it ended, why, whether its
/// owner was told, its version and who wrote it.
type TimelineRowWritten = (
    Uuid,
    Option<DateTime<Utc>>,
    Option<String>,
    bool,
    i32,
    String,
);

/// A probe row a global probe's adding wrote: its monitor, project, the
/// person and actor who added it, whether it is enabled, and when it is due.
type ProbeRowAdded = (Uuid, Uuid, Option<Uuid>, String, bool, DateTime<Utc>);

/// The tables the scenarios write, emptied between them.
const WRITTEN_TABLES: [&str; 16] = [
    "MonitorStatusTimeline",
    "MonitorProbe",
    "MonitorLabel",
    "MonitorGroupResource",
    "MonitorGroupLabel",
    "MonitorTemplateLabel",
    "MonitorTemplateChange",
    "PacketCapture",
    "MonitorGroup",
    "Monitor",
    "MonitorTemplate",
    "MonitorStatus",
    "Probe",
    "Label",
    "Project",
    "User",
];

/// Empties what a scenario wrote, its foreign keys unchecked, as the domain
/// tests' twin clears the databases it keeps.
async fn clear(pool: &PgPool) -> TestResult {
    let mut tx = pool.begin().await?;
    sqlx::query("SET LOCAL session_replication_role = replica")
        .execute(&mut *tx)
        .await?;
    for table in WRITTEN_TABLES {
        sqlx::query(sqlx::AssertSqlSafe(format!(r#"DELETE FROM "{table}""#)))
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Every scenario below, in one database: each starts from what the one
/// before wrote cleared away, as making a database copies Node's whole
/// schema and is slow while other tests write.
#[tokio::test]
async fn monitor_rows_are_the_rows_both_releases_read_and_write() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    a_monitor_node_wrote_is_read_with_what_hangs_off_it(&pool).await?;
    clear(&pool).await?;
    a_projects_monitors_are_gone_through_by_name(&pool).await?;
    clear(&pool).await?;
    what_rust_writes_of_a_monitor_is_what_node_reads(&pool).await?;
    clear(&pool).await?;
    status_events_are_nodes_timeline_rows(&pool).await?;
    clear(&pool).await?;
    templates_their_changes_and_groups_are_nodes_rows(&pool).await?;
    clear(&pool).await?;
    probes_and_packet_captures_are_nodes_rows(&pool).await?;
    clear(&pool).await?;
    global_probes_are_moved_and_added_as_node_moves_and_adds_them(&pool).await?;
    audited_changes_go_to_the_audit_emitter(&pool).await?;
    a_database_that_cannot_be_reached_is_said_so(&pool).await
}

/// A project's monitors of the types asked for are handed over by name, with what they check:
/// none of another type or project, and no deleted one.
async fn a_projects_monitors_are_gone_through_by_name(pool: &PgPool) -> TestResult {
    let store = PgCoreStore::new(pool.clone());
    node_project(pool).await?;
    store
        .upsert_project(ProjectRecord::new(OTHER_PROJECT, "Other Co"))
        .await?;
    node_status(pool, UP, PROJECT, true).await?;
    for (monitor, project, name, kind) in [
        (API_MONITOR, PROJECT, "Zebra", "API"),
        (SITE_MONITOR, PROJECT, "Checkout", "Website"),
        (SECOND_API_MONITOR, PROJECT, "Basket", "API"),
        (MANUAL_MONITOR, PROJECT, "By hand", "Manual"),
        (OTHER_PROJECTS_MONITOR, OTHER_PROJECT, "Acme", "API"),
    ] {
        node_monitor(pool, monitor, project, name, kind).await?;
    }
    let steps = json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [] } });
    sqlx::query(r#"UPDATE "Monitor" SET "monitorSteps" = $2 WHERE "_id" = $1"#)
        .bind(id(SITE_MONITOR)?)
        .bind(&steps)
        .execute(pool)
        .await?;
    let mut seen = Vec::new();
    store
        .go_through_monitors(PROJECT, &["API", "Website"], &mut |monitor| {
            seen.push((monitor.id, monitor.monitor_steps));
        })
        .await?;
    let seen: Vec<(&str, Option<&Value>)> = seen
        .iter()
        .map(|(id, steps)| (id.as_str(), steps.as_ref()))
        .collect();
    let all = [
        (SECOND_API_MONITOR, None),
        (SITE_MONITOR, Some(&steps)),
        (API_MONITOR, None),
    ];
    assert_eq!(seen, all);

    sqlx::query(r#"UPDATE "Monitor" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(id(API_MONITOR)?)
        .execute(pool)
        .await?;
    let mut left = Vec::new();
    for project in [PROJECT, "nope"] {
        store
            .go_through_monitors(project, &["API"], &mut |monitor| left.push(monitor.id))
            .await?;
    }
    assert_eq!(left, [SECOND_API_MONITOR]);
    Ok(())
}

/// A monitor Node wrote is read with its type, its steps and the flags that
/// stop its checks, its probes in the order they were added, its labels and
/// its template, and the status it is in; a Manual monitor is not active,
/// and a deleted one is gone.
async fn a_monitor_node_wrote_is_read_with_what_hangs_off_it(pool: &PgPool) -> TestResult {
    node_project(pool).await?;
    node_status(pool, UP, PROJECT, true).await?;
    node_probe(pool, FROM_PROBE, None, "US East").await?;
    node_probe(pool, TO_PROBE, None, "EU West").await?;
    node_label(pool, LABEL, PROJECT, "Production").await?;
    node_template(pool).await?;
    let steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "monitorDestination": { "_type": "URL", "value": "https://api.acme.test" },
                },
            }],
            "defaultMonitorStatusId": { "_type": "ObjectID", "value": UP },
        },
    });
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
           "currentMonitorStatusId", "monitorSteps", "monitorTemplateId", "isArchived",
           "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident",
           "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "version",
           "createdByActorType")
           VALUES ($1, $2, 'Checkout API', 'checkout-api-1234567890', 'API', $3, $4, $5, true,
           true, false, true, 4, 'User')"#,
    )
    .bind(id(API_MONITOR)?)
    .bind(id(PROJECT)?)
    .bind(id(UP)?)
    .bind(&steps)
    .bind(id(TEMPLATE)?)
    .execute(pool)
    .await?;
    node_monitor_probe(pool, API_MONITOR, TO_PROBE, "2026-01-01T00:00:00Z").await?;
    node_monitor_probe(pool, API_MONITOR, FROM_PROBE, "2026-01-02T00:00:00Z").await?;
    sqlx::query(r#"INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ($1, $2)"#)
        .bind(id(API_MONITOR)?)
        .bind(id(LABEL)?)
        .execute(pool)
        .await?;
    node_monitor(pool, MANUAL_MONITOR, PROJECT, "By hand", "Manual").await?;
    let store = PgCoreStore::new(pool.clone());

    let monitor = store
        .get_monitor(&API_MONITOR.to_uppercase())
        .await?
        .ok_or("no monitor")?;
    assert_eq!(
        (
            monitor.id.as_str(),
            monitor.project_id.as_str(),
            monitor.name.as_str(),
            monitor.monitor_type.as_str(),
            monitor.current_monitor_status_id.as_str(),
        ),
        (API_MONITOR, PROJECT, "Checkout API", "API", UP)
    );
    assert_eq!(
        (
            monitor.is_active,
            monitor.is_archived,
            monitor.is_monitoring_off,
            monitor.is_disabled_by_manual_incident,
            monitor.is_disabled_by_scheduled_maintenance,
        ),
        (true, true, true, false, true)
    );
    assert_eq!(monitor.monitor_steps, Some(steps));
    assert_eq!(monitor.monitor_template_id.as_deref(), Some(TEMPLATE));
    assert_eq!(monitor.network_device_id, None);
    assert_eq!(monitor.probe_ids, [TO_PROBE, FROM_PROBE]);
    assert_eq!(monitor.label_ids, [LABEL]);
    assert!(monitor.suggested_cloud_resources.is_empty());

    let manual = store
        .get_monitor(MANUAL_MONITOR)
        .await?
        .ok_or("no manual monitor")?;
    assert!(!manual.is_active && manual.probe_ids.is_empty() && manual.monitor_steps.is_none());
    assert!(store.get_monitor("nope").await?.is_none());
    sqlx::query(r#"UPDATE "Monitor" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(id(MANUAL_MONITOR)?)
        .execute(pool)
        .await?;
    assert!(store.get_monitor(MANUAL_MONITOR).await?.is_none());

    let status = store
        .get_monitor_status(&PROJECT.to_uppercase(), UP)
        .await?
        .ok_or("no status")?;
    assert_eq!(
        (
            status.id.as_str(),
            status.project_id.as_str(),
            status.name.as_str(),
            status.color.as_str(),
            status.is_operational_state,
            status.is_offline_state,
            status.priority,
        ),
        (UP, PROJECT, "Operational", "#2ecc71", true, false, 1)
    );
    assert_eq!(store.get_monitor_status(OTHER_PROJECT, UP).await?, None);
    assert_eq!(store.get_monitor_status(PROJECT, "nope").await?, None);
    Ok(())
}

/// What Rust writes of a monitor is what Node reads: its own columns, a row
/// for each of its probes as `MonitorProbeService` adds one, and its labels.
/// Written again unchanged, nothing changes; changed, it keeps its slug. An
/// ID that is no UUID is refused before anything is written, and a record
/// that is not there as Node's foreign keys refuse it.
async fn what_rust_writes_of_a_monitor_is_what_node_reads(pool: &PgPool) -> TestResult {
    node_project(pool).await?;
    node_status(pool, UP, PROJECT, true).await?;
    node_status(pool, DOWN, PROJECT, false).await?;
    node_probe(pool, FROM_PROBE, None, "US East").await?;
    node_probe(pool, TO_PROBE, None, "EU West").await?;
    node_label(pool, LABEL, PROJECT, "Production").await?;
    node_label(pool, OTHER_LABEL, PROJECT, "Staging").await?;
    let store = PgCoreStore::new(pool.clone());
    let steps = json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [] } });
    let monitor = MonitorRecord {
        id: API_MONITOR.to_uppercase(),
        project_id: PROJECT.to_string(),
        name: "Checkout API".to_string(),
        monitor_type: "API".to_string(),
        current_monitor_status_id: UP.to_string(),
        is_active: true,
        is_archived: true,
        is_disabled_by_scheduled_maintenance: true,
        monitor_steps: Some(steps.clone()),
        probe_ids: vec![TO_PROBE.to_string(), FROM_PROBE.to_string()],
        label_ids: vec![OTHER_LABEL.to_string(), LABEL.to_string()],
        ..MonitorRecord::default()
    };
    store.upsert_monitor(monitor.clone()).await?;
    let row = sqlx::query(
        r#"SELECT "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps",
           "isArchived", "disableActiveMonitoring",
           "disableActiveMonitoringBecauseOfManualIncident",
           "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "monitorTemplateId",
           "version", "createdByActorType" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(id(API_MONITOR)?)
    .fetch_one(pool)
    .await?;
    let slug: String = row.try_get("slug")?;
    assert!(slug.starts_with("checkout-api-") && slug.len() == "checkout-api-".len() + 10);
    assert_eq!(
        (
            row.try_get::<String, _>("name")?,
            row.try_get::<String, _>("monitorType")?,
            row.try_get::<Uuid, _>("currentMonitorStatusId")?,
            row.try_get::<Value, _>("monitorSteps")?,
        ),
        (
            "Checkout API".to_string(),
            "API".to_string(),
            id(UP)?,
            steps
        )
    );
    assert_eq!(
        (
            row.try_get::<bool, _>("isArchived")?,
            row.try_get::<bool, _>("disableActiveMonitoring")?,
            row.try_get::<bool, _>("disableActiveMonitoringBecauseOfManualIncident")?,
            row.try_get::<bool, _>("disableActiveMonitoringBecauseOfScheduledMaintenanceEvent")?,
            row.try_get::<Option<Uuid>, _>("monitorTemplateId")?,
        ),
        (true, false, false, true, None)
    );
    assert_eq!(
        (
            row.try_get::<i32, _>("version")?,
            row.try_get::<String, _>("createdByActorType")?
        ),
        (1, "System".to_string())
    );
    let project = id(PROJECT)?;
    assert_eq!(
        probe_rows(pool, API_MONITOR).await?,
        [
            (id(TO_PROBE)?, project, true, true),
            (id(FROM_PROBE)?, project, true, true)
        ]
    );
    assert_eq!(
        label_rows(pool, "MonitorLabel", "monitorId", API_MONITOR).await?,
        [id(LABEL)?, id(OTHER_LABEL)?]
    );
    let read = store.get_monitor(API_MONITOR).await?.ok_or("no monitor")?;
    assert_eq!(read.probe_ids, [TO_PROBE, FROM_PROBE]);
    assert_eq!(read.label_ids, [LABEL, OTHER_LABEL]);

    store.upsert_monitor(monitor.clone()).await?;
    assert_eq!(monitor_version(pool, API_MONITOR).await?, 1);
    store
        .upsert_monitor(MonitorRecord {
            name: "Payments API".to_string(),
            current_monitor_status_id: DOWN.to_string(),
            is_monitoring_off: true,
            probe_ids: vec![FROM_PROBE.to_string()],
            label_ids: vec![OTHER_LABEL.to_string()],
            ..monitor.clone()
        })
        .await?;
    let (name, kept_slug, off, version): (String, String, bool, i32) = sqlx::query_as(
        r#"SELECT "name", "slug", "disableActiveMonitoring", "version" FROM "Monitor"
           WHERE "_id" = $1"#,
    )
    .bind(id(API_MONITOR)?)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        (name.as_str(), kept_slug, off, version),
        ("Payments API", slug, true, 2)
    );
    assert_eq!(
        probe_rows(pool, API_MONITOR).await?,
        [(id(FROM_PROBE)?, project, true, true)]
    );
    assert_eq!(
        label_rows(pool, "MonitorLabel", "monitorId", API_MONITOR).await?,
        [id(OTHER_LABEL)?]
    );

    // The status it is in, as a status change moves it: once.
    store.set_current_monitor_status(API_MONITOR, DOWN).await?;
    assert_eq!(monitor_version(pool, API_MONITOR).await?, 2);
    store
        .set_current_monitor_status(&API_MONITOR.to_uppercase(), &UP.to_uppercase())
        .await?;
    assert_eq!(monitor_version(pool, API_MONITOR).await?, 3);
    assert_eq!(
        store
            .get_monitor(API_MONITOR)
            .await?
            .ok_or("no monitor")?
            .current_monitor_status_id,
        UP
    );

    for refused in [
        MonitorRecord {
            id: "nope".to_string(),
            ..monitor.clone()
        },
        MonitorRecord {
            project_id: String::new(),
            ..monitor.clone()
        },
        MonitorRecord {
            monitor_template_id: Some("nope".to_string()),
            ..monitor.clone()
        },
        MonitorRecord {
            network_device_id: Some("nope".to_string()),
            ..monitor.clone()
        },
        MonitorRecord {
            probe_ids: vec!["nope".to_string()],
            ..monitor.clone()
        },
        MonitorRecord {
            label_ids: vec!["nope".to_string()],
            ..monitor.clone()
        },
    ] {
        assert!(not_a_uuid(store.upsert_monitor(refused).await));
    }
    assert!(not_a_uuid(
        store.set_current_monitor_status(API_MONITOR, "nope").await
    ));
    assert!(refers_to_nothing(
        store
            .upsert_monitor(MonitorRecord {
                id: SECOND_API_MONITOR.to_string(),
                project_id: MISSING.to_string(),
                ..monitor.clone()
            })
            .await
    ));
    assert!(refers_to_nothing(
        store
            .upsert_monitor(MonitorRecord {
                probe_ids: vec![MISSING.to_string()],
                ..monitor
            })
            .await
    ));
    assert_eq!(
        probe_rows(pool, API_MONITOR).await?,
        [(id(FROM_PROBE)?, project, true, true)]
    );
    Ok(())
}

/// A status change is Node's timeline row: the event before it ends when the
/// next starts, the next says why and whether its owner was told, and
/// whether a monitor is up then is read from the event's status, as Node
/// reads it. An event Node wrote without a start started when it was
/// written.
async fn status_events_are_nodes_timeline_rows(pool: &PgPool) -> TestResult {
    node_project(pool).await?;
    node_status(pool, UP, PROJECT, true).await?;
    node_status(pool, DOWN, PROJECT, false).await?;
    node_monitor(pool, API_MONITOR, PROJECT, "Checkout API", "API").await?;
    let store = PgCoreStore::new(pool.clone());
    assert!(store
        .latest_monitor_timeline_row(API_MONITOR)
        .await?
        .is_none());
    let first = MonitorStatusTimelineRow {
        id: EVENT.to_string(),
        project_id: PROJECT.to_string(),
        monitor_id: API_MONITOR.to_uppercase(),
        monitor_status_id: UP.to_string(),
        starts_at_ms: JANUARY_FIRST_MS,
        state_change_log: Some(json!({ "probe": "US East" })),
        ..MonitorStatusTimelineRow::default()
    };
    store
        .append_monitor_timeline_row(None, first.clone())
        .await?;
    let latest = store
        .latest_monitor_timeline_row(&API_MONITOR.to_uppercase())
        .await?
        .ok_or("no event")?;
    assert_eq!(
        (
            latest.id.as_str(),
            latest.monitor_id.as_str(),
            latest.is_operational,
            latest.starts_at_ms,
            latest.ends_at_ms
        ),
        (EVENT, API_MONITOR, true, JANUARY_FIRST_MS, None)
    );
    let next = MonitorStatusTimelineRow {
        id: NEXT_EVENT.to_string(),
        monitor_status_id: DOWN.to_string(),
        is_operational: true,
        starts_at_ms: JANUARY_FIRST_MS + 60_000,
        state_change_log: None,
        root_cause: Some("Response time over 5 seconds.".to_string()),
        is_owner_notified: true,
        ..first.clone()
    };
    store
        .append_monitor_timeline_row(Some(&EVENT.to_uppercase()), next)
        .await?;
    let rows: Vec<TimelineRowWritten> = sqlx::query_as(
        r#"SELECT "_id", "endsAt", "rootCause", "isOwnerNotified", "version",
               "createdByActorType" FROM "MonitorStatusTimeline" WHERE "monitorId" = $1
               ORDER BY "startsAt""#,
    )
    .bind(id(API_MONITOR)?)
    .fetch_all(pool)
    .await?;
    let system = "System".to_string();
    assert_eq!(
        rows,
        [
            (
                id(EVENT)?,
                Some(time("2026-01-01T00:01:00Z")?),
                None,
                false,
                2,
                system.clone()
            ),
            (
                id(NEXT_EVENT)?,
                None,
                Some("Response time over 5 seconds.".to_string()),
                true,
                1,
                system
            ),
        ]
    );
    let timeline = store.list_monitor_timeline(API_MONITOR).await?;
    assert_eq!(
        timeline
            .iter()
            .map(|e| (e.id.as_str(), e.is_operational, e.ends_at_ms))
            .collect::<Vec<_>>(),
        [
            (EVENT, true, Some(JANUARY_FIRST_MS + 60_000)),
            (NEXT_EVENT, false, None)
        ]
    );
    assert_eq!(
        timeline[0].state_change_log,
        Some(json!({ "probe": "US East" }))
    );

    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline" ("_id", "projectId", "monitorId",
           "monitorStatusId", "version", "createdAt") VALUES ($1, $2, $3, $4, 1, $5)"#,
    )
    .bind(id(NODES_EVENT)?)
    .bind(id(PROJECT)?)
    .bind(id(API_MONITOR)?)
    .bind(id(UP)?)
    .bind(time("2025-12-31T00:00:00Z")?)
    .execute(pool)
    .await?;
    let timeline = store.list_monitor_timeline(API_MONITOR).await?;
    assert_eq!(
        (
            timeline.len(),
            timeline[0].id.as_str(),
            timeline[0].starts_at_ms
        ),
        (3, NODES_EVENT, JANUARY_FIRST_MS - 86_400_000)
    );

    assert!(refers_to_nothing(
        store
            .append_monitor_timeline_row(
                None,
                MonitorStatusTimelineRow {
                    id: UNSAVED_EVENT.to_string(),
                    monitor_id: MISSING.to_string(),
                    ..first.clone()
                },
            )
            .await
    ));
    assert!(not_a_uuid(
        store
            .append_monitor_timeline_row(
                None,
                MonitorStatusTimelineRow {
                    monitor_id: "nope".to_string(),
                    ..first.clone()
                },
            )
            .await
    ));
    assert!(not_a_uuid(
        store
            .append_monitor_timeline_row(
                None,
                MonitorStatusTimelineRow {
                    monitor_status_id: String::new(),
                    ..first.clone()
                },
            )
            .await
    ));
    // What was refused changed nothing.
    let ids = |events: &[MonitorStatusTimelineRow]| {
        events.iter().map(|e| e.id.clone()).collect::<Vec<_>>()
    };
    assert_eq!(
        ids(&store.list_monitor_timeline(API_MONITOR).await?),
        ids(&timeline)
    );
    assert!(store.list_monitor_timeline("nope").await?.is_empty());
    Ok(())
}

/// A monitor's page asks for this. Each event keeps the check that made it, so those of a year are
/// far more than the page needs.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_monitor_takes_the_status_of_its_open_event_without_reading_every_check() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    node_project(&pool).await?;
    node_status(&pool, UP, PROJECT, true).await?;
    node_status(&pool, DOWN, PROJECT, false).await?;
    node_monitor(&pool, API_MONITOR, PROJECT, "Checkout API", "API").await?;
    let add_events = |count: i32, ends_at: Option<DateTime<Utc>>| {
        sqlx::query(
            r#"INSERT INTO "MonitorStatusTimeline" ("projectId", "monitorId", "monitorStatusId",
               "version", "startsAt", "endsAt", "statusChangeLog", "rootCause")
               SELECT $1, $2, $3, 1, now(), $4,
                      jsonb_build_object('body', (SELECT string_agg(md5(r::text || n::text), '')
                                                  FROM generate_series(1, 6400) r)),
                      'It answers again.'
               FROM generate_series(1, $5) n"#,
        )
        .bind(id(PROJECT).unwrap_or_default())
        .bind(id(API_MONITOR).unwrap_or_default())
        .bind(id(DOWN).unwrap_or_default())
        .bind(ends_at)
        .bind(count)
        .execute(&pool)
    };
    let current = || {
        sqlx::query_scalar::<_, Option<Uuid>>(
            r#"SELECT "currentMonitorStatusId" FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(id(API_MONITOR).unwrap_or_default())
        .fetch_one(&pool)
    };
    let store = PgCoreStore::new(pool.clone());
    // None is open: nothing tells which status it has.
    add_events(250, Some(Utc::now())).await?;
    refresh_monitor_current_status(&store, API_MONITOR).await?;
    assert_eq!(current().await?, Some(id(UP)?));

    add_events(1, None).await?;
    ou_testkit::forget_most_memory()?;
    let before = ou_testkit::most_memory_kb()?;
    refresh_monitor_current_status(&store, API_MONITOR).await?;
    let grown = ou_testkit::most_memory_kb()? - before;
    assert_eq!(current().await?, Some(id(DOWN)?));
    assert!(grown < 20_000, "{grown} kB");

    // Two are open: nor does this.
    sqlx::query(r#"UPDATE "Monitor" SET "currentMonitorStatusId" = $1"#)
        .bind(id(UP)?)
        .execute(&pool)
        .await?;
    add_events(1, None).await?;
    refresh_monitor_current_status(&store, API_MONITOR).await?;
    assert_eq!(current().await?, Some(id(UP)?));
    Ok(())
}

/// A template is read with the monitors that name it and its labels, and
/// renamed and relabelled in place; a template change is written with the
/// settings, results and progress Node's runner reads; a group is read with
/// its monitors in the order they joined it, and its labels.
async fn templates_their_changes_and_groups_are_nodes_rows(pool: &PgPool) -> TestResult {
    node_project(pool).await?;
    node_status(pool, UP, PROJECT, true).await?;
    node_label(pool, LABEL, PROJECT, "Production").await?;
    node_label(pool, OTHER_LABEL, PROJECT, "Staging").await?;
    node_template(pool).await?;
    node_monitor(pool, API_MONITOR, PROJECT, "Checkout API", "API").await?;
    node_monitor(pool, MANUAL_MONITOR, PROJECT, "By hand", "Manual").await?;
    sqlx::query(r#"UPDATE "Monitor" SET "monitorTemplateId" = $1"#)
        .bind(id(TEMPLATE)?)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorTemplateLabel" ("monitorTemplateId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(id(TEMPLATE)?)
    .bind(id(LABEL)?)
    .execute(pool)
    .await?;
    let store = PgCoreStore::new(pool.clone());

    let template = store
        .get_monitor_template(&TEMPLATE.to_uppercase())
        .await?
        .ok_or("no template")?;
    assert_eq!(
        (
            template.id.as_str(),
            template.project_id.as_str(),
            template.name.as_str()
        ),
        (TEMPLATE, PROJECT, "API checks")
    );
    assert_eq!(template.linked_monitor_ids, [API_MONITOR, MANUAL_MONITOR]);
    assert_eq!(template.label_ids, [LABEL]);
    assert_eq!(template.last_synced_at_ms, None);
    let renamed = MonitorTemplateRecord {
        name: "API probes".to_string(),
        label_ids: vec![OTHER_LABEL.to_string()],
        ..template
    };
    store.upsert_monitor_template(renamed.clone()).await?;
    store.upsert_monitor_template(renamed.clone()).await?;
    let (name, version): (String, i32) = sqlx::query_as(
        r#"SELECT "templateName", "version" FROM "MonitorTemplate" WHERE "_id" = $1"#,
    )
    .bind(id(TEMPLATE)?)
    .fetch_one(pool)
    .await?;
    assert_eq!((name.as_str(), version), ("API probes", 2));
    assert_eq!(
        label_rows(pool, "MonitorTemplateLabel", "monitorTemplateId", TEMPLATE).await?,
        [id(OTHER_LABEL)?]
    );
    // A template that is not there is not made.
    store
        .upsert_monitor_template(MonitorTemplateRecord {
            id: MISSING.to_string(),
            label_ids: Vec::new(),
            ..renamed.clone()
        })
        .await?;
    assert!(store.get_monitor_template(MISSING).await?.is_none());
    assert!(not_a_uuid(
        store
            .upsert_monitor_template(MonitorTemplateRecord {
                label_ids: vec!["nope".to_string()],
                ..renamed
            })
            .await
    ));

    let change = MonitorTemplateChangeRecord {
        id: CHANGE.to_string(),
        project_id: PROJECT.to_string(),
        monitor_template_id: TEMPLATE.to_string(),
        status: "Queued".to_string(),
        target_monitor_ids: vec![API_MONITOR.to_string(), MANUAL_MONITOR.to_string()],
        retry_count: 2,
        ..MonitorTemplateChangeRecord::default()
    };
    store.upsert_monitor_template_change(change.clone()).await?;
    let row = sqlx::query(
        r#"SELECT "monitorTemplateName", "status", "settings", "monitorIds", "results",
           "progress", "resumeCount", "version", "createdByActorType"
           FROM "MonitorTemplateChange" WHERE "_id" = $1"#,
    )
    .bind(id(CHANGE)?)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        (
            row.try_get::<Option<String>, _>("monitorTemplateName")?,
            row.try_get::<String, _>("status")?,
            row.try_get::<i32, _>("resumeCount")?,
            row.try_get::<i32, _>("version")?,
            row.try_get::<String, _>("createdByActorType")?,
        ),
        (
            Some("API probes".to_string()),
            "Queued".to_string(),
            0,
            1,
            "System".to_string()
        )
    );
    assert_eq!(
        row.try_get::<Value, _>("settings")?,
        json!({
            "kind": "link",
            "applyTemplateSettings": false,
            "clearTemplateSettings": false,
            "deleteTemplateWhenDone": false,
        })
    );
    assert_eq!(
        row.try_get::<Value, _>("monitorIds")?,
        json!([API_MONITOR, MANUAL_MONITOR])
    );
    assert_eq!(
        row.try_get::<Value, _>("results")?,
        json!({ "processedCount": 0, "lines": [], "isTemplateDeleted": false })
    );
    assert_eq!(
        row.try_get::<Value, _>("progress")?,
        json!({
            "total": 2, "processed": 0, "changed": 0, "unchanged": 0, "skipped": 0,
            "failed": 0, "notReached": 0, "resolvedIncidents": 0, "resolvedAlerts": 0,
        })
    );
    store
        .upsert_monitor_template_change(MonitorTemplateChangeRecord {
            status: "Running".to_string(),
            ..change.clone()
        })
        .await?;
    let read = store
        .get_monitor_template_change(&CHANGE.to_uppercase())
        .await?
        .ok_or("no change")?;
    assert_eq!(
        (
            read.status.as_str(),
            read.monitor_template_id.as_str(),
            read.target_monitor_ids.len(),
            read.retry_count
        ),
        ("Running", TEMPLATE, 2, 0)
    );
    let changes = store.list_monitor_template_changes(PROJECT).await?;
    assert_eq!(
        changes.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(),
        [CHANGE]
    );
    assert!(store
        .list_monitor_template_changes(OTHER_PROJECT)
        .await?
        .is_empty());
    assert!(store.get_monitor_template_change("nope").await?.is_none());
    // A change whose template is gone names none, as Node's does.
    store
        .upsert_monitor_template_change(MonitorTemplateChangeRecord {
            monitor_template_id: String::new(),
            ..change.clone()
        })
        .await?;
    let read = store
        .get_monitor_template_change(CHANGE)
        .await?
        .ok_or("no change")?;
    assert_eq!(read.monitor_template_id, "");
    assert!(not_a_uuid(
        store
            .upsert_monitor_template_change(MonitorTemplateChangeRecord {
                project_id: "nope".to_string(),
                ..change
            })
            .await
    ));

    sqlx::query(
        r#"INSERT INTO "MonitorGroup" ("_id", "projectId", "name", "slug", "version")
           VALUES ($1, $2, 'Checkout', 'checkout', 1)"#,
    )
    .bind(id(GROUP)?)
    .bind(id(PROJECT)?)
    .execute(pool)
    .await?;
    for (monitor, at) in [
        (MANUAL_MONITOR, "2026-01-01T00:00:00Z"),
        (API_MONITOR, "2026-01-02T00:00:00Z"),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorGroupResource" ("projectId", "monitorGroupId", "monitorId",
               "version", "createdAt", "updatedAt") VALUES ($1, $2, $3, 1, $4, $4)"#,
        )
        .bind(id(PROJECT)?)
        .bind(id(GROUP)?)
        .bind(id(monitor)?)
        .bind(time(at)?)
        .execute(pool)
        .await?;
    }
    sqlx::query(r#"INSERT INTO "MonitorGroupLabel" ("monitorGroupId", "labelId") VALUES ($1, $2)"#)
        .bind(id(GROUP)?)
        .bind(id(LABEL)?)
        .execute(pool)
        .await?;
    let group = store
        .get_monitor_group(&GROUP.to_uppercase())
        .await?
        .ok_or("no group")?;
    assert_eq!(
        (
            group.id.as_str(),
            group.project_id.as_str(),
            group.name.as_str()
        ),
        (GROUP, PROJECT, "Checkout")
    );
    assert_eq!(group.monitor_ids, [MANUAL_MONITOR, API_MONITOR]);
    assert_eq!(group.label_ids, [LABEL]);
    assert!(store.get_monitor_group(MISSING).await?.is_none());
    Ok(())
}

/// Probes are read as Node keeps them, a global one with no project; a
/// capture as Node's services leave one, a running one asked to stop as
/// `PacketCaptureService.requestStop` asks: while it runs, and once.
async fn probes_and_packet_captures_are_nodes_rows(pool: &PgPool) -> TestResult {
    node_project(pool).await?;
    node_probe(pool, FROM_PROBE, None, "US East").await?;
    node_probe(pool, TO_PROBE, Some(PROJECT), "Office").await?;
    let store = PgCoreStore::new(pool.clone());
    let global = store
        .get_probe(&FROM_PROBE.to_uppercase())
        .await?
        .ok_or("no probe")?;
    assert_eq!(
        (
            global.id.as_str(),
            global.project_id.as_deref(),
            global.name.as_str(),
            global.is_global_probe,
            global.connection_status.as_str()
        ),
        (FROM_PROBE, None, "US East", true, "connected")
    );
    let probes = store.list_probes().await?;
    assert_eq!(
        probes
            .iter()
            .map(|p| (p.id.as_str(), p.project_id.as_deref(), p.is_global_probe))
            .collect::<Vec<_>>(),
        [(FROM_PROBE, None, true), (TO_PROBE, Some(PROJECT), false)]
    );
    assert!(store.get_probe("nope").await?.is_none());

    // Asked for on the dashboard, then picked up by its probe.
    sqlx::query(
        r#"INSERT INTO "PacketCapture" ("_id", "projectId", "name", "interfaceName",
           "bpfFilter", "probeId", "status", "packetCount", "version", "createdByActorType")
           VALUES ($1, $2, 'Checkout traffic', 'eth0', 'tcp port 443', $3, 'Running', 12, 2,
           'User')"#,
    )
    .bind(id(CAPTURE)?)
    .bind(id(PROJECT)?)
    .bind(id(TO_PROBE)?)
    .execute(pool)
    .await?;
    let read = store
        .get_packet_capture(&PROJECT.to_uppercase(), &CAPTURE.to_uppercase())
        .await?
        .ok_or("no capture")?;
    assert_eq!(
        (
            read.id.as_str(),
            read.project_id.as_str(),
            read.name.as_str(),
            read.interface_name.as_str(),
            read.bpf_filter.as_str(),
            read.probe_id.as_str(),
        ),
        (
            CAPTURE,
            PROJECT,
            "Checkout traffic",
            "eth0",
            "tcp port 443",
            TO_PROBE
        )
    );
    assert_eq!(
        (
            read.status.as_str(),
            read.packet_count,
            read.network_device_id,
            read.file_id,
            read.stop_requested_at_ms
        ),
        ("Running", 12, None, None, None)
    );
    assert!(store
        .get_packet_capture(OTHER_PROJECT, CAPTURE)
        .await?
        .is_none());

    let asked = JANUARY_FIRST_MS;
    assert_eq!(
        store
            .request_packet_capture_stop(PROJECT, CAPTURE, asked)
            .await?,
        Some(asked)
    );
    assert_eq!(
        store
            .request_packet_capture_stop(PROJECT, &CAPTURE.to_uppercase(), asked + 60_000)
            .await?,
        Some(asked)
    );
    assert_eq!(
        store
            .request_packet_capture_stop(OTHER_PROJECT, CAPTURE, asked)
            .await?,
        None
    );
    let (status, stop_asked, version): (String, Option<DateTime<Utc>>, i32) = sqlx::query_as(
        r#"SELECT "status", "stopRequestedAt", "version" FROM "PacketCapture" WHERE "_id" = $1"#,
    )
    .bind(id(CAPTURE)?)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        (status.as_str(), stop_asked, version),
        ("Running", Some(time("2026-01-01T00:00:00Z")?), 2)
    );
    assert_eq!(
        store
            .get_packet_capture(PROJECT, CAPTURE)
            .await?
            .ok_or("no capture")?
            .stop_requested_at_ms,
        Some(asked)
    );

    // Its probe finished it: it is not asked again. One with no name,
    // filter or probe reads as having none.
    sqlx::query(
        r#"UPDATE "PacketCapture" SET "status" = 'Completed', "name" = NULL,
           "bpfFilter" = NULL, "probeId" = NULL WHERE "_id" = $1"#,
    )
    .bind(id(CAPTURE)?)
    .execute(pool)
    .await?;
    assert_eq!(
        store
            .request_packet_capture_stop(PROJECT, CAPTURE, asked)
            .await?,
        None
    );
    let finished = store
        .get_packet_capture(PROJECT, CAPTURE)
        .await?
        .ok_or("no capture")?;
    assert_eq!(
        (
            finished.name.as_str(),
            finished.bpf_filter.as_str(),
            finished.probe_id.as_str(),
            finished.status.as_str()
        ),
        ("", "", "", "Completed")
    );
    Ok(())
}

/// Moving a global probe's monitors and adding one to every monitor run
/// Node's statements (`GlobalProbeMonitorMove`, `GlobalProbeAddToMonitors`):
/// a monitor already on the probe moved to keeps its row of it, and a moved
/// row is due now and names the master administrator who moved it; a probe
/// is added only to the monitor types given, of projects that take global
/// probes, a batch at a time.
async fn global_probes_are_moved_and_added_as_node_moves_and_adds_them(
    pool: &PgPool,
) -> TestResult {
    node_user(pool, USER, "master@acme.test").await?;
    node_project(pool).await?;
    let store = PgCoreStore::new(pool.clone());
    store
        .upsert_project(ProjectRecord::new(OTHER_PROJECT, "Other Co"))
        .await?;
    sqlx::query(
        r#"UPDATE "Project" SET "doNotAddGlobalProbesByDefaultOnNewMonitors" = true
           WHERE "_id" = $1"#,
    )
    .bind(id(OTHER_PROJECT)?)
    .execute(pool)
    .await?;
    node_status(pool, UP, PROJECT, true).await?;
    node_probe(pool, FROM_PROBE, None, "US East").await?;
    node_probe(pool, TO_PROBE, None, "EU West").await?;
    node_monitor(pool, API_MONITOR, PROJECT, "Checkout API", "API").await?;
    node_monitor(pool, SITE_MONITOR, PROJECT, "Site", "Website").await?;
    node_monitor(pool, MANUAL_MONITOR, PROJECT, "By hand", "Manual").await?;
    node_monitor(pool, SECOND_API_MONITOR, PROJECT, "Search API", "API").await?;
    node_monitor(pool, OTHER_PROJECTS_MONITOR, OTHER_PROJECT, "Theirs", "API").await?;
    node_monitor_probe(pool, API_MONITOR, FROM_PROBE, "2026-01-01T00:00:00Z").await?;
    node_monitor_probe(pool, SITE_MONITOR, FROM_PROBE, "2026-01-01T00:00:00Z").await?;
    node_monitor_probe(pool, SITE_MONITOR, TO_PROBE, "2026-01-02T00:00:00Z").await?;

    let at = JANUARY_FIRST_MS + 3_600_000;
    let moved = store
        .move_global_probe_monitors(FROM_PROBE, TO_PROBE, at, Some(USER))
        .await?;
    assert_eq!(
        (moved.moved_monitor_ids, moved.already_on_target),
        (vec![API_MONITOR.to_string()], 1)
    );
    let row = sqlx::query(
        r#"SELECT "probeId", "lastPingAt", "nextPingAt", "lastMonitoringLog", "version",
           "lastModifiedByUserId", "lastModifiedByActorType" FROM "MonitorProbe"
           WHERE "monitorId" = $1"#,
    )
    .bind(id(API_MONITOR)?)
    .fetch_one(pool)
    .await?;
    let due = time("2026-01-01T01:00:00Z")?;
    assert_eq!(
        (
            row.try_get::<Uuid, _>("probeId")?,
            row.try_get::<DateTime<Utc>, _>("lastPingAt")?,
            row.try_get::<DateTime<Utc>, _>("nextPingAt")?,
            row.try_get::<Value, _>("lastMonitoringLog")?,
        ),
        (id(TO_PROBE)?, due, due, json!({}))
    );
    assert_eq!(
        (
            row.try_get::<i32, _>("version")?,
            row.try_get::<Option<Uuid>, _>("lastModifiedByUserId")?,
            row.try_get::<String, _>("lastModifiedByActorType")?,
        ),
        (2, Some(id(USER)?), "MasterAdmin".to_string())
    );
    assert_eq!(probe_rows(pool, SITE_MONITOR).await?.len(), 2);
    let again = store
        .move_global_probe_monitors(FROM_PROBE, TO_PROBE, at, None)
        .await?;
    assert_eq!(
        (again.moved_monitor_ids.len(), again.already_on_target),
        (0, 1)
    );

    let probed = ["API", "Website"];
    assert_eq!(
        store
            .count_monitors_without_probe(FROM_PROBE, &probed)
            .await?,
        2
    );
    let first_batch = store
        .add_probe_to_monitors(FROM_PROBE, &probed, 1, at, Some(USER))
        .await?;
    let second_batch = store
        .add_probe_to_monitors(FROM_PROBE, &probed, 1, at, None)
        .await?;
    assert_eq!(
        (first_batch, second_batch),
        (
            vec![API_MONITOR.to_string()],
            vec![SECOND_API_MONITOR.to_string()]
        )
    );
    assert!(store
        .add_probe_to_monitors(FROM_PROBE, &probed, 1, at, None)
        .await?
        .is_empty());
    let added: Vec<ProbeRowAdded> = sqlx::query_as(
        r#"SELECT "monitorId", "projectId", "createdByUserId", "createdByActorType",
           "isEnabled", "nextPingAt" FROM "MonitorProbe"
           WHERE "probeId" = $1 AND "monitorId" <> $2 ORDER BY "monitorId""#,
    )
    .bind(id(FROM_PROBE)?)
    .bind(id(SITE_MONITOR)?)
    .fetch_all(pool)
    .await?;
    let master = "MasterAdmin".to_string();
    assert_eq!(
        added,
        [
            (
                id(API_MONITOR)?,
                id(PROJECT)?,
                Some(id(USER)?),
                master.clone(),
                true,
                due
            ),
            (
                id(SECOND_API_MONITOR)?,
                id(PROJECT)?,
                None,
                master,
                true,
                due
            ),
        ]
    );
    assert_eq!(
        store
            .count_monitors_without_probe(FROM_PROBE, &probed)
            .await?,
        0
    );
    assert_eq!(
        store
            .count_monitors_without_probe(FROM_PROBE, &["Manual"])
            .await?,
        1
    );

    assert!(not_a_uuid(
        store
            .move_global_probe_monitors("nope", TO_PROBE, at, None)
            .await
    ));
    assert!(not_a_uuid(
        store
            .move_global_probe_monitors(FROM_PROBE, "nope", at, None)
            .await
    ));
    assert!(not_a_uuid(
        store
            .move_global_probe_monitors(FROM_PROBE, TO_PROBE, at, Some("nope"))
            .await
    ));
    assert!(not_a_uuid(
        store.count_monitors_without_probe("nope", &probed).await
    ));
    assert!(not_a_uuid(
        store
            .add_probe_to_monitors("nope", &probed, 1, at, None)
            .await
    ));
    assert!(not_a_uuid(
        store
            .add_probe_to_monitors(FROM_PROBE, &probed, 1, at, Some("nope"))
            .await
    ));
    Ok(())
}

/// An audited change goes to the store's audit emitter, as Node's
/// `AuditLogService` records one: by table and operation, in its project, by
/// whom it was made, through which API key, and with what it changed. With
/// none, as in the Community Edition, nothing is recorded, and neither lists
/// an audit log, which Node keeps in ClickHouse.
async fn audited_changes_go_to_the_audit_emitter(pool: &PgPool) -> TestResult {
    let emitter = Arc::new(RecordingAuditEmitter::default());
    let store = PgCoreStore::new(pool.clone()).with_audit_emitter(emitter.clone());
    assert_eq!(format!("{store:?}"), "PgCoreStore { .. }");
    let key = "0a000000-0000-4000-8000-0000000000a1";
    let of = (CAPTURE, PROJECT);
    let person = InteractionProps::for_user(USER, Some(PROJECT));
    let what = ("PacketCapture", "update");
    let asked = json!("2026-01-01T00:00:00.000Z");
    let stopped = AuditLogEntry::made_by(&person, what, of, JANUARY_FIRST_MS).telling(
        "stopRequestedAt",
        Value::Null,
        asked.clone(),
    );
    assert_eq!(store.record_audit_log(stopped.clone()).await?, 1);
    let api_key = InteractionProps::for_api_key(PROJECT, key, Some("Automation"));
    let what = ("PacketCapture", "download");
    let downloaded = AuditLogEntry::made_by(&api_key, what, of, JANUARY_FIRST_MS);
    assert_eq!(store.record_audit_log(downloaded).await?, 2);

    let event = |operation: &str, user: Option<&str>, actor: (&str, &str), key: Option<&str>| {
        let (actor_type, actor_id) = actor;
        AuditEvent {
            table_name: "PacketCapture".to_string(),
            operation: operation.to_string(),
            record_id: CAPTURE.to_string(),
            tenant_id: Some(PROJECT.to_string()),
            user_id: user.map(str::to_string),
            actor_type: actor_type.to_string(),
            actor_id: Some(actor_id.to_string()),
            api_key_name: key.map(str::to_string),
            mcp_client_name: None,
            workflow_name: None,
            workflow_run_as_audit: None,
        }
    };
    let update = AuditUpdate {
        event: event("update", Some(USER), ("User", USER), None),
        before: Map::from_iter([("stopRequestedAt".to_string(), Value::Null)]),
        after: Map::from_iter([("stopRequestedAt".to_string(), asked)]),
        include_columns: vec!["stopRequestedAt".to_string()],
    };
    assert_eq!(emitter.updates(), [update]);
    let download = event("download", None, ("ApiKey", key), Some("Automation"));
    assert_eq!(emitter.events(), [download]);

    assert!(store.list_audit_logs().await?.is_empty());
    let community = PgCoreStore::new(pool.clone());
    assert_eq!(community.record_audit_log(stopped).await?, 1);
    assert!(community.list_audit_logs().await?.is_empty());
    assert_eq!(emitter.updates().len(), 1);
    Ok(())
}

/// A database that cannot be reached is said so, in ou-auth's words.
async fn a_database_that_cannot_be_reached_is_said_so(pool: &PgPool) -> TestResult {
    let store = PgCoreStore::new(pool.clone());
    pool.close().await;
    let unavailable = |result: Result<(), DomainError>| matches!(result, Err(DomainError::ServiceUnavailable(m)) if m == STORE_UNAVAILABLE_MESSAGE);
    assert!(unavailable(
        store.get_monitor(API_MONITOR).await.map(|_| ())
    ));
    assert!(unavailable(
        store
            .go_through_monitors(PROJECT, &["API"], &mut drop)
            .await
    ));
    assert!(unavailable(
        store.get_monitor_status(PROJECT, UP).await.map(|_| ())
    ));
    assert!(unavailable(
        store
            .latest_monitor_timeline_row(API_MONITOR)
            .await
            .map(|_| ())
    ));
    assert!(unavailable(store.list_probes().await.map(|_| ())));
    assert!(unavailable(
        store
            .move_global_probe_monitors(FROM_PROBE, TO_PROBE, JANUARY_FIRST_MS, None)
            .await
            .map(|_| ())
    ));
    assert!(unavailable(
        store
            .request_packet_capture_stop(PROJECT, CAPTURE, JANUARY_FIRST_MS)
            .await
            .map(|_| ())
    ));
    Ok(())
}

#[tokio::test]
async fn list_global_runners_and_open_series_alerts_without_resolved_state() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    node_project(&pool).await?;
    let project_id = Uuid::parse_str(PROJECT)?;
    let monitor_id = Uuid::parse_str(API_MONITOR)?;
    let up_id = Uuid::parse_str(UP)?;

    // Seed global, project-scoped, and deleted runners.
    let g_runner = Uuid::new_v4();
    let p_runner = Uuid::new_v4();
    let d_runner = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Runner" (
               "_id", "name", "slug", "key", "description", "isGlobalRunner",
               "isProjectDefault", "canRunRunbooks", "canRunCodeFixes", "takesCodeFixes",
               "canRunAiCommands", "agentVersion", "lastAlive", "version"
           ) VALUES
             ($1, 'Global Runner A', 'global-a', 'k-ga', 'Main runner', true, false, true, true, true, false, '1.2.3', now(), 1),
             ($2, 'Local Runner', 'local-r', 'k-lr', NULL, false, false, true, false, false, false, '1.0.0', now(), 1)"#,
    )
    .bind(g_runner)
    .bind(p_runner)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Runner" (
               "_id", "name", "slug", "key", "isGlobalRunner", "isProjectDefault",
               "canRunRunbooks", "canRunCodeFixes", "canRunAiCommands", "deletedAt", "version"
           ) VALUES ($1, 'Deleted Global', 'del-g', 'k-dg', true, false, true, false, false, now(), 1)"#,
    )
    .bind(d_runner)
    .execute(&pool)
    .await?;
    // One that has a project is that project's own, whatever it is marked as.
    sqlx::query(
        r#"INSERT INTO "Runner" (
               "_id", "projectId", "name", "slug", "key", "isGlobalRunner", "isProjectDefault",
               "canRunRunbooks", "canRunCodeFixes", "canRunAiCommands", "version"
           ) VALUES ($1, $2, 'Marked Runner', 'marked-r', 'k-mr', true, false, true, false, false, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    let store = PgCoreStore::new(pool.clone());
    let globals = store.list_global_runners().await?;
    assert_eq!(globals.len(), 1, "{globals:?}");
    assert_eq!(globals[0].id, g_runner.to_string());
    assert_eq!(globals[0].name, "Global Runner A");
    assert_eq!(globals[0].description.as_deref(), Some("Main runner"));
    assert!(globals[0].can_run_runbooks);
    assert_eq!(globals[0].can_run_code_fixes, Some(true));
    assert_eq!(globals[0].takes_code_fixes, Some(true));
    assert_eq!(globals[0].agent_version.as_deref(), Some("1.2.3"));

    // Seed MonitorStatus + Monitor + AlertState (WITHOUT any isResolvedState=true row) + AlertSeverity + Alert
    // to cover fetch_open_series_alerts's no-resolved-state branch.
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (
               "_id", "projectId", "name", "slug", "color", "priority",
               "isOperationalState", "isOfflineState", "isArchived", "version"
           ) VALUES ($1, $2, 'Up', 'up-sr', '#00ff00', 1, true, false, false, 1)"#,
    )
    .bind(up_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
               "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident",
               "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "isArchived",
               "isOwnerNotifiedOfResourceCreation", "keepMonitoringDuringIncidents",
               "keepResponseContent", "version"
           ) VALUES ($1, $2, 'API', 'api-sr', 'API', $3, false, false, false, false, false, false, false, 1)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(up_id)
    .execute(&pool)
    .await?;
    let state_open = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let alert_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "AlertState" (
               "_id", "projectId", "name", "color", "order",
               "isCreatedState", "isAcknowledgedState", "isResolvedState", "isArchived", "version"
           ) VALUES ($1, $2, 'Triggered', '#ff0000', 1, true, false, false, false, 1)"#,
    )
    .bind(state_open)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "AlertSeverity" ("_id", "projectId", "name", "slug", "color", "order", "isArchived", "version")
           VALUES ($1, $2, 'Sev1', 'sev1-sr', '#ff0000', 1, false, 1)"#,
    )
    .bind(sev_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Alert" (
               "_id", "projectId", "monitorId", "title", "currentAlertStateId", "alertSeverityId",
               "isCreatedAutomatically", "isOwnerNotifiedOfAlertCreation",
               "seriesFingerprint", "rolledUpSeriesFingerprints", "alertNumber", "version"
           ) VALUES ($1, $2, $3, 'High CPU', $4, $5, true, false, 'fp-primary', '["fp-rolled"]'::jsonb, 7, 1)"#,
    )
    .bind(alert_id)
    .bind(project_id)
    .bind(monitor_id)
    .bind(state_open)
    .bind(sev_id)
    .execute(&pool)
    .await?;

    let found = store
        .find_series_open_records(
            PROJECT,
            API_MONITOR,
            "Alert",
            &["fp-primary".to_string(), "fp-rolled".to_string()],
            &InteractionProps::root(),
        )
        .await?;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].id, alert_id.to_string());
    assert_eq!(found[0].number, 7);
    assert_eq!(
        found[0].fingerprints,
        vec!["fp-primary".to_string(), "fp-rolled".to_string()]
    );
    Ok(())
}
