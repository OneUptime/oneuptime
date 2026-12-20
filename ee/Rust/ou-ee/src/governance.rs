//! Enterprise governance modules: stealth branding settings & magic-byte image validation,
//! audit log recording & keyset-ordered export with settle lag & backoff, team compliance
//! cross-tenant isolation, session-length preview, help & support links, backup management,
//! custom notification channels, and admin instance health console (`#13755`).

use crate::caller::thrown;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use base64::engine::general_purpose::STANDARD as BASE64_STD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub use crate::backup_api::build_pg_backup_router;
pub use crate::pg_governance::*;

/// Maximum decoded byte size for branding logo / darkLogo (`512 KiB`).
pub const BRANDING_LOGO_MAX_BYTES: usize = 512 * 1024;

/// Maximum decoded byte size for branding favicon (`128 KiB`).
pub const BRANDING_FAVICON_MAX_BYTES: usize = 128 * 1024;

/// Audit log export settle lag (`60` seconds — never reads entries newer than 60s).
pub const AUDIT_LOG_EXPORT_SETTLE_SECS: i64 = 60;

/// Object-storage flush age threshold (`5` minutes).
pub const AUDIT_LOG_OBJECT_FLUSH_AGE_SECS: i64 = 300;

/// Admin alert threshold when an audit export has been failing continuously (`30` minutes).
pub const AUDIT_LOG_FAILING_ALERT_MINS: i64 = 30;

/// Admin alert horizon before oldest unsent entry reaches `retentionDate` (`24` hours).
pub const AUDIT_LOG_RETENTION_ALERT_HOURS: i64 = 24;

/// Strict sandbox CSP applied to every served branding image response.
pub const BRANDING_IMAGE_CSP: &str =
    "sandbox; script-src 'none'; object-src 'none'; frame-ancestors 'none'";

/// Governance error taxonomy.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum GovernanceError {
    /// Image data URL is malformed, oversized, unsupported, or fails SVG XSS checks.
    #[error("invalid branding image: {0}")]
    InvalidImage(String),
}

// ============================================================================
// Stealth Branding Image Magic-Byte Sniffer & SVG Sanitizer
// ============================================================================

/// Supported branding image formats detected strictly by magic bytes (declared MIME ignored!).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SniffedImageKind {
    /// PNG (`\x89PNG\r\n\x1a\n`).
    Png,
    /// JPEG (`\xFF\xD8\xFF`).
    Jpeg,
    /// GIF (`GIF87a` / `GIF89a`).
    Gif,
    /// WebP (`RIFF....WEBP`).
    Webp,
    /// SVG (text starting with `<` that has an `<svg` element, sanitized).
    Svg,
    /// ICO (`\x00\x00\x01\x00` and a non-zero image count, favicon only).
    Ico,
}

impl SniffedImageKind {
    /// Canonical MIME type emitted on responses and re-encoded data URLs.
    pub fn mime_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
            Self::Svg => "image/svg+xml",
            Self::Ico => "image/x-icon",
        }
    }

    /// `Content-Disposition` value (`attachment` for SVG, `inline` for raster formats).
    pub fn content_disposition(self) -> &'static str {
        if self == Self::Svg {
            "attachment"
        } else {
            "inline"
        }
    }
}

/// Validated, re-encoded branding image ready for storage and serving.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedBrandingImage {
    /// Sniffed image kind.
    pub kind: SniffedImageKind,
    /// Raw decoded image bytes.
    pub bytes: Vec<u8>,
    /// Canonical re-encoded `data:<sniffed-mime>;base64,...` URL.
    pub canonical_data_url: String,
}

/// Sniffs image format strictly from magic bytes, ignoring any caller-declared MIME type.
pub fn sniff_image_magic(bytes: &[u8]) -> Option<SniffedImageKind> {
    if bytes.len() >= 8 && &bytes[..8] == b"\x89PNG\r\n\x1a\n" {
        return Some(SniffedImageKind::Png);
    }
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        return Some(SniffedImageKind::Jpeg);
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some(SniffedImageKind::Gif);
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(SniffedImageKind::Webp);
    }
    // An icon directory that names at least one image.
    if bytes.len() >= 6 && &bytes[..4] == b"\x00\x00\x01\x00" && bytes[4..6] != [0, 0] {
        return Some(SniffedImageKind::Ico);
    }
    is_svg_text(bytes).then_some(SniffedImageKind::Svg)
}

