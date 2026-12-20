//! IF-MIB interface walking, LLDP/CDP/ARP/FDB topology parsers, and cross-poll SNMP inventory cache.

use super::*;

/// Walks the 12 required `ifTable` columns and 5 optional `ifXTable` columns individually so
/// large chassis switches do not lose counters/status under a shared subtree varbind cap.
pub(super) async fn walk_if_mib_interfaces(
    session: &mut SnmpSession,
    timeout: Duration,
) -> (Option<Vec<SnmpInterface>>, Option<String>) {
    let mut if_vbs = Vec::new();
    let mut if_table_ok_cols = 0usize;
    let mut first_if_table_err: Option<String> = None;
    let mut truncated_col: Option<&'static str> = None;

    for col in IF_TABLE_COLUMNS {
        match session
            .walk_subtree_with_truncation(col, IF_MIB_COLUMN_MAX_ROWS, timeout, 25)
            .await
        {
            Ok((mut vbs, truncated)) => {
                if_table_ok_cols += 1;
                if truncated && truncated_col.is_none() {
                    truncated_col = Some(col);
                }
                if_vbs.append(&mut vbs);
            }
            Err((cause, _)) => {
                if first_if_table_err.is_none() {
                    first_if_table_err = Some(cause);
                }
            }
        }
    }

    if if_table_ok_cols == 0 && if_vbs.is_empty() {
        return (None, first_if_table_err);
    }

    // ifXTable is optional (older devices implement ifTable only).
    for col in IF_X_TABLE_COLUMNS {
        if let Ok((mut vbs, truncated)) = session
            .walk_subtree_with_truncation(col, IF_MIB_COLUMN_MAX_ROWS, timeout, 25)
            .await
        {
            if truncated && truncated_col.is_none() {
                truncated_col = Some(col);
            }
            if_vbs.append(&mut vbs);
        }
    }

    let walk_failure = truncated_col
        .map(|col| {
            format!(
                "IF-MIB column {col} reached the {IF_MIB_COLUMN_MAX_ROWS}-row per-column limit and was truncated"
            )
        })
        .or(first_if_table_err);

    if if_vbs.is_empty() {
        (Some(Vec::new()), walk_failure)
    } else {
        (Some(parse_if_mib_interfaces(&if_vbs)), walk_failure)
    }
}

// ---------------------------------------------------------------------------
// LLDP, CDP, ARP, FDB & dot1dBasePortIfIndex parsers & walkers
// ---------------------------------------------------------------------------

pub(super) fn normalize_ipv4_str(raw: &str) -> Option<String> {
    let ip: Ipv4Addr = raw.trim().parse().ok()?;
    if ip.is_unspecified() {
        return None;
    }
    Some(ip.to_string())
}

pub(super) fn snmp_value_to_ipv4(val: &SnmpValue) -> Option<String> {
    match val {
        SnmpValue::IpAddress(ip) => (!ip.is_unspecified()).then(|| ip.to_string()),
        SnmpValue::OctetString(bytes) if bytes.len() == 4 => {
            let ip = Ipv4Addr::new(bytes[0], bytes[1], bytes[2], bytes[3]);
            (!ip.is_unspecified()).then(|| ip.to_string())
        }
        SnmpValue::OctetString(bytes) => {
            let text = std::str::from_utf8(bytes).ok()?;
            normalize_ipv4_str(text)
        }
        _ => None,
    }
}

pub(super) fn snmp_value_to_six_octet_mac(val: &SnmpValue) -> Option<String> {
    let SnmpValue::OctetString(bytes) = val else {
        return None;
    };
    if bytes.len() != 6 || bytes.iter().all(|&b| b == 0) {
        return None;
    }
    Some(
        bytes
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(":"),
    )
}

