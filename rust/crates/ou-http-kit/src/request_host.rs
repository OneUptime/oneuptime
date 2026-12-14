//! The host a request was sent to, as Node's `RequestHost` reads it from the request's own
//! `Host` header: the name the browser connected to, which the ingress writes there. What
//! turns on it: whether a custom domain may serve its owner's code, which form a form's own
//! domain answers with, which counter a request on that domain spends, and which status page
//! or public dashboard a domain names.

use http::header::HOST;
use http::HeaderMap;

/// JavaScript's `\s`: the white space and line terminators a regular expression's `\s`
/// matches, and `String.prototype.trim` takes off.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// JavaScript's `String.prototype.trim`.
fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_space)
}

/// One label of `Hostname`'s `HOST_REGEX`: `[a-zA-Z0-9_](?:[a-zA-Z0-9_-]{0,61}[a-zA-Z0-9_])?`.
fn is_host_label(label: &str) -> bool {
    let is_end = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
    let bytes = label.as_bytes();
    (1..=63).contains(&bytes.len())
        && bytes.first().is_some_and(is_end)
        && bytes.last().is_some_and(is_end)
        && bytes.iter().all(|b| is_end(b) || *b == b'-')
}

/// `HOST_REGEX` of `Hostname`: labels, and the dot DNS may end them with.
fn is_host_name(host: &str) -> bool {
    let name = host.strip_suffix('.').unwrap_or(host);
    !name.is_empty() && name.split('.').all(is_host_label)
}

/// Whether `value` is an IPv6 address (`IP.isIP` and `isIPv6`).
fn is_ipv6_address(value: &str) -> bool {
    value.parse::<std::net::Ipv6Addr>().is_ok()
}

/// `Hostname.isValid` of an authority with no user information: a
/// bracketed or bare IPv6 address, or a name and an optional port of one to
/// five digits.
fn is_valid_authority(authority: &str) -> bool {
    if authority.is_empty() || authority.encode_utf16().count() > 512 {
        return false;
    }
    if let Some(rest) = authority.strip_prefix('[') {
        if let Some((address, after)) = rest.split_once(']') {
            let port_ok = after.is_empty()
                || after.strip_prefix(':').is_some_and(|port| {
                    (1..=5).contains(&port.len()) && port.bytes().all(|b| b.is_ascii_digit())
                });
            if port_ok
                && !address.is_empty()
                && address
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
            {
                return is_ipv6_address(address);
            }
        }
    }
    if authority.starts_with('[') || authority.matches(':').count() > 1 {
        return is_ipv6_address(authority);
    }
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    if let Some(port) = port {
        if !(1..=5).contains(&port.len()) || !port.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
    }
    is_host_name(host)
}

/// `normalizeRequestHost`: the name a `Host` value names - in lower case,
/// without its port or the dot DNS may end it with - or `None` for a value
/// that names no host: empty, with user information, a list, white space,
/// a path, a query or a fragment, or no valid authority.
pub fn normalize_request_host(raw_host: &str) -> Option<String> {
    let authority = js_trim(raw_host);
    if authority.is_empty()
        || authority.contains(['@', ',', '/', '?', '#'])
        || authority.chars().any(is_js_space)
        || !is_valid_authority(authority)
    {
        return None;
    }
    // `Hostname.fromAuthority`: a bracketed address and its port, a bare
    // address whole, or a name and its port.
    let (host, port) = match authority.find(']') {
        Some(close) if authority.starts_with('[') => (
            &authority[..=close],
            authority[close + 1..].strip_prefix(':'),
        ),
        _ if authority.matches(':').count() > 1 => (authority, None),
        _ => match authority.split_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (authority, None),
        },
    };
    // `new Port(port)`: a port above 65535 names no host.
    if port.is_some_and(|port| port.parse::<u32>().is_ok_and(|port| port > 65_535)) {
        return None;
    }
    let lowered = js_trim(host).to_lowercase();
    let name = lowered.strip_suffix('.').unwrap_or(&lowered);
    (!name.is_empty()).then(|| name.to_string())
}

/// `getRequestHost`: the host of a request's own `Host` header, read as Node's HTTP server
/// reads a header - each byte one character, a second `Host` discarded - or `None` when the
/// request names no host.
pub fn request_host(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(HOST)?;
    let host: String = value.as_bytes().iter().copied().map(char::from).collect();
    normalize_request_host(&host)
}
