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
use crate::wire::{
    SnmpDataType, SnmpInterface, SnmpMonitorResponse, SnmpOidResponse, SnmpSecurityLevel,
    SnmpSystemInfo, SnmpTableResult, SnmpTableResultRow,
};
use hmac::{Hmac, Mac};
use md5::{Digest as Md5Digest, Md5};
use rand::Rng;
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
    }
}

/// Computes the truncated SNMPv3 USM authentication digest (`12` bytes for MD5/SHA1, `24` bytes for SHA256).
pub fn compute_snmp_v3_hmac(
    localized_key: &[u8],
    message_with_zeroed_auth: &[u8],
    alg: SnmpV3AuthProtocol,
) -> Result<Vec<u8>, SnmpError> {
    // HMAC accepts keys of any length, so creating the MAC cannot fail.
    let invalid_key = SnmpError::MalformedBer("invalid HMAC key".to_string());
    let digest = match alg {
        SnmpV3AuthProtocol::Md5 => {
            let mut mac = Hmac::<Md5>::new_from_slice(localized_key)
                .ok()
                .ok_or(invalid_key)?;
            mac.update(message_with_zeroed_auth);
            mac.finalize().into_bytes()[..12].to_vec()
        }
        SnmpV3AuthProtocol::Sha1 => {
            let mut mac = Hmac::<Sha1>::new_from_slice(localized_key)
                .ok()
                .ok_or(invalid_key)?;
            mac.update(message_with_zeroed_auth);
            mac.finalize().into_bytes()[..12].to_vec()
        }
        SnmpV3AuthProtocol::Sha256 => {
            let mut mac = Hmac::<Sha256>::new_from_slice(localized_key)
                .ok()
                .ok_or(invalid_key)?;
            mac.update(message_with_zeroed_auth);
            mac.finalize().into_bytes()[..24].to_vec()
        }
    };
    Ok(digest)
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
    let priv_params = ber_tlv(0x04, &[]);
    usm_inner.extend_from_slice(&priv_params);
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
        // Definite-length BER has no trailers: only privParameters and the ScopedPDU follow
        // the authentication parameters.
        let auth_end = full.len() - scoped_seq.len() - priv_params.len();
        full[auth_end - auth_len..auth_end].copy_from_slice(&digest);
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
                interfaces: None,
                interface_walk_failure: None,
                system_info: None,
                table_results: None,
            };
        }
    };

    let msg = match exchange_snmp_request(target, &packet, request_id, timeout).await {
        Ok(msg) => msg,
        Err((cause, is_timeout)) => return snmp_err_resp(start, cause, is_timeout),
    };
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
    let has_sys = sys.sys_descr.is_some() || sys.sys_name.is_some() || sys.sys_object_id.is_some();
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
        let reply = decode_snmp_message(&buf[..len])
            .ok()
            .filter(|msg| msg.request_id == request_id);
        if let Some(msg) = reply {
            return Ok(msg);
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
        interfaces: None,
        interface_walk_failure: None,
        system_info: None,
        table_results: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::joined;
    use serde_json::json;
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
}
