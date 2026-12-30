//! Fenced code blocks in a `FeedMarkdown::template`, read as Node's
//! `readTemplate` and `renderRun` (`Common/Utils/Markdown/FeedMarkdown.ts`)
//! read them; each expectation is Node's output for the same template.

use ou_markdown::{FeedMarkdown, MarkdownArg};

fn template(literals: &[&str], values: &[&str]) -> String {
    let args: Vec<MarkdownArg<'_>> = values.iter().map(|v| MarkdownArg::Text(v)).collect();
    FeedMarkdown::template(literals, &args).into_string()
}

#[test]
fn a_line_terminator_after_the_fence_makes_no_fence_line() {
    // FENCE_LINE_PATTERN ends in (.*)$, and JavaScript's "." matches no line
    // terminator: the value is in a sentence, not a fence line's language.
    assert_eq!(template(&["```js\r", ""], &["*x*"]), "```js\r\\*x\\*");
    assert_eq!(
        template(&["```js\u{2028}", ""], &["*x*"]),
        "```js\u{2028}\\*x\\*"
    );
    assert_eq!(
        template(&["```js\u{2029}", ""], &["*x*"]),
        "```js\u{2029}\\*x\\*"
    );
}

#[test]
fn next_line_after_the_fence_still_makes_a_fence_line() {
    // U+0085 is no line terminator to JavaScript: the value is a language.
    assert_eq!(template(&["```js\u{85}", ""], &["*x*"]), "```js\u{85}x");
}

#[test]
fn a_closing_fence_with_a_carriage_return_does_not_close_the_block() {
    let closed = template(&["```\n", "\n```\nafter ", ""], &["code", "*x*"]);
    assert_eq!(closed, "```\ncode\n```\nafter \\*x\\*");

    // The block runs on to the end, so the last value is code too.
    let unclosed = template(&["```\n", "\n```\r\nafter ", ""], &["code", "*x*"]);
    assert_eq!(unclosed, "```\ncode\n```\r\nafter *x*");
}

#[test]
fn a_body_line_with_a_carriage_return_does_not_lengthen_the_fence() {
    // renderRun lengthens the fence past every fence line in the body.
    assert_eq!(
        template(&["~~~\n", "\n~~~"], &["~~~ x"]),
        "~~~~\n~~~ x\n~~~~"
    );
    assert_eq!(
        template(&["~~~\n", "\n~~~"], &["~~~\rx"]),
        "~~~\n~~~\rx\n~~~"
    );
}

#[test]
fn a_backtick_fence_with_a_backtick_in_its_info_string_opens_no_block() {
    assert_eq!(template(&["```a`b\n", ""], &["*v*"]), "```a`b\n\\*v\\*");
}

#[test]
fn a_value_after_a_closed_block_is_in_a_sentence() {
    assert_eq!(
        template(&["```\ncode\n```\n", ""], &["*v*"]),
        "```\ncode\n```\n\\*v\\*"
    );
}

#[test]
fn a_value_in_a_fence_language_keeps_only_language_characters() {
    // sanitizeFenceInfoValue: FENCE_INFO_UNSAFE_PATTERN, then a joiner
    // before each "mermaid".
    assert_eq!(template(&["```", "\n```"], &["js"]), "```js\n```");
    assert_eq!(
        template(&["```", "\ncode\n```"], &["x mermaid`Mermaid"]),
        "```x\u{2060}mermaid\u{2060}Mermaid\ncode\n```"
    );
}

#[test]
fn a_body_fence_of_the_other_character_does_not_lengthen_the_fence() {
    assert_eq!(template(&["```js\n", "\n```"], &["~~~"]), "```js\n~~~\n```");
    assert_eq!(
        template(&["```js\n", "\n```"], &["```"]),
        "````js\n```\n````"
    );
}
