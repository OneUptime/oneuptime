//! Inline `data:` images in chat Markdown, as Node's `ChatInlineImages`
//! (Utils/Markdown/ChatInlineImages.ts) reads them for Slack and Microsoft
//! Teams. The expected texts and pieces are what the Node functions return
//! for the same input.

use ou_markdown::{ChatInlineImages, ChatMarkdownPiece, ChatMarkdownSplit};
use std::time::{Duration, Instant};

const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUg==";
const SVG: &str = "data:image/svg+xml;base64,PHN2Zz48L3N2Zz4=";

/// `markdown` with every "PNG" in it written as a PNG data: URL.
fn with_png(markdown: &str) -> String {
    markdown.replace("PNG", PNG)
}

fn to_text(markdown: &str) -> String {
    ChatInlineImages::to_text(&with_png(markdown))
}

/// The pieces as `M:<markdown>` and `I:<alt text>|<fallback>|<MIME type>`.
fn pieces(split: &ChatMarkdownSplit) -> Vec<String> {
    split
        .pieces
        .iter()
        .map(|piece| match piece {
            ChatMarkdownPiece::Markdown(markdown) => format!("M:{markdown}"),
            ChatMarkdownPiece::Image(image) => format!(
                "I:{}|{}|{}",
                image.alt_text,
                image.fallback_markdown,
                image.image.mime_type.as_mime_str()
            ),
        })
        .collect()
}

fn split(markdown: &str) -> (Vec<String>, String) {
    let split = ChatInlineImages::split(&with_png(markdown));
    (pieces(&split), split.link_definitions_markdown)
}

#[test]
fn alt_text_is_escaped_for_chat() {
    assert_eq!(to_text("![a~b=c](PNG)"), "a\\~b\\=c");
    assert_eq!(to_text("![1. first](PNG)"), "1\\. first");
}

#[test]
fn text_with_no_data_link_is_unchanged() {
    assert_eq!(
        to_text("data: in plain text, no links"),
        "data: in plain text, no links"
    );
    assert_eq!(to_text("dat"), "dat");
}

#[test]
fn image_with_no_alt_text_reads_as_a_placeholder() {
    assert_eq!(
        to_text(&format!("![](PNG) and ![]({SVG})")),
        "\\[image\\] and "
    );
}

#[test]
fn data_link_reads_as_its_text() {
    assert_eq!(
        to_text("[a](https://x.test) and [b](data:text/plain,hi)"),
        "[a](https://x.test) and b"
    );
}

#[test]
fn address_may_follow_spaces_and_come_before_a_title() {
    assert_eq!(to_text("![a]( PNG)"), "a");
    assert_eq!(to_text("![a](PNG \"my title\")"), "a");
    assert_eq!(to_text("![a](<PNG> \"t\")"), "a");
}

#[test]
fn image_unclosed_on_its_line_is_no_image() {
    assert_eq!(to_text("![a](<PNG> \nnext)"), "![a](\\[image\\] \nnext)");
    assert_eq!(
        to_text("![a](data:image/png;base64,AAAA\nmore)"),
        "![a](data:image/png;base64,AAAA\nmore)"
    );
}

#[test]
fn autolink_unclosed_on_its_line_is_text() {
    assert_eq!(
        to_text("<data:image/png;base64,AAAA"),
        "<data:image/png;base64,AAAA"
    );
    assert_eq!(to_text("<data:image/png\n>"), "<data:image/png\n>");
}

#[test]
fn code_span_is_left_as_it_is() {
    assert_eq!(
        to_text("`` a ` ![x](PNG) ``"),
        with_png("`` a ` ![x](PNG) ``")
    );
}

#[test]
fn link_text_may_go_over_lines() {
    assert_eq!(
        to_text("[a\n[x]: https://x.test\nb](data:text/plain,hi)"),
        "a \\[x\\]: https://x.test b"
    );
}

#[test]
fn data_definition_is_taken_out_without_its_line_ending() {
    assert_eq!(
        to_text("[a]: data:image/png;base64,AAAA\n\ntext"),
        "\n\ntext"
    );
    assert_eq!(to_text("[a]: data:x   \n\ntext"), "\n\ntext");
    assert_eq!(to_text("[a]: data:x\r\n\r\ntext"), "\r\n\r\ntext");
    assert_eq!(to_text("[a]: data:x \"t\"  \ntext"), "\ntext");
    assert_eq!(to_text("[a]: data:x\n[b]: data:y\n\ntext"), "\n\n\ntext");
    assert_eq!(to_text("text\n\n[a]: data:x"), "text\n\n");
    assert_eq!(to_text("intro\n\n[a]: data:x\nmore"), "intro\n\n\nmore");
}

