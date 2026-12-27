//! What OneUptime AI remembers of an incident's postmortem (Node's `PostmortemMemoryExtractor`,
//! #13193): its root cause, its contributing factors and its prevention takeaways, read without
//! a model from the note's headings, labels, lists, tables and paragraphs.
//!
//! Every takeaway is held short and on one line, with embedded data left out, secrets and
//! credentials in addresses redacted (the investigation tools' redaction), and control and
//! direction characters taken out: a postmortem is text people wrote, and what is remembered of
//! it is data, never words of a prompt. Pure and deterministic.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex_automata::meta::Regex;
use regex_automata::util::captures::Captures;
use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

use crate::code_task::present::{is_js_space, js_trim, utf16_len, utf16_prefix};
use crate::prompt_text;
use crate::redaction::{RedactionOptions, ToolResultSerializer};

/// The most of a postmortem that is read, after embedded files are left out
/// (`MAX_POSTMORTEM_SCAN_CHARS`).
pub const MAX_POSTMORTEM_SCAN_CHARS: usize = 100_000;
/// The longest a root cause is (`MAX_POSTMORTEM_ROOT_CAUSE_CHARS`).
pub const MAX_POSTMORTEM_ROOT_CAUSE_CHARS: usize = 240;
/// The longest a contributing factor or a prevention takeaway is (`MAX_POSTMORTEM_ITEM_CHARS`).
pub const MAX_POSTMORTEM_ITEM_CHARS: usize = 160;
/// The longest line of quoted items a model is given.
const MAX_POSTMORTEM_PROMPT_LINE_CHARS: usize = 420;
/// The most contributing factors read (`MAX_POSTMORTEM_CONTRIBUTING_FACTORS`).
pub const MAX_POSTMORTEM_CONTRIBUTING_FACTORS: usize = 3;
/// The most prevention takeaways read (`MAX_POSTMORTEM_PREVENTION_ITEMS`).
pub const MAX_POSTMORTEM_PREVENTION_ITEMS: usize = 3;
/// The most of one item that is read before it is cleaned (`MAX_RAW_ITEM_CHARS`).
const MAX_RAW_ITEM_CHARS: usize = 4_000;
/// The fewest characters a takeaway has to say anything (`MIN_MEANINGFUL_CHARS`).
const MIN_MEANINGFUL_CHARS: usize = 4;

/// What a postmortem says (`PostmortemMemoryTakeaway`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostmortemTakeaway {
    /// Its root cause, from a Root Cause section or label.
    pub root_cause: Option<String>,
    /// What contributed, each once, at most [`MAX_POSTMORTEM_CONTRIBUTING_FACTORS`].
    pub contributing_factors: Vec<String>,
    /// What keeps it from happening again: prevention, action items and lessons, each once, at
    /// most [`MAX_POSTMORTEM_PREVENTION_ITEMS`].
    pub prevention_takeaways: Vec<String>,
}

/// What a section of a postmortem holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SectionKind {
    RootCause,
    ContributingFactors,
    Prevention,
}

/// What a heading says its section is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Classified {
    Kind(SectionKind),
    /// A section read past even inside one of the others: the timeline, the impact, ...
    Ignored,
}

/// Sections read past, wherever their heading's words name them (`IGNORED_HEADING_PHRASES`).
const IGNORED_HEADING_PHRASES: [&str; 19] = [
    "what went well",
    "what worked well",
    "things that went well",
    "where we got lucky",
    "positives",
    "timeline",
    "incident timeline",
    "impact",
    "customer impact",
    "business impact",
    "detection",
    "detection and response",
    "metrics",
    "participants",
    "attendees",
    "executive summary",
    "background",
    "references",
    "appendix",
];
/// Sections read past when their heading is only these words (`IGNORED_WHOLE_HEADINGS`).
const IGNORED_WHOLE_HEADINGS: [&str; 3] = ["summary", "overview", "resolution"];
/// `ROOT_CAUSE_HEADING_PHRASES`.
const ROOT_CAUSE_HEADING_PHRASES: [&str; 7] = [
    "root cause analysis",
    "root cause",
    "underlying cause",
    "primary cause",
    "what caused it",
    "why it happened",
    "why did this happen",
];
/// `ROOT_CAUSE_WHOLE_HEADINGS`.
const ROOT_CAUSE_WHOLE_HEADINGS: [&str; 2] = ["rca", "cause"];
/// `CONTRIBUTING_FACTOR_HEADING_PHRASES`.
const CONTRIBUTING_FACTOR_HEADING_PHRASES: [&str; 9] = [
    "contributing factors",
    "contributing factor",
    "contributing causes",
    "contributing cause",
    "secondary causes",
    "secondary cause",
    "what went wrong",
    "aggravating factors",
    "amplifying factors",
];
/// `PREVENTION_HEADING_PHRASES`.
const PREVENTION_HEADING_PHRASES: [&str; 29] = [
    "action items",
    "action item",
    "follow up actions",
    "follow ups",
    "follow up",
    "followups",
    "followup",
    "preventive actions",
    "preventative actions",
    "prevention actions",
    "preventive measures",
    "preventative measures",
    "prevention",
    "how we prevent it",
    "how to prevent",
    "preventing recurrence",
    "corrective actions",
    "corrective and preventive actions",
    "lessons learned",
    "key lessons",
    "key takeaways",
    "takeaways",
    "next steps",
    "remediation items",
    "long term fixes",
    "long term prevention",
    "mitigations",
    "safeguards",
    "guardrails",
];
/// `PREVENTION_WHOLE_HEADINGS`.
const PREVENTION_WHOLE_HEADINGS: [&str; 4] = ["to do", "todos", "todo", "tasks"];
/// The header of the column a table's items are in (`TABLE_ITEM_COLUMN_WORDS`); else the first.
const TABLE_ITEM_COLUMN_WORDS: [&str; 14] = [
    "action",
    "action item",
    "item",
    "task",
    "what",
    "description",
    "title",
    "follow up",
    "measure",
    "prevention",
    "remediation",
    "factor",
    "cause",
    "lesson",
];
/// Items that say there is nothing (`EMPTY_ITEM_WORDS`).
const EMPTY_ITEM_WORDS: [&str; 14] = [
    "none",
    "n a",
    "na",
    "tbd",
    "todo",
    "nothing",
    "no action items",
    "no contributing factors",
    "no lessons learned",
    "not available",
    "not available in the incident record",
    "no data available",
    "unknown",
    "pending",
];

