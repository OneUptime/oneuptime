//! Link label, destination, title, and reference-definition scanners for `MarkdownDataUrls`.

use super::parser::{get_thematic_tail, is_thematic_break_at};
use super::{
    is_ascii_punctuation, is_line_ending, is_space_or_tab, is_whitespace, unescape_backslashes,
    ContentLine, MAX_DESTINATION_PARENTHESIS_DEPTH, MAX_LINK_LABEL_LENGTH,
};
use std::collections::HashMap;

// ---------------------------------------------------------------------------
// LeafText
// ---------------------------------------------------------------------------

pub(in super::super) struct LeafText {
    pub(in super::super) text: String,
    lines: Vec<ContentLine>,
    line_starts: Vec<usize>,
}

impl LeafText {
    pub(in super::super) fn new(source: &str, lines: &[ContentLine]) -> Self {
        let mut line_starts = Vec::with_capacity(lines.len());
        let mut text = String::new();
        for (i, line) in lines.iter().enumerate() {
            if i > 0 {
                text.push('\n');
            }
            line_starts.push(text.len());
            text.push_str(&source[line.start..line.end]);
        }
        Self {
            text,
            lines: lines.to_vec(),
            line_starts,
        }
    }

    pub(in super::super) fn to_source(&self, pos: usize) -> usize {
        let idx = self.line_index_of(pos);
        let line = self.lines[idx];
        (line.start + (pos - self.line_starts[idx])).min(line.end)
    }

    pub(super) fn lines_from(&self, pos: usize) -> Vec<ContentLine> {
        if pos >= self.text.len() {
            return Vec::new();
        }
        self.lines[self.line_index_of(pos)..].to_vec()
    }

    pub(in super::super) fn line_index_of(&self, pos: usize) -> usize {
        let mut low = 0usize;
        let mut high = self.line_starts.len().saturating_sub(1);
        while low < high {
            let mid = (low + high + 1) >> 1;
            if self.line_starts[mid] <= pos {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        low
    }
}

// ---------------------------------------------------------------------------
// Link labels, destinations, titles, definitions
// ---------------------------------------------------------------------------

pub(in super::super) struct ScannedLabel {
    pub(in super::super) content_start: usize,
    pub(in super::super) content_end: usize,
    pub(in super::super) end: usize,
}

pub(in super::super) fn scan_link_label(text: &str, pos: usize) -> Option<ScannedLabel> {
    let bytes = text.as_bytes();
    let mut idx = pos + 1;
    let mut units = 0usize;

    while idx < bytes.len() && units <= MAX_LINK_LABEL_LENGTH {
        let b = bytes[idx];
        if b == b'\\' && idx + 1 < bytes.len() {
            if is_ascii_punctuation(bytes[idx + 1]) {
                units += 2;
                idx += 2;
            } else {
                units += 1;
                idx += 1;
            }
            continue;
        }
        if b == b'[' {
            return None;
        }
        if b == b']' {
            return Some(ScannedLabel {
                content_start: pos + 1,
                content_end: idx,
                end: idx + 1,
            });
        }
        let ch = text[idx..].chars().next().unwrap_or('\0');
        units += ch.len_utf16();
        idx += ch.len_utf8();
    }

    None
}

pub(in super::super) fn is_valid_label(text: &str, start: usize, end: usize) -> bool {
    let bytes = text.as_bytes();
    let mut has_content = false;
    let mut units = 0usize;
    let mut idx = start;

    while idx < end {
        let b = bytes[idx];
        if b == b'\\' {
            has_content = true;
            if idx + 1 < end {
                let next_ch = text[idx + 1..end].chars().next().unwrap_or('\0');
                units += 1 + next_ch.len_utf16();
                idx += 1 + next_ch.len_utf8();
            } else {
                units += 1;
                idx += 1;
            }
            if units > MAX_LINK_LABEL_LENGTH {
                return false;
            }
            continue;
        }
        if b == b'[' || b == b']' {
            return false;
        }
        if !is_whitespace(b) {
            has_content = true;
        }
        let ch = text[idx..end].chars().next().unwrap_or('\0');
        units += ch.len_utf16();
        if units > MAX_LINK_LABEL_LENGTH {
            return false;
        }
        idx += ch.len_utf8();
    }

    has_content
}

pub(in super::super) fn skip_spaces_and_tabs(bytes: &[u8], mut pos: usize) -> usize {
    while pos < bytes.len() && is_space_or_tab(bytes[pos]) {
        pos += 1;
    }
    pos
}

pub(in super::super) fn skip_spaces_tabs_and_one_lf(bytes: &[u8], pos: usize) -> usize {
    let mut idx = skip_spaces_and_tabs(bytes, pos);
    if idx < bytes.len() && bytes[idx] == b'\n' {
        idx = skip_spaces_and_tabs(bytes, idx + 1);
    }
    idx
}

pub(in super::super) struct ScannedDestination {
    pub(in super::super) start: usize,
    pub(in super::super) end: usize,
    pub(in super::super) url: String,
}

pub(in super::super) fn scan_destination(text: &str, pos: usize) -> Option<ScannedDestination> {
    let bytes = text.as_bytes();
    if bytes.get(pos) == Some(&b'<') {
        let mut idx = pos + 1;
        while idx < bytes.len() {
            let b = bytes[idx];
            if b == b'\\' && idx + 1 < bytes.len() {
                idx += if is_ascii_punctuation(bytes[idx + 1]) {
                    2
                } else {
                    1
                };
                continue;
            }
            if b == b'>' {
                return Some(ScannedDestination {
                    start: pos,
                    end: idx + 1,
                    url: unescape_backslashes(&text[pos + 1..idx]),
                });
            }
            if b == b'<' || is_line_ending(b) {
                return None;
            }
            idx += 1;
        }
        return None;
    }

    let mut idx = pos;
    let mut depth = 0usize;
    while idx < bytes.len() {
        let b = bytes[idx];
        if b == b'\\' && idx + 1 < bytes.len() && is_ascii_punctuation(bytes[idx + 1]) {
            idx += 2;
            continue;
        }
        if b == b'(' {
            depth += 1;
            if depth > MAX_DESTINATION_PARENTHESIS_DEPTH {
                return None;
            }
        } else if b == b')' {
            if depth == 0 {
                break;
            }
            depth -= 1;
        } else if b <= b' ' || b == 0x7f {
            break;
        }
        idx += 1;
    }

    if idx == pos || depth != 0 {
        return None;
    }
    Some(ScannedDestination {
        start: pos,
        end: idx,
        url: unescape_backslashes(&text[pos..idx]),
    })
}

pub(in super::super) struct TitleScanner<'a> {
    text: &'a str,
    /// Where each `"`, `'` or `)` is that no backslash escapes, once one is looked for.
    closers: HashMap<u8, Vec<usize>>,
}

impl<'a> TitleScanner<'a> {
    pub(in super::super) fn new(text: &'a str) -> Self {
        Self {
            text,
            closers: HashMap::new(),
        }
    }

