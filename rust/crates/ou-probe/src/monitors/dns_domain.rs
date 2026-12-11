//! DNS, DNSSEC, and Domain (RDAP + WHOIS) monitor engines:
//! - `DnsMonitor`: pure-Rust RFC 1035 DNS wire packet codec over UDP (with TCP fallback)
//!   supporting A/AAAA/CNAME/MX/NS/TXT/SOA/PTR/SRV/CAA + EDNS0 DO & AD bit (`isDnssecValid`)
//! - `DnssecMonitor`: DNSKEY/DS/RRSIG wire parsing, RFC 4034 key tag calculation,
//!   chain validity, signature expiry, resolver AD/CD-SERVFAIL consensus, and NS consistency
//! - `DomainMonitor`: domain normalization, RDAP JSON parser (RFC 9083), WHOIS text parser
//!   + live TCP WHOIS / HTTP RDAP client.

use crate::wire::{
    DnsMonitorResponse, DnsRecordResponse, DnsRecordType, DnssecDsRecord, DnssecKeyRecord,
    DnssecMonitorResponse, DnssecNameserverCheck, DnssecResolverCheck, DnssecRrsigRecord,
    DomainLookupMethod, DomainMonitorResponse,
};
use chrono::{DateTime, SecondsFormat, Utc};
use rand::Rng;
use reqwest::Client;
use serde_json::Value;
use std::collections::BTreeSet;
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

/// DNS wire RRTYPE for DS (RFC 4034).
pub const RRTYPE_DS: u16 = 43;
/// DNS wire RRTYPE for RRSIG (RFC 4034).
pub const RRTYPE_RRSIG: u16 = 46;
/// DNS wire RRTYPE for DNSKEY (RFC 4034).
pub const RRTYPE_DNSKEY: u16 = 48;
/// DNS wire RRTYPE for EDNS0 OPT pseudo-RR (RFC 6891).
pub const RRTYPE_OPT: u16 = 41;

/// Errors decoding or encoding DNS wire packets.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum DnsWireError {
    /// Invalid domain name label.
    #[error("invalid DNS domain name: {0}")]
    InvalidName(String),
    /// Truncated or corrupted wire packet.
    #[error("malformed DNS packet: {0}")]
    MalformedPacket(String),
    /// Compression pointer loop detected.
    #[error("DNS name compression pointer loop detected")]
    PointerLoop,
    /// Transport/socket error.
    #[error("DNS transport error: {0}")]
    Transport(String),
}

/// Decoded DNS wire resource record (supports standard & DNSSEC types).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedDnsRr {
    /// Owner domain name.
    pub name: String,
    /// Numeric IANA RRTYPE.
    pub rtype: u16,
    /// Record TTL in seconds.
    pub ttl: u32,
    /// Formatted string value (for standard `DnsRecordType`s).
    pub display_value: String,
    /// Raw RDATA bytes.
    pub rdata: Vec<u8>,
}

/// Decoded DNS wire response header & answer records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DecodedDnsMessage {
    /// Transaction ID.
    pub id: u16,
    /// Response code (`0` = NOERROR, `2` = SERVFAIL, `3` = NXDOMAIN).
    pub rcode: u8,
    /// Truncation flag (`TC`).
    pub truncated: bool,
    /// Authenticated Data flag (`AD` — DNSSEC validated by resolver).
    pub ad_flag: bool,
    /// Answer section records.
    pub answers: Vec<DecodedDnsRr>,
}

/// Encodes a DNS query packet (RFC 1035 + EDNS0 OPT with optional DO bit and CD bit).
pub fn encode_dns_query(
    id: u16,
    domain: &str,
    qtype: u16,
    dnssec_ok: bool,
    checking_disabled: bool,
) -> Result<Vec<u8>, DnsWireError> {
    let mut buf = Vec::with_capacity(64);
    buf.extend_from_slice(&id.to_be_bytes());
    let mut flags: u16 = 0x0100; // RD = 1
    if dnssec_ok {
        flags |= 0x0020; // AD = 1 in query asks validating resolver to set AD in reply
    }
    if checking_disabled {
        flags |= 0x0010; // CD = 1
    }
    buf.extend_from_slice(&flags.to_be_bytes());
    buf.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT = 1
    buf.extend_from_slice(&0u16.to_be_bytes()); // ANCOUNT = 0
    buf.extend_from_slice(&0u16.to_be_bytes()); // NSCOUNT = 0
    let arcount: u16 = u16::from(dnssec_ok);
    buf.extend_from_slice(&arcount.to_be_bytes());

    encode_dns_name(domain, &mut buf)?;
    buf.extend_from_slice(&qtype.to_be_bytes());
    buf.extend_from_slice(&1u16.to_be_bytes()); // QCLASS = IN

    if dnssec_ok {
        // EDNS0 OPT pseudo-RR: root name (0), TYPE=41, payload=4096, extRcode=0, ver=0, flags=0x8000 (DO), RDLEN=0
        buf.push(0);
        buf.extend_from_slice(&RRTYPE_OPT.to_be_bytes());
        buf.extend_from_slice(&4096u16.to_be_bytes());
        buf.extend_from_slice(&0x0000_8000u32.to_be_bytes());
        buf.extend_from_slice(&0u16.to_be_bytes());
    }
    Ok(buf)
}

fn encode_dns_name(domain: &str, out: &mut Vec<u8>) -> Result<(), DnsWireError> {
    let trimmed = domain.trim().trim_end_matches('.');
    if trimmed.is_empty() {
        out.push(0);
        return Ok(());
    }
    for label in trimmed.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(DnsWireError::InvalidName(domain.to_string()));
        }
        out.push(label.len() as u8);
        out.extend_from_slice(label.as_bytes());
    }
    out.push(0);
    Ok(())
}

/// Decodes a DNS wire response packet, safely resolving RFC 1035 compression pointers.
pub fn decode_dns_response(packet: &[u8]) -> Result<DecodedDnsMessage, DnsWireError> {
    if packet.len() < 12 {
        return Err(DnsWireError::MalformedPacket(
            "DNS header shorter than 12 bytes".to_string(),
        ));
    }
    let id = u16::from_be_bytes([packet[0], packet[1]]);
    let flags = u16::from_be_bytes([packet[2], packet[3]]);
    let truncated = (flags & 0x0200) != 0;
    let ad_flag = (flags & 0x0020) != 0;
    let rcode = (flags & 0x000f) as u8;
    let qdcount = u16::from_be_bytes([packet[4], packet[5]]);
    let ancount = u16::from_be_bytes([packet[6], packet[7]]);

    let mut offset = 12usize;
    for _ in 0..qdcount {
        let (_, next) = read_dns_name(packet, offset)?;
        offset = next
            .checked_add(4)
            .ok_or_else(|| DnsWireError::MalformedPacket("question overflow".to_string()))?;
        if offset > packet.len() {
            return Err(DnsWireError::MalformedPacket(
                "truncated question".to_string(),
            ));
        }
    }

    let mut answers = Vec::with_capacity(usize::from(ancount));
    for _ in 0..ancount {
        let (name, next) = read_dns_name(packet, offset)?;
        if next + 10 > packet.len() {
            return Err(DnsWireError::MalformedPacket(
                "truncated answer header".to_string(),
            ));
        }
        let rtype = u16::from_be_bytes([packet[next], packet[next + 1]]);
        let ttl = u32::from_be_bytes([
            packet[next + 4],
            packet[next + 5],
            packet[next + 6],
            packet[next + 7],
        ]);
        let rdlen = usize::from(u16::from_be_bytes([packet[next + 8], packet[next + 9]]));
        let rdata_start = next + 10;
        let rdata_end = rdata_start + rdlen;
        if rdata_end > packet.len() {
            return Err(DnsWireError::MalformedPacket(
                "truncated answer RDATA".to_string(),
            ));
        }
        let rdata = packet[rdata_start..rdata_end].to_vec();
        let display_value = format_rdata(packet, rtype, rdata_start, rdlen)?;
        answers.push(DecodedDnsRr {
            name,
            rtype,
            ttl,
            display_value,
            rdata,
        });
        offset = rdata_end;
    }

    Ok(DecodedDnsMessage {
        id,
        rcode,
        truncated,
        ad_flag,
        answers,
    })
}

