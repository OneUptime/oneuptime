//! Linear-time (`O(n)`, zero backtracking regexes) Markdown guards:
//! `OverLongText`, `SlowMarkdown`, `Base64Data`, `InlineImageDataUri`,
//! `ChatInlineImages`, `MarkdownImageSize`, and `MarkdownVideo`.

use crate::escape::escape_markdown_inline;
use crate::fit::utf16_len;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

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

// ============================================================================
// 4. ChatInlineImages
// ============================================================================

/// Placeholder text shown when an inline image with no alt text cannot be rendered.
pub const CHAT_IMAGE_PLACEHOLDER: &str = "[image]";

/// Extracted inline raster image piece for chat surfaces (Slack / Teams).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatInlineImage {
    /// Validated raster image payload.
    pub image: InlineImageDataUri,
    /// Alt text as plain text (empty if none).
    pub alt_text: String,
    /// Fallback Markdown if the chat surface cannot display the image.
    pub fallback_markdown: String,
}

/// Ordered piece returned by [`ChatInlineImages::split`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatMarkdownPiece {
    /// Non-empty Markdown text segment.
    Markdown(String),
    /// Inline raster image extracted from Markdown.
    Image(ChatInlineImage),
}

/// Result of splitting Markdown for chat delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMarkdownSplit {
    /// Ordered sequence of text and inline image pieces.
    pub pieces: Vec<ChatMarkdownPiece>,
    /// Preserved non-`data:` link reference definitions (one per line).
    pub link_definitions_markdown: String,
}

fn to_chat_text(text: &str) -> String {
    let mut escaped = escape_markdown_inline(text);
    // Also escape `~` and `=` and leading ordered-list numbers (`1.`).
    let mut out = String::with_capacity(escaped.len());
    for ch in escaped.chars() {
        if ch == '~' || ch == '=' {
            out.push('\\');
        }
        out.push(ch);
    }
    escaped = out;
    let digits = escaped
        .bytes()
        .take(10)
        .take_while(u8::is_ascii_digit)
        .count();
    if (1..=9).contains(&digits) && matches!(escaped.as_bytes().get(digits), Some(b'.' | b')')) {
        escaped.insert(digits, '\\');
    }
    escaped
}

