//! `DeviceManagementConnection:Read` against a fake Esper API: the fleet is stored as Esper
//! lists it, with each device's group, the apps on the Android ones, when each last checked in
//! and its host in Inventory; a device Esper no longer lists is marked removed; and what the
//! read did is written on the connection, as Node's `DeviceManagementReadRunner` does. A key
//! Esper refuses is said on the connection, and the stored fleet is left as it was.
//!
//! The server's own transport never dials a loopback address, so the fake answers in its place
//! (`Transport`, as the reader's own tests swap it).

use crate::support::{keyless, run_job, AnyError, TestResult};
use async_trait::async_trait;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_config::EnvSource;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_pg::testing::Outage;
use ou_domain_core::device_management::runner::{FleetOutcome, FleetReader};
use ou_domain_core::device_management::transport::{Answer, Request, Transport, Unsent};
use ou_domain_core::infra_jobs::connection_reads::MDM_READ_DUE_JOB;
use ou_testkit::TestPgDatabase;
use ou_workers::execution::{DeadlineReason, JobDeadline};
use parking_lot::Mutex;
use reqwest::Url;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration as StdDuration;
use uuid::Uuid;

const API_KEY: &str = "esperKey0123456789abcdef";
const ENTERPRISE: &str = "6f1c2b3a-4d5e-4f60-8a7b-9c0d1e2f3a4b";
const GROUP: &str = "2a3b4c5d-6e7f-4a8b-9c0d-1e2f3a4b5c6d";
const ANDROID: &str = "a1b2c3d4-e5f6-4a7b-8c9d-0e1f2a3b4c5d";
const APPLE: &str = "b2c3d4e5-f6a7-4b8c-9d0e-1f2a3b4c5d6e";
const SERIAL: &str = "R58N12345";

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Secs, true)
}

/// The fake Esper tenant `acme`: what it lists, and the requests it was sent.
#[derive(Debug)]
struct Esper {
    requests: Mutex<Vec<String>>,
    heartbeat_at: DateTime<Utc>,
    synced_at: DateTime<Utc>,
    refuses: bool,
    /// The server stops, and ends this job, while this path is asked.
    stops_at: Mutex<Option<(&'static str, JobDeadline)>>,
}

impl Esper {
    fn new(now: DateTime<Utc>, refuses: bool) -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
            heartbeat_at: now - Duration::minutes(3),
            synced_at: now - Duration::minutes(10),
            refuses,
            stops_at: Mutex::new(None),
        }
    }

    fn devices(&self) -> Value {
        json!([
            {
                "id": ANDROID, "name": "scanner-01", "alias": "Dock scanner",
                "platform": "ANDROID", "state": 1, "group_id": GROUP,
                "serial": SERIAL,
                "hardware_info": {
                    "manufacturer": "Samsung", "brand": "samsung", "model": "SM-T575",
                },
                "software_info": {
                    "os_version": "13", "os_build_number": "TP1A.220624.014",
                    "security_patch_level": "2026-11-01",
                    "esper_agent_info": { "version_name": "7.4.1" },
                },
                "network_info": { "imei1": "356938035643809" },
                "network_stats": { "ip_address": ["10.1.2.3"] },
                "battery_stats": { "battery_level": 87 },
                "app_mode_meta": { "is_kiosk": true },
                "provisioned_on": "2026-01-15T10:00:00Z",
            },
            {
                "id": APPLE, "name": "ipad-front-desk", "platform": "APPLE",
                "os": "iPadOS", "hardware_info": { "model": "iPad (9th generation)" },
                "software_info": { "os_version": "17.5" },
                "battery_stats": { "battery_level": 0.5 },
                "last_seen": iso(self.synced_at),
            },
            // Not a platform OneUptime imports.
            { "id": "c3d4e5f6-a7b8-4c9d-8e0f-2a3b4c5d6e7f", "name": "kiosk-pc", "platform": "WINDOWS" },
        ])
    }

    fn answer(&self, path: &str) -> Option<Value> {
        let groups = format!("/api/enterprise/{ENTERPRISE}/devicegroup/");
        let apps = format!("/api/enterprise/{ENTERPRISE}/device/{ANDROID}/app/");
        Some(match path {
            "/api/user_info/" => json!({
                "profile": { "enterprise": ENTERPRISE, "role": "Enterprise Admin" },
            }),
            "/api/v2/devices/" => json!({
                "content": { "results": self.devices(), "next": null },
            }),
            "/api/v2/heartbeat/" => json!({
                "content": {
                    "results": [
                        { "device_id": ANDROID, "timestamp": iso(self.heartbeat_at - Duration::minutes(30)) },
                        { "device_id": ANDROID, "timestamp": iso(self.heartbeat_at) },
                    ],
                    "next": null,
                },
            }),
            path if path == groups => json!({
                "results": [{ "id": GROUP, "name": "Warehouse", "path": "All devices/Warehouse" }],
                "next": null,
            }),
            path if path == apps => json!({
                "results": [
                    {
                        "package_name": "com.acme.scanner", "app_name": "Acme Scanner",
                        "version_name": "2.3.0", "version_code": "230", "state": "SHOW",
                        "is_kiosk_app": true, "is_esper_controlled": true,
                    },
                    {
                        "package_name": "com.android.chrome", "app_name": "Chrome",
                        "version_name": "120.0", "version_code": "1200", "state": "SHOW",
                    },
                ],
                "next": null,
            }),
            _ => return None,
        })
    }
}

