//! What Node decides of a status page's or a public dashboard's page from
//! the rows the database gives, and of the names a request arrives by: the
//! rules `FrontendDomainResolver`s share (`PgFrontendResolver` reads the
//! rows they are applied to).
//!
//! Each function is the Node function it names, rule for rule.

use std::collections::HashSet;
use std::path::Path;

use ou_auth::account_links::js_trim;
pub use ou_http_kit::request_host::normalize_request_host;
use serde::{Deserialize, Serialize};

use crate::spa::{
    is_tailwind_stylesheet_file_name, FrontendDomainResolver, StatusPageDocumentMeta,
};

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
pub use ou_config::js::is_whitespace as is_js_space;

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

/// Global property written to `window` for status-page HTML bootstrap
/// (`STATUS_PAGE_BOOTSTRAP_GLOBAL`).
pub const STATUS_PAGE_BOOTSTRAP_GLOBAL: &str = "__ONEUPTIME_STATUS_PAGE__";

/// Escapes serialized JSON so it can be embedded safely inside an HTML `<script>` element
/// (`Common/Utils/InlineScriptJson.ts`): each `<`, `>`, `&`, U+2028, and U+2029 becomes its
/// `\u` escape, preserving identical JSON and JavaScript semantics.
pub fn inline_script_json_str(json: &str) -> String {
    let mut escaped = String::with_capacity(json.len());
    for c in json.chars() {
        if matches!(c, '<' | '>' | '&' | '\u{2028}' | '\u{2029}') {
            escaped.push_str(&format!("\\u{:04x}", u32::from(c)));
        } else {
            escaped.push(c);
        }
    }
    escaped
}

