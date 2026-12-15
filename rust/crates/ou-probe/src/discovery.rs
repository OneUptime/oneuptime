//! Network discovery scans (`POST /probe/discovery-scan/{list,result}`), matching the Node
//! probe's `Jobs/Discovery/FetchScans.ts` and `Utils/Discovery/*` modules:
//! - IPv4 CIDR and octet-range target validation & expansion (`ScanTargetUtil`, up to 32,768 hosts)
//! - Segmented ICMP pre-sweep using batch `fping` with automatic per-host `ping` fallback
//! - Multi-credential SNMP v1/v2c/v3 (`noAuthNoPriv`/`authNoPriv`/`authPriv`) probing with
//!   adaptive credential ordering and ICMP-filtered fallback
//! - Post-sweep Reverse DNS (PTR) enrichment with `/etc/hosts` lookup, primary-server pinning,
//!   multi-server retry walk, 64-failure breaker, and auto-sized/configurable wall-clock budget
//! - Post-sweep NetBIOS Node Status (NBSTAT, RFC 1002 UDP/137) codec & resolver with private-only
//!   address policy, global-probe refusal, host cap, paced sends, and retry pass
//! - Throttled incremental progress uploads (`isPartial: true`, SHA-256 host-list deduplication)
//!   and sweep deadline enforcement (`PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS`)

use crate::client::ProbeApiClient;
use crate::config::ProbeConfig;
use crate::monitors::dns_domain::{query_dns_wire, system_dns_servers, DnsWireError};
use crate::monitors::snmp::{
    poll_snmp_monitor, SnmpPollConfig, SnmpV3AuthProtocol, SnmpV3PollAuth, SnmpV3PrivProtocol,
    SnmpVersion,
};
use crate::wire::SnmpSecurityLevel;
use futures::stream::{self, StreamExt};
use parking_lot::Mutex;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::net::{Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::net::UdpSocket;
use tokio::process::Command;
use tokio::sync::Notify;

/// Hard ceiling on how many addresses one discovery scan may sweep (`ScanTargetUtil.MAX_SCAN_HOSTS`).
pub const MAX_SCAN_HOSTS: usize = 32_768;
/// Maximum input string length accepted for a scan target (`ScanTargetUtil.MAX_TARGET_LENGTH`).
pub const MAX_TARGET_LENGTH: usize = 64;
/// Maximum SNMP credential sets per scan (`MAX_SNMP_CONFIGS_PER_SCAN`).
pub const MAX_SNMP_CONFIGS_PER_SCAN: usize = 10;
/// Stable id synthesized for legacy single-credential scans (`LEGACY_SNMP_CONFIG_ID`).
pub const LEGACY_SNMP_CONFIG_ID: &str = "legacy";

const MIN_SWEEP_CONCURRENCY: usize = 32;
const MAX_ICMP_SWEEP_CONCURRENCY: usize = 128;
const MAX_SNMP_SWEEP_CONCURRENCY: usize = 256;
const MAX_OVERRIDE_SWEEP_CONCURRENCY: usize = 1_024;
const TARGET_PASS_DURATION_SECS: usize = 120;
const SECONDS_PER_DEAD_HOST: usize = 2;
const SEGMENT_WAVES: usize = 8;
const MIN_SEGMENT_SIZE: usize = 512;
const ICMP_BATCH_SIZE: usize = 4_096;
const FPING_DEFAULT_INTERVAL_MS: u64 = 10;
const BATCH_ECHOES_PER_HOST: u64 = 2;
const BATCH_REPLY_TIMEOUT_MS: u64 = 1_000;
const BATCH_DEADLINE_SLACK_MS: u64 = 2_000;
const SNMP_ERROR_EXCERPT_LEN: usize = 120;
const MAX_STATUS_MESSAGE_LEN: usize = 500;

/// Reverse DNS defaults matching `ReverseDnsResolver.ts`.
pub const DEFAULT_REVERSE_DNS_TIMEOUT_MS: u64 = 2_000;
pub const DEFAULT_REVERSE_DNS_RETRY_TIMEOUT_MS: u64 = 4_000;
pub const DEFAULT_REVERSE_DNS_CONCURRENCY: usize = 32;
pub const DEFAULT_REVERSE_DNS_FAILURE_BUDGET: usize = 64;
pub const DEFAULT_REVERSE_DNS_TOTAL_BUDGET_MS: u64 = 60_000;
pub const MAX_AUTOMATIC_REVERSE_DNS_TOTAL_BUDGET_MS: u64 = 10 * 60 * 1_000;
pub const MAX_REVERSE_DNS_TOTAL_BUDGET_OVERRIDE_MS: u64 = 20 * 60 * 1_000;
const MAX_REVERSE_DNS_RETRY_SERVERS: usize = 3;
const MAX_REVERSE_DNS_NAME_LEN: usize = 253;
const MAX_REVERSE_DNS_LABEL_LEN: usize = 63;

/// NetBIOS NBSTAT defaults matching `NetbiosNameResolver.ts` & `NetbiosNbstatCodec.ts`.
pub const NETBIOS_NAME_SERVICE_PORT: u16 = 137;
pub const DEFAULT_NETBIOS_PER_HOST_TIMEOUT_MS: u64 = 1_500;
pub const DEFAULT_NETBIOS_SEND_INTERVAL_MS: u64 = 10;
pub const DEFAULT_NETBIOS_TOTAL_BUDGET_MS: u64 = 30_000;
pub const MAX_AUTOMATIC_NETBIOS_TOTAL_BUDGET_MS: u64 = 2 * 60 * 1_000;
pub const DEFAULT_NETBIOS_MAX_HOSTS: usize = 2_000;
pub const MAX_NETBIOS_MAX_HOSTS_OVERRIDE: usize = 4_000;
pub const DEFAULT_NETBIOS_RETRY_PASSES: usize = 1;
pub const NBSTAT_QUERY_LENGTH: usize = 50;
pub const MAX_NETBIOS_NAME_LEN: usize = 15;

const NBSTAT_HEADER_LEN: usize = 12;
const NBSTAT_FLAG_RESPONSE: u16 = 0x8000;
const NBSTAT_FLAG_OPCODE_MASK: u16 = 0x7800;
const NBSTAT_FLAG_RCODE_MASK: u16 = 0x000f;
const NBSTAT_QUESTION_TYPE: u16 = 0x0021;
const NBSTAT_QUESTION_CLASS_IN: u16 = 0x0001;
const NBSTAT_NAME_FLAG_GROUP: u16 = 0x8000;
const NBSTAT_NAME_FLAG_DEREGISTERING: u16 = 0x1000;
const NBSTAT_NAME_FLAG_CONFLICT: u16 = 0x0800;
const NBSTAT_NAME_FLAG_ACTIVE: u16 = 0x0400;
const NBSTAT_NODE_ENTRY_LEN: usize = 18;
const NBSTAT_WORKSTATION_SUFFIX: u8 = 0x00;
const NBSTAT_FILE_SERVER_SUFFIX: u8 = 0x20;
const DNS_PTR_TYPE: u16 = 12;

const PING_FAILURE_MARKERS: [&str; 8] = [
    "operation not permitted",
    "permission denied",
    "must be superuser",
    "lacks privilege",
    "socket:",
    "not found",
    "no such file",
    "cannot open",
];

// ============================================================================
// 1. ScanTargetUtil parity (CIDR + Octet-Range parsing, validation, expansion)
// ============================================================================

/// Which notation a scan target string is written in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScanTargetNotation {
    Cidr,
    OctetRange,
}

/// Inclusive range `[start, end]` for one IPv4 octet (`0..=255`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OctetRange {
    pub start: u8,
    pub end: u8,
}

/// Parsed IPv4 scan target (CIDR or octet range) with exact host count computed arithmetically.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanTarget {
    pub notation: ScanTargetNotation,
    pub host_count: u64,
    pub octet_ranges: Option<[OctetRange; 4]>,
    pub network_u32: Option<u32>,
    pub block_size: Option<u64>,
}

fn syntax_hint() -> &'static str {
    "Use CIDR notation (e.g. 192.168.1.0/24) or octet-range notation, where any octet may be an inclusive low-high range (e.g. 10.16-22.0-255.51-66)."
}

fn format_number_en_us(n: u64) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, &b) in bytes.iter().enumerate() {
        if idx > 0 && (bytes.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

/// Parses one scan target (CIDR or octet range) without checking `MAX_SCAN_HOSTS`.
pub fn parse_scan_target(raw: &str) -> Result<ScanTarget, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(format!("A scan target is required. {}", syntax_hint()));
    }
    if trimmed.len() > MAX_TARGET_LENGTH {
        return Err(format!(
            "A scan target cannot be longer than {MAX_TARGET_LENGTH} characters. {}",
            syntax_hint()
        ));
    }
    if trimmed.contains('/') {
        parse_cidr_target(trimmed)
    } else {
        parse_octet_range_target(trimmed)
    }
}

fn parse_cidr_target(trimmed: &str) -> Result<ScanTarget, String> {
    let Some((ip_part, prefix_part)) = trimmed.split_once('/') else {
        return Err(format!(
            "\"{trimmed}\" is not a valid IPv4 CIDR. Expected four octets and a prefix length, e.g. 192.168.1.0/24."
        ));
    };
    if prefix_part.contains('/') || prefix_part.is_empty() || prefix_part.len() > 3 {
        return Err(format!(
            "\"{trimmed}\" is not a valid IPv4 CIDR. Expected four octets and a prefix length, e.g. 192.168.1.0/24."
        ));
    }
    let parts: Vec<&str> = ip_part.split('.').collect();
    if parts.len() != 4
        || !parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()))
        || !prefix_part.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(format!(
            "\"{trimmed}\" is not a valid IPv4 CIDR. Expected four octets and a prefix length, e.g. 192.168.1.0/24."
        ));
    }

    let mut base: u32 = 0;
    for part in parts {
        let octet: u32 = part.parse().unwrap_or(999);
        if octet > 255 {
            return Err(format!(
                "Octet \"{part}\" in \"{trimmed}\" is out of range. Each octet must be between 0 and 255."
            ));
        }
        base = (base << 8) | octet;
    }

    let prefix: u32 = prefix_part.parse().unwrap_or(99);
    if prefix > 32 {
        return Err(format!(
            "Prefix length \"/{prefix_part}\" in \"{trimmed}\" is out of range. An IPv4 prefix must be between /0 and /32."
        ));
    }

    let host_bits = 32 - prefix;
    let block_size: u64 = 1u64 << host_bits;
    let mask: u32 = if host_bits >= 32 {
        0
    } else {
        !0u32 << host_bits
    };
    let network_u32 = base & mask;
    let host_count = if block_size <= 2 {
        block_size
    } else {
        block_size - 2
    };

    Ok(ScanTarget {
        notation: ScanTargetNotation::Cidr,
        host_count,
        octet_ranges: None,
        network_u32: Some(network_u32),
        block_size: Some(block_size),
    })
}

fn parse_octet_range_target(trimmed: &str) -> Result<ScanTarget, String> {
    let terms: Vec<&str> = trimmed.split('.').collect();
    if terms.len() != 4 {
        return Err(format!(
            "\"{trimmed}\" is not a valid scan target. {}",
            syntax_hint()
        ));
    }

    let mut ranges = [OctetRange { start: 0, end: 0 }; 4];
    let mut host_count: u64 = 1;

    for (idx, term) in terms.iter().enumerate() {
        let (start_str, end_str) = match term.split_once('-') {
            Some((a, b)) => (a, Some(b)),
            None => (*term, None),
        };
        let valid_num =
            |s: &str| !s.is_empty() && s.len() <= 3 && s.bytes().all(|b| b.is_ascii_digit());
        if !valid_num(start_str) || end_str.is_some_and(|b| !valid_num(b)) {
            return Err(format!(
                "\"{term}\" in \"{trimmed}\" is not a valid octet. Each octet must be a number (42) or an inclusive range (16-22)."
            ));
        }

        let start: u32 = start_str.parse().unwrap_or(999);
        let end: u32 = match end_str {
            Some(b) => b.parse().unwrap_or(999),
            None => start,
        };
        if start > 255 || end > 255 {
            return Err(format!(
                "Octet \"{term}\" in \"{trimmed}\" is out of range. Each octet must be between 0 and 255."
            ));
        }
        if start > end {
            return Err(format!(
                "Octet range \"{term}\" in \"{trimmed}\" is reversed. Write the lower bound first, e.g. {end}-{start}."
            ));
        }

        ranges[idx] = OctetRange {
            start: start as u8,
            end: end as u8,
        };
        host_count = host_count.saturating_mul(u64::from(end - start + 1));
    }

    Ok(ScanTarget {
        notation: ScanTargetNotation::OctetRange,
        host_count,
        octet_ranges: Some(ranges),
        network_u32: None,
        block_size: None,
    })
}

/// Validates syntax and `max_hosts` ceiling before allocating, then expands to ascending IPv4 strings.
pub fn validate_and_expand_scan_target(raw: &str, max_hosts: usize) -> Result<Vec<String>, String> {
    let parsed = parse_scan_target(raw)?;
    let max_u64 = max_hosts as u64;
    if parsed.host_count > max_u64 {
        return Err(format!(
            "\"{}\" expands to {} addresses, exceeding the {}-address scan limit. Narrow the target (a smaller subnet, or tighter octet ranges) or split it into several scans.",
            raw.trim(),
            format_number_en_us(parsed.host_count),
            format_number_en_us(max_u64),
        ));
    }
    let mut hosts = Vec::with_capacity(usize::try_from(parsed.host_count).unwrap_or(0));
    match parsed.notation {
        ScanTargetNotation::Cidr => {
            let net = parsed.network_u32.unwrap_or(0);
            let block = parsed.block_size.unwrap_or(0);
            if block <= 2 {
                for offset in 0..block {
                    hosts.push(Ipv4Addr::from(net.wrapping_add(offset as u32)).to_string());
                }
            } else {
                for offset in 1..(block - 1) {
                    hosts.push(Ipv4Addr::from(net.wrapping_add(offset as u32)).to_string());
                }
            }
        }
        ScanTargetNotation::OctetRange => {
            if let Some([r0, r1, r2, r3]) = parsed.octet_ranges {
                for a in r0.start..=r0.end {
                    for b in r1.start..=r1.end {
                        for c in r2.start..=r2.end {
                            for d in r3.start..=r3.end {
                                hosts.push(Ipv4Addr::new(a, b, c, d).to_string());
                            }
                        }
                    }
                }
            }
        }
    }
    Ok(hosts)
}

/// Expands one or more comma/whitespace-separated scan targets (CIDR, single IP, octet range,
/// or explicit `start_ip-end_ip` range) up to `max_hosts` addresses, rejecting malformed or
/// oversized targets cleanly.
pub fn expand_scan_targets_bounded(raw: &str, max_hosts: usize) -> Vec<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Vec::new();
    }
    if let Ok(hosts) = validate_and_expand_scan_target(trimmed, max_hosts) {
        return hosts;
    }
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for token in trimmed
        .split(|c: char| c == ',' || c.is_whitespace())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if out.len() >= max_hosts {
            break;
        }
        let remaining = max_hosts.saturating_sub(out.len());
        if let Ok(hosts) = validate_and_expand_scan_target(token, remaining) {
            for h in hosts {
                if out.len() >= max_hosts {
                    break;
                }
                if seen.insert(h.clone()) {
                    out.push(h);
                }
            }
            continue;
        }
        // Optional `start_ip-end_ip` notation (e.g. `192.168.1.10-192.168.1.20`).
        if let Some((start_s, end_s)) = token.split_once('-') {
            if let (Ok(start_ip), Ok(end_ip)) =
                (start_s.parse::<Ipv4Addr>(), end_s.parse::<Ipv4Addr>())
            {
                let lo = u32::from(start_ip);
                let hi = u32::from(end_ip);
                if lo <= hi && u64::from(hi - lo) < remaining as u64 {
                    for addr in lo..=hi {
                        let ip = Ipv4Addr::from(addr).to_string();
                        if seen.insert(ip.clone()) {
                            out.push(ip);
                        }
                    }
                }
            }
        }
    }
    out
}