/// Whether `bytes` are an SVG as Node's `readSvgText` reads one: UTF-8, any
/// byte that is not replaced, that once the byte-order marks and whitespace
/// JavaScript's `trimStart` drops are gone starts with `<` and has an `<svg` in
/// it (a comment, a doctype or an XML declaration may come first).
fn is_svg_text(bytes: &[u8]) -> bool {
    let text = String::from_utf8_lossy(bytes);
    let trimmed =
        text.trim_start_matches(|c: char| c == '\u{feff}' || (c.is_whitespace() && c != '\u{85}'));
    trimmed.starts_with('<') && trimmed.to_lowercase().contains("<svg")
}

/// Rejects dangerous SVG constructs: `<script>`, `on*=` event handlers, `<foreignObject>`,
/// `javascript:` URIs, embedded HTML (`<html`, `<iframe`, `<object`, `<embed`), entity
/// declarations (`<!ENTITY`) and stylesheets pulled in by `<?xml-stylesheet`.
///
/// Read as Node's `isUnsafeSvg` reads it: as written, and with its character
/// references (`&#97;`, `&#x61;`) read as the characters they stand for, so
/// `href="jav&#x61;script:..."` is the `javascript:` link it is; a link without
/// the tabs and line breaks a URL parser drops; and an element by its name
/// after any namespace prefix, so `<svg:script>` is a script.
///
/// Deliberately stricter than Node's `isUnsafeSvg`, which it otherwise follows:
/// - a NUL refuses the SVG: XML allows none, and an SVG in UTF-16 (its markup
///   NUL-separated) would hide a `<script>` from a check that reads UTF-8;
/// - so do `<html`, `<body` and `data:text/html`, embedded HTML Node lets by;
/// - an event handler counts after any ASCII whitespace (a form feed too) and
///   at the very start, where Node looks only after a space, tab, CR, LF or `/`.
pub fn is_safe_svg(bytes: &[u8]) -> bool {
    if bytes.contains(&0) {
        return false;
    }
    let text = String::from_utf8_lossy(bytes);
    [
        text.to_lowercase(),
        decode_character_references(&text).to_lowercase(),
    ]
    .iter()
    .all(|lower| !has_active_content(lower))
}

/// What an SVG may not hold anywhere in its lower-cased text, read as a link
/// is read.
const FORBIDDEN_SVG_PARTS: [&str; 4] = [
    "javascript:",
    "data:text/html",
    // Entity expansion and external entities (`isUnsafeSvg`).
    "<!entity",
    // A stylesheet (CSS or XSLT) from anywhere (`isUnsafeSvg`).
    "<?xml-stylesheet",
];

/// The elements an SVG may not hold, by their name after any namespace
/// prefix; a name that starts with one counts.
const FORBIDDEN_SVG_ELEMENTS: [&str; 7] = [
    "script",
    "foreignobject",
    "iframe",
    "object",
    "embed",
    "html",
    "body",
];

/// Whether `lower`, an SVG's text in lower case, holds anything that does
/// more than draw.
fn has_active_content(lower: &str) -> bool {
    // As a URL parser reads a link: it drops tabs and line breaks wherever
    // they are.
    let as_link: String = lower
        .chars()
        .filter(|c| !matches!(c, '\t' | '\n' | '\r'))
        .collect();
    FORBIDDEN_SVG_PARTS
        .iter()
        .any(|part| as_link.contains(part))
        || has_forbidden_element(lower)
        || has_event_handler(lower)
}