fn contains_ascii_case_insensitive(haystack: &str, needle: &[u8]) -> bool {
    if needle.is_empty() || haystack.len() < needle.len() {
        return false;
    }
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

#[derive(Debug, Clone)]
struct DataUse {
    start: usize,
    end: usize,
    is_image: bool,
    alt_or_text: String,
    url: String,
    image: Option<InlineImageDataUri>,
    standalone_line: Option<(usize, usize)>,
}

/// Linear scanner finding inline `![alt](data:...)`, `[text](data:...)`, and
/// `<data:image/...>` outside fenced code blocks and inline code spans.
fn scan_data_url_uses(markdown: &str) -> (Vec<DataUse>, Vec<(usize, usize)>, Vec<String>) {
    let mut uses = Vec::new();
    let mut data_defs = Vec::new();
    let mut non_data_def_ranges = Vec::new();
    let mut non_data_defs = Vec::new();
    // Every link reference definition, in order: what it holds is no inline
    // content, as Node reads it.
    let mut definition_ranges: Vec<(usize, usize)> = Vec::new();
    let bytes = markdown.as_bytes();

    // Precompute fenced code line byte ranges.
    let mut fenced_ranges: Vec<(usize, usize)> = Vec::new();
    let mut line_starts: Vec<(usize, usize)> = Vec::new();
    let mut s = 0usize;
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'\n' {
            line_starts.push((s, idx));
            s = idx + 1;
        }
    }
    line_starts.push((s, bytes.len()));

    let mut open_fence: Option<(u8, usize, usize)> = None;
    for &(ls, le) in &line_starts {
        let raw = markdown[ls..le]
            .strip_suffix('\r')
            .unwrap_or(&markdown[ls..le]);
        let rb = raw.as_bytes();
        let ind = rb.iter().take(4).take_while(|&&b| b == b' ').count();
        if let Some((fch, flen, block_start)) = open_fence {
            if ind <= 3 {
                let mut e = ind;
                while e < rb.len() && rb[e] == fch {
                    e += 1;
                }
                if e - ind >= flen && raw[e..].bytes().all(|b| b == b' ' || b == b'\t') {
                    fenced_ranges.push((block_start, le));
                    open_fence = None;
                }
            }
            continue;
        }
        if ind <= 3 && rb.get(ind).is_some_and(|&b| b == b'`' || b == b'~') {
            let fch = rb[ind];
            let mut e = ind;
            while e < rb.len() && rb[e] == fch {
                e += 1;
            }
            if e - ind >= 3 && (fch == b'~' || !raw[e..].contains('`')) {
                open_fence = Some((fch, e - ind, ls));
                continue;
            }
        }

        // Check link reference definition `[label]: url`. Like Node's, it runs
        // from its `[` to the end of its line, without the line ending.
        let trimmed = raw.trim_start_matches([' ', '\t']);
        let (def_start, def_end) = (ls + raw.len() - trimmed.len(), ls + raw.len());
        if let Some(after_bracket) = trimmed.strip_prefix('[') {
            if let Some(close) = after_bracket.find("]:") {
                let label = &after_bracket[..close];
                let dest = after_bracket[close + 2..].trim();
                let dest_word = dest.split_whitespace().next().unwrap_or("");
                // A definition needs a label and an address.
                if label.is_empty() || dest_word.is_empty() {
                    continue;
                }
                definition_ranges.push((def_start, def_end));
                if dest_word.len() >= 5 && dest_word.as_bytes()[..5].eq_ignore_ascii_case(b"data:")
                {
                    data_defs.push(DataUse {
                        start: def_start,
                        end: def_end,
                        is_image: false,
                        alt_or_text: String::new(),
                        url: dest_word.to_owned(),
                        image: None,
                        standalone_line: None,
                    });
                } else {
                    non_data_def_ranges.push((def_start, def_end));
                    non_data_defs.push(format!("[{label}]: {dest_word}"));
                }
            }
        }
    }
    if let Some((_, _, block_start)) = open_fence {
        fenced_ranges.push((block_start, bytes.len()));
    }

    let in_fenced = |pos: usize| -> bool {
        let idx = fenced_ranges.partition_point(|&(_, e)| e <= pos);
        fenced_ranges
            .get(idx)
            .is_some_and(|&(st, en)| pos >= st && pos < en)
    };

    let definition_end = |pos: usize| -> Option<usize> {
        let idx = definition_ranges.partition_point(|&(_, e)| e <= pos);
        definition_ranges
            .get(idx)
            .filter(|&&(st, _)| pos >= st)
            .map(|&(_, en)| en)
    };

    let mut i = 0usize;
    while i < bytes.len() {
        if in_fenced(i) {
            i += 1;
            continue;
        }
        if let Some(end) = definition_end(i) {
            i = end;
            continue;
        }
        // Skip inline code spans.
        if bytes[i] == b'`' {
            let mut run = 0;
            while i + run < bytes.len() && bytes[i + run] == b'`' {
                run += 1;
            }
            let mut j = i + run;
            let mut closed = None;
            while j < bytes.len() {
                if bytes[j] == b'`' {
                    let mut r2 = 0;
                    while j + r2 < bytes.len() && bytes[j + r2] == b'`' {
                        r2 += 1;
                    }
                    if r2 == run {
                        closed = Some(j + r2);
                        break;
                    }
                    j += r2;
                } else {
                    j += 1;
                }
            }
            i = closed.unwrap_or(i + run);
            continue;
        }
        // Check `<data:image/...>` autolink.
        if bytes[i] == b'<'
            && i + 12 <= bytes.len()
            && bytes[i + 1..i + 12].eq_ignore_ascii_case(b"data:image/")
        {
            if let Some(rel_gt) = markdown[i + 1..].find('>') {
                let end = i + 1 + rel_gt + 1;
                let url = &markdown[i + 1..i + 1 + rel_gt];
                if !url.contains('\n') {
                    uses.push(DataUse {
                        start: i,
                        end,
                        is_image: false,
                        alt_or_text: CHAT_IMAGE_PLACEHOLDER.to_owned(),
                        url: url.to_owned(),
                        image: None,
                        standalone_line: None,
                    });
                    i = end;
                    continue;
                }
            }
        }
        // Check `![alt](data:...)` or `[text](data:...)`.
        let (is_image, open_bracket) = if bytes[i] == b'!' && bytes.get(i + 1) == Some(&b'[') {
            (true, i + 1)
        } else if bytes[i] == b'[' {
            (false, i)
        } else {
            i += 1;
            continue;
        };

        // Find matching `]` on same paragraph.
        let mut depth = 1usize;
        let mut cur = open_bracket + 1;
        let mut close_bracket = None;
        while cur < bytes.len() {
            if bytes[cur] == b'\\' && cur + 1 < bytes.len() {
                cur += 2;
                continue;
            }
            if bytes[cur] == b'\n' && bytes.get(cur + 1) == Some(&b'\n') {
                break;
            }
            if bytes[cur] == b'[' {
                depth += 1;
            } else if bytes[cur] == b']' {
                depth -= 1;
                if depth == 0 {
                    close_bracket = Some(cur);
                    break;
                }
            }
            cur += 1;
        }

        let Some(cb) = close_bracket else {
            i += 1;
            continue;
        };
        if bytes.get(cb + 1) != Some(&b'(') {
            i += 1;
            continue;
        }
        let mut url_start = cb + 2;
        while url_start < bytes.len() && (bytes[url_start] == b' ' || bytes[url_start] == b'\t') {
            url_start += 1;
        }
        let angle = bytes.get(url_start) == Some(&b'<');
        if angle {
            url_start += 1;
        }
        if url_start + 5 > bytes.len()
            || !bytes[url_start..url_start + 5].eq_ignore_ascii_case(b"data:")
        {
            i += 1;
            continue;
        }
        let mut cur_u = url_start;
        let mut paren_depth = 0usize;
        let mut close_paren = None;
        let mut url_end = None;
        while cur_u < bytes.len() {
            let b = bytes[cur_u];
            if angle && b == b'>' {
                url_end = Some(cur_u);
                cur_u += 1;
                while cur_u < bytes.len() && bytes[cur_u] != b')' && bytes[cur_u] != b'\n' {
                    cur_u += 1;
                }
                if bytes.get(cur_u) == Some(&b')') {
                    close_paren = Some(cur_u);
                }
                break;
            }
            if !angle {
                if b == b' ' || b == b'\t' {
                    if url_end.is_none() {
                        url_end = Some(cur_u);
                    }
                } else if b == b'(' {
                    paren_depth += 1;
                } else if b == b')' {
                    if paren_depth == 0 {
                        if url_end.is_none() {
                            url_end = Some(cur_u);
                        }
                        close_paren = Some(cur_u);
                        break;
                    }
                    paren_depth -= 1;
                } else if b == b'\n' {
                    break;
                }
            }
            cur_u += 1;
        }

        let (Some(ue), Some(cp)) = (url_end, close_paren) else {
            i += 1;
            continue;
        };
        let url_str = &markdown[url_start..ue];
        let alt_text = &markdown[open_bracket + 1..cb];
        let parsed_img = if is_image {
            parse_inline_image_data_uri(url_str)
        } else {
            None
        };

        // Check if this image stands alone on its line (only spaces/tabs around it).
        let line_idx = line_starts
            .partition_point(|&(_, le)| le < i)
            .min(line_starts.len().saturating_sub(1));
        let (ls, le) = line_starts[line_idx];
        let standalone_line = if is_image
            && parsed_img.is_some()
            && cp < le
            && markdown[ls..i].bytes().all(|b| b == b' ' || b == b'\t')
            && markdown[cp + 1..le]
                .strip_suffix('\r')
                .unwrap_or(&markdown[cp + 1..le])
                .bytes()
                .all(|b| b == b' ' || b == b'\t')
        {
            Some((ls, (le + 1).min(bytes.len())))
        } else {
            None
        };

        uses.push(DataUse {
            start: i,
            end: cp + 1,
            is_image,
            alt_or_text: alt_text.to_owned(),
            url: url_str.to_owned(),
            image: parsed_img,
            standalone_line,
        });
        i = cp + 1;
    }

    // A definition inside a link's text is that text: in Node it cannot
    // interrupt the paragraph. The inline uses were found in order.
    let inside_inline_use = |pos: usize| {
        let idx = uses.partition_point(|u: &DataUse| u.start <= pos);
        idx > 0 && pos < uses[idx - 1].end
    };
    let data_defs: Vec<DataUse> = data_defs
        .into_iter()
        .filter(|d| !inside_inline_use(d.start))
        .collect();
    let (def_ranges, defs): (Vec<(usize, usize)>, Vec<String>) = non_data_def_ranges
        .into_iter()
        .zip(non_data_defs)
        .filter(|&((start, _), _)| !inside_inline_use(start))
        .unzip();
    uses.extend(data_defs);
    uses.sort_by_key(|u| u.start);
    (uses, def_ranges, defs)
}

