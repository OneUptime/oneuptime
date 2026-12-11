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

use crate::wire::{
    SnmpDataType, SnmpInterface, SnmpMonitorResponse, SnmpOidResponse, SnmpSecurityLevel,
    SnmpSystemInfo, SnmpTableResult, SnmpTableResultRow,
};
use hmac::{Hmac, Mac};
use md5::{Digest as Md5Digest, Md5};
use serde_json::Value;
use sha1::Sha1;
use sha2::Sha256;
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::net::UdpSocket;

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

    let end = offset
        .checked_add(val_len)
        .ok_or_else(|| SnmpError::MalformedBer("BER length overflow".to_string()))?;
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
    if bytes.is_empty() || bytes.len() > 9 {
        return Err(SnmpError::MalformedBer(
            "invalid unsigned integer length".to_string(),
        ));
    }
    let slice = if bytes.len() == 9 && bytes[0] == 0 {
        &bytes[1..]
    } else {
        bytes
    };
    let mut acc = 0u64;
    for &b in slice {
        acc = (acc << 8) | u64::from(b);
    }
    Ok(acc)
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
    let first = arcs[0] * 40 + arcs[1];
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
        let b = bytes[*pos];
        *pos += 1;
        acc = acc
            .checked_shl(7)
            .ok_or_else(|| SnmpError::MalformedBer("OID arc overflow".to_string()))?
            | u64::from(b & 0x7f);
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
    }
}

/// Computes the truncated SNMPv3 USM authentication digest (`12` bytes for MD5/SHA1, `24` bytes for SHA256).
pub fn compute_snmp_v3_hmac(
    localized_key: &[u8],
    message_with_zeroed_auth: &[u8],
    alg: SnmpV3AuthProtocol,
) -> Result<Vec<u8>, SnmpError> {
    match alg {
        SnmpV3AuthProtocol::Md5 => {
            let mut mac = Hmac::<Md5>::new_from_slice(localized_key)
                .map_err(|e| SnmpError::MalformedBer(e.to_string()))?;
            mac.update(message_with_zeroed_auth);
            Ok(mac.finalize().into_bytes()[..12].to_vec())
        }
        SnmpV3AuthProtocol::Sha1 => {
            let mut mac = Hmac::<Sha1>::new_from_slice(localized_key)
                .map_err(|e| SnmpError::MalformedBer(e.to_string()))?;
            mac.update(message_with_zeroed_auth);
            Ok(mac.finalize().into_bytes()[..12].to_vec())
        }
        SnmpV3AuthProtocol::Sha256 => {
            let mut mac = Hmac::<Sha256>::new_from_slice(localized_key)
                .map_err(|e| SnmpError::MalformedBer(e.to_string()))?;
            mac.update(message_with_zeroed_auth);
            Ok(mac.finalize().into_bytes()[..24].to_vec())
        }
    }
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
    let auth_len = match auth {
        None => 0usize,
        Some((SnmpV3AuthProtocol::Md5 | SnmpV3AuthProtocol::Sha1, _)) => 12,
        Some((SnmpV3AuthProtocol::Sha256, _)) => 24,
    };
    let msg_flags: u8 = if auth.is_some() { 0x05 } else { 0x04 }; // reportable + optional authFlag

    let mut global_data = ber_encode_int(msg_id);
    global_data.extend_from_slice(&ber_encode_int(65507));
    global_data.extend_from_slice(&ber_tlv(0x04, &[msg_flags]));
    global_data.extend_from_slice(&ber_encode_int(3)); // USM = 3
    let global_seq = ber_tlv(0x30, &global_data);

    let placeholder_auth = vec![0u8; auth_len];
    let mut usm_inner = ber_tlv(0x04, engine_id);
    usm_inner.extend_from_slice(&ber_encode_int(engine_boots));
    usm_inner.extend_from_slice(&ber_encode_int(engine_time));
    usm_inner.extend_from_slice(&ber_tlv(0x04, user_name.as_bytes()));
    usm_inner.extend_from_slice(&ber_tlv(0x04, &placeholder_auth));
    usm_inner.extend_from_slice(&ber_tlv(0x04, &[])); // privParameters
    let usm_seq = ber_tlv(0x30, &usm_inner);
    let sec_params = ber_tlv(0x04, &usm_seq);

    let mut pdu_body = ber_encode_int(request_id);
    pdu_body.extend_from_slice(&ber_encode_int(0));
    pdu_body.extend_from_slice(&ber_encode_int(0));
    pdu_body.extend_from_slice(&encode_varbinds(varbinds)?);
    let pdu = ber_tlv(pdu_tag, &pdu_body);

    let mut scoped = ber_tlv(0x04, engine_id);
    scoped.extend_from_slice(&ber_tlv(0x04, context_name.as_bytes()));
    scoped.extend_from_slice(&pdu);
    let scoped_seq = ber_tlv(0x30, &scoped);

    let mut msg_body = ber_encode_int(SnmpVersion::V3 as i64);
    msg_body.extend_from_slice(&global_seq);
    msg_body.extend_from_slice(&sec_params);
    msg_body.extend_from_slice(&scoped_seq);
    let mut full = ber_tlv(0x30, &msg_body);

    if let Some((alg, localized_key)) = auth {
        let digest = compute_snmp_v3_hmac(localized_key, &full, alg)?;
        // Locate placeholder_auth inside full packet and overwrite with real digest
        let marker = ber_tlv(0x04, &placeholder_auth);
        if let Some(pos) = full
            .windows(marker.len())
            .position(|w| w == marker.as_slice())
        {
            let val_offset = pos + (marker.len() - auth_len);
            full[val_offset..val_offset + auth_len].copy_from_slice(&digest);
        }
    }

    Ok(full)
}

