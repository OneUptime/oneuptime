//! What a probe reads of a switch: its ports, the optics in them, and what is connected to it,
//! also when an answer is lost on the way.

use super::fibre_channel::read_fibre_channel_ports;
use super::transceivers::read_optics;
use super::*;
use crate::test_support::{held, SnmpAgent};
use serde_json::json;

/// Made-up switches, and what Node's probe says of their optics and their Fibre Channel ports.
pub(super) const SWITCHES: &str = include_str!("../../../tests/fixtures/node_optics.json");

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// How a poll of the device behind `agent` is set up. It is asked once more when an answer is lost.
fn polled(agent: &SnmpAgent, device: &str) -> SnmpPollConfig {
    let mut config = SnmpPollConfig::from_json(&json!({
        "snmpVersion": "2c", "hostname": "127.0.0.1", "port": agent.address.port(),
        "timeout": 200, "retries": 1, "monitorInterfaces": true, "collectEndpoints": true,
    }));
    config.collect_transceivers = true;
    config.inventory_cache_key = Some(device.to_string());
    config
}

#[tokio::test]
async fn optics_and_fibre_channel_ports_are_those_that_nodes_probe_reads() -> TestResult {
    let recorded: serde_json::Map<String, Value> = serde_json::from_str(SWITCHES)?;
    let mut switches = 0;
    for (name, polls) in recorded.iter().filter(|(name, _)| !name.starts_with('_')) {
        switches += 1;
        let mut objects: BTreeMap<String, Value> = BTreeMap::new();
        for (poll, state) in polls.as_array().into_iter().flatten().enumerate() {
            let changed = [&state["holds"], &state["changes"]];
            for object in changed.into_iter().filter_map(Value::as_array).flatten() {
                let oid = object[0].as_str().ok_or("an object")?.to_string();
                if object[1].is_string() {
                    objects.insert(oid, object.clone());
                } else {
                    objects.remove(&oid);
                }
            }
            let holds = held(&objects.values().cloned().collect()).ok_or("a switch")?;
            let agent = SnmpAgent::holding(holds).await?;
            let read = poll_snmp_monitor(&polled(&agent, name)).await;

            let said = &state["said"];
            let optics: Option<Vec<SnmpTransceiverResult>> =
                serde_json::from_value(said["transceiverResults"].clone())?;
            assert_eq!(read.transceivers, optics, "{name}, poll {poll}");
            let source = said["transceiverSource"].as_str();
            assert_eq!(read.transceiver_source.as_deref(), source, "{name}");
            assert_eq!(read.transceiver_walk_failure, None, "{name}");
            let ports: BTreeMap<u32, SnmpFibreChannelPort> =
                serde_json::from_value(said["fibreChannel"].clone())?;
            let read: BTreeMap<u32, SnmpFibreChannelPort> = read
                .interfaces
                .into_iter()
                .flatten()
                .filter_map(|port| Some((port.interface_index, port.fibre_channel?)))
                .collect();
            assert_eq!(read, ports, "{name}");
        }
    }
    assert_eq!(switches, 12);
    Ok(())
}

/// A recorded switch as it is at the first poll.
fn switch(name: &str) -> Result<Vec<SnmpVarbind>, Box<dyn std::error::Error + Send + Sync>> {
    let recorded: Value = serde_json::from_str(SWITCHES)?;
    Ok(held(&recorded[name][0]["holds"]).ok_or(name)?)
}

