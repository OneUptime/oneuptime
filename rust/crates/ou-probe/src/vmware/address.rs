//! vCenter address normalization and SHA-256 certificate fingerprint helpers
//! (`Common/Utils/VMware/VMwareVCenterAddress.ts` and
//! `Common/Utils/VMware/VMwareCertificateFingerprint.ts` at `9d77202ce4e`).

pub use crate::pinned_tls::{
    fingerprints_equal, is_forbidden_collector_host as is_forbidden_vcenter_host,
    is_forbidden_collector_ip as is_forbidden_vcenter_ip, normalize_certificate_fingerprint,
};
use std::net::IpAddr;
use url::Url;

/// Default vCenter HTTPS port.
pub const DEFAULT_VCENTER_HTTPS_PORT: u16 = 443;

const ACCEPTED_PATHS: &[&str] = &["/", "/sdk", "/ui"];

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
