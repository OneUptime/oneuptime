use super::*;
use ou_wire::strip_nul;

// ============================================================================
// Untrusted & AI-Written Markdown Neutralization (Strictly O(n))
// ============================================================================

pub(super) struct TrustedCode {
    /// Sorted non-overlapping byte ranges `[start, end)` of trusted fenced code body lines.
    pub(super) ranges: Vec<(usize, usize)>,
    /// Byte offset where the info string of each trusted opening fence starts.
    pub(super) opening_info_starts: HashSet<usize>,
}

impl TrustedCode {
    pub(super) fn contains(&self, pos: usize) -> bool {
        let idx = self.ranges.partition_point(|&(_, end)| end <= pos);
        self.ranges
            .get(idx)
            .is_some_and(|&(start, end)| pos >= start && pos < end)
    }
}

pub(super) fn is_blank_ascii(line: &str) -> bool {
    line.bytes().all(|b| b == b' ' || b == b'\t')
}

pub(super) fn contains_raw_html_block_start(line: &str) -> bool {
    let bytes = line.as_bytes();
    for i in 0..bytes.len() {
        if bytes[i] != b'<' {
            continue;
        }
        let rest = &bytes[i + 1..];
        if rest.first().is_some_and(|&b| b == b'!' || b == b'?') {
            return true;
        }
        for kw in [
            b"script".as_slice(),
            b"pre".as_slice(),
            b"style".as_slice(),
            b"textarea".as_slice(),
        ] {
            if rest.len() >= kw.len() && rest[..kw.len()].eq_ignore_ascii_case(kw) {
                return true;
            }
        }
    }
    false
}

pub(super) fn find_first_fence_run(line: &str) -> Option<(usize, usize)> {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'`' || bytes[i] == b'~' {
            let run = byte_run_len(bytes, i, bytes.len());
            if run >= 3 {
                return Some((i, i + run));
            }
            i += run;
        } else {
            i += 1;
        }
    }
    None
}

pub(super) fn read_closing_fence(line: &str, open_ch: u8, open_len: usize) -> (bool, bool) {
    let bytes = line.as_bytes();
    let mut indent = 0;
    while indent < bytes.len() && bytes[indent] == b' ' {
        indent += 1;
    }
    if indent > 3 {
        return (false, false);
    }
    let mut end = indent;
    while end < bytes.len() && bytes[end] == open_ch {
        end += 1;
    }
    let run_len = end - indent;
    let by_commonmark = run_len >= open_len && is_blank_ascii(&line[end..]);
    let by_marked = run_len >= open_len
        && line[indent + open_len..]
            .bytes()
            .skip_while(|&b| b == b'`' || b == b'~')
            .all(|b| b == b' ');
    (by_commonmark, by_marked)
}

/// Whether the Dashboard's visual editor (`MarkdownConverters.ts`) opens a block of code at a fence
/// of `run_len` times `ch`, with `rest` after it: at three backticks, with a plain word at most.
fn opens_in_editor(ch: u8, run_len: usize, rest: &str) -> bool {
    let is_word = |b: u8| b.is_ascii_alphanumeric() || b == b'_' || b == b'-';
    ch == b'`' && run_len == 3 && js_trim(rest).bytes().all(is_word)
}

/// The fenced code that everything that shows the text reads as code: CommonMark and `marked`, and,
/// where a person goes on with the text `in_editor`, the Dashboard's visual editor.
pub(super) fn find_trusted_code(
    source: &str,
    lines: &[(usize, usize)],
    in_editor: bool,
) -> TrustedCode {
    let mut code = TrustedCode {
        ranges: Vec::new(),
        opening_info_starts: HashSet::new(),
    };
    let mut is_trusting = true;
    let mut may_open = true;
    let mut open_fence: Option<(u8, usize)> = None;

    for &(ls, le) in lines {
        let text = &source[ls..le];
        if let Some((och, olen)) = open_fence {
            let (by_cm, by_marked) = read_closing_fence(text, och, olen);
            let by_editor = if in_editor {
                js_trim(text) == "```"
            } else {
                by_cm
            };
            if by_cm || by_marked || by_editor {
                open_fence = None;
                may_open = true;
                is_trusting = by_cm && by_marked && by_editor;
                continue;
            }
            if let Some(prev) = code.ranges.last_mut() {
                if prev.1 + 1 == ls {
                    prev.1 = le;
                } else {
                    code.ranges.push((ls, le));
                }
            } else {
                code.ranges.push((ls, le));
            }
            continue;
        }

        if is_trusting && may_open {
            let bytes = text.as_bytes();
            if bytes.first().is_some_and(|&b| b == b'`' || b == b'~') {
                let run_len = byte_run_len(bytes, 0, bytes.len());
                let ch = bytes[0];
                let rest = &text[run_len..];
                // OPENING_FENCE_PATTERN: `{3,}(?!`)[^`]* or ~{3,}(?!~).*
                let is_opening = if ch == b'`' {
                    !rest.contains('`')
                } else {
                    !holds_js_line_terminator(rest)
                };
                let is_opening = is_opening && (!in_editor || opens_in_editor(ch, run_len, rest));
                if run_len >= 3 && is_opening {
                    open_fence = Some((ch, run_len));
                    let info_ws = rest
                        .bytes()
                        .take_while(|&b| b == b' ' || b == b'\t')
                        .count();
                    code.opening_info_starts.insert(ls + run_len + info_ws);
                    continue;
                }
            }
        }

        if find_first_fence_run(text).is_some() || contains_raw_html_block_start(text) {
            is_trusting = false;
        }
        may_open = is_blank_ascii(text);
    }

    code
}