    pub(in super::super) fn scan(&mut self, pos: usize) -> Option<usize> {
        let bytes = self.text.as_bytes();
        let closer = match *bytes.get(pos)? {
            quote @ (b'"' | b'\'') => quote,
            b'(' => b')',
            _ => return None,
        };
        let closers = self
            .closers
            .entry(closer)
            .or_insert_with(|| unescaped(bytes, closer));
        let next = closers.partition_point(|&place| place <= pos);
        closers.get(next).map(|place| place + 1)
    }
}

/// Where each `byte` in `bytes` is that no backslash escapes.
fn unescaped(bytes: &[u8], byte: u8) -> Vec<usize> {
    let mut places = Vec::new();
    let mut idx = 0usize;
    while idx < bytes.len() {
        if bytes[idx] == b'\\'
            && bytes
                .get(idx + 1)
                .copied()
                .is_some_and(is_ascii_punctuation)
        {
            idx += 2;
            continue;
        }
        if bytes[idx] == byte {
            places.push(idx);
        }
        idx += 1;
    }
    places
}

pub(super) struct ParsedDefinition {
    pub(super) label_start: usize,
    pub(super) label_end: usize,
    pub(super) destination_start: usize,
    pub(super) destination_end: usize,
    pub(super) url: String,
    pub(super) last_line_end: usize,
    pub(super) end: usize,
}

pub(super) fn parse_definition(
    text: &str,
    titles: &mut TitleScanner<'_>,
    pos: usize,
) -> Option<ParsedDefinition> {
    let bytes = text.as_bytes();
    let label = scan_link_label(text, pos)?;
    if !is_valid_label(text, label.content_start, label.content_end)
        || bytes.get(label.end) != Some(&b':')
    {
        return None;
    }

    let dest_start = skip_spaces_tabs_and_one_lf(bytes, label.end + 1);
    let dest = scan_destination(text, dest_start)?;

    let line_end_after = |from: usize| -> Option<usize> {
        let e = skip_spaces_and_tabs(bytes, from);
        (e >= bytes.len() || bytes[e] == b'\n').then_some(e)
    };

    let title_start = skip_spaces_tabs_and_one_lf(bytes, dest.end);
    let mut last_line_end = None;
    if title_start > dest.end {
        if let Some(title_end) = titles.scan(title_start) {
            last_line_end = line_end_after(title_end);
        }
    }
    if last_line_end.is_none() {
        last_line_end = line_end_after(dest.end);
    }
    let last_line_end = last_line_end?;

    Some(ParsedDefinition {
        label_start: label.content_start,
        label_end: label.content_end,
        destination_start: dest.start,
        destination_end: dest.end,
        url: dest.url,
        last_line_end,
        end: (last_line_end + 1).min(text.len()),
    })
}

/// Whether `source[start..end]`, if placed at the start of a text, could start
/// a non-paragraph block (`startsBlockOnItsOwn` in Node).
pub(in super::super) fn starts_block_on_its_own(source: &str, start: usize, end: usize) -> bool {
    let bytes = source.as_bytes();
    if start >= end {
        return false;
    }
    let b = bytes[start];
    if matches!(b, b'>' | b'#' | b'`' | b'~' | b'<') {
        return true;
    }
    if matches!(b, b'*' | b'+' | b'-') && (start + 1 >= end || is_space_or_tab(bytes[start + 1])) {
        return true;
    }
    if b.is_ascii_digit() {
        let mut cur = start;
        while cur < end && cur - start < 9 && bytes[cur].is_ascii_digit() {
            cur += 1;
        }
        if cur < end
            && matches!(bytes[cur], b'.' | b')')
            && (cur + 1 >= end || is_space_or_tab(bytes[cur + 1]))
        {
            return true;
        }
    }
    if is_thematic_break_at(bytes, start, end, get_thematic_tail(bytes, start, end)) {
        return true;
    }
    bytes[start..end].contains(&b'|')
}
