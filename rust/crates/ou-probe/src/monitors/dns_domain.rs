//! DNS, DNSSEC, and Domain (RDAP + WHOIS) monitor engines:
//! - `DnsMonitor`: pure-Rust RFC 1035 DNS wire packet codec over UDP (with TCP fallback)
//!   supporting A/AAAA/CNAME/MX/NS/TXT/SOA/PTR/SRV/CAA + EDNS0 DO & AD bit (`isDnssecValid`)
//! - `DnssecMonitor`: DNSKEY/DS/RRSIG wire parsing, RFC 4034 key tag calculation,
//!   chain validity, signature expiry, resolver AD/CD-SERVFAIL consensus, and NS consistency
//! - `DomainMonitor`: domain normalization, RDAP JSON parser (RFC 9083), WHOIS text parser
//!   + live TCP WHOIS / HTTP RDAP client.

use crate::monitors::network::{
    connect_in_order, connection_order, describe_attempts, wildcard_bind_addr, HostResolver,
    SystemResolver, CONNECT_ATTEMPT_TIMEOUT,
};
use crate::monitors::online_check::OnlineCheck;
use crate::monitors::sql::is_js_space;
use crate::monitors::step_limits::{can_retry, probe_timeout_failure_cause, RETRY_PAUSE};
use crate::monitors::website_api::{
    read_bounded_bytes, resolve_and_validate_ssrf, validate_target_host, PinnedRequest,
    TargetHostCheck, OPAQUE_TARGET_FAILURE, RESPONSE_TOO_LARGE,
};
use crate::outbound_proxy::ProbeProxy;
use crate::trusted_ca::TrustedCas;
use crate::unreadable::{self, Unreadable};
use crate::wire::{
    DnsRecordType, DnssecDsRecord, DnssecKeyRecord, DnssecMonitorResponse, DnssecNameserverCheck,
    DnssecResolverCheck, DnssecRrsigRecord, DomainLookupMethod, DomainMonitorResponse,
    ProbeAttempt,
};
use bytes::Bytes;
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, Utc};
use ou_http_kit::SsrfPolicy;
use parking_lot::Mutex;
use rand::Rng;
use reqwest::Client;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, Instant};
use thiserror::Error;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};

mod domain_lookup;
mod rdap;
mod whois;

#[cfg(test)]
mod coverage_tests;

pub use domain_lookup::{
    domain_suffix_candidates, is_valid_domain, normalize_domain, normalize_domain_date,
    normalize_domain_status, parse_rdap_bootstrap_document, query_rdap_url, DomainLookupFailure,
};
pub(crate) use domain_lookup::{lookup_domain, RdapEgress};
pub use rdap::parse_rdap_json;
pub use whois::{parse_whois_text, query_whois_with_referrals};

