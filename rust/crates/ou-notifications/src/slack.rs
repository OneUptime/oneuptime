//! Slack Web API client, Block Kit builder, 3-step private inline-image uploader
//! with 1h cache, thread/image fallback posting, and strictly pinned Incoming Webhooks.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use ou_http_kit::trusting_process_roots;
use ou_markdown::{
    chunk_slack_section_text, convert_markdown_tables_for_slack, cut_to_length, fit_text_to_length,
    is_slack_inline_image_supported, split_slack_section_text, ChatInlineImages, ChatMarkdownPiece,
    InlineImageDataUri, SLACK_HEADER_TEXT_MAX_LENGTH, SLACK_MAX_BLOCKS_PER_MESSAGE,
    SLACK_MAX_BLOCKS_PER_MODAL, SLACK_MAX_IMAGES_PER_MESSAGE, SLACK_MAX_IMAGE_BYTES_PER_MESSAGE,
    SLACK_MAX_SECTIONS_PER_MARKDOWN_BLOCK, SLACK_SECTION_TEXT_MAX_LENGTH, TRUNCATED_NAME_NOTE,
    TRUNCATED_TEXT_NOTE,
};
use parking_lot::Mutex;
use reqwest::{redirect, Client};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use url::Url;

use crate::workspace_message_time;
use crate::workspace_messaging::{ChannelMessage, MAX_CHANNEL_HISTORY_PAGES};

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
    /// Transport error.
    #[error("Slack HTTP transport error: {0}")]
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

/// Converts standard Markdown into Slack `mrkdwn` (`#14450` Finding 9):
/// - fenced code blocks (`` ```...``` ``) and inline code spans (`` `...` ``) are preserved verbatim
/// - headings (`# Heading`) become `*Heading*`
/// - bold (`**text**` / `__text__`) becomes `*text*`
/// - strikethrough (`~~text~~`) becomes `~text~`
/// - links (`[label](https://...)`) become `<https://...|label>`
/// - unordered list markers (`- item` / `* item`) become `• item`
/// - raw `&`, `<`, `>` outside Slack angle tokens (`<@U...>`, `<#C...>`, `<!here>`, `<https://...>`)
///   are escaped to `&amp;`, `&lt;`, `&gt;`
pub fn markdown_to_slack_mrkdwn(markdown: &str) -> String {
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
            out.push_str(line);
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

fn escape_slack_mrkdwn_char(out: &mut String, ch: char) {
    match ch {
        '&' => out.push_str("&amp;"),
        '<' => out.push_str("&lt;"),
        '>' => out.push_str("&gt;"),
        other => out.push(other),
    }
}

fn convert_inline_markdown_to_mrkdwn(line: &str) -> String {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut out = String::with_capacity(len + 16);

    while i < len {
        // A character escaped in Markdown is the character itself
        if bytes[i] == b'\\' {
            if let Some(escaped) = bytes.get(i + 1).filter(|c| c.is_ascii_punctuation()) {
                escape_slack_mrkdwn_char(&mut out, char::from(*escaped));
                i += 2;
                continue;
            }
        }

        // Inline code span: `...` -> preserve verbatim
        if bytes[i] == b'`' {
            if let Some(rel_end) = line[i + 1..].find('`') {
                let end = i + 1 + rel_end + 1;
                out.push_str(&line[i..end]);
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
                    if !url.is_empty() && !url.contains(char::is_whitespace) {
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
                    let inner = &line[i + 2..i + 2 + rel_end];
                    out.push('*');
                    out.push_str(&convert_inline_markdown_to_mrkdwn(inner));
                    out.push('*');
                    i = i + 2 + rel_end + 2;
                    continue;
                }
            }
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

// ============================================================================
// 2. Host Pinning: Incoming Webhooks & Upload URLs
// ============================================================================

/// Validates that `raw_url` is strictly a Slack Incoming Webhook URL:
/// `https://hooks.slack.com/services/...` with no custom port or credentials.
pub fn is_valid_slack_incoming_webhook_url(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return false;
    };
    parsed.scheme() == "https"
        && parsed
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("hooks.slack.com"))
        && parsed.port().is_none()
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.path().starts_with("/services/")
}

/// Validates that an external file `upload_url` returned by Slack belongs strictly
/// to `slack.com` (exact `slack.com` or `*.slack.com`, HTTPS only, no credentials).
pub fn is_valid_slack_upload_url(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return false;
    };
    // An `https` URL always has a host, so the host check needs no other branch.
    parsed.scheme() == "https"
        && parsed.username().is_empty()
        && parsed.password().is_none()
        && parsed.host_str().is_some_and(|host| {
            let lower = host.to_ascii_lowercase();
            lower == "slack.com" || lower.ends_with(".slack.com")
        })
}

// ============================================================================
// 3. Slack Web API Client + 3-Step Inline Image Uploader + Incoming Webhook
// ============================================================================

#[derive(Debug, Clone)]
struct CachedUpload {
    file_id: String,
    remembered_at: Instant,
}

/// The thread a message is posted in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SlackReply<'a> {
    /// The message the thread hangs from.
    pub ts: &'a str,
    /// Whether the channel shows it too (`reply_broadcast`).
    pub is_broadcast: bool,
}

/// Result of posting a message to Slack.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlackPostResult {
    /// Posted Slack message timestamp (`ts`).
    pub ts: String,
    /// Target channel ID.
    pub channel: String,
    /// True if retried without `thread_ts` after `thread_not_found` / `message_not_found`.
    pub retried_without_thread: bool,
    /// True if retried without image blocks after block rejection.
    pub retried_without_images: bool,
}

/// Minimal Slack channel record returned by `conversations.create` / `conversations.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SlackChannelInfo {
    /// Slack channel ID (`C...` or `G...`).
    pub id: String,
    /// Normalized channel name.
    pub name: String,
    /// Whether the channel is private.
    pub is_private: bool,
}

