//! Slack Web API client, Block Kit builder, 3-step private inline-image uploader
//! with 1h cache, thread/image fallback posting, and strictly pinned Incoming Webhooks.

pub(super) use base64::engine::general_purpose::STANDARD;
pub(super) use base64::Engine as _;
pub(super) use chrono::{DateTime, Utc};
pub(super) use ou_http_kit::trusting_process_roots;
pub(super) use ou_markdown::{
    chunk_slack_section_text, convert_markdown_tables_for_slack, cut_to_length, fit_text_to_length,
    is_slack_inline_image_supported, split_slack_section_text, ChatInlineImages, ChatMarkdownPiece,
    InlineImageDataUri, SLACK_HEADER_TEXT_MAX_LENGTH, SLACK_MARKDOWN_MAX_LENGTH,
    SLACK_MAX_BLOCKS_PER_MESSAGE, SLACK_MAX_BLOCKS_PER_MODAL, SLACK_MAX_IMAGES_PER_MESSAGE,
    SLACK_MAX_IMAGE_BYTES_PER_MESSAGE, SLACK_MAX_SECTIONS_PER_MARKDOWN_BLOCK,
    SLACK_SECTION_TEXT_MAX_LENGTH, SLACK_TRUNCATED_SECTION_NOTE, TRUNCATED_NAME_NOTE,
    TRUNCATED_TEXT_NOTE,
};
pub(super) use parking_lot::Mutex;
pub(super) use reqwest::{redirect, Client};
pub(super) use serde::{Deserialize, Serialize};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sha2::{Digest, Sha256};
pub(super) use std::collections::{HashMap, HashSet};
pub(super) use std::sync::Arc;
pub(super) use std::time::{Duration, Instant};
pub(super) use thiserror::Error;
pub(super) use url::Url;

pub(super) use crate::workspace_message_time;
pub(super) use crate::workspace_messaging::{ChannelMessage, MAX_CHANNEL_HISTORY_PAGES};

mod channel_names;
mod client;
pub(crate) mod typed_text;

pub use channel_names::{NamedSlackChannel, SlackChannelNames};
pub use client::*;

const UPLOAD_ALT_TEXT_MAX_LENGTH: usize = 1_000;
const BLOCK_TEXT_MAX_LENGTH: usize = 2_000;
const UPLOAD_CACHE_TTL: Duration = Duration::from_secs(3_600);
const MAX_CACHED_UPLOADS: usize = 1_000;

const UPLOAD_STOPPING_ERRORS: &[&str] = &[
    "missing_scope",
    "not_allowed_token_type",
    "not_authed",
    "invalid_auth",
    "account_inactive",
    "token_revoked",
    "token_expired",
    "no_permission",
    "ekm_access_denied",
    "team_access_not_granted",
    "access_denied",
    "restricted_action",
];

/// Errors returned by Slack delivery operations.
#[derive(Debug, Error)]
pub enum SlackError {
    /// Input or URL validation refused (e.g. untrusted webhook/upload URL).
    #[error("invalid Slack request: {0}")]
    Validation(String),
    /// Slack Web API returned `ok: false` or non-2xx HTTP status.
    #[error("Slack API error ({code}): {message}")]
    Api {
        /// Slack error code (e.g. `channel_not_found`, `missing_scope`).
        code: String,
        /// Human-readable message.
        message: String,
    },
    /// Slack was not reached, or gave no answer: why.
    #[error("{0}")]
    Transport(String),
}

/// Why a Slack message failed, as OneUptime Health > Delivery counts it: Slack's own error
/// code (`slackCode`, "channel_not_found"). `None` for a refusal of OneUptime's or a Slack
/// that was not reached.
pub fn slack_failure_reason(error: &SlackError) -> Option<String> {
    match error {
        SlackError::Api { code, .. } => {
            ou_delivery_ledger::reason::of(ou_delivery_ledger::reason::ReasonSource::Slack, code)
        }
        _ => None,
    }
}

// ============================================================================
// 1. Block Kit Builder (`Header`, `Markdown`, `Context`, `Buttons`+overflow, `Divider`, `Image`)
// ============================================================================

