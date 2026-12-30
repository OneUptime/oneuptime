//! The one or two plain sentences at the top of a report's card, in the language they are
//! written in (`InvestigationTldr.sanitizeTldr`).

use super::languages::{translated_term, Term};

/// The shortest text that says something, as [`read_length`] counts it (`MIN_TLDR_CHARS`).
const MIN_SUMMARY_LENGTH: usize = 20;

/// The most characters a summary may hold (`MAX_TLDR_CHARS`).
const MAX_SUMMARY_CHARS: usize = 320;

/// What stands between "Summary" and the text it heads on one line.
const SEPARATORS: [char; 5] = [':', '：', '-', '–', '—'];

/// The longest text that may be a label before a separator.
const MAX_LABEL_CHARS: usize = 60;

/// A text a model wrote as the plain text a card shows: without the word "Summary" in front, in
/// any language, without marks of Markdown, on one line, cut at a word's end where it is longer
/// than [`MAX_SUMMARY_CHARS`]. `None` when what is left is too short to say anything.
pub(crate) fn flatten_summary(text: &str) -> Option<String> {
    let mut items = 0;
    let lines: Vec<&str> = without_label_lines(text)
        .lines()
        .map(|line| without_block_marks(line, &mut items))
        .collect();
    let words = without_underscores(&links_as_text(&lines.join("\n")))
        .replace("~~", "")
        .replace(['*', '`'], "");
    let words = words.split_whitespace().collect::<Vec<_>>().join(" ");

    let mut summary = words.as_str();
    while let Some(rest) = after_label(summary) {
        summary = rest;
    }
    if read_length(summary) < MIN_SUMMARY_LENGTH {
        return None;
    }
    if summary.chars().nth(MAX_SUMMARY_CHARS).is_none() {
        return Some(summary.to_string());
    }
    let cut = cut_short(summary);
    (read_length(&cut) >= MIN_SUMMARY_LENGTH).then(|| format!("{cut}\u{2026}"))
}

/// A text without the lines it opens with that only say "Summary", such as a heading.
fn without_label_lines(text: &str) -> &str {
    let mut rest = text.trim_start();
    while !rest.is_empty() {
        let (line, below) = rest.split_once('\n').unwrap_or((rest, ""));
        if !is_summary_label(label_of(line)) {
            break;
        }
        rest = below.trim_start();
    }
    rest
}

/// The words of a line without the marks and the colon around them: "## **摘要：**" is "摘要".
fn label_of(line: &str) -> &str {
    let is_mark = |c: char| c.is_whitespace() || matches!(c, '*' | '_' | ':' | '：');
    let text = line.trim_start().trim_start_matches('#').trim_start();
    text.strip_prefix(['>', '-', '+', '*'])
        .filter(|rest| rest.starts_with(char::is_whitespace))
        .unwrap_or(text)
        .trim_start_matches(is_mark)
        .trim_end_matches(|c| is_mark(c) || c == '#')
}

/// What follows "Summary:" when a text opens with it: only what stands before the first
/// separator may be the word.
fn after_label(text: &str) -> Option<&str> {
    let (at, separator) = text
        .char_indices()
        .take(MAX_LABEL_CHARS)
        .find(|(_, c)| SEPARATORS.contains(c))?;
    is_summary_label(text[..at].trim()).then(|| text[at + separator.len_utf8()..].trim_start())
}

fn is_summary_label(label: &str) -> bool {
    [
        "summary", "tldr", "tl;dr", "tl,dr", "tl dr", "tl; dr", "tl, dr",
    ]
    .iter()
    .any(|word| label.eq_ignore_ascii_case(word))
        || translated_term(label) == Some(Term::Summary)
}

