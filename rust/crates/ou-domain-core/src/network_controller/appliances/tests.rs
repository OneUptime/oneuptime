//! The appliances offered for a device, case by case as Node's
//! `NetworkControllerApplianceLink.test.ts` has them ("the appliances offered", "the names a
//! device is known by"). The rest of that file asks a database: `appliance_link_pg_ch`.

use super::*;
use serde_json::json;

const PROJECT: Uuid = Uuid::from_u128(0x1000_0000_0000_4000_8000_0000_0000_0001);
const CONNECTION: Uuid = Uuid::from_u128(0x2000_0000_0000_4000_8000_0000_0000_0001);
const ROUTER: Uuid = Uuid::from_u128(0x4000_0000_0000_4000_8000_0000_0000_0002);
const OTHER: Uuid = Uuid::from_u128(0x4000_0000_0000_4000_8000_0000_0000_0003);

fn row(serial: &str, name: &str, network: &str) -> ReportedAppliance {
    ReportedAppliance {
        serial: serial.to_string(),
        name: name.to_string(),
        network_id: "L_12".to_string(),
        network_name: network.to_string(),
        connection_id: Some(CONNECTION),
        holder: Some(PROJECT),
        last_seen_at: DateTime::from_timestamp_millis(1_792_842_900_000),
        octets: 1000,
    }
}

/// The appliance of the Leeds branch, filed under `holder`.
fn leeds(holder: Uuid) -> ReportedAppliance {
    ReportedAppliance {
        holder: Some(holder),
        ..row("Q2PN-LDS0-0012", "LDS MX68", "Branch 012 · Leeds")
    }
}

fn known_as(names: &[&str]) -> DeviceIdentity {
    DeviceIdentity {
        id: ROUTER,
        names: names.iter().map(ToString::to_string).collect(),
        ..DeviceIdentity::default()
    }
}

fn rank(rows: Vec<ReportedAppliance>, names: &[&str], search: &str) -> LinkableAppliances {
    let connections = HashMap::from([(CONNECTION, "Acme Networks".to_string())]);
    LinkableAppliances::rank(rows, &known_as(names), PROJECT, &connections, search)
}

fn serials(list: &LinkableAppliances) -> Vec<&str> {
    list.appliances
        .iter()
        .map(|appliance| appliance.serial.as_str())
        .collect()
}

#[test]
fn the_likely_ones_come_first_saying_why_and_the_rest_by_name() -> Result<(), serde_json::Error> {
    let list = rank(
        vec![
            row("Q2-10", "Store 10 MX", "Store 10"),
            row("Q2-2", "Store 2 MX", "Store 2"),
            row("Q2-12", "LDS MX68", "Branch 012 · Leeds"),
        ],
        &["BR012-EDGE-GW01"],
        "",
    );
    // Numbers in their order.
    assert_eq!(serials(&list), ["Q2-12", "Q2-2", "Q2-10"]);
    let answer = serde_json::to_value(&list)?;
    assert_eq!(answer["total"], 3);
    assert_eq!(answer["matching"], 3);
    assert_eq!(
        answer["appliances"][0],
        json!({
            "serial": "Q2-12",
            "name": "LDS MX68",
            "controllerNetworkId": "L_12",
            "controllerNetworkName": "Branch 012 · Leeds",
            "connectionName": "Acme Networks",
            "lastSeenAt": "2026-10-24T11:55:00.000Z",
            "octets": 1000,
            "isLikely": true,
            "likenessReason": "number",
            "likenessShared": "12",
        })
    );
    assert_eq!(answer["appliances"][1]["isLikely"], false);
    assert_eq!(answer["appliances"][1].get("likenessReason"), None);
    Ok(())
}

#[test]
fn of_several_likely_ones_the_most_alike_and_then_the_busiest_and_three_at_most() {
    let of = |serial: &str, name: &str, octets: u64| ReportedAppliance {
        octets,
        ..row(serial, name, "")
    };
    let list = rank(
        vec![
            of("Q2-A", "Store 2207 annex", 10),
            of("Q2-B", "store2207-mx", 1),
            of("Q2-C", "2207 spare", 99),
            of("Q2-D", "Depot 2207", 50),
            of("Q2-E", "Kiosk 2207", 5),
        ],
        &["Store 2207 router", "STORE2207-MX"],
        "",
    );
    // The others follow by name.
    assert_eq!(serials(&list), ["Q2-B", "Q2-C", "Q2-D", "Q2-E", "Q2-A"]);
    let likely: Vec<bool> = list.appliances.iter().map(|it| it.is_likely).collect();
    assert_eq!(likely, [true, true, true, false, false]);
}

