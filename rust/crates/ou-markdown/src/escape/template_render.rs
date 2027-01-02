use super::*;

/// Returns `true` when `rest` (starting right after `&`) starts an HTML character
/// reference (`#123;`, `#x1F;`, `amp;`) or is empty (at the end of a value).
pub(super) fn starts_character_reference_after_amp(rest: &str) -> bool {
    if rest.is_empty() {
        return true;
    }
    let bytes = rest.as_bytes();
    if bytes[0] == b'#' {
        if bytes.get(1).is_some_and(|&b| b == b'x' || b == b'X') {
            let hex_len = bytes[2..]
                .iter()
                .take(7)
                .take_while(|b| b.is_ascii_hexdigit())
                .count();
            return (1..=6).contains(&hex_len) && bytes.get(2 + hex_len) == Some(&b';');
        }
        let dec_len = bytes[1..]
            .iter()
            .take(8)
            .take_while(|b| b.is_ascii_digit())
            .count();
        return (1..=7).contains(&dec_len) && bytes.get(1 + dec_len) == Some(&b';');
    }
    if bytes[0].is_ascii_alphabetic() {
        let name_len = bytes[1..]
            .iter()
            .take(32)
            .take_while(|b| b.is_ascii_alphanumeric())
            .count();
        return name_len <= 31 && bytes.get(1 + name_len) == Some(&b';');
    }
    false
}

/// Whether Node's `WORD_CHARACTER_PATTERN` (`/[\p{L}\p{N}]/u`,
/// `FeedMarkdown.ts`) matches `ch` as `escapeSentenceStyle` tests it - as
/// one UTF-16 code unit, `text[index]`, so never a character beyond the
/// Basic Multilingual Plane (Node sees half of its surrogate pair).
pub(super) fn is_js_word_code_unit(ch: char) -> bool {
    crate::unicode::is_js_word_code_unit(ch)
}

pub(super) fn escape_sentence_style(text: &str) -> String {
    if !text
        .bytes()
        .any(|b| matches!(b, b'`' | b'*' | b'~' | b'_' | b'&'))
    {
        return text.to_owned();
    }

    let addresses = find_bare_web_addresses(text);
    let mut addr_idx = 0usize;
    let mut out = String::with_capacity(text.len() + 8);
    let mut chars = text.char_indices().peekable();
    let mut prev_char: Option<char> = None;

    while let Some((idx, ch)) = chars.next() {
        while addr_idx < addresses.len() && addresses[addr_idx].1 <= idx {
            addr_idx += 1;
        }
        let in_addr = addr_idx < addresses.len() && idx >= addresses[addr_idx].0;
        if in_addr {
            out.push(ch);
            prev_char = Some(ch);
            continue;
        }

        match ch {
            '`' | '*' | '~' => {
                out.push('\\');
                out.push(ch);
            }
            '_' => {
                let next_is_word = chars
                    .peek()
                    .is_some_and(|&(_, nc)| is_js_word_code_unit(nc));
                let prev_is_word = prev_char.is_some_and(is_js_word_code_unit);
                if prev_is_word && next_is_word {
                    out.push('_');
                } else {
                    out.push_str("\\_");
                }
            }
            '&' => {
                if starts_character_reference_after_amp(&text[idx + 1..]) {
                    out.push_str("\\&");
                } else {
                    out.push('&');
                }
            }
            _ => out.push(ch),
        }
        prev_char = Some(ch);
    }

    out
}