/// A line without the marks it opens with, however many: a heading's, a quote's, a bullet's and an
/// item's number. A number counts only as the next of a list: "14. September" is a date.
fn without_block_marks<'a>(line: &'a str, items: &mut u64) -> &'a str {
    let mut rest = line.trim_start();
    loop {
        let hashes = rest.bytes().take_while(|byte| *byte == b'#').count();
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let is_next = rest[..digits].parse() == Ok(*items + 1);
        let marks = if hashes > 0 {
            hashes
        } else if rest.starts_with(['>', '-', '+', '*'])
            || (is_next && rest[digits..].starts_with(['.', ')']))
        {
            digits + 1
        } else {
            return rest;
        };
        let text = &rest[marks..];
        if !text.is_empty() && !text.starts_with(char::is_whitespace) {
            return rest;
        }
        if digits > 0 {
            *items += 1;
        }
        rest = text.trim_start();
    }
}

/// "[label](address)" as its label; a bracket that opens no link stays.
fn links_as_text(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, link)) = rest.split_once('[') {
        let Some((label, behind)) = link.split_once(']') else {
            break;
        };
        let Some(address) = behind.strip_prefix('(') else {
            plain.push_str(&rest[..rest.len() - behind.len()]);
            rest = behind;
            continue;
        };
        // Where no bracket closes the address, none closes a later one either.
        let Some((_, behind)) = address.split_once(')') else {
            break;
        };
        plain.push_str(before);
        plain.push_str(label);
        rest = behind;
    }
    plain.push_str(rest);
    plain
}

/// "_text_" and "__text__" as their text. The underscores of a name stay:
/// `http_request_duration_seconds` is what a person searches for.
fn without_underscores(text: &str) -> String {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let run = |text: &str| text.bytes().take_while(|byte| *byte == b'_').count();
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('_') {
        plain.push_str(&rest[..at]);
        rest = &rest[at..];
        let marks = run(rest);
        let inner = &rest[marks..];
        let emphasised = inner
            .find('_')
            .filter(|_| marks <= 2 && !plain.ends_with(is_word))
            .map(|end| inner.split_at(end))
            .filter(|(_, end)| run(end) <= 2 && !end[run(end)..].starts_with(is_word));
        match emphasised {
            Some((inner, end)) => {
                plain.push_str(inner);
                rest = &end[run(end)..];
            }
            None => {
                plain.push_str(&rest[..marks]);
                rest = &rest[marks..];
            }
        }
    }
    plain.push_str(rest);
    plain
}

/// The most of a text that a summary holds, up to a word's end. Chinese and Japanese part their
/// words by no space: there any character ends one.
fn cut_short(text: &str) -> String {
    let cut: String = text.chars().take(MAX_SUMMARY_CHARS - 1).collect();
    let end = cut
        .char_indices()
        .rev()
        .find_map(|(at, c)| match c {
            ' ' => Some(at),
            c if is_wide(c) && !is_hangul(c) => Some(at + c.len_utf8()),
            _ => None,
        })
        .filter(|end| cut[..*end].chars().count() > MIN_SUMMARY_LENGTH)
        .unwrap_or(cut.len());
    cut[..end]
        .trim_end_matches(|c: char| c.is_whitespace() || ".,;:。，、；：".contains(c))
        .to_string()
}

/// How much a text says by its length: a character of Chinese, Japanese or Korean is as wide as two
/// letters, and a word takes one or two of them (`getReadLength`).
fn read_length(text: &str) -> usize {
    text.chars()
        .map(|c| if is_wide(c) { 2 } else { c.len_utf16() })
        .sum()
}

/// Whether a character is drawn two columns wide (East Asian Wide and Fullwidth).
fn is_wide(c: char) -> bool {
    is_hangul(c)
        || matches!(
            c,
            '\u{2E80}'..='\u{303E}'
                | '\u{3041}'..='\u{4DBF}'
                | '\u{4E00}'..='\u{A4CF}'
                | '\u{F900}'..='\u{FAFF}'
                | '\u{FE30}'..='\u{FE4F}'
                | '\u{FF00}'..='\u{FF60}'
                | '\u{FFE0}'..='\u{FFE6}'
                | '\u{20000}'..='\u{3FFFD}'
        )
}

fn is_hangul(c: char) -> bool {
    matches!(c, '\u{1100}'..='\u{115F}' | '\u{AC00}'..='\u{D7A3}')
}

#[cfg(test)]
#[path = "short_summary_tests.rs"]
mod tests;