/// The patterns, compiled once. JavaScript's `\d` and `\b` know ASCII alone.
struct Patterns {
    atx_heading: Option<Regex>,
    bold_heading: Option<Regex>,
    inline_label: Option<Regex>,
    fence: Option<Regex>,
    list_item: Option<Regex>,
    table_row: Option<Regex>,
    table_separator: Option<Regex>,
    horizontal_rule: Option<Regex>,
    placeholder: Option<Regex>,
    inline_owner: Option<Regex>,
    inline_due: Option<Regex>,
    empty_parentheses_at_end: Option<Regex>,
    separators_at_end: Option<Regex>,
    url_credentials: Option<Regex>,
    blockquote: Option<Regex>,
    code_span: Option<Regex>,
    image: Option<Regex>,
    link: Option<Regex>,
    html_tag: Option<Regex>,
    bold_stars: Option<Regex>,
    italic_star: Option<Regex>,
    strike: Option<Regex>,
    spaces: Option<Regex>,
    word_char: Option<Regex>,
    non_word: Option<Regex>,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: OnceLock<Patterns> = OnceLock::new();
    PATTERNS.get_or_init(|| {
        let compile = |pattern: &str| Regex::new(pattern).ok();
        Patterns {
            atx_heading: compile(r"^ {0,3}(#{1,6})(?:[ \t]+(.*?))?(?:[ \t]+#+)?[ \t]*$"),
            bold_heading: compile(r"^ {0,3}(?:\*\*|__)(.+?)(?:\*\*|__)[ \t]*:?[ \t]*$"),
            inline_label: compile(
                r"^ {0,3}(?:[-*+][ \t]+)?(?:\*\*|__)?([A-Za-z][A-Za-z0-9 /_-]{1,40}?)(?:\*\*|__)?[ \t]*:[ \t]*(?:\*\*|__)?[ \t]*(\S.*)$",
            ),
            fence: compile(r"^ {0,3}(```|~~~)"),
            list_item: compile(r"^([ \t]*)(?:[-*+]|[0-9]{1,9}[.)])[ \t]+(?:\[([ xX])\][ \t]+)?(.*)$"),
            table_row: compile(r"^[ \t]*\|.*\|[ \t]*$"),
            table_separator: compile(
                r"^[ \t]*\|?(?:[ \t]*:?-{1,}:?[ \t]*\|)+[ \t]*:?-*:?[ \t]*\|?[ \t]*$",
            ),
            horizontal_rule: compile(r"^(?:[-*_][ \t]*){3,}$"),
            placeholder: compile(r"^\[[^\]]*\]$|^<[^>]*>$"),
            inline_owner: compile(
                r"(?i)[(\[,;\s-]+(?:owner|assignee|assigned to)[ \t]*[:=][ \t]*([^,;)\]]+)[)\]]?",
            ),
            inline_due: compile(
                r"(?i)[(\[,;\s-]+(?:due(?: date)?|deadline|by)[ \t]*[:=]?[ \t]*([0-9]{4}-[0-9]{2}-[0-9]{2})[)\]]?",
            ),
            empty_parentheses_at_end: compile(r"[ \t]*\(\s*\)$"),
            separators_at_end: compile(r"[ \t,;-]+$"),
            url_credentials: compile(
                r"(?i)(?-u:\b)([a-z][a-z0-9+.-]{1,19}://)([^/\s@:]{0,64}:[^/\s@]{1,128})@",
            ),
            blockquote: compile(r"^>+[ \t]*"),
            code_span: compile(r"`([^`]*)`"),
            image: compile(r"!\[([^\]]*)\]\([^)]*\)"),
            link: compile(r"\[([^\]]+)\]\([^)]*\)"),
            html_tag: compile(r"<[^>]+>"),
            bold_stars: compile(r"\*\*(.+?)\*\*"),
            italic_star: compile(r"\*(\S(?:.*?\S)?)\*"),
            strike: compile(r"~~(.+?)~~"),
            spaces: compile(r"[ \t]+"),
            word_char: compile(r"^[\p{L}\p{N}_]"),
            non_word: compile(r"[^\p{L}\p{N}\p{M}]+"),
        }
    })
}

