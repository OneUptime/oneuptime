//! SNMP session, UDP transport, OID polling, config parsing, and monitor poll orchestration.

use super::engine_ids::ENGINE_IDS;
use super::fibre_channel::read_fibre_channel_ports;
use super::hardware_identity::add_what_its_maker_keeps;
use super::transceivers::read_optics;
use super::*;
use crate::monitors::step_limits::{MAX_TYPE_RETRIES, MAX_TYPE_TIMEOUT_MS};

/// Parses SNMPv2 system group varbinds (`1.3.6.1.2.1.1.*`) into `SnmpSystemInfo`.
pub fn parse_system_info(varbinds: &[SnmpVarbind]) -> SnmpSystemInfo {
    let mut info = SnmpSystemInfo::default();
    for vb in varbinds {
        if matches!(
            vb.value,
            SnmpValue::NoSuchObject
                | SnmpValue::NoSuchInstance
                | SnmpValue::EndOfMibView
                | SnmpValue::Null
        ) {
            continue;
        }
        match vb.oid.as_str() {
            "1.3.6.1.2.1.1.1.0" => info.sys_descr = Some(vb.value.to_display_string()),
            "1.3.6.1.2.1.1.2.0" => info.sys_object_id = Some(vb.value.to_display_string()),
            "1.3.6.1.2.1.1.3.0" => {
                if let Some(ticks) = vb.value.as_u64() {
                    info.sys_up_time_seconds = Some(ticks / 100);
                }
            }
            "1.3.6.1.2.1.1.4.0" => info.sys_contact = Some(vb.value.to_display_string()),
            "1.3.6.1.2.1.1.5.0" => info.sys_name = Some(vb.value.to_display_string()),
            "1.3.6.1.2.1.1.6.0" => info.sys_location = Some(vb.value.to_display_string()),
            "1.3.6.1.6.3.10.2.1.1.0" => {
                if let SnmpValue::OctetString(ref raw) = vb.value {
                    if !raw.is_empty() {
                        info.snmp_engine_id = Some(hex::encode_upper(raw));
                    }
                }
            }
            _ => {}
        }
    }
    info
}

/// Parses IF-MIB `ifTable`/`ifXTable` varbinds into structured `SnmpInterface` entries.
pub fn parse_if_mib_interfaces(varbinds: &[SnmpVarbind]) -> Vec<SnmpInterface> {
    let mut by_idx: BTreeMap<u32, SnmpInterface> = BTreeMap::new();
    for vb in varbinds {
        let Some((prefix, idx_str)) = vb.oid.rsplit_once('.') else {
            continue;
        };
        let Ok(if_idx) = idx_str.parse::<u32>() else {
            continue;
        };
        let entry = by_idx.entry(if_idx).or_insert_with(|| SnmpInterface {
            interface_index: if_idx,
            name: String::new(),
            description: None,
            alias: None,
            is_operationally_up: false,
            is_administratively_up: false,
            mac_address: None,
            interface_type: None,
            speed_in_bits_per_second: None,
            in_octets: None,
            in_octets_counter_bits: None,
            out_octets: None,
            out_octets_counter_bits: None,
            in_errors: None,
            out_errors: None,
            in_discards: None,
            out_discards: None,
            fibre_channel: None,
        });
        if matches!(
            vb.value,
            SnmpValue::NoSuchObject
                | SnmpValue::NoSuchInstance
                | SnmpValue::EndOfMibView
                | SnmpValue::Null
        ) {
            continue;
        }
        match prefix {
            "1.3.6.1.2.1.2.2.1.2" => {
                let s = vb.value.to_display_string();
                if !s.is_empty() {
                    entry.description = Some(s);
                }
            } // ifDescr
            "1.3.6.1.2.1.31.1.1.1.1" => entry.name = vb.value.to_display_string(), // ifName
            "1.3.6.1.2.1.31.1.1.1.18" => {
                let s = vb.value.to_display_string();
                if !s.is_empty() {
                    entry.alias = Some(s);
                }
            } // ifAlias
            "1.3.6.1.2.1.2.2.1.3" => entry.interface_type = vb.value.as_u64().map(|v| v as u32),
            "1.3.6.1.2.1.2.2.1.5" => {
                if entry.speed_in_bits_per_second.is_none() {
                    entry.speed_in_bits_per_second = vb.value.as_u64();
                }
            }
            "1.3.6.1.2.1.31.1.1.1.15" => {
                if let Some(mbps) = vb.value.as_u64() {
                    if mbps > 0 {
                        entry.speed_in_bits_per_second = Some(mbps.saturating_mul(1_000_000));
                    }
                }
            }
            "1.3.6.1.2.1.2.2.1.6" => {
                if let SnmpValue::OctetString(ref b) = vb.value {
                    if !b.is_empty() && !b.iter().all(|&x| x == 0) {
                        entry.mac_address = Some(
                            b.iter()
                                .map(|x| format!("{x:02x}"))
                                .collect::<Vec<_>>()
                                .join(":"),
                        );
                    }
                }
            }
            "1.3.6.1.2.1.2.2.1.7" => entry.is_administratively_up = vb.value.as_u64() == Some(1),
            "1.3.6.1.2.1.2.2.1.8" => entry.is_operationally_up = vb.value.as_u64() == Some(1),
            "1.3.6.1.2.1.2.2.1.10" => {
                // 32-bit ifInOctets: never overwrite a 64-bit ifHCInOctets reading.
                if entry.in_octets_counter_bits != Some(64) {
                    if let Some(v) = vb.value.as_u64() {
                        entry.in_octets = Some(v);
                        entry.in_octets_counter_bits = Some(32);
                    }
                }
            }
            "1.3.6.1.2.1.31.1.1.1.6" => {
                if let Some(v) = vb.value.as_u64() {
                    entry.in_octets = Some(v);
                    entry.in_octets_counter_bits = Some(64);
                }
            }
            "1.3.6.1.2.1.2.2.1.16" => {
                // 32-bit ifOutOctets: never overwrite a 64-bit ifHCOutOctets reading.
                if entry.out_octets_counter_bits != Some(64) {
                    if let Some(v) = vb.value.as_u64() {
                        entry.out_octets = Some(v);
                        entry.out_octets_counter_bits = Some(32);
                    }
                }
            }
            "1.3.6.1.2.1.31.1.1.1.10" => {
                if let Some(v) = vb.value.as_u64() {
                    entry.out_octets = Some(v);
                    entry.out_octets_counter_bits = Some(64);
                }
            }
            "1.3.6.1.2.1.2.2.1.13" => entry.in_discards = vb.value.as_u64(),
            "1.3.6.1.2.1.2.2.1.14" => entry.in_errors = vb.value.as_u64(),
            "1.3.6.1.2.1.2.2.1.19" => entry.out_discards = vb.value.as_u64(),
            "1.3.6.1.2.1.2.2.1.20" => entry.out_errors = vb.value.as_u64(),
            _ => {}
        }
    }
    for port in by_idx.values_mut().filter(|port| port.name.is_empty()) {
        let number = port.interface_index;
        let described = port.description.clone();
        port.name = described.unwrap_or_else(|| format!("Interface {number}"));
    }
    by_idx.into_values().collect()
}

/// Groups walked column varbinds into `SnmpTableResult` respecting `max_rows`.
pub fn assemble_snmp_table(
    key: &str,
    column_oids: &[String],
    varbinds: &[SnmpVarbind],
    max_rows: usize,
) -> SnmpTableResult {
    let mut rows_by_idx: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
    let mut is_truncated = false;
    for vb in varbinds {
        for col in column_oids {
            let prefix = format!("{col}.");
            if let Some(index) = vb.oid.strip_prefix(&prefix) {
                if !rows_by_idx.contains_key(index) && rows_by_idx.len() >= max_rows {
                    is_truncated = true;
                    continue;
                }
                rows_by_idx
                    .entry(index.to_string())
                    .or_default()
                    .insert(col.clone(), vb.polled_value());
            }
        }
    }
    let rows = rows_by_idx
        .into_iter()
        .map(|(index, values)| SnmpTableResultRow { index, values })
        .collect();
    SnmpTableResult {
        key: key.to_string(),
        rows,
        is_truncated: if is_truncated { Some(true) } else { None },
        failure_cause: None,
    }
}

/// Sends `packet` to `target` and waits up to `timeout` for the reply to `request_id`. While none
/// comes it sends the same again, up to `retries` times, and the reply to any of them counts: that
/// of a slow device to the first may come after the second was sent.
/// As in net-snmp's `Session.onMsg`, a datagram that does not decode and a reply to another
/// request answer nothing, and are passed over; and the reply may come from any address: an
/// agent polled on a virtual or multi-homed address can answer from another.
/// `Err` carries the failure cause and whether it was a timeout.
pub(super) async fn exchange_snmp_request(
    target: SocketAddr,
    packet: &[u8],
    request_id: i64,
    patience: (Duration, u32),
) -> Result<SnmpMessage, (String, bool)> {
    exchange_snmp_request_with_security(target, packet, request_id, patience, None, None, None)
        .await
}

