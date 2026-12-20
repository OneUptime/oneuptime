//! Linear-time (`O(n)`, zero backtracking regexes) Markdown guards:
//! `OverLongText`, `SlowMarkdown`, `Base64Data`, `InlineImageDataUri`,
//! `ChatInlineImages`, `MarkdownImageSize`, and `MarkdownVideo`.

pub(super) use crate::escape::escape_markdown_inline;
pub(super) use crate::fit::utf16_len;
pub(super) use serde::{Deserialize, Serialize};
pub(super) use std::collections::HashSet;

mod chat_media;

pub use chat_media::*;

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

// ============================================================================
// 2. OverLongText
// ============================================================================

// Every length below is in UTF-16 code units, as JavaScript counts a string's
// length and Node's OverLongText.ts measures: a line of CJK text is held back
// at the same length there and here.

/// Lines longer than this have their middle held back before parsing.
pub const OVER_LONG_LINE_LENGTH: usize = 65_536;
/// Number of characters kept at the start and end of an over-long line.
pub const OVER_LONG_LINE_KEPT_LENGTH: usize = 1_024;
/// Non-blank line runs longer than this have continuation line groups held back.
pub const OVER_LONG_RUN_LENGTH: usize = 65_536;
/// Minimum combined length of a continuation line group to hold back.
pub const OVER_LONG_GROUP_MIN_LENGTH: usize = OVER_LONG_LINE_KEPT_LENGTH;
/// Maximum nested open link labels tracked while scanning over-long line middles.
pub const MAX_OPEN_LABELS: usize = 1_024;
/// Maximum CommonMark link reference label length preserved across cuts.
pub const MAX_LABEL_LENGTH: usize = 999;

// The bytes read for labels before an over-long line's start cut can open no
// more labels than are tracked.
const _: () = assert!(OVER_LONG_LINE_KEPT_LENGTH <= MAX_OPEN_LABELS);

const CUT_SEARCH_LENGTH: usize = 64;

