//! `NetworkControllerConnection:Read` against a fake Meraki dashboard API: the appliances'
//! uplink traffic is stored in ClickHouse, filed under the network devices they are; what Meraki
//! says of each device is written on the device it is; the clients plugged into a switch are put
//! on the list with the port they are on; and what the read did, where the next one carries on
//! and when, are written on the connection, as Node's `NetworkControllerReadRunner` does. A key
//! Meraki refuses is said on the connection.

use crate::support::{keyless, AnyError, TestResult};
use axum::extract::State;
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::{Json, Router};
use chrono::{DateTime, Duration, Utc};
use ou_config::EnvSource;
use ou_db_ch::testing::client_for;
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_domain_core::network_controller::meraki::MerakiEndpoint;
use ou_domain_core::network_controller::runner::{ControllerReader, ReadOutcome};
use ou_testkit::{TestClickHouseDatabase, TestPgDatabase};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

const API_KEY: &str = "0123456789abcdef0123456789abcdef01234567";
const ORGANIZATION: &str = "549236";
const APPLIANCE: &str = "Q2MX-0001";
const SWITCH: &str = "Q2SW-0001";
const PRINTER_MAC: &str = "00:11:22:33:44:55";

/// The fake dashboard: the requests it was sent, and whether it refuses the key.
struct Meraki {
    requests: Mutex<Vec<String>>,
    refuses: bool,
}

fn devices() -> Value {
    json!([
        {
            "serial": APPLIANCE, "name": "hq-mx", "productType": "appliance", "model": "MX68",
            "lanIp": "10.0.0.1", "mac": "AA-BB-CC-00-00-01", "networkId": "N1",
            "firmware": "wired-18-211",
        },
        {
            "serial": SWITCH, "name": "hq-core", "productType": "switch", "model": "MS120-8",
            "lanIp": "10.0.0.2", "mac": "aa:bb:cc:00:00:02", "networkId": "N1",
            "firmware": "switch-15-21", "address": "1 Main Street",
        },
    ])
}

async fn answer(State(meraki): State<Arc<Meraki>>, uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path().to_string();
    meraki.requests.lock().push(path.clone());
    let allowed = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        == Some(format!("Bearer {API_KEY}").as_str());
    if meraki.refuses || !allowed {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "errors": ["Invalid API key"] })),
        )
            .into_response();
    }
    let organization = format!("/api/v1/organizations/{ORGANIZATION}");
    let body = match path.strip_prefix(&organization) {
        Some("") => json!({ "id": ORGANIZATION, "name": "Acme Org" }),
        Some("/networks") => json!([
            { "id": "N1", "name": "HQ", "productTypes": ["appliance", "switch"] },
        ]),
        Some("/devices") => devices(),
        // Each hour of the day before: the appliance's WAN uplink.
        Some("/appliance/uplinks/usage/byNetwork") => json!([
            {
                "networkId": "N1", "name": "HQ",
                "byUplink": [
                    { "serial": APPLIANCE, "interface": "wan1", "sent": 1000, "received": 5000 },
                ],
            },
        ]),
        Some("/devices/uplinksLossAndLatency") => json!([]),
        Some(_) => return StatusCode::NOT_FOUND.into_response(),
        None => match path.as_str() {
            "/api/v1/networks/N1/topology/linkLayer" => json!({ "nodes": [], "links": [] }),
            "/api/v1/networks/N1/traffic" => json!([]),
            "/api/v1/networks/N1/clients" => json!([
                {
                    "mac": PRINTER_MAC, "ip": "10.0.0.9", "description": "printer",
                    "manufacturer": "HP", "vlan": "20", "recentDeviceSerial": SWITCH,
                    "switchport": "7", "recentDeviceConnection": "Wired",
                },
            ]),
            _ => return StatusCode::NOT_FOUND.into_response(),
        },
    };
    Json(body).into_response()
}