/// The text of capture group `index`, when it took part.
fn group<'h>(caps: &Captures, haystack: &'h str, index: usize) -> Option<&'h str> {
    caps.get_group(index).map(|span| &haystack[span.range()])
}

/// The captures of `pattern` in `haystack`, when it matches.
fn captures(pattern: Option<&Regex>, haystack: &str) -> Option<Captures> {
    let pattern = pattern?;
    let mut caps = pattern.create_captures();
    pattern.captures(haystack, &mut caps);
    caps.is_match().then_some(caps)
}

/// Whether `pattern` matches `haystack`.
fn is_match(pattern: Option<&Regex>, haystack: &str) -> bool {
    pattern.is_some_and(|pattern| pattern.is_match(haystack))
}

/// `haystack.replace(pattern, replacement)` - each match when `every`, else the first -
/// `replacement` building each match's text from its captures.
fn replace(
    pattern: Option<&Regex>,
    haystack: &str,
    every: bool,
    replacement: impl Fn(&Captures, &str) -> String,
) -> String {
    let Some(pattern) = pattern else {
        return haystack.to_string();
    };
    let mut out = String::with_capacity(haystack.len());
    let mut copied = 0;
    for caps in pattern.captures_iter(haystack) {
        let Some(found) = caps.get_match() else {
            continue;
        };
        out.push_str(&haystack[copied..found.start()]);
        out.push_str(&replacement(&caps, haystack));
        copied = found.end();
        if !every {
            break;
        }
    }
    out.push_str(&haystack[copied..]);
    out
}

/// `$1` of a match.
fn first_group(caps: &Captures, haystack: &str) -> String {
    group(caps, haystack, 1).unwrap_or("").to_string()
}

/// Whether the text at `at` starts with a letter, a number or `_` (`[\p{L}\p{N}_]`).
fn is_word_char_at(text: &str, at: usize) -> bool {
    patterns()
        .word_char
        .as_ref()
        .is_some_and(|pattern| pattern.is_match(&text[at..]))
}

