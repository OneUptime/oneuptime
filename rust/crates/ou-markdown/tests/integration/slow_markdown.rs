//! Holding back Markdown that is slow for a parser to read, as Node's
//! Utils/Markdown/SlowMarkdown.ts does. The expected texts, held-back texts
//! and measurements are what the Node functions return for the same input.

use ou_markdown::{
    get_marked_line_work, hold_back_slow_markdown, measure_slow_markdown_runs, SlowMarkdownRun,
};

struct HeldBack {
    text: String,
    lines: Vec<String>,
}

fn hold_back(text: &str) -> HeldBack {
    let mut lines = Vec::new();
    let text = hold_back_slow_markdown(text, |held: &str| {
        lines.push(held.to_owned());
        format!("<L{}>", lines.len() - 1)
    });
    HeldBack { text, lines }
}

/// A line nested seventeen quotes deep: one deeper than any limit allows.
fn too_deep() -> String {
    format!("{}x", "> ".repeat(17))
}

fn run(start: usize, end: usize, inline_work: usize) -> SlowMarkdownRun {
    SlowMarkdownRun {
        start,
        end,
        inline_work,
        nesting_depth: 0,
    }
}

#[test]
fn lines_nested_too_deep_are_held_back_in_a_short_text() {
    let text = format!("{}\n\nplain\n\n{}", too_deep(), too_deep());
    let held = hold_back(&text);
    assert_eq!(held.text, "<L0>\n\nplain\n\n<L1>");
    assert_eq!(held.lines, vec![too_deep(), too_deep()]);
}

#[test]
fn of_runs_that_cost_the_same_the_last_is_held_back() {
    // Each "*a" paragraph is 3,240,900 of inline work: one of them fits in
    // the 4 MiB the email allows. Node holds back the later one.
    let costly = "*a".repeat(900);
    let text = format!("{}\n\n{costly}\n\n{costly}\n\nplain", too_deep());
    let held = hold_back(&text);
    assert_eq!(held.text, format!("<L0>\n\n{costly}\n\n<L1>\n\nplain"));
    assert_eq!(held.lines, vec![too_deep(), costly]);
}

#[test]
fn thematic_break_nests_nothing() {
    let rule = "- ".repeat(20);
    let text = format!("{}\n\n{}", rule.trim_end(), "z".repeat(3000));
    let held = hold_back(&text);
    assert_eq!(held.text, text);
    assert!(held.lines.is_empty());
}

#[test]
fn list_markers_nest_after_any_indentation() {
    let nested = format!("    {}x", "- ".repeat(17));
    let text = format!("{nested}\n\n{}", "z".repeat(3000));
    let held = hold_back(&text);
    assert_eq!(held.text, format!("<L0>\n\n{}", "z".repeat(3000)));
    assert_eq!(held.lines, vec![nested]);
}

#[test]
fn quote_markers_inside_list_items_nest() {
    let nested = format!("{}x", "- > ".repeat(9));
    let text = format!("{nested}\n\n{}", "z".repeat(3000));
    let held = hold_back(&text);
    assert_eq!(held.text, format!("<L0>\n\n{}", "z".repeat(3000)));
    assert_eq!(held.lines, vec![nested]);
}

#[test]
fn ordered_list_markers_nest() {
    let nested = format!("{}x", "1. ".repeat(17));
    let text = format!("{nested}\n\n{}", "z".repeat(3000));
    let held = hold_back(&text);
    assert_eq!(held.text, format!("<L0>\n\n{}", "z".repeat(3000)));
    assert_eq!(held.lines, vec![nested]);
}

#[test]
fn quote_markers_after_a_heading_marker_do_not_nest() {
    let text = format!("# {}\n\n{}", too_deep(), "z".repeat(3000));
    let held = hold_back(&text);
    assert_eq!(held.text, text);
    assert!(held.lines.is_empty());
}