/// Default IANA WHOIS server (`whois.iana.org:43`) for WHOIS referral lookups.
pub const DEFAULT_WHOIS_SERVER: &str = "whois.iana.org:43";
/// Official IANA RDAP DNS bootstrap document (`RdapBootstrap.ts`, RFC 9224).
pub const IANA_RDAP_BOOTSTRAP_URL: &str = "https://data.iana.org/rdap/dns.json";
/// How long a successfully loaded IANA RDAP bootstrap table is cached (24 hours).
const RDAP_BOOTSTRAP_CACHE_TTL: Duration = Duration::from_secs(24 * 60 * 60);
/// Backoff window after an IANA RDAP bootstrap fetch failure (5 minutes).
const RDAP_BOOTSTRAP_FAILURE_TTL: Duration = Duration::from_secs(5 * 60);
/// Minimum fetch timeout for the shared IANA RDAP bootstrap document (15 seconds).
const RDAP_BOOTSTRAP_FETCH_TIMEOUT: Duration = Duration::from_secs(15);
/// Maximum HTTP redirect hops followed during an RDAP or bootstrap lookup.
const RDAP_MAX_REDIRECTS: usize = 5;
/// Maximum response body size accepted from an RDAP server (`2 MiB`).
const RDAP_MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
/// Maximum response body size accepted from the IANA RDAP bootstrap document (`5 MiB`).
const RDAP_BOOTSTRAP_MAX_BYTES: usize = 5 * 1024 * 1024;
/// Label used in RDAP SSRF refusal messages.
const RDAP_TARGET_LABEL: &str = "RDAP server";
/// Label used in WHOIS SSRF refusal messages.
const WHOIS_TARGET_LABEL: &str = "WHOIS server";
/// Standard WHOIS TCP port (RFC 3912).
const WHOIS_PORT: u16 = 43;
/// Maximum WHOIS referral hops followed (`WhoisLookup.ts`: `follow: 2`).
const MAX_WHOIS_REFERRALS: usize = 2;
/// Overall DNSSEC attempt timeout multiplier (`DNSSEC_TOTAL_TIMEOUT_MULTIPLIER` in `DnssecMonitor.ts`).
const DNSSEC_TOTAL_TIMEOUT_MULTIPLIER: u32 = 3;
/// Maximum authoritative nameservers queried for consistency per sweep.
const MAX_DNSSEC_NAMESERVERS: usize = 16;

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
        offset = next + 4;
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
            // As the TS probe words it: the flags, then the value of an issue, issuewild or
            // iodef property (`${critical} ${issue || issuewild || iodef || ""}`, trimmed).
            let tag = &slice[2..2 + tag_len];
            let val = String::from_utf8_lossy(&slice[2 + tag_len..]);
            let known = [&b"issue"[..], b"issuewild", b"iodef"].contains(&tag);
            let shown = if known { val } else { Default::default() };
            Ok(format!("{flags} {shown}")
                .trim_matches(is_js_space)
                .to_string())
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

/// Wraps a socket error as a [`DnsWireError::Transport`].
fn transport_error(err: std::io::Error) -> DnsWireError {
    DnsWireError::Transport(err.to_string())
}

/// Sends a DNS wire query over UDP, falling back to TCP if the `TC` (truncated) bit is set.
///
/// Datagrams that do not come from `server` or do not carry this query's transaction ID
/// are discarded (RFC 5452 section 9.1) while waiting for the answer. The socket is connected, so
/// that a host on which no DNS server listens says so at once.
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

    let sock = UdpSocket::bind(wildcard_bind_addr(server))
        .await
        .map_err(transport_error)?;
    sock.connect(server).await.map_err(transport_error)?;
    sock.send(&query).await.map_err(transport_error)?;

    let mut buf = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let n = tokio::time::timeout_at(deadline, sock.recv(&mut buf))
            .await
            .map_err(|_| DnsWireError::Transport("DNS UDP query timed out".to_string()))?
            .map_err(transport_error)?;
        if buf[..n].starts_with(&id.to_be_bytes()) {
            let decoded = decode_dns_response(&buf[..n])?;
            if decoded.truncated {
                return query_dns_tcp(server, &query, timeout).await;
            }
            return Ok(decoded);
        }
    }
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
        .map_err(transport_error)?;

    let len_prefix = u16::try_from(query.len())
        .map_err(|_| DnsWireError::MalformedPacket("DNS query too large".to_string()))?
        .to_be_bytes();
    stream
        .write_all(&len_prefix)
        .await
        .map_err(transport_error)?;
    stream.write_all(query).await.map_err(transport_error)?;

    let mut resp_len_buf = [0u8; 2];
    tokio::time::timeout(timeout, stream.read_exact(&mut resp_len_buf))
        .await
        .map_err(|_| DnsWireError::Transport("DNS TCP read timed out".to_string()))?
        .map_err(transport_error)?;
    let resp_len = usize::from(u16::from_be_bytes(resp_len_buf));
    let mut resp = vec![0u8; resp_len];
    tokio::time::timeout(timeout, stream.read_exact(&mut resp))
        .await
        .map_err(|_| DnsWireError::Transport("DNS TCP body timed out".to_string()))?
        .map_err(transport_error)?;
    decode_dns_response(&resp)
}

/// The port DNS servers listen on.
pub(crate) const DNS_PORT: u16 = 53;

/// Where Linux lists network interfaces (each directory holds the interface's `ifindex`).
const SYSFS_NET_DIR: &str = "/sys/class/net";

