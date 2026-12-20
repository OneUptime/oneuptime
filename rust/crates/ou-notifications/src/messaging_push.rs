//! Telegram, WhatsApp Cloud API (`v23.0`), Discord, Expo Push (+ Relay +
//! Receipts), Web Push (strict 5-host allowlist + VAPID ES256), UnifiedPush
//! RFC 8291 + RFC 8188 `aes128gcm` encryption/decryption, and DNS-pinned
//! Outgoing Signed Webhooks.

use crate::rules::is_js_truthy;
use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_128_GCM};
use aws_lc_rs::agreement::{
    agree, agree_ephemeral, EphemeralPrivateKey, PrivateKey, UnparsedPublicKey, ECDH_P256,
};
use aws_lc_rs::error::Unspecified;
use aws_lc_rs::hmac;
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, Datelike, Days, NaiveDate, NaiveTime, Utc};
use http::header::InvalidHeaderValue;
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use ou_cache::{CacheBackend, DistributedLock, LocalCacheBackend};
use ou_delivery_ledger::reason::ReasonSource;
use ou_http_kit::{
    sign_oneuptime_webhook, trusting_only, trusting_process_roots, verify_sha256_signature,
    PinnedDnsResolver, SsrfPolicy,
};
use ou_markdown::{
    fit_push_texts, fit_telegram_message, fit_text_to_length, fit_whatsapp_template_variables,
    utf16_len, MAX_DISCORD_MESSAGE_LENGTH, MAX_PUSH_TEXT_BYTES, TRUNCATED_TEXT_NOTE,
};
use reqwest::{redirect, Client, RequestBuilder, Response};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use thiserror::Error;
use url::{Host, Url};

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
    /// Network or HTTP transport error.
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

/// A request's transport failure, as [`MessagingError::Transport`].
fn transport_error(error: reqwest::Error) -> MessagingError {
    MessagingError::Transport(error.to_string())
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
            let error = match request().send().await {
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
            .map_err(|e| {
                MessagingError::Transport(scrub_telegram_bot_token(&e.to_string(), bot_token))
            })?;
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
        let resp = self.client.get(&url).send().await.map_err(|e| {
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
        let resp = self.client.get(&url).send().await.map_err(|e| {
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

// ============================================================================
// 3. Discord (Pinned `discord.com` / `discordapp.com`, 2,000-char fit)
// ============================================================================

/// Validates that `raw_url` is strictly a Discord webhook URL on `discord.com`
/// or `discordapp.com` (`https://.../api/webhooks/...`, no credentials/port).
pub fn is_valid_discord_webhook_url(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return false;
    };
    if parsed.scheme() != "https"
        || parsed.port().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return false;
    }
    // An `https` URL always names a host.
    let lower = parsed.host_str().unwrap_or_default().to_ascii_lowercase();
    let host_ok = matches!(
        lower.as_str(),
        "discord.com"
            | "discordapp.com"
            | "ptb.discord.com"
            | "canary.discord.com"
            | "ptb.discordapp.com"
            | "canary.discordapp.com"
    );
    host_ok && parsed.path().starts_with("/api/webhooks/")
}

/// Sends a Discord incoming webhook message fitted to `MAX_DISCORD_MESSAGE_LENGTH` (`2,000`).
pub async fn send_discord_webhook(
    webhook_url: &str,
    content: &str,
    enforce_discord_host: bool,
) -> Result<(), MessagingError> {
    if enforce_discord_host && !is_valid_discord_webhook_url(webhook_url) {
        return Err(MessagingError::Validation(
            "Discord webhook URL must be https://discord.com/api/webhooks/... or https://discordapp.com/api/webhooks/...".to_owned(),
        ));
    }
    let fitted = fit_text_to_length(content, MAX_DISCORD_MESSAGE_LENGTH, TRUNCATED_TEXT_NOTE);
    let resp = non_redirecting_client(Duration::from_secs(15))
        .post(webhook_url)
        .json(&json!({ "content": fitted }))
        .send()
        .await
        .map_err(transport_error)?;
    if !resp.status().is_success() {
        let code = resp.status().as_u16();
        let body = resp.text().await.unwrap_or_default();
        return Err(MessagingError::Provider {
            provider: "Discord".to_owned(),
            status_code: code,
            message: body,
        });
    }
    Ok(())
}

// ============================================================================
// 4. Expo Push (+ Relay 410/422/200 + Receipts 300/req + Token Scrubbing)
// ============================================================================

/// Push notification interruption / DND bypass level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PushDeliveryLevel {
    /// Standard notification respecting Focus/DND.
    Standard,
    /// Critical alert bypassing iOS mute/Focus and Android DND channel.
    Critical,
}

/// The kind of device an Expo push goes to (Node `PushDeviceType`): Android reads
/// the channel a push names, iOS has none.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ExpoPlatform {
    /// An Android device (`android`).
    #[default]
    Android,
    /// An iPhone or iPad (`ios`).
    Ios,
}

/// The categories of push the On-Call app draws actions under, and so the only ones
/// a push names (Node `PushNotificationCategory.ts`): an on-call page's
/// Acknowledge and Escalate, an observer's page and a test page.
pub const PUSH_NOTIFICATION_CATEGORIES: [&str; 3] =
    ["ON_CALL_PAGE", "ON_CALL_OBSERVER_PAGE", "ON_CALL_TEST_PAGE"];

/// Single push message addressed to one Expo token.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpoPushTarget {
    /// Expo push token (`ExponentPushToken[...]` or `ExpoPushToken[...]`).
    pub to: String,
    /// Notification title.
    pub title: String,
    /// Notification body text.
    pub body: String,
    /// Optional deep-link URL (preserved uncut during payload fitting).
    #[serde(default)]
    pub url: Option<String>,
    /// Critical vs Standard alert level.
    pub level: PushDeliveryLevel,
    /// The critical alarm sound the device chose (`default`, `klaxon`, `siren`,
    /// `digital`, `smoke_alarm`, `rising`); any other value is the system default.
    #[serde(default)]
    pub sound_name: Option<String>,
    /// Critical volume (`0.1..=1.0`, default `1.0`), sent in whole percent.
    #[serde(default)]
    pub volume: Option<f32>,
    /// The device's kind: an iPhone is sent no Android channel.
    #[serde(default)]
    pub platform: ExpoPlatform,
    /// The actions the app draws under the push (one of
    /// [`PUSH_NOTIFICATION_CATEGORIES`]); any other is left out.
    #[serde(default)]
    pub category_id: Option<String>,
    /// What the app is handed with the push (Node `PushNotificationMessage.data`):
    /// the record it is about and where it opens. `url` is added to it.
    #[serde(default)]
    pub data: BTreeMap<String, String>,
}

/// Ticket returned by Expo Push API or Push Relay for one device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpoPushTicket {
    /// `"ok"` or `"error"`.
    pub status: String,
    /// Ticket ID for subsequent receipt polling (present when `status == "ok"`).
    pub id: Option<String>,
    /// Error code (e.g. `DeviceNotRegistered`).
    pub error_code: Option<String>,
    /// Human-readable message.
    pub message: Option<String>,
}

/// Outcome of calling an Expo Push Relay endpoint (`200`, `410`, `422`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExpoRelayOutcome {
    /// HTTP 200 with per-device tickets.
    Tickets(Vec<ExpoPushTicket>),
    /// HTTP 410 Gone naming Expo's `DeviceNotRegistered` — device/relay registration must
    /// be deactivated.
    GoneDeactivate(String),
    /// HTTP 422 with Expo's refusal (its message, and its code when it names one) —
    /// payload/token rejected permanently.
    InvalidPayload(String),
}

/// Expo's code for a push token that is gone (Node `EXPO_DEVICE_NOT_REGISTERED`).
pub(crate) const EXPO_DEVICE_NOT_REGISTERED: &str = "DeviceNotRegistered";

/// Whether a relay's `410` says Expo refused the token as gone (Node
/// `PushNotificationService.isRelayDeviceNotRegisteredAnswer`): its body names
/// `DeviceNotRegistered` in `details.error`. A `410` from anything else in the way — a
/// proxy, a relay URL pointed somewhere else — says nothing about the token.
fn is_relay_device_not_registered(answer: &Value) -> bool {
    answer.pointer("/details/error").and_then(Value::as_str) == Some(EXPO_DEVICE_NOT_REGISTERED)
}

/// Whether a relay's `422` is Expo's refusal of the push (Node
/// `PushNotificationService.getRelayExpoRefusal`): Expo's `message`, and a `details`
/// object whose `error`, when it has one, is a code. A `422` from anything else in the
/// way says nothing about the push.
fn is_relay_expo_refusal(answer: &Value) -> bool {
    let Some(Value::Object(details)) = answer.get("details") else {
        return false;
    };
    answer.get("message").is_some_and(Value::is_string)
        && details
            .get("error")
            .is_none_or(|code| code.as_str().is_some_and(|code| !code.is_empty()))
}

