//! What a probe is handed for network devices, held against what the server of release 18.8.0 on
//! Node answered for the same rows: the devices to poll, the diagnostics to run and the steps of
//! Network Device monitors. A server is upgraded before its probes, so a probe of release 18 has
//! to find in these answers what it found before.

use crate::probe_work_claims_on_postgres::{
    insert_probe, insert_project, post_json, setup_pg, test_secret, TestResult,
};
use axum::http::StatusCode;
use axum::Router;
use chrono::{Duration, Utc};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_ingest::probe_work::{DevicePollCapabilities, PgProbeWorkStore};
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::network_device_hydration::hydrate_network_device_monitors;
use ou_wire::SERDE_JSON_KEY;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::BTreeMap;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

/// Made-up rows and what Node's own handlers answered for them, to three probes: one of 18.8.0,
/// one from before SNMPv3 contexts and one from before a probe could ping a device or walk one.
const NODE_WORK: &str = include_str!("../fixtures/node_network_device_work.json");

/// What a device and a diagnostic name of their project.
const NAMED_BY_A_DEVICE: [&str; 2] = ["snmpCredentialProfileId", "oidTemplateId"];
const NAMED_BY_A_DIAGNOSTIC: &str = "networkDeviceId";

/// The recorded rows in a database, all assigned to one probe.
struct NetworkOfDevices {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    router: Router,
    probe_id: Uuid,
    probe_key: String,
    node: Value,
}

