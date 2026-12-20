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

use crate::monitors::network::wildcard_bind_addr;
use crate::monitors::snmp_des::{snmp_des_cbc_decrypt, snmp_des_cbc_encrypt, SNMP_DES_KEY_LEN};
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
use serde_json::Value;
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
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
#[derive(Debug, Clone, PartialEq, Eq)]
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

fn format_octet_string(bytes: &[u8]) -> String {
    if bytes.is_empty() {
        return String::new();
    }
    let is_printable = bytes
        .iter()
        .all(|&b| (0x20..=0x7e).contains(&b) || b == b'\n' || b == b'\r' || b == b'\t');
    if is_printable {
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

fn ber_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(content.len() + 6);
    out.push(tag);
    let len = content.len();
    if len < 0x80 {
        out.push(len as u8);
    } else if len <= 0xff {
        out.push(0x81);
        out.push(len as u8);
    } else if len <= 0xffff {
        out.push(0x82);
        out.push((len >> 8) as u8);
        out.push((len & 0xff) as u8);
    } else {
        out.push(0x84);
        out.extend_from_slice(&(len as u32).to_be_bytes());
    }
    out.extend_from_slice(content);
    out
}

fn ber_read_tlv(input: &[u8]) -> Result<(u8, &[u8], &[u8]), SnmpError> {
    let (&tag, after_tag) = input
        .split_first()
        .ok_or_else(|| SnmpError::MalformedBer("unexpected EOF reading BER tag".to_string()))?;
    let (&len_byte, after_len) = after_tag
        .split_first()
        .ok_or_else(|| SnmpError::MalformedBer("unexpected EOF reading BER length".to_string()))?;

    let (val_len, offset) = if (len_byte & 0x80) == 0 {
        (usize::from(len_byte), 2usize)
    } else {
        let count = usize::from(len_byte & 0x7f);
        if count == 0 || count > 4 || after_len.len() < count {
            return Err(SnmpError::MalformedBer("invalid BER length".to_string()));
        }
        let mut l = 0usize;
        for &b in &after_len[..count] {
            l = (l << 8) | usize::from(b);
        }
        (l, 2 + count)
    };

    // Saturates only on 32-bit targets, where it still fails the bounds check below.
    let end = offset.saturating_add(val_len);
    if input.len() < end {
        return Err(SnmpError::MalformedBer(
            "BER value extends past packet".to_string(),
        ));
    }
    Ok((tag, &input[offset..end], &input[end..]))
}

fn ber_encode_int(val: i64) -> Vec<u8> {
    let bytes = val.to_be_bytes();
    let mut start = 0usize;
    while start + 1 < bytes.len() {
        let cur = bytes[start];
        let next = bytes[start + 1];
        if (cur == 0x00 && (next & 0x80) == 0) || (cur == 0xff && (next & 0x80) != 0) {
            start += 1;
        } else {
            break;
        }
    }
    ber_tlv(0x02, &bytes[start..])
}

fn ber_encode_uint(tag: u8, val: u64) -> Vec<u8> {
    let bytes = val.to_be_bytes();
    let mut start = 0usize;
    while start + 1 < bytes.len() && bytes[start] == 0 {
        start += 1;
    }
    let mut content = Vec::with_capacity(9);
    if (bytes[start] & 0x80) != 0 {
        content.push(0x00);
    }
    content.extend_from_slice(&bytes[start..]);
    ber_tlv(tag, &content)
}

fn ber_decode_i64(bytes: &[u8]) -> Result<i64, SnmpError> {
    if bytes.is_empty() || bytes.len() > 8 {
        return Err(SnmpError::MalformedBer(
            "invalid INTEGER length".to_string(),
        ));
    }
    let mut acc: i64 = if (bytes[0] & 0x80) != 0 { -1 } else { 0 };
    for &b in bytes {
        acc = (acc << 8) | i64::from(b);
    }
    Ok(acc)
}

fn ber_decode_u64(bytes: &[u8]) -> Result<u64, SnmpError> {
    // Up to 8 value bytes, after a leading zero byte when the top bit is set.
    let value = match bytes {
        [0, rest @ ..] if rest.len() == 8 => rest,
        _ if (1..=8).contains(&bytes.len()) => bytes,
        _ => {
            return Err(SnmpError::MalformedBer(
                "invalid unsigned integer length".to_string(),
            ));
        }
    };
    Ok(value.iter().fold(0u64, |acc, &b| (acc << 8) | u64::from(b)))
}

/// Encodes a dotted OID string (e.g. `"1.3.6.1.2.1.1.1.0"`) into an ASN.1 BER OID TLV.
pub fn ber_encode_oid(oid: &str) -> Result<Vec<u8>, SnmpError> {
    let trimmed = oid.trim().trim_start_matches('.');
    let arcs: Vec<u64> = trimmed
        .split('.')
        .map(|s| {
            s.parse::<u64>()
                .map_err(|_| SnmpError::InvalidOid(oid.to_string()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    if arcs.len() < 2 || arcs[0] > 2 || (arcs[0] < 2 && arcs[1] >= 40) {
        return Err(SnmpError::InvalidOid(oid.to_string()));
    }
    let mut content = Vec::with_capacity(arcs.len() * 2);
    let first = (arcs[0] * 40)
        .checked_add(arcs[1])
        .ok_or_else(|| SnmpError::InvalidOid(oid.to_string()))?;
    encode_oid_arc(first, &mut content);
    for &arc in &arcs[2..] {
        encode_oid_arc(arc, &mut content);
    }
    Ok(ber_tlv(0x06, &content))
}

fn encode_oid_arc(mut arc: u64, out: &mut Vec<u8>) {
    let mut tmp = [0u8; 10];
    let mut i = 0usize;
    tmp[i] = (arc & 0x7f) as u8;
    arc >>= 7;
    i += 1;
    while arc > 0 {
        tmp[i] = ((arc & 0x7f) as u8) | 0x80;
        arc >>= 7;
        i += 1;
    }
    for idx in (0..i).rev() {
        out.push(tmp[idx]);
    }
}

/// Decodes raw BER OID value bytes into a dotted numeric OID string.
pub fn ber_decode_oid(bytes: &[u8]) -> Result<String, SnmpError> {
    if bytes.is_empty() {
        return Err(SnmpError::MalformedBer("empty OID".to_string()));
    }
    let mut pos = 0usize;
    let first_arc = read_oid_arc(bytes, &mut pos)?;
    let (a0, a1) = if first_arc < 40 {
        (0, first_arc)
    } else if first_arc < 80 {
        (1, first_arc - 40)
    } else {
        (2, first_arc - 80)
    };
    let mut arcs = vec![a0, a1];
    while pos < bytes.len() {
        arcs.push(read_oid_arc(bytes, &mut pos)?);
    }
    Ok(arcs
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("."))
}

fn read_oid_arc(bytes: &[u8], pos: &mut usize) -> Result<u64, SnmpError> {
    let mut acc = 0u64;
    loop {
        if *pos >= bytes.len() {
            return Err(SnmpError::MalformedBer("truncated OID arc".to_string()));
        }
        if acc > u64::MAX >> 7 {
            return Err(SnmpError::MalformedBer("OID arc overflow".to_string()));
        }
        let b = bytes[*pos];
        *pos += 1;
        acc = (acc << 7) | u64::from(b & 0x7f);
        if (b & 0x80) == 0 {
            return Ok(acc);
        }
    }
}

/// Encodes an `SnmpValue` into its exact ASN.1 BER TLV bytes.
pub fn ber_encode_value(val: &SnmpValue) -> Result<Vec<u8>, SnmpError> {
    match val {
        SnmpValue::Boolean(b) => Ok(ber_tlv(0x01, &[if *b { 0xff } else { 0x00 }])),
        SnmpValue::Integer(n) => Ok(ber_encode_int(*n)),
        SnmpValue::OctetString(b) => Ok(ber_tlv(0x04, b)),
        SnmpValue::Null => Ok(ber_tlv(0x05, &[])),
        SnmpValue::ObjectIdentifier(oid) => ber_encode_oid(oid),
        SnmpValue::IpAddress(ip) => Ok(ber_tlv(0x40, &ip.octets())),
        SnmpValue::Counter32(n) => Ok(ber_encode_uint(0x41, u64::from(*n))),
        SnmpValue::Gauge32(n) => Ok(ber_encode_uint(0x42, u64::from(*n))),
        SnmpValue::TimeTicks(n) => Ok(ber_encode_uint(0x43, u64::from(*n))),
        SnmpValue::Opaque(b) => Ok(ber_tlv(0x44, b)),
        SnmpValue::Counter64(n) => Ok(ber_encode_uint(0x46, *n)),
        SnmpValue::NoSuchObject => Ok(ber_tlv(0x80, &[])),
        SnmpValue::NoSuchInstance => Ok(ber_tlv(0x81, &[])),
        SnmpValue::EndOfMibView => Ok(ber_tlv(0x82, &[])),
        SnmpValue::Unknown(tag, b) => Ok(ber_tlv(*tag, b)),
    }
}

/// Decodes a single BER TLV into `SnmpValue`.
pub fn ber_decode_value(tag: u8, content: &[u8]) -> Result<SnmpValue, SnmpError> {
    match tag {
        0x01 => Ok(SnmpValue::Boolean(
            content.first().copied().unwrap_or(0) != 0,
        )),
        0x02 => Ok(SnmpValue::Integer(ber_decode_i64(content)?)),
        0x04 => Ok(SnmpValue::OctetString(content.to_vec())),
        0x05 => Ok(SnmpValue::Null),
        0x06 => Ok(SnmpValue::ObjectIdentifier(ber_decode_oid(content)?)),
        0x40 => {
            if content.len() != 4 {
                return Err(SnmpError::MalformedBer("IpAddress != 4 bytes".to_string()));
            }
            Ok(SnmpValue::IpAddress(Ipv4Addr::new(
                content[0], content[1], content[2], content[3],
            )))
        }
        0x41 => Ok(SnmpValue::Counter32(ber_decode_u64(content)? as u32)),
        0x42 => Ok(SnmpValue::Gauge32(ber_decode_u64(content)? as u32)),
        0x43 => Ok(SnmpValue::TimeTicks(ber_decode_u64(content)? as u32)),
        0x44 => Ok(SnmpValue::Opaque(content.to_vec())),
        0x46 => Ok(SnmpValue::Counter64(ber_decode_u64(content)?)),
        0x80 => Ok(SnmpValue::NoSuchObject),
        0x81 => Ok(SnmpValue::NoSuchInstance),
        0x82 => Ok(SnmpValue::EndOfMibView),
        other => Ok(SnmpValue::Unknown(other, content.to_vec())),
    }
}

fn encode_varbinds(varbinds: &[SnmpVarbind]) -> Result<Vec<u8>, SnmpError> {
    let mut list_content = Vec::new();
    for vb in varbinds {
        let mut pair = ber_encode_oid(&vb.oid)?;
        pair.extend_from_slice(&ber_encode_value(&vb.value)?);
        list_content.extend_from_slice(&ber_tlv(0x30, &pair));
    }
    Ok(ber_tlv(0x30, &list_content))
}

fn decode_varbinds(input: &[u8]) -> Result<Vec<SnmpVarbind>, SnmpError> {
    let (tag, mut cur, _) = ber_read_tlv(input)?;
    if tag != 0x30 {
        return Err(SnmpError::MalformedBer(
            "expected varbind list SEQUENCE".to_string(),
        ));
    }
    let mut out = Vec::new();
    while !cur.is_empty() {
        let (vb_tag, vb_content, rest) = ber_read_tlv(cur)?;
        cur = rest;
        if vb_tag != 0x30 {
            return Err(SnmpError::MalformedBer(
                "expected varbind SEQUENCE".to_string(),
            ));
        }
        let (oid_tag, oid_bytes, after_oid) = ber_read_tlv(vb_content)?;
        if oid_tag != 0x06 {
            return Err(SnmpError::MalformedBer("expected varbind OID".to_string()));
        }
        let oid = ber_decode_oid(oid_bytes)?;
        let (val_tag, val_bytes, _) = ber_read_tlv(after_oid)?;
        let value = ber_decode_value(val_tag, val_bytes)?;
        out.push(SnmpVarbind { oid, value });
    }
    Ok(out)
}

/// Encodes an SNMPv1 or SNMPv2c message PDU (`GetRequest`, `GetNextRequest`, `GetBulkRequest`,
/// `GetResponse`, `TrapV2`, `InformRequest`).
pub fn encode_snmp_v1_v2c_message(
    version: SnmpVersion,
    community: &str,
    pdu_tag: u8,
    request_id: i64,
    error_status_or_non_rep: i64,
    error_index_or_max_rep: i64,
    varbinds: &[SnmpVarbind],
) -> Result<Vec<u8>, SnmpError> {
    let mut pdu_body = ber_encode_int(request_id);
    pdu_body.extend_from_slice(&ber_encode_int(error_status_or_non_rep));
    pdu_body.extend_from_slice(&ber_encode_int(error_index_or_max_rep));
    pdu_body.extend_from_slice(&encode_varbinds(varbinds)?);
    let pdu = ber_tlv(pdu_tag, &pdu_body);

    let mut msg = ber_encode_int(version as i64);
    msg.extend_from_slice(&ber_tlv(0x04, community.as_bytes()));
    msg.extend_from_slice(&pdu);
    Ok(ber_tlv(0x30, &msg))
}

/// Encodes an SNMPv1 Trap message (`PDU_TRAP_V1` = `0xA4`).
pub fn encode_snmp_v1_trap(community: &str, trap: &SnmpV1TrapPdu) -> Result<Vec<u8>, SnmpError> {
    let mut pdu_body = ber_encode_oid(&trap.enterprise)?;
    pdu_body.extend_from_slice(&ber_tlv(0x40, &trap.agent_addr.octets()));
    pdu_body.extend_from_slice(&ber_encode_int(trap.generic_trap));
    pdu_body.extend_from_slice(&ber_encode_int(trap.specific_trap));
    pdu_body.extend_from_slice(&ber_encode_uint(0x43, u64::from(trap.timestamp)));
    pdu_body.extend_from_slice(&encode_varbinds(&trap.varbinds)?);
    let pdu = ber_tlv(PDU_TRAP_V1, &pdu_body);

    let mut msg = ber_encode_int(SnmpVersion::V1 as i64);
    msg.extend_from_slice(&ber_tlv(0x04, community.as_bytes()));
    msg.extend_from_slice(&pdu);
    Ok(ber_tlv(0x30, &msg))
}

/// Derives an RFC 3414/7860 SNMPv3 localized USM key from a passphrase and `engine_id`.
pub fn localize_snmp_v3_key(
    passphrase: &str,
    engine_id: &[u8],
    alg: SnmpV3AuthProtocol,
) -> Vec<u8> {
    const ONE_MEGABYTE: usize = 1_048_576;
    let pass = passphrase.as_bytes();
    if pass.is_empty() {
        return Vec::new();
    }
    let mut buf = [0u8; 64];
    match alg {
        SnmpV3AuthProtocol::Md5 => {
            let mut hasher = Md5::new();
            let mut written = 0usize;
            while written < ONE_MEGABYTE {
                for slot in &mut buf {
                    *slot = pass[written % pass.len()];
                    written += 1;
                }
                hasher.update(buf);
            }
            let ku = hasher.finalize();
            let mut loc = Md5::new();
            loc.update(ku);
            loc.update(engine_id);
            loc.update(ku);
            loc.finalize().to_vec()
        }
        SnmpV3AuthProtocol::Sha1 => {
            let mut hasher = Sha1::new();
            let mut written = 0usize;
            while written < ONE_MEGABYTE {
                for slot in &mut buf {
                    *slot = pass[written % pass.len()];
                    written += 1;
                }
                hasher.update(buf);
            }
            let ku = hasher.finalize();
            let mut loc = Sha1::new();
            loc.update(ku);
            loc.update(engine_id);
            loc.update(ku);
            loc.finalize().to_vec()
        }
        SnmpV3AuthProtocol::Sha256 => {
            let mut hasher = Sha256::new();
            let mut written = 0usize;
            while written < ONE_MEGABYTE {
                for slot in &mut buf {
                    *slot = pass[written % pass.len()];
                    written += 1;
                }
                hasher.update(buf);
            }
            let ku = hasher.finalize();
            let mut loc = Sha256::new();
            loc.update(ku);
            loc.update(engine_id);
            loc.update(ku);
            loc.finalize().to_vec()
        }
        SnmpV3AuthProtocol::Sha512 => {
            let mut hasher = Sha512::new();
            let mut written = 0usize;
            while written < ONE_MEGABYTE {
                for slot in &mut buf {
                    *slot = pass[written % pass.len()];
                    written += 1;
                }
                hasher.update(buf);
            }
            let ku = hasher.finalize();
            let mut loc = Sha512::new();
            loc.update(ku);
            loc.update(engine_id);
            loc.update(ku);
            loc.finalize().to_vec()
        }
    }
}

/// Computes the truncated SNMPv3 USM authentication digest (`12` bytes for MD5/SHA1,
/// `24` bytes for SHA256, `48` bytes for SHA512 per RFC 7860).
pub fn compute_snmp_v3_hmac(
    localized_key: &[u8],
    message_with_zeroed_auth: &[u8],
    alg: SnmpV3AuthProtocol,
) -> Result<Vec<u8>, SnmpError> {
    // HMAC accepts keys of any length, so creating the MAC cannot fail.
    let invalid_key = SnmpError::MalformedBer("invalid HMAC key".to_string());
    let digest = match alg {
        SnmpV3AuthProtocol::Md5 => {
            let mut mac = <Hmac<Md5> as Mac>::new_from_slice(localized_key)
                .ok()
                .ok_or(invalid_key)?;
            mac.update(message_with_zeroed_auth);
            mac.finalize().into_bytes()[..12].to_vec()
        }
        SnmpV3AuthProtocol::Sha1 => {
            let mut mac = <Hmac<Sha1> as Mac>::new_from_slice(localized_key)
                .ok()
                .ok_or(invalid_key)?;
            mac.update(message_with_zeroed_auth);
            mac.finalize().into_bytes()[..12].to_vec()
        }
        SnmpV3AuthProtocol::Sha256 => {
            let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(localized_key)
                .ok()
                .ok_or(invalid_key)?;
            mac.update(message_with_zeroed_auth);
            mac.finalize().into_bytes()[..24].to_vec()
        }
        SnmpV3AuthProtocol::Sha512 => {
            let mut mac = <Hmac<Sha512> as Mac>::new_from_slice(localized_key)
                .ok()
                .ok_or(invalid_key)?;
            mac.update(message_with_zeroed_auth);
            mac.finalize().into_bytes()[..48].to_vec()
        }
    };
    Ok(digest)
}

/// Constant-time verification of an SNMPv3 packet's USM authentication digest.
pub fn verify_snmp_v3_hmac(
    raw_packet: &[u8],
    auth_params: &[u8],
    localized_key: &[u8],
    alg: SnmpV3AuthProtocol,
) -> bool {
    if auth_params.len() != alg.digest_len() || auth_params.is_empty() {
        return false;
    }
    let Some(pos) = raw_packet
        .windows(auth_params.len())
        .position(|w| w == auth_params)
    else {
        return false;
    };
    let mut zeroed = raw_packet.to_vec();
    if let Some(slot) = zeroed.get_mut(pos..pos + auth_params.len()) {
        slot.fill(0);
    } else {
        return false;
    }
    let Ok(expected) = compute_snmp_v3_hmac(localized_key, &zeroed, alg) else {
        return false;
    };
    expected.len() == auth_params.len() && bool::from(expected.ct_eq(auth_params))
}

/// Encodes an SNMPv3 message (`noAuthNoPriv` or `authNoPriv` with HMAC authentication).
#[allow(clippy::too_many_arguments)]
pub fn encode_snmp_v3_message(
    msg_id: i64,
    engine_id: &[u8],
    engine_boots: i64,
    engine_time: i64,
    user_name: &str,
    context_name: &str,
    auth: Option<(SnmpV3AuthProtocol, &[u8])>,
    pdu_tag: u8,
    request_id: i64,
    varbinds: &[SnmpVarbind],
) -> Result<Vec<u8>, SnmpError> {
    encode_snmp_v3_pdu_message(
        msg_id,
        engine_id,
        engine_boots,
        engine_time,
        user_name,
        context_name,
        auth,
        pdu_tag,
        request_id,
        0,
        0,
        varbinds,
    )
}

/// Derives a localized privacy key of length `priv_alg.key_len()` from `passphrase` and
/// `engine_id` using `auth_alg` (RFC 3414/3826 + Blumenthal key extension when needed).
pub fn localize_snmp_v3_priv_key(
    passphrase: &str,
    engine_id: &[u8],
    auth_alg: SnmpV3AuthProtocol,
    priv_alg: SnmpV3PrivProtocol,
) -> Vec<u8> {
    let mut key = localize_snmp_v3_key(passphrase, engine_id, auth_alg);
    if key.is_empty() {
        return key;
    }
    let needed = priv_alg.key_len();
    while key.len() < needed {
        let extra = match auth_alg {
            SnmpV3AuthProtocol::Md5 => Md5::digest(&key).to_vec(),
            SnmpV3AuthProtocol::Sha1 => Sha1::digest(&key).to_vec(),
            SnmpV3AuthProtocol::Sha256 => Sha256::digest(&key).to_vec(),
            SnmpV3AuthProtocol::Sha512 => Sha512::digest(&key).to_vec(),
        };
        key.extend_from_slice(&extra);
    }
    key.truncate(needed);
    key
}

fn aes_encrypt_block(
    priv_alg: SnmpV3PrivProtocol,
    key: &[u8],
    block: &mut [u8; 16],
) -> Result<(), SnmpError> {
    let arr = aes::Block::from_mut_slice(block);
    match priv_alg {
        SnmpV3PrivProtocol::Des => {
            return Err(SnmpError::MalformedBer(
                "DES privacy protocol must use DES-CBC, not AES-CFB128".to_string(),
            ));
        }
        SnmpV3PrivProtocol::Aes128 => {
            let cipher = Aes128::new_from_slice(key.get(..16).ok_or_else(|| {
                SnmpError::MalformedBer("AES-128 privacy key too short".to_string())
            })?)
            .map_err(|_| SnmpError::MalformedBer("invalid AES-128 key".to_string()))?;
            cipher.encrypt_block(arr);
        }
        SnmpV3PrivProtocol::Aes192 => {
            let cipher = Aes192::new_from_slice(key.get(..24).ok_or_else(|| {
                SnmpError::MalformedBer("AES-192 privacy key too short".to_string())
            })?)
            .map_err(|_| SnmpError::MalformedBer("invalid AES-192 key".to_string()))?;
            cipher.encrypt_block(arr);
        }
        SnmpV3PrivProtocol::Aes256 => {
            let cipher = Aes256::new_from_slice(key.get(..32).ok_or_else(|| {
                SnmpError::MalformedBer("AES-256 privacy key too short".to_string())
            })?)
            .map_err(|_| SnmpError::MalformedBer("invalid AES-256 key".to_string()))?;
            cipher.encrypt_block(arr);
        }
    }
    Ok(())
}

fn build_aes_iv(engine_boots: i64, engine_time: i64, salt: &[u8]) -> Result<[u8; 16], SnmpError> {
    if salt.len() != 8 {
        return Err(SnmpError::MalformedBer(format!(
            "AES privParameters must be 8 bytes, got {}",
            salt.len()
        )));
    }
    let mut iv = [0u8; 16];
    iv[0..4].copy_from_slice(&(engine_boots as u32).to_be_bytes());
    iv[4..8].copy_from_slice(&(engine_time as u32).to_be_bytes());
    iv[8..16].copy_from_slice(salt);
    Ok(iv)
}

/// Encrypts `plaintext` with RFC 3826 AES-CFB128 using `(engine_boots, engine_time, salt)`.
pub fn aes_cfb128_encrypt(
    priv_alg: SnmpV3PrivProtocol,
    key: &[u8],
    engine_boots: i64,
    engine_time: i64,
    salt: &[u8; 8],
    plaintext: &[u8],
) -> Result<Vec<u8>, SnmpError> {
    let mut feedback = build_aes_iv(engine_boots, engine_time, salt)?;
    let mut out = Vec::with_capacity(plaintext.len());
    for chunk in plaintext.chunks(16) {
        let mut keystream = feedback;
        aes_encrypt_block(priv_alg, key, &mut keystream)?;
        let mut next_feedback = [0u8; 16];
        for (i, &p) in chunk.iter().enumerate() {
            let c = p ^ keystream[i];
            out.push(c);
            next_feedback[i] = c;
        }
        feedback = next_feedback;
    }
    Ok(out)
}

/// Decrypts `ciphertext` with RFC 3826 AES-CFB128 using `(engine_boots, engine_time, salt)`.
pub fn aes_cfb128_decrypt(
    priv_alg: SnmpV3PrivProtocol,
    key: &[u8],
    engine_boots: i64,
    engine_time: i64,
    salt: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, SnmpError> {
    let mut feedback = build_aes_iv(engine_boots, engine_time, salt)?;
    let mut out = Vec::with_capacity(ciphertext.len());
    for chunk in ciphertext.chunks(16) {
        let mut keystream = feedback;
        aes_encrypt_block(priv_alg, key, &mut keystream)?;
        let mut next_feedback = [0u8; 16];
        for (i, &c) in chunk.iter().enumerate() {
            out.push(c ^ keystream[i]);
            next_feedback[i] = c;
        }
        feedback = next_feedback;
    }
    Ok(out)
}

/// Encrypts an SNMPv3 ScopedPDU using either CBC-DES (RFC 3414 §8.1.1.1) or
/// AES-CFB128 (RFC 3826 / Blumenthal).
pub fn encrypt_snmp_v3_scoped_pdu(
    priv_alg: SnmpV3PrivProtocol,
    key: &[u8],
    engine_boots: i64,
    engine_time: i64,
    salt: &[u8; 8],
    plaintext: &[u8],
) -> Result<Vec<u8>, SnmpError> {
    match priv_alg {
        SnmpV3PrivProtocol::Des => snmp_des_cbc_encrypt(key, salt, plaintext),
        SnmpV3PrivProtocol::Aes128 | SnmpV3PrivProtocol::Aes192 | SnmpV3PrivProtocol::Aes256 => {
            aes_cfb128_encrypt(priv_alg, key, engine_boots, engine_time, salt, plaintext)
        }
    }
}

/// Decrypts an SNMPv3 ScopedPDU using either CBC-DES (RFC 3414 §8.1.1.1) or
/// AES-CFB128 (RFC 3826 / Blumenthal).
pub fn decrypt_snmp_v3_scoped_pdu(
    priv_alg: SnmpV3PrivProtocol,
    key: &[u8],
    engine_boots: i64,
    engine_time: i64,
    priv_params: &[u8],
    ciphertext: &[u8],
) -> Result<Vec<u8>, SnmpError> {
    match priv_alg {
        SnmpV3PrivProtocol::Des => snmp_des_cbc_decrypt(key, priv_params, ciphertext),
        SnmpV3PrivProtocol::Aes128 | SnmpV3PrivProtocol::Aes192 | SnmpV3PrivProtocol::Aes256 => {
            aes_cfb128_decrypt(
                priv_alg,
                key,
                engine_boots,
                engine_time,
                priv_params,
                ciphertext,
            )
        }
    }
}

/// Encodes an SNMPv3 message with optional HMAC authentication and optional DES-CBC / AES-CFB128
/// privacy encryption (`noAuthNoPriv`, `authNoPriv`, or `authPriv`).
#[allow(clippy::too_many_arguments)]
pub fn encode_snmp_v3_priv_pdu_message(
    msg_id: i64,
    engine_id: &[u8],
    engine_boots: i64,
    engine_time: i64,
    user_name: &str,
    context_name: &str,
    auth: Option<(SnmpV3AuthProtocol, &[u8])>,
    privacy: Option<(SnmpV3PrivProtocol, &[u8], [u8; 8])>,
    pdu_tag: u8,
    request_id: i64,
    error_status_or_non_rep: i64,
    error_index_or_max_rep: i64,
    varbinds: &[SnmpVarbind],
) -> Result<Vec<u8>, SnmpError> {
    let auth_len = auth.map_or(0usize, |(alg, _)| alg.digest_len());
    let mut msg_flags: u8 = 0x04; // reportable
    if auth.is_some() {
        msg_flags |= 0x01;
    }
    if privacy.is_some() {
        msg_flags |= 0x02;
    }

    let mut global_data = ber_encode_int(msg_id);
    global_data.extend_from_slice(&ber_encode_int(65507));
    global_data.extend_from_slice(&ber_tlv(0x04, &[msg_flags]));
    global_data.extend_from_slice(&ber_encode_int(3)); // USM = 3
    let global_seq = ber_tlv(0x30, &global_data);

    let placeholder_auth = vec![0u8; auth_len];
    let priv_salt_bytes: &[u8] = match &privacy {
        Some((_, _, salt)) => salt.as_slice(),
        None => &[],
    };
    let priv_params = ber_tlv(0x04, priv_salt_bytes);

    let mut usm_inner = ber_tlv(0x04, engine_id);
    usm_inner.extend_from_slice(&ber_encode_int(engine_boots));
    usm_inner.extend_from_slice(&ber_encode_int(engine_time));
    usm_inner.extend_from_slice(&ber_tlv(0x04, user_name.as_bytes()));
    usm_inner.extend_from_slice(&ber_tlv(0x04, &placeholder_auth));
    usm_inner.extend_from_slice(&priv_params);
    let usm_seq = ber_tlv(0x30, &usm_inner);
    let sec_params = ber_tlv(0x04, &usm_seq);

    let mut pdu_body = ber_encode_int(request_id);
    pdu_body.extend_from_slice(&ber_encode_int(error_status_or_non_rep));
    pdu_body.extend_from_slice(&ber_encode_int(error_index_or_max_rep));
    pdu_body.extend_from_slice(&encode_varbinds(varbinds)?);
    let pdu = ber_tlv(pdu_tag, &pdu_body);

    let mut scoped = ber_tlv(0x04, engine_id);
    scoped.extend_from_slice(&ber_tlv(0x04, context_name.as_bytes()));
    scoped.extend_from_slice(&pdu);
    let scoped_plain = ber_tlv(0x30, &scoped);

    let msg_data = match privacy {
        Some((priv_alg, priv_key, salt)) => {
            let ct = encrypt_snmp_v3_scoped_pdu(
                priv_alg,
                priv_key,
                engine_boots,
                engine_time,
                &salt,
                &scoped_plain,
            )?;
            ber_tlv(0x04, &ct)
        }
        None => scoped_plain,
    };

    let mut msg_body = ber_encode_int(SnmpVersion::V3 as i64);
    msg_body.extend_from_slice(&global_seq);
    msg_body.extend_from_slice(&sec_params);
    msg_body.extend_from_slice(&msg_data);
    let mut full = ber_tlv(0x30, &msg_body);

    if let Some((alg, localized_key)) = auth {
        let digest = compute_snmp_v3_hmac(localized_key, &full, alg)?;
        let auth_end = full.len() - msg_data.len() - priv_params.len();
        full[auth_end - auth_len..auth_end].copy_from_slice(&digest);
    }

    Ok(full)
}

/// Encodes an SNMPv3 message with explicit PDU `error_status/non_repeaters` and
/// `error_index/max_repetitions` fields (used for `GetBulkRequest`).
#[allow(clippy::too_many_arguments)]
pub fn encode_snmp_v3_pdu_message(
    msg_id: i64,
    engine_id: &[u8],
    engine_boots: i64,
    engine_time: i64,
    user_name: &str,
    context_name: &str,
    auth: Option<(SnmpV3AuthProtocol, &[u8])>,
    pdu_tag: u8,
    request_id: i64,
    error_status_or_non_rep: i64,
    error_index_or_max_rep: i64,
    varbinds: &[SnmpVarbind],
) -> Result<Vec<u8>, SnmpError> {
    encode_snmp_v3_priv_pdu_message(
        msg_id,
        engine_id,
        engine_boots,
        engine_time,
        user_name,
        context_name,
        auth,
        None,
        pdu_tag,
        request_id,
        error_status_or_non_rep,
        error_index_or_max_rep,
        varbinds,
    )
}

/// Decodes an SNMP v1, v2c, or v3 BER packet into `SnmpMessage`.
pub fn decode_snmp_message(packet: &[u8]) -> Result<SnmpMessage, SnmpError> {
    decode_snmp_message_with_priv(packet, None)
}

/// Decodes an SNMP v1, v2c, or v3 BER packet, decrypting an SNMPv3 `authPriv` encrypted
/// ScopedPDU when `priv_ctx` is provided.
pub fn decode_snmp_message_with_priv(
    packet: &[u8],
    priv_ctx: Option<(SnmpV3PrivProtocol, &[u8])>,
) -> Result<SnmpMessage, SnmpError> {
    let (top_tag, top_content, _) = ber_read_tlv(packet)?;
    if top_tag != 0x30 {
        return Err(SnmpError::MalformedBer(
            "expected outer SNMP SEQUENCE".to_string(),
        ));
    }
    let (ver_tag, ver_bytes, after_ver) = ber_read_tlv(top_content)?;
    if ver_tag != 0x02 {
        return Err(SnmpError::MalformedBer(
            "expected version INTEGER".to_string(),
        ));
    }
    let ver_num = ber_decode_i64(ver_bytes)?;
    let version = match ver_num {
        0 => SnmpVersion::V1,
        1 => SnmpVersion::V2c,
        3 => SnmpVersion::V3,
        other => {
            return Err(SnmpError::MalformedBer(format!(
                "unsupported SNMP version {other}"
            )));
        }
    };

    if version == SnmpVersion::V3 {
        return decode_snmp_v3_tail(after_ver, priv_ctx);
    }

    let (comm_tag, comm_bytes, after_comm) = ber_read_tlv(after_ver)?;
    if comm_tag != 0x04 {
        return Err(SnmpError::MalformedBer(
            "expected community OCTET STRING".to_string(),
        ));
    }
    let community = String::from_utf8_lossy(comm_bytes).into_owned();
    let (pdu_tag, pdu_content, _) = ber_read_tlv(after_comm)?;
    decode_pdu(version, Some(community), None, pdu_tag, pdu_content)
}

/// Outer SNMPv3 envelope decoded up to the USM header, BEFORE ScopedPDU decryption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnmpV3Envelope<'a> {
    /// Message ID (`msgGlobalData.msgID`).
    pub msg_id: i64,
    /// Security level parsed from `msgFlags`.
    pub security_level: SnmpSecurityLevel,
    /// Authoritative engine ID bytes (`msgAuthoritativeEngineID`).
    pub engine_id: Vec<u8>,
    /// Engine boots counter (`msgAuthoritativeEngineBoots`).
    pub engine_boots: i64,
    /// Engine time counter (`msgAuthoritativeEngineTime`).
    pub engine_time: i64,
    /// USM user name (`msgUserName`).
    pub user_name: String,
    /// Authentication digest bytes (`msgAuthenticationParameters`).
    pub auth_params: Vec<u8>,
    /// Privacy parameters / salt bytes (`msgPrivacyParameters`).
    pub priv_params: Vec<u8>,
    /// Raw `msgData` BER tag (`0x30` plaintext ScopedPDU SEQUENCE, `0x04` encrypted OCTET STRING).
    pub msg_data_tag: u8,
    /// Raw `msgData` BER content bytes.
    pub msg_data_content: &'a [u8],
}

/// Peeks the SNMP protocol version from the outer BER SEQUENCE without decoding the payload.
pub fn peek_snmp_version(packet: &[u8]) -> Result<SnmpVersion, SnmpError> {
    let (top_tag, top_content, _) = ber_read_tlv(packet)?;
    if top_tag != 0x30 {
        return Err(SnmpError::MalformedBer(
            "expected outer SNMP SEQUENCE".to_string(),
        ));
    }
    let (ver_tag, ver_bytes, _) = ber_read_tlv(top_content)?;
    if ver_tag != 0x02 {
        return Err(SnmpError::MalformedBer(
            "expected version INTEGER".to_string(),
        ));
    }
    match ber_decode_i64(ver_bytes)? {
        0 => Ok(SnmpVersion::V1),
        1 => Ok(SnmpVersion::V2c),
        3 => Ok(SnmpVersion::V3),
        other => Err(SnmpError::MalformedBer(format!(
            "unsupported SNMP version {other}"
        ))),
    }
}

/// Decodes an SNMPv3 outer envelope and USM security parameters BEFORE ScopedPDU decryption,
/// allowing callers (such as the trap receiver) to look up user credentials by `user_name` and
/// verify HMAC before decrypting `authPriv` packets.
pub fn decode_snmp_v3_envelope(packet: &[u8]) -> Result<SnmpV3Envelope<'_>, SnmpError> {
    let (top_tag, top_content, _) = ber_read_tlv(packet)?;
    if top_tag != 0x30 {
        return Err(SnmpError::MalformedBer(
            "expected outer SNMP SEQUENCE".to_string(),
        ));
    }
    let (ver_tag, ver_bytes, after_ver) = ber_read_tlv(top_content)?;
    if ver_tag != 0x02 || ber_decode_i64(ver_bytes)? != 3 {
        return Err(SnmpError::MalformedBer(
            "expected SNMPv3 version INTEGER (3)".to_string(),
        ));
    }
    decode_snmp_v3_envelope_tail(after_ver)
}

fn decode_snmp_v3_envelope_tail(after_ver: &[u8]) -> Result<SnmpV3Envelope<'_>, SnmpError> {
    // msgGlobalData SEQUENCE
    let (gd_tag, gd_content, after_gd) = ber_read_tlv(after_ver)?;
    if gd_tag != 0x30 {
        return Err(SnmpError::MalformedBer(
            "expected SNMPv3 msgGlobalData SEQUENCE".to_string(),
        ));
    }
    let (_, id_bytes, r1) = ber_read_tlv(gd_content)?;
    let msg_id = ber_decode_i64(id_bytes)?;
    let (_, _, r2) = ber_read_tlv(r1)?; // msgMaxSize
    let (_, flags_bytes, _) = ber_read_tlv(r2)?;
    let flags = flags_bytes.first().copied().unwrap_or(0);
    let security_level = match (flags & 0x01 != 0, flags & 0x02 != 0) {
        (true, true) => SnmpSecurityLevel::AuthPriv,
        (true, false) => SnmpSecurityLevel::AuthNoPriv,
        _ => SnmpSecurityLevel::NoAuthNoPriv,
    };

    // msgSecurityParameters OCTET STRING wrapping USM SEQUENCE
    let (sp_tag, sp_octets, after_sp) = ber_read_tlv(after_gd)?;
    if sp_tag != 0x04 {
        return Err(SnmpError::MalformedBer(
            "expected msgSecurityParameters OCTET STRING".to_string(),
        ));
    }
    let (usm_tag, usm_content, _) = ber_read_tlv(sp_octets)?;
    if usm_tag != 0x30 {
        return Err(SnmpError::MalformedBer("expected USM SEQUENCE".to_string()));
    }
    let (_, engine_id, u1) = ber_read_tlv(usm_content)?;
    let (_, boots_bytes, u2) = ber_read_tlv(u1)?;
    let (_, time_bytes, u3) = ber_read_tlv(u2)?;
    let (_, user_bytes, u4) = ber_read_tlv(u3)?;
    let (_, auth_params, u5) = ber_read_tlv(u4)?;
    let priv_params = if u5.is_empty() {
        &[][..]
    } else {
        ber_read_tlv(u5).map(|(_, p, _)| p).unwrap_or(&[])
    };

    let engine_boots = ber_decode_i64(boots_bytes)?;
    let engine_time = ber_decode_i64(time_bytes)?;
    let (msg_data_tag, msg_data_content, _) = ber_read_tlv(after_sp)?;

    Ok(SnmpV3Envelope {
        msg_id,
        security_level,
        engine_id: engine_id.to_vec(),
        engine_boots,
        engine_time,
        user_name: String::from_utf8_lossy(user_bytes).into_owned(),
        auth_params: auth_params.to_vec(),
        priv_params: priv_params.to_vec(),
        msg_data_tag,
        msg_data_content,
    })
}

/// Decodes the inner ScopedPDU of a pre-parsed [`SnmpV3Envelope`], decrypting `msgData` when
/// encrypted (`0x04`) using `priv_ctx`.
pub fn decode_snmp_v3_scoped_pdu(
    env: &SnmpV3Envelope<'_>,
    priv_ctx: Option<(SnmpV3PrivProtocol, &[u8])>,
) -> Result<SnmpMessage, SnmpError> {
    let decrypted_buf: Vec<u8>;
    let scoped_content = if env.msg_data_tag == 0x30 {
        env.msg_data_content
    } else if env.msg_data_tag == 0x04 {
        let Some((priv_alg, priv_key)) = priv_ctx else {
            return Err(SnmpError::MalformedBer(
                "encrypted SNMPv3 ScopedPDU requires privacy key decryption".to_string(),
            ));
        };
        decrypted_buf = decrypt_snmp_v3_scoped_pdu(
            priv_alg,
            priv_key,
            env.engine_boots,
            env.engine_time,
            &env.priv_params,
            env.msg_data_content,
        )?;
        let (dec_tag, dec_content, _) = ber_read_tlv(&decrypted_buf)?;
        if dec_tag != 0x30 {
            return Err(SnmpError::MalformedBer(
                "decrypted SNMPv3 ScopedPDU is not a BER SEQUENCE".to_string(),
            ));
        }
        dec_content
    } else {
        return Err(SnmpError::MalformedBer(
            "encrypted SNMPv3 ScopedPDU requires privacy key decryption".to_string(),
        ));
    };

    let (_, ctx_engine, s1) = ber_read_tlv(scoped_content)?;
    let (_, ctx_name_bytes, s2) = ber_read_tlv(s1)?;
    let (pdu_tag, pdu_content, _) = ber_read_tlv(s2)?;

    let v3 = SnmpV3Header {
        msg_id: env.msg_id,
        security_level: env.security_level,
        engine_id: env.engine_id.clone(),
        engine_boots: env.engine_boots,
        engine_time: env.engine_time,
        user_name: env.user_name.clone(),
        auth_params: env.auth_params.clone(),
        context_engine_id: ctx_engine.to_vec(),
        context_name: String::from_utf8_lossy(ctx_name_bytes).into_owned(),
    };

    decode_pdu(SnmpVersion::V3, None, Some(v3), pdu_tag, pdu_content)
}

fn decode_snmp_v3_tail(
    after_ver: &[u8],
    priv_ctx: Option<(SnmpV3PrivProtocol, &[u8])>,
) -> Result<SnmpMessage, SnmpError> {
    let env = decode_snmp_v3_envelope_tail(after_ver)?;
    decode_snmp_v3_scoped_pdu(&env, priv_ctx)
}

/// Maps an RFC 3414 §5 `usmStats` OID to its human-readable counter name.
pub fn usm_stats_name(oid: &str) -> Option<&'static str> {
    let clean = oid.trim().trim_start_matches('.');
    match clean {
        "1.3.6.1.6.3.15.1.1.1" | "1.3.6.1.6.3.15.1.1.1.0" => Some("usmStatsUnsupportedSecLevels"),
        "1.3.6.1.6.3.15.1.1.2" | "1.3.6.1.6.3.15.1.1.2.0" => Some("usmStatsNotInTimeWindows"),
        "1.3.6.1.6.3.15.1.1.3" | "1.3.6.1.6.3.15.1.1.3.0" => Some("usmStatsUnknownUserNames"),
        "1.3.6.1.6.3.15.1.1.4" | "1.3.6.1.6.3.15.1.1.4.0" => Some("usmStatsUnknownEngineIDs"),
        "1.3.6.1.6.3.15.1.1.5" | "1.3.6.1.6.3.15.1.1.5.0" => Some("usmStatsWrongDigests"),
        "1.3.6.1.6.3.15.1.1.6" | "1.3.6.1.6.3.15.1.1.6.0" => Some("usmStatsDecryptionErrors"),
        _ => None,
    }
}

/// Formats an SNMPv3 Report PDU (`0xA8`) into an actionable human-readable error message.
pub fn format_snmp_report_error(msg: &SnmpMessage) -> String {
    for vb in &msg.varbinds {
        if let Some(name) = usm_stats_name(&vb.oid) {
            return format!("SNMPv3 Report PDU: {name} ({})", vb.oid);
        }
    }
    if let Some(first) = msg.varbinds.first() {
        format!(
            "SNMPv3 Report PDU: {} = {}",
            first.oid,
            first.value.to_display_string()
        )
    } else {
        "SNMPv3 Report PDU received from agent".to_string()
    }
}

fn is_not_in_time_windows_report(msg: &SnmpMessage) -> bool {
    msg.pdu_tag == PDU_REPORT
        && msg
            .varbinds
            .iter()
            .any(|vb| usm_stats_name(&vb.oid) == Some("usmStatsNotInTimeWindows"))
}

fn is_unknown_engine_id_report(msg: &SnmpMessage) -> bool {
    msg.pdu_tag == PDU_REPORT
        && msg
            .varbinds
            .iter()
            .any(|vb| usm_stats_name(&vb.oid) == Some("usmStatsUnknownEngineIDs"))
}

fn decode_pdu(
    version: SnmpVersion,
    community: Option<String>,
    v3: Option<SnmpV3Header>,
    pdu_tag: u8,
    pdu_content: &[u8],
) -> Result<SnmpMessage, SnmpError> {
    if pdu_tag == PDU_TRAP_V1 {
        let (_, ent_bytes, r1) = ber_read_tlv(pdu_content)?;
        let enterprise = ber_decode_oid(ent_bytes)?;
        let (_, addr_bytes, r2) = ber_read_tlv(r1)?;
        let agent_addr = if addr_bytes.len() == 4 {
            Ipv4Addr::new(addr_bytes[0], addr_bytes[1], addr_bytes[2], addr_bytes[3])
        } else {
            Ipv4Addr::UNSPECIFIED
        };
        let (_, gen_bytes, r3) = ber_read_tlv(r2)?;
        let generic_trap = ber_decode_i64(gen_bytes)?;
        let (_, spec_bytes, r4) = ber_read_tlv(r3)?;
        let specific_trap = ber_decode_i64(spec_bytes)?;
        let (_, ts_bytes, r5) = ber_read_tlv(r4)?;
        let timestamp = ber_decode_u64(ts_bytes)? as u32;
        let varbinds = decode_varbinds(r5)?;
        return Ok(SnmpMessage {
            version,
            community,
            v3,
            pdu_tag,
            request_id: 0,
            error_status: 0,
            error_index: 0,
            varbinds: varbinds.clone(),
            v1_trap: Some(SnmpV1TrapPdu {
                enterprise,
                agent_addr,
                generic_trap,
                specific_trap,
                timestamp,
                varbinds,
            }),
        });
    }

    let (_, req_id_bytes, r1) = ber_read_tlv(pdu_content)?;
    let (_, err_stat_bytes, r2) = ber_read_tlv(r1)?;
    let (_, err_idx_bytes, r3) = ber_read_tlv(r2)?;
    let varbinds = decode_varbinds(r3)?;
    Ok(SnmpMessage {
        version,
        community,
        v3,
        pdu_tag,
        request_id: ber_decode_i64(req_id_bytes)?,
        error_status: ber_decode_i64(err_stat_bytes)?,
        error_index: ber_decode_i64(err_idx_bytes)?,
        varbinds,
        v1_trap: None,
    })
}

// ---------------------------------------------------------------------------
// System info, IF-MIB interfaces, Table parsing & Async UDP client
// ---------------------------------------------------------------------------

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
            name: format!("if-{if_idx}"),
            alias: None,
            is_operationally_up: false,
            is_administratively_up: false,
            mac_address: None,
            interface_type: None,
            speed_in_bits_per_second: None,
            in_octets: None,
            out_octets: None,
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
                if !s.is_empty() && entry.name == format!("if-{if_idx}") {
                    entry.name = s;
                }
            } // ifDescr
            "1.3.6.1.2.1.31.1.1.1.1" => {
                let s = vb.value.to_display_string();
                if !s.is_empty() {
                    entry.name = s;
                }
            } // ifName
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
            "1.3.6.1.2.1.2.2.1.10" | "1.3.6.1.2.1.31.1.1.1.6" => {
                if let Some(v) = vb.value.as_u64() {
                    entry.in_octets = Some(v);
                }
            }
            "1.3.6.1.2.1.2.2.1.16" | "1.3.6.1.2.1.31.1.1.1.10" => {
                if let Some(v) = vb.value.as_u64() {
                    entry.out_octets = Some(v);
                }
            }
            "1.3.6.1.2.1.2.2.1.13" => entry.in_discards = vb.value.as_u64(),
            "1.3.6.1.2.1.2.2.1.14" => entry.in_errors = vb.value.as_u64(),
            "1.3.6.1.2.1.2.2.1.19" => entry.out_discards = vb.value.as_u64(),
            "1.3.6.1.2.1.2.2.1.20" => entry.out_errors = vb.value.as_u64(),
            _ => {}
        }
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
                    .insert(col.clone(), vb.value.to_json_scalar());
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

