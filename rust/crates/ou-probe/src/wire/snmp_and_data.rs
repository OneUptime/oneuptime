//! SQL, Database, SNMP, Custom Code, and Synthetic monitor wire types.

use super::*;

/// SQL query monitor compact projection (`SqlMonitorResponse.ts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SqlMonitorResponse {
    /// Whether query succeeded.
    pub is_online: bool,
    /// Execution latency in ms.
    pub response_time_in_ms: f64,
    /// Error summary.
    pub failure_cause: String,
    /// Number of returned rows (capped at `maxRows`), or `null` on error.
    pub row_count: Option<usize>,
    /// First cell of the first row, or `null`.
    pub scalar_value: Option<Value>,
    /// First row as JSON object, or `null`.
    pub first_row: Option<serde_json::Map<String, Value>>,
    /// True if result was truncated at `maxRows`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_rows_capped: Option<bool>,
    /// Sanitized DB error message (never contains DSN/passwords).
    pub query_error: Option<String>,
    /// Whether execution timed out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_timeout: Option<bool>,
    /// Per-attempt history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_attempts: Option<Vec<ProbeAttempt>>,
    /// Total attempts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_attempts: Option<u32>,
}

/// Reason a database health metric group could not be collected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DatabaseMetricGroupUnavailableReason {
    /// Monitoring login lacks the required grant.
    MissingPermission,
    /// Engine/version does not support this metric group.
    NotSupportedByEngine,
    /// Group query timed out.
    Timeout,
    /// Other sanitized error.
    Error,
}

/// Per-group partial collection failure detail (`DatabaseMetricGroupStatus`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseMetricGroupStatus {
    /// Metric group name (e.g. `"connections"`, `"replication"`, `"locks"`).
    pub group: String,
    /// Closed-set unavailability reason.
    pub reason: DatabaseMetricGroupUnavailableReason,
    /// Sanitized operator-facing explanation.
    pub message: String,
    /// Copy-pasteable remediation SQL/GRANT when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

/// Database health monitor response (`DatabaseMonitorResponse.ts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DatabaseMonitorResponse {
    /// True iff baseline connection & probe query succeeded.
    pub is_online: bool,
    /// Baseline connection + probe time in ms.
    pub response_time_in_ms: f64,
    /// Error summary.
    pub failure_cause: String,
    /// Collected numeric catalog metrics keyed by `MonitorMetricType` string.
    pub metrics: BTreeMap<String, f64>,
    /// Metric groups that produced values.
    pub collected_groups: Vec<String>,
    /// Metric groups skipped/failed without failing overall `isOnline`.
    pub unavailable_groups: Vec<DatabaseMetricGroupStatus>,
    /// Engine version reported by the database server.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_version: Option<String>,
    /// Platform variant (e.g. `"Azure SQL Database"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_platform: Option<String>,
    /// Sanitized connection error when offline.
    pub connection_error: Option<String>,
    /// Whether baseline connect timed out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_timeout: Option<bool>,
    /// Per-attempt history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_attempts: Option<Vec<ProbeAttempt>>,
    /// Total attempts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_attempts: Option<u32>,
}

/// SNMP varbind data types (`SnmpDataType.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SnmpDataType {
    /// ASN.1 INTEGER (0x02).
    Integer,
    /// ASN.1 OCTET STRING (0x04).
    OctetString,
    /// ASN.1 OBJECT IDENTIFIER (0x06).
    ObjectIdentifier,
    /// SNMP IpAddress (0x40).
    IpAddress,
    /// Legacy Counter alias.
    Counter,
    /// SNMP Counter32 (0x41).
    Counter32,
    /// Legacy Gauge alias.
    Gauge,
    /// SNMP Gauge32 (0x42).
    Gauge32,
    /// SNMP TimeTicks (0x43).
    TimeTicks,
    /// SNMP Opaque (0x44).
    Opaque,
    /// SNMP Counter64 (0x46).
    Counter64,
    /// SNMPv2 NoSuchObject (0x80).
    NoSuchObject,
    /// SNMPv2 NoSuchInstance (0x81).
    NoSuchInstance,
    /// SNMPv2 EndOfMibView (0x82).
    EndOfMibView,
    /// ASN.1 NULL (0x05).
    Null,
    /// ASN.1 BOOLEAN (0x01).
    Boolean,
    /// Unrecognized tag.
    Unknown,
}

