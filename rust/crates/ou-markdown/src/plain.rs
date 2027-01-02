//! Markdown as plain text, for a line that can hold no markup: an email's preheader, the
//! text an inbox shows beside its subject (Node's `Markdown.convertToPlainText`,
//! `Common/Server/Types/Markdown.ts`).
//!
//! What a person wrote is kept and its markup taken off: emphasis, headings, quotes and list
//! marks go, a link reads as its text, an image as its alt text, inline code as written, an
//! HTML tag is left out and the text inside it kept, and a fenced code block - a log, a stack
//! trace - is left out whole. Each block ends its line, and a blank line parts paragraphs.

use pulldown_cmark::{CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

use crate::nesting::with_few_levels;

/// `Markdown.convertToPlainText`: `markdown`'s text without its markup (see the module).
pub fn convert_to_plain_text(markdown: &str) -> String {
    if markdown.is_empty() {
        return String::new();
    }
    let text = markdown.replace("\r\n", "\n").replace('\r', "\n");
    let text = with_few_levels(&text);
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut out = String::with_capacity(text.len());
    let mut in_fenced_code = false;
    let mut in_cell_row = false;
    for event in Parser::new_ext(&text, options) {
        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(_))) => in_fenced_code = true,
            Event::End(TagEnd::CodeBlock) => {
                in_fenced_code = false;
                end_block(&mut out, true);
            }
            _ if in_fenced_code => {}
            Event::Text(words) | Event::Code(words) => out.push_str(&words),
            Event::Html(html) => out.push_str(&without_tags(&html)),
            Event::SoftBreak | Event::HardBreak => out.push('\n'),
            // A list within an item starts a line of its own.
            Event::Start(Tag::List(_)) => end_block(&mut out, false),
            Event::Start(Tag::TableRow | Tag::TableHead) => in_cell_row = false,
            Event::Start(Tag::TableCell) => {
                if in_cell_row {
                    out.push(' ');
                }
                in_cell_row = true;
            }
            Event::End(
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::BlockQuote(_) | TagEnd::Table,
            ) => end_block(&mut out, true),
            Event::End(TagEnd::Item | TagEnd::TableRow | TagEnd::TableHead) => {
                end_block(&mut out, false)
            }
            _ => {}
        }
    }
    out.trim().to_string()
}

/// The first `count` paragraphs of `markdown` as plain text, each on one line: its headings, its
/// list items and what it quotes are paragraphs too. Code blocks, tables and blocks of HTML are
/// passed over.
pub fn first_paragraphs(markdown: &str, count: usize) -> Vec<String> {
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut paragraphs: Vec<String> = Vec::new();
    let mut line = String::new();
    let mut passed_over = 0usize;
    let mut end_line = |line: &mut String| {
        let words = line.split_whitespace().collect::<Vec<_>>().join(" ");
        line.clear();
        if !words.is_empty() {
            paragraphs.push(words);
        }
        paragraphs.len() >= count
    };
    for event in Parser::new_ext(&with_few_levels(markdown), options) {
        let ends_line = match event {
            Event::Start(Tag::CodeBlock(_) | Tag::Table(_) | Tag::HtmlBlock) => {
                passed_over += 1;
                true
            }
            Event::End(TagEnd::CodeBlock | TagEnd::Table | TagEnd::HtmlBlock) => {
                passed_over = passed_over.saturating_sub(1);
                false
            }
            _ if passed_over > 0 => false,
            Event::Text(words) | Event::Code(words) => {
                line.push_str(&words);
                false
            }
            Event::SoftBreak | Event::HardBreak => {
                line.push(' ');
                false
            }
            Event::Start(Tag::Paragraph | Tag::Heading { .. } | Tag::Item | Tag::List(_))
            | Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::Item) => true,
            _ => false,
        };
        if ends_line && end_line(&mut line) {
            break;
        }
    }
    end_line(&mut line);
    paragraphs.truncate(count);
    paragraphs
}

