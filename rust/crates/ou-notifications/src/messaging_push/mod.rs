//! Telegram, WhatsApp Cloud API (`v23.0`), Discord, Expo Push (+ Relay +
//! Receipts), Web Push (strict 5-host allowlist + VAPID ES256), UnifiedPush
//! RFC 8291 + RFC 8188 `aes128gcm` encryption/decryption, and DNS-pinned
//! Outgoing Signed Webhooks.

use ou_runtime::job_places::WaitsOutside;

pub(super) use crate::rules::is_js_truthy;
pub(super) use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_128_GCM};
pub(super) use aws_lc_rs::agreement::{
    agree, agree_ephemeral, EphemeralPrivateKey, PrivateKey, UnparsedPublicKey, ECDH_P256,
};
pub(super) use aws_lc_rs::error::Unspecified;
pub(super) use aws_lc_rs::hmac;
pub(super) use aws_lc_rs::rand::{SecureRandom, SystemRandom};
pub(super) use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
pub(super) use base64::engine::general_purpose::URL_SAFE_NO_PAD;
pub(super) use base64::Engine as _;
pub(super) use chrono::{DateTime, Datelike, Days, NaiveDate, NaiveTime, Utc};
pub(super) use http::header::InvalidHeaderValue;
pub(super) use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
pub(super) use ou_cache::{CacheBackend, DistributedLock, LocalCacheBackend};
pub(super) use ou_delivery_ledger::reason::ReasonSource;
pub(super) use ou_http_kit::{
    pinned_client, sign_oneuptime_webhook, trusting_only, trusting_process_roots,
    verify_sha256_signature, SsrfPolicy,
};
pub(super) use ou_markdown::{
    fit_push_texts, fit_telegram_message, fit_text_to_length, fit_whatsapp_template_variables,
    utf16_len, MAX_DISCORD_MESSAGE_LENGTH, MAX_PUSH_TEXT_BYTES, TRUNCATED_TEXT_NOTE,
};
pub(super) use reqwest::{redirect, Client, RequestBuilder, Response};
pub(super) use serde::{Deserialize, Serialize};
pub(super) use serde_json::{json, Map, Value};
pub(super) use std::collections::{BTreeMap, HashMap};
pub(super) use std::net::IpAddr;
pub(super) use std::sync::Arc;
pub(super) use std::time::{Duration, Instant};
pub(super) use thiserror::Error;
pub(super) use url::{Host, Url};

mod push;
#[cfg(test)]
mod tests;
mod webhooks;

pub use push::*;
pub use webhooks::*;

// ============================================================================
// Constants & Errors
// ============================================================================

/// Meta WhatsApp Cloud API version.
pub const WHATSAPP_GRAPH_API_VERSION: &str = "v23.0";
/// How long a WhatsApp send counts as on its way once its log is written (Node
/// `App/FeatureSet/Notification/API/WhatsApp.ts` `SEND_ON_ITS_WAY_FOR_MS`, `5m`): the log
/// is written just before the message goes to Meta, and gets the message's id with Meta's
/// answer, a moment later. A send on its way longer than this is one that never finished.
pub const WHATSAPP_UNKNOWN_ID_SOFT_WINDOW_SECS: i64 = 5 * 60;
/// How recent a status of a message no log has the id of yet must be — by the time Meta
/// says it happened — for Meta to be asked to send it again (Node `API/WhatsApp.ts`
/// `STATUS_SENT_AGAIN_WITHIN_MS`, `10m`).
pub const WHATSAPP_UNKNOWN_ID_HARD_WINDOW_SECS: i64 = 10 * 60;
/// Expo push messages chunk size (`100`).
pub const EXPO_PUSH_CHUNK_SIZE: usize = 100;
/// Expo push receipt IDs polled per request (`300`).
pub const EXPO_RECEIPT_CHUNK_SIZE: usize = 300;
/// Strict 5-host WHATWG allowlist for browser Web Push services.
pub const ALLOWED_WEB_PUSH_HOSTS: [&str; 5] = [
    "push.services.mozilla.com",
    "fcm.googleapis.com",
    "android.googleapis.com",
    "notify.windows.com",
    "push.apple.com",
];

const WEBPUSH_INFO_PREFIX: &[u8] = b"WebPush: info\0";
const CEK_INFO: &[u8] = b"Content-Encoding: aes128gcm\0";
const NONCE_INFO: &[u8] = b"Content-Encoding: nonce\0";
const AES_128_GCM_RECORD_SIZE: u32 = 4096;
const SALT_LEN: usize = 16;
const AUTH_SECRET_LEN: usize = 16;
const UNCOMPRESSED_P256_PUB_LEN: usize = 65;
const AES_128_GCM_HEADER_LEN: usize = SALT_LEN + 4 + 1 + UNCOMPRESSED_P256_PUB_LEN; // 86

