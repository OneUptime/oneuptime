use super::*;
use crate::wire::SnmpInterface;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
use std::sync::Arc;
use tokio::net::UdpSocket;

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

fn mk_vb(oid: &str, value: SnmpValue) -> SnmpVarbind {
    SnmpVarbind {
        oid: oid.to_string(),
        value,
    }
}

fn mk_iface(idx: u32, name: &str, up: bool, if_type: Option<u32>) -> SnmpInterface {
    SnmpInterface {
        interface_index: idx,
        name: name.to_string(),
        alias: None,
        is_operationally_up: up,
        is_administratively_up: true,
        mac_address: None,
        interface_type: if_type,
        speed_in_bits_per_second: None,
        in_octets: None,
        out_octets: None,
        in_errors: None,
        out_errors: None,
        in_discards: None,
        out_discards: None,
        fibre_channel: None,
    }
}

// ---------------------------------------------------------------------------
// 1. Chassis ENTITY-MIB, Fibre Channel (Cisco + Brocade/FCMGMT), Optical DOM
// ---------------------------------------------------------------------------

#[test]
fn snmp_inventory_parsers_cover_chassis_fc_juniper_cisco_and_rfc_dom() -> TestResult {
    // Chassis entity info (class=3 chassis + fallback)
    let ent_vbs = vec![
        mk_vb(
            "1.3.6.1.2.1.47.1.1.1.1.2.1",
            SnmpValue::OctetString(b"Core Switch".to_vec()),
        ),
        mk_vb("1.3.6.1.2.1.47.1.1.1.1.5.1", SnmpValue::Integer(3)),
        mk_vb(
            "1.3.6.1.2.1.47.1.1.1.1.8.1",
            SnmpValue::OctetString(b"V02".to_vec()),
        ),
        mk_vb(
            "1.3.6.1.2.1.47.1.1.1.1.11.1",
            SnmpValue::OctetString(b"SN12345".to_vec()),
        ),
        mk_vb(
            "1.3.6.1.2.1.47.1.1.1.1.12.1",
            SnmpValue::OctetString(b"Cisco".to_vec()),
        ),
        mk_vb(
            "1.3.6.1.2.1.47.1.1.1.1.13.1",
            SnmpValue::OctetString(b"MDS-9148T".to_vec()),
        ),
    ];
    let chassis = parse_chassis_entity_info(&ent_vbs).ok_or("expected chassis info")?;
    assert_eq!(chassis["manufacturer"], "Cisco");
    assert_eq!(chassis["serialNumber"], "SN12345");
    assert!(parse_chassis_entity_info(&[mk_vb(
        "1.3.6.1.2.1.47.1.1.1.1.12.2",
        SnmpValue::OctetString(b"Arista".to_vec())
    ),])
    .is_some());

    // Cisco Fibre Channel ports (all port types 1..11, down reason, all 10 counters incl. 64-bit HC .43 > 32-bit .28)
    let ifaces = vec![
        mk_iface(10, "fc1/1", false, Some(FIBRE_CHANNEL_IF_TYPE)),
        mk_iface(11, "fc1/2", true, Some(FIBRE_CHANNEL_IF_TYPE)),
        mk_iface(20, "FC port 3/15", false, Some(FIBRE_CHANNEL_IF_TYPE)),
        mk_iface(21, "port-named", false, Some(FIBRE_CHANNEL_IF_TYPE)),
        mk_iface(22, "fc22", true, Some(FIBRE_CHANNEL_IF_TYPE)),
    ];
    let mut cisco_vbs = vec![
        mk_vb("1.3.6.1.4.1.9.9.289.1.1.2.1.3.10", SnmpValue::Integer(2)),
        mk_vb(
            "1.3.6.1.4.1.9.9.289.1.1.2.1.8.10",
            SnmpValue::OctetString(b"SFP not present".to_vec()),
        ),
        mk_vb("1.3.6.1.4.1.9.9.289.1.2.1.1.1.10", SnmpValue::Counter32(3)),
        mk_vb("1.3.6.1.4.1.9.9.289.1.2.1.1.2.10", SnmpValue::Counter32(4)),
        mk_vb("1.3.6.1.4.1.9.9.289.1.2.1.1.3.10", SnmpValue::Counter32(5)),
        mk_vb("1.3.6.1.4.1.9.9.289.1.2.1.1.5.10", SnmpValue::Counter32(6)),
        mk_vb("1.3.6.1.4.1.9.9.289.1.2.1.1.6.10", SnmpValue::Counter32(7)),
        mk_vb("1.3.6.1.4.1.9.9.289.1.2.1.1.26.10", SnmpValue::Counter32(8)),
        mk_vb("1.3.6.1.4.1.9.9.289.1.2.1.1.28.10", SnmpValue::Counter32(9)),
        mk_vb(
            "1.3.6.1.4.1.9.9.289.1.2.1.1.43.10",
            SnmpValue::Counter64(999),
        ),
        mk_vb(
            "1.3.6.1.4.1.9.9.289.1.2.1.1.35.10",
            SnmpValue::Counter32(10),
        ),
        mk_vb(
            "1.3.6.1.4.1.9.9.289.1.2.1.1.37.10",
            SnmpValue::OctetString(vec![0x00, 0x0b]),
        ),
    ];
    for (idx, pt) in [1, 3, 4, 5, 6, 7, 9, 10, 11].into_iter().enumerate() {
        cisco_vbs.push(mk_vb(
            &format!("1.3.6.1.4.1.9.9.289.1.1.2.1.3.{}", 100 + idx),
            SnmpValue::Integer(pt),
        ));
    }
    let cisco_parsed = parse_cisco_fibre_channel_ports(&cisco_vbs, &ifaces);
    let p10 = cisco_parsed.get(&10).ok_or("missing port 10")?;
    assert_eq!(p10.port_type.as_deref(), Some("F"));
    assert_eq!(p10.down_reason.as_deref(), Some("SFP not present"));
    assert_eq!(
        p10.counters.as_ref().and_then(|c| c.get("bbCreditZero")),
        Some(&999)
    );
    assert_eq!(
        p10.counters.as_ref().and_then(|c| c.get("creditLoss")),
        Some(&11)
    );

    // Brocade SW-MIB + FCMGMT-MIB (specifier match, name match, ifIndex fallback, all brcd_type & phy_state & op_status!)
    let mut sw_vbs = vec![
        mk_vb("1.3.6.1.4.1.1588.2.1.1.1.6.2.1.3.1", SnmpValue::Integer(4)), // No light
        mk_vb("1.3.6.1.4.1.1588.2.1.1.1.6.2.1.4.1", SnmpValue::Integer(2)), // Offline
        mk_vb(
            "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.20.1",
            SnmpValue::Counter32(10),
        ),
        mk_vb(
            "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.22.1",
            SnmpValue::Counter32(11),
        ),
        mk_vb(
            "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.26.1",
            SnmpValue::Counter32(12),
        ),
        mk_vb(
            "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.28.1",
            SnmpValue::Counter32(13),
        ),
        mk_vb(
            "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.37.1",
            SnmpValue::OctetString(b"3/15".to_vec()),
        ),
        mk_vb("1.3.6.1.4.1.1588.2.1.1.1.6.2.1.39.1", SnmpValue::Integer(4)),
        // Match by name + op_status fallback
        mk_vb("1.3.6.1.4.1.1588.2.1.1.1.6.2.1.3.2", SnmpValue::Integer(99)),
        mk_vb("1.3.6.1.4.1.1588.2.1.1.1.6.2.1.4.2", SnmpValue::Integer(4)), // Faulty
        mk_vb(
            "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.36.2",
            SnmpValue::OctetString(b"port-named".to_vec()),
        ),
        mk_vb("1.3.6.1.4.1.1588.2.1.1.1.6.2.1.39.2", SnmpValue::Integer(5)),
        // Match by ifIndex fallback (22)
        mk_vb("1.3.6.1.4.1.1588.2.1.1.1.6.2.1.4.22", SnmpValue::Integer(1)),
        mk_vb(
            "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.39.22",
            SnmpValue::Integer(7),
        ),
    ];
    let mut brcd_ifaces = ifaces.clone();
    for (k, (phy, op, bt)) in [
        (1, 2, 2),
        (2, 2, 3),
        (3, 2, 6),
        (5, 2, 8),
        (7, 2, 4),
        (8, 2, 4),
        (9, 2, 4),
        (10, 2, 4),
        (11, 2, 4),
        (14, 2, 4),
        (99, 3, 4),
        (99, 2, 4),
    ]
    .into_iter()
    .enumerate()
    {
        let idx = 50 + k as u32;
        brcd_ifaces.push(mk_iface(
            idx,
            &format!("fc{idx}"),
            false,
            Some(FIBRE_CHANNEL_IF_TYPE),
        ));
        sw_vbs.push(mk_vb(
            &format!("1.3.6.1.4.1.1588.2.1.1.1.6.2.1.3.{idx}"),
            SnmpValue::Integer(phy),
        ));
        sw_vbs.push(mk_vb(
            &format!("1.3.6.1.4.1.1588.2.1.1.1.6.2.1.4.{idx}"),
            SnmpValue::Integer(op),
        ));
        sw_vbs.push(mk_vb(
            &format!("1.3.6.1.4.1.1588.2.1.1.1.6.2.1.39.{idx}"),
            SnmpValue::Integer(bt),
        ));
    }
    let fc_stat_vbs = vec![
        mk_vb(
            "1.3.6.1.3.94.4.5.1.8.1.1",
            SnmpValue::OctetString(vec![0, 0, 0, 0, 0, 0, 0, 42]),
        ),
        mk_vb("1.3.6.1.3.94.4.5.1.28.1.1", SnmpValue::Counter64(43)),
        mk_vb("1.3.6.1.3.94.4.5.1.39.1.1", SnmpValue::Counter64(44)),
        mk_vb("1.3.6.1.3.94.4.5.1.40.1.1", SnmpValue::Counter64(45)),
        mk_vb("1.3.6.1.3.94.4.5.1.41.1.1", SnmpValue::Counter64(46)),
        mk_vb("1.3.6.1.3.94.4.5.1.43.1.1", SnmpValue::Counter64(47)),
        mk_vb("1.3.6.1.3.94.4.5.1.44.1.1", SnmpValue::Counter64(48)),
    ];
    let brcd = parse_brocade_fibre_channel_ports(&sw_vbs, &fc_stat_vbs, &brcd_ifaces);
    assert_eq!(
        brcd.get(&20).and_then(|p| p.down_reason.as_deref()),
        Some("No light")
    );
    assert_eq!(
        brcd.get(&20)
            .and_then(|p| p.counters.as_ref())
            .and_then(|c| c.get("bbCreditZero")),
        Some(&42)
    );
    assert_eq!(
        brcd.get(&21).and_then(|p| p.down_reason.as_deref()),
        Some("Faulty")
    );
    assert_eq!(
        brcd.get(&22).and_then(|p| p.port_type.as_deref()),
        Some("EX")
    );

    // Juniper DOM transceivers
    let jnx_vbs = vec![
        mk_vb(
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.5.10",
            SnmpValue::Integer(-350),
        ),
        mk_vb(
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.6.10",
            SnmpValue::Integer(6500),
        ),
        mk_vb(
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.7.10",
            SnmpValue::Integer(-200),
        ),
        mk_vb("1.3.6.1.4.1.2636.3.60.1.1.1.1.8.10", SnmpValue::Integer(34)),
        mk_vb(
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.16.10",
            SnmpValue::Integer(100),
        ),
        mk_vb(
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.17.10",
            SnmpValue::Integer(-1400),
        ),
        mk_vb("1.3.6.1.4.1.2636.3.60.1.1.1.1.18.10", SnmpValue::Integer(0)),
        mk_vb(
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.19.10",
            SnmpValue::Integer(-1000),
        ),
        mk_vb(
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.20.10",
            SnmpValue::Integer(100),
        ),
        mk_vb(
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.21.10",
            SnmpValue::Integer(-1200),
        ),
        mk_vb("1.3.6.1.4.1.2636.3.60.1.1.1.1.22.10", SnmpValue::Integer(0)),
        mk_vb(
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.23.10",
            SnmpValue::Integer(-800),
        ),
    ];
    let jnx = parse_juniper_dom_transceivers(&jnx_vbs);
    assert_eq!(jnx.len(), 1);
    assert_eq!(jnx[0].measurements.len(), 4);

    // Entity-sensor transceivers (all 5 DOM kinds: dBm, watts->dBm, celsius, volts, amps->mA + Cisco thresholds + scales 1..17!)
    for s in 1..=18 {
        assert!(entity_sensor_scale_factor(s) > 0.0);
    }
    assert!(watts_to_dbm(0.0).is_none());
    let dom_ent = vec![
        // Parent transceiver module 100 contained in port 10
        mk_vb(
            "1.3.6.1.2.1.47.1.1.1.1.2.100",
            SnmpValue::OctetString(b"10GBASE-LR SFP+".to_vec()),
        ),
        mk_vb("1.3.6.1.2.1.47.1.1.1.1.4.100", SnmpValue::Integer(10)),
        mk_vb("1.3.6.1.2.1.47.1.1.1.1.5.100", SnmpValue::Integer(9)),
        mk_vb(
            "1.3.6.1.2.1.47.1.1.1.1.7.100",
            SnmpValue::OctetString(b"fc1/1".to_vec()),
        ),
        mk_vb(
            "1.3.6.1.2.1.47.1.1.1.1.11.100",
            SnmpValue::OctetString(b"SFP-SN-1".to_vec()),
        ),
        mk_vb(
            "1.3.6.1.2.1.47.1.1.1.1.12.100",
            SnmpValue::OctetString(b"Finisar".to_vec()),
        ),
        mk_vb(
            "1.3.6.1.2.1.47.1.1.1.1.13.100",
            SnmpValue::OctetString(b"FTLX1475".to_vec()),
        ),
        // 5 child sensors under 100
        mk_vb("1.3.6.1.2.1.47.1.1.1.1.4.101", SnmpValue::Integer(100)),
        mk_vb(
            "1.3.6.1.2.1.47.1.1.1.1.7.101",
            SnmpValue::OctetString(b"Rx Power".to_vec()),
        ),
        mk_vb("1.3.6.1.2.1.47.1.1.1.1.4.102", SnmpValue::Integer(100)),
        mk_vb(
            "1.3.6.1.2.1.47.1.1.1.1.7.102",
            SnmpValue::OctetString(b"Tx Power".to_vec()),
        ),
        mk_vb("1.3.6.1.2.1.47.1.1.1.1.4.103", SnmpValue::Integer(100)),
        mk_vb(
            "1.3.6.1.2.1.47.1.1.1.1.7.103",
            SnmpValue::OctetString(b"Transceiver Temp".to_vec()),
        ),
        mk_vb("1.3.6.1.2.1.47.1.1.1.1.4.104", SnmpValue::Integer(100)),
        mk_vb(
            "1.3.6.1.2.1.47.1.1.1.1.7.104",
            SnmpValue::OctetString(b"Supply Voltage".to_vec()),
        ),
        mk_vb("1.3.6.1.2.1.47.1.1.1.1.4.105", SnmpValue::Integer(100)),
        mk_vb(
            "1.3.6.1.2.1.47.1.1.1.1.7.105",
            SnmpValue::OctetString(b"Laser Bias Current".to_vec()),
        ),
    ];
    let alias_vbs = vec![mk_vb(
        "1.3.6.1.2.1.47.1.3.2.1.2.10.0",
        SnmpValue::ObjectIdentifier("1.3.6.1.2.1.2.2.1.1.10".into()),
    )];
    let sensor_vbs = vec![
        // 101: dBm (-3.5)
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.1.101", SnmpValue::Integer(14)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.2.101", SnmpValue::Integer(9)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.3.101", SnmpValue::Integer(1)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.4.101", SnmpValue::Integer(-35)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.5.101", SnmpValue::Integer(1)),
        // 102: watts (0.5 mW -> ~ -3.01 dBm)
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.1.102", SnmpValue::Integer(6)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.2.102", SnmpValue::Integer(7)), // micro
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.3.102", SnmpValue::Integer(0)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.4.102", SnmpValue::Integer(500)),
        // 103: celsius
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.1.103", SnmpValue::Integer(8)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.4.103", SnmpValue::Integer(38)),
        // 104: volts
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.1.104", SnmpValue::Integer(3)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.2.104", SnmpValue::Integer(8)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.4.104", SnmpValue::Integer(3300)),
        // 105: amps -> mA
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.1.105", SnmpValue::Integer(5)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.2.105", SnmpValue::Integer(8)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.1.1.1.4.105", SnmpValue::Integer(12)),
    ];
    let th_vbs = vec![
        mk_vb("1.3.6.1.4.1.9.9.91.1.2.1.1.2.101.1", SnmpValue::Integer(30)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.2.1.1.3.101.1", SnmpValue::Integer(1)),
        mk_vb(
            "1.3.6.1.4.1.9.9.91.1.2.1.1.4.101.1",
            SnmpValue::Integer(-150),
        ),
        mk_vb("1.3.6.1.4.1.9.9.91.1.2.1.1.2.101.2", SnmpValue::Integer(10)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.2.1.1.3.101.2", SnmpValue::Integer(2)),
        mk_vb(
            "1.3.6.1.4.1.9.9.91.1.2.1.1.4.101.2",
            SnmpValue::Integer(-100),
        ),
        mk_vb("1.3.6.1.4.1.9.9.91.1.2.1.1.2.101.3", SnmpValue::Integer(10)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.2.1.1.3.101.3", SnmpValue::Integer(3)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.2.1.1.4.101.3", SnmpValue::Integer(0)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.2.1.1.2.101.4", SnmpValue::Integer(20)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.2.1.1.3.101.4", SnmpValue::Integer(4)),
        mk_vb("1.3.6.1.4.1.9.9.91.1.2.1.1.4.101.4", SnmpValue::Integer(20)),
    ];
    let dom = parse_entity_sensor_transceivers(
        "CISCO-ENTITY-SENSOR-MIB",
        &dom_ent,
        &alias_vbs,
        &sensor_vbs,
        &th_vbs,
        &ifaces,
    );
    assert_eq!(dom.len(), 1);
    assert_eq!(dom[0].measurements.len(), 5);
    assert_eq!(dom[0].vendor.as_deref(), Some("Finisar"));
    Ok(())
}

// ---------------------------------------------------------------------------
// 2. Live UDP mock agent driving walk_oid_tree, walk_fibre_channel_ports, walk_optical_transceivers
// ---------------------------------------------------------------------------

#[tokio::test]
async fn snmp_walk_and_live_fc_dom_walks_cover_udp_branches_and_errors() -> TestResult {
    // Bind local UDP SNMPv2c/v1 responder backed by a sorted MIB map!
    let mut mib: BTreeMap<String, SnmpValue> = BTreeMap::new();
    mib.insert(
        "1.3.6.1.2.1.1.1.0".into(),
        SnmpValue::OctetString(b"MockOS".to_vec()),
    );
    mib.insert(
        "1.3.6.1.2.1.1.2.0".into(),
        SnmpValue::Counter64(9_007_199_254_740_993),
    );
    mib.insert(
        "1.3.6.1.2.1.1.3.0".into(),
        SnmpValue::OctetString(vec![0xDE, 0xAD, 0xBE, 0xEF]),
    );
    mib.insert(
        "1.3.6.1.2.1.1.4.0".into(),
        SnmpValue::Opaque(vec![0x01, 0x02]),
    );
    mib.insert(
        "1.3.6.1.2.1.1.5.0".into(),
        SnmpValue::OctetString(vec![b'x'; SNMP_WALK_MAX_VALUE_LENGTH + 20]),
    );
    // Juniper DOM entries so walk_optical_transceivers hits Juniper path!
    mib.insert(
        "1.3.6.1.4.1.2636.3.60.1.1.1.1.5.10".into(),
        SnmpValue::Integer(-300),
    );
    // Cisco FC entry so walk_fibre_channel_ports hits Cisco path!
    mib.insert(
        "1.3.6.1.4.1.9.9.289.1.1.2.1.3.10".into(),
        SnmpValue::Integer(2),
    );

    let sock = UdpSocket::bind("127.0.0.1:0").await?;
    let port = sock.local_addr()?.port();
    let mode = Arc::new(Mutex::new("normal".to_string()));
    let stop = Arc::new(AtomicBool::new(false));
    let m_c = Arc::clone(&mode);
    let st_c = Arc::clone(&stop);
    let mut mib_entries: Vec<(String, SnmpValue)> = mib.into_iter().collect();
    mib_entries.sort_by(|a, b| compare_oid_str(&a.0, &b.0));

    let agent = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while !st_c.load(AtomicOrdering::SeqCst) {
            let Ok(Ok((len, peer))) =
                tokio::time::timeout(Duration::from_millis(50), sock.recv_from(&mut buf)).await
            else {
                continue;
            };
            let Ok(req) = decode_snmp_message(&buf[..len]) else {
                continue;
            };
            let cur_mode = m_c.lock().clone();
            let (err_st, vbs) = match cur_mode.as_str() {
                "auth_err" => (16, vec![]),
                "gen_err" => (5, vec![]),
                "non_inc" => (0, vec![mk_vb("1.3.6.1.2.1.1", SnmpValue::Integer(1))]),
                "v1_end" => (2, vec![]),
                _ => {
                    let req_oid = req.varbinds.first().map(|v| v.oid.as_str()).unwrap_or("");
                    let next = mib_entries
                        .iter()
                        .find(|(k, _)| compare_oid_str(k, req_oid) == Ordering::Greater);
                    match next {
                        Some((k, v)) => (0, vec![mk_vb(k, v.clone())]),
                        None => (0, vec![mk_vb("1.3.6.1.99.0", SnmpValue::EndOfMibView)]),
                    }
                }
            };
            if let Ok(reply) = encode_snmp_v1_v2c_message(
                req.version,
                req.community.as_deref().unwrap_or(""),
                PDU_GET_RESPONSE,
                req.request_id,
                err_st,
                0,
                &vbs,
            ) {
                let _ = sock.send_to(&reply, peer).await;
            }
        }
    });

    let cfg = SnmpPollConfig {
        hostname: "127.0.0.1".to_string(),
        port,
        version: SnmpVersion::V2c,
        community: "public".to_string(),
        v3_auth: None,
        config_error: None,
        oids: Vec::new(),
        tables: Vec::new(),
        monitor_interfaces: false,
        collect_transceivers: false,
        collect_endpoints: false,
        timeout: Duration::from_secs(2),
        retries: 0,
        read_system_info: false,
        get_chunk_size: 20,
        inventory_cache_key: None,
    };

    // Full walk -> complete (hits Counter64, binary hex, Opaque, truncated is_cut!)
    let w_full = walk_oid_tree(
        &cfg,
        &SnmpWalkRequest {
            root_oid: "1.3.6.1.2.1.1".to_string(),
            after_oid: None,
            max_oids: 20,
            time_budget_in_ms: 5_000,
            request_timeout_in_ms: 1_000,
            max_repetitions: 5,
            pause_between_requests_in_ms: 0,
        },
    )
    .await;
    assert_eq!(w_full.stop_reason, "complete");
    assert_eq!(w_full.rows.len(), 5);
    assert_eq!(w_full.rows[2].is_hex, Some(true));
    assert_eq!(w_full.rows[4].is_cut, Some(true));

    // oidLimit + after_oid cursor resume
    let w_lim = walk_oid_tree(
        &cfg,
        &SnmpWalkRequest {
            root_oid: "1.3.6.1.2.1.1".to_string(),
            after_oid: Some("1.3.6.1.2.1.1.1.0".to_string()),
            max_oids: 2,
            time_budget_in_ms: 5_000,
            request_timeout_in_ms: 1_000,
            max_repetitions: 5,
            pause_between_requests_in_ms: 1,
        },
    )
    .await;
    assert_eq!(w_lim.stop_reason, "oidLimit");
    assert!(w_lim.next_oid.is_some());

    // Error statuses: invalid OID, auth_err (16), gen_err (5), non-increasing OID, v1 noSuchName (2 -> complete)
    assert_eq!(
        walk_oid_tree(
            &cfg,
            &SnmpWalkRequest {
                root_oid: "bad-oid".into(),
                after_oid: None,
                max_oids: 5,
                time_budget_in_ms: 1000,
                request_timeout_in_ms: 500,
                max_repetitions: 5,
                pause_between_requests_in_ms: 0,
            }
        )
        .await
        .failure
        .as_ref()
        .map(|f| f.kind.as_str()),
        Some("configuration")
    );
    for (m, expected_stop, expected_kind) in [
        ("auth_err", "failed", Some("authentication")),
        ("gen_err", "failed", Some("agentError")),
        ("non_inc", "failed", Some("agentError")),
    ] {
        *mode.lock() = m.to_string();
        let r = walk_oid_tree(
            &cfg,
            &SnmpWalkRequest {
                root_oid: "1.3.6.1.2.1.1".into(),
                after_oid: None,
                max_oids: 5,
                time_budget_in_ms: 2000,
                request_timeout_in_ms: 500,
                max_repetitions: 5,
                pause_between_requests_in_ms: 0,
            },
        )
        .await;
        assert_eq!(r.stop_reason, expected_stop);
        assert_eq!(r.failure.as_ref().map(|f| f.kind.as_str()), expected_kind);
    }
    *mode.lock() = "v1_end".to_string();
    let cfg_v1 = SnmpPollConfig {
        version: SnmpVersion::V1,
        ..cfg.clone()
    };
    assert_eq!(
        walk_oid_tree(
            &cfg_v1,
            &SnmpWalkRequest {
                root_oid: "1.3.6.1.2.1.1".into(),
                after_oid: None,
                max_oids: 5,
                time_budget_in_ms: 2000,
                request_timeout_in_ms: 500,
                max_repetitions: 5,
                pause_between_requests_in_ms: 0,
            }
        )
        .await
        .stop_reason,
        "complete"
    );

    // Live walk_fibre_channel_ports & walk_optical_transceivers over the UDP agent!
    *mode.lock() = "normal".to_string();
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let mut sess = SnmpSession::from_config(target, &cfg).map_err(|e| e.to_string())?;
    let ifaces = vec![mk_iface(10, "fc1/1", true, Some(FIBRE_CHANNEL_IF_TYPE))];
    let fc_res = walk_fibre_channel_ports(
        &mut sess,
        Some("1.3.6.1.4.1.9.1"),
        &ifaces,
        Duration::from_secs(1),
    )
    .await;
    assert!(fc_res.contains_key(&10));
    let (dom_res, dom_src, _) = walk_optical_transceivers(
        &mut sess,
        Some("1.3.6.1.4.1.2636.1"),
        &ifaces,
        &[],
        Duration::from_secs(1),
    )
    .await;
    assert_eq!(dom_src.as_deref(), Some("JUNIPER-DOM-MIB"));
    assert_eq!(dom_res.map(|v| v.len()), Some(1));

    stop.store(true, AtomicOrdering::SeqCst);
    let _ = agent.await;
    Ok(())
}

