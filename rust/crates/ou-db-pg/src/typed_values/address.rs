//! Addresses, hosts and ports as Node reads them from text (`Common/Types/API/URL.ts`,
//! `Hostname.ts`, `Route.ts` and `Common/Types/Port.ts`). Each reading gives back
//! the text Node keeps, or the message Node refuses it with.
//!
//! A mail server's OAuth token address is read with `URL.fromString` before Node asks
//! it for a token. A project's posted host and port are read with `new Hostname` and
//! `new Port`.

use super::refused_value;
use ou_config::js;
use regex_automata::meta::Regex;
use serde_json::Value;
use std::net::Ipv4Addr;
use std::sync::LazyLock;

/// What comes before the first `separator` in `text`, or all of it
/// (`text.split(separator)[0]`).
fn before(text: &str, separator: char) -> &str {
    text.find(separator).map_or(text, |at| &text[..at])
}

// ============================================================================
// Port (Common/Types/Port.ts, PositiveNumber.ts)
// ============================================================================

/// The number `Number.parseInt(text, 10)` reads: the decimal digits after any white
/// space and sign, up to the first character that is not one. `None` is `NaN`.
fn js_parse_int(text: &str) -> Option<f64> {
    let parsed = js::parse_int(text, Some(10));
    (!parsed.is_nan()).then_some(parsed)
}

/// Whether Node's `Port.isValid` takes `text`: the number `parseInt` reads of it
/// is from 0 to 65535. `"2.5"` is port 2, and `"587abc"` port 587.
pub fn is_valid_port(text: &str) -> bool {
    js_parse_int(js::trim(text)).is_some_and(|number| (0.0..=65535.0).contains(&number))
}

/// The port `new Port(text)` holds, or the message it refuses `text` with.
pub fn port_from_text(text: &str) -> Result<u16, String> {
    let text = js::trim(text);
    let number = js_parse_int(text)
        .ok_or_else(|| format!("Invalid number: \"{}\".", refused_value(text)))?;
    if number < 0.0 {
        return Err("positiveNumber cannot be less than 0".to_string());
    }
    if number > 65535.0 {
        return Err("Port is not in valid format.".to_string());
    }
    Ok(number as u16)
}

// ============================================================================
// Hostname (Common/Types/API/Hostname.ts, IP.ts, HostAddressUtil.ts)
// ============================================================================

/// Node's IPv6 pattern (`IP.isIPv6`), case-insensitive as Node's is: the RFC 4291
/// text forms, an IPv4 address in the last 32 bits, and a link-local address with
/// its zone.
const IPV6_PATTERN: &str = concat!(
    "^(?:",
    "(?:[0-9a-fA-F]{1,4}:){7}[0-9a-fA-F]{1,4}",
    "|(?:[0-9a-fA-F]{1,4}:){1,7}:",
    "|(?:[0-9a-fA-F]{1,4}:){1,6}:[0-9a-fA-F]{1,4}",
    "|(?:[0-9a-fA-F]{1,4}:){1,5}(?::[0-9a-fA-F]{1,4}){1,2}",
    "|(?:[0-9a-fA-F]{1,4}:){1,4}(?::[0-9a-fA-F]{1,4}){1,3}",
    "|(?:[0-9a-fA-F]{1,4}:){1,3}(?::[0-9a-fA-F]{1,4}){1,4}",
    "|(?:[0-9a-fA-F]{1,4}:){1,2}(?::[0-9a-fA-F]{1,4}){1,5}",
    "|[0-9a-fA-F]{1,4}:(?::[0-9a-fA-F]{1,4}){1,6}",
    "|:(?:(?::[0-9a-fA-F]{1,4}){1,7}|:)",
    "|[fF][eE]80:(?::[0-9a-fA-F]{0,4}){0,4}%[0-9a-zA-Z]{1,}",
    "|(?:(?:[0-9a-fA-F]{1,4}:){6}",
    "|::(?:[0-9a-fA-F]{1,4}:){0,5}",
    "|[0-9a-fA-F]{1,4}::(?:[0-9a-fA-F]{1,4}:){0,4}",
    "|(?:[0-9a-fA-F]{1,4}:){2}:(?:[0-9a-fA-F]{1,4}:){0,3}",
    "|(?:[0-9a-fA-F]{1,4}:){3}:(?:[0-9a-fA-F]{1,4}:){0,2}",
    "|(?:[0-9a-fA-F]{1,4}:){4}:(?:[0-9a-fA-F]{1,4}:)?",
    "|(?:[0-9a-fA-F]{1,4}:){5}:)",
    "(?:(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])\\.){3}",
    "(?:25[0-5]|2[0-4][0-9]|1[0-9]{2}|[1-9]?[0-9])",
    ")$"
);

