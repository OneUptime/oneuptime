//! What Node decides of a status page's or a public dashboard's page from
//! the rows the database gives, and of the names a request arrives by: the
//! rules `FrontendDomainResolver`s share (`PgFrontendResolver` reads the
//! rows they are applied to).
//!
//! Each function is the Node function it names, rule for rule.

use ou_auth::account_links::js_trim;
use serde::{Deserialize, Serialize};

/// `StatusPageData.title` when the page gives none.
pub const DEFAULT_STATUS_PAGE_TITLE: &str = "Status Page";

/// `StatusPageData.description` when the page gives none.
pub const DEFAULT_STATUS_PAGE_DESCRIPTION: &str =
    "Status Page lets you see real-time information about the status of our services.";

/// `PUBLIC_DASHBOARD_DEFAULT_TITLE`.
pub const DEFAULT_PUBLIC_DASHBOARD_TITLE: &str = "Dashboard";

/// `PUBLIC_DASHBOARD_DEFAULT_DESCRIPTION`.
pub const DEFAULT_PUBLIC_DASHBOARD_DESCRIPTION: &str = "View dashboard metrics and insights.";

/// The favicon a page that names no status page links (`ObjectID.getZeroObjectID()`).
pub const DEFAULT_STATUS_PAGE_FAVICON_URL: &str =
    "/status-page-api/favicon/00000000-0000-0000-0000-000000000000";

/// The language a status page is read in when it names none it supports
/// (`DEFAULT_STATUS_PAGE_LANGUAGE`).
pub const DEFAULT_STATUS_PAGE_LANGUAGE: &str = "en";

/// `SUPPORTED_STATUS_PAGE_LANGUAGE_CODES`.
pub const SUPPORTED_STATUS_PAGE_LANGUAGE_CODES: [&str; 18] = [
    "en", "de", "fr", "es", "it", "pt", "nl", "da", "no", "sv", "ru", "ja", "ko", "zh-CN", "zh-TW",
    "hi", "fa", "ar",
];

/// `MAX_KEPT_CLASSES` of `StatusPageCustomCodeClasses`.
pub const MAX_KEPT_CLASSES: usize = 1000;

/// `MAX_KEPT_CLASS_CHARACTERS` of `StatusPageCustomCodeClasses`.
pub const MAX_KEPT_CLASS_CHARACTERS: usize = 16 * 1024;

/// The favicon a status page's HTML links: by the id or the name it was
/// asked by (`/status-page-api/favicon/${statusPageIdOrDomain}`).
pub fn status_page_favicon_url(id_or_domain: &str) -> String {
    format!("/status-page-api/favicon/{id_or_domain}")
}