pub(super) fn mac_from_decimal_parts(parts: &[&str]) -> Option<String> {
    if parts.len() != 6 {
        return None;
    }
    let mut octets = [0u8; 6];
    for (slot, part) in octets.iter_mut().zip(parts.iter()) {
        *slot = part.parse::<u8>().ok()?;
    }
    if octets.iter().all(|&b| b == 0) {
        return None;
    }
    Some(
        octets
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(":"),
    )
}

pub(super) fn ipv4_from_decimal_parts(parts: &[&str]) -> Option<String> {
    if parts.len() != 4 {
        return None;
    }
    let a = parts[0].parse::<u8>().ok()?;
    let b = parts[1].parse::<u8>().ok()?;
    let c = parts[2].parse::<u8>().ok()?;
    let d = parts[3].parse::<u8>().ok()?;
    let ip = Ipv4Addr::new(a, b, c, d);
    (!ip.is_unspecified()).then(|| ip.to_string())
}

pub(super) fn clean_display_string(val: &SnmpValue) -> Option<String> {
    if matches!(
        val,
        SnmpValue::NoSuchObject
            | SnmpValue::NoSuchInstance
            | SnmpValue::EndOfMibView
            | SnmpValue::Null
    ) {
        return None;
    }
    let s = val.to_display_string();
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_string())
}

pub(super) fn lldp_join_key(row_index: &str) -> Option<String> {
    let parts: Vec<&str> = row_index.split('.').collect();
    if parts.len() < 3 || parts[1].is_empty() || parts[2].is_empty() {
        return None;
    }
    Some(format!("{}.{}", parts[1], parts[2]))
}

/// Parses `LLDP-MIB::lldpRemTable` and optional `lldpRemManAddrTable` varbinds into
/// [`LldpNeighbor`] entries.
pub fn parse_lldp_neighbors(
    rem_vbs: &[SnmpVarbind],
    man_addr_vbs: &[SnmpVarbind],
) -> Vec<LldpNeighbor> {
    // 1. Parse IPv4 management addresses from lldpRemManAddrTable index suffixes:
    //    timeMark.localPortNum.remIndex.addrSubtype(1).addrLen(4).a.b.c.d
    let mut man_keys: Vec<&str> = man_addr_vbs
        .iter()
        .filter_map(|vb| vb.oid.strip_prefix("1.0.8802.1.1.2.1.4.2.1.3."))
        .collect();
    man_keys.sort_unstable();

    let mut addr_by_join: BTreeMap<String, String> = BTreeMap::new();
    for key in man_keys {
        let parts: Vec<&str> = key.split('.').collect();
        if parts.len() != 9 {
            continue;
        }
        if parts[3] != "1" || parts[4] != "4" {
            continue;
        }
        let Some(ip) = ipv4_from_decimal_parts(&parts[5..9]) else {
            continue;
        };
        if let Some(join_key) = lldp_join_key(key) {
            addr_by_join.entry(join_key).or_insert(ip);
        }
    }

    // 2. Group lldpRemTable columns by composite row index `timeMark.localPortNum.remIndex`.
    let mut by_row: BTreeMap<String, LldpNeighbor> = BTreeMap::new();
    for vb in rem_vbs {
        let (col, suffix) = if let Some(s) = vb.oid.strip_prefix("1.0.8802.1.1.2.1.4.1.1.5.") {
            (5u8, s)
        } else if let Some(s) = vb.oid.strip_prefix("1.0.8802.1.1.2.1.4.1.1.7.") {
            (7u8, s)
        } else if let Some(s) = vb.oid.strip_prefix("1.0.8802.1.1.2.1.4.1.1.9.") {
            (9u8, s)
        } else {
            continue;
        };
        let entry = by_row.entry(suffix.to_string()).or_insert_with(|| {
            let parts: Vec<&str> = suffix.split('.').collect();
            let local_if = if parts.len() >= 2 {
                parts[parts.len() - 2].parse::<u32>().ok()
            } else {
                None
            };
            let remote_ip = lldp_join_key(suffix).and_then(|jk| addr_by_join.get(&jk).cloned());
            LldpNeighbor {
                local_interface_index: local_if,
                remote_ip_address: remote_ip,
                ..LldpNeighbor::default()
            }
        });
        let text = clean_display_string(&vb.value);
        match col {
            5 => entry.remote_chassis_id = text,
            7 => entry.remote_port_id = text,
            9 => entry.remote_sys_name = text,
            _ => {}
        }
    }

    by_row.into_values().collect()
}

