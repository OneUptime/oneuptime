//! `marked`-specific line and list-item work accounting for `SlowMarkdown`
//! (`Common/Utils/Markdown/SlowMarkdown.ts`, issues #7228, #7598, #7599).

use super::{
    get_fence_opening, is_ascii_punctuation, is_space_or_tab, is_whitespace_or_nothing,
    is_word_char_at, starts_with_www, Fence, InlineCounting,
};
use crate::fit::utf16_len;
use ou_config::js::is_whitespace as is_js_whitespace;

/// Cost of one masked item (`[label](...)`, `[ref]`, `<...>`, `\p`) as a share
/// of a look-ahead character (a copy of its unit).
pub const MARKED_MASKED_ITEM_SHARE: usize = 16;
/// Longest CommonMark link label counted as closing for `marked`.
pub const MAX_MARKED_LABEL_LENGTH: usize = 999;
/// Multiple of a line's length that all unclosed link tails on the line may
/// scan before later tails count as not closing.
pub const MARKED_TAIL_READING_SHARE: usize = 8;
/// Cost of one line of text in a list item as a share of a look-ahead character
/// (half of the item on average, for `marked`'s setext-heading scan).
pub const MARKED_LIST_LINE_SHARE: usize = 2;

/// What one line costs `marked` as the first line of its unit (`getMarkedLineWork`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MarkedLineWork {
    /// Characters `marked` looks ahead from through the rest of the unit.
    pub characters: usize,
    /// Items `marked` masks with a copy of the unit (`MARKED_MASKED_ITEM_SHARE`).
    pub masked_items: usize,
    /// Work that does not grow with the unit (word punctuation, link tails, email runs).
    pub work: usize,
    /// Whether the line is a link reference definition `marked` consumes whole.
    pub is_definition: bool,
}

#[derive(Debug, Clone)]
pub(super) struct UnitWork {
    pub(super) characters: usize,
    pub(super) masked_items: usize,
    pub(super) work: usize,
    pub(super) is_less_than_open: bool,
    pub(super) may_define: bool,
}

impl UnitWork {
    pub(super) const fn new() -> Self {
        Self {
            characters: 0,
            masked_items: 0,
            work: 0,
            is_less_than_open: false,
            may_define: true,
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct MarkedListItem {
    quote_markers: usize,
    text_column: Option<usize>,
    fence: Option<Fence>,
    lines: usize,
    length: usize,
}

#[derive(Debug, Clone)]
pub(super) struct MarkedListContext {
    pub(super) quote_markers: usize,
    least_column: usize,
    pub(super) item: Option<MarkedListItem>,
}

struct TailReading {
    left: isize,
}

const fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

fn char_at(text: &str, index: usize) -> char {
    text[index..].chars().next().unwrap_or('\0')
}

fn advance_utf16_clamped(text: &str, from: usize, units: usize, end: usize) -> usize {
    let mut taken = 0usize;
    for (rel, ch) in text[from..end].char_indices() {
        let len = ch.len_utf16();
        if taken + len > units {
            return from + rel;
        }
        taken += len;
    }
    end
}

const fn is_marked_email_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'/'
                | b'='
                | b'?'
                | b'_'
                | b'`'
                | b'{'
                | b'|'
                | b'}'
                | b'~'
        )
}

const fn is_marked_domain_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
}

/// Byte length of the character at `index` (after `\`) if `marked` masks the
/// escape (punctuation or symbol of any Unicode script), or `None`.
fn get_escaped_byte_len(text: &str, index: usize, end: usize) -> Option<usize> {
    if index >= end {
        return None;
    }
    let ch = char_at(text, index);
    crate::unicode::is_js_punctuation_or_symbol(ch).then_some(ch.len_utf8())
}

fn is_marked_escape(text: &str, index: usize, end: usize) -> bool {
    index + 1 < end && !is_line_terminator(char_at(text, index + 1))
}