/// Errors returned by messaging, push, and webhook senders.
#[derive(Debug, Error)]
pub enum MessagingError {
    /// Invalid input, URL, subscription, or crypto key.
    #[error("invalid messaging input: {0}")]
    Validation(String),
    /// SSRF policy blocked the outbound destination.
    #[error("outbound target blocked by SSRF policy: {0}")]
    SsrfBlocked(String),
    /// Provider API returned an error response.
    #[error("{provider} returned HTTP {status_code}: {message}")]
    Provider {
        /// Provider display name.
        provider: String,
        /// HTTP status code.
        status_code: u16,
        /// Scrubbed error detail.
        message: String,
    },
    /// Cryptographic encryption/decryption/signing failure.
    #[error("crypto error: {0}")]
    Crypto(String),
    /// Whoever was to take it was not reached: nothing went out.
    #[error("messaging transport error: {0}")]
    NotReached(String),
    /// A request went out and got no answer, or not a whole one: it may have been taken.
    #[error("messaging transport error: {0}")]
    Transport(String),
}

/// Why a WhatsApp message failed, as OneUptime Health > Delivery counts it: Meta's error code
/// from its answer (`NotificationDeliveryReason.of(Meta, ...)`), else the HTTP status Meta
/// answered. `None` when it says neither.
pub fn whatsapp_failure_reason(error: &MessagingError) -> Option<String> {
    let MessagingError::Provider {
        status_code,
        message,
        ..
    } = error
    else {
        return None;
    };
    serde_json::from_str::<Value>(message)
        .ok()
        .and_then(|answer| answer.pointer("/error/code").and_then(Value::as_i64))
        .and_then(|code| ou_delivery_ledger::reason::of_number(ReasonSource::Meta, code))
        .or_else(|| ou_delivery_ledger::reason::of_http_status(*status_code))
}

/// Why a Telegram message failed, as OneUptime Health > Delivery counts it: the HTTP status
/// Telegram's Bot API answered (`NotificationDeliveryReason.of(Telegram, ...)`).
pub fn telegram_failure_reason(error: &MessagingError) -> Option<String> {
    match error {
        MessagingError::Provider { status_code, .. } => {
            ou_delivery_ledger::reason::of(ReasonSource::Telegram, &status_code.to_string())
        }
        _ => None,
    }
}

/// A request's transport failure.
fn transport_error(error: reqwest::Error) -> MessagingError {
    unanswered(&error, error.to_string())
}

/// What a request that failed with `error` is told as, in these `words`.
fn unanswered(error: &reqwest::Error, words: String) -> MessagingError {
    if error.is_connect() {
        MessagingError::NotReached(words)
    } else {
        MessagingError::Transport(words)
    }
}

/// A failure of the ECDH, HKDF, AES-128-GCM or RNG primitives behind RFC 8291.
fn crypto_error(_: Unspecified) -> MessagingError {
    MessagingError::Crypto("RFC 8291 cryptographic operation failed".to_owned())
}

/// A header value that HTTP cannot carry (a line break, say).
fn invalid_header_value(error: InvalidHeaderValue) -> MessagingError {
    MessagingError::Validation(format!("header value cannot be sent: {error}"))
}

/// An HTTP client that never follows redirects, whose requests give up after `timeout`.
pub(crate) fn non_redirecting_client(timeout: Duration) -> Client {
    trusting_process_roots(Client::builder())
        .redirect(redirect::Policy::none())
        .timeout(timeout)
        .build()
        .unwrap_or_default()
}

/// When a request that never reached its destination is sent again
/// (Node `Common/Server/Utils/Notification/NeverReachedRequest.ts`, #12947):
/// its name did not resolve or its connection was refused, so nothing of it was
/// sent. It is sent again at most twice, a second and then two after the try
/// before, while that is inside the budget of its first try. A timeout, a reset
/// or a hang-up may come after the destination took the message, and is never
/// sent again — so no message goes out twice.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NeverReachedRetry {
    /// Waits before the first and the second re-send (`[1s, 2s]`).
    pub delays: [Duration; 2],
    /// How long after its first try a request may still be sent again (`10s`).
    pub budget: Duration,
}

impl Default for NeverReachedRetry {
    fn default() -> Self {
        Self {
            delays: [Duration::from_secs(1), Duration::from_secs(2)],
            budget: Duration::from_secs(10),
        }
    }
}

impl NeverReachedRetry {
    /// The wait before sending again a request that failed with `error` after
    /// `retries` re-sends, or `None` when it is not sent again.
    pub(crate) fn wait_after(
        &self,
        error: &reqwest::Error,
        retries: usize,
        first_tried_at: Instant,
    ) -> Option<Duration> {
        let wait = *self.delays.get(retries)?;
        (error.is_connect() && first_tried_at.elapsed() + wait <= self.budget).then_some(wait)
    }

