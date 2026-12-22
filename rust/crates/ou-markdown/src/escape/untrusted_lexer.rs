use super::untrusted::{
    is_blank_ascii, read_closing_fence, unescape_ascii_punctuation, Candidate, FoundInText,
};
use super::{byte_run_len, holds_js_line_terminator, js_trim};
use crate::guards::get_marked_definition_address_start;
use pulldown_cmark::{CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};
use std::collections::{HashMap, HashSet};

const MARKER_START: char = '\u{E000}';
const MARKER_END: char = '\u{E001}';

/// Node's `findInProbe` (`UntrustedMarkdown.ts`): tags each candidate place
/// with an inert private-use marker (`\u{E000}<index>\u{E001}`) and lexes the
/// short text (at most [`super::LEXED_TEXT_MAX_LENGTH`] UTF-16 code units) with
/// CommonMark + GFM (aligned with `marked` 12's `{ gfm: true, breaks: false,
/// pedantic: false }` rules) so images, literal code/HTML regions, and mermaid
/// fences are classified identically to Node.
pub(super) fn find_in_probe(source: &str, candidates: &[Candidate]) -> FoundInText {
    let mut probed = String::with_capacity(source.len() + candidates.len() * 8);
    let mut cursor = 0usize;
    for (idx, candidate) in candidates.iter().enumerate() {
        probed.push_str(&source[cursor..candidate.position]);
        probed.push(MARKER_START);
        probed.push_str(&idx.to_string());
        probed.push(MARKER_END);
        cursor = candidate.position;
    }
    probed.push_str(&source[cursor..]);

    let lex_input = normalize_for_marked_compat(&probed);
    let raw_defs = collect_raw_definitions(&lex_input);

    let mut found = FoundInText::default();
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);

    let mut in_code_block = false;
    let mut image_depth = 0usize;

    for (event, range) in Parser::new_ext(&lex_input, options).into_offset_iter() {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(lang))) => {
                if let Some(idx) = extract_leading_marker(js_trim(&lang)) {
                    found.diagrams.insert(idx);
                }
                in_code_block = true;
            }
            Event::Start(Tag::CodeBlock(CodeBlockKind::Indented)) => {
                in_code_block = true;
            }
            Event::End(TagEnd::CodeBlock) => {
                in_code_block = false;
            }
            Event::Text(text) if in_code_block => {
                mark_all_markers(&text, &mut found.literal);
            }
            Event::Code(_) | Event::Html(_) | Event::InlineHtml(_) if image_depth == 0 => {
                mark_all_markers(&lex_input[range], &mut found.literal);
            }
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                id,
                ..
            }) => {
                if image_depth == 0 {
                    if let Some((idx, marker_start)) =
                        extract_trailing_marker(&lex_input[..range.start])
                    {
                        if !is_inside_gfm_bare_url(&lex_input, marker_start) {
                            let href = match link_type {
                                LinkType::Inline => extract_inline_raw_href(&lex_input[range])
                                    .unwrap_or_else(|| dest_url.into_string()),
                                _ => raw_defs
                                    .get(&normalize_label(&id))
                                    .cloned()
                                    .unwrap_or_else(|| dest_url.into_string()),
                            };
                            found.images.insert(idx, href);
                        }
                    }
                }
                image_depth += 1;
            }
            Event::End(TagEnd::Image) => {
                image_depth = image_depth.saturating_sub(1);
            }
            _ => {}
        }
    }

    found
}

fn extract_leading_marker(text: &str) -> Option<usize> {
    let rest = text.strip_prefix(MARKER_START)?;
    let digits_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 || !rest[digits_len..].starts_with(MARKER_END) {
        return None;
    }
    rest[..digits_len].parse().ok()
}

/// Returns `(candidate_index, marker_start_byte_offset)` if `prefix` ends with
/// `\u{E000}<digits>\u{E001}`.
fn extract_trailing_marker(prefix: &str) -> Option<(usize, usize)> {
    let without_end = prefix.strip_suffix(MARKER_END)?;
    let bytes = without_end.as_bytes();
    let mut digit_start = bytes.len();
    while digit_start > 0 && bytes[digit_start - 1].is_ascii_digit() {
        digit_start -= 1;
    }
    if digit_start == bytes.len() {
        return None;
    }
    let before_digits = &without_end[..digit_start];
    let without_start = before_digits.strip_suffix(MARKER_START)?;
    let idx = without_end[digit_start..].parse().ok()?;
    Some((idx, without_start.len()))
}

