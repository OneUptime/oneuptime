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

mod resolvers;
mod scanner;

#[cfg(test)]
mod coverage_tests;

use crate::client::ProbeApiClient;
use crate::config::ProbeConfig;
use crate::monitors::dns_domain::{query_dns_wire, system_dns_servers, DnsWireError};
use crate::monitors::snmp::{
    parse_snmp_v3_auth_protocol, parse_snmp_v3_priv_protocol, parse_snmp_v3_security_level,
    poll_snmp_monitor, SnmpPollConfig, SnmpV3AuthProtocol, SnmpV3PollAuth, SnmpV3PrivProtocol,
    SnmpVersion,
};
use crate::monitors::website_api::format_literal_ip_refusal;
use crate::wire::SnmpSecurityLevel;
use futures::stream::{self, StreamExt};
use ou_http_kit::{classify_ip, AddressTier, SsrfPolicy};
use parking_lot::Mutex;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;
use tokio::net::UdpSocket;
use tokio::process::Command;
use tokio::sync::Notify;

pub(crate) use resolvers::hosts_file_names;
pub use resolvers::{
    attach_netbios_names, attach_reverse_dns_hostnames, get_icmp_batch_interval_ms,
    get_netbios_total_budget_ms, get_reverse_dns_total_budget_ms, get_segment_size,
    get_sweep_concurrency, probe_host_ping, probe_hosts_fping, to_reverse_lookup_name,
    NetbiosConfig, NetbiosOutcome, ReverseDnsConfig, ReverseDnsOutcome,
};
pub use scanner::{
    build_scan_progress_message, build_scan_status_message, execute_and_report_discovery_scan,
    host_list_digest, sweep_subnet, DiscoveryRunOverrides, ScanProgressReporter, SubnetScanParams,
    SubnetScanProgress, SubnetScanResult,
};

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
    let security_level = match sec_raw {
        None => SnmpSecurityLevel::NoAuthNoPriv,
        Some(raw) => parse_snmp_v3_security_level(raw).map_err(|_| {
            format!("Unrecognized SNMPv3 security level \"{raw}\" in {where_label}.")
        })?,
    };
    let auth_proto_raw = obj
        .get("snmpV3AuthProtocol")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let auth_protocol = match auth_proto_raw {
        None if security_level != SnmpSecurityLevel::NoAuthNoPriv => Some(SnmpV3AuthProtocol::Md5),
        None => None,
        Some(raw) => Some(parse_snmp_v3_auth_protocol(raw).map_err(|_| {
            format!("Unrecognized SNMPv3 auth protocol \"{raw}\" in {where_label}.")
        })?),
    };
    let priv_proto_raw = obj
        .get("snmpV3PrivProtocol")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let priv_protocol = match priv_proto_raw {
        None if security_level == SnmpSecurityLevel::AuthPriv => Some(SnmpV3PrivProtocol::Des),
        None => None,
        Some(raw) => Some(parse_snmp_v3_priv_protocol(raw).map_err(|_| {
            format!("Unrecognized SNMPv3 privacy protocol \"{raw}\" in {where_label}.")
        })?),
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

#[cfg(test)]
mod tests;
