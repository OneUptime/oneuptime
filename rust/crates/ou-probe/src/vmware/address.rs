//! vCenter address normalization and SHA-256 certificate fingerprint helpers
//! (`Common/Utils/VMware/VMwareVCenterAddress.ts` and
//! `Common/Utils/VMware/VMwareCertificateFingerprint.ts` at `9d77202ce4e`).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use url::Url;

/// Default vCenter HTTPS port.
pub const DEFAULT_VCENTER_HTTPS_PORT: u16 = 443;

const ACCEPTED_PATHS: &[&str] = &["/", "/sdk", "/ui"];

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

const INVALID_ADDRESS_MESSAGE: &str =
    "Enter vCenter's address as you open it in a browser, such as https://vcsa.example.com.";

/// Normalized vCenter HTTPS endpoint (`VCenterAddress`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VCenterAddress {
    /// Canonical `https://host[:port]` (port omitted when 443).
    pub url: String,
    /// Lowercase hostname, IPv4 literal, or bracketless IPv6 literal.
    pub host: String,
    /// HTTPS port (443 when omitted).
    pub port: u16,
    /// True when `host` is an IPv4 or IPv6 literal.
    pub is_ip_address: bool,
}

/// Normalizes a vCenter address with exact Node parity (`VMwareVCenterAddress.normalize`).
pub fn normalize_vcenter_address(input: &str) -> Result<VCenterAddress, String> {
    let raw = input.trim();
    if raw.is_empty() {
        return Err(
            "Enter vCenter's address, such as vcsa.example.com or https://10.0.0.20.".to_string(),
        );
    }
    if raw.chars().any(char::is_whitespace) {
        return Err(INVALID_ADDRESS_MESSAGE.to_string());
    }

    let scheme = extract_scheme(raw);
    if let Some(ref s) = scheme {
        if s == "http" {
            return Err(
                "Use https://. vCenter serves its API over HTTPS only, and OneUptime never sends a password unencrypted."
                    .to_string(),
            );
        }
        if s != "https" {
            return Err(INVALID_ADDRESS_MESSAGE.to_string());
        }
    }

    let candidate = if scheme.is_some() {
        raw.to_string()
    } else if raw.starts_with("//") {
        format!("https:{raw}")
    } else {
        format!("https://{raw}")
    };

    let parsed = Url::parse(&candidate).map_err(|_| INVALID_ADDRESS_MESSAGE.to_string())?;

    if !parsed.username().is_empty() || parsed.password().is_some() || raw.contains('@') {
        return Err(
            "Leave the user name and password out of the address. They have fields of their own."
                .to_string(),
        );
    }

    if raw.contains('?') || raw.contains('#') {
        return Err(INVALID_ADDRESS_MESSAGE.to_string());
    }

    let path = parsed.path().trim_end_matches('/').to_ascii_lowercase();
    if !path.is_empty() && !ACCEPTED_PATHS.contains(&path.as_str()) {
        return Err(
            "Enter only vCenter's address, without a path - such as https://vcsa.example.com."
                .to_string(),
        );
    }

    let mut host = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    if host.starts_with('[') && host.ends_with(']') {
        host = host[1..host.len() - 1].to_string();
    }
    if host.ends_with('.') {
        host.pop();
    }
    if host.is_empty() {
        return Err(INVALID_ADDRESS_MESSAGE.to_string());
    }

    if is_forbidden_vcenter_host(&host) {
        return Err(
            "Loopback, link-local and cloud metadata addresses are never used. Enter vCenter's own host name or IP address."
                .to_string(),
        );
    }

    let port = parsed.port().unwrap_or(DEFAULT_VCENTER_HTTPS_PORT);
    let is_ip_address = host.parse::<IpAddr>().is_ok();
    let host_for_url = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.clone()
    };
    let url = if port == DEFAULT_VCENTER_HTTPS_PORT {
        format!("https://{host_for_url}")
    } else {
        format!("https://{host_for_url}:{port}")
    };

    Ok(VCenterAddress {
        url,
        host,
        port,
        is_ip_address,
    })
}

fn extract_scheme(raw: &str) -> Option<String> {
    let idx = raw.find("://")?;
    let prefix = &raw[..idx];
    let mut chars = prefix.chars();
    let first = chars.next()?;
    if !first.is_ascii_alphabetic() {
        return None;
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')) {
        return None;
    }
    Some(prefix.to_ascii_lowercase())
}

/// Returns `true` if `host_input` is loopback, unspecified, link-local, or cloud metadata
/// (`VMwareVCenterAddress.isForbiddenHost`). RFC1918 private LAN addresses are allowed.
pub fn is_forbidden_vcenter_host(host_input: &str) -> bool {
    let mut host = host_input.trim().to_ascii_lowercase();
    if host.starts_with('[') && host.ends_with(']') {
        host = host[1..host.len() - 1].to_string();
    }
    if host.ends_with('.') {
        host.pop();
    }
    if host.is_empty() {
        return true;
    }
    if FORBIDDEN_HOST_NAMES.contains(&host.as_str()) || host.ends_with(".localhost") {
        return true;
    }
    if let Ok(ip) = host.parse::<IpAddr>() {
        return is_forbidden_vcenter_ip(ip);
    }
    false
}

