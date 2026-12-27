//! Linear-time (`O(n)`, zero backtracking regexes) Markdown guards:
//! `OverLongText`, `SlowMarkdown`, `Base64Data`, `InlineImageDataUri`,
//! `ChatInlineImages`, `MarkdownImageSize`, and `MarkdownVideo`.

pub(super) use crate::escape::escape_markdown_inline;
pub(super) use serde::{Deserialize, Serialize};

mod chat_media;
mod markdown_data_urls;
mod over_long_text;
mod slow_markdown;

pub use chat_media::*;
pub use markdown_data_urls::*;
pub use over_long_text::*;
pub use slow_markdown::*;

// ============================================================================
// 1. InlineImageDataUri & Base64Data
// ============================================================================

/// Minimum base64 run length after `;base64,` that [`hold_back_base64_data`] holds back.
pub const HELD_BASE64_MIN_LENGTH: usize = 1_024;

/// Strictly allowlisted raster image MIME types for inline `data:` URIs.
/// SVG and all non-raster types are rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum InlineImageMimeType {
    /// `image/png`
    Png,
    /// `image/jpeg`
    Jpeg,
    /// `image/gif`
    Gif,
    /// `image/webp`
    Webp,
}

impl InlineImageMimeType {
    /// Canonical MIME string (`image/png`, `image/jpeg`, `image/gif`, `image/webp`).
    pub const fn as_mime_str(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Gif => "image/gif",
            Self::Webp => "image/webp",
        }
    }

    /// Standard file extension without leading dot (`png`, `jpg`, `gif`, `webp`).
    pub const fn file_extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Jpeg => "jpg",
            Self::Gif => "gif",
            Self::Webp => "webp",
        }
    }
}

/// Validated inline raster image parsed from a `data:` URI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InlineImageDataUri {
    /// Magic-byte detected MIME type (overrides claimed URI media type).
    pub mime_type: InlineImageMimeType,
    /// Standard extension for `mime_type` without leading dot.
    pub file_extension: &'static str,
    /// Validated standard-alphabet base64 payload.
    pub base64: String,
    /// Exact decoded byte length.
    pub byte_length: usize,
    /// Canonical re-emitted URI: `data:<detected_mime>;base64,<base64>`.
    pub data_uri: String,
}

/// Returns `true` if `b` belongs to the standard base64 alphabet (`A-Z`, `a-z`, `0-9`, `+`, `/`).
#[inline]
pub const fn is_base64_byte(b: u8) -> bool {
    matches!(b, b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'+' | b'/')
}

