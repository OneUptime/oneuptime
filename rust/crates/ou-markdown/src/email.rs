//! Server email Markdown rendering, `EmailSize`, `EmailInlineImages`,
//! `EmailLogo`, `EmailCarriedLogos`, and linear `EmailPlainText`.

use crate::escape::safe_html_escape;
use crate::guards::{
    floor_char_boundary, hold_back_base64_data, hold_back_over_long_text, hold_back_slow_markdown,
    parse_inline_image_data_uri, parse_markdown_video_url, InlineImageMimeType,
    EMAIL_SLOW_MARKDOWN_LIMITS,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;
use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::sync::OnceLock;
use uuid::Uuid;

// ============================================================================
// Constants
// ============================================================================

/// Maximum Markdown bytes handed to the email Markdown parser (`1 MiB`).
pub const MAX_MARKED_EMAIL_MARKDOWN_LENGTH: usize = 1024 * 1024;
/// Maximum total email payload (HTML UTF-8 + attachment base64 bytes, `3 MiB`).
pub const MAX_EMAIL_BYTES: usize = 3 * 1024 * 1024;
/// Maximum HTML bytes rendered by a single email Markdown field (`256 KiB`).
pub const MAX_EMAIL_FIELD_HTML_BYTES: usize = 256 * 1024;
/// Maximum decoded bytes across all content inline images in one email (`2 MiB`).
pub const MAX_INLINE_IMAGE_BYTES: usize = 2 * 1024 * 1024;
/// Maximum distinct content inline images per email.
pub const MAX_INLINE_IMAGE_COUNT: usize = 20;
/// Maximum decoded bytes for a carried operator logo (`512 KiB`).
pub const MAX_CARRIED_LOGO_BYTES: usize = 512 * 1024;
/// Maximum carried operator logos embedded per email.
pub const MAX_CARRIED_LOGOS_PER_EMAIL: usize = 3;
/// Maximum unique `<img src>` URLs inspected for carried logos per email.
pub const MAX_ADDRESSES_READ_PER_EMAIL: usize = 50;
/// Maximum length of a `<img src>` URL eligible to be checked as a carried logo.
pub const MAX_LOGO_ADDRESS_LENGTH: usize = 2_048;
/// Maximum plain-text part length in characters (`512 KiB`).
pub const MAX_EMAIL_TEXT_PART_LENGTH: usize = 512 * 1024;

/// Attachment filename for OneUptime's embedded header logo.
pub const EMAIL_LOGO_FILE_NAME: &str = "oneuptime-logo.png";

/// Truncation note appended to cut email text.
pub const EMAIL_TRUNCATED_TEXT_NOTE: &str = "… (truncated — see OneUptime for the full text)";
const EMAIL_TRUNCATED_TEXT_NOTE_LINK_WORDS: &str = "see OneUptime for the full text";
/// HTML paragraph appended by [`EmailSize::cut_html`].
pub const EMAIL_TRUNCATED_TEXT_NOTE_HTML: &str = r#"<p style="color:#64748b;font-style:italic;">… (truncated — see OneUptime for the full text)</p>"#;

const TOO_LARGE_REASON: &str = "too large to include in this email";
const NOT_TAKEN_REASON: &str = "could not be included in this email";

/// What a token starts with: a Private Use Area mark, then "HELD".
const HELD_OPEN_MARK: char = '\u{E010}';
const HELD_OPEN: &str = "\u{E010}HELD";
const HELD_CLOSE: &str = "\u{E011}";

static EMBEDDED_LOGO_PNG: &[u8] = include_bytes!("../assets/oneuptime-email-logo.png");
static EMBEDDED_LOGO_DATA_URL: OnceLock<String> = OnceLock::new();

// ============================================================================
// 1. Linear `pulldown-cmark` Email Markdown Renderer
// ============================================================================

/// One text held back from the Markdown parser.
#[derive(Debug, Clone)]
struct HeldEntry {
    text: String,
    /// Whole lines, written back a line on each line.
    as_lines: bool,
}

/// What [`render_email_markdown`] holds back from `pulldown-cmark` - base64 data, over-long
/// text, slow Markdown - each held text leaving a token in the Markdown, and put back into
/// the HTML where the token comes out.
#[derive(Debug)]
struct HeldBack {
    /// A random number every token holds, new for each rendering. The Markdown cannot write
    /// a token itself - a U+E010 of its own, or one a character reference decodes to - so a
    /// token is put back only where the renderer left one, never where the Markdown asks.
    nonce: String,
    /// What each token holds, by what is between its open and close: the nonce, ":" and the
    /// token's number.
    entries: HashMap<String, HeldEntry>,
}

impl HeldBack {
    fn new() -> Self {
        Self {
            nonce: format!("{:016x}", Uuid::new_v4().as_u64_pair().0),
            entries: HashMap::new(),
        }
    }

    /// Holds `text` back, and the token that stands for it.
    fn hold(&mut self, text: &str, as_lines: bool) -> String {
        let inside = format!("{}:{}", self.nonce, self.entries.len());
        let token = format!("{HELD_OPEN}{inside}{HELD_CLOSE}");
        self.entries.insert(
            inside,
            HeldEntry {
                text: text.to_owned(),
                as_lines,
            },
        );
        token
    }

    /// `value` with every token in it put back: as it was written, or - `escape` - as HTML
    /// text, a held line on each line. A held text holds the tokens of what was held back
    /// before it, which are put back as written.
    ///
    /// A token is what lies between a close and the last open before it, which is never more
    /// than [`MAX_HELD_TOKEN_LENGTH`] back: each close is looked back from that far and no
    /// further, so text of many opens before one close is still read in linear time.
    fn put_back(&self, value: &str, escape: bool) -> String {
        if self.entries.is_empty() {
            return value.to_owned();
        }
        let mut out = String::with_capacity(value.len());
        let mut copied = 0;
        let mut after_close = 0;
        while let Some(found) = value[after_close..].find(HELD_CLOSE) {
            let close = after_close + found;
            let back = floor_char_boundary(value, close.saturating_sub(MAX_HELD_TOKEN_LENGTH))
                .max(after_close);
            after_close = close + HELD_CLOSE.len();
            // Anything else is the Markdown's own text.
            let Some(open) = value[back..close].rfind(HELD_OPEN).map(|at| back + at) else {
                continue;
            };
            let Some(entry) = self.entries.get(&value[open + HELD_OPEN.len()..close]) else {
                continue;
            };
            out.push_str(&value[copied..open]);
            let text = self.put_back(&entry.text, false);
            match (escape, entry.as_lines) {
                (false, _) => out.push_str(&text),
                (true, false) => out.push_str(&safe_html_escape(&text)),
                (true, true) => out.push_str(&safe_html_escape(&text).replace('\n', "<br />")),
            }
            copied = after_close;
        }
        out.push_str(&value[copied..]);
        out
    }
}

/// The most bytes a token takes: its open, nonce, ":", index and close.
const MAX_HELD_TOKEN_LENGTH: usize = HELD_OPEN.len() + 16 + 1 + 20 + HELD_CLOSE.len();

/// `markdown` cut to at most `max_length` bytes on a character boundary, and never through a
/// token: part of one would come out as its marker, "HELD" and digits.
fn cut_markdown(markdown: &str, max_length: usize) -> &str {
    if markdown.len() <= max_length {
        return markdown;
    }
    let kept = &markdown[..floor_char_boundary(markdown, max_length)];
    let tail = floor_char_boundary(kept, kept.len().saturating_sub(MAX_HELD_TOKEN_LENGTH));
    kept[tail..]
        .rfind(HELD_OPEN_MARK)
        .map(|at| tail + at)
        .filter(|&open| !kept[open..].contains(HELD_CLOSE))
        .map_or(kept, |open| &kept[..open])
}

fn is_allowed_link_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || lower.starts_with("mailto:")
}

fn is_allowed_image_http_url(raw: &str) -> bool {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://")
}

/// An image being read: where it is from, and its alt text as it comes.
#[derive(Debug)]
struct ActiveImage {
    src: String,
    title: String,
    width: Option<u32>,
    is_video: bool,
    alt: String,
}

/// An image, once its alt text is read: a link for a video, an `<img>` for an inline raster
/// image or one from the web, and its alt text for one from anywhere else.
fn write_image(out: &mut String, image: &ActiveImage, held: &HeldBack) {
    let src = held.put_back(&image.src, false);
    let alt = held.put_back(&image.alt, false);
    let title = held.put_back(&image.title, false);
    if image.is_video {
        if is_allowed_image_http_url(&src) {
            let label = Some(alt.trim())
                .filter(|label| !label.is_empty())
                .unwrap_or("Watch video");
            out.push_str(&format!(
                r#"<a href="{}" rel="noopener noreferrer">{}</a>"#,
                safe_html_escape(&src),
                safe_html_escape(label),
            ));
        } else {
            out.push_str(&safe_html_escape(&alt));
        }
    } else if let Some(inline_img) = parse_inline_image_data_uri(&src) {
        write_img_tag(out, &inline_img.data_uri, &alt, &title, image.width);
    } else if is_allowed_image_http_url(&src) {
        write_img_tag(out, &src, &alt, &title, image.width);
    } else {
        out.push_str(&safe_html_escape(&alt));
    }
}

