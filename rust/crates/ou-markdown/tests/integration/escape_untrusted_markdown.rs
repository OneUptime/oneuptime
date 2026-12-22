//! `neutralize_untrusted_markdown`, checked against what Node's
//! `neutralizeUntrustedMarkdown` (`Common/Utils/Markdown/UntrustedMarkdown.ts`)
//! returns for both short lexed texts (`<= LEXED_TEXT_MAX_LENGTH` UTF-16 code
//! units) and longer unlexed texts (`findWithoutLexing`).

use ou_markdown::{neutralize_untrusted_markdown, LEXED_TEXT_MAX_LENGTH, WORD_JOINER_STR as WJ};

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

// ============================================================================
// Short-text lexed path (<= LEXED_TEXT_MAX_LENGTH UTF-16 code units, #13853)
// ============================================================================

#[test]
fn short_text_lexed_path_demotes_mermaid_fences_in_containers_and_indented() {
    let cases = [
        (
            "Flow:\n\n```mermaid\ngraph TD\n  A-->B\n```",
            "Flow:\n\n```text\ngraph TD\n  A-->B\n```",
        ),
        ("~~~mermaid\ngraph TD\n~~~", "~~~text\ngraph TD\n~~~"),
        ("````mermaid\ngraph TD\n````", "````text\ngraph TD\n````"),
        ("``` mermaid\ngraph TD\n```", "``` text\ngraph TD\n```"),
        (
            "```mermaid {init: {}}\ngraph TD\n```",
            "```text {init: {}}\ngraph TD\n```",
        ),
        ("```Mermaid\ngraph TD\n```", "```text\ngraph TD\n```"),
        ("```mermaid-js\ngraph TD\n```", "```text\ngraph TD\n```"),
        (
            "> ```mermaid\n> graph TD\n> ```",
            "> ```text\n> graph TD\n> ```",
        ),
        (
            "- flow:\n\n  ```mermaid\n  graph TD\n  ```",
            "- flow:\n\n  ```text\n  graph TD\n  ```",
        ),
        (
            "   ```mermaid\n   graph TD\n   ```",
            "   ```text\n   graph TD\n   ```",
        ),
        ("```&#109;ermaid\ngraph TD\n```", "```text\ngraph TD\n```"),
        (
            "```-language-mermaid\ngraph TD\n```",
            "```text\ngraph TD\n```",
        ),
        (
            "> ```mer&#x6D;aid\n> graph TD\n> ```",
            "> ```text\n> graph TD\n> ```",
        ),
        (
            "- ```+language-mermaid\n  graph TD\n  ```",
            "- ```text\n  graph TD\n  ```",
        ),
    ];
    for (input, expected) in cases {
        assert_eq!(neutralize_untrusted_markdown(input), expected, "{input:?}");
        // Idempotent
        assert_eq!(
            neutralize_untrusted_markdown(expected),
            expected,
            "idempotent {input:?}"
        );
    }

    // Mermaid outside a fence's language gets WORD_JOINER invisibly.
    assert_eq!(
        neutralize_untrusted_markdown("```js mermaid\ngraph TD\n```"),
        format!("```js {WJ}mermaid\ngraph TD\n```")
    );
    assert_eq!(
        neutralize_untrusted_markdown("Use ```&#109;ermaid``` fences"),
        format!("Use ```{WJ}&#109;ermaid``` fences")
    );
    assert_eq!(
        neutralize_untrusted_markdown("Text:\n\n    ```mermaid\n    graph\n    ```"),
        format!("Text:\n\n    ```{WJ}mermaid\n    graph\n    ```")
    );
    assert_eq!(
        neutralize_untrusted_markdown(
            "[a]: https://x.example\n    ```mermaid\n    graph TD\n    ```"
        ),
        format!("[a]: https://x.example\n    ```{WJ}mermaid\n    graph TD\n    ```")
    );
}

