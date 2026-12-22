//! ENTITY-MIB chassis info, Fibre Channel ports, optical transceivers, and generic OID tree walk.

use super::*;

/// `entPhysicalTable` columns needed for chassis identity and optical transceiver correlation.
pub(super) const ENT_PHYSICAL_WALK_COLUMNS: [&str; 8] = [
    "1.3.6.1.2.1.47.1.1.1.1.2",  // entPhysicalDescr
    "1.3.6.1.2.1.47.1.1.1.1.4",  // entPhysicalContainedIn
    "1.3.6.1.2.1.47.1.1.1.1.5",  // entPhysicalClass
    "1.3.6.1.2.1.47.1.1.1.1.7",  // entPhysicalName
    "1.3.6.1.2.1.47.1.1.1.1.8",  // entPhysicalHardwareRev
    "1.3.6.1.2.1.47.1.1.1.1.11", // entPhysicalSerialNum
    "1.3.6.1.2.1.47.1.1.1.1.12", // entPhysicalMfgName
    "1.3.6.1.2.1.47.1.1.1.1.13", // entPhysicalModelName
];

#[derive(Debug, Default, Clone)]
pub(super) struct EntPhysicalRow {
    descr: Option<String>,
    contained_in: Option<u32>,
    class: Option<u32>,
    name: Option<String>,
    hw_rev: Option<String>,
    serial: Option<String>,
    mfg: Option<String>,
    model: Option<String>,
}

pub(super) fn parse_ent_physical_rows(varbinds: &[SnmpVarbind]) -> BTreeMap<u32, EntPhysicalRow> {
    let mut rows: BTreeMap<u32, EntPhysicalRow> = BTreeMap::new();
    for vb in varbinds {
        let Some((prefix, idx_str)) = vb.oid.rsplit_once('.') else {
            continue;
        };
        let Ok(idx) = idx_str.parse::<u32>() else {
            continue;
        };
        let row = rows.entry(idx).or_default();
        let text = || {
            let s = vb.value.to_display_string();
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_string())
        };
        match prefix {
            "1.3.6.1.2.1.47.1.1.1.1.2" => row.descr = text(),
            "1.3.6.1.2.1.47.1.1.1.1.4" => row.contained_in = vb.value.as_u64().map(|v| v as u32),
            "1.3.6.1.2.1.47.1.1.1.1.5" => row.class = vb.value.as_u64().map(|v| v as u32),
            "1.3.6.1.2.1.47.1.1.1.1.7" => row.name = text(),
            "1.3.6.1.2.1.47.1.1.1.1.8" => row.hw_rev = text(),
            "1.3.6.1.2.1.47.1.1.1.1.11" => row.serial = text(),
            "1.3.6.1.2.1.47.1.1.1.1.12" => row.mfg = text(),
            "1.3.6.1.2.1.47.1.1.1.1.13" => row.model = text(),
            _ => {}
        }
    }
    rows
}

/// Extracts chassis `entityInfo` JSON from walked `entPhysicalTable` varbinds.
pub(super) fn parse_chassis_entity_info(varbinds: &[SnmpVarbind]) -> Option<Value> {
    let rows = parse_ent_physical_rows(varbinds);
    // Prefer physical class `chassis(3)` or `stack(11)`, else first row with serial/model/mfg.
    let chassis = rows
        .values()
        .find(|r| matches!(r.class, Some(3 | 11)))
        .or_else(|| {
            rows.values()
                .find(|r| r.mfg.is_some() || r.model.is_some() || r.serial.is_some())
        })?;
    let mut obj = serde_json::Map::new();
    if let Some(ref v) = chassis.mfg {
        obj.insert("manufacturer".to_string(), Value::String(v.clone()));
    }
    if let Some(ref v) = chassis.model {
        obj.insert("modelName".to_string(), Value::String(v.clone()));
    }
    if let Some(ref v) = chassis.serial {
        obj.insert("serialNumber".to_string(), Value::String(v.clone()));
    }
    if let Some(ref v) = chassis.hw_rev {
        obj.insert("hardwareRev".to_string(), Value::String(v.clone()));
    }
    if let Some(ref v) = chassis.descr {
        obj.insert("description".to_string(), Value::String(v.clone()));
    }
    (!obj.is_empty()).then_some(Value::Object(obj))
}

// ---------------------------------------------------------------------------
// Fibre Channel port parsers & walker (`FibreChannelParsers.ts`, #13954)
// ---------------------------------------------------------------------------

/// IANA `ifType` for Fibre Channel (`fibreChannel(56)`).
pub const FIBRE_CHANNEL_IF_TYPE: u32 = 56;

pub(super) const CISCO_FC_IF_COLUMNS: [&str; 3] = [
    "1.3.6.1.4.1.9.9.289.1.1.2.1.3", // fcIfOperMode
    "1.3.6.1.4.1.9.9.289.1.1.2.1.7", // fcIfOperStatusCause
    "1.3.6.1.4.1.9.9.289.1.1.2.1.8", // fcIfOperStatusCauseDescr
];

pub(super) const CISCO_FC_IF_ERROR_COLUMNS: [&str; 10] = [
    "1.3.6.1.4.1.9.9.289.1.2.1.1.1",  // linkFailures
    "1.3.6.1.4.1.9.9.289.1.2.1.1.2",  // syncLosses
    "1.3.6.1.4.1.9.9.289.1.2.1.1.3",  // sigLosses
    "1.3.6.1.4.1.9.9.289.1.2.1.1.5",  // invalidTxWords
    "1.3.6.1.4.1.9.9.289.1.2.1.1.6",  // invalidCrcs
    "1.3.6.1.4.1.9.9.289.1.2.1.1.26", // framesDiscard
    "1.3.6.1.4.1.9.9.289.1.2.1.1.28", // txBbCreditZero
    "1.3.6.1.4.1.9.9.289.1.2.1.1.35", // timeoutDiscards
    "1.3.6.1.4.1.9.9.289.1.2.1.1.37", // creditLoss
    "1.3.6.1.4.1.9.9.289.1.2.1.1.43", // txBbCreditZeroHc
];

pub(super) const BROCADE_SW_FC_PORT_COLUMNS: [&str; 10] = [
    "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.3",  // phyState
    "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.4",  // opStatus
    "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.5",  // admStatus
    "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.20", // noTxCredits
    "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.22", // rxCrcs
    "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.26", // rxEncOutFrs
    "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.28", // c3Discards
    "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.36", // name
    "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.37", // specifier
    "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.39", // brcdType
];

pub(super) const FCMGMT_PORT_STAT_COLUMNS: [&str; 7] = [
    "1.3.6.1.3.94.4.5.1.8",  // bbCreditZero
    "1.3.6.1.3.94.4.5.1.28", // class3Discards
    "1.3.6.1.3.94.4.5.1.39", // linkFailures
    "1.3.6.1.3.94.4.5.1.40", // invalidCrc
    "1.3.6.1.3.94.4.5.1.41", // invalidTxWords
    "1.3.6.1.3.94.4.5.1.43", // lossOfSignal
    "1.3.6.1.3.94.4.5.1.44", // lossOfSync
];

