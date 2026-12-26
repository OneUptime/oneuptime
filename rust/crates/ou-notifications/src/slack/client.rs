use super::*;
use crate::no_answer::{message_not_reached, not_reached};
use crate::tries::{Tries, WayOut};

/// The methods of Slack's Web API that would make a second message, or channel, when they are
/// called twice.
const MAKES_SOMETHING_NEW: [&str; 3] = [
    "chat.postMessage",
    "chat.postEphemeral",
    "conversations.create",
];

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
pub(super) struct CachedUpload {
    pub(super) file_id: String,
    pub(super) remembered_at: Instant,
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
pub(super) fn read_channel_info(channel: &Value) -> Option<SlackChannelInfo> {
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
pub(super) fn read_next_cursor(body: &Value) -> Option<String> {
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

/// What Slack tells others of one of its members.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SlackUserProfile {
    /// The name others see: the one they chose to be shown, else their full name, else their
    /// user name.
    pub display_name: Option<String>,
    /// Their email address, when the app may read it (`users:read.email`).
    pub email: Option<String>,
}

/// Escapes `&`, `<` and `>` as Slack reads them in a message's top-level `text`,
/// so a name such as `<!channel>` notifies nobody (Node `SlackUtil.escapeSlackText`).
pub(crate) fn escape_slack_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// An incoming webhook's text as `mrkdwn` section blocks of at most 3,000
/// characters each, ten at most, the last ending with a note when it was cut;
/// an empty text is one empty section, as Node's `SlackUtil.splitSectionText`
/// answers it.
pub fn incoming_webhook_sections(text: &str) -> Vec<Value> {
    let mut sections = chunk_slack_section_text(text, SLACK_SECTION_TEXT_MAX_LENGTH);
    if sections.is_empty() {
        sections.push(String::new());
    }
    sections
        .into_iter()
        .map(|section| json!({ "type": "section", "text": { "type": "mrkdwn", "text": section } }))
        .collect()
}

/// How many channels a page of `conversations.list` holds: the most Slack gives. A workspace is
/// listed about 20 pages a minute.
const SLACK_CHANNELS_PER_PAGE: &str = "999";

/// A message of a channel's history, its attachments' text with it. `None` for one that says
/// nothing.
pub(super) fn slack_channel_message(message: &Value) -> Option<ChannelMessage> {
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
    /// How many times a request is sent again that Slack could not take ([`WayOut::ChatRequest`]).
    pub retry_max_attempts: usize,
    /// Base delay for exponential backoff when no `Retry-After` header is present.
    pub retry_base_delay: Duration,
    /// Upper bound on any single retry delay.
    pub retry_max_delay: Duration,
    pub(super) client: Client,
    pub(super) upload_cache: Arc<Mutex<HashMap<String, CachedUpload>>>,
}

impl Default for SlackClient {
    fn default() -> Self {
        Self::new("https://slack.com/api", true)
    }
}

/// Why what Slack answered is not taken for an answer.
fn unreadable(error: reqwest::Error) -> String {
    let why = error.without_url();
    format!("Slack's answer could not be read: {why}.")
}

impl SlackClient {
    /// Creates a Slack client (pass `enforce_slack_hosts = true` in production).
    pub fn new(api_base_url: impl Into<String>, enforce_slack_hosts: bool) -> Self {
        let client = trusting_process_roots(Client::builder())
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(30))
            .build()
            .unwrap_or_default();
        let tries = WayOut::ChatRequest.tries();
        Self {
            api_base_url: api_base_url.into(),
            enforce_slack_hosts,
            upload_cache_ttl: UPLOAD_CACHE_TTL,
            max_cached_uploads: MAX_CACHED_UPLOADS,
            retry_max_attempts: tries.most as usize - 1,
            retry_base_delay: tries.first_wait,
            retry_max_delay: tries.longest_wait,
            client,
            upload_cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub(super) fn cache_key(auth_token: &str, base64: &str) -> String {
        let mut h = Sha256::new();
        h.update(auth_token.as_bytes());
        h.update(b"\n");
        h.update(base64.as_bytes());
        hex::encode(h.finalize())
    }

    pub(super) fn recall_upload(&self, key: &str) -> Option<String> {
        let mut cache = self.upload_cache.lock();
        if let Some(entry) = cache.get(key) {
            if entry.remembered_at.elapsed() < self.upload_cache_ttl {
                return Some(entry.file_id.clone());
            }
        }
        cache.remove(key);
        None
    }

    pub(super) fn remember_upload(&self, key: String, file_id: String) {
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

    /// Gives Slack the images that Markdown `texts` hold, for the blocks of those texts to show: the
    /// file of each, by its data. One that Slack does not take is its alt text there.
    pub async fn upload_images_in(
        &self,
        auth_token: &str,
        texts: &[&str],
    ) -> HashMap<String, String> {
        let pieces: Vec<ChatMarkdownPiece> = texts
            .iter()
            .flat_map(|text| ChatInlineImages::split(text).pieces)
            .collect();
        let images: Vec<_> = pieces
            .iter()
            .filter_map(|piece| match piece {
                ChatMarkdownPiece::Image(shown) => Some((&shown.image, shown.alt_text.as_str())),
                ChatMarkdownPiece::Markdown(_) => None,
            })
            .collect();
        self.upload_inline_images(auth_token, &images).await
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
            .tries(WayOut::ChatRequest)
            .response(|| {
                self.client
                    .post(upload_url)
                    .header(http::header::CONTENT_TYPE, "application/octet-stream")
                    .body(raw_bytes.clone())
            })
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

    /// When a request that goes out this `way` is sent again.
    pub(crate) fn tries(&self, way: WayOut) -> Tries {
        Tries {
            most: u32::try_from(self.retry_max_attempts)
                .unwrap_or(u32::MAX)
                .saturating_add(1),
            first_wait: self.retry_base_delay,
            longest_wait: self.retry_max_delay,
            ..way.tries()
        }
    }

    /// When a call of the Web API's `method` is sent again.
    fn tries_of(&self, method: &str) -> Tries {
        self.tries(if MAKES_SOMETHING_NEW.contains(&method) {
            WayOut::ChatPost
        } else {
            WayOut::ChatRequest
        })
    }

    pub(super) async fn post_form_api(
        &self,
        url: &str,
        auth_token: &str,
        form: &[(&str, String)],
    ) -> Result<Value, String> {
        let method = url.rsplit('/').next().unwrap_or_default();
        let resp = self
            .tries_of(method)
            .response(|| self.client.post(url).bearer_auth(auth_token).form(form))
            .await
            .map_err(|err| not_reached("Slack", err))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("HTTP {}", status.as_u16()));
        }
        let body: Value = resp.json().await.map_err(unreadable)?;
        if body.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(body
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("unknown_error")
                .to_owned());
        }
        Ok(body)
    }

    /// One JSON Web API call: its answer, or its refusal.
    pub(crate) async fn post_json_api(
        &self,
        method: &str,
        auth_token: &str,
        payload: &Value,
    ) -> Result<Value, SlackError> {
        let url = format!("{}/{}", self.api_base_url.trim_end_matches('/'), method);
        let resp = self
            .tries_of(method)
            .response(|| self.client.post(&url).bearer_auth(auth_token).json(payload))
            .await
            .map_err(|err| {
                SlackError::Transport(if method == "chat.postMessage" {
                    message_not_reached("Slack", err)
                } else {
                    not_reached("Slack", err)
                })
            })?;
        let status = resp.status();
        // A non-2xx answer is its HTTP status whatever its body (an HTML page
        // from a proxy included), as Node reads an `HTTPErrorResponse`.
        if !status.is_success() {
            return Err(SlackError::Api {
                code: format!("HTTP {}", status.as_u16()),
                message: resp.text().await.unwrap_or_default(),
            });
        }
        let answer = resp.json().await;
        let body: Value = answer.map_err(|err| SlackError::Transport(unreadable(err)))?;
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
        Ok(body)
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
        let resp = self
            .tries(WayOut::ChatPost)
            .response(|| self.client.post(webhook_url).json(&payload))
            .await
            .map_err(|err| SlackError::Transport(not_reached("Slack", err)))?;
        let status = resp.status();
        if !status.is_success() {
            let code = status.as_u16();
            let body = resp.text().await.unwrap_or_default();
            return Err(SlackError::Api {
                code: format!("HTTP {code}"),
                message: body,
            });
        }
        Ok(())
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
            ("limit", SLACK_CHANNELS_PER_PAGE.to_owned()),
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
            .ok_or_else(|| SlackError::Transport("Slack named no channel.".to_owned()))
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

    /// The message of a channel, or of a thread in it, that was posted at `ts`; none when it is
    /// gone. A channel's history does not have the replies in its threads: asked for one, Slack
    /// gives none there, or another message.
    pub async fn message_at(
        &self,
        auth_token: &str,
        channel: &str,
        ts: &str,
    ) -> Result<Option<Value>, SlackError> {
        let at = |limit: &str| {
            vec![
                ("channel", channel.to_owned()),
                ("latest", ts.to_owned()),
                ("oldest", ts.to_owned()),
                ("inclusive", "true".to_owned()),
                ("limit", limit.to_owned()),
            ]
        };
        let that_one = |answer: &Value| {
            let mut messages = answer.get("messages")?.as_array()?.iter();
            messages.find(|message| message["ts"] == ts).cloned()
        };
        let mut form = at("1");
        let history = self.call_form(auth_token, "conversations.history", &form);
        if let Some(message) = that_one(&history.await?) {
            return Ok(Some(message));
        }
        form = at("10");
        form.push(("ts", ts.to_owned()));
        let replies = self.call_form(auth_token, "conversations.replies", &form);
        match replies.await {
            Ok(replies) => Ok(that_one(&replies)),
            Err(SlackError::Api { code, .. })
                if ["thread_not_found", "message_not_found"].contains(&code.as_str()) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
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

    /// The messages of a thread, the oldest first (`conversations.replies`). Slack gives them in
    /// that order too, so all pages are read, of a long thread its first thousand messages. The
    /// rest is not waited for long: Slack gives some apps one page a minute.
    pub async fn conversations_replies(
        &self,
        auth_token: &str,
        channel: &str,
        thread_ts: &str,
    ) -> Result<Vec<Value>, SlackError> {
        const MOST_PAGES: usize = 5;
        const WAITED_FOR_THE_REST: Duration = Duration::from_secs(20);
        let first = self.thread_page(auth_token, channel, thread_ts, None);
        let (mut messages, mut cursor) = first.await?;
        let rest = async {
            for _ in 1..MOST_PAGES {
                let Some(next) = cursor.take() else {
                    break;
                };
                let page = self.thread_page(auth_token, channel, thread_ts, Some(next));
                let Ok((page, after)) = page.await else {
                    break;
                };
                // It can start with the first message of the thread again.
                let page = page.into_iter();
                messages.extend(page.filter(|message| message["ts"] != thread_ts));
                cursor = after;
            }
        };
        let read = tokio::time::timeout(WAITED_FOR_THE_REST, rest).await;
        if read.is_err() {
            tracing::debug!("Slack gave only the first messages of a thread in time.");
        }
        Ok(messages)
    }

    /// A page of a thread's messages, and where the next one begins.
    async fn thread_page(
        &self,
        auth_token: &str,
        channel: &str,
        thread_ts: &str,
        cursor: Option<String>,
    ) -> Result<(Vec<Value>, Option<String>), SlackError> {
        let mut form = vec![
            ("channel", channel.to_owned()),
            ("ts", thread_ts.to_owned()),
            ("limit", "200".to_owned()),
        ];
        form.extend(cursor.map(|cursor| ("cursor", cursor)));
        let read = self.call_form(auth_token, "conversations.replies", &form);
        let page = read.await?;
        let messages = page.get("messages").and_then(Value::as_array).cloned();
        Ok((messages.unwrap_or_default(), read_next_cursor(&page)))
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

    /// Shows a window that is open with another `view` (`views.update`), as a form in the place
    /// of a question.
    pub async fn views_update(
        &self,
        auth_token: &str,
        view_id: &str,
        view: &Value,
    ) -> Result<Value, SlackError> {
        self.post_json_api(
            "views.update",
            auth_token,
            &json!({ "view_id": view_id, "view": view }),
        )
        .await
    }

    /// Publishes a Slack App Home tab via `views.publish`. With the `hash` of the view it takes
    /// the place of, Slack refuses it (`hash_conflict`) once another was published since.
    pub async fn views_publish(
        &self,
        auth_token: &str,
        user_id: &str,
        view: &Value,
        hash: Option<&str>,
    ) -> Result<Value, SlackError> {
        let mut request = json!({ "user_id": user_id, "view": view });
        if let Some(hash) = hash {
            request["hash"] = json!(hash);
        }
        self.post_json_api("views.publish", auth_token, &request)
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
        let user = self.user_of(auth_token, user_id).await?;
        Ok(first_text(&user, &["/name"]))
    }

    /// What Slack tells others of member `user_id`, via `users.info`
    /// (`SlackUtil.getUserProfile`).
    pub async fn users_info(
        &self,
        auth_token: &str,
        user_id: &str,
    ) -> Result<SlackUserProfile, SlackError> {
        let user = self.user_of(auth_token, user_id).await?;
        let names = [
            "/profile/display_name",
            "/profile/real_name",
            "/real_name",
            "/name",
        ];
        Ok(SlackUserProfile {
            display_name: first_text(&user, &names),
            email: first_text(&user, &["/profile/email"]),
        })
    }

    async fn user_of(&self, auth_token: &str, user_id: &str) -> Result<Value, SlackError> {
        let url = format!("{}/users.info", self.api_base_url.trim_end_matches('/'));
        let form = vec![("user", user_id.trim().to_owned())];
        match self.post_form_api(&url, auth_token, &form).await {
            Ok(mut body) => Ok(body["user"].take()),
            Err(code) => Err(SlackError::Api {
                code: code.clone(),
                message: code,
            }),
        }
    }

    /// Posts an ephemeral message visible only to `user` in `channel`, in the thread `thread_ts`
    /// when there is one.
    pub async fn chat_post_ephemeral(
        &self,
        auth_token: &str,
        channel: &str,
        user: &str,
        text: &str,
        blocks: Option<&[Value]>,
        thread_ts: Option<&str>,
    ) -> Result<Value, SlackError> {
        let mut payload = Map::new();
        payload.insert("channel".to_owned(), json!(channel));
        payload.insert("user".to_owned(), json!(user));
        payload.insert("text".to_owned(), json!(escape_slack_text(text)));
        if let Some(b) = blocks {
            payload.insert("blocks".to_owned(), json!(b));
        }
        if let Some(ts) = thread_ts {
            payload.insert("thread_ts".to_owned(), json!(ts));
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
            .tries(WayOut::ChatPost)
            .response(|| self.client.post(response_url).json(payload))
            .await
            .map_err(|e| SlackError::Transport(not_reached("Slack", e)))?;
        if !resp.status().is_success() {
            return Err(SlackError::Api {
                code: format!("HTTP {}", resp.status().as_u16()),
                message: resp.text().await.unwrap_or_default(),
            });
        }
        // An address Slack takes no longer is told in the body of a 200.
        let body: Value = resp.json().await.unwrap_or_default();
        if body.get("ok") == Some(&Value::Bool(false)) {
            let code = first_text(&body, &["/error"]).unwrap_or_default();
            return Err(SlackError::Api {
                message: code.clone(),
                code,
            });
        }
        Ok(())
    }
}

/// The first of `pointers` that is a text and not blank, trimmed.
fn first_text(json: &Value, pointers: &[&str]) -> Option<String> {
    pointers
        .iter()
        .filter_map(|pointer| json.pointer(pointer)?.as_str())
        .map(str::trim)
        .find(|text| !text.is_empty())
        .map(str::to_owned)
}

#[cfg(test)]
mod slack_client_unit_tests {
    use super::*;
    use axum::extract::Path;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::{Json, Router};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn slack_client_edge_cases_thread_fallback_errors_and_response_url(
    ) -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(sanitize_slack_channel_name("!!!"), "oneuptime-channel");
        let msg = slack_channel_message(&json!({
            "ts": "1700.1",
            "user": "U1",
            "text": "",
            "attachments": [{ "text": "att text", "fallback": "att fb" }]
        }));
        assert!(msg.is_some_and(|m| m.text.contains("att text")));

        let mode = Arc::new(AtomicUsize::new(0));
        let app = Router::new()
            .route(
                "/api/{method}",
                any({
                    let mode = Arc::clone(&mode);
                    move |Path(method): Path<String>, body: String| {
                        let mode = Arc::clone(&mode);
                        async move {
                            let m = mode.load(Ordering::SeqCst);
                            match method.as_str() {
                                "auth.test" => (
                                    StatusCode::OK,
                                    Json(json!({ "ok": true, "team_id": "T1" })),
                                ),
                                "chat.postMessage" => {
                                    if body.contains("thread_ts") && m == 0 {
                                        (
                                            StatusCode::OK,
                                            Json(json!({ "ok": false, "error": "thread_not_found" })),
                                        )
                                    } else {
                                        (
                                            StatusCode::OK,
                                            Json(json!({ "ok": true, "ts": "1700.1", "channel": "C1" })),
                                        )
                                    }
                                }
                                "conversations.invite" => (
                                    StatusCode::OK,
                                    Json(json!({ "ok": false, "error": "cant_invite_self" })),
                                ),
                                "conversations.history"
                                | "conversations.replies"
                                | "conversations.setTopic"
                                | "conversations.archive"
                                | "users.info"
                                | "users.lookupByEmail" => (
                                    StatusCode::OK,
                                    Json(json!({ "ok": false, "error": "channel_not_found" })),
                                ),
                                _ => (StatusCode::OK, Json(json!({ "ok": true }))),
                            }
                        }
                    }
                }),
            )
            .route(
                "/resp-fail",
                any(|| async { (StatusCode::BAD_GATEWAY, "upstream err") }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let mut client = SlackClient::new(format!("{base}/api"), false);
        client.retry_base_delay = Duration::ZERO;
        assert_eq!(client.auth_test("xoxb").await?["team_id"], "T1");

        // chat_post with is_broadcast: true and thread_not_found retry via chat_post_thread_text
        let built = build_slack_blocks(
            &[SlackBlockInput::Markdown("hi".to_owned())],
            &HashMap::new(),
            false,
        );
        let posted = client
            .chat_post(
                "xoxb",
                "C1",
                "hi",
                &built,
                Some(SlackReply {
                    ts: "1700.0",
                    is_broadcast: true,
                }),
            )
            .await?;
        assert_eq!(posted.ts, "1700.1");
        let thread_posted = client
            .chat_post_thread_text("xoxb", "C1", "1700.0", "reply")
            .await?;
        assert_eq!(thread_posted, "1700.1");

        // conversations_invite empty & error returning all users in failed
        assert!(client
            .conversations_invite("xoxb", "C1", &[])
            .await?
            .is_empty());
        let failed = client
            .conversations_invite("xoxb", "C1", &["U1".to_owned(), "U2".to_owned()])
            .await?;
        assert_eq!(failed, vec!["U1", "U2"]);

        // Error paths on channel_messages (with oldest), conversations_replies, message_at,
        // conversations_history_raw, set_topic, archive, users_info_name, users_lookup_by_email
        assert!(client
            .channel_messages("xoxb", "C1", 5, Some(chrono::Utc::now()))
            .await
            .is_err());
        assert!(client.message_at("xoxb", "C1", "1700.0").await.is_err());
        assert!(client
            .conversations_replies("xoxb", "C1", "1700.0")
            .await
            .is_err());
        assert!(client
            .conversations_history_raw("xoxb", "C1", 5)
            .await
            .is_err());
        assert!(client
            .conversations_set_topic("xoxb", "C1", "topic")
            .await
            .is_err());
        assert!(client.conversations_archive("xoxb", "C1").await.is_err());
        assert!(client.users_info_name("xoxb", "U1").await.is_err());
        assert!(client
            .users_lookup_by_email("xoxb", "a@b.test")
            .await
            .is_err());

        // post_response_url: invalid URL, non-slack host (when enforce=true), HTTP 502, transport error
        let strict = SlackClient::new("https://slack.com/api", true);
        assert!(strict
            .post_response_url("not a url", &json!({ "text": "x" }))
            .await
            .is_err());
        assert!(strict
            .post_response_url("https://evil.example/hook", &json!({ "text": "x" }))
            .await
            .is_err());
        assert!(client
            .post_response_url(&format!("{base}/resp-fail"), &json!({ "text": "x" }))
            .await
            .is_err());
        assert!(client
            .post_response_url("http://127.0.0.1:1/hook", &json!({ "text": "x" }))
            .await
            .is_err());

        srv.abort();
        Ok(())
    }
}