/// Receipt status returned by Expo receipt polling (`300`/req).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExpoPushReceipt {
    /// Ticket ID.
    pub ticket_id: String,
    /// `"ok"` or `"error"`.
    pub status: String,
    /// Optional error code (e.g. `DeviceNotRegistered`).
    pub error_code: Option<String>,
}

/// What a push token is replaced with where people read about a send (Node
/// `PushNotificationService.withoutPushToken`).
pub(crate) const PUSH_TOKEN_MARKER: &str = "[push token]";

/// Where the `ExponentPushToken[...]` or `ExpoPushToken[...]` (any case) starting at
/// `start` ends, if one does. What is inside the brackets stops at an opening bracket as
/// well as at the closing one: a token never holds one.
fn bracketed_push_token_end(text: &[u8], start: usize) -> Option<usize> {
    let rest = &text[start..];
    let open = ["ExponentPushToken[", "ExpoPushToken["]
        .iter()
        .find(|prefix| {
            rest.get(..prefix.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
        })?
        .len();
    let close = rest[open..].iter().position(|b| matches!(b, b'[' | b']'))?;
    (rest[open + close] == b']').then_some(start + open + close + 1)
}

/// Where the bare UUID form of a push token (`8-4-4-4-12` letters and digits, standing
/// as a word of its own) starting at `start` ends, if one does.
fn uuid_push_token_end(text: &[u8], start: usize) -> Option<usize> {
    let is_word = |b: &u8| b.is_ascii_alphanumeric() || *b == b'_';
    if start > 0 && is_word(&text[start - 1]) {
        return None;
    }
    let end = start + 36;
    let shaped = text.get(start..end)?.iter().enumerate().all(|(at, b)| {
        if matches!(at, 8 | 13 | 18 | 23) {
            *b == b'-'
        } else {
            b.is_ascii_alphanumeric()
        }
    });
    (shaped && !text.get(end).is_some_and(is_word)).then_some(end)
}

/// Every Expo push token in `text` — either bracketed form, any case, and the bare UUID
/// form Expo also takes — replaced with `[push token]`, as Node's
/// `PushNotificationService.withoutAnyPushToken` replaces them, in time in line with
/// the text (#7291): a bracket left unclosed is no token, and stays as it is.
pub fn scrub_expo_push_tokens(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    let mut index = 0;
    while index < bytes.len() {
        match bracketed_push_token_end(bytes, index).or_else(|| uuid_push_token_end(bytes, index)) {
            Some(end) => {
                out.push_str(&text[copied..index]);
                out.push_str(PUSH_TOKEN_MARKER);
                copied = end;
                index = end;
            }
            None => index += 1,
        }
    }
    out.push_str(&text[copied..]);
    out
}

/// The critical alarm sounds the OneUptime app bundles (Node
/// `Common/Types/PushNotification/CriticalAlertSound.ts`): the sound's key, the file
/// an iOS push names, and the Android channel the app created with that sound — Android
/// plays a channel's sound and ignores the payload's. The first is the system default.
const CRITICAL_ALERT_SOUNDS: [(&str, &str, &str); 6] = [
    ("default", "default", "oncall_critical"),
    ("klaxon", "oneuptime_klaxon.wav", "oncall_critical_klaxon"),
    ("siren", "oneuptime_siren.wav", "oncall_critical_siren"),
    (
        "digital",
        "oneuptime_digital.wav",
        "oncall_critical_digital",
    ),
    (
        "smoke_alarm",
        "oneuptime_smoke_alarm.wav",
        "oncall_critical_smoke_alarm",
    ),
    ("rising", "oneuptime_rising.wav", "oncall_critical_rising"),
];

/// Whether a push's data value is an address it opens, which is never cut (Node
/// `PushNotificationService.ts` `isAddress`): `http(s)://`, `//` or `/`.
pub(crate) fn is_push_address(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || value.starts_with('/')
}

/// The Android channel every push that is not critical is sent on
/// (`AndroidNotificationChannel.High`).
const ANDROID_HIGH_CHANNEL: &str = "oncall_high";

/// The volume of a critical page as iOS takes it (Node `toCriticalAlertSoundVolume`):
/// in whole percent from 10 to 100, full when none is given; full volume is `1`, as
/// JavaScript writes it.
fn critical_alert_volume(volume: Option<f32>) -> Value {
    let percent = volume
        .filter(|v| v.is_finite())
        .map_or(100.0, |v| (f64::from(v) * 100.0).round().clamp(10.0, 100.0));
    if percent >= 100.0 {
        Value::from(1)
    } else {
        Value::from(percent / 100.0)
    }
}

/// Builds the Expo push JSON payload as Node's `PushNotificationService`
/// (`fitMessage`, `getExpoDeliveryOptions`, `buildExpoDataPayload` and
/// `sendExpoPushBatch`) does: a critical page plays its alarm sound at its volume,
/// breaks through Focus (`interruptionLevel: critical`) and goes on the Android
/// channel of that sound; any other push plays the default sound on the
/// `oncall_high` channel. An iPhone has no channels and is sent `default`. The push
/// names its category when it is one the app knows, and hands the app its data with
/// the address it opens as `url`.
pub fn build_expo_message_json(target: &ExpoPushTarget) -> Value {
    // Node `fitMessage`: the title, the body and the data's texts are held to
    // MAX_PUSH_TEXT_BYTES together, less what the rest of the data takes as JSON; an
    // address in the data is never cut.
    let text_keys: Vec<&String> = target
        .data
        .iter()
        .filter(|(_, value)| !is_push_address(value))
        .map(|(key, _)| key)
        .collect();
    let mut texts = vec![target.title.clone(), target.body.clone()];
    let mut other_data = Map::new();
    for (key, value) in &target.data {
        if text_keys.contains(&key) {
            texts.push(value.clone());
            other_data.insert(key.clone(), Value::from(""));
        } else {
            other_data.insert(key.clone(), Value::from(value.as_str()));
        }
    }
    let budget = MAX_PUSH_TEXT_BYTES.saturating_sub(Value::Object(other_data).to_string().len());
    let fitted = fit_push_texts(&texts, budget);
    let mut data = Map::new();
    for (key, value) in &target.data {
        let at = text_keys.iter().position(|k| *k == key);
        let value = at.and_then(|i| fitted.get(i + 2)).unwrap_or(value);
        data.insert(key.clone(), Value::from(value.as_str()));
    }
    if let Some(url) = target.url.as_deref().filter(|url| !url.is_empty()) {
        data.insert("url".to_owned(), Value::from(url));
    }
    let ios = target.platform == ExpoPlatform::Ios;
    let mut message = json!({
        "to": target.to,
        "title": fitted[0],
        "body": fitted[1],
        "data": data,
        "sound": "default",
        "priority": "high",
        "channelId": if ios { "default" } else { ANDROID_HIGH_CHANNEL },
    });
    if target.level == PushDeliveryLevel::Critical {
        let (_, ios_sound_name, android_channel_id) = CRITICAL_ALERT_SOUNDS
            .iter()
            .copied()
            .find(|(sound, _, _)| Some(*sound) == target.sound_name.as_deref())
            .unwrap_or(CRITICAL_ALERT_SOUNDS[0]);
        message["sound"] = json!({
            "critical": true,
            "name": ios_sound_name,
            "volume": critical_alert_volume(target.volume)
        });
        message["channelId"] = json!(if ios { "default" } else { android_channel_id });
        message["interruptionLevel"] = json!("critical");
    }
    if let Some(category) = target
        .category_id
        .as_deref()
        .filter(|c| PUSH_NOTIFICATION_CATEGORIES.contains(c))
    {
        message["categoryId"] = json!(category);
    }
    message
}

/// A transport failure talking to Expo, with every push token in it scrubbed.
fn expo_transport_error(error: reqwest::Error) -> MessagingError {
    MessagingError::Transport(scrub_expo_push_tokens(&error.to_string()))
}

/// Expo Push & Relay client (100-token send chunking, 300-ID receipt polling).
#[derive(Debug, Clone)]
pub struct ExpoPushClient {
    /// Send endpoint (`https://exp.host/--/api/v2/push/send` or relay/mock URL).
    pub send_url: String,
    /// Receipts endpoint (`https://exp.host/--/api/v2/push/getReceipts` or relay/mock URL).
    pub receipts_url: String,
    /// Optional Expo access token.
    pub access_token: Option<String>,
    client: Client,
}

impl ExpoPushClient {
    /// Creates an Expo Push client.
    pub fn new(
        send_url: impl Into<String>,
        receipts_url: impl Into<String>,
        access_token: Option<String>,
    ) -> Self {
        Self {
            send_url: send_url.into(),
            receipts_url: receipts_url.into(),
            access_token,
            client: non_redirecting_client(Duration::from_secs(20)),
        }
    }

    /// Sends push notifications in 100-token chunks, handling Relay `410` / `422` / `200`.
    pub async fn send_batch(
        &self,
        targets: &[ExpoPushTarget],
    ) -> Result<ExpoRelayOutcome, MessagingError> {
        let mut all_tickets = Vec::with_capacity(targets.len());
        for chunk in targets.chunks(EXPO_PUSH_CHUNK_SIZE) {
            let payload: Vec<Value> = chunk.iter().map(build_expo_message_json).collect();
            let mut req = self.client.post(&self.send_url).json(&payload);
            if let Some(tok) = &self.access_token {
                req = req.bearer_auth(tok);
            }
            let resp = req.send().await.map_err(expo_transport_error)?;
            let status = resp.status().as_u16();
            let body_text = resp.text().await.unwrap_or_default();
            let parsed: Value = serde_json::from_str(&body_text).unwrap_or(Value::Null);
            if !(200..300).contains(&status) {
                let message = scrub_expo_push_tokens(&body_text);
                if status == 410 && is_relay_device_not_registered(&parsed) {
                    return Ok(ExpoRelayOutcome::GoneDeactivate(message));
                }
                if status == 422 && is_relay_expo_refusal(&parsed) {
                    return Ok(ExpoRelayOutcome::InvalidPayload(message));
                }
                return Err(MessagingError::Provider {
                    provider: "ExpoPush".to_owned(),
                    status_code: status,
                    message,
                });
            }
            if let Some(arr) = parsed.get("data").and_then(Value::as_array) {
                for item in arr {
                    all_tickets.push(ExpoPushTicket {
                        status: item
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("error")
                            .to_owned(),
                        id: item.get("id").and_then(Value::as_str).map(str::to_owned),
                        error_code: item
                            .pointer("/details/error")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                        message: item
                            .get("message")
                            .and_then(Value::as_str)
                            .map(scrub_expo_push_tokens),
                    });
                }
            }
        }
        Ok(ExpoRelayOutcome::Tickets(all_tickets))
    }

    /// Polls Expo delivery receipts in chunks of `300` ticket IDs per request.
    pub async fn poll_receipts(
        &self,
        ticket_ids: &[String],
    ) -> Result<Vec<ExpoPushReceipt>, MessagingError> {
        let mut results = Vec::new();
        for chunk in ticket_ids.chunks(EXPO_RECEIPT_CHUNK_SIZE) {
            let mut req = self
                .client
                .post(&self.receipts_url)
                .json(&json!({ "ids": chunk }));
            if let Some(tok) = &self.access_token {
                req = req.bearer_auth(tok);
            }
            let resp = req.send().await.map_err(expo_transport_error)?;
            let status = resp.status();
            let text = resp.text().await.unwrap_or_default();
            if !status.is_success() {
                return Err(MessagingError::Provider {
                    provider: "ExpoReceipts".to_owned(),
                    status_code: status.as_u16(),
                    message: scrub_expo_push_tokens(&text),
                });
            }
            let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            if let Some(map) = parsed.get("data").and_then(Value::as_object) {
                for (tid, val) in map {
                    results.push(ExpoPushReceipt {
                        ticket_id: tid.clone(),
                        status: val
                            .get("status")
                            .and_then(Value::as_str)
                            .unwrap_or("error")
                            .to_owned(),
                        error_code: val
                            .pointer("/details/error")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    });
                }
            }
        }
        Ok(results)
    }

    /// Whether pushes are sent with an Expo access token (Node
    /// `PushNotificationService.hasExpoAccessToken`): what the push relay sends with.
    pub fn has_access_token(&self) -> bool {
        self.access_token
            .as_deref()
            .is_some_and(|token| !token.is_empty())
    }

    /// A request to Expo as `expo-server-sdk`'s `requestAsync` makes it: the access
    /// token as bearer, and Expo's `data` answered when Expo answers `200` with JSON
    /// naming no `errors`. Any other answer fails, with every push token in it scrubbed.
    async fn expo_api_request(
        &self,
        url: &str,
        provider: &str,
        body: &Value,
    ) -> Result<Value, MessagingError> {
        // The relay sends only with a token (`has_access_token`).
        let token = self.access_token.as_deref().unwrap_or_default();
        let response = self
            .client
            .post(url)
            .header(http::header::ACCEPT, "application/json")
            .bearer_auth(token)
            .json(body)
            .send()
            .await
            .map_err(expo_transport_error)?;
        let status = response.status().as_u16();
        let text = response.text().await.map_err(expo_transport_error)?;
        let refused = |message: String| MessagingError::Provider {
            provider: provider.to_owned(),
            status_code: status,
            message: scrub_expo_push_tokens(&message),
        };
        if status != 200 {
            return Err(refused(text));
        }
        let answer: Value = serde_json::from_str(&text).map_err(|_| refused(text.clone()))?;
        if answer.get("errors").is_some_and(is_js_truthy) {
            return Err(refused(answer["errors"].to_string()));
        }
        Ok(answer.get("data").cloned().unwrap_or(Value::Null))
    }

    /// Sends one push, as Node's push relay hands it to Expo
    /// (`PushNotificationService.sendRelayPushNotification`, `expo-server-sdk`'s
    /// `sendPushNotificationsAsync`), and answers Expo's ticket for it. Expo's `429` is
    /// asked again after each of `rate_limit_waits` in turn, as the SDK's
    /// `promise-retry` does (a second, then two); any answer but one ticket fails.
    pub async fn send_relay_push(
        &self,
        message: &Value,
        rate_limit_waits: &[Duration],
    ) -> Result<Value, MessagingError> {
        let payload = Value::Array(vec![message.clone()]);
        let mut retries = 0;
        let data = loop {
            let answer = self
                .expo_api_request(&self.send_url, "ExpoPush", &payload)
                .await;
            let wait = match &answer {
                Err(MessagingError::Provider {
                    status_code: 429, ..
                }) => rate_limit_waits.get(retries),
                _ => None,
            };
            let Some(wait) = wait else {
                break answer?;
            };
            retries += 1;
            tokio::time::sleep(*wait).await;
        };
        match data {
            Value::Array(mut tickets) if tickets.len() == 1 => Ok(tickets.remove(0)),
            other => Err(MessagingError::Provider {
                provider: "ExpoPush".to_owned(),
                status_code: 200,
                message: format!("Expected Expo to respond with 1 ticket but got {other}"),
            }),
        }
    }

    /// The receipts Expo holds for `receipt_ids`, by id, as `expo-server-sdk`'s
    /// `getPushNotificationReceiptsAsync` reads them: a receipt not ready yet is not
    /// among them, and an answer that is no map of them fails.
    pub async fn fetch_receipts(
        &self,
        receipt_ids: &[String],
    ) -> Result<Map<String, Value>, MessagingError> {
        match self
            .expo_api_request(
                &self.receipts_url,
                "ExpoReceipts",
                &json!({ "ids": receipt_ids }),
            )
            .await?
        {
            Value::Object(receipts) => Ok(receipts),
            other => Err(MessagingError::Provider {
                provider: "ExpoReceipts".to_owned(),
                status_code: 200,
                message: format!("Expected Expo to respond with a map from receipt IDs to receipts but received {other}"),
            }),
        }
    }
}

// ============================================================================
// 5. Web Push (Strict 5-Host WHATWG Allowlist + VAPID ES256 + 404/410 Unverify)
// ============================================================================

/// Validates a browser Web Push subscription endpoint strictly against the 5-host
/// WHATWG allowlist (`push.services.mozilla.com`, `fcm.googleapis.com`,
/// `android.googleapis.com`, `notify.windows.com`, `push.apple.com`), HTTPS only,
/// no embedded credentials, no custom port.
pub fn is_allowed_web_push_endpoint(raw_url: &str) -> bool {
    let Ok(parsed) = Url::parse(raw_url.trim()) else {
        return false;
    };
    if parsed.scheme() != "https"
        || parsed.port().is_some()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
    {
        return false;
    }
    // An `https` URL always names a host.
    let lower = parsed
        .host_str()
        .unwrap_or_default()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    ALLOWED_WEB_PUSH_HOSTS
        .iter()
        .any(|allowed| lower == *allowed || lower.ends_with(&format!(".{allowed}")))
}

/// Builds an RFC 8292 VAPID `Authorization: vapid t=<ES256_jwt>, k=<pub>` header
/// using an ECDSA P-256 PKCS#8 private key.
pub fn build_vapid_authorization(
    endpoint: &str,
    subject: &str,
    pkcs8_private_key_der: &[u8],
    now_secs: i64,
) -> Result<String, MessagingError> {
    let parsed = Url::parse(endpoint).map_err(|e| MessagingError::Validation(e.to_string()))?;
    let origin = parsed.origin().ascii_serialization();
    let key_pair =
        EcdsaKeyPair::from_pkcs8(&ECDSA_P256_SHA256_FIXED_SIGNING, pkcs8_private_key_der)
            .map_err(|e| MessagingError::Crypto(format!("invalid VAPID P-256 key: {e}")))?;

    let header = json!({ "typ": "JWT", "alg": "ES256" });
    let claims = json!({
        "aud": origin,
        "exp": now_secs + 12 * 3_600,
        "sub": subject,
    });
    let signing_input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string().as_bytes()),
        URL_SAFE_NO_PAD.encode(claims.to_string().as_bytes())
    );
    let rng = SystemRandom::new();
    let sig = key_pair
        .sign(&rng, signing_input.as_bytes())
        .map_err(crypto_error)?;
    let jwt = format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(sig.as_ref()));
    let pub_b64 = URL_SAFE_NO_PAD.encode(key_pair.public_key().as_ref());
    Ok(format!("vapid t={jwt}, k={pub_b64}"))
}

