//! `neutralize_untrusted_markdown`, checked against what Node's
//! `neutralizeUntrustedMarkdown` (`Common/Utils/Markdown/UntrustedMarkdown.ts`)
//! returns for the same text.
//!
//! Node reads a text of up to `LEXED_TEXT_MAX_LENGTH` (1000) characters with
//! marked's lexer and a longer one without it (`findWithoutLexing`); the Rust
//! port reads every text the second way. So each case here follows a
//! paragraph that makes the text longer than that, and the expectation is
//! what Node returns for the whole text, less that paragraph.

use ou_markdown::{neutralize_untrusted_markdown, WORD_JOINER_STR as WJ};

/// What Node returns for `markdown` read without its lexer.
fn neutralized(markdown: &str) -> String {
    let paragraph = format!("{}\n\n", "p".repeat(1100));
    let out = neutralize_untrusted_markdown(&format!("{paragraph}{markdown}"));
    match out.strip_prefix(&paragraph) {
        Some(rest) => rest.to_owned(),
        None => out,
    }
}

#[test]
fn a_text_with_nothing_to_neutralize_keeps_its_line_endings() {
    // neutralizeMarkdownImagesAndDiagrams returns the original text when it
    // finds no candidate; only its chat control sequences are broken.
    assert_eq!(neutralized("a\r\nb"), "a\r\nb");
    assert_eq!(neutralized("a\rb<!here>"), format!("a\rb<{WJ}!here>"));
    assert_eq!(neutralize_untrusted_markdown("x\r\ny"), "x\r\ny");
}

#[test]
fn an_image_is_read_before_chat_control_sequences_are_broken() {
    // The label of an image without alt text is its address as written.
    assert_eq!(neutralized("![](<@U1>)"), format!("\\![@U1](<{WJ}@U1>)"));
}

#[test]
fn raw_html_that_starts_like_a_chat_sequence_still_ends_trusted_code() {
    // "<!" starts an HTML block blank lines do not end, so the fence after it
    // is not trusted and the image in it is neutralized.
    assert_eq!(
        neutralized("<!here>\n\n```\n![a](b)\n```"),
        format!("<{WJ}!here>\n\n```\n\\![a](b)\n```")
    );
}

#[test]
fn a_trusted_fence_whose_language_holds_mermaid_is_renamed_text() {
    // getEdits renames the language when its first "mermaid" is in it, not
    // only when the language starts with one.
    assert_eq!(neutralized("```mermaid\ngraph\n```"), "```text\ngraph\n```");
    assert_eq!(neutralized("```&#x;mermaid\nx\n```"), "```text\nx\n```");
    assert_eq!(neutralized("```&#12mermaid\nx\n```"), "```text\nx\n```");
}

#[test]
fn a_mermaid_info_string_inside_trusted_code_is_broken() {
    // findCandidates takes every diagram info string, trusted code or not.
    assert_eq!(
        neutralized("````\n```mermaid\nx\n```\n````"),
        format!("````\n```{WJ}mermaid\nx\n```\n````")
    );
}

#[test]
fn a_tilde_fence_whose_line_holds_a_line_separator_is_not_trusted() {
    // OPENING_FENCE_PATTERN reads a tilde fence's line with ".*$", which no
    // U+2028 or U+2029 matches; a backtick fence's "[^`]*" matches them.
    for separator in ['\u{2028}', '\u{2029}'] {
        assert_eq!(
            neutralized(&format!("~~~{separator}\n![a](b)\n~~~")),
            format!("~~~{separator}\n\\![a](b)\n~~~")
        );
        assert_eq!(
            neutralized(&format!("```{separator}\n![a](b)\n```")),
            format!("```{separator}\n![a](b)\n```")
        );
    }
}

#[test]
fn an_escaped_closing_bracket_can_still_complete_an_image() {
    // IMAGE_COMPLETION_PATTERN is matched with no regard to backslashes.
    assert_eq!(neutralized("![a\\](b)"), "\\![a\\](b)");
}

