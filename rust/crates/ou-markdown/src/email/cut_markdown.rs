//! Cuts over-long email Markdown cleanly to [`super::MAX_MARKED_EMAIL_MARKDOWN_LENGTH`] while
//! preserving link and image reference definitions past the cut (`#21287`, Node `#6963`, `#7230`,
//! `#7602`).
//!
//! When email Markdown exceeds the parser cap:
//! - Never splits a UTF-8 character, a `HELD` placeholder token, an inline image `![alt](...)`,
//!   or a link reference definition `[label]: ...`.
//! - Scans the remaining Markdown linearly in `O(n)` time (tracking CommonMark fenced code
//!   blocks, indented code blocks, HTML blocks, paragraphs, blockquotes, and list items up to
//!   16 levels deep) to collect definitions whose labels are referenced in the kept prefix.
//! - Supplies those cut-off definitions to `pulldown-cmark` via [`BrokenLinkCallback`] so kept
//!   references (full, collapsed, and shortcut links and images, including screenshots whose
//!   base64 data was held back) resolve to their target URLs/images/titles — or plain link/alt
//!   text when a URL is disallowed — without ever leaking raw `[text][ref]` Markdown or needing
//!   to shrink the kept prefix when many shortcut references exist.

use super::{floor_char_boundary, HELD_CLOSE, HELD_OPEN_MARK, MAX_HELD_TOKEN_LENGTH};
use pulldown_cmark::{BrokenLink, BrokenLinkCallback, CowStr, Options, Parser};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};

/// Maximum CommonMark link label length in bytes (CommonMark Spec §4.7).
const MAX_LINK_LABEL_BYTES: usize = 999;

/// Maximum blockquote/list nesting depth inspected for link reference definitions
/// (matches `SLOW_MARKDOWN_MAX_NESTING_DEPTH` / Node `MAX_DEFINITION_NESTING_DEPTH`).
const MAX_DEFINITION_NESTING_DEPTH: usize = 16;

/// Maximum lines assembled for a single multi-line link reference definition candidate.
const MAX_DEF_LINES: usize = 32;

/// Window on the cut line inspected for an inline image `![alt](...)` split by the cut.
const MAX_INLINE_IMAGE_WINDOW: usize = 1024;

/// CommonMark HTML block type-6 tag names (case-insensitive).
const HTML_BLOCK_TYPE6_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "base",
    "basefont",
    "blockquote",
    "body",
    "caption",
    "center",
    "col",
    "colgroup",
    "dd",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "dt",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "form",
    "frame",
    "frameset",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "head",
    "header",
    "hr",
    "html",
    "iframe",
    "legend",
    "li",
    "link",
    "main",
    "menu",
    "menuitem",
    "meta",
    "nav",
    "noframes",
    "ol",
    "optgroup",
    "option",
    "p",
    "param",
    "search",
    "section",
    "summary",
    "table",
    "tbody",
    "td",
    "tfoot",
    "th",
    "thead",
    "title",
    "tr",
    "track",
    "ul",
];

/// CommonMark HTML block type-1 raw-text tag names (case-insensitive).
const HTML_BLOCK_TYPE1_TAGS: &[&str] = &["pre", "script", "style", "textarea"];

/// Email Markdown cut to fit the parser budget, together with any link/image reference
/// definitions found after the cut that the kept prefix references.
#[derive(Debug)]
pub(super) struct CutMarkdown<'a> {
    pub(super) kept: Cow<'a, str>,
    pub(super) was_cut: bool,
    pub(super) cut_off_defs: HashMap<String, (String, String)>,
}

/// Resolves broken reference links in the kept prefix from link reference definitions that
/// appeared after the cut point.
pub(super) struct CutOffDefsCallback<'a>(pub(super) &'a HashMap<String, (String, String)>);

impl<'input> BrokenLinkCallback<'input> for CutOffDefsCallback<'_> {
    fn handle_broken_link(
        &mut self,
        link: BrokenLink<'input>,
    ) -> Option<(CowStr<'input>, CowStr<'input>)> {
        let key = normalize_link_label(link.reference.as_ref());
        let (dest, title) = self.0.get(&key)?;
        Some((dest.clone().into(), title.clone().into()))
    }
}

/// Normalizes a CommonMark link label: trims leading/trailing whitespace, collapses internal
/// whitespace runs to a single ASCII space, and applies Unicode case folding (`ß` -> `ss`).
/// Backslash escapes are preserved as written per CommonMark Spec §4.7.
pub(super) fn normalize_link_label(label: &str) -> String {
    let trimmed = label.trim();
    let mut collapsed = String::with_capacity(trimmed.len());
    let mut in_ws = false;
    for ch in trimmed.chars() {
        if ch.is_whitespace() {
            if !in_ws {
                collapsed.push(' ');
                in_ws = true;
            }
        } else {
            in_ws = false;
            for upper in ch.to_uppercase() {
                for lower in upper.to_lowercase() {
                    collapsed.push(lower);
                }
            }
        }
    }
    collapsed
}