/// Delivery outcome for Web Push & UnifiedPush HTTP POSTs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PushEndpointOutcome {
    /// Endpoint accepted the notification (2xx).
    Delivered,
    /// Endpoint returned `404` or `410` — caller MUST unverify/remove the subscription!
    UnverifySubscription,
}

/// Sends an RFC 8291 encrypted Web Push notification with VAPID ES256 auth and
/// strict 5-host allowlist enforcement.
#[allow(clippy::too_many_arguments)]
pub async fn send_web_push(
    endpoint: &str,
    p256dh: &str,
    auth: &str,
    plaintext_payload: &[u8],
    vapid_subject: &str,
    vapid_pkcs8_der: &[u8],
    enforce_allowlist: bool,
) -> Result<PushEndpointOutcome, MessagingError> {
    if enforce_allowlist && !is_allowed_web_push_endpoint(endpoint) {
        return Err(MessagingError::Validation(format!(
            "Web Push endpoint '{endpoint}' is not on an allowed browser push service host"
        )));
    }
    let encrypted = encrypt_rfc8291_aes128gcm(plaintext_payload, p256dh, auth, None)?;
    let auth_header = build_vapid_authorization(
        endpoint,
        vapid_subject,
        vapid_pkcs8_der,
        chrono::Utc::now().timestamp(),
    )?;

    let resp = non_redirecting_client(Duration::from_secs(15))
        .post(endpoint)
        .header(http::header::AUTHORIZATION, auth_header)
        .header(http::header::CONTENT_ENCODING, "aes128gcm")
        .header(http::header::CONTENT_TYPE, "application/octet-stream")
        .header("ttl", "86400")
        .body(encrypted)
        .send()
        .await
        .map_err(transport_error)?;

    let code = resp.status().as_u16();
    if (200..300).contains(&code) {
        Ok(PushEndpointOutcome::Delivered)
    } else if code == 404 || code == 410 {
        Ok(PushEndpointOutcome::UnverifySubscription)
    } else {
        let body = resp.text().await.unwrap_or_default();
        Err(MessagingError::Provider {
            provider: "WebPush".to_owned(),
            status_code: code,
            message: body,
        })
    }
}