#[test]
fn a_blank_line_ends_what_can_complete_an_image() {
    assert_eq!(neutralized("![a\nb](c)"), "\\![a\nb](c)");
    assert_eq!(neutralized("![a\n\nb](c)"), "![a\n\nb](c)");
    assert_eq!(neutralized("![a\n  \t\nb](c)"), "![a\n  \t\nb](c)");
    assert_eq!(neutralized("![a] (b)"), "\\![a] (b)");
    assert_eq!(neutralized("![a] b"), "![a] b");
}

#[test]
fn an_image_in_code_gets_a_joiner_instead_of_a_backslash() {
    // A backslash would show in code; the joiner cannot be seen.
    assert_eq!(neutralized("`![a](b)`"), format!("`!{WJ}[a](b)`"));
    assert_eq!(neutralized("    ![a](b)"), format!("    !{WJ}[a](b)"));
    assert_eq!(neutralized("\t![a](b)"), format!("\t!{WJ}[a](b)"));
    assert_eq!(neutralized("   ![a](b)"), "   \\![a](b)");
}

#[test]
fn a_code_span_closes_at_the_next_run_of_the_same_length() {
    assert_eq!(
        neutralized("`` ` ![a](b) ``"),
        format!("`` ` !{WJ}[a](b) ``")
    );
    assert_eq!(
        neutralized("`a`` ![x](y) ``"),
        format!("`a`` !{WJ}[x](y) ``")
    );
    assert_eq!(neutralized("``a ![x](y)"), "``a \\![x](y)");
    assert_eq!(neutralized("`a` ![x](y) `b`"), "`a` \\![x](y) `b`");
}

#[test]
fn each_image_is_placed_against_the_code_spans_of_its_own_line() {
    assert_eq!(
        neutralized("`![a](b)` ![c](d)"),
        format!("`!{WJ}[a](b)` \\![c](d)")
    );
    assert_eq!(
        neutralized("x\n`![a](b)`\n![c](d)"),
        format!("x\n`!{WJ}[a](b)`\n\\![c](d)")
    );
}

#[test]
fn a_backslash_does_not_keep_a_backtick_from_opening_a_code_span() {
    // getLineCodeSpans pairs backtick runs with no regard to backslashes.
    assert_eq!(neutralized("\\`a ![x](y) `"), format!("\\`a !{WJ}[x](y) `"));
}

/// What Node returns for an image without alt text, `label` its link text.
fn image(label: &str, address: &str) -> String {
    format!("\\![{label}]({address}")
}

#[test]
fn an_image_link_label_is_shortened_to_80_utf16_code_units() {
    // getImageLinkLabel: address.slice(0, 80) and "...", by length as
    // JavaScript counts it.
    let long = "a".repeat(81);
    assert_eq!(
        neutralized(&format!("![]({long})")),
        image(&format!("{}...", "a".repeat(80)), &format!("{long})"))
    );
    let emoji = "😀".repeat(41);
    assert_eq!(
        neutralized(&format!("![]({emoji})")),
        image(&format!("{}...", "😀".repeat(40)), &format!("{emoji})"))
    );
}

#[test]
fn an_image_with_an_empty_address_is_labelled_image() {
    assert_eq!(neutralized("![](<>)"), image("image", "<>)"));
}

#[test]
fn an_image_link_label_is_trimmed_as_javascript_trims() {
    assert_eq!(
        neutralized("![](<\u{feff}a\u{feff}>)"),
        image("a", "<\u{feff}a\u{feff}>)")
    );
}

#[test]
fn an_image_link_label_leaves_out_the_lexer_probe_markers() {
    // getImageLinkLabel takes MARKER_PATTERN out of every address.
    assert_eq!(
        neutralized("![](a\u{e000}1\u{e001}b)"),
        image("ab", "a\u{e000}1\u{e001}b)")
    );
    assert_eq!(
        neutralized("![](\u{e000}\u{e000}1\u{e001})"),
        image("\u{e000}", "\u{e000}\u{e000}1\u{e001})")
    );
}