fn render_pulldown_email_html(markdown: &str, held: &HeldBack) -> String {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);

    let parser = Parser::new_ext(markdown, options);
    let mut out = String::with_capacity(markdown.len() + 64);

    // Track whether the current open `<a>` had an allowed href (if false, drop tag and keep text).
    let mut link_stack: Vec<bool> = Vec::new();
    let mut active_image: Option<ActiveImage> = None;
    let mut in_table_head = false;
    let mut table_alignments: Vec<Alignment> = Vec::new();
    let mut cell_index = 0usize;

    for event in parser {
        if let Some(image) = active_image.as_mut() {
            match event {
                Event::Text(t) | Event::Code(t) => image.alt.push_str(&t),
                Event::SoftBreak | Event::HardBreak => image.alt.push(' '),
                Event::End(TagEnd::Image) => {
                    write_image(&mut out, image, held);
                    active_image = None;
                }
                // Emphasis, links and the like in alt text: their words alone.
                _ => {}
            }
            continue;
        }

        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph => out.push_str("<p>"),
                Tag::Heading { level, .. } => {
                    let h = heading_num(level);
                    out.push_str(&format!("<h{h}>"));
                }
                Tag::BlockQuote(_) => out.push_str("<blockquote>"),
                Tag::CodeBlock(kind) => match kind {
                    CodeBlockKind::Fenced(lang) if !lang.trim().is_empty() => {
                        let first_word = lang.split_whitespace().next().unwrap_or("");
                        out.push_str(&format!(
                            r#"<pre><code class="language-{}">"#,
                            safe_html_escape(first_word)
                        ));
                    }
                    _ => out.push_str("<pre><code>"),
                },
                Tag::List(None) => out.push_str("<ul>"),
                Tag::List(Some(1)) => out.push_str("<ol>"),
                Tag::List(Some(start)) => out.push_str(&format!(r#"<ol start="{start}">"#)),
                Tag::Item => out.push_str("<li>"),
                Tag::Emphasis => out.push_str("<em>"),
                Tag::Strong => out.push_str("<strong>"),
                Tag::Strikethrough => out.push_str("<del>"),
                Tag::Link {
                    dest_url, title, ..
                } => {
                    let restored_url = held.put_back(&dest_url, false);
                    if is_allowed_link_url(&restored_url) {
                        out.push_str(&format!(r#"<a href="{}""#, safe_html_escape(&restored_url)));
                        if !title.is_empty() {
                            let restored_title = held.put_back(&title, false);
                            out.push_str(&format!(
                                r#" title="{}""#,
                                safe_html_escape(&restored_title)
                            ));
                        }
                        out.push_str(r#" rel="noopener noreferrer">"#);
                        link_stack.push(true);
                    } else {
                        link_stack.push(false);
                    }
                }
                Tag::Image {
                    dest_url, title, ..
                } => {
                    let parsed = parse_markdown_video_url(&dest_url);
                    active_image = Some(ActiveImage {
                        src: parsed.src,
                        title: title.into_string(),
                        width: parsed.width,
                        is_video: parsed.is_video,
                        alt: String::new(),
                    });
                }
                Tag::Table(aligns) => {
                    table_alignments = aligns;
                    out.push_str("<table>");
                }
                Tag::TableHead => {
                    in_table_head = true;
                    cell_index = 0;
                    out.push_str("<thead><tr>");
                }
                Tag::TableRow => {
                    cell_index = 0;
                    out.push_str("<tr>");
                }
                Tag::TableCell => {
                    let tag_name = if in_table_head { "th" } else { "td" };
                    let align_attr = match table_alignments.get(cell_index) {
                        Some(Alignment::Left) => r#" align="left""#,
                        Some(Alignment::Center) => r#" align="center""#,
                        Some(Alignment::Right) => r#" align="right""#,
                        _ => "",
                    };
                    out.push_str(&format!("<{tag_name}{align_attr}>"));
                    cell_index += 1;
                }
                _ => {}
            },
            Event::End(tag_end) => match tag_end {
                TagEnd::Paragraph => out.push_str("</p>\n"),
                TagEnd::Heading(level) => {
                    let h = heading_num(level);
                    out.push_str(&format!("</h{h}>\n"));
                }
                TagEnd::BlockQuote(_) => out.push_str("</blockquote>\n"),
                TagEnd::CodeBlock => out.push_str("</code></pre>\n"),
                TagEnd::List(ordered) => {
                    out.push_str(if ordered { "</ol>\n" } else { "</ul>\n" });
                }
                TagEnd::Item => out.push_str("</li>\n"),
                TagEnd::Emphasis => out.push_str("</em>"),
                TagEnd::Strong => out.push_str("</strong>"),
                TagEnd::Strikethrough => out.push_str("</del>"),
                TagEnd::Link => {
                    if link_stack.pop() == Some(true) {
                        out.push_str("</a>");
                    }
                }
                TagEnd::Table => out.push_str("</tbody></table>\n"),
                TagEnd::TableHead => {
                    in_table_head = false;
                    out.push_str("</tr></thead><tbody>\n");
                }
                TagEnd::TableRow => out.push_str("</tr>\n"),
                TagEnd::TableCell => {
                    out.push_str(if in_table_head { "</th>" } else { "</td>" });
                }
                _ => {}
            },
            // Footnotes and math are not read (their options are off, as marked has neither):
            // were they, their text would be text.
            Event::Text(text)
            | Event::FootnoteReference(text)
            | Event::InlineMath(text)
            | Event::DisplayMath(text) => out.push_str(&safe_html_escape(&text)),
            Event::Code(code) => {
                out.push_str("<code>");
                out.push_str(&safe_html_escape(&code));
                out.push_str("</code>");
            }
            // Escape ALL raw HTML — zero XSS surface!
            Event::Html(html) | Event::InlineHtml(html) => {
                out.push_str(&safe_html_escape(&html));
            }
            Event::SoftBreak => out.push('\n'),
            Event::HardBreak => out.push_str("<br />\n"),
            Event::Rule => out.push_str("<hr />\n"),
            Event::TaskListMarker(checked) => {
                out.push_str(if checked { "[x] " } else { "[ ] " });
            }
        }
    }

    held.put_back(&out, true)
}

const fn heading_num(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

fn write_img_tag(out: &mut String, src: &str, alt: &str, title: &str, width: Option<u32>) {
    out.push_str(r#"<img src=""#);
    out.push_str(&safe_html_escape(src));
    out.push_str(r#"" alt=""#);
    out.push_str(&safe_html_escape(alt));
    out.push('"');
    if !title.is_empty() {
        out.push_str(r#" title=""#);
        out.push_str(&safe_html_escape(title));
        out.push('"');
    }
    if let Some(w) = width {
        out.push_str(&format!(
            r#" style="max-width:100%;height:auto;width:{w}px;""#
        ));
    } else {
        out.push_str(r#" style="max-width:100%;height:auto;""#);
    }
    out.push_str(" />");
}

/// Renders Markdown into safe email HTML in strictly linear time:
/// - Applies `Base64Data`, `OverLongText`, and `SlowMarkdown(EMAIL_SLOW_MARKDOWN_LIMITS)`.
/// - Caps raw Markdown handed to `pulldown-cmark` to `MAX_MARKED_EMAIL_MARKDOWN_LENGTH` (1 MiB).
/// - Enforces `{http, https, mailto}` link allowlist and `{http, https}` + raster `data:` image allowlist.
/// - Escapes all raw HTML.
/// - Fits the rendered field HTML (abstracting inline images to `cid:`) within
///   `MAX_EMAIL_FIELD_HTML_BYTES` (256 KiB).
pub fn render_email_markdown(markdown: &str) -> String {
    if markdown.is_empty() {
        return String::new();
    }

    let held = RefCell::new(HeldBack::new());
    let hold_text = |text: &str| held.borrow_mut().hold(text, false);
    let hold_lines = |text: &str| held.borrow_mut().hold(text, true);

    // Guard 1: hold back huge base64 runs so OverLongText & SlowMarkdown stay tiny.
    let step1 = hold_back_base64_data(markdown, hold_text);
    // Guard 2: hold back over-long lines & runs.
    let step2 = hold_back_over_long_text(&step1, hold_text);
    // Guard 3: hold back slow Markdown shapes & deep nesting, written back a line on each line.
    // (EMAIL_SLOW_MARKDOWN_LIMITS hold back no code block's content on its own.)
    let step3 = hold_back_slow_markdown(&step2, EMAIL_SLOW_MARKDOWN_LIMITS, hold_lines, hold_text);
    let held = held.into_inner();

    let bounded = cut_markdown(&step3, MAX_MARKED_EMAIL_MARKDOWN_LENGTH);
    let mut html = render_pulldown_email_html(bounded, &held);
    if bounded.len() < step3.len() {
        html.push_str(EMAIL_TRUNCATED_TEXT_NOTE_HTML);
    }

    if EmailSize::get_field_size_in_bytes(&html) > MAX_EMAIL_FIELD_HTML_BYTES {
        let stripped = EmailInlineImages::attach(
            &html,
            Some(EmailInlineImageLimits {
                max_total_bytes: Some(0),
                max_count: Some(0),
            }),
        );
        return EmailSize::cut_html(&stripped.html, MAX_EMAIL_FIELD_HTML_BYTES);
    }

    html
}

// ============================================================================
// 2. EmailInlineImages (Linear `<img ...>` scanner, base64 dedup, CID)
// ============================================================================

/// Inline raster image extracted from email HTML for MIME Content-ID attachment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailInlineImage {
    /// Content-ID referenced as `cid:<content_id>` (without angle brackets).
    pub content_id: String,
    /// Attachment file name (e.g. `image-1.png` or `oneuptime-logo.png`).
    pub file_name: String,
    /// Detected raster MIME type (`image/png`, `image/jpeg`, `image/gif`, `image/webp`).
    pub mime_type: String,
    /// Validated standard base64 payload.
    pub base64: String,
    /// Decoded byte length.
    pub byte_length: usize,
}

/// Email HTML paired with its extracted CID inline image attachments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailHtmlWithInlineImages {
    /// Email HTML referencing attached images via `cid:<content_id>`.
    pub html: String,
    /// Deduplicated inline attachments.
    pub inline_images: Vec<EmailInlineImage>,
}

/// Optional override limits for [`EmailInlineImages::attach`].
#[derive(Debug, Clone, Copy, Default)]
pub struct EmailInlineImageLimits {
    /// Override decoded byte cap across all content images (default `2 MiB`).
    pub max_total_bytes: Option<usize>,
    /// Override maximum number of content images (default `20`).
    pub max_count: Option<usize>,
}

/// One logo/image owned by the email itself (OneUptime logo or carried operator logo).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailOwnImage {
    /// Validated `data:<mime>;base64,...` URI.
    pub data_uri: String,
    /// Attachment file name.
    pub file_name: String,
}

#[derive(Debug, Clone, Copy)]
struct TagAttrSpan {
    value_start: usize,
    value_end: usize,
}

/// Whether an attribute's name may hold `c`: Node's `[^\s"'<>/=]`.
const fn is_attribute_name_char(c: char) -> bool {
    !is_js_whitespace(c) && !matches!(c, '"' | '\'' | '<' | '>' | '/' | '=')
}

/// The first attribute named `target_name` (in any ASCII case) in an `<img ...>` tag, read
/// as Node's `findAttribute` reads one with `ATTRIBUTE_PATTERN` (EmailInlineImages.ts):
/// `\s([^\s"'<>/=]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s>]+)))?`, searched from past
/// "<img". A name starts only after a whitespace character, so `<img/src=x>` has no src; a
/// quote never closed starts an unquoted value; and `src= >` is a src with no value, at the
/// end of its name.
fn find_img_attribute(tag: &str, target_name: &str) -> Option<TagAttrSpan> {
    let mut from = "<img".len();
    loop {
        let name_start = attribute_name_start(tag, from)?;
        let name_end = tag[name_start..]
            .find(|c: char| !is_attribute_name_char(c))
            .map_or(tag.len(), |length| name_start + length);
        let (value, end) = attribute_value(tag, name_end).unwrap_or((
            TagAttrSpan {
                value_start: name_end,
                value_end: name_end,
            },
            name_end,
        ));
        if tag[name_start..name_end].eq_ignore_ascii_case(target_name) {
            return Some(value);
        }
        from = end;
    }
}

/// Where the next attribute's name starts: just after a whitespace character at or after
/// `from`.
fn attribute_name_start(tag: &str, from: usize) -> Option<usize> {
    let mut after_space = false;
    for (at, c) in tag[from..].char_indices() {
        if after_space && is_attribute_name_char(c) {
            return Some(from + at);
        }
        after_space = is_js_whitespace(c);
    }
    None
}

/// The value written after an attribute's name, which ends at `name_end`, and where what
/// was read for it ends - or None when the name has no `=` and a value after it.
fn attribute_value(tag: &str, name_end: usize) -> Option<(TagAttrSpan, usize)> {
    let value = tag[name_end..]
        .trim_start_matches(is_js_whitespace)
        .strip_prefix('=')?
        .trim_start_matches(is_js_whitespace);
    let start = tag.len() - value.len();
    if let Some(quote @ ('"' | '\'')) = value.chars().next() {
        if let Some(length) = value[1..].find(quote) {
            let span = TagAttrSpan {
                value_start: start + 1,
                value_end: start + 1 + length,
            };
            return Some((span, span.value_end + 1));
        }
    }
    // Unquoted - and so is one whose quote never closes, the quote its first character.
    let length = value
        .find(|c: char| is_js_whitespace(c) || c == '>')
        .unwrap_or(value.len());
    let span = TagAttrSpan {
        value_start: start,
        value_end: start + length,
    };
    (length > 0).then_some((span, span.value_end))
}

/// Iterates over every `<img ...>` tag in `html` (linear, no nested `<` inside tag)
/// and replaces each tag with `replace_tag(tag)`.
fn rewrite_img_tags(html: &str, replace_tag: &mut dyn FnMut(&str) -> Option<String>) -> String {
    let bytes = html.as_bytes();
    let mut out = String::new();
    let mut pending = 0usize;
    let mut i = 0usize;

    while i + 4 < bytes.len() {
        if bytes[i] == b'<'
            && bytes[i + 1..i + 4].eq_ignore_ascii_case(b"img")
            && bytes
                .get(i + 4)
                .is_some_and(|&b| !b.is_ascii_alphanumeric() && b != b'_')
        {
            let mut end = i + 4;
            let mut valid = false;
            while end < bytes.len() {
                if bytes[end] == b'>' {
                    valid = true;
                    break;
                }
                if bytes[end] == b'<' {
                    break;
                }
                end += 1;
            }
            if valid {
                let tag = &html[i..=end];
                if let Some(replacement) = replace_tag(tag) {
                    if out.is_empty() {
                        out.reserve(html.len().min(64 * 1024));
                    }
                    out.push_str(&html[pending..i]);
                    out.push_str(&replacement);
                    pending = end + 1;
                }
                i = end + 1;
                continue;
            }
        }
        i += 1;
    }

    if pending == 0 {
        return html.to_owned();
    }
    out.push_str(&html[pending..]);
    out
}

fn left_out_image_notice(alt_text: &str, reason: &str) -> String {
    let cleaned = alt_text.replace('<', "&lt;").replace('>', "&gt;");
    let alt = js_trim(&cleaned);
    let notice = if alt.is_empty() {
        format!("Image {reason}")
    } else {
        format!("{alt}: image {reason}")
    };
    format!(r#"<span style="color:#64748b;font-style:italic;">[{notice}]</span>"#)
}

/// Extracts inline raster `data:` images from email HTML into CID attachments.
#[derive(Debug)]
pub struct EmailInlineImages;

impl EmailInlineImages {
    /// Converts every valid inline raster `data:` `<img>` into a deduplicated
    /// `cid:<uuid>@oneuptime` attachment within `limits` (default `2 MiB` / `20` images).
    pub fn attach(html: &str, limits: Option<EmailInlineImageLimits>) -> EmailHtmlWithInlineImages {
        if html.is_empty() || !html.contains('<') {
            return EmailHtmlWithInlineImages {
                html: html.to_owned(),
                inline_images: Vec::new(),
            };
        }

        let max_total_bytes = limits
            .and_then(|l| l.max_total_bytes)
            .unwrap_or(MAX_INLINE_IMAGE_BYTES);
        let max_count = limits
            .and_then(|l| l.max_count)
            .unwrap_or(MAX_INLINE_IMAGE_COUNT);

        let mut inline_images: Vec<EmailInlineImage> = Vec::new();
        let mut content_ids_by_b64: HashMap<String, String> = HashMap::new();
        let mut total_bytes = 0usize;

        let attached_html = rewrite_img_tags(html, &mut |tag| {
            let src = find_img_attribute(tag, "src")?;
            let src_val = &tag[src.value_start..src.value_end];
            if src_val.len() < 5 || !src_val.as_bytes()[..5].eq_ignore_ascii_case(b"data:") {
                return None;
            }
            let parsed = parse_inline_image_data_uri(src_val)?;
            let cid = if let Some(existing) = content_ids_by_b64.get(&parsed.base64) {
                existing.clone()
            } else {
                if inline_images.len() >= max_count
                    || total_bytes.saturating_add(parsed.byte_length) > max_total_bytes
                {
                    let alt = find_img_attribute(tag, "alt")
                        .map_or("", |a| &tag[a.value_start..a.value_end]);
                    return Some(left_out_image_notice(alt, TOO_LARGE_REASON));
                }
                let new_cid = format!("{}@oneuptime", Uuid::new_v4());
                content_ids_by_b64.insert(parsed.base64.clone(), new_cid.clone());
                total_bytes = total_bytes.saturating_add(parsed.byte_length);
                let file_name = format!(
                    "image-{}.{}",
                    inline_images.len() + 1,
                    parsed.file_extension
                );
                inline_images.push(EmailInlineImage {
                    content_id: new_cid.clone(),
                    file_name,
                    mime_type: parsed.mime_type.as_mime_str().to_owned(),
                    base64: parsed.base64,
                    byte_length: parsed.byte_length,
                });
                new_cid
            };
            Some(format!(
                "{}cid:{cid}{}",
                &tag[..src.value_start],
                &tag[src.value_end..]
            ))
        });

        EmailHtmlWithInlineImages {
            html: attached_html,
            inline_images,
        }
    }

    /// Replaces every inline raster `<img>` with an omitted notice (used when a
    /// mail provider refuses inline images and the email is retried without them).
    pub fn leave_out(html: &str) -> String {
        if html.is_empty() || !html.contains('<') {
            return html.to_owned();
        }
        rewrite_img_tags(html, &mut |tag| {
            let src = find_img_attribute(tag, "src")?;
            let src_val = &tag[src.value_start..src.value_end];
            if src_val.len() < 5 || !src_val.as_bytes()[..5].eq_ignore_ascii_case(b"data:") {
                return None;
            }
            parse_inline_image_data_uri(src_val)?;
            let alt =
                find_img_attribute(tag, "alt").map_or("", |a| &tag[a.value_start..a.value_end]);
            Some(left_out_image_notice(alt, NOT_TAKEN_REASON))
        })
    }

    /// Rewrites `<img src="...">` values using `replace(src) -> Option<String>`.
    pub fn replace_image_sources<F>(html: &str, mut replace: F) -> String
    where
        F: FnMut(&str) -> Option<String>,
    {
        Self::replace_sources(html, &mut replace)
    }

    /// [`Self::replace_image_sources`], compiled once for every `replace`.
    fn replace_sources(html: &str, replace: &mut dyn FnMut(&str) -> Option<String>) -> String {
        if html.is_empty() || !html.contains('<') {
            return html.to_owned();
        }
        rewrite_img_tags(html, &mut |tag| {
            let src = find_img_attribute(tag, "src")?;
            let src_val = &tag[src.value_start..src.value_end];
            let next = replace(src_val)?;
            Some(format!(
                "{}{next}{}",
                &tag[..src.value_start],
                &tag[src.value_end..]
            ))
        })
    }

    /// Attaches one owned image (OneUptime logo or carried logo) outside content limits.
    pub fn attach_image(html: &str, own_image: &EmailOwnImage) -> EmailHtmlWithInlineImages {
        let Some(parsed) = parse_inline_image_data_uri(&own_image.data_uri) else {
            return EmailHtmlWithInlineImages {
                html: html.to_owned(),
                inline_images: Vec::new(),
            };
        };
        if html.is_empty() || !html.contains(&own_image.data_uri) {
            return EmailHtmlWithInlineImages {
                html: html.to_owned(),
                inline_images: Vec::new(),
            };
        }
        let content_id = format!("{}@oneuptime", Uuid::new_v4());
        let mut pointed = 0usize;
        let attached_html = rewrite_img_tags(html, &mut |tag| {
            let src = find_img_attribute(tag, "src")?;
            if tag[src.value_start..src.value_end] != own_image.data_uri {
                return None;
            }
            pointed += 1;
            Some(format!(
                "{}cid:{content_id}{}",
                &tag[..src.value_start],
                &tag[src.value_end..]
            ))
        });

        if pointed == 0 {
            return EmailHtmlWithInlineImages {
                html: html.to_owned(),
                inline_images: Vec::new(),
            };
        }

        EmailHtmlWithInlineImages {
            html: attached_html,
            inline_images: vec![EmailInlineImage {
                content_id,
                file_name: own_image.file_name.clone(),
                mime_type: parsed.mime_type.as_mime_str().to_owned(),
                base64: parsed.base64,
                byte_length: parsed.byte_length,
            }],
        }
    }
}

// ============================================================================
// 3. EmailLogo & EmailCarriedLogos
// ============================================================================

/// Embedded CID-attached OneUptime logo (`oneuptime-logo.png`, never external HTTP!).
#[derive(Debug)]
pub struct EmailLogo;

impl EmailLogo {
    /// Returns the embedded OneUptime logo as a canonical `data:image/png;base64,...` URI.
    pub fn data_url() -> &'static str {
        EMBEDDED_LOGO_DATA_URL
            .get_or_init(|| {
                let candidate = format!(
                    "data:image/png;base64,{}",
                    STANDARD.encode(EMBEDDED_LOGO_PNG)
                );
                parse_inline_image_data_uri(&candidate)
                    .map(|img| img.data_uri)
                    .unwrap_or_default()
            })
            .as_str()
    }

    /// Moves every `<img src="<logo data URL>">` into a CID attachment named `oneuptime-logo.png`.
    pub fn attach(html: &str) -> EmailHtmlWithInlineImages {
        // A logo that could not be read is "", which attach_image() leaves the HTML without.
        EmailInlineImages::attach_image(
            html,
            &EmailOwnImage {
                data_uri: Self::data_url().to_owned(),
                file_name: EMAIL_LOGO_FILE_NAME.to_owned(),
            },
        )
    }
}

/// Carried operator logo (PNG/JPEG/GIF only — WebP rejected for Outlook compatibility).
pub type CarriedLogo = EmailOwnImage;

/// Result of [`EmailCarriedLogos::carry`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailWithCarriedLogos {
    /// HTML with carried logo `<img src>` replaced by their canonical `data:` URIs.
    pub html: String,
    /// Deduplicated carried logos (up to 3) to pass into [`EmailSize::attach_within_limit`].
    pub logos: Vec<CarriedLogo>,
}

fn is_carried_logo_mime(mime: InlineImageMimeType) -> bool {
    matches!(
        mime,
        InlineImageMimeType::Png | InlineImageMimeType::Jpeg | InlineImageMimeType::Gif
    )
}

fn is_safe_attachment_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes.len() > 64 || !bytes[0].is_ascii_alphanumeric() {
        return false;
    }
    bytes[1..]
        .iter()
        .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Converts raw logo bytes (`<= 512 KiB`, PNG/JPEG/GIF only — no WebP) into a [`CarriedLogo`].
pub fn to_carried_logo(bytes: &[u8], base_name: &str) -> Option<CarriedLogo> {
    if bytes.is_empty() || bytes.len() > MAX_CARRIED_LOGO_BYTES {
        return None;
    }
    let candidate = format!("data:image/png;base64,{}", STANDARD.encode(bytes));
    let parsed = parse_inline_image_data_uri(&candidate)?;
    if !is_carried_logo_mime(parsed.mime_type) {
        return None;
    }
    let file_name = format!("{base_name}.{}", parsed.file_extension);
    let safe_name = if is_safe_attachment_name(&file_name) {
        file_name
    } else {
        format!("logo.{}", parsed.file_extension)
    };
    Some(CarriedLogo {
        data_uri: parsed.data_uri,
        file_name: safe_name,
    })
}

/// Whether `text` starts with "http://" or "https://", in any ASCII case.
fn is_web_address(text: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| {
        text.get(..scheme.len())
            .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    })
}

/// An image's src as the address of a logo it could show - its character references
/// decoded and trimmed, as Node's `toWebAddress` reads it (EmailCarriedLogos.ts) - or None
/// when it is not a web address, or longer than [`MAX_LOGO_ADDRESS_LENGTH`] UTF-16 code
/// units (never fewer than its UTF-8 bytes, so only a src longer in bytes is counted).
fn to_web_logo_address(source: &str) -> Option<String> {
    if source.len() > MAX_LOGO_ADDRESS_LENGTH
        && source.encode_utf16().nth(MAX_LOGO_ADDRESS_LENGTH).is_some()
    {
        return None;
    }
    let decoded = decode_character_references(source);
    let address = js_trim(&decoded);
    is_web_address(address).then(|| address.to_owned())
}

/// Embeds operator-uploaded logos (status page / product branding) into email HTML.
#[derive(Debug)]
pub struct EmailCarriedLogos;

impl EmailCarriedLogos {
    /// Reads up to 50 unique `http(s)://` `<img src>` URLs and carries up to 3
    /// validated PNG/JPEG/GIF logos (`<= 512 KiB` each).
    pub fn carry<F>(html: &str, mut read: F) -> EmailWithCarriedLogos
    where
        F: FnMut(&str) -> Option<CarriedLogo>,
    {
        Self::carry_with(html, &mut read)
    }

    /// [`Self::carry`], compiled once for every `read`.
    fn carry_with(
        html: &str,
        read: &mut dyn FnMut(&str) -> Option<CarriedLogo>,
    ) -> EmailWithCarriedLogos {
        // The web addresses its images show, in order, each once.
        let mut addresses: Vec<String> = Vec::new();
        EmailInlineImages::replace_sources(html, &mut |source| {
            if addresses.len() < MAX_ADDRESSES_READ_PER_EMAIL {
                if let Some(address) =
                    to_web_logo_address(source).filter(|address| !addresses.contains(address))
                {
                    addresses.push(address);
                }
            }
            None
        });

        // In the order the email shows them, as Node's Map keeps them.
        let mut carried: Vec<(String, CarriedLogo)> = Vec::new();
        for address in addresses {
            if carried.len() >= MAX_CARRIED_LOGOS_PER_EMAIL {
                break;
            }
            if let Some(logo) = read(&address).and_then(as_carried_logo) {
                carried.push((address, logo));
            }
        }

        if carried.is_empty() {
            return EmailWithCarriedLogos {
                html: html.to_owned(),
                logos: Vec::new(),
            };
        }

        let carried_html = EmailInlineImages::replace_sources(html, &mut |source| {
            let address = to_web_logo_address(source)?;
            carried
                .iter()
                .find(|(carried_address, _)| *carried_address == address)
                .map(|(_, logo)| logo.data_uri.clone())
        });

        // Two addresses of one logo (two pages with the same file) carry it once.
        let mut logos: Vec<CarriedLogo> = Vec::new();
        for (_, logo) in carried {
            if !logos.iter().any(|kept| kept.data_uri == logo.data_uri) {
                logos.push(logo);
            }
        }

        EmailWithCarriedLogos {
            html: carried_html,
            logos,
        }
    }
}

/// The logo a reader answered, as the email carries it - or None unless it is a logo as
/// [`to_carried_logo`] writes one (Node's `readLogo`): an image every mail client draws,
/// small enough, and its data: URL written out as the parser writes it, because it goes
/// into the `<img>` as it is. A name that is not a plain file name becomes `logo.<ext>`.
fn as_carried_logo(logo: CarriedLogo) -> Option<CarriedLogo> {
    let parsed = parse_inline_image_data_uri(&logo.data_uri)?;
    if parsed.data_uri != logo.data_uri
        || !is_carried_logo_mime(parsed.mime_type)
        || parsed.byte_length > MAX_CARRIED_LOGO_BYTES
    {
        return None;
    }
    let file_name = if is_safe_attachment_name(&logo.file_name) {
        logo.file_name
    } else {
        format!("logo.{}", parsed.file_extension)
    };
    Some(CarriedLogo {
        data_uri: parsed.data_uri,
        file_name,
    })
}

// ============================================================================
// 4. EmailSize (`attach_within_limit` & `cut_html`)
// ============================================================================

/// Result of fitting an email's HTML + logos + inline images within `max_bytes`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EmailWithinLimit {
    /// Final email HTML.
    pub html: String,
    /// Attached CID logos (first) and content inline images.
    pub inline_images: Vec<EmailInlineImage>,
    /// `true` if any content image was omitted or HTML was cut to stay within budget.
    pub was_fitted: bool,
}

/// `value` escaped for a double-quoted attribute as Node's `escapeHtmlAttribute` escapes it
/// (EmailSize.ts): `&`, `"`, `<` and `>`, and nothing else.
fn escape_html_attribute(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('"', "&quot;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// Email byte-size measurement and budget enforcement (`MAX_EMAIL_BYTES = 3 MiB`).
#[derive(Debug)]
pub struct EmailSize;

impl EmailSize {
    /// Returns the UTF-8 byte size of `html`.
    pub const fn get_html_size_in_bytes(html: &str) -> usize {
        html.len()
    }

    /// Returns total email size: HTML UTF-8 bytes plus attachment base64 bytes.
    pub fn get_size_in_bytes(email: &EmailHtmlWithInlineImages) -> usize {
        email.html.len()
            + email
                .inline_images
                .iter()
                .map(|img| img.base64.len())
                .sum::<usize>()
    }

    /// Returns the HTML size of a rendered Markdown field with inline images abstracted as `cid:`.
    pub fn get_field_size_in_bytes(html: &str) -> usize {
        EmailInlineImages::attach(html, None).html.len()
    }

    /// Extracts the record link from email template variables (`detailsUrl` first,
    /// then any `*ViewLink` holding an `http(s)://` URL).
    pub fn get_record_link(vars: &HashMap<String, String>) -> Option<String> {
        // Node takes the `*ViewLink` variables in the order they were set, which a HashMap
        // does not keep: here they go by name.
        let mut view_links: Vec<(&String, &String)> = vars
            .iter()
            .filter(|(name, _)| name.ends_with("ViewLink"))
            .collect();
        view_links.sort();
        vars.get("detailsUrl")
            .into_iter()
            .chain(view_links.into_iter().map(|(_, link)| link))
            .map(|candidate| js_trim(candidate))
            .find(|link| is_web_address(link))
            .map(str::to_owned)
    }

    /// Turns [`EMAIL_TRUNCATED_TEXT_NOTE_HTML`] phrases into clickable links to `link`.
    pub fn link_truncated_text_notes(html: &str, link: Option<&str>) -> String {
        let Some(url) = link.filter(|u| !u.is_empty()) else {
            return html.to_owned();
        };
        if !html.contains(EMAIL_TRUNCATED_TEXT_NOTE_HTML) {
            return html.to_owned();
        }
        let linked = EMAIL_TRUNCATED_TEXT_NOTE_HTML.replace(
            EMAIL_TRUNCATED_TEXT_NOTE_LINK_WORDS,
            &format!(
                r#"<a href="{}" style="color:#64748b;">{EMAIL_TRUNCATED_TEXT_NOTE_LINK_WORDS}</a>"#,
                escape_html_attribute(url)
            ),
        );
        html.replace(EMAIL_TRUNCATED_TEXT_NOTE_HTML, &linked)
    }

    /// Attaches OneUptime's logo and any `carried_logos` FIRST (reserving their
    /// bytes before measuring content), then fits content inline images and HTML
    /// within `max_bytes` (default `3 MiB`).
    pub fn attach_within_limit(
        html: &str,
        max_bytes: usize,
        carried_logos: &[EmailOwnImage],
    ) -> EmailWithinLimit {
        let mut with_logos = EmailLogo::attach(html);
        for logo in carried_logos {
            let attached = EmailInlineImages::attach_image(&with_logos.html, logo);
            with_logos.html = attached.html;
            with_logos.inline_images.extend(attached.inline_images);
        }

        let logo_bytes: usize = with_logos
            .inline_images
            .iter()
            .map(|img| img.base64.len())
            .sum();
        let remaining_budget = max_bytes.saturating_sub(logo_bytes);
        let fitted = Self::attach_images_within_limit(&with_logos.html, remaining_budget);

        let mut all_images: Vec<EmailInlineImage> = with_logos
            .inline_images
            .into_iter()
            .filter(|logo| fitted.html.contains(&format!("cid:{}", logo.content_id)))
            .collect();
        all_images.extend(fitted.inline_images);

        EmailWithinLimit {
            html: fitted.html,
            inline_images: all_images,
            was_fitted: fitted.was_fitted,
        }
    }

    fn attach_images_within_limit(html: &str, max_bytes: usize) -> EmailWithinLimit {
        let attached = EmailInlineImages::attach(html, None);
        if Self::get_size_in_bytes(&attached) <= max_bytes {
            return EmailWithinLimit {
                html: attached.html,
                inline_images: attached.inline_images,
                was_fitted: false,
            };
        }

        let html_bytes = attached.html.len();
        if html_bytes < max_bytes {
            let decoded_room = ((max_bytes - html_bytes) * 3) / 4;
            let fewer = EmailInlineImages::attach(
                html,
                Some(EmailInlineImageLimits {
                    max_total_bytes: Some(decoded_room),
                    max_count: None,
                }),
            );
            if Self::get_size_in_bytes(&fewer) <= max_bytes {
                return EmailWithinLimit {
                    html: fewer.html,
                    inline_images: fewer.inline_images,
                    was_fitted: true,
                };
            }
        }

        let no_images = EmailInlineImages::attach(
            html,
            Some(EmailInlineImageLimits {
                max_total_bytes: Some(0),
                max_count: Some(0),
            }),
        );
        EmailWithinLimit {
            html: Self::cut_html(&no_images.html, max_bytes),
            inline_images: Vec::new(),
            was_fitted: true,
        }
    }

    /// Cuts `html` to at most `max_bytes` UTF-8 bytes, appending
    /// [`EMAIL_TRUNCATED_TEXT_NOTE_HTML`], and NEVER splitting a multi-byte
    /// UTF-8 character, an `<...>` HTML tag, or an `&...;` entity (`<= 32` UTF-16 code units).
    pub fn cut_html(html: &str, max_bytes: usize) -> String {
        if html.len() <= max_bytes {
            return html.to_owned();
        }
        let budget = max_bytes.saturating_sub(EMAIL_TRUNCATED_TEXT_NOTE_HTML.len());
        let mut cut = floor_char_boundary(html, budget);

        // Never split inside an `<...>` HTML tag.
        let prefix = &html[..cut];
        if let Some(last_lt) = prefix.rfind('<') {
            let last_gt = prefix.rfind('>');
            if last_gt.is_none_or(|gt| last_lt > gt) {
                cut = last_lt;
            }
        }

        // Never split inside an `&...;` character reference: an `&` with no `;` or `>` after
        // it, at most 32 UTF-16 code units back, as Node measures it.
        let prefix = &html[..cut];
        if let Some(last_amp) = prefix.rfind('&') {
            let after_semi = prefix.rfind(';').is_none_or(|s| last_amp > s);
            let after_gt = prefix.rfind('>').is_none_or(|g| last_amp > g);
            if after_semi && after_gt && prefix[last_amp..].encode_utf16().nth(32).is_none() {
                cut = last_amp;
            }
        }

        let mut out = String::with_capacity(cut + EMAIL_TRUNCATED_TEXT_NOTE_HTML.len());
        out.push_str(&html[..cut]);
        out.push_str(EMAIL_TRUNCATED_TEXT_NOTE_HTML);
        out
    }
}

// ============================================================================
// 5. EmailPlainText (Linear HTML-to-Text Converter)
// ============================================================================

/// The character a named reference stands for (Node's `NAMED_REFERENCES`), in any letter case.
fn decode_named_entity(name: &str) -> Option<char> {
    Some(match name.to_ascii_lowercase().as_str() {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        "nbsp" => ' ',
        "middot" => '\u{00B7}',
        "copy" => '\u{00A9}',
        "reg" => '\u{00AE}',
        "trade" => '\u{2122}',
        "hellip" => '\u{2026}',
        "mdash" => '\u{2014}',
        "ndash" => '\u{2013}',
        "bull" => '\u{2022}',
        "rarr" => '\u{2192}',
        "larr" => '\u{2190}',
        "lsquo" => '\u{2018}',
        "rsquo" => '\u{2019}',
        "ldquo" => '\u{201C}',
        "rdquo" => '\u{201D}',
        "laquo" => '\u{00AB}',
        "raquo" => '\u{00BB}',
        "times" => '\u{00D7}',
        "deg" => '\u{00B0}',
        "zwnj" => '\u{200C}',
        "zwj" => '\u{200D}',
        _ => return None,
    })
}

/// The longest reference read, `&` to `;`: "&#x10FFFF;" and the longest name known.
const MAX_REFERENCE_LENGTH: usize = 12;

/// The code point the reference `text` starts with names, and its length (to just past its
/// `;`). A number names any code point Unicode has - half of a surrogate pair too - as Node's
/// `characterOf` reads one.
fn reference_at(text: &str) -> Option<(u32, usize)> {
    let rest = text.strip_prefix('&')?;
    let semi = rest
        .bytes()
        .take(MAX_REFERENCE_LENGTH)
        .position(|b| b == b';')?;
    let name = &rest[..semi];
    let end = 1 + semi + 1;
    let Some(number) = name.strip_prefix('#') else {
        return decode_named_entity(name).map(|c| (u32::from(c), end));
    };
    let (digits, radix) = match number.strip_prefix(['x', 'X']) {
        Some(hex) => (hex, 16),
        None => (number, 10),
    };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    u32::from_str_radix(digits, radix)
        .ok()
        .filter(|code_point| (1..=0x10_FFFF).contains(code_point))
        .map(|code_point| (code_point, end))
}

/// Decodes HTML named and numeric character references once, as Node's
/// `decodeCharacterReferences` (packages/Common/Server/Utils/Mail/EmailPlainText.ts) does:
/// `&amp;lt;` is `&lt;`, never `<`, and names it does not know and numbers that are no
/// character stay as they are written. A reference to half of a surrogate pair is joined to
/// the other half when that is the next reference, as JavaScript joins the two, and is U+FFFD -
/// what a lone half goes out as - on its own. (Node looks names up in a plain object, so
/// `&constructor;` and `&__proto__;` come out there as what `Object.prototype` holds; they
/// stay as written here.)
pub fn decode_character_references(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut search = 0;
    while let Some(found) = text[search..].find('&') {
        let at = search + found;
        let Some((code_point, length)) = reference_at(&text[at..]) else {
            search = at + 1;
            continue;
        };
        let mut end = at + length;
        let mut decoded = char::from_u32(code_point);
        if (0xD800..0xDC00).contains(&code_point) {
            if let Some((low @ 0xDC00..=0xDFFF, low_length)) = reference_at(&text[end..]) {
                decoded = char::from_u32(0x1_0000 + ((code_point - 0xD800) << 10) + (low - 0xDC00));
                end += low_length;
            }
        }
        out.push_str(&text[copied..at]);
        out.push(decoded.unwrap_or(char::REPLACEMENT_CHARACTER));
        copied = end;
        search = end;
    }
    out.push_str(&text[copied..]);
    out
}

/// Whitespace as JavaScript reads it in `\s`, `trim()` and `parseInt`: the space separators,
/// the line terminators, tab, vertical tab, form feed and the byte order mark - but not
/// U+0085, which Rust's `char::is_whitespace` counts.
const fn is_js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{B}' | '\u{C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202F}'
                | '\u{205F}'
                | '\u{3000}'
                | '\u{FEFF}'
    )
}

/// `text.trim()` as JavaScript trims.
fn js_trim(text: &str) -> &str {
    text.trim_matches(is_js_whitespace)
}

/// `parseInt(value, 10)` as JavaScript reads it: whitespace, a sign, then the digits up to
/// the first character that is not one - `None` (`NaN`) when no digit follows. A number past
/// what a double holds reads as infinity, as in Node.
fn parse_js_int(value: &str) -> Option<f64> {
    let rest = value.trim_start_matches(is_js_whitespace);
    let (negative, unsigned) = match rest.strip_prefix('-') {
        Some(unsigned) => (true, unsigned),
        None => (false, rest.strip_prefix('+').unwrap_or(rest)),
    };
    let digits = unsigned.bytes().take_while(u8::is_ascii_digit).count();
    let magnitude: f64 = unsigned[..digits].parse().ok()?;
    Some(if negative { -magnitude } else { magnitude })
}

/// A whole number as JavaScript writes it (`String(n)`): its digits below 10^21, exponent
/// notation from there (`1e+21`), and `Infinity`.
fn js_number_text(number: f64) -> String {
    if number.is_infinite() {
        return if number > 0.0 {
            "Infinity"
        } else {
            "-Infinity"
        }
        .to_owned();
    }
    if number.abs() < 1e21 {
        // Every whole double below 10^21 fits an i128 exactly; -0 is written "0".
        return (number as i128).to_string();
    }
    format!("{number:e}").replacen('e', "e+", 1)
}

fn is_never_shown_tag(name: &str) -> bool {
    matches!(
        name,
        "head" | "title" | "style" | "script" | "template" | "noscript"
    )
}

fn is_raw_text_tag(name: &str) -> bool {
    matches!(name, "style" | "script" | "iframe" | "noembed" | "noframes")
}

fn is_void_tag(name: &str) -> bool {
    matches!(
        name,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "source"
            | "track"
            | "wbr"
    )
}

fn is_paragraph_tag(name: &str) -> bool {
    matches!(
        name,
        "p" | "h1"
            | "h2"
            | "h3"
            | "h4"
            | "h5"
            | "h6"
            | "ul"
            | "ol"
            | "blockquote"
            | "pre"
            | "table"
    )
}

fn is_line_tag(name: &str) -> bool {
    matches!(
        name,
        "div"
            | "tr"
            | "li"
            | "dt"
            | "dd"
            | "section"
            | "article"
            | "header"
            | "footer"
            | "center"
            | "tbody"
            | "thead"
            | "tfoot"
    )
}

// ---------------------------------------------------------------------------
// Reading an email's HTML as Node's `replaceHtmlMarkup` (packages/Common/Types/HtmlMarkup.ts)
// reads it with `rawTextElements`, as `EmailPlainText.fromHtml` does:
//
// - every `<` opens markup; a comment ends at the first `-->` after its `<!-` (`<!-->` and
//   `<!--->` end at once), a tag at its first `>` outside a quoted attribute value;
// - a `<` whose markup never ends is dropped on its own, and the text after it stays;
// - `script`, `style`, `iframe`, `noembed` and `noframes` are markup whole, start tag to the
//   `>` of their end tag; what `title`, `textarea` and `xmp` hold is read on its own, so
//   nothing in it runs past their end tag; a start tag no end tag follows is an ordinary tag.
//
// It reads in time that grows with the length of the HTML alone, as Node's does.
// ---------------------------------------------------------------------------

/// What the reading leaves where each tag or comment was (Node's `TAG_MARK`). The text is
/// parted at it afterwards, as Node parts it.
const TAG_MARK: char = '\0';

const COMMENT_OPEN: &str = "<!--";
const COMMENT_CLOSE: &str = "-->";

/// The elements read by name, and whether what one holds is never shown - markup whole, start
/// tag to end tag - rather than text, read on its own.
const NAMED_ELEMENTS: [(&str, bool); 8] = [
    ("script", true),
    ("style", true),
    ("iframe", true),
    ("noembed", true),
    ("noframes", true),
    ("title", false),
    ("textarea", false),
    ("xmp", false),
];

/// Whether a tag's name ends at this byte, as a browser's tokenizer reads one: at ASCII
/// whitespace, a `/` or the `>`.
const fn ends_tag_name(byte: u8) -> bool {
    matches!(byte, b'\t' | b'\n' | b'\x0C' | b'\r' | b' ' | b'/' | b'>')
}

/// Whether `html` holds `name` at `at`, in any letter case, and then the end of a name.
fn names_at(html: &str, at: usize, name: &str) -> bool {
    let written = &html.as_bytes()[at..];
    written
        .get(..name.len())
        .is_some_and(|written_name| written_name.eq_ignore_ascii_case(name.as_bytes()))
        && written.get(name.len()).copied().is_some_and(ends_tag_name)
}

/// Where the first end tag of `name` at or after `from` starts: `</`, the name in any letter
/// case, then the end of a name.
fn find_end_tag(html: &str, from: usize, name: &str) -> Option<usize> {
    let mut search = from;
    while let Some(found) = html[search..].find("</") {
        let at = search + found;
        if names_at(html, at + 2, name) {
            return Some(at);
        }
        search = at + 2;
    }
    None
}

/// Where the tag whose body starts at `body` (just after its `<`) ends: just past its first
/// `>` outside a quoted attribute value, or `None` when it never ends. A quote opens a value
/// only where one can start - after `=` and any whitespace - and the value runs to the next
/// quote of its kind; anywhere else a quote is text in the tag.
fn scan_tag_end(html: &str, body: usize) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut value_next = false;
    for (offset, c) in html[body..].char_indices() {
        if let Some(open_quote) = quote {
            if c == open_quote {
                quote = None;
            }
            continue;
        }
        match c {
            '>' => return Some(body + offset + 1),
            '"' | '\'' if value_next => {
                quote = Some(c);
                value_next = false;
            }
            '=' => value_next = true,
            c if is_js_whitespace(c) => {}
            _ => value_next = false,
        }
    }
    None
}

