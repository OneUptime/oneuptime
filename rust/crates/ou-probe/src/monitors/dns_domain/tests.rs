use super::domain_lookup::*;
use super::whois::*;
use super::*;
use crate::monitors::network::SystemResolver;
use crate::monitors::website_api::GuardedHostResolver;
use crate::test_support::{
    dns_reply, joined, loopback_ssrf_policy, saturated_listener, FakeDns, FakeResolver,
    PanickingResolver, DNS_FLAG_TC,
};
use async_trait::async_trait;
use axum::{http::HeaderValue, response::IntoResponse, routing::get, Json, Router};
use chrono::TimeZone;
use serde_json::json;
use std::collections::BTreeMap;
use std::future::IntoFuture;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// Evaluates DNSSEC chain validity, earliest RRSIG expiry, resolver AD consensus,
/// and nameserver SOA consistency from collected DNSSEC artifacts.
fn evaluate_dnssec(input: DnssecEvaluationInput<'_>) -> DnssecMonitorResponse {
    evaluate_dnssec_with_options(input, true)
}

/// Runs a live `DnssecMonitor` check against a set of validating resolvers, bounded by an
/// overall time budget (`timeout * 3`) and including authoritative nameserver consistency checks.
async fn check_dnssec(
    domain: &str,
    resolvers: &[SocketAddr],
    timeout: Duration,
) -> DnssecMonitorResponse {
    check_dnssec_with_ns_resolver(domain, resolvers, timeout, Some(&SystemResolver)).await
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn build_mock_dns_response(id: u16, qname: &str, qtype: u16, ad: bool, rdata: &[u8]) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&id.to_be_bytes());
    let mut flags: u16 = 0x8180; // QR=1, RD=1, RA=1
    if ad {
        flags |= 0x0020;
    }
    p.extend_from_slice(&flags.to_be_bytes());
    p.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
    p.extend_from_slice(&1u16.to_be_bytes()); // ANCOUNT=1
    p.extend_from_slice(&0u16.to_be_bytes());
    p.extend_from_slice(&0u16.to_be_bytes());
    let _ = encode_dns_name(qname, &mut p);
    p.extend_from_slice(&qtype.to_be_bytes());
    p.extend_from_slice(&1u16.to_be_bytes());
    // Answer with compression pointer to offset 12 (0xC00C)
    p.extend_from_slice(&[0xc0, 0x0c]);
    p.extend_from_slice(&qtype.to_be_bytes());
    p.extend_from_slice(&1u16.to_be_bytes());
    p.extend_from_slice(&300u32.to_be_bytes());
    p.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
    p.extend_from_slice(rdata);
    p
}

#[test]
fn dns_codec_decodes_all_record_types() -> TestResult {
    // A
    let a_pkt = build_mock_dns_response(1, "example.com", 1, true, &[93, 184, 216, 34]);
    let a_dec = decode_dns_response(&a_pkt)?;
    assert!(a_dec.ad_flag);
    assert_eq!(a_dec.answers[0].display_value, "93.184.216.34");

    // AAAA
    let mut v6 = [0u8; 16];
    v6[0] = 0x20;
    v6[1] = 0x01;
    v6[15] = 0x01;
    let aaaa = decode_dns_response(&build_mock_dns_response(2, "example.com", 28, false, &v6))?;
    assert_eq!(aaaa.answers[0].display_value, "2001::1");

    // CNAME / NS / PTR
    let mut target_name = Vec::new();
    encode_dns_name("cdn.example.net", &mut target_name)?;
    for code in [2u16, 5, 12] {
        let dec = decode_dns_response(&build_mock_dns_response(
            3,
            "example.com",
            code,
            false,
            &target_name,
        ))?;
        assert_eq!(dec.answers[0].display_value, "cdn.example.net");
    }

    // MX
    let mut mx_data = 10u16.to_be_bytes().to_vec();
    mx_data.extend_from_slice(&target_name);
    let mx = decode_dns_response(&build_mock_dns_response(
        4,
        "example.com",
        15,
        false,
        &mx_data,
    ))?;
    assert_eq!(mx.answers[0].display_value, "10 cdn.example.net");

    // TXT
    let mut txt_data = vec![5u8];
    txt_data.extend_from_slice(b"v=spf");
    txt_data.push(2);
    txt_data.extend_from_slice(b"1!");
    let txt = decode_dns_response(&build_mock_dns_response(
        5,
        "example.com",
        16,
        false,
        &txt_data,
    ))?;
    assert_eq!(txt.answers[0].display_value, "v=spf1!");

    // SOA
    let mut soa_data = target_name.clone();
    soa_data.extend_from_slice(&target_name);
    for num in [2026121101u32, 7200, 900, 1209600, 300] {
        soa_data.extend_from_slice(&num.to_be_bytes());
    }
    let soa = decode_dns_response(&build_mock_dns_response(
        6,
        "example.com",
        6,
        false,
        &soa_data,
    ))?;
    assert!(soa.answers[0].display_value.contains("2026121101"));

    // SRV
    let mut srv_data = Vec::new();
    srv_data.extend_from_slice(&10u16.to_be_bytes());
    srv_data.extend_from_slice(&20u16.to_be_bytes());
    srv_data.extend_from_slice(&443u16.to_be_bytes());
    srv_data.extend_from_slice(&target_name);
    let srv = decode_dns_response(&build_mock_dns_response(
        7,
        "_https._tcp.example.com",
        33,
        false,
        &srv_data,
    ))?;
    assert_eq!(srv.answers[0].display_value, "10 20 443 cdn.example.net");

    // CAA
    let mut caa_data = vec![0u8, 5u8];
    caa_data.extend_from_slice(b"issue");
    caa_data.extend_from_slice(b"letsencrypt.org");
    let caa = decode_dns_response(&build_mock_dns_response(
        8,
        "example.com",
        257,
        false,
        &caa_data,
    ))?;
    assert_eq!(caa.answers[0].display_value, "0 letsencrypt.org");

    // Unknown RRTYPE: RDATA rendered as hex
    let unk = decode_dns_response(&build_mock_dns_response(
        1,
        "e.com",
        99,
        false,
        &[0xde, 0xad],
    ))?;
    assert_eq!(unk.answers[0].display_value, "DEAD");
    Ok(())
}

#[test]
fn dns_codec_rejects_malformed_packets() -> TestResult {
    // encode_dns_query root ".", CD bit, invalid labels
    let root_q = encode_dns_query(7, ".", 1, false, true)?;
    assert_eq!(root_q[3] & 0x10, 0x10);
    assert!(encode_dns_query(1, "a..b.com", 1, false, false).is_err());
    assert!(encode_dns_query(1, &format!("{}.com", "a".repeat(64)), 1, false, false).is_err());

    // decode_dns_response error paths
    assert!(decode_dns_response(&[0u8; 4]).is_err());
    // Truncated question
    let mut trunc_q = vec![0u8; 14];
    trunc_q[5] = 1;
    trunc_q[12] = 0; // root name, missing 4 bytes qtype/qclass
    assert!(decode_dns_response(&trunc_q).is_err());
    // Truncated answer header & truncated answer RDATA
    let mut trunc_ans = encode_dns_query(1, "a.com", 1, false, false)?;
    trunc_ans[7] = 1; // ANCOUNT = 1
    trunc_ans.push(0); // name, missing 10 bytes
    assert!(decode_dns_response(&trunc_ans).is_err());
    let mut trunc_rdata = encode_dns_query(1, "a.com", 1, false, false)?;
    trunc_rdata[7] = 1;
    trunc_rdata.extend_from_slice(&[0, 0, 1, 0, 1, 0, 0, 0, 10, 0, 20]); // rdlen=20, 0 bytes
    assert!(decode_dns_response(&trunc_rdata).is_err());
    // Name extends past packet / truncated compression pointer / label past packet
    let mut bad_ptr = vec![0u8; 13];
    bad_ptr[5] = 1;
    bad_ptr[12] = 0xc0; // missing second pointer byte
    assert!(decode_dns_response(&bad_ptr).is_err());
    let mut bad_lbl = vec![0u8; 14];
    bad_lbl[5] = 1;
    bad_lbl[12] = 10; // label len 10 > remaining
    assert!(decode_dns_response(&bad_lbl).is_err());
    let mut eof_name = vec![0u8; 12];
    eof_name[5] = 1;
    assert!(decode_dns_response(&eof_name).is_err());

    // Pointer loop protection
    let mut loop_pkt = vec![0u8; 16];
    loop_pkt[5] = 1; // QDCOUNT=1
    loop_pkt[12] = 0xc0;
    loop_pkt[13] = 0x0c; // points back to self
    assert!(matches!(
        decode_dns_response(&loop_pkt),
        Err(DnsWireError::PointerLoop)
    ));

    // Bad RDATA lengths for A, AAAA, MX, TXT, SOA, SRV and CAA
    for (rtype, rdata, reason) in [
        (1u16, &[1u8, 2][..], "A record != 4 bytes"),
        (28, &[1, 2], "AAAA != 16 bytes"),
        (15, &[0], "short MX"),
        (16, &[10, b'a'], "truncated TXT"),
        (6, &[0, 0], "short SOA"),
        (33, &[0, 1], "short SRV"),
        (257, &[0], "short CAA"),
        (257, &[0, 10, b'i'], "truncated CAA tag"),
    ] {
        assert_eq!(
            decode_dns_response(&build_mock_dns_response(1, "e.com", rtype, false, rdata)),
            Err(DnsWireError::MalformedPacket(reason.to_string())),
            "RRTYPE {rtype}"
        );
    }
    Ok(())
}

/// A name takes 255 bytes at most, one before each label and the zero at its end included
/// (RFC 1035, 2.3.4), wherever in the packet its parts are.
#[test]
fn a_name_that_is_longer_than_a_name_can_be_is_refused() -> TestResult {
    let label = |length: usize| "a".repeat(length);
    let refused = |reason: &str| Err(DnsWireError::MalformedPacket(reason.to_string()));
    let too_long = refused("name longer than 255 bytes");

    let owned_by = |last: usize| {
        let name = [63, 63, 63, last].map(label).join(".");
        let answer = build_mock_dns_response(1, &name, 1, false, &[192, 0, 2, 1]);
        (name, decode_dns_response(&answer))
    };
    let (longest, read) = owned_by(61);
    assert_eq!(read?.answers[0].name, longest);
    assert_eq!(owned_by(62).1, too_long);

    // An alias for a name that begins with a label of its own and goes on as the question's.
    let asked = [63, 63, 63].map(label).join(".");
    let alias_for = |first: u8, end: &[u8]| {
        let label = label(usize::from(first));
        let name = [&[first], label.as_bytes(), end].concat();
        decode_dns_response(&build_mock_dns_response(1, &asked, 5, false, &name))
    };
    let question = [0xc0, 0x0c];
    let longest = format!("{}.{asked}", label(61));
    assert_eq!(alias_for(61, &question)?.answers[0].display_value, longest);
    assert_eq!(alias_for(62, &question), too_long);

    // A length with one of its first two bits alone is no label's, and no pointer's.
    for length in [0x40, 0x80, 0xbf] {
        assert_eq!(alias_for(length, &[0]), refused("unknown kind of label"));
    }
    Ok(())
}

/// Every record of an answer can point to one name. A server that filled a packet of 64 KB with
/// that name had a probe copy it for each of them, gigabytes in all.
#[cfg(target_os = "linux")]
#[test]
fn an_answer_whose_records_share_a_long_name_takes_little_memory() -> TestResult {
    const RECORDS: u8 = 100;
    let name = vec!["a".repeat(63); 1_000].join(".");
    let mut answer = build_mock_dns_response(1, &name, 5, false, &[0xc0, 0x0c]);
    let record = answer.split_off(answer.len() - 14);
    answer.extend(record.repeat(usize::from(RECORDS)));
    answer[7] = RECORDS;

    ou_testkit::forget_most_memory()?;
    let before = ou_testkit::most_memory_kb()?;
    let read = decode_dns_response(&answer);
    let took = ou_testkit::most_memory_kb()? - before;
    assert!(took < 4_000, "{took} KB for {} bytes", answer.len());
    assert!(read.is_err());
    Ok(())
}

