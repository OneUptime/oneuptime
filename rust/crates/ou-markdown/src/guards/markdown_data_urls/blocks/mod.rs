//! CommonMark + GFM block parser, HTML matcher, link label/destination/title
//! scanners, and `LeafText` for `MarkdownDataUrls`.

mod html_matcher;
mod parser;
mod scanners;

pub(super) use html_matcher::HtmlMatcher;
pub(super) use parser::{BlockParser, ContentLine, Definition, InlineLeaf};
pub(super) use scanners::{
    is_valid_label, scan_destination, scan_link_label, skip_spaces_tabs_and_one_lf,
    starts_block_on_its_own, LeafText, TitleScanner,
};

const TAB_STOP: usize = 4;
const CODE_INDENT: usize = 4;
pub(super) const MAX_LINK_LABEL_LENGTH: usize = 999;
pub(super) const MAX_DESTINATION_PARENTHESIS_DEPTH: usize = 32;

pub(super) const fn is_space_or_tab(b: u8) -> bool {
    b == b' ' || b == b'\t'
}

pub(super) const fn is_line_ending(b: u8) -> bool {
    b == b'\n' || b == b'\r'
}

pub(super) const fn is_whitespace(b: u8) -> bool {
    is_space_or_tab(b) || is_line_ending(b)
}

pub(super) const fn is_ascii_punctuation(b: u8) -> bool {
    b.is_ascii_punctuation()
}

pub(super) fn unescape_backslashes(text: &str) -> String {
    if !text.contains('\\') {
        return text.to_owned();
    }
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() && is_ascii_punctuation(bytes[i + 1]) {
            out.push(char::from(bytes[i + 1]));
            i += 2;
        } else {
            let ch = text[i..].chars().next().unwrap_or('\0');
            out.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

pub(super) fn normalize_label(label: &str) -> String {
    let trimmed = label.trim_matches(|c| matches!(c, ' ' | '\t' | '\r' | '\n'));
    let mut collapsed = String::with_capacity(trimmed.len());
    let mut in_ws = false;
    for ch in trimmed.chars() {
        if matches!(ch, ' ' | '\t' | '\r' | '\n') {
            if !in_ws {
                collapsed.push(' ');
                in_ws = true;
            }
        } else {
            in_ws = false;
            collapsed.push(ch);
        }
    }
    collapsed.to_lowercase().to_uppercase()
}

#[derive(Debug, Clone, Copy)]
struct SourceLine {
    start: usize,
    end: usize,
}

fn split_lines(source: &str) -> Vec<SourceLine> {
    let bytes = source.as_bytes();
    let mut lines = Vec::new();
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\r' {
            lines.push(SourceLine { start, end: i });
            i += if bytes.get(i + 1) == Some(&b'\n') {
                2
            } else {
                1
            };
            start = i;
        } else if bytes[i] == b'\n' {
            lines.push(SourceLine { start, end: i });
            i += 1;
            start = i;
        } else {
            i += 1;
        }
    }
    lines.push(SourceLine {
        start,
        end: bytes.len(),
    });
    lines
}