/// Quick `O(1)` length check for whether `text` could have anything held back:
/// a text holds at least as many bytes as UTF-16 code units.
#[inline]
pub const fn may_hold_back(text: &str) -> bool {
    text.len() > OVER_LONG_LINE_LENGTH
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

/// Cuts `text` to at most `max_utf16_units` UTF-16 code units (matching JS
/// `String.length` semantics across SMS/Telegram/Teams/WhatsApp), preferring
/// the last `\n` in the second half of the budget and never splitting a UTF-8
/// character or UTF-16 surrogate pair.
pub fn cut_to_length(text: &str, max_utf16_units: usize) -> &str {
    let mut units = 0usize;
    let mut cut_byte = 0usize;
    let mut fits = true;

    for (idx, ch) in text.char_indices() {
        let u = ch.len_utf16();
        if units + u > max_utf16_units {
            cut_byte = idx;
            fits = false;
            break;
        }
        units += u;
        cut_byte = idx + ch.len_utf8();
    }

    if fits {
        return text;
    }

    let prefix = &text[..cut_byte];
    // Node looks for the last line break at or before the cut
    // (`text.lastIndexOf("\n", maxLength)`): one right at the cut keeps
    // everything before it.
    if text[cut_byte..].starts_with('\n') {
        return prefix;
    }
    if let Some(nl) = prefix.rfind('\n') {
        if prefix[..nl].encode_utf16().count() > max_utf16_units / 2 {
            return &text[..nl];
        }
    }
    prefix
}

/// Returns `true` if `line` (without its trailing `\n`) only continues the
/// surrounding block without opening any block construct, code, table cell,
/// HTML, image, or hard line break.
pub fn is_continuation_line(line: &str) -> bool {
    let trimmed_cr = line.strip_suffix('\r').unwrap_or(line);
    let bytes = trimmed_cr.as_bytes();
    let mut first = 0usize;
    while first < bytes.len() && (bytes[first] == b' ' || bytes[first] == b'\t') {
        first += 1;
    }
    if first == bytes.len() {
        return false;
    }
    if matches!(
        bytes[first],
        b'#' | b'>' | b'-' | b'+' | b'*' | b'_' | b'=' | b'~' | b'`' | b'|' | b'<' | b'['
    ) {
        return false;
    }
    if bytes[first].is_ascii_digit() {
        let mut d = first;
        while d < bytes.len() && bytes[d].is_ascii_digit() {
            d += 1;
        }
        if matches!(bytes.get(d), Some(b'.' | b')')) {
            return false;
        }
    }
    for i in first..bytes.len() {
        let b = bytes[i];
        if matches!(b, b'`' | b'|' | b'<' | b'>') {
            return false;
        }
        if b == b'!' && bytes.get(i + 1) == Some(&b'[') {
            return false;
        }
    }
    let last = bytes[bytes.len() - 1];
    if last == b'\\' {
        return false;
    }
    if bytes.len() - first >= 2 && last == b' ' && bytes[bytes.len() - 2] == b' ' {
        return false;
    }
    true
}

/// Where JavaScript's index `units` UTF-16 code units after the byte offset
/// `from` falls in `text`: the byte offset of the character boundary there, or
/// of the surrogate pair (a character past U+FFFF) that index would part, and
/// the code units between that boundary and the index (0, or 1 inside a pair).
/// The end of `text` when it holds fewer units.
fn utf16_boundary_after(text: &str, from: usize, units: usize) -> (usize, usize) {
    let mut taken = 0usize;
    let found = text[from..].char_indices().find(|&(_, ch)| {
        taken += ch.len_utf16();
        taken > units
    });
    found.map_or((text.len(), 0), |(at, ch)| {
        (from + at, units + ch.len_utf16() - taken)
    })
}

/// Where JavaScript's index `units` (at least one) UTF-16 code units before
/// the byte offset `to` falls in `text`, as [`utf16_boundary_after`] reads it.
/// The start of `text` when it holds fewer units.
fn utf16_boundary_before(text: &str, to: usize, units: usize) -> (usize, usize) {
    let mut taken = 0usize;
    let found = text[..to].char_indices().rev().find(|&(_, ch)| {
        taken += ch.len_utf16();
        taken >= units
    });
    found.map_or((0, 0), |(at, _)| (at, taken - units))
}

/// Node's `getCut`: where to cut `line` near a UTF-16 code unit index - right
/// after the last space or tab in the `CUT_SEARCH_LENGTH` code units before it,
/// else at it, or before the surrogate pair it would part. `(at, short)` is
/// where the index falls ([`utf16_boundary_after`]).
fn word_cut(line: &str, (at, short): (usize, usize)) -> usize {
    let mut back = short;
    for (start, ch) in line[..at].char_indices().rev() {
        back += ch.len_utf16();
        if back > CUT_SEARCH_LENGTH {
            break;
        }
        if ch == ' ' || ch == '\t' {
            return start + 1;
        }
    }
    at
}

/// Holds back the middle of an over-long line (longer than `OVER_LONG_LINE_LENGTH`),
/// preserving its first/last `OVER_LONG_LINE_KEPT_LENGTH` code units and splitting
/// cleanly around inline links `[text](url "title")` and autolinks `<url>`
/// crossing the start/end cut boundaries (bounded by `MAX_OPEN_LABELS` and
/// `MAX_LABEL_LENGTH`). As in Node's `holdBackOverLongLines`, the line runs up
/// to its `\n`: a `\r` before it is part of the line and of its kept end.
fn hold_back_over_long_line(body: &str, hold: &mut dyn FnMut(&str) -> String) -> String {
    let mut start_cut = word_cut(
        body,
        utf16_boundary_after(body, 0, OVER_LONG_LINE_KEPT_LENGTH),
    );
    let mut end_cut = word_cut(
        body,
        utf16_boundary_before(body, body.len(), OVER_LONG_LINE_KEPT_LENGTH),
    );

    // Preserve a link `[text](url)` or reference `[label]` crossing start_cut if label <= MAX_LABEL_LENGTH.
    let bytes = body.as_bytes();
    let mut open_labels: Vec<usize> = Vec::new();
    let mut in_destination = false;
    let mut paren_depth = 0usize;
    let mut i = 0usize;

    while i < start_cut {
        let b = bytes[i];
        if b == b'\\' && i + 1 < body.len() {
            i += 2;
            continue;
        }
        if !in_destination {
            if b == b'[' {
                // At most OVER_LONG_LINE_KEPT_LENGTH code units are read before
                // the start cut, so no more than MAX_OPEN_LABELS labels are open.
                open_labels.push(i);
            } else if b == b']' {
                open_labels.pop();
                if bytes.get(i + 1) == Some(&b'(') {
                    in_destination = true;
                    paren_depth = 0;
                    i += 2;
                    continue;
                }
            }
        } else if b == b'(' {
            paren_depth += 1;
        } else if b == b')' {
            if paren_depth == 0 {
                in_destination = false;
            } else {
                paren_depth -= 1;
            }
        }
        i += 1;
    }

    let mut out = String::with_capacity(OVER_LONG_LINE_KEPT_LENGTH * 2 + 128);

    // If start_cut landed inside an inline link destination `](...`, hold back
    // the destination middle up to its closing `)` (or space before title), then
    // hold back the rest of the line middle.
    if in_destination {
        out.push_str(&body[..start_cut]);
        let mut cursor = start_cut;
        let mut dest_end = end_cut;
        while cursor < end_cut {
            let b = bytes[cursor];
            if b == b'\\' && cursor + 1 < end_cut {
                cursor += 2;
                continue;
            }
            if b == b'(' {
                paren_depth += 1;
            } else if b == b')' {
                if paren_depth == 0 {
                    dest_end = cursor;
                    break;
                }
                paren_depth -= 1;
            } else if b == b' ' || b == b'\t' {
                dest_end = cursor;
                break;
            }
            cursor += 1;
        }
        out.push_str(&hold(&body[start_cut..dest_end]));
        if dest_end < end_cut {
            // Keep delimiter (`)` or space) visible so the parser closes the link cleanly.
            let delim_end = (dest_end + 1).min(end_cut);
            out.push_str(&body[dest_end..delim_end]);
            if delim_end < end_cut {
                out.push_str(&hold(&body[delim_end..end_cut]));
            }
        }
        out.push_str(&body[end_cut..]);
        return out;
    }

    // If a short shortcut/collapsed reference label (`<= MAX_LABEL_LENGTH`) spans start_cut,
    // move start_cut forward past its `]` so the label stays intact.
    if let Some(&last_open) = open_labels.last() {
        if utf16_len(&body[last_open..start_cut]) <= MAX_LABEL_LENGTH {
            // Its `]` is at most MAX_LABEL_LENGTH + 1 code units after its `[`
            // (Node's `readLabelClose`), so label_end is past start_cut.
            let (label_end, _) = utf16_boundary_after(body, last_open + 1, MAX_LABEL_LENGTH + 1);
            if let Some(close_rel) = body[start_cut..label_end].find(']') {
                // Far before end_cut: the line is longer than OVER_LONG_LINE_LENGTH.
                start_cut = start_cut + close_rel + 1;
            }
        }
    }

    // If end_cut lands inside an inline link `](url)` that started in the middle,
    // look backward up to MAX_LABEL_LENGTH code units for its `[` so the link keeps
    // its brackets. Its `[` is still far past start_cut, which is near the start of
    // a line longer than OVER_LONG_LINE_LENGTH.
    if body[end_cut..].contains(')') {
        let (search_back_start, _) = utf16_boundary_before(body, end_cut, MAX_LABEL_LENGTH);
        if let Some(rel_mid) = body[search_back_start..end_cut].rfind("](") {
            let link_mid = search_back_start + rel_mid;
            let (label_search_start, _) = utf16_boundary_before(body, link_mid, MAX_LABEL_LENGTH);
            if let Some(rel_open) = body[label_search_start..link_mid].rfind('[') {
                let open_pos = label_search_start + rel_open;
                end_cut = if bytes[open_pos - 1] == b'!' {
                    open_pos - 1
                } else {
                    open_pos
                };
            }
        }
    }

    out.push_str(&body[..start_cut]);
    out.push_str(&hold(&body[start_cut..end_cut]));
    out.push_str(&body[end_cut..]);
    out
}

/// Holds back over-long lines (`> 65_536` UTF-16 code units) and long continuation-line
/// groups inside over-long non-blank runs (`> 65_536` code units), strictly in `O(n)` time.
pub fn hold_back_over_long_text<F>(text: &str, mut hold: F) -> String
where
    F: FnMut(&str) -> String,
{
    hold_back_over_long_text_with(text, &mut hold)
}

fn hold_back_over_long_text_with(text: &str, hold: &mut dyn FnMut(&str) -> String) -> String {
    if !may_hold_back(text) {
        return text.to_owned();
    }

    // Pass 1: over-long lines.
    let mut line_held = false;
    let mut pass1 = String::new();
    let mut cursor = 0usize;
    let bytes = text.as_bytes();

    while cursor <= bytes.len() {
        let line_end = text[cursor..]
            .find('\n')
            .map_or(bytes.len(), |rel| cursor + rel);
        let line = &text[cursor..line_end];
        if line.len() > OVER_LONG_LINE_LENGTH && utf16_len(line) > OVER_LONG_LINE_LENGTH {
            if !line_held {
                pass1.reserve(text.len().min(128 * 1024));
                pass1.push_str(&text[..cursor]);
                line_held = true;
            }
            pass1.push_str(&hold_back_over_long_line(line, hold));
            if line_end < bytes.len() {
                pass1.push('\n');
            }
        } else if line_held {
            pass1.push_str(line);
            if line_end < bytes.len() {
                pass1.push('\n');
            }
        }
        if line_end == bytes.len() {
            break;
        }
        cursor = line_end + 1;
    }

    let source: &str = if line_held { &pass1 } else { text };
    if source.len() <= OVER_LONG_RUN_LENGTH {
        return source.to_owned();
    }

    // Pass 2: over-long runs of non-blank lines.
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    for (i, b) in source.bytes().enumerate() {
        if b == b'\n' {
            lines.push((start, i));
            start = i + 1;
        }
    }
    lines.push((start, source.len()));

    let is_blank = |(ls, le): (usize, usize)| -> bool {
        let s = source[ls..le].strip_suffix('\r').unwrap_or(&source[ls..le]);
        s.bytes().all(|b| b == b' ' || b == b'\t')
    };

    let mut out = String::new();
    let mut changed = false;
    let mut copied_up_to = 0usize;
    let mut i = 0usize;

    while i < lines.len() {
        if is_blank(lines[i]) {
            i += 1;
            continue;
        }
        let run_start_idx = i;
        while i < lines.len() && !is_blank(lines[i]) {
            i += 1;
        }
        let run_end_idx = i;
        let run_byte_start = lines[run_start_idx].0;
        let run_byte_end = lines[run_end_idx - 1].1;
        if utf16_len(&source[run_byte_start..run_byte_end]) <= OVER_LONG_RUN_LENGTH {
            continue;
        }

        // Hold back consecutive continuation-line groups >= OVER_LONG_GROUP_MIN_LENGTH.
        let mut g = run_start_idx;
        while g < run_end_idx {
            if !is_continuation_line(&source[lines[g].0..lines[g].1]) {
                g += 1;
                continue;
            }
            let group_start = g;
            while g < run_end_idx && is_continuation_line(&source[lines[g].0..lines[g].1]) {
                g += 1;
            }
            let group_end = g;
            let byte_start = lines[group_start].0;
            let byte_end = lines[group_end - 1].1;
            if utf16_len(&source[byte_start..byte_end]) < OVER_LONG_GROUP_MIN_LENGTH {
                continue;
            }

            if !changed {
                out.reserve(source.len().min(128 * 1024));
                changed = true;
            }
            out.push_str(&source[copied_up_to..byte_start]);
            // Preserve the first line's indentation so list/quote structure remains intact.
            let first_line = &source[lines[group_start].0..lines[group_start].1];
            let indent_len = first_line
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
            out.push_str(&first_line[..indent_len]);
            out.push_str(&hold(&source[byte_start + indent_len..byte_end]));
            copied_up_to = byte_end;
        }
    }

    if !changed {
        return source.to_owned();
    }
    out.push_str(&source[copied_up_to..]);
    out
}

// ============================================================================
// 3. SlowMarkdown
// ============================================================================

/// Below this byte length, only nesting depth (`max_nesting_depth`) is checked.
pub const SLOW_MARKDOWN_MIN_LENGTH: usize = 2_048;

/// Maximum inline work budget across all parsed runs (`4 MiB`).
pub const SLOW_MARKDOWN_MAX_INLINE_WORK: usize = 4 * 1024 * 1024;

/// Maximum quote + list nesting depth allowed even on short texts (`<= 2048` bytes).
pub const SLOW_MARKDOWN_MAX_NESTING_DEPTH: usize = 16;

/// Surface-specific complexity limits for [`hold_back_slow_markdown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlowMarkdownLimits {
    /// Maximum summed inline work across all kept runs.
    pub max_inline_work: usize,
    /// Maximum lines in any single non-blank run.
    pub max_run_lines: usize,
    /// Maximum total lines across all kept runs and code blocks.
    pub max_lines: usize,
    /// Maximum lines in one paragraph, list item, or heading.
    pub max_unit_lines: usize,
    /// Maximum bytes in one paragraph, list item, or heading.
    pub max_unit_length: usize,
    /// Maximum quote/list marker nesting depth per line (checked even on short text!).
    pub max_nesting_depth: usize,
    /// Maximum `|` pipe cells per line.
    pub max_cells_per_line: usize,
    /// Whether fenced code block bodies may be held back as single tokens to stay within `max_lines`.
    pub hold_back_code_block_content: bool,
    /// Whether bare URLs (`www.`, `://`, `@`) contribute to inline work.
    pub count_url_literals: bool,
    /// Whether intra-word underscores (`snake_case`) contribute to inline work.
    pub count_word_underscores: bool,
    /// Whether inline work follows `marked`-style email accounting.
    pub count_as_marked: bool,
}