#[test]
fn dnssec_rr_parsing_and_chain_evaluation() -> TestResult {
    // DNSKEY RDATA: flags=257 (KSK), proto=3, alg=13 (ECDSAP256SHA256), pubkey bytes
    let mut dnskey_rdata = vec![0x01, 0x01, 0x03, 13];
    dnskey_rdata.extend_from_slice(&[0xaa; 32]);
    let key = parse_dnskey_rdata(&dnskey_rdata).ok_or("dnskey")?;
    assert_eq!(key.flags, 257);
    assert_eq!(key.algorithm, 13);
    let tag = key.key_tag.ok_or("key_tag")?;

    // DS RDATA referencing the same key tag
    let mut ds_rdata = tag.to_be_bytes().to_vec();
    ds_rdata.push(13); // alg
    ds_rdata.push(2); // SHA-256
    ds_rdata.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
    let ds = parse_ds_rdata(&ds_rdata).ok_or("ds")?;
    assert_eq!(ds.key_tag, tag);
    assert_eq!(ds.digest, "DEADBEEF");

    // RRSIG RDATA
    let mut rrsig_rdata = Vec::new();
    rrsig_rdata.extend_from_slice(&1u16.to_be_bytes()); // covers A
    rrsig_rdata.push(13); // alg
    rrsig_rdata.push(2); // labels
    rrsig_rdata.extend_from_slice(&300u32.to_be_bytes());
    let exp = Utc
        .with_ymd_and_hms(2027, 1, 1, 0, 0, 0)
        .single()
        .ok_or("dt")?;
    let inc = Utc
        .with_ymd_and_hms(2026, 12, 1, 0, 0, 0)
        .single()
        .ok_or("dt")?;
    rrsig_rdata.extend_from_slice(&(exp.timestamp() as u32).to_be_bytes());
    rrsig_rdata.extend_from_slice(&(inc.timestamp() as u32).to_be_bytes());
    rrsig_rdata.extend_from_slice(&tag.to_be_bytes());
    encode_dns_name("example.com", &mut rrsig_rdata)?;
    rrsig_rdata.extend_from_slice(&[0x11; 16]);
    let sig = parse_rrsig_rdata(&rrsig_rdata).ok_or("rrsig")?;
    assert_eq!(sig.type_covered, "A");
    assert_eq!(sig.signer_name, "example.com");

    // Too-short RDATA is rejected
    assert!(parse_dnskey_rdata(&[0, 1]).is_none());
    assert!(parse_ds_rdata(&[0, 1, 2]).is_none());
    assert!(parse_rrsig_rdata(&[0; 10]).is_none());

    let now = Utc
        .with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
        .single()
        .ok_or("now")?;
    let eval = evaluate_dnssec(DnssecEvaluationInput {
        domain_name: "example.com",
        dnskeys: vec![key],
        parent_ds_records: vec![ds],
        rrsigs: vec![sig],
        resolver_checks: vec![DnssecResolverCheck {
            resolver: "1.1.1.1".to_string(),
            ad_flag: true,
            servfail_when_validating: false,
            error: None,
        }],
        nameserver_checks: vec![
            DnssecNameserverCheck {
                name_server: "ns1.example.com".to_string(),
                soa_serial: Some("2026121101".to_string()),
                rrsig_expiration: None,
                error: None,
            },
            DnssecNameserverCheck {
                name_server: "ns2.example.com".to_string(),
                soa_serial: Some("2026121101".to_string()),
                rrsig_expiration: None,
                error: None,
            },
        ],
        response_time_in_ms: 14.2,
        now,
    });
    assert!(eval.is_chain_valid);
    assert!(eval.is_zone_signed);
    assert!(eval.is_parent_ds_present);
    assert!(eval.resolver_consensus_ad);
    assert!(eval.is_nameserver_consistent);
    assert!(eval.days_until_signature_expiry.is_some_and(|d| d > 20.0));
    Ok(())
}

#[test]
fn rrsig_type_covered_uses_mnemonics_for_known_types() -> TestResult {
    for (code, name) in [
        (1u16, "A"),
        (2, "NS"),
        (5, "CNAME"),
        (6, "SOA"),
        (15, "MX"),
        (16, "TXT"),
        (28, "AAAA"),
        (43, "DS"),
        (48, "DNSKEY"),
        (999, "TYPE999"),
    ] {
        // 18 fixed bytes followed by the root signer name.
        let mut rdata = vec![0u8; 19];
        rdata[..2].copy_from_slice(&code.to_be_bytes());
        let sig = parse_rrsig_rdata(&rdata).ok_or("RRSIG should parse")?;
        assert_eq!(sig.type_covered, name);
        assert_eq!(sig.signer_name, "");
    }
    Ok(())
}

fn rrsig_expiring(expiration: Option<&str>) -> DnssecRrsigRecord {
    DnssecRrsigRecord {
        type_covered: "A".to_string(),
        algorithm: 13,
        signer_name: "example.com".to_string(),
        key_tag: 1,
        inception: None,
        expiration: expiration.map(ToString::to_string),
    }
}

#[test]
fn evaluate_dnssec_reports_the_earliest_parsable_signature_expiration() -> TestResult {
    let now = Utc
        .with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
        .single()
        .ok_or("now")?;
    let eval = evaluate_dnssec(DnssecEvaluationInput {
        domain_name: "example.com",
        dnskeys: Vec::new(),
        parent_ds_records: Vec::new(),
        rrsigs: vec![
            rrsig_expiring(Some("2027-01-01T00:00:00Z")),
            rrsig_expiring(Some("2026-12-21T00:00:00Z")),
            rrsig_expiring(Some("2027-06-01T00:00:00Z")),
            rrsig_expiring(Some("not-a-date")),
            rrsig_expiring(None),
        ],
        resolver_checks: Vec::new(),
        nameserver_checks: Vec::new(),
        response_time_in_ms: 1.0,
        now,
    });
    assert_eq!(
        eval.earliest_signature_expiration.as_deref(),
        Some("2026-12-21T00:00:00Z")
    );
    assert_eq!(eval.days_until_signature_expiry, Some(10.0));
    // Signatures without keys, DS or answering resolvers never form a valid chain.
    assert!(!eval.is_zone_signed);
    assert!(!eval.is_chain_valid);
    Ok(())
}

#[test]
fn evaluate_dnssec_flags_inconsistent_nameserver_serials() {
    let ns_inconsistent = evaluate_dnssec(DnssecEvaluationInput {
        domain_name: "example.com",
        dnskeys: Vec::new(),
        parent_ds_records: Vec::new(),
        rrsigs: Vec::new(),
        resolver_checks: Vec::new(),
        nameserver_checks: vec![
            DnssecNameserverCheck {
                name_server: "ns1.example.com".to_string(),
                soa_serial: Some("100".to_string()),
                rrsig_expiration: None,
                error: None,
            },
            DnssecNameserverCheck {
                name_server: "ns2.example.com".to_string(),
                soa_serial: Some("200".to_string()),
                rrsig_expiration: None,
                error: None,
            },
        ],
        response_time_in_ms: 5.0,
        now: Utc::now(),
    });
    assert!(!ns_inconsistent.is_nameserver_consistent);
}

// -- Local DNS servers -------------------------------------------------------------

const RESPONSE_FLAGS: u16 = 0x8180; // QR, RD, RA, NOERROR
const FLAG_AD: u16 = 0x0020;
const FLAG_CD: u8 = 0x10; // in the second flags byte

/// Offset just past the single question of `query` (name, QTYPE, QCLASS).
fn question_end(query: &[u8]) -> usize {
    let mut pos = 12;
    while query[pos] != 0 {
        pos += 1 + usize::from(query[pos]);
    }
    pos + 5
}

fn query_type(query: &[u8]) -> u16 {
    let end = question_end(query);
    u16::from_be_bytes([query[end - 4], query[end - 3]])
}

/// The response to `query` (ID and question echoed) with `flags` and `answers`
/// (RRTYPE, RDATA), each owned by the question name through a compression pointer.
fn answer_query(query: &[u8], flags: u16, answers: &[(u16, Vec<u8>)]) -> Vec<u8> {
    let mut p = query[..2].to_vec();
    p.extend_from_slice(&flags.to_be_bytes());
    p.extend_from_slice(&1u16.to_be_bytes());
    p.extend_from_slice(&(answers.len() as u16).to_be_bytes());
    p.extend_from_slice(&[0, 0, 0, 0]);
    p.extend_from_slice(&query[12..question_end(query)]);
    for (rtype, rdata) in answers {
        p.extend_from_slice(&[0xc0, 0x0c]);
        p.extend_from_slice(&rtype.to_be_bytes());
        p.extend_from_slice(&1u16.to_be_bytes());
        p.extend_from_slice(&300u32.to_be_bytes());
        p.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        p.extend_from_slice(rdata);
    }
    p
}

fn respond_a_with_ad(query: &[u8]) -> Vec<u8> {
    answer_query(query, RESPONSE_FLAGS | FLAG_AD, &[(1, vec![1, 2, 3, 4])])
}

/// DNSKEY RDATA: KSK flags 257, protocol 3, ECDSAP256SHA256.
fn test_dnskey_rdata() -> Vec<u8> {
    let mut rdata = vec![0x01, 0x01, 0x03, 13];
    rdata.extend_from_slice(&[0xaa; 32]);
    rdata
}

/// DS RDATA delegating to [`test_dnskey_rdata`] (same key tag and algorithm).
fn test_ds_rdata() -> Vec<u8> {
    let mut rdata = compute_dnskey_key_tag(&test_dnskey_rdata())
        .to_be_bytes()
        .to_vec();
    rdata.extend_from_slice(&[13, 2]);
    rdata.extend_from_slice(&[0xbb; 32]);
    rdata
}

/// RRSIG RDATA over the A RRset by [`test_dnskey_rdata`], valid from `inception`
/// to `expiration` (UNIX seconds).
fn test_rrsig_rdata(inception: u32, expiration: u32) -> Vec<u8> {
    let mut rdata = 1u16.to_be_bytes().to_vec(); // type covered: A
    rdata.extend_from_slice(&[13, 2]); // algorithm, labels
    rdata.extend_from_slice(&300u32.to_be_bytes()); // original TTL
    rdata.extend_from_slice(&expiration.to_be_bytes());
    rdata.extend_from_slice(&inception.to_be_bytes());
    rdata.extend_from_slice(&compute_dnskey_key_tag(&test_dnskey_rdata()).to_be_bytes());
    rdata.extend_from_slice(b"\x07example\x03com\x00");
    rdata.extend_from_slice(&[0xcc; 16]);
    rdata
}

/// What a signed zone has: its key, its DS record, and an A record with its RRSIG.
fn signed_zone_answers(query: &[u8]) -> Vec<(u16, Vec<u8>)> {
    let now = Utc::now().timestamp() as u32;
    match query_type(query) {
        RRTYPE_DNSKEY => vec![(RRTYPE_DNSKEY, test_dnskey_rdata())],
        RRTYPE_DS => vec![(RRTYPE_DS, test_ds_rdata())],
        _ => vec![
            (1, vec![1, 2, 3, 4]),
            (
                RRTYPE_RRSIG,
                test_rrsig_rdata(now - 3600, now + 10 * 86_400),
            ),
        ],
    }
}

/// Validating resolver for a correctly signed zone: every answer has AD set.
fn respond_signed_zone(query: &[u8]) -> Vec<u8> {
    let answers = signed_zone_answers(query);
    answer_query(query, RESPONSE_FLAGS | FLAG_AD, &answers)
}

/// Validating resolver for a zone whose signatures do not verify: SERVFAIL unless the
/// query sets CD (checking disabled), and then what the zone has, without AD.
fn respond_bogus_zone(query: &[u8]) -> Vec<u8> {
    if query[3] & FLAG_CD != 0 {
        answer_query(query, RESPONSE_FLAGS, &signed_zone_answers(query))
    } else {
        answer_query(query, RESPONSE_FLAGS | 2, &[])
    }
}

/// Answers exactly `queries` UDP queries with `respond`; returns the queries received.
async fn serve_udp_dns(
    socket: UdpSocket,
    queries: usize,
    respond: fn(&[u8]) -> Vec<u8>,
) -> std::io::Result<Vec<Vec<u8>>> {
    let mut received = Vec::with_capacity(queries);
    let mut buf = [0u8; 4096];
    for _ in 0..queries {
        let (n, peer) = socket.recv_from(&mut buf).await?;
        socket.send_to(&respond(&buf[..n]), peer).await?;
        received.push(buf[..n].to_vec());
    }
    Ok(received)
}

type UdpDnsServer = JoinHandle<std::io::Result<Vec<Vec<u8>>>>;

async fn start_udp_dns(
    queries: usize,
    respond: fn(&[u8]) -> Vec<u8>,
) -> std::io::Result<(SocketAddr, UdpDnsServer)> {
    let socket = UdpSocket::bind("127.0.0.1:0").await?;
    let addr = socket.local_addr()?;
    Ok((addr, tokio::spawn(serve_udp_dns(socket, queries, respond))))
}

fn no_reply(_query: &[u8]) -> Vec<u8> {
    Vec::new()
}

/// Announces a 50-byte answer but never sends it.
fn length_prefix_only(_query: &[u8]) -> Vec<u8> {
    50u16.to_be_bytes().to_vec()
}

/// Accepts one DNS-over-TCP client, reads its framed query, writes `respond(query)` and,
/// if `hold_open`, keeps the connection until the client closes it. Returns the query.
async fn serve_dns_tcp(
    listener: TcpListener,
    respond: fn(&[u8]) -> Vec<u8>,
    hold_open: bool,
) -> std::io::Result<Vec<u8>> {
    let (mut stream, _) = listener.accept().await?;
    let len = stream.read_u16().await?;
    let mut query = vec![0u8; usize::from(len)];
    stream.read_exact(&mut query).await?;
    stream.write_all(&respond(&query)).await?;
    if hold_open {
        stream.read_to_end(&mut Vec::new()).await?;
    }
    Ok(query)
}

async fn start_dns_tcp(
    respond: fn(&[u8]) -> Vec<u8>,
    hold_open: bool,
) -> std::io::Result<(SocketAddr, JoinHandle<std::io::Result<Vec<u8>>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    Ok((
        addr,
        tokio::spawn(serve_dns_tcp(listener, respond, hold_open)),
    ))
}

/// The link-local IPv6 server `ip`, reached through the loopback interface (index 1).
fn on_loopback(ip: &str, port: u16) -> Result<SocketAddr, Box<dyn std::error::Error>> {
    Ok(SocketAddr::V6(std::net::SocketAddrV6::new(
        ip.parse()?,
        port,
        0,
        1,
    )))
}

