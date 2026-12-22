//! Unit and UDP mock-agent tests for SNMP codec, polling, topology, and walks.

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
        let encoded =
            encode_snmp_v1_v2c_message(version, "public", PDU_GET_RESPONSE, 99, 0, 0, &varbinds)?;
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
            SnmpV3SecurityContext {
                engine_id: &engine_id,
                engine_boots: 3,
                engine_time: 120,
                user_name: "snmpadmin",
                context_name: "VF:128",
                auth: Some((alg, &key)),
                privacy: None,
            },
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
        SnmpV3SecurityContext {
            engine_id: &[0x80, 0, 0, 1],
            engine_boots: 0,
            engine_time: 0,
            user_name: "guest",
            context_name: "",
            auth: None,
            privacy: None,
        },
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
        SnmpV3SecurityContext {
            engine_id: &engine_id,
            engine_boots: 1,
            engine_time: 1,
            user_name: "u",
            context_name: "",
            auth: Some((alg, &key)),
            privacy: None,
        },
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
) -> Result<(SocketAddr, JoinHandle<()>, tokio::sync::oneshot::Sender<()>), std::io::Error> {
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
async fn snmp_get_chunks_oids_according_to_get_chunk_size() -> Result<(), Box<dyn std::error::Error>>
{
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
        let priv_key = localize_snmp_v3_priv_key("privpass5678", &engine_id, auth_alg, priv_alg);
        let packet = encode_snmp_v3_priv_pdu_message(
            42,
            SnmpV3SecurityContext {
                engine_id: &engine_id,
                engine_boots: 7,
                engine_time: 12345,
                user_name: "secuser",
                context_name: "VF:10",
                auth: Some((auth_alg, &auth_key)),
                privacy: Some((priv_alg, &priv_key, salt)),
            },
            SnmpV3Pdu {
                pdu_tag: PDU_GET_RESPONSE,
                request_id: 42,
                error_status_or_non_rep: 0,
                error_index_or_max_rep: 0,
                varbinds: &vbs,
            },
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
                    SnmpV3SecurityContext {
                        engine_id: &eng_c,
                        engine_boots: 3,
                        engine_time: 900,
                        user_name: "",
                        context_name: "",
                        auth: None,
                        privacy: None,
                    },
                    SnmpV3Pdu {
                        pdu_tag: PDU_GET_RESPONSE,
                        request_id: req.request_id,
                        error_status_or_non_rep: 0,
                        error_index_or_max_rep: 0,
                        varbinds: &[],
                    },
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
                    SnmpV3SecurityContext {
                        engine_id: &eng_c,
                        engine_boots: 3,
                        engine_time: 900,
                        user_name: "netops",
                        context_name: "ctx-prod",
                        auth: Some((auth_alg, &ak_c)),
                        privacy: Some((priv_alg, &pk_c, salt)),
                    },
                    SnmpV3Pdu {
                        pdu_tag: PDU_GET_RESPONSE,
                        request_id: req.request_id,
                        error_status_or_non_rep: 0,
                        error_index_or_max_rep: 0,
                        varbinds: &reply_vbs,
                    },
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
    let auth_key = localize_snmp_v3_key("sha512-auth-pass", &engine_id, SnmpV3AuthProtocol::Sha512);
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
        SnmpV3SecurityContext {
            engine_id: &engine_id,
            engine_boots: 5,
            engine_time: 4200,
            user_name: "desuser",
            context_name: "default",
            auth: Some((SnmpV3AuthProtocol::Sha512, &auth_key)),
            privacy: Some((SnmpV3PrivProtocol::Des, &priv_key, salt)),
        },
        SnmpV3Pdu {
            pdu_tag: PDU_GET_RESPONSE,
            request_id: 777,
            error_status_or_non_rep: 0,
            error_index_or_max_rep: 0,
            varbinds: &vbs,
        },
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
                    SnmpV3SecurityContext {
                        engine_id: &eng_c,
                        engine_boots: 0,
                        engine_time: 0,
                        user_name: "",
                        context_name: "",
                        auth: None,
                        privacy: None,
                    },
                    SnmpV3Pdu {
                        pdu_tag: PDU_REPORT,
                        request_id: 0, // Real snmpd often sets request_id=0 in Report PDUs!
                        error_status_or_non_rep: 0,
                        error_index_or_max_rep: 0,
                        varbinds: &[vb("1.3.6.1.6.3.15.1.1.4.0", SnmpValue::Counter32(1))],
                    },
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
                    SnmpV3SecurityContext {
                        engine_id: &eng_c,
                        engine_boots: 9,
                        engine_time: 321,
                        user_name: &env.user_name,
                        context_name: "",
                        auth: Some((auth_alg, &ak_c)),
                        privacy: None,
                    },
                    SnmpV3Pdu {
                        pdu_tag: PDU_REPORT,
                        request_id: 0,
                        error_status_or_non_rep: 0,
                        error_index_or_max_rep: 0,
                        varbinds: &[vb("1.3.6.1.6.3.15.1.1.2.0", SnmpValue::Counter32(1))],
                    },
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
                    SnmpV3SecurityContext {
                        engine_id: &eng_c,
                        engine_boots: 9,
                        engine_time: 321,
                        user_name: &env.user_name,
                        context_name: "",
                        auth: Some((auth_alg, &ak_c)),
                        privacy: Some((priv_alg, &pk_c, salt)),
                    },
                    SnmpV3Pdu {
                        pdu_tag: PDU_GET_RESPONSE,
                        request_id: req.request_id,
                        error_status_or_non_rep: 0,
                        error_index_or_max_rep: 0,
                        varbinds: &[vb(
                            "1.3.6.1.2.1.1.1.0",
                            SnmpValue::OctetString(b"DES+SHA512 UPS".to_vec()),
                        )],
                    },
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
async fn snmp_v1_never_queries_engine_id_separates_system_oids_and_falls_back_per_oid() -> TestResult
{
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
                            SnmpV3SecurityContext {
                                engine_id: &eng_c,
                                engine_boots: 2,
                                engine_time: 500,
                                user_name: "",
                                context_name: "",
                                auth: None,
                                privacy: None,
                            },
                            SnmpV3Pdu {
                                pdu_tag: PDU_REPORT,
                                request_id: 0,
                                error_status_or_non_rep: 0,
                                error_index_or_max_rep: 0,
                                varbinds: &[vb("1.3.6.1.6.3.15.1.1.4.0", SnmpValue::Counter32(1))],
                            },
                        ) {
                            let _ = sock.send_to(&rep, peer).await;
                        }
                        continue;
                    }
                    let Ok(req) = decode_snmp_v3_scoped_pdu(&env, None) else { continue };
                    if env.user_name == "good-noauth" {
                        if let Ok(resp) = encode_snmp_v3_pdu_message(
                            req.request_id,
                            SnmpV3SecurityContext {
                                engine_id: &eng_c,
                                engine_boots: 2,
                                engine_time: 500,
                                user_name: &env.user_name,
                                context_name: "",
                                auth: None,
                                privacy: None,
                            },
                            SnmpV3Pdu {
                                pdu_tag: PDU_GET_RESPONSE,
                                request_id: req.request_id,
                                error_status_or_non_rep: 0,
                                error_index_or_max_rep: 0,
                                varbinds: &[vb(
                                    "1.3.6.1.2.1.1.1.0",
                                    SnmpValue::OctetString(b"NoAuth Switch".to_vec()),
                                )],
                            },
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
                            SnmpV3SecurityContext {
                                engine_id: &eng_c,
                                engine_boots: 2,
                                engine_time: 500,
                                user_name: &env.user_name,
                                context_name: "",
                                auth: None,
                                privacy: None,
                            },
                            SnmpV3Pdu {
                                pdu_tag: PDU_REPORT,
                                request_id: req.request_id,
                                error_status_or_non_rep: 0,
                                error_index_or_max_rep: 0,
                                varbinds: &[vb(oid, SnmpValue::Counter32(1))],
                            },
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
    let wrong_key = localize_snmp_v3_key("forged-secret", &engine_id, SnmpV3AuthProtocol::Sha256);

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
                    SnmpV3SecurityContext {
                        engine_id: &eng_c,
                        engine_boots: 1,
                        engine_time: 10,
                        user_name: "netops",
                        context_name: "",
                        auth: Some((SnmpV3AuthProtocol::Sha256, &wk_c)),
                        privacy: None,
                    },
                    SnmpV3Pdu {
                        pdu_tag: PDU_GET_RESPONSE,
                        request_id: req.request_id,
                        error_status_or_non_rep: 0,
                        error_index_or_max_rep: 0,
                        varbinds: &[vb(
                            "1.3.6.1.2.1.1.1.0",
                            SnmpValue::OctetString(b"Spoofed".to_vec()),
                        )],
                    },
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