#[async_trait]
impl Transport for Esper {
    async fn send(&self, request: Request) -> Result<Answer, Unsent> {
        let url = Url::parse(&request.url).map_err(|error| Unsent::Failed(error.to_string()))?;
        let signed = request
            .headers
            .iter()
            .any(|(name, value)| *name == "authorization" && *value == format!("Bearer {API_KEY}"));
        self.requests.lock().push(format!(
            "{} {}{}",
            request.method,
            url.host_str().unwrap_or(""),
            url.path()
        ));
        if let Some((path, job)) = &*self.stops_at.lock() {
            if url.path() == *path {
                job.end(DeadlineReason::Shutdown("the server stops".to_string()));
            }
        }
        if self.refuses || !signed {
            return Ok(Answer::new(
                401,
                json!({ "detail": "Invalid token." }).to_string(),
            ));
        }
        Ok(match self.answer(url.path()) {
            Some(body) => Answer::new(200, body.to_string()),
            None => Answer::new(404, json!({ "detail": "Not found." }).to_string()),
        })
    }
}

/// A project, its Esper connection (its key stored as the server stores it), a device Esper
/// listed before and no longer does, and the host Inventory already has for the scanner.
struct Fleet {
    project: Uuid,
    connection: Uuid,
    gone: Uuid,
    host: Uuid,
}

async fn fleet(db: &TestPgDatabase) -> Result<Fleet, AnyError> {
    let mut conn = keyless(db).await?;
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("name", "slug", "version") VALUES ('Retail', 'retail-' || gen_random_uuid(), 1)
           RETURNING "_id""#,
    )
    .fetch_one(&mut conn)
    .await?;
    let secrets = ou_crypto::encrypt(&json!({ "apiKey": API_KEY }).to_string(), "secret");
    let connection: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DeviceManagementConnection" ("projectId", "name", "provider", "config", "secrets",
             "isEnabled", "nextPullAt", "version")
           VALUES ($1, 'Stores', 'esper', '{"tenant":"acme"}'::jsonb, $2, true, now(), 1)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(&secrets)
    .fetch_one(&mut conn)
    .await?;
    let gone: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "ManagedDevice" ("projectId", "connectionId", "providerDeviceId", "deviceName",
             "platform", "version")
           VALUES ($1, $2, 'd4e5f6a7-b8c9-4d0e-9f1a-3b4c5d6e7f80', 'retired-tablet', 'android', 1)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(connection)
    .fetch_one(&mut conn)
    .await?;
    let host: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "InventoryItem" ("projectId", "version", "entityType", "entityKey", "source",
             "displayName", "identifyingAttributes", "descriptiveAttributes")
           VALUES ($1, 1, 'host', 'host-warehouse-pc', 'discovered', 'warehouse-scanner',
             '{"host.name":"warehouse-scanner"}'::jsonb, $2)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(json!({ "host.serial_number": SERIAL }))
    .fetch_one(&mut conn)
    .await?;
    Ok(Fleet {
        project,
        connection,
        gone,
        host,
    })
}

