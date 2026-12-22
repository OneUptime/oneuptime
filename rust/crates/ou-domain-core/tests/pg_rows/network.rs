//! The network inventory: rows Node's `NetworkDeviceService`,
//! `NetworkDeviceLinkService`, `NetworkSiteService`, the endpoint
//! collector, `NetworkTopologySuppressionService`, the discovery import
//! runner, `HostService`, `HostLogSessionService`,
//! `OpenStackProjectNoticeService`, `CloudConnectionService`,
//! `CloudResourceService` and the AI agent services write, read by
//! `PgCoreStore`, and what it writes, as they write it. And a
//! `CoreDomainState` over PostgreSQL alone, recording a monitor's status
//! where Node reads it.

use super::{node_project, pool, TestResult, PROJECT};
use chrono::{DateTime, Duration, Utc};
use ou_base_api::InMemoryAuthResolver;
use ou_domain_core::monitors_probes::{MonitorStatusTimelineEngine, RecordMonitorStatusInput};
use ou_domain_core::pg_store::{
    PgCoreStore, NOT_A_UUID_MESSAGE, REFERS_TO_NOTHING_MESSAGE, STORE_UNAVAILABLE_MESSAGE,
};
use ou_domain_core::{
    build_router, CloudConnectionRecord, CoreDomainConfig, CoreDomainState, DomainError,
    NetworkDeviceRecord, NetworkDiscoveredDeviceRecord, NetworkDiscoveryImportRecord,
    NetworkInventoryStore, OpenStackNoticeRecord, ResourceAiAgentRecord,
};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use uuid::Uuid;

const OTHER_PROJECT: &str = "22222222-2222-4222-8222-222222222222";
const HQ: &str = "5e100000-0000-4000-8000-000000000001";
const BRANCH: &str = "5e100000-0000-4000-8000-000000000002";
const EMPTY_SITE: &str = "5e100000-0000-4000-8000-000000000003";
const PARENT_OF_DELETED: &str = "5e100000-0000-4000-8000-000000000004";
const DELETED_SITE: &str = "5e100000-0000-4000-8000-000000000005";
const OTHER_SITE: &str = "5e100000-0000-4000-8000-000000000006";
const CORE: &str = "de000000-0000-4000-8000-000000000001";
const EDGE: &str = "de000000-0000-4000-8000-000000000002";
const LOBBY: &str = "de000000-0000-4000-8000-000000000003";
const RETIRED: &str = "de000000-0000-4000-8000-000000000004";
const ELSEWHERE: &str = "de000000-0000-4000-8000-000000000005";
const SPINE: &str = "de000000-0000-4000-8000-000000000006";
const PRINTER: &str = "e9000000-0000-4000-8000-000000000001";
const CAMERA: &str = "e9000000-0000-4000-8000-000000000002";
const SENSOR: &str = "e9000000-0000-4000-8000-000000000003";
const GONE_ENDPOINT: &str = "e9000000-0000-4000-8000-000000000004";
const OTHER_ENDPOINT: &str = "e9000000-0000-4000-8000-000000000005";
const SCAN: &str = "5c000000-0000-4000-8000-000000000001";
const SCAN_IMPORT: &str = "1a000000-0000-4000-8000-000000000001";
const DEVICES_IMPORT: &str = "1a000000-0000-4000-8000-000000000002";
const HOSTS_IMPORT: &str = "1a000000-0000-4000-8000-000000000003";
const DISCOVERED_IMPORT: &str = "1a000000-0000-4000-8000-000000000004";
const OTHER_IMPORT: &str = "1a000000-0000-4000-8000-000000000005";
const DELETED_IMPORT: &str = "1a000000-0000-4000-8000-000000000006";
const NEW_IMPORT: &str = "1a000000-0000-4000-8000-000000000007";
const WEB: &str = "40500000-0000-4000-8000-000000000001";
const DB: &str = "40500000-0000-4000-8000-000000000002";
const OTHER_HOST: &str = "40500000-0000-4000-8000-000000000003";
const SESSION: &str = "10900000-0000-4000-8000-000000000001";
const OTHER_SESSION: &str = "10900000-0000-4000-8000-000000000002";
const OPENSTACK: &str = "05000000-0000-4000-8000-000000000001";
const OTHER_OPENSTACK: &str = "05000000-0000-4000-8000-000000000002";
const NOTICE: &str = "0e500000-0000-4000-8000-000000000001";
const OTHER_NOTICE: &str = "0e500000-0000-4000-8000-000000000002";
const STREAMING: &str = "cc000000-0000-4000-8000-000000000001";
const IDLE: &str = "cc000000-0000-4000-8000-000000000002";
const OTHER_CONNECTION: &str = "cc000000-0000-4000-8000-000000000003";
const BARE: &str = "cc000000-0000-4000-8000-000000000004";
const UNTOUCHED: &str = "cc000000-0000-4000-8000-000000000005";
const VM: &str = "c4000000-0000-4000-8000-000000000001";
const OTHER_VM: &str = "c4000000-0000-4000-8000-000000000002";
const LONE_VM: &str = "c4000000-0000-4000-8000-000000000003";
const BARE_VM: &str = "c4000000-0000-4000-8000-000000000004";
const ELSEWHERE_VM: &str = "c4000000-0000-4000-8000-000000000005";
const FRESH_VM: &str = "c4000000-0000-4000-8000-000000000006";
const HOST_RESOURCE: &str = "a1000000-0000-4000-8000-000000000001";
const DOCKER_RESOURCE: &str = "a1000000-0000-4000-8000-000000000002";
const CLUSTER: &str = "c1000000-0000-4000-8000-000000000001";
const NEW_CLUSTER: &str = "c1000000-0000-4000-8000-000000000002";
const UP: &str = "5a000000-0000-4000-8000-0000000000a1";
const DOWN: &str = "5a000000-0000-4000-8000-0000000000a2";
const MONITOR: &str = "40000000-0000-4000-8000-0000000000a1";
const MISSING: &str = "99999999-9999-4999-8999-999999999999";

const JANUARY_FIFTH_MS: i64 = 1_767_571_200_000;

fn id(raw: &str) -> Result<Uuid, uuid::Error> {
    Uuid::parse_str(raw)
}

fn not_a_uuid<T>(result: Result<T, DomainError>) -> bool {
    matches!(result, Err(DomainError::BadData(m)) if m == NOT_A_UUID_MESSAGE)
}

fn refers_to_nothing<T>(result: Result<T, DomainError>) -> bool {
    matches!(result, Err(DomainError::BadData(m)) if m == REFERS_TO_NOTHING_MESSAGE)
}

fn not_found<T>(result: Result<T, DomainError>, message: &str) -> bool {
    matches!(result, Err(DomainError::NotFound(m)) if m == message)
}

/// A hash of the shape Node keeps a key's: 64 hex digits.
fn hash(digit: char) -> String {
    digit.to_string().repeat(64)
}

/// Every table these scenarios write, rows that refer to others first.
const WRITTEN_TABLES: [&str; 26] = [
    "MonitorStatusTimeline",
    "Monitor",
    "MonitorStatus",
    "KubernetesAiAgent",
    "KubernetesCluster",
    "ResourceAiAgent",
    "CloudResource",
    "CloudConnection",
    "OpenStackProjectNotice",
    "OpenStackCloud",
    "HostLogSession",
    "Host",
    "NetworkDeviceDiscoveryImport",
    "NetworkDeviceDiscoveryScan",
    "Probe",
    "NetworkTopologySuppression",
    "NetworkEndpoint",
    "NetworkDeviceLink",
    "NetworkDevice",
    "ScheduledMaintenanceNetworkSite",
    "ScheduledMaintenance",
    "ScheduledMaintenanceState",
    "NetworkSite",
    "Project",
    "User",
    "UserSession",
];

/// Empties what a scenario wrote, its foreign keys unchecked.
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

/// The projects every scenario's rows belong to.
async fn projects(pool: &PgPool) -> TestResult {
    node_project(pool).await?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
           VALUES ($1, 'Other Co', 'other-co-1234567890', 1)"#,
    )
    .bind(id(OTHER_PROJECT)?)
    .execute(pool)
    .await?;
    Ok(())
}

/// A site as the scenarios compare it: its ID, its parent, where it is,
/// and the maintenance windows naming it.
type SiteRead<'a> = (&'a str, Option<&'a str>, Option<f64>, Option<f64>, u32);

/// An import as the scenarios compare it: its ID, scan, whether it is of
/// devices, its status, the devices it made and its retries.
type ImportRead<'a> = (&'a str, Option<&'a str>, bool, &'a str, u32, u32);

/// A host as the scenarios compare it: its ID, name, cloud machine, and
/// whether and why it needs attention.
type HostRead<'a> = (&'a str, &'a str, Option<&'a str>, bool, Option<&'a str>);

fn store(pool: &PgPool) -> PgCoreStore {
    PgCoreStore::new(pool.clone())
}

/// Every scenario below, in one database: each starts from what the one
/// before wrote cleared away.
#[tokio::test]
async fn network_rows_are_the_rows_both_releases_read_and_write() -> TestResult {
    let (_db, pool) = or_skip!(pool().await?);
    projects(&pool).await?;
    devices_node_made_are_read_with_their_links(&pool).await?;
    clear(&pool).await?;
    projects(&pool).await?;
    what_rust_writes_of_a_device_is_what_node_reads(&pool).await?;
    clear(&pool).await?;
    projects(&pool).await?;
    sites_are_read_with_the_maintenance_naming_them(&pool).await?;
    clear(&pool).await?;
    projects(&pool).await?;
    discovered_devices_are_the_endpoints_devices_saw(&pool).await?;
    clear(&pool).await?;
    projects(&pool).await?;
    discovery_imports_are_the_runners_rows(&pool).await?;
    clear(&pool).await?;
    projects(&pool).await?;
    appliances_are_the_serial_numbers_devices_hold(&pool).await?;
    clear(&pool).await?;
    projects(&pool).await?;
    hosts_log_sessions_and_notices_are_nodes_rows(&pool).await?;
    clear(&pool).await?;
    projects(&pool).await?;
    stream_keys_are_kept_as_node_keeps_them(&pool).await?;
    clear(&pool).await?;
    projects(&pool).await?;
    metrics_added_to_a_resource_are_its_connections(&pool).await?;
    clear(&pool).await?;
    projects(&pool).await?;
    ai_agents_are_nodes_rows(&pool).await?;
    clear(&pool).await?;
    projects(&pool).await?;
    a_core_domain_state_over_postgres_records_a_monitors_status(&pool).await?;
    a_database_that_cannot_be_reached_is_said_so(&pool).await
}