#[tokio::test]
async fn snmp_d4_covers_walk_defaults_rfc_and_fallback_dom_and_usm_error_kinds() -> TestResult {
    // 1. Serde defaults on SnmpWalkRequest (covers all 5 default_walk_* functions!)
    let def_req: SnmpWalkRequest = serde_json::from_value(serde_json::json!({
        "rootOid": "1.3.6.1.2.1.1"
    }))?;
    assert_eq!(def_req.max_oids, SNMP_WALK_DEFAULT_MAX_OIDS);
    assert_eq!(def_req.time_budget_in_ms, SNMP_WALK_DEFAULT_TIME_BUDGET_MS);
    assert_eq!(
        def_req.request_timeout_in_ms,
        SNMP_WALK_DEFAULT_REQUEST_TIMEOUT_MS
    );
    assert_eq!(def_req.max_repetitions, SNMP_WALK_DEFAULT_MAX_REPETITIONS);
    assert_eq!(
        def_req.pause_between_requests_in_ms,
        SNMP_WALK_DEFAULT_PAUSE_MS
    );

    // 2. Live walk_optical_transceivers covering RFC ENTITY-SENSOR-MIB (step 4), fallback Juniper DOM (step 5), and empty walk!
    let sock = UdpSocket::bind("127.0.0.1:0").await?;
    let port = sock.local_addr()?.port();
    let stop = Arc::new(AtomicBool::new(false));
    let mode = Arc::new(parking_lot::Mutex::new("rfc".to_string()));
    let st_c = Arc::clone(&stop);
    let m_c = Arc::clone(&mode);

    let agent = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        let mut rfc_mib = vec![
            mk_vb(
                "1.3.6.1.2.1.47.1.1.1.1.2.100",
                SnmpValue::OctetString(b"Ethernet1/1".to_vec()),
            ),
            mk_vb(
                "1.3.6.1.2.1.47.1.1.1.1.2.101",
                SnmpValue::OctetString(b"Ethernet1/1 Rx Power".to_vec()),
            ),
            mk_vb("1.3.6.1.2.1.47.1.1.1.1.4.101", SnmpValue::Integer(100)),
            mk_vb(
                "1.3.6.1.2.1.47.1.1.1.1.7.100",
                SnmpValue::OctetString(b"Ethernet1/1".to_vec()),
            ),
            mk_vb(
                "1.3.6.1.2.1.47.1.1.1.1.7.101",
                SnmpValue::OctetString(b"Ethernet1/1 Rx Power".to_vec()),
            ),
            // ENTITY-SENSOR-MIB (1.3.6.1.2.1.99.1.1.1.{1,2,3,4,5})
            mk_vb("1.3.6.1.2.1.99.1.1.1.1.101", SnmpValue::Integer(6)), // watts
            mk_vb("1.3.6.1.2.1.99.1.1.1.2.101", SnmpValue::Integer(6)), // milli
            mk_vb("1.3.6.1.2.1.99.1.1.1.3.101", SnmpValue::Integer(3)), // precision 3
            mk_vb("1.3.6.1.2.1.99.1.1.1.4.101", SnmpValue::Integer(500)), // 0.5 mW -> -3.01 dBm
            mk_vb("1.3.6.1.2.1.99.1.1.1.5.101", SnmpValue::Integer(1)), // ok
        ];
        rfc_mib.sort_by(|a, b| compare_oid_str(&a.oid, &b.oid));

        let mut jnx_mib = vec![
            mk_vb(
                "1.3.6.1.4.1.2636.3.60.1.1.1.1.5.20",
                SnmpValue::Integer(-450),
            ),
            mk_vb(
                "1.3.6.1.4.1.2636.3.60.1.1.1.1.7.20",
                SnmpValue::Integer(-200),
            ),
            mk_vb("1.3.6.1.4.1.2636.3.60.1.1.1.1.8.20", SnmpValue::Integer(35)),
        ];
        jnx_mib.sort_by(|a, b| compare_oid_str(&a.oid, &b.oid));

        while !st_c.load(AtomicOrdering::SeqCst) {
            let Ok(Ok((n, peer))) =
                tokio::time::timeout(Duration::from_millis(40), sock.recv_from(&mut buf)).await
            else {
                continue;
            };
            let Ok(req) = decode_snmp_message(&buf[..n]) else {
                continue;
            };
            let m = m_c.lock().clone();
            let table: &[SnmpVarbind] = match m.as_str() {
                "rfc" => &rfc_mib,
                "jnx_fallback" => &jnx_mib,
                _ => &[],
            };
            let req_oid = req.varbinds.first().map(|v| v.oid.as_str()).unwrap_or("");
            let next: Vec<SnmpVarbind> = table
                .iter()
                .filter(|e| compare_oid_str(&e.oid, req_oid) == std::cmp::Ordering::Greater)
                .take(4)
                .cloned()
                .collect();
            let vbs = if next.is_empty() {
                vec![mk_vb(req_oid, SnmpValue::EndOfMibView)]
            } else {
                next
            };
            if let Ok(reply) = encode_snmp_v1_v2c_message(
                req.version,
                req.community.as_deref().unwrap_or("public"),
                PDU_GET_RESPONSE,
                req.request_id,
                0,
                0,
                &vbs,
            ) {
                let _ = sock.send_to(&reply, peer).await;
            }
        }
    });

    let cfg = SnmpPollConfig {
        hostname: "127.0.0.1".into(),
        port,
        version: SnmpVersion::V2c,
        community: "public".into(),
        v3_auth: None,
        config_error: None,
        oids: Vec::new(),
        tables: Vec::new(),
        monitor_interfaces: false,
        collect_transceivers: false,
        collect_endpoints: false,
        timeout: Duration::from_secs(1),
        retries: 0,
        get_chunk_size: 20,
        inventory_cache_key: None,
        read_system_info: false,
    };
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let mut sess = SnmpSession::from_config(target, &cfg).map_err(|e| e.to_string())?;
    let ifaces = vec![mk_iface(20, "Ethernet1/1", true, Some(6))];

    // Step 4: ENTITY-SENSOR-MIB (non-Juniper sysObjectID)
    let (rfc_res, rfc_src, _) = walk_optical_transceivers(
        &mut sess,
        Some("1.3.6.1.4.1.30065.1"),
        &ifaces,
        &[],
        Duration::from_secs(1),
    )
    .await;
    assert_eq!(rfc_src.as_deref(), Some("ENTITY-SENSOR-MIB"));
    assert_eq!(rfc_res.map(|v| v.len()), Some(1));

    // Step 5: Fallback Juniper DOM even with non-Juniper sysObjectID!
    *mode.lock() = "jnx_fallback".to_string();
    let (fb_res, fb_src, _) = walk_optical_transceivers(
        &mut sess,
        Some("1.3.6.1.4.1.99999.1"),
        &ifaces,
        &[],
        Duration::from_secs(1),
    )
    .await;
    assert_eq!(fb_src.as_deref(), Some("JUNIPER-DOM-MIB"));
    assert_eq!(fb_res.map(|v| v.len()), Some(1));

    // Empty agent -> Some(vec![])
    *mode.lock() = "empty".to_string();
    let (empty_res, empty_src, empty_err) =
        walk_optical_transceivers(&mut sess, None, &ifaces, &[], Duration::from_secs(1)).await;
    assert_eq!(empty_res.map(|v| v.len()), Some(0));
    assert!(empty_src.is_none() && empty_err.is_none());

    stop.store(true, AtomicOrdering::SeqCst);
    let _ = agent.await;
    Ok(())
}