fn reader<'a>(pool: &'a PgPool, env: &'a EnvSource, esper: Arc<Esper>) -> FleetReader<'a> {
    FleetReader {
        pool,
        clickhouse: None,
        env,
        transport: esper,
        longest_pause: Some(StdDuration::ZERO),
    }
}

/// A stored device's columns, by its id at Esper.
async fn device(
    pool: &PgPool,
    connection: Uuid,
    id: &str,
) -> Result<sqlx::postgres::PgRow, AnyError> {
    Ok(sqlx::query(
        r#"SELECT "_id", "deviceName", "alias", "platform", "serialNumber", "imei", "manufacturer",
             "model", "osVersion", "securityPatchLevel", "agentVersion", "providerState",
             "groupId", "groupName", "groupPath", "isKioskMode", "batteryLevel", "lastCheckInAt",
             "provisionedAt", "removedAt", "appsReadAt", "appCount", "inventoryItemId",
             "inventoryMatch", "createdByActorType"
           FROM "ManagedDevice" WHERE "connectionId" = $1 AND "providerDeviceId" = $2"#,
    )
    .bind(connection)
    .bind(id)
    .fetch_one(pool)
    .await?)
}

#[tokio::test]
async fn a_read_stores_the_fleet_as_esper_lists_it() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db).await?;
    let env = EnvSource::default();
    let now = Utc::now();
    let esper = Arc::new(Esper::new(now, false));

    let FleetOutcome::Ran(summary) = reader(&pool, &env, Arc::clone(&esper))
        .run(fleet.connection, now, &JobDeadline::none())
        .await?
    else {
        return Err("the read ran".into());
    };
    assert_eq!(summary.status.as_str(), "success");
    assert_eq!(summary.tenant, "acme");
    assert_eq!(summary.role, "Enterprise Admin");
    assert_eq!(
        (
            summary.device_count,
            summary.added_count,
            summary.removed_count
        ),
        (2, 2, 1)
    );
    assert_eq!(summary.group_count, 1);
    // Esper lists the apps of Android devices only.
    assert_eq!(summary.apps_read_device_count, 1);
    assert!(summary.is_device_list_complete);
    assert!(!summary.was_rate_limited);

    // Every request went to the tenant's API, signed with the connection's key.
    let requests = esper.requests.lock().clone();
    assert_eq!(
        requests,
        vec![
            "GET acme-api.esper.cloud/api/user_info/".to_string(),
            "GET acme-api.esper.cloud/api/v2/devices/".to_string(),
            format!("GET acme-api.esper.cloud/api/enterprise/{ENTERPRISE}/devicegroup/"),
            "GET acme-api.esper.cloud/api/v2/heartbeat/".to_string(),
            format!("GET acme-api.esper.cloud/api/enterprise/{ENTERPRISE}/device/{ANDROID}/app/"),
        ]
    );
    assert_eq!(summary.request_count, 5);

    // The scanner, as Esper lists it, in its group, checked in at its newest heartbeat.
    let scanner = device(&pool, fleet.connection, ANDROID).await?;
    let text = |row: &sqlx::postgres::PgRow, column: &str| -> Result<Option<String>, AnyError> {
        Ok(row.try_get(column)?)
    };
    assert_eq!(text(&scanner, "deviceName")?.as_deref(), Some("scanner-01"));
    assert_eq!(text(&scanner, "alias")?.as_deref(), Some("Dock scanner"));
    assert_eq!(text(&scanner, "platform")?.as_deref(), Some("android"));
    assert_eq!(text(&scanner, "serialNumber")?.as_deref(), Some(SERIAL));
    assert_eq!(text(&scanner, "imei")?.as_deref(), Some("356938035643809"));
    assert_eq!(text(&scanner, "manufacturer")?.as_deref(), Some("Samsung"));
    assert_eq!(text(&scanner, "model")?.as_deref(), Some("SM-T575"));
    assert_eq!(text(&scanner, "osVersion")?.as_deref(), Some("13"));
    assert_eq!(
        text(&scanner, "securityPatchLevel")?.as_deref(),
        Some("2026-11-01")
    );
    assert_eq!(text(&scanner, "agentVersion")?.as_deref(), Some("7.4.1"));
    assert_eq!(text(&scanner, "groupId")?.as_deref(), Some(GROUP));
    assert_eq!(text(&scanner, "groupName")?.as_deref(), Some("Warehouse"));
    assert_eq!(
        text(&scanner, "groupPath")?.as_deref(),
        Some("All devices/Warehouse")
    );
    assert_eq!(
        text(&scanner, "createdByActorType")?.as_deref(),
        Some("System")
    );
    assert_eq!(scanner.try_get::<Option<i32>, _>("providerState")?, Some(1));
    assert_eq!(
        scanner.try_get::<Option<bool>, _>("isKioskMode")?,
        Some(true)
    );
    assert_eq!(scanner.try_get::<Option<i32>, _>("batteryLevel")?, Some(87));
    let checked_in: Option<DateTime<Utc>> = scanner.try_get("lastCheckInAt")?;
    assert_eq!(
        checked_in.map(|at| at.timestamp()),
        Some(esper.heartbeat_at.timestamp())
    );
    let provisioned: Option<DateTime<Utc>> = scanner.try_get("provisionedAt")?;
    assert_eq!(
        provisioned.map(iso),
        Some("2026-01-15T10:00:00Z".to_string())
    );
    assert_eq!(scanner.try_get::<Option<i32>, _>("appCount")?, Some(2));
    assert!(scanner
        .try_get::<Option<DateTime<Utc>>, _>("appsReadAt")?
        .is_some());
    // The host Inventory already had with its serial number is the scanner's.
    assert_eq!(
        scanner.try_get::<Option<Uuid>, _>("inventoryItemId")?,
        Some(fleet.host)
    );
    assert_eq!(
        text(&scanner, "inventoryMatch")?.as_deref(),
        Some("serial-number")
    );

    // The apps on it, each once.
    let scanner_id: Uuid = scanner.try_get("_id")?;
    let apps: Vec<(String, Option<String>, bool, bool)> = sqlx::query_as(
        r#"SELECT "packageName", "versionName", "isKioskApp", "isManagedByService"
           FROM "ManagedDeviceApp" WHERE "managedDeviceId" = $1 AND "projectId" = $2
           ORDER BY "packageName""#,
    )
    .bind(scanner_id)
    .bind(fleet.project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        apps,
        vec![
            (
                "com.acme.scanner".to_string(),
                Some("2.3.0".to_string()),
                true,
                true
            ),
            (
                "com.android.chrome".to_string(),
                Some("120.0".to_string()),
                false,
                false
            ),
        ]
    );

    // The iPad: Apple's by maker, checked in when it last synced, its battery a fraction.
    let ipad = device(&pool, fleet.connection, APPLE).await?;
    assert_eq!(text(&ipad, "platform")?.as_deref(), Some("ipados"));
    assert_eq!(text(&ipad, "manufacturer")?.as_deref(), Some("Apple"));
    assert_eq!(ipad.try_get::<Option<i32>, _>("batteryLevel")?, Some(50));
    let synced: Option<DateTime<Utc>> = ipad.try_get("lastCheckInAt")?;
    assert_eq!(
        synced.map(|at| at.timestamp()),
        Some(esper.synced_at.timestamp())
    );
    assert_eq!(ipad.try_get::<Option<i32>, _>("appCount")?, None);
    // A host was made for it.
    let ipad_host: Option<Uuid> = ipad.try_get("inventoryItemId")?;
    assert_eq!(text(&ipad, "inventoryMatch")?.as_deref(), Some("created"));
    let (entity_type, resource_type, resource_id): (String, Option<String>, Option<Uuid>) =
        sqlx::query_as(
            r#"SELECT "entityType", "resourceType", "resourceId" FROM "InventoryItem" WHERE "_id" = $1"#,
        )
        .bind(ipad_host)
        .fetch_one(&pool)
        .await?;
    assert_eq!(entity_type, "host");
    assert_eq!(resource_type.as_deref(), Some("ManagedDevice"));
    assert_eq!(resource_id, Some(ipad.try_get::<Uuid, _>("_id")?));

    // A Windows PC is no device OneUptime imports from Esper.
    let stored: i64 =
        sqlx::query_scalar(r#"SELECT count(*) FROM "ManagedDevice" WHERE "connectionId" = $1"#)
            .bind(fleet.connection)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored, 3);

    // The device Esper no longer lists is marked removed, not deleted.
    let removed_at: Option<DateTime<Utc>> =
        sqlx::query_scalar(r#"SELECT "removedAt" FROM "ManagedDevice" WHERE "_id" = $1"#)
            .bind(fleet.gone)
            .fetch_one(&pool)
            .await?;
    assert_eq!(removed_at.map(|at| at.timestamp()), Some(now.timestamp()));

    // What the read did, where the next one carries on and when, on the connection.
    let row = sqlx::query(
        r#"SELECT "lastError", "lastPulledAt", "lastSuccessfulPullAt", "nextPullAt",
             "lastPullResult", "pullState"
           FROM "DeviceManagementConnection" WHERE "_id" = $1"#,
    )
    .bind(fleet.connection)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<Option<String>, _>("lastError")?, None);
    let at = |column: &str| -> Result<Option<i64>, AnyError> {
        Ok(row
            .try_get::<Option<DateTime<Utc>>, _>(column)?
            .map(|at| at.timestamp()))
    };
    assert_eq!(at("lastPulledAt")?, Some(now.timestamp()));
    assert_eq!(at("lastSuccessfulPullAt")?, Some(now.timestamp()));
    // Every 15 minutes, unless the connection says otherwise.
    assert_eq!(
        at("nextPullAt")?,
        Some((now + Duration::minutes(15)).timestamp())
    );
    let result: Value = row.try_get("lastPullResult")?;
    assert_eq!(result["status"], "success");
    assert_eq!(result["deviceCount"], 2);
    assert_eq!(result["addedCount"], 2);
    assert_eq!(result["removedCount"], 1);
    assert_eq!(result["groupCount"], 1);
    assert_eq!(result["role"], "Enterprise Admin");
    // A server without its telemetry store says what it could not keep.
    let warnings: Vec<&str> = result["warnings"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    assert!(
        warnings.iter().any(|warning| warning
            .starts_with("How long since each device checked in could not be recorded")),
        "{warnings:?}"
    );
    let state: Value = row.try_get("pullState")?;
    assert!(state["checkInCursor"].is_string(), "{state}");
    Ok(())
}

