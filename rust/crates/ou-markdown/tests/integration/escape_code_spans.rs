//! `markdown_code_span` (and the `<` breaking it shares with
//! `FeedMarkdown::ai_written_for_teams`), checked against what Node's
//! `markdownCodeSpan` (`Common/Utils/Markdown/MarkdownEscape.ts`) and
//! `FeedMarkdown.aiWrittenForTeams` return for the same text.

use ou_markdown::{markdown_code_span, FeedMarkdown, WORD_JOINER_STR as WJ};

#[test]
fn a_less_than_sign_that_ends_the_value_is_broken() {
    // Node's /<(?![\s\u2060])/g matches a "<" with nothing after it too.
    assert_eq!(markdown_code_span("<"), format!("`<{WJ}`"));
    assert_eq!(markdown_code_span("a <"), format!("`a <{WJ}`"));
    assert_eq!(markdown_code_span("a<b d<"), format!("`a<{WJ}b d<{WJ}`"));
    assert_eq!(
        FeedMarkdown::ai_written_for_teams("x <").as_str(),
        format!("x <{WJ}")
    );
}

#[test]
fn a_less_than_sign_before_white_space_or_a_joiner_is_left_alone() {
    assert_eq!(
        markdown_code_span("a<b <c < d"),
        format!("`a<{WJ}b <{WJ}c < d`")
    );
    assert_eq!(
        markdown_code_span(&format!("x<{WJ}y <<z")),
        format!("`x<{WJ}y <{WJ}<{WJ}z`")
    );
}

#[test]
fn line_break_runs_become_one_space_each() {
    assert_eq!(markdown_code_span("a\nb\nc"), "`a b c`");
    assert_eq!(markdown_code_span("a \r\n\t b  c"), "`a b  c`");
    assert_eq!(markdown_code_span(" \n "), "");
}

#[test]
fn the_fence_is_one_backtick_longer_than_the_longest_run_inside() {
    // The later, shorter run does not shorten the fence.
    assert_eq!(markdown_code_span("``a`b"), "``` ``a`b ```");
    assert_eq!(markdown_code_span("a`b"), "`` a`b ``");
    assert_eq!(markdown_code_span("plain"), "`plain`");
}
