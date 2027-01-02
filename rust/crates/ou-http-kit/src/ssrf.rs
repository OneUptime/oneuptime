//! SSRF IPv4/IPv6 CIDR classification, IPv4-transition unwrapping, allowlist
//! evaluation, and DNS-pinning `reqwest::dns::Resolve` implementation matching
//! `SSRFProtection.ts` and `DataSourceEgressGuard.ts`.

use crate::connect::resolved;
use crate::proxy::{client_through, client_without_a_way_out, ProxyConfig};
use ou_connect::Whose;
use reqwest::dns::{Name, Resolve, Resolving};
use reqwest::ClientBuilder;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use thiserror::Error;
use url::{Host, Url};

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
    /// The host name was not found, or was found at an address that is refused: which of the two
    /// is not told ([`SsrfPolicy::opaque_errors`]).
    #[error("Target could not be reached.")]
    Unreachable,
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
    /// Parses one entry written as it is meant: a host, `*.suffix`, an address or a range. The
    /// setting an administrator writes is read by [`crate::WebhookAllowlist`].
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
            // `::ffff:10.1.2.3` is the IPv4 address 10.1.2.3.
            (Self::Ipv4Cidr(_, _), IpAddr::V6(v6)) => v6
                .to_ipv4_mapped()
                .is_some_and(|v4| self.matches_ip(IpAddr::V4(v4))),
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
    // Private ranges: RFC 1918, CGNAT, IETF protocol, benchmarking, RFC 5737 docs,
    // and GKE Autopilot / VPC-native default internal Services CIDR (34.118.224.0/20).
    if a == 10
        || (a == 172 && (16..=31).contains(&b))
        || (a == 192 && b == 168)
        || (a == 100 && (64..=127).contains(&b))
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (18..=19).contains(&b))
        || (a == 192 && b == 0 && c == 2)
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113)
        || (a == 34 && b == 118 && (c & 0xf0) == 224)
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

    // Private: ULA fc00::/7, deprecated site-local fec0::/10, documentation 2001:db8::/32,
    // and the range GKE gives the Services of a cluster with IPv6 (2600:2d00:0:4::/64).
    if (s[0] & 0xfe00) == 0xfc00
        || (s[0] & 0xffc0) == 0xfec0
        || (s[0] == 0x2001 && s[1] == 0x0db8)
        || (s[0] == 0x2600 && s[1] == 0x2d00 && s[2] == 0 && s[3] == 4)
    {
        return AddressTier::Private;
    }

    AddressTier::Public
}

/// Reads the runtime Kubernetes API server IP from `KUBERNETES_SERVICE_HOST`
/// when running inside a Kubernetes pod.
pub(crate) fn kubernetes_service_host_ip() -> Option<IpAddr> {
    let raw = std::env::var("KUBERNETES_SERVICE_HOST").ok()?;
    let trimmed = raw.trim();
    let unbracketed = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    unbracketed.parse::<IpAddr>().ok()
}

/// Extracts IPv4 addresses embedded inside IPv6 transition/translation encodings:
/// IPv4-mapped (`::ffff:0:0/96`), NAT64 well-known (`64:ff9b::/96`), deprecated
/// IPv4-compatible (`::/96`), 6to4 (`2002::/16`), and Teredo (`2001:0000::/32`).
fn embedded_ipv4s_of_ipv6(ip: Ipv6Addr) -> [Option<Ipv4Addr>; 2] {
    let s = ip.segments();
    // IPv4-mapped ::ffff:0:0/96, NAT64 well-known 64:ff9b::/96, deprecated IPv4-compatible ::/96
    if (s[0] == 0
        && s[1] == 0
        && s[2] == 0
        && s[3] == 0
        && s[4] == 0
        && (s[5] == 0xffff || s[5] == 0))
        || (s[0] == 0x0064 && s[1] == 0xff9b && s[2] == 0 && s[3] == 0 && s[4] == 0 && s[5] == 0)
    {
        let embedded = Ipv4Addr::from(((u32::from(s[6])) << 16) | u32::from(s[7]));
        return [Some(embedded), None];
    }
    // 6to4 2002::/16
    if s[0] == 0x2002 {
        let embedded = Ipv4Addr::from(((u32::from(s[1])) << 16) | u32::from(s[2]));
        return [Some(embedded), None];
    }
    // Teredo 2001:0000::/32 (server IPv4 in bits 32..63, inverted client IPv4 in bits 96..127)
    if s[0] == 0x2001 && s[1] == 0x0000 {
        let server_v4 = Ipv4Addr::from(((u32::from(s[2])) << 16) | u32::from(s[3]));
        let client_v4 = Ipv4Addr::from(!(((u32::from(s[6])) << 16) | u32::from(s[7])));
        return [Some(server_v4), Some(client_v4)];
    }
    [None, None]
}

