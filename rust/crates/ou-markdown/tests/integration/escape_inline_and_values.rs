//! `escape_markdown_inline` and `escape_markdown_value`, checked against what
//! Node's `escapeMarkdownInline` and `escapeMarkdownValue`
//! (`Common/Utils/Markdown/MarkdownEscape.ts`) return for the same text.

use ou_markdown::{escape_markdown_inline, escape_markdown_value, WORD_JOINER_STR};

#[test]
fn inline_escapes_a_special_character_that_opens_the_value() {
    // Node replaces every match of /[\\`*_[\]()#+\-!|<>]/g, the first character too.
    assert_eq!(escape_markdown_inline("#1 priority"), "\\#1 priority");
    assert_eq!(escape_markdown_inline("-"), "\\-");
    assert_eq!(escape_markdown_inline(")"), "\\)");
    assert_eq!(escape_markdown_inline("|"), "\\|");
    assert_eq!(escape_markdown_inline("]:"), "\\]:");
    assert_eq!(
        escape_markdown_inline("_ https://x.y ~="),
        "\\_ https://x.y ~="
    );
}

#[test]
fn inline_escapes_every_special_character_once() {
    assert_eq!(
        escape_markdown_inline("a*b <!here> [x](y)"),
        format!("a\\*b \\<{WORD_JOINER_STR}\\!here\\> \\[x\\]\\(y\\)")
    );
    assert_eq!(escape_markdown_inline("plain words"), "plain words");
}

#[test]
fn value_escapes_a_link_or_html_character_that_opens_the_value() {
    // Node replaces every match of /[\\[\]<]/g, the first character too.
    assert_eq!(
        escape_markdown_value("<!here>", true),
        format!("\\<{WORD_JOINER_STR}!here>")
    );
    assert_eq!(escape_markdown_value("]:;-;a", false), "\\]:;-;a");
    assert_eq!(
        escape_markdown_value("\\>1. https://x.y", false),
        "\\\\>1. https://x.y"
    );
    assert_eq!(escape_markdown_value("<:\r", false), "\\<: ");
    assert_eq!(escape_markdown_value("[", true), "\\[");
}

#[test]
fn value_keeps_or_flattens_line_breaks_as_asked() {
    assert_eq!(escape_markdown_value("a\r\nb\rc\nd", true), "a\nb\nc\nd");
    assert_eq!(escape_markdown_value("a\r\nb\rc\nd", false), "a b c d");
    assert_eq!(escape_markdown_value("no change", false), "no change");
}