pub(super) fn parse_octet_or_u64_counter(value: &SnmpValue) -> Option<u64> {
    if let Some(n) = value.as_u64() {
        return Some(n);
    }
    if let SnmpValue::OctetString(bytes) = value {
        if bytes.len() <= 8 && !bytes.is_empty() {
            let mut acc = 0u64;
            for &b in bytes {
                acc = (acc << 8) | u64::from(b);
            }
            return Some(acc);
        }
    }
    None
}

/// Parses Cisco `CISCO-FC-FE-MIB` (`fcIfTable` + `fcIfErrorTable`) varbinds into per-`ifIndex`
/// [`SnmpFibreChannelPort`] entries.
pub fn parse_cisco_fibre_channel_ports(
    varbinds: &[SnmpVarbind],
    interfaces: &[SnmpInterface],
) -> BTreeMap<u32, SnmpFibreChannelPort> {
    let mut ports: BTreeMap<u32, SnmpFibreChannelPort> = BTreeMap::new();
    let up_by_idx: HashMap<u32, bool> = interfaces
        .iter()
        .map(|i| (i.interface_index, i.is_operationally_up))
        .collect();

    for vb in varbinds {
        let Some((prefix, idx_str)) = vb.oid.rsplit_once('.') else {
            continue;
        };
        let Ok(if_idx) = idx_str.parse::<u32>() else {
            continue;
        };
        let is_up = up_by_idx.get(&if_idx).copied().unwrap_or(false);
        match prefix {
            "1.3.6.1.4.1.9.9.289.1.1.2.1.3" => {
                let port_type = match vb.value.as_u64() {
                    Some(1) => Some("Auto"),
                    Some(2) => Some("F"),
                    Some(3) => Some("FL"),
                    Some(4) => Some("E"),
                    Some(5) => Some("Other"),
                    Some(6) => Some("TE"),
                    Some(7) => Some("SD"),
                    Some(9) => Some("NP"),
                    Some(10) => Some("TF"),
                    Some(11) => Some("TNP"),
                    _ => None,
                };
                if let Some(pt) = port_type {
                    ports.entry(if_idx).or_default().port_type = Some(pt.to_string());
                }
            }
            "1.3.6.1.4.1.9.9.289.1.1.2.1.8" if !is_up => {
                let descr = vb.value.to_display_string();
                let trimmed = descr.trim();
                if !trimmed.is_empty() && !trimmed.eq_ignore_ascii_case("none") {
                    ports.entry(if_idx).or_default().down_reason = Some(trimmed.to_string());
                }
            }
            "1.3.6.1.4.1.9.9.289.1.2.1.1.1"
            | "1.3.6.1.4.1.9.9.289.1.2.1.1.2"
            | "1.3.6.1.4.1.9.9.289.1.2.1.1.3"
            | "1.3.6.1.4.1.9.9.289.1.2.1.1.5"
            | "1.3.6.1.4.1.9.9.289.1.2.1.1.6"
            | "1.3.6.1.4.1.9.9.289.1.2.1.1.26"
            | "1.3.6.1.4.1.9.9.289.1.2.1.1.28"
            | "1.3.6.1.4.1.9.9.289.1.2.1.1.35"
            | "1.3.6.1.4.1.9.9.289.1.2.1.1.37"
            | "1.3.6.1.4.1.9.9.289.1.2.1.1.43" => {
                if let Some(val) = parse_octet_or_u64_counter(&vb.value) {
                    let key = match prefix {
                        "1.3.6.1.4.1.9.9.289.1.2.1.1.1" => "linkFailures",
                        "1.3.6.1.4.1.9.9.289.1.2.1.1.2" => "lossOfSync",
                        "1.3.6.1.4.1.9.9.289.1.2.1.1.3" => "lossOfSignal",
                        "1.3.6.1.4.1.9.9.289.1.2.1.1.5" => "invalidTransmissionWords",
                        "1.3.6.1.4.1.9.9.289.1.2.1.1.6" => "crcErrors",
                        "1.3.6.1.4.1.9.9.289.1.2.1.1.26" => "discards",
                        "1.3.6.1.4.1.9.9.289.1.2.1.1.28" | "1.3.6.1.4.1.9.9.289.1.2.1.1.43" => {
                            "bbCreditZero"
                        }
                        "1.3.6.1.4.1.9.9.289.1.2.1.1.35" => "timeoutDiscards",
                        "1.3.6.1.4.1.9.9.289.1.2.1.1.37" => "creditLoss",
                        _ => continue,
                    };
                    let entry = ports.entry(if_idx).or_default();
                    let counters = entry.counters.get_or_insert_with(BTreeMap::new);
                    // Prefer 64-bit HC counter (.43) over 32-bit (.28).
                    if prefix == "1.3.6.1.4.1.9.9.289.1.2.1.1.43" || !counters.contains_key(key) {
                        counters.insert(key.to_string(), val);
                    }
                }
            }
            _ => {}
        }
    }
    ports
}