/// Cuts `markdown` to at most `max_length` bytes while keeping track of link/image reference
/// definitions past the cut that the kept prefix references.
pub(super) fn cut_email_markdown<'a>(markdown: &'a str, max_length: usize) -> CutMarkdown<'a> {
    if markdown.len() <= max_length {
        return CutMarkdown {
            kept: Cow::Borrowed(markdown),
            was_cut: false,
            cut_off_defs: HashMap::new(),
        };
    }

    let normalized: Cow<'a, str> = if markdown.contains('\r') {
        Cow::Owned(normalize_line_endings(markdown))
    } else {
        Cow::Borrowed(markdown)
    };
    if normalized.len() <= max_length {
        return CutMarkdown {
            kept: normalized,
            was_cut: false,
            cut_off_defs: HashMap::new(),
        };
    }

    let mut cut = initial_safe_cut(&normalized, max_length);
    let needed_labels = collect_bracketed_labels(&normalized[..cut]);
    let cut_off_defs = scan_definitions_and_avoid_split(&normalized, &mut cut, &needed_labels);

    let kept = match normalized {
        Cow::Borrowed(s) => Cow::Borrowed(&s[..cut]),
        Cow::Owned(mut s) => {
            s.truncate(cut);
            Cow::Owned(s)
        }
    };

    CutMarkdown {
        kept,
        was_cut: true,
        cut_off_defs,
    }
}