/// Parses `CISCO-CDP-MIB::cdpCacheTable` varbinds into [`CdpNeighbor`] entries.
pub fn parse_cdp_neighbors(varbinds: &[SnmpVarbind]) -> Vec<CdpNeighbor> {
    #[derive(Default)]
    struct RawCdpRow {
        local_if: Option<u32>,
        addr_type: Option<u64>,
        addr_val: Option<SnmpValue>,
        device_id: Option<String>,
        port_id: Option<String>,
        platform: Option<String>,
    }

    let mut by_row: BTreeMap<String, RawCdpRow> = BTreeMap::new();
    for vb in varbinds {
        let (col, suffix) = if let Some(s) = vb.oid.strip_prefix("1.3.6.1.4.1.9.9.23.1.2.1.1.3.") {
            (3u8, s)
        } else if let Some(s) = vb.oid.strip_prefix("1.3.6.1.4.1.9.9.23.1.2.1.1.4.") {
            (4u8, s)
        } else if let Some(s) = vb.oid.strip_prefix("1.3.6.1.4.1.9.9.23.1.2.1.1.6.") {
            (6u8, s)
        } else if let Some(s) = vb.oid.strip_prefix("1.3.6.1.4.1.9.9.23.1.2.1.1.7.") {
            (7u8, s)
        } else if let Some(s) = vb.oid.strip_prefix("1.3.6.1.4.1.9.9.23.1.2.1.1.8.") {
            (8u8, s)
        } else {
            continue;
        };
        let row = by_row
            .entry(suffix.to_string())
            .or_insert_with(|| RawCdpRow {
                local_if: suffix.split('.').next().and_then(|p| p.parse::<u32>().ok()),
                ..RawCdpRow::default()
            });
        match col {
            3 => row.addr_type = vb.value.as_u64(),
            4 => row.addr_val = Some(vb.value.clone()),
            6 => row.device_id = clean_display_string(&vb.value),
            7 => row.port_id = clean_display_string(&vb.value),
            8 => row.platform = clean_display_string(&vb.value),
            _ => {}
        }
    }

    by_row
        .into_values()
        .map(|row| {
            let remote_ip = if row.addr_type == Some(1) {
                row.addr_val.as_ref().and_then(snmp_value_to_ipv4)
            } else {
                None
            };
            CdpNeighbor {
                local_interface_index: row.local_if,
                remote_device_id: row.device_id,
                remote_port_id: row.port_id,
                remote_platform: row.platform,
                remote_ip_address: remote_ip,
            }
        })
        .collect()
}

