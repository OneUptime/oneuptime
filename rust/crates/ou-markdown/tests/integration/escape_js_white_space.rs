//! White space as Node reads it: JavaScript's `\s` and `trim()` take the byte
//! order mark (U+FEFF) and leave NEXT LINE (U+0085), where Rust's
//! `char::is_whitespace` does the opposite. Each expectation is what Node's
//! `Common/Utils/Markdown` returns for the same input.

use ou_markdown::{
    encode_link_address, markdown_code_span, FeedMarkdown, MarkdownArg, WORD_JOINER_STR as WJ,
};

const BOM: char = '\u{FEFF}';
const NEXT_LINE: char = '\u{85}';

#[test]
fn a_code_span_trims_a_byte_order_mark_but_keeps_next_line() {
    // markdownCodeSpan: collapseLineBreakRuns(value).trim().
    assert_eq!(markdown_code_span(&format!("{BOM}x{BOM}")), "`x`");
    assert_eq!(
        markdown_code_span(&format!("{NEXT_LINE}x{NEXT_LINE}")),
        format!("`{NEXT_LINE}x{NEXT_LINE}`")
    );
}

#[test]
fn a_line_break_run_takes_a_byte_order_mark_but_not_next_line() {
    // collapseLineBreakRuns (LineBreakRuns.ts) collapses \s runs.
    assert_eq!(markdown_code_span(&format!("a {BOM}\n{BOM} b")), "`a b`");
    assert_eq!(
        markdown_code_span(&format!("a {NEXT_LINE}\n b")),
        format!("`a {NEXT_LINE} b`")
    );
}

#[test]
fn a_less_than_sign_before_a_byte_order_mark_is_left_alone() {
    // /<(?![\s⁠])/g: U+FEFF is white space to it, U+0085 is not.
    assert_eq!(
        markdown_code_span(&format!("a<{BOM}b")),
        format!("`a<{BOM}b`")
    );
    assert_eq!(
        markdown_code_span(&format!("a<{NEXT_LINE}b")),
        format!("`a<{WJ}{NEXT_LINE}b`")
    );
}

#[test]
fn a_link_address_is_trimmed_and_encoded_as_javascript_reads_white_space() {
    // encodeLinkAddress (FeedMarkdown.ts): address.trim(), then
    // LINK_ADDRESS_UNSAFE_PATTERN (\s and \p{Cc}) percent-encoded.
    assert_eq!(
        encode_link_address(&format!("{BOM}http://x.com/{BOM}")),
        "http://x.com/"
    );
    assert_eq!(
        encode_link_address(&format!("http://x.com/a{BOM}b")),
        "http://x.com/a%EF%BB%BFb"
    );
    assert_eq!(
        encode_link_address(&format!("{NEXT_LINE}http://x.com/{NEXT_LINE}")),
        "%C2%85http://x.com/%C2%85"
    );
    assert_eq!(
        encode_link_address("http://x.com/a\u{b}b\u{a0}c\u{2028}d"),
        "http://x.com/a%0Bb%C2%A0c%E2%80%A8d"
    );
}

#[test]
fn a_markdown_text_trims_as_javascript_does() {
    assert_eq!(
        FeedMarkdown::as_markdown(&format!("{BOM} x \u{2028}{BOM}"))
            .trim()
            .as_str(),
        "x"
    );
    assert_eq!(
        FeedMarkdown::as_markdown(&format!("{NEXT_LINE}x{NEXT_LINE}"))
            .trim()
            .as_str(),
        format!("{NEXT_LINE}x{NEXT_LINE}")
    );
}

#[test]
fn a_closing_fence_may_end_in_a_byte_order_mark_but_not_next_line() {
    // readTemplate closes a block on a fence line whose rest trim()s to "".
    let closed_by_bom = format!("\n```{BOM}\nafter ");
    let closed = FeedMarkdown::template(
        &["```\n", &closed_by_bom, ""],
        &[MarkdownArg::Text("code"), MarkdownArg::Text("*x*")],
    );
    assert_eq!(closed.as_str(), "```\ncode\n```\nafter \\*x\\*");

    let not_closed_by_next_line = format!("\n```{NEXT_LINE}\nafter ");
    let unclosed = FeedMarkdown::template(
        &["```\n", &not_closed_by_next_line, ""],
        &[MarkdownArg::Text("code"), MarkdownArg::Text("*x*")],
    );
    assert_eq!(
        unclosed.as_str(),
        format!("````\ncode\n```{NEXT_LINE}\nafter *x*")
    );
}

#[test]
fn a_bare_web_address_ends_at_any_javascript_white_space() {
    // BARE_WEB_ADDRESS_PATTERN: /(?:https?:\/\/|www\.)[^\s<]*[^\s<?!.,:*_~]/gi.
    for space in ['\u{a0}', '\u{b}', '\u{c}', BOM] {
        let value = format!("https://x.y/a{space}*b*");
        let written = FeedMarkdown::template(&["see ", ""], &[MarkdownArg::Text(&value)]);
        assert_eq!(
            written.as_str(),
            format!("see https://x.y/a{space}\\*b\\*"),
            "{space:?}"
        );
    }

    // NEXT LINE is no white space to JavaScript: the address runs through it.
    let value = format!("https://x.y/a{NEXT_LINE}*b*");
    let written = FeedMarkdown::template(&["see ", ""], &[MarkdownArg::Text(&value)]);
    assert_eq!(
        written.as_str(),
        format!("see https://x.y/a{NEXT_LINE}*b\\*")
    );
}
