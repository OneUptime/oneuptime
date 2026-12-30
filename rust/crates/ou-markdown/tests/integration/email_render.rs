//! `render_email_markdown`: Markdown as the HTML of an email field.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use ou_markdown::guards::{OVER_LONG_LINE_KEPT_LENGTH, OVER_LONG_LINE_LENGTH};
use ou_markdown::{
    render_email_markdown, EmailInlineImages, EMAIL_TRUNCATED_TEXT_NOTE_HTML,
    MAX_EMAIL_FIELD_HTML_BYTES, MAX_INLINE_IMAGE_BYTES, MAX_MARKED_EMAIL_MARKDOWN_LENGTH,
};
use serde_json::Value;

/// Texts with tables and lists, and the HTML Node's email renderer made of each.
const NODE_TABLES_AND_LISTS: &str = include_str!("../fixtures/node_email_tables_and_lists.json");

/// The data: URL of a PNG image of `size` bytes and its first eight.
fn picture_data_url(size: usize) -> String {
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    png.resize(png.len() + size, 0);
    format!("data:image/png;base64,{}", STANDARD.encode(png))
}

/// An inline PNG image's data: URL whose base64 is long enough to be held back from the
/// Markdown parser.
fn screenshot_data_url() -> String {
    picture_data_url(1500)
}

// ---------------------------------------------------------------------------
// What is held back from the parser, and put back.
// ---------------------------------------------------------------------------

#[test]
fn a_token_the_markdown_writes_itself_is_never_put_back() {
    // Written like the token of the screenshot held back before it - with a character
    // reference, or the marks themselves - it put the screenshot's data back in its place:
    // a few bytes of Markdown, each a copy of megabytes of held text.
    let data_url = screenshot_data_url();
    for forged in ["&#xE010;HELD0&#xE011;", "\u{E010}HELD0\u{E011}"] {
        let html = render_email_markdown(&format!("![s]({data_url})\n\n{forged}"));
        assert_eq!(html.matches(&data_url).count(), 1, "{forged}");
        assert!(
            html.ends_with("<p>\u{E010}HELD0\u{E011}</p>\n"),
            "{forged}: {}",
            &html[html.len().saturating_sub(80)..]
        );
    }
}

