//! XCP-ng connection address normalization and SHA-256 certificate fingerprint helpers
//! (`Common/Utils/XcpNg/XcpNgConnectionAddress.ts` and
//! `Common/Utils/VMware/VMwareCertificateFingerprint.ts` at `9d77202ce4e`).

use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use url::Url;

/// Default HTTPS port for Xen Orchestra and XAPI.
pub const DEFAULT_XCP_NG_HTTPS_PORT: u16 = 443;

const XO_ACCEPTED_PATHS: &[&str] = &[
    "/",
    "/v5",
    "/v6",
    "/openmetrics",
    "/openmetrics/metrics",
    "/rest/v0",
];

const XAPI_ACCEPTED_PATHS: &[&str] = &["/", "/jsonrpc"];

const FORBIDDEN_HOST_NAMES: &[&str] = &[
    "localhost",
    "localhost.localdomain",
    "ip6-localhost",
    "ip6-loopback",
    "metadata",
    "metadata.google.internal",
    "metadata.goog",
    "instance-data",
    "instance-data.ec2.internal",
];

/// Connection mode stored on `XcpNgConnection.connectionType` (`XcpNgConnectionType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum XcpNgConnectionType {
    /// Xen Orchestra OpenMetrics plugin (+ optional read-only REST API token).
    XenOrchestra,
    /// Direct XAPI JSON-RPC + RRD collection against the pool master.
    Xapi,
}

impl XcpNgConnectionType {
    /// Parses a string connection type, defaulting to `XenOrchestra` unless `"Xapi"`.
    pub fn from_str_or_default(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some(s) if s.eq_ignore_ascii_case("xapi") => Self::Xapi,
            _ => Self::XenOrchestra,
        }
    }
}

/// Normalized XCP-ng HTTPS endpoint (`XcpNgAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XcpNgAddress {
    /// Canonical `https://host[:port]` (port omitted when 443).
    pub url: String,
    /// Lowercase host name, IPv4 literal, or bracketless IPv6 literal.
    pub host: String,
    /// HTTPS port (443 when omitted).
    pub port: u16,
    /// True when `host` is an IPv4 or IPv6 literal.
    pub is_ip_address: bool,
}

impl XcpNgAddress {
    /// Returns `"host:port"` (`keyOf`).
    pub fn endpoint_key(&self) -> String {
        format!("{}:{}", self.host, self.port)
    }
}

struct AddressWords {
    empty: &'static str,
    invalid: &'static str,
    path: &'static str,
    forbidden: &'static str,
}

fn words_for(conn_type: XcpNgConnectionType) -> AddressWords {
    match conn_type {
        XcpNgConnectionType::XenOrchestra => AddressWords {
            empty: "Enter Xen Orchestra's address, such as xo.example.com or https://10.0.0.5.",
            invalid: "Enter Xen Orchestra's address as you open it in a browser, such as https://xo.example.com.",
            path: "Enter only Xen Orchestra's address, without a path - such as https://xo.example.com.",
            forbidden: "Loopback, link-local and cloud metadata addresses are never used. Enter Xen Orchestra's own host name or IP address.",
        },
        XcpNgConnectionType::Xapi => AddressWords {
            empty: "Enter the pool master's address, such as xcp-01.example.com or https://10.0.0.10.",
            invalid: "Enter the pool master's address, such as https://10.0.0.10: the host XAPI answers on.",
            path: "Enter only the pool master's address, without a path - such as https://10.0.0.10.",
            forbidden: "Loopback, link-local and cloud metadata addresses are never used. Enter the pool master's own host name or IP address.",
        },
    }
}

