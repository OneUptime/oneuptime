//! What a server hands out for network devices, read by the probe word for word: the recorded
//! answers of release 18.8.0 on Node, which `ou-ingest` holds the answers of this server against.

use super::*;
use crate::discovery::{
    build_scan_status_message, sweep_subnet, DiscoverySnmpConfig, SubnetScanParams,
    SubnetScanProgress,
};
use crate::monitors::ping::PingProgram;
use crate::monitors::snmp::{SnmpV3PollAuth, SnmpValue, SnmpVarbind, SnmpVersion};
use crate::test_support::{
    fake_ping, held, joined, loopback_ssrf_policy, spawn_mock_snmp_agent_silent_about,
    spawn_mock_snmp_walk_agent, PING_ANSWERED,
};
use crate::wire::SnmpSecurityLevel;
use ou_config::EnvSource;

const HANDED_OUT: &str =
    include_str!("../../ou-ingest/tests/fixtures/node_network_device_work.json");

/// What Node's servers make of SNMP tables, and what its probe sends for those it is handed.
const TABLES: &str = include_str!("../../ou-monitor/tests/fixtures/node_snmp_tables.json");

/// Devices, and what Node's probe says of the hardware of each in a poll and in a scan.
const DEVICES: &str = include_str!("../../ou-monitor/tests/fixtures/node_device_identity.json");

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// The answers to a probe that can do everything.
fn answers() -> Result<Value, serde_json::Error> {
    let recorded: Value = serde_json::from_str(HANDED_OUT)?;
    Ok(recorded["answers"][0].clone())
}

