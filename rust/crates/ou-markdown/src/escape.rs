//! Linear-time (`O(n)`, zero backtracking regexes) Markdown escaping,
//! compile-time safe `MarkdownText` (`mdText` equivalent), `SafeHtml`, and
//! untrusted/AI-written Markdown neutralization.

use crate::guards::ChatInlineImages;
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

/// Whether JavaScript reads `ch` as white space: what `\s` matches and
/// `String.prototype.trim` removes (ECMAScript's WhiteSpace and
/// LineTerminator). That is Unicode's White_Space less NEXT LINE (U+0085),
/// plus the byte order mark (U+FEFF) - not what `char::is_whitespace` reads.
fn is_js_whitespace(ch: char) -> bool {
    ch == '\u{FEFF}' || (ch.is_whitespace() && ch != '\u{85}')
}

/// `text` without the white space around it, as JavaScript's `trim()` has it.
fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

/// Whether `text` holds a line terminator JavaScript's `.` does not match -
/// `\r`, U+2028 or U+2029 (no line holds a `\n`) - so that a pattern ending
/// in `.*$` cannot read it to its end.
fn holds_js_line_terminator(text: &str) -> bool {
    text.contains(['\r', '\u{2028}', '\u{2029}'])
}

/// Escapes the five HTML characters (`&`, `<`, `>`, `"`, `'`) in linear time.
pub fn safe_html_escape(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut pending = 0;

    for (i, &b) in bytes.iter().enumerate() {
        let replacement = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&#39;",
            _ => continue,
        };
        out.push_str(&text[pending..i]);
        out.push_str(replacement);
        pending = i + 1;
    }

    if pending == 0 {
        return text.to_owned();
    }
    out.push_str(&text[pending..]);
    out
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

