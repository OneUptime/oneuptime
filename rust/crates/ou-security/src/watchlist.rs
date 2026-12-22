//! Canonical Security Watchlist value types, CIDR/wildcard matching, and
//! URL list parsing (`#14474` Finding 6).
//!
//! Uses Node's exact persisted enum spellings (`"IP Address"`, `"File Hash"`,
//! `"Threat Intel Feed"`, `"file-hash-sha256"`, `"file-hash-sha1"`,
//! `"file-hash-md5"`) so Rust workers match rows written by the UI/API.

use crate::client_ip::{canonicalize_ip, get_embedded_ipv4};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Node `SecurityEntityType.IpAddress` enum spelling.
pub const WATCHLIST_ENTITY_IP_ADDRESS: &str = "IP Address";
/// Node `SecurityEntityType.FileHash` enum spelling.
pub const WATCHLIST_ENTITY_FILE_HASH: &str = "File Hash";
/// Node `SecurityEntityType.User` enum spelling.
pub const WATCHLIST_ENTITY_USER: &str = "User";
/// Node `SecurityEntityType.Host` enum spelling.
pub const WATCHLIST_ENTITY_HOST: &str = "Host";
/// Node `SecurityEntityType.Domain` enum spelling.
pub const WATCHLIST_ENTITY_DOMAIN: &str = "Domain";
/// Node `SecurityEntityType.Url` enum spelling.
pub const WATCHLIST_ENTITY_URL: &str = "URL";
/// Node `SecurityWatchlistSource.ThreatIntelFeed` enum spelling.
pub const WATCHLIST_SOURCE_THREAT_INTEL_FEED: &str = "Threat Intel Feed";
/// Node `SecurityWatchlistSource.Manual` enum spelling.
pub const WATCHLIST_SOURCE_MANUAL: &str = "Manual";
/// Node `SecurityWatchlistSource.Url` enum spelling.
pub const WATCHLIST_SOURCE_URL: &str = "URL";

/// Canonical observable prefixes for file hashes in `SecurityEventItemV1.observables`.
pub const OBSERVABLE_FILE_HASH_SHA256: &str = "file-hash-sha256:";
/// Canonical observable prefix for SHA-1 file hashes.
pub const OBSERVABLE_FILE_HASH_SHA1: &str = "file-hash-sha1:";
/// Canonical observable prefix for MD5 file hashes.
pub const OBSERVABLE_FILE_HASH_MD5: &str = "file-hash-md5:";

/// Maximum items imported from one remote URL list (`SECURITY_WATCHLIST_VALUES_MAX`).
pub const WATCHLIST_VALUES_MAX: usize = 50_000;

/// Normalizes a watchlist value (trims surrounding whitespace, strips enclosing
/// quotes if present).
pub fn normalize_watchlist_value(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() >= 2
        && ((trimmed.starts_with('"') && trimmed.ends_with('"'))
            || (trimmed.starts_with('\'') && trimmed.ends_with('\'')))
    {
        trimmed[1..trimmed.len() - 1].trim().to_string()
    } else {
        trimmed.to_string()
    }
}

/// Returns `true` if `entity_type` is an IP address watchlist (matching Node's
/// `"IP Address"` as well as legacy `"IpAddress"`).
pub fn is_ip_entity_type(entity_type: &str) -> bool {
    let norm = entity_type.trim().to_ascii_lowercase();
    matches!(norm.as_str(), "ip address" | "ipaddress" | "ip" | "cidr")
}

/// Returns `true` if `entity_type` is a file hash watchlist (matching Node's
/// `"File Hash"` as well as legacy `"FileHash"`).
pub fn is_file_hash_entity_type(entity_type: &str) -> bool {
    let norm = entity_type.trim().to_ascii_lowercase();
    matches!(norm.as_str(), "file hash" | "filehash" | "hash")
}

/// Parses an IPv4 or IPv6 CIDR block (`ip/prefix`). Returns `None` if malformed.
pub fn parse_cidr(raw: &str) -> Option<(IpAddr, u8)> {
    let (ip_str, prefix_str) = raw.trim().split_once('/')?;
    let ip: IpAddr = ip_str.trim().parse().ok()?;
    let prefix: u8 = prefix_str.trim().parse().ok()?;
    match ip {
        IpAddr::V4(_) if prefix <= 32 => Some((ip, prefix)),
        IpAddr::V6(_) if prefix <= 128 => Some((ip, prefix)),
        _ => None,
    }
}