#[test]
fn resolv_conf_nameservers_are_read_like_c_ares_reads_them() -> TestResult {
    // Node v26's `dns.getServers()` lists these servers, in this order, for this file.
    let resolv_conf = [
        "# a comment line",
        "; another",
        "nameserver 127.0.0.1:5353",
        "nameserver 10.0.0.1 10.0.0.2,10.0.0.3",
        "  nameserver\t4.4.4.4 # 9.9.9.9\r",
        "nameserver 7.7.7.7 ; 6.6.6.6",
        "NAMESERVER 1.2.3.4",
        "nameserver1.2.3.5",
        "nameserver bogus",
        "nameserver 1.2.3.4:0",
        "nameserver 1.2.3.4:99999",
        "nameserver [::1]:5353",
        "nameserver 2001:db8::1%nosuchif",
        "nameserver fe80::1%lo",
        "nameserver fe80::2%1",
        "nameserver fe80::3%nosuchif",
        "nameserver fe80::4",
        "nameserver [fe80::5]:5353%lo",
        "nameserver 5.5.5.5%lo",
        "search example.com",
        "options edns0",
    ]
    .join("\n");
    let expected = vec![
        "127.0.0.1:5353".parse::<SocketAddr>()?,
        "10.0.0.1:53".parse()?,
        "10.0.0.2:53".parse()?,
        "10.0.0.3:53".parse()?,
        "4.4.4.4:53".parse()?,
        "7.7.7.7:53".parse()?,
        "1.2.3.4:53".parse()?,
        "[::1]:5353".parse()?,
        "[2001:db8::1]:53".parse()?,
        on_loopback("fe80::1", 53)?,
        on_loopback("fe80::2", 53)?,
        on_loopback("fe80::5", 5353)?,
        "5.5.5.5:53".parse()?,
    ];
    assert_eq!(resolv_conf_nameservers(&resolv_conf), expected);
    Ok(())
}

#[tokio::test]
async fn the_system_dns_servers_are_the_nameservers_or_localhost() -> TestResult {
    let dir = tempfile::tempdir()?;
    let resolv_conf = dir.path().join("resolv.conf");
    std::fs::write(
        &resolv_conf,
        "options edns0\nnameserver 192.0.2.53\nnameserver 192.0.2.54\n",
    )?;
    assert_eq!(
        system_dns_servers(&resolv_conf).await,
        vec![
            "192.0.2.53:53".parse::<SocketAddr>()?,
            "192.0.2.54:53".parse::<SocketAddr>()?
        ]
    );

    let localhost = vec!["127.0.0.1:53".parse::<SocketAddr>()?];
    std::fs::write(
        &resolv_conf,
        "# nameserver 192.0.2.53\nsearch example.com\n",
    )?;
    assert_eq!(system_dns_servers(&resolv_conf).await, localhost);
    let missing = dir.path().join("missing.conf");
    assert_eq!(system_dns_servers(&missing).await, localhost);
    Ok(())
}

/// Before answering, sends a reply with another transaction ID and a reply with the
/// right ID from a different socket (a spoofed source).
async fn serve_udp_dns_after_stray_answers(
    socket: UdpSocket,
    stray: UdpSocket,
) -> std::io::Result<()> {
    let mut buf = [0u8; 512];
    let (n, peer) = socket.recv_from(&mut buf).await?;
    let query = &buf[..n];
    let mut wrong_id = answer_query(query, RESPONSE_FLAGS, &[(1, vec![6, 6, 6, 6])]);
    wrong_id[0] ^= 0xff;
    socket.send_to(&wrong_id, peer).await?;
    let spoofed = answer_query(query, RESPONSE_FLAGS, &[(1, vec![7, 7, 7, 7])]);
    stray.send_to(&spoofed, peer).await?;
    socket.send_to(&respond_a_with_ad(query), peer).await?;
    Ok(())
}

#[tokio::test]
async fn query_dns_wire_ignores_stray_and_spoofed_datagrams() -> TestResult {
    let socket = UdpSocket::bind("127.0.0.1:0").await?;
    let stray = UdpSocket::bind("127.0.0.1:0").await?;
    let addr = socket.local_addr()?;
    let server = tokio::spawn(serve_udp_dns_after_stray_answers(socket, stray));

    let msg = query_dns_wire(addr, "example.com", 1, false, false, Duration::from_secs(5)).await?;

    let values: Vec<&str> = msg
        .answers
        .iter()
        .map(|rr| rr.display_value.as_str())
        .collect();
    assert_eq!(values, vec!["1.2.3.4"]);
    joined(server).await??;
    Ok(())
}

#[tokio::test]
async fn query_dns_wire_asks_again_over_tcp_when_the_answer_is_truncated() -> TestResult {
    let server = FakeDns::start_with_tcp(
        |query| Some(dns_reply(query, DNS_FLAG_TC, &[])),
        |query| dns_reply(query, 0, &[(None, 1, 300, vec![1, 2, 3, 4])]),
    )
    .await?;
    let timeout = Duration::from_secs(5);
    let res = query_dns_wire(server.address, "example.com", 1, false, false, timeout).await?;
    let values: Vec<_> = res
        .answers
        .iter()
        .map(|rr| rr.display_value.as_str())
        .collect();
    assert_eq!(values, ["1.2.3.4"]);
    // The same query is replayed over TCP.
    assert_eq!(server.tcp_queries(), server.queries());
    Ok(())
}

#[tokio::test]
async fn query_dns_wire_reports_send_failures_as_transport_errors() {
    // Sending to the limited broadcast address without SO_BROADCAST is refused locally.
    let res = query_dns_wire(
        SocketAddr::from(([255, 255, 255, 255], 53)),
        "example.com",
        1,
        false,
        false,
        Duration::from_secs(5),
    )
    .await;
    assert!(
        matches!(res, Err(DnsWireError::Transport(ref e)) if !e.contains("timed out")),
        "{res:?}"
    );
}

fn sample_query() -> Result<Vec<u8>, DnsWireError> {
    encode_dns_query(1, "example.com", 1, false, false)
}

#[tokio::test]
async fn query_dns_tcp_reports_refused_connections() -> TestResult {
    let res = query_dns_tcp(
        SocketAddr::from(([127, 0, 0, 1], 1)),
        &sample_query()?,
        Duration::from_secs(5),
    )
    .await;
    assert!(
        matches!(res, Err(DnsWireError::Transport(ref e)) if e.contains("refused")),
        "{res:?}"
    );
    Ok(())
}

#[tokio::test]
async fn query_dns_tcp_times_out_connecting_to_an_unresponsive_server() -> TestResult {
    let (listener, _queued) = saturated_listener().await?;
    let res = query_dns_tcp(
        listener.local_addr()?,
        &sample_query()?,
        Duration::from_millis(200),
    )
    .await;
    assert_eq!(
        res,
        Err(DnsWireError::Transport(
            "DNS TCP connect timed out".to_string()
        ))
    );
    Ok(())
}

#[tokio::test]
async fn query_dns_tcp_rejects_queries_longer_than_the_length_prefix() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let res = query_dns_tcp(
        listener.local_addr()?,
        &vec![0u8; 70_000],
        Duration::from_secs(5),
    )
    .await;
    assert_eq!(
        res,
        Err(DnsWireError::MalformedPacket(
            "DNS query too large".to_string()
        ))
    );
    Ok(())
}

#[tokio::test]
async fn query_dns_tcp_reports_a_connection_closed_before_the_answer() -> TestResult {
    let (addr, server) = start_dns_tcp(no_reply, false).await?;
    let query = sample_query()?;
    let res = query_dns_tcp(addr, &query, Duration::from_secs(5)).await;
    assert!(
        matches!(res, Err(DnsWireError::Transport(ref e)) if !e.contains("timed out")),
        "{res:?}"
    );
    assert_eq!(joined(server).await??, query);
    Ok(())
}

#[tokio::test]
async fn query_dns_tcp_times_out_waiting_for_the_answer_length() -> TestResult {
    let (addr, server) = start_dns_tcp(no_reply, true).await?;
    let res = query_dns_tcp(addr, &sample_query()?, Duration::from_millis(100)).await;
    assert_eq!(
        res,
        Err(DnsWireError::Transport(
            "DNS TCP read timed out".to_string()
        ))
    );
    joined(server).await??;
    Ok(())
}

#[tokio::test]
async fn query_dns_tcp_reports_an_answer_cut_short() -> TestResult {
    let (addr, server) = start_dns_tcp(length_prefix_only, false).await?;
    let res = query_dns_tcp(addr, &sample_query()?, Duration::from_secs(5)).await;
    assert!(
        matches!(res, Err(DnsWireError::Transport(ref e)) if !e.contains("timed out")),
        "{res:?}"
    );
    joined(server).await??;
    Ok(())
}

#[tokio::test]
async fn query_dns_tcp_times_out_waiting_for_the_answer_body() -> TestResult {
    let (addr, server) = start_dns_tcp(length_prefix_only, true).await?;
    let res = query_dns_tcp(addr, &sample_query()?, Duration::from_millis(100)).await;
    assert_eq!(
        res,
        Err(DnsWireError::Transport(
            "DNS TCP body timed out".to_string()
        ))
    );
    joined(server).await??;
    Ok(())
}

// -- DnssecMonitor ------------------------------------------------------------------

#[tokio::test]
async fn check_dnssec_validates_a_correctly_signed_zone() -> TestResult {
    // DNSKEY, DS, and SOA (for RRSIGs) from the primary resolver, one A query per resolver,
    // then NS enumeration.
    let (addr, server) = start_udp_dns(6, respond_signed_zone).await?;
    let res = check_dnssec("example.com", &[addr, addr], Duration::from_secs(5)).await;

    assert!(res.is_zone_signed);
    assert!(res.is_parent_ds_present);
    assert!(res.resolver_consensus_ad);
    assert!(res.is_chain_valid);
    assert_eq!(res.dnskeys.len(), 1);
    assert_eq!(res.rrsigs.len(), 1);
    assert_eq!(res.resolver_checks.len(), 2);
    // Floored days until expiry (`Math.floor` in DnssecMonitor.ts).
    assert!(res
        .days_until_signature_expiry
        .is_some_and(|d| (d - d.floor()).abs() < f64::EPSILON && (9.0..=10.0).contains(&d)));
    let queries = joined(server).await??;
    let qtypes: Vec<u16> = queries.iter().map(Vec::as_slice).map(query_type).collect();
    assert_eq!(
        qtypes,
        vec![
            RRTYPE_DNSKEY,
            RRTYPE_DS,
            DnsRecordType::SOA.wire_code(),
            1,
            1,
            2
        ]
    );
    Ok(())
}

#[tokio::test]
async fn check_dnssec_detects_servfail_only_when_validating() -> TestResult {
    // DNSKEY, DS, SOA and A, each SERVFAIL and then again with CD (checking disabled), and NS
    // enumeration.
    let (addr, server) = start_udp_dns(9, respond_bogus_zone).await?;
    let res = check_dnssec("bogus.example.com", &[addr], Duration::from_secs(5)).await;

    // The zone is signed, and its chain is broken.
    assert!(!res.is_chain_valid);
    assert_eq!(res.failure_cause, "DNSSEC chain validation failed.");
    assert!(res.is_online && res.is_zone_signed && res.is_parent_ds_present);
    assert_eq!(res.dnskeys.len(), 1);
    assert!(res.days_until_signature_expiry.is_some());
    assert_eq!(
        res.resolver_checks,
        vec![DnssecResolverCheck {
            resolver: "127.0.0.1".to_string(),
            ad_flag: false,
            servfail_when_validating: true,
            error: None,
        }]
    );
    let queries = joined(server).await??;
    let cd_bits: Vec<bool> = queries.iter().map(|q| q[3] & FLAG_CD != 0).collect();
    assert_eq!(
        cd_bits,
        [false, true, false, true, false, true, false, true, false]
    );
    Ok(())
}

/// How a DNS server of a test answers a question.
type Answering = fn(&[u8]) -> Vec<u8>;

#[tokio::test]
async fn a_dnssec_check_whose_questions_are_refused_does_not_say_that_the_zone_is_unsigned(
) -> TestResult {
    let cases: [(Answering, usize, &str, bool); 4] = [
        (
            |query| answer_query(query, RESPONSE_FLAGS | 5, &[]),
            4,
            "The DNS server 127.0.0.1 answered REFUSED when it was asked for the DNSKEY records of example.com.",
            false,
        ),
        // Also without validation.
        (
            |query| answer_query(query, RESPONSE_FLAGS | 2, &[]),
            8,
            "The DNS server 127.0.0.1 answered SERVFAIL when it was asked for the DNSKEY records of example.com.",
            false,
        ),
        // One that knows the zone's keys alone.
        (
            |query| match query_type(query) {
                RRTYPE_DS => answer_query(query, RESPONSE_FLAGS | 4, &[]),
                _ => respond_signed_zone(query),
            },
            4,
            "The DNS server 127.0.0.1 answered NOTIMP when it was asked for the DS records of example.com.",
            false,
        ),
        // One that says nothing about them.
        (
            |query| match query_type(query) {
                RRTYPE_DNSKEY => Vec::new(),
                _ => respond_signed_zone(query),
            },
            4,
            "The DNS server 127.0.0.1 gave no answer about the DNSKEY records of example.com: DNS transport error: DNS UDP query timed out.",
            true,
        ),
    ];
    for (respond, queries, cause, is_timeout) in cases {
        let (addr, server) = start_udp_dns(queries, respond).await?;
        let timeout = Duration::from_millis(500);
        let res = check_dnssec_with_ns_resolver("example.com", &[addr], timeout, None).await;
        joined(server).await??;
        assert_eq!(res.failure_cause, cause);
        assert!(!res.is_online);
        assert_eq!(res.is_timeout, Some(is_timeout), "{cause}");
        // Who was asked is told all the same.
        assert_eq!(res.resolver_checks.len(), 1, "{cause}");
    }
    Ok(())
}

#[tokio::test]
async fn a_name_that_does_not_exist_is_not_signed() -> TestResult {
    let not_there = |query: &[u8]| answer_query(query, RESPONSE_FLAGS | 3, &[]);
    let (addr, server) = start_udp_dns(4, not_there).await?;
    let timeout = Duration::from_secs(5);
    let res = check_dnssec_with_ns_resolver("nx.example.com", &[addr], timeout, None).await;
    joined(server).await??;
    assert!(res.is_online && !res.is_zone_signed && !res.is_chain_valid);
    assert_eq!(res.failure_cause, "DNSSEC chain validation failed.");
    Ok(())
}