fn mark_all_markers(text: &str, literal: &mut HashSet<usize>) {
    let mut rest = text;
    while let Some(pos) = rest.find(MARKER_START) {
        let after = &rest[pos + MARKER_START.len_utf8()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        if digits > 0 && after[digits..].starts_with(MARKER_END) {
            if let Ok(idx) = after[..digits].parse::<usize>() {
                literal.insert(idx);
            }
            rest = &after[digits + MARKER_END.len_utf8()..];
        } else {
            rest = after;
        }
    }
}

/// Aligns block-level rules where `marked` 12 diverges from CommonMark:
/// 1. Fenced code block closers: `marked` accepts trailing backticks/tildes +
///    spaces (` ```~ `) and rejects trailing tabs (` ```\t `).
/// 2. Task-list checkboxes before link reference definitions (`- [ ] [a]: u`):
///    `marked` strips the `[ ] ` checkbox before block-lexing the list item.
/// 3. Standalone link reference definitions followed by a 4-space indented
///    line (`[a]: u\n    ![x](p)`): `marked` consumes `def` as its own block
///    so the next indented line becomes an indented code block.
/// 4. Short `<!...>` declarations followed by more content on the same line:
///    `marked`'s `block.html` consumes only `<!...>`, not the rest of the line.
fn normalize_for_marked_compat(probed: &str) -> String {
    let raw_lines: Vec<&str> = probed.split('\n').collect();
    let mut out = String::with_capacity(probed.len() + 32);
    let mut open_fence: Option<(usize, u8, usize)> = None;
    let mut at_block_start = true;

    for (line_num, &line) in raw_lines.iter().enumerate() {
        if line_num > 0 {
            out.push('\n');
        }
        let (quote_depth, quote_end) = strip_quote_prefixes(line);
        let body = &line[quote_end..];

        if let Some((fence_depth, fence_ch, fence_len)) = open_fence {
            if quote_depth >= fence_depth {
                let (by_cm, by_marked) = read_closing_fence(body, fence_ch, fence_len);
                if by_marked {
                    open_fence = None;
                    at_block_start = true;
                    if !by_cm {
                        // Rewrite e.g. "```~" to "```" so pulldown-cmark closes too.
                        let indent = body.bytes().take_while(|&b| b == b' ').count();
                        out.push_str(&line[..quote_end + indent]);
                        for _ in 0..fence_len {
                            out.push(char::from(fence_ch));
                        }
                        continue;
                    }
                    out.push_str(line);
                    continue;
                }
                if by_cm {
                    // e.g. "```\t": marked keeps fence open; prevent pulldown-cmark closing.
                    out.push_str(line);
                    out.push('x');
                    continue;
                }
                out.push_str(line);
                continue;
            }
            // Quote closed, ending the fence inside it.
            open_fence = None;
            at_block_start = true;
        }

        if let Some((ch, run_len)) = opening_fence_in_line(body) {
            open_fence = Some((quote_depth, ch, run_len));
            at_block_start = false;
            out.push_str(line);
            continue;
        }

        if let Some(rewritten) = strip_task_box_before_definition(line, quote_end) {
            out.push_str(&rewritten);
            at_block_start = true;
            continue;
        }

        // In marked, a standalone link definition ends its block, so a 4-space
        // indented line right after it starts an indented code block.
        if at_block_start && is_marked_definition_line(body) {
            out.push_str(line);
            if raw_lines
                .get(line_num + 1)
                .is_some_and(|next| next_line_is_indented_in_same_quote(next, quote_depth))
            {
                out.push('\n');
                out.push_str(&line[..quote_end]);
            }
            at_block_start = true;
            continue;
        }

        // In marked, `<!...>` (not `<!--` or `<![CDATA[`) at block start consumes
        // only up to `>` rather than eating the rest of the line as HTML block type 4.
        if let Some(split_line) = split_inline_bang_declaration(line, quote_end) {
            out.push_str(&split_line);
            at_block_start = false;
            continue;
        }

        at_block_start = is_blank_ascii(body);
        out.push_str(line);
    }

    out
}

fn is_marked_definition_line(body: &str) -> bool {
    let indent = body.bytes().take_while(|&b| b == b' ').count();
    if indent > 3 {
        return false;
    }
    let rest = &body[indent..];
    get_marked_definition_address_start(rest, 0, rest.len()).is_some()
}

fn next_line_is_indented_in_same_quote(next: &str, quote_depth: usize) -> bool {
    let (next_depth, next_q_end) = strip_quote_prefixes(next);
    if next_depth != quote_depth {
        return false;
    }
    let next_body = &next[next_q_end..];
    next_body.starts_with("    ") || next_body.starts_with('\t')
}

fn split_inline_bang_declaration(line: &str, quote_end: usize) -> Option<String> {
    let body = &line[quote_end..];
    let list_body = strip_optional_list_marker(body);
    let prefix_len = line.len() - list_body.len();
    let indent = list_body.bytes().take_while(|&b| b == b' ').count();
    if indent > 3 {
        return None;
    }
    let mut rest = &list_body[indent..];
    let mut parts: Vec<&str> = Vec::new();
    while rest.starts_with("<!") && !rest.starts_with("<!--") && !rest.starts_with("<![") {
        let Some(close_gt) = rest.find('>') else {
            break;
        };
        let tail = &rest[close_gt + 1..];
        if is_blank_ascii(tail) {
            break;
        }
        parts.push(&rest[..=close_gt]);
        rest = tail;
    }
    if parts.is_empty() {
        return None;
    }
    let list_marker_width = prefix_len - quote_end;
    let mut out =
        String::with_capacity(line.len() + parts.len() * (quote_end + list_marker_width + 2));
    out.push_str(&line[..prefix_len + indent]);
    for part in parts {
        out.push_str(part);
        out.push('\n');
        out.push_str(&line[..quote_end]);
        for _ in 0..list_marker_width {
            out.push(' ');
        }
    }
    out.push_str(rest);
    Some(out)
}

fn strip_quote_prefixes(line: &str) -> (usize, usize) {
    let bytes = line.as_bytes();
    let mut pos = 0usize;
    let mut depth = 0usize;
    loop {
        let mut spaces = 0usize;
        while pos + spaces < bytes.len() && spaces < 3 && bytes[pos + spaces] == b' ' {
            spaces += 1;
        }
        if bytes.get(pos + spaces) != Some(&b'>') {
            return (depth, pos);
        }
        pos += spaces + 1;
        if matches!(bytes.get(pos), Some(b' ' | b'\t')) {
            pos += 1;
        }
        depth += 1;
    }
}

fn opening_fence_in_line(body: &str) -> Option<(u8, usize)> {
    let bytes = body.as_bytes();
    let indent = bytes.iter().take_while(|&&b| b == b' ').count();
    if indent > 3 {
        return None;
    }
    let ch = *bytes.get(indent)?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let run_len = byte_run_len(bytes, indent, bytes.len());
    if run_len < 3 {
        return None;
    }
    let rest = &body[indent + run_len..];
    if ch == b'`' && rest.contains('`') {
        return None;
    }
    if ch == b'~' && holds_js_line_terminator(rest) {
        return None;
    }
    Some((ch, run_len))
}

fn strip_task_box_before_definition(line: &str, quote_end: usize) -> Option<String> {
    let body = &line[quote_end..];
    let bytes = body.as_bytes();
    let mut pos = bytes.iter().take_while(|&&b| b == b' ').count();
    if pos > 3 || pos >= bytes.len() {
        return None;
    }
    match bytes[pos] {
        b'-' | b'*' | b'+' => pos += 1,
        b'0'..=b'9' => {
            let start = pos;
            while pos < bytes.len() && pos - start < 9 && bytes[pos].is_ascii_digit() {
                pos += 1;
            }
            if !matches!(bytes.get(pos), Some(b'.' | b')')) {
                return None;
            }
            pos += 1;
        }
        _ => return None,
    }
    let after_marker = pos;
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
        pos += 1;
    }
    if pos == after_marker {
        return None;
    }
    let box_start = pos;
    if bytes.get(box_start) != Some(&b'[')
        || !matches!(bytes.get(box_start + 1), Some(b' ' | b'x' | b'X'))
        || bytes.get(box_start + 2) != Some(&b']')
        || !matches!(bytes.get(box_start + 3), Some(b' ' | b'\t'))
    {
        return None;
    }
    let mut after_box = box_start + 3;
    while after_box < bytes.len() && matches!(bytes[after_box], b' ' | b'\t') {
        after_box += 1;
    }
    let rest = &body[after_box..];
    get_marked_definition_address_start(rest, 0, rest.len())?;
    let mut out = String::with_capacity(line.len());
    out.push_str(&line[..quote_end + box_start]);
    out.push_str(rest);
    Some(out)
}