#[inline]
fn base64_val(b: u8) -> Option<u32> {
    match b {
        b'A'..=b'Z' => Some(u32::from(b - b'A')),
        b'a'..=b'z' => Some(u32::from(b - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(b - b'0') + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn is_valid_standard_base64(base64: &str) -> bool {
    let bytes = base64.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(4) {
        return false;
    }
    let mut end = bytes.len();
    let mut pad = 0;
    // At least two characters are left: the length is a multiple of four
    // that is not zero, and at most two "=" are taken off its end.
    while pad < 2 && bytes[end - 1] == b'=' {
        end -= 1;
        pad += 1;
    }
    bytes[..end].iter().all(|&b| is_base64_byte(b))
}

/// Decodes up to `max_bytes` bytes from the start of `base64`, stopping at the
/// first `=`; `None` when a character before that is out of the alphabet.
fn decode_leading_bytes(base64: &[u8], max_bytes: usize) -> Option<Vec<u8>> {
    let mut out = Vec::with_capacity(max_bytes);
    let mut bits: u32 = 0;
    let mut bit_count: u32 = 0;

    for &b in base64 {
        if out.len() >= max_bytes || b == b'=' {
            break;
        }
        bits = (bits << 6) | base64_val(b)?;
        bit_count += 6;
        if bit_count >= 8 {
            bit_count -= 8;
            out.push(((bits >> bit_count) & 0xff) as u8);
            bits &= (1u32 << bit_count) - 1;
        }
    }
    Some(out)
}

/// Sniffs magic bytes on the first `<= 12` decoded image bytes.
pub fn sniff_raster_image_magic(bytes: &[u8]) -> Option<InlineImageMimeType> {
    if bytes.len() >= 8 && bytes[..8] == [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a] {
        return Some(InlineImageMimeType::Png);
    }
    if bytes.len() >= 3 && bytes[..3] == [0xff, 0xd8, 0xff] {
        return Some(InlineImageMimeType::Jpeg);
    }
    if bytes.len() >= 6 && (&bytes[..6] == b"GIF87a" || &bytes[..6] == b"GIF89a") {
        return Some(InlineImageMimeType::Gif);
    }
    if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        return Some(InlineImageMimeType::Webp);
    }
    None
}

/// Detects the raster image type from the first 16 base64 characters in `O(1)` time.
pub fn get_inline_image_type_of_base64(base64: &str) -> Option<InlineImageMimeType> {
    // Sixteen characters decode to the twelve bytes the signatures need; one
    // out of the alphabet before any "=" makes it no image.
    let leading = &base64.as_bytes()[..base64.len().min(16)];
    sniff_raster_image_magic(&decode_leading_bytes(leading, 12)?)
}

fn match_inline_image_prefix(url: &str) -> Option<usize> {
    const PREFIXES: &[&[u8]] = &[
        b"data:image/png;base64,",
        b"data:image/jpeg;base64,",
        b"data:image/jpg;base64,",
        b"data:image/gif;base64,",
        b"data:image/webp;base64,",
    ];
    let bytes = url.as_bytes();
    for &p in PREFIXES {
        if bytes.len() >= p.len() && bytes[..p.len()].eq_ignore_ascii_case(p) {
            return Some(p.len());
        }
    }
    None
}

/// Returns `true` when `prefix` is an exact allowed inline raster image `data:` prefix.
#[cfg(any(test, feature = "testkit"))]
pub fn is_inline_image_data_uri_prefix(prefix: &str) -> bool {
    match_inline_image_prefix(prefix).is_some_and(|len| len == prefix.len())
}

/// Validates and parses an inline raster image `data:` URI:
/// - Strict allowlist: `image/png`, `image/jpeg` (`image/jpg`), `image/gif`, `image/webp`.
/// - Magic-byte sniffing on the first 12 decoded bytes overrides the claimed MIME type.
/// - SVG, HTML, invalid base64, extra parameters, and spoofed bytes return `None`.
/// - Canonical re-emission: `data:<detected_mime>;base64,<base64>`.
pub fn parse_inline_image_data_uri(url: &str) -> Option<InlineImageDataUri> {
    let prefix_len = match_inline_image_prefix(url)?;
    let base64 = &url[prefix_len..];
    if !is_valid_standard_base64(base64) {
        return None;
    }
    // Valid base64 decodes: no character is out of the alphabet.
    let decoded_head = decode_leading_bytes(base64.as_bytes(), 12).unwrap_or_default();
    let mime_type = sniff_raster_image_magic(&decoded_head)?;
    let padding = if base64.ends_with("==") {
        2
    } else if base64.ends_with('=') {
        1
    } else {
        0
    };
    let byte_length = (base64.len() / 4) * 3 - padding;
    let data_uri = format!("data:{};base64,{base64}", mime_type.as_mime_str());
    Some(InlineImageDataUri {
        mime_type,
        file_extension: mime_type.file_extension(),
        base64: base64.to_owned(),
        byte_length,
        data_uri,
    })
}

/// Byte offsets of a base64 payload run immediately following `;base64,`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Base64Run {
    /// First byte right after `;base64,`.
    pub start: usize,
    /// Byte index immediately after the last standard base64 character (excluding `=`).
    pub end: usize,
}

/// Finds all standard-alphabet base64 runs after case-insensitive `;base64,`
/// whose length is at least `min_length`, in strictly linear time.
pub fn get_base64_runs(text: &str, min_length: usize) -> Vec<Base64Run> {
    const MARKER: &[u8] = b";base64,";
    let bytes = text.as_bytes();
    let mut runs = Vec::new();
    let mut i = 0usize;

    while i + MARKER.len() <= bytes.len() {
        let Some(rel) = text[i..].find(';') else {
            break;
        };
        let semi = i + rel;
        if semi + MARKER.len() > bytes.len() {
            break;
        }
        if !bytes[semi..semi + MARKER.len()].eq_ignore_ascii_case(MARKER) {
            i = semi + 1;
            continue;
        }
        let start = semi + MARKER.len();
        let mut end = start;
        while end < bytes.len() && is_base64_byte(bytes[end]) {
            end += 1;
        }
        if end - start >= min_length {
            runs.push(Base64Run { start, end });
        }
        i = end;
    }

    runs
}

/// Holds back every base64 run of at least [`HELD_BASE64_MIN_LENGTH`] characters
/// after `;base64,`, leaving the final 1 character in place so surrounding syntax
/// parses identically.
pub fn hold_back_base64_data<F>(text: &str, mut hold: F) -> String
where
    F: FnMut(&str) -> String,
{
    hold_back_base64_data_with(text, &mut hold)
}

fn hold_back_base64_data_with(text: &str, hold: &mut dyn FnMut(&str) -> String) -> String {
    if text.len() < HELD_BASE64_MIN_LENGTH {
        return text.to_owned();
    }
    let runs = get_base64_runs(text, HELD_BASE64_MIN_LENGTH);
    if runs.is_empty() {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len().min(64 * 1024));
    let mut copied_up_to = 0usize;
    for run in runs {
        // A held run has at least HELD_BASE64_MIN_LENGTH characters.
        let held_end = run.end - 1;
        out.push_str(&text[copied_up_to..run.start]);
        out.push_str(&hold(&text[run.start..held_end]));
        copied_up_to = held_end;
    }
    out.push_str(&text[copied_up_to..]);
    out
}

/// Floors `byte_idx` to a valid UTF-8 character boundary in `text`.
#[inline]
pub fn floor_char_boundary(text: &str, mut byte_idx: usize) -> usize {
    if byte_idx >= text.len() {
        return text.len();
    }
    while byte_idx > 0 && !text.is_char_boundary(byte_idx) {
        byte_idx -= 1;
    }
    byte_idx
}
