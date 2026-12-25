//! Linear-time (`O(n)`, zero backtracking regexes) Markdown escaping,
//! compile-time safe `MarkdownText` (`mdText` equivalent), `SafeHtml`, and
//! untrusted/AI-written Markdown neutralization.

use crate::guards::ChatInlineImages;
use ou_config::js::{is_whitespace as is_js_whitespace, trim as js_trim};
use std::collections::{HashMap, HashSet};
use std::fmt;

/// Invisible word joiner (U+2060) placed after `<` (or before `mermaid` / `[`)
/// to break chat mentions, Slack links, or syntax tokens while rendering identically.
pub const WORD_JOINER: char = '\u{2060}';

/// String slice form of [`WORD_JOINER`].
pub const WORD_JOINER_STR: &str = "\u{2060}";

/// Placeholder stand-in used internally when parsing `FeedMarkdown` template skeletons.
const VALUE_STAND_IN: char = '\u{FFFC}';
const VALUE_STAND_IN_STR: &str = "\u{FFFC}";

const SGML_DECLARATIONS: &[&[u8]] = &[b"doctype", b"entity", b"element", b"attlist", b"notation"];

const IMAGE_LINK_LABEL_MAX_LENGTH: usize = 80;
const IMAGE_LINK_FALLBACK_LABEL: &str = "image";
const IMAGE_ADDRESS_SCAN_MAX_LENGTH: usize = 2048;

/// Longest text (in UTF-16 code units) lexed by [`neutralize_untrusted_markdown`]
/// before falling back to line-only scanning, matching Node's `LEXED_TEXT_MAX_LENGTH`.
pub const LEXED_TEXT_MAX_LENGTH: usize = 1000;

/// Whether `text` holds a line terminator JavaScript's `.` does not match -
/// `\r`, U+2028 or U+2029 (no line holds a `\n`) - so that a pattern ending
/// in `.*$` cannot read it to its end.
fn holds_js_line_terminator(text: &str) -> bool {
    text.contains(['\r', '\u{2028}', '\u{2029}'])
}

/// Escapes the five HTML characters (`&`, `<`, `>`, `"`, `'`) in linear time.
pub fn safe_html_escape(text: &str) -> String {
    ou_config::escape::escape_html(text)
}

/// Compile-time distinct wrapper for HTML already produced safely by OneUptime.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SafeHtml(String);

impl SafeHtml {
    /// Wraps markup already produced by a safe OneUptime renderer.
    pub fn from_trusted_html(html: impl Into<String>) -> Self {
        Self(html.into())
    }

    /// Escapes plain text so it renders verbatim in HTML.
    pub fn from_plain_text(text: &str) -> Self {
        Self(safe_html_escape(text))
    }

    /// Borrows the underlying HTML string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consumes the wrapper and returns the inner HTML string.
    pub fn into_string(self) -> String {
        self.0
    }
}

