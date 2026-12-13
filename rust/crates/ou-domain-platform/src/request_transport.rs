//! How a request reached OneUptime, as Node's `RequestTransport` reads it:
//! over HTTPS or not, and at which host.

use crate::state::PlatformConfig;
use axum::http::{header, HeaderMap};
use std::net::Ipv6Addr;

/// The longest authority `Hostname.isValid` takes: a DNS name, a port and
/// room for userinfo.
const MAX_AUTHORITY_LENGTH: usize = 512;

/// The longest DNS label (`Hostname`'s `HOST_REGEX`).
const MAX_LABEL_LENGTH: usize = 63;

/// Whether the request came in over HTTPS as Express's `req.secure` says:
/// the first `X-Forwarded-Proto` is `https`, read only where `trust proxy`
/// trusts the proxy in front (`TRUSTED_PROXY_HOPS` above 0). OneUptime's own
/// server speaks plain HTTP behind its ingress, so a request naming no scheme
/// came over HTTP.
pub fn request_is_secure(headers: &HeaderMap, trusted_proxy_hops: usize) -> bool {
    if trusted_proxy_hops == 0 {
        return false;
    }
    headers
        .get("x-forwarded-proto")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.split(',').next())
        .is_some_and(|protocol| protocol.trim() == "https")
}

/// Whether the browser talks to OneUptime over HTTPS
/// (`RequestTransport.isHttps`): the request came over HTTPS, or the
/// installation is served over HTTPS and the request is for its own address.
/// A cookie is Secure exactly then.
pub fn is_https_request(headers: &HeaderMap, config: &PlatformConfig) -> bool {
    if request_is_secure(headers, config.client_ip.trusted_proxy_hops) {
        return true;
    }
    config.http_protocol.eq_ignore_ascii_case("https") && is_installation_address(headers, config)
}

/// Whether the request is for the installation's own address, `HOST`
/// (`RequestTransport.isInstallationAddress`).
pub fn is_installation_address(headers: &HeaderMap, config: &PlatformConfig) -> bool {
    match request_hostname_of(headers) {
        Some(request_host) => hostname_of(&config.host).as_deref() == Some(request_host.as_str()),
        None => false,
    }
}

/// The host a request names in its Host header, as `hostnameOf` reads it
/// (`RequestTransport.requestHostnameOf`).
pub fn request_hostname_of(headers: &HeaderMap) -> Option<String> {
    headers
        .get(header::HOST)
        .and_then(|value| value.to_str().ok())
        .and_then(hostname_of)
}

/// The bare host of an authority (`RequestTransport.hostnameOf`): lower
/// case, with no port and no trailing dot; `None` for anything that is not a
/// host - empty, holding a delimiter or userinfo, or not a valid name or
/// address. A bracketed IPv6 address keeps its brackets.
pub fn hostname_of(authority: &str) -> Option<String> {
    let value = authority.trim();
    if value.is_empty()
        || value.len() > MAX_AUTHORITY_LENGTH
        || value
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '/' | '?' | '#' | '@' | ',' | '\\'))
    {
        return None;
    }
    let host = if let Some(rest) = value.strip_prefix('[') {
        let (address, after) = rest.split_once(']')?;
        let is_address_shape = !address.is_empty()
            && address
                .chars()
                .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'));
        if !is_address_shape || address.parse::<Ipv6Addr>().is_err() {
            return None;
        }
        if !after.is_empty() && !is_port(after.strip_prefix(':')?) {
            return None;
        }
        format!("[{address}]")
    } else if value.matches(':').count() > 1 {
        value.parse::<Ipv6Addr>().ok()?;
        value.to_string()
    } else {
        let (host, port) = match value.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (value, None),
        };
        if port.is_some_and(|port| !is_port(port)) || !is_dns_name(host) {
            return None;
        }
        host.to_string()
    };
    let lowered = host.to_lowercase();
    let hostname = lowered.strip_suffix('.').unwrap_or(&lowered);
    (!hostname.is_empty()).then(|| hostname.to_string())
}

/// One to five digits naming a port Node's `Port` takes (0 to 65535).
fn is_port(port: &str) -> bool {
    (1..=5).contains(&port.len())
        && port.bytes().all(|b| b.is_ascii_digit())
        && port.parse::<u32>().is_ok_and(|port| port <= 65_535)
}

/// A chain of DNS labels, with one trailing dot allowed (`HOST_REGEX`):
/// letters, digits, `_` and `-`, each label 1 to 63 long and neither
/// starting nor ending with `-`.
fn is_dns_name(host: &str) -> bool {
    let name = host.strip_suffix('.').unwrap_or(host);
    name.split('.').all(|label| {
        (1..=MAX_LABEL_LENGTH).contains(&label.len())
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    })
}