#[tokio::test]
async fn check_dnssec_records_unanswered_resolvers() -> TestResult {
    // Primary answers DNSKEY, DS, SOA, and its own A query; second resolver stays silent.
    let (primary, server) = start_udp_dns(4, respond_signed_zone).await?;
    let silent = UdpSocket::bind("127.0.0.1:0").await?;
    let res = check_dnssec_with_ns_resolver(
        "example.com",
        &[primary, silent.local_addr()?],
        Duration::from_millis(80),
        None,
    )
    .await;
    joined(server).await??;
    assert!(!res.is_chain_valid);
    assert!(!res.resolver_consensus_ad);
    assert_eq!(res.resolver_checks.len(), 2);
    assert_eq!(res.resolver_checks[0].error, None);
    assert_eq!(
        res.resolver_checks[1].error.as_deref(),
        Some("DNS transport error: DNS UDP query timed out")
    );
    Ok(())
}

#[tokio::test]
async fn check_dnssec_requires_a_resolver() {
    let res = check_dnssec("example.com", &[], Duration::from_millis(50)).await;
    assert!(!res.is_online);
    assert_eq!(res.failure_cause, "No DNSSEC resolvers configured");
}

// -- DomainMonitor ------------------------------------------------------------------

#[test]
fn domain_names_are_normalized_and_validated() {
    assert!(is_valid_domain("example.com"));
    assert!(!is_valid_domain("localhost"));
    assert!(!is_valid_domain("-bad.com"));
    assert!(!is_valid_domain(""));
    assert!(!is_valid_domain("192.168.1.1"));
    assert_eq!(normalize_domain(" Example.COM. "), "example.com");
    assert_eq!(
        normalize_domain("https://user:pass@Example.COM:443/pricing?a=1#top"),
        "example.com"
    );
    assert_eq!(normalize_domain("münchen.de"), "xn--mnchen-3ya.de");
    assert!(is_valid_domain(&normalize_domain("münchen.de")));
    assert_eq!(
        domain_suffix_candidates("a.b.example.com"),
        vec!["a.b.example.com", "b.example.com", "example.com", "com"]
    );
}

#[test]
fn rdap_registrar_url_falls_back_to_links_and_other_vcard_properties_are_ignored() {
    let res = parse_rdap_json(
        "example.com",
        &json!({
            "entities": [{
                "roles": ["registrar"],
                "vcardArray": ["vcard", [
                    ["version", {}, "text", "4.0"],
                    "not-a-property",
                    ["fn", {}, "text", "Example Registrar"]
                ]],
                "links": [{"href": "https://registrar.example/rdap"}]
            }]
        }),
        1.0,
    );
    assert_eq!(res.registrar.as_deref(), Some("Example Registrar"));
    assert_eq!(
        res.registrar_url.as_deref(),
        Some("https://registrar.example/rdap")
    );
    assert_eq!(res.created_date, None);
    assert_eq!(res.expires_date, None);
}

#[test]
fn rdap_registrar_without_vcard_or_links_has_no_name_or_url() {
    let res = parse_rdap_json(
        "example.com",
        &json!({"entities": [{"roles": ["registrar"]}]}),
        1.0,
    );
    assert_eq!(res.registrar, None);
    assert_eq!(res.registrar_url, None);
}

#[test]
fn rdap_without_entities_or_events_reports_only_the_domain() {
    let res = parse_rdap_json("Example.COM.", &json!({}), 2.5);
    assert!(res.is_online);
    assert_eq!(res.domain_name, "example.com");
    assert_eq!(res.response_time_in_ms, 2.5);
    assert_eq!(res.registrar, None);
    assert_eq!(res.updated_date, None);
    assert_eq!(res.name_servers, None);
    assert_eq!(res.dnssec, None);
    assert_eq!(res.lookup_method, Some(DomainLookupMethod::Rdap));
}

#[test]
fn rdap_parser_reads_unsigned_delegations_and_leaves_the_time_of_the_database_out() {
    let rdap_min = parse_rdap_json(
        "min.example",
        &json!({
            "secureDNS": {"delegationSigned": false},
            "events": [
                {"eventAction": "last update of RDAP database", "eventDate": "2025-01-01T00:00:00Z"},
                {"eventAction": "other", "eventDate": "2025-01-01T00:00:00Z"}
            ],
            "entities": [
                {"roles": ["abuse"]},
                {
                    "roles": ["registrar"],
                    "vcardArray": ["vcard", [["fn", {}, "text", "Reg"], ["url", {}, "uri", "https://reg.test"]]]
                }
            ]
        }),
        5.0,
    );
    assert_eq!(rdap_min.dnssec.as_deref(), Some("unsigned"));
    assert_eq!(rdap_min.registrar_url.as_deref(), Some("https://reg.test"));
    assert_eq!(rdap_min.updated_date, None);
    assert!(rdap_min.name_servers.is_none());
    assert!(rdap_min.domain_status.is_none());
}

#[test]
fn whois_parser_recognizes_every_date_alias() {
    for (line, created, updated, expires) in [
        (
            "Creation Date: 2020-01-01",
            Some("2020-01-01T00:00:00Z"),
            None,
            None,
        ),
        (
            "Created: 2020-01-02",
            Some("2020-01-02T00:00:00Z"),
            None,
            None,
        ),
        (
            "Created On: 2020-01-03",
            Some("2020-01-03T00:00:00Z"),
            None,
            None,
        ),
        (
            "Registered: 19960424 #7137",
            Some("1996-04-24T00:00:00Z"),
            None,
            None,
        ),
        (
            "Updated Date: 2021-01-01",
            None,
            Some("2021-01-01T00:00:00Z"),
            None,
        ),
        (
            "Last Updated: 2021-01-02",
            None,
            Some("2021-01-02T00:00:00Z"),
            None,
        ),
        (
            "Last Modified: 2021-01-04",
            None,
            Some("2021-01-04T00:00:00Z"),
            None,
        ),
        (
            "changed: 2021-01-03",
            None,
            Some("2021-01-03T00:00:00Z"),
            None,
        ),
        (
            "Registry Expiry Date: 2030-01-01",
            None,
            None,
            Some("2030-01-01T00:00:00Z"),
        ),
        (
            "Registrar Registration Expiration Date: 2030-01-02",
            None,
            None,
            Some("2030-01-02T00:00:00Z"),
        ),
        (
            "Expiration Date: 2030-01-03",
            None,
            None,
            Some("2030-01-03T00:00:00Z"),
        ),
        (
            "Expires On: 2030-01-04",
            None,
            None,
            Some("2030-01-04T00:00:00Z"),
        ),
        (
            "paid-till: 2030-01-05",
            None,
            None,
            Some("2030-01-05T00:00:00Z"),
        ),
        (
            "Expires: 14-Feb-2027",
            None,
            None,
            Some("2027-02-14T00:00:00Z"),
        ),
        (
            "Expiry Date: 16-11-2035",
            None,
            None,
            Some("2035-11-16T00:00:00Z"),
        ),
        (
            "Renewal Date: 31.8.2027 00:00:00",
            None,
            None,
            Some("2027-08-31T00:00:00Z"),
        ),
        (
            "Valid Until: 20280424",
            None,
            None,
            Some("2028-04-24T00:00:00Z"),
        ),
        (
            "Expiration Time: 2029-05-06 12:30:00 UTC",
            None,
            None,
            Some("2029-05-06T12:30:00Z"),
        ),
        ("Expires Date: unparseable-garbage", None, None, None),
    ] {
        let res = parse_whois_text("example.com", line, 1.0);
        assert_eq!(
            (
                res.created_date.as_deref(),
                res.updated_date.as_deref(),
                res.expires_date.as_deref()
            ),
            (created, updated, expires),
            "{line}"
        );
    }
}

#[test]
fn whois_parser_keeps_first_values_and_deduplicates_lists() {
    let res = parse_whois_text(
        "example.com",
        "% comment\n# hash\nno-colon-line\nEmpty:\n\
         Registrar: First Registrar\nRegistrar: Second Registrar\n\
         Updated Date: 2021-01-01\nchanged: 2022-01-01\n\
         Name Server: NS1.EXAMPLE.COM\nnserver: ns1.example.com. 192.0.2.1\n\
         Name Server: ns2.example.com\n\
         Domain Status: ok https://icann.org/epp#ok\nstatus: ok\nstatus: clientHold\n\
         Other: ignored\n",
        3.0,
    );
    assert_eq!(res.registrar.as_deref(), Some("First Registrar"));
    assert_eq!(res.updated_date.as_deref(), Some("2021-01-01T00:00:00Z"));
    assert_eq!(
        res.name_servers,
        Some(vec![
            "ns1.example.com".to_string(),
            "ns2.example.com".to_string()
        ])
    );
    assert_eq!(
        res.domain_status,
        Some(vec!["ok".to_string(), "clientHold".to_string()])
    );
    assert_eq!(res.lookup_method, Some(DomainLookupMethod::Whois));

    let empty = parse_whois_text("min.example", "No match for domain\n", 1.0);
    assert!(empty.name_servers.is_none());
    assert!(empty.domain_status.is_none());
}

async fn start_http(app: Router) -> std::io::Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(axum::serve(listener, app).into_future());
    Ok(addr)
}

#[tokio::test]
async fn query_rdap_url_parses_the_registry_answer() -> TestResult {
    let rdap_app = Router::new().route(
        "/domain/example.com",
        get(|| async {
            Json(json!({
                "ldhName": "EXAMPLE.COM",
                "status": ["client transfer prohibited"],
                "nameservers": [{"ldhName": "NS1.EXAMPLE.COM"}],
                "secureDNS": {"delegationSigned": true},
                "events": [
                    {"eventAction": "registration", "eventDate": "1995-08-14T04:00:00Z"},
                    {"eventAction": "last changed", "eventDate": "2025-08-14T07:01:44Z"},
                    {"eventAction": "expiration", "eventDate": "2028-08-13T04:00:00Z"}
                ],
                "entities": [{
                    "roles": ["registrar"],
                    "vcardArray": ["vcard", [["fn", {}, "text", "Example Registrar Inc."]]],
                    "links": [{"href": "https://registrar.example"}]
                }]
            }))
        }),
    );
    let rdap_addr = start_http(rdap_app).await?;

    let policy = loopback_ssrf_policy();
    let rdap_res = query_rdap_url_with_policy(
        "example.com",
        &format!("http://{rdap_addr}/domain/example.com"),
        Duration::from_secs(5),
        &TrustedCas::default(),
        &ProbeProxy::default(),
        &policy,
        None,
    )
    .await?;
    assert!(rdap_res.is_online);
    assert_eq!(
        rdap_res.registrar.as_deref(),
        Some("Example Registrar Inc.")
    );
    assert_eq!(
        rdap_res.registrar_url.as_deref(),
        Some("https://registrar.example")
    );
    assert_eq!(rdap_res.dnssec.as_deref(), Some("signedDelegation"));
    assert_eq!(
        rdap_res.created_date.as_deref(),
        Some("1995-08-14T04:00:00Z")
    );
    assert_eq!(
        rdap_res.updated_date.as_deref(),
        Some("2025-08-14T07:01:44Z")
    );
    assert_eq!(
        rdap_res.expires_date.as_deref(),
        Some("2028-08-13T04:00:00Z")
    );
    assert_eq!(
        rdap_res.name_servers,
        Some(vec!["ns1.example.com".to_string()])
    );
    assert_eq!(
        rdap_res.domain_status,
        Some(vec!["clientTransferProhibited".to_string()])
    );
    assert_eq!(rdap_res.lookup_method, Some(DomainLookupMethod::Rdap));
    Ok(())
}

