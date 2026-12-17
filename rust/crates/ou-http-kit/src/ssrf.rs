//! SSRF IPv4/IPv6 CIDR classification, IPv4-transition unwrapping, allowlist
//! evaluation, and DNS-pinning `reqwest::dns::Resolve` implementation matching
//! `SSRFProtection.ts` and `DataSourceEgressGuard.ts`.

use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use thiserror::Error;
use url::Url;

/// What a refusal of a private network address says next, for a caller the
/// webhook settings can widen (`ALLOW_PRIVATE_NETWORK_WEBHOOKS`,
/// `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST`): `SSRFProtection.ts`'s
/// `WEBHOOK_PRIVATE_NETWORK_HINT`, which starts with a space.
pub const WEBHOOK_PRIVATE_NETWORK_HINT: &str = " Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.";

/// Three-tier SSRF address classification matching `SSRFProtection.ts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AddressTier {
    /// Publicly routable internet address.
    Public,
    /// RFC 1918 / CGNAT / ULA / documentation / benchmarking private range.
    Private,
    /// Loopback, unspecified, link-local, cloud IMDS, multicast, or reserved range.
    Forbidden,
}

/// SSRF validation errors.
#[derive(Debug, Clone, Error, PartialEq, Eq)]
pub enum SsrfError {
    /// URL could not be parsed or had no host.
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    /// URL scheme is not in the allowed protocol list.
    #[error("disallowed protocol '{0}'")]
    DisallowedProtocol(String),
    /// Hostname or resolved IP violated SSRF policy.
    #[error("{0}")]
    Blocked(String),
    /// DNS resolution failed.
    #[error("{0}")]
    ResolutionFailed(String),
}

/// Allowlist entry supporting exact hostnames, `*.suffix` wildcards, or IP/CIDR blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AllowlistEntry {
    /// Exact lowercase hostname match.
    ExactHost(String),
    /// Leading-dot wildcard suffix (`*.example.internal` -> `.example.internal`).
    SuffixHost(String),
    /// IPv4 CIDR block `(network_u32, prefix_len)`.
    Ipv4Cidr(u32, u8),
    /// IPv6 CIDR block `(network_u128, prefix_len)`.
    Ipv6Cidr(u128, u8),
}

impl AllowlistEntry {
    /// Parses a single `PRIVATE_NETWORK_WEBHOOK_ALLOWLIST` token.
    pub fn parse(raw: &str) -> Option<Self> {
        let trimmed = raw.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            return None;
        }
        if let Some((ip_part, prefix_part)) = trimmed.split_once('/') {
            let prefix: u8 = prefix_part.parse().ok()?;
            if let Ok(v4) = ip_part.parse::<Ipv4Addr>() {
                if prefix <= 32 {
                    let mask = ipv4_mask(prefix);
                    return Some(Self::Ipv4Cidr(u32::from(v4) & mask, prefix));
                }
                return None;
            }
            if let Ok(v6) = ip_part.parse::<Ipv6Addr>() {
                if prefix <= 128 {
                    let mask = ipv6_mask(prefix);
                    return Some(Self::Ipv6Cidr(u128::from(v6) & mask, prefix));
                }
                return None;
            }
            return None;
        }
        if let Ok(v4) = trimmed.parse::<Ipv4Addr>() {
            return Some(Self::Ipv4Cidr(u32::from(v4), 32));
        }
        if let Ok(v6) = trimmed.parse::<Ipv6Addr>() {
            return Some(Self::Ipv6Cidr(u128::from(v6), 128));
        }
        if let Some(suffix) = trimmed.strip_prefix("*.") {
            if !suffix.is_empty() {
                return Some(Self::SuffixHost(format!(".{suffix}")));
            }
            return None;
        }
        Some(Self::ExactHost(trimmed))
    }

    /// Returns `true` if `host` matches this hostname entry.
    pub fn matches_host(&self, host: &str) -> bool {
        let lower = host.trim_end_matches('.').to_ascii_lowercase();
        match self {
            Self::ExactHost(h) => lower == *h,
            Self::SuffixHost(s) => lower.ends_with(s.as_str()),
            Self::Ipv4Cidr(_, _) | Self::Ipv6Cidr(_, _) => false,
        }
    }

    /// Returns `true` if `ip` matches this CIDR entry.
    pub fn matches_ip(&self, ip: IpAddr) -> bool {
        match (self, ip) {
            (Self::Ipv4Cidr(net, prefix), IpAddr::V4(v4)) => {
                (u32::from(v4) & ipv4_mask(*prefix)) == *net
            }
            (Self::Ipv6Cidr(net, prefix), IpAddr::V6(v6)) => {
                (u128::from(v6) & ipv6_mask(*prefix)) == *net
            }
            _ => false,
        }
    }
}

