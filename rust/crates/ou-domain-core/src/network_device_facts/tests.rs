//! The devices of Node's `NetworkDeviceAssetFacts`, `...AssetFactSources`, `...ControllerFacts`,
//! `...OwnIdentityFacts`, `...ScanIdentityFacts` and `...DiscoveredListFacts` tests, and what
//! their items say of them.

use super::*;
use serde_json::json;

const POLLED_AT: &str = "2026-10-23T09:00:00+00:00";
const BEFORE: &str = "2026-10-23T07:00:00.000Z";
const AFTER: &str = "2026-10-23T10:00:00.000Z";

/// `values` read by discovery at `read_at`.
fn discovered(read_at: &str, values: Value) -> Value {
    let entries = values.as_object().into_iter().flatten();
    entries
        .map(|(field, value)| {
            let entry = json!({ "value": value, "readAt": read_at });
            (field.clone(), entry)
        })
        .collect::<Map<String, Value>>()
        .into()
}

/// What a Meraki dashboard says, as the details keep it.
fn from_meraki(values: Value) -> Value {
    json!({ "controller": {
        "provider": "meraki",
        "readBy": { "type": "networkController", "id": "1", "name": "Acme Retail" },
        "readAt": AFTER,
        "values": values,
    } })
}

/// `first` with the entries of `second`.
fn with(first: Value, second: Value) -> Value {
    let mut all = first.as_object().cloned().unwrap_or_default();
    all.extend(second.as_object().cloned().unwrap_or_default());
    all.into()
}

fn attributes(record: &Value) -> Map<String, Value> {
    let record = record.as_object().cloned().unwrap_or_default();
    network_device_attributes(&record, &RoleNames::new())
}

/// The one attribute `key` of each record.
fn assert_each(key: &str, cases: &[(Value, Option<&str>)]) {
    for (record, expected) in cases {
        assert_eq!(
            attributes(record).get(key).and_then(Value::as_str),
            *expected,
            "{key} of {record}"
        );
    }
}

fn meraki_mx() -> Value {
    json!({
        "name": "store-12-wan",
        "hostname": "10.241.124.1",
        "sysName": "store-12-wan",
        "sysDescr": "Meraki MX85",
    })
}

fn walked_switch() -> Value {
    json!({
        "name": "core-sw-01",
        "hostname": "10.20.0.1",
        "dnsName": "core-sw-01.corp.example.com",
        "sysName": "core-sw-01",
        "macAddress": "00:1b:54:c2:7a:01",
        "vendor": "Cisco",
        "deviceModel": "WS-C3850-48P",
        "serialNumber": "FOC1840X0AB",
        "firmwareVersion": "16.12.4",
        "softwareVersion": "16.12.04",
        "sysObjectId": "1.3.6.1.4.1.9.1.1745",
        "sysDescr": "Cisco IOS Software [Gibraltar], Catalyst L3 Switch Software, Version 16.12.4, RELEASE SOFTWARE",
        "sysLocation": "DC1, Rack 14",
        "lastSnmpSeenAt": POLLED_AT,
        "siteName": "London DC1",
    })
}

/// An access point OneUptime only pings, and Meraki's dashboard describes.
fn pinged_access_point() -> Value {
    json!({
        "name": "10.20.30.41",
        "hostname": "10.20.30.41",
        "discoveredDetails": from_meraki(json!({
            "name": "Lobby AP",
            "model": "MR46",
            "serialNumber": "Q2KD-ABCD-1234",
            "macAddress": "e0:55:3d:12:34:56",
            "ipAddress": "10.20.30.41",
            "firmwareVersion": "wireless-29-7",
            "productType": "wireless",
            "address": "1 Example Street, Springfield",
        })),
    })
}