/// [`scan_tag_end`] for every body position from `from` on, worked out once from the end of
/// the text (Node's `findTagEnds`): once one tag is found never to end, every later one is
/// looked up here, so a text of `<` that never end is still read in linear time.
#[derive(Debug)]
struct TagEnds {
    /// The body position entry 0 is.
    from: usize,
    /// For each byte from `from` on (read at character starts), where a tag whose body
    /// starts there ends.
    ends: Vec<Option<NonZeroUsize>>,
}

impl TagEnds {
    fn new(html: &str, from: usize) -> Self {
        // The end, read from a position outside any attribute value.
        let mut ends: Vec<Option<NonZeroUsize>> = vec![None; html.len() - from + 1];
        // The end, read from the next position after an "=", where a quote opens a value.
        let mut next_value_end: Option<NonZeroUsize> = None;
        // The nearest quote of each kind after the position being read.
        let mut next_double_quote: Option<usize> = None;
        let mut next_single_quote: Option<usize> = None;

        for (entry, c) in html[from..].char_indices().rev() {
            let next_end = ends[entry + c.len_utf8()];
            let (end, value_end) = match c {
                '>' => {
                    let end = NonZeroUsize::new(from + entry + 1);
                    (end, end)
                }
                '=' => (next_value_end, next_value_end),
                '"' | '\'' => {
                    let next_quote = if c == '"' {
                        &mut next_double_quote
                    } else {
                        &mut next_single_quote
                    };
                    // The value runs to the next quote of its kind; the tag goes on after it.
                    let value_end = next_quote.and_then(|close| ends[close + 1]);
                    *next_quote = Some(entry);
                    (next_end, value_end)
                }
                c if is_js_whitespace(c) => (next_end, next_value_end),
                // Anything else after an "=" is an unquoted value, which no quote opens.
                _ => (next_end, next_end),
            };
            ends[entry] = end;
            next_value_end = value_end;
        }

        Self { from, ends }
    }