/// The DNS servers Node's `dns.Resolver` asks, each in turn, when the TypeScript probe sets
/// none: the nameservers `resolv_conf` lists, or 127.0.0.1 (c-ares's fallback) when it lists
/// none or cannot be read.
pub(crate) async fn system_dns_servers(resolv_conf: &Path) -> Vec<SocketAddr> {
    let contents = tokio::fs::read_to_string(resolv_conf)
        .await
        .unwrap_or_default();
    Some(resolv_conf_nameservers(&contents))
        .filter(|servers| !servers.is_empty())
        .unwrap_or_else(|| vec![SocketAddr::from((Ipv4Addr::LOCALHOST, DNS_PORT))])
}

/// The nameservers of a resolv.conf, read the way c-ares (Node's resolver) reads them:
/// `nameserver` lines hold space- or comma-separated `IP`, `IP:port` or `[IPv6]:port`
/// entries, each optionally followed by `%interface`; `#` and `;` start comments, and
/// entries that do not parse are skipped.
pub(crate) fn resolv_conf_nameservers(contents: &str) -> Vec<SocketAddr> {
    contents
        .lines()
        .filter_map(|line| {
            let mut words = line
                .split(['#', ';'])
                .next()
                .unwrap_or_default()
                .split_whitespace();
            (words.next() == Some("nameserver")).then_some(words)
        })
        .flatten()
        .flat_map(|word| word.split(','))
        .filter_map(parse_nameserver)
        .collect()
}

/// Parses one resolv.conf nameserver entry. Port 0 means the DNS port. A link-local IPv6
/// address needs the `%interface` it is reached through; other addresses ignore it.
fn parse_nameserver(entry: &str) -> Option<SocketAddr> {
    let (address, interface) = match entry.split_once('%') {
        Some((address, interface)) => (address, Some(interface)),
        None => (entry, None),
    };
    let mut server = match address.parse::<IpAddr>() {
        Ok(ip) => SocketAddr::new(ip, DNS_PORT),
        Err(_) => address.parse().ok()?,
    };
    if server.port() == 0 {
        server.set_port(DNS_PORT);
    }
    if let SocketAddr::V6(v6) = &mut server {
        if v6.ip().is_unicast_link_local() {
            v6.set_scope_id(interface_index(interface?)?);
        }
    }
    Some(server)
}

/// The index of the existing network interface `interface` names, by name or by index.
fn interface_index(interface: &str) -> Option<u32> {
    std::fs::read_dir(SYSFS_NET_DIR)
        .ok()?
        .flatten()
        .find_map(|entry| {
            let ifindex = std::fs::read_to_string(entry.path().join("ifindex")).ok()?;
            let index: u32 = ifindex.trim().parse().ok()?;
            (entry.file_name() == interface || index.to_string() == interface).then_some(index)
        })
}

/// Collected DNSSEC artifacts evaluated by [`evaluate_dnssec`] / [`evaluate_dnssec_with_options`].
#[derive(Debug, Clone)]
pub struct DnssecEvaluationInput<'a> {
    pub domain_name: &'a str,
    pub dnskeys: Vec<DnssecKeyRecord>,
    pub parent_ds_records: Vec<DnssecDsRecord>,
    pub rrsigs: Vec<DnssecRrsigRecord>,
    pub resolver_checks: Vec<DnssecResolverCheck>,
    pub nameserver_checks: Vec<DnssecNameserverCheck>,
    pub response_time_in_ms: f64,
    pub now: DateTime<Utc>,
}

/// Evaluates DNSSEC chain validity, earliest RRSIG expiry, resolver AD consensus,
/// and nameserver SOA consistency from collected DNSSEC artifacts.
pub fn evaluate_dnssec(input: DnssecEvaluationInput<'_>) -> DnssecMonitorResponse {
    evaluate_dnssec_with_options(input, true)
}

