//! Targeted edge-case & boundary saturation tests for `ou-markdown`
//! covering inline link/label cuts in `guards.rs`, hard breaks & empty inputs in `email.rs`,
//! iterative scale-down fitting in `fit.rs`, and escape boundary conditions in `escape.rs`.

use ou_markdown::*;

/// What `hold_back_over_long_text` returns, each held text's token `<H{index}>` in its place,
/// and what it held back.
fn hold_back(text: &str) -> (String, Vec<String>) {
    let mut held = Vec::new();
    let text = hold_back_over_long_text(text, |middle: &str| {
        held.push(middle.to_owned());
        format!("<H{}>", held.len() - 1)
    });
    (text, held)
}

// Each line below is longer than OVER_LONG_LINE_LENGTH, so its middle is held back; each
// expected text is what Node's holdBackOverLongText (Utils/Markdown/OverLongText.ts) returns.

#[test]
fn a_link_address_across_the_start_cut_is_held_back_to_its_closing_parenthesis() {
    let kept = format!(
        "{}[click here](https://example.com/{}",
        "a".repeat(950),
        "x".repeat(41)
    );
    let text = format!("{kept}{}){}\r", "x".repeat(359), "z".repeat(70_000));
    let (out, held) = hold_back(&text);
    assert_eq!(out, format!("{kept}<H0>)<H1>{}\r", "z".repeat(1023)));
    assert_eq!(held, vec!["x".repeat(359), "z".repeat(68_977)]);
}

#[test]
fn a_short_reference_label_across_the_start_cut_stays_in_view() {
    let kept = format!("{}[short-ref-label]", "b".repeat(1015));
    let (out, held) = hold_back(&format!("{kept} {}\r", "m".repeat(70_000)));
    assert_eq!(out, format!("{kept}<H0>{}\r", "m".repeat(1023)));
    assert_eq!(held, vec![format!(" {}", "m".repeat(68_977))]);
}

#[test]
fn an_image_address_across_the_end_cut_keeps_the_image_in_view() {
    let text = format!(
        "{}![img](https://example.com/{}){}",
        "c".repeat(70_000),
        "p".repeat(900),
        "q".repeat(200)
    );
    let (out, held) = hold_back(&text);
    // Node also holds back the address up to the end cut, as a piece of its own; both keep
    // the image's "![img](" and the rest of its address in view.
    assert!(out.starts_with(&format!("{}<H0>![img](", "c".repeat(1024))));
    assert!(out.ends_with(&format!("{}){}", "p".repeat(823), "q".repeat(200))));
    assert_eq!(held[0], "c".repeat(68_976));
}

#[test]
fn a_link_address_across_the_start_cut_ends_at_white_space() {
    let kept = format!(
        "{}[lbl](https://example.com/{}",
        "d".repeat(990),
        "a".repeat(8)
    );
    let text = format!("{kept}{} b) {}", "a".repeat(92), "e".repeat(70_000));
    let (out, held) = hold_back(&text);
    assert_eq!(out, format!("{kept}<H0> <H1>{}", "e".repeat(1024)));
    assert_eq!(
        held,
        vec!["a".repeat(92), format!("b) {}", "e".repeat(68_976))]
    );
}

// What Node's holdBackSlowMarkdown (Utils/Markdown/SlowMarkdown.ts) returns for the same text.

#[test]
fn a_list_of_short_items_is_left_for_the_viewer() {
    let mut list = String::new();
    for i in 0..80 {
        list.push_str(&format!(
            "- list item {i} with **bold** and _italic_ and `code`\n"
        ));
        list.push_str(&format!("  continuation line {i} | col1 | col2 | col3\n"));
    }
    let hold = |s: &str| format!("[HELD:{}]", s.len());
    assert_eq!(
        hold_back_slow_markdown(&list, VIEWER_SLOW_MARKDOWN_LIMITS, hold, hold),
        list
    );
}