/// Single OID varbind result (`SnmpOidResponse`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpOidResponse {
    /// Numeric dotted OID.
    pub oid: String,
    /// Optional friendly OID name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Scalar value (`string | number | null`).
    pub value: Value,
    /// Exact `SnmpDataType`.
    #[serde(rename = "type")]
    pub data_type: SnmpDataType,
}

/// SNMPv2 system group metadata (`SnmpSystemInfo.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpSystemInfo {
    /// `sysDescr.0` (`1.3.6.1.2.1.1.1.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_descr: Option<String>,
    /// `sysName.0` (`1.3.6.1.2.1.1.5.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_name: Option<String>,
    /// `sysObjectID.0` (`1.3.6.1.2.1.1.2.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_object_id: Option<String>,
    /// `sysLocation.0` (`1.3.6.1.2.1.1.6.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_location: Option<String>,
    /// `sysContact.0` (`1.3.6.1.2.1.1.4.0`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_contact: Option<String>,
    /// `sysUpTime.0` converted from hundredths of a second to seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_up_time_seconds: Option<u64>,
    /// Agent SNMP engine ID in uppercase hex.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snmp_engine_id: Option<String>,
}

/// Fibre Channel port metrics and state (`SnmpFibreChannelPort` in `SnmpFibreChannel.ts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpFibreChannelPort {
    /// Fabric port type (`"E"`, `"F"`, `"FL"`, `"TE"`, `"NP"`, `"Auto"`, `"Other"`, etc.).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub port_type: Option<String>,
    /// Switch-reported reason when port is down (`"No light"`, `"Link failure"`, etc.).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub down_reason: Option<String>,
    /// Cumulative Fibre Channel counters (`crcErrors`, `invalidTransmissionWords`, `linkFailures`,
    /// `lossOfSync`, `lossOfSignal`, `discards`, `timeoutDiscards`, `creditLoss`, `bbCreditZero`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub counters: Option<BTreeMap<String, u64>>,
    /// Server-computed per-second growth rates (absent on probe reports).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rates_per_second: Option<BTreeMap<String, f64>>,
}

/// Device-reported optical transceiver warning/alarm thresholds (`TransceiverThresholds`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTransceiverThresholds {
    /// Low alarm threshold in display units.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub low_alarm: Option<f64>,
    /// Low warning threshold in display units.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub low_warning: Option<f64>,
    /// High warning threshold in display units.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub high_warning: Option<f64>,
    /// High alarm threshold in display units.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub high_alarm: Option<f64>,
}

/// Single optical transceiver DOM reading (`TransceiverReading`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTransceiverReading {
    /// Reading value in canonical display units (°C, V, mA, dBm).
    pub value: f64,
    /// Optional lane number for multi-lane optics (QSFP/QSFP28).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lane: Option<u32>,
}

/// One measurement category (e.g. `rxPower`, `temperature`) with readings and optional thresholds.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTransceiverMeasurement {
    /// Observed readings for this measurement kind.
    pub readings: Vec<SnmpTransceiverReading>,
    /// Optional device-reported thresholds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thresholds: Option<SnmpTransceiverThresholds>,
}

/// Optical transceiver DOM snapshot for one switch port (`SnmpTransceiverResult`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTransceiverResult {
    /// IF-MIB `ifIndex` of the port holding this transceiver.
    pub interface_index: u32,
    /// Module vendor name (e.g. `"Cisco"`, `"Arista"`, `"Finisar"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vendor: Option<String>,
    /// Module part number / model name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub part_number: Option<String>,
    /// Module serial number.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
    /// Module hardware revision.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<String>,
    /// Module type description (e.g. `"SFP+ 10GBASE-LR"`).
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub transceiver_type: Option<String>,
    /// Optical wavelength in nanometers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub wavelength_nm: Option<f64>,
    /// Measurements keyed by canonical kind (`temperature`, `voltage`, `biasCurrent`, `txPower`, `rxPower`).
    pub measurements: BTreeMap<String, SnmpTransceiverMeasurement>,
    /// Active fault flags (`"rxLossOfSignal"`, `"txFault"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub faults: Option<Vec<String>>,
    /// Source MIB name (`"ENTITY-SENSOR-MIB"`, `"CISCO-ENTITY-SENSOR-MIB"`, `"JUNIPER-DOM-MIB"`, etc.).
    pub source: String,
}