    fn end_of(&self, body: usize) -> Option<usize> {
        self.ends[body - self.from].map(NonZeroUsize::get)
    }
}

/// Where a named element whose start tag was read ends.
#[derive(Debug, Clone, Copy)]
enum ElementEnd {
    /// A hidden element: just past the `>` of its end tag.
    Whole(usize),
    /// A text element: where its end tag starts.
    Text(usize),
}

/// What one reading of a text keeps track of (the locals of Node's `replaceHtmlMarkup`).
#[derive(Debug)]
struct Reading<'h> {
    html: &'h str,
    /// Where every tag ends, from the body of the first tag found never to end on.
    tag_ends: Option<TagEnds>,
    /// Whether a comment was found never to close: no `-->` is left for a later one either,
    /// and the text after it is not searched again.
    no_comment_close: bool,
    /// For each named element, whether a start tag was found that no end tag follows: then
    /// none follows a later one either.
    no_end_tag: [bool; NAMED_ELEMENTS.len()],
}

impl<'h> Reading<'h> {
    const fn new(html: &'h str) -> Self {
        Self {
            html,
            tag_ends: None,
            no_comment_close: false,
            no_end_tag: [false; NAMED_ELEMENTS.len()],
        }
    }

    /// Where the comment at `open` ends: just past the first `-->` after its `<!-`.
    fn comment_end(&mut self, open: usize) -> Option<usize> {
        if self.no_comment_close {
            return None;
        }
        let search_from = open + 2;
        let close = self.html[search_from..].find(COMMENT_CLOSE);
        self.no_comment_close = close.is_none();
        close.map(|at| search_from + at + COMMENT_CLOSE.len())
    }