impl NetworkOfDevices {
    async fn open() -> Result<Option<Self>, Box<dyn Error + Send + Sync>> {
        let Some((database, pool, _state, _jobs, router)) = setup_pg().await? else {
            return Ok(None);
        };
        let node: Value = serde_json::from_str(NODE_WORK)?;
        let probe_key = format!("pk-{}", Uuid::new_v4());
        let probe_id = insert_probe(&pool, None, &probe_key, true).await?;
        // Saved as the API saves them, so that their secrets are encrypted.
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: test_secret(),
                ..PgServiceConfig::default()
            },
        );
        for (table, rows) in [
            ("Project", "projects"),
            ("NetworkSnmpCredentialProfile", "profiles"),
            ("NetworkSite", "sites"),
            ("NetworkDeviceOidTemplate", "templates"),
            ("NetworkDevice", "devices"),
            ("NetworkDeviceDiagnostic", "diagnostics"),
        ] {
            let table = find_table(table).ok_or(table)?;
            for row in node[rows].as_array().ok_or(rows)? {
                let mut row = row.as_object().cloned().ok_or(rows)?;
                if matches!(rows, "devices" | "diagnostics") {
                    row.insert("probeId".to_string(), json!(probe_id.to_string()));
                }
                if rows == "devices" {
                    row.retain(|column, _| !NAMED_BY_A_DEVICE.contains(&column.as_str()));
                }
                if rows == "diagnostics" {
                    let of_the_project = node["devices"][0]["_id"].clone();
                    row.insert(NAMED_BY_A_DIAGNOSTIC.to_string(), of_the_project);
                }
                service
                    .create(table, row, &InteractionProps::root(), Vec::new())
                    .await?;
            }
        }
        // What names a record of another project is refused today. These are from before it was.
        for device in node["devices"].as_array().ok_or("devices")? {
            let [profile, template] = NAMED_BY_A_DEVICE.map(|column| device[column].as_str());
            sqlx::query(
                r#"UPDATE "NetworkDevice"
                   SET "snmpCredentialProfileId" = $2::uuid, "oidTemplateId" = $3::uuid
                   WHERE "_id" = $1::uuid"#,
            )
            .bind(device["_id"].as_str())
            .bind(profile)
            .bind(template)
            .execute(&pool)
            .await?;
        }
        for diagnostic in node["diagnostics"].as_array().ok_or("diagnostics")? {
            sqlx::query(
                r#"UPDATE "NetworkDeviceDiagnostic" SET "networkDeviceId" = $2::uuid
                   WHERE "_id" = $1::uuid"#,
            )
            .bind(diagnostic["_id"].as_str())
            .bind(diagnostic[NAMED_BY_A_DIAGNOSTIC].as_str())
            .execute(&pool)
            .await?;
        }
        Ok(Some(Self {
            _database: database,
            pool,
            router,
            probe_id,
            probe_key,
            node,
        }))
    }

    /// Makes every device due and every diagnostic wait for its probe again.
    async fn all_due(&self) -> TestResult {
        sqlx::query(r#"UPDATE "NetworkDevice" SET "nextPollAt" = now() - interval '1 minute'"#)
            .execute(&self.pool)
            .await?;
        sqlx::query(
            r#"UPDATE "NetworkDeviceDiagnostic" SET "status" = 'Pending', "statusMessage" = NULL"#,
        )
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// What a probe that declares `capabilities` is answered.
    async fn asked_for(
        &self,
        path: &str,
        capabilities: &Value,
    ) -> Result<Value, Box<dyn Error + Send + Sync>> {
        let body = json!({
            "probeId": self.probe_id.to_string(),
            "probeKey": self.probe_key,
            "limit": 250,
            "probeCapabilities": capabilities,
        });
        let (status, answer) = post_json(&self.router, path, body).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {answer}");
        Ok(answer)
    }

    /// Why each diagnostic that was not handed out failed, by its id.
    async fn failed_diagnostics(&self) -> Result<BTreeMap<String, Value>, sqlx::Error> {
        let failed: Vec<(Uuid, Option<String>)> = sqlx::query_as(
            r#"SELECT "_id", "statusMessage" FROM "NetworkDeviceDiagnostic" WHERE "status" = 'Failed'"#,
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(failed
            .into_iter()
            .map(|(id, reason)| (id.to_string(), json!(reason)))
            .collect())
    }

    /// The device of an answer, with the words that say what it is a case of.
    fn case_of(&self, id: &str) -> String {
        format!("{id}: {}", self.node["cases"][id])
    }
}

/// The entries of a list by their id.
fn by_id(list: &Value, id: &str) -> Result<BTreeMap<String, Value>, Box<dyn Error + Send + Sync>> {
    list.as_array()
        .ok_or("a list")?
        .iter()
        .map(|entry| {
            let id = entry[id].as_str().ok_or("an id")?.to_string();
            Ok((id, entry.clone()))
        })
        .collect()
}

#[tokio::test]
async fn a_probe_of_any_release_is_handed_what_nodes_server_handed_it() -> TestResult {
    let Some(network) = NetworkOfDevices::open().await? else {
        return Ok(());
    };
    for node in network.node["answers"].as_array().ok_or("answers")? {
        let (probe, capabilities) = (&node["probe"], &node["probeCapabilities"]);
        network.all_due().await?;

        let answer = network
            .asked_for("/probe/network-device/list", capabilities)
            .await?;
        let handed = by_id(&answer["devices"], "networkDeviceId")?;
        let expected = by_id(&node["devices"], "networkDeviceId")?;
        for id in handed.keys().chain(expected.keys()) {
            let case = network.case_of(id);
            assert_eq!(handed.get(id), expected.get(id), "probe {probe}, {case}");
        }

        let answer = network
            .asked_for("/probe/network-device-diagnostic/list", capabilities)
            .await?;
        let handed = by_id(&answer["diagnostics"], "id")?;
        let expected = by_id(&node["diagnostics"], "id")?;
        assert_eq!(handed, expected, "probe {probe}");
        // The others are settled at once, with the reason the person who asked is shown.
        let failed: Map<String, Value> = network.failed_diagnostics().await?.into_iter().collect();
        assert_eq!(
            Value::Object(failed),
            node["failedDiagnostics"],
            "probe {probe}"
        );
    }

    // The steps of a Network Device monitor, which `/monitor/list` hands out: as Node's server
    // made them, before it lost a device's SNMPv3 context writing them as JSON.
    let mut monitors = [json!({
        "monitorType": network.node["monitor"]["monitorType"],
        "projectId": network.node["monitor"]["projectId"],
        "monitorSteps": {
            "_type": "MonitorSteps",
            "value": { "monitorStepsInstanceArray": network.node["monitor"]["steps"] },
        },
    })];
    let secrets = KeySecrets::new(test_secret(), None);
    hydrate_network_device_monitors(&network.pool, &secrets, &mut monitors).await?;
    let steps = &monitors[0]["monitorSteps"]["value"]["monitorStepsInstanceArray"];
    for step in steps.as_array().ok_or("steps")? {
        let id = step["value"]["id"].as_str().ok_or("an id")?;
        assert_eq!(
            step["value"]["snmpMonitor"], network.node["snmpMonitorsOfSteps"][id],
            "step {id}"
        );
    }
    Ok(())
}

/// The port a poll of each of `devices` is made on, a walk that somebody started and the step of a
/// Network Device monitor, in this order.
async fn ports_of(
    network: &NetworkOfDevices,
    devices: [&str; 3],
) -> Result<[[Value; 3]; 3], Box<dyn Error + Send + Sync>> {
    let capabilities = &network.node["answers"][0]["probeCapabilities"];
    network.all_due().await?;
    let polls = network
        .asked_for("/probe/network-device/list", capabilities)
        .await?;
    let polls = by_id(&polls["devices"], "networkDeviceId")?;
    let mut diagnostics = network
        .asked_for("/probe/network-device-diagnostic/list", capabilities)
        .await?;
    let walks: Vec<Value> = diagnostics["diagnostics"]
        .as_array_mut()
        .ok_or("diagnostics")?
        .drain(..)
        .filter(|job| job["snmpMonitor"].is_object())
        .collect();
    let walks = by_id(&json!(walks), "networkDeviceId")?;
    let mut monitors = [json!({
        "monitorType": "Network Device",
        "projectId": network.node["monitor"]["projectId"],
        "monitorSteps": { "value": { "monitorStepsInstanceArray": devices.map(|device| {
            json!({ "value": { "networkDeviceMonitor": { "networkDeviceId": device } } })
        }) } },
    })];
    let secrets = KeySecrets::new(test_secret(), None);
    hydrate_network_device_monitors(&network.pool, &secrets, &mut monitors).await?;
    let steps = &monitors[0]["monitorSteps"]["value"]["monitorStepsInstanceArray"];

    let port = |of: &Value| of["snmpMonitor"]["port"].clone();
    Ok([
        devices.map(|device| polls.get(device).map_or(Value::Null, port)),
        devices.map(|device| walks.get(device).map_or(Value::Null, port)),
        [0, 1, 2].map(|step| port(&steps[step]["value"])),
    ])
}

/// The port is the device's, like its address and its SNMPv3 context. That of a credential
/// profile is for the devices that have none of their own.
#[tokio::test]
async fn a_device_is_read_on_its_own_port_whichever_credentials_it_is_read_with() -> TestResult {
    let Some(network) = NetworkOfDevices::open().await? else {
        return Ok(());
    };
    // Its own credentials, those of the profile it names and those of its site's.
    let devices = [
        "e0000000-0000-4000-8000-000000000002",
        "e0000000-0000-4000-8000-000000000004",
        "e0000000-0000-4000-8000-000000000005",
    ];
    sqlx::query(
        r#"UPDATE "NetworkSnmpCredentialProfile" SET "snmpPort" = 2161
           WHERE "_id" IN (SELECT s."snmpCredentialProfileId" FROM "NetworkSite" s
                           JOIN "NetworkDevice" d ON d."siteId" = s."_id"
                           WHERE d."_id" = $1::uuid)"#,
    )
    .bind(devices[2])
    .execute(&network.pool)
    .await?;
    let of_the_credentials = [161, 1161, 2161].map(|port| json!(port));
    assert_eq!(
        ports_of(&network, devices).await?,
        [(); 3].map(|()| of_the_credentials.clone())
    );

    sqlx::query(r#"UPDATE "NetworkDevice" SET "snmpPort" = 3161"#)
        .execute(&network.pool)
        .await?;
    assert_eq!(
        ports_of(&network, devices).await?,
        [(); 3].map(|()| [(); 3].map(|()| json!(3161)))
    );
    Ok(())
}

/// Reading what a device inherits its credentials from can fail. A walk of such a device says so
/// to the person who asked for it, and it is not polled without them, which would report it as
/// failing. Whatever has its own credentials goes on.
#[tokio::test]
async fn credentials_that_cannot_be_read_hold_back_only_what_needs_them() -> TestResult {
    let Some(network) = NetworkOfDevices::open().await? else {
        return Ok(());
    };
    let node = &network.node["answers"][0];
    let capabilities = &node["probeCapabilities"];
    network.all_due().await?;
    sqlx::query(r#"ALTER TABLE "NetworkSnmpCredentialProfile" RENAME TO "Unreadable""#)
        .execute(&network.pool)
        .await?;

    let row_of = |id: &str| {
        let rows = network.node["devices"].as_array()?;
        rows.iter().find(|row| row["_id"] == id)
    };
    // Whether a profile, the device's or its site's, is needed to read the device.
    let inherits = |id: &str| {
        row_of(id).is_some_and(|row| {
            let has_none = row["snmpCommunityString"].is_null()
                && row["snmpV3Username"].is_null()
                && row["snmpV3Auth"].is_null();
            has_none && !(row["snmpCredentialProfileId"].is_null() && row["siteId"].is_null())
        })
    };

    let answer = network
        .asked_for("/probe/network-device/list", capabilities)
        .await?;
    let handed = by_id(&answer["devices"], "networkDeviceId")?;
    let expected: BTreeMap<String, Value> = by_id(&node["devices"], "networkDeviceId")?
        .into_iter()
        .filter(|(id, _)| !inherits(id))
        .collect();
    assert_eq!(handed, expected);
    assert!(handed.len() < node["devices"].as_array().map_or(0, Vec::len));

    let answer = network
        .asked_for("/probe/network-device-diagnostic/list", capabilities)
        .await?;
    let handed = by_id(&answer["diagnostics"], "id")?;
    let (unreadable, expected): (BTreeMap<_, _>, BTreeMap<_, _>) =
        by_id(&node["diagnostics"], "id")?
            .into_iter()
            .partition(|(_, job)| job["networkDeviceId"].as_str().is_some_and(inherits));
    assert_eq!(handed, expected);
    assert_eq!(unreadable.len(), 2, "{unreadable:?}");
    let failed = network.failed_diagnostics().await?;
    for id in unreadable.keys() {
        assert_eq!(
            failed[id],
            "This device's SNMP credential profile could not be read just now. Try the walk again in a moment."
        );
    }
    Ok(())
}

/// One of the instance's probes polls the devices of several projects. What one project has saved
/// of a device, or of a template, keeps no device of another from its poll.
#[tokio::test]
async fn a_device_that_cannot_be_read_keeps_no_other_from_its_poll() -> TestResult {
    let Some((_database, pool, ..)) = setup_pg().await? else {
        return Ok(());
    };
    let probe = insert_probe(&pool, None, "key", true).await?;
    let now = Utc::now();
    let saved = |beside: &str| format!(r#"[{{ "oid": "1.3.6.1.2.1.1.3.0", {beside} }}]"#);
    let named = saved(&format!(r#""{SERDE_JSON_KEY}": 5"#));
    let too_large = saved(r#""note": 1e400"#);
    let login = format!(r#"{{ "username": "reader", "{SERDE_JSON_KEY}": 5 }}"#);
    let mut devices = Vec::new();
    for (oids, of_template, login, is_polled) in [
        (Some(named.clone()), None, None, true),
        (None, Some(named), None, true),
        (None, None, Some(login), true),
        (Some(too_large.clone()), None, None, false),
        (None, Some(too_large), None, false),
        (None, None, None, true),
    ] {
        let project = insert_project(&pool).await?;
        let device: Uuid = sqlx::query_scalar(
            r#"WITH "template" AS (
                 INSERT INTO "NetworkDeviceOidTemplate" ("version", "projectId", "name", "slug",
                     "oids")
                 SELECT 1, $1, 'Uptime', 'uptime', $5::jsonb WHERE $5 IS NOT NULL
                 RETURNING "_id"
               )
               INSERT INTO "NetworkDevice" ("version", "projectId", "probeId", "name", "slug",
                   "hostname", "nextPollAt", "snmpVersion", "snmpCommunityString", "snmpOids",
                   "oidTemplateId", "snmpV3Auth")
               VALUES (1, $1, $2, 'Switch', gen_random_uuid()::text, '10.20.0.1', $3,
                   CASE WHEN $6 IS NULL THEN 'v2c' ELSE 'v3' END, 'read', $4::jsonb,
                   (SELECT "_id" FROM "template"), $6::jsonb)
               RETURNING "_id""#,
        )
        .bind(project)
        .bind(probe)
        .bind(now)
        .bind(oids)
        .bind(of_template)
        .bind(login)
        .fetch_one(&pool)
        .await?;
        if is_polled {
            devices.push(device.to_string());
        }
    }
    let work = PgProbeWorkStore::new(pool, KeySecrets::new(test_secret(), None));
    let can = DevicePollCapabilities {
        pings_devices: true,
        reads_snmp_v3_contexts: true,
    };
    let claimed = work
        .claim_network_devices(&probe.to_string(), 100, can, now)
        .await?;
    // A probe of any release reads what it is handed.
    let handed_out: Value = serde_json::from_str(&json!(claimed.devices).to_string())?;
    let handed_out = by_id(&handed_out, "networkDeviceId")?;
    devices.sort();
    assert_eq!(handed_out.into_keys().collect::<Vec<_>>(), devices);
    Ok(())
}

/// Issue #17612: a probe asks once a minute, give or take a moment. It is handed a device at each
/// of the device's minutes, not at every other.
#[tokio::test]
async fn a_device_is_due_each_time_its_probe_asks_after_an_interval() -> TestResult {
    let Some((_database, pool, ..)) = setup_pg().await? else {
        return Ok(());
    };
    let project = insert_project(&pool).await?;
    let probe = insert_probe(&pool, Some(project), "key", false).await?;
    let asked_first = Utc::now();
    let mut devices = Vec::new();
    for interval in [Some(1), Some(5), None, Some(0)] {
        let device: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "NetworkDevice" ("version", "projectId", "probeId", "name", "slug",
                   "hostname", "nextPollAt", "pollingIntervalInMinutes")
               VALUES (1, $1, $2, 'Switch', gen_random_uuid()::text, '10.20.0.1', $3, $4)
               RETURNING "_id""#,
        )
        .bind(project)
        .bind(probe)
        .bind(asked_first)
        .bind(interval)
        .fetch_one(&pool)
        .await?;
        devices.push((device, if interval == Some(1) { 1 } else { 5 }));
    }
    let work = PgProbeWorkStore::new(pool, KeySecrets::new(test_secret(), None));
    let can = DevicePollCapabilities {
        pings_devices: true,
        reads_snmp_v3_contexts: true,
    };
    for minute in 0..=10 {
        let late = Duration::milliseconds(if minute % 2 == 0 { 200 } else { -200 });
        let asks_at = asked_first + Duration::minutes(minute) + late;
        let handed_out = work
            .claim_network_devices(&probe.to_string(), 100, can, asks_at)
            .await?;
        let handed_out = by_id(&json!(handed_out.devices), "networkDeviceId")?;
        for (device, every) in &devices {
            assert_eq!(
                handed_out.contains_key(&device.to_string()),
                minute % every == 0,
                "minute {minute}, every {every}"
            );
        }
    }
    Ok(())
}