/// Inline `data:` image extractor and sanitizer for Slack and Microsoft Teams.
#[derive(Debug)]
pub struct ChatInlineImages;

impl ChatInlineImages {
    /// Fast check for whether `markdown` may contain any `data:` URI.
    pub fn may_have_inline_images(markdown: &str) -> bool {
        contains_ascii_case_insensitive(markdown, b"data:")
    }

    /// Replaces every `data:` image with its escaped alt text (or `\[image\]`
    /// for raster images without alt text) and strips non-raster `data:` links/definitions.
    pub fn to_text(markdown: &str) -> String {
        if !Self::may_have_inline_images(markdown) {
            return markdown.to_owned();
        }
        let (uses, _, _) = scan_data_url_uses(markdown);
        if uses.is_empty() {
            return markdown.to_owned();
        }
        let placeholder_md = escape_markdown_inline(CHAT_IMAGE_PLACEHOLDER);
        let mut out = String::with_capacity(markdown.len().min(64 * 1024));
        let mut cursor = 0usize;
        // The uses do not overlap: a use is not looked for inside another,
        // nor inside a definition.
        for u in uses {
            out.push_str(&markdown[cursor..u.start]);
            let replacement = if u.is_image {
                let escaped_alt = to_chat_text(&u.alt_or_text);
                if !escaped_alt.is_empty() {
                    escaped_alt
                } else if u.image.is_some() {
                    placeholder_md.clone()
                } else {
                    String::new()
                }
            } else if u.alt_or_text == CHAT_IMAGE_PLACEHOLDER
                && u.url.len() >= 11
                && u.url.as_bytes()[..11].eq_ignore_ascii_case(b"data:image/")
            {
                placeholder_md.clone()
            } else {
                to_chat_text(&u.alt_or_text)
            };
            out.push_str(&replacement);
            cursor = u.end;
        }
        out.push_str(&markdown[cursor..]);
        out
    }