/// Replaces `\r\n` and standalone `\r` with `\n` in a single linear pass.
fn normalize_line_endings(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut copied = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            out.push_str(&text[copied..i]);
            out.push('\n');
            if i + 1 < bytes.len() && bytes[i + 1] == b'\n' {
                i += 2;
            } else {
                i += 1;
            }
            copied = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// Finds a byte offset `<= max_length` on a UTF-8 boundary that splits neither a `HELD` token
/// nor an inline image `![alt](dest)`.
fn initial_safe_cut(text: &str, max_length: usize) -> usize {
    let mut cut = floor_char_boundary(text, max_length);

    // Never split a `HELD` placeholder token.
    let tail = floor_char_boundary(text, cut.saturating_sub(MAX_HELD_TOKEN_LENGTH));
    if let Some(open) = text[tail..cut]
        .rfind(HELD_OPEN_MARK)
        .map(|at| tail + at)
        .filter(|&open| !text[open..cut].contains(HELD_CLOSE))
    {
        cut = open;
    }

    // Never split an inline image `![alt](...)` on the cut line: scan complete `![...](...)`
    // spans crossing `cut` on the cut line and back up before `![`.
    let line_start = text[..cut].rfind('\n').map_or(0, |nl| nl + 1);
    let window_start =
        floor_char_boundary(text, cut.saturating_sub(MAX_INLINE_IMAGE_WINDOW)).max(line_start);
    let line_end = text[cut..]
        .find('\n')
        .map_or(text.len(), |off| cut + off)
        .min(floor_char_boundary(
            text,
            cut.saturating_add(MAX_INLINE_IMAGE_WINDOW),
        ));

    let mut search = window_start;
    while search < cut {
        let Some(rel) = text[search..line_end].find("![") else {
            break;
        };
        let img_start = search + rel;
        if img_start >= cut {
            break;
        }
        if let Some(img_end) = inline_image_end(text, img_start, line_end) {
            if img_end > cut {
                cut = img_start;
                break;
            }
            search = img_end;
        } else {
            search = img_start + 2;
        }
    }

    cut
}

/// If `text[img_start..line_end]` starts an inline image `![alt](dest)`, returns the byte
/// offset just past its closing `)`.
fn inline_image_end(text: &str, img_start: usize, line_end: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let mut i = img_start + 2;
    while i < line_end {
        match bytes[i] {
            b'\\' => i += 2,
            b'[' => return None,
            b']' => break,
            _ => i += 1,
        }
    }
    if i + 1 >= line_end || bytes[i] != b']' || bytes[i + 1] != b'(' {
        return None;
    }
    i += 2;
    let mut paren_depth = 0usize;
    while i < line_end {
        match bytes[i] {
            b'\\' => i += 2,
            b'(' => {
                paren_depth += 1;
                i += 1;
            }
            b')' => {
                if paren_depth == 0 {
                    return Some(i + 1);
                }
                paren_depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

/// Collects every normalized candidate `[label]` appearing in `prefix` in strictly linear time.
/// CommonMark link labels cannot contain unescaped `[` or `]` and are at most 999 bytes, so
/// collecting every innermost non-blank bracketed span is a sound superset of every real full,
/// collapsed, and shortcut link/image reference in `prefix`.
fn collect_bracketed_labels(prefix: &str) -> HashSet<String> {
    let mut labels = HashSet::new();
    let bytes = prefix.as_bytes();
    let mut open: Option<usize> = None;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => {
                if open.is_some() && i + 1 < bytes.len() && bytes[i + 1] != b'\n' {
                    i += 2;
                    continue;
                }
            }
            b'[' => {
                open = Some(i + 1);
            }
            b']' => {
                if let Some(start) = open.take() {
                    let raw = &prefix[start..i];
                    if !raw.is_empty()
                        && raw.len() <= MAX_LINK_LABEL_BYTES
                        && !raw.chars().all(char::is_whitespace)
                    {
                        labels.insert(normalize_link_label(raw));
                    }
                }
            }
            _ => {}
        }
        i += 1;
    }
    labels
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HtmlBlockEnd {
    /// Type 1: ends on a line containing `</pre>`, `</script>`, `</style>`, or `</textarea>`.
    Type1,
    /// Type 2: ends on a line containing `-->`.
    Comment,
    /// Type 3: ends on a line containing `?>`.
    ProcessingInstruction,
    /// Type 4: ends on a line containing `>`.
    Declaration,
    /// Type 5: ends on a line containing `]]>`.
    Cdata,
    /// Type 6 / 7: ends on a blank line.
    BlankLine,
}

impl HtmlBlockEnd {
    fn closes_on_line(self, line: &str) -> bool {
        match self {
            Self::Type1 => {
                let lower = line.to_ascii_lowercase();
                lower.contains("</pre>")
                    || lower.contains("</script>")
                    || lower.contains("</style>")
                    || lower.contains("</textarea>")
            }
            Self::Comment => line.contains("-->"),
            Self::ProcessingInstruction => line.contains("?>"),
            Self::Declaration => line.contains('>'),
            Self::Cdata => line.contains("]]>"),
            Self::BlankLine => false,
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct StrippedLine<'a> {
    content: &'a str,
    bq_depth: usize,
    opened_container: bool,
    leading_spaces: usize,
}

/// Counts leading spaces (with tab expanding to the next multiple of 4) and returns
/// `(columns, byte_offset)` where `byte_offset` is the first non-space/tab byte.
fn leading_indent(s: &str, start_col: usize) -> (usize, usize) {
    let mut col = start_col;
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b' ' => col += 1,
            b'\t' => col += 4 - (col % 4),
            _ => break,
        }
        i += 1;
    }
    (col - start_col, i)
}

/// Checks whether `s` (after 0..=3 spaces) starts a CommonMark list marker (`- `, `* `, `+ `,
/// `1. `, `1) `). Returns `(marker_bytes_consumed, content_indent_delta)` on match.
fn match_list_marker(s: &str, leading_spaces: usize) -> Option<(usize, usize)> {
    let bytes = s.as_bytes();
    let first = *bytes.first()?;
    let after_marker = if matches!(first, b'-' | b'*' | b'+') {
        1
    } else if first.is_ascii_digit() {
        let mut digits = 1usize;
        while digits < bytes.len() && digits < 9 && bytes[digits].is_ascii_digit() {
            digits += 1;
        }
        if digits < bytes.len() && matches!(bytes[digits], b'.' | b')') {
            digits + 1
        } else {
            return None;
        }
    } else {
        return None;
    };

    if after_marker == bytes.len() {
        return Some((after_marker, leading_spaces + after_marker + 1));
    }
    if !matches!(bytes[after_marker], b' ' | b'\t') {
        return None;
    }
    let rest = &s[after_marker..];
    if rest.trim().is_empty() {
        return Some((bytes.len(), leading_spaces + after_marker + 1));
    }
    let (sp_cols, sp_bytes) = leading_indent(rest, leading_spaces + after_marker);
    if sp_cols >= 5 {
        // Indented code inside list item: only 1 space belongs to the list marker.
        Some((after_marker + 1, leading_spaces + after_marker + 1))
    } else {
        Some((
            after_marker + sp_bytes,
            leading_spaces + after_marker + sp_cols,
        ))
    }
}

/// Strips up to `MAX_DEFINITION_NESTING_DEPTH` blockquote (`>`) and list-item container prefixes
/// from `line`, updating `list_indents` in place.
fn strip_containers<'a>(line: &'a str, list_indents: &mut Vec<usize>) -> StrippedLine<'a> {
    let mut rest = line;
    let mut bq_depth = 0usize;
    let mut opened_container = false;
    let mut col = 0usize;
    let mut list_idx = 0usize;

    for _ in 0..MAX_DEFINITION_NESTING_DEPTH {
        let (indent, byte_off) = leading_indent(rest, col);
        let after_indent = &rest[byte_off..];

        // Blockquote marker `>` (up to 3 spaces before `>`).
        if indent <= 3 && after_indent.starts_with('>') {
            bq_depth += 1;
            let mut consume = byte_off + 1;
            col += indent + 1;
            if rest.as_bytes().get(consume) == Some(&b' ') {
                consume += 1;
                col += 1;
            } else if rest.as_bytes().get(consume) == Some(&b'\t') {
                // Consume 1 space of the tab as optional blockquote space; leave remainder if any.
                consume += 1;
                col += 4 - (col % 4);
            }
            rest = &rest[consume..];
            continue;
        }

        // Active list-item continuation indentation.
        if let Some(&req_indent) = list_indents.get(list_idx) {
            if indent >= req_indent && !after_indent.is_empty() {
                // Consume exactly `req_indent` columns so additional spaces remain visible
                // (for indented code detection!).
                let mut consumed_cols = 0usize;
                let mut consumed_bytes = 0usize;
                let bytes = rest.as_bytes();
                while consumed_bytes < byte_off && consumed_cols < req_indent {
                    match bytes[consumed_bytes] {
                        b' ' => {
                            consumed_cols += 1;
                            consumed_bytes += 1;
                        }
                        b'\t' => {
                            let tab_width = 4 - ((col + consumed_cols) % 4);
                            consumed_cols += tab_width;
                            consumed_bytes += 1;
                        }
                        _ => break,
                    }
                }
                col += consumed_cols;
                rest = &rest[consumed_bytes..];
                list_idx += 1;
                continue;
            }
        }

        // New list item marker (not a thematic break like `---` or `* * *`).
        if indent <= 3 && !is_thematic_break(after_indent) {
            if let Some((marker_bytes, item_indent)) = match_list_marker(after_indent, indent) {
                list_indents.truncate(list_idx);
                list_indents.push(item_indent);
                list_idx += 1;
                col += item_indent;
                rest = &after_indent[marker_bytes..];
                opened_container = true;
                continue;
            }
        }

        break;
    }

    if !rest.trim().is_empty() {
        list_indents.truncate(list_idx);
    }

    let (leading_spaces, _) = leading_indent(rest, col);
    StrippedLine {
        content: rest,
        bq_depth,
        opened_container,
        leading_spaces,
    }
}

/// Strips a fixed blockquote depth and list indentation from a continuation line of a candidate
/// link reference definition (without opening new containers).
fn strip_continuation_prefix<'a>(
    line: &'a str,
    target_bq: usize,
    list_indents: &[usize],
) -> Option<&'a str> {
    let mut rest = line;
    let mut col = 0usize;
    for _ in 0..target_bq {
        let (indent, byte_off) = leading_indent(rest, col);
        let after_indent = &rest[byte_off..];
        if indent <= 3 && after_indent.starts_with('>') {
            let mut consume = byte_off + 1;
            col += indent + 1;
            if rest.as_bytes().get(consume) == Some(&b' ') {
                consume += 1;
                col += 1;
            } else if rest.as_bytes().get(consume) == Some(&b'\t') {
                consume += 1;
                col += 4 - (col % 4);
            }
            rest = &rest[consume..];
        } else {
            // Lazy continuation inside a blockquote is allowed for multi-line definitions in
            // CommonMark only if not blank; treat unquoted non-blank lines as lazy continuation.
            if rest.trim().is_empty() {
                return None;
            }
            break;
        }
    }
    for &req_indent in list_indents {
        let (indent, byte_off) = leading_indent(rest, col);
        if indent >= req_indent && !rest[byte_off..].is_empty() {
            let mut consumed_cols = 0usize;
            let mut consumed_bytes = 0usize;
            let bytes = rest.as_bytes();
            while consumed_bytes < byte_off && consumed_cols < req_indent {
                match bytes[consumed_bytes] {
                    b' ' => {
                        consumed_cols += 1;
                        consumed_bytes += 1;
                    }
                    b'\t' => {
                        consumed_cols += 4 - ((col + consumed_cols) % 4);
                        consumed_bytes += 1;
                    }
                    _ => break,
                }
            }
            col += consumed_cols;
            rest = &rest[consumed_bytes..];
        } else {
            break;
        }
    }
    Some(rest)
}