static IPV6: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(IPV6_PATTERN).ok());

/// Whether `value` is an IPv6 address to Node (`IP.isIP(value) && isIPv6()`).
fn is_ipv6_address(value: &str) -> bool {
    IPV6.as_ref().is_some_and(|ipv6| ipv6.is_match(value))
}

/// The address `new IP(text)` holds, which is `text` as it is written: IPv4 in four parts
/// with no leading zeros, or IPv6 without brackets; or the message it refuses `text` with.
pub fn ip_from_text(text: &str) -> Result<String, String> {
    if text.parse::<Ipv4Addr>().is_ok() || is_ipv6_address(text) {
        Ok(text.to_string())
    } else {
        Err("IP is not a valid address".to_string())
    }
}

/// An authority Node reads as IPv6 (`isIPv6Authority`): bracketed, or with more
/// than one `:`.
fn is_ipv6_authority(authority: &str) -> bool {
    authority.starts_with('[') || authority.matches(':').count() > 1
}

/// One to five digits (`PORT_REGEX`).
fn is_short_port(port: &str) -> bool {
    (1..=5).contains(&port.len()) && port.bytes().all(|b| b.is_ascii_digit())
}

/// A bracketed IPv6 authority (`^\[([0-9a-fA-F:.]+)\](?::(\d{1,5}))?$`): the address
/// between the brackets, and the port after them.
fn bracketed_ipv6(authority: &str) -> Option<(&str, Option<&str>)> {
    let rest = authority.strip_prefix('[')?;
    let (address, after) = rest.split_once(']')?;
    if address.is_empty()
        || !address
            .bytes()
            .all(|b| b.is_ascii_hexdigit() || b == b':' || b == b'.')
    {
        return None;
    }
    if after.is_empty() {
        return Some((address, None));
    }
    let port = after.strip_prefix(':').filter(|port| is_short_port(port))?;
    Some((address, Some(port)))
}

/// `HOST_REGEX`: labels of up to 63 letters, digits, `_` and `-`, neither starting
/// nor ending with `-`, joined by dots, perhaps with one after the last.
fn is_host_label_run(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    !host.is_empty()
        && host.split('.').all(|label| {
            let bytes = label.as_bytes();
            let edge = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
            !bytes.is_empty()
                && bytes.len() <= 63
                && bytes.first().is_some_and(edge)
                && bytes.last().is_some_and(edge)
                && bytes
                    .iter()
                    .all(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
        })
}

/// `Hostname.isValid`: a host name of letter, digit, `_` and `-` labels, with a port
/// after it or a user before it, or an IPv6 address, bracketed or not.
pub fn is_valid_hostname(value: &str) -> bool {
    let with_user = js::trim(value);
    if with_user.is_empty() || js::utf16_len(with_user) > 512 {
        return false;
    }
    let authority = match with_user.rfind('@') {
        Some(at) => {
            let user = &with_user[..at];
            // `USER_INFO_REGEX`: no `@`, `/`, `?`, `#`, brackets or white space.
            if user
                .chars()
                .any(|c| matches!(c, '@' | '/' | '?' | '#' | '[' | ']') || js::is_whitespace(c))
            {
                return false;
            }
            &with_user[at + 1..]
        }
        None => with_user,
    };
    if authority.is_empty() {
        return false;
    }
    if let Some((address, _)) = bracketed_ipv6(authority) {
        return is_ipv6_address(address);
    }
    if is_ipv6_authority(authority) {
        return is_ipv6_address(authority);
    }
    let (host, port) = match authority.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (authority, None),
    };
    port.is_none_or(is_short_port) && is_host_label_run(host)
}