#[test]
fn a_polled_device_says_all_it_answered() {
    assert_eq!(
        Value::from(attributes(&meraki_mx())),
        json!({
            "net.device.hostname": "10.241.124.1",
            "host.name": "store-12-wan",
            "host.ip": "10.241.124.1",
            "device.manufacturer": "Cisco Meraki",
            "device.model.name": "MX85",
            "os.name": "Meraki MX firmware",
            "os.description": "Meraki MX85",
            "device.type": "Firewall",
        })
    );
    assert_eq!(
        Value::from(attributes(&walked_switch())),
        json!({
            "net.device.hostname": "10.20.0.1",
            "net.device.dns_name": "core-sw-01.corp.example.com",
            "host.name": "core-sw-01",
            "host.ip": "10.20.0.1",
            "host.mac": "00-1B-54-C2-7A-01",
            "device.manufacturer": "Cisco",
            "device.model.name": "WS-C3850-48P",
            "host.serial_number": "FOC1840X0AB",
            "device.firmware.version": "16.12.4",
            "os.name": "Cisco IOS XE",
            "os.version": "16.12.04",
            "os.description": walked_switch()["sysDescr"],
            "device.type": "Switch",
            "device.location": "DC1, Rack 14",
            "oneuptime.site.name": "London DC1",
        })
    );
}

#[test]
fn a_device_nobody_read_says_its_address_and_no_more() {
    assert_eq!(
        Value::from(attributes(&json!({ "hostname": "10.20.0.9" }))),
        json!({ "net.device.hostname": "10.20.0.9", "host.ip": "10.20.0.9" })
    );
    // An empty value is left out, and so is one that is no text.
    assert_eq!(
        attributes(&json!({
            "hostname": "  ", "sysName": "", "vendor": 7, "sysLocation": {},
            "lastSnmpSeenAt": "not a time", "discoveredDetails": "garbage",
        })),
        Map::new()
    );
}

#[test]
fn a_pinged_device_says_what_discovery_read() {
    let sys_descr = "Cisco IOS Software, C2960X Software (C2960X-UNIVERSALK9-M), Version 15.2(7)E8, RELEASE SOFTWARE (fc3)";
    let record = json!({
        "name": "edge-sw-07",
        "hostname": "10.20.12.7",
        "discoveredDetails": discovered(BEFORE, json!({
            "sysName": "edge-sw-07",
            "sysDescr": sys_descr,
            "sysObjectId": "1.3.6.1.4.1.9.1.1208",
            "sysLocation": "Store 12, back office rack",
            "dnsName": "edge-sw-07.store-12.example.com",
            "macAddress": "00:1b:54:c2:7a:07",
        })),
    });
    assert_eq!(
        Value::from(attributes(&record)),
        json!({
            "net.device.hostname": "10.20.12.7",
            "net.device.dns_name": "edge-sw-07.store-12.example.com",
            "host.name": "edge-sw-07",
            "host.ip": "10.20.12.7",
            "host.mac": "00-1B-54-C2-7A-07",
            "device.manufacturer": "Cisco",
            "os.name": "Cisco IOS",
            "os.version": "15.2(7)E8",
            "os.description": sys_descr,
            "device.type": "Switch",
            "device.location": "Store 12, back office rack",
        })
    );
}

#[test]
fn a_device_only_meraki_describes_says_what_the_dashboard_does() {
    assert_eq!(
        Value::from(attributes(&pinged_access_point())),
        json!({
            "net.device.hostname": "10.20.30.41",
            "host.name": "Lobby AP",
            "host.ip": "10.20.30.41",
            "host.mac": "E0-55-3D-12-34-56",
            "device.manufacturer": "Cisco Meraki",
            "device.model.name": "MR46",
            "host.serial_number": "Q2KD-ABCD-1234",
            "device.firmware.version": "wireless-29-7",
            "os.name": "Meraki MR firmware",
            "os.version": "29.7",
            "device.type": "Wireless AP",
            "device.location": "1 Example Street, Springfield",
        })
    );
}