    /// Sends the request `request` builds, building it again for every re-send.
    pub(crate) async fn send(
        &self,
        request: &(dyn Fn() -> RequestBuilder + Sync),
    ) -> Result<Response, reqwest::Error> {
        let first_tried_at = Instant::now();
        let mut retries = 0;
        loop {
            let error = match request().send().outside().await {
                Ok(response) => return Ok(response),
                Err(error) => error,
            };
            let Some(wait) = self.wait_after(&error, retries, first_tried_at) else {
                return Err(error);
            };
            retries += 1;
            tokio::time::sleep(wait).await;
        }
    }
}

// ============================================================================
// 1. Telegram (`sendMessage`, secret token regex, bot token scrubbing)
// ============================================================================

/// Validates Telegram webhook secret token against `^[A-Za-z0-9_-]{32,100}$`.
pub fn is_valid_telegram_secret_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    (32..=100).contains(&bytes.len())
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Scrubs a Telegram bot token (and `bot<token>` URL path forms) from logs and error text.
pub fn scrub_telegram_bot_token(text: &str, bot_token: &str) -> String {
    let trimmed = bot_token.trim();
    if trimmed.is_empty() {
        return text.to_owned();
    }
    text.replace(&format!("bot{trimmed}"), "bot[REDACTED]")
        .replace(trimmed, "[REDACTED]")
}

/// A Telegram message as Node's `TelegramMessage` holds it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramMessage {
    /// The chat it goes to (`chat_id`).
    pub to: String,
    /// What it says.
    pub body: String,
    /// `HTML` or `MarkdownV2`, when its text is marked up.
    #[serde(default)]
    pub parse_mode: Option<String>,
    /// Whether Telegram leaves out the preview of a link in it; Telegram's own
    /// choice when not given. Node's pages and tests send `true`.
    #[serde(default)]
    pub disable_web_page_preview: Option<bool>,
}

/// Thin async Telegram Bot API client.
#[derive(Debug, Clone)]
pub struct TelegramClient {
    /// API base URL (`https://api.telegram.org` or local mock server URL).
    pub base_url: String,
    /// When a message that never reached Telegram is sent again (Node `TelegramService.ts`).
    pub never_reached_retry: NeverReachedRetry,
    client: Client,
}

impl Default for TelegramClient {
    fn default() -> Self {
        Self::new("https://api.telegram.org")
    }
}