/// A site of `project` as `NetworkSiteService` makes one, under `parent`.
async fn node_site(
    pool: &PgPool,
    site: &str,
    project: &str,
    parent: Option<&str>,
    at: &str,
    deleted: bool,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "projectId", "name", "slug", "parentSiteId",
           "version", "createdAt", "updatedAt", "deletedAt")
           VALUES ($1, $2, 'Site ' || right($1::text, 1), 'site-' || $1::text, $3, 1,
           $4::timestamptz, $4::timestamptz, CASE WHEN $5 THEN now() END)"#,
    )
    .bind(id(site)?)
    .bind(id(project)?)
    .bind(parent.map(id).transpose()?)
    .bind(at)
    .bind(deleted)
    .execute(pool)
    .await?;
    Ok(())
}

/// A device of `project` as `NetworkDeviceService` makes one: up or down
/// at its last poll, or not polled yet.
async fn node_device(
    pool: &PgPool,
    device: &str,
    project: &str,
    name: &str,
    reachable: Option<bool>,
    at: &str,
    deleted: bool,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "hostname", "slug",
           "isReachable", "version", "createdByActorType", "createdAt", "updatedAt",
           "deletedAt")
           VALUES ($1, $2, $3, lower($3) || '.lan', lower($3) || '-' || $1::text, $4, 1,
           'User', $5::timestamptz, $5::timestamptz, CASE WHEN $6 THEN now() END)"#,
    )
    .bind(id(device)?)
    .bind(id(project)?)
    .bind(name)
    .bind(reachable)
    .bind(at)
    .bind(deleted)
    .execute(pool)
    .await?;
    Ok(())
}

/// A link Node's topology collector found from `from` to `to`.
async fn node_link(pool: &PgPool, from: &str, to: &str, at: &str, deleted: bool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceLink" ("_id", "projectId", "fromDeviceId", "toDeviceId",
           "version", "createdAt", "updatedAt", "deletedAt")
           VALUES (gen_random_uuid(), $1, $2, $3, 1, $4::timestamptz, $4::timestamptz,
           CASE WHEN $5 THEN now() END)"#,
    )
    .bind(id(PROJECT)?)
    .bind(id(from)?)
    .bind(id(to)?)
    .bind(at)
    .bind(deleted)
    .execute(pool)
    .await?;
    Ok(())
}

/// The devices of the project, and one of another project's.
async fn node_devices(pool: &PgPool) -> TestResult {
    node_site(pool, HQ, PROJECT, None, "2026-01-01T00:00:00Z", false).await?;
    node_device(
        pool,
        CORE,
        PROJECT,
        "Core",
        Some(true),
        "2026-01-01T00:00:00Z",
        false,
    )
    .await?;
    node_device(
        pool,
        EDGE,
        PROJECT,
        "Edge",
        Some(false),
        "2026-01-02T00:00:00Z",
        false,
    )
    .await?;
    node_device(
        pool,
        LOBBY,
        PROJECT,
        "Lobby",
        None,
        "2026-01-03T00:00:00Z",
        false,
    )
    .await?;
    node_device(
        pool,
        RETIRED,
        PROJECT,
        "Retired",
        None,
        "2025-12-01T00:00:00Z",
        true,
    )
    .await?;
    node_device(
        pool,
        ELSEWHERE,
        OTHER_PROJECT,
        "Elsewhere",
        Some(true),
        "2026-01-04T00:00:00Z",
        false,
    )
    .await?;
    sqlx::query(r#"UPDATE "NetworkDevice" SET "siteId" = $1 WHERE "_id" = $2"#)
        .bind(id(HQ)?)
        .bind(id(CORE)?)
        .execute(pool)
        .await?;
    Ok(())
}

/// The devices a device's live links run to, in the order they were made,
/// gone devices too.
async fn links_from(
    pool: &PgPool,
    device: &str,
) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let rows = sqlx::query(
        r#"SELECT "toDeviceId" FROM "NetworkDeviceLink"
           WHERE "fromDeviceId" = $1 AND "deletedAt" IS NULL ORDER BY "createdAt", "_id""#,
    )
    .bind(id(device)?)
    .fetch_all(pool)
    .await?;
    rows.iter()
        .map(|row| Ok(row.try_get::<Uuid, _>("toDeviceId")?.to_string()))
        .collect()
}

async fn version_of(
    pool: &PgPool,
    table: &str,
    row: &str,
) -> Result<i32, Box<dyn std::error::Error>> {
    Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        r#"SELECT "version" FROM "{table}" WHERE "_id" = $1"#
    )))
    .bind(id(row)?)
    .fetch_one(pool)
    .await?)
}

async fn devices_node_made_are_read_with_their_links(pool: &PgPool) -> TestResult {
    node_devices(pool).await?;
    node_link(pool, CORE, LOBBY, "2026-01-05T00:00:00Z", false).await?;
    node_link(pool, CORE, EDGE, "2026-01-04T00:00:00Z", false).await?;
    node_link(pool, CORE, RETIRED, "2026-01-03T00:00:00Z", false).await?;
    node_link(pool, EDGE, CORE, "2026-01-03T00:00:00Z", true).await?;
    let store = store(pool);

    let devices = store.list_network_devices(PROJECT).await?;
    let read: Vec<(&str, &str, &str, Option<&str>, &str)> = devices
        .iter()
        .map(|d| {
            (
                d.id.as_str(),
                d.name.as_str(),
                d.ip_address.as_str(),
                d.site_id.as_deref(),
                d.status.as_str(),
            )
        })
        .collect();
    assert_eq!(
        read,
        vec![
            (LOBBY, "Lobby", "lobby.lan", None, "Unknown"),
            (EDGE, "Edge", "edge.lan", None, "Down"),
            (CORE, "Core", "core.lan", Some(HQ), "Up"),
        ]
    );
    let core = store
        .get_network_device(PROJECT, &CORE.to_uppercase())
        .await?
        .ok_or("no device")?;
    assert_eq!(core.project_id, PROJECT);
    assert_eq!(core.neighbor_device_ids, vec![EDGE, LOBBY]);
    assert!(core.latency_ms.abs() < f64::EPSILON);
    let edge = store
        .get_network_device(PROJECT, EDGE)
        .await?
        .ok_or("no device")?;
    assert!(edge.neighbor_device_ids.is_empty());
    for (project, device) in [
        (PROJECT, ELSEWHERE),
        (PROJECT, RETIRED),
        (PROJECT, "nope"),
        ("nope", CORE),
    ] {
        assert!(store.get_network_device(project, device).await?.is_none());
    }
    assert!(store.list_network_devices("nope").await?.is_empty());
    Ok(())
}

fn device(
    id: &str,
    project: &str,
    name: &str,
    status: &str,
    neighbors: &[&str],
) -> NetworkDeviceRecord {
    NetworkDeviceRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        name: name.to_string(),
        ip_address: "10.0.0.9".to_string(),
        site_id: Some(HQ.to_string()),
        status: status.to_string(),
        latency_ms: 4.5,
        neighbor_device_ids: neighbors.iter().map(|n| n.to_string()).collect(),
        ..Default::default()
    }
}

async fn what_rust_writes_of_a_device_is_what_node_reads(pool: &PgPool) -> TestResult {
    node_devices(pool).await?;
    node_link(pool, CORE, LOBBY, "2026-01-05T00:00:00Z", false).await?;
    node_link(pool, CORE, RETIRED, "2026-01-03T00:00:00Z", false).await?;
    let store = store(pool);

    let upper_edge = EDGE.to_uppercase();
    let spine = device(
        SPINE,
        PROJECT,
        "Spine",
        "Up",
        &[EDGE, &upper_edge, ELSEWHERE, RETIRED, LOBBY],
    );
    store.upsert_network_device(spine.clone()).await?;
    let row = sqlx::query(
        r#"SELECT "name", "hostname", "siteId", "isReachable", "slug", "version",
           "createdByActorType", "serialNumber" FROM "NetworkDevice" WHERE "_id" = $1"#,
    )
    .bind(id(SPINE)?)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("name")?, "Spine");
    assert_eq!(row.try_get::<String, _>("hostname")?, "10.0.0.9");
    assert_eq!(row.try_get::<Option<Uuid>, _>("siteId")?, Some(id(HQ)?));
    assert_eq!(row.try_get::<Option<bool>, _>("isReachable")?, Some(true));
    assert!(row.try_get::<String, _>("slug")?.starts_with("spine-"));
    assert_eq!(row.try_get::<i32, _>("version")?, 1);
    assert_eq!(
        row.try_get::<Option<String>, _>("createdByActorType")?
            .as_deref(),
        Some("System")
    );
    assert_eq!(links_from(pool, SPINE).await?, vec![EDGE, LOBBY]);
    let read = store
        .get_network_device(PROJECT, SPINE)
        .await?
        .ok_or("no device")?;
    assert_eq!(read.neighbor_device_ids, vec![EDGE, LOBBY]);
    assert_eq!(read.status, "Up");

    // The same device again is no change.
    store.upsert_network_device(spine).await?;
    assert_eq!(version_of(pool, "NetworkDevice", SPINE).await?, 1);
    assert_eq!(links_from(pool, SPINE).await?, vec![EDGE, LOBBY]);

    // A device with no name, polled to neither, naming one neighbor less.
    store
        .upsert_network_device(device(SPINE, PROJECT, "", "Degraded", &[LOBBY]))
        .await?;
    assert_eq!(version_of(pool, "NetworkDevice", SPINE).await?, 2);
    let reachable: Option<bool> =
        sqlx::query_scalar(r#"SELECT "isReachable" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(id(SPINE)?)
            .fetch_one(pool)
            .await?;
    assert_eq!(reachable, None);
    assert_eq!(links_from(pool, SPINE).await?, vec![LOBBY]);
    let unlinked: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "NetworkDeviceLink" WHERE "fromDeviceId" = $1"#)
            .bind(id(SPINE)?)
            .fetch_one(pool)
            .await?;
    assert_eq!(unlinked, 1);

    // A link to a device that is gone is Node's to clear.
    store
        .upsert_network_device(device(CORE, PROJECT, "Core", "Down", &[EDGE]))
        .await?;
    assert_eq!(links_from(pool, CORE).await?, vec![RETIRED, EDGE]);
    assert_eq!(
        store
            .get_network_device(PROJECT, CORE)
            .await?
            .ok_or("no device")?
            .status,
        "Down"
    );

    // Another project's device, or a deleted one, is not the project's.
    for gone in [ELSEWHERE, RETIRED] {
        assert!(not_found(
            store
                .upsert_network_device(device(gone, PROJECT, "Taken", "Up", &[]))
                .await,
            "Network device not found."
        ));
    }
    assert_eq!(version_of(pool, "NetworkDevice", ELSEWHERE).await?, 1);
    let mut no_site = device(SPINE, PROJECT, "Spine", "Up", &[]);
    no_site.site_id = Some(MISSING.to_string());
    assert!(refers_to_nothing(
        store.upsert_network_device(no_site).await
    ));
    for (device_id, project, neighbor, site) in [
        ("nope", PROJECT, EDGE, HQ),
        (SPINE, "nope", EDGE, HQ),
        (SPINE, PROJECT, "nope", HQ),
        (SPINE, PROJECT, EDGE, "nope"),
    ] {
        let mut odd = device(device_id, project, "Spine", "Up", &[neighbor]);
        odd.site_id = Some(site.to_string());
        assert!(not_a_uuid(store.upsert_network_device(odd).await));
    }
    Ok(())
}