#[test]
fn short_text_lexed_path_breaks_code_and_html_images_invisibly_and_demotes_real_images() {
    let literal_cases = [
        "Use `![x](https://t.example/p.png)` to embed",
        "Use ``a ` ![x](https://t.example/p.png)`` here",
        "Use `a\n![x](https://t.example/p.png)` here",
        "Run:\n```markdown\n![x](https://t.example/p.png)\n```",
        "Text:\n\n    ![x](https://t.example/p.png)",
        "- item\n\n  ```\n  ![x](https://t.example/p.png)\n  ```",
        "> ```\n> ![x](https://t.example/p.png)\n> ```",
        "<div>\n![x](https://t.example/p.png)\n</div>",
        "[a]: https://x.example\n    ![x](https://t.example/p.png)",
        "See[^1]\n\n[^1]: note\n\n    ![x](https://t.example/p.png)",
    ];
    for input in literal_cases {
        let out = neutralize_untrusted_markdown(input);
        assert!(
            out.contains(&format!("!{WJ}[")),
            "expected joiner in {input:?}, got {out:?}"
        );
        assert_eq!(
            out.replace(WJ, ""),
            input,
            "should read identically for {input:?}"
        );
    }

    // Empty-alt reference images resolve their href from the definition on short texts.
    assert_eq!(
        neutralize_untrusted_markdown("See ![][pic]\n\n[pic]: https://t.example/p.png"),
        "See \\![https://t.example/p.png][pic]\n\n[pic]: https://t.example/p.png"
    );
    assert_eq!(
        neutralize_untrusted_markdown("- [ ] [pic]: https://t.example/p.png\n\n![][pic]"),
        "- [ ] [pic]: https://t.example/p.png\n\n\\![https://t.example/p.png][pic]"
    );
    assert_eq!(
        neutralize_untrusted_markdown("> 1. [x] [pic]: https://t.example/p.png\n\nSee ![pic] here"),
        "> 1. [x] [pic]: https://t.example/p.png\n\nSee \\![pic] here"
    );
    // Raw un-decoded href preserved for inline images.
    assert_eq!(
        neutralize_untrusted_markdown("![](https://t.example/a?x=1&amp;y=2)"),
        "\\![https://t.example/a?x=1&amp;y=2](https://t.example/a?x=1&amp;y=2)"
    );
    // Code beside nested images.
    assert_eq!(
        neutralize_untrusted_markdown(
            "`![kept](https://t.example/k.png)` ![outer ![inner](https://t.example/1.png)](https://t.example/2.png)"
        ),
        format!(
            "`!{WJ}[kept](https://t.example/k.png)` \\![outer \\![inner](https://t.example/1.png)](https://t.example/2.png)"
        )
    );
    // GFM bare URLs containing `![](y)` do not invent an image label.
    assert_eq!(
        neutralize_untrusted_markdown("https://t.example/![](y)"),
        "https://t.example/\\![](y)"
    );
    // Footnote definitions and BOM-prefixed definitions still neutralize images.
    assert_eq!(
        neutralize_untrusted_markdown("See[^1]\n\n[^1]: ![x](https://t.example/p.png)"),
        "See[^1]\n\n[^1]: \\![x](https://t.example/p.png)"
    );
    assert_eq!(
        neutralize_untrusted_markdown("\u{FEFF}[pic]: https://t.example/p.png\n\n![pic]"),
        "\u{FEFF}[pic]: https://t.example/p.png\n\n\\![pic]"
    );
    // Mixed images, diagrams, and mentions together.
    assert_eq!(
        neutralize_untrusted_markdown(
            "<!here> ![](https://t.example/p.png)\n\n```mermaid\ngraph TD\n```\n\n[Verify](https://evil.example) <@U0123ABC>"
        ),
        format!(
            "<{WJ}!here> \\![https://t.example/p.png](https://t.example/p.png)\n\n```text\ngraph TD\n```\n\n[Verify](https://evil.example) <{WJ}@U0123ABC>"
        )
    );
}

#[test]
fn lexed_cutoff_is_exactly_lexed_text_max_length_utf16_units() {
    assert_eq!(LEXED_TEXT_MAX_LENGTH, 1_000);
    let snippet = "> ```&#109;ermaid\n> graph TD\n> ```";
    // Exactly at LEXED_TEXT_MAX_LENGTH UTF-16 units: lexed -> renamed to `text`.
    let pad_at = "a".repeat(LEXED_TEXT_MAX_LENGTH - snippet.len() - 2);
    let at_limit = format!("{pad_at}\n\n{snippet}");
    assert_eq!(at_limit.encode_utf16().count(), LEXED_TEXT_MAX_LENGTH);
    assert_eq!(
        neutralize_untrusted_markdown(&at_limit),
        format!("{pad_at}\n\n> ```text\n> graph TD\n> ```")
    );
    // One UTF-16 unit over LEXED_TEXT_MAX_LENGTH: unlexed -> WORD_JOINER.
    let over_limit = format!("{pad_at}a\n\n{snippet}");
    assert_eq!(over_limit.encode_utf16().count(), LEXED_TEXT_MAX_LENGTH + 1);
    assert_eq!(
        neutralize_untrusted_markdown(&over_limit),
        format!("{pad_at}a\n\n> ```{WJ}&#109;ermaid\n> graph TD\n> ```")
    );
}