#[test]
fn an_appliance_that_is_a_device_already_says_which_to_who_may_read_it() {
    // Another device's: listed, and never offered first.
    let list = rank(vec![leeds(OTHER)], &["BR012-EDGE-GW01"], "");
    assert_eq!(list.linked_devices(), [OTHER]);
    assert!(!list.appliances[0].is_likely);
    let named = HashMap::from([(OTHER, "Leeds edge router".to_string())]);
    let named = list.clone().with_device_names(&named);
    assert_eq!(
        named.appliances[0].linked_device_name.as_deref(),
        Some("Leeds edge router")
    );
    let unnamed = list.with_device_names(&HashMap::new());
    assert_eq!(unnamed.appliances[0].linked_device_id, Some(OTHER));
    assert_eq!(unnamed.appliances[0].linked_device_name, None);

    // The project's, or nobody's: free to link.
    let nobodys = ReportedAppliance {
        holder: None,
        ..leeds(PROJECT)
    };
    for free in [leeds(PROJECT), nobodys] {
        let list = rank(vec![free], &["BR012-EDGE-GW01"], "");
        assert_eq!(list.appliances[0].linked_device_id, None);
        assert!(list.appliances[0].is_likely);
    }

    // This device's own: still offered first.
    let list = rank(vec![leeds(ROUTER)], &["BR012-EDGE-GW01"], "");
    assert!(list.appliances[0].is_likely);
    assert_eq!(list.appliances[0].linked_device_id, Some(ROUTER));
}

#[test]
fn a_search_narrows_by_name_serial_number_network_and_connection() {
    let found = |search: &str| {
        rank(
            vec![
                row("Q2-AAAA-0001", "Leeds MX", "North"),
                row("Q2-BBBB-0002", "Bristol MX", "South"),
            ],
            &["Leeds MX"],
            search,
        )
    };
    assert_eq!(serials(&found(" LEEDS ")), ["Q2-AAAA-0001"]);
    assert_eq!(serials(&found("bbbb")), ["Q2-BBBB-0002"]);
    assert_eq!(serials(&found("south")), ["Q2-BBBB-0002"]);
    assert_eq!(found("acme").matching, 2);
    let none = found("coventry");
    assert!(none.appliances.is_empty());
    assert_eq!((none.matching, none.total), (0, 2));
}

#[test]
fn fifty_are_listed_at_most_the_first_by_name() {
    let rows: Vec<ReportedAppliance> = (0..120)
        .rev()
        .map(|index| row(&format!("Q2-{index:04}"), &format!("Kiosk {index}"), ""))
        .collect();
    let list = rank(rows, &["nothing alike"], "");
    assert_eq!((list.total, list.matching), (120, 120));
    let names: Vec<&str> = list.appliances.iter().map(|it| it.name.as_str()).collect();
    let expected: Vec<String> = (0..50).map(|index| format!("Kiosk {index}")).collect();
    assert_eq!(names, expected);
}

#[test]
fn an_appliance_without_a_name_is_sorted_by_its_serial_number() {
    let list = rank(
        vec![
            row("Q2-C", "", ""),
            row("Q2-B", "", ""),
            row("A9", "Store 1", ""),
        ],
        &["nothing alike"],
        "",
    );
    assert_eq!(serials(&list), ["Q2-B", "Q2-C", "A9"]);
}

#[test]
fn a_row_of_the_database_is_read_as_what_it_says() {
    let row = json!({
        "serialKey": "Q2-A",
        "applianceName": "Leeds MX",
        "networkKey": "L_12",
        "networkName": "Leeds",
        "connectionKey": CONNECTION,
        "deviceKey": OTHER,
        // ClickHouse writes a 64-bit number as text.
        "lastWindowEndMs": "1792842900000",
        "totalOctets": 3500.4,
    });
    let row = row.as_object().cloned().unwrap_or_default();
    let read = ReportedAppliance::of(&row);
    assert_eq!(read.device_id(PROJECT), Some(OTHER));
    assert_eq!(read.device_id(OTHER), None);
    assert_eq!(read.octets, 3500);
    assert_eq!(
        read.last_seen_at.map(|at| at.timestamp_millis()),
        Some(1_792_842_900_000)
    );
    // What it does not say is nothing.
    assert_eq!(
        ReportedAppliance::of(&Map::new()),
        ReportedAppliance::default()
    );
}

#[test]
fn a_device_is_known_by_its_own_names_and_merakis_and_their_serial_numbers() {
    let read_by = |kind: &str| json!({ "type": kind, "id": CONNECTION, "name": "Acme" });
    let details = json!({
        "sysName": {
            "value": "br012-rtr.example",
            "method": "snmp",
            "readBy": read_by("discoveryScan"),
            "readAt": "2026-10-24T11:00:00.000Z",
        },
        "controller": {
            "provider": "meraki",
            "readBy": read_by("networkController"),
            "readAt": "2026-10-24T11:00:00.000Z",
            "values": { "name": "LDS MX68", "serialNumber": "Q2PN-LDS0-0012" },
        },
    });
    let text = |text: &str| Some(text.to_string());
    let own = || {
        [
            text("BR012-EDGE-GW01"),
            text("br012-rtr"),
            text("203.0.113.12"),
        ]
    };
    let device = DeviceIdentity::of(ROUTER, own(), text(" q2pn-lds0-0012 "), Some(&details));
    assert_eq!(
        device.names,
        [
            "BR012-EDGE-GW01",
            "br012-rtr",
            "br012-rtr.example",
            "LDS MX68",
            "203.0.113.12"
        ]
    );
    assert_eq!(device.serials, ["Q2PN-LDS0-0012", "Q2PN-LDS0-0012"]);
    assert_eq!(device.serial.as_deref(), Some("Q2PN-LDS0-0012"));

    // Without what was read of it, and with blanks where nobody wrote anything.
    let device = DeviceIdentity::of(ROUTER, [text("Router"), text(" "), None], text("  "), None);
    assert_eq!(device.names, ["Router"]);
    assert!(device.serials.is_empty());
    assert_eq!(device.serial, None);
}