pub(super) async fn exchange_snmp_request_with_security(
    target: SocketAddr,
    packet: &[u8],
    request_id: i64,
    (timeout, mut retries): (Duration, u32),
    expected_v3_level: Option<SnmpSecurityLevel>,
    auth_ctx: Option<(SnmpV3AuthProtocol, &[u8])>,
    priv_ctx: Option<(SnmpV3PrivProtocol, &[u8])>,
) -> Result<SnmpMessage, (String, bool)> {
    let sock = UdpSocket::bind(wildcard_bind_addr(target))
        .await
        .map_err(udp_failure("bind"))?;
    sock.send_to(packet, target)
        .await
        .map_err(udp_failure("send"))?;

    let mut deadline = tokio::time::Instant::now() + timeout;
    let mut buf = vec![0u8; 65535];
    loop {
        let Ok(received) = tokio::time::timeout_at(deadline, sock.recv(&mut buf)).await else {
            if retries == 0 {
                return Err((format!("SNMP poll to {target} timed out"), true));
            }
            retries -= 1;
            sock.send_to(packet, target)
                .await
                .map_err(udp_failure("send"))?;
            deadline = tokio::time::Instant::now() + timeout;
            continue;
        };
        let len = received.map_err(udp_failure("recv"))?;
        let raw = &buf[..len];
        match peek_snmp_version(raw) {
            Ok(SnmpVersion::V3) => {
                let Ok(env) = decode_snmp_v3_envelope(raw) else {
                    continue;
                };
                if env.msg_data_tag == 0x30 {
                    let Ok(msg) = decode_snmp_v3_scoped_pdu(&env, None) else {
                        continue;
                    };
                    let matches = msg.request_id == request_id
                        || (msg.pdu_tag == PDU_REPORT && env.msg_id == request_id);
                    if !matches {
                        continue;
                    }
                    if msg.pdu_tag == PDU_REPORT {
                        return Ok(msg);
                    }
                    if expected_v3_level == Some(SnmpSecurityLevel::AuthPriv) {
                        return Err((
                            "SNMPv3 agent replied without privacy encryption to authPriv request"
                                .to_string(),
                            false,
                        ));
                    }
                    if let Some((alg, key)) = auth_ctx {
                        if env.security_level == SnmpSecurityLevel::NoAuthNoPriv {
                            return Err((
                                "SNMPv3 agent replied without authentication to authenticated request"
                                    .to_string(),
                                false,
                            ));
                        }
                        if !verify_snmp_v3_hmac(raw, &env.auth_params, key, alg) {
                            return Err((
                                "SNMPv3 response HMAC verification failed".to_string(),
                                false,
                            ));
                        }
                    }
                    return Ok(msg);
                } else if env.msg_data_tag == 0x04 {
                    if env.msg_id != request_id {
                        continue;
                    }
                    if let Some((alg, key)) = auth_ctx {
                        if !verify_snmp_v3_hmac(raw, &env.auth_params, key, alg) {
                            return Err((
                                "SNMPv3 response HMAC verification failed".to_string(),
                                false,
                            ));
                        }
                    }
                    let msg = decode_snmp_v3_scoped_pdu(&env, priv_ctx)
                        .map_err(|e| (format!("SNMPv3 response decryption failed: {e}"), false))?;
                    if msg.request_id == request_id || msg.pdu_tag == PDU_REPORT {
                        return Ok(msg);
                    }
                }
            }
            Ok(SnmpVersion::V1 | SnmpVersion::V2c) => {
                let reply = decode_snmp_message(raw)
                    .ok()
                    .filter(|msg| msg.request_id == request_id);
                if let Some(msg) = reply {
                    return Ok(msg);
                }
            }
            Err(_) => {}
        }
    }
}

impl From<Unreadable> for (String, bool) {
    fn from(unreadable: Unreadable) -> Self {
        (unreadable.to_string(), false)
    }
}

/// Maps a UDP socket error during `step` (`bind`, `send`, `recv`) to a poll failure.
pub(super) fn udp_failure(step: &'static str) -> impl FnOnce(std::io::Error) -> (String, bool) {
    move |e| (format!("UDP {step} failed: {e}"), false)
}

pub(super) fn snmp_err_resp(
    start: Instant,
    cause: String,
    is_timeout: bool,
) -> SnmpMonitorResponse {
    SnmpMonitorResponse {
        is_online: false,
        response_time_in_ms: start.elapsed().as_secs_f64() * 1000.0,
        failure_cause: cause,
        oid_responses: Vec::new(),
        is_timeout: Some(is_timeout),
        probe_attempts: None,
        total_attempts: Some(1),
        ..SnmpMonitorResponse::default()
    }
}

// ---------------------------------------------------------------------------
// Full SNMP monitor poll (v1/v2c/v3, OIDs, system info, IF-MIB, tables) and
// bounded SNMP OID tree walk (on-demand diagnostics)
// ---------------------------------------------------------------------------

/// An error-status (RFC 1157 4.1.1): the answer would not fit into one message.
pub(super) const TOO_BIG: i64 = 1;
/// An error-status: the device does not have the object that the error-index names.
pub(super) const NO_SUCH_NAME: i64 = 2;

/// SNMPv2 system group OIDs (`1.3.6.1.2.1.1.{1..6}.0`), read in their own best-effort GET.
pub(super) const SYSTEM_GROUP_OIDS: [&str; 6] = [
    "1.3.6.1.2.1.1.1.0", // sysDescr
    "1.3.6.1.2.1.1.2.0", // sysObjectID
    "1.3.6.1.2.1.1.3.0", // sysUpTime
    "1.3.6.1.2.1.1.4.0", // sysContact
    "1.3.6.1.2.1.1.5.0", // sysName
    "1.3.6.1.2.1.1.6.0", // sysLocation
];

/// SNMPv3/v2c `snmpEngineID.0` scalar — NEVER included in an SNMPv1 GET.
pub(super) const SNMP_ENGINE_ID_OID: &str = "1.3.6.1.6.3.10.2.1.1.0";

/// Liveness fallback OIDs when `config.oids` is empty (`sysUpTime.0`, then `sysDescr.0`,
/// then the remaining system group scalars).
pub(super) const LIVENESS_PROBE_OIDS: [&str; 6] = [
    "1.3.6.1.2.1.1.3.0", // sysUpTime
    "1.3.6.1.2.1.1.1.0", // sysDescr
    "1.3.6.1.2.1.1.2.0", // sysObjectID
    "1.3.6.1.2.1.1.5.0", // sysName
    "1.3.6.1.2.1.1.4.0", // sysContact
    "1.3.6.1.2.1.1.6.0", // sysLocation
];

/// Required IF-MIB `ifTable` columns walked per column (12 columns).
pub(super) const IF_TABLE_COLUMNS: [&str; 12] = [
    "1.3.6.1.2.1.2.2.1.2",  // ifDescr
    "1.3.6.1.2.1.2.2.1.3",  // ifType
    "1.3.6.1.2.1.2.2.1.5",  // ifSpeed
    "1.3.6.1.2.1.2.2.1.6",  // ifPhysAddress
    "1.3.6.1.2.1.2.2.1.7",  // ifAdminStatus
    "1.3.6.1.2.1.2.2.1.8",  // ifOperStatus
    "1.3.6.1.2.1.2.2.1.10", // ifInOctets
    "1.3.6.1.2.1.2.2.1.13", // ifInDiscards
    "1.3.6.1.2.1.2.2.1.14", // ifInErrors
    "1.3.6.1.2.1.2.2.1.16", // ifOutOctets
    "1.3.6.1.2.1.2.2.1.19", // ifOutDiscards
    "1.3.6.1.2.1.2.2.1.20", // ifOutErrors
];

/// Optional IF-MIB `ifXTable` columns walked per column (5 columns).
pub(super) const IF_X_TABLE_COLUMNS: [&str; 5] = [
    "1.3.6.1.2.1.31.1.1.1.1",  // ifName
    "1.3.6.1.2.1.31.1.1.1.6",  // ifHCInOctets
    "1.3.6.1.2.1.31.1.1.1.10", // ifHCOutOctets
    "1.3.6.1.2.1.31.1.1.1.15", // ifHighSpeed
    "1.3.6.1.2.1.31.1.1.1.18", // ifAlias
];

/// Per-column varbind cap for IF-MIB `ifTable` / `ifXTable` walks (supports large chassis switches).
pub const IF_MIB_COLUMN_MAX_ROWS: usize = 16_384;

/// LLDP-MIB `lldpRemTable` columns.
pub(super) const LLDP_REM_COLUMNS: [&str; 3] = [
    "1.0.8802.1.1.2.1.4.1.1.5", // lldpRemChassisId
    "1.0.8802.1.1.2.1.4.1.1.7", // lldpRemPortId
    "1.0.8802.1.1.2.1.4.1.1.9", // lldpRemSysName
];
/// LLDP-MIB `lldpRemManAddrTable` column (`lldpRemManAddrIfSubtype`).
pub(super) const LLDP_REM_MAN_ADDR_COL: &str = "1.0.8802.1.1.2.1.4.2.1.3";

/// CISCO-CDP-MIB `cdpCacheTable` columns.
pub(super) const CDP_CACHE_COLUMNS: [&str; 5] = [
    "1.3.6.1.4.1.9.9.23.1.2.1.1.3", // cdpCacheAddressType
    "1.3.6.1.4.1.9.9.23.1.2.1.1.4", // cdpCacheAddress
    "1.3.6.1.4.1.9.9.23.1.2.1.1.6", // cdpCacheDeviceId
    "1.3.6.1.4.1.9.9.23.1.2.1.1.7", // cdpCacheDevicePort
    "1.3.6.1.4.1.9.9.23.1.2.1.1.8", // cdpCachePlatform
];

