//! Trusted right-to-left `X-Forwarded-For` client IP resolution, IPv4/IPv6
//! normalization, embedded IPv4 unwrapping, and IPv6 `/64` rate-limit keying.
//!
//! Parity with `packages/Common/Server/Utils/ClientIp.ts`,
//! `packages/Common/Utils/IpCanonicalUtil.ts`, and
//! `packages/Common/Server/Utils/PrivateNetworkAddress.ts`.

use crate::node_env::{parse_whole_number, Least};
use axum::extract::ConnectInfo;
use http::HeaderMap;
use ou_config::EnvSource;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

/// Default number of trusted reverse proxies in front of OneUptime (`TRUSTED_PROXY_HOPS`).
pub const DEFAULT_TRUSTED_PROXY_HOPS: usize = 1;

/// Maximum accepted raw candidate length before parsing (`ClientIp.ts`).
pub const MAX_IP_CANDIDATE_LENGTH: usize = 64;

/// How many addresses' worth of allowance one IPv6 `/64` network shares (`ClientIp.ts`).
pub const IPV6_NETWORK_RATE_LIMIT_ROOM_IN_ADDRESSES: u64 = 10;

/// Resolved rate-limit client identity: canonical IP address and optional IPv6 `/64` prefix.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct RateLimitClient {
    /// Canonical IP literal (RFC 5952 for IPv6, dotted-quad for IPv4 or embedded IPv4),
    /// or the raw fallback bucket string (such as `"unknown"`).
    pub address: String,
    /// Canonical `/64` network (`"{g0:x}:{g1:x}:{g2:x}:{g3:x}::/64"`) for native IPv6
    /// addresses, or `None` for IPv4, embedded IPv4, and non-IP identifiers.
    pub ipv6_network_64: Option<String>,
}

impl RateLimitClient {
    /// Derives the rate-limit client identity from a resolved client IP string.
    ///
    /// Unwraps embedded IPv4 forms (`::ffff:0:0/96`, `64:ff9b::/96`, 6to4 `2002::/16`,
    /// Teredo `2001:0000::/32`) with `ipv6_network_64: None`; otherwise canonicalizes
    /// native IPv6 and computes its `/64` prefix.
    pub fn from_client_ip(client_ip: &str) -> Self {
        if let Some(embedded_v4) = get_embedded_ipv4(client_ip) {
            return Self {
                address: embedded_v4.to_string(),
                ipv6_network_64: None,
            };
        }

        Self {
            address: canonicalize_ip(client_ip),
            ipv6_network_64: get_ipv6_network_64(client_ip),
        }
    }
}

/// Configuration wrapper for resolving client IPs in Axum handlers and middleware.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ClientIpResolver {
    /// Number of trusted reverse proxies appending to `X-Forwarded-For`.
    /// `0` disables `X-Forwarded-For` entirely and uses only the transport peer.
    pub trusted_proxy_hops: usize,
}

impl Default for ClientIpResolver {
    fn default() -> Self {
        Self {
            trusted_proxy_hops: DEFAULT_TRUSTED_PROXY_HOPS,
        }
    }
}

impl ClientIpResolver {
    /// Creates a resolver with an explicit trusted proxy hop count.
    pub fn new(trusted_proxy_hops: usize) -> Self {
        Self { trusted_proxy_hops }
    }

    /// Reads `TRUSTED_PROXY_HOPS` from `env` as Node's
    /// `parseNumberEnvVar("TRUSTED_PROXY_HOPS", 1, { min: 0, isInteger: true })` does:
    /// any whole number from 0 up that JavaScript's `Number()` reads, so `2.0` and
    /// `0x2` are 2. Unset or blank keeps the default, 1; anything else keeps it too,
    /// and is logged with Node's warning.
    pub fn from_env(env: &EnvSource) -> Self {
        let hops = parse_whole_number(
            env,
            "TRUSTED_PROXY_HOPS",
            DEFAULT_TRUSTED_PROXY_HOPS as u64,
            Least::Zero,
        );
        Self {
            trusted_proxy_hops: usize::try_from(hops).unwrap_or(usize::MAX),
        }
    }

