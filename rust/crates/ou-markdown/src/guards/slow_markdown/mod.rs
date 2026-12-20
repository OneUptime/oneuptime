//! Full linear-time port of Node's `Common/Utils/Markdown/SlowMarkdown.ts`:
//! measures per-run inline work, list-item work for `marked` (#7598), line/unit
//! budgets, nesting depth, and table cell counts, and holds back costly runs
//! (or fenced code block contents) before Markdown parsing.

mod marked;

use crate::fit::utf16_len;
use marked::{
    flush_marked_list_item, read_marked_line, read_marked_list_line, MarkedListContext,
    MarkedListLineArgs, UnitWork,
};
pub use marked::{
    get_marked_definition_address_start, get_marked_line_work, get_marked_link_end, MarkedLineWork,
    MARKED_LIST_LINE_SHARE, MARKED_MASKED_ITEM_SHARE, MARKED_TAIL_READING_SHARE,
    MAX_MARKED_LABEL_LENGTH,
};
use std::collections::HashSet;

/// Minimum length (in UTF-16 code units) before full slow-Markdown checks run
/// (deep quote/list nesting is still checked on shorter inputs).
pub const SLOW_MARKDOWN_MIN_LENGTH: usize = 2_048;
/// Default total inline work budget (`4 MiB` equivalent work units).
pub const SLOW_MARKDOWN_MAX_INLINE_WORK: usize = 4 * 1024 * 1024;
/// Maximum quote/list nesting depth allowed in any line.
pub const SLOW_MARKDOWN_MAX_NESTING_DEPTH: usize = 16;

/// Limits profile for [`hold_back_slow_markdown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlowMarkdownLimits {
    /// Total inline work allowed across all kept runs.
    pub max_inline_work: usize,
    /// Maximum lines allowed in a single run (`usize::MAX` for unlimited).
    pub max_run_lines: usize,
    /// Maximum total lines across all kept runs and code blocks (`usize::MAX` for unlimited).
    pub max_lines: usize,
    /// Maximum lines allowed in a single unit (`usize::MAX` for unlimited).
    pub max_unit_lines: usize,
    /// Maximum UTF-16 code units allowed in a single unit (`usize::MAX` for unlimited).
    pub max_unit_length: usize,
    /// Maximum quote/list nesting depth on any line.
    pub max_nesting_depth: usize,
    /// Maximum unescaped `|` characters on any line (`usize::MAX` for unlimited).
    pub max_cells_per_line: usize,
    /// Hold back fenced code block contents as a single token when needed.
    pub hold_back_code_block_content: bool,
    /// Count bare URL/email triggers (`@`, `://`, `www.`) as inline characters.
    pub count_url_literals: bool,
    /// Count intra-word `_` delimiters as inline characters.
    pub count_word_underscores: bool,
    /// Count lines and list items using `marked`'s masking/setext model (emails).
    pub count_as_marked: bool,
}

/// Email renderer limits (`EMAIL_SLOW_MARKDOWN_LIMITS` in Node).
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

/// Dashboard viewer limits (`VIEWER_SLOW_MARKDOWN_LIMITS` in Node).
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

/// Slack conversion limits (`SLACK_SLOW_MARKDOWN_LIMITS` in Node).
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

/// Measured cost metrics for a single non-blank run of Markdown lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlowMarkdownRun {
    /// Byte offset where the run starts.
    pub start: usize,
    /// Byte offset where the run ends (before trailing `\r` / `\n`).
    pub end: usize,
    /// Number of lines in the run.
    pub lines: usize,
    /// Estimated inline (and for `marked`, list-item) work units.
    pub inline_work: usize,
    /// UTF-16 code-unit length of the longest paragraph/item/heading unit.
    pub longest_unit: usize,
    /// Line count of the longest unit.
    pub longest_unit_lines: usize,
    /// Maximum quote/list nesting depth across lines in this run.
    pub nesting_depth: usize,
    /// Maximum unescaped pipe count across lines in this run.
    pub cells_per_line: usize,
}