/// The fake dashboard, served on a port of its own, and where it is.
async fn serve(refuses: bool) -> Result<(Arc<Meraki>, String), AnyError> {
    let meraki = Arc::new(Meraki {
        requests: Mutex::new(Vec::new()),
        refuses,
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let app = Router::new()
        .fallback(answer)
        .with_state(Arc::clone(&meraki));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok((meraki, origin))
}

/// A test database of the server's traffic table, as the store reads and writes it.
async fn traffic_store() -> Result<Option<(TestClickHouseDatabase, ClickHouseClient)>, AnyError> {
    let Some(db) = TestClickHouseDatabase::reserve()? else {
        return Ok(None);
    };
    let mut admin_cfg = ClickHouseConfig::new(db.server().base_url.clone());
    admin_cfg.database = "default".to_string();
    admin_cfg.username = db.server().username.clone();
    admin_cfg.password = db.server().password.clone();
    let admin = ClickHouseClient::new(admin_cfg)?;
    admin
        .execute(&format!("CREATE DATABASE IF NOT EXISTS {}", db.database()))
        .await?;
    let client = client_for(&db)?;
    for table in ["NetworkTrafficUsageV1Local", "NetworkTrafficUsageV1"] {
        client
            .execute(&format!(
                "CREATE TABLE {table} ( \
                    projectId String, networkDeviceId String, connectionId String, \
                    kind LowCardinality(String), controllerNetworkId LowCardinality(String), \
                    controllerNetworkName LowCardinality(String), deviceSerial LowCardinality(String), \
                    deviceName LowCardinality(String), interfaceName LowCardinality(String), \
                    application LowCardinality(String), destination String, \
                    protocol LowCardinality(String), port Int32, clientKey String, \
                    clientName String, clientIp String, clientMac String, \
                    clientManufacturer LowCardinality(String), sentOctets UInt64, \
                    receivedOctets UInt64, flows UInt64, clients Int32, \
                    lossPercent Nullable(Float64), latencyMs Nullable(Float64), \
                    windowStartAt DateTime64(9), windowEndAt DateTime64(9), \
                    ingestedAt DateTime64(9), _id String, createdAt DateTime \
                ) ENGINE = MergeTree() ORDER BY (projectId, kind, windowStartAt)"
            ))
            .await?;
    }
    Ok(Some((db, client)))
}

/// A project, its Meraki connection (its key stored as the server stores it), and the network
/// devices the appliance and the switch are here.
struct Site {
    project: Uuid,
    connection: Uuid,
    appliance: Uuid,
    switch: Uuid,
}

async fn site(db: &TestPgDatabase) -> Result<Site, AnyError> {
    let mut conn = keyless(db).await?;
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("name", "slug", "version") VALUES ('Retail', 'retail-' || gen_random_uuid(), 1)
           RETURNING "_id""#,
    )
    .fetch_one(&mut conn)
    .await?;
    let secrets = ou_crypto::encrypt(&json!({ "apiKey": API_KEY }).to_string(), "secret");
    let connection: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkControllerConnection" ("projectId", "name", "provider", "config", "secrets",
             "isEnabled", "nextPullAt", "version")
           VALUES ($1, 'Acme Meraki', 'meraki', $2, $3, true, now(), 1)
           RETURNING "_id""#,
    )
    .bind(project)
    .bind(json!({ "region": "global", "organizationId": ORGANIZATION }))
    .bind(&secrets)
    .fetch_one(&mut conn)
    .await?;
    let device = |name: &'static str, serial: &'static str| {
        sqlx::query_scalar::<sqlx::Postgres, Uuid>(
            r#"INSERT INTO "NetworkDevice" ("projectId", "name", "slug", "hostname", "serialNumber", "version")
               VALUES ($1, $2, $2 || '-' || gen_random_uuid(), $2, $3, 1) RETURNING "_id""#,
        )
        .bind(project)
        .bind(name)
        .bind(serial)
    };
    let appliance = device("hq-mx", APPLIANCE).fetch_one(&mut conn).await?;
    let switch = device("hq-core", SWITCH).fetch_one(&mut conn).await?;
    Ok(Site {
        project,
        connection,
        appliance,
        switch,
    })
}