/// Normalizes a Xen Orchestra or XAPI address with exact Node parity
/// (`XcpNgConnectionAddress.normalize`).
pub fn normalize_xcp_ng_address(
    input: &str,
    conn_type: XcpNgConnectionType,
) -> Result<XcpNgAddress, String> {
    let words = words_for(conn_type);
    let mut raw = input.trim();
    if raw.is_empty() {
        return Err(words.empty.to_string());
    }
    if raw.chars().any(char::is_whitespace) {
        return Err(words.invalid.to_string());
    }

    // Xen Orchestra 5's web UI lives behind a fragment (https://xo.example.com/#/home).
    if let Some(hash_at) = raw.find('#') {
        raw = &raw[..hash_at];
    }

    let scheme = extract_scheme(raw);
    if let Some(ref s) = scheme {
        if s == "http" {
            return Err(
                "Use https://. A probe reads XCP-ng over HTTPS only, and OneUptime never sends a secret unencrypted."
                    .to_string(),
            );
        }
        if s != "https" {
            return Err(words.invalid.to_string());
        }
    }

    let candidate = if scheme.is_some() {
        raw.to_string()
    } else if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        format!("https://{raw}")
    };

    let parsed = Url::parse(&candidate).map_err(|_| words.invalid.to_string())?;

    if !parsed.username().is_empty() || parsed.password().is_some() || raw.contains('@') {
        return Err(
            "Leave the user name, password and secrets out of the address. They have fields of their own."
                .to_string(),
        );
    }

    if raw.contains('?') {
        return Err(words.invalid.to_string());
    }

    let trimmed_path = parsed.path().trim_end_matches('/').to_ascii_lowercase();
    let accepted = match conn_type {
        XcpNgConnectionType::XenOrchestra => XO_ACCEPTED_PATHS,
        XcpNgConnectionType::Xapi => XAPI_ACCEPTED_PATHS,
    };
    if !trimmed_path.is_empty() && !accepted.contains(&trimmed_path.as_str()) {
        return Err(words.path.to_string());
    }

    let mut host = parsed
        .host_str()
        .ok_or_else(|| words.invalid.to_string())?
        .to_ascii_lowercase();
    if host.starts_with('[') && host.ends_with(']') {
        host = host[1..host.len() - 1].to_string();
    }
    if host.ends_with('.') {
        host.pop();
    }
    if host.is_empty() {
        return Err(words.invalid.to_string());
    }
    if is_forbidden_xcp_ng_host(&host) {
        return Err(words.forbidden.to_string());
    }

    let port = parsed.port().unwrap_or(DEFAULT_XCP_NG_HTTPS_PORT);
    let is_ip_address = host.parse::<IpAddr>().is_ok();
    let host_for_url = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    let url = if port == DEFAULT_XCP_NG_HTTPS_PORT {
        format!("https://{host_for_url}")
    } else {
        format!("https://{host_for_url}:{port}")
    };

    Ok(XcpNgAddress {
        url,
        host,
        port,
        is_ip_address,
    })
}

/// Converts a bare host address reported by XAPI (`host.address` or `HOST_IS_SLAVE`) into
/// `https://host`, or `None` if invalid/forbidden (`XcpNgConnectionAddress.getXapiHostUrl`).
pub fn get_xapi_host_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().any(char::is_whitespace)
        || extract_scheme(trimmed).is_some()
    {
        return None;
    }
    let candidate = if !trimmed.starts_with('[') && is_bare_ipv6(trimmed) {
        format!("[{trimmed}]")
    } else {
        trimmed.to_string()
    };
    normalize_xcp_ng_address(&candidate, XcpNgConnectionType::Xapi)
        .ok()
        .map(|addr| addr.url)
}

/// Converts either a bare XAPI host address or an `https://` URL into a normalized
/// [`XcpNgAddress`] (`toXapiAddress` in `XapiCollector.ts`).
pub fn to_xapi_address(raw: &str) -> Option<XcpNgAddress> {
    let text = raw.trim();
    if text.is_empty() {
        return None;
    }
    let url = if text
        .get(..8)
        .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        text.to_string()
    } else {
        get_xapi_host_url(text)?
    };
    normalize_xcp_ng_address(&url, XcpNgConnectionType::Xapi).ok()
}

fn is_bare_ipv6(value: &str) -> bool {
    value.bytes().filter(|&b| b == b':').count() >= 2
}

fn extract_scheme(raw: &str) -> Option<String> {
    let idx = raw.find("://")?;
    let prefix = &raw[..idx];
    let mut chars = prefix.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
        Some(prefix.to_ascii_lowercase())
    } else {
        None
    }
}

/// Returns `true` when `host` is a forbidden hostname or IP (loopback, link-local,
/// unspecified, multicast, or cloud metadata). Private LAN RFC1918 / RFC4193 addresses
/// are permitted.
pub fn is_forbidden_xcp_ng_host(host: &str) -> bool {
    let lower = host.trim().to_ascii_lowercase();
    if FORBIDDEN_HOST_NAMES.contains(&lower.as_str()) || lower.ends_with(".localhost") {
        return true;
    }
    if let Ok(ip) = lower.parse::<IpAddr>() {
        return is_forbidden_xcp_ng_ip(ip);
    }
    false
}

/// Returns `true` when `ip` is loopback, link-local, unspecified, multicast, broadcast,
/// or cloud metadata (`169.254.169.254`, `fd00:ec2::254`, IPv4-mapped forbidden IPv6).
/// Allows RFC1918 (`10/8`, `172.16/12`, `192.168/16`) and RFC4193 (`fc00::/7`) LAN hosts.
pub fn is_forbidden_xcp_ng_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_ipv4(v4),
        IpAddr::V6(v6) => is_forbidden_ipv6(v6),
    }
}

fn is_forbidden_ipv4(ip: Ipv4Addr) -> bool {
    let [a, _, _, _] = ip.octets();
    ip.is_loopback()
        || ip.is_link_local()
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip.is_broadcast()
        || a == 0
}

