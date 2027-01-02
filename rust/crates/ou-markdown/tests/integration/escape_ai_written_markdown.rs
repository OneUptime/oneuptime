//! `neutralize_ai_written_markdown` and the `FeedMarkdown` methods built on
//! it, checked against what Node's `neutralizeAiWrittenMarkdown`
//! (`Common/Utils/Markdown/UntrustedMarkdown.ts`) and
//! `FeedMarkdown.aiWrittenForTeams` return for the same text. None of these
//! texts holds an image or a diagram, so Node's lexer, which reads short
//! text, changes nothing in them.

use ou_markdown::{neutralize_ai_written_markdown as ai, FeedMarkdown, WORD_JOINER_STR as WJ};

#[test]
fn a_link_tail_outside_code_is_broken() {
    assert_eq!(ai("[x](y)"), format!("[x]{WJ}(y)"));
    assert_eq!(ai("[x][y]"), format!("[x]{WJ}[y]"));
    assert_eq!(ai("[x]: y"), format!("[x]{WJ}: y"));
    assert_eq!(ai("a]b"), "a]b");
}

#[test]
fn an_html_start_outside_code_is_broken() {
    assert_eq!(ai("a <b>"), format!("a <{WJ}b>"));
    assert_eq!(ai("</a>"), format!("<{WJ}/a>"));
    assert_eq!(ai("<!-- c -->"), format!("<{WJ}!-- c -->"));
    assert_eq!(ai("<?x?>"), format!("<{WJ}?x?>"));
}

#[test]
fn a_less_than_sign_that_starts_no_html_is_left_alone() {
    for text in ["a < b", "<1", "</ a", "x<"] {
        assert_eq!(ai(text), text);
    }
}

#[test]
fn a_less_than_sign_in_any_fenced_code_is_kept() {
    // findFencedCode reads fences after any indentation, and an unclosed
    // fence runs to the end.
    assert_eq!(ai("  ```\n<b>\n```"), "  ```\n<b>\n```");
    assert_eq!(ai("```\n<b>"), "```\n<b>");
    assert_eq!(
        ai("\t~~~\n<b>\n\t~~~\n<c>"),
        format!("\t~~~\n<b>\n\t~~~\n<{WJ}c>")
    );
}

#[test]
fn a_closing_bracket_is_kept_only_in_trusted_code() {
    assert_eq!(ai("```\n[x](y) <b>\n```"), "```\n[x](y) <b>\n```");
    assert_eq!(ai("```\n[x](y)"), "```\n[x](y)");
    // An indented fence is not trusted: not every renderer reads it as one.
    assert_eq!(ai("  ```\n[x](y)\n```"), format!("  ```\n[x]{WJ}(y)\n```"));
}

#[test]
fn a_fence_closes_on_a_long_enough_run_of_its_own_character_alone() {
    assert_eq!(
        ai("~~~\n<b>\n~~~~ \n<c>"),
        format!("~~~\n<b>\n~~~~ \n<{WJ}c>")
    );
    assert_eq!(
        ai("```\n<b>\n~~~\n<c>\n```\n<d>"),
        format!("```\n<b>\n~~~\n<c>\n```\n<{WJ}d>")
    );
    assert_eq!(ai("```\n<b>\n``` x\n<c>"), "```\n<b>\n``` x\n<c>");
}

#[test]
fn a_backtick_fence_with_a_backtick_in_its_info_string_opens_nothing() {
    assert_eq!(ai("``` `x`\n<b>"), format!("``` `x`\n<{WJ}b>"));
}

#[test]
fn chat_sequences_are_broken_everywhere_code_included() {
    assert_eq!(
        ai("```\n<@U1> <https://x.y|z>\n```"),
        format!("```\n<{WJ}@U1> <{WJ}https://x.y|z>\n```")
    );
    assert_eq!(
        ai("a <@U1> <https://x.y|z>"),
        format!("a <{WJ}@U1> <{WJ}https://x.y|z>")
    );
}

#[test]
fn line_endings_come_back_as_line_feeds() {
    assert_eq!(ai("a\r\nb\rc"), "a\nb\nc");
}

#[test]
fn ai_written_is_the_neutralized_text() {
    assert_eq!(
        FeedMarkdown::ai_written("a <b> [x](y)").as_str(),
        format!("a <{WJ}b> [x]{WJ}(y)")
    );
}

