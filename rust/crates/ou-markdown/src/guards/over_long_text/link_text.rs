//! Link-text, code-span, reference, bare-address, and unmatched-bracket
//! scanners for `OverLongText` (`Common/Utils/Markdown/OverLongText.ts`).

use super::{
    advance_utf16, char_at, get_character_end, get_escape_end, is_ascii_letter, is_line_terminator,
    is_space_or_tab, is_whitespace, retreat_utf16, OverLongTextParser, CUT_SEARCH_LENGTH,
    MAX_CROSSING_LINK_TEXTS, MAX_KEPT_SEPARATOR_LENGTH, MAX_LABEL_LENGTH, MAX_SCHEME_LENGTH,
    OVER_LONG_LINE_KEPT_LENGTH,
};
use std::collections::HashMap;

pub(super) const PLAIN_WINDOW_LENGTH: usize = OVER_LONG_LINE_KEPT_LENGTH + CUT_SEARCH_LENGTH;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LinkPart {
    Text,
    Autolink,
    BeforeDestination,
    RawDestination,
    AngleDestination,
    AfterDestination,
    Title,
    AfterTitle,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct LinkReading {
    pub(super) part: LinkPart,
    pub(super) is_inline: bool,
    pub(super) depth: usize,
    pub(super) closer: u8,
    pub(super) spaced: bool,
}

impl LinkReading {
    pub(super) const fn new() -> Self {
        Self {
            part: LinkPart::Text,
            is_inline: false,
            depth: 0,
            closer: 0,
            spaced: false,
        }
    }

    pub(super) const fn is_in_link(&self) -> bool {
        !matches!(self.part, LinkPart::Text)
    }
}

pub(super) fn starts_autolink(text: &str, index: usize, line_end: usize) -> bool {
    let bytes = text.as_bytes();
    if index + 1 >= line_end || !is_ascii_letter(bytes[index + 1]) {
        return false;
    }
    let limit = (index + MAX_SCHEME_LENGTH + 1).min(line_end.saturating_sub(1));
    for (at, &b) in bytes.iter().enumerate().take(limit + 1).skip(index + 2) {
        if b == b':' {
            return at - index > 2;
        }
        if !is_ascii_letter(b) && !b.is_ascii_digit() && !matches!(b, b'+' | b'.' | b'-') {
            return false;
        }
    }
    false
}

/// Reads one unit of a line (or a backslash and what it escapes) into
/// `reading` and returns the next byte offset.
pub(super) fn read_link_unit(
    text: &str,
    index: usize,
    line_end: usize,
    reading: &mut LinkReading,
) -> usize {
    let bytes = text.as_bytes();
    let ch = char_at(text, index);
    let next_char_end = index + ch.len_utf8();

    match reading.part {
        LinkPart::Text => {
            if ch == '\\' {
                return get_escape_end(text, index, line_end);
            }
            if ch == ']' && bytes.get(index + 1) == Some(&b'(') {
                reading.part = LinkPart::BeforeDestination;
                reading.is_inline = true;
                reading.depth = 0;
                reading.spaced = false;
                return index + 2;
            }
            if ch == '<' && starts_autolink(text, index, line_end) {
                reading.part = LinkPart::Autolink;
            }
            next_char_end
        }
        LinkPart::Autolink => {
            if ch == '>' {
                reading.part = LinkPart::Text;
                return next_char_end;
            }
            if ch == '<' || is_whitespace(ch) {
                reading.part = LinkPart::Text;
                return index;
            }
            next_char_end
        }
        LinkPart::BeforeDestination => {
            if is_whitespace(ch) {
                return next_char_end;
            }
            if ch == '<' {
                reading.part = LinkPart::AngleDestination;
                return next_char_end;
            }
            if ch == ')' && reading.is_inline {
                reading.part = LinkPart::Text;
                return next_char_end;
            }
            reading.part = LinkPart::RawDestination;
            index
        }
        LinkPart::RawDestination => {
            if is_whitespace(ch) {
                reading.part = LinkPart::AfterDestination;
                reading.spaced = false;
                return index;
            }
            if ch == '\\' {
                return if index + 1 < line_end && is_whitespace(char_at(text, index + 1)) {
                    index + 1
                } else {
                    get_escape_end(text, index, line_end)
                };
            }
            if reading.is_inline && ch == '(' {
                reading.depth += 1;
            } else if reading.is_inline && ch == ')' {
                if reading.depth == 0 {
                    reading.part = LinkPart::Text;
                } else {
                    reading.depth -= 1;
                }
            }
            next_char_end
        }
        LinkPart::AngleDestination => {
            if ch == '\\' {
                return get_escape_end(text, index, line_end);
            }
            if ch == '>' {
                reading.part = LinkPart::AfterDestination;
                reading.spaced = false;
            } else if ch == '<' {
                reading.part = LinkPart::Text;
            }
            next_char_end
        }
        LinkPart::AfterDestination => {
            if is_whitespace(ch) {
                reading.spaced = true;
                return next_char_end;
            }
            if reading.spaced && matches!(ch, '"' | '\'' | '(') {
                reading.part = LinkPart::Title;
                reading.closer = if ch == '(' { b')' } else { ch as u8 };
                return next_char_end;
            }
            reading.part = LinkPart::Text;
            if ch == ')' && reading.is_inline {
                next_char_end
            } else {
                index
            }
        }
        LinkPart::Title => {
            if ch == '\\' {
                return get_escape_end(text, index, line_end);
            }
            if ch as u32 == u32::from(reading.closer) {
                reading.part = LinkPart::AfterTitle;
            }
            next_char_end
        }
        LinkPart::AfterTitle => {
            if is_whitespace(ch) {
                return next_char_end;
            }
            reading.part = LinkPart::Text;
            if ch == ')' && reading.is_inline {
                next_char_end
            } else {
                index
            }
        }
    }
}

/// Amortized linear-time CommonMark backtick code-span search up to `end`.
pub(super) struct CodeSpanSearch<'a> {
    text: &'a str,
    end: usize,
    last_run_starts: Option<HashMap<usize, usize>>,
    searched_from: Option<usize>,
}