/// Returns `true` when `ip` (or any IPv4 address embedded inside an IPv6
/// transition/translation address such as `::ffff:0:0/96`, `64:ff9b::/96`,
/// `::/96`, `2002::/16`, or `2001:0000::/32`) equals the cluster's
/// `KUBERNETES_SERVICE_HOST`.
pub(crate) fn matches_kubernetes_service_host(ip: IpAddr, k8s_host: Option<IpAddr>) -> bool {
    let Some(k8s_ip) = k8s_host else {
        return false;
    };
    if ip == k8s_ip {
        return true;
    }
    match (ip, k8s_ip) {
        (IpAddr::V6(v6), IpAddr::V4(k8s_v4)) => embedded_ipv4s_of_ipv6(v6)
            .into_iter()
            .flatten()
            .any(|embedded| embedded == k8s_v4),
        (IpAddr::V4(v4), IpAddr::V6(k8s_v6)) => embedded_ipv4s_of_ipv6(k8s_v6)
            .into_iter()
            .flatten()
            .any(|embedded| embedded == v4),
        (IpAddr::V6(v6), IpAddr::V6(k8s_v6)) => {
            let k8s_embedded = embedded_ipv4s_of_ipv6(k8s_v6);
            embedded_ipv4s_of_ipv6(v6)
                .into_iter()
                .flatten()
                .any(|a| k8s_embedded.into_iter().flatten().any(|b| a == b))
        }
        _ => false,
    }
}

/// Classifies an IP address with an explicit `KUBERNETES_SERVICE_HOST` override
/// (always `Forbidden` so `allow_private_networks = true` cannot reach the
/// cluster API server unless explicitly allowlisted).
pub fn classify_ip_with_k8s_host(ip: IpAddr, k8s_host: Option<IpAddr>) -> AddressTier {
    if matches_kubernetes_service_host(ip, k8s_host) {
        return AddressTier::Forbidden;
    }
    match ip {
        IpAddr::V4(v4) => classify_ipv4(v4),
        IpAddr::V6(v6) => classify_ipv6(v6),
    }
}

/// Classifies any IPv4 or IPv6 address, treating the pod's runtime
/// `KUBERNETES_SERVICE_HOST` as always `Forbidden`.
pub fn classify_ip(ip: IpAddr) -> AddressTier {
    classify_ip_with_k8s_host(ip, kubernetes_service_host_ip())
}

/// Returns `true` if `hostname` is an always-forbidden literal (loopback,
/// cloud metadata, or container-host aliases matching `SSRFProtection.ts`).
pub fn is_forbidden_hostname(hostname: &str) -> bool {
    let lower = hostname.trim_end_matches('.').to_ascii_lowercase();
    lower == "localhost"
        || lower.ends_with(".localhost")
        || lower == "metadata"
        || lower == "metadata.goog"
        || lower == "metadata.google.internal"
        || lower.ends_with(".google.internal")
        || lower == "instance-data"
        || lower == "instance-data.ec2.internal"
        || is_docker_host(&lower)
}

/// Whether `hostname` is what Docker calls the machine that runs the containers.
fn is_docker_host(hostname: &str) -> bool {
    let lower = hostname.trim_end_matches('.').to_ascii_lowercase();
    lower == "host.docker.internal" || lower == "gateway.docker.internal"
}