#[test]
fn the_newer_of_a_poll_and_a_scan_is_said_and_what_a_person_saved_stands() {
    let place = |read_at: &str| json!({ "discoveredDetails": discovered(read_at, json!({ "sysLocation": "DC2, Rack 3" })) });
    assert_each(
        "device.location",
        &[
            (with(walked_switch(), place(BEFORE)), Some("DC1, Rack 14")),
            (with(walked_switch(), place(AFTER)), Some("DC2, Rack 3")),
            // Never walked: the column is what a person typed.
            (
                with(json!({ "sysLocation": "Rack 4 (typed)" }), place(AFTER)),
                Some("Rack 4 (typed)"),
            ),
            (place(BEFORE), Some("DC2, Rack 3")),
            (
                json!({ "sysLocation": "  DC1, Rack 14 " }),
                Some("DC1, Rack 14"),
            ),
            (
                json!({ "sysLocation": "Sitting on the Dock of the Bay" }),
                None,
            ),
            (json!({ "sysLocation": "NOT SET" }), None),
            (
                with(
                    pinged_access_point(),
                    json!({ "sysLocation": "Lobby ceiling" }),
                ),
                Some("Lobby ceiling"),
            ),
            (
                with(pinged_access_point(), json!({ "sysLocation": "Unknown" })),
                Some("1 Example Street, Springfield"),
            ),
        ],
    );
    // A scan reads no newer model out of a description than the one the device's poll read.
    let since = discovered(AFTER, json!({ "sysDescr": "Meraki MX85" }));
    let record = with(walked_switch(), json!({ "discoveredDetails": since }));
    let said = attributes(&record);
    assert_eq!(said["os.description"], "Meraki MX85");
    assert_eq!(said["device.model.name"], "WS-C3850-48P");
}

#[test]
fn a_scan_says_the_hardware_until_a_poll_reads_it() {
    let scanned = discovered(
        AFTER,
        json!({ "serialNumber": "FOC1932X0K1", "model": "WS-C2960X-48TS-L",
                "firmwareVersion": "15.2(7r)E", "softwareVersion": "15.2(7)E2" }),
    );
    let details = |more: Value| with(json!({ "discoveredDetails": scanned }), more);
    assert_each(
        "host.serial_number",
        &[
            (details(json!({})), Some("FOC1932X0K1")),
            (details(json!({ "serialNumber": "TYPED" })), Some("TYPED")),
            (
                details(
                    json!({ "serialNumber": "POLLED", "lastSnmpSeenAt": "2026-10-23T11:00:00+00:00" }),
                ),
                Some("POLLED"),
            ),
            (
                details(json!({ "serialNumber": "POLLED", "lastSnmpSeenAt": POLLED_AT })),
                Some("FOC1932X0K1"),
            ),
            // The controller's word comes after what a scan read.
            (
                json!({ "discoveredDetails": with(scanned.clone(), from_meraki(json!({ "serialNumber": "Q2XX-5384-0001" }))) }),
                Some("FOC1932X0K1"),
            ),
        ],
    );
    let said = attributes(&details(json!({})));
    assert_eq!(said["device.model.name"], "WS-C2960X-48TS-L");
    assert_eq!(said["device.firmware.version"], "15.2(7r)E");
    assert_eq!(said["os.version"], "15.2(7)E2");
}

#[test]
fn a_device_goes_by_its_own_name_and_never_by_its_address() {
    let named = |name: &str, source: &str| json!({ "hostname": "10.0.0.1", "discoveredName": name, "discoveredNameSource": source });
    let listed = discovered(BEFORE, json!({ "clientName": "kitchen-display-04" }));
    assert_each(
        "host.name",
        &[
            (
                json!({ "name": "10.241.124.1", "hostname": "10.241.124.1" }),
                None,
            ),
            (
                json!({ "sysName": "10.241.124.1", "hostname": "10.241.124.1" }),
                None,
            ),
            (
                json!({ "sysName": "localhost", "hostname": "10.0.0.1" }),
                None,
            ),
            (
                json!({ "name": "Store 12 WAN router", "hostname": "10.0.0.1" }),
                None,
            ),
            (
                json!({ "sysName": "localhost", "hostname": "10.0.0.7", "dnsName": "edge-07.example.com" }),
                Some("edge-07.example.com"),
            ),
            (
                json!({ "hostname": "core-sw-01.example.com" }),
                Some("core-sw-01.example.com"),
            ),
            (named("WB0024KDS03", "netbios-name"), Some("WB0024KDS03")),
            (named("core-sw-01", "system-name"), Some("core-sw-01")),
            (
                named("core-sw-01.example.com", "dns-name"),
                Some("core-sw-01.example.com"),
            ),
            (named("10.0.0.1", "address"), None),
            (
                json!({ "discoveredDetails": discovered(BEFORE, json!({
                    "netbiosName": "WB0012KDS03", "dnsName": "wb-0012-kds03.example.com" })) }),
                Some("WB0012KDS03"),
            ),
            (
                with(pinged_access_point(), json!({ "sysName": "lobby-ap-01" })),
                Some("lobby-ap-01"),
            ),
            (
                json!({ "discoveredDetails": listed }),
                Some("kitchen-display-04"),
            ),
            (
                json!({ "discoveredDetails": with(listed.clone(), from_meraki(json!({ "name": "Store 12 AP" }))) }),
                Some("Store 12 AP"),
            ),
        ],
    );
}