impl<'a> CodeSpanSearch<'a> {
    pub(super) const fn new(text: &'a str, end: usize) -> Self {
        Self {
            text,
            end,
            last_run_starts: None,
            searched_from: None,
        }
    }

    pub(super) fn backtick_run_end(&self, index: usize) -> usize {
        let bytes = self.text.as_bytes();
        let mut run_end = index;
        while run_end < self.end && bytes[run_end] == b'`' {
            run_end += 1;
        }
        run_end
    }

    pub(super) fn code_span_end(&mut self, index: usize) -> Option<usize> {
        let bytes = self.text.as_bytes();
        let run_end = self.backtick_run_end(index);
        let length = run_end - index;
        let is_known = self
            .searched_from
            .is_some_and(|from| self.last_run_starts.is_some() && index >= from);

        if is_known {
            let last_start = self
                .last_run_starts
                .as_ref()
                .and_then(|map| map.get(&length).copied());
            if !last_start.is_some_and(|start| start > index) {
                return None;
            }
        }

        let mut last_run_starts = HashMap::new();
        let mut at = run_end;
        while at < self.end {
            if bytes[at] != b'`' {
                at += 1;
                continue;
            }
            let next_run_end = self.backtick_run_end(at);
            if next_run_end - at == length {
                return Some(next_run_end);
            }
            if !is_known {
                last_run_starts.insert(next_run_end - at, at);
            }
            at = next_run_end;
        }

        if !is_known {
            self.last_run_starts = Some(last_run_starts);
            self.searched_from = Some(index);
        }
        None
    }

    pub(super) fn past_backticks(&mut self, index: usize) -> usize {
        self.code_span_end(index)
            .unwrap_or_else(|| self.backtick_run_end(index))
    }
}

fn is_image_bracket(text: &str, index: usize) -> bool {
    let bytes = text.as_bytes();
    index > 0 && bytes.get(index) == Some(&b'[') && bytes[index - 1] == b'!'
}

#[derive(Debug, Clone, Copy)]
pub(super) struct LinkTextAcross {
    pub(super) close: usize,
    pub(super) plain_before: usize,
    pub(super) plain_after: usize,
}

pub(super) struct LinkTextReading<'a> {
    pub(super) text: &'a str,
    pub(super) from: usize,
    pub(super) cut: usize,
    pub(super) end: usize,
    pub(super) line_end: usize,
}

