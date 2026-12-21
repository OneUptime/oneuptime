//! Probe network interface & host IP address collection and normalization matching
//! `packages/Common/Types/Probe/ProbeInterfaceAddresses.ts` (`#10429`, `#10633`, `#14222`).

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

#[cfg(test)]
#[path = "interface_addresses_coverage_tests.rs"]
mod coverage_tests;

#[cfg(target_os = "linux")]
use rustix::io::Errno;
#[cfg(target_os = "linux")]
use rustix::net::netlink::SocketAddrNetlink;
#[cfg(target_os = "linux")]
use rustix::net::sockopt::{set_socket_timeout, Timeout};
#[cfg(target_os = "linux")]
use rustix::net::{
    bind, recvfrom, sendto, socket_with, AddressFamily, RecvFlags, SendFlags, SocketFlags,
    SocketType,
};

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

/// Discovers real OS network interfaces for packet capture (`NetworkInterfaces.ts` parity).
///
/// On Linux, reads `/sys/class/net` and queries the kernel directly over rtnetlink
/// (`RTM_GETADDR`) so both IPv4 and IPv6 addresses with prefix lengths are reported even
/// in minimal images without `iproute2`. Falls back to `ip -o addr show` and
/// `/proc/net/if_inet6` only when rtnetlink is unavailable — never fabricating fake
/// interface names like `if0`.
pub async fn list_capture_interfaces() -> Vec<CaptureInterfaceInfo> {
    let sys_entries = read_sys_class_net();
    let mut addresses_by_iface: BTreeMap<String, Vec<String>> = BTreeMap::new();

    #[cfg(target_os = "linux")]
    let netlink_ok = {
        let ifindex_to_name: BTreeMap<u32, String> = sys_entries
            .iter()
            .filter_map(|e| e.ifindex.map(|idx| (idx, e.name.clone())))
            .collect();
        match tokio::task::spawn_blocking(move || {
            read_netlink_interface_addresses(&ifindex_to_name)
        })
        .await
        {
            Ok(Ok(addrs)) => {
                merge_interface_addresses(&mut addresses_by_iface, addrs);
                true
            }
            _ => false,
        }
    };

    #[cfg(not(target_os = "linux"))]
    let netlink_ok = false;

    if !netlink_ok {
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
    }

    build_capture_interfaces(cfg!(target_os = "linux"), &sys_entries, &addresses_by_iface)
}

/// Raw Linux `/sys/class/net/<iface>` metadata for one interface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SysNetInterfaceEntry {
    pub name: String,
    pub operstate: Option<String>,
    pub flags: Option<u64>,
    pub ifindex: Option<u32>,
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
        let ifindex = std::fs::read_to_string(base.join("ifindex"))
            .ok()
            .and_then(|raw| raw.trim().parse::<u32>().ok());
        out.push(SysNetInterfaceEntry {
            name,
            operstate,
            flags,
            ifindex,
        });
    }
    out
}

// Linux UAPI netlink/rtnetlink wire constants (`<linux/netlink.h>`, `<linux/rtnetlink.h>`,
// `<linux/if_addr.h>`). Identical across all Linux architectures.
const NLMSG_HDRLEN: usize = 16;
const IFADDRMSG_LEN: usize = 8;
const RTA_HDRLEN: usize = 4;

const NLMSG_NOOP: u16 = 1;
const NLMSG_ERROR: u16 = 2;
const NLMSG_DONE: u16 = 3;
const RTM_NEWADDR: u16 = 20;
#[cfg(target_os = "linux")]
const RTM_GETADDR: u16 = 22;

#[cfg(target_os = "linux")]
const NLM_F_REQUEST: u16 = 0x0001;
const NLM_F_MULTI: u16 = 0x0002;
#[cfg(target_os = "linux")]
const NLM_F_ROOT: u16 = 0x0100;
#[cfg(target_os = "linux")]
const NLM_F_MATCH: u16 = 0x0200;