#[tokio::test]
async fn query_rdap_url_reports_http_json_and_transport_failures() -> TestResult {
    let err_app = Router::new()
        .route("/404", get(|| async { http::StatusCode::NOT_FOUND }))
        .route(
            "/429",
            get(|| async { http::StatusCode::TOO_MANY_REQUESTS }),
        )
        .route("/empty", get(|| async { "{}" }))
        .route(
            "/notice",
            get(|| async { r#"{"notices":[{"title":"Terms"}]}"# }),
        )
        .route(
            "/free",
            get(|| async { r#"{"ldhName":"e.com","status":["free"]}"# }),
        )
        .route("/badjson", get(|| async { "not json" }));
    let err_addr = start_http(err_app).await?;

    let policy = loopback_ssrf_policy();
    assert_eq!(
        query_rdap_url_with_policy(
            "e.com",
            &format!("http://{err_addr}/404"),
            Duration::from_secs(5),
            &TrustedCas::default(),
            &ProbeProxy::default(),
            &policy,
            None,
        )
        .await,
        Err(DomainLookupFailure {
            message: format!("The registry's RDAP service reports that this domain is not registered (HTTP 404 from http://{err_addr}/404)."),
            is_timeout: false,
            is_retryable: false,
        })
    );
    // An answer without a registration is no good answer: neither one that has nothing to say
    // about the domain, nor one that calls it free.
    for (path, message) in [
        (
            "429",
            format!("RDAP server returned HTTP 429 for http://{err_addr}/429."),
        ),
        (
            "empty",
            format!(
                "RDAP server at http://{err_addr}/empty answered without any registration data."
            ),
        ),
        (
            "notice",
            format!(
                "RDAP server at http://{err_addr}/notice answered without any registration data."
            ),
        ),
        (
            "free",
            format!(
                "RDAP server at http://{err_addr}/free answered without any registration data."
            ),
        ),
    ] {
        let answered = query_rdap_url_with_policy(
            "e.com",
            &format!("http://{err_addr}/{path}"),
            Duration::from_secs(5),
            &TrustedCas::default(),
            &ProbeProxy::default(),
            &policy,
            None,
        )
        .await;
        let failure = DomainLookupFailure {
            message,
            is_timeout: false,
            is_retryable: true,
        };
        assert_eq!(answered, Err(failure), "{path}");
    }
    let bad_json = query_rdap_url_with_policy(
        "e.com",
        &format!("http://{err_addr}/badjson"),
        Duration::from_secs(5),
        &TrustedCas::default(),
        &ProbeProxy::default(),
        &policy,
        None,
    )
    .await;
    assert!(
        bad_json
            .as_ref()
            .is_err_and(|e| e.message.starts_with("RDAP invalid JSON: ") && e.is_retryable),
        "{bad_json:?}"
    );
    let refused = query_rdap_url_with_policy(
        "e.com",
        "http://127.0.0.1:1/x",
        Duration::from_secs(5),
        &TrustedCas::default(),
        &ProbeProxy::default(),
        &policy,
        None,
    )
    .await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|e| e.message.starts_with("RDAP request failed: ") && e.is_retryable),
        "{refused:?}"
    );
    Ok(())
}

/// Accepts one WHOIS client, reads its query, writes `reply` and then either keeps the
/// connection until the client leaves (`hold_open`) or closes it. Returns the query.
async fn serve_whois(
    listener: TcpListener,
    reply: Vec<u8>,
    hold_open: bool,
) -> std::io::Result<String> {
    let (mut stream, _) = listener.accept().await?;
    let mut query = [0u8; 256];
    let n = stream.read(&mut query).await?;
    stream.write_all(&reply).await?;
    if hold_open {
        stream.read_to_end(&mut Vec::new()).await?;
    }
    Ok(String::from_utf8_lossy(&query[..n]).into_owned())
}

/// Accepts one WHOIS client, reads its query and aborts the connection (RST).
async fn serve_whois_reset(listener: TcpListener) -> std::io::Result<String> {
    let (mut stream, _) = listener.accept().await?;
    let mut query = [0u8; 256];
    let n = stream.read(&mut query).await?;
    stream.set_zero_linger()?;
    Ok(String::from_utf8_lossy(&query[..n]).into_owned())
}

async fn start_whois(
    reply: &[u8],
    hold_open: bool,
) -> std::io::Result<(SocketAddr, JoinHandle<std::io::Result<String>>)> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    Ok((
        addr,
        tokio::spawn(serve_whois(listener, reply.to_vec(), hold_open)),
    ))
}

/// Asks a mock server the way a lookup asks a registry.
async fn ask_whois(
    domain_name: &str,
    server: SocketAddr,
    timeout: Duration,
) -> Result<String, DomainLookupFailure> {
    query_whois_raw(domain_name, &[server], timeout).await
}

/// An IANA that names `registry` as the server of every ending. As the real one it goes on with
/// what it knows about the ending itself.
async fn start_iana(
    registry: SocketAddr,
) -> std::io::Result<(SocketAddr, JoinHandle<std::io::Result<String>>)> {
    let answer = format!(
        "% IANA WHOIS server\r\n\r\nrefer:        {registry}\r\n\r\ndomain:       ENDING\r\n\
         nserver:      NS1.NIC.ENDING 192.0.2.1\r\nstatus:       ACTIVE\r\n\
         created:      1997-09-16\r\nchanged:      2026-11-03\r\nsource:       IANA\r\n"
    );
    start_whois(answer.as_bytes(), false).await
}

#[tokio::test]
async fn a_whois_answer_is_read_to_its_end() -> TestResult {
    let reply = "Domain Name: EXAMPLE.COM\r\n\
                 Registrar: Test Registrar LLC\r\n\
                 Registrar URL: https://whois.registrar.test\r\n\
                 Creation Date: 2020-01-01T00:00:00Z\r\n\
                 Updated Date: 2025-01-01T00:00:00Z\r\n\
                 Registry Expiry Date: 2029-01-01T00:00:00Z\r\n\
                 Name Server: NS1.TEST.COM\r\n\
                 Name Server: NS2.TEST.COM\r\n\
                 DNSSEC: unsigned\r\n\
                 Domain Status: clientDeleteProhibited https://icann.org/epp\r\n";
    let (addr, server) = start_whois(reply.as_bytes(), false).await?;

    let answer = ask_whois("example.com", addr, Duration::from_secs(5)).await?;
    let whois_res = parse_whois_text("Example.COM.", &answer, 1.0);

    assert!(whois_res.is_online);
    assert_eq!(whois_res.domain_name, "example.com");
    assert_eq!(whois_res.registrar.as_deref(), Some("Test Registrar LLC"));
    assert_eq!(
        whois_res.registrar_url.as_deref(),
        Some("https://whois.registrar.test")
    );
    assert_eq!(
        whois_res.created_date.as_deref(),
        Some("2020-01-01T00:00:00Z")
    );
    assert_eq!(
        whois_res.expires_date.as_deref(),
        Some("2029-01-01T00:00:00Z")
    );
    assert_eq!(
        whois_res.name_servers,
        Some(vec!["ns1.test.com".to_string(), "ns2.test.com".to_string()])
    );
    assert_eq!(whois_res.dnssec.as_deref(), Some("unsigned"));
    assert_eq!(
        whois_res.domain_status,
        Some(vec!["clientDeleteProhibited".to_string()])
    );
    assert_eq!(whois_res.lookup_method, Some(DomainLookupMethod::Whois));
    // The question ends with CRLF.
    assert_eq!(joined(server).await??, "example.com\r\n");
    Ok(())
}

#[tokio::test]
async fn a_whois_answer_is_read_up_to_the_response_cap() -> TestResult {
    // The server never closes: the cap alone must end the read.
    let mut reply = b"Registrar: Capped Registrar\r\n".to_vec();
    reply.resize(WHOIS_MAX_RESPONSE_BYTES, b'%');
    let (addr, server) = start_whois(&reply, true).await?;

    let answer = ask_whois("example.com", addr, Duration::from_secs(10)).await?;
    let res = parse_whois_text("example.com", &answer, 1.0);

    assert_eq!(res.registrar.as_deref(), Some("Capped Registrar"));
    joined(server).await??;
    Ok(())
}

#[tokio::test]
async fn a_whois_server_that_stays_silent_times_out() -> TestResult {
    let (addr, server) = start_whois(&[], true).await?;
    let res = ask_whois("example.com", addr, Duration::from_millis(100)).await;
    let failure = res.err().ok_or("expected a read timeout")?;
    assert_eq!(failure.message, "WHOIS read timed out");
    assert!(failure.is_timeout);
    joined(server).await??;
    Ok(())
}

#[tokio::test]
async fn a_reset_whois_connection_is_reported() -> TestResult {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let server = tokio::spawn(serve_whois_reset(listener));

    let res = ask_whois("example.com", addr, Duration::from_secs(5)).await;

    assert!(
        res.as_ref()
            .is_err_and(|e| e.message.starts_with("WHOIS read failed: ")),
        "{res:?}"
    );
    assert_eq!(joined(server).await??, "example.com\r\n");
    Ok(())
}

#[tokio::test]
async fn whois_connection_failures_are_reported() -> TestResult {
    let refused = ask_whois(
        "e.com",
        SocketAddr::from(([127, 0, 0, 1], 1)),
        Duration::from_secs(5),
    )
    .await;
    assert!(
        refused
            .as_ref()
            .is_err_and(|e| e.message.starts_with("WHOIS connect failed: ")),
        "{refused:?}"
    );

    let (listener, _queued) = saturated_listener().await?;
    let addr = listener.local_addr()?;
    let silent = ask_whois("e.com", addr, Duration::from_millis(200)).await;
    assert_eq!(
        silent.map_err(|e| (e.message, e.is_timeout)),
        Err((format!("WHOIS connect to {addr} timed out"), true))
    );
    Ok(())
}

#[tokio::test]
async fn domain_lookup_auto_falls_back_to_whois_with_referrals_and_combines_failures() -> TestResult
{
    // Fake RDAP server returning 503 for example.com and 404 for missing.com.
    let rdap_app = Router::new()
        .route(
            "/domain/example.com",
            get(|| async { http::StatusCode::SERVICE_UNAVAILABLE }),
        )
        .route(
            "/domain/missing.com",
            get(|| async { http::StatusCode::NOT_FOUND }),
        );
    let rdap_addr = crate::test_support::serve(rdap_app).await?;

    // Hop 2 registrar WHOIS server returning actual registration record.
    let registrar_body = b"Domain Name: EXAMPLE.COM\r\nRegistrar: Example Registrar LLC\r\nRegistry Expiry Date: 2031-05-01T00:00:00Z\r\nName Server: ns1.example.com\r\n";
    let (reg_addr, reg_server) = start_whois(registrar_body, false).await?;

    // Hop 1 IANA-style WHOIS server returning a referral to reg_addr.
    let iana_body = format!("refer: {reg_addr}\r\n");
    let (iana_addr, iana_server) = start_whois(iana_body.as_bytes(), false).await?;
    let iana_spec = iana_addr.to_string();

    let trusted_cas = TrustedCas::default();
    let proxy = ProbeProxy::default();
    let policy = loopback_ssrf_policy();
    let egress = RdapEgress {
        trusted_cas: &trusted_cas,
        proxy: &proxy,
        ssrf_policy: &policy,
        private_network_hint: None,
        whois_server: Some(&iana_spec),
        rdap_bootstrap_url: None,
        whois_port_policy: WhoisPortPolicy::AllowEphemeralAll,
    };

    // Auto mode falls back to WHOIS when RDAP fails with 503 and follows referral.
    let rdap_example_url = format!("http://{rdap_addr}/domain/example.com");
    let res = lookup_domain(
        "example.com",
        Some(&rdap_example_url),
        Duration::from_secs(5),
        0,
        DomainLookupMethod::Auto,
        None,
        egress,
    )
    .await
    .ok_or("expected domain response")?;
    assert!(res.is_online, "{}", res.failure_cause);
    assert_eq!(res.lookup_method, Some(DomainLookupMethod::Whois));
    assert_eq!(res.registrar.as_deref(), Some("Example Registrar LLC"));
    assert_eq!(res.expires_date.as_deref(), Some("2031-05-01T00:00:00Z"));
    joined(iana_server).await??;
    joined(reg_server).await??;

    // Auto mode does NOT fall back to WHOIS when RDAP returns authoritative 404.
    let rdap_missing_url = format!("http://{rdap_addr}/domain/missing.com");
    let missing = lookup_domain(
        "missing.com",
        Some(&rdap_missing_url),
        Duration::from_secs(5),
        0,
        DomainLookupMethod::Auto,
        None,
        egress,
    )
    .await
    .ok_or("expected missing domain response")?;
    assert!(!missing.is_online);
    assert_eq!(
        missing.failure_cause,
        format!("The registry's RDAP service reports that this domain is not registered (HTTP 404 from {rdap_missing_url}).")
    );

    // When both RDAP and WHOIS fail, Auto combines both errors in Node's exact sentence.
    let closed_whois = ou_runtime::testing::address_of_its_own()?;
    let closed_spec = closed_whois.to_string();
    let both_fail_egress = RdapEgress {
        trusted_cas: &trusted_cas,
        proxy: &proxy,
        ssrf_policy: &policy,
        private_network_hint: None,
        whois_server: Some(&closed_spec),
        rdap_bootstrap_url: None,
        whois_port_policy: WhoisPortPolicy::AllowEphemeralAll,
    };
    let combined = lookup_domain(
        "example.com",
        Some(&rdap_example_url),
        Duration::from_secs(2),
        0,
        DomainLookupMethod::Auto,
        None,
        both_fail_egress,
    )
    .await
    .ok_or("expected combined failure response")?;
    assert!(!combined.is_online);
    assert!(
        combined
            .failure_cause
            .starts_with("Could not read registration data for example.com. RDAP: "),
        "{}",
        combined.failure_cause
    );
    assert!(
        combined.failure_cause.contains(" WHOIS: "),
        "{}",
        combined.failure_cause
    );
    Ok(())
}

#[derive(Debug)]
struct MapNsResolver(BTreeMap<String, SocketAddr>);

#[async_trait]
impl HostResolver for MapNsResolver {
    async fn lookup(&self, host: &str, _port: u16) -> std::io::Result<Vec<SocketAddr>> {
        self.0
            .get(host)
            .copied()
            .map(|sa| vec![sa])
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::NotFound, "unknown ns"))
    }
}

fn build_soa_rdata(serial: u32) -> Vec<u8> {
    let mut rdata = Vec::new();
    let _ = encode_dns_name("ns1.example.com", &mut rdata);
    let _ = encode_dns_name("hostmaster.example.com", &mut rdata);
    rdata.extend_from_slice(&serial.to_be_bytes());
    rdata.extend_from_slice(&3600u32.to_be_bytes());
    rdata.extend_from_slice(&600u32.to_be_bytes());
    rdata.extend_from_slice(&86400u32.to_be_bytes());
    rdata.extend_from_slice(&300u32.to_be_bytes());
    rdata
}

