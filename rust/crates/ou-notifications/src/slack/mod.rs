//! Slack Web API client, Block Kit builder, 3-step private inline-image uploader
//! with 1h cache, thread/image fallback posting, and strictly pinned Incoming Webhooks.

pub(super) use base64::engine::general_purpose::STANDARD;
pub(super) use base64::Engine as _;
pub(super) use chrono::{DateTime, Utc};
pub(super) use ou_http_kit::trusting_process_roots;
pub(super) use ou_markdown::{
    chunk_slack_section_text, convert_markdown_tables_for_slack, cut_to_length, fit_text_to_length,
    is_slack_inline_image_supported, neutralize_chat_control_sequences, split_slack_section_text,
    with_addresses_in_place, ChatInlineImages, ChatMarkdownPiece, CodeFence, FeedMarkdown,
    InlineImageDataUri, MarkdownArg, MarkdownText, SLACK_HEADER_TEXT_MAX_LENGTH,
    SLACK_MARKDOWN_MAX_LENGTH, SLACK_MAX_BLOCKS_PER_MESSAGE, SLACK_MAX_BLOCKS_PER_MODAL,
    SLACK_MAX_IMAGES_PER_MESSAGE, SLACK_MAX_IMAGE_BYTES_PER_MESSAGE,
    SLACK_MAX_SECTIONS_PER_MARKDOWN_BLOCK, SLACK_SECTION_TEXT_MAX_LENGTH,
    SLACK_TRUNCATED_SECTION_NOTE, TRUNCATED_NAME_NOTE, TRUNCATED_TEXT_NOTE, WORD_JOINER,
};
pub(super) use parking_lot::Mutex;
pub(super) use reqwest::{redirect, Client};
pub(super) use serde::{Deserialize, Serialize};
pub(super) use serde_json::{json, Map, Value};
pub(super) use sha2::{Digest, Sha256};
use std::borrow::Cow;
pub(super) use std::collections::{HashMap, HashSet};
pub(super) use std::sync::Arc;
pub(super) use std::time::{Duration, Instant};
pub(super) use thiserror::Error;
pub(super) use url::Url;

pub(super) use crate::workspace_message_time;
pub(super) use crate::workspace_messaging::{ChannelMessage, MAX_CHANNEL_HISTORY_PAGES};

mod channel_names;
mod client;
pub(crate) mod message;
pub(crate) mod typed_text;

pub use channel_names::{
    clear_missing_slack_channels, NamedSlackChannel, SlackChannelNames, MISSING_CHANNELS_FIELD,
};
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