/// Parses Brocade `SW-MIB` (`swFCPortTable`) + Fibre Alliance `FCMGMT-MIB`
/// (`connUnitPortStatTable`) varbinds and joins each port to its matching IF-MIB `ifIndex`.
pub fn parse_brocade_fibre_channel_ports(
    sw_vbs: &[SnmpVarbind],
    fc_stat_vbs: &[SnmpVarbind],
    interfaces: &[SnmpInterface],
) -> BTreeMap<u32, SnmpFibreChannelPort> {
    #[derive(Default)]
    struct RawBrocadePort {
        phy_state: Option<u64>,
        op_status: Option<u64>,
        brcd_type: Option<u64>,
        specifier: Option<String>,
        name: Option<String>,
        counters: BTreeMap<String, u64>,
    }

    let mut by_port_idx: BTreeMap<u32, RawBrocadePort> = BTreeMap::new();
    for vb in sw_vbs {
        let Some((prefix, idx_str)) = vb.oid.rsplit_once('.') else {
            continue;
        };
        let Ok(p_idx) = idx_str.parse::<u32>() else {
            continue;
        };
        let row = by_port_idx.entry(p_idx).or_default();
        match prefix {
            "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.3" => row.phy_state = vb.value.as_u64(),
            "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.4" => row.op_status = vb.value.as_u64(),
            "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.20" => {
                if let Some(v) = parse_octet_or_u64_counter(&vb.value) {
                    row.counters.insert("bbCreditZero".to_string(), v);
                }
            }
            "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.22" => {
                if let Some(v) = parse_octet_or_u64_counter(&vb.value) {
                    row.counters.insert("crcErrors".to_string(), v);
                }
            }
            "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.26" => {
                if let Some(v) = parse_octet_or_u64_counter(&vb.value) {
                    row.counters
                        .insert("invalidTransmissionWords".to_string(), v);
                }
            }
            "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.28" => {
                if let Some(v) = parse_octet_or_u64_counter(&vb.value) {
                    row.counters.insert("discards".to_string(), v);
                }
            }
            "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.36" => row.name = Some(vb.value.to_display_string()),
            "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.37" => {
                row.specifier = Some(vb.value.to_display_string());
            }
            "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.39" => row.brcd_type = vb.value.as_u64(),
            _ => {}
        }
    }

    // Merge 64-bit OCTET STRING counters from FCMGMT-MIB `connUnitPortStatTable` (indexed by
    // `<unitId>.<portIndex>` — the trailing arc is the 1-based port index).
    for vb in fc_stat_vbs {
        let Some((rest, port_idx_str)) = vb.oid.rsplit_once('.') else {
            continue;
        };
        let Ok(p_idx) = port_idx_str.parse::<u32>() else {
            continue;
        };
        let Some(val) = parse_octet_or_u64_counter(&vb.value) else {
            continue;
        };
        let key = if rest.starts_with("1.3.6.1.3.94.4.5.1.8.") || rest == "1.3.6.1.3.94.4.5.1.8" {
            "bbCreditZero"
        } else if rest.starts_with("1.3.6.1.3.94.4.5.1.28.") || rest == "1.3.6.1.3.94.4.5.1.28" {
            "discards"
        } else if rest.starts_with("1.3.6.1.3.94.4.5.1.39.") || rest == "1.3.6.1.3.94.4.5.1.39" {
            "linkFailures"
        } else if rest.starts_with("1.3.6.1.3.94.4.5.1.40.") || rest == "1.3.6.1.3.94.4.5.1.40" {
            "crcErrors"
        } else if rest.starts_with("1.3.6.1.3.94.4.5.1.41.") || rest == "1.3.6.1.3.94.4.5.1.41" {
            "invalidTransmissionWords"
        } else if rest.starts_with("1.3.6.1.3.94.4.5.1.43.") || rest == "1.3.6.1.3.94.4.5.1.43" {
            "lossOfSignal"
        } else if rest.starts_with("1.3.6.1.3.94.4.5.1.44.") || rest == "1.3.6.1.3.94.4.5.1.44" {
            "lossOfSync"
        } else {
            continue;
        };
        by_port_idx
            .entry(p_idx)
            .or_default()
            .counters
            .insert(key.to_string(), val);
    }

    let mut result = BTreeMap::new();
    for (p_idx, row) in by_port_idx {
        // Join to IF-MIB interface by specifier (e.g. "3/15" inside "FC port 3/15"), name, or index.
        let matched_if = interfaces.iter().find(|iface| {
            if let Some(ref spec) = row.specifier {
                let s = spec.trim();
                if !s.is_empty()
                    && (iface.name == s
                        || iface.name.ends_with(&format!(" {s}"))
                        || iface.name.ends_with(&format!("/{s}")))
                {
                    return true;
                }
            }
            if let Some(ref n) = row.name {
                let t = n.trim();
                if !t.is_empty() && iface.name == t {
                    return true;
                }
            }
            false
        });
        let target_if_idx = matched_if.map(|i| i.interface_index).or_else(|| {
            interfaces
                .iter()
                .find(|i| {
                    i.interface_index == p_idx && i.interface_type == Some(FIBRE_CHANNEL_IF_TYPE)
                })
                .map(|i| i.interface_index)
        });
        let Some(if_idx) = target_if_idx else {
            continue;
        };

        let port_type = match row.brcd_type {
            Some(2) => Some("Other"),
            Some(3) => Some("FL"),
            Some(4) => Some("F"),
            Some(5) => Some("E"),
            Some(6) => Some("G"),
            Some(7) => Some("EX"),
            Some(8) => Some("D"),
            _ => None,
        }
        .map(ToString::to_string);

        let down_reason = if row.op_status != Some(1) {
            match row.phy_state {
                Some(1) => Some("No card"),
                Some(2) => Some("No module"),
                Some(3) => Some("Laser fault"),
                Some(4) => Some("No light"),
                Some(5) => Some("No sync"),
                Some(7) => Some("Port fault"),
                Some(8) => Some("Diagnostics fault"),
                Some(9) => Some("Locking to reference"),
                Some(10) => Some("Validating"),
                Some(11) => Some("Invalid module"),
                Some(14) => Some("No signal detected"),
                _ => match row.op_status {
                    Some(2) => Some("Offline"),
                    Some(3) => Some("Testing"),
                    Some(4) => Some("Faulty"),
                    _ => None,
                },
            }
            .map(ToString::to_string)
        } else {
            None
        };

        result.insert(
            if_idx,
            SnmpFibreChannelPort {
                port_type,
                down_reason,
                counters: (!row.counters.is_empty()).then_some(row.counters),
                rates_per_second: None,
            },
        );
    }
    result
}

pub(super) async fn walk_fibre_channel_ports(
    session: &mut SnmpSession,
    sys_object_id: Option<&str>,
    interfaces: &[SnmpInterface],
    timeout: Duration,
) -> BTreeMap<u32, SnmpFibreChannelPort> {
    let is_brocade = sys_object_id.is_some_and(|oid| oid.starts_with("1.3.6.1.4.1.1588"));
    if !is_brocade {
        let mut cisco_vbs = Vec::new();
        for col in CISCO_FC_IF_COLUMNS
            .iter()
            .chain(CISCO_FC_IF_ERROR_COLUMNS.iter())
        {
            if let Ok(mut vbs) = session.walk_subtree(col, 1024, timeout, 25).await {
                cisco_vbs.append(&mut vbs);
            }
        }
        let parsed = parse_cisco_fibre_channel_ports(&cisco_vbs, interfaces);
        if !parsed.is_empty() {
            return parsed;
        }
    }

    let mut sw_vbs = Vec::new();
    for col in BROCADE_SW_FC_PORT_COLUMNS {
        if let Ok(mut vbs) = session.walk_subtree(col, 1024, timeout, 25).await {
            sw_vbs.append(&mut vbs);
        }
    }
    let mut stat_vbs = Vec::new();
    if !sw_vbs.is_empty() {
        for col in FCMGMT_PORT_STAT_COLUMNS {
            if let Ok(mut vbs) = session.walk_subtree(col, 1024, timeout, 25).await {
                stat_vbs.append(&mut vbs);
            }
        }
    }
    parse_brocade_fibre_channel_ports(&sw_vbs, &stat_vbs, interfaces)
}

// ---------------------------------------------------------------------------
// Optical Transceiver (DOM) parsers & walker (`TransceiverParsers.ts`, #13954)
// ---------------------------------------------------------------------------

pub(super) const JUNIPER_DOM_COLUMNS: [&str; 12] = [
    "1.3.6.1.4.1.2636.3.60.1.1.1.1.5", // jnxDomCurrentRxLaserPower (0.01 dBm)
    "1.3.6.1.4.1.2636.3.60.1.1.1.1.6", // jnxDomCurrentTxLaserBiasCurrent (uA)
    "1.3.6.1.4.1.2636.3.60.1.1.1.1.7", // jnxDomCurrentTxLaserOutputPower (0.01 dBm)
    "1.3.6.1.4.1.2636.3.60.1.1.1.1.8", // jnxDomCurrentModuleTemperature (°C)
    "1.3.6.1.4.1.2636.3.60.1.1.1.1.16", // rxPowerHighAlarm (0.01 dBm)
    "1.3.6.1.4.1.2636.3.60.1.1.1.1.17", // rxPowerLowAlarm (0.01 dBm)
    "1.3.6.1.4.1.2636.3.60.1.1.1.1.18", // rxPowerHighWarning (0.01 dBm)
    "1.3.6.1.4.1.2636.3.60.1.1.1.1.19", // rxPowerLowWarning (0.01 dBm)
    "1.3.6.1.4.1.2636.3.60.1.1.1.1.20", // txPowerHighAlarm (0.01 dBm)
    "1.3.6.1.4.1.2636.3.60.1.1.1.1.21", // txPowerLowAlarm (0.01 dBm)
    "1.3.6.1.4.1.2636.3.60.1.1.1.1.22", // txPowerHighWarning (0.01 dBm)
    "1.3.6.1.4.1.2636.3.60.1.1.1.1.23", // txPowerLowWarning (0.01 dBm)
];