const AF_INET_U8: u8 = 2;
const AF_INET6_U8: u8 = 10;

const IFA_ADDRESS: u16 = 1;
const IFA_LOCAL: u16 = 2;
const IFA_LABEL: u16 = 3;
const NLA_TYPE_MASK: u16 = 0x3fff;

/// One interface address decoded from a Linux `RTM_NEWADDR` netlink message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetlinkInterfaceAddress {
    pub ifindex: u32,
    pub label: Option<String>,
    pub address: String,
}

/// Decoded contents of one netlink datagram from an `RTM_GETADDR` dump.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetlinkDumpChunk {
    pub addresses: Vec<NetlinkInterfaceAddress>,
    pub done: bool,
    pub is_multipart: bool,
}

const fn nlmsg_align(len: usize) -> usize {
    (len + 3) & !3
}

/// Parses one raw rtnetlink datagram returned from `RTM_GETADDR` into interface addresses.
pub fn parse_rtnetlink_addr_chunk(buf: &[u8]) -> Result<NetlinkDumpChunk, i32> {
    let mut addresses = Vec::new();
    let mut done = false;
    let mut is_multipart = false;
    let mut offset = 0usize;

    while offset + NLMSG_HDRLEN <= buf.len() {
        let hdr = &buf[offset..offset + NLMSG_HDRLEN];
        let nlmsg_len = u32::from_ne_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
        let nlmsg_type = u16::from_ne_bytes([hdr[4], hdr[5]]);
        let nlmsg_flags = u16::from_ne_bytes([hdr[6], hdr[7]]);

        if nlmsg_len < NLMSG_HDRLEN || offset.saturating_add(nlmsg_len) > buf.len() {
            break;
        }
        if (nlmsg_flags & NLM_F_MULTI) != 0 {
            is_multipart = true;
        }

        let payload = &buf[offset + NLMSG_HDRLEN..offset + nlmsg_len];
        match nlmsg_type {
            NLMSG_NOOP => {}
            NLMSG_DONE => {
                done = true;
                break;
            }
            NLMSG_ERROR => {
                if payload.len() >= 4 {
                    let err = i32::from_ne_bytes([payload[0], payload[1], payload[2], payload[3]]);
                    if err != 0 {
                        return Err(err);
                    }
                }
            }
            RTM_NEWADDR => {
                if let Some(entry) = parse_ifaddrmsg(payload) {
                    addresses.push(entry);
                }
            }
            _ => {}
        }

        let step = nlmsg_align(nlmsg_len);
        if step == 0 {
            break;
        }
        offset = offset.saturating_add(step);
    }

    Ok(NetlinkDumpChunk {
        addresses,
        done,
        is_multipart,
    })
}