pub(super) fn escape_line_start_block_markers(mut escaped: String) -> String {
    let ws_len = escaped
        .bytes()
        .take_while(|&b| b == b' ' || b == b'\t')
        .count();
    let rest = &escaped[ws_len..];

    if let Some(first) = rest.bytes().next() {
        if matches!(first, b'#' | b'>' | b'+' | b'-' | b'=' | b'|') {
            escaped.insert(ws_len, '\\');
        } else if first.is_ascii_digit() {
            let digits = rest.bytes().take(10).take_while(u8::is_ascii_digit).count();
            if (1..=9).contains(&digits) {
                let after = &rest[digits..];
                if after.starts_with('.') || after.starts_with(')') {
                    let next = after.as_bytes().get(1).copied();
                    if next.is_none() || matches!(next, Some(b' ' | b'\t')) {
                        escaped.insert(ws_len + digits, '\\');
                    }
                }
            }
        }
    }

    let bytes = escaped.as_bytes();
    let starts_with_code_indent = bytes.starts_with(b"    ")
        || bytes
            .iter()
            .take(4)
            .enumerate()
            .any(|(idx, &b)| b == b'\t' && bytes[..idx].iter().all(|&c| c == b' '));
    if starts_with_code_indent {
        escaped.insert(0, WORD_JOINER);
    }

    escaped
}

pub(super) fn escape_sentence_value(text: &str, placed: PlacedValue) -> String {
    let mut escaped = escape_sentence_style(&escape_markdown_value(text, false));
    if placed.in_table_row {
        escaped = markdown_table_cell(&escaped);
    }
    if placed.starts_line {
        escaped = escape_line_start_block_markers(escaped);
    }
    escaped
}

pub(super) fn escape_link_text_value(text: &str) -> String {
    let single_line = replace_line_breaks(text, " ");
    let neutralized = neutralize_chat_control_sequences(&single_line);
    let mut out = String::with_capacity(neutralized.len() + 8);
    for (idx, ch) in neutralized.char_indices() {
        match ch {
            '\\' | '`' | '*' | '_' | '~' | '[' | ']' | '(' | ')' | '!' | '|' | '<' => {
                out.push('\\');
                out.push(ch);
            }
            '&' if starts_character_reference_after_amp(&neutralized[idx + 1..]) => {
                out.push_str("\\&");
            }
            _ => out.push(ch),
        }
    }
    out
}

/// Checks for an RFC 3986 scheme at the start of `s` (`^[A-Za-z][A-Za-z0-9+.-]*:`).
pub(super) fn extract_url_scheme(s: &str) -> Option<&str> {
    let bytes = s.as_bytes();
    if !bytes.first().is_some_and(u8::is_ascii_alphabetic) {
        return None;
    }
    let mut i = 1;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b':' {
            return Some(&s[..i]);
        }
        if b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-') {
            i += 1;
        } else {
            return None;
        }
    }
    None
}

/// Sanitizes a link destination: allows `{http, https, mailto}` or relative
/// addresses (no scheme); any other scheme (`javascript:`, `data:`, `vbscript:`)
/// becomes `"#"`. Percent-encodes delimiters, whitespace, and control chars.
pub fn encode_link_address(address: &str) -> String {
    let trimmed = js_trim(address);
    if let Some(scheme) = extract_url_scheme(trimmed) {
        if !scheme.eq_ignore_ascii_case("http")
            && !scheme.eq_ignore_ascii_case("https")
            && !scheme.eq_ignore_ascii_case("mailto")
        {
            return "#".to_owned();
        }
    }

    let mut out = String::with_capacity(trimmed.len());
    for ch in trimmed.chars() {
        match ch {
            ' ' => out.push_str("%20"),
            '(' => out.push_str("%28"),
            ')' => out.push_str("%29"),
            '<' => out.push_str("%3C"),
            '>' => out.push_str("%3E"),
            '\\' => out.push_str("%5C"),
            '`' => out.push_str("%60"),
            '"' => out.push_str("%22"),
            '\'' => out.push_str("%27"),
            c if is_js_whitespace(c) || c.is_control() => {
                let mut buf = [0u8; 4];
                let encoded = c.encode_utf8(&mut buf);
                for b in encoded.as_bytes() {
                    out.push_str(&format!("%{b:02X}"));
                }
            }
            c => out.push(c),
        }
    }
    out
}

pub(super) fn sanitize_fence_info_value(text: &str) -> String {
    let filtered: String = text
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '.' | '#' | '-'))
        .collect();
    insert_joiner_before_ascii_mermaid(&filtered)
}