// ============================================================================
// 6. UnifiedPush RFC 8291 + RFC 8188 (`aes128gcm`) using `aws-lc-rs`
// ============================================================================

/// Validated UnifiedPush subscription JSON.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnifiedPushSubscription {
    /// Push distributor endpoint URL (`http` or `https`, no credentials).
    pub endpoint: String,
    /// Uncompressed 65-byte P-256 public key (base64url).
    pub p256dh: String,
    /// 16-byte authentication secret (base64url).
    pub auth: String,
    /// Optional distributor name.
    pub distributor: Option<String>,
}

/// Generated UnifiedPush device P-256 ECDH keypair + 16-byte auth secret.
#[derive(Debug)]
pub struct UnifiedPushDeviceKeys {
    /// Private ECDH key held by the user agent.
    private_key: PrivateKey,
    /// Uncompressed 65-byte P-256 public key (`0x04 || X || Y`).
    pub public_key: Vec<u8>,
    /// 16-byte random authentication secret.
    pub auth_secret: [u8; AUTH_SECRET_LEN],
    /// Base64url-encoded `p256dh`.
    pub p256dh: String,
    /// Base64url-encoded `auth`.
    pub auth: String,
}

impl UnifiedPushDeviceKeys {
    /// Generates a fresh P-256 ECDH keypair and 16-byte auth secret via `aws-lc-rs`.
    pub fn generate() -> Result<Self, MessagingError> {
        let private_key = PrivateKey::generate(&ECDH_P256).map_err(crypto_error)?;
        let public_key = private_key
            .compute_public_key()
            .map_err(crypto_error)?
            .as_ref()
            .to_vec();
        let mut auth_secret = [0u8; AUTH_SECRET_LEN];
        SystemRandom::new()
            .fill(&mut auth_secret)
            .map_err(crypto_error)?;
        let p256dh = URL_SAFE_NO_PAD.encode(&public_key);
        let auth = URL_SAFE_NO_PAD.encode(auth_secret);
        Ok(Self {
            private_key,
            public_key,
            auth_secret,
            p256dh,
            auth,
        })
    }

    /// Decrypts an RFC 8291 + RFC 8188 `aes128gcm` payload encrypted for this device.
    pub fn decrypt_rfc8291_aes128gcm(&self, ciphertext: &[u8]) -> Result<Vec<u8>, MessagingError> {
        if ciphertext.len() <= AES_128_GCM_HEADER_LEN + 16 {
            return Err(MessagingError::Validation(
                "RFC 8291 ciphertext is truncated".to_owned(),
            ));
        }
        let salt = &ciphertext[..SALT_LEN];
        let id_len = usize::from(ciphertext[SALT_LEN + 4]);
        if id_len != UNCOMPRESSED_P256_PUB_LEN {
            return Err(MessagingError::Validation(
                "RFC 8291 key identifier must be 65-byte uncompressed P-256 key".to_owned(),
            ));
        }
        let as_pub = &ciphertext[SALT_LEN + 5..AES_128_GCM_HEADER_LEN];
        let mut buf = ciphertext[AES_128_GCM_HEADER_LEN..].to_vec();

        let ecdh_secret = agree(
            &self.private_key,
            UnparsedPublicKey::new(&ECDH_P256, as_pub),
            MessagingError::Crypto("ECDH agreement failed".to_owned()),
            |shared| Ok(shared.to_vec()),
        )?;

        let (cek, nonce_bytes) = derive_rfc8291_cek_and_nonce(
            &self.auth_secret,
            &ecdh_secret,
            &self.public_key,
            as_pub,
            salt,
        );

        let key = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &cek).map_err(crypto_error)?);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let decrypted = key
            .open_in_place(nonce, Aad::empty(), &mut buf)
            .map_err(crypto_error)?;

        // Strip trailing 0x00 padding and verify final 0x02 record delimiter.
        let mut end = decrypted.len();
        while end > 0 && decrypted[end - 1] == 0x00 {
            end -= 1;
        }
        if end == 0 || decrypted[end - 1] != 0x02 {
            return Err(MessagingError::Crypto(
                "RFC 8291 decrypted record missing 0x02 delimiter".to_owned(),
            ));
        }
        Ok(decrypted[..end - 1].to_vec())
    }
}

/// HKDF-SHA256 extract (RFC 5869 §2.2): `HMAC-SHA256(salt, ikm)`.
fn hkdf_extract_sha256(salt: &[u8], ikm: &[u8]) -> hmac::Tag {
    hmac::sign(&hmac::Key::new(hmac::HMAC_SHA256, salt), ikm)
}

/// HKDF-SHA256 expand (RFC 5869 §2.3) to at most one block (`len <= 32`).
fn hkdf_expand_sha256(prk: &[u8], info: &[u8], len: usize) -> Vec<u8> {
    let mut context = hmac::Context::with_key(&hmac::Key::new(hmac::HMAC_SHA256, prk));
    context.update(info);
    context.update(&[0x01]);
    context.sign().as_ref()[..len].to_vec()
}

fn derive_rfc8291_cek_and_nonce(
    auth_secret: &[u8],
    ecdh_secret: &[u8],
    ua_pub: &[u8],
    as_pub: &[u8],
    salt: &[u8],
) -> ([u8; 16], [u8; 12]) {
    let prk_key = hkdf_extract_sha256(auth_secret, ecdh_secret);
    let mut key_info = Vec::with_capacity(WEBPUSH_INFO_PREFIX.len() + ua_pub.len() + as_pub.len());
    key_info.extend_from_slice(WEBPUSH_INFO_PREFIX);
    key_info.extend_from_slice(ua_pub);
    key_info.extend_from_slice(as_pub);
    let ikm = hkdf_expand_sha256(prk_key.as_ref(), &key_info, 32);

    let prk = hkdf_extract_sha256(salt, &ikm);
    let cek_vec = hkdf_expand_sha256(prk.as_ref(), CEK_INFO, 16);
    let nonce_vec = hkdf_expand_sha256(prk.as_ref(), NONCE_INFO, 12);

    let mut cek = [0u8; 16];
    let mut nonce = [0u8; 12];
    cek.copy_from_slice(&cek_vec);
    nonce.copy_from_slice(&nonce_vec);
    (cek, nonce)
}

