//! Targeted edge-case & boundary saturation tests for `ou-markdown`
//! covering inline link/label cuts in `guards.rs`, hard breaks & empty inputs in `email.rs`,
//! iterative scale-down fitting in `fit.rs`, and escape boundary conditions in `escape.rs`.

use ou_markdown::*;

#[test]
fn guards_link_and_unit_boundary_saturation() {
    let hold = |s: &str| format!("[HELD:{}]", s.len());

    // 1. Line where start_cut lands inside an inline link destination `](url)` with delimiter before end_cut.
    let prefix = "a".repeat(2900);
    let url = "x".repeat(400);
    let tail = "z".repeat(4000);
    let link_at_start_cut = format!("{prefix}[click here](https://example.com/{url}) {tail}\r");
    let guarded = hold_back_over_long_text(&link_at_start_cut, hold);
    assert!(guarded.contains("example.com"));
    assert!(guarded.ends_with('\r'));

    // 2. Line where start_cut lands inside a short reference label `[short label]`.
    let ref_prefix = "b".repeat(2990);
    let ref_line = format!("{ref_prefix}[short-ref-label] {}\r", "m".repeat(5000));
    let guarded_ref = hold_back_over_long_text(&ref_line, hold);
    assert!(guarded_ref.contains("[short-ref-label]"));

    // 3. Line where end_cut lands inside an image/inline link `![alt](url)` near the tail.
    let mid = "c".repeat(5000);
    let end_link_line = format!(
        "{mid}![img](https://example.com/{}) {}",
        "p".repeat(1500),
        "q".repeat(1500)
    );
    let guarded_end = hold_back_over_long_text(&end_link_line, hold);
    assert!(!guarded_end.is_empty());

    // 4. Multi-unit list / blockquote run triggering `flush_unit` between consecutive units.
    let mut multi_unit = String::new();
    for i in 0..80 {
        multi_unit.push_str(&format!(
            "- list item {i} with **bold** and _italic_ and `code`\n"
        ));
        multi_unit.push_str(&format!("  continuation line {i} | col1 | col2 | col3\n"));
    }
    let out = hold_back_slow_markdown(&multi_unit, VIEWER_SLOW_MARKDOWN_LIMITS, hold, hold);
    assert!(out.contains("list item 0"));

    // 5. Line ending with link destination terminated by whitespace inside the cut window.
    let space_dest = format!(
        "{}[lbl](https://example.com/a b) {}",
        "d".repeat(2995),
        "e".repeat(5000)
    );
    let out_space = hold_back_over_long_text(&space_dest, hold);
    assert!(!out_space.is_empty());

    // 6. Very large single line with many punctuation & URL literals.
    let noisy = format!(
        "{} https://example.com/{} {}",
        "word_with_underscores ".repeat(400),
        "path/".repeat(400),
        "***___~~~```".repeat(400)
    );
    let out_noisy = hold_back_slow_markdown(&noisy, EMAIL_SLOW_MARKDOWN_LIMITS, hold, hold);
    assert!(!out_noisy.is_empty());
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