/// Measured span of a top-level fenced code block (`measureSlowMarkdownCodeBlocks`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlowMarkdownCodeBlock {
    /// Byte offset where the opening fence starts.
    pub start: usize,
    /// Byte offset where the closing fence (or EOF) ends.
    pub end: usize,
    /// Number of content lines inside the fence.
    pub content_lines: usize,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct InlineCounting {
    pub(super) count_url_literals: bool,
    pub(super) count_word_underscores: bool,
    pub(super) count_as_marked: bool,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Fence {
    pub(super) character: u8,
    pub(super) length: usize,
}

#[derive(Debug, Clone)]
struct CodeBlock {
    start: usize,
    end: usize,
    content_start: usize,
    content_end: usize,
    content_lines: usize,
}

#[derive(Debug, Clone)]
enum Segment {
    Run(SlowMarkdownRun),
    Code(CodeBlock),
}

pub(super) const fn is_space_or_tab(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

pub(super) const fn is_ascii_punctuation(b: u8) -> bool {
    b.is_ascii_punctuation()
}

pub(super) const fn is_whitespace_or_nothing(ch: Option<char>) -> bool {
    matches!(
        ch,
        None | Some(' ' | '\t' | '\n' | '\r' | '\u{A0}' | '\u{3000}')
    )
}

/// Tests whether the character immediately before `pos` (`forward == false`) or
/// at `pos` (`forward == true`) inside `text[bound_start..bound_end]` matches
/// JavaScript's `/[\p{L}\p{N}]/u` (full Unicode scalar value, as `isWordCharacterAt`
/// in `SlowMarkdown.ts` reads surrogate pairs whole).
pub(super) fn is_word_char_at(text: &str, start: usize, end: usize, forward: bool) -> bool {
    let ch = if forward {
        text[start..end].chars().next()
    } else {
        text[start..end].chars().next_back()
    };
    ch.is_some_and(crate::unicode::is_js_word_char)
}

pub(super) fn starts_with_www(bytes: &[u8], idx: usize, end: usize) -> bool {
    idx + 4 <= end
        && (bytes[idx] | 0x20) == b'w'
        && (bytes[idx + 1] | 0x20) == b'w'
        && (bytes[idx + 2] | 0x20) == b'w'
        && bytes[idx + 3] == b'.'
}

/// Counts inline Markdown trigger characters in `text`, matching Node's
/// `getInlineCharacterCount`.
pub fn get_inline_character_count(
    text: &str,
    count_url_literals: bool,
    count_word_underscores: bool,
) -> usize {
    get_inline_character_count_slice(
        text,
        0,
        text.len(),
        count_url_literals,
        count_word_underscores,
    )
}

fn get_inline_character_count_slice(
    text: &str,
    start: usize,
    end: usize,
    count_url_literals: bool,
    count_word_underscores: bool,
) -> usize {
    let bytes = text.as_bytes();
    let mut count = 0usize;
    let mut idx = start;

    while idx < end {
        let b = bytes[idx];
        if matches!(b, b'*' | b'_' | b'~') {
            let mut run_end = idx + 1;
            while run_end < end && bytes[run_end] == b {
                run_end += 1;
            }
            let before = (idx > start)
                .then(|| text[start..idx].chars().next_back())
                .flatten();
            let after = (run_end < end)
                .then(|| text[run_end..end].chars().next())
                .flatten();
            let can_neither = is_whitespace_or_nothing(before) && is_whitespace_or_nothing(after);
            let is_inside_word = b == b'_'
                && !count_word_underscores
                && idx > start
                && run_end < end
                && is_word_char_at(text, start, idx, false)
                && is_word_char_at(text, run_end, end, true);
            if !can_neither && !is_inside_word {
                count += run_end - idx;
            }
            idx = run_end;
            continue;
        }

        if b >= 0x80 {
            idx += text[idx..end].chars().next().map_or(1, char::len_utf8);
            continue;
        }

        let next = (idx + 1 < end).then(|| bytes[idx + 1]);
        let counts = matches!(b, b'`' | b'[' | b']')
            || (b == b'<'
                && next
                    .is_some_and(|n| n.is_ascii_alphabetic() || matches!(n, b'/' | b'!' | b'?')))
            || (b == b'\\' && next.is_some_and(is_ascii_punctuation))
            || (b == b'&' && next.is_some_and(|n| n == b'#' || n.is_ascii_alphabetic()))
            || (count_url_literals
                && (b == b'@'
                    || (b == b':'
                        && next == Some(b'/')
                        && idx + 2 < end
                        && bytes[idx + 2] == b'/')
                    || ((b | 0x20) == b'w' && starts_with_www(bytes, idx, end))));
        if counts {
            count += 1;
        }

        idx += 1;
    }

    count
}

/// Computes sum over each whitespace-delimited word of `(ascii_punctuation_count * word_utf16_len)`,
/// matching Node's `getWordPunctuationWork`.
pub fn get_word_punctuation_work(text: &str) -> usize {
    get_word_punctuation_work_slice(text, 0, text.len())
}

fn get_word_punctuation_work_slice(text: &str, start: usize, end: usize) -> usize {
    let mut work = 0usize;
    let mut word_units = 0usize;
    let mut punct = 0usize;

    for ch in text[start..end].chars() {
        if ch == ' ' || ch == '\t' {
            work += punct * word_units;
            word_units = 0;
            punct = 0;
        } else {
            if ch.is_ascii_punctuation() {
                punct += 1;
            }
            word_units += ch.len_utf16();
        }
    }
    work + punct * word_units
}

fn without_cr(bytes: &[u8], start: usize, end: usize) -> usize {
    if end > start && bytes[end - 1] == b'\r' {
        end - 1
    } else {
        end
    }
}

fn is_blank_line_bytes(bytes: &[u8], start: usize, end: usize) -> bool {
    bytes[start..end]
        .iter()
        .all(|&b| b == b' ' || b == b'\t' || b == b'\r')
}

pub(super) fn get_fence_opening(bytes: &[u8], start: usize, end: usize) -> Option<Fence> {
    if start >= end {
        return None;
    }
    let ch = bytes[start];
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let mut run_end = start;
    while run_end < end && bytes[run_end] == ch {
        run_end += 1;
    }
    if run_end - start < 3 {
        return None;
    }
    if ch == b'`' && bytes[run_end..end].contains(&b'`') {
        return None;
    }
    Some(Fence {
        character: ch,
        length: run_end - start,
    })
}

fn is_fence_like_line(bytes: &[u8], start: usize, end: usize) -> bool {
    let mut idx = start;
    while idx < end {
        let b = bytes[idx];
        if is_space_or_tab(b)
            || matches!(b, b'>' | b'-' | b'*' | b'+' | b'.' | b')')
            || b.is_ascii_digit()
        {
            idx += 1;
        } else {
            break;
        }
    }
    get_fence_opening(bytes, idx, end).is_some()
}

fn is_fence_closing(bytes: &[u8], start: usize, end: usize, fence: Fence) -> bool {
    let mut idx = start;
    while idx < end && idx - start < 3 && bytes[idx] == b' ' {
        idx += 1;
    }
    let mut run_end = idx;
    while run_end < end && bytes[run_end] == fence.character {
        run_end += 1;
    }
    if run_end - idx < fence.length {
        return false;
    }
    bytes[run_end..end].iter().all(|&b| b == b' ')
}

fn may_close_fence(bytes: &[u8], start: usize, end: usize, fence: Fence) -> bool {
    let mut idx = start;
    while idx < end && idx - start < 3 && bytes[idx] == b' ' {
        idx += 1;
    }
    let mut run_end = idx;
    while run_end < end && bytes[run_end] == fence.character {
        run_end += 1;
    }
    run_end - idx >= fence.length
}

const HTML_BLOCK_KINDS: &[(&[&str], &[&str])] = &[
    (
        &["<script", "<pre", "<style", "<textarea"],
        &["</script>", "</pre>", "</style>", "</textarea>"],
    ),
    (&["<!--"], &["-->"]),
    (&["<?"], &["?>"]),
    (&["<![cdata["], &["]]>"]),
    (&["<!"], &[">"]),
];

fn get_open_html_block_ends(
    text: &str,
    start: usize,
    end: usize,
) -> Option<&'static [&'static str]> {
    let bytes = text.as_bytes();
    let mut idx = start;
    while idx < end && idx - start < 3 && bytes[idx] == b' ' {
        idx += 1;
    }
    if idx >= end || bytes[idx] != b'<' {
        return None;
    }

    let head_end = (idx + 10).min(end);
    let mut safe_head_end = head_end;
    while safe_head_end > idx && !text.is_char_boundary(safe_head_end) {
        safe_head_end -= 1;
    }
    let head = text[idx..safe_head_end].to_ascii_lowercase();

    for &(starts, ends) in HTML_BLOCK_KINDS {
        let Some(&opener) = starts.iter().find(|&&cand| head.starts_with(cand)) else {
            continue;
        };
        if starts[0] == "<script" {
            if let Some(&after) = head.as_bytes().get(opener.len()) {
                if after != b'>' && !is_space_or_tab(after) && after != b'\r' {
                    return None;
                }
            }
        }
        if opener == "<!" && !head.as_bytes().get(2).is_some_and(u8::is_ascii_alphabetic) {
            return None;
        }
        let rest = text[idx + opener.len()..end].to_ascii_lowercase();
        if ends.iter().any(|&ending| rest.contains(ending)) {
            return None;
        }
        return Some(ends);
    }

    None
}

fn line_holds_one_of(text: &str, start: usize, end: usize, ends: &[&str]) -> bool {
    let lower = text[start..end].to_ascii_lowercase();
    ends.iter().any(|&ending| lower.contains(ending))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UnitKind {
    Bullet,
    OrderedDot,
    OrderedParen,
    Heading,
}

struct LineStart {
    content_start: usize,
    nesting_depth: usize,
    unit_start: Option<UnitKind>,
    is_first_ordered: bool,
}

fn is_thematic_break(bytes: &[u8], start: usize, end: usize) -> bool {
    let mut marker: Option<u8> = None;
    let mut count = 0usize;
    for &b in &bytes[start..end] {
        if is_space_or_tab(b) {
            continue;
        }
        if !matches!(b, b'*' | b'-' | b'_') {
            return false;
        }
        if let Some(m) = marker {
            if m != b {
                return false;
            }
        } else {
            marker = Some(b);
        }
        count += 1;
    }
    count >= 3
}

fn read_line_start(bytes: &[u8], start: usize, end: usize) -> LineStart {
    if is_thematic_break(bytes, start, end) {
        return LineStart {
            content_start: end,
            nesting_depth: 0,
            unit_start: None,
            is_first_ordered: false,
        };
    }

    let mut idx = start;
    let mut nesting_depth = 0usize;
    let mut first_marker: Option<UnitKind> = None;
    let mut first_marker_indent = 0usize;
    let mut is_first_ordered = false;
    let mut indent_columns = 0usize;

    let ends_marker = |pos: usize| pos >= end || is_space_or_tab(bytes[pos]);

    loop {
        let mut after_spaces = idx;
        while after_spaces < end && is_space_or_tab(bytes[after_spaces]) {
            indent_columns += if bytes[after_spaces] == b'\t' { 4 } else { 1 };
            after_spaces += 1;
        }
        if after_spaces >= end {
            idx = after_spaces;
            break;
        }

        let indent = after_spaces - idx;
        let b = bytes[after_spaces];

        if b == b'>' && indent <= 3 && first_marker.is_none() {
            nesting_depth += 1;
            idx = after_spaces + 1;
            if idx < end && is_space_or_tab(bytes[idx]) {
                idx += 1;
            }
            continue;
        }
        if b == b'>' && first_marker.is_some() {
            nesting_depth += 1;
            idx = after_spaces + 1;
            continue;
        }
        if matches!(b, b'-' | b'*' | b'+') && ends_marker(after_spaces + 1) {
            nesting_depth += 1;
            if first_marker.is_none() {
                first_marker = Some(UnitKind::Bullet);
                first_marker_indent = indent;
            }
            idx = after_spaces + 1;
            continue;
        }
        if b.is_ascii_digit() {
            let mut digits_end = after_spaces;
            while digits_end < end
                && digits_end - after_spaces < 9
                && bytes[digits_end].is_ascii_digit()
            {
                digits_end += 1;
            }
            if digits_end < end
                && matches!(bytes[digits_end], b'.' | b')')
                && ends_marker(digits_end + 1)
            {
                let delim = bytes[digits_end];
                nesting_depth += 1;
                if first_marker.is_none() {
                    first_marker = Some(if delim == b'.' {
                        UnitKind::OrderedDot
                    } else {
                        UnitKind::OrderedParen
                    });
                    first_marker_indent = indent;
                    is_first_ordered =
                        digits_end - after_spaces == 1 && bytes[after_spaces] == b'1';
                }
                idx = digits_end + 1;
                continue;
            }
        }
        if b == b'#' && first_marker.is_none() && indent <= 3 {
            let mut hashes_end = after_spaces;
            while hashes_end < end && bytes[hashes_end] == b'#' {
                hashes_end += 1;
            }
            if hashes_end - after_spaces <= 6 && ends_marker(hashes_end) {
                first_marker = Some(UnitKind::Heading);
                first_marker_indent = indent;
            }
        }
        idx = after_spaces;
        break;
    }

    let has_text = idx < end;
    let effective_depth = if nesting_depth > 0 || first_marker.is_some() {
        nesting_depth.max(indent_columns / 4)
    } else {
        nesting_depth
    };

    LineStart {
        content_start: idx,
        nesting_depth: effective_depth,
        unit_start: first_marker.filter(|_| first_marker_indent <= 3 && has_text),
        is_first_ordered,
    }
}

fn get_pipe_count(bytes: &[u8], start: usize, end: usize) -> usize {
    let mut count = 0usize;
    for i in start..end {
        if bytes[i] == b'|' && (i == 0 || bytes[i - 1] != b'\\') {
            count += 1;
        }
    }
    count
}

fn measure_run(
    text: &str,
    line_bounds: &[(usize, usize)],
    counting: InlineCounting,
    list_context: &mut Option<MarkedListContext>,
) -> SlowMarkdownRun {
    let bytes = text.as_bytes();
    let mut inline_work = 0usize;
    let mut longest_unit = 0usize;
    let mut longest_unit_lines = 0usize;
    let mut nesting_depth = 0usize;
    let mut cells_per_line = 0usize;
    let mut unit_length = 0usize;
    let mut unit_lines = 0usize;
    let mut unit = UnitWork::new();
    let mut unit_kind: Option<UnitKind> = None;
    let mut context = if counting.count_as_marked {
        list_context.take()
    } else {
        None
    };
    let mut list_costs = 0usize;
    let mut is_first_line = true;

    let add_unit = |inline_work: &mut usize,
                    longest_unit: &mut usize,
                    longest_unit_lines: &mut usize,
                    unit: &UnitWork,
                    unit_length: usize,
                    unit_lines: usize| {
        *inline_work = inline_work
            .saturating_add(unit.characters.saturating_mul(unit_length))
            .saturating_add(
                unit.masked_items
                    .saturating_mul(unit_length)
                    .div_ceil(MARKED_MASKED_ITEM_SHARE),
            )
            .saturating_add(unit.work);
        *longest_unit = (*longest_unit).max(unit_length);
        *longest_unit_lines = (*longest_unit_lines).max(unit_lines);
    };

    for &(line_start, line_end) in line_bounds {
        let start = read_line_start(bytes, line_start, line_end);
        let starts_unit = match start.unit_start {
            Some(UnitKind::Bullet | UnitKind::Heading) => true,
            Some(kind) => start.is_first_ordered || unit_kind == Some(kind),
            None => false,
        };

        if starts_unit {
            add_unit(
                &mut inline_work,
                &mut longest_unit,
                &mut longest_unit_lines,
                &unit,
                unit_length,
                unit_lines,
            );
            unit_length = 0;
            unit_lines = 0;
            unit = UnitWork::new();
            unit_kind = start.unit_start;
        }

        unit_length += utf16_len(&text[line_start..line_end]) + 1;
        unit_lines += 1;

        if counting.count_as_marked {
            context = read_marked_list_line(
                &MarkedListLineArgs {
                    text,
                    start: line_start,
                    end: line_end,
                    starts_heading: starts_unit && unit_kind == Some(UnitKind::Heading),
                    is_first_line,
                },
                context,
                &mut list_costs,
            );
            read_marked_line(text, start.content_start, line_end, counting, &mut unit);
        } else {
            unit.characters += get_inline_character_count_slice(
                text,
                start.content_start,
                line_end,
                counting.count_url_literals,
                counting.count_word_underscores,
            );
            unit.work += get_word_punctuation_work_slice(text, start.content_start, line_end);
        }

        nesting_depth = nesting_depth.max(start.nesting_depth);
        cells_per_line = cells_per_line.max(get_pipe_count(bytes, start.content_start, line_end));
        is_first_line = false;
    }

    add_unit(
        &mut inline_work,
        &mut longest_unit,
        &mut longest_unit_lines,
        &unit,
        unit_length,
        unit_lines,
    );

    if let Some(ctx) = context.as_mut() {
        flush_marked_list_item(ctx.item.as_mut(), &mut list_costs);
    }
    inline_work = inline_work.saturating_add(list_costs);
    *list_context = context.filter(|ctx| ctx.quote_markers == 0);

    let first_start = line_bounds[0].0;
    let last_end = line_bounds[line_bounds.len() - 1].1;

    SlowMarkdownRun {
        start: first_start,
        end: last_end,
        lines: line_bounds.len(),
        inline_work,
        longest_unit,
        longest_unit_lines,
        nesting_depth,
        cells_per_line,
    }
}

fn read_segments(text: &str, counting: InlineCounting) -> Vec<Segment> {
    let bytes = text.as_bytes();
    let mut segments: Vec<Segment> = Vec::new();
    let mut run_lines: Vec<(usize, usize)> = Vec::new();
    let mut previous_line_was_blank = true;
    let mut fence: Option<Fence> = None;
    let mut fence_start = 0usize;
    let mut fence_content_start = 0usize;
    let mut fence_content_lines = 0usize;
    let mut html_block_ends: Option<&'static [&'static str]> = None;
    let mut is_fence_readable = true;
    let mut list_context: Option<MarkedListContext> = None;

    let end_run = |run_lines: &mut Vec<(usize, usize)>,
                   segments: &mut Vec<Segment>,
                   list_context: &mut Option<MarkedListContext>| {
        if !run_lines.is_empty() {
            segments.push(Segment::Run(measure_run(
                text,
                run_lines,
                counting,
                list_context,
            )));
            run_lines.clear();
        }
    };

    let push_code = |segments: &mut Vec<Segment>,
                     list_context: &mut Option<MarkedListContext>,
                     fence_start: usize,
                     fence_content_start: usize,
                     fence_content_lines: usize,
                     content_end: usize,
                     end: usize| {
        *list_context = None;
        let clamped_content_end =
            without_cr(bytes, fence_content_start, content_end).max(fence_content_start);
        segments.push(Segment::Code(CodeBlock {
            start: fence_start,
            end,
            content_start: fence_content_start,
            content_end: clamped_content_end,
            content_lines: fence_content_lines,
        }));
    };

    let mut line_start = 0usize;
    loop {
        let line_break = text[line_start..]
            .find('\n')
            .map_or(text.len(), |rel| line_start + rel);
        let line_end = without_cr(bytes, line_start, line_break);

        if let Some(active_fence) = fence {
            if is_fence_closing(bytes, line_start, line_end, active_fence) {
                let raw_content_end = line_start.saturating_sub(1).max(fence_content_start);
                push_code(
                    &mut segments,
                    &mut list_context,
                    fence_start,
                    fence_content_start,
                    fence_content_lines,
                    raw_content_end,
                    line_end,
                );
                fence = None;
                previous_line_was_blank = true;
                if line_break == text.len() {
                    break;
                }
                line_start = line_break + 1;
                continue;
            }
            if !may_close_fence(bytes, line_start, line_end, active_fence) {
                fence_content_lines += 1;
                if line_break == text.len() {
                    break;
                }
                line_start = line_break + 1;
                continue;
            }
            let raw_prev_end = line_start.saturating_sub(1);
            push_code(
                &mut segments,
                &mut list_context,
                fence_start,
                fence_content_start,
                fence_content_lines,
                raw_prev_end.max(fence_content_start),
                without_cr(bytes, fence_start, raw_prev_end),
            );
            fence = None;
            is_fence_readable = false;
        }

        if is_blank_line_bytes(bytes, line_start, line_end) {
            end_run(&mut run_lines, &mut segments, &mut list_context);
            previous_line_was_blank = true;
            if line_break == text.len() {
                break;
            }
            line_start = line_break + 1;
            continue;
        }

        let is_fence_like = is_fence_like_line(bytes, line_start, line_end);

        if let Some(ends) = html_block_ends {
            if line_holds_one_of(text, line_start, line_end, ends) {
                html_block_ends = None;
            }
            if is_fence_like {
                is_fence_readable = false;
            }
        } else {
            let opening = if is_fence_readable && previous_line_was_blank {
                get_fence_opening(bytes, line_start, line_end)
            } else {
                None
            };
            if let Some(open_fence) = opening {
                end_run(&mut run_lines, &mut segments, &mut list_context);
                fence = Some(open_fence);
                fence_start = line_start;
                fence_content_start = (line_break + 1).min(text.len());
                fence_content_lines = 0;
                previous_line_was_blank = false;
                if line_break == text.len() {
                    break;
                }
                line_start = line_break + 1;
                continue;
            }
            if is_fence_like {
                is_fence_readable = false;
            }
            html_block_ends = get_open_html_block_ends(text, line_start, line_end);
        }

        run_lines.push((line_start, line_end));
        previous_line_was_blank = false;
        if line_break == text.len() {
            break;
        }
        line_start = line_break + 1;
    }

    if fence.is_some() {
        let mut content_end = text.len();
        if content_end > fence_content_start && bytes[content_end - 1] == b'\n' {
            content_end -= 1;
        }
        push_code(
            &mut segments,
            &mut list_context,
            fence_start,
            fence_content_start,
            fence_content_lines,
            content_end,
            text.len(),
        );
    }

    end_run(&mut run_lines, &mut segments, &mut list_context);
    segments
}

const fn get_code_block_lines(block: &CodeBlock, limits: SlowMarkdownLimits) -> usize {
    2 + if limits.hold_back_code_block_content {
        if block.content_lines > 0 {
            1
        } else {
            0
        }
    } else {
        block.content_lines
    }
}

fn choose_segments_to_hold_back(
    segments: &[Segment],
    limits: SlowMarkdownLimits,
) -> HashSet<usize> {
    let mut held: HashSet<usize> = HashSet::new();

    for (idx, seg) in segments.iter().enumerate() {
        if let Segment::Run(run) = seg {
            if run.lines > limits.max_run_lines
                || run.longest_unit_lines > limits.max_unit_lines
                || run.longest_unit > limits.max_unit_length
                || run.nesting_depth > limits.max_nesting_depth
                || run.cells_per_line > limits.max_cells_per_line
            {
                held.insert(idx);
            }
        }
    }

    let hold_back_until = |held: &mut HashSet<usize>,
                           measure: fn(&Segment, SlowMarkdownLimits) -> Option<usize>,
                           limit: usize| {
        let mut kept: Vec<(usize, usize)> = Vec::new();
        let mut total = 0usize;
        for (idx, seg) in segments.iter().enumerate() {
            if held.contains(&idx) {
                continue;
            }
            if let Some(size) = measure(seg, limits) {
                kept.push((idx, size));
                total = total.saturating_add(size);
            }
        }
        if total <= limit {
            return;
        }
        kept.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
        for (idx, size) in kept {
            if total <= limit {
                return;
            }
            held.insert(idx);
            total = total.saturating_sub(size);
        }
    };

    if limits.max_inline_work < usize::MAX {
        hold_back_until(
            &mut held,
            |seg, _| match seg {
                Segment::Run(r) => Some(r.inline_work),
                Segment::Code(_) => None,
            },
            limits.max_inline_work,
        );
    }

    if limits.max_lines < usize::MAX {
        hold_back_until(
            &mut held,
            |seg, lim| match seg {
                Segment::Run(r) => Some(r.lines),
                Segment::Code(b) => Some(get_code_block_lines(b, lim)),
            },
            limits.max_lines,
        );
    }

    held
}

fn has_line_nested_deeper_than(text: &str, max_depth: usize) -> bool {
    let bytes = text.as_bytes();
    let mut line_start = 0usize;
    loop {
        let line_break = text[line_start..]
            .find('\n')
            .map_or(text.len(), |rel| line_start + rel);
        let line_end = without_cr(bytes, line_start, line_break);
        if read_line_start(bytes, line_start, line_end).nesting_depth > max_depth {
            return true;
        }
        if line_break == text.len() {
            return false;
        }
        line_start = line_break + 1;
    }
}

/// Measures all non-code Markdown runs in `text` using `limits`'s counting flags.
pub fn measure_slow_markdown_runs(text: &str, limits: SlowMarkdownLimits) -> Vec<SlowMarkdownRun> {
    let counting = InlineCounting {
        count_url_literals: limits.count_url_literals,
        count_word_underscores: limits.count_word_underscores,
        count_as_marked: limits.count_as_marked,
    };
    read_segments(text, counting)
        .into_iter()
        .filter_map(|seg| match seg {
            Segment::Run(run) => Some(run),
            Segment::Code(_) => None,
        })
        .collect()
}

/// Measures all top-level fenced code blocks recognized by `SlowMarkdown`,
/// matching Node's `measureSlowMarkdownCodeBlocks`.
pub fn measure_slow_markdown_code_blocks(text: &str) -> Vec<SlowMarkdownCodeBlock> {
    let counting = InlineCounting {
        count_url_literals: false,
        count_word_underscores: false,
        count_as_marked: false,
    };
    read_segments(text, counting)
        .into_iter()
        .filter_map(|seg| match seg {
            Segment::Code(b) => Some(SlowMarkdownCodeBlock {
                start: b.start,
                end: b.end,
                content_lines: b.content_lines,
            }),
            Segment::Run(_) => None,
        })
        .collect()
}

/// Holds back runs exceeding `limits` (or fenced code block contents when
/// `limits.hold_back_code_block_content` keeps other runs from being held back).
/// Matches Node's `holdBackSlowMarkdown`.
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
    let mut applied = limits;
    if text.len() <= SLOW_MARKDOWN_MIN_LENGTH || utf16_len(text) <= SLOW_MARKDOWN_MIN_LENGTH {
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

    let counting = InlineCounting {
        count_url_literals: applied.count_url_literals,
        count_word_underscores: applied.count_word_underscores,
        count_as_marked: applied.count_as_marked,
    };
    let segments = read_segments(text, counting);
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
    let mut copied_up_to = 0usize;
    let mut changed = false;
    let mut stretch: Option<(usize, usize)> = None;

    let end_stretch = |stretch: &mut Option<(usize, usize)>,
                       out: &mut String,
                       copied_up_to: &mut usize,
                       changed: &mut bool,
                       hold_lines: &mut FL| {
        if let Some((start, end)) = stretch.take() {
            out.push_str(&text[*copied_up_to..start]);
            out.push_str(&hold_lines(&text[start..end]));
            *copied_up_to = end;
            *changed = true;
        }
    };

    for (idx, seg) in segments.iter().enumerate() {
        if held.contains(&idx) {
            let (seg_start, seg_end) = match seg {
                Segment::Run(r) => (r.start, r.end),
                Segment::Code(b) => (b.start, b.end),
            };
            stretch = Some(match stretch {
                None => (seg_start, seg_end),
                Some((s, _)) => (s, seg_end),
            });
            continue;
        }

        end_stretch(
            &mut stretch,
            &mut out,
            &mut copied_up_to,
            &mut changed,
            &mut hold_lines,
        );

        if let Segment::Code(block) = seg {
            if applied.hold_back_code_block_content && block.content_end > block.content_start {
                out.push_str(&text[copied_up_to..block.content_start]);
                out.push_str(&hold_code(&text[block.content_start..block.content_end]));
                copied_up_to = block.content_end;
                changed = true;
            }
        }
    }

    end_stretch(
        &mut stretch,
        &mut out,
        &mut copied_up_to,
        &mut changed,
        &mut hold_lines,
    );

    if !changed {
        return text.to_owned();
    }
    out.push_str(&text[copied_up_to..]);
    out
}