impl fmt::Display for SafeHtml {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for SafeHtml {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

fn starts_with_sgml_declaration(rest: &[u8]) -> bool {
    for &kw in SGML_DECLARATIONS {
        if rest.len() >= kw.len() && rest[..kw.len()].eq_ignore_ascii_case(kw) {
            let next_is_alnum = rest.get(kw.len()).is_some_and(u8::is_ascii_alphanumeric);
            if !next_is_alnum {
                return true;
            }
        }
    }
    false
}

/// Inserts [`WORD_JOINER`] after every `<` that starts a Slack chat control
/// sequence (`<@user>`, `<#channel>`, `<!here>`, `<!channel>`, `<!everyone>`,
/// `<!subteam^ID>`, `<!date^...>`), while preserving HTML comments (`<!--`),
/// CDATA (`<![CDATA[`), SGML declarations (`<!DOCTYPE`, `<!ENTITY`, ...),
/// and PowerShell block comments (`<# `).
///
/// Strictly linear (`O(n)`) and idempotent.
pub fn neutralize_chat_control_sequences(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = String::new();
    let mut pending = 0;

    for i in 0..bytes.len() {
        if bytes[i] != b'<' {
            continue;
        }
        let Some(&next) = bytes.get(i + 1) else {
            continue;
        };
        let needs_joiner = match next {
            b'@' | b'#' => bytes.get(i + 2).is_some_and(u8::is_ascii_alphanumeric),
            b'!' => match bytes.get(i + 2) {
                Some(b'-') | Some(b'[') => false,
                Some(_) => !starts_with_sgml_declaration(&bytes[i + 2..]),
                None => true,
            },
            _ => false,
        };

        if needs_joiner {
            if out.is_empty() {
                out.reserve(value.len() + 16);
            }
            out.push_str(&value[pending..=i]);
            out.push(WORD_JOINER);
            pending = i + 1;
        }
    }

    if pending == 0 {
        return value.to_owned();
    }
    out.push_str(&value[pending..]);
    out
}

/// Inserts [`WORD_JOINER`] after every `<` starting a Slack link sequence
/// (`<https://...|label>`, `<mailto:...>`) inside fenced code blocks, while
/// preserving heredocs (`<<EOF`) and redirects (`<file`).
///
/// Strictly linear (`O(n)`) and idempotent.
pub fn neutralize_chat_link_sequences(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = String::new();
    let mut pending = 0;

    for i in 0..bytes.len() {
        if bytes[i] != b'<' {
            continue;
        }
        let Some(&first) = bytes.get(i + 1) else {
            continue;
        };
        if !first.is_ascii_alphabetic() {
            continue;
        }
        let mut j = i + 2;
        while j < bytes.len() {
            let c = bytes[j];
            if c.is_ascii_alphanumeric() || matches!(c, b'+' | b'.' | b'-') {
                j += 1;
            } else {
                break;
            }
        }
        if bytes.get(j) == Some(&b':') {
            if out.is_empty() {
                out.reserve(value.len() + 16);
            }
            out.push_str(&value[pending..=i]);
            out.push(WORD_JOINER);
            pending = i + 1;
        }
    }

    if pending == 0 {
        return value.to_owned();
    }
    out.push_str(&value[pending..]);
    out
}

fn replace_line_breaks(value: &str, replacement: &str) -> String {
    let bytes = value.as_bytes();
    let mut out = String::new();
    let mut pending = 0;
    let mut i = 0;

    while i < bytes.len() {
        if bytes[i] == b'\r' || bytes[i] == b'\n' {
            if out.is_empty() {
                out.reserve(value.len());
            }
            out.push_str(&value[pending..i]);
            out.push_str(replacement);
            if bytes[i] == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                i += 2;
            } else {
                i += 1;
            }
            pending = i;
        } else {
            i += 1;
        }
    }