/// IF-MIB interface entry (`SnmpInterface.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpInterface {
    /// Interface index (`ifIndex`).
    pub interface_index: u32,
    /// Interface name (`ifName` or `ifDescr`).
    pub name: String,
    /// `ifDescr`. The probe tells the port of an optic by it, and the server is not sent it.
    #[serde(skip)]
    pub description: Option<String>,
    /// Interface alias (`ifAlias`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub alias: Option<String>,
    /// `ifOperStatus == 1`.
    pub is_operationally_up: bool,
    /// `ifAdminStatus == 1`.
    pub is_administratively_up: bool,
    /// Colon-separated lowercase MAC address.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mac_address: Option<String>,
    /// IANA `ifType`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface_type: Option<u32>,
    /// Interface speed in bits per second.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub speed_in_bits_per_second: Option<u64>,
    /// Cumulative inbound octets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_octets: Option<u64>,
    /// Bit width of `inOctets` (`32` from `ifInOctets`, `64` from `ifHCInOctets`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_octets_counter_bits: Option<u8>,
    /// Cumulative outbound octets.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out_octets: Option<u64>,
    /// Bit width of `outOctets` (`32` from `ifOutOctets`, `64` from `ifHCOutOctets`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out_octets_counter_bits: Option<u8>,
    /// Cumulative inbound errors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_errors: Option<u64>,
    /// Cumulative outbound errors.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out_errors: Option<u64>,
    /// Cumulative inbound discards.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub in_discards: Option<u64>,
    /// Cumulative outbound discards.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub out_discards: Option<u64>,
    /// Optional Fibre Channel port state and counters (`SnmpFibreChannelPort`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fibre_channel: Option<SnmpFibreChannelPort>,
}

/// Single walked SNMP table row (`SnmpTableResultRow`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTableResultRow {
    /// Dotted row index suffix after column OID.
    pub index: String,
    /// Column OID -> scalar value.
    pub values: BTreeMap<String, Value>,
}

/// Raw walked SNMP table (`SnmpTableResult`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTableResult {
    /// Table definition key.
    pub key: String,
    /// Walked rows.
    pub rows: Vec<SnmpTableResultRow>,
    /// True if stopped at `maxRows`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_truncated: Option<bool>,
    /// Failure cause when this table failed to walk.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub failure_cause: Option<String>,
}

/// LLDP neighbor discovered from `LLDP-MIB::lldpRemTable` (`LldpNeighbor.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LldpNeighbor {
    /// Local port number / ifIndex (`lldpRemLocalPortNum`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_interface_index: Option<u32>,
    /// Remote chassis identifier (`lldpRemChassisId`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_chassis_id: Option<String>,
    /// Remote port identifier (`lldpRemPortId`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_port_id: Option<String>,
    /// Remote system name (`lldpRemSysName`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_sys_name: Option<String>,
    /// Remote IPv4 management address from `lldpRemManAddrTable`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_ip_address: Option<String>,
}

/// CDP neighbor discovered from `CISCO-CDP-MIB::cdpCacheTable` (`CdpNeighbor.ts`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CdpNeighbor {
    /// Local interface index (`cdpCacheIfIndex`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub local_interface_index: Option<u32>,
    /// Remote device ID (`cdpCacheDeviceId`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_device_id: Option<String>,
    /// Remote port ID (`cdpCacheDevicePort`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_port_id: Option<String>,
    /// Remote platform description (`cdpCachePlatform`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_platform: Option<String>,
    /// Remote IPv4 management address (`cdpCacheAddress` when `cdpCacheAddressType == 1`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub remote_ip_address: Option<String>,
}

