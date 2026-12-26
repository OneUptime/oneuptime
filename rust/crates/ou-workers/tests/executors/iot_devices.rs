//! `IoT:CleanupStaleResources` and the devices that earlier releases gave two rows: one for the
//! readings that name their kind, and one for the messages that do not, as a Last Will.

use crate::fixtures::{deps, run_job, TestResult};
use ou_workers::execution::JobDeadline;
use sqlx::PgPool;
use uuid::Uuid;

/// A device: its id, kind, name, firmware, whether it is up, its battery, and how many minutes ago
/// it was seen.
type Device = (
    String,
    String,
    Option<String>,
    Option<String>,
    Option<bool>,
    Option<f64>,
    i32,
);

/// A fleet that was last heard `days` ago and says that it has one device, which is online.
async fn fleet(pool: &PgPool, project: Uuid, name: &str, days: i32) -> Result<Uuid, sqlx::Error> {
    sqlx::query_scalar(
        r#"INSERT INTO "IoTFleet" (version, "projectId", name, slug, "otelCollectorStatus",
               "lastSeenAt", "deviceCount", "onlineDeviceCount")
           VALUES (1, $1, $2, lower($2),
               CASE WHEN $3 = 0 THEN 'connected' ELSE 'disconnected' END,
               now() - make_interval(days => $3), 1, 1)
           RETURNING _id"#,
    )
    .bind(project)
    .bind(name)
    .bind(days)
    .fetch_one(pool)
    .await
}

/// The devices of a fleet, and how many of how many are online as its own row says.
async fn inventory(pool: &PgPool, fleet: Uuid) -> Result<(Vec<Device>, String), sqlx::Error> {
    let devices = sqlx::query_as(
        r#"SELECT "externalId", kind, name, "firmwareVersion", "isUp",
                  "latestBatteryPercent"::float8,
                  round(extract(epoch FROM now() - "lastSeenAt") / 60)::int
           FROM "IoTDevice" WHERE "iotFleetId" = $1 ORDER BY "externalId""#,
    )
    .bind(fleet)
    .fetch_all(pool)
    .await?;
    let online = sqlx::query_scalar(
        r#"SELECT "onlineDeviceCount" || '/' || "deviceCount" FROM "IoTFleet" WHERE _id = $1"#,
    )
    .bind(fleet)
    .fetch_one(pool)
    .await?;
    Ok((devices, online))
}

#[tokio::test]
async fn a_device_with_two_rows_is_one_with_all_that_is_known_of_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" (version, name, slug) VALUES (1, 'Plant', 'plant') RETURNING _id"#,
    )
    .fetch_one(&pool)
    .await?;
    let reporting = fleet(&pool, project, "Reporting", 0).await?;
    let silent = fleet(&pool, project, "Silent", 3).await?;
    // Its Last Will came after its readings. The gateway said it was online after its own.
    sqlx::query(
        r#"INSERT INTO "IoTDevice" (version, "projectId", "iotFleetId", "externalId", kind, name,
               "firmwareVersion", "isUp", "latestBatteryPercent", "lastSeenAt", "metricsUpdatedAt")
           SELECT 0, $1, d.fleet, d.id, d.kind, d.name, d.firmware, d.up, d.battery,
                  now() - make_interval(mins => d.minutes),
                  now() - make_interval(mins => d.minutes)
           FROM (VALUES
               ($2, 'sensor-1', 'Sensor', 'Dock 4', '2.1', TRUE, 87, 9),
               ($2, 'sensor-1', 'Device', NULL, NULL, FALSE, NULL, 2),
               ($2, 'sensor-2', 'Sensor', 'Dock 5', '2.1', TRUE, 60, 1),
               ($3, 'gateway', 'Device', NULL, NULL, TRUE, NULL, 4320),
               ($3, 'gateway', 'Gateway', 'Hall 1', '1.0', FALSE, 12, 4330)
           ) AS d(fleet, id, kind, name, firmware, up, battery, minutes)"#,
    )
    .bind(project)
    .bind(reporting)
    .bind(silent)
    .execute(&pool)
    .await?;

    let (deps, _cache) = deps(&pool, Vec::new());
    run_job(&deps, "IoT:CleanupStaleResources", JobDeadline::none()).await?;

    let device = |id: &str, kind: &str, name: &str, firmware: &str, is_up, battery, minutes| {
        let name = Some(name.to_string());
        let firmware = Some(firmware.to_string());
        let (id, kind) = (id.to_string(), kind.to_string());
        (
            id,
            kind,
            name,
            firmware,
            Some(is_up),
            Some(battery),
            minutes,
        )
    };
    assert_eq!(
        inventory(&pool, reporting).await?,
        (
            vec![
                device("sensor-1", "Sensor", "Dock 4", "2.1", false, 87.0, 2),
                device("sensor-2", "Sensor", "Dock 5", "2.1", true, 60.0, 1),
            ],
            "1/2".to_string(),
        )
    );
    // One that nothing is heard of any more, too.
    assert_eq!(
        inventory(&pool, silent).await?,
        (
            vec![device(
                "gateway", "Gateway", "Hall 1", "1.0", true, 12.0, 4320
            )],
            "1/1".to_string(),
        )
    );
    Ok(())
}
