//! Server email Markdown rendering, `EmailSize`, `EmailInlineImages`,
//! `EmailLogo`, `EmailCarriedLogos`, and linear `EmailPlainText`.

pub(super) use crate::escape::safe_html_escape;
pub(super) use crate::guards::{
    floor_char_boundary, hold_back_base64_data, hold_back_over_long_text, hold_back_slow_markdown,
    parse_inline_image_data_uri, parse_markdown_video_url, InlineImageMimeType,
    EMAIL_SLOW_MARKDOWN_LIMITS,
};
pub(super) use base64::engine::general_purpose::STANDARD;
pub(super) use base64::Engine as _;
pub(super) use ou_config::js::{is_whitespace as is_js_whitespace, trim as js_trim};
pub(super) use pulldown_cmark::{
    Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd,
};
pub(super) use serde::{Deserialize, Serialize};
pub(super) use std::cell::RefCell;
pub(super) use std::collections::HashMap;
pub(super) use std::num::NonZeroUsize;
pub(super) use std::sync::OnceLock;
pub(super) use uuid::Uuid;

mod bare_addresses;
mod plain_text;
mod safe_html;
mod styled_tags;

pub use plain_text::*;
pub use safe_html::SafeHtml;

// ============================================================================
// Constants
// ============================================================================

/// Maximum Markdown bytes handed to the email Markdown parser (`1 MiB`).
pub const MAX_MARKED_EMAIL_MARKDOWN_LENGTH: usize = 1024 * 1024;
/// Maximum total email payload (HTML UTF-8 + attachment base64 bytes, `3 MiB`).
pub const MAX_EMAIL_BYTES: usize = 3 * 1024 * 1024;
/// Maximum HTML bytes rendered by a single email Markdown field (`256 KiB`).
pub const MAX_EMAIL_FIELD_HTML_BYTES: usize = 256 * 1024;
/// Where the rendering of a field ends, its inline images counted: a table cell of two bytes is
/// some 340 bytes of HTML, and an image can be shown once for each of thousands of references.
const MAX_RENDERED_FIELD_BYTES: usize = 32 * 1024 * 1024;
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

/// The HTML of `markdown`, and whether that is all of it.
fn render_pulldown_email_html(markdown: &str, held: &HeldBack) -> (String, bool) {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);

    let parser = Parser::new_ext(markdown, options).into_offset_iter();
    let parser = bare_addresses::as_links(markdown, parser);
    let mut out = String::with_capacity(markdown.len() + 64);

    // Track whether the current open `<a>` had an allowed href (if false, drop tag and keep text).
    let mut link_stack: Vec<bool> = Vec::new();
    let mut active_image: Option<ActiveImage> = None;
    let mut in_table_head = false;
    let mut table_alignments: Vec<Alignment> = Vec::new();
    let mut cell_index = 0usize;
    let mut rows_above = 0usize;
    let mut is_whole = true;

    for event in parser {
        if out.len() > MAX_RENDERED_FIELD_BYTES {
            let end_tags = styled_tags::end_tags(&out);
            out.push_str(&end_tags);
            is_whole = false;
            break;
        }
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
                Tag::List(start) => out.push_str(&styled_tags::list(start)),
                Tag::Item => out.push_str(styled_tags::LIST_ITEM),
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
                    let restored_url = held.put_back(&dest_url, false);
                    let parsed = parse_markdown_video_url(&restored_url);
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
                    rows_above = 0;
                    out.push_str(styled_tags::TABLE);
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
                    let align = table_alignments
                        .get(cell_index)
                        .copied()
                        .unwrap_or(Alignment::None);
                    out.push_str(&styled_tags::table_cell(in_table_head, align, rows_above));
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
                    out.push_str(if ordered { "</ol>" } else { "</ul>" });
                }
                TagEnd::Item => out.push_str("</li>"),
                TagEnd::Emphasis => out.push_str("</em>"),
                TagEnd::Strong => out.push_str("</strong>"),
                TagEnd::Strikethrough => out.push_str("</del>"),
                TagEnd::Link => {
                    if link_stack.pop() == Some(true) {
                        out.push_str("</a>");
                    }
                }
                TagEnd::Table => out.push_str("</tbody></table>"),
                TagEnd::TableHead => {
                    in_table_head = false;
                    out.push_str("</tr></thead><tbody>");
                }
                TagEnd::TableRow => {
                    rows_above += 1;
                    out.push_str("</tr>");
                }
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
                out.push_str(styled_tags::CODE_SPAN);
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

    (held.put_back(&out, true), is_whole)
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
/// - Makes a link of a web address that stands in the text by itself.
/// - Escapes all raw HTML.
/// - Gives tables, lists and code the inline styles of Node's email renderer.
/// - Fits the rendered field HTML (abstracting inline images to `cid:`) within
///   `MAX_EMAIL_FIELD_HTML_BYTES` (256 KiB). The part that is shown keeps its images.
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
    let (mut html, is_whole) = render_pulldown_email_html(bounded, &held);
    if !is_whole || bounded.len() < step3.len() {
        html.push_str(EMAIL_TRUNCATED_TEXT_NOTE_HTML);
    }

    // Measured and cut with each picture as the attachment it goes out as: its data takes no room
    // from the text, and no cut falls into it.
    let attached = EmailInlineImages::attach(&html, None);
    if attached.html.len() <= MAX_EMAIL_FIELD_HTML_BYTES {
        return html;
    }
    let images = &attached.inline_images;
    EmailInlineImages::replace_image_sources(&cut_field(&attached.html), |source| {
        let content_id = source.strip_prefix("cid:")?;
        let image = images.iter().find(|image| image.content_id == content_id)?;
        Some(format!("data:{};base64,{}", image.mime_type, image.base64))
    })
}

