//! The page Node's identity routes answer a person with, rather than JSON:
//! `FeatureSet/Identity/Views/Message.ejs`, as `Response.render` renders it
//! with a title and a sentence.
//!
//! `message_page.html` is Node's own rendering of that view with the
//! installation's default branding (OneUptime's name, logo and favicons),
//! with `{{title}}` and `{{message}}` where the two go, so the page is
//! Node's byte for byte. An Enterprise installation's own branding
//! (`getProductBrandingViewVariables`) is not drawn: this crate is not told it.

use axum::http::{header, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use url::Url;

const TEMPLATE: &str = include_str!("message_page.html");
const TITLE_SLOT: &str = "{{title}}";
const MESSAGE_SLOT: &str = "{{message}}";
const MESSAGE_PARAGRAPH_SLOT: &str =
    r#"<p class="mt-2 text-sm text-gray-600 dark:text-slate-300">{{message}}</p>"#;
const HELP_LINK_MAX_LENGTH: usize = 2000;

/// One piece of a line in a server's custom SSO invite refusal message
/// (`Common/Types/HelpAndSupport/InviteMessage.ts`, #10865).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InviteMessagePart {
    /// Plain text, rendered HTML-escaped.
    Text(String),
    /// A validated safe link (`http://`, `https://`, or `mailto:`).
    Link {
        /// Visible text of the link.
        text: String,
        /// Target URL or `mailto:` URI.
        href: String,
        /// `true` for `http`/`https` (opens in a new tab), `false` for `mailto:`.
        is_web_link: bool,
    },
}

/// One rendered paragraph (non-empty line) of a custom SSO invite message.
pub type InviteMessageParagraph = Vec<InviteMessagePart>;