    /// Resolves the trusted client IP from HTTP headers and optional transport peer address.
    pub fn resolve(&self, headers: &HeaderMap, peer_ip: Option<IpAddr>) -> Option<String> {
        resolve_client_ip(headers, peer_ip, self.trusted_proxy_hops)
    }

    /// Resolves the trusted client IP from an Axum `http::Request` (extracting
    /// `ConnectInfo<SocketAddr>` from request extensions when present).
    pub fn resolve_from_request<B>(&self, req: &http::Request<B>) -> Option<String> {
        let peer_ip = req
            .extensions()
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ci| ci.0.ip());
        self.resolve(req.headers(), peer_ip)
    }
}

/// Resolved client IP attached to a request or extracted by handlers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientIp(pub Option<String>);

impl ClientIp {
    /// Returns the resolved IP address or `"unknown"` for rate-limit bucketing.
    pub fn as_rate_limit_key(&self) -> &str {
        self.0.as_deref().unwrap_or("unknown")
    }
}

/// Computes the IPv6 `/64` network rate limit (`10 * per_address_limit`).
pub fn get_ipv6_network_rate_limit(per_address_limit: u64) -> u64 {
    per_address_limit.saturating_mul(IPV6_NETWORK_RATE_LIMIT_ROOM_IN_ADDRESSES)
}

/// Normalizes a single `X-Forwarded-For` entry or socket address into a bare IP literal,
/// returning `None` when the candidate is empty, exceeds 64 chars, or is not a valid IP.
///
/// Handles:
/// - surrounding whitespace and optional surrounding double quotes
/// - `[2001:db8::1]` and `[2001:db8::1]:443`
/// - `203.0.113.7:51234`
/// - `::ffff:203.0.113.7` (case-insensitive IPv4-mapped prefix stripped)
pub fn normalize_ip_candidate(candidate: Option<&str>) -> Option<String> {
    let raw = candidate?;
    if raw.is_empty() || raw.len() > MAX_IP_CANDIDATE_LENGTH {
        return None;
    }

    let trimmed = raw.trim();
    let unquoted = trimmed
        .strip_prefix('"')
        .unwrap_or(trimmed)
        .strip_suffix('"')
        .unwrap_or(trimmed.strip_prefix('"').unwrap_or(trimmed))
        .trim();

    if unquoted.is_empty() {
        return None;
    }

    let mut value = unquoted;

    // `[2001:db8::1]` or `[2001:db8::1]:443`
    if let Some(rest) = value.strip_prefix('[') {
        let (inside, after) = rest.split_once(']')?;
        if !after.is_empty() {
            let port = after.strip_prefix(':')?;
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
        }
        value = inside;
    }

    // `203.0.113.7:51234` — only strip when there is exactly one colon and a dot
    let host_and_port = value
        .split_once(':')
        .filter(|(_, port)| value.contains('.') && !port.contains(':'));
    if let Some((host, _port)) = host_and_port {
        value = host;
    }

    // Strip `::ffff:` prefix (case-insensitive) when followed by a dotted IPv4 literal.
    // Compared as bytes: the candidate may hold any text, and slicing it as a `str`
    // at byte 7 would panic inside a multi-byte character.
    let mapped_v4 = value
        .as_bytes()
        .get(..7)
        .filter(|prefix| prefix.eq_ignore_ascii_case(b"::ffff:"))
        .and_then(|_| value.get(7..))
        .filter(|tail| tail.parse::<Ipv4Addr>().is_ok());
    if let Some(tail) = mapped_v4 {
        value = tail;
    }

    if value.is_empty()
        || !value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
    {
        return None;
    }

    // Final arbiter: strict standard IPv4 or IPv6 literal parsing.
    value.parse::<IpAddr>().ok()?;

    Some(value.to_string())
}