fn build_ns_list_response(id: u16, domain: &str, nameservers: &[&str]) -> Vec<u8> {
    let mut p = Vec::new();
    p.extend_from_slice(&id.to_be_bytes());
    p.extend_from_slice(&0x8180u16.to_be_bytes());
    p.extend_from_slice(&1u16.to_be_bytes());
    p.extend_from_slice(&(nameservers.len() as u16).to_be_bytes());
    p.extend_from_slice(&0u16.to_be_bytes());
    p.extend_from_slice(&0u16.to_be_bytes());
    let _ = encode_dns_name(domain, &mut p);
    p.extend_from_slice(&DnsRecordType::NS.wire_code().to_be_bytes());
    p.extend_from_slice(&1u16.to_be_bytes());
    for ns in nameservers {
        let mut rdata = Vec::new();
        let _ = encode_dns_name(ns, &mut rdata);
        p.extend_from_slice(&[0xc0, 0x0c]);
        p.extend_from_slice(&DnsRecordType::NS.wire_code().to_be_bytes());
        p.extend_from_slice(&1u16.to_be_bytes());
        p.extend_from_slice(&300u32.to_be_bytes());
        p.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
        p.extend_from_slice(&rdata);
    }
    p
}

#[tokio::test]
async fn check_dnssec_verifies_authoritative_nameserver_consistency_and_overall_budget(
) -> TestResult {
    // Two authoritative nameservers with different SOA serials -> inconsistent!
    let (ns1_addr, ns1_srv) = start_udp_dns(1, |q| {
        let id = u16::from_be_bytes([q[0], q[1]]);
        build_mock_dns_response(
            id,
            "example.com",
            DnsRecordType::SOA.wire_code(),
            true,
            &build_soa_rdata(2026121501),
        )
    })
    .await?;
    let (ns2_addr, ns2_srv) = start_udp_dns(1, |q| {
        let id = u16::from_be_bytes([q[0], q[1]]);
        build_mock_dns_response(
            id,
            "example.com",
            DnsRecordType::SOA.wire_code(),
            true,
            &build_soa_rdata(2026121502),
        )
    })
    .await?;

    // Primary resolver answers DNSKEY, DS, SOA, A, and NS -> [ns1.example.com, ns2.example.com].
    let (primary_addr, primary_srv) = start_udp_dns(5, |q| {
        if query_type(q) == DnsRecordType::NS.wire_code() {
            let id = u16::from_be_bytes([q[0], q[1]]);
            build_ns_list_response(id, "example.com", &["ns1.example.com", "ns2.example.com"])
        } else {
            respond_signed_zone(q)
        }
    })
    .await?;

    let mut ns_map = BTreeMap::new();
    ns_map.insert("ns1.example.com".to_string(), ns1_addr);
    ns_map.insert("ns2.example.com".to_string(), ns2_addr);

    let res = check_dnssec_with_ns_resolver(
        "example.com",
        &[primary_addr],
        Duration::from_secs(2),
        Some(&MapNsResolver(ns_map)),
    )
    .await;

    joined(primary_srv).await??;
    joined(ns1_srv).await??;
    joined(ns2_srv).await??;

    assert_eq!(res.nameserver_checks.len(), 2);
    assert_eq!(
        res.nameserver_checks[0].soa_serial.as_deref(),
        Some("2026121501")
    );
    assert_eq!(
        res.nameserver_checks[1].soa_serial.as_deref(),
        Some("2026121502")
    );
    assert!(
        !res.is_nameserver_consistent,
        "differing SOA serials across nameservers must report inconsistent"
    );
    assert!(
        res.failure_cause
            .contains("DNSSEC nameserver consistency validation failed."),
        "failure_cause should note nameserver inconsistency: {}",
        res.failure_cause
    );

    // Overall 3x time budget caps total runtime even with many silent resolvers.
    let silent = UdpSocket::bind("127.0.0.1:0").await?;
    let silent_addr = silent.local_addr()?;
    let started = Instant::now();
    let timed_out = check_dnssec(
        "slow.example.com",
        &[
            silent_addr,
            silent_addr,
            silent_addr,
            silent_addr,
            silent_addr,
        ],
        Duration::from_millis(50),
    )
    .await;
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_millis(500),
        "DNSSEC sweep must honor 3x overall budget instead of per-leg sum; took {elapsed:?}"
    );
    assert_eq!(timed_out.is_timeout, Some(true));
    Ok(())
}

/// Answers every query with `respond`, `delay` after it came.
async fn start_slow_dns(
    delay: Duration,
    respond: fn(&[u8]) -> Vec<u8>,
) -> std::io::Result<SocketAddr> {
    let socket = UdpSocket::bind("127.0.0.1:0").await?;
    let address = socket.local_addr()?;
    tokio::spawn(async move {
        let mut query = [0u8; 4096];
        while let Ok((length, client)) = socket.recv_from(&mut query).await {
            tokio::time::sleep(delay).await;
            let answer = respond(&query[..length]);
            if socket.send_to(&answer, client).await.is_err() {
                break;
            }
        }
    });
    Ok(address)
}

/// The zone is sound. Who answers for it is slow.
#[tokio::test]
async fn an_attempt_that_runs_out_of_time_is_a_timeout_and_is_tried_again() -> TestResult {
    const NAMES: [&str; 4] = ["ns1.test", "ns2.test", "ns3.test", "ns4.test"];
    // An attempt takes three times this at most: three slow answers fit in, and no fourth.
    let timeout = Duration::from_millis(400);
    let slow = start_slow_dns(Duration::from_millis(320), respond_signed_zone).await?;
    let quick = start_slow_dns(Duration::ZERO, |query| {
        if query_type(query) == DnsRecordType::NS.wire_code() {
            let id = u16::from_be_bytes([query[0], query[1]]);
            build_ns_list_response(id, "example.com", &NAMES)
        } else {
            respond_signed_zone(query)
        }
    })
    .await?;
    let slow_nameservers = MapNsResolver(NAMES.map(|name| (name.to_string(), slow)).into());

    let enough = Duration::from_secs(10);
    let sound = query_dnssec("example.com", &[quick], enough, 0, None).await;
    assert!(sound.is_chain_valid && sound.is_online);

    // The first resolver takes the time of the second, and the nameservers that of the last.
    let first_is_slow = query_dnssec("example.com", &[slow, quick], timeout, 1, None).await;
    let nameservers = Some(&slow_nameservers as &dyn HostResolver);
    let nameservers_are_slow = query_dnssec("example.com", &[quick], timeout, 0, nameservers).await;
    for (checked, attempts) in [(first_is_slow, 2), (nameservers_are_slow, 1)] {
        let cause = "DNSSEC check did not finish within its overall budget of 1200ms.";
        assert_eq!(checked.failure_cause, cause);
        assert_eq!((checked.is_online, checked.is_timeout), (false, Some(true)));
        assert!(checked.dnskeys.is_empty() && checked.parent_ds_records.is_empty());
        assert_eq!(checked.total_attempts, Some(attempts));
        let mut attempts = checked.probe_attempts.unwrap_or_default().into_iter();
        assert!(attempts.all(|attempt| attempt.failure_cause.as_deref() == Some(cause)));
    }
    Ok(())
}

#[tokio::test]
async fn a_sweep_that_cannot_read_an_answer_is_tried_again_and_has_failed() -> TestResult {
    let (primary, server) = start_udp_dns(10, |q| {
        if query_type(q) == DnsRecordType::NS.wire_code() {
            let id = u16::from_be_bytes([q[0], q[1]]);
            build_ns_list_response(id, "example.com", &["panics.example.com"])
        } else {
            respond_signed_zone(q)
        }
    })
    .await?;
    let timeout = Duration::from_secs(5);
    let swept = query_dnssec(
        "example.com",
        &[primary],
        timeout,
        1,
        Some(&PanickingResolver),
    )
    .await;
    joined(server).await??;
    let cause = "A DNS server sent an answer that the probe could not read.";
    assert!(!swept.is_online);
    assert_eq!(swept.failure_cause, cause);
    assert_eq!(swept.is_timeout, Some(false));
    assert_eq!(swept.total_attempts, Some(2));
    let attempts = swept.probe_attempts.unwrap_or_default();
    let causes: Vec<_> = attempts
        .iter()
        .map(|attempt| attempt.failure_cause.as_deref())
        .collect();
    assert_eq!(causes, [Some(cause); 2]);
    Ok(())
}

/// Issue #16889: who owns a domain chooses the names, and the addresses, of its nameservers. A
/// probe that projects share neither asks one in its own network nor says whether it exists.
#[tokio::test]
async fn a_shared_probe_says_nothing_of_nameservers_in_its_own_network() -> TestResult {
    let private = UdpSocket::bind("127.0.0.1:0").await?;
    let private_addr = private.local_addr()?;
    let named = |ip: [u8; 4]| FakeResolver::answering(&[ip.into()]);
    let resolvers: [(&str, Arc<dyn HostResolver>); 5] = [
        (
            "a server of its own network",
            Arc::new(MapNsResolver(BTreeMap::from([(
                "ns1.example.com".to_string(),
                private_addr,
            )]))),
        ),
        (
            "the metadata service",
            Arc::new(named([169, 254, 169, 254])),
        ),
        (
            "no such name",
            Arc::new(FakeResolver::failing("no such host")),
        ),
        ("no addresses", Arc::new(FakeResolver::answering(&[]))),
        ("no answer in time", Arc::new(FakeResolver::hanging())),
    ];
    let timeout = Duration::from_secs(1);
    for (reason, resolver) in resolvers {
        let guarded = GuardedHostResolver {
            resolver,
            policy: SsrfPolicy {
                opaque_errors: true,
                ..SsrfPolicy::default()
            },
            private_network_hint: " A hint.".to_string(),
        };
        let (primary, server) = start_udp_dns(5, |q| {
            if query_type(q) == DnsRecordType::NS.wire_code() {
                let id = u16::from_be_bytes([q[0], q[1]]);
                build_ns_list_response(id, "example.com", &["ns1.example.com"])
            } else {
                respond_signed_zone(q)
            }
        })
        .await?;
        let checked =
            check_dnssec_with_ns_resolver("example.com", &[primary], timeout, Some(&guarded)).await;
        joined(server).await??;

        assert_eq!(
            checked.nameserver_checks,
            [DnssecNameserverCheck {
                name_server: "ns1.example.com".to_string(),
                soa_serial: None,
                rrsig_expiration: None,
                error: Some("Target could not be reached.".to_string()),
            }],
            "{reason}"
        );
        assert!(!checked.is_nameserver_consistent, "{reason}");
        assert_eq!(
            checked.failure_cause, DNSSEC_NAMESERVER_INCONSISTENT,
            "{reason}"
        );
        assert_eq!(checked.is_timeout, Some(false), "{reason}");
        // Nor does the time the check took.
        let took = checked.response_time_in_ms;
        assert!(took < 1000.0, "{reason}: {took} ms");
    }
    let mut query = [0u8; 512];
    let asked = private.try_recv(&mut query).map_err(|error| error.kind());
    assert_eq!(asked, Err(std::io::ErrorKind::WouldBlock));
    Ok(())
}

/// .ch and .li have an RDAP service that IANA's list leaves out, and a WHOIS server that turns
/// every question away.
#[test]
fn rdap_services_that_iana_does_not_list_are_known() {
    assert_eq!(unlisted_rdap_services("ch"), ["https://rdap.nic.ch/"]);
    assert_eq!(unlisted_rdap_services("li"), ["https://rdap.nic.li/"]);
    assert!(unlisted_rdap_services("io").is_empty());
}

#[tokio::test]
async fn rdap_bootstrap_routes_known_tlds_and_falls_back_to_whois_for_unsupported_tlds(
) -> TestResult {
    let rdap_app = Router::new().route(
        "/rdap/domain/example.com",
        get(|| async {
            Json(json!({
                "ldhName": "EXAMPLE.COM",
                "status": ["client transfer prohibited"],
                "events": [{"eventAction": "expiration", "eventDate": "2030-01-01T00:00:00Z"}]
            }))
        }),
    );
    let rdap_addr = start_http(rdap_app).await?;
    let rdap_base = format!("http://{rdap_addr}/rdap/");
    let bootstrap_app = Router::new().route(
        "/dns.json",
        get(move || {
            let rdap_base = rdap_base.clone();
            async move {
                Json(json!({
                    "services": [
                        [["com", "net"], [rdap_base]]
                    ]
                }))
            }
        }),
    );
    let bootstrap_addr = start_http(bootstrap_app).await?;
    let bootstrap_url = format!("http://{bootstrap_addr}/dns.json");

    // The .io registry (not in bootstrap), and the IANA that names it.
    let whois_body = b"Domain Name: example.io\r\nRegistrar: IO Registrar\r\nExpiry Date: 14-Feb-2029\r\nDomain Status: ok\r\n";
    let (registry_addr, registry_srv) = start_whois(whois_body, false).await?;
    let (whois_addr, whois_srv) = start_iana(registry_addr).await?;
    let whois_spec = whois_addr.to_string();

    let cas = TrustedCas::default();
    let proxy = ProbeProxy::default();
    let policy = loopback_ssrf_policy();
    let egress = RdapEgress {
        trusted_cas: &cas,
        proxy: &proxy,
        ssrf_policy: &policy,
        private_network_hint: None,
        whois_server: Some(&whois_spec),
        rdap_bootstrap_url: Some(&bootstrap_url),
        whois_port_policy: WhoisPortPolicy::AllowEphemeralAll,
    };

    // .com routes through IANA bootstrap to rdap_addr and folds status to camelCase.
    let com = lookup_domain(
        "example.com",
        None,
        Duration::from_secs(5),
        0,
        DomainLookupMethod::Auto,
        None,
        egress,
    )
    .await
    .ok_or("expected .com response")?;
    assert!(com.is_online, "{}", com.failure_cause);
    assert_eq!(com.lookup_method, Some(DomainLookupMethod::Rdap));
    assert_eq!(
        com.domain_status,
        Some(vec!["clientTransferProhibited".to_string()])
    );

    // .io is absent from IANA bootstrap: Auto falls back to WHOIS rather than returning 404.
    let io = lookup_domain(
        "example.io",
        None,
        Duration::from_secs(5),
        0,
        DomainLookupMethod::Auto,
        None,
        egress,
    )
    .await
    .ok_or("expected .io response")?;
    assert!(io.is_online, "{}", io.failure_cause);
    assert_eq!(io.lookup_method, Some(DomainLookupMethod::Whois));
    assert_eq!(io.registrar.as_deref(), Some("IO Registrar"));
    assert_eq!(io.expires_date.as_deref(), Some("2029-02-14T00:00:00Z"));
    joined(whois_srv).await??;
    joined(registry_srv).await??;

    // .io with explicit Rdap method fails permanently with clear guidance.
    let io_rdap = lookup_domain(
        "example.io",
        None,
        Duration::from_secs(5),
        0,
        DomainLookupMethod::Rdap,
        None,
        egress,
    )
    .await
    .ok_or("expected .io rdap-only response")?;
    assert!(!io_rdap.is_online);
    assert_eq!(
        io_rdap.failure_cause,
        "No RDAP service is published for .io in the IANA RDAP bootstrap registry. Use the WHOIS or Auto lookup method for this domain."
    );
    Ok(())
}