fn read_dns_name(packet: &[u8], start: usize) -> Result<(String, usize), DnsWireError> {
    let mut labels = Vec::new();
    let mut pos = start;
    let mut end_pos = None;
    let mut jumps = 0usize;

    loop {
        if pos >= packet.len() {
            return Err(DnsWireError::MalformedPacket(
                "name extends past packet".to_string(),
            ));
        }
        let len = packet[pos];
        if len == 0 {
            if end_pos.is_none() {
                end_pos = Some(pos + 1);
            }
            break;
        }
        if (len & 0xc0) == 0xc0 {
            if pos + 1 >= packet.len() {
                return Err(DnsWireError::MalformedPacket(
                    "truncated compression pointer".to_string(),
                ));
            }
            jumps += 1;
            if jumps > 32 {
                return Err(DnsWireError::PointerLoop);
            }
            let ptr = usize::from(((u16::from(len & 0x3f)) << 8) | u16::from(packet[pos + 1]));
            if end_pos.is_none() {
                end_pos = Some(pos + 2);
            }
            pos = ptr;
        } else {
            let label_len = usize::from(len);
            let label_end = pos + 1 + label_len;
            if label_end > packet.len() {
                return Err(DnsWireError::MalformedPacket(
                    "label extends past packet".to_string(),
                ));
            }
            labels.push(String::from_utf8_lossy(&packet[pos + 1..label_end]).into_owned());
            pos = label_end;
        }
    }

    Ok((labels.join("."), end_pos.unwrap_or(pos)))
}

fn format_rdata(
    packet: &[u8],
    rtype: u16,
    start: usize,
    len: usize,
) -> Result<String, DnsWireError> {
    let slice = &packet[start..start + len];
    match rtype {
        1 => {
            // A
            if len != 4 {
                return Err(DnsWireError::MalformedPacket("A record != 4 bytes".into()));
            }
            Ok(Ipv4Addr::new(slice[0], slice[1], slice[2], slice[3]).to_string())
        }
        28 => {
            // AAAA
            if len != 16 {
                return Err(DnsWireError::MalformedPacket("AAAA != 16 bytes".into()));
            }
            let mut octs = [0u8; 16];
            octs.copy_from_slice(slice);
            Ok(Ipv6Addr::from(octs).to_string())
        }
        2 | 5 | 12 => {
            // NS, CNAME, PTR
            let (name, _) = read_dns_name(packet, start)?;
            Ok(name)
        }
        15 => {
            // MX
            if len < 3 {
                return Err(DnsWireError::MalformedPacket("short MX".into()));
            }
            let pref = u16::from_be_bytes([slice[0], slice[1]]);
            let (exch, _) = read_dns_name(packet, start + 2)?;
            Ok(format!("{pref} {exch}"))
        }
        16 => {
            // TXT (one or more length-prefixed character-strings)
            let mut cur = 0usize;
            let mut parts = Vec::new();
            while cur < len {
                let seg_len = usize::from(slice[cur]);
                cur += 1;
                if cur + seg_len > len {
                    return Err(DnsWireError::MalformedPacket("truncated TXT".into()));
                }
                parts.push(String::from_utf8_lossy(&slice[cur..cur + seg_len]).into_owned());
                cur += seg_len;
            }
            Ok(parts.join(""))
        }
        6 => {
            // SOA
            let (mname, p1) = read_dns_name(packet, start)?;
            let (rname, p2) = read_dns_name(packet, p1)?;
            if p2 + 20 > start + len {
                return Err(DnsWireError::MalformedPacket("short SOA".into()));
            }
            let serial =
                u32::from_be_bytes([packet[p2], packet[p2 + 1], packet[p2 + 2], packet[p2 + 3]]);
            let refresh = u32::from_be_bytes([
                packet[p2 + 4],
                packet[p2 + 5],
                packet[p2 + 6],
                packet[p2 + 7],
            ]);
            let retry = u32::from_be_bytes([
                packet[p2 + 8],
                packet[p2 + 9],
                packet[p2 + 10],
                packet[p2 + 11],
            ]);
            let expire = u32::from_be_bytes([
                packet[p2 + 12],
                packet[p2 + 13],
                packet[p2 + 14],
                packet[p2 + 15],
            ]);
            let minimum = u32::from_be_bytes([
                packet[p2 + 16],
                packet[p2 + 17],
                packet[p2 + 18],
                packet[p2 + 19],
            ]);
            Ok(format!(
                "{mname} {rname} {serial} {refresh} {retry} {expire} {minimum}"
            ))
        }
        33 => {
            // SRV
            if len < 7 {
                return Err(DnsWireError::MalformedPacket("short SRV".into()));
            }
            let prio = u16::from_be_bytes([slice[0], slice[1]]);
            let weight = u16::from_be_bytes([slice[2], slice[3]]);
            let port = u16::from_be_bytes([slice[4], slice[5]]);
            let (target, _) = read_dns_name(packet, start + 6)?;
            Ok(format!("{prio} {weight} {port} {target}"))
        }
        257 => {
            // CAA: flags (1), tag_len (1), tag, value
            if len < 2 {
                return Err(DnsWireError::MalformedPacket("short CAA".into()));
            }
            let flags = slice[0];
            let tag_len = usize::from(slice[1]);
            if 2 + tag_len > len {
                return Err(DnsWireError::MalformedPacket("truncated CAA tag".into()));
            }
            let tag = String::from_utf8_lossy(&slice[2..2 + tag_len]);
            let val = String::from_utf8_lossy(&slice[2 + tag_len..]);
            Ok(format!("{flags} {tag} \"{val}\""))
        }
        _ => Ok(hex::encode_upper(slice)),
    }
}