#[test]
fn a_line_of_runs_of_emphasis_markers_is_held_back_from_an_email_whole() {
    let noisy = format!(
        "{} https://example.com/{} {}",
        "word_with_underscores ".repeat(400),
        "path/".repeat(400),
        "***___~~~```".repeat(400)
    );
    let hold = |s: &str| format!("[HELD:{}]", s.len());
    assert_eq!(
        hold_back_slow_markdown(&noisy, EMAIL_SLOW_MARKDOWN_LIMITS, hold, hold),
        format!("[HELD:{}]", noisy.len())
    );
}

#[test]
fn email_hard_breaks_empty_attach_and_unquoted_attrs() {
    // Hard break inside plain-text conversion (br, empty leading br, nested divs/p).
    let html_breaks = "<br><p>First line<br/>Second line<br>Third line</p><div>Fourth</div>";
    let plain = EmailPlainText::from_html(html_breaks, None);
    assert!(plain.contains("First line"));
    assert!(plain.contains("Second line"));
    assert!(plain.contains("Third line"));
    assert!(plain.contains("Fourth"));

    // Unquoted HTML attributes in img tag (src=unquoted alt=unquoted).
    let unquoted = r#"<img src=https://ops.internal/logo.png alt=OpsLogo><p>Body</p>"#;
    let carried = EmailCarriedLogos::carry(unquoted, |_| None);
    assert_eq!(carried.logos.len(), 0);
    assert!(carried.html.contains("<p>Body</p>"));

    // Empty / tagless HTML through EmailInlineImages::attach & EmailSize::cut_html.
    let empty_res = EmailInlineImages::attach("", None);
    assert!(empty_res.html.is_empty());
    assert!(empty_res.inline_images.is_empty());

    let no_tags = EmailInlineImages::attach("plain text without angle brackets", None);
    assert_eq!(no_tags.html, "plain text without angle brackets");

    // Inline image with max_count = 0 triggers NOT_TAKEN_REASON notice.
    let tiny_png = format!(r#"<img src="{}" alt="chart one"/>"#, EmailLogo::data_url());
    let capped = EmailInlineImages::attach(
        &tiny_png,
        Some(EmailInlineImageLimits {
            max_total_bytes: Some(1024 * 1024),
            max_count: Some(0),
        }),
    );
    assert!(capped.inline_images.is_empty());
    assert!(capped.html.contains("chart one"));

    // cut_html edge cases: unclosed comment / tiny budget / link note insertion.
    let with_comment = format!("<!-- unclosed comment {}", "a".repeat(200));
    let cut_c = EmailSize::cut_html(&with_comment, 80);
    assert!(cut_c.len() <= 200);
    let cut_p = EmailSize::cut_html("<p>Hello world from OneUptime</p>", 500);
    assert_eq!(cut_p, "<p>Hello world from OneUptime</p>");
}

#[test]
fn fit_iterative_scale_down_and_escape_edge_cases() {
    // Trigger iterative UTF-8 / JSON-escaped expansion scale-down in `fit_texts_to_budget`.
    let tricky = "\"\\\n\t😀".repeat(600);
    let fitted = fit_texts_to_budget(
        std::slice::from_ref(&tricky),
        512,
        |part, _| serde_json::to_string(part).map_or(usize::MAX, |s| s.len()),
        |_| TRUNCATED_TEXT_NOTE,
    );
    assert!(!fitted.is_empty());
    assert!(fitted[0].len() <= 512);

    let teams_size = MicrosoftTeamsMessageSize::get_size_in_bytes(&tricky);
    assert!(teams_size > tricky.len());

    // Escape trailing blank lines / list markers / indented markers.
    let tricky_md =
        "- \n1. \n> \n   \n# Heading\n*bold* _italic_ ~strike~ `code` [link](https://a.test)\n";
    let escaped_inline = escape_markdown_inline(tricky_md);
    assert!(escaped_inline.contains("\\#"));
    let escaped_val = escape_markdown_value(tricky_md, true);
    assert_ne!(escaped_val, tricky_md);
    let chat = neutralize_chat_control_sequences("Hello <@U1> & *bold* > quote");
    assert!(!chat.is_empty());
}

#[test]
fn markdown_data_urls_blocks_inline_and_chat_media_edge_cases() {
    let data_img = EmailLogo::data_url();
    let long_alt = "alt ".repeat(80);
    let md = format!(
        concat!(
            "<!-->\n",
            "<!--->\n",
            "<!-- multi\nline comment -->\n",
            "<?xml\nversion=\"1.0\"?>\n",
            "<!DOCTYPE\nhtml>\n",
            "<![CDATA[\nraw\n]]>\n",
            "<script>\nvar x = '![ignored]({img})';\n</script>\n",
            "<pre>\n![ignored]({img})\n</pre>\n",
            "<style>\nbody {{}}\n</style>\n",
            "<textarea>\n![ignored]({img})\n</textarea>\n",
            "<span disabled data-x=unquoted />\n\n",
            "</span>\n\n",
            "Setext Heading\n===\n\n",
            "Setext Sub\n---\n\n",
            "### ATX Heading ###   \n",
            "### ###\n",
            "***\n",
            "___\n",
            "---\n\n",
            "    indented code ![no]({img})\n\n",
            "```info`with`backtick is not a fence\n",
            "![in_para]({img} \"title with \\\"quote\\\" and \\a\")\n\n",
            "| Col 1 | Col 2 |\n",
            "| :--- | ---: |\n",
            "| a\\|b | ![table_img](<{img}>) |\n\n",
            "1) ordered one\n",
            "2) ordered two\n",
            "- [x] ![task_img]({img})\n",
            "- \n",
            "  -     deeply padded\n\n",
            "Paragraph line\n",
            "2. does not interrupt\n",
            "1.no-space\n",
            "-   \n\n",
            "[empty]() [outer [inner](https://example.com) tail]({img})\n",
            "[<b>bold</b> <https://example.com> <user@example.com> <user@bad-.com> <http://bad space>]({img})\n",
            "![{long_alt}]({img})\n",
            "[ref\\]esc][bad [nested] [ref\\]esc][]\n\n",
            "[ref\\]esc]: <{img}> 'single title'\n",
            "[paren-ref]: {img} (paren title)\n",
            "[dup]: https://a.test (one)\n",
            "[use-paren][paren-ref]\n",
        ),
        img = data_img,
        long_alt = long_alt,
    );

    let uses = MarkdownDataUrls::find(&md).uses;
    assert!(
        uses.len() >= 5,
        "expected data URLs across blocks, tables, tasks, links, and refs, got {}",
        uses.len()
    );

    // ChatInlineImages with CRLF, trailing spaces before hard break, leading blank lines, and multi-line alt.
    let chat_md = format!(
        "\r\n  \r\nIntro line  \\\r\n\r\n![line one\r\nline two]({data_img})\r\n\r\nMiddle text\r\n\r\nTail text\r\n"
    );
    let chat_out = ChatInlineImages::split(&chat_md);
    assert!(
        chat_out
            .pieces
            .iter()
            .any(|p| matches!(p, ChatMarkdownPiece::Image(_))),
        "expected extracted chat image piece"
    );
    assert!(
        chat_out
            .pieces
            .iter()
            .any(|p| matches!(p, ChatMarkdownPiece::Markdown(_))),
        "expected markdown pieces around chat image"
    );
}

#[test]
fn over_long_text_and_slow_markdown_complex_constructs() {
    let filler = "a".repeat(70_000);
    // Autolinks, broken autolinks, empty inline links, raw dest escapes/parens, angle dest,
    // titles with ", ', (, backtick code spans of varying lengths, and bare URLs near cuts.
    let mut rich = String::new();
    rich.push_str("<https://ok.test> <http://bad space> <1:x> <a!b:> []() ");
    rich.push_str("[t](https://ex.test/a\\ b(c) \"ti\\\"tle\" ) ");
    rich.push_str("[t2](<https://ex.test/a\\>b> 'ti\\'tle' ) ");
    rich.push_str("[t3](<bad<angle>) [t4](https://ex.test/u (paren title) ) ");
    rich.push_str("`unclosed ``double`` ```triple``` `still-open ");
    rich.push_str(&filler);
    rich.push_str(" [ref-label][ref-id] ");
    rich.push_str("https://tail.example.com/");
    rich.push_str(&"p".repeat(1200));

    for parser in [OverLongTextParser::Remark, OverLongTextParser::Marked] {
        let mut count = 0usize;
        let out = hold_back_over_long_text_for(
            &rich,
            |middle| {
                count += 1;
                format!("<H{count}:{}>", middle.len())
            },
            parser,
        );
        assert!(
            count >= 1,
            "expected over-long middle to be held for {parser:?}"
        );
        assert!(out.len() < rich.len());
    }

    // Reference link & code span crossing middle_end, plus backslash right at cut boundary.
    let ref_across_end = format!(
        "{}[reference text crossing end {}][ref]{}",
        "x".repeat(69_500),
        "y".repeat(400),
        "z".repeat(800)
    );
    let (out_ref, held_ref) = hold_back(&ref_across_end);
    assert!(!held_ref.is_empty());
    assert!(out_ref.len() < ref_across_end.len());

    let code_across_end = format!(
        "{}``code crossing {}``{}",
        "m".repeat(69_700),
        "n".repeat(400),
        "k".repeat(800)
    );
    let (out_code, held_code) = hold_back(&code_across_end);
    assert!(!held_code.is_empty());
    assert!(out_code.len() < code_across_end.len());

    // Slow markdown HTML blocks (kinds 1-5), non-matching <scriptfoo> & <!123>, fenced code block at EOF,
    // and non-closing fence line with info string.
    let slow_blocks = concat!(
        "<script>\n",
        "```not-a-fence\n",
        "var a = 1;\n",
        "</script>\n\n",
        "<scriptfoo>\n",
        "<!123>\n\n",
        "<!--\ncomment line\n-->\n\n",
        "<?\npi line\n?>\n\n",
        "<![CDATA[\ncdata line\n]]>\n\n",
        "<!DOCTYPE\nhtml>\n\n",
        "```\n",
        "code line\n",
        "```not-closing-info\n",
        "more code\n",
        "```\n\n",
        "~~~\n",
        "unclosed fence ending with newline\n",
    );
    let hold = |s: &str| format!("[HELD:{}]", s.len());
    let slow_out = hold_back_slow_markdown(slow_blocks, VIEWER_SLOW_MARKDOWN_LIMITS, hold, hold);
    assert!(slow_out.contains("unclosed fence ending with newline"));

    // Untrusted markdown lexer & diagram word breaking edge cases.
    assert_eq!(
        ou_markdown::escape::break_diagram_words("plain text without fences"),
        "plain text without fences"
    );
    let broken = ou_markdown::escape::break_diagram_words("```mermaid\ngraph TD;\n```");
    assert_ne!(broken, "```mermaid\ngraph TD;\n```");
    let untrusted = concat!(
        "![`code` ``two``](https://evil.test/img.png)\n",
        "![angle](<https://evil.test/a\\>b.png>)\n",
        "1) ordered paren\n",
        "1234567890. too many digits\n",
        "1.nospace\n\n",
        "[esc\\]label]:\n",
        "  https://evil.test/ref.png\n\n",
        "> [quoted-ref]:\n",
        ">   https://evil.test/q.png\n\n",
        "![use][esc\\]label]\n",
        "![use2][quoted-ref]\n\n",
        "```mermaid\ngraph TD;\n```\n",
    );
    let neutralized = neutralize_untrusted_markdown(untrusted);
    assert!(
        neutralized.contains("https://evil.test/img.png"),
        "{neutralized}"
    );
    assert!(neutralized.contains("\\![use]"), "{neutralized}");
    assert!(neutralized.contains("```text"), "{neutralized}");
    assert!(!neutralized.contains("```mermaid"), "{neutralized}");
}

#[test]
fn link_text_blocks_and_slow_markdown_deep_edge_paths() {
    let data_img = EmailLogo::data_url();

    // Exercise HtmlMatcher inline forms (PI, <!-->, <!--->, <!--c-->, CDATA, <!DOCTYPE>, </tag>,
    // unquoted/single/double attrs, ForwardSearch cache hits) and multi-line link ref labels.
    let inline_html_md = format!(
        concat!(
            "a <?pi x?> b <!--> c <!---> d <!-- mid --> e <![CDATA[raw]]> f <!DOCTYPE html> g </span> ",
            "<a href='x' title=\"y\" data=z/> <not!tag> <!123> ",
            "<!-- unclosed-comment <?unclosed-pi <![CDATA[unclosed <!DOCTYPE-unclosed ",
            "![hit]({img})\n\n",
            "[multi\n  line\tlabel]: <{img}>\n  \"multi\n  title\"\n\n",
            "![use-multi][multi line label]\n",
            "![esc\\]bad\\n][bad]\n",
            "```lang\ninside fenced ![skip]({img})\n```\n",
            "~~~\ninside tilde ![skip]({img})\n~~~\n",
            "Heading\n-------\n",
            "   === not setext\n",
            "> quoted ![q]({img})\n",
            ">   \n",
            "> 1. list in quote ![ql]({img})\n\n",
            "| h1 | h2 |\n| :-: | --- |\n| c1 | c2 | extra |\n| short |\n",
        ),
        img = data_img,
    );
    let found = MarkdownDataUrls::find(&inline_html_md);
    assert!(found.uses.len() >= 4, "got {}", found.uses.len());

    // Over-long text crossing collapsed [label][], full [text][ref], backtick-in-label [text][`bad`],
    // backslash-at-end, unescaped [ in label, and bare www. / ftp:// URLs near middle_end.
    for (suffix_case, prefix_len) in [
        ("[collapsed_ref][] ", 69_750),
        ("[full link text][ref_id] ", 69_740),
        ("[label_with_bt][`code`] ", 69_740),
        ("[nested [bracket]][ref] ", 69_740),
        ("[trailing_esc\\] ", 69_740),
        ("[link with \\] esc](https://ex.test/p) ", 69_740),
        ("www.example.com/path/with/segments ", 69_740),
        ("ftp://files.example.com/archive.tar.gz ", 69_740),
        ("[open_top_label_crossing_end", 69_780),
    ] {
        let input = format!(
            "{}{}{}",
            "a".repeat(prefix_len),
            suffix_case,
            "b".repeat(1_200)
        );
        for parser in [OverLongTextParser::Remark, OverLongTextParser::Marked] {
            let mut held = 0usize;
            let out = hold_back_over_long_text_for(
                &input,
                |m| {
                    held += 1;
                    format!("[H:{held}:{}]", m.len())
                },
                parser,
            );
            assert!(held >= 1, "case {suffix_case} for {parser:?}");
            assert!(out.len() < input.len());
        }
    }

    // Slow markdown adversarial patterns for both Marked and Remark paths:
    // repeated punctuation/emphasis/brackets/pipes/backticks/angles and nested blockquotes.
    let slow_inputs = [
        "*_".repeat(4_000),
        "[(".repeat(4_000),
        "| a ".repeat(4_000),
        "`".repeat(4_000),
        "<a ".repeat(4_000),
        "> ".repeat(500) + "deep quote",
        "1. ".repeat(500) + "deep list",
    ];
    let hold = |s: &str| format!("[HELD:{}]", s.len());
    for s in slow_inputs {
        let _ = hold_back_slow_markdown(&s, VIEWER_SLOW_MARKDOWN_LIMITS, hold, hold);
    }
}
