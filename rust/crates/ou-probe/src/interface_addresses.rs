//! Probe network interface & host IP address collection and normalization matching
//! `packages/Common/Types/Probe/ProbeInterfaceAddresses.ts` (`#10429`, `#10633`, `#14222`).

use std::collections::BTreeSet;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Field name sent in `POST /alive` check-ins.
pub const PROBE_INTERFACE_ADDRESSES_FIELD: &str = "probeInterfaceAddresses";
/// Maximum addresses kept per probe report.
pub const MAX_PROBE_INTERFACE_ADDRESSES: usize = 64;
/// Maximum input entries scanned before truncating.
pub const MAX_PROBE_INTERFACE_ADDRESS_ENTRIES_READ: usize = 1024;

/// Parsed result of `PROBE_HOST_IP_ADDRESSES`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProbeHostAddressesSetting {
    /// Canonicalized, deduplicated non-local addresses kept in setting order (max 64).
    pub addresses: Vec<String>,
    /// Invalid or local entries rejected (emitted as configuration warnings).
    pub invalid: Vec<String>,
}

/// Parses `PROBE_HOST_IP_ADDRESSES` (comma or whitespace separated, optional `/prefix`).
pub fn read_host_addresses_setting(raw: Option<&str>) -> ProbeHostAddressesSetting {
    let mut addresses = Vec::new();
    let mut invalid = Vec::new();

    let Some(text) = raw else {
        return ProbeHostAddressesSetting::default();
    };

    for entry in text
        .split(|c: char| c.is_whitespace() || c == ',')
        .filter(|s| !s.is_empty())
        .take(MAX_PROBE_INTERFACE_ADDRESS_ENTRIES_READ)
    {
        match canonical_routable_address(entry) {
            Some(addr) => {
                if !addresses.contains(&addr) {
                    addresses.push(addr);
                }
            }
            None => invalid.push(entry.to_string()),
        }
    }

    addresses.truncate(MAX_PROBE_INTERFACE_ADDRESSES);
    ProbeHostAddressesSetting { addresses, invalid }
}

/// Combines `host_addresses` (first) and `interface_addresses`, filters non-routable
/// local/loopback/unspecified/link-local/multicast addresses, deduplicates, sorts
/// IPv4 numerically before IPv6 lexicographically, and caps at 64 entries.
pub fn for_check_in(interface_addresses: &[String], host_addresses: &[String]) -> Vec<String> {
    let mut seen: BTreeSet<IpSortKey> = BTreeSet::new();
    for raw in host_addresses
        .iter()
        .chain(interface_addresses.iter())
        .take(MAX_PROBE_INTERFACE_ADDRESS_ENTRIES_READ)
    {
        if let Some(ip) = parse_routable_ip(raw) {
            seen.insert(IpSortKey::from_ip(ip));
        }
    }
    seen.into_iter()
        .take(MAX_PROBE_INTERFACE_ADDRESSES)
        .map(IpSortKey::into_string)
        .collect()
}

/// Discovers non-loopback local network interface addresses without `unsafe` code
/// by reading Linux `/proc/net/fib_trie` and `/proc/net/if_inet6`.
pub fn list_local_interface_addresses() -> Vec<String> {
    let mut addrs = Vec::new();
    if let Ok(fib_trie) = std::fs::read_to_string("/proc/net/fib_trie") {
        addrs.extend(parse_proc_fib_trie_local_ipv4(&fib_trie));
    }
    if let Ok(if_inet6) = std::fs::read_to_string("/proc/net/if_inet6") {
        addrs.extend(parse_proc_if_inet6(&if_inet6));
    }
    for_check_in(&addrs, &[])
}

/// Parses local host IPv4 addresses (`host LOCAL`) from Linux `/proc/net/fib_trie`.
pub fn parse_proc_fib_trie_local_ipv4(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut last_ip: Option<Ipv4Addr> = None;

    for line in content.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("|-- ") {
            last_ip = rest.trim().parse::<Ipv4Addr>().ok();
            continue;
        }
        if trimmed.contains("host LOCAL") {
            if let Some(ip) = last_ip {
                if !is_excluded_ipv4(ip) {
                    let text = ip.to_string();
                    if !out.contains(&text) {
                        out.push(text);
                    }
                }
            }
        }
    }
    out
}