/// IP-MIB `ipNetToMediaTable` columns (ARP cache).
pub(super) const ARP_TABLE_COLUMNS: [&str; 4] = [
    "1.3.6.1.2.1.4.22.1.1", // ipNetToMediaIfIndex
    "1.3.6.1.2.1.4.22.1.2", // ipNetToMediaPhysAddress
    "1.3.6.1.2.1.4.22.1.3", // ipNetToMediaNetAddress
    "1.3.6.1.2.1.4.22.1.4", // ipNetToMediaType
];

/// Q-BRIDGE-MIB `dot1qTpFdbTable` columns.
pub(super) const QBRIDGE_FDB_COLUMNS: [&str; 2] = [
    "1.3.6.1.2.1.17.7.1.2.2.1.2", // dot1qTpFdbPort
    "1.3.6.1.2.1.17.7.1.2.2.1.3", // dot1qTpFdbStatus
];

/// BRIDGE-MIB `dot1dTpFdbTable` columns (fallback when Q-BRIDGE yields nothing).
pub(super) const BRIDGE_FDB_COLUMNS: [&str; 3] = [
    "1.3.6.1.2.1.17.4.3.1.1", // dot1dTpFdbAddress
    "1.3.6.1.2.1.17.4.3.1.2", // dot1dTpFdbPort
    "1.3.6.1.2.1.17.4.3.1.3", // dot1dTpFdbStatus
];

/// BRIDGE-MIB `dot1dBasePortIfIndex` column.
pub(super) const DOT1D_BASE_PORT_IF_INDEX_COL: &str = "1.3.6.1.2.1.17.1.4.1.2";

/// Per-column caps for topology and endpoint walks.
pub(super) const MAX_NEIGHBOR_WALK_ROWS: usize = 4_096;
pub(super) const MAX_ARP_WALK_ROWS: usize = 10_000;
pub(super) const MAX_FDB_WALK_ROWS: usize = 10_000;
pub(super) const MAX_BASE_PORT_WALK_ROWS: usize = 4_096;

/// Default value length cap for SNMP walk diagnostic rows (`SNMP_WALK_MAX_VALUE_LENGTH`).
pub const SNMP_WALK_MAX_VALUE_LENGTH: usize = 1024;
/// Default OID limit for a single SNMP walk diagnostic page (`SNMP_WALK_MAX_OIDS`).
pub const SNMP_WALK_DEFAULT_MAX_OIDS: usize = 1000;
/// Default time budget for an SNMP walk diagnostic (`SNMP_WALK_TIME_BUDGET_IN_MS`).
pub const SNMP_WALK_DEFAULT_TIME_BUDGET_MS: u64 = 45_000;
/// Default per-request timeout for SNMP walk diagnostics (`SNMP_WALK_REQUEST_TIMEOUT_IN_MS`).
pub const SNMP_WALK_DEFAULT_REQUEST_TIMEOUT_MS: u64 = 5_000;
/// Default GETBULK max-repetitions for SNMP walk diagnostics.
pub const SNMP_WALK_DEFAULT_MAX_REPETITIONS: u32 = 25;
/// Default pause between SNMP walk requests in milliseconds.
pub const SNMP_WALK_DEFAULT_PAUSE_MS: u64 = 20;

/// Single configured OID to query in an SNMP monitor step.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpPollOid {
    /// Dotted numeric OID string.
    pub oid: String,
    /// Optional operator-friendly name echoed into `SnmpOidResponse`.
    #[serde(default)]
    pub name: Option<String>,
}

/// Configured SNMP table walk in a monitor or device poll config.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpPollTable {
    /// Logical table key echoed into `SnmpTableResult.key`.
    pub key: String,
    /// Column OID prefixes to walk.
    #[serde(default)]
    pub column_oids: Vec<String>,
    /// Columns that name the rows found, read by the index of each: they name every part of a
    /// chassis, and a walk of them would read all of it.
    #[serde(default)]
    pub label_oids: Vec<String>,
    /// Maximum rows returned before truncating (`default: 200`).
    #[serde(default = "default_table_max_rows")]
    pub max_rows: usize,
}

pub(super) fn default_table_max_rows() -> usize {
    200
}

/// SNMPv3 authentication settings parsed from `MonitorStepSnmpMonitor.snmpV3Auth`.
#[derive(Clone, PartialEq, Eq)]
pub struct SnmpV3PollAuth {
    /// USM security level (`noAuthNoPriv`, `authNoPriv`, `authPriv`).
    pub security_level: SnmpSecurityLevel,
    /// USM user name (`securityName`).
    pub username: String,
    /// Authentication digest protocol (`md5`, `sha`, `sha256`, `sha512`).
    pub auth_protocol: Option<SnmpV3AuthProtocol>,
    /// Authentication passphrase.
    pub auth_key: Option<String>,
    /// Privacy encryption protocol (`des`, `aes`, `aes128`, `aes192`, `aes256`) when `authPriv`.
    pub priv_protocol: Option<SnmpV3PrivProtocol>,
    /// Privacy passphrase when `authPriv`.
    pub priv_key: Option<String>,
    /// Optional SNMPv3 context name (e.g. `"VF:128"`).
    pub context_name: String,
    /// Optional pre-known authoritative engine ID bytes.
    pub engine_id: Vec<u8>,
}

impl std::fmt::Debug for SnmpV3PollAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnmpV3PollAuth")
            .field("security_level", &self.security_level)
            .field("username", &self.username)
            .field("auth_protocol", &self.auth_protocol)
            .field("auth_key", &self.auth_key.as_ref().map(|_| "[REDACTED]"))
            .field("priv_protocol", &self.priv_protocol)
            .field("priv_key", &self.priv_key.as_ref().map(|_| "[REDACTED]"))
            .field("context_name", &self.context_name)
            .field("engine_id_len", &self.engine_id.len())
            .finish()
    }
}

/// Full SNMP polling specification matching `MonitorStepSnmpMonitor`.
#[derive(Clone, PartialEq, Eq)]
pub struct SnmpPollConfig {
    /// Target hostname or IP address.
    pub hostname: String,
    /// Target UDP port (default `161`).
    pub port: u16,
    /// SNMP protocol version (`V1`, `V2c`, `V3`).
    pub version: SnmpVersion,
    /// Community string for SNMPv1/v2c (default `"public"`).
    pub community: String,
    /// SNMPv3 authentication parameters when `version == SnmpVersion::V3`.
    pub v3_auth: Option<SnmpV3PollAuth>,
    /// Configuration validation error captured during JSON parsing (e.g. unsupported protocol).
    pub config_error: Option<String>,
    /// Explicit scalar OIDs requested by the monitor/device.
    pub oids: Vec<SnmpPollOid>,
    /// Per-request timeout.
    pub timeout: Duration,
    /// Retry attempts after initial failure.
    pub retries: u32,
    /// Whether to walk IF-MIB `ifTable`/`ifXTable` for interface status & counters.
    pub monitor_interfaces: bool,
    /// Opt-in optical transceiver DOM collection (`collectTransceivers`).
    pub collect_transceivers: bool,
    /// Opt-in ARP/FDB endpoint collection (`collectEndpoints`).
    pub collect_endpoints: bool,
    /// Additional SNMP tables to walk (`tableResults`).
    pub tables: Vec<SnmpPollTable>,
    /// Whether to also read the standard SNMPv2 system group + `snmpEngineID`.
    pub read_system_info: bool,
    /// Maximum OIDs sent per SNMP GET PDU (`PROBE_SNMP_GET_CHUNK_SIZE`, default `20`, min `1`).
    pub get_chunk_size: usize,
    /// Optional cache key enabling cross-poll SNMP inventory caching (`SnmpInventoryCache`).
    pub inventory_cache_key: Option<String>,
}

impl std::fmt::Debug for SnmpPollConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnmpPollConfig")
            .field("hostname", &self.hostname)
            .field("port", &self.port)
            .field("version", &self.version)
            .field("community", &"[REDACTED]")
            .field("v3_auth", &self.v3_auth)
            .field("config_error", &self.config_error)
            .field("oids_len", &self.oids.len())
            .field("timeout", &self.timeout)
            .field("retries", &self.retries)
            .field("monitor_interfaces", &self.monitor_interfaces)
            .field("collect_transceivers", &self.collect_transceivers)
            .field("collect_endpoints", &self.collect_endpoints)
            .field("tables_len", &self.tables.len())
            .field("read_system_info", &self.read_system_info)
            .field("get_chunk_size", &self.get_chunk_size)
            .field("inventory_cache_key", &self.inventory_cache_key)
            .finish()
    }
}