impl TelegramClient {
    /// Creates a non-redirecting Telegram client.
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            never_reached_retry: NeverReachedRetry::default(),
            client: non_redirecting_client(Duration::from_secs(20)),
        }
    }

    /// Sends a Telegram message fitted to `4,096` chars (HTML tag-closing or Markdown fallback),
    /// scrubbing `bot_token` from all errors. As Node's `TelegramService` reads Telegram's
    /// answer, a 2xx answer is a failure only when it says `"ok": false`: any other 2xx
    /// means Telegram took the message, which must then not be sent again.
    pub async fn send_message(
        &self,
        bot_token: &str,
        chat_id: &str,
        text: &str,
        parse_mode: Option<&str>,
    ) -> Result<i64, MessagingError> {
        let message = TelegramMessage {
            to: chat_id.to_owned(),
            body: text.to_owned(),
            parse_mode: parse_mode.map(str::to_owned),
            disable_web_page_preview: None,
        };
        self.send(bot_token, &message).await
    }

    /// Sends `message` as Node's `TelegramService` sends it (`sendMessage` with
    /// `chat_id`, the fitted `text`, its `parse_mode` and, when given,
    /// `disable_web_page_preview`), answering the id Telegram gave it.
    pub async fn send(
        &self,
        bot_token: &str,
        message: &TelegramMessage,
    ) -> Result<i64, MessagingError> {
        let (chat_id, parse_mode) = (message.to.as_str(), message.parse_mode.as_deref());
        let fitted = fit_telegram_message(&message.body, parse_mode);
        let url = format!(
            "{}/bot{}/sendMessage",
            self.base_url.trim_end_matches('/'),
            bot_token.trim()
        );
        let mut payload = Map::new();
        payload.insert("chat_id".to_owned(), Value::from(chat_id));
        payload.insert("text".to_owned(), Value::from(fitted.text));
        if let Some(pm) = fitted.parse_mode {
            payload.insert("parse_mode".to_owned(), Value::from(pm));
        }
        if let Some(disable) = message.disable_web_page_preview {
            payload.insert("disable_web_page_preview".to_owned(), Value::from(disable));
        }

        let resp = self
            .never_reached_retry
            .send(&|| self.client.post(&url).json(&payload))
            .await
            .map_err(|e| unanswered(&e, scrub_telegram_bot_token(&e.to_string(), bot_token)))?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&scrub_telegram_bot_token(&body_text, bot_token))
            .unwrap_or(Value::Null);
        let description = parsed.get("description").and_then(Value::as_str);
        if !status.is_success() {
            return Err(telegram_error(
                status,
                description.unwrap_or("Failed to send Telegram message."),
            ));
        }
        if parsed.get("ok") == Some(&Value::Bool(false)) {
            return Err(telegram_error(
                status,
                description.unwrap_or("Telegram API Error."),
            ));
        }
        Ok(parsed
            .pointer("/result/message_id")
            .and_then(Value::as_i64)
            .unwrap_or(0))
    }

    /// Posts `body` to the Bot API's `method` as JSON, waiting `timeout` at most, and
    /// answers Telegram's status and JSON answer (`Null` for one that is not JSON). The
    /// bot's token is scrubbed from every error: the request's address holds it.
    pub async fn call_bot_api(
        &self,
        bot_token: &str,
        method: &str,
        body: &Value,
        timeout: Duration,
    ) -> Result<(StatusCode, Value), MessagingError> {
        let url = format!(
            "{}/bot{}/{method}",
            self.base_url.trim_end_matches('/'),
            bot_token.trim()
        );
        let resp = self
            .client
            .post(&url)
            .timeout(timeout)
            .json(body)
            .send()
            .outside()
            .await
            .map_err(|e| {
                MessagingError::Transport(scrub_telegram_bot_token(
                    &e.without_url().to_string(),
                    bot_token,
                ))
            })?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let parsed = serde_json::from_str(&scrub_telegram_bot_token(&text, bot_token))
            .unwrap_or(Value::Null);
        Ok((status, parsed))
    }

    /// Calls Telegram's `getMe` to verify a bot token and return `(username, first_name)`.
    pub async fn verify_bot_token(
        &self,
        bot_token: &str,
    ) -> Result<TelegramBotIdentity, MessagingError> {
        let token = bot_token.trim();
        if token.is_empty() {
            return Err(MessagingError::Validation(
                "Telegram bot token is required.".to_owned(),
            ));
        }
        let url = format!("{}/bot{}/getMe", self.base_url.trim_end_matches('/'), token);
        let resp = self.client.get(&url).send().outside().await.map_err(|e| {
            MessagingError::Transport(scrub_telegram_bot_token(&e.to_string(), token))
        })?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&scrub_telegram_bot_token(&body_text, token))
            .unwrap_or(Value::Null);
        if !status.is_success() || parsed.get("ok") != Some(&Value::Bool(true)) {
            let desc = parsed
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("Failed to verify Telegram bot token.");
            return Err(telegram_error(status, desc));
        }
        let username = parsed
            .pointer("/result/username")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned();
        if username.is_empty() {
            return Err(MessagingError::Provider {
                provider: "Telegram".to_owned(),
                status_code: status.as_u16(),
                message: "Telegram bot has no username.".to_owned(),
            });
        }
        let first_name = parsed
            .pointer("/result/first_name")
            .and_then(Value::as_str)
            .unwrap_or(&username)
            .to_owned();
        Ok(TelegramBotIdentity {
            username,
            first_name,
        })
    }

    /// Registers a webhook URL and secret token with Telegram (`setWebhook`).
    pub async fn register_webhook(
        &self,
        bot_token: &str,
        webhook_url: &str,
        secret_token: &str,
    ) -> Result<(), MessagingError> {
        let token = bot_token.trim();
        let url = format!(
            "{}/bot{}/setWebhook",
            self.base_url.trim_end_matches('/'),
            token
        );
        let payload = json!({
            "url": webhook_url,
            "secret_token": secret_token,
            "allowed_updates": ["message"],
        });
        let resp = self
            .client
            .post(&url)
            .json(&payload)
            .send()
            .outside()
            .await
            .map_err(|e| {
                MessagingError::Transport(scrub_telegram_bot_token(&e.to_string(), token))
            })?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&scrub_telegram_bot_token(&body_text, token))
            .unwrap_or(Value::Null);
        if !status.is_success() || parsed.get("ok") != Some(&Value::Bool(true)) {
            let desc = parsed
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("Failed to register Telegram webhook.");
            return Err(telegram_error(status, desc));
        }
        Ok(())
    }

    /// Removes any registered webhook on the bot (`deleteWebhook`).
    pub async fn delete_webhook(&self, bot_token: &str) -> Result<(), MessagingError> {
        let token = bot_token.trim();
        let url = format!(
            "{}/bot{}/deleteWebhook",
            self.base_url.trim_end_matches('/'),
            token
        );
        let resp = self
            .client
            .post(&url)
            .json(&json!({}))
            .send()
            .outside()
            .await
            .map_err(|e| {
                MessagingError::Transport(scrub_telegram_bot_token(&e.to_string(), token))
            })?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&scrub_telegram_bot_token(&body_text, token))
            .unwrap_or(Value::Null);
        if !status.is_success() || parsed.get("ok") != Some(&Value::Bool(true)) {
            let desc = parsed
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("Failed to delete Telegram webhook.");
            return Err(telegram_error(status, desc));
        }
        Ok(())
    }

    /// Returns Telegram's current `getWebhookInfo` status for the bot.
    pub async fn get_webhook_info(
        &self,
        bot_token: &str,
    ) -> Result<TelegramWebhookInfo, MessagingError> {
        let token = bot_token.trim();
        let url = format!(
            "{}/bot{}/getWebhookInfo",
            self.base_url.trim_end_matches('/'),
            token
        );
        let resp = self.client.get(&url).send().outside().await.map_err(|e| {
            MessagingError::Transport(scrub_telegram_bot_token(&e.to_string(), token))
        })?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&scrub_telegram_bot_token(&body_text, token))
            .unwrap_or(Value::Null);
        if !status.is_success() || parsed.get("ok") != Some(&Value::Bool(true)) {
            let desc = parsed
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("Failed to fetch Telegram webhook info.");
            return Err(telegram_error(status, desc));
        }
        let result = parsed.get("result").cloned().unwrap_or(Value::Null);
        Ok(TelegramWebhookInfo {
            url: result
                .get("url")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned(),
            has_custom_certificate: result
                .get("has_custom_certificate")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            pending_update_count: result
                .get("pending_update_count")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            last_error_date: result.get("last_error_date").and_then(Value::as_i64),
            last_error_message: result
                .get("last_error_message")
                .and_then(Value::as_str)
                .map(str::to_owned),
        })
    }
}