/// Exact surface profile for server-rendered emails (`EMAIL_SLOW_MARKDOWN_LIMITS`).
pub const EMAIL_SLOW_MARKDOWN_LIMITS: SlowMarkdownLimits = SlowMarkdownLimits {
    max_inline_work: SLOW_MARKDOWN_MAX_INLINE_WORK,
    max_run_lines: usize::MAX,
    max_lines: usize::MAX,
    max_unit_lines: usize::MAX,
    max_unit_length: usize::MAX,
    max_nesting_depth: SLOW_MARKDOWN_MAX_NESTING_DEPTH,
    max_cells_per_line: usize::MAX,
    hold_back_code_block_content: false,
    count_url_literals: false,
    count_word_underscores: false,
    count_as_marked: true,
};

/// Exact surface profile for Dashboard Markdown viewer (`VIEWER_SLOW_MARKDOWN_LIMITS`).
pub const VIEWER_SLOW_MARKDOWN_LIMITS: SlowMarkdownLimits = SlowMarkdownLimits {
    max_inline_work: SLOW_MARKDOWN_MAX_INLINE_WORK,
    max_run_lines: 1_024,
    max_lines: 2_048,
    max_unit_lines: usize::MAX,
    max_unit_length: usize::MAX,
    max_nesting_depth: SLOW_MARKDOWN_MAX_NESTING_DEPTH,
    max_cells_per_line: 128,
    hold_back_code_block_content: true,
    count_url_literals: true,
    count_word_underscores: true,
    count_as_marked: false,
};