/// The scanner's agent calls it by another name than Esper, and it joined that host by its serial
/// number. Its readings are that item's, and leave its alerts to the host for as long as telemetry
/// reports one that nobody archived.
#[tokio::test]
async fn a_device_that_joined_its_host_by_serial_number_is_that_host_in_its_readings() -> TestResult
{
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_store, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let fleet = fleet(&db).await?;
    let env = EnvSource::default();
    let now = Utc::now();
    let esper = Arc::new(Esper::new(now, false));
    let report = r#"INSERT INTO "Host" ("projectId", "version", "hostIdentifier", "name", "slug")
                    VALUES ($1, 1, 'Warehouse-Scanner', 'Warehouse-Scanner', 'warehouse-scanner')"#;
    let archive = r#"UPDATE "Host" SET "isArchived" = true WHERE "projectId" = $1"#;

    for (minutes, change, is_host) in [
        (0, None, "false"),
        (15, Some(report), "true"),
        (30, Some(archive), "false"),
    ] {
        if let Some(change) = change {
            sqlx::query(change)
                .bind(fleet.project)
                .execute(&pool)
                .await?;
        }
        let reader = FleetReader {
            clickhouse: Some(&clickhouse),
            ..reader(&pool, &env, Arc::clone(&esper))
        };
        let now = now + Duration::minutes(minutes);
        let ran = reader
            .run(fleet.connection, now, &JobDeadline::none())
            .await?;
        assert!(matches!(ran, FleetOutcome::Ran(_)), "{ran:?}");

        let readings: Vec<Value> = clickhouse
            .query_json_rows(&format!(
                "SELECT attributes, entityKeys, hostEntityKey FROM {}.MetricItemV3 \
                 WHERE projectId = '{}' AND name = 'oneuptime.managed_device.battery.level' \
                   AND attributes['oneuptime.managed_device.name'] = 'scanner-01' \
                 ORDER BY time DESC LIMIT 1",
                clickhouse.database(),
                fleet.project
            ))
            .await?;
        let reading = readings.first().ok_or("the scanner has a battery")?;
        let attributes = &reading["attributes"];
        assert_eq!(
            attributes["oneuptime.managed_device.is_host"], is_host,
            "after {minutes} minutes: {reading}"
        );
        assert_eq!(attributes["resource.host.name"], "warehouse-scanner");
        assert_eq!(reading["entityKeys"], json!(["host-warehouse-pc"]));
        assert_eq!(reading["hostEntityKey"], "host-warehouse-pc");
    }
    Ok(())
}