/// Evaluates DNSSEC artifacts while honoring `check_nameserver_consistency` (`DnssecMonitor.ts`).
pub fn evaluate_dnssec_with_options(
    input: DnssecEvaluationInput<'_>,
    check_nameserver_consistency: bool,
) -> DnssecMonitorResponse {
    let DnssecEvaluationInput {
        domain_name,
        dnskeys,
        parent_ds_records,
        rrsigs,
        resolver_checks,
        nameserver_checks,
        response_time_in_ms,
        now,
    } = input;
    // Matches `DnssecMonitor.ts`: a zone is signed if it publishes DNSKEY records.
    let is_zone_signed = !dnskeys.is_empty();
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
        (secs / 86_400.0).floor()
    });

    // Every configured resolver must succeed and return the AD flag (`DnssecMonitor.ts`).
    let resolver_consensus_ad = !resolver_checks.is_empty()
        && resolver_checks
            .iter()
            .all(|r| r.error.is_none() && r.ad_flag);

    let is_nameserver_consistent = are_nameservers_consistent(&nameserver_checks);

    let ds_matches_dnskey = parent_ds_records.iter().any(|ds| {
        dnskeys
            .iter()
            .any(|k| k.key_tag.is_none_or(|kt| kt == ds.key_tag) && k.algorithm == ds.algorithm)
    });
    let sig_unexpired = !rrsigs.is_empty() && days_until_signature_expiry.is_none_or(|d| d > 0.0);

    let is_chain_valid = is_zone_signed
        && is_parent_ds_present
        && ds_matches_dnskey
        && sig_unexpired
        && resolver_consensus_ad;

    let mut failure_reasons = Vec::new();
    if !is_chain_valid {
        failure_reasons.push(DNSSEC_CHAIN_INVALID);
    }
    if check_nameserver_consistency && !is_nameserver_consistent {
        failure_reasons.push(DNSSEC_NAMESERVER_INCONSISTENT);
    }
    let failure_cause = failure_reasons.join(" ");

    DnssecMonitorResponse {
        is_online: true,
        response_time_in_ms,
        failure_cause,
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

/// What a sweep whose DNSSEC chain does not validate says (`DnssecMonitorUtil.query`).
const DNSSEC_CHAIN_INVALID: &str = "DNSSEC chain validation failed.";
/// What a sweep whose authoritative nameservers disagree says (`DnssecMonitorUtil.query`).
const DNSSEC_NAMESERVER_INCONSISTENT: &str = "DNSSEC nameserver consistency validation failed.";

/// Checks `domain`'s DNSSEC as the TS probe's `DnssecMonitorUtil.query` does: a sweep whose
/// chain does not validate is run again a second later, `retries` times, and the last one is
/// reported with every attempt. With `ns_resolver`, which looks their names up, the domain's
/// own nameservers must agree too.
pub(crate) async fn query_dnssec(
    domain: &str,
    resolvers: &[SocketAddr],
    timeout: Duration,
    retries: u32,
    ns_resolver: Option<&dyn HostResolver>,
) -> DnssecMonitorResponse {
    let mut attempts = Vec::new();
    loop {
        let attempt_number = attempts.len() as u32 + 1;
        let attempted_at = Utc::now();
        let started = Instant::now();
        let sweep = check_dnssec_with_ns_resolver(domain, resolvers, timeout, ns_resolver);
        let sweep = unreadable::attempt("A DNS server", async { Ok::<_, String>(sweep.await) });
        let mut response = sweep.await.unwrap_or_else(|cause| {
            let took_ms = started.elapsed().as_secs_f64() * 1000.0;
            dnssec_not_read(domain, cause, took_ms)
        });
        let failed = !response.failure_cause.is_empty();
        attempts.push(ProbeAttempt {
            attempt_number,
            attempted_at,
            response_received_at: Utc::now(),
            response_time_in_ms: Some(response.response_time_in_ms),
            response_code: None,
            is_online: response.is_online,
            failure_cause: failed.then(|| response.failure_cause.clone()),
        });
        if failed && can_retry(attempt_number, retries) {
            tokio::time::sleep(RETRY_PAUSE).await;
            continue;
        }
        response.total_attempts = Some(attempt_number);
        response.probe_attempts = Some(attempts);
        return response;
    }
}

/// A sweep that read nothing of `domain`'s DNSSEC, because of `cause`.
fn dnssec_not_read(domain: &str, cause: String, response_time_in_ms: f64) -> DnssecMonitorResponse {
    DnssecMonitorResponse {
        is_online: false,
        response_time_in_ms,
        failure_cause: cause,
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
    }
}

/// Evaluates whether authoritative nameserver checks agree on a single SOA serial without errors
/// (`DnssecMonitorUtil.areNameserversConsistent`).
fn are_nameservers_consistent(checks: &[DnssecNameserverCheck]) -> bool {
    if checks.is_empty() {
        return true;
    }
    let mut serials = BTreeSet::new();
    for c in checks {
        if c.error.is_some() {
            return false;
        }
        let Some(ref serial) = c.soa_serial else {
            return false;
        };
        serials.insert(serial.as_str());
    }
    serials.len() <= 1
}

/// Shared deadline bounding every query leg of a single DNSSEC attempt
/// (`DnssecTimeBudget` in `DnssecMonitor.ts`).
struct DnssecTimeBudget {
    per_leg: Duration,
    deadline: Instant,
}

impl DnssecTimeBudget {
    fn new(per_leg: Duration) -> Self {
        let total = per_leg.saturating_mul(DNSSEC_TOTAL_TIMEOUT_MULTIPLIER);
        Self {
            per_leg,
            deadline: Instant::now() + total,
        }
    }

    /// How long the next query may take. `None` leaves it out: the deadline has passed.
    fn next_leg_timeout(&self) -> Option<Duration> {
        let left = self.deadline.saturating_duration_since(Instant::now());
        Some(self.per_leg.min(left)).filter(|timeout| !timeout.is_zero())
    }

    /// Whether the deadline has passed: the last query was cut short by it, or left out.
    fn has_run_out(&self) -> bool {
        Instant::now() >= self.deadline
    }
}

/// Runs a live `DnssecMonitor` check against a set of validating resolvers, bounded by an
/// overall time budget (`timeout * 3`) and including authoritative nameserver consistency checks.
pub async fn check_dnssec(
    domain: &str,
    resolvers: &[SocketAddr],
    timeout: Duration,
) -> DnssecMonitorResponse {
    check_dnssec_with_ns_resolver(domain, resolvers, timeout, Some(&SystemResolver)).await
}

/// [`check_dnssec`] resolving authoritative nameserver hostnames through `ns_resolver`, or not
/// asking the nameservers without one.
pub(crate) async fn check_dnssec_with_ns_resolver(
    domain: &str,
    resolvers: &[SocketAddr],
    timeout: Duration,
    ns_resolver: Option<&dyn HostResolver>,
) -> DnssecMonitorResponse {
    let start = Instant::now();
    let primary = match resolvers.first().copied() {
        Some(r) => r,
        None => {
            return dnssec_not_read(domain, "No DNSSEC resolvers configured".to_string(), 0.0);
        }
    };

    let budget = DnssecTimeBudget::new(timeout);

    // Leg 1: DNSKEY from primary resolver.
    let dnskeys = ask_about_zone(primary, domain, RRTYPE_DNSKEY, "DNSKEY", &budget)
        .await
        .map(|answer| records_of(answer, RRTYPE_DNSKEY, parse_dnskey_rdata));

    // Leg 2: Parent DS from primary resolver.
    let ds_records = ask_about_zone(primary, domain, RRTYPE_DS, "DS", &budget)
        .await
        .map(|answer| records_of(answer, RRTYPE_DS, parse_ds_rdata));

    // Leg 3: SOA + DNSSEC from primary resolver to collect RRSIGs (`DnssecMonitorUtil.fetchRrsigs`).
    // Every valid DNS zone has an SOA record even when its apex has no A record (e.g. mail-only
    // or alias-only zones).
    let soa = DnsRecordType::SOA.wire_code();
    let mut rrsigs = ask_about_zone(primary, domain, soa, "SOA", &budget)
        .await
        .map(|answer| records_of(answer, RRTYPE_RRSIG, parse_rrsig_rdata))
        .unwrap_or_default();

    // Leg 4: Per-resolver validating check (AD flag + SERVFAIL-with-CD diagnostic).
    let mut resolver_checks = Vec::new();
    for &res_addr in resolvers {
        let Some(leg_timeout) = budget.next_leg_timeout() else {
            break;
        };
        match query_dns_wire(
            res_addr,
            domain,
            DnsRecordType::A.wire_code(),
            true,
            false,
            leg_timeout,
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
                    match budget.next_leg_timeout() {
                        Some(cd_timeout) => query_dns_wire(
                            res_addr,
                            domain,
                            DnsRecordType::A.wire_code(),
                            true,
                            true,
                            cd_timeout,
                        )
                        .await
                        .is_ok_and(|cd_msg| cd_msg.rcode == 0),
                        None => false,
                    }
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

    // Leg 5: Authoritative nameserver consistency check (only when enabled).
    let (nameserver_checks, failed_lookups) = match ns_resolver {
        Some(resolver) => check_nameserver_consistency(domain, primary, &budget, resolver).await,
        None => (Vec::new(), Duration::ZERO),
    };

    // Without the wait for names that gave no address: on a probe that projects share, it would
    // tell a name that does not exist from one that is not answered.
    let elapsed_ms = start.elapsed().saturating_sub(failed_lookups).as_secs_f64() * 1000.0;
    let ran_out = budget.has_run_out().then(|| {
        let limit = timeout.saturating_mul(DNSSEC_TOTAL_TIMEOUT_MULTIPLIER);
        ZoneUnread {
            cause: format!(
                "DNSSEC check did not finish within its overall budget of {}ms.",
                limit.as_millis()
            ),
            is_timeout: true,
        }
    });
    let (dnskeys, ds_records) = match (ran_out, dnskeys, ds_records) {
        (None, Ok(dnskeys), Ok(ds_records)) => (dnskeys, ds_records),
        // The rest is no verdict about the zone. Who answered, and who did not, shows whom to
        // leave out.
        (Some(unread), _, _) | (None, Err(unread), _) | (None, _, Err(unread)) => {
            return DnssecMonitorResponse {
                is_timeout: Some(unread.is_timeout),
                resolver_checks,
                nameserver_checks,
                ..dnssec_not_read(domain, unread.cause, elapsed_ms)
            };
        }
    };
    evaluate_dnssec_with_options(
        DnssecEvaluationInput {
            domain_name: domain,
            dnskeys,
            parent_ds_records: ds_records,
            rrsigs,
            resolver_checks,
            nameserver_checks,
            response_time_in_ms: elapsed_ms,
            now: Utc::now(),
        },
        ns_resolver.is_some(),
    )
}

/// Why a zone's records were not read.
struct ZoneUnread {
    cause: String,
    is_timeout: bool,
}

/// What `server` answers about `domain`'s records of `rtype`, which are called `named`. A server
/// that validates refuses a zone whose chain is broken with SERVFAIL. It is then asked not to
/// validate, as the zone has its records all the same. `None` when the check is out of time, which
/// it says as a whole.
async fn ask_about_zone(
    server: SocketAddr,
    domain: &str,
    rtype: u16,
    named: &str,
    budget: &DnssecTimeBudget,
) -> Result<Option<DecodedDnsMessage>, ZoneUnread> {
    let ip = server.ip();
    let records = format!("the {named} records of {domain}");
    let mut checking_disabled = false;
    loop {
        let Some(timeout) = budget.next_leg_timeout() else {
            return Ok(None);
        };
        let asked_at = Instant::now();
        let answer = query_dns_wire(server, domain, rtype, true, checking_disabled, timeout).await;
        let message = answer.map_err(|error| ZoneUnread {
            cause: format!("The DNS server {ip} gave no answer about {records}: {error}."),
            is_timeout: asked_at.elapsed() >= timeout,
        })?;
        let refusal = match message.rcode {
            // A name that does not exist has no records.
            0 | 3 => return Ok(Some(message)),
            2 if !checking_disabled => {
                checking_disabled = true;
                continue;
            }
            1 => "FORMERR".to_string(),
            2 => "SERVFAIL".to_string(),
            4 => "NOTIMP".to_string(),
            5 => "REFUSED".to_string(),
            code => format!("error {code}"),
        };
        return Err(ZoneUnread {
            cause: format!(
                "The DNS server {ip} answered {refusal} when it was asked for {records}."
            ),
            is_timeout: false,
        });
    }
}

/// The records of `rtype` in `answer`, as `read` makes them out.
fn records_of<T>(
    answer: Option<DecodedDnsMessage>,
    rtype: u16,
    read: fn(&[u8]) -> Option<T>,
) -> Vec<T> {
    let answers = answer.map(|message| message.answers).unwrap_or_default();
    let wanted = answers.iter().filter(|rr| rr.rtype == rtype);
    wanted.filter_map(|rr| read(&rr.rdata)).collect()
}

/// Asks each of `domain`'s nameservers for its SOA record, and measures how long the names of
/// nameservers that gave no address took to look up.
async fn check_nameserver_consistency(
    domain: &str,
    primary: SocketAddr,
    budget: &DnssecTimeBudget,
    ns_resolver: &dyn HostResolver,
) -> (Vec<DnssecNameserverCheck>, Duration) {
    let mut failed_lookups = Duration::ZERO;
    let Some(enum_timeout) = budget.next_leg_timeout() else {
        return (Vec::new(), failed_lookups);
    };
    let ns_list: Vec<String> = match query_dns_wire(
        primary,
        domain,
        DnsRecordType::NS.wire_code(),
        false,
        false,
        enum_timeout,
    )
    .await
    {
        Ok(msg) => {
            let mut seen = BTreeSet::new();
            let mut names = Vec::new();
            for rr in &msg.answers {
                if rr.rtype == DnsRecordType::NS.wire_code() {
                    let ns = normalize_domain(&rr.display_value);
                    if !ns.is_empty() && seen.insert(ns.clone()) {
                        names.push(ns);
                        if names.len() >= MAX_DNSSEC_NAMESERVERS {
                            break;
                        }
                    }
                }
            }
            names
        }
        Err(_) => return (Vec::new(), failed_lookups),
    };

    let mut checks = Vec::with_capacity(ns_list.len());
    for ns in ns_list {
        let Some(leg_timeout) = budget.next_leg_timeout() else {
            break;
        };
        let asked_at = Instant::now();
        // Whatever the name is, an address in its place too: who owns the domain chose it.
        let ns_addr = match ns_resolver.lookup_within(leg_timeout, &ns, DNS_PORT).await {
            Ok(addrs) => addrs
                .into_iter()
                .next()
                .ok_or_else(|| format!("DNS returned no addresses for nameserver {ns}")),
            Err(error) if error.kind() == std::io::ErrorKind::TimedOut => {
                Err(format!("resolving nameserver {ns} timed out"))
            }
            Err(error) => Err(error.to_string()),
        };

        let ns_addr = match ns_addr {
            Ok(addr) => addr,
            Err(error) => {
                failed_lookups += asked_at.elapsed();
                checks.push(DnssecNameserverCheck {
                    name_server: ns,
                    soa_serial: None,
                    rrsig_expiration: None,
                    error: Some(error),
                });
                continue;
            }
        };

        let Some(soa_timeout) = budget.next_leg_timeout() else {
            break;
        };
        match query_dns_wire(
            ns_addr,
            domain,
            DnsRecordType::SOA.wire_code(),
            true,
            false,
            soa_timeout,
        )
        .await
        {
            Ok(soa_msg) => {
                let soa_serial = soa_msg
                    .answers
                    .iter()
                    .find(|rr| rr.rtype == DnsRecordType::SOA.wire_code())
                    .and_then(|rr| rr.display_value.split_whitespace().nth(2))
                    .map(ToString::to_string);
                let rrsig_expiration = soa_msg
                    .answers
                    .iter()
                    .filter(|rr| rr.rtype == RRTYPE_RRSIG)
                    .filter_map(|rr| parse_rrsig_rdata(&rr.rdata))
                    .find(|sig| sig.type_covered == "SOA" || sig.expiration.is_some())
                    .and_then(|sig| sig.expiration);
                checks.push(DnssecNameserverCheck {
                    name_server: ns,
                    soa_serial,
                    rrsig_expiration,
                    error: None,
                });
            }
            Err(e) => {
                checks.push(DnssecNameserverCheck {
                    name_server: ns,
                    soa_serial: None,
                    rrsig_expiration: None,
                    error: Some(e.to_string()),
                });
            }
        }
    }
    (checks, failed_lookups)
}

// ---------------------------------------------------------------------------
// DomainMonitor (RDAP JSON parser + WHOIS text parser + live clients)

#[cfg(test)]
mod tests;