    /// Where the tag at `open` ends ([`scan_tag_end`]), looked up in [`TagEnds`] once a tag
    /// was found never to end.
    fn tag_end(&mut self, open: usize) -> Option<usize> {
        if let Some(ends) = &self.tag_ends {
            return ends.end_of(open + 1);
        }
        let end = scan_tag_end(self.html, open + 1);
        if end.is_none() {
            self.tag_ends = Some(TagEnds::new(self.html, open + 1));
        }
        end
    }

    /// Where the named element whose start tag ends at `tag_end` ends, or `None` when no end
    /// tag follows - the start tag is then an ordinary tag.
    fn element_end(&mut self, element: usize, tag_end: usize) -> Option<ElementEnd> {
        if self.no_end_tag[element] {
            return None;
        }
        let (name, hidden) = NAMED_ELEMENTS[element];
        let end = find_end_tag(self.html, tag_end, name).and_then(|end_tag_at| {
            if !hidden {
                return Some(ElementEnd::Text(end_tag_at));
            }
            let after_name = end_tag_at + 2 + name.len();
            self.html[after_name..]
                .find('>')
                .map(|at| ElementEnd::Whole(after_name + at + 1))
        });
        if end.is_none() {
            self.no_end_tag[element] = true;
        }
        end
    }
}