impl SnmpPollConfig {
    /// Parses a wire `MonitorStepSnmpMonitor` JSON object into `SnmpPollConfig`.
    pub fn from_json(value: &Value) -> Self {
        let version = parse_snmp_version(value.get("snmpVersion").and_then(Value::as_str));
        let hostname = value
            .get("hostname")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or_default()
            .to_string();
        let port = value
            .get("port")
            .and_then(Value::as_u64)
            .and_then(|p| u16::try_from(p).ok())
            .filter(|&p| p > 0)
            .unwrap_or(161);
        let community = value
            .get("communityString")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("public")
            .to_string();
        let timeout_ms = value
            .get("timeout")
            .and_then(Value::as_u64)
            .filter(|&ms| ms >= 100)
            .map_or(5_000, |ms| ms.min(MAX_TYPE_TIMEOUT_MS));
        let retries = value
            .get("retries")
            .and_then(Value::as_u64)
            .and_then(|r| u32::try_from(r).ok())
            .map_or(2, |retries| retries.min(MAX_TYPE_RETRIES));
        let monitor_interfaces = value
            .get("monitorInterfaces")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let oids = value
            .get("oids")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let oid = item.get("oid").and_then(Value::as_str)?.trim().to_string();
                        if oid.is_empty() {
                            return None;
                        }
                        let name = item
                            .get("name")
                            .and_then(Value::as_str)
                            .map(ToString::to_string);
                        Some(SnmpPollOid { oid, name })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let tables = value
            .get("tables")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let key = item.get("key").and_then(Value::as_str)?.trim().to_string();
                        if key.is_empty() {
                            return None;
                        }
                        let oids = |field: &str| -> Vec<String> {
                            let oids = item.get(field).and_then(Value::as_array);
                            oids.into_iter()
                                .flatten()
                                .filter_map(Value::as_str)
                                .map(|s| s.trim().trim_start_matches('.').to_string())
                                .filter(|s| !s.is_empty())
                                .collect()
                        };
                        let max_rows = item
                            .get("maxRows")
                            .and_then(Value::as_u64)
                            .and_then(|n| usize::try_from(n).ok())
                            .filter(|&n| n > 0)
                            .unwrap_or(200);
                        Some(SnmpPollTable {
                            key,
                            column_oids: oids("columnOids"),
                            label_oids: oids("labelOids"),
                            max_rows,
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();

        let (v3_auth, config_error) = match value.get("snmpV3Auth") {
            Some(v) if !v.is_null() => match parse_snmp_v3_auth(v) {
                Ok(auth) => (auth, None),
                Err(err) => (None, (version == SnmpVersion::V3).then_some(err)),
            },
            _ => (None, None),
        };
        let collect_transceivers = value
            .get("collectTransceivers")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let collect_endpoints = value
            .get("collectEndpoints")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        Self {
            hostname,
            port,
            version,
            community,
            v3_auth,
            config_error,
            oids,
            timeout: Duration::from_millis(timeout_ms),
            retries,
            monitor_interfaces,
            collect_transceivers,
            collect_endpoints,
            tables,
            read_system_info: true,
            get_chunk_size: crate::config::DEFAULT_SNMP_GET_CHUNK_SIZE,
            inventory_cache_key: None,
        }
    }

    /// Returns the SNMP version in OneUptime's wire spelling (`"1"`, `"2c"`, `"3"`).
    pub const fn version_str(&self) -> &'static str {
        match self.version {
            SnmpVersion::V1 => "1",
            SnmpVersion::V2c => "2c",
            SnmpVersion::V3 => "3",
        }
    }
}

pub(super) fn parse_snmp_version(raw: Option<&str>) -> SnmpVersion {
    match raw
        .map(str::trim)
        .unwrap_or("2c")
        .to_ascii_lowercase()
        .as_str()
    {
        "1" | "v1" => SnmpVersion::V1,
        "3" | "v3" => SnmpVersion::V3,
        _ => SnmpVersion::V2c,
    }
}

/// Strictly parses an `snmpV3Auth` JSON object, refusing unrecognized protocols or missing keys.
pub fn parse_snmp_v3_auth(value: &Value) -> Result<Option<SnmpV3PollAuth>, String> {
    let Some(map) = value.as_object() else {
        return Ok(None);
    };
    let username = map
        .get("username")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let Some(username) = username else {
        return Ok(None);
    };

    let security_level = match map.get("securityLevel").and_then(Value::as_str) {
        Some(raw) => parse_snmp_v3_security_level(raw)?,
        None => SnmpSecurityLevel::NoAuthNoPriv,
    };

    let auth_proto_raw = map
        .get("authProtocol")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let auth_protocol = match auth_proto_raw {
        Some(raw) => Some(parse_snmp_v3_auth_protocol(raw)?),
        None if security_level != SnmpSecurityLevel::NoAuthNoPriv => Some(SnmpV3AuthProtocol::Md5),
        None => None,
    };

    let auth_key = map
        .get("authKey")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let priv_proto_raw = map
        .get("privProtocol")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let priv_protocol = match priv_proto_raw {
        Some(raw) => Some(parse_snmp_v3_priv_protocol(raw)?),
        None if security_level == SnmpSecurityLevel::AuthPriv => Some(SnmpV3PrivProtocol::Des),
        None => None,
    };

    let priv_key = map
        .get("privKey")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    if security_level != SnmpSecurityLevel::NoAuthNoPriv && auth_key.is_none() {
        return Err(
            "SNMPv3 authNoPriv/authPriv requires a non-empty authentication key (authKey)"
                .to_string(),
        );
    }
    if security_level == SnmpSecurityLevel::AuthPriv && priv_key.is_none() {
        return Err("SNMPv3 authPriv requires a non-empty privacy key (privKey)".to_string());
    }

    let context_name = map
        .get("contextName")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let engine_id = map
        .get("engineId")
        .and_then(Value::as_str)
        .and_then(decode_hex_engine_id)
        .unwrap_or_default();

    Ok(Some(SnmpV3PollAuth {
        security_level,
        username,
        auth_protocol,
        auth_key,
        priv_protocol,
        priv_key,
        context_name,
        engine_id,
    }))
}

/// Decodes a hex-encoded SNMP engine ID, ignoring whitespace, colons, dashes, dots, and `0x`.
pub fn decode_hex_engine_id(raw: &str) -> Option<Vec<u8>> {
    let cleaned: String = raw
        .trim()
        .trim_start_matches("0x")
        .trim_start_matches("0X")
        .chars()
        .filter(|c| !matches!(c, ' ' | '\t' | ':' | '-' | '.'))
        .collect();
    if cleaned.is_empty() {
        return None;
    }
    hex::decode(&cleaned).ok()
}

/// Compares two dotted numeric OIDs lexicographically arc by arc.
pub fn compare_oid_str(a: &str, b: &str) -> Ordering {
    let mut a_arcs = a.trim().trim_start_matches('.').split('.');
    let mut b_arcs = b.trim().trim_start_matches('.').split('.');
    loop {
        match (a_arcs.next(), b_arcs.next()) {
            (Some(sa), Some(sb)) => {
                let na = sa.parse::<u64>().unwrap_or(0);
                let nb = sb.parse::<u64>().unwrap_or(0);
                match na.cmp(&nb) {
                    Ordering::Equal => continue,
                    other => return other,
                }
            }
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
        }
    }
}

/// Returns `true` when `oid` equals `root` or lies strictly beneath `root.`.
pub fn oid_is_under(oid: &str, root: &str) -> bool {
    let oid_clean = oid.trim().trim_start_matches('.');
    let root_clean = root.trim().trim_start_matches('.');
    oid_clean == root_clean
        || oid_clean
            .strip_prefix(root_clean)
            .is_some_and(|rest| rest.starts_with('.'))
}

pub(crate) async fn resolve_snmp_target(
    hostname: &str,
    port: u16,
    timeout: Duration,
) -> Result<SocketAddr, (String, bool)> {
    let trimmed = hostname
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']');
    if trimmed.is_empty() {
        return Err(("SNMP hostname is not specified".to_string(), false));
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, port));
    }
    let resolved = tokio::time::timeout(timeout, lookup_host((trimmed, port)))
        .await
        .map_err(|_| (format!("Timed out resolving SNMP host '{trimmed}'"), true))?
        .map_err(|e| {
            (
                format!("Could not resolve SNMP host '{trimmed}': {e}"),
                false,
            )
        })?;
    resolved
        .into_iter()
        .next()
        .ok_or_else(|| (format!("Could not resolve SNMP host '{trimmed}'"), false))
}

#[derive(Clone)]
pub(crate) struct SnmpSession {
    target: SocketAddr,
    pub(super) version: SnmpVersion,
    community: String,
    v3_auth: Option<SnmpV3PollAuth>,
    pub(super) v3_engine_id: Vec<u8>,
    v3_engine_boots: i64,
    v3_engine_time: i64,
    /// How many times a question is sent again while no answer comes.
    pub(super) retries: u32,
}

impl std::fmt::Debug for SnmpSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SnmpSession")
            .field("target", &self.target)
            .field("version", &self.version)
            .field("community", &"[REDACTED]")
            .field("v3_auth", &self.v3_auth)
            .field("v3_engine_id_len", &self.v3_engine_id.len())
            .field("v3_engine_boots", &self.v3_engine_boots)
            .field("v3_engine_time", &self.v3_engine_time)
            .field("retries", &self.retries)
            .finish()
    }
}