/// Verified Telegram bot identity returned by `getMe`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramBotIdentity {
    /// Bot username (without `@`).
    pub username: String,
    /// Bot display first name.
    pub first_name: String,
}

/// Telegram `getWebhookInfo` response matching Node's `TelegramWebhookInfo`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramWebhookInfo {
    /// Registered webhook URL (empty when none is registered).
    pub url: String,
    /// Whether a custom certificate was uploaded.
    pub has_custom_certificate: bool,
    /// Number of updates awaiting delivery.
    pub pending_update_count: u64,
    /// Unix timestamp of the most recent delivery error, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error_date: Option<i64>,
    /// Message for the most recent delivery error, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_error_message: Option<String>,
}

/// Telegram's refusal of a message, in its own (token-scrubbed) words.
fn telegram_error(status: StatusCode, description: &str) -> MessagingError {
    MessagingError::Provider {
        provider: "Telegram".to_owned(),
        status_code: status.as_u16(),
        message: description.to_owned(),
    }
}

// ============================================================================
// 2. WhatsApp Cloud API (`v23.0`, X-Hub-Signature-256, Monotonic CAS, 5m/10m 503)
// ============================================================================

/// Delivery status states reported by Meta WhatsApp webhooks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WhatsAppDeliveryStatus {
    /// Accepted by Meta for delivery.
    Sent,
    /// Delivered to recipient device.
    Delivered,
    /// Read by recipient.
    Read,
    /// Terminal delivery failure.
    Failed,
}

/// Monotonic CAS transition check for WhatsApp delivery statuses:
/// `None -> any`, `Sent -> Delivered | Read | Failed`, `Delivered -> Read` (never downgrades,
/// and `Read` / `Failed` are terminal!).
pub const fn can_transition_whatsapp_status(
    current: Option<WhatsAppDeliveryStatus>,
    next: WhatsAppDeliveryStatus,
) -> bool {
    matches!(
        (current, next),
        (None, _)
            | (
                Some(WhatsAppDeliveryStatus::Sent),
                WhatsAppDeliveryStatus::Delivered
                    | WhatsAppDeliveryStatus::Read
                    | WhatsAppDeliveryStatus::Failed,
            )
            | (
                Some(WhatsAppDeliveryStatus::Delivered),
                WhatsAppDeliveryStatus::Read
            )
    )
}

/// Whether a WhatsApp message is being handed to Meta, as Node's `isSendOnItsWay`
/// (`App/FeatureSet/Notification/API/WhatsApp.ts`) finds it: one went to Meta less than
/// [`WHATSAPP_UNKNOWN_ID_SOFT_WINDOW_SECS`] ago and Meta's answer — with the message's
/// id, which its statuses name — is not in yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WhatsAppSending {
    /// A message is on its way to Meta.
    OnItsWay,
    /// No message is on its way to Meta.
    NoneOnItsWay,
}

/// The answer to a status of a message no log has the id of yet, as Node's
/// `API/WhatsApp.ts` gives it: `503`, which has Meta send the status again, only when
/// the status happened at most [`WHATSAPP_UNKNOWN_ID_HARD_WINDOW_SECS`] ago
/// (`isRecentStatus`; a time ahead of the clock, a negative age, is recent) while a
/// message is on its way to Meta (`isSendOnItsWay`), whose id may be the one the status
/// names; else `200`, and a status of a message no log will ever have — one another app
/// on the business account sent, say — is not asked for again.
pub const fn whatsapp_unknown_id_http_status(
    event_age_secs: i64,
    sending: WhatsAppSending,
) -> StatusCode {
    if matches!(sending, WhatsAppSending::OnItsWay)
        && event_age_secs <= WHATSAPP_UNKNOWN_ID_HARD_WINDOW_SECS
    {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    }
}