/// Returns `true` if `hostname` names a cluster-internal or single-label local
/// service (`*.cluster.local`, `*.svc`, or a single-label dotless hostname such
/// as `oneuptime-postgresql` or `redis`). Treated as `AddressTier::Private`:
/// blocked by default without DNS resolution, and permitted when
/// `allow_private_networks` is enabled or the host is explicitly allowlisted.
pub fn is_private_hostname(hostname: &str) -> bool {
    let lower = hostname.trim_end_matches('.').to_ascii_lowercase();
    if lower.is_empty() || is_forbidden_hostname(&lower) {
        return false;
    }
    if lower.ends_with(".cluster.local") || lower.ends_with(".svc") {
        return true;
    }
    // Single-label dotless hostnames (not IPv6 literals) cannot be public
    // internet domains; they resolve only via local /etc/hosts or cluster DNS
    // search paths (e.g., Kubernetes default.svc.cluster.local).
    !lower.contains('.') && !lower.contains(':')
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
    /// Whether the machine that runs the containers may be reached by the names Docker gives it
    /// (`host.docker.internal`) wherever a private address may be. Otherwise those names are
    /// refused like `localhost`: so for a webhook, which any member of a project can write.
    pub docker_host_is_private: bool,
}

impl Default for SsrfPolicy {
    fn default() -> Self {
        Self {
            allowed_protocols: vec!["http".to_string(), "https".to_string()],
            allow_private_networks: false,
            allowlist: Vec::new(),
            opaque_errors: false,
            docker_host_is_private: false,
        }
    }
}

impl SsrfPolicy {
    /// What may be reached of the servers that the people of an installation connect it to, such
    /// as a data source, an LLM provider or a mail server (Node's `DataSourceEgressGuard`, as
    /// [`crate::egress`]): also those of its own network, unless private addresses are blocked
    /// for everyone (`should_block_private_addresses`). Then a refusal does not say either what
    /// became of a name.
    pub fn egress(block_private_addresses: bool) -> Self {
        Self {
            allow_private_networks: !block_private_addresses,
            opaque_errors: block_private_addresses,
            docker_host_is_private: true,
            ..Self::default()
        }
    }

    /// How far from the internet a host (brackets already stripped) is by its name alone.
    pub fn tier_of_name(&self, bare_host: &str) -> AddressTier {
        if self.docker_host_is_private && is_docker_host(bare_host) {
            AddressTier::Private
        } else if is_forbidden_hostname(bare_host) {
            AddressTier::Forbidden
        } else if is_private_hostname(bare_host) {
            AddressTier::Private
        } else {
            AddressTier::Public
        }
    }

    /// Checks a bare hostname (brackets already stripped) against forbidden and
    /// private hostname rules before any DNS resolution occurs.
    pub fn validate_hostname(&self, bare_host: &str) -> Result<(), SsrfError> {
        let host_allowlisted = self.allowlist.iter().any(|e| e.matches_host(bare_host));
        if host_allowlisted {
            return Ok(());
        }
        match self.tier_of_name(bare_host) {
            AddressTier::Forbidden => {
                Err(self.blocked_err(format!("forbidden host '{bare_host}'")))
            }
            AddressTier::Private if !self.allow_private_networks => {
                Err(self.blocked_err(format!("private host '{bare_host}' is blocked")))
            }
            AddressTier::Private | AddressTier::Public => Ok(()),
        }
    }

    /// Checks a bare hostname and resolved IPs against this policy (scheme already validated).
    pub fn validate_host_and_ips(
        &self,
        bare_host: &str,
        resolved_ips: &[IpAddr],
    ) -> Result<(), SsrfError> {
        self.validate_host_and_ips_with_k8s_host(
            bare_host,
            resolved_ips,
            kubernetes_service_host_ip(),
        )
    }