impl SlackError {
    /// If this error represents an HTTP 429 rate limit from Slack, returns the `Retry-After`
    /// wait duration (or a 30-second fallback when Slack omitted the header) (#21685).
    pub fn rate_limit_retry_after(&self) -> Option<std::time::Duration> {
        let Self::Api { code, message } = self else {
            return None;
        };
        if code.trim() != "HTTP 429" {
            return None;
        }
        let secs = message
            .strip_prefix("Retry-After:")
            .and_then(|rest| rest.trim().parse::<u64>().ok())
            .unwrap_or(30)
            .clamp(1, 300);
        Some(std::time::Duration::from_secs(secs))
    }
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
    /// Context footer lines, in Markdown.
    Context(Vec<String>),
    /// Interactive buttons (`<= 5` inline buttons; overflow menu for `> 5` buttons!).
    Buttons(Vec<SlackButton>),
    /// An overflow menu, at the end of the row of buttons before it.
    Menu(Vec<SlackButton>),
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

/// What Slack reports the choice of an overflow menu's option under (`SLACK_OVERFLOW_MENU_ACTION_ID`).
const MORE_ACTIONS: &str = "MoreActions";

/// The same in messages that this server posted before it had [`MORE_ACTIONS`].
const MORE_ACTIONS_BEFORE: &str = "oneuptime_overflow_actions";

/// The most options Slack takes in an overflow menu.
const MAX_MENU_OPTIONS: usize = 5;

/// An overflow menu (⋯). It is one element with one action id, so each option's value says which
/// button it stands for: its action, and that action's value (Node's `SlackOverflowMenu`).
fn menu_element(entries: &[SlackButton]) -> Value {
    let options: Vec<Value> = entries
        .iter()
        .take(MAX_MENU_OPTIONS)
        .map(|entry| {
            let label = fit_text_to_length(&entry.title, 75, TRUNCATED_NAME_NOTE);
            let value = button_value(entry).map_or("", String::as_str);
            let mut option = json!({
                "text": { "type": "plain_text", "text": label, "emoji": true },
                "value": format!("{}:{value}", entry.action_id),
            });
            if let Some(url) = &entry.url {
                option["url"] = json!(url);
            }
            option
        })
        .collect();
    json!({ "type": "overflow", "action_id": MORE_ACTIONS, "options": options })
}

/// What was pressed in a message, as the button's action id and value: an option of an overflow
/// menu is read back as the button it stands for.
pub(crate) fn pressed_action(action: &Value) -> (&str, &str) {
    let text = |pointer: &str| action.pointer(pointer).and_then(Value::as_str);
    let action_id = text("/action_id").unwrap_or_default();
    let option = text("/selected_option/value");
    if matches!(action_id, MORE_ACTIONS | MORE_ACTIONS_BEFORE) {
        let chosen = option.and_then(|option| option.split_once(':'));
        if let Some(chosen) = chosen.filter(|(action_id, _)| !action_id.is_empty()) {
            return chosen;
        }
    }
    (action_id, text("/value").or(option).unwrap_or_default())
}

/// The buttons that only open a page (`SlackActionType`).
const LINKS: [&str; 10] = [
    "ViewIncident",
    "ViewAlert",
    "ViewIncidentEpisode",
    "ViewAlertEpisode",
    "ViewScheduledMaintenance",
    "ViewMonitor",
    "ViewOnCallPolicy",
    "JoinVideoCall",
    "ConnectSlackAccount",
    "OpenInOneUptime",
];

/// Whether a press opened the page of a link, and asks nothing: Slack tells of those too.
pub(crate) fn opens_a_page(action: &Value) -> bool {
    let has_link = |at: &str| action.pointer(at).is_some_and(Value::is_string);
    has_link("/url")
        || has_link("/selected_option/url")
        || LINKS.contains(&pressed_action(action).0)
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
        elements.push(menu_element(&buttons[inline_limit..]));
    }
    json!({ "type": "actions", "elements": elements })
}

/// A `mrkdwn` section block.
fn mrkdwn_section(text: &str) -> Value {
    json!({ "type": "section", "text": { "type": "mrkdwn", "text": text } })
}

/// The code block that goes on after `line`, when `fence` is the one it stands in.
fn fence_after(fence: Option<CodeFence>, line: &str) -> Option<CodeFence> {
    match fence {
        Some(open) => (!open.is_closed_by(line)).then_some(open),
        None => CodeFence::opened_by(line),
    }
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
    let mut fence: Option<CodeFence> = None;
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

        fence = fence_after(fence, line);
    }

    if fence.is_some() || !saw_line_ending {
        return markdown;
    }

    match last_non_blank_end {
        Some(end) => &markdown[..end],
        None => "",
    }
}

