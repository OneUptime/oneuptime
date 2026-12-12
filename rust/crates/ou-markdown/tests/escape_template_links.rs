//! Links in a `FeedMarkdown::template`, read as Node's `readLineInline`
//! (`Common/Utils/Markdown/FeedMarkdown.ts`) reads them; each expectation is
//! Node's output for the same template.

use ou_markdown::{FeedMarkdown, MarkdownArg};

fn template(literals: &[&str], value: &str) -> String {
    FeedMarkdown::template(literals, &[MarkdownArg::Text(value)]).into_string()
}

#[test]
fn a_code_span_or_an_escaped_bracket_in_link_text_does_not_end_it() {
    // The value is in the link's text, escaped as link text.
    assert_eq!(template(&["[a `b` ", "](x)"], "*v*"), "[a `b` \\*v\\*](x)");
    assert_eq!(template(&["[a \\] ", "](x)"], "*v*"), "[a \\] \\*v\\*](x)");
}

#[test]
fn an_unclosed_bracket_or_address_makes_no_link() {
    // The value is then in a sentence.
    assert_eq!(template(&["[", ""], "*v*"), "[\\*v\\*");
    assert_eq!(template(&["[a](", ""], "*v*"), "[a](\\*v\\*");
}

#[test]
fn a_link_address_without_a_scheme_or_with_an_allowed_one_is_kept() {
    // LINK_ADDRESS_SCHEME_PATTERN: a letter, then letters, digits, "+",
    // "." or "-", then ":".
    for address in ["foo/bar:baz", "/path:x", "1http:x", "mailto:x@y.z"] {
        assert_eq!(template(&["[a](", ")"], address), format!("[a]({address})"));
    }
}

#[test]
fn a_link_address_with_any_other_scheme_is_not_linked() {
    assert_eq!(template(&["[a](", ")"], "javascript:alert(1)"), "[a](#)");
}