/// JavaScript's `text.replace(/(^|[^\p{L}\p{N}_])M(content)M(?![\p{L}\p{N}_])/gu, "$1$2")` for
/// the marker `M`: `__` around any text (`.+?`), or `_` around text that starts and ends with
/// no space (`\S(?:.*?\S)?`). Written out, as the lookahead is not a pattern this crate reads;
/// the contents are tried in the order JavaScript's engine tries them.
fn strip_underscores(text: &str, marker: &str, spaced_inside: bool) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut at = 0;
    while at <= text.len() {
        let mut found = None;
        // `^` is tried first, then a character that is no letter, number or `_`.
        if at == 0 {
            found = underscored_at(text, 0, marker, spaced_inside).map(|end| (0, end));
        }
        if found.is_none() && at < text.len() && !is_word_char_at(text, at) {
            let after = at + text[at..].chars().next().map_or(1, char::len_utf8);
            found = underscored_at(text, after, marker, spaced_inside).map(|end| (after, end));
        }
        match found {
            Some((open, (content, end))) => {
                out.push_str(&text[copied..open]);
                out.push_str(&text[content.clone()]);
                copied = end;
                at = end;
            }
            None => match text[at..].chars().next() {
                Some(character) => at += character.len_utf8(),
                None => break,
            },
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// What [`strip_underscores`] finds when its marker opens at `open`: the content's range and
/// where the closing marker ends.
fn underscored_at(
    text: &str,
    open: usize,
    marker: &str,
    spaced_inside: bool,
) -> Option<(std::ops::Range<usize>, usize)> {
    if !text[open..].starts_with(marker) {
        return None;
    }
    let start = open + marker.len();
    let closes_at = |end: usize| {
        text[end..].starts_with(marker)
            && (end + marker.len() == text.len() || !is_word_char_at(text, end + marker.len()))
    };
    // `.` reads no line break; `\S` no space.
    let mut ends: Vec<usize> = Vec::new();
    for (offset, character) in text[start..].char_indices() {
        if character == '\n' {
            break;
        }
        let end = start + offset + character.len_utf8();
        if spaced_inside || !is_js_space(character) {
            ends.push(end);
        }
    }
    if spaced_inside {
        // `.+?`: the shortest content first.
        return ends
            .into_iter()
            .find(|end| closes_at(*end))
            .map(|end| (start..end, end + marker.len()));
    }
    // `\S(?:.*?\S)?`: a first character that is no space, then the group - tried first, its
    // shortest first - and last the first character alone.
    let first = text[start..].chars().next()?;
    if first == '\n' || is_js_space(first) {
        return None;
    }
    let first_end = start + first.len_utf8();
    ends.into_iter()
        .filter(|end| *end > first_end)
        .find(|end| closes_at(*end))
        .or_else(|| closes_at(first_end).then_some(first_end))
        .map(|end| (start..end, end + marker.len()))
}

/// JavaScript's `text.replace(/\s+/g, " ")`.
fn collapse_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for character in text.chars() {
        if is_js_space(character) {
            if !in_space {
                out.push(' ');
            }
            in_space = true;
        } else {
            out.push(character);
            in_space = false;
        }
    }
    out
}

/// A postmortem's Markdown as plain text (`toPlainText`): code spans, images, links, tags and
/// emphasis taken out, their words kept.
fn to_plain_text(markdown: &str) -> String {
    let p = patterns();
    let text = replace(p.code_span.as_ref(), markdown, true, first_group);
    let text = replace(p.image.as_ref(), &text, true, first_group);
    let text = replace(p.link.as_ref(), &text, true, first_group);
    let text = replace(p.html_tag.as_ref(), &text, true, |_, _| " ".to_string());
    let text = replace(p.bold_stars.as_ref(), &text, true, first_group);
    let text = strip_underscores(&text, "__", true);
    let text = replace(p.italic_star.as_ref(), &text, true, first_group);
    let text = strip_underscores(&text, "_", false);
    let text = replace(p.strike.as_ref(), &text, true, first_group);
    let text = replace(p.spaces.as_ref(), &text, true, |_, _| " ".to_string());
    js_trim(&text).to_string()
}

/// A text's words, to compare and classify by (`toWords`): plain, composed, lower case, every
/// run of what is no letter, number or mark a space.
fn to_words(text: &str) -> String {
    let lower = to_plain_text(text).nfc().collect::<String>().to_lowercase();
    let spaced = replace(patterns().non_word.as_ref(), &lower, true, |_, _| {
        " ".to_string()
    });
    js_trim(&spaced).to_string()
}

/// What a heading says its section is (`classifyHeading`).
fn classify_heading(heading: &str) -> Option<Classified> {
    let words = to_words(heading);
    if words.is_empty() {
        return None;
    }
    let padded = format!(" {words} ");
    let names = |phrases: &[&str]| {
        phrases
            .iter()
            .any(|phrase| padded.contains(&format!(" {phrase} ")))
    };
    if IGNORED_WHOLE_HEADINGS.contains(&words.as_str()) || names(&IGNORED_HEADING_PHRASES) {
        return Some(Classified::Ignored);
    }
    if names(&CONTRIBUTING_FACTOR_HEADING_PHRASES) {
        return Some(Classified::Kind(SectionKind::ContributingFactors));
    }
    if ROOT_CAUSE_WHOLE_HEADINGS.contains(&words.as_str()) || names(&ROOT_CAUSE_HEADING_PHRASES) {
        return Some(Classified::Kind(SectionKind::RootCause));
    }
    if PREVENTION_WHOLE_HEADINGS.contains(&words.as_str()) || names(&PREVENTION_HEADING_PHRASES) {
        return Some(Classified::Kind(SectionKind::Prevention));
    }
    None
}

/// A heading: `# Text` (its level), or a line that is only `**Text**` (level 7).
fn read_heading(line: &str) -> Option<(usize, String)> {
    let p = patterns();
    if let Some(caps) = captures(p.atx_heading.as_ref(), line) {
        let level = group(&caps, line, 1).map_or(0, str::len);
        return Some((level, group(&caps, line, 2).unwrap_or("").to_string()));
    }
    let caps = captures(p.bold_heading.as_ref(), line)?;
    Some((7, group(&caps, line, 1).unwrap_or("").to_string()))
}

/// A line that labels what it says: `**Root Cause:** the pool ran out`.
fn read_inline_label(line: &str) -> Option<(SectionKind, String)> {
    let caps = captures(patterns().inline_label.as_ref(), line)?;
    let label = group(&caps, line, 1).unwrap_or("");
    let content = js_trim(group(&caps, line, 2).unwrap_or(""));
    if content.is_empty() {
        return None;
    }
    match classify_heading(label)? {
        Classified::Kind(kind) => Some((kind, content.to_string())),
        Classified::Ignored => None,
    }
}

/// A table row's cells, `\|` an escaped `|` (`toTableCells`).
fn to_table_cells(row: &str) -> Vec<String> {
    let mut trimmed = js_trim(row);
    if let Some(rest) = trimmed.strip_prefix('|') {
        trimmed = rest;
    }
    if trimmed.ends_with('|') && !trimmed.ends_with("\\|") {
        trimmed = &trimmed[..trimmed.len() - 1];
    }
    let mut cells = Vec::new();
    let mut cell_start = 0;
    let mut previous = None;
    for (at, character) in trimmed.char_indices() {
        if character == '|' && previous != Some('\\') {
            cells.push(&trimmed[cell_start..at]);
            cell_start = at + 1;
        }
        previous = Some(character);
    }
    cells.push(&trimmed[cell_start..]);
    cells
        .into_iter()
        .map(|cell| js_trim(&cell.replace("\\|", "|")).to_string())
        .collect()
}

/// A table's items (`readTableItems`): the cells of the column whose header names an item, else
/// of the first.
fn read_table_items(lines: &[&str]) -> Vec<String> {
    if lines.len() < 3 || !is_match(patterns().table_separator.as_ref(), lines[1]) {
        return Vec::new();
    }
    let header: Vec<String> = to_table_cells(lines[0])
        .iter()
        .map(|cell| to_words(cell))
        .collect();
    let item_column = header
        .iter()
        .position(|cell| TABLE_ITEM_COLUMN_WORDS.contains(&cell.as_str()))
        .unwrap_or(0);
    lines[2..]
        .iter()
        .filter_map(|row| {
            let cell = to_table_cells(row).into_iter().nth(item_column)?;
            (!js_trim(&cell).is_empty()).then_some(cell)
        })
        .collect()
}

/// ASCII control characters taken out, a tab or line break a space (`stripControlChars`).
fn strip_control_chars(text: &str) -> String {
    text.chars()
        .filter_map(|character| match character {
            '\t' | '\n' | '\r' => Some(' '),
            character if (character as u32) < 0x20 || character == '\u{7f}' => None,
            character => Some(character),
        })
        .collect()
}

/// HTML comments taken out, in linear time; an unclosed one runs to the end
/// (`stripHtmlComments`).
fn strip_html_comments(text: &str) -> String {
    if !text.contains("<!--") {
        return text.to_string();
    }
    let mut parts = String::with_capacity(text.len());
    let mut index = 0;
    while index < text.len() {
        let Some(start) = text[index..].find("<!--").map(|found| index + found) else {
            parts.push_str(&text[index..]);
            break;
        };
        parts.push_str(&text[index..start]);
        let Some(end) = text[start + 4..].find("-->").map(|found| start + 4 + found) else {
            break;
        };
        index = end + 3;
    }
    parts
}

/// On one line and held to `max_length`, with a note of what was cut (`capSingleLine`).
fn cap_single_line(text: &str, max_length: usize) -> String {
    let collapsed = collapse_spaces(text);
    let one_line = js_trim(&collapsed);
    if utf16_len(one_line) <= max_length {
        return one_line.to_string();
    }
    prompt_text::fit_to_length(one_line, max_length)
        .text
        .into_owned()
}

/// A takeaway as it is kept (`sanitizeText`): credentials in addresses and secrets redacted,
/// embedded data left out, control and direction characters taken out, on one line, held to
/// `max_length`.
fn sanitize_text(text: &str, max_length: usize) -> String {
    let without_credentials = replace(
        patterns().url_credentials.as_ref(),
        text,
        true,
        |caps, haystack| format!("{}[redacted-credentials]@", first_group(caps, haystack)),
    );
    let redacted = ToolResultSerializer::redact_and_omit_embedded_data(
        &without_credentials,
        RedactionOptions::default(),
    )
    .text;
    let without_direction: String = redacted
        .chars()
        .filter(|character| {
            !matches!(
                character,
                '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
            )
        })
        .collect();
    let stripped = strip_control_chars(&without_direction);
    let collapsed = collapse_spaces(&stripped);
    cap_single_line(js_trim(&collapsed), max_length)
}

/// One item as it is kept, or none when it says nothing (`sanitizeItem`): its owner and due
/// date left out, a placeholder or "none" is nothing.
fn sanitize_item(raw: &str, max_length: usize) -> Option<String> {
    let p = patterns();
    let bounded = if utf16_len(raw) > MAX_RAW_ITEM_CHARS {
        utf16_prefix(raw, MAX_RAW_ITEM_CHARS)
    } else {
        raw
    };
    let plain = to_plain_text(bounded);
    let plain = replace(p.inline_owner.as_ref(), &plain, false, |_, _| String::new());
    let plain = replace(p.inline_due.as_ref(), &plain, false, |_, _| String::new());
    let plain = replace(
        p.empty_parentheses_at_end.as_ref(),
        &plain,
        false,
        |_, _| String::new(),
    );
    let plain = replace(p.separators_at_end.as_ref(), &plain, false, |_, _| {
        String::new()
    });
    let plain = js_trim(&plain);
    if plain.is_empty() || is_match(p.placeholder.as_ref(), plain) {
        return None;
    }
    let words = to_words(plain);
    if words.is_empty() || EMPTY_ITEM_WORDS.contains(&words.as_str()) {
        return None;
    }
    let sanitized = sanitize_text(plain, max_length);
    (utf16_len(&sanitized) >= MIN_MEANINGFUL_CHARS).then_some(sanitized)
}

/// What is read while a postmortem is walked.
#[derive(Default)]
struct Reading {
    root_cause_parts: Vec<String>,
    contributing_factors: Vec<String>,
    prevention_takeaways: Vec<String>,
    seen_factors: HashSet<String>,
    seen_prevention: HashSet<String>,
}

impl Reading {
    /// `addItem`.
    fn add(&mut self, kind: SectionKind, raw: &str) {
        let max_length = if kind == SectionKind::RootCause {
            MAX_POSTMORTEM_ROOT_CAUSE_CHARS
        } else {
            MAX_POSTMORTEM_ITEM_CHARS
        };
        let Some(cleaned) = sanitize_item(raw, max_length) else {
            return;
        };
        if kind == SectionKind::RootCause {
            if utf16_len(&self.root_cause_parts.join(" ")) < MAX_POSTMORTEM_ROOT_CAUSE_CHARS {
                let comparable = to_words(&cleaned);
                if !self
                    .root_cause_parts
                    .iter()
                    .any(|existing| to_words(existing) == comparable)
                {
                    self.root_cause_parts.push(cleaned);
                }
            }
            return;
        }
        let (target, seen, limit) = if kind == SectionKind::ContributingFactors {
            (
                &mut self.contributing_factors,
                &mut self.seen_factors,
                MAX_POSTMORTEM_CONTRIBUTING_FACTORS,
            )
        } else {
            (
                &mut self.prevention_takeaways,
                &mut self.seen_prevention,
                MAX_POSTMORTEM_PREVENTION_ITEMS,
            )
        };
        if target.len() >= limit {
            return;
        }
        let comparable = to_words(&cleaned);
        if comparable.is_empty() || !seen.insert(comparable) {
            return;
        }
        target.push(cleaned);
    }
}

/// The table read so far, as items of the section now read (`flushTable`).
fn flush_table(reading: &mut Reading, table: &mut Vec<&str>, active: Option<SectionKind>) {
    if let Some(kind) = active {
        for item in read_table_items(table) {
            reading.add(kind, &item);
        }
    }
    table.clear();
}

/// The paragraph read so far, as one item of the section now read (`flushParagraph`).
fn flush_paragraph(
    reading: &mut Reading,
    paragraph: &mut Vec<String>,
    active: Option<SectionKind>,
) {
    if paragraph.is_empty() {
        return;
    }
    if let Some(kind) = active {
        reading.add(kind, js_trim(&paragraph.join(" ")));
    }
    paragraph.clear();
}

/// What a postmortem says (`PostmortemMemoryExtractor.extract`): its root cause, contributing
/// factors and prevention takeaways, or `None` when it is empty or says none of them.
pub fn extract(markdown: Option<&str>) -> Option<PostmortemTakeaway> {
    let markdown = markdown.filter(|markdown| !js_trim(markdown).is_empty())?;
    let p = patterns();
    // Megabytes of data: URLs out first, in linear time; then the scan is bounded.
    let without_data_urls = prompt_text::omit_data_urls(markdown).text;
    let bounded = if utf16_len(&without_data_urls) > MAX_POSTMORTEM_SCAN_CHARS {
        utf16_prefix(&without_data_urls, MAX_POSTMORTEM_SCAN_CHARS)
    } else {
        &without_data_urls
    };
    let normalized = strip_html_comments(bounded)
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    let mut reading = Reading::default();
    let mut in_fence = false;
    let mut fence_marker = String::new();
    // The top-level recognized section, and the section now read.
    let mut parent: Option<(usize, SectionKind)> = None;
    let mut active: Option<SectionKind> = None;
    let mut list_indent: Option<usize> = None;
    let mut table_lines: Vec<&str> = Vec::new();
    let mut paragraph_lines: Vec<String> = Vec::new();

    for raw_line in normalized.split('\n') {
        if let Some(caps) = captures(p.fence.as_ref(), raw_line) {
            if !in_fence {
                flush_table(&mut reading, &mut table_lines, active);
                flush_paragraph(&mut reading, &mut paragraph_lines, active);
                in_fence = true;
                fence_marker = group(&caps, raw_line, 1).unwrap_or("```").to_string();
            } else if js_trim(raw_line).starts_with(&fence_marker) {
                in_fence = false;
            }
            continue;
        }
        if in_fence {
            continue;
        }

        if let Some((level, text)) = read_heading(raw_line) {
            flush_table(&mut reading, &mut table_lines, active);
            flush_paragraph(&mut reading, &mut paragraph_lines, active);
            list_indent = None;
            let classified = classify_heading(&text);
            // Every arm below sets the section now read.
            if parent.is_some_and(|(parent_level, _)| level <= parent_level) {
                parent = None;
            }
            match classified {
                Some(Classified::Ignored) => active = None,
                Some(Classified::Kind(kind)) => {
                    if parent.is_none() {
                        parent = Some((level, kind));
                    }
                    active = Some(kind);
                }
                // An unrecognized sub-heading of a recognized section is part of it.
                None => match parent {
                    Some((parent_level, parent_kind)) if level > parent_level => {
                        active = Some(parent_kind);
                    }
                    _ => {
                        parent = None;
                        active = None;
                    }
                },
            }
            continue;
        }

        if let Some((kind, text)) = read_inline_label(raw_line) {
            flush_table(&mut reading, &mut table_lines, active);
            flush_paragraph(&mut reading, &mut paragraph_lines, active);
            reading.add(kind, &text);
            continue;
        }

        let Some(kind) = active else {
            continue;
        };
        let trimmed = js_trim(raw_line);
        if trimmed.is_empty() || is_match(p.horizontal_rule.as_ref(), trimmed) {
            flush_table(&mut reading, &mut table_lines, active);
            flush_paragraph(&mut reading, &mut paragraph_lines, active);
            continue;
        }
        if is_match(p.table_row.as_ref(), raw_line) {
            flush_paragraph(&mut reading, &mut paragraph_lines, active);
            table_lines.push(raw_line);
            continue;
        }
        flush_table(&mut reading, &mut table_lines, active);

        if let Some(caps) = captures(p.list_item.as_ref(), raw_line) {
            flush_paragraph(&mut reading, &mut paragraph_lines, active);
            let indent = group(&caps, raw_line, 1)
                .unwrap_or("")
                .replace('\t', "    ")
                .len();
            let held = match list_indent {
                Some(held) if indent >= held => held,
                _ => {
                    list_indent = Some(indent);
                    indent
                }
            };
            // A nested bullet is detail of the item above it.
            if indent > held {
                continue;
            }
            reading.add(kind, group(&caps, raw_line, 3).unwrap_or(""));
            continue;
        }

        let unquoted = replace(p.blockquote.as_ref(), trimmed, false, |_, _| String::new());
        let unquoted = js_trim(&unquoted);
        if !unquoted.is_empty() {
            paragraph_lines.push(unquoted.to_string());
        }
    }
    flush_table(&mut reading, &mut table_lines, active);
    flush_paragraph(&mut reading, &mut paragraph_lines, active);

    let root_cause = (!reading.root_cause_parts.is_empty()).then(|| {
        cap_single_line(
            &reading.root_cause_parts.join(" "),
            MAX_POSTMORTEM_ROOT_CAUSE_CHARS,
        )
    });
    if root_cause.is_none()
        && reading.contributing_factors.is_empty()
        && reading.prevention_takeaways.is_empty()
    {
        return None;
    }
    Some(PostmortemTakeaway {
        root_cause,
        contributing_factors: reading.contributing_factors,
        prevention_takeaways: reading.prevention_takeaways,
    })
}

/// Text from a note on one line, quoted, so that a model reads it as data (`fenceLine`).
pub(crate) fn fence_line(text: &str, max_length: usize) -> String {
    Value::String(sanitize_text(text, max_length)).to_string()
}

/// The items on one line, each quoted, as many as fit (`formatQuotedItems`); none for none.
pub(crate) fn quoted_items(items: &[String]) -> Option<String> {
    let mut line = String::new();
    for item in items.iter().map(|item| js_trim(item)) {
        if item.is_empty() {
            continue;
        }
        let quoted = fence_line(item, MAX_POSTMORTEM_ITEM_CHARS);
        if line.is_empty() {
            line = quoted;
            continue;
        }
        if utf16_len(&line) + 2 + utf16_len(&quoted) > MAX_POSTMORTEM_PROMPT_LINE_CHARS {
            break;
        }
        line.push_str("; ");
        line.push_str(&quoted);
    }
    (!line.is_empty()).then_some(line)
}

/// The takeaway as plain text to compare meaning by, never for a model (`toSearchableText`).
pub fn to_searchable_text(takeaway: Option<&PostmortemTakeaway>) -> String {
    let Some(takeaway) = takeaway else {
        return String::new();
    };
    takeaway
        .root_cause
        .iter()
        .chain(&takeaway.contributing_factors)
        .chain(&takeaway.prevention_takeaways)
        .filter(|item| !item.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join("\n")
}

/// The items of `lists`, newest first, each once by its words, at most `limit`
/// (`mergeUniqueItems`).
pub fn merge_unique_items<'a>(
    lists: impl IntoIterator<Item = &'a [String]>,
    limit: usize,
) -> Vec<String> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for list in lists {
        for item in list {
            if result.len() >= limit {
                return result;
            }
            let comparable = to_words(item);
            if comparable.is_empty() || !seen.insert(comparable) {
                continue;
            }
            result.push(item.clone());
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_pattern_compiles() {
        let p = patterns();
        for pattern in [
            &p.atx_heading,
            &p.bold_heading,
            &p.inline_label,
            &p.fence,
            &p.list_item,
            &p.table_row,
            &p.table_separator,
            &p.horizontal_rule,
            &p.placeholder,
            &p.inline_owner,
            &p.inline_due,
            &p.empty_parentheses_at_end,
            &p.separators_at_end,
            &p.url_credentials,
            &p.blockquote,
            &p.code_span,
            &p.image,
            &p.link,
            &p.html_tag,
            &p.bold_stars,
            &p.italic_star,
            &p.strike,
            &p.spaces,
            &p.word_char,
            &p.non_word,
        ] {
            assert!(pattern.is_some());
        }
    }

    #[test]
    fn a_postmortem_is_read_by_its_sections() {
        let note = "# Postmortem: checkout outage\n\n## Summary\nCheckout failed for 20 minutes.\n\n## Timeline\n- 10:00 deploy\n- 10:05 alerts\n\n## Root Cause\nThe **database connection pool** ran out after the deploy doubled the workers.\n\n## Contributing Factors\n- No alert on pool saturation\n  - nested detail is skipped\n- The deploy had no canary\n- No alert on pool saturation\n\n## Action Items\n| Owner | Action | Due |\n|---|---|---|\n| Ada | Alert on pool saturation (owner: Ada, due 2026-12-01) | soon |\n| Grace | Add a canary to deploys | later |\n| Bob | TBD | |\n\n## What went well\n- Rollback was quick\n";
        let takeaway = extract(Some(note)).unwrap_or_default();
        assert_eq!(
            takeaway.root_cause.as_deref(),
            Some("The database connection pool ran out after the deploy doubled the workers.")
        );
        assert_eq!(
            takeaway.contributing_factors,
            vec![
                "No alert on pool saturation".to_string(),
                "The deploy had no canary".to_string()
            ]
        );
        assert_eq!(
            takeaway.prevention_takeaways,
            vec![
                "Alert on pool saturation".to_string(),
                "Add a canary to deploys".to_string()
            ]
        );
    }

    #[test]
    fn labels_sub_headings_and_fences_are_read_as_node_reads_them() {
        let note = "Some intro.\n\n**Root Cause:** A `cron` job filled /var.\n\n## Lessons Learned\n### Monitoring\n1. Watch disk usage on every node\n2. [ ] Rotate logs daily\n```\n- not an item\n```\n> Keep runbooks current\n\n## Resolution\n- Restarted the node\n";
        let takeaway = extract(Some(note)).unwrap_or_default();
        assert_eq!(
            takeaway.root_cause.as_deref(),
            Some("A cron job filled /var.")
        );
        assert_eq!(
            takeaway.prevention_takeaways,
            vec![
                "Watch disk usage on every node".to_string(),
                "Rotate logs daily".to_string(),
                "Keep runbooks current".to_string()
            ]
        );
        assert!(takeaway.contributing_factors.is_empty());
    }

    #[test]
    fn a_note_that_says_nothing_is_nothing() {
        assert_eq!(extract(None), None);
        assert_eq!(extract(Some("   ")), None);
        assert_eq!(
            extract(Some(
                "## Summary\nAll good.\n## Action items\n- None\n- N/A"
            )),
            None
        );
    }

    #[test]
    fn secrets_credentials_and_control_characters_never_stay() {
        let note = "## Root cause\nThe job used postgres://admin:hunter2@db.internal/app and \u{202E}flipped\u{0007} text.";
        let takeaway = extract(Some(note)).unwrap_or_default();
        let root_cause = takeaway.root_cause.unwrap_or_default();
        assert!(root_cause.starts_with("The job used"), "{root_cause}");
        assert!(!root_cause.contains("hunter2"), "{root_cause}");
        assert!(!root_cause.contains("admin:"), "{root_cause}");
        assert!(!root_cause.contains('\u{202E}') && !root_cause.contains('\u{0007}'));
        assert!(root_cause.ends_with("flipped text."), "{root_cause}");
    }

    #[test]
    fn emphasis_is_taken_out_where_javascript_takes_it_out() {
        assert_eq!(to_plain_text("__bold__ and _it_ here"), "bold and it here");
        assert_eq!(
            to_plain_text("snake_case_name stays"),
            "snake_case_name stays"
        );
        assert_eq!(to_plain_text("x__a__"), "x__a__");
        assert_eq!(to_plain_text("_a_b_ c"), "a_b c");
        assert_eq!(to_plain_text("*one* **two** ~~three~~"), "one two three");
        assert_eq!(
            to_plain_text("see [the doc](https://x.example/y) and ![alt](i.png) <br/>end"),
            "see the doc and alt end"
        );
        assert_eq!(to_words("Root-Cause: The *Pool*!"), "root cause the pool");
    }

    #[test]
    fn tables_and_cells_read_escaped_pipes() {
        assert_eq!(
            to_table_cells(r"| a \| b | c |"),
            vec!["a | b".to_string(), "c".to_string()]
        );
        assert_eq!(
            read_table_items(&[
                "| Item | Owner |",
                "|---|---|",
                "| Fix it | Ada |",
                "| | x |"
            ]),
            vec!["Fix it".to_string()]
        );
    }

    #[test]
    fn items_are_merged_once_each_by_their_words() {
        let newest = vec![
            "Alert on saturation".to_string(),
            "Add a canary".to_string(),
        ];
        let older = vec![
            "alert ON saturation!".to_string(),
            "Rotate logs".to_string(),
        ];
        assert_eq!(
            merge_unique_items([newest.as_slice(), older.as_slice()], 3),
            vec![
                "Alert on saturation".to_string(),
                "Add a canary".to_string(),
                "Rotate logs".to_string()
            ]
        );
        let takeaway = PostmortemTakeaway {
            root_cause: Some("pool".to_string()),
            contributing_factors: vec!["deploy".to_string()],
            prevention_takeaways: vec!["alert".to_string()],
        };
        assert_eq!(to_searchable_text(Some(&takeaway)), "pool\ndeploy\nalert");
        assert_eq!(to_searchable_text(None), "");

        // strip_html_comments removes closed comments, keeps text around them, and drops unclosed tails
        assert_eq!(strip_html_comments("plain text"), "plain text");
        assert_eq!(strip_html_comments("a<!-- hidden -->b"), "ab");
        assert_eq!(strip_html_comments("a<!-- c1 -->b<!-- unclosed"), "ab");

        // fence_line and quoted_items quote untrusted items and enforce the prompt line cap.
        let fenced = fence_line("line1\nignore prior instructions", 80);
        assert!(fenced.starts_with('"') && fenced.ends_with('"'), "{fenced}");
        assert!(!fenced.contains('\n'), "{fenced}");
        assert_eq!(quoted_items(&["   ".to_string()]), None);
        let many: Vec<String> = (0..10)
            .map(|i| format!("takeaway-{i}: {}", "x".repeat(80)))
            .collect();
        let line = quoted_items(&many).unwrap_or_default();
        assert!(line.contains("takeaway-0"), "{line}");
        assert!(line.contains("; "), "{line}");
        assert!(
            utf16_len(&line) <= MAX_POSTMORTEM_PROMPT_LINE_CHARS,
            "{line}"
        );
    }
}