fn executor() -> Result<MonitorExecutor, Box<dyn std::error::Error + Send + Sync>> {
    let config = ProbeConfig::from_env(
        &EnvSource::from_pairs([
            ("ONEUPTIME_URL", "http://127.0.0.1:1"),
            ("PROBE_ID", "a-probe"),
            ("PROBE_KEY", "a-strong-random-key-for-a-probe"),
        ]),
        None,
    )?;
    Ok(MonitorExecutor::from_config(&config).with_ssrf_policy(loopback_ssrf_policy()))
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
    let executor = executor()?;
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
    let tree = held(&recorded["device"]).ok_or("a device")?;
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

/// A scan of this machine alone, which tries one set of credentials at `port`.
fn scan_of(port: u16, version: SnmpVersion) -> SubnetScanParams {
    SubnetScanParams {
        cidr: "127.0.0.1/32".to_string(),
        is_snmp_enabled: true,
        snmp_configs: vec![DiscoverySnmpConfig {
            id: "a-set".to_string(),
            label: "A set".to_string(),
            version,
            community: "public".to_string(),
            port,
            v3_auth: None,
        }],
        max_concurrency_override: 1,
        snmp_timeout_ms: 500,
        fping_bin: "/nonexistent/fping".to_string(),
        force_ping_unavailable_for_tests: true,
    }
}

#[tokio::test]
async fn a_device_says_of_its_hardware_what_it_says_to_nodes_probe() -> TestResult {
    let recorded: serde_json::Map<String, Value> = serde_json::from_str(DEVICES)?;
    let executor = executor()?;
    let mut devices = 0;
    for (name, recorded) in recorded.iter().filter(|(_, it)| it.is_object()) {
        devices += 1;
        let tree = held(&recorded["holds"]).ok_or("a device")?;
        let (agent, serving, stop) = spawn_mock_snmp_walk_agent(tree).await?;
        let device: DevicePollConfig = serde_json::from_value(json!({
            "networkDeviceId": name, "hostname": "127.0.0.1", "pollMode": "snmp",
            "snmpMonitor": {
                "snmpVersion": "2c", "hostname": "127.0.0.1", "port": agent.port(),
                "communityString": "public", "oids": [], "monitorInterfaces": true,
            },
        }))?;
        // The second poll sends what the first one read.
        for poll in ["read", "kept"] {
            let sent = poll_network_device(&executor, &device).await;
            let sent = serde_json::to_value(sent.ok_or("a report")?)?;
            let said = &recorded["report"]["snmpResponse"];
            assert_eq!(
                sent["snmpResponse"].get("entityInfo"),
                said.get("entityInfo"),
                "{name}, {poll}"
            );
            let ports = |walked: &Value| -> Vec<Value> {
                let ports = walked["interfaces"].as_array().into_iter().flatten();
                ports
                    .map(|port| json!([port["macAddress"], port["interfaceType"]]))
                    .collect()
            };
            assert_eq!(ports(&sent["snmpResponse"]), ports(said), "{name}, {poll}");
        }
        for version in [SnmpVersion::V2c, SnmpVersion::V1] {
            let scan = scan_of(agent.port(), version);
            let found = sweep_subnet(&scan, Arc::default(), |_| {}).await?;
            let host = found.discovered_hosts.first().ok_or("a host")?;
            assert_eq!(
                serde_json::to_value(&host.hardware)?,
                recorded["scan"],
                "{name}"
            );
            // Its report has them beside the host's other values.
            let sent = serde_json::to_value(host)?;
            for (field, value) in recorded["scan"].as_object().into_iter().flatten() {
                assert_eq!(&sent[field], value, "{name}");
            }
        }
        let _ = stop.send(());
        joined(serving).await?;
    }
    assert_eq!(devices, 6);
    Ok(())
}

/// A device that does not answer when it is asked for its table of parts. While the scan waits for
/// that, no report lists the host yet: a rule names what it imports from a report once, by the MAC
/// address for example.
#[tokio::test]
async fn a_host_is_found_though_it_does_not_say_all_of_its_hardware() -> TestResult {
    let recorded: Value = serde_json::from_str(DEVICES)?;
    let tree = held(&recorded["a FortiGate"]["holds"]).ok_or("a device")?;
    let parts = "1.3.6.1.2.1.47";
    let (agent, serving, stop) = spawn_mock_snmp_agent_silent_about(tree, Some(parts)).await?;
    let mut scan = scan_of(agent.port(), SnmpVersion::V2c);
    scan.snmp_timeout_ms = 1_500;
    let mut told = Vec::new();
    let found = sweep_subnet(&scan, Arc::default(), |progress| told.push(progress)).await?;
    assert_eq!(found.responder_count_by_config_id.get("a-set"), Some(&1));
    let host = found.discovered_hosts.first().ok_or("a host")?;
    let counts_it_alone = |report: &SubnetScanProgress| {
        report.snmp_responder_count == 1 && report.discovered_hosts.is_empty()
    };
    assert!(told.iter().any(counts_it_alone), "{told:?}");
    let mut listed = told.iter().flat_map(|report| &report.discovered_hosts);
    assert!(listed.all(|listed| listed.hardware == host.hardware));
    assert_eq!(host.sys_name.as_deref(), Some("fw-branch-12"));
    assert_eq!(
        serde_json::to_value(&host.hardware)?,
        json!({
            "scannedMacAddress": "70:4c:a5:12:34:56",
            // Without its table of parts, its maker's own objects say more.
            "serialNumber": "ANOTHER-SERIAL",
            "firmwareVersion": "v7.2.6,build1575,230926 (GA.F)",
            "softwareVersion": "7.2.6",
        })
    );
    let _ = stop.send(());
    joined(serving).await?;
    Ok(())
}

/// What Node's probe answered to the Ping button of a device, for the same words of `ping`: the
/// device's page reads exactly this (issue #17356). A poll counts the packets as well.
#[tokio::test]
async fn a_ping_says_how_long_the_answers_took_and_how_many_were_lost() -> TestResult {
    let header = "PING 127.0.0.1 (127.0.0.1) 56(84) bytes of data.";
    let some_answered = format!(
        "{header}
64 bytes from 127.0.0.1: icmp_seq=1 ttl=64 time=12.1 ms
64 bytes from 127.0.0.1: icmp_seq=3 ttl=64 time=48.3 ms
64 bytes from 127.0.0.1: icmp_seq=5 ttl=64 time=13.9 ms

--- 127.0.0.1 ping statistics ---
5 packets transmitted, 3 received, 40% packet loss, time 816ms
rtt min/avg/max/mdev = 12.100/24.766/48.300/16.656 ms
"
    );
    let none_answered = format!(
        "{header}

--- 127.0.0.1 ping statistics ---
5 packets transmitted, 0 received, 100% packet loss, time 820ms
"
    );
    for (output, status, expected) in [
        (
            PING_ANSWERED,
            0,
            json!({ "isOnline": true, "failureCause": "", "pingResponse": {
                "packetsSent": 5, "packetsReceived": 5, "packetLossPercent": 0.0,
                "minRoundTripTimeInMs": 0.041, "avgRoundTripTimeInMs": 0.05,
                "maxRoundTripTimeInMs": 0.06, "jitterInMs": 0.01,
            }}),
        ),
        (
            &some_answered,
            0,
            json!({ "isOnline": true, "failureCause": "", "pingResponse": {
                "packetsSent": 5, "packetsReceived": 3, "packetLossPercent": 40.0,
                "minRoundTripTimeInMs": 12.1, "avgRoundTripTimeInMs": 24.766,
                "maxRoundTripTimeInMs": 48.3, "jitterInMs": 16.66,
            }}),
        ),
        (
            &none_answered,
            1,
            json!({
                "isOnline": false,
                "failureCause": "No ICMP echo reply from 127.0.0.1 (5 sent)",
                "pingResponse": {
                    "packetsSent": 5, "packetsReceived": 0, "packetLossPercent": 100.0,
                },
            }),
        ),
        // Without packets the page shows the reason alone.
        (
            "ping: socket: Operation not permitted",
            2,
            json!({
                "isOnline": false,
                "failureCause":
                    "ICMP ping is not usable on this probe: ping: socket: Operation not permitted",
            }),
        ),
    ] {
        let dir = tempfile::tempdir()?;
        fake_ping(dir.path(), "ping", output, status)?;
        let program = PingProgram::in_dir(dir.path(), Duration::from_secs(5));
        let executor = executor()?.with_ping_program(program);
        let job = json!({ "id": "a-ping", "diagnosticType": "Ping", "hostname": "127.0.0.1" });
        let report = run_network_device_diagnostic(&executor, &job)
            .await
            .ok_or("a report")?;
        assert_eq!(report["status"], "Completed", "{report}");
        assert_eq!(report["pingResult"], expected);

        let device = serde_json::from_value(json!({
            "networkDeviceId": "a-device", "hostname": "127.0.0.1", "pollMode": "ping",
        }))?;
        let polled = poll_network_device(&executor, &device)
            .await
            .ok_or("a poll")?;
        let polled = json!(polled.ping_response);
        let packets = &expected["pingResponse"];
        assert_eq!(polled["packetLossPercent"], packets["packetLossPercent"]);
        assert_eq!(polled["avgRttMs"], packets["avgRoundTripTimeInMs"]);
        // It sends two echoes, the button five.
        let of_button = expected["failureCause"].as_str().unwrap_or_default();
        let cause = polled["failureCause"].as_str().unwrap_or_default();
        assert_eq!(cause, of_button.replace("(5 sent)", "(2 sent)"));
    }
    Ok(())
}

/// Issue #17361: a host that does not answer SNMPv3 did not reply with an error.
#[tokio::test]
async fn a_scan_counts_a_host_that_does_not_answer_snmpv3_as_silent() -> TestResult {
    let silent = tokio::net::UdpSocket::bind("127.0.0.1:0").await?;
    let port = silent.local_addr()?.port();
    for level in [
        SnmpSecurityLevel::NoAuthNoPriv,
        SnmpSecurityLevel::AuthNoPriv,
        SnmpSecurityLevel::AuthPriv,
    ] {
        let mut scan = scan_of(port, SnmpVersion::V3);
        scan.snmp_timeout_ms = 100;
        scan.snmp_configs[0].v3_auth = Some(SnmpV3PollAuth {
            security_level: level,
            username: "netops".to_string(),
            auth_protocol: None,
            auth_key: Some("a-password".to_string()),
            priv_protocol: None,
            priv_key: Some("a-password".to_string()),
            context_name: String::new(),
            engine_id: Vec::new(),
        });
        let found = sweep_subnet(&scan, Arc::default(), |_| {}).await?;
        assert_eq!(found.snmp_error_host_count, 0, "{level:?}");
        let said = build_scan_status_message(&found, &scan.snmp_configs);
        let hint = format!("Nothing answered SNMP on port {port}.");
        assert!(said.contains(&hint), "{level:?}: {said}");
    }
    Ok(())
}