/// Whether `lower` has an element that is one of [`FORBIDDEN_SVG_ELEMENTS`],
/// whatever its namespace prefix: `<svg:script>`, with the prefix bound to
/// SVG's namespace, is as much a script element as `<script>`. Each
/// character is read once.
fn has_forbidden_element(lower: &str) -> bool {
    let mut rest = lower;
    while let Some(at) = rest.find('<') {
        let after = &rest[at + 1..];
        let end = after
            .find([' ', '\t', '\n', '\r', '/', '>', '<'])
            .unwrap_or(after.len());
        let name = &after[..end];
        let local_name = name.rsplit_once(':').map_or(name, |(_, local)| local);
        if FORBIDDEN_SVG_ELEMENTS
            .iter()
            .any(|element| local_name.starts_with(element))
        {
            return true;
        }
        rest = &after[end..];
    }
    false
}

/// Whether `lower` has an inline DOM event handler attribute (`on*=`).
fn has_event_handler(lower: &str) -> bool {
    let bytes_lc = lower.as_bytes();
    for i in 0..bytes_lc.len().saturating_sub(3) {
        if bytes_lc[i] == b'o'
            && bytes_lc[i + 1] == b'n'
            && (i == 0 || bytes_lc[i - 1].is_ascii_whitespace() || bytes_lc[i - 1] == b'/')
        {
            let mut j = i + 2;
            while j < bytes_lc.len() && bytes_lc[j].is_ascii_alphabetic() {
                j += 1;
            }
            if j > i + 2 {
                while j < bytes_lc.len() && bytes_lc[j].is_ascii_whitespace() {
                    j += 1;
                }
                if bytes_lc.get(j) == Some(&b'=') {
                    return true;
                }
            }
        }
    }
    false
}

/// One past the largest Unicode code point.
const CODE_POINT_LIMIT: u32 = 0x11_0000;

/// `text` with its character references, decimal (`&#97;`) and hexadecimal
/// (`&#x61;`), read as the characters they stand for, as an SVG's parser
/// reads them in a value. The `;` that ends one may be left out, as HTML
/// reads them; a reference to no Unicode scalar value (past U+10FFFF, or a
/// surrogate) is left as written.
fn decode_character_references(text: &str) -> String {
    let mut decoded = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("&#") {
        decoded.push_str(&rest[..at]);
        let after = &rest[at + 2..];
        let (radix, digits) = match after.strip_prefix(['x', 'X']) {
            Some(hex) => (16, hex),
            None => (10, after),
        };
        let length = digits
            .find(|c: char| !c.is_digit(radix))
            .unwrap_or(digits.len());
        let code_point = digits[..length]
            .chars()
            .filter_map(|c| c.to_digit(radix))
            .fold(0_u32, |value, digit| {
                (value * radix + digit).min(CODE_POINT_LIMIT)
            });
        match char::from_u32(code_point).filter(|_| length > 0) {
            Some(character) => {
                decoded.push(character);
                let tail = &digits[length..];
                rest = tail.strip_prefix(';').unwrap_or(tail);
            }
            None => {
                decoded.push_str("&#");
                rest = after;
            }
        }
    }
    decoded.push_str(rest);
    decoded
}