pub(super) fn insert_joiner_before_ascii_mermaid(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::new();
    let mut pending = 0;
    let mut i = 0;
    while i + 7 <= bytes.len() {
        if bytes[i..i + 7].eq_ignore_ascii_case(b"mermaid") {
            if out.is_empty() {
                out.reserve(text.len() + 8);
            }
            out.push_str(&text[pending..i]);
            out.push(WORD_JOINER);
            out.push_str(&text[i..i + 7]);
            i += 7;
            pending = i;
        } else {
            i += 1;
        }
    }
    if pending == 0 {
        return text.to_owned();
    }
    out.push_str(&text[pending..]);
    out
}

pub(super) fn count_trailing_backslashes(text: &str) -> usize {
    text.bytes().rev().take_while(|&b| b == b'\\').count()
}

pub(super) fn render_value(arg: MarkdownArg<'_>, placed: PlacedValue) -> String {
    let raw_text = match arg {
        MarkdownArg::Text(s) => s,
        MarkdownArg::Markdown(m) => m.as_str(),
    };

    if placed.place == ValuePlace::LinkAddress {
        let addr = encode_link_address(raw_text);
        return if placed.in_table_row {
            markdown_table_cell(&addr)
        } else {
            addr
        };
    }

    if placed.place == ValuePlace::FenceLine {
        return sanitize_fence_info_value(raw_text);
    }

    if let MarkdownArg::Markdown(m) = arg {
        return m.as_str().to_owned();
    }

    match placed.place {
        ValuePlace::LinkText => escape_link_text_value(raw_text),
        ValuePlace::FencedCode => {
            neutralize_chat_link_sequences(&neutralize_chat_control_sequences(raw_text))
        }
        ValuePlace::CodeSpan => raw_text.to_owned(),
        ValuePlace::Sentence | ValuePlace::LinkAddress | ValuePlace::FenceLine => {
            escape_sentence_value(raw_text, placed)
        }
    }
}