fn is_forbidden_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_forbidden_ipv4(v4);
    }
    let segs = ip.segments();
    // AWS IMDSv2 IPv6 endpoint fd00:ec2::254
    if segs == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254] {
        return true;
    }
    ip.is_loopback() || ip.is_unspecified() || ip.is_multicast() || ip.is_unicast_link_local()
}

/// Normalizes a 32-byte SHA-256 certificate fingerprint into `"AA:BB:..."` uppercase hex
/// (`VMwareCertificateFingerprint.normalize`).
pub fn normalize_certificate_fingerprint(input: &str) -> Option<String> {
    let mut trimmed = input.trim();
    if let Some(rest) = trimmed
        .strip_prefix("sha256:")
        .or_else(|| trimmed.strip_prefix("SHA256:"))
        .or_else(|| trimmed.strip_prefix("sha-256:"))
        .or_else(|| trimmed.strip_prefix("SHA-256:"))
    {
        trimmed = rest.trim();
    }
    let hex_only: String = trimmed
        .chars()
        .filter(|&c| !matches!(c, ':' | ' ' | '-'))
        .collect();
    if hex_only.len() != 64 || !hex_only.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let upper = hex_only.to_ascii_uppercase();
    let pairs: Vec<&str> = (0..64).step_by(2).map(|i| &upper[i..i + 2]).collect();
    Some(pairs.join(":"))
}

/// Constant-time comparison of two optional SHA-256 certificate fingerprints.
pub fn fingerprints_equal(left: Option<&str>, right: Option<&str>) -> bool {
    let (Some(a), Some(b)) = (
        left.and_then(normalize_certificate_fingerprint),
        right.and_then(normalize_certificate_fingerprint),
    ) else {
        return false;
    };
    subtle::ConstantTimeEq::ct_eq(a.as_bytes(), b.as_bytes()).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_xen_orchestra_and_xapi_addresses() {
        let xo = normalize_xcp_ng_address(
            "https://XO.Example.com/#/home",
            XcpNgConnectionType::XenOrchestra,
        );
        assert_eq!(
            xo,
            Ok(XcpNgAddress {
                url: "https://xo.example.com".to_string(),
                host: "xo.example.com".to_string(),
                port: 443,
                is_ip_address: false,
            })
        );

        assert_eq!(
            normalize_xcp_ng_address(
                "https://10.0.0.5:8443/openmetrics/metrics/",
                XcpNgConnectionType::XenOrchestra,
            )
            .map(|a| a.url),
            Ok("https://10.0.0.5:8443".to_string())
        );

        assert_eq!(
            normalize_xcp_ng_address("10.0.0.10/jsonrpc", XcpNgConnectionType::Xapi).map(|a| a.url),
            Ok("https://10.0.0.10".to_string())
        );

        // Rejects http://, credentials, arbitrary paths, queries, loopback, and metadata.
        assert!(
            normalize_xcp_ng_address("http://10.0.0.5", XcpNgConnectionType::XenOrchestra).is_err()
        );
        assert!(normalize_xcp_ng_address(
            "https://user:pass@10.0.0.5",
            XcpNgConnectionType::XenOrchestra
        )
        .is_err());
        assert!(normalize_xcp_ng_address(
            "https://10.0.0.5/other",
            XcpNgConnectionType::XenOrchestra
        )
        .is_err());
        assert!(normalize_xcp_ng_address(
            "https://10.0.0.10/openmetrics",
            XcpNgConnectionType::Xapi
        )
        .is_err());
        assert!(normalize_xcp_ng_address("127.0.0.1", XcpNgConnectionType::Xapi).is_err());
        assert!(normalize_xcp_ng_address("169.254.169.254", XcpNgConnectionType::Xapi).is_err());
        assert!(normalize_xcp_ng_address("localhost", XcpNgConnectionType::XenOrchestra).is_err());

        // Bare IPv6 from XAPI host.address
        assert_eq!(
            get_xapi_host_url("fd12:3456:789a::10").as_deref(),
            Some("https://[fd12:3456:789a::10]")
        );
        assert!(get_xapi_host_url("https://10.0.0.10").is_none());
        assert_eq!(
            to_xapi_address("https://10.0.0.10:8443").map(|a| a.port),
            Some(8443)
        );
    }

    #[test]
    fn normalizes_and_compares_fingerprints() {
        let raw = "sha256:00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";
        let norm = normalize_certificate_fingerprint(raw);
        assert_eq!(
            norm.as_deref(),
            Some("00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF")
        );
        assert!(fingerprints_equal(Some(raw), norm.as_deref()));
        assert!(!fingerprints_equal(Some("not-hex"), norm.as_deref()));
    }
}