/// An email's HTML read as text with a [`TAG_MARK`] where each tag or comment was, and those
/// tags and comments as they are written.
#[derive(Debug, Default)]
struct MarkupReader<'a> {
    marked: String,
    tags: Vec<&'a str>,
}

impl<'a> MarkupReader<'a> {
    fn markup(&mut self, markup: &'a str) {
        self.marked.push(TAG_MARK);
        self.tags.push(markup);
    }

    fn read(&mut self, html: &'a str, raw_text_elements: bool) {
        let Some(first_open) = html.find('<') else {
            self.marked.push_str(html);
            return;
        };
        // No markup that starts after the last ">" can end; with no ">" after the first "<",
        // none ends at all and every "<" goes on its own.
        let last_greater_than = match html.rfind('>') {
            Some(at) if at > first_open => at,
            _ => {
                html.split('<').for_each(|text| self.marked.push_str(text));
                return;
            }
        };

        let mut reading = Reading::new(html);
        let mut index = 0;
        while let Some(found) = html[index..].find('<') {
            let open = index + found;
            self.marked.push_str(&html[index..open]);
            // A "<" whose markup never ends goes on its own, and the text after it stays.
            index = open + 1;
            if open > last_greater_than {
                continue;
            }
            if html[open..].starts_with(COMMENT_OPEN) {
                if let Some(end) = reading.comment_end(open) {
                    self.markup(&html[open..end]);
                    index = end;
                }
                continue;
            }
            let Some(tag_end) = reading.tag_end(open) else {
                continue;
            };
            let element = NAMED_ELEMENTS
                .iter()
                .position(|&(name, _)| raw_text_elements && names_at(html, open + 1, name));
            match element.and_then(|element| reading.element_end(element, tag_end)) {
                Some(ElementEnd::Whole(end)) => {
                    self.markup(&html[open..end]);
                    index = end;
                }
                Some(ElementEnd::Text(end_tag_at)) => {
                    // Its content is read on its own, its end tag next. A run of "<" that ends
                    // the content goes, as Node's reading drops it.
                    let content = html[tag_end..end_tag_at].trim_end_matches('<');
                    self.markup(&html[open..tag_end]);
                    self.read(content, false);
                    index = end_tag_at;
                }
                None => {
                    self.markup(&html[open..tag_end]);
                    index = tag_end;
                }
            }
        }
        self.marked.push_str(&html[index..]);
    }
}

// ---------------------------------------------------------------------------
// The walk over what was read: Node's `EmailPlainText.fromHtml`
// (packages/Common/Server/Utils/Mail/EmailPlainText.ts), element by element.
// ---------------------------------------------------------------------------

/// The classes of a label whose value follows on its line - "Severity: Critical": a detail
/// card's (`Partials/DetailBoxField`) and a stat tile's ("Downtime: 21m").
const LABEL_CLASSES: [&str; 2] = ["st-DetailCard-label", "st-Stat-label"];

/// A start tag: its name and the attributes the text reads.
#[derive(Debug, Default)]
struct ParsedStartTag {
    name: String,
    href: Option<String>,
    alt: Option<String>,
    style: Option<String>,
    class: Option<String>,
    aria_hidden: Option<String>,
    hidden: bool,
    start: Option<String>,
    is_self_closing: bool,
}

impl ParsedStartTag {
    /// Whether it is a label whose value follows on its line: its class attribute, parted at
    /// spaces, names a label class (Node's `isLabelTag`).
    fn is_label(&self) -> bool {
        self.class.as_deref().is_some_and(|class| {
            class
                .split(' ')
                .any(|name| LABEL_CLASSES.contains(&js_trim(name)))
        })
    }

    /// Whether its own attributes or style keep it from being shown (Node's
    /// `isHiddenByItself`).
    fn is_hidden_by_itself(&self) -> bool {
        self.hidden
            || self
                .aria_hidden
                .as_deref()
                .is_some_and(|value| js_trim(value).to_lowercase() == "true")
            || self.style.as_deref().is_some_and(|style| {
                style
                    .to_lowercase()
                    .chars()
                    .filter(|&c| !is_js_whitespace(c))
                    .collect::<String>()
                    .contains("display:none")
            })
    }
}

/// A start tag read a character at a time to the first `>` outside a quoted value (Node's
/// `readStartTag`).
fn parse_start_tag(markup: &str) -> ParsedStartTag {
    let bytes = markup.as_bytes();
    let is_name_end = |b: u8| b.is_ascii_whitespace() || matches!(b, b'/' | b'>' | b'=');
    let mut i = 1usize;
    while i < bytes.len() && !is_name_end(bytes[i]) {
        i += 1;
    }
    let mut tag = ParsedStartTag {
        name: markup[1..i].to_lowercase(),
        is_self_closing: markup.ends_with("/>"),
        ..ParsedStartTag::default()
    };
    // Node reads the tag in UTF-16 code units. Where it steps into the middle of a surrogate
    // pair (past a stray "=" and its value, below), the pair's second half starts a name: one
    // that names no attribute it reads.
    let mut in_pair = false;

    while i < bytes.len() && bytes[i] != b'>' {
        if !in_pair && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
            continue;
        }
        let name_start = i;
        while i < bytes.len() && !is_name_end(bytes[i]) {
            i += 1;
        }
        let attribute = markup[name_start..i].to_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut value = "";
        if bytes.get(i) == Some(&b'=') {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let value_start;
            match bytes.get(i).copied() {
                Some(quote @ (b'"' | b'\'')) => {
                    value_start = i + 1;
                    i = markup[value_start..]
                        .find(char::from(quote))
                        .map_or(markup.len(), |at| value_start + at);
                    value = &markup[value_start..i];
                    i += 1;
                }
                _ => {
                    value_start = i;
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                    value = &markup[value_start..i];
                }
            }
        }
        let value = || Some(value.to_owned());
        if std::mem::take(&mut in_pair) {
            continue;
        }
        match attribute.as_str() {
            // Nothing a name can start with (an "="): Node steps one code unit more, past what
            // follows its value - a whole character, or the first half of a surrogate pair.
            "" => {
                if let Some(c) = markup.get(i..).and_then(|rest| rest.chars().next()) {
                    i += c.len_utf8();
                    in_pair = c.len_utf16() == 2;
                }
            }
            "href" => tag.href = value(),
            "alt" => tag.alt = value(),
            "style" => tag.style = value(),
            "class" => tag.class = value(),
            "aria-hidden" => tag.aria_hidden = value(),
            "hidden" => tag.hidden = true,
            "start" => tag.start = value(),
            _ => {}
        }
    }

    tag
}