/// Exact surface profile for Slack Markdown conversion (`SLACK_SLOW_MARKDOWN_LIMITS`).
pub const SLACK_SLOW_MARKDOWN_LIMITS: SlowMarkdownLimits = SlowMarkdownLimits {
    max_inline_work: SLOW_MARKDOWN_MAX_INLINE_WORK,
    max_run_lines: usize::MAX,
    max_lines: 2_048,
    max_unit_lines: 256,
    max_unit_length: 4_096,
    max_nesting_depth: SLOW_MARKDOWN_MAX_NESTING_DEPTH,
    max_cells_per_line: 128,
    hold_back_code_block_content: true,
    count_url_literals: true,
    count_word_underscores: true,
    count_as_marked: false,
};

/// Measured cost metrics for one non-blank Markdown run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlowMarkdownRun {
    /// Start byte offset in source text.
    pub start: usize,
    /// End byte offset in source text (before trailing `\n`).
    pub end: usize,
    /// Number of lines in the run.
    pub lines: usize,
    /// Estimated worst-case inline parsing work.
    pub inline_work: usize,
    /// Byte length of the longest single paragraph/list-item/heading unit.
    pub longest_unit: usize,
    /// Line count of the tallest single unit.
    pub longest_unit_lines: usize,
    /// Maximum quote + list marker nesting depth on any line in the run.
    pub nesting_depth: usize,
    /// Maximum count of `|` pipe characters on any line in the run.
    pub cells_per_line: usize,
}