/// Computes RFC 4034 Appendix B key tag over DNSKEY RDATA.
pub fn compute_dnskey_key_tag(rdata: &[u8]) -> u16 {
    let mut ac: u32 = 0;
    for (i, &b) in rdata.iter().enumerate() {
        if i % 2 == 0 {
            ac = ac.wrapping_add(u32::from(b) << 8);
        } else {
            ac = ac.wrapping_add(u32::from(b));
        }
    }
    ac = ac.wrapping_add((ac >> 16) & 0xffff);
    (ac & 0xffff) as u16
}

/// Parses a DNSKEY RR's raw RDATA into `DnssecKeyRecord`.
pub fn parse_dnskey_rdata(rdata: &[u8]) -> Option<DnssecKeyRecord> {
    if rdata.len() < 4 {
        return None;
    }
    let flags = u16::from_be_bytes([rdata[0], rdata[1]]);
    let algorithm = rdata[3];
    Some(DnssecKeyRecord {
        flags,
        algorithm,
        key_tag: Some(compute_dnskey_key_tag(rdata)),
    })
}

/// Parses a DS RR's raw RDATA into `DnssecDsRecord`.
pub fn parse_ds_rdata(rdata: &[u8]) -> Option<DnssecDsRecord> {
    if rdata.len() < 5 {
        return None;
    }
    Some(DnssecDsRecord {
        key_tag: u16::from_be_bytes([rdata[0], rdata[1]]),
        algorithm: rdata[2],
        digest_type: rdata[3],
        digest: hex::encode_upper(&rdata[4..]),
    })
}

/// Parses an RRSIG RR's raw RDATA into `DnssecRrsigRecord`.
pub fn parse_rrsig_rdata(rdata: &[u8]) -> Option<DnssecRrsigRecord> {
    if rdata.len() < 19 {
        return None;
    }
    let covered_code = u16::from_be_bytes([rdata[0], rdata[1]]);
    let type_covered = match covered_code {
        1 => "A".to_string(),
        2 => "NS".to_string(),
        5 => "CNAME".to_string(),
        6 => "SOA".to_string(),
        15 => "MX".to_string(),
        16 => "TXT".to_string(),
        28 => "AAAA".to_string(),
        43 => "DS".to_string(),
        48 => "DNSKEY".to_string(),
        other => format!("TYPE{other}"),
    };
    let algorithm = rdata[2];
    let expiration_u32 = u32::from_be_bytes([rdata[8], rdata[9], rdata[10], rdata[11]]);
    let inception_u32 = u32::from_be_bytes([rdata[12], rdata[13], rdata[14], rdata[15]]);
    let key_tag = u16::from_be_bytes([rdata[16], rdata[17]]);
    let (signer_name, _) = read_dns_name(rdata, 18).ok()?;

    let expiration = DateTime::<Utc>::from_timestamp(i64::from(expiration_u32), 0)
        .map(|d| d.to_rfc3339_opts(SecondsFormat::Secs, true));
    let inception = DateTime::<Utc>::from_timestamp(i64::from(inception_u32), 0)
        .map(|d| d.to_rfc3339_opts(SecondsFormat::Secs, true));

    Some(DnssecRrsigRecord {
        type_covered,
        algorithm,
        signer_name,
        key_tag,
        inception,
        expiration,
    })
}

/// Sends a DNS wire query over UDP, falling back to TCP if the `TC` (truncated) bit is set.
pub async fn query_dns_wire(
    server: SocketAddr,
    domain: &str,
    qtype: u16,
    dnssec_ok: bool,
    checking_disabled: bool,
    timeout: Duration,
) -> Result<DecodedDnsMessage, DnsWireError> {
    let id: u16 = rand::thread_rng().gen();
    let query = encode_dns_query(id, domain, qtype, dnssec_ok, checking_disabled)?;

    let bind = if server.is_ipv6() {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    };
    let sock = UdpSocket::bind(bind)
        .await
        .map_err(|e| DnsWireError::Transport(e.to_string()))?;
    sock.send_to(&query, server)
        .await
        .map_err(|e| DnsWireError::Transport(e.to_string()))?;

    let mut buf = [0u8; 4096];
    let (n, _) = tokio::time::timeout(timeout, sock.recv_from(&mut buf))
        .await
        .map_err(|_| DnsWireError::Transport("DNS UDP query timed out".to_string()))?
        .map_err(|e| DnsWireError::Transport(e.to_string()))?;

    let decoded = decode_dns_response(&buf[..n])?;
    if decoded.truncated {
        return query_dns_tcp(server, &query, timeout).await;
    }
    Ok(decoded)
}

/// Sends a DNS wire query over TCP (RFC 1035 2-byte length-prefixed framing).
pub async fn query_dns_tcp(
    server: SocketAddr,
    query: &[u8],
    timeout: Duration,
) -> Result<DecodedDnsMessage, DnsWireError> {
    let mut stream = tokio::time::timeout(timeout, TcpStream::connect(server))
        .await
        .map_err(|_| DnsWireError::Transport("DNS TCP connect timed out".to_string()))?
        .map_err(|e| DnsWireError::Transport(e.to_string()))?;

    let len_prefix = u16::try_from(query.len())
        .map_err(|_| DnsWireError::MalformedPacket("DNS query too large".to_string()))?
        .to_be_bytes();
    stream
        .write_all(&len_prefix)
        .await
        .map_err(|e| DnsWireError::Transport(e.to_string()))?;
    stream
        .write_all(query)
        .await
        .map_err(|e| DnsWireError::Transport(e.to_string()))?;

    let mut resp_len_buf = [0u8; 2];
    tokio::time::timeout(timeout, stream.read_exact(&mut resp_len_buf))
        .await
        .map_err(|_| DnsWireError::Transport("DNS TCP read timed out".to_string()))?
        .map_err(|e| DnsWireError::Transport(e.to_string()))?;
    let resp_len = usize::from(u16::from_be_bytes(resp_len_buf));
    let mut resp = vec![0u8; resp_len];
    tokio::time::timeout(timeout, stream.read_exact(&mut resp))
        .await
        .map_err(|_| DnsWireError::Transport("DNS TCP body timed out".to_string()))?
        .map_err(|e| DnsWireError::Transport(e.to_string()))?;
    decode_dns_response(&resp)
}