#[test]
fn a_label_cut_inside_a_surrogate_pair_ends_in_a_replacement_character() {
    // Node's slice(0, 80) keeps a lone high surrogate, which no Rust string
    // holds; U+FFFD is what encoding Node's label as UTF-8 gives.
    let address = format!("{}😀)", "a".repeat(79));
    assert_eq!(
        neutralized(&format!("![]({address}")),
        image(&format!("{}\u{fffd}...", "a".repeat(79)), &address)
    );
}

#[test]
fn an_image_without_alt_text_gets_its_address_as_link_text() {
    // readImageAddress: "<...>" or a run without spaces, an optional title,
    // then ")"; getImageLinkLabel escapes what it read.
    let cases = [
        (" x)", "x"),
        ("<a b>)", "a b"),
        ("x \"t\")", "x"),
        ("a 't')", "a"),
        ("a (t))", "a"),
        ("a\t\"t\"\t)", "a"),
        ("a(b))", "a\\(b\\)"),
        ("<>)", "image"),
    ];
    for (address, label) in cases {
        assert_eq!(
            neutralized(&format!("![]({address}")),
            image(label, address),
            "{address:?}"
        );
    }
}

#[test]
fn an_image_whose_address_cannot_be_read_gets_no_link_text() {
    let cases = [
        "x",
        "a b)",
        "a \"t)",
        "a(b)",
        "<a>",
        "<a<b>)",
        "<a> \"t\" x)",
        "a\\",
    ];
    for address in cases {
        assert_eq!(
            neutralized(&format!("![]({address}")),
            image("", address),
            "{address:?}"
        );
    }
}

#[test]
fn an_image_address_is_read_on_its_line_and_before_the_next_image() {
    assert_eq!(neutralized("![](a\nb)"), "\\![](a\nb)");
    assert_eq!(neutralized("![](a ![](b)"), "\\![](a \\![b](b)");
}

#[test]
fn an_image_address_is_read_no_further_than_2048_utf16_code_units() {
    let shortened = format!("{}...", "a".repeat(80));
    let cases = [
        ("a".repeat(2044), shortened.as_str()),
        (format!("{}😀", "a".repeat(2045)), shortened.as_str()),
        (format!("{}😀", "a".repeat(2046)), ""),
    ];
    for (address, label) in cases {
        let address = format!("{address})");
        assert_eq!(
            neutralized(&format!("![]({address}")),
            image(label, &address)
        );
    }

    // Each "é" is one code unit to Node, however many bytes it takes.
    let address = format!("{}z)", "é".repeat(1100));
    assert_eq!(
        neutralized(&format!("![]({address}")),
        image(&format!("{}...", "é".repeat(80)), &address)
    );
}

#[test]
fn an_image_address_drops_the_backslash_before_punctuation() {
    // ESCAPED_PUNCTUATION_PATTERN; escapeMarkdownInline then escapes again.
    assert_eq!(neutralized("![](a\\_b)"), image("a\\_b", "a\\_b)"));
    assert_eq!(
        neutralized("![](a\\\\\\!b)"),
        image("a\\\\\\!b", "a\\\\\\!b)")
    );
    assert_eq!(neutralized("![](a\\éb)"), image("a\\\\éb", "a\\éb)"));
}

#[test]
fn a_character_across_the_address_scan_limit_is_read_whole() {
    // The emoji's bytes run across byte 2048 after "![](": the scan used to
    // cut the text there and panic. Node reads 2048 code units, which end
    // inside the emoji, so the ")" after it is out of reach: no link text.
    let address = format!("{}😀)", "a".repeat(2047));
    assert_eq!(neutralized(&format!("![]({address}")), image("", &address));
}

#[test]
fn a_task_box_holds_one_utf16_code_unit() {
    // REFERENCE_DEFINITION_PREFIX_PATTERN's [^\]\n] is one code unit to
    // JavaScript: after "[😀] " a "[a]:" defines nothing, so "![a]" with no
    // "](" or "][" after it completes no image.
    assert_eq!(neutralized("[😀] [a]: x\n\n![a]"), "[😀] [a]: x\n\n![a]");
    assert_eq!(neutralized("[é] [a]: x\n\n![a]"), "[é] [a]: x\n\n\\![a]");
}