// ============================================================================
// 2. Reverse DNS & NetBIOS Name Normalization + NBSTAT Codec
// ============================================================================

/// Normalizes a reverse-DNS PTR answer matching `ReverseDnsNameUtil.normalizeReverseDnsName`.
pub fn normalize_reverse_dns_name(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_root = trimmed.strip_suffix('.').unwrap_or(trimmed);
    if without_root.is_empty() || without_root.len() > MAX_REVERSE_DNS_NAME_LEN {
        return None;
    }
    let lower = without_root.to_ascii_lowercase();
    for zone in ["in-addr.arpa", "ip6.arpa"] {
        if lower == zone || lower.ends_with(&format!(".{zone}")) {
            return None;
        }
    }
    let mut all_numeric = true;
    for label in without_root.split('.') {
        if label.is_empty() || label.len() > MAX_REVERSE_DNS_LABEL_LEN {
            return None;
        }
        let bytes = label.as_bytes();
        let is_edge = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
        let is_inner = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
        if !is_edge(bytes[0]) || !is_edge(bytes[bytes.len() - 1]) {
            return None;
        }
        if !bytes.iter().copied().all(is_inner) {
            return None;
        }
        if !bytes.iter().all(|b| b.is_ascii_digit()) {
            all_numeric = false;
        }
    }
    if all_numeric {
        return None;
    }
    Some(without_root.to_string())
}

/// Strips trailing NULs and whitespace matching `NetbiosNameUtil.stripTrailingPadding`.
pub fn strip_trailing_padding(value: &str) -> &str {
    value.trim_end_matches(|c: char| c == '\0' || c.is_whitespace())
}

/// Normalizes a NetBIOS node name matching `NetbiosNameUtil.normalizeNetbiosName`.
pub fn normalize_netbios_name(raw: &str) -> Option<String> {
    let candidate = strip_trailing_padding(raw).trim();
    if candidate.is_empty() || candidate.len() > MAX_NETBIOS_NAME_LEN || candidate.contains('.') {
        return None;
    }
    if normalize_reverse_dns_name(candidate).as_deref() != Some(candidate) {
        return None;
    }
    if !candidate.bytes().any(|b| b.is_ascii_alphabetic()) {
        return None;
    }
    if candidate.eq_ignore_ascii_case("__msbrowse__") {
        return None;
    }
    Some(candidate.to_string())
}

/// Returns `true` when `ip` is a canonical dotted-quad IPv4 literal inside RFC 1918 or RFC 6598
/// CGNAT (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10`), matching
/// `NetbiosNameResolver.isNetbiosQueryAddressAllowed`.
pub fn is_netbios_query_address_allowed(ip: &str) -> bool {
    let Ok(addr) = ip.parse::<Ipv4Addr>() else {
        return false;
    };
    if addr.to_string() != ip {
        return false;
    }
    let [a, b, _, _] = addr.octets();
    a == 10
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 100 && (64..=127).contains(&b))
}

/// One name-table entry from an RFC 1002 NBSTAT response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetbiosNodeName {
    pub name: String,
    pub suffix: u8,
    pub is_group: bool,
    pub is_conflict: bool,
    pub is_deregistering: bool,
    pub is_active: bool,
}

/// Decoded RFC 1002 NBSTAT response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NbstatResponse {
    pub transaction_id: u16,
    pub names: Vec<NetbiosNodeName>,
}

/// Encodes the exact 50-byte RFC 1002 wildcard NBSTAT query (`*` + 15 NULs).
pub fn encode_nbstat_query(transaction_id: u16) -> [u8; NBSTAT_QUERY_LENGTH] {
    let mut buf = [0u8; NBSTAT_QUERY_LENGTH];
    buf[0..2].copy_from_slice(&transaction_id.to_be_bytes());
    buf[2..4].copy_from_slice(&0u16.to_be_bytes()); // FLAGS
    buf[4..6].copy_from_slice(&1u16.to_be_bytes()); // QDCOUNT = 1
                                                    // Name: 0x20, first-level encoded '*' (0x2A -> 'C','K') followed by 15 * 0x00 ('A','A'), 0x00 root.
    buf[12] = 0x20;
    let mut raw_name = [0u8; 16];
    raw_name[0] = b'*';
    let mut off = 13;
    for byte in raw_name {
        buf[off] = b'A' + (byte >> 4);
        buf[off + 1] = b'A' + (byte & 0x0f);
        off += 2;
    }
    buf[45] = 0x00;
    buf[46..48].copy_from_slice(&NBSTAT_QUESTION_TYPE.to_be_bytes());
    buf[48..50].copy_from_slice(&NBSTAT_QUESTION_CLASS_IN.to_be_bytes());
    buf
}

fn skip_nbstat_name(buf: &[u8], start: usize) -> Option<usize> {
    let mut off = start;
    while off < buf.len() {
        let len_byte = buf[off];
        let label_type = len_byte & 0xc0;
        if label_type == 0xc0 {
            return (off + 2 <= buf.len()).then_some(off + 2);
        }
        if label_type != 0 {
            return None;
        }
        if len_byte == 0 {
            return Some(off + 1);
        }
        off = off.checked_add(1 + usize::from(len_byte))?;
    }
    None
}

/// Parses an RFC 1002 NBSTAT UDP datagram safely (never panics, tolerates truncated tables).
pub fn parse_nbstat_response(buf: &[u8]) -> Option<NbstatResponse> {
    if buf.len() < NBSTAT_HEADER_LEN {
        return None;
    }
    let tx_id = u16::from_be_bytes([buf[0], buf[1]]);
    let flags = u16::from_be_bytes([buf[2], buf[3]]);
    if (flags & NBSTAT_FLAG_RESPONSE) == 0
        || (flags & NBSTAT_FLAG_OPCODE_MASK) != 0
        || (flags & NBSTAT_FLAG_RCODE_MASK) != 0
    {
        return None;
    }
    let qdcount = u16::from_be_bytes([buf[4], buf[5]]);
    let ancount = u16::from_be_bytes([buf[6], buf[7]]);
    if ancount < 1 {
        return None;
    }
    let mut off = NBSTAT_HEADER_LEN;
    for _ in 0..qdcount {
        off = skip_nbstat_name(buf, off)?;
        if off + 4 > buf.len() {
            return None;
        }
        off += 4;
    }
    off = skip_nbstat_name(buf, off)?;
    if off + 10 > buf.len() {
        return None;
    }
    let rtype = u16::from_be_bytes([buf[off], buf[off + 1]]);
    let rclass = u16::from_be_bytes([buf[off + 2], buf[off + 3]]);
    let rdlength = usize::from(u16::from_be_bytes([buf[off + 8], buf[off + 9]]));
    if rtype != NBSTAT_QUESTION_TYPE || rclass != NBSTAT_QUESTION_CLASS_IN {
        return None;
    }
    let rdata_start = off + 10;
    if rdlength < 1 || rdata_start + 1 > buf.len() {
        return None;
    }
    let declared_count = usize::from(buf[rdata_start]);
    let table_start = rdata_start + 1;
    let avail_bytes = (rdlength - 1).min(buf.len().saturating_sub(table_start));
    let readable = declared_count.min(avail_bytes / NBSTAT_NODE_ENTRY_LEN);
    let mut names = Vec::with_capacity(readable);
    for idx in 0..readable {
        let entry = table_start + idx * NBSTAT_NODE_ENTRY_LEN;
        let name: String = buf[entry..entry + MAX_NETBIOS_NAME_LEN]
            .iter()
            .map(|&b| char::from(b))
            .collect();
        let suffix = buf[entry + MAX_NETBIOS_NAME_LEN];
        let name_flags = u16::from_be_bytes([
            buf[entry + MAX_NETBIOS_NAME_LEN + 1],
            buf[entry + MAX_NETBIOS_NAME_LEN + 2],
        ]);
        names.push(NetbiosNodeName {
            name,
            suffix,
            is_group: (name_flags & NBSTAT_NAME_FLAG_GROUP) != 0,
            is_conflict: (name_flags & NBSTAT_NAME_FLAG_CONFLICT) != 0,
            is_deregistering: (name_flags & NBSTAT_NAME_FLAG_DEREGISTERING) != 0,
            is_active: (name_flags & NBSTAT_NAME_FLAG_ACTIVE) != 0,
        });
    }
    Some(NbstatResponse {
        transaction_id: tx_id,
        names,
    })
}

fn is_nbstat_pseudo_name(raw: &str) -> bool {
    let upper = raw.to_ascii_uppercase();
    upper.contains("__MSBROWSE__") || upper.trim_start().starts_with("IS~")
}

/// Chooses the single best machine name from an NBSTAT node table (`chooseNetbiosName` parity).
pub fn choose_netbios_name(names: &[NetbiosNodeName]) -> Option<String> {
    for target_suffix in [NBSTAT_WORKSTATION_SUFFIX, NBSTAT_FILE_SERVER_SUFFIX] {
        for entry in names {
            if entry.suffix != target_suffix
                || entry.is_group
                || entry.is_conflict
                || entry.is_deregistering
                || is_nbstat_pseudo_name(&entry.name)
            {
                continue;
            }
            if let Some(normalized) = normalize_netbios_name(&entry.name) {
                return Some(normalized);
            }
        }
    }
    None
}

// ============================================================================
// 3. Wire Types (DiscoveredHost, Naming Statuses, SNMP Config Resolution)
// ============================================================================

/// Wire-format discovered host matching `SubnetScanner.DiscoveredHost` (`discoveredDevices` jsonb).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredHost {
    pub ip_address: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_descr: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns_hostname: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub netbios_name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub dns_hostname_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub netbios_name_status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_object_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_location: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_contact: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sys_up_time_seconds: Option<u64>,
    pub snmp_reachable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snmp_config_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mac_address: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub serial_number: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub firmware_version: Option<String>,
}

impl DiscoveredHost {
    fn ping_only(ip: String) -> Self {
        Self {
            ip_address: ip,
            sys_name: None,
            sys_descr: None,
            dns_hostname: None,
            netbios_name: None,
            dns_hostname_status: None,
            netbios_name_status: None,
            sys_object_id: None,
            sys_location: None,
            sys_contact: None,
            sys_up_time_seconds: None,
            snmp_reachable: false,
            snmp_config_id: None,
            mac_address: None,
            model: None,
            serial_number: None,
            firmware_version: None,
        }
    }

    fn has_usable_sys_name(&self) -> bool {
        self.sys_name
            .as_deref()
            .is_some_and(|s| !strip_trailing_padding(s).trim().is_empty())
    }
}

/// One resolved SNMP credential set tried during a discovery sweep.
#[derive(Debug, Clone)]
pub struct DiscoverySnmpConfig {
    pub id: String,
    pub label: String,
    pub version: SnmpVersion,
    pub community: String,
    pub port: u16,
    pub v3_auth: Option<SnmpV3PollAuth>,
}

fn parse_discovery_snmp_version(raw: Option<&str>) -> (SnmpVersion, &'static str) {
    match raw
        .map(str::trim)
        .unwrap_or("2c")
        .to_ascii_lowercase()
        .as_str()
    {
        "1" | "v1" => (SnmpVersion::V1, "1"),
        "3" | "v3" => (SnmpVersion::V3, "3"),
        _ => (SnmpVersion::V2c, "2c"),
    }
}

fn build_discovery_v3_auth(
    obj: &Value,
    where_label: &str,
) -> Result<Option<SnmpV3PollAuth>, String> {
    let username = obj
        .get("snmpV3Username")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let Some(username) = username else {
        return Ok(None);
    };
    let sec_raw = obj
        .get("snmpV3SecurityLevel")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let security_level = match sec_raw.map(str::to_ascii_lowercase).as_deref() {
        None | Some("noauthnopriv") => SnmpSecurityLevel::NoAuthNoPriv,
        Some("authnopriv") => SnmpSecurityLevel::AuthNoPriv,
        Some("authpriv") => SnmpSecurityLevel::AuthPriv,
        Some(other) => {
            return Err(format!(
                "Unrecognized SNMPv3 security level \"{other}\" in {where_label}."
            ));
        }
    };
    let auth_proto_raw = obj
        .get("snmpV3AuthProtocol")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let auth_protocol = match auth_proto_raw.map(str::to_ascii_lowercase).as_deref() {
        None => None,
        Some("md5") => Some(SnmpV3AuthProtocol::Md5),
        Some("sha" | "sha1" | "sha-1") => Some(SnmpV3AuthProtocol::Sha1),
        Some("sha256" | "sha-256") => Some(SnmpV3AuthProtocol::Sha256),
        Some(other) => {
            return Err(format!(
                "Unrecognized SNMPv3 auth protocol \"{other}\" in {where_label}."
            ));
        }
    };
    let priv_proto_raw = obj
        .get("snmpV3PrivProtocol")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let priv_protocol = match priv_proto_raw.map(str::to_ascii_lowercase).as_deref() {
        None => None,
        Some("aes" | "aes128" | "aes-128") => Some(SnmpV3PrivProtocol::Aes128),
        Some("aes192" | "aes-192") => Some(SnmpV3PrivProtocol::Aes192),
        Some("aes256" | "aes-256") => Some(SnmpV3PrivProtocol::Aes256),
        Some(other) => {
            return Err(format!(
                "Unrecognized SNMPv3 privacy protocol \"{other}\" in {where_label}."
            ));
        }
    };
    let auth_key = obj
        .get("snmpV3AuthKey")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let priv_key = obj
        .get("snmpV3PrivKey")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    if matches!(
        security_level,
        SnmpSecurityLevel::AuthNoPriv | SnmpSecurityLevel::AuthPriv
    ) && auth_key.is_none()
    {
        return Err(format!(
            "SNMPv3 authentication key is required for {where_label}."
        ));
    }
    if security_level == SnmpSecurityLevel::AuthPriv && priv_key.is_none() {
        return Err(format!("SNMPv3 privacy key is required for {where_label}."));
    }

    Ok(Some(SnmpV3PollAuth {
        username: username.to_string(),
        security_level,
        auth_protocol,
        auth_key,
        priv_protocol,
        priv_key,
        context_name: obj
            .get("snmpV3ContextName")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or_default()
            .to_string(),
        engine_id: Vec::new(),
    }))
}

fn parse_one_snmp_config(
    obj: &Value,
    index: usize,
    default_id: String,
    scan_label: &str,
) -> Result<DiscoverySnmpConfig, String> {
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or(default_id);
    let (version, version_str) =
        parse_discovery_snmp_version(obj.get("snmpVersion").and_then(Value::as_str));
    let port = obj
        .get("snmpPort")
        .and_then(Value::as_u64)
        .and_then(|p| u16::try_from(p).ok())
        .filter(|&p| p > 0)
        .unwrap_or(161);
    let label = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("SNMP v{version_str} (port {port}, #{})", index + 1));
    let where_label = format!("discovery scan {scan_label}, {label}");
    let v3_auth = if version == SnmpVersion::V3 {
        build_discovery_v3_auth(obj, &where_label)?
    } else {
        None
    };
    let community = obj
        .get("snmpCommunityString")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("public")
        .to_string();
    Ok(DiscoverySnmpConfig {
        id,
        label,
        version,
        community,
        port,
        v3_auth,
    })
}