#[derive(Debug, Clone, Copy)]
struct CodeBlockSeg {
    start: usize,
    end: usize,
    content_start: usize,
    content_end: usize,
    content_lines: usize,
}

#[derive(Debug, Clone, Copy)]
enum Segment {
    Run(SlowMarkdownRun),
    Code(CodeBlockSeg),
}

impl Segment {
    const fn start(self) -> usize {
        match self {
            Self::Run(r) => r.start,
            Self::Code(c) => c.start,
        }
    }

    const fn end(self) -> usize {
        match self {
            Self::Run(r) => r.end,
            Self::Code(c) => c.end,
        }
    }
}

fn is_ascii_punct(b: u8) -> bool {
    matches!(b, b'!'..=b'/' | b':'..=b'@' | b'['..=b'`' | b'{'..=b'~')
}

fn is_ws_or_none(b: Option<u8>) -> bool {
    matches!(b, None | Some(b' ' | b'\t' | b'\n' | b'\r'))
}

/// Whether `line` is a thematic break: three or more `*`, `-` or `_`, all
/// the same, with only spaces and tabs between them (Node's `isThematicBreak`).
fn is_thematic_break(line: &str) -> bool {
    let mut marker = 0u8;
    let mut count = 0usize;
    for b in line.bytes() {
        if b == b' ' || b == b'\t' {
            continue;
        }
        if !matches!(b, b'*' | b'-' | b'_') || (count > 0 && b != marker) {
            return false;
        }
        marker = b;
        count += 1;
    }
    count >= 3
}

/// Where the content of `line` starts after its markers, how deep it nests -
/// its quote (`>`) and list (`- `, `* `, `+ `, `1. `, `1) `) markers, or its
/// indentation in fours once it has one - and whether it starts a list item
/// or a heading, as Node's `readLineStart` reads it. A thematic break is all
/// markers and nests nothing.
fn measure_line_prefix(line: &str) -> (usize, usize, bool) {
    if is_thematic_break(line) {
        return (line.len(), 0, false);
    }
    let bytes = line.as_bytes();
    // The character after a marker: a space, a tab or the end of the line.
    let ends_marker = |pos: usize| bytes.get(pos).is_none_or(|&b| b == b' ' || b == b'\t');
    let mut index = 0usize;
    let mut depth = 0usize;
    // The indentation of the first list marker or heading, once there is one.
    let mut first_marker_indentation: Option<usize> = None;
    // The columns of white space before and between the markers (a tab is 4).
    let mut columns = 0usize;

    loop {
        let mut after = index;
        while after < bytes.len() && (bytes[after] == b' ' || bytes[after] == b'\t') {
            columns += if bytes[after] == b'\t' { 4 } else { 1 };
            after += 1;
        }
        if after >= bytes.len() {
            index = after;
            break;
        }
        let indentation = after - index;
        let b = bytes[after];
        if b == b'>' && first_marker_indentation.is_none() && indentation <= 3 {
            depth += 1;
            index = after + 1;
            if bytes.get(index).is_some_and(|&c| c == b' ' || c == b'\t') {
                index += 1;
            }
            continue;
        }
        if b == b'>' && first_marker_indentation.is_some() {
            // A quote inside a list item: it nests as deep.
            depth += 1;
            index = after + 1;
            continue;
        }
        if matches!(b, b'-' | b'*' | b'+') && ends_marker(after + 1) {
            depth += 1;
            first_marker_indentation.get_or_insert(indentation);
            index = after + 1;
            continue;
        }
        let mut digits_end = after;
        while digits_end < bytes.len()
            && digits_end - after < 9
            && bytes[digits_end].is_ascii_digit()
        {
            digits_end += 1;
        }
        if digits_end > after
            && matches!(bytes.get(digits_end), Some(b'.' | b')'))
            && ends_marker(digits_end + 1)
        {
            depth += 1;
            first_marker_indentation.get_or_insert(indentation);
            index = digits_end + 1;
            continue;
        }
        if b == b'#' && first_marker_indentation.is_none() && indentation <= 3 {
            let hashes = bytes[after..].iter().take_while(|&&c| c == b'#').count();
            if hashes <= 6 && ends_marker(after + hashes) {
                first_marker_indentation = Some(indentation);
            }
        }
        index = after;
        break;
    }

    let has_text = index < bytes.len();
    let nesting_depth = match first_marker_indentation {
        Some(_) => depth.max(columns / 4),
        None if depth > 0 => depth.max(columns / 4),
        None => depth,
    };
    let starts_unit =
        first_marker_indentation.is_some_and(|indentation| indentation <= 3) && has_text;
    (index, nesting_depth, starts_unit)
}