/// Parses `IP-MIB::ipNetToMediaTable` varbinds into [`ArpEntry`] records.
pub fn parse_arp_entries(varbinds: &[SnmpVarbind]) -> Vec<ArpEntry> {
    #[derive(Default)]
    struct RawArpRow {
        if_index: Option<u32>,
        mac: Option<String>,
        ip: Option<String>,
        media_type: Option<u64>,
    }

    let mut by_row: BTreeMap<String, RawArpRow> = BTreeMap::new();
    for vb in varbinds {
        let (col, suffix) = if let Some(s) = vb.oid.strip_prefix("1.3.6.1.2.1.4.22.1.1.") {
            (1u8, s)
        } else if let Some(s) = vb.oid.strip_prefix("1.3.6.1.2.1.4.22.1.2.") {
            (2u8, s)
        } else if let Some(s) = vb.oid.strip_prefix("1.3.6.1.2.1.4.22.1.3.") {
            (3u8, s)
        } else if let Some(s) = vb.oid.strip_prefix("1.3.6.1.2.1.4.22.1.4.") {
            (4u8, s)
        } else {
            continue;
        };
        let row = by_row.entry(suffix.to_string()).or_default();
        match col {
            1 => row.if_index = vb.value.as_u64().and_then(|n| u32::try_from(n).ok()),
            2 => row.mac = snmp_value_to_six_octet_mac(&vb.value),
            3 => row.ip = snmp_value_to_ipv4(&vb.value),
            4 => row.media_type = vb.value.as_u64(),
            _ => {}
        }
    }

    let mut out = Vec::new();
    for (suffix, row) in by_row {
        if out.len() >= MAX_ARP_WALK_ROWS {
            break;
        }
        let parts: Vec<&str> = suffix.split('.').collect();
        let has_composite = parts.len() >= 5;
        let if_index = row.if_index.or_else(|| {
            if has_composite {
                parts[0].parse::<u32>().ok()
            } else {
                None
            }
        });
        let ip_address = row.ip.or_else(|| {
            if has_composite {
                ipv4_from_decimal_parts(&parts[parts.len() - 4..])
            } else {
                None
            }
        });
        let (Some(interface_index), Some(ip_address), Some(mac_address)) =
            (if_index, ip_address, row.mac)
        else {
            continue;
        };
        let entry_type = match row.media_type {
            Some(3) => Some("dynamic".to_string()),
            Some(4) => Some("static".to_string()),
            None => None,
            Some(_) => continue, // skip other(1) / invalid(2) / unknown
        };
        out.push(ArpEntry {
            ip_address,
            mac_address,
            interface_index,
            entry_type,
        });
    }
    out
}

/// Parses `Q-BRIDGE-MIB::dot1qTpFdbTable` varbinds into learned [`FdbEntry`] records.
pub fn parse_qbridge_fdb_entries(varbinds: &[SnmpVarbind]) -> Vec<FdbEntry> {
    #[derive(Default)]
    struct RawQBridgeRow {
        port: Option<u32>,
        status: Option<u64>,
    }

    let mut by_row: BTreeMap<String, RawQBridgeRow> = BTreeMap::new();
    for vb in varbinds {
        let (col, suffix) = if let Some(s) = vb.oid.strip_prefix("1.3.6.1.2.1.17.7.1.2.2.1.2.") {
            (2u8, s)
        } else if let Some(s) = vb.oid.strip_prefix("1.3.6.1.2.1.17.7.1.2.2.1.3.") {
            (3u8, s)
        } else {
            continue;
        };
        let row = by_row.entry(suffix.to_string()).or_default();
        match col {
            2 => row.port = vb.value.as_u64().and_then(|n| u32::try_from(n).ok()),
            3 => row.status = vb.value.as_u64(),
            _ => {}
        }
    }

    let mut out = Vec::new();
    for (suffix, row) in by_row {
        if out.len() >= MAX_FDB_WALK_ROWS {
            break;
        }
        if row.status != Some(3) {
            continue; // keep learned(3) only
        }
        let Some(bridge_port) = row.port else {
            continue;
        };
        let parts: Vec<&str> = suffix.split('.').collect();
        if parts.len() < 7 {
            continue;
        }
        let Some(mac_address) = mac_from_decimal_parts(&parts[parts.len() - 6..]) else {
            continue;
        };
        let vlan_id = if parts.len() == 7 {
            parts[0].parse::<u32>().ok()
        } else {
            None
        };
        out.push(FdbEntry {
            mac_address,
            bridge_port,
            interface_index: None,
            vlan_id,
            status: Some("learned".to_string()),
        });
    }
    out
}