pub(super) fn is_escaped_at(bytes: &[u8], pos: usize) -> bool {
    let mut backslashes = 0usize;
    let mut cur = pos;
    while cur > 0 && bytes[cur - 1] == b'\\' {
        backslashes += 1;
        cur -= 1;
    }
    backslashes % 2 == 1
}

/// A numeric character reference at the start of `s`, as Node's
/// `NUMERIC_CHARACTER_REFERENCE_PATTERN`
/// (`/^&#(?:[xX]([0-9a-fA-F]{1,32})|([0-9]{1,32}));/`) reads one and
/// `findMermaidWords` decodes it - anything but a Unicode scalar value as
/// U+FFFD: `(decoded_char, consumed_bytes)`.
pub(super) fn parse_numeric_char_ref(s: &str) -> Option<(char, usize)> {
    let rest = s.strip_prefix("&#")?;
    let (prefix_len, radix) = match rest.as_bytes().first() {
        Some(b'x' | b'X') => (1, 16),
        _ => (0, 10),
    };
    let digits_len = rest[prefix_len..]
        .chars()
        .take(33)
        .take_while(|ch| ch.is_digit(radix))
        .count();
    let digits = &rest[prefix_len..prefix_len + digits_len];
    if !(1..=32).contains(&digits_len) || !rest[prefix_len + digits_len..].starts_with(';') {
        return None;
    }
    let decoded = u32::from_str_radix(digits, radix)
        .ok()
        .filter(|&cp| cp > 0)
        .and_then(char::from_u32)
        .unwrap_or('\u{FFFD}');
    Some((decoded, 2 + prefix_len + digits_len + 1))
}

pub(super) struct DiagramInfoString {
    pub(super) start: usize,
    pub(super) language_end: usize,
    pub(super) mermaid_words: Vec<usize>,
}

/// Finds every `mermaid` word (case-insensitive, decoding numeric HTML entities
/// like `&#109;ermaid`) inside `source[start..end]`, skipping ones already
/// preceded by [`WORD_JOINER`].
pub(super) fn find_mermaid_words(source: &str, start: usize, end: usize) -> Vec<usize> {
    let mut chars: Vec<char> = Vec::new();
    let mut starts: Vec<usize> = Vec::new();
    let mut pos = start;

    while let Some(ch) = source[pos..end].chars().next() {
        let (decoded, consumed) =
            parse_numeric_char_ref(&source[pos..end]).unwrap_or((ch, ch.len_utf8()));
        chars.push(decoded);
        starts.push(pos);
        pos += consumed;
    }

    const TARGET: [char; 7] = ['m', 'e', 'r', 'm', 'a', 'i', 'd'];
    let mut words = Vec::new();
    let mut i = 0usize;
    while i + TARGET.len() <= chars.len() {
        let mut matched = true;
        for (k, &want) in TARGET.iter().enumerate() {
            if chars[i + k].to_ascii_lowercase() != want {
                matched = false;
                break;
            }
        }
        if matched {
            if i == 0 || chars[i - 1] != WORD_JOINER {
                words.push(starts[i]);
            }
            i += TARGET.len();
        } else {
            i += 1;
        }
    }

    words
}