fn is_thematic_break(trimmed: &str) -> bool {
    let Some(marker) = trimmed
        .as_bytes()
        .first()
        .copied()
        .filter(|b| matches!(b, b'-' | b'*' | b'_'))
    else {
        return false;
    };
    let mut count = 0usize;
    for b in trimmed.bytes() {
        if b == marker {
            count += 1;
        } else if !matches!(b, b' ' | b'\t') {
            return false;
        }
    }
    count >= 3
}

fn is_atx_heading(trimmed: &str) -> bool {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    (1..=6).contains(&hashes)
        && trimmed
            .as_bytes()
            .get(hashes)
            .is_none_or(|&b| matches!(b, b' ' | b'\t'))
}

fn is_setext_underline(trimmed: &str) -> bool {
    let Some(marker) = trimmed
        .as_bytes()
        .first()
        .copied()
        .filter(|b| matches!(b, b'=' | b'-'))
    else {
        return false;
    };
    let rest = trimmed.trim_end_matches([' ', '\t']);
    !rest.is_empty() && rest.bytes().all(|b| b == marker)
}

fn parse_fence_open(trimmed: &str) -> Option<(u8, usize)> {
    let ch = *trimmed.as_bytes().first()?;
    if !matches!(ch, b'`' | b'~') {
        return None;
    }
    let len = trimmed.bytes().take_while(|&b| b == ch).count();
    if len < 3 {
        return None;
    }
    let info = &trimmed[len..];
    if ch == b'`' && info.contains('`') {
        return None;
    }
    Some((ch, len))
}