/// Executes a `DnsMonitor` check against `resolver` for `(domain, record_type)`.
pub async fn check_dns(
    resolver: SocketAddr,
    domain: &str,
    record_type: DnsRecordType,
    timeout: Duration,
) -> DnsMonitorResponse {
    let start = Instant::now();
    match query_dns_wire(
        resolver,
        domain,
        record_type.wire_code(),
        true,
        false,
        timeout,
    )
    .await
    {
        Ok(msg) => {
            let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
            if msg.rcode != 0 {
                return DnsMonitorResponse {
                    is_online: false,
                    response_time_in_ms: elapsed_ms,
                    failure_cause: format!("DNS query returned RCODE {}", msg.rcode),
                    records: Vec::new(),
                    is_dnssec_valid: Some(msg.ad_flag),
                    is_timeout: Some(false),
                    probe_attempts: None,
                    total_attempts: Some(1),
                };
            }
            let records: Vec<DnsRecordResponse> = msg
                .answers
                .into_iter()
                .filter_map(|rr| {
                    DnsRecordType::from_wire_code(rr.rtype).map(|ty| DnsRecordResponse {
                        record_type: ty,
                        value: rr.display_value,
                        ttl: Some(rr.ttl),
                    })
                })
                .collect();
            DnsMonitorResponse {
                is_online: true,
                response_time_in_ms: elapsed_ms,
                failure_cause: String::new(),
                records,
                is_dnssec_valid: Some(msg.ad_flag),
                is_timeout: Some(false),
                probe_attempts: None,
                total_attempts: Some(1),
            }
        }
        Err(err) => {
            let is_timeout = err.to_string().contains("timed out");
            DnsMonitorResponse {
                is_online: false,
                response_time_in_ms: start.elapsed().as_secs_f64() * 1000.0,
                failure_cause: err.to_string(),
                records: Vec::new(),
                is_dnssec_valid: None,
                is_timeout: Some(is_timeout),
                probe_attempts: None,
                total_attempts: Some(1),
            }
        }
    }
}

/// Evaluates DNSSEC chain validity, earliest RRSIG expiry, resolver AD consensus,
/// and nameserver SOA consistency from collected DNSSEC artifacts.
#[allow(clippy::too_many_arguments)]
pub fn evaluate_dnssec(
    domain_name: &str,
    dnskeys: Vec<DnssecKeyRecord>,
    parent_ds_records: Vec<DnssecDsRecord>,
    rrsigs: Vec<DnssecRrsigRecord>,
    resolver_checks: Vec<DnssecResolverCheck>,
    nameserver_checks: Vec<DnssecNameserverCheck>,
    response_time_in_ms: f64,
    now: DateTime<Utc>,
) -> DnssecMonitorResponse {
    let is_zone_signed = !dnskeys.is_empty() && !rrsigs.is_empty();
    let is_parent_ds_present = !parent_ds_records.is_empty();

    let mut earliest_dt: Option<DateTime<Utc>> = None;
    for sig in &rrsigs {
        if let Some(ref exp_str) = sig.expiration {
            if let Ok(dt) = DateTime::parse_from_rfc3339(exp_str) {
                let utc = dt.with_timezone(&Utc);
                if earliest_dt.is_none_or(|cur| utc < cur) {
                    earliest_dt = Some(utc);
                }
            }
        }
    }

    let earliest_signature_expiration =
        earliest_dt.map(|d| d.to_rfc3339_opts(SecondsFormat::Secs, true));
    let days_until_signature_expiry = earliest_dt.map(|d| {
        let secs = d.signed_duration_since(now).num_seconds() as f64;
        secs / 86_400.0
    });

    let answering_resolvers: Vec<&DnssecResolverCheck> = resolver_checks
        .iter()
        .filter(|r| r.error.is_none())
        .collect();
    let resolver_consensus_ad =
        !answering_resolvers.is_empty() && answering_resolvers.iter().all(|r| r.ad_flag);

    let soa_serials: BTreeSet<&str> = nameserver_checks
        .iter()
        .filter_map(|ns| ns.soa_serial.as_deref())
        .collect();
    let is_nameserver_consistent = soa_serials.len() <= 1;

    let ds_matches_dnskey = parent_ds_records.iter().any(|ds| {
        dnskeys
            .iter()
            .any(|k| k.key_tag == Some(ds.key_tag) && k.algorithm == ds.algorithm)
    });
    let sig_unexpired = days_until_signature_expiry.is_some_and(|d| d > 0.0);

    let is_chain_valid = is_zone_signed
        && is_parent_ds_present
        && ds_matches_dnskey
        && sig_unexpired
        && resolver_consensus_ad;

    DnssecMonitorResponse {
        is_online: true,
        response_time_in_ms,
        failure_cause: String::new(),
        domain_name: domain_name.to_string(),
        is_timeout: Some(false),
        is_zone_signed,
        dnskeys,
        parent_ds_records,
        is_parent_ds_present,
        rrsigs,
        earliest_signature_expiration,
        days_until_signature_expiry,
        resolver_checks,
        resolver_consensus_ad,
        nameserver_checks,
        is_nameserver_consistent,
        is_chain_valid,
        probe_attempts: None,
        total_attempts: Some(1),
    }
}

/// Runs a live `DnssecMonitor` check against a set of validating resolvers.
pub async fn check_dnssec(
    domain: &str,
    resolvers: &[SocketAddr],
    timeout: Duration,
) -> DnssecMonitorResponse {
    let start = Instant::now();
    let primary = match resolvers.first().copied() {
        Some(r) => r,
        None => {
            return DnssecMonitorResponse {
                is_online: false,
                response_time_in_ms: 0.0,
                failure_cause: "No DNSSEC resolvers configured".to_string(),
                domain_name: domain.to_string(),
                is_timeout: Some(false),
                is_zone_signed: false,
                dnskeys: Vec::new(),
                parent_ds_records: Vec::new(),
                is_parent_ds_present: false,
                rrsigs: Vec::new(),
                earliest_signature_expiration: None,
                days_until_signature_expiry: None,
                resolver_checks: Vec::new(),
                resolver_consensus_ad: false,
                nameserver_checks: Vec::new(),
                is_nameserver_consistent: true,
                is_chain_valid: false,
                probe_attempts: None,
                total_attempts: Some(1),
            };
        }
    };

    let dnskeys: Vec<DnssecKeyRecord> =
        match query_dns_wire(primary, domain, RRTYPE_DNSKEY, true, false, timeout).await {
            Ok(msg) => msg
                .answers
                .iter()
                .filter(|rr| rr.rtype == RRTYPE_DNSKEY)
                .filter_map(|rr| parse_dnskey_rdata(&rr.rdata))
                .collect(),
            Err(_) => Vec::new(),
        };

    let ds_records: Vec<DnssecDsRecord> =
        match query_dns_wire(primary, domain, RRTYPE_DS, true, false, timeout).await {
            Ok(msg) => msg
                .answers
                .iter()
                .filter(|rr| rr.rtype == RRTYPE_DS)
                .filter_map(|rr| parse_ds_rdata(&rr.rdata))
                .collect(),
            Err(_) => Vec::new(),
        };

    let mut rrsigs: Vec<DnssecRrsigRecord> = Vec::new();
    let mut resolver_checks = Vec::new();
    for &res_addr in resolvers {
        match query_dns_wire(
            res_addr,
            domain,
            DnsRecordType::A.wire_code(),
            true,
            false,
            timeout,
        )
        .await
        {
            Ok(msg) => {
                if rrsigs.is_empty() {
                    rrsigs = msg
                        .answers
                        .iter()
                        .filter(|rr| rr.rtype == RRTYPE_RRSIG)
                        .filter_map(|rr| parse_rrsig_rdata(&rr.rdata))
                        .collect();
                }
                let servfail_when_validating = if msg.rcode == 2 {
                    query_dns_wire(
                        res_addr,
                        domain,
                        DnsRecordType::A.wire_code(),
                        true,
                        true,
                        timeout,
                    )
                    .await
                    .is_ok_and(|cd_msg| cd_msg.rcode == 0)
                } else {
                    false
                };
                resolver_checks.push(DnssecResolverCheck {
                    resolver: res_addr.ip().to_string(),
                    ad_flag: msg.ad_flag,
                    servfail_when_validating,
                    error: None,
                });
            }
            Err(e) => {
                resolver_checks.push(DnssecResolverCheck {
                    resolver: res_addr.ip().to_string(),
                    ad_flag: false,
                    servfail_when_validating: false,
                    error: Some(e.to_string()),
                });
            }
        }
    }

    evaluate_dnssec(
        domain,
        dnskeys,
        ds_records,
        rrsigs,
        resolver_checks,
        Vec::new(),
        start.elapsed().as_secs_f64() * 1000.0,
        Utc::now(),
    )
}