/// Decodes and validates a `data:` image URL for logo/darkLogo (`allow_ico = false`, `<= 512 KiB`)
/// or favicon (`allow_ico = true`, `<= 128 KiB`).
pub fn validate_branding_image_data_url(
    data_url: &str,
    allow_ico: bool,
) -> Result<ValidatedBrandingImage, GovernanceError> {
    let trimmed = data_url.trim();
    let Some(rest) = trimmed.strip_prefix("data:") else {
        return Err(GovernanceError::InvalidImage(
            "expected data: URL".to_string(),
        ));
    };
    let Some((meta, b64_payload)) = rest.split_once(',') else {
        return Err(GovernanceError::InvalidImage(
            "missing data URL comma separator".to_string(),
        ));
    };
    if !meta.to_ascii_lowercase().ends_with(";base64") {
        return Err(GovernanceError::InvalidImage(
            "data URL must be base64-encoded".to_string(),
        ));
    }
    let clean_b64: String = b64_payload.chars().filter(|c| !c.is_whitespace()).collect();
    let decoded = BASE64_STD
        .decode(clean_b64.as_bytes())
        .map_err(|e| GovernanceError::InvalidImage(format!("base64 decode error: {e}")))?;

    let max_bytes = if allow_ico {
        BRANDING_FAVICON_MAX_BYTES
    } else {
        BRANDING_LOGO_MAX_BYTES
    };
    if decoded.is_empty() || decoded.len() > max_bytes {
        return Err(GovernanceError::InvalidImage(format!(
            "image size {} out of bounds (1..={max_bytes})",
            decoded.len()
        )));
    }

    let kind = sniff_image_magic(&decoded).ok_or_else(|| {
        GovernanceError::InvalidImage("unrecognized image magic bytes".to_string())
    })?;
    if kind == SniffedImageKind::Ico && !allow_ico {
        return Err(GovernanceError::InvalidImage(
            "ICO format is only permitted for favicon".to_string(),
        ));
    }
    if kind == SniffedImageKind::Svg && !is_safe_svg(&decoded) {
        return Err(GovernanceError::InvalidImage(
            "SVG contains forbidden active content".to_string(),
        ));
    }

    let canonical_data_url = format!(
        "data:{};base64,{}",
        kind.mime_type(),
        BASE64_STD.encode(&decoded)
    );
    Ok(ValidatedBrandingImage {
        kind,
        bytes: decoded,
        canonical_data_url,
    })
}

/// Stored installation branding settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BrandingSettings {
    /// Custom installation product name.
    pub product_name: Option<String>,
    /// Optional custom website URL (`GlobalConfig.brandingWebsiteUrl`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub website_url: Option<String>,
    /// Stored validated light logo (`data:` URL).
    pub logo_data_url: Option<String>,
    /// Stored validated dark logo (`data:` URL).
    pub dark_logo_data_url: Option<String>,
    /// Stored validated favicon (`data:` URL).
    pub favicon_data_url: Option<String>,
    /// Timestamp when branding settings last changed (`GlobalConfig.brandingUpdatedAt`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
}

pub(crate) fn stealth_not_found() -> Response {
    (StatusCode::NOT_FOUND, "Not Found").into_response()
}

/// Standard HTTP 402 Payment Required refusal with Node's Enterprise license message
/// (`EnterpriseEdition.assertFeatureAvailable`, `#14478`).
pub(crate) fn license_required_response() -> Response {
    thrown(
        StatusCode::PAYMENT_REQUIRED,
        ou_app::licensing::LICENSE_REQUIRED_MESSAGE,
    )
}

/// As much of a refused value as Node's messages repeat (`refusedValue`): its first 80
/// UTF-16 units and "…", never half a character; a shorter value whole.
pub(crate) fn refused_value(value: &str) -> String {
    const MAX_REFUSED_VALUE_LENGTH: usize = 80;
    if value.encode_utf16().count() <= MAX_REFUSED_VALUE_LENGTH {
        return value.to_string();
    }
    let mut used = 0;
    let kept: String = value
        .chars()
        .take_while(|c| {
            used += c.len_utf16();
            used <= MAX_REFUSED_VALUE_LENGTH
        })
        .collect();
    format!("{kept}…")
}

/// `HelpAndSupportAPI`: the links route is a person's, never an API key's.
pub(crate) const HELP_LINKS_NEED_A_PERSON: &str =
    "Sign in to OneUptime as yourself to see where to get help.";

#[cfg(test)]
mod tests {
    use super::*;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn sniff_image_magic_and_mime_and_disposition() {
        let png = b"\x89PNG\r\n\x1a\nxxxx";
        let jpeg = b"\xFF\xD8\xFF\xE0";
        let gif = b"GIF89a\x01\x00";
        let webp = b"RIFF\x00\x00\x00\x00WEBP";
        let ico = b"\x00\x00\x01\x00\x01\x00";
        let svg = b"\xEF\xBB\xBF <svg xmlns=\"http://www.w3.org/2000/svg\"></svg>";

        let cases = [
            (&png[..], SniffedImageKind::Png, "image/png", "inline"),
            (&jpeg[..], SniffedImageKind::Jpeg, "image/jpeg", "inline"),
            (&gif[..], SniffedImageKind::Gif, "image/gif", "inline"),
            (&webp[..], SniffedImageKind::Webp, "image/webp", "inline"),
            (&ico[..], SniffedImageKind::Ico, "image/x-icon", "inline"),
            (
                &svg[..],
                SniffedImageKind::Svg,
                "image/svg+xml",
                "attachment",
            ),
        ];
        for (bytes, expected, mime, disp) in cases {
            assert_eq!(sniff_image_magic(bytes), Some(expected));
            assert_eq!(expected.mime_type(), mime);
            assert_eq!(expected.content_disposition(), disp);
        }
        assert_eq!(sniff_image_magic(b"not an image"), None);
    }