pub(super) fn render_run(
    run: &RewrittenRun,
    original: &str,
    reading: &TemplateReading,
    values: &[MarkdownArg<'_>],
    value_index_at: &HashMap<usize, usize>,
) -> String {
    let content_of = |start: usize, end: usize| -> String {
        let mut content = String::new();
        let mut idx = start;
        while let Some(ch) = original[idx..end].chars().next() {
            if let Some(&vi) = value_index_at.get(&idx) {
                content.push_str(&render_value(values[vi], reading.places[vi]));
            } else {
                content.push(ch);
            }
            idx += ch.len_utf8();
        }
        content
    };

    match run.kind {
        RewrittenRunKind::CodeSpan { in_table_row } => {
            let fence = byte_run_len(reading.text.as_bytes(), run.start, run.end);
            let inner = content_of(run.start + fence, run.end - fence);
            let span = markdown_code_span(&inner);
            if in_table_row {
                markdown_table_cell(&span)
            } else {
                span
            }
        }
        RewrittenRunKind::FencedCode {
            character,
            length,
            opening_line_start,
            opening_line_end,
            closing_line,
        } => {
            let opening = content_of(opening_line_start, opening_line_end);
            let body_start = opening_line_end + 1;
            let body_end = closing_line.map_or(run.end, |(cs, _)| cs.saturating_sub(1));
            let has_body = body_start <= body_end && body_start <= run.end;
            let body = if has_body {
                content_of(body_start, body_end)
            } else {
                String::new()
            };

            let mut longest = length;
            for body_line in body.split('\n') {
                if let Some((_, ch, flen, _)) = parse_fence_line(body_line) {
                    if ch == character {
                        longest = longest.max(flen + 1);
                    }
                }
            }

            // Node reads each fence line again with FENCE_LINE_PATTERN and
            // writes its indentation, the new fence, and what follows the
            // run, taken whole. Neither the indentation nor the run can hold
            // a value, and what follows a closing run is blank.
            let fence_char = character as char;
            let new_fence = fence_char.to_string().repeat(longest);
            let (indent, after_indent) = opening.split_at(leading_spaces(&opening));
            let mut parts = vec![format!(
                "{indent}{new_fence}{}",
                after_indent.trim_start_matches(fence_char)
            )];
            if has_body {
                parts.push(body);
            }
            if let Some((cs, ce)) = closing_line {
                let closing = content_of(cs, ce);
                parts.push(format!(
                    "{}{new_fence}",
                    &closing[..leading_spaces(&closing)]
                ));
            }
            parts.join("\n")
        }
    }
}

/// How many spaces `line` starts with.
pub(super) fn leading_spaces(line: &str) -> usize {
    line.bytes().take_while(|&b| b == b' ').count()
}

pub(super) fn render_template(
    literals: &[&str],
    values: &[MarkdownArg<'_>],
    reading: &TemplateReading,
) -> String {
    let mut original = String::new();
    for (idx, &lit) in literals.iter().enumerate() {
        original.push_str(lit);
        if idx + 1 < literals.len() {
            original.push(VALUE_STAND_IN);
        }
    }

    let mut value_index_at = HashMap::with_capacity(reading.value_positions.len());
    for (vi, &pos) in reading.value_positions.iter().enumerate() {
        value_index_at.insert(pos, vi);
    }

    let mut output = String::with_capacity(original.len());
    let mut trailing_backslashes = 0usize;

    let mut idx = 0usize;
    while let Some(ch) = original[idx..].chars().next() {
        if let Some(run) = reading.runs_by_start.get(&idx) {
            let rendered = render_run(run, &original, reading, values, &value_index_at);
            write_piece_with_slashes(&mut output, &mut trailing_backslashes, &rendered);
            idx = run.end;
            continue;
        }
        if let Some(&vi) = value_index_at.get(&idx) {
            let placed = reading.places[vi];
            let rendered = render_value(values[vi], placed);
            if !rendered.is_empty()
                && placed.place != ValuePlace::LinkAddress
                && trailing_backslashes % 2 == 1
            {
                write_piece_with_slashes(&mut output, &mut trailing_backslashes, WORD_JOINER_STR);
            }
            write_piece_with_slashes(&mut output, &mut trailing_backslashes, &rendered);
            idx += VALUE_STAND_IN_STR.len();
            continue;
        }
        let mut buf = [0u8; 4];
        write_piece_with_slashes(
            &mut output,
            &mut trailing_backslashes,
            ch.encode_utf8(&mut buf),
        );
        idx += ch.len_utf8();
    }

    output
}

pub(super) fn write_piece_with_slashes(
    output: &mut String,
    trailing_backslashes: &mut usize,
    piece: &str,
) {
    let ending = count_trailing_backslashes(piece);
    output.push_str(piece);
    *trailing_backslashes = if ending == piece.len() {
        *trailing_backslashes + ending
    } else {
        ending
    };
}

/// Numbered list item for [`FeedMarkdown::numbered_list`].
#[derive(Debug, Clone)]
pub struct NumberedListItem<'a> {
    /// Main item line after its number.
    pub line: MarkdownArg<'a>,
    /// Optional nested bullets indented under the item.
    pub bullets: Vec<MarkdownArg<'a>>,
}

/// Fluent builder for assembling [`MarkdownText`] templates cleanly in Rust.
#[derive(Debug, Default)]
pub struct FeedMarkdownBuilder<'a> {
    literals: Vec<&'a str>,
    values: Vec<MarkdownArg<'a>>,
    expecting_literal: bool,
}

impl<'a> FeedMarkdownBuilder<'a> {
    /// Creates an empty builder.
    pub fn new() -> Self {
        Self {
            literals: Vec::new(),
            values: Vec::new(),
            expecting_literal: true,
        }
    }

    /// Appends a trusted literal template fragment.
    pub fn lit(mut self, literal: &'a str) -> Self {
        if self.expecting_literal {
            self.literals.push(literal);
            self.expecting_literal = false;
        } else {
            // Merge adjacent literals by inserting an empty MarkdownText would complicate;
            // instead, keep literals alternating by recording a dummy empty value? No —
            // better to support adjacent literals directly via owned buffer in `template`,
            // or enforce alternating by pushing empty literal before value.
            // If `lit` is called twice consecutively, push an empty trusted Markdown arg.
            self.values.push(MarkdownArg::Markdown(EMPTY_MARKDOWN_TEXT));
            self.literals.push(literal);
            self.expecting_literal = false;
        }
        self
    }