fn decode_base64url(value: &str, label: &str) -> Result<Vec<u8>, MessagingError> {
    let trimmed = value.trim().trim_end_matches('=');
    if trimmed.is_empty() {
        return Err(MessagingError::Validation(format!(
            "UnifiedPush {label} must not be empty"
        )));
    }
    URL_SAFE_NO_PAD
        .decode(trimmed)
        .map_err(|_| MessagingError::Validation(format!("UnifiedPush {label} must be base64url")))
}

/// Strictly parses and validates a UnifiedPush subscription JSON blob (URL,
/// uncompressed 65-byte P-256 point verified on curve, 16-byte auth secret).
pub fn parse_unified_push_subscription(
    raw_json: &str,
) -> Result<UnifiedPushSubscription, MessagingError> {
    let parsed: Value = serde_json::from_str(raw_json).map_err(|_| {
        MessagingError::Validation("UnifiedPush subscription must be valid JSON".to_owned())
    })?;
    let endpoint = parsed
        .get("endpoint")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            MessagingError::Validation("UnifiedPush subscription missing endpoint".to_owned())
        })?;
    let url = Url::parse(endpoint).map_err(|_| {
        MessagingError::Validation("UnifiedPush endpoint is not a valid URL".to_owned())
    })?;
    if !matches!(url.scheme(), "http" | "https") {
        return Err(MessagingError::Validation(
            "UnifiedPush endpoint must use http or https".to_owned(),
        ));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(MessagingError::Validation(
            "UnifiedPush endpoint must not include embedded credentials".to_owned(),
        ));
    }

    let p256dh = parsed
        .pointer("/keys/p256dh")
        .and_then(Value::as_str)
        .ok_or_else(|| MessagingError::Validation("UnifiedPush missing keys.p256dh".to_owned()))?;
    let auth = parsed
        .pointer("/keys/auth")
        .and_then(Value::as_str)
        .ok_or_else(|| MessagingError::Validation("UnifiedPush missing keys.auth".to_owned()))?;

    let ua_pub = decode_base64url(p256dh, "p256dh")?;
    if ua_pub.len() != UNCOMPRESSED_P256_PUB_LEN || ua_pub[0] != 0x04 {
        return Err(MessagingError::Validation(
            "UnifiedPush p256dh must be 65-byte uncompressed P-256 key".to_owned(),
        ));
    }
    // Validate point lies on NIST P-256 curve via trial ephemeral ECDH.
    let rng = SystemRandom::new();
    let probe = EphemeralPrivateKey::generate(&ECDH_P256, &rng).map_err(crypto_error)?;
    agree_ephemeral(
        probe,
        UnparsedPublicKey::new(&ECDH_P256, &ua_pub),
        MessagingError::Validation(
            "UnifiedPush p256dh is not a valid P-256 curve point".to_owned(),
        ),
        |_| Ok(()),
    )?;

    let auth_bytes = decode_base64url(auth, "auth")?;
    if auth_bytes.len() != AUTH_SECRET_LEN {
        return Err(MessagingError::Validation(
            "UnifiedPush auth secret must be 16 bytes".to_owned(),
        ));
    }

    let distributor = parsed
        .get("distributor")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Ok(UnifiedPushSubscription {
        endpoint: url.to_string(),
        p256dh: p256dh.trim().to_owned(),
        auth: auth.trim().to_owned(),
        distributor,
    })
}

/// Encrypts `plaintext` using RFC 8291 + RFC 8188 (`aes128gcm`) with P-256 ECDH,
/// HKDF-SHA256, and AES-128-GCM via `aws-lc-rs`.
pub fn encrypt_rfc8291_aes128gcm(
    plaintext: &[u8],
    p256dh_b64url: &str,
    auth_b64url: &str,
    explicit_salt: Option<[u8; SALT_LEN]>,
) -> Result<Vec<u8>, MessagingError> {
    let ua_pub = decode_base64url(p256dh_b64url, "p256dh")?;
    if ua_pub.len() != UNCOMPRESSED_P256_PUB_LEN || ua_pub[0] != 0x04 {
        return Err(MessagingError::Validation(
            "p256dh must be 65-byte uncompressed P-256 key".to_owned(),
        ));
    }
    let auth_secret = decode_base64url(auth_b64url, "auth")?;
    if auth_secret.len() != AUTH_SECRET_LEN {
        return Err(MessagingError::Validation(
            "auth secret must be 16 bytes".to_owned(),
        ));
    }

    let rng = SystemRandom::new();
    let salt = match explicit_salt {
        Some(s) => s,
        None => {
            let mut s = [0u8; SALT_LEN];
            rng.fill(&mut s).map_err(crypto_error)?;
            s
        }
    };

    let as_ephem = EphemeralPrivateKey::generate(&ECDH_P256, &rng).map_err(crypto_error)?;
    let as_pub = as_ephem
        .compute_public_key()
        .map_err(crypto_error)?
        .as_ref()
        .to_vec();
    let ecdh_secret = agree_ephemeral(
        as_ephem,
        UnparsedPublicKey::new(&ECDH_P256, &ua_pub),
        MessagingError::Crypto("ECDH agreement failed".to_owned()),
        |shared| Ok(shared.to_vec()),
    )?;

    let (cek, nonce_bytes) =
        derive_rfc8291_cek_and_nonce(&auth_secret, &ecdh_secret, &ua_pub, &as_pub, &salt);

    let mut in_out = Vec::with_capacity(plaintext.len() + 1 + 16);
    in_out.extend_from_slice(plaintext);
    in_out.push(0x02); // RFC 8188 final record delimiter

    let record_size = AES_128_GCM_RECORD_SIZE.max((in_out.len() + 16) as u32);
    let key = LessSafeKey::new(UnboundKey::new(&AES_128_GCM, &cek).map_err(crypto_error)?);
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    key.seal_in_place_append_tag(nonce, Aad::empty(), &mut in_out)
        .map_err(crypto_error)?;

    let mut wire = Vec::with_capacity(AES_128_GCM_HEADER_LEN + in_out.len());
    wire.extend_from_slice(&salt);
    wire.extend_from_slice(&record_size.to_be_bytes());
    wire.push(as_pub.len() as u8);
    wire.extend_from_slice(&as_pub);
    wire.extend_from_slice(&in_out);
    Ok(wire)
}

/// Sends an RFC 8291 encrypted push payload to a UnifiedPush distributor endpoint.
pub async fn send_unified_push(
    subscription: &UnifiedPushSubscription,
    plaintext_payload: &[u8],
    urgency: &str,
) -> Result<PushEndpointOutcome, MessagingError> {
    let ciphertext = encrypt_rfc8291_aes128gcm(
        plaintext_payload,
        &subscription.p256dh,
        &subscription.auth,
        None,
    )?;
    let resp = non_redirecting_client(Duration::from_secs(15))
        .post(&subscription.endpoint)
        .header(http::header::CONTENT_ENCODING, "aes128gcm")
        .header(http::header::CONTENT_TYPE, "application/octet-stream")
        .header("ttl", "86400")
        .header("urgency", urgency)
        .body(ciphertext)
        .send()
        .await
        .map_err(transport_error)?;
    let code = resp.status().as_u16();
    if (200..300).contains(&code) {
        Ok(PushEndpointOutcome::Delivered)
    } else if code == 404 || code == 410 {
        Ok(PushEndpointOutcome::UnverifySubscription)
    } else {
        let body = resp.text().await.unwrap_or_default();
        Err(MessagingError::Provider {
            provider: "UnifiedPush".to_owned(),
            status_code: code,
            message: body,
        })
    }
}

// ============================================================================
// 7. Outgoing Signed Webhooks (DNS-pinned `ou-http-kit`, 3 attempts `[1s, 2s]`)
// ============================================================================

/// Result of dispatching an outgoing signed webhook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SignedWebhookDelivery {
    /// True if the target returned 2xx.
    pub delivered: bool,
    /// Last HTTP status code observed, if any.
    pub status_code: Option<u16>,
    /// Total attempts executed (`1..=3`).
    pub attempts: u32,
    /// Last error detail when not delivered.
    pub error: Option<String>,
    /// Last HTTP answer's body, read up to [`WEBHOOK_MAX_RESPONSE_BYTES`] (1 MiB), when the
    /// endpoint answered with HTTP (Node `WebhookService` / `SafeWebhookRequest`).
    #[serde(default)]
    pub response_body: Option<String>,
}

/// User-Agent of every outgoing webhook (Node `WebhookService.ts`).
pub const WEBHOOK_USER_AGENT: &str = "OneUptime-Webhook/1.0";
/// Longest webhook body sent, in characters (UTF-16 code units, as Node's `.length`).
pub const MAX_WEBHOOK_BODY_LENGTH: usize = 200_000;
/// Most of a webhook answer's body read, in bytes (`WEBHOOK_MAX_RESPONSE_BYTES`, 1 MiB).
pub const WEBHOOK_MAX_RESPONSE_BYTES: usize = 1024 * 1024;
/// How long one webhook attempt waits for its answer (`WEBHOOK_REQUEST_TIMEOUT_MS`).
const WEBHOOK_REQUEST_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest wait a receiver's `Retry-After` may ask for (`WEBHOOK_MAX_RETRY_AFTER_MS`).
const WEBHOOK_MAX_RETRY_AFTER_MS: i64 = 5_000;

