//! The devices of Node's `NetworkDeviceRoleUtil.test.ts`, and the role each has.

use super::*;

fn role_of(signals: DeviceRoleSignals<'_>) -> &'static str {
    classify_device_role(&signals).unwrap_or("unknown")
}

fn by_model(model: &str) -> &'static str {
    role_of(DeviceRoleSignals {
        model: Some(model),
        ..DeviceRoleSignals::default()
    })
}

fn by_description(sys_descr: &str) -> &'static str {
    role_of(DeviceRoleSignals {
        sys_descr: Some(sys_descr),
        ..DeviceRoleSignals::default()
    })
}

fn by_object_id(oid: &str) -> &'static str {
    role_of(DeviceRoleSignals {
        sys_object_id: Some(oid),
        ..DeviceRoleSignals::default()
    })
}

fn by_name(name: &str) -> &'static str {
    role_of(DeviceRoleSignals {
        name: Some(name),
        ..DeviceRoleSignals::default()
    })
}

#[test]
fn every_pattern_is_read() {
    for rule in PRODUCTS.iter().chain(&*GENERICS).chain(&*OPERATING_SYSTEMS) {
        assert!(rule.pattern.is_read(), "{}", rule.role);
        assert!(rule.maker.as_ref().is_none_or(JsPattern::is_read));
    }
}

#[test]
fn a_product_family_tells_the_role() {
    for (model, role) in [
        ("Catalyst 2960X-48TS-L", SWITCH),
        ("WS-C3850-48P", SWITCH),
        ("Nexus 9336C-FX2", SWITCH),
        ("C9300L-24P", SWITCH),
        ("EX4300-48T", SWITCH),
        ("QFX5120", SWITCH),
        ("DCS-7050SX3-48YC8", SWITCH),
        ("FortiSwitch-124E", SWITCH),
        ("USW-24-PoE", SWITCH),
        ("SG350-28P", SWITCH),
        ("  CATALYST   2960X  ", SWITCH),
        ("ISR4331/K9", ROUTER),
        ("ASR1001-X", ROUTER),
        ("EdgeRouter 4", ROUTER),
        ("Catalyst 8300-1N1S-4T2X", ROUTER),
        ("C8500-12X", ROUTER),
        ("Catalyst 9800-40 Wireless", ACCESS_POINT),
        ("C9800-CL", ACCESS_POINT),
        ("AIR-CAP3702I-A-K9", ACCESS_POINT),
        ("FortiAP-231F", ACCESS_POINT),
        ("AP-515", ACCESS_POINT),
        ("FortiGate-60F", FIREWALL),
        ("PA-3220", FIREWALL),
        ("SRX345", FIREWALL),
        ("ASA5516-X", FIREWALL),
        ("Sophos SG 210", FIREWALL),
        ("A10 Thunder 3030S", LOAD_BALANCER),
        ("Synology DS1819+", STORAGE),
        ("PowerEdge R740", SERVER),
        ("HP LaserJet M607", PRINTER),
        // A model two makers have says nothing without the maker.
        ("MX100", "unknown"),
        ("Thunder 3030S", "unknown"),
    ] {
        assert_eq!(by_model(model), role, "{model}");
    }
    for (vendor, model, role) in [
        ("Cisco Meraki", "MX68", FIREWALL),
        ("Cisco Meraki", "MR46", ACCESS_POINT),
        ("Cisco Meraki", "MS225-48LP", SWITCH),
        ("Juniper Networks", "MX960", ROUTER),
    ] {
        let signals = DeviceRoleSignals {
            vendor: Some(vendor),
            model: Some(model),
            ..DeviceRoleSignals::default()
        };
        assert_eq!(role_of(signals), role, "{vendor} {model}");
    }
}

#[test]
fn a_description_tells_the_role() {
    for (description, role) in [
        ("MikroTik RouterOS CRS326-24G-2S+", SWITCH),
        ("RouterOS CCR1036-8G-2S+", ROUTER),
        ("Juniper Networks, Inc. mx240 JUNOS", ROUTER),
        ("Cisco Adaptive Security Appliance", FIREWALL),
        ("SonicWALL NSa 2700", FIREWALL),
        ("pfSense 2.7.0-RELEASE", FIREWALL),
        ("Cisco Aironet 1852i", ACCESS_POINT),
        ("U7-Pro 7.0.66.15934", ACCESS_POINT),
        ("U6+ 6.6.62.15214", ACCESS_POINT),
        ("UK-Ultra 6.6.65.15248", ACCESS_POINT),
        ("UAP-nanoHD 6.0.21.13673", ACCESS_POINT),
        ("AP230, HiveOS 8.2r1 build-190112", ACCESS_POINT),
        ("HiveAP330, HiveOS 6.5r8b build-171544", ACCESS_POINT),
        ("AP4000, IQ Engine 10.7r1 build-290455", ACCESS_POINT),
        ("Lobby-AP-2, IQ Engine 10.7r1", ACCESS_POINT),
        ("SR2024P, HiveOS 6.5r5 Honolulu build-133702", "unknown"),
        ("E7-2 Calix", "unknown"),
        ("BIG-IP 4000s", LOAD_BALANCER),
        ("NetApp Release 9.9", STORAGE),
        ("VMware ESXi 7.0.3", SERVER),
        ("HPE iLO 5", SERVER),
        ("AXIS P3245-LVE Network Camera", CAMERA),
        ("Cisco IP Phone 7961", PHONE),
        ("Cisco NX-OS(tm) m9100, Software (m9100-s6ek9-mz)", SWITCH),
        ("24-port Gigabit Switch", SWITCH),
        ("Linux app-3 5.4.0-91-generic x86_64", SERVER),
        ("Main office", "unknown"),
        ("", "unknown"),
    ] {
        assert_eq!(by_description(description), role, "{description}");
    }
}