    if pending == 0 {
        return value.to_owned();
    }
    out.push_str(&value[pending..]);
    out
}

/// Escapes inline Markdown punctuation (`\ ` * _ [ ] ( ) # + - ! | < >`),
/// collapses line breaks to spaces, and neutralizes chat control sequences.
///
/// Deliberately NOT idempotent — call once at interpolation time.
pub fn escape_markdown_inline(value: &str) -> String {
    let single_line = replace_line_breaks(value, " ");
    let neutralized = neutralize_chat_control_sequences(&single_line);
    backslash_escape(&neutralized, |ch| {
        matches!(
            ch,
            '\\' | '`'
                | '*'
                | '_'
                | '['
                | ']'
                | '('
                | ')'
                | '#'
                | '+'
                | '-'
                | '!'
                | '|'
                | '<'
                | '>'
        )
    })
}

/// `text` with a backslash before every character `is_special` picks, as
/// `text.replace(/[...]/g, (c) => "\\" + c)` writes it in Node.
fn backslash_escape(text: &str, is_special: fn(char) -> bool) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    for ch in text.chars() {
        if is_special(ch) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Escapes plain values inserted into human-editable Markdown (escaping only
/// `\`, `[`, `]`, `<`), neutralizes chat control sequences, and normalizes
/// line breaks (keeping `\n` when `keep_line_breaks` is true, else `' '`).
pub fn escape_markdown_value(value: &str, keep_line_breaks: bool) -> String {
    let neutralized = neutralize_chat_control_sequences(value);
    let escaped = backslash_escape(&neutralized, |ch| matches!(ch, '\\' | '[' | ']' | '<'));

    if keep_line_breaks {
        replace_line_breaks(&escaped, "\n")
    } else {
        replace_line_breaks(&escaped, " ")
    }
}

/// Collapses any run of whitespace (as JavaScript's `\s` reads it) containing a
/// line break (`\r` or `\n`) into a single `' '` in linear time, as Node's
/// `collapseLineBreakRuns` (`Common/Utils/LineBreakRuns.ts`) does.
fn collapse_line_break_runs(value: &str) -> String {
    let mut out = String::new();
    let mut pending = 0;
    let mut iter = value.char_indices().peekable();

    while let Some((start, ch)) = iter.next() {
        if !is_js_whitespace(ch) {
            continue;
        }
        let mut has_break = ch == '\r' || ch == '\n';
        let mut end = start + ch.len_utf8();
        while let Some(&(idx, next_ch)) = iter.peek() {
            if !is_js_whitespace(next_ch) {
                break;
            }
            if next_ch == '\r' || next_ch == '\n' {
                has_break = true;
            }
            end = idx + next_ch.len_utf8();
            iter.next();
        }
        if has_break {
            if out.is_empty() {
                out.reserve(value.len());
            }
            out.push_str(&value[pending..start]);
            out.push(' ');
            pending = end;
        }
    }

    if pending == 0 {
        return value.to_owned();
    }
    out.push_str(&value[pending..]);
    out
}

/// Inserts [`WORD_JOINER`] after every `<` that is not followed by whitespace
/// or [`WORD_JOINER`] - a `<` that ends the text included - as Node's
/// `/<(?![\s\u2060])/g` does (`MarkdownEscape.ts`, `FeedMarkdown.ts`).
fn break_open_angle_brackets(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 16);
    let mut chars = value.chars().peekable();

    while let Some(ch) = chars.next() {
        out.push(ch);
        let is_left_alone = chars
            .peek()
            .is_some_and(|&next| is_js_whitespace(next) || next == WORD_JOINER);
        if ch == '<' && !is_left_alone {
            out.push(WORD_JOINER);
        }
    }

    out
}

/// Wraps `value` as an inline Markdown code span using `longest_backtick_run + 1`
/// backticks (padded with spaces when backticks are present), collapses line
/// break runs, and inserts [`WORD_JOINER`] after `<` so Slack mentions/links and
/// Teams HTML cannot trigger inside code spans. Returns `""` when empty.
pub fn markdown_code_span(value: &str) -> String {
    let collapsed = collapse_line_break_runs(value);
    let trimmed = js_trim(&collapsed);
    if trimmed.is_empty() {
        return String::new();
    }
    let text = break_open_angle_brackets(trimmed);
    let mut longest_run = 0usize;
    let mut current_run = 0usize;
    for b in text.bytes() {
        if b == b'`' {
            current_run += 1;
            if current_run > longest_run {
                longest_run = current_run;
            }
        } else {
            current_run = 0;
        }
    }

    if longest_run == 0 {
        format!("`{text}`")
    } else {
        let fence = "`".repeat(longest_run + 1);
        format!("{fence} {text} {fence}")
    }
}

/// Formats Markdown for a single GFM table cell in one linear pass:
/// - Ensures every `|` is preceded by an odd number of backslashes.
/// - Converts `\r\n`, `\r`, `\n` into `' '`.
/// - Appends a trailing `\` if the text ends with an odd run of backslashes so
///   it cannot escape the cell's closing `|`.
pub fn markdown_table_cell(markdown: &str) -> String {
    let bytes = markdown.as_bytes();
    let mut out = String::new();
    let mut pending = 0usize;
    let mut backslashes = 0usize;
    let mut i = 0usize;

    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            backslashes += 1;
            i += 1;
            continue;
        }
        if b == b'|' {
            if backslashes.is_multiple_of(2) {
                if out.is_empty() {
                    out.reserve(markdown.len() + 8);
                }
                out.push_str(&markdown[pending..i]);
                out.push_str("\\|");
                pending = i + 1;
            }
            backslashes = 0;
            i += 1;
            continue;
        }
        if b == b'\n' || b == b'\r' {
            if out.is_empty() {
                out.reserve(markdown.len() + 8);
            }
            out.push_str(&markdown[pending..i]);
            out.push(' ');
            if b == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                i += 2;
            } else {
                i += 1;
            }
            pending = i;
            backslashes = 0;
            continue;
        }
        backslashes = 0;
        i += 1;
    }

    if pending == 0 && backslashes.is_multiple_of(2) {
        return markdown.to_owned();
    }
    if out.is_empty() {
        out.reserve(markdown.len() + 1);
    }
    out.push_str(&markdown[pending..]);
    if backslashes % 2 == 1 {
        out.push('\\');
    }
    out
}