#[test]
fn data_definition_is_taken_out_from_its_bracket() {
    assert_eq!(to_text("   [a]: data:x\n\ntext"), "   \n\ntext");
}

#[test]
fn image_in_fenced_code_stays_in_the_text() {
    let markdown = "```\n    ```\n![a](PNG)\n```";
    assert_eq!(
        split(markdown),
        (vec![format!("M:{}", with_png(markdown))], String::new())
    );
}

#[test]
fn image_on_a_line_of_its_own_is_a_piece() {
    assert_eq!(
        split("![](PNG)\nafter"),
        (
            vec!["I:|\\[image\\]|image/png".to_owned(), "M:after".to_owned()],
            String::new()
        )
    );
    assert_eq!(
        split("![a](PNG)  \ntext"),
        (
            vec!["I:a|a|image/png".to_owned(), "M:text".to_owned()],
            String::new()
        )
    );
}

#[test]
fn image_inside_text_is_shown_after_it() {
    assert_eq!(
        split("text ![](PNG) more"),
        (
            vec![
                "M:text \\[image\\] more".to_owned(),
                "I:||image/png".to_owned()
            ],
            String::new()
        )
    );
    assert_eq!(
        split("  \ntext ![i](PNG)"),
        (
            vec!["M:text i".to_owned(), "I:i||image/png".to_owned()],
            String::new()
        )
    );
}

#[test]
fn link_definitions_are_given_apart() {
    assert_eq!(
        split("[d]: https://d.test\ntext ![i](PNG) more\n![s](PNG)\nend"),
        (
            vec![
                "M:text i more".to_owned(),
                "I:i||image/png".to_owned(),
                "I:s|s|image/png".to_owned(),
                "M:end".to_owned(),
            ],
            "[d]: https://d.test".to_owned()
        )
    );
    assert_eq!(
        split("![a](PNG)\n\n[y]: https://y.test"),
        (
            vec!["I:a|a|image/png".to_owned()],
            "[y]: https://y.test".to_owned()
        )
    );
    assert_eq!(
        split("[x]: https://x.test\n![a](PNG)\nmore"),
        (
            vec!["I:a|a|image/png".to_owned(), "M:more".to_owned()],
            "[x]: https://x.test".to_owned()
        )
    );
}

#[test]
fn link_definitions_are_given_without_their_titles() {
    assert_eq!(
        split("[x]: https://x.test 'single'\n[y]: <https://y.test> (paren)\n\n![a](PNG)"),
        (
            vec!["I:a|a|image/png".to_owned()],
            "[x]: https://x.test\n[y]: <https://y.test>".to_owned()
        )
    );
}

#[test]
fn link_definition_may_be_indented_or_have_no_space() {
    for markdown in [
        "   [x]: https://x.test\n\n![a](PNG)",
        "[x]:https://x.test\n\n![a](PNG)",
        "[x]: https://x.test\n  \n![a](PNG)",
    ] {
        assert_eq!(
            split(markdown),
            (
                vec!["I:a|a|image/png".to_owned()],
                "[x]: https://x.test".to_owned()
            ),
            "{markdown:?}"
        );
    }
}

#[test]
fn lines_with_no_label_or_address_are_no_definitions() {
    assert_eq!(
        split("[note] text\n[]: x\n[a]:\n![a](PNG)"),
        (
            vec![
                "M:[note] text\n[]: x\n[a]:".to_owned(),
                "I:a|a|image/png".to_owned()
            ],
            String::new()
        )
    );
}

#[test]
fn text_with_no_image_is_one_piece() {
    assert_eq!(split("hello"), (vec!["M:hello".to_owned()], String::new()));
    assert_eq!(split("   \n"), (Vec::new(), String::new()));
    assert_eq!(split(&format!("![]({SVG})")), (Vec::new(), String::new()));
}

#[test]
fn definition_with_no_label_is_text() {
    assert_eq!(
        to_text("[]: data:image/png;base64,AAAA\n\ntext"),
        "[]: data:image/png;base64,AAAA\n\ntext"
    );
}