#[test]
fn a_token_mark_with_no_close_after_it_is_text() {
    let data_url = screenshot_data_url();
    let html = render_email_markdown(&format!("![s]({data_url}) \u{E010}HELD"));
    assert!(html.contains(&format!(r#"<img src="{data_url}""#)));
    assert!(html.ends_with(" \u{E010}HELD</p>\n"));
}

#[test]
fn a_token_close_with_no_open_before_it_is_text() {
    let data_url = screenshot_data_url();
    assert_eq!(
        render_email_markdown(&format!("![s]({data_url}) a\u{E011}b")),
        format!(
            "<p><img src=\"{data_url}\" alt=\"s\" style=\"max-width:100%;height:auto;\" /> a\u{E011}b</p>\n"
        )
    );
}

#[test]
fn markdown_cut_at_its_longest_never_shows_part_of_a_token() {
    // The middle of the over-long line is held back: its token starts 5 bytes before the
    // Markdown is cut, and goes whole, never as "\u{E010}HELD...".
    let markdown = format!(
        "{}{}\n\nafter\n",
        "\n".repeat(MAX_MARKED_EMAIL_MARKDOWN_LENGTH - OVER_LONG_LINE_KEPT_LENGTH - 5),
        "a".repeat(70_000)
    );
    assert_eq!(
        render_email_markdown(&markdown),
        format!(
            "<p>{}</p>\n{EMAIL_TRUNCATED_TEXT_NOTE_HTML}",
            "a".repeat(OVER_LONG_LINE_KEPT_LENGTH)
        )
    );
}

#[test]
fn a_bracket_before_a_line_of_wide_characters_renders_as_text() {
    // 90,031 bytes, but 30,031 UTF-16 code units: nothing is held back, as in Node. Its "["
    // once had the end of a label looked for inside a character, which killed the process.
    let markdown = format!("{}[{}", "a".repeat(30), "中".repeat(30000));
    assert_eq!(
        render_email_markdown(&markdown),
        format!("<p>{markdown}</p>\n")
    );
}

#[test]
fn an_over_long_line_of_wide_characters_renders_as_written() {
    // Its middle is held back from the parser and put back, as in Node.
    let markdown = format!("{}[{}", "a".repeat(30), "中".repeat(70_000));
    assert_eq!(
        render_email_markdown(&markdown),
        format!("<p>{markdown}</p>\n")
    );
}

// ---------------------------------------------------------------------------
// What the parser reads, as HTML.
// ---------------------------------------------------------------------------

#[test]
fn an_html_block_is_shown_as_text() {
    assert_eq!(
        render_email_markdown("<div>\nhi\n</div>"),
        "&lt;div&gt;\nhi\n&lt;/div&gt;"
    );
}

#[test]
fn a_table_column_is_aligned_only_as_its_delimiter_row_says() {
    let html = render_email_markdown("| a | b | c | d |\n|---|:-:|--:|:--|\n| 1 | 2 | 3 | 4 |");
    // A column that says nothing starts where its text does: on the right in an Arabic email.
    for (cells, align) in [
        (["a</th>", "1</td>"], "text-align:left;text-align:start;"),
        (
            ["b</th>", "2</td>"],
            "word-break:break-word;text-align:center;",
        ),
        (
            ["c</th>", "3</td>"],
            "word-break:break-word;text-align:right;",
        ),
        (
            ["d</th>", "4</td>"],
            "word-break:break-word;text-align:left;",
        ),
    ] {
        for cell in cells {
            assert!(
                html.contains(&format!(r#"{align}">{cell}"#)),
                "{cell}: {html}"
            );
        }
    }
}

#[test]
fn tables_and_lists_carry_the_inline_styles_of_nodes_emails(
) -> Result<(), Box<dyn std::error::Error>> {
    let cases: Vec<Value> = serde_json::from_str(NODE_TABLES_AND_LISTS)?;
    assert_eq!(cases.len(), 9);
    for case in &cases {
        let text = |key: &'static str| case[key].as_str().ok_or(key);
        // Whether a task is done is text here, which every mail client shows and the plain text
        // part keeps. Node's checkbox is a form field.
        let node = text("html")?
            .replace(r#"<input checked="" disabled="" type="checkbox">"#, "[x]")
            .replace(r#"<input disabled="" type="checkbox">"#, "[ ]");
        // What is said beyond Node's: the side the text starts on, and what a link opens.
        let ours = render_email_markdown(text("markdown")?)
            .replace("text-align:start;", "")
            .replace(r#" rel="noopener noreferrer""#, "");
        assert_eq!(ours, node, "{}", text("name")?);
    }
    Ok(())
}

/// Asserts that `html` ends everything it starts.
fn assert_closed(html: &str) {
    for tag in [
        "table", "thead", "tbody", "tr", "th", "td", "ul", "ol", "li", "p",
    ] {
        let starts =
            html.matches(&format!("<{tag}>")).count() + html.matches(&format!("<{tag} ")).count();
        assert_eq!(html.matches(&format!("</{tag}>")).count(), starts, "{tag}");
    }
}

#[test]
fn a_table_too_long_for_an_email_is_cut_and_ended() {
    // Left open, it took the rest of the email - its button, its footer - into its last cell.
    let rows = "| web-01 | down | 10:42 |\n".repeat(3000);
    let html = render_email_markdown(&format!("| Host | State | Since |\n|---|---|---|\n{rows}"));
    assert!(html.len() <= MAX_EMAIL_FIELD_HTML_BYTES, "{}", html.len());
    assert!(
        html.len() > MAX_EMAIL_FIELD_HTML_BYTES / 2,
        "{}",
        html.len()
    );
    assert!(html.ends_with(&format!(
        "</tr></tbody></table>{EMAIL_TRUNCATED_TEXT_NOTE_HTML}"
    )));
    assert_closed(&html);

    let items = "- Impact\n  - EU customers cannot pay\n".repeat(3000);
    let html = render_email_markdown(&items);
    assert!(html.len() <= MAX_EMAIL_FIELD_HTML_BYTES, "{}", html.len());
    assert!(html.ends_with(&format!("</ul>{EMAIL_TRUNCATED_TEXT_NOTE_HTML}")));
    assert_closed(&html);
}

#[test]
fn a_text_too_long_for_an_email_keeps_the_pictures_of_the_part_it_shows() {
    let (before, after) = (picture_data_url(1500), picture_data_url(3000));
    let huge = picture_data_url(MAX_INLINE_IMAGE_BYTES);
    let log = "10:42 web-01 is down\n\n".repeat(20_000);
    let html = render_email_markdown(&format!(
        "![Before]({before})\n\n![After]({after})\n\n![All]({huge})\n\n{log}![Last]({before})"
    ));
    for (alt, picture) in [("Before", &before), ("After", &after)] {
        let shown = format!(r#"<img src="{picture}" alt="{alt}""#);
        assert_eq!(html.matches(&shown).count(), 1, "{alt}");
    }
    // One that is too large in itself still says so.
    assert_eq!(html.matches("too large to include").count(), 1);
    assert!(html.contains("[All: image too large to include in this email]"));
    assert!(!html.contains("Last"));
    assert!(html.ends_with(EMAIL_TRUNCATED_TEXT_NOTE_HTML));
    assert_closed(&html);

    // It goes out with both pictures, and its text has all the room there is.
    let sent = EmailInlineImages::attach(&html, None);
    assert_eq!(sent.inline_images.len(), 2);
    let size = sent.html.len();
    assert!(size <= MAX_EMAIL_FIELD_HTML_BYTES, "{size}");
    assert!(size > MAX_EMAIL_FIELD_HTML_BYTES * 9 / 10, "{size}");
}

#[test]
fn a_cut_leaves_no_part_of_a_picture() {
    let picture = screenshot_data_url();
    let html = render_email_markdown(&format!(
        "{}[s]: {picture}\n",
        "![Shot][s]\n\n".repeat(4000)
    ));
    let whole = format!(r#"<img src="{picture}" alt="Shot""#);
    let shown = html.matches("<img").count();
    assert!((1000..4000).contains(&shown), "{shown}");
    assert_eq!(html.matches(&whole).count(), shown);
    assert!(!html.contains("cid:"));
    assert!(html.ends_with(EMAIL_TRUNCATED_TEXT_NOTE_HTML));
    assert_closed(&html);
}

#[test]
fn an_image_shown_for_thousands_of_references_does_not_fill_the_memory() {
    // 200 MB of HTML from some 140 KB of Markdown.
    let mut png = vec![0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    png.extend([0u8; 75_000]);
    let markdown = format!(
        "{}\n[s]: data:image/png;base64,{}\n",
        "- ![Shot][s]\n".repeat(2000),
        STANDARD.encode(png)
    );
    let html = render_email_markdown(&markdown);
    assert!(html.len() < 33 * 1024 * 1024, "{}", html.len());
    assert!(html.starts_with("<ul"));
    assert!(html.ends_with(&format!("</li></ul>{EMAIL_TRUNCATED_TEXT_NOTE_HTML}")));
    assert_closed(&html);
}

#[test]
fn a_thematic_break_is_a_rule() {
    assert_eq!(
        render_email_markdown("a\n\n---\n\nb"),
        "<p>a</p>\n<hr />\n<p>b</p>\n"
    );
}

#[test]
fn an_image_from_anywhere_but_the_web_is_its_alt_text() {
    assert_eq!(
        render_email_markdown("![x](javascript:alert(1))"),
        "<p>x</p>\n"
    );
    assert_eq!(
        render_email_markdown("![](javascript:alert(1))"),
        "<p></p>\n"
    );
}

#[test]
fn an_address_that_stands_by_itself_is_a_link() {
    let link = |address: &str, shown: &str| {
        format!(r#"<a href="{address}" rel="noopener noreferrer">{shown}</a>"#)
    };
    let linked = |address: &str| link(address, address);
    for (markdown, html) in [
        (
            "Destination: https://api.example.com/v1/health_check?a=1&b=2.",
            format!(
                "Destination: {}.",
                linked("https://api.example.com/v1/health_check?a=1&amp;b=2")
            ),
        ),
        (
            "(HTTP://example.com/a_(b)), www.example.com!",
            format!(
                "({}), {}!",
                linked("HTTP://example.com/a_(b)"),
                link("http://www.example.com", "www.example.com")
            ),
        ),
        (
            "**https://example.com**\nhttps://example.com/b<br>",
            format!(
                "<strong>{}</strong>\n{}&lt;br&gt;",
                linked("https://example.com"),
                linked("https://example.com/b")
            ),
        ),
    ] {
        assert_eq!(
            render_email_markdown(markdown),
            format!("<p>{html}</p>\n"),
            "{markdown}"
        );
    }
}

#[test]
fn the_words_after_an_address_in_a_very_long_line_are_not_part_of_it() {
    // The middle of such a line is held back from the parser, here from inside the address on.
    let words = "y ".repeat(OVER_LONG_LINE_LENGTH);
    for before in (OVER_LONG_LINE_KEPT_LENGTH - 24..=OVER_LONG_LINE_KEPT_LENGTH).step_by(4) {
        let line = format!("{} https://example.com/a {words}", "x".repeat(before));
        let html = render_email_markdown(&line);
        assert!(html.len() < line.len() + 200, "{before}: {}", html.len());
    }
}

#[test]
fn an_address_in_code_in_a_link_or_escaped_is_no_link_of_its_own() {
    for markdown in [
        "`https://example.com`",
        "```\nhttps://example.com\n```",
        "    https://example.com",
        "![https://example.com](https://example.com/a.png)",
        "https:\\//example.com",
        // The address goes on after the escaped bracket: a link would lead to its beginning.
        "https://example.com/a\\[1\\]",
        "https://example.com/*a*",
        "https://, www. and http://?",
        "awww.example",
    ] {
        let html = render_email_markdown(markdown);
        assert!(!html.contains("<a "), "{markdown}: {html}");
    }
    assert_eq!(
        render_email_markdown("[https://example.com](https://example.com/a)"),
        "<p><a href=\"https://example.com/a\" rel=\"noopener noreferrer\">https://example.com</a></p>\n"
    );
}

#[test]
fn alt_text_keeps_the_words_of_its_emphasis() {
    assert_eq!(
        render_email_markdown("![*bold* move](https://x.y/a.png)"),
        "<p><img src=\"https://x.y/a.png\" alt=\"bold move\" style=\"max-width:100%;height:auto;\" /></p>\n"
    );
}

#[test]
fn text_of_many_token_opens_before_one_close_renders_in_linear_time() {
    // 100,000 opens of the Markdown's own, then one close: each open was searched from to
    // that close, 80 GB of reading for 800 KB of Markdown - some 12 seconds of a worker's
    // time. It takes milliseconds now; seconds are left for a slow machine.
    let line = "\u{E010}HELD ".repeat(50);
    let markdown = format!(
        "![s]({})\n\n{}\u{E011}\n",
        screenshot_data_url(),
        format!("{line}\n").repeat(2000)
    );
    let started = std::time::Instant::now();
    let html = render_email_markdown(&markdown);
    let took = started.elapsed();
    assert!(took.as_secs() < 4, "{took:?}");
    // Over the field's 256 KiB, so the text is cut. The screenshot before it stays.
    let start = format!(
        "<p><img src=\"{}\" alt=\"s\" style=\"max-width:100%;height:auto;\" /></p>\n<p>{}",
        screenshot_data_url(),
        "\u{E010}HELD \u{E010}HELD "
    );
    assert!(html.starts_with(&start));
    assert!(html.ends_with(EMAIL_TRUNCATED_TEXT_NOTE_HTML));
}

#[test]
fn over_long_video_url_is_restored_before_video_detection() {
    // An over-long token (>2,000 chars) inside an image/video destination is held back by
    // hold_back_over_long_text; restoring it before parse_markdown_video_url ensures it still
    // renders as a "Watch video" anchor rather than a broken <img> tag.
    let long_token = "a".repeat(2_500);
    let url = format!("https://cdn.example.com/clips/demo.mp4?sig={long_token}#oneuptime-video");
    let html = render_email_markdown(&format!("![Demo clip]({url})"));
    assert!(
        html.contains(r#"<a href="https://cdn.example.com/clips/demo.mp4?sig="#),
        "expected Watch video anchor for over-long video URL, got: {html}"
    );
    assert!(
        html.contains(">Demo clip</a>"),
        "expected alt label in video anchor, got: {html}"
    );
    assert!(
        !html.contains("<img"),
        "over-long video URL must not fall back to <img>: {html}"
    );
}

#[test]
fn reference_definitions_past_markdown_cut_still_resolve_links_and_screenshots() {
    let shot = screenshot_data_url();
    let filler = "10:42 service healthy\n\n".repeat(MAX_MARKED_EMAIL_MARKDOWN_LENGTH / 20);
    assert!(filler.len() > MAX_MARKED_EMAIL_MARKDOWN_LENGTH);
    let markdown = format!(
        "[See runbook][runbook]\n\n![Incident screenshot][shot]\n\n[Docs][]\n\n[Shortcut]\n\n\
         {filler}\n\
         [runbook]: https://ops.example.com/runbook \"Primary runbook\"\n\
         [shot]: {shot}\n\
         [docs]: https://docs.example.com\n\
         [shortcut]: https://short.example.com\n"
    );

    let html = render_email_markdown(&markdown);
    assert!(
        html.contains(
            r#"<a href="https://ops.example.com/runbook" title="Primary runbook" rel="noopener noreferrer">See runbook</a>"#
        ),
        "expected full reference link from past cut, got: {}",
        &html[..html.len().min(600)]
    );
    assert!(
        html.contains(&format!(
            r#"<img src="{shot}" alt="Incident screenshot" style="max-width:100%;height:auto;" />"#
        )),
        "expected reference screenshot from past cut, got: {}",
        &html[..html.len().min(600)]
    );
    assert!(
        html.contains(r#"<a href="https://docs.example.com" rel="noopener noreferrer">Docs</a>"#),
        "expected collapsed reference link from past cut"
    );
    assert!(
        html.contains(
            r#"<a href="https://short.example.com" rel="noopener noreferrer">Shortcut</a>"#
        ),
        "expected shortcut reference link from past cut"
    );
    assert!(!html.contains("[See runbook][runbook]"));
    assert!(!html.contains("![Incident screenshot][shot]"));
    assert!(html.ends_with(EMAIL_TRUNCATED_TEXT_NOTE_HTML));

    let attached = EmailInlineImages::attach(&html, None);
    assert_eq!(attached.inline_images.len(), 1);
    assert!(attached.html.len() <= MAX_EMAIL_FIELD_HTML_BYTES);
}

#[test]
fn reference_definitions_in_blockquotes_lists_and_block_rules_past_cut_follow_commonmark() {
    let shot = screenshot_data_url();
    let filler = "log line ok\n\n".repeat(MAX_MARKED_EMAIL_MARKDOWN_LENGTH / 10);
    assert!(filler.len() > MAX_MARKED_EMAIL_MARKDOWN_LENGTH);
    let markdown = format!(
        "[Mixed Case][MY   REF]\n\n\
         ![Quoted Shot][Q-SHOT]\n\n\
         [Listed][list-ref]\n\n\
         [First Wins][dup]\n\n\
         [First After Cut][dup2]\n\n\
         [In Code][code-def]\n\n\
         [In Para][para-def]\n\n\
         [dup]: https://example.com/before-cut\n\n\
         {filler}\n\
         > [my ref]: https://example.com/quoted\n\n\
         > > [q-shot]: {shot}\n\n\
         - [list-ref]: https://example.com/listed\n\n\
         [dup]: https://example.com/after-cut\n\
         [dup2]: https://example.com/first-after-cut\n\
         [dup2]: https://example.com/second-after-cut\n\n\
         ```\n[code-def]: https://evil.example.com/code\n```\n\n\
         paragraph line that blocks definition\n[para-def]: https://evil.example.com/para\n"
    );

    let html = render_email_markdown(&markdown);
    assert!(
        html.contains(
            r#"<a href="https://example.com/quoted" rel="noopener noreferrer">Mixed Case</a>"#
        ),
        "blockquote definition with case/whitespace normalization should resolve"
    );
    assert!(
        html.contains(&format!(
            r#"<img src="{shot}" alt="Quoted Shot" style="max-width:100%;height:auto;" />"#
        )),
        "nested blockquote screenshot definition should resolve"
    );
    assert!(
        html.contains(
            r#"<a href="https://example.com/listed" rel="noopener noreferrer">Listed</a>"#
        ),
        "list-item definition should resolve"
    );
    assert!(
        html.contains(
            r#"<a href="https://example.com/before-cut" rel="noopener noreferrer">First Wins</a>"#
        ),
        "definition before cut must beat later definition after cut"
    );
    assert!(
        html.contains(
            r#"<a href="https://example.com/first-after-cut" rel="noopener noreferrer">First After Cut</a>"#
        ),
        "first definition after cut must beat later duplicates"
    );
    assert!(
        !html.contains("https://evil.example.com/code") && html.contains("[In Code][code-def]"),
        "definition inside fenced code block must not resolve"
    );
    assert!(
        !html.contains("https://evil.example.com/para") && html.contains("[In Para][para-def]"),
        "definition interrupting a paragraph must not resolve"
    );
    assert!(!html.contains("<blockquote>"));
    assert!(!html.contains("<ul"));
}

#[test]
fn cut_never_splits_a_reference_definition_or_inline_image_and_handles_crlf() {
    // Use blank-line-separated short lines so OverLongText does not collapse them into a single
    // held token, ensuring step3 itself straddles MAX_MARKED_EMAIL_MARKDOWN_LENGTH.
    let line = "abcdefghij\n\n";

    // 1. Reference definition straddling MAX_MARKED_EMAIL_MARKDOWN_LENGTH.
    let intro = "[See target][split-def]\n\n";
    let pad_lines = line.repeat((MAX_MARKED_EMAIL_MARKDOWN_LENGTH - intro.len() - 20) / line.len());
    let split_def_md = format!(
        "{intro}{pad_lines}[split-def]: https://example.com/full/path/past/the/one-mib-boundary\n"
    );
    assert!(split_def_md.len() > MAX_MARKED_EMAIL_MARKDOWN_LENGTH);
    let html = render_email_markdown(&split_def_md);
    assert!(
        html.contains(
            r#"<a href="https://example.com/full/path/past/the/one-mib-boundary" rel="noopener noreferrer">See target</a>"#
        ),
        "split reference definition must resolve to its complete URL, got: {}",
        &html[..html.len().min(400)]
    );

    // 2. Inline image straddling MAX_MARKED_EMAIL_MARKDOWN_LENGTH.
    let shot = screenshot_data_url();
    let img_prefix_pad = line.repeat((MAX_MARKED_EMAIL_MARKDOWN_LENGTH - 24) / line.len());
    let split_img_md = format!("{img_prefix_pad}![SplitShot]({shot})\n\nafter\n");
    let img_html = render_email_markdown(&split_img_md);
    assert!(
        !img_html.contains("![SplitShot](data:image/"),
        "inline image split by cut must not leak raw Markdown"
    );

    // 3. CRLF line endings past MAX_MARKED_EMAIL_MARKDOWN_LENGTH.
    let crlf_filler = "status ok\r\n\r\n".repeat(MAX_MARKED_EMAIL_MARKDOWN_LENGTH / 10);
    let crlf_md = format!(
        "[CRLF link][crlf-ref]\r\n\r\n{crlf_filler}\r\n[crlf-ref]: https://example.com/crlf\r\n"
    );
    let crlf_html = render_email_markdown(&crlf_md);
    assert!(
        crlf_html.contains(
            r#"<a href="https://example.com/crlf" rel="noopener noreferrer">CRLF link</a>"#
        ),
        "CRLF markdown past cut must still resolve reference definitions"
    );
}

#[test]
fn many_shortcut_references_with_definitions_past_cut_do_not_leak_raw_markdown() {
    let mut refs = String::new();
    let mut defs = String::new();
    for i in 0..400 {
        refs.push_str(&format!("[ref-{i:03}] "));
        defs.push_str(&format!("[ref-{i:03}]: https://example.com/item/{i:03}\n"));
    }
    refs.push_str("[Bad][bad-js]\n\n");
    defs.push_str("[bad-js]: javascript:alert(1)\n");
    let filler = "log entry ok\n\n".repeat(MAX_MARKED_EMAIL_MARKDOWN_LENGTH / 10);
    let markdown = format!("{refs}{filler}\n{defs}");

    let started = std::time::Instant::now();
    let html = render_email_markdown(&markdown);
    let took = started.elapsed();
    assert!(took.as_secs() < 4, "took too long: {took:?}");

    for i in [0, 1, 199, 399] {
        let expected = format!(
            r#"<a href="https://example.com/item/{i:03}" rel="noopener noreferrer">ref-{i:03}</a>"#
        );
        assert!(
            html.contains(&expected),
            "missing resolved shortcut ref-{i:03}"
        );
    }
    assert!(
        !html.contains("[ref-000]") && !html.contains("[ref-399]"),
        "shortcut references must not leak as raw Markdown"
    );
    assert!(
        !html.contains("javascript:") && !html.contains("[Bad][bad-js]") && html.contains("Bad"),
        "disallowed reference URL should show link text only, not raw Markdown"
    );
    assert!(html.ends_with(EMAIL_TRUNCATED_TEXT_NOTE_HTML));
}