#[tokio::test]
async fn snmp_b7_covers_session_get_scalars_and_walk_subtree_error_truncation_paths() -> TestResult
{
    let sock = UdpSocket::bind("127.0.0.1:0").await?;
    let port = sock.local_addr()?.port();
    let stop = Arc::new(AtomicBool::new(false));
    let mode = Arc::new(parking_lot::Mutex::new("scalars_mixed".to_string()));
    let st_c = Arc::clone(&stop);
    let m_c = Arc::clone(&mode);

    let agent = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while !st_c.load(AtomicOrdering::SeqCst) {
            let Ok(Ok((n, peer))) =
                tokio::time::timeout(Duration::from_millis(40), sock.recv_from(&mut buf)).await
            else {
                continue;
            };
            let Ok(req) = decode_snmp_message(&buf[..n]) else {
                continue;
            };
            let m = m_c.lock().clone();
            let (pdu, err_st, err_idx, vbs) = match m.as_str() {
                "scalars_mixed" => (
                    PDU_GET_RESPONSE,
                    0,
                    0,
                    vec![
                        mk_vb("1.3.6.1.2.1.1.1.0", SnmpValue::OctetString(b"ok".to_vec())),
                        mk_vb("1.3.6.1.2.1.1.2.0", SnmpValue::NoSuchObject),
                        mk_vb("1.3.6.1.2.1.1.3.0", SnmpValue::NoSuchInstance),
                        mk_vb("1.3.6.1.2.1.1.4.0", SnmpValue::EndOfMibView),
                    ],
                ),
                "err_status" => (
                    PDU_GET_RESPONSE,
                    16,
                    1,
                    vec![mk_vb("1.3.6.1.2.1.1.1.0", SnmpValue::Null)],
                ),
                "v1_nosuch" => (
                    PDU_GET_RESPONSE,
                    2,
                    1,
                    vec![mk_vb("1.3.6.1.2.1.1.1.0", SnmpValue::Null)],
                ),
                "empty_vbs" => (PDU_GET_RESPONSE, 0, 0, Vec::new()),
                "non_increasing" => (
                    PDU_GET_RESPONSE,
                    0,
                    0,
                    vec![mk_vb("1.3.6.1.2.1.1", SnmpValue::Integer(1))],
                ),
                "truncate" => (
                    PDU_GET_RESPONSE,
                    0,
                    0,
                    vec![
                        mk_vb("1.3.6.1.2.1.1.1.0", SnmpValue::Integer(1)),
                        mk_vb("1.3.6.1.2.1.1.2.0", SnmpValue::Integer(2)),
                        mk_vb("1.3.6.1.2.1.1.3.0", SnmpValue::Integer(3)),
                    ],
                ),
                "report" => (
                    PDU_REPORT,
                    0,
                    0,
                    vec![mk_vb("1.3.6.1.6.3.15.1.1.3.0", SnmpValue::Counter32(1))],
                ),
                _ => (
                    PDU_GET_RESPONSE,
                    0,
                    0,
                    vec![mk_vb("1.3.6.1.99.0", SnmpValue::EndOfMibView)],
                ),
            };
            if let Ok(reply) = encode_snmp_v1_v2c_message(
                req.version,
                req.community.as_deref().unwrap_or("public"),
                pdu,
                req.request_id,
                err_st,
                err_idx,
                &vbs,
            ) {
                let _ = sock.send_to(&reply, peer).await;
            }
        }
    });

    let cfg = SnmpPollConfig {
        hostname: "127.0.0.1".into(),
        port,
        version: SnmpVersion::V2c,
        community: "public".into(),
        v3_auth: None,
        config_error: None,
        oids: Vec::new(),
        tables: Vec::new(),
        monitor_interfaces: false,
        collect_transceivers: false,
        collect_endpoints: false,
        timeout: Duration::from_secs(1),
        retries: 0,
        get_chunk_size: 20,
        inventory_cache_key: None,
        read_system_info: false,
    };
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let mut sess = SnmpSession::from_config(target, &cfg).map_err(|e| e.to_string())?;

    // get_scalars filters out NoSuchObject/NoSuchInstance/EndOfMibView
    let got = sess
        .get_scalars(&["1.3.6.1.2.1.1.1.0".into()], Duration::from_secs(1))
        .await
        .map_err(|e| e.0)?;
    assert_eq!(got.len(), 1);

    // get_scalars error_status != 0
    *mode.lock() = "err_status".to_string();
    assert!(sess
        .get_scalars(&["1.3.6.1.2.1.1.1.0".into()], Duration::from_secs(1))
        .await
        .is_err());

    // walk_subtree_with_truncation: error_status != 0, empty_vbs, non_increasing, truncate, report, v1 noSuchName!
    assert!(sess
        .walk_subtree("1.3.6.1.2.1.1", 10, Duration::from_secs(1), 5)
        .await
        .is_err());

    *mode.lock() = "empty_vbs".to_string();
    assert!(sess
        .walk_subtree("1.3.6.1.2.1.1", 10, Duration::from_secs(1), 5)
        .await
        .map_err(|e| e.0)?
        .is_empty());

    *mode.lock() = "non_increasing".to_string();
    assert!(sess
        .walk_subtree("1.3.6.1.2.1.1", 10, Duration::from_secs(1), 5)
        .await
        .is_err());

    *mode.lock() = "truncate".to_string();
    let (trunc_vbs, was_trunc) = sess
        .walk_subtree_with_truncation("1.3.6.1.2.1.1", 2, Duration::from_secs(1), 5)
        .await
        .map_err(|e| e.0)?;
    assert_eq!(trunc_vbs.len(), 2);
    assert!(was_trunc);

    *mode.lock() = "report".to_string();
    assert!(sess
        .walk_subtree("1.3.6.1.2.1.1", 10, Duration::from_secs(1), 5)
        .await
        .is_err());

    *mode.lock() = "v1_nosuch".to_string();
    let cfg_v1 = SnmpPollConfig {
        version: SnmpVersion::V1,
        ..cfg
    };
    let mut sess_v1 = SnmpSession::from_config(target, &cfg_v1).map_err(|e| e.to_string())?;
    assert!(sess_v1
        .walk_subtree("1.3.6.1.2.1.1", 10, Duration::from_secs(1), 5)
        .await
        .map_err(|e| e.0)?
        .is_empty());

    stop.store(true, AtomicOrdering::SeqCst);
    let _ = agent.await;
    Ok(())
}