fn is_fence_close(trimmed: &str, fence_ch: u8, fence_len: usize) -> bool {
    let count = trimmed.bytes().take_while(|&b| b == fence_ch).count();
    count >= fence_len && trimmed[count..].bytes().all(|b| matches!(b, b' ' | b'\t'))
}

fn detect_html_block_start(trimmed: &str, in_paragraph: bool) -> Option<HtmlBlockEnd> {
    if !trimmed.starts_with('<') {
        return None;
    }
    if trimmed.starts_with("<!--") {
        return Some(HtmlBlockEnd::Comment);
    }
    if trimmed.starts_with("<?") {
        return Some(HtmlBlockEnd::ProcessingInstruction);
    }
    if trimmed.starts_with("<![CDATA[") {
        return Some(HtmlBlockEnd::Cdata);
    }
    if trimmed.starts_with("<!")
        && trimmed
            .as_bytes()
            .get(2)
            .is_some_and(u8::is_ascii_alphabetic)
    {
        return Some(HtmlBlockEnd::Declaration);
    }

    let after_lt = &trimmed[1..];
    let (is_closing, tag_start) = match after_lt.strip_prefix('/') {
        Some(rest) => (true, rest),
        None => (false, after_lt),
    };
    let name_len = tag_start
        .bytes()
        .take_while(|b| b.is_ascii_alphanumeric() || *b == b'-')
        .count();
    if name_len == 0 || name_len > 12 {
        return None;
    }
    let tag_lower = tag_start[..name_len].to_ascii_lowercase();
    let after_name = &tag_start[name_len..];

    if !is_closing
        && HTML_BLOCK_TYPE1_TAGS.contains(&tag_lower.as_str())
        && after_name
            .as_bytes()
            .first()
            .is_none_or(|&b| matches!(b, b' ' | b'\t' | b'>'))
    {
        return Some(HtmlBlockEnd::Type1);
    }

    let valid_type6_boundary = after_name.is_empty()
        || after_name.starts_with([' ', '\t', '>'])
        || after_name.starts_with("/>");
    if valid_type6_boundary && HTML_BLOCK_TYPE6_TAGS.contains(&tag_lower.as_str()) {
        return Some(HtmlBlockEnd::BlankLine);
    }

    // Type 7: complete single open/close tag alone on a line (cannot interrupt a paragraph).
    if !in_paragraph {
        let stripped_end = trimmed.trim_end_matches([' ', '\t']);
        if stripped_end.ends_with('>') && !stripped_end[1..stripped_end.len() - 1].contains('<') {
            return Some(HtmlBlockEnd::BlankLine);
        }
    }

    None
}

/// Fast `O(label_len)` precheck before building a snippet and calling `pulldown-cmark`:
/// checks that the opening `[` on `lines[idx]` closes with `]:` within 999 bytes (without an
/// unescaped `[` inside the label). Rejects log timestamps like `[2026-12-27] INFO` in ~20 ns.
fn has_possible_def_colon(
    text: &str,
    lines: &[(usize, usize)],
    idx: usize,
    first_content: &str,
    bq_depth: usize,
    list_indents: &[usize],
) -> bool {
    let mut label_bytes = 0usize;
    let first_trimmed = first_content.trim_start_matches([' ', '\t']);
    let Some(mut scan) = first_trimmed.strip_prefix('[') else {
        return false;
    };
    let mut cur_line = idx;

    loop {
        let bytes = scan.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => {
                    if i + 1 < bytes.len() {
                        i += 2;
                        label_bytes += 2;
                        continue;
                    }
                    return false;
                }
                b'[' => return false,
                b']' => {
                    return bytes.get(i + 1) == Some(&b':');
                }
                _ => {
                    i += 1;
                    label_bytes += 1;
                    if label_bytes > MAX_LINK_LABEL_BYTES {
                        return false;
                    }
                }
            }
        }
        // Label may span lines (CommonMark §4.7).
        cur_line += 1;
        label_bytes += 1;
        if cur_line >= lines.len()
            || cur_line - idx >= MAX_DEF_LINES
            || label_bytes > MAX_LINK_LABEL_BYTES
        {
            return false;
        }
        let (ls, le) = lines[cur_line];
        let Some(cont) = strip_continuation_prefix(&text[ls..le], bq_depth, list_indents) else {
            return false;
        };
        if cont.trim().is_empty() {
            return false;
        }
        scan = cont;
    }
}

/// Parses a single candidate link reference definition starting at `lines[idx]` using
/// `pulldown-cmark` so destination, title, escapes, entities, and span match CommonMark exactly.
struct ParsedDef {
    consumed_lines: usize,
    label: String,
    dest: String,
    title: String,
}