/// What an optic says of itself, its limits and its port are asked for when it is new and once
/// an hour. A poll in between asks for what it measures.
#[tokio::test]
async fn a_poll_asks_for_the_whole_of_an_optic_when_it_is_new_and_once_an_hour() -> TestResult {
    let names = "1.3.6.1.2.1.47.1.1.1.1.7";
    let ports = "1.3.6.1.2.1.47.1.3.2.1.2";
    for (name, once) in [
        (
            "an Arista switch, a limit of which is changed",
            ["1.3.6.1.4.1.30065.3.12.1.1.1.4", names, ports],
        ),
        (
            "a Cisco switch, before and after an optic is swapped",
            ["1.3.6.1.4.1.9.9.91.1.2.1.1.4", names, ports],
        ),
        // Its part number, and two of its limits.
        (
            "a Comware switch",
            [
                "1.3.6.1.4.1.25506.2.70.1.1.1.49",
                "1.3.6.1.4.1.25506.2.70.1.1.1.18",
                "1.3.6.1.4.1.25506.2.70.1.1.1.59",
            ],
        ),
        // Its vendor, its kind and its port.
        (
            "a Brocade switch",
            [
                "1.3.6.1.3.94.1.10.1.14",
                "1.3.6.1.3.94.1.10.1.9",
                "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.37",
            ],
        ),
    ] {
        let mut holds = switch(name)?;
        let agent = SnmpAgent::holding(holds.clone()).await?;
        let config = polled(&agent, &format!("{name}, polled again and again"));
        let mut session = SnmpSession::from_config(agent.address, &config)?;
        let (interfaces, _) = walk_if_mib_interfaces(&mut session, config.timeout, 0).await;
        let interfaces = interfaces.ok_or("ports")?;
        let kind = holds.iter().find(|held| held.oid == "1.3.6.1.2.1.1.2.0");
        let kind = kind.map(|held| held.value.to_display_string());
        let start = Instant::now();
        let mut optics: Vec<SnmpTransceiverResult> = Vec::new();
        for (minute, asks_for_all) in [
            (0, true),
            (5, false),
            (59, false),
            (60, true),
            (65, false),
            (66, true),
        ] {
            let is_swapped = minute == 66;
            if is_swapped {
                let numbers = optics
                    .iter()
                    .filter_map(|optic| optic.serial_number.as_ref());
                let number = numbers.map(|number| number.as_bytes().to_vec()).next();
                let number = SnmpValue::OctetString(number.ok_or("a serial number")?);
                for held in holds.iter_mut().filter(|held| held.value == number) {
                    held.value = SnmpValue::OctetString(b"ANOTHER".to_vec());
                }
                agent.hold(holds.clone());
            }
            agent.asked();
            let now = start + Duration::from_secs(60 * minute);
            let read = read_optics(&mut session, &config, kind.as_deref(), &interfaces, now);
            let (read, _) = read.await?;
            let asked = agent.asked();
            for column in once {
                let is_asked = asked.iter().any(|oid| oid_is_under(oid, column));
                assert_eq!(is_asked, asks_for_all, "{name}: {column}, minute {minute}");
            }
            let is_another =
                |optic: &SnmpTransceiverResult| optic.serial_number.as_deref() == Some("ANOTHER");
            assert_eq!(read.iter().any(is_another), is_swapped, "{name}");
            if minute > 0 && !is_swapped {
                assert_eq!(read, optics, "{name}, minute {minute}");
            }
            optics = read;
        }
    }
    Ok(())
}

/// What was read of a table before the read failed is not the table: an optic that is missing in
/// it would pass for one that was pulled.
#[tokio::test]
async fn optics_that_were_not_read_to_the_end_are_not_sent() -> TestResult {
    let agent = SnmpAgent::holding(switch(
        "a Juniper switch, before and after all optics are pulled",
    )?)
    .await?;
    agent.lose("1.3.6.1.4.1.2636.3.60.1.1.1.1.7", usize::MAX);
    let read = poll_snmp_monitor(&polled(
        &agent,
        "a Juniper switch, an answer of which is lost",
    ))
    .await;
    assert!(read.is_online && read.interfaces.is_some());
    assert_eq!((read.transceivers, read.transceiver_source), (None, None));
    let cause = read.transceiver_walk_failure.ok_or("a reason")?;
    assert!(cause.ends_with("timed out"), "{cause}");

    let mut router = switch("a MikroTik router")?;
    router.retain(|held| !oid_is_under(&held.oid, "1.3.6.1.4.1.14988"));
    let names = "1.3.6.1.4.1.14988.1.1.19.1.1.2";
    router.extend((1..=1025).map(|port| SnmpVarbind {
        oid: format!("{names}.{port}"),
        value: SnmpValue::OctetString(b"sfp1".to_vec()),
    }));
    router.sort_by(|a, b| compare_oid_str(&a.oid, &b.oid));
    let agent = SnmpAgent::holding(router).await?;
    let read = poll_snmp_monitor(&polled(&agent, "a router with a long table")).await;
    assert_eq!((read.transceivers, read.transceiver_source), (None, None));
    assert_eq!(
        read.transceiver_walk_failure.as_deref(),
        Some("The device reports more than 1024 rows in 1.3.6.1.4.1.14988.1.1.19.1, more than OneUptime reads")
    );
    Ok(())
}