// ============================================================================
// Compile-Time Safe `MarkdownText` & `FeedMarkdown` Typed Builder
// ============================================================================

/// Compile-time distinct Markdown value produced only by [`FeedMarkdown`].
///
/// Untrusted `&str` cannot be silently coerced into `MarkdownText`; any `&str`
/// interpolated via [`FeedMarkdown`] is automatically escaped for its exact
/// syntactic position (`Sentence`, `LinkText`, `LinkAddress`, `CodeSpan`,
/// `FencedCode`, or `FenceLine`), whereas `MarkdownText` is embedded verbatim
/// without double-escaping.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MarkdownText(String);

impl MarkdownText {
    /// Borrows the underlying Markdown string.
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Consumes this value and returns its owned Markdown string.
    pub fn into_string(self) -> String {
        self.0
    }

    /// Returns `true` when the Markdown string is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Returns a copy without the white space around it, as JavaScript's
    /// `trim()` (Node's `MarkdownText.trim`) removes it.
    pub fn trim(&self) -> Self {
        Self(js_trim(&self.0).to_owned())
    }
}

impl fmt::Display for MarkdownText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl AsRef<str> for MarkdownText {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

/// An argument interpolated into a [`FeedMarkdown`] template.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MarkdownArg<'a> {
    /// Untrusted plain text — escaped according to its syntactic context.
    Text(&'a str),
    /// Already-constructed safe Markdown — inserted verbatim (except in
    /// `LinkAddress` and `FenceLine`, which always sanitize).
    Markdown(&'a MarkdownText),
}

impl<'a> From<&'a str> for MarkdownArg<'a> {
    fn from(s: &'a str) -> Self {
        Self::Text(s)
    }
}

impl<'a> From<&'a String> for MarkdownArg<'a> {
    fn from(s: &'a String) -> Self {
        Self::Text(s.as_str())
    }
}

impl<'a> From<&'a MarkdownText> for MarkdownArg<'a> {
    fn from(m: &'a MarkdownText) -> Self {
        Self::Markdown(m)
    }
}

/// The six syntactic interpolation contexts recognized by [`FeedMarkdown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ValuePlace {
    /// Inline prose inside a paragraph, list item, quote, or table cell.
    Sentence,
    /// Inside `[...]`, the label of a Markdown link or image.
    LinkText,
    /// Inside `(...)`, the URL destination of a Markdown link or image.
    LinkAddress,
    /// Inside backtick-delimited inline code.
    CodeSpan,
    /// Inside the body of a fenced code block.
    FencedCode,
    /// On the opening/closing fence line (info string / language tag).
    FenceLine,
}