    /// Splits Markdown into ordered text pieces and standalone/post-block inline
    /// raster image pieces, separating non-`data:` link definitions.
    pub fn split(markdown: &str) -> ChatMarkdownSplit {
        if !Self::may_have_inline_images(markdown) {
            let trimmed = markdown.trim_start_matches(['\r', '\n']);
            let pieces = if trimmed.trim().is_empty() {
                Vec::new()
            } else {
                vec![ChatMarkdownPiece::Markdown(trimmed.to_owned())]
            };
            return ChatMarkdownSplit {
                pieces,
                link_definitions_markdown: String::new(),
            };
        }

        let (uses, def_ranges, non_data_defs) = scan_data_url_uses(markdown);
        let has_raster = uses.iter().any(|u| u.image.is_some());
        if !has_raster {
            let txt = Self::to_text(markdown);
            let trimmed = txt.trim_start_matches(['\r', '\n']);
            let pieces = if trimmed.trim().is_empty() {
                Vec::new()
            } else {
                vec![ChatMarkdownPiece::Markdown(trimmed.to_owned())]
            };
            return ChatMarkdownSplit {
                pieces,
                link_definitions_markdown: String::new(),
            };
        }

        let placeholder_md = escape_markdown_inline(CHAT_IMAGE_PLACEHOLDER);
        let mut pieces: Vec<ChatMarkdownPiece> = Vec::new();
        let mut pending_text = String::new();
        let mut deferred_images: Vec<ChatInlineImage> = Vec::new();
        let mut cursor = 0usize;

        // A text piece is pushed only before an image piece and at the end, so
        // it never follows another text piece. Taking blank lines off the start
        // and line breaks off the end leaves whatever is not white space.
        let push_text_piece = |pieces: &mut Vec<ChatMarkdownPiece>, buf: &mut String| {
            let text = std::mem::take(buf);
            if text.trim().is_empty() {
                return;
            }
            let cleaned = strip_leading_blank_lines(&text).trim_end_matches(['\r', '\n']);
            pieces.push(ChatMarkdownPiece::Markdown(cleaned.to_owned()));
        };

        let mut def_idx = 0usize;
        // Each definition lies inside one of the slices between the uses and
        // the image lines: none is inside a use or on an image's line.
        let append_slice_without_defs =
            |buf: &mut String, start: usize, end: usize, def_idx: &mut usize| {
                let mut pos = start;
                while let Some(&(ds, de)) = def_ranges.get(*def_idx).filter(|&&(ds, _)| ds < end) {
                    buf.push_str(&markdown[pos..ds]);
                    pos = de;
                    *def_idx += 1;
                }
                buf.push_str(&markdown[pos..end]);
            };

        for u in uses {
            if let (Some(img), Some((ls, le))) = (&u.image, u.standalone_line) {
                append_slice_without_defs(&mut pending_text, cursor, ls, &mut def_idx);
                push_text_piece(&mut pieces, &mut pending_text);
                for d_img in deferred_images.drain(..) {
                    pieces.push(ChatMarkdownPiece::Image(d_img));
                }
                let fallback = {
                    let esc = to_chat_text(&u.alt_or_text);
                    if esc.is_empty() {
                        placeholder_md.clone()
                    } else {
                        esc
                    }
                };
                pieces.push(ChatMarkdownPiece::Image(ChatInlineImage {
                    image: img.clone(),
                    alt_text: u.alt_or_text,
                    fallback_markdown: fallback,
                }));
                cursor = le;
                continue;
            }

            append_slice_without_defs(&mut pending_text, cursor, u.start, &mut def_idx);
            if u.is_image {
                let esc = to_chat_text(&u.alt_or_text);
                if let Some(img) = u.image {
                    let fallback = if esc.is_empty() {
                        placeholder_md.clone()
                    } else {
                        esc
                    };
                    pending_text.push_str(&fallback);
                    deferred_images.push(ChatInlineImage {
                        image: img,
                        alt_text: u.alt_or_text,
                        fallback_markdown: String::new(),
                    });
                } else {
                    pending_text.push_str(&esc);
                }
            } else if u.alt_or_text == CHAT_IMAGE_PLACEHOLDER
                && u.url.len() >= 11
                && u.url.as_bytes()[..11].eq_ignore_ascii_case(b"data:image/")
            {
                pending_text.push_str(&placeholder_md);
            } else {
                pending_text.push_str(&to_chat_text(&u.alt_or_text));
            }
            cursor = u.end;
        }

        append_slice_without_defs(&mut pending_text, cursor, markdown.len(), &mut def_idx);
        push_text_piece(&mut pieces, &mut pending_text);
        for d_img in deferred_images {
            pieces.push(ChatMarkdownPiece::Image(d_img));
        }

        ChatMarkdownSplit {
            pieces,
            link_definitions_markdown: non_data_defs.join("\n"),
        }
    }
}

