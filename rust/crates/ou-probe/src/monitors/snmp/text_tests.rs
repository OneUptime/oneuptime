//! The texts of a device, from its answers to the report of its poll: not every text is plain
//! ASCII, and some agents end theirs with a null (#17787).

use super::*;
use crate::test_support::{held, SnmpAgent};
use serde_json::json;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const UPS_STATE: &str = "1.3.6.1.4.1.318.1.1.1.4.1.1.0";
const MAC_OF_PORT_1: &str = "1.3.6.1.2.1.2.2.1.6.1";
const FAN_NAME: &str = "1.3.6.1.4.1.9.9.13.1.4.1.2";
const FAN_STATE: &str = "1.3.6.1.4.1.9.9.13.1.4.1.3";
const FAN_NOTE: &str = "1.3.6.1.4.1.9.9.13.1.4.1.4";

/// A firewall in Zürich. The octets of an address in it happen to spell "Gerät".
fn firewall() -> Option<Vec<SnmpVarbind>> {
    held(&json!([
        ["1.3.6.1.2.1.1.1.0", "OctetString", "Firewall für Büros\0"],
        ["1.3.6.1.2.1.1.2.0", "OID", "1.3.6.1.4.1.2604.5"],
        ["1.3.6.1.2.1.1.3.0", "TimeTicks", 100_000],
        ["1.3.6.1.2.1.1.4.0", "OctetString", "Störungsstelle"],
        ["1.3.6.1.2.1.1.5.0", "OctetString", "Zürich-FW1\0"],
        ["1.3.6.1.2.1.1.6.0", "OctetString", "電源室"],
        // Its serial number, in the object of its maker.
        [
            "1.3.6.1.4.1.2604.5.1.1.4.0",
            "OctetString",
            "C010-EXAMPLE\0"
        ],
        // The second port has no name but its description, and nobody described it.
        ["1.3.6.1.2.1.2.2.1.2.1", "OctetString", "Port 1"],
        ["1.3.6.1.2.1.2.2.1.2.2", "OctetString", "Network Adapter\0"],
        [MAC_OF_PORT_1, "OctetString", "Gerät"],
        ["1.3.6.1.2.1.2.2.1.7.1", "Integer", 1],
        ["1.3.6.1.2.1.2.2.1.7.2", "Integer", 1],
        ["1.3.6.1.2.1.2.2.1.8.1", "Integer", 1],
        ["1.3.6.1.2.1.2.2.1.8.2", "Integer", 1],
        ["1.3.6.1.2.1.31.1.1.1.1.1", "OctetString", "Büro-1"],
        ["1.3.6.1.2.1.31.1.1.1.18.1", "OctetString", "Büro 2. OG"],
        ["1.3.6.1.2.1.31.1.1.1.18.2", "OctetString", "\0\0\0\0"],
        // Its neighbours over LLDP and CDP.
        ["1.0.8802.1.1.2.1.4.1.1.5.0.1.1", "OctetString", "Gerät"],
        ["1.0.8802.1.1.2.1.4.1.1.7.0.1.1", "OctetString", "Büro"],
        [
            "1.0.8802.1.1.2.1.4.1.1.9.0.1.1",
            "OctetString",
            "Gebäude-SW2"
        ],
        [
            "1.3.6.1.4.1.9.9.23.1.2.1.1.6.2.1",
            "OctetString",
            "Köln-RT1"
        ],
        ["1.3.6.1.4.1.9.9.23.1.2.1.1.7.2.1", "OctetString", "Gi0/1"],
        ["1.3.6.1.4.1.9.9.23.1.2.1.1.8.2.1", "OctetString", "cisco\0"],
        [UPS_STATE, "OctetString", "On battery\0"],
        [format!("{FAN_NAME}.7"), "OctetString", "Lüfter 1"],
        [format!("{FAN_STATE}.7"), "OctetString", "Störung\0"],
        [format!("{FAN_NOTE}.7"), "OctetString", ""],
    ]))
}

#[tokio::test]
async fn a_report_has_the_texts_of_a_device_as_text_and_its_addresses_as_addresses() -> TestResult {
    let agent = SnmpAgent::holding(firewall().ok_or("a firewall")?).await?;
    let mut config = SnmpPollConfig::from_json(&json!({
        "snmpVersion": "2c", "hostname": "127.0.0.1", "port": agent.address.port(),
        "timeout": 1000, "retries": 1, "monitorInterfaces": true,
        "oids": [{ "oid": UPS_STATE }, { "oid": MAC_OF_PORT_1 }],
        "tables": [{
            "key": "fans", "columnOids": [FAN_STATE, FAN_NOTE], "labelOids": [FAN_NAME],
        }],
    }));
    config.inventory_cache_key = Some("a firewall in Zürich".to_string());
    let report = serde_json::to_value(poll_snmp_monitor(&config).await)?;

    for (path, said) in [
        ("/systemInfo/sysDescr", "Firewall für Büros"),
        ("/systemInfo/sysContact", "Störungsstelle"),
        ("/systemInfo/sysName", "Zürich-FW1"),
        ("/systemInfo/sysLocation", "電源室"),
        ("/entityInfo/serialNumber", "C010-EXAMPLE"),
        ("/interfaces/0/name", "Büro-1"),
        ("/interfaces/0/alias", "Büro 2. OG"),
        ("/interfaces/0/macAddress", "47:65:72:c3:a4:74"),
        ("/interfaces/1/name", "Network Adapter"),
        ("/interfaces/1/alias", "00:00:00:00"),
        ("/lldpNeighbors/0/remoteSysName", "Gebäude-SW2"),
        // Each may be an address, and is not known to be a name.
        ("/lldpNeighbors/0/remoteChassisId", "47:65:72:c3:a4:74"),
        ("/lldpNeighbors/0/remotePortId", "42:c3:bc:72:6f"),
        ("/cdpNeighbors/0/remoteDeviceId", "Köln-RT1"),
        ("/cdpNeighbors/0/remotePortId", "Gi0/1"),
        ("/cdpNeighbors/0/remotePlatform", "cisco"),
        ("/oidResponses/0/value", "On battery"),
        ("/oidResponses/1/value", "47:65:72:c3:a4:74"),
    ] {
        let value = report.pointer(path).and_then(Value::as_str);
        assert_eq!(value, Some(said), "{path}");
    }
    let row = report.pointer("/tableResults/0/rows/0/values");
    let expected = json!({ FAN_NAME: "Lüfter 1", FAN_STATE: "Störung", FAN_NOTE: "" });
    assert_eq!(row, Some(&expected));
    Ok(())
}
