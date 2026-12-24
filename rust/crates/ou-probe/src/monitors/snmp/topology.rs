//! IF-MIB interface walking, LLDP/CDP/ARP/FDB topology parsers, and cross-poll SNMP inventory cache.

use super::*;
use crate::monitors::revocation::cache::ExpiringCache;
use ou_network_events::device_text::plain_ascii_or_hex;

/// Reads the ports of a device, or says why there are none. Without the column that says whether
/// each is up all ports would be down, so none of the columns may be missing.
pub(super) async fn walk_if_mib_interfaces(
    session: &mut SnmpSession,
    timeout: Duration,
    retries: u32,
) -> (Option<Vec<SnmpInterface>>, Option<String>) {
    let ports = walk_columns_of_ports(session, &IF_TABLE_COLUMNS, timeout, retries).await;
    let (mut varbinds, mut cut_column) = match ports {
        Ok(ports) => ports,
        Err(cause) => return (None, Some(cause)),
    };
    // Older devices do not have the names and the 64-bit counters. Some of them never answer when
    // they are asked, so there is one more try and no more.
    match walk_columns_of_ports(session, &IF_X_TABLE_COLUMNS, timeout, retries.min(1)).await {
        Ok((mut more, cut)) => {
            varbinds.append(&mut more);
            cut_column = cut_column.or(cut);
        }
        Err(cause) => tracing::debug!(cause, "the names of a device's ports were not read"),
    }
    let failure = cut_column.map(|column| {
        format!(
            "IF-MIB column {column} reached the {IF_MIB_COLUMN_MAX_ROWS}-row per-column limit and was truncated"
        )
    });
    (Some(parse_if_mib_interfaces(&varbinds)), failure)
}

