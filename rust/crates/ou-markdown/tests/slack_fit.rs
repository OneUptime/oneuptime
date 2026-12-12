//! Slack section texts and pipe tables: `chunk_slack_section_text` and
//! `convert_markdown_tables_for_slack`.

use ou_markdown::{chunk_slack_section_text, convert_markdown_tables_for_slack};

#[test]
fn text_is_split_between_lines_when_the_next_line_does_not_fit() {
    assert_eq!(
        chunk_slack_section_text("aaaa\nbbbb\ncccc", 9),
        vec!["aaaa\nbbbb".to_owned(), "cccc".to_owned()]
    );
}

#[test]
fn line_longer_than_the_limit_is_cut_into_pieces_that_fit() {
    assert_eq!(
        chunk_slack_section_text(&"x".repeat(25), 10),
        vec!["x".repeat(10), "x".repeat(10), "x".repeat(5)]
    );
}

#[test]
fn character_wider_than_the_limit_still_moves_the_cut_on() {
    // An emoji is two UTF-16 units: a limit of one fits none, so each piece
    // takes one whole emoji rather than none (which would never end).
    assert_eq!(
        chunk_slack_section_text("😀😀", 1),
        vec!["😀".to_owned(), "😀".to_owned()]
    );
}

#[test]
fn rows_whose_next_line_is_no_delimiter_row_are_not_a_table() {
    assert_eq!(
        convert_markdown_tables_for_slack("a | b\nc | d"),
        "a | b\nc | d"
    );
}

#[test]
fn cell_ending_in_a_backslash_keeps_it() {
    let converted =
        convert_markdown_tables_for_slack("| Name | Path |\n| --- | --- |\n| api | C:\\|");
    assert_eq!(converted, "**Name:** api\n**Path:** C:\\");
}

#[test]
fn cell_past_the_last_header_keeps_its_value() {
    let converted = convert_markdown_tables_for_slack("| A |\n| --- |\n| 1 | extra | |");
    assert_eq!(converted, "**A:** 1\nextra");
}
