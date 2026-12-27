//! Full linear-time port of Node's `Common/Utils/Markdown/OverLongText.ts`:
//! holds back the middle of over-long lines (> 64 KiB) while preserving links,
//! images, references, autolinks, bare addresses, code spans, escapes, and
//! unmatched brackets across cuts (for both `marked` and `remark`), and holds
//! back continuation-line groups in over-long runs (> 64 KiB).

mod link_text;

use crate::fit::utf16_len;
use link_text::{
    count_unmatched_closers, find_address_across_end, find_link_text_across, get_label_open,
    get_reference_across_end, get_reference_end_across_start, read_definition_start,
    read_link_text_as_marked, read_link_unit, CodeSpanSearch, FindLinkTextAcrossArgs, LinkPart,
    LinkReading, LinkTextReading, ReferenceAcrossEnd, ReferenceAcrossEndArgs,
};

/// A line longer than this (in UTF-16 code units) has its middle held back.
pub const OVER_LONG_LINE_LENGTH: usize = 65_536;
/// Number of UTF-16 code units kept at each end of an over-long line.
pub const OVER_LONG_LINE_KEPT_LENGTH: usize = 1_024;
/// A run of non-blank lines longer than this (in UTF-16 code units) has
/// continuation-line groups held back.
pub const OVER_LONG_RUN_LENGTH: usize = 65_536;
/// Minimum UTF-16 length of a continuation-line group to be held back.
pub const OVER_LONG_GROUP_MIN_LENGTH: usize = OVER_LONG_LINE_KEPT_LENGTH;
/// Maximum open link labels remembered per line scan.
pub const MAX_OPEN_LABELS: usize = 1_024;
/// Maximum CommonMark link reference label length (in UTF-16 code units).
pub const MAX_LABEL_LENGTH: usize = 999;

pub(super) const CUT_SEARCH_LENGTH: usize = 64;
pub(super) const MAX_SCHEME_LENGTH: usize = 32;
pub(super) const MAX_KEPT_LINK_TEXT_LENGTH: usize = OVER_LONG_LINE_KEPT_LENGTH;
pub(super) const MAX_KEPT_SEPARATOR_LENGTH: usize = 64;
pub(super) const MAX_CROSSING_LINK_TEXTS: usize = 4;
const MAX_KEPT_BRACKETS: usize = 8;

/// Which Markdown parser will read the held-back text (`OverLongTextParser` in Node).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverLongTextParser {
    /// `marked` (used by emails): brackets nested one deep in link text,
    /// single-backtick pairing in link labels.
    #[default]
    Marked,
    /// `remark` / `micromark` (used by the dashboard viewer): arbitrary bracket
    /// nesting, full CommonMark code spans, no nested links.
    Remark,
}