fn ipv4_mask(prefix: u8) -> u32 {
    if prefix == 0 {
        0
    } else {
        !0u32 << (32 - prefix)
    }
}

fn ipv6_mask(prefix: u8) -> u128 {
    if prefix == 0 {
        0
    } else {
        !0u128 << (128 - prefix)
    }
}

/// Classifies an IPv4 address into `Forbidden`, `Private`, or `Public` with
/// exact parity to `SSRFProtection.ts` and `PrivateNetworkAddress.ts`.
pub fn classify_ipv4(ip: Ipv4Addr) -> AddressTier {
    let [a, b, c, d] = ip.octets();
    // Cloud metadata & forbidden host-specific singletons (checked before private/public)
    if (a == 100 && b == 100 && c == 100 && d == 200)
        || (a == 168 && b == 63 && c == 129 && d == 16)
        || (a == 192 && b == 0 && c == 0 && d == 192)
    {
        return AddressTier::Forbidden;
    }
    // 0.0.0.0/8, 127.0.0.0/8, 169.254.0.0/16, 224.0.0.0/4+, 240.0.0.0/4+
    if a == 0 || a == 127 || (a == 169 && b == 254) || a >= 224 {
        return AddressTier::Forbidden;
    }
    // Private ranges: RFC 1918, CGNAT, IETF protocol, benchmarking, RFC 5737 docs
    if a == 10
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 100 && (64..=127).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (18..=19).contains(&b))
        || (a == 192 && b == 0 && c == 2)
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
    {
        return AddressTier::Private;
    }
    AddressTier::Public
}