fn try_parse_definition(
    text: &str,
    lines: &[(usize, usize)],
    idx: usize,
    first_content: &str,
    bq_depth: usize,
    list_indents: &[usize],
) -> Option<ParsedDef> {
    if !has_possible_def_colon(text, lines, idx, first_content, bq_depth, list_indents) {
        return None;
    }

    // Assemble only the lines that can belong to this single definition:
    // stop on a blank line, or once we have a destination and the next line cannot start or
    // continue a title (keeping consecutive definitions O(1) per definition).
    let mut snippet = String::with_capacity(first_content.len() + 64);
    let mut line_starts: Vec<usize> = Vec::with_capacity(4);
    line_starts.push(0);
    snippet.push_str(first_content);

    let first_after_colon = first_content
        .trim_start_matches([' ', '\t'])
        .strip_prefix('[')
        .and_then(|after_open| {
            let end = find_label_close_colon(after_open)?;
            Some(&after_open[end + 2..])
        });
    let mut seen_colon = first_after_colon.is_some();
    let mut seen_dest = first_after_colon.is_some_and(|after| !after.trim().is_empty());
    let mut in_title = false;
    let mut title_close_byte: Option<u8> = None;
    if let Some(after) = first_after_colon.filter(|_| seen_dest) {
        let after_dest = after_destination_slice(after.trim_start_matches([' ', '\t']));
        if let Some((opener, closed)) = title_opener_state(after_dest) {
            if !closed {
                in_title = true;
                title_close_byte = Some(opener);
            }
        }
    }

    let max_end = (idx + MAX_DEF_LINES).min(lines.len());
    let mut next_idx = idx + 1;
    while next_idx < max_end {
        let (ls, le) = lines[next_idx];
        let Some(cont) = strip_continuation_prefix(&text[ls..le], bq_depth, list_indents) else {
            break;
        };
        let cont_trimmed = cont.trim_start_matches([' ', '\t']);
        if cont_trimmed.is_empty() {
            break;
        }
        if seen_dest && !in_title {
            // Only pull the next line if it could start a title (`"`, `'`, or `(`).
            let starts_title = cont_trimmed.starts_with(['"', '\'', '(']);
            if !starts_title {
                break;
            }
            if let Some((closer, closed)) = title_opener_state(cont_trimmed) {
                snippet.push('\n');
                line_starts.push(snippet.len());
                snippet.push_str(cont);
                next_idx += 1;
                if closed {
                    break;
                }
                in_title = true;
                title_close_byte = Some(closer);
                continue;
            }
            break;
        }

        snippet.push('\n');
        line_starts.push(snippet.len());
        snippet.push_str(cont);
        next_idx += 1;

        if in_title {
            if let Some(closer) = title_close_byte {
                if line_has_unescaped_byte(cont, closer) {
                    break;
                }
            }
        } else if !seen_colon {
            if cont.contains("]:") {
                seen_colon = true;
                if cont
                    .split_once("]:")
                    .is_some_and(|(_, after)| !after.trim().is_empty())
                {
                    seen_dest = true;
                }
            }
        } else if !seen_dest {
            seen_dest = true;
            let after_dest = after_destination_slice(cont_trimmed);
            if let Some((closer, closed)) = title_opener_state(after_dest) {
                if !closed {
                    in_title = true;
                    title_close_byte = Some(closer);
                }
            }
        }
    }

    let parser = Parser::new_ext(&snippet, Options::empty());
    let first_line_end = line_starts.get(1).copied().unwrap_or(snippet.len());
    let (_, def) = parser
        .reference_definitions()
        .iter()
        .filter(|(_, def)| def.span.start < first_line_end)
        .min_by_key(|(_, def)| def.span.start)?;

    let span_end = def.span.end.min(snippet.len());
    // Trim trailing newline from span_end so we count only lines actually belonging to the def.
    let effective_end = if snippet[..span_end].ends_with('\n') {
        span_end - 1
    } else {
        span_end
    };
    let consumed_lines = line_starts
        .partition_point(|&start| start <= effective_end)
        .max(1);

    // Extract the raw label between `[` and `]:` at the start of the definition so our
    // normalized key matches `normalize_link_label(broken.reference)`.
    let def_slice = &snippet[def.span.start..span_end];
    let after_open = def_slice
        .trim_start_matches([' ', '\t'])
        .strip_prefix('[')?;
    let label_end = find_label_close_colon(after_open)?;
    let label = normalize_link_label(&after_open[..label_end]);

    Some(ParsedDef {
        consumed_lines,
        label,
        dest: def.dest.to_string(),
        title: def.title.as_deref().unwrap_or_default().to_string(),
    })
}

fn find_label_close_colon(after_open: &str) -> Option<usize> {
    let bytes = after_open.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'[' => return None,
            b']' if bytes.get(i + 1) == Some(&b':') => return Some(i),
            _ => i += 1,
        }
    }
    None
}