/// Counts inline Markdown starter characters in `slice` in linear time.
pub fn get_inline_character_count(
    slice: &str,
    count_url_literals: bool,
    count_word_underscores: bool,
) -> usize {
    let bytes = slice.as_bytes();
    let mut count = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if matches!(b, b'*' | b'_' | b'~') {
            let mut run_end = i + 1;
            while run_end < bytes.len() && bytes[run_end] == b {
                run_end += 1;
            }
            let before = if i > 0 { Some(bytes[i - 1]) } else { None };
            let after = bytes.get(run_end).copied();
            let isolated = is_ws_or_none(before) && is_ws_or_none(after);
            let inside_word = b == b'_'
                && !count_word_underscores
                && before.is_some_and(|c| c.is_ascii_alphanumeric())
                && after.is_some_and(|c| c.is_ascii_alphanumeric());
            if !isolated && !inside_word {
                count = count.saturating_add(run_end - i);
            }
            i = run_end;
            continue;
        }
        let next = bytes.get(i + 1).copied();
        let is_starter = matches!(b, b'`' | b'[' | b']')
            || (b == b'<'
                && next
                    .is_some_and(|n| n.is_ascii_alphabetic() || matches!(n, b'/' | b'!' | b'?')))
            || (b == b'\\' && next.is_some_and(is_ascii_punct))
            || (b == b'&' && next.is_some_and(|n| n == b'#' || n.is_ascii_alphabetic()))
            || (count_url_literals
                && (b == b'@'
                    || (b == b':' && next == Some(b'/') && bytes.get(i + 2) == Some(&b'/'))
                    || (bytes.len() >= i + 4 && bytes[i..i + 4].eq_ignore_ascii_case(b"www."))));
        if is_starter {
            count = count.saturating_add(1);
        }
        i += 1;
    }

    count
}

/// Computes per-word `punctuation_count * word_length` sum over `slice` in linear time.
pub fn get_word_punctuation_work(slice: &str) -> usize {
    let bytes = slice.as_bytes();
    let mut work = 0usize;
    let mut word_start = 0usize;
    let mut punct = 0usize;

    for i in 0..=bytes.len() {
        let is_sep = i == bytes.len() || bytes[i] == b' ' || bytes[i] == b'\t';
        if is_sep {
            work = work.saturating_add(punct.saturating_mul(i - word_start));
            word_start = i + 1;
            punct = 0;
        } else if is_ascii_punct(bytes[i]) {
            punct += 1;
        }
    }

    work
}

fn has_line_nested_deeper_than(text: &str, max_depth: usize) -> bool {
    for line in text.split('\n') {
        let stripped = line.strip_suffix('\r').unwrap_or(line);
        let (_, depth, _) = measure_line_prefix(stripped);
        if depth > max_depth {
            return true;
        }
    }
    false
}