#[test]
fn ai_written_for_teams_also_breaks_every_tag_start_in_code() {
    // aiWrittenForTeams: TAG_START_PATTERN, /<(?![\s⁠])/g, over it all.
    assert_eq!(
        FeedMarkdown::ai_written_for_teams("  ```\n<b>\n```").as_str(),
        format!("  ```\n<{WJ}b>\n```")
    );
    assert_eq!(
        FeedMarkdown::ai_written_for_teams("```\n[x](y) <b>\n```").as_str(),
        format!("```\n[x](y) <{WJ}b>\n```")
    );
    assert_eq!(
        FeedMarkdown::ai_written_for_teams("a < b").as_str(),
        "a < b"
    );
}

#[test]
fn a_blank_line_neither_opens_nor_closes_a_fence() {
    // LENIENT_FENCE_PATTERN finds no fence on a blank line: it is code in
    // a block and plain text outside one.
    assert_eq!(
        ai("```\n\n<b>\n```\n\n<i>"),
        format!("```\n\n<b>\n```\n\n<{WJ}i>")
    );
    assert_eq!(ai("```\n  \n<b>\n```"), "```\n  \n<b>\n```");
    assert_eq!(ai("```\n\t\n```\n<b>"), format!("```\n\t\n```\n<{WJ}b>"));
}

/// As the Dashboard's visual editor gets a text that OneUptime AI wrote.
fn in_editor(markdown: &str) -> String {
    FeedMarkdown::ai_written_for_editor(markdown).into_string()
}

#[test]
fn code_that_the_editor_reads_as_code_too_is_kept() {
    for code in [
        "```\n[x](y)\n```",
        "```rust\n[x](y)\n\n[x][y]\n```\n\n``` c_sharp-9 \n[x]: y\n  ```",
        "```\n[x](y)",
    ] {
        assert_eq!(in_editor(code), code);
        assert_eq!(ai(code), code);
    }
    let text = "# Fix\n\n[x](y) <b> ![x](y)\n\n```\n[x](y) <b>\n```\n\n[x](y)";
    assert_eq!(in_editor(text), ai(text));
}

#[test]
fn what_the_editor_reads_as_text_is_broken_in_code_too() {
    // MarkdownConverters.ts opens a block of code after three backticks and a plain language name
    // alone, and ends it at three backticks alone. What it reads otherwise than CommonMark does
    // leaves it in another block, or in none, from there on.
    for (opening, closing) in [
        ("~~~", "~~~"),
        ("````", "````"),
        ("```c++", "```"),
        ("```rust ignore", "```"),
        ("```\n     ```", "```"),
        ("```\n\u{a0}```", "```"),
    ] {
        let code = format!("{opening}\n![x](y) [x][y]\n{closing}");
        assert_eq!(ai(&code), code);
        assert_eq!(
            in_editor(&code),
            format!("{opening}\n![x]{WJ}(y) [x]{WJ}[y]\n{closing}")
        );
        let after = format!("{code}\n\n```\n[x](y)\n```");
        assert!(in_editor(&after).ends_with(&format!("\n\n```\n[x]{WJ}(y)\n```")));
    }
    // A longer fence ends the block, and the editor reads on to the next.
    let code = "```\n[x](y)\n````\n\n```\n[x](y)\n```";
    assert_eq!(ai(code), code);
    assert_eq!(
        in_editor(code),
        format!("```\n[x](y)\n````\n\n```\n[x]{WJ}(y)\n```")
    );
}

/// PostgreSQL keeps no NUL and a browser shows none: what stands on either side of one is side by
/// side once the text is stored.
#[test]
fn nothing_is_hidden_by_a_character_that_is_not_kept() {
    assert_eq!(ai("[x]\0(y)"), format!("[x]{WJ}(y)"));
    assert_eq!(in_editor("<\0b>"), format!("<{WJ}b>"));
    let outside = ou_markdown::neutralize_untrusted_markdown("a !\0[x](y)");
    assert_eq!(
        outside,
        ou_markdown::neutralize_untrusted_markdown("a ![x](y)")
    );
    assert!(!outside.contains(" !["), "{outside}");
    let value = ou_markdown::neutralize_untrusted_value("[x]\0(y)");
    assert_eq!(value, format!("[x]{WJ}(y)"));
}
