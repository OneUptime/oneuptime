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