pub(super) fn read_link_text_as_remark(
    reading: &LinkTextReading<'_>,
    mut is_read: impl FnMut() -> bool,
) -> Option<LinkTextAcross> {
    let text = reading.text;
    let bytes = text.as_bytes();
    let mut code_spans = CodeSpanSearch::new(text, reading.line_end);
    let mut depth = 0usize;
    let mut plain_before = reading.from;
    let mut plain_after: Option<usize> = None;
    let mut is_past_cut = false;
    let mut index = reading.from;

    while index < reading.end {
        if !is_past_cut && index >= reading.cut {
            if !is_read() {
                return None;
            }
            is_past_cut = true;
        }

        if depth == 0 && !is_image_bracket(text, index) {
            if index <= reading.cut {
                plain_before = index;
            }
            if index >= reading.cut && plain_after.is_none() {
                plain_after = Some(index);
            }
        }

        let b = bytes[index];
        if b == b'\\' {
            index = get_escape_end(text, index, reading.line_end);
            continue;
        }
        if b == b'`' {
            index = code_spans.past_backticks(index);
            continue;
        }
        if b == b'[' {
            depth += 1;
        } else if b == b']' {
            if depth == 0 {
                return (index >= reading.cut).then(|| LinkTextAcross {
                    close: index,
                    plain_before,
                    plain_after: plain_after.unwrap_or(index),
                });
            }
            if bytes.get(index + 1) == Some(&b'(') {
                return None;
            }
            depth -= 1;
        }

        index = get_character_end(text, index);
    }

    None
}

pub(super) fn read_link_text_as_marked(
    reading: &LinkTextReading<'_>,
    mut is_read: impl FnMut() -> bool,
) -> Option<LinkTextAcross> {
    let text = reading.text;
    let bytes = text.as_bytes();
    let window_start = retreat_utf16(text, reading.cut, PLAIN_WINDOW_LENGTH).max(reading.from);
    let window_end = advance_utf16(text, reading.cut, PLAIN_WINDOW_LENGTH).min(reading.line_end);
    let mut plain = vec![0u8; window_end.saturating_sub(window_start) + 1];

    let mut note_plain = |idx: usize, way: u8| {
        if idx >= window_start && idx <= window_end {
            plain[idx - window_start] |= way;
        }
    };

    let mut is_nested = false;
    let mut is_past_cut = false;
    let mut close: Option<usize> = None;
    let mut index = reading.from;

    while index < reading.end {
        if !is_past_cut && index >= reading.cut {
            if !is_read() {
                return None;
            }
            is_past_cut = true;
        }

        if !is_nested && !is_image_bracket(text, index) {
            note_plain(index, 1);
        }

        let b = bytes[index];
        if b == b'\\' {
            if index + 1 >= reading.end || is_line_terminator(char_at(text, index + 1)) {
                return None;
            }
            index = get_escape_end(text, index, reading.line_end);
            continue;
        }

        if b == b'`' && !is_nested {
            let mut closing = index + 1;
            while closing < reading.end && bytes[closing] != b'`' {
                closing += 1;
            }
            if closing >= reading.end {
                return None;
            }
            index = closing + 1;
            continue;
        }

        if b == b'[' {
            if is_nested {
                return None;
            }
            is_nested = true;
        } else if b == b']' {
            if !is_nested {
                close = Some(index);
                break;
            }
            is_nested = false;
        }

        index = get_character_end(text, index);
    }

    let close = close?;
    if close < reading.cut {
        return None;
    }

    let mut code_spans = CodeSpanSearch::new(text, close);
    index = reading.from;
    while index < close {
        note_plain(index, 2);
        let b = bytes[index];
        if b == b'\\' {
            index = get_escape_end(text, index, reading.line_end);
        } else if b == b'`' {
            index = code_spans.past_backticks(index);
        } else {
            index = get_character_end(text, index);
        }
    }
    note_plain(close, 2);

    let mut plain_before = reading.from;
    let mut plain_after = close;

    let back_start = reading.cut.min(window_end);
    if back_start >= window_start {
        for at in (window_start..=back_start).rev() {
            if plain[at - window_start] == 3 {
                plain_before = at;
                break;
            }
        }
    }

    let fwd_end = close.min(window_end);
    if reading.cut <= fwd_end {
        for at in reading.cut..=fwd_end {
            if plain[at - window_start] == 3 {
                plain_after = at;
                break;
            }
        }
    }

    Some(LinkTextAcross {
        close,
        plain_before,
        plain_after,
    })
}

