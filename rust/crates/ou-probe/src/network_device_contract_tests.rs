//! What a server hands out for network devices, read by the probe word for word: the recorded
//! answers of release 18.8.0 on Node, which `ou-ingest` holds the answers of this server against.

use super::*;
use crate::monitors::snmp::{compare_oid_str, SnmpValue, SnmpVarbind, SnmpVersion};
use crate::test_support::{joined, loopback_ssrf_policy, spawn_mock_snmp_walk_agent};
use crate::wire::SnmpSecurityLevel;
use ou_config::EnvSource;

const HANDED_OUT: &str =
    include_str!("../../ou-ingest/tests/fixtures/node_network_device_work.json");

/// What Node's servers make of SNMP tables, and what its probe sends for those it is handed.
const TABLES: &str = include_str!("../../ou-monitor/tests/fixtures/node_snmp_tables.json");

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// The answers to a probe that can do everything.
fn answers() -> Result<Value, serde_json::Error> {
    let recorded: Value = serde_json::from_str(HANDED_OUT)?;
    Ok(recorded["answers"][0].clone())
}

/// The recorded walk of the device with this number.
fn walk_of(answers: &Value, device: &str) -> Option<Value> {
    let jobs = answers["diagnostics"].as_array()?;
    let is_of_device = |job: &&Value| {
        job["diagnosticType"] == "SNMP Walk"
            && job["networkDeviceId"]
                .as_str()
                .is_some_and(|id| id.ends_with(device))
    };
    jobs.iter().find(is_of_device).cloned()
}

#[tokio::test]
async fn a_walk_a_server_hands_out_reads_the_device() -> TestResult {
    let text = |oid: &str, text: &str| SnmpVarbind {
        oid: oid.to_string(),
        value: SnmpValue::OctetString(text.as_bytes().to_vec()),
    };
    let tree = vec![
        text("1.3.6.1.2.1.1.1.0", "Example OS 1.2"),
        text("1.3.6.1.2.1.1.5.0", "edge-1"),
        text("1.3.6.1.2.1.1.6.0", "Berlin"),
        text("1.3.6.1.2.1.31.1.1.1.18.1", "Uplink"),
    ];
    let (agent, serving, stop) = spawn_mock_snmp_walk_agent(tree).await?;
    let config = ProbeConfig::from_env(
        &EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("PROBE_ID", "a-probe"),
            ("PROBE_KEY", "a-strong-random-key-for-a-probe"),
        ]),
        None,
    )?;
    let executor = MonitorExecutor::from_config(&config).with_ssrf_policy(loopback_ssrf_policy());
    let answers = answers()?;

    // Over v2c from an OID on, and over v1 the whole tree. Only the address is another one.
    for (device, values) in [
        ("001", vec!["edge-1", "Berlin"]),
        ("003", vec!["Example OS 1.2", "edge-1", "Berlin", "Uplink"]),
    ] {
        let mut job = walk_of(&answers, device).ok_or("a walk of the device")?;
        job["hostname"] = json!("127.0.0.1");
        job["snmpMonitor"]["hostname"] = json!("127.0.0.1");
        job["snmpMonitor"]["port"] = json!(agent.port());
        let report = run_network_device_diagnostic(&executor, &job)
            .await
            .ok_or("a report")?;
        assert_eq!(report["networkDeviceDiagnosticId"], job["id"]);
        assert_eq!(report["status"], "Completed", "{report}");
        let walk = &report["snmpWalkResult"];
        assert_eq!(walk["stopReason"], "complete", "{report}");
        let rows = walk["rows"].as_array().ok_or("rows")?;
        let read: Vec<&Value> = rows.iter().map(|row| &row["value"]).collect();
        assert_eq!(read, values, "device {device}");
    }
    let _ = stop.send(());
    joined(serving).await?;
    Ok(())
}

#[test]
fn a_device_a_server_hands_out_is_read_as_it_is_configured() -> TestResult {
    let answers = answers()?;
    let handed_out = answers["devices"].as_array().ok_or("devices")?;
    let batch = DevicePollBatch::from_json(&answers, 250);
    assert_eq!(batch.devices.len(), handed_out.len());
    for (device, handed_out) in batch.devices.iter().zip(handed_out) {
        let config = device.snmp_monitor.as_ref().map(SnmpPollConfig::from_json);
        let mode = resolve_poll_mode(device, config.as_ref());
        assert_eq!(handed_out["pollMode"], mode);
        let Some(config) = config else { continue };
        assert_eq!(
            handed_out["snmpMonitor"]["snmpVersion"],
            config.version_str()
        );
        assert_eq!(config.config_error, None);
    }

    // One that is read over SNMPv3 in a context.
    let walk = walk_of(&answers, "002").ok_or("a walk of the device")?;
    let config = SnmpPollConfig::from_json(&walk["snmpMonitor"]);
    assert_eq!(config.version, SnmpVersion::V3);
    let user = config.v3_auth.ok_or("a user")?;
    assert_eq!(user.security_level, SnmpSecurityLevel::AuthPriv);
    assert_eq!(user.username, "netops");
    assert_eq!(user.context_name, "VF:20");
    Ok(())
}

/// The names of a table's rows among them that a probe reads by index, and a table cut short.
#[tokio::test]
async fn tables_a_server_hands_out_are_walked_as_nodes_probe_walks_them() -> TestResult {
    let recorded: Value = serde_json::from_str(TABLES)?;
    let recorded = &recorded["probe"];
    let device = recorded["device"].as_array().ok_or("a device")?;
    let mut tree: Vec<SnmpVarbind> = device
        .iter()
        .filter_map(|varbind| {
            let number = varbind[2].as_u64();
            let value = match varbind[1].as_str()? {
                "Integer" => SnmpValue::Integer(i64::try_from(number?).ok()?),
                "Gauge32" => SnmpValue::Gauge32(u32::try_from(number?).ok()?),
                _ => SnmpValue::OctetString(varbind[2].as_str()?.as_bytes().to_vec()),
            };
            Some(SnmpVarbind {
                oid: varbind[0].as_str()?.to_string(),
                value,
            })
        })
        .collect();
    assert_eq!(tree.len(), device.len());
    tree.sort_by(|a, b| compare_oid_str(&a.oid, &b.oid));
    let (agent, serving, stop) = spawn_mock_snmp_walk_agent(tree).await?;
    let config = SnmpPollConfig::from_json(&json!({
        "snmpVersion": "2c", "hostname": "127.0.0.1", "port": agent.port(),
        "communityString": "public", "tables": recorded["tables"],
        "oids": [{ "oid": "1.3.6.1.4.1.99999.1.1.4.2" }],
    }));

    let sent = serde_json::to_value(poll_snmp_monitor(&config).await)?;
    let by_index = |table: &Value| {
        let rows = table["rows"].as_array().into_iter().flatten();
        let rows: std::collections::BTreeMap<String, Value> = rows
            .map(|row| (row["index"].to_string(), row["values"].clone()))
            .collect();
        (table["key"].clone(), table["isTruncated"].clone(), rows)
    };
    let tables = |results: &Value| -> Vec<_> {
        let results = results.as_array().into_iter().flatten();
        results.map(by_index).collect()
    };
    assert_eq!(
        tables(&sent["tableResults"]),
        tables(&recorded["tableResults"])
    );
    let _ = stop.send(());
    joined(serving).await?;
    Ok(())
}