/// Checks if `marker_start` sits inside a GFM bare URL (`http://`, `https://`,
/// or `www.` with no whitespace or `<` before `marker_start` on its line),
/// matching `marked`'s GFM `url` inline rule.
fn is_inside_gfm_bare_url(text: &str, marker_start: usize) -> bool {
    let line_start = text[..marker_start].rfind('\n').map_or(0, |nl| nl + 1);
    let before = &text[line_start..marker_start];
    let token_start = before
        .char_indices()
        .rev()
        .find(|&(_, ch)| super::is_js_whitespace(ch) || ch == '<')
        .map_or(0, |(idx, ch)| idx + ch.len_utf8());
    let token = &before[token_start..];
    let bytes = token.as_bytes();
    (bytes.len() >= 8 && bytes[..8].eq_ignore_ascii_case(b"https://"))
        || (bytes.len() >= 7 && bytes[..7].eq_ignore_ascii_case(b"http://"))
        || (bytes.len() >= 4 && bytes[..4].eq_ignore_ascii_case(b"www."))
}

/// Normalizes a CommonMark link reference label for lookup.
fn normalize_label(label: &str) -> String {
    let mut out = String::with_capacity(label.len());
    let mut in_ws = false;
    for ch in label
        .trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'))
        .chars()
    {
        if matches!(ch, ' ' | '\t' | '\r' | '\n') {
            if !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            in_ws = false;
            out.push(ch);
        }
    }
    out.to_lowercase().to_uppercase()
}