/// Classifies an IPv6 address (including IPv4-mapped, NAT64, 6to4, SIIT, Teredo,
/// AWS/GCP IPv6 IMDS, ULA, link-local, multicast) into `Forbidden`, `Private`, or `Public`.
pub fn classify_ipv6(ip: Ipv6Addr) -> AddressTier {
    let s = ip.segments();

    // Unspecified (::) and loopback (::1)
    if ip.is_unspecified() || ip.is_loopback() {
        return AddressTier::Forbidden;
    }
    // Legacy SIIT IPv4-translated ::ffff:0:0:0/96
    if s[0] == 0 && s[1] == 0 && s[2] == 0 && s[3] == 0 && s[4] == 0xffff && s[5] == 0 {
        return AddressTier::Forbidden;
    }
    // RFC 8215 local-use IPv4/IPv6 translation 64:ff9b:1::/48
    if s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 0x0001 {
        return AddressTier::Forbidden;
    }
    // AWS IPv6 IMDS fd00:ec2::/32 & GCP IPv6 metadata fd20:ce::254/128
    if (s[0] == 0xfd00 && s[1] == 0x0ec2)
        || (s[0] == 0xfd20
            && s[1] == 0x00ce
            && s[2] == 0
            && s[3] == 0
            && s[4] == 0
            && s[5] == 0
            && s[6] == 0
            && s[7] == 0x0254)
    {
        return AddressTier::Forbidden;
    }
    // Link-local fe80::/10 and multicast ff00::/8
    if (s[0] & 0xffc0) == 0xfe80 || (s[0] & 0xff00) == 0xff00 {
        return AddressTier::Forbidden;
    }

    // IPv4-mapped ::ffff:0:0/96
    if s[0] == 0 && s[1] == 0 && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0xffff {
        let embedded = Ipv4Addr::from(((u32::from(s[6])) << 16) | u32::from(s[7]));
        return classify_ipv4(embedded);
    }
    // NAT64 well-known 64:ff9b::/96
    if s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0 {
        let embedded = Ipv4Addr::from(((u32::from(s[6])) << 16) | u32::from(s[7]));
        return classify_ipv4(embedded);
    }
    // Deprecated IPv4-compatible ::/96 (excluding :: and ::1 already checked)
    if s[0] == 0 && s[1] == 0 && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0 {
        let embedded = Ipv4Addr::from(((u32::from(s[6])) << 16) | u32::from(s[7]));
        return classify_ipv4(embedded);
    }
    // 6to4 2002::/16 (bits 16..47)
    if s[0] == 0x2002 {
        let embedded = Ipv4Addr::from(((u32::from(s[1])) << 16) | u32::from(s[2]));
        return classify_ipv4(embedded);
    }
    // Teredo 2001:0000::/32 (server IPv4 in bits 32..63, inverted client IPv4 in bits 96..127)
    if s[0] == 0x2001 && s[1] == 0x0000 {
        let server_v4 = Ipv4Addr::from(((u32::from(s[2])) << 16) | u32::from(s[3]));
        let client_v4 = Ipv4Addr::from(!(((u32::from(s[6])) << 16) | u32::from(s[7])));
        return classify_ipv4(server_v4).max(classify_ipv4(client_v4));
    }

    // Private: ULA fc00::/7, deprecated site-local fec0::/10, documentation 2001:db8::/32
    if (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfec0 || (s[0] == 0x2001 && s[1] == 0x0db8)
    {
        return AddressTier::Private;
    }

    AddressTier::Public
}

/// Classifies any IPv4 or IPv6 address.
pub fn classify_ip(ip: IpAddr) -> AddressTier {
    match ip {
        IpAddr::V4(v4) => classify_ipv4(v4),
        IpAddr::V6(v6) => classify_ipv6(v6),
    }
}

/// Returns `true` if `hostname` is an always-forbidden literal (`localhost`,
/// `*.localhost`, `metadata.google.internal`).
pub fn is_forbidden_hostname(hostname: &str) -> bool {
    let lower = hostname.trim_end_matches('.').to_ascii_lowercase();
    lower == "localhost" || lower.ends_with(".localhost") || lower == "metadata.google.internal"
}

/// Policy controlling SSRF validation for outbound HTTP requests.
#[derive(Debug, Clone)]
pub struct SsrfPolicy {
    /// Allowed URL schemes (default `["http", "https"]`).
    pub allowed_protocols: Vec<String>,
    /// Whether `AddressTier::Private` addresses are permitted.
    pub allow_private_networks: bool,
    /// Explicit allowlist overriding both `Private` and `Forbidden`.
    pub allowlist: Vec<AllowlistEntry>,
    /// When `true`, suppresses DNS/block detail to avoid internal DNS oracle leaks.
    pub opaque_errors: bool,
}

impl Default for SsrfPolicy {
    fn default() -> Self {
        Self {
            allowed_protocols: vec!["http".to_string(), "https".to_string()],
            allow_private_networks: false,
            allowlist: Vec::new(),
            opaque_errors: false,
        }
    }
}

impl SsrfPolicy {
    /// Checks whether `host` and a slice of resolved `addrs` are permitted under this policy.
    pub fn validate_url_and_ips(
        &self,
        raw_url: &str,
        resolved_ips: &[IpAddr],
    ) -> Result<Url, SsrfError> {
        let parsed = Url::parse(raw_url).map_err(|e| SsrfError::InvalidUrl(e.to_string()))?;
        let scheme = parsed.scheme().to_ascii_lowercase();
        if !self.allowed_protocols.iter().any(|p| p == &scheme) {
            return Err(SsrfError::DisallowedProtocol(scheme));
        }
        let host = parsed
            .host_str()
            .ok_or_else(|| SsrfError::InvalidUrl("URL missing host".to_string()))?;
        let bare_host = host
            .strip_prefix('[')
            .and_then(|s| s.strip_suffix(']'))
            .unwrap_or(host);

        let host_allowlisted = self.allowlist.iter().any(|e| e.matches_host(bare_host));
        if is_forbidden_hostname(bare_host) && !host_allowlisted {
            return Err(self.blocked_err(format!("forbidden host '{bare_host}'")));
        }

        if let Ok(ip_lit) = bare_host.parse::<IpAddr>() {
            self.check_ip(ip_lit, host_allowlisted)?;
            return Ok(parsed);
        }

        if resolved_ips.is_empty() {
            return Err(self.resolution_err(format!("DNS returned no addresses for '{bare_host}'")));
        }
        for &ip in resolved_ips {
            self.check_ip(ip, host_allowlisted)?;
        }
        Ok(parsed)
    }

    fn check_ip(&self, ip: IpAddr, host_allowlisted: bool) -> Result<(), SsrfError> {
        if host_allowlisted || self.allowlist.iter().any(|e| e.matches_ip(ip)) {
            return Ok(());
        }
        match classify_ip(ip) {
            AddressTier::Public => Ok(()),
            AddressTier::Private if self.allow_private_networks => Ok(()),
            AddressTier::Private => Err(self.blocked_err(format!("private IP '{ip}' is blocked"))),
            AddressTier::Forbidden => {
                Err(self.blocked_err(format!("forbidden IP '{ip}' is blocked")))
            }
        }
    }

    fn blocked_err(&self, detail: String) -> SsrfError {
        if self.opaque_errors {
            SsrfError::Blocked("Target could not be reached.".to_string())
        } else {
            SsrfError::Blocked(detail)
        }
    }

    fn resolution_err(&self, detail: String) -> SsrfError {
        if self.opaque_errors {
            SsrfError::ResolutionFailed("Target could not be reached.".to_string())
        } else {
            SsrfError::ResolutionFailed(detail)
        }
    }
}

/// DNS-pinning `reqwest::dns::Resolve` implementation that returns ONLY the
/// pre-validated socket addresses for a specific hostname (closing DNS rebinding TOCTOU).
#[derive(Debug, Clone)]
pub struct PinnedDnsResolver {
    expected_host: String,
    pinned_addrs: Arc<Vec<SocketAddr>>,
    finds_a_proxy: bool,
}

impl PinnedDnsResolver {
    /// Creates a resolver pinned to `expected_host` and `ips` (port is filled by hyper/reqwest).
    pub fn new(expected_host: impl Into<String>, ips: Vec<IpAddr>) -> Self {
        let addrs: Vec<SocketAddr> = ips.into_iter().map(|ip| SocketAddr::new(ip, 0)).collect();
        Self {
            expected_host: expected_host.into().to_ascii_lowercase(),
            pinned_addrs: Arc::new(addrs),
            finds_a_proxy: false,
        }
    }

    /// The same, for a client that goes through the outbound proxy the environment names: any
    /// other name it is asked for is that proxy's, which the operator chose and no check is
    /// about, and is looked up as usual.
    #[must_use]
    pub fn finding_a_proxy(mut self) -> Self {
        self.finds_a_proxy = true;
        self
    }
}

impl Resolve for PinnedDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let requested = name.as_str().to_ascii_lowercase();
        let expected = self.expected_host.clone();
        let addrs = Arc::clone(&self.pinned_addrs);
        let finds_a_proxy = self.finds_a_proxy;
        Box::pin(async move {
            if requested != expected && finds_a_proxy {
                let found: Vec<SocketAddr> = tokio::net::lookup_host((requested.as_str(), 0))
                    .await
                    .map_err(|error| Box::new(error) as Box<dyn std::error::Error + Send + Sync>)?
                    .collect();
                return Ok(Box::new(found.into_iter()) as Addrs);
            }
            if requested != expected {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "A request connects only to the address its URL check approved.",
                ))
                    as Box<dyn std::error::Error + Send + Sync>);
            }
            let list: Vec<SocketAddr> = addrs.as_ref().clone();
            let iter: Addrs = Box::new(list.into_iter());
            Ok(iter)
        })
    }
}
