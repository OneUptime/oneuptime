//! Full linear-time port of Node's `Common/Utils/Markdown/SlowMarkdown.ts`, as the
//! email renderer asks it: measures what each run of lines costs `marked` (#7598)
//! and how deep its lines are nested, and holds back the runs that are too much
//! before the Markdown is parsed.

mod marked;

use crate::fit::utf16_len;
use marked::{
    flush_marked_list_item, read_marked_line, read_marked_list_line, MarkedListContext,
    MarkedListLineArgs, UnitWork,
};
pub use marked::{
    get_marked_definition_address_start, MARKED_LIST_LINE_SHARE, MARKED_MASKED_ITEM_SHARE,
    MARKED_TAIL_READING_SHARE, MAX_MARKED_LABEL_LENGTH,
};
#[cfg(any(test, feature = "testkit"))]
pub use marked::{get_marked_line_work, get_marked_link_end, MarkedLineWork};
use std::collections::HashSet;

/// Minimum length (in UTF-16 code units) before what a text costs is measured
/// (deep quote/list nesting is still checked on shorter inputs).
pub const SLOW_MARKDOWN_MIN_LENGTH: usize = 2_048;
/// What all runs of a text together may cost (`4 MiB` equivalent work units).
pub const SLOW_MARKDOWN_MAX_INLINE_WORK: usize = 4 * 1024 * 1024;
/// Maximum quote/list nesting depth allowed in any line.
pub const SLOW_MARKDOWN_MAX_NESTING_DEPTH: usize = 16;

/// What a run of lines, none of them blank, costs `marked`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlowMarkdownRun {
    /// Byte offset where the run starts.
    pub start: usize,
    /// Byte offset where the run ends (before trailing `\r` / `\n`).
    pub end: usize,
    /// Estimated work for the run's inline text and list items.
    pub inline_work: usize,
    /// Maximum quote/list nesting depth across lines in this run.
    pub nesting_depth: usize,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Fence {
    pub(super) character: u8,
    pub(super) length: usize,
}

/// A part of a text. A fenced code block costs `marked` nothing.
#[derive(Debug, Clone, Copy)]
enum Segment {
    Run(SlowMarkdownRun),
    Code,
}

pub(super) const fn is_space_or_tab(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

/// Where each line of `text` starts and ends, its line break left out.
fn line_bounds(text: &str) -> impl Iterator<Item = (usize, usize)> + '_ {
    let mut next_start = 0usize;
    text.split('\n').map(move |line| {
        let start = next_start;
        next_start += line.len() + 1;
        (start, start + line.strip_suffix('\r').unwrap_or(line).len())
    })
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

/// What the lines at `bounds` cost. A list goes on from the run before in `list_context`.
fn measure_run(
    text: &str,
    bounds: &[(usize, usize)],
    list_context: &mut Option<MarkedListContext>,
) -> SlowMarkdownRun {
    let bytes = text.as_bytes();
    let mut inline_work = 0usize;
    let mut nesting_depth = 0usize;
    let mut unit = UnitWork::new();
    let mut unit_length = 0usize;
    let mut unit_kind: Option<UnitKind> = None;
    let mut context = list_context.take();
    let mut list_costs = 0usize;

    for (index, &(line_start, line_end)) in bounds.iter().enumerate() {
        let start = read_line_start(bytes, line_start, line_end);
        let starts_unit = match start.unit_start {
            Some(UnitKind::Bullet | UnitKind::Heading) => true,
            Some(kind) => start.is_first_ordered || unit_kind == Some(kind),
            None => false,
        };
        if starts_unit {
            inline_work = inline_work.saturating_add(unit.cost(unit_length));
            unit = UnitWork::new();
            unit_length = 0;
            unit_kind = start.unit_start;
        }

        unit_length += utf16_len(&text[line_start..line_end]) + 1;
        context = read_marked_list_line(
            &MarkedListLineArgs {
                text,
                start: line_start,
                end: line_end,
                starts_heading: starts_unit && unit_kind == Some(UnitKind::Heading),
                is_first_line: index == 0,
            },
            context,
            &mut list_costs,
        );
        read_marked_line(text, start.content_start, line_end, &mut unit);
        nesting_depth = nesting_depth.max(start.nesting_depth);
    }

    if let Some(ctx) = context.as_mut() {
        flush_marked_list_item(ctx.item.as_mut(), &mut list_costs);
    }
    *list_context = context.filter(|ctx| ctx.quote_markers == 0);

    SlowMarkdownRun {
        start: bounds[0].0,
        end: bounds[bounds.len() - 1].1,
        inline_work: inline_work
            .saturating_add(unit.cost(unit_length))
            .saturating_add(list_costs),
        nesting_depth,
    }
}

fn read_segments(text: &str) -> Vec<Segment> {
    let bytes = text.as_bytes();
    let mut segments: Vec<Segment> = Vec::new();
    let mut run_lines: Vec<(usize, usize)> = Vec::new();
    let mut previous_line_was_blank = true;
    let mut fence: Option<Fence> = None;
    let mut html_block_ends: Option<&'static [&'static str]> = None;
    let mut is_fence_readable = true;
    let mut list_context: Option<MarkedListContext> = None;

    let end_run = |run_lines: &mut Vec<(usize, usize)>,
                   segments: &mut Vec<Segment>,
                   list_context: &mut Option<MarkedListContext>| {
        if !run_lines.is_empty() {
            segments.push(Segment::Run(measure_run(text, run_lines, list_context)));
            run_lines.clear();
        }
    };

    for (line_start, line_end) in line_bounds(text) {
        if let Some(open_fence) = fence {
            if is_fence_closing(bytes, line_start, line_end, open_fence) {
                fence = None;
                previous_line_was_blank = true;
                continue;
            }
            if !may_close_fence(bytes, line_start, line_end, open_fence) {
                continue;
            }
            // Parsers differ on whether this line ends the code: what follows is measured.
            fence = None;
            is_fence_readable = false;
        }

        if is_blank_line_bytes(bytes, line_start, line_end) {
            end_run(&mut run_lines, &mut segments, &mut list_context);
            previous_line_was_blank = true;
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
            if is_fence_readable && previous_line_was_blank {
                fence = get_fence_opening(bytes, line_start, line_end);
            }
            if fence.is_some() {
                end_run(&mut run_lines, &mut segments, &mut list_context);
                segments.push(Segment::Code);
                list_context = None;
                previous_line_was_blank = false;
                continue;
            }
            if is_fence_like {
                is_fence_readable = false;
            }
            html_block_ends = get_open_html_block_ends(text, line_start, line_end);
        }

        run_lines.push((line_start, line_end));
        previous_line_was_blank = false;
    }

    end_run(&mut run_lines, &mut segments, &mut list_context);
    segments
}