impl SnmpSession {
    pub(crate) fn from_config(target: SocketAddr, config: &SnmpPollConfig) -> Result<Self, String> {
        if let Some(ref err) = config.config_error {
            return Err(err.clone());
        }
        let mut v3_auth = config.v3_auth.clone();
        if config.version == SnmpVersion::V3 {
            let Some(ref mut auth) = v3_auth else {
                return Err("SNMPv3 requires snmpV3Auth with a non-empty username".to_string());
            };
            if auth.username.trim().is_empty() {
                return Err("SNMPv3 requires snmpV3Auth with a non-empty username".to_string());
            }
            if auth.security_level != SnmpSecurityLevel::NoAuthNoPriv {
                if auth.auth_key.as_deref().is_none_or(str::is_empty) {
                    return Err(
                        "SNMPv3 authNoPriv/authPriv requires a non-empty authentication key (authKey)"
                            .to_string(),
                    );
                }
                if auth.auth_protocol.is_none() {
                    auth.auth_protocol = Some(SnmpV3AuthProtocol::Md5);
                }
            }
            if auth.security_level == SnmpSecurityLevel::AuthPriv {
                if auth.priv_key.as_deref().is_none_or(str::is_empty) {
                    return Err(
                        "SNMPv3 authPriv requires a non-empty privacy key (privKey)".to_string()
                    );
                }
                if auth.priv_protocol.is_none() {
                    auth.priv_protocol = Some(SnmpV3PrivProtocol::Des);
                }
            }
        }
        let engine_id = v3_auth
            .as_ref()
            .map(|a| a.engine_id.clone())
            .unwrap_or_default();
        Ok(Self {
            target,
            version: config.version,
            community: config.community.clone(),
            v3_auth,
            v3_engine_id: engine_id,
            v3_engine_boots: 0,
            v3_engine_time: 0,
            retries: 0,
        })
    }

    fn localized_auth_key(&self) -> Result<Option<(SnmpV3AuthProtocol, Vec<u8>)>, SnmpError> {
        if self.version != SnmpVersion::V3 {
            return Ok(None);
        }
        let auth_cfg = self
            .v3_auth
            .as_ref()
            .ok_or_else(|| SnmpError::MalformedBer("SNMPv3 auth missing".to_string()))?;
        if auth_cfg.security_level == SnmpSecurityLevel::NoAuthNoPriv {
            return Ok(None);
        }
        let alg = auth_cfg.auth_protocol.ok_or_else(|| {
            SnmpError::MalformedBer("SNMPv3 authentication protocol missing".to_string())
        })?;
        let pass = auth_cfg
            .auth_key
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                SnmpError::MalformedBer("SNMPv3 authentication key missing".to_string())
            })?;
        Ok(Some((
            alg,
            localize_snmp_v3_key(pass, &self.v3_engine_id, alg),
        )))
    }

    fn localized_priv_key(&self) -> Result<Option<(SnmpV3PrivProtocol, Vec<u8>)>, SnmpError> {
        if self.version != SnmpVersion::V3 {
            return Ok(None);
        }
        let auth_cfg = self
            .v3_auth
            .as_ref()
            .ok_or_else(|| SnmpError::MalformedBer("SNMPv3 auth missing".to_string()))?;
        if auth_cfg.security_level != SnmpSecurityLevel::AuthPriv {
            return Ok(None);
        }
        let auth_alg = auth_cfg.auth_protocol.ok_or_else(|| {
            SnmpError::MalformedBer("SNMPv3 authentication protocol missing".to_string())
        })?;
        let priv_alg = auth_cfg.priv_protocol.ok_or_else(|| {
            SnmpError::MalformedBer("SNMPv3 privacy protocol missing".to_string())
        })?;
        let priv_pass = auth_cfg
            .priv_key
            .as_deref()
            .filter(|s| !s.is_empty())
            .ok_or_else(|| SnmpError::MalformedBer("SNMPv3 privacy key missing".to_string()))?;
        if self.v3_engine_id.is_empty() {
            return Err(SnmpError::MalformedBer(
                "SNMPv3 engine ID discovery failed; cannot derive privacy key".to_string(),
            ));
        }
        Ok(Some((
            priv_alg,
            localize_snmp_v3_priv_key(priv_pass, &self.v3_engine_id, auth_alg, priv_alg),
        )))
    }

    fn encode_pdu(
        &self,
        pdu_tag: u8,
        request_id: i64,
        non_rep_or_err: i64,
        max_rep_or_idx: i64,
        varbinds: &[SnmpVarbind],
    ) -> Result<Vec<u8>, SnmpError> {
        match self.version {
            SnmpVersion::V1 | SnmpVersion::V2c => encode_snmp_v1_v2c_message(
                self.version,
                &self.community,
                pdu_tag,
                request_id,
                non_rep_or_err,
                max_rep_or_idx,
                varbinds,
            ),
            SnmpVersion::V3 => {
                let auth_cfg = self
                    .v3_auth
                    .as_ref()
                    .ok_or_else(|| SnmpError::MalformedBer("SNMPv3 auth missing".to_string()))?;
                let localized = self.localized_auth_key()?;
                let auth_ref = localized.as_ref().map(|(alg, key)| (*alg, key.as_slice()));
                let localized_priv = self.localized_priv_key()?;
                let mut salt: [u8; 8] = rand::thread_rng().gen();
                if matches!(localized_priv, Some((SnmpV3PrivProtocol::Des, _))) {
                    // RFC 3414 §8.1.1.1: DES salt starts with 32-bit authoritative engineBoots.
                    salt[0..4].copy_from_slice(&(self.v3_engine_boots as u32).to_be_bytes());
                }
                let priv_ref = localized_priv
                    .as_ref()
                    .map(|(alg, key)| (*alg, key.as_slice(), salt));
                encode_snmp_v3_priv_pdu_message(
                    request_id,
                    SnmpV3SecurityContext {
                        engine_id: &self.v3_engine_id,
                        engine_boots: self.v3_engine_boots,
                        engine_time: self.v3_engine_time,
                        user_name: &auth_cfg.username,
                        context_name: &auth_cfg.context_name,
                        auth: auth_ref,
                        privacy: priv_ref,
                    },
                    SnmpV3Pdu {
                        pdu_tag,
                        request_id,
                        error_status_or_non_rep: non_rep_or_err,
                        error_index_or_max_rep: max_rep_or_idx,
                        varbinds,
                    },
                )
            }
        }
    }

    /// Asks the device for its engine ID, which every SNMPv3 request names (RFC 3414 §4), for
    /// all security levels. A device that does not answer this one answers no other either.
    pub(super) async fn discover_v3_engine_if_needed(
        &mut self,
        timeout: Duration,
    ) -> Result<(), (String, bool)> {
        if self.version != SnmpVersion::V3 || !self.v3_engine_id.is_empty() {
            return Ok(());
        }
        let req_id = rand::thread_rng().gen_range(1..=i64::from(i32::MAX));
        let probe_pkt = encode_snmp_v3_pdu_message(
            req_id,
            SnmpV3SecurityContext {
                engine_id: &[],
                engine_boots: 0,
                engine_time: 0,
                user_name: "",
                context_name: "",
                auth: None,
                privacy: None,
            },
            SnmpV3Pdu {
                pdu_tag: PDU_GET_REQUEST,
                request_id: req_id,
                error_status_or_non_rep: 0,
                error_index_or_max_rep: 0,
                varbinds: &[],
            },
        )
        .map_err(|e| (e.to_string(), false))?;
        let patience = (timeout, self.retries);
        let report = exchange_snmp_request(self.target, &probe_pkt, req_id, patience).await?;
        if let Some(v3) = report.v3.filter(|v3| !v3.engine_id.is_empty()) {
            self.v3_engine_id = v3.engine_id;
            self.v3_engine_boots = v3.engine_boots;
            self.v3_engine_time = v3.engine_time;
        }
        Ok(())
    }

    async fn ask(
        &mut self,
        pdu_tag: u8,
        non_rep: i64,
        max_rep: i64,
        oids: &[String],
        timeout: Duration,
    ) -> Result<SnmpMessage, (String, bool)> {
        self.discover_v3_engine_if_needed(timeout).await?;
        let varbinds: Vec<SnmpVarbind> = oids
            .iter()
            .map(|oid| SnmpVarbind {
                oid: oid.clone(),
                value: SnmpValue::Null,
            })
            .collect();

        for attempt in 0..2 {
            let request_id = rand::thread_rng().gen_range(1..=i64::from(i32::MAX));
            let packet = self
                .encode_pdu(pdu_tag, request_id, non_rep, max_rep, &varbinds)
                .map_err(|e| (e.to_string(), false))?;
            let expected_v3_level = if self.version == SnmpVersion::V3 {
                self.v3_auth.as_ref().map(|a| a.security_level)
            } else {
                None
            };
            let localized_auth = self
                .localized_auth_key()
                .map_err(|e| (e.to_string(), false))?;
            let auth_ref = localized_auth
                .as_ref()
                .map(|(alg, key)| (*alg, key.as_slice()));
            let localized_priv = self
                .localized_priv_key()
                .map_err(|e| (e.to_string(), false))?;
            let priv_ref = localized_priv
                .as_ref()
                .map(|(alg, key)| (*alg, key.as_slice()));

            let reply = exchange_snmp_request_with_security(
                self.target,
                &packet,
                request_id,
                (timeout, self.retries),
                expected_v3_level,
                auth_ref,
                priv_ref,
            )
            .await?;

            if reply.pdu_tag == PDU_REPORT {
                if attempt == 0 {
                    let had_empty_engine = self.v3_engine_id.is_empty();
                    if let Some(ref v3) = reply.v3 {
                        if !v3.engine_id.is_empty() {
                            self.v3_engine_id = v3.engine_id.clone();
                        }
                        self.v3_engine_boots = v3.engine_boots;
                        self.v3_engine_time = v3.engine_time;
                    }
                    if is_not_in_time_windows_report(&reply)
                        || (had_empty_engine
                            && is_unknown_engine_id_report(&reply)
                            && !self.v3_engine_id.is_empty())
                    {
                        continue;
                    }
                }
                return Err((format_snmp_report_error(&reply), false));
            }

            if let Some(ref v3) = reply.v3 {
                if !v3.engine_id.is_empty() {
                    self.v3_engine_id = v3.engine_id.clone();
                    self.v3_engine_boots = v3.engine_boots;
                    self.v3_engine_time = v3.engine_time;
                }
            }
            return Ok(reply);
        }

        Err(("SNMPv3 exchange failed after retry".to_string(), false))
    }

    /// Asks for `oids` and waits up to `timeout` for the answer. `Err` carries the failure cause
    /// and whether it was a timeout.
    pub(super) async fn exchange(
        &mut self,
        pdu_tag: u8,
        non_rep: i64,
        max_rep: i64,
        oids: &[String],
        timeout: Duration,
    ) -> Result<SnmpMessage, (String, bool)> {
        let answer = self.ask(pdu_tag, non_rep, max_rep, oids, timeout);
        unreadable::attempt("The device", answer).await
    }

    /// Reads these objects, at most `at_once` of them with a request.
    ///
    /// Of a request that the device refuses because of one object, that one is left out and the
    /// rest asked for again, as `snmpget` does: SNMPv1 cannot say otherwise that a device does not
    /// have it (RFC 1157 4.1.2). It is answered as SNMPv2 answers it, as `noSuchInstance`. When the
    /// device does not say which object it is, or cannot answer so many at once, they are asked
    /// for in halves. It fails when the device refuses every object of the first request with
    /// another word than that it does not have it.
    pub(super) async fn get(
        &mut self,
        oids: &[String],
        at_once: usize,
        timeout: Duration,
    ) -> Result<Vec<SnmpVarbind>, (String, bool)> {
        let mut read = Vec::with_capacity(oids.len());
        let mut has_answered = false;
        for chunk in oids.chunks(at_once.max(1)) {
            let mut objection = None;
            let mut requests = vec![chunk.to_vec()];
            while let Some(mut asked) = requests.pop() {
                let mut reply = self.exchange(PDU_GET_REQUEST, 0, 0, &asked, timeout).await;
                // Among several requests one lost answer is likely, and does not fail them all.
                if asked.len() < oids.len() && matches!(reply, Err((_, true))) {
                    reply = self.exchange(PDU_GET_REQUEST, 0, 0, &asked, timeout).await;
                }
                let mut reply = reply?;
                if reply.error_status == 0 {
                    has_answered = true;
                    read.append(&mut reply.varbinds);
                    continue;
                }
                if reply.error_status == NO_SUCH_NAME {
                    has_answered = true;
                } else {
                    objection.get_or_insert_with(|| refusal(&reply));
                }
                let named = usize::try_from(reply.error_index)
                    .ok()
                    .and_then(|index| index.checked_sub(1))
                    .filter(|at| reply.error_status != TOO_BIG && *at < asked.len());
                let refused = if asked.len() == 1 { Some(0) } else { named };
                match refused {
                    Some(at) => read.push(SnmpVarbind {
                        oid: asked.remove(at),
                        value: SnmpValue::NoSuchInstance,
                    }),
                    None => requests.push(asked.split_off(asked.len() / 2)),
                }
                if !asked.is_empty() {
                    requests.push(asked);
                }
            }
            if let (false, Some(cause)) = (has_answered, objection) {
                return Err((cause, false));
            }
        }
        let place = |varbind: &SnmpVarbind| oids.iter().position(|oid| *oid == varbind.oid);
        read.sort_by_cached_key(|varbind| place(varbind).unwrap_or(usize::MAX));
        Ok(read)
    }

    /// The objects among these that the device has.
    pub(crate) async fn get_scalars(
        &mut self,
        oids: &[String],
        timeout: Duration,
    ) -> Result<Vec<SnmpVarbind>, (String, bool)> {
        let mut read = self.get(oids, oids.len(), timeout).await?;
        read.retain(|varbind| {
            !matches!(
                varbind.value,
                SnmpValue::NoSuchObject | SnmpValue::NoSuchInstance | SnmpValue::EndOfMibView
            )
        });
        Ok(read)
    }

    pub(crate) async fn walk_subtree(
        &mut self,
        root_oid: &str,
        max_varbinds: usize,
        timeout: Duration,
        max_repetitions: i64,
    ) -> Result<Vec<SnmpVarbind>, (String, bool)> {
        let (vbs, _) = self
            .walk_subtree_with_truncation(root_oid, max_varbinds, timeout, max_repetitions)
            .await?;
        Ok(vbs)
    }

    /// Walks these columns of a table. Without an answer to each of them there is none: a table
    /// that lacks a column says something else than the device.
    pub(super) async fn walk_columns(
        &mut self,
        columns: &[&str],
        max_varbinds: usize,
        timeout: Duration,
    ) -> Result<Vec<SnmpVarbind>, (String, bool)> {
        let mut walked = Vec::new();
        for column in columns {
            let walk = self.walk_subtree(column, max_varbinds, timeout, 25);
            walked.append(&mut walk.await?);
        }
        Ok(walked)
    }

    pub(super) async fn walk_subtree_with_truncation(
        &mut self,
        root_oid: &str,
        max_varbinds: usize,
        timeout: Duration,
        max_repetitions: i64,
    ) -> Result<(Vec<SnmpVarbind>, bool), (String, bool)> {
        let root_clean = root_oid.trim().trim_start_matches('.');
        let mut cursor = root_clean.to_string();
        let mut collected = Vec::new();
        let mut truncated = false;
        let mut iterations = 0usize;
        let max_iterations = max_varbinds.saturating_add(16);

        while iterations < max_iterations {
            iterations += 1;
            let (pdu_tag, max_rep) = if self.version == SnmpVersion::V1 {
                (PDU_GET_NEXT_REQUEST, 0)
            } else {
                (PDU_GET_BULK_REQUEST, max_repetitions.max(1))
            };
            let reply = self
                .exchange(pdu_tag, 0, max_rep, std::slice::from_ref(&cursor), timeout)
                .await?;
            if reply.pdu_tag == PDU_REPORT {
                return Err((format_snmp_report_error(&reply), false));
            }
            if reply.error_status != 0 {
                // noSuchName (2) in SNMPv1 signals end of MIB.
                if self.version == SnmpVersion::V1 && reply.error_status == NO_SUCH_NAME {
                    break;
                }
                return Err((refusal(&reply), false));
            }
            if reply.varbinds.is_empty() {
                break;
            }
            let mut advanced = false;
            let mut finished = false;
            for vb in reply.varbinds {
                if matches!(vb.value, SnmpValue::EndOfMibView) {
                    finished = true;
                    break;
                }
                if !oid_is_under(&vb.oid, root_clean) {
                    finished = true;
                    break;
                }
                if compare_oid_str(&vb.oid, &cursor) != Ordering::Greater {
                    return Err((
                        format!(
                            "SNMP agent returned non-increasing OID {} after {}",
                            vb.oid, cursor
                        ),
                        false,
                    ));
                }
                if collected.len() >= max_varbinds {
                    truncated = true;
                    finished = true;
                    break;
                }
                cursor = vb.oid.clone();
                collected.push(vb);
                advanced = true;
            }
            if finished || !advanced {
                break;
            }
        }
        Ok((collected, truncated))
    }
}