/// Parses `BRIDGE-MIB::dot1dTpFdbTable` varbinds into learned [`FdbEntry`] records.
pub fn parse_dot1d_fdb_entries(varbinds: &[SnmpVarbind]) -> Vec<FdbEntry> {
    #[derive(Default)]
    struct RawDot1dRow {
        mac: Option<String>,
        port: Option<u32>,
        status: Option<u64>,
    }

    let mut by_row: BTreeMap<String, RawDot1dRow> = BTreeMap::new();
    for vb in varbinds {
        let (col, suffix) = if let Some(s) = vb.oid.strip_prefix("1.3.6.1.2.1.17.4.3.1.1.") {
            (1u8, s)
        } else if let Some(s) = vb.oid.strip_prefix("1.3.6.1.2.1.17.4.3.1.2.") {
            (2u8, s)
        } else if let Some(s) = vb.oid.strip_prefix("1.3.6.1.2.1.17.4.3.1.3.") {
            (3u8, s)
        } else {
            continue;
        };
        let row = by_row.entry(suffix.to_string()).or_default();
        match col {
            1 => row.mac = snmp_value_to_six_octet_mac(&vb.value),
            2 => row.port = vb.value.as_u64().and_then(|n| u32::try_from(n).ok()),
            3 => row.status = vb.value.as_u64(),
            _ => {}
        }
    }

    let mut out = Vec::new();
    for (suffix, row) in by_row {
        if out.len() >= MAX_FDB_WALK_ROWS {
            break;
        }
        if row.status != Some(3) {
            continue; // keep learned(3) only
        }
        let Some(bridge_port) = row.port else {
            continue;
        };
        let parts: Vec<&str> = suffix.split('.').collect();
        let Some(mac_address) = row.mac.or_else(|| mac_from_decimal_parts(&parts)) else {
            continue;
        };
        out.push(FdbEntry {
            mac_address,
            bridge_port,
            interface_index: None,
            vlan_id: None,
            status: Some("learned".to_string()),
        });
    }
    out
}

/// Parses `BRIDGE-MIB::dot1dBasePortIfIndex` (`1.3.6.1.2.1.17.1.4.1.2`) into `bridgePort -> ifIndex`.
pub fn parse_base_port_map(varbinds: &[SnmpVarbind]) -> BTreeMap<u32, u32> {
    let mut map = BTreeMap::new();
    for vb in varbinds {
        if map.len() >= MAX_BASE_PORT_WALK_ROWS {
            break;
        }
        let Some(port_str) = vb.oid.strip_prefix("1.3.6.1.2.1.17.1.4.1.2.") else {
            continue;
        };
        let (Ok(bridge_port), Some(if_idx)) = (
            port_str.parse::<u32>(),
            vb.value.as_u64().and_then(|n| u32::try_from(n).ok()),
        ) else {
            continue;
        };
        map.insert(bridge_port, if_idx);
    }
    map
}