fn strip_leading_blank_lines(s: &str) -> &str {
    let mut rest = s;
    loop {
        let Some(nl) = rest.find('\n') else {
            return rest;
        };
        let line = rest[..nl].strip_suffix('\r').unwrap_or(&rest[..nl]);
        if line.bytes().all(|b| b == b' ' || b == b'\t') {
            rest = &rest[nl + 1..];
        } else {
            return rest;
        }
    }
}

// ============================================================================
// 5. MarkdownImageSize (#width=24..4096) & MarkdownVideo (#video / extensions)
// ============================================================================

/// Minimum permitted `#width=<px>` value.
pub const MIN_MARKDOWN_IMAGE_WIDTH_PX: u32 = 24;
/// Minimum interactive resize handle width.
pub const MIN_INTERACTIVE_IMAGE_WIDTH_PX: u32 = 48;
/// Maximum permitted `#width=<px>` value.
pub const MAX_MARKDOWN_IMAGE_WIDTH_PX: u32 = 4096;

/// Parsed result of [`parse_markdown_image_size`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMarkdownImageSize {
    /// URL with `#width=...` removed (preserving unrelated fragments).
    pub url: String,
    /// Validated width in `24..=4096`, if present.
    pub width: Option<u32>,
}

/// Parses a `#width` integer string in `24..=4096`.
pub fn parse_markdown_image_width(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 5 || !trimmed.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // At most five digits: the number always fits.
    let val = trimmed
        .bytes()
        .fold(0u32, |val, digit| val * 10 + u32::from(digit - b'0'));
    if (MIN_MARKDOWN_IMAGE_WIDTH_PX..=MAX_MARKDOWN_IMAGE_WIDTH_PX).contains(&val) {
        Some(val)
    } else {
        None
    }
}