/// Of a device without a reading of its own, the connection's reading tells whether it is gone, or
/// was not read.
#[tokio::test]
async fn the_reading_of_a_connection_says_whether_every_device_was_read() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_store, clickhouse) =
        ou_testkit::or_skip!(fresh_clickhouse_tables(&["MetricItemV3"]).await?);
    let fleet = fleet(&db).await?;
    let env = EnvSource::default();
    let now = Utc::now();
    // The second read is ended once it has the devices, before it asks when they checked in.
    for stops_at in [None, Some("/api/v2/devices/")] {
        let esper = Arc::new(Esper::new(now, false));
        let job = JobDeadline::none();
        *esper.stops_at.lock() = stops_at.map(|path| (path, job.clone()));
        let reader = FleetReader {
            clickhouse: Some(&clickhouse),
            ..reader(&pool, &env, esper)
        };
        let ran = reader.run(fleet.connection, now, &job).await?;
        assert!(matches!(ran, FleetOutcome::Ran(_)), "{ran:?}");
    }
    let reads: Vec<Value> = clickhouse
        .query_json_rows(&format!(
            "SELECT attributes['oneuptime.managed_device.connection.read.outcome'] AS outcome, \
                    attributes['oneuptime.managed_device.connection.read.every_device'] AS every \
             FROM {}.MetricItemV3 \
             WHERE projectId = '{}' AND name = 'oneuptime.managed_device.connection.read.age' \
             ORDER BY every",
            clickhouse.database(),
            fleet.project
        ))
        .await?;
    assert_eq!(
        json!(reads),
        json!([
            { "outcome": "partial", "every": "false" },
            { "outcome": "success", "every": "true" },
        ])
    );
    Ok(())
}