fn read_closed_label(text: &str, open: usize, end: usize) -> Option<usize> {
    let mut index = open + 1;
    let mut units = 0usize;

    while index < end && units <= MAX_MARKED_LABEL_LENGTH {
        let ch = char_at(text, index);
        if ch == ']' {
            return Some(index);
        }
        if ch == '[' || ch == '`' || (ch == '\\' && !is_marked_escape(text, index, end)) {
            return None;
        }
        if ch == '\\' {
            let escaped = char_at(text, index + 1);
            units += 1 + escaped.len_utf16();
            index += 1 + escaped.len_utf8();
        } else {
            units += ch.len_utf16();
            index += ch.len_utf8();
        }
    }

    None
}

fn read_closed_link_label(text: &str, open: usize, end: usize) -> Option<usize> {
    let mut is_in_group = false;
    let mut index = open + 1;
    let mut units = 0usize;

    while index < end && units <= MAX_MARKED_LABEL_LENGTH {
        let ch = char_at(text, index);
        if ch == ']' {
            if !is_in_group {
                return Some(index);
            }
            is_in_group = false;
            units += 1;
            index += 1;
        } else if ch == '[' {
            if is_in_group {
                return None;
            }
            is_in_group = true;
            units += 1;
            index += 1;
        } else if ch == '`' || (ch == '\\' && !is_marked_escape(text, index, end)) {
            return None;
        } else if ch == '\\' {
            let escaped = char_at(text, index + 1);
            units += 1 + escaped.len_utf16();
            index += 1 + escaped.len_utf8();
        } else {
            units += ch.len_utf16();
            index += ch.len_utf8();
        }
    }

    None
}

fn read_title_end(text: &str, open: usize, end: usize, is_in_link: bool) -> Option<usize> {
    if open >= end {
        return None;
    }
    let bytes = text.as_bytes();
    let opener = bytes[open];
    if !matches!(opener, b'"' | b'\'' | b'(') {
        return None;
    }
    let closer = if opener == b'(' { b')' } else { opener };
    let escapes = is_in_link || opener == b'"';

    let mut index = open + 1;
    while index < end {
        let ch = char_at(text, index);
        if ch == '\\' && escapes {
            if index + 1 >= end {
                return None;
            }
            index += 1 + char_at(text, index + 1).len_utf8();
            continue;
        }
        if ch as u32 == u32::from(closer) {
            return Some(index + 1);
        }
        if ch == '(' && opener == b'(' && !is_in_link {
            return None;
        }
        index += ch.len_utf8();
    }

    None
}