/// Converts standard Markdown into Slack `mrkdwn` (`#14450` Finding 9):
/// - code blocks, with either kind of fence, become `` ``` `` blocks of the code alone, and inline
///   code spans (`` `...` ``) are kept as they are, but for a mention in either: Slack reads one in
///   code too, where it is an example and nobody is meant
/// - headings (`# Heading`) become `*Heading*`, bold once whatever is bold in them
/// - bold (`**text**` / `__text__`) becomes `*text*`, italic (`*text*`) `_text_`
/// - strikethrough (`~~text~~`) becomes `~text~`
/// - links (`[label](https://...)`) and images that have an address become `<https://...|label>`
/// - unordered list markers (`- item` / `* item`) become `• item`
/// - `<u>` and `</u>` come off, as Slack underlines nothing
/// - raw `&`, `<`, `>` outside Slack angle tokens (`<@U...>`, `<#C...>`, `<!here>`, `<https://...>`)
///   are escaped to `&amp;`, `&lt;`, `&gt;`
pub fn markdown_to_slack_mrkdwn(markdown: &str) -> String {
    let markdown = trim_trailing_blank_lines_outside_fence(markdown);
    let mut out = String::with_capacity(markdown.len() + 32);
    let mut fence: Option<CodeFence> = None;
    for (idx, line) in markdown.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        let goes_on = fence_after(fence, line);
        match (fence, goes_on) {
            (Some(open), Some(_)) => push_code_line(&mut out, open.code_of(line)),
            (None, None) => push_text_line(&mut out, &without_underline_tags(line)),
            // The fence's own line: Slack shows what else stands on it as code.
            _ => out.push_str("```"),
        }
        fence = goes_on;
    }
    out
}

/// A line of a code block. Three backticks in it would end the block in Slack, and a mention would
/// tell somebody, so an invisible character parts them.
fn push_code_line(out: &mut String, line: &str) {
    let mut backticks = 0;
    for ch in neutralize_chat_control_sequences(line).chars() {
        backticks = if ch == '`' { backticks + 1 } else { 0 };
        if backticks == 3 {
            out.push(WORD_JOINER);
            backticks = 1;
        }
        out.push(ch);
    }
}

fn push_text_line(out: &mut String, line: &str) {
    let trimmed_start = line.trim_start();
    // Headings: `# Title` .. `###### Title` -> `*Title*`
    if let Some(heading_body) = strip_markdown_heading(trimmed_start) {
        let in_bold = Within {
            bold: true,
            ..Within::default()
        };
        out.push('*');
        out.push_str(&convert_inline_markdown_to_mrkdwn(
            heading_body.trim(),
            in_bold,
        ));
        out.push('*');
        return;
    }
    let indent = &line[..line.len() - trimmed_start.len()];
    // Unordered list bullets: `  - item` or `  * item` -> `  • item`
    let item = trimmed_start
        .strip_prefix("- ")
        .or_else(|| trimmed_start.strip_prefix("* "));
    // Blockquotes: `> line` or `>` -> Slack mrkdwn blockquote (`> line` / `>`).
    let quoted = trimmed_start.strip_prefix("> ");
    let (mark, text) = match (item, quoted) {
        (Some(item), _) => ("• ", item),
        (None, Some(quoted)) => ("> ", quoted),
        (None, None) if trimmed_start == ">" => (">", ""),
        (None, None) => ("", trimmed_start),
    };
    out.push_str(indent);
    out.push_str(mark);
    out.push_str(&convert_inline_markdown_to_mrkdwn(text, Within::default()));
}

/// Where the code that begins with the backticks at `at` ends: behind as many of them.
fn code_span_end(line: &str, at: usize) -> Option<usize> {
    let mark = &line[at..after_backticks(line, at)];
    let mut from = at + mark.len();
    while let Some(found) = line[from..].find(mark) {
        let end = after_backticks(line, from + found);
        if end - (from + found) == mark.len() {
            return Some(end);
        }
        from = end;
    }
    None
}

/// Where the text goes on behind the backticks at `at`.
fn after_backticks(line: &str, at: usize) -> usize {
    line[at..]
        .find(|ch| ch != '`')
        .map_or(line.len(), |length| at + length)
}