/// Executes an SNMP GET poll over UDP against `target` for `oids` and returns `SnmpMonitorResponse`.
pub async fn poll_snmp_get(
    target: SocketAddr,
    version: SnmpVersion,
    community: &str,
    oids: &[String],
    timeout: Duration,
) -> SnmpMonitorResponse {
    let start = Instant::now();
    let varbinds: Vec<SnmpVarbind> = oids
        .iter()
        .map(|oid| SnmpVarbind {
            oid: oid.clone(),
            value: SnmpValue::Null,
        })
        .collect();

    // SNMP request-ids are Integer32; a random one makes forged replies harder to land.
    let request_id = rand::thread_rng().gen_range(1..=i64::from(i32::MAX));
    let packet = match encode_snmp_v1_v2c_message(
        version,
        community,
        PDU_GET_REQUEST,
        request_id,
        0,
        0,
        &varbinds,
    ) {
        Ok(p) => p,
        Err(e) => {
            return SnmpMonitorResponse {
                is_online: false,
                response_time_in_ms: 0.0,
                failure_cause: e.to_string(),
                oid_responses: Vec::new(),
                is_timeout: Some(false),
                probe_attempts: None,
                total_attempts: Some(1),
                ..SnmpMonitorResponse::default()
            };
        }
    };

    let msg = match exchange_snmp_request(target, &packet, request_id, timeout).await {
        Ok(msg) => msg,
        Err((cause, is_timeout)) => return snmp_err_resp(start, cause, is_timeout),
    };
    let elapsed = start.elapsed().as_secs_f64() * 1000.0;
    if msg.pdu_tag == PDU_REPORT {
        return snmp_err_resp(start, format_snmp_report_error(&msg), false);
    }
    if msg.error_status != 0 {
        return snmp_err_resp(
            start,
            format!(
                "SNMP agent returned error-status {} at index {}",
                msg.error_status, msg.error_index
            ),
            false,
        );
    }
    let oid_responses: Vec<SnmpOidResponse> = msg
        .varbinds
        .iter()
        .map(|vb| SnmpOidResponse {
            oid: vb.oid.clone(),
            name: None,
            value: vb.value.to_json_scalar(),
            data_type: vb.value.data_type(),
        })
        .collect();
    let sys = parse_system_info(&msg.varbinds);
    let has_sys = sys.sys_descr.is_some() || sys.sys_name.is_some() || sys.sys_object_id.is_some();
    SnmpMonitorResponse {
        is_online: true,
        response_time_in_ms: elapsed,
        failure_cause: String::new(),
        oid_responses,
        is_timeout: Some(false),
        probe_attempts: None,
        total_attempts: Some(1),
        system_info: if has_sys { Some(sys) } else { None },
        ..SnmpMonitorResponse::default()
    }
}