/// The key the WhatsApp sends on their way are kept under, after the cache's prefix.
pub const WHATSAPP_SENDS_ON_THEIR_WAY_KEY: &str = "whatsapp:sends-on-their-way";

/// How long a send waits at most for the lock on the sends on their way; past it, it
/// writes without the lock rather than hold up the message.
const WHATSAPP_SENDS_LOCK_TRIES: usize = 50;
const WHATSAPP_SENDS_LOCK_WAIT: Duration = Duration::from_millis(20);
const WHATSAPP_SENDS_LOCK_TTL: Duration = Duration::from_secs(5);

/// The WhatsApp messages handed to Meta whose answer is not in yet, each by when it was
/// handed over: what Node's `isSendOnItsWay` finds as WhatsApp logs written `Queued`,
/// with no message id yet, created less than `SEND_ON_ITS_WAY_FOR_MS` (five minutes)
/// ago. Node reads its logs, which every replica shares; these are kept in the cache
/// every replica shares (Valkey), as one map of each send to the millisecond it
/// started, each counted for those five minutes and the map gone five minutes after
/// its last change, so a send that never finished stops counting as Node's does.
pub struct WhatsAppSendsOnTheirWay {
    cache: Arc<dyn CacheBackend>,
    lock: Arc<dyn DistributedLock>,
    key: String,
}

impl std::fmt::Debug for WhatsAppSendsOnTheirWay {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WhatsAppSendsOnTheirWay")
            .field("key", &self.key)
            .finish()
    }
}

/// Kept in this process alone: for one replica, and for tests.
impl Default for WhatsAppSendsOnTheirWay {
    fn default() -> Self {
        let local = Arc::new(LocalCacheBackend::new(1_000));
        Self::new(Arc::clone(&local) as Arc<dyn CacheBackend>, local, "")
    }
}

impl WhatsAppSendsOnTheirWay {
    /// Sends on their way kept in `cache`, changed under `lock`, under
    /// `{key_prefix}`[`WHATSAPP_SENDS_ON_THEIR_WAY_KEY`].
    pub fn new(
        cache: Arc<dyn CacheBackend>,
        lock: Arc<dyn DistributedLock>,
        key_prefix: &str,
    ) -> Self {
        Self {
            cache,
            lock,
            key: format!("{key_prefix}{WHATSAPP_SENDS_ON_THEIR_WAY_KEY}"),
        }
    }

    /// Counts a message as on its way, until [`Self::finish`] is given what this returns:
    /// once Meta's answer is in and the message's id, if it got one, is written.
    pub async fn start(&self) -> WhatsAppSendOnItsWay {
        let send = WhatsAppSendOnItsWay {
            id: uuid::Uuid::new_v4().to_string(),
        };
        let started_ms = Utc::now().timestamp_millis();
        self.change(|sends| {
            sends.insert(send.id.clone(), json!(started_ms));
        })
        .await;
        send
    }

    /// The message `send` is no longer on its way.
    pub async fn finish(&self, send: WhatsAppSendOnItsWay) {
        self.change(|sends| {
            sends.remove(&send.id);
        })
        .await;
    }

    /// Whether, at `now_ms` (milliseconds since the epoch), a message handed to Meta less
    /// than [`WHATSAPP_UNKNOWN_ID_SOFT_WINDOW_SECS`] before is still on its way. When the
    /// cache cannot be read, one may be: the status is asked for again.
    pub async fn at(&self, now_ms: i64) -> WhatsAppSending {
        let Ok(stored) = self.cache.get(&self.key).await else {
            return WhatsAppSending::OnItsWay;
        };
        if Self::read(stored)
            .values()
            .filter_map(Value::as_i64)
            .any(|started_ms| Self::is_within_window(started_ms, now_ms))
        {
            WhatsAppSending::OnItsWay
        } else {
            WhatsAppSending::NoneOnItsWay
        }
    }

    fn is_within_window(started_ms: i64, now_ms: i64) -> bool {
        now_ms.saturating_sub(started_ms) < WHATSAPP_UNKNOWN_ID_SOFT_WINDOW_SECS * 1000
    }

    /// The sends a stored map holds; none for a map that is not there or not one.
    fn read(stored: Option<String>) -> Map<String, Value> {
        serde_json::from_str(&stored.unwrap_or_default()).unwrap_or_default()
    }