/// The host `new Hostname(text)` holds, as `toString` writes it: `text` trimmed, or
/// the message `text` is refused with. Empty text is no host, and no error.
pub fn hostname_from_text(text: &str) -> Result<String, String> {
    if text.is_empty() {
        return Ok(String::new());
    }
    let value = js::trim(text);
    if is_valid_hostname(value) {
        Ok(value.to_string())
    } else {
        Err(format!(
            "Hostname {} is not in valid format.",
            refused_value(value)
        ))
    }
}

/// `HostAddressUtil.stripBrackets`: an IPv6 address without its brackets.
fn strip_brackets(host: &str) -> &str {
    let trimmed = js::trim(host);
    match trimmed
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        Some(inner) if is_ipv6_address(inner) => inner,
        _ => trimmed,
    }
}

/// `new Hostname(host, port).toString()` (`HostAddressUtil.formatHostAndPort`): the
/// host, then its port, with an IPv6 address in brackets.
fn hostname_with_port(host: &str, port: &str) -> Result<String, String> {
    let host = hostname_from_text(host)?;
    let port = port_from_text(port)?;
    let bare = strip_brackets(&host);
    Ok(if is_ipv6_address(bare) {
        format!("[{bare}]:{port}")
    } else {
        format!("{bare}:{port}")
    })
}

/// `Hostname.fromAuthority(authority).toString()`, for an authority Node reads as
/// IPv6: the host and port after any user.
fn hostname_from_authority(authority: &str) -> Result<String, String> {
    let host_and_port = authority
        .rfind('@')
        .map_or(authority, |at| &authority[at + 1..]);
    if host_and_port.is_empty() {
        return Ok(String::new());
    }
    if let Some((address, port)) = bracketed_ipv6(host_and_port) {
        let host = format!("[{address}]");
        return match port {
            Some(port) => hostname_with_port(&host, port),
            None => hostname_from_text(&host),
        };
    }
    if host_and_port.matches(':').count() > 1 {
        return hostname_from_text(host_and_port);
    }
    match host_and_port.split_once(':') {
        None => hostname_from_text(host_and_port),
        Some((host, "")) => hostname_from_text(host),
        Some((host, port)) => hostname_with_port(host, port),
    }
}

/// `Hostname.fromString(text).toString()`: a host and perhaps its port.
pub fn hostname_from_string(text: &str) -> Result<String, String> {
    let value = js::trim(text);
    if is_ipv6_authority(value) {
        return hostname_from_authority(value);
    }
    match value.split_once(':') {
        Some((host, port)) => hostname_with_port(host, port),
        None => hostname_from_text(value),
    }
}

// ============================================================================
// URL (Common/Types/API/URL.ts, Route.ts)
// ============================================================================

/// The schemes `URL.fromString` knows, longest first, as `toString` writes them.
const PROTOCOLS: [&str; 8] = [
    "https://",
    "http://",
    "wss://",
    "ws://",
    "mongodb://",
    "mailto:",
    "tel:",
    "sms:",
];

/// The schemes refused in an address even without `//`.
const DANGEROUS_SCHEMES: [&str; 5] = ["javascript", "data", "vbscript", "file", "blob"];