/// ARP / IP-to-media entry from `IP-MIB::ipNetToMediaTable` (`ArpEntry.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArpEntry {
    /// IPv4 address (`ipNetToMediaNetAddress`).
    pub ip_address: String,
    /// Colon-separated lowercase 6-octet MAC address (`ipNetToMediaPhysAddress`).
    pub mac_address: String,
    /// IF-MIB interface index (`ipNetToMediaIfIndex`).
    pub interface_index: u32,
    /// Decoded `ipNetToMediaType` (`"dynamic"`, `"static"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_type: Option<String>,
}

/// Bridge forwarding-database entry from `Q-BRIDGE-MIB` / `BRIDGE-MIB` (`FdbEntry.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FdbEntry {
    /// Colon-separated lowercase 6-octet MAC address.
    pub mac_address: String,
    /// Bridge port number (`dot1qTpFdbPort` / `dot1dTpFdbPort`).
    pub bridge_port: u32,
    /// IF-MIB `ifIndex` resolved via `dot1dBasePortIfIndex`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface_index: Option<u32>,
    /// VLAN / FDB ID from `Q-BRIDGE-MIB`, `None` for `BRIDGE-MIB`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vlan_id: Option<u32>,
    /// Decoded status (`"learned"`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
}

/// SNMP poll response (`SnmpMonitorResponse.ts`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpMonitorResponse {
    /// Whether the SNMP poll succeeded.
    pub is_online: bool,
    /// Poll latency in ms.
    pub response_time_in_ms: f64,
    /// Error summary.
    pub failure_cause: String,
    /// Returned OID varbinds.
    pub oid_responses: Vec<SnmpOidResponse>,
    /// Whether the poll timed out.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_timeout: Option<bool>,
    /// Per-attempt history.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub probe_attempts: Option<Vec<ProbeAttempt>>,
    /// Total attempts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_attempts: Option<u32>,
    /// Walked interfaces if interface monitoring was requested.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interfaces: Option<Vec<SnmpInterface>>,
    /// Failure message if interface walk failed or truncated.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface_walk_failure: Option<String>,
    /// System group identity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub system_info: Option<SnmpSystemInfo>,
    /// Walked custom SNMP tables.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub table_results: Option<Vec<SnmpTableResult>>,
    /// Walked optical transceiver DOM readings (when `collectTransceivers` is enabled).
    #[serde(
        rename = "transceiverResults",
        alias = "transceivers",
        skip_serializing_if = "Option::is_none"
    )]
    pub transceivers: Option<Vec<SnmpTransceiverResult>>,
    /// MIB source that answered the transceiver walk (`"ENTITY-SENSOR-MIB"`, etc.).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transceiver_source: Option<String>,
    /// Failure message if the optical transceiver walk failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub transceiver_walk_failure: Option<String>,
    /// Optional ENTITY-MIB chassis identity (populated and cached across polls).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity_info: Option<Value>,
    /// LLDP neighbors discovered during interface walk (`lldpNeighbors`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lldp_neighbors: Option<Vec<LldpNeighbor>>,
    /// CDP neighbors discovered during interface walk (`cdpNeighbors`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cdp_neighbors: Option<Vec<CdpNeighbor>>,
    /// ARP / IP-to-media entries collected when `collectEndpoints` is enabled (`arpEntries`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub arp_entries: Option<Vec<ArpEntry>>,
    /// Forwarding-database entries collected when `collectEndpoints` is enabled (`fdbEntries`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fdb_entries: Option<Vec<FdbEntry>>,
}

/// SNMPv3 security level (`SnmpSecurityLevel.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SnmpSecurityLevel {
    /// No authentication, no encryption.
    #[serde(rename = "noAuthNoPriv")]
    NoAuthNoPriv,
    /// Authentication without encryption.
    #[serde(rename = "authNoPriv")]
    AuthNoPriv,
    /// Authentication and encryption.
    #[serde(rename = "authPriv")]
    AuthPriv,
}

/// Single varbind carried in an SNMP trap (`SnmpTrapVarbind`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTrapVarbind {
    /// Dotted OID string.
    pub oid: String,
    /// Formatted varbind string value.
    pub value: String,
}

