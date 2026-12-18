//! What the Discovered Devices list knows of a monitored device, copied onto it
//! (`NetworkDeviceDiscovery:SyncDiscoveredDeviceInventory`), as Node's
//! `DiscoveredDeviceInventorySync` pins it: matched by MAC, or by address in the same site while
//! the sighting is current; written as discovered details, never over the device's own columns;
//! kept while the list says the same, dropped when it stops saying it. Who made each device is
//! worked out again from them (`refreshManufacturer`), as the Devices list reads it.

use crate::support::{deps, keyless, run_job, TestResult};
use ou_domain_core::infra_jobs::discovered_inventory::SYNC_DISCOVERED_DEVICE_INVENTORY;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

async fn insert_device(
    conn: &mut PgConnection,
    project: Uuid,
    hostname: &str,
    mac: Option<&str>,
    vendor: Option<&str>,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "NetworkDevice" ("projectId", "name", "slug", "hostname", "macAddress", "vendor", "version")
           VALUES ($1, $2, $2 || '-' || gen_random_uuid(), $2, $3, $4, 1) RETURNING "_id""#,
    )
    .bind(project)
    .bind(hostname)
    .bind(mac)
    .bind(vendor)
    .fetch_one(conn)
    .await
}

async fn insert_endpoint(
    conn: &mut PgConnection,
    project: Uuid,
    mac: &str,
    ip: Option<&str>,
    vendor: Option<&str>,
    hostname: Option<&str>,
    seen_minutes_ago: i32,
) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "NetworkEndpoint" ("projectId", "macAddress", "ipAddress", "vendor", "hostname",
             "lastSeenAt", "attachedNetworkDeviceId", "version")
           VALUES ($1, $2, $3, $4, $5, now() - make_interval(mins => $6::int), gen_random_uuid(), 1)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(mac)
    .bind(ip)
    .bind(vendor)
    .bind(hostname)
    .bind(seen_minutes_ago)
    .fetch_one(conn)
    .await
}

async fn details(
    pool: &PgPool,
    device: Uuid,
) -> Result<(Option<Value>, Option<String>), sqlx::Error> {
    sqlx::query_as(r#"SELECT "discoveredDetails", "vendor" FROM "NetworkDevice" WHERE "_id" = $1"#)
        .bind(device)
        .fetch_one(pool)
        .await
}

async fn manufacturer(pool: &PgPool, device: Uuid) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "manufacturer" FROM "NetworkDevice" WHERE "_id" = $1"#)
        .bind(device)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn the_lists_maker_and_name_are_copied_onto_the_device_it_matches() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut conn = keyless(&db).await?;
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("name", "slug", "version") VALUES ('Retail', 'retail-' || gen_random_uuid(), 1)
           RETURNING "_id""#,
    )
    .fetch_one(&mut conn)
    .await?;
    // A register matched by MAC (written with dashes on the device, colons on the list), and a
    // camera matched by address while its sighting is current.
    let register = insert_device(
        &mut conn,
        project,
        "10.0.0.5",
        Some("AA-BB-CC-00-00-01"),
        Some("Typed by hand"),
    )
    .await?;
    let camera = insert_device(&mut conn, project, "10.0.0.6", None, None).await?;
    let stale_camera = insert_device(&mut conn, project, "10.0.0.7", None, None).await?;
    let register_row = insert_endpoint(
        &mut conn,
        project,
        "aa:bb:cc:00:00:01",
        Some("10.0.0.5"),
        Some("Verifone"),
        Some("Front register"),
        5,
    )
    .await?;
    let camera_row = insert_endpoint(
        &mut conn,
        project,
        "aa:bb:cc:00:00:02",
        Some("10.0.0.6"),
        Some("Axis"),
        None,
        10,
    )
    .await?;
    // Seen two hours ago by a walk: no longer current, so not matched by address.
    insert_endpoint(
        &mut conn,
        project,
        "aa:bb:cc:00:00:03",
        Some("10.0.0.7"),
        Some("Hikvision"),
        None,
        120,
    )
    .await?;
    let deps = deps(&pool);
    run_job(&deps, SYNC_DISCOVERED_DEVICE_INVENTORY).await??;

    let (register_details, register_vendor) = details(&pool, register).await?;
    let register_details = register_details.ok_or("the register's details are written")?;
    assert_eq!(
        register_vendor.as_deref(),
        Some("Typed by hand"),
        "the device's own column stays"
    );
    assert_eq!(register_details["vendor"]["value"], "Verifone");
    assert_eq!(register_details["vendor"]["method"], "discoveredDeviceList");
    assert_eq!(
        register_details["vendor"]["readBy"],
        json!({"type": "discoveredDevice", "id": register_row.to_string(), "name": "Front register"})
    );
    assert_eq!(register_details["clientName"]["value"], "Front register");
    let (camera_details, _) = details(&pool, camera).await?;
    let camera_details = camera_details.ok_or("the camera's details are written")?;
    assert_eq!(camera_details["vendor"]["value"], "Axis");
    assert_eq!(
        camera_details["vendor"]["readBy"]["id"],
        camera_row.to_string()
    );
    assert!(camera_details.get("clientName").is_none());
    assert_eq!(details(&pool, stale_camera).await?.0, None);
    // Who made each is worked out again: the maker a device was given stays its maker, and the
    // list's is the maker of one that was given none.
    assert_eq!(
        manufacturer(&pool, register).await?.as_deref(),
        Some("Typed by hand")
    );
    assert_eq!(manufacturer(&pool, camera).await?.as_deref(), Some("Axis"));
    assert_eq!(manufacturer(&pool, stale_camera).await?, None);

    // A second run while the list says the same writes nothing.
    let read_at = register_details["vendor"]["readAt"].clone();
    run_job(&deps, SYNC_DISCOVERED_DEVICE_INVENTORY).await??;
    let (again, _) = details(&pool, register).await?;
    assert_eq!(again.ok_or("still there")?["vendor"]["readAt"], read_at);

    // The list stops naming the camera's maker: the entry goes; others' entries stay.
    sqlx::query(r#"UPDATE "NetworkDevice" SET "discoveredDetails" = "discoveredDetails" || '{"sysName": {"value": "cam"}}'::jsonb WHERE "_id" = $1"#)
        .bind(camera)
        .execute(&pool)
        .await?;
    sqlx::query(r#"UPDATE "NetworkEndpoint" SET "vendor" = NULL WHERE "_id" = $1"#)
        .bind(camera_row)
        .execute(&pool)
        .await?;
    run_job(&deps, SYNC_DISCOVERED_DEVICE_INVENTORY).await??;
    let (camera_details, _) = details(&pool, camera).await?;
    let camera_details = camera_details.ok_or("still written")?;
    assert!(camera_details.get("vendor").is_none());
    assert_eq!(camera_details["sysName"]["value"], "cam");
    assert_eq!(
        manufacturer(&pool, camera).await?,
        None,
        "nothing names the camera's maker any more"
    );
    Ok(())
}