/// The scheme `text` starts with (`^[a-zA-Z][a-zA-Z\d+.-]*:`), without its `:`.
fn scheme_of(text: &str) -> Option<&str> {
    let scheme = &text[..text.find(':')?];
    let mut bytes = scheme.bytes();
    let starts_with_letter = bytes.next().is_some_and(|b| b.is_ascii_alphabetic());
    (starts_with_letter
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-')))
    .then_some(scheme)
}

/// `URL.rejectUnsupportedScheme`: an address that names a scheme Node cannot hold
/// (`scheme://`, or a scheme dangerous in a link) is refused, not read as a host.
fn reject_unsupported_scheme(url: &str) -> Result<(), String> {
    let trimmed = js::trim(url);
    let Some(scheme) = scheme_of(trimmed) else {
        return Ok(());
    };
    let has_authority_marker = trimmed[scheme.len() + 1..].starts_with("//");
    let scheme = scheme.to_ascii_lowercase();
    if has_authority_marker || DANGEROUS_SCHEMES.contains(&scheme.as_str()) {
        return Err(format!(
            "URL scheme {}: is not supported.",
            refused_value(&scheme)
        ));
    }
    Ok(())
}

/// A character a route may hold (`Route.validateRoute`).
fn is_route_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"_-!#$%&'()*+,./:;=?@[]~".contains(&b)
}

/// The route `new Route(route)` holds: runs of `/` made one, or the message `route`
/// is refused with. `route` never starts with a scheme: the caller puts a `/` before
/// one.
fn route_from_text(route: &str) -> Result<String, String> {
    if !route.bytes().all(is_route_byte) {
        return Err(format!("Invalid route: {}", refused_value(route)));
    }
    let mut collapsed = String::with_capacity(route.len());
    for c in route.chars() {
        if !(c == '/' && collapsed.ends_with('/')) {
            collapsed.push(c);
        }
    }
    Ok(collapsed)
}

/// A key JavaScript orders as an array index on a plain object: a canonical number
/// from 0 to 2^32 - 2.
fn array_index(key: &str) -> Option<u64> {
    let canonical = (1..=10).contains(&key.len())
        && key.bytes().all(|b| b.is_ascii_digit())
        && (key == "0" || !key.starts_with('0'));
    if !canonical {
        return None;
    }
    key.parse::<u64>()
        .ok()
        .filter(|index| *index <= 4_294_967_294)
}

/// The query string `URL.toString` writes of `query` (`setParamsFromQueryString`
/// into a plain object, then `queryStringSuffix`). Array-index keys come first, in
/// numeric order, and the rest in the order they first appear. A key given again
/// keeps its place and takes the later value. A `__proto__` key is dropped, and a
/// key with an empty value is written alone.
fn query_suffix(query: &str) -> String {
    let mut indexed: Vec<(u64, &str, &str)> = Vec::new();
    let mut named: Vec<(&str, &str)> = Vec::new();
    for key_value in query.split('&') {
        let (key, value) = key_value.split_once('=').unwrap_or((key_value, ""));
        if key.is_empty() || key == "__proto__" {
            continue;
        }
        if let Some(index) = array_index(key) {
            match indexed.iter_mut().find(|(at, _, _)| *at == index) {
                Some(entry) => entry.2 = value,
                None => indexed.push((index, key, value)),
            }
        } else {
            match named.iter_mut().find(|(name, _)| *name == key) {
                Some(entry) => entry.1 = value,
                None => named.push((key, value)),
            }
        }
    }
    indexed.sort_by_key(|(index, _, _)| *index);
    let pairs: Vec<String> = indexed
        .iter()
        .map(|(_, key, value)| (*key, *value))
        .chain(named.iter().copied())
        .map(|(key, value)| {
            if value.is_empty() {
                key.to_string()
            } else {
                format!("{key}={value}")
            }
        })
        .collect();
    if pairs.is_empty() {
        String::new()
    } else {
        format!("?{}", pairs.join("&"))
    }
}