/// Returns `true` if an IP address belongs to a forbidden tier (loopback, unspecified,
/// link-local, cloud metadata, multicast, broadcast). Allows RFC1918 / RFC4193 private LANs.
pub fn is_forbidden_vcenter_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_forbidden_ipv4(v4),
        IpAddr::V6(v6) => is_forbidden_ipv6(v6),
    }
}

fn is_forbidden_ipv4(v4: Ipv4Addr) -> bool {
    let [a, b, c, d] = v4.octets();
    // 0.0.0.0/8, 127.0.0.0/8 (loopback), 169.254.0.0/16 (link-local / IMDS),
    // 100.100.100.200 (Alibaba IMDS), multicast/reserved/broadcast (>= 224.0.0.0).
    a == 0
        || a == 127
        || (a == 169 && b == 254)
        || (a == 100 && b == 100 && c == 100 && d == 200)
        || a >= 224
}

fn is_forbidden_ipv6(v6: Ipv6Addr) -> bool {
    if v6.is_unspecified() || v6.is_loopback() || v6.is_multicast() {
        return true;
    }
    if let Some(mapped) = v6.to_ipv4_mapped() {
        return is_forbidden_ipv4(mapped);
    }
    let segs = v6.segments();
    // fe80::/10 link-local
    if (segs[0] & 0xffc0) == 0xfe80 {
        return true;
    }
    // fd00:ec2::254 (AWS IPv6 IMDS)
    if segs == [0xfd00, 0x0ec2, 0, 0, 0, 0, 0, 0x0254] {
        return true;
    }
    false
}

/// Normalizes a SHA-256 certificate fingerprint to 32 uppercase hex pairs separated by `:`
/// (`VMwareCertificateFingerprint.normalize`).
pub fn normalize_certificate_fingerprint(input: &str) -> Option<String> {
    let mut trimmed = input.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Strip optional leading `sha256` / `sha-256` + optional `fingerprint` + optional `:` / `=`.
    let lower = trimmed.to_ascii_lowercase();
    let after_algo = if lower.starts_with("sha-256") {
        Some(&trimmed[7..])
    } else if lower.starts_with("sha256") {
        Some(&trimmed[6..])
    } else {
        None
    };
    if let Some(rest) = after_algo {
        let rest = rest.trim_start();
        let rest_lower = rest.to_ascii_lowercase();
        let rest = if rest_lower.starts_with("fingerprint") {
            rest[11..].trim_start()
        } else {
            rest
        };
        trimmed = rest.trim_start_matches([':', '=']).trim_start();
    }

    let hex_only: String = trimmed
        .chars()
        .filter(|c| !matches!(c, ':' | '-' | ' ' | '\t' | '\r' | '\n'))
        .collect();
    if hex_only.len() != 64 || !hex_only.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }

    let upper = hex_only.to_ascii_uppercase();
    let mut out = String::with_capacity(64 + 31);
    for (idx, chunk) in upper.as_bytes().chunks(2).enumerate() {
        if idx > 0 {
            out.push(':');
        }
        out.push(chunk[0] as char);
        out.push(chunk[1] as char);
    }
    Some(out)
}

/// Returns `true` when both inputs are valid SHA-256 fingerprints representing the same cert.
pub fn fingerprints_equal(first: Option<&str>, second: Option<&str>) -> bool {
    match (
        first.and_then(normalize_certificate_fingerprint),
        second.and_then(normalize_certificate_fingerprint),
    ) {
        (Some(a), Some(b)) => a == b,
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_and_validates_vcenter_addresses() -> Result<(), String> {
        let a = normalize_vcenter_address("https://VCSA.Example.com:443/ui/")?;
        assert_eq!(a.url, "https://vcsa.example.com");
        assert_eq!(a.host, "vcsa.example.com");
        assert_eq!(a.port, 443);
        assert!(!a.is_ip_address);

        let b = normalize_vcenter_address("10.0.0.20:8443/sdk")?;
        assert_eq!(b.url, "https://10.0.0.20:8443");
        assert!(b.is_ip_address);

        assert!(normalize_vcenter_address("http://vcsa.example.com").is_err());
        assert!(normalize_vcenter_address("https://user:pass@vcsa.example.com").is_err());
        assert!(normalize_vcenter_address("https://vcsa.example.com/other").is_err());
        assert!(normalize_vcenter_address("https://127.0.0.1").is_err());
        assert!(normalize_vcenter_address("https://169.254.169.254").is_err());
        assert!(normalize_vcenter_address("https://localhost").is_err());
        assert!(normalize_vcenter_address("https://[::ffff:127.0.0.1]").is_err());
        Ok(())
    }

    #[test]
    fn normalizes_and_compares_sha256_fingerprints() {
        let raw = "SHA256 Fingerprint=aa:bb:cc:dd:ee:ff:00:11:22:33:44:55:66:77:88:99:aa:bb:cc:dd:ee:ff:00:11:22:33:44:55:66:77:88:99";
        let bare = "aabbccddeeff00112233445566778899aabbccddeeff00112233445566778899";
        let norm = normalize_certificate_fingerprint(raw);
        assert_eq!(
            norm.as_deref(),
            Some("AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99:AA:BB:CC:DD:EE:FF:00:11:22:33:44:55:66:77:88:99")
        );
        assert!(fingerprints_equal(Some(raw), Some(bare)));
        assert!(!fingerprints_equal(Some("short"), Some(bare)));
    }
}
