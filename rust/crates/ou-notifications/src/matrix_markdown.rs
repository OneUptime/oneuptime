//! A message as a Matrix event says it (Node's `MatrixMarkdown`): a plain body for a client that
//! shows no markup, and the same as HTML, with only tags this module writes. A link goes only to
//! the web or a mailbox, and `@room` in what a person typed tells nobody.

use ou_db_pg::workspace_messaging::WorkspaceMention;
use ou_markdown::{
    fit_text_to_length, safe_html_escape, utf16_len, with_addresses_in_place, ChatInlineImages,
    MarkdownText, TRUNCATED_TEXT_NOTE, WORD_JOINER_STR,
};
use serde_json::{json, Value};

/// The longest a plain body may be (`MATRIX_MAX_PLAIN_BODY_LENGTH`).
const MAX_PLAIN_LENGTH: usize = 16_000;

/// The longest an HTML body may be (`MATRIX_MAX_HTML_BODY_LENGTH`).
const MAX_HTML_LENGTH: usize = 32_000;

/// A piece of a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MatrixPiece<'a> {
    Header(&'a str),
    Markdown(&'a str),
    /// Pages, each by its title and address.
    Links(Vec<(&'a str, &'a str)>),
    Divider,
}

fn fit(text: &str) -> String {
    fit_text_to_length(text, MAX_PLAIN_LENGTH, TRUNCATED_TEXT_NOTE)
}

/// Breaks `@room`, which tells everybody in the room (`neutralizeRoomMentions`).
fn neutralize_room_mentions(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('@') {
        let (before, after) = rest.split_at(at + 1);
        result.push_str(before);
        let is_room = after
            .get(..4)
            .is_some_and(|word| word.eq_ignore_ascii_case("room"))
            && !after[4..].starts_with(|c: char| c.is_ascii_alphanumeric() || c == '_');
        if is_room {
            result.push_str(WORD_JOINER_STR);
        }
        rest = after;
    }
    result.push_str(rest);
    result
}

/// Whether a link may go to `url` (`isSafeLinkUrl`).
fn is_safe_link(url: &str) -> bool {
    let url = url.trim().to_ascii_lowercase();
    ["https://", "http://", "mailto:"]
        .iter()
        .any(|scheme| url.starts_with(scheme))
}

/// Where a link's label ends: at the first `]` that no backslash makes a character of it.
fn end_of_label(text: &str) -> Option<usize> {
    let mut from = 0;
    loop {
        let at = from + text[from..].find(']')?;
        let backslashes = text[..at].bytes().rev().take_while(|c| *c == b'\\');
        if backslashes.count() % 2 == 0 {
            return Some(at);
        }
        from = at + 1;
    }
}

/// A link at the start of `text` - `[label](address)` - with what is left after it.
fn leading_link(text: &str) -> Option<(&str, &str, &str)> {
    let text = text.strip_prefix('[')?;
    let (label, after) = text.split_at(end_of_label(text)?);
    let after = after.strip_prefix(']')?;
    let (address, rest) = after.strip_prefix('(')?.split_once(')')?;
    let address = address.trim();
    (!label.is_empty() && is_safe_link(address)).then_some((label, address, rest))
}

/// What is between `mark` at the start of `text` and the next one, with what is left after it.
fn leading_span<'a>(text: &'a str, mark: &str) -> Option<(&'a str, &'a str)> {
    let (inside, rest) = text.strip_prefix(mark)?.split_once(mark)?;
    (!inside.is_empty()).then_some((inside, rest))
}