#[derive(Debug, Clone, Copy)]
struct PlacedValue {
    place: ValuePlace,
    starts_line: bool,
    in_table_row: bool,
}

#[derive(Debug, Clone)]
enum RewrittenRunKind {
    CodeSpan {
        in_table_row: bool,
    },
    FencedCode {
        character: u8,
        length: usize,
        opening_line_start: usize,
        opening_line_end: usize,
        /// `[start, end)` of the closing fence line, when the block is closed.
        closing_line: Option<(usize, usize)>,
    },
}

#[derive(Debug, Clone)]
struct RewrittenRun {
    start: usize,
    end: usize,
    kind: RewrittenRunKind,
}

#[derive(Debug)]
struct TemplateReading {
    text: String,
    value_positions: Vec<usize>,
    places: Vec<PlacedValue>,
    runs_by_start: HashMap<usize, RewrittenRun>,
}

fn is_ascii_punctuation_byte(b: u8) -> bool {
    matches!(
        b,
        b'!'..=b'/' | b':'..=b'@' | b'['..=b'`' | b'{'..=b'~'
    )
}

fn byte_run_len(bytes: &[u8], start: usize, end: usize) -> usize {
    let target = bytes[start];
    let mut i = start;
    while i < end && bytes[i] == target {
        i += 1;
    }
    i - start
}

/// Parses an opening/closing fence line as Node's `FENCE_LINE_PATTERN`
/// (`/^( {0,3})(`{3,}(?!`)|~{3,}(?!~))(.*)$/`, `FeedMarkdown.ts`) reads one.
/// JavaScript's `.` matches no line terminator, so a line whose rest holds a
/// `\r`, U+2028 or U+2029 is not a fence line.
/// Returns `(indent, fence_char, fence_len, rest)`.
fn parse_fence_line(line: &str) -> Option<(&str, u8, usize, &str)> {
    let bytes = line.as_bytes();
    let mut indent = 0;
    while indent < bytes.len() && indent < 3 && bytes[indent] == b' ' {
        indent += 1;
    }
    let ch = *bytes.get(indent)?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let mut end = indent;
    while end < bytes.len() && bytes[end] == ch {
        end += 1;
    }
    let fence_len = end - indent;
    let rest = &line[end..];
    if fence_len < 3 || holds_js_line_terminator(rest) {
        return None;
    }
    Some((&line[..indent], ch, fence_len, rest))
}

/// Checks whether `prefix` (the slice of a line before a value) consists only of
/// whitespace, value stand-ins, list markers (`-`, `*`, `+`, `1.`, `1)`), and
/// blockquote markers (`>`), strictly in linear time (`O(n)`).
fn is_line_start_prefix(prefix: &str) -> bool {
    let mut rest = prefix;
    loop {
        rest = trim_start_spaces_tabs_standin(rest);
        if rest.is_empty() {
            return true;
        }
        if let Some(after_gt) = rest.strip_prefix('>') {
            rest = after_gt;
            continue;
        }
        if let Some(after_bullet) = rest
            .strip_prefix('-')
            .or_else(|| rest.strip_prefix('*'))
            .or_else(|| rest.strip_prefix('+'))
        {
            if let Some(after_ws) = after_bullet
                .strip_prefix(' ')
                .or_else(|| after_bullet.strip_prefix('\t'))
            {
                rest = after_ws;
                continue;
            }
            return false;
        }
        // Ordered list marker: 1..=9 digits followed by '.' or ')' and space/tab
        let digit_len = rest.bytes().take(10).take_while(u8::is_ascii_digit).count();
        if (1..=9).contains(&digit_len) {
            let after_digits = &rest[digit_len..];
            if let Some(after_punct) = after_digits
                .strip_prefix('.')
                .or_else(|| after_digits.strip_prefix(')'))
            {
                if let Some(after_ws) = after_punct
                    .strip_prefix(' ')
                    .or_else(|| after_punct.strip_prefix('\t'))
                {
                    rest = after_ws;
                    continue;
                }
            }
        }
        return false;
    }
}