    /// Appends an untrusted plain text value (escaped for its syntactic position).
    pub fn text(mut self, value: &'a str) -> Self {
        if self.expecting_literal {
            self.literals.push("");
        }
        self.values.push(MarkdownArg::Text(value));
        self.expecting_literal = true;
        self
    }

    /// Appends an already-safe [`MarkdownText`] value.
    pub fn markdown(mut self, value: &'a MarkdownText) -> Self {
        if self.expecting_literal {
            self.literals.push("");
        }
        self.values.push(MarkdownArg::Markdown(value));
        self.expecting_literal = true;
        self
    }

    /// Builds the final [`MarkdownText`].
    pub fn build(mut self) -> MarkdownText {
        if self.expecting_literal {
            self.literals.push("");
        }
        FeedMarkdown::template(&self.literals, &self.values)
    }
}

pub(super) static EMPTY_MARKDOWN_TEXT: &MarkdownText = &MarkdownText(String::new());

/// Safe feed and chat Markdown construction namespace (Rust equivalent of
/// `FeedMarkdown` and `mdText`).
#[derive(Debug)]
pub struct FeedMarkdown;

impl FeedMarkdown {
    /// Starts a fluent [`FeedMarkdownBuilder`].
    pub fn builder<'a>() -> FeedMarkdownBuilder<'a> {
        FeedMarkdownBuilder::new()
    }