/// Collects raw (un-HTML-entity-decoded) link reference definitions so empty-alt
/// reference images (`![][pic]`) preserve `marked`'s `token.href` verbatim.
fn collect_raw_definitions(lex_input: &str) -> HashMap<String, String> {
    let mut defs = HashMap::new();
    let lines: Vec<&str> = lex_input.split('\n').collect();
    let mut i = 0usize;
    let mut open_fence: Option<(u8, usize)> = None;

    while i < lines.len() {
        let line = lines[i];
        let (_, q_end) = strip_quote_prefixes(line);
        let body = &line[q_end..];

        if let Some((fch, flen)) = open_fence {
            let (by_cm, by_marked) = read_closing_fence(body, fch, flen);
            if by_cm || by_marked {
                open_fence = None;
            }
            i += 1;
            continue;
        }
        if let Some((fch, flen)) = opening_fence_in_line(body) {
            open_fence = Some((fch, flen));
            i += 1;
            continue;
        }

        // Strip optional list marker prefix to match definitions inside list items.
        let candidate_body = strip_optional_list_marker(body);
        let trimmed = candidate_body.trim_start_matches(' ');
        if trimmed.starts_with('[') && candidate_body.len() - trimmed.len() <= 3 {
            if let Some((label, dest)) = parse_raw_definition_at(&lines, i, trimmed) {
                let key = normalize_label(&label);
                if !key.is_empty() {
                    defs.entry(key).or_insert(dest);
                }
            }
        }
        i += 1;
    }

    defs
}