fn trim_start_spaces_tabs_standin(mut s: &str) -> &str {
    loop {
        if let Some(r) = s.strip_prefix(' ').or_else(|| s.strip_prefix('\t')) {
            s = r;
        } else if let Some(r) = s.strip_prefix(VALUE_STAND_IN) {
            s = r;
        } else {
            return s;
        }
    }
}

fn is_spaces_and_tabs(s: &str) -> bool {
    s.bytes().all(|b| b == b' ' || b == b'\t')
}

fn is_table_row(line: &str) -> bool {
    let trimmed = line.trim_start_matches([' ', '\t']);
    trimmed.starts_with('|')
}

fn find_code_span_closer(bytes: &[u8], from: usize, run: usize, end: usize) -> Option<usize> {
    let mut i = from;
    while i < end {
        if bytes[i] == b'`' {
            let len = byte_run_len(bytes, i, end);
            if len == run {
                return Some(i);
            }
            i += len;
        } else {
            i += 1;
        }
    }
    None
}

struct InlineRanges {
    code_spans: Vec<(usize, usize)>,
    link_texts: Vec<(usize, usize)>,
    link_addresses: Vec<(usize, usize)>,
}

fn read_line_inline(text: &str, start: usize, end: usize) -> InlineRanges {
    let bytes = text.as_bytes();
    let mut ranges = InlineRanges {
        code_spans: Vec::new(),
        link_texts: Vec::new(),
        link_addresses: Vec::new(),
    };

    let mut i = start;
    while i < end {
        if bytes[i] == b'\\' && i + 1 < end && is_ascii_punctuation_byte(bytes[i + 1]) {
            i += 2;
            continue;
        }
        if bytes[i] == b'`' {
            let run = byte_run_len(bytes, i, end);
            if let Some(closer) = find_code_span_closer(bytes, i + run, run, end) {
                ranges.code_spans.push((i, closer + run));
                i = closer + run;
                continue;
            }
            i += run;
            continue;
        }
        i += 1;
    }

    let in_code_span =
        |pos: usize| -> bool { ranges.code_spans.iter().any(|&(s, e)| pos >= s && pos < e) };

    i = start;
    while i < end {
        if in_code_span(i) {
            i += 1;
            continue;
        }
        if bytes[i] == b'\\' && i + 1 < end && is_ascii_punctuation_byte(bytes[i + 1]) {
            i += 2;
            continue;
        }
        if bytes[i] != b'[' {
            i += 1;
            continue;
        }

        let mut closing_bracket = None;
        let mut depth = 1usize;
        let mut cur = i + 1;
        while cur < end {
            if in_code_span(cur) {
                cur += 1;
                continue;
            }
            if bytes[cur] == b'\\' && cur + 1 < end && is_ascii_punctuation_byte(bytes[cur + 1]) {
                cur += 2;
                continue;
            }
            if bytes[cur] == b'[' {
                depth += 1;
            } else if bytes[cur] == b']' {
                depth -= 1;
                if depth == 0 {
                    closing_bracket = Some(cur);
                    break;
                }
            }
            cur += 1;
        }

        let Some(cb) = closing_bracket else {
            i += 1;
            continue;
        };
        if cb + 1 >= end || bytes[cb + 1] != b'(' {
            i += 1;
            continue;
        }

        let mut closing_paren = None;
        let mut parens = 0usize;
        cur = cb + 2;
        while cur < end {
            if bytes[cur] == b'\\' && cur + 1 < end && is_ascii_punctuation_byte(bytes[cur + 1]) {
                cur += 2;
                continue;
            }
            if bytes[cur] == b'(' {
                parens += 1;
            } else if bytes[cur] == b')' {
                if parens == 0 {
                    closing_paren = Some(cur);
                    break;
                }
                parens -= 1;
            }
            cur += 1;
        }

        let Some(cp) = closing_paren else {
            i += 1;
            continue;
        };

        ranges.link_texts.push((i + 1, cb));
        ranges.link_addresses.push((cb + 2, cp));
        i = cp + 1;
    }

    ranges
}