pub(super) fn read_link_text(
    reading: &LinkTextReading<'_>,
    parser: OverLongTextParser,
    is_read: impl FnMut() -> bool,
) -> Option<LinkTextAcross> {
    match parser {
        OverLongTextParser::Remark => read_link_text_as_remark(reading, is_read),
        OverLongTextParser::Marked => read_link_text_as_marked(reading, is_read),
    }
}

fn reads_as_link_text(
    text: &str,
    from: usize,
    close: usize,
    line_end: usize,
    parser: OverLongTextParser,
) -> bool {
    let reading = LinkTextReading {
        text,
        from,
        cut: close,
        end: (close + 1).min(line_end),
        line_end,
    };
    read_link_text(&reading, parser, || true).is_some_and(|read| read.close == close)
}

/// Where the `]` closing a reference's label starting at `from` is (at most
/// `MAX_LABEL_LENGTH` UTF-16 code units, no unescaped `[`, not whitespace
/// alone; `from` itself for `[]`).
pub(super) fn read_label_close(text: &str, from: usize, end: usize) -> Option<usize> {
    let mut is_blank = true;
    let mut index = from;
    let mut units = 0usize;

    while index < end && units <= MAX_LABEL_LENGTH {
        let ch = char_at(text, index);
        if ch == '\\' {
            if index + 1 >= end {
                // JS: charCodeAt(index + 1) is NaN (not line terminator); skips past end.
                return None;
            }
            let escaped = char_at(text, index + 1);
            if is_line_terminator(escaped) {
                return None;
            }
            is_blank = false;
            units += 1 + escaped.len_utf16();
            index += 1 + escaped.len_utf8();
        } else if ch == '[' {
            return None;
        } else if ch == ']' {
            return (!(is_blank && index > from)).then_some(index);
        } else {
            if !is_whitespace(ch) {
                is_blank = false;
            }
            units += ch.len_utf16();
            index += ch.len_utf8();
        }
    }

    None
}

fn get_link_text_suffix_end(text: &str, close: usize, line_end: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let next = *bytes.get(close + 1)?;
    if close + 1 >= line_end {
        return None;
    }
    if next == b'(' {
        return Some(close + 2);
    }
    if next != b'[' {
        return None;
    }
    let label_close = read_label_close(text, close + 2, line_end)?;
    if label_close == close + 2 {
        return None;
    }
    if bytes[close + 2..label_close].contains(&b'`') {
        return None;
    }
    Some(label_close + 1)
}

pub(super) fn get_label_open(text: &str, start: usize) -> usize {
    if text.as_bytes().get(start) == Some(&b'[') {
        start
    } else {
        start + 1
    }
}

#[derive(Debug, Clone, Copy)]
pub(super) struct LinkAcross {
    pub(super) close: usize,
    pub(super) plain_before: usize,
    pub(super) plain_after: usize,
    pub(super) start: usize,
    pub(super) suffix_end: usize,
}

pub(super) struct FindLinkTextAcrossArgs<'a> {
    pub(super) text: &'a str,
    pub(super) opens: &'a [usize],
    pub(super) from: usize,
    pub(super) cut: usize,
    pub(super) end: usize,
    pub(super) line_end: usize,
    pub(super) parser: OverLongTextParser,
}

pub(super) fn find_link_text_across(args: &FindLinkTextAcrossArgs<'_>) -> Option<LinkAcross> {
    let mut read_past_cut = 0usize;

    for &start in args.opens {
        if start < args.from {
            continue;
        }
        let reading = LinkTextReading {
            text: args.text,
            from: get_label_open(args.text, start) + 1,
            cut: args.cut,
            end: args.end,
            line_end: args.line_end,
        };
        let read = read_link_text(&reading, args.parser, || {
            read_past_cut += 1;
            read_past_cut <= MAX_CROSSING_LINK_TEXTS
        });

        if let Some(read) = read {
            if let Some(suffix_end) = get_link_text_suffix_end(args.text, read.close, args.line_end)
            {
                return Some(LinkAcross {
                    close: read.close,
                    plain_before: read.plain_before,
                    plain_after: read.plain_after,
                    start,
                    suffix_end,
                });
            }
        }

        if read_past_cut >= MAX_CROSSING_LINK_TEXTS {
            return None;
        }
    }

    None
}