fn strip_optional_list_marker(body: &str) -> &str {
    let bytes = body.as_bytes();
    let mut pos = bytes.iter().take_while(|&&b| b == b' ').count();
    if pos > 3 || pos >= bytes.len() {
        return body;
    }
    match bytes[pos] {
        b'-' | b'*' | b'+' => pos += 1,
        b'0'..=b'9' => {
            let start = pos;
            while pos < bytes.len() && pos - start < 9 && bytes[pos].is_ascii_digit() {
                pos += 1;
            }
            if !matches!(bytes.get(pos), Some(b'.' | b')')) {
                return body;
            }
            pos += 1;
        }
        _ => return body,
    }
    let after = pos;
    while pos < bytes.len() && matches!(bytes[pos], b' ' | b'\t') {
        pos += 1;
    }
    if pos > after {
        &body[pos..]
    } else {
        body
    }
}

fn parse_raw_definition_at(
    lines: &[&str],
    line_idx: usize,
    first_trimmed: &str,
) -> Option<(String, String)> {
    let bytes = first_trimmed.as_bytes();
    let mut pos = 1usize;
    let mut close = None;
    while pos < bytes.len() {
        match bytes[pos] {
            b'\\' if pos + 1 < bytes.len() => pos += 2,
            b'[' => return None,
            b']' => {
                close = Some(pos);
                break;
            }
            _ => pos += 1,
        }
    }
    let close_pos = close?;
    if bytes.get(close_pos + 1) != Some(&b':') {
        return None;
    }
    let label = first_trimmed[1..close_pos].to_owned();
    let after_colon = first_trimmed[close_pos + 2..].trim_start_matches([' ', '\t']);
    let dest_src = if !after_colon.is_empty() {
        after_colon
    } else {
        let next = *lines.get(line_idx + 1)?;
        let (_, q_end) = strip_quote_prefixes(next);
        next[q_end..].trim_start_matches([' ', '\t'])
    };
    let dest = read_raw_destination(dest_src)?;
    Some((label, unescape_ascii_punctuation(dest)))
}

/// Extracts the raw (un-HTML-entity-decoded) destination from an inline image
/// token `&lex_input[range]`, matching `marked`'s `token.href`.
fn extract_inline_raw_href(raw_image: &str) -> Option<String> {
    let bytes = raw_image.as_bytes();
    if !raw_image.starts_with("![") {
        return None;
    }
    let mut pos = 2usize;
    let mut depth = 0usize;
    while pos < bytes.len() {
        match bytes[pos] {
            b'\\' if pos + 1 < bytes.len() => pos += 2,
            b'`' => {
                let run = byte_run_len(bytes, pos, bytes.len());
                let mut cur = pos + run;
                let mut closed = None;
                while cur < bytes.len() {
                    if bytes[cur] == b'`' {
                        let c_run = byte_run_len(bytes, cur, bytes.len());
                        if c_run == run {
                            closed = Some(cur + c_run);
                            break;
                        }
                        cur += c_run;
                    } else {
                        cur += 1;
                    }
                }
                pos = closed.unwrap_or(pos + run);
            }
            b'[' => {
                depth += 1;
                pos += 1;
            }
            b']' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
                pos += 1;
            }
            _ => pos += 1,
        }
    }
    if bytes.get(pos) != Some(&b']') || bytes.get(pos + 1) != Some(&b'(') {
        return None;
    }
    let inside = raw_image[pos + 2..].trim_start_matches([' ', '\t', '\n', '\r']);
    if inside.starts_with(')') {
        return Some(String::new());
    }
    let dest = read_raw_destination(inside)?;
    Some(unescape_ascii_punctuation(dest))
}

fn read_raw_destination(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    if bytes.first() == Some(&b'<') {
        let mut pos = 1usize;
        while pos < bytes.len() {
            match bytes[pos] {
                b'\\' if pos + 1 < bytes.len() => pos += 2,
                b'>' => return Some(&s[1..pos]),
                b'<' | b'\n' | b'\r' => return None,
                _ => pos += 1,
            }
        }
        return None;
    }
    let mut pos = 0usize;
    let mut depth = 0usize;
    while pos < bytes.len() {
        match bytes[pos] {
            b'\\' if pos + 1 < bytes.len() => pos += 2,
            b'(' => {
                depth += 1;
                pos += 1;
            }
            b')' => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
                pos += 1;
            }
            b if b <= b' ' || b == 0x7f => break,
            _ => pos += 1,
        }
    }
    if depth != 0 || is_blank_ascii(&s[..pos]) {
        return None;
    }
    Some(&s[..pos])
}