/// A device that Esper has not listed for long goes, and with it the host in Inventory that was
/// made for it. While the host cannot be let go, the device stays too: once it is gone, nothing
/// says whose host that was.
#[tokio::test]
async fn a_removed_device_goes_once_its_host_can() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db).await?;
    let mut conn = keyless(&db).await?;
    let attributes = json!({ "esper.device.id": "retired" });
    let host: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "InventoryItem" ("projectId", "version", "entityType", "entityKey", "source",
             "resourceType", "resourceId", "displayName", "descriptiveAttributes")
           VALUES ($1, 1, 'host', 'host-retired', 'inventory', 'ManagedDevice', $2,
             'retired-tablet', $3)
           RETURNING "_id""#,
    )
    .bind(fleet.project)
    .bind(fleet.gone)
    .bind(&attributes)
    .fetch_one(&mut conn)
    .await?;
    sqlx::query(
        r#"UPDATE "ManagedDevice" SET "removedAt" = now() - interval '1 year',
             "inventoryItemId" = $2, "inventoryMatch" = 'created', "inventoryAttributes" = $3
           WHERE "_id" = $1"#,
    )
    .bind(fleet.gone)
    .bind(host)
    .bind(json!({ "attributes": attributes, "displayName": "retired-tablet" }))
    .execute(&mut conn)
    .await?;
    let env = EnvSource::default();
    let now = Utc::now();
    let esper = Arc::new(Esper::new(now, false));

    let mut outage = Some(Outage::of_writes(&pool, &["InventoryItem"]).await?);
    for stay in [1, 0] {
        let ran = reader(&pool, &env, Arc::clone(&esper))
            .run(fleet.connection, now, &JobDeadline::none())
            .await?;
        assert!(matches!(ran, FleetOutcome::Ran(_)), "{ran:?}");
        let devices_and_hosts: (i64, i64) = sqlx::query_as(
            r#"SELECT (SELECT count(*) FROM "ManagedDevice" WHERE "_id" = $1),
                      (SELECT count(*) FROM "InventoryItem" WHERE "_id" = $2)"#,
        )
        .bind(fleet.gone)
        .bind(host)
        .fetch_one(&pool)
        .await?;
        assert_eq!(devices_and_hosts, (stay, stay));
        if let Some(outage) = outage.take() {
            outage.end(&pool).await?;
        }
    }
    Ok(())
}