/// The device's answer that it does not give what it was asked for.
pub(super) fn refusal(reply: &SnmpMessage) -> String {
    format!(
        "SNMP agent returned error-status {} at index {}",
        reply.error_status, reply.error_index
    )
}

/// Whether a device answered that it does not give what it was asked for. It is there and heard
/// the question, unlike one whose answer was lost.
pub(super) fn is_refusal(cause: &str) -> bool {
    cause.starts_with("SNMP agent returned error")
}

pub(super) fn is_non_retryable_snmp_error(cause: &str) -> bool {
    USM_OBJECTIONS.iter().any(|(_, words, _)| *words == cause)
        || cause.contains("SNMPv3 Report PDU")
        || cause.contains("HMAC verification failed")
        || cause.contains("decryption failed")
        || cause.contains("replied without authentication")
        || cause.contains("replied without privacy")
}

/// Reads the six objects of the system group, as far as the device has them.
pub(super) async fn read_system_group_best_effort(
    session: &mut SnmpSession,
    timeout: Duration,
) -> Vec<SnmpVarbind> {
    let group = SYSTEM_GROUP_OIDS.map(str::to_string);
    session
        .get_scalars(&group, timeout)
        .await
        .unwrap_or_default()
}

/// Executes a full SNMP monitor/device poll (GET OIDs + best-effort system info + optional
/// IF-MIB per-column walk + LLDP/CDP neighbors + opt-in ARP/FDB endpoints + opt-in transceivers
/// + optional generic table walks) matching `SnmpMonitor.ts`.
pub async fn poll_snmp_monitor(config: &SnmpPollConfig) -> SnmpMonitorResponse {
    let overall_start = Instant::now();
    let target = match resolve_snmp_target(&config.hostname, config.port, config.timeout).await {
        Ok(addr) => addr,
        Err((cause, is_timeout)) => return snmp_err_resp(overall_start, cause, is_timeout),
    };
    let mut session = match SnmpSession::from_config(target, config) {
        Ok(sess) => sess,
        Err(cause) => return snmp_err_resp(overall_start, cause, false),
    };

    let (query_oids, name_by_oid) = collect_query_oids(config);
    let (get_varbinds, attempts, last_error) =
        poll_initial_oids_with_retries(&mut session, config, &query_oids).await;

    let Some(varbinds) = get_varbinds else {
        let (cause, is_timeout) =
            last_error.unwrap_or_else(|| ("SNMP poll failed".to_string(), false));
        let total = u32::try_from(attempts.len()).unwrap_or(u32::MAX);
        return SnmpMonitorResponse {
            is_online: false,
            response_time_in_ms: overall_start.elapsed().as_secs_f64() * 1000.0,
            failure_cause: cause,
            oid_responses: Vec::new(),
            is_timeout: Some(is_timeout),
            probe_attempts: Some(attempts),
            total_attempts: Some(total),
            ..SnmpMonitorResponse::default()
        };
    };

    // The device has answered. Whatever of the rest cannot be read is missing from the result.
    let system = read_system_info_and_engine_id(&mut session, config, &varbinds);
    let (sys, has_sys) = unreadable::part(system).await.unwrap_or_default();
    let oid_responses = build_oid_responses(config, &varbinds, &name_by_oid);
    let device = config.inventory_cache_key.as_deref();
    let mut inventory = GLOBAL_SNMP_INVENTORY_CACHE.plan(device, &sys, Instant::now());
    let hardware = read_hardware(&mut session, config, &sys, &mut inventory);
    let entity_info = unreadable::part(hardware).await.flatten();
    let sys_object_id = sys.sys_object_id.as_deref();

    let (mut interfaces, interface_walk_failure) = if config.monitor_interfaces {
        let walk = walk_if_mib_interfaces(&mut session, config.timeout, config.retries);
        unreadable::attempt("The device", async { Ok(walk.await) })
            .await
            .unwrap_or_else(|cause| (None, Some(cause)))
    } else {
        (None, None)
    };
    if let Some(ports) = &mut interfaces {
        let fibre_channel = add_fibre_channel(&mut session, config, sys_object_id, ports);
        unreadable::part(fibre_channel).await;
    }

    // The server tells an uplink from any other port by the neighbours of the same poll.
    let reads =
        |part| config.monitor_interfaces && (config.collect_endpoints || inventory.is_due(part));
    let reads_lldp = reads(InventoryPart::LldpNeighbors);
    let reads_cdp = reads(InventoryPart::CdpNeighbors);
    let mut lldp_neighbors = None;
    if reads_lldp {
        let lldp = walk_lldp_neighbors(&mut session, config.timeout);
        lldp_neighbors = whole("LLDP", unreadable::attempt("The device", lldp).await);
    }
    let mut cdp_neighbors = None;
    if reads_cdp {
        let cdp = walk_cdp_neighbors(&mut session, config.timeout);
        cdp_neighbors = whole("CDP", unreadable::attempt("The device", cdp).await);
    }
    if lldp_neighbors.is_some() {
        inventory.has_read(InventoryPart::LldpNeighbors);
    }
    if cdp_neighbors.is_some() {
        inventory.has_read(InventoryPart::CdpNeighbors);
    }

    let (arp_entries, fdb_entries) = if config.collect_endpoints {
        let arp = walk_arp_entries(&mut session, config.timeout);
        let arp = unreadable::attempt("The device", arp).await;
        let fdb = walk_fdb_entries(&mut session, config.timeout);
        let fdb = unreadable::attempt("The device", fdb).await;
        (whole("ARP", arp), whole("FDB", fdb))
    } else {
        (None, None)
    };

    // Optics are told by their ports: without these nothing is known of them either.
    let optics = match &interfaces {
        Some(ports) if config.collect_transceivers => {
            let read = read_optics(&mut session, config, sys_object_id, ports, Instant::now());
            let read = async { read.await.map_err(|cause| cause.to_string()) };
            Some(unreadable::attempt("The device", read).await)
        }
        _ => None,
    };
    let (transceivers, transceiver_source, transceiver_walk_failure) = match optics {
        Some(Ok((optics, source))) => (Some(optics), source, None),
        Some(Err(cause)) => (None, None, Some(cause)),
        None => (None, None, None),
    };

    let tables = walk_configured_tables(&mut session, config);
    let table_results = unreadable::part(tables).await.flatten();
    GLOBAL_SNMP_INVENTORY_CACHE.record(device, &sys, inventory);

    let total = u32::try_from(attempts.len()).unwrap_or(u32::MAX);
    SnmpMonitorResponse {
        is_online: true,
        response_time_in_ms: overall_start.elapsed().as_secs_f64() * 1000.0,
        failure_cause: String::new(),
        oid_responses,
        is_timeout: Some(false),
        probe_attempts: Some(attempts),
        total_attempts: Some(total),
        interfaces,
        interface_walk_failure,
        system_info: has_sys.then_some(sys),
        table_results,
        transceivers,
        transceiver_source,
        transceiver_walk_failure,
        entity_info,
        lldp_neighbors,
        cdp_neighbors,
        arp_entries,
        fdb_entries,
    }
}