/// The errors per second of the next poll are worked out over a longer time instead.
#[tokio::test]
async fn fibre_channel_ports_that_were_not_read_to_the_end_are_not_sent() -> TestResult {
    for (name, lost) in [
        ("a Cisco MDS switch", "1.3.6.1.4.1.9.9.289.1.1.2.1.7"),
        ("a Brocade switch", "1.3.6.1.3.94.4.5.1.40"),
    ] {
        let agent = SnmpAgent::holding(switch(name)?).await?;
        let config = polled(&agent, &format!("{name}, an answer of which is lost"));
        for (requests, has_ports) in [(usize::MAX, false), (0, true)] {
            agent.lose(lost, requests);
            let read = poll_snmp_monitor(&config).await;
            let ports = read.interfaces.ok_or("ports")?;
            let mut ports = ports.iter().map(|port| &port.fibre_channel);
            assert_eq!(ports.any(Option::is_some), has_ports, "{name}");
        }
    }
    Ok(())
}

/// A switch that has the older of the Fibre Channel tables alone counts in that one.
#[tokio::test]
async fn a_brocade_switch_counts_without_the_fibre_alliances_table() -> TestResult {
    let mut holds = switch("a Brocade switch")?;
    holds.retain(|held| !oid_is_under(&held.oid, "1.3.6.1.3.94"));
    let kind = "1.3.6.1.4.1.1588.2.1.1.1";
    let agent = SnmpAgent::holding(holds).await?;
    let config = polled(&agent, "a Brocade switch without a table");
    let mut session = SnmpSession::from_config(agent.address, &config)?;
    let (interfaces, _) = walk_if_mib_interfaces(&mut session, config.timeout, 0).await;
    let interfaces = interfaces.ok_or("ports")?;
    let ports = read_fibre_channel_ports(&mut session, &config, Some(kind), &interfaces).await?;
    let counted: Vec<&BTreeMap<String, u64>> = ports
        .values()
        .filter_map(|port| port.counters.as_ref())
        .collect();
    assert!(!counted.is_empty());
    for counters in counted {
        let names: Vec<&str> = counters.keys().map(String::as_str).collect();
        assert_eq!(
            names,
            [
                "bbCreditZero",
                "crcErrors",
                "discards",
                "invalidTransmissionWords"
            ]
        );
    }
    Ok(())
}

