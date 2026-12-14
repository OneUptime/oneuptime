//! Which SMTP servers a project's email may reach, as Node's `DataSourceEgressGuard`
//! (`Common/Server/Utils/DataSource/EgressGuard.ts`) decides it for `MailService`: the
//! host of a project's own SMTP server is resolved once, every address it resolves to
//! is checked, and the email goes only to those addresses.
//!
//! Loopback, link-local, cloud metadata, multicast and reserved addresses are never
//! reached; private networks, shared and benchmarking ranges and documentation
//! addresses are not reached either where the server is told to keep off them
//! (`shouldBlockPrivateAddresses`: `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES`, or billing).

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use async_trait::async_trait;

/// What the SMTP check calls the server in its messages (`targetLabel`).
pub const SMTP_SERVER_LABEL: &str = "SMTP server";

/// Why an address is not reached (`AddressVerdict` when `blocked`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BlockedAddress {
    /// The reason, in Node's words.
    pub reason: &'static str,
    /// Whether it is blocked only because private networks are (`isPrivateNetwork`).
    pub is_private_network: bool,
}

const fn always(reason: &'static str) -> Option<BlockedAddress> {
    Some(BlockedAddress {
        reason,
        is_private_network: false,
    })
}

const fn private(reason: &'static str) -> Option<BlockedAddress> {
    Some(BlockedAddress {
        reason,
        is_private_network: true,
    })
}

/// The IPv4 ranges never reached (`ALWAYS_BLOCKED_IPV4_RANGE_SPECS`), in Node's order.
const ALWAYS_BLOCKED_IPV4: [([u8; 4], u32, &str); 8] = [
    ([127, 0, 0, 0], 8, "loopback address"),
    (
        [169, 254, 0, 0],
        16,
        "link-local address (cloud metadata range)",
    ),
    ([100, 100, 100, 200], 32, "cloud metadata address"),
    ([168, 63, 129, 16], 32, "cloud platform metadata address"),
    ([192, 0, 0, 192], 32, "cloud metadata address"),
    ([0, 0, 0, 0], 8, "unspecified address"),
    ([224, 0, 0, 0], 4, "multicast address"),
    ([240, 0, 0, 0], 4, "reserved address"),
];

/// The IPv4 ranges not reached while private networks are blocked
/// (`PRIVATE_IPV4_RANGE_SPECS`), in Node's order.
const PRIVATE_IPV4: [([u8; 4], u32, &str); 9] = [
    ([10, 0, 0, 0], 8, "private network address"),
    ([172, 16, 0, 0], 12, "private network address"),
    ([192, 168, 0, 0], 16, "private network address"),
    ([100, 64, 0, 0], 10, "carrier-grade NAT address"),
    ([192, 0, 0, 0], 24, "IETF protocol assignment address"),
    ([198, 18, 0, 0], 15, "benchmarking address"),
    ([192, 0, 2, 0], 24, "documentation address"),
    ([198, 51, 100, 0], 24, "documentation address"),
    ([203, 0, 113, 0], 24, "documentation address"),
];

fn in_range(ip: Ipv4Addr, base: [u8; 4], mask_bits: u32) -> bool {
    let mask = u32::MAX.checked_shl(32 - mask_bits).unwrap_or(0);
    u32::from(ip) & mask == u32::from(Ipv4Addr::from(base)) & mask
}

/// `checkIpv4`.
fn check_ipv4(ip: Ipv4Addr, block_private: bool) -> Option<BlockedAddress> {
    if ip == Ipv4Addr::BROADCAST {
        return always("broadcast address");
    }
    let private_ranges: &[([u8; 4], u32, &str)] = if block_private { &PRIVATE_IPV4 } else { &[] };
    ALWAYS_BLOCKED_IPV4
        .iter()
        .find(|(base, bits, _)| in_range(ip, *base, *bits))
        .and_then(|(_, _, reason)| always(reason))
        .or_else(|| {
            private_ranges
                .iter()
                .find(|(base, bits, _)| in_range(ip, *base, *bits))
                .and_then(|(_, _, reason)| private(reason))
        })
}

/// The IPv4 address two groups of an IPv6 address hold, each bit flipped when
/// `invert` (Teredo's client address).
fn embedded_ipv4(groups: &[u16; 8], high: usize, invert: bool) -> Ipv4Addr {
    let flip = if invert { 0xffff } else { 0 };
    let [a, b] = (groups[high] ^ flip).to_be_bytes();
    let [c, d] = (groups[high + 1] ^ flip).to_be_bytes();
    Ipv4Addr::new(a, b, c, d)
}

/// `getStrictestVerdict`: a block for every network first, then one for private ones.
fn strictest(
    left: Option<BlockedAddress>,
    right: Option<BlockedAddress>,
) -> Option<BlockedAddress> {
    let everywhere = |verdict: Option<BlockedAddress>| verdict.filter(|v| !v.is_private_network);
    everywhere(left).or(everywhere(right)).or(left).or(right)
}