fn read_link_tail(text: &str, open: usize, end: usize, reading: &mut TailReading) -> Option<usize> {
    let budget = reading.left.max(0) as usize;
    let limit = advance_utf16_clamped(text, open + 1, budget, end);

    let finish =
        |reading: &mut TailReading, tail_end: Option<usize>, read_to: usize, extra: usize| {
            let consumed = utf16_len(&text[open..read_to]) + extra;
            reading.left -= consumed as isize;
            tail_end
        };

    let mut index = open + 1;
    while index < limit {
        let ch = char_at(text, index);
        if !is_js_whitespace(ch) {
            break;
        }
        index += ch.len_utf8();
    }
    let has_space_before = index > open + 1;

    if index < limit && text.as_bytes()[index] == b'<' {
        index += 1;
        loop {
            if index >= limit {
                return finish(reading, None, limit, 0);
            }
            let ch = char_at(text, index);
            if ch == '\\' {
                if !is_marked_escape(text, index, end) {
                    return finish(reading, None, index + 1, 0);
                }
                index += 1 + char_at(text, index + 1).len_utf8();
                continue;
            }
            if ch == '<' {
                return finish(reading, None, index + 1, 0);
            }
            index += ch.len_utf8();
            if ch == '>' {
                break;
            }
        }
    } else {
        let mut depth = 0usize;
        while index < limit {
            let ch = char_at(text, index);
            if is_js_whitespace(ch) || (ch as u32) < 0x20 {
                break;
            }
            if ch == '\\' && index + 1 < limit {
                let escaped = char_at(text, index + 1);
                if is_js_whitespace(escaped) || (escaped as u32) < 0x20 {
                    index += 1;
                } else {
                    index += 1 + escaped.len_utf8();
                }
                continue;
            }
            if ch == '(' {
                depth += 1;
            } else if ch == ')' {
                if depth == 0 {
                    let result = (!has_space_before).then_some(index + 1);
                    return finish(reading, result, index + 1, 0);
                }
                depth -= 1;
            }
            index += ch.len_utf8();
        }
        if depth != 0 {
            return finish(reading, None, index, 0);
        }
    }

    let mut after_space = index;
    while after_space < limit {
        let ch = char_at(text, after_space);
        if !is_js_whitespace(ch) {
            break;
        }
        after_space += ch.len_utf8();
    }

    if after_space < limit && text.as_bytes()[after_space] == b')' {
        return finish(reading, Some(after_space + 1), after_space + 1, 0);
    }

    let opener = (after_space < limit).then(|| text.as_bytes()[after_space]);
    if after_space == index || !matches!(opener, Some(b'"' | b'\'' | b'(')) {
        return finish(reading, None, after_space, 0);
    }

    let Some(mut title_end) = read_title_end(text, after_space, limit, true) else {
        return finish(reading, None, limit, 0);
    };

    while title_end < limit {
        let ch = char_at(text, title_end);
        if !is_js_whitespace(ch) {
            break;
        }
        title_end += ch.len_utf8();
    }

    if title_end < limit && text.as_bytes()[title_end] == b')' {
        finish(reading, Some(title_end + 1), title_end + 1, 0)
    } else if title_end < limit {
        finish(
            reading,
            None,
            title_end + char_at(text, title_end).len_utf8(),
            0,
        )
    } else {
        finish(reading, None, title_end, 1)
    }
}

/// Where the link or image whose `[` is at `open` ends for `marked`, or `None`.
pub fn get_marked_link_end(text: &str, open: usize, end: usize) -> Option<usize> {
    let close =
        read_closed_label(text, open, end).or_else(|| read_closed_link_label(text, open, end))?;
    if close + 1 >= end || text.as_bytes()[close + 1] != b'(' {
        return None;
    }
    let mut reading = TailReading {
        left: isize::MAX / 2,
    };
    read_link_tail(text, close + 1, end, &mut reading)
}

/// Where the address of a link reference definition `text[start..end]` starts
/// when `marked` consumes it whole, or `None`.
pub fn get_marked_definition_address_start(text: &str, start: usize, end: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    if start >= end || bytes[start] != b'[' {
        return None;
    }
    let close = read_closed_label(text, start, end)?;
    if close + 1 >= end || bytes[close + 1] != b':' {
        return None;
    }

    let has_text = text[start + 1..close]
        .chars()
        .any(|ch| !is_js_whitespace(ch));
    if !has_text {
        return None;
    }

    let mut index = close + 2;
    while index < end && bytes[index] == b' ' {
        index += 1;
    }
    let address_start = index;
    if index >= end {
        return None;
    }

    if bytes[index] == b'<' {
        index += 1;
        while index < end && bytes[index] != b'>' {
            let ch = char_at(text, index);
            if is_line_terminator(ch) {
                return None;
            }
            index += ch.len_utf8();
        }
        if index >= end {
            return None;
        }
        index += 1;
    } else {
        while index < end {
            let ch = char_at(text, index);
            if is_js_whitespace(ch) {
                break;
            }
            index += ch.len_utf8();
        }
    }

    let mut after_spaces = index;
    while after_spaces < end && bytes[after_spaces] == b' ' {
        after_spaces += 1;
    }
    if after_spaces >= end {
        return Some(address_start);
    }
    if after_spaces == index {
        return None;
    }

    let mut title_end = read_title_end(text, after_spaces, end, false)?;
    while title_end < end && bytes[title_end] == b' ' {
        title_end += 1;
    }
    (title_end >= end).then_some(address_start)
}