#[tokio::test]
async fn snmp_topology_covers_parsers_cache_and_live_walks() -> TestResult {
    // 1. Pure helpers in monitors/snmp/topology.rs
    assert_eq!(
        topology::normalize_ipv4_str(" 10.0.0.1 "),
        Some("10.0.0.1".into())
    );
    assert_eq!(topology::normalize_ipv4_str("0.0.0.0"), None);
    assert_eq!(topology::normalize_ipv4_str("bad"), None);

    assert_eq!(
        topology::snmp_value_to_ipv4(&SnmpValue::IpAddress(Ipv4Addr::new(10, 1, 2, 3))),
        Some("10.1.2.3".into())
    );
    assert_eq!(
        topology::snmp_value_to_ipv4(&SnmpValue::IpAddress(Ipv4Addr::UNSPECIFIED)),
        None
    );
    assert_eq!(
        topology::snmp_value_to_ipv4(&SnmpValue::OctetString(vec![192, 168, 1, 5])),
        Some("192.168.1.5".into())
    );
    assert_eq!(
        topology::snmp_value_to_ipv4(&SnmpValue::OctetString(b"172.16.0.9".to_vec())),
        Some("172.16.0.9".into())
    );
    assert_eq!(topology::snmp_value_to_ipv4(&SnmpValue::Integer(1)), None);

    assert_eq!(
        topology::snmp_value_to_six_octet_mac(&SnmpValue::OctetString(vec![
            0xaa, 0xbb, 0xcc, 1, 2, 3
        ])),
        Some("aa:bb:cc:01:02:03".into())
    );
    assert_eq!(
        topology::snmp_value_to_six_octet_mac(&SnmpValue::OctetString(vec![0; 6])),
        None
    );
    assert_eq!(
        topology::snmp_value_to_six_octet_mac(&SnmpValue::OctetString(vec![1, 2])),
        None
    );
    assert_eq!(
        topology::snmp_value_to_six_octet_mac(&SnmpValue::Integer(1)),
        None
    );

    assert_eq!(
        topology::mac_from_decimal_parts(&["10", "20", "30", "40", "50", "60"]),
        Some("0a:14:1e:28:32:3c".into())
    );
    assert_eq!(
        topology::mac_from_decimal_parts(&["0", "0", "0", "0", "0", "0"]),
        None
    );
    assert_eq!(topology::mac_from_decimal_parts(&["1", "2"]), None);
    assert_eq!(
        topology::mac_from_decimal_parts(&["999", "0", "0", "0", "0", "1"]),
        None
    );
    assert_eq!(
        topology::ipv4_from_decimal_parts(&["10", "0", "0", "1"]),
        Some("10.0.0.1".into())
    );
    assert_eq!(
        topology::ipv4_from_decimal_parts(&["0", "0", "0", "0"]),
        None
    );
    assert_eq!(topology::ipv4_from_decimal_parts(&["10", "0"]), None);

    for v in [
        SnmpValue::NoSuchObject,
        SnmpValue::NoSuchInstance,
        SnmpValue::EndOfMibView,
        SnmpValue::Null,
        SnmpValue::OctetString(b"   ".to_vec()),
    ] {
        assert_eq!(topology::clean_display_string(&v), None);
    }
    assert_eq!(
        topology::clean_display_string(&SnmpValue::OctetString(b" sw1 ".to_vec())),
        Some("sw1".into())
    );
    assert_eq!(topology::lldp_join_key("1.2.3"), Some("2.3".into()));
    assert_eq!(topology::lldp_join_key("1.2"), None);
    assert_eq!(topology::lldp_join_key("1..3"), None);

    // 2. LLDP, CDP, ARP, Q-BRIDGE FDB, dot1d FDB, base port map parsers
    let lldp = parse_lldp_neighbors(
        &[
            mk_vb(
                "1.0.8802.1.1.2.1.4.1.1.5.100.7.1",
                SnmpValue::OctetString(b"ch1".to_vec()),
            ),
            mk_vb(
                "1.0.8802.1.1.2.1.4.1.1.7.100.7.1",
                SnmpValue::OctetString(b"Gi0/1".to_vec()),
            ),
            mk_vb(
                "1.0.8802.1.1.2.1.4.1.1.9.100.7.1",
                SnmpValue::OctetString(b"peer-sw".to_vec()),
            ),
            mk_vb(
                "1.0.8802.1.1.2.1.4.1.1.9.single",
                SnmpValue::OctetString(b"short".to_vec()),
            ),
            mk_vb("1.3.6.1.999.1", SnmpValue::Integer(1)),
        ],
        &[
            mk_vb(
                "1.0.8802.1.1.2.1.4.2.1.3.100.7.1.1.4.10.0.0.2",
                SnmpValue::Integer(1),
            ),
            mk_vb(
                "1.0.8802.1.1.2.1.4.2.1.3.100.7.1.2.4.10.0.0.3",
                SnmpValue::Integer(1),
            ), // wrong subtype
            mk_vb(
                "1.0.8802.1.1.2.1.4.2.1.3.100.7.1.1.4.0.0.0.0",
                SnmpValue::Integer(1),
            ), // unspecified
            mk_vb("1.0.8802.1.1.2.1.4.2.1.3.short", SnmpValue::Integer(1)),
        ],
    );
    assert_eq!(lldp.len(), 2);
    assert_eq!(lldp[0].remote_ip_address.as_deref(), Some("10.0.0.2"));

    let cdp = parse_cdp_neighbors(&[
        mk_vb("1.3.6.1.4.1.9.9.23.1.2.1.1.3.4.1", SnmpValue::Integer(1)),
        mk_vb(
            "1.3.6.1.4.1.9.9.23.1.2.1.1.4.4.1",
            SnmpValue::OctetString(vec![10, 0, 0, 5]),
        ),
        mk_vb(
            "1.3.6.1.4.1.9.9.23.1.2.1.1.6.4.1",
            SnmpValue::OctetString(b"rtr1".to_vec()),
        ),
        mk_vb(
            "1.3.6.1.4.1.9.9.23.1.2.1.1.7.4.1",
            SnmpValue::OctetString(b"Eth1/1".to_vec()),
        ),
        mk_vb(
            "1.3.6.1.4.1.9.9.23.1.2.1.1.8.4.1",
            SnmpValue::OctetString(b"Nexus".to_vec()),
        ),
        mk_vb("1.3.6.1.4.1.9.9.23.1.2.1.1.3.5.1", SnmpValue::Integer(2)),
        mk_vb(
            "1.3.6.1.4.1.9.9.23.1.2.1.1.6.5.1",
            SnmpValue::OctetString(b"rtr2".to_vec()),
        ),
        mk_vb("1.3.6.1.999.1", SnmpValue::Integer(1)),
    ]);
    assert_eq!(cdp.len(), 2);

    let arps = parse_arp_entries(&[
        // Complete with composite suffix fallback (no col 1 / col 3)
        mk_vb(
            "1.3.6.1.2.1.4.22.1.2.9.10.0.0.10",
            SnmpValue::OctetString(vec![1, 2, 3, 4, 5, 6]),
        ),
        mk_vb("1.3.6.1.2.1.4.22.1.4.9.10.0.0.10", SnmpValue::Integer(3)),
        // Explicit cols + static(4)
        mk_vb("1.3.6.1.2.1.4.22.1.1.11", SnmpValue::Integer(11)),
        mk_vb(
            "1.3.6.1.2.1.4.22.1.2.11",
            SnmpValue::OctetString(vec![2, 3, 4, 5, 6, 7]),
        ),
        mk_vb(
            "1.3.6.1.2.1.4.22.1.3.11",
            SnmpValue::IpAddress(Ipv4Addr::new(10, 0, 0, 11)),
        ),
        mk_vb("1.3.6.1.2.1.4.22.1.4.11", SnmpValue::Integer(4)),
        // None media_type kept
        mk_vb(
            "1.3.6.1.2.1.4.22.1.2.12.10.0.0.12",
            SnmpValue::OctetString(vec![3, 4, 5, 6, 7, 8]),
        ),
        // invalid(2) skipped
        mk_vb(
            "1.3.6.1.2.1.4.22.1.2.13.10.0.0.13",
            SnmpValue::OctetString(vec![4, 5, 6, 7, 8, 9]),
        ),
        mk_vb("1.3.6.1.2.1.4.22.1.4.13.10.0.0.13", SnmpValue::Integer(2)),
        // incomplete (short suffix, no col 1/3) skipped
        mk_vb(
            "1.3.6.1.2.1.4.22.1.2.14",
            SnmpValue::OctetString(vec![5, 6, 7, 8, 9, 10]),
        ),
        mk_vb("1.3.6.1.999.1", SnmpValue::Integer(1)),
    ]);
    assert_eq!(arps.len(), 3);

    let qfdb = parse_qbridge_fdb_entries(&[
        mk_vb(
            "1.3.6.1.2.1.17.7.1.2.2.1.2.100.1.2.3.4.5.6",
            SnmpValue::Integer(7),
        ),
        mk_vb(
            "1.3.6.1.2.1.17.7.1.2.2.1.3.100.1.2.3.4.5.6",
            SnmpValue::Integer(3),
        ),
        // >7 parts (vlan_id=None)
        mk_vb(
            "1.3.6.1.2.1.17.7.1.2.2.1.2.1.100.1.2.3.4.5.7",
            SnmpValue::Integer(8),
        ),
        mk_vb(
            "1.3.6.1.2.1.17.7.1.2.2.1.3.1.100.1.2.3.4.5.7",
            SnmpValue::Integer(3),
        ),
        // non-learned skipped, missing port skipped, short suffix skipped, zero mac skipped
        mk_vb(
            "1.3.6.1.2.1.17.7.1.2.2.1.3.100.1.2.3.4.5.8",
            SnmpValue::Integer(1),
        ),
        mk_vb(
            "1.3.6.1.2.1.17.7.1.2.2.1.3.100.1.2.3.4.5.9",
            SnmpValue::Integer(3),
        ),
        mk_vb("1.3.6.1.2.1.17.7.1.2.2.1.2.short", SnmpValue::Integer(9)),
        mk_vb("1.3.6.1.2.1.17.7.1.2.2.1.3.short", SnmpValue::Integer(3)),
        mk_vb(
            "1.3.6.1.2.1.17.7.1.2.2.1.2.100.0.0.0.0.0.0",
            SnmpValue::Integer(9),
        ),
        mk_vb(
            "1.3.6.1.2.1.17.7.1.2.2.1.3.100.0.0.0.0.0.0",
            SnmpValue::Integer(3),
        ),
        mk_vb("1.3.6.1.999.1", SnmpValue::Integer(1)),
    ]);
    assert_eq!(qfdb.len(), 2);

    let dfdb = parse_dot1d_fdb_entries(&[
        mk_vb(
            "1.3.6.1.2.1.17.4.3.1.1.1.2.3.4.5.6",
            SnmpValue::OctetString(vec![1, 2, 3, 4, 5, 6]),
        ),
        mk_vb("1.3.6.1.2.1.17.4.3.1.2.1.2.3.4.5.6", SnmpValue::Integer(12)),
        mk_vb("1.3.6.1.2.1.17.4.3.1.3.1.2.3.4.5.6", SnmpValue::Integer(3)),
        // suffix MAC fallback (no col 1)
        mk_vb("1.3.6.1.2.1.17.4.3.1.2.2.3.4.5.6.7", SnmpValue::Integer(13)),
        mk_vb("1.3.6.1.2.1.17.4.3.1.3.2.3.4.5.6.7", SnmpValue::Integer(3)),
        // bad status / missing port / bad mac
        mk_vb("1.3.6.1.2.1.17.4.3.1.3.9.9.9.9.9.9", SnmpValue::Integer(1)),
        mk_vb("1.3.6.1.2.1.17.4.3.1.3.8.8.8.8.8.8", SnmpValue::Integer(3)),
        mk_vb("1.3.6.1.2.1.17.4.3.1.2.bad", SnmpValue::Integer(14)),
        mk_vb("1.3.6.1.2.1.17.4.3.1.3.bad", SnmpValue::Integer(3)),
        mk_vb("1.3.6.1.999.1", SnmpValue::Integer(1)),
    ]);
    assert_eq!(dfdb.len(), 2);

    let bpmap = parse_base_port_map(&[
        mk_vb("1.3.6.1.2.1.17.1.4.1.2.12", SnmpValue::Integer(101)),
        mk_vb("1.3.6.1.2.1.17.1.4.1.2.bad", SnmpValue::Integer(102)),
        mk_vb("1.3.6.1.999.1", SnmpValue::Integer(1)),
    ]);
    assert_eq!(bpmap.get(&12), Some(&101));

    // 3. SnmpInventoryCache lifecycle: record (with/without uptime), eviction, get_valid (reboot/identity/TTL/hit), clear
    let cache = SnmpInventoryCache::new(1, Duration::from_secs(60));
    let t0 = Instant::now();
    let sys_no_up = SnmpSystemInfo {
        sys_descr: Some("IOS".into()),
        sys_object_id: Some("1.3.6.1.4.1.9".into()),
        sys_up_time_seconds: None,
        sys_contact: None,
        sys_name: Some("sw1".into()),
        sys_location: None,
        snmp_engine_id: None,
    };
    cache.record("d0", &sys_no_up, None, Vec::new(), t0);
    assert!(cache.get_valid("d0", Some(&sys_no_up), t0).is_none());
    assert!(cache.get_valid("d0", None, t0).is_none());

    let mut sys1 = SnmpSystemInfo {
        sys_up_time_seconds: Some(100),
        ..sys_no_up.clone()
    };
    cache.record(
        "d1",
        &sys1,
        Some(serde_json::json!({"ok": true})),
        Vec::new(),
        t0,
    );
    // Evicts d1 when d2 inserted (max_entries=1)
    cache.record("d2", &sys1, None, Vec::new(), t0);
    assert!(cache.get_valid("d1", Some(&sys1), t0).is_none());
    // Valid hit advancing uptime
    sys1.sys_up_time_seconds = Some(200);
    assert!(cache
        .get_valid("d2", Some(&sys1), t0 + Duration::from_secs(10))
        .is_some());
    // Reboot (uptime decreased) -> None
    sys1.sys_up_time_seconds = Some(50);
    assert!(cache
        .get_valid("d2", Some(&sys1), t0 + Duration::from_secs(20))
        .is_none());
    // TTL expired -> None
    sys1.sys_up_time_seconds = Some(300);
    assert!(cache
        .get_valid("d2", Some(&sys1), t0 + Duration::from_secs(61))
        .is_none());
    // Identity mismatch -> None
    let mut sys_diff = sys1.clone();
    sys_diff.sys_name = Some("sw2".into());
    assert!(cache
        .get_valid("d2", Some(&sys_diff), t0 + Duration::from_secs(5))
        .is_none());
    cache.clear();
    assert!(cache
        .get_valid("d2", Some(&sys1), t0 + Duration::from_secs(5))
        .is_none());

    // 4. Live UDP fake SNMP agent covering walk_if_mib_interfaces, walk_lldp/cdp/arp/fdb_entries
    let sock = UdpSocket::bind("127.0.0.1:0").await?;
    let port = sock.local_addr()?.port();
    let mode = Arc::new(parking_lot::Mutex::new("fail".to_string()));
    let mode_c = Arc::clone(&mode);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_c = Arc::clone(&stop);
    let agent = tokio::spawn(async move {
        let mut buf = [0u8; 4096];
        while !stop_c.load(AtomicOrdering::SeqCst) {
            let Ok(Ok((n, peer))) =
                tokio::time::timeout(Duration::from_millis(200), sock.recv_from(&mut buf)).await
            else {
                continue;
            };
            let Ok(req) = decode_snmp_message(&buf[..n]) else {
                continue;
            };
            let req_oid = req.varbinds.first().map(|v| v.oid.as_str()).unwrap_or("");
            let cur = mode_c.lock().clone();
            let (err_st, vbs) = if cur == "fail" {
                (5, vec![mk_vb(req_oid, SnmpValue::Null)])
            } else if cur == "empty" {
                (0, vec![mk_vb("1.3.6.1.999.0", SnmpValue::EndOfMibView)])
            } else {
                // "dot1d" mode: qbridge returns EndOfMibView, dot1d returns 1 learned row, base_port returns 1 mapping
                if req_oid == "1.3.6.1.2.1.17.4.3.1.2" {
                    (
                        0,
                        vec![mk_vb(
                            "1.3.6.1.2.1.17.4.3.1.2.1.2.3.4.5.6",
                            SnmpValue::Integer(12),
                        )],
                    )
                } else if req_oid == "1.3.6.1.2.1.17.4.3.1.3" {
                    (
                        0,
                        vec![mk_vb(
                            "1.3.6.1.2.1.17.4.3.1.3.1.2.3.4.5.6",
                            SnmpValue::Integer(3),
                        )],
                    )
                } else if req_oid == "1.3.6.1.2.1.17.1.4.1.2" {
                    (
                        0,
                        vec![mk_vb("1.3.6.1.2.1.17.1.4.1.2.12", SnmpValue::Integer(101))],
                    )
                } else {
                    (0, vec![mk_vb("1.3.6.1.999.0", SnmpValue::EndOfMibView)])
                }
            };
            if let Ok(reply) = encode_snmp_v1_v2c_message(
                req.version,
                req.community.as_deref().unwrap_or("public"),
                PDU_GET_RESPONSE,
                req.request_id,
                err_st,
                0,
                &vbs,
            ) {
                let _ = sock.send_to(&reply, peer).await;
            }
        }
    });

    let cfg = SnmpPollConfig {
        hostname: "127.0.0.1".into(),
        port,
        version: SnmpVersion::V2c,
        community: "public".into(),
        v3_auth: None,
        config_error: None,
        oids: Vec::new(),
        tables: Vec::new(),
        monitor_interfaces: false,
        collect_transceivers: false,
        collect_endpoints: false,
        timeout: Duration::from_secs(1),
        retries: 0,
        get_chunk_size: 20,
        inventory_cache_key: None,
        read_system_info: false,
    };
    let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    let mut sess = SnmpSession::from_config(target, &cfg).map_err(|e| e.to_string())?;

    // All columns fail -> None
    let (if_none, if_err) =
        topology::walk_if_mib_interfaces(&mut sess, Duration::from_secs(1)).await;
    assert!(if_none.is_none() && if_err.is_some());
    assert!(
        topology::walk_lldp_neighbors(&mut sess, Duration::from_secs(1))
            .await
            .is_none()
    );
    assert!(
        topology::walk_cdp_neighbors(&mut sess, Duration::from_secs(1))
            .await
            .is_none()
    );
    assert!(
        topology::walk_arp_entries(&mut sess, Duration::from_secs(1))
            .await
            .is_none()
    );
    assert!(
        topology::walk_fdb_entries(&mut sess, Duration::from_secs(1))
            .await
            .is_none()
    );

    // Empty walks -> Some(vec![])
    *mode.lock() = "empty".to_string();
    let (if_empty, _) = topology::walk_if_mib_interfaces(&mut sess, Duration::from_secs(1)).await;
    assert_eq!(if_empty.map(|v| v.len()), Some(0));
    assert_eq!(
        topology::walk_lldp_neighbors(&mut sess, Duration::from_secs(1))
            .await
            .map(|v| v.len()),
        Some(0)
    );
    assert_eq!(
        topology::walk_cdp_neighbors(&mut sess, Duration::from_secs(1))
            .await
            .map(|v| v.len()),
        Some(0)
    );
    assert_eq!(
        topology::walk_arp_entries(&mut sess, Duration::from_secs(1))
            .await
            .map(|v| v.len()),
        Some(0)
    );

    // Q-BRIDGE empty -> falls back to dot1d + base_port_map linking interface_index=Some(101)!
    *mode.lock() = "dot1d".to_string();
    let fdb_walked = topology::walk_fdb_entries(&mut sess, Duration::from_secs(1))
        .await
        .ok_or("expected fdb entries")?;
    assert_eq!(fdb_walked.len(), 1);
    assert_eq!(fdb_walked[0].interface_index, Some(101));

    stop.store(true, AtomicOrdering::SeqCst);
    let _ = agent.await;
    Ok(())
}