/// A maintenance event of `project`, ending `ends_in_hours` from now,
/// naming `sites`, as `ScheduledMaintenanceService` makes one.
async fn node_maintenance(
    pool: &PgPool,
    event: &str,
    project: &str,
    state: &str,
    ends_in_hours: i64,
    deleted: bool,
    sites: &[&str],
) -> TestResult {
    let ends_at = Utc::now() + Duration::hours(ends_in_hours);
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenance" ("_id", "projectId", "title", "slug",
           "currentScheduledMaintenanceStateId", "startsAt", "endsAt", "version",
           "deletedAt")
           VALUES ($1, $2, 'Core switch upgrade', 'core-switch-upgrade-' || $1::text, $3,
           $4 - interval '2 hours', $4, 1, CASE WHEN $5 THEN now() END)"#,
    )
    .bind(id(event)?)
    .bind(id(project)?)
    .bind(id(state)?)
    .bind(ends_at)
    .bind(deleted)
    .execute(pool)
    .await?;
    for site in sites {
        sqlx::query(
            r#"INSERT INTO "ScheduledMaintenanceNetworkSite" ("scheduledMaintenanceId",
               "networkSiteId") VALUES ($1, $2)"#,
        )
        .bind(id(event)?)
        .bind(id(site)?)
        .execute(pool)
        .await?;
    }
    Ok(())
}

async fn node_maintenance_state(pool: &PgPool, state: &str, project: &str) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "ScheduledMaintenanceState" ("_id", "projectId", "name", "slug",
           "color", "order", "isOngoingState", "version")
           VALUES ($1, $2, 'Ongoing', 'ongoing-' || $1::text, '#f1c40f', 2, true, 1)"#,
    )
    .bind(id(state)?)
    .bind(id(project)?)
    .execute(pool)
    .await?;
    Ok(())
}

async fn sites_are_read_with_the_maintenance_naming_them(pool: &PgPool) -> TestResult {
    const STATE: &str = "57000000-0000-4000-8000-000000000001";
    const OTHER_STATE: &str = "57000000-0000-4000-8000-000000000002";
    node_site(pool, HQ, PROJECT, None, "2026-01-01T00:00:00Z", false).await?;
    node_site(
        pool,
        BRANCH,
        PROJECT,
        Some(HQ),
        "2026-01-02T00:00:00Z",
        false,
    )
    .await?;
    node_site(
        pool,
        EMPTY_SITE,
        PROJECT,
        None,
        "2026-01-03T00:00:00Z",
        false,
    )
    .await?;
    node_site(
        pool,
        PARENT_OF_DELETED,
        PROJECT,
        None,
        "2026-01-04T00:00:00Z",
        false,
    )
    .await?;
    node_site(
        pool,
        DELETED_SITE,
        PROJECT,
        Some(PARENT_OF_DELETED),
        "2026-01-05T00:00:00Z",
        true,
    )
    .await?;
    node_site(
        pool,
        OTHER_SITE,
        OTHER_PROJECT,
        None,
        "2026-01-06T00:00:00Z",
        false,
    )
    .await?;
    sqlx::query(
        r#"UPDATE "NetworkSite" SET "latitude" = 52.52, "longitude" = 13.405 WHERE "_id" = $1"#,
    )
    .bind(id(HQ)?)
    .execute(pool)
    .await?;
    sqlx::query(r#"UPDATE "NetworkSite" SET "latitude" = 48.1374 WHERE "_id" = $1"#)
        .bind(id(BRANCH)?)
        .execute(pool)
        .await?;
    node_maintenance_state(pool, STATE, PROJECT).await?;
    node_maintenance_state(pool, OTHER_STATE, OTHER_PROJECT).await?;
    let event = |n: u8| format!("5e000000-0000-4000-8000-0000000000{n:02}");
    node_maintenance(pool, &event(1), PROJECT, STATE, 2, false, &[HQ, BRANCH]).await?;
    node_maintenance(pool, &event(2), PROJECT, STATE, 48, false, &[BRANCH]).await?;
    node_maintenance(pool, &event(3), PROJECT, STATE, -1, false, &[BRANCH, HQ]).await?;
    node_maintenance(pool, &event(4), PROJECT, STATE, 2, true, &[BRANCH]).await?;
    node_maintenance(
        pool,
        &event(5),
        OTHER_PROJECT,
        OTHER_STATE,
        2,
        false,
        &[BRANCH],
    )
    .await?;
    let store = store(pool);

    let sites = store.list_network_sites(PROJECT).await?;
    let read: Vec<SiteRead<'_>> = sites
        .iter()
        .map(|s| {
            (
                s.id.as_str(),
                s.parent_site_id.as_deref(),
                s.latitude,
                s.longitude,
                s.active_maintenance_windows,
            )
        })
        .collect();
    assert_eq!(
        read,
        vec![
            (PARENT_OF_DELETED, None, None, None, 0),
            (EMPTY_SITE, None, None, None, 0),
            (BRANCH, Some(HQ), Some(48.1374), None, 2),
            (HQ, None, Some(52.52), Some(13.405), 1),
        ]
    );
    assert_eq!(sites[3].name, "Site 1");
    assert_eq!(sites[3].project_id, PROJECT);

    // A site with child sites, deleted or not, is kept; Node refuses to
    // delete one.
    for (project, kept) in [
        (PROJECT, HQ),
        (PROJECT, PARENT_OF_DELETED),
        (PROJECT, OTHER_SITE),
        (PROJECT, DELETED_SITE),
        (PROJECT, "nope"),
        ("nope", EMPTY_SITE),
    ] {
        assert!(!store.delete_network_site(project, kept).await?);
    }
    assert!(store.delete_network_site(PROJECT, BRANCH).await?);
    assert!(store.delete_network_site(PROJECT, EMPTY_SITE).await?);
    let left: i64 = sqlx::query_scalar(r#"SELECT count(*) FROM "NetworkSite""#)
        .fetch_one(pool)
        .await?;
    assert_eq!(left, 4);
    let windows_left: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "ScheduledMaintenanceNetworkSite""#)
            .fetch_one(pool)
            .await?;
    assert_eq!(windows_left, 2);
    Ok(())
}

/// An endpoint a device of `project` saw, by `hostname` and `ip` when it
/// had them, last seen `seen`.
async fn node_endpoint(
    pool: &PgPool,
    endpoint: &str,
    project: &str,
    (hostname, ip): (Option<&str>, Option<&str>),
    seen: Option<&str>,
    deleted: bool,
) -> TestResult {
    let attached = if project == PROJECT { CORE } else { ELSEWHERE };
    sqlx::query(
        r#"INSERT INTO "NetworkEndpoint" ("_id", "projectId", "attachedNetworkDeviceId",
           "macAddress", "hostname", "ipAddress", "lastSeenAt", "version", "deletedAt")
           VALUES ($1, $2, $3, '02:00:00:00:00:' || right($1::text, 2), $4, $5,
           $6::timestamptz, 1, CASE WHEN $7 THEN now() END)"#,
    )
    .bind(id(endpoint)?)
    .bind(id(project)?)
    .bind(id(attached)?)
    .bind(hostname)
    .bind(ip)
    .bind(seen)
    .bind(deleted)
    .execute(pool)
    .await?;
    Ok(())
}

/// `node` of `project` hidden from the topology map, as the Discovered
/// Devices list hides it.
async fn node_suppression(pool: &PgPool, project: &str, node: &str, deleted: bool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "NetworkTopologySuppression" ("_id", "projectId", "nodeKey",
           "nodeName", "reason", "version", "deletedAt")
           VALUES (gen_random_uuid(), $1, $2, 'printer-2f', 'Not ours', 1,
           CASE WHEN $3 THEN now() END)"#,
    )
    .bind(id(project)?)
    .bind(node)
    .bind(deleted)
    .execute(pool)
    .await?;
    Ok(())
}

/// The suppressions of `node` in `project`: live ones, and all.
async fn suppressions(
    pool: &PgPool,
    project: &str,
    node: &str,
) -> Result<(i64, i64), Box<dyn std::error::Error>> {
    let row = sqlx::query(
        r#"SELECT count(*) FILTER (WHERE "deletedAt" IS NULL) AS "live", count(*) AS "all"
           FROM "NetworkTopologySuppression" WHERE "projectId" = $1 AND "nodeKey" = $2"#,
    )
    .bind(id(project)?)
    .bind(node)
    .fetch_one(pool)
    .await?;
    Ok((row.try_get("live")?, row.try_get("all")?))
}