pub(super) const CISCO_ENT_SENSOR_VALUE_COLUMNS: [&str; 5] = [
    "1.3.6.1.4.1.9.9.91.1.1.1.1.1", // type
    "1.3.6.1.4.1.9.9.91.1.1.1.1.2", // scale
    "1.3.6.1.4.1.9.9.91.1.1.1.1.3", // precision
    "1.3.6.1.4.1.9.9.91.1.1.1.1.4", // value
    "1.3.6.1.4.1.9.9.91.1.1.1.1.5", // status
];

pub(super) const CISCO_ENT_SENSOR_THRESHOLD_COLUMNS: [&str; 3] = [
    "1.3.6.1.4.1.9.9.91.1.2.1.1.2", // severity (10=minor, 20=major, 30=critical)
    "1.3.6.1.4.1.9.9.91.1.2.1.1.3", // relation (1=<, 2=<=, 3=>, 4=>=)
    "1.3.6.1.4.1.9.9.91.1.2.1.1.4", // value
];

pub(super) const ENT_PHY_SENSOR_COLUMNS: [&str; 5] = [
    "1.3.6.1.2.1.99.1.1.1.1", // type
    "1.3.6.1.2.1.99.1.1.1.2", // scale
    "1.3.6.1.2.1.99.1.1.1.3", // precision
    "1.3.6.1.2.1.99.1.1.1.4", // value
    "1.3.6.1.2.1.99.1.1.1.5", // status
];

pub(super) const ENT_ALIAS_MAPPING_COL: &str = "1.3.6.1.2.1.47.1.3.2.1.2";

pub(super) fn snmp_signed_i64(value: &SnmpValue) -> Option<i64> {
    match value {
        SnmpValue::Integer(v) => Some(*v),
        SnmpValue::Gauge32(v) | SnmpValue::Counter32(v) | SnmpValue::TimeTicks(v) => {
            Some(i64::from(*v))
        }
        SnmpValue::Counter64(v) => i64::try_from(*v).ok(),
        _ => None,
    }
}

pub(super) fn entity_sensor_scale_factor(scale: u32) -> f64 {
    match scale {
        1 => 1e-24,
        2 => 1e-21,
        3 => 1e-18,
        4 => 1e-15,
        5 => 1e-12,
        6 => 1e-9,
        7 => 1e-6,
        8 => 1e-3,
        9 => 1.0,
        10 => 1e3,
        11 => 1e6,
        12 => 1e9,
        13 => 1e12,
        14 => 1e15,
        15 => 1e18,
        16 => 1e21,
        17 => 1e24,
        _ => 1.0,
    }
}

pub(super) fn entity_sensor_scaled_value(raw: i64, scale: u32, precision: u32) -> f64 {
    (raw as f64) * entity_sensor_scale_factor(scale) / 10f64.powi(precision as i32)
}

pub(super) fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

pub(super) fn watts_to_dbm(watts: f64) -> Option<f64> {
    let mw = watts * 1000.0;
    if mw <= 0.0 || !mw.is_finite() {
        return None;
    }
    Some(round2(10.0 * mw.log10()))
}

/// Parses `JUNIPER-DOM-MIB` (`jnxDomCurrentTable`) varbinds into [`SnmpTransceiverResult`] entries.
pub fn parse_juniper_dom_transceivers(varbinds: &[SnmpVarbind]) -> Vec<SnmpTransceiverResult> {
    #[derive(Default)]
    struct JnxRow {
        rx_power: Option<f64>,
        tx_power: Option<f64>,
        bias_ma: Option<f64>,
        temp_c: Option<f64>,
        rx_th: SnmpTransceiverThresholds,
        tx_th: SnmpTransceiverThresholds,
    }

    let mut by_if: BTreeMap<u32, JnxRow> = BTreeMap::new();
    for vb in varbinds {
        let Some((prefix, idx_str)) = vb.oid.rsplit_once('.') else {
            continue;
        };
        let Ok(if_idx) = idx_str.parse::<u32>() else {
            continue;
        };
        let Some(raw) = snmp_signed_i64(&vb.value) else {
            continue;
        };
        let row = by_if.entry(if_idx).or_default();
        match prefix {
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.5" if raw > -4000 => {
                row.rx_power = Some(round2(raw as f64 / 100.0));
            }
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.6" if raw >= 0 => {
                row.bias_ma = Some(round2(raw as f64 / 1000.0));
            }
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.7" if raw > -4000 => {
                row.tx_power = Some(round2(raw as f64 / 100.0));
            }
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.8" => {
                row.temp_c = Some(round2(raw as f64));
            }
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.16" => {
                row.rx_th.high_alarm = Some(round2(raw as f64 / 100.0))
            }
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.17" => {
                row.rx_th.low_alarm = Some(round2(raw as f64 / 100.0))
            }
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.18" => {
                row.rx_th.high_warning = Some(round2(raw as f64 / 100.0))
            }
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.19" => {
                row.rx_th.low_warning = Some(round2(raw as f64 / 100.0))
            }
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.20" => {
                row.tx_th.high_alarm = Some(round2(raw as f64 / 100.0))
            }
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.21" => {
                row.tx_th.low_alarm = Some(round2(raw as f64 / 100.0))
            }
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.22" => {
                row.tx_th.high_warning = Some(round2(raw as f64 / 100.0))
            }
            "1.3.6.1.4.1.2636.3.60.1.1.1.1.23" => {
                row.tx_th.low_warning = Some(round2(raw as f64 / 100.0))
            }
            _ => {}
        }
    }

    let has_th = |t: &SnmpTransceiverThresholds| {
        t.low_alarm.is_some()
            || t.low_warning.is_some()
            || t.high_warning.is_some()
            || t.high_alarm.is_some()
    };

    let mut out = Vec::new();
    for (if_idx, row) in by_if {
        let mut measurements = BTreeMap::new();
        if let Some(v) = row.rx_power {
            measurements.insert(
                "rxPower".to_string(),
                SnmpTransceiverMeasurement {
                    readings: vec![SnmpTransceiverReading {
                        value: v,
                        lane: None,
                    }],
                    thresholds: has_th(&row.rx_th).then_some(row.rx_th),
                },
            );
        }
        if let Some(v) = row.tx_power {
            measurements.insert(
                "txPower".to_string(),
                SnmpTransceiverMeasurement {
                    readings: vec![SnmpTransceiverReading {
                        value: v,
                        lane: None,
                    }],
                    thresholds: has_th(&row.tx_th).then_some(row.tx_th),
                },
            );
        }
        if let Some(v) = row.bias_ma {
            measurements.insert(
                "biasCurrent".to_string(),
                SnmpTransceiverMeasurement {
                    readings: vec![SnmpTransceiverReading {
                        value: v,
                        lane: None,
                    }],
                    thresholds: None,
                },
            );
        }
        if let Some(v) = row.temp_c {
            measurements.insert(
                "temperature".to_string(),
                SnmpTransceiverMeasurement {
                    readings: vec![SnmpTransceiverReading {
                        value: v,
                        lane: None,
                    }],
                    thresholds: None,
                },
            );
        }
        if !measurements.is_empty() {
            out.push(SnmpTransceiverResult {
                interface_index: if_idx,
                vendor: None,
                part_number: None,
                serial_number: None,
                revision: None,
                transceiver_type: None,
                wavelength_nm: None,
                measurements,
                faults: None,
                source: "JUNIPER-DOM-MIB".to_string(),
            });
        }
    }
    out
}