#[test]
fn an_object_identifier_tells_the_role_of_a_maker_with_one() {
    for (oid, role) in [
        ("1.3.6.1.4.1.25461.2.3.18", FIREWALL),
        ("1.3.6.1.4.1.789.2.5", STORAGE),
        ("1.3.6.1.4.1.789", STORAGE),
        ("1.3.6.1.4.1.30065.1.3011", SWITCH),
        ("1.3.6.1.4.1.14988.1", ROUTER),
        (".1.3.6.1.4.1.3375.2.1.3", LOAD_BALANCER),
        ("1.3.6.1.4.1.11.2.3.9.1", PRINTER),
        ("1.3.6.1.4.1.14823.1.2.59", ACCESS_POINT),
        ("1.3.6.1.4.1.4329.15.1.1.13", ACCESS_POINT),
        // Brocade's and Cisco's switches of a storage network.
        ("1.3.6.1.4.1.1588.2.1.1.1", SWITCH),
        ("1.3.6.1.4.1.9.12.3.1.3.1491", SWITCH),
        ("1.3.6.1.4.1.9.12.3.1.3.1913", "unknown"),
        // One more digit is another maker; a maker of many kinds says nothing.
        ("1.3.6.1.4.1.7890.1", "unknown"),
        ("1.3.6.1.4.1.11.2.3.7.11", "unknown"),
        ("1.3.6.1.4.1.9.1.1745", "unknown"),
        ("1.3.6.1.4.1.14823.1.6.1", "unknown"),
    ] {
        assert_eq!(by_object_id(oid), role, "{oid}");
    }
}

#[test]
fn a_name_tells_the_role_by_its_whole_words() {
    for (name, role) in [
        ("core-rtr-1", ROUTER),
        ("dc1-gw01", ROUTER),
        ("idf2-sw-3", SWITCH),
        ("spine-01", SWITCH),
        ("CORE SW 1", SWITCH),
        ("core.sw.1", SWITCH),
        ("edge-fw01", FIREWALL),
        ("core_fw_1", FIREWALL),
        ("fw2.example.com", FIREWALL),
        ("bldg-a-ap-12", ACCESS_POINT),
        ("prod-lb-2", LOAD_BALANCER),
        ("srv-db-1", SERVER),
        ("nas-backup", STORAGE),
        ("lobby-cam-4", CAMERA),
        ("swansea-office", "unknown"),
        ("apex-1", "unknown"),
        ("device-42", "unknown"),
        ("192.0.2.40", "unknown"),
    ] {
        assert_eq!(by_name(name), role, "{name}");
    }
}

#[test]
fn the_better_evidence_wins() {
    let none = DeviceRoleSignals::default();
    for (signals, role) in [
        (
            DeviceRoleSignals {
                model: Some("Catalyst 2960X"),
                sys_descr: Some("Cisco IOS Software, IP Routing Base"),
                ..none
            },
            SWITCH,
        ),
        (
            DeviceRoleSignals {
                sys_descr: Some("FortiSwitch-148F"),
                sys_object_id: Some("1.3.6.1.4.1.12356.106.1.1"),
                ..none
            },
            SWITCH,
        ),
        (
            DeviceRoleSignals {
                sys_descr: Some("Linux-based security gateway appliance"),
                sys_object_id: Some("1.3.6.1.4.1.3375.2.1.3.4.10"),
                ..none
            },
            LOAD_BALANCER,
        ),
        (
            DeviceRoleSignals {
                sys_descr: Some("24-port Gigabit Switch"),
                name: Some("edge-fw01"),
                ..none
            },
            SWITCH,
        ),
        (
            DeviceRoleSignals {
                sys_name: Some("core-rtr-1"),
                name: Some("core-sw-1"),
                ..none
            },
            ROUTER,
        ),
        (
            DeviceRoleSignals {
                sys_descr: Some("Linux fw-edge-1 5.15.0 x86_64"),
                name: Some("fw-edge-1"),
                ..none
            },
            FIREWALL,
        ),
        (
            DeviceRoleSignals {
                sys_object_id: Some("1.3.6.1.4.1.8072.3.2.10"),
                name: Some("core-sw-2"),
                ..none
            },
            SWITCH,
        ),
        (
            DeviceRoleSignals {
                sys_descr: Some("E7 *21"),
                vendor: Some("Ubiquiti"),
                ..none
            },
            ACCESS_POINT,
        ),
    ] {
        assert_eq!(role_of(signals), role, "{signals:?}");
    }
}

#[test]
fn every_role_has_a_label() {
    let told = PRODUCTS
        .iter()
        .chain(&*GENERICS)
        .chain(&*OPERATING_SYSTEMS)
        .map(|rule| rule.role)
        .chain(OBJECT_ID_RULES.iter().map(|(_, role)| *role))
        .chain(NAME_WORDS.iter().map(|(role, _)| *role));
    for role in told {
        assert!(role_label(role).is_some(), "{role}");
    }
    assert_eq!(role_label("wirelessAccessPoint"), Some("Wireless AP"));
    assert_eq!(role_label("unknown"), None);
}