// ---------------------------------------------------------------------------
// DomainMonitor (RDAP JSON parser + WHOIS text parser + live clients)
// ---------------------------------------------------------------------------

/// Normalizes a domain name (lowercased, trimmed, without trailing dot).
pub fn normalize_domain(raw: &str) -> String {
    raw.trim().trim_end_matches('.').to_ascii_lowercase()
}

/// Validates a domain name has at least two RFC 1035 labels.
pub fn is_valid_domain(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    labels.iter().all(|l| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// Parses an RFC 9083 RDAP domain JSON response into `DomainMonitorResponse`.
pub fn parse_rdap_json(
    domain_name: &str,
    rdap: &Value,
    response_time_in_ms: f64,
) -> DomainMonitorResponse {
    let mut registrar: Option<String> = None;
    let mut registrar_url: Option<String> = None;

    if let Some(entities) = rdap.get("entities").and_then(Value::as_array) {
        for ent in entities {
            let is_registrar = ent
                .get("roles")
                .and_then(Value::as_array)
                .is_some_and(|roles| roles.iter().any(|r| r.as_str() == Some("registrar")));
            if !is_registrar {
                continue;
            }
            if let Some(vcard) = ent
                .get("vcardArray")
                .and_then(Value::as_array)
                .and_then(|a| a.get(1))
                .and_then(Value::as_array)
            {
                for prop in vcard {
                    if let Some(arr) = prop.as_array() {
                        let key = arr.first().and_then(Value::as_str).unwrap_or("");
                        if key == "fn" {
                            registrar = arr.get(3).and_then(Value::as_str).map(ToString::to_string);
                        } else if key == "url" {
                            registrar_url =
                                arr.get(3).and_then(Value::as_str).map(ToString::to_string);
                        }
                    }
                }
            }
            if registrar_url.is_none() {
                if let Some(links) = ent.get("links").and_then(Value::as_array) {
                    registrar_url = links
                        .first()
                        .and_then(|l| l.get("href"))
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                }
            }
        }
    }

    let mut created_date = None;
    let mut updated_date = None;
    let mut expires_date = None;
    if let Some(events) = rdap.get("events").and_then(Value::as_array) {
        for ev in events {
            let action = ev.get("eventAction").and_then(Value::as_str).unwrap_or("");
            let date = ev
                .get("eventDate")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            match action {
                "registration" => created_date = date,
                "last changed" | "last update of RDAP database" if updated_date.is_none() => {
                    updated_date = date;
                }
                "expiration" => expires_date = date,
                _ => {}
            }
        }
    }

    let name_servers: Vec<String> = rdap
        .get("nameservers")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|ns| ns.get("ldhName").and_then(Value::as_str))
                .map(normalize_domain)
                .collect()
        })
        .unwrap_or_default();

    let domain_status: Vec<String> = rdap
        .get("status")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    let dnssec = rdap
        .pointer("/secureDNS/delegationSigned")
        .and_then(Value::as_bool)
        .map(|signed| {
            if signed {
                "signedDelegation".to_string()
            } else {
                "unsigned".to_string()
            }
        });

    DomainMonitorResponse {
        is_online: true,
        response_time_in_ms,
        failure_cause: String::new(),
        domain_name: normalize_domain(domain_name),
        registrar,
        registrar_url,
        created_date,
        updated_date,
        expires_date,
        name_servers: if name_servers.is_empty() {
            None
        } else {
            Some(name_servers)
        },
        dnssec,
        domain_status: if domain_status.is_empty() {
            None
        } else {
            Some(domain_status)
        },
        is_timeout: Some(false),
        probe_attempts: None,
        total_attempts: Some(1),
        lookup_method: Some(DomainLookupMethod::Rdap),
    }
}

/// Parses plain-text WHOIS output into `DomainMonitorResponse`.
pub fn parse_whois_text(
    domain_name: &str,
    raw_text: &str,
    response_time_in_ms: f64,
) -> DomainMonitorResponse {
    let mut registrar = None;
    let mut registrar_url = None;
    let mut created_date = None;
    let mut updated_date = None;
    let mut expires_date = None;
    let mut name_servers = Vec::new();
    let mut dnssec = None;
    let mut domain_status = Vec::new();

    for line in raw_text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('%') || trimmed.starts_with('#') {
            continue;
        }
        let Some((raw_key, raw_val)) = trimmed.split_once(':') else {
            continue;
        };
        let key = raw_key.trim().to_ascii_lowercase();
        let val = raw_val.trim();
        if val.is_empty() {
            continue;
        }
        match key.as_str() {
            "registrar" if registrar.is_none() => registrar = Some(val.to_string()),
            "registrar url" if registrar_url.is_none() => registrar_url = Some(val.to_string()),
            "creation date" | "created" | "created on" if created_date.is_none() => {
                created_date = Some(val.to_string());
            }
            "updated date" | "last updated" | "changed" if updated_date.is_none() => {
                updated_date = Some(val.to_string());
            }
            "registry expiry date"
            | "registrar registration expiration date"
            | "expiration date"
            | "expires on"
            | "paid-till"
                if expires_date.is_none() =>
            {
                expires_date = Some(val.to_string());
            }
            "name server" | "nserver" => {
                let ns = normalize_domain(val.split_whitespace().next().unwrap_or(val));
                if !ns.is_empty() && !name_servers.contains(&ns) {
                    name_servers.push(ns);
                }
            }
            "dnssec" if dnssec.is_none() => dnssec = Some(val.to_string()),
            "domain status" | "status" => {
                let code = val.split_whitespace().next().unwrap_or(val).to_string();
                if !domain_status.contains(&code) {
                    domain_status.push(code);
                }
            }
            _ => {}
        }
    }

    DomainMonitorResponse {
        is_online: true,
        response_time_in_ms,
        failure_cause: String::new(),
        domain_name: normalize_domain(domain_name),
        registrar,
        registrar_url,
        created_date,
        updated_date,
        expires_date,
        name_servers: if name_servers.is_empty() {
            None
        } else {
            Some(name_servers)
        },
        dnssec,
        domain_status: if domain_status.is_empty() {
            None
        } else {
            Some(domain_status)
        },
        is_timeout: Some(false),
        probe_attempts: None,
        total_attempts: Some(1),
        lookup_method: Some(DomainLookupMethod::Whois),
    }
}