/// Parses `ENTITY-SENSOR-MIB` (RFC 3433) or `CISCO-ENTITY-SENSOR-MIB` optical transceiver DOM
/// sensors, correlating them to IF-MIB ports via `entPhysicalTable` and `entAliasMappingTable`.
pub fn parse_entity_sensor_transceivers(
    source: &str,
    entity_vbs: &[SnmpVarbind],
    alias_vbs: &[SnmpVarbind],
    sensor_vbs: &[SnmpVarbind],
    cisco_threshold_vbs: &[SnmpVarbind],
    interfaces: &[SnmpInterface],
) -> Vec<SnmpTransceiverResult> {
    #[derive(Default)]
    struct SensorRow {
        sensor_type: Option<u32>,
        scale: u32,
        precision: u32,
        value: Option<i64>,
        status: Option<u32>,
    }

    let ent_rows = parse_ent_physical_rows(entity_vbs);
    // Map entPhysicalIndex -> ifIndex from entAliasMappingIdentifier ("1.3.6.1.2.1.2.2.1.1.<ifIndex>").
    let mut ent_to_if: HashMap<u32, u32> = HashMap::new();
    for vb in alias_vbs {
        let Some(rest) = vb.oid.strip_prefix("1.3.6.1.2.1.47.1.3.2.1.2.") else {
            continue;
        };
        let Some((ent_str, _)) = rest.split_once('.') else {
            continue;
        };
        let Ok(ent_idx) = ent_str.parse::<u32>() else {
            continue;
        };
        if let SnmpValue::ObjectIdentifier(ref ptr) = vb.value {
            if let Some(if_str) = ptr.strip_prefix("1.3.6.1.2.1.2.2.1.1.") {
                if let Ok(if_idx) = if_str.parse::<u32>() {
                    ent_to_if.insert(ent_idx, if_idx);
                }
            }
        }
    }

    let mut sensors: BTreeMap<u32, SensorRow> = BTreeMap::new();
    for vb in sensor_vbs {
        let Some((prefix, idx_str)) = vb.oid.rsplit_once('.') else {
            continue;
        };
        let Ok(idx) = idx_str.parse::<u32>() else {
            continue;
        };
        let row = sensors.entry(idx).or_insert_with(|| SensorRow {
            scale: 9,
            ..SensorRow::default()
        });
        let col = prefix.rsplit('.').next().unwrap_or("");
        match col {
            "1" => row.sensor_type = vb.value.as_u64().map(|v| v as u32),
            "2" => row.scale = vb.value.as_u64().map(|v| v as u32).unwrap_or(9),
            "3" => row.precision = vb.value.as_u64().map(|v| v as u32).unwrap_or(0),
            "4" => row.value = snmp_signed_i64(&vb.value),
            "5" => row.status = vb.value.as_u64().map(|v| v as u32),
            _ => {}
        }
    }

    // Parse Cisco thresholds indexed by `<entPhysicalIndex>.<thresholdIdx>`.
    #[derive(Default)]
    struct RawCiscoTh {
        severity: Option<u32>,
        relation: Option<u32>,
        value: Option<i64>,
    }
    let mut raw_th: BTreeMap<(u32, u32), RawCiscoTh> = BTreeMap::new();
    for vb in cisco_threshold_vbs {
        let Some(rest) = vb.oid.strip_prefix("1.3.6.1.4.1.9.9.91.1.2.1.1.") else {
            continue;
        };
        let parts: Vec<&str> = rest.split('.').collect();
        if parts.len() != 3 {
            continue;
        }
        let (Ok(ent_idx), Ok(th_idx)) = (parts[1].parse::<u32>(), parts[2].parse::<u32>()) else {
            continue;
        };
        let entry = raw_th.entry((ent_idx, th_idx)).or_default();
        match parts[0] {
            "2" => entry.severity = vb.value.as_u64().map(|v| v as u32),
            "3" => entry.relation = vb.value.as_u64().map(|v| v as u32),
            "4" => entry.value = snmp_signed_i64(&vb.value),
            _ => {}
        }
    }

    let mut by_if: BTreeMap<u32, SnmpTransceiverResult> = BTreeMap::new();
    for (sensor_idx, srow) in &sensors {
        if srow.status.is_some_and(|st| st != 1) {
            continue;
        }
        let Some(raw_val) = srow.value else {
            continue;
        };
        let ent = ent_rows.get(sensor_idx);
        let label = format!(
            "{} {}",
            ent.and_then(|e| e.name.as_deref()).unwrap_or(""),
            ent.and_then(|e| e.descr.as_deref()).unwrap_or("")
        )
        .to_ascii_lowercase();

        // Classify optical DOM reading kind from sensor type + entity name/descr.
        let kind: Option<&'static str> = match srow.sensor_type {
            Some(14) => {
                // dBm (Cisco/RFC3433 extension)
                if label.contains("rx") || label.contains("receive") {
                    Some("rxPower")
                } else if label.contains("tx") || label.contains("transmit") {
                    Some("txPower")
                } else {
                    None
                }
            }
            Some(6) => {
                // watts (optical power in mW/uW -> convert to dBm)
                if label.contains("rx") || label.contains("receive") {
                    Some("rxPower")
                } else if label.contains("tx") || label.contains("transmit") {
                    Some("txPower")
                } else {
                    None
                }
            }
            Some(8) => {
                // celsius
                if label.contains("temp")
                    || label.contains("dom")
                    || label.contains("transceiver")
                    || label.contains("xcvr")
                    || label.contains("sfp")
                {
                    Some("temperature")
                } else {
                    None
                }
            }
            Some(3) => {
                // voltsDC
                if label.contains("volt") || label.contains("vcc") || label.contains("supply") {
                    Some("voltage")
                } else {
                    None
                }
            }
            Some(5) => {
                // amperes (bias current -> mA)
                if label.contains("bias") || label.contains("current") {
                    Some("biasCurrent")
                } else {
                    None
                }
            }
            _ => None,
        };
        let Some(kind) = kind else {
            continue;
        };

        let convert_val = |raw: i64| -> Option<f64> {
            let scaled = entity_sensor_scaled_value(raw, srow.scale, srow.precision);
            match (srow.sensor_type, kind) {
                (Some(6), "rxPower" | "txPower") => watts_to_dbm(scaled),
                (Some(5), "biasCurrent") => Some(round2(scaled * 1000.0)), // A -> mA
                _ => Some(round2(scaled)),
            }
        };
        let Some(display_val) = convert_val(raw_val) else {
            continue;
        };

        // Walk up entPhysicalContainedIn to find parent module/port and its ifIndex.
        let mut cursor = *sensor_idx;
        let mut parent_mod: Option<&EntPhysicalRow> = None;
        let mut found_if: Option<u32> = None;
        for _ in 0..8 {
            if let Some(&if_idx) = ent_to_if.get(&cursor) {
                found_if = Some(if_idx);
            }
            if let Some(row) = ent_rows.get(&cursor) {
                if matches!(row.class, Some(5 | 9 | 10)) && parent_mod.is_none() {
                    parent_mod = Some(row);
                }
                if found_if.is_none() {
                    if let Some(ref name) = row.name {
                        if let Some(iface) = interfaces.iter().find(|i| {
                            i.name.eq_ignore_ascii_case(name)
                                || name
                                    .to_ascii_lowercase()
                                    .contains(&i.name.to_ascii_lowercase())
                        }) {
                            found_if = Some(iface.interface_index);
                        }
                    }
                }
                if found_if.is_some() && parent_mod.is_some() {
                    break;
                }
                match row.contained_in {
                    Some(parent) if parent > 0 && parent != cursor => cursor = parent,
                    _ => break,
                }
            } else {
                break;
            }
        }
        let Some(if_idx) = found_if else {
            continue;
        };

        // Assemble thresholds for this sensor if Cisco thresholds were present.
        let mut th = SnmpTransceiverThresholds::default();
        let mut any_th = false;
        for ((ent_i, _), rth) in &raw_th {
            if *ent_i != *sensor_idx {
                continue;
            }
            let Some(v) = rth.value.and_then(convert_val) else {
                continue;
            };
            match (rth.severity, rth.relation) {
                (Some(20 | 30), Some(1 | 2)) => {
                    th.low_alarm = Some(v);
                    any_th = true;
                }
                (Some(10), Some(1 | 2)) => {
                    th.low_warning = Some(v);
                    any_th = true;
                }
                (Some(10), Some(3 | 4)) => {
                    th.high_warning = Some(v);
                    any_th = true;
                }
                (Some(20 | 30), Some(3 | 4)) => {
                    th.high_alarm = Some(v);
                    any_th = true;
                }
                _ => {}
            }
        }

        let xcvr = by_if
            .entry(if_idx)
            .or_insert_with(|| SnmpTransceiverResult {
                interface_index: if_idx,
                vendor: parent_mod.and_then(|p| p.mfg.clone()),
                part_number: parent_mod.and_then(|p| p.model.clone()),
                serial_number: parent_mod.and_then(|p| p.serial.clone()),
                revision: parent_mod.and_then(|p| p.hw_rev.clone()),
                transceiver_type: parent_mod.and_then(|p| p.descr.clone()),
                wavelength_nm: None,
                measurements: BTreeMap::new(),
                faults: None,
                source: source.to_string(),
            });
        let meas = xcvr.measurements.entry(kind.to_string()).or_default();
        meas.readings.push(SnmpTransceiverReading {
            value: display_val,
            lane: None,
        });
        if any_th && meas.thresholds.is_none() {
            meas.thresholds = Some(th);
        }
    }

    by_if.into_values().collect()
}

