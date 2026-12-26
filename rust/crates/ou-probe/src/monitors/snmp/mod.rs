//! Pure-Rust ASN.1 BER/SNMP v1, v2c, and v3 codec + async UDP `SnmpMonitor` client.
//!
//! Supports:
//! - Full ASN.1 BER encoding & decoding for ALL SNMP `SnmpDataType` variants
//!   (`Integer`, `OctetString`, `ObjectIdentifier`, `IpAddress`, `Counter32`, `Gauge32`,
//!   `TimeTicks`, `Opaque`, `Counter64`, `NoSuchObject`, `NoSuchInstance`, `EndOfMibView`,
//!   `Null`, `Boolean`, `Unknown`)
//! - PDU types: `GetRequest` (0xA0), `GetNextRequest` (0xA1), `GetResponse` (0xA2),
//!   `GetBulkRequest` (0xA5), `TrapV1` (0xA4), `TrapV2` (0xA7), `InformRequest` (0xA6)
//! - SNMPv3 USM header, `contextName`, and RFC 3414/7860 key localization + HMAC-SHA1/MD5/SHA256
//! - System info (`1.3.6.1.2.1.1.*`), IF-MIB interface parser, generic SNMP table walker,
//!   and async UDP poll client.

mod codec;
#[cfg(test)]
mod coverage_tests;
mod engine_ids;
mod fibre_channel;
mod hardware_identity;
mod inventory_and_walk;
mod port_names;
#[cfg(test)]
mod refused_object_tests;
mod session;
#[cfg(test)]
mod switch_tests;
mod table_rows;
#[cfg(test)]
mod tests;
mod topology;
mod transceivers;
mod value_text;
#[cfg(test)]
mod walk_tests;

pub use codec::*;
pub(crate) use hardware_identity::read_scanned_hardware;
pub use hardware_identity::ScannedHardware;
pub use inventory_and_walk::*;
pub use session::*;
pub use topology::*;
pub use value_text::trap_value_text;

use crate::monitors::network::wildcard_bind_addr;
use crate::monitors::snmp_des::{snmp_des_cbc_decrypt, snmp_des_cbc_encrypt, SNMP_DES_KEY_LEN};
use crate::unreadable::{self, Unreadable};
use crate::wire::{
    ArpEntry, CdpNeighbor, FdbEntry, LldpNeighbor, ProbeAttempt, SnmpDataType,
    SnmpFibreChannelPort, SnmpInterface, SnmpMonitorResponse, SnmpOidResponse, SnmpSecurityLevel,
    SnmpSystemInfo, SnmpTableResult, SnmpTableResultRow, SnmpTransceiverMeasurement,
    SnmpTransceiverReading, SnmpTransceiverResult, SnmpTransceiverThresholds,
};
use aes::cipher::{BlockEncrypt, KeyInit};
use aes::{Aes128, Aes192, Aes256};
use chrono::Utc;
use hmac::{Hmac, Mac};
use md5::{Digest as Md5Digest, Md5};
use parking_lot::Mutex;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha1::Sha1;
use sha2::{Sha256, Sha512};
use std::cmp::Ordering;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::LazyLock;
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use thiserror::Error;
use tokio::net::{lookup_host, UdpSocket};

/// ASN.1 BER PDU context-specific tags.
pub const PDU_GET_REQUEST: u8 = 0xa0;
/// GetNextRequest PDU tag.
pub const PDU_GET_NEXT_REQUEST: u8 = 0xa1;
/// GetResponse PDU tag.
pub const PDU_GET_RESPONSE: u8 = 0xa2;
/// SNMPv1 Trap PDU tag.
pub const PDU_TRAP_V1: u8 = 0xa4;
/// SNMPv2c/v3 GetBulkRequest PDU tag.
pub const PDU_GET_BULK_REQUEST: u8 = 0xa5;
/// SNMPv2c/v3 InformRequest PDU tag.
pub const PDU_INFORM_REQUEST: u8 = 0xa6;
/// SNMPv2c/v3 Trap PDU tag.
pub const PDU_TRAP_V2: u8 = 0xa7;
/// SNMPv3 Report PDU tag (RFC 3412 / RFC 3414).
pub const PDU_REPORT: u8 = 0xa8;