/// A switch with two ports, the second of which is down, and one device at the first, which all
/// of its tables name.
fn small_switch() -> Option<Vec<SnmpVarbind>> {
    let mac = json!({ "hex": "aabbccddeeff" });
    let address = json!({ "hex": "0a000001" });
    let fdb = "170.187.204.221.238.255";
    held(&json!([
        ["1.3.6.1.2.1.1.3.0", "TimeTicks", 100_000],
        [
            "1.3.6.1.2.1.2.2.1.2.1",
            "OctetString",
            "GigabitEthernet1/0/1"
        ],
        [
            "1.3.6.1.2.1.2.2.1.2.2",
            "OctetString",
            "GigabitEthernet1/0/2"
        ],
        ["1.3.6.1.2.1.2.2.1.7.1", "Integer", 1],
        ["1.3.6.1.2.1.2.2.1.7.2", "Integer", 1],
        ["1.3.6.1.2.1.2.2.1.8.1", "Integer", 1],
        ["1.3.6.1.2.1.2.2.1.8.2", "Integer", 2],
        ["1.3.6.1.2.1.31.1.1.1.1.1", "OctetString", "Gi1/0/1"],
        ["1.3.6.1.2.1.31.1.1.1.1.2", "OctetString", "Gi1/0/2"],
        ["1.0.8802.1.1.2.1.4.1.1.5.0.1.1", "OctetString", mac],
        ["1.0.8802.1.1.2.1.4.1.1.7.0.1.1", "OctetString", "Gi1/0/24"],
        ["1.0.8802.1.1.2.1.4.1.1.9.0.1.1", "OctetString", "core-01"],
        ["1.0.8802.1.1.2.1.4.2.1.3.0.1.1.1.4.10.0.0.1", "Integer", 2],
        ["1.3.6.1.4.1.9.9.23.1.2.1.1.3.1.1", "Integer", 1],
        ["1.3.6.1.4.1.9.9.23.1.2.1.1.4.1.1", "OctetString", address],
        ["1.3.6.1.4.1.9.9.23.1.2.1.1.6.1.1", "OctetString", "core-01"],
        [
            "1.3.6.1.4.1.9.9.23.1.2.1.1.7.1.1",
            "OctetString",
            "Gi1/0/24"
        ],
        [
            "1.3.6.1.4.1.9.9.23.1.2.1.1.8.1.1",
            "OctetString",
            "cisco C9300"
        ],
        ["1.3.6.1.2.1.4.22.1.1.1.10.0.0.1", "Integer", 1],
        ["1.3.6.1.2.1.4.22.1.2.1.10.0.0.1", "OctetString", mac],
        ["1.3.6.1.2.1.4.22.1.3.1.10.0.0.1", "OctetString", address],
        ["1.3.6.1.2.1.4.22.1.4.1.10.0.0.1", "Integer", 3],
        [
            format!("1.3.6.1.2.1.17.7.1.2.2.1.2.100.{fdb}"),
            "Integer",
            5
        ],
        [
            format!("1.3.6.1.2.1.17.7.1.2.2.1.3.100.{fdb}"),
            "Integer",
            3
        ],
        [format!("1.3.6.1.2.1.17.4.3.1.1.{fdb}"), "OctetString", mac],
        [format!("1.3.6.1.2.1.17.4.3.1.2.{fdb}"), "Integer", 5],
        [format!("1.3.6.1.2.1.17.4.3.1.3.{fdb}"), "Integer", 3],
        ["1.3.6.1.2.1.17.1.4.1.2.5", "Integer", 1],
    ]))
}

/// Issue #17657: without the answer about whether each port is up all of them were down, with an
/// incident for each. Without the one about whether they are switched on none was.
#[tokio::test]
async fn ports_are_read_whole_or_there_are_none() -> TestResult {
    let agent = SnmpAgent::holding(small_switch().ok_or("a switch")?).await?;
    let config = polled(&agent, "a switch at the end of a long line");
    let ports = |read: &SnmpMonitorResponse| -> Vec<(String, bool, bool)> {
        let ports = read.interfaces.iter().flatten();
        let state = |port: &SnmpInterface| {
            let is_switched_on = port.is_administratively_up;
            (port.name.clone(), is_switched_on, port.is_operationally_up)
        };
        ports.map(state).collect()
    };
    let as_they_are = [
        ("Gi1/0/1".to_string(), true, true),
        ("Gi1/0/2".to_string(), true, false),
    ];
    for column in ["1.3.6.1.2.1.2.2.1.8", "1.3.6.1.2.1.2.2.1.7"] {
        // One answer that is lost is asked for again.
        agent.lose(column, 1);
        let read = poll_snmp_monitor(&config).await;
        assert_eq!(ports(&read), as_they_are, "{column}");
        assert_eq!(read.interface_walk_failure, None);

        agent.lose(column, usize::MAX);
        let read = poll_snmp_monitor(&config).await;
        assert!(read.is_online);
        assert_eq!(read.interfaces, None, "{column}");
        let cause = read.interface_walk_failure.ok_or("a reason")?;
        assert!(cause.ends_with("timed out"), "{cause}");
        // Nothing is known of the optics in them either.
        assert_eq!(
            (read.transceivers, read.transceiver_walk_failure),
            (None, None)
        );
    }

    // An older device never answers for the names. It has its ports all the same.
    agent.lose("1.3.6.1.2.1.31", usize::MAX);
    let read = poll_snmp_monitor(&config).await;
    let names: Vec<String> = ports(&read).into_iter().map(|(name, ..)| name).collect();
    assert_eq!(names, ["GigabitEthernet1/0/1", "GigabitEthernet1/0/2"]);
    Ok(())
}