pub(super) fn get_reference_end_across_start(
    text: &str,
    opens: &[usize],
    middle_start: usize,
    middle_end: usize,
    line_end: usize,
) -> Option<usize> {
    let bytes = text.as_bytes();
    let open = if middle_start > 0
        && bytes.get(middle_start) == Some(&b'[')
        && bytes[middle_start - 1] == b']'
    {
        middle_start
    } else {
        *opens.last()?
    };

    let close = read_label_close(text, open + 1, line_end)?;
    if close < middle_start {
        return None;
    }

    let mut end = close + 1;
    if end < line_end && bytes[end] == b'[' {
        if let Some(label_close) = read_label_close(text, end + 1, line_end) {
            end = label_close + 1;
        }
    }

    (end <= middle_end).then_some(end)
}

#[derive(Debug, Clone, Copy)]
pub(super) enum ReferenceAcrossEnd {
    KeepFrom(usize),
    FullText {
        text_start: usize,
        text_close: usize,
    },
}

pub(super) struct ReferenceAcrossEndArgs<'a> {
    pub(super) text: &'a str,
    pub(super) top: Option<usize>,
    pub(super) last_closed_start: Option<usize>,
    pub(super) last_closed_end: Option<usize>,
    pub(super) position: usize,
    pub(super) middle_end: usize,
    pub(super) line_end: usize,
    pub(super) parser: OverLongTextParser,
}

pub(super) fn get_reference_across_end(
    args: &ReferenceAcrossEndArgs<'_>,
) -> Option<ReferenceAcrossEnd> {
    let text = args.text;
    let bytes = text.as_bytes();

    for label_part_opt in [Some(args.middle_end), args.top] {
        let Some(label_part) = label_part_opt else {
            continue;
        };
        let (Some(last_closed_start), Some(last_closed_end)) =
            (args.last_closed_start, args.last_closed_end)
        else {
            continue;
        };
        if label_part >= args.line_end
            || bytes[label_part] != b'['
            || last_closed_end + 1 != label_part
            || last_closed_start < args.position
        {
            continue;
        }

        let Some(label_close) = read_label_close(text, label_part + 1, args.line_end) else {
            continue;
        };
        let text_open = get_label_open(text, last_closed_start);

        if label_close == label_part + 1 {
            if read_label_close(text, text_open + 1, label_part) == Some(label_part - 1) {
                return Some(ReferenceAcrossEnd::KeepFrom(last_closed_start));
            }
        } else if reads_as_link_text(
            text,
            text_open + 1,
            label_part - 1,
            args.line_end,
            args.parser,
        ) {
            return Some(ReferenceAcrossEnd::FullText {
                text_start: last_closed_start,
                text_close: label_part - 1,
            });
        }
    }

    if let Some(top) = args.top {
        if top >= args.position {
            if let Some(close) =
                read_label_close(text, get_label_open(text, top) + 1, args.line_end)
            {
                if close >= args.middle_end {
                    return Some(ReferenceAcrossEnd::KeepFrom(top));
                }
            }
        }
    }

    None
}

const ADDRESS_SCHEMES: &[&str] = &["https://", "http://", "ftp://", "www."];

const fn is_domain_byte(b: u8) -> bool {
    is_ascii_letter(b) || b.is_ascii_digit() || b == b'-' || b == b'.'
}

fn get_address_scheme_at(text: &str, index: usize, line_end: usize) -> Option<&'static str> {
    let bytes = text.as_bytes();
    let first = bytes.get(index)? | 0x20;
    if !matches!(first, b'h' | b'f' | b'w') {
        return None;
    }
    for &scheme in ADDRESS_SCHEMES {
        let end = index + scheme.len();
        if end < line_end
            && bytes[index..end].eq_ignore_ascii_case(scheme.as_bytes())
            && is_domain_byte(bytes[end])
            && bytes[end] != b'.'
        {
            return Some(scheme);
        }
    }
    None
}