/// Sends `packet` to `target` and waits up to `timeout` for the reply to `request_id`.
/// As in net-snmp's `Session.onMsg`, a datagram that does not decode and a reply to another
/// request answer nothing, and are passed over; and the reply may come from any address: an
/// agent polled on a virtual or multi-homed address can answer from another.
/// `Err` carries the failure cause and whether it was a timeout.
async fn exchange_snmp_request(
    target: SocketAddr,
    packet: &[u8],
    request_id: i64,
    timeout: Duration,
) -> Result<SnmpMessage, (String, bool)> {
    exchange_snmp_request_with_security(target, packet, request_id, timeout, None, None, None).await
}

async fn exchange_snmp_request_with_security(
    target: SocketAddr,
    packet: &[u8],
    request_id: i64,
    timeout: Duration,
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

    let deadline = tokio::time::Instant::now() + timeout;
    let mut buf = vec![0u8; 65535];
    loop {
        let len = tokio::time::timeout_at(deadline, sock.recv(&mut buf))
            .await
            .map_err(|_| (format!("SNMP poll to {target} timed out"), true))?
            .map_err(udp_failure("recv"))?;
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

/// Maps a UDP socket error during `step` (`bind`, `send`, `recv`) to a poll failure.
fn udp_failure(step: &'static str) -> impl FnOnce(std::io::Error) -> (String, bool) {
    move |e| (format!("UDP {step} failed: {e}"), false)
}

fn snmp_err_resp(start: Instant, cause: String, is_timeout: bool) -> SnmpMonitorResponse {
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

/// SNMPv2 system group OIDs (`1.3.6.1.2.1.1.{1..6}.0`), read in their own best-effort GET.
const SYSTEM_GROUP_OIDS: [&str; 6] = [
    "1.3.6.1.2.1.1.1.0", // sysDescr
    "1.3.6.1.2.1.1.2.0", // sysObjectID
    "1.3.6.1.2.1.1.3.0", // sysUpTime
    "1.3.6.1.2.1.1.4.0", // sysContact
    "1.3.6.1.2.1.1.5.0", // sysName
    "1.3.6.1.2.1.1.6.0", // sysLocation
];

/// SNMPv3/v2c `snmpEngineID.0` scalar — NEVER included in an SNMPv1 GET.
const SNMP_ENGINE_ID_OID: &str = "1.3.6.1.6.3.10.2.1.1.0";

/// Liveness fallback OIDs when `config.oids` is empty (`sysUpTime.0`, then `sysDescr.0`,
/// then the remaining system group scalars).
const LIVENESS_PROBE_OIDS: [&str; 6] = [
    "1.3.6.1.2.1.1.3.0", // sysUpTime
    "1.3.6.1.2.1.1.1.0", // sysDescr
    "1.3.6.1.2.1.1.2.0", // sysObjectID
    "1.3.6.1.2.1.1.5.0", // sysName
    "1.3.6.1.2.1.1.4.0", // sysContact
    "1.3.6.1.2.1.1.6.0", // sysLocation
];

/// Required IF-MIB `ifTable` columns walked per column (12 columns).
const IF_TABLE_COLUMNS: [&str; 12] = [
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
const IF_X_TABLE_COLUMNS: [&str; 5] = [
    "1.3.6.1.2.1.31.1.1.1.1",  // ifName
    "1.3.6.1.2.1.31.1.1.1.6",  // ifHCInOctets
    "1.3.6.1.2.1.31.1.1.1.10", // ifHCOutOctets
    "1.3.6.1.2.1.31.1.1.1.15", // ifHighSpeed
    "1.3.6.1.2.1.31.1.1.1.18", // ifAlias
];

/// Per-column varbind cap for IF-MIB `ifTable` / `ifXTable` walks (supports large chassis switches).
pub const IF_MIB_COLUMN_MAX_ROWS: usize = 16_384;

/// LLDP-MIB `lldpRemTable` columns.
const LLDP_REM_COLUMNS: [&str; 3] = [
    "1.0.8802.1.1.2.1.4.1.1.5", // lldpRemChassisId
    "1.0.8802.1.1.2.1.4.1.1.7", // lldpRemPortId
    "1.0.8802.1.1.2.1.4.1.1.9", // lldpRemSysName
];
/// LLDP-MIB `lldpRemManAddrTable` column (`lldpRemManAddrIfSubtype`).
const LLDP_REM_MAN_ADDR_COL: &str = "1.0.8802.1.1.2.1.4.2.1.3";

/// CISCO-CDP-MIB `cdpCacheTable` columns.
const CDP_CACHE_COLUMNS: [&str; 5] = [
    "1.3.6.1.4.1.9.9.23.1.2.1.1.3", // cdpCacheAddressType
    "1.3.6.1.4.1.9.9.23.1.2.1.1.4", // cdpCacheAddress
    "1.3.6.1.4.1.9.9.23.1.2.1.1.6", // cdpCacheDeviceId
    "1.3.6.1.4.1.9.9.23.1.2.1.1.7", // cdpCacheDevicePort
    "1.3.6.1.4.1.9.9.23.1.2.1.1.8", // cdpCachePlatform
];

/// IP-MIB `ipNetToMediaTable` columns (ARP cache).
const ARP_TABLE_COLUMNS: [&str; 4] = [
    "1.3.6.1.2.1.4.22.1.1", // ipNetToMediaIfIndex
    "1.3.6.1.2.1.4.22.1.2", // ipNetToMediaPhysAddress
    "1.3.6.1.2.1.4.22.1.3", // ipNetToMediaNetAddress
    "1.3.6.1.2.1.4.22.1.4", // ipNetToMediaType
];

/// Q-BRIDGE-MIB `dot1qTpFdbTable` columns.
const QBRIDGE_FDB_COLUMNS: [&str; 2] = [
    "1.3.6.1.2.1.17.7.1.2.2.1.2", // dot1qTpFdbPort
    "1.3.6.1.2.1.17.7.1.2.2.1.3", // dot1qTpFdbStatus
];

/// BRIDGE-MIB `dot1dTpFdbTable` columns (fallback when Q-BRIDGE yields nothing).
const BRIDGE_FDB_COLUMNS: [&str; 3] = [
    "1.3.6.1.2.1.17.4.3.1.1", // dot1dTpFdbAddress
    "1.3.6.1.2.1.17.4.3.1.2", // dot1dTpFdbPort
    "1.3.6.1.2.1.17.4.3.1.3", // dot1dTpFdbStatus
];

/// BRIDGE-MIB `dot1dBasePortIfIndex` column.
const DOT1D_BASE_PORT_IF_INDEX_COL: &str = "1.3.6.1.2.1.17.1.4.1.2";

/// Per-column caps for topology and endpoint walks.
const MAX_NEIGHBOR_WALK_ROWS: usize = 4_096;
const MAX_ARP_WALK_ROWS: usize = 10_000;
const MAX_FDB_WALK_ROWS: usize = 10_000;
const MAX_BASE_PORT_WALK_ROWS: usize = 4_096;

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
    /// Maximum rows returned before truncating (`default: 200`).
    #[serde(default = "default_table_max_rows")]
    pub max_rows: usize,
}

fn default_table_max_rows() -> usize {
    200
}

/// SNMPv3 authentication settings parsed from `MonitorStepSnmpMonitor.snmpV3Auth`.
#[derive(Debug, Clone, PartialEq, Eq)]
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

/// Full SNMP polling specification matching `MonitorStepSnmpMonitor`.
#[derive(Debug, Clone, PartialEq, Eq)]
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
            .unwrap_or(5_000);
        let retries = value
            .get("retries")
            .and_then(Value::as_u64)
            .and_then(|r| u32::try_from(r).ok())
            .unwrap_or(2);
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
                        let column_oids = item
                            .get("columnOids")
                            .and_then(Value::as_array)
                            .map(|cols| {
                                cols.iter()
                                    .filter_map(Value::as_str)
                                    .map(|s| s.trim().trim_start_matches('.').to_string())
                                    .filter(|s| !s.is_empty())
                                    .collect()
                            })
                            .unwrap_or_default();
                        let max_rows = item
                            .get("maxRows")
                            .and_then(Value::as_u64)
                            .and_then(|n| usize::try_from(n).ok())
                            .filter(|&n| n > 0)
                            .unwrap_or(200);
                        Some(SnmpPollTable {
                            key,
                            column_oids,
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

fn parse_snmp_version(raw: Option<&str>) -> SnmpVersion {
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

#[derive(Debug, Clone)]
pub(crate) struct SnmpSession {
    target: SocketAddr,
    version: SnmpVersion,
    community: String,
    v3_auth: Option<SnmpV3PollAuth>,
    v3_engine_id: Vec<u8>,
    v3_engine_boots: i64,
    v3_engine_time: i64,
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
                    &self.v3_engine_id,
                    self.v3_engine_boots,
                    self.v3_engine_time,
                    &auth_cfg.username,
                    &auth_cfg.context_name,
                    auth_ref,
                    priv_ref,
                    pdu_tag,
                    request_id,
                    non_rep_or_err,
                    max_rep_or_idx,
                    varbinds,
                )
            }
        }
    }

    async fn discover_v3_engine_if_needed(&mut self, timeout: Duration) {
        if self.version != SnmpVersion::V3 || !self.v3_engine_id.is_empty() {
            return;
        }
        // RFC 3414 §4: discover authoritative engine ID for ALL SNMPv3 security levels,
        // including noAuthNoPriv.
        let req_id = rand::thread_rng().gen_range(1..=i64::from(i32::MAX));
        if let Ok(probe_pkt) = encode_snmp_v3_pdu_message(
            req_id,
            &[],
            0,
            0,
            "",
            "",
            None,
            PDU_GET_REQUEST,
            req_id,
            0,
            0,
            &[],
        ) {
            if let Ok(report) = exchange_snmp_request_with_security(
                self.target,
                &probe_pkt,
                req_id,
                timeout,
                None,
                None,
                None,
            )
            .await
            {
                if let Some(ref v3) = report.v3 {
                    if !v3.engine_id.is_empty() {
                        self.v3_engine_id = v3.engine_id.clone();
                        self.v3_engine_boots = v3.engine_boots;
                        self.v3_engine_time = v3.engine_time;
                    }
                }
            }
        }
    }

    async fn exchange(
        &mut self,
        pdu_tag: u8,
        non_rep: i64,
        max_rep: i64,
        oids: &[String],
        timeout: Duration,
    ) -> Result<SnmpMessage, (String, bool)> {
        self.discover_v3_engine_if_needed(timeout).await;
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
                timeout,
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

    pub(crate) async fn get_scalars(
        &mut self,
        oids: &[String],
        timeout: Duration,
    ) -> Result<Vec<SnmpVarbind>, (String, bool)> {
        let reply = self.exchange(PDU_GET_REQUEST, 0, 0, oids, timeout).await?;
        if reply.error_status != 0 {
            return Err((
                format!("SNMP agent returned error status {}", reply.error_status),
                false,
            ));
        }
        Ok(reply
            .varbinds
            .into_iter()
            .filter(|vb| {
                !matches!(
                    vb.value,
                    SnmpValue::NoSuchObject | SnmpValue::NoSuchInstance | SnmpValue::EndOfMibView
                )
            })
            .collect())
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

    async fn walk_subtree_with_truncation(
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
                if self.version == SnmpVersion::V1 && reply.error_status == 2 {
                    break;
                }
                return Err((
                    format!(
                        "SNMP agent returned error-status {} at index {}",
                        reply.error_status, reply.error_index
                    ),
                    false,
                ));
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

fn is_non_retryable_snmp_error(cause: &str) -> bool {
    cause.contains("SNMPv3 Report PDU")
        || cause.contains("HMAC verification failed")
        || cause.contains("decryption failed")
        || cause.contains("replied without authentication")
        || cause.contains("replied without privacy")
}

/// Reads the 6-OID SNMPv2 system group (`1.3.6.1.2.1.1.{1..6}.0`) best-effort, falling back to
/// individual per-OID GETs for SNMPv1 when `noSuchName` (error-status 2) is returned.
async fn read_system_group_best_effort(
    session: &mut SnmpSession,
    timeout: Duration,
) -> Vec<SnmpVarbind> {
    let sys_oids: Vec<String> = SYSTEM_GROUP_OIDS.iter().map(|s| (*s).to_string()).collect();
    match session
        .exchange(PDU_GET_REQUEST, 0, 0, &sys_oids, timeout)
        .await
    {
        Ok(msg) if msg.pdu_tag != PDU_REPORT && msg.error_status == 0 => msg.varbinds,
        Ok(msg)
            if session.version == SnmpVersion::V1
                && msg.pdu_tag != PDU_REPORT
                && msg.error_status == 2 =>
        {
            let mut out = Vec::new();
            for oid in &sys_oids {
                if let Ok(single) = session
                    .exchange(PDU_GET_REQUEST, 0, 0, std::slice::from_ref(oid), timeout)
                    .await
                {
                    if single.pdu_tag != PDU_REPORT && single.error_status == 0 {
                        out.extend(single.varbinds);
                    }
                }
            }
            out
        }
        Ok(_) | Err(_) => Vec::new(),
    }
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

    let chunk_size = config.get_chunk_size.max(1);
    let max_attempts = config.retries.saturating_add(1).max(1);
    let mut attempts: Vec<ProbeAttempt> = Vec::with_capacity(max_attempts as usize);
    let mut last_error: Option<(String, bool)> = None;
    let mut get_varbinds: Option<Vec<SnmpVarbind>> = None;

    for attempt_idx in 1..=max_attempts {
        let attempt_start = Instant::now();
        let attempted_at = Utc::now();
        let mut combined_varbinds: Vec<SnmpVarbind> = Vec::with_capacity(query_oids.len());
        let mut chunk_err: Option<(String, bool, bool)> = None;

        if !query_oids.is_empty() {
            // Poll ONLY the user's configured OIDs — never combine system OIDs here!
            for oid_chunk in query_oids.chunks(chunk_size) {
                match session
                    .exchange(PDU_GET_REQUEST, 0, 0, oid_chunk, config.timeout)
                    .await
                {
                    Ok(msg) if msg.pdu_tag == PDU_REPORT => {
                        chunk_err = Some((format_snmp_report_error(&msg), false, true));
                        break;
                    }
                    Ok(msg) if msg.error_status == 0 => {
                        combined_varbinds.extend(msg.varbinds);
                    }
                    Ok(msg) => {
                        let cause = format!(
                            "SNMP agent returned error-status {} at index {}",
                            msg.error_status, msg.error_index
                        );
                        chunk_err = Some((cause, false, true));
                        break;
                    }
                    Err((cause, is_timeout)) => {
                        let non_retry = !is_timeout && is_non_retryable_snmp_error(&cause);
                        chunk_err = Some((cause, is_timeout, non_retry));
                        break;
                    }
                }
            }
        } else {
            // Empty config.oids: probe liveness with sysUpTime.0, falling back to sysDescr.0
            // and the remaining system group scalars on noSuchName (SNMPv1 devices).
            let mut liveness_ok = false;
            for probe_oid in LIVENESS_PROBE_OIDS {
                let probe_owned = probe_oid.to_string();
                match session
                    .exchange(
                        PDU_GET_REQUEST,
                        0,
                        0,
                        std::slice::from_ref(&probe_owned),
                        config.timeout,
                    )
                    .await
                {
                    Ok(msg) if msg.pdu_tag == PDU_REPORT => {
                        chunk_err = Some((format_snmp_report_error(&msg), false, true));
                        break;
                    }
                    Ok(msg) if msg.error_status == 0 => {
                        combined_varbinds.extend(msg.varbinds);
                        liveness_ok = true;
                        break;
                    }
                    Ok(msg) if msg.error_status == 2 => {
                        // noSuchName on this scalar — try the next fallback scalar.
                        chunk_err = Some((
                            format!(
                                "SNMP agent returned error-status {} at index {}",
                                msg.error_status, msg.error_index
                            ),
                            false,
                            true,
                        ));
                    }
                    Ok(msg) => {
                        chunk_err = Some((
                            format!(
                                "SNMP agent returned error-status {} at index {}",
                                msg.error_status, msg.error_index
                            ),
                            false,
                            true,
                        ));
                        break;
                    }
                    Err((cause, is_timeout)) => {
                        let non_retry = !is_timeout && is_non_retryable_snmp_error(&cause);
                        chunk_err = Some((cause, is_timeout, non_retry));
                        break;
                    }
                }
            }
            if liveness_ok {
                chunk_err = None;
            }
        }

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

    // Best-effort system group read (separate GET so missing scalars never mark device offline),
    // plus separate best-effort snmpEngineID read for v2c/v3 ONLY (never in an SNMPv1 GET).
    let mut sys_varbinds = varbinds.clone();
    if config.read_system_info {
        let mut group_vbs = read_system_group_best_effort(&mut session, config.timeout).await;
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
    let has_sys = sys.sys_descr.is_some()
        || sys.sys_name.is_some()
        || sys.sys_object_id.is_some()
        || sys.sys_contact.is_some()
        || sys.sys_location.is_some()
        || sys.sys_up_time_seconds.is_some()
        || sys.snmp_engine_id.is_some();

    let requested_set: Vec<String> = config
        .oids
        .iter()
        .map(|o| o.oid.trim().trim_start_matches('.').to_string())
        .collect();
    let oid_responses: Vec<SnmpOidResponse> = varbinds
        .iter()
        .filter(|vb| requested_set.is_empty() || requested_set.contains(&vb.oid))
        .map(|vb| SnmpOidResponse {
            oid: vb.oid.clone(),
            name: name_by_oid.get(&vb.oid).cloned(),
            value: vb.value.to_json_scalar(),
            data_type: vb.value.data_type(),
        })
        .collect();

    // Cross-poll SNMP inventory cache (`SnmpInventoryCache`, #12307/#13954): caches static
    // ENTITY-MIB chassis info for 60 minutes, automatically invalidated on sysUpTime reboot or
    // sysObjectID/sysName/sysDescr identity change.
    let (entity_info, cached_ent_vbs) = if let Some(ref cache_key) = config.inventory_cache_key {
        let sys_opt = has_sys.then_some(&sys);
        if let Some(cached) =
            GLOBAL_SNMP_INVENTORY_CACHE.get_valid(cache_key, sys_opt, Instant::now())
        {
            (cached.entity_info, cached.entity_varbinds)
        } else {
            let mut ent_vbs = Vec::new();
            for col in ENT_PHYSICAL_WALK_COLUMNS {
                if let Ok(mut vbs) = session.walk_subtree(col, 2048, config.timeout, 25).await {
                    ent_vbs.append(&mut vbs);
                }
            }
            let parsed_entity = parse_chassis_entity_info(&ent_vbs);
            if has_sys {
                GLOBAL_SNMP_INVENTORY_CACHE.record(
                    cache_key,
                    &sys,
                    parsed_entity.clone(),
                    ent_vbs.clone(),
                    Instant::now(),
                );
            }
            (parsed_entity, ent_vbs)
        }
    } else {
        (None, Vec::new())
    };

    // Optional IF-MIB per-column interface walk (+ Fibre Channel port enrichment, LLDP & CDP).
    let (mut interfaces, interface_walk_failure) = if config.monitor_interfaces {
        walk_if_mib_interfaces(&mut session, config.timeout).await
    } else {
        (None, None)
    };

    // Enrich Fibre Channel interfaces (`ifType == 56`) from Cisco CISCO-FC-FE-MIB or
    // Brocade SW-MIB + FCMGMT-MIB.
    if let Some(ref mut ifaces) = interfaces {
        let has_fc = ifaces
            .iter()
            .any(|i| i.interface_type == Some(FIBRE_CHANNEL_IF_TYPE));
        if has_fc {
            let fc_ports = walk_fibre_channel_ports(
                &mut session,
                sys.sys_object_id.as_deref(),
                ifaces,
                config.timeout,
            )
            .await;
            for iface in ifaces.iter_mut() {
                if let Some(fc) = fc_ports.get(&iface.interface_index) {
                    iface.fibre_channel = Some(fc.clone());
                }
            }
        }
    }

    // Best-effort LLDP and CDP neighbor walks alongside interface monitoring.
    let (lldp_neighbors, cdp_neighbors) = if config.monitor_interfaces {
        let lldp = walk_lldp_neighbors(&mut session, config.timeout).await;
        let cdp = walk_cdp_neighbors(&mut session, config.timeout).await;
        (lldp, cdp)
    } else {
        (None, None)
    };

    // Best-effort ARP and FDB endpoint walks when `collect_endpoints` is enabled.
    let (arp_entries, fdb_entries) = if config.collect_endpoints {
        let arp = walk_arp_entries(&mut session, config.timeout).await;
        let fdb = walk_fdb_entries(&mut session, config.timeout).await;
        (arp, fdb)
    } else {
        (None, None)
    };

    // Opt-in optical transceiver DOM collection (`collectTransceivers`).
    let (transceivers, transceiver_source, transceiver_walk_failure) =
        if config.collect_transceivers {
            let ifaces_slice = interfaces.as_deref().unwrap_or(&[]);
            walk_optical_transceivers(
                &mut session,
                sys.sys_object_id.as_deref(),
                ifaces_slice,
                &cached_ent_vbs,
                config.timeout,
            )
            .await
        } else {
            (None, None, None)
        };

    // Optional generic SNMP table walks.
    let table_results = if config.tables.is_empty() {
        None
    } else {
        let mut results = Vec::with_capacity(config.tables.len());
        for table in &config.tables {
            let mut table_vbs = Vec::new();
            let mut failure = None;
            let per_col_limit = table.max_rows.saturating_add(1);
            for col in &table.column_oids {
                match session
                    .walk_subtree(col, per_col_limit, config.timeout, 25)
                    .await
                {
                    Ok(mut vbs) => table_vbs.append(&mut vbs),
                    Err((cause, _)) => {
                        failure = Some(cause);
                        break;
                    }
                }
            }
            let mut assembled =
                assemble_snmp_table(&table.key, &table.column_oids, &table_vbs, table.max_rows);
            assembled.failure_cause = failure;
            results.push(assembled);
        }
        Some(results)
    };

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

/// Walks the 12 required `ifTable` columns and 5 optional `ifXTable` columns individually so
/// large chassis switches do not lose counters/status under a shared subtree varbind cap.
async fn walk_if_mib_interfaces(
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

fn normalize_ipv4_str(raw: &str) -> Option<String> {
    let ip: Ipv4Addr = raw.trim().parse().ok()?;
    if ip.is_unspecified() {
        return None;
    }
    Some(ip.to_string())
}

fn snmp_value_to_ipv4(val: &SnmpValue) -> Option<String> {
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

fn snmp_value_to_six_octet_mac(val: &SnmpValue) -> Option<String> {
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

fn mac_from_decimal_parts(parts: &[&str]) -> Option<String> {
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

fn ipv4_from_decimal_parts(parts: &[&str]) -> Option<String> {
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

fn clean_display_string(val: &SnmpValue) -> Option<String> {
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

fn lldp_join_key(row_index: &str) -> Option<String> {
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

async fn walk_lldp_neighbors(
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

async fn walk_cdp_neighbors(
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

async fn walk_arp_entries(session: &mut SnmpSession, timeout: Duration) -> Option<Vec<ArpEntry>> {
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

async fn walk_fdb_entries(session: &mut SnmpSession, timeout: Duration) -> Option<Vec<FdbEntry>> {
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
struct InventoryCacheInner {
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

/// `entPhysicalTable` columns needed for chassis identity and optical transceiver correlation.
const ENT_PHYSICAL_WALK_COLUMNS: [&str; 8] = [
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
struct EntPhysicalRow {
    descr: Option<String>,
    contained_in: Option<u32>,
    class: Option<u32>,
    name: Option<String>,
    hw_rev: Option<String>,
    serial: Option<String>,
    mfg: Option<String>,
    model: Option<String>,
}

fn parse_ent_physical_rows(varbinds: &[SnmpVarbind]) -> BTreeMap<u32, EntPhysicalRow> {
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
fn parse_chassis_entity_info(varbinds: &[SnmpVarbind]) -> Option<Value> {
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

const CISCO_FC_IF_COLUMNS: [&str; 3] = [
    "1.3.6.1.4.1.9.9.289.1.1.2.1.3", // fcIfOperMode
    "1.3.6.1.4.1.9.9.289.1.1.2.1.7", // fcIfOperStatusCause
    "1.3.6.1.4.1.9.9.289.1.1.2.1.8", // fcIfOperStatusCauseDescr
];

const CISCO_FC_IF_ERROR_COLUMNS: [&str; 10] = [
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

const BROCADE_SW_FC_PORT_COLUMNS: [&str; 10] = [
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

const FCMGMT_PORT_STAT_COLUMNS: [&str; 7] = [
    "1.3.6.1.3.94.4.5.1.8",  // bbCreditZero
    "1.3.6.1.3.94.4.5.1.28", // class3Discards
    "1.3.6.1.3.94.4.5.1.39", // linkFailures
    "1.3.6.1.3.94.4.5.1.40", // invalidCrc
    "1.3.6.1.3.94.4.5.1.41", // invalidTxWords
    "1.3.6.1.3.94.4.5.1.43", // lossOfSignal
    "1.3.6.1.3.94.4.5.1.44", // lossOfSync
];

fn parse_octet_or_u64_counter(value: &SnmpValue) -> Option<u64> {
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

async fn walk_fibre_channel_ports(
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

const JUNIPER_DOM_COLUMNS: [&str; 12] = [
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

const CISCO_ENT_SENSOR_VALUE_COLUMNS: [&str; 5] = [
    "1.3.6.1.4.1.9.9.91.1.1.1.1.1", // type
    "1.3.6.1.4.1.9.9.91.1.1.1.1.2", // scale
    "1.3.6.1.4.1.9.9.91.1.1.1.1.3", // precision
    "1.3.6.1.4.1.9.9.91.1.1.1.1.4", // value
    "1.3.6.1.4.1.9.9.91.1.1.1.1.5", // status
];

const CISCO_ENT_SENSOR_THRESHOLD_COLUMNS: [&str; 3] = [
    "1.3.6.1.4.1.9.9.91.1.2.1.1.2", // severity (10=minor, 20=major, 30=critical)
    "1.3.6.1.4.1.9.9.91.1.2.1.1.3", // relation (1=<, 2=<=, 3=>, 4=>=)
    "1.3.6.1.4.1.9.9.91.1.2.1.1.4", // value
];

const ENT_PHY_SENSOR_COLUMNS: [&str; 5] = [
    "1.3.6.1.2.1.99.1.1.1.1", // type
    "1.3.6.1.2.1.99.1.1.1.2", // scale
    "1.3.6.1.2.1.99.1.1.1.3", // precision
    "1.3.6.1.2.1.99.1.1.1.4", // value
    "1.3.6.1.2.1.99.1.1.1.5", // status
];

const ENT_ALIAS_MAPPING_COL: &str = "1.3.6.1.2.1.47.1.3.2.1.2";

fn snmp_signed_i64(value: &SnmpValue) -> Option<i64> {
    match value {
        SnmpValue::Integer(v) => Some(*v),
        SnmpValue::Gauge32(v) | SnmpValue::Counter32(v) | SnmpValue::TimeTicks(v) => {
            Some(i64::from(*v))
        }
        SnmpValue::Counter64(v) => i64::try_from(*v).ok(),
        _ => None,
    }
}

fn entity_sensor_scale_factor(scale: u32) -> f64 {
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

fn entity_sensor_scaled_value(raw: i64, scale: u32, precision: u32) -> f64 {
    (raw as f64) * entity_sensor_scale_factor(scale) / 10f64.powi(precision as i32)
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn watts_to_dbm(watts: f64) -> Option<f64> {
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

async fn walk_optical_transceivers(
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

fn default_walk_max_oids() -> usize {
    SNMP_WALK_DEFAULT_MAX_OIDS
}
fn default_walk_time_budget_ms() -> u64 {
    SNMP_WALK_DEFAULT_TIME_BUDGET_MS
}
fn default_walk_request_timeout_ms() -> u64 {
    SNMP_WALK_DEFAULT_REQUEST_TIMEOUT_MS
}
fn default_walk_max_repetitions() -> u32 {
    SNMP_WALK_DEFAULT_MAX_REPETITIONS
}
fn default_walk_pause_ms() -> u64 {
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

/// Executes a bounded SNMP subtree walk matching `SnmpMonitor.walkOidTree`.
pub async fn walk_oid_tree(config: &SnmpPollConfig, req: &SnmpWalkRequest) -> SnmpWalkResult {
    let start = Instant::now();
    let root_oid = req.root_oid.trim().trim_start_matches('.').to_string();
    let after_oid = req
        .after_oid
        .as_deref()
        .map(|s| s.trim().trim_start_matches('.').to_string())
        .filter(|s| !s.is_empty());
    let snmp_version = Some(config.version_str().to_string());

    if ber_encode_oid(&root_oid).is_err() {
        return SnmpWalkResult {
            root_oid,
            after_oid,
            rows: Vec::new(),
            stop_reason: "failed".to_string(),
            next_oid: None,
            failure: Some(SnmpWalkFailure {
                kind: "configuration".to_string(),
                authentication_reason: None,
                message: format!("Invalid root OID '{}'", req.root_oid),
            }),
            snmp_version,
            request_count: 0,
            duration_in_ms: start.elapsed().as_millis() as u64,
        };
    }

    let req_timeout = Duration::from_millis(req.request_timeout_in_ms.max(100));
    let target = match resolve_snmp_target(&config.hostname, config.port, req_timeout).await {
        Ok(addr) => addr,
        Err((cause, is_timeout)) => {
            return SnmpWalkResult {
                root_oid,
                after_oid,
                rows: Vec::new(),
                stop_reason: "failed".to_string(),
                next_oid: None,
                failure: Some(SnmpWalkFailure {
                    kind: if is_timeout {
                        "timeout".to_string()
                    } else {
                        "unreachable".to_string()
                    },
                    authentication_reason: None,
                    message: cause,
                }),
                snmp_version,
                request_count: 0,
                duration_in_ms: start.elapsed().as_millis() as u64,
            };
        }
    };

    let mut session = match SnmpSession::from_config(target, config) {
        Ok(s) => s,
        Err(cause) => {
            return SnmpWalkResult {
                root_oid,
                after_oid,
                rows: Vec::new(),
                stop_reason: "failed".to_string(),
                next_oid: None,
                failure: Some(SnmpWalkFailure {
                    kind: "configuration".to_string(),
                    authentication_reason: None,
                    message: cause,
                }),
                snmp_version,
                request_count: 0,
                duration_in_ms: start.elapsed().as_millis() as u64,
            };
        }
    };

    let max_oids = req.max_oids.max(1);
    let budget = Duration::from_millis(req.time_budget_in_ms.max(100));
    let pause = Duration::from_millis(req.pause_between_requests_in_ms);
    let max_rep = i64::from(req.max_repetitions.max(1));

    let mut cursor = after_oid.clone().unwrap_or_else(|| root_oid.clone());
    let mut rows: Vec<SnmpWalkRow> = Vec::new();
    let mut request_count = 0u32;

    loop {
        if start.elapsed() >= budget {
            let next_oid = rows.last().map(|r| r.oid.clone());
            return SnmpWalkResult {
                root_oid,
                after_oid,
                rows,
                stop_reason: "timeLimit".to_string(),
                next_oid,
                failure: None,
                snmp_version,
                request_count,
                duration_in_ms: start.elapsed().as_millis() as u64,
            };
        }
        if rows.len() >= max_oids {
            let next_oid = rows.last().map(|r| r.oid.clone());
            return SnmpWalkResult {
                root_oid,
                after_oid,
                rows,
                stop_reason: "oidLimit".to_string(),
                next_oid,
                failure: None,
                snmp_version,
                request_count,
                duration_in_ms: start.elapsed().as_millis() as u64,
            };
        }

        if request_count > 0 && !pause.is_zero() {
            tokio::time::sleep(pause).await;
        }
        request_count = request_count.saturating_add(1);

        let remaining_budget = budget.saturating_sub(start.elapsed());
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
                let next_oid = rows.last().map(|r| r.oid.clone());
                let (kind, auth_reason) = if is_timeout {
                    ("timeout", None)
                } else if is_non_retryable_snmp_error(&cause) {
                    let reason = if cause.contains("usmStatsUnknownUserNames") {
                        Some("unknownUser".to_string())
                    } else if cause.contains("usmStatsWrongDigests")
                        || cause.contains("HMAC verification failed")
                    {
                        Some("wrongDigest".to_string())
                    } else if cause.contains("usmStatsDecryptionErrors")
                        || cause.contains("decryption failed")
                    {
                        Some("decryptionError".to_string())
                    } else if cause.contains("usmStatsUnsupportedSecLevels") {
                        Some("unsupportedSecurityLevel".to_string())
                    } else if cause.contains("usmStatsNotInTimeWindows") {
                        Some("notInTimeWindow".to_string())
                    } else {
                        None
                    };
                    ("authentication", reason)
                } else {
                    ("unreachable", None)
                };
                return SnmpWalkResult {
                    root_oid,
                    after_oid,
                    rows,
                    stop_reason: "failed".to_string(),
                    next_oid,
                    failure: Some(SnmpWalkFailure {
                        kind: kind.to_string(),
                        authentication_reason: auth_reason,
                        message: cause,
                    }),
                    snmp_version,
                    request_count,
                    duration_in_ms: start.elapsed().as_millis() as u64,
                };
            }
        };

        if reply.pdu_tag == PDU_REPORT {
            let next_oid = rows.last().map(|r| r.oid.clone());
            return SnmpWalkResult {
                root_oid,
                after_oid,
                rows,
                stop_reason: "failed".to_string(),
                next_oid,
                failure: Some(SnmpWalkFailure {
                    kind: "authentication".to_string(),
                    authentication_reason: None,
                    message: format_snmp_report_error(&reply),
                }),
                snmp_version,
                request_count,
                duration_in_ms: start.elapsed().as_millis() as u64,
            };
        }

        if reply.error_status != 0 {
            if session.version == SnmpVersion::V1 && reply.error_status == 2 {
                return SnmpWalkResult {
                    root_oid,
                    after_oid,
                    rows,
                    stop_reason: "complete".to_string(),
                    next_oid: None,
                    failure: None,
                    snmp_version,
                    request_count,
                    duration_in_ms: start.elapsed().as_millis() as u64,
                };
            }
            let next_oid = rows.last().map(|r| r.oid.clone());
            let (kind, auth_reason) = if reply.error_status == 16 {
                ("authentication", Some("accessDenied".to_string()))
            } else {
                ("agentError", None)
            };
            return SnmpWalkResult {
                root_oid,
                after_oid,
                rows,
                stop_reason: "failed".to_string(),
                next_oid,
                failure: Some(SnmpWalkFailure {
                    kind: kind.to_string(),
                    authentication_reason: auth_reason,
                    message: format!(
                        "SNMP agent returned error-status {} at index {}",
                        reply.error_status, reply.error_index
                    ),
                }),
                snmp_version,
                request_count,
                duration_in_ms: start.elapsed().as_millis() as u64,
            };
        }

        if reply.varbinds.is_empty() {
            return SnmpWalkResult {
                root_oid,
                after_oid,
                rows,
                stop_reason: "complete".to_string(),
                next_oid: None,
                failure: None,
                snmp_version,
                request_count,
                duration_in_ms: start.elapsed().as_millis() as u64,
            };
        }

        for vb in reply.varbinds {
            if matches!(vb.value, SnmpValue::EndOfMibView) || !oid_is_under(&vb.oid, &root_oid) {
                return SnmpWalkResult {
                    root_oid,
                    after_oid,
                    rows,
                    stop_reason: "complete".to_string(),
                    next_oid: None,
                    failure: None,
                    snmp_version,
                    request_count,
                    duration_in_ms: start.elapsed().as_millis() as u64,
                };
            }
            if compare_oid_str(&vb.oid, &cursor) != Ordering::Greater {
                let next_oid = rows.last().map(|r| r.oid.clone());
                return SnmpWalkResult {
                    root_oid,
                    after_oid,
                    rows,
                    stop_reason: "failed".to_string(),
                    next_oid,
                    failure: Some(SnmpWalkFailure {
                        kind: "agentError".to_string(),
                        authentication_reason: None,
                        message: format!(
                            "SNMP agent returned non-increasing OID {} after {}",
                            vb.oid, cursor
                        ),
                    }),
                    snmp_version,
                    request_count,
                    duration_in_ms: start.elapsed().as_millis() as u64,
                };
            }
            cursor = vb.oid.clone();
            rows.push(format_walk_row(&vb));
            if rows.len() >= max_oids {
                let next_oid = rows.last().map(|r| r.oid.clone());
                return SnmpWalkResult {
                    root_oid,
                    after_oid,
                    rows,
                    stop_reason: "oidLimit".to_string(),
                    next_oid,
                    failure: None,
                    snmp_version,
                    request_count,
                    duration_in_ms: start.elapsed().as_millis() as u64,
                };
            }
        }
    }
}

fn format_walk_row(vb: &SnmpVarbind) -> SnmpWalkRow {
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

fn truncate_walk_value(text: &str) -> (String, Option<bool>) {
    if text.chars().count() <= SNMP_WALK_MAX_VALUE_LENGTH {
        (text.to_string(), None)
    } else {
        (
            text.chars().take(SNMP_WALK_MAX_VALUE_LENGTH).collect(),
            Some(true),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::joined;
    use serde_json::json;
    use std::sync::atomic::{AtomicBool, Ordering as AtomicOrdering};
    use std::sync::Arc;
    use tokio::task::JoinHandle;

    type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

    const SYS_DESCR: &str = "1.3.6.1.2.1.1.1.0";

    fn vb(oid: &str, value: SnmpValue) -> SnmpVarbind {
        SnmpVarbind {
            oid: oid.to_string(),
            value,
        }
    }

    // -- BER primitives ----------------------------------------------------------------------

    #[test]
    fn ber_lengths_use_the_short_and_long_forms() -> TestResult {
        for (len, header) in [
            (0usize, &[0x04, 0x00][..]),
            (127, &[0x04, 0x7f]),
            (128, &[0x04, 0x81, 0x80]),
            (255, &[0x04, 0x81, 0xff]),
            (256, &[0x04, 0x82, 0x01, 0x00]),
            (65_535, &[0x04, 0x82, 0xff, 0xff]),
            (65_536, &[0x04, 0x84, 0x00, 0x01, 0x00, 0x00]),
        ] {
            let encoded = ber_tlv(0x04, &vec![0x5a; len]);
            assert_eq!(&encoded[..header.len()], header, "length {len}");
            let (tag, value, rest) = ber_read_tlv(&encoded)?;
            assert_eq!((tag, value.len(), rest.len()), (0x04, len, 0));
        }
        Ok(())
    }

    #[test]
    fn malformed_ber_elements_are_rejected() {
        for malformed in [
            &[][..],
            &[0x30],                         // no length
            &[0x30, 0x80],                   // indefinite length
            &[0x30, 0x85, 0, 0, 0, 0, 1, 0], // more than 4 length octets
            &[0x30, 0x82, 0x01],             // truncated length
            &[0x30, 0x05, 0x01],             // value past the packet
        ] {
            assert!(ber_read_tlv(malformed).is_err(), "{malformed:02x?}");
        }
        assert!(ber_decode_i64(&[]).is_err());
        assert!(ber_decode_i64(&[0; 9]).is_err());
        assert!(ber_decode_u64(&[]).is_err());
        assert!(ber_decode_u64(&[0; 10]).is_err());
    }

    #[test]
    fn integers_use_minimal_twos_complement() -> TestResult {
        for (value, encoded) in [
            (0i64, vec![0x02, 0x01, 0x00]),
            (127, vec![0x02, 0x01, 0x7f]),
            (128, vec![0x02, 0x02, 0x00, 0x80]),
            (-1, vec![0x02, 0x01, 0xff]),
            (-129, vec![0x02, 0x02, 0xff, 0x7f]),
            (i64::MIN, [vec![0x02, 0x08, 0x80], vec![0; 7]].concat()),
        ] {
            assert_eq!(ber_encode_int(value), encoded, "{value}");
            assert_eq!(ber_decode_i64(&encoded[2..])?, value);
        }
        Ok(())
    }

    #[test]
    fn unsigned_values_get_a_leading_zero_when_the_top_bit_is_set() -> TestResult {
        assert_eq!(ber_encode_uint(0x41, 0x7f), [0x41, 0x01, 0x7f]);
        assert_eq!(
            ber_encode_uint(0x41, u64::from(u32::MAX)),
            [0x41, 0x05, 0x00, 0xff, 0xff, 0xff, 0xff]
        );
        let max = ber_encode_uint(0x46, u64::MAX);
        assert_eq!(max, [vec![0x46, 0x09, 0x00], vec![0xff; 8]].concat());
        assert_eq!(ber_decode_u64(&max[2..])?, u64::MAX);
        // Regression: a 9-byte value above 2^64 - 1 used to decode as its low 64 bits.
        assert!(ber_decode_u64(&[0x01, 0, 0, 0, 0, 0, 0, 0, 0]).is_err());
        Ok(())
    }

    // -- OIDs --------------------------------------------------------------------------------

    #[test]
    fn oids_roundtrip_under_every_root_arc() -> TestResult {
        let max_arc = format!("1.3.{}", u64::MAX);
        for oid in [
            "0.0.17",
            "1.39.5",
            "1.3.6.1.4.1.200000.128",
            "2.5.4.3",
            "2.999.1",
            &max_arc,
        ] {
            let encoded = ber_encode_oid(oid)?;
            let (tag, value, _) = ber_read_tlv(&encoded)?;
            assert_eq!(tag, 0x06);
            assert_eq!(ber_decode_oid(value)?, oid);
        }
        // A leading dot and surrounding whitespace are tolerated.
        assert_eq!(ber_encode_oid(" .1.3.6.1 ")?, ber_encode_oid("1.3.6.1")?);
        Ok(())
    }

    #[test]
    fn invalid_oid_strings_are_rejected() {
        for oid in [
            "1",
            "bad.oid",
            "1..3",
            "3.1",
            "1.40",
            "1.3.18446744073709551616",
            // Regression: the first two arcs overflowed (panicking in debug builds).
            "2.18446744073709551615",
        ] {
            assert_eq!(
                ber_encode_oid(oid),
                Err(SnmpError::InvalidOid(oid.to_string())),
                "{oid}"
            );
        }
    }

    #[test]
    fn oid_arcs_beyond_64_bits_are_rejected() {
        // Regression: 1.3.(2^64 + 3) used to wrap around to 1.3.3.
        assert_eq!(
            ber_decode_oid(&[0x2b, 0x82, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x03]),
            Err(SnmpError::MalformedBer("OID arc overflow".to_string()))
        );
        assert!(ber_decode_oid(&[]).is_err());
        assert!(ber_decode_oid(&[0x2b, 0x81]).is_err()); // truncated arc
    }

    // -- Values and v1/v2c messages ----------------------------------------------------------

    #[test]
    fn values_render_as_json_text_numbers_and_types() {
        use SnmpDataType as T;
        let null = Value::Null;
        for (value, as_json, text, number, data_type) in [
            (
                SnmpValue::Boolean(true),
                json!(true),
                "true",
                None,
                T::Boolean,
            ),
            (SnmpValue::Integer(-5), json!(-5), "-5", None, T::Integer),
            (
                SnmpValue::Integer(42),
                json!(42),
                "42",
                Some(42),
                T::Integer,
            ),
            (
                SnmpValue::OctetString(Vec::new()),
                json!(""),
                "",
                None,
                T::OctetString,
            ),
            (
                SnmpValue::OctetString(b"a\tb\r\n".to_vec()),
                json!("a\tb\r\n"),
                "a\tb\r\n",
                None,
                T::OctetString,
            ),
            (
                SnmpValue::OctetString(vec![0x00, 0xff, 0x10]),
                json!("00:ff:10"),
                "00:ff:10",
                None,
                T::OctetString,
            ),
            (
                SnmpValue::ObjectIdentifier("1.3.6.1".into()),
                json!("1.3.6.1"),
                "1.3.6.1",
                None,
                T::ObjectIdentifier,
            ),
            (
                SnmpValue::IpAddress(Ipv4Addr::new(10, 0, 0, 1)),
                json!("10.0.0.1"),
                "10.0.0.1",
                None,
                T::IpAddress,
            ),
            (
                SnmpValue::Counter32(10),
                json!(10),
                "10",
                Some(10),
                T::Counter32,
            ),
            (
                SnmpValue::Gauge32(20),
                json!(20),
                "20",
                Some(20),
                T::Gauge32,
            ),
            (
                SnmpValue::TimeTicks(30),
                json!(30),
                "30",
                Some(30),
                T::TimeTicks,
            ),
            (
                SnmpValue::Opaque(vec![0xca, 0xfe]),
                json!("cafe"),
                "cafe",
                None,
                T::Opaque,
            ),
            (
                SnmpValue::Counter64(u64::MAX),
                json!(u64::MAX),
                "18446744073709551615",
                Some(u64::MAX),
                T::Counter64,
            ),
            (
                SnmpValue::NoSuchObject,
                null.clone(),
                "noSuchObject",
                None,
                T::NoSuchObject,
            ),
            (
                SnmpValue::NoSuchInstance,
                null.clone(),
                "noSuchInstance",
                None,
                T::NoSuchInstance,
            ),
            (
                SnmpValue::EndOfMibView,
                null.clone(),
                "endOfMibView",
                None,
                T::EndOfMibView,
            ),
            (SnmpValue::Null, null, "", None, T::Null),
            (
                SnmpValue::Unknown(0x47, vec![0xaa, 0xbb]),
                json!("aabb"),
                "aabb",
                None,
                T::Unknown,
            ),
        ] {
            assert_eq!(value.to_json_scalar(), as_json, "{value:?}");
            assert_eq!(value.to_display_string(), text, "{value:?}");
            assert_eq!(value.as_u64(), number, "{value:?}");
            assert_eq!(value.data_type(), data_type, "{value:?}");
        }
    }

    #[test]
    fn v1_and_v2c_messages_roundtrip_every_value_type() -> TestResult {
        let varbinds = vec![
            vb("1.3.6.1.4.1.1.1", SnmpValue::Boolean(true)),
            vb("1.3.6.1.4.1.1.2", SnmpValue::Integer(-42)),
            vb("1.3.6.1.4.1.1.3", SnmpValue::OctetString(vec![b'A'; 300])),
            vb("1.3.6.1.4.1.1.4", SnmpValue::Null),
            vb(
                "1.3.6.1.4.1.1.5",
                SnmpValue::ObjectIdentifier("1.3.6.1.4.1.9".into()),
            ),
            vb(
                "1.3.6.1.4.1.1.6",
                SnmpValue::IpAddress(Ipv4Addr::new(10, 0, 0, 1)),
            ),
            vb("1.3.6.1.4.1.1.7", SnmpValue::Counter32(u32::MAX)),
            vb("1.3.6.1.4.1.1.8", SnmpValue::Gauge32(75)),
            vb("1.3.6.1.4.1.1.9", SnmpValue::TimeTicks(360_000)),
            vb("1.3.6.1.4.1.1.10", SnmpValue::Opaque(vec![0xde, 0xad])),
            vb("1.3.6.1.4.1.1.11", SnmpValue::Counter64(u64::MAX)),
            vb("1.3.6.1.4.1.1.12", SnmpValue::NoSuchObject),
            vb("1.3.6.1.4.1.1.13", SnmpValue::NoSuchInstance),
            vb("1.3.6.1.4.1.1.14", SnmpValue::EndOfMibView),
            vb(
                "1.3.6.1.4.1.1.15",
                SnmpValue::Unknown(0x47, vec![0x01, 0x02]),
            ),
        ];
        for version in [SnmpVersion::V1, SnmpVersion::V2c] {
            let encoded = encode_snmp_v1_v2c_message(
                version,
                "public",
                PDU_GET_RESPONSE,
                99,
                0,
                0,
                &varbinds,
            )?;
            let decoded = decode_snmp_message(&encoded)?;
            assert_eq!(decoded.version, version);
            assert_eq!(decoded.community.as_deref(), Some("public"));
            assert_eq!(
                (decoded.pdu_tag, decoded.request_id, decoded.error_status),
                (PDU_GET_RESPONSE, 99, 0)
            );
            assert_eq!(decoded.varbinds, varbinds);
            assert!(decoded.v3.is_none() && decoded.v1_trap.is_none());
        }
        Ok(())
    }

    #[test]
    fn malformed_messages_are_rejected() -> TestResult {
        let oid = ber_encode_oid(SYS_DESCR)?;
        let message = |varbind_list: Vec<u8>| {
            let pdu = [
                ber_encode_int(1),
                ber_encode_int(0),
                ber_encode_int(0),
                varbind_list,
            ]
            .concat();
            ber_tlv(
                0x30,
                &[
                    ber_encode_int(1),
                    ber_tlv(0x04, b"public"),
                    ber_tlv(PDU_GET_RESPONSE, &pdu),
                ]
                .concat(),
            )
        };
        let one_varbind = |content: Vec<u8>| ber_tlv(0x30, &ber_tlv(0x30, &content));
        for (packet, error) in [
            (ber_tlv(0x04, b"x"), "expected outer SNMP SEQUENCE"),
            (
                ber_tlv(0x30, &ber_tlv(0x04, b"x")),
                "expected version INTEGER",
            ),
            (
                ber_tlv(0x30, &ber_encode_int(2)),
                "unsupported SNMP version 2",
            ),
            (
                ber_tlv(0x30, &[ber_encode_int(1), ber_encode_int(0)].concat()),
                "expected community OCTET STRING",
            ),
            (
                message(ber_tlv(0x31, &[])),
                "expected varbind list SEQUENCE",
            ),
            (
                message(ber_tlv(0x30, &ber_tlv(0x31, &[]))),
                "expected varbind SEQUENCE",
            ),
            (
                message(one_varbind(
                    [ber_tlv(0x04, b"x"), ber_tlv(0x05, &[])].concat(),
                )),
                "expected varbind OID",
            ),
            (
                message(one_varbind([oid, ber_tlv(0x40, &[10, 0, 0])].concat())),
                "IpAddress != 4 bytes",
            ),
        ] {
            assert_eq!(
                decode_snmp_message(&packet),
                Err(SnmpError::MalformedBer(error.to_string()))
            );
        }
        Ok(())
    }

    // -- v1 traps ----------------------------------------------------------------------------

    #[test]
    fn v1_traps_roundtrip() -> TestResult {
        let trap = SnmpV1TrapPdu {
            enterprise: "1.3.6.1.4.1.9".to_string(),
            agent_addr: Ipv4Addr::new(192, 168, 1, 10),
            generic_trap: 2,
            specific_trap: 0,
            timestamp: 12345,
            varbinds: vec![vb("1.3.6.1.2.1.2.2.1.1.1", SnmpValue::Integer(1))],
        };
        let decoded = decode_snmp_message(&encode_snmp_v1_trap("trapcomm", &trap)?)?;
        assert_eq!(decoded.version, SnmpVersion::V1);
        assert_eq!(decoded.community.as_deref(), Some("trapcomm"));
        assert_eq!(decoded.pdu_tag, PDU_TRAP_V1);
        assert_eq!(decoded.varbinds, trap.varbinds);
        assert_eq!(decoded.v1_trap, Some(trap));
        Ok(())
    }

    #[test]
    fn v1_traps_with_a_malformed_agent_address_decode_as_unspecified() -> TestResult {
        let pdu = [
            ber_encode_oid("1.3.6.1.4.1.9")?,
            ber_tlv(0x40, &[10, 0]),
            ber_encode_int(6),
            ber_encode_int(1),
            ber_encode_uint(0x43, 5),
            ber_tlv(0x30, &[]),
        ]
        .concat();
        let packet = ber_tlv(
            0x30,
            &[
                ber_encode_int(0),
                ber_tlv(0x04, b"public"),
                ber_tlv(PDU_TRAP_V1, &pdu),
            ]
            .concat(),
        );
        let trap = decode_snmp_message(&packet)?
            .v1_trap
            .ok_or("missing trap")?;
        assert_eq!(trap.agent_addr, Ipv4Addr::UNSPECIFIED);
        assert_eq!(
            (trap.generic_trap, trap.specific_trap, trap.timestamp),
            (6, 1, 5)
        );
        Ok(())
    }

    // -- SNMPv3 ------------------------------------------------------------------------------

    #[test]
    fn localized_keys_match_the_rfc_3414_test_vectors() {
        // RFC 3414 A.3.1 / A.3.2; SHA-256 follows the same procedure (RFC 7860).
        let engine_id = [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
        for (alg, expected) in [
            (SnmpV3AuthProtocol::Md5, "526f5eed9fcce26f8964c2930787d82b"),
            (
                SnmpV3AuthProtocol::Sha1,
                "6695febc9288e36282235fc7151f128497b38f3f",
            ),
            (
                SnmpV3AuthProtocol::Sha256,
                "8982e0e549e866db361a6b625d84cccc11162d453ee8ce3a6445c2d6776f0f8b",
            ),
        ] {
            let key = localize_snmp_v3_key("maplesyrup", &engine_id, alg);
            assert_eq!(hex::encode(key), expected, "{alg:?}");
        }
        assert!(localize_snmp_v3_key("", &engine_id, SnmpV3AuthProtocol::Md5).is_empty());
    }

    /// Whether the auth parameters of `packet` are its USM digest under `key`.
    fn usm_digest_is_valid(packet: &[u8], alg: SnmpV3AuthProtocol, key: &[u8]) -> TestResult<bool> {
        let auth = decode_snmp_message(packet)?
            .v3
            .ok_or("missing v3 header")?
            .auth_params;
        let at = packet
            .windows(auth.len())
            .position(|w| w == auth.as_slice())
            .ok_or("auth parameters not found")?;
        let mut zeroed = packet.to_vec();
        zeroed[at..at + auth.len()].fill(0);
        Ok(compute_snmp_v3_hmac(key, &zeroed, alg)? == auth)
    }

    #[test]
    fn v3_messages_carry_usm_headers_and_valid_digests() -> TestResult {
        let engine_id = [0x80, 0x00, 0x00, 0x09, 0x03, 0x00, 0x11, 0x22];
        let varbinds = [vb(SYS_DESCR, SnmpValue::Null)];
        for (alg, digest_len) in [
            (SnmpV3AuthProtocol::Md5, 12),
            (SnmpV3AuthProtocol::Sha1, 12),
            (SnmpV3AuthProtocol::Sha256, 24),
        ] {
            let key = localize_snmp_v3_key("my-auth-passphrase", &engine_id, alg);
            let packet = encode_snmp_v3_message(
                7,
                &engine_id,
                3,
                120,
                "snmpadmin",
                "VF:128",
                Some((alg, &key)),
                PDU_GET_REQUEST,
                42,
                &varbinds,
            )?;

            let decoded = decode_snmp_message(&packet)?;

            assert_eq!(decoded.version, SnmpVersion::V3);
            assert_eq!((decoded.pdu_tag, decoded.request_id), (PDU_GET_REQUEST, 42));
            assert_eq!(decoded.varbinds, varbinds);
            let header = decoded.v3.ok_or("missing v3 header")?;
            assert_eq!(header.msg_id, 7);
            assert_eq!(header.security_level, SnmpSecurityLevel::AuthNoPriv);
            assert_eq!((header.engine_boots, header.engine_time), (3, 120));
            assert_eq!(header.engine_id, engine_id);
            assert_eq!(header.context_engine_id, engine_id);
            assert_eq!(header.user_name, "snmpadmin");
            assert_eq!(header.context_name, "VF:128");
            assert_eq!(header.auth_params.len(), digest_len);
            assert!(usm_digest_is_valid(&packet, alg, &key)?, "{alg:?}");
        }
        Ok(())
    }

    #[test]
    fn v3_messages_without_authentication_are_no_auth_no_priv() -> TestResult {
        let packet = encode_snmp_v3_message(
            1,
            &[0x80, 0, 0, 1],
            0,
            0,
            "guest",
            "",
            None,
            PDU_GET_REQUEST,
            1,
            &[],
        )?;
        let header = decode_snmp_message(&packet)?
            .v3
            .ok_or("missing v3 header")?;
        assert_eq!(header.security_level, SnmpSecurityLevel::NoAuthNoPriv);
        assert!(header.auth_params.is_empty());
        Ok(())
    }

    #[test]
    fn v3_digests_land_in_the_auth_parameters() -> TestResult {
        // An RFC 3411 "octets" engine ID that contains the zeroed auth placeholder TLV.
        let engine_id = [vec![0x80, 0x00, 0x00, 0x00, 0x05, 0x04, 0x0c], vec![0; 12]].concat();
        let alg = SnmpV3AuthProtocol::Md5;
        let key = localize_snmp_v3_key("pass", &engine_id, alg);
        let packet = encode_snmp_v3_message(
            2,
            &engine_id,
            1,
            1,
            "u",
            "",
            Some((alg, &key)),
            PDU_GET_REQUEST,
            2,
            &[],
        )?;

        let header = decode_snmp_message(&packet)?
            .v3
            .ok_or("missing v3 header")?;

        // Regression: the digest used to overwrite the first look-alike inside the engine ID.
        assert_eq!(header.engine_id, engine_id);
        assert_ne!(header.auth_params, [0; 12]);
        assert!(usm_digest_is_valid(&packet, alg, &key)?);
        Ok(())
    }

    #[test]
    fn malformed_v3_messages_are_rejected() {
        let global_data = ber_tlv(
            0x30,
            &[
                ber_encode_int(1),
                ber_encode_int(65507),
                ber_tlv(0x04, &[0x03]), // authPriv
                ber_encode_int(3),
            ]
            .concat(),
        );
        let usm = ber_tlv(
            0x30,
            &[
                ber_tlv(0x04, &[0x80, 0, 0, 1]),
                ber_encode_int(0),
                ber_encode_int(0),
                ber_tlv(0x04, b"u"),
                ber_tlv(0x04, &[]),
                ber_tlv(0x04, &[]),
            ]
            .concat(),
        );
        let v3 = |rest: Vec<u8>| ber_tlv(0x30, &[ber_encode_int(3), rest].concat());
        for (packet, error) in [
            (
                v3(ber_tlv(0x04, b"bad")),
                "expected SNMPv3 msgGlobalData SEQUENCE",
            ),
            (
                v3([global_data.clone(), ber_encode_int(0)].concat()),
                "expected msgSecurityParameters OCTET STRING",
            ),
            (
                v3([global_data.clone(), ber_tlv(0x04, &ber_encode_int(0))].concat()),
                "expected USM SEQUENCE",
            ),
            (
                v3([
                    global_data,
                    ber_tlv(0x04, &usm),
                    ber_tlv(0x04, b"ciphertext"),
                ]
                .concat()),
                "encrypted SNMPv3 ScopedPDU requires privacy key decryption",
            ),
        ] {
            assert_eq!(
                decode_snmp_message(&packet),
                Err(SnmpError::MalformedBer(error.to_string()))
            );
        }
    }

    // -- MIB parsers -------------------------------------------------------------------------

    #[test]
    fn system_info_reads_the_system_group() {
        let info = parse_system_info(&[
            vb(SYS_DESCR, SnmpValue::OctetString(b"RouterOS".to_vec())),
            vb(
                "1.3.6.1.2.1.1.2.0",
                SnmpValue::ObjectIdentifier("1.3.6.1.4.1.14988".into()),
            ),
            vb("1.3.6.1.2.1.1.3.0", SnmpValue::TimeTicks(360_099)),
            vb(
                "1.3.6.1.2.1.1.4.0",
                SnmpValue::OctetString(b"noc@example.com".to_vec()),
            ),
            vb(
                "1.3.6.1.2.1.1.5.0",
                SnmpValue::OctetString(b"core-sw-1".to_vec()),
            ),
            vb("1.3.6.1.2.1.1.6.0", SnmpValue::OctetString(b"DC1".to_vec())),
            vb(
                "1.3.6.1.6.3.10.2.1.1.0",
                SnmpValue::OctetString(vec![0x80, 0x00, 0x1f, 0x88]),
            ),
            vb("1.3.6.1.2.1.1.7.0", SnmpValue::Integer(72)), // sysServices: not reported
        ]);
        assert_eq!(
            info,
            SnmpSystemInfo {
                sys_descr: Some("RouterOS".to_string()),
                sys_object_id: Some("1.3.6.1.4.1.14988".to_string()),
                sys_up_time_seconds: Some(3600),
                sys_contact: Some("noc@example.com".to_string()),
                sys_name: Some("core-sw-1".to_string()),
                sys_location: Some("DC1".to_string()),
                snmp_engine_id: Some("80001F88".to_string()),
            }
        );
    }

    #[test]
    fn system_info_ignores_exception_values() {
        let info = parse_system_info(&[
            vb("1.3.6.1.2.1.1.3.0", SnmpValue::NoSuchObject),
            vb("1.3.6.1.6.3.10.2.1.1.0", SnmpValue::NoSuchInstance),
        ]);
        assert_eq!(info, SnmpSystemInfo::default());
    }

    #[test]
    fn interfaces_merge_if_table_and_if_x_table_columns() {
        let interfaces = parse_if_mib_interfaces(&[
            vb(
                "1.3.6.1.2.1.2.2.1.2.1",
                SnmpValue::OctetString(b"Ethernet0".to_vec()),
            ),
            vb(
                "1.3.6.1.2.1.31.1.1.1.1.1",
                SnmpValue::OctetString(b"eth0".to_vec()),
            ),
            vb(
                "1.3.6.1.2.1.31.1.1.1.18.1",
                SnmpValue::OctetString(b"Uplink".to_vec()),
            ),
            vb("1.3.6.1.2.1.2.2.1.3.1", SnmpValue::Integer(6)),
            vb("1.3.6.1.2.1.2.2.1.5.1", SnmpValue::Gauge32(100_000_000)),
            vb("1.3.6.1.2.1.31.1.1.1.15.1", SnmpValue::Gauge32(1000)),
            vb(
                "1.3.6.1.2.1.2.2.1.6.1",
                SnmpValue::OctetString(vec![0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]),
            ),
            vb("1.3.6.1.2.1.2.2.1.7.1", SnmpValue::Integer(1)),
            vb("1.3.6.1.2.1.2.2.1.8.1", SnmpValue::Integer(2)),
            vb("1.3.6.1.2.1.2.2.1.10.1", SnmpValue::Counter32(1000)),
            vb("1.3.6.1.2.1.31.1.1.1.6.1", SnmpValue::Counter64(50_000)),
            vb("1.3.6.1.2.1.2.2.1.16.1", SnmpValue::Counter32(2000)),
            vb("1.3.6.1.2.1.31.1.1.1.10.1", SnmpValue::Counter64(60_000)),
            vb("1.3.6.1.2.1.2.2.1.13.1", SnmpValue::Counter32(1)),
            vb("1.3.6.1.2.1.2.2.1.14.1", SnmpValue::Counter32(2)),
            vb("1.3.6.1.2.1.2.2.1.19.1", SnmpValue::Counter32(3)),
            vb("1.3.6.1.2.1.2.2.1.20.1", SnmpValue::Counter32(4)),
            vb("1.3.6.1.2.1.2.2.1.99.1", SnmpValue::Integer(9)), // unknown column
            vb("nodot", SnmpValue::Null),
            vb("1.3.6.bad", SnmpValue::Null),
        ]);
        assert_eq!(
            interfaces,
            [SnmpInterface {
                interface_index: 1,
                name: "eth0".to_string(),
                alias: Some("Uplink".to_string()),
                is_operationally_up: false,
                is_administratively_up: true,
                mac_address: Some("aa:bb:cc:dd:ee:ff".to_string()),
                interface_type: Some(6),
                speed_in_bits_per_second: Some(1_000_000_000),
                in_octets: Some(50_000),
                out_octets: Some(60_000),
                in_errors: Some(2),
                out_errors: Some(4),
                in_discards: Some(1),
                out_discards: Some(3),
                fibre_channel: None,
            }]
        );
    }

    #[test]
    fn interfaces_without_a_hardware_address_have_no_mac() {
        let interfaces = parse_if_mib_interfaces(&[
            vb("1.3.6.1.2.1.2.2.1.6.1", SnmpValue::OctetString(Vec::new())), // loopback
            vb("1.3.6.1.2.1.2.2.1.6.2", SnmpValue::NoSuchInstance),
        ]);
        let summary: Vec<_> = interfaces
            .iter()
            .map(|i| (i.interface_index, i.name.as_str(), i.mac_address.as_deref()))
            .collect();
        assert_eq!(summary, [(1, "if-1", None), (2, "if-2", None)]);
    }

    #[test]
    fn tables_group_columns_by_row_index_and_cap_the_rows() {
        let columns = [
            "1.3.6.1.4.1.99.1.1".to_string(),
            "1.3.6.1.4.1.99.1.2".to_string(),
        ];
        let varbinds = [
            vb(
                "1.3.6.1.4.1.99.1.1.1",
                SnmpValue::OctetString(b"tun0".to_vec()),
            ),
            vb(
                "1.3.6.1.4.1.99.1.1.2",
                SnmpValue::OctetString(b"tun1".to_vec()),
            ),
            vb(
                "1.3.6.1.4.1.99.1.1.3",
                SnmpValue::OctetString(b"tun2".to_vec()),
            ),
            vb("1.3.6.1.4.1.99.1.2.1", SnmpValue::Integer(1)),
            vb("1.3.6.1.4.1.99.1.2.2", SnmpValue::Integer(2)),
            vb("1.3.6.1.4.1.99.1.2.3", SnmpValue::Integer(2)),
            vb("1.3.6.1.4.1.99.2.1", SnmpValue::Integer(9)), // not a requested column
        ];

        let capped = assemble_snmp_table("tunnels", &columns, &varbinds, 2);

        assert_eq!(capped.key, "tunnels");
        assert_eq!(capped.is_truncated, Some(true));
        assert_eq!(capped.failure_cause, None);
        let rows: Vec<_> = capped
            .rows
            .iter()
            .map(|row| (row.index.as_str(), row.values.clone()))
            .collect();
        assert_eq!(
            rows,
            [
                (
                    "1",
                    BTreeMap::from([
                        (columns[0].clone(), json!("tun0")),
                        (columns[1].clone(), json!(1))
                    ])
                ),
                (
                    "2",
                    BTreeMap::from([
                        (columns[0].clone(), json!("tun1")),
                        (columns[1].clone(), json!(2))
                    ])
                ),
            ]
        );
        let complete = assemble_snmp_table("tunnels", &columns, &varbinds, 3);
        assert_eq!(complete.rows.len(), 3);
        assert_eq!(complete.is_truncated, None);
    }

    // -- Live polls ----------------------------------------------------------------------------

    type Reply = fn(&SnmpMessage) -> Result<Vec<u8>, SnmpError>;

    fn get_response(
        request_id: i64,
        error_status: i64,
        error_index: i64,
        varbinds: &[SnmpVarbind],
    ) -> Result<Vec<u8>, SnmpError> {
        encode_snmp_v1_v2c_message(
            SnmpVersion::V2c,
            "public",
            PDU_GET_RESPONSE,
            request_id,
            error_status,
            error_index,
            varbinds,
        )
    }

    fn sys_descr_response(request_id: i64, text: &[u8]) -> Result<Vec<u8>, SnmpError> {
        let descr = SnmpValue::OctetString(text.to_vec());
        get_response(request_id, 0, 0, &[vb(SYS_DESCR, descr)])
    }

    fn sys_descr_reply(request: &SnmpMessage) -> Result<Vec<u8>, SnmpError> {
        sys_descr_response(request.request_id, b"OneUptime Mock Agent")
    }

    fn if_number_reply(request: &SnmpMessage) -> Result<Vec<u8>, SnmpError> {
        get_response(
            request.request_id,
            0,
            0,
            &[vb("1.3.6.1.2.1.2.1.0", SnmpValue::Integer(4))],
        )
    }

    fn no_such_name_reply(request: &SnmpMessage) -> Result<Vec<u8>, SnmpError> {
        get_response(request.request_id, 2, 1, &[])
    }

    fn garbage_reply(_request: &SnmpMessage) -> Result<Vec<u8>, SnmpError> {
        Ok(vec![0xff, 0xff])
    }

    /// Answers one request with `reply` and returns the decoded request.
    async fn serve_snmp_get(agent: UdpSocket, reply: Reply) -> TestResult<SnmpMessage> {
        let mut buf = [0u8; 2048];
        let (len, peer) = agent.recv_from(&mut buf).await?;
        let request = decode_snmp_message(&buf[..len])?;
        agent.send_to(&reply(&request)?, peer).await?;
        Ok(request)
    }

    async fn start_snmp_agent(
        reply: Reply,
    ) -> std::io::Result<(SocketAddr, JoinHandle<TestResult<SnmpMessage>>)> {
        let agent = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = agent.local_addr()?;
        Ok((addr, tokio::spawn(serve_snmp_get(agent, reply))))
    }

    async fn poll(target: SocketAddr, version: SnmpVersion, oid: &str) -> SnmpMonitorResponse {
        poll_snmp_get(
            target,
            version,
            "public",
            &[oid.to_string()],
            Duration::from_secs(5),
        )
        .await
    }

    #[tokio::test]
    async fn poll_reads_values_and_system_info_from_the_agent() -> TestResult {
        let (addr, agent) = start_snmp_agent(sys_descr_reply).await?;

        let res = poll(addr, SnmpVersion::V2c, SYS_DESCR).await;

        let request = joined(agent).await??;
        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(res.is_timeout, Some(false));
        assert_eq!(res.total_attempts, Some(1));
        assert_eq!(res.oid_responses.len(), 1);
        assert_eq!(res.oid_responses[0].oid, SYS_DESCR);
        assert_eq!(res.oid_responses[0].value, json!("OneUptime Mock Agent"));
        assert_eq!(res.oid_responses[0].data_type, SnmpDataType::OctetString);
        assert_eq!(
            res.system_info.and_then(|s| s.sys_descr).as_deref(),
            Some("OneUptime Mock Agent")
        );
        // A v2c GET for the OID with a NULL value under a positive Integer32 request-id.
        assert_eq!(request.version, SnmpVersion::V2c);
        assert_eq!(request.community.as_deref(), Some("public"));
        assert_eq!(request.pdu_tag, PDU_GET_REQUEST);
        assert!((1..=i64::from(i32::MAX)).contains(&request.request_id));
        assert_eq!(request.varbinds, [vb(SYS_DESCR, SnmpValue::Null)]);
        Ok(())
    }

    #[tokio::test]
    async fn poll_without_system_oids_reports_no_system_info() -> TestResult {
        let (addr, agent) = start_snmp_agent(if_number_reply).await?;

        let res = poll(addr, SnmpVersion::V1, "1.3.6.1.2.1.2.1.0").await;

        assert_eq!(joined(agent).await??.version, SnmpVersion::V1);
        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(res.oid_responses[0].value, json!(4));
        assert_eq!(res.system_info, None);
        Ok(())
    }

    /// Answers one request with a reply to another request, then with the real reply.
    async fn serve_snmp_after_a_stale_reply(agent: UdpSocket) -> TestResult {
        let mut buf = [0u8; 2048];
        let (len, peer) = agent.recv_from(&mut buf).await?;
        let id = decode_snmp_message(&buf[..len])?.request_id;
        agent
            .send_to(&sys_descr_response(id + 1, b"stale")?, peer)
            .await?;
        agent
            .send_to(&sys_descr_response(id, b"real")?, peer)
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn poll_ignores_replies_to_other_requests() -> TestResult {
        let agent = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = agent.local_addr()?;
        let server = tokio::spawn(serve_snmp_after_a_stale_reply(agent));

        let res = poll(addr, SnmpVersion::V2c, SYS_DESCR).await;

        joined(server).await??;
        // Regression: the first datagram used to be taken as the answer.
        assert_eq!(
            res.system_info.and_then(|s| s.sys_descr).as_deref(),
            Some("real")
        );
        Ok(())
    }

    /// Receives one request and answers it from another address, as a firewall cluster
    /// polled on its virtual IP or a multi-homed agent does.
    async fn serve_snmp_from_another_address(agent: UdpSocket) -> TestResult {
        let mut buf = [0u8; 2048];
        let (len, peer) = agent.recv_from(&mut buf).await?;
        let id = decode_snmp_message(&buf[..len])?.request_id;
        let other_interface = UdpSocket::bind("127.0.0.2:0").await?;
        other_interface
            .send_to(&sys_descr_response(id, b"real")?, peer)
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn poll_accepts_the_reply_from_another_address() -> TestResult {
        let agent = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = agent.local_addr()?;
        let server = tokio::spawn(serve_snmp_from_another_address(agent));

        let res = poll(addr, SnmpVersion::V2c, SYS_DESCR).await;

        joined(server).await??;
        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(
            res.system_info.and_then(|s| s.sys_descr).as_deref(),
            Some("real")
        );
        Ok(())
    }

    #[tokio::test]
    async fn poll_reports_agent_error_status() -> TestResult {
        let (addr, agent) = start_snmp_agent(no_such_name_reply).await?;

        let res = poll(addr, SnmpVersion::V2c, SYS_DESCR).await;

        joined(agent).await??;
        assert!(!res.is_online);
        assert_eq!(res.is_timeout, Some(false));
        assert_eq!(
            res.failure_cause,
            "SNMP agent returned error-status 2 at index 1"
        );
        Ok(())
    }

    #[tokio::test]
    async fn poll_waits_past_a_malformed_reply_until_it_times_out() -> TestResult {
        let (addr, agent) = start_snmp_agent(garbage_reply).await?;

        let res = poll_snmp_get(
            addr,
            SnmpVersion::V2c,
            "public",
            &[SYS_DESCR.to_string()],
            Duration::from_millis(200),
        )
        .await;

        joined(agent).await??;
        // net-snmp matches no request to a datagram it cannot decode: the poll times out.
        assert!(!res.is_online);
        assert_eq!(res.is_timeout, Some(true));
        assert_eq!(res.failure_cause, format!("SNMP poll to {addr} timed out"));
        Ok(())
    }

    /// Receives one request; another host sends the poller a datagram that is not SNMP, then
    /// the agent answers.
    async fn serve_snmp_after_a_stray_datagram(agent: UdpSocket) -> TestResult {
        let mut buf = [0u8; 2048];
        let (len, peer) = agent.recv_from(&mut buf).await?;
        let id = decode_snmp_message(&buf[..len])?.request_id;
        let stranger = UdpSocket::bind("127.0.0.2:0").await?;
        stranger.send_to(&[0xff, 0xff], peer).await?;
        agent
            .send_to(&sys_descr_response(id, b"real")?, peer)
            .await?;
        Ok(())
    }

    #[tokio::test]
    async fn poll_passes_over_a_datagram_that_is_not_snmp() -> TestResult {
        let agent = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = agent.local_addr()?;
        let server = tokio::spawn(serve_snmp_after_a_stray_datagram(agent));

        let res = poll(addr, SnmpVersion::V2c, SYS_DESCR).await;

        joined(server).await??;
        // Regression: the stray datagram failed the poll as a malformed reply.
        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(
            res.system_info.and_then(|s| s.sys_descr).as_deref(),
            Some("real")
        );
        Ok(())
    }

    #[tokio::test]
    async fn poll_times_out_on_silent_agents() -> TestResult {
        let silent = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = silent.local_addr()?;

        let res = poll_snmp_get(
            addr,
            SnmpVersion::V2c,
            "public",
            &[SYS_DESCR.to_string()],
            Duration::from_millis(50),
        )
        .await;

        assert!(!res.is_online);
        assert_eq!(res.is_timeout, Some(true));
        assert_eq!(res.failure_cause, format!("SNMP poll to {addr} timed out"));
        Ok(())
    }

    #[tokio::test]
    async fn poll_reports_send_failures() {
        // Sending to the limited broadcast address without SO_BROADCAST is refused locally.
        let res = poll(
            SocketAddr::from(([255, 255, 255, 255], 161)),
            SnmpVersion::V2c,
            SYS_DESCR,
        )
        .await;
        assert!(!res.is_online);
        assert_eq!(res.is_timeout, Some(false));
        assert!(
            res.failure_cause.starts_with("UDP send failed: "),
            "{}",
            res.failure_cause
        );
    }

    #[tokio::test]
    async fn poll_rejects_invalid_oids_before_sending() {
        let res = poll(
            SocketAddr::from(([127, 0, 0, 1], 161)),
            SnmpVersion::V2c,
            "not-an-oid",
        )
        .await;
        assert!(!res.is_online);
        assert_eq!(res.failure_cause, "invalid OID 'not-an-oid'");
        assert_eq!(res.response_time_in_ms, 0.0);
    }

    async fn spawn_mock_snmp_walk_agent(
        tree: Vec<SnmpVarbind>,
    ) -> Result<(SocketAddr, JoinHandle<()>, tokio::sync::oneshot::Sender<()>), std::io::Error>
    {
        let sock = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = sock.local_addr()?;
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
        let handle = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    recv = sock.recv_from(&mut buf) => {
                        let Ok((len, peer)) = recv else { break };
                        let Ok(req) = decode_snmp_message(&buf[..len]) else { continue };
                        let reply_vbs = match req.pdu_tag {
                            PDU_GET_REQUEST => req
                                .varbinds
                                .iter()
                                .map(|asked| {
                                    tree.iter()
                                        .find(|vb| vb.oid == asked.oid)
                                        .cloned()
                                        .unwrap_or(SnmpVarbind {
                                            oid: asked.oid.clone(),
                                            value: SnmpValue::NoSuchObject,
                                        })
                                })
                                .collect::<Vec<_>>(),
                            PDU_GET_NEXT_REQUEST | PDU_GET_BULK_REQUEST => {
                                let start_oid = req
                                    .varbinds
                                    .first()
                                    .map(|vb| vb.oid.as_str())
                                    .unwrap_or_default();
                                let count = if req.pdu_tag == PDU_GET_BULK_REQUEST {
                                    usize::try_from(req.error_index.max(1)).unwrap_or(1)
                                } else {
                                    1
                                };
                                let mut matched: Vec<SnmpVarbind> = tree
                                    .iter()
                                    .filter(|vb| compare_oid_str(&vb.oid, start_oid) == Ordering::Greater)
                                    .take(count)
                                    .cloned()
                                    .collect();
                                if matched.is_empty() {
                                    matched.push(SnmpVarbind {
                                        oid: start_oid.to_string(),
                                        value: SnmpValue::EndOfMibView,
                                    });
                                }
                                matched
                            }
                            _ => Vec::new(),
                        };
                        let community = req.community.as_deref().unwrap_or("public");
                        if let Ok(encoded) = encode_snmp_v1_v2c_message(
                            req.version,
                            community,
                            PDU_GET_RESPONSE,
                            req.request_id,
                            0,
                            0,
                            &reply_vbs,
                        ) {
                            let _ = sock.send_to(&encoded, peer).await;
                        }
                    }
                }
            }
        });
        Ok((addr, handle, stop_tx))
    }

    #[tokio::test]
    async fn poll_snmp_monitor_walks_system_interfaces_and_tables() -> TestResult {
        let mut tree = vec![
            vb(
                "1.3.6.1.2.1.1.1.0",
                SnmpValue::OctetString(b"Core Switch".to_vec()),
            ),
            vb(
                "1.3.6.1.2.1.1.5.0",
                SnmpValue::OctetString(b"sw-core-01".to_vec()),
            ),
            vb(
                "1.3.6.1.2.1.2.2.1.2.1",
                SnmpValue::OctetString(b"eth0".to_vec()),
            ),
            vb("1.3.6.1.2.1.2.2.1.7.1", SnmpValue::Integer(1)),
            vb("1.3.6.1.2.1.2.2.1.8.1", SnmpValue::Integer(1)),
            vb("1.3.6.1.2.1.2.2.1.10.1", SnmpValue::Counter32(1234)),
            vb(
                "1.3.6.1.4.1.9999.1.1.1",
                SnmpValue::OctetString(b"PSU-A".to_vec()),
            ),
            vb("1.3.6.1.4.1.9999.1.2.1", SnmpValue::Gauge32(42)),
        ];
        tree.sort_by(|a, b| compare_oid_str(&a.oid, &b.oid));
        let (addr, handle, stop) = spawn_mock_snmp_walk_agent(tree).await?;

        let cfg = SnmpPollConfig::from_json(&json!({
            "snmpVersion": "2c",
            "hostname": "127.0.0.1",
            "port": addr.port(),
            "communityString": "public",
            "timeout": 2000,
            "retries": 1,
            "monitorInterfaces": true,
            "oids": [{ "oid": "1.3.6.1.2.1.1.1.0", "name": "System Description" }],
            "tables": [{
                "key": "powerSupplies",
                "columnOids": ["1.3.6.1.4.1.9999.1.1", "1.3.6.1.4.1.9999.1.2"],
                "maxRows": 10
            }]
        }));

        let res = poll_snmp_monitor(&cfg).await;
        let _ = stop.send(());
        let _ = handle.await;

        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(res.oid_responses.len(), 1);
        assert_eq!(
            res.oid_responses[0].name.as_deref(),
            Some("System Description")
        );
        assert_eq!(res.oid_responses[0].value, json!("Core Switch"));
        assert_eq!(
            res.system_info.as_ref().and_then(|s| s.sys_name.as_deref()),
            Some("sw-core-01")
        );
        let interfaces = res.interfaces.ok_or("expected interfaces")?;
        assert_eq!(interfaces.len(), 1);
        assert_eq!(interfaces[0].name, "eth0");
        assert!(interfaces[0].is_operationally_up);
        let tables = res.table_results.ok_or("expected table results")?;
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].key, "powerSupplies");
        assert_eq!(tables[0].rows.len(), 1);
        assert_eq!(
            tables[0].rows[0].values.get("1.3.6.1.4.1.9999.1.1"),
            Some(&json!("PSU-A"))
        );
        Ok(())
    }

    #[tokio::test]
    async fn walk_oid_tree_paginates_and_completes_cleanly() -> TestResult {
        let mut tree = vec![
            vb(
                "1.3.6.1.2.1.1.1.0",
                SnmpValue::OctetString(b"Router".to_vec()),
            ),
            vb(
                "1.3.6.1.2.1.1.2.0",
                SnmpValue::ObjectIdentifier("1.3.6.1.4.1.9".to_string()),
            ),
            vb(
                "1.3.6.1.2.1.1.3.0",
                SnmpValue::Counter64(9_007_199_254_740_993),
            ),
            vb(
                "1.3.6.1.2.1.1.4.0",
                SnmpValue::OctetString(vec![0x00, 0x1a, 0x2b]),
            ),
        ];
        tree.sort_by(|a, b| compare_oid_str(&a.oid, &b.oid));
        let (addr, handle, stop) = spawn_mock_snmp_walk_agent(tree).await?;

        let cfg = SnmpPollConfig::from_json(&json!({
            "snmpVersion": "2c",
            "hostname": "127.0.0.1",
            "port": addr.port(),
            "communityString": "public",
            "timeout": 2000
        }));

        // Page 1 limited to 2 rows.
        let page1 = walk_oid_tree(
            &cfg,
            &SnmpWalkRequest {
                root_oid: "1.3.6.1.2.1.1".to_string(),
                after_oid: None,
                max_oids: 2,
                time_budget_in_ms: 5_000,
                request_timeout_in_ms: 2_000,
                max_repetitions: 10,
                pause_between_requests_in_ms: 0,
            },
        )
        .await;
        assert_eq!(page1.stop_reason, "oidLimit");
        assert_eq!(page1.rows.len(), 2);
        assert_eq!(page1.next_oid.as_deref(), Some("1.3.6.1.2.1.1.2.0"));

        // Page 2 resumes after page 1 and completes.
        let page2 = walk_oid_tree(
            &cfg,
            &SnmpWalkRequest {
                root_oid: "1.3.6.1.2.1.1".to_string(),
                after_oid: page1.next_oid.clone(),
                max_oids: 10,
                time_budget_in_ms: 5_000,
                request_timeout_in_ms: 2_000,
                max_repetitions: 10,
                pause_between_requests_in_ms: 0,
            },
        )
        .await;
        let _ = stop.send(());
        let _ = handle.await;

        assert_eq!(page2.stop_reason, "complete");
        assert_eq!(page2.rows.len(), 2);
        assert_eq!(page2.rows[0].value, json!("9007199254740993"));
        assert_eq!(page2.rows[1].is_hex, Some(true));
        assert_eq!(page2.rows[1].value, json!("00 1A 2B"));
        Ok(())
    }

    #[tokio::test]
    async fn snmp_get_chunks_oids_according_to_get_chunk_size(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let sock = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = sock.local_addr()?;
        let chunk_sizes = Arc::new(parking_lot::Mutex::new(Vec::<usize>::new()));
        let seen_chunks = Arc::clone(&chunk_sizes);

        let agent = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            for _ in 0..3 {
                let Ok((n, peer)) = sock.recv_from(&mut buf).await else {
                    break;
                };
                if let Ok(req) = decode_snmp_message(&buf[..n]) {
                    seen_chunks.lock().push(req.varbinds.len());
                    let reply_vbs: Vec<SnmpVarbind> = req
                        .varbinds
                        .iter()
                        .enumerate()
                        .map(|(i, vb)| SnmpVarbind {
                            oid: vb.oid.clone(),
                            value: SnmpValue::Integer(100 + i as i64),
                        })
                        .collect();
                    if let Ok(resp) = encode_snmp_v1_v2c_message(
                        req.version,
                        req.community.as_deref().unwrap_or("public"),
                        PDU_GET_RESPONSE,
                        req.request_id,
                        0,
                        0,
                        &reply_vbs,
                    ) {
                        let _ = sock.send_to(&resp, peer).await;
                    }
                }
            }
        });

        let mut cfg = SnmpPollConfig::from_json(&json!({
            "snmpVersion": "2c",
            "hostname": "127.0.0.1",
            "port": addr.port(),
            "communityString": "public",
            "timeout": 2000,
            "retries": 0,
            "oids": [
                { "oid": "1.3.6.1.4.1.99.1.0", "name": "metricA" },
                { "oid": "1.3.6.1.4.1.99.2.0", "name": "metricB" },
                { "oid": "1.3.6.1.4.1.99.3.0", "name": "metricC" },
                { "oid": "1.3.6.1.4.1.99.4.0", "name": "metricD" },
                { "oid": "1.3.6.1.4.1.99.5.0", "name": "metricE" }
            ]
        }));
        cfg.read_system_info = false;
        cfg.get_chunk_size = 2;

        let res = poll_snmp_monitor(&cfg).await;
        let _ = agent.await;

        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(*chunk_sizes.lock(), vec![2, 2, 1]);
        assert_eq!(res.oid_responses.len(), 5);
        assert_eq!(res.oid_responses[0].name.as_deref(), Some("metricA"));
        assert_eq!(res.oid_responses[4].name.as_deref(), Some("metricE"));
        Ok(())
    }

    #[test]
    fn snmp_v3_auth_priv_aes128_and_aes256_roundtrip() -> TestResult {
        let engine_id = hex::decode("8000137001ac100101")?;
        let salt = [0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08];
        let vbs = vec![vb(
            "1.3.6.1.2.1.1.1.0",
            SnmpValue::OctetString(b"Encrypted Switch".to_vec()),
        )];

        for (auth_alg, priv_alg) in [
            (SnmpV3AuthProtocol::Sha1, SnmpV3PrivProtocol::Aes128),
            (SnmpV3AuthProtocol::Sha256, SnmpV3PrivProtocol::Aes256),
        ] {
            let auth_key = localize_snmp_v3_key("authpass1234", &engine_id, auth_alg);
            let priv_key =
                localize_snmp_v3_priv_key("privpass5678", &engine_id, auth_alg, priv_alg);
            let packet = encode_snmp_v3_priv_pdu_message(
                42,
                &engine_id,
                7,
                12345,
                "secuser",
                "VF:10",
                Some((auth_alg, &auth_key)),
                Some((priv_alg, &priv_key, salt)),
                PDU_GET_RESPONSE,
                42,
                0,
                0,
                &vbs,
            )?;

            // Plaintext string must NOT appear in wire ciphertext.
            assert!(
                !packet
                    .windows(b"Encrypted Switch".len())
                    .any(|w| w == b"Encrypted Switch"),
                "SNMPv3 authPriv packet leaked plaintext"
            );
            // Decoding without privacy key fails with the existing error.
            assert!(decode_snmp_message(&packet).is_err());

            // Decoding with the localized privacy key recovers exact ScopedPDU & varbinds.
            let decoded = decode_snmp_message_with_priv(&packet, Some((priv_alg, &priv_key)))?;
            assert_eq!(decoded.version, SnmpVersion::V3);
            assert_eq!(decoded.request_id, 42);
            assert_eq!(decoded.varbinds, vbs);
            let hdr = decoded.v3.ok_or("missing v3 header")?;
            assert_eq!(hdr.security_level, SnmpSecurityLevel::AuthPriv);
            assert_eq!(hdr.user_name, "secuser");
            assert_eq!(hdr.context_name, "VF:10");
            assert_eq!(hdr.engine_boots, 7);
            assert_eq!(hdr.engine_time, 12345);
        }
        Ok(())
    }

    #[tokio::test]
    async fn snmp_v3_auth_priv_live_poll_against_fake_agent() -> TestResult {
        let engine_id = hex::decode("80001f888012345678")?;
        let auth_alg = SnmpV3AuthProtocol::Sha256;
        let priv_alg = SnmpV3PrivProtocol::Aes128;
        let auth_key = localize_snmp_v3_key("my-auth-secret", &engine_id, auth_alg);
        let priv_key = localize_snmp_v3_priv_key("my-priv-secret", &engine_id, auth_alg, priv_alg);

        let sock = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = sock.local_addr()?;
        let eng_c = engine_id.clone();
        let ak_c = auth_key.clone();
        let pk_c = priv_key.clone();

        let agent = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            // 1. Engine discovery probe (unencrypted empty GET -> agent answers with engine_id).
            // 2. Encrypted authPriv GET request -> agent decrypts and replies encrypted.
            for _ in 0..2 {
                let Ok((n, peer)) = sock.recv_from(&mut buf).await else {
                    break;
                };
                if let Ok(req) = decode_snmp_message(&buf[..n]) {
                    if let Ok(report) = encode_snmp_v3_pdu_message(
                        req.request_id,
                        &eng_c,
                        3,
                        900,
                        "",
                        "",
                        None,
                        PDU_GET_RESPONSE,
                        req.request_id,
                        0,
                        0,
                        &[],
                    ) {
                        let _ = sock.send_to(&report, peer).await;
                    }
                } else if let Ok(req) =
                    decode_snmp_message_with_priv(&buf[..n], Some((priv_alg, &pk_c)))
                {
                    let reply_vbs = vec![vb(
                        "1.3.6.1.2.1.1.1.0",
                        SnmpValue::OctetString(b"Encrypted Core Router".to_vec()),
                    )];
                    let salt = [0xaa, 0xbb, 0xcc, 0xdd, 0x11, 0x22, 0x33, 0x44];
                    if let Ok(resp) = encode_snmp_v3_priv_pdu_message(
                        req.request_id,
                        &eng_c,
                        3,
                        900,
                        "netops",
                        "ctx-prod",
                        Some((auth_alg, &ak_c)),
                        Some((priv_alg, &pk_c, salt)),
                        PDU_GET_RESPONSE,
                        req.request_id,
                        0,
                        0,
                        &reply_vbs,
                    ) {
                        let _ = sock.send_to(&resp, peer).await;
                    }
                }
            }
        });

        let mut cfg = SnmpPollConfig::from_json(&json!({
            "snmpVersion": "3",
            "hostname": "127.0.0.1",
            "port": addr.port(),
            "timeout": 2000,
            "retries": 0,
            "snmpV3Auth": {
                "securityLevel": "authPriv",
                "username": "netops",
                "authProtocol": "sha256",
                "authKey": "my-auth-secret",
                "privProtocol": "aes128",
                "privKey": "my-priv-secret",
                "contextName": "ctx-prod"
            },
            "oids": [{ "oid": "1.3.6.1.2.1.1.1.0", "name": "sysDescr" }]
        }));
        cfg.read_system_info = false;

        let res = poll_snmp_monitor(&cfg).await;
        let _ = agent.await;
        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(res.oid_responses.len(), 1);
        assert_eq!(res.oid_responses[0].value, json!("Encrypted Core Router"));
        Ok(())
    }

    #[test]
    fn snmp_inventory_cache_hits_and_invalidates_on_reboot_identity_change_and_ttl() {
        let cache = SnmpInventoryCache::new(10, Duration::from_secs(60));
        let t0 = Instant::now();
        let sys = SnmpSystemInfo {
            sys_descr: Some("Cisco NX-OS 9.3".into()),
            sys_name: Some("core-sw-1".into()),
            sys_object_id: Some("1.3.6.1.4.1.9.12.3.1.3.1812".into()),
            sys_up_time_seconds: Some(10_000),
            ..SnmpSystemInfo::default()
        };
        let entity = Some(json!({ "manufacturer": "Cisco", "modelName": "N9K-C93180YC" }));
        cache.record("dev-1", &sys, entity.clone(), Vec::new(), t0);

        // Same run, higher uptime, within TTL -> cache hit.
        let mut sys_next = sys.clone();
        sys_next.sys_up_time_seconds = Some(10_060);
        let hit = cache.get_valid("dev-1", Some(&sys_next), t0 + Duration::from_secs(30));
        assert!(hit.is_some());
        assert_eq!(hit.and_then(|c| c.entity_info), entity);

        // Reboot (sysUpTime went backwards) -> cache invalidated.
        let mut sys_rebooted = sys.clone();
        sys_rebooted.sys_up_time_seconds = Some(120);
        assert!(cache
            .get_valid("dev-1", Some(&sys_rebooted), t0 + Duration::from_secs(40))
            .is_none());

        // Identity change (firmware upgrade changed sysDescr) -> cache invalidated.
        let mut sys_upgraded = sys_next.clone();
        sys_upgraded.sys_descr = Some("Cisco NX-OS 10.4".into());
        assert!(cache
            .get_valid("dev-1", Some(&sys_upgraded), t0 + Duration::from_secs(40))
            .is_none());

        // TTL expiry -> cache invalidated.
        assert!(cache
            .get_valid("dev-1", Some(&sys_next), t0 + Duration::from_secs(61))
            .is_none());
    }

    #[test]
    fn transceiver_and_fibre_channel_parsers_extract_dom_and_san_counters() -> TestResult {
        let ifaces = vec![
            SnmpInterface {
                interface_index: 101,
                name: "Ethernet1/1".to_string(),
                alias: None,
                is_operationally_up: true,
                is_administratively_up: true,
                mac_address: None,
                interface_type: Some(6),
                speed_in_bits_per_second: Some(10_000_000_000),
                in_octets: None,
                out_octets: None,
                in_errors: None,
                out_errors: None,
                in_discards: None,
                out_discards: None,
                fibre_channel: None,
            },
            SnmpInterface {
                interface_index: 201,
                name: "FC port 3/15".to_string(),
                alias: None,
                is_operationally_up: false,
                is_administratively_up: true,
                mac_address: None,
                interface_type: Some(FIBRE_CHANNEL_IF_TYPE),
                speed_in_bits_per_second: Some(32_000_000_000),
                in_octets: None,
                out_octets: None,
                in_errors: None,
                out_errors: None,
                in_discards: None,
                out_discards: None,
                fibre_channel: None,
            },
        ];

        // 1. Cisco ENTITY-SENSOR-MIB optical transceiver + thresholds.
        let ent_vbs = vec![
            vb("1.3.6.1.2.1.47.1.1.1.1.5.1000", SnmpValue::Integer(9)), // module
            vb(
                "1.3.6.1.2.1.47.1.1.1.1.7.1000",
                SnmpValue::OctetString(b"Ethernet1/1".to_vec()),
            ),
            vb(
                "1.3.6.1.2.1.47.1.1.1.1.12.1000",
                SnmpValue::OctetString(b"Finisar".to_vec()),
            ),
            vb(
                "1.3.6.1.2.1.47.1.1.1.1.13.1000",
                SnmpValue::OctetString(b"FTLX1475D3BCL".to_vec()),
            ),
            vb(
                "1.3.6.1.2.1.47.1.1.1.1.11.1000",
                SnmpValue::OctetString(b"SN-OPTIC-1".to_vec()),
            ),
            vb("1.3.6.1.2.1.47.1.1.1.1.4.1001", SnmpValue::Integer(1000)),
            vb("1.3.6.1.2.1.47.1.1.1.1.5.1001", SnmpValue::Integer(8)), // sensor
            vb(
                "1.3.6.1.2.1.47.1.1.1.1.2.1001",
                SnmpValue::OctetString(b"Ethernet1/1 Receive Power Sensor".to_vec()),
            ),
        ];
        let alias_vbs = vec![vb(
            "1.3.6.1.2.1.47.1.3.2.1.2.1000.0",
            SnmpValue::ObjectIdentifier("1.3.6.1.2.1.2.2.1.1.101".into()),
        )];
        let sensor_vbs = vec![
            vb("1.3.6.1.4.1.9.9.91.1.1.1.1.1.1001", SnmpValue::Integer(14)), // dBm
            vb("1.3.6.1.4.1.9.9.91.1.1.1.1.2.1001", SnmpValue::Integer(9)),  // units
            vb("1.3.6.1.4.1.9.9.91.1.1.1.1.3.1001", SnmpValue::Integer(1)),  // precision 1 -> /10
            vb("1.3.6.1.4.1.9.9.91.1.1.1.1.4.1001", SnmpValue::Integer(-45)), // -4.5 dBm
            vb("1.3.6.1.4.1.9.9.91.1.1.1.1.5.1001", SnmpValue::Integer(1)),  // ok
        ];
        let th_vbs = vec![
            vb(
                "1.3.6.1.4.1.9.9.91.1.2.1.1.2.1001.1",
                SnmpValue::Integer(20),
            ), // major (alarm)
            vb("1.3.6.1.4.1.9.9.91.1.2.1.1.3.1001.1", SnmpValue::Integer(2)), // <= (low)
            vb(
                "1.3.6.1.4.1.9.9.91.1.2.1.1.4.1001.1",
                SnmpValue::Integer(-140),
            ), // -14.0 dBm
        ];
        let xcvrs = parse_entity_sensor_transceivers(
            "CISCO-ENTITY-SENSOR-MIB",
            &ent_vbs,
            &alias_vbs,
            &sensor_vbs,
            &th_vbs,
            &ifaces,
        );
        assert_eq!(xcvrs.len(), 1);
        assert_eq!(xcvrs[0].interface_index, 101);
        assert_eq!(xcvrs[0].vendor.as_deref(), Some("Finisar"));
        assert_eq!(xcvrs[0].serial_number.as_deref(), Some("SN-OPTIC-1"));
        let rx = &xcvrs[0].measurements["rxPower"];
        assert_eq!(rx.readings[0].value, -4.5);
        assert_eq!(
            rx.thresholds.as_ref().and_then(|t| t.low_alarm),
            Some(-14.0)
        );

        // 2. Juniper DOM transceiver parser.
        let jnx = parse_juniper_dom_transceivers(&[
            vb(
                "1.3.6.1.4.1.2636.3.60.1.1.1.1.5.101",
                SnmpValue::Integer(-325),
            ), // -3.25 dBm
            vb(
                "1.3.6.1.4.1.2636.3.60.1.1.1.1.8.101",
                SnmpValue::Integer(38),
            ), // 38 C
        ]);
        assert_eq!(jnx.len(), 1);
        assert_eq!(jnx[0].measurements["rxPower"].readings[0].value, -3.25);
        assert_eq!(jnx[0].measurements["temperature"].readings[0].value, 38.0);

        // 3. Brocade SW-MIB + FCMGMT-MIB Fibre Channel parser (8-byte OCTET STRING counters).
        let sw_vbs = vec![
            vb("1.3.6.1.4.1.1588.2.1.1.1.6.2.1.3.16", SnmpValue::Integer(4)), // No light
            vb("1.3.6.1.4.1.1588.2.1.1.1.6.2.1.4.16", SnmpValue::Integer(2)), // Offline
            vb(
                "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.37.16",
                SnmpValue::OctetString(b"3/15".to_vec()),
            ),
            vb(
                "1.3.6.1.4.1.1588.2.1.1.1.6.2.1.39.16",
                SnmpValue::Integer(5),
            ), // E-Port
        ];
        let fc_stats = vec![
            vb(
                "1.3.6.1.3.94.4.5.1.40.1.16",
                SnmpValue::OctetString(vec![0, 0, 0, 0, 0, 0, 0x01, 0x05]), // 261 CRC errors
            ),
            vb(
                "1.3.6.1.3.94.4.5.1.43.1.16",
                SnmpValue::OctetString(vec![0, 0, 0, 0, 0, 0, 0, 7]), // 7 loss of signal
            ),
        ];
        let fc_map = parse_brocade_fibre_channel_ports(&sw_vbs, &fc_stats, &ifaces);
        let fc = fc_map
            .get(&201)
            .ok_or("expected joined FC port for ifIndex 201")?;
        assert_eq!(fc.port_type.as_deref(), Some("E"));
        assert_eq!(fc.down_reason.as_deref(), Some("No light"));
        assert_eq!(
            fc.counters.as_ref().and_then(|c| c.get("crcErrors")),
            Some(&261)
        );
        assert_eq!(
            fc.counters.as_ref().and_then(|c| c.get("lossOfSignal")),
            Some(&7)
        );
        Ok(())
    }

    #[test]
    fn snmp_v3_protocol_parsing_accepts_all_spellings_and_refuses_unknown() -> TestResult {
        // Auth spellings
        assert_eq!(parse_snmp_v3_auth_protocol("MD5")?, SnmpV3AuthProtocol::Md5);
        assert_eq!(
            parse_snmp_v3_auth_protocol(" sha ")?,
            SnmpV3AuthProtocol::Sha1
        );
        assert_eq!(
            parse_snmp_v3_auth_protocol("SHA1")?,
            SnmpV3AuthProtocol::Sha1
        );
        assert_eq!(
            parse_snmp_v3_auth_protocol("sha-1")?,
            SnmpV3AuthProtocol::Sha1
        );
        assert_eq!(
            parse_snmp_v3_auth_protocol("SHA256")?,
            SnmpV3AuthProtocol::Sha256
        );
        assert_eq!(
            parse_snmp_v3_auth_protocol("sha-256")?,
            SnmpV3AuthProtocol::Sha256
        );
        assert_eq!(
            parse_snmp_v3_auth_protocol("SHA512")?,
            SnmpV3AuthProtocol::Sha512
        );
        assert_eq!(
            parse_snmp_v3_auth_protocol("sha-512")?,
            SnmpV3AuthProtocol::Sha512
        );
        let bad_auth = parse_snmp_v3_auth_protocol("SHA384")
            .err()
            .ok_or("expected unknown auth protocol to fail")?;
        assert!(bad_auth.contains("SHA384"), "{bad_auth}");

        // Priv spellings
        assert_eq!(parse_snmp_v3_priv_protocol("DES")?, SnmpV3PrivProtocol::Des);
        assert_eq!(
            parse_snmp_v3_priv_protocol("aes")?,
            SnmpV3PrivProtocol::Aes128
        );
        assert_eq!(
            parse_snmp_v3_priv_protocol("AES128")?,
            SnmpV3PrivProtocol::Aes128
        );
        assert_eq!(
            parse_snmp_v3_priv_protocol("aes-128")?,
            SnmpV3PrivProtocol::Aes128
        );
        assert_eq!(
            parse_snmp_v3_priv_protocol("AESCFB128")?,
            SnmpV3PrivProtocol::Aes128
        );
        assert_eq!(
            parse_snmp_v3_priv_protocol("aes192")?,
            SnmpV3PrivProtocol::Aes192
        );
        assert_eq!(
            parse_snmp_v3_priv_protocol("AES-192")?,
            SnmpV3PrivProtocol::Aes192
        );
        assert_eq!(
            parse_snmp_v3_priv_protocol("aescfb192")?,
            SnmpV3PrivProtocol::Aes192
        );
        assert_eq!(
            parse_snmp_v3_priv_protocol("aes256")?,
            SnmpV3PrivProtocol::Aes256
        );
        assert_eq!(
            parse_snmp_v3_priv_protocol("AES-256")?,
            SnmpV3PrivProtocol::Aes256
        );
        assert_eq!(
            parse_snmp_v3_priv_protocol("aescfb256")?,
            SnmpV3PrivProtocol::Aes256
        );
        let bad_priv = parse_snmp_v3_priv_protocol("3DES")
            .err()
            .ok_or("expected unknown priv protocol to fail")?;
        assert!(bad_priv.contains("3DES"), "{bad_priv}");

        // Missing auth/priv keys rejected explicitly
        assert!(parse_snmp_v3_auth(&json!({
            "username": "ops",
            "securityLevel": "authNoPriv",
            "authProtocol": "SHA-512"
        }))
        .is_err());
        assert!(parse_snmp_v3_auth(&json!({
            "username": "ops",
            "securityLevel": "authPriv",
            "authProtocol": "SHA-256",
            "authKey": "secret",
            "privProtocol": "DES"
        }))
        .is_err());
        Ok(())
    }

    #[tokio::test]
    async fn snmp_v3_refuses_unrecognized_protocols_instead_of_downgrading() -> TestResult {
        let cfg_bad_auth = SnmpPollConfig::from_json(&json!({
            "snmpVersion": "3",
            "hostname": "127.0.0.1",
            "port": 161,
            "timeout": 500,
            "retries": 0,
            "snmpV3Auth": {
                "securityLevel": "authNoPriv",
                "username": "ops",
                "authProtocol": "BLAKE2B",
                "authKey": "auth-secret"
            }
        }));
        let res_auth = poll_snmp_monitor(&cfg_bad_auth).await;
        assert!(!res_auth.is_online);
        assert!(
            res_auth.failure_cause.contains("BLAKE2B"),
            "{}",
            res_auth.failure_cause
        );

        let cfg_bad_priv = SnmpPollConfig::from_json(&json!({
            "snmpVersion": "3",
            "hostname": "127.0.0.1",
            "port": 161,
            "timeout": 500,
            "retries": 0,
            "snmpV3Auth": {
                "securityLevel": "authPriv",
                "username": "ops",
                "authProtocol": "SHA-512",
                "authKey": "auth-secret",
                "privProtocol": "CHACHA20",
                "privKey": "priv-secret"
            }
        }));
        let res_priv = poll_snmp_monitor(&cfg_bad_priv).await;
        assert!(!res_priv.is_online);
        assert!(
            res_priv.failure_cause.contains("CHACHA20"),
            "{}",
            res_priv.failure_cause
        );
        Ok(())
    }

    #[test]
    fn snmp_v3_sha512_auth_and_des_priv_roundtrip() -> TestResult {
        let engine_id = hex::decode("80001370010a000001")?;
        let auth_key =
            localize_snmp_v3_key("sha512-auth-pass", &engine_id, SnmpV3AuthProtocol::Sha512);
        assert_eq!(auth_key.len(), 64);

        let priv_key = localize_snmp_v3_priv_key(
            "des-priv-pass",
            &engine_id,
            SnmpV3AuthProtocol::Sha512,
            SnmpV3PrivProtocol::Des,
        );
        assert_eq!(priv_key.len(), 16);

        let salt = [0x00, 0x00, 0x00, 0x05, 0xde, 0xad, 0xbe, 0xef];
        let vbs = vec![vb(
            "1.3.6.1.2.1.1.1.0",
            SnmpValue::OctetString(b"Legacy DES+SHA512 Switch".to_vec()),
        )];
        let packet = encode_snmp_v3_priv_pdu_message(
            777,
            &engine_id,
            5,
            4200,
            "desuser",
            "default",
            Some((SnmpV3AuthProtocol::Sha512, &auth_key)),
            Some((SnmpV3PrivProtocol::Des, &priv_key, salt)),
            PDU_GET_RESPONSE,
            777,
            0,
            0,
            &vbs,
        )?;

        assert!(
            !packet
                .windows(b"Legacy DES+SHA512 Switch".len())
                .any(|w| w == b"Legacy DES+SHA512 Switch"),
            "DES authPriv packet leaked plaintext"
        );

        let env = decode_snmp_v3_envelope(&packet)?;
        assert_eq!(env.auth_params.len(), 48);
        assert!(verify_snmp_v3_hmac(
            &packet,
            &env.auth_params,
            &auth_key,
            SnmpV3AuthProtocol::Sha512
        ));

        let decoded = decode_snmp_v3_scoped_pdu(&env, Some((SnmpV3PrivProtocol::Des, &priv_key)))?;
        assert_eq!(decoded.varbinds, vbs);
        Ok(())
    }

    #[tokio::test]
    async fn snmp_v3_sha512_des_live_poll_and_not_in_time_windows_retry() -> TestResult {
        let engine_id = hex::decode("80001f880102030405")?;
        let auth_alg = SnmpV3AuthProtocol::Sha512;
        let priv_alg = SnmpV3PrivProtocol::Des;
        let auth_key = localize_snmp_v3_key("sha512-secret", &engine_id, auth_alg);
        let priv_key = localize_snmp_v3_priv_key("des-secret", &engine_id, auth_alg, priv_alg);

        let sock = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = sock.local_addr()?;
        let eng_c = engine_id.clone();
        let ak_c = auth_key.clone();
        let pk_c = priv_key.clone();

        let agent = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            let mut saw_time_window_retry = false;
            for _ in 0..3 {
                let Ok((n, peer)) = sock.recv_from(&mut buf).await else {
                    break;
                };
                let Ok(env) = decode_snmp_v3_envelope(&buf[..n]) else {
                    continue;
                };
                if env.engine_id.is_empty() {
                    // 1. Engine discovery Report PDU (with boots=0, time=0 so next call triggers time-window sync)
                    if let Ok(rep) = encode_snmp_v3_pdu_message(
                        env.msg_id,
                        &eng_c,
                        0,
                        0,
                        "",
                        "",
                        None,
                        PDU_REPORT,
                        0, // Real snmpd often sets request_id=0 in Report PDUs!
                        0,
                        0,
                        &[vb("1.3.6.1.6.3.15.1.1.4.0", SnmpValue::Counter32(1))],
                    ) {
                        let _ = sock.send_to(&rep, peer).await;
                    }
                    continue;
                }
                if !verify_snmp_v3_hmac(&buf[..n], &env.auth_params, &ak_c, auth_alg) {
                    continue;
                }
                if !saw_time_window_retry && env.engine_boots != 9 {
                    saw_time_window_retry = true;
                    // 2. First authenticated request gets usmStatsNotInTimeWindows with boots=9, time=321
                    if let Ok(rep) = encode_snmp_v3_pdu_message(
                        env.msg_id,
                        &eng_c,
                        9,
                        321,
                        &env.user_name,
                        "",
                        Some((auth_alg, &ak_c)),
                        PDU_REPORT,
                        0,
                        0,
                        0,
                        &[vb("1.3.6.1.6.3.15.1.1.2.0", SnmpValue::Counter32(1))],
                    ) {
                        let _ = sock.send_to(&rep, peer).await;
                    }
                    continue;
                }
                // 3. Retried DES-encrypted request with boots=9, time=321 -> reply encrypted with DES+SHA512!
                if let Ok(req) = decode_snmp_v3_scoped_pdu(&env, Some((priv_alg, &pk_c))) {
                    let salt = [0x00, 0x00, 0x00, 0x09, 0x11, 0x22, 0x33, 0x44];
                    if let Ok(resp) = encode_snmp_v3_priv_pdu_message(
                        req.request_id,
                        &eng_c,
                        9,
                        321,
                        &env.user_name,
                        "",
                        Some((auth_alg, &ak_c)),
                        Some((priv_alg, &pk_c, salt)),
                        PDU_GET_RESPONSE,
                        req.request_id,
                        0,
                        0,
                        &[vb(
                            "1.3.6.1.2.1.1.1.0",
                            SnmpValue::OctetString(b"DES+SHA512 UPS".to_vec()),
                        )],
                    ) {
                        let _ = sock.send_to(&resp, peer).await;
                    }
                }
            }
        });

        let mut cfg = SnmpPollConfig::from_json(&json!({
            "snmpVersion": "3",
            "hostname": "127.0.0.1",
            "port": addr.port(),
            "timeout": 2000,
            "retries": 0,
            "snmpV3Auth": {
                "securityLevel": "authPriv",
                "username": "upsops",
                "authProtocol": "SHA-512",
                "authKey": "sha512-secret",
                "privProtocol": "DES",
                "privKey": "des-secret"
            },
            "oids": [{ "oid": "1.3.6.1.2.1.1.1.0", "name": "sysDescr" }]
        }));
        cfg.read_system_info = false;

        let res = poll_snmp_monitor(&cfg).await;
        let _ = agent.await;
        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(res.oid_responses.len(), 1);
        assert_eq!(res.oid_responses[0].value, json!("DES+SHA512 UPS"));
        Ok(())
    }

    #[tokio::test]
    async fn snmp_v1_never_queries_engine_id_separates_system_oids_and_falls_back_per_oid(
    ) -> TestResult {
        let sock = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = sock.local_addr()?;
        let saw_engine_id = Arc::new(AtomicBool::new(false));
        let saw_combined_user_and_sys = Arc::new(AtomicBool::new(false));
        let saw_eid_c = Arc::clone(&saw_engine_id);
        let saw_comb_c = Arc::clone(&saw_combined_user_and_sys);
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();

        let agent = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    recv = sock.recv_from(&mut buf) => {
                        let Ok((n, peer)) = recv else { break };
                        let Ok(req) = decode_snmp_message(&buf[..n]) else { continue };
                        let oids: Vec<&str> = req.varbinds.iter().map(|v| v.oid.as_str()).collect();
                        if oids.contains(&SNMP_ENGINE_ID_OID) {
                            saw_eid_c.store(true, AtomicOrdering::SeqCst);
                        }
                        if oids.contains(&"1.3.6.1.4.1.318.1.1.1.2.2.1.0")
                            && oids.iter().any(|o| o.starts_with("1.3.6.1.2.1.1."))
                        {
                            saw_comb_c.store(true, AtomicOrdering::SeqCst);
                        }
                        // Simulate a strict SNMPv1 UPS agent that does NOT implement sysContact (.4)
                        // or sysLocation (.6) — returns error-status=2 (noSuchName) for the whole PDU!
                        if let Some((idx, _)) = oids.iter().enumerate().find(|(_, o)| {
                            matches!(**o, "1.3.6.1.2.1.1.4.0" | "1.3.6.1.2.1.1.6.0" | SNMP_ENGINE_ID_OID)
                        }) {
                            if let Ok(err_pkt) = encode_snmp_v1_v2c_message(
                                SnmpVersion::V1,
                                "public",
                                PDU_GET_RESPONSE,
                                req.request_id,
                                2,
                                (idx + 1) as i64,
                                &req.varbinds,
                            ) {
                                let _ = sock.send_to(&err_pkt, peer).await;
                            }
                            continue;
                        }
                        let reply_vbs: Vec<SnmpVarbind> = oids
                            .iter()
                            .map(|&oid| match oid {
                                "1.3.6.1.4.1.318.1.1.1.2.2.1.0" => vb(oid, SnmpValue::Gauge32(100)),
                                "1.3.6.1.2.1.1.1.0" => {
                                    vb(oid, SnmpValue::OctetString(b"APC Smart-UPS v1".to_vec()))
                                }
                                "1.3.6.1.2.1.1.2.0" => {
                                    vb(oid, SnmpValue::ObjectIdentifier("1.3.6.1.4.1.318".into()))
                                }
                                "1.3.6.1.2.1.1.3.0" => vb(oid, SnmpValue::TimeTicks(90_000)),
                                "1.3.6.1.2.1.1.5.0" => {
                                    vb(oid, SnmpValue::OctetString(b"ups-rack-a".to_vec()))
                                }
                                _ => vb(oid, SnmpValue::Null),
                            })
                            .collect();
                        if let Ok(pkt) = encode_snmp_v1_v2c_message(
                            SnmpVersion::V1,
                            "public",
                            PDU_GET_RESPONSE,
                            req.request_id,
                            0,
                            0,
                            &reply_vbs,
                        ) {
                            let _ = sock.send_to(&pkt, peer).await;
                        }
                    }
                }
            }
        });

        let cfg = SnmpPollConfig::from_json(&json!({
            "snmpVersion": "1",
            "hostname": "127.0.0.1",
            "port": addr.port(),
            "communityString": "public",
            "timeout": 2000,
            "retries": 0,
            "oids": [{ "oid": "1.3.6.1.4.1.318.1.1.1.2.2.1.0", "name": "BatteryCapacity" }]
        }));
        let res = poll_snmp_monitor(&cfg).await;
        let _ = stop_tx.send(());
        let _ = agent.await;

        assert!(
            res.is_online,
            "v1 UPS must be online: {}",
            res.failure_cause
        );
        assert!(
            !saw_engine_id.load(AtomicOrdering::SeqCst),
            "SNMPv1 poll must NEVER request snmpEngineID"
        );
        assert!(
            !saw_combined_user_and_sys.load(AtomicOrdering::SeqCst),
            "user OIDs must NEVER be combined with SYSTEM_GROUP_OIDS"
        );
        assert_eq!(res.oid_responses.len(), 1);
        assert_eq!(res.oid_responses[0].value, json!(100));
        let sys = res
            .system_info
            .ok_or("expected system_info via v1 fallback")?;
        assert_eq!(sys.sys_descr.as_deref(), Some("APC Smart-UPS v1"));
        assert_eq!(sys.sys_name.as_deref(), Some("ups-rack-a"));
        assert_eq!(sys.sys_up_time_seconds, Some(900));
        assert_eq!(sys.sys_location, None);
        assert_eq!(sys.snmp_engine_id, None);
        Ok(())
    }

    #[tokio::test]
    async fn snmp_v3_no_auth_no_priv_discovers_engine_and_report_pdu_fails_offline() -> TestResult {
        let engine_id = hex::decode("80001f8801aa00bb")?;
        let sock = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = sock.local_addr()?;
        let eng_c = engine_id.clone();
        let saw_discovery = Arc::new(AtomicBool::new(false));
        let saw_disc_c = Arc::clone(&saw_discovery);
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();

        let agent = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    recv = sock.recv_from(&mut buf) => {
                        let Ok((n, peer)) = recv else { break };
                        let Ok(env) = decode_snmp_v3_envelope(&buf[..n]) else { continue };
                        if env.engine_id.is_empty() {
                            saw_disc_c.store(true, AtomicOrdering::SeqCst);
                            if let Ok(rep) = encode_snmp_v3_pdu_message(
                                env.msg_id,
                                &eng_c,
                                2,
                                500,
                                "",
                                "",
                                None,
                                PDU_REPORT,
                                0,
                                0,
                                0,
                                &[vb("1.3.6.1.6.3.15.1.1.4.0", SnmpValue::Counter32(1))],
                            ) {
                                let _ = sock.send_to(&rep, peer).await;
                            }
                            continue;
                        }
                        let Ok(req) = decode_snmp_v3_scoped_pdu(&env, None) else { continue };
                        if env.user_name == "good-noauth" {
                            if let Ok(resp) = encode_snmp_v3_pdu_message(
                                req.request_id,
                                &eng_c,
                                2,
                                500,
                                &env.user_name,
                                "",
                                None,
                                PDU_GET_RESPONSE,
                                req.request_id,
                                0,
                                0,
                                &[vb(
                                    "1.3.6.1.2.1.1.1.0",
                                    SnmpValue::OctetString(b"NoAuth Switch".to_vec()),
                                )],
                            ) {
                                let _ = sock.send_to(&resp, peer).await;
                            }
                        } else {
                            // Wrong user / wrong digest -> return Report PDU (0xA8) echoing request_id
                            let oid = if env.user_name == "bad-digest" {
                                "1.3.6.1.6.3.15.1.1.5.0"
                            } else {
                                "1.3.6.1.6.3.15.1.1.3.0"
                            };
                            if let Ok(rep) = encode_snmp_v3_pdu_message(
                                req.request_id,
                                &eng_c,
                                2,
                                500,
                                &env.user_name,
                                "",
                                None,
                                PDU_REPORT,
                                req.request_id,
                                0,
                                0,
                                &[vb(oid, SnmpValue::Counter32(1))],
                            ) {
                                let _ = sock.send_to(&rep, peer).await;
                            }
                        }
                    }
                }
            }
        });

        // 1. Valid noAuthNoPriv runs engine discovery and succeeds + populates snmpEngineId!
        let cfg_ok = SnmpPollConfig::from_json(&json!({
            "snmpVersion": "3",
            "hostname": "127.0.0.1",
            "port": addr.port(),
            "timeout": 2000,
            "retries": 0,
            "snmpV3Auth": {
                "securityLevel": "noAuthNoPriv",
                "username": "good-noauth"
            },
            "oids": [{ "oid": "1.3.6.1.2.1.1.1.0" }]
        }));
        let res_ok = poll_snmp_monitor(&cfg_ok).await;
        assert!(res_ok.is_online, "{}", res_ok.failure_cause);
        assert!(
            saw_discovery.load(AtomicOrdering::SeqCst),
            "noAuthNoPriv must run engine discovery"
        );
        assert_eq!(
            res_ok
                .system_info
                .as_ref()
                .and_then(|s| s.snmp_engine_id.as_deref()),
            Some("80001F8801AA00BB")
        );

        // 2. Unknown user Report PDU (0xA8) MUST return isOnline=false naming usmStatsUnknownUserNames!
        let cfg_bad_user = SnmpPollConfig::from_json(&json!({
            "snmpVersion": "3",
            "hostname": "127.0.0.1",
            "port": addr.port(),
            "timeout": 2000,
            "retries": 0,
            "snmpV3Auth": {
                "securityLevel": "noAuthNoPriv",
                "username": "ghost-user"
            },
            "oids": [{ "oid": "1.3.6.1.2.1.1.1.0" }]
        }));
        let res_bad_user = poll_snmp_monitor(&cfg_bad_user).await;
        assert!(!res_bad_user.is_online);
        assert!(
            res_bad_user
                .failure_cause
                .contains("usmStatsUnknownUserNames"),
            "{}",
            res_bad_user.failure_cause
        );

        // 3. Wrong digest Report PDU (0xA8) MUST return isOnline=false naming usmStatsWrongDigests!
        let cfg_bad_digest = SnmpPollConfig::from_json(&json!({
            "snmpVersion": "3",
            "hostname": "127.0.0.1",
            "port": addr.port(),
            "timeout": 2000,
            "retries": 0,
            "snmpV3Auth": {
                "securityLevel": "authNoPriv",
                "username": "bad-digest",
                "authProtocol": "SHA256",
                "authKey": "wrong-pass"
            },
            "oids": [{ "oid": "1.3.6.1.2.1.1.1.0" }]
        }));
        let res_bad_digest = poll_snmp_monitor(&cfg_bad_digest).await;
        assert!(!res_bad_digest.is_online);
        assert!(
            res_bad_digest
                .failure_cause
                .contains("usmStatsWrongDigests"),
            "{}",
            res_bad_digest.failure_cause
        );

        // 4. walk_oid_tree classifies Report PDU as kind="authentication", authentication_reason="wrongDigest".
        let walk_res = walk_oid_tree(
            &cfg_bad_digest,
            &SnmpWalkRequest {
                root_oid: "1.3.6.1.2.1.1".to_string(),
                after_oid: None,
                max_oids: 10,
                time_budget_in_ms: 2000,
                request_timeout_in_ms: 1000,
                max_repetitions: 10,
                pause_between_requests_in_ms: 0,
            },
        )
        .await;
        assert_eq!(walk_res.stop_reason, "failed");
        let failure = walk_res.failure.ok_or("expected walk failure")?;
        assert_eq!(failure.kind, "authentication");
        assert_eq!(
            failure.authentication_reason.as_deref(),
            Some("wrongDigest")
        );

        let _ = stop_tx.send(());
        let _ = agent.await;
        Ok(())
    }

    #[tokio::test]
    async fn snmp_v3_rejects_tampered_response_hmac() -> TestResult {
        let engine_id = hex::decode("80001f8801001122")?;
        let auth_key = localize_snmp_v3_key("real-secret", &engine_id, SnmpV3AuthProtocol::Sha256);
        let wrong_key =
            localize_snmp_v3_key("forged-secret", &engine_id, SnmpV3AuthProtocol::Sha256);

        let sock = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = sock.local_addr()?;
        let eng_c = engine_id.clone();
        let wk_c = wrong_key.clone();

        let agent = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            if let Ok((n, peer)) = sock.recv_from(&mut buf).await {
                if let Ok(req) = decode_snmp_message(&buf[..n]) {
                    // Reply signed with WRONG key!
                    if let Ok(forged) = encode_snmp_v3_pdu_message(
                        req.request_id,
                        &eng_c,
                        1,
                        10,
                        "netops",
                        "",
                        Some((SnmpV3AuthProtocol::Sha256, &wk_c)),
                        PDU_GET_RESPONSE,
                        req.request_id,
                        0,
                        0,
                        &[vb(
                            "1.3.6.1.2.1.1.1.0",
                            SnmpValue::OctetString(b"Spoofed".to_vec()),
                        )],
                    ) {
                        let _ = sock.send_to(&forged, peer).await;
                    }
                }
            }
        });

        let _ = auth_key;
        let mut cfg = SnmpPollConfig::from_json(&json!({
            "snmpVersion": "3",
            "hostname": "127.0.0.1",
            "port": addr.port(),
            "timeout": 1500,
            "retries": 0,
            "snmpV3Auth": {
                "securityLevel": "authNoPriv",
                "username": "netops",
                "authProtocol": "SHA-256",
                "authKey": "real-secret",
                "engineId": "80001f8801001122"
            },
            "oids": [{ "oid": "1.3.6.1.2.1.1.1.0" }]
        }));
        cfg.read_system_info = false;

        let res = poll_snmp_monitor(&cfg).await;
        let _ = agent.await;
        assert!(!res.is_online);
        assert!(
            res.failure_cause.contains("HMAC verification failed"),
            "{}",
            res.failure_cause
        );
        Ok(())
    }

    #[tokio::test]
    async fn large_switch_per_column_if_mib_walk_exceeds_250_interfaces_without_truncation(
    ) -> TestResult {
        // 300 interfaces x 17 columns = 5,100 varbinds (previously truncated at 4,096!)
        let mut tree = vec![vb(
            "1.3.6.1.2.1.1.1.0",
            SnmpValue::OctetString(b"Chassis Switch 300p".to_vec()),
        )];
        for idx in 1..=300u32 {
            tree.push(vb(
                &format!("1.3.6.1.2.1.2.2.1.2.{idx}"),
                SnmpValue::OctetString(format!("Ethernet{idx}").into_bytes()),
            ));
            tree.push(vb(
                &format!("1.3.6.1.2.1.2.2.1.3.{idx}"),
                SnmpValue::Integer(6),
            ));
            tree.push(vb(
                &format!("1.3.6.1.2.1.2.2.1.7.{idx}"),
                SnmpValue::Integer(1),
            ));
            tree.push(vb(
                &format!("1.3.6.1.2.1.2.2.1.8.{idx}"),
                SnmpValue::Integer(1),
            ));
            tree.push(vb(
                &format!("1.3.6.1.2.1.2.2.1.10.{idx}"),
                SnmpValue::Counter32(idx * 100),
            ));
            tree.push(vb(
                &format!("1.3.6.1.2.1.2.2.1.16.{idx}"),
                SnmpValue::Counter32(idx * 200),
            ));
            tree.push(vb(
                &format!("1.3.6.1.2.1.2.2.1.20.{idx}"),
                SnmpValue::Counter32(idx),
            ));
            tree.push(vb(
                &format!("1.3.6.1.2.1.31.1.1.1.1.{idx}"),
                SnmpValue::OctetString(format!("Et1/{idx}").into_bytes()),
            ));
            tree.push(vb(
                &format!("1.3.6.1.2.1.31.1.1.1.6.{idx}"),
                SnmpValue::Counter64(u64::from(idx) * 10_000),
            ));
            tree.push(vb(
                &format!("1.3.6.1.2.1.31.1.1.1.10.{idx}"),
                SnmpValue::Counter64(u64::from(idx) * 20_000),
            ));
            tree.push(vb(
                &format!("1.3.6.1.2.1.31.1.1.1.15.{idx}"),
                SnmpValue::Gauge32(10_000),
            ));
        }
        tree.sort_by(|a, b| compare_oid_str(&a.oid, &b.oid));
        let (addr, handle, stop) = spawn_mock_snmp_walk_agent(tree).await?;

        let cfg = SnmpPollConfig::from_json(&json!({
            "snmpVersion": "2c",
            "hostname": "127.0.0.1",
            "port": addr.port(),
            "communityString": "public",
            "timeout": 5000,
            "retries": 0,
            "monitorInterfaces": true,
            "oids": [{ "oid": "1.3.6.1.2.1.1.1.0" }]
        }));
        let res = poll_snmp_monitor(&cfg).await;
        let _ = stop.send(());
        let _ = handle.await;

        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(res.interface_walk_failure, None);
        let ifaces = res.interfaces.ok_or("expected interfaces")?;
        assert_eq!(ifaces.len(), 300);
        let last = ifaces.last().ok_or("expected 300th interface")?;
        assert_eq!(last.interface_index, 300);
        assert_eq!(last.name, "Et1/300");
        assert!(last.is_operationally_up);
        assert!(last.is_administratively_up);
        assert_eq!(last.in_octets, Some(3_000_000));
        assert_eq!(last.out_octets, Some(6_000_000));
        assert_eq!(last.out_errors, Some(300));
        assert_eq!(last.speed_in_bits_per_second, Some(10_000_000_000));
        Ok(())
    }

    #[tokio::test]
    async fn polls_lldp_cdp_arp_fdb_base_port_and_serializes_node_wire_keys() -> TestResult {
        let mut tree = vec![
            vb(
                "1.3.6.1.2.1.1.1.0",
                SnmpValue::OctetString(b"Campus Switch".to_vec()),
            ),
            vb(
                "1.3.6.1.2.1.1.2.0",
                SnmpValue::ObjectIdentifier("1.3.6.1.4.1.2636.1.1".into()), // Juniper
            ),
            vb("1.3.6.1.2.1.1.3.0", SnmpValue::TimeTicks(50_000)),
            // IF-MIB port 10
            vb(
                "1.3.6.1.2.1.2.2.1.2.10",
                SnmpValue::OctetString(b"ge-0/0/10".to_vec()),
            ),
            vb("1.3.6.1.2.1.2.2.1.7.10", SnmpValue::Integer(1)),
            vb("1.3.6.1.2.1.2.2.1.8.10", SnmpValue::Integer(1)),
            // LLDP neighbor on localPort 10 (timeMark=100, localPort=10, remIdx=1)
            vb(
                "1.0.8802.1.1.2.1.4.1.1.5.100.10.1",
                SnmpValue::OctetString(vec![0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]),
            ),
            vb(
                "1.0.8802.1.1.2.1.4.1.1.7.100.10.1",
                SnmpValue::OctetString(b"Gi1/0/24".to_vec()),
            ),
            vb(
                "1.0.8802.1.1.2.1.4.1.1.9.100.10.1",
                SnmpValue::OctetString(b"core-rtr-01".to_vec()),
            ),
            // LLDP management address (different timeMark=200 to prove join ignores timeMark!)
            vb(
                "1.0.8802.1.1.2.1.4.2.1.3.200.10.1.1.4.10.20.30.40",
                SnmpValue::Integer(2),
            ),
            // CDP neighbor on local ifIndex 10, deviceIndex 1
            vb("1.3.6.1.4.1.9.9.23.1.2.1.1.3.10.1", SnmpValue::Integer(1)),
            vb(
                "1.3.6.1.4.1.9.9.23.1.2.1.1.4.10.1",
                SnmpValue::OctetString(vec![10, 20, 30, 50]),
            ),
            vb(
                "1.3.6.1.4.1.9.9.23.1.2.1.1.6.10.1",
                SnmpValue::OctetString(b"ap-floor-2".to_vec()),
            ),
            vb(
                "1.3.6.1.4.1.9.9.23.1.2.1.1.7.10.1",
                SnmpValue::OctetString(b"GigabitEthernet0".to_vec()),
            ),
            vb(
                "1.3.6.1.4.1.9.9.23.1.2.1.1.8.10.1",
                SnmpValue::OctetString(b"cisco AIR-AP2802I".to_vec()),
            ),
            // ARP entries: dynamic (kept) + invalid (skipped)
            vb(
                "1.3.6.1.2.1.4.22.1.1.10.192.168.1.50",
                SnmpValue::Integer(10),
            ),
            vb(
                "1.3.6.1.2.1.4.22.1.2.10.192.168.1.50",
                SnmpValue::OctetString(vec![0x00, 0x11, 0x22, 0x33, 0x44, 0x55]),
            ),
            vb(
                "1.3.6.1.2.1.4.22.1.3.10.192.168.1.50",
                SnmpValue::IpAddress(Ipv4Addr::new(192, 168, 1, 50)),
            ),
            vb(
                "1.3.6.1.2.1.4.22.1.4.10.192.168.1.50",
                SnmpValue::Integer(3),
            ),
            vb(
                "1.3.6.1.2.1.4.22.1.1.10.192.168.1.99",
                SnmpValue::Integer(10),
            ),
            vb(
                "1.3.6.1.2.1.4.22.1.2.10.192.168.1.99",
                SnmpValue::OctetString(vec![0x00, 0x11, 0x22, 0x33, 0x44, 0x66]),
            ),
            vb(
                "1.3.6.1.2.1.4.22.1.4.10.192.168.1.99",
                SnmpValue::Integer(2),
            ), // invalid
            // Q-BRIDGE FDB entry: VLAN 100, MAC 00:11:22:33:44:55, bridgePort 5, learned(3)
            vb(
                "1.3.6.1.2.1.17.7.1.2.2.1.2.100.0.17.34.51.68.85",
                SnmpValue::Integer(5),
            ),
            vb(
                "1.3.6.1.2.1.17.7.1.2.2.1.3.100.0.17.34.51.68.85",
                SnmpValue::Integer(3),
            ),
            // Self entry (status=4) must be skipped
            vb(
                "1.3.6.1.2.1.17.7.1.2.2.1.2.100.0.17.34.51.68.86",
                SnmpValue::Integer(5),
            ),
            vb(
                "1.3.6.1.2.1.17.7.1.2.2.1.3.100.0.17.34.51.68.86",
                SnmpValue::Integer(4),
            ),
            // dot1dBasePortIfIndex: bridgePort 5 -> ifIndex 10
            vb("1.3.6.1.2.1.17.1.4.1.2.5", SnmpValue::Integer(10)),
            // Juniper DOM transceiver on ifIndex 10
            vb(
                "1.3.6.1.4.1.2636.3.60.1.1.1.1.5.10",
                SnmpValue::Integer(-250),
            ),
        ];
        tree.sort_by(|a, b| compare_oid_str(&a.oid, &b.oid));
        let (addr, handle, stop) = spawn_mock_snmp_walk_agent(tree).await?;

        let cfg = SnmpPollConfig::from_json(&json!({
            "snmpVersion": "2c",
            "hostname": "127.0.0.1",
            "port": addr.port(),
            "communityString": "public",
            "timeout": 2000,
            "retries": 0,
            "monitorInterfaces": true,
            "collectEndpoints": true,
            "collectTransceivers": true,
            "oids": [{ "oid": "1.3.6.1.2.1.1.1.0" }]
        }));
        let res = poll_snmp_monitor(&cfg).await;
        let _ = stop.send(());
        let _ = handle.await;

        assert!(res.is_online, "{}", res.failure_cause);

        let lldp = res
            .lldp_neighbors
            .as_ref()
            .ok_or("expected lldpNeighbors")?;
        assert_eq!(lldp.len(), 1);
        assert_eq!(lldp[0].local_interface_index, Some(10));
        assert_eq!(lldp[0].remote_sys_name.as_deref(), Some("core-rtr-01"));
        assert_eq!(lldp[0].remote_port_id.as_deref(), Some("Gi1/0/24"));
        assert_eq!(lldp[0].remote_ip_address.as_deref(), Some("10.20.30.40"));

        let cdp = res.cdp_neighbors.as_ref().ok_or("expected cdpNeighbors")?;
        assert_eq!(cdp.len(), 1);
        assert_eq!(cdp[0].local_interface_index, Some(10));
        assert_eq!(cdp[0].remote_device_id.as_deref(), Some("ap-floor-2"));
        assert_eq!(cdp[0].remote_platform.as_deref(), Some("cisco AIR-AP2802I"));
        assert_eq!(cdp[0].remote_ip_address.as_deref(), Some("10.20.30.50"));

        let arp = res.arp_entries.as_ref().ok_or("expected arpEntries")?;
        assert_eq!(arp.len(), 1);
        assert_eq!(arp[0].ip_address, "192.168.1.50");
        assert_eq!(arp[0].mac_address, "00:11:22:33:44:55");
        assert_eq!(arp[0].interface_index, 10);
        assert_eq!(arp[0].entry_type.as_deref(), Some("dynamic"));

        let fdb = res.fdb_entries.as_ref().ok_or("expected fdbEntries")?;
        assert_eq!(fdb.len(), 1);
        assert_eq!(fdb[0].mac_address, "00:11:22:33:44:55");
        assert_eq!(fdb[0].bridge_port, 5);
        assert_eq!(fdb[0].interface_index, Some(10));
        assert_eq!(fdb[0].vlan_id, Some(100));
        assert_eq!(fdb[0].status.as_deref(), Some("learned"));

        assert_eq!(res.transceiver_source.as_deref(), Some("JUNIPER-DOM-MIB"));
        assert_eq!(res.transceiver_walk_failure, None);

        // Verify exact Node wire JSON keys!
        let wire_json = serde_json::to_value(&res)?;
        assert!(wire_json.get("transceiverResults").is_some());
        assert!(wire_json.get("transceivers").is_none());
        assert_eq!(wire_json["transceiverSource"], json!("JUNIPER-DOM-MIB"));
        assert!(wire_json.get("lldpNeighbors").is_some());
        assert!(wire_json.get("cdpNeighbors").is_some());
        assert!(wire_json.get("arpEntries").is_some());
        assert!(wire_json.get("fdbEntries").is_some());

        // Also test BRIDGE-MIB dot1dTpFdbTable fallback when Q-BRIDGE is absent!
        let mut dot1d_tree = vec![
            vb("1.3.6.1.2.1.1.3.0", SnmpValue::TimeTicks(1000)),
            vb(
                "1.3.6.1.2.1.17.4.3.1.1.0.17.34.51.68.119",
                SnmpValue::OctetString(vec![0x00, 0x11, 0x22, 0x33, 0x44, 0x77]),
            ),
            vb(
                "1.3.6.1.2.1.17.4.3.1.2.0.17.34.51.68.119",
                SnmpValue::Integer(8),
            ),
            vb(
                "1.3.6.1.2.1.17.4.3.1.3.0.17.34.51.68.119",
                SnmpValue::Integer(3),
            ),
            vb("1.3.6.1.2.1.17.1.4.1.2.8", SnmpValue::Integer(24)),
        ];
        dot1d_tree.sort_by(|a, b| compare_oid_str(&a.oid, &b.oid));
        let (addr2, handle2, stop2) = spawn_mock_snmp_walk_agent(dot1d_tree).await?;
        let cfg2 = SnmpPollConfig::from_json(&json!({
            "snmpVersion": "2c",
            "hostname": "127.0.0.1",
            "port": addr2.port(),
            "communityString": "public",
            "timeout": 2000,
            "retries": 0,
            "collectEndpoints": true
        }));
        let res2 = poll_snmp_monitor(&cfg2).await;
        let _ = stop2.send(());
        let _ = handle2.await;
        assert!(res2.is_online, "{}", res2.failure_cause);
        let fdb2 = res2.fdb_entries.ok_or("expected BRIDGE fallback fdb")?;
        assert_eq!(fdb2.len(), 1);
        assert_eq!(fdb2[0].mac_address, "00:11:22:33:44:77");
        assert_eq!(fdb2[0].bridge_port, 8);
        assert_eq!(fdb2[0].interface_index, Some(24));
        assert_eq!(fdb2[0].vlan_id, None);
        Ok(())
    }

    #[tokio::test]
    async fn snmp_v1_empty_oids_falls_back_from_missing_sys_uptime_to_sys_descr() -> TestResult {
        let sock = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = sock.local_addr()?;
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
        let agent = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    recv = sock.recv_from(&mut buf) => {
                        let Ok((n, peer)) = recv else { break };
                        let Ok(req) = decode_snmp_message(&buf[..n]) else { continue };
                        let oids: Vec<&str> = req.varbinds.iter().map(|v| v.oid.as_str()).collect();
                        if oids.len() == 1 && oids[0] == "1.3.6.1.2.1.1.1.0" {
                            if let Ok(pkt) = encode_snmp_v1_v2c_message(
                                SnmpVersion::V1,
                                "public",
                                PDU_GET_RESPONSE,
                                req.request_id,
                                0,
                                0,
                                &[vb(
                                    "1.3.6.1.2.1.1.1.0",
                                    SnmpValue::OctetString(b"Old Printer v1".to_vec()),
                                )],
                            ) {
                                let _ = sock.send_to(&pkt, peer).await;
                            }
                        } else if let Ok(err_pkt) = encode_snmp_v1_v2c_message(
                            SnmpVersion::V1,
                            "public",
                            PDU_GET_RESPONSE,
                            req.request_id,
                            2,
                            1,
                            &req.varbinds,
                        ) {
                            let _ = sock.send_to(&err_pkt, peer).await;
                        }
                    }
                }
            }
        });

        let cfg = SnmpPollConfig::from_json(&json!({
            "snmpVersion": "1",
            "hostname": "127.0.0.1",
            "port": addr.port(),
            "communityString": "public",
            "timeout": 1500,
            "retries": 0
        }));
        let res = poll_snmp_monitor(&cfg).await;
        let _ = stop_tx.send(());
        let _ = agent.await;

        assert!(res.is_online, "{}", res.failure_cause);
        assert_eq!(
            res.system_info
                .as_ref()
                .and_then(|s| s.sys_descr.as_deref()),
            Some("Old Printer v1")
        );
        Ok(())
    }
}