pub(super) async fn walk_optical_transceivers(
    session: &mut SnmpSession,
    sys_object_id: Option<&str>,
    interfaces: &[SnmpInterface],
    cached_ent_vbs: &[SnmpVarbind],
    timeout: Duration,
) -> (
    Option<Vec<SnmpTransceiverResult>>,
    Option<String>,
    Option<String>,
) {
    let mut any_walk_ok = false;
    let mut first_err: Option<String> = None;

    // 1. Juniper JUNIPER-DOM-MIB when sysObjectID is Juniper (1.3.6.1.4.1.2636).
    if sys_object_id.is_some_and(|oid| oid.starts_with("1.3.6.1.4.1.2636")) {
        let mut jnx_vbs = Vec::new();
        for col in JUNIPER_DOM_COLUMNS {
            match session.walk_subtree(col, 1024, timeout, 25).await {
                Ok(mut vbs) => {
                    any_walk_ok = true;
                    jnx_vbs.append(&mut vbs);
                }
                Err((cause, _)) => {
                    if first_err.is_none() {
                        first_err = Some(cause);
                    }
                }
            }
        }
        let parsed = parse_juniper_dom_transceivers(&jnx_vbs);
        if !parsed.is_empty() {
            let src = parsed.first().map(|t| t.source.clone());
            return (Some(parsed), src, None);
        }
    }

    // 2. Ensure entPhysicalTable + entAliasMappingTable are available for sensor correlation.
    let mut ent_vbs = cached_ent_vbs.to_vec();
    if ent_vbs.is_empty() {
        for col in ENT_PHYSICAL_WALK_COLUMNS {
            match session.walk_subtree(col, 2048, timeout, 25).await {
                Ok(mut vbs) => {
                    any_walk_ok = true;
                    ent_vbs.append(&mut vbs);
                }
                Err((cause, _)) => {
                    if first_err.is_none() {
                        first_err = Some(cause);
                    }
                }
            }
        }
    } else {
        any_walk_ok = true;
    }
    let alias_vbs = match session
        .walk_subtree(ENT_ALIAS_MAPPING_COL, 2048, timeout, 25)
        .await
    {
        Ok(vbs) => {
            any_walk_ok = true;
            vbs
        }
        Err((cause, _)) => {
            if first_err.is_none() {
                first_err = Some(cause);
            }
            Vec::new()
        }
    };

    // 3. Try CISCO-ENTITY-SENSOR-MIB first on Cisco or when Cisco sensors respond.
    let mut cisco_sensor_vbs = Vec::new();
    for col in CISCO_ENT_SENSOR_VALUE_COLUMNS {
        match session.walk_subtree(col, 2048, timeout, 25).await {
            Ok(mut vbs) => {
                any_walk_ok = true;
                cisco_sensor_vbs.append(&mut vbs);
            }
            Err((cause, _)) => {
                if first_err.is_none() {
                    first_err = Some(cause);
                }
            }
        }
    }
    if !cisco_sensor_vbs.is_empty() {
        let mut th_vbs = Vec::new();
        for col in CISCO_ENT_SENSOR_THRESHOLD_COLUMNS {
            if let Ok(mut vbs) = session.walk_subtree(col, 4096, timeout, 25).await {
                th_vbs.append(&mut vbs);
            }
        }
        let parsed = parse_entity_sensor_transceivers(
            "CISCO-ENTITY-SENSOR-MIB",
            &ent_vbs,
            &alias_vbs,
            &cisco_sensor_vbs,
            &th_vbs,
            interfaces,
        );
        if !parsed.is_empty() {
            let src = parsed.first().map(|t| t.source.clone());
            return (Some(parsed), src, None);
        }
    }

    // 4. Standard ENTITY-SENSOR-MIB (RFC 3433).
    let mut rfc_sensor_vbs = Vec::new();
    for col in ENT_PHY_SENSOR_COLUMNS {
        match session.walk_subtree(col, 2048, timeout, 25).await {
            Ok(mut vbs) => {
                any_walk_ok = true;
                rfc_sensor_vbs.append(&mut vbs);
            }
            Err((cause, _)) => {
                if first_err.is_none() {
                    first_err = Some(cause);
                }
            }
        }
    }
    if !rfc_sensor_vbs.is_empty() {
        let parsed = parse_entity_sensor_transceivers(
            "ENTITY-SENSOR-MIB",
            &ent_vbs,
            &alias_vbs,
            &rfc_sensor_vbs,
            &[],
            interfaces,
        );
        if !parsed.is_empty() {
            let src = parsed.first().map(|t| t.source.clone());
            return (Some(parsed), src, None);
        }
    }

    // 5. Fallback Juniper DOM walk even if sysObjectID wasn't Juniper.
    let mut jnx_vbs = Vec::new();
    for col in JUNIPER_DOM_COLUMNS {
        match session.walk_subtree(col, 1024, timeout, 25).await {
            Ok(mut vbs) => {
                any_walk_ok = true;
                jnx_vbs.append(&mut vbs);
            }
            Err((cause, _)) => {
                if first_err.is_none() {
                    first_err = Some(cause);
                }
            }
        }
    }
    let parsed = parse_juniper_dom_transceivers(&jnx_vbs);
    if !parsed.is_empty() {
        let src = parsed.first().map(|t| t.source.clone());
        return (Some(parsed), src, None);
    }

    if any_walk_ok {
        (Some(Vec::new()), None, None)
    } else {
        (None, None, first_err)
    }
}