#[tokio::test]
async fn a_read_stores_the_traffic_the_devices_and_the_clients_meraki_tells_of() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(traffic_store().await?);
    let site = site(&db).await?;
    let (meraki, origin) = serve(false).await?;
    // Somebody asked for the switch to be read again.
    sqlx::query(r#"UPDATE "NetworkDevice" SET "refreshRequestedAt" = now() WHERE "_id" = $1"#)
        .bind(site.switch)
        .execute(&pool)
        .await?;
    let env = EnvSource::default();
    let now = Utc::now();
    let reader = ControllerReader {
        pool: &pool,
        clickhouse: Some(&clickhouse),
        env: &env,
        meraki: Some(MerakiEndpoint::fixed(&origin)),
    };

    let ReadOutcome::Ran(summary) = reader.run(site.connection, now).await? else {
        return Err("the read ran".into());
    };
    assert_eq!(summary.failure_kind, None, "{summary:?}");
    assert!(summary.rows_written > 0, "{summary:?}");
    assert!(summary.uplink_windows > 0, "{summary:?}");
    assert_eq!(summary.organization_name, "Acme Org");
    assert_eq!(summary.appliance_count, 1);
    assert_eq!(summary.matched_device_count, 1);
    assert!(meraki
        .requests
        .lock()
        .iter()
        .any(|path| path == "/api/v1/networks/N1/clients"));

    // The appliance's uplink traffic, filed under the network device it is.
    let stored: Vec<Value> = clickhouse
        .query_json_rows::<Value>(&format!(
            "SELECT networkDeviceId, connectionId, deviceSerial, deviceName, interfaceName, \
                 controllerNetworkName, toString(sum(sentOctets)) AS sent, \
                 toString(sum(receivedOctets)) AS received, toString(count()) AS windows \
             FROM NetworkTrafficUsageV1 \
             WHERE projectId = '{}' AND kind = 'uplink' \
             GROUP BY networkDeviceId, connectionId, deviceSerial, deviceName, interfaceName, \
                 controllerNetworkName",
            site.project
        ))
        .await?;
    assert_eq!(stored.len(), 1, "{stored:?}");
    let row = stored.first().ok_or("an uplink row")?;
    assert_eq!(row["networkDeviceId"], site.appliance.to_string());
    assert_eq!(row["connectionId"], site.connection.to_string());
    assert_eq!(row["deviceSerial"], APPLIANCE);
    assert_eq!(row["deviceName"], "hq-mx");
    assert_eq!(row["interfaceName"], "wan1");
    assert_eq!(row["controllerNetworkName"], "HQ");
    let windows: u64 = row["windows"].as_str().ok_or("windows")?.parse()?;
    assert_eq!(windows, summary.uplink_windows);
    assert_eq!(row["sent"], (1000 * windows).to_string());
    assert_eq!(row["received"], (5000 * windows).to_string());

    // What Meraki says of the switch, on the switch, as a reading of the connection's.
    let details: Option<Value> =
        sqlx::query_scalar(r#"SELECT "discoveredDetails" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(site.switch)
            .fetch_one(&pool)
            .await?;
    let reading = details
        .as_ref()
        .map(|details| details["controller"].clone())
        .ok_or("the switch has a reading")?;
    assert_eq!(reading["provider"], "meraki");
    assert_eq!(reading["readBy"]["id"], site.connection.to_string());
    assert_eq!(reading["values"]["model"], "MS120-8");
    assert_eq!(reading["values"]["firmwareVersion"], "switch-15-21");
    assert_eq!(reading["values"]["serialNumber"], SWITCH);
    assert_eq!(reading["values"]["productType"], "switch");
    assert_eq!(reading["values"]["networkName"], "HQ");

    // The switch's item in the inventory says it at once, the appliance's with the next copy of
    // every record.
    let items: Vec<(Option<Uuid>, Value)> = sqlx::query_as(
        r#"SELECT "resourceId", "descriptiveAttributes" FROM "InventoryItem" WHERE "projectId" = $1"#,
    )
    .bind(site.project)
    .fetch_all(&pool)
    .await?;
    let [(item_of, says)] = items.as_slice() else {
        return Err(format!("one device was asked about: {items:?}").into());
    };
    assert_eq!(*item_of, Some(site.switch));
    assert_eq!(says["device.model.name"], "MS120-8");
    assert_eq!(says["device.firmware.version"], "switch-15-21");
    assert_eq!(says["device.location"], "1 Main Street");

    // The printer plugged into the switch, on the list with the port it is on.
    let endpoint = sqlx::query(
        r#"SELECT "ipAddress", "attachedNetworkDeviceId", "attachedPortName", "vlanId"
           FROM "NetworkEndpoint" WHERE "projectId" = $1 AND "macAddress" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(site.project)
    .bind(PRINTER_MAC)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        endpoint
            .try_get::<Option<String>, _>("ipAddress")?
            .as_deref(),
        Some("10.0.0.9")
    );
    assert_eq!(
        endpoint.try_get::<Option<Uuid>, _>("attachedNetworkDeviceId")?,
        Some(site.switch)
    );
    assert_eq!(
        endpoint
            .try_get::<Option<String>, _>("attachedPortName")?
            .as_deref(),
        Some("Port 7")
    );
    assert_eq!(endpoint.try_get::<Option<i32>, _>("vlanId")?, Some(20));

    // What the read did, where the next one carries on and when, on the connection.
    let row = sqlx::query(
        r#"SELECT "lastError", "lastSuccessfulPullAt", "nextPullAt", "lastPullResult", "pullState"
           FROM "NetworkControllerConnection" WHERE "_id" = $1"#,
    )
    .bind(site.connection)
    .fetch_one(&pool)
    .await?;
    assert_eq!(row.try_get::<Option<String>, _>("lastError")?, None);
    let at = |column: &str| -> Result<Option<i64>, AnyError> {
        Ok(row
            .try_get::<Option<DateTime<Utc>>, _>(column)?
            .map(|at| at.timestamp()))
    };
    assert_eq!(at("lastSuccessfulPullAt")?, Some(now.timestamp()));
    let next = at("nextPullAt")?.ok_or("the next read is due")?;
    assert!(next > now.timestamp(), "{next}");
    let result: Value = row.try_get("lastPullResult")?;
    assert!(
        result["status"] == "success" || result["status"] == "partial",
        "{result}"
    );
    assert_eq!(result["organizationName"], "Acme Org");
    let state: Value = row.try_get("pullState")?;
    assert!(state["uplinkCursor"].is_string(), "{state}");
    Ok(())
}

#[tokio::test]
async fn a_key_meraki_refuses_is_said_on_the_connection() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) = ou_testkit::or_skip!(traffic_store().await?);
    let site = site(&db).await?;
    let (meraki, origin) = serve(true).await?;
    let env = EnvSource::default();
    let now = Utc::now();
    let reader = ControllerReader {
        pool: &pool,
        clickhouse: Some(&clickhouse),
        env: &env,
        meraki: Some(MerakiEndpoint::fixed(&origin)),
    };

    let ReadOutcome::Ran(summary) = reader.run(site.connection, now).await? else {
        return Err("the read ran".into());
    };
    assert_eq!(summary.status.as_str(), "failed");
    assert_eq!(meraki.requests.lock().len(), 1);

    let row = sqlx::query(
        r#"SELECT "lastError", "lastSuccessfulPullAt", "nextPullAt", "lastPullResult"
           FROM "NetworkControllerConnection" WHERE "_id" = $1"#,
    )
    .bind(site.connection)
    .fetch_one(&pool)
    .await?;
    let error: String = row
        .try_get::<Option<String>, _>("lastError")?
        .ok_or("the refusal is said")?;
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

    // Nothing was stored.
    let rows: Vec<Value> = clickhouse
        .query_json_rows::<Value>(&format!(
            "SELECT toString(count()) AS n FROM NetworkTrafficUsageV1 WHERE projectId = '{}'",
            site.project
        ))
        .await?;
    assert_eq!(rows.first().map(|row| row["n"].clone()), Some(json!("0")));
    Ok(())
}