    #[test]
    fn is_safe_svg_blocks_active_content_and_encoded_refs() {
        assert!(is_safe_svg(
            br#"<svg xmlns="http://www.w3.org/2000/svg"><circle r="5"/></svg>"#
        ));
        // NUL byte rejected.
        assert!(!is_safe_svg(b"<svg>\0</svg>"));
        // Forbidden elements including namespaced.
        assert!(!is_safe_svg(
            b"<svg><svg:script>alert(1)</svg:script></svg>"
        ));
        // Inline event handler.
        assert!(!is_safe_svg(b"<svg onload =\"alert(1)\"></svg>"));
        // Decoded numeric character references + tab/newline inside javascript: URI.
        assert!(!is_safe_svg(
            b"<svg><a href=\"jav&#x61;\t&#115;cript:alert(1)\"/></svg>"
        ));
        // Malformed character reference, bare "on", and ordinary "on..." prose are allowed.
        assert!(is_safe_svg(
            b"<svg><text>&#zz;&#x; on once upon a time</text></svg>"
        ));
    }

    #[test]
    fn validate_branding_image_data_url_enforces_format_size_and_safety() -> TestResult {
        assert!(validate_branding_image_data_url("https://example.com/a.png", false).is_err());
        assert!(validate_branding_image_data_url("data:image/png;base64", false).is_err());
        assert!(validate_branding_image_data_url("data:image/png,abc", false).is_err());
        assert!(validate_branding_image_data_url("data:image/png;base64,!!!", false).is_err());
        assert!(validate_branding_image_data_url("data:image/png;base64,", false).is_err());

        let unknown = format!("data:image/png;base64,{}", BASE64_STD.encode(b"plain text"));
        assert!(validate_branding_image_data_url(&unknown, false).is_err());

        let ico_url = format!(
            "data:image/x-icon;base64,{}",
            BASE64_STD.encode(b"\x00\x00\x01\x00\x01\x00")
        );
        assert!(validate_branding_image_data_url(&ico_url, false).is_err());
        let ok_ico = validate_branding_image_data_url(&ico_url, true)?;
        assert_eq!(ok_ico.kind, SniffedImageKind::Ico);

        let unsafe_svg = format!(
            "data:image/svg+xml;base64,{}",
            BASE64_STD.encode(b"<svg><script>alert(1)</script></svg>")
        );
        assert!(validate_branding_image_data_url(&unsafe_svg, false).is_err());

        let safe_svg = format!(
            "data:text/plain;base64,{}",
            BASE64_STD.encode(b"<svg><rect width=\"1\" height=\"1\"/></svg>")
        );
        let ok_svg = validate_branding_image_data_url(&safe_svg, false)?;
        assert_eq!(ok_svg.kind, SniffedImageKind::Svg);
        assert!(ok_svg
            .canonical_data_url
            .starts_with("data:image/svg+xml;base64,"));
        Ok(())
    }

    #[test]
    fn refused_value_truncates_at_80_utf16_units_without_splitting_surrogates() {
        assert_eq!(refused_value("short"), "short");
        // 79 ASCII chars + 1 emoji (2 UTF-16 units) = 81 UTF-16 units -> keeps 79 + ellipsis.
        let mut long = "a".repeat(79);
        long.push('😀');
        let truncated = refused_value(&long);
        assert_eq!(truncated, format!("{}…", "a".repeat(79)));
    }
}