fn discovered(
    endpoint: &str,
    hostname: &str,
    ip: &str,
    hidden: bool,
) -> NetworkDiscoveredDeviceRecord {
    NetworkDiscoveredDeviceRecord {
        id: endpoint.to_string(),
        project_id: PROJECT.to_string(),
        scan_id: SCAN.to_string(),
        hostname: hostname.to_string(),
        ip_address: ip.to_string(),
        hidden_from_map: hidden,
    }
}

async fn discovered_devices_are_the_endpoints_devices_saw(pool: &PgPool) -> TestResult {
    node_devices(pool).await?;
    let seen = |day: u8| format!("2026-01-0{day}T00:00:00Z");
    node_endpoint(
        pool,
        PRINTER,
        PROJECT,
        (Some("printer-2f"), Some("10.0.0.20")),
        Some(&seen(3)),
        false,
    )
    .await?;
    node_endpoint(
        pool,
        CAMERA,
        PROJECT,
        (Some(""), Some("10.0.0.21")),
        Some(&seen(2)),
        false,
    )
    .await?;
    node_endpoint(pool, SENSOR, PROJECT, (None, None), None, false).await?;
    node_endpoint(
        pool,
        GONE_ENDPOINT,
        PROJECT,
        (Some("gone"), None),
        Some(&seen(4)),
        true,
    )
    .await?;
    node_endpoint(
        pool,
        OTHER_ENDPOINT,
        OTHER_PROJECT,
        (Some("theirs"), None),
        Some(&seen(5)),
        false,
    )
    .await?;
    let printer = format!("endpoint:{PRINTER}");
    let camera = format!("endpoint:{CAMERA}");
    let sensor = format!("endpoint:{SENSOR}");
    node_suppression(pool, PROJECT, &printer, false).await?;
    node_suppression(pool, PROJECT, &camera, true).await?;
    node_suppression(pool, OTHER_PROJECT, &camera, false).await?;
    let store = store(pool);

    let listed = store.list_discovered_devices(PROJECT).await?;
    let read: Vec<(&str, &str, &str, &str, bool)> = listed
        .iter()
        .map(|d| {
            (
                d.id.as_str(),
                d.scan_id.as_str(),
                d.hostname.as_str(),
                d.ip_address.as_str(),
                d.hidden_from_map,
            )
        })
        .collect();
    assert_eq!(
        read,
        vec![
            (PRINTER, "", "printer-2f", "10.0.0.20", true),
            (CAMERA, "", "10.0.0.21", "10.0.0.21", false),
            (SENSOR, "", "02:00:00:00:00:03", "", false),
        ]
    );
    assert_eq!(listed[0].project_id, PROJECT);

    // Hidden by its address when it has no name, once however often.
    for _ in 0..2 {
        store
            .upsert_discovered_device(discovered(CAMERA, " ", "10.0.0.21", true))
            .await?;
    }
    assert_eq!(suppressions(pool, PROJECT, &camera).await?, (1, 2));
    let row = sqlx::query(
        r#"SELECT "nodeName", "reason", "version", "createdByActorType"
           FROM "NetworkTopologySuppression"
           WHERE "projectId" = $1 AND "nodeKey" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(id(PROJECT)?)
    .bind(&camera)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        row.try_get::<Option<String>, _>("nodeName")?.as_deref(),
        Some("10.0.0.21")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("reason")?.as_deref(),
        Some("Hidden from the map on the Discovered Devices list.")
    );
    assert_eq!(row.try_get::<i32, _>("version")?, 1);
    assert_eq!(
        row.try_get::<Option<String>, _>("createdByActorType")?
            .as_deref(),
        Some("System")
    );
    // By its name, as much of it as Node keeps.
    store
        .upsert_discovered_device(discovered(SENSOR, &"s".repeat(150), "", true))
        .await?;
    let name: Option<String> = sqlx::query_scalar(
        r#"SELECT "nodeName" FROM "NetworkTopologySuppression" WHERE "nodeKey" = $1"#,
    )
    .bind(&sensor)
    .fetch_one(pool)
    .await?;
    assert_eq!(name, Some("s".repeat(100)));

    // Shown again: the project's suppressions of it are gone, another
    // project's are its own.
    store
        .upsert_discovered_device(discovered(CAMERA, "", "10.0.0.21", false))
        .await?;
    assert_eq!(suppressions(pool, PROJECT, &camera).await?, (0, 0));
    assert_eq!(suppressions(pool, OTHER_PROJECT, &camera).await?, (1, 1));
    assert!(
        !store.list_discovered_devices(PROJECT).await?[1].hidden_from_map
            && store.list_discovered_devices(PROJECT).await?[2].hidden_from_map
    );

    for gone in [OTHER_ENDPOINT, GONE_ENDPOINT] {
        assert!(not_found(
            store
                .upsert_discovered_device(discovered(gone, "x", "", true))
                .await,
            "Discovered device not found."
        ));
    }
    assert!(not_a_uuid(
        store
            .upsert_discovered_device(discovered("nope", "x", "", true))
            .await
    ));
    assert!(store.list_discovered_devices("nope").await?.is_empty());
    Ok(())
}

/// A discovery import as Node's runner keeps one.
async fn node_import(
    pool: &PgPool,
    import: &str,
    project: &str,
    scan: Option<&str>,
    (hosts, results): (Value, Value),
    progress: Value,
    at: &str,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceDiscoveryImport" ("_id", "projectId",
           "networkDeviceDiscoveryScanId", "status", "hosts", "results", "progress",
           "settings", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, $3, 'Completed', $4, $5, $6, '{}'::jsonb, 1, $7::timestamptz,
           $7::timestamptz)"#,
    )
    .bind(id(import)?)
    .bind(id(project)?)
    .bind(scan.map(id).transpose()?)
    .bind(hosts)
    .bind(results)
    .bind(progress)
    .bind(at)
    .execute(pool)
    .await?;
    Ok(())
}

fn import(
    id: &str,
    project: &str,
    scan: Option<&str>,
    status: &str,
    imported: u32,
) -> NetworkDiscoveryImportRecord {
    NetworkDiscoveryImportRecord {
        id: id.to_string(),
        project_id: project.to_string(),
        scan_id: scan.map(str::to_string),
        is_of_devices: true,
        status: status.to_string(),
        imported_count: imported,
        retry_count: 2,
        created_at_ms: JANUARY_FIFTH_MS,
        ..Default::default()
    }
}