/// The text without the tags of underlined words. Code keeps its own.
fn without_underline_tags(line: &str) -> Cow<'_, str> {
    const TAGS: [&str; 4] = ["<u>", "</u>", "<U>", "</U>"];
    if !TAGS.iter().any(|tag| line.contains(tag)) {
        return Cow::Borrowed(line);
    }
    let mut kept = String::with_capacity(line.len());
    let mut i = 0;
    while let Some(ch) = line[i..].chars().next() {
        if let Some(tag) = TAGS.iter().find(|tag| line[i..].starts_with(**tag)) {
            i += tag.len();
            continue;
        }
        let end = match ch {
            // An escaped `<` begins no tag.
            '\\' => line[i + 1..].chars().next().map_or(0, char::len_utf8) + i + 1,
            '`' => code_span_end(line, i).unwrap_or_else(|| after_backticks(line, i)),
            other => i + other.len_utf8(),
        };
        kept.push_str(&line[i..end]);
        i = end;
    }
    Cow::Owned(kept)
}

/// A message in Markdown as the text of an incoming webhook
/// (`SlackUtil.convertMarkdownToSlackRichText`): an image with a `data:` address is its alt text,
/// as a webhook uploads none, and what no message holds is cut off, which the text then says.
pub fn markdown_to_webhook_text(markdown: &str) -> String {
    let markdown = ChatInlineImages::to_text(&with_addresses_in_place(markdown));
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

/// Where each `[` of a line is closed. One that is escaped or in code opens nothing.
fn closing_brackets(line: &str) -> HashMap<usize, usize> {
    let mut opened = Vec::new();
    let mut closed = HashMap::new();
    let mut i = 0;
    while let Some(byte) = line.as_bytes().get(i) {
        match byte {
            b'\\' => i += 1,
            b'`' => {
                i = code_span_end(line, i).unwrap_or_else(|| after_backticks(line, i));
                continue;
            }
            b'[' => opened.push(i),
            b']' => {
                if let Some(start) = opened.pop() {
                    closed.insert(start, i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    closed
}

/// A link or an image of Markdown: `[words](address "title")`.
struct MarkdownLink<'a> {
    words: &'a str,
    address: &'a str,
    /// Where the text goes on behind it.
    end: usize,
}

impl<'a> MarkdownLink<'a> {
    /// The one whose words begin with the `[` at `start`, if its address is one to follow: neither
    /// a script nor an image's own data.
    fn read(line: &'a str, start: usize, brackets: &HashMap<usize, usize>) -> Option<Self> {
        let words_end = *brackets.get(&start)?;
        let rest = line[words_end + 1..].strip_prefix('(')?;
        // No section holds a longer address.
        let mut inside = rest.char_indices().take(SLACK_SECTION_TEXT_MAX_LENGTH);
        let mut depth = 1usize;
        let (length, _) = inside.find(|(_, ch)| {
            match ch {
                '(' => depth += 1,
                ')' => depth -= 1,
                _ => {}
            }
            depth == 0
        })?;
        let inside = rest[..length].trim();
        let (address, title) = inside
            .split_once(char::is_whitespace)
            .unwrap_or((inside, "\"\""));
        let is_title = title.trim().starts_with(['"', '\'']) && title.ends_with(['"', '\'']);
        let is_link = !address.is_empty() && is_title && !is_script(address);
        is_link.then_some(Self {
            words: &line[start + 1..words_end],
            address,
            end: line.len() - rest.len() + length + 1,
        })
    }

    /// The link as Slack draws it. In the words of another link its own words stay, and so they
    /// do for an image that stands nowhere on the web.
    fn to_mrkdwn(&self, is_image: bool, within: Within) -> String {
        let in_link = Within {
            links: within.links + 1,
            ..within
        };
        let words = convert_inline_markdown_to_mrkdwn(self.words, in_link);
        let is_on_the_web = self.address.split_once("://").is_some_and(|(scheme, _)| {
            scheme.eq_ignore_ascii_case("https") || scheme.eq_ignore_ascii_case("http")
        });
        if within.links > 0 || (is_image && !is_on_the_web && !words.is_empty()) {
            return words;
        }
        let address = self.address.replace('&', "&amp;");
        if words.is_empty() || self.words == self.address {
            format!("<{address}>")
        } else {
            format!("<{address}|{words}>")
        }
    }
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

/// Whether the `*` at `at` may open italic text, as Markdown has it: `5 * 3 * 2` stays as it is.
fn opens_italic(line: &str, at: usize) -> bool {
    let Some(first) = line[at + 1..].chars().next() else {
        return false;
    };
    let is_after_word = is_in_word(line[..at].chars().next_back());
    first != '*' && !first.is_whitespace() && !(first.is_ascii_punctuation() && is_after_word)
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
            let is_before_word = is_in_word(line[end + 1..].chars().next());
            if !(before.is_ascii_punctuation() && is_before_word) {
                return Some(end);
            }
        }
        before = ch;
    }
    None
}

/// How many links are read in the words of one another: each is a step of the thread's stack.
/// What stands further in stays as it was typed.
const MAX_LINKS_IN_LINKS: usize = 32;

/// What the words being converted stand in: Slack draws no bold in bold and no link in a link.
#[derive(Debug, Clone, Copy, Default)]
struct Within {
    bold: bool,
    /// How many links, one in the words of the other.
    links: usize,
}

/// The bold or struck text that begins at `at`, and Slack's mark for it.
fn bold_or_struck(line: &str, at: usize) -> Option<(&str, char)> {
    let (pair, mark) = [("**", '*'), ("__", '*'), ("~~", '~')]
        .into_iter()
        .find(|(pair, _)| line[at..].starts_with(pair))?;
    let text = &line[at + 2..];
    let end = text.find(pair).filter(|end| *end > 0)?;
    let after = text[end + 2..].chars().next();
    // `__` in a word is a part of its name: a__b__c.
    if pair == "__" && (is_in_word(line[..at].chars().next_back()) || is_in_word(after)) {
        return None;
    }
    // Of three stars the first closes what is italic inside: **a *b***.
    let is_three = pair == "**" && after == Some('*');
    Some((&text[..end + usize::from(is_three)], mark))
}

/// `words` between two of Slack's marks. Slack draws them only where no letter stands beside
/// them, so an invisible space comes between, as in a language that writes its words without
/// spaces. `next` is what follows the words.
fn push_marked(out: &mut String, mark: char, words: &str, next: Option<char>) {
    const ZERO_WIDTH_SPACE: char = '\u{200b}';
    let hides_a_mark = |ch: char| !ch.is_whitespace() && !ch.is_ascii_punctuation();
    if out.chars().next_back().is_some_and(hides_a_mark) {
        out.push(ZERO_WIDTH_SPACE);
    }
    out.push(mark);
    out.push_str(words);
    out.push(mark);
    if next.is_some_and(hides_a_mark) {
        out.push(ZERO_WIDTH_SPACE);
    }
}

fn convert_inline_markdown_to_mrkdwn(line: &str, within: Within) -> String {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let brackets = if within.links < MAX_LINKS_IN_LINKS {
        closing_brackets(line)
    } else {
        HashMap::new()
    };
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
            let end = code_span_end(line, i).unwrap_or_else(|| after_backticks(line, i));
            out.push_str(&neutralize_chat_control_sequences(&line[i..end]));
            i = end;
            continue;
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

        // Markdown link: [label](url), or an image, which Slack can only link to: ![alt](url)
        let is_image = line[i..].starts_with("![");
        if is_image || bytes[i] == b'[' {
            if let Some(link) = MarkdownLink::read(line, i + usize::from(is_image), &brackets) {
                out.push_str(&link.to_mrkdwn(is_image, within));
                i = link.end;
                continue;
            }
        }

        // Bold: **text** or __text__ -> *text*, strikethrough: ~~text~~ -> ~text~
        if let Some((inner, mark)) = bold_or_struck(line, i) {
            let end = i + 2 + inner.len() + 2;
            let in_mark = Within {
                bold: within.bold || mark == '*',
                ..within
            };
            let words = convert_inline_markdown_to_mrkdwn(inner, in_mark);
            if within.bold && mark == '*' {
                out.push_str(&words);
            } else {
                push_marked(&mut out, mark, &words, line[end..].chars().next());
            }
            i = end;
            continue;
        }

        // Italic: *text* -> _text_
        if bytes[i] == b'*' && has_italic && opens_italic(line, i) {
            if let Some(end) = italic_end(line, i) {
                let words = convert_inline_markdown_to_mrkdwn(&line[i + 1..end], within);
                push_marked(&mut out, '_', &words, line[end + 1..].chars().next());
                i = end + 1;
                continue;
            }
            // What closes none that opens here closes none that opens later.
            has_italic = false;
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

/// Markdown as the text of a window (a modal), or of a message put together by hand: written as
/// Slack reads it, and cut, as the Markdown of every message is.
pub(crate) fn slack_sections(markdown: &MarkdownText) -> Vec<Value> {
    let markdown = SlackBlockInput::Markdown(markdown.as_str().to_owned());
    slack_blocks(&[markdown], None, SLACK_MAX_BLOCKS_PER_MODAL)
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

/// The message `inputs` go out as, and the ones after it when they have more than the 50 blocks
/// that Slack takes in one: none is left out. Each has its own blocks without images, for when
/// Slack does not show one of them.
pub fn slack_messages(
    inputs: &[SlackBlockInput],
    uploaded_file_ids: &HashMap<String, String>,
) -> (BuiltSlackBlocks, Vec<BuiltSlackBlocks>) {
    let blocks = slack_blocks_of_long_message(inputs, uploaded_file_ids);
    if blocks.len() <= SLACK_MAX_BLOCKS_PER_MESSAGE {
        let only = build_slack_blocks(inputs, uploaded_file_ids, false);
        return (only, Vec::new());
    }
    let message = |blocks: &[Value]| BuiltSlackBlocks {
        blocks: blocks.to_vec(),
        blocks_without_images: blocks.iter().map(without_image).collect(),
    };
    let (first, rest) = blocks.split_at(SLACK_MAX_BLOCKS_PER_MESSAGE);
    let rest = rest.chunks(SLACK_MAX_BLOCKS_PER_MESSAGE);
    (message(first), rest.map(message).collect())
}

/// A block as it is when Slack does not show its image: the image's name.
fn without_image(block: &Value) -> Value {
    match (block["type"].as_str(), block["alt_text"].as_str()) {
        (Some("image"), Some(name)) => {
            json!({ "type": "section", "text": { "type": "plain_text", "text": name } })
        }
        _ => block.clone(),
    }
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
                    .map(|line| {
                        let fitted = fit_text_to_length(
                            &markdown_to_slack_mrkdwn(line),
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
            SlackBlockInput::Menu(entries) => {
                if entries.is_empty() {
                    continue;
                }
                let menu = menu_element(entries);
                let row = match pending.last_mut() {
                    Some(PendingBlock::Rendered(block)) if block["type"] == "actions" => {
                        block["elements"].as_array_mut()
                    }
                    _ => None,
                };
                match row {
                    Some(elements) => elements.push(menu),
                    None => pending.push(PendingBlock::Rendered(
                        json!({ "type": "actions", "elements": [menu] }),
                    )),
                }
            }
            SlackBlockInput::Image { file_id, alt_text } => {
                pending.push(match (uploaded_file_ids, alt_text.trim()) {
                    (Some(_), _) => PendingBlock::Rendered(slack_image_block(file_id, alt_text)),
                    (None, name) => {
                        let name =
                            MarkdownArg::Text(if name.is_empty() { "[image]" } else { name });
                        let name = FeedMarkdown::template(&["", ""], &[name]);
                        PendingBlock::Markdown(name.into_string(), None)
                    }
                });
            }
            SlackBlockInput::Markdown(raw_md) => {
                for piece in ChatInlineImages::split(&with_addresses_in_place(raw_md)).pieces {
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
    use super::{
        markdown_to_slack_mrkdwn, markdown_to_webhook_text, trim_trailing_blank_lines_outside_fence,
    };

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
            // No italic text: stars that stand alone, and what somebody escaped.
            ("5 * 3 * 2 and *.log", "5 * 3 * 2 and *.log"),
            (r"\*as typed\*", "*as typed*"),
            ("*opened only", "*opened only"),
        ] {
            assert_eq!(markdown_to_slack_mrkdwn(markdown), mrkdwn);
        }
    }

    /// Markdown as people, the editor and the AI write it, and what Slack gets.
    #[test]
    fn slack_gets_the_words_and_none_of_markdown_s_codes() {
        for (markdown, mrkdwn) in [
            // Italic and bold text in a list and in a link.
            (
                "- *slowly*\n- _slowly_\n- **now**",
                "• _slowly_\n• _slowly_\n• *now*",
            ),
            (
                "[*slowly*, _slowly_ or **now**](https://a.example)",
                "<https://a.example|_slowly_, _slowly_ or *now*>",
            ),
            // Marked text right beside letters.
            (
                "これは**重要**で、*急ぎ*です。~~昨日~~",
                "これは\u{200b}*重要*\u{200b}で、\u{200b}_急ぎ_\u{200b}です。\u{200b}~昨日~",
            ),
            (
                "re**boot**s, a*b*c, a__b__c",
                "re\u{200b}*boot*\u{200b}s, a\u{200b}_b_\u{200b}c, a__b__c",
            ),
            // An image that has an address, and one whose data is in the text.
            (
                "See ![CPU](https://a.example/cpu.png) now",
                "See <https://a.example/cpu.png|CPU> now",
            ),
            (
                "- ![CPU](https://a.example/cpu.png \"Load\")\n- ![](https://a.example/b.png)",
                "• <https://a.example/cpu.png|CPU>\n• <https://a.example/b.png>",
            ),
            (
                "[![CI](https://a.example/ci.svg)](https://a.example/ci) ![Disk](/disk.png)",
                "<https://a.example/ci|CI> Disk",
            ),
            (
                "![CPU](data:image/png;base64,iVBORw0KGgo=)",
                "![CPU](data:image/png;base64,iVBORw0KGgo=)",
            ),
            (
                "- [x] Read [the page](https://a.example/Core_(API))",
                "• [x] Read <https://a.example/Core_(API)|the page>",
            ),
            // Underlined text. Code keeps the tags.
            (
                "<u>Down</u> since [<u>noon</u>](https://a.example), <U>all</U>",
                "Down since <https://a.example|noon>, all",
            ),
            (
                r"`<u>x</u>`, ``a ` <u>``, \<u> <u>**y**</u>z",
                "`<u>x</u>`, ``a ` <u>``, &lt;u&gt; *y*\u{200b}z",
            ),
            // A heading is bold once.
            ("### **Root cause**", "*Root cause*"),
            (
                "# __API__, **[web](https://a.example)** and ***both*** *slow*",
                "*API, <https://a.example|web> and _both_ _slow_*",
            ),
            // Code, with both kinds of fence, a shorter one inside a longer one, and in a list.
            ("```json\n{}\n```", "```\n{}\n```"),
            (
                "~~~ sh\n# *a* <u>\n```\n~~~\n*b*",
                "```\n# *a* <u>\n``\u{2060}`\n```\n_b_",
            ),
            (
                "````md\n```sh\n**a**\n```\n````\n**b**",
                "```\n``\u{2060}`sh\n**a**\n``\u{2060}`\n```\n*b*",
            ),
            (
                "- one\n  ```\n  if a:\n    b\n  ```\n- two",
                "• one\n```\nif a:\n  b\n```\n• two",
            ),
        ] {
            assert_eq!(markdown_to_slack_mrkdwn(markdown), mrkdwn);
        }
    }

    #[test]
    fn a_table_says_what_its_cells_say() {
        assert_eq!(
            markdown_to_webhook_text(
                "| **Service** | Graph |\n| --- | --- |\n\
                 | API | ![CPU](https://a.example/cpu.png) |\n| | |\n| *Web* | |"
            ),
            "_1._\n*Service:* API\n*Graph:* <https://a.example/cpu.png|CPU>\n\n\
             _3._\n*Service:* _Web_"
        );
    }
}