/// Keeps the start (scheme, domain, optional `/`) of a bare address crossing `cut`.
pub(super) fn find_address_across_end(
    text: &str,
    from: usize,
    cut: usize,
    line_end: usize,
) -> Option<(usize, usize)> {
    if cut <= from || cut >= line_end {
        return None;
    }
    let before_cut = text[..cut].chars().next_back()?;
    if is_whitespace(before_cut) || is_whitespace(char_at(text, cut)) {
        return None;
    }

    let mut word_start = cut - before_cut.len_utf8();
    while word_start > from {
        let Some(prev) = text[from..word_start].chars().next_back() else {
            break;
        };
        if is_whitespace(prev) {
            break;
        }
        word_start -= prev.len_utf8();
    }

    if word_start == from {
        let prev_before_from = text[..from].chars().next_back();
        if prev_before_from.is_none_or(|ch| !is_whitespace(ch)) {
            return None;
        }
    }

    let bytes = text.as_bytes();
    if bytes[word_start..cut]
        .iter()
        .any(|&b| b == b'`' || b == b'<')
    {
        return None;
    }

    for (rel, _) in text[word_start..cut].char_indices() {
        let idx = word_start + rel;
        let Some(scheme) = get_address_scheme_at(text, idx, line_end) else {
            continue;
        };
        let mut keep_end = idx + scheme.len();
        let domain_limit = cut.min(keep_end + MAX_KEPT_SEPARATOR_LENGTH);
        while keep_end < domain_limit && is_domain_byte(bytes[keep_end]) {
            keep_end += 1;
        }
        if keep_end < cut && bytes[keep_end] == b'/' {
            keep_end += 1;
        }
        let start = if idx == word_start && idx > from {
            // Back up over the whitespace character right before `word_start`.
            let ws = text[from..idx]
                .chars()
                .next_back()
                .map_or(0, char::len_utf8);
            idx - ws
        } else {
            idx
        };
        return Some((start, keep_end.min(cut)));
    }

    None
}

/// Where the address of a link reference definition on the line starting at
/// `line_start` begins (right after `]:`), or `None`.
pub(super) fn read_definition_start(text: &str, line_start: usize, limit: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut index = line_start;

    loop {
        while index < limit && is_space_or_tab(bytes[index]) {
            index += 1;
        }
        if index < limit && bytes[index] == b'>' {
            index += 1;
            continue;
        }

        let mut marker_end = index;
        while marker_end < limit && bytes[marker_end].is_ascii_digit() {
            marker_end += 1;
        }
        let marker = bytes.get(marker_end).copied();
        let is_bullet = marker_end == index && matches!(marker, Some(b'-' | b'+' | b'*'));
        let is_number = marker_end > index && matches!(marker, Some(b'.' | b')'));

        if marker_end + 1 < limit
            && (is_bullet || is_number)
            && is_space_or_tab(bytes[marker_end + 1])
        {
            index = marker_end + 1;
            continue;
        }
        break;
    }

    if index >= limit || bytes[index] != b'[' {
        return None;
    }

    let mut at = index + 1;
    while at < limit {
        match bytes[at] {
            b'\\' => at = get_escape_end(text, at, limit),
            b'[' => return None,
            b']' => {
                return (at + 1 < limit && bytes[at + 1] == b':').then_some(at + 2);
            }
            _ => at = get_character_end(text, at),
        }
    }

    None
}

/// Counts `]` in `text[from..end]` that close no `[` of their own (outside code
/// spans and escapes).
pub(super) fn count_unmatched_closers(
    text: &str,
    from: usize,
    end: usize,
    line_end: usize,
) -> usize {
    let bytes = text.as_bytes();
    let mut code_spans = CodeSpanSearch::new(text, line_end);
    let mut open = 0usize;
    let mut unmatched = 0usize;
    let mut index = from;

    while index < end {
        match bytes[index] {
            b'\\' => {
                index = get_escape_end(text, index, line_end);
                continue;
            }
            b'`' => {
                index = code_spans.past_backticks(index);
                continue;
            }
            b'[' => open += 1,
            b']' => {
                if open > 0 {
                    open -= 1;
                } else {
                    unmatched += 1;
                }
            }
            _ => {}
        }
        index = get_character_end(text, index);
    }

    unmatched
}