#[test]
fn a_closing_fence_may_be_indented_up_to_three_spaces() {
    // readClosingFence: past three spaces the line is code in the block.
    assert_eq!(
        neutralized("```\nx\n  ```\n![a](b)"),
        "```\nx\n  ```\n\\![a](b)"
    );
    assert_eq!(
        neutralized("```\nx\n    ```\n![a](b)"),
        "```\nx\n    ```\n![a](b)"
    );
}

#[test]
fn an_escaped_image_opener_is_left_alone() {
    assert_eq!(neutralized("\\![a](b)"), "\\![a](b)");
    // An even run of backslashes escapes nothing.
    assert_eq!(neutralized("\\\\![a](b)"), "\\\\\\![a](b)");
}

#[test]
fn a_mermaid_word_already_after_a_joiner_is_left_alone() {
    let fence = format!("```js {WJ}mermaid\nx\n```");
    assert_eq!(neutralized(&fence), fence);
}

#[test]
fn a_reference_definition_can_complete_an_image_anywhere() {
    // hasPossibleReferenceDefinition: "![a]" alone completes nothing, but
    // with a "[a]:" its line may start with, it may be an image.
    assert_eq!(neutralized("[a]: x\n\n![a]"), "[a]: x\n\n\\![a]");
    assert_eq!(neutralized("> - [a]: x\n\n![a]"), "> - [a]: x\n\n\\![a]");
    assert_eq!(
        neutralized("1. [x] [a]: y\n\n![a]"),
        "1. [x] [a]: y\n\n\\![a]"
    );
    assert_eq!(
        neutralized("[^1]: [a]: x\n\n![a]"),
        "[^1]: [a]: x\n\n\\![a]"
    );
    assert_eq!(neutralized("x\n\n![a]"), "x\n\n![a]");
}

#[test]
fn a_bracket_colon_that_starts_no_definition_completes_nothing() {
    for text in [
        "text [a]: x [b]: y",
        "[a\\]: x",
        "a]b]: x",
        "x]: y",
        "[]] [a]: x",
        "[^a]b]: x",
        "```\n[a]: x\n```",
    ] {
        let markdown = format!("{text}\n\n![a]");
        assert_eq!(neutralized(&markdown), markdown, "{text:?}");
    }
}

#[test]
fn an_edit_inside_a_renamed_language_is_dropped() {
    // applyEdits: the image's backslash falls in text the rename replaced.
    assert_eq!(
        neutralized("```mermaid![x](y)\ncode\n```"),
        "```text\ncode\n```"
    );
}

#[test]
fn a_definition_prefix_may_take_its_whole_line() {
    // REFERENCE_DEFINITION_PREFIX_PATTERN takes all of "- [^a]:", so the
    // label's "[" is inside the prefix and "![x]" may be an image.
    for line in ["[^a]:", "- [^a]:", "> 1. [^a]:"] {
        assert_eq!(
            neutralized(&format!("![x]\n\n{line}")),
            format!("\\![x]\n\n{line}")
        );
    }
}

#[test]
fn a_definition_label_may_open_on_the_line_before_its_colon() {
    // hasPossibleReferenceDefinition reads the prefix of the line the "["
    // is on; "[^a" with no "]" is no footnote label, so the prefix stops
    // right before it.
    for definition in ["[a\nb]: y", "[^a\nb]: y", "- [^a\nb]: y"] {
        assert_eq!(
            neutralized(&format!("![x]\n\n{definition}")),
            format!("\\![x]\n\n{definition}")
        );
    }
    for definition in ["x [a\nb]: y", "x [^a\nb]: y"] {
        assert_eq!(
            neutralized(&format!("![x]\n\n{definition}")),
            format!("![x]\n\n{definition}")
        );
    }
}

#[test]
fn an_angle_bracket_address_with_no_closing_bracket_gives_no_label() {
    // readImageAddress: the ">" must come on the image's line, before the
    // next image.
    assert_eq!(neutralized("![](<a"), "\\![](<a");
    assert_eq!(neutralized("![](<a b\n>)"), "\\![](<a b\n>)");
    assert_eq!(
        neutralized("![](<a ![](b>)"),
        format!("\\![](<a {}", image("b\\>", "b>)"))
    );
}