/// The server takes what it is sent for all that is connected. Of a table that is not sent it
/// keeps what it has.
#[tokio::test]
async fn what_is_connected_is_read_whole_or_not_sent() -> TestResult {
    let agent = SnmpAgent::holding(small_switch().ok_or("a switch")?).await?;
    let config = polled(&agent, "a switch with a neighbour");
    for (lost_table, lost) in [
        ("none", "1.3.6.1.99"),
        ("lldpNeighbors", "1.0.8802.1.1.2.1.4.1.1.7"),
        // The addresses of these neighbours.
        ("lldpNeighbors", "1.0.8802.1.1.2.1.4.2"),
        ("cdpNeighbors", "1.3.6.1.4.1.9.9.23.1.2.1.1.6"),
        ("arpEntries", "1.3.6.1.2.1.4.22.1.2"),
        ("fdbEntries", "1.3.6.1.2.1.17.7.1.2.2.1.3"),
        // The ports behind the numbers of a bridge.
        ("fdbEntries", "1.3.6.1.2.1.17.1.4"),
    ] {
        agent.lose(lost, usize::MAX);
        let read = serde_json::to_value(poll_snmp_monitor(&config).await)?;
        for table in ["lldpNeighbors", "cdpNeighbors", "arpEntries", "fdbEntries"] {
            let rows = read
                .get(table)
                .map(|rows| rows.as_array().map_or(0, Vec::len));
            let expected = (table != lost_table).then_some(1);
            assert_eq!(rows, expected, "{table} without an answer for {lost}");
        }
    }
    Ok(())
}

/// Issue #18719: every poll asked a device for its neighbours, which change when somebody moves a
/// cable. The server keeps those it has when a poll sends none.
#[tokio::test]
async fn a_device_is_asked_for_its_neighbours_once_an_hour_and_not_at_every_poll() -> TestResult {
    let (lldp, cdp) = ("1.0.8802.1.1.2.1.4", "1.3.6.1.4.1.9.9.23.1.2");
    let mut holds = small_switch().ok_or("a switch")?;
    let agent = SnmpAgent::holding(holds.clone()).await?;
    let mut config = polled(&agent, "a switch that is polled again and again");
    config.collect_endpoints = false;
    // How many neighbours a poll sends. A table that it does not send was not asked for either.
    let poll = async |config: &SnmpPollConfig| {
        agent.asked();
        let read = poll_snmp_monitor(config).await;
        let asked = agent.asked();
        let is_asked = |root: &str| asked.iter().any(|oid| oid_is_under(oid, root));
        let count = |table: &str, count: Option<usize>| (count, is_asked(table));
        (
            count(lldp, read.lldp_neighbors.map(|table| table.len())),
            count(cdp, read.cdp_neighbors.map(|table| table.len())),
        )
    };
    let (read, not_asked) = ((Some(1), true), (None, false));
    assert_eq!(poll(&config).await, (read, read));
    assert_eq!(poll(&config).await, (not_asked, not_asked));

    // It was restarted, and then it was given another name.
    let mut up_time = holds.iter_mut();
    let up_time = up_time.find(|held| held.oid == "1.3.6.1.2.1.1.3.0");
    up_time.ok_or("its uptime")?.value = SnmpValue::TimeTicks(500);
    agent.hold(holds.clone());
    assert_eq!(poll(&config).await, (read, read));
    assert_eq!(poll(&config).await, (not_asked, not_asked));
    holds.push(SnmpVarbind {
        oid: "1.3.6.1.2.1.1.5.0".to_string(),
        value: SnmpValue::OctetString(b"access-02".to_vec()),
    });
    holds.sort_by(|a, b| compare_oid_str(&a.oid, &b.oid));
    agent.hold(holds);

    // What could not be read is asked for again at the next poll, and nothing else is.
    agent.lose(cdp, usize::MAX);
    assert_eq!(poll(&config).await, (read, (None, true)));
    agent.lose(cdp, 0);
    assert_eq!(poll(&config).await, (not_asked, read));
    assert_eq!(poll(&config).await, (not_asked, not_asked));

    // With what is connected to its ports the server needs the neighbours of the same poll, and
    // of an SNMP monitor's check nothing is kept.
    let mut with_endpoints = config.clone();
    with_endpoints.collect_endpoints = true;
    let mut of_a_monitor = config;
    of_a_monitor.inventory_cache_key = None;
    for config in [with_endpoints, of_a_monitor] {
        assert_eq!(poll(&config).await, (read, read));
        assert_eq!(poll(&config).await, (read, read));
    }
    Ok(())
}