/// The joiners Node's `neutralizeUntrustedPlainText` puts in text that is not Markdown yet, a
/// value a monitored system or a cloud reported: one before each `mermaid` word of a diagram
/// fence's info string, wherever the fence run is on its line (`findDiagramInfoStrings`), so no
/// renderer finds a diagram in it wherever the text is put.
pub fn break_diagram_words(text: &str) -> String {
    let lines = split_line_bounds(text);
    let words: Vec<usize> = find_diagram_info_strings(text, &lines)
        .into_iter()
        .flat_map(|info| info.mermaid_words)
        .collect();
    if words.is_empty() {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len() + words.len() * WORD_JOINER.len_utf8());
    let mut written = 0;
    for word in words {
        out.push_str(&text[written..word]);
        out.push(WORD_JOINER);
        written = word;
    }
    out.push_str(&text[written..]);
    out
}

pub(super) fn find_diagram_info_strings(
    source: &str,
    lines: &[(usize, usize)],
) -> Vec<DiagramInfoString> {
    let mut infos = Vec::new();
    for &(ls, le) in lines {
        let text = &source[ls..le];
        let Some((_, after_run)) = find_first_fence_run(text) else {
            continue;
        };
        let ws = text[after_run..]
            .bytes()
            .take_while(|&b| b == b' ' || b == b'\t')
            .count();
        let start = ls + after_run + ws;
        let words = find_mermaid_words(source, start, le);
        if words.is_empty() {
            continue;
        }
        let mut lang_end = start;
        let bytes = source.as_bytes();
        while lang_end < le && bytes[lang_end] != b' ' && bytes[lang_end] != b'\t' {
            lang_end += 1;
        }
        infos.push(DiagramInfoString {
            start,
            language_end: lang_end,
            mermaid_words: words,
        });
    }
    infos
}

/// How much of `line` Node's `REFERENCE_DEFINITION_PREFIX_PATTERN`
/// (`/^(?:[ \t>*+\-.)0-9\uFEFF]|\[[^\]\n]\][ \t]*|\[\^[^\]\n]*\]:)*/`,
/// `UntrustedMarkdown.ts`) takes: what may come before a link reference
/// definition's `[` on its line.
pub(super) fn reference_definition_prefix_len(line: &str) -> usize {
    let mut rest = line;
    while let Some(step) = reference_definition_prefix_step(rest) {
        rest = &rest[step..];
    }
    line.len() - rest.len()
}

/// The length of one repetition of `REFERENCE_DEFINITION_PREFIX_PATTERN`'s
/// group at the start of `rest`, its alternatives tried in order.
pub(super) fn reference_definition_prefix_step(rest: &str) -> Option<usize> {
    let mut chars = rest.chars();
    match chars.next()? {
        ch @ (' ' | '\t' | '>' | '*' | '+' | '-' | '.' | ')' | '0'..='9' | '\u{FEFF}') => {
            Some(ch.len_utf8())
        }
        '[' => {
            // A task list item's box. JavaScript reads [^\]\n] as one UTF-16
            // code unit, so a box never holds a character beyond the Basic
            // Multilingual Plane.
            if let (Some(inner), Some(']')) = (chars.next(), chars.next()) {
                if inner != ']' && inner.len_utf16() == 1 {
                    let boxed = 1 + inner.len_utf8() + 1;
                    let spaces = rest[boxed..]
                        .bytes()
                        .take_while(|&b| b == b' ' || b == b'\t')
                        .count();
                    return Some(boxed + spaces);
                }
            }
            // A footnote definition's label: no "]" before its "]:".
            let label = rest.strip_prefix("[^")?;
            let close = label.find(']')?;
            label[close..].starts_with("]:").then_some(2 + close + 2)
        }
        _ => None,
    }
}

pub(super) fn has_possible_reference_definition(
    source: &str,
    lines: &[(usize, usize)],
    code: &TrustedCode,
) -> bool {
    let bytes = source.as_bytes();
    let mut line_idx = 0usize;
    let mut cached_line: Option<(usize, usize)> = None;
    let mut search_from = 0usize;

    while let Some(rel) = source[search_from..].find("]:") {
        let colon = search_from + rel;
        search_from = colon + 1;
        if is_escaped_at(bytes, colon) {
            continue;
        }

        let mut open = colon;
        let mut found_open = None;
        while open > 0 {
            open -= 1;
            let b = bytes[open];
            if (b == b'[' || b == b']') && !is_escaped_at(bytes, open) {
                if b == b'[' {
                    found_open = Some(open);
                }
                break;
            }
        }

        let Some(open_pos) = found_open else {
            continue;
        };
        if code.contains(open_pos) {
            continue;
        }

        while lines[line_idx].1 < open_pos {
            line_idx += 1;
        }
        let prefix_end = match cached_line {
            Some((li, pe)) if li == line_idx => pe,
            _ => {
                let (ls, le) = lines[line_idx];
                let pe = ls + reference_definition_prefix_len(&source[ls..le]);
                cached_line = Some((line_idx, pe));
                pe
            }
        };
        if open_pos <= prefix_end {
            return true;
        }
    }
    false
}