async fn discovery_imports_are_the_runners_rows(pool: &PgPool) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "key", "name", "slug", "probeVersion", "projectId",
           "isGlobalProbe", "connectionStatus", "version")
           VALUES ($1, 'probe-key', 'Office', 'office', '1.0.0', $2, false, 'connected', 1)"#,
    )
    .bind(id("31000000-0000-4000-8000-0000000000f1")?)
    .bind(id(PROJECT)?)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDeviceDiscoveryScan" ("_id", "projectId", "probeId", "cidr",
           "version") VALUES ($1, $2, $3, '10.0.0.0/24', 1)"#,
    )
    .bind(id(SCAN)?)
    .bind(id(PROJECT)?)
    .bind(id("31000000-0000-4000-8000-0000000000f1")?)
    .execute(pool)
    .await?;
    let known = json!([{ "ipAddress": "10.0.0.5", "existingDeviceId": CORE }]);
    node_import(
        pool,
        SCAN_IMPORT,
        PROJECT,
        Some(SCAN),
        (json!([]), known.clone()),
        json!({ "hosts": 9, "devicesCreated": 4 }),
        "2026-01-01T00:00:00Z",
    )
    .await?;
    node_import(
        pool,
        DEVICES_IMPORT,
        PROJECT,
        None,
        (json!([]), known),
        json!({ "devicesCreated": 0 }),
        "2026-01-02T00:00:00Z",
    )
    .await?;
    node_import(
        pool,
        HOSTS_IMPORT,
        PROJECT,
        None,
        (
            json!([{ "existingDevice": { "deviceId": CORE.to_uppercase() } }]),
            json!([]),
        ),
        json!({}),
        "2026-01-03T00:00:00Z",
    )
    .await?;
    node_import(
        pool,
        DISCOVERED_IMPORT,
        PROJECT,
        None,
        (
            json!({ "existingDevice": { "deviceId": CORE } }),
            json!([
                { "ipAddress": "", "existingDeviceId": CORE },
                { "ipAddress": "10.0.0.6" },
                { "ipAddress": "10.0.0.7", "existingDeviceId": 7 },
            ]),
        ),
        json!("not a count"),
        "2026-01-04T00:00:00Z",
    )
    .await?;
    node_import(
        pool,
        OTHER_IMPORT,
        OTHER_PROJECT,
        None,
        (json!([]), json!({})),
        json!({ "devicesCreated": 1 }),
        "2026-01-05T00:00:00Z",
    )
    .await?;
    node_import(
        pool,
        DELETED_IMPORT,
        PROJECT,
        None,
        (json!([]), json!([])),
        json!({}),
        "2026-01-06T00:00:00Z",
    )
    .await?;
    sqlx::query(
        r#"UPDATE "NetworkDeviceDiscoveryImport" SET "deletedAt" = now() WHERE "_id" = $1"#,
    )
    .bind(id(DELETED_IMPORT)?)
    .execute(pool)
    .await?;
    let store = store(pool);

    let imports = store.list_discovery_imports(PROJECT).await?;
    let read: Vec<ImportRead<'_>> = imports
        .iter()
        .map(|i| {
            (
                i.id.as_str(),
                i.scan_id.as_deref(),
                i.is_of_devices,
                i.status.as_str(),
                i.imported_count,
                i.retry_count,
            )
        })
        .collect();
    assert_eq!(
        read,
        vec![
            (DISCOVERED_IMPORT, None, false, "Completed", 0, 0),
            (HOSTS_IMPORT, None, true, "Completed", 0, 0),
            (DEVICES_IMPORT, None, true, "Completed", 0, 0),
            (SCAN_IMPORT, Some(SCAN), false, "Completed", 4, 0),
        ]
    );
    assert_eq!(imports[3].created_at_ms, 1_767_225_600_000);
    assert_eq!(imports[3].project_id, PROJECT);
    // An import is found by its ID alone; the routes check its project.
    let theirs = store
        .get_discovery_import(OTHER_IMPORT)
        .await?
        .ok_or("no import")?;
    assert_eq!(
        (theirs.project_id.as_str(), theirs.imported_count),
        (OTHER_PROJECT, 1)
    );
    for gone in [DELETED_IMPORT, MISSING, "nope"] {
        assert!(store.get_discovery_import(gone).await?.is_none());
    }

    // A new import, as Node's runner starts one.
    store
        .upsert_discovery_import(import(NEW_IMPORT, PROJECT, Some(SCAN), "Running", 0))
        .await?;
    let row = sqlx::query(
        r#"SELECT "hosts", "results", "progress", "settings", "resumeCount", "version",
           "createdAt", "createdByActorType", "networkDeviceDiscoveryScanId"
           FROM "NetworkDeviceDiscoveryImport" WHERE "_id" = $1"#,
    )
    .bind(id(NEW_IMPORT)?)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<Value, _>("hosts")?, json!([]));
    assert_eq!(row.try_get::<Value, _>("results")?, json!([]));
    assert_eq!(
        row.try_get::<Value, _>("progress")?,
        json!({
            "hosts": 0, "hostsDone": 0, "devicesCreated": 0, "devicesAlreadyAdded": 0,
            "devicesFailed": 0, "devicesNotReached": 0, "monitorsRequested": 0,
            "monitorsCreated": 0, "monitorsAlreadyThere": 0, "monitorsFailed": 0,
            "monitorsSkipped": 0,
        })
    );
    assert_eq!(
        row.try_get::<Value, _>("settings")?,
        json!({ "pollingIntervalInMinutes": 5, "applyVendorTemplates": true, "alerting": "None" })
    );
    assert_eq!(row.try_get::<Option<i32>, _>("resumeCount")?, Some(0));
    assert_eq!(row.try_get::<i32, _>("version")?, 1);
    assert_eq!(
        row.try_get::<DateTime<Utc>, _>("createdAt")?
            .timestamp_millis(),
        JANUARY_FIFTH_MS
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("createdByActorType")?
            .as_deref(),
        Some("System")
    );
    assert_eq!(
        row.try_get::<Option<Uuid>, _>("networkDeviceDiscoveryScanId")?,
        Some(id(SCAN)?)
    );
    store
        .upsert_discovery_import(import(NEW_IMPORT, PROJECT, Some(SCAN), "Running", 0))
        .await?;
    assert_eq!(
        version_of(pool, "NetworkDeviceDiscoveryImport", NEW_IMPORT).await?,
        1
    );
    store
        .upsert_discovery_import(import(NEW_IMPORT, PROJECT, None, "Completed", 3))
        .await?;
    let read = store
        .get_discovery_import(NEW_IMPORT)
        .await?
        .ok_or("no import")?;
    assert_eq!(
        (read.scan_id, read.status.as_str(), read.imported_count),
        (None, "Completed", 3)
    );
    assert_eq!(
        version_of(pool, "NetworkDeviceDiscoveryImport", NEW_IMPORT).await?,
        2
    );

    // What Node's runner counted stays; only the devices created change.
    store
        .upsert_discovery_import(import(SCAN_IMPORT, PROJECT, Some(SCAN), "Stopped", 4))
        .await?;
    store
        .upsert_discovery_import(import(DISCOVERED_IMPORT, PROJECT, None, "Completed", 2))
        .await?;
    let progress = |import: &'static str| async move {
        sqlx::query_scalar::<_, Value>(
            r#"SELECT "progress" FROM "NetworkDeviceDiscoveryImport" WHERE "_id" = $1"#,
        )
        .bind(id(import)?)
        .fetch_one(pool)
        .await
        .map_err(Box::<dyn std::error::Error>::from)
    };
    assert_eq!(
        progress(SCAN_IMPORT).await?,
        json!({ "hosts": 9, "devicesCreated": 4 })
    );
    assert_eq!(
        progress(DISCOVERED_IMPORT).await?,
        json!({ "devicesCreated": 2 })
    );

    assert!(not_found(
        store
            .upsert_discovery_import(import(OTHER_IMPORT, PROJECT, None, "Running", 0))
            .await,
        "Discovery import not found."
    ));
    assert!(refers_to_nothing(
        store
            .upsert_discovery_import(import(NEW_IMPORT, PROJECT, Some(MISSING), "Running", 0))
            .await
    ));
    let mut never = import(NEW_IMPORT, PROJECT, None, "Running", 0);
    never.created_at_ms = i64::MAX;
    assert!(matches!(
        store.upsert_discovery_import(never).await,
        Err(DomainError::BadData(m)) if m == "createdAtMs is out of range."
    ));
    for (import_id, project, scan) in [
        ("nope", PROJECT, None),
        (NEW_IMPORT, "nope", None),
        (NEW_IMPORT, PROJECT, Some("nope")),
    ] {
        assert!(not_a_uuid(
            store
                .upsert_discovery_import(import(import_id, project, scan, "Running", 0))
                .await
        ));
    }
    Ok(())
}

/// The serial number each device of `devices` holds.
async fn serials(
    pool: &PgPool,
    devices: &[&str],
) -> Result<Vec<Option<String>>, Box<dyn std::error::Error>> {
    let mut held = Vec::new();
    for device in devices {
        held.push(
            sqlx::query_scalar(r#"SELECT "serialNumber" FROM "NetworkDevice" WHERE "_id" = $1"#)
                .bind(id(device)?)
                .fetch_one(pool)
                .await?,
        );
    }
    Ok(held)
}

async fn appliances_are_the_serial_numbers_devices_hold(pool: &PgPool) -> TestResult {
    node_devices(pool).await?;
    for (device, serial) in [
        (CORE, " q2xx-0001 "),
        (EDGE, "Q2XX-0002"),
        (LOBBY, "   "),
        (RETIRED, "Q2XX-0003"),
        (ELSEWHERE, "Q2XX-0002"),
    ] {
        sqlx::query(r#"UPDATE "NetworkDevice" SET "serialNumber" = $1 WHERE "_id" = $2"#)
            .bind(serial)
            .bind(id(device)?)
            .execute(pool)
            .await?;
    }
    let store = store(pool);

    assert_eq!(
        store.list_linked_appliances(PROJECT).await?,
        vec![
            json!({ "applianceId": "Q2XX-0001", "networkDeviceId": CORE }),
            json!({ "applianceId": "Q2XX-0002", "networkDeviceId": EDGE }),
        ]
    );

    // One appliance is one device: linking it moves it.
    store
        .set_linked_appliance(PROJECT, " q2xx-0002", Some(CORE.to_uppercase()))
        .await?;
    assert_eq!(
        serials(pool, &[CORE, EDGE, ELSEWHERE]).await?,
        vec![
            Some("Q2XX-0002".to_string()),
            None,
            Some("Q2XX-0002".to_string())
        ]
    );
    assert_eq!(
        store.list_linked_appliances(PROJECT).await?,
        vec![json!({ "applianceId": "Q2XX-0002", "networkDeviceId": CORE })]
    );
    assert_eq!(version_of(pool, "NetworkDevice", CORE).await?, 2);
    store
        .set_linked_appliance(PROJECT, "Q2XX-0002", Some(CORE.to_string()))
        .await?;
    assert_eq!(version_of(pool, "NetworkDevice", CORE).await?, 2);
    store
        .set_linked_appliance(PROJECT, &"q".repeat(64), Some(LOBBY.to_string()))
        .await?;
    assert_eq!(serials(pool, &[LOBBY]).await?, vec![Some("Q".repeat(64))]);
    // Only what Meraki prints as a serial number is one, as Node takes it.
    for not_a_serial in [
        "q".repeat(65),
        "Q2XX 0001".to_string(),
        " ".to_string(),
        "Q2XX-ÄÖ".to_string(),
    ] {
        assert!(matches!(
            store
                .set_linked_appliance(PROJECT, &not_a_serial, Some(LOBBY.to_string()))
                .await,
            Err(DomainError::BadData(m)) if m == "deviceSerial is not a serial number"
        ));
    }
    store
        .set_linked_appliance(PROJECT, "q2xx-0002", None)
        .await?;
    assert_eq!(
        serials(pool, &[CORE, ELSEWHERE]).await?,
        vec![None, Some("Q2XX-0002".to_string())]
    );

    for gone in [ELSEWHERE, RETIRED] {
        assert!(not_found(
            store
                .set_linked_appliance(PROJECT, "Q2XX-0009", Some(gone.to_string()))
                .await,
            "Network device not found."
        ));
    }
    assert!(not_a_uuid(
        store
            .set_linked_appliance(PROJECT, "Q2XX-0009", Some("nope".to_string()))
            .await
    ));
    assert!(not_a_uuid(
        store.set_linked_appliance("nope", "Q2XX-0009", None).await
    ));
    Ok(())
}

async fn hosts_log_sessions_and_notices_are_nodes_rows(pool: &PgPool) -> TestResult {
    for (host, project, identifier, at, deleted) in [
        (
            WEB,
            PROJECT,
            "web-1.acme.test",
            "2026-01-01T00:00:00Z",
            false,
        ),
        (DB, PROJECT, "db-1.acme.test", "2026-01-02T00:00:00Z", false),
        (
            MISSING,
            PROJECT,
            "gone.acme.test",
            "2026-01-03T00:00:00Z",
            true,
        ),
        (
            OTHER_HOST,
            OTHER_PROJECT,
            "theirs.test",
            "2026-01-04T00:00:00Z",
            false,
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "Host" ("_id", "projectId", "name", "hostIdentifier", "slug",
               "version", "createdAt", "updatedAt", "deletedAt")
               VALUES ($1, $2, $3, $3, 'host-' || $1::text, 1, $4::timestamptz,
               $4::timestamptz, CASE WHEN $5 THEN now() END)"#,
        )
        .bind(id(host)?)
        .bind(id(project)?)
        .bind(identifier)
        .bind(at)
        .bind(deleted)
        .execute(pool)
        .await?;
    }
    for (session, project, host) in [
        (SESSION, PROJECT, WEB),
        (OTHER_SESSION, OTHER_PROJECT, OTHER_HOST),
    ] {
        sqlx::query(
            r#"INSERT INTO "HostLogSession" ("_id", "projectId", "hostId", "version")
               VALUES ($1, $2, $3, 1)"#,
        )
        .bind(id(session)?)
        .bind(id(project)?)
        .bind(id(host)?)
        .execute(pool)
        .await?;
    }
    for (notice, cloud, project, openstack_project) in [
        (NOTICE, OPENSTACK, PROJECT, "a1b2c3d4"),
        (OTHER_NOTICE, OTHER_OPENSTACK, OTHER_PROJECT, "e5f6"),
    ] {
        sqlx::query(
            r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "version")
               VALUES ($1, $2, 'Nova', 'nova-' || $1::text, 1)"#,
        )
        .bind(id(cloud)?)
        .bind(id(project)?)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "OpenStackProjectNotice" ("_id", "projectId", "openStackCloudId",
               "openStackProjectId", "version") VALUES ($1, $2, $3, $4, 1)"#,
        )
        .bind(id(notice)?)
        .bind(id(project)?)
        .bind(id(cloud)?)
        .bind(openstack_project)
        .execute(pool)
        .await?;
    }
    let store = store(pool);

    let hosts = store.list_hosts(PROJECT).await?;
    let read: Vec<HostRead<'_>> = hosts
        .iter()
        .map(|h| {
            (
                h.id.as_str(),
                h.hostname.as_str(),
                h.cloud_resource_id.as_deref(),
                h.needs_attention,
                h.attention_reason.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        read,
        vec![
            (DB, "db-1.acme.test", None, false, None),
            (WEB, "web-1.acme.test", None, false, None),
        ]
    );
    let web = store.get_host(PROJECT, WEB).await?.ok_or("no host")?;
    assert_eq!(web.project_id, PROJECT);
    for (project, host) in [(PROJECT, OTHER_HOST), (PROJECT, MISSING), (PROJECT, "nope")] {
        assert!(store.get_host(project, host).await?.is_none());
    }

    let session = store
        .get_host_log_session(PROJECT, SESSION)
        .await?
        .ok_or("no session")?;
    assert_eq!(
        (
            session.id.as_str(),
            session.project_id.as_str(),
            session.host_id.as_str()
        ),
        (SESSION, PROJECT, WEB)
    );
    assert!(session.lines.is_empty());
    assert!(store
        .get_host_log_session(PROJECT, OTHER_SESSION)
        .await?
        .is_none());

    let notice = store
        .get_openstack_notice(PROJECT, NOTICE)
        .await?
        .ok_or("no notice")?;
    assert_eq!(
        (
            notice.project_id.as_str(),
            notice.cloud_id.as_str(),
            notice.title.as_str(),
            notice.enabled
        ),
        (PROJECT, OPENSTACK, "a1b2c3d4", false)
    );
    for gone in [OTHER_NOTICE, "os-1"] {
        assert!(store.get_openstack_notice(PROJECT, gone).await?.is_none());
    }

    let turned_on = OpenStackNoticeRecord {
        enabled: true,
        title: "Not written".to_string(),
        ..notice
    };
    for _ in 0..2 {
        store.upsert_openstack_notice(turned_on.clone()).await?;
    }
    let row = sqlx::query(
        r#"SELECT "isEnabled", "version", "openStackProjectId" FROM "OpenStackProjectNotice"
           WHERE "_id" = $1"#,
    )
    .bind(id(NOTICE)?)
    .fetch_one(pool)
    .await?;
    assert!(row.try_get::<bool, _>("isEnabled")?);
    assert_eq!(row.try_get::<i32, _>("version")?, 2);
    assert_eq!(row.try_get::<String, _>("openStackProjectId")?, "a1b2c3d4");
    assert!(not_found(
        store
            .upsert_openstack_notice(OpenStackNoticeRecord {
                id: OTHER_NOTICE.to_string(),
                ..turned_on.clone()
            })
            .await,
        "OpenStack project notice not found."
    ));
    assert!(not_a_uuid(
        store
            .upsert_openstack_notice(OpenStackNoticeRecord {
                id: "os-1".to_string(),
                ..turned_on
            })
            .await
    ));
    Ok(())
}

/// A connection of `project` to `provider`'s cloud, as
/// `CloudConnectionService` keeps one.
async fn node_connection(
    pool: &PgPool,
    connection: &str,
    project: &str,
    provider: &str,
    (hashes, streaming_since): (Option<Value>, Option<DateTime<Utc>>),
    added: Option<Value>,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "secrets",
           "streamKeyHashes", "streamKeyCreatedAt", "addedMetrics", "version")
           VALUES ($1, $2, 'Production', $3, 'sealed', $4, $5, $6, 1)"#,
    )
    .bind(id(connection)?)
    .bind(id(project)?)
    .bind(provider)
    .bind(hashes)
    .bind(streaming_since)
    .bind(added)
    .execute(pool)
    .await?;
    Ok(())
}