pub(super) async fn walk_lldp_neighbors(
    session: &mut SnmpSession,
    timeout: Duration,
) -> Option<Vec<LldpNeighbor>> {
    let mut rem_vbs = Vec::new();
    let mut any_ok = false;
    for col in LLDP_REM_COLUMNS {
        if let Ok(mut vbs) = session
            .walk_subtree(col, MAX_NEIGHBOR_WALK_ROWS, timeout, 25)
            .await
        {
            any_ok = true;
            rem_vbs.append(&mut vbs);
        }
    }
    if !any_ok {
        return None;
    }
    let man_vbs = if !rem_vbs.is_empty() {
        session
            .walk_subtree(LLDP_REM_MAN_ADDR_COL, MAX_NEIGHBOR_WALK_ROWS, timeout, 25)
            .await
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    Some(parse_lldp_neighbors(&rem_vbs, &man_vbs))
}

pub(super) async fn walk_cdp_neighbors(
    session: &mut SnmpSession,
    timeout: Duration,
) -> Option<Vec<CdpNeighbor>> {
    let mut cdp_vbs = Vec::new();
    let mut any_ok = false;
    for col in CDP_CACHE_COLUMNS {
        if let Ok(mut vbs) = session
            .walk_subtree(col, MAX_NEIGHBOR_WALK_ROWS, timeout, 25)
            .await
        {
            any_ok = true;
            cdp_vbs.append(&mut vbs);
        }
    }
    if !any_ok {
        return None;
    }
    Some(parse_cdp_neighbors(&cdp_vbs))
}

pub(super) async fn walk_arp_entries(
    session: &mut SnmpSession,
    timeout: Duration,
) -> Option<Vec<ArpEntry>> {
    let mut arp_vbs = Vec::new();
    let mut any_ok = false;
    for col in ARP_TABLE_COLUMNS {
        if let Ok(mut vbs) = session
            .walk_subtree(col, MAX_ARP_WALK_ROWS, timeout, 25)
            .await
        {
            any_ok = true;
            arp_vbs.append(&mut vbs);
        }
    }
    if !any_ok {
        return None;
    }
    Some(parse_arp_entries(&arp_vbs))
}

pub(super) async fn walk_fdb_entries(
    session: &mut SnmpSession,
    timeout: Duration,
) -> Option<Vec<FdbEntry>> {
    let mut q_vbs = Vec::new();
    let mut q_ok = false;
    for col in QBRIDGE_FDB_COLUMNS {
        if let Ok(mut vbs) = session
            .walk_subtree(col, MAX_FDB_WALK_ROWS, timeout, 25)
            .await
        {
            q_ok = true;
            q_vbs.append(&mut vbs);
        }
    }
    let mut entries = parse_qbridge_fdb_entries(&q_vbs);

    if entries.is_empty() {
        let mut d_vbs = Vec::new();
        let mut d_ok = false;
        for col in BRIDGE_FDB_COLUMNS {
            if let Ok(mut vbs) = session
                .walk_subtree(col, MAX_FDB_WALK_ROWS, timeout, 25)
                .await
            {
                d_ok = true;
                d_vbs.append(&mut vbs);
            }
        }
        if !d_ok && !q_ok {
            return None;
        }
        entries = parse_dot1d_fdb_entries(&d_vbs);
    }

    if !entries.is_empty() {
        if let Ok(bp_vbs) = session
            .walk_subtree(
                DOT1D_BASE_PORT_IF_INDEX_COL,
                MAX_BASE_PORT_WALK_ROWS,
                timeout,
                25,
            )
            .await
        {
            let map = parse_base_port_map(&bp_vbs);
            for entry in &mut entries {
                if let Some(&if_idx) = map.get(&entry.bridge_port) {
                    entry.interface_index = Some(if_idx);
                }
            }
        }
    }

    Some(entries)
}

// ---------------------------------------------------------------------------
// SNMP Inventory Cache (`SnmpInventoryCache.ts`, #12307 / #13954)
// ---------------------------------------------------------------------------

/// How long static SNMP inventory stays cached before refresh (60 minutes).
pub const SNMP_INVENTORY_REFRESH_TTL: Duration = Duration::from_secs(60 * 60);
/// Maximum devices kept in the process-wide SNMP inventory cache.
pub const SNMP_INVENTORY_CACHE_MAX_DEVICES: usize = 50_000;

/// Cached static inventory snapshot for one device.
#[derive(Debug, Clone)]
pub struct CachedSnmpInventory {
    /// Identity fingerprint (`SHA-1(sysObjectID\nsysName\nsysDescr)`).
    pub identity: String,
    /// `sysUpTimeSeconds` at the last poll (monotonically non-decreasing unless rebooted).
    pub sys_up_time_seconds: u64,
    /// Timestamp when the inventory was read.
    pub read_at: Instant,
    /// Parsed chassis `entityInfo` JSON.
    pub entity_info: Option<Value>,
    /// Raw `entPhysicalTable` varbinds reused by transceiver correlation.
    pub entity_varbinds: Vec<SnmpVarbind>,
}

#[derive(Debug, Default)]
pub(super) struct InventoryCacheInner {
    entries: HashMap<String, CachedSnmpInventory>,
    order: VecDeque<String>,
}

/// Bounded TTL cache for static SNMP device inventory (ENTITY-MIB), invalidated on TTL expiry,
/// device reboot (`sysUpTimeSeconds` drop), or identity change (`sysObjectId`/`sysName`/`sysDescr`).
#[derive(Debug)]
pub struct SnmpInventoryCache {
    max_entries: usize,
    refresh_ttl: Duration,
    inner: Mutex<InventoryCacheInner>,
}

impl SnmpInventoryCache {
    /// Creates an `SnmpInventoryCache` with explicit capacity and refresh TTL.
    pub fn new(max_entries: usize, refresh_ttl: Duration) -> Self {
        Self {
            max_entries: max_entries.max(1),
            refresh_ttl,
            inner: Mutex::new(InventoryCacheInner::default()),
        }
    }

    /// Computes the SHA-1 identity fingerprint of `sys` (`sysObjectID`, `sysName`, `sysDescr`).
    pub fn identity_of(sys: &SnmpSystemInfo) -> String {
        let mut h = Sha1::new();
        h.update(sys.sys_object_id.as_deref().unwrap_or(""));
        h.update(b"\n");
        h.update(sys.sys_name.as_deref().unwrap_or(""));
        h.update(b"\n");
        h.update(sys.sys_descr.as_deref().unwrap_or(""));
        hex::encode(h.finalize())
    }

    /// Returns a cached snapshot if `key` is cached, within TTL, matches `sys` identity, and
    /// `sysUpTimeSeconds` has not rolled backwards (no reboot).
    pub fn get_valid(
        &self,
        key: &str,
        sys: Option<&SnmpSystemInfo>,
        now: Instant,
    ) -> Option<CachedSnmpInventory> {
        let sys = sys?;
        let uptime = sys.sys_up_time_seconds?;
        let id = Self::identity_of(sys);
        let mut guard = self.inner.lock();
        let entry = guard.entries.get_mut(key)?;
        if entry.identity != id
            || uptime < entry.sys_up_time_seconds
            || now.saturating_duration_since(entry.read_at) >= self.refresh_ttl
        {
            return None;
        }
        entry.sys_up_time_seconds = uptime;
        Some(entry.clone())
    }

    /// Stores a fresh inventory snapshot for `key` (only when `sys.sys_up_time_seconds` is known).
    pub fn record(
        &self,
        key: &str,
        sys: &SnmpSystemInfo,
        entity_info: Option<Value>,
        entity_varbinds: Vec<SnmpVarbind>,
        now: Instant,
    ) {
        let Some(uptime) = sys.sys_up_time_seconds else {
            return;
        };
        let mut guard = self.inner.lock();
        let is_new = !guard.entries.contains_key(key);
        if is_new {
            while guard.entries.len() >= self.max_entries {
                let Some(oldest) = guard.order.pop_front() else {
                    break;
                };
                guard.entries.remove(&oldest);
            }
            guard.order.push_back(key.to_string());
        }
        guard.entries.insert(
            key.to_string(),
            CachedSnmpInventory {
                identity: Self::identity_of(sys),
                sys_up_time_seconds: uptime,
                read_at: now,
                entity_info,
                entity_varbinds,
            },
        );
    }

    /// Removes all entries from the cache.
    pub fn clear(&self) {
        let mut guard = self.inner.lock();
        guard.entries.clear();
        guard.order.clear();
    }
}

/// Process-wide SNMP inventory cache shared across device polls.
pub static GLOBAL_SNMP_INVENTORY_CACHE: LazyLock<SnmpInventoryCache> = LazyLock::new(|| {
    SnmpInventoryCache::new(SNMP_INVENTORY_CACHE_MAX_DEVICES, SNMP_INVENTORY_REFRESH_TTL)
});
