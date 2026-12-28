//! Holding back Markdown that is slow for a parser to read, as Node's
//! Utils/Markdown/SlowMarkdown.ts does. The expected texts, held-back texts
//! and measurements are what the Node functions return for the same input.

use ou_markdown::{
    get_inline_character_count, hold_back_slow_markdown, measure_slow_markdown_runs,
    SlowMarkdownLimits, SlowMarkdownRun, EMAIL_SLOW_MARKDOWN_LIMITS, VIEWER_SLOW_MARKDOWN_LIMITS,
};

struct HeldBack {
    text: String,
    lines: Vec<String>,
    code: Vec<String>,
}

fn hold_back(text: &str, limits: SlowMarkdownLimits) -> HeldBack {
    let mut lines = Vec::new();
    let mut code = Vec::new();
    let text = hold_back_slow_markdown(
        text,
        limits,
        |held: &str| {
            lines.push(held.to_owned());
            format!("<L{}>", lines.len() - 1)
        },
        |held: &str| {
            code.push(held.to_owned());
            format!("<C{}>", code.len() - 1)
        },
    );
    HeldBack { text, lines, code }
}

/// A line nested seventeen quotes deep: one deeper than any limit allows.
fn too_deep() -> String {
    format!("{}x", "> ".repeat(17))
}

fn run(start: usize, end: usize, lines: usize, inline_work: usize) -> SlowMarkdownRun {
    SlowMarkdownRun {
        start,
        end,
        lines,
        inline_work,
        longest_unit: end - start + 1,
        longest_unit_lines: lines,
        nesting_depth: 0,
        cells_per_line: 0,
    }
}

#[test]
fn lines_nested_too_deep_are_held_back_in_a_short_text() {
    let text = format!("{}\n\nplain\n\n{}", too_deep(), too_deep());
    let held = hold_back(&text, EMAIL_SLOW_MARKDOWN_LIMITS);
    assert_eq!(held.text, "<L0>\n\nplain\n\n<L1>");
    assert_eq!(held.lines, vec![too_deep(), too_deep()]);
}

#[test]
fn of_runs_that_cost_the_same_the_last_is_held_back() {
    // Each "*a" paragraph is 3,240,900 of inline work: one of them fits in
    // the 4 MiB the email allows. Node holds back the later one.
    let costly = "*a".repeat(900);
    let text = format!("{}\n\n{costly}\n\n{costly}\n\nplain", too_deep());
    let held = hold_back(&text, EMAIL_SLOW_MARKDOWN_LIMITS);
    assert_eq!(held.text, format!("<L0>\n\n{costly}\n\n<L1>\n\nplain"));
    assert_eq!(held.lines, vec![too_deep(), costly]);
}

#[test]
fn of_code_blocks_that_cost_the_same_the_last_are_held_back() {
    // 700 blocks of three lines are 52 lines over the viewer's 2,048: the
    // last 18 are held back, as one stretch.
    let block = "```\nx\n```\n\n";
    let held = hold_back(&block.repeat(700), VIEWER_SLOW_MARKDOWN_LIMITS);
    assert_eq!(held.text, format!("{}<L0>\n\n", block.repeat(682)));
    assert_eq!(held.lines, vec![block.repeat(18).trim_end().to_owned()]);
    assert!(held.code.is_empty());
}

#[test]
fn empty_code_block_counts_its_two_fences() {
    // 700 empty blocks are 1,400 lines: within the viewer's 2,048.
    let text = "```\n```\n\n".repeat(700);
    let held = hold_back(&text, VIEWER_SLOW_MARKDOWN_LIMITS);
    assert_eq!(held.text, text);
    assert!(held.lines.is_empty());
}

#[test]
fn content_of_long_code_blocks_is_held_back_for_the_viewer() {
    let first = "code line\n".repeat(1500);
    let second = "more code\n".repeat(1500);
    let text = format!("```\n{first}```\n\n```\n{second}```\n");
    let held = hold_back(&text, VIEWER_SLOW_MARKDOWN_LIMITS);
    assert_eq!(held.text, "```\n<C0>\n```\n\n```\n<C1>\n```\n");
    assert_eq!(held.code, vec![first.trim_end(), second.trim_end()]);
    assert!(held.lines.is_empty());
}