/// Resolves the client IP right-to-left from `X-Forwarded-For` using `trusted_proxy_hops`.
///
/// - `trusted_proxy_hops == 0`: ignores `X-Forwarded-For` and returns normalized `peer_ip`.
/// - Joins repeated `X-Forwarded-For` headers in wire order with `,`.
/// - Splits on `,` **without dropping unparseable entries** so caller-supplied entries
///   can never shift positional indexing.
/// - If `entries.len() >= trusted_proxy_hops`, reads `entries[entries.len() - trusted_proxy_hops]`
///   and fails closed to `None` if unparseable.
/// - If fewer entries than `trusted_proxy_hops`, falls back to normalized `peer_ip`.
pub fn resolve_client_ip(
    headers: &HeaderMap,
    peer_ip: Option<IpAddr>,
    trusted_proxy_hops: usize,
) -> Option<String> {
    let peer = peer_ip.and_then(|ip| normalize_ip_candidate(Some(&ip.to_string())));

    if trusted_proxy_hops == 0 {
        return peer;
    }

    let entries = extract_forwarded_for_entries(headers);
    if entries.len() >= trusted_proxy_hops {
        let index = entries.len() - trusted_proxy_hops;
        return normalize_ip_candidate(Some(&entries[index]));
    }

    peer
}

fn extract_forwarded_for_entries(headers: &HeaderMap) -> Vec<String> {
    let mut joined = String::new();
    for val in headers.get_all("x-forwarded-for") {
        let Ok(s) = val.to_str() else {
            // Non-UTF8 header counts as an unparseable entry so position cannot shift.
            if !joined.is_empty() {
                joined.push(',');
            }
            joined.push_str("<non-utf8>");
            continue;
        };
        if !joined.is_empty() {
            joined.push(',');
        }
        joined.push_str(s);
    }

    if joined.trim().is_empty() {
        return Vec::new();
    }

    joined.split(',').map(ToString::to_string).collect()
}

/// Returns the embedded IPv4 host an IPv6 literal represents, for transition prefixes:
/// - IPv4-mapped `::ffff:0:0/96`
/// - Well-known NAT64 `64:ff9b::/96` (RFC 6052)
/// - 6to4 `2002::/16` (RFC 3056)
/// - Teredo `2001:0000::/32` (RFC 4380, client bits inverted)
///
/// Returns `None` for plain IPv4 literals, native IPv6 addresses, and non-IP strings.
pub fn get_embedded_ipv4(value: &str) -> Option<Ipv4Addr> {
    let ipv6: Ipv6Addr = value.trim().parse().ok()?;
    let s = ipv6.segments();

    // ::ffff:0:0/96 (IPv4-mapped) or 64:ff9b::/96 (NAT64 well-known prefix)
    let is_mapped = s[0] == 0 && s[1] == 0 && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0xffff;
    let is_nat64 =
        s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0;
    if is_mapped || is_nat64 {
        return Some(segments_to_ipv4(s[6], s[7]));
    }

    // 6to4: 2002::/16
    if s[0] == 0x2002 {
        return Some(segments_to_ipv4(s[1], s[2]));
    }

    // Teredo: 2001:0000::/32 (client IPv4 is XOR 0xffff in last 32 bits)
    if s[0] == 0x2001 && s[1] == 0x0000 {
        return Some(segments_to_ipv4(s[6] ^ 0xffff, s[7] ^ 0xffff));
    }

    None
}

fn segments_to_ipv4(high: u16, low: u16) -> Ipv4Addr {
    Ipv4Addr::new(
        (high >> 8) as u8,
        (high & 0xff) as u8,
        (low >> 8) as u8,
        (low & 0xff) as u8,
    )
}

/// Canonicalizes an IP literal according to RFC 5952 (IPv6) or dotted-quad (IPv4).
/// Non-IP strings are returned trimmed unchanged.
pub fn canonicalize_ip(value: &str) -> String {
    let trimmed = value.trim();
    match trimmed.parse::<IpAddr>() {
        Ok(IpAddr::V4(v4)) => v4.to_string(),
        Ok(IpAddr::V6(v6)) => canonicalize_ipv6(v6),
        Err(_) => trimmed.to_string(),
    }
}