pub(super) const fn is_space_or_tab(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

pub(super) const fn is_ascii_letter(b: u8) -> bool {
    b.is_ascii_alphabetic()
}

pub(super) const fn is_whitespace(ch: char) -> bool {
    ou_config::js::is_whitespace(ch)
}

pub(super) const fn is_line_terminator(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

const fn is_address_end_punctuation(b: u8) -> bool {
    matches!(
        b,
        b'?' | b'!' | b'.' | b',' | b':' | b';' | b'\'' | b'"' | b')'
    )
}

pub(super) fn char_at(text: &str, index: usize) -> char {
    text[index..].chars().next().unwrap_or('\0')
}

pub(super) fn get_character_end(text: &str, index: usize) -> usize {
    text[index..]
        .chars()
        .next()
        .map_or(index, |ch| index + ch.len_utf8())
}

pub(super) fn get_escape_end(text: &str, index: usize, limit: usize) -> usize {
    if index + 1 >= limit {
        return limit;
    }
    let next = char_at(text, index + 1);
    (index + 1 + next.len_utf8()).min(limit)
}

/// Advances from `from` by up to `units` UTF-16 code units, stopping before any
/// character that would exceed `units` (never splitting a surrogate pair).
pub(super) fn advance_utf16(text: &str, from: usize, units: usize) -> usize {
    let mut taken = 0usize;
    for (offset, ch) in text[from..].char_indices() {
        let len = ch.len_utf16();
        if taken + len > units {
            return from + offset;
        }
        taken += len;
    }
    text.len()
}

/// Advances from `from` by `units` UTF-16 code units, returning `(byte_pos, rem)`
/// where `rem == 1` iff the exact UTF-16 position landed between the two halves
/// of a surrogate pair (so `byte_pos` is 1 UTF-16 code unit before it).
fn advance_utf16_with_rem(text: &str, from: usize, units: usize) -> (usize, usize) {
    let mut taken = 0usize;
    for (offset, ch) in text[from..].char_indices() {
        let len = ch.len_utf16();
        if taken + len > units {
            return (from + offset, units - taken);
        }
        taken += len;
    }
    (text.len(), 0)
}

/// Retreats from `end` by up to `units` UTF-16 code units, stopping before any
/// character that would exceed `units`.
pub(super) fn retreat_utf16(text: &str, end: usize, units: usize) -> usize {
    let mut taken = 0usize;
    let mut pos = end;
    for ch in text[..end].chars().rev() {
        let len = ch.len_utf16();
        if taken + len > units {
            break;
        }
        taken += len;
        pos -= ch.len_utf8();
    }
    pos
}

/// Retreats from `end` by `units` UTF-16 code units, returning `(byte_pos, rem)`
/// where `rem == 1` iff the exact UTF-16 position landed inside a surrogate pair
/// (so `byte_pos` backs up to the start of that character, 1 unit earlier).
fn retreat_utf16_with_rem(text: &str, end: usize, units: usize) -> (usize, usize) {
    let mut taken = 0usize;
    let mut pos = end;
    for ch in text[..end].chars().rev() {
        let len = ch.len_utf16();
        pos -= ch.len_utf8();
        taken += len;
        if taken >= units {
            return (pos, taken - units);
        }
    }
    (0, 0)
}

/// Moves `byte_pos` (which stands `rem` UTF-16 code units before the nominal
/// cut position) back to right after the last space or tab within
/// `CUT_SEARCH_LENGTH` UTF-16 code units before the nominal cut.
fn get_cut_from(text: &str, line_start: usize, byte_pos: usize, rem: usize) -> usize {
    let mut units_before_cut = rem;
    let mut cur = byte_pos;
    for ch in text[line_start..byte_pos].chars().rev() {
        units_before_cut += ch.len_utf16();
        if units_before_cut > CUT_SEARCH_LENGTH {
            break;
        }
        if ch == ' ' || ch == '\t' {
            return cur;
        }
        cur -= ch.len_utf8();
    }
    byte_pos
}

/// Quick check whether `text` exceeds `OVER_LONG_LINE_LENGTH` (or `OVER_LONG_RUN_LENGTH`).
pub fn may_hold_back(text: &str) -> bool {
    let min_limit = OVER_LONG_LINE_LENGTH.min(OVER_LONG_RUN_LENGTH);
    text.len() > min_limit && utf16_len(text) > min_limit
}

/// Whether `text` has any line longer than [`OVER_LONG_LINE_LENGTH`] UTF-16 code units.
pub fn has_over_long_line(text: &str) -> bool {
    if !may_hold_back(text) {
        return false;
    }
    for line in text.split('\n') {
        if line.len() > OVER_LONG_LINE_LENGTH && utf16_len(line) > OVER_LONG_LINE_LENGTH {
            return true;
        }
    }
    false
}

/// Whether `line` (without its trailing `\n`) only continues the block it is in
/// (plain text starting no block construct, containing no `` ` ``, `|`, `<`, `>`,
/// `![`, and ending with no hard line break).
pub fn is_continuation_line(line: &str) -> bool {
    let trimmed_cr = line.strip_suffix('\r').unwrap_or(line);
    let bytes = trimmed_cr.as_bytes();
    let mut first = 0usize;
    while first < bytes.len() && is_space_or_tab(bytes[first]) {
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
        let mut after_digits = first;
        while after_digits < bytes.len() && bytes[after_digits].is_ascii_digit() {
            after_digits += 1;
        }
        if matches!(bytes.get(after_digits), Some(b'.' | b')')) {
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
    !(bytes.len() - first >= 2 && last == b' ' && bytes[bytes.len() - 2] == b' ')
}

struct MiddleEmitter<'a, F: FnMut(&str) -> String> {
    text: &'a str,
    position: usize,
    pieces: &'a mut Vec<String>,
    hold: &'a mut F,
}

impl<'a, F: FnMut(&str) -> String> MiddleEmitter<'a, F> {
    fn hold_to(&mut self, end: usize) {
        if end > self.position {
            self.pieces
                .push((self.hold)(&self.text[self.position..end]));
            self.position = end;
        }
    }

    fn keep_to(&mut self, end: usize) {
        if end > self.position {
            self.pieces.push(self.text[self.position..end].to_owned());
            self.position = end;
        }
    }

    fn hold_back_link_parts(
        &mut self,
        link_reading: &mut LinkReading,
        from: usize,
        middle_end: usize,
        line_end: usize,
    ) -> usize {
        let mut at = from;
        let mut separator_length = 0usize;

        while at < middle_end && link_reading.is_in_link() {
            let part = link_reading.part;
            let next = read_link_unit(self.text, at, line_end, link_reading).min(middle_end);
            if next == at {
                continue;
            }

            if matches!(
                part,
                LinkPart::BeforeDestination | LinkPart::AfterDestination | LinkPart::AfterTitle
            ) {
                separator_length += utf16_len(&self.text[at..next]);
                if separator_length > MAX_KEPT_SEPARATOR_LENGTH {
                    break;
                }
                self.hold_to(at);
                self.keep_to(next);
            } else {
                separator_length = 0;
                if link_reading.part != part {
                    self.hold_to(at);
                    self.keep_to(next);
                }
            }

            at = next;
        }

        at
    }
}

struct MiddleTailScan {
    label_starts: Vec<usize>,
    labels_left_out: usize,
    link_start: Option<usize>,
    link_close: usize,
    autolink_start: Option<usize>,
    last_closed_start: Option<usize>,
    last_closed_end: Option<usize>,
    code_end_past_cut: Option<usize>,
    is_escape_at_cut: bool,
    unmatched_closers: Vec<usize>,
}

fn scan_middle_tail(
    text: &str,
    from: usize,
    middle_end: usize,
    line_end: usize,
    reading: &mut LinkReading,
) -> MiddleTailScan {
    let bytes = text.as_bytes();
    let mut label_starts: Vec<usize> = Vec::new();
    let mut labels_left_out = 0usize;
    let mut link_start: Option<usize> = None;
    let mut link_close = 0usize;
    let mut autolink_start: Option<usize> = None;
    let mut exclamation_mark: Option<usize> = None;
    let mut last_closed_start: Option<usize> = None;
    let mut last_closed_end: Option<usize> = None;
    let mut code_end_past_cut: Option<usize> = None;
    let mut is_escape_at_cut = false;
    let mut code_spans = CodeSpanSearch::new(text, line_end);
    let mut unmatched_closers: Vec<usize> = Vec::new();

    let mut at = from;
    while at < middle_end {
        let part = reading.part;
        if part == LinkPart::Text {
            let b = bytes[at];
            if b == b'`' {
                at = code_spans.past_backticks(at);
                if at > middle_end {
                    code_end_past_cut = Some(at);
                }
                continue;
            }
            if b == b'[' {
                if label_starts.len() < MAX_OPEN_LABELS {
                    let start = if exclamation_mark == Some(at.wrapping_sub(1)) && at > 0 {
                        at - 1
                    } else {
                        at
                    };
                    label_starts.push(start);
                } else {
                    labels_left_out += 1;
                }
            } else if b == b']' {
                if labels_left_out == 0
                    && label_starts.is_empty()
                    && unmatched_closers.len() < MAX_KEPT_BRACKETS
                {
                    unmatched_closers.push(at);
                }
                if bytes.get(at + 1) != Some(&b'(') {
                    last_closed_start = if labels_left_out > 0 {
                        labels_left_out -= 1;
                        None
                    } else {
                        label_starts.pop()
                    };
                    last_closed_end = Some(at);
                }
            } else if b == b'!' {
                exclamation_mark = Some(at);
            } else if b == b'\\' && get_escape_end(text, at, line_end) > middle_end {
                is_escape_at_cut = true;
            }
        }

        let next = read_link_unit(text, at, line_end, reading);
        if part == LinkPart::Text && reading.part == LinkPart::BeforeDestination {
            link_start = if labels_left_out > 0 {
                labels_left_out -= 1;
                None
            } else {
                label_starts.pop()
            };
            link_close = at;
        } else if part == LinkPart::Text && reading.part == LinkPart::Autolink {
            autolink_start = Some(at);
        } else if part != LinkPart::Text && reading.part == LinkPart::Text {
            link_start = None;
            autolink_start = None;
        }
        at = next;
    }

    MiddleTailScan {
        label_starts,
        labels_left_out,
        link_start,
        link_close,
        autolink_start,
        last_closed_start,
        last_closed_end,
        code_end_past_cut,
        is_escape_at_cut,
        unmatched_closers,
    }
}

fn keep_open_labels<F: FnMut(&str) -> String>(
    emitter: &mut MiddleEmitter<'_, F>,
    scan: &MiddleTailScan,
    kept_end: usize,
    limit: usize,
    middle_end: usize,
    line_end: usize,
    parser: OverLongTextParser,
) {
    if scan.labels_left_out > 0 {
        return;
    }
    let count = scan
        .label_starts
        .len()
        .min(MAX_KEPT_BRACKETS)
        .min(count_unmatched_closers(
            emitter.text,
            kept_end,
            line_end,
            line_end,
        ));
    if count == 0 {
        return;
    }
    let slice_start = scan.label_starts.len() - count;
    let label_opens: Vec<usize> = scan.label_starts[slice_start..]
        .iter()
        .map(|&s| get_label_open(emitter.text, s))
        .collect();
    if label_opens[0] < emitter.position || label_opens[label_opens.len() - 1] >= limit {
        return;
    }

    if parser == OverLongTextParser::Marked
        && !label_opens.iter().all(|&label_open| {
            let reading = LinkTextReading {
                text: emitter.text,
                from: label_open + 1,
                cut: middle_end,
                end: line_end,
                line_end,
            };
            read_link_text_as_marked(&reading, || true).is_some()
        })
    {
        return;
    }

    for label_open in label_opens {
        emitter.hold_to(label_open);
        emitter.keep_to(label_open + 1);
    }
}

struct MiddleEndArgs {
    from: usize,
    middle_end: usize,
    line_end: usize,
    labels_open_in_view: usize,
    parser: OverLongTextParser,
}

fn hold_back_to_end<F: FnMut(&str) -> String>(
    emitter: &mut MiddleEmitter<'_, F>,
    reading: &mut LinkReading,
    args: &MiddleEndArgs,
) -> usize {
    if args.from >= args.middle_end {
        emitter.hold_to(args.middle_end);
        return args.middle_end;
    }

    let text = emitter.text;
    let scan = scan_middle_tail(text, args.from, args.middle_end, args.line_end, reading);

    for &closer in scan.unmatched_closers.iter().take(args.labels_open_in_view) {
        if closer >= emitter.position {
            emitter.hold_to(closer);
            emitter.keep_to(closer + 1);
        }
    }

    if reading.part == LinkPart::Autolink {
        if let Some(autolink_start) = scan.autolink_start.filter(|&s| s >= emitter.position) {
            emitter.hold_to(autolink_start);
            let colon_end = text[autolink_start..]
                .find(':')
                .map_or(args.middle_end, |rel| {
                    (autolink_start + rel + 1).min(args.middle_end)
                });
            emitter.keep_to(colon_end);
            emitter.hold_to(args.middle_end);
            return args.middle_end;
        }
    } else if reading.is_in_link() && reading.part != LinkPart::Autolink {
        if let Some(link_start) = scan.link_start.filter(|&s| s >= emitter.position) {
            let label_open = get_label_open(text, link_start);
            emitter.hold_to(link_start);
            if utf16_len(&text[label_open + 1..scan.link_close]) > MAX_KEPT_LINK_TEXT_LENGTH {
                emitter.keep_to((label_open + 1).min(args.middle_end));
                emitter.hold_to(scan.link_close.min(args.middle_end));
            }
            emitter.keep_to((scan.link_close + 2).min(args.middle_end));
            let mut inner_reading = LinkReading {
                part: LinkPart::BeforeDestination,
                is_inline: true,
                depth: 0,
                closer: 0,
                spaced: false,
            };
            emitter.hold_back_link_parts(
                &mut inner_reading,
                scan.link_close + 2,
                args.middle_end,
                args.line_end,
            );
            emitter.hold_to(args.middle_end);
            return args.middle_end;
        }
    } else if reading.part == LinkPart::Text {
        return hold_back_to_end_in_text(emitter, &scan, args);
    }

    emitter.hold_to(args.middle_end);
    args.middle_end
}

fn hold_back_to_end_in_text<F: FnMut(&str) -> String>(
    emitter: &mut MiddleEmitter<'_, F>,
    scan: &MiddleTailScan,
    args: &MiddleEndArgs,
) -> usize {
    let text = emitter.text;
    let bytes = text.as_bytes();

    if scan.labels_left_out == 0 {
        let recent_start = scan
            .label_starts
            .len()
            .saturating_sub(MAX_CROSSING_LINK_TEXTS);
        if let Some(across) = find_link_text_across(&FindLinkTextAcrossArgs {
            text,
            opens: &scan.label_starts[recent_start..],
            from: emitter.position,
            cut: args.middle_end,
            end: args.line_end,
            line_end: args.line_end,
            parser: args.parser,
        }) {
            let end = if args.middle_end > 0
                && across.plain_before == args.middle_end - 1
                && bytes[args.middle_end - 1] == b'\\'
            {
                args.middle_end - 1
            } else {
                across.plain_after
            };
            emitter.hold_to(across.start);
            emitter.keep_to(get_label_open(text, across.start) + 1);
            emitter.hold_to(end);
            return end;
        }

        if let Some(reference) = get_reference_across_end(&ReferenceAcrossEndArgs {
            text,
            top: scan.label_starts.last().copied(),
            last_closed_start: scan.last_closed_start,
            last_closed_end: scan.last_closed_end,
            position: emitter.position,
            middle_end: args.middle_end,
            line_end: args.line_end,
            parser: args.parser,
        }) {
            match reference {
                ReferenceAcrossEnd::KeepFrom(keep_from) => {
                    emitter.hold_to(keep_from);
                    return keep_from;
                }
                ReferenceAcrossEnd::FullText {
                    text_start,
                    text_close,
                } => {
                    emitter.hold_to(text_start);
                    emitter.keep_to(get_label_open(text, text_start) + 1);
                    emitter.hold_to(text_close);
                    return text_close;
                }
            }
        }
    }

    if let Some(code_end) = scan.code_end_past_cut {
        keep_open_labels(
            emitter,
            scan,
            code_end,
            code_end,
            args.middle_end,
            args.line_end,
            args.parser,
        );
        emitter.hold_to(code_end);
        return code_end;
    }

    let cut = if scan.is_escape_at_cut && args.middle_end > emitter.position {
        args.middle_end - 1
    } else {
        args.middle_end
    };

    let address = find_address_across_end(text, emitter.position, cut, args.line_end);
    keep_open_labels(
        emitter,
        scan,
        cut,
        address.map_or(cut, |(start, _)| start),
        args.middle_end,
        args.line_end,
        args.parser,
    );
    if let Some((start, keep_end)) = address {
        emitter.hold_to(start);
        emitter.keep_to(keep_end);
    }
    emitter.hold_to(cut);
    cut
}

struct KeptStartScan {
    reading: LinkReading,
    index: usize,
    opens: Vec<usize>,
    open_labels: Vec<usize>,
    last_read: usize,
    last_backticks: Option<usize>,
}

fn scan_kept_start(
    text: &str,
    line_start: usize,
    middle_start: usize,
    code_spans: &mut CodeSpanSearch<'_>,
    line_end: usize,
) -> KeptStartScan {
    let bytes = text.as_bytes();
    let mut reading = LinkReading::new();
    let mut index = match read_definition_start(text, line_start, middle_start) {
        Some(after_colon) => {
            reading.part = LinkPart::BeforeDestination;
            after_colon
        }
        None => line_start,
    };

    let mut opens: Vec<usize> = Vec::new();
    let mut open_labels: Vec<usize> = Vec::new();
    let mut last_read = index;
    let mut last_backticks: Option<usize> = None;

    while index < middle_start {
        last_read = index;
        if reading.part == LinkPart::Text {
            let b = bytes[index];
            if b == b'`' {
                last_backticks = Some(index);
                index = code_spans.past_backticks(index);
                continue;
            }
            if b == b'[' {
                if opens.len() < MAX_OPEN_LABELS {
                    opens.push(index);
                }
                open_labels.push(index);
            } else if b == b']' {
                open_labels.pop();
            }
        }
        index = read_link_unit(text, index, line_end, &mut reading);
    }

    KeptStartScan {
        reading,
        index,
        opens,
        open_labels,
        last_read,
        last_backticks,
    }
}

struct MiddleArgs {
    line_start: usize,
    kept_from: usize,
    middle_start: usize,
    middle_end: usize,
    line_end: usize,
    parser: OverLongTextParser,
}

fn hold_back_middle<F: FnMut(&str) -> String>(
    text: &str,
    args: &MiddleArgs,
    hold: &mut F,
    pieces: &mut Vec<String>,
) -> usize {
    let bytes = text.as_bytes();
    let mut emitter = MiddleEmitter {
        text,
        position: args.kept_from,
        pieces,
        hold,
    };
    let mut code_spans = CodeSpanSearch::new(text, args.line_end);
    let mut start_scan = scan_kept_start(
        text,
        args.line_start,
        args.middle_start,
        &mut code_spans,
        args.line_end,
    );

    let across = if start_scan.reading.is_in_link() {
        None
    } else {
        find_link_text_across(&FindLinkTextAcrossArgs {
            text,
            opens: &start_scan.opens,
            from: args.line_start,
            cut: args.middle_start,
            end: args.middle_end,
            line_end: args.line_end,
            parser: args.parser,
        })
    };

    let labels_open_in_view: usize;
    if let Some(across) = across {
        let link_open = get_label_open(text, across.start);
        labels_open_in_view = start_scan
            .open_labels
            .iter()
            .filter(|&&lo| lo < link_open)
            .count();
        emitter.keep_to(across.plain_before);
        emitter.hold_to(across.close);

        if across.suffix_end > args.middle_end {
            emitter.keep_to(args.middle_end);
            return args.middle_end;
        }

        emitter.keep_to(across.suffix_end);
        start_scan.index = across.suffix_end;

        if bytes.get(across.close + 1) == Some(&b'(') {
            start_scan.reading = LinkReading {
                part: LinkPart::BeforeDestination,
                is_inline: true,
                depth: 0,
                closer: 0,
                spaced: false,
            };
        } else {
            start_scan.reading.part = LinkPart::Text;
            return hold_back_to_end(
                &mut emitter,
                &mut start_scan.reading,
                &MiddleEndArgs {
                    from: start_scan.index,
                    middle_end: args.middle_end,
                    line_end: args.line_end,
                    labels_open_in_view,
                    parser: args.parser,
                },
            );
        }
    } else {
        let mut kept_start_end = args.middle_start;
        if !start_scan.reading.is_in_link() {
            if let Some(reference_end) = get_reference_end_across_start(
                text,
                &start_scan.opens,
                args.middle_start,
                args.middle_end,
                args.line_end,
            ) {
                if reference_end > start_scan.index {
                    let mut advanced = start_scan.reading;
                    let mut advanced_labels = start_scan.open_labels.clone();
                    let mut at = start_scan.index;
                    while at < reference_end {
                        let b = bytes[at];
                        if advanced.part == LinkPart::Text && b == b'`' {
                            at = code_spans.past_backticks(at);
                            continue;
                        }
                        if advanced.part == LinkPart::Text && b == b'[' {
                            advanced_labels.push(at);
                        } else if advanced.part == LinkPart::Text && b == b']' {
                            advanced_labels.pop();
                        }
                        at = read_link_unit(text, at, args.line_end, &mut advanced);
                    }
                    if at == reference_end && advanced.part == LinkPart::Text {
                        start_scan.reading = advanced;
                        start_scan.open_labels = advanced_labels;
                        start_scan.index = reference_end;
                        kept_start_end = reference_end;
                    }
                }
            }

            if kept_start_end == args.middle_start && start_scan.index > args.middle_start {
                if start_scan.last_backticks == Some(start_scan.last_read)
                    && start_scan.index <= args.middle_end
                {
                    kept_start_end = start_scan.last_read;
                } else if bytes[start_scan.last_read] == b'\\' {
                    kept_start_end = start_scan.index;
                }
            }
        }

        emitter.keep_to(kept_start_end);
        labels_open_in_view = start_scan.open_labels.len();
    }

    if !start_scan.reading.is_in_link() {
        hold_bare_word_after_start(&mut emitter, args.middle_end, labels_open_in_view);
        return hold_back_to_end(
            &mut emitter,
            &mut start_scan.reading,
            &MiddleEndArgs {
                from: start_scan.index,
                middle_end: args.middle_end,
                line_end: args.line_end,
                labels_open_in_view,
                parser: args.parser,
            },
        );
    }

    emitter.keep_to(start_scan.index.min(args.middle_end));
    start_scan.index = emitter.hold_back_link_parts(
        &mut start_scan.reading,
        start_scan.index,
        args.middle_end,
        args.line_end,
    );

    if start_scan.index < args.middle_end {
        emitter.hold_to(start_scan.index);
        let prev_is_ws = text[..start_scan.index]
            .chars()
            .next_back()
            .is_some_and(is_whitespace);
        let mut word_end = if prev_is_ws {
            args.middle_end
        } else {
            start_scan.index
        };
        let mut word_units = 0usize;
        while word_end < args.middle_end && word_units < MAX_KEPT_SEPARATOR_LENGTH {
            let ch = char_at(text, word_end);
            if is_whitespace(ch) {
                break;
            }
            word_units += ch.len_utf16();
            word_end += ch.len_utf8();
        }
        if word_end < args.middle_end {
            let ws_ch = char_at(text, word_end);
            if is_whitespace(ws_ch) {
                emitter.keep_to(word_end + ws_ch.len_utf8());
            }
        }
    }

    if start_scan.reading.is_in_link() {
        emitter.hold_to(args.middle_end);
        return args.middle_end;
    }

    hold_back_to_end(
        &mut emitter,
        &mut start_scan.reading,
        &MiddleEndArgs {
            from: start_scan.index,
            middle_end: args.middle_end,
            line_end: args.line_end,
            labels_open_in_view,
            parser: args.parser,
        },
    )
}

fn hold_bare_word_after_start<F: FnMut(&str) -> String>(
    emitter: &mut MiddleEmitter<'_, F>,
    middle_end: usize,
    labels_open_in_view: usize,
) {
    let text = emitter.text;
    let bytes = text.as_bytes();
    let pos = emitter.position;
    let prev_is_ws = text[..pos].chars().next_back().is_none_or(is_whitespace);
    if prev_is_ws || pos >= middle_end || is_whitespace(char_at(text, pos)) {
        return;
    }

    let mut word_end = pos;
    while word_end < middle_end {
        let ch = char_at(text, word_end);
        if is_whitespace(ch) {
            break;
        }
        word_end += ch.len_utf8();
    }
    if word_end >= middle_end {
        return;
    }

    let mut held_end = word_end;
    let mut stripped = 0usize;
    while held_end > pos
        && stripped < MAX_KEPT_SEPARATOR_LENGTH
        && is_address_end_punctuation(bytes[held_end - 1])
    {
        held_end -= 1;
        stripped += 1;
    }

    let mut closer = None;
    if labels_open_in_view > 0 {
        let mut at = pos;
        while at < held_end {
            match bytes[at] {
                b'\\' => at = get_escape_end(text, at, held_end),
                b']' => {
                    closer = Some(at);
                    break;
                }
                _ => at = get_character_end(text, at),
            }
        }
    }

    if let Some(closer_pos) = closer {
        emitter.hold_to(closer_pos);
    } else {
        emitter.hold_to(held_end);
        let ws_len = char_at(text, word_end).len_utf8();
        emitter.keep_to((word_end + ws_len).min(middle_end));
    }
}

/// Holds back the middle of every line longer than [`OVER_LONG_LINE_LENGTH`]
/// UTF-16 code units, matching Node's `holdBackOverLongLines` for `parser`.
pub fn hold_back_over_long_lines_for<F>(
    text: &str,
    mut hold: F,
    parser: OverLongTextParser,
) -> String
where
    F: FnMut(&str) -> String,
{
    if !may_hold_back(text) {
        return text.to_owned();
    }

    let mut pieces: Vec<String> = Vec::new();
    let mut copied_up_to = 0usize;
    let mut line_start = 0usize;

    loop {
        let line_end = text[line_start..]
            .find('\n')
            .map_or(text.len(), |rel| line_start + rel);
        let line = &text[line_start..line_end];

        if line.len() > OVER_LONG_LINE_LENGTH && utf16_len(line) > OVER_LONG_LINE_LENGTH {
            let (start_byte, start_rem) =
                advance_utf16_with_rem(text, line_start, OVER_LONG_LINE_KEPT_LENGTH);
            let (end_byte, end_rem) =
                retreat_utf16_with_rem(text, line_end, OVER_LONG_LINE_KEPT_LENGTH);
            let middle_start = get_cut_from(text, line_start, start_byte, start_rem);
            let middle_end = get_cut_from(text, line_start, end_byte, end_rem);

            copied_up_to = hold_back_middle(
                text,
                &MiddleArgs {
                    line_start,
                    kept_from: copied_up_to,
                    middle_start,
                    middle_end,
                    line_end,
                    parser,
                },
                &mut hold,
                &mut pieces,
            );
        }

        if line_end == text.len() {
            break;
        }
        line_start = line_end + 1;
    }

    if pieces.is_empty() {
        return text.to_owned();
    }
    pieces.push(text[copied_up_to..].to_owned());
    pieces.concat()
}

/// Holds back over-long lines using `OverLongTextParser::Marked` (Node's default).
#[cfg(any(test, feature = "testkit"))]
pub fn hold_back_over_long_lines<F>(text: &str, hold: F) -> String
where
    F: FnMut(&str) -> String,
{
    hold_back_over_long_lines_for(text, hold, OverLongTextParser::Marked)
}

fn is_blank_line(line: &str) -> bool {
    line.bytes().all(|b| b == b' ' || b == b'\t' || b == b'\r')
}

fn get_quote_prefix_end(text: &str, start: usize, end: usize) -> usize {
    let bytes = text.as_bytes();
    let mut prefix_end = start;
    loop {
        let mut idx = prefix_end;
        while idx < end && idx - prefix_end < 3 && bytes[idx] == b' ' {
            idx += 1;
        }
        if idx >= end || bytes[idx] != b'>' {
            return prefix_end;
        }
        idx += 1;
        if idx < end && is_space_or_tab(bytes[idx]) {
            idx += 1;
        }
        prefix_end = idx;
    }
}

/// Holds back continuation-line groups in runs longer than
/// [`OVER_LONG_RUN_LENGTH`] UTF-16 code units, matching Node's `holdBackOverLongRuns`.
pub fn hold_back_over_long_runs<F>(text: &str, mut hold: F) -> String
where
    F: FnMut(&str) -> String,
{
    if !may_hold_back(text) {
        return text.to_owned();
    }

    let mut pieces: Vec<String> = Vec::new();
    let mut copied_up_to = 0usize;
    let mut run: Vec<(usize, usize)> = Vec::new();

    let flush_run = |run: &mut Vec<(usize, usize)>,
                     pieces: &mut Vec<String>,
                     copied_up_to: &mut usize,
                     hold: &mut F| {
        if run.is_empty() {
            return;
        }
        let run_start = run[0].0;
        let run_end = run[run.len() - 1].1;
        if run_end - run_start > OVER_LONG_RUN_LENGTH
            && utf16_len(&text[run_start..run_end]) > OVER_LONG_RUN_LENGTH
        {
            let bytes = text.as_bytes();
            let mut idx = 0usize;
            while idx < run.len() {
                let (f_start, f_end) = run[idx];
                let prefix_end = get_quote_prefix_end(text, f_start, f_end);
                if !is_continuation_line(&text[prefix_end..f_end]) {
                    idx += 1;
                    continue;
                }
                let prefix = &text[f_start..prefix_end];
                let mut text_start = prefix_end;
                while text_start < f_end && is_space_or_tab(bytes[text_start]) {
                    text_start += 1;
                }
                let mut held_lines = vec![&text[text_start..f_end]];
                let mut last_end = f_end;
                while idx + 1 < run.len() {
                    let (n_start, n_end) = run[idx + 1];
                    let n_prefix_end = get_quote_prefix_end(text, n_start, n_end);
                    if n_prefix_end - n_start != prefix.len()
                        || &text[n_start..n_prefix_end] != prefix
                        || !is_continuation_line(&text[n_prefix_end..n_end])
                    {
                        break;
                    }
                    held_lines.push(&text[n_prefix_end..n_end]);
                    last_end = n_end;
                    idx += 1;
                }
                idx += 1;

                if utf16_len(&text[text_start..last_end]) < OVER_LONG_GROUP_MIN_LENGTH {
                    continue;
                }
                pieces.push(text[*copied_up_to..text_start].to_owned());
                pieces.push(hold(&held_lines.join("\n")));
                *copied_up_to = last_end;
            }
        }
        run.clear();
    };

    let mut line_start = 0usize;
    loop {
        let line_end = text[line_start..]
            .find('\n')
            .map_or(text.len(), |rel| line_start + rel);
        if is_blank_line(&text[line_start..line_end]) {
            flush_run(&mut run, &mut pieces, &mut copied_up_to, &mut hold);
        } else {
            run.push((line_start, line_end));
        }
        if line_end == text.len() {
            break;
        }
        line_start = line_end + 1;
    }
    flush_run(&mut run, &mut pieces, &mut copied_up_to, &mut hold);

    if pieces.is_empty() {
        return text.to_owned();
    }
    pieces.push(text[copied_up_to..].to_owned());
    pieces.concat()
}

/// Holds back over-long lines and over-long continuation runs for `parser`.
pub fn hold_back_over_long_text_for<F>(
    text: &str,
    mut hold: F,
    parser: OverLongTextParser,
) -> String
where
    F: FnMut(&str) -> String,
{
    let after_lines = hold_back_over_long_lines_for(text, &mut hold, parser);
    hold_back_over_long_runs(&after_lines, &mut hold)
}

/// Holds back over-long lines and over-long continuation runs using `OverLongTextParser::Marked`.
pub fn hold_back_over_long_text<F>(text: &str, hold: F) -> String
where
    F: FnMut(&str) -> String,
{
    hold_back_over_long_text_for(text, hold, OverLongTextParser::Marked)
}

/// Cuts `text` to at most `max_length` UTF-16 code units, preferring the last
/// `\n` strictly in the second half (`last_line_break > max_length / 2`), and
/// never splitting a surrogate pair. Matches Node's `cutToLength`.
pub fn cut_to_length(text: &str, max_length: usize) -> &str {
    if utf16_len(text) <= max_length {
        return text;
    }
    if max_length == 0 {
        return "";
    }

    let mut units = 0usize;
    let mut last_nl: Option<(usize, usize)> = None;
    let mut cut_byte = 0usize;
    let mut cut_set = false;

    for (idx, ch) in text.char_indices() {
        if ch == '\n' && units <= max_length {
            last_nl = Some((idx, units));
        }
        let len = ch.len_utf16();
        if units + len > max_length {
            cut_byte = idx;
            cut_set = true;
            break;
        }
        units += len;
        if units == max_length {
            cut_byte = idx + ch.len_utf8();
            cut_set = true;
            // Check if the character right at UTF-16 index `max_length` is '\n'
            // (JS `text.lastIndexOf("\n", maxLength)` includes index `maxLength`).
            if text.as_bytes().get(cut_byte) == Some(&b'\n') {
                last_nl = Some((cut_byte, max_length));
            }
            break;
        }
    }

    if let Some((nl_byte, nl_units)) = last_nl {
        if nl_units * 2 > max_length {
            return &text[..nl_byte];
        }
    }

    let end = if cut_set { cut_byte } else { text.len() };
    &text[..end]
}
