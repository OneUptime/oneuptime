//! Values placed in a sentence of a `FeedMarkdown::template`, escaped as
//! Node's `escapeSentenceValue` (`Common/Utils/Markdown/FeedMarkdown.ts`)
//! escapes them; each expectation is Node's output for the same template.

use ou_markdown::{FeedMarkdown, MarkdownArg};

/// `value` alone in a template, as Node's mdText`${value}` writes it.
fn sentence(value: &str) -> String {
    FeedMarkdown::template(&["", ""], &[MarkdownArg::Text(value)]).into_string()
}

#[test]
fn an_underscore_between_letters_or_numbers_is_left_alone() {
    assert_eq!(sentence("a_b"), "a_b");
    assert_eq!(sentence("x1_2"), "x1_2");
    assert_eq!(sentence("_a b_"), "\\_a b\\_");
}

#[test]
fn an_underscore_beside_a_mark_unicode_calls_alphabetic_is_escaped() {
    // WORD_CHARACTER_PATTERN is [\p{L}\p{N}]: the vowel sign that ends the
    // Hindi word, and a circled letter, are neither.
    assert_eq!(sentence("नमस्ते_दुनिया"), "नमस्ते\\_दुनिया");
    assert_eq!(sentence("Ⓐ_b"), "Ⓐ\\_b");
}

#[test]
fn an_underscore_beside_a_letter_beyond_the_basic_plane_is_escaped() {
    // escapeSentenceStyle tests text[index - 1] and text[index + 1]: one
    // UTF-16 code unit, half of such a letter's surrogate pair.
    assert_eq!(sentence("𝐀_𝐁"), "𝐀\\_𝐁");
    assert_eq!(sentence("a_𝐁"), "a\\_𝐁");
}

fn template(literals: &[&str], value: &str) -> String {
    FeedMarkdown::template(literals, &[MarkdownArg::Text(value)]).into_string()
}

#[test]
fn a_value_after_list_markers_starts_its_line() {
    // LINE_START_PREFIX_PATTERN: a marker, then a space or a tab.
    assert_eq!(template(&["-\t", ""], "+1"), "-\t\\+1");
    assert_eq!(template(&["1.\t", ""], "+1"), "1.\t\\+1");
    assert_eq!(template(&["1) ", ""], "+1"), "1) \\+1");
}

#[test]
fn a_value_after_other_text_does_not_start_its_line() {
    assert_eq!(template(&["-x", ""], "+1"), "-x+1");
    assert_eq!(template(&["1.x", ""], "+1"), "1.x+1");
    assert_eq!(template(&["1x", ""], "+1"), "1x+1");
}

#[test]
fn a_web_address_in_a_value_is_left_as_written() {
    // BARE_WEB_ADDRESS_PATTERN ends before trailing punctuation.
    assert_eq!(
        template(&["see ", ""], "https://x.com/a_b. and *"),
        "see https://x.com/a_b. and \\*"
    );
    // A prefix with nothing after it is no address.
    assert_eq!(template(&["see ", ""], "https://. *"), "see https://. \\*");
}

#[test]
fn an_ampersand_that_starts_a_character_reference_is_escaped() {
    // CHARACTER_REFERENCE_PATTERN, the end of the text included.
    assert_eq!(
        sentence("a &amp; &#12; &#x1F; &"),
        "a \\&amp; \\&#12; \\&#x1F; \\&"
    );
}

#[test]
fn an_ampersand_that_starts_no_character_reference_is_left_alone() {
    assert_eq!(sentence("a &1 b & c"), "a &1 b & c");
}

#[test]
fn a_number_that_starts_an_ordered_list_is_escaped() {
    assert_eq!(sentence("1. x"), "1\\. x");
    assert_eq!(sentence("1) x"), "1\\) x");
    assert_eq!(sentence("1."), "1\\.");
}

#[test]
fn a_number_that_starts_no_ordered_list_is_left_alone() {
    // LINE_START_ORDERED_LIST_PATTERN: one to nine digits, "." or ")", then
    // a space, a tab or the end.
    assert_eq!(sentence("1.x"), "1.x");
    assert_eq!(sentence("12a"), "12a");
    assert_eq!(sentence("1234567890. x"), "1234567890. x");
}

#[test]
fn a_value_of_blanks_alone_at_a_line_start_is_kept() {
    for value in ["", " ", "   "] {
        assert_eq!(sentence(value), value);
    }
}

#[test]
fn a_value_indented_as_code_at_a_line_start_gets_a_joiner_first() {
    // LINE_START_CODE_INDENTATION_PATTERN: /^(?: {0,3}\t| {4})/.
    for value in ["    ", "\t", " \tx", "   \tx"] {
        assert_eq!(sentence(value), format!("\u{2060}{value}"), "{value:?}");
    }
    assert_eq!(template(&["a\n", ""], " \tx"), "a\n\u{2060} \tx");
    assert_eq!(sentence("  x"), "  x");
}