/// Request parameters for an on-demand SNMP walk diagnostic (`NetworkDeviceSnmpWalkRequest`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpWalkRequest {
    /// Root OID subtree to walk (e.g. `"1.3.6.1"`).
    pub root_oid: String,
    /// Optional continuation OID from a previous page.
    #[serde(default)]
    pub after_oid: Option<String>,
    /// Maximum rows to return in this page.
    #[serde(default = "default_walk_max_oids")]
    pub max_oids: usize,
    /// Total wall-clock budget for this walk in milliseconds.
    #[serde(default = "default_walk_time_budget_ms")]
    pub time_budget_in_ms: u64,
    /// Per-request UDP timeout in milliseconds.
    #[serde(default = "default_walk_request_timeout_ms")]
    pub request_timeout_in_ms: u64,
    /// GETBULK max-repetitions per request.
    #[serde(default = "default_walk_max_repetitions")]
    pub max_repetitions: u32,
    /// Polite delay between requests in milliseconds.
    #[serde(default = "default_walk_pause_ms")]
    pub pause_between_requests_in_ms: u64,
}

pub(super) fn default_walk_max_oids() -> usize {
    SNMP_WALK_DEFAULT_MAX_OIDS
}
pub(super) fn default_walk_time_budget_ms() -> u64 {
    SNMP_WALK_DEFAULT_TIME_BUDGET_MS
}
pub(super) fn default_walk_request_timeout_ms() -> u64 {
    SNMP_WALK_DEFAULT_REQUEST_TIMEOUT_MS
}
pub(super) fn default_walk_max_repetitions() -> u32 {
    SNMP_WALK_DEFAULT_MAX_REPETITIONS
}
pub(super) fn default_walk_pause_ms() -> u64 {
    SNMP_WALK_DEFAULT_PAUSE_MS
}

/// One OID row produced by [`walk_oid_tree`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpWalkRow {
    /// Dotted numeric OID.
    pub oid: String,
    /// SNMP data type.
    #[serde(rename = "type")]
    pub data_type: SnmpDataType,
    /// JSON scalar value (`Counter64` serialized as string to avoid JS 2^53 precision loss).
    pub value: Value,
    /// True when binary octet bytes were formatted as hex.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_hex: Option<bool>,
    /// True when the formatted value exceeded `SNMP_WALK_MAX_VALUE_LENGTH` and was truncated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_cut: Option<bool>,
}

/// Structured walk failure details matching `SnmpWalkFailure`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpWalkFailure {
    /// Failure kind (`"authentication"`, `"timeout"`, `"unreachable"`, `"agentError"`, `"configuration"`, `"unknown"`).
    pub kind: String,
    /// Optional SNMPv3 authentication reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub authentication_reason: Option<String>,
    /// Raw failure message.
    pub message: String,
}

/// Result of an on-demand SNMP walk matching `NetworkDeviceDiagnosticSnmpWalkResult`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpWalkResult {
    /// Subtree root OID that was walked.
    pub root_oid: String,
    /// Continuation cursor if this walk resumed another.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after_oid: Option<String>,
    /// Rows read during this page.
    pub rows: Vec<SnmpWalkRow>,
    /// Stop reason (`"complete"`, `"oidLimit"`, `"timeLimit"`, `"failed"`).
    pub stop_reason: String,
    /// Last OID read, when more rows may remain.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_oid: Option<String>,
    /// Structured failure when `stop_reason == "failed"`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure: Option<SnmpWalkFailure>,
    /// SNMP version string (`"1"`, `"2c"`, `"3"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snmp_version: Option<String>,
    /// Number of SNMP requests sent.
    pub request_count: u32,
    /// Total elapsed wall-clock milliseconds.
    pub duration_in_ms: u64,
}

struct SnmpWalkState {
    start: Instant,
    root_oid: String,
    after_oid: Option<String>,
    snmp_version: Option<String>,
    rows: Vec<SnmpWalkRow>,
    request_count: u32,
}

impl SnmpWalkState {
    fn finish(
        self,
        stop_reason: &str,
        include_next_oid: bool,
        failure: Option<SnmpWalkFailure>,
    ) -> SnmpWalkResult {
        let next_oid = if include_next_oid {
            self.rows.last().map(|r| r.oid.clone())
        } else {
            None
        };
        SnmpWalkResult {
            root_oid: self.root_oid,
            after_oid: self.after_oid,
            rows: self.rows,
            stop_reason: stop_reason.to_string(),
            next_oid,
            failure,
            snmp_version: self.snmp_version,
            request_count: self.request_count,
            duration_in_ms: self.start.elapsed().as_millis() as u64,
        }
    }

    fn fail(
        self,
        kind: &str,
        authentication_reason: Option<String>,
        message: String,
    ) -> SnmpWalkResult {
        self.finish(
            "failed",
            true,
            Some(SnmpWalkFailure {
                kind: kind.to_string(),
                authentication_reason,
                message,
            }),
        )
    }
}

fn classify_walk_exchange_error(cause: &str, is_timeout: bool) -> (&'static str, Option<String>) {
    if is_timeout {
        return ("timeout", None);
    }
    if !is_non_retryable_snmp_error(cause) {
        return ("unreachable", None);
    }
    let reason = if cause.contains("usmStatsUnknownUserNames") {
        Some("unknownUser".to_string())
    } else if cause.contains("usmStatsWrongDigests") || cause.contains("HMAC verification failed") {
        Some("wrongDigest".to_string())
    } else if cause.contains("usmStatsDecryptionErrors") || cause.contains("decryption failed") {
        Some("decryptionError".to_string())
    } else if cause.contains("usmStatsUnsupportedSecLevels") {
        Some("unsupportedSecurityLevel".to_string())
    } else if cause.contains("usmStatsNotInTimeWindows") {
        Some("notInTimeWindow".to_string())
    } else {
        None
    };
    ("authentication", reason)
}