pub(super) fn read_marked_line(
    text: &str,
    start: usize,
    end: usize,
    counting: InlineCounting,
    unit: &mut UnitWork,
) {
    unit.may_define =
        unit.may_define && get_marked_definition_address_start(text, start, end).is_some();
    if unit.may_define {
        unit.work += utf16_len(&text[start..end]);
        return;
    }

    let bytes = text.as_bytes();
    let mut skip_from: Option<usize> = None;
    let mut skip_to: usize = end;
    let mut pending_skip_from: Option<usize> = None;
    let mut pending_skip_to: usize = end;
    let mut word_start = start;
    let mut word_punctuation = 0usize;
    let mut uncounted_close: Option<usize> = None;
    let mut outer_uncounted_close: Option<usize> = None;
    let mut link_label_end: Option<usize> = None;
    let mut email_run_start = start;
    let mut inline_from = start;
    let mut reference_end: Option<usize> = None;
    let mut was_label_of_text = false;
    let mut tail_reading = TailReading {
        left: (MARKED_TAIL_READING_SHARE * utf16_len(&text[start..end])) as isize,
    };

    let mut index = start;
    while index < end {
        if skip_from == Some(index) {
            unit.work += utf16_len(&text[index..skip_to]);
            index = skip_to;
            email_run_start = index;
            inline_from = index;
            skip_from = pending_skip_from.filter(|&pf| pf >= index);
            skip_to = pending_skip_to;
            pending_skip_from = None;
            continue;
        }

        let ch = char_at(text, index);
        let ch_len = ch.len_utf8();
        let ascii_byte = (ch.is_ascii()).then_some(ch as u8);

        if ascii_byte.is_some_and(is_space_or_tab) {
            unit.work += word_punctuation * utf16_len(&text[word_start..index]);
            word_start = index + 1;
            word_punctuation = 0;
        } else if uncounted_close == Some(index) {
            uncounted_close = outer_uncounted_close;
            outer_uncounted_close = None;
        } else if ascii_byte.is_some_and(is_ascii_punctuation) {
            word_punctuation += 1;
        }

        if link_label_end.is_some_and(|lle| index > lle) {
            link_label_end = None;
        }

        if ascii_byte == Some(b'@') && index > email_run_start {
            let mut domain_end = index + 1;
            while domain_end < end && is_marked_domain_byte(bytes[domain_end]) {
                domain_end += 1;
            }
            let run = index - email_run_start;
            unit.work += run * (run + domain_end - index - 1);
        }

        if !ascii_byte.is_some_and(is_marked_email_byte) {
            email_run_start = index + ch_len;
        }

        if index < inline_from {
            index += ch_len;
            continue;
        }

        let next = (index + ch_len < end).then(|| bytes[index + ch_len]);

        match ascii_byte {
            Some(b @ (b'*' | b'_' | b'~')) => {
                let mut run_end = index + 1;
                while run_end < end && bytes[run_end] == b {
                    run_end += 1;
                }
                let before = (index > start)
                    .then(|| text[start..index].chars().next_back())
                    .flatten();
                let after = (run_end < end)
                    .then(|| text[run_end..end].chars().next())
                    .flatten();
                let can_neither =
                    is_whitespace_or_nothing(before) && is_whitespace_or_nothing(after);
                let is_inside_word = b == b'_'
                    && !counting.count_word_underscores
                    && index > start
                    && run_end < end
                    && is_word_char_at(text, start, index, false)
                    && is_word_char_at(text, run_end, end, true);
                if !can_neither && !is_inside_word {
                    unit.characters += run_end - index;
                }
                inline_from = run_end;
            }
            Some(b'`') => {
                unit.characters += 1;
            }
            Some(b'[') => {
                let mut close = read_closed_label(text, index, end);
                let mut tail_end: Option<Option<usize>> = close
                    .filter(|&c| c + 1 < end && bytes[c + 1] == b'(')
                    .map(|c| read_link_tail(text, c + 1, end, &mut tail_reading));
                let mut holds_link = false;

                if close.is_none() && link_label_end.is_none() {
                    if let Some(link_close) = read_closed_link_label(text, index, end) {
                        if link_close + 1 < end && bytes[link_close + 1] == b'(' {
                            let resolved =
                                read_link_tail(text, link_close + 1, end, &mut tail_reading);
                            tail_end = Some(resolved);
                            if resolved.is_some() {
                                close = Some(link_close);
                                holds_link = true;
                            }
                        }
                    }
                }

                let ends_in_label = match (link_label_end, tail_end, close) {
                    (None, _, _) => true,
                    (Some(lle), Some(Some(te)), _) => te <= lle,
                    (Some(lle), _, Some(c)) => c < lle,
                    (Some(_), _, None) => false,
                };

                let Some(close_pos) =
                    close.filter(|_| !matches!(tail_end, Some(None)) && ends_in_label)
                else {
                    unit.characters += 1;
                    index += 1;
                    continue;
                };

                word_punctuation = word_punctuation.saturating_sub(1);
                if index > start && index > word_start && bytes[index - 1] == b'!' {
                    word_punctuation = word_punctuation.saturating_sub(1);
                }
                outer_uncounted_close = uncounted_close;
                uncounted_close = Some(close_pos);

                if let Some(Some(te)) = tail_end {
                    unit.masked_items += 1;
                    if let Some(sf) = skip_from {
                        pending_skip_from = Some(sf);
                        pending_skip_to = skip_to;
                    }
                    skip_from = Some(close_pos + 1);
                    skip_to = te;
                    reference_end = None;
                    if holds_link {
                        link_label_end = Some(close_pos);
                    }
                } else {
                    if reference_end == Some(index) && !was_label_of_text {
                        was_label_of_text = true;
                    } else {
                        unit.masked_items += 1;
                        was_label_of_text = false;
                    }
                    reference_end = Some(close_pos + 1);
                }
            }
            Some(b'<') => {
                if next.is_some_and(|n| n.is_ascii_alphabetic() || matches!(n, b'/' | b'!' | b'?'))
                {
                    unit.characters += 1;
                    unit.is_less_than_open = false;
                } else {
                    unit.is_less_than_open = true;
                }
            }
            Some(b'>') => {
                if unit.is_less_than_open {
                    unit.masked_items += 1;
                    unit.is_less_than_open = false;
                }
            }
            Some(b'\\') => {
                if let Some(escaped_len) = get_escaped_byte_len(text, index + 1, end) {
                    unit.masked_items += 1;
                    inline_from = index + 1 + escaped_len;
                }
            }
            Some(b)
                if counting.count_url_literals
                    && (b == b'@'
                        || (b == b':'
                            && next == Some(b'/')
                            && index + 2 < end
                            && bytes[index + 2] == b'/')
                        || ((b | 0x20) == b'w' && starts_with_www(bytes, index, end))) =>
            {
                unit.characters += 1;
            }
            _ => {}
        }

        index += ch_len;
    }

    unit.work += word_punctuation * utf16_len(&text[word_start..end]);
}