#[test]
fn title_of_a_definition_is_no_inline_content() {
    assert_eq!(
        to_text("[x]: https://x.test \"[b](data:y)\"\n\ntext"),
        "[x]: https://x.test \"[b](data:y)\"\n\ntext"
    );
    assert_eq!(to_text("[a]: data:x \"[b](data:y)\"\n\ntext"), "\n\ntext");
    let image_in_title = "[x]: https://x.test \"![i](PNG)\"\n\ntext";
    assert_eq!(
        split(image_in_title),
        (
            vec![format!("M:{}", with_png(image_in_title))],
            String::new()
        )
    );
    assert_eq!(
        split("[x]: https://x.test \"[b](data:y)\"\n\n![i](PNG)"),
        (
            vec!["I:i|i|image/png".to_owned()],
            "[x]: https://x.test".to_owned()
        )
    );
}

#[test]
fn definition_inside_link_text_is_that_text() {
    assert_eq!(
        to_text("[a\n[x]: data:y\nb](data:text/plain,hi)"),
        "a \\[x\\]: data:y b"
    );
    // Like Node's ChatInlineImages.split, the text piece keeps the blank line
    // after the paragraph before the standalone image.
    for definition in ["[x]: data:y", "[x]: https://x.test"] {
        let (pieces, definitions) = split(&format!(
            "[a\n{definition}\nb](data:text/plain,hi)\n\n![i](PNG)"
        ));
        let text = format!("M:a \\[x\\]: {} b\n\n", &definition[5..]);
        assert_eq!(
            pieces,
            vec![text, "I:i|i|image/png".to_owned()],
            "{definition}"
        );
        assert_eq!(definitions, "", "{definition}");
    }
}

#[test]
fn closing_fence_may_have_trailing_spaces_but_no_text() {
    assert_eq!(to_text("```\n```  \n![a](PNG)"), "```\n```  \na");
    let unclosed = "```\n``` x\n![a](PNG)\n```";
    assert_eq!(to_text(unclosed), with_png(unclosed));
}

/// Whatever a text is made of, the time it takes grows with its length and not with the square of
/// it: each of these took minutes to hours.
#[test]
fn a_text_of_any_shape_is_read_in_time_in_line_with_its_length() {
    const HALF: usize = 1 << 19;
    let half = |piece: &str| piece.repeat(HALF / piece.len());
    let image = with_png("x ![a](PNG) ");
    for (name, text) in [
        ("lists, then blank lines", half("- ") + "x" + &half("\n")),
        (
            "lists in a quote, then lines of it with nothing",
            "> ".to_owned() + &half("- ") + "x" + &half("\n>"),
        ),
        (
            "lists, then blanks on one line",
            half("- ") + "x\n" + &half(" ") + "x",
        ),
        ("titles without an end", half("[](a (").repeat(2)),
        ("images, then blank lines", half(&image) + &half("\n") + "x"),
    ] {
        let text = with_png("![a](PNG)\n\n") + &text;
        let started = Instant::now();
        let (split, plain) = (
            ChatInlineImages::split(&text),
            ChatInlineImages::to_text(&text),
        );
        let took = started.elapsed();
        assert!(
            !split.pieces.is_empty() && plain.starts_with("a\n\n"),
            "{name}"
        );
        assert!(took < Duration::from_secs(20), "{name}: {took:?}");
    }
}

/// A few letters are enough to show an image again that takes megabytes, so what all of them come
/// to has a limit, far above what a message shows. An image that is shown once is always there.
#[test]
fn an_image_shown_again_and_again_is_one_only_so_often() {
    let image = |megabytes: usize| {
        let data = "AAAA".repeat(megabytes << 18);
        format!("data:image/png;base64,iVBORw0KGgoA{data}")
    };
    let images_of = |text: &str| {
        let split = ChatInlineImages::split(text);
        let pieces = split.pieces.iter();
        pieces
            .filter(|piece| matches!(piece, ChatMarkdownPiece::Image(_)))
            .count()
    };
    let large = image(9);
    let each_once = format!("![][a]\n\n![][b]\n\n[a]: {large}\n[b]: {large}");
    assert_eq!(images_of(&each_once), 2);
    let often = format!("[a]: {}\n\n{}", image(1), "![a] ".repeat(200));
    let shown = images_of(&often);
    assert!((10..20).contains(&shown), "{shown}");
    // What is no image any more is the text it was.
    let text = ChatInlineImages::to_text(&often);
    assert_eq!(text.matches("![a] ").count(), 200 - shown);
}