/// Skips past a link destination (`<...>` or non-whitespace token) and returns the remainder
/// trimmed of leading spaces/tabs.
fn after_destination_slice(s: &str) -> &str {
    let rest = if let Some(inner) = s.strip_prefix('<') {
        let bytes = inner.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            match bytes[i] {
                b'\\' => i += 2,
                b'>' => {
                    i += 1;
                    break;
                }
                _ => i += 1,
            }
        }
        &inner[i.min(inner.len())..]
    } else {
        let end = s
            .bytes()
            .position(|b| matches!(b, b' ' | b'\t'))
            .unwrap_or(s.len());
        &s[end..]
    };
    rest.trim_start_matches([' ', '\t'])
}

/// Inspects a slice starting at an optional title opener (`"`, `'`, or `(`). Returns
/// `Some((closing_byte, is_closed_on_this_line))` if a title begins here.
fn title_opener_state(s: &str) -> Option<(u8, bool)> {
    let closer = match *s.as_bytes().first()? {
        b'"' => b'"',
        b'\'' => b'\'',
        b'(' => b')',
        _ => return None,
    };
    let closed = line_has_unescaped_byte(&s[1..], closer);
    Some((closer, closed))
}

fn line_has_unescaped_byte(s: &str, target: u8) -> bool {
    let bytes = s.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == target {
            return true;
        }
        i += 1;
    }
    false
}