/// Which of `segments` are held back: the runs nested too deep, and of the others
/// the costliest (of runs that cost the same, the last) until all that stay cost
/// at most `max_inline_work`.
fn choose_segments_to_hold_back(segments: &[Segment], max_inline_work: usize) -> HashSet<usize> {
    let mut held: HashSet<usize> = HashSet::new();
    let mut kept: Vec<(usize, usize)> = Vec::new();
    let mut total = 0usize;
    for (index, segment) in segments.iter().enumerate() {
        let Segment::Run(run) = segment else {
            continue;
        };
        if run.nesting_depth > SLOW_MARKDOWN_MAX_NESTING_DEPTH {
            held.insert(index);
        } else {
            kept.push((index, run.inline_work));
            total = total.saturating_add(run.inline_work);
        }
    }

    kept.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.0.cmp(&a.0)));
    for (index, inline_work) in kept {
        if total <= max_inline_work {
            break;
        }
        held.insert(index);
        total = total.saturating_sub(inline_work);
    }
    held
}

fn has_line_nested_too_deep(text: &str) -> bool {
    let bytes = text.as_bytes();
    line_bounds(text).any(|(start, end)| {
        read_line_start(bytes, start, end).nesting_depth > SLOW_MARKDOWN_MAX_NESTING_DEPTH
    })
}

/// What each run of `text` outside of code blocks costs.
#[cfg(any(test, feature = "testkit"))]
pub fn measure_slow_markdown_runs(text: &str) -> Vec<SlowMarkdownRun> {
    read_segments(text)
        .into_iter()
        .filter_map(|segment| match segment {
            Segment::Run(run) => Some(run),
            Segment::Code => None,
        })
        .collect()
}

/// Puts what `hold_lines` answers in the place of the runs that would cost `marked`
/// too much, as Node's `holdBackSlowMarkdown` does for an email. Runs held back one
/// after the other are held back together.
pub fn hold_back_slow_markdown<F>(text: &str, mut hold_lines: F) -> String
where
    F: FnMut(&str) -> String,
{
    // Of a short text only the nesting counts.
    let is_short =
        text.len() <= SLOW_MARKDOWN_MIN_LENGTH || utf16_len(text) <= SLOW_MARKDOWN_MIN_LENGTH;
    if is_short && !has_line_nested_too_deep(text) {
        return text.to_owned();
    }
    let max_inline_work = if is_short {
        usize::MAX
    } else {
        SLOW_MARKDOWN_MAX_INLINE_WORK
    };

    let segments = read_segments(text);
    let held = choose_segments_to_hold_back(&segments, max_inline_work);
    let mut stretches: Vec<(usize, usize)> = Vec::new();
    let mut is_after_held = false;
    for (index, segment) in segments.iter().enumerate() {
        match segment {
            Segment::Run(run) if held.contains(&index) => {
                match stretches.last_mut().filter(|_| is_after_held) {
                    Some(stretch) => stretch.1 = run.end,
                    None => stretches.push((run.start, run.end)),
                }
                is_after_held = true;
            }
            _ => is_after_held = false,
        }
    }

    let mut out = String::with_capacity(text.len());
    let mut copied_up_to = 0usize;
    for (start, end) in stretches {
        out.push_str(&text[copied_up_to..start]);
        out.push_str(&hold_lines(&text[start..end]));
        copied_up_to = end;
    }
    out.push_str(&text[copied_up_to..]);
    out
}