/// The name of an end tag (`"</td >"` is `td`).
fn end_tag_name(markup: &str) -> String {
    markup[2..]
        .split(|c: char| c == '>' || c == '/' || c.is_ascii_whitespace())
        .next()
        .unwrap_or_default()
        .to_lowercase()
}

/// A link's address as a reader is told it: web and mail addresses only, and never empty.
fn shown_link_address(href: &str) -> Option<String> {
    let address = decode_character_references(js_trim(href));
    let lower = address.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Some(address)
    } else if lower.starts_with("mailto:") {
        Some(address["mailto:".len()..].to_owned()).filter(|address| !address.is_empty())
    } else {
        None
    }
}

/// Every run of spaces, tabs, line breaks and form feeds as one space.
fn collapse_whitespace(text: &str) -> String {
    let mut collapsed = String::with_capacity(text.len());
    let mut in_whitespace = false;
    for c in text.chars() {
        let is_whitespace = matches!(c, ' ' | '\t' | '\n' | '\r' | '\x0C');
        if !is_whitespace {
            collapsed.push(c);
        } else if !in_whitespace {
            collapsed.push(' ');
        }
        in_whitespace = is_whitespace;
    }
    collapsed
}

/// The text, built a piece at a time: spaces held until a word shows they part words, and the
/// line breaks between blocks held until there is a line to break.
#[derive(Debug)]
struct TextWriter {
    buf: String,
    /// How many UTF-16 units were written: the length Node measures.
    length: usize,
    pending_space: bool,
    /// Line breaks owed before the next words (1: a new line, 2: a blank line).
    pending_breaks: usize,
    at_line_start: bool,
    /// After a label: the block breaks before its value are a space.
    is_joining: bool,
}

impl TextWriter {
    const fn new() -> Self {
        Self {
            buf: String::new(),
            length: 0,
            pending_space: false,
            pending_breaks: 0,
            at_line_start: true,
            is_joining: false,
        }
    }

    fn push(&mut self, piece: &str) {
        self.buf.push_str(piece);
        self.length += piece.encode_utf16().count();
    }

    /// A label's words end with a colon, unless they end in one already.
    fn end_label(&mut self) {
        if self.buf.chars().next_back().is_some_and(is_word_ending) {
            self.push(":");
        }
    }

    fn break_line(&mut self, breaks: usize) {
        if self.buf.is_empty() || self.is_joining {
            return;
        }
        self.pending_breaks = self.pending_breaks.max(breaks);
        self.pending_space = false;
    }

    /// A line break written where it is: a `<br>`.
    fn hard_break(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        self.flush_breaks();
        self.push("\n");
        self.at_line_start = true;
        self.pending_space = false;
    }

    fn space(&mut self) {
        if !self.at_line_start {
            self.pending_space = true;
        }
    }

    /// What is written next goes on this line, after a space: a label's value.
    fn join_next_block(&mut self) {
        self.pending_breaks = 0;
        self.is_joining = true;
        self.space();
    }

    fn write(&mut self, words: &str) {
        if words.is_empty() {
            return;
        }
        self.flush_breaks();
        if self.pending_space && !self.at_line_start {
            self.push(" ");
        }
        self.pending_space = false;
        self.push(words);
        self.is_joining = false;
        self.at_line_start = words.ends_with('\n');
    }

    /// Text as a reader sees it: a run of spaces, tabs and line breaks is one space, and the
    /// writer places the spaces at its ends.
    fn write_collapsed(&mut self, text: &str) {
        let collapsed = collapse_whitespace(text);
        if collapsed.starts_with(' ') {
            self.space();
        }
        let words = js_trim(&collapsed);
        if !words.is_empty() {
            self.write(words);
            if collapsed.ends_with(' ') {
                self.space();
            }
        }
    }

    fn flush_breaks(&mut self) {
        if self.pending_breaks > 0 && !self.buf.is_empty() {
            self.push(&"\n".repeat(self.pending_breaks));
            self.at_line_start = true;
            self.pending_space = false;
        }
        self.pending_breaks = 0;
    }
}

/// The characters below U+10000 that `char::is_alphanumeric` counts and JavaScript's
/// `[\p{L}\p{N}]` does not - the marks and symbols Unicode counts as alphabetic: Devanagari's
/// vowel signs (Hindi "गंभीरता" ends in one), Arabic's harakat, circled letters - as inclusive
/// ranges. Worked out with Node 26 (Unicode 17) against Rust 1.100 (Unicode 18); a character
/// only a later Unicode assigns is left to `is_alphanumeric`.
#[rustfmt::skip]
const ALPHABETIC_MARKS: [(u16, u16); 156] = [
    (0x0345, 0x0345), (0x0363, 0x036F), (0x05B0, 0x05BD), (0x05BF, 0x05BF), (0x05C1, 0x05C2),
    (0x05C4, 0x05C5), (0x05C7, 0x05C7), (0x0610, 0x061A), (0x064B, 0x0657), (0x0659, 0x065F),
    (0x0670, 0x0670), (0x06D6, 0x06DC), (0x06E1, 0x06E4), (0x06E7, 0x06E8), (0x06ED, 0x06ED),
    (0x0711, 0x0711), (0x0730, 0x073F), (0x07A6, 0x07B0), (0x0816, 0x0817), (0x081B, 0x0823),
    (0x0825, 0x0827), (0x0829, 0x082C), (0x0897, 0x0897), (0x08D4, 0x08DF), (0x08E3, 0x08E9),
    (0x08F0, 0x0903), (0x093A, 0x093B), (0x093E, 0x094C), (0x094E, 0x094F), (0x0955, 0x0957),
    (0x0962, 0x0963), (0x0981, 0x0983), (0x09BE, 0x09C4), (0x09C7, 0x09C8), (0x09CB, 0x09CC),
    (0x09D7, 0x09D7), (0x09E2, 0x09E3), (0x0A01, 0x0A03), (0x0A3E, 0x0A42), (0x0A47, 0x0A48),
    (0x0A4B, 0x0A4C), (0x0A51, 0x0A51), (0x0A70, 0x0A71), (0x0A75, 0x0A75), (0x0A81, 0x0A83),
    (0x0ABE, 0x0AC5), (0x0AC7, 0x0AC9), (0x0ACB, 0x0ACC), (0x0AE2, 0x0AE3), (0x0AFA, 0x0AFC),
    (0x0B01, 0x0B03), (0x0B3E, 0x0B44), (0x0B47, 0x0B48), (0x0B4B, 0x0B4C), (0x0B56, 0x0B57),
    (0x0B62, 0x0B63), (0x0B82, 0x0B82), (0x0BBE, 0x0BC2), (0x0BC6, 0x0BC8), (0x0BCA, 0x0BCC),
    (0x0BD7, 0x0BD7), (0x0C00, 0x0C04), (0x0C3E, 0x0C44), (0x0C46, 0x0C48), (0x0C4A, 0x0C4C),
    (0x0C55, 0x0C56), (0x0C62, 0x0C63), (0x0C81, 0x0C83), (0x0CBE, 0x0CC4), (0x0CC6, 0x0CC8),
    (0x0CCA, 0x0CCC), (0x0CD5, 0x0CD6), (0x0CE2, 0x0CE3), (0x0CF3, 0x0CF3), (0x0D00, 0x0D03),
    (0x0D3E, 0x0D44), (0x0D46, 0x0D48), (0x0D4A, 0x0D4C), (0x0D57, 0x0D57), (0x0D62, 0x0D63),
    (0x0D81, 0x0D83), (0x0DCF, 0x0DD4), (0x0DD6, 0x0DD6), (0x0DD8, 0x0DDF), (0x0DF2, 0x0DF3),
    (0x0E31, 0x0E31), (0x0E34, 0x0E3A), (0x0E4D, 0x0E4D), (0x0EB1, 0x0EB1), (0x0EB4, 0x0EB9),
    (0x0EBB, 0x0EBC), (0x0ECD, 0x0ECD), (0x0F71, 0x0F83), (0x0F8D, 0x0F97), (0x0F99, 0x0FBC),
    (0x102B, 0x1036), (0x1038, 0x1038), (0x103B, 0x103E), (0x1056, 0x1059), (0x105E, 0x1060),
    (0x1062, 0x1064), (0x1067, 0x106D), (0x1071, 0x1074), (0x1082, 0x108D), (0x108F, 0x108F),
    (0x109A, 0x109D), (0x1712, 0x1713), (0x1732, 0x1733), (0x1752, 0x1753), (0x1772, 0x1773),
    (0x17B6, 0x17C8), (0x1885, 0x1886), (0x18A9, 0x18A9), (0x1920, 0x192B), (0x1930, 0x1938),
    (0x1A17, 0x1A1B), (0x1A55, 0x1A5E), (0x1A61, 0x1A74), (0x1ABF, 0x1AC0), (0x1ACC, 0x1ACE),
    (0x1B00, 0x1B04), (0x1B35, 0x1B43), (0x1B80, 0x1B82), (0x1BA1, 0x1BA9), (0x1BAC, 0x1BAD),
    (0x1BE7, 0x1BF1), (0x1C24, 0x1C36), (0x1DD3, 0x1DF4), (0x24B6, 0x24E9), (0x2DE0, 0x2DFF),
    (0xA674, 0xA67B), (0xA69E, 0xA69F), (0xA802, 0xA802), (0xA80B, 0xA80B), (0xA823, 0xA827),
    (0xA880, 0xA881), (0xA8B4, 0xA8C3), (0xA8C5, 0xA8C5), (0xA8FF, 0xA8FF), (0xA926, 0xA92A),
    (0xA947, 0xA952), (0xA980, 0xA983), (0xA9B4, 0xA9BF), (0xA9E5, 0xA9E5), (0xAA29, 0xAA36),
    (0xAA43, 0xAA43), (0xAA4C, 0xAA4D), (0xAA7B, 0xAA7D), (0xAAB0, 0xAAB0), (0xAAB2, 0xAAB4),
    (0xAAB7, 0xAAB8), (0xAABE, 0xAABE), (0xAAEB, 0xAAEF), (0xAAF5, 0xAAF5), (0xABE3, 0xABEA),
    (0xFB1E, 0xFB1E),
];

/// Whether a label whose words end in `last` takes a colon: Node's `WORD_ENDING`,
/// `/[\p{L}\p{N})\]"'\u{2019}\u{201D}]/u`, tested on the last UTF-16 unit written - for a
/// character past U+FFFF, half of one, which never matches.
fn is_word_ending(last: char) -> bool {
    let Ok(unit) = u16::try_from(u32::from(last)) else {
        return false;
    };
    let marks_from = ALPHABETIC_MARKS.partition_point(|&(_, end)| end < unit);
    let is_mark = ALPHABETIC_MARKS
        .get(marks_from)
        .is_some_and(|&(first, _)| first <= unit);
    (last.is_alphanumeric() && !is_mark)
        || matches!(last, ')' | ']' | '"' | '\'' | '\u{2019}' | '\u{201D}')
}