    /// Renders a template of `literals` interleaved with `values` (`literals.len() == values.len() + 1`).
    pub fn template(literals: &[&str], values: &[MarkdownArg<'_>]) -> MarkdownText {
        if literals.is_empty() {
            return MarkdownText(String::new());
        }
        let expected_vals = literals.len().saturating_sub(1);
        let mut padded: Vec<MarkdownArg<'_>> = Vec::with_capacity(expected_vals);
        for i in 0..expected_vals {
            padded.push(values.get(i).copied().unwrap_or(MarkdownArg::Text("")));
        }
        let reading = read_template(literals);
        MarkdownText(render_template(literals, &padded, &reading))
    }

    /// Wraps a value as an inline code span (`markdown_code_span`).
    pub fn code(value: &str) -> MarkdownText {
        MarkdownText(markdown_code_span(value))
    }

    /// Escapes a value for the middle of a line (`textInLine`): for a translated sentence, which
    /// says only in its own words where the value stands.
    pub fn text_in_line(value: &str) -> MarkdownText {
        MarkdownText(escape_sentence_value(
            value,
            PlacedValue {
                place: ValuePlace::Sentence,
                starts_line: false,
                in_table_row: false,
            },
        ))
    }

    /// Joins items with a plain separator (e.g. `", "`), escaping untrusted items.
    pub fn join(items: &[MarkdownArg<'_>], separator: &str) -> MarkdownText {
        if items.is_empty() {
            return MarkdownText(String::new());
        }
        let mut literals = Vec::with_capacity(items.len() + 1);
        literals.push("");
        for _ in 1..items.len() {
            literals.push(separator);
        }
        literals.push("");
        Self::template(&literals, items)
    }

    /// Builds a `- item` bullet list, optionally emitting `when_empty` when empty.
    pub fn bullet_list(items: &[MarkdownArg<'_>], when_empty: Option<&str>) -> MarkdownText {
        let fallback_storage;
        let effective: &[MarkdownArg<'_>] = if !items.is_empty() {
            items
        } else if let Some(empty_text) = when_empty {
            fallback_storage = [MarkdownArg::Text(empty_text)];
            &fallback_storage
        } else {
            return MarkdownText(String::new());
        };

        let mut literals = Vec::with_capacity(effective.len() + 1);
        literals.push("- ");
        literals.extend(std::iter::repeat_n(
            "\n- ",
            effective.len().saturating_sub(1),
        ));
        literals.push("");
        Self::template(&literals, effective)
    }

    /// Builds a numbered list (`1. ...`) with properly indented nested bullets.
    pub fn numbered_list(items: &[NumberedListItem<'_>]) -> MarkdownText {
        if items.is_empty() {
            return MarkdownText(String::new());
        }
        let mut owned_literals: Vec<String> = Vec::new();
        let mut values: Vec<MarkdownArg<'_>> = Vec::new();
        for (idx, item) in items.iter().enumerate() {
            let marker = format!("{}.", idx + 1);
            let indent = " ".repeat(marker.len() + 1);
            let prefix = if idx > 0 { "\n" } else { "" };
            owned_literals.push(format!("{prefix}{marker} "));
            values.push(item.line);
            for &b in &item.bullets {
                owned_literals.push(format!("\n{indent}- "));
                values.push(b);
            }
        }
        owned_literals.push(String::new());
        let lit_refs: Vec<&str> = owned_literals.iter().map(String::as_str).collect();
        Self::template(&lit_refs, &values)
    }

    /// Builds a safe Markdown link `[label](address)`.
    pub fn link(label: MarkdownArg<'_>, address: &str) -> MarkdownText {
        Self::template(&["[", "](", ")"], &[label, MarkdownArg::Text(address)])
    }

    /// Wraps text that is already trusted Markdown.
    pub fn as_markdown(markdown: &str) -> MarkdownText {
        MarkdownText(markdown.to_owned())
    }

    /// Wraps user-authored Markdown for chat surfaces that cannot render `data:` images.
    pub fn as_chat_markdown(markdown: &str) -> MarkdownText {
        MarkdownText(ChatInlineImages::to_text(markdown))
    }

    /// Neutralizes AI-authored Markdown (demotes images, mermaid fences, chat mentions/links).
    pub fn ai_written(markdown: &str) -> MarkdownText {
        MarkdownText(neutralize_ai_written_markdown(markdown))
    }

    /// Neutralizes AI-authored Markdown that a person goes on with in the Dashboard's visual editor.
    pub fn ai_written_for_editor(markdown: &str) -> MarkdownText {
        MarkdownText(neutralize_ai_written_markdown_for_editor(markdown))
    }

    /// Neutralizes AI-authored Markdown for Microsoft Teams (also breaks `<` tags in code).
    pub fn ai_written_for_teams(markdown: &str) -> MarkdownText {
        let base = neutralize_ai_written_markdown(markdown);
        MarkdownText(break_open_angle_brackets(&base))
    }

    /// Neutralizes untrusted externally authored Markdown.
    pub fn written_outside(markdown: &str) -> MarkdownText {
        MarkdownText(neutralize_untrusted_markdown(markdown))
    }

    /// Escapes multi-line plain text line by line while preserving line breaks.
    pub fn multiline_text(text: &str) -> MarkdownText {
        let normalized = replace_line_breaks(text, "\n");
        let lines: Vec<&str> = normalized.split('\n').collect();
        let mut literals = Vec::with_capacity(lines.len() + 1);
        literals.push("");
        literals.extend(std::iter::repeat_n("\n", lines.len().saturating_sub(1)));
        literals.push("");
        let args: Vec<MarkdownArg<'_>> = lines.into_iter().map(MarkdownArg::Text).collect();
        Self::template(&literals, &args)
    }

    /// Formats OneUptime text with paired backtick code segments (unpaired backticks stay text).
    pub fn text_with_code(text: &str) -> MarkdownText {
        let parts: Vec<&str> = text.split('`').collect();
        if parts.len().is_multiple_of(2) {
            return Self::join(&[MarkdownArg::Text(text)], "");
        }
        let code_parts: Vec<Option<MarkdownText>> = parts
            .iter()
            .enumerate()
            .map(|(i, p)| {
                if i % 2 == 1 {
                    Some(Self::code(p))
                } else {
                    None
                }
            })
            .collect();
        let args: Vec<MarkdownArg<'_>> = parts
            .iter()
            .enumerate()
            .map(|(i, p)| match &code_parts[i] {
                Some(md) => MarkdownArg::Markdown(md),
                None => MarkdownArg::Text(p),
            })
            .collect();
        Self::join(&args, "")
    }
}