fn parse_ifaddrmsg(payload: &[u8]) -> Option<NetlinkInterfaceAddress> {
    if payload.len() < IFADDRMSG_LEN {
        return None;
    }
    let ifa_family = payload[0];
    let ifa_prefixlen = payload[1];
    let ifa_index = u32::from_ne_bytes([payload[4], payload[5], payload[6], payload[7]]);

    if ifa_family != AF_INET_U8 && ifa_family != AF_INET6_U8 {
        return None;
    }

    let mut addr_attr: Option<IpAddr> = None;
    let mut local_attr: Option<IpAddr> = None;
    let mut label: Option<String> = None;

    let attrs = &payload[IFADDRMSG_LEN..];
    let mut pos = 0usize;
    while pos + RTA_HDRLEN <= attrs.len() {
        let rta_len = u16::from_ne_bytes([attrs[pos], attrs[pos + 1]]) as usize;
        let rta_type = u16::from_ne_bytes([attrs[pos + 2], attrs[pos + 3]]) & NLA_TYPE_MASK;
        if rta_len < RTA_HDRLEN || pos.saturating_add(rta_len) > attrs.len() {
            break;
        }
        let val = &attrs[pos + RTA_HDRLEN..pos + rta_len];
        match rta_type {
            IFA_ADDRESS => {
                addr_attr = parse_rtattr_ip(ifa_family, val);
            }
            IFA_LOCAL => {
                local_attr = parse_rtattr_ip(ifa_family, val);
            }
            IFA_LABEL => {
                let end = val.iter().position(|&b| b == 0).unwrap_or(val.len());
                if let Ok(s) = std::str::from_utf8(&val[..end]) {
                    let trimmed = s.trim();
                    if !trimmed.is_empty() {
                        label = Some(trimmed.to_string());
                    }
                }
            }
            _ => {}
        }
        let step = nlmsg_align(rta_len);
        if step == 0 {
            break;
        }
        pos = pos.saturating_add(step);
    }

    // Prefer IFA_LOCAL over IFA_ADDRESS: on point-to-point links IFA_LOCAL is the local
    // interface address while IFA_ADDRESS is the remote peer, matching glibc getifaddrs and `ip`.
    let ip = local_attr.or(addr_attr)?;
    let max_prefix = match ip {
        IpAddr::V4(_) => 32,
        IpAddr::V6(_) => 128,
    };
    let address = if ifa_prefixlen <= max_prefix {
        format!("{ip}/{ifa_prefixlen}")
    } else {
        ip.to_string()
    };

    Some(NetlinkInterfaceAddress {
        ifindex: ifa_index,
        label,
        address,
    })
}

fn parse_rtattr_ip(family: u8, bytes: &[u8]) -> Option<IpAddr> {
    match family {
        AF_INET_U8 => {
            let octets: [u8; 4] = bytes.try_into().ok()?;
            Some(IpAddr::V4(Ipv4Addr::from(octets)))
        }
        AF_INET6_U8 => {
            let octets: [u8; 16] = bytes.try_into().ok()?;
            Some(IpAddr::V6(Ipv6Addr::from(octets)))
        }
        _ => None,
    }
}

/// Groups decoded netlink addresses by interface name, resolving `ifindex` from
/// `/sys/class/net/<iface>/ifindex` first and falling back to `IFA_LABEL`.
pub fn group_netlink_addresses_by_interface(
    entries: &[NetlinkInterfaceAddress],
    ifindex_to_name: &BTreeMap<u32, String>,
) -> BTreeMap<String, Vec<String>> {
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for entry in entries {
        let iface = ifindex_to_name
            .get(&entry.ifindex)
            .map(String::as_str)
            .or_else(|| {
                entry
                    .label
                    .as_deref()
                    .map(|label| label.split('@').next().unwrap_or(label))
            });
        let Some(iface) = iface else {
            continue;
        };
        if !is_valid_capture_interface_name(iface) || !is_valid_capture_address(&entry.address) {
            continue;
        }
        let list = out.entry(iface.to_string()).or_default();
        if list.len() < MAX_REPORTED_ADDRESSES_PER_INTERFACE && !list.contains(&entry.address) {
            list.push(entry.address.clone());
        }
    }
    out
}