/// Returns `true` when `rest` (starting right after `&`) starts an HTML character
/// reference (`#123;`, `#x1F;`, `amp;`) or is empty (at the end of a value).
fn starts_character_reference_after_amp(rest: &str) -> bool {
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

/// The characters of the Basic Multilingual Plane that Unicode (17.0, as both
/// `char::is_alphanumeric` and Node's ICU read it) calls Alphabetic but that
/// are neither a letter nor a number: the vowel signs and other marks of
/// `Other_Alphabetic`, and the circled letters. Inclusive ranges, in order;
/// generated by comparing `char::is_alphanumeric` with Node's
/// `/[\p{L}\p{N}]/u` over every code point of the plane.
const ALPHABETIC_NEITHER_LETTER_NOR_NUMBER: &[(u16, u16)] = &[
    (0x0345, 0x0345),
    (0x0363, 0x036F),
    (0x0558, 0x0558),
    (0x058B, 0x058C),
    (0x05B0, 0x05BD),
    (0x05BF, 0x05BF),
    (0x05C1, 0x05C2),
    (0x05C4, 0x05C5),
    (0x05C7, 0x05C9),
    (0x0610, 0x061A),
    (0x064B, 0x0657),
    (0x0659, 0x065F),
    (0x0670, 0x0670),
    (0x06D6, 0x06DC),
    (0x06E1, 0x06E4),
    (0x06E7, 0x06E8),
    (0x06ED, 0x06ED),
    (0x0711, 0x0711),
    (0x0730, 0x073F),
    (0x07A6, 0x07B0),
    (0x0816, 0x0817),
    (0x081B, 0x0823),
    (0x0825, 0x0827),
    (0x0829, 0x082C),
    (0x0897, 0x0897),
    (0x08D4, 0x08DF),
    (0x08E3, 0x08E9),
    (0x08F0, 0x0903),
    (0x093A, 0x093B),
    (0x093E, 0x094C),
    (0x094E, 0x094F),
    (0x0955, 0x0957),
    (0x0962, 0x0963),
    (0x0981, 0x0983),
    (0x09BE, 0x09C4),
    (0x09C7, 0x09C8),
    (0x09CB, 0x09CC),
    (0x09D7, 0x09D7),
    (0x09E2, 0x09E3),
    (0x0A01, 0x0A03),
    (0x0A3E, 0x0A42),
    (0x0A47, 0x0A48),
    (0x0A4B, 0x0A4C),
    (0x0A51, 0x0A51),
    (0x0A70, 0x0A71),
    (0x0A75, 0x0A75),
    (0x0A81, 0x0A83),
    (0x0ABE, 0x0AC5),
    (0x0AC7, 0x0AC9),
    (0x0ACB, 0x0ACC),
    (0x0AE2, 0x0AE3),
    (0x0AFA, 0x0AFC),
    (0x0B01, 0x0B03),
    (0x0B3E, 0x0B44),
    (0x0B47, 0x0B48),
    (0x0B4B, 0x0B4C),
    (0x0B56, 0x0B57),
    (0x0B62, 0x0B63),
    (0x0B82, 0x0B82),
    (0x0BBE, 0x0BC2),
    (0x0BC6, 0x0BC8),
    (0x0BCA, 0x0BCC),
    (0x0BD7, 0x0BD7),
    (0x0C00, 0x0C04),
    (0x0C3E, 0x0C44),
    (0x0C46, 0x0C48),
    (0x0C4A, 0x0C4C),
    (0x0C55, 0x0C56),
    (0x0C62, 0x0C63),
    (0x0C81, 0x0C83),
    (0x0CBE, 0x0CC4),
    (0x0CC6, 0x0CC8),
    (0x0CCA, 0x0CCC),
    (0x0CD5, 0x0CD6),
    (0x0CE2, 0x0CE3),
    (0x0CF3, 0x0CF3),
    (0x0D00, 0x0D03),
    (0x0D3E, 0x0D44),
    (0x0D46, 0x0D48),
    (0x0D4A, 0x0D4C),
    (0x0D57, 0x0D57),
    (0x0D62, 0x0D63),
    (0x0D81, 0x0D83),
    (0x0DCF, 0x0DD4),
    (0x0DD6, 0x0DD6),
    (0x0DD8, 0x0DDF),
    (0x0DF2, 0x0DF3),
    (0x0E31, 0x0E31),
    (0x0E34, 0x0E3A),
    (0x0E4D, 0x0E4D),
    (0x0EB1, 0x0EB1),
    (0x0EB4, 0x0EB9),
    (0x0EBB, 0x0EBC),
    (0x0ECD, 0x0ECD),
    (0x0F71, 0x0F83),
    (0x0F8D, 0x0F97),
    (0x0F99, 0x0FBC),
    (0x102B, 0x1036),
    (0x1038, 0x1038),
    (0x103B, 0x103E),
    (0x1056, 0x1059),
    (0x105E, 0x1060),
    (0x1062, 0x1064),
    (0x1067, 0x106D),
    (0x1071, 0x1074),
    (0x1082, 0x108D),
    (0x108F, 0x108F),
    (0x109A, 0x109D),
    (0x1712, 0x1713),
    (0x1732, 0x1733),
    (0x1752, 0x1753),
    (0x1772, 0x1773),
    (0x17B6, 0x17C8),
    (0x1885, 0x1886),
    (0x18A9, 0x18A9),
    (0x1920, 0x192B),
    (0x1930, 0x1938),
    (0x1A17, 0x1A1B),
    (0x1A55, 0x1A5E),
    (0x1A61, 0x1A74),
    (0x1ABF, 0x1AC0),
    (0x1ACC, 0x1ACE),
    (0x1B00, 0x1B04),
    (0x1B35, 0x1B43),
    (0x1B80, 0x1B82),
    (0x1BA1, 0x1BA9),
    (0x1BAC, 0x1BAD),
    (0x1BE7, 0x1BF1),
    (0x1C24, 0x1C36),
    (0x1DD3, 0x1DF4),
    (0x208F, 0x208F),
    (0x209D, 0x209F),
    (0x24B6, 0x24E9),
    (0x2DE0, 0x2DFF),
    (0xA674, 0xA67B),
    (0xA69E, 0xA69F),
    (0xA7DD, 0xA7DD),
    (0xA7E2, 0xA7E2),
    (0xA802, 0xA802),
    (0xA80B, 0xA80B),
    (0xA823, 0xA827),
    (0xA880, 0xA881),
    (0xA8B4, 0xA8C3),
    (0xA8C5, 0xA8C5),
    (0xA8FF, 0xA8FF),
    (0xA926, 0xA92A),
    (0xA947, 0xA952),
    (0xA980, 0xA983),
    (0xA9B4, 0xA9BF),
    (0xA9E5, 0xA9E5),
    (0xAA29, 0xAA36),
    (0xAA43, 0xAA43),
    (0xAA4C, 0xAA4D),
    (0xAA7B, 0xAA7D),
    (0xAAB0, 0xAAB0),
    (0xAAB2, 0xAAB4),
    (0xAAB7, 0xAAB8),
    (0xAABE, 0xAABE),
    (0xAAEB, 0xAAEF),
    (0xAAF5, 0xAAF5),
    (0xAB6C, 0xAB6D),
    (0xABE3, 0xABEA),
    (0xFB1E, 0xFB1E),
];

/// Whether Node's `WORD_CHARACTER_PATTERN` (`/[\p{L}\p{N}]/u`,
/// `FeedMarkdown.ts`) matches `ch` as `escapeSentenceStyle` tests it - as
/// one UTF-16 code unit, `text[index]`, so never a character beyond the
/// Basic Multilingual Plane (Node sees half of its surrogate pair).
fn is_js_word_code_unit(ch: char) -> bool {
    let Ok(unit) = u16::try_from(u32::from(ch)) else {
        return false;
    };
    let range = ALPHABETIC_NEITHER_LETTER_NOR_NUMBER.partition_point(|&(_, last)| last < unit);
    let is_neither = ALPHABETIC_NEITHER_LETTER_NOR_NUMBER
        .get(range)
        .is_some_and(|&(first, _)| first <= unit);
    ch.is_alphanumeric() && !is_neither
}

fn escape_sentence_style(text: &str) -> String {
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

fn escape_line_start_block_markers(mut escaped: String) -> String {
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

fn escape_sentence_value(text: &str, placed: PlacedValue) -> String {
    let mut escaped = escape_sentence_style(&escape_markdown_value(text, false));
    if placed.in_table_row {
        escaped = markdown_table_cell(&escaped);
    }
    if placed.starts_line {
        escaped = escape_line_start_block_markers(escaped);
    }
    escaped
}

fn escape_link_text_value(text: &str) -> String {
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
fn extract_url_scheme(s: &str) -> Option<&str> {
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

fn sanitize_fence_info_value(text: &str) -> String {
    let filtered: String = text
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '+' | '.' | '#' | '-'))
        .collect();
    insert_joiner_before_ascii_mermaid(&filtered)
}

fn insert_joiner_before_ascii_mermaid(text: &str) -> String {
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

fn count_trailing_backslashes(text: &str) -> usize {
    text.bytes().rev().take_while(|&b| b == b'\\').count()
}

fn render_value(arg: MarkdownArg<'_>, placed: PlacedValue) -> String {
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

fn render_run(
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
fn leading_spaces(line: &str) -> usize {
    line.bytes().take_while(|&b| b == b' ').count()
}

fn render_template(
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

fn write_piece_with_slashes(output: &mut String, trailing_backslashes: &mut usize, piece: &str) {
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

static EMPTY_MARKDOWN_TEXT: &MarkdownText = &MarkdownText(String::new());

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

// ============================================================================
// Untrusted & AI-Written Markdown Neutralization (Strictly O(n))
// ============================================================================

struct TrustedCode {
    /// Sorted non-overlapping byte ranges `[start, end)` of trusted fenced code body lines.
    ranges: Vec<(usize, usize)>,
    /// Byte offset where the info string of each trusted opening fence starts.
    opening_info_starts: HashSet<usize>,
}

impl TrustedCode {
    fn contains(&self, pos: usize) -> bool {
        let idx = self.ranges.partition_point(|&(_, end)| end <= pos);
        self.ranges
            .get(idx)
            .is_some_and(|&(start, end)| pos >= start && pos < end)
    }
}

fn is_blank_ascii(line: &str) -> bool {
    line.bytes().all(|b| b == b' ' || b == b'\t')
}

fn contains_raw_html_block_start(line: &str) -> bool {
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

fn find_first_fence_run(line: &str) -> Option<(usize, usize)> {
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

fn read_closing_fence(line: &str, open_ch: u8, open_len: usize) -> (bool, bool) {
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

fn find_trusted_code(source: &str, lines: &[(usize, usize)]) -> TrustedCode {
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
            if by_cm || by_marked {
                open_fence = None;
                may_open = true;
                is_trusting = by_cm && by_marked;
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

fn is_escaped_at(bytes: &[u8], pos: usize) -> bool {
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
fn parse_numeric_char_ref(s: &str) -> Option<(char, usize)> {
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

struct DiagramInfoString {
    start: usize,
    language_end: usize,
    mermaid_words: Vec<usize>,
}

/// Finds every `mermaid` word (case-insensitive, decoding numeric HTML entities
/// like `&#109;ermaid`) inside `source[start..end]`, skipping ones already
/// preceded by [`WORD_JOINER`].
fn find_mermaid_words(source: &str, start: usize, end: usize) -> Vec<usize> {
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

fn find_diagram_info_strings(source: &str, lines: &[(usize, usize)]) -> Vec<DiagramInfoString> {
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
fn reference_definition_prefix_len(line: &str) -> usize {
    let mut rest = line;
    while let Some(step) = reference_definition_prefix_step(rest) {
        rest = &rest[step..];
    }
    line.len() - rest.len()
}

/// The length of one repetition of `REFERENCE_DEFINITION_PREFIX_PATTERN`'s
/// group at the start of `rest`, its alternatives tried in order.
fn reference_definition_prefix_step(rest: &str) -> Option<usize> {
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

fn has_possible_reference_definition(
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
fn positions_followed_by(source: &str, byte: u8, follows: fn(Option<u8>) -> bool) -> Vec<usize> {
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
fn line_code_spans(source: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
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
fn advance_utf16(text: &str, from: usize, units: usize) -> usize {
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
fn read_image_address(source: &str, start: usize, limit: usize) -> Option<String> {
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
fn unescape_ascii_punctuation(text: &str) -> String {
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
fn strip_probe_markers(text: &str) -> String {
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
fn image_link_label(address: &str) -> String {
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

struct Edit {
    position: usize,
    delete_len: usize,
    insert: String,
}

/// Neutralizes externally authored / untrusted Markdown, as Node's
/// `neutralizeUntrustedMarkdown` (`UntrustedMarkdown.ts`) does: images and
/// diagrams first ([`neutralize_markdown_images_and_diagrams`]), then Slack
/// chat control sequences (`<!here>`, `<@U123>`, `<#C123>`).
pub fn neutralize_untrusted_markdown(markdown: &str) -> String {
    neutralize_chat_control_sequences(&neutralize_markdown_images_and_diagrams(markdown))
}

/// Node's `neutralizeMarkdownImagesAndDiagrams` (`UntrustedMarkdown.ts`), as
/// it reads text too long for its lexer:
/// - Demotes `![alt](url)` and reference images to plain links (inserting a
///   visible URL label when alt text is empty; using [`WORD_JOINER`] inside
///   inline code spans / indented code lines; leaving trusted fenced code intact).
/// - Demotes `mermaid` fences (including numeric character references like
///   `&#109;ermaid`) to `text` (or inserts [`WORD_JOINER`] before `mermaid`).
///
/// Text with neither comes back unchanged; otherwise its line endings come
/// back as `\n`.
fn neutralize_markdown_images_and_diagrams(markdown: &str) -> String {
    let source = replace_line_breaks(markdown, "\n");
    let lines = split_line_bounds(&source);
    let trusted_code = find_trusted_code(&source, &lines);
    let has_ref_def = has_possible_reference_definition(&source, &lines, &trusted_code);
    let diagram_infos = find_diagram_info_strings(&source, &lines);

    let mut edits: Vec<Edit> = Vec::new();

    // Node's getEdits: a fence every renderer reads as one is given the
    // language "text" when its language holds "mermaid"; every other
    // "mermaid" - in trusted code too - is broken.
    for info in diagram_infos {
        let is_renamed = trusted_code.opening_info_starts.contains(&info.start)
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

    // Node's findCandidates: what can complete an image after its "![" -
    // IMAGE_COMPLETION_PATTERN, /\][ \t]*[([]/g, escaped or not - and where
    // each paragraph ends (BLANK_LINE_PATTERN, /\n[ \t]*(?=\n|$)/g), found
    // once and walked forward with the openers, so the text is read once.
    let completions =
        positions_followed_by(&source, b']', |after| matches!(after, Some(b'(' | b'[')));
    let mut paragraph_ends =
        positions_followed_by(&source, b'\n', |after| matches!(after, None | Some(b'\n')));
    paragraph_ends.push(source.len());
    let mut next_completion = 0usize;
    let mut next_paragraph_end = 0usize;

    let bytes = source.as_bytes();
    let mut images: Vec<usize> = Vec::new();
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
            images.push(bang);
        }
    }

    // Node's findWithoutLexing: the line of the last opener, its code spans,
    // and the first of them that does not end before the opener - all only
    // move forward, as the openers do.
    let mut line_idx = 0usize;
    let mut spans_of_line = None;
    let mut spans: Vec<(usize, usize)> = Vec::new();
    let mut span_idx = 0usize;
    for (order, &bang) in images.iter().enumerate() {
        while lines[line_idx].1 < bang {
            line_idx += 1;
        }
        let (ls, le) = lines[line_idx];
        if spans_of_line != Some(line_idx) {
            spans = line_code_spans(&source, ls, le);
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
            edits.push(Edit {
                position: bang + 1,
                delete_len: 0,
                insert: WORD_JOINER_STR.to_owned(),
            });
        } else {
            edits.push(Edit {
                position: bang,
                delete_len: 0,
                insert: "\\".to_owned(),
            });
            // "![](": an image with no alt text, whose link would have no
            // text to see or click, gets its address - read on its line,
            // before the next image - as its text.
            if source[bang..].starts_with("![](") {
                let end = images.get(order + 1).map_or(le, |&next| next.min(le));
                let limit = advance_utf16(&source[..end], bang + 4, IMAGE_ADDRESS_SCAN_MAX_LENGTH);
                if let Some(address) = read_image_address(&source, bang + 4, limit) {
                    edits.push(Edit {
                        position: bang + 2,
                        delete_len: 0,
                        insert: image_link_label(&address),
                    });
                }
            }
        }
    }

    if edits.is_empty() {
        return markdown.to_owned();
    }

    edits.sort_by_key(|e| e.position);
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
fn find_fenced_code(source: &str, lines: &[(usize, usize)]) -> TrustedCode {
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
fn lenient_fence(line: &str) -> Option<(u8, usize, &str)> {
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
fn is_link_tail_or_html_start(bytes: &[u8], idx: usize) -> bool {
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
    // Fences are found line by line, and a "\r" left at the end of a line
    // would keep a closing fence from closing.
    let source = neutralize_markdown_images_and_diagrams(&replace_line_breaks(markdown, "\n"));
    let lines = split_line_bounds(&source);
    let trusted_code = find_trusted_code(&source, &lines);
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