/// `value` as JSON that a page's HTML can carry inside a `<script>` element
/// (`Common/Utils/InlineScriptJson.ts`).
pub fn inline_script_json(value: &serde_json::Value) -> String {
    inline_script_json_str(&value.to_string())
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
        inline_script_json_str(&serde_json::to_string(self).unwrap_or_default())
    }

    /// Renders the canonical `<script>window.__ONEUPTIME_STATUS_PAGE__ = ...;</script>` tag
    /// injected into status-page HTML documents.
    pub fn inline_script_tag(&self) -> String {
        format!(
            "<script>window.{STATUS_PAGE_BOOTSTRAP_GLOBAL} = {};</script>",
            self.script_json()
        )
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
    let mut bytes = after.bytes();
    let end = bytes.position(|byte| byte != b'#' && !byte.is_ascii_alphanumeric())?;
    let (body, rest) = after.split_at(end);
    if !rest.starts_with(';') {
        return None;
    }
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
    let mut names = lowered.match_indices("on").filter(|(at, _)| {
        let before = lowered[..*at].chars().next_back();
        before.is_some_and(|c| is_js_space(c) || matches!(c, '"' | '\'' | '/'))
    });
    names.any(|(at, _)| {
        let after = &lowered[at + 2..];
        let letters = after.bytes().take_while(u8::is_ascii_lowercase).count();
        letters > 0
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

// ============================================================================
// Stylesheet Class Reader & Tailwind Runtime Decision
// (FrontendTailwindStylesheet.ts & Frontend/Utils/StatusPage.ts)
// ============================================================================

/// Byte offset just past the closing quote of a CSS string starting at `start`.
fn css_end_of_string(text: &str, start: usize) -> usize {
    let mut chars = text[start..].chars();
    let Some(quote) = chars.next() else {
        return text.len();
    };
    let mut index = start + quote.len_utf8();
    while index < text.len() {
        let Some(ch) = text[index..].chars().next() else {
            break;
        };
        if ch == '\\' {
            index += 1;
            if let Some(escaped) = text[index..].chars().next() {
                index += escaped.len_utf8();
            }
            continue;
        }
        index += ch.len_utf8();
        if ch == quote {
            return index;
        }
    }
    text.len()
}

/// Decodes one CSS escape starting at `start` (a backslash), returning `(decoded_char, byte_len)`.
fn read_css_escape(text: &str, start: usize) -> (char, usize) {
    let after = &text[start + 1..];
    let hex_len = after
        .bytes()
        .take(6)
        .take_while(u8::is_ascii_hexdigit)
        .count();

    if hex_len > 0 {
        let cp = u32::from_str_radix(&after[..hex_len], 16).ok();
        let mut total = 1 + hex_len;
        if matches!(
            text.as_bytes().get(start + total),
            Some(b' ' | b'\t' | b'\n' | b'\r' | 0x0C)
        ) {
            total += 1;
        }
        let decoded = cp
            .filter(|&v| v > 0 && v <= 0x10_FFFF && !(0xD800..=0xDFFF).contains(&v))
            .and_then(char::from_u32)
            .unwrap_or('\u{FFFD}');
        return (decoded, total);
    }

    let Some(escaped) = after.chars().next() else {
        return ('\u{FFFD}', 1);
    };
    (escaped, 1 + escaped.len_utf8())
}

fn is_css_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Matches `/^@(-[a-z]+-)?keyframes\b/i`.
fn is_keyframes_at_rule(opened: &str) -> bool {
    let Some(rest) = opened.strip_prefix('@') else {
        return false;
    };
    let rest = if let Some(after_dash) = rest.strip_prefix('-') {
        let prefix_len = after_dash
            .bytes()
            .take_while(u8::is_ascii_alphabetic)
            .count();
        if prefix_len > 0 && after_dash.as_bytes().get(prefix_len) == Some(&b'-') {
            &after_dash[prefix_len + 1..]
        } else {
            return false;
        }
    } else {
        rest
    };
    let Some(after_kw) = rest.get(..9) else {
        return false;
    };
    after_kw.eq_ignore_ascii_case("keyframes")
        && !rest.as_bytes().get(9).is_some_and(|b| is_css_word_byte(*b))
}

/// Matches `/^@font-face\b/i`.
fn is_font_face_at_rule(opened: &str) -> bool {
    let Some(rest) = opened.strip_prefix('@') else {
        return false;
    };
    let Some(prefix) = rest.get(..9) else {
        return false;
    };
    prefix.eq_ignore_ascii_case("font-face")
        && !rest.as_bytes().get(9).is_some_and(|b| is_css_word_byte(*b))
}

/// Extracts every CSS class name referenced in a selector list (`addSelectorClasses`).
fn add_selector_classes(selector: &str, classes: &mut HashSet<String>) {
    let mut index = 0;
    while index < selector.len() {
        let Some(ch) = selector[index..].chars().next() else {
            break;
        };
        if ch == '\\' {
            index += read_css_escape(selector, index).1;
            continue;
        }
        if ch == '"' || ch == '\'' {
            index = css_end_of_string(selector, index);
            continue;
        }
        if ch == '[' {
            index += 1;
            while index < selector.len() {
                let Some(inner) = selector[index..].chars().next() else {
                    break;
                };
                if inner == ']' {
                    index += 1;
                    break;
                }
                if inner == '\\' {
                    index += read_css_escape(selector, index).1;
                } else if inner == '"' || inner == '\'' {
                    index = css_end_of_string(selector, index);
                } else {
                    index += inner.len_utf8();
                }
            }
            continue;
        }
        if ch != '.' {
            index += ch.len_utf8();
            continue;
        }

        index += 1;
        // Numeric decimals like `.5` are never CSS class identifiers (CSS requires
        // leading digits in class names to be escaped, e.g. `.\32xl\:p-4`).
        if selector
            .as_bytes()
            .get(index)
            .is_some_and(u8::is_ascii_digit)
        {
            continue;
        }

        let mut name = String::new();
        while index < selector.len() {
            let Some(next) = selector[index..].chars().next() else {
                break;
            };
            if next == '\\' {
                let (decoded, len) = read_css_escape(selector, index);
                name.push(decoded);
                index += len;
                continue;
            }
            if next.is_ascii_alphanumeric() || next == '_' || next == '-' || (next as u32) >= 0x80 {
                name.push(next);
                index += next.len_utf8();
                continue;
            }
            break;
        }
        if !name.is_empty() {
            classes.insert(name);
        }
    }
}

/// Reads every CSS class named by selectors in a compiled stylesheet (`readStylesheetClasses`).
///
/// Skips comments, strings, attribute selectors `[...]`, declarations, `@keyframes` /
/// `@-webkit-keyframes` / `@font-face` blocks, and numeric decimals like `.5`, while
/// descending into nested `@media` / `@layer` / `@supports` blocks and decoding CSS hex
/// and literal escapes (e.g. `.\32xl\:p-4` -> `2xl:p-4`, `.bg-\[\#123\]` -> `bg-[#123]`).
pub fn read_stylesheet_classes(css: &str) -> HashSet<String> {
    let mut classes = HashSet::new();
    let mut prelude = String::new();
    let mut depth: usize = 0;
    let mut skip_block_depth: Option<usize> = None;
    let mut index: usize = 0;

    while index < css.len() {
        let Some(ch) = css[index..].chars().next() else {
            break;
        };

        if ch == '/' && css.as_bytes().get(index + 1) == Some(&b'*') {
            index = match css[index + 2..].find("*/") {
                Some(rel) => index + 2 + rel + 2,
                None => css.len(),
            };
            continue;
        }

        if ch == '\\' {
            prelude.push('\\');
            index += 1;
            if let Some(escaped) = css[index..].chars().next() {
                prelude.push(escaped);
                index += escaped.len_utf8();
            }
            continue;
        }

        if ch == '"' || ch == '\'' {
            let end = css_end_of_string(css, index);
            prelude.push_str(&css[index..end]);
            index = end;
            continue;
        }

        if ch == '{' {
            let opened = prelude.trim();
            if opened.starts_with('@') {
                if skip_block_depth.is_none()
                    && (is_keyframes_at_rule(opened) || is_font_face_at_rule(opened))
                {
                    skip_block_depth = Some(depth);
                }
            } else if skip_block_depth.is_none() {
                add_selector_classes(opened, &mut classes);
            }
            depth += 1;
            prelude.clear();
            index += 1;
            continue;
        }

        if ch == '}' {
            depth = depth.saturating_sub(1);
            if skip_block_depth.is_some_and(|sd| depth <= sd) {
                skip_block_depth = None;
            }
            prelude.clear();
            index += 1;
            continue;
        }

        if ch == ';' {
            prelude.clear();
            index += 1;
            continue;
        }

        prelude.push(ch);
        index += ch.len_utf8();
    }

    classes
}

/// Finds the single compiled Tailwind stylesheet (`tailwind-<12 HEX>.css`) inside `dist_dir`
/// and parses all class names styled by its selectors. Returns `None` if zero or multiple
/// stylesheets exist or the file cannot be read.
pub fn read_frontend_tailwind_classes(dist_dir: &Path) -> Option<HashSet<String>> {
    let entries = std::fs::read_dir(dist_dir).ok()?;
    let matches: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .filter(|name| is_tailwind_stylesheet_file_name(name))
        .collect();
    let [only] = matches.as_slice() else {
        return None;
    };
    let css = std::fs::read_to_string(dist_dir.join(only)).ok()?;
    Some(read_stylesheet_classes(&css))
}

/// Whether `stylesheet_classes` holds every class listed in `custom_code_classes`
/// (`stylesheetHoldsCustomCodeClasses`). Returns `false` when either is unknown (`None`).
pub fn stylesheet_holds_custom_code_classes(
    custom_code_classes: Option<&[String]>,
    stylesheet_classes: Option<&HashSet<String>>,
) -> bool {
    let (Some(custom), Some(sheet)) = (custom_code_classes, stylesheet_classes) else {
        return false;
    };
    custom.iter().all(|class_name| sheet.contains(class_name))
}

/// Decides whether a status page HTML response must load Tailwind's browser runtime
/// in place of the precompiled stylesheet (`statusPageLoadsTailwindRuntime`, `StatusPage.ts:281-322`):
///
/// 1. Preview paths and missing/archived/blocked pages never load the runtime (`false`).
/// 2. Lookup failures (`None`) load the runtime on a non-primary custom domain only.
/// 3. Pages without custom header/footer HTML or custom JavaScript never load the runtime (`false`).
/// 4. Pages whose `custom_code_classes` are all present in `stylesheet_classes` link the
///    compiled stylesheet alone (`false`).
/// 5. Otherwise, loads the runtime only when customizations are served on `raw_host` for
///    this status page (`can_serve_status_page_customizations`).
pub async fn status_page_loads_tailwind_runtime(
    resolver: &dyn FrontendDomainResolver,
    raw_host: Option<&str>,
    configured_host: &str,
    is_preview_path: bool,
    status_page_data: Option<&StatusPageDocumentMeta>,
    stylesheet_classes: Option<&HashSet<String>>,
) -> bool {
    if is_preview_path || status_page_data.is_some_and(|meta| meta.is_archived_or_missing) {
        return false;
    }

    let Some(meta) = status_page_data else {
        return raw_host
            .and_then(normalize_request_host)
            .is_some_and(|host| !is_primary_status_page_host(&host, configured_host));
    };

    if !meta.has_custom_code {
        return false;
    }

    if stylesheet_holds_custom_code_classes(meta.custom_code_classes.as_deref(), stylesheet_classes)
    {
        return false;
    }

    let Some(host) = raw_host else {
        return false;
    };
    let Some(normalized) = normalize_request_host(host) else {
        return false;
    };
    if is_primary_status_page_host(&normalized, configured_host) {
        return false;
    }
    resolver
        .can_serve_status_page_customizations(host, &meta.id)
        .await
}

#[cfg(test)]
mod coverage_tests {
    use super::*;
    use crate::spa::{InMemoryFrontendResolver, StatusPageDocumentMeta};

    #[tokio::test]
    async fn css_scanner_and_customization_guards_cover_edge_cases() {
        assert_eq!(css_end_of_string("", 0), 0);
        assert_eq!(css_end_of_string("\"abc\\\"", 0), 6);
        assert_eq!(css_end_of_string("'unterminated", 0), 13);

        assert!(!is_keyframes_at_rule("keyframes"));
        assert!(!is_keyframes_at_rule("@-bad"));
        assert!(!is_keyframes_at_rule("@kf"));
        assert!(is_keyframes_at_rule("@-webkit-keyframes fade"));
        assert!(!is_font_face_at_rule("font-face"));
        assert!(!is_font_face_at_rule("@ff"));
        assert!(is_font_face_at_rule("@font-face"));

        let classes = read_stylesheet_classes(
            r#"/* comment */ .ok { color: red; } @-webkit-keyframes spin { .ignored {} } @font-face { .ff-ignored {} } .a[data-x="\""] .b\:c { margin: 0; } .5 { display: none; } .unclosed-trail\"#,
        );
        assert!(classes.contains("ok"));
        assert!(classes.contains("a"));
        assert!(classes.contains("b:c"));
        assert!(!classes.contains("ignored"));
        assert!(!classes.contains("ff-ignored"));

        let resolver = InMemoryFrontendResolver::default();
        let mut meta = StatusPageDocumentMeta {
            id: "sp-1".to_string(),
            title: "Status".to_string(),
            description: "Desc".to_string(),
            has_custom_code: false,
            custom_code_classes: None,
            ..StatusPageDocumentMeta::default()
        };
        assert!(
            !status_page_loads_tailwind_runtime(
                &resolver,
                Some("status.example.test"),
                "oneuptime.com",
                false,
                Some(&meta),
                None,
            )
            .await
        );
        meta.has_custom_code = true;
        assert!(
            !status_page_loads_tailwind_runtime(
                &resolver,
                None,
                "oneuptime.com",
                false,
                Some(&meta),
                None,
            )
            .await
        );
        assert!(
            !status_page_loads_tailwind_runtime(
                &resolver,
                Some("   "),
                "oneuptime.com",
                false,
                Some(&meta),
                None,
            )
            .await
        );
        assert!(
            !status_page_loads_tailwind_runtime(
                &resolver,
                Some("oneuptime.com"),
                "oneuptime.com",
                false,
                Some(&meta),
                None,
            )
            .await
        );
    }
}