/// A table that was read whole. Of one that is not sent the server keeps what it has.
fn whole<T>(table: &str, read: Result<T, (String, bool)>) -> Option<T> {
    match read {
        Ok(read) => Some(read),
        Err((cause, _)) => {
            tracing::debug!(table, cause, "a table of a device was not read");
            None
        }
    }
}

fn collect_query_oids(config: &SnmpPollConfig) -> (Vec<String>, BTreeMap<String, String>) {
    let mut query_oids: Vec<String> = Vec::new();
    let mut name_by_oid: BTreeMap<String, String> = BTreeMap::new();
    for entry in &config.oids {
        let clean = entry.oid.trim().trim_start_matches('.').to_string();
        if !clean.is_empty() && !query_oids.contains(&clean) {
            query_oids.push(clean.clone());
        }
        if let Some(ref name) = entry.name {
            name_by_oid.insert(clean, name.clone());
        }
    }
    (query_oids, name_by_oid)
}

async fn poll_initial_oids_with_retries(
    session: &mut SnmpSession,
    config: &SnmpPollConfig,
    query_oids: &[String],
) -> (
    Option<Vec<SnmpVarbind>>,
    Vec<ProbeAttempt>,
    Option<(String, bool)>,
) {
    let chunk_size = config.get_chunk_size.max(1);
    let max_attempts = config.retries.saturating_add(1).max(1);
    let mut attempts: Vec<ProbeAttempt> = Vec::new();
    let mut last_error: Option<(String, bool)> = None;
    let mut get_varbinds: Option<Vec<SnmpVarbind>> = None;

    for attempt_idx in 1..=max_attempts {
        let attempt_start = Instant::now();
        let attempted_at = Utc::now();
        let mut combined_varbinds: Vec<SnmpVarbind> = Vec::with_capacity(query_oids.len());
        let chunk_err = if !query_oids.is_empty() {
            poll_configured_oid_chunks(
                session,
                query_oids,
                chunk_size,
                config.timeout,
                &mut combined_varbinds,
            )
            .await
        } else {
            poll_liveness_probe_oids(session, config.timeout, &mut combined_varbinds).await
        };

        match chunk_err {
            None => {
                attempts.push(ProbeAttempt {
                    attempt_number: attempt_idx,
                    attempted_at,
                    response_received_at: Utc::now(),
                    response_time_in_ms: Some(attempt_start.elapsed().as_secs_f64() * 1000.0),
                    is_online: true,
                    failure_cause: None,
                    response_code: None,
                });
                get_varbinds = Some(combined_varbinds);
                break;
            }
            Some((cause, is_timeout, is_protocol_error)) => {
                attempts.push(ProbeAttempt {
                    attempt_number: attempt_idx,
                    attempted_at,
                    response_received_at: Utc::now(),
                    response_time_in_ms: Some(attempt_start.elapsed().as_secs_f64() * 1000.0),
                    is_online: false,
                    failure_cause: Some(cause.clone()),
                    response_code: None,
                });
                last_error = Some((cause, is_timeout));
                if is_protocol_error {
                    // Agent protocol/auth errors won't improve on immediate retry.
                    break;
                }
            }
        }
    }
    (get_varbinds, attempts, last_error)
}

async fn poll_configured_oid_chunks(
    session: &mut SnmpSession,
    query_oids: &[String],
    chunk_size: usize,
    timeout: Duration,
    combined_varbinds: &mut Vec<SnmpVarbind>,
) -> Option<(String, bool, bool)> {
    // Poll ONLY the user's configured OIDs — never combine system OIDs here!
    match session.get(query_oids, chunk_size, timeout).await {
        Ok(mut read) => {
            combined_varbinds.append(&mut read);
            None
        }
        Err((cause, is_timeout)) => {
            let is_final = is_refusal(&cause) || is_non_retryable_snmp_error(&cause);
            Some((cause, is_timeout, !is_timeout && is_final))
        }
    }
}

async fn poll_liveness_probe_oids(
    session: &mut SnmpSession,
    timeout: Duration,
    combined_varbinds: &mut Vec<SnmpVarbind>,
) -> Option<(String, bool, bool)> {
    // Empty config.oids: probe liveness with sysUpTime.0, falling back to sysDescr.0
    // and the remaining system group scalars on noSuchName (SNMPv1 devices).
    let mut chunk_err = None;
    for probe_oid in LIVENESS_PROBE_OIDS {
        let probe_owned = probe_oid.to_string();
        match session
            .exchange(
                PDU_GET_REQUEST,
                0,
                0,
                std::slice::from_ref(&probe_owned),
                timeout,
            )
            .await
        {
            Ok(msg) if msg.pdu_tag == PDU_REPORT => {
                return Some((format_snmp_report_error(&msg), false, true));
            }
            Ok(msg) if msg.error_status == 0 => {
                combined_varbinds.extend(msg.varbinds);
                return None;
            }
            Ok(msg) if msg.error_status == NO_SUCH_NAME => {
                // noSuchName on this scalar — try the next fallback scalar.
                chunk_err = Some((refusal(&msg), false, true));
            }
            Ok(msg) => {
                return Some((refusal(&msg), false, true));
            }
            Err((cause, is_timeout)) => {
                let non_retry = !is_timeout && is_non_retryable_snmp_error(&cause);
                return Some((cause, is_timeout, non_retry));
            }
        }
    }
    chunk_err
}