/// Queries Linux rtnetlink (`RTM_GETADDR` with `AF_UNSPEC`) without spawning external
/// commands or using `unsafe` code, returning every IPv4 and IPv6 interface address
/// with its prefix length.
#[cfg(target_os = "linux")]
pub fn read_netlink_interface_addresses(
    ifindex_to_name: &BTreeMap<u32, String>,
) -> Result<BTreeMap<String, Vec<String>>, std::io::Error> {
    const MAX_RECV_CHUNKS: usize = 256;
    const RECV_BUF_LEN: usize = 32 * 1024;
    const SOCKET_TIMEOUT: Duration = Duration::from_secs(2);

    // Passing `None` for protocol selects NETLINK_ROUTE (protocol 0).
    let fd = socket_with(
        AddressFamily::NETLINK,
        SocketType::RAW,
        SocketFlags::CLOEXEC,
        None,
    )
    .map_err(std::io::Error::from)?;

    set_socket_timeout(&fd, Timeout::Recv, Some(SOCKET_TIMEOUT)).map_err(std::io::Error::from)?;
    set_socket_timeout(&fd, Timeout::Send, Some(SOCKET_TIMEOUT)).map_err(std::io::Error::from)?;

    // Bind with port id 0 so the kernel assigns a unique netlink port id.
    bind(&fd, &SocketAddrNetlink::new(0, 0)).map_err(std::io::Error::from)?;

    let mut request = [0u8; NLMSG_HDRLEN + IFADDRMSG_LEN];
    let total_len = request.len() as u32;
    let flags = NLM_F_REQUEST | NLM_F_ROOT | NLM_F_MATCH;
    request[0..4].copy_from_slice(&total_len.to_ne_bytes());
    request[4..6].copy_from_slice(&RTM_GETADDR.to_ne_bytes());
    request[6..8].copy_from_slice(&flags.to_ne_bytes());
    request[8..12].copy_from_slice(&1u32.to_ne_bytes());
    // Bytes 12..16 = nlmsg_pid (0); bytes 16..24 = ifaddrmsg with ifa_family = AF_UNSPEC (0).

    let kernel = SocketAddrNetlink::new(0, 0);
    loop {
        match sendto(&fd, &request, SendFlags::empty(), &kernel) {
            Ok(_) => break,
            Err(Errno::INTR) => continue,
            Err(err) => return Err(std::io::Error::from(err)),
        }
    }

    let mut all_entries = Vec::new();
    let mut buf = vec![0u8; RECV_BUF_LEN];
    for _ in 0..MAX_RECV_CHUNKS {
        let (n, sender) = match recvfrom(&fd, &mut buf[..], RecvFlags::empty()) {
            Ok((n, _raw_len, addr)) => (n, addr),
            Err(Errno::INTR) => continue,
            Err(err) => return Err(std::io::Error::from(err)),
        };
        if n == 0 {
            break;
        }
        // Only accept responses originating from the kernel (port id 0).
        if let Some(addr) = sender {
            if let Ok(nl_addr) = SocketAddrNetlink::try_from(addr) {
                if nl_addr.pid() != 0 {
                    continue;
                }
            }
        }
        let chunk = parse_rtnetlink_addr_chunk(&buf[..n])
            .map_err(|nl_err| std::io::Error::from_raw_os_error(nl_err.saturating_neg()))?;
        all_entries.extend(chunk.addresses);
        if chunk.done || !chunk.is_multipart {
            break;
        }
    }

    Ok(group_netlink_addresses_by_interface(
        &all_entries,
        ifindex_to_name,
    ))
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
                ifindex: Some(1),
            },
            SysNetInterfaceEntry {
                name: "eth0".to_string(),
                operstate: Some("up".to_string()),
                flags: Some(IFF_UP),
                ifindex: Some(2),
            },
            SysNetInterfaceEntry {
                name: "mirror0".to_string(),
                operstate: Some("down".to_string()),
                flags: Some(0),
                ifindex: Some(3),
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
            ifindex: None,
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

    fn build_rtattr(rta_type: u16, value: &[u8]) -> Vec<u8> {
        let len = (RTA_HDRLEN + value.len()) as u16;
        let mut buf = Vec::with_capacity(nlmsg_align(len as usize));
        buf.extend_from_slice(&len.to_ne_bytes());
        buf.extend_from_slice(&rta_type.to_ne_bytes());
        buf.extend_from_slice(value);
        while buf.len() % 4 != 0 {
            buf.push(0);
        }
        buf
    }

    fn build_nlmsg(nlmsg_type: u16, nlmsg_flags: u16, payload: &[u8]) -> Vec<u8> {
        let len = (NLMSG_HDRLEN + payload.len()) as u32;
        let mut buf = Vec::with_capacity(nlmsg_align(len as usize));
        buf.extend_from_slice(&len.to_ne_bytes());
        buf.extend_from_slice(&nlmsg_type.to_ne_bytes());
        buf.extend_from_slice(&nlmsg_flags.to_ne_bytes());
        buf.extend_from_slice(&1u32.to_ne_bytes()); // seq
        buf.extend_from_slice(&0u32.to_ne_bytes()); // pid
        buf.extend_from_slice(payload);
        while buf.len() % 4 != 0 {
            buf.push(0);
        }
        buf
    }

    fn build_rtm_newaddr(
        family: u8,
        prefixlen: u8,
        ifindex: u32,
        attrs: &[(u16, &[u8])],
    ) -> Vec<u8> {
        let mut payload = vec![family, prefixlen, 0, 0]; // family, prefixlen, flags, scope
        payload.extend_from_slice(&ifindex.to_ne_bytes());
        for (rta_type, value) in attrs {
            payload.extend_from_slice(&build_rtattr(*rta_type, value));
        }
        build_nlmsg(RTM_NEWADDR, NLM_F_MULTI, &payload)
    }

    #[test]
    fn parses_rtnetlink_ipv4_ipv6_and_point_to_point_messages() {
        let mut chunk = Vec::new();
        // Loopback IPv4 with both IFA_ADDRESS and IFA_LOCAL.
        chunk.extend_from_slice(&build_rtm_newaddr(
            AF_INET_U8,
            8,
            1,
            &[
                (IFA_ADDRESS, &[127, 0, 0, 1]),
                (IFA_LOCAL, &[127, 0, 0, 1]),
                (IFA_LABEL, b"lo\0"),
            ],
        ));
        // eth0 IPv4 + IPv6.
        chunk.extend_from_slice(&build_rtm_newaddr(
            AF_INET_U8,
            24,
            2,
            &[
                (IFA_ADDRESS, &[10, 0, 0, 2]),
                (IFA_LOCAL, &[10, 0, 0, 2]),
                (IFA_LABEL, b"eth0\0"),
            ],
        ));
        chunk.extend_from_slice(&build_rtm_newaddr(
            AF_INET6_U8,
            64,
            2,
            &[(
                IFA_ADDRESS,
                &Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 0x42).octets(),
            )],
        ));
        // Point-to-point link where IFA_LOCAL is the local address and IFA_ADDRESS is the remote peer.
        chunk.extend_from_slice(&build_rtm_newaddr(
            AF_INET_U8,
            32,
            9,
            &[
                (IFA_ADDRESS, &[100, 64, 0, 1]),
                (IFA_LOCAL, &[100, 64, 0, 2]),
                (IFA_LABEL, b"tun0\0"),
            ],
        ));
        // NLMSG_DONE terminator.
        chunk.extend_from_slice(&build_nlmsg(NLMSG_DONE, NLM_F_MULTI, &0i32.to_ne_bytes()));

        let parsed = match parse_rtnetlink_addr_chunk(&chunk) {
            Ok(parsed) => parsed,
            Err(err) => unreachable!("valid netlink chunk failed with errno {err}"),
        };
        assert!(parsed.done);
        assert!(parsed.is_multipart);
        assert_eq!(parsed.addresses.len(), 4);

        let mut ifindex_to_name = BTreeMap::new();
        ifindex_to_name.insert(1, "lo".to_string());
        ifindex_to_name.insert(2, "eth0".to_string());
        // Intentionally omit ifindex 9 to exercise IFA_LABEL fallback.
        let grouped = group_netlink_addresses_by_interface(&parsed.addresses, &ifindex_to_name);

        assert_eq!(grouped.get("lo"), Some(&vec!["127.0.0.1/8".to_string()]));
        assert_eq!(
            grouped.get("eth0"),
            Some(&vec!["10.0.0.2/24".to_string(), "fd00::42/64".to_string()])
        );
        // Must pick IFA_LOCAL (100.64.0.2/32), never peer IFA_ADDRESS (100.64.0.1/32).
        assert_eq!(
            grouped.get("tun0"),
            Some(&vec!["100.64.0.2/32".to_string()])
        );
    }

    #[test]
    fn parses_rtnetlink_error_and_handles_truncated_buffers_safely() {
        let err_msg = build_nlmsg(NLMSG_ERROR, 0, &(-13i32).to_ne_bytes());
        assert_eq!(parse_rtnetlink_addr_chunk(&err_msg), Err(-13));

        // Zero-errno NLMSG_ERROR is an ACK, not a failure.
        let ack_msg = build_nlmsg(NLMSG_ERROR, 0, &0i32.to_ne_bytes());
        let ack = match parse_rtnetlink_addr_chunk(&ack_msg) {
            Ok(ack) => ack,
            Err(err) => unreachable!("ack should not fail: {err}"),
        };
        assert!(ack.addresses.is_empty());

        // Truncated header / zero nlmsg_len must not panic or loop forever.
        let mut zero_len = [0u8; 32];
        zero_len[4..6].copy_from_slice(&RTM_NEWADDR.to_ne_bytes());
        let empty = match parse_rtnetlink_addr_chunk(&zero_len) {
            Ok(empty) => empty,
            Err(err) => unreachable!("truncated buffer should not return errno: {err}"),
        };
        assert!(empty.addresses.is_empty());
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn linux_netlink_reports_real_ipv4_addresses_with_prefix_lengths_without_ip_binary() {
        let sys_entries = read_sys_class_net();
        let ifindex_to_name: BTreeMap<u32, String> = sys_entries
            .iter()
            .filter_map(|e| e.ifindex.map(|idx| (idx, e.name.clone())))
            .collect();

        let from_netlink = match read_netlink_interface_addresses(&ifindex_to_name) {
            Ok(addrs) => addrs,
            Err(err) => unreachable!("rtnetlink RTM_GETADDR failed on Linux host: {err}"),
        };

        // Loopback always has IPv4 127.0.0.1/8 on Linux.
        let lo_addrs = from_netlink.get("lo").cloned().unwrap_or_default();
        assert!(
            lo_addrs.iter().any(|addr| addr == "127.0.0.1/8"),
            "expected lo to include 127.0.0.1/8 from rtnetlink, got: {lo_addrs:?}"
        );

        // Compare every IPv4 CIDR address reported by rtnetlink against `ip -o addr show`
        // when `ip` is installed on the test host.
        if let Ok(output) = std::process::Command::new("ip")
            .args(["-o", "-4", "addr", "show"])
            .output()
        {
            if output.status.success() {
                let expected_v4 = parse_ip_addr_oneline(&String::from_utf8_lossy(&output.stdout));
                for (iface, expected_addrs) in &expected_v4 {
                    let actual_addrs = from_netlink.get(iface).cloned().unwrap_or_default();
                    for addr in expected_addrs {
                        assert!(
                            actual_addrs.contains(addr),
                            "rtnetlink missing IPv4 address {addr} on interface {iface}; got {actual_addrs:?}"
                        );
                    }
                }
            }
        }

        // End-to-end `list_capture_interfaces()` check: Linux reports "any" first,
        // and includes IPv4 addresses with prefix lengths on real interfaces.
        let interfaces = list_capture_interfaces().await;
        assert_eq!(
            interfaces.first().map(|iface| iface.name.as_str()),
            Some(ALL_CAPTURE_INTERFACES_NAME)
        );
        let has_ipv4_cidr = interfaces.iter().any(|iface| {
            iface.addresses.iter().any(|addr| {
                addr.split_once('/')
                    .and_then(|(ip, prefix)| {
                        ip.parse::<Ipv4Addr>().ok().zip(prefix.parse::<u8>().ok())
                    })
                    .is_some()
            })
        });
        assert!(
            has_ipv4_cidr,
            "expected list_capture_interfaces() to report IPv4 addresses with prefix lengths, got: {interfaces:?}"
        );
    }
}
