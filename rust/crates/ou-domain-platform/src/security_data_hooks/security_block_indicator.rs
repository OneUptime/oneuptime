//! Domains, URLs and files on the blocklist, each written one way however it was typed, as
//! Node's `Common/Types/SecurityBlocklist/SecurityBlockIndicator.ts` writes them: a domain in
//! lower case and its ASCII form without a trailing dot; a URL of http or https as the WHATWG
//! serializer writes it, without its fragment and credentials; a file by its MD5, SHA-1 or
//! SHA-256 hash in lower-case hex.

use ou_model_hooks::js;
use url::Url;

/// The longest domain DNS allows (`SECURITY_BLOCK_DOMAIN_MAX_LENGTH`).
pub const SECURITY_BLOCK_DOMAIN_MAX_LENGTH: usize = 253;

/// The longest label of a domain.
const DOMAIN_LABEL_MAX_LENGTH: usize = 63;

/// The longest URL a block holds, as it is written (`SECURITY_BLOCK_URL_MAX_LENGTH`).
pub const SECURITY_BLOCK_URL_MAX_LENGTH: usize = 500;

/// A SHA-512 digest's length in hex: a hash, but not one an endpoint product matches files by.
const SHA512_LENGTH: usize = 128;

/// The schemes a URL on the blocklist has.
const BLOCKED_URL_SCHEMES: [&str; 2] = ["http", "https"];

/// The kinds of file hash, by their length in hex (`SecurityBlockHashKind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HashKind {
    /// 32 hex digits.
    Md5,
    /// 40 hex digits.
    Sha1,
    /// 64 hex digits.
    Sha256,
}

/// Why something typed is not a domain, a URL or a hash OneUptime blocks, when the reason is
/// worth more than "not one" (`SecurityBlockIndicatorProblem`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IndicatorProblem {
    /// A domain with a `*`.
    Wildcard,
    /// A SHA-512 digest.
    UnsupportedHash,
    /// A URL past the longest a block holds.
    UrlTooLong,
    /// A URL of another scheme than http or https.
    UrlScheme,
}

/// A URL as a block writes it (`SecurityBlockUrlReading`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlReading {
    /// The URL as it is kept.
    pub url: String,
    /// Its host: a domain as [`read_domain`] writes it, or an address without brackets.
    pub host: String,
    /// Whether its host is an address rather than a domain.
    pub is_address_host: bool,
}

/// A file's hash as a block writes it (`SecurityBlockHashReading`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashReading {
    /// The hash, in lower case.
    pub hash: String,
    /// Its kind.
    pub kind: HashKind,
}