fn connection(id: &str, streaming: bool, key: Option<String>) -> CloudConnectionRecord {
    CloudConnectionRecord {
        id: id.to_string(),
        project_id: PROJECT.to_string(),
        provider: "azure".to_string(),
        is_streaming: streaming,
        stream_key_hash: key,
        stream_key_hint: Some("oucs…9f2a".to_string()),
        ..Default::default()
    }
}

/// A connection's stream key hashes, and since when it streams.
async fn stream_of(
    pool: &PgPool,
    connection: &str,
) -> Result<(Option<Value>, Option<DateTime<Utc>>, i32), Box<dyn std::error::Error>> {
    let row = sqlx::query(
        r#"SELECT "streamKeyHashes", "streamKeyCreatedAt", "version" FROM "CloudConnection"
           WHERE "_id" = $1"#,
    )
    .bind(id(connection)?)
    .fetch_one(pool)
    .await?;
    Ok((
        row.try_get("streamKeyHashes")?,
        row.try_get("streamKeyCreatedAt")?,
        row.try_get("version")?,
    ))
}

async fn stream_keys_are_kept_as_node_keeps_them(pool: &PgPool) -> TestResult {
    let since = Utc::now() - Duration::days(3);
    let later = (Utc::now() + Duration::hours(6)).to_rfc3339();
    node_connection(
        pool,
        STREAMING,
        PROJECT,
        "aws",
        (
            Some(json!({
                "current": { "hash": hash('1'), "createdAt": "2026-01-01T00:00:00.000Z" },
                "previous": [{ "hash": hash('0'), "expiresAt": later }],
                "pushServiceAccount": "push@acme.iam.gserviceaccount.com",
            })),
            Some(since),
        ),
        None,
    )
    .await?;
    node_connection(pool, IDLE, PROJECT, "gcp", (None, None), None).await?;
    node_connection(
        pool,
        OTHER_CONNECTION,
        OTHER_PROJECT,
        "aws",
        (None, None),
        None,
    )
    .await?;
    let store = store(pool);

    let streaming = store
        .get_cloud_connection(PROJECT, STREAMING)
        .await?
        .ok_or("no connection")?;
    assert_eq!(
        (
            streaming.project_id.as_str(),
            streaming.provider.as_str(),
            streaming.is_streaming,
            streaming.stream_key_hash.clone(),
            streaming.stream_key_hint.clone()
        ),
        (PROJECT, "aws", true, Some(hash('1')), None)
    );
    let idle = store
        .get_cloud_connection(PROJECT, IDLE)
        .await?
        .ok_or("no connection")?;
    assert_eq!((idle.is_streaming, idle.stream_key_hash), (false, None));
    assert!(store
        .get_cloud_connection(PROJECT, OTHER_CONNECTION)
        .await?
        .is_none());
    assert!(store.get_cloud_connection(PROJECT, "nope").await?.is_none());

    // Streaming started with no key streams from now; stopped, it is over.
    store
        .upsert_cloud_connection(connection(IDLE, true, None))
        .await?;
    let (no_hashes, since_idle, _) = stream_of(pool, IDLE).await?;
    assert!(no_hashes.is_none() && since_idle.is_some());
    store
        .upsert_cloud_connection(connection(IDLE, false, None))
        .await?;
    assert_eq!(stream_of(pool, IDLE).await?.1, None);
    // A key streams from when it is made, as Node's `createStreamKey`
    // writes it.
    store
        .upsert_cloud_connection(connection(IDLE, false, Some(hash('2'))))
        .await?;
    let (hashes, since_idle, version) = stream_of(pool, IDLE).await?;
    let hashes = hashes.ok_or("no hashes")?;
    assert_eq!(hashes["current"]["hash"], json!(hash('2')));
    assert!(hashes["current"]["createdAt"].is_string());
    assert!(hashes.get("previous").is_none() && hashes.get("pushServiceAccount").is_none());
    let since_idle = since_idle.ok_or("not streaming")?;
    assert!((Utc::now() - since_idle).num_minutes().abs() < 5);
    assert!(
        store
            .get_cloud_connection(PROJECT, IDLE)
            .await?
            .ok_or("no connection")?
            .is_streaming
    );
    // The same key again changes nothing.
    store
        .upsert_cloud_connection(connection(IDLE, true, Some(hash('2'))))
        .await?;
    assert_eq!(
        stream_of(pool, IDLE).await?,
        (Some(hashes), Some(since_idle), version)
    );

    // A new key: the one it replaces works for a day more.
    store
        .upsert_cloud_connection(connection(STREAMING, true, Some(hash('3'))))
        .await?;
    let (hashes, still_since, _) = stream_of(pool, STREAMING).await?;
    let hashes = hashes.ok_or("no hashes")?;
    assert_eq!(hashes["current"]["hash"], json!(hash('3')));
    let previous = hashes["previous"].as_array().ok_or("no previous keys")?;
    assert_eq!(
        previous
            .iter()
            .map(|p| p["hash"].clone())
            .collect::<Vec<_>>(),
        vec![json!(hash('1')), json!(hash('0'))]
    );
    let until = DateTime::parse_from_rfc3339(previous[0]["expiresAt"].as_str().ok_or("no end")?)?;
    let in_a_day = Utc::now() + Duration::hours(24);
    assert!((until.with_timezone(&Utc) - in_a_day).num_minutes().abs() < 5);
    assert_eq!(
        hashes["pushServiceAccount"],
        json!("push@acme.iam.gserviceaccount.com")
    );
    let still_since = still_since.ok_or("not streaming")?;
    assert!(still_since > since && (Utc::now() - still_since).num_minutes().abs() < 5);

    // Stopping its streams stops its keys working.
    store
        .upsert_cloud_connection(connection(STREAMING, false, Some(hash('3'))))
        .await?;
    let (hashes, stopped_since, version) = stream_of(pool, STREAMING).await?;
    assert_eq!((hashes, stopped_since), (None, None));
    store
        .upsert_cloud_connection(connection(STREAMING, false, None))
        .await?;
    assert_eq!(stream_of(pool, STREAMING).await?.2, version);

    assert!(not_found(
        store
            .upsert_cloud_connection(connection(OTHER_CONNECTION, true, None))
            .await,
        "Cloud connection not found."
    ));
    assert!(not_a_uuid(
        store
            .upsert_cloud_connection(connection("nope", true, None))
            .await
    ));
    Ok(())
}