fn read_segments(text: &str, limits: SlowMarkdownLimits) -> Vec<Segment> {
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            lines.push((start, i));
            start = i + 1;
        }
    }
    lines.push((start, text.len()));

    let mut segments = Vec::new();
    let mut i = 0usize;

    while i < lines.len() {
        let (ls, le) = lines[i];
        let raw = text[ls..le].strip_suffix('\r').unwrap_or(&text[ls..le]);
        if raw.bytes().all(|b| b == b' ' || b == b'\t') {
            i += 1;
            continue;
        }

        // Check for top-level fenced code block opening (`^ {0,3}(`{3,}|~{3,})`).
        let bytes = raw.as_bytes();
        let indent = bytes.iter().take(4).take_while(|&&b| b == b' ').count();
        if indent <= 3 && bytes.get(indent).is_some_and(|&b| b == b'`' || b == b'~') {
            let ch = bytes[indent];
            let mut end_run = indent;
            while end_run < bytes.len() && bytes[end_run] == ch {
                end_run += 1;
            }
            let fence_len = end_run - indent;
            let info = &raw[end_run..];
            if fence_len >= 3 && (ch == b'~' || !info.contains('`')) {
                let open_start = ls;
                let content_start = (le + 1).min(text.len());
                let mut close_idx = None;
                for (cand, &(cs, ce)) in lines.iter().enumerate().skip(i + 1) {
                    let c_raw = text[cs..ce].strip_suffix('\r').unwrap_or(&text[cs..ce]);
                    let cb = c_raw.as_bytes();
                    let ci = cb.iter().take(4).take_while(|&&b| b == b' ').count();
                    if ci <= 3 {
                        let mut ce_run = ci;
                        while ce_run < cb.len() && cb[ce_run] == ch {
                            ce_run += 1;
                        }
                        if ce_run - ci >= fence_len
                            && c_raw[ce_run..].bytes().all(|b| b == b' ' || b == b'\t')
                        {
                            close_idx = Some(cand);
                            break;
                        }
                    }
                }
                let (block_end, content_end, content_lines, next_i) = match close_idx {
                    Some(ci) => {
                        let c_lines = ci.saturating_sub(i + 1);
                        let c_end = if c_lines == 0 {
                            content_start
                        } else {
                            lines[ci - 1].1
                        };
                        (lines[ci].1, c_end, c_lines, ci + 1)
                    }
                    None => {
                        let c_lines = lines.len().saturating_sub(i + 1);
                        let c_end = if c_lines == 0 {
                            content_start
                        } else {
                            text.len()
                        };
                        (text.len(), c_end, c_lines, lines.len())
                    }
                };
                segments.push(Segment::Code(CodeBlockSeg {
                    start: open_start,
                    end: block_end,
                    content_start,
                    content_end,
                    content_lines,
                }));
                i = next_i;
                continue;
            }
        }

        // Otherwise read a contiguous non-blank run.
        let run_start_idx = i;
        let mut run_lines = 0usize;
        let mut max_depth = 0usize;
        let mut max_cells = 0usize;
        let mut longest_unit = 0usize;
        let mut longest_unit_lines = 0usize;
        let mut total_inline_work = 0usize;

        let mut unit_chars = 0usize;
        let mut unit_inline_starters = 0usize;
        let mut unit_word_work = 0usize;
        let mut unit_lines = 0usize;

        let flush_unit = |u_chars: &mut usize,
                          u_starters: &mut usize,
                          u_word_work: &mut usize,
                          u_lines: &mut usize,
                          longest_u: &mut usize,
                          longest_ul: &mut usize,
                          total_work: &mut usize| {
            *longest_u = (*longest_u).max(*u_chars);
            *longest_ul = (*longest_ul).max(*u_lines);
            let unit_work = u_starters
                .saturating_mul(*u_chars)
                .saturating_add(*u_word_work);
            *total_work = total_work.saturating_add(unit_work);
            *u_chars = 0;
            *u_starters = 0;
            *u_word_work = 0;
            *u_lines = 0;
        };

        while i < lines.len() {
            let (cls, cle) = lines[i];
            let l_raw = text[cls..cle].strip_suffix('\r').unwrap_or(&text[cls..cle]);
            if l_raw.bytes().all(|b| b == b' ' || b == b'\t') {
                break;
            }
            let (content_start, depth, starts_unit) = measure_line_prefix(l_raw);
            let content = &l_raw[content_start..];
            if starts_unit && unit_lines > 0 {
                flush_unit(
                    &mut unit_chars,
                    &mut unit_inline_starters,
                    &mut unit_word_work,
                    &mut unit_lines,
                    &mut longest_unit,
                    &mut longest_unit_lines,
                    &mut total_inline_work,
                );
            }
            max_depth = max_depth.max(depth);
            // The "|" no backslash escapes, after the line's markers (Node's
            // getPipeCount).
            let pipes = content
                .bytes()
                .enumerate()
                .filter(|&(at, b)| {
                    b == b'|'
                        && (at + content_start == 0
                            || l_raw.as_bytes()[at + content_start - 1] != b'\\')
                })
                .count();
            max_cells = max_cells.max(pipes);

            let line_starters = get_inline_character_count(
                content,
                limits.count_url_literals,
                limits.count_word_underscores,
            );
            let line_word_work = get_word_punctuation_work(content);
            unit_chars = unit_chars.saturating_add(l_raw.len() + 1);
            unit_inline_starters = unit_inline_starters.saturating_add(line_starters);
            unit_word_work = unit_word_work.saturating_add(line_word_work);
            unit_lines += 1;
            run_lines += 1;
            i += 1;
        }

        flush_unit(
            &mut unit_chars,
            &mut unit_inline_starters,
            &mut unit_word_work,
            &mut unit_lines,
            &mut longest_unit,
            &mut longest_unit_lines,
            &mut total_inline_work,
        );

        segments.push(Segment::Run(SlowMarkdownRun {
            start: lines[run_start_idx].0,
            end: lines[i - 1].1,
            lines: run_lines,
            inline_work: total_inline_work,
            longest_unit,
            longest_unit_lines,
            nesting_depth: max_depth,
            cells_per_line: max_cells,
        }));
    }

    segments
}

fn segment_lines(seg: Segment, hold_code_content: bool) -> usize {
    match seg {
        Segment::Run(r) => r.lines,
        // Its fences, and its content: one line when that is held back, as in
        // Node's getCodeBlockLines.
        Segment::Code(c) => {
            2 + if hold_code_content {
                c.content_lines.min(1)
            } else {
                c.content_lines
            }
        }
    }
}

fn choose_segments_to_hold_back(
    segments: &[Segment],
    limits: SlowMarkdownLimits,
) -> HashSet<usize> {
    let mut held = HashSet::new();

    for (idx, &seg) in segments.iter().enumerate() {
        if let Segment::Run(r) = seg {
            if r.nesting_depth > limits.max_nesting_depth
                || r.lines > limits.max_run_lines
                || r.longest_unit > limits.max_unit_length
                || r.longest_unit_lines > limits.max_unit_lines
                || r.cells_per_line > limits.max_cells_per_line
                || r.inline_work > limits.max_inline_work
            {
                held.insert(idx);
            }
        }
    }

    // Reduce total inline work by holding back the costliest remaining runs first.
    let mut total_inline_work: usize = segments
        .iter()
        .enumerate()
        .filter(|(idx, _)| !held.contains(idx))
        .map(|(_, s)| match s {
            Segment::Run(r) => r.inline_work,
            Segment::Code(_) => 0,
        })
        .fold(0usize, usize::saturating_add);

    if total_inline_work > limits.max_inline_work {
        let mut candidates: Vec<(usize, usize)> = segments
            .iter()
            .enumerate()
            .filter_map(|(idx, s)| {
                if held.contains(&idx) {
                    return None;
                }
                match s {
                    Segment::Run(r) if r.inline_work > 0 => Some((idx, r.inline_work)),
                    _ => None,
                }
            })
            .collect();
        // The costliest first and, of those that cost the same, the last
        // first: the start of the text stays in view, as in Node.
        candidates.sort_by_key(|&(idx, work)| std::cmp::Reverse((work, idx)));
        for (idx, work) in candidates {
            if total_inline_work <= limits.max_inline_work {
                break;
            }
            held.insert(idx);
            total_inline_work = total_inline_work.saturating_sub(work);
        }
    }

    // Reduce total lines if over `limits.max_lines`.
    let mut total_lines: usize = segments
        .iter()
        .enumerate()
        .filter(|(idx, _)| !held.contains(idx))
        .map(|(_, &s)| segment_lines(s, limits.hold_back_code_block_content))
        .fold(0usize, usize::saturating_add);

    if total_lines > limits.max_lines {
        let mut candidates: Vec<(usize, usize)> = segments
            .iter()
            .enumerate()
            .filter(|(idx, _)| !held.contains(idx))
            .map(|(idx, &s)| (idx, segment_lines(s, limits.hold_back_code_block_content)))
            .collect();
        candidates.sort_by_key(|&(idx, lines)| std::cmp::Reverse((lines, idx)));
        for (idx, lines) in candidates {
            if total_lines <= limits.max_lines {
                break;
            }
            held.insert(idx);
            total_lines = total_lines.saturating_sub(lines);
        }
    }

    held
}