/// Where each `byte` in `source` starts that spaces or tabs and then
/// something `follows` accepts come after (`None`: the end of the text).
pub(super) fn positions_followed_by(
    source: &str,
    byte: u8,
    follows: fn(Option<u8>) -> bool,
) -> Vec<usize> {
    let bytes = source.as_bytes();
    let mut positions = Vec::new();
    for (idx, &b) in bytes.iter().enumerate() {
        if b != byte {
            continue;
        }
        let after = bytes[idx + 1..]
            .iter()
            .position(|&next| next != b' ' && next != b'\t')
            .map(|offset| bytes[idx + 1 + offset]);
        if follows(after) {
            positions.push(idx);
        }
    }
    positions
}

/// Node's `getLineCodeSpans` (`UntrustedMarkdown.ts`): the code spans of the
/// line `source[start..end]`, as `[start, end)` offsets. A backtick run opens
/// one that the next run of the same length on the line closes; a backslash
/// before a run does not keep it from opening or closing one.
pub(super) fn line_code_spans(source: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    let bytes = source.as_bytes();
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut idx = start;
    while idx < end {
        if bytes[idx] == b'`' {
            let len = byte_run_len(bytes, idx, end);
            runs.push((idx, len));
            idx += len;
        } else {
            idx += 1;
        }
    }

    // For each run, the next run of the same length, found from the end.
    let mut next_of_same_length = vec![None; runs.len()];
    let mut last_by_length: HashMap<usize, usize> = HashMap::new();
    for (run_idx, &(_, len)) in runs.iter().enumerate().rev() {
        next_of_same_length[run_idx] = last_by_length.insert(len, run_idx);
    }

    let mut spans = Vec::new();
    let mut run_idx = 0usize;
    while run_idx < runs.len() {
        match next_of_same_length[run_idx] {
            Some(closer) => {
                let (closer_start, closer_len) = runs[closer];
                spans.push((runs[run_idx].0, closer_start + closer_len));
                run_idx = closer + 1;
            }
            None => run_idx += 1,
        }
    }
    spans
}

/// The byte offset in `text` that `units` UTF-16 code units after `from`
/// reach, as JavaScript counts a length: the last character boundary within
/// them (or the end of `text`).
pub(super) fn advance_utf16(text: &str, from: usize, units: usize) -> usize {
    let mut taken = 0usize;
    for (offset, ch) in text[from..].char_indices() {
        taken += ch.len_utf16();
        if taken > units {
            return from + offset;
        }
    }
    text.len()
}

/// Node's `readImageAddress` (`UntrustedMarkdown.ts`): the address of an
/// image whose `![](` ends at `start`, read no further than `limit` -
/// `<...>` or a run without spaces (its parentheses balanced), then an
/// optional title, then `)` - with the backslash before ASCII punctuation
/// dropped. `None` when that cannot be read before `limit`.
pub(super) fn read_image_address(source: &str, start: usize, limit: usize) -> Option<String> {
    let bytes = source.as_bytes();
    let skip_spaces = |mut pos: usize| {
        while pos < limit && matches!(bytes[pos], b' ' | b'\t') {
            pos += 1;
        }
        pos
    };
    let find_before_limit = |byte: u8, from: usize| (from..limit).find(|&idx| bytes[idx] == byte);

    let mut pos = skip_spaces(start);
    let address = if bytes.get(pos) == Some(&b'<') {
        let close = find_before_limit(b'>', pos + 1)?;
        let address = &source[pos + 1..close];
        if address.contains('<') {
            return None;
        }
        pos = close + 1;
        address
    } else {
        let address_start = pos;
        let mut depth = 0usize;
        while pos < limit {
            match bytes[pos] {
                b' ' | b'\t' => break,
                // The backslash and what it escapes, whatever that is.
                b'\\' => {
                    pos += 1 + source[pos + 1..].chars().next().map_or(1, char::len_utf8);
                    continue;
                }
                b'(' => depth += 1,
                b')' if depth == 0 => break,
                b')' => depth -= 1,
                _ => {}
            }
            pos += 1;
        }
        if depth != 0 || pos > limit {
            return None;
        }
        &source[address_start..pos]
    };

    pos = skip_spaces(pos);
    if let Some(&opener @ (b'"' | b'\'' | b'(')) = bytes.get(pos) {
        let closer = if opener == b'(' { b')' } else { opener };
        pos = skip_spaces(find_before_limit(closer, pos + 1)? + 1);
    }
    if pos >= limit || bytes[pos] != b')' {
        return None;
    }
    Some(unescape_ascii_punctuation(address))
}