fn canonicalize_ipv6(v6: Ipv6Addr) -> String {
    let groups = v6.segments();

    // RFC 5952: longest run of 2+ zero groups, leftmost wins ties.
    let mut best_start: Option<usize> = None;
    let mut best_len: usize = 0;
    let mut run_start: Option<usize> = None;
    let mut run_len: usize = 0;

    for (i, &g) in groups.iter().enumerate() {
        if g == 0 {
            if run_start.is_none() {
                run_start = Some(i);
                run_len = 0;
            }
            run_len += 1;
            if run_len > best_len {
                best_start = run_start;
                best_len = run_len;
            }
        } else {
            run_start = None;
            run_len = 0;
        }
    }

    let hex_groups: Vec<String> = groups.iter().map(|g| format!("{g:x}")).collect();
    if let Some(start) = best_start {
        if best_len >= 2 {
            let head = hex_groups[..start].join(":");
            let tail = hex_groups[start + best_len..].join(":");
            return format!("{head}::{tail}");
        }
    }
    hex_groups.join(":")
}

/// Returns the IPv6 `/64` network (`"{g0:x}:{g1:x}:{g2:x}:{g3:x}::/64"`) for native IPv6
/// addresses, or `None` for IPv4, IPv4-mapped IPv6 (`::ffff:0:0/96`), or non-IP values.
pub fn get_ipv6_network_64(value: &str) -> Option<String> {
    let ipv6: Ipv6Addr = value.trim().parse().ok()?;
    let s = ipv6.segments();
    let is_mapped = s[0] == 0 && s[1] == 0 && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0xffff;
    if is_mapped {
        return None;
    }
    Some(format!("{:x}:{:x}:{:x}:{:x}::/64", s[0], s[1], s[2], s[3]))
}

/// Returns `true` if `address` is a private/internal network address exempt from
/// wrong-key rate limiting (`PrivateNetworkAddress.ts`).
///
/// Ranges:
/// - IPv4 (including `::ffff:` IPv4-mapped): `10.0.0.0/8`, `172.16.0.0/12`,
///   `192.168.0.0/16`, `127.0.0.0/8`, `169.254.0.0/16`
/// - IPv6: `::1`, `fc00::/7`, `fe80::/10` (link-local `%zone` suffix stripped)
///
/// 6to4, NAT64, Teredo, and non-IP identifiers (e.g. `"unknown"`) return `false`.
pub fn is_private_network_address(address: &str) -> bool {
    let bare = if address.contains(':') {
        address.split('%').next().unwrap_or("")
    } else {
        address
    };
    let Ok(ip) = bare.trim().parse::<IpAddr>() else {
        return false;
    };
    match ip {
        IpAddr::V4(v4) => is_private_ipv4(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_private_ipv4(v4);
            }
            let s = v6.segments();
            v6.is_loopback()
                || (s[0] & 0xfe00) == 0xfc00 // fc00::/7 unique local
                || (s[0] & 0xffc0) == 0xfe80 // fe80::/10 link-local
        }
    }
}

fn is_private_ipv4(v4: Ipv4Addr) -> bool {
    let [a, b, _, _] = v4.octets();
    a == 10
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || a == 127
        || (a == 169 && b == 254)
}

/// Normalizes a single IP string for allowlist comparison: IPv4-mapped IPv6 addresses
/// (`::ffff:1.2.3.4`) normalize to their IPv4 form; other valid IPs normalize to canonical form.
fn normalize_allowlist_entry(entry: &str) -> String {
    if let Some(ipv4) = get_embedded_ipv4(entry) {
        return ipv4.to_string();
    }
    match entry.parse::<IpAddr>() {
        Ok(_) => canonicalize_ip(entry),
        Err(_) => entry.to_string(),
    }
}