#[test]
fn run_with_a_line_nested_too_deep_is_held_back_whole() {
    let text = format!("123abc\n1.x\n{}\n\n{}", too_deep(), "z".repeat(3000));
    let held = hold_back(&text);
    assert_eq!(held.text, format!("<L0>\n\n{}", "z".repeat(3000)));
    assert_eq!(held.lines, vec![format!("123abc\n1.x\n{}", too_deep())]);
}

#[test]
fn indented_fence_does_not_close_a_code_block() {
    let text = format!("```\n    ```\n{}\n```\n\n{}", too_deep(), "z".repeat(3000));
    let held = hold_back(&text);
    assert_eq!(held.text, text);
    assert!(held.lines.is_empty());
}

#[test]
fn code_block_with_no_content_ends_at_its_closing_fence() {
    let text = format!("```\n```\n{}\n\n{}", too_deep(), "z".repeat(3000));
    let held = hold_back(&text);
    assert_eq!(held.text, format!("```\n```\n<L0>\n\n{}", "z".repeat(3000)));
    assert_eq!(held.lines, vec![too_deep()]);
}

#[test]
fn fence_never_closed_runs_to_the_end() {
    let text = format!("{}\n\n{}\n\n```\n", too_deep(), "z".repeat(3000));
    let held = hold_back(&text);
    assert_eq!(held.text, format!("<L0>\n\n{}\n\n```\n", "z".repeat(3000)));
    assert_eq!(held.lines, vec![too_deep()]);
}

#[test]
fn markers_are_measured_before_the_content() {
    let nested = |end: usize, depth: usize| SlowMarkdownRun {
        nesting_depth: depth,
        ..run(0, end, 0)
    };
    assert_eq!(measure_slow_markdown_runs(">>x"), vec![nested(3, 2)]);
    assert_eq!(measure_slow_markdown_runs("> -"), vec![nested(3, 2)]);
    assert_eq!(measure_slow_markdown_runs("> > x"), vec![nested(5, 2)]);
    // Once a line has a marker, its indentation nests in fours: a tab is
    // four columns.
    assert_eq!(
        measure_slow_markdown_runs("    - not a list"),
        vec![nested(16, 1)]
    );
    assert_eq!(measure_slow_markdown_runs("\t> x"), vec![nested(4, 1)]);
}

#[test]
fn quote_marker_after_four_spaces_is_text() {
    assert_eq!(measure_slow_markdown_runs("    > x"), vec![run(0, 7, 1)]);
}

#[test]
fn heading_starts_a_unit_of_its_own() {
    // Seven "#" are no heading: the line goes on the paragraph before it.
    assert_eq!(
        measure_slow_markdown_runs("x\n####### y"),
        vec![run(0, 11, 49)]
    );
    assert_eq!(
        measure_slow_markdown_runs("x\n###### y"),
        vec![run(0, 10, 36)]
    );
}

#[test]
fn digits_with_no_delimiter_start_no_list() {
    assert_eq!(
        measure_slow_markdown_runs("123abc\n1.x"),
        vec![run(0, 10, 3)]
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
            measure_slow_markdown_runs(text),
            vec![run(0, 4, 0)],
            "{text:?}"
        );
    }
}

#[test]
fn less_than_sign_starts_a_tag_only_before_a_letter() {
    for (text, tags) in [("<b>bold</b> < 3", 2), ("a < b <3 <x", 1)] {
        let work = get_marked_line_work(text, 0, text.len());
        assert_eq!(work.characters, tags, "{text:?}");
    }
}

#[test]
fn closing_fence_may_have_trailing_spaces() {
    let text = format!("```\n```  \n{}\n\n{}", too_deep(), "z".repeat(3000));
    let held = hold_back(&text);
    assert_eq!(
        held.text,
        format!("```\n```  \n<L0>\n\n{}", "z".repeat(3000))
    );
    assert_eq!(held.lines, vec![too_deep()]);
}