/// Whether an answer is worth sending the webhook again for: `429` or `500..=599`
/// (`isRetryableWebhookStatusCode`).
pub const fn is_retryable_webhook_status(code: u16) -> bool {
    matches!(code, 429 | 500..=599)
}

/// The months of an HTTP date, as it writes them.
const HTTP_DATE_MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];
/// The day names of an IMF-fixdate and an asctime date.
const HTTP_DATE_DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
/// The day names of an RFC 850 date.
const HTTP_DATE_LONG_DAY_NAMES: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];
/// How far ahead an RFC 850 date's two-digit year may land (RFC 9110 §5.6.7).
const TWO_DIGIT_YEAR_LOOKAHEAD_YEARS: i32 = 50;

/// What is left to read of an HTTP date, read from its start exactly as written:
/// case, spaces and all.
struct HttpDateReader<'a>(&'a str);

impl HttpDateReader<'_> {
    /// Reads `literal`.
    fn literal(&mut self, literal: &str) -> Option<()> {
        self.0 = self.0.strip_prefix(literal)?;
        Some(())
    }

    /// Reads one of `names`: its place among them, from 1.
    fn one_of(&mut self, names: &[&str]) -> Option<u32> {
        let (place, rest) = (1..)
            .zip(names)
            .find_map(|(place, name)| Some((place, self.0.strip_prefix(name)?)))?;
        self.0 = rest;
        Some(place)
    }

    /// Reads `count` ASCII digits, at most four, as the number they write.
    fn digits(&mut self, count: usize) -> Option<u16> {
        let (digits, rest) = self.0.split_at_checked(count)?;
        let number = digits.bytes().try_fold(0, |number: u16, byte| {
            byte.is_ascii_digit()
                .then(|| number * 10 + u16::from(byte - b'0'))
        })?;
        self.0 = rest;
        Some(number)
    }

    /// Reads a time of day, `08:49:37`.
    fn time_of_day(&mut self) -> Option<[u16; 3]> {
        let hour = self.digits(2)?;
        self.literal(":")?;
        let minute = self.digits(2)?;
        self.literal(":")?;
        Some([hour, minute, self.digits(2)?])
    }

    /// Whether everything was read.
    fn is_done(&self) -> Option<()> {
        self.0.is_empty().then_some(())
    }
}

/// A date written in UTC, in milliseconds since the epoch, as Node's `toUtcMs` reads
/// it: `None` for a day the month does not have or a time past 23:59:60 — never the
/// date it would roll over to — and a second of 60, a leap second, is the next
/// minute's first.
fn utc_ms(year: i32, month: u32, day: u16, [hour, minute, second]: [u16; 3]) -> Option<i64> {
    let date = NaiveDate::from_ymd_opt(year, month, u32::from(day))?;
    (hour <= 23 && minute <= 59 && second <= 60).then(|| {
        date.and_time(NaiveTime::MIN).and_utc().timestamp_millis()
            + ((i64::from(hour) * 60 + i64::from(minute)) * 60 + i64::from(second)) * 1_000
    })
}

/// IMF-fixdate, `Sun, 06 Nov 1994 08:49:37 GMT`, the shape senders send.
fn imf_fixdate(text: &str) -> Option<i64> {
    let mut date = HttpDateReader(text);
    date.one_of(&HTTP_DATE_DAY_NAMES)?;
    date.literal(", ")?;
    let day = date.digits(2)?;
    date.literal(" ")?;
    let month = date.one_of(&HTTP_DATE_MONTHS)?;
    date.literal(" ")?;
    let year = date.digits(4)?;
    date.literal(" ")?;
    let time = date.time_of_day()?;
    date.literal(" GMT")?;
    date.is_done()?;
    utc_ms(i32::from(year), month, day, time)
}

/// An RFC 850 date, `Sunday, 06-Nov-94 08:49:37 GMT`. Its two-digit year is this
/// century's, unless that is more than 50 years after `now`: then it is the century
/// before's (Node's `readRfc850Date`). Read in December 2026, `75` is 2075 and `77`
/// is 1977.
fn rfc_850_date(text: &str, now: DateTime<Utc>) -> Option<i64> {
    let mut date = HttpDateReader(text);
    date.one_of(&HTTP_DATE_LONG_DAY_NAMES)?;
    date.literal(", ")?;
    let day = date.digits(2)?;
    date.literal("-")?;
    let month = date.one_of(&HTTP_DATE_MONTHS)?;
    date.literal("-")?;
    let two_digit_year = date.digits(2)?;
    date.literal(" ")?;
    let time = date.time_of_day()?;
    date.literal(" GMT")?;
    date.is_done()?;

    let this_year = now.year();
    let year = this_year - this_year % 100 + i32::from(two_digit_year);
    // Now, 50 years on, as JavaScript's setUTCFullYear moves it: from a 29 February
    // to the 1 March of a year without one. Past the years chrono knows it is
    // none, and no date is after it, as none is after JavaScript's NaN.
    let lookahead_end =
        NaiveDate::from_ymd_opt(this_year + TWO_DIGIT_YEAR_LOOKAHEAD_YEARS, now.month(), 1)
            .and_then(|first| first.checked_add_days(Days::new(u64::from(now.day() - 1))))
            .map(|day| day.and_time(now.time()).and_utc().timestamp_millis());
    let at = utc_ms(year, month, day, time)?;
    if lookahead_end.is_some_and(|end| at > end) {
        utc_ms(year - 100, month, day, time)
    } else {
        Some(at)
    }
}

/// An asctime date, `Sun Nov  6 08:49:37 1994`, its day `" 6"` or `"06"`.
fn asctime_date(text: &str) -> Option<i64> {
    let mut date = HttpDateReader(text);
    date.one_of(&HTTP_DATE_DAY_NAMES)?;
    date.literal(" ")?;
    let month = date.one_of(&HTTP_DATE_MONTHS)?;
    date.literal(" ")?;
    let day = match date.literal(" ") {
        Some(()) => date.digits(1)?,
        None => date.digits(2)?,
    };
    date.literal(" ")?;
    let time = date.time_of_day()?;
    date.literal(" ")?;
    let year = date.digits(4)?;
    date.is_done()?;
    utc_ms(i32::from(year), month, day, time)
}

/// An HTTP date in one of the three shapes RFC 9110 §5.6.7 has recipients read —
/// IMF-fixdate, RFC 850 and asctime — exactly as written, as Node's
/// `Common/Utils/RetryAfter.ts` (`parseHttpDate`) reads it: the time it names, in
/// milliseconds since the epoch, or `None` for any other text. Its day name is not
/// checked against its date. `now` is what an RFC 850 date's two-digit year is read
/// against.
pub(crate) fn parse_http_date(text: &str, now: DateTime<Utc>) -> Option<i64> {
    imf_fixdate(text)
        .or_else(|| rfc_850_date(text, now))
        .or_else(|| asctime_date(text))
}

/// How many milliseconds a `Retry-After` value asks to wait at `now`, held to
/// `0..=5s`, or `None` when it is neither delay-seconds (digits and nothing else) nor
/// an HTTP date, once spaces and tabs around it are left out (Node's
/// `RetryAfter.parseMs` with `minMs: 0` and `maxMs: WEBHOOK_MAX_RETRY_AFTER_MS`).
fn retry_after_ms(value: &str, now: DateTime<Utc>) -> Option<u64> {
    let text = value.trim_matches([' ', '\t']);
    let wait_ms = if !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()) {
        // Digits too many for a number are the ceiling.
        text.parse::<i64>()
            .map_or(i64::MAX, |seconds| seconds.saturating_mul(1_000))
    } else {
        parse_http_date(text, now)? - now.timestamp_millis()
    };
    Some(wait_ms.clamp(0, WEBHOOK_MAX_RETRY_AFTER_MS).unsigned_abs())
}

/// The wait a `Retry-After` header asks for — delay-seconds or an HTTP date — held
/// to `0..=5s`, or `None` when there is none to read (`RetryAfter.msFromHeaders`).
fn read_retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(http::header::RETRY_AFTER)?.to_str().ok()?;
    retry_after_ms(value, Utc::now()).map(Duration::from_millis)
}