/// `checkIpv6`, over the address's eight groups.
fn check_ipv6(ip: Ipv6Addr, block_private: bool) -> Option<BlockedAddress> {
    let g = ip.segments();
    let starts = |prefix: &[u16]| g.starts_with(prefix);
    // IPv4-mapped and the well-known NAT64 prefix hold an IPv4 address to check.
    if starts(&[0, 0, 0, 0, 0, 0xffff]) || starts(&[0x64, 0xff9b, 0, 0, 0, 0]) {
        return check_ipv4(embedded_ipv4(&g, 6, false), block_private);
    }
    if g == [0; 8] {
        return always("unspecified address");
    }
    if g == [0, 0, 0, 0, 0, 0, 0, 1] {
        return always("loopback address");
    }
    if starts(&[0xfd00, 0x0ec2]) || g == [0xfd20, 0x00ce, 0, 0, 0, 0, 0, 0x0254] {
        return always("cloud metadata address");
    }
    if starts(&[0x64, 0xff9b, 1]) || starts(&[0, 0, 0, 0, 0xffff, 0]) {
        return always("IPv4 translation address");
    }
    if starts(&[0, 0, 0, 0, 0, 0]) {
        return check_ipv4(embedded_ipv4(&g, 6, false), block_private);
    }
    // 6to4 keeps its IPv4 gateway in the next 32 bits; Teredo its server and,
    // inverted, its client.
    if g[0] == 0x2002 {
        return check_ipv4(embedded_ipv4(&g, 1, false), block_private);
    }
    if g[0] == 0x2001 && g[1] == 0 {
        return strictest(
            check_ipv4(embedded_ipv4(&g, 2, false), block_private),
            check_ipv4(embedded_ipv4(&g, 6, true), block_private),
        );
    }
    if g[0] & 0xffc0 == 0xfe80 {
        return always("link-local address");
    }
    if g[0] & 0xff00 == 0xff00 {
        return always("multicast address");
    }
    if !block_private {
        return None;
    }
    if g[0] & 0xfe00 == 0xfc00 || g[0] & 0xffc0 == 0xfec0 {
        return private("private network address");
    }
    if starts(&[0x2001, 0x0db8]) {
        return private("documentation address");
    }
    None
}

/// Why `ip` is not reached, or `None` when it may be (`checkAddress`).
pub fn check_address(ip: IpAddr, block_private: bool) -> Option<BlockedAddress> {
    match ip {
        IpAddr::V4(ip) => check_ipv4(ip, block_private),
        IpAddr::V6(ip) => check_ipv6(ip, block_private),
    }
}

/// An address as Node's `net.isIP` reads one: an IPv4 address in four decimal parts,
/// or an IPv6 address, which may name its zone after `%`.
pub fn ip_literal(text: &str) -> Option<IpAddr> {
    let address = match text.split_once('%') {
        Some((address, zone)) if address.contains(':') && !zone.is_empty() => address,
        _ => text,
    };
    address.parse().ok()
}

/// Where host names are looked up (`resolveFunction`; the system's resolver by
/// default).
#[async_trait]
pub trait HostResolver: Send + Sync + fmt::Debug {
    /// Every address `host` resolves to, or why it does not resolve.
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String>;
}

/// The system's resolver (`getaddrinfo`).
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

#[async_trait]
impl HostResolver for SystemResolver {
    async fn resolve(&self, host: &str) -> Result<Vec<IpAddr>, String> {
        let found = tokio::net::lookup_host((host, 0))
            .await
            .map_err(|error| error.to_string())?;
        Ok(found.map(|address| address.ip()).collect())
    }
}

/// How the SMTP check is made: whether private networks are kept off, and whether
/// its messages say what a host resolved to (`includeResolvedAddressInError`, which
/// is said only where private networks are not kept off).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EgressPolicy {
    /// `shouldBlockPrivateAddresses`.
    pub block_private_addresses: bool,
    /// `shouldIncludeResolutionDetail`.
    pub include_resolution_detail: bool,
}

impl EgressPolicy {
    /// The policy of a server that blocks private networks or not, saying what a host
    /// resolved to only where it does not (Node's default).
    pub const fn new(block_private_addresses: bool) -> Self {
        Self {
            block_private_addresses,
            include_resolution_detail: !block_private_addresses,
        }
    }
}

/// The addresses `host` may be reached at, or why it may not be, in Node's words
/// (`assertHostnameAllowed`: an `EgressGuardException`, a `BadDataException`).
pub async fn allowed_addresses(
    host: &str,
    label: &str,
    policy: EgressPolicy,
    resolver: &dyn HostResolver,
) -> Result<Vec<IpAddr>, String> {
    if host.is_empty() {
        return Err(format!("{label} host is required."));
    }
    let bare = host.strip_prefix('[').unwrap_or(host);
    let bare = bare.strip_suffix(']').unwrap_or(bare);
    let block = policy.block_private_addresses;
    if let Some(ip) = ip_literal(bare) {
        return match check_address(ip, block) {
            Some(blocked) => Err(format!(
                "{label} host {bare} is not allowed: {}.",
                blocked.reason
            )),
            None => Ok(vec![ip]),
        };
    }
    let detail = policy.include_resolution_detail;
    let unreachable = format!("{label} host {bare} could not be reached.");
    let lower = label.to_lowercase();
    let addresses = match resolver.resolve(bare).await {
        Ok(addresses) => addresses,
        Err(_) if !detail => return Err(unreachable),
        Err(error) => return Err(format!("Could not resolve {lower} host {bare}: {error}")),
    };
    if addresses.is_empty() {
        return Err(if detail {
            format!("Could not resolve {lower} host {bare}.")
        } else {
            unreachable
        });
    }
    let blocked = addresses
        .iter()
        .find_map(|ip| check_address(*ip, block).map(|blocked| (ip, blocked)));
    match blocked {
        None => Ok(addresses),
        Some(_) if !detail => Err(unreachable),
        Some((ip, blocked)) => Err(format!(
            "{label} host {bare} resolves to {ip}, which is not allowed: {}.",
            blocked.reason
        )),
    }
}