/// Walks all of these columns, and says which is the first that is longer than is read. A column
/// whose answer was lost on the way is walked again, but no more than `retries` in all.
async fn walk_columns_of_ports(
    session: &mut SnmpSession,
    columns: &[&'static str],
    timeout: Duration,
    mut retries: u32,
) -> Result<(Vec<SnmpVarbind>, Option<&'static str>), String> {
    let mut varbinds = Vec::new();
    let mut cut_column = None;
    for column in columns {
        let (mut walked, is_cut) = loop {
            let walk =
                session.walk_subtree_with_truncation(column, IF_MIB_COLUMN_MAX_ROWS, timeout, 25);
            match walk.await {
                Err((_, true)) if retries > 0 => retries -= 1,
                walked => break walked.map_err(|(cause, _)| cause)?,
            }
        };
        varbinds.append(&mut walked);
        if is_cut {
            cut_column.get_or_insert(*column);
        }
    }
    Ok((varbinds, cut_column))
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

/// The ID a neighbour gives its chassis or its port: a name, or a hardware address. Nothing says
/// which, so it is text only when it is plain ASCII, and an address does not turn into letters.
fn id_of_neighbor(val: &SnmpValue) -> Option<String> {
    match val {
        SnmpValue::OctetString(octets) => {
            let id = plain_ascii_or_hex(octets);
            Some(id.trim().to_string()).filter(|id| !id.is_empty())
        }
        other => clean_display_string(other),
    }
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
        match col {
            5 => entry.remote_chassis_id = id_of_neighbor(&vb.value),
            7 => entry.remote_port_id = id_of_neighbor(&vb.value),
            9 => entry.remote_sys_name = clean_display_string(&vb.value),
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
            7 => row.port_id = id_of_neighbor(&vb.value),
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

/// What a device was asked for, unless it answered that it does not give it.
fn if_given(
    walked: Result<Vec<SnmpVarbind>, (String, bool)>,
) -> Result<Option<Vec<SnmpVarbind>>, (String, bool)> {
    match walked {
        Err((cause, _)) if is_refusal(&cause) => Ok(None),
        walked => walked.map(Some),
    }
}

pub(super) async fn walk_lldp_neighbors(
    session: &mut SnmpSession,
    timeout: Duration,
) -> Result<Vec<LldpNeighbor>, (String, bool)> {
    let neighbors = session.walk_columns(&LLDP_REM_COLUMNS, MAX_NEIGHBOR_WALK_ROWS, timeout);
    let neighbors = neighbors.await?;
    if neighbors.is_empty() {
        return Ok(Vec::new());
    }
    let addresses = [LLDP_REM_MAN_ADDR_COL];
    let addresses = session.walk_columns(&addresses, MAX_NEIGHBOR_WALK_ROWS, timeout);
    let addresses = if_given(addresses.await)?.unwrap_or_default();
    Ok(parse_lldp_neighbors(&neighbors, &addresses))
}

pub(super) async fn walk_cdp_neighbors(
    session: &mut SnmpSession,
    timeout: Duration,
) -> Result<Vec<CdpNeighbor>, (String, bool)> {
    let neighbors = session.walk_columns(&CDP_CACHE_COLUMNS, MAX_NEIGHBOR_WALK_ROWS, timeout);
    Ok(parse_cdp_neighbors(&neighbors.await?))
}

pub(super) async fn walk_arp_entries(
    session: &mut SnmpSession,
    timeout: Duration,
) -> Result<Vec<ArpEntry>, (String, bool)> {
    let addresses = session.walk_columns(&ARP_TABLE_COLUMNS, MAX_ARP_WALK_ROWS, timeout);
    Ok(parse_arp_entries(&addresses.await?))
}

/// The devices behind the ports of a switch, from its table by VLAN or else from the older one.
pub(super) async fn walk_fdb_entries(
    session: &mut SnmpSession,
    timeout: Duration,
) -> Result<Vec<FdbEntry>, (String, bool)> {
    let by_vlan = session.walk_columns(&QBRIDGE_FDB_COLUMNS, MAX_FDB_WALK_ROWS, timeout);
    let by_vlan = if_given(by_vlan.await)?;
    let mut entries = parse_qbridge_fdb_entries(by_vlan.as_deref().unwrap_or_default());
    if entries.is_empty() {
        let older = session.walk_columns(&BRIDGE_FDB_COLUMNS, MAX_FDB_WALK_ROWS, timeout);
        entries = match older.await {
            // The other table was read, and there is no device in it.
            Err((cause, _)) if is_refusal(&cause) && by_vlan.is_some() => Vec::new(),
            older => parse_dot1d_fdb_entries(&older?),
        };
    }
    if !entries.is_empty() {
        let ports = [DOT1D_BASE_PORT_IF_INDEX_COL];
        let ports = session.walk_columns(&ports, MAX_BASE_PORT_WALK_ROWS, timeout);
        let ports = parse_base_port_map(&if_given(ports.await)?.unwrap_or_default());
        for entry in &mut entries {
            entry.interface_index = ports.get(&entry.bridge_port).copied();
        }
    }
    Ok(entries)
}

// ---------------------------------------------------------------------------
// What a device is and what it is cabled to, kept between its polls (`SnmpInventoryCache.ts`,
// #12307 / #13954)
// ---------------------------------------------------------------------------

/// How long what was read of a device's inventory is trusted.
const SNMP_INVENTORY_REFRESH_TTL: Duration = Duration::from_secs(60 * 60);
/// The most devices whose inventory is kept. The one that was polled longest ago goes first.
const SNMP_INVENTORY_CACHE_MAX_DEVICES: usize = 50_000;

/// What changes only when somebody swaps hardware or moves a cable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InventoryPart {
    /// The maker, model, serial number and firmware of the device.
    Hardware,
    LldpNeighbors,
    CdpNeighbors,
}

/// What a poll reads of its device's inventory, and what it need not.
#[derive(Debug, Clone)]
pub(super) struct InventoryOfPoll {
    at: Instant,
    /// When each part was read; `None` for one that is due.
    read_at: [Option<Instant>; 3],
    /// The hardware that is kept, or that this poll has read.
    pub(super) hardware: Option<Value>,
}

impl InventoryOfPoll {
    /// Whether the poll is to read `part`: it was not read within the hour, or not whole.
    pub(super) fn is_due(&self, part: InventoryPart) -> bool {
        self.read_at[part as usize].is_none()
    }

    /// Notes that the poll has read the whole of `part`.
    pub(super) fn has_read(&mut self, part: InventoryPart) {
        self.read_at[part as usize] = Some(self.at);
    }
}

/// What is kept of one device.
#[derive(Debug, Clone)]
struct KeptInventory {
    /// Who answered: its `sysObjectID`, `sysName` and `sysDescr`, hashed.
    identity: String,
    /// How long it had been up at its last poll.
    up_time_seconds: u64,
    inventory: InventoryOfPoll,
}

/// The inventories of the devices that this probe polls.
#[derive(Debug)]
pub(crate) struct SnmpInventoryCache(Mutex<ExpiringCache<KeptInventory>>);

impl SnmpInventoryCache {
    pub(super) fn new(max_devices: usize) -> Self {
        Self(Mutex::new(ExpiringCache::new(max_devices, max_devices)))
    }

    fn identity_of(sys: &SnmpSystemInfo) -> String {
        let mut h = Sha1::new();
        h.update(sys.sys_object_id.as_deref().unwrap_or(""));
        h.update(b"\n");
        h.update(sys.sys_name.as_deref().unwrap_or(""));
        h.update(b"\n");
        h.update(sys.sys_descr.as_deref().unwrap_or(""));
        hex::encode(h.finalize())
    }

    /// What the poll of `device` that begins `now` reads: what was not read for an hour, and all
    /// of it when the device is new to this probe, was restarted since its last poll, or answers
    /// as another one. `sys` is what it says of itself on this poll.
    pub(super) fn plan(
        &self,
        device: Option<&str>,
        sys: &SnmpSystemInfo,
        now: Instant,
    ) -> InventoryOfPoll {
        let known = device.and_then(|device| self.0.lock().get(device, now));
        let known = known.filter(|known| {
            let up_time = sys.sys_up_time_seconds;
            up_time.is_some_and(|up_time| up_time >= known.up_time_seconds)
                && known.identity == Self::identity_of(sys)
        });
        let Some(KeptInventory { mut inventory, .. }) = known else {
            return InventoryOfPoll {
                at: now,
                read_at: [None; 3],
                hardware: None,
            };
        };
        let is_fresh = |read_at: &Instant| {
            now.saturating_duration_since(*read_at) < SNMP_INVENTORY_REFRESH_TTL
        };
        inventory.at = now;
        inventory.read_at = inventory.read_at.map(|read_at| read_at.filter(is_fresh));
        if inventory.is_due(InventoryPart::Hardware) {
            inventory.hardware = None;
        }
        inventory
    }

    /// Keeps what the poll of `device` left of its inventory. Nothing is kept of a device that
    /// does not say how long it has been up: that it was restarted could not be told.
    pub(super) fn record(
        &self,
        device: Option<&str>,
        sys: &SnmpSystemInfo,
        inventory: InventoryOfPoll,
    ) {
        let Some(device) = device else { return };
        let mut kept = self.0.lock();
        let Some(up_time_seconds) = sys.sys_up_time_seconds else {
            kept.forget(device);
            return;
        };
        let now = inventory.at;
        let known = KeptInventory {
            identity: Self::identity_of(sys),
            up_time_seconds,
            inventory,
        };
        kept.set(device, known, 1, now + SNMP_INVENTORY_REFRESH_TTL, now);
    }

    /// Lets go of what is kept of `device`, so that its next poll reads all of it.
    pub(crate) fn forget(&self, device: &str) {
        self.0.lock().forget(device);
    }
}

/// The inventories of the devices that this process polls.
pub(crate) static GLOBAL_SNMP_INVENTORY_CACHE: LazyLock<SnmpInventoryCache> =
    LazyLock::new(|| SnmpInventoryCache::new(SNMP_INVENTORY_CACHE_MAX_DEVICES));