/// `text` with each `[label](address)` as its label, and all else as it is written: for a line of
/// Markdown whose other marks its reader takes off itself.
pub fn links_as_labels(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let Some(label) = rest[open + 1..].find(']') else {
            break;
        };
        let close = open + 1 + label;
        let Some(address) = rest[close + 1..].strip_prefix('(') else {
            // This bracket ends no link, whichever one opened it.
            out.push_str(&rest[..=close]);
            rest = &rest[close + 1..];
            continue;
        };
        // Where this address has no end, none after it has one.
        let Some(end) = address.find(')') else {
            break;
        };
        out.push_str(&rest[..open]);
        out.push_str(&rest[open + 1..close]);
        rest = &address[end + 1..];
    }
    out.push_str(rest);
    out
}

/// A block of HTML's text: each `<...>` tag left out, what lies between kept.
pub(crate) fn without_tags(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => text.push(ch),
            _ => {}
        }
    }
    text
}

/// Ends the block just written: on a line of its own, and after a blank line for a paragraph.
fn end_block(out: &mut String, is_paragraph: bool) {
    let kept = out.trim_end_matches([' ', '\t']).len();
    out.truncate(kept);
    if out.is_empty() {
        return;
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    if is_paragraph && !out.ends_with("\n\n") {
        out.push('\n');
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn markup_is_taken_off_and_the_words_kept() {
        assert_eq!(
            convert_to_plain_text("The **database** _ran out_ of `connections`."),
            "The database ran out of connections."
        );
        assert_eq!(
            convert_to_plain_text("See [the runbook](https://example.com/rb) now"),
            "See the runbook now"
        );
        assert_eq!(
            convert_to_plain_text("# Root cause\n\nA bad deploy."),
            "Root cause\n\nA bad deploy."
        );
        assert_eq!(convert_to_plain_text("- one\n- two"), "one\ntwo");
        assert_eq!(
            convert_to_plain_text("Steps:\n- one\n  1. two\n     - three\n- four"),
            "Steps:\n\none\ntwo\nthree\nfour"
        );
        assert_eq!(convert_to_plain_text("![chart](x.png) up"), "chart up");
    }

    #[test]
    fn links_are_read_once_from_start_to_end_as_their_labels() {
        for (line, read) in [
            (
                "See [the runbook](https://example.com/rb) now",
                "See the runbook now",
            ),
            ("[a](b)[c](d)", "ac"),
            ("[a] [b](c), [d]", "[a] b, [d]"),
            ("[a [b](c)", "a [b"),
            ("[a](b [c](d)", "a"),
            ("[a](b [c", "[a](b [c"),
            ("[a] (b) c] [", "[a] (b) c] ["),
            ("[](x) é", " é"),
        ] {
            assert_eq!(links_as_labels(line), read, "{line}");
        }
        for piece in ["[", "[a](", "[a] "] {
            let line = piece.repeat(2 << 20);
            assert_eq!(links_as_labels(&line), line);
        }
    }

    #[test]
    fn the_first_paragraphs_are_read_whatever_holds_them() {
        assert_eq!(
            first_paragraphs("#### 🚨 Created:\n\n**Checkout**\nis down\n\nmore", 2),
            ["🚨 Created:", "Checkout is down"]
        );
        assert_eq!(first_paragraphs("- one\n- two\n- three", 2), ["one", "two"]);
        assert_eq!(first_paragraphs("> quoted `code`", 2), ["quoted code"]);
        assert_eq!(
            first_paragraphs("```\npanic\n```\n\n| a |\n| - |\n| b |\n\nafter", 1),
            ["after"]
        );
        assert!(first_paragraphs(" \n", 2).is_empty());
    }

    #[test]
    fn code_blocks_and_html_are_left_out() {
        assert_eq!(
            convert_to_plain_text("Before\n\n```\npanic: boom\n```\n\nAfter"),
            "Before\n\nAfter"
        );
        assert_eq!(convert_to_plain_text("a <b>bold</b> word"), "a bold word");
        assert_eq!(convert_to_plain_text("<div>\nkept\n</div>"), "kept");
        assert_eq!(
            convert_to_plain_text("    indented stays"),
            "indented stays"
        );
        assert_eq!(convert_to_plain_text(""), "");
        assert_eq!(
            convert_to_plain_text("line one\r\nline two"),
            "line one\nline two"
        );
        assert_eq!(
            convert_to_plain_text(
                "```\nonly code\n```\n\n| Col A | Col B |\n| --- | --- |\n| one | two |"
            ),
            "Col A Col B\none two"
        );
    }
}
