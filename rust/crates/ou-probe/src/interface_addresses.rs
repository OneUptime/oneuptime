//! Probe network interface & host IP address collection and normalization matching
//! `packages/Common/Types/Probe/ProbeInterfaceAddresses.ts` (`#10429`, `#10633`, `#14222`).

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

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

/// Pseudo-interface on Linux that captures on every interface at once (`ALL_INTERFACES_NAME`).
pub const ALL_CAPTURE_INTERFACES_NAME: &str = "any";
/// Maximum interfaces reported in packet capture capability (`MAX_REPORTED_INTERFACES`).
pub const MAX_REPORTED_CAPTURE_INTERFACES: usize = 128;
/// Maximum addresses reported per capture interface (`MAX_REPORTED_ADDRESSES_PER_INTERFACE`).
pub const MAX_REPORTED_ADDRESSES_PER_INTERFACE: usize = 16;

// Linux <net/if.h> interface flags as exposed in `/sys/class/net/<if>/flags`.
const IFF_UP: u64 = 0x1;
const IFF_LOOPBACK: u64 = 0x8;

/// One OS network interface eligible for packet capture (`PacketCaptureInterface`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaptureInterfaceInfo {
    pub name: String,
    pub addresses: Vec<String>,
    pub is_up: Option<bool>,
    pub is_loopback: Option<bool>,
}

/// Validates a packet capture interface name matching `PacketCaptureCapabilityUtil.isInterfaceName`:
/// `^[A-Za-z0-9][A-Za-z0-9._:@+-]{0,63}$` (never starts with `-`).
pub fn is_valid_capture_interface_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 {
        return false;
    }
    if !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'@' | b'+' | b'-'))
}

/// Discovers real OS network interfaces for packet capture (`NetworkInterfaces.ts` parity),
/// reading `/sys/class/net`, `/proc/net/if_inet6`, and `ip -o addr show` when available —
/// never fabricating fake interface names like `if0`.
pub async fn list_capture_interfaces() -> Vec<CaptureInterfaceInfo> {
    let mut addresses_by_iface: BTreeMap<String, Vec<String>> = BTreeMap::new();

    if let Ok(Ok(output)) = tokio::time::timeout(
        Duration::from_secs(2),
        tokio::process::Command::new("ip")
            .args(["-o", "addr", "show"])
            .output(),
    )
    .await
    {
        if output.status.success() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            merge_interface_addresses(&mut addresses_by_iface, parse_ip_addr_oneline(&stdout));
        }
    }

    if let Ok(if_inet6) = std::fs::read_to_string("/proc/net/if_inet6") {
        merge_interface_addresses(
            &mut addresses_by_iface,
            parse_proc_if_inet6_by_interface(&if_inet6),
        );
    }

    let sys_entries = read_sys_class_net();
    build_capture_interfaces(cfg!(target_os = "linux"), &sys_entries, &addresses_by_iface)
}

/// Raw Linux `/sys/class/net/<iface>` metadata for one interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SysNetInterfaceEntry {
    pub name: String,
    pub operstate: Option<String>,
    pub flags: Option<u64>,
}

fn read_sys_class_net() -> Vec<SysNetInterfaceEntry> {
    let Ok(entries) = std::fs::read_dir("/sys/class/net") else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().trim().to_string();
        if name.is_empty() {
            continue;
        }
        let base = entry.path();
        let operstate = std::fs::read_to_string(base.join("operstate"))
            .ok()
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        let flags = std::fs::read_to_string(base.join("flags"))
            .ok()
            .and_then(|raw| {
                let trimmed = raw.trim();
                let hex_part = trimmed
                    .strip_prefix("0x")
                    .or_else(|| trimmed.strip_prefix("0X"))
                    .unwrap_or(trimmed);
                u64::from_str_radix(hex_part, 16).ok()
            });
        out.push(SysNetInterfaceEntry {
            name,
            operstate,
            flags,
        });
    }
    out
}