/// `tel:` and `sms:` numbers (`URL.isValidOpaqueValue`): numbers of digits and
/// `-.()`, perhaps after a `+`, split by `,`, then `;name=value` parameters.
fn is_valid_opaque_value(value: &str) -> bool {
    if value.is_empty() || js::utf16_len(value) > 256 {
        return false;
    }
    let mut parts = value.split(';');
    let subscribers = parts.next().unwrap_or_default();
    let is_number = |number: &str| {
        let digits = number.strip_prefix('+').unwrap_or(number);
        digits
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'-' | b'.' | b'(' | b')'))
            && digits.bytes().any(|b| b.is_ascii_digit())
    };
    let is_name_byte =
        |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'%');
    let is_parameter = |parameter: &str| {
        let (name, value) = match parameter.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (parameter, None),
        };
        !name.is_empty()
            && name.bytes().all(is_name_byte)
            && value.is_none_or(|value| {
                value
                    .bytes()
                    .all(|b| is_name_byte(b) || matches!(b, b'+' | b':'))
            })
    };
    !subscribers.is_empty() && subscribers.split(',').all(is_number) && parts.all(is_parameter)
}

/// The address `URL.fromString(text).toString()` gives, or the message Node
/// refuses `text` with.
///
/// The scheme is read in any case and written lowercased, and an address without
/// one is `https://`. The host is read as `new Hostname` reads one, and runs of `/`
/// in the path are made one. An address with no path ends in `/`. The query string
/// is written back as Node's plain-object parameters write it.
pub fn url_from_string(text: &str) -> Result<String, String> {
    let known = PROTOCOLS.iter().copied().find(|protocol| {
        text.len() >= protocol.len()
            && text.as_bytes()[..protocol.len()].eq_ignore_ascii_case(protocol.as_bytes())
    });
    let (protocol, rest) = match known {
        Some(protocol) => (protocol, &text[protocol.len()..]),
        None => {
            reject_unsupported_scheme(text)?;
            ("https://", text)
        }
    };
    let query = rest.find('?').map_or("", |at| &rest[at + 1..]);
    match protocol {
        "mailto:" => {
            let address = before(rest, '?');
            let shown = if js::is_valid_email_strict(address) {
                address.to_ascii_lowercase()
            } else {
                hostname_from_string(address)?
            };
            Ok(format!("{protocol}{shown}{}", query_suffix(query)))
        }
        "tel:" | "sms:" => {
            let number = before(rest, '?');
            let value = js::trim(number);
            if !is_valid_opaque_value(value) {
                return Err(format!(
                    "Phone number {} is not in valid format.",
                    refused_value(number)
                ));
            }
            Ok(format!("{protocol}{value}{}", query_suffix(query)))
        }
        _ => {
            let before_query = before(rest, '?');
            let authority_and_path = before(before_query, '#');
            let fragment = &before_query[authority_and_path.len()..];
            let (authority, path) = authority_and_path
                .split_once('/')
                .unwrap_or((authority_and_path, ""));
            let hostname = hostname_from_text(authority)?;
            let route = if path.is_empty() && fragment.is_empty() {
                String::new()
            } else {
                let route = format!("{path}{fragment}");
                if scheme_of(&route).is_some() {
                    route_from_text(&format!("/{route}"))?
                } else {
                    route_from_text(&route)?
                }
            };
            let mut shown = format!("{protocol}{hostname}");
            if shown.ends_with('/') {
                shown.pop();
            }
            if !route.starts_with('/') {
                shown.push('/');
            }
            shown.push_str(&route);
            shown.push_str(&query_suffix(query));
            Ok(shown)
        }
    }
}