/// Passive SNMP trap/inform forwarded by the probe (`SnmpTrap.ts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnmpTrap {
    /// Source device IP address.
    pub source_ip_address: String,
    /// Normalized SNMPv2 notification OID.
    pub trap_oid: String,
    /// `"1"`, `"2c"`, or `"3"`.
    pub snmp_version: String,
    /// Community string for v1/v2c.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub community: Option<String>,
    /// UTC receive timestamp (plain ISO-8601 string).
    #[serde(with = "iso8601_utc")]
    pub received_at: DateTime<Utc>,
    /// Trap variable bindings.
    pub varbinds: Vec<SnmpTrapVarbind>,
    /// True for SNMPv2c/v3 InformRequest.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub is_inform: Option<bool>,
    /// SNMPv3 USM securityName.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security_name: Option<String>,
    /// SNMPv3 security level.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub security_level: Option<SnmpSecurityLevel>,
    /// SNMPv3 engine ID as uppercase hex.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub engine_id: Option<String>,
    /// SNMPv3 credential holders that signed this trap (`SnmpV3CredentialHolders`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signed_by: Option<Value>,
    /// SNMPv3 contextName when non-empty.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub context_name: Option<String>,
}

/// Custom metric emitted from CustomCode / Synthetic scripts (`CapturedMetric.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CapturedMetric {
    /// Metric name.
    pub name: String,
    /// Numeric value.
    pub value: f64,
    /// Optional attribute map.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attributes: Option<serde_json::Map<String, Value>>,
}

/// Script retry attempt entry (`RetryAttempt`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetryAttempt {
    /// 1-based attempt number.
    pub attempt_number: u32,
    /// Script error on this attempt, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_error: Option<String>,
    /// Execution time in ms (exact TS casing `executionTimeInMS`).
    #[serde(rename = "executionTimeInMS")]
    pub execution_time_in_ms: f64,
}

/// Custom Code monitor execution response (`CustomCodeMonitorResponse.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CustomCodeMonitorResponse {
    /// JSON-safe script return value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Script error message if execution threw, timed out, or hit resource limits.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_error: Option<String>,
    /// Captured `console.log` lines.
    pub log_messages: Vec<String>,
    /// Metrics emitted via `oneuptime.captureMetric`.
    pub captured_metrics: Vec<CapturedMetric>,
    /// Total execution time in ms (exact TS casing `executionTimeInMS`).
    #[serde(rename = "executionTimeInMS")]
    pub execution_time_in_ms: f64,
    /// Retry attempt history when retries occurred.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_attempts: Option<Vec<RetryAttempt>>,
    /// Total attempts executed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_attempts: Option<u32>,
}

/// Supported synthetic browser engines (`BrowserType.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BrowserType {
    /// Chromium.
    Chromium,
    /// Firefox.
    Firefox,
}

/// Supported synthetic viewport presets (`ScreenSizeType.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ScreenSizeType {
    /// Mobile viewport (`375x812`).
    Mobile,
    /// Tablet viewport (`768x1024`).
    Tablet,
    /// Desktop viewport (`1440x900`).
    Desktop,
}

impl ScreenSizeType {
    /// Viewport dimensions `(width, height)` in pixels, as the TS probe's
    /// `SyntheticMonitor.getViewportHeightAndWidth` gives them.
    pub const fn viewport(self) -> (u32, u32) {
        match self {
            Self::Mobile => (360, 640),
            Self::Tablet => (1024, 768),
            Self::Desktop => (1920, 1080),
        }
    }
}

/// Synthetic browser monitor response (`SyntheticMonitorResponse.ts`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SyntheticMonitorResponse {
    /// JSON-safe script return value.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    /// Script or runtime error string.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_error: Option<String>,
    /// Captured `console.log` messages.
    pub log_messages: Vec<String>,
    /// Metrics emitted via `oneuptime.captureMetric`.
    pub captured_metrics: Vec<CapturedMetric>,
    /// Execution time in ms (`executionTimeInMS`).
    #[serde(rename = "executionTimeInMS")]
    pub execution_time_in_ms: f64,
    /// Base64-encoded screenshots keyed by name.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub screenshots: Option<BTreeMap<String, String>>,
    /// Browser engine used.
    pub browser_type: BrowserType,
    /// Screen viewport preset used.
    pub screen_size_type: ScreenSizeType,
    /// Retry attempt history when retries occurred.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry_attempts: Option<Vec<RetryAttempt>>,
    /// Total attempts executed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub total_attempts: Option<u32>,
}