#[tokio::test]
async fn dnssec_validates_apex_without_a_record_and_gates_nameserver_consistency() -> TestResult {
    // Zone with DNSKEY, DS, signed SOA, and NO A record (answers empty NOERROR with AD=1 for A).
    fn respond_no_a_zone(query: &[u8]) -> Vec<u8> {
        let now = Utc::now().timestamp() as u32;
        let answers = match query_type(query) {
            RRTYPE_DNSKEY => vec![(RRTYPE_DNSKEY, test_dnskey_rdata())],
            RRTYPE_DS => vec![(RRTYPE_DS, test_ds_rdata())],
            6 => vec![
                (6, build_soa_rdata(2026121501)),
                (
                    RRTYPE_RRSIG,
                    test_rrsig_rdata(now - 3600, now + 10 * 86_400),
                ),
            ],
            _ => Vec::new(),
        };
        answer_query(query, RESPONSE_FLAGS | FLAG_AD, &answers)
    }
    // Only 4 queries when check_nameserver_consistency is false: DNSKEY, DS, SOA, A (no NS!).
    let (addr, server) = start_udp_dns(4, respond_no_a_zone).await?;
    let res =
        check_dnssec_with_ns_resolver("mailonly.example", &[addr], Duration::from_secs(5), None)
            .await;
    assert!(res.is_chain_valid, "{}", res.failure_cause);
    assert!(res.is_zone_signed);
    assert_eq!(res.rrsigs.len(), 1);
    assert!(res.nameserver_checks.is_empty());
    let queries = joined(server).await??;
    let qtypes: Vec<u16> = queries.iter().map(Vec::as_slice).map(query_type).collect();
    assert_eq!(
        qtypes,
        vec![RRTYPE_DNSKEY, RRTYPE_DS, DnsRecordType::SOA.wire_code(), 1]
    );

    // Resolver AD consensus requires EVERY resolver to succeed with AD=1 (a failed resolver breaks consensus).
    let partial_fail = evaluate_dnssec_with_options(
        DnssecEvaluationInput {
            domain_name: "example.com",
            dnskeys: vec![DnssecKeyRecord {
                flags: 257,
                algorithm: 13,
                key_tag: Some(1),
            }],
            parent_ds_records: vec![DnssecDsRecord {
                key_tag: 1,
                algorithm: 13,
                digest_type: 2,
                digest: "aa".to_string(),
            }],
            rrsigs: vec![rrsig_expiring(Some("2030-01-01T00:00:00Z"))],
            resolver_checks: vec![
                DnssecResolverCheck {
                    resolver: "1.1.1.1".to_string(),
                    ad_flag: true,
                    servfail_when_validating: false,
                    error: None,
                },
                DnssecResolverCheck {
                    resolver: "8.8.8.8".to_string(),
                    ad_flag: false,
                    servfail_when_validating: false,
                    error: Some("timed out".to_string()),
                },
            ],
            nameserver_checks: Vec::new(),
            response_time_in_ms: 5.0,
            now: Utc::now(),
        },
        false,
    );
    assert!(!partial_fail.resolver_consensus_ad);
    assert!(!partial_fail.is_chain_valid);
    Ok(())
}