/// Whether `text` is lower-case hex, one digit at least (`/^[0-9a-f]+$/`).
fn is_hex(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

/// The hash's kind, by its length, or `None` for text that is not one OneUptime blocks
/// (`readSecurityBlockHash`).
pub fn read_hash(value: &str) -> Option<HashReading> {
    let hash = js::trim(value).to_lowercase();
    let kind = match js::length(&hash) {
        32 => HashKind::Md5,
        40 => HashKind::Sha1,
        64 => HashKind::Sha256,
        _ => return None,
    };
    is_hex(&hash).then_some(HashReading { hash, kind })
}

/// Whether text is a SHA-512 digest: a file's hash, but not one blocked by (`isSha512Hash`).
pub fn is_sha512_hash(value: &str) -> bool {
    let text = js::trim(value).to_lowercase();
    js::length(&text) == SHA512_LENGTH && is_hex(&text)
}

/// What a value typed as a domain may not hold before it is read: white space, a scheme, a
/// path, a port, credentials (`/[\s/\\:@?#[\]%]/`).
fn is_not_in_a_domain(c: char) -> bool {
    js::is_space(c) || matches!(c, '/' | '\\' | ':' | '@' | '?' | '#' | '[' | ']' | '%')
}

/// A label of a domain in ASCII: letters, digits and hyphens, never a hyphen at either end
/// (`/^[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/`).
fn is_domain_label(label: &str) -> bool {
    let is_letter_or_digit = |byte: &u8| byte.is_ascii_lowercase() || byte.is_ascii_digit();
    match label.as_bytes() {
        [] => false,
        [only] => is_letter_or_digit(only),
        [first, middle @ .., last] => {
            middle.len() <= 61
                && is_letter_or_digit(first)
                && is_letter_or_digit(last)
                && middle
                    .iter()
                    .all(|byte| is_letter_or_digit(byte) || *byte == b'-')
        }
    }
}

/// A top-level domain: letters, or an internationalized one's punycode
/// (`/^(?:[a-z]{2,63}|xn--[a-z0-9-]{1,59})$/`).
fn is_top_level_domain(label: &str) -> bool {
    let is_letters =
        (2..=63).contains(&label.len()) && label.bytes().all(|byte| byte.is_ascii_lowercase());
    let is_punycode = label.strip_prefix("xn--").is_some_and(|rest| {
        (1..=59).contains(&rest.len())
            && rest
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-')
    });
    is_letters || is_punycode
}

/// Whether a host name is a domain as a block writes it (`isAsciiDomain`).
fn is_ascii_domain(hostname: &str) -> bool {
    if hostname.is_empty() || hostname.len() > SECURITY_BLOCK_DOMAIN_MAX_LENGTH {
        return false;
    }
    let labels: Vec<&str> = hostname.split('.').collect();
    labels.len() >= 2
        && labels
            .iter()
            .all(|label| label.len() <= DOMAIN_LABEL_MAX_LENGTH && is_domain_label(label))
        && labels
            .last()
            .is_some_and(|label| is_top_level_domain(label))
}

/// A host name as a block writes it - lower case, ASCII, no trailing dot - or `None` for one
/// that is not a domain on the internet (`toAsciiDomain`). The WHATWG parser, as Node's `URL`,
/// lower-cases a name and writes an internationalized one as punycode.
fn to_ascii_domain(text: &str) -> Option<String> {
    let trimmed = js::trim(text);
    let name = trimmed.strip_suffix('.').unwrap_or(trimmed);
    if name.is_empty() || name.contains(is_not_in_a_domain) || name.contains('*') {
        return None;
    }
    let url = Url::parse(&format!("http://{name}")).ok()?;
    let hostname = url.host_str()?;
    is_ascii_domain(hostname).then(|| hostname.to_string())
}

/// A domain as a block writes it, or `None` for text that is not one
/// (`readSecurityBlockDomain`).
pub fn read_domain(value: &str) -> Option<String> {
    to_ascii_domain(value)
}

/// A URL's scheme as typed (`/^([a-z][a-z0-9+.-]*):\/\//i`).
fn url_scheme(text: &str) -> Option<&str> {
    if !text.bytes().next()?.is_ascii_alphabetic() {
        return None;
    }
    let end = text
        .bytes()
        .position(|byte| !(byte.is_ascii_alphanumeric() || matches!(byte, b'+' | b'.' | b'-')))?;
    text[end..].starts_with("://").then(|| &text[..end])
}

/// Whether a scheme is one a URL on the blocklist has.
fn is_blocked_scheme(scheme: &str) -> bool {
    BLOCKED_URL_SCHEMES.contains(&scheme.to_ascii_lowercase().as_str())
}

/// Whether text names a domain with a wildcard: "*.evil.example" (`isWildcardDomain`).
pub fn is_wildcard_domain(value: &str) -> bool {
    let text = js::trim(value);
    text.contains('*')
        && url_scheme(text).is_none()
        && to_ascii_domain(&text.replace('*', "x")).is_some()
}

/// A host written as an IPv4 address (`/^\d{1,3}(?:\.\d{1,3}){3}$/`).
fn is_ipv4_host(host: &str) -> bool {
    let parts: Vec<&str> = host.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|part| {
            (1..=3).contains(&part.len()) && part.bytes().all(|byte| byte.is_ascii_digit())
        })
}