/// The http or https address a field that takes no other is sent, as a text or typed (`{"_type":
/// "URL", "value": ...}`), written as [`url_from_string`] writes it. `None` for nothing, for an
/// address of another scheme, and for a name alone: a ticket's number (`OPS-1234`) would be
/// completed to a host nobody has (`https://OPS-1234/`).
pub fn web_address(value: Option<&Value>) -> Option<String> {
    let text = match value? {
        Value::Object(typed) => typed.get("value")?.as_str()?,
        value => value.as_str()?,
    };
    let text = js::trim(text);
    let url = url_from_string(text).ok()?;
    let host = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?
        .split(['/', ':'])
        .next()?;
    let names_its_scheme = scheme_of(text).is_some_and(|scheme| {
        ["https", "http"]
            .iter()
            .any(|web| scheme.eq_ignore_ascii_case(web))
    });
    let is_one = if names_its_scheme {
        !host.is_empty()
    } else {
        host.contains('.')
    };
    is_one.then_some(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_web_address_is_http_or_https_and_no_name_alone() {
        for (sent, read) in [
            (
                json!("https://tracker.example.com/browse/OPS-1234"),
                "https://tracker.example.com/browse/OPS-1234",
            ),
            (
                json!({ "_type": "URL", "value": " HTTP://tracker/browse/OPS-1?focus=2#top " }),
                "http://tracker/browse/OPS-1?focus=2#top",
            ),
            // Copied without its scheme.
            (
                json!("tracker.example.com:8443/browse/OPS-1234"),
                "https://tracker.example.com:8443/browse/OPS-1234",
            ),
            (json!("https://tracker"), "https://tracker/"),
        ] {
            assert_eq!(web_address(Some(&sent)).as_deref(), Some(read), "{sent}");
        }
        for sent in [
            Value::Null,
            json!(""),
            json!("   "),
            json!(5),
            json!(["https://tracker.example.com"]),
            json!({ "_type": "URL" }),
            json!({ "_type": "URL", "value": null }),
            // A ticket's number, and an address that is not on the web.
            json!("OPS-1234"),
            json!("OPS-1234/comments"),
            json!("OPS-1234?next=https://tracker.example.com"),
            json!("https://"),
            json!("mailto:ops@example.com"),
            json!("tel:+15555550123"),
            json!("ftp://files.example.com/a"),
            json!("javascript:alert(1)"),
            json!("https://tracker.example.com/two words"),
        ] {
            assert_eq!(web_address(Some(&sent)), None, "{sent}");
        }
        assert_eq!(web_address(None), None);
    }

    #[test]
    fn ipv6_addresses_are_read_as_ip_reads_them() {
        for address in [
            "::1",
            "::",
            "1::",
            "2001:db8::1",
            "1:2:3:4:5:6:7:8",
            "::ffff:192.0.2.1",
            "2001:db8::1:192.0.2.1",
            "FE80::1%eth0",
        ] {
            assert!(is_ipv6_address(address), "{address}");
        }
        for not_one in [
            "1.2.3.4",
            "host",
            "2001:0db8:85a3:::8a2e:0370:7334",
            "::ffff:01.2.3.4",
        ] {
            assert!(!is_ipv6_address(not_one), "{not_one}");
        }
    }

    #[test]
    fn an_ip_address_is_kept_as_it_is_written() {
        for address in ["0.0.0.0", "192.0.2.255", "2001:db8::1", "::ffff:192.0.2.1"] {
            assert_eq!(ip_from_text(address).as_deref(), Ok(address));
        }
        for not_one in [
            "",
            " 192.0.2.1",
            "192.0.2.300",
            "192.0.2",
            "192.0.2.01",
            "192.0.2.1:80",
            "[2001:db8::1]",
            "db.example.com",
        ] {
            assert_eq!(
                ip_from_text(not_one),
                Err("IP is not a valid address".to_string()),
                "{not_one}"
            );
        }
    }

    #[test]
    fn host_names_are_written_as_hostname_writes_them() {
        assert_eq!(
            hostname_from_string(" smtp.fixture.example ").as_deref(),
            Ok("smtp.fixture.example")
        );
        assert_eq!(
            hostname_from_string("smtp.example:0587").as_deref(),
            Ok("smtp.example:587")
        );
        assert_eq!(
            hostname_from_string("user@smtp.example").as_deref(),
            Ok("user@smtp.example")
        );
        assert_eq!(
            hostname_from_string("user@smtp.example:25").as_deref(),
            Ok("user@smtp.example:25")
        );
        assert_eq!(hostname_from_string(":25").as_deref(), Ok(":25"));
        assert_eq!(hostname_from_string("::1").as_deref(), Ok("::1"));
        assert_eq!(hostname_from_string("[::1]").as_deref(), Ok("[::1]"));
        assert_eq!(hostname_from_string("[::1]:25").as_deref(), Ok("[::1]:25"));
        assert_eq!(
            hostname_from_string("user@[::1]:25").as_deref(),
            Ok("[::1]:25")
        );
        assert_eq!(
            hostname_from_string("[::1]:"),
            Err("Hostname [::1]: is not in valid format.".to_string())
        );
        assert_eq!(hostname_from_string("[x]@").as_deref(), Ok(""));
        assert_eq!(
            hostname_from_string("user@"),
            Err("Hostname user@ is not in valid format.".to_string())
        );
        assert_eq!(
            hostname_from_string("[::1]@smtp.example:25:x"),
            Err("Hostname smtp.example:25:x is not in valid format.".to_string())
        );
        assert_eq!(
            hostname_from_string("[::1]@smtp.example:").as_deref(),
            Ok("smtp.example")
        );
        assert_eq!(
            hostname_from_string("[::1]@smtp.example:26").as_deref(),
            Ok("smtp.example:26")
        );
        assert_eq!(
            hostname_from_string("[::1]@smtp.example").as_deref(),
            Ok("smtp.example")
        );
        assert_eq!(
            hostname_from_string("bad host"),
            Err("Hostname bad host is not in valid format.".to_string())
        );
        assert_eq!(
            hostname_from_string("smtp.example:port"),
            Err("Invalid number: \"port\".".to_string())
        );
        assert_eq!(
            hostname_from_string("smtp.example:-5"),
            Err("positiveNumber cannot be less than 0".to_string())
        );
        assert_eq!(
            hostname_from_string("smtp.example:-0").as_deref(),
            Ok("smtp.example:0")
        );
        assert_eq!(
            hostname_from_string("smtp.example:+25").as_deref(),
            Ok("smtp.example:25")
        );
        assert_eq!(
            hostname_from_string("smtp.example:70000"),
            Err("Port is not in valid format.".to_string())
        );
        assert_eq!(
            hostname_from_string("smtp.example:99999999999999999999999"),
            Err("Port is not in valid format.".to_string())
        );
        assert_eq!(
            hostname_from_string("smtp.example:25abc").as_deref(),
            Ok("smtp.example:25")
        );
        assert_eq!(
            hostname_from_string("host:25:extra"),
            Err("Hostname host:25:extra is not in valid format.".to_string())
        );
        assert_eq!(
            hostname_from_string("[nope]:25"),
            Err("Hostname [nope] is not in valid format.".to_string())
        );
    }

    #[test]
    fn host_names_are_checked_as_hostname_checks_them() {
        assert!(is_valid_hostname("smtp.example"));
        assert!(is_valid_hostname("smtp.example."));
        assert!(is_valid_hostname("user:pass@smtp.example:25"));
        assert!(is_valid_hostname("[::1]:25"));
        assert!(is_valid_hostname("u@[2001:db8::1]"));
        assert!(!is_valid_hostname(""));
        assert!(!is_valid_hostname(&"a".repeat(513)));
        assert!(!is_valid_hostname("us er@host"));
        assert!(!is_valid_hostname("user@"));
        assert!(!is_valid_hostname("[1.2.3.4]"));
        assert!(is_valid_hostname("1:2"));
        assert!(!is_valid_hostname("1:2:3"));
        assert!(!is_valid_hostname("host:123456"));
        assert!(!is_valid_hostname("-host"));
        assert!(!is_valid_hostname("[::1]x"));
        assert!(!is_valid_hostname("[::1]:x"));
        assert!(!is_valid_hostname("[]"));
        assert!(!is_valid_hostname("[zz]"));
    }
}