/// Whether `client_ip` matches at least one non-empty entry in `entries` (exact IPv4/IPv6
/// address or IPv4/IPv6 CIDR range; returns `false` when `entries` has no non-empty entry).
pub fn ip_allowlist_matches(entries: &[String], client_ip: &str) -> bool {
    let normalized_entries: Vec<String> = entries
        .iter()
        .map(|entry| entry.trim())
        .filter(|entry| !entry.is_empty())
        .map(normalize_allowlist_entry)
        .collect();
    if normalized_entries.is_empty() {
        return false;
    }
    let client_ip = match get_embedded_ipv4(client_ip) {
        Some(ipv4) => ipv4.to_string(),
        None => canonicalize_ip(client_ip),
    };
    normalized_entries.iter().any(|entry| {
        *entry == client_ip || in_ipv4_range(entry, &client_ip) || in_ipv6_range(entry, &client_ip)
    })
}

/// The entries of a status page's or a dashboard's stored IP allowlist, one a line, trimmed, blanks
/// dropped. Only an empty text is no list there: one of blank lines lets nobody in, and keeps an
/// entry that is no address, where [`ip_allowlist_allows`] lets everyone past an empty list.
pub fn page_ip_allowlist_entries(stored: &str) -> Vec<String> {
    let entries: Vec<String> = stored
        .lines()
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(ToString::to_string)
        .collect();
    if entries.is_empty() && !stored.is_empty() {
        return vec!["no address".to_string()];
    }
    entries
}

/// Whether `client_ip` passes an IP allowlist (`FormService.isClientIpAllowed`
/// over `IP.isInWhitelist`, `#21743`): an empty list lets everyone in, and an address
/// that cannot be told no one. Entries and the address are compared in
/// their canonical spelling, an IPv4 host written as IPv6 as its IPv4
/// address, and IPv4 or IPv6 `network/prefix` entries take the addresses in them.
pub fn ip_allowlist_allows(entries: &[String], client_ip: Option<&str>) -> bool {
    if !entries.iter().any(|entry| !entry.trim().is_empty()) {
        return true;
    }
    client_ip.is_some_and(|ip| ip_allowlist_matches(entries, ip))
}

/// `IP.isInWhitelist`'s IPv4 range check: an IPv4 `network/prefix` entry, its
/// prefix read as `parseInt` reads it and from 0 to 32, takes the IPv4
/// addresses in it. A `/0` takes only its own address, as Node's
/// `1 << 32` leaves it.
fn in_ipv4_range(entry: &str, client_ip: &str) -> bool {
    let Some((network, prefix)) = entry.split_once('/') else {
        return false;
    };
    let (Ok(network), Ok(address)) = (
        network.trim().parse::<Ipv4Addr>(),
        client_ip.parse::<Ipv4Addr>(),
    ) else {
        return false;
    };
    let digits: String = prefix
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let Some(prefix) = digits.parse::<u32>().ok().filter(|prefix| *prefix <= 32) else {
        return false;
    };
    let mask = u32::MAX.checked_shl(32 - prefix).unwrap_or(u32::MAX);
    u32::from(address) & mask == u32::from(network) & mask
}

/// IPv6 CIDR range check (`#21743`): an IPv6 `network/prefix` entry (`0..=128`) takes the IPv6
/// addresses in it. A `/0` takes only its own address, matching the IPv4 `/0` non-widening rule.
fn in_ipv6_range(entry: &str, client_ip: &str) -> bool {
    let Some((network, prefix)) = entry.split_once('/') else {
        return false;
    };
    let (Ok(network), Ok(address)) = (
        network.trim().parse::<Ipv6Addr>(),
        client_ip.parse::<Ipv6Addr>(),
    ) else {
        return false;
    };
    let digits: String = prefix
        .trim_start()
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    let Some(prefix) = digits.parse::<u32>().ok().filter(|prefix| *prefix <= 128) else {
        return false;
    };
    let mask = u128::MAX.checked_shl(128 - prefix).unwrap_or(u128::MAX);
    u128::from(address) & mask == u128::from(network) & mask
}