/// Sends an outgoing webhook as Node's `WebhookService` does: `Content-Type`,
/// `User-Agent: OneUptime-Webhook/1.0`, `X-OneUptime-Event` and, with a secret,
/// `X-OneUptime-Signature: sha256=<hex>` over a body of at most `200,000` characters,
/// validated and DNS-pinned via `ou-http-kit` (`SsrfPolicy` + `PinnedDnsResolver`).
///
/// Up to 3 attempts. An answer of `429` or `5xx` is tried again after the wait its
/// `Retry-After` asks for (at most 5s) or else `retry_delays` (`[1s, 2s]`). A request
/// that never reached the receiver (its connection was refused) is tried again after
/// `retry_delays`; a timeout, a reset or a hang-up may come after the receiver took the
/// event, and is never tried again (#12947).
#[allow(clippy::too_many_arguments)]
pub async fn send_signed_webhook(
    policy: &SsrfPolicy,
    raw_url: &str,
    resolved_ips: Vec<IpAddr>,
    secret: Option<&str>,
    event_type: Option<&str>,
    payload: &Value,
    retry_delays: [Duration; 2],
) -> Result<SignedWebhookDelivery, MessagingError> {
    send_signed_webhook_checked(
        policy,
        raw_url,
        resolved_ips,
        secret,
        event_type,
        payload,
        retry_delays,
        &WebhookCertificateCheck::AsEveryRequest,
    )
    .await
    .map(|checked| checked.delivery)
}

/// How a webhook's receiver's certificate is checked, for one request (a playbook's Send Webhook
/// step, `WebhookCertificates`, #10440).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum WebhookCertificateCheck {
    /// As every request of this process checks one: its roots, the web PKI's and those of
    /// `NODE_EXTRA_CA_CERTS`.
    #[default]
    AsEveryRequest,
    /// By this CA certificate, in PEM, alone: the host name and the dates are still checked.
    ByCaCertificate(String),
    /// Not at all.
    Skipped,
}

/// Why a receiver's certificate was refused, as Node's codes for it are grouped
/// (`getHttpStepCertificateFailureMessage`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CertificateRefusal {
    /// Self-signed, or signed by a CA the request does not trust.
    Untrusted,
    /// Past its dates (`CERT_HAS_EXPIRED`).
    Expired,
    /// Before its dates (`CERT_NOT_YET_VALID`).
    NotYetValid,
    /// For another host name (`ERR_TLS_CERT_ALTNAME_INVALID`).
    ForAnotherHost,
    /// Any other refusal, by the code OpenSSL gives it.
    NotVerified(&'static str),
}

/// A webhook sent with its receiver's certificate checked as asked: what became of it, and why
/// the certificate was refused, when it was.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckedWebhookDelivery {
    /// What became of it.
    pub delivery: SignedWebhookDelivery,
    /// Why the receiver's certificate was refused, when that is why it was not sent.
    pub certificate_refusal: Option<CertificateRefusal>,
}