/// Errors returned by SNMP BER encoding/decoding or UDP polling.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum SnmpError {
    /// Invalid dotted OID syntax.
    #[error("invalid OID '{0}'")]
    InvalidOid(String),
    /// Malformed or truncated BER packet.
    #[error("malformed SNMP BER packet: {0}")]
    MalformedBer(String),
    /// SNMP agent reported an error-status in the response PDU.
    #[error("SNMP agent error status {status} at index {index}")]
    AgentError {
        /// SNMP error-status integer.
        status: i64,
        /// 1-based error-index.
        index: i64,
    },
    /// UDP transport or timeout error.
    #[error("SNMP transport error: {0}")]
    Transport(String),
}

/// SNMP protocol version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SnmpVersion {
    /// SNMPv1 (version integer `0`).
    V1 = 0,
    /// SNMPv2c (version integer `1`).
    V2c = 1,
    /// SNMPv3 (version integer `3`).
    V3 = 3,
}

/// SNMPv3 USM authentication digest algorithm.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SnmpV3AuthProtocol {
    /// HMAC-MD5-96.
    Md5,
    /// HMAC-SHA-96.
    Sha1,
    /// usmHMAC192SHA256AuthProtocol (RFC 7860, 24-byte MAC).
    Sha256,
    /// usmHMAC384SHA512AuthProtocol (RFC 7860, 48-byte MAC).
    Sha512,
}

impl SnmpV3AuthProtocol {
    /// Truncated wire MAC length in bytes for this authentication protocol.
    pub const fn digest_len(self) -> usize {
        match self {
            Self::Md5 | Self::Sha1 => 12,
            Self::Sha256 => 24,
            Self::Sha512 => 48,
        }
    }
}

/// SNMPv3 USM privacy encryption algorithm (`authPriv`, RFC 3414 / RFC 3826 / Blumenthal).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SnmpV3PrivProtocol {
    /// CBC-DES (RFC 3414 §8.1.1.1: 8-byte DES key + 8-byte pre-IV = 16 bytes).
    Des,
    /// AES-128-CFB128 (RFC 3826).
    Aes128,
    /// AES-192-CFB128.
    Aes192,
    /// AES-256-CFB128.
    Aes256,
}

impl SnmpV3PrivProtocol {
    /// Required localized privacy key length in bytes for this cipher.
    pub const fn key_len(self) -> usize {
        match self {
            Self::Des => SNMP_DES_KEY_LEN,
            Self::Aes128 => 16,
            Self::Aes192 => 24,
            Self::Aes256 => 32,
        }
    }
}

/// Strictly parses an SNMPv3 security level string (case-insensitive, trimmed).
pub fn parse_snmp_v3_security_level(raw: &str) -> Result<SnmpSecurityLevel, String> {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "" | "noauthnopriv" => Ok(SnmpSecurityLevel::NoAuthNoPriv),
        "authnopriv" => Ok(SnmpSecurityLevel::AuthNoPriv),
        "authpriv" => Ok(SnmpSecurityLevel::AuthPriv),
        _ => Err(format!(
            "Unsupported SNMPv3 security level \"{trimmed}\"; expected noAuthNoPriv, authNoPriv, or authPriv"
        )),
    }
}

/// Strictly parses an SNMPv3 authentication protocol string (case-insensitive, trimmed).
pub fn parse_snmp_v3_auth_protocol(raw: &str) -> Result<SnmpV3AuthProtocol, String> {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "md5" => Ok(SnmpV3AuthProtocol::Md5),
        "sha" | "sha1" | "sha-1" => Ok(SnmpV3AuthProtocol::Sha1),
        "sha256" | "sha-256" => Ok(SnmpV3AuthProtocol::Sha256),
        "sha512" | "sha-512" => Ok(SnmpV3AuthProtocol::Sha512),
        _ => Err(format!(
            "Unsupported SNMPv3 authentication protocol \"{trimmed}\"; expected MD5, SHA, SHA256, or SHA512"
        )),
    }
}