/// Measures all non-blank runs of `text` using `limits` (useful for tests & callers).
pub fn measure_slow_markdown_runs(text: &str, limits: SlowMarkdownLimits) -> Vec<SlowMarkdownRun> {
    read_segments(text, limits)
        .into_iter()
        .filter_map(|s| match s {
            Segment::Run(r) => Some(r),
            Segment::Code(_) => None,
        })
        .collect()
}

/// Holds back Markdown blocks that would cause quadratic work or deep nesting
/// recursion in downstream parsers.
///
/// **Important**: Nesting depth (`limits.max_nesting_depth`, default 16) is
/// ALWAYS enforced even on short texts `<= SLOW_MARKDOWN_MIN_LENGTH` (2,048 bytes).
pub fn hold_back_slow_markdown<FL, FC>(
    text: &str,
    limits: SlowMarkdownLimits,
    mut hold_lines: FL,
    mut hold_code: FC,
) -> String
where
    FL: FnMut(&str) -> String,
    FC: FnMut(&str) -> String,
{
    hold_back_slow_markdown_with(text, limits, &mut hold_lines, &mut hold_code)
}

fn hold_back_slow_markdown_with(
    text: &str,
    limits: SlowMarkdownLimits,
    hold_lines: &mut dyn FnMut(&str) -> String,
    hold_code: &mut dyn FnMut(&str) -> String,
) -> String {
    let mut applied = limits;
    if text.len() <= SLOW_MARKDOWN_MIN_LENGTH {
        if !has_line_nested_deeper_than(text, limits.max_nesting_depth) {
            return text.to_owned();
        }
        applied = SlowMarkdownLimits {
            max_inline_work: usize::MAX,
            max_run_lines: usize::MAX,
            max_lines: usize::MAX,
            max_unit_lines: usize::MAX,
            max_unit_length: usize::MAX,
            max_nesting_depth: limits.max_nesting_depth,
            max_cells_per_line: usize::MAX,
            hold_back_code_block_content: false,
            count_url_literals: false,
            count_word_underscores: false,
            count_as_marked: false,
        };
    }

    let segments = read_segments(text, applied);
    let mut held = choose_segments_to_hold_back(&segments, applied);

    if applied.hold_back_code_block_content {
        let code_as_written = SlowMarkdownLimits {
            hold_back_code_block_content: false,
            ..applied
        };
        let held_with_code_as_written = choose_segments_to_hold_back(&segments, code_as_written);
        if held_with_code_as_written == held {
            applied = code_as_written;
            held = held_with_code_as_written;
        }
    }

    let mut out = String::new();
    let mut changed = false;
    let mut copied_up_to = 0usize;
    let mut stretch: Option<(usize, usize)> = None;

    let flush_stretch = |stretch: &mut Option<(usize, usize)>,
                         out: &mut String,
                         changed: &mut bool,
                         copied_up_to: &mut usize,
                         hold_lines: &mut dyn FnMut(&str) -> String| {
        if let Some((ss, se)) = stretch.take() {
            if !*changed {
                out.reserve(text.len().min(64 * 1024));
                *changed = true;
            }
            out.push_str(&text[*copied_up_to..ss]);
            out.push_str(&hold_lines(&text[ss..se]));
            *copied_up_to = se;
        }
    };

    for (idx, &seg) in segments.iter().enumerate() {
        if held.contains(&idx) {
            stretch = match stretch {
                Some((ss, _)) => Some((ss, seg.end())),
                None => Some((seg.start(), seg.end())),
            };
            continue;
        }

        flush_stretch(
            &mut stretch,
            &mut out,
            &mut changed,
            &mut copied_up_to,
            hold_lines,
        );

        if let Segment::Code(block) = seg {
            if applied.hold_back_code_block_content && block.content_end > block.content_start {
                if !changed {
                    out.reserve(text.len().min(64 * 1024));
                    changed = true;
                }
                out.push_str(&text[copied_up_to..block.content_start]);
                out.push_str(&hold_code(&text[block.content_start..block.content_end]));
                copied_up_to = block.content_end;
            }
        }
    }

    flush_stretch(
        &mut stretch,
        &mut out,
        &mut changed,
        &mut copied_up_to,
        hold_lines,
    );

    if !changed {
        return text.to_owned();
    }
    out.push_str(&text[copied_up_to..]);
    out
}
