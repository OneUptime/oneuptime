//! Slack section texts and pipe tables: `chunk_slack_section_text`,
//! `split_slack_section_text` and `convert_markdown_tables_for_slack`. The
//! section texts are what Node's `SlackUtil.splitSectionText`
//! (Server/Utils/Workspace/Slack/Slack.ts) returns for the same text with the
//! same section length, `maxSections` and `isCutShort`, but that Node cuts a
//! link and marked text apart at a space.

use ou_markdown::{
    chunk_slack_section_text, convert_markdown_tables_for_slack, split_slack_section_text,
    utf16_len, SLACK_MARKDOWN_MAX_LENGTH, SLACK_TRUNCATED_SECTION_NOTE,
};

/// What Node keeps of a 2,990-character line in a 3,000-character section that
/// ends with the 51-unit note.
const BEFORE_THE_NOTE: usize = 2_949;

fn strings(texts: &[&str]) -> Vec<String> {
    texts.iter().map(|text| (*text).to_owned()).collect()
}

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
fn text_is_split_between_paragraphs_first() {
    assert_eq!(
        chunk_slack_section_text("p1 aaaa\n\np2 bbbb\n\np3 cccc", 16),
        strings(&["p1 aaaa\n\np2 bbbb", "p3 cccc"])
    );
}

#[test]
fn indented_lines_stay_with_the_line_before_them() {
    assert_eq!(
        chunk_slack_section_text("item one\n  more of one\n  and more\nitem two", 30),
        strings(&["item one\n  more of one", "  and more\nitem two"])
    );
}

#[test]
fn indented_first_line_is_a_group_of_its_own() {
    assert_eq!(
        chunk_slack_section_text("  lead line\nitem one\n  sub of one", 20),
        strings(&["  lead line", "item one", "  sub of one"])
    );
}

#[test]
fn line_is_cut_after_its_last_space_in_the_second_half() {
    assert_eq!(
        chunk_slack_section_text(&"word ".repeat(10), 22),
        strings(&["word word word word ", "word word word word ", "word word "])
    );
    assert_eq!(
        chunk_slack_section_text("ab cdefghijklmnopqrstuvwxyz", 10),
        strings(&["ab cdefghi", "jklmnopqrs", "tuvwxyz"])
    );
}

// #18660
#[test]
fn a_link_and_marked_text_are_not_cut_apart() {
    for (words, whole) in [
        (2, "<https://example.com/42|two words>"),
        (2, "*<https://example.com/42|two words>*"),
        (1, "https://example.com/incidents/abcdefgh"),
        (5, "*some bold words*"),
        (5, "_words in italic_"),
        (5, "~words not true~"),
        (5, "`words of a code`"),
    ] {
        // It begins in the first section's 40 characters, and ends after them.
        let before = "word ".repeat(words);
        let after = format!("{whole} and more words after it");
        let sections = chunk_slack_section_text(&format!("{before}{after}"), 40);
        assert_eq!(sections.first(), Some(&before), "{whole}");
        assert_eq!(sections[1..].concat(), after);
        assert!(sections[1].starts_with(whole), "{sections:?}");
    }
    // One that no section holds is cut like any other text.
    assert_eq!(
        chunk_slack_section_text(&format!("*{}*", "word ".repeat(10)), 22),
        strings(&[
            "*word word word word ",
            "word word word word ",
            "word word *"
        ])
    );
    // A mark on its own marks nothing.
    assert_eq!(
        chunk_slack_section_text("2 * 3 * 4 and a_b_c and 5 < 6 or so", 20),
        strings(&["2 * 3 * 4 and a_b_c ", "and 5 < 6 or so"])
    );
}

#[test]
fn code_block_a_section_cuts_through_is_closed_and_opened_again() {
    let x12 = format!("```\n{}\n```", "x".repeat(12));
    assert_eq!(
        chunk_slack_section_text(&format!("```\n{}\n```", "x".repeat(40)), 20),
        vec![
            "```\n```".to_owned(),
            x12.clone(),
            x12.clone(),
            x12,
            format!("```\n{}\n```", "x".repeat(4)),
        ]
    );
}

#[test]
fn text_past_ten_sections_ends_with_the_note() {
    let paragraph = "para para para para para ";
    let sections = chunk_slack_section_text(&format!("{paragraph}\n\n").repeat(40), 100);
    let full = [paragraph; 3].join("\n\n");
    let mut expected = vec![full; 9];
    expected.push(format!("{paragraph}{SLACK_TRUNCATED_SECTION_NOTE}"));
    assert_eq!(sections, expected);
}

#[test]
fn code_block_cut_short_is_closed_before_the_note() {
    let sections = chunk_slack_section_text(&format!("```\n{}```", "line\n".repeat(300)), 100);
    assert_eq!(sections.len(), 10);
    assert_eq!(
        sections[9],
        format!(
            "```\n{}\n```{SLACK_TRUNCATED_SECTION_NOTE}",
            ["line"; 8].join("\n")
        )
    );
}