/// Strictly parses an SNMPv3 privacy protocol string (case-insensitive, trimmed).
pub fn parse_snmp_v3_priv_protocol(raw: &str) -> Result<SnmpV3PrivProtocol, String> {
    let trimmed = raw.trim();
    match trimmed.to_ascii_lowercase().as_str() {
        "des" => Ok(SnmpV3PrivProtocol::Des),
        "aes" | "aes128" | "aes-128" | "aescfb128" => Ok(SnmpV3PrivProtocol::Aes128),
        "aes192" | "aes-192" | "aescfb192" => Ok(SnmpV3PrivProtocol::Aes192),
        "aes256" | "aes-256" | "aescfb256" => Ok(SnmpV3PrivProtocol::Aes256),
        _ => Err(format!(
            "Unsupported SNMPv3 privacy protocol \"{trimmed}\"; expected DES, AES, AES192, or AES256"
        )),
    }
}

/// Decoded ASN.1 BER value matching `SnmpDataType`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SnmpValue {
    /// ASN.1 BOOLEAN.
    Boolean(bool),
    /// Signed 64-bit integer (`INTEGER`).
    Integer(i64),
    /// Raw bytes (`OCTET STRING`).
    OctetString(Vec<u8>),
    /// Dotted OID string (`OBJECT IDENTIFIER`).
    ObjectIdentifier(String),
    /// 4-byte IPv4 address (`IpAddress`).
    IpAddress(Ipv4Addr),
    /// 32-bit unsigned counter (`Counter32`).
    Counter32(u32),
    /// 32-bit unsigned gauge (`Gauge32`).
    Gauge32(u32),
    /// Hundredths of a second (`TimeTicks`).
    TimeTicks(u32),
    /// Opaque bytes (`Opaque`).
    Opaque(Vec<u8>),
    /// 64-bit unsigned counter (`Counter64`).
    Counter64(u64),
    /// SNMPv2 `noSuchObject` exception.
    NoSuchObject,
    /// SNMPv2 `noSuchInstance` exception.
    NoSuchInstance,
    /// SNMPv2 `endOfMibView` exception.
    EndOfMibView,
    /// ASN.1 `NULL`.
    Null,
    /// Unknown BER tag and raw bytes.
    Unknown(u8, Vec<u8>),
}

impl SnmpValue {
    /// Returns the exact OneUptime `SnmpDataType` wire enum variant.
    pub const fn data_type(&self) -> SnmpDataType {
        match self {
            Self::Boolean(_) => SnmpDataType::Boolean,
            Self::Integer(_) => SnmpDataType::Integer,
            Self::OctetString(_) => SnmpDataType::OctetString,
            Self::ObjectIdentifier(_) => SnmpDataType::ObjectIdentifier,
            Self::IpAddress(_) => SnmpDataType::IpAddress,
            Self::Counter32(_) => SnmpDataType::Counter32,
            Self::Gauge32(_) => SnmpDataType::Gauge32,
            Self::TimeTicks(_) => SnmpDataType::TimeTicks,
            Self::Opaque(_) => SnmpDataType::Opaque,
            Self::Counter64(_) => SnmpDataType::Counter64,
            Self::NoSuchObject => SnmpDataType::NoSuchObject,
            Self::NoSuchInstance => SnmpDataType::NoSuchInstance,
            Self::EndOfMibView => SnmpDataType::EndOfMibView,
            Self::Null => SnmpDataType::Null,
            Self::Unknown(_, _) => SnmpDataType::Unknown,
        }
    }

    /// Converts to wire JSON scalar (`string | number | null`).
    pub fn to_json_scalar(&self) -> Value {
        match self {
            Self::Boolean(b) => Value::Bool(*b),
            Self::Integer(n) => Value::Number((*n).into()),
            Self::Counter32(n) | Self::Gauge32(n) | Self::TimeTicks(n) => {
                Value::Number((*n).into())
            }
            Self::Counter64(n) => Value::Number((*n).into()),
            Self::OctetString(bytes) => Value::String(format_octet_string(bytes)),
            Self::ObjectIdentifier(oid) => Value::String(oid.clone()),
            Self::IpAddress(ip) => Value::String(ip.to_string()),
            Self::Opaque(bytes) | Self::Unknown(_, bytes) => Value::String(hex::encode(bytes)),
            Self::NoSuchObject | Self::NoSuchInstance | Self::EndOfMibView | Self::Null => {
                Value::Null
            }
        }
    }