/// A resource of `project` read by `connection`.
async fn node_resource(
    pool: &PgPool,
    resource: &str,
    project: &str,
    connection: Option<&str>,
    kind: Option<&str>,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "projectId", "name", "slug",
           "resourceIdentifier", "cloudConnectionId", "cloudResourceType", "version")
           VALUES ($1, $2, 'checkout-vm', 'checkout-vm-' || $1::text, 'i-' || $1::text, $3,
           $4, 1)"#,
    )
    .bind(id(resource)?)
    .bind(id(project)?)
    .bind(connection.map(id).transpose()?)
    .bind(kind)
    .execute(pool)
    .await?;
    Ok(())
}

async fn added_metrics(
    pool: &PgPool,
    connection: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let added: Option<Value> =
        sqlx::query_scalar(r#"SELECT "addedMetrics" FROM "CloudConnection" WHERE "_id" = $1"#)
            .bind(id(connection)?)
            .fetch_one(pool)
            .await?;
    added.ok_or_else(|| "no metrics added".into())
}

async fn metrics_added_to_a_resource_are_its_connections(pool: &PgPool) -> TestResult {
    const INSTANCE: &str = "AWS::EC2::Instance";
    let cpu = json!({
        "key": format!("resource|aws::ec2::instance|{VM}|aws/ec2|cpuutilization"),
        "provider": "aws", "scope": "resource", "resourceType": INSTANCE,
        "cloudResourceId": VM, "namespace": "AWS/EC2", "name": "CPUUtilization",
        "aggregation": "Average", "unit": "Percent", "addedAt": "2026-01-01T00:00:00.000Z",
    });
    let cpu_again = json!({
        "scope": "resource", "cloudResourceId": VM.to_uppercase(), "name": "CPUUtilization",
    });
    let network_in = json!({
        "scope": "type", "resourceType": INSTANCE, "name": "NetworkIn", "aggregation": "Sum",
    });
    let other_vms = json!({
        "scope": "resource", "cloudResourceId": OTHER_VM, "name": "DiskReadOps",
    });
    let blank = json!({ "scope": "resource", "cloudResourceId": VM, "name": " " });
    node_connection(
        pool,
        STREAMING,
        PROJECT,
        "aws",
        (None, None),
        Some(json!({
            "metrics": [cpu, cpu_again, network_in, other_vms, blank],
        })),
    )
    .await?;
    node_connection(
        pool,
        BARE,
        PROJECT,
        "aws",
        (None, None),
        Some(json!([{
            "scope": "resource", "cloudResourceId": BARE_VM, "name": "StatusCheckFailed",
        }])),
    )
    .await?;
    node_connection(pool, UNTOUCHED, PROJECT, "azure", (None, None), None).await?;
    node_connection(
        pool,
        OTHER_CONNECTION,
        OTHER_PROJECT,
        "aws",
        (None, None),
        None,
    )
    .await?;
    node_resource(pool, VM, PROJECT, Some(STREAMING), Some(INSTANCE)).await?;
    node_resource(pool, OTHER_VM, PROJECT, Some(STREAMING), Some(INSTANCE)).await?;
    node_resource(pool, LONE_VM, PROJECT, None, None).await?;
    node_resource(pool, BARE_VM, PROJECT, Some(BARE), None).await?;
    node_resource(pool, FRESH_VM, PROJECT, Some(UNTOUCHED), None).await?;
    node_resource(
        pool,
        ELSEWHERE_VM,
        OTHER_PROJECT,
        Some(OTHER_CONNECTION),
        None,
    )
    .await?;
    let store = store(pool);

    assert_eq!(
        store.get_cloud_resource_metrics(PROJECT, VM).await?,
        vec!["CPUUtilization"]
    );
    assert_eq!(
        store.get_cloud_resource_metrics(PROJECT, BARE_VM).await?,
        vec!["StatusCheckFailed"]
    );
    for nothing in [LONE_VM, FRESH_VM, ELSEWHERE_VM, "i-0123"] {
        assert!(store
            .get_cloud_resource_metrics(PROJECT, nothing)
            .await?
            .is_empty());
    }

    // What the connection added to others stays; an addition named again
    // is kept as it was.
    store
        .set_cloud_resource_metrics(
            PROJECT,
            VM,
            vec![
                "CPUUtilization".to_string(),
                "MemoryUtilization".to_string(),
                "MemoryUtilization".to_string(),
            ],
        )
        .await?;
    let metrics = added_metrics(pool, STREAMING).await?["metrics"].clone();
    let metrics = metrics.as_array().ok_or("no metrics")?;
    assert_eq!(metrics.len(), 5);
    assert_eq!(&metrics[..4], &[network_in, other_vms, blank, cpu][..]);
    let memory = &metrics[4];
    assert_eq!(
        memory["key"],
        json!(format!(
            "resource|aws::ec2::instance|{VM}||memoryutilization"
        ))
    );
    assert_eq!(
        (
            &memory["provider"],
            &memory["scope"],
            &memory["resourceType"],
            &memory["cloudResourceId"],
            &memory["name"],
            &memory["unit"]
        ),
        (
            &json!("aws"),
            &json!("resource"),
            &json!(INSTANCE),
            &json!(VM),
            &json!("MemoryUtilization"),
            &json!("")
        )
    );
    assert!(memory["addedAt"].is_string() && memory.get("aggregation").is_none());
    assert_eq!(
        store.get_cloud_resource_metrics(PROJECT, VM).await?,
        vec!["CPUUtilization", "MemoryUtilization"]
    );
    store
        .set_cloud_resource_metrics(PROJECT, VM, Vec::new())
        .await?;
    assert_eq!(
        added_metrics(pool, STREAMING).await?["metrics"]
            .as_array()
            .map(Vec::len),
        Some(3)
    );
    store
        .set_cloud_resource_metrics(PROJECT, FRESH_VM, vec!["Percentage CPU".to_string()])
        .await?;
    assert_eq!(
        added_metrics(pool, UNTOUCHED).await?["metrics"][0]["key"],
        json!(format!("resource||{FRESH_VM}||percentage cpu"))
    );
    assert_eq!(
        store.get_cloud_resource_metrics(PROJECT, FRESH_VM).await?,
        vec!["Percentage CPU"]
    );

    for nowhere in [LONE_VM, ELSEWHERE_VM] {
        assert!(not_found(
            store
                .set_cloud_resource_metrics(PROJECT, nowhere, vec!["x".to_string()])
                .await,
            "Cloud resource not found."
        ));
    }
    assert!(not_a_uuid(
        store
            .set_cloud_resource_metrics(PROJECT, "i-0123", Vec::new())
            .await
    ));
    assert!(not_a_uuid(
        store
            .set_cloud_resource_metrics("nope", VM, Vec::new())
            .await
    ));
    Ok(())
}

fn agent(kind: &str, resource: &str, connected: bool, key: Option<&str>) -> ResourceAiAgentRecord {
    ResourceAiAgentRecord {
        project_id: PROJECT.to_string(),
        resource_type: kind.to_string(),
        resource_id: resource.to_string(),
        connected,
        agent_key_hash: key.map(str::to_string),
        agent_key_hint: Some("9f2a".to_string()),
        reset_count: 3,
    }
}

async fn ai_agents_are_nodes_rows(pool: &PgPool) -> TestResult {
    for (resource, kind, status, deleted) in [
        (HOST_RESOURCE, "Host", "connected", false),
        (DOCKER_RESOURCE, "DockerHost", "connected", true),
    ] {
        sqlx::query(
            r#"INSERT INTO "ResourceAiAgent" ("_id", "projectId", "resourceType", "resourceId",
               "keyHash", "connectionStatus", "version", "deletedAt")
               VALUES (gen_random_uuid(), $1, $2, $3, 'h1', $4, 1,
               CASE WHEN $5 THEN now() END)"#,
        )
        .bind(id(PROJECT)?)
        .bind(kind)
        .bind(id(resource)?)
        .bind(status)
        .bind(deleted)
        .execute(pool)
        .await?;
    }
    for cluster in [CLUSTER, NEW_CLUSTER] {
        sqlx::query(
            r#"INSERT INTO "KubernetesCluster" ("_id", "projectId", "name", "slug",
               "clusterIdentifier", "version") VALUES ($1, $2, 'prod', 'prod-' || $1::text,
               'prod-' || $1::text, 1)"#,
        )
        .bind(id(cluster)?)
        .bind(id(PROJECT)?)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "KubernetesAiAgent" ("_id", "projectId", "kubernetesClusterId",
           "keyHash", "version") VALUES (gen_random_uuid(), $1, $2, 'k1', 1)"#,
    )
    .bind(id(PROJECT)?)
    .bind(id(CLUSTER)?)
    .execute(pool)
    .await?;
    let store = store(pool);

    for asked in ["host", "Host", " HOST "] {
        let host = store
            .get_resource_ai_agent(PROJECT, asked, HOST_RESOURCE)
            .await?
            .ok_or("no agent")?;
        assert_eq!(
            (
                host.project_id.as_str(),
                host.resource_type.as_str(),
                host.resource_id.as_str(),
                host.connected,
                host.agent_key_hash.as_deref(),
                host.agent_key_hint.as_deref(),
                host.reset_count
            ),
            (PROJECT, asked, HOST_RESOURCE, true, Some("h1"), None, 0)
        );
    }
    let cluster = store
        .get_resource_ai_agent(PROJECT, "kubernetes-cluster", CLUSTER)
        .await?
        .ok_or("no agent")?;
    assert_eq!(
        (cluster.connected, cluster.agent_key_hash.as_deref()),
        (false, Some("k1"))
    );
    for (project, kind, resource) in [
        (PROJECT, "docker", DOCKER_RESOURCE),
        (PROJECT, "mainframe", HOST_RESOURCE),
        (OTHER_PROJECT, "host", HOST_RESOURCE),
        (PROJECT, "kubernetes-cluster", NEW_CLUSTER),
        (PROJECT, "host", "nope"),
    ] {
        assert!(store
            .get_resource_ai_agent(project, kind, resource)
            .await?
            .is_none());
    }

    // A new agent is a row of the type Node names it by.
    store
        .upsert_resource_ai_agent(agent("docker", DOCKER_RESOURCE, false, Some("d1")))
        .await?;
    let row = sqlx::query(
        r#"SELECT "resourceType", "keyHash", "connectionStatus", "version",
           "createdByActorType" FROM "ResourceAiAgent"
           WHERE "resourceId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(id(DOCKER_RESOURCE)?)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("resourceType")?, "DockerHost");
    assert_eq!(
        row.try_get::<Option<String>, _>("keyHash")?.as_deref(),
        Some("d1")
    );
    assert_eq!(
        row.try_get::<String, _>("connectionStatus")?,
        "disconnected"
    );
    assert_eq!(row.try_get::<i32, _>("version")?, 1);
    assert_eq!(
        row.try_get::<Option<String>, _>("createdByActorType")?
            .as_deref(),
        Some("System")
    );

    // An agent there already is changed in place, once.
    for _ in 0..2 {
        store
            .upsert_resource_ai_agent(agent("Host", HOST_RESOURCE, true, Some("h2")))
            .await?;
    }
    let host_row = sqlx::query(
        r#"SELECT "keyHash", "version" FROM "ResourceAiAgent" WHERE "resourceId" = $1"#,
    )
    .bind(id(HOST_RESOURCE)?)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        host_row.try_get::<Option<String>, _>("keyHash")?.as_deref(),
        Some("h2")
    );
    assert_eq!(host_row.try_get::<i32, _>("version")?, 2);

    store
        .upsert_resource_ai_agent(agent("kubernetes-cluster", CLUSTER, true, None))
        .await?;
    store
        .upsert_resource_ai_agent(agent("kubernetes-cluster", NEW_CLUSTER, false, Some("k2")))
        .await?;
    let clusters = sqlx::query(
        r#"SELECT "kubernetesClusterId", "keyHash", "connectionStatus", "version"
           FROM "KubernetesAiAgent" ORDER BY "kubernetesClusterId""#,
    )
    .fetch_all(pool)
    .await?;
    let read: Vec<(Uuid, Option<String>, String, i32)> = clusters
        .iter()
        .map(|r| {
            Ok((
                r.try_get("kubernetesClusterId")?,
                r.try_get("keyHash")?,
                r.try_get("connectionStatus")?,
                r.try_get("version")?,
            ))
        })
        .collect::<Result<_, sqlx::Error>>()?;
    assert_eq!(
        read,
        vec![
            (id(CLUSTER)?, None, "connected".to_string(), 2),
            (
                id(NEW_CLUSTER)?,
                Some("k2".to_string()),
                "disconnected".to_string(),
                1
            ),
        ]
    );

    assert!(matches!(
        store.upsert_resource_ai_agent(agent("mainframe", HOST_RESOURCE, true, None)).await,
        Err(DomainError::BadData(m)) if m == "resourceType is required and must be one of \
            DockerHost, PodmanHost, DockerSwarmCluster, ProxmoxCluster, VMwareVCenter, \
            CephCluster, DatabaseServer, Host, AwsAccount, AzureSubscription, \
            GoogleCloudProject, OpenStackCloud, XcpNgPool."
    ));
    assert!(refers_to_nothing(
        store
            .upsert_resource_ai_agent(agent("kubernetes-cluster", MISSING, true, None))
            .await
    ));
    assert!(not_a_uuid(
        store
            .upsert_resource_ai_agent(agent("host", "nope", true, None))
            .await
    ));
    Ok(())
}