    fn validate_host_and_ips_with_k8s_host(
        &self,
        bare_host: &str,
        resolved_ips: &[IpAddr],
        k8s_host: Option<IpAddr>,
    ) -> Result<(), SsrfError> {
        let host_allowlisted = self.allowlist.iter().any(|e| e.matches_host(bare_host));
        self.validate_hostname(bare_host)?;

        if let Ok(ip_lit) = bare_host.parse::<IpAddr>() {
            self.check_ip_with_k8s_host(ip_lit, host_allowlisted, k8s_host)?;
            return Ok(());
        }

        if resolved_ips.is_empty() {
            return Err(self.not_found(format!("DNS returned no addresses for '{bare_host}'")));
        }
        for &ip in resolved_ips {
            let checked = self.check_ip_with_k8s_host(ip, host_allowlisted, k8s_host);
            if self.opaque_errors && checked.is_err() {
                return Err(SsrfError::Unreachable);
            }
            checked?;
        }
        Ok(())
    }

    /// Why a request to a host name is not made that DNS has no address for: `detail`, or, with
    /// [`Self::opaque_errors`], what is said of a name at a refused address too. The debug log
    /// has `detail`.
    pub fn not_found(&self, detail: String) -> SsrfError {
        tracing::debug!("SsrfPolicy: {detail}");
        if self.opaque_errors {
            SsrfError::Unreachable
        } else {
            SsrfError::ResolutionFailed(detail)
        }
    }

    /// Validates URL syntax, allowed protocol, hostname rules, and (for IP literals)
    /// IP classification without performing DNS resolution.
    pub fn validate_url(&self, raw_url: &str) -> Result<Url, SsrfError> {
        self.validate_url_with_k8s_host(raw_url, kubernetes_service_host_ip())
            .map(|(parsed, _)| parsed)
    }

    fn validate_url_with_k8s_host(
        &self,
        raw_url: &str,
        k8s_host: Option<IpAddr>,
    ) -> Result<(Url, String), SsrfError> {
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
            .unwrap_or(host)
            .to_string();

        let host_allowlisted = self.allowlist.iter().any(|e| e.matches_host(&bare_host));
        self.validate_hostname(&bare_host)?;

        if let Ok(ip_lit) = bare_host.parse::<IpAddr>() {
            self.check_ip_with_k8s_host(ip_lit, host_allowlisted, k8s_host)?;
        }
        Ok((parsed, bare_host))
    }

    /// Checks whether `host` and a slice of resolved `addrs` are permitted under this policy.
    pub fn validate_url_and_ips(
        &self,
        raw_url: &str,
        resolved_ips: &[IpAddr],
    ) -> Result<Url, SsrfError> {
        self.validate_url_and_ips_with_k8s_host(raw_url, resolved_ips, kubernetes_service_host_ip())
    }

    /// Same as [`Self::validate_url_and_ips`] with an explicit
    /// `KUBERNETES_SERVICE_HOST` value (for deterministic tests).
    pub fn validate_url_and_ips_with_k8s_host(
        &self,
        raw_url: &str,
        resolved_ips: &[IpAddr],
        k8s_host: Option<IpAddr>,
    ) -> Result<Url, SsrfError> {
        let (parsed, bare_host) = self.validate_url_with_k8s_host(raw_url, k8s_host)?;
        self.validate_host_and_ips_with_k8s_host(&bare_host, resolved_ips, k8s_host)?;
        Ok(parsed)
    }

    fn check_ip_with_k8s_host(
        &self,
        ip: IpAddr,
        host_allowlisted: bool,
        k8s_host: Option<IpAddr>,
    ) -> Result<(), SsrfError> {
        if host_allowlisted || self.allowlist.iter().any(|e| e.matches_ip(ip)) {
            return Ok(());
        }
        match classify_ip_with_k8s_host(ip, k8s_host) {
            AddressTier::Public => Ok(()),
            AddressTier::Private if self.allow_private_networks => Ok(()),
            AddressTier::Private => Err(self.blocked_address(ip, "a private network address")),
            AddressTier::Forbidden => {
                Err(self.blocked_address(ip, "a private, loopback, or link-local address"))
            }
        }
    }

    /// The refusal of `ip`, which it does not name: a host name may have been found at it, and
    /// whoever wrote the name is not to learn where. The debug log has it.
    fn blocked_address(&self, ip: IpAddr, kind: &str) -> SsrfError {
        tracing::debug!("SsrfPolicy: {ip} is {kind} and is blocked");
        self.blocked_err(format!("{kind} is blocked"))
    }