/// Action button inside a Slack Block Kit `actions` block.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlackButton {
    /// Visible button label.
    pub title: String,
    /// Action identifier.
    pub action_id: String,
    /// Optional action payload value.
    pub value: Option<String>,
    /// Optional external URL (renders as link button).
    pub url: Option<String>,
    /// Optional button style (`"primary"` or `"danger"`).
    pub style: Option<String>,
}

/// High-level Block Kit element converted by [`build_slack_blocks`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlackBlockInput {
    /// Header block (capped at `150` chars).
    Header(String),
    /// Markdown text (tables converted, cut to one section more than it may take, split into
    /// `<= 3,000`-char `mrkdwn` sections, at most 10, the last noting a cut).
    Markdown(String),
    /// Context footer lines.
    Context(Vec<String>),
    /// Interactive buttons (`<= 5` inline buttons; overflow menu for `> 5` buttons!).
    Buttons(Vec<SlackButton>),
    /// Horizontal divider.
    Divider,
    /// Uploaded Slack private image block (`slack_file.id`).
    Image {
        /// Slack file ID returned by `files.completeUploadExternal`.
        file_id: String,
        /// Accessible image alt text.
        alt_text: String,
    },
}

/// Output of [`build_slack_blocks`] providing both rich blocks and image-free fallback blocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltSlackBlocks {
    /// Final Block Kit array (capped at `50` for messages or `100` for modals).
    pub blocks: Vec<Value>,
    /// Equivalent Block Kit array with images replaced by fallback text.
    pub blocks_without_images: Vec<Value>,
}

/// The first `max_units` UTF-16 code units of `text`, as JavaScript's
/// `text.slice(0, max_units)` keeps them (never half a surrogate pair).
fn slice_utf16(text: &str, max_units: usize) -> &str {
    let mut units = 0usize;
    for (idx, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units > max_units {
            return &text[..idx];
        }
    }
    text
}

/// Builds a Block Kit `image` block referencing a private uploaded `slack_file.id`
/// (Node `SlackInlineImages.getImageBlock`: alt text and title cut to 2,000 UTF-16 units).
pub fn slack_image_block(file_id: &str, alt_text: &str) -> Value {
    let truncated = slice_utf16(alt_text, BLOCK_TEXT_MAX_LENGTH);
    if truncated.is_empty() {
        return json!({
            "type": "image",
            "slack_file": { "id": file_id },
            "alt_text": "Image"
        });
    }
    json!({
        "type": "image",
        "slack_file": { "id": file_id },
        "alt_text": truncated,
        "title": { "type": "plain_text", "text": truncated }
    })
}

/// A button's non-empty `value`, if it carries one.
fn button_value(button: &SlackButton) -> Option<&String> {
    button.value.as_ref().filter(|v| !v.is_empty())
}

/// An `actions` block of `buttons`: up to five inline, or four and an overflow menu of
/// the next five.
fn buttons_block(buttons: &[SlackButton]) -> Value {
    let mut elements: Vec<Value> = Vec::new();
    let inline_limit = if buttons.len() > 5 { 4 } else { buttons.len() };
    for btn in &buttons[..inline_limit] {
        let label = fit_text_to_length(&btn.title, 75, TRUNCATED_NAME_NOTE);
        let mut el = Map::new();
        el.insert("type".to_owned(), json!("button"));
        el.insert(
            "text".to_owned(),
            json!({ "type": "plain_text", "text": label, "emoji": true }),
        );
        el.insert("action_id".to_owned(), json!(btn.action_id));
        // Slack refuses a button whose value is empty: one that carries
        // nothing is sent without it (Node `SlackUtil.getButtonBlock`).
        if let Some(v) = button_value(btn) {
            el.insert("value".to_owned(), json!(v));
        }
        if let Some(u) = &btn.url {
            el.insert("url".to_owned(), json!(u));
        }
        if let Some(st) = btn
            .style
            .as_deref()
            .filter(|s| *s == "primary" || *s == "danger")
        {
            el.insert("style".to_owned(), json!(st));
        }
        elements.push(Value::Object(el));
    }
    if buttons.len() > 5 {
        let options: Vec<Value> = buttons[inline_limit..]
            .iter()
            .take(5)
            .map(|btn| {
                let label = fit_text_to_length(&btn.title, 75, TRUNCATED_NAME_NOTE);
                let mut opt = Map::new();
                opt.insert(
                    "text".to_owned(),
                    json!({ "type": "plain_text", "text": label, "emoji": true }),
                );
                opt.insert(
                    "value".to_owned(),
                    json!(button_value(btn).unwrap_or(&btn.action_id)),
                );
                if let Some(u) = &btn.url {
                    opt.insert("url".to_owned(), json!(u));
                }
                Value::Object(opt)
            })
            .collect();
        elements.push(json!({
            "type": "overflow",
            "action_id": "oneuptime_overflow_actions",
            "options": options
        }));
    }
    json!({ "type": "actions", "elements": elements })
}

