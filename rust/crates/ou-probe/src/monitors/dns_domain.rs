//! DNS, DNSSEC, and Domain (RDAP + WHOIS) monitor engines:
//! - `DnsMonitor`: pure-Rust RFC 1035 DNS wire packet codec over UDP (with TCP fallback)
//!   supporting A/AAAA/CNAME/MX/NS/TXT/SOA/PTR/SRV/CAA + EDNS0 DO & AD bit (`isDnssecValid`)
//! - `DnssecMonitor`: DNSKEY/DS/RRSIG wire parsing, RFC 4034 key tag calculation,
//!   chain validity, signature expiry, resolver AD/CD-SERVFAIL consensus, and NS consistency
//! - `DomainMonitor`: domain normalization, RDAP JSON parser (RFC 9083), WHOIS text parser
//!   + live TCP WHOIS / HTTP RDAP client.

use crate::monitors::network::{wildcard_bind_addr, HostResolver, SystemResolver};
use crate::monitors::online_check::OnlineCheck;
use crate::monitors::sql::is_js_space;
use crate::monitors::step_limits::{can_retry, probe_timeout_failure_cause, RETRY_PAUSE};
use crate::outbound_proxy::ProbeProxy;
use crate::trusted_ca::TrustedCas;
use crate::wire::{
    DnsRecordType, DnssecDsRecord, DnssecKeyRecord, DnssecMonitorResponse, DnssecNameserverCheck,
    DnssecResolverCheck, DnssecRrsigRecord, DomainLookupMethod, DomainMonitorResponse,
    ProbeAttempt,
};
use chrono::{DateTime, NaiveDate, NaiveDateTime, NaiveTime, SecondsFormat, Utc};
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
/// are discarded (RFC 5452 section 9.1) while waiting for the answer.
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
    sock.send_to(&query, server)
        .await
        .map_err(transport_error)?;

    let mut buf = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let (n, from) = tokio::time::timeout_at(deadline, sock.recv_from(&mut buf))
            .await
            .map_err(|_| DnsWireError::Transport("DNS UDP query timed out".to_string()))?
            .map_err(transport_error)?;
        let is_answer = from.ip() == server.ip()
            && from.port() == server.port()
            && buf[..n].starts_with(&id.to_be_bytes());
        if is_answer {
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
fn resolv_conf_nameservers(contents: &str) -> Vec<SocketAddr> {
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
    evaluate_dnssec_with_options(
        domain_name,
        dnskeys,
        parent_ds_records,
        rrsigs,
        resolver_checks,
        nameserver_checks,
        response_time_in_ms,
        now,
        true,
    )
}

/// Evaluates DNSSEC artifacts while honoring `check_nameserver_consistency` (`DnssecMonitor.ts`).
#[allow(clippy::too_many_arguments)]
pub fn evaluate_dnssec_with_options(
    domain_name: &str,
    dnskeys: Vec<DnssecKeyRecord>,
    parent_ds_records: Vec<DnssecDsRecord>,
    rrsigs: Vec<DnssecRrsigRecord>,
    resolver_checks: Vec<DnssecResolverCheck>,
    nameserver_checks: Vec<DnssecNameserverCheck>,
    response_time_in_ms: f64,
    now: DateTime<Utc>,
    check_nameserver_consistency: bool,
) -> DnssecMonitorResponse {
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
/// reported with every attempt.
pub(crate) async fn query_dnssec(
    domain: &str,
    resolvers: &[SocketAddr],
    timeout: Duration,
    retries: u32,
    check_nameserver_consistency: bool,
) -> DnssecMonitorResponse {
    let mut attempts = Vec::new();
    loop {
        let attempt_number = attempts.len() as u32 + 1;
        let attempted_at = Utc::now();
        let mut response = check_dnssec_with_ns_resolver(
            domain,
            resolvers,
            timeout,
            check_nameserver_consistency,
            &SystemResolver,
        )
        .await;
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
    ran_out_of_time: bool,
}

impl DnssecTimeBudget {
    fn new(per_leg: Duration) -> Self {
        let total = per_leg.saturating_mul(DNSSEC_TOTAL_TIMEOUT_MULTIPLIER);
        Self {
            per_leg,
            deadline: Instant::now() + total,
            ran_out_of_time: false,
        }
    }

    fn next_leg_timeout(&mut self) -> Option<Duration> {
        let now = Instant::now();
        if now >= self.deadline {
            self.ran_out_of_time = true;
            return None;
        }
        Some(
            self.per_leg
                .min(self.deadline.saturating_duration_since(now)),
        )
    }
}

/// Runs a live `DnssecMonitor` check against a set of validating resolvers, bounded by an
/// overall time budget (`timeout * 3`) and including authoritative nameserver consistency checks.
pub async fn check_dnssec(
    domain: &str,
    resolvers: &[SocketAddr],
    timeout: Duration,
) -> DnssecMonitorResponse {
    check_dnssec_with_ns_resolver(domain, resolvers, timeout, true, &SystemResolver).await
}

/// [`check_dnssec`] resolving authoritative nameserver hostnames through `ns_resolver`.
pub(crate) async fn check_dnssec_with_ns_resolver(
    domain: &str,
    resolvers: &[SocketAddr],
    timeout: Duration,
    check_nameserver_consistency_enabled: bool,
    ns_resolver: &dyn HostResolver,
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

    let mut budget = DnssecTimeBudget::new(timeout);

    // Leg 1: DNSKEY from primary resolver.
    let dnskeys: Vec<DnssecKeyRecord> = match budget.next_leg_timeout() {
        Some(leg_timeout) => {
            match query_dns_wire(primary, domain, RRTYPE_DNSKEY, true, false, leg_timeout).await {
                Ok(msg) => msg
                    .answers
                    .iter()
                    .filter(|rr| rr.rtype == RRTYPE_DNSKEY)
                    .filter_map(|rr| parse_dnskey_rdata(&rr.rdata))
                    .collect(),
                Err(_) => Vec::new(),
            }
        }
        None => Vec::new(),
    };

    // Leg 2: Parent DS from primary resolver.
    let ds_records: Vec<DnssecDsRecord> = match budget.next_leg_timeout() {
        Some(leg_timeout) => {
            match query_dns_wire(primary, domain, RRTYPE_DS, true, false, leg_timeout).await {
                Ok(msg) => msg
                    .answers
                    .iter()
                    .filter(|rr| rr.rtype == RRTYPE_DS)
                    .filter_map(|rr| parse_ds_rdata(&rr.rdata))
                    .collect(),
                Err(_) => Vec::new(),
            }
        }
        None => Vec::new(),
    };

    // Leg 3: SOA + DNSSEC from primary resolver to collect RRSIGs (`DnssecMonitorUtil.fetchRrsigs`).
    // Every valid DNS zone has an SOA record even when its apex has no A record (e.g. mail-only
    // or alias-only zones).
    let mut rrsigs: Vec<DnssecRrsigRecord> = match budget.next_leg_timeout() {
        Some(leg_timeout) => match query_dns_wire(
            primary,
            domain,
            DnsRecordType::SOA.wire_code(),
            true,
            false,
            leg_timeout,
        )
        .await
        {
            Ok(msg) => msg
                .answers
                .iter()
                .filter(|rr| rr.rtype == RRTYPE_RRSIG)
                .filter_map(|rr| parse_rrsig_rdata(&rr.rdata))
                .collect(),
            Err(_) => Vec::new(),
        },
        None => Vec::new(),
    };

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
    let nameserver_checks = if check_nameserver_consistency_enabled {
        check_nameserver_consistency(domain, primary, &mut budget, ns_resolver).await
    } else {
        Vec::new()
    };

    let elapsed_ms = start.elapsed().as_secs_f64() * 1000.0;
    let all_resolvers_failed =
        !resolver_checks.is_empty() && resolver_checks.iter().all(|c| c.error.is_some());
    let mut resp = evaluate_dnssec_with_options(
        domain,
        dnskeys,
        ds_records,
        rrsigs,
        resolver_checks,
        nameserver_checks,
        elapsed_ms,
        Utc::now(),
        check_nameserver_consistency_enabled,
    );
    if budget.ran_out_of_time
        && resp.dnskeys.is_empty()
        && resp.parent_ds_records.is_empty()
        && (resp.resolver_checks.is_empty() || all_resolvers_failed)
    {
        resp.is_online = false;
        resp.is_timeout = Some(true);
        resp.failure_cause = format!(
            "DNSSEC check timed out after {}ms.",
            timeout
                .saturating_mul(DNSSEC_TOTAL_TIMEOUT_MULTIPLIER)
                .as_millis()
        );
    }
    resp
}

async fn check_nameserver_consistency(
    domain: &str,
    primary: SocketAddr,
    budget: &mut DnssecTimeBudget,
    ns_resolver: &dyn HostResolver,
) -> Vec<DnssecNameserverCheck> {
    let Some(enum_timeout) = budget.next_leg_timeout() else {
        return Vec::new();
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
        Err(_) => return Vec::new(),
    };

    let mut checks = Vec::with_capacity(ns_list.len());
    for ns in ns_list {
        let Some(leg_timeout) = budget.next_leg_timeout() else {
            break;
        };
        let ns_addr = if let Ok(sa) = ns.parse::<SocketAddr>() {
            Ok(sa)
        } else if let Ok(ip) = ns.parse::<IpAddr>() {
            Ok(SocketAddr::new(ip, DNS_PORT))
        } else {
            match tokio::time::timeout(leg_timeout, ns_resolver.lookup(&ns, DNS_PORT)).await {
                Ok(Ok(addrs)) => addrs
                    .into_iter()
                    .next()
                    .ok_or_else(|| format!("DNS returned no addresses for nameserver {ns}")),
                Ok(Err(e)) => Err(e.to_string()),
                Err(_) => Err(format!("resolving nameserver {ns} timed out")),
            }
        };

        let ns_addr = match ns_addr {
            Ok(addr) => addr,
            Err(error) => {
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
    checks
}

// ---------------------------------------------------------------------------
// DomainMonitor (RDAP JSON parser + WHOIS text parser + live clients)
// ---------------------------------------------------------------------------

/// Normalizes a domain name (`DomainName.ts`): trims, lowercases, strips any pasted
/// scheme/path/query/fragment/credentials/port/trailing dots, and converts Unicode IDN
/// labels to ASCII punycode (A-labels).
pub fn normalize_domain(raw: &str) -> String {
    let mut s = raw.trim().to_lowercase();
    // Strip a scheme (`^[a-z][a-z0-9+.-]*://`), if pasted along with the name.
    if let Some((scheme, rest)) = s.split_once("://") {
        let mut chars = scheme.chars();
        if chars.next().is_some_and(|c| c.is_ascii_alphabetic())
            && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-'))
        {
            s = rest.to_string();
        }
    }
    // Path, query, and fragment go first (an `@` can appear in a path).
    for sep in ['/', '?', '#'] {
        if let Some((before, _)) = s.split_once(sep) {
            s = before.to_string();
        }
    }
    // Strip credentials (`user:pass@host`).
    if let Some((_, after)) = s.rsplit_once('@') {
        s = after.to_string();
    }
    // Strip port (`host:443`).
    if let Some((host, _)) = s.split_once(':') {
        s = host.to_string();
    }
    let trimmed = s.trim_end_matches('.');
    if trimmed.is_empty() {
        return String::new();
    }
    // Convert IDN U-labels ("münchen.de") to A-labels ("xn--mnchen-3ya.de").
    if !trimmed.is_ascii() {
        if let Ok(url::Host::Domain(ascii)) = url::Host::parse(trimmed) {
            return ascii.trim_end_matches('.').to_ascii_lowercase();
        }
    }
    trimmed.to_string()
}

/// Validates a domain name has at least two RFC 1035 labels and a non-numeric TLD
/// (`DomainName.ts`).
pub fn is_valid_domain(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let valid_labels = labels.iter().all(|l| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
    });
    if !valid_labels {
        return false;
    }
    // The last label (TLD) is never all-numeric (that would be an IPv4 address).
    let tld = labels.last().copied().unwrap_or_default();
    !tld.bytes().all(|b| b.is_ascii_digit())
}

/// Returns longest-first trailing-label candidates for RFC 9224 IANA RDAP bootstrap lookup
/// (`"a.b.example.com"` -> `["a.b.example.com", "b.example.com", "example.com", "com"]`).
pub fn domain_suffix_candidates(domain: &str) -> Vec<String> {
    let labels: Vec<&str> = domain.split('.').filter(|l| !l.is_empty()).collect();
    (0..labels.len()).map(|i| labels[i..].join(".")).collect()
}

/// Spelled-out EPP and ccTLD statuses matched longest-first (`DomainRecord.ts`).
const SPELLED_OUT_STATUS_PHRASES: &[&str] = &[
    "sponsoring registrar change forbidden",
    "client transfer prohibited",
    "server transfer prohibited",
    "client delete prohibited",
    "server delete prohibited",
    "client update prohibited",
    "server update prohibited",
    "client renew prohibited",
    "server renew prohibited",
    "redemption period",
    "auto renew period",
    "paid and in zone",
    "delete candidate",
    "transfer period",
    "pending transfer",
    "pending restore",
    "pending delete",
    "pending create",
    "pending update",
    "no object found",
    "pending renew",
    "not delegated",
    "renew period",
    "client hold",
    "server hold",
    "add period",
    "in transit",
    "associated",
    "inactive",
    "outzone",
    "expired",
    "connect",
    "active",
    "free",
    "ok",
];

/// Statuses that mean "there is no registration here" (`DomainRecord.ts`).
const NOT_REGISTERED_STATUSES: &[&str] = &[
    "free",
    "available",
    "notregistered",
    "noobjectfound",
    "nomatch",
    "notfound",
    "nonexistent",
];

/// Strips any `http://...` or `https://...` URL tokens from a WHOIS/RDAP status string.
fn strip_http_urls(input: &str) -> String {
    input
        .split_whitespace()
        .filter(|tok| {
            let lower = tok.to_ascii_lowercase();
            !lower.starts_with("http://") && !lower.starts_with("https://")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Normalizes an RDAP/WHOIS domain status into EPP camelCase (`DomainRecord.ts:normalizeDomainStatus`):
/// `"client transfer prohibited"` -> `"clientTransferProhibited"`,
/// `"clientDeleteProhibited https://icann.org/epp#clientDeleteProhibited"` -> `"clientDeleteProhibited"`.
pub fn normalize_domain_status(value: &str) -> String {
    let without_url = strip_http_urls(value);
    let trimmed = without_url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if !trimmed.chars().any(char::is_whitespace) {
        return trimmed.to_string();
    }
    let mut out = String::new();
    for (idx, word) in trimmed.split_whitespace().enumerate() {
        let lower = word.to_ascii_lowercase();
        if idx == 0 {
            out.push_str(&lower);
        } else {
            let mut chars = lower.chars();
            if let Some(first) = chars.next() {
                out.push(first.to_ascii_uppercase());
                out.push_str(chars.as_str());
            }
        }
    }
    out
}

fn split_whois_status_piece(piece: &str) -> Vec<String> {
    let mut remaining: String = piece.split_whitespace().collect::<Vec<_>>().join(" ");
    if remaining.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    loop {
        let lower = remaining.to_ascii_lowercase();
        let mut matched = false;
        for &phrase in SPELLED_OUT_STATUS_PHRASES {
            if lower == phrase
                || (lower.starts_with(phrase) && lower.as_bytes().get(phrase.len()) == Some(&b' '))
            {
                found.push(remaining[..phrase.len()].to_string());
                remaining = remaining[phrase.len()..].trim().to_string();
                matched = true;
                break;
            }
        }
        if !matched || remaining.is_empty() {
            break;
        }
    }
    if remaining.is_empty() {
        return found;
    }
    let tokens: Vec<&str> = remaining.split(' ').collect();
    let is_spelled_out = tokens.len() > 1
        && tokens
            .iter()
            .all(|tok| !tok.is_empty() && tok.bytes().all(|b| b.is_ascii_lowercase()));
    if is_spelled_out {
        found.push(remaining);
    } else {
        found.extend(tokens.into_iter().map(ToString::to_string));
    }
    found
}

/// Parses a WHOIS `Domain Status:` / `Status:` / `State:` value into normalized EPP status names.
fn parse_whois_domain_status_line(value: &str) -> Vec<String> {
    let mut out = Vec::new();
    for segment in value.split(['\n', ',', ';']) {
        // Split at EPP URLs and parentheses/brackets (`".ee: ok (paid and in zone)"`).
        let mut pieces = Vec::new();
        let mut current = String::new();
        for tok in segment.split_whitespace() {
            let lower = tok.to_ascii_lowercase();
            if lower.starts_with("http://") || lower.starts_with("https://") {
                if !current.trim().is_empty() {
                    pieces.push(std::mem::take(&mut current));
                }
                continue;
            }
            for ch in tok.chars() {
                if matches!(ch, '(' | ')' | '[' | ']') {
                    if !current.trim().is_empty() {
                        pieces.push(std::mem::take(&mut current));
                    }
                } else {
                    current.push(ch);
                }
            }
            current.push(' ');
        }
        if !current.trim().is_empty() {
            pieces.push(current);
        }
        for piece in pieces {
            for phrase in split_whois_status_piece(&piece) {
                let norm = normalize_domain_status(&phrase);
                if !norm.is_empty() && !out.contains(&norm) {
                    out.push(norm);
                }
            }
        }
    }
    out
}

fn month_name_to_number(s: &str) -> Option<u32> {
    match s.to_ascii_lowercase().as_str() {
        "jan" | "january" => Some(1),
        "feb" | "february" => Some(2),
        "mar" | "march" => Some(3),
        "apr" | "april" => Some(4),
        "may" => Some(5),
        "jun" | "june" => Some(6),
        "jul" | "july" => Some(7),
        "aug" | "august" => Some(8),
        "sep" | "sept" | "september" => Some(9),
        "oct" | "october" => Some(10),
        "nov" | "november" => Some(11),
        "dec" | "december" => Some(12),
        _ => None,
    }
}

fn parse_hms(s: &str) -> Option<NaiveTime> {
    let clean = s
        .trim()
        .trim_end_matches('Z')
        .trim_end_matches('z')
        .trim_end_matches(" UTC")
        .trim_end_matches(" utc")
        .trim_end_matches(" GMT")
        .trim_end_matches(" gmt")
        .trim();
    let main = clean.split('.').next().unwrap_or(clean);
    let mut parts = main.split(':');
    let h: u32 = parts.next()?.parse().ok()?;
    let m: u32 = parts.next()?.parse().ok()?;
    let sec: u32 = match parts.next() {
        Some(sv) => sv.parse().ok()?,
        None => 0,
    };
    if parts.next().is_some() {
        return None;
    }
    NaiveTime::from_hms_opt(h, m, sec)
}

fn format_utc_iso(dt: DateTime<Utc>) -> String {
    dt.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// Normalizes RDAP and WHOIS registry date strings into ISO 8601 UTC (`DomainRecord.ts:normalizeDate`).
/// Returns `None` when unparseable so invalid strings are dropped rather than poisoning expiry criteria.
pub fn normalize_domain_date(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    // Strip trailing record id (`"19960424 #7137"` from registro.br).
    let cleaned = match trimmed.rfind(" #") {
        Some(idx) if !trimmed[idx + 2..].contains(char::is_whitespace) => trimmed[..idx].trim(),
        _ => trimmed,
    };
    if cleaned.is_empty() {
        return None;
    }

    // 1. Standard RFC 3339 (covers RDAP and most modern gTLD WHOIS).
    if let Ok(dt) = DateTime::parse_from_rfc3339(cleaned) {
        return Some(format_utc_iso(dt.with_timezone(&Utc)));
    }
    // 2. RFC 2822 (e.g. `"Mon, 14 Feb 2027 00:00:00 GMT"`).
    if let Ok(dt) = DateTime::parse_from_rfc2822(cleaned) {
        return Some(format_utc_iso(dt.with_timezone(&Utc)));
    }
    // 3. Space-separated ISO-ish dates with optional timezone (`"2027-02-14 12:30:00 UTC"`, `"2027-02-14 12:30:00+0000"`).
    for fmt in [
        "%Y-%m-%d %H:%M:%S %z",
        "%Y-%m-%d %H:%M:%S%z",
        "%Y-%m-%dT%H:%M:%S%z",
        "%Y-%m-%d %H:%M:%S%.f%z",
        "%Y-%m-%dT%H:%M:%S%.f%z",
    ] {
        if let Ok(dt) = DateTime::parse_from_str(cleaned, fmt) {
            return Some(format_utc_iso(dt.with_timezone(&Utc)));
        }
    }
    // Strip trailing ` UTC` / ` GMT` / ` Z` / `Z` for naive UTC formats.
    let without_tz = cleaned
        .strip_suffix(" UTC")
        .or_else(|| cleaned.strip_suffix(" utc"))
        .or_else(|| cleaned.strip_suffix(" GMT"))
        .or_else(|| cleaned.strip_suffix(" gmt"))
        .or_else(|| cleaned.strip_suffix(" Z"))
        .or_else(|| cleaned.strip_suffix('Z'))
        .or_else(|| cleaned.strip_suffix('z'))
        .unwrap_or(cleaned)
        .trim();

    for fmt in [
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%d %H:%M",
        "%Y.%m.%d %H:%M:%S",
        "%Y/%m/%d %H:%M:%S",
        "%d-%b-%Y %H:%M:%S",
        "%d-%B-%Y %H:%M:%S",
        "%d %b %Y %H:%M:%S",
        "%b %d %H:%M:%S %Y",
        "%a %b %d %H:%M:%S %Y",
    ] {
        if let Ok(ndt) = NaiveDateTime::parse_from_str(without_tz, fmt) {
            return Some(format_utc_iso(ndt.and_utc()));
        }
    }

    for fmt in [
        "%Y-%m-%d", "%Y.%m.%d", "%Y/%m/%d", "%d-%b-%Y", "%d-%B-%Y", "%d %b %Y", "%b %d %Y",
    ] {
        if let Ok(nd) = NaiveDate::parse_from_str(without_tz, fmt) {
            if let Some(ndt) = nd.and_hms_opt(0, 0, 0) {
                return Some(format_utc_iso(ndt.and_utc()));
            }
        }
    }

    // 4. Compact YYYYMMDD (`19960424`, registro.br).
    if without_tz.len() == 8 && without_tz.bytes().all(|b| b.is_ascii_digit()) {
        let y: i32 = without_tz[0..4].parse().ok()?;
        let m: u32 = without_tz[4..6].parse().ok()?;
        let d: u32 = without_tz[6..8].parse().ok()?;
        let nd = NaiveDate::from_ymd_opt(y, m, d)?;
        let ndt = nd.and_hms_opt(0, 0, 0)?;
        return Some(format_utc_iso(ndt.and_utc()));
    }

    // 5. Day-first with 4-digit year (`16-11-2035`, `31.8.2027 00:00:00`, `14/02/2027 12:30`).
    let (date_part, time_part) = match without_tz.split_once([' ', 'T']) {
        Some((dp, tp)) => (dp.trim(), Some(tp.trim())),
        None => (without_tz, None),
    };
    for sep in ['-', '.', '/'] {
        let parts: Vec<&str> = date_part.split(sep).collect();
        if parts.len() == 3 && parts[2].len() == 4 && parts[2].bytes().all(|b| b.is_ascii_digit()) {
            let day: u32 = parts[0].parse().ok()?;
            let month: u32 = parts[1]
                .parse()
                .ok()
                .or_else(|| month_name_to_number(parts[1]))?;
            let year: i32 = parts[2].parse().ok()?;
            let nd = NaiveDate::from_ymd_opt(year, month, day)?;
            let time = match time_part {
                Some(tp) if !tp.is_empty() => parse_hms(tp)?,
                _ => NaiveTime::from_hms_opt(0, 0, 0)?,
            };
            return Some(format_utc_iso(NaiveDateTime::new(nd, time).and_utc()));
        }
    }

    None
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
                .and_then(normalize_domain_date);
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
            let mut out = Vec::new();
            for ns in arr {
                if let Some(host) = ns.get("ldhName").and_then(Value::as_str) {
                    let norm = normalize_domain(host);
                    if !norm.is_empty() && !looks_like_ip_glue(&norm) && !out.contains(&norm) {
                        out.push(norm);
                    }
                }
            }
            out
        })
        .unwrap_or_default();

    let domain_status: Vec<String> = rdap
        .get("status")
        .and_then(Value::as_array)
        .map(|arr| {
            let mut out = Vec::new();
            for s in arr.iter().filter_map(Value::as_str) {
                let norm = normalize_domain_status(s);
                if !norm.is_empty() && !out.contains(&norm) {
                    out.push(norm);
                }
            }
            out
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

fn looks_like_ip_glue(value: &str) -> bool {
    value.contains(':')
        || (!value.is_empty() && value.bytes().all(|b| b.is_ascii_digit() || b == b'.'))
}

/// Parses plain-text WHOIS output into `DomainMonitorResponse` (`WhoisLookup.ts` + `DomainRecord.ts`).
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
        let key = raw_key
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_ascii_lowercase();
        let val = raw_val.trim();
        if val.is_empty() {
            continue;
        }
        match key.as_str() {
            "registrar" | "registrar name" | "sponsoring registrar" if registrar.is_none() => {
                registrar = Some(val.to_string());
            }
            "registrar url" | "referral url" if registrar_url.is_none() => {
                registrar_url = Some(val.to_string());
            }
            "creation date"
            | "created date"
            | "created"
            | "created on"
            | "registered"
            | "registration time"
            | "domain registration date"
                if created_date.is_none() =>
            {
                created_date = normalize_domain_date(val);
            }
            "updated date" | "last updated" | "last modified" | "changed"
                if updated_date.is_none() =>
            {
                updated_date = normalize_domain_date(val);
            }
            "registrar registration expiration date"
            | "registry expiry date"
            | "expiration date"
            | "expires date"
            | "expires"
            | "expires on"
            | "expiry date"
            | "expiration time"
            | "paid-till"
            | "renewal date"
            | "valid until"
                if expires_date.is_none() =>
            {
                expires_date = normalize_domain_date(val);
            }
            "name server" | "name servers" | "nameservers" | "nserver" => {
                for tok in val.split(|c: char| c.is_whitespace() || c == ',') {
                    let ns = normalize_domain(tok);
                    if !ns.is_empty() && !looks_like_ip_glue(&ns) && !name_servers.contains(&ns) {
                        name_servers.push(ns);
                    }
                }
            }
            "dnssec" if dnssec.is_none() => dnssec = Some(val.to_string()),
            "domain status" | "status" | "state" => {
                for code in parse_whois_domain_status_line(val) {
                    if !domain_status.contains(&code) {
                        domain_status.push(code);
                    }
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

/// Parses an RFC 9224 IANA RDAP DNS bootstrap document (`RdapBootstrap.ts`) into a suffix ->
/// ordered base-URL map (HTTPS URLs preferred over HTTP, all normalized with trailing `/`).
pub fn parse_rdap_bootstrap_document(json: &Value) -> BTreeMap<String, Vec<String>> {
    let mut registry: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let Some(services) = json.get("services").and_then(Value::as_array) else {
        return registry;
    };
    for service in services {
        let Some(pair) = service.as_array() else {
            continue;
        };
        let (Some(suffixes), Some(urls)) = (
            pair.first().and_then(Value::as_array),
            pair.get(1).and_then(Value::as_array),
        ) else {
            continue;
        };
        let mut https_urls = Vec::new();
        let mut http_urls = Vec::new();
        for url_val in urls {
            let Some(raw_url) = url_val.as_str() else {
                continue;
            };
            let trimmed = raw_url.trim();
            if trimmed.is_empty() {
                continue;
            }
            let with_slash = if trimmed.ends_with('/') {
                trimmed.to_string()
            } else {
                format!("{trimmed}/")
            };
            let lower = with_slash.to_ascii_lowercase();
            if lower.starts_with("https://") {
                https_urls.push(with_slash);
            } else if lower.starts_with("http://") {
                http_urls.push(with_slash);
            }
        }
        https_urls.extend(http_urls);
        if https_urls.is_empty() {
            continue;
        }
        for suffix_val in suffixes {
            let Some(raw_suffix) = suffix_val.as_str() else {
                continue;
            };
            let key = raw_suffix.trim().trim_matches('.').to_ascii_lowercase();
            if key.is_empty() {
                continue;
            }
            registry
                .entry(key)
                .or_default()
                .extend(https_urls.iter().cloned());
        }
    }
    registry
}

#[derive(Default)]
struct RdapBootstrapCacheEntry {
    registry: Option<BTreeMap<String, Vec<String>>>,
    cached_at: Option<Instant>,
    last_failed_at: Option<Instant>,
}

fn rdap_bootstrap_cache() -> &'static Mutex<HashMap<String, RdapBootstrapCacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<String, RdapBootstrapCacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

struct RdapBootstrapResult {
    is_registry_available: bool,
    service_urls: Vec<String>,
}

async fn resolve_rdap_service_urls(
    domain_name: &str,
    bootstrap_url: &str,
    timeout: Duration,
    trusted_cas: &TrustedCas,
    proxy: &ProbeProxy,
) -> RdapBootstrapResult {
    let now = Instant::now();
    {
        let cache = rdap_bootstrap_cache().lock();
        if let Some(entry) = cache.get(bootstrap_url) {
            if let (Some(reg), Some(at)) = (&entry.registry, entry.cached_at) {
                if now.saturating_duration_since(at) < RDAP_BOOTSTRAP_CACHE_TTL {
                    return lookup_in_bootstrap_registry(reg, domain_name);
                }
            }
            if let Some(failed_at) = entry.last_failed_at {
                if now.saturating_duration_since(failed_at) < RDAP_BOOTSTRAP_FAILURE_TTL {
                    return match &entry.registry {
                        Some(stale) => lookup_in_bootstrap_registry(stale, domain_name),
                        None => RdapBootstrapResult {
                            is_registry_available: false,
                            service_urls: Vec::new(),
                        },
                    };
                }
            }
        }
    }

    let fetch_timeout = timeout.max(RDAP_BOOTSTRAP_FETCH_TIMEOUT);
    let loaded = async {
        let resp = send_rdap_request(bootstrap_url, fetch_timeout, trusted_cas, proxy)
            .await
            .ok()?;
        if !resp.status().is_success() {
            return None;
        }
        let json: Value = resp.json().await.ok()?;
        let reg = parse_rdap_bootstrap_document(&json);
        (!reg.is_empty()).then_some(reg)
    }
    .await;

    let mut cache = rdap_bootstrap_cache().lock();
    let entry = cache.entry(bootstrap_url.to_string()).or_default();
    match loaded {
        Some(reg) => {
            let result = lookup_in_bootstrap_registry(&reg, domain_name);
            entry.registry = Some(reg);
            entry.cached_at = Some(Instant::now());
            entry.last_failed_at = None;
            result
        }
        None => {
            entry.last_failed_at = Some(Instant::now());
            match &entry.registry {
                Some(stale) => lookup_in_bootstrap_registry(stale, domain_name),
                None => RdapBootstrapResult {
                    is_registry_available: false,
                    service_urls: Vec::new(),
                },
            }
        }
    }
}

fn lookup_in_bootstrap_registry(
    registry: &BTreeMap<String, Vec<String>>,
    domain_name: &str,
) -> RdapBootstrapResult {
    let lower = domain_name.to_ascii_lowercase();
    for candidate in domain_suffix_candidates(&lower) {
        if let Some(urls) = registry.get(&candidate) {
            if !urls.is_empty() {
                return RdapBootstrapResult {
                    is_registry_available: true,
                    service_urls: urls.clone(),
                };
            }
        }
    }
    RdapBootstrapResult {
        is_registry_available: true,
        service_urls: Vec::new(),
    }
}

/// Why a domain's registration could not be read (`DomainLookupError`): what happened,
/// whether it ran out of time, and whether it may be the probe's network's doing (a registry
/// that answered the domain does not exist has shown the network works).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct DomainLookupFailure {
    /// The failure cause.
    pub message: String,
    /// Whether the lookup ran out of time.
    pub is_timeout: bool,
    /// Whether the failure may be transient, the probe's network's included.
    pub is_retryable: bool,
}

impl DomainLookupFailure {
    /// A transient failure: `error` failing the request or reading its answer.
    fn transient(message: String, error: &reqwest::Error) -> Self {
        Self {
            message,
            is_timeout: error.is_timeout(),
            is_retryable: true,
        }
    }
}

/// Fetches a domain record from an RDAP endpoint URL (e.g. `https://rdap.verisign.com/com/v1/domain/example.com`).
pub async fn query_rdap_url(
    domain_name: &str,
    rdap_url: &str,
    timeout: Duration,
    trusted_cas: &TrustedCas,
    proxy: &ProbeProxy,
) -> Result<DomainMonitorResponse, DomainLookupFailure> {
    let start = Instant::now();
    let resp = send_rdap_request(rdap_url, timeout, trusted_cas, proxy)
        .await
        .map_err(|e| DomainLookupFailure::transient(format!("RDAP request failed: {e}"), &e))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(DomainLookupFailure {
            message: format!("RDAP returned HTTP {status}"),
            is_timeout: false,
            // The registry answered that the domain is not registered.
            is_retryable: status != http::StatusCode::NOT_FOUND,
        });
    }
    let json: Value = resp
        .json()
        .await
        .map_err(|e| DomainLookupFailure::transient(format!("RDAP invalid JSON: {e}"), &e))?;
    Ok(parse_rdap_json(
        domain_name,
        &json,
        start.elapsed().as_secs_f64() * 1000.0,
    ))
}

/// Looks `domain_name` up according to `lookup_method` (`Auto`: IANA RDAP bootstrap ->
/// registry RDAP with WHOIS fallback when TLD has no RDAP or RDAP fails transiently;
/// `Rdap`: RDAP only; `Whois`: WHOIS only), matching `DomainMonitorUtil.query` in
/// `packages/Probe/Utils/Monitors/MonitorTypes/DomainMonitor.ts`.
pub(crate) async fn lookup_domain(
    domain_name: &str,
    rdap_url_override: Option<&str>,
    timeout: Duration,
    retries: u32,
    lookup_method: DomainLookupMethod,
    online_check: Option<&OnlineCheck>,
    egress: RdapEgress<'_>,
) -> Option<DomainMonitorResponse> {
    let mut attempts = Vec::new();
    loop {
        let attempt_number = attempts.len() as u32 + 1;
        let attempted_at = Utc::now();
        let started = Instant::now();
        let result = lookup_domain_once(
            domain_name,
            rdap_url_override,
            timeout,
            lookup_method,
            egress,
        )
        .await;
        let response_time_in_ms = started.elapsed().as_secs_f64() * 1000.0;
        let failure = match result {
            Ok(mut record) => {
                attempts.push(ProbeAttempt {
                    attempt_number,
                    attempted_at,
                    response_received_at: Utc::now(),
                    response_time_in_ms: Some(response_time_in_ms),
                    response_code: None,
                    is_online: true,
                    failure_cause: None,
                });
                record.total_attempts = Some(attempt_number);
                record.probe_attempts = Some(attempts);
                return Some(record);
            }
            Err(failure) => failure,
        };
        attempts.push(ProbeAttempt {
            attempt_number,
            attempted_at,
            response_received_at: Utc::now(),
            response_time_in_ms: Some(response_time_in_ms),
            response_code: None,
            is_online: false,
            failure_cause: Some(failure.message.clone()),
        });
        if failure.is_retryable && can_retry(attempt_number, retries) {
            tokio::time::sleep(RETRY_PAUSE).await;
            continue;
        }
        if let Some(online_check) = online_check.filter(|_| failure.is_retryable) {
            if !online_check.can_probe_website_monitors().await {
                return None;
            }
        }
        return Some(DomainMonitorResponse {
            is_online: false,
            response_time_in_ms,
            failure_cause: if failure.is_timeout {
                probe_timeout_failure_cause(attempt_number)
            } else {
                failure.message
            },
            domain_name: domain_name.to_string(),
            registrar: None,
            registrar_url: None,
            created_date: None,
            updated_date: None,
            expires_date: None,
            name_servers: None,
            dnssec: None,
            domain_status: None,
            is_timeout: Some(failure.is_timeout),
            probe_attempts: Some(attempts),
            total_attempts: Some(attempt_number),
            lookup_method: Some(lookup_method),
        });
    }
}

/// Outcome of the RDAP half of a domain lookup, distinguishing TLD-unsupported (falls back to
/// WHOIS in `Auto`, fails permanently in `Rdap`) from authoritative 404 not-registered and
/// transient failures.
enum RdapLookupOutcome {
    Found(Box<DomainMonitorResponse>),
    AuthoritativeNotFound(DomainLookupFailure),
    UnsupportedTld(DomainLookupFailure),
    TransientError(DomainLookupFailure),
}

async fn query_rdap_for_domain(
    domain_name: &str,
    rdap_url_override: Option<&str>,
    timeout: Duration,
    egress: RdapEgress<'_>,
) -> RdapLookupOutcome {
    if let Some(url) = rdap_url_override {
        return match query_rdap_url(domain_name, url, timeout, egress.trusted_cas, egress.proxy)
            .await
        {
            Ok(rec) => RdapLookupOutcome::Found(Box::new(rec)),
            Err(err) if !err.is_retryable => RdapLookupOutcome::AuthoritativeNotFound(err),
            Err(err) => RdapLookupOutcome::TransientError(err),
        };
    }

    let bootstrap_url = egress.rdap_bootstrap_url.unwrap_or(IANA_RDAP_BOOTSTRAP_URL);
    let bootstrap = resolve_rdap_service_urls(
        domain_name,
        bootstrap_url,
        timeout,
        egress.trusted_cas,
        egress.proxy,
    )
    .await;

    if !bootstrap.is_registry_available {
        return RdapLookupOutcome::TransientError(DomainLookupFailure {
            message: format!("Could not reach the IANA RDAP bootstrap registry ({bootstrap_url})."),
            is_timeout: false,
            is_retryable: true,
        });
    }

    if bootstrap.service_urls.is_empty() {
        let tld = domain_name.rsplit('.').next().unwrap_or(domain_name);
        return RdapLookupOutcome::UnsupportedTld(DomainLookupFailure {
            message: format!(
                "The .{tld} registry does not publish an RDAP service. Switch this monitor's lookup method to Auto or WHOIS."
            ),
            is_timeout: false,
            is_retryable: false,
        });
    }

    let mut last_err = DomainLookupFailure {
        message: format!("No RDAP server answered for {domain_name}."),
        is_timeout: false,
        is_retryable: true,
    };
    for base in &bootstrap.service_urls {
        let url = format!("{base}domain/{domain_name}");
        match query_rdap_url(domain_name, &url, timeout, egress.trusted_cas, egress.proxy).await {
            Ok(rec) => return RdapLookupOutcome::Found(Box::new(rec)),
            Err(err) if !err.is_retryable => return RdapLookupOutcome::AuthoritativeNotFound(err),
            Err(err) => last_err = err,
        }
    }
    RdapLookupOutcome::TransientError(last_err)
}

async fn lookup_domain_once(
    domain_name: &str,
    rdap_url_override: Option<&str>,
    timeout: Duration,
    lookup_method: DomainLookupMethod,
    egress: RdapEgress<'_>,
) -> Result<DomainMonitorResponse, DomainLookupFailure> {
    match lookup_method {
        DomainLookupMethod::Rdap => {
            match query_rdap_for_domain(domain_name, rdap_url_override, timeout, egress).await {
                RdapLookupOutcome::Found(record) => Ok(*record),
                RdapLookupOutcome::AuthoritativeNotFound(err)
                | RdapLookupOutcome::UnsupportedTld(err)
                | RdapLookupOutcome::TransientError(err) => Err(err),
            }
        }
        DomainLookupMethod::Whois => {
            let server = egress.whois_server.unwrap_or(DEFAULT_WHOIS_SERVER);
            query_whois_with_referrals(domain_name, server, timeout).await
        }
        DomainLookupMethod::Auto => {
            match query_rdap_for_domain(domain_name, rdap_url_override, timeout, egress).await {
                RdapLookupOutcome::Found(record) => Ok(*record),
                // Authoritative RDAP 404 (domain not registered) does NOT fall back to WHOIS.
                RdapLookupOutcome::AuthoritativeNotFound(err) => Err(err),
                // TLD publishes no RDAP service (e.g. .io, .co, .de): WHOIS is the authoritative lookup.
                RdapLookupOutcome::UnsupportedTld(rdap_err) => {
                    let Some(whois_server) = egress.whois_server else {
                        return Err(rdap_err);
                    };
                    query_whois_with_referrals(domain_name, whois_server, timeout).await
                }
                RdapLookupOutcome::TransientError(rdap_err) => {
                    let Some(whois_server) = egress.whois_server else {
                        return Err(rdap_err);
                    };
                    match query_whois_with_referrals(domain_name, whois_server, timeout).await {
                        Ok(record) => Ok(record),
                        Err(whois_err) => Err(DomainLookupFailure {
                            message: format!(
                                "Could not read registration data for {domain_name}. RDAP: {} WHOIS: {}",
                                rdap_err.message, whois_err.message
                            ),
                            is_timeout: rdap_err.is_timeout && whois_err.is_timeout,
                            is_retryable: rdap_err.is_retryable || whois_err.is_retryable,
                        }),
                    }
                }
            }
        }
    }
}

/// How a Domain check's RDAP and WHOIS requests go out: trusting `trusted_cas` beside the
/// public certificate authorities, through `proxy`, bootstrapping RDAP via `rdap_bootstrap_url`
/// (defaulting to IANA's RFC 9224 registry), and falling back to `whois_server`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct RdapEgress<'a> {
    pub(crate) trusted_cas: &'a TrustedCas,
    pub(crate) proxy: &'a ProbeProxy,
    pub(crate) whois_server: Option<&'a str>,
    pub(crate) rdap_bootstrap_url: Option<&'a str>,
}

/// Issues the RDAP `GET` (a client that cannot be built fails like the request itself),
/// trusting `trusted_cas` beside the public certificate authorities and going through
/// `proxy`, as the Node probe's went.
async fn send_rdap_request(
    rdap_url: &str,
    timeout: Duration,
    trusted_cas: &TrustedCas,
    proxy: &ProbeProxy,
) -> reqwest::Result<reqwest::Response> {
    proxy
        .for_checks(trusted_cas.trusted_by(Client::builder()))
        .timeout(timeout)
        .build()?
        .get(rdap_url)
        .header(
            http::header::ACCEPT,
            "application/rdap+json, application/json",
        )
        .send()
        .await
}

/// Largest WHOIS response read; anything after it is ignored.
const WHOIS_MAX_RESPONSE_BYTES: usize = 256 * 1024;

/// Maps an I/O error of WHOIS exchange `step` (`connect`, `write`, `read`) to a failure cause.
fn whois_io_error(step: &'static str) -> impl FnOnce(std::io::Error) -> String {
    move |e| format!("WHOIS {step} failed: {e}")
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
        .map_err(whois_io_error("connect"))?;

    let query = format!("{}\r\n", normalize_domain(domain_name));
    stream
        .write_all(query.as_bytes())
        .await
        .map_err(whois_io_error("write"))?;

    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        match tokio::time::timeout_at(deadline, stream.read(&mut chunk)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => {
                raw.extend_from_slice(&chunk[..n]);
                if raw.len() >= WHOIS_MAX_RESPONSE_BYTES {
                    break;
                }
            }
            Ok(Err(e)) => return Err(whois_io_error("read")(e)),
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

/// Sends a single raw WHOIS TCP query and returns the UTF-8 response text.
async fn query_whois_raw(
    domain_name: &str,
    server: SocketAddr,
    timeout: Duration,
) -> Result<String, DomainLookupFailure> {
    let mut stream = tokio::time::timeout(timeout, TcpStream::connect(server))
        .await
        .map_err(|_| DomainLookupFailure {
            message: format!("WHOIS connect to {server} timed out"),
            is_timeout: true,
            is_retryable: true,
        })?
        .map_err(|e| DomainLookupFailure {
            message: whois_io_error("connect")(e),
            is_timeout: false,
            is_retryable: true,
        })?;

    let query = format!("{}\r\n", normalize_domain(domain_name));
    stream
        .write_all(query.as_bytes())
        .await
        .map_err(|e| DomainLookupFailure {
            message: whois_io_error("write")(e),
            is_timeout: false,
            is_retryable: true,
        })?;

    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        match tokio::time::timeout_at(deadline, stream.read(&mut chunk)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(n)) => {
                raw.extend_from_slice(&chunk[..n]);
                if raw.len() >= WHOIS_MAX_RESPONSE_BYTES {
                    break;
                }
            }
            Ok(Err(e)) => {
                return Err(DomainLookupFailure {
                    message: whois_io_error("read")(e),
                    is_timeout: false,
                    is_retryable: true,
                });
            }
            Err(_) => {
                return Err(DomainLookupFailure {
                    message: "WHOIS read timed out".to_string(),
                    is_timeout: true,
                    is_retryable: true,
                });
            }
        }
    }
    Ok(String::from_utf8_lossy(&raw).into_owned())
}

/// Resolves a WHOIS server specifier (`"host:port"`, `"[::1]:43"`, or bare `"whois.iana.org"`).
async fn resolve_whois_server(
    spec: &str,
    timeout: Duration,
) -> Result<SocketAddr, DomainLookupFailure> {
    let trimmed = spec.trim();
    if let Ok(sa) = trimmed.parse::<SocketAddr>() {
        return Ok(sa);
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Ok(SocketAddr::new(ip, 43));
    }
    let host_port = if trimmed.contains(':') {
        trimmed.to_string()
    } else {
        format!("{trimmed}:43")
    };
    let addrs = tokio::time::timeout(timeout, tokio::net::lookup_host(host_port))
        .await
        .map_err(|_| DomainLookupFailure {
            message: format!("WHOIS DNS lookup for {trimmed} timed out"),
            is_timeout: true,
            is_retryable: true,
        })?
        .map_err(|e| DomainLookupFailure {
            message: format!("WHOIS DNS lookup for {trimmed} failed: {e}"),
            is_timeout: false,
            is_retryable: true,
        })?;
    addrs.into_iter().next().ok_or_else(|| DomainLookupFailure {
        message: format!("WHOIS DNS lookup for {trimmed} returned no addresses"),
        is_timeout: false,
        is_retryable: true,
    })
}

/// Extracts a WHOIS referral server (`refer:`, `whois:`, `registrar whois server:`).
fn extract_whois_referral(text: &str) -> Option<String> {
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('%') || trimmed.starts_with('#') {
            continue;
        }
        let Some((raw_key, raw_val)) = trimmed.split_once(':') else {
            continue;
        };
        let key = raw_key.trim().to_ascii_lowercase();
        if matches!(
            key.as_str(),
            "refer" | "whois" | "whois server" | "registrar whois server"
        ) {
            let candidate = raw_val
                .trim()
                .trim_start_matches("whois://")
                .trim_start_matches("http://")
                .trim_start_matches("https://")
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches('/');
            if !candidate.is_empty() {
                return Some(candidate.to_string());
            }
        }
    }
    None
}

fn whois_has_registration_data(rec: &DomainMonitorResponse) -> bool {
    rec.registrar.is_some()
        || rec.created_date.is_some()
        || rec.updated_date.is_some()
        || rec.expires_date.is_some()
        || rec.name_servers.as_ref().is_some_and(|ns| !ns.is_empty())
        || rec.domain_status.as_ref().is_some_and(|st| !st.is_empty())
}

fn whois_is_not_registered(rec: &DomainMonitorResponse) -> bool {
    let Some(statuses) = rec.domain_status.as_ref() else {
        return false;
    };
    if statuses.is_empty() {
        return false;
    }
    let joined: String = statuses
        .iter()
        .map(|s| s.trim().to_ascii_lowercase())
        .collect();
    if NOT_REGISTERED_STATUSES.contains(&joined.as_str()) {
        return true;
    }
    statuses.iter().any(|s| {
        let lower = s.trim().to_ascii_lowercase();
        NOT_REGISTERED_STATUSES.contains(&lower.as_str())
    })
}

/// Performs a WHOIS lookup starting at `initial_server`, following up to
/// [`MAX_WHOIS_REFERRALS`] referral hops and validating that registration data was returned
/// (`WhoisLookup.lookup`).
pub async fn query_whois_with_referrals(
    domain_name: &str,
    initial_server: &str,
    timeout: Duration,
) -> Result<DomainMonitorResponse, DomainLookupFailure> {
    let started = Instant::now();
    let deadline = Instant::now() + timeout;
    let mut visited = BTreeSet::new();
    let mut current_spec = initial_server.to_string();
    let mut hop_texts = Vec::new();

    for hop in 0..=MAX_WHOIS_REFERRALS {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(DomainLookupFailure {
                message: "WHOIS lookup timed out".to_string(),
                is_timeout: true,
                is_retryable: true,
            });
        }
        let key = current_spec.to_ascii_lowercase();
        if !visited.insert(key) {
            break;
        }
        let addr = resolve_whois_server(&current_spec, remaining).await?;
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(DomainLookupFailure {
                message: "WHOIS lookup timed out".to_string(),
                is_timeout: true,
                is_retryable: true,
            });
        }
        let text = query_whois_raw(domain_name, addr, remaining).await?;
        let referral = extract_whois_referral(&text);
        hop_texts.push(text);
        if hop < MAX_WHOIS_REFERRALS {
            if let Some(next_server) = referral {
                if !visited.contains(&next_server.to_ascii_lowercase()) {
                    current_spec = next_server;
                    continue;
                }
            }
        }
        break;
    }

    // Parse from most specific (final referral hop) back to earlier hops so registrar/registry
    // fields win over IANA headers.
    let merged_text = hop_texts.into_iter().rev().collect::<Vec<_>>().join("\n");
    let record = parse_whois_text(
        domain_name,
        &merged_text,
        started.elapsed().as_secs_f64() * 1000.0,
    );
    if whois_is_not_registered(&record) {
        let statuses = record.domain_status.unwrap_or_default().join(", ");
        return Err(DomainLookupFailure {
            message: format!(
                "The WHOIS server for {domain_name} reports that this domain is not registered (status: {statuses})."
            ),
            is_timeout: false,
            is_retryable: false,
        });
    }
    if !whois_has_registration_data(&record) {
        return Err(DomainLookupFailure {
            message: format!(
                "The WHOIS server for {domain_name} answered without any registration data. The TLD's WHOIS service may be unavailable, rate limiting, or no longer supported - try the RDAP or Auto lookup method."
            ),
            is_timeout: false,
            is_retryable: true,
        });
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{dns_reply, joined, FakeDns, DNS_FLAG_TC};
    use async_trait::async_trait;
    use axum::{routing::get, Json, Router};
    use chrono::TimeZone;
    use serde_json::json;
    use std::collections::BTreeMap;
    use std::future::IntoFuture;
    use tokio::net::{TcpListener, TcpSocket};
    use tokio::task::JoinHandle;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn build_mock_dns_response(
        id: u16,
        qname: &str,
        qtype: u16,
        ad: bool,
        rdata: &[u8],
    ) -> Vec<u8> {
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
        let eval = evaluate_dnssec(
            "example.com",
            Vec::new(),
            Vec::new(),
            vec![
                rrsig_expiring(Some("2027-01-01T00:00:00Z")),
                rrsig_expiring(Some("2026-12-21T00:00:00Z")),
                rrsig_expiring(Some("2027-06-01T00:00:00Z")),
                rrsig_expiring(Some("not-a-date")),
                rrsig_expiring(None),
            ],
            Vec::new(),
            Vec::new(),
            1.0,
            now,
        );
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

    /// Validating resolver for a correctly signed zone: every answer has AD set and the
    /// A answer carries its RRSIG.
    fn respond_signed_zone(query: &[u8]) -> Vec<u8> {
        let now = Utc::now().timestamp() as u32;
        let answers = match query_type(query) {
            RRTYPE_DNSKEY => vec![(RRTYPE_DNSKEY, test_dnskey_rdata())],
            RRTYPE_DS => vec![(RRTYPE_DS, test_ds_rdata())],
            _ => vec![
                (1, vec![1, 2, 3, 4]),
                (
                    RRTYPE_RRSIG,
                    test_rrsig_rdata(now - 3600, now + 10 * 86_400),
                ),
            ],
        };
        answer_query(query, RESPONSE_FLAGS | FLAG_AD, &answers)
    }

    /// Validating resolver for a zone whose signatures do not verify: SERVFAIL unless the
    /// query sets CD (checking disabled).
    fn respond_bogus_zone(query: &[u8]) -> Vec<u8> {
        if query[3] & FLAG_CD != 0 {
            answer_query(query, RESPONSE_FLAGS, &[(1, vec![1, 2, 3, 4])])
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

    /// A listener whose accept queue (backlog 0) is already full: Linux drops further SYNs,
    /// so a new connection attempt hangs until the caller gives up. Keep both values alive.
    async fn saturated_listener() -> std::io::Result<(TcpListener, TcpStream)> {
        let socket = TcpSocket::new_v4()?;
        socket.bind(SocketAddr::from(([127, 0, 0, 1], 0)))?;
        let listener = socket.listen(0)?;
        let queued = TcpStream::connect(listener.local_addr()?).await?;
        Ok((listener, queued))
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

        let msg =
            query_dns_wire(addr, "example.com", 1, false, false, Duration::from_secs(5)).await?;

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
        // DNSKEY, DS, SOA, A SERVFAIL, A retry with CD (checking disabled), and NS enumeration.
        let (addr, server) = start_udp_dns(6, respond_bogus_zone).await?;
        let res = check_dnssec("bogus.example.com", &[addr], Duration::from_secs(5)).await;

        assert!(!res.is_chain_valid);
        assert!(res.dnskeys.is_empty());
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
        assert_eq!(cd_bits, vec![false, false, false, false, true, false]);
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
            false,
            &SystemResolver,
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
    fn rdap_parser_reads_unsigned_delegations_and_rdap_update_events() {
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
        assert_eq!(
            rdap_min.updated_date.as_deref(),
            Some("2025-01-01T00:00:00Z")
        );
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

        let rdap_res = query_rdap_url(
            "example.com",
            &format!("http://{rdap_addr}/domain/example.com"),
            Duration::from_secs(5),
            &TrustedCas::default(),
            &ProbeProxy::default(),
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
            .route("/badjson", get(|| async { "not json" }));
        let err_addr = start_http(err_app).await?;

        assert_eq!(
            query_rdap_url(
                "e.com",
                &format!("http://{err_addr}/404"),
                Duration::from_secs(5),
                &TrustedCas::default(),
                &ProbeProxy::default(),
            )
            .await,
            Err(DomainLookupFailure {
                message: "RDAP returned HTTP 404 Not Found".to_string(),
                is_timeout: false,
                is_retryable: false,
            })
        );
        let bad_json = query_rdap_url(
            "e.com",
            &format!("http://{err_addr}/badjson"),
            Duration::from_secs(5),
            &TrustedCas::default(),
            &ProbeProxy::default(),
        )
        .await;
        assert!(
            bad_json
                .as_ref()
                .is_err_and(|e| e.message.starts_with("RDAP invalid JSON: ") && e.is_retryable),
            "{bad_json:?}"
        );
        let refused = query_rdap_url(
            "e.com",
            "http://127.0.0.1:1/x",
            Duration::from_secs(5),
            &TrustedCas::default(),
            &ProbeProxy::default(),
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

    #[tokio::test]
    async fn query_whois_server_parses_the_registry_answer() -> TestResult {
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

        let whois_res = query_whois_server("Example.COM.", addr, Duration::from_secs(5)).await?;

        assert!(whois_res.is_online);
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
        // The query is the normalized domain terminated by CRLF.
        assert_eq!(joined(server).await??, "example.com\r\n");
        Ok(())
    }

    #[tokio::test]
    async fn query_whois_server_stops_reading_at_the_response_cap() -> TestResult {
        // The server never closes: the cap alone must end the read.
        let mut reply = b"Registrar: Capped Registrar\r\n".to_vec();
        reply.resize(WHOIS_MAX_RESPONSE_BYTES, b'%');
        let (addr, server) = start_whois(&reply, true).await?;

        let res = query_whois_server("example.com", addr, Duration::from_secs(10)).await?;

        assert_eq!(res.registrar.as_deref(), Some("Capped Registrar"));
        joined(server).await??;
        Ok(())
    }

    #[tokio::test]
    async fn query_whois_server_times_out_when_the_server_stays_silent() -> TestResult {
        let (addr, server) = start_whois(&[], true).await?;
        let res = query_whois_server("example.com", addr, Duration::from_millis(100)).await;
        assert_eq!(res, Err("WHOIS read timed out".to_string()));
        joined(server).await??;
        Ok(())
    }

    #[tokio::test]
    async fn query_whois_server_reports_reset_connections() -> TestResult {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(serve_whois_reset(listener));

        let res = query_whois_server("example.com", addr, Duration::from_secs(5)).await;

        assert!(
            res.as_ref()
                .is_err_and(|e| e.starts_with("WHOIS read failed: ")),
            "{res:?}"
        );
        assert_eq!(joined(server).await??, "example.com\r\n");
        Ok(())
    }

    #[tokio::test]
    async fn query_whois_server_reports_connection_failures() -> TestResult {
        let refused = query_whois_server(
            "e.com",
            SocketAddr::from(([127, 0, 0, 1], 1)),
            Duration::from_secs(5),
        )
        .await;
        assert!(
            refused
                .as_ref()
                .is_err_and(|e| e.starts_with("WHOIS connect failed: ")),
            "{refused:?}"
        );

        let (listener, _queued) = saturated_listener().await?;
        let addr = listener.local_addr()?;
        assert_eq!(
            query_whois_server("e.com", addr, Duration::from_millis(200)).await,
            Err(format!("WHOIS connect to {addr} timed out"))
        );
        Ok(())
    }

    #[tokio::test]
    async fn domain_lookup_auto_falls_back_to_whois_with_referrals_and_combines_failures(
    ) -> TestResult {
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
        let egress = RdapEgress {
            trusted_cas: &trusted_cas,
            proxy: &proxy,
            whois_server: Some(&iana_spec),
            rdap_bootstrap_url: None,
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
        assert_eq!(missing.failure_cause, "RDAP returned HTTP 404 Not Found");

        // When both RDAP and WHOIS fail, Auto combines both errors in Node's exact sentence.
        let closed_whois = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let closed_spec = closed_whois.to_string();
        let both_fail_egress = RdapEgress {
            trusted_cas: &trusted_cas,
            proxy: &proxy,
            whois_server: Some(&closed_spec),
            rdap_bootstrap_url: None,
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
            true,
            &MapNsResolver(ns_map),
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

        // WHOIS mock for .io (not in bootstrap).
        let whois_body = b"Domain Name: example.io\r\nRegistrar: IO Registrar\r\nExpiry Date: 14-Feb-2029\r\nDomain Status: ok\r\n";
        let (whois_addr, whois_srv) = start_whois(whois_body, false).await?;
        let whois_spec = whois_addr.to_string();

        let cas = TrustedCas::default();
        let proxy = ProbeProxy::default();
        let egress = RdapEgress {
            trusted_cas: &cas,
            proxy: &proxy,
            whois_server: Some(&whois_spec),
            rdap_bootstrap_url: Some(&bootstrap_url),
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
        assert!(
            io_rdap
                .failure_cause
                .contains("does not publish an RDAP service"),
            "{}",
            io_rdap.failure_cause
        );
        Ok(())
    }

    #[tokio::test]
    async fn dnssec_validates_apex_without_a_record_and_gates_nameserver_consistency() -> TestResult
    {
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
        let res = check_dnssec_with_ns_resolver(
            "mailonly.example",
            &[addr],
            Duration::from_secs(5),
            false,
            &SystemResolver,
        )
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
            "example.com",
            vec![DnssecKeyRecord {
                flags: 257,
                algorithm: 13,
                key_tag: Some(1),
            }],
            vec![DnssecDsRecord {
                key_tag: 1,
                algorithm: 13,
                digest_type: 2,
                digest: "aa".to_string(),
            }],
            vec![rrsig_expiring(Some("2030-01-01T00:00:00Z"))],
            vec![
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
            Vec::new(),
            5.0,
            Utc::now(),
            false,
        );
        assert!(!partial_fail.resolver_consensus_ad);
        assert!(!partial_fail.is_chain_valid);
        Ok(())
    }
}