    fn blocked_err(&self, detail: String) -> SsrfError {
        if self.opaque_errors {
            SsrfError::Blocked("Target could not be reached.".to_string())
        } else {
            SsrfError::Blocked(detail)
        }
    }
}

/// Has a client connect only to `approved`, the addresses the check of `url` allowed: a name that
/// leads somewhere else by the time the request goes out is not followed there. Where the
/// environment names an outbound proxy for the URL, the client goes through that proxy, which
/// looks the URL's name up itself.
///
/// A client for an address that somebody typed is made with this, or with
/// [`pinned_client_direct`]: the resolver behind them is private to this crate, so that no such
/// client can leave the proxy out (#17202).
pub fn pinned_client(builder: ClientBuilder, url: &Url, approved: Vec<IpAddr>) -> ClientBuilder {
    match (ProxyConfig::of_process().proxy_for(url), url.host()) {
        (Ok(Some(proxy)), _) => client_through(builder, proxy),
        (Ok(None), Some(Host::Domain(name))) => pinned_client_direct(builder, name, approved),
        // An address is dialled as it is written.
        (Ok(None), _) => builder.no_proxy(),
        (Err(problem), _) => client_without_a_way_out(builder, problem),
    }
}

/// The same for a client that takes no proxy from the environment: it connects to `host` at
/// `approved`. When the caller then sets a proxy on the builder, `host` is that proxy.
pub fn pinned_client_direct(
    builder: ClientBuilder,
    host: &str,
    approved: Vec<IpAddr>,
) -> ClientBuilder {
    builder
        .no_proxy()
        .dns_resolver(Arc::new(PinnedDnsResolver::new(host, approved)))
}

/// DNS-pinning `reqwest::dns::Resolve` implementation that returns ONLY the
/// pre-validated socket addresses for a specific hostname (closing DNS rebinding TOCTOU).
#[derive(Debug, Clone)]
pub(crate) struct PinnedDnsResolver {
    expected_host: String,
    pinned_addrs: Arc<Vec<SocketAddr>>,
}

impl PinnedDnsResolver {
    /// Creates a resolver pinned to `expected_host` and `ips` (port is filled by hyper/reqwest).
    pub(crate) fn new(expected_host: impl Into<String>, ips: Vec<IpAddr>) -> Self {
        let addrs: Vec<SocketAddr> = ips.into_iter().map(|ip| SocketAddr::new(ip, 0)).collect();
        Self {
            expected_host: expected_host.into().to_ascii_lowercase(),
            pinned_addrs: Arc::new(addrs),
        }
    }
}