/// Walks an arbitrary OID subtree with bounded OID count, time budget, and cursor resumption.
pub async fn walk_oid_tree(config: &SnmpPollConfig, req: &SnmpWalkRequest) -> SnmpWalkResult {
    let root_oid = req.root_oid.trim().trim_start_matches('.').to_string();
    let after_oid = req
        .after_oid
        .as_deref()
        .map(|s| s.trim().trim_start_matches('.').to_string())
        .filter(|s| !s.is_empty());
    let mut state = SnmpWalkState {
        start: Instant::now(),
        root_oid: root_oid.clone(),
        after_oid: after_oid.clone(),
        snmp_version: Some(config.version_str().to_string()),
        rows: Vec::new(),
        request_count: 0,
    };

    if ber_encode_oid(&root_oid).is_err() {
        return state.fail(
            "configuration",
            None,
            format!("Invalid root OID '{}'", req.root_oid),
        );
    }

    let req_timeout = Duration::from_millis(req.request_timeout_in_ms.max(100));
    let target = match resolve_snmp_target(&config.hostname, config.port, req_timeout).await {
        Ok(addr) => addr,
        Err((cause, is_timeout)) => {
            return state.fail(
                if is_timeout { "timeout" } else { "unreachable" },
                None,
                cause,
            );
        }
    };

    let mut session = match SnmpSession::from_config(target, config) {
        Ok(s) => s,
        Err(cause) => return state.fail("configuration", None, cause),
    };

    let max_oids = req.max_oids.max(1);
    let budget = Duration::from_millis(req.time_budget_in_ms.max(100));
    let pause = Duration::from_millis(req.pause_between_requests_in_ms);
    let max_rep = i64::from(req.max_repetitions.max(1));
    let mut cursor = after_oid.unwrap_or_else(|| root_oid.clone());

    loop {
        if state.start.elapsed() >= budget {
            return state.finish("timeLimit", true, None);
        }
        if state.rows.len() >= max_oids {
            return state.finish("oidLimit", true, None);
        }

        if state.request_count > 0 && !pause.is_zero() {
            tokio::time::sleep(pause).await;
        }
        state.request_count = state.request_count.saturating_add(1);

        let remaining_budget = budget.saturating_sub(state.start.elapsed());
        let this_timeout = req_timeout.min(remaining_budget.max(Duration::from_millis(50)));
        let (pdu_tag, pdu_max_rep) = if session.version == SnmpVersion::V1 {
            (PDU_GET_NEXT_REQUEST, 0)
        } else {
            (PDU_GET_BULK_REQUEST, max_rep)
        };

        let reply = match session
            .exchange(
                pdu_tag,
                0,
                pdu_max_rep,
                std::slice::from_ref(&cursor),
                this_timeout,
            )
            .await
        {
            Ok(msg) => msg,
            Err((cause, is_timeout)) => {
                let (kind, auth_reason) = classify_walk_exchange_error(&cause, is_timeout);
                return state.fail(kind, auth_reason, cause);
            }
        };

        if reply.pdu_tag == PDU_REPORT {
            return state.fail("authentication", None, format_snmp_report_error(&reply));
        }

        if reply.error_status != 0 {
            if session.version == SnmpVersion::V1 && reply.error_status == 2 {
                return state.finish("complete", false, None);
            }
            let (kind, auth_reason) = if reply.error_status == 16 {
                ("authentication", Some("accessDenied".to_string()))
            } else {
                ("agentError", None)
            };
            return state.fail(
                kind,
                auth_reason,
                format!(
                    "SNMP agent returned error-status {} at index {}",
                    reply.error_status, reply.error_index
                ),
            );
        }

        if reply.varbinds.is_empty() {
            return state.finish("complete", false, None);
        }

        for vb in reply.varbinds {
            if matches!(vb.value, SnmpValue::EndOfMibView) || !oid_is_under(&vb.oid, &root_oid) {
                return state.finish("complete", false, None);
            }
            if compare_oid_str(&vb.oid, &cursor) != Ordering::Greater {
                return state.fail(
                    "agentError",
                    None,
                    format!(
                        "SNMP agent returned non-increasing OID {} after {}",
                        vb.oid, cursor
                    ),
                );
            }
            cursor = vb.oid.clone();
            state.rows.push(format_walk_row(&vb));
            if state.rows.len() >= max_oids {
                return state.finish("oidLimit", true, None);
            }
        }
    }
}

pub(super) fn format_walk_row(vb: &SnmpVarbind) -> SnmpWalkRow {
    let data_type = vb.value.data_type();
    match &vb.value {
        SnmpValue::Counter64(n) => SnmpWalkRow {
            oid: vb.oid.clone(),
            data_type,
            value: Value::String(n.to_string()),
            is_hex: None,
            is_cut: None,
        },
        SnmpValue::OctetString(bytes) => {
            let is_printable = bytes
                .iter()
                .all(|&b| (0x20..=0x7e).contains(&b) || b == b'\n' || b == b'\r' || b == b'\t');
            let (raw_text, is_hex) = if is_printable {
                (String::from_utf8_lossy(bytes).into_owned(), None)
            } else {
                let hex_str = bytes
                    .iter()
                    .map(|b| format!("{b:02X}"))
                    .collect::<Vec<_>>()
                    .join(" ");
                (hex_str, Some(true))
            };
            let (value_text, is_cut) = truncate_walk_value(&raw_text);
            SnmpWalkRow {
                oid: vb.oid.clone(),
                data_type,
                value: Value::String(value_text),
                is_hex,
                is_cut,
            }
        }
        SnmpValue::Opaque(bytes) | SnmpValue::Unknown(_, bytes) => {
            let hex_str = bytes
                .iter()
                .map(|b| format!("{b:02X}"))
                .collect::<Vec<_>>()
                .join(" ");
            let (value_text, is_cut) = truncate_walk_value(&hex_str);
            SnmpWalkRow {
                oid: vb.oid.clone(),
                data_type,
                value: Value::String(value_text),
                is_hex: Some(true),
                is_cut,
            }
        }
        other => {
            let scalar = other.to_json_scalar();
            match scalar {
                Value::String(s) => {
                    let (value_text, is_cut) = truncate_walk_value(&s);
                    SnmpWalkRow {
                        oid: vb.oid.clone(),
                        data_type,
                        value: Value::String(value_text),
                        is_hex: None,
                        is_cut,
                    }
                }
                v => SnmpWalkRow {
                    oid: vb.oid.clone(),
                    data_type,
                    value: v,
                    is_hex: None,
                    is_cut: None,
                },
            }
        }
    }
}

pub(super) fn truncate_walk_value(text: &str) -> (String, Option<bool>) {
    if text.chars().count() <= SNMP_WALK_MAX_VALUE_LENGTH {
        (text.to_string(), None)
    } else {
        (
            text.chars().take(SNMP_WALK_MAX_VALUE_LENGTH).collect(),
            Some(true),
        )
    }
}