/// Why `error` refused the receiver's certificate, when it did: the TLS error somewhere in its
/// chain of causes. An I/O error's cause is the error it carries - its `source` is that error's
/// own cause, which would skip it - so the chain is followed into it.
fn certificate_refusal_of(error: &(dyn std::error::Error + 'static)) -> Option<CertificateRefusal> {
    let mut cause: Option<&(dyn std::error::Error + 'static)> = Some(error);
    while let Some(current) = cause {
        if let Some(rustls::Error::InvalidCertificate(problem)) =
            current.downcast_ref::<rustls::Error>()
        {
            use rustls::CertificateError as Problem;
            return Some(match problem {
                Problem::UnknownIssuer => CertificateRefusal::Untrusted,
                Problem::Expired | Problem::ExpiredContext { .. } => CertificateRefusal::Expired,
                Problem::NotValidYet | Problem::NotValidYetContext { .. } => {
                    CertificateRefusal::NotYetValid
                }
                Problem::NotValidForName | Problem::NotValidForNameContext { .. } => {
                    CertificateRefusal::ForAnotherHost
                }
                Problem::Revoked => CertificateRefusal::NotVerified("CERT_REVOKED"),
                Problem::BadSignature => CertificateRefusal::NotVerified("CERT_SIGNATURE_FAILURE"),
                Problem::InvalidPurpose | Problem::InvalidPurposeContext { .. } => {
                    CertificateRefusal::NotVerified("INVALID_PURPOSE")
                }
                _ => CertificateRefusal::NotVerified("CERT_REJECTED"),
            });
        }
        cause = match current.downcast_ref::<std::io::Error>() {
            Some(io) => io
                .get_ref()
                .map(|carried| carried as &(dyn std::error::Error + 'static)),
            None => current.source(),
        };
    }
    None
}

/// Reads at most `limit` bytes of `resp`'s body, decoded lossily as UTF-8, stopping once `limit`
/// bytes are kept so a streaming or oversized endpoint cannot exhaust worker memory.
async fn read_bounded_body(mut resp: Response, limit: usize) -> String {
    let mut bytes = Vec::new();
    while bytes.len() < limit {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                let take = (limit - bytes.len()).min(chunk.len());
                bytes.extend_from_slice(&chunk[..take]);
            }
            Ok(None) | Err(_) => break,
        }
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

/// [`send_signed_webhook`], the receiver's certificate checked as `check` says, and why it was
/// refused when it was: a refused certificate is never tried again.
#[allow(clippy::too_many_arguments)]
pub async fn send_signed_webhook_checked(
    policy: &SsrfPolicy,
    raw_url: &str,
    resolved_ips: Vec<IpAddr>,
    secret: Option<&str>,
    event_type: Option<&str>,
    payload: &Value,
    retry_delays: [Duration; 2],
    check: &WebhookCertificateCheck,
) -> Result<CheckedWebhookDelivery, MessagingError> {
    let validated = policy
        .validate_url_and_ips(raw_url, &resolved_ips)
        .map_err(|e| MessagingError::SsrfBlocked(e.to_string()))?;

    if matches!(validated.host(), Some(Host::Domain(_))) && resolved_ips.is_empty() {
        return Err(MessagingError::SsrfBlocked(
            "outbound target blocked by SSRF policy: domain has no resolved IP addresses"
                .to_owned(),
        ));
    }

    let body = payload.to_string();
    if utf16_len(&body) > MAX_WEBHOOK_BODY_LENGTH {
        return Err(MessagingError::Validation(format!(
            "Webhook payload exceeds maximum allowed size of {MAX_WEBHOOK_BODY_LENGTH} bytes."
        )));
    }

    let mut headers = HeaderMap::new();
    headers.insert(
        http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(
        http::header::USER_AGENT,
        HeaderValue::from_static(WEBHOOK_USER_AGENT),
    );
    if let Some(ev) = event_type.filter(|s| !s.is_empty()) {
        headers.insert(
            HeaderName::from_static("x-oneuptime-event"),
            HeaderValue::from_str(ev).map_err(invalid_header_value)?,
        );
    }
    if let Some(sec) = secret.filter(|s| !s.is_empty()) {
        headers.insert(
            HeaderName::from_static("x-oneuptime-signature"),
            HeaderValue::from_str(&sign_oneuptime_webhook(sec, body.as_bytes()))
                .map_err(invalid_header_value)?,
        );
    }

    let builder = match check {
        WebhookCertificateCheck::AsEveryRequest => trusting_process_roots(Client::builder()),
        WebhookCertificateCheck::ByCaCertificate(pem) => {
            trusting_only(Client::builder(), pem.as_bytes())
        }
        WebhookCertificateCheck::Skipped => {
            trusting_process_roots(Client::builder()).danger_accept_invalid_certs(true)
        }
    };
    let mut builder = builder
        .redirect(redirect::Policy::none())
        .timeout(WEBHOOK_REQUEST_TIMEOUT);
    // A host name is dialed only at the addresses its check approved.
    if let Some(Host::Domain(domain)) = validated.host() {
        builder = builder.dns_resolver(Arc::new(PinnedDnsResolver::new(domain, resolved_ips)));
    }
    // Never a client without the pinned resolver: a build failure fails the send.
    let client = builder.build().map_err(transport_error)?;

    let mut delivery = SignedWebhookDelivery {
        delivered: false,
        status_code: None,
        attempts: 0,
        error: None,
        response_body: None,
    };
    let mut certificate_refusal = None;
    loop {
        delivery.attempts += 1;
        let retry_after = match client
            .post(validated.clone())
            .headers(headers.clone())
            .body(body.clone())
            .send()
            .await
        {
            Ok(resp) => {
                let status = resp.status();
                let code = status.as_u16();
                let retry_after = read_retry_after(resp.headers());
                let response_body = read_bounded_body(resp, WEBHOOK_MAX_RESPONSE_BYTES).await;
                delivery.status_code = Some(code);
                delivery.response_body = Some(response_body);
                if status.is_success() {
                    delivery.delivered = true;
                    delivery.error = None;
                    return Ok(CheckedWebhookDelivery {
                        delivery,
                        certificate_refusal: None,
                    });
                }
                delivery.error = Some(format!("HTTP {code}"));
                if !is_retryable_webhook_status(code) {
                    break;
                }
                retry_after
            }
            Err(err) => {
                delivery.status_code = None;
                delivery.response_body = None;
                delivery.error = Some(err.to_string());
                certificate_refusal = certificate_refusal_of(&err);
                if !err.is_connect() || certificate_refusal.is_some() {
                    break;
                }
                None
            }
        };
        let Some(&backoff) = retry_delays.get(delivery.attempts as usize - 1) else {
            break;
        };
        tokio::time::sleep(retry_after.unwrap_or(backoff)).await;
    }
    Ok(CheckedWebhookDelivery {
        delivery,
        certificate_refusal,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    /// The start of an hour, in UTC; the epoch, which no test expects, for an hour
    /// there is not.
    fn at(year: i32, month: u32, day: u32, hour: u32) -> DateTime<Utc> {
        Utc.with_ymd_and_hms(year, month, day, hour, 0, 0)
            .single()
            .unwrap_or_default()
    }

    /// What the dates are read at: 2026-12-12T10:00:00Z.
    fn now() -> DateTime<Utc> {
        at(2026, 12, 12, 10)
    }

    /// An RFC 3339 time in milliseconds since the epoch; `i64::MIN`, which no date
    /// is, for text that is none.
    fn ms(rfc3339: &str) -> i64 {
        DateTime::parse_from_rfc3339(rfc3339).map_or(i64::MIN, |time| time.timestamp_millis())
    }

    // The expected values are what Node's RetryAfter.parseHttpDate and
    // RetryAfter.parseMs (minMs 0, maxMs 5000) return at the same time.

    #[test]
    fn each_of_the_three_shapes_is_read() {
        for text in [
            "Sun, 06 Nov 1994 08:49:37 GMT",
            "Sunday, 06-Nov-94 08:49:37 GMT",
            "Sun Nov  6 08:49:37 1994",
            "Sun Nov 06 08:49:37 1994",
        ] {
            assert_eq!(
                parse_http_date(text, now()),
                Some(ms("1994-11-06T08:49:37Z")),
                "{text}"
            );
        }
    }

    #[test]
    fn a_day_name_is_not_checked_against_the_date() {
        // 6 November 1994 was a Sunday: chrono refused this, Node reads it.
        assert_eq!(
            parse_http_date("Mon, 06 Nov 1994 08:49:37 GMT", now()),
            Some(ms("1994-11-06T08:49:37Z"))
        );
    }

    #[test]
    fn a_leap_second_is_the_next_minutes_first() {
        assert_eq!(
            parse_http_date("Thu, 31 Dec 2026 23:59:60 GMT", now()),
            Some(ms("2027-01-01T00:00:00Z"))
        );
    }

    #[test]
    fn forms_node_does_not_read_are_no_date() {
        for text in [
            // chrono's RFC 2822 reader took each of these.
            "06 Nov 1994 08:49:37 GMT",
            "Sun, 6 Nov 1994 08:49:37 GMT",
            "Sun, 06 Nov 94 08:49:37 GMT",
            "Sun, 06 Nov 1994 08:49:37 +0000",
            "Sun, 06 Nov 1994 08:49:37 UT",
            "Sun, 06 Nov 1994 08:49:37 UTC",
            "Sun, 06 Nov 1994 08:49 GMT",
            "sun, 06 nov 1994 08:49:37 gmt",
            "Sun,  06 Nov 1994 08:49:37 GMT",
            "Sun, 06 Nov 1994 08:49:37 GMT (comment)",
            // An RFC 850 date with a short day name, a long year or a month in capitals.
            "Sun, 06-Nov-94 08:49:37 GMT",
            "Sunday, 06-Nov-1994 08:49:37 GMT",
            "Sunday, 06-NOV-94 08:49:37 GMT",
            // asctime's day is " 6" or "06" and its year four digits.
            "Sun Nov 6 08:49:37 1994",
            "Sun  Nov  6 08:49:37 1994",
            "Sun Nov  6 08:49:37 94",
            // Digits are ASCII digits.
            "Sun, é6 Nov 1994 08:49:37 GMT",
            "Sun, 0é Nov 1994 08:49:37 GMT",
            // Days and times there are not are never the ones they roll over to.
            "Sun, 31 Nov 1994 08:49:37 GMT",
            "Sun, 00 Nov 1994 08:49:37 GMT",
            "Sun Nov  0 08:49:37 1994",
            "Sun, 06 Nov 1994 24:00:00 GMT",
            "Sun, 06 Nov 1994 08:60:00 GMT",
            "Sun, 06 Nov 1994 08:49:61 GMT",
            "",
            // Each part of each shape, as it is not written.
            "Sun, 06 Nob 1994 08:49:37 GMT",
            "Sun, 06 Nov-1994 08:49:37 GMT",
            "Sun, 06 Nov 19945 08:49:37 GMT",
            "Sun, 06 Nov 1994 x8:49:37 GMT",
            "Sun, 06 Nov 1994 08-49:37 GMT",
            "Sun, 06 Nov 1994 08:4x:37 GMT",
            "Sun, 06 Nov 1994 08:49:3x GMT",
            "Sunday 06-Nov-94 08:49:37 GMT",
            "Sunday, 6-Nov-94 08:49:37 GMT",
            "Sunday, 06 Nov 94 08:49:37 GMT",
            "Sunday, 06-Nov 94 08:49:37 GMT",
            "Sunday, 06-Nov-9x 08:49:37 GMT",
            "Sunday, 06-Nov-94 08:49 GMT",
            "Sunday, 06-Nov-94 08:49:37 UTC",
            "Sunday, 06-Nov-94 08:49:37 GMT (comment)",
            "Sun Nov-06 08:49:37 1994",
            "Sun Nov  x 08:49:37 1994",
            "Sun Nov 066 08:49:37 1994",
            "Sun Nov  6 08:49 1994",
            "Sun Nov  6 08:49:37-1994",
            "Sun Nov  6 08:49:37 1994 GMT",
        ] {
            assert_eq!(parse_http_date(text, now()), None, "{text:?}");
        }
    }

    #[test]
    fn a_two_digit_year_is_this_centurys_unless_more_than_fifty_years_ahead() {
        for (text, expected) in [
            // chrono's %y read this as 1975 (a Thursday, so the day name agreed): a
            // date gone by, so no wait at all.
            ("Thursday, 06-Nov-75 08:49:37 GMT", "2075-11-06T08:49:37Z"),
            ("Friday, 06-Nov-26 08:49:37 GMT", "2026-11-06T08:49:37Z"),
            // Fifty years ahead to the second is still ahead; a second more is not.
            ("Sunday, 12-Dec-76 10:00:00 GMT", "2076-12-12T10:00:00Z"),
            ("Sunday, 12-Dec-76 10:00:01 GMT", "1976-12-12T10:00:01Z"),
            ("Sunday, 06-Nov-77 08:49:37 GMT", "1977-11-06T08:49:37Z"),
            ("Thursday, 29-Feb-96 08:49:37 GMT", "1996-02-29T08:49:37Z"),
            ("Tuesday, 29-Feb-00 08:49:37 GMT", "2000-02-29T08:49:37Z"),
        ] {
            assert_eq!(parse_http_date(text, now()), Some(ms(expected)), "{text}");
        }
        // 2027 has no 29 February, and the century before is not tried.
        assert_eq!(
            parse_http_date("Sunday, 29-Feb-27 08:49:37 GMT", now()),
            None
        );
    }

    #[test]
    fn fifty_years_on_from_a_29_february_is_the_1_march() {
        let leap_day = at(2028, 2, 29, 10);
        assert_eq!(
            parse_http_date("Tuesday, 01-Mar-78 10:00:00 GMT", leap_day),
            Some(ms("2078-03-01T10:00:00Z"))
        );
        assert_eq!(
            parse_http_date("Tuesday, 01-Mar-78 10:00:01 GMT", leap_day),
            Some(ms("1978-03-01T10:00:01Z"))
        );
    }

    #[test]
    fn retry_after_is_delay_seconds_or_a_date_held_to_five_seconds() {
        let now = now();
        for (value, expected) in [
            ("2", 2_000),
            (" \t3\t ", 3_000),
            ("0", 0),
            ("120", 5_000),
            ("9999999999999999999999999999999999999999", 5_000),
            ("Sat, 12 Dec 2026 10:00:02 GMT", 2_000),
            ("Saturday, 12-Dec-26 10:00:02 GMT", 2_000),
            ("Sun, 06 Nov 1994 08:49:37 GMT", 0),
            // 2075, not 1975: the longest wait, not none.
            ("Thursday, 06-Nov-75 08:49:37 GMT", 5_000),
        ] {
            assert_eq!(retry_after_ms(value, now), Some(expected), "{value:?}");
        }
    }

    #[test]
    fn retry_after_that_is_neither_is_none() {
        for value in [
            "",
            " \t ",
            "1.5",
            "-5",
            "+5",
            "5 seconds",
            "1e3",
            "0x10",
            "120, 120",
            "soon",
        ] {
            assert_eq!(retry_after_ms(value, now()), None, "{value:?}");
        }
    }
}