/// What the line `text[start..end]` costs `marked` as the first line of its
/// unit, matching Node's `getMarkedLineWork`.
pub fn get_marked_line_work(
    text: &str,
    start: usize,
    end: usize,
    count_url_literals: bool,
    count_word_underscores: bool,
) -> MarkedLineWork {
    let mut unit = UnitWork::new();
    read_marked_line(
        text,
        start,
        end,
        InlineCounting {
            count_url_literals,
            count_word_underscores,
            count_as_marked: true,
        },
        &mut unit,
    );
    MarkedLineWork {
        characters: unit.characters,
        masked_items: unit.masked_items,
        work: unit.work,
        is_definition: unit.may_define,
    }
}

// ---------------------------------------------------------------------------
// List item work accounting for `marked` (#7598)
// ---------------------------------------------------------------------------

pub(super) fn flush_marked_list_item(item: Option<&mut MarkedListItem>, costs: &mut usize) {
    if let Some(item) = item {
        *costs += (item.lines * item.length).div_ceil(MARKED_LIST_LINE_SHARE);
        item.lines = 0;
        item.length = 0;
    }
}

struct MarkedIndentation {
    index: usize,
    quote_markers: usize,
    columns: usize,
    has_tab: bool,
}

fn read_marked_indentation(
    text: &str,
    start: usize,
    end: usize,
    max_quote_markers: usize,
) -> MarkedIndentation {
    let bytes = text.as_bytes();
    let mut index = start;
    let mut markers = 0usize;
    let mut has_tab = false;

    while markers < max_quote_markers {
        let mut at = index;
        while at < end && at - index < 3 && bytes[at] == b' ' {
            at += 1;
        }
        if at >= end || bytes[at] != b'>' {
            break;
        }
        at += 1;
        if at < end && is_space_or_tab(bytes[at]) {
            has_tab = has_tab || bytes[at] == b'\t';
            at += 1;
        }
        index = at;
        markers += 1;
    }

    let text_start = index;
    while index < end && is_space_or_tab(bytes[index]) {
        has_tab = has_tab || bytes[index] == b'\t';
        index += 1;
    }

    MarkedIndentation {
        index,
        quote_markers: markers,
        columns: index - text_start,
        has_tab,
    }
}