#[tokio::test]
async fn rdap_enforces_ssrf_redirect_revalidation_and_body_cap() -> TestResult {
    let sentinel_hits = Arc::new(AtomicUsize::new(0));
    let sentinel_hits_bg = Arc::clone(&sentinel_hits);
    let sentinel_app = Router::new().route(
        "/secret",
        get(move || {
            let hits = Arc::clone(&sentinel_hits_bg);
            async move {
                hits.fetch_add(1, Ordering::SeqCst);
                Json(json!({"ldhName": "SECRET.LOCAL"}))
            }
        }),
    );
    let sentinel_addr = start_http(sentinel_app).await?;

    // 1. The default policy refuses loopback without connecting.
    let direct = query_rdap_url_with_policy(
        "example.com",
        &format!("http://{sentinel_addr}/secret"),
        Duration::from_secs(5),
        &TrustedCas::default(),
        &ProbeProxy::default(),
        &SsrfPolicy::default(),
        None,
    )
    .await;
    assert!(
        direct
            .as_ref()
            .is_err_and(|e| e.message.starts_with("RDAP request refused:") && !e.is_retryable),
        "expected strict SSRF refusal, got {direct:?}"
    );
    assert_eq!(sentinel_hits.load(Ordering::SeqCst), 0);

    // 2. Redirects to forbidden targets, disallowed schemes, excess hops, and oversized bodies.
    let redirect_app = Router::new()
        .route(
            "/to-imds",
            get(|| async {
                (
                    http::StatusCode::FOUND,
                    [(
                        http::header::LOCATION,
                        HeaderValue::from_static("http://169.254.169.254/latest/meta-data/"),
                    )],
                )
                    .into_response()
            }),
        )
        .route(
            "/to-private",
            get(|| async {
                (
                    http::StatusCode::FOUND,
                    [(
                        http::header::LOCATION,
                        HeaderValue::from_static("http://10.0.0.5/internal"),
                    )],
                )
                    .into_response()
            }),
        )
        .route(
            "/to-file",
            get(|| async {
                (
                    http::StatusCode::FOUND,
                    [(
                        http::header::LOCATION,
                        HeaderValue::from_static("file:///etc/passwd"),
                    )],
                )
                    .into_response()
            }),
        )
        .route(
            "/loop",
            get(|| async {
                (
                    http::StatusCode::FOUND,
                    [(http::header::LOCATION, HeaderValue::from_static("/loop"))],
                )
                    .into_response()
            }),
        )
        .route(
            "/huge",
            get(|| async { vec![b'a'; RDAP_MAX_RESPONSE_BYTES + 1024] }),
        );
    let redirect_addr = start_http(redirect_app).await?;

    // Policy allowing only the local mock on 127.0.0.1 while blocking private & metadata IPs.
    let strict_except_loopback = SsrfPolicy {
        allow_private_networks: false,
        allowlist: ou_http_kit::AllowlistEntry::parse("127.0.0.1/32")
            .into_iter()
            .collect(),
        ..SsrfPolicy::default()
    };

    for (path, expected_substr) in [
        ("/to-imds", "RDAP request refused:"),
        ("/to-private", "RDAP request refused:"),
        ("/to-file", "RDAP request refused:"),
        ("/loop", "RDAP exceeded maximum redirects"),
        ("/huge", "RDAP response exceeded"),
    ] {
        let res = query_rdap_url_with_policy(
            "example.com",
            &format!("http://{redirect_addr}{path}"),
            Duration::from_secs(5),
            &TrustedCas::default(),
            &ProbeProxy::default(),
            &strict_except_loopback,
            None,
        )
        .await;
        assert!(
            res.as_ref()
                .is_err_and(|e| e.message.contains(expected_substr) && !e.is_retryable),
            "path {path}: expected {expected_substr:?}, got {res:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn whois_referrals_enforce_port_43_and_ssrf_policy() -> TestResult {
    let sentinel_hits = Arc::new(AtomicUsize::new(0));
    let sentinel_listener = TcpListener::bind("127.0.0.1:0").await?;
    let sentinel_addr = sentinel_listener.local_addr()?;
    let sentinel_hits_bg = Arc::clone(&sentinel_hits);
    let sentinel_task = tokio::spawn(async move {
        while sentinel_listener.accept().await.is_ok() {
            sentinel_hits_bg.fetch_add(1, Ordering::SeqCst);
        }
    });

    // 1. The default policy refuses non-43 ports and private/loopback IPs.
    for (spec, expected_substr) in [
        (sentinel_addr.to_string(), "only port 43 is permitted"),
        (
            "whois.evil.example:8080".to_string(),
            "only port 43 is permitted",
        ),
        ("169.254.169.254".to_string(), "WHOIS request refused:"),
        ("10.0.0.5".to_string(), "WHOIS request refused:"),
        ("localhost".to_string(), "WHOIS request refused:"),
    ] {
        let res = query_whois_with_referrals_with_policy(
            "example.com",
            &spec,
            Duration::from_secs(2),
            &SsrfPolicy::default(),
            None,
            WhoisPortPolicy::OnlyPort43,
        )
        .await;
        assert!(
            res.as_ref()
                .is_err_and(|e| e.message.contains(expected_substr) && !e.is_retryable),
            "spec {spec}: expected {expected_substr:?}, got {res:?}"
        );
    }

    // 2. Hop-1 mock server returning malicious referrals: hop-2 port != 43 and metadata/private IPs refused.
    let strict_except_loopback = SsrfPolicy {
        allow_private_networks: false,
        allowlist: ou_http_kit::AllowlistEntry::parse("127.0.0.1/32")
            .into_iter()
            .collect(),
        ..SsrfPolicy::default()
    };

    for (referral_line, expected_substr) in [
        (
            format!("Registrar WHOIS Server: {sentinel_addr}\r\n"),
            "only port 43 is permitted",
        ),
        (
            "refer: whois.evil.example:6379\r\n".to_string(),
            "only port 43 is permitted",
        ),
        (
            "refer: 169.254.169.254\r\n".to_string(),
            "WHOIS request refused:",
        ),
        ("refer: 10.0.0.5\r\n".to_string(), "WHOIS request refused:"),
    ] {
        let (iana_addr, iana_server) = start_whois(referral_line.as_bytes(), false).await?;
        let res = query_whois_with_referrals_with_policy(
            "example.com",
            &iana_addr.to_string(),
            Duration::from_secs(2),
            &strict_except_loopback,
            None,
            WhoisPortPolicy::AllowEphemeralInitial,
        )
        .await;
        joined(iana_server).await??;
        assert!(
            res.as_ref()
                .is_err_and(|e| e.message.contains(expected_substr) && !e.is_retryable),
            "referral {referral_line:?}: expected {expected_substr:?}, got {res:?}"
        );
    }

    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(sentinel_hits.load(Ordering::SeqCst), 0);
    sentinel_task.abort();
    Ok(())
}

#[tokio::test]
async fn domain_lookup_retries_non_retryable_registry_errors_like_node_and_whois_falls_back_across_addresses(
) -> TestResult {
    // 1. First attempt returns RDAP 404 (is_retryable: false), second attempt returns 200 OK.
    // Matching Node `DomainMonitor.ts:158-173`, `lookup_domain` retries within `retries` budget.
    let attempts = Arc::new(AtomicUsize::new(0));
    let attempts_bg = Arc::clone(&attempts);
    let flaky_app = Router::new().route(
        "/domain/flaky.com",
        get(move || {
            let n = attempts_bg.fetch_add(1, Ordering::SeqCst);
            async move {
                if n == 0 {
                    http::StatusCode::NOT_FOUND.into_response()
                } else {
                    Json(json!({
                        "ldhName": "FLAKY.COM",
                        "events": [{"eventAction": "expiration", "eventDate": "2031-01-01T00:00:00Z"}]
                    }))
                    .into_response()
                }
            }
        }),
    );
    let flaky_addr = start_http(flaky_app).await?;
    let cas = TrustedCas::default();
    let proxy = ProbeProxy::default();
    let policy = loopback_ssrf_policy();
    let egress = RdapEgress::new(&cas, &proxy, &policy, None, None, None);

    let res = lookup_domain(
        "flaky.com",
        Some(&format!("http://{flaky_addr}/domain/flaky.com")),
        Duration::from_secs(5),
        1,
        DomainLookupMethod::Rdap,
        None,
        egress,
    )
    .await
    .ok_or("expected domain response")?;
    assert!(res.is_online, "{}", res.failure_cause);
    assert_eq!(res.total_attempts, Some(2));
    assert_eq!(attempts.load(Ordering::SeqCst), 2);

    // 2. Multi-address WHOIS fallback: first resolved address refuses (::1), second (127.0.0.1)
    // answers on the live mock WHOIS TCP listener.
    let whois_body = b"Domain Name: FALLBACK.COM\r\nRegistrar: Multi-Addr Registrar\r\nRegistry Expiry Date: 2032-03-01T00:00:00Z\r\n";
    let (registry_addr, registry_srv) = start_whois(whois_body, false).await?;
    let (live_addr, whois_srv) = start_iana(registry_addr).await?;
    let resolver = crate::test_support::FakeResolver::answering(&[
        IpAddr::V6(Ipv6Addr::LOCALHOST),
        IpAddr::V4(Ipv4Addr::LOCALHOST),
    ]);
    let spec = format!("whois.multi.example:{}", live_addr.port());
    let whois_res = query_whois_with_referrals_with_resolver(
        "fallback.com",
        &spec,
        Duration::from_secs(5),
        &policy,
        None,
        WhoisPortPolicy::AllowEphemeralAll,
        &resolver,
    )
    .await?;
    joined(whois_srv).await??;
    joined(registry_srv).await??;
    assert!(whois_res.is_online);
    assert_eq!(whois_res.registrar.as_deref(), Some("Multi-Addr Registrar"));
    Ok(())
}

#[tokio::test]
async fn rdap_bootstrap_failure_cache_expiry_stale_fallback_and_redirect_limits() -> TestResult {
    let cas = TrustedCas::default();
    let proxy = ProbeProxy::default();
    let policy = loopback_ssrf_policy();

    // 1. Fresh failure cache entry short-circuits without hitting the bootstrap server;
    //    once last_failed_at expires past RDAP_BOOTSTRAP_FAILURE_TTL, the next call hits
    //    the bootstrap server and populates the cache!
    let bootstrap_hits = Arc::new(AtomicUsize::new(0));
    let bh = Arc::clone(&bootstrap_hits);
    let bs_app = Router::new().route(
        "/dns.json",
        get(move || {
            let bh = Arc::clone(&bh);
            async move {
                bh.fetch_add(1, Ordering::SeqCst);
                Json(json!({
                    "services": [
                        [["exampletest"], ["https://rdap.exampletest.invalid/"]]
                    ]
                }))
            }
        }),
    );
    let bs_addr = start_http(bs_app).await?;
    let bs_url = format!("http://{bs_addr}/dns.json");

    // Seed an active failure (within RDAP_BOOTSTRAP_FAILURE_TTL): must short-circuit with 0 HTTP hits.
    seed_rdap_bootstrap_cache_entry(&bs_url, None, None, Some(Instant::now()));
    let cached_fail = resolve_rdap_service_urls(
        "demo.exampletest",
        &bs_url,
        Duration::from_secs(2),
        &cas,
        &proxy,
        &policy,
        None,
    )
    .await;
    assert!(!cached_fail.is_registry_available);
    assert_eq!(bootstrap_hits.load(Ordering::SeqCst), 0);

    // Backdate last_failed_at past RDAP_BOOTSTRAP_FAILURE_TTL (if monotonic clock allows) or
    // clear last_failed_at to exercise the expired-failure refresh path against the live mock.
    let expired_fail = Instant::now()
        .checked_sub(RDAP_BOOTSTRAP_FAILURE_TTL + Duration::from_secs(5))
        .unwrap_or_else(Instant::now);
    if Instant::now().saturating_duration_since(expired_fail) >= RDAP_BOOTSTRAP_FAILURE_TTL {
        seed_rdap_bootstrap_cache_entry(&bs_url, None, None, Some(expired_fail));
    } else {
        seed_rdap_bootstrap_cache_entry(&bs_url, None, None, None);
    }
    let refreshed = resolve_rdap_service_urls(
        "demo.exampletest",
        &bs_url,
        Duration::from_secs(2),
        &cas,
        &proxy,
        &policy,
        None,
    )
    .await;
    assert!(refreshed.is_registry_available);
    assert_eq!(
        refreshed.service_urls,
        vec!["https://rdap.exampletest.invalid/".to_string()]
    );
    assert_eq!(bootstrap_hits.load(Ordering::SeqCst), 1);

    // 2. Stale bootstrap registry fallback: when bootstrap server returns 500 and a stale
    //    registry exists in cache, resolve_rdap_service_urls serves the stale entry.
    let fail_bs_app = Router::new().route(
        "/dns.json",
        get(|| async { http::StatusCode::INTERNAL_SERVER_ERROR }),
    );
    let fail_bs_addr = start_http(fail_bs_app).await?;
    let stale_url = format!("http://{fail_bs_addr}/dns.json");
    let mut stale_reg = BTreeMap::new();
    stale_reg.insert(
        "stale".to_string(),
        vec!["https://rdap.stale.invalid/".to_string()],
    );
    seed_rdap_bootstrap_cache_entry(&stale_url, Some(stale_reg), None, None);
    let stale_res = resolve_rdap_service_urls(
        "site.stale",
        &stale_url,
        Duration::from_secs(2),
        &cas,
        &proxy,
        &policy,
        None,
    )
    .await;
    assert!(stale_res.is_registry_available);
    assert_eq!(
        stale_res.service_urls,
        vec!["https://rdap.stale.invalid/".to_string()]
    );

    // 3. RDAP redirect loop (> RDAP_MAX_REDIRECTS), 302 without Location, and invalid JSON.
    let edge_app = Router::new()
        .route(
            "/loop",
            get(|| async {
                (
                    http::StatusCode::FOUND,
                    [(http::header::LOCATION, HeaderValue::from_static("/loop"))],
                )
            }),
        )
        .route("/no-loc", get(|| async { http::StatusCode::FOUND }))
        .route(
            "/bad-json",
            get(|| async { (http::StatusCode::OK, "not{json") }),
        )
        .route(
            "/err-500",
            get(|| async { http::StatusCode::INTERNAL_SERVER_ERROR }),
        )
        .route("/not-found", get(|| async { http::StatusCode::NOT_FOUND }));
    let edge_addr = start_http(edge_app).await?;

    let loop_err = query_rdap_url_with_policy(
        "loop.com",
        &format!("http://{edge_addr}/loop"),
        Duration::from_secs(2),
        &cas,
        &proxy,
        &policy,
        None,
    )
    .await
    .err()
    .ok_or("expected redirect loop error")?;
    assert!(
        loop_err.message.contains("exceeded maximum redirects"),
        "{loop_err:?}"
    );
    assert!(!loop_err.is_retryable);

    let noloc_err = query_rdap_url_with_policy(
        "noloc.com",
        &format!("http://{edge_addr}/no-loc"),
        Duration::from_secs(2),
        &cas,
        &proxy,
        &policy,
        None,
    )
    .await
    .err()
    .ok_or("expected missing Location error")?;
    assert!(
        noloc_err.message.contains("without Location header"),
        "{noloc_err:?}"
    );
    assert!(!noloc_err.is_retryable);

    let bad_json_err = query_rdap_url_with_policy(
        "badjson.com",
        &format!("http://{edge_addr}/bad-json"),
        Duration::from_secs(2),
        &cas,
        &proxy,
        &policy,
        None,
    )
    .await
    .err()
    .ok_or("expected invalid JSON error")?;
    assert!(
        bad_json_err.message.contains("RDAP invalid JSON"),
        "{bad_json_err:?}"
    );
    assert!(bad_json_err.is_retryable);

    // 4. Auto mode: authoritative 404 does NOT fall back to WHOIS; transient 500 DOES fall back.
    let whois_hits = Arc::new(AtomicUsize::new(0));
    let whois_listener = TcpListener::bind("127.0.0.1:0").await?;
    let whois_addr = whois_listener.local_addr()?;
    let wh = Arc::clone(&whois_hits);
    let whois_task = tokio::spawn(async move {
        if let Ok((mut s, _)) = whois_listener.accept().await {
            wh.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 256];
            let _ = s.read(&mut buf).await;
            let _ = s
                .write_all(
                    b"Domain Name: FALLBACK500.COM\r\nRegistrar: Whois Fallback Co\r\nRegistry Expiry Date: 2033-05-01T00:00:00Z\r\n",
                )
                .await;
            let _ = s.shutdown().await;
        }
    });

    let (iana_addr, iana_task) = start_iana(whois_addr).await?;
    let whois_spec = iana_addr.to_string();
    let mut egress = RdapEgress::new(&cas, &proxy, &policy, None, Some(&whois_spec), None);
    egress.whois_port_policy = WhoisPortPolicy::AllowEphemeralAll;

    let nf_err = lookup_domain_once(
        "missing.com",
        Some(&format!("http://{edge_addr}/not-found")),
        Duration::from_secs(2),
        DomainLookupMethod::Auto,
        egress,
    )
    .await
    .err()
    .ok_or("expected authoritative 404 error")?;
    assert!(nf_err.message.contains("404"), "{nf_err:?}");
    assert_eq!(
        whois_hits.load(Ordering::SeqCst),
        0,
        "authoritative RDAP 404 must NOT fall back to WHOIS"
    );

    let fallback_ok = lookup_domain_once(
        "fallback500.com",
        Some(&format!("http://{edge_addr}/err-500")),
        Duration::from_secs(2),
        DomainLookupMethod::Auto,
        egress,
    )
    .await?;
    assert_eq!(fallback_ok.registrar.as_deref(), Some("Whois Fallback Co"));
    assert_eq!(fallback_ok.lookup_method, Some(DomainLookupMethod::Whois));
    assert_eq!(whois_hits.load(Ordering::SeqCst), 1);
    joined(iana_task).await??;
    whois_task.abort();
    Ok(())
}

#[tokio::test]
async fn whois_referral_cycle_max_hops_timeout_unregistered_and_bad_specs() -> TestResult {
    let policy = loopback_ssrf_policy();

    // 1. Two-node cyclic WHOIS referral (A -> B -> A): no server is asked twice, and what the
    //    first one says beside the referral is not taken for the domain's.
    let l_a = TcpListener::bind("127.0.0.1:0").await?;
    let l_b = TcpListener::bind("127.0.0.1:0").await?;
    let addr_a = l_a.local_addr()?;
    let addr_b = l_b.local_addr()?;
    let hits_a = Arc::new(AtomicUsize::new(0));
    let hits_b = Arc::new(AtomicUsize::new(0));
    let ha = Arc::clone(&hits_a);
    let hb = Arc::clone(&hits_b);

    let task_a = tokio::spawn(async move {
        while let Ok((mut s, _)) = l_a.accept().await {
            ha.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 256];
            let _ = s.read(&mut buf).await;
            let body = format!("refer: {addr_b}\r\nRegistrar: HopA Registrar\r\n");
            let _ = s.write_all(body.as_bytes()).await;
            let _ = s.shutdown().await;
        }
    });
    let task_b = tokio::spawn(async move {
        while let Ok((mut s, _)) = l_b.accept().await {
            hb.fetch_add(1, Ordering::SeqCst);
            let mut buf = [0u8; 256];
            let _ = s.read(&mut buf).await;
            let body = format!("refer: {addr_a}\r\nRegistry Expiry Date: 2034-01-01T00:00:00Z\r\n");
            let _ = s.write_all(body.as_bytes()).await;
            let _ = s.shutdown().await;
        }
    });

    let cycle_res = query_whois_with_referrals_with_policy(
        "cycle.example",
        &addr_a.to_string(),
        Duration::from_secs(3),
        &policy,
        None,
        WhoisPortPolicy::AllowEphemeralAll,
    )
    .await?;
    assert_eq!(cycle_res.registrar, None);
    assert!(cycle_res.expires_date.is_some());
    assert_eq!(hits_a.load(Ordering::SeqCst), 1, "must not re-visit A");
    assert_eq!(hits_b.load(Ordering::SeqCst), 1, "must visit B once");
    task_a.abort();
    task_b.abort();

    // 2. WHOIS read timeout on a silent TCP server.
    let slow_l = TcpListener::bind("127.0.0.1:0").await?;
    let slow_addr = slow_l.local_addr()?;
    let slow_task = tokio::spawn(async move {
        if let Ok((_s, _)) = slow_l.accept().await {
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });
    let timeout_err = query_whois_with_referrals_with_policy(
        "slow.example",
        &slow_addr.to_string(),
        Duration::from_millis(120),
        &policy,
        None,
        WhoisPortPolicy::AllowEphemeralInitial,
    )
    .await
    .err()
    .ok_or("expected WHOIS read timeout")?;
    assert!(timeout_err.is_timeout, "{timeout_err:?}");
    assert!(timeout_err.message.contains("timed out"), "{timeout_err:?}");
    slow_task.abort();

    // 3. Unregistered domain status (`available`) returns non-retryable error; empty response
    //    returns retryable error.
    let (avail_addr, avail_srv) = start_whois(b"Status: available\r\n", false).await?;
    let (iana_addr, iana_srv) = start_iana(avail_addr).await?;
    let avail_err = query_whois_with_referrals_with_policy(
        "free.example",
        &iana_addr.to_string(),
        Duration::from_secs(2),
        &policy,
        None,
        WhoisPortPolicy::AllowEphemeralAll,
    )
    .await
    .err()
    .ok_or("expected unregistered error")?;
    joined(iana_srv).await??;
    joined(avail_srv).await??;
    assert!(
        avail_err.message.contains("not registered") && !avail_err.is_retryable,
        "{avail_err:?}"
    );

    let (empty_addr, empty_srv) = start_whois(b"% comment only\r\n", false).await?;
    let empty_err = query_whois_with_referrals_with_policy(
        "nodata.example",
        &empty_addr.to_string(),
        Duration::from_secs(2),
        &policy,
        None,
        WhoisPortPolicy::AllowEphemeralInitial,
    )
    .await
    .err()
    .ok_or("expected empty WHOIS error")?;
    joined(empty_srv).await??;
    assert!(
        empty_err.message.contains("without any registration data") && empty_err.is_retryable,
        "{empty_err:?}"
    );

    // 4. Malformed WHOIS server specifiers fail deterministically before any DNS/socket work.
    for (spec, expected) in [
        ("", "empty"),
        (":43", "missing a hostname"),
        ("whois.example:notaport", "invalid port"),
        ("whois.example/path", "invalid"),
    ] {
        let err = query_whois_with_referrals_with_policy(
            "bad.example",
            spec,
            Duration::from_secs(1),
            &policy,
            None,
            WhoisPortPolicy::OnlyPort43,
        )
        .await
        .err()
        .ok_or_else(|| format!("expected spec error for {spec:?}"))?;
        assert!(
            err.message.contains(expected) && !err.is_retryable,
            "spec={spec:?}: {err:?}"
        );
    }
    Ok(())
}