#[test]
fn an_address_is_an_address_and_a_dns_name_is_a_name() {
    let resolved = discovered(AFTER, json!({ "ipAddress": "10.0.0.1" }));
    assert_each(
        "host.ip",
        &[
            (json!({ "hostname": "2001:db8::1" }), Some("2001:db8::1")),
            (json!({ "hostname": "  10.0.0.1  " }), Some("10.0.0.1")),
            (json!({ "hostname": "256.0.0.1" }), None),
            (json!({ "hostname": "core-sw-01.example.com" }), None),
            (
                json!({ "hostname": "core-fw-01.example.com", "discoveredDetails": resolved }),
                Some("10.0.0.1"),
            ),
            (
                json!({ "hostname": "10.9.9.9", "discoveredDetails": resolved }),
                Some("10.9.9.9"),
            ),
            (
                with(
                    pinged_access_point(),
                    json!({ "hostname": "lobby-ap.example.com" }),
                ),
                Some("10.20.30.41"),
            ),
        ],
    );
    assert_each(
        "net.device.dns_name",
        &[
            (json!({ "hostname": "10.0.0.1" }), None),
            (json!({ "hostname": "core switch <1>" }), None),
            (
                json!({ "hostname": "core-fw-01.example.com" }),
                Some("core-fw-01.example.com"),
            ),
            (
                json!({ "hostname": "core.mgmt.example.com", "dnsName": "core.example.com" }),
                Some("core.example.com"),
            ),
            (
                json!({ "hostname": "10.0.0.1", "dnsName": "printer-3.example.com",
                        "discoveredDetails": discovered(BEFORE, json!({ "dnsName": "edge.example.com" })) }),
                Some("printer-3.example.com"),
            ),
        ],
    );
}

#[test]
fn a_mac_comes_from_the_surest_word_and_is_written_one_way() {
    let own = discovered(BEFORE, json!({ "ownMacAddress": "aa:bb:cc:06:25:ed" }));
    let scanned = discovered(AFTER, json!({ "scannedMacAddress": "00:1b:54:c2:7a:01" }));
    let arp = discovered(BEFORE, json!({ "macAddress": "00:1b:54:c2:7a:07" }));
    let dashboard = from_meraki(json!({ "macAddress": "aa:bb:cc:06:25:e8" }));
    let known = |details: Value| json!({ "discoveredDetails": details });
    assert_each(
        "host.mac",
        &[
            (
                json!({ "macAddress": "001b.54c2.7a01" }),
                Some("00-1B-54-C2-7A-01"),
            ),
            (
                json!({ "macAddress": "001B54C27A01" }),
                Some("00-1B-54-C2-7A-01"),
            ),
            (
                json!({ "macAddress": "see rack label" }),
                Some("see rack label"),
            ),
            (known(scanned.clone()), Some("00-1B-54-C2-7A-01")),
            (known(with(scanned, own.clone())), Some("AA-BB-CC-06-25-ED")),
            (
                known(with(own.clone(), dashboard.clone())),
                Some("AA-BB-CC-06-25-E8"),
            ),
            (
                known(with(with(own, dashboard), arp.clone())),
                Some("00-1B-54-C2-7A-07"),
            ),
            (
                with(known(arp), json!({ "macAddress": "00:1b:54:c2:7a:99" })),
                Some("00-1B-54-C2-7A-99"),
            ),
        ],
    );
}

