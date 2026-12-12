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
