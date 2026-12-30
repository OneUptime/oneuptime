//! `markdown_table_cell`, checked against what Node's `markdownTableCell`
//! (`Common/Utils/Markdown/MarkdownEscape.ts`) returns for the same text.

use ou_markdown::markdown_table_cell as cell;

#[test]
fn every_pipe_not_yet_escaped_gets_a_backslash() {
    assert_eq!(cell("a|b|c"), "a\\|b\\|c");
    assert_eq!(cell("a\\|b"), "a\\|b");
    assert_eq!(cell("a\\\\|b"), "a\\\\\\|b");
}

#[test]
fn a_trailing_backslash_cannot_escape_the_end_of_the_cell() {
    assert_eq!(cell("c\\"), "c\\\\");
    assert_eq!(cell("c\\\\"), "c\\\\");
}

#[test]
fn line_breaks_become_spaces() {
    assert_eq!(cell("a\r\nb\nc"), "a b c");
}