/// The monitor and the statuses a status change names, as Node's services
/// make them.
async fn node_monitor(pool: &PgPool) -> TestResult {
    for (status, name, up) in [(UP, "Operational", true), (DOWN, "Offline", false)] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color",
               "isOperationalState", "isOfflineState", "priority", "version")
               VALUES ($1, $2, $3, lower($3), '#2ecc71', $4, NOT $4, 1, 1)"#,
        )
        .bind(id(status)?)
        .bind(id(PROJECT)?)
        .bind(name)
        .bind(up)
        .execute(pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
           "currentMonitorStatusId", "version", "createdByActorType")
           VALUES ($1, $2, 'Checkout API', 'checkout-api', 'API', $3, 1, 'User')"#,
    )
    .bind(id(MONITOR)?)
    .bind(id(PROJECT)?)
    .bind(id(UP)?)
    .execute(pool)
    .await?;
    Ok(())
}

async fn a_core_domain_state_over_postgres_records_a_monitors_status(pool: &PgPool) -> TestResult {
    node_monitor(pool).await?;
    let state = Arc::new(CoreDomainState::with_in_memory_providers(
        CoreDomainConfig::default(),
        Arc::new(InMemoryAuthResolver::new("pg-rows-secret")),
        Arc::new(store(pool)),
    ));
    let _router = build_router(Arc::clone(&state));

    let event = MonitorStatusTimelineEngine::record_status_change(
        &state,
        RecordMonitorStatusInput {
            project_id: PROJECT.to_string(),
            monitor_id: MONITOR.to_string(),
            monitor_status_id: DOWN.to_string(),
            is_operational: false,
            starts_at_ms: JANUARY_FIFTH_MS,
            root_cause: Some("Connection refused".to_string()),
            ..RecordMonitorStatusInput::default()
        },
    )
    .await?;
    let row = sqlx::query(
        r#"SELECT "monitorId", "monitorStatusId", "startsAt", "rootCause"
           FROM "MonitorStatusTimeline" WHERE "_id" = $1"#,
    )
    .bind(id(&event.id)?)
    .fetch_one(pool)
    .await?;
    assert_eq!(row.try_get::<Uuid, _>("monitorId")?, id(MONITOR)?);
    assert_eq!(row.try_get::<Uuid, _>("monitorStatusId")?, id(DOWN)?);
    assert_eq!(
        row.try_get::<DateTime<Utc>, _>("startsAt")?
            .timestamp_millis(),
        JANUARY_FIFTH_MS
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("rootCause")?.as_deref(),
        Some("Connection refused")
    );
    let current: Option<Uuid> =
        sqlx::query_scalar(r#"SELECT "currentMonitorStatusId" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(id(MONITOR)?)
            .fetch_one(pool)
            .await?;
    assert_eq!(current, Some(id(DOWN)?));
    Ok(())
}

async fn a_database_that_cannot_be_reached_is_said_so(pool: &PgPool) -> TestResult {
    let store = store(pool);
    pool.close().await;
    let unavailable = |result: Result<(), DomainError>| matches!(result, Err(DomainError::ServiceUnavailable(m)) if m == STORE_UNAVAILABLE_MESSAGE);
    assert!(unavailable(
        store.list_network_devices(PROJECT).await.map(|_| ())
    ));
    assert!(unavailable(
        store.get_network_device(PROJECT, CORE).await.map(|_| ())
    ));
    assert!(unavailable(
        store
            .upsert_network_device(device(CORE, PROJECT, "Core", "Up", &[]))
            .await
    ));
    assert!(unavailable(
        store.list_network_sites(PROJECT).await.map(|_| ())
    ));
    assert!(unavailable(
        store.delete_network_site(PROJECT, HQ).await.map(|_| ())
    ));
    assert!(unavailable(
        store.list_discovered_devices(PROJECT).await.map(|_| ())
    ));
    assert!(unavailable(
        store
            .upsert_discovered_device(discovered(CAMERA, "", "", true))
            .await
    ));
    assert!(unavailable(
        store.get_discovery_import(SCAN_IMPORT).await.map(|_| ())
    ));
    assert!(unavailable(
        store.list_discovery_imports(PROJECT).await.map(|_| ())
    ));
    assert!(unavailable(
        store
            .upsert_discovery_import(import(NEW_IMPORT, PROJECT, None, "Running", 0))
            .await
    ));
    assert!(unavailable(
        store.list_linked_appliances(PROJECT).await.map(|_| ())
    ));
    assert!(unavailable(
        store
            .set_linked_appliance(PROJECT, "Q2XX-0001", Some(CORE.to_string()))
            .await
    ));
    assert!(unavailable(store.list_hosts(PROJECT).await.map(|_| ())));
    assert!(unavailable(store.get_host(PROJECT, WEB).await.map(|_| ())));
    assert!(unavailable(
        store
            .get_host_log_session(PROJECT, SESSION)
            .await
            .map(|_| ())
    ));
    assert!(unavailable(
        store
            .get_openstack_notice(PROJECT, NOTICE)
            .await
            .map(|_| ())
    ));
    assert!(unavailable(
        store
            .upsert_openstack_notice(OpenStackNoticeRecord {
                id: NOTICE.to_string(),
                project_id: PROJECT.to_string(),
                cloud_id: OPENSTACK.to_string(),
                title: "a1b2c3d4".to_string(),
                enabled: true,
            })
            .await
    ));
    assert!(unavailable(
        store.get_cloud_connection(PROJECT, IDLE).await.map(|_| ())
    ));
    assert!(unavailable(
        store
            .upsert_cloud_connection(connection(IDLE, true, None))
            .await
    ));
    assert!(unavailable(
        store
            .get_cloud_resource_metrics(PROJECT, VM)
            .await
            .map(|_| ())
    ));
    assert!(unavailable(
        store
            .set_cloud_resource_metrics(PROJECT, VM, Vec::new())
            .await
    ));
    assert!(unavailable(
        store
            .get_resource_ai_agent(PROJECT, "host", HOST_RESOURCE)
            .await
            .map(|_| ())
    ));
    assert!(unavailable(
        store
            .upsert_resource_ai_agent(agent("host", HOST_RESOURCE, true, None))
            .await
    ));
    Ok(())
}