#[test]
fn text_of_nothing_but_white_space_is_one_empty_section() {
    assert_eq!(
        chunk_slack_section_text(&" \n\n \n".repeat(40), 100),
        vec![String::new()]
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

#[test]
fn an_empty_cell_is_left_out_and_each_of_several_rows_begins_with_its_number() {
    let table = "Before\n| **Service** | Status |\n| --- | --- |\n| API | |\n| | |\n| Web | Up |";
    assert_eq!(
        convert_markdown_tables_for_slack(&format!("{table}\n\nAfter")),
        "Before\n_1._\n**Service:** API\n\n_3._\n**Service:** Web\n**Status:** Up\n\nAfter"
    );
    // A row that ends without its `|` has the same columns.
    assert_eq!(
        convert_markdown_tables_for_slack("| A | B |\n| --- | --- |\n| 1 | 2"),
        "**A:** 1\n**B:** 2"
    );
}

#[test]
fn tables_come_to_little_more_than_a_message_shows() {
    let header = "h".repeat(15_000);
    let table = format!("| {header} |\n| - |\n{}", "| a |\n".repeat(1_000));
    let markdown = format!("Before\n{table}\n{table}\nAfter");
    let converted = convert_markdown_tables_for_slack(&markdown);
    let length = utf16_len(&converted);
    assert!(length < 5 * SLACK_MARKDOWN_MAX_LENGTH, "{length}");
    // The rows it has room for are whole, and the note says that there are more.
    let rows: Vec<String> = (1..=9)
        .map(|number| format!("_{number}._\n**{header}:** a"))
        .collect();
    let shown = format!("Before\n{}", rows.join("\n\n"));
    assert!(converted == format!("{shown}{SLACK_TRUNCATED_SECTION_NOTE}"));
}

#[test]
fn a_header_of_nothing_but_bold_marks_names_no_column() {
    assert_eq!(
        convert_markdown_tables_for_slack("| **** | B |\n| - | - |\n| 1 | 2 |\n| 3 | 4 |"),
        "_1._\n1\n**B:** 2\n\n_2._\n3\n**B:** 4"
    );
}

#[test]
fn what_is_escaped_in_a_cell_stays_escaped() {
    assert_eq!(
        convert_markdown_tables_for_slack("| Name |\n| --- |\n| \\*a\\|b\\* \\[c](d) |"),
        "**Name:** \\*a|b\\* \\[c](d)"
    );
}

#[test]
fn a_table_in_a_code_block_stays_a_table_until_its_own_fence_ends() {
    let code = "````\n```\n| A |\n| --- |\n| 1 |\n````\n~~~\n| A |\n| --- |\n```\n| 1 |";
    assert_eq!(convert_markdown_tables_for_slack(code), code);
}

#[test]
fn split_text_that_fits_is_one_section_as_it_is_empty_text_included() {
    assert_eq!(split_slack_section_text("", 10, false), strings(&[""]));
    assert_eq!(
        split_slack_section_text("short", 10, false),
        strings(&["short"])
    );
}

#[test]
fn split_text_cut_short_ends_with_the_note_though_what_is_left_fits() {
    assert_eq!(
        split_slack_section_text("short", 1, true),
        vec![format!("short{SLACK_TRUNCATED_SECTION_NOTE}")]
    );
    // Nothing but white space has nothing to show, a note included.
    assert_eq!(
        split_slack_section_text("   \n\n  ", 10, true),
        strings(&[""])
    );
}

#[test]
fn split_text_keeps_max_sections_and_never_fewer_than_one() {
    let three = ["x"; 3].map(|x| x.repeat(2_990)).join("\n\n");
    assert_eq!(
        split_slack_section_text(&three, 2, false),
        vec![
            "x".repeat(2_990),
            format!(
                "{}{SLACK_TRUNCATED_SECTION_NOTE}",
                "x".repeat(BEFORE_THE_NOTE)
            ),
        ]
    );
    let two = format!("{}\n\n{}", "a".repeat(2_990), "b".repeat(2_990));
    assert_eq!(
        split_slack_section_text(&two, 0, false),
        vec![format!(
            "{}{SLACK_TRUNCATED_SECTION_NOTE}",
            "a".repeat(BEFORE_THE_NOTE)
        )]
    );
}

#[test]
fn split_text_cut_short_in_a_code_block_closes_it_before_the_note() {
    assert_eq!(
        split_slack_section_text("```\nlet x = 1;", 10, true),
        vec![format!(
            "```\nlet x = 1;\n```{SLACK_TRUNCATED_SECTION_NOTE}"
        )]
    );
}