/// Parses IPv6 interface addresses from Linux `/proc/net/if_inet6`.
pub fn parse_proc_if_inet6(content: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in content.lines() {
        let Some(hex_addr) = line.split_whitespace().next() else {
            continue;
        };
        if hex_addr.len() != 32 {
            continue;
        }
        let Ok(bytes) = hex::decode(hex_addr) else {
            continue;
        };
        let Ok(octets): Result<[u8; 16], _> = bytes.try_into() else {
            continue;
        };
        let ip = Ipv6Addr::from(octets);
        if let Some(canonical) = normalize_ip(IpAddr::V6(ip)) {
            let text = canonical.to_string();
            if !out.contains(&text) {
                out.push(text);
            }
        }
    }
    out
}

/// Parses an entry (optional `/prefix`) and returns its canonical IP string if routable.
pub fn canonical_routable_address(entry: &str) -> Option<String> {
    parse_routable_ip(entry).map(|ip| ip.to_string())
}

fn parse_routable_ip(entry: &str) -> Option<IpAddr> {
    let trimmed = entry.trim();
    let addr_text = match trimmed.split_once('/') {
        Some((addr, prefix)) => {
            if prefix.is_empty() || prefix.len() > 3 || !prefix.bytes().all(|b| b.is_ascii_digit())
            {
                return None;
            }
            addr
        }
        None => trimmed,
    };
    let parsed = addr_text.parse::<IpAddr>().ok()?;
    normalize_ip(parsed)
}

fn normalize_ip(ip: IpAddr) -> Option<IpAddr> {
    match ip {
        IpAddr::V4(v4) => (!is_excluded_ipv4(v4)).then_some(IpAddr::V4(v4)),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return (!is_excluded_ipv4(mapped)).then_some(IpAddr::V4(mapped));
            }
            (!is_excluded_ipv6(v6)).then_some(IpAddr::V6(v6))
        }
    }
}

fn is_excluded_ipv4(ip: Ipv4Addr) -> bool {
    ip.is_loopback()
        || ip.is_unspecified()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
}

fn is_excluded_ipv6(ip: Ipv6Addr) -> bool {
    ip.is_loopback() || ip.is_unspecified() || ip.is_unicast_link_local() || ip.is_multicast()
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum IpSortKey {
    V4([u8; 4]),
    V6(String),
}

impl IpSortKey {
    fn from_ip(ip: IpAddr) -> Self {
        match ip {
            IpAddr::V4(v4) => Self::V4(v4.octets()),
            IpAddr::V6(v6) => Self::V6(v6.to_string()),
        }
    }

    fn into_string(self) -> String {
        match self {
            Self::V4(octets) => Ipv4Addr::from(octets).to_string(),
            Self::V6(s) => s,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_filters_and_sorts_host_and_interface_addresses() {
        let setting = read_host_addresses_setting(Some(
            "10.0.0.10/24, 127.0.0.1, fe80::1, fd00::0004, ::ffff:192.168.1.5, not-an-ip, 10.0.0.2/9999",
        ));
        assert_eq!(
            setting.addresses,
            vec!["10.0.0.10", "fd00::4", "192.168.1.5"]
        );
        assert_eq!(
            setting.invalid,
            vec!["127.0.0.1", "fe80::1", "not-an-ip", "10.0.0.2/9999"]
        );

        let combined = for_check_in(
            &[
                "10.0.0.2/24".to_string(),
                "169.254.1.1".to_string(),
                "2001:db8::1".to_string(),
            ],
            &setting.addresses,
        );
        // IPv4 sorted numerically before IPv6 lexicographically.
        assert_eq!(
            combined,
            vec![
                "10.0.0.2",
                "10.0.0.10",
                "192.168.1.5",
                "2001:db8::1",
                "fd00::4"
            ]
        );
    }

    #[test]
    fn parses_proc_fib_trie_and_if_inet6_fixtures() {
        let fib = "\
Main:
  +-- 0.0.0.0/0 3 0 5
     |-- 127.0.0.1
        /32 host LOCAL
     |-- 10.24.0.8
        /32 host LOCAL
     |-- 10.24.0.255
        /32 link BROADCAST
     |-- 169.254.10.1
        /32 host LOCAL
";
        assert_eq!(parse_proc_fib_trie_local_ipv4(fib), vec!["10.24.0.8"]);

        let inet6 = "\
00000000000000000000000000000001 01 80 10 80       lo
fe8000000000000002155dfffe001234 02 40 20 80     eth0
fd000000000000000000000000000042 02 40 00 80     eth0
";
        assert_eq!(parse_proc_if_inet6(inet6), vec!["fd00::42"]);
    }
}
