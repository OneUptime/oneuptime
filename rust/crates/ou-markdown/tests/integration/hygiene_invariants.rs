//! Automated invariant test suites + exhaustive unit/property tests for `ou-markdown`.
//!
//! Includes the four required automated invariants:
//! - `offline_asset_hygiene`
//! - `emails_load_nothing_from_outside`
//! - `huge_text_in_long_running_process`
//! - `feed_and_chat_plain_text_escaped`

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_markdown::*;
use serde_json::json;
use std::collections::HashMap;
use std::time::Instant;

fn sample_png_bytes() -> Vec<u8> {
    vec![
        0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44,
        0x52,
    ]
}

fn sample_jpeg_bytes() -> Vec<u8> {
    vec![
        0xff, 0xd8, 0xff, 0xe0, 0x00, 0x10, 0x4a, 0x46, 0x49, 0x46, 0x00, 0x01,
    ]
}

fn sample_gif_bytes() -> Vec<u8> {
    b"GIF89a\x01\x00\x01\x00\x80\x00\x00\x00\x00\x00".to_vec()
}

fn sample_webp_bytes() -> Vec<u8> {
    b"RIFF\x24\x00\x00\x00WEBPVP8 \x18\x00\x00\x00".to_vec()
}

fn png_data_uri() -> String {
    format!(
        "data:image/png;base64,{}",
        STANDARD.encode(sample_png_bytes())
    )
}

fn jpeg_data_uri() -> String {
    format!(
        "data:image/jpeg;base64,{}",
        STANDARD.encode(sample_jpeg_bytes())
    )
}

fn webp_data_uri() -> String {
    format!(
        "data:image/webp;base64,{}",
        STANDARD.encode(sample_webp_bytes())
    )
}

// ============================================================================
// Required Automated Invariant 1: offline_asset_hygiene
// ============================================================================