/// When the server stops, the read asks Esper nothing more. Without the whole list of devices it
/// says nothing of itself, and with it what it did not get to; either way the next read is due a
/// minute later (#19308).
#[tokio::test]
async fn a_read_that_the_server_s_stop_ends_goes_on_a_minute_later() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db).await?;
    let env = EnvSource::default();
    let started = Utc::now();
    let mut now = started;
    // What is asked while the server stops, how much was asked by then, and what is said.
    let stops = [
        ("/api/user_info/", 1, None),
        ("/api/v2/heartbeat/", 4, Some("partial")),
    ];
    for (path, requests, status) in stops {
        let esper = Arc::new(Esper::new(started, false));
        let job = JobDeadline::none();
        *esper.stops_at.lock() = Some((path, job.clone()));
        let outcome = reader(&pool, &env, Arc::clone(&esper))
            .run(fleet.connection, now, &job)
            .await?;
        assert_eq!(outcome == FleetOutcome::Stopped, status.is_none());
        assert_eq!(esper.requests.lock().len(), requests, "{path}");
        let (error, said, is_soon, devices): (Option<String>, Option<String>, bool, i64) =
            sqlx::query_as(
                r#"SELECT "lastError", "lastPullResult"->>'status',
                     "nextPullAt" BETWEEN $2 AND $2 + interval '61 seconds',
                     (SELECT count(*) FROM "ManagedDevice" WHERE "connectionId" = $1
                        AND "removedAt" IS NULL)
                   FROM "DeviceManagementConnection" WHERE "_id" = $1"#,
            )
            .bind(fleet.connection)
            .bind(now)
            .fetch_one(&pool)
            .await?;
        assert_eq!((error, said.as_deref()), (None, status), "{path}");
        assert!(is_soon, "{path}");
        // Those Esper lists are stored once it listed them all; until then the one of before.
        assert_eq!(devices, if status.is_some() { 2 } else { 1 }, "{path}");
        now += Duration::minutes(1);
    }
    Ok(())
}