/// Fetches a domain record from an RDAP endpoint URL (e.g. `https://rdap.verisign.com/com/v1/domain/example.com`).
pub async fn query_rdap_url(
    domain_name: &str,
    rdap_url: &str,
    timeout: Duration,
) -> Result<DomainMonitorResponse, String> {
    let start = Instant::now();
    let client = Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|e| e.to_string())?;
    let resp = client
        .get(rdap_url)
        .header(
            http::header::ACCEPT,
            "application/rdap+json, application/json",
        )
        .send()
        .await
        .map_err(|e| format!("RDAP request failed: {e}"))?;
    if !resp.status().is_success() {
        return Err(format!("RDAP returned HTTP {}", resp.status()));
    }
    let json: Value = resp
        .json()
        .await
        .map_err(|e| format!("RDAP invalid JSON: {e}"))?;
    Ok(parse_rdap_json(
        domain_name,
        &json,
        start.elapsed().as_secs_f64() * 1000.0,
    ))
}

/// Queries a WHOIS TCP server (`host:port`, normally port 43) for `domain_name`.
pub async fn query_whois_server(
    domain_name: &str,
    server: SocketAddr,
    timeout: Duration,
) -> Result<DomainMonitorResponse, String> {
    let start = Instant::now();
    let mut stream = tokio::time::timeout(timeout, TcpStream::connect(server))
        .await
        .map_err(|_| format!("WHOIS connect to {server} timed out"))?
        .map_err(|e| format!("WHOIS connect failed: {e}"))?;

    let query = format!("{}\r\n", normalize_domain(domain_name));
    stream
        .write_all(query.as_bytes())
        .await
        .map_err(|e| format!("WHOIS write failed: {e}"))?;

    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let deadline = Instant::now() + timeout;
    loop {
        let rem = deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            break;
        }
        match tokio::time::timeout(rem, stream.read(&mut chunk)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => {
                raw.extend_from_slice(&chunk[..n]);
                if raw.len() >= 256 * 1024 {
                    break;
                }
            }
            Ok(Err(e)) => return Err(format!("WHOIS read failed: {e}")),
            Err(_) => return Err("WHOIS read timed out".to_string()),
        }
    }

    let text = String::from_utf8_lossy(&raw);
    Ok(parse_whois_text(
        domain_name,
        &text,
        start.elapsed().as_secs_f64() * 1000.0,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::get, Json, Router};
    use chrono::TimeZone;
    use serde_json::json;
    use tokio::net::TcpListener;

    fn build_mock_dns_response(
        id: u16,
        qname: &str,
        qtype: u16,
        ad: bool,
        truncated: bool,
        rdata: &[u8],
    ) -> Vec<u8> {
        let mut p = Vec::new();
        p.extend_from_slice(&id.to_be_bytes());
        let mut flags: u16 = 0x8180; // QR=1, RD=1, RA=1
        if ad {
            flags |= 0x0020;
        }
        if truncated {
            flags |= 0x0200;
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

    #[tokio::test]
    async fn dns_codec_all_record_types_and_udp_tcp_fallback(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Test decoding all 10 DNS record types
        // A
        let a_pkt = build_mock_dns_response(1, "example.com", 1, true, false, &[93, 184, 216, 34]);
        let a_dec = decode_dns_response(&a_pkt)?;
        assert!(a_dec.ad_flag);
        assert_eq!(a_dec.answers[0].display_value, "93.184.216.34");

        // AAAA
        let mut v6 = [0u8; 16];
        v6[0] = 0x20;
        v6[1] = 0x01;
        v6[15] = 0x01;
        let aaaa = decode_dns_response(&build_mock_dns_response(
            2,
            "example.com",
            28,
            false,
            false,
            &v6,
        ))?;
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
            false,
            &caa_data,
        ))?;
        assert_eq!(caa.answers[0].display_value, "0 issue \"letsencrypt.org\"");

        // Live UDP DNS server + TCP fallback on TC bit (retry ephemeral pair to avoid port collisions)
        let (udp_srv, tcp_srv, srv_addr) = {
            let mut found = None;
            for _ in 0..16 {
                let tcp = TcpListener::bind("127.0.0.1:0").await?;
                let addr = tcp.local_addr()?;
                if let Ok(udp) = UdpSocket::bind(addr).await {
                    found = Some((udp, tcp, addr));
                    break;
                }
            }
            found.ok_or("could not bind matching UDP+TCP test port")?
        };
        let udp_task = tokio::spawn(async move {
            let mut buf = [0u8; 512];
            for i in 0..2 {
                if let Ok((n, peer)) = udp_srv.recv_from(&mut buf).await {
                    if n >= 12 {
                        let id = u16::from_be_bytes([buf[0], buf[1]]);
                        let resp = build_mock_dns_response(
                            id,
                            "example.com",
                            1,
                            true,
                            i == 1, // second query sets TC=1 to trigger TCP fallback
                            &[1, 2, 3, 4],
                        );
                        let _ = udp_srv.send_to(&resp, peer).await;
                    }
                }
            }
        });
        let tcp_task = tokio::spawn(async move {
            if let Ok((mut stream, _)) = tcp_srv.accept().await {
                let mut len_buf = [0u8; 2];
                if stream.read_exact(&mut len_buf).await.is_ok() {
                    let qlen = usize::from(u16::from_be_bytes(len_buf));
                    let mut q = vec![0u8; qlen];
                    if stream.read_exact(&mut q).await.is_ok() {
                        let id = u16::from_be_bytes([q[0], q[1]]);
                        let resp = build_mock_dns_response(
                            id,
                            "example.com",
                            1,
                            true,
                            false,
                            &[5, 6, 7, 8],
                        );
                        let _ = stream.write_all(&(resp.len() as u16).to_be_bytes()).await;
                        let _ = stream.write_all(&resp).await;
                    }
                }
            }
        });

        let res1 = check_dns(
            srv_addr,
            "example.com",
            DnsRecordType::A,
            Duration::from_secs(2),
        )
        .await;
        assert!(res1.is_online);
        assert_eq!(res1.is_dnssec_valid, Some(true));
        assert_eq!(res1.records[0].value, "1.2.3.4");

        let res2 = check_dns(
            srv_addr,
            "example.com",
            DnsRecordType::A,
            Duration::from_secs(2),
        )
        .await;
        assert!(res2.is_online);
        assert_eq!(res2.records[0].value, "5.6.7.8");

        let _ = tokio::join!(udp_task, tcp_task);

        // Pointer loop protection
        let mut loop_pkt = vec![0u8; 16];
        loop_pkt[5] = 1; // QDCOUNT=1
        loop_pkt[12] = 0xc0;
        loop_pkt[13] = 0x0c; // points back to self
        assert!(matches!(
            decode_dns_response(&loop_pkt),
            Err(DnsWireError::PointerLoop)
        ));
        Ok(())
    }

    #[test]
    fn dnssec_rr_parsing_and_chain_evaluation() -> Result<(), Box<dyn std::error::Error>> {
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

        let now = Utc
            .with_ymd_and_hms(2026, 12, 11, 0, 0, 0)
            .single()
            .ok_or("now")?;
        let eval = evaluate_dnssec(
            "example.com",
            vec![key],
            vec![ds],
            vec![sig],
            vec![DnssecResolverCheck {
                resolver: "1.1.1.1".to_string(),
                ad_flag: true,
                servfail_when_validating: false,
                error: None,
            }],
            vec![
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
            14.2,
            now,
        );
        assert!(eval.is_chain_valid);
        assert!(eval.is_zone_signed);
        assert!(eval.is_parent_ds_present);
        assert!(eval.resolver_consensus_ad);
        assert!(eval.is_nameserver_consistent);
        assert!(eval.days_until_signature_expiry.is_some_and(|d| d > 20.0));
        Ok(())
    }

    #[tokio::test]
    async fn domain_rdap_and_whois_parsers_and_live_clients(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert!(is_valid_domain("example.com"));
        assert!(!is_valid_domain("localhost"));
        assert!(!is_valid_domain("-bad.com"));
        assert_eq!(normalize_domain("  Example.COM. "), "example.com");

        // Mock RDAP HTTP server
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
        let rdap_listener = TcpListener::bind("127.0.0.1:0").await?;
        let rdap_addr = rdap_listener.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(rdap_listener, rdap_app).await;
        });

        let rdap_res = query_rdap_url(
            "example.com",
            &format!("http://{rdap_addr}/domain/example.com"),
            Duration::from_secs(2),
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
            rdap_res.expires_date.as_deref(),
            Some("2028-08-13T04:00:00Z")
        );
        assert_eq!(rdap_res.lookup_method, Some(DomainLookupMethod::Rdap));

        // Mock WHOIS TCP server
        let whois_listener = TcpListener::bind("127.0.0.1:0").await?;
        let whois_addr = whois_listener.local_addr()?;
        tokio::spawn(async move {
            if let Ok((mut s, _)) = whois_listener.accept().await {
                let mut buf = [0u8; 128];
                let _ = s.read(&mut buf).await;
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
                let _ = s.write_all(reply.as_bytes()).await;
            }
        });
        let whois_res =
            query_whois_server("example.com", whois_addr, Duration::from_secs(2)).await?;
        assert!(whois_res.is_online);
        assert_eq!(whois_res.registrar.as_deref(), Some("Test Registrar LLC"));
        assert_eq!(
            whois_res.name_servers,
            Some(vec!["ns1.test.com".to_string(), "ns2.test.com".to_string()])
        );
        assert_eq!(whois_res.dnssec.as_deref(), Some("unsigned"));
        assert_eq!(whois_res.lookup_method, Some(DomainLookupMethod::Whois));
        Ok(())
    }

    #[tokio::test]
    async fn dns_dnssec_and_domain_edge_cases_and_live_dnssec_validation(
    ) -> Result<(), Box<dyn std::error::Error>> {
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

        // Bad RDATA lengths for A, AAAA, MX, TXT, SOA, SRV, CAA, plus unknown rtype (99)
        assert!(decode_dns_response(&build_mock_dns_response(
            1,
            "e.com",
            1,
            false,
            false,
            &[1, 2]
        ))
        .is_err());
        assert!(decode_dns_response(&build_mock_dns_response(
            1,
            "e.com",
            28,
            false,
            false,
            &[1, 2]
        ))
        .is_err());
        assert!(
            decode_dns_response(&build_mock_dns_response(1, "e.com", 15, false, false, &[0]))
                .is_err()
        );
        assert!(decode_dns_response(&build_mock_dns_response(
            1,
            "e.com",
            16,
            false,
            false,
            &[10, b'a']
        ))
        .is_err());
        assert!(decode_dns_response(&build_mock_dns_response(
            1,
            "e.com",
            6,
            false,
            false,
            &[0, 0]
        ))
        .is_err());
        assert!(decode_dns_response(&build_mock_dns_response(
            1,
            "e.com",
            33,
            false,
            false,
            &[0, 1]
        ))
        .is_err());
        assert!(decode_dns_response(&build_mock_dns_response(
            1,
            "e.com",
            257,
            false,
            false,
            &[0, 10, b'i']
        ))
        .is_err());
        let unk = decode_dns_response(&build_mock_dns_response(
            1,
            "e.com",
            99,
            false,
            false,
            &[0xde, 0xad],
        ))?;
        assert_eq!(unk.answers[0].display_value, "DEAD");

        // Short DNSSEC RDATA helpers & rtype_to_name variants
        assert!(parse_dnskey_rdata(&[0, 1]).is_none());
        assert!(parse_ds_rdata(&[0, 1, 2]).is_none());
        assert!(parse_rrsig_rdata(&[0; 10]).is_none());
        for tc in [1u16, 28, 2, 15, 16, 6, 48, 43, 999] {
            let mut rr = vec![0u8; 20];
            rr[0..2].copy_from_slice(&tc.to_be_bytes());
            rr[2] = 13;
            rr[18] = 0; // root signer
            let parsed = parse_rrsig_rdata(&rr).ok_or("expected rrsig")?;
            assert!(!parsed.type_covered.is_empty());
        }

        // Empty resolvers branch of check_dnssec
        let no_res = check_dnssec("example.com", &[], Duration::from_millis(50)).await;
        assert!(!no_res.is_online);

        // Live UDP DNS error RCODE + timeout + live check_dnssec against local mock server
        let silent = UdpSocket::bind("127.0.0.1:0").await?;
        let silent_addr = silent.local_addr()?;
        let dns_to = check_dns(
            silent_addr,
            "example.com",
            DnsRecordType::A,
            Duration::from_millis(40),
        )
        .await;
        assert!(!dns_to.is_online);
        assert_eq!(dns_to.is_timeout, Some(true));

        let mock_dns = UdpSocket::bind("127.0.0.1:0").await?;
        let mock_addr = mock_dns.local_addr()?;
        let mock_task = tokio::spawn(async move {
            let mut buf = [0u8; 512];
            for _ in 0..10 {
                if let Ok((n, peer)) = mock_dns.recv_from(&mut buf).await {
                    if n < 12 {
                        continue;
                    }
                    let id = u16::from_be_bytes([buf[0], buf[1]]);
                    let flags = u16::from_be_bytes([buf[2], buf[3]]);
                    let cd_set = (flags & 0x0010) != 0;
                    // Find qtype after question name
                    let mut p = 12;
                    while p < n && buf[p] != 0 {
                        p += 1 + usize::from(buf[p]);
                    }
                    let qtype = if p + 3 <= n {
                        u16::from_be_bytes([buf[p + 1], buf[p + 2]])
                    } else {
                        1
                    };
                    let resp = match qtype {
                        // DNSKEY (48)
                        48 => {
                            let mut dk = vec![0x01, 0x01, 3, 13];
                            dk.extend_from_slice(&[0xaa; 32]);
                            build_mock_dns_response(id, "example.com", 48, true, false, &dk)
                        }
                        // DS (43)
                        43 => {
                            let mut ds = vec![0x12, 0x34, 13, 2];
                            ds.extend_from_slice(&[0xbb; 32]);
                            build_mock_dns_response(id, "example.com", 43, true, false, &ds)
                        }
                        // RRSIG (46)
                        46 => {
                            let now = Utc::now().timestamp() as u32;
                            let mut rr = Vec::new();
                            rr.extend_from_slice(&1u16.to_be_bytes());
                            rr.push(13);
                            rr.push(2);
                            rr.extend_from_slice(&300u32.to_be_bytes());
                            rr.extend_from_slice(&(now + 86400 * 10).to_be_bytes());
                            rr.extend_from_slice(&(now - 3600).to_be_bytes());
                            rr.extend_from_slice(&0x1234u16.to_be_bytes());
                            let _ = encode_dns_name("example.com", &mut rr);
                            rr.extend_from_slice(&[0xcc; 16]);
                            build_mock_dns_response(id, "example.com", 46, true, false, &rr)
                        }
                        // A query: NXDOMAIN for "nx.example.com", SERVFAIL when CD=0 on "bogus.example.com"
                        _ => {
                            let mut r = build_mock_dns_response(
                                id,
                                "example.com",
                                1,
                                !cd_set,
                                false,
                                &[1, 2, 3, 4],
                            );
                            if buf[12..n].windows(2).any(|w| w == b"nx") {
                                r[3] = (r[3] & 0xf0) | 3; // NXDOMAIN
                            } else if buf[12..n].windows(5).any(|w| w == b"bogus") && !cd_set {
                                r[3] = (r[3] & 0xf0) | 2; // SERVFAIL
                            }
                            r
                        }
                    };
                    let _ = mock_dns.send_to(&resp, peer).await;
                }
            }
        });

        let nx = check_dns(
            mock_addr,
            "nx.example.com",
            DnsRecordType::A,
            Duration::from_secs(2),
        )
        .await;
        assert!(!nx.is_online);
        assert!(!nx.failure_cause.is_empty());

        let sec_ok = check_dnssec("example.com", &[mock_addr], Duration::from_secs(2)).await;
        assert!(sec_ok.is_online);
        assert!(!sec_ok.dnskeys.is_empty());
        assert!(!sec_ok.parent_ds_records.is_empty());

        let sec_bogus =
            check_dnssec("bogus.example.com", &[mock_addr], Duration::from_secs(2)).await;
        assert!(!sec_bogus.is_chain_valid);
        mock_task.abort();

        // check_dnssec against silent resolver covers DNSKEY/DS/A timeout branches
        let sec_to = check_dnssec("example.com", &[silent_addr], Duration::from_millis(30)).await;
        assert!(!sec_to.is_chain_valid);

        // query_dns_tcp error branches: closed port, silent header timeout, truncated body EOF
        let sample_q = encode_dns_query(1, "example.com", 1, false, false)?;
        assert!(query_dns_tcp(
            SocketAddr::from(([127, 0, 0, 1], 1)),
            &sample_q,
            Duration::from_millis(200)
        )
        .await
        .is_err());

        let half_tcp = TcpListener::bind("127.0.0.1:0").await?;
        let half_addr = half_tcp.local_addr()?;
        tokio::spawn(async move {
            if let Ok((mut s, _)) = half_tcp.accept().await {
                let mut b = [0u8; 64];
                let _ = s.read(&mut b).await;
                let _ = s.write_all(&50u16.to_be_bytes()).await; // promises 50 bytes then closes
            }
        });
        assert!(query_dns_tcp(half_addr, &sample_q, Duration::from_secs(1))
            .await
            .is_err());

        let hang_tcp = TcpListener::bind("127.0.0.1:0").await?;
        let hang_addr = hang_tcp.local_addr()?;
        let _hang = tokio::spawn(async move {
            if let Ok((s, _)) = hang_tcp.accept().await {
                tokio::time::sleep(Duration::from_secs(2)).await;
                drop(s);
            }
        });
        assert!(
            query_dns_tcp(hang_addr, &sample_q, Duration::from_millis(40))
                .await
                .is_err()
        );

        // IPv6 query_dns_wire bind path
        if let Ok(v6_udp) = UdpSocket::bind("[::1]:0").await {
            let v6_addr = v6_udp.local_addr()?;
            assert!(query_dns_wire(
                v6_addr,
                "example.com",
                1,
                false,
                false,
                Duration::from_millis(25)
            )
            .await
            .is_err());
        }

        // evaluate_dnssec inconsistent nameservers branch
        let ns_inconsistent = evaluate_dnssec(
            "example.com",
            Vec::new(),
            Vec::new(),
            Vec::new(),
            Vec::new(),
            vec![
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
            5.0,
            Utc::now(),
        );
        assert!(!ns_inconsistent.is_nameserver_consistent);

        // RDAP & WHOIS edge cases
        assert!(!is_valid_domain(""));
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
        assert!(rdap_min.name_servers.is_none());
        assert!(rdap_min.domain_status.is_none());

        let whois_min = parse_whois_text(
            "min.example",
            "% comment\n# hash\nno-colon-line\nEmpty:\nCreated On: 2020-01-01\nLast Updated: 2024-01-01\nExpires On: 2030-01-01\nOther: ignore\n",
            3.0,
        );
        assert_eq!(whois_min.created_date.as_deref(), Some("2020-01-01"));
        assert!(whois_min.name_servers.is_none());
        assert!(whois_min.domain_status.is_none());

        // RDAP HTTP 404 & invalid JSON & WHOIS refused/timeout
        let err_app = Router::new()
            .route("/404", get(|| async { http::StatusCode::NOT_FOUND }))
            .route("/badjson", get(|| async { "not json" }));
        let err_l = TcpListener::bind("127.0.0.1:0").await?;
        let err_addr = err_l.local_addr()?;
        tokio::spawn(async move {
            let _ = axum::serve(err_l, err_app).await;
        });
        assert!(query_rdap_url(
            "e.com",
            &format!("http://{err_addr}/404"),
            Duration::from_secs(2)
        )
        .await
        .is_err());
        assert!(query_rdap_url(
            "e.com",
            &format!("http://{err_addr}/badjson"),
            Duration::from_secs(2)
        )
        .await
        .is_err());
        assert!(
            query_rdap_url("e.com", "http://127.0.0.1:1/x", Duration::from_secs(1))
                .await
                .is_err()
        );
        assert!(query_whois_server(
            "e.com",
            SocketAddr::from(([127, 0, 0, 1], 1)),
            Duration::from_secs(1)
        )
        .await
        .is_err());

        // WHOIS silent server timeout
        let silent_tcp = TcpListener::bind("127.0.0.1:0").await?;
        let silent_tcp_addr = silent_tcp.local_addr()?;
        let _hold = tokio::spawn(async move {
            if let Ok((s, _)) = silent_tcp.accept().await {
                tokio::time::sleep(Duration::from_secs(2)).await;
                drop(s);
            }
        });
        assert!(
            query_whois_server("e.com", silent_tcp_addr, Duration::from_millis(60))
                .await
                .is_err()
        );
        Ok(())
    }
}
