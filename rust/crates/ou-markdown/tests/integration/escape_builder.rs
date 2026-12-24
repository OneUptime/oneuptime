//! `FeedMarkdownBuilder`, the Rust way to write a `FeedMarkdown::template`
//! one piece at a time (Node writes the same with the mdText tag).

use ou_markdown::{FeedMarkdown, MarkdownArg};

#[test]
fn a_builder_may_start_with_a_text_value() {
    let built = FeedMarkdown::builder().text("*a*").lit(" b").build();
    let template = FeedMarkdown::template(&["", " b"], &[MarkdownArg::Text("*a*")]);
    assert_eq!(built, template);
    assert_eq!(built.as_str(), "\\*a\\* b");
}

#[test]
fn a_builder_may_start_with_a_markdown_value() {
    let bold = FeedMarkdown::as_markdown("*a*");
    let built = FeedMarkdown::builder().markdown(&bold).build();
    assert_eq!(built.as_str(), "*a*");
}

#[test]
fn values_next_to_each_other_are_each_escaped() {
    let built = FeedMarkdown::builder().text("a").text("*b*").build();
    assert_eq!(built.as_str(), "a\\*b\\*");
}

#[test]
fn a_value_for_the_middle_of_a_line_is_escaped_as_one_there() {
    assert_eq!(
        FeedMarkdown::text_in_line("*a* [b](c)").as_str(),
        FeedMarkdown::template(&["Asked by ", "."], &[MarkdownArg::Text("*a* [b](c)")])
            .as_str()
            .trim_start_matches("Asked by ")
            .trim_end_matches('.')
    );
    // Only at the start of a line is "1." a list, and "#" a heading.
    assert_eq!(FeedMarkdown::text_in_line("1. #a").as_str(), "1. #a");
    assert!(FeedMarkdown::text_in_line("").is_empty());
}