#[test]
fn an_snmp_agent_is_no_maker_and_the_best_word_on_the_maker_is_said() {
    let listed = discovered(BEFORE, json!({ "vendor": "Sunnovo International" }));
    assert_each(
        "device.manufacturer",
        &[
            (json!({ "vendor": "Lantronix" }), Some("Lantronix")),
            (
                json!({ "vendor": "Cisco Systems, Inc.", "sysObjectId": "1.3.6.1.4.1.9.1.1745",
                        "sysDescr": "Cisco IOS Software, Version 15.0(2)SE11" }),
                Some("Cisco Systems, Inc."),
            ),
            (
                json!({ "vendor": "Broadcom", "sysObjectId": "1.3.6.1.4.1.4413.1.1.43",
                        "sysDescr": "EdgeSwitch 24-Port Lite, 1.9.3.5089037, Linux 3.6.5, 0.0.00.0000" }),
                Some("Ubiquiti"),
            ),
            (
                json!({ "vendor": "Net-SNMP", "sysObjectId": "1.3.6.1.4.1.8072.3.2.10",
                        "sysDescr": "Linux fw01 5.10.0-21-amd64 #1 SMP x86_64" }),
                None,
            ),
            (
                json!({ "vendor": "Net-SNMP", "discoveredDetails": listed }),
                Some("Sunnovo International"),
            ),
            (
                json!({ "sysObjectId": "1.3.6.1.4.1.9.1.1208", "discoveredDetails": listed }),
                Some("Cisco"),
            ),
        ],
    );
}

#[test]
fn a_system_is_told_by_the_maker_the_description_or_the_dashboard() {
    let model = |model: &str, firmware: &str| json!({ "discoveredDetails": from_meraki(json!({ "model": model, "firmwareVersion": firmware })) });
    assert_each(
        "os.name",
        &[
            (
                json!({ "sysObjectId": "1.3.6.1.4.1.12356.101.1.641", "sysDescr": "branch office" }),
                Some("FortiOS"),
            ),
            (
                json!({ "sysObjectId": ".1.3.6.1.4.1.14988.1" }),
                Some("RouterOS"),
            ),
            (
                json!({ "sysObjectId": "1.3.6.1.4.1.2604.5" }),
                Some("Sophos Firewall OS"),
            ),
            (json!({ "sysObjectId": "1.3.6.1.4.1.12356.1010" }), None),
            (model("MR46", "wireless-29-7"), Some("Meraki MR firmware")),
            (model("MT12", "wireless-29-7"), None),
            // The model is the device's own word: only its description tells the system.
            (
                with(model("MR46", ""), json!({ "deviceModel": "MR46" })),
                None,
            ),
        ],
    );
    assert_each(
        "os.version",
        &[
            (model("MX85", "wired-18-211-2"), Some("18.211.2")),
            (
                model("MX85", "Firmware locked. Please contact support."),
                None,
            ),
            (
                with(
                    model("MX85", "wired-18-211-2"),
                    json!({ "softwareVersion": "18.2" }),
                ),
                Some("18.2"),
            ),
        ],
    );
}

#[test]
fn a_type_is_the_role_the_map_draws() {
    let sd_wan = json!({ "roleKey": "sdWanEdge", "roleName": "SD-WAN Edge" });
    let gateway = json!({ "discoveredDetails": from_meraki(json!({ "model": "MG21", "productType": "cellularGateway" })) });
    let sensor = json!({ "discoveredDetails": from_meraki(json!({ "model": "MT10", "productType": "sensor" })) });
    assert_each(
        "device.type",
        &[
            (with(meraki_mx(), sd_wan), Some("SD-WAN Edge")),
            (
                json!({ "hostname": "10.0.0.9", "name": "edge-fw01" }),
                Some("Firewall"),
            ),
            (json!({ "hostname": "10.0.0.9" }), None),
            (gateway.clone(), Some("Router")),
            (sensor, None),
        ],
    );
    // A project's own name for the role.
    let roles = RoleNames::from([
        ("firewall".to_string(), "Security appliance".to_string()),
        ("router".to_string(), "WAN Router".to_string()),
    ]);
    for (record, name) in [
        (meraki_mx(), "Security appliance"),
        (gateway, "WAN Router"),
        (walked_switch(), "Switch"),
    ] {
        let record = record.as_object().cloned().unwrap_or_default();
        assert_eq!(
            network_device_attributes(&record, &roles)["device.type"],
            name
        );
    }
}

#[test]
fn a_long_value_is_cut_between_two_characters() {
    let place = format!("{}😀 and more", "x".repeat(255));
    assert_eq!(
        attributes(&json!({ "sysLocation": place }))["device.location"],
        "x".repeat(255)
    );
}