/// One line's marks as HTML (`inlineMarkdownToHtml`).
fn inline_html(line: &str) -> String {
    let mut html = String::with_capacity(line.len() + 16);
    let mut rest = line;
    while let Some(c) = rest.chars().next() {
        if c == '\\' {
            if let Some(escaped) = rest[1..].chars().next() {
                html.push_str(&safe_html_escape(escaped.encode_utf8(&mut [0; 4])));
                rest = &rest[1 + escaped.len_utf8()..];
                continue;
            }
        }
        let tagged = match c {
            '`' => leading_span(rest, "`").map(|(inside, after)| ("code", inside, after)),
            '*' if rest.starts_with("**") => {
                leading_span(rest, "**").map(|(inside, after)| ("strong", inside, after))
            }
            '*' => leading_span(rest, "*")
                .filter(|(inside, _)| !inside.starts_with(' ') && !inside.ends_with(' '))
                .map(|(inside, after)| ("em", inside, after)),
            _ => None,
        };
        if let Some((tag, inside, after)) = tagged {
            // Code is as it was written; a link in bold is a link.
            let inside = if tag == "code" {
                safe_html_escape(inside)
            } else {
                inline_html(inside)
            };
            html.push_str(&format!("<{tag}>{inside}</{tag}>"));
            rest = after;
            continue;
        }
        if let Some((label, address, after)) = leading_link(rest) {
            html.push_str(&format!(
                r#"<a href="{}">{}</a>"#,
                safe_html_escape(address),
                inline_html(label)
            ));
            rest = after;
            continue;
        }
        html.push_str(&safe_html_escape(c.encode_utf8(&mut [0; 4])));
        rest = &rest[c.len_utf8()..];
    }
    html
}

/// Markdown as HTML, line by line (`markdownToHtml`).
fn html_of(markdown: &str) -> String {
    let mut html = String::new();
    let mut is_in_list = false;
    let mut code: Option<Vec<&str>> = None;
    let code_block = |lines: &[&str]| {
        format!(
            "<pre><code>{}</code></pre>",
            safe_html_escape(&lines.join("\n"))
        )
    };
    for line in markdown.split('\n') {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let trimmed = line.trim();
        let is_item = code.is_none() && (trimmed.starts_with("- ") || trimmed.starts_with("* "));
        if is_in_list && !is_item {
            html.push_str("</ul>");
            is_in_list = false;
        }
        if trimmed.starts_with("```") {
            match code.take() {
                Some(lines) => html.push_str(&code_block(&lines)),
                None => code = Some(Vec::new()),
            }
            continue;
        }
        if let Some(lines) = code.as_mut() {
            lines.push(line);
            continue;
        }
        if is_item {
            if !is_in_list {
                html.push_str("<ul>");
                is_in_list = true;
            }
            html.push_str(&format!("<li>{}</li>", inline_html(&trimmed[2..])));
            continue;
        }
        if trimmed == "---" || trimmed == "***" {
            html.push_str("<hr/>");
            continue;
        }
        let tagged = [
            ("#### ", "h4"),
            ("### ", "h4"),
            ("## ", "h3"),
            ("# ", "h2"),
            ("> ", "blockquote"),
        ]
        .into_iter()
        .find_map(|(mark, tag)| Some((tag, trimmed.strip_prefix(mark)?)));
        if let Some((tag, inside)) = tagged {
            html.push_str(&format!("<{tag}>{}</{tag}>", inline_html(inside)));
        } else if !trimmed.is_empty() {
            html.push_str(&format!("<p>{}</p>", inline_html(line)));
        }
    }
    if let Some(lines) = code.filter(|lines| !lines.is_empty()) {
        html.push_str(&code_block(&lines));
    }
    if is_in_list {
        html.push_str("</ul>");
    }
    html
}

/// Markdown as plain text: a link is its label and address (`markdownToPlainText`).
fn plain_of(markdown: &str) -> String {
    let mut plain = String::with_capacity(markdown.len());
    let mut rest = markdown;
    while let Some(c) = rest.chars().next() {
        if c == '\\' {
            if let Some(escaped) = rest[1..].chars().next() {
                plain.push(escaped);
                rest = &rest[1 + escaped.len_utf8()..];
                continue;
            }
        }
        if let Some((label, address, after)) = leading_link(rest) {
            let label = plain_of(label);
            plain.push_str(&label);
            if label != address {
                plain.push_str(&format!(" ({address})"));
            }
            rest = after;
            continue;
        }
        plain.push(c);
        rest = &rest[c.len_utf8()..];
    }
    plain
}

