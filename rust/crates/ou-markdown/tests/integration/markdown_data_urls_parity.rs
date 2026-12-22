//! Parity tests ported from Node's `MarkdownDataUrls.test.ts` and
//! `ChatInlineImages.test.ts`.

use ou_markdown::{
    is_data_url, ChatInlineImages, ChatMarkdownPiece, ChatMarkdownSplit, DataUrlUseKind,
    LinkDefinition, MarkdownDataUrls, ParagraphLine, CHAT_IMAGE_PLACEHOLDER,
};

const PNG: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
const JPEG: &str = "/9j/4AAQSkZJRgABAQEASABIAAD/2wBDAP//////////////////////////////////////////////////////////////////////////////////////wgALCAABAAEBAREA/8QAFBABAAAAAAAAAAAAAAAAAAAAAP/aAAgBAQABPxA=";
const WEBP: &str = "UklGRiQAAABXRUJQVlA4IBgAAAAwAQCdASoBAAEAAwA0JaQAA3AA/vuUAAA=";

fn data_url() -> String {
    format!("data:image/png;base64,{PNG}")
}

fn jpeg_data_url() -> String {
    format!("data:image/png;base64,{JPEG}")
}

fn uses_of(markdown: &str) -> Vec<(DataUrlUseKind, String)> {
    MarkdownDataUrls::find(markdown)
        .uses
        .into_iter()
        .map(|u| (u.kind, markdown[u.start..u.end].to_owned()))
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
enum Summary {
    Md(String),
    Img {
        mime: String,
        alt: String,
        fallback: String,
    },
}

fn summarize(split: &ChatMarkdownSplit) -> Vec<Summary> {
    split
        .pieces
        .iter()
        .map(|p| match p {
            ChatMarkdownPiece::Markdown(m) => Summary::Md(m.clone()),
            ChatMarkdownPiece::Image(i) => Summary::Img {
                mime: i.image.mime_type.as_mime_str().to_owned(),
                alt: i.alt_text.clone(),
                fallback: i.fallback_markdown.clone(),
            },
        })
        .collect()
}

fn md(s: &str) -> Summary {
    Summary::Md(s.to_owned())
}

fn img(mime: &str, alt: &str, fallback: &str) -> Summary {
    Summary::Img {
        mime: mime.to_owned(),
        alt: alt.to_owned(),
        fallback: fallback.to_owned(),
    }
}

#[test]
fn markdown_data_urls_inline_reference_autolink_and_definitions() {
    let du = data_url();
    assert!(is_data_url(&du));
    assert!(is_data_url("DATA:text/plain,hi"));
    assert!(!is_data_url("https://example.com/data:x"));
    assert!(!is_data_url(""));

    assert!(!MarkdownDataUrls::may_have_data_url("plain text"));
    assert!(MarkdownDataUrls::may_have_data_url(&format!("![x]({du})")));
    assert!(
        MarkdownDataUrls::find("**bold** and [link](https://example.com)")
            .uses
            .is_empty()
    );

    let single = format!("![Login page]({du})");
    let found = MarkdownDataUrls::find(&single);
    assert_eq!(found.uses.len(), 1);
    let u = &found.uses[0];
    assert_eq!(u.kind, DataUrlUseKind::Image);
    assert_eq!(
        (u.start, u.end, u.top_level_block_end),
        (0, single.len(), single.len())
    );
    assert_eq!(u.url, du);
    assert_eq!(u.text, "Login page");
    assert_eq!(
        u.paragraph_line,
        Some(ParagraphLine {
            start: 0,
            end: single.len(),
            previous_line_end: None,
            next_line_start: None,
            next_line_starts_block: false,
        })
    );
    assert_eq!(u.image.as_ref().map(|i| i.base64.as_str()), Some(PNG));

    // Full, collapsed, shortcut reference images + multi-line definition
    let refs = format!("![Login page][login]\n\n![Login][]\n\n![LOGIN]\n\n[login]: {du}");
    assert_eq!(
        uses_of(&refs),
        vec![
            (DataUrlUseKind::Image, "![Login page][login]".to_owned()),
            (DataUrlUseKind::Image, "![Login][]".to_owned()),
            (DataUrlUseKind::Image, "![LOGIN]".to_owned()),
            (DataUrlUseKind::Definition, format!("[login]: {du}")),
        ]
    );

    let multiline_def = format!("![shot]\n\n[shot]:\n  <{du}>\n  \"The login page\"\n");
    assert_eq!(
        uses_of(&multiline_def),
        vec![
            (DataUrlUseKind::Image, "![shot]".to_owned()),
            (
                DataUrlUseKind::Definition,
                format!("[shot]:\n  <{du}>\n  \"The login page\"")
            ),
        ]
    );

    // Link, autolink, link reference, definition
    let mixed = format!("[Download]({du}), <{du}> and [the shot][s]\n\n[s]: {du}");
    assert_eq!(
        uses_of(&mixed),
        vec![
            (DataUrlUseKind::Link, format!("[Download]({du})")),
            (DataUrlUseKind::Autolink, format!("<{du}>")),
            (DataUrlUseKind::Link, "[the shot][s]".to_owned()),
            (DataUrlUseKind::Definition, format!("[s]: {du}")),
        ]
    );

    // Escaped `!` makes a link of the image.
    assert_eq!(
        uses_of(&format!("\\![x]({du})")),
        vec![(DataUrlUseKind::Link, format!("[x]({du})"))]
    );
}

#[test]
fn markdown_data_urls_never_inside_code_or_raw_html_and_tracks_structure() {
    let du = data_url();
    for hidden in [
        format!("`![x]({du})`"),
        format!("``a ` ![x]({du})``"),
        format!("```\n![x]({du})\n```"),
        format!("```js\n![x]({du})\n```"),
        format!("~~~\n![x]({du})\n~~~"),
        format!("````\n```\n![x]({du})\n`````"),
        format!("```\n![x]({du})"),
        format!("    ![x]({du})"),
        format!("\t![x]({du})"),
        format!("- item\n\n  ```\n  ![x]({du})\n  ```"),
        format!("> ```\n> ![x]({du})\n> ```"),
        format!(">     ![x]({du})"),
        format!("<!-- ![x]({du}) -->"),
        format!("<div>\n![x]({du})\n</div>"),
        format!("a <span title=\"![x]({du})\">text</span>"),
    ] {
        assert!(
            MarkdownDataUrls::find(&hidden).uses.is_empty(),
            "must find no data: URL inside {hidden:?}"
        );
    }

    // Backtick inside HTML attribute does not open a code span.
    assert_eq!(
        uses_of(&format!("<a title=\"`\">x</a> ![y]({du}) `")),
        vec![(DataUrlUseKind::Image, format!("![y]({du})"))]
    );

    // Plain alt text extraction & nested image inside link
    let alt_md = format!("![Login \\*page\\* `code` ![inner](https://e.example/a.png)]({du})");
    assert_eq!(
        MarkdownDataUrls::find(&alt_md).uses[0].text,
        "Login *page* code inner"
    );

    let img_in_link = format!("[![Login]({du})]({du})");
    assert_eq!(
        uses_of(&img_in_link),
        vec![
            (DataUrlUseKind::Link, img_in_link.clone()),
            (DataUrlUseKind::Image, format!("![Login]({du})")),
        ]
    );
    assert_eq!(MarkdownDataUrls::find(&img_in_link).uses[0].text, "Login");
    assert_eq!(
        MarkdownDataUrls::find(&format!("[a <{du}> b]({du})")).uses[0].text,
        "a b"
    );

    // Top-level block end for list, blockquote, and table
    let list = format!("- one ![x]({du})\n- two\n\n  more of two\n\nAfter");
    let quote = format!("> ![x]({du})\n> quoted\nlazy\n\nAfter");
    let table = format!("| a | b |\n|---|---|\n| ![x]({du}) | c |\n| d | e |\n\nAfter");
    for block in [&list, &quote, &table] {
        let u = &MarkdownDataUrls::find(block).uses[0];
        assert_eq!(Some(u.top_level_block_end), block.find("\n\nAfter"));
        assert_eq!(u.paragraph_line, None);
    }

    // next_line_starts_block detection
    let next_starts = |line: &str| {
        MarkdownDataUrls::find(&format!("![x]({du})\n{line}")).uses[0]
            .paragraph_line
            .is_some_and(|pl| pl.next_line_starts_block)
    };
    assert!(!next_starts("Some more text"));
    assert!(next_starts("2. not a list in the paragraph"));
    assert!(next_starts("<span>"));
    assert!(next_starts("a | b"));

    // CRLF and CR line endings
    let crlf = format!("Timeout\r\n![a]({du})\r\n\r\n```\r\n![b]({du})\r\n```\r![c]({du})");
    assert_eq!(
        uses_of(&crlf),
        vec![
            (DataUrlUseKind::Image, format!("![a]({du})")),
            (DataUrlUseKind::Image, format!("![c]({du})")),
        ]
    );
    assert_eq!(
        MarkdownDataUrls::find(&crlf).uses[0]
            .paragraph_line
            .and_then(|pl| pl.previous_line_end),
        Some(7)
    );

    // Other non-data: link definitions
    let defs_md = format!(
        "[docs][d]\n\n[d]: https://docs.example.com\n> [e]: <https://e.example> \"E\"\n\n[s]: {du}"
    );
    assert_eq!(
        MarkdownDataUrls::find(&defs_md).link_definitions,
        vec![
            LinkDefinition {
                start: defs_md.find("[d]:").unwrap_or(0),
                end: defs_md.find("\n> [e]").unwrap_or(0),
                label: "d".to_owned(),
                destination: "https://docs.example.com".to_owned(),
            },
            LinkDefinition {
                start: defs_md.find("[e]:").unwrap_or(0),
                end: defs_md.find("\n\n[s]").unwrap_or(0),
                label: "e".to_owned(),
                destination: "<https://e.example>".to_owned(),
            },
        ]
    );
}

#[test]
fn chat_inline_images_to_text_and_split_full_node_corpus() {
    let du = data_url();
    let jdu = jpeg_data_url();
    let placeholder = "\\[image\\]";
    assert_eq!(CHAT_IMAGE_PLACEHOLDER, "[image]");

    // to_text cases
    assert_eq!(
        ChatInlineImages::to_text(&format!(
            "![Login page][login] and ![login]\n\n[login]: {du}"
        )),
        "Login page and login\n\n"
    );
    assert_eq!(
        ChatInlineImages::to_text(&format!("[Download the shot]({du}) or <{du}>.")),
        format!("Download the shot or {placeholder}.")
    );
    assert_eq!(
        ChatInlineImages::to_text(&format!(
            "![logo](data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=) and ![](data:image/webp;base64,{WEBP})"
        )),
        format!("logo and {placeholder}")
    );
    assert_eq!(
        ChatInlineImages::to_text(&format!("[![Login]({du})](https://example.com/login)")),
        "[Login](https://example.com/login)"
    );
    assert_eq!(
        ChatInlineImages::to_text(&format!("| a | b |\n|---|---|\n| ![x \\| y]({du}) | c |")),
        "| a | b |\n|---|---|\n| x \\| y | c |"
    );

    // split: Incident Created feed
    let feed = format!(
        "#### 🚨 Incident #12 Created:\n\n**Checkout is down**:\n\nTimeout 30000ms exceeded\n![Login page]({du})\n\n🔴 **Incident State**: Created \n\n⚠️ **Severity**: Critical \n\n"
    );
    assert_eq!(
        summarize(&ChatInlineImages::split(&feed)),
        vec![
            md("#### 🚨 Incident #12 Created:\n\n**Checkout is down**:\n\nTimeout 30000ms exceeded"),
            img("image/png", "Login page", "Login page"),
            md("🔴 **Incident State**: Created \n\n⚠️ **Severity**: Critical \n\n"),
        ]
    );

    // split: multi-run template with magic-byte JPEG sniffed over claimed image/png
    let multi_run = [
        "### What the page looked like",
        "**chromium / desktop**: Timeout",
        "",
        &format!("![chromium desktop]({du})"),
        "",
        "**firefox / desktop**: Timeout",
        "",
        &format!("![firefox desktop]({jdu})"),
        "",
    ]
    .join("\n");
    assert_eq!(
        summarize(&ChatInlineImages::split(&multi_run)),
        vec![
            md("### What the page looked like\n**chromium / desktop**: Timeout\n\n"),
            img("image/png", "chromium desktop", "chromium desktop"),
            md("**firefox / desktop**: Timeout\n\n"),
            img("image/jpeg", "firefox desktop", "firefox desktop"),
        ]
    );

    // split: multiple images on one line, mid-sentence, list, quote, table
    assert_eq!(
        summarize(&ChatInlineImages::split(&format!(
            "Before\n\n![a]({du})  ![b]({du})\n\nAfter"
        ))),
        vec![
            md("Before\n\n"),
            img("image/png", "a", "a"),
            img("image/png", "b", "b"),
            md("After"),
        ]
    );
    assert_eq!(
        summarize(&ChatInlineImages::split(&format!(
            "Error\n![shot]({du})\n   and more text"
        ))),
        vec![
            md("Error"),
            img("image/png", "shot", "shot"),
            md("and more text")
        ]
    );
    assert_eq!(
        summarize(&ChatInlineImages::split(&format!(
            "See ![Login]({du}) for details.\nNext line\n\nAfter"
        ))),
        vec![
            md("See Login for details.\nNext line\n\n"),
            img("image/png", "Login", ""),
            md("After"),
        ]
    );
    assert_eq!(
        summarize(&ChatInlineImages::split(&format!(
            "- one ![first]({du})\n- two\n\n  more of two\n- three\n\nAfter"
        ))),
        vec![
            md("- one first\n- two\n\n  more of two\n- three\n\n"),
            img("image/png", "first", ""),
            md("After"),
        ]
    );
    assert_eq!(
        summarize(&ChatInlineImages::split(&format!(
            "> ![q]({du}) said\n\nAfter"
        ))),
        vec![md("> q said\n\n"), img("image/png", "q", ""), md("After")]
    );
    assert_eq!(
        summarize(&ChatInlineImages::split(&format!(
            "| a | b |\n|---|---|\n| x | ![c]({du}) |\n\nAfter"
        ))),
        vec![
            md("| a | b |\n|---|---|\n| x | c |\n\n"),
            img("image/png", "c", ""),
            md("After"),
        ]
    );

    // Ordering of mid-sentence image + standalone image line
    assert_eq!(
        summarize(&ChatInlineImages::split(&format!(
            "Text ![first]({du}) more\n![second]({du})\nlast"
        ))),
        vec![
            md("Text first more"),
            img("image/png", "first", ""),
            img("image/png", "second", "second"),
            md("last"),
        ]
    );

    // Reference image with definition stripped; other link definitions preserved apart.
    let ref_split = ChatInlineImages::split(&format!(
        "See [the docs][d].\n\n![shot]({du})\n\nAnd [again][d].\n\n[d]: https://docs.example.com"
    ));
    assert_eq!(
        summarize(&ref_split),
        vec![
            md("See [the docs][d].\n\n"),
            img("image/png", "shot", "shot"),
            md("And [again][d].\n\n"),
        ]
    );
    assert_eq!(
        ref_split.link_definitions_markdown,
        "[d]: https://docs.example.com"
    );

    // Line that would start a list on its own keeps the image in the paragraph.
    assert_eq!(
        summarize(&ChatInlineImages::split(&format!(
            "Error\n![x]({du})\n2. not a list here"
        ))),
        vec![
            md("Error\nx\n2. not a list here"),
            img("image/png", "x", "")
        ]
    );

    // Hard line break `\` before image line goes; code block's trailing `\` stays.
    assert_eq!(
        summarize(&ChatInlineImages::split(&format!("Error\\\n![x]({du})"))),
        vec![md("Error"), img("image/png", "x", "x")]
    );
    assert_eq!(
        summarize(&ChatInlineImages::split(&format!(
            "    ls \\\n\n![x]({du})"
        ))),
        vec![md("    ls \\\n\n"), img("image/png", "x", "x")]
    );

    // Non-raster SVG mixed with raster images on a standalone line
    assert_eq!(
        summarize(&ChatInlineImages::split(&format!(
            "![a]({du}) ![svg](data:image/svg+xml;base64,PHN2Zz4=) ![b]({du})"
        ))),
        vec![
            img("image/png", "a", "a"),
            md("svg"),
            img("image/png", "b", "b"),
        ]
    );

    // Image inside link vs image inside another image's alt text
    assert_eq!(
        summarize(&ChatInlineImages::split(&format!(
            "[![Login]({du})](https://example.com)"
        ))),
        vec![
            md("[Login](https://example.com)"),
            img("image/png", "Login", "")
        ]
    );
    assert_eq!(
        summarize(&ChatInlineImages::split(&format!(
            "![a ![b]({du}) c]({jdu})"
        ))),
        vec![img("image/jpeg", "a b c", "a b c")]
    );
}