    /// Formats value as a human-readable string (used by `SnmpTrapVarbind`).
    pub fn to_display_string(&self) -> String {
        match self {
            Self::Boolean(b) => b.to_string(),
            Self::Integer(n) => n.to_string(),
            Self::Counter32(n) | Self::Gauge32(n) | Self::TimeTicks(n) => n.to_string(),
            Self::Counter64(n) => n.to_string(),
            Self::OctetString(bytes) => format_octet_string(bytes),
            Self::ObjectIdentifier(oid) => oid.clone(),
            Self::IpAddress(ip) => ip.to_string(),
            Self::Opaque(bytes) | Self::Unknown(_, bytes) => hex::encode(bytes),
            Self::NoSuchObject => "noSuchObject".to_string(),
            Self::NoSuchInstance => "noSuchInstance".to_string(),
            Self::EndOfMibView => "endOfMibView".to_string(),
            Self::Null => String::new(),
        }
    }

    /// Extracts an integer/unsigned numeric value if numeric.
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Self::Integer(n) if *n >= 0 => Some(*n as u64),
            Self::Counter32(n) | Self::Gauge32(n) | Self::TimeTicks(n) => Some(u64::from(*n)),
            Self::Counter64(n) => Some(*n),
            _ => None,
        }
    }
}

/// Whether an octet string holds text.
fn is_printable(bytes: &[u8]) -> bool {
    bytes
        .iter()
        .all(|&b| (0x20..=0x7e).contains(&b) || b == b'\n' || b == b'\r' || b == b'\t')
}

fn format_octet_string(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    if is_printable(bytes) {
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        bytes
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<Vec<_>>()
            .join(":")
    }
}

/// Single SNMP OID + value binding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnmpVarbind {
    /// Dotted OID string (without leading dot).
    pub oid: String,
    /// Decoded value.
    pub value: SnmpValue,
}

/// Decoded SNMPv1 Trap PDU fields.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnmpV1TrapPdu {
    /// Enterprise OID.
    pub enterprise: String,
    /// Agent IPv4 address.
    pub agent_addr: Ipv4Addr,
    /// Generic trap number (`0..=6`).
    pub generic_trap: i64,
    /// Enterprise-specific trap number.
    pub specific_trap: i64,
    /// TimeTicks uptime.
    pub timestamp: u32,
    /// Variable bindings.
    pub varbinds: Vec<SnmpVarbind>,
}

/// Decoded SNMPv3 USM security parameters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnmpV3Header {
    /// Message ID.
    pub msg_id: i64,
    /// Security level parsed from msgFlags.
    pub security_level: SnmpSecurityLevel,
    /// Authoritative engine ID bytes.
    pub engine_id: Vec<u8>,
    /// Engine boots counter.
    pub engine_boots: i64,
    /// Engine time counter.
    pub engine_time: i64,
    /// USM user name (`securityName`).
    pub user_name: String,
    /// Authentication parameters (HMAC digest slice).
    pub auth_params: Vec<u8>,
    /// Context engine ID bytes.
    pub context_engine_id: Vec<u8>,
    /// Context name (e.g. `"VF:128"`).
    pub context_name: String,
}

/// Decoded SNMP message (v1, v2c, or v3).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnmpMessage {
    /// Protocol version.
    pub version: SnmpVersion,
    /// Community string (v1/v2c).
    pub community: Option<String>,
    /// SNMPv3 header metadata (v3 only).
    pub v3: Option<SnmpV3Header>,
    /// PDU tag (`PDU_GET_REQUEST`, `PDU_GET_RESPONSE`, `PDU_TRAP_V1`, `PDU_TRAP_V2`, `PDU_INFORM_REQUEST`, ...).
    pub pdu_tag: u8,
    /// Request ID (for non-v1-trap PDUs).
    pub request_id: i64,
    /// Error status (or `non-repeaters` for GetBulk).
    pub error_status: i64,
    /// Error index (or `max-repetitions` for GetBulk).
    pub error_index: i64,
    /// Variable bindings.
    pub varbinds: Vec<SnmpVarbind>,
    /// Populated when `pdu_tag == PDU_TRAP_V1`.
    pub v1_trap: Option<SnmpV1TrapPdu>,
}

// ---------------------------------------------------------------------------
// ASN.1 BER primitives (zero unsafe)
// ---------------------------------------------------------------------------