fn split_line_bounds(text: &str) -> Vec<(usize, usize)> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    for (i, b) in text.bytes().enumerate() {
        if b == b'\n' {
            lines.push((start, i));
            start = i + 1;
        }
    }
    lines.push((start, text.len()));
    lines
}

fn values_between(positions: &[usize], start: usize, end: usize) -> std::ops::Range<usize> {
    let lo = positions.partition_point(|&p| p < start);
    let hi = positions.partition_point(|&p| p < end);
    lo..hi
}

fn read_template(literals: &[&str]) -> TemplateReading {
    let mut text = String::new();
    let mut value_positions = Vec::with_capacity(literals.len().saturating_sub(1));

    for (idx, &lit) in literals.iter().enumerate() {
        if lit.contains(VALUE_STAND_IN) {
            // Same 3-byte UTF-8 width as VALUE_STAND_IN so byte offsets match `original`.
            text.push_str(&lit.replace(VALUE_STAND_IN, "\u{FFFD}"));
        } else {
            text.push_str(lit);
        }
        if idx + 1 < literals.len() {
            value_positions.push(text.len());
            text.push(VALUE_STAND_IN);
        }
    }

    let mut places = vec![
        PlacedValue {
            place: ValuePlace::Sentence,
            starts_line: false,
            in_table_row: false,
        };
        value_positions.len()
    ];
    let mut runs_by_start = HashMap::new();
    let lines = split_line_bounds(&text);
    let mut fenced_lines = HashSet::new();

    let mut line_idx = 0usize;
    while line_idx < lines.len() {
        let (ls, le) = lines[line_idx];
        let line_str = &text[ls..le];
        let Some((_, fence_char, fence_len, rest)) = parse_fence_line(line_str) else {
            line_idx += 1;
            continue;
        };
        if fence_char == b'`' && rest.contains('`') {
            line_idx += 1;
            continue;
        }

        let mut closing_line = None;
        for (cand_idx, &(cs, ce)) in lines.iter().enumerate().skip(line_idx + 1) {
            if let Some((_, c_ch, c_len, c_rest)) = parse_fence_line(&text[cs..ce]) {
                if c_ch == fence_char && c_len >= fence_len && js_trim(c_rest).is_empty() {
                    closing_line = Some(cand_idx);
                    break;
                }
            }
        }

        let last_line = closing_line.unwrap_or(lines.len() - 1);
        for fl in line_idx..=last_line {
            fenced_lines.insert(fl);
        }

        let block_start = ls;
        let block_end = lines[last_line].1;
        let range = values_between(&value_positions, block_start, block_end);
        for vi in range.clone() {
            let pos = value_positions[vi];
            // A value on the opening fence line is in its language. (A
            // closing fence line holds none: what follows its run is blank.)
            let on_opening = pos >= ls && pos < le;
            places[vi].place = if on_opening {
                ValuePlace::FenceLine
            } else {
                ValuePlace::FencedCode
            };
        }

        if !range.is_empty() {
            runs_by_start.insert(
                block_start,
                RewrittenRun {
                    start: block_start,
                    end: block_end,
                    kind: RewrittenRunKind::FencedCode {
                        character: fence_char,
                        length: fence_len,
                        opening_line_start: ls,
                        opening_line_end: le,
                        closing_line: closing_line.map(|cl| lines[cl]),
                    },
                },
            );
        }

        line_idx = last_line + 1;
    }

    for (idx, &(ls, le)) in lines.iter().enumerate() {
        if fenced_lines.contains(&idx) {
            continue;
        }
        let line_str = &text[ls..le];
        let ranges = read_line_inline(&text, ls, le);
        let in_table = is_table_row(line_str);

        for &(cs, ce) in &ranges.code_spans {
            let range = values_between(&value_positions, cs, ce);
            for vi in range.clone() {
                places[vi].place = ValuePlace::CodeSpan;
            }
            if !range.is_empty() {
                runs_by_start.insert(
                    cs,
                    RewrittenRun {
                        start: cs,
                        end: ce,
                        kind: RewrittenRunKind::CodeSpan {
                            in_table_row: in_table,
                        },
                    },
                );
            }
        }

        let mut prev_sentence_end: Option<usize> = None;
        let mut prev_starts_line = false;

        for vi in values_between(&value_positions, ls, le) {
            if places[vi].place == ValuePlace::CodeSpan {
                prev_sentence_end = None;
                continue;
            }
            let pos = value_positions[vi];
            if ranges
                .link_addresses
                .iter()
                .any(|&(s, e)| pos >= s && pos < e)
            {
                places[vi].place = ValuePlace::LinkAddress;
                places[vi].in_table_row = in_table;
                prev_sentence_end = None;
                continue;
            }
            if ranges.link_texts.iter().any(|&(s, e)| pos >= s && pos < e) {
                places[vi].place = ValuePlace::LinkText;
                prev_sentence_end = None;
                continue;
            }
            places[vi].place = ValuePlace::Sentence;
            places[vi].in_table_row = in_table;
            let starts_line = match prev_sentence_end {
                Some(pe) if prev_starts_line && is_spaces_and_tabs(&text[pe..pos]) => true,
                _ => is_line_start_prefix(&text[ls..pos]),
            };
            places[vi].starts_line = starts_line;
            prev_sentence_end = Some(pos + VALUE_STAND_IN_STR.len());
            prev_starts_line = starts_line;
        }
    }

    TemplateReading {
        text,
        value_positions,
        places,
        runs_by_start,
    }
}

