//! Per-request HTTPS detection matching Node's `RequestTransport.isHttps` (#14044).
//!
//! A cookie gets the `Secure` attribute whenever the browser reached OneUptime
//! over HTTPS, decided by two signals (either is enough):
//! 1. The request itself arrived over HTTPS, or a trusted proxy forwarded
//!    `X-Forwarded-Proto: https` (when `TRUSTED_PROXY_HOPS > 0`).
//! 2. The installation is configured with `HTTP_PROTOCOL=https` **and** the
//!    request's `Host` header (never `X-Forwarded-Host`) matches the
//!    installation's own `HOST`.
//!
//! A custom status-page, dashboard, or form domain served over plain HTTP by an
//! HTTPS installation sees neither signal and therefore receives non-`Secure`
//! cookies so the browser will send them back.

use crate::{AuthConfig, HttpProtocol};
use http::{HeaderMap, Uri};
use url::Url;

/// Characters that cannot appear in a bare host-and-optional-port authority
/// (`NOT_A_HOST_AUTHORITY` in `RequestTransport.ts`).
fn is_forbidden_authority_char(ch: char) -> bool {
    ch.is_whitespace() || matches!(ch, '/' | '?' | '#' | '@' | ',' | '\\')
}

/// Extracts the normalized hostname (lowercase, no port, no trailing dot) from
/// a `Host` header or `HOST` authority string, matching `RequestTransport.hostnameOf`.
///
/// Returns `None` for empty, malformed, or non-authority inputs.
pub fn hostname_of(authority: &str) -> Option<String> {
    let value = authority.trim();
    if value.is_empty() || value.chars().any(is_forbidden_authority_char) || value.ends_with(':') {
        return None;
    }

    let parsed = Url::parse(&format!("http://{value}")).ok()?;
    if parsed.path() != "/"
        || parsed.query().is_some()
        || parsed.fragment().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return None;
    }

    let raw_host = parsed.host_str()?;
    let lower = raw_host.trim().to_ascii_lowercase();
    let normalized = lower.strip_suffix('.').unwrap_or(&lower);
    if normalized.is_empty() {
        return None;
    }
    Some(normalized.to_string())
}

/// Extracts the request's hostname from its `Host` header (never
/// `X-Forwarded-Host`), falling back to the HTTP/2 `:authority` URI component
/// only when no `Host` header was sent (`RequestTransport.requestHostnameOf`).
///
/// When multiple `Host` headers are present, only the first value is read,
/// matching Node/Express.
pub fn request_hostname_of(headers: &HeaderMap, uri: Option<&Uri>) -> Option<String> {
    if let Some(host_value) = headers.get(http::header::HOST) {
        let raw = host_value.to_str().ok()?;
        return hostname_of(raw);
    }
    let authority = uri.and_then(|u| u.authority()).map(|a| a.as_str())?;
    hostname_of(authority)
}

/// Returns `true` when the request's `Host` names the installation's own
/// `configured_host` (ignoring case, port, and trailing dot).
pub fn is_installation_address(
    headers: &HeaderMap,
    uri: Option<&Uri>,
    configured_host: &str,
) -> bool {
    let Some(request_host) = request_hostname_of(headers, uri) else {
        return false;
    };
    let Some(install_host) = hostname_of(configured_host) else {
        return false;
    };
    request_host == install_host
}

/// Returns `true` when the transport or a trusted proxy reports HTTPS
/// (matching Express's `req.secure === true` under `trust proxy = trusted_proxy_hops`).
pub fn is_forwarded_https(
    headers: &HeaderMap,
    uri: Option<&Uri>,
    trusted_proxy_hops: usize,
) -> bool {
    if uri
        .and_then(|u| u.scheme_str())
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("https"))
    {
        return true;
    }
    if trusted_proxy_hops == 0 {
        return false;
    }
    let Some(proto) = headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let first = proto.split(',').next().map(str::trim).unwrap_or_default();
    first.eq_ignore_ascii_case("https")
}