#[test]
fn thematic_break_nests_nothing() {
    let rule = "- ".repeat(20);
    let text = format!("{}\n\n{}", rule.trim_end(), "z".repeat(3000));
    let held = hold_back(&text, EMAIL_SLOW_MARKDOWN_LIMITS);
    assert_eq!(held.text, text);
    assert!(held.lines.is_empty());
}

#[test]
fn list_markers_nest_after_any_indentation() {
    let nested = format!("    {}x", "- ".repeat(17));
    let text = format!("{nested}\n\n{}", "z".repeat(3000));
    let held = hold_back(&text, EMAIL_SLOW_MARKDOWN_LIMITS);
    assert_eq!(held.text, format!("<L0>\n\n{}", "z".repeat(3000)));
    assert_eq!(held.lines, vec![nested]);
}

#[test]
fn quote_markers_inside_list_items_nest() {
    let nested = format!("{}x", "- > ".repeat(9));
    let text = format!("{nested}\n\n{}", "z".repeat(3000));
    let held = hold_back(&text, EMAIL_SLOW_MARKDOWN_LIMITS);
    assert_eq!(held.text, format!("<L0>\n\n{}", "z".repeat(3000)));
    assert_eq!(held.lines, vec![nested]);
}

#[test]
fn ordered_list_markers_nest() {
    let nested = format!("{}x", "1. ".repeat(17));
    let text = format!("{nested}\n\n{}", "z".repeat(3000));
    let held = hold_back(&text, EMAIL_SLOW_MARKDOWN_LIMITS);
    assert_eq!(held.text, format!("<L0>\n\n{}", "z".repeat(3000)));
    assert_eq!(held.lines, vec![nested]);
}

#[test]
fn quote_markers_after_a_heading_marker_do_not_nest() {
    let text = format!("# {}\n\n{}", too_deep(), "z".repeat(3000));
    let held = hold_back(&text, EMAIL_SLOW_MARKDOWN_LIMITS);
    assert_eq!(held.text, text);
    assert!(held.lines.is_empty());
}

#[test]
fn run_with_a_line_nested_too_deep_is_held_back_whole() {
    let text = format!("123abc\n1.x\n{}\n\n{}", too_deep(), "z".repeat(3000));
    let held = hold_back(&text, EMAIL_SLOW_MARKDOWN_LIMITS);
    assert_eq!(held.text, format!("<L0>\n\n{}", "z".repeat(3000)));
    assert_eq!(held.lines, vec![format!("123abc\n1.x\n{}", too_deep())]);
}

#[test]
fn indented_fence_does_not_close_a_code_block() {
    let text = format!("```\n    ```\n{}\n```\n\n{}", too_deep(), "z".repeat(3000));
    let held = hold_back(&text, EMAIL_SLOW_MARKDOWN_LIMITS);
    assert_eq!(held.text, text);
    assert!(held.lines.is_empty());
}

#[test]
fn code_block_with_no_content_ends_at_its_closing_fence() {
    let text = format!("```\n```\n{}\n\n{}", too_deep(), "z".repeat(3000));
    let held = hold_back(&text, EMAIL_SLOW_MARKDOWN_LIMITS);
    assert_eq!(held.text, format!("```\n```\n<L0>\n\n{}", "z".repeat(3000)));
    assert_eq!(held.lines, vec![too_deep()]);
}

#[test]
fn fence_never_closed_runs_to_the_end() {
    let text = format!("{}\n\n{}\n\n```\n", too_deep(), "z".repeat(3000));
    let held = hold_back(&text, EMAIL_SLOW_MARKDOWN_LIMITS);
    assert_eq!(held.text, format!("<L0>\n\n{}\n\n```\n", "z".repeat(3000)));
    assert_eq!(held.lines, vec![too_deep()]);
}

#[test]
fn table_row_with_too_many_cells_is_held_back() {
    let text = format!("a | b \\| c\n{}\n\n{}", "|".repeat(130), "w ".repeat(1100));
    let held = hold_back(&text, VIEWER_SLOW_MARKDOWN_LIMITS);
    assert_eq!(held.text, format!("<L0>\n\n{}", "w ".repeat(1100)));
    assert_eq!(
        held.lines,
        vec![format!("a | b \\| c\n{}", "|".repeat(130))]
    );
}

