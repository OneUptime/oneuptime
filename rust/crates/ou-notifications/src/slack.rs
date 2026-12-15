//! Slack Web API client, Block Kit builder, 3-step private inline-image uploader
//! with 1h cache, thread/image fallback posting, and strictly pinned Incoming Webhooks.

use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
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

/// Markdown as the section texts Node's `SlackUtil.getMarkdownBlocks` makes of it, at
/// most `max_sections` of them: cut first to one section more than those can show
/// (`cutMarkdown`), its tables converted, then split, the last section ending with the
/// truncation note when the text was cut or needs more sections (`splitSectionText`).
/// The note comes after the split, so the cap never cuts it off with the text.
fn slack_markdown_sections(markdown: &str, max_sections: usize) -> Vec<String> {
    let max_length = (max_sections.clamp(1, SLACK_MAX_SECTIONS_PER_MARKDOWN_BLOCK) + 1)
        * SLACK_SECTION_TEXT_MAX_LENGTH;
    let cut = cut_to_length(markdown, max_length);
    let is_cut_short = cut.len() < markdown.len();
    split_slack_section_text(
        &convert_markdown_tables_for_slack(cut),
        max_sections,
        is_cut_short,
    )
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
    BuiltSlackBlocks {
        blocks: slack_blocks(inputs, Some(uploaded_file_ids), max_blocks),
        blocks_without_images: slack_blocks(inputs, None, max_blocks),
    }
}

/// The blocks of `inputs`, at most `max_blocks`. With no `uploaded_file_ids` every image
/// is its alt text.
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

    blocks.truncate(max_blocks);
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

    async fn post_json_api(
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
        let mut active_thread = thread_ts.map(str::to_owned);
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
            if let Some(ts) = &active_thread {
                payload.insert("thread_ts".to_owned(), json!(ts));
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
}