/// Clamps a pixel width into `24..=4096` (or custom sub-bounds).
pub fn clamp_markdown_image_width(width: f64, min: Option<u32>, max: Option<u32>) -> u32 {
    let lo = min
        .unwrap_or(MIN_MARKDOWN_IMAGE_WIDTH_PX)
        .max(MIN_MARKDOWN_IMAGE_WIDTH_PX);
    // Node: Math.min(MAX, Math.max(min, max)) - the maximum wins over a
    // minimum above it.
    let hi = max
        .unwrap_or(MAX_MARKDOWN_IMAGE_WIDTH_PX)
        .max(lo)
        .min(MAX_MARKDOWN_IMAGE_WIDTH_PX);
    if !width.is_finite() {
        return lo;
    }
    // Node: Math.min(max, Math.max(min, Math.round(width))).
    width.round().max(f64::from(lo)).min(f64::from(hi)) as u32
}

/// Extracts `#width=24..4096` from a Markdown image URL while preserving other fragment params.
pub fn parse_markdown_image_size(raw_url: &str) -> ParsedMarkdownImageSize {
    if raw_url.is_empty() {
        return ParsedMarkdownImageSize {
            url: String::new(),
            width: None,
        };
    }
    let Some(hash_idx) = raw_url.find('#') else {
        return ParsedMarkdownImageSize {
            url: raw_url.to_owned(),
            width: None,
        };
    };
    let base = &raw_url[..hash_idx];
    let fragment = &raw_url[hash_idx + 1..];
    if fragment.is_empty() {
        return ParsedMarkdownImageSize {
            url: raw_url.to_owned(),
            width: None,
        };
    }

    let mut kept = Vec::new();
    let mut width = None;
    for part in fragment.split('&') {
        // Node: /^width=(\d{1,5})$/ - digits only, no white space around them.
        if let Some(val_str) = part.strip_prefix("width=") {
            let digits_only = val_str.bytes().all(|b| b.is_ascii_digit());
            if let Some(w) = parse_markdown_image_width(val_str).filter(|_| digits_only) {
                width = Some(w);
                continue;
            }
        }
        kept.push(part);
    }

    if width.is_none() {
        return ParsedMarkdownImageSize {
            url: raw_url.to_owned(),
            width: None,
        };
    }

    let clean_url = if kept.is_empty() {
        base.to_owned()
    } else {
        format!("{base}#{}", kept.join("&"))
    };
    ParsedMarkdownImageSize {
        url: clean_url,
        width,
    }
}

/// Sets or removes `#width=<px>` on `raw_url` while keeping unrelated fragments.
pub fn with_markdown_image_size(raw_url: &str, width: Option<u32>) -> String {
    if raw_url.is_empty() {
        return String::new();
    }
    let clean = parse_markdown_image_size(raw_url).url;
    let Some(w) = width else {
        return clean;
    };
    let clamped = clamp_markdown_image_width(f64::from(w), None, None);
    match clean.find('#') {
        None => format!("{clean}#width={clamped}"),
        Some(idx) if idx + 1 == clean.len() => format!("{clean}width={clamped}"),
        Some(_) => format!("{clean}&width={clamped}"),
    }
}

/// Supported browser-playable video extensions.
pub const VIDEO_FILE_EXTENSIONS: &[&str] = &["mp4", "webm", "mov", "ogv", "m4v"];
/// Upload placeholder prefix for videos.
pub const MARKDOWN_UPLOADING_VIDEO_URL_PREFIX: &str = "oneuptime-uploading-video-";

/// Parsed result of [`parse_markdown_video_url`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedMarkdownVideoUrl {
    /// True if recognized via `#video`, upload placeholder, or supported extension.
    pub is_video: bool,
    /// Playback URL with `#video` and `#width=...` removed.
    pub src: String,
    /// Canonical Markdown URL preserving `#video` if present, without `#width=...`.
    pub canonical_url: String,
    /// Optional explicit pixel width from `#width=<px>`.
    pub width: Option<u32>,
    /// Whether `#video` / `#video=1` / `#video=true` appeared in the fragment.
    pub has_video_fragment: bool,
}

fn is_video_fragment_token(part: &str) -> bool {
    part.eq_ignore_ascii_case("video")
        || part.eq_ignore_ascii_case("video=1")
        || part.eq_ignore_ascii_case("video=true")
}

