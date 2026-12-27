//! ASN.1 BER TLV codec, SNMP v1/v2c/v3 USM HMAC & AES-CFB128 encryption, and PDU decoding.

use super::*;
use std::borrow::Cow;

pub(crate) fn ber_tlv(tag: u8, content: &[u8]) -> Vec<u8> {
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

pub(crate) fn ber_read_tlv(input: &[u8]) -> Result<(u8, &[u8], &[u8]), SnmpError> {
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

pub(super) fn ber_encode_int(val: i64) -> Vec<u8> {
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

pub(super) fn ber_encode_uint(tag: u8, val: u64) -> Vec<u8> {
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

pub(super) fn ber_decode_i64(bytes: &[u8]) -> Result<i64, SnmpError> {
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

pub(super) fn ber_decode_u64(bytes: &[u8]) -> Result<u64, SnmpError> {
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

pub(super) fn encode_oid_arc(mut arc: u64, out: &mut Vec<u8>) {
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

pub(super) fn read_oid_arc(bytes: &[u8], pos: &mut usize) -> Result<u64, SnmpError> {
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

pub(super) fn encode_varbinds(varbinds: &[SnmpVarbind]) -> Result<Vec<u8>, SnmpError> {
    let mut list_content = Vec::new();
    for vb in varbinds {
        let mut pair = ber_encode_oid(&vb.oid)?;
        pair.extend_from_slice(&ber_encode_value(&vb.value)?);
        list_content.extend_from_slice(&ber_tlv(0x30, &pair));
    }
    Ok(ber_tlv(0x30, &list_content))
}

pub(super) fn decode_varbinds(input: &[u8]) -> Result<Vec<SnmpVarbind>, SnmpError> {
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
#[cfg(test)]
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
    localize_snmp_v3_password_key(&snmp_v3_password_key(passphrase, alg), engine_id, alg)
}

/// The key of a passphrase (`Ku`, RFC 3414 section 2.6), the same for every engine: a hash of a
/// megabyte of it, which is the slow step of a key. Empty for an empty passphrase.
pub(crate) fn snmp_v3_password_key(passphrase: &str, alg: SnmpV3AuthProtocol) -> Vec<u8> {
    fn hash_a_megabyte<D: Md5Digest>(passphrase: &[u8]) -> Vec<u8> {
        // Whole repetitions, so that one piece after the other is one unbroken repetition.
        let piece = passphrase.repeat(65_536usize.div_ceil(passphrase.len()));
        let mut hasher = D::new();
        let mut left: usize = 1_048_576;
        while left > 0 {
            let taken = left.min(piece.len());
            hasher.update(&piece[..taken]);
            left -= taken;
        }
        hasher.finalize().to_vec()
    }

    let passphrase = passphrase.as_bytes();
    if passphrase.is_empty() {
        return Vec::new();
    }
    match alg {
        SnmpV3AuthProtocol::Md5 => hash_a_megabyte::<Md5>(passphrase),
        SnmpV3AuthProtocol::Sha1 => hash_a_megabyte::<Sha1>(passphrase),
        SnmpV3AuthProtocol::Sha256 => hash_a_megabyte::<Sha256>(passphrase),
        SnmpV3AuthProtocol::Sha512 => hash_a_megabyte::<Sha512>(passphrase),
    }
}

/// The key of a passphrase for one engine (`Kul`): one short hash of the passphrase's key.
pub(crate) fn localize_snmp_v3_password_key(
    key: &[u8],
    engine_id: &[u8],
    alg: SnmpV3AuthProtocol,
) -> Vec<u8> {
    fn localize<D: Md5Digest>(key: &[u8], engine_id: &[u8]) -> Vec<u8> {
        D::new()
            .chain_update(key)
            .chain_update(engine_id)
            .chain_update(key)
            .finalize()
            .to_vec()
    }

    if key.is_empty() {
        return Vec::new();
    }
    match alg {
        SnmpV3AuthProtocol::Md5 => localize::<Md5>(key, engine_id),
        SnmpV3AuthProtocol::Sha1 => localize::<Sha1>(key, engine_id),
        SnmpV3AuthProtocol::Sha256 => localize::<Sha256>(key, engine_id),
        SnmpV3AuthProtocol::Sha512 => localize::<Sha512>(key, engine_id),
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

/// `msgFlags` of a message with a digest (RFC 3412 section 6.4).
pub(crate) const SNMP_V3_SIGNED: u8 = 0x01;
/// `msgFlags` of a message whose scoped PDU is encrypted.
pub(crate) const SNMP_V3_ENCRYPTED: u8 = 0x02;
/// `msgFlags` of a message that wants an answer, a Report when it is refused: a request, an
/// inform.
pub(crate) const SNMP_V3_REPORTABLE: u8 = 0x04;

/// USM security header parameters for encoding an SNMPv3 message.
#[derive(Debug, Clone, Copy)]
pub struct SnmpV3SecurityContext<'a> {
    pub engine_id: &'a [u8],
    pub engine_boots: i64,
    pub engine_time: i64,
    pub user_name: &'a str,
    pub context_name: &'a str,
    pub auth: Option<(SnmpV3AuthProtocol, &'a [u8])>,
    pub privacy: Option<(SnmpV3PrivProtocol, &'a [u8], [u8; 8])>,
}

/// Scoped PDU fields for encoding an SNMPv3 message.
#[derive(Debug, Clone, Copy)]
pub struct SnmpV3Pdu<'a> {
    pub pdu_tag: u8,
    pub request_id: i64,
    pub error_status_or_non_rep: i64,
    pub error_index_or_max_rep: i64,
    pub varbinds: &'a [SnmpVarbind],
}

/// Encodes an SNMPv3 message (`noAuthNoPriv` or `authNoPriv` with HMAC authentication).
#[cfg(test)]
pub fn encode_snmp_v3_message(
    msg_id: i64,
    security: SnmpV3SecurityContext<'_>,
    pdu_tag: u8,
    request_id: i64,
    varbinds: &[SnmpVarbind],
) -> Result<Vec<u8>, SnmpError> {
    encode_snmp_v3_pdu_message(
        msg_id,
        security,
        SnmpV3Pdu {
            pdu_tag,
            request_id,
            error_status_or_non_rep: 0,
            error_index_or_max_rep: 0,
            varbinds,
        },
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
    fit_snmp_v3_priv_key(
        localize_snmp_v3_key(passphrase, engine_id, auth_alg),
        auth_alg,
        priv_alg,
    )
}

/// A localized key as long as the cipher `priv_alg` takes it.
pub(crate) fn fit_snmp_v3_priv_key(
    mut key: Vec<u8>,
    auth_alg: SnmpV3AuthProtocol,
    priv_alg: SnmpV3PrivProtocol,
) -> Vec<u8> {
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

pub(super) fn aes_encrypt_block(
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

pub(super) fn build_aes_iv(
    engine_boots: i64,
    engine_time: i64,
    salt: &[u8],
) -> Result<[u8; 16], SnmpError> {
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
pub fn encode_snmp_v3_priv_pdu_message(
    msg_id: i64,
    security: SnmpV3SecurityContext<'_>,
    pdu: SnmpV3Pdu<'_>,
) -> Result<Vec<u8>, SnmpError> {
    let scoped_pdu = encode_snmp_v3_scoped_pdu(security.engine_id, security.context_name, pdu)?;
    seal_snmp_v3_message(msg_id, true, security, scoped_pdu)
}

/// A PDU in the context `context_name` of the engine `context_engine_id`.
pub(crate) fn encode_snmp_v3_scoped_pdu(
    context_engine_id: &[u8],
    context_name: &str,
    pdu: SnmpV3Pdu<'_>,
) -> Result<Vec<u8>, SnmpError> {
    let SnmpV3Pdu {
        pdu_tag,
        request_id,
        error_status_or_non_rep,
        error_index_or_max_rep,
        varbinds,
    } = pdu;
    let mut pdu_body = ber_encode_int(request_id);
    pdu_body.extend_from_slice(&ber_encode_int(error_status_or_non_rep));
    pdu_body.extend_from_slice(&ber_encode_int(error_index_or_max_rep));
    pdu_body.extend_from_slice(&encode_varbinds(varbinds)?);

    let mut scoped = ber_tlv(0x04, context_engine_id);
    scoped.extend_from_slice(&ber_tlv(0x04, context_name.as_bytes()));
    scoped.extend_from_slice(&ber_tlv(pdu_tag, &pdu_body));
    Ok(ber_tlv(0x30, &scoped))
}

/// An SNMPv3 message around `scoped_pdu`, encrypted and signed as `security` says. One that is
/// `reportable` wants an answer also when it is refused; an answer itself never is.
pub(crate) fn seal_snmp_v3_message(
    msg_id: i64,
    is_reportable: bool,
    security: SnmpV3SecurityContext<'_>,
    scoped_pdu: Vec<u8>,
) -> Result<Vec<u8>, SnmpError> {
    let SnmpV3SecurityContext {
        engine_id,
        engine_boots,
        engine_time,
        user_name,
        context_name: _,
        auth,
        privacy,
    } = security;
    let auth_len = auth.map_or(0usize, |(alg, _)| alg.digest_len());
    let mut msg_flags = if is_reportable { SNMP_V3_REPORTABLE } else { 0 };
    if auth.is_some() {
        msg_flags |= SNMP_V3_SIGNED;
    }
    if privacy.is_some() {
        msg_flags |= SNMP_V3_ENCRYPTED;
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

    let msg_data = match privacy {
        Some((priv_alg, priv_key, salt)) => {
            let ct = encrypt_snmp_v3_scoped_pdu(
                priv_alg,
                priv_key,
                engine_boots,
                engine_time,
                &salt,
                &scoped_pdu,
            )?;
            ber_tlv(0x04, &ct)
        }
        None => scoped_pdu,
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
pub fn encode_snmp_v3_pdu_message(
    msg_id: i64,
    security: SnmpV3SecurityContext<'_>,
    pdu: SnmpV3Pdu<'_>,
) -> Result<Vec<u8>, SnmpError> {
    encode_snmp_v3_priv_pdu_message(
        msg_id,
        SnmpV3SecurityContext {
            privacy: None,
            ..security
        },
        pdu,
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
    /// The octet `msgFlags`.
    pub flags: u8,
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

pub(super) fn decode_snmp_v3_envelope_tail(
    after_ver: &[u8],
) -> Result<SnmpV3Envelope<'_>, SnmpError> {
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
    let security_level = match (flags & SNMP_V3_SIGNED != 0, flags & SNMP_V3_ENCRYPTED != 0) {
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
        flags,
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
    read_snmp_v3_scoped_pdu(env, &open_snmp_v3_scoped_pdu(env, priv_ctx)?)
}

/// What is in the ScopedPDU of a message, decrypted with `priv_ctx` when it is encrypted.
pub(crate) fn open_snmp_v3_scoped_pdu<'a>(
    env: &SnmpV3Envelope<'a>,
    priv_ctx: Option<(SnmpV3PrivProtocol, &[u8])>,
) -> Result<Cow<'a, [u8]>, SnmpError> {
    if env.msg_data_tag == 0x30 {
        Ok(Cow::Borrowed(env.msg_data_content))
    } else if env.msg_data_tag == 0x04 {
        let Some((priv_alg, priv_key)) = priv_ctx else {
            return Err(SnmpError::MalformedBer(
                "encrypted SNMPv3 ScopedPDU requires privacy key decryption".to_string(),
            ));
        };
        let decrypted = decrypt_snmp_v3_scoped_pdu(
            priv_alg,
            priv_key,
            env.engine_boots,
            env.engine_time,
            &env.priv_params,
            env.msg_data_content,
        )?;
        let (dec_tag, dec_content, _) = ber_read_tlv(&decrypted)?;
        if dec_tag != 0x30 {
            return Err(SnmpError::MalformedBer(
                "decrypted SNMPv3 ScopedPDU is not a BER SEQUENCE".to_string(),
            ));
        }
        Ok(Cow::Owned(dec_content.to_vec()))
    } else {
        Err(SnmpError::MalformedBer(
            "encrypted SNMPv3 ScopedPDU requires privacy key decryption".to_string(),
        ))
    }
}

/// The message whose opened ScopedPDU is `scoped` ([`open_snmp_v3_scoped_pdu`]).
pub(crate) fn read_snmp_v3_scoped_pdu(
    env: &SnmpV3Envelope<'_>,
    scoped: &[u8],
) -> Result<SnmpMessage, SnmpError> {
    let (_, ctx_engine, s1) = ber_read_tlv(scoped)?;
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

pub(super) fn decode_snmp_v3_tail(
    after_ver: &[u8],
    priv_ctx: Option<(SnmpV3PrivProtocol, &[u8])>,
) -> Result<SnmpMessage, SnmpError> {
    let env = decode_snmp_v3_envelope_tail(after_ver)?;
    decode_snmp_v3_scoped_pdu(&env, priv_ctx)
}

/// The answer to an inform (RFC 3416 section 4.2.7). `inform` is what is in the SEQUENCE around
/// it: two fields, a version and a community or the context of an SNMPv3 message, and the inform
/// itself. The answer has the same fields and a Response in the inform's place, with its request
/// ID and its varbinds, all as they came.
pub(crate) fn acknowledge_snmp_inform(inform: &[u8]) -> Result<Vec<u8>, SnmpError> {
    let (_, _, after_first_field) = ber_read_tlv(inform)?;
    let (_, _, pdu) = ber_read_tlv(after_first_field)?;
    let (_, content, _) = ber_read_tlv(pdu)?;
    let (_, request_id, after_request_id) = ber_read_tlv(content)?;
    let (_, _, after_error_status) = ber_read_tlv(after_request_id)?;
    let (_, _, varbinds) = ber_read_tlv(after_error_status)?;

    let mut response = ber_tlv(0x02, request_id);
    response.extend_from_slice(&ber_encode_int(0));
    response.extend_from_slice(&ber_encode_int(0));
    response.extend_from_slice(varbinds);
    let mut answer = inform[..inform.len() - pdu.len()].to_vec();
    answer.extend_from_slice(&ber_tlv(PDU_GET_RESPONSE, &response));
    Ok(ber_tlv(0x30, &answer))
}

/// What a device objects to in an SNMPv3 request, which it says by naming its counter of such
/// requests (`usmStats`, RFC 3414 §5): the counter's number, the words Node's probe had for the
/// objection, and what an SNMP walk calls it (`SnmpWalkAuthenticationReason`).
pub(super) const USM_OBJECTIONS: [(u32, &str, &str); 6] = [
    (1, "Unsupported Security Level", "unsupportedSecurityLevel"),
    (NOT_IN_TIME_WINDOW, "Not In Time Window", "notInTimeWindow"),
    (3, "Unknown User Name", "unknownUser"),
    (UNKNOWN_ENGINE_ID, "Unknown Engine ID", "unknownEngineId"),
    (
        5,
        "Wrong Digest (incorrect password, community or key)",
        "wrongDigest",
    ),
    (6, "Decryption Error", "decryption"),
];
const NOT_IN_TIME_WINDOW: u32 = 2;
const UNKNOWN_ENGINE_ID: u32 = 4;

/// The number of the counter that a Report PDU names.
fn usm_counter(msg: &SnmpMessage) -> Option<u32> {
    msg.varbinds.iter().find_map(|vb| {
        let oid = vb.oid.trim().trim_start_matches('.');
        let number = oid.strip_prefix("1.3.6.1.6.3.15.1.1.")?;
        number.strip_suffix(".0").unwrap_or(number).parse().ok()
    })
}

/// Says what an SNMPv3 Report PDU (`0xA8`) objects to.
pub fn format_snmp_report_error(msg: &SnmpMessage) -> String {
    let counter = usm_counter(msg);
    let mut objections = USM_OBJECTIONS.iter();
    if let Some((_, words, _)) = objections.find(|(number, ..)| Some(*number) == counter) {
        return (*words).to_string();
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

pub(super) fn is_not_in_time_windows_report(msg: &SnmpMessage) -> bool {
    msg.pdu_tag == PDU_REPORT && usm_counter(msg) == Some(NOT_IN_TIME_WINDOW)
}

pub(super) fn is_unknown_engine_id_report(msg: &SnmpMessage) -> bool {
    msg.pdu_tag == PDU_REPORT && usm_counter(msg) == Some(UNKNOWN_ENGINE_ID)
}

pub(super) fn decode_pdu(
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