/// Builds and ranks packet capture interfaces matching `NetworkInterfaces.ts`:
/// `"any"` first on Linux, then up non-loopback, down non-loopback, loopback, sorted by name.
pub fn build_capture_interfaces(
    is_linux: bool,
    sys_entries: &[SysNetInterfaceEntry],
    addresses_by_iface: &BTreeMap<String, Vec<String>>,
) -> Vec<CaptureInterfaceInfo> {
    let sys_map: BTreeMap<&str, &SysNetInterfaceEntry> =
        sys_entries.iter().map(|e| (e.name.as_str(), e)).collect();

    let mut names: BTreeSet<String> = BTreeSet::new();
    for entry in sys_entries {
        if entry.name != ALL_CAPTURE_INTERFACES_NAME && is_valid_capture_interface_name(&entry.name)
        {
            names.insert(entry.name.clone());
        }
    }
    for name in addresses_by_iface.keys() {
        if name != ALL_CAPTURE_INTERFACES_NAME && is_valid_capture_interface_name(name) {
            names.insert(name.clone());
        }
    }

    let mut interfaces: Vec<CaptureInterfaceInfo> = names
        .into_iter()
        .map(|name| {
            let addrs: Vec<String> = addresses_by_iface
                .get(&name)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .take(MAX_REPORTED_ADDRESSES_PER_INTERFACE)
                .collect();
            let sys = sys_map.get(name.as_str()).copied();
            let flags = sys.and_then(|s| s.flags);
            let operstate = sys.and_then(|s| s.operstate.as_deref());

            let is_loopback = if let Some(f) = flags {
                Some((f & IFF_LOOPBACK) != 0)
            } else if name == "lo" || name == "lo0" {
                Some(true)
            } else {
                None
            };

            let is_up = match operstate {
                Some("up") => Some(true),
                Some("down" | "lowerlayerdown") => Some(false),
                _ => flags.map(|f| (f & IFF_UP) != 0),
            };

            CaptureInterfaceInfo {
                name,
                addresses: addrs,
                is_up,
                is_loopback,
            }
        })
        .collect();

    // tcpdump's pseudo-interface that captures on every interface at once, which with a host or
    // port filter is what most captures want: always offered on Linux, first.
    if is_linux {
        interfaces.push(CaptureInterfaceInfo {
            name: ALL_CAPTURE_INTERFACES_NAME.to_string(),
            addresses: Vec::new(),
            is_up: Some(true),
            is_loopback: Some(false),
        });
    }

    interfaces.sort_by(|a, b| {
        capture_interface_rank(a)
            .cmp(&capture_interface_rank(b))
            .then_with(|| a.name.cmp(&b.name))
    });
    interfaces.truncate(MAX_REPORTED_CAPTURE_INTERFACES);
    interfaces
}

fn capture_interface_rank(iface: &CaptureInterfaceInfo) -> u8 {
    if iface.name == ALL_CAPTURE_INTERFACES_NAME {
        0
    } else if iface.is_loopback == Some(true) {
        3
    } else if iface.is_up == Some(false) {
        2
    } else {
        1
    }
}

fn merge_interface_addresses(
    target: &mut BTreeMap<String, Vec<String>>,
    source: BTreeMap<String, Vec<String>>,
) {
    for (iface, addrs) in source {
        let entry = target.entry(iface).or_default();
        for addr in addrs {
            if entry.len() >= MAX_REPORTED_ADDRESSES_PER_INTERFACE {
                break;
            }
            if !entry.contains(&addr) {
                entry.push(addr);
            }
        }
    }
}

/// Parses `ip -o addr show` output into interface-name -> CIDR address lists.
pub fn parse_ip_addr_oneline(content: &str) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in content.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        // Format: `<idx>: <ifname> <inet|inet6> <addr[/prefix]> ...`
        if tokens.len() < 4 {
            continue;
        }
        let raw_iface = tokens[1].trim_end_matches(':');
        // Strip `@peer` VLAN/veth suffix (e.g. `eth0@if12` -> `eth0`).
        let iface = raw_iface.split('@').next().unwrap_or(raw_iface);
        let family = tokens[2];
        if family != "inet" && family != "inet6" {
            continue;
        }
        let addr_token = tokens[3];
        if !is_valid_capture_address(addr_token) {
            continue;
        }
        let entry = out.entry(iface.to_string()).or_default();
        if entry.len() < MAX_REPORTED_ADDRESSES_PER_INTERFACE
            && !entry.iter().any(|existing| existing == addr_token)
        {
            entry.push(addr_token.to_string());
        }
    }
    out
}

/// Parses `/proc/net/if_inet6` into interface-name -> `<ipv6>/<prefix>` lists.
pub fn parse_proc_if_inet6_by_interface(content: &str) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for line in content.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 6 {
            continue;
        }
        let hex_addr = parts[0];
        let hex_prefix = parts[2];
        let iface = parts[5];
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
        let formatted = match u8::from_str_radix(hex_prefix, 16) {
            Ok(prefix) if prefix <= 128 => format!("{ip}/{prefix}"),
            _ => ip.to_string(),
        };
        let entry = out.entry(iface.to_string()).or_default();
        if entry.len() < MAX_REPORTED_ADDRESSES_PER_INTERFACE && !entry.contains(&formatted) {
            entry.push(formatted);
        }
    }
    out
}