/// A URL as a block writes it, or `None`: http or https, with a host that is a domain or an
/// address, its fragment, credentials and default port dropped (`readSecurityBlockUrl`).
pub fn read_url(value: &str) -> Option<UrlReading> {
    let text = js::trim(value);
    if !is_blocked_scheme(url_scheme(text)?) || text.contains(js::is_space) {
        return None;
    }
    let mut url = Url::parse(text).ok()?;
    url.set_fragment(None);
    // A URL of http or https has a host, so both always take.
    let _ = url.set_username("");
    let _ = url.set_password(None);
    let hostname = url.host_str()?;
    // An IPv6 host is written in brackets.
    let bare = hostname
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(hostname);
    let is_address_host = is_ipv4_host(bare) || bare.contains(':');
    if !is_address_host && !is_ascii_domain(bare) {
        return None;
    }
    Some(UrlReading {
        host: bare.to_string(),
        url: url.as_str().to_string(),
        is_address_host,
    })
}

/// Why what was typed as a domain, URL or file is not one OneUptime blocks, when that is worth
/// saying: `None` when it is one, or is simply not one (`getSecurityBlockIndicatorProblem`).
pub fn indicator_problem(value: &str) -> Option<IndicatorProblem> {
    let text = js::trim(value);
    if is_sha512_hash(text) {
        return Some(IndicatorProblem::UnsupportedHash);
    }
    if let Some(scheme) = url_scheme(text) {
        if !is_blocked_scheme(scheme) {
            return Some(IndicatorProblem::UrlScheme);
        }
        return read_url(text)
            .filter(|url| url.url.len() > SECURITY_BLOCK_URL_MAX_LENGTH)
            .map(|_| IndicatorProblem::UrlTooLong);
    }
    is_wildcard_domain(text).then_some(IndicatorProblem::Wildcard)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MD5: &str = "0123456789abcdef0123456789abcdef";
    const SHA1: &str = "0123456789abcdef0123456789abcdef01234567";
    const SHA256: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

    #[test]
    fn a_domain_is_lower_case_ascii_without_a_trailing_dot() {
        assert_eq!(
            read_domain("Evil.Example.").as_deref(),
            Some("evil.example")
        );
        assert_eq!(
            read_domain("  WWW.Evil.Example  ").as_deref(),
            Some("www.evil.example")
        );
        assert_eq!(
            read_domain("bücher.example").as_deref(),
            Some("xn--bcher-kva.example")
        );
        assert_eq!(read_domain("evil.co.uk").as_deref(), Some("evil.co.uk"));
        assert_eq!(
            read_domain("evil.xn--p1ai").as_deref(),
            Some("evil.xn--p1ai")
        );
        assert_eq!(
            read_domain("e-vil.example").as_deref(),
            Some("e-vil.example")
        );
        let longest = "a".repeat(63);
        assert_eq!(
            read_domain(&format!("{longest}.example")),
            Some(format!("{longest}.example"))
        );
        let at_most = format!("{longest}.{longest}.{longest}.{}.ab", "a".repeat(58));
        assert_eq!(at_most.len(), SECURITY_BLOCK_DOMAIN_MAX_LENGTH);
        assert_eq!(read_domain(&at_most), Some(at_most.clone()));
        assert_eq!(read_domain(&format!("a{at_most}")), None);
        for text in [
            "evil.c",
            "evil.123",
            "1.2.3.4",
            "-evil.example",
            "evil-.example",
            "localhost",
            "evil",
            "_dmarc.evil.example",
            "evil example.com",
            "evil.example/login",
            "evil.example:8080",
            "user@evil.example",
            "ev%41il.example",
            "*.evil.example",
            "",
            "   ",
            "evil.xn--",
            "a..example",
        ] {
            assert_eq!(read_domain(text), None, "{text}");
        }
        assert_eq!(read_domain(&format!("{}.example", "a".repeat(64))), None);
    }

    #[test]
    fn a_url_is_http_or_https_as_a_browser_sends_it() {
        let url = |text: &str| read_url(text).map(|read| read.url);
        assert_eq!(
            url("https://evil.example/").as_deref(),
            Some("https://evil.example/")
        );
        assert_eq!(
            url("http://evil.example/").as_deref(),
            Some("http://evil.example/")
        );
        assert_eq!(
            url("HTTPS://Evil.Example/Login?Next=/Admin").as_deref(),
            Some("https://evil.example/Login?Next=/Admin")
        );
        assert_eq!(
            read_url("https://bank.example:secret@evil.example:443/pay#section"),
            Some(UrlReading {
                url: "https://evil.example/pay".to_string(),
                host: "evil.example".to_string(),
                is_address_host: false,
            })
        );
        assert_eq!(
            url("http://evil.example:8080/x").as_deref(),
            Some("http://evil.example:8080/x")
        );
        assert_eq!(
            read_url("http://198.51.100.7/payload.exe"),
            Some(UrlReading {
                url: "http://198.51.100.7/payload.exe".to_string(),
                host: "198.51.100.7".to_string(),
                is_address_host: true,
            })
        );
        let v6 = read_url("http://[2001:DB8::7]/payload.exe");
        assert_eq!(
            v6.as_ref().map(|read| read.host.as_str()),
            Some("2001:db8::7")
        );
        assert_eq!(v6.map(|read| read.is_address_host), Some(true));
        for text in [
            "ftp://evil.example/",
            "ws://evil.example/",
            "evil.example/login",
            "https://localhost/",
            "https://evil/",
            "https://evil .example/",
            "https://",
            "1http://evil.example/",
            "http",
        ] {
            assert_eq!(read_url(text), None, "{text}");
        }
    }

    #[test]
    fn a_file_is_its_md5_sha1_or_sha256_hash() {
        for (text, kind) in [
            (MD5, HashKind::Md5),
            (SHA1, HashKind::Sha1),
            (SHA256, HashKind::Sha256),
        ] {
            assert_eq!(
                read_hash(&format!(" {} ", text.to_uppercase())),
                Some(HashReading {
                    hash: text.to_string(),
                    kind
                })
            );
        }
        assert_eq!(read_hash(&MD5[1..]), None);
        assert_eq!(read_hash(&format!("{MD5}a")), None);
        assert_eq!(read_hash(&format!("g{}", &MD5[1..])), None);
        assert_eq!(read_hash(&format!("{SHA256}{SHA256}")), None);
        assert!(is_sha512_hash(&format!("{SHA256}{SHA256}")));
        assert!(!is_sha512_hash(SHA256));
        assert!(!is_sha512_hash(&"z".repeat(128)));
    }

    #[test]
    fn what_is_worth_saying_about_a_value_that_is_not_one() {
        assert!(is_wildcard_domain("*.evil.example"));
        assert!(is_wildcard_domain("evil*.example"));
        assert!(!is_wildcard_domain("evil.example"));
        assert!(!is_wildcard_domain("https://*.evil.example/"));
        assert_eq!(
            indicator_problem("*.evil.example"),
            Some(IndicatorProblem::Wildcard)
        );
        assert_eq!(
            indicator_problem(&format!("{SHA256}{SHA256}")),
            Some(IndicatorProblem::UnsupportedHash)
        );
        assert_eq!(
            indicator_problem("ftp://evil.example/x"),
            Some(IndicatorProblem::UrlScheme)
        );
        let long = format!(
            "https://evil.example/{}",
            "a".repeat(SECURITY_BLOCK_URL_MAX_LENGTH)
        );
        assert_eq!(indicator_problem(&long), Some(IndicatorProblem::UrlTooLong));
        let start = "https://evil.example/";
        let longest = format!(
            "{start}{}",
            "a".repeat(SECURITY_BLOCK_URL_MAX_LENGTH - start.len())
        );
        assert_eq!(longest.len(), SECURITY_BLOCK_URL_MAX_LENGTH);
        assert_eq!(indicator_problem(&longest), None);
        for text in [
            "evil.example",
            "https://evil.example/",
            MD5,
            "198.51.100.7",
            "not a thing",
        ] {
            assert_eq!(indicator_problem(text), None, "{text}");
        }
    }
}