#[test]
fn markers_are_measured_before_the_content() {
    let nested = |end: usize, depth: usize| SlowMarkdownRun {
        nesting_depth: depth,
        ..run(0, end, 1, 0)
    };
    assert_eq!(
        measure_slow_markdown_runs(">>x", EMAIL_SLOW_MARKDOWN_LIMITS),
        vec![nested(3, 2)]
    );
    assert_eq!(
        measure_slow_markdown_runs("> -", EMAIL_SLOW_MARKDOWN_LIMITS),
        vec![nested(3, 2)]
    );
    assert_eq!(
        measure_slow_markdown_runs("> > x", EMAIL_SLOW_MARKDOWN_LIMITS),
        vec![nested(5, 2)]
    );
    // Once a line has a marker, its indentation nests in fours: a tab is
    // four columns.
    assert_eq!(
        measure_slow_markdown_runs("    - not a list", EMAIL_SLOW_MARKDOWN_LIMITS),
        vec![nested(16, 1)]
    );
    assert_eq!(
        measure_slow_markdown_runs("\t> x", EMAIL_SLOW_MARKDOWN_LIMITS),
        vec![nested(4, 1)]
    );
}

#[test]
fn quote_marker_after_four_spaces_is_text() {
    assert_eq!(
        measure_slow_markdown_runs("    > x", EMAIL_SLOW_MARKDOWN_LIMITS),
        vec![run(0, 7, 1, 1)]
    );
}

#[test]
fn heading_starts_a_unit_of_its_own() {
    // Seven "#" are no heading: the line goes on the paragraph before it.
    assert_eq!(
        measure_slow_markdown_runs("x\n####### y", EMAIL_SLOW_MARKDOWN_LIMITS),
        vec![SlowMarkdownRun {
            longest_unit_lines: 2,
            ..run(0, 11, 2, 49)
        }]
    );
    assert_eq!(
        measure_slow_markdown_runs("x\n###### y", EMAIL_SLOW_MARKDOWN_LIMITS),
        vec![SlowMarkdownRun {
            longest_unit: 9,
            longest_unit_lines: 1,
            ..run(0, 10, 2, 36)
        }]
    );
}

#[test]
fn digits_with_no_delimiter_start_no_list() {
    assert_eq!(
        measure_slow_markdown_runs("123abc\n1.x", EMAIL_SLOW_MARKDOWN_LIMITS),
        vec![SlowMarkdownRun {
            longest_unit_lines: 2,
            ..run(0, 10, 2, 3)
        }]
    );
}

#[test]
fn pipe_after_a_backslash_is_no_cell() {
    assert_eq!(
        measure_slow_markdown_runs("a | b \\| c", VIEWER_SLOW_MARKDOWN_LIMITS),
        vec![SlowMarkdownRun {
            cells_per_line: 1,
            ..run(0, 10, 1, 16)
        }]
    );
}

#[test]
fn code_blocks_are_not_runs() {
    for text in [
        "para\n\n```\ncode\n```\n",
        "para\n\n```\ncode",
        "para\n\n```",
    ] {
        assert_eq!(
            measure_slow_markdown_runs(text, EMAIL_SLOW_MARKDOWN_LIMITS),
            vec![run(0, 4, 1, 0)],
            "{text:?}"
        );
    }
}

#[test]
fn less_than_sign_starts_a_tag_only_before_a_letter() {
    assert_eq!(
        get_inline_character_count("<b>bold</b> < 3", false, false),
        2
    );
    assert_eq!(get_inline_character_count("a < b <3 <x", false, false), 1);
}

#[test]
fn closing_fence_may_have_trailing_spaces() {
    let text = format!("```\n```  \n{}\n\n{}", too_deep(), "z".repeat(3000));
    let held = hold_back(&text, EMAIL_SLOW_MARKDOWN_LIMITS);
    assert_eq!(
        held.text,
        format!("```\n```  \n<L0>\n\n{}", "z".repeat(3000))
    );
    assert_eq!(held.lines, vec![too_deep()]);
}

#[test]
fn ampersand_starts_a_reference_only_before_a_letter_or_number_sign() {
    assert_eq!(get_inline_character_count("a &amp; b", false, false), 1);
    assert_eq!(get_inline_character_count("&#1; x", false, false), 1);
    assert_eq!(get_inline_character_count("a & b &", false, false), 0);
}