/// One open element, and what the text keeps of it.
#[derive(Debug)]
struct OpenElement {
    name: String,
    is_hidden: bool,
    is_pre: bool,
    /// A list: whether it numbers its items, and the next number.
    is_ordered_list: bool,
    next_item: f64,
    /// A link: its address, and where its words start in the text (byte, and UTF-16 unit).
    address: Option<String>,
    words_from: usize,
    words_from_length: usize,
    /// A row: whether a cell of it was written.
    has_cell: bool,
    /// A table: whether it holds data (has header cells), not only layout.
    is_data_table: bool,
    /// A cell of a data table: what is in it stays on the row's line.
    is_data_cell: bool,
    /// A label whose value follows on its line.
    is_label: bool,
}

/// The walk: what is open, and the text written so far.
#[derive(Debug)]
struct PlainTextWalk {
    writer: TextWriter,
    /// What is open, outermost first.
    open: Vec<OpenElement>,
    /// How many elements of each name are open.
    open_names: HashMap<String, usize>,
    /// The open tables, rows and lists - indices into `open` - innermost last: a cell's table
    /// and row, an item's list.
    tables: Vec<usize>,
    rows: Vec<usize>,
    lists: Vec<usize>,
    /// How many data table cells are open: inside one, blocks part no lines.
    data_cells_open: usize,
}

impl PlainTextWalk {
    fn new() -> Self {
        Self {
            writer: TextWriter::new(),
            open: Vec::new(),
            open_names: HashMap::new(),
            tables: Vec::new(),
            rows: Vec::new(),
            lists: Vec::new(),
            data_cells_open: 0,
        }
    }

    fn is_hidden(&self) -> bool {
        self.open.last().is_some_and(|element| element.is_hidden)
    }

    fn is_pre(&self) -> bool {
        self.open.last().is_some_and(|element| element.is_pre)
    }

    /// A block starts or ends: a line of its own, or a space in a data cell.
    fn break_line(&mut self, breaks: usize) {
        if self.data_cells_open > 0 {
            self.writer.space();
        } else {
            self.writer.break_line(breaks);
        }
    }

    /// The text between two tags.
    fn text(&mut self, text: &str) {
        if text.is_empty() || self.is_hidden() {
            return;
        }
        let decoded = decode_character_references(text);
        if self.is_pre() {
            self.writer.write(&decoded);
        } else {
            self.writer.write_collapsed(&decoded);
        }
    }

    /// A tag or comment.
    fn markup(&mut self, markup: &str) {
        // A comment, a conditional comment or a doctype says nothing.
        if markup.starts_with("<!") {
            return;
        }
        if markup.starts_with("</") {
            self.end_tag(&end_tag_name(markup));
        } else {
            self.start_tag(parse_start_tag(markup));
        }
    }

    /// An end tag ends every element left open inside the innermost one of its name, and that
    /// one; with nothing of its name open, it ends nothing.
    fn end_tag(&mut self, name: &str) {
        if self.open_names.get(name).is_none_or(|&count| count == 0) {
            return;
        }
        while let Some(element) = self.open.pop() {
            let is_the_one = element.name == name;
            self.close(element);
            if is_the_one {
                break;
            }
        }
    }

    fn start_tag(&mut self, tag: ParsedStartTag) {
        let name = tag.name.as_str();
        if name.is_empty() || is_raw_text_tag(name) {
            return;
        }
        let hidden = self.is_hidden() || is_never_shown_tag(name) || tag.is_hidden_by_itself();

        // Header cells: the table holds data, a row a line.
        if matches!(name, "th" | "thead") {
            if let Some(&table) = self.tables.last() {
                self.open[table].is_data_table = true;
            }
        }
        let is_data_cell = !hidden
            && matches!(name, "td" | "th")
            && self
                .tables
                .last()
                .is_some_and(|&table| self.open[table].is_data_table);

        if !hidden && self.show_start_tag(&tag, is_data_cell) {
            return;
        }
        if is_void_tag(name) || tag.is_self_closing {
            return;
        }

        let start = tag.start.as_deref().filter(|start| !start.is_empty());
        let element = OpenElement {
            is_hidden: hidden,
            is_pre: !hidden && (name == "pre" || self.is_pre()),
            is_ordered_list: name == "ol",
            next_item: parse_js_int(start.unwrap_or("1")).unwrap_or(1.0),
            address: tag
                .href
                .as_deref()
                .filter(|_| name == "a")
                .and_then(shown_link_address),
            words_from: self.writer.buf.len(),
            words_from_length: self.writer.length,
            has_cell: false,
            is_data_table: false,
            is_data_cell,
            is_label: !hidden && tag.is_label(),
            name: tag.name,
        };

        let index = self.open.len();
        match element.name.as_str() {
            "table" => self.tables.push(index),
            "tr" => self.rows.push(index),
            "ul" | "ol" => self.lists.push(index),
            _ => {}
        }
        if is_data_cell {
            self.data_cells_open += 1;
        }
        *self.open_names.entry(element.name.clone()).or_default() += 1;
        self.open.push(element);
    }

    /// What a shown start tag writes where it is; `true` for a line break, a rule or an
    /// image, which are written whole there.
    fn show_start_tag(&mut self, tag: &ParsedStartTag, is_data_cell: bool) -> bool {
        match tag.name.as_str() {
            "br" => {
                if self.data_cells_open > 0 {
                    self.writer.space();
                } else {
                    self.writer.hard_break();
                }
                return true;
            }
            "hr" => {
                self.break_line(2);
                self.writer.write("---");
                self.break_line(2);
                return true;
            }
            "img" => {
                let alt = decode_character_references(tag.alt.as_deref().unwrap_or_default());
                self.writer.write(js_trim(&collapse_whitespace(&alt)));
                return true;
            }
            _ => {}
        }

        if tag.is_label() {
            // A detail card's rows are lines, label and value on each.
            self.break_line(1);
        } else if is_paragraph_tag(&tag.name) {
            self.break_line(2);
        } else if is_line_tag(&tag.name) {
            self.break_line(1);
        }

        match tag.name.as_str() {
            "td" | "th" => {
                if let Some(&row) = self.rows.last() {
                    if self.open[row].has_cell {
                        self.writer.space();
                        if is_data_cell {
                            self.writer.write("|");
                            self.writer.space();
                        }
                    }
                    self.open[row].has_cell = true;
                }
            }
            "li" => match self.lists.last() {
                Some(&list) if self.open[list].is_ordered_list => {
                    let number = self.open[list].next_item;
                    self.writer.write(&format!("{}. ", js_number_text(number)));
                    self.open[list].next_item = number + 1.0;
                }
                _ => self.writer.write("- "),
            },
            _ => {}
        }
        false
    }

    /// An element ends.
    fn close(&mut self, element: OpenElement) {
        let index = self.open.len();
        for stack in [&mut self.tables, &mut self.rows, &mut self.lists] {
            if stack.last() == Some(&index) {
                stack.pop();
            }
        }
        if element.is_data_cell {
            self.data_cells_open -= 1;
        }
        if !element.is_hidden {
            self.leave(&element);
        }
        // Every open element was counted under its name when it opened.
        self.open_names
            .entry(element.name)
            .and_modify(|count| *count -= 1);
    }

    /// What a shown element leaves after itself when it ends.
    fn leave(&mut self, element: &OpenElement) {
        if let Some(address) = element.address.as_deref() {
            // Its words are read back only when they are about as long as the address, the
            // only words that can be it: a link around a whole table of links is never read
            // back again for each of them.
            let words_length = self.writer.length - element.words_from_length;
            let words = (words_length <= address.encode_utf16().count() + 2)
                .then(|| js_trim(&self.writer.buf[element.words_from..]));
            if words != Some(address) {
                let shown = if words == Some("") {
                    address.to_owned()
                } else {
                    format!("({address})")
                };
                self.writer.space();
                self.writer.write(&shown);
            }
        }

        // A label's value follows on its line. A label with nothing to read ends as the block
        // it is: joining, it would put the value on the line before it.
        if element.is_label && self.writer.length > element.words_from_length {
            self.writer.end_label();
            self.writer.join_next_block();
        } else if is_paragraph_tag(&element.name) {
            self.break_line(2);
        } else if is_line_tag(&element.name) {
            self.break_line(1);
        }
    }

    /// The text, once every element left open is closed.
    fn finish(mut self) -> String {
        while let Some(element) = self.open.pop() {
            self.close(element);
        }
        self.writer.buf
    }
}

/// HTML-to-plain-text converter for `multipart/alternative` emails: the text part of an email,
/// as Node's `EmailPlainText.fromHtml` writes it.
#[derive(Debug)]
pub struct EmailPlainText;

impl EmailPlainText {
    /// The text a reader reads in an email's HTML, the way a screen reader says it, bounded to
    /// `max_length` (default [`MAX_EMAIL_TEXT_PART_LENGTH`] = 512 Ki).
    pub fn from_html(html: &str, max_length: Option<usize>) -> String {
        if html.is_empty() {
            return String::new();
        }
        let max_len = max_length.unwrap_or(MAX_EMAIL_TEXT_PART_LENGTH);

        let mut reader = MarkupReader::default();
        reader.read(html, true);
        let mut walk = PlainTextWalk::new();
        for (index, text) in reader.marked.split(TAG_MARK).enumerate() {
            walk.text(text);
            if let Some(markup) = reader.tags.get(index) {
                walk.markup(markup);
            }
        }

        cut_plain_text(&tidy_plain_text(&walk.finish()), max_len)
    }
}

/// The finished text: no spaces or tabs at the end of a line, at most one blank line in a
/// row, and none at either end (Node's `tidy`).
fn tidy_plain_text(raw: &str) -> String {
    let mut kept = Vec::new();
    let mut blank_lines = 0usize;
    for line in raw.split('\n') {
        let trimmed = line.trim_end_matches([' ', '\t']);
        if trimmed.is_empty() {
            blank_lines += 1;
            if blank_lines > 1 {
                continue;
            }
        } else {
            blank_lines = 0;
        }
        kept.push(trimmed);
    }
    js_trim(&kept.join("\n")).to_owned()
}

/// A text longer than `max_length` UTF-16 units cut with the note a cut email ends with
/// (Node's `cutToLength`): at the last line break in the second half of the room the note
/// leaves, or else where that room ends - halfway through a character past U+FFFF, if one
/// is there, whose first half Node keeps and which goes out as U+FFFD.
fn cut_plain_text(text: &str, max_length: usize) -> String {
    if text.encode_utf16().count() <= max_length {
        return text.to_owned();
    }
    let room = max_length.saturating_sub(EMAIL_TRUNCATED_TEXT_NOTE.encode_utf16().count() + 2);

    // Where the room ends (a byte, and whether it halves a character there), and the last line
    // break in its second half.
    let mut room_end = (text.len(), false);
    let mut line_break = None;
    let mut unit = 0;
    for (byte, c) in text.char_indices() {
        // A line break right where the room ends counts (`lastIndexOf("\n", room)`).
        if c == '\n' && 2 * unit > room {
            line_break = Some(byte);
        }
        if unit + c.len_utf16() > room {
            room_end = (byte, unit < room);
            break;
        }
        unit += c.len_utf16();
    }

    let kept = match (line_break, room_end) {
        (Some(byte), _) | (None, (byte, false)) => {
            text[..byte].trim_end_matches(is_js_whitespace).to_owned()
        }
        (None, (byte, true)) => format!("{}\u{FFFD}", &text[..byte]),
    };
    format!("{kept}\n\n{EMAIL_TRUNCATED_TEXT_NOTE}")
}