/// A `mrkdwn` section block.
fn mrkdwn_section(text: &str) -> Value {
    json!({ "type": "section", "text": { "type": "mrkdwn", "text": text } })
}

/// Drops trailing blank lines (empty or spaces/tabs only) from `markdown`
/// when `markdown` does not end inside an unclosed CommonMark fenced code block.
///
/// `ChatInlineImages::split` intentionally preserves trailing blank lines on
/// text pieces because they can belong to an unclosed fenced code block; when
/// rendering a piece into a Slack `mrkdwn` section or a Teams Adaptive Card
/// `TextBlock`, inter-block blank lines outside a fence are not content.
pub(crate) fn trim_trailing_blank_lines_outside_fence(markdown: &str) -> &str {
    let bytes = markdown.as_bytes();
    let mut open_fence: Option<(u8, usize)> = None;
    let mut last_non_blank_end: Option<usize> = None;
    let mut saw_line_ending = false;
    let mut pos = 0usize;

    while pos < bytes.len() {
        let line_start = pos;
        while pos < bytes.len() && bytes[pos] != b'\n' && bytes[pos] != b'\r' {
            pos += 1;
        }
        let line_end = pos;
        if pos < bytes.len() {
            saw_line_ending = true;
            if bytes[pos] == b'\r' && bytes.get(pos + 1) == Some(&b'\n') {
                pos += 2;
            } else {
                pos += 1;
            }
        }

        let line = &markdown[line_start..line_end];
        let is_blank = line.bytes().all(|b| b == b' ' || b == b'\t');
        if !is_blank {
            last_non_blank_end = Some(line_end);
        }

        let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
        if leading_spaces <= 3 {
            let rest = &line.as_bytes()[leading_spaces..];
            if let Some((fence_byte, fence_len)) = open_fence {
                let run = rest.iter().take_while(|&&b| b == fence_byte).count();
                if run >= fence_len && rest[run..].iter().all(|&b| b == b' ' || b == b'\t') {
                    open_fence = None;
                }
            } else if let Some(&first @ (b'`' | b'~')) = rest.first() {
                let run = rest.iter().take_while(|&&b| b == first).count();
                if run >= 3 && (first == b'~' || !rest[run..].contains(&b'`')) {
                    open_fence = Some((first, run));
                }
            }
        }
    }

    if open_fence.is_some() || !saw_line_ending {
        return markdown;
    }

    match last_non_blank_end {
        Some(end) => &markdown[..end],
        None => "",
    }
}