/// Scans `text` linearly in `O(n)` time:
/// - If any link reference definition straddles `*cut`, backs `*cut` up to its start so no
///   definition is cut in half.
/// - Collects the first definition of every label in `needed_labels` that appears at or after
///   `*cut` (and was not already defined before `*cut`).
fn scan_definitions_and_avoid_split(
    text: &str,
    cut: &mut usize,
    needed_labels: &HashSet<String>,
) -> HashMap<String, (String, String)> {
    let mut lines: Vec<(usize, usize)> = Vec::new();
    let mut start = 0usize;
    for (idx, b) in text.bytes().enumerate() {
        if b == b'\n' {
            lines.push((start, idx));
            start = idx + 1;
        }
    }
    if start < text.len() {
        lines.push((start, text.len()));
    }

    let mut defined_before_cut: HashSet<String> = HashSet::new();
    let mut cut_off_defs: HashMap<String, (String, String)> = HashMap::new();
    let mut open_fence: Option<(u8, usize, usize)> = None;
    let mut open_html: Option<HtmlBlockEnd> = None;
    let mut in_paragraph = false;
    let mut active_bq_depth = 0usize;
    let mut list_indents: Vec<usize> = Vec::new();

    let mut idx = 0usize;
    while idx < lines.len() {
        let (line_start, line_end) = lines[idx];
        if line_start >= *cut
            && (needed_labels.is_empty()
                || cut_off_defs.len() + defined_before_cut.len() >= needed_labels.len())
        {
            break;
        }

        let stripped = strip_containers(&text[line_start..line_end], &mut list_indents);
        if stripped.bq_depth != active_bq_depth {
            in_paragraph = false;
            if open_fence.is_some_and(|(_, _, fence_bq)| stripped.bq_depth < fence_bq) {
                open_fence = None;
            }
            if stripped.bq_depth < active_bq_depth {
                list_indents.clear();
            }
            active_bq_depth = stripped.bq_depth;
        }
        if stripped.opened_container {
            in_paragraph = false;
        }

        let trimmed = stripped.content.trim_start_matches([' ', '\t']);

        // Active HTML block.
        if let Some(html_end) = open_html {
            if html_end == HtmlBlockEnd::BlankLine {
                if trimmed.is_empty() {
                    open_html = None;
                    in_paragraph = false;
                }
            } else if html_end.closes_on_line(stripped.content) {
                open_html = None;
                in_paragraph = false;
            }
            idx += 1;
            continue;
        }

        // Active fenced code block.
        if let Some((fence_ch, fence_len, _)) = open_fence {
            if stripped.leading_spaces <= 3 && is_fence_close(trimmed, fence_ch, fence_len) {
                open_fence = None;
                in_paragraph = false;
            }
            idx += 1;
            continue;
        }

        // Blank line.
        if trimmed.is_empty() {
            in_paragraph = false;
            idx += 1;
            continue;
        }

        // Indented code block (cannot interrupt a paragraph).
        if !in_paragraph && stripped.leading_spaces >= 4 {
            idx += 1;
            continue;
        }

        if stripped.leading_spaces <= 3 {
            // Fenced code opener.
            if let Some((fence_ch, fence_len)) = parse_fence_open(trimmed) {
                open_fence = Some((fence_ch, fence_len, stripped.bq_depth));
                in_paragraph = false;
                idx += 1;
                continue;
            }

            // Setext heading underline ends a paragraph so the next line can define a reference.
            if in_paragraph && is_setext_underline(trimmed) {
                in_paragraph = false;
                idx += 1;
                continue;
            }

            // ATX heading or thematic break.
            if is_atx_heading(trimmed) || is_thematic_break(trimmed) {
                in_paragraph = false;
                idx += 1;
                continue;
            }

            // HTML block opener.
            if let Some(html_end) = detect_html_block_start(trimmed, in_paragraph) {
                if !html_end.closes_on_line(stripped.content) {
                    open_html = Some(html_end);
                }
                in_paragraph = false;
                idx += 1;
                continue;
            }

            // Link reference definition (cannot interrupt a paragraph).
            if !in_paragraph && trimmed.starts_with('[') {
                if let Some(def) = try_parse_definition(
                    text,
                    &lines,
                    idx,
                    stripped.content,
                    stripped.bq_depth,
                    &list_indents,
                ) {
                    let def_start = line_start;
                    let def_end = lines[idx + def.consumed_lines - 1].1;
                    if def_start < *cut && def_end > *cut {
                        *cut = def_start;
                    }
                    if def_start < *cut {
                        if needed_labels.contains(&def.label) {
                            defined_before_cut.insert(def.label);
                        }
                    } else if needed_labels.contains(&def.label)
                        && !defined_before_cut.contains(&def.label)
                    {
                        cut_off_defs
                            .entry(def.label)
                            .or_insert((def.dest, def.title));
                    }
                    idx += def.consumed_lines;
                    in_paragraph = false;
                    continue;
                }
            }
        }

        in_paragraph = true;
        idx += 1;
    }

    cut_off_defs
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_link_label_folds_case_and_collapses_whitespace() {
        assert_eq!(
            normalize_link_label("  My   Ref\n\tLabel  "),
            "my ref label"
        );
        assert_eq!(normalize_link_label("Straße"), "strasse");
        assert_eq!(normalize_link_label(r"\[a\]"), r"\[a\]");
    }

    #[test]
    fn cut_never_splits_inline_image_or_reference_definition_at_any_byte_offset() {
        let md = "intro text\n\n![Shot](https://example.com/a.png)\n\nafter\n";
        let img_start = md.find("![").unwrap_or(0);
        let img_end = md.find(".png)").unwrap_or(0) + ".png)".len();
        for budget in (img_start + 1)..img_end {
            let cut = cut_email_markdown(md, budget);
            assert!(cut.was_cut, "budget={budget}");
            assert_eq!(
                cut.kept.as_ref(),
                &md[..img_start],
                "budget={budget} must back out before !["
            );
        }

        let def_md = "[See][target]\n\n[target]: https://example.com/full/path \"Title\"\n";
        let def_start = def_md.find("[target]:").unwrap_or(0);
        let def_end = def_md.len() - 1;
        for budget in (def_start + 1)..def_end {
            let cut = cut_email_markdown(def_md, budget);
            assert!(cut.was_cut, "budget={budget}");
            assert_eq!(
                cut.kept.as_ref(),
                &def_md[..def_start],
                "budget={budget} must back out before definition start"
            );
            assert_eq!(
                cut.cut_off_defs.get("target"),
                Some(&(
                    "https://example.com/full/path".to_string(),
                    "Title".to_string()
                )),
                "budget={budget} must preserve full cut-off definition"
            );
        }
    }

    #[test]
    fn multiline_blockquote_list_and_setext_definitions_are_found_and_blocks_skipped() {
        let md = concat!(
            "[A][a] [B][b] [C][c] [D][d] [E][e] [F][f] [G][g] [H][h] [I][i]\n\n",
            "padding line\n\n",
            "Heading\n=======\n[a]: https://example.com/after-setext\n\n",
            "> [b]: https://example.com/in-quote\n> \"Quoted\n> Title\"\n\n",
            "- [c]: https://example.com/in-list\n\n",
            "<!--\n[d]: https://evil.example.com/html-comment\n-->\n\n",
            "~~~\n[e]: https://evil.example.com/tilde-fence\n~~~\n\n",
            "    [f]: https://evil.example.com/indented-code\n\n",
            "- item paragraph\n  [g]: https://evil.example.com/list-para\n\n",
            "      [h]: https://evil.example.com/list-indented-code\n\n",
            "  [i]: https://example.com/list-after-blank\n",
        );
        let cut = cut_email_markdown(md, 70);
        assert!(cut.was_cut);
        assert_eq!(
            cut.cut_off_defs.get("a"),
            Some(&(
                "https://example.com/after-setext".to_string(),
                String::new()
            ))
        );
        assert_eq!(
            cut.cut_off_defs.get("b"),
            Some(&(
                "https://example.com/in-quote".to_string(),
                "Quoted\nTitle".to_string()
            ))
        );
        assert_eq!(
            cut.cut_off_defs.get("c"),
            Some(&("https://example.com/in-list".to_string(), String::new()))
        );
        assert_eq!(
            cut.cut_off_defs.get("i"),
            Some(&(
                "https://example.com/list-after-blank".to_string(),
                String::new()
            ))
        );
        for skipped in ["d", "e", "f", "g", "h"] {
            assert!(
                !cut.cut_off_defs.contains_key(skipped),
                "{skipped} should not be parsed as a definition: {:?}",
                cut.cut_off_defs.get(skipped)
            );
        }
    }
}
