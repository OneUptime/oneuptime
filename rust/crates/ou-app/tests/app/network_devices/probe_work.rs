//! What a probe is told of the work that waits for it (`POST /probe/pending-work`): a probe with
//! nothing to do asks for each kind of work every five minutes only, unless it is told.

use super::Network;
use crate::support::{on_a_stack_of_its_own, post_json, TestResult};
use ou_db_pg::metadata::find_table;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use uuid::Uuid;

/// The probe's own code: its `as_str` names each kind of work that it can be told of.
const PROBES_CODE: &str = include_str!("../../../../ou-probe/src/pending_work.rs");

impl Network {
    /// A probe of the project that was told nothing yet.
    async fn idle_probe(&self) -> TestResult<Value> {
        let (probe, key) = (Uuid::new_v4(), format!("key-{}", Uuid::new_v4()));
        sqlx::query(
            r#"INSERT INTO "Probe"
                 ("_id", "version", "projectId", "key", "name", "slug", "probeVersion", "isGlobalProbe")
               VALUES ($1, 1, $2, $3, 'Idle', $1::text, '18.8.0', FALSE)"#,
        )
        .bind(probe)
        .bind(self.project)
        .bind(&key)
        .execute(self.pool())
        .await?;
        Ok(json!({ "probeId": probe, "probeKey": key }))
    }

    /// The kinds of work that the server tells `probe` of.
    async fn work_for(&self, probe: &Value) -> TestResult<BTreeSet<String>> {
        let path = "/probe-ingest/probe/pending-work";
        let answer = post_json(&self.routes, path, probe, &[]).await?;
        assert_eq!(answer.status, 200, "{}", answer.body);
        let answer: Value = serde_json::from_str(&answer.body)?;
        let kinds = answer["pendingWork"].as_object().into_iter().flatten();
        Ok(kinds
            .filter(|(_, is_waiting)| **is_waiting == json!(true))
            .map(|(kind, _)| kind.clone())
            .collect())
    }

    /// Writes columns of a device without what follows from a write.
    async fn set(&self, device: Uuid, columns: Value) -> TestResult {
        let columns = columns.as_object().cloned().ok_or("no columns")?;
        let table = find_table("NetworkDevice").ok_or("no devices")?;
        let service = self.composition.database.service();
        service
            .update_columns_by_id_without_hooks(table, device, columns)
            .await?;
        Ok(())
    }
}

fn kinds<const COUNT: usize>(kinds: [&str; COUNT]) -> BTreeSet<String> {
    kinds.map(str::to_string).into()
}

#[test]
fn a_probe_is_told_of_a_device_that_waits_for_it() -> TestResult {
    on_a_stack_of_its_own(|| async {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let probe = network.idle_probe().await?;
        let id = probe["probeId"].clone();
        network
            .device("10.60.0.1", json!({ "probeId": id }))
            .await?;
        assert_eq!(
            network.work_for(&probe).await?,
            kinds(["networkDevices"]),
            "a new device"
        );

        for (address, what, on_the_probe, change, is_told) in [
            ("10.60.0.2", "moved to it", false, json!({}), true),
            (
                "10.60.0.3",
                "at another address",
                true,
                json!({ "hostname": "10.60.1.3" }),
                true,
            ),
            (
                "10.60.0.4",
                "polled again",
                true,
                json!({ "isPollingEnabled": true }),
                true,
            ),
            (
                "10.60.0.5",
                "no more a monitor's",
                true,
                json!({ "monitoringMethod": "Probe" }),
                true,
            ),
            (
                "10.60.0.6",
                "polled no more",
                true,
                json!({ "isPollingEnabled": false }),
                false,
            ),
            ("10.60.0.7", "named", true, json!({ "name": "Core" }), false),
        ] {
            let device = network.device(address, json!({})).await?;
            let probe = network.idle_probe().await?;
            let id = probe["probeId"].clone();
            let mut change = change;
            if on_the_probe {
                let before = match what {
                    "polled again" => json!({ "probeId": id, "isPollingEnabled": false }),
                    "no more a monitor's" => json!({
                        "probeId": id, "isPollingEnabled": false, "monitoringMethod": "Monitor",
                    }),
                    _ => json!({ "probeId": id }),
                };
                network.set(device, before).await?;
            } else {
                change["probeId"] = id;
            }
            assert_eq!(network.work_for(&probe).await?, kinds([]), "{what}: before");
            network.update("NetworkDevice", &[device], change).await?;
            let told = if is_told {
                kinds(["networkDevices"])
            } else {
                kinds([])
            };
            assert_eq!(network.work_for(&probe).await?, told, "{what}");
        }
        Ok(())
    })
}