impl Resolve for PinnedDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let requested = name.as_str().to_ascii_lowercase();
        let expected = self.expected_host.clone();
        let addrs = Arc::clone(&self.pinned_addrs);
        resolved(Whose::Server, async move {
            if requested != expected {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "A request connects only to the address its URL check approved.",
                ));
            }
            Ok(addrs.as_ref().clone())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::{Ipv4Addr, Ipv6Addr};

    #[tokio::test]
    async fn only_the_checked_name_is_found() -> Result<(), Box<dyn std::error::Error + Send + Sync>>
    {
        let approved = IpAddr::V4(Ipv4Addr::new(203, 0, 113, 7));
        let direct = PinnedDnsResolver::new("Hooks.example.com", vec![approved]);
        let found = direct.resolve("hooks.example.com".parse()?).await?;
        assert_eq!(found.map(|at| at.ip()).collect::<Vec<_>>(), [approved]);
        for other in ["other.example.com", "localhost"] {
            assert!(direct.resolve(other.parse()?).await.is_err(), "{other}");
        }
        Ok(())
    }

    /// `#17558`: the docs give `host.docker.internal` for a server on the machine that runs the
    /// containers. What an installation connects to is reached there as at any private address; a
    /// webhook is not, whatever private networks it may reach.
    #[test]
    fn the_docker_host_is_a_private_name_to_what_an_installation_connects_to(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let own = SsrfPolicy::egress(false);
        let blocked = SsrfPolicy {
            opaque_errors: false,
            ..SsrfPolicy::egress(true)
        };
        let webhooks = SsrfPolicy {
            allow_private_networks: true,
            ..SsrfPolicy::default()
        };
        // Where Docker Desktop has it, over IPv4 and IPv6, and Docker on Linux.
        let found_at = ["192.168.65.254", "fdc4:f303:9324::254", "172.17.0.1"];
        for name in [
            "host.docker.internal",
            "Host.Docker.Internal.",
            "gateway.docker.internal",
        ] {
            let url = format!("http://{name}:11434/api/chat");
            for address in found_at {
                let address = [address.parse()?];
                own.validate_url_and_ips(&url, &address)?;
                assert!(webhooks.validate_url_and_ips(&url, &address).is_err());
            }
            assert_eq!(
                webhooks.validate_hostname(name),
                Err(SsrfError::Blocked(format!("forbidden host '{name}'")))
            );
            // Refused before it is looked up, as every private name is.
            assert_eq!(
                blocked.validate_hostname(name),
                Err(SsrfError::Blocked(format!(
                    "private host '{name}' is blocked"
                )))
            );
            // A name that leads to this server itself, or to a cloud's metadata, is refused there.
            for address in ["127.0.0.1", "::1", "169.254.169.254"] {
                let address = [address.parse()?];
                assert!(own.validate_url_and_ips(&url, &address).is_err());
            }
        }
        for name in ["localhost", "metadata.google.internal"] {
            assert_eq!(own.tier_of_name(name), AddressTier::Forbidden, "{name}");
        }
        Ok(())
    }

    #[test]
    fn k8s_service_host_matches_ipv4_and_ipv4_mapped_ipv6_symmetrically() {
        let v4 = IpAddr::V4(Ipv4Addr::new(10, 96, 0, 1));
        let mapped = IpAddr::V6(Ipv4Addr::new(10, 96, 0, 1).to_ipv6_mapped());
        let other_v6 = IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 0, 0, 0, 0, 0, 1));

        assert!(matches_kubernetes_service_host(mapped, Some(v4)));
        assert!(matches_kubernetes_service_host(v4, Some(mapped)));
        assert!(!matches_kubernetes_service_host(other_v6, Some(v4)));
        assert!(!matches_kubernetes_service_host(v4, None));
        assert_eq!(
            classify_ip_with_k8s_host(mapped, Some(v4)),
            AddressTier::Forbidden
        );
        // All IPv6 transition/embedded-IPv4 encodings of KUBERNETES_SERVICE_HOST must also be
        // classified as Forbidden (never downgraded to Private under allow_private_networks).
        let nat64: IpAddr = "64:ff9b::10.96.0.1"
            .parse()
            .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let compat: IpAddr = "::10.96.0.1"
            .parse()
            .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let six_to_four: IpAddr = "2002:0a60:0001::1"
            .parse()
            .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        // Teredo: server = 10.96.0.1 (0a60:0001), client = 198.51.100.1; also inverted client = 10.96.0.1 (~0a60:0001 = f59f:fffe)
        let teredo_server: IpAddr = "2001:0000:0a60:0001:0000:0000:39cc:9bfe"
            .parse()
            .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        let teredo_client: IpAddr = "2001:0000:c633:6401:0000:0000:f59f:fffe"
            .parse()
            .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        for encoded in [nat64, compat, six_to_four, teredo_server, teredo_client] {
            assert!(
                matches_kubernetes_service_host(encoded, Some(v4)),
                "expected {encoded} to match k8s host {v4}"
            );
            assert_eq!(
                classify_ip_with_k8s_host(encoded, Some(v4)),
                AddressTier::Forbidden,
                "expected {encoded} to be Forbidden"
            );
            let blocked = crate::egress::check_address_with_k8s_host(encoded, false, Some(v4));
            assert!(
                blocked.as_ref().is_some_and(|b| !b.is_private_network),
                "expected {encoded} to be always-blocked by check_address_with_k8s_host"
            );
        }
    }
}