#[test]
fn offline_asset_hygiene() {
    let logo_uri = EmailLogo::data_url();
    assert!(logo_uri.starts_with("data:image/png;base64,"));
    assert!(!logo_uri.contains("http://"));
    assert!(!logo_uri.contains("https://"));
    assert!(!logo_uri.contains("cloudinary"));
    assert!(!logo_uri.contains("googleapis"));

    let md = format!(
        "# Incident #42\n\n![screenshot]({})\n\nCheck [status](https://status.example.internal) and <script>alert(1)</script> and [bad](javascript:alert(1))",
        png_data_uri()
    );
    let rendered = render_email_markdown(&md);
    // Raw HTML escaped, javascript: link dropped, no third-party CDN assets injected.
    assert!(rendered.contains("&lt;script&gt;"));
    assert!(!rendered.contains("javascript:"));
    assert!(!rendered.contains("cdn."));
    assert!(!rendered.contains("fonts.googleapis.com"));
    assert!(!rendered.contains("res.cloudinary.com"));

    let email_html =
        format!(r#"<html><body><img src="{logo_uri}" alt="OneUptime" />{rendered}</body></html>"#);
    let fitted = EmailSize::attach_within_limit(&email_html, MAX_EMAIL_BYTES, &[]);
    assert!(!fitted.html.contains("data:image/"));
    assert_eq!(fitted.inline_images.len(), 2);
    assert_eq!(fitted.inline_images[0].file_name, EMAIL_LOGO_FILE_NAME);
    assert!(fitted
        .html
        .contains(&format!("cid:{}", fitted.inline_images[0].content_id)));
    assert!(fitted
        .html
        .contains(&format!("cid:{}", fitted.inline_images[1].content_id)));
}

// ============================================================================
// Required Automated Invariant 2: emails_load_nothing_from_outside
// ============================================================================

#[test]
fn emails_load_nothing_from_outside() -> Result<(), Box<dyn std::error::Error>> {
    let op_logo = to_carried_logo(&sample_png_bytes(), "acme-brand").ok_or("valid logo")?;
    let raw_html = format!(
        r#"<!DOCTYPE html><html><head><style>.h{{display:none}}</style></head><body>
        <img src="{}" alt="OneUptime" />
        <img src="https://ops.internal/branding/logo.png" alt="Acme" />
        <p>Service <strong>Payments</strong> is degraded.</p>
        </body></html>"#,
        EmailLogo::data_url()
    );

    let carried = EmailCarriedLogos::carry(&raw_html, |url| {
        if url == "https://ops.internal/branding/logo.png" {
            Some(op_logo.clone())
        } else {
            None
        }
    });
    assert_eq!(carried.logos.len(), 1);
    assert!(!carried
        .html
        .contains("https://ops.internal/branding/logo.png"));

    let fitted = EmailSize::attach_within_limit(&carried.html, MAX_EMAIL_BYTES, &carried.logos);
    // Zero external http(s):// image/font/script URLs remain anywhere in the final email HTML!
    assert!(!fitted.html.contains("http://"));
    assert!(!fitted.html.contains("https://"));
    assert_eq!(fitted.inline_images.len(), 2);
    for img in &fitted.inline_images {
        assert!(fitted.html.contains(&format!("cid:{}", img.content_id)));
        assert!(img.content_id.ends_with("@oneuptime"));
    }
    Ok(())
}

// ============================================================================
// Required Automated Invariant 3: huge_text_in_long_running_process
// ============================================================================

/// How long a 16 MiB render may take. Linear work takes about a second of CPU in a debug
/// build, and a shared CI machine can stretch that several times over in wall time;
/// anything worse than linear on 16 MiB (n^1.5 is some 7e10 steps) takes minutes, far
/// beyond this.
const HUGE_RENDER_MAX_MILLIS: u128 = 20_000;

#[test]
fn huge_text_in_long_running_process() {
    // 1. Real 16 MiB single-line payload
    let huge_single_line = "a".repeat(16 * 1024 * 1024);
    let t0 = Instant::now();
    let html_line = render_email_markdown(&huge_single_line);
    let dt_line = t0.elapsed();
    assert!(
        dt_line.as_millis() < HUGE_RENDER_MAX_MILLIS,
        "16 MiB single-line render took {:?}, expected fast linear execution",
        dt_line
    );
    assert!(html_line.len() <= MAX_EMAIL_FIELD_HTML_BYTES + EMAIL_TRUNCATED_TEXT_NOTE_HTML.len());

    // 2. Real 16 MiB multi-line log payload
    let log_line = "2026-04-12T12:00:00Z INFO worker=7 request_id=abc123 status=200 ok\n";
    let huge_log = log_line.repeat((16 * 1024 * 1024) / log_line.len());
    let t1 = Instant::now();
    let html_log = render_email_markdown(&huge_log);
    let dt_log = t1.elapsed();
    assert!(
        dt_log.as_millis() < HUGE_RENDER_MAX_MILLIS,
        "16 MiB log payload render took {:?}",
        dt_log
    );
    assert!(html_log.len() <= MAX_EMAIL_FIELD_HTML_BYTES + EMAIL_TRUNCATED_TEXT_NOTE_HTML.len());

    // 3. Adversarial 64 KiB nested quotes, unclosed brackets, emphasis, underscores, backticks
    let adversarial_cases: Vec<(&str, String)> = vec![
        ("nested quotes > ", "> ".repeat(32_768)),
        ("unclosed brackets [", "[a](".repeat(16_384)),
        ("emphasis *", "*a ".repeat(21_845)),
        ("underscores _", "_a ".repeat(21_845)),
        ("backticks `", "`a ".repeat(21_845)),
        ("nested lists", "- ".repeat(16_384)),
        ("short deep nesting <= 2048", "> ".repeat(64)),
    ];

    for (name, payload) in adversarial_cases {
        let start = Instant::now();
        let rendered = render_email_markdown(&payload);
        let elapsed = start.elapsed();
        assert!(
            elapsed.as_millis() < 500,
            "adversarial case '{name}' took {:?}",
            elapsed
        );
        assert!(
            rendered.len() <= MAX_EMAIL_FIELD_HTML_BYTES + EMAIL_TRUNCATED_TEXT_NOTE_HTML.len(),
            "adversarial case '{name}' exceeded field HTML cap"
        );
    }

    // 4. Short text (<= 2048 bytes) deeply nested > 16 STILL triggers SlowMarkdown!
    let short_deep = format!("{}deep", "> ".repeat(20));
    assert!(short_deep.len() <= SLOW_MARKDOWN_MIN_LENGTH);
    let mut held_count = 0usize;
    let guarded = hold_back_slow_markdown(
        &short_deep,
        EMAIL_SLOW_MARKDOWN_LIMITS,
        |_| {
            held_count += 1;
            "HELD".to_owned()
        },
        |s| s.to_owned(),
    );
    assert_eq!(held_count, 1);
    assert_eq!(guarded, "HELD");
}

// ============================================================================
// Required Automated Invariant 4: feed_and_chat_plain_text_escaped
// ============================================================================

#[test]
fn feed_and_chat_plain_text_escaped() {
    let malicious_name =
        "Pay*ments* [click](https://evil.test) ![x](https://trk.test) <!channel> <@U123> `code`";
    let malicious_url = "javascript:alert(1)";
    let safe_url = "https://oneuptime.com/dashboard/monitors/123?a=(1)&b=2";

    // Feed sentence + link text + link address
    let feed = FeedMarkdown::builder()
        .lit("Added **")
        .text(malicious_name)
        .lit("** to [Monitor ")
        .text(malicious_name)
        .lit("](")
        .text(safe_url)
        .lit(") and [Bad](")
        .text(malicious_url)
        .lit(")")
        .build();

    let s = feed.as_str();
    assert!(!s.contains("<!channel>"));
    assert!(s.contains(&format!("<{WORD_JOINER}!channel>")));
    assert!(!s.contains("<@U123>"));
    assert!(s.contains(&format!("<{WORD_JOINER}@U123>")));
    assert!(s.contains("%281%29"));
    assert!(s.contains("](#)"));
    assert!(!s.contains("javascript:"));

    // Embedding an already-safe MarkdownText NEVER double-escapes!
    let nested = FeedMarkdown::builder()
        .lit("Summary: ")
        .markdown(&feed)
        .build();
    assert_eq!(nested.as_str(), format!("Summary: {s}"));

    // Code span & fenced code & fence line contexts + trailing odd backslash guard
    let code_and_fence = FeedMarkdown::template(
        &["Host `", "`\n```", "\n", "\n```\nTail \\", ""],
        &[
            MarkdownArg::Text("web`1 <!here>"),
            MarkdownArg::Text("mermaid;rm -rf"),
            MarkdownArg::Text("```\n<!channel> <https://evil.test|click>"),
            MarkdownArg::Text("*bold*"),
        ],
    );
    let cf = code_and_fence.as_str();
    assert!(cf.contains("`` web`1 <\u{2060}!here> ``"));
    // Fence expanded to 4 backticks because body contains ```
    assert!(cf.contains("````\u{2060}mermaidrm-rf"));
    assert!(cf.contains("````"));
    assert!(cf.contains(&format!("<{WORD_JOINER}https://evil.test|click>")));
    // Trailing odd backslash before value gets WORD_JOINER so it doesn't undo escape!
    assert!(cf.contains(&format!("\\{WORD_JOINER}\\*bold\\*")));

    // MS Teams AI-written breaks `<img` even inside code blocks
    let ai_teams = FeedMarkdown::ai_written_for_teams(
        "```html\n<img src=x>\n```\n```mermaid\ngraph TD\n```\n![trk](https://evil.test/p.png)",
    );
    assert!(ai_teams.as_str().contains(&format!("<{WORD_JOINER}img")));
    assert!(!ai_teams.as_str().contains("```mermaid"));
    assert!(ai_teams.as_str().contains("```text"));
    // Node's neutralizeAiWrittenMarkdown breaks every `](` outside trusted code.
    assert!(ai_teams
        .as_str()
        .contains(&format!("\\![trk]{WORD_JOINER}(https://evil.test/p.png)")));
}

// ============================================================================
// Thorough Unit Coverage Across escape, guards, email, and fit
// ============================================================================

#[test]
fn escape_primitives_and_untrusted_markdown_coverage() {
    // Chat control sequences preserve HTML comments, CDATA, SGML decls, PowerShell <# #>
    let preserved = "<!-- comment --> <![CDATA[x]]> <!DOCTYPE html> <!ENTITY a> <# ps comment #>";
    assert_eq!(neutralize_chat_control_sequences(preserved), preserved);

    // Neutralizes mentions and is idempotent
    let mentions =
        "<!here> <!channel> <!everyone> <!subteam^S123> <!date^123> <@U123> <#C123> <!DOCTYPE1>";
    let once = neutralize_chat_control_sequences(mentions);
    let twice = neutralize_chat_control_sequences(&once);
    assert_eq!(once, twice);
    assert!(!once.contains("<!here>"));
    assert!(!once.contains("<@U123>"));
    assert!(!once.contains("<#C123>"));
    assert!(once.contains(&format!("<{WORD_JOINER}!DOCTYPE1>")));

    // Chat link sequences preserve heredocs & redirects, neutralize links, idempotent
    let links = "<<EOF <file <https://x.test|lbl> <mailto:a@b.c>";
    let l1 = neutralize_chat_link_sequences(links);
    let l2 = neutralize_chat_link_sequences(&l1);
    assert_eq!(l1, l2);
    assert!(l1.contains("<<EOF <file"));
    assert!(l1.contains(&format!("<{WORD_JOINER}https://x.test|lbl>")));
    assert!(l1.contains(&format!("<{WORD_JOINER}mailto:a@b.c>")));

    // escape_markdown_inline & escape_markdown_value
    assert_eq!(escape_markdown_inline("a\r\nb*c_[d]"), "a b\\*c\\_\\[d\\]");
    assert_eq!(
        escape_markdown_value("a\r\nb[c]<d>\\", true),
        "a\nb\\[c\\]\\<d>\\\\"
    );
    assert_eq!(escape_markdown_value("a\rb", false), "a b");

    // markdown_code_span
    assert_eq!(markdown_code_span("   \n  "), "");
    assert_eq!(
        markdown_code_span("2026-01-01T00:00:00Z"),
        "`2026-01-01T00:00:00Z`"
    );
    assert_eq!(markdown_code_span("a``b\n\tc"), "``` a``b c ```");
    assert_eq!(
        markdown_code_span("<img src=1>"),
        format!("`<{WORD_JOINER}img src=1>`")
    );

    // markdown_table_cell
    assert_eq!(markdown_table_cell("a | b"), "a \\| b");
    assert_eq!(markdown_table_cell("a \\| b"), "a \\| b");
    assert_eq!(markdown_table_cell("C:\\\\|x"), "C:\\\\\\|x");
    assert_eq!(markdown_table_cell("end\\"), "end\\\\");
    assert_eq!(markdown_table_cell("l1\r\nl2\rl3\nl4"), "l1 l2 l3 l4");
    assert_eq!(markdown_table_cell("plain"), "plain");

    // SafeHtml
    let sh_trusted = SafeHtml::from_trusted_html("<b>ok</b>");
    let sh_plain = SafeHtml::from_plain_text("a & <b \"c\" 'd'>");
    assert_eq!(sh_trusted.as_str(), "<b>ok</b>");
    assert_eq!(sh_trusted.to_string(), "<b>ok</b>");
    assert_eq!(
        sh_plain.as_ref(),
        "a &amp; &lt;b &quot;c&quot; &#39;d&#39;&gt;"
    );
    assert_eq!(
        sh_plain.into_string(),
        "a &amp; &lt;b &quot;c&quot; &#39;d&#39;&gt;"
    );

    // FeedMarkdown helpers: code, join, bullet_list, numbered_list, link, multiline_text, text_with_code, table cell, line starts
    assert_eq!(FeedMarkdown::code("x").as_str(), "`x`");
    assert_eq!(FeedMarkdown::join(&[], ", ").as_str(), "");
    assert_eq!(
        FeedMarkdown::join(
            &[
                MarkdownArg::Text("a*b"),
                MarkdownArg::Text("checkout_service")
            ],
            ", "
        )
        .as_str(),
        "a\\*b, checkout_service"
    );
    assert_eq!(FeedMarkdown::bullet_list(&[], None).as_str(), "");
    assert_eq!(
        FeedMarkdown::bullet_list(&[], Some("(none)")).as_str(),
        "- (none)"
    );
    assert_eq!(
        FeedMarkdown::bullet_list(
            &[MarkdownArg::Text("# h1"), MarkdownArg::Text("1. item")],
            None
        )
        .as_str(),
        "- \\# h1\n- 1\\. item"
    );
    assert_eq!(FeedMarkdown::numbered_list(&[]).as_str(), "");
    let nl = FeedMarkdown::numbered_list(&[
        NumberedListItem {
            line: MarkdownArg::Text("First"),
            bullets: vec![MarkdownArg::Text("Sub *a*")],
        },
        NumberedListItem {
            line: MarkdownArg::Text("    indented"),
            bullets: vec![],
        },
    ]);
    assert!(nl.as_str().contains("1. First\n   - Sub \\*a\\*"));
    assert!(nl
        .as_str()
        .contains(&format!("2. {WORD_JOINER}    indented")));

    let lnk = FeedMarkdown::link(MarkdownArg::Text("INC-7 &amp; [x]"), "https://a.test/p(1)");
    assert_eq!(
        lnk.as_str(),
        "[INC-7 \\&amp; \\[x\\]](https://a.test/p%281%29)"
    );
    assert_eq!(
        FeedMarkdown::link(MarkdownArg::Text("bad"), "data:text/html,hi").as_str(),
        "[bad](#)"
    );
    assert_eq!(
        FeedMarkdown::link(MarkdownArg::Text("rel"), "/incidents/1").as_str(),
        "[rel](/incidents/1)"
    );
    assert_eq!(
        FeedMarkdown::multiline_text("line1\r\n> quote\n1.07 GB\nhttps://example.com/~ops/_x")
            .as_str(),
        "line1\n\\> quote\n1.07 GB\nhttps://example.com/~ops/_x"
    );
    assert_eq!(
        FeedMarkdown::text_with_code("Run `ls -la` on *host*").as_str(),
        "Run `ls -la` on \\*host\\*"
    );
    assert_eq!(
        FeedMarkdown::text_with_code("unpaired `tick").as_str(),
        "unpaired \\`tick"
    );
    assert_eq!(
        FeedMarkdown::as_markdown("**raw**").trim().as_str(),
        "**raw**"
    );
    assert!(FeedMarkdown::as_markdown("").is_empty());

    // Table row interpolation (Sentence, CodeSpan, LinkAddress)
    let tbl = FeedMarkdown::template(
        &["| ", " | `", "` | [go](", ") |"],
        &[
            MarkdownArg::Text("a | b"),
            MarkdownArg::Text("x | y"),
            MarkdownArg::Text("https://example.com/a|b"),
        ],
    );
    assert!(tbl.as_str().contains("a \\| b"));
    assert!(tbl.as_str().contains("`x \\| y`"));
    assert!(tbl.as_str().contains("https://example.com/a\\|b"));

    // Untrusted Markdown: numeric entity mermaid, empty-alt image, indented code image, trusted fence preserved, reference image
    let untrusted = "```&#109;ermaid\ngraph TD\n```\n\n![](https://tracker.test/pixel.png)\n\n`![code](https://a.test)`\n\n    ![indent](https://b.test)\n\n```\n![inside-fence](https://ok.test)\n```\n\n![ref][r1]\n\n[r1]: https://ref.test";
    let neut = neutralize_untrusted_markdown(untrusted);
    assert!(neut.contains("```text\ngraph TD"));
    assert!(neut.contains("\\![https://tracker.test/pixel.png](https://tracker.test/pixel.png)"));
    assert!(neut.contains(&format!("`!{WORD_JOINER}[code](https://a.test)`")));
    assert!(neut.contains(&format!("    !{WORD_JOINER}[indent](https://b.test)")));
    assert!(neut.contains("![inside-fence](https://ok.test)"));
    assert!(neut.contains("\\![ref][r1]"));
}

#[test]
fn guards_coverage() -> Result<(), Box<dyn std::error::Error>> {
    // InlineImageDataUri magic sniffing & spoof override & SVG rejection
    let spoofed_jpeg_as_png = format!(
        "data:image/png;base64,{}",
        STANDARD.encode(sample_jpeg_bytes())
    );
    let parsed_jpg = parse_inline_image_data_uri(&spoofed_jpeg_as_png).ok_or("sniffed jpeg")?;
    assert_eq!(parsed_jpg.mime_type, InlineImageMimeType::Jpeg);
    assert_eq!(parsed_jpg.file_extension, "jpg");
    assert!(parsed_jpg.data_uri.starts_with("data:image/jpeg;base64,"));

    let gif_uri = format!(
        "data:image/gif;base64,{}",
        STANDARD.encode(sample_gif_bytes())
    );
    assert_eq!(
        parse_inline_image_data_uri(&gif_uri)
            .ok_or("gif")?
            .mime_type,
        InlineImageMimeType::Gif
    );
    assert_eq!(
        parse_inline_image_data_uri(&webp_data_uri())
            .ok_or("webp")?
            .mime_type,
        InlineImageMimeType::Webp
    );

    // SVG and bogus payloads MUST be rejected
    let svg_uri = format!(
        "data:image/svg+xml;base64,{}",
        STANDARD.encode(b"<svg onload=alert(1)/>")
    );
    assert!(parse_inline_image_data_uri(&svg_uri).is_none());
    let svg_as_png = format!(
        "data:image/png;base64,{}",
        STANDARD.encode(b"<svg onload=alert(1)/>")
    );
    assert!(parse_inline_image_data_uri(&svg_as_png).is_none());
    assert!(parse_inline_image_data_uri("data:image/png;base64,not-valid!!!").is_none());
    assert!(parse_inline_image_data_uri("data:image/png;charset=utf-8;base64,AAAA").is_none());
    assert!(is_inline_image_data_uri_prefix("data:image/PNG;base64,"));
    assert!(!is_inline_image_data_uri_prefix(
        "data:image/svg+xml;base64,"
    ));
    assert_eq!(
        get_inline_image_type_of_base64(&STANDARD.encode(sample_png_bytes())),
        Some(InlineImageMimeType::Png)
    );
    assert_eq!(get_inline_image_type_of_base64("!!!"), None);

    // Base64Data holds back runs >= 1024 leaving final 1 char
    let big_b64 = "A".repeat(2_048);
    let md_b64 = format!("![shot](data:image/png;base64,{big_b64}==)");
    let mut held_chunks = Vec::new();
    let held_md = hold_back_base64_data(&md_b64, |s| {
        held_chunks.push(s.to_owned());
        "<TOK>".to_owned()
    });
    assert_eq!(held_chunks.len(), 1);
    assert_eq!(held_chunks[0].len(), 2_047);
    assert_eq!(held_md, "![shot](data:image/png;base64,<TOK>A==)");

    // OverLongText: line holding (including link preservation) and continuation run holding
    assert!(!may_hold_back("short"));
    let long_link = format!("[Run](https://example.com/{})", "x".repeat(70_000));
    let mut link_held = 0;
    let out_link = hold_back_over_long_text(&long_link, |_| {
        link_held += 1;
        "H".to_owned()
    });
    assert!(link_held >= 1);
    assert!(out_link.starts_with("[Run](https://example.com/"));
    assert!(out_link.ends_with(')'));

    assert!(is_continuation_line("ordinary text line"));
    assert!(!is_continuation_line(""));
    assert!(!is_continuation_line("# heading"));
    assert!(!is_continuation_line("1. ordered"));
    assert!(!is_continuation_line("code `span`"));
    assert!(!is_continuation_line("![img](x)"));
    assert!(!is_continuation_line("hard break  "));
    assert!(!is_continuation_line("escape break\\"));

    let mut run_text = String::from("# Header\n");
    for _ in 0..1_200 {
        run_text.push_str("  continuation line with sixty characters of ordinary prose here!\n");
    }
    let mut run_holds = 0;
    let held_run = hold_back_over_long_text(&run_text, |_| {
        run_holds += 1;
        "RUN_HELD".to_owned()
    });
    assert_eq!(run_holds, 1);
    assert!(held_run.contains("  RUN_HELD"));

    // SlowMarkdown surface profiles & code block content holding
    let viewer_tables = format!("| a | b |\n{}\n", "|x".repeat(140));
    let padded_tables = format!("{viewer_tables}{}", "plain ".repeat(400));
    let mut held_lines = 0;
    let _ = hold_back_slow_markdown(
        &padded_tables,
        VIEWER_SLOW_MARKDOWN_LIMITS,
        |_| {
            held_lines += 1;
            "T".to_owned()
        },
        |c| c.to_owned(),
    );
    assert!(held_lines >= 1);

    let big_code = format!(
        "```txt\n{}```\n\n{}",
        "line\n".repeat(2_200),
        "after\n".repeat(10)
    );
    let mut held_code = 0;
    let _ = hold_back_slow_markdown(
        &big_code,
        SLACK_SLOW_MARKDOWN_LIMITS,
        |l| l.to_owned(),
        |_| {
            held_code += 1;
            "CODE".to_owned()
        },
    );
    assert_eq!(held_code, 1);
    assert!(!measure_slow_markdown_runs(&padded_tables, VIEWER_SLOW_MARKDOWN_LIMITS).is_empty());

    // ChatInlineImages split & to_text
    let chat_md = format!(
        "Before\n\n![Login]({})\n\nInline ![Mid]({}) and [bad](data:text/plain,abc) and <data:image/png;base64,abc>\n\n[ref]: https://docs.example.com\n[dref]: data:text/plain,123\n\n```\n![code]({})\n```",
        png_data_uri(),
        jpeg_data_uri(),
        png_data_uri(),
    );
    let split = ChatInlineImages::split(&chat_md);
    assert!(split
        .pieces
        .iter()
        .any(|p| matches!(p, ChatMarkdownPiece::Image(i) if i.alt_text == "Login")));
    assert!(split
        .pieces
        .iter()
        .any(|p| matches!(p, ChatMarkdownPiece::Image(i) if i.alt_text == "Mid")));
    assert_eq!(
        split.link_definitions_markdown,
        "[ref]: https://docs.example.com"
    );
    let as_text = ChatInlineImages::to_text(&chat_md);
    assert!(as_text.contains("Login"));
    assert!(as_text.contains("\\[image\\]"));
    assert!(as_text.contains("```"));

    // MarkdownImageSize & MarkdownVideo
    assert_eq!(parse_markdown_image_width("420"), Some(420));
    assert_eq!(parse_markdown_image_width("10"), None);
    assert_eq!(parse_markdown_image_width("9999"), None);
    assert_eq!(clamp_markdown_image_width(10.0, None, None), 24);
    assert_eq!(clamp_markdown_image_width(9999.0, None, None), 4096);
    assert_eq!(clamp_markdown_image_width(f64::NAN, None, None), 24);
    let sz = parse_markdown_image_size("https://x.test/a.png#icon&width=500");
    assert_eq!(sz.url, "https://x.test/a.png#icon");
    assert_eq!(sz.width, Some(500));
    assert_eq!(
        with_markdown_image_size("https://x.test/a.png#icon", Some(300)),
        "https://x.test/a.png#icon&width=300"
    );
    assert_eq!(
        with_markdown_image_size("https://x.test/a.png#width=300", None),
        "https://x.test/a.png"
    );

    assert!(has_video_file_extension(
        "https://cdn.test/demo.mp4?sig=1#t=5"
    ));
    assert!(!has_video_file_extension("https://cdn.test/image.png"));
    let vid = parse_markdown_video_url("https://x.test/file/abc#video&width=640&t=10");
    assert!(vid.is_video && vid.has_video_fragment && vid.width == Some(640));
    assert_eq!(vid.src, "https://x.test/file/abc#t=10");
    assert!(is_markdown_video_url("https://cdn.test/clip.webm"));
    assert_eq!(
        with_markdown_video_fragment("https://x.test/f"),
        "https://x.test/f#video"
    );
    assert_eq!(
        resolve_video_mime_type(Some("video/webm;codecs=vp9"), None),
        Some("video/webm")
    );
    assert_eq!(
        resolve_video_mime_type(Some("video/x-m4v"), None),
        Some("video/mp4")
    );
    assert_eq!(
        resolve_video_mime_type(Some("application/octet-stream"), Some("a.mov")),
        Some("video/quicktime")
    );
    assert_eq!(
        resolve_video_mime_type(Some("application/pdf"), Some("a.mp4")),
        None
    );
    Ok(())
}

#[test]
fn email_and_plain_text_coverage() -> Result<(), Box<dyn std::error::Error>> {
    // Markdown rendering with tables, lists, video, resized image, quote, code block
    let md = format!(
        "# Title\n\n> Quote\n\n- [x] Done\n- [ ] Todo\n\n1. One\n\n| K | V |\n| :--- | ---: |\n| a | b |\n\n```rust\nfn main() {{}}\n```\n\n![vid](https://cdn.test/demo.mp4#video)\n![pic]({}#width=320 \"Cap\")\n\n~~old~~ *em* **strong** `code`",
        png_data_uri()
    );
    let html = render_email_markdown(&md);
    assert!(html.contains("<h1>Title</h1>"));
    assert!(html.contains("<table cellpadding"));
    assert!(html.contains(r#"class="language-rust""#));
    assert!(html.contains("Watch video") || html.contains("vid"));
    assert!(html.contains("width:320px;"));

    // EmailInlineImages dedup, count cap, leave_out
    let dup_html = format!(
        r#"<img src="{}" alt="A" /><img src="{}" alt="A2" /><img src="{}" alt="B" />"#,
        png_data_uri(),
        png_data_uri(),
        jpeg_data_uri()
    );
    let attached = EmailInlineImages::attach(&dup_html, None);
    assert_eq!(attached.inline_images.len(), 2);
    let capped = EmailInlineImages::attach(
        &dup_html,
        Some(EmailInlineImageLimits {
            max_total_bytes: None,
            max_count: Some(1),
        }),
    );
    assert_eq!(capped.inline_images.len(), 1);
    assert!(capped
        .html
        .contains("B: image too large to include in this email"));
    let left_out = EmailInlineImages::leave_out(&dup_html);
    assert!(left_out.contains("A: image could not be included in this email"));

    // Carried logos reject WebP (for Outlook) & >512KiB
    assert!(to_carried_logo(&sample_webp_bytes(), "logo").is_none());
    assert!(to_carried_logo(&vec![0u8; MAX_CARRIED_LOGO_BYTES + 1], "logo").is_none());
    assert!(
        to_carried_logo(&sample_gif_bytes(), "bad/name")
            .ok_or("gif logo")?
            .file_name
            == "logo.gif"
    );

    // EmailSize cut_html never splits UTF-8, tags, or entities <= 32 chars
    let tricky_html = format!("<p>Hello 🌍 &amp; {}</p>", "<b>word</b>".repeat(30));
    let cut = EmailSize::cut_html(&tricky_html, 150);
    assert!(cut.ends_with(EMAIL_TRUNCATED_TEXT_NOTE_HTML));
    let before_note = cut
        .strip_suffix(EMAIL_TRUNCATED_TEXT_NOTE_HTML)
        .ok_or("note")?;
    assert!(!before_note.ends_with("<b"));
    assert!(!before_note.ends_with("&am"));

    // Record link extraction & truncation note linking
    let mut vars = HashMap::new();
    vars.insert(
        "incidentViewLink".to_owned(),
        "https://oneuptime.com/inc/1".to_owned(),
    );
    let link = EmailSize::get_record_link(&vars);
    assert_eq!(link.as_deref(), Some("https://oneuptime.com/inc/1"));
    let linked = EmailSize::link_truncated_text_notes(&cut, link.as_deref());
    assert!(linked.contains(r#"href="https://oneuptime.com/inc/1""#));

    // EmailPlainText: strips hidden, style, script, head, comments; renders links & tables & labels
    let rich_email = r#"<!DOCTYPE html><html><head><title>Hidden</title><style>body{color:red}</style></head>
        <body><!-- outlook comment -->
        <div style="display: none">Preheader</div>
        <div aria-hidden="true">OneUptime</div>
        <div hidden>Secret</div>
        <script>alert(1)</script>
        <div class="st-DetailCard-label">Severity</div><div>Critical</div>
        <p>Visit <a href="https://example.com/a">Status Page</a> or <a href="https://same.test">https://same.test</a> and <a href="mailto:ops@example.com">Mail</a></p>
        <table><thead><tr><th>Service</th><th>State</th></tr></thead><tbody><tr><td>API</td><td>Up</td></tr></tbody></table>
        <ul><li>First</li><li>Second</li></ul>
        <ol start="3"><li>Third</li></ol>
        <pre>  keep   spaces</pre>
        <img src="cid:123" alt="Screenshot &amp; &#x2713;" />
        <hr />
        </body></html>"#;
    let plain = EmailPlainText::from_html(rich_email, None);
    assert!(!plain.contains("Preheader"));
    assert!(!plain.contains("Hidden"));
    assert!(!plain.contains("Secret"));
    assert!(!plain.contains("alert(1)"));
    assert!(plain.contains("Severity: Critical"));
    assert!(plain.contains("Status Page (https://example.com/a)"));
    assert!(plain.contains("https://same.test"));
    assert!(!plain.contains("(https://same.test)"));
    assert!(plain.contains("Mail (ops@example.com)"));
    assert!(plain.contains("Service | State"));
    assert!(plain.contains("API | Up"));
    assert!(plain.contains("- First"));
    assert!(plain.contains("3. Third"));
    assert!(plain.contains("  keep   spaces"));
    assert!(plain.contains("Screenshot & ✓"));

    let short_plain =
        EmailPlainText::from_html(&format!("<p>{}</p>", "word ".repeat(200)), Some(120));
    assert!(short_plain.ends_with(EMAIL_TRUNCATED_TEXT_NOTE));
    Ok(())
}

#[test]
fn channel_fit_budgets_coverage() -> Result<(), Box<dyn std::error::Error>> {
    // Water-level & single-field fit
    assert_eq!(get_water_level(&[10, 20], 50.0), f64::INFINITY);
    let fitted = fit_texts_to_budget(
        &["short".to_owned(), "x".repeat(500), "y".repeat(500)],
        200,
        |s, _| utf16_len(s),
        |_| TRUNCATED_TEXT_NOTE,
    );
    assert_eq!(fitted[0], "short");
    assert!(fitted[1].ends_with(TRUNCATED_TEXT_NOTE));
    assert!(fitted[2].ends_with(TRUNCATED_TEXT_NOTE));

    // Push text fitting preserves URLs
    let push_fields = vec![
        "Alert Title".to_owned(),
        "body ".repeat(1_000),
        "https://oneuptime.com/incidents/very/long/url/that/must/stay/intact".to_owned(),
    ];
    let fitted_push = fit_push_texts(&push_fields, MAX_PUSH_TEXT_BYTES);
    assert_eq!(fitted_push[2], push_fields[2]);
    let mut total_push_bytes = 0usize;
    for s in &fitted_push {
        total_push_bytes += serde_json::to_string(s)?.len();
    }
    assert!(total_push_bytes <= MAX_PUSH_TEXT_BYTES);

    // Telegram HTML tag-closing & Markdown fallback
    let long_tg_html = format!("<b><i>{} &amp; 🌍</i></b>", "a".repeat(5_000));
    let tg_html = fit_telegram_message(&long_tg_html, Some("HTML"));
    assert_eq!(tg_html.parse_mode.as_deref(), Some("HTML"));
    assert!(tg_html.text.contains("</i></b>"));
    assert!(tg_html.text.contains(TRUNCATED_TEXT_NOTE));

    let long_tg_md = format!("*bold {}*", "z".repeat(5_000));
    let tg_md = fit_telegram_message(&long_tg_md, Some("MarkdownV2"));
    assert_eq!(tg_md.parse_mode, None);
    assert!(utf16_len(&tg_md.text) <= MAX_TELEGRAM_MESSAGE_LENGTH);

    // WhatsApp template never cuts link params
    let mut wa_vars = HashMap::new();
    wa_vars.insert("title".to_owned(), "T".repeat(1_500));
    wa_vars.insert(
        "link".to_owned(),
        "https://oneuptime.com/incidents/42".to_owned(),
    );
    let fitted_wa =
        fit_whatsapp_template_variables("Incident {{title}} — view at {{link}}", &wa_vars);
    assert_eq!(fitted_wa["link"], "https://oneuptime.com/incidents/42");
    assert!(fitted_wa["title"].ends_with(TRUNCATED_NAME_NOTE));
    assert!(fitted_wa["title"].len() < 1_024);

    // Slack table converter, chunking across fenced code blocks, inline image allowlist
    let slack_md = "| Service | Status |\n| --- | --- |\n| API | Down |\n| DB | Up |\n\n```\n| keep | raw |\n```";
    let converted = convert_markdown_tables_for_slack(slack_md);
    assert!(converted.contains("**Service:** API\n**Status:** Down"));
    assert!(converted.contains("| keep | raw |"));

    let big_code_slack = format!("```\n{}```", "log line 1234567890\n".repeat(250));
    let chunks = chunk_slack_section_text(&big_code_slack, SLACK_SECTION_TEXT_MAX_LENGTH);
    assert!(chunks.len() >= 2);
    assert!(chunks[0].ends_with("```"));
    assert!(chunks[1].starts_with("```\n"));

    let png_img = parse_inline_image_data_uri(&png_data_uri()).ok_or("png")?;
    let webp_img = parse_inline_image_data_uri(&webp_data_uri()).ok_or("webp")?;
    assert!(is_slack_inline_image_supported(&png_img));
    assert!(!is_slack_inline_image_supported(&webp_img));
    assert!(is_teams_inline_image_supported(&png_img));
    assert!(!is_teams_inline_image_supported(&webp_img));

    // Microsoft Teams UTF-16 byte counter, incoming webhook max(utf16, utf8), adaptive card fit
    assert_eq!(MicrosoftTeamsMessageSize::get_size_in_bytes("hello"), 10);
    assert_eq!(MicrosoftTeamsMessageSize::get_size_in_bytes("🌍"), 4);
    assert_eq!(
        MicrosoftTeamsMessageSize::get_incoming_webhook_size_in_bytes("漢字"),
        6
    ); // utf8=6 > utf16=4

    let big_card = json!({
        "type": "AdaptiveCard",
        "version": "1.5",
        "body": [
            { "type": "TextBlock", "text": "Short Title" },
            { "type": "TextBlock", "text": "x".repeat(30_000) },
            { "type": "Image", "url": format!("data:image/png;base64,{}", "A".repeat(100_000)) }
        ]
    });
    let fitted_card = MicrosoftTeamsMessageSize::fit_adaptive_card(
        &big_card,
        MICROSOFT_TEAMS_CARD_SIZE_BUDGETS_IN_BYTES[1],
    );
    assert_eq!(fitted_card["body"][0]["text"], "Short Title");
    assert!(fitted_card["body"][1]["text"]
        .as_str()
        .ok_or("str")?
        .ends_with(MICROSOFT_TEAMS_TRUNCATED_TEXT_NOTE));
    assert_eq!(fitted_card["body"][2]["type"], "Image");

    let fitted_md_teams = MicrosoftTeamsMessageSize::fit_markdown_text(
        &"m".repeat(50_000),
        MicrosoftTeamsMessageSize::get_size_in_bytes,
        MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES,
    );
    assert!(
        MicrosoftTeamsMessageSize::get_size_in_bytes(&fitted_md_teams)
            <= MICROSOFT_TEAMS_INCOMING_WEBHOOK_BUDGET_IN_BYTES
    );

    let fitted_txt_teams =
        MicrosoftTeamsMessageSize::fit_text_to_budget(&"line\n".repeat(10_000), 1_000, None);
    assert!(MicrosoftTeamsMessageSize::get_size_in_bytes(&fitted_txt_teams) <= 1_000);
    Ok(())
}

#[test]
fn edge_case_branch_coverage() -> Result<(), Box<dyn std::error::Error>> {
    // ---- escape.rs edge branches ----
    let owned_s = String::from("owned");
    let md_from_args = FeedMarkdown::builder()
        .lit("A")
        .lit("B ")
        .text("x")
        .lit(" ")
        .markdown(&FeedMarkdown::as_markdown("**y**"))
        .build();
    assert_eq!(md_from_args.to_string(), "AB x **y**");
    assert_eq!(md_from_args.as_ref(), "AB x **y**");
    let _owned_md = md_from_args.into_string();

    let arg_str: MarkdownArg<'_> = "hi".into();
    let arg_string: MarkdownArg<'_> = (&owned_s).into();
    let md_val = FeedMarkdown::as_markdown("ok");
    let arg_md: MarkdownArg<'_> = (&md_val).into();
    assert_eq!(
        FeedMarkdown::join(&[arg_str, arg_string, arg_md], " | ").as_str(),
        "hi | owned | ok"
    );
    assert_eq!(FeedMarkdown::template(&[], &[]).as_str(), "");

    // Stand-in char in literal, escaped brackets, nested brackets, balanced parens in URL,
    // tilde fences, unclosed fence, ordered list prefix, blockquote prefix, bare www/http, char refs, control chars
    let complex_tpl = FeedMarkdown::template(
        &[
            "Lit\u{FFFC} \\[esc\\] [outer [inner] ](https://ex.test/a(b)) [",
            "](",
            ") `a``b` `",
            "`\n1) ",
            "   ",
            "\n> ",
            "\n~~~",
            "\n",
            "\n~~~\n~~~txt\n",
            "",
        ],
        &[
            MarkdownArg::Text("lbl &"),
            MarkdownArg::Text("https://ex.test/p\x07 \"'<>\\`"),
            MarkdownArg::Text("code"),
            MarkdownArg::Text("1) item"),
            MarkdownArg::Text("www.example.com http://a.test/~u _x_ &#x1F; &#65; &amp; &"),
            MarkdownArg::Text("- dash"),
            MarkdownArg::Text("rust"),
            MarkdownArg::Text("~~~\ninside"),
            MarkdownArg::Text("unclosed body"),
        ],
    );
    let ct = complex_tpl.as_str();
    assert!(ct.contains("Lit\u{FFFC}"));
    assert!(ct.contains("%07"));
    assert!(ct.contains("~~~~rust"));
    assert!(ct.contains("www.example.com"));
    assert!(ct.contains("http://a.test/~u"));
    assert!(ct.contains("\\&amp;"));

    assert_eq!(FeedMarkdown::as_chat_markdown("plain").as_str(), "plain");
    assert_eq!(FeedMarkdown::written_outside("").as_str(), "");
    assert_eq!(
        FeedMarkdown::ai_written("```\n<https://x.test|a>\n```").as_str(),
        format!("```\n<{WORD_JOINER}https://x.test|a>\n```")
    );

    // Untrusted markdown edge branches: hex mermaid, second mermaid word, blockquote mermaid,
    // raw HTML block breaking trust, marked vs CM fence mismatch, BOM/task/footnote ref defs,
    // empty-alt angle URL, >80-char URL, empty URL, non-completable `![`
    let edge_untrusted = concat!(
        "```&#x6D;ermaid extra mermaid\ngraph TD\n```\n\n",
        "> ```MERMAID\n> A-->B\n> ```\n\n",
        "```\nbody\n```~\n\n",
        "<script>x</script>\n\n",
        "![](<https://angle.test/img.png>)\n\n",
        "![](https://very-long-domain.example.com/path/segment/one/two/three/four/five/six/seven/eight/nine/ten.png)\n\n",
        "![]()\n\n",
        "Wow![sic]\n\n",
        "\u{FEFF}- [x] [^1]: [r]: https://ref.test"
    );
    let edge_neut = neutralize_untrusted_markdown(edge_untrusted);
    assert!(edge_neut.contains("```text extra \u{2060}mermaid"));
    // Short texts (<= LEXED_TEXT_MAX_LENGTH) lex like Node's marked path,
    // renaming a mermaid fence in a blockquote to `text`.
    assert!(edge_neut.contains("> ```text\n> A-->B\n> ```"));
    assert!(edge_neut.contains("\\![https://angle.test/img.png](<https://angle.test/img.png>)"));
    // Node's getImageLinkLabel cuts a long label with "...".
    assert!(edge_neut.contains("...](https://very-long-domain.example.com/"));
    assert!(edge_neut.contains("\\![image]()"));
    // Longer texts (> LEXED_TEXT_MAX_LENGTH) take the unlexed path, inserting
    // WORD_JOINER before `MERMAID` in a blockquote.
    let long_edge = format!("{}\n\n> ```MERMAID\n> A-->B\n> ```", "p".repeat(1_100));
    assert!(neutralize_untrusted_markdown(&long_edge).contains("> ```\u{2060}MERMAID"));

    // Chat control edge: `<!` at end of string, `<` at end of string, `<a` without colon
    assert_eq!(
        neutralize_chat_control_sequences("x<!"),
        format!("x<{WORD_JOINER}!")
    );
    assert_eq!(neutralize_chat_control_sequences("x<"), "x<");
    assert_eq!(neutralize_chat_link_sequences("x<abc"), "x<abc");
    assert_eq!(neutralize_chat_link_sequences("x<"), "x<");

    // ---- guards.rs edge branches ----
    assert_eq!(hold_back_base64_data("short", |_| "X".to_owned()), "short");
    assert_eq!(
        hold_back_base64_data(&"a;notb64,".repeat(300), |_| "X".to_owned()).len(),
        2_700
    );
    assert!(parse_inline_image_data_uri("data:image/png;base64,====").is_none());
    assert!(parse_inline_image_data_uri("data:image/png;base64,abc").is_none());
    assert!(get_inline_image_type_of_base64("AAAA====").is_none());

    // OverLongText: \r line ending, link with title across start cut, shortcut label across start cut,
    // inline link across end cut, emoji cut_to_length
    let cr_long = format!(
        "{} [lbl](https://ex.test/{} \"title\") {}\r\nshort",
        "w ".repeat(505),
        "q".repeat(70_000),
        "z".repeat(200)
    );
    let mut held_over = 0usize;
    let out_cr = hold_back_over_long_text(&cr_long, |_| {
        held_over += 1;
        "H".to_owned()
    });
    assert!(held_over >= 1);
    assert!(out_cr.contains("\r\nshort"));

    let end_link_line = format!(
        "{}[tail](https://ex.test/{})",
        "a".repeat(66_000),
        "b".repeat(500)
    );
    let out_end_link = hold_back_over_long_text(&end_link_line, |_| "M".to_owned());
    assert!(out_end_link.contains("[tail](https://ex.test/"));

    let shortcut_cross = format!("{}[shortlabel]{}", "a".repeat(1_020), "b".repeat(70_000));
    let out_sc = hold_back_over_long_text(&shortcut_cross, |_| "S".to_owned());
    assert!(out_sc.contains("[shortlabel]"));

    let emoji_cut = cut_to_length("hello\n🌍🌍🌍🌍🌍", 9);
    assert!(emoji_cut.len() <= "hello\n🌍🌍🌍🌍🌍".len());

    // SlowMarkdown: greedy multi-run inline work eviction + max_lines eviction + unclosed fence + url literals + ordered list depth
    let multi_slow = format!(
        "1. 1. 1. ok\n\n{}\n\n{}\n\n```\nunclosed code",
        "www.a.test https://b.test a@b.c a_b_c ".repeat(400),
        "p\n".repeat(1500),
    );
    let mut slow_holds = 0usize;
    let _ = hold_back_slow_markdown(
        &multi_slow,
        SlowMarkdownLimits {
            max_inline_work: 50_000,
            max_run_lines: 2_000,
            max_lines: 500,
            max_unit_lines: usize::MAX,
            max_unit_length: usize::MAX,
            max_nesting_depth: 16,
            max_cells_per_line: 128,
            hold_back_code_block_content: true,
            count_url_literals: true,
            count_word_underscores: true,
            count_as_marked: false,
        },
        |_| {
            slow_holds += 1;
            "SLOW".to_owned()
        },
        |_| "C".to_owned(),
    );
    assert!(slow_holds >= 1);

    // ChatInlineImages edge branches
    assert!(ChatInlineImages::split("   \n  ").pieces.is_empty());
    let no_raster = ChatInlineImages::split("Hi [x](data:text/plain,abc)");
    assert_eq!(no_raster.pieces.len(), 1);
    let standalone_no_alt = ChatInlineImages::split(&format!(
        "Intro\n\n![](<{}>)\n\nOutro\n\n![svg](data:image/svg+xml;base64,PHN2Zy8+>)\n\n`![in-code]({})`",
        png_data_uri(),
        png_data_uri()
    ));
    assert!(standalone_no_alt
        .pieces
        .iter()
        .any(|p| matches!(p, ChatMarkdownPiece::Image(i) if i.fallback_markdown == "\\[image\\]")));
    assert_eq!(
        ChatInlineImages::to_text("no data url here"),
        "no data url here"
    );

    // MarkdownImageSize & MarkdownVideo edge branches
    assert_eq!(parse_markdown_image_size("").url, "");
    assert_eq!(
        parse_markdown_image_size("https://a.test/i.png#").width,
        None
    );
    assert_eq!(
        parse_markdown_image_size("https://a.test/i.png#other=1").width,
        None
    );
    assert_eq!(with_markdown_image_size("", Some(100)), "");
    assert_eq!(
        with_markdown_image_size("https://a.test/i.png#", Some(100)),
        "https://a.test/i.png#width=100"
    );
    assert!(!parse_markdown_video_url("").is_video);
    assert!(is_markdown_video_url("oneuptime-uploading-video-123"));
    assert!(is_markdown_video_url("https://a.test/f#video=true"));
    assert_eq!(with_markdown_video_fragment(""), "");
    assert_eq!(
        with_markdown_video_fragment("https://a.test/f#video"),
        "https://a.test/f#video"
    );
    assert_eq!(
        with_markdown_video_fragment("https://a.test/f#"),
        "https://a.test/f#video"
    );
    assert_eq!(
        with_markdown_video_fragment("https://a.test/f#t=5"),
        "https://a.test/f#t=5&video"
    );
    assert!(!has_video_file_extension(""));
    assert!(!has_video_file_extension("https://a.test/.mp4"));
    assert_eq!(
        resolve_video_mime_type(None, Some("clip.ogv")),
        Some("video/ogg")
    );
    assert_eq!(
        resolve_video_mime_type(None, Some("clip.m4v")),
        Some("video/mp4")
    );
    assert_eq!(
        resolve_video_mime_type(None, Some("clip.mp4")),
        Some("video/mp4")
    );
    assert_eq!(resolve_video_mime_type(None, Some("clip.txt")), None);
    assert_eq!(resolve_video_mime_type(None, Some(".mp4")), None);
    assert_eq!(resolve_video_mime_type(None, None), None);

    // ---- email.rs edge branches ----
    assert_eq!(render_email_markdown(""), "");
    let big_png_b64 = format!(
        "{}{}",
        STANDARD.encode(sample_png_bytes()).trim_end_matches('='),
        "A".repeat(1_200)
    );
    let padded_b64 = format!(
        "{}{}",
        big_png_b64,
        "=".repeat((4 - (big_png_b64.len() % 4)) % 4)
    );
    let rich_md = format!(
        "## H2\n### H3\n#### H4\n##### H5\n###### H6\n\n[Link](https://ex.test \"Title\") [Empty]()\n\nline1  \nline2\n---\n\n3. Three\n\n![big](data:image/png;base64,{padded_b64})\n![web](https://img.test/a.png)\n![badimg](ftp://x.test/a.png)\n![badvid](ftp://x.test/a.mp4#video)\n![](https://cdn.test/noname.mp4#video)\n\n```\nplain code\n```"
    );
    let rich_html = render_email_markdown(&rich_md);
    assert!(rich_html.contains("<h2>H2</h2>"));
    assert!(rich_html.contains("<h6>H6</h6>"));
    assert!(rich_html.contains(r#"title="Title""#));
    assert!(rich_html.contains("<ol start=\"3\" style="));
    assert!(rich_html.contains("Watch video"));
    assert!(rich_html.contains("badimg"));

    // Markdown > 1 MiB cap + HTML field > 256 KiB cap
    let over_1mb_md = format!("{}\n", "line-with-short-text-and-breaks ".repeat(35_000));
    let capped_md_html = render_email_markdown(&over_1mb_md);
    assert!(
        capped_md_html.len() <= MAX_EMAIL_FIELD_HTML_BYTES + EMAIL_TRUNCATED_TEXT_NOTE_HTML.len()
    );

    // EmailInlineImages edge branches
    assert!(EmailInlineImages::attach("", None).inline_images.is_empty());
    assert_eq!(EmailInlineImages::leave_out(""), "");
    let attr_variants = format!(
        r#"<img src='{}' alt='S' /><img src={} alt=U /><img src="https://ok.test/x.png" /><img alt="nosrc" />"#,
        png_data_uri(),
        jpeg_data_uri()
    );
    let att_v = EmailInlineImages::attach(&attr_variants, None);
    assert_eq!(att_v.inline_images.len(), 2);
    assert_eq!(
        EmailInlineImages::leave_out(r#"<img src="https://ok.test/x.png" />"#),
        r#"<img src="https://ok.test/x.png" />"#
    );
    assert!(EmailInlineImages::attach_image(
        "not an img",
        &EmailOwnImage {
            data_uri: "bad".to_owned(),
            file_name: "a.png".to_owned()
        }
    )
    .inline_images
    .is_empty());
    assert!(EmailInlineImages::attach_image(
        &format!("<p>{}</p>", png_data_uri()),
        &EmailOwnImage {
            data_uri: png_data_uri(),
            file_name: "a.png".to_owned()
        }
    )
    .inline_images
    .is_empty());

    // EmailCarriedLogos edge branches
    let no_carry = EmailCarriedLogos::carry("<p>no imgs</p>", |_| None);
    assert!(no_carry.logos.is_empty());
    let many_logos_html = (0..5)
        .map(|i| format!(r#"<img src="https://ops.test/logo-{i}.png" />"#))
        .collect::<Vec<_>>()
        .join("");
    let logo_ok = to_carried_logo(&sample_png_bytes(), "ok").ok_or("ok")?;
    let many_carried = EmailCarriedLogos::carry(&many_logos_html, |_| {
        Some(CarriedLogo {
            data_uri: logo_ok.data_uri.clone(),
            file_name: "../bad".to_owned(),
        })
    });
    assert_eq!(many_carried.logos.len(), 1);
    assert_eq!(many_carried.logos[0].file_name, "logo.png");
    let too_long_src = format!(r#"<img src="https://ops.test/{}" />"#, "a".repeat(2_100));
    assert!(
        EmailCarriedLogos::carry(&too_long_src, |_| Some(logo_ok.clone()))
            .logos
            .is_empty()
    );

    // EmailSize partial image fit & over-budget HTML cut dropping logo
    assert_eq!(EmailSize::get_html_size_in_bytes("abc"), 3);
    let mut vars = HashMap::new();
    vars.insert(
        "detailsUrl".to_owned(),
        "https://status.test/inc/1".to_owned(),
    );
    assert_eq!(
        EmailSize::get_record_link(&vars).as_deref(),
        Some("https://status.test/inc/1")
    );
    assert_eq!(EmailSize::get_record_link(&HashMap::new()), None);
    assert_eq!(
        EmailSize::link_truncated_text_notes("<p>hi</p>", None),
        "<p>hi</p>"
    );

    let two_imgs_html = format!(
        r#"<p>Hi</p><img src="{}" alt="One" /><img src="{}" alt="Two" />"#,
        png_data_uri(),
        jpeg_data_uri()
    );
    let partial = EmailSize::attach_within_limit(&two_imgs_html, 125, &[]);
    assert!(partial.was_fitted);

    let tiny_html_cut = EmailSize::attach_within_limit(
        &format!(
            r#"<p>{}</p><img src="{}" />"#,
            "x".repeat(500),
            EmailLogo::data_url()
        ),
        200,
        &[],
    );
    assert!(tiny_html_cut.was_fitted);
    assert!(tiny_html_cut.inline_images.is_empty());

    // EmailPlainText edge branches
    assert_eq!(EmailPlainText::from_html("", None), "");
    let edge_pt = EmailPlainText::from_html(
        r#"<div>&#65; &#x42; &unknown; &amp; &#99999999;</div>
        <a href="https://empty-text.test"></a>
        <a href="javascript:void(0)">ignored</a>
        <table><tr><td>L1</td><td>L2</td></tr></table>
        <table><tr><th>H1</th><th>H2</th></tr><tr><td><p>C1<br/>C2</p></td><td>C3</td></tr></table>
        <p>unclosed <b>bold<p>tail <broken"#,
        None,
    );
    assert!(edge_pt.contains("A B &unknown; & &#99999999;"));
    assert!(edge_pt.contains("https://empty-text.test"));
    assert!(edge_pt.contains("L1 L2"));
    assert!(edge_pt.contains("H1 | H2"));
    assert!(edge_pt.contains("C1 C2 | C3"));

    // ---- fit.rs edge branches ----
    assert_eq!(fit_text_to_length("abcdef", 2, TRUNCATED_TEXT_NOTE), "ab");
    assert_eq!(
        fit_push_texts(
            &[
                "/relative".to_owned(),
                "//proto-rel".to_owned(),
                "body".to_owned()
            ],
            100
        ),
        vec!["/relative", "//proto-rel", "body"]
    );
    let tg_tags_fit = format!("<b>{}</b>", "a".repeat(100));
    assert_eq!(fit_telegram_html(&tg_tags_fit, 102), tg_tags_fit);
    let tg_edge = fit_telegram_html(
        &format!(
            "<b>hi<br/>&amp;&{}; {}<unclosed",
            "a".repeat(40),
            "x".repeat(5_000)
        ),
        100,
    );
    assert!(tg_edge.contains("</b>"));
    let mut wa_rep = HashMap::new();
    wa_rep.insert("a".to_owned(), "A".repeat(700));
    let wa_fitted = fit_whatsapp_template_variables("{{a}} {{a}} {{bad!}} {{unclosed", &wa_rep);
    assert!(wa_fitted["a"].len() < 700);

    assert!(chunk_slack_section_text("", 100).is_empty());
    assert_eq!(chunk_slack_section_text("short", 100), vec!["short"]);
    let giant_line_chunks = chunk_slack_section_text(&"z".repeat(7_000), 3_000);
    assert!(giant_line_chunks.len() >= 3);
    let tbl_esc =
        convert_markdown_tables_for_slack("| A | B |\n| --- | --- |\n| x\\|y | z | extra |");
    assert!(tbl_esc.contains("**A:** x|y"));
    assert!(tbl_esc.contains("extra"));

    let no_body_card = json!({ "type": "AdaptiveCard" });
    assert_eq!(
        MicrosoftTeamsMessageSize::fit_adaptive_card(&no_body_card, 100),
        no_body_card
    );
    assert!(MicrosoftTeamsMessageSize::get_incoming_webhook_json_size_in_bytes(&no_body_card) > 0);
    let tiny_teams =
        MicrosoftTeamsMessageSize::fit_text_to_budget("abcdefghij", 6, Some("TOO_LONG_NOTE"));
    assert!(MicrosoftTeamsMessageSize::get_size_in_bytes(&tiny_teams) <= 6);

    Ok(())
}

#[test]
fn deep_branch_saturation_ou_markdown() -> Result<(), Box<dyn std::error::Error>> {
    // 1. All named HTML entities in EmailPlainText::from_html + nested tags + raw iframe/script/style
    let all_entities = concat!(
        "<p>&amp;&lt;&gt;&quot;&apos;&nbsp;&middot;&copy;&reg;&trade;&hellip;&mdash;&ndash;",
        "&bull;&rarr;&larr;&lsquo;&rsquo;&ldquo;&rdquo;&laquo;&raquo;&times;&deg;&zwnj;&zwj;</p>",
        "<iframe src='x'>hidden iframe</iframe><noscript>ns</noscript><p>after</p>",
        "<table><tr><td>A</td><td>B</td></tr></table>",
        "<ol><li>One</li><li>Two</li></ol>",
        "<div><span></span></div>"
    );
    let plain_ent = EmailPlainText::from_html(all_entities, None);
    assert!(plain_ent.contains("©®™…—–•→←‘’“”«»×°"));
    assert!(!plain_ent.contains("hidden iframe"));
    assert!(plain_ent.contains("1. One"));
    assert!(plain_ent.contains("2. Two"));

    // 2. EmailSize::attach_within_limit when HTML fits with 1 image out of 2 (fewerImages succeeds)
    let img1 = format!(
        "data:image/png;base64,{}",
        STANDARD.encode([sample_png_bytes(), vec![1u8; 400]].concat())
    );
    let img2 = format!(
        "data:image/jpeg;base64,{}",
        STANDARD.encode([sample_jpeg_bytes(), vec![2u8; 400]].concat())
    );
    let two_med =
        format!(r#"<p>Hello</p><img src="{img1}" alt="First" /><img src="{img2}" alt="Second" />"#);
    let fit_one = EmailSize::attach_within_limit(&two_med, 750, &[]);
    assert!(fit_one.was_fitted);
    assert_eq!(fit_one.inline_images.len(), 1);
    assert!(fit_one.html.contains("Second: image too large"));

    // 3. EmailMarkdown: multi-line image alt with soft/hard break, centered table alignment, non-matching HTML tag
    let md_align = "| C |\n| :---: |\n| v |\n\n![alt\nline1  \nline2](https://ex.test/p.png)";
    let h_align = render_email_markdown(md_align);
    assert!(h_align.contains("text-align:center;"));
    assert!(h_align.contains(r#"alt="alt line1 line2""#));

    // 4. Guards OverLongText: inline link with escaped chars and nested parens inside destination across start_cut
    let long_paren_link = format!(
        "[t](https://ex.test/{}(a\\)b){})",
        "x".repeat(1_050),
        "y".repeat(66_000)
    );
    let out_pl = hold_back_over_long_text(&long_paren_link, |_| "P".to_owned());
    assert!(out_pl.contains("[t](https://ex.test/"));

    // OverLongText: line with balanced link in prefix then long tail
    let balanced_prefix = format!(
        "[ok](https://a.test/(1)) {} {}",
        "w ".repeat(500),
        "z".repeat(70_000)
    );
    let out_bp = hold_back_over_long_text(&balanced_prefix, |_| "B".to_owned());
    assert!(out_bp.starts_with("[ok](https://a.test/(1))"));

    // OverLongText: over-long run containing short continuation group (< 1024) + non-continuation lines
    let mut mixed_run = String::new();
    for i in 0..800 {
        mixed_run.push_str(&format!("- list item {i} {}\n", "x".repeat(80)));
        if i % 100 == 0 {
            mixed_run.push_str("short cont\n");
        }
    }
    let out_mr = hold_back_over_long_text(&mixed_run, |_| "R".to_owned());
    assert!(out_mr.contains("short cont"));

    // 5. SlowMarkdown: greedy max_inline_work eviction across multiple medium runs (each < max_inline_work, sum > max_inline_work)
    let mut multi_runs = String::new();
    for _ in 0..10 {
        multi_runs.push_str(&"*a ".repeat(400));
        multi_runs.push_str("\n\n");
    }
    let mut evicted = 0usize;
    let _ = hold_back_slow_markdown(
        &multi_runs,
        SlowMarkdownLimits {
            max_inline_work: 1_500_000,
            max_run_lines: usize::MAX,
            max_lines: usize::MAX,
            max_unit_lines: usize::MAX,
            max_unit_length: usize::MAX,
            max_nesting_depth: 16,
            max_cells_per_line: usize::MAX,
            hold_back_code_block_content: false,
            count_url_literals: false,
            count_word_underscores: false,
            count_as_marked: false,
        },
        |_| {
            evicted += 1;
            "E".to_owned()
        },
        |c| c.to_owned(),
    );
    assert!(evicted >= 1);

    // 6. SlowMarkdown: tilde fenced code block + code block kept as-written when hold_back_code_block_content saves nothing
    let tilde_code = format!("~~~txt\n{}~~~\n\n{}", "ok\n".repeat(50), "p ".repeat(1_100));
    let mut code_held_tilde = 0usize;
    let _ = hold_back_slow_markdown(
        &tilde_code,
        VIEWER_SLOW_MARKDOWN_LIMITS,
        |l| l.to_owned(),
        |_| {
            code_held_tilde += 1;
            "C".to_owned()
        },
    );
    assert_eq!(code_held_tilde, 0);

    // 7. ChatInlineImages: nested brackets, escaped chars, paren in data URI, unclosed fence, multi-line def
    let chat_tricky = format!(
        "A ![alt [1] \\]]({} \"t\") B [lnk](data:text/plain,(a)b) C [unclosed\n\nD ![](data:image/svg+xml;base64,PHN2Zz4=)\n\n```\nunclosed fence ![x]({})",
        png_data_uri(),
        png_data_uri()
    );
    let sp = ChatInlineImages::split(&chat_tricky);
    assert!(sp
        .pieces
        .iter()
        .any(|p| matches!(p, ChatMarkdownPiece::Image(_))));

    // 8. Fit: multi-pass water-level shrink on escaped JSON quotes, Teams fit_markdown_text short text that expands in JSON,
    //    Teams fit_adaptive_card multi-pass shrink, Telegram emoji boundary, Slack chunking with huge line inside code fence
    let quote_heavy = vec!["\"".repeat(300), "short".to_owned()];
    let fit_q = fit_texts_to_budget(
        &quote_heavy,
        150,
        |s, _| serde_json::to_string(s).map_or(s.len(), |j| j.len()),
        |_| TRUNCATED_TEXT_NOTE,
    );
    assert_eq!(fit_q[1], "short");

    let teams_expand = MicrosoftTeamsMessageSize::fit_markdown_text(
        &"\"".repeat(300),
        |s| {
            MicrosoftTeamsMessageSize::get_size_in_bytes(
                &serde_json::to_string(s).unwrap_or_default(),
            )
        },
        800,
    );
    assert!(teams_expand.contains(MICROSOFT_TEAMS_TRUNCATED_TEXT_NOTE));

    let teams_multi_card = json!({
        "type": "AdaptiveCard",
        "version": "1.5",
        "body": [
            { "type": "TextBlock", "text": "\"".repeat(2_000) },
            { "type": "TextBlock", "text": "\"".repeat(2_000) }
        ]
    });
    let fitted_mc = MicrosoftTeamsMessageSize::fit_adaptive_card(&teams_multi_card, 1_500);
    assert!(MicrosoftTeamsMessageSize::get_json_size_in_bytes(&fitted_mc) <= 1_500);

    let tg_emoji = fit_telegram_html(&format!("<b>{}</b>", "🌍".repeat(60)), 100);
    assert!(tg_emoji.contains("</b>"));

    let slack_giant_in_fence = format!("```\n{}\n```", "x".repeat(4_000));
    let sg_chunks = chunk_slack_section_text(&slack_giant_in_fence, 1_000);
    assert!(sg_chunks.len() >= 4);
    assert!(sg_chunks[0].ends_with("```"));

    // 9. Escape: empty-alt with escaped paren in URL, unclosed backticks in read_line_inline, non-matching link `[a]x`
    let esc_edge = FeedMarkdown::template(
        &[
            "`unclosed [notlink]x [bal](a\\)b ",
            ") [",
            "](mailto:ops@ex.test)",
        ],
        &[MarkdownArg::Text("u"), MarkdownArg::Text("lbl")],
    );
    assert!(esc_edge.as_str().contains("mailto:ops@ex.test"));

    let neut_paren_url = neutralize_untrusted_markdown("![](https://ex.test/a(b\\)c).png)");
    assert!(neut_paren_url.starts_with("\\!["));

    Ok(())
}