/// Converts standard Markdown into Slack `mrkdwn` (`#14450` Finding 9):
/// - fenced code blocks (`` ```...``` ``) and inline code spans (`` `...` ``) are preserved, but for a
///   mention in them: Slack reads one in code too, where it is an example and nobody is meant
/// - headings (`# Heading`) become `*Heading*`
/// - bold (`**text**` / `__text__`) becomes `*text*`, italic (`*text*`) `_text_`
/// - strikethrough (`~~text~~`) becomes `~text~`
/// - links (`[label](https://...)`) become `<https://...|label>`
/// - unordered list markers (`- item` / `* item`) become `• item`
/// - raw `&`, `<`, `>` outside Slack angle tokens (`<@U...>`, `<#C...>`, `<!here>`, `<https://...>`)
///   are escaped to `&amp;`, `&lt;`, `&gt;`
pub fn markdown_to_slack_mrkdwn(markdown: &str) -> String {
    let markdown = trim_trailing_blank_lines_outside_fence(markdown);
    let mut out = String::with_capacity(markdown.len() + 32);
    let mut in_fence = false;
    let lines: Vec<&str> = markdown.split('\n').collect();
    for (idx, line) in lines.iter().enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let trimmed_start = line.trim_start();
        if trimmed_start.starts_with("```") {
            in_fence = !in_fence;
            out.push_str(line);
            continue;
        }
        if in_fence {
            out.push_str(&ou_markdown::neutralize_chat_control_sequences(line));
            continue;
        }
        // Headings: `# Title` .. `###### Title` -> `*Title*`
        if let Some(heading_body) = strip_markdown_heading(trimmed_start) {
            let converted = convert_inline_markdown_to_mrkdwn(heading_body.trim());
            out.push('*');
            out.push_str(&converted);
            out.push('*');
            continue;
        }
        // Unordered list bullets: `  - item` or `  * item` -> `  • item`
        let indent_len = line.len() - trimmed_start.len();
        if let Some(item) = trimmed_start
            .strip_prefix("- ")
            .or_else(|| trimmed_start.strip_prefix("* "))
        {
            out.push_str(&line[..indent_len]);
            out.push_str("• ");
            out.push_str(&convert_inline_markdown_to_mrkdwn(item));
            continue;
        }
        // Blockquotes: `> line` or `>` -> Slack mrkdwn blockquote (`> line` / `>`).
        if let Some(quoted) = trimmed_start.strip_prefix("> ") {
            out.push_str(&line[..indent_len]);
            out.push_str("> ");
            out.push_str(&convert_inline_markdown_to_mrkdwn(quoted));
            continue;
        }
        if trimmed_start == ">" {
            out.push_str(&line[..indent_len]);
            out.push('>');
            continue;
        }
        out.push_str(&convert_inline_markdown_to_mrkdwn(line));
    }
    out
}

/// A message in Markdown as the text of an incoming webhook
/// (`SlackUtil.convertMarkdownToSlackRichText`): an image with a `data:` address is its alt text,
/// as a webhook uploads none, and what no message holds is cut off, which the text then says.
pub fn markdown_to_webhook_text(markdown: &str) -> String {
    let markdown = ChatInlineImages::to_text(markdown);
    let cut = cut_to_length(&markdown, SLACK_MARKDOWN_MAX_LENGTH);
    let is_cut_short = cut.len() < markdown.len();
    let text = markdown_to_slack_mrkdwn(&convert_markdown_tables_for_slack(cut));
    if is_cut_short {
        format!("{}{SLACK_TRUNCATED_SECTION_NOTE}", text.trim_end())
    } else {
        text
    }
}

fn strip_markdown_heading(trimmed: &str) -> Option<&str> {
    let hashes = trimmed.bytes().take_while(|&b| b == b'#').count();
    if (1..=6).contains(&hashes) {
        let rest = &trimmed[hashes..];
        if rest.starts_with(' ') || rest.starts_with('\t') {
            return Some(rest.trim_start_matches([' ', '\t']));
        }
    }
    None
}

fn is_slack_angle_token(inner: &str) -> bool {
    inner.starts_with('@')
        || inner.starts_with('#')
        || inner.starts_with('!')
        || inner.starts_with("http://")
        || inner.starts_with("https://")
        || inner.starts_with("mailto:")
}

/// Whether a link to `address` would run what stands in it. It stays as typed, as no link.
fn is_script(address: &str) -> bool {
    let scheme = address.split(':').next().unwrap_or_default();
    ["javascript", "data", "vbscript"]
        .iter()
        .any(|script| scheme.eq_ignore_ascii_case(script))
}

fn escape_slack_mrkdwn_char(out: &mut String, ch: char) {
    match ch {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        other => out.push(other),
    }
}

fn is_in_word(ch: Option<char>) -> bool {
    ch.is_some_and(char::is_alphanumeric)
}

/// Whether the `*` at `at` may open italic text. Slack draws it around whole words only, so
/// `a*b*c` and `5 * 3 * 2` stay as they are.
fn opens_italic(line: &str, at: usize) -> bool {
    let first = line[at + 1..].chars().next();
    first.is_some_and(|first| first != '*' && !first.is_whitespace())
        && !is_in_word(line[..at].chars().next_back())
}