async fn read_system_info_and_engine_id(
    session: &mut SnmpSession,
    config: &SnmpPollConfig,
    varbinds: &[SnmpVarbind],
) -> (SnmpSystemInfo, bool) {
    // Best-effort system group read (separate GET so missing scalars never mark device offline),
    // plus separate best-effort snmpEngineID read for v2c/v3 ONLY (never in an SNMPv1 GET).
    let mut sys_varbinds = varbinds.to_vec();
    if config.read_system_info {
        let mut group_vbs = read_system_group_best_effort(session, config.timeout).await;
        sys_varbinds.append(&mut group_vbs);
    }
    let mut sys = parse_system_info(&sys_varbinds);
    if config.read_system_info && session.version != SnmpVersion::V1 {
        if session.version == SnmpVersion::V3 && !session.v3_engine_id.is_empty() {
            sys.snmp_engine_id = Some(hex::encode_upper(&session.v3_engine_id));
        } else if sys.snmp_engine_id.is_none() {
            let eid_oid = SNMP_ENGINE_ID_OID.to_string();
            if let Ok(msg) = session
                .exchange(
                    PDU_GET_REQUEST,
                    0,
                    0,
                    std::slice::from_ref(&eid_oid),
                    config.timeout,
                )
                .await
            {
                if msg.pdu_tag != PDU_REPORT && msg.error_status == 0 {
                    let parsed_eid = parse_system_info(&msg.varbinds);
                    if parsed_eid.snmp_engine_id.is_some() {
                        sys.snmp_engine_id = parsed_eid.snmp_engine_id;
                    }
                }
            }
        }
    }
    if sys.snmp_engine_id.is_none() {
        sys.snmp_engine_id = ENGINE_IDS.of(session.target, config, Instant::now());
    }
    let has_sys = sys.sys_descr.is_some()
        || sys.sys_name.is_some()
        || sys.sys_object_id.is_some()
        || sys.sys_contact.is_some()
        || sys.sys_location.is_some()
        || sys.sys_up_time_seconds.is_some()
        || sys.snmp_engine_id.is_some();
    (sys, has_sys)
}

pub(super) fn build_oid_responses(
    config: &SnmpPollConfig,
    varbinds: &[SnmpVarbind],
    name_by_oid: &BTreeMap<String, String>,
) -> Vec<SnmpOidResponse> {
    if config.oids.is_empty() {
        return Vec::new();
    }
    let requested_set: Vec<String> = config
        .oids
        .iter()
        .map(|o| o.oid.trim().trim_start_matches('.').to_string())
        .collect();
    varbinds
        .iter()
        .filter(|vb| requested_set.contains(&vb.oid))
        .map(|vb| SnmpOidResponse {
            oid: vb.oid.clone(),
            name: name_by_oid.get(&vb.oid).cloned(),
            value: vb.polled_value(),
            data_type: vb.value.data_type(),
        })
        .collect()
}

/// The maker, model, serial number and firmware of a network device: read, when they are due, or
/// what is kept of them.
async fn read_hardware(
    session: &mut SnmpSession,
    config: &SnmpPollConfig,
    sys: &SnmpSystemInfo,
    inventory: &mut InventoryOfPoll,
) -> Option<Value> {
    config.inventory_cache_key.as_ref()?;
    if !inventory.is_due(InventoryPart::Hardware) {
        return inventory.hardware.clone();
    }
    // What is read is kept for the hour only when the device answered every request.
    let mut has_answered = true;
    let mut ent_vbs = Vec::new();
    for col in ENT_PHYSICAL_WALK_COLUMNS {
        match session.walk_subtree(col, 2048, config.timeout, 25).await {
            Ok(mut vbs) => ent_vbs.append(&mut vbs),
            Err((_, true)) => {
                has_answered = false;
                break;
            }
            Err(_) => {}
        }
    }
    let mut info = parse_chassis_entity_info(&ent_vbs);
    let sys_object_id = sys.sys_object_id.as_deref();
    if let Err((cause, is_timeout)) =
        add_what_its_maker_keeps(session, sys_object_id, &mut info, config.timeout).await
    {
        has_answered &= !is_timeout;
        tracing::debug!(host = %config.hostname, cause, "a device's own objects of its hardware were not read");
    }
    let hardware = (!info.is_empty()).then_some(Value::Object(info));
    if has_answered {
        inventory.has_read(InventoryPart::Hardware);
        inventory.hardware.clone_from(&hardware);
    }
    hardware
}

/// Adds what a SAN switch says of its Fibre Channel ports. When it cannot be read the ports go
/// without: their errors per second are worked out over a longer time at the next poll.
async fn add_fibre_channel(
    session: &mut SnmpSession,
    config: &SnmpPollConfig,
    sys_object_id: Option<&str>,
    ports: &mut [SnmpInterface],
) {
    match read_fibre_channel_ports(session, config, sys_object_id, ports).await {
        Ok(mut read) => {
            for port in ports {
                port.fibre_channel = read.remove(&port.interface_index);
            }
        }
        Err(cause) => {
            tracing::debug!(host = %config.hostname, %cause, "the Fibre Channel ports of a device were not read");
        }
    }
}

/// How long the tables of one poll may take, all of them together.
const TABLE_WALK_BUDGET: Duration = Duration::from_secs(30);

async fn walk_configured_tables(
    session: &mut SnmpSession,
    config: &SnmpPollConfig,
) -> Option<Vec<SnmpTableResult>> {
    if config.tables.is_empty() {
        return None;
    }
    let deadline = tokio::time::Instant::now() + TABLE_WALK_BUDGET;
    let mut results = Vec::with_capacity(config.tables.len());
    for table in &config.tables {
        let result = match walk_table(session, config, table, deadline).await {
            Ok(result) => result,
            // Without a row: what was read before the walk failed is not the table.
            Err(cause) => SnmpTableResult {
                key: table.key.clone(),
                rows: Vec::new(),
                is_truncated: None,
                failure_cause: Some(cause),
            },
        };
        results.push(result);
    }
    Some(results)
}

async fn walk_table(
    session: &mut SnmpSession,
    config: &SnmpPollConfig,
    table: &SnmpPollTable,
    deadline: tokio::time::Instant,
) -> Result<SnmpTableResult, String> {
    let mut varbinds = Vec::new();
    for column in &table.column_oids {
        let limit = table.max_rows.saturating_add(1);
        let walk = session.walk_subtree(column, limit, config.timeout, 25);
        let mut walked = tokio::time::timeout_at(deadline, walk)
            .await
            .map_err(|_| "SNMP table walk exceeded its time budget before this table was read")?
            .map_err(|(cause, _)| cause)?;
        varbinds.append(&mut walked);
    }
    let mut result = assemble_snmp_table(&table.key, &table.column_oids, &varbinds, table.max_rows);
    let names = read_names_by_index(session, config, &table.label_oids, &mut result.rows);
    if tokio::time::timeout_at(deadline, names).await.is_err() {
        tracing::debug!(table = %table.key, "no time was left to read the names of a table's rows");
    }
    Ok(result)
}

/// Reads the names of the rows that were found. A row whose name cannot be read is sent without.
async fn read_names_by_index(
    session: &mut SnmpSession,
    config: &SnmpPollConfig,
    label_oids: &[String],
    rows: &mut [SnmpTableResultRow],
) {
    let names: Vec<(usize, &String, String)> = rows
        .iter()
        .enumerate()
        .flat_map(|(at, row)| {
            let name_of_row = move |oid| (at, oid, format!("{oid}.{}", row.index));
            label_oids.iter().map(name_of_row)
        })
        .collect();
    for chunk in names.chunks(config.get_chunk_size.max(1)) {
        let asked: Vec<String> = chunk.iter().map(|(_, _, oid)| oid.clone()).collect();
        let Ok(read) = session.get_scalars(&asked, config.timeout).await else {
            return;
        };
        for (at, label_oid, oid) in chunk {
            if let Some(name) = read.iter().find(|varbind| varbind.oid == *oid) {
                let name = name.polled_value();
                rows[*at].values.insert((*label_oid).clone(), name);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn resolve_snmp_target_handles_empty_ip_and_unresolvable_hosts() {
        assert_eq!(default_table_max_rows(), 200);
        assert!(resolve_snmp_target("   ", 161, Duration::from_secs(1))
            .await
            .is_err());
        assert_eq!(
            resolve_snmp_target("[::1]", 161, Duration::from_secs(1)).await,
            Ok(SocketAddr::new(IpAddr::from([0, 0, 0, 0, 0, 0, 0, 1]), 161))
        );
        let unresolved = resolve_snmp_target(
            "nonexistent.invalid.oneuptime.test",
            161,
            Duration::from_secs(2),
        )
        .await;
        assert!(unresolved
            .err()
            .is_some_and(|(msg, _)| msg.contains("nonexistent.invalid.oneuptime.test")));
    }
}