/// Normalizes a server's custom SSO invite message as Node's `toInviteMessage`
/// does: Windows/Mac line endings to `\n`, tabs to spaces, trailing spaces per
/// line removed, and outer whitespace trimmed.
pub fn normalize_invite_message(value: &str) -> String {
    value
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\t', " ")
        .split('\n')
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn has_unsafe_help_char(value: &str) -> bool {
    value.chars().any(|c| {
        c.is_whitespace()
            || matches!(c, '"' | '\'' | '<' | '>' | '`' | '\\')
            || (c as u32) < 0x20
            || matches!(c as u32, 0x7f..=0x9f)
    })
}

fn is_safe_web_help_link(value: &str) -> bool {
    let link = value.trim();
    if link.is_empty()
        || link.encode_utf16().count() > HELP_LINK_MAX_LENGTH
        || has_unsafe_help_char(link)
    {
        return false;
    }
    let lower = link.to_ascii_lowercase();
    let rest = if let Some(rest) = lower.strip_prefix("https://") {
        rest
    } else if let Some(rest) = lower.strip_prefix("http://") {
        rest
    } else {
        return false;
    };
    if rest
        .chars()
        .next()
        .is_none_or(|c| matches!(c, '/' | '?' | '#'))
    {
        return false;
    }
    let Ok(parsed) = Url::parse(link) else {
        return false;
    };
    matches!(parsed.scheme(), "http" | "https")
        && parsed.host_str().is_some_and(|h| !h.is_empty())
        && parsed.username().is_empty()
        && parsed.password().is_none()
}

fn is_valid_help_email(value: &str) -> bool {
    let address = value.trim();
    !address.is_empty() && !has_unsafe_help_char(address) && ou_config::js::is_valid_email(address)
}

fn is_leading_punctuation(c: char) -> bool {
    matches!(c, '(' | '[' | '"' | '\'' | '«' | '“' | '‘')
}

fn is_trailing_punctuation(c: char) -> bool {
    matches!(
        c,
        '.' | ',' | ';' | ':' | '!' | '?' | ')' | ']' | '"' | '\'' | '»' | '”' | '’'
    )
}

fn to_word_parts(word: &str) -> Vec<InviteMessagePart> {
    let after_leading = word.trim_start_matches(is_leading_punctuation);
    let leading_len = word.len() - after_leading.len();
    let leading = &word[..leading_len];
    let core = after_leading.trim_end_matches(is_trailing_punctuation);
    let trailing = &after_leading[core.len()..];

    let link = if is_safe_web_help_link(core) {
        Some(InviteMessagePart::Link {
            text: core.to_string(),
            href: core.to_string(),
            is_web_link: true,
        })
    } else if core.contains('@') && is_valid_help_email(core) {
        Some(InviteMessagePart::Link {
            text: core.to_string(),
            href: format!("mailto:{core}"),
            is_web_link: false,
        })
    } else {
        None
    };

    let Some(link) = link else {
        return vec![InviteMessagePart::Text(word.to_string())];
    };

    let mut parts = Vec::with_capacity(3);
    if !leading.is_empty() {
        parts.push(InviteMessagePart::Text(leading.to_string()));
    }
    parts.push(link);
    if !trailing.is_empty() {
        parts.push(InviteMessagePart::Text(trailing.to_string()));
    }
    parts
}

fn push_part(parts: &mut InviteMessageParagraph, part: InviteMessagePart) {
    if let InviteMessagePart::Text(text) = &part {
        if let Some(InviteMessagePart::Text(prev)) = parts.last_mut() {
            prev.push_str(text);
            return;
        }
    }
    parts.push(part);
}

fn to_line_parts(line: &str) -> InviteMessageParagraph {
    let mut parts = Vec::new();
    let mut chars = line.char_indices().peekable();
    while let Some(&(start, first)) = chars.peek() {
        let is_ws = first.is_whitespace();
        let mut end = line.len();
        while let Some(&(idx, ch)) = chars.peek() {
            if ch.is_whitespace() != is_ws {
                end = idx;
                break;
            }
            chars.next();
        }
        let piece = &line[start..end];
        if is_ws {
            push_part(&mut parts, InviteMessagePart::Text(piece.to_string()));
        } else {
            for part in to_word_parts(piece) {
                push_part(&mut parts, part);
            }
        }
    }
    parts
}

/// Splits a server's custom SSO invite refusal message into rendered
/// paragraphs with safe web/email links (`toInviteMessageParagraphs`).
pub fn to_invite_message_paragraphs(message: &str) -> Vec<InviteMessageParagraph> {
    message
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(to_line_parts)
        .collect()
}

/// Renders `paragraphs` into the `Message.ejs` `<div data-testid="sso-message-own-words">`
/// HTML block, escaping every text node and `href` attribute.
pub fn render_invite_paragraphs_html(paragraphs: &[InviteMessageParagraph]) -> String {
    let mut html = String::from(
        r#"<div class="mt-2 space-y-2 text-sm text-gray-600 dark:text-slate-300" data-testid="sso-message-own-words">"#,
    );
    for paragraph in paragraphs {
        html.push_str("\n                            <p class=\"break-words\">");
        for part in paragraph {
            match part {
                InviteMessagePart::Text(text) => html.push_str(&escape(text)),
                InviteMessagePart::Link {
                    text,
                    href,
                    is_web_link,
                } => {
                    html.push_str(r#"<a href=""#);
                    html.push_str(&escape(href));
                    html.push_str(
                        r#"" class="font-medium text-indigo-600 underline decoration-indigo-300 underline-offset-2 hover:text-indigo-500 dark:text-indigo-300""#,
                    );
                    if *is_web_link {
                        html.push_str(r#" target="_blank" rel="noopener noreferrer""#);
                    }
                    html.push('>');
                    html.push_str(&escape(text));
                    html.push_str("</a>");
                }
            }
        }
        html.push_str("</p>");
    }
    html.push_str("\n                        </div>");
    html
}

/// The page with `title` and `message`, each escaped as EJS's `<%= %>`
/// escapes text. Each is put in once, so neither can fill the other's slot.
pub fn render(title: &str, message: &str) -> String {
    let message = escape(message);
    TEMPLATE
        .split(TITLE_SLOT)
        .map(|part| part.replace(MESSAGE_SLOT, &message))
        .collect::<Vec<_>>()
        .join(&escape(title))
}

/// The page with `title` and pre-parsed custom invite `paragraphs`
/// (`Message.ejs` when `locals.messageParagraphs` is non-empty).
pub fn render_with_invite_paragraphs(title: &str, paragraphs: &[InviteMessageParagraph]) -> String {
    render_block(title, &render_invite_paragraphs_html(paragraphs))
}

/// The page with `title` and the HTML `block` where its message goes.
fn render_block(title: &str, block: &str) -> String {
    TEMPLATE
        .split(TITLE_SLOT)
        .map(|part| part.replace(MESSAGE_PARAGRAPH_SLOT, block))
        .collect::<Vec<_>>()
        .join(&escape(title))
}

/// The page with `title`, `paragraphs`, and a button under them that says `text` and leads to
/// `href`, which may be the link of an app.
pub fn response_with_button(
    title: &str,
    paragraphs: &[InviteMessageParagraph],
    (text, href): (&str, &str),
) -> Response {
    let block = format!(
        r#"{}
                        <div class="mt-6">
                            <a href="{}" data-testid="sso-message-button"
                                class="inline-flex w-full justify-center rounded-md bg-indigo-600 px-4 py-2 text-sm font-semibold text-white shadow-sm hover:bg-indigo-700">{}</a>
                        </div>"#,
        render_invite_paragraphs_html(paragraphs),
        escape(href),
        escape(text)
    );
    answer(render_block(title, &block))
}

/// The page as Node's `Response.render` answers it: `200`, as HTML, here
/// with `Response.setNoCacheHeaders`' headers, which every route that
/// renders it sets.
pub fn response(title: &str, message: &str) -> Response {
    answer(render(title, message))
}

/// `200` with the page `html`, which nothing on the way keeps.
fn answer(html: String) -> Response {
    let content_type = HeaderValue::from_static("text/html; charset=utf-8");
    let mut page = (StatusCode::OK, [(header::CONTENT_TYPE, content_type)], html).into_response();
    set_no_cache_headers(&mut page);
    page
}

/// The page with custom invite paragraphs (`Message.ejs` `sso-message-own-words`),
/// answered with `200`, `text/html; charset=utf-8`, and no-cache headers.
pub fn response_with_invite_paragraphs(
    title: &str,
    paragraphs: &[InviteMessageParagraph],
) -> Response {
    answer(render_with_invite_paragraphs(title, paragraphs))
}

/// Node's `Response.setNoCacheHeaders`: nothing on the way keeps the answer.
pub fn set_no_cache_headers(response: &mut Response) {
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
}

/// EJS's `escapeXML`: `&`, `<`, `>`, `"` and `'` as entities.
pub(crate) fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&#34;"),
            '\'' => escaped.push_str("&#39;"),
            other => escaped.push(other),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::{
        normalize_invite_message, render, render_with_invite_paragraphs,
        to_invite_message_paragraphs, InviteMessagePart,
    };

    /// The title and sentence as EJS's `<%= %>` writes them: Node rendered
    /// `Message.ejs` with this title and sentence to the same text. Neither
    /// fills the other's slot.
    #[test]
    fn the_title_and_sentence_are_escaped_as_ejs_escapes_them() {
        let page = render("A <b>&'\" {{message}}", "x<y>&'\"z {{title}}");
        let title = "A &lt;b&gt;&amp;&#39;&#34; {{message}}";
        let sentence = "x&lt;y&gt;&amp;&#39;&#34;z {{title}}";
        assert!(page.contains(&format!("<title> {title} </title>")));
        assert!(page.contains(&format!("dark:text-slate-50\">{title}</h2>")));
        assert!(page.contains(&format!("dark:text-slate-300\">{sentence}</p>")));
    }

    /// `A4-T1-10`: `InviteMessage` paragraph parsing, safe web/email auto-linking,
    /// punctuation preservation, unsafe scheme rejection, and HTML escaping.
    #[test]
    fn invite_message_paragraphs_link_safe_urls_and_emails_and_escape_html() {
        assert_eq!(
            normalize_invite_message("  line one\t \r\n\r\nline two  \r"),
            "line one\n\nline two"
        );
        let msg = "Ask IT at (it-help@example.com) or https://help.example.com/access.\n\n\
                   Never javascript:alert(1) or https://user:pass@evil.test/ or <script>x</script>";
        let paragraphs = to_invite_message_paragraphs(msg);
        assert_eq!(paragraphs.len(), 2);
        assert_eq!(
            paragraphs[0],
            vec![
                InviteMessagePart::Text("Ask IT at (".to_string()),
                InviteMessagePart::Link {
                    text: "it-help@example.com".to_string(),
                    href: "mailto:it-help@example.com".to_string(),
                    is_web_link: false,
                },
                InviteMessagePart::Text(") or ".to_string()),
                InviteMessagePart::Link {
                    text: "https://help.example.com/access".to_string(),
                    href: "https://help.example.com/access".to_string(),
                    is_web_link: true,
                },
                InviteMessagePart::Text(".".to_string()),
            ]
        );
        // Unsafe links & HTML tags remain plain text (zero Link parts in paragraph 2).
        assert!(paragraphs[1]
            .iter()
            .all(|part| matches!(part, InviteMessagePart::Text(_))));

        let html = render_with_invite_paragraphs("You need to be invited.", &paragraphs);
        assert!(html.contains(r#"data-testid="sso-message-own-words""#));
        assert!(html.contains(r#"href="mailto:it-help@example.com""#));
        assert!(!html.contains(r#"mailto:it-help@example.com" class="font-medium text-indigo-600 underline decoration-indigo-300 underline-offset-2 hover:text-indigo-500 dark:text-indigo-300" target="_blank""#));
        assert!(html.contains(
            r#"href="https://help.example.com/access" class="font-medium text-indigo-600 underline decoration-indigo-300 underline-offset-2 hover:text-indigo-500 dark:text-indigo-300" target="_blank" rel="noopener noreferrer">https://help.example.com/access</a>."#
        ));
        assert!(html.contains("&lt;script&gt;x&lt;/script&gt;"));
        assert!(!html.contains("<script>x</script>"));
        assert!(!html.contains("href=\"javascript:"));
    }

    /// Identity message pages share `Partials/Head.ejs` (#13780, #21225): `<meta name="referrer"
    /// content="no-referrer" />` must come immediately after `<meta charset="utf-8" />` and ahead
    /// of every `<script>`, `<link>`, and `<img>`.
    #[test]
    fn message_page_places_no_referrer_meta_before_subresources(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let html = render("Sign in failed", "Try again.");
        let tag = r#"<meta name="referrer" content="no-referrer" />"#;
        assert_eq!(html.matches(tag).count(), 1);
        let charset = html
            .find(r#"<meta charset="utf-8" />"#)
            .ok_or("missing charset meta")?;
        let referrer = html.find(tag).ok_or("missing no-referrer meta")?;
        let head_end = html.find("</head>").ok_or("missing </head>")?;
        assert!(charset < referrer && referrer < head_end);
        for subresource in ["<script", "<link ", "<img "] {
            let pos = html
                .find(subresource)
                .ok_or_else(|| format!("expected {subresource} in message page"))?;
            assert!(
                referrer < pos,
                "no-referrer meta must precede {subresource} in message page"
            );
        }
        Ok(())
    }
}