/// Returns `true` when `candidate_ip` is contained inside `cidr` (supports IPv4,
/// IPv6, and IPv4-mapped IPv6 addresses like `::ffff:192.0.2.5`).
pub fn ip_in_cidr(candidate_ip: &str, cidr: &str) -> bool {
    let Some((net_ip, prefix)) = parse_cidr(cidr) else {
        return false;
    };
    let candidate = match get_embedded_ipv4(candidate_ip) {
        Some(v4) => IpAddr::V4(v4),
        None => match canonicalize_ip(candidate_ip).parse::<IpAddr>() {
            Ok(ip) => ip,
            Err(_) => return false,
        },
    };
    match (net_ip, candidate) {
        (IpAddr::V4(net), IpAddr::V4(addr)) => ipv4_in_prefix(net, addr, prefix),
        (IpAddr::V6(net), IpAddr::V6(addr)) => ipv6_in_prefix(net, addr, prefix),
        _ => false,
    }
}

fn ipv4_in_prefix(net: Ipv4Addr, addr: Ipv4Addr, prefix: u8) -> bool {
    if prefix == 0 {
        return true;
    }
    let mask = u32::MAX.checked_shl(u32::from(32 - prefix)).unwrap_or(0);
    (u32::from(net) & mask) == (u32::from(addr) & mask)
}

fn ipv6_in_prefix(net: Ipv6Addr, addr: Ipv6Addr, prefix: u8) -> bool {
    if prefix == 0 {
        return true;
    }
    let mask = u128::MAX.checked_shl(u32::from(128 - prefix)).unwrap_or(0);
    (u128::from(net) & mask) == (u128::from(addr) & mask)
}

/// Matches a watchlist wildcard pattern (`*` matches zero or more chars,
/// case-insensitive, without building a regex from user input).
pub fn matches_watchlist_pattern(pattern: &str, value: &str) -> bool {
    let wanted = normalize_watchlist_value(pattern).to_ascii_lowercase();
    let text = value.trim().to_ascii_lowercase();
    if wanted.is_empty() || text.is_empty() {
        return false;
    }
    if !wanted.contains('*') {
        return wanted == text;
    }
    let pieces: Vec<&str> = wanted.split('*').collect();
    let first = pieces.first().copied().unwrap_or("");
    let last = pieces.last().copied().unwrap_or("");
    if !text.starts_with(first) {
        return false;
    }
    let mut pos = first.len();
    for piece in pieces.iter().skip(1).take(pieces.len().saturating_sub(2)) {
        if piece.is_empty() {
            continue;
        }
        let Some(found) = text[pos..].find(piece) else {
            return false;
        };
        pos += found + piece.len();
    }
    text.len().saturating_sub(last.len()) >= pos && text.ends_with(last)
}

/// Matches a single watchlist entry against `candidate`, honoring CIDR ranges
/// for IP watchlists and `*` wildcard patterns otherwise.
pub fn watchlist_entry_matches(entity_type: &str, entry: &str, candidate: &str) -> bool {
    let norm_entry = normalize_watchlist_value(entry);
    let norm_cand = candidate.trim();
    if norm_entry.is_empty() || norm_cand.is_empty() {
        return false;
    }
    if is_ip_entity_type(entity_type) {
        if norm_entry.contains('/') {
            return ip_in_cidr(norm_cand, &norm_entry);
        }
        let entry_canon = canonicalize_ip(&norm_entry);
        let cand_canon = match get_embedded_ipv4(norm_cand) {
            Some(v4) => v4.to_string(),
            None => canonicalize_ip(norm_cand),
        };
        if entry_canon == cand_canon {
            return true;
        }
    }
    if is_file_hash_entity_type(entity_type) {
        let cand_lower = norm_cand.to_ascii_lowercase();
        let entry_lower = norm_entry.to_ascii_lowercase();
        let stripped = cand_lower
            .strip_prefix(OBSERVABLE_FILE_HASH_SHA256)
            .or_else(|| cand_lower.strip_prefix(OBSERVABLE_FILE_HASH_SHA1))
            .or_else(|| cand_lower.strip_prefix(OBSERVABLE_FILE_HASH_MD5))
            .unwrap_or(&cand_lower);
        return stripped == entry_lower;
    }
    matches_watchlist_pattern(&norm_entry, norm_cand)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ip_cidr_v4_and_v6_matching() {
        assert!(watchlist_entry_matches(
            WATCHLIST_ENTITY_IP_ADDRESS,
            "198.51.100.0/24",
            "198.51.100.42"
        ));
        assert!(watchlist_entry_matches(
            WATCHLIST_ENTITY_IP_ADDRESS,
            "198.51.100.0/24",
            "::ffff:198.51.100.42"
        ));
        assert!(!watchlist_entry_matches(
            WATCHLIST_ENTITY_IP_ADDRESS,
            "198.51.100.0/24",
            "203.0.113.5"
        ));
        assert!(watchlist_entry_matches(
            WATCHLIST_ENTITY_IP_ADDRESS,
            "2001:db8:abcd::/48",
            "2001:db8:abcd:0001::5"
        ));
    }

    #[test]
    fn file_hash_strips_observable_prefix() {
        assert!(watchlist_entry_matches(
            WATCHLIST_ENTITY_FILE_HASH,
            "deadbeef",
            "file-hash-sha256:DEADBEEF"
        ));
    }
}