#[tokio::test]
async fn a_key_esper_refuses_is_said_on_the_connection() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db).await?;
    let env = EnvSource::default();
    let now = Utc::now();
    let esper = Arc::new(Esper::new(now, true));

    let FleetOutcome::Ran(summary) = reader(&pool, &env, Arc::clone(&esper))
        .run(fleet.connection, now, &JobDeadline::none())
        .await?
    else {
        return Err("the read ran".into());
    };
    assert_eq!(summary.status.as_str(), "failed");
    // It stopped at the first refusal.
    assert_eq!(esper.requests.lock().len(), 1);

    let row = sqlx::query(
        r#"SELECT "lastError", "lastSuccessfulPullAt", "nextPullAt", "lastPullResult"
           FROM "DeviceManagementConnection" WHERE "_id" = $1"#,
    )
    .bind(fleet.connection)
    .fetch_one(&pool)
    .await?;
    let error: Option<String> = row.try_get("lastError")?;
    let error = error.ok_or("the refusal is said")?;
    assert!(!error.is_empty());
    assert!(!error.contains(API_KEY), "{error}");
    assert_eq!(
        row.try_get::<Option<DateTime<Utc>>, _>("lastSuccessfulPullAt")?,
        None
    );
    // A refused key is tried again in an hour.
    let next: Option<DateTime<Utc>> = row.try_get("nextPullAt")?;
    assert_eq!(
        next.map(|at| at.timestamp()),
        Some((now + Duration::hours(1)).timestamp())
    );
    let result: Value = row.try_get("lastPullResult")?;
    assert_eq!(result["failureKind"], "authentication");

    // Nothing stored was touched.
    let stored: Vec<(Uuid, Option<DateTime<Utc>>)> = sqlx::query_as(
        r#"SELECT "_id", "removedAt" FROM "ManagedDevice" WHERE "connectionId" = $1"#,
    )
    .bind(fleet.connection)
    .fetch_all(&pool)
    .await?;
    assert_eq!(stored, vec![(fleet.gone, None)]);
    Ok(())
}

/// The sweep claims a due connection and queues its read, as Node's
/// `DeviceManagementScheduler` does; one not due is left.
#[tokio::test]
async fn the_sweep_queues_the_reads_of_due_connections() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db).await?;
    let mut conn = keyless(&db).await?;
    let later: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "DeviceManagementConnection" ("projectId", "name", "provider", "config", "secrets",
             "isEnabled", "nextPullAt", "version")
           VALUES ($1, 'Later', 'esper', '{"tenant":"acme"}'::jsonb, '{}', true, now() + interval '1 hour', 1)
           RETURNING "_id""#,
    )
    .bind(fleet.project)
    .fetch_one(&mut conn)
    .await?;

    let ran = run_job(&crate::support::deps(&pool), MDM_READ_DUE_JOB).await??;
    assert_eq!(ran.records_processed, 1);

    let queued: Vec<Option<String>> = sqlx::query_scalar(
        r#"SELECT "payload"->'data'->>'deviceManagementConnectionId' FROM "ou_jobs"
           WHERE "payload"->>'jobName' = 'DeviceManagementConnection:Read'"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(queued, vec![Some(fleet.connection.to_string())]);
    let next: Option<DateTime<Utc>> = sqlx::query_scalar(
        r#"SELECT "nextPullAt" FROM "DeviceManagementConnection" WHERE "_id" = $1"#,
    )
    .bind(later)
    .fetch_one(&pool)
    .await?;
    assert!(next.is_some_and(|at| at > Utc::now() + Duration::minutes(50)));
    Ok(())
}