fn get_list_marker_length(bytes: &[u8], index: usize, end: usize) -> usize {
    if index >= end {
        return 0;
    }
    let b = bytes[index];
    let marker_end = if matches!(b, b'-' | b'*' | b'+') {
        index + 1
    } else {
        let mut cur = index;
        while cur < end && cur - index < 9 && bytes[cur].is_ascii_digit() {
            cur += 1;
        }
        if cur == index || cur >= end || !matches!(bytes[cur], b'.' | b')') {
            return 0;
        }
        cur + 1
    };

    if marker_end >= end || is_space_or_tab(bytes[marker_end]) {
        marker_end - index
    } else {
        0
    }
}

fn is_marked_fence_closing(bytes: &[u8], index: usize, end: usize, fence: Fence) -> bool {
    let mut at = index;
    while at < end && bytes[at] == fence.character {
        at += 1;
    }
    if at - index < fence.length {
        return false;
    }
    while at < end && matches!(bytes[at], b'`' | b'~') {
        at += 1;
    }
    while at < end && bytes[at] == b' ' {
        at += 1;
    }
    at >= end
}

const fn may_hold_a_fence(b: u8) -> bool {
    b == b'<' || b == b'['
}

fn read_marked_list_item_start(
    text: &str,
    start: usize,
    end: usize,
) -> (MarkedListItem, usize, bool) {
    let bytes = text.as_bytes();
    let before = read_marked_indentation(text, start, end, usize::MAX);
    let marker_length = get_list_marker_length(bytes, before.index, end);
    let least_column = before.columns + marker_length + 1;
    let mut index = before.index + marker_length;
    let mut spaces = 0usize;
    let mut is_placed = !before.has_tab && marker_length > 0;

    while index < end && is_space_or_tab(bytes[index]) {
        is_placed = is_placed && bytes[index] == b' ';
        spaces += 1;
        index += 1;
    }

    is_placed =
        is_placed && spaces == 1 && index < end && get_list_marker_length(bytes, index, end) == 0;

    let mut item = MarkedListItem {
        quote_markers: before.quote_markers,
        text_column: is_placed.then_some(least_column),
        fence: None,
        lines: 0,
        length: 0,
    };

    if index >= end {
        return (item, least_column, false);
    }

    let b = bytes[index];
    if may_hold_a_fence(b) {
        item.text_column = None;
    }
    if b == b'>' || b == b'#' {
        return (item, least_column, false);
    }
    if item.text_column.is_some() {
        item.fence = get_fence_opening(bytes, index, end);
    }
    let is_text = item.fence.is_none();
    (item, least_column, is_text)
}