/// Checks if the URL path ends with `.mp4`, `.webm`, `.mov`, `.ogv`, or `.m4v`.
pub fn has_video_file_extension(raw_url: &str) -> bool {
    if raw_url.is_empty() {
        return false;
    }
    let mut end = raw_url.len();
    if let Some(h) = raw_url.find('#') {
        end = end.min(h);
    }
    if let Some(q) = raw_url.find('?') {
        end = end.min(q);
    }
    let path = &raw_url[..end];
    let file_name = path.rsplit('/').next().unwrap_or(path);
    let Some(dot) = file_name.rfind('.') else {
        return false;
    };
    if dot == 0 || dot + 1 >= file_name.len() {
        return false;
    }
    let ext = &file_name[dot + 1..];
    VIDEO_FILE_EXTENSIONS
        .iter()
        .any(|&e| ext.eq_ignore_ascii_case(e))
}

/// Parses a Markdown media URL for `#video`, `#width=<px>`, and video extensions.
pub fn parse_markdown_video_url(raw_url: &str) -> ParsedMarkdownVideoUrl {
    if raw_url.is_empty() {
        return ParsedMarkdownVideoUrl {
            is_video: false,
            src: String::new(),
            canonical_url: String::new(),
            width: None,
            has_video_fragment: false,
        };
    }
    let sized = parse_markdown_image_size(raw_url);
    let canonical_url = sized.url;
    let mut has_video_fragment = false;
    let mut clean_src = canonical_url.clone();

    if let Some(hash_idx) = canonical_url.find('#') {
        let base = &canonical_url[..hash_idx];
        let fragment = &canonical_url[hash_idx + 1..];
        if !fragment.is_empty() {
            let mut kept = Vec::new();
            for part in fragment.split('&') {
                if is_video_fragment_token(part) {
                    has_video_fragment = true;
                } else {
                    kept.push(part);
                }
            }
            if has_video_fragment {
                clean_src = if kept.is_empty() {
                    base.to_owned()
                } else {
                    format!("{base}#{}", kept.join("&"))
                };
            }
        }
    }

    let is_video = has_video_fragment
        || canonical_url.starts_with(MARKDOWN_UPLOADING_VIDEO_URL_PREFIX)
        || has_video_file_extension(&clean_src);

    ParsedMarkdownVideoUrl {
        is_video,
        src: clean_src,
        canonical_url,
        width: sized.width,
        has_video_fragment,
    }
}

/// Convenience predicate for video URLs.
pub fn is_markdown_video_url(raw_url: &str) -> bool {
    parse_markdown_video_url(raw_url).is_video
}

/// Appends `#video` if not already present, preserving unrelated fragments.
pub fn with_markdown_video_fragment(raw_url: &str) -> String {
    if raw_url.is_empty() || parse_markdown_video_url(raw_url).has_video_fragment {
        return raw_url.to_owned();
    }
    match raw_url.find('#') {
        None => format!("{raw_url}#video"),
        Some(idx) if idx + 1 == raw_url.len() => format!("{raw_url}video"),
        Some(_) => format!("{raw_url}&video"),
    }
}

/// Resolves a browser MIME type or filename extension to a canonical supported video MIME.
pub fn resolve_video_mime_type(
    mime: Option<&str>,
    file_name: Option<&str>,
) -> Option<&'static str> {
    if let Some(raw_mime) = mime {
        let base = raw_mime
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if !base.is_empty() {
            return match base.as_str() {
                "video/mp4" | "video/x-m4v" => Some("video/mp4"),
                "video/webm" => Some("video/webm"),
                "video/quicktime" => Some("video/quicktime"),
                "video/ogg" => Some("video/ogg"),
                "application/octet-stream" => resolve_video_mime_from_ext(file_name),
                _ => None,
            };
        }
    }
    resolve_video_mime_from_ext(file_name)
}

fn resolve_video_mime_from_ext(file_name: Option<&str>) -> Option<&'static str> {
    let name = file_name?;
    let dot = name.rfind('.')?;
    if dot == 0 || dot + 1 >= name.len() {
        return None;
    }
    match name[dot + 1..].to_ascii_lowercase().as_str() {
        "mp4" | "m4v" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        "mov" => Some("video/quicktime"),
        "ogv" => Some("video/ogg"),
        _ => None,
    }
}