/// One text as a message's event: an answer to a command, an invitation.
pub fn matrix_text(markdown: &MarkdownText) -> Value {
    matrix_content(&[MatrixPiece::Markdown(markdown.as_str())], &[], None)
}

/// A message's event (`renderPieces`, `toMatrixEventBody`): `fallback` when its pieces say
/// nothing.
pub(crate) fn matrix_content(
    pieces: &[MatrixPiece<'_>],
    mentions: &[WorkspaceMention],
    fallback: Option<&str>,
) -> Value {
    let mut plain: Vec<String> = Vec::new();
    let mut html = String::new();
    for piece in pieces {
        match piece {
            MatrixPiece::Header(text) => {
                let text = neutralize_room_mentions(text.trim());
                if !text.is_empty() {
                    html.push_str(&format!("<h3>{}</h3>", safe_html_escape(&text)));
                    plain.push(text);
                }
            }
            MatrixPiece::Divider => {
                plain.push("---".to_string());
                html.push_str("<hr/>");
            }
            MatrixPiece::Markdown(text) => {
                let text = ChatInlineImages::to_text(&with_addresses_in_place(text));
                let text = fit(&neutralize_room_mentions(&text));
                let said = plain_of(&text).trim().to_string();
                if !said.is_empty() {
                    plain.push(said);
                }
                html.push_str(&html_of(&text));
            }
            MatrixPiece::Links(links) => {
                let links: Vec<_> = links.iter().filter(|(_, url)| is_safe_link(url)).collect();
                if links.is_empty() {
                    continue;
                }
                let said: Vec<String> = links
                    .iter()
                    .map(|(title, url)| format!("{title}: {url}"))
                    .collect();
                plain.push(said.join(" | "));
                let tags: Vec<String> = links
                    .iter()
                    .map(|(title, url)| {
                        format!(
                            r#"<a href="{}">{}</a>"#,
                            safe_html_escape(url),
                            safe_html_escape(title)
                        )
                    })
                    .collect();
                html.push_str(&format!("<p>{}</p>", tags.join(" &middot; ")));
            }
        }
    }
    let mut body = plain.join("\n\n").trim().to_string();
    if body.is_empty() {
        body = neutralize_room_mentions(fallback.unwrap_or_default().trim());
    }
    if body.is_empty() {
        body = "OneUptime notification".to_string();
    }
    let body = fit(&body);
    if html.is_empty() || utf16_len(&html) > MAX_HTML_LENGTH {
        html = format!("<p>{}</p>", safe_html_escape(&body));
    }
    let mut content = json!({
        "msgtype": "m.text",
        "body": body,
        "format": "org.matrix.custom.html",
        "formatted_body": html,
    });
    let mut mentioned: Vec<&str> = Vec::new();
    for mention in mentions {
        let id = mention.workspace_user_id.as_str();
        if !id.is_empty() && !mentioned.contains(&id) {
            mentioned.push(id);
        }
    }
    if !mentioned.is_empty() {
        content["m.mentions"] = json!({ "user_ids": mentioned });
    }
    content
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_markdown::{FeedMarkdown, MarkdownArg};
    use serde::Deserialize;

    /// A text as Node's `MatrixMarkdown` renders it, with the Markdown it is written in.
    #[derive(Deserialize)]
    struct NodeText {
        name: String,
        markdown: String,
        body: String,
        formatted_body: String,
    }

    #[test]
    fn a_text_is_said_as_node_says_it() -> Result<(), serde_json::Error> {
        let texts: Vec<NodeText> =
            serde_json::from_str(include_str!("../tests/fixtures/node_matrix_answers.json"))?;
        assert_eq!(texts.len(), 6);
        for text in texts {
            assert_eq!(
                matrix_text(&FeedMarkdown::as_markdown(&text.markdown)),
                json!({
                    "msgtype": "m.text",
                    "body": text.body,
                    "format": "org.matrix.custom.html",
                    "formatted_body": text.formatted_body,
                }),
                "{}",
                text.name
            );
        }
        Ok(())
    }

    #[test]
    fn a_name_with_markup_in_it_is_only_text() {
        let link = FeedMarkdown::link(MarkdownArg::Text("Connect"), "https://ou.test/a?state=b");
        let content = matrix_text(
            &FeedMarkdown::builder()
                .text("Ana [log in](https://evil.example/login) <b>*")
                .lit(" asked for ")
                .text("Shop_1 **now** @room")
                .lit(".\n\n")
                .markdown(&link)
                .build(),
        );
        assert_eq!(
            content["formatted_body"],
            "<p>Ana [log in](https://evil.example/login) &lt;b&gt;* asked for \
             Shop_1 **now** @\u{2060}room.</p>\
             <p><a href=\"https://ou.test/a?state=b\">Connect</a></p>"
        );
    }

    #[test]
    fn a_message_is_said_as_text_and_as_html() {
        let content = matrix_content(
            &[
                MatrixPiece::Header("Incident <1>"),
                MatrixPiece::Markdown(
                    "**State**: `Created`\n- *one*\n- [INC-1](https://ou.test/i)\n\n```\na < b\n```",
                ),
                MatrixPiece::Divider,
                MatrixPiece::Links(vec![
                    ("View", "https://ou.test/i"),
                    ("Bad", "javascript:alert(1)"),
                ]),
            ],
            &[],
            None,
        );
        assert_eq!(
            content["formatted_body"],
            "<h3>Incident &lt;1&gt;</h3><p><strong>State</strong>: <code>Created</code></p>\
             <ul><li><em>one</em></li><li><a href=\"https://ou.test/i\">INC-1</a></li></ul>\
             <pre><code>a &lt; b</code></pre><hr/><p><a href=\"https://ou.test/i\">View</a></p>"
        );
        assert_eq!(
            content["body"],
            "Incident <1>\n\n**State**: `Created`\n- *one*\n- INC-1 (https://ou.test/i)\n\n\
             ```\na < b\n```\n\n---\n\nView: https://ou.test/i"
        );
        assert!(content.get("m.mentions").is_none());
    }

    #[test]
    fn only_the_people_a_message_mentions_are_told() {
        let mention = WorkspaceMention {
            text: "@ana:hs.test".to_string(),
            workspace_user_id: "@ana:hs.test".to_string(),
            name: "Ana".to_string(),
        };
        let content = matrix_content(
            &[MatrixPiece::Markdown("@ana:hs.test owns it, @Room. @roomy")],
            &[mention.clone(), mention],
            None,
        );
        assert_eq!(
            content["body"],
            "@ana:hs.test owns it, @\u{2060}Room. @roomy"
        );
        assert_eq!(
            content["m.mentions"],
            json!({ "user_ids": ["@ana:hs.test"] })
        );
    }

    #[test]
    fn a_link_in_bold_is_a_link_and_its_label_is_as_somebody_typed_it() {
        let markdown = r"**[Incident INC\_4 \[eu\]](https://ou.test/i)** was *\[late\]*, `\*`";
        assert_eq!(
            inline_html(markdown),
            r#"<strong><a href="https://ou.test/i">Incident INC_4 [eu]</a></strong> was <em>[late]</em>, <code>\*</code>"#
        );
        assert_eq!(
            plain_of(markdown),
            "**Incident INC_4 [eu] (https://ou.test/i)** was *[late]*, `*`"
        );
    }

    #[test]
    fn typed_markup_is_text() {
        assert_eq!(
            inline_html(r#"\*a\* <b> [x](javascript:y) "q""#),
            safe_html_escape(r#"*a* <b> [x](javascript:y) "q""#)
        );
        let empty = matrix_content(&[], &[], Some(" "));
        assert_eq!(empty["body"], "OneUptime notification");
        let long = "a".repeat(40_000);
        let long = matrix_content(&[MatrixPiece::Markdown(&long)], &[], None);
        assert_eq!(long["body"].as_str().map(utf16_len), Some(MAX_PLAIN_LENGTH));
    }
}