/// Whether the browser behind this request is reaching OneUptime over HTTPS
/// (`RequestTransport.isHttps`).
pub fn is_request_https(
    config: &AuthConfig,
    headers: &HeaderMap,
    uri: Option<&Uri>,
    trusted_proxy_hops: usize,
) -> bool {
    if is_forwarded_https(headers, uri, trusted_proxy_hops) {
        return true;
    }
    config.protocol.is_https() && is_installation_address(headers, uri, &config.host)
}

/// Effective [`HttpProtocol`] for setting or clearing cookies on this request.
pub fn request_cookie_protocol(
    config: &AuthConfig,
    headers: &HeaderMap,
    uri: Option<&Uri>,
    trusted_proxy_hops: usize,
) -> HttpProtocol {
    if is_request_https(config, headers, uri, trusted_proxy_hops) {
        HttpProtocol::Https
    } else {
        HttpProtocol::Http
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use http::HeaderValue;

    const INSTALL_HOST: &str = "oneuptime.example.com";

    fn headers_with(pairs: &[(&str, &str)]) -> Result<HeaderMap, Box<dyn std::error::Error>> {
        let mut map = HeaderMap::new();
        for (name, value) in pairs {
            let header_name = http::header::HeaderName::from_bytes(name.as_bytes())?;
            map.append(header_name, HeaderValue::from_str(value)?);
        }
        Ok(map)
    }

    #[test]
    fn forwarded_https_makes_every_host_https_when_proxy_is_trusted(
    ) -> Result<(), Box<dyn std::error::Error>> {
        for (protocol, host) in [
            (HttpProtocol::Https, INSTALL_HOST),
            (HttpProtocol::Https, "status.customer.com"),
            (HttpProtocol::Http, INSTALL_HOST),
            (HttpProtocol::Http, "status.customer.com"),
            (HttpProtocol::Http, "10.0.0.5"),
        ] {
            let cfg = AuthConfig::new(INSTALL_HOST, protocol, "secret");
            let hdrs = headers_with(&[("host", host), ("x-forwarded-proto", "https")])?;
            assert!(
                is_request_https(&cfg, &hdrs, None, 1),
                "{protocol:?} {host}"
            );
            assert_eq!(
                request_cookie_protocol(&cfg, &hdrs, None, 1),
                HttpProtocol::Https
            );
        }
        Ok(())
    }

    #[test]
    fn forwarded_https_is_ignored_when_trusted_proxy_hops_is_zero(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cfg = AuthConfig::new(INSTALL_HOST, HttpProtocol::Https, "secret");
        let hdrs = headers_with(&[
            ("host", "status.customer.com"),
            ("x-forwarded-proto", "https"),
        ])?;
        assert!(!is_request_https(&cfg, &hdrs, None, 0));
        assert_eq!(
            request_cookie_protocol(&cfg, &hdrs, None, 0),
            HttpProtocol::Http
        );

        let http_cfg = AuthConfig::new(INSTALL_HOST, HttpProtocol::Http, "secret");
        let own_hdrs = headers_with(&[("host", INSTALL_HOST), ("x-forwarded-proto", "https")])?;
        assert!(!is_request_https(&http_cfg, &own_hdrs, None, 0));
        Ok(())
    }

    #[test]
    fn https_installation_own_host_variants_are_https_without_forwarded_proto(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cfg = AuthConfig::new(INSTALL_HOST, HttpProtocol::Https, "secret");
        for host in [
            "oneuptime.example.com",
            "OneUptime.Example.COM",
            "oneuptime.example.com:443",
            "oneuptime.example.com:8443",
            "oneuptime.example.com.",
        ] {
            let hdrs = headers_with(&[("host", host)])?;
            assert!(is_installation_address(&hdrs, None, &cfg.host), "{host}");
            assert!(is_request_https(&cfg, &hdrs, None, 1), "{host}");
        }

        let cfg_with_port = AuthConfig::new("oneuptime.example.com:8443", HttpProtocol::Https, "s");
        let hdrs = headers_with(&[("host", "oneuptime.example.com")])?;
        assert!(is_request_https(&cfg_with_port, &hdrs, None, 1));

        // Repeated Host header reads first value.
        let repeated = headers_with(&[("host", INSTALL_HOST), ("host", "status.customer.com")])?;
        assert!(is_request_https(&cfg, &repeated, None, 1));
        Ok(())
    }

    #[test]
    fn custom_domains_over_plain_http_on_https_install_are_not_https(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cfg = AuthConfig::new(INSTALL_HOST, HttpProtocol::Https, "secret");
        for host in [
            "status.customer.com",
            "dashboard.customer.com:80",
            "oneuptime.example.com.evil.com",
            "evil-oneuptime.example.com",
            "sub.oneuptime.example.com",
            "10.0.0.5",
            "localhost",
        ] {
            let hdrs = headers_with(&[("host", host)])?;
            assert!(!is_installation_address(&hdrs, None, &cfg.host), "{host}");
            assert!(!is_request_https(&cfg, &hdrs, None, 1), "{host}");
            assert_eq!(
                request_cookie_protocol(&cfg, &hdrs, None, 1),
                HttpProtocol::Http
            );
        }
        Ok(())
    }

    #[test]
    fn x_forwarded_host_and_malformed_host_headers_never_match_installation(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let cfg = AuthConfig::new(INSTALL_HOST, HttpProtocol::Https, "secret");
        let forged = headers_with(&[
            ("host", "status.customer.com"),
            ("x-forwarded-host", INSTALL_HOST),
        ])?;
        assert!(!is_installation_address(&forged, None, &cfg.host));
        assert!(!is_request_https(&cfg, &forged, None, 1));

        for bad_host in [
            "",
            "   ",
            "oneuptime.example.com/path",
            "oneuptime.example.com?x",
            "oneuptime.example.com#x",
            "user@oneuptime.example.com",
            "oneuptime.example.com, status.customer.com",
            "oneuptime.example.com:notaport",
            "oneuptime example.com",
            "oneuptime.example.com\\",
            "oneuptime.example.com:",
        ] {
            let hdrs = headers_with(&[("host", bad_host)])?;
            assert!(
                !is_installation_address(&hdrs, None, &cfg.host),
                "{bad_host:?}"
            );
            assert!(!is_request_https(&cfg, &hdrs, None, 1), "{bad_host:?}");
        }

        // No Host header at all.
        let empty = HeaderMap::new();
        assert!(!is_installation_address(&empty, None, &cfg.host));
        assert!(!is_request_https(&cfg, &empty, None, 1));

        // Invalid configured HOST matches nothing.
        for bad_cfg_host in ["", "not a host", "https://oneuptime.example.com"] {
            let bad_cfg = AuthConfig::new(bad_cfg_host, HttpProtocol::Https, "secret");
            let hdrs = headers_with(&[("host", INSTALL_HOST)])?;
            assert!(!is_installation_address(&hdrs, None, &bad_cfg.host));
        }

        // Plain HTTP installation stays HTTP without forwarded https.
        let http_cfg = AuthConfig::new(INSTALL_HOST, HttpProtocol::Http, "secret");
        let own = headers_with(&[("host", INSTALL_HOST)])?;
        assert!(!is_request_https(&http_cfg, &own, None, 1));

        // Comma-separated X-Forwarded-Proto takes leftmost value.
        let multi = headers_with(&[
            ("host", "status.customer.com"),
            ("x-forwarded-proto", "https, http"),
        ])?;
        assert!(is_request_https(&http_cfg, &multi, None, 1));
        let multi_http = headers_with(&[
            ("host", "status.customer.com"),
            ("x-forwarded-proto", "http, https"),
        ])?;
        assert!(!is_request_https(&http_cfg, &multi_http, None, 1));
        Ok(())
    }
}