/// Resolves up to `MAX_SNMP_CONFIGS_PER_SCAN` (10) credential sets from a scan JSON row,
/// matching `SnmpScanConfigUtil.resolve` + `FetchScans.buildProbeSnmpConfigs`.
pub fn resolve_snmp_configs(
    scan: &Value,
    scan_label: &str,
) -> Result<Vec<DiscoverySnmpConfig>, String> {
    if let Some(arr) = scan.get("snmpConfigs").and_then(Value::as_array) {
        let objects: Vec<&Value> = arr.iter().filter(|v| v.is_object()).collect();
        if !objects.is_empty() {
            let mut out = Vec::with_capacity(objects.len().min(MAX_SNMP_CONFIGS_PER_SCAN));
            for (idx, obj) in objects
                .into_iter()
                .take(MAX_SNMP_CONFIGS_PER_SCAN)
                .enumerate()
            {
                out.push(parse_one_snmp_config(
                    obj,
                    idx,
                    format!("config-{}", idx + 1),
                    scan_label,
                )?);
            }
            return Ok(out);
        }
    }
    Ok(vec![parse_one_snmp_config(
        scan,
        0,
        LEGACY_SNMP_CONFIG_ID.to_string(),
        scan_label,
    )?])
}

/// Orders SNMP credential sets by prior success count descending, breaking ties by declared order.
pub fn order_configs_by_success(
    configs: &[DiscoverySnmpConfig],
    success_counts: &HashMap<String, usize>,
) -> Vec<DiscoverySnmpConfig> {
    let mut indexed: Vec<(usize, DiscoverySnmpConfig)> =
        configs.iter().cloned().enumerate().collect();
    indexed.sort_by(|(idx_a, a), (idx_b, b)| {
        let count_a = success_counts.get(&a.id).copied().unwrap_or(0);
        let count_b = success_counts.get(&b.id).copied().unwrap_or(0);
        count_b.cmp(&count_a).then_with(|| idx_a.cmp(idx_b))
    });
    indexed.into_iter().map(|(_, cfg)| cfg).collect()
}

// ============================================================================
// 4. DiscoveryPing (`fping` batch + per-host `ping` fallback)
// ============================================================================

/// Computes sweep concurrency matching `SubnetScanner.getSweepConcurrency`.
pub fn get_sweep_concurrency(
    host_count: usize,
    max_concurrency: usize,
    override_conc: usize,
) -> usize {
    if override_conc > 0 {
        return override_conc.clamp(1, MAX_OVERRIDE_SWEEP_CONCURRENCY);
    }
    let sized =
        (host_count.saturating_mul(SECONDS_PER_DEAD_HOST)).div_ceil(TARGET_PASS_DURATION_SECS);
    sized
        .max(MIN_SWEEP_CONCURRENCY)
        .min(max_concurrency)
        .min(host_count.max(1))
}

/// Computes segment size matching `SubnetScanner.getSegmentSize`.
pub fn get_segment_size(concurrency: usize) -> usize {
    MIN_SEGMENT_SIZE.max(concurrency.saturating_mul(SEGMENT_WAVES))
}

/// Computes fping echo spacing matching `SubnetScanner.getIcmpBatchIntervalInMs`.
pub fn get_icmp_batch_interval_ms(icmp_concurrency: usize) -> u64 {
    let workers = u64::try_from(icmp_concurrency.max(1)).unwrap_or(1);
    1_000u64
        .div_ceil(workers)
        .clamp(1, FPING_DEFAULT_INTERVAL_MS)
}

/// Pings a batch of addresses using a single `fping` process (`DiscoveryPing.probeMany` parity).
/// Returns `Ok(None)` if `fping` is not installed (`NotFound`).
pub async fn probe_hosts_fping(
    hosts: &[String],
    interval_ms: u64,
    fping_bin: &str,
) -> Result<Option<HashSet<String>>, String> {
    if hosts.is_empty() {
        return Ok(Some(HashSet::new()));
    }
    let asked: HashSet<&str> = hosts.iter().map(String::as_str).collect();
    let interval = interval_ms.max(1);
    let sending_ms = (hosts.len() as u64)
        .saturating_mul(BATCH_ECHOES_PER_HOST)
        .saturating_mul(interval);
    let deadline_ms = sending_ms
        .saturating_mul(2)
        .saturating_add(BATCH_ECHOES_PER_HOST * BATCH_REPLY_TIMEOUT_MS)
        .saturating_add(BATCH_DEADLINE_SLACK_MS);

    let mut cmd = Command::new(fping_bin);
    cmd.args([
        "-a",
        "-q",
        "-r",
        &(BATCH_ECHOES_PER_HOST - 1).to_string(),
        "-B",
        "1",
        "-t",
        &BATCH_REPLY_TIMEOUT_MS.to_string(),
        "-i",
        &interval.to_string(),
        "-f",
        "-",
    ])
    .env("LANG", "C")
    .env("LC_ALL", "C")
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("could not spawn {fping_bin}: {err}")),
    };

    let mut input = String::with_capacity(hosts.len() * 16);
    for h in hosts {
        input.push_str(h);
        input.push('\n');
    }
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input.as_bytes()).await;
        let _ = stdin.shutdown().await;
    }

    let output =
        match tokio::time::timeout(Duration::from_millis(deadline_ms), child.wait_with_output())
            .await
        {
            Ok(Ok(out)) => out,
            Ok(Err(err)) => return Err(format!("fping wait error: {err}")),
            Err(_) => return Err("fping did not finish in time, so it was stopped.".to_string()),
        };

    let code = output.status.code();
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if !matches!(code, Some(0) | Some(1)) {
        return Err(format!(
            "fping stopped with {}. It said: {}",
            code.map(|c| c.to_string())
                .unwrap_or_else(|| "signal".to_string()),
            stderr
        ));
    }
    if !stderr.is_empty() {
        return Err(format!(
            "fping reported an error, so its answers were not used. It said: {stderr}"
        ));
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut answered = HashSet::new();
    for line in stdout.lines() {
        let host = line.trim();
        if host.is_empty() {
            continue;
        }
        if !asked.contains(host) {
            return Err(format!(
                "fping printed {host}, which it was not asked to ping, so its answers were not used."
            ));
        }
        answered.insert(host.to_string());
    }
    Ok(Some(answered))
}