/// The start of a field's HTML that is longer than [`MAX_EMAIL_FIELD_HTML_BYTES`], with the end
/// tags of what the cut left open: a table left open takes the rest of the email into its last
/// cell.
fn cut_field(html: &str) -> String {
    let most = MAX_EMAIL_FIELD_HTML_BYTES - EMAIL_TRUNCATED_TEXT_NOTE_HTML.len();
    let mut room_for_end_tags = 1024;
    loop {
        let kept = html_up_to(html, most.saturating_sub(room_for_end_tags));
        let end_tags = styled_tags::end_tags(kept);
        if end_tags.len() <= room_for_end_tags {
            return format!("{kept}{end_tags}{EMAIL_TRUNCATED_TEXT_NOTE_HTML}");
        }
        room_for_end_tags = end_tags.len();
    }
}

/// The start of `html`, at most `max_bytes` of it, NEVER splitting a multi-byte UTF-8 character,
/// an `<...>` HTML tag, or an `&...;` entity (`<= 32` UTF-16 code units).
fn html_up_to(html: &str, max_bytes: usize) -> &str {
    let mut cut = floor_char_boundary(html, max_bytes);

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

    &html[..cut]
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
    ou_config::escape::escape_html_basic(value)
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

    /// Turns [`EMAIL_TRUNCATED_TEXT_NOTE_HTML`] phrases into clickable links to `link`,
    /// accepting only valid `http(s)://` web addresses.
    pub fn link_truncated_text_notes(html: &str, link: Option<&str>) -> String {
        let Some(url) = link.map(js_trim).filter(|u| is_web_address(u)) else {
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
    /// [`EMAIL_TRUNCATED_TEXT_NOTE_HTML`], and never inside a character, a tag or an entity.
    pub fn cut_html(html: &str, max_bytes: usize) -> String {
        if html.len() <= max_bytes {
            return html.to_owned();
        }
        let budget = max_bytes.saturating_sub(EMAIL_TRUNCATED_TEXT_NOTE_HTML.len());
        format!(
            "{}{EMAIL_TRUNCATED_TEXT_NOTE_HTML}",
            html_up_to(html, budget)
        )
    }
}