fn is_valid_capture_address(value: &str) -> bool {
    if value.is_empty() || value.len() > 70 {
        return false;
    }
    match value.split_once('/') {
        Some((addr, prefix)) => {
            let Ok(prefix_len) = prefix.parse::<u8>() else {
                return false;
            };
            match addr.parse::<IpAddr>() {
                Ok(IpAddr::V4(_)) => prefix_len <= 32,
                Ok(IpAddr::V6(_)) => prefix_len <= 128,
                Err(_) => false,
            }
        }
        None => value.parse::<IpAddr>().is_ok(),
    }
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

    #[test]
    fn builds_real_capture_interfaces_without_inventing_if0_names() {
        let ip_output = "\
1: lo    inet 127.0.0.1/8 scope host lo\\       valid_lft forever preferred_lft forever
2: eth0@if9    inet 10.24.0.8/24 brd 10.24.0.255 scope global eth0\\       valid_lft forever preferred_lft forever
2: eth0    inet6 fd00::42/64 scope global\\       valid_lft forever preferred_lft forever
";
        let addrs = parse_ip_addr_oneline(ip_output);
        let sys_entries = vec![
            SysNetInterfaceEntry {
                name: "lo".to_string(),
                operstate: Some("unknown".to_string()),
                flags: Some(IFF_UP | IFF_LOOPBACK),
            },
            SysNetInterfaceEntry {
                name: "eth0".to_string(),
                operstate: Some("up".to_string()),
                flags: Some(IFF_UP),
            },
            SysNetInterfaceEntry {
                name: "mirror0".to_string(),
                operstate: Some("down".to_string()),
                flags: Some(0),
            },
        ];

        let ifaces = build_capture_interfaces(true, &sys_entries, &addrs);
        let names: Vec<&str> = ifaces.iter().map(|i| i.name.as_str()).collect();
        // Linux lists "any" first, then up non-loopback, then down non-loopback, then loopback.
        assert_eq!(names, vec!["any", "eth0", "mirror0", "lo"]);
        assert_eq!(ifaces[1].addresses, vec!["10.24.0.8/24", "fd00::42/64"]);
        assert_eq!(ifaces[1].is_up, Some(true));
        assert_eq!(ifaces[1].is_loopback, Some(false));
        assert_eq!(ifaces[2].addresses, Vec::<String>::new());
        assert_eq!(ifaces[2].is_up, Some(false));
        assert_eq!(ifaces[3].is_loopback, Some(true));
        assert!(
            !names.iter().any(|n| n.starts_with("if")),
            "must never invent synthetic if0/if1 names: {names:?}"
        );
    }

    fn sys_entry(name: &str) -> SysNetInterfaceEntry {
        SysNetInterfaceEntry {
            name: name.to_string(),
            operstate: Some("up".to_string()),
            flags: Some(IFF_UP),
        }
    }

    #[test]
    fn a_capture_interface_name_tcpdump_could_misread_is_never_offered() {
        let sys_entries: Vec<SysNetInterfaceEntry> = ["eth0", "-w", "bad name", "any", "eth0;x"]
            .into_iter()
            .map(sys_entry)
            .collect();
        let names: Vec<String> = build_capture_interfaces(true, &sys_entries, &BTreeMap::new())
            .into_iter()
            .map(|interface| interface.name)
            .collect();
        assert_eq!(names, vec!["any", "eth0"]);
    }

    #[test]
    fn linux_always_offers_any_first_even_with_nothing_else_listed() {
        let interfaces = build_capture_interfaces(true, &[], &BTreeMap::new());
        assert_eq!(
            interfaces,
            vec![CaptureInterfaceInfo {
                name: "any".to_string(),
                addresses: Vec::new(),
                is_up: Some(true),
                is_loopback: Some(false),
            }]
        );
        // "any" is a Linux pseudo-interface: nowhere else is it offered.
        assert!(build_capture_interfaces(false, &[], &BTreeMap::new()).is_empty());
    }

    #[test]
    fn at_most_so_many_capture_interfaces_are_reported() {
        let sys_entries: Vec<SysNetInterfaceEntry> = (0..300)
            .map(|index| sys_entry(&format!("veth{index}")))
            .collect();
        let interfaces = build_capture_interfaces(true, &sys_entries, &BTreeMap::new());
        assert_eq!(interfaces.len(), MAX_REPORTED_CAPTURE_INTERFACES);
        assert_eq!(interfaces.first().map(|i| i.name.as_str()), Some("any"));
    }
}