/// Pings a single IPv4 host via OS `ping` (`DiscoveryPing.probe` parity).
/// Returns `Ok(true)` if alive, `Ok(false)` if unreachable, or `Err(...)` if `ping` is unusable.
pub async fn probe_host_ping(host: &str) -> Result<bool, String> {
    let mut cmd = Command::new("ping");
    #[cfg(target_os = "macos")]
    cmd.args(["-n", "-c", "1", "-W", "1000", "-t", "2", host]);
    #[cfg(not(target_os = "macos"))]
    cmd.args(["-n", "-c", "1", "-W", "1", "-w", "2", host]);
    cmd.env("LANG", "C")
        .env("LC_ALL", "C")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let output = match tokio::time::timeout(Duration::from_millis(2_500), cmd.output()).await {
        Ok(Ok(out)) => out,
        Ok(Err(err)) => {
            return Err(format!("ICMP ping is not usable: {err}"));
        }
        Err(_) => return Ok(false),
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = format!("{stdout}\n{stderr}").to_ascii_lowercase();
    if PING_FAILURE_MARKERS.iter().any(|m| combined.contains(m)) {
        let detail = if !stderr.trim().is_empty() {
            stderr.trim()
        } else {
            stdout.trim()
        };
        return Err(format!("ICMP ping is not usable: {detail}"));
    }
    Ok(output.status.success())
}

// ============================================================================
// 5. Reverse DNS Resolver (`ReverseDnsResolver.ts` parity)
// ============================================================================

/// Outcome of the post-sweep reverse DNS enrichment pass.
#[derive(Debug, Clone, Default)]
pub struct ReverseDnsOutcome {
    pub resolved_count: usize,
    pub address_count: usize,
    pub named_address_count: usize,
    pub not_looked_up_count: usize,
    pub failed_address_count: usize,
    pub is_time_budget_exhausted: bool,
    pub is_reverse_dns_available: bool,
    pub total_budget_ms: u64,
    pub failure_reason: Option<String>,
}

/// Computes the automatic reverse-DNS total budget in ms (`getReverseDnsTotalBudgetInMs` parity).
pub fn get_reverse_dns_total_budget_ms(
    address_count: usize,
    concurrency: usize,
    timeout_ms: u64,
) -> u64 {
    let conc = concurrency.max(1);
    let waves = u64::try_from(address_count.div_ceil(conc)).unwrap_or(u64::MAX);
    let base = waves.saturating_mul(timeout_ms.max(1));
    // 1.1x headroom without floating point precision issues.
    let with_headroom = base.saturating_add(base.div_ceil(10));
    with_headroom.clamp(
        DEFAULT_REVERSE_DNS_TOTAL_BUDGET_MS,
        MAX_AUTOMATIC_REVERSE_DNS_TOTAL_BUDGET_MS,
    )
}

/// Converts a canonical IPv4 address into `<d>.<c>.<b>.<a>.in-addr.arpa`.
pub fn to_reverse_lookup_name(ip: &str) -> Option<String> {
    let addr = ip.parse::<Ipv4Addr>().ok()?;
    if addr.to_string() != ip {
        return None;
    }
    let [a, b, c, d] = addr.octets();
    Some(format!("{d}.{c}.{b}.{a}.in-addr.arpa"))
}

fn load_hosts_file_map(path: &Path) -> HashMap<String, String> {
    let Ok(contents) = std::fs::read_to_string(path) else {
        return HashMap::new();
    };
    let mut map = HashMap::new();
    for line in contents.lines() {
        let stripped = line.split('#').next().unwrap_or("").trim();
        let mut parts = stripped.split_whitespace();
        let Some(ip) = parts.next() else { continue };
        if ip.parse::<Ipv4Addr>().is_err() {
            continue;
        }
        for candidate in parts {
            if let Some(name) = normalize_reverse_dns_name(candidate) {
                map.entry(ip.to_string()).or_insert(name);
                break;
            }
        }
    }
    map
}

#[derive(Debug, Clone)]
enum PtrAttempt {
    Named(String),
    NoRecord,
    UnusableName,
    Failure {
        status: &'static str,
        server_responded: bool,
        reason: String,
    },
}

async fn query_ptr_on_server(
    reverse_name: &str,
    server: SocketAddr,
    timeout: Duration,
) -> PtrAttempt {
    match query_dns_wire(server, reverse_name, DNS_PTR_TYPE, false, false, timeout).await {
        Ok(msg) => match msg.rcode {
            0 => {
                let mut saw_any = false;
                for ans in &msg.answers {
                    if ans.rtype == DNS_PTR_TYPE {
                        saw_any = true;
                        if let Some(clean) = normalize_reverse_dns_name(&ans.display_value) {
                            return PtrAttempt::Named(clean);
                        }
                    }
                }
                if saw_any {
                    PtrAttempt::UnusableName
                } else {
                    PtrAttempt::NoRecord
                }
            }
            3 => PtrAttempt::NoRecord, // NXDOMAIN
            2 => PtrAttempt::Failure {
                status: "server-failure",
                server_responded: true,
                reason: "SERVFAIL".to_string(),
            },
            5 => PtrAttempt::Failure {
                status: "refused",
                server_responded: true,
                reason: "REFUSED".to_string(),
            },
            other => PtrAttempt::Failure {
                status: "failed",
                server_responded: true,
                reason: format!("DNS RCODE {other}"),
            },
        },
        Err(DnsWireError::Transport(msg)) => {
            let lower = msg.to_ascii_lowercase();
            let status = if lower.contains("timed out") || lower.contains("timeout") {
                "timeout"
            } else if lower.contains("refused") || lower.contains("unreachable") {
                "unreachable"
            } else {
                "failed"
            };
            PtrAttempt::Failure {
                status,
                server_responded: false,
                reason: msg,
            }
        }
        Err(err) => PtrAttempt::Failure {
            status: "failed",
            server_responded: false,
            reason: err.to_string(),
        },
    }
}

/// Configuration knobs for [`attach_reverse_dns_hostnames`].
#[derive(Debug, Clone)]
pub struct ReverseDnsConfig {
    pub total_budget_override_ms: Option<u64>,
    pub timeout_ms: u64,
    pub retry_timeout_ms: u64,
    pub concurrency: usize,
    pub failure_budget: usize,
    pub servers_override: Option<Vec<SocketAddr>>,
    pub hosts_file_override: Option<std::path::PathBuf>,
}

impl Default for ReverseDnsConfig {
    fn default() -> Self {
        Self {
            total_budget_override_ms: None,
            timeout_ms: DEFAULT_REVERSE_DNS_TIMEOUT_MS,
            retry_timeout_ms: DEFAULT_REVERSE_DNS_RETRY_TIMEOUT_MS,
            concurrency: DEFAULT_REVERSE_DNS_CONCURRENCY,
            failure_budget: DEFAULT_REVERSE_DNS_FAILURE_BUDGET,
            servers_override: None,
            hosts_file_override: None,
        }
    }
}

/// Enriches `hosts` with `dns_hostname` (and `dns_hostname_status` when unnamed). Never fails.
pub async fn attach_reverse_dns_hostnames(
    hosts: &mut [DiscoveredHost],
    cfg: &ReverseDnsConfig,
) -> ReverseDnsOutcome {
    let mut distinct_ips: Vec<String> = Vec::new();
    let mut seen_ips: HashSet<String> = HashSet::new();
    for h in hosts.iter() {
        if seen_ips.insert(h.ip_address.clone()) {
            distinct_ips.push(h.ip_address.clone());
        }
    }
    let address_count = distinct_ips.len();
    let total_budget_ms = cfg
        .total_budget_override_ms
        .filter(|&v| v > 0)
        .unwrap_or_else(|| {
            get_reverse_dns_total_budget_ms(address_count, cfg.concurrency, cfg.timeout_ms)
        });
    if address_count == 0 {
        return ReverseDnsOutcome {
            is_reverse_dns_available: true,
            total_budget_ms,
            ..ReverseDnsOutcome::default()
        };
    }

    let hosts_map = match &cfg.hosts_file_override {
        Some(p) => load_hosts_file_map(p),
        None => load_hosts_file_map(Path::new("/etc/hosts")),
    };

    let servers: Vec<SocketAddr> = match &cfg.servers_override {
        Some(list) => list.clone(),
        None => system_dns_servers(Path::new("/etc/resolv.conf")).await,
    };
    let primary = servers.first().copied();
    let retry_servers: Vec<SocketAddr> = servers
        .into_iter()
        .take(MAX_REVERSE_DNS_RETRY_SERVERS)
        .collect();

    let mut name_by_ip: HashMap<String, String> = HashMap::new();
    let mut status_by_ip: HashMap<String, &'static str> = HashMap::new();
    let mut to_query: Vec<String> = Vec::new();

    for ip in &distinct_ips {
        if let Some(local_name) = hosts_map.get(ip) {
            name_by_ip.insert(ip.clone(), local_name.clone());
        } else {
            to_query.push(ip.clone());
        }
    }

    let deadline = Instant::now() + Duration::from_millis(total_budget_ms);
    let mut is_time_budget_exhausted = false;
    let mut is_reverse_dns_available = true;
    let mut any_server_response = false;
    let mut silence_failures = 0usize;
    let mut first_failure_reason: Option<String> = None;
    let mut failed_for_retry: Vec<String> = Vec::new();
    let mut not_looked_up = 0usize;

    let conc = cfg.concurrency.max(1);
    let timeout = Duration::from_millis(cfg.timeout_ms.max(1));

    // Pass 1: wave-by-wave against primary nameserver.
    let mut idx = 0usize;
    while idx < to_query.len() {
        if Instant::now() >= deadline {
            is_time_budget_exhausted = true;
            for skipped in &to_query[idx..] {
                status_by_ip.insert(skipped.clone(), "skipped-time-budget");
                not_looked_up += 1;
            }
            break;
        }
        if !any_server_response && silence_failures >= cfg.failure_budget {
            is_reverse_dns_available = false;
            for skipped in &to_query[idx..] {
                status_by_ip.insert(skipped.clone(), "skipped-no-resolver");
                not_looked_up += 1;
            }
            break;
        }
        let end = (idx + conc).min(to_query.len());
        let wave = &to_query[idx..end];
        let results: Vec<(String, PtrAttempt)> = stream::iter(wave.iter().cloned())
            .map(|ip| async move {
                let attempt = match (to_reverse_lookup_name(&ip), primary) {
                    (Some(rev), Some(srv)) => query_ptr_on_server(&rev, srv, timeout).await,
                    (None, _) => PtrAttempt::Failure {
                        status: "failed",
                        server_responded: true,
                        reason: "invalid IPv4 address".to_string(),
                    },
                    (_, None) => PtrAttempt::Failure {
                        status: "unreachable",
                        server_responded: false,
                        reason: "no DNS nameserver configured".to_string(),
                    },
                };
                (ip, attempt)
            })
            .buffer_unordered(conc)
            .collect()
            .await;

        for (ip, attempt) in results {
            match attempt {
                PtrAttempt::Named(name) => {
                    any_server_response = true;
                    name_by_ip.insert(ip, name);
                }
                PtrAttempt::NoRecord => {
                    any_server_response = true;
                    status_by_ip.insert(ip, "no-record");
                }
                PtrAttempt::UnusableName => {
                    any_server_response = true;
                    status_by_ip.insert(ip, "unusable-name");
                }
                PtrAttempt::Failure {
                    status,
                    server_responded,
                    reason,
                } => {
                    if server_responded {
                        any_server_response = true;
                    } else {
                        silence_failures += 1;
                    }
                    if first_failure_reason.is_none() {
                        first_failure_reason = Some(truncate_str(&reason, 200));
                    }
                    status_by_ip.insert(ip.clone(), status);
                    failed_for_retry.push(ip);
                }
            }
        }
        idx = end;
    }

    // Pass 2: retry failed addresses walking up to 3 configured servers with longer timeout.
    if !failed_for_retry.is_empty()
        && is_reverse_dns_available
        && !is_time_budget_exhausted
        && !retry_servers.is_empty()
    {
        let retry_timeout = Duration::from_millis(cfg.retry_timeout_ms.max(1));
        let mut r_idx = 0usize;
        while r_idx < failed_for_retry.len() {
            if Instant::now() >= deadline {
                break;
            }
            let r_end = (r_idx + conc).min(failed_for_retry.len());
            let wave = &failed_for_retry[r_idx..r_end];
            let retry_srv_ref = &retry_servers;
            let results: Vec<(String, PtrAttempt)> = stream::iter(wave.iter().cloned())
                .map(|ip| async move {
                    let Some(rev) = to_reverse_lookup_name(&ip) else {
                        return (
                            ip,
                            PtrAttempt::Failure {
                                status: "failed",
                                server_responded: true,
                                reason: "invalid IPv4 address".to_string(),
                            },
                        );
                    };
                    let mut first_err: Option<PtrAttempt> = None;
                    for (srv_idx, &srv) in retry_srv_ref.iter().enumerate() {
                        let res = query_ptr_on_server(&rev, srv, retry_timeout).await;
                        match &res {
                            PtrAttempt::Named(_) | PtrAttempt::UnusableName => {
                                return (ip, res);
                            }
                            PtrAttempt::NoRecord if srv_idx == 0 => {
                                return (ip, res);
                            }
                            PtrAttempt::NoRecord => {}
                            PtrAttempt::Failure { .. } => {
                                if first_err.is_none() {
                                    first_err = Some(res);
                                }
                            }
                        }
                    }
                    (
                        ip,
                        first_err.unwrap_or(PtrAttempt::Failure {
                            status: "failed",
                            server_responded: false,
                            reason: "retry failed".to_string(),
                        }),
                    )
                })
                .buffer_unordered(conc)
                .collect()
                .await;

            for (ip, attempt) in results {
                match attempt {
                    PtrAttempt::Named(name) => {
                        status_by_ip.remove(&ip);
                        name_by_ip.insert(ip, name);
                    }
                    PtrAttempt::NoRecord => {
                        status_by_ip.insert(ip, "no-record");
                    }
                    PtrAttempt::UnusableName => {
                        status_by_ip.insert(ip, "unusable-name");
                    }
                    PtrAttempt::Failure { status, .. } => {
                        status_by_ip.insert(ip, status);
                    }
                }
            }
            r_idx = r_end;
        }
    }

    let mut resolved_count = 0usize;
    for host in hosts.iter_mut() {
        if let Some(name) = name_by_ip.get(&host.ip_address) {
            host.dns_hostname = Some(name.clone());
            host.dns_hostname_status = None;
            resolved_count += 1;
        } else if !host.has_usable_sys_name() {
            if let Some(&status) = status_by_ip.get(&host.ip_address) {
                host.dns_hostname_status = Some(status.to_string());
            }
        }
    }

    let failed_address_count = status_by_ip
        .values()
        .filter(|&&st| {
            matches!(
                st,
                "timeout" | "server-failure" | "refused" | "unreachable" | "failed"
            )
        })
        .count();

    ReverseDnsOutcome {
        resolved_count,
        address_count,
        named_address_count: name_by_ip.len(),
        not_looked_up_count: not_looked_up,
        failed_address_count,
        is_time_budget_exhausted,
        is_reverse_dns_available,
        total_budget_ms,
        failure_reason: first_failure_reason,
    }
}

// ============================================================================
// 6. NetBIOS NBSTAT Resolver (`NetbiosNameResolver.ts` parity)
// ============================================================================

/// Outcome of the post-sweep NetBIOS NBSTAT enrichment pass.
#[derive(Debug, Clone, Default)]
pub struct NetbiosOutcome {
    pub resolved_count: usize,
    pub candidate_address_count: usize,
    pub named_address_count: usize,
    pub eligible_address_count: usize,
    pub queried_address_count: usize,
    pub is_host_cap_reached: bool,
    pub max_hosts: usize,
    pub is_time_budget_exhausted: bool,
    pub total_budget_ms: u64,
    pub failure_reason: Option<String>,
}

/// Computes the automatic NetBIOS total budget in ms (`getNetbiosTotalBudgetInMs` parity).
pub fn get_netbios_total_budget_ms(
    target_count: usize,
    send_interval_ms: u64,
    per_host_timeout_ms: u64,
    retry_passes: usize,
) -> u64 {
    let passes = u64::try_from(1 + retry_passes).unwrap_or(2);
    let one_pass = u64::try_from(target_count.saturating_sub(1))
        .unwrap_or(0)
        .saturating_mul(send_interval_ms)
        .saturating_add(per_host_timeout_ms);
    let base = passes.saturating_mul(one_pass);
    // 1.25x headroom.
    let with_headroom = base.saturating_add(base.div_ceil(4));
    with_headroom.clamp(
        DEFAULT_NETBIOS_TOTAL_BUDGET_MS,
        MAX_AUTOMATIC_NETBIOS_TOTAL_BUDGET_MS,
    )
}

/// Configuration knobs for [`attach_netbios_names`].
#[derive(Debug, Clone)]
pub struct NetbiosConfig {
    pub port: u16,
    pub per_host_timeout_ms: u64,
    pub send_interval_ms: u64,
    pub max_hosts: usize,
    pub retry_passes: usize,
    pub total_budget_override_ms: Option<u64>,
    /// Test-only override allowing 127.0.0.1 loopback responders. Production always sets `false`.
    pub allow_loopback_for_tests: bool,
}

impl Default for NetbiosConfig {
    fn default() -> Self {
        Self {
            port: NETBIOS_NAME_SERVICE_PORT,
            per_host_timeout_ms: DEFAULT_NETBIOS_PER_HOST_TIMEOUT_MS,
            send_interval_ms: DEFAULT_NETBIOS_SEND_INTERVAL_MS,
            max_hosts: DEFAULT_NETBIOS_MAX_HOSTS,
            retry_passes: DEFAULT_NETBIOS_RETRY_PASSES,
            total_budget_override_ms: None,
            allow_loopback_for_tests: false,
        }
    }
}

struct NetbiosHostState {
    addr: SocketAddr,
    tx_id: u16,
    query: [u8; NBSTAT_QUERY_LENGTH],
    has_queried: bool,
    has_responded: bool,
    send_count: usize,
    failed_send_count: usize,
    resolved_name: Option<String>,
}

/// Enriches hosts without a usable `sys_name` via unicast UDP NBSTAT. Never fails.
pub async fn attach_netbios_names(
    hosts: &mut [DiscoveredHost],
    cfg: &NetbiosConfig,
) -> NetbiosOutcome {
    // Ask every host with no usable SNMP sysName, prioritizing hosts that also have no PTR name first.
    let mut candidate_ips: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for pass_unnamed_only in [true, false] {
        for h in hosts.iter() {
            if h.has_usable_sys_name() {
                continue;
            }
            let has_dns = h.dns_hostname.is_some();
            if pass_unnamed_only && has_dns {
                continue;
            }
            if seen.insert(h.ip_address.clone()) {
                candidate_ips.push(h.ip_address.clone());
            }
        }
    }

    let candidate_address_count = candidate_ips.len();
    let max_hosts = cfg.max_hosts.max(1);
    let mut eligible_ips = Vec::new();
    let mut status_by_ip: HashMap<String, &'static str> = HashMap::new();

    for ip in &candidate_ips {
        let allowed = is_netbios_query_address_allowed(ip)
            || (cfg.allow_loopback_for_tests && ip == "127.0.0.1");
        if allowed {
            eligible_ips.push(ip.clone());
        } else {
            status_by_ip.insert(ip.clone(), "skipped-ineligible-address");
        }
    }

    let eligible_address_count = eligible_ips.len();
    let is_host_cap_reached = eligible_address_count > max_hosts;
    let target_ips: Vec<String> = if is_host_cap_reached {
        for capped in &eligible_ips[max_hosts..] {
            status_by_ip.insert(capped.clone(), "skipped-host-cap");
        }
        eligible_ips[..max_hosts].to_vec()
    } else {
        eligible_ips
    };

    let total_budget_ms = cfg.total_budget_override_ms.unwrap_or_else(|| {
        get_netbios_total_budget_ms(
            target_ips.len(),
            cfg.send_interval_ms,
            cfg.per_host_timeout_ms,
            cfg.retry_passes,
        )
    });

    if target_ips.is_empty() {
        apply_netbios_results(hosts, &HashMap::new(), &status_by_ip);
        return NetbiosOutcome {
            candidate_address_count,
            eligible_address_count,
            is_host_cap_reached,
            max_hosts,
            total_budget_ms,
            ..NetbiosOutcome::default()
        };
    }

    let sock = match UdpSocket::bind("0.0.0.0:0").await {
        Ok(s) => s,
        Err(err) => {
            for ip in &target_ips {
                status_by_ip.insert(ip.clone(), "skipped");
            }
            apply_netbios_results(hosts, &HashMap::new(), &status_by_ip);
            return NetbiosOutcome {
                candidate_address_count,
                eligible_address_count,
                is_host_cap_reached,
                max_hosts,
                total_budget_ms,
                failure_reason: Some(truncate_str(&err.to_string(), 200)),
                ..NetbiosOutcome::default()
            };
        }
    };

    let mut states: HashMap<String, NetbiosHostState> = HashMap::with_capacity(target_ips.len());
    for ip in &target_ips {
        if let Ok(v4) = ip.parse::<Ipv4Addr>() {
            let tx_id: u16 = rand::thread_rng().gen();
            states.insert(
                ip.clone(),
                NetbiosHostState {
                    addr: SocketAddr::from((v4, cfg.port)),
                    tx_id,
                    query: encode_nbstat_query(tx_id),
                    has_queried: false,
                    has_responded: false,
                    send_count: 0,
                    failed_send_count: 0,
                    resolved_name: None,
                },
            );
        }
    }

    let deadline = Instant::now() + Duration::from_millis(total_budget_ms);
    let mut is_time_budget_exhausted = false;
    let mut buf = [0u8; 2048];
    let total_passes = 1 + cfg.retry_passes;

    for _pass in 0..total_passes {
        let pending_ips: Vec<String> = target_ips
            .iter()
            .filter(|ip| states.get(*ip).is_some_and(|st| !st.has_responded))
            .cloned()
            .collect();
        if pending_ips.is_empty() {
            break;
        }
        for (i, ip) in pending_ips.iter().enumerate() {
            if Instant::now() >= deadline {
                is_time_budget_exhausted = true;
                break;
            }
            if let Some(st) = states.get_mut(ip) {
                if st.has_responded {
                    continue;
                }
                st.send_count += 1;
                match sock.send_to(&st.query, st.addr).await {
                    Ok(_) => st.has_queried = true,
                    Err(_) => st.failed_send_count += 1,
                }
            }
            // Drain replies while pacing sends so kernel buffers don't drop datagrams.
            if i + 1 < pending_ips.len() && cfg.send_interval_ms > 0 {
                let pace_until =
                    (Instant::now() + Duration::from_millis(cfg.send_interval_ms)).min(deadline);
                drain_nbstat_replies(&sock, &mut buf, &mut states, cfg.port, pace_until).await;
            } else {
                drain_nbstat_replies_nonblocking(&sock, &mut buf, &mut states, cfg.port);
            }
        }
        if is_time_budget_exhausted {
            break;
        }
        let listen_until =
            (Instant::now() + Duration::from_millis(cfg.per_host_timeout_ms)).min(deadline);
        drain_nbstat_replies(&sock, &mut buf, &mut states, cfg.port, listen_until).await;
        if Instant::now() >= deadline && states.values().any(|st| !st.has_responded) {
            is_time_budget_exhausted = true;
            break;
        }
    }

    let mut name_by_ip: HashMap<String, String> = HashMap::new();
    let mut queried_address_count = 0usize;
    for (ip, st) in states {
        if st.has_queried {
            queried_address_count += 1;
        }
        if let Some(name) = st.resolved_name {
            name_by_ip.insert(ip, name);
        } else if st.has_responded {
            status_by_ip.insert(ip, "no-usable-name");
        } else if st.send_count == 0 {
            status_by_ip.insert(ip, "skipped");
        } else if st.failed_send_count >= st.send_count {
            status_by_ip.insert(ip, "send-failed");
        } else {
            status_by_ip.insert(ip, "no-reply");
        }
    }

    let resolved_count = apply_netbios_results(hosts, &name_by_ip, &status_by_ip);
    NetbiosOutcome {
        resolved_count,
        candidate_address_count,
        named_address_count: name_by_ip.len(),
        eligible_address_count,
        queried_address_count,
        is_host_cap_reached,
        max_hosts,
        is_time_budget_exhausted,
        total_budget_ms,
        failure_reason: None,
    }
}

fn process_nbstat_datagram(
    datagram: &[u8],
    peer: SocketAddr,
    expected_port: u16,
    states: &mut HashMap<String, NetbiosHostState>,
) {
    if peer.port() != expected_port {
        return;
    }
    let ip = peer.ip().to_string();
    let Some(st) = states.get_mut(&ip) else {
        return;
    };
    if st.has_responded {
        return;
    }
    let Some(parsed) = parse_nbstat_response(datagram) else {
        return;
    };
    if parsed.transaction_id != st.tx_id {
        return;
    }
    st.has_responded = true;
    st.resolved_name = choose_netbios_name(&parsed.names);
}

fn drain_nbstat_replies_nonblocking(
    sock: &UdpSocket,
    buf: &mut [u8],
    states: &mut HashMap<String, NetbiosHostState>,
    expected_port: u16,
) {
    while let Ok((len, peer)) = sock.try_recv_from(buf) {
        process_nbstat_datagram(&buf[..len], peer, expected_port, states);
    }
}

async fn drain_nbstat_replies(
    sock: &UdpSocket,
    buf: &mut [u8],
    states: &mut HashMap<String, NetbiosHostState>,
    expected_port: u16,
    until: Instant,
) {
    while states.values().any(|st| !st.has_responded) {
        let now = Instant::now();
        if now >= until {
            break;
        }
        let rem = until.saturating_duration_since(now);
        match tokio::time::timeout(rem, sock.recv_from(buf)).await {
            Ok(Ok((len, peer))) => {
                process_nbstat_datagram(&buf[..len], peer, expected_port, states);
            }
            Ok(Err(_)) | Err(_) => break,
        }
    }
}

fn apply_netbios_results(
    hosts: &mut [DiscoveredHost],
    name_by_ip: &HashMap<String, String>,
    status_by_ip: &HashMap<String, &'static str>,
) -> usize {
    let mut resolved = 0usize;
    for h in hosts.iter_mut() {
        if h.has_usable_sys_name() {
            continue;
        }
        if let Some(name) = name_by_ip.get(&h.ip_address) {
            h.netbios_name = Some(name.clone());
            h.netbios_name_status = None;
            resolved += 1;
        } else if let Some(&st) = status_by_ip.get(&h.ip_address) {
            h.netbios_name_status = Some(st.to_string());
        }
    }
    resolved
}

fn stamp_netbios_skipped_global_probe(hosts: &mut [DiscoveredHost]) -> usize {
    let mut count = 0usize;
    for h in hosts.iter_mut() {
        if !h.has_usable_sys_name() && h.dns_hostname.is_none() && h.netbios_name.is_none() {
            h.netbios_name_status = Some("skipped-global-probe".to_string());
            count += 1;
        }
    }
    count
}

fn count_unnamed_hosts_whose_rdns_failed(hosts: &[DiscoveredHost]) -> usize {
    let mut ips = HashSet::new();
    for h in hosts {
        if !h.has_usable_sys_name() && h.dns_hostname.is_none() && h.netbios_name.is_none() {
            if let Some(st) = h.dns_hostname_status.as_deref() {
                if matches!(
                    st,
                    "timeout" | "server-failure" | "refused" | "unreachable" | "failed"
                ) {
                    ips.insert(h.ip_address.as_str());
                }
            }
        }
    }
    ips.len()
}

// ============================================================================
// 7. SubnetScanner, Progress Reporting, and Status Messages
// ============================================================================

/// Incremental snapshot emitted during a discovery sweep (`SubnetScanProgress` parity).
#[derive(Debug, Clone)]
pub struct SubnetScanProgress {
    pub swept_host_count: usize,
    pub phase: &'static str,
    pub phase_completed_host_count: usize,
    pub phase_total_host_count: usize,
    pub total_host_count: usize,
    pub discovered_hosts: Vec<DiscoveredHost>,
    pub snmp_responder_count: usize,
    pub responded_to_ping_count: Option<usize>,
    pub is_icmp_only_sweep: bool,
}

/// Complete sweep result before/after post-sweep enrichment (`SubnetScanResult` parity).
#[derive(Debug, Clone)]
pub struct SubnetScanResult {
    pub discovered_hosts: Vec<DiscoveredHost>,
    pub scanned_host_count: usize,
    pub scanned_ports: Vec<u16>,
    pub responder_count_by_config_id: BTreeMap<String, usize>,
    pub responded_to_ping_count: Option<usize>,
    pub snmp_error_host_count: usize,
    pub most_common_snmp_error: Option<String>,
    pub icmp_filtered_fallback_host_count: usize,
    pub is_icmp_only_sweep: bool,
    pub is_icmp_sweep_incomplete: bool,
    pub reverse_dns_outcome: Option<ReverseDnsOutcome>,
    pub netbios_outcome: Option<NetbiosOutcome>,
    pub is_netbios_lookup_skipped_on_global_probe: bool,
}

/// Sweep execution parameters.
#[derive(Debug, Clone)]
pub struct SubnetScanParams {
    pub cidr: String,
    pub is_snmp_enabled: bool,
    pub snmp_configs: Vec<DiscoverySnmpConfig>,
    pub max_concurrency_override: usize,
    pub snmp_timeout_ms: u64,
    pub fping_bin: String,
    /// Optional test override to skip spawning OS `fping`/`ping` when testing SNMP/progress logic.
    pub force_ping_unavailable_for_tests: bool,
}

fn ip_sort_key(ip: &str) -> u32 {
    ip.parse::<Ipv4Addr>().map(u32::from).unwrap_or(u32::MAX)
}

fn sort_hosts_by_address(hosts: &mut [DiscoveredHost]) {
    hosts.sort_by_key(|h| ip_sort_key(&h.ip_address));
}

fn truncate_str(s: &str, max_chars: usize) -> String {
    let trimmed = s.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(max_chars).collect();
    out.push('…');
    out
}

fn clip_status_message(s: &str) -> String {
    if s.chars().count() <= MAX_STATUS_MESSAGE_LEN {
        return s.to_string();
    }
    let mut out: String = s.chars().take(MAX_STATUS_MESSAGE_LEN - 1).collect();
    out.push('…');
    out
}

/// Computes SHA-256 hex digest of the serialized host list (`getHostListDigest` parity).
pub fn host_list_digest(hosts: &[DiscoveredHost]) -> String {
    let json = serde_json::to_vec(hosts).unwrap_or_default();
    let digest = Sha256::digest(&json);
    let mut hex = String::with_capacity(64);
    for b in digest {
        let _ = write!(&mut hex, "{b:02x}");
    }
    hex
}

/// Builds the operator-facing in-progress status message (`buildScanProgressMessage` parity).
pub fn build_scan_progress_message(progress: &SubnetScanProgress) -> String {
    let swept = format_number_en_us(progress.swept_host_count as u64);
    let total = format_number_en_us(progress.total_host_count as u64);
    let phase_label = match progress.phase {
        "icmp" => "Checking ping reachability",
        "snmp" => "Checking SNMP credentials",
        "snmp-fallback" => "Checking SNMP on addresses that did not answer ping",
        _ => "",
    };
    let phase_msg = if phase_label.is_empty() {
        String::new()
    } else {
        format!(
            "{phase_label} ({} of {}). ",
            format_number_en_us(progress.phase_completed_host_count as u64),
            format_number_en_us(progress.phase_total_host_count as u64),
        )
    };
    if progress.is_icmp_only_sweep {
        return clip_status_message(&format!(
            "Scan in progress: {swept} of {total} addresses swept so far. {phase_msg}{} answered ICMP ping (Scan method is ICMP, so no SNMP). These results update as the sweep continues.",
            progress.responded_to_ping_count.unwrap_or(0),
        ));
    }
    let ping_part = match progress.responded_to_ping_count {
        None => "the ICMP pre-sweep is unavailable on this probe, so every address is being probed over SNMP".to_string(),
        Some(n) => format!("{n} answered ICMP ping"),
    };
    clip_status_message(&format!(
        "Scan in progress: {swept} of {total} addresses swept so far. {phase_msg}{ping_part}, {} answered SNMP. These results update as the sweep continues.",
        progress.snmp_responder_count,
    ))
}

/// Builds the final operator-facing status summary (`buildScanStatusMessage` parity), <= 500 chars.
pub fn build_scan_status_message(
    result: &SubnetScanResult,
    snmp_configs: &[DiscoverySnmpConfig],
) -> String {
    let snmp_responders = result
        .discovered_hosts
        .iter()
        .filter(|h| h.snmp_reachable)
        .count();
    let mut parts: Vec<String> = Vec::new();

    if result.is_icmp_only_sweep {
        let alive = result.responded_to_ping_count.unwrap_or(0);
        if result.is_icmp_sweep_incomplete {
            parts.push(
                "This ping sweep stopped early - the probe could not keep sending ICMP echo requests, so an unknown part of the range was never checked. The hosts reported are the ones confirmed before it stopped.".to_string(),
            );
        }
        parts.push(format!(
            "Swept {} hosts with ICMP ping only (Scan method is ICMP, so no SNMP): {alive} answered ping.",
            result.scanned_host_count,
        ));
        if alive == 0 {
            parts.push(
                "Nothing answered ICMP ping. Check that this probe can reach the range and that ICMP echo is permitted to it.".to_string(),
            );
        }
    } else {
        if let Some(ping_count) = result.responded_to_ping_count {
            parts.push(format!(
                "Swept {} hosts: {ping_count} answered ICMP ping, {snmp_responders} answered SNMP.",
                result.scanned_host_count,
            ));
        } else {
            parts.push(format!(
                "Swept {} hosts via SNMP (ICMP pre-sweep unavailable on this probe): {snmp_responders} answered SNMP.",
                result.scanned_host_count,
            ));
        }

        if result.icmp_filtered_fallback_host_count > 0 {
            parts.push(format!(
                "No host answered SNMP among those that replied to ICMP, so all {} ICMP-silent hosts were probed over SNMP as well (ICMP is likely filtered on this network).",
                result.icmp_filtered_fallback_host_count,
            ));
        }

        if result.snmp_error_host_count > 0 {
            if let Some(err) = &result.most_common_snmp_error {
                parts.push(format!(
                    "{} host(s) replied with an SNMP error rather than silence; most common: {err}.",
                    result.snmp_error_host_count,
                ));
            }
        }

        if snmp_configs.len() > 1 {
            let mut answered = Vec::new();
            let mut silent = Vec::new();
            for cfg in snmp_configs {
                let count = result
                    .responder_count_by_config_id
                    .get(&cfg.id)
                    .copied()
                    .unwrap_or(0);
                if count > 0 {
                    answered.push(format!("{} on {count}", cfg.label));
                } else {
                    silent.push(cfg.label.clone());
                }
            }
            if !answered.is_empty() {
                parts.push(format!("Answered by credentials: {}.", answered.join(", ")));
            }
            if !silent.is_empty() {
                parts.push(format!("No host answered: {}.", silent.join(", ")));
            }
        }

        if snmp_responders == 0 && result.snmp_error_host_count == 0 {
            let ports: Vec<String> = if result.scanned_ports.is_empty() {
                vec!["161".to_string()]
            } else {
                result
                    .scanned_ports
                    .iter()
                    .map(ToString::to_string)
                    .collect()
            };
            let port_list = ports.join(", ");
            let label = if ports.len() > 1 { "ports" } else { "port" };
            parts.push(format!(
                "Nothing answered SNMP on {label} {port_list}. Check that this probe can reach the range, that UDP/{port_list} is permitted to it, and that the devices' SNMP ACL allows the probe's IP address."
            ));
        }
    }

    // Append host naming notes if Reverse DNS or NetBIOS was cut short or refused.
    if let Some(rdns) = &result.reverse_dns_outcome {
        if rdns.address_count > 0 {
            if !rdns.is_reverse_dns_available {
                let reason = rdns
                    .failure_reason
                    .as_deref()
                    .map(|r| format!(" ({r})"))
                    .unwrap_or_default();
                parts.push(format!(
                    "Reverse DNS lookups from this probe got no answers{reason} - check the probe's DNS resolver and the reverse DNS zone for this range."
                ));
            } else {
                if rdns.is_time_budget_exhausted {
                    parts.push(format!(
                        "Reverse DNS hit its time limit after naming {} of {} hosts.",
                        rdns.named_address_count, rdns.address_count
                    ));
                }
                if rdns.failed_address_count > 0 {
                    parts.push(format!(
                        "Reverse DNS lookups failed for {} of {} hosts; rescan to retry.",
                        rdns.failed_address_count, rdns.address_count
                    ));
                }
            }
        }
    }

    if result.is_netbios_lookup_skipped_on_global_probe {
        parts.push(
            "NetBIOS names were not looked up: this is a global probe, and global probes never send NetBIOS queries.".to_string(),
        );
    } else if let Some(nb) = &result.netbios_outcome {
        if nb.is_host_cap_reached {
            let left_out = nb.eligible_address_count.saturating_sub(nb.max_hosts);
            parts.push(format!(
                "NetBIOS lookups are capped at {} hosts per scan, so {left_out} were not asked.",
                nb.max_hosts
            ));
        }
        if let Some(reason) = &nb.failure_reason {
            parts.push(format!(
                "NetBIOS lookups stopped because the probe's UDP socket failed ({reason})."
            ));
        } else if nb.is_time_budget_exhausted {
            parts.push(format!(
                "NetBIOS hit its time limit after naming {} hosts.",
                nb.named_address_count
            ));
        }
    }

    clip_status_message(&parts.join(" "))
}

fn is_snmp_timeout_error(msg: &str) -> bool {
    let lower = msg.to_ascii_lowercase();
    lower.contains("timed out") || lower.contains("timeout")
}

async fn probe_host_with_snmp_config(
    host: &str,
    cfg: &DiscoverySnmpConfig,
    timeout_ms: u64,
) -> (Option<DiscoveredHost>, Option<String>) {
    let poll_cfg = SnmpPollConfig {
        hostname: host.to_string(),
        port: cfg.port,
        version: cfg.version,
        community: cfg.community.clone(),
        v3_auth: cfg.v3_auth.clone(),
        oids: Vec::new(),
        tables: Vec::new(),
        monitor_interfaces: false,
        collect_transceivers: false,
        collect_endpoints: false,
        timeout: Duration::from_millis(timeout_ms.max(200)),
        retries: 0,
        read_system_info: true,
        get_chunk_size: 20,
        inventory_cache_key: None,
    };
    let res = poll_snmp_monitor(&poll_cfg).await;
    if res.is_online {
        let sys = res.system_info.as_ref();
        let entity = res.entity_info.as_ref();
        let discovered = DiscoveredHost {
            ip_address: host.to_string(),
            sys_name: sys.and_then(|s| s.sys_name.clone()),
            sys_descr: sys.and_then(|s| s.sys_descr.clone()),
            dns_hostname: None,
            netbios_name: None,
            dns_hostname_status: None,
            netbios_name_status: None,
            sys_object_id: sys.and_then(|s| s.sys_object_id.clone()),
            sys_location: sys.and_then(|s| s.sys_location.clone()),
            sys_contact: sys.and_then(|s| s.sys_contact.clone()),
            sys_up_time_seconds: sys.and_then(|s| s.sys_up_time_seconds),
            snmp_reachable: true,
            snmp_config_id: Some(cfg.id.clone()),
            mac_address: None,
            model: entity
                .and_then(|v| v.get("modelName"))
                .and_then(Value::as_str)
                .map(ToString::to_string),
            serial_number: entity
                .and_then(|v| v.get("serialNumber"))
                .and_then(Value::as_str)
                .map(ToString::to_string),
            firmware_version: entity
                .and_then(|v| v.get("firmwareRev").or_else(|| v.get("softwareRev")))
                .and_then(Value::as_str)
                .map(ToString::to_string),
        };
        return (Some(discovered), None);
    }
    let err = if !res.failure_cause.trim().is_empty() && !is_snmp_timeout_error(&res.failure_cause)
    {
        Some(truncate_str(&res.failure_cause, SNMP_ERROR_EXCERPT_LEN))
    } else {
        None
    };
    (None, err)
}

/// Runs the segmented ICMP + multi-credential SNMP sweep (`SubnetScanner.scan` parity).
pub async fn sweep_subnet<F>(
    params: &SubnetScanParams,
    cancel: Arc<AtomicBool>,
    mut on_progress: F,
) -> Result<SubnetScanResult, String>
where
    F: FnMut(SubnetScanProgress) + Send,
{
    let hosts = validate_and_expand_scan_target(&params.cidr, MAX_SCAN_HOSTS)?;
    if hosts.is_empty() {
        return Err(format!(
            "Scan target expands to no addresses: {}",
            params.cidr
        ));
    }
    if params.is_snmp_enabled && params.snmp_configs.is_empty() {
        return Err(
            "This scan has no SNMP credentials to try. Edit the scan and add at least one set, or choose ICMP to run it as a ping sweep."
                .to_string(),
        );
    }

    let icmp_concurrency = get_sweep_concurrency(
        hosts.len(),
        MAX_ICMP_SWEEP_CONCURRENCY,
        params.max_concurrency_override,
    );
    let snmp_concurrency = get_sweep_concurrency(
        hosts.len(),
        MAX_SNMP_SWEEP_CONCURRENCY,
        params.max_concurrency_override,
    );
    let segment_size = get_segment_size(icmp_concurrency.max(snmp_concurrency));
    let icmp_batch_host_count = segment_size * (ICMP_BATCH_SIZE / segment_size).max(1);
    let icmp_batch_interval_ms = get_icmp_batch_interval_ms(icmp_concurrency);

    let mut is_ping_available = !params.force_ping_unavailable_for_tests;
    let mut ping_failure_reason = String::new();
    let mut is_batch_ping_available = !params.force_ping_unavailable_for_tests;
    let mut batch_pinged_until = 0usize;
    let mut batch_answered: HashSet<String> = HashSet::new();

    let ping_alive: Arc<Mutex<HashSet<String>>> = Arc::default();
    let discovered: Arc<Mutex<Vec<DiscoveredHost>>> = Arc::default();
    let probed_hosts: Arc<Mutex<HashSet<String>>> = Arc::default();
    let swept_hosts: Arc<Mutex<HashSet<String>>> = Arc::default();
    let snmp_error_counts: Arc<Mutex<HashMap<String, usize>>> = Arc::default();
    let success_by_config: Arc<Mutex<HashMap<String, usize>>> = Arc::new(Mutex::new(
        params
            .snmp_configs
            .iter()
            .map(|c| (c.id.clone(), 0usize))
            .collect(),
    ));
    let snmp_responder_count = Arc::new(AtomicUsize::new(0));
    let snmp_error_host_count = Arc::new(AtomicUsize::new(0));

    let mut segment_start = 0usize;
    while segment_start < hosts.len() {
        if cancel.load(Ordering::Relaxed) {
            return Err("Scan cancelled.".to_string());
        }
        let segment_end = (segment_start + segment_size).min(hosts.len());
        let segment = &hosts[segment_start..segment_end];

        // Phase 1: ICMP pre-sweep (fping batch -> per-host ping fallback).
        if is_ping_available {
            let mut pinged_in_batch = false;
            if is_batch_ping_available {
                if segment_start >= batch_pinged_until {
                    let batch_end = (segment_start + icmp_batch_host_count).min(hosts.len());
                    match probe_hosts_fping(
                        &hosts[segment_start..batch_end],
                        icmp_batch_interval_ms,
                        &params.fping_bin,
                    )
                    .await
                    {
                        Ok(Some(ans)) => {
                            batch_answered = ans;
                            batch_pinged_until = batch_end;
                            pinged_in_batch = true;
                        }
                        Ok(None) => {
                            is_batch_ping_available = false;
                        }
                        Err(err) => {
                            tracing::warn!(error = %err, "fping batch sweep failed; falling back to per-host ping");
                            is_batch_ping_available = false;
                        }
                    }
                } else {
                    pinged_in_batch = true;
                }
            }

            if pinged_in_batch {
                let mut alive_g = ping_alive.lock();
                let mut disc_g = discovered.lock();
                let mut swept_g = swept_hosts.lock();
                for host in segment {
                    if batch_answered.contains(host) {
                        alive_g.insert(host.clone());
                        if !params.is_snmp_enabled {
                            disc_g.push(DiscoveredHost::ping_only(host.clone()));
                            swept_g.insert(host.clone());
                        }
                    } else {
                        swept_g.insert(host.clone());
                    }
                }
            } else {
                let ping_results: Vec<(String, Result<bool, String>)> =
                    stream::iter(segment.iter().cloned())
                        .map(|host| {
                            let cancel_c = Arc::clone(&cancel);
                            async move {
                                if cancel_c.load(Ordering::Relaxed) {
                                    return (host, Ok(false));
                                }
                                let r = probe_host_ping(&host).await;
                                (host, r)
                            }
                        })
                        .buffer_unordered(icmp_concurrency)
                        .collect()
                        .await;
                let mut alive_g = ping_alive.lock();
                let mut disc_g = discovered.lock();
                let mut swept_g = swept_hosts.lock();
                for (host, res) in ping_results {
                    match res {
                        Ok(true) => {
                            alive_g.insert(host.clone());
                            if !params.is_snmp_enabled {
                                disc_g.push(DiscoveredHost::ping_only(host.clone()));
                                swept_g.insert(host);
                            }
                        }
                        Ok(false) => {
                            swept_g.insert(host);
                        }
                        Err(err) => {
                            if is_ping_available {
                                is_ping_available = false;
                                ping_failure_reason = truncate_str(&err, SNMP_ERROR_EXCERPT_LEN);
                            }
                        }
                    }
                }
            }
        }

        // Phase 2: SNMP probing of ping-alive hosts (or entire segment if ping unavailable).
        let mut snmp_phase_total = 0usize;
        if params.is_snmp_enabled {
            let first_pass_hosts: Vec<String> = if is_ping_available {
                let alive_g = ping_alive.lock();
                segment
                    .iter()
                    .filter(|h| alive_g.contains(*h))
                    .cloned()
                    .collect()
            } else {
                segment.to_vec()
            };
            snmp_phase_total = first_pass_hosts.len();
            probe_snmp_hosts_concurrently(
                &first_pass_hosts,
                &params.snmp_configs,
                params.snmp_timeout_ms,
                snmp_concurrency,
                &cancel,
                &ping_alive,
                &discovered,
                &probed_hosts,
                &swept_hosts,
                &snmp_error_counts,
                &success_by_config,
                &snmp_responder_count,
                &snmp_error_host_count,
            )
            .await;
        }

        if !cancel.load(Ordering::Relaxed) {
            let mut snap = discovered.lock().clone();
            sort_hosts_by_address(&mut snap);
            on_progress(SubnetScanProgress {
                swept_host_count: swept_hosts.lock().len(),
                phase: if params.is_snmp_enabled {
                    "snmp"
                } else {
                    "icmp"
                },
                phase_completed_host_count: if params.is_snmp_enabled {
                    snmp_phase_total
                } else {
                    segment.len()
                },
                phase_total_host_count: if params.is_snmp_enabled {
                    snmp_phase_total
                } else {
                    segment.len()
                },
                total_host_count: hosts.len(),
                discovered_hosts: snap,
                snmp_responder_count: snmp_responder_count.load(Ordering::Relaxed),
                responded_to_ping_count: is_ping_available.then(|| ping_alive.lock().len()),
                is_icmp_only_sweep: !params.is_snmp_enabled,
            });
        }

        if !params.is_snmp_enabled && !is_ping_available {
            break;
        }
        segment_start = segment_end;
    }

    if cancel.load(Ordering::Relaxed) {
        return Err("Scan cancelled.".to_string());
    }

    if !params.is_snmp_enabled {
        let alive_count = ping_alive.lock().len();
        if !is_ping_available && alive_count == 0 {
            return Err(format!(
                "This scan checks ICMP only, but this probe could not send ICMP echo requests at all, so it has no way to find anything. The probe needs the ping binary and the NET_RAW capability - OneUptime's own compose file and Helm chart grant both, so this usually means a hardened runtime dropped the capability, or a custom probe image left iputils-ping out. Edit the scan and pick SNMP if this probe cannot be given ICMP at all. Ping reported: {}",
                if ping_failure_reason.is_empty() {
                    "unknown error"
                } else {
                    &ping_failure_reason
                }
            ));
        }
        let mut final_hosts = discovered.lock().clone();
        sort_hosts_by_address(&mut final_hosts);
        return Ok(SubnetScanResult {
            discovered_hosts: final_hosts,
            scanned_host_count: hosts.len(),
            scanned_ports: Vec::new(),
            responder_count_by_config_id: BTreeMap::new(),
            responded_to_ping_count: Some(alive_count),
            snmp_error_host_count: 0,
            most_common_snmp_error: None,
            icmp_filtered_fallback_host_count: 0,
            is_icmp_only_sweep: true,
            is_icmp_sweep_incomplete: !is_ping_available,
            reverse_dns_outcome: None,
            netbios_outcome: None,
            is_netbios_lookup_skipped_on_global_probe: false,
        });
    }

    // Phase 3: ICMP-filtered fallback OR unprobed addresses when ping broke partway.
    let skipped_hosts: Vec<String> = {
        let probed_g = probed_hosts.lock();
        hosts
            .iter()
            .filter(|h| !probed_g.contains(*h))
            .cloned()
            .collect()
    };
    let mut icmp_filtered_fallback_host_count = 0usize;
    if !skipped_hosts.is_empty()
        && (!is_ping_available || snmp_responder_count.load(Ordering::Relaxed) == 0)
    {
        if is_ping_available {
            icmp_filtered_fallback_host_count = skipped_hosts.len();
        }
        let mut fb_start = 0usize;
        while fb_start < skipped_hosts.len() {
            if cancel.load(Ordering::Relaxed) {
                return Err("Scan cancelled.".to_string());
            }
            let fb_end = (fb_start + segment_size).min(skipped_hosts.len());
            probe_snmp_hosts_concurrently(
                &skipped_hosts[fb_start..fb_end],
                &params.snmp_configs,
                params.snmp_timeout_ms,
                snmp_concurrency,
                &cancel,
                &ping_alive,
                &discovered,
                &probed_hosts,
                &swept_hosts,
                &snmp_error_counts,
                &success_by_config,
                &snmp_responder_count,
                &snmp_error_host_count,
            )
            .await;
            let mut snap = discovered.lock().clone();
            sort_hosts_by_address(&mut snap);
            on_progress(SubnetScanProgress {
                swept_host_count: swept_hosts.lock().len(),
                phase: "snmp-fallback",
                phase_completed_host_count: fb_end,
                phase_total_host_count: skipped_hosts.len(),
                total_host_count: hosts.len(),
                discovered_hosts: snap,
                snmp_responder_count: snmp_responder_count.load(Ordering::Relaxed),
                responded_to_ping_count: is_ping_available.then(|| ping_alive.lock().len()),
                is_icmp_only_sweep: false,
            });
            fb_start = fb_end;
        }
    }

    let mut final_hosts = discovered.lock().clone();
    sort_hosts_by_address(&mut final_hosts);
    let scanned_ports: Vec<u16> = params
        .snmp_configs
        .iter()
        .map(|c| c.port)
        .collect::<BTreeSet<u16>>()
        .into_iter()
        .collect();
    let responder_count_by_config_id: BTreeMap<String, usize> = success_by_config
        .lock()
        .iter()
        .map(|(k, &v)| (k.clone(), v))
        .collect();
    let most_common_snmp_error = snmp_error_counts
        .lock()
        .iter()
        .max_by_key(|(_, &cnt)| cnt)
        .map(|(msg, _)| msg.clone());

    Ok(SubnetScanResult {
        discovered_hosts: final_hosts,
        scanned_host_count: hosts.len(),
        scanned_ports,
        responder_count_by_config_id,
        responded_to_ping_count: is_ping_available.then(|| ping_alive.lock().len()),
        snmp_error_host_count: snmp_error_host_count.load(Ordering::Relaxed),
        most_common_snmp_error,
        icmp_filtered_fallback_host_count,
        is_icmp_only_sweep: false,
        is_icmp_sweep_incomplete: false,
        reverse_dns_outcome: None,
        netbios_outcome: None,
        is_netbios_lookup_skipped_on_global_probe: false,
    })
}

#[allow(clippy::too_many_arguments)]
async fn probe_snmp_hosts_concurrently(
    hosts: &[String],
    snmp_configs: &[DiscoverySnmpConfig],
    timeout_ms: u64,
    concurrency: usize,
    cancel: &Arc<AtomicBool>,
    ping_alive: &Arc<Mutex<HashSet<String>>>,
    discovered: &Arc<Mutex<Vec<DiscoveredHost>>>,
    probed_hosts: &Arc<Mutex<HashSet<String>>>,
    swept_hosts: &Arc<Mutex<HashSet<String>>>,
    snmp_error_counts: &Arc<Mutex<HashMap<String, usize>>>,
    success_by_config: &Arc<Mutex<HashMap<String, usize>>>,
    snmp_responder_count: &Arc<AtomicUsize>,
    snmp_error_host_count: &Arc<AtomicUsize>,
) {
    stream::iter(hosts.iter().cloned())
        .for_each_concurrent(concurrency.max(1), |host| async move {
            if cancel.load(Ordering::Relaxed) {
                return;
            }
            probed_hosts.lock().insert(host.clone());
            let ordered = {
                let counts = success_by_config.lock();
                order_configs_by_success(snmp_configs, &counts)
            };
            let mut host_errors: HashSet<String> = HashSet::new();
            let mut matched = false;
            for cfg in &ordered {
                if cancel.load(Ordering::Relaxed) {
                    return;
                }
                let (found, err) = probe_host_with_snmp_config(&host, cfg, timeout_ms).await;
                if let Some(disc) = found {
                    snmp_responder_count.fetch_add(1, Ordering::Relaxed);
                    *success_by_config.lock().entry(cfg.id.clone()).or_insert(0) += 1;
                    discovered.lock().push(disc);
                    matched = true;
                    break;
                }
                if let Some(msg) = err {
                    host_errors.insert(msg);
                }
            }
            if !matched {
                if !host_errors.is_empty() {
                    snmp_error_host_count.fetch_add(1, Ordering::Relaxed);
                    let mut err_g = snmp_error_counts.lock();
                    for msg in host_errors {
                        *err_g.entry(msg).or_insert(0) += 1;
                    }
                }
                if ping_alive.lock().contains(&host) {
                    discovered
                        .lock()
                        .push(DiscoveredHost::ping_only(host.clone()));
                }
            }
            swept_hosts.lock().insert(host);
        })
        .await;
}

// ============================================================================
// 8. ScanProgressReporter & Full Scan Execution (`FetchScans.runScan` parity)
// ============================================================================

#[derive(Debug)]
struct ProgressState {
    last_reported_at: Option<Instant>,
    in_flight: bool,
    pending: Option<SubnetScanProgress>,
    closed: bool,
    accepted_host_list_digest: Option<String>,
}

/// Throttled, non-blocking incremental progress uploader (`ScanProgressReporter` parity).
#[derive(Debug, Clone)]
pub struct ScanProgressReporter {
    scan_id: String,
    client: ProbeApiClient,
    interval: Duration,
    state: Arc<Mutex<ProgressState>>,
    settled: Arc<Notify>,
}

impl ScanProgressReporter {
    /// Creates a new reporter throttled by `interval`.
    pub fn new(scan_id: String, client: ProbeApiClient, interval: Duration) -> Self {
        Self {
            scan_id,
            client,
            interval,
            state: Arc::new(Mutex::new(ProgressState {
                last_reported_at: None,
                in_flight: false,
                pending: None,
                closed: false,
                accepted_host_list_digest: None,
            })),
            settled: Arc::new(Notify::new()),
        }
    }

    /// Records a progress snapshot and spawns an upload when the throttle window permits.
    pub fn report(&self, progress: SubnetScanProgress) {
        let should_upload = {
            let mut g = self.state.lock();
            if g.closed {
                return;
            }
            g.pending = Some(progress);
            if g.in_flight {
                return;
            }
            let now = Instant::now();
            if let Some(last) = g.last_reported_at {
                if now.saturating_duration_since(last) < self.interval {
                    return;
                }
            }
            g.last_reported_at = Some(now);
            g.in_flight = true;
            g.pending.take()
        };

        if let Some(snap) = should_upload {
            let this = self.clone();
            tokio::spawn(async move {
                let accepted = this.upload(&snap).await;
                let mut g = this.state.lock();
                if !accepted && g.pending.is_none() && !g.closed {
                    g.pending = Some(snap);
                }
                g.in_flight = false;
                this.settled.notify_waiters();
            });
        }
    }

    /// Waits for any in-flight partial upload, and optionally flushes the newest pending snapshot.
    pub async fn close(&self, flush_pending: bool) {
        {
            self.state.lock().closed = true;
        }
        loop {
            let notified = self.settled.notified();
            if !self.state.lock().in_flight {
                break;
            }
            notified.await;
        }
        let pending = self.state.lock().pending.take();
        if flush_pending {
            if let Some(snap) = pending {
                let _ = self.upload(&snap).await;
            }
        }
    }

    async fn upload(&self, progress: &SubnetScanProgress) -> bool {
        let digest = host_list_digest(&progress.discovered_hosts);
        let is_new = self.state.lock().accepted_host_list_digest.as_deref() != Some(&digest);
        let mut payload = json!({
            "scanId": self.scan_id,
            "isPartial": true,
            "success": true,
            "statusMessage": build_scan_progress_message(progress),
            "scannedHostCount": progress.swept_host_count,
        });
        if is_new {
            if let Ok(devices) = serde_json::to_value(&progress.discovered_hosts) {
                payload["discoveredDevices"] = devices;
            }
        }
        match self.client.ingest_discovery_scan_result(payload).await {
            Ok(()) => {
                if is_new {
                    self.state.lock().accepted_host_list_digest = Some(digest);
                }
                true
            }
            Err(err) => {
                tracing::debug!(scan_id = %self.scan_id, error = %err, "discovery partial progress upload failed");
                false
            }
        }
    }
}

/// Optional test/runtime overrides for [`execute_and_report_discovery_scan`].
#[derive(Debug, Clone, Default)]
pub struct DiscoveryRunOverrides {
    pub rdns_config: Option<ReverseDnsConfig>,
    pub netbios_config: Option<NetbiosConfig>,
    pub fping_bin: Option<String>,
    pub force_ping_unavailable: bool,
    pub snmp_timeout_ms: Option<u64>,
    pub progress_interval_override: Option<Duration>,
    pub scan_timeout_override: Option<Duration>,
}

/// Executes one claimed discovery scan end-to-end (`FetchScans.runScan` parity) and reports
/// partial progress plus final completion or failure to `POST /probe/discovery-scan/result`.
pub async fn execute_and_report_discovery_scan(
    config: &ProbeConfig,
    client: &ProbeApiClient,
    scan_id: &str,
    scan: &Value,
    overrides: &DiscoveryRunOverrides,
) {
    let progress_interval = overrides
        .progress_interval_override
        .unwrap_or_else(|| Duration::from_millis(config.discovery_progress_interval_ms));
    let scan_deadline = overrides
        .scan_timeout_override
        .unwrap_or_else(|| Duration::from_millis(config.discovery_scan_timeout_ms));
    let reporter =
        ScanProgressReporter::new(scan_id.to_string(), client.clone(), progress_interval);

    let cidr = scan
        .get("cidr")
        .or_else(|| scan.get("ipRange"))
        .or_else(|| scan.get("cidrRange"))
        .or_else(|| scan.get("targetRange"))
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let is_snmp_enabled = scan
        .get("isSnmpEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let is_netbios_enabled = scan
        .get("isNetbiosLookupEnabled")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let scan_label = scan
        .get("name")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(&cidr)
        .to_string();

    let snmp_configs = if is_snmp_enabled {
        match resolve_snmp_configs(scan, &scan_label) {
            Ok(cfgs) => cfgs,
            Err(err) => {
                reporter.close(true).await;
                report_discovery_failure(client, scan_id, &err).await;
                return;
            }
        }
    } else {
        Vec::new()
    };

    let params = SubnetScanParams {
        cidr: cidr.clone(),
        is_snmp_enabled,
        snmp_configs: snmp_configs.clone(),
        max_concurrency_override: config.discovery_scan_concurrency,
        snmp_timeout_ms: overrides.snmp_timeout_ms.unwrap_or(2_000),
        fping_bin: overrides
            .fping_bin
            .clone()
            .unwrap_or_else(|| "fping".to_string()),
        force_ping_unavailable_for_tests: overrides.force_ping_unavailable,
    };

    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_for_sweep = Arc::clone(&cancel);
    let reporter_for_sweep = reporter.clone();
    let sweep_fut = sweep_subnet(&params, cancel_for_sweep, move |progress| {
        reporter_for_sweep.report(progress);
    });

    let mut result = match tokio::time::timeout(scan_deadline, sweep_fut).await {
        Ok(Ok(res)) => res,
        Ok(Err(err)) => {
            reporter.close(true).await;
            report_discovery_failure(client, scan_id, &err).await;
            return;
        }
        Err(_) => {
            cancel.store(true, Ordering::Relaxed);
            let mins = (scan_deadline.as_millis() as f64 / 60_000.0).round() as u64;
            let msg = format!(
                "The sweep of {cidr} did not finish within {mins} minutes and was abandoned. Narrow the scan target, or raise PROBE_DISCOVERY_SCAN_TIMEOUT_IN_MS on the probe if this range legitimately needs longer."
            );
            reporter.close(true).await;
            report_discovery_failure(client, scan_id, &msg).await;
            return;
        }
    };

    // Post-sweep Reverse DNS enrichment (outside sweep deadline, matching Node).
    let mut rdns_cfg = overrides.rdns_config.clone().unwrap_or_default();
    if rdns_cfg.total_budget_override_ms.is_none() && config.discovery_reverse_dns_budget_ms > 0 {
        rdns_cfg.total_budget_override_ms = Some(config.discovery_reverse_dns_budget_ms);
    }
    let mut rdns_outcome =
        attach_reverse_dns_hostnames(&mut result.discovered_hosts, &rdns_cfg).await;

    // Post-sweep NetBIOS enrichment (opt-in, refused on global probes, private IPv4 only).
    if is_netbios_enabled {
        if config.is_global_probe() {
            let skipped = stamp_netbios_skipped_global_probe(&mut result.discovered_hosts);
            if skipped > 0 {
                result.is_netbios_lookup_skipped_on_global_probe = true;
            }
        } else {
            let mut nb_cfg = overrides.netbios_config.clone().unwrap_or_default();
            if config.discovery_netbios_max_hosts > 0 && overrides.netbios_config.is_none() {
                nb_cfg.max_hosts = config.discovery_netbios_max_hosts;
            }
            let nb_outcome = attach_netbios_names(&mut result.discovered_hosts, &nb_cfg).await;
            result.netbios_outcome = Some(nb_outcome);
        }
    }

    // Narrow reported reverse-DNS failure count to hosts still unnamed after NetBIOS (#3916).
    rdns_outcome.failed_address_count =
        rdns_outcome
            .failed_address_count
            .min(count_unnamed_hosts_whose_rdns_failed(
                &result.discovered_hosts,
            ));
    result.reverse_dns_outcome = Some(rdns_outcome);

    let status_message = build_scan_status_message(&result, &snmp_configs);
    reporter.close(false).await;

    let final_payload = json!({
        "scanId": scan_id,
        "success": true,
        "statusMessage": status_message,
        "discoveredDevices": result.discovered_hosts,
        "scannedHostCount": result.scanned_host_count,
    });
    if let Err(err) = client.ingest_discovery_scan_result(final_payload).await {
        tracing::error!(scan_id, error = %err, "failed to upload discovery scan result");
    }
}

async fn report_discovery_failure(client: &ProbeApiClient, scan_id: &str, message: &str) {
    // Deliberately omits `discoveredDevices` so already-uploaded partial hosts stay preserved.
    let payload = json!({
        "scanId": scan_id,
        "success": false,
        "statusMessage": clip_status_message(message),
    });
    if let Err(err) = client.ingest_discovery_scan_result(payload).await {
        tracing::error!(scan_id, error = %err, "failed to upload discovery scan failure report");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::monitors::snmp::{
        decode_snmp_message, encode_snmp_v1_v2c_message, SnmpValue, SnmpVarbind, PDU_GET_RESPONSE,
    };
    use crate::test_support::{probe_client, serve};
    use axum::{routing::post, Json, Router};
    use ou_config::EnvSource;
    use tokio::net::UdpSocket;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn scan_target_parses_cidr_octet_ranges_and_enforces_32768_limit() -> TestResult {
        // CIDR /30 excludes network + broadcast -> 2 hosts.
        let cidr30 = validate_and_expand_scan_target("192.168.1.0/30", MAX_SCAN_HOSTS)?;
        assert_eq!(cidr30, vec!["192.168.1.1", "192.168.1.2"]);

        // CIDR /31 and /32 keep all addresses (RFC 3021).
        let cidr31 = validate_and_expand_scan_target("10.0.0.0/31", MAX_SCAN_HOSTS)?;
        assert_eq!(cidr31, vec!["10.0.0.0", "10.0.0.1"]);
        let cidr32 = validate_and_expand_scan_target("10.0.0.5/32", MAX_SCAN_HOSTS)?;
        assert_eq!(cidr32, vec!["10.0.0.5"]);

        // Octet-range notation (e.g. 10.16-17.0.51-52 -> 4 ascending addresses).
        let oct = validate_and_expand_scan_target("10.16-17.0.51-52", MAX_SCAN_HOSTS)?;
        assert_eq!(
            oct,
            vec!["10.16.0.51", "10.16.0.52", "10.17.0.51", "10.17.0.52",]
        );

        // /17 = 32,766 usable hosts <= 32,768 -> valid!
        let parsed_17 = parse_scan_target("10.0.0.0/17")?;
        assert_eq!(parsed_17.host_count, 32_766);

        // /16 = 65,534 hosts > 32,768 -> rejected BEFORE allocation.
        let err_16 = validate_and_expand_scan_target("10.0.0.0/16", MAX_SCAN_HOSTS)
            .err()
            .ok_or("expected /16 to exceed 32,768 host limit")?;
        assert!(err_16.contains("32,768"));

        // Reversed octet range rejected with actionable hint.
        let err_rev = parse_scan_target("10.22-16.0.1")
            .err()
            .ok_or("expected reversed range error")?;
        assert!(err_rev.contains("16-22"));
        Ok(())
    }

    #[test]
    fn reverse_dns_and_netbios_normalization_match_node_rules() {
        assert_eq!(
            normalize_reverse_dns_name("Core-SW_01.corp.local.").as_deref(),
            Some("Core-SW_01.corp.local")
        );
        assert_eq!(
            normalize_reverse_dns_name("51.166.18.10.in-addr.arpa"),
            None
        );
        assert_eq!(normalize_reverse_dns_name("10.18.166.51"), None);
        assert_eq!(normalize_reverse_dns_name("bad..name"), None);
        assert_eq!(normalize_reverse_dns_name("-leading.corp"), None);

        assert_eq!(
            normalize_netbios_name("WB0024KDS03    \0").as_deref(),
            Some("WB0024KDS03")
        );
        assert_eq!(normalize_netbios_name("__MSBROWSE__"), None);
        assert_eq!(normalize_netbios_name("host.corp"), None);
        assert_eq!(normalize_netbios_name("10-18-167"), None);

        assert!(is_netbios_query_address_allowed("10.18.167.31"));
        assert!(is_netbios_query_address_allowed("172.16.0.1"));
        assert!(is_netbios_query_address_allowed("192.168.1.50"));
        assert!(is_netbios_query_address_allowed("100.64.10.5"));
        assert!(!is_netbios_query_address_allowed("8.8.8.8"));
        assert!(!is_netbios_query_address_allowed("127.0.0.1"));
        assert!(!is_netbios_query_address_allowed("169.254.169.254"));
    }

    #[test]
    fn nbstat_codec_encodes_wildcard_query_and_parses_node_table() -> TestResult {
        let query = encode_nbstat_query(0x1a2b);
        assert_eq!(query.len(), NBSTAT_QUERY_LENGTH);
        assert_eq!(&query[0..2], &[0x1a, 0x2b]);
        assert_eq!(query[12], 0x20);
        assert_eq!(&query[13..15], b"CK");
        assert_eq!(&query[15..45], b"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        assert_eq!(query[45], 0x00);
        assert_eq!(&query[46..50], &[0x00, 0x21, 0x00, 0x01]);

        // Build a valid NBSTAT response with a group entry, an IIS pseudo-name, and workstation <00>.
        let mut resp = Vec::new();
        resp.extend_from_slice(&0x1a2bu16.to_be_bytes());
        resp.extend_from_slice(&0x8400u16.to_be_bytes()); // R=1, OPCODE=0, RCODE=0
        resp.extend_from_slice(&0u16.to_be_bytes()); // QDCOUNT
        resp.extend_from_slice(&1u16.to_be_bytes()); // ANCOUNT
        resp.extend_from_slice(&0u16.to_be_bytes());
        resp.extend_from_slice(&0u16.to_be_bytes());
        resp.extend_from_slice(&[0xc0, 0x0c]); // compressed RR_NAME
        resp.extend_from_slice(&NBSTAT_QUESTION_TYPE.to_be_bytes());
        resp.extend_from_slice(&NBSTAT_QUESTION_CLASS_IN.to_be_bytes());
        resp.extend_from_slice(&0u32.to_be_bytes()); // TTL
        let rdata_len: u16 = 1 + 3 * NBSTAT_NODE_ENTRY_LEN as u16;
        resp.extend_from_slice(&rdata_len.to_be_bytes());
        resp.push(3); // NUM_NAMES = 3
                      // Entry 1: WORKGROUP <00> GROUP
        resp.extend_from_slice(b"WORKGROUP      ");
        resp.push(0x00);
        resp.extend_from_slice(&(NBSTAT_NAME_FLAG_GROUP | NBSTAT_NAME_FLAG_ACTIVE).to_be_bytes());
        // Entry 2: IS~WINBOX <00> UNIQUE (pseudo-name, skipped)
        resp.extend_from_slice(b"IS~WINBOX      ");
        resp.push(0x00);
        resp.extend_from_slice(&NBSTAT_NAME_FLAG_ACTIVE.to_be_bytes());
        // Entry 3: KDS-DISPLAY-03 <00> UNIQUE
        resp.extend_from_slice(b"KDS-DISPLAY-03 ");
        resp.push(0x00);
        resp.extend_from_slice(&NBSTAT_NAME_FLAG_ACTIVE.to_be_bytes());

        let parsed = parse_nbstat_response(&resp).ok_or("expected valid NBSTAT response")?;
        assert_eq!(parsed.transaction_id, 0x1a2b);
        assert_eq!(parsed.names.len(), 3);
        assert_eq!(
            choose_netbios_name(&parsed.names).as_deref(),
            Some("KDS-DISPLAY-03")
        );
        // Hostile truncated packet never panics.
        assert!(parse_nbstat_response(&[0x00, 0x01]).is_none());
        Ok(())
    }

    #[tokio::test]
    async fn reverse_dns_resolver_queries_fake_ptr_server_and_enforces_budget() -> TestResult {
        let dns_sock = UdpSocket::bind("127.0.0.1:0").await?;
        let dns_addr = dns_sock.local_addr()?;
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
        let dns_task = tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    recv = dns_sock.recv_from(&mut buf) => {
                        let Ok((len, peer)) = recv else { break };
                        if len < 12 { continue; }
                        let mut reply = Vec::new();
                        reply.extend_from_slice(&buf[0..2]); // txid
                        reply.extend_from_slice(&0x8180u16.to_be_bytes()); // standard response NOERROR
                        reply.extend_from_slice(&1u16.to_be_bytes()); // QDCOUNT=1
                        reply.extend_from_slice(&1u16.to_be_bytes()); // ANCOUNT=1
                        reply.extend_from_slice(&0u16.to_be_bytes());
                        reply.extend_from_slice(&0u16.to_be_bytes());
                        // Echo question section
                        reply.extend_from_slice(&buf[12..len]);
                        // Answer: pointer to question, PTR IN, TTL 60, rdata "edge-gw.corp.local."
                        reply.extend_from_slice(&[0xc0, 0x0c]);
                        reply.extend_from_slice(&DNS_PTR_TYPE.to_be_bytes());
                        reply.extend_from_slice(&1u16.to_be_bytes());
                        reply.extend_from_slice(&60u32.to_be_bytes());
                        let mut rdata = Vec::new();
                        for label in ["edge-gw", "corp", "local"] {
                            rdata.push(label.len() as u8);
                            rdata.extend_from_slice(label.as_bytes());
                        }
                        rdata.push(0);
                        reply.extend_from_slice(&(rdata.len() as u16).to_be_bytes());
                        reply.extend_from_slice(&rdata);
                        let _ = dns_sock.send_to(&reply, peer).await;
                    }
                }
            }
        });

        let mut hosts = vec![DiscoveredHost::ping_only("10.20.30.40".to_string())];
        let outcome = attach_reverse_dns_hostnames(
            &mut hosts,
            &ReverseDnsConfig {
                servers_override: Some(vec![dns_addr]),
                hosts_file_override: Some(std::path::PathBuf::from("/nonexistent-hosts-file")),
                timeout_ms: 1_000,
                ..ReverseDnsConfig::default()
            },
        )
        .await;
        assert_eq!(outcome.resolved_count, 1);
        assert!(outcome.is_reverse_dns_available);
        assert_eq!(hosts[0].dns_hostname.as_deref(), Some("edge-gw.corp.local"));
        assert_eq!(hosts[0].dns_hostname_status, None);

        let _ = stop_tx.send(());
        let _ = dns_task.await;
        Ok(())
    }

    #[tokio::test]
    async fn netbios_resolver_queries_fake_udp_nbstat_server_and_respects_policy() -> TestResult {
        let nb_sock = UdpSocket::bind("127.0.0.1:0").await?;
        let nb_port = nb_sock.local_addr()?.port();
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
        let nb_task = tokio::spawn(async move {
            let mut buf = [0u8; 512];
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    recv = nb_sock.recv_from(&mut buf) => {
                        let Ok((len, peer)) = recv else { break };
                        if len < 2 { continue; }
                        let mut resp = Vec::new();
                        resp.extend_from_slice(&buf[0..2]); // echo txid
                        resp.extend_from_slice(&0x8400u16.to_be_bytes());
                        resp.extend_from_slice(&0u16.to_be_bytes());
                        resp.extend_from_slice(&1u16.to_be_bytes());
                        resp.extend_from_slice(&0u16.to_be_bytes());
                        resp.extend_from_slice(&0u16.to_be_bytes());
                        resp.extend_from_slice(&[0xc0, 0x0c]);
                        resp.extend_from_slice(&NBSTAT_QUESTION_TYPE.to_be_bytes());
                        resp.extend_from_slice(&NBSTAT_QUESTION_CLASS_IN.to_be_bytes());
                        resp.extend_from_slice(&0u32.to_be_bytes());
                        let rdata_len: u16 = 1 + NBSTAT_NODE_ENTRY_LEN as u16;
                        resp.extend_from_slice(&rdata_len.to_be_bytes());
                        resp.push(1);
                        resp.extend_from_slice(b"WIN-POS-TERM01 ");
                        resp.push(0x00);
                        resp.extend_from_slice(&NBSTAT_NAME_FLAG_ACTIVE.to_be_bytes());
                        let _ = nb_sock.send_to(&resp, peer).await;
                    }
                }
            }
        });

        let mut hosts = vec![
            DiscoveredHost::ping_only("127.0.0.1".to_string()),
            DiscoveredHost::ping_only("8.8.8.8".to_string()),
        ];
        let outcome = attach_netbios_names(
            &mut hosts,
            &NetbiosConfig {
                port: nb_port,
                per_host_timeout_ms: 400,
                send_interval_ms: 1,
                retry_passes: 0,
                allow_loopback_for_tests: true,
                ..NetbiosConfig::default()
            },
        )
        .await;
        assert_eq!(outcome.resolved_count, 1);
        assert_eq!(hosts[0].netbios_name.as_deref(), Some("WIN-POS-TERM01"));
        assert_eq!(hosts[0].netbios_name_status, None);
        // Public IP is refused by address policy and stamped skipped-ineligible-address!
        assert_eq!(hosts[1].netbios_name, None);
        assert_eq!(
            hosts[1].netbios_name_status.as_deref(),
            Some("skipped-ineligible-address")
        );

        let _ = stop_tx.send(());
        let _ = nb_task.await;
        Ok(())
    }

    #[tokio::test]
    async fn full_discovery_scan_multi_credential_snmp_progress_and_global_probe_netbios_skip(
    ) -> TestResult {
        // Fake SNMP agent that only accepts the SECOND credential ("corp-ro").
        let snmp_sock = UdpSocket::bind("127.0.0.1:0").await?;
        let snmp_port = snmp_sock.local_addr()?.port();
        let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();
        let snmp_task = tokio::spawn(async move {
            let mut buf = [0u8; 4096];
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    recv = snmp_sock.recv_from(&mut buf) => {
                        let Ok((len, peer)) = recv else { break };
                        let Ok(req) = decode_snmp_message(&buf[..len]) else { continue };
                        if req.community.as_deref() != Some("corp-ro") {
                            continue;
                        }
                        let vbs = vec![
                            SnmpVarbind {
                                oid: "1.3.6.1.2.1.1.1.0".to_string(),
                                value: SnmpValue::OctetString(b"Arista EOS 4.31".to_vec()),
                            },
                            SnmpVarbind {
                                oid: "1.3.6.1.2.1.1.2.0".to_string(),
                                value: SnmpValue::ObjectIdentifier("1.3.6.1.4.1.30065.1.3011".to_string()),
                            },
                            SnmpVarbind {
                                oid: "1.3.6.1.2.1.1.5.0".to_string(),
                                value: SnmpValue::OctetString(b"leaf-sw-01".to_vec()),
                            },
                        ];
                        if let Ok(pkt) = encode_snmp_v1_v2c_message(
                            req.version,
                            "corp-ro",
                            PDU_GET_RESPONSE,
                            req.request_id,
                            0,
                            0,
                            &vbs,
                        ) {
                            let _ = snmp_sock.send_to(&pkt, peer).await;
                        }
                    }
                }
            }
        });

        let uploads: Arc<Mutex<Vec<Value>>> = Arc::default();
        let uploads_c = Arc::clone(&uploads);
        let app = Router::new().route(
            "/probe-ingest/probe/discovery-scan/result",
            post(move |Json(body): Json<Value>| {
                let uploads = Arc::clone(&uploads_c);
                async move {
                    uploads.lock().push(body);
                    Json(json!({ "ok": true }))
                }
            }),
        );
        let cp_addr = serve(app).await?;
        let cp_url = format!("http://{cp_addr}");
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", cp_url.as_str()),
            ("PROBE_ID", "probe-disc-e2e"),
            ("PROBE_KEY", "a-strong-random-key-for-discovery-e2e"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = probe_client(&format!("http://{cp_addr}"))?;

        let scan = json!({
            "id": "scan-multi-1",
            "cidr": "127.0.0.1/32",
            "isSnmpEnabled": true,
            "snmpConfigs": [
                {
                    "id": "cred-wrong",
                    "name": "Wrong community",
                    "snmpVersion": "2c",
                    "snmpCommunityString": "wrong",
                    "snmpPort": snmp_port
                },
                {
                    "id": "cred-corp",
                    "name": "Corp switches",
                    "snmpVersion": "2c",
                    "snmpCommunityString": "corp-ro",
                    "snmpPort": snmp_port
                }
            ]
        });

        execute_and_report_discovery_scan(
            &cfg,
            &client,
            "scan-multi-1",
            &scan,
            &DiscoveryRunOverrides {
                rdns_config: Some(ReverseDnsConfig {
                    servers_override: Some(Vec::new()),
                    hosts_file_override: Some(std::path::PathBuf::from("/nonexistent-hosts")),
                    ..ReverseDnsConfig::default()
                }),
                force_ping_unavailable: true,
                snmp_timeout_ms: Some(250),
                progress_interval_override: Some(Duration::ZERO),
                ..DiscoveryRunOverrides::default()
            },
        )
        .await;

        let posted = uploads.lock().clone();
        assert!(
            posted.len() >= 2,
            "expected at least one partial progress upload plus final upload, got: {posted:?}"
        );
        assert_eq!(posted[0]["isPartial"], true);
        assert_eq!(posted[0]["scanId"], "scan-multi-1");
        let final_msg = posted.last().ok_or("expected final upload")?;
        assert!(final_msg.get("isPartial").is_none());
        assert_eq!(final_msg["success"], true);
        assert_eq!(final_msg["scannedHostCount"], 1);
        let devices = final_msg["discoveredDevices"]
            .as_array()
            .ok_or("expected discoveredDevices array")?;
        assert_eq!(devices.len(), 1);
        assert_eq!(devices[0]["ipAddress"], "127.0.0.1");
        assert_eq!(devices[0]["snmpReachable"], true);
        assert_eq!(devices[0]["snmpConfigId"], "cred-corp");
        assert_eq!(devices[0]["sysName"], "leaf-sw-01");
        let status_msg = final_msg["statusMessage"].as_str().unwrap_or_default();
        assert!(status_msg.contains("Corp switches on 1"));
        assert!(status_msg.contains("No host answered: Wrong community"));

        // Verify global probe refuses NetBIOS and records skipped-global-probe!
        let mut hosts_gp = vec![DiscoveredHost::ping_only("10.0.0.5".to_string())];
        assert_eq!(stamp_netbios_skipped_global_probe(&mut hosts_gp), 1);
        assert_eq!(
            hosts_gp[0].netbios_name_status.as_deref(),
            Some("skipped-global-probe")
        );

        let _ = stop_tx.send(());
        let _ = snmp_task.await;
        Ok(())
    }

    #[tokio::test]
    async fn discovery_validates_v3_credentials_orders_adaptively_and_handles_icmp_only_and_fping(
    ) -> TestResult {
        // 1. Unrecognized SNMPv3 security level fails upfront before sweeping.
        let bad_scan = json!({
            "id": "scan-bad-v3",
            "cidr": "10.0.0.1/32",
            "snmpConfigs": [{
                "id": "c1",
                "snmpVersion": "3",
                "snmpV3Username": "netops",
                "snmpV3SecurityLevel": "bogus"
            }]
        });
        assert!(resolve_snmp_configs(&bad_scan, "bad").is_err());

        // 2. Adaptive ordering prioritizes configs with more hits, breaking ties by declared order.
        let multi_scan = json!({
            "snmpConfigs": [
                { "id": "a", "name": "A", "snmpVersion": "2c", "snmpCommunityString": "a" },
                { "id": "b", "name": "B", "snmpVersion": "2c", "snmpCommunityString": "b" },
                { "id": "c", "name": "C", "snmpVersion": "3", "snmpV3Username": "u", "snmpV3SecurityLevel": "authPriv", "snmpV3AuthProtocol": "sha256", "snmpV3AuthKey": "authpass123", "snmpV3PrivProtocol": "aes256", "snmpV3PrivKey": "privpass123" }
            ]
        });
        let cfgs = resolve_snmp_configs(&multi_scan, "multi")?;
        assert_eq!(cfgs.len(), 3);
        assert!(cfgs[2].v3_auth.is_some());
        let mut hits = HashMap::new();
        hits.insert("b".to_string(), 5);
        hits.insert("c".to_string(), 5);
        let ordered = order_configs_by_success(&cfgs, &hits);
        let ids: Vec<&str> = ordered.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, vec!["b", "c", "a"]);

        // 3. Missing fping binary returns Ok(None) so caller falls back cleanly to per-host ping.
        let missing = probe_hosts_fping(
            &["127.0.0.1".to_string()],
            10,
            "/definitely-missing-fping-bin",
        )
        .await?;
        assert!(missing.is_none());

        // 4. ICMP-only scan with unavailable ping fails cleanly and omits discoveredDevices on failure report.
        let uploads: Arc<Mutex<Vec<Value>>> = Arc::default();
        let uploads_c = Arc::clone(&uploads);
        let app = Router::new().route(
            "/probe-ingest/probe/discovery-scan/result",
            post(move |Json(body): Json<Value>| {
                let uploads = Arc::clone(&uploads_c);
                async move {
                    uploads.lock().push(body);
                    Json(json!({ "ok": true }))
                }
            }),
        );
        let cp_addr = serve(app).await?;
        let cp_url = format!("http://{cp_addr}");
        let env = EnvSource::from_pairs([
            ("ONEUPTIME_URL", cp_url.as_str()),
            ("PROBE_ID", "probe-icmp-only"),
            ("PROBE_KEY", "a-strong-random-key-for-icmp-only"),
        ]);
        let cfg = ProbeConfig::from_env(&env, None)?;
        let client = probe_client(&cp_url)?;
        let icmp_scan = json!({
            "id": "scan-icmp-fail",
            "cidr": "10.0.0.1/32",
            "isSnmpEnabled": false
        });
        execute_and_report_discovery_scan(
            &cfg,
            &client,
            "scan-icmp-fail",
            &icmp_scan,
            &DiscoveryRunOverrides {
                force_ping_unavailable: true,
                ..DiscoveryRunOverrides::default()
            },
        )
        .await;
        let posted = uploads.lock().clone();
        let fail_msg = posted.last().ok_or("expected failure report")?;
        assert_eq!(fail_msg["success"], false);
        assert!(fail_msg.get("discoveredDevices").is_none());
        assert!(fail_msg["statusMessage"]
            .as_str()
            .unwrap_or_default()
            .contains("ICMP only"));
        Ok(())
    }
}