/// The `*` that closes the italic text which the one at `start` opens. Two in a row are bold's.
fn italic_end(line: &str, start: usize) -> Option<usize> {
    let mut chars = line[start + 1..].char_indices().peekable();
    let mut before = ' ';
    while let Some((at, ch)) = chars.next() {
        let is_pair = ch == '*' && chars.next_if(|(_, next)| *next == '*').is_some();
        if ch == '\\' {
            chars.next();
        } else if ch == '*' && !is_pair && !before.is_whitespace() {
            let end = start + 1 + at;
            if !is_in_word(line[end + 1..].chars().next()) {
                return Some(end);
            }
        }
        before = ch;
    }
    None
}

fn convert_inline_markdown_to_mrkdwn(line: &str) -> String {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out = String::with_capacity(len + 16);
    let mut has_italic = true;

    while i < len {
        // A character escaped in Markdown is the character itself
        if bytes[i] == b'\\' {
            if let Some(escaped) = bytes.get(i + 1).filter(|c| c.is_ascii_punctuation()) {
                escape_slack_mrkdwn_char(&mut out, char::from(*escaped));
                i += 2;
                continue;
            }
        }

        // Inline code span: `...` -> preserved, without its mentions
        if bytes[i] == b'`' {
            if let Some(rel_end) = line[i + 1..].find('`') {
                let end = i + 1 + rel_end + 1;
                out.push_str(&ou_markdown::neutralize_chat_control_sequences(
                    &line[i..end],
                ));
                i = end;
                continue;
            }
        }

        // Existing Slack angle token: <@U...>, <#C...>, <!here>, <https://...|label>
        if bytes[i] == b'<' {
            if let Some(rel_end) = line[i + 1..].find('>') {
                let inner = &line[i + 1..i + 1 + rel_end];
                if !inner.contains('<') && is_slack_angle_token(inner) {
                    out.push('<');
                    out.push_str(inner);
                    out.push('>');
                    i = i + 1 + rel_end + 1;
                    continue;
                }
            }
            out.push_str("&lt;");
            i += 1;
            continue;
        }

        // Markdown link: [label](url) (not image ![alt](url))
        if bytes[i] == b'[' && (i == 0 || bytes[i - 1] != b'!') {
            if let Some(rel_close_bracket) = line[i + 1..].find("](") {
                let label_start = i + 1;
                let label_end = label_start + rel_close_bracket;
                let url_start = label_end + 2;
                if let Some(rel_close_paren) = line[url_start..].find(')') {
                    let url_end = url_start + rel_close_paren;
                    let label = &line[label_start..label_end];
                    let url = line[url_start..url_end].trim();
                    let is_link =
                        !url.is_empty() && !url.contains(char::is_whitespace) && !is_script(url);
                    if is_link {
                        out.push('<');
                        out.push_str(&url.replace('&', "&amp;"));
                        if !label.is_empty() && label != url {
                            out.push('|');
                            out.push_str(&convert_inline_markdown_to_mrkdwn(label));
                        }
                        out.push('>');
                        i = url_end + 1;
                        continue;
                    }
                }
            }
        }

        // Bold: **text** -> *text*
        if i + 1 < len && bytes[i] == b'*' && bytes[i + 1] == b'*' {
            if let Some(rel_end) = line[i + 2..].find("**") {
                if rel_end > 0 {
                    // Of three stars the first closes what is italic inside: **a *b***.
                    let is_three = line[i + 2 + rel_end + 2..].starts_with('*');
                    let rel_end = rel_end + usize::from(is_three);
                    let inner = &line[i + 2..i + 2 + rel_end];
                    out.push('*');
                    out.push_str(&convert_inline_markdown_to_mrkdwn(inner));
                    out.push('*');
                    i = i + 2 + rel_end + 2;
                    continue;
                }
            }
        }

        // Italic: *text* -> _text_
        if bytes[i] == b'*' && has_italic && opens_italic(line, i) {
            if let Some(end) = italic_end(line, i) {
                out.push('_');
                out.push_str(&convert_inline_markdown_to_mrkdwn(&line[i + 1..end]));
                out.push('_');
                i = end + 1;
                continue;
            }
            // What closes none that opens here closes none that opens later.
            has_italic = false;
        }

        // Bold: __text__ -> *text*
        if i + 1 < len && bytes[i] == b'_' && bytes[i + 1] == b'_' {
            if let Some(rel_end) = line[i + 2..].find("__") {
                if rel_end > 0 {
                    let inner = &line[i + 2..i + 2 + rel_end];
                    out.push('*');
                    out.push_str(&convert_inline_markdown_to_mrkdwn(inner));
                    out.push('*');
                    i = i + 2 + rel_end + 2;
                    continue;
                }
            }
        }

        // Strikethrough: ~~text~~ -> ~text~
        if i + 1 < len && bytes[i] == b'~' && bytes[i + 1] == b'~' {
            if let Some(rel_end) = line[i + 2..].find("~~") {
                if rel_end > 0 {
                    let inner = &line[i + 2..i + 2 + rel_end];
                    out.push('~');
                    out.push_str(&convert_inline_markdown_to_mrkdwn(inner));
                    out.push('~');
                    i = i + 2 + rel_end + 2;
                    continue;
                }
            }
        }

        if let Some(ch) = line[i..].chars().next() {
            escape_slack_mrkdwn_char(&mut out, ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }
    out
}

/// Markdown as the section texts Node's `SlackUtil.getMarkdownBlocks` makes of it, at
/// most `max_sections` of them: cut first to one section more than those can show
/// (`cutMarkdown`), its tables converted, Markdown converted to Slack `mrkdwn`, then
/// split, the last section ending with the truncation note when the text was cut or
/// needs more sections (`splitSectionText`).
/// The note comes after the split, so the cap never cuts it off with the text.
fn slack_markdown_sections(markdown: &str, max_sections: usize) -> Vec<String> {
    let max_length = (max_sections.clamp(1, SLACK_MAX_SECTIONS_PER_MARKDOWN_BLOCK) + 1)
        * SLACK_SECTION_TEXT_MAX_LENGTH;
    let cut = cut_to_length(markdown, max_length);
    let is_cut_short = cut.len() < markdown.len();
    // Moments after the conversion, which would escape the dates Slack draws.
    let converted = workspace_message_time::to_slack(&markdown_to_slack_mrkdwn(
        &convert_markdown_tables_for_slack(cut),
    ));
    split_slack_section_text(&converted, max_sections, is_cut_short)
}

/// A block of a message before the message's Markdown is split into sections.
enum PendingBlock {
    /// A block as it is sent.
    Rendered(Value),
    /// Markdown, and the input it was split from around images, if it was: the pieces
    /// of one input's Markdown share the sections it may take.
    Markdown(String, Option<usize>),
}

/// Builds Slack Block Kit JSON blocks with strict Slack limits (`50` message / `100` modal),
/// table conversion, `3,000`-char section chunking, `150`-char header cap, button overflow
/// menus, and resolved uploaded image blocks (`uploaded_file_ids`: `base64 -> file_id`).
///
/// Markdown takes sections as Node's `SlackUtil.getBlocksFromWorkspaceMessagePayload`
/// hands them out: every piece of Markdown is counted for the one section it always
/// has, and the blocks the message has to spare go to more sections, in message order,
/// at most 10 for one input's Markdown. A text that does not fit in what it gets ends
/// with the truncation note. The message without images is built on its own, as Node
/// builds `blocksWithoutImages` from no uploads, so its Markdown has the blocks of the
/// images it leaves out to spare.
pub fn build_slack_blocks(
    inputs: &[SlackBlockInput],
    uploaded_file_ids: &HashMap<String, String>,
    is_modal: bool,
) -> BuiltSlackBlocks {
    let max_blocks = if is_modal {
        SLACK_MAX_BLOCKS_PER_MODAL
    } else {
        SLACK_MAX_BLOCKS_PER_MESSAGE
    };
    let mut blocks = slack_blocks(inputs, Some(uploaded_file_ids), max_blocks);
    blocks.truncate(max_blocks);
    let mut blocks_without_images = slack_blocks(inputs, None, max_blocks);
    blocks_without_images.truncate(max_blocks);
    BuiltSlackBlocks {
        blocks,
        blocks_without_images,
    }
}

/// Every block of a message that may go out as several, 50 blocks each
/// (`SlackUtil.sendBlocksToChannel`): none is left out, however many `inputs` there are. An
/// image with no file among `uploaded_file_ids` is its alt text.
pub fn slack_blocks_of_long_message(
    inputs: &[SlackBlockInput],
    uploaded_file_ids: &HashMap<String, String>,
) -> Vec<Value> {
    let uploaded_file_ids = (!uploaded_file_ids.is_empty()).then_some(uploaded_file_ids);
    slack_blocks(inputs, uploaded_file_ids, SLACK_MAX_BLOCKS_PER_MESSAGE)
}

/// The blocks of `inputs`: as many as there are inputs, and what `max_blocks` leaves to spare
/// as more sections of their Markdown. With no `uploaded_file_ids` every image is its alt
/// text.
fn slack_blocks(
    inputs: &[SlackBlockInput],
    uploaded_file_ids: Option<&HashMap<String, String>>,
    max_blocks: usize,
) -> Vec<Value> {
    let mut pending = Vec::new();

    for (index, input) in inputs.iter().enumerate() {
        match input {
            SlackBlockInput::Header(text) => {
                let fitted =
                    fit_text_to_length(text, SLACK_HEADER_TEXT_MAX_LENGTH, TRUNCATED_NAME_NOTE);
                pending.push(PendingBlock::Rendered(json!({
                    "type": "header",
                    "text": { "type": "plain_text", "text": fitted, "emoji": true }
                })));
            }
            SlackBlockInput::Divider => {
                pending.push(PendingBlock::Rendered(json!({ "type": "divider" })));
            }
            SlackBlockInput::Context(items) => {
                let elements: Vec<Value> = items
                    .iter()
                    .take(10)
                    .map(|t| {
                        let fitted = fit_text_to_length(
                            t,
                            SLACK_SECTION_TEXT_MAX_LENGTH,
                            TRUNCATED_TEXT_NOTE,
                        );
                        json!({ "type": "mrkdwn", "text": fitted })
                    })
                    .collect();
                if !elements.is_empty() {
                    pending.push(PendingBlock::Rendered(
                        json!({ "type": "context", "elements": elements }),
                    ));
                }
            }
            SlackBlockInput::Buttons(buttons) => {
                if !buttons.is_empty() {
                    pending.push(PendingBlock::Rendered(buttons_block(buttons)));
                }
            }
            SlackBlockInput::Image { file_id, alt_text } => {
                pending.push(PendingBlock::Rendered(match uploaded_file_ids {
                    Some(_) => slack_image_block(file_id, alt_text),
                    None if alt_text.trim().is_empty() => mrkdwn_section("[image]"),
                    None => mrkdwn_section(alt_text.trim()),
                }));
            }
            SlackBlockInput::Markdown(raw_md) => {
                for piece in ChatInlineImages::split(raw_md).pieces {
                    match piece {
                        ChatMarkdownPiece::Markdown(md_chunk) => {
                            pending.push(PendingBlock::Markdown(md_chunk, Some(index)));
                        }
                        ChatMarkdownPiece::Image(img) => {
                            if let Some(file_id) =
                                uploaded_file_ids.and_then(|ids| ids.get(&img.image.base64))
                            {
                                pending.push(PendingBlock::Rendered(slack_image_block(
                                    file_id,
                                    &img.alt_text,
                                )));
                            } else if !img.fallback_markdown.is_empty() {
                                // An image Slack has no file for is its alt text, as
                                // Markdown of its own that shares no input's sections.
                                pending.push(PendingBlock::Markdown(img.fallback_markdown, None));
                            }
                        }
                    }
                }
            }
        }
    }

    let mut spare_blocks = max_blocks.saturating_sub(pending.len());
    let mut sections_left: HashMap<usize, usize> = HashMap::new();
    let mut blocks = Vec::new();
    for block in pending {
        match block {
            PendingBlock::Rendered(block) => blocks.push(block),
            PendingBlock::Markdown(markdown, split_from) => {
                let left = split_from
                    .and_then(|input| sections_left.get(&input).copied())
                    .unwrap_or(SLACK_MAX_SECTIONS_PER_MARKDOWN_BLOCK);
                let sections = slack_markdown_sections(
                    &markdown,
                    1 + spare_blocks.min(left.saturating_sub(1)),
                );
                if let Some(input) = split_from {
                    sections_left.insert(input, left.saturating_sub(sections.len()));
                }
                spare_blocks = spare_blocks.saturating_sub(sections.len().saturating_sub(1));
                blocks.extend(sections.iter().map(|section| mrkdwn_section(section)));
            }
        }
    }

    blocks
}

#[cfg(test)]
mod tests {
    use super::{markdown_to_slack_mrkdwn, trim_trailing_blank_lines_outside_fence};

    #[test]
    fn a_mention_tells_whom_it_names_and_one_in_code_is_an_example() {
        assert_eq!(
            markdown_to_slack_mrkdwn("Tell <!here>, not `<!channel>`\n```\n<@U0123ANA>\n```"),
            "Tell <!here>, not `<\u{2060}!channel>`\n```\n<\u{2060}@U0123ANA>\n```"
        );
    }

    #[test]
    fn trailing_blank_lines_are_dropped_outside_fences_and_kept_inside_unclosed_fences() {
        assert_eq!(trim_trailing_blank_lines_outside_fence(""), "");
        assert_eq!(trim_trailing_blank_lines_outside_fence("   "), "   ");
        assert_eq!(trim_trailing_blank_lines_outside_fence("\n\n"), "");
        assert_eq!(trim_trailing_blank_lines_outside_fence("   \n\t\r\n"), "");
        assert_eq!(
            trim_trailing_blank_lines_outside_fence("Before\n\n"),
            "Before"
        );
        assert_eq!(
            trim_trailing_blank_lines_outside_fence("Before\r\n\r\n"),
            "Before"
        );
        assert_eq!(
            trim_trailing_blank_lines_outside_fence("Before\n  \t \n"),
            "Before"
        );
        assert_eq!(
            trim_trailing_blank_lines_outside_fence("Line 1\n\nLine 2\n\n"),
            "Line 1\n\nLine 2"
        );
        // Closed fence: blank line inside stays, trailing blank lines after closing fence drop.
        assert_eq!(
            trim_trailing_blank_lines_outside_fence("```rust\nlet x = 1;\n\n```\n\n"),
            "```rust\nlet x = 1;\n\n```"
        );
        // Unclosed backtick or tilde fence: trailing blank lines stay as code.
        assert_eq!(
            trim_trailing_blank_lines_outside_fence("```\ncode\n\n"),
            "```\ncode\n\n"
        );
        assert_eq!(
            trim_trailing_blank_lines_outside_fence("~~~\ncode\n\n"),
            "~~~\ncode\n\n"
        );
        // Shorter backtick run does not close a longer opening fence.
        assert_eq!(
            trim_trailing_blank_lines_outside_fence("````\n```\ncode\n\n"),
            "````\n```\ncode\n\n"
        );
        // Backtick in info string is not a fence opening per CommonMark.
        assert_eq!(
            trim_trailing_blank_lines_outside_fence("```not`fence\n\n"),
            "```not`fence"
        );

        assert_eq!(markdown_to_slack_mrkdwn("Before\n\n"), "Before");
        assert_eq!(
            markdown_to_slack_mrkdwn("```\n**raw**\n\n"),
            "```\n**raw**\n\n"
        );
        assert_eq!(
            markdown_to_slack_mrkdwn("```\n**raw**\n\n```\n\n"),
            "```\n**raw**\n\n```"
        );
    }

    #[test]
    fn italic_text_is_written_as_slack_draws_it() {
        for (markdown, mrkdwn) in [
            ("*Typo* in _one_ place", "_Typo_ in _one_ place"),
            (
                "**Fixed** (*for now*), **by *us***, ***both***",
                "*Fixed* (_for now_), *by _us_*, *_both_*",
            ),
            (
                "*see [it](https://a.example/x) & **more***",
                "_see <https://a.example/x|it> &amp; *more*_",
            ),
            ("- *one*\n- `*two*`", "• _one_\n• `*two*`"),
            // No italic text: between words' own stars, and what somebody escaped.
            ("5 * 3 * 2, a*b*c and *.log", "5 * 3 * 2, a*b*c and *.log"),
            (r"\*as typed\*", "*as typed*"),
            ("*opened only", "*opened only"),
        ] {
            assert_eq!(markdown_to_slack_mrkdwn(markdown), mrkdwn);
        }
    }
}