/// `ObjectID.isValidUUID`: `/^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i`.
pub fn is_uuid(value: &str) -> bool {
    let bytes = value.as_bytes();
    bytes.len() == 36
        && bytes.iter().enumerate().all(|(at, byte)| match at {
            8 | 13 | 18 | 23 => *byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

/// JavaScript's `\s`: the white space and line terminators a regular
/// expression's `\s` matches.
pub fn is_js_space(c: char) -> bool {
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

/// `HostAddressUtil.stripPort`: a bracketed address as it is, and a name
/// without the port after its only colon.
pub fn strip_port(host_and_port: &str) -> &str {
    let value = js_trim(host_and_port);
    if value.starts_with('[') {
        if let Some(close) = value.find(']') {
            return &value[..=close];
        }
    }
    match (value.find(':'), value.rfind(':')) {
        (Some(first), Some(last)) if first == last => &value[..first],
        _ => value,
    }
}

/// The name `CustomDomainResolutionCache` resolves a host by
/// (`normalizeHostname`): without its port, trimmed, in lower case, without
/// the dot DNS may end it with.
pub fn custom_domain_name(hostname: &str) -> String {
    let lowered = js_trim(strip_port(hostname)).to_lowercase();
    match lowered.strip_suffix('.') {
        Some(name) => name.to_string(),
        None => lowered,
    }
}

/// Express's `req.hostname` of a `Host` value: the value without its port,
/// an IPv6 literal's brackets kept.
pub fn express_hostname(host: &str) -> &str {
    let offset = if host.starts_with('[') {
        host.find(']').map_or(0, |close| close + 1)
    } else {
        0
    };
    match host[offset..].find(':') {
        Some(colon) => &host[..offset + colon],
        None => host,
    }
}

/// The host a status page or public dashboard is asked for at, as Node's page data reads it
/// (`req.hostname || req.headers.host`): Express's hostname of the `Host` value, or the value
/// itself where that is empty (`::1`, `:443`).
pub fn request_hostname(host: &str) -> &str {
    match express_hostname(host) {
        "" => host,
        hostname => hostname,
    }
}

/// One DNS label of `Domain.isValidDomain`: `[a-zA-Z0-9](?:[a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?`.
fn is_domain_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    (1..=63).contains(&bytes.len())
        && bytes.first().is_some_and(u8::is_ascii_alphanumeric)
        && bytes.last().is_some_and(u8::is_ascii_alphanumeric)
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-')
}

/// `Domain.isValidDomain`: labels and a top-level domain of 2 to 63
/// letters, 253 characters at most.
pub fn is_valid_domain(domain: &str) -> bool {
    if domain.is_empty() || domain.encode_utf16().count() > 253 {
        return false;
    }
    match domain.rsplit_once('.') {
        Some((labels, top)) => {
            (2..=63).contains(&top.len())
                && top.bytes().all(|b| b.is_ascii_alphabetic())
                && labels.split('.').all(is_domain_label)
        }
        None => false,
    }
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

/// `isPrimaryStatusPageHost`: `localhost`, `ingress`, or the installation's
/// own `HOST` - every host, when `HOST` names none.
pub fn is_primary_status_page_host(hostname: &str, configured_host: &str) -> bool {
    if hostname == "localhost" || hostname == "ingress" {
        return true;
    }
    let configured = if configured_host.is_empty() {
        "localhost"
    } else {
        configured_host
    };
    match normalize_request_host(configured) {
        Some(primary) => hostname == primary,
        None => true,
    }
}

/// `getStatusPageLanguageHead`: the language a status page's HTML is sent
/// in - the page's own when it is one the page supports, else English - and
/// its reading direction.
pub fn status_page_language_head(default_language: Option<&str>) -> (String, &'static str) {
    let lang = default_language
        .filter(|code| SUPPORTED_STATUS_PAGE_LANGUAGE_CODES.contains(code))
        .unwrap_or(DEFAULT_STATUS_PAGE_LANGUAGE);
    let dir = if matches!(lang, "fa" | "ar") {
        "rtl"
    } else {
        "ltr"
    };
    (lang.to_string(), dir)
}

/// The head setting of `parsePublicPageTheme(value)` (`Light`, `Dark` or
/// `System`; `Light` for anything else): `light`, `dark` or `system`.
pub fn public_page_theme_setting(value: Option<&str>) -> &'static str {
    match value {
        Some("Dark") => "dark",
        Some("System") => "system",
        _ => "light",
    }
}

/// `getStatusPageStyleHeadSetting`: `modern`, `bold`, `minimal` or
/// `compact`; `modern` for anything else.
pub fn status_page_style_setting(value: Option<&str>) -> &'static str {
    match value {
        Some("Bold") => "bold",
        Some("Minimal") => "minimal",
        Some("Compact") => "compact",
        _ => "modern",
    }
}

/// `isSearchEngineIndexingAllowed`: never on a preview link; else unless the
/// page turned indexing off.
pub fn is_search_engine_indexing_allowed(is_preview_path: bool, flag: Option<bool>) -> bool {
    !is_preview_path && flag != Some(false)
}

/// What a status page's HTML tells the app of the page at the address it was
/// found by (`StatusPageBootstrap`, `window.__ONEUPTIME_STATUS_PAGE__`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StatusPageBootstrap {
    /// The page.
    pub status_page_id: String,
    /// The name it was found by, as `normalizeStatusPageHost` gives it.
    pub host: String,
    /// Whether anyone may read it.
    pub is_open_to_everyone: bool,
}

impl StatusPageBootstrap {
    /// `getStatusPageBootstrap`: none for a host that is no name or an id
    /// that is no UUID.
    pub fn for_page(status_page_id: &str, host: &str, is_open_to_everyone: bool) -> Option<Self> {
        let host = normalize_status_page_host(host)?;
        is_uuid(status_page_id).then(|| Self {
            status_page_id: status_page_id.to_string(),
            host,
            is_open_to_everyone,
        })
    }

    /// `getStatusPageBootstrapScriptJson`: the JSON an inline script holds,
    /// with `<`, `>`, `&` and the line and paragraph separators escaped
    /// (`toInlineScriptJson`).
    pub fn script_json(&self) -> String {
        serde_json::to_string(self)
            .unwrap_or_default()
            .replace('<', "\\u003c")
            .replace('>', "\\u003e")
            .replace('&', "\\u0026")
            .replace('\u{2028}', "\\u2028")
            .replace('\u{2029}', "\\u2029")
    }
}

/// `normalizeStatusPageHost`: trimmed, in lower case, without a port, and
/// only when it is a name of letters, digits and hyphens.
pub fn normalize_status_page_host(host: &str) -> Option<String> {
    let lowered = js_trim(host).to_lowercase();
    let without_port = lowered.split(':').next().unwrap_or_default();
    let is_name = !without_port.is_empty()
        && without_port.split('.').all(|label| {
            !label.is_empty()
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
    (without_port.encode_utf16().count() <= 253 && is_name).then(|| without_port.to_string())
}

/// `decodeCharacterReferences`: numeric references, and the named ones a
/// class or a script address is written with.
pub fn decode_character_references(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        match character_reference(after) {
            Some((decoded, length)) => {
                out.push_str(&decoded);
                rest = &after[length..];
            }
            None => {
                out.push('&');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The text the reference at the start of `after` (what follows its `&`)
/// stands for, and how long it is with its `;`: `#x` and hex digits, `#`
/// and decimal digits, or a name; `None` for anything else.
fn character_reference(after: &str) -> Option<(String, usize)> {
    let end = after.find(';')?;
    let body = &after[..end];
    let decoded = if let Some(hex) = body.strip_prefix("#x").or_else(|| body.strip_prefix("#X")) {
        if hex.is_empty() || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        code_point(u32::from_str_radix(hex, 16).ok())
    } else if let Some(decimal) = body.strip_prefix('#') {
        if decimal.is_empty() || !decimal.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        code_point(decimal.parse::<u32>().ok())
    } else {
        let mut bytes = body.bytes();
        if !bytes.next().is_some_and(|b| b.is_ascii_alphabetic())
            || !bytes.all(|b| b.is_ascii_alphanumeric())
        {
            return None;
        }
        match body {
            "amp" => "&".to_string(),
            "lt" => "<".to_string(),
            "gt" => ">".to_string(),
            "quot" => "\"".to_string(),
            "apos" => "'".to_string(),
            "nbsp" => "\u{A0}".to_string(),
            _ => format!("&{body};"),
        }
    };
    Some((decoded, end + 1))
}

/// The character a numeric reference names, or U+FFFD for none (zero,
/// a surrogate, or beyond Unicode).
fn code_point(value: Option<u32>) -> String {
    value
        .filter(|value| *value > 0)
        .and_then(char::from_u32)
        .unwrap_or('\u{FFFD}')
        .to_string()
}

/// Whether `<script` begins at `at` of `lowered`, as `/<script\b/i` finds it.
fn is_script_tag_at(lowered: &str, at: usize) -> bool {
    lowered[at..].starts_with("<script")
        && !lowered[at + "<script".len()..]
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// `/[\s"'/]on[a-z]+\s*=/i` on text in lower case.
fn has_event_handler(lowered: &str) -> bool {
    lowered.match_indices("on").any(|(at, _)| {
        let before_ok = lowered[..at]
            .chars()
            .next_back()
            .is_some_and(|c| is_js_space(c) || matches!(c, '"' | '\'' | '/'));
        let after = &lowered[at + 2..];
        let letters = after.bytes().take_while(u8::is_ascii_lowercase).count();
        before_ok
            && letters > 0
            && after[letters..]
                .trim_start_matches(is_js_space)
                .starts_with('=')
    })
}

/// `canRunScript`: whether HTML could run script - a script element, an
/// event handler, an animation of an attribute, or a `javascript:` address
/// or Tailwind's own style element however it is spelled.
fn can_run_script(html: &str) -> bool {
    let lowered = html.to_ascii_lowercase();
    if lowered
        .match_indices("<script")
        .any(|(at, _)| is_script_tag_at(&lowered, at))
        || has_event_handler(&lowered)
        || lowered.contains("attributename")
    {
        return true;
    }
    let flattened: String = decode_character_references(html)
        .chars()
        .filter(|c| *c > ' ')
        .collect::<String>()
        .to_ascii_lowercase();
    flattened.contains("javascript:") || flattened.contains("text/tailwindcss")
}

/// The values of the `class` attributes HTML writes, matched as
/// `CLASS_ATTRIBUTE_PATTERN` matches them, one after another.
fn class_attribute_values(html: &str) -> Vec<&str> {
    let lowered = html.to_ascii_lowercase();
    let mut values = Vec::new();
    // Where the last match ended (`lastIndex`), and where to look next.
    let (mut last_end, mut from) = (0, 0);
    while let Some(found) = lowered[from..].find("class") {
        let at = from + found;
        // `(?:^|[\s"'/])`: the start, or a character the last match did not take.
        let starts_match = match lowered[..at].chars().next_back() {
            None => true,
            Some(c) => {
                (is_js_space(c) || matches!(c, '"' | '\'' | '/')) && at - c.len_utf8() >= last_end
            }
        };
        let mut cursor = at + "class".len();
        let mut value = None;
        if starts_match {
            cursor +=
                lowered[cursor..].len() - lowered[cursor..].trim_start_matches(is_js_space).len();
            if lowered[cursor..].starts_with('=') {
                cursor += 1;
                cursor += lowered[cursor..].len()
                    - lowered[cursor..].trim_start_matches(is_js_space).len();
                value = quoted_or_bare_value(html, cursor);
            }
        }
        match value {
            Some((text, end)) => {
                values.push(text);
                (last_end, from) = (end, end);
            }
            None => from = at + 1,
        }
    }
    values
}

/// The attribute value starting at `at`: `"..."`, `'...'`, or a run of
/// characters other than white space, quotes, `=`, `<`, `>` and backticks;
/// with where its match ends.
fn quoted_or_bare_value(html: &str, at: usize) -> Option<(&str, usize)> {
    let rest = &html[at..];
    for quote in ['"', '\''] {
        if let Some(inner) = rest.strip_prefix(quote) {
            let close = inner.find(quote)?;
            return Some((&inner[..close], at + 1 + close + 1));
        }
    }
    let length = rest
        .find(|c: char| is_js_space(c) || matches!(c, '"' | '\'' | '=' | '<' | '>' | '`'))
        .unwrap_or(rest.len());
    (length > 0).then(|| (&rest[..length], at + length))
}

/// Compares two strings as JavaScript's default sort does: by UTF-16 code units.
fn utf16_order(a: &str, b: &str) -> std::cmp::Ordering {
    a.encode_utf16().cmp(b.encode_utf16())
}

/// `getStatusPageCustomCodeClasses`: the classes a status page's own header
/// and footer HTML write, sorted - or `None` where only Tailwind's runtime
/// can tell what the page's code styles: it has JavaScript, HTML that can
/// run script, or more classes than are kept.
pub fn status_page_custom_code_classes(
    header_html: Option<&str>,
    footer_html: Option<&str>,
    custom_java_script: Option<&str>,
) -> Option<Vec<String>> {
    if custom_java_script.is_some_and(|code| !js_trim(code).is_empty()) {
        return None;
    }
    let mut classes: Vec<String> = Vec::new();
    let mut characters = 0;
    for html in [header_html, footer_html].into_iter().flatten() {
        if html.is_empty() {
            continue;
        }
        if can_run_script(html) {
            return None;
        }
        for value in class_attribute_values(html) {
            let decoded = decode_character_references(value);
            for class_name in decoded.split(['\t', '\n', '\u{0C}', '\r', ' ']) {
                if class_name.is_empty() || classes.iter().any(|kept| kept == class_name) {
                    continue;
                }
                classes.push(class_name.to_string());
                characters += class_name.encode_utf16().count();
                if classes.len() > MAX_KEPT_CLASSES || characters > MAX_KEPT_CLASS_CHARACTERS {
                    return None;
                }
            }
        }
    }
    classes.sort_by(|a, b| utf16_order(a, b));
    Some(classes)
}