/// `text` with the backslash before each ASCII punctuation character dropped,
/// as Node's `ESCAPED_PUNCTUATION_PATTERN` (`/\\([!-/:-@[-`{-~])/g`) does.
pub(super) fn unescape_ascii_punctuation(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some(&next) = chars
            .peek()
            .filter(|next| ch == '\\' && next.is_ascii_punctuation())
        {
            out.push(next);
            chars.next();
        } else {
            out.push(ch);
        }
    }
    out
}

/// `text` without the markers Node's lexer probe puts into a text
/// (`MARKER_PATTERN`, `/\uE000(\d+)\uE001/g`): Node takes them out of an
/// image's address, wherever the address was read from.
pub(super) fn strip_probe_markers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(marker) = rest.find('\u{E000}') {
        out.push_str(&rest[..marker]);
        let after = &rest[marker + '\u{E000}'.len_utf8()..];
        let digits = after.bytes().take_while(u8::is_ascii_digit).count();
        match after[digits..].strip_prefix('\u{E001}') {
            Some(tail) if digits > 0 => rest = tail,
            _ => {
                out.push('\u{E000}');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Node's `getImageLinkLabel` (`UntrustedMarkdown.ts`): the text of the link
/// an image without alt text becomes - its address, shortened to
/// `IMAGE_LINK_LABEL_MAX_LENGTH` UTF-16 code units and "..." and escaped, or
/// a plain word when it has none.
///
/// Where the cut falls inside a surrogate pair, Node's label ends in a lone
/// high surrogate, which no Rust string holds: it is written as U+FFFD, what
/// encoding Node's string as UTF-8 gives.
pub(super) fn image_link_label(address: &str) -> String {
    let address = strip_probe_markers(address);
    let address = js_trim(&address);
    if address.is_empty() {
        return IMAGE_LINK_FALLBACK_LABEL.to_owned();
    }
    if address.encode_utf16().count() <= IMAGE_LINK_LABEL_MAX_LENGTH {
        return escape_markdown_inline(address);
    }
    let mut label = String::new();
    let mut units = 0usize;
    for ch in address.chars() {
        units += ch.len_utf16();
        if units > IMAGE_LINK_LABEL_MAX_LENGTH {
            if units - ch.len_utf16() < IMAGE_LINK_LABEL_MAX_LENGTH {
                label.push('\u{FFFD}');
            }
            break;
        }
        label.push(ch);
    }
    label.push_str("...");
    escape_markdown_inline(&label)
}

pub(super) struct Edit {
    pub(super) position: usize,
    pub(super) delete_len: usize,
    pub(super) insert: String,
}

pub(super) enum CandidateKind {
    Image,
    Mermaid(DiagramInfoString),
}

pub(super) struct Candidate {
    pub(super) kind: CandidateKind,
    pub(super) position: usize,
}

#[derive(Default)]
pub(super) struct FoundInText {
    /// By candidate index: recognized images with their `href`.
    pub(super) images: HashMap<usize, String>,
    /// Candidate indices inside a code span, code block, or raw HTML.
    pub(super) literal: HashSet<usize>,
    /// Candidate indices that begin a fenced code block's language.
    pub(super) diagrams: HashSet<usize>,
}

/// Neutralizes externally authored / untrusted Markdown, as Node's
/// `neutralizeUntrustedMarkdown` (`UntrustedMarkdown.ts`) does: images and
/// diagrams first ([`neutralize_markdown_images_and_diagrams`]), then Slack
/// chat control sequences (`<!here>`, `<@U123>`, `<#C123>`).
pub fn neutralize_untrusted_markdown(markdown: &str) -> String {
    neutralize_chat_control_sequences(&neutralize_markdown_images_and_diagrams(markdown))
}

/// Makes a value somebody outside OneUptime wrote harmless in Markdown that others put together: a
/// response body in a description's template, a form's answer that becomes an incident's title
/// (Node's `neutralizeUntrustedValue`). Wherever it lands, in a code span or beside other Markdown,
/// it reads as it was written, and no chat mention, picture, link, diagram or HTML is found in it:
/// the breaks it gets are invisible.
///
/// Linear-time (`O(n)`) and idempotent.
pub fn neutralize_untrusted_value(value: &str) -> String {
    let text = neutralize_chat_control_sequences(&strip_nul(value));
    let text = break_picture_and_link_openers(&text);
    let mut text = break_open_angle_brackets(&break_diagram_words(&text));
    if text.ends_with(']') {
        text.push(WORD_JOINER);
    }
    text
}

/// Inserts [`WORD_JOINER`] into every `![`, and after every `]` that a link, a reference or a link
/// definition would go on from.
fn break_picture_and_link_openers(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        out.push(ch);
        if matches!(
            (ch, chars.peek()),
            ('!', Some('[')) | (']', Some('(' | '[' | ':'))
        ) {
            out.push(WORD_JOINER);
        }
    }
    out
}

fn find_candidates(
    source: &str,
    lines: &[(usize, usize)],
    trusted_code: &TrustedCode,
) -> Vec<Candidate> {
    let has_ref_def = has_possible_reference_definition(source, lines, trusted_code);
    let completions =
        positions_followed_by(source, b']', |after| matches!(after, Some(b'(' | b'[')));
    let mut paragraph_ends =
        positions_followed_by(source, b'\n', |after| matches!(after, None | Some(b'\n')));
    paragraph_ends.push(source.len());
    let mut next_completion = 0usize;
    let mut next_paragraph_end = 0usize;

    let bytes = source.as_bytes();
    let mut candidates: Vec<Candidate> = Vec::new();
    let mut search_from = 0usize;
    while let Some(rel) = source[search_from..].find("![") {
        let bang = search_from + rel;
        search_from = bang + 2;

        if is_escaped_at(bytes, bang) || trusted_code.contains(bang) {
            continue;
        }
        while completions.get(next_completion).is_some_and(|&c| c <= bang) {
            next_completion += 1;
        }
        while paragraph_ends[next_paragraph_end] <= bang {
            next_paragraph_end += 1;
        }
        let is_completable = has_ref_def
            || completions
                .get(next_completion)
                .is_some_and(|&c| c < paragraph_ends[next_paragraph_end]);
        if is_completable {
            candidates.push(Candidate {
                kind: CandidateKind::Image,
                position: bang,
            });
        }
    }

    for info in find_diagram_info_strings(source, lines) {
        candidates.push(Candidate {
            position: info.start,
            kind: CandidateKind::Mermaid(info),
        });
    }

    // Mermaid candidates precede Image candidates at the same offset so a code
    // block's language starts with the diagram marker first.
    candidates.sort_by_key(|c| (c.position, matches!(c.kind, CandidateKind::Image)));
    candidates
}

fn find_without_lexing(
    source: &str,
    lines: &[(usize, usize)],
    candidates: &[Candidate],
) -> FoundInText {
    let mut found = FoundInText::default();
    let image_indices: Vec<usize> = candidates
        .iter()
        .enumerate()
        .filter_map(|(idx, c)| matches!(c.kind, CandidateKind::Image).then_some(idx))
        .collect();

    let mut line_idx = 0usize;
    let mut spans_of_line = None;
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut span_idx = 0usize;

    for (order, &idx) in image_indices.iter().enumerate() {
        let bang = candidates[idx].position;
        while lines[line_idx].1 < bang {
            line_idx += 1;
        }
        let (ls, le) = lines[line_idx];
        if spans_of_line != Some(line_idx) {
            spans = line_code_spans(source, ls, le);
            spans_of_line = Some(line_idx);
            span_idx = 0;
        }
        while spans.get(span_idx).is_some_and(|&(_, end)| end <= bang) {
            span_idx += 1;
        }
        let line_str = &source[ls..le];
        let is_indented = line_str.starts_with("    ") || line_str.starts_with('\t');
        let in_code = is_indented || spans.get(span_idx).is_some_and(|&(start, _)| start < bang);

        if in_code {
            found.literal.insert(idx);
            continue;
        }
        if !source[bang..].starts_with("![](") {
            continue;
        }
        let end = image_indices
            .get(order + 1)
            .map_or(le, |&next_idx| candidates[next_idx].position.min(le));
        let limit = advance_utf16(&source[..end], bang + 4, IMAGE_ADDRESS_SCAN_MAX_LENGTH);
        if let Some(address) = read_image_address(source, bang + 4, limit) {
            found.images.insert(idx, address);
        }
    }

    found
}

fn collect_candidate_edits(
    source: &str,
    candidates: &[Candidate],
    found: &FoundInText,
    trusted_code: &TrustedCode,
) -> Vec<Edit> {
    let mut edits = Vec::new();
    for (idx, candidate) in candidates.iter().enumerate() {
        match &candidate.kind {
            CandidateKind::Mermaid(info) => {
                let is_renamed = (found.diagrams.contains(&idx)
                    || trusted_code.opening_info_starts.contains(&info.start))
                    && info
                        .mermaid_words
                        .first()
                        .is_some_and(|&word| word < info.language_end);
                if is_renamed {
                    edits.push(Edit {
                        position: info.start,
                        delete_len: info.language_end - info.start,
                        insert: "text".to_owned(),
                    });
                }
                for &word_pos in &info.mermaid_words {
                    if !is_renamed || word_pos >= info.language_end {
                        edits.push(Edit {
                            position: word_pos,
                            delete_len: 0,
                            insert: WORD_JOINER_STR.to_owned(),
                        });
                    }
                }
            }
            CandidateKind::Image => {
                let bang = candidate.position;
                let href = found.images.get(&idx);
                if href.is_none() && found.literal.contains(&idx) {
                    edits.push(Edit {
                        position: bang + 1,
                        delete_len: 0,
                        insert: WORD_JOINER_STR.to_owned(),
                    });
                    continue;
                }
                edits.push(Edit {
                    position: bang,
                    delete_len: 0,
                    insert: "\\".to_owned(),
                });
                if let Some(address) = href {
                    if source[bang..].starts_with("![]") {
                        edits.push(Edit {
                            position: bang + 2,
                            delete_len: 0,
                            insert: image_link_label(address),
                        });
                    }
                }
            }
        }
    }
    edits
}

/// Node's `neutralizeMarkdownImagesAndDiagrams` (`UntrustedMarkdown.ts`):
/// - For texts of at most [`LEXED_TEXT_MAX_LENGTH`] UTF-16 code units, tags
///   candidates and lexes them (`untrusted_lexer::find_in_probe`) matching
///   Node's `marked` lexer path.
/// - For longer texts, classifies each candidate in a single linear pass
///   without lexing (`find_without_lexing`).
/// - Demotes `![alt](url)` and reference images to plain links (inserting a
///   visible URL label when alt text is empty; using [`WORD_JOINER`] inside
///   code or raw HTML; leaving trusted fenced code intact).
/// - Demotes `mermaid` fences (including numeric character references like
///   `&#109;ermaid`) to `text` (or inserts [`WORD_JOINER`] before `mermaid`).
///
/// Text with neither comes back unchanged; otherwise its line endings come
/// back as `\n`.
pub(super) fn neutralize_markdown_images_and_diagrams(markdown: &str) -> String {
    // PostgreSQL keeps no NUL and no browser shows one: what stands on either side of it is side by
    // side where the text is read.
    let markdown = strip_nul(markdown).into_owned();
    let source = replace_line_breaks(&markdown, "\n");
    let lines = split_line_bounds(&source);
    let trusted_code = find_trusted_code(&source, &lines, false);
    let candidates = find_candidates(&source, &lines, &trusted_code);

    if candidates.is_empty() {
        return markdown;
    }

    let found = if crate::fit::utf16_len(&source) <= LEXED_TEXT_MAX_LENGTH {
        super::untrusted_lexer::find_in_probe(&source, &candidates)
    } else {
        find_without_lexing(&source, &lines, &candidates)
    };

    let mut edits = collect_candidate_edits(&source, &candidates, &found, &trusted_code);
    if edits.is_empty() {
        return markdown;
    }

    // At the same position a replacement (larger delete_len) comes first and wins.
    edits.sort_by_key(|e| (e.position, std::cmp::Reverse(e.delete_len)));
    let mut out = String::with_capacity(source.len() + edits.len() * 4);
    let mut cursor = 0usize;
    for edit in edits {
        if edit.position < cursor {
            continue;
        }
        out.push_str(&source[cursor..edit.position]);
        out.push_str(&edit.insert);
        cursor = edit.position + edit.delete_len;
    }
    out.push_str(&source[cursor..]);
    out
}

/// Node's `findFencedCode` (`UntrustedMarkdown.ts`): the lines inside every
/// fenced code block, read as leniently as anything that shows the text
/// (`LENIENT_FENCE_PATTERN`, `/^[ \t]*(`{3,}|~{3,})/`: after any
/// indentation), an unclosed fence running to the end.
pub(super) fn find_fenced_code(source: &str, lines: &[(usize, usize)]) -> TrustedCode {
    let mut code = TrustedCode {
        ranges: Vec::new(),
        opening_info_starts: HashSet::new(),
    };
    let mut open_run: Option<(u8, usize)> = None;
    for &(ls, le) in lines {
        let fence = lenient_fence(&source[ls..le]);
        match open_run {
            None => {
                // A backtick fence's info string has no backtick in it.
                if let Some((ch, len, rest)) = fence {
                    if ch == b'~' || !rest.contains('`') {
                        open_run = Some((ch, len));
                    }
                }
            }
            Some((open_ch, open_len)) => {
                if fence.is_some_and(|(ch, len, rest)| {
                    ch == open_ch && len >= open_len && is_blank_ascii(rest)
                }) {
                    open_run = None;
                } else {
                    code.ranges.push((ls, le));
                }
            }
        }
    }
    code
}

/// A fence run after any spaces or tabs at the start of `line`, as Node's
/// `LENIENT_FENCE_PATTERN` reads one: `(fence_char, run_len, rest)`.
pub(super) fn lenient_fence(line: &str) -> Option<(u8, usize, &str)> {
    let bytes = line.as_bytes();
    let indent = bytes
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count();
    let ch = *bytes.get(indent)?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = byte_run_len(bytes, indent, bytes.len());
    (len >= 3).then(|| (ch, len, &line[indent + len..]))
}

/// Whether the byte at `idx` is where a link or HTML goes on from, as Node's
/// `LINK_TAIL_OR_HTML_START_PATTERN` (`/\](?=[([:])|<(?=[A-Za-z!?]|\/[A-Za-z])/g`)
/// reads it: a `]` a link, a reference or a definition goes on from, or a
/// `<` that starts a tag, a comment, a declaration or a processing
/// instruction.
pub(super) fn is_link_tail_or_html_start(bytes: &[u8], idx: usize) -> bool {
    let next = bytes.get(idx + 1).copied();
    match bytes[idx] {
        b']' => matches!(next, Some(b'(' | b'[' | b':')),
        b'<' => match next {
            Some(b'!' | b'?') => true,
            Some(b'/') => bytes.get(idx + 2).is_some_and(u8::is_ascii_alphabetic),
            Some(b) => b.is_ascii_alphabetic(),
            None => false,
        },
        _ => false,
    }
}

/// Neutralizes Markdown OneUptime AI wrote, as Node's
/// `neutralizeAiWrittenMarkdown` (`UntrustedMarkdown.ts`) does. It stays
/// Markdown, but nothing in it acts on its own: images and diagrams are
/// neutralized as in untrusted Markdown; a word joiner goes after every `]`
/// a link goes on from and every `<` that starts HTML - except a `]` in
/// trusted code and a `<` in any fenced code, so that code copied out of it
/// runs; and chat control and Slack link sequences are broken everywhere,
/// code included. Line endings come back as `\n`.
pub fn neutralize_ai_written_markdown(markdown: &str) -> String {
    neutralize_ai_written(markdown, false)
}

/// [`neutralize_ai_written_markdown`] for a text a person goes on with in the Dashboard's visual
/// editor. It reads less as code than Markdown does, so only code that is code there too keeps its
/// `]` as it is.
pub(super) fn neutralize_ai_written_markdown_for_editor(markdown: &str) -> String {
    neutralize_ai_written(markdown, true)
}

fn neutralize_ai_written(markdown: &str, in_editor: bool) -> String {
    // Fences are found line by line, and a "\r" left at the end of a line
    // would keep a closing fence from closing.
    let source = neutralize_markdown_images_and_diagrams(&replace_line_breaks(markdown, "\n"));
    let lines = split_line_bounds(&source);
    let trusted_code = find_trusted_code(&source, &lines, in_editor);
    let fenced_code = find_fenced_code(&source, &lines);

    let bytes = source.as_bytes();
    let mut broken = String::with_capacity(source.len() + 16);
    let mut pending = 0usize;
    for idx in 0..bytes.len() {
        if !is_link_tail_or_html_start(bytes, idx) {
            continue;
        }
        let is_code =
            trusted_code.contains(idx) || (bytes[idx] == b'<' && fenced_code.contains(idx));
        if !is_code {
            broken.push_str(&source[pending..=idx]);
            broken.push(WORD_JOINER);
            pending = idx + 1;
        }
    }
    broken.push_str(&source[pending..]);

    neutralize_chat_link_sequences(&neutralize_chat_control_sequences(&broken))
}