/// A channel of a Web API answer; none without an id.
fn read_channel_info(channel: &Value) -> Option<SlackChannelInfo> {
    Some(SlackChannelInfo {
        id: channel
            .get("id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())?
            .to_owned(),
        name: channel
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        is_private: channel
            .get("is_private")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

/// Where the next page of a Web API answer starts; none when it was the last.
fn read_next_cursor(body: &Value) -> Option<String> {
    body.pointer("/response_metadata/next_cursor")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|cursor| !cursor.is_empty())
        .map(str::to_owned)
}

/// Sanitizes a channel name for Slack (lowercase alphanumeric, `-`, `_`, <= 80 chars).
pub fn sanitize_slack_channel_name(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(80));
    let mut last_dash = false;
    for ch in raw.chars() {
        if out.len() >= 80 {
            break;
        }
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() || lower == '_' {
            out.push(lower);
            last_dash = false;
        } else if !last_dash && !out.is_empty() {
            out.push('-');
            last_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_owned();
    if trimmed.is_empty() {
        "oneuptime-channel".to_owned()
    } else {
        trimmed
    }
}

/// Result of attempting to upload one inline image to Slack.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackUploadOutcome {
    /// Uploaded private Slack file ID, if successful.
    pub file_id: Option<String>,
    /// Error code/reason on failure.
    pub error: Option<String>,
}

/// Escapes `&`, `<` and `>` as Slack reads them in a message's top-level `text`,
/// so a name such as `<!channel>` notifies nobody (Node `SlackUtil.escapeSlackText`).
fn escape_slack_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// An incoming webhook's text as `mrkdwn` section blocks of at most 3,000
/// characters each; an empty text is one empty section, as Node's
/// `SlackUtil.splitSectionText` answers it.
fn incoming_webhook_sections(text: &str) -> Vec<Value> {
    let mut sections = chunk_slack_section_text(text, SLACK_SECTION_TEXT_MAX_LENGTH);
    if sections.is_empty() {
        sections.push(String::new());
    }
    sections
        .into_iter()
        .map(|section| json!({ "type": "section", "text": { "type": "mrkdwn", "text": section } }))
        .collect()
}

/// Default number of retries for transient 429 / 5xx / transport failures.
const DEFAULT_SLACK_RETRY_MAX_ATTEMPTS: usize = 2;

/// Default base backoff delay for Slack retries.
const DEFAULT_SLACK_RETRY_BASE_DELAY: Duration = Duration::from_millis(500);

/// Maximum backoff delay honored from `Retry-After` or exponential backoff.
const DEFAULT_SLACK_RETRY_MAX_DELAY: Duration = Duration::from_secs(30);

fn is_retryable_slack_status(status: reqwest::StatusCode) -> bool {
    let code = status.as_u16();
    code == 408 || code == 425 || code == 429 || (500..=599).contains(&code)
}

fn slack_retry_delay(
    headers: Option<&reqwest::header::HeaderMap>,
    attempt: usize,
    base: Duration,
    max_delay: Duration,
) -> Duration {
    if let Some(secs) = headers
        .and_then(|h| h.get(reqwest::header::RETRY_AFTER))
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        return Duration::from_secs(secs).min(max_delay);
    }
    let factor = 1u32.checked_shl(attempt.min(10) as u32).unwrap_or(u32::MAX);
    base.saturating_mul(factor).min(max_delay)
}

/// A message of a channel's history, its attachments' text with it. `None` for one that says
/// nothing.
fn slack_channel_message(message: &Value) -> Option<ChannelMessage> {
    let text_of = |value: &Value, key: &str| -> Option<String> {
        value
            .get(key)
            .and_then(Value::as_str)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    };
    let attached = message
        .get("attachments")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .flat_map(|attachment| [text_of(attachment, "text"), text_of(attachment, "fallback")]);
    let text = std::iter::once(text_of(message, "text"))
        .chain(attached)
        .flatten()
        .collect::<Vec<_>>()
        .join("\n");
    let posted_at = message
        .get("ts")
        .and_then(Value::as_str)
        .and_then(|ts| ts.split('.').next())
        .and_then(|seconds| seconds.parse().ok())
        .and_then(|seconds| DateTime::from_timestamp(seconds, 0));
    (!text.trim().is_empty()).then(|| ChannelMessage {
        text,
        user_id: text_of(message, "user"),
        username: text_of(message, "username"),
        timestamp: posted_at.unwrap_or_else(Utc::now),
    })
}

/// Thin async Slack Web API + Incoming Webhook client with 1h upload cache.
#[derive(Debug, Clone)]
pub struct SlackClient {
    /// Slack API base URL (`https://slack.com/api` or mock server URL).
    pub api_base_url: String,
    /// When `true` (default in production), strictly enforces `slack.com` on upload URLs
    /// and `https://hooks.slack.com/services/...` on incoming webhooks.
    pub enforce_slack_hosts: bool,
    /// How long an uploaded image's file ID is reused for the same token and
    /// bytes (default one hour).
    pub upload_cache_ttl: Duration,
    /// How many uploads are remembered; past it the oldest is forgotten
    /// (default 1,000).
    pub max_cached_uploads: usize,
    /// Maximum retries on HTTP 429 (`Retry-After`), 408/425/5xx, or transient transport errors.
    pub retry_max_attempts: usize,
    /// Base delay for exponential backoff when no `Retry-After` header is present.
    pub retry_base_delay: Duration,
    /// Upper bound on any single retry delay.
    pub retry_max_delay: Duration,
    client: Client,
    upload_cache: Arc<Mutex<HashMap<String, CachedUpload>>>,
}

impl Default for SlackClient {
    fn default() -> Self {
        Self::new("https://slack.com/api", true)
    }
}

impl SlackClient {
    /// Creates a Slack client (pass `enforce_slack_hosts = true` in production).
    pub fn new(api_base_url: impl Into<String>, enforce_slack_hosts: bool) -> Self {
        let client = trusting_process_roots(Client::builder())
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_default();
        Self {
            api_base_url: api_base_url.into(),
            enforce_slack_hosts,
            upload_cache_ttl: UPLOAD_CACHE_TTL,
            max_cached_uploads: MAX_CACHED_UPLOADS,
            retry_max_attempts: DEFAULT_SLACK_RETRY_MAX_ATTEMPTS,
            retry_base_delay: DEFAULT_SLACK_RETRY_BASE_DELAY,
            retry_max_delay: DEFAULT_SLACK_RETRY_MAX_DELAY,
            client,
            upload_cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    fn cache_key(auth_token: &str, base64: &str) -> String {
        let mut h = Sha256::new();
        h.update(auth_token.as_bytes());
        h.update(b"\n");
        h.update(base64.as_bytes());
        hex::encode(h.finalize())
    }

    fn recall_upload(&self, key: &str) -> Option<String> {
        let mut cache = self.upload_cache.lock();
        if let Some(entry) = cache.get(key) {
            if entry.remembered_at.elapsed() < self.upload_cache_ttl {
                return Some(entry.file_id.clone());
            }
        }
        cache.remove(key);
        None
    }

    fn remember_upload(&self, key: String, file_id: String) {
        let mut cache = self.upload_cache.lock();
        cache.insert(
            key,
            CachedUpload {
                file_id,
                remembered_at: Instant::now(),
            },
        );
        // Past the limit, the uploads remembered longest ago are forgotten
        // first, as Node's `SlackInlineImages.remember` evicts its oldest key
        // (a full cache is not emptied, so recent uploads are still reused).
        let excess = cache.len().saturating_sub(self.max_cached_uploads);
        if excess > 0 {
            let mut by_age: Vec<(Instant, String)> = cache
                .iter()
                .map(|(key, upload)| (upload.remembered_at, key.clone()))
                .collect();
            by_age.sort_unstable();
            for (_, key) in by_age.into_iter().take(excess) {
                cache.remove(&key);
            }
        }
    }

    /// Uploads inline raster images via Slack's 3-step private upload flow
    /// (`files.getUploadURLExternal` -> `upload_url` -> `files.completeUploadExternal`),
    /// honoring 10 images / 10 MiB / PNG+JPEG+GIF limits, 1h cache, and fatal-error short-circuit.
    pub async fn upload_inline_images(
        &self,
        auth_token: &str,
        images: &[(&InlineImageDataUri, &str)],
    ) -> HashMap<String, String> {
        let mut file_ids = HashMap::new();
        let mut seen = HashSet::new();
        let mut count = 0usize;
        let mut total_bytes = 0usize;

        for &(img, alt_text) in images {
            if !seen.insert(img.base64.as_str())
                || !is_slack_inline_image_supported(img)
                || count >= SLACK_MAX_IMAGES_PER_MESSAGE
                || total_bytes.saturating_add(img.byte_length) > SLACK_MAX_IMAGE_BYTES_PER_MESSAGE
            {
                continue;
            }
            count += 1;
            total_bytes = total_bytes.saturating_add(img.byte_length);

            let key = Self::cache_key(auth_token, &img.base64);
            if let Some(cached_id) = self.recall_upload(&key) {
                file_ids.insert(img.base64.clone(), cached_id);
                continue;
            }

            let res = self.upload_single_image(auth_token, img, alt_text).await;
            if let Some(fid) = res.file_id {
                self.remember_upload(key, fid.clone());
                file_ids.insert(img.base64.clone(), fid);
            } else if res
                .error
                .as_deref()
                .is_some_and(|e| UPLOAD_STOPPING_ERRORS.contains(&e))
            {
                break;
            }
        }

        file_ids
    }

    /// Executes the 3-step Slack private upload for one raster image.
    pub async fn upload_single_image(
        &self,
        auth_token: &str,
        image: &InlineImageDataUri,
        alt_text: &str,
    ) -> SlackUploadOutcome {
        let base = self.api_base_url.trim_end_matches('/');
        let mut ticket_form = vec![
            ("filename", format!("image.{}", image.file_extension)),
            ("length", image.byte_length.to_string()),
        ];
        if !alt_text.is_empty() {
            ticket_form.push((
                "alt_txt",
                slice_utf16(alt_text, UPLOAD_ALT_TEXT_MAX_LENGTH).to_owned(),
            ));
        }

        // Step 1: files.getUploadURLExternal
        let ticket_body = match self
            .post_form_api(
                &format!("{base}/files.getUploadURLExternal"),
                auth_token,
                &ticket_form,
            )
            .await
        {
            Ok(v) => v,
            Err(code) => {
                return SlackUploadOutcome {
                    file_id: None,
                    error: Some(code),
                };
            }
        };

        let Some(upload_url) = ticket_body.get("upload_url").and_then(Value::as_str) else {
            return SlackUploadOutcome {
                file_id: None,
                error: Some("missing_upload_url".to_owned()),
            };
        };
        let Some(file_id) = ticket_body.get("file_id").and_then(Value::as_str) else {
            return SlackUploadOutcome {
                file_id: None,
                error: Some("missing_file_id".to_owned()),
            };
        };

        if self.enforce_slack_hosts && !is_valid_slack_upload_url(upload_url) {
            return SlackUploadOutcome {
                file_id: None,
                error: Some("untrusted_upload_url".to_owned()),
            };
        }

        let Ok(raw_bytes) = STANDARD.decode(&image.base64) else {
            return SlackUploadOutcome {
                file_id: None,
                error: Some("invalid_base64".to_owned()),
            };
        };

        // Step 2: POST raw bytes to pinned upload_url (no redirects!)
        let upload_res = self
            .client
            .post(upload_url)
            .header(http::header::CONTENT_TYPE, "application/octet-stream")
            .body(raw_bytes)
            .send()
            .await;
        match upload_res {
            Ok(r) if r.status().is_success() => {}
            Ok(r) => {
                return SlackUploadOutcome {
                    file_id: None,
                    error: Some(format!("upload_http_{}", r.status().as_u16())),
                };
            }
            Err(e) => {
                return SlackUploadOutcome {
                    file_id: None,
                    error: Some(e.to_string()),
                };
            }
        }

        // Step 3: files.completeUploadExternal (without channel -> file stays private)
        let title = if alt_text.is_empty() {
            "Image"
        } else {
            alt_text
        };
        let files_json = json!([{ "id": file_id, "title": title }]).to_string();
        let complete_form = vec![("files", files_json)];
        match self
            .post_form_api(
                &format!("{base}/files.completeUploadExternal"),
                auth_token,
                &complete_form,
            )
            .await
        {
            Ok(_) => SlackUploadOutcome {
                file_id: Some(file_id.to_owned()),
                error: None,
            },
            Err(code) => SlackUploadOutcome {
                file_id: None,
                error: Some(code),
            },
        }
    }

    async fn post_form_api(
        &self,
        url: &str,
        auth_token: &str,
        form: &[(&str, String)],
    ) -> Result<Value, String> {
        let mut attempt = 0usize;
        loop {
            let resp = match self
                .client
                .post(url)
                .bearer_auth(auth_token)
                .form(form)
                .send()
                .await
            {
                Ok(resp) => resp,
                Err(err) => {
                    if attempt < self.retry_max_attempts {
                        let delay = slack_retry_delay(
                            None,
                            attempt,
                            self.retry_base_delay,
                            self.retry_max_delay,
                        );
                        attempt += 1;
                        if !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        continue;
                    }
                    return Err(err.to_string());
                }
            };
            let status = resp.status();
            if !status.is_success() {
                if attempt < self.retry_max_attempts && is_retryable_slack_status(status) {
                    let delay = slack_retry_delay(
                        Some(resp.headers()),
                        attempt,
                        self.retry_base_delay,
                        self.retry_max_delay,
                    );
                    attempt += 1;
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    continue;
                }
                return Err(format!("HTTP {}", status.as_u16()));
            }
            let body: Value = resp.json().await.map_err(|e| e.to_string())?;
            if body.get("ok").and_then(Value::as_bool) != Some(true) {
                return Err(body
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown_error")
                    .to_owned());
            }
            return Ok(body);
        }
    }

    /// One JSON Web API call: its answer, or its refusal.
    pub(crate) async fn post_json_api(
        &self,
        method: &str,
        auth_token: &str,
        payload: &Value,
    ) -> Result<Value, SlackError> {
        let url = format!("{}/{}", self.api_base_url.trim_end_matches('/'), method);
        let mut attempt = 0usize;
        loop {
            let resp = match self
                .client
                .post(&url)
                .bearer_auth(auth_token)
                .json(payload)
                .send()
                .await
            {
                Ok(resp) => resp,
                Err(err) => {
                    if attempt < self.retry_max_attempts {
                        let delay = slack_retry_delay(
                            None,
                            attempt,
                            self.retry_base_delay,
                            self.retry_max_delay,
                        );
                        attempt += 1;
                        if !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        continue;
                    }
                    return Err(SlackError::Transport(err.to_string()));
                }
            };
            let status = resp.status();
            // A non-2xx answer is its HTTP status whatever its body (an HTML page
            // from a proxy included), as Node reads an `HTTPErrorResponse`.
            if !status.is_success() {
                if attempt < self.retry_max_attempts && is_retryable_slack_status(status) {
                    let delay = slack_retry_delay(
                        Some(resp.headers()),
                        attempt,
                        self.retry_base_delay,
                        self.retry_max_delay,
                    );
                    attempt += 1;
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    continue;
                }
                return Err(SlackError::Api {
                    code: format!("HTTP {}", status.as_u16()),
                    message: resp.text().await.unwrap_or_default(),
                });
            }
            let body: Value = resp
                .json()
                .await
                .map_err(|e| SlackError::Transport(e.to_string()))?;
            if body.get("ok").and_then(Value::as_bool) != Some(true) {
                let code = body
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown_error")
                    .to_owned();
                return Err(SlackError::Api {
                    code: code.clone(),
                    message: code,
                });
            }
            return Ok(body);
        }
    }

    /// Posts a Block Kit message via `chat.postMessage` (link previews off, the
    /// top-level `text` escaped and left out when empty, as Node's
    /// `SlackUtil.sendPayloadBlocksToChannel` sends it) with automatic:
    /// - `thread_not_found` / `message_not_found` fallback (re-posts to the main
    ///   channel without `thread_ts` when the thread's root is gone), AND
    /// - `blocks_without_images` fallback when Slack refuses an image block (`invalid_blocks`).
    pub async fn chat_post_message(
        &self,
        auth_token: &str,
        channel: &str,
        fallback_text: &str,
        built: &BuiltSlackBlocks,
        thread_ts: Option<&str>,
    ) -> Result<SlackPostResult, SlackError> {
        let reply = thread_ts.map(|ts| SlackReply {
            ts,
            is_broadcast: false,
        });
        self.chat_post(auth_token, channel, fallback_text, built, reply)
            .await
    }

    /// [`Self::chat_post_message`], in a thread the channel may show its replies of.
    pub async fn chat_post(
        &self,
        auth_token: &str,
        channel: &str,
        fallback_text: &str,
        built: &BuiltSlackBlocks,
        reply: Option<SlackReply<'_>>,
    ) -> Result<SlackPostResult, SlackError> {
        let mut active_thread = reply;
        let mut use_no_images = false;
        let mut retried_without_thread = false;
        let mut retried_without_images = false;

        loop {
            let blocks_ref = if use_no_images {
                &built.blocks_without_images
            } else {
                &built.blocks
            };
            let mut payload = Map::new();
            payload.insert("channel".to_owned(), json!(channel));
            payload.insert("blocks".to_owned(), json!(blocks_ref));
            payload.insert("unfurl_links".to_owned(), Value::Bool(false));
            if !fallback_text.is_empty() {
                payload.insert("text".to_owned(), json!(escape_slack_text(fallback_text)));
            }
            if let Some(reply) = &active_thread {
                payload.insert("thread_ts".to_owned(), json!(reply.ts));
                if reply.is_broadcast {
                    payload.insert("reply_broadcast".to_owned(), json!(true));
                }
            }

            match self
                .post_json_api("chat.postMessage", auth_token, &Value::Object(payload))
                .await
            {
                Ok(body) => {
                    return Ok(SlackPostResult {
                        ts: body
                            .get("ts")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned(),
                        // The channel Slack posted in (a member's DM channel for a
                        // message sent to a member's ID), else the one asked for.
                        channel: body
                            .get("channel")
                            .and_then(Value::as_str)
                            .filter(|c| !c.is_empty())
                            .unwrap_or(channel)
                            .to_owned(),
                        retried_without_thread,
                        retried_without_images,
                    });
                }
                Err(SlackError::Api { ref code, .. })
                    if active_thread.is_some()
                        && matches!(code.as_str(), "thread_not_found" | "message_not_found") =>
                {
                    active_thread = None;
                    retried_without_thread = true;
                }
                Err(SlackError::Api { ref code, .. })
                    if !use_no_images
                        && code == "invalid_blocks"
                        && built.blocks != built.blocks_without_images =>
                {
                    use_no_images = true;
                    retried_without_images = true;
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// Posts a plain mrkdwn reply to a Slack thread (`SlackUtil.sendMessageToThread`),
    /// returning the posted message's `ts`. Falls back to the main channel when the thread
    /// root has been deleted (`thread_not_found` / `message_not_found`).
    pub async fn chat_post_thread_text(
        &self,
        auth_token: &str,
        channel: &str,
        thread_ts: &str,
        text: &str,
    ) -> Result<String, SlackError> {
        let mut include_thread = !thread_ts.is_empty();
        loop {
            let mut payload = Map::new();
            payload.insert("channel".to_owned(), json!(channel));
            payload.insert("text".to_owned(), json!(text));
            payload.insert("unfurl_links".to_owned(), Value::Bool(false));
            payload.insert("unfurl_media".to_owned(), Value::Bool(false));
            if include_thread {
                payload.insert("thread_ts".to_owned(), json!(thread_ts));
            }
            match self
                .post_json_api("chat.postMessage", auth_token, &Value::Object(payload))
                .await
            {
                Ok(body) => {
                    return Ok(body
                        .get("ts")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned());
                }
                Err(SlackError::Api { ref code, .. })
                    if include_thread
                        && matches!(code.as_str(), "thread_not_found" | "message_not_found") =>
                {
                    include_thread = false;
                }
                Err(err) => return Err(err),
            }
        }
    }

    /// Updates an existing Slack message via `chat.update` (the top-level `text`
    /// escaped and left out when empty, as Node's `SlackUtil.updateMessage` sends it).
    pub async fn chat_update(
        &self,
        auth_token: &str,
        channel: &str,
        ts: &str,
        text: &str,
        blocks: &[Value],
    ) -> Result<Value, SlackError> {
        let mut payload = Map::new();
        payload.insert("channel".to_owned(), json!(channel));
        payload.insert("ts".to_owned(), json!(ts));
        payload.insert("blocks".to_owned(), json!(blocks));
        if !text.is_empty() {
            payload.insert("text".to_owned(), json!(escape_slack_text(text)));
        }
        self.post_json_api("chat.update", auth_token, &Value::Object(payload))
            .await
    }

    /// Deletes an existing Slack message via `chat.delete`. A message Slack no
    /// longer has (`message_not_found`) was deleted already: that answer is
    /// `Ok` with Slack's body, as Node's `SlackUtil.deleteMessage` takes it.
    pub async fn chat_delete(
        &self,
        auth_token: &str,
        channel: &str,
        ts: &str,
    ) -> Result<Value, SlackError> {
        let payload = json!({
            "channel": channel,
            "ts": ts,
        });
        match self
            .post_json_api("chat.delete", auth_token, &payload)
            .await
        {
            Err(SlackError::Api { code, .. }) if code == "message_not_found" => {
                Ok(json!({ "ok": false, "error": code }))
            }
            other => other,
        }
    }

    /// Sends a Slack Incoming Webhook payload pinned to `https://hooks.slack.com/services/...`.
    ///
    /// Without `blocks`, `text` (Slack `mrkdwn`) goes as consecutive `section`
    /// blocks of at most 3,000 characters and no top-level `text`, as Node's
    /// `SlackUtil.postToIncomingWebhook` sends it. With `blocks`, they are sent
    /// as given, with `text` as the notification fallback.
    pub async fn send_incoming_webhook(
        &self,
        webhook_url: &str,
        text: &str,
        blocks: Option<&[Value]>,
    ) -> Result<(), SlackError> {
        if self.enforce_slack_hosts && !is_valid_slack_incoming_webhook_url(webhook_url) {
            return Err(SlackError::Validation(
                "Slack incoming webhook URL must start with https://hooks.slack.com/services/"
                    .to_owned(),
            ));
        }
        let payload = match blocks {
            Some(b) => json!({ "text": text, "blocks": b }),
            None => json!({ "blocks": incoming_webhook_sections(text) }),
        };
        let mut attempt = 0usize;
        loop {
            let resp = match self.client.post(webhook_url).json(&payload).send().await {
                Ok(resp) => resp,
                Err(err) => {
                    if attempt < self.retry_max_attempts {
                        let delay = slack_retry_delay(
                            None,
                            attempt,
                            self.retry_base_delay,
                            self.retry_max_delay,
                        );
                        attempt += 1;
                        if !delay.is_zero() {
                            tokio::time::sleep(delay).await;
                        }
                        continue;
                    }
                    return Err(SlackError::Transport(err.to_string()));
                }
            };
            let status = resp.status();
            if !status.is_success() {
                if attempt < self.retry_max_attempts && is_retryable_slack_status(status) {
                    let delay = slack_retry_delay(
                        Some(resp.headers()),
                        attempt,
                        self.retry_base_delay,
                        self.retry_max_delay,
                    );
                    attempt += 1;
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    continue;
                }
                let code = status.as_u16();
                let body = resp.text().await.unwrap_or_default();
                return Err(SlackError::Api {
                    code: format!("HTTP {code}"),
                    message: body,
                });
            }
            return Ok(());
        }
    }

    /// Creates a Slack channel via `conversations.create`.
    pub async fn conversations_create(
        &self,
        auth_token: &str,
        name: &str,
        is_private: bool,
    ) -> Result<SlackChannelInfo, SlackError> {
        let clean = sanitize_slack_channel_name(name);
        let body = self
            .post_json_api(
                "conversations.create",
                auth_token,
                &json!({ "name": clean, "is_private": is_private }),
            )
            .await?;
        let ch = body.get("channel").unwrap_or(&Value::Null);
        let id = ch
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if id.is_empty() {
            return Err(SlackError::Api {
                code: "missing_channel_id".to_owned(),
                message: "Slack conversations.create returned no channel id".to_owned(),
            });
        }
        let returned_name = ch
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(&clean)
            .to_owned();
        Ok(SlackChannelInfo {
            id,
            name: returned_name,
            is_private,
        })
    }

    /// Invites Slack users to a channel via `conversations.invite`, ignoring `already_in_channel`
    /// and returning the Slack user IDs that could not be invited.
    pub async fn conversations_invite(
        &self,
        auth_token: &str,
        channel: &str,
        user_ids: &[String],
    ) -> Result<Vec<String>, SlackError> {
        let mut failed = Vec::new();
        let clean: Vec<&str> = user_ids
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        if clean.is_empty() {
            return Ok(failed);
        }
        let joined = clean.join(",");
        match self
            .post_json_api(
                "conversations.invite",
                auth_token,
                &json!({ "channel": channel, "users": joined }),
            )
            .await
        {
            Ok(_) => Ok(failed),
            Err(SlackError::Api { ref code, .. }) if code == "already_in_channel" => Ok(failed),
            Err(_) if clean.len() > 1 => {
                // Retry one-by-one so one invalid/restricted user doesn't block everyone else.
                for uid in clean {
                    match self
                        .post_json_api(
                            "conversations.invite",
                            auth_token,
                            &json!({ "channel": channel, "users": uid }),
                        )
                        .await
                    {
                        Ok(_) => {}
                        Err(SlackError::Api { ref code, .. }) if code == "already_in_channel" => {}
                        Err(_) => failed.push(uid.to_owned()),
                    }
                }
                Ok(failed)
            }
            Err(_) => {
                for uid in clean {
                    failed.push(uid.to_owned());
                }
                Ok(failed)
            }
        }
    }

    /// Archives a Slack channel via `conversations.archive` (tolerates `already_archived`).
    pub async fn conversations_archive(
        &self,
        auth_token: &str,
        channel: &str,
    ) -> Result<(), SlackError> {
        match self
            .post_json_api(
                "conversations.archive",
                auth_token,
                &json!({ "channel": channel }),
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(SlackError::Api { ref code, .. }) if code == "already_archived" => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Sets a Slack channel's topic via `conversations.setTopic` (truncated to Slack's 250-char cap).
    pub async fn conversations_set_topic(
        &self,
        auth_token: &str,
        channel: &str,
        topic: &str,
    ) -> Result<(), SlackError> {
        let fitted = fit_text_to_length(topic, 250, TRUNCATED_NAME_NOTE);
        let _ = self
            .post_json_api(
                "conversations.setTopic",
                auth_token,
                &json!({ "channel": channel, "topic": fitted }),
            )
            .await?;
        Ok(())
    }

    /// Joins a public Slack channel via `conversations.join`.
    pub async fn conversations_join(
        &self,
        auth_token: &str,
        channel: &str,
    ) -> Result<(), SlackError> {
        let _ = self
            .post_json_api(
                "conversations.join",
                auth_token,
                &json!({ "channel": channel }),
            )
            .await?;
        Ok(())
    }

    /// Lists Slack channels via `conversations.list` (single page).
    pub async fn conversations_list(
        &self,
        auth_token: &str,
        types: &str,
        cursor: Option<&str>,
    ) -> Result<(Vec<SlackChannelInfo>, Option<String>), SlackError> {
        self.conversations_list_in(auth_token, types, None, cursor)
            .await
    }

    /// Lists Slack channels via `conversations.list` (single page), of the workspace `team_id`
    /// of a whole Enterprise organization's installation.
    pub async fn conversations_list_in(
        &self,
        auth_token: &str,
        types: &str,
        team_id: Option<&str>,
        cursor: Option<&str>,
    ) -> Result<(Vec<SlackChannelInfo>, Option<String>), SlackError> {
        let mut form = vec![
            ("types", types.to_owned()),
            ("exclude_archived", "true".to_owned()),
            ("limit", "200".to_owned()),
        ];
        if let Some(team_id) = team_id.filter(|s| !s.is_empty()) {
            form.push(("team_id", team_id.to_owned()));
        }
        if let Some(c) = cursor.filter(|s| !s.is_empty()) {
            form.push(("cursor", c.to_owned()));
        }
        let body = self
            .call_form(auth_token, "conversations.list", &form)
            .await?;
        let channels = body
            .get("channels")
            .and_then(Value::as_array)
            .map(|arr| arr.iter().filter_map(read_channel_info).collect())
            .unwrap_or_default();
        Ok((channels, read_next_cursor(&body)))
    }

    /// Lists the workspaces OneUptime's Slack Enterprise organization installation is currently
    /// added to (`auth.teams.list`, Node's `SlackOrganization.listWorkspaces`), paginated up to
    /// 50 pages of 200 workspaces.
    pub async fn auth_teams_list(
        &self,
        auth_token: &str,
    ) -> Result<Vec<(String, String)>, SlackError> {
        const MAX_WORKSPACE_PAGES: usize = 50;
        let mut workspaces: Vec<(String, String)> = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_WORKSPACE_PAGES {
            let mut form = vec![("limit", "200".to_owned())];
            if let Some(c) = cursor.as_deref().filter(|s| !s.is_empty()) {
                form.push(("cursor", c.to_owned()));
            }
            let body = self.call_form(auth_token, "auth.teams.list", &form).await?;
            if let Some(teams) = body.get("teams").and_then(Value::as_array) {
                for team in teams {
                    let Some(obj) = team.as_object() else {
                        continue;
                    };
                    let id = obj
                        .get("id")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .unwrap_or_default();
                    if id.is_empty() || workspaces.iter().any(|(existing, _)| existing == id) {
                        continue;
                    }
                    let name = obj
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(id);
                    workspaces.push((id.to_owned(), name.to_owned()));
                }
            }
            cursor = read_next_cursor(&body);
            if cursor.is_none() {
                break;
            }
        }
        Ok(workspaces)
    }

    /// Calls `auth.test` to inspect the workspace and Enterprise organization a bot token belongs
    /// to (`SlackOrganization.isSameOrganization` / `getEnterpriseIdOfWorkspace`).
    pub async fn auth_test(&self, auth_token: &str) -> Result<Value, SlackError> {
        self.call_form(auth_token, "auth.test", &[]).await
    }

    /// The channel `channel` is, via `conversations.info`.
    pub async fn conversations_info(
        &self,
        auth_token: &str,
        channel: &str,
    ) -> Result<SlackChannelInfo, SlackError> {
        let body = self
            .call_form(
                auth_token,
                "conversations.info",
                &[("channel", channel.to_owned())],
            )
            .await?;
        body.get("channel")
            .and_then(read_channel_info)
            .ok_or_else(|| SlackError::Transport("Slack named no channel".to_owned()))
    }

    /// Who is in a channel, by their Slack ids, via `conversations.members` (single page of
    /// 999, Node's).
    pub async fn conversations_members(
        &self,
        auth_token: &str,
        channel: &str,
        cursor: Option<&str>,
    ) -> Result<(Vec<String>, Option<String>), SlackError> {
        let mut form = vec![("channel", channel.to_owned()), ("limit", "999".to_owned())];
        if let Some(c) = cursor.filter(|s| !s.is_empty()) {
            form.push(("cursor", c.to_owned()));
        }
        let body = self
            .call_form(auth_token, "conversations.members", &form)
            .await?;
        let members = body
            .get("members")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect();
        Ok((members, read_next_cursor(&body)))
    }

    /// One form-encoded Web API call, with its refusal's code as the error's.
    pub(crate) async fn call_form(
        &self,
        auth_token: &str,
        method: &str,
        form: &[(&str, String)],
    ) -> Result<Value, SlackError> {
        let url = format!("{}/{method}", self.api_base_url.trim_end_matches('/'));
        self.post_form_api(&url, auth_token, form)
            .await
            .map_err(|code| SlackError::Api {
                code: code.clone(),
                message: code,
            })
    }

    /// Fetches a single Slack message by `(channel, ts)` via `conversations.history`.
    pub async fn conversations_history_single(
        &self,
        auth_token: &str,
        channel: &str,
        ts: &str,
    ) -> Result<Option<Value>, SlackError> {
        let url = format!(
            "{}/conversations.history",
            self.api_base_url.trim_end_matches('/')
        );
        let form = vec![
            ("channel", channel.to_owned()),
            ("latest", ts.to_owned()),
            ("inclusive", "true".to_owned()),
            ("limit", "1".to_owned()),
        ];
        let body = self
            .post_form_api(&url, auth_token, &form)
            .await
            .map_err(|code| SlackError::Api {
                code: code.clone(),
                message: code,
            })?;
        Ok(body
            .get("messages")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
            .cloned())
    }

    /// What was said in a channel since `oldest`, oldest first: its latest `limit` messages at
    /// most (`SlackUtil.getChannelMessages`). A page that fails keeps what was read before it.
    pub async fn channel_messages(
        &self,
        auth_token: &str,
        channel: &str,
        limit: usize,
        oldest: Option<DateTime<Utc>>,
    ) -> Result<Vec<ChannelMessage>, SlackError> {
        let url = format!(
            "{}/conversations.history",
            self.api_base_url.trim_end_matches('/')
        );
        let mut messages: Vec<ChannelMessage> = Vec::new();
        let mut cursor: Option<String> = None;
        for _ in 0..MAX_CHANNEL_HISTORY_PAGES {
            let page_size = limit.saturating_sub(messages.len()).min(200);
            if page_size == 0 {
                break;
            }
            let mut form = vec![
                ("channel", channel.to_owned()),
                ("limit", page_size.to_string()),
            ];
            if let Some(cursor) = cursor.take() {
                form.push(("cursor", cursor));
            }
            if let Some(oldest) = oldest {
                let oldest = oldest.timestamp_millis();
                form.push(("oldest", format!("{}.{:03}", oldest / 1000, oldest % 1000)));
            }
            let body = match self.post_form_api(&url, auth_token, &form).await {
                Ok(body) => body,
                Err(_) if !messages.is_empty() => break,
                Err(code) => {
                    return Err(SlackError::Api {
                        code: code.clone(),
                        message: code,
                    })
                }
            };
            messages.extend(
                body.get("messages")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(slack_channel_message),
            );
            cursor = body
                .pointer("/response_metadata/next_cursor")
                .and_then(Value::as_str)
                .filter(|cursor| !cursor.is_empty())
                .map(str::to_owned);
            if cursor.is_none() {
                break;
            }
        }
        // Slack answers the newest first.
        messages.reverse();
        Ok(messages)
    }

    /// Fetches raw messages in a Slack thread via `conversations.replies` (oldest-first).
    pub async fn conversations_replies(
        &self,
        auth_token: &str,
        channel: &str,
        thread_ts: &str,
        limit: usize,
    ) -> Result<Vec<Value>, SlackError> {
        let url = format!(
            "{}/conversations.replies",
            self.api_base_url.trim_end_matches('/')
        );
        let form = vec![
            ("channel", channel.to_owned()),
            ("ts", thread_ts.to_owned()),
            ("limit", limit.clamp(1, 200).to_string()),
        ];
        let body = self
            .post_form_api(&url, auth_token, &form)
            .await
            .map_err(|code| SlackError::Api {
                code: code.clone(),
                message: code,
            })?;
        Ok(body
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    /// Fetches raw recent messages in a Slack channel or DM via `conversations.history`,
    /// ordered oldest-first (matching `SlackAPI.getConversationHistory`).
    pub async fn conversations_history_raw(
        &self,
        auth_token: &str,
        channel: &str,
        limit: usize,
    ) -> Result<Vec<Value>, SlackError> {
        let url = format!(
            "{}/conversations.history",
            self.api_base_url.trim_end_matches('/')
        );
        let form = vec![
            ("channel", channel.to_owned()),
            ("limit", limit.clamp(1, 200).to_string()),
        ];
        let body = self
            .post_form_api(&url, auth_token, &form)
            .await
            .map_err(|code| SlackError::Api {
                code: code.clone(),
                message: code,
            })?;
        let mut messages = body
            .get("messages")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        // Slack returns newest-first; reverse into oldest-first conversation order.
        messages.reverse();
        Ok(messages)
    }

    /// Opens a Slack modal via `views.open`.
    pub async fn views_open(
        &self,
        auth_token: &str,
        trigger_id: &str,
        view: &Value,
    ) -> Result<Value, SlackError> {
        self.post_json_api(
            "views.open",
            auth_token,
            &json!({ "trigger_id": trigger_id, "view": view }),
        )
        .await
    }

    /// Publishes a Slack App Home tab via `views.publish`.
    pub async fn views_publish(
        &self,
        auth_token: &str,
        user_id: &str,
        view: &Value,
    ) -> Result<Value, SlackError> {
        self.post_json_api(
            "views.publish",
            auth_token,
            &json!({ "user_id": user_id, "view": view }),
        )
        .await
    }

    /// Updates the membership of a Slack user group via `usergroups.users.update`.
    pub async fn usergroups_users_update(
        &self,
        auth_token: &str,
        usergroup_id: &str,
        user_ids: &[String],
    ) -> Result<Value, SlackError> {
        let joined = user_ids.join(",");
        self.post_json_api(
            "usergroups.users.update",
            auth_token,
            &json!({ "usergroup": usergroup_id, "users": joined }),
        )
        .await
    }

    /// Enables a Slack user group via `usergroups.enable`.
    pub async fn usergroups_enable(
        &self,
        auth_token: &str,
        usergroup_id: &str,
    ) -> Result<Value, SlackError> {
        self.post_json_api(
            "usergroups.enable",
            auth_token,
            &json!({ "usergroup": usergroup_id }),
        )
        .await
    }

    /// Disables a Slack user group via `usergroups.disable`.
    pub async fn usergroups_disable(
        &self,
        auth_token: &str,
        usergroup_id: &str,
    ) -> Result<Value, SlackError> {
        self.post_json_api(
            "usergroups.disable",
            auth_token,
            &json!({ "usergroup": usergroup_id }),
        )
        .await
    }

    /// Looks up a Slack user ID by email via `users.lookupByEmail`.
    pub async fn users_lookup_by_email(
        &self,
        auth_token: &str,
        email: &str,
    ) -> Result<Option<String>, SlackError> {
        let url = format!(
            "{}/users.lookupByEmail",
            self.api_base_url.trim_end_matches('/')
        );
        let form = vec![("email", email.trim().to_owned())];
        match self.post_form_api(&url, auth_token, &form).await {
            Ok(body) => Ok(body
                .pointer("/user/id")
                .and_then(Value::as_str)
                .map(str::to_owned)),
            Err(code) if code == "users_not_found" => Ok(None),
            Err(code) => Err(SlackError::Api {
                code: code.clone(),
                message: code,
            }),
        }
    }

    /// The name Slack gave member `user_id`, via `users.info`
    /// (`SlackUtil.getUsernameFromUserId`).
    pub async fn users_info_name(
        &self,
        auth_token: &str,
        user_id: &str,
    ) -> Result<Option<String>, SlackError> {
        let url = format!("{}/users.info", self.api_base_url.trim_end_matches('/'));
        let form = vec![("user", user_id.trim().to_owned())];
        match self.post_form_api(&url, auth_token, &form).await {
            Ok(body) => Ok(body
                .pointer("/user/name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|name| !name.is_empty())
                .map(str::to_owned)),
            Err(code) => Err(SlackError::Api {
                code: code.clone(),
                message: code,
            }),
        }
    }

    /// Posts an ephemeral message visible only to `user` in `channel`.
    pub async fn chat_post_ephemeral(
        &self,
        auth_token: &str,
        channel: &str,
        user: &str,
        text: &str,
        blocks: Option<&[Value]>,
    ) -> Result<Value, SlackError> {
        let mut payload = Map::new();
        payload.insert("channel".to_owned(), json!(channel));
        payload.insert("user".to_owned(), json!(user));
        payload.insert("text".to_owned(), json!(escape_slack_text(text)));
        if let Some(b) = blocks {
            payload.insert("blocks".to_owned(), json!(b));
        }
        self.post_json_api("chat.postEphemeral", auth_token, &Value::Object(payload))
            .await
    }

    /// Posts a response payload to a Slack interaction/command `response_url`.
    pub async fn post_response_url(
        &self,
        response_url: &str,
        payload: &Value,
    ) -> Result<(), SlackError> {
        if self.enforce_slack_hosts {
            let Ok(parsed) = Url::parse(response_url.trim()) else {
                return Err(SlackError::Validation("invalid response_url".to_owned()));
            };
            let allowed = parsed.scheme() == "https"
                && parsed.host_str().is_some_and(|h| {
                    let lower = h.to_ascii_lowercase();
                    lower == "hooks.slack.com" || lower.ends_with(".slack.com")
                });
            if !allowed {
                return Err(SlackError::Validation(
                    "untrusted Slack response_url".to_owned(),
                ));
            }
        }
        let resp = self
            .client
            .post(response_url)
            .json(payload)
            .send()
            .await
            .map_err(|e| SlackError::Transport(e.to_string()))?;
        if !resp.status().is_success() {
            return Err(SlackError::Api {
                code: format!("HTTP {}", resp.status().as_u16()),
                message: resp.text().await.unwrap_or_default(),
            });
        }
        Ok(())
    }
}