/// Decodes an SNMP v1, v2c, or v3 BER packet into `SnmpMessage`.
pub fn decode_snmp_message(packet: &[u8]) -> Result<SnmpMessage, SnmpError> {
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
        return decode_snmp_v3_tail(after_ver);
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

fn decode_snmp_v3_tail(after_ver: &[u8]) -> Result<SnmpMessage, SnmpError> {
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
    let (_, auth_params, _) = ber_read_tlv(u4)?;

    // msgData: ScopedPDU SEQUENCE (plaintext)
    let (sd_tag, sd_content, _) = ber_read_tlv(after_sp)?;
    if sd_tag != 0x30 {
        return Err(SnmpError::MalformedBer(
            "encrypted SNMPv3 ScopedPDU requires privacy key decryption".to_string(),
        ));
    }
    let (_, ctx_engine, s1) = ber_read_tlv(sd_content)?;
    let (_, ctx_name_bytes, s2) = ber_read_tlv(s1)?;
    let (pdu_tag, pdu_content, _) = ber_read_tlv(s2)?;

    let v3 = SnmpV3Header {
        msg_id,
        security_level,
        engine_id: engine_id.to_vec(),
        engine_boots: ber_decode_i64(boots_bytes)?,
        engine_time: ber_decode_i64(time_bytes)?,
        user_name: String::from_utf8_lossy(user_bytes).into_owned(),
        auth_params: auth_params.to_vec(),
        context_engine_id: ctx_engine.to_vec(),
        context_name: String::from_utf8_lossy(ctx_name_bytes).into_owned(),
    };

    decode_pdu(SnmpVersion::V3, None, Some(v3), pdu_tag, pdu_content)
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
                    info.snmp_engine_id = Some(hex::encode_upper(raw));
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
        });
        match prefix {
            "1.3.6.1.2.1.2.2.1.2" => entry.name = vb.value.to_display_string(), // ifDescr
            "1.3.6.1.2.1.31.1.1.1.1" => entry.name = vb.value.to_display_string(), // ifName
            "1.3.6.1.2.1.31.1.1.1.18" => entry.alias = Some(vb.value.to_display_string()), // ifAlias
            "1.3.6.1.2.1.2.2.1.3" => entry.interface_type = vb.value.as_u64().map(|v| v as u32),
            "1.3.6.1.2.1.2.2.1.5" => entry.speed_in_bits_per_second = vb.value.as_u64(),
            "1.3.6.1.2.1.31.1.1.1.15" => {
                entry.speed_in_bits_per_second = vb.value.as_u64().map(|mbps| mbps * 1_000_000);
            }
            "1.3.6.1.2.1.2.2.1.6" => {
                if let SnmpValue::OctetString(ref b) = vb.value {
                    if !b.is_empty() {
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
                entry.in_octets = vb.value.as_u64();
            }
            "1.3.6.1.2.1.2.2.1.16" | "1.3.6.1.2.1.31.1.1.1.10" => {
                entry.out_octets = vb.value.as_u64();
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

    let packet =
        match encode_snmp_v1_v2c_message(version, community, PDU_GET_REQUEST, 1, 0, 0, &varbinds) {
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
                    interfaces: None,
                    interface_walk_failure: None,
                    system_info: None,
                    table_results: None,
                };
            }
        };

    let bind = if target.is_ipv6() {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    };
    let sock = match UdpSocket::bind(bind).await {
        Ok(s) => s,
        Err(e) => {
            return snmp_err_resp(start, format!("UDP bind failed: {e}"), false);
        }
    };
    if let Err(e) = sock.send_to(&packet, target).await {
        return snmp_err_resp(start, format!("UDP send failed: {e}"), false);
    }

    let mut buf = [0u8; 65535];
    let recv = tokio::time::timeout(timeout, sock.recv_from(&mut buf)).await;
    match recv {
        Ok(Ok((len, _))) => match decode_snmp_message(&buf[..len]) {
            Ok(msg) => {
                let elapsed = start.elapsed().as_secs_f64() * 1000.0;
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
                let has_sys = sys.sys_descr.is_some()
                    || sys.sys_name.is_some()
                    || sys.sys_object_id.is_some();
                SnmpMonitorResponse {
                    is_online: true,
                    response_time_in_ms: elapsed,
                    failure_cause: String::new(),
                    oid_responses,
                    is_timeout: Some(false),
                    probe_attempts: None,
                    total_attempts: Some(1),
                    interfaces: None,
                    interface_walk_failure: None,
                    system_info: if has_sys { Some(sys) } else { None },
                    table_results: None,
                }
            }
            Err(e) => snmp_err_resp(start, e.to_string(), false),
        },
        Ok(Err(e)) => snmp_err_resp(start, format!("UDP recv failed: {e}"), false),
        Err(_) => snmp_err_resp(start, format!("SNMP poll to {target} timed out"), true),
    }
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
        interfaces: None,
        interface_walk_failure: None,
        system_info: None,
        table_results: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ber_roundtrips_all_snmp_types_v1_v2c_v3_and_parsers(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let all_vbs = vec![
            SnmpVarbind {
                oid: "1.3.6.1.2.1.1.1.0".into(),
                value: SnmpValue::OctetString(b"RouterOS".to_vec()),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.1.2.0".into(),
                value: SnmpValue::ObjectIdentifier("1.3.6.1.4.1.9".into()),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.1.3.0".into(),
                value: SnmpValue::TimeTicks(360_000),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.1.4.0".into(),
                value: SnmpValue::OctetString(b"noc@example.com".to_vec()),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.1.5.0".into(),
                value: SnmpValue::OctetString(b"core-sw-1".to_vec()),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.1.6.0".into(),
                value: SnmpValue::OctetString(b"DC1".to_vec()),
            },
            SnmpVarbind {
                oid: "1.3.6.1.6.3.10.2.1.1.0".into(),
                value: SnmpValue::OctetString(vec![0x80, 0x00, 0x1f, 0x88]),
            },
            SnmpVarbind {
                oid: "1.3.6.1.4.1.1.1".into(),
                value: SnmpValue::Integer(-42),
            },
            SnmpVarbind {
                oid: "1.3.6.1.4.1.1.2".into(),
                value: SnmpValue::IpAddress(Ipv4Addr::new(10, 0, 0, 1)),
            },
            SnmpVarbind {
                oid: "1.3.6.1.4.1.1.3".into(),
                value: SnmpValue::Counter32(100_000),
            },
            SnmpVarbind {
                oid: "1.3.6.1.4.1.1.4".into(),
                value: SnmpValue::Gauge32(75),
            },
            SnmpVarbind {
                oid: "1.3.6.1.4.1.1.5".into(),
                value: SnmpValue::Counter64(9_000_000_000),
            },
            SnmpVarbind {
                oid: "1.3.6.1.4.1.1.6".into(),
                value: SnmpValue::Opaque(vec![0xde, 0xad]),
            },
            SnmpVarbind {
                oid: "1.3.6.1.4.1.1.7".into(),
                value: SnmpValue::Boolean(true),
            },
            SnmpVarbind {
                oid: "1.3.6.1.4.1.1.8".into(),
                value: SnmpValue::NoSuchObject,
            },
            SnmpVarbind {
                oid: "1.3.6.1.4.1.1.9".into(),
                value: SnmpValue::NoSuchInstance,
            },
            SnmpVarbind {
                oid: "1.3.6.1.4.1.1.10".into(),
                value: SnmpValue::EndOfMibView,
            },
            SnmpVarbind {
                oid: "1.3.6.1.4.1.1.11".into(),
                value: SnmpValue::Null,
            },
        ];

        let encoded = encode_snmp_v1_v2c_message(
            SnmpVersion::V2c,
            "public",
            PDU_GET_RESPONSE,
            99,
            0,
            0,
            &all_vbs,
        )?;
        let decoded = decode_snmp_message(&encoded)?;
        assert_eq!(decoded.version, SnmpVersion::V2c);
        assert_eq!(decoded.community.as_deref(), Some("public"));
        assert_eq!(decoded.varbinds, all_vbs);
        assert_eq!(
            decoded.varbinds[0].value.data_type(),
            SnmpDataType::OctetString
        );
        assert_eq!(
            decoded.varbinds[11].value.data_type(),
            SnmpDataType::Counter64
        );
        assert_eq!(
            decoded.varbinds[11].value.to_json_scalar(),
            json!(9_000_000_000u64)
        );

        // System info parser
        let sys = parse_system_info(&decoded.varbinds);
        assert_eq!(sys.sys_descr.as_deref(), Some("RouterOS"));
        assert_eq!(sys.sys_name.as_deref(), Some("core-sw-1"));
        assert_eq!(sys.sys_up_time_seconds, Some(3600));
        assert_eq!(sys.snmp_engine_id.as_deref(), Some("80001F88"));

        // IF-MIB interface parser
        let if_vbs = vec![
            SnmpVarbind {
                oid: "1.3.6.1.2.1.31.1.1.1.1.1".into(),
                value: SnmpValue::OctetString(b"eth0".to_vec()),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.31.1.1.1.18.1".into(),
                value: SnmpValue::OctetString(b"Uplink".to_vec()),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.2.2.1.3.1".into(),
                value: SnmpValue::Integer(6),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.2.2.1.6.1".into(),
                value: SnmpValue::OctetString(vec![0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff]),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.2.2.1.7.1".into(),
                value: SnmpValue::Integer(1),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.2.2.1.8.1".into(),
                value: SnmpValue::Integer(1),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.31.1.1.1.15.1".into(),
                value: SnmpValue::Gauge32(1000),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.31.1.1.1.6.1".into(),
                value: SnmpValue::Counter64(50000),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.31.1.1.1.10.1".into(),
                value: SnmpValue::Counter64(60000),
            },
        ];
        let ifaces = parse_if_mib_interfaces(&if_vbs);
        assert_eq!(ifaces.len(), 1);
        assert_eq!(ifaces[0].name, "eth0");
        assert_eq!(ifaces[0].mac_address.as_deref(), Some("aa:bb:cc:dd:ee:ff"));
        assert!(ifaces[0].is_operationally_up);
        assert_eq!(ifaces[0].speed_in_bits_per_second, Some(1_000_000_000));

        // Table assembler with max_rows truncation
        let table = assemble_snmp_table(
            "tunnels",
            &["1.3.6.1.4.1.99.1".to_string()],
            &[
                SnmpVarbind {
                    oid: "1.3.6.1.4.1.99.1.1".into(),
                    value: SnmpValue::OctetString(b"tun0".to_vec()),
                },
                SnmpVarbind {
                    oid: "1.3.6.1.4.1.99.1.2".into(),
                    value: SnmpValue::OctetString(b"tun1".to_vec()),
                },
            ],
            1,
        );
        assert_eq!(table.rows.len(), 1);
        assert_eq!(table.is_truncated, Some(true));

        // SNMPv3 with SHA256 HMAC localization + contextName
        let eng = [0x80, 0x00, 0x00, 0x09, 0x03];
        let key_sha256 =
            localize_snmp_v3_key("my-auth-passphrase", &eng, SnmpV3AuthProtocol::Sha256);
        let key_sha1 = localize_snmp_v3_key("my-auth-passphrase", &eng, SnmpV3AuthProtocol::Sha1);
        let key_md5 = localize_snmp_v3_key("my-auth-passphrase", &eng, SnmpV3AuthProtocol::Md5);
        assert_eq!(key_sha256.len(), 32);
        assert_eq!(key_sha1.len(), 20);
        assert_eq!(key_md5.len(), 16);

        let v3_pkt = encode_snmp_v3_message(
            7,
            &eng,
            1,
            120,
            "snmpadmin",
            "VF:128",
            Some((SnmpV3AuthProtocol::Sha256, &key_sha256)),
            PDU_GET_REQUEST,
            42,
            &[SnmpVarbind {
                oid: "1.3.6.1.2.1.1.1.0".into(),
                value: SnmpValue::Null,
            }],
        )?;
        let v3_dec = decode_snmp_message(&v3_pkt)?;
        assert_eq!(v3_dec.version, SnmpVersion::V3);
        let hdr = v3_dec.v3.ok_or("missing v3 header")?;
        assert_eq!(hdr.user_name, "snmpadmin");
        assert_eq!(hdr.context_name, "VF:128");
        assert_eq!(hdr.security_level, SnmpSecurityLevel::AuthNoPriv);
        assert_eq!(hdr.auth_params.len(), 24);

        // SNMPv1 Trap roundtrip
        let v1_trap_bytes = encode_snmp_v1_trap(
            "trapcomm",
            &SnmpV1TrapPdu {
                enterprise: "1.3.6.1.4.1.9".to_string(),
                agent_addr: Ipv4Addr::new(192, 168, 1, 10),
                generic_trap: 2,
                specific_trap: 0,
                timestamp: 12345,
                varbinds: vec![SnmpVarbind {
                    oid: "1.3.6.1.2.1.2.2.1.1.1".into(),
                    value: SnmpValue::Integer(1),
                }],
            },
        )?;
        let v1_dec = decode_snmp_message(&v1_trap_bytes)?;
        assert_eq!(v1_dec.pdu_tag, PDU_TRAP_V1);
        assert_eq!(v1_dec.v1_trap.as_ref().map(|t| t.generic_trap), Some(2));
        Ok(())
    }

    #[tokio::test]
    async fn live_udp_snmp_get_poll() -> Result<(), Box<dyn std::error::Error>> {
        let agent = UdpSocket::bind("127.0.0.1:0").await?;
        let addr = agent.local_addr()?;
        tokio::spawn(async move {
            let mut buf = [0u8; 2048];
            if let Ok((len, peer)) = agent.recv_from(&mut buf).await {
                if let Ok(req) = decode_snmp_message(&buf[..len]) {
                    let resp_vbs = vec![SnmpVarbind {
                        oid: "1.3.6.1.2.1.1.1.0".to_string(),
                        value: SnmpValue::OctetString(b"OneUptime Mock Agent".to_vec()),
                    }];
                    if let Ok(reply) = encode_snmp_v1_v2c_message(
                        SnmpVersion::V2c,
                        req.community.as_deref().unwrap_or("public"),
                        PDU_GET_RESPONSE,
                        req.request_id,
                        0,
                        0,
                        &resp_vbs,
                    ) {
                        let _ = agent.send_to(&reply, peer).await;
                    }
                }
            }
        });

        let res = poll_snmp_get(
            addr,
            SnmpVersion::V2c,
            "public",
            &["1.3.6.1.2.1.1.1.0".to_string()],
            Duration::from_secs(2),
        )
        .await;
        assert!(res.is_online);
        assert_eq!(res.oid_responses.len(), 1);
        assert_eq!(
            res.system_info
                .as_ref()
                .and_then(|s| s.sys_descr.as_deref()),
            Some("OneUptime Mock Agent")
        );
        Ok(())
    }

    #[tokio::test]
    async fn snmp_value_methods_ber_errors_v3_variants_if_mib_and_poll_errors(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Cover every SnmpValue variant for to_display_string, to_json_scalar, as_u64, data_type
        let vals = vec![
            SnmpValue::Integer(-5),
            SnmpValue::Integer(42),
            SnmpValue::OctetString(Vec::new()),
            SnmpValue::OctetString(b"hello".to_vec()),
            SnmpValue::OctetString(vec![0x00, 0xff, 0x10]), // binary hex branch
            SnmpValue::Null,
            SnmpValue::ObjectIdentifier("1.3.6.1.4.1.200000".to_string()),
            SnmpValue::IpAddress(Ipv4Addr::new(1, 2, 3, 4)),
            SnmpValue::Counter32(10),
            SnmpValue::Gauge32(20),
            SnmpValue::TimeTicks(30),
            SnmpValue::Opaque(vec![0xca, 0xfe]),
            SnmpValue::Counter64(40),
            SnmpValue::Boolean(false),
            SnmpValue::NoSuchObject,
            SnmpValue::NoSuchInstance,
            SnmpValue::EndOfMibView,
            SnmpValue::Unknown(0x77, vec![0xaa, 0xbb]),
        ];
        for v in &vals {
            let _ = v.to_display_string();
            let _ = v.to_json_scalar();
            let _ = v.as_u64();
            let _ = v.data_type();
        }
        assert_eq!(SnmpValue::Integer(-5).as_u64(), None);
        assert_eq!(SnmpValue::Integer(42).as_u64(), Some(42));
        assert_eq!(
            SnmpValue::OctetString(vec![0x00, 0xff]).to_display_string(),
            "00:ff"
        );
        assert_eq!(
            SnmpValue::Unknown(0x77, vec![0xaa]).data_type(),
            SnmpDataType::Unknown
        );

        // Long BER lengths (>=128, >=256) and multi-byte OID arc (>16383)
        let big_str = vec![b'A'; 300];
        let encoded_big = encode_snmp_v1_v2c_message(
            SnmpVersion::V1,
            "public",
            PDU_GET_REQUEST,
            1,
            0,
            0,
            &[SnmpVarbind {
                oid: "1.3.6.1.4.1.200000.128".to_string(),
                value: SnmpValue::OctetString(big_str.clone()),
            }],
        )?;
        let decoded_big = decode_snmp_message(&encoded_big)?;
        assert_eq!(decoded_big.version, SnmpVersion::V1);
        assert_eq!(decoded_big.varbinds[0].oid, "1.3.6.1.4.1.200000.128");
        assert_eq!(
            decoded_big.varbinds[0].value,
            SnmpValue::OctetString(big_str)
        );

        // BER decode/encode errors
        assert!(ber_encode_oid("1").is_err());
        assert!(ber_encode_oid("bad.oid").is_err());
        assert!(ber_encode_oid("3.1").is_err());
        assert!(ber_encode_oid("1.40").is_err());
        assert!(ber_decode_oid(&[]).is_err());
        assert!(ber_decode_oid(&[0x2b, 0x81]).is_err()); // truncated multi-byte arc
        assert!(ber_decode_i64(&[]).is_err());
        assert!(ber_decode_i64(&[0u8; 9]).is_err());
        assert!(ber_decode_u64(&[]).is_err());
        assert!(ber_decode_u64(&[0u8; 10]).is_err());
        assert!(ber_read_tlv(&[]).is_err());
        assert!(ber_read_tlv(&[0x30]).is_err());
        assert!(ber_read_tlv(&[0x30, 0x80]).is_err()); // indefinite length
        assert!(ber_read_tlv(&[0x30, 0x85, 0, 0, 0, 0, 0]).is_err()); // >4 len octets
        assert!(ber_read_tlv(&[0x30, 0x05, 0x01]).is_err()); // truncated value

        // decode_snmp_message error paths
        assert!(decode_snmp_message(&ber_tlv(0x04, b"x")).is_err()); // bad outer tag
        assert!(decode_snmp_message(&ber_tlv(0x30, &ber_tlv(0x04, b"x"))).is_err()); // bad ver tag
        assert!(decode_snmp_message(&ber_tlv(0x30, &ber_encode_int(2))).is_err()); // unsupported ver 2
        assert!(decode_snmp_message(&ber_tlv(
            0x30,
            &[ber_encode_int(1), ber_encode_int(0)].concat()
        ))
        .is_err()); // bad community tag

        // SNMPv3: noAuthNoPriv, MD5, SHA1, empty passphrase, and malformed v3 packets
        let eng = [0x80, 0x00, 0x00, 0x01];
        assert!(localize_snmp_v3_key("", &eng, SnmpV3AuthProtocol::Md5).is_empty());
        let no_auth =
            encode_snmp_v3_message(1, &eng, 0, 0, "guest", "", None, PDU_GET_REQUEST, 1, &[])?;
        assert_eq!(
            decode_snmp_message(&no_auth)?
                .v3
                .as_ref()
                .map(|h| h.security_level),
            Some(SnmpSecurityLevel::NoAuthNoPriv)
        );
        let k_md5 = localize_snmp_v3_key("pass", &eng, SnmpV3AuthProtocol::Md5);
        let v3_md5 = encode_snmp_v3_message(
            2,
            &eng,
            1,
            1,
            "u",
            "",
            Some((SnmpV3AuthProtocol::Md5, &k_md5)),
            PDU_GET_REQUEST,
            2,
            &[],
        )?;
        assert_eq!(decode_snmp_message(&v3_md5)?.version, SnmpVersion::V3);
        let k_sha1 = localize_snmp_v3_key("pass", &eng, SnmpV3AuthProtocol::Sha1);
        let v3_sha1 = encode_snmp_v3_message(
            3,
            &eng,
            1,
            1,
            "u",
            "",
            Some((SnmpV3AuthProtocol::Sha1, &k_sha1)),
            PDU_GET_REQUEST,
            3,
            &[],
        )?;
        assert_eq!(decode_snmp_message(&v3_sha1)?.version, SnmpVersion::V3);

        // Malformed v3: bad globalData, bad secParams, bad USM, encrypted ScopedPDU (0x04)
        assert!(decode_snmp_message(&ber_tlv(
            0x30,
            &[ber_encode_int(3), ber_tlv(0x04, b"bad")].concat()
        ))
        .is_err());
        let valid_gd = ber_tlv(
            0x30,
            &[
                ber_encode_int(1),
                ber_encode_int(65507),
                ber_tlv(0x04, &[0x03]),
                ber_encode_int(3),
            ]
            .concat(),
        );
        assert!(decode_snmp_message(&ber_tlv(
            0x30,
            &[ber_encode_int(3), valid_gd.clone(), ber_encode_int(0)].concat()
        ))
        .is_err());
        assert!(decode_snmp_message(&ber_tlv(
            0x30,
            &[
                ber_encode_int(3),
                valid_gd.clone(),
                ber_tlv(0x04, &ber_encode_int(0))
            ]
            .concat()
        ))
        .is_err());
        let usm = ber_tlv(
            0x30,
            &[
                ber_tlv(0x04, &eng),
                ber_encode_int(0),
                ber_encode_int(0),
                ber_tlv(0x04, b"u"),
                ber_tlv(0x04, &[]),
                ber_tlv(0x04, &[]),
            ]
            .concat(),
        );
        assert!(decode_snmp_message(&ber_tlv(
            0x30,
            &[
                ber_encode_int(3),
                valid_gd,
                ber_tlv(0x04, &usm),
                ber_tlv(0x04, b"encrypted-scoped-pdu"),
            ]
            .concat()
        ))
        .is_err());

        // IF-MIB extra OIDs: ifDescr, 32-bit ifSpeed, inDiscards, inErrors, outDiscards, outErrors, invalid OIDs
        let extra_if = parse_if_mib_interfaces(&[
            SnmpVarbind {
                oid: "nodot".into(),
                value: SnmpValue::Null,
            },
            SnmpVarbind {
                oid: "1.3.6.bad".into(),
                value: SnmpValue::Null,
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.2.2.1.2.2".into(),
                value: SnmpValue::OctetString(b"eth1".to_vec()),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.2.2.1.5.2".into(),
                value: SnmpValue::Gauge32(100_000_000),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.2.2.1.10.2".into(),
                value: SnmpValue::Counter32(1000),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.2.2.1.16.2".into(),
                value: SnmpValue::Counter32(2000),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.2.2.1.13.2".into(),
                value: SnmpValue::Counter32(1),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.2.2.1.14.2".into(),
                value: SnmpValue::Counter32(2),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.2.2.1.19.2".into(),
                value: SnmpValue::Counter32(3),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.2.2.1.20.2".into(),
                value: SnmpValue::Counter32(4),
            },
            SnmpVarbind {
                oid: "1.3.6.1.2.1.2.2.1.99.2".into(),
                value: SnmpValue::Null,
            },
        ]);
        assert_eq!(extra_if.len(), 1);
        assert_eq!(extra_if[0].in_errors, Some(2));
        assert_eq!(extra_if[0].out_errors, Some(4));
        assert_eq!(extra_if[0].in_discards, Some(1));
        assert_eq!(extra_if[0].out_discards, Some(3));

        // poll_snmp_get error branches: invalid OID, agent errorStatus!=0, malformed BER reply, timeout
        let bad_oid_res = poll_snmp_get(
            SocketAddr::from(([127, 0, 0, 1], 161)),
            SnmpVersion::V2c,
            "public",
            &["not-an-oid".to_string()],
            Duration::from_millis(50),
        )
        .await;
        assert!(!bad_oid_res.is_online);

        let err_agent = UdpSocket::bind("127.0.0.1:0").await?;
        let err_addr = err_agent.local_addr()?;
        tokio::spawn(async move {
            let mut buf = [0u8; 512];
            if let Ok((n, peer)) = err_agent.recv_from(&mut buf).await {
                if let Ok(req) = decode_snmp_message(&buf[..n]) {
                    if let Ok(r) = encode_snmp_v1_v2c_message(
                        SnmpVersion::V2c,
                        "public",
                        PDU_GET_RESPONSE,
                        req.request_id,
                        2, // noSuchName errorStatus
                        1,
                        &[],
                    ) {
                        let _ = err_agent.send_to(&r, peer).await;
                    }
                }
            }
            if let Ok((_n, peer)) = err_agent.recv_from(&mut buf).await {
                let _ = err_agent.send_to(&[0xff, 0xff], peer).await; // malformed BER
            }
        });
        let err_stat_res = poll_snmp_get(
            err_addr,
            SnmpVersion::V2c,
            "public",
            &["1.3.6.1.2.1.1.1.0".to_string()],
            Duration::from_secs(1),
        )
        .await;
        assert!(!err_stat_res.is_online);
        assert!(err_stat_res.failure_cause.contains("2"));

        let bad_ber_res = poll_snmp_get(
            err_addr,
            SnmpVersion::V2c,
            "public",
            &["1.3.6.1.2.1.1.1.0".to_string()],
            Duration::from_secs(1),
        )
        .await;
        assert!(!bad_ber_res.is_online);

        let silent_agent = UdpSocket::bind("127.0.0.1:0").await?;
        let to_res = poll_snmp_get(
            silent_agent.local_addr()?,
            SnmpVersion::V2c,
            "public",
            &["1.3.6.1.2.1.1.1.0".to_string()],
            Duration::from_millis(40),
        )
        .await;
        assert!(!to_res.is_online);
        assert_eq!(to_res.is_timeout, Some(true));
        Ok(())
    }
}