    /// Changes the map under the lock, leaving out the sends whose five minutes are
    /// over. A cache that fails leaves the map as it was: the send still goes out.
    async fn change(&self, change: impl FnOnce(&mut Map<String, Value>)) {
        let lock_key = format!("{}:lock", self.key);
        let mut lease = None;
        for _ in 0..WHATSAPP_SENDS_LOCK_TRIES {
            lease = self
                .lock
                .acquire(&lock_key, WHATSAPP_SENDS_LOCK_TTL)
                .await
                .ok()
                .flatten();
            if lease.is_some() {
                break;
            }
            tokio::time::sleep(WHATSAPP_SENDS_LOCK_WAIT).await;
        }
        let now_ms = Utc::now().timestamp_millis();
        let stored = self.cache.get(&self.key).await.unwrap_or_default();
        let mut sends = Self::read(stored);
        sends.retain(|_, started| {
            started
                .as_i64()
                .is_some_and(|started_ms| Self::is_within_window(started_ms, now_ms))
        });
        change(&mut sends);
        let window = Duration::from_secs(WHATSAPP_UNKNOWN_ID_SOFT_WINDOW_SECS.unsigned_abs());
        let written = if sends.is_empty() {
            self.cache.delete(&self.key).await
        } else {
            let text = Value::Object(sends).to_string();
            self.cache.set(&self.key, text, window).await
        };
        let released = match lease {
            Some(lease) => self.lock.release(&lease).await.map(|_| ()),
            None => Ok(()),
        };
        if let Err(error) = written.and(released) {
            tracing::warn!("WhatsApp sends on their way could not be kept: {error}");
        }
    }
}

/// A WhatsApp message on its way to Meta, until given to
/// [`WhatsAppSendsOnTheirWay::finish`].
#[derive(Debug)]
pub struct WhatsAppSendOnItsWay {
    id: String,
}

/// Verifies Meta's `X-Hub-Signature-256: sha256=<hex>` header over raw request bytes.
pub fn verify_whatsapp_signature(
    app_secret: &str,
    raw_body: &[u8],
    signature_header: &str,
) -> bool {
    verify_sha256_signature(app_secret, raw_body, signature_header)
}

/// The templates Meta approved as authentication templates, whose copy-code button
/// is sent the code (Node `WhatsAppTemplates.ts` `AuthenticationTemplates`).
pub const WHATSAPP_AUTHENTICATION_TEMPLATES: [&str; 1] = ["oneuptime_verification_code"];

/// WhatsApp Cloud API `v23.0` client.
#[derive(Debug, Clone)]
pub struct WhatsAppClient {
    /// Graph API base URL (`https://graph.facebook.com` or mock server URL).
    pub base_url: String,
    /// When a message that never reached Meta is sent again (Node `WhatsAppService.ts`).
    pub never_reached_retry: NeverReachedRetry,
    pub(crate) client: Client,
}

impl Default for WhatsAppClient {
    fn default() -> Self {
        Self::new("https://graph.facebook.com")
    }
}

