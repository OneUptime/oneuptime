//! Server email Markdown rendering, `EmailSize`, `EmailInlineImages`,
//! `EmailLogo`, `EmailCarriedLogos`, and linear `EmailPlainText`.

use crate::escape::safe_html_escape;
use crate::guards::{
    cut_to_length, floor_char_boundary, hold_back_base64_data, hold_back_over_long_text,
    hold_back_slow_markdown, parse_inline_image_data_uri, parse_markdown_video_url,
    InlineImageMimeType, EMAIL_SLOW_MARKDOWN_LIMITS,
};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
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

const HELD_OPEN: &str = "\u{E010}HELD";
const HELD_CLOSE: &str = "\u{E011}";

static EMBEDDED_LOGO_PNG: &[u8] = include_bytes!("../assets/oneuptime-email-logo.png");
static EMBEDDED_LOGO_DATA_URL: OnceLock<String> = OnceLock::new();

// ============================================================================
// 1. Linear `pulldown-cmark` Email Markdown Renderer
// ============================================================================

#[derive(Debug, Clone)]
struct HeldEntry {
    text: String,
    as_lines: bool,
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

fn restore_held_raw(input: &str, held: &[HeldEntry]) -> String {
    if held.is_empty() || !input.contains(HELD_OPEN) {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    while let Some(rel) = input[cursor..].find(HELD_OPEN) {
        let open = cursor + rel;
        let idx_start = open + HELD_OPEN.len();
        let Some(close_rel) = input[idx_start..].find(HELD_CLOSE) else {
            break;
        };
        let idx_end = idx_start + close_rel;
        if let Ok(entry_idx) = input[idx_start..idx_end].parse::<usize>() {
            if let Some(entry) = held.get(entry_idx) {
                out.push_str(&input[cursor..open]);
                // Recursively restore nested held tokens (at most 2 levels: base64 -> overlong -> slow).
                let resolved = restore_held_raw(&entry.text, held);
                out.push_str(&resolved);
                cursor = idx_end + HELD_CLOSE.len();
                continue;
            }
        }
        out.push_str(&input[cursor..idx_start]);
        cursor = idx_start;
    }
    out.push_str(&input[cursor..]);
    out
}

fn restore_held_html(html: &str, held: &[HeldEntry]) -> String {
    if held.is_empty() || !html.contains(HELD_OPEN) {
        return html.to_owned();
    }
    let mut out = String::with_capacity(html.len());
    let mut cursor = 0usize;
    while let Some(rel) = html[cursor..].find(HELD_OPEN) {
        let open = cursor + rel;
        let idx_start = open + HELD_OPEN.len();
        let Some(close_rel) = html[idx_start..].find(HELD_CLOSE) else {
            break;
        };
        let idx_end = idx_start + close_rel;
        if let Ok(entry_idx) = html[idx_start..idx_end].parse::<usize>() {
            if let Some(entry) = held.get(entry_idx) {
                out.push_str(&html[cursor..open]);
                let resolved = restore_held_raw(&entry.text, held);
                let escaped = safe_html_escape(&resolved);
                if entry.as_lines {
                    out.push_str(&escaped.replace('\n', "<br />"));
                } else {
                    out.push_str(&escaped);
                }
                cursor = idx_end + HELD_CLOSE.len();
                continue;
            }
        }
        out.push_str(&html[cursor..idx_start]);
        cursor = idx_start;
    }
    out.push_str(&html[cursor..]);
    out
}

fn render_pulldown_email_html(markdown: &str, held: &[HeldEntry]) -> String {
    let mut options = Options::empty();
    options.insert(Options::ENABLE_TABLES);
    options.insert(Options::ENABLE_STRIKETHROUGH);
    options.insert(Options::ENABLE_TASKLISTS);

    let parser = Parser::new_ext(markdown, options);
    let mut out = String::with_capacity(markdown.len() + 64);

    // Track whether the current open `<a>` had an allowed href (if false, drop tag and keep text).
    let mut link_stack: Vec<bool> = Vec::new();
    // Track open `<img>` tag collection: `(src, title, width, is_video, alt_buffer)`.
    struct ActiveImage {
        src: String,
        title: String,
        width: Option<u32>,
        is_video: bool,
        alt: String,
    }
    let mut active_image: Option<ActiveImage> = None;
    let mut in_table_head = false;
    let mut table_alignments: Vec<Alignment> = Vec::new();
    let mut cell_index = 0usize;

    for event in parser {
        if let Some(img) = active_image.as_mut() {
            match event {
                Event::Text(t) | Event::Code(t) => {
                    img.alt.push_str(&t);
                }
                Event::SoftBreak | Event::HardBreak => {
                    img.alt.push(' ');
                }
                Event::End(TagEnd::Image) => {
                    if let Some(done) = active_image.take() {
                        let restored_src = restore_held_raw(&done.src, held);
                        let restored_alt = restore_held_raw(&done.alt, held);
                        let restored_title = restore_held_raw(&done.title, held);
                        if done.is_video {
                            if is_allowed_image_http_url(&restored_src) {
                                let label = if restored_alt.trim().is_empty() {
                                    "Watch video"
                                } else {
                                    restored_alt.trim()
                                };
                                out.push_str(&format!(
                                    r#"<a href="{}" rel="noopener noreferrer">{}</a>"#,
                                    safe_html_escape(&restored_src),
                                    safe_html_escape(label),
                                ));
                            } else {
                                out.push_str(&safe_html_escape(&restored_alt));
                            }
                        } else if let Some(inline_img) = parse_inline_image_data_uri(&restored_src)
                        {
                            write_img_tag(
                                &mut out,
                                &inline_img.data_uri,
                                &restored_alt,
                                &restored_title,
                                done.width,
                            );
                        } else if is_allowed_image_http_url(&restored_src) {
                            write_img_tag(
                                &mut out,
                                &restored_src,
                                &restored_alt,
                                &restored_title,
                                done.width,
                            );
                        } else if !restored_alt.is_empty() {
                            out.push_str(&safe_html_escape(&restored_alt));
                        }
                    }
                }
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
                    let restored_url = restore_held_raw(&dest_url, held);
                    if is_allowed_link_url(&restored_url) {
                        out.push_str(&format!(r#"<a href="{}""#, safe_html_escape(&restored_url)));
                        if !title.is_empty() {
                            let restored_title = restore_held_raw(&title, held);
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
            Event::Text(text) => out.push_str(&safe_html_escape(&text)),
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
            Event::FootnoteReference(_) | Event::InlineMath(_) | Event::DisplayMath(_) => {}
        }
    }

    restore_held_html(&out, held)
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

    let held: std::cell::RefCell<Vec<HeldEntry>> = std::cell::RefCell::new(Vec::new());
    let make_token = |slice: &str, as_lines: bool| -> String {
        let mut h = held.borrow_mut();
        let id = h.len();
        h.push(HeldEntry {
            text: slice.to_owned(),
            as_lines,
        });
        format!("{HELD_OPEN}{id}{HELD_CLOSE}")
    };

    // Guard 1: hold back huge base64 runs so OverLongText & SlowMarkdown stay tiny.
    let step1 = hold_back_base64_data(markdown, |s| make_token(s, false));
    // Guard 2: hold back over-long lines & runs.
    let step2 = hold_back_over_long_text(&step1, |s| make_token(s, false));
    // Guard 3: hold back slow Markdown shapes & deep nesting.
    let step3 = hold_back_slow_markdown(
        &step2,
        EMAIL_SLOW_MARKDOWN_LIMITS,
        |s| make_token(s, true),
        |s| make_token(s, false),
    );

    let held = held.into_inner();

    let was_capped = step3.len() > MAX_MARKED_EMAIL_MARKDOWN_LENGTH;
    let bounded = if was_capped {
        let cut = floor_char_boundary(&step3, MAX_MARKED_EMAIL_MARKDOWN_LENGTH);
        &step3[..cut]
    } else {
        &step3
    };

    let mut html = render_pulldown_email_html(bounded, &held);
    if was_capped && !html.contains(EMAIL_TRUNCATED_TEXT_NOTE_HTML) {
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

/// Finds the first HTML attribute named `target_name` (ASCII case-insensitive)
/// inside an `<img ...>` tag slice without regexes.
fn find_img_attribute(tag: &str, target_name: &str) -> Option<TagAttrSpan> {
    let bytes = tag.as_bytes();
    let mut i = 4usize; // past "<img"
    while i < bytes.len() && bytes[i] != b'>' {
        while i < bytes.len() && (bytes[i].is_ascii_whitespace() || bytes[i] == b'/') {
            i += 1;
        }
        if i >= bytes.len() || bytes[i] == b'>' {
            break;
        }
        let name_start = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'=' | b'/' | b'>')
        {
            i += 1;
        }
        let name = &tag[name_start..i];
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let (val_start, val_end) = if bytes.get(i) == Some(&b'=') {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            match bytes.get(i).copied() {
                Some(q @ (b'"' | b'\'')) => {
                    let vs = i + 1;
                    let mut ve = vs;
                    while ve < bytes.len() && bytes[ve] != q {
                        ve += 1;
                    }
                    i = (ve + 1).min(bytes.len());
                    (vs, ve)
                }
                _ => {
                    let vs = i;
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                    (vs, i)
                }
            }
        } else {
            (i, i)
        };

        if name.eq_ignore_ascii_case(target_name) {
            return Some(TagAttrSpan {
                value_start: val_start,
                value_end: val_end,
            });
        }
    }
    None
}

/// Iterates over every `<img ...>` tag in `html` (linear, no nested `<` inside tag)
/// and replaces each tag with `replace_tag(tag)`.
fn rewrite_img_tags<F>(html: &str, mut replace_tag: F) -> String
where
    F: FnMut(&str) -> Option<String>,
{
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
    let alt = cleaned.trim();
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

        let attached_html = rewrite_img_tags(html, |tag| {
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
        rewrite_img_tags(html, |tag| {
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
        if html.is_empty() || !html.contains('<') {
            return html.to_owned();
        }
        rewrite_img_tags(html, |tag| {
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
        let attached_html = rewrite_img_tags(html, |tag| {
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
        let data_uri = Self::data_url();
        if data_uri.is_empty() {
            return EmailHtmlWithInlineImages {
                html: html.to_owned(),
                inline_images: Vec::new(),
            };
        }
        EmailInlineImages::attach_image(
            html,
            &EmailOwnImage {
                data_uri: data_uri.to_owned(),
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

fn to_web_logo_address(source: &str) -> Option<String> {
    if source.len() > MAX_LOGO_ADDRESS_LENGTH {
        return None;
    }
    let decoded = decode_character_references(source);
    let trimmed = decoded.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Some(trimmed.to_owned())
    } else {
        None
    }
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
        let mut addresses: Vec<String> = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();

        EmailInlineImages::replace_image_sources(html, |source| {
            if addresses.len() < MAX_ADDRESSES_READ_PER_EMAIL {
                if let Some(addr) = to_web_logo_address(source) {
                    if seen.insert(addr.clone()) {
                        addresses.push(addr);
                    }
                }
            }
            None
        });

        let mut carried: HashMap<String, CarriedLogo> = HashMap::new();
        for addr in addresses {
            if carried.len() >= MAX_CARRIED_LOGOS_PER_EMAIL {
                break;
            }
            if let Some(logo) = read(&addr) {
                if let Some(parsed) = parse_inline_image_data_uri(&logo.data_uri) {
                    if parsed.data_uri == logo.data_uri
                        && is_carried_logo_mime(parsed.mime_type)
                        && parsed.byte_length <= MAX_CARRIED_LOGO_BYTES
                    {
                        let file_name = if is_safe_attachment_name(&logo.file_name) {
                            logo.file_name
                        } else {
                            format!("logo.{}", parsed.file_extension)
                        };
                        carried.insert(
                            addr,
                            CarriedLogo {
                                data_uri: parsed.data_uri,
                                file_name,
                            },
                        );
                    }
                }
            }
        }

        if carried.is_empty() {
            return EmailWithCarriedLogos {
                html: html.to_owned(),
                logos: Vec::new(),
            };
        }

        let carried_html = EmailInlineImages::replace_image_sources(html, |source| {
            let addr = to_web_logo_address(source)?;
            carried.get(&addr).map(|l| l.data_uri.clone())
        });

        let mut logos: Vec<CarriedLogo> = Vec::new();
        let mut kept_uris: HashSet<String> = HashSet::new();
        for logo in carried.into_values() {
            if kept_uris.insert(logo.data_uri.clone()) {
                logos.push(logo);
            }
        }

        EmailWithCarriedLogos {
            html: carried_html,
            logos,
        }
    }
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
        if let Some(details) = vars.get("detailsUrl") {
            let trimmed = details.trim();
            if is_allowed_image_http_url(trimmed) {
                return Some(trimmed.to_owned());
            }
        }
        let mut keys: Vec<&String> = vars.keys().filter(|k| k.ends_with("ViewLink")).collect();
        keys.sort();
        for k in keys {
            let trimmed = vars[k].trim();
            if is_allowed_image_http_url(trimmed) {
                return Some(trimmed.to_owned());
            }
        }
        None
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
                safe_html_escape(url)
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
    /// UTF-8 character, an `<...>` HTML tag, or an `&...;` entity (`<= 32` bytes).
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

        // Never split inside an `&...;` character entity up to 32 bytes long.
        let prefix = &html[..cut];
        if let Some(last_amp) = prefix.rfind('&') {
            let after_semi = prefix.rfind(';').is_none_or(|s| last_amp > s);
            let after_gt = prefix.rfind('>').is_none_or(|g| last_amp > g);
            if after_semi && after_gt && cut - last_amp <= 32 {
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

fn decode_named_entity(name: &str) -> Option<&'static str> {
    match name.to_ascii_lowercase().as_str() {
        "amp" => Some("&"),
        "lt" => Some("<"),
        "gt" => Some(">"),
        "quot" => Some("\""),
        "apos" => Some("'"),
        "nbsp" => Some(" "),
        "middot" => Some("\u{00B7}"),
        "copy" => Some("\u{00A9}"),
        "reg" => Some("\u{00AE}"),
        "trade" => Some("\u{2122}"),
        "hellip" => Some("\u{2026}"),
        "mdash" => Some("\u{2014}"),
        "ndash" => Some("\u{2013}"),
        "bull" => Some("\u{2022}"),
        "rarr" => Some("\u{2192}"),
        "larr" => Some("\u{2190}"),
        "lsquo" => Some("\u{2018}"),
        "rsquo" => Some("\u{2019}"),
        "ldquo" => Some("\u{201C}"),
        "rdquo" => Some("\u{201D}"),
        "laquo" => Some("\u{00AB}"),
        "raquo" => Some("\u{00BB}"),
        "times" => Some("\u{00D7}"),
        "deg" => Some("\u{00B0}"),
        "zwnj" => Some("\u{200C}"),
        "zwj" => Some("\u{200D}"),
        _ => None,
    }
}

/// Decodes HTML named and numeric character references once in strictly linear time.
pub fn decode_character_references(text: &str) -> String {
    if !text.contains('&') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut copied = 0usize;
    let mut pos = 0usize;

    while let Some(rel) = text[pos..].find('&') {
        let amp = pos + rel;
        let Some(semi_rel) = text[amp + 1..].find(';') else {
            break;
        };
        let semi = amp + 1 + semi_rel;
        let entity = &text[amp + 1..semi];

        let decoded: Option<String> = if semi - amp <= 12 {
            if let Some(rest) = entity.strip_prefix('#') {
                let (is_hex, digits) =
                    if let Some(h) = rest.strip_prefix('x').or_else(|| rest.strip_prefix('X')) {
                        (true, h)
                    } else {
                        (false, rest)
                    };
                if !digits.is_empty()
                    && ((is_hex && digits.bytes().all(|b| b.is_ascii_hexdigit()))
                        || (!is_hex && digits.bytes().all(|b| b.is_ascii_digit())))
                {
                    u32::from_str_radix(digits, if is_hex { 16 } else { 10 })
                        .ok()
                        .filter(|&cp| cp > 0 && cp <= 0x10_FFFF)
                        .and_then(char::from_u32)
                        .map(|c| c.to_string())
                } else {
                    None
                }
            } else {
                decode_named_entity(entity).map(str::to_owned)
            }
        } else {
            None
        };

        if let Some(ch) = decoded {
            out.push_str(&text[copied..amp]);
            out.push_str(&ch);
            copied = semi + 1;
            pos = copied;
        } else {
            pos = amp + 1;
        }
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

#[derive(Debug)]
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

fn parse_start_tag(markup: &str) -> ParsedStartTag {
    let bytes = markup.as_bytes();
    let mut i = 1usize;
    while i < bytes.len()
        && !bytes[i].is_ascii_whitespace()
        && !matches!(bytes[i], b'/' | b'>' | b'=')
    {
        i += 1;
    }
    let name = markup[1..i].to_ascii_lowercase();
    let mut tag = ParsedStartTag {
        name,
        href: None,
        alt: None,
        style: None,
        class: None,
        aria_hidden: None,
        hidden: false,
        start: None,
        is_self_closing: markup.ends_with("/>"),
    };

    while i < bytes.len() && bytes[i] != b'>' {
        if bytes[i].is_ascii_whitespace() || bytes[i] == b'/' {
            i += 1;
            continue;
        }
        let ns = i;
        while i < bytes.len()
            && !bytes[i].is_ascii_whitespace()
            && !matches!(bytes[i], b'/' | b'>' | b'=')
        {
            i += 1;
        }
        let attr = markup[ns..i].to_ascii_lowercase();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut val = String::new();
        if bytes.get(i) == Some(&b'=') {
            i += 1;
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            match bytes.get(i).copied() {
                Some(q @ (b'"' | b'\'')) => {
                    let vs = i + 1;
                    let mut ve = vs;
                    while ve < bytes.len() && bytes[ve] != q {
                        ve += 1;
                    }
                    val = markup[vs..ve].to_owned();
                    i = (ve + 1).min(bytes.len());
                }
                _ => {
                    let vs = i;
                    while i < bytes.len() && !bytes[i].is_ascii_whitespace() && bytes[i] != b'>' {
                        i += 1;
                    }
                    val = markup[vs..i].to_owned();
                }
            }
        }
        if attr.is_empty() {
            i += 1;
            continue;
        }
        match attr.as_str() {
            "href" => tag.href = Some(val),
            "alt" => tag.alt = Some(val),
            "style" => tag.style = Some(val),
            "class" => tag.class = Some(val),
            "aria-hidden" => tag.aria_hidden = Some(val),
            "hidden" => tag.hidden = true,
            "start" => tag.start = Some(val),
            _ => {}
        }
    }

    tag
}

fn is_hidden_tag(tag: &ParsedStartTag) -> bool {
    if tag.hidden {
        return true;
    }
    if tag
        .aria_hidden
        .as_deref()
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("true"))
    {
        return true;
    }
    if let Some(style) = &tag.style {
        let compact: String = style
            .chars()
            .filter(|c| !c.is_whitespace())
            .map(|c| c.to_ascii_lowercase())
            .collect();
        if compact.contains("display:none") {
            return true;
        }
    }
    false
}

fn shown_link_address(href: &str) -> Option<String> {
    let decoded = decode_character_references(href.trim());
    let lower = decoded.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        Some(decoded)
    } else if lower.starts_with("mailto:") {
        Some(decoded[7..].to_owned())
    } else {
        None
    }
}

struct OpenEl {
    name: String,
    is_hidden: bool,
    is_pre: bool,
    is_ordered_list: bool,
    next_item: f64,
    address: Option<String>,
    words_start: usize,
    has_cell: bool,
    is_data_table: bool,
    is_data_cell: bool,
    is_label: bool,
}

struct TextWriter {
    buf: String,
    pending_space: bool,
    pending_breaks: usize,
    at_line_start: bool,
    is_joining: bool,
}

impl TextWriter {
    fn new() -> Self {
        Self {
            buf: String::new(),
            pending_space: false,
            pending_breaks: 0,
            at_line_start: true,
            is_joining: false,
        }
    }

    fn break_line(&mut self, breaks: usize) {
        if self.buf.is_empty() || self.is_joining {
            return;
        }
        self.pending_breaks = self.pending_breaks.max(breaks);
        self.pending_space = false;
    }

    fn hard_break(&mut self) {
        if self.buf.is_empty() {
            return;
        }
        self.flush_breaks();
        self.buf.push('\n');
        self.at_line_start = true;
        self.pending_space = false;
    }

    fn space(&mut self) {
        if !self.at_line_start {
            self.pending_space = true;
        }
    }

    fn end_label(&mut self) {
        if let Some(last) = self.buf.chars().last() {
            if last.is_alphanumeric()
                || matches!(last, ')' | ']' | '"' | '\'' | '\u{2019}' | '\u{201D}')
            {
                self.buf.push(':');
            }
        }
    }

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
            self.buf.push(' ');
        }
        self.pending_space = false;
        self.buf.push_str(words);
        self.is_joining = false;
        self.at_line_start = words.ends_with('\n');
    }

    fn write_collapsed(&mut self, text: &str) {
        let mut collapsed = String::with_capacity(text.len());
        let mut in_ws = false;
        for ch in text.chars() {
            if matches!(ch, ' ' | '\t' | '\n' | '\r' | '\x0C') {
                if !in_ws {
                    collapsed.push(' ');
                    in_ws = true;
                }
            } else {
                collapsed.push(ch);
                in_ws = false;
            }
        }
        if collapsed.starts_with(' ') {
            self.space();
        }
        let words = collapsed.trim();
        if !words.is_empty() {
            self.write(words);
            if collapsed.ends_with(' ') {
                self.space();
            }
        }
    }

    fn flush_breaks(&mut self) {
        if self.pending_breaks > 0 && !self.buf.is_empty() {
            for _ in 0..self.pending_breaks {
                self.buf.push('\n');
            }
            self.at_line_start = true;
            self.pending_space = false;
        }
        self.pending_breaks = 0;
    }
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

/// Linear HTML-to-plain-text converter for `multipart/alternative` emails.
#[derive(Debug)]
pub struct EmailPlainText;

impl EmailPlainText {
    /// Converts email HTML into readable plain text, bounded to `max_length` characters
    /// (default [`MAX_EMAIL_TEXT_PART_LENGTH`] = 512 KiB).
    pub fn from_html(html: &str, max_length: Option<usize>) -> String {
        if html.is_empty() {
            return String::new();
        }
        let max_len = max_length.unwrap_or(MAX_EMAIL_TEXT_PART_LENGTH);
        let mut reader = MarkupReader::default();
        reader.read(html, true);
        let MarkupReader { marked, tags } = reader;

        let mut writer = TextWriter::new();
        let mut open: Vec<OpenEl> = Vec::new();
        let mut data_cells_open = 0usize;

        let close_last =
            |open: &mut Vec<OpenEl>, data_cells_open: &mut usize, writer: &mut TextWriter| {
                let Some(el) = open.pop() else {
                    return;
                };
                if el.is_data_cell {
                    *data_cells_open = data_cells_open.saturating_sub(1);
                }
                if el.is_hidden {
                    return;
                }
                if el.name == "a" {
                    if let Some(addr) = el.address {
                        let (matches_addr, is_empty_words) = {
                            let written = writer.buf.get(el.words_start..).unwrap_or("").trim();
                            (written == addr, written.is_empty())
                        };
                        if !matches_addr {
                            writer.space();
                            if is_empty_words {
                                writer.write(&addr);
                            } else {
                                writer.write(&format!("({addr})"));
                            }
                        }
                    }
                }
                if el.is_label && writer.buf.len() > el.words_start {
                    writer.end_label();
                    writer.join_next_block();
                } else if is_paragraph_tag(&el.name) {
                    if *data_cells_open > 0 {
                        writer.space();
                    } else {
                        writer.break_line(2);
                    }
                } else if is_line_tag(&el.name) {
                    if *data_cells_open > 0 {
                        writer.space();
                    } else {
                        writer.break_line(1);
                    }
                }
            };

        for (index, text) in marked.split(TAG_MARK).enumerate() {
            let markup_opt = tags.get(index).copied();
            let currently_hidden = open.last().is_some_and(|e| e.is_hidden);
            let currently_pre = open.last().is_some_and(|e| e.is_pre);

            if !text.is_empty() && !currently_hidden {
                let decoded = decode_character_references(text);
                if currently_pre {
                    writer.write(&decoded);
                } else {
                    writer.write_collapsed(&decoded);
                }
            }

            let Some(markup) = markup_opt else {
                continue;
            };
            if markup.starts_with("<!") || markup.starts_with("<?") {
                continue;
            }

            // End tag
            if let Some(after) = markup.strip_prefix("</") {
                let end_name = after
                    .split(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
                    .next()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if let Some(pos) = open.iter().rposition(|e| e.name == end_name) {
                    while open.len() > pos {
                        close_last(&mut open, &mut data_cells_open, &mut writer);
                    }
                }
                continue;
            }

            let tag = parse_start_tag(markup);
            if is_raw_text_tag(&tag.name) {
                // Whole raw-text element was consumed as a single token.
                continue;
            }

            let parent_hidden = open.last().is_some_and(|e| e.is_hidden);
            let el_hidden = parent_hidden || is_never_shown_tag(&tag.name) || is_hidden_tag(&tag);

            if !el_hidden {
                match tag.name.as_str() {
                    "br" => {
                        if data_cells_open > 0 {
                            writer.space();
                        } else {
                            writer.hard_break();
                        }
                    }
                    "hr" => {
                        writer.break_line(2);
                        writer.write("---");
                        writer.break_line(2);
                    }
                    "img" => {
                        if let Some(alt_raw) = &tag.alt {
                            let alt = decode_character_references(alt_raw);
                            let trimmed = alt.trim();
                            if !trimmed.is_empty() {
                                writer.write(trimmed);
                            }
                        }
                    }
                    "li" => {
                        writer.break_line(1);
                        let list_bullet = open
                            .iter_mut()
                            .rev()
                            .find(|e| e.name == "ol" || e.name == "ul")
                            .map(|list| {
                                if list.is_ordered_list {
                                    let n = list.next_item;
                                    list.next_item = n + 1.0;
                                    format!("{}. ", js_number_text(n))
                                } else {
                                    "- ".to_owned()
                                }
                            })
                            .unwrap_or_else(|| "- ".to_owned());
                        writer.write(&list_bullet);
                    }
                    "th" | "td" => {
                        let is_th = tag.name == "th";
                        if is_th {
                            if let Some(tbl) = open.iter_mut().rev().find(|e| e.name == "table") {
                                tbl.is_data_table = true;
                            }
                        }
                        let is_data_table = open
                            .iter()
                            .rev()
                            .find(|e| e.name == "table")
                            .is_some_and(|t| t.is_data_table);
                        if let Some(row) = open.iter_mut().rev().find(|e| e.name == "tr") {
                            if row.has_cell {
                                if is_data_table {
                                    writer.space();
                                    writer.write("|");
                                    writer.space();
                                } else {
                                    writer.space();
                                }
                            }
                            row.has_cell = true;
                        }
                    }
                    name if is_paragraph_tag(name) => {
                        if data_cells_open > 0 {
                            writer.space();
                        } else {
                            writer.break_line(2);
                        }
                    }
                    name if is_line_tag(name) => {
                        if data_cells_open > 0 {
                            writer.space();
                        } else {
                            writer.break_line(1);
                        }
                    }
                    _ => {}
                }
            }

            if is_void_tag(&tag.name) || tag.is_self_closing {
                continue;
            }

            let is_data_cell = matches!(tag.name.as_str(), "th" | "td")
                && open
                    .iter()
                    .rev()
                    .find(|e| e.name == "table")
                    .is_some_and(|t| t.is_data_table);
            if is_data_cell {
                data_cells_open += 1;
            }
            let is_label = tag.class.as_deref().is_some_and(|c| {
                c.split_whitespace()
                    .any(|cls| cls == "st-DetailCard-label" || cls == "st-Stat-label")
            });
            let address = if tag.name == "a" {
                tag.href.as_deref().and_then(shown_link_address)
            } else {
                None
            };
            let is_pre = open.last().is_some_and(|e| e.is_pre) || tag.name == "pre";
            let is_ordered_list = tag.name == "ol";
            // `parseInt(start || "1", 10)`, and 1 for a start that is no number.
            let start = tag.start.as_deref().filter(|start| !start.is_empty());
            let next_item = parse_js_int(start.unwrap_or("1")).unwrap_or(1.0);

            open.push(OpenEl {
                name: tag.name,
                is_hidden: el_hidden,
                is_pre,
                is_ordered_list,
                next_item,
                address,
                words_start: writer.buf.len(),
                has_cell: false,
                is_data_table: false,
                is_data_cell,
                is_label,
            });
        }

        while !open.is_empty() {
            close_last(&mut open, &mut data_cells_open, &mut writer);
        }

        let tidied = tidy_plain_text(&writer.buf);
        if tidied.chars().count() <= max_len {
            return tidied;
        }
        let room = max_len.saturating_sub(EMAIL_TRUNCATED_TEXT_NOTE.chars().count() + 2);
        let cut = cut_to_length(&tidied, room).trim_end();
        format!("{cut}\n\n{EMAIL_TRUNCATED_TEXT_NOTE}")
    }
}

fn tidy_plain_text(raw: &str) -> String {
    let mut kept = Vec::new();
    let mut blank_run = 0usize;
    for line in raw.split('\n') {
        let trimmed = line.trim_end_matches([' ', '\t', '\r']);
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run > 1 {
                continue;
            }
        } else {
            blank_run = 0;
        }
        kept.push(trimmed);
    }
    kept.join("\n").trim().to_owned()
}