/// Each kind of work that a probe can be told of, given to one probe as a person gives it.
#[test]
fn a_probe_is_told_of_every_kind_of_work() -> TestResult {
    let names = PROBES_CODE
        .split_once("pub const fn as_str(self)")
        .and_then(|(_, code)| code.split_once("\n    }\n"))
        .ok_or("the probe's names of its work")?
        .0;
    let every_kind: BTreeSet<String> = names
        .split('"')
        .skip(1)
        .step_by(2)
        .map(str::to_string)
        .collect();
    assert!(every_kind.contains("networkDevices"), "{every_kind:?}");

    on_a_stack_of_its_own(move || async move {
        let Some(network) = Network::open().await? else {
            return Ok(());
        };
        let probe = network.idle_probe().await?;
        let id = probe["probeId"].clone();
        sqlx::query(r#"UPDATE "Probe" SET "packetCaptureCapability" = $2 WHERE "_id" = $1::uuid"#)
            .bind(id.as_str())
            .bind(json!({
                "isEnabled": true, "isToolAvailable": true, "interfaces": [{ "name": "eth0" }],
                "limits": { "maxDurationInSeconds": 600 },
            }))
            .execute(network.pool())
            .await?;

        let is_online = json!({ "checkOn": "Is Online", "filterType": "True" });
        let step =
            json!({ "monitorDestination": { "_type": "URL", "value": "https://example.com" } });
        let steps = network.steps("Up", step, is_online, json!({})).await?;
        let website = json!({ "name": "Shop", "monitorType": "Website", "monitorSteps": steps });
        let website = network.create("Monitor", website).await?;
        let device = network
            .device("10.60.0.1", json!({ "probeId": id }))
            .await?;
        let login = json!({
            "name": "Linux", "protocol": "SSH", "username": "ops", "sshPrivateKey": "a-key",
        });
        let login = network.create("HostCredentialProfile", login).await?;
        for (table, record) in [
            (
                "MonitorProbe",
                json!({ "monitorId": website, "probeId": id, "isEnabled": true }),
            ),
            (
                "MonitorTest",
                json!({ "monitorType": "Website", "monitorSteps": steps, "probeId": id }),
            ),
            (
                "NetworkDeviceDiagnostic",
                json!({ "networkDeviceId": device, "diagnosticType": "Ping" }),
            ),
            (
                "NetworkDeviceDiscoveryScan",
                json!({
                    "name": "Office", "cidr": "10.60.0.0/29", "isSnmpEnabled": false, "probeId": id,
                }),
            ),
            (
                "PacketCapture",
                json!({ "interfaceName": "eth0", "probeId": id }),
            ),
            (
                "VMwareVCenter",
                json!({
                    "collectionMethod": "Probe", "vcenterUrl": "vcsa.example.com",
                    "vcenterUsername": "oneuptime@vsphere.local", "vcenterPassword": "secret",
                    "collectionProbeId": id,
                }),
            ),
            (
                "XcpNgConnection",
                json!({
                    "name": "Lab", "connectionType": "XenOrchestra", "address": "https://xo.example.com",
                    "openMetricsSecret": "secret", "apiToken": "token", "collectionProbeId": id,
                }),
            ),
            (
                "StorageArrayConnection",
                json!({
                    "address": "unisphere.example.com", "username": "monitor", "password": "secret",
                    "collectionProbeId": id,
                }),
            ),
            (
                "Host",
                json!({
                    "name": "web-01", "collectionMethod": "Probe", "collectionProtocol": "SSH",
                    "collectionAddress": "web-01.internal", "hostCredentialProfileId": login,
                    "collectionProbeId": id,
                }),
            ),
            (
                "DataStore",
                json!({
                    "name": "Orders", "kind": "PostgreSQL", "storeKey": "manual:orders",
                    "scanProbeId": id, "probeConnectionVariable": "ORDERS_DB",
                }),
            ),
        ] {
            let created = network.create(table, record).await;
            created.map_err(|error| format!("{table}: {error}"))?;
        }
        // A cloud's checks are its probe's as soon as the cloud is.
        let cloud = network
            .create(
                "OpenStackCloud",
                json!({
                    "name": "Lab", "collectionMethod": "Probe",
                    "authUrl": "https://keystone.example.com:5000/v3",
                    "applicationCredentialId": "app-id", "credentialSecret": "app-secret",
                    "collectionRegions": ["RegionOne"],
                    "collectionProbeId": network.probe["probeId"],
                }),
            )
            .await?;
        let moved = json!({ "collectionProbeId": id, "credentialSecret": "app-secret" });
        network.update("OpenStackCloud", &[cloud], moved).await?;

        let told = network.work_for(&probe).await?;
        let forgotten: Vec<&String> = every_kind.difference(&told).collect();
        assert!(
            forgotten.is_empty(),
            "nobody tells a probe of {forgotten:?}"
        );
        Ok(())
    })
}