impl WhatsAppClient {
    /// Creates a non-redirecting WhatsApp Cloud API client.
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            never_reached_retry: NeverReachedRetry::default(),
            client: non_redirecting_client(Duration::from_secs(20)),
        }
    }

    /// Sends a `v23.0` template message, automatically fitting non-link variables
    /// to `1,024` chars while keeping `http(s)://` links intact.
    ///
    /// The payload is Node's (`WhatsAppService.ts`): an `individual` recipient, the
    /// template's language (`en` when none is given), and a `body` component with one
    /// named (`parameter_name`) text parameter for each of `ordered_param_names` that
    /// has a variable — no `components` at all when none has. Node names every
    /// variable it is given, in JavaScript's order of an object's keys: those that
    /// are whole numbers first, from the smallest, then the rest as given. An
    /// authentication template ([`WHATSAPP_AUTHENTICATION_TEMPLATES`]) is sent its
    /// code (variable `1`, `otp` or `code`, the first that is not empty) once more
    /// for its copy-code button.
    #[allow(clippy::too_many_arguments)]
    pub async fn send_template_message(
        &self,
        access_token: &str,
        phone_number_id: &str,
        to: &str,
        template_name: &str,
        language_code: &str,
        template_text: &str,
        ordered_param_names: &[String],
        variables: &HashMap<String, String>,
    ) -> Result<String, MessagingError> {
        let fitted = fit_whatsapp_template_variables(template_text, variables);
        let parameters: Vec<Value> = ordered_param_names
            .iter()
            .filter_map(|name| {
                let text = fitted.get(name)?;
                Some(json!({ "type": "text", "parameter_name": name, "text": text }))
            })
            .collect();
        let language = if language_code.is_empty() {
            "en"
        } else {
            language_code
        };
        let mut template = Map::new();
        template.insert("name".to_owned(), Value::from(template_name));
        template.insert("language".to_owned(), json!({ "code": language }));
        let mut components: Vec<Value> = Vec::new();
        if !parameters.is_empty() {
            components.push(json!({ "type": "body", "parameters": parameters }));
        }
        let code = ["1", "otp", "code"]
            .iter()
            .find_map(|name| variables.get(*name).filter(|code| !code.is_empty()));
        if let Some(code) =
            code.filter(|_| WHATSAPP_AUTHENTICATION_TEMPLATES.contains(&template_name))
        {
            components.push(json!({
                "type": "button",
                "sub_type": "url",
                "index": 0,
                "parameters": [{ "type": "text", "text": code }]
            }));
        }
        if !components.is_empty() {
            template.insert("components".to_owned(), Value::Array(components));
        }

        let url = format!(
            "{}/{WHATSAPP_GRAPH_API_VERSION}/{}/messages",
            self.base_url.trim_end_matches('/'),
            phone_number_id.trim()
        );
        let payload = json!({
            "messaging_product": "whatsapp",
            "recipient_type": "individual",
            "to": to,
            "type": "template",
            "template": template,
        });

        let resp = self
            .never_reached_retry
            .send(&|| {
                self.client
                    .post(&url)
                    .bearer_auth(access_token)
                    .json(&payload)
            })
            .await
            .map_err(transport_error)?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
        if !status.is_success() {
            return Err(MessagingError::Provider {
                provider: "WhatsApp".to_owned(),
                status_code: status.as_u16(),
                message: text,
            });
        }
        Ok(parsed
            .pointer("/messages/0/id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned())
    }
}

#[cfg(test)]
mod telegram_client_error_unit_tests {
    use super::*;
    use axum::http::StatusCode;
    use axum::routing::any;
    use axum::{Json, Router};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn telegram_client_validation_api_refusal_missing_username_and_transport_scrubbing(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dead = TelegramClient::new("http://127.0.0.1:1");
        let secret_tok = "999999:SUPER_SECRET_BOT_TOKEN";

        // Empty bot token validation
        assert!(dead
            .verify_bot_token("   ")
            .await
            .is_err_and(|e| e.to_string().contains("required")));

        // Transport errors scrub bot token across all 4 admin methods + call_bot_api
        for res in [
            dead.verify_bot_token(secret_tok).await.map(|_| ()),
            dead.register_webhook(secret_tok, "https://app.test/wh", "sec-1234567890")
                .await,
            dead.delete_webhook(secret_tok).await,
            dead.get_webhook_info(secret_tok).await.map(|_| ()),
            dead.call_bot_api(secret_tok, "getUpdates", &json!({}), Duration::from_secs(1))
                .await
                .map(|_| ()),
        ] {
            assert!(
                res.is_err_and(|e| !e.to_string().contains(secret_tok)),
                "expected scrubbed transport error"
            );
        }

        // Mock Telegram server returning API errors and a bot without username
        let app = Router::new()
            .route(
                "/bot{tok}/getMe",
                any(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({ "ok": true, "result": { "id": 1, "first_name": "NoUser" } })),
                    )
                }),
            )
            .route(
                "/bot{tok}/setWebhook",
                any(|| async {
                    (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "ok": false, "description": "bad webhook" })),
                    )
                }),
            )
            .route(
                "/bot{tok}/deleteWebhook",
                any(|| async {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "ok": false, "description": "delete err" })),
                    )
                }),
            )
            .route(
                "/bot{tok}/getWebhookInfo",
                any(|| async {
                    (
                        StatusCode::UNAUTHORIZED,
                        Json(json!({ "ok": false, "description": "info unauthorized" })),
                    )
                }),
            );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = TelegramClient::new(&base);
        assert!(client
            .verify_bot_token(secret_tok)
            .await
            .is_err_and(|e| e.to_string().contains("no username")));
        assert!(client
            .register_webhook(secret_tok, "https://app.test/wh", "sec-1234567890")
            .await
            .is_err_and(|e| e.to_string().contains("bad webhook")));
        assert!(client
            .delete_webhook(secret_tok)
            .await
            .is_err_and(|e| e.to_string().contains("delete err")));
        assert!(client
            .get_webhook_info(secret_tok)
            .await
            .is_err_and(|e| e.to_string().contains("info unauthorized")));

        // Also test verify_bot_token non-200 status
        let fail_app = Router::new().fallback(any(|| async {
            (
                StatusCode::UNAUTHORIZED,
                Json(json!({ "ok": false, "description": "invalid token" })),
            )
        }));
        let fail_listener = TcpListener::bind("127.0.0.1:0").await?;
        let fail_base = format!("http://{}", fail_listener.local_addr()?);
        let fail_srv = tokio::spawn(async move {
            let _ = axum::serve(fail_listener, fail_app).await;
        });
        assert!(TelegramClient::new(&fail_base)
            .verify_bot_token(secret_tok)
            .await
            .is_err_and(|e| e.to_string().contains("invalid token")));

        srv.abort();
        fail_srv.abort();
        Ok(())
    }
}