fn read_marked_list_item_line(
    text: &str,
    start: usize,
    end: usize,
    item: &mut MarkedListItem,
) -> bool {
    let bytes = text.as_bytes();
    let line = read_marked_indentation(text, start, end, item.quote_markers);
    if line.index >= end {
        return false;
    }

    let b = bytes[line.index];
    if let Some(text_col) = item.text_column {
        if line.has_tab
            || line.quote_markers != item.quote_markers
            || line.columns < text_col
            || get_list_marker_length(bytes, line.index, end) > 0
            || (item.fence.is_none() && may_hold_a_fence(b))
        {
            item.text_column = None;
            item.fence = None;
        }
    }

    if let Some(fence) = item.fence {
        if let Some(text_col) = item.text_column {
            if line.columns <= text_col + 3
                && is_marked_fence_closing(bytes, line.index, end, fence)
            {
                item.fence = None;
            }
        }
        return false;
    }

    if b == b'>' || b == b'#' {
        return false;
    }

    if let Some(text_col) = item.text_column {
        if line.columns <= text_col + 3 {
            item.fence = get_fence_opening(bytes, line.index, end);
            if item.fence.is_some() {
                return false;
            }
        }
    }

    true
}

pub(super) struct MarkedListLineArgs<'a> {
    pub(super) text: &'a str,
    pub(super) start: usize,
    pub(super) end: usize,
    pub(super) starts_heading: bool,
    pub(super) is_first_line: bool,
}

pub(super) fn read_marked_list_line(
    args: &MarkedListLineArgs<'_>,
    mut context: Option<MarkedListContext>,
    costs: &mut usize,
) -> Option<MarkedListContext> {
    let bytes = args.text.as_bytes();
    let length = utf16_len(&args.text[args.start..args.end]) + 1;
    let marker = read_marked_indentation(args.text, args.start, args.end, usize::MAX);

    if marker.columns <= 3 && get_list_marker_length(bytes, marker.index, args.end) > 0 {
        if let Some(ctx) = context.as_mut() {
            flush_marked_list_item(ctx.item.as_mut(), costs);
        }
        let (mut item, least_column, is_text) =
            read_marked_list_item_start(args.text, args.start, args.end);
        item.lines = usize::from(is_text);
        item.length = length;
        let combined_least = match &context {
            Some(ctx) if ctx.quote_markers == item.quote_markers => {
                ctx.least_column.min(least_column)
            }
            _ => least_column,
        };
        return Some(MarkedListContext {
            quote_markers: item.quote_markers,
            least_column: combined_least,
            item: Some(item),
        });
    }

    let mut ctx = context?;
    ctx.item.as_ref()?;

    if args.starts_heading || args.is_first_line {
        let line = read_marked_indentation(args.text, args.start, args.end, ctx.quote_markers);
        if line.quote_markers != ctx.quote_markers || line.columns < ctx.least_column {
            flush_marked_list_item(ctx.item.as_mut(), costs);
            return None;
        }
        if args.starts_heading {
            flush_marked_list_item(ctx.item.as_mut(), costs);
            return Some(MarkedListContext {
                quote_markers: ctx.quote_markers,
                least_column: ctx.least_column,
                item: Some(MarkedListItem {
                    quote_markers: ctx.quote_markers,
                    text_column: None,
                    fence: None,
                    lines: 0,
                    length,
                }),
            });
        }
    }

    if let Some(item) = ctx.item.as_mut() {
        item.length += length;
        if read_marked_list_item_line(args.text, args.start, args.end, item) {
            item.lines += 1;
        }
    }

    Some(ctx)
}