fn is_bare_web_address_trailing_punct(b: u8) -> bool {
    matches!(b, b'?' | b'!' | b'.' | b',' | b':' | b'*' | b'_' | b'~')
}

/// Finds bare `http://`, `https://`, and `www.` spans in `text` in linear time.
fn find_bare_web_addresses(text: &str) -> Vec<(usize, usize)> {
    let bytes = text.as_bytes();
    let mut spans = Vec::new();
    let mut i = 0;

    while i < bytes.len() {
        let matched_prefix =
            if bytes[i..].len() >= 8 && bytes[i..i + 8].eq_ignore_ascii_case(b"https://") {
                Some(8)
            } else if bytes[i..].len() >= 7 && bytes[i..i + 7].eq_ignore_ascii_case(b"http://") {
                Some(7)
            } else if bytes[i..].len() >= 4 && bytes[i..i + 4].eq_ignore_ascii_case(b"www.") {
                Some(4)
            } else {
                None
            };

        let Some(prefix_len) = matched_prefix else {
            i += 1;
            continue;
        };

        // `[^\s<]*`, white space as JavaScript reads it.
        let mut end = i + prefix_len;
        for ch in text[end..].chars() {
            if is_js_whitespace(ch) || ch == '<' {
                break;
            }
            end += ch.len_utf8();
        }
        while end > i + prefix_len && is_bare_web_address_trailing_punct(bytes[end - 1]) {
            end -= 1;
        }
        if end > i + prefix_len {
            spans.push((i, end));
            i = end;
        } else {
            i += prefix_len;
        }
    }

    spans
}

mod template_render;
mod untrusted;
mod untrusted_lexer;

pub use template_render::{
    encode_link_address, FeedMarkdown, FeedMarkdownBuilder, NumberedListItem,
};
pub use untrusted::{
    break_diagram_words, neutralize_ai_written_markdown, neutralize_untrusted_markdown,
    neutralize_untrusted_value,
};
