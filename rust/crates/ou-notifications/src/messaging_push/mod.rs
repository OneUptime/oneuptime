//! Telegram, WhatsApp Cloud API (`v23.0`), Discord, Expo Push (+ Relay +
//! Receipts), Web Push (strict 6-host allowlist + VAPID ES256), UnifiedPush
//! RFC 8291 + RFC 8188 `aes128gcm` encryption/decryption, and DNS-pinned
//! Outgoing Signed Webhooks.

use crate::email_providers::encode_uri_component;
use crate::no_answer::not_reached;
use crate::tries::{tried, NoAnswer, Tries, WayOut};
use crate::whatsapp_templates::collapse_whatsapp_whitespace;
use ou_runtime::job_places::WaitsOutside;

pub(super) use crate::rules::is_js_truthy;
pub(super) use crate::tries::ProviderAnswer;
pub(super) use crate::voice_sms::scrubbed_provider_text;
pub(super) use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_128_GCM};
#[cfg(any(test, feature = "testkit"))]
use aws_lc_rs::agreement::{agree, PrivateKey};
pub(super) use aws_lc_rs::agreement::{
    agree_ephemeral, EphemeralPrivateKey, UnparsedPublicKey, ECDH_P256,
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
pub(super) use ou_delivery_ledger::reason::ReasonSource;
pub(super) use ou_http_kit::{
    certificate_name_mismatch, certificate_problem, pinned_client, sign_oneuptime_webhook,
    trusting_only, trusting_process_roots, verify_sha256_signature, CertificateProblem, SsrfPolicy,
};
pub(super) use ou_markdown::{
    fit_push_texts, fit_telegram_message, fit_whatsapp_template_variables, utf16_len,
    MAX_PUSH_TEXT_BYTES,
};
pub(super) use reqwest::{redirect, Client, RequestBuilder, Response};
pub(super) use serde::{Deserialize, Serialize};
pub(super) use serde_json::{json, Map, Value};
pub(super) use std::collections::{BTreeMap, HashMap};
pub(super) use std::net::IpAddr;
pub(super) use std::time::Duration;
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
/// Expo push messages chunk size (`100`).
pub const EXPO_PUSH_CHUNK_SIZE: usize = 100;
/// Expo push receipt IDs polled per request (`300`).
pub const EXPO_RECEIPT_CHUNK_SIZE: usize = 300;
/// Strict 6-host WHATWG allowlist for browser Web Push services.
pub const ALLOWED_WEB_PUSH_HOSTS: [&str; 6] = [
    "push.services.mozilla.com",
    "fcm.googleapis.com",
    "android.googleapis.com",
    "jmt17.google.com",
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
    #[error("{}", provider_error_display(provider, *status_code, *tries, message))]
    Provider {
        /// Provider display name.
        provider: String,
        /// HTTP status code.
        status_code: u16,
        /// How often it was asked.
        tries: u32,
        /// Scrubbed reason in words; empty when the provider gave none.
        message: String,
        /// Numeric provider error code when the provider gave one (such as Meta's).
        code: Option<i64>,
    },
    /// Cryptographic encryption/decryption/signing failure.
    #[error("crypto error: {0}")]
    Crypto(String),
    /// Whoever was to take it was not reached: nothing went out.
    #[error("{0}")]
    NotReached(String),
    /// A request went out and got no answer, or not a whole one: it may have been taken.
    #[error("{0}")]
    Transport(String),
}

fn provider_error_display(provider: &str, status_code: u16, tries: u32, message: &str) -> String {
    let head = tried(&format!("{provider} returned HTTP {status_code}"), tries);
    if message.trim().is_empty() {
        format!("{head}.")
    } else {
        format!("{head}: {message}")
    }
}

/// Reads the first non-empty string at any of `fields` (JSON pointers) in `body`.
fn reason_in_json(body: &[u8], fields: &[&str]) -> Option<String> {
    if fields.is_empty() {
        return None;
    }
    let parsed: Value = serde_json::from_slice(body).ok()?;
    fields.iter().find_map(|field| {
        parsed
            .pointer(field)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned)
    })
}

/// How a provider's refusal answer is read into a [`MessagingError::Provider`]: the whole raw
/// answer (scrubbed of secrets) goes only to the server's log, while `message` keeps only the
/// first stated reason under `reason_fields` (empty when `reason_fields` is empty or the answer
/// states no words there).
pub(super) struct ProviderRefusal<'a> {
    pub(super) provider: &'a str,
    pub(super) reason_fields: &'a [&'a str],
    pub(super) secrets: &'a [&'a str],
    pub(super) code: Option<i64>,
    pub(super) scrub_push_tokens: bool,
}

impl ProviderRefusal<'_> {
    pub(super) fn read(self, answer: &ProviderAnswer) -> MessagingError {
        let scrub = |text: &str| {
            if self.scrub_push_tokens {
                let text = scrub_expo_push_tokens(text);
                scrubbed_provider_text(&text, self.secrets)
            } else {
                scrubbed_provider_text(text, self.secrets)
            }
        };
        let raw = String::from_utf8_lossy(&answer.body);
        let status_code = answer.status.as_u16();
        tracing::warn!(
            provider = self.provider,
            status = status_code,
            tries = answer.tries,
            answer = %scrub(&raw),
            "a messaging or push provider refused a request"
        );
        let message = reason_in_json(&answer.body, self.reason_fields)
            .map(|words| scrub(&words))
            .unwrap_or_default();
        MessagingError::Provider {
            provider: self.provider.to_owned(),
            status_code,
            tries: answer.tries,
            message,
            code: self.code,
        }
    }
}

/// Meta's codes for a WhatsApp message that it does not take now: it is busy, or fails itself. It
/// may send them with the HTTP status 400 all the same, as if the message were wrong.
const WHATSAPP_NOT_NOW: [i64; 10] = [
    2, 4, 80_007, 130_429, 131_000, 131_016, 131_048, 131_056, 131_057, 133_004,
];

/// The code in Meta's refusal of a WhatsApp message.
fn meta_error_code(answer: &[u8]) -> Option<i64> {
    serde_json::from_slice::<Value>(answer)
        .ok()?
        .pointer("/error/code")?
        .as_i64()
        .filter(|code| *code > 0)
}

/// Whether Meta's error `code` says it takes the WhatsApp message another time.
pub(crate) fn is_whatsapp_not_now_code(code: i64) -> bool {
    WHATSAPP_NOT_NOW.contains(&code)
}

/// Whether Meta's `answer` to a WhatsApp message says that it takes it another time.
fn is_whatsapp_not_now(answer: &[u8]) -> bool {
    meta_error_code(answer).is_some_and(is_whatsapp_not_now_code)
}

/// Why a WhatsApp message failed, as OneUptime Health > Delivery counts it: Meta's error code
/// from its answer (`NotificationDeliveryReason.of(Meta, ...)`), else the HTTP status Meta
/// answered. `None` when it says neither.
pub fn whatsapp_failure_reason(error: &MessagingError) -> Option<String> {
    let MessagingError::Provider {
        status_code, code, ..
    } = error
    else {
        return None;
    };
    code.and_then(|code| ou_delivery_ledger::reason::of_number(ReasonSource::Meta, code))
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

/// What a request to `who` that got no answer is told as: why, and not the address, which can be
/// a secret.
fn not_answered(who: &str, unanswered: impl Into<NoAnswer>) -> MessagingError {
    let NoAnswer { error, tries } = unanswered.into();
    let went_out = !error.is_connect();
    let words = tried(&not_reached(who, error), tries);
    if went_out {
        MessagingError::Transport(words)
    } else {
        MessagingError::NotReached(words)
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

/// Whether `token` is written as @BotFather writes a bot's token (`isValidTelegramBotToken`):
/// `^\d{6,}:[A-Za-z0-9_-]{30,}$`.
fn is_telegram_bot_token(token: &str) -> bool {
    token.split_once(':').is_some_and(|(id, secret)| {
        id.len() >= 6
            && id.bytes().all(|byte| byte.is_ascii_digit())
            && secret.len() >= 30
            && secret
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"_-".contains(&byte))
    })
}

/// What an administrator is told when Telegram could not be asked.
pub(crate) const TELEGRAM_NOT_REACHED: &str = "Could not reach Telegram. Check that this server can connect to api.telegram.org over HTTPS and try again.";

const SAVED_BOT_TOKEN_REFUSED: &str =
    "Telegram did not accept the saved bot token. Check your bot token and try again.";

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
    /// When a message that Telegram did not take is sent again.
    pub tries: Tries,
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
            tries: WayOut::Message.tries(),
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

        let request = || self.client.post(&url).json(&payload);
        let answer = self
            .tries
            .answer(request, WEBHOOK_MAX_RESPONSE_BYTES, false)
            .await
            .map_err(|unanswered| not_answered("Telegram", unanswered))?;
        let body_text = String::from_utf8_lossy(&answer.body);
        let parsed: Value = serde_json::from_str(&scrub_telegram_bot_token(&body_text, bot_token))
            .unwrap_or(Value::Null);
        let refused = |unsaid: &str| MessagingError::Provider {
            provider: "Telegram".to_owned(),
            status_code: answer.status.as_u16(),
            tries: answer.tries,
            message: parsed
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or(unsaid)
                .to_owned(),
            code: None,
        };
        if !answer.status.is_success() {
            return Err(refused("Failed to send Telegram message."));
        }
        if parsed.get("ok") == Some(&Value::Bool(false)) {
            return Err(refused("Telegram API Error."));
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
            .map_err(|error| not_answered("Telegram", error))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        let parsed = serde_json::from_str(&scrub_telegram_bot_token(&text, bot_token))
            .unwrap_or(Value::Null);
        Ok((status, parsed))
    }

    /// The `result` of the Bot API's `method`, asked for an administrator who sets the bot up. An
    /// error is what that person is told (Node's `callBotApi`): `token_refused` when Telegram does
    /// not know the token, else why in Telegram's own words, without the token.
    async fn ask_for_setup(
        &self,
        bot_token: &str,
        method: &str,
        body: &Value,
        token_refused: &str,
    ) -> Result<Value, String> {
        let asked = self.call_bot_api(bot_token, method, body, Duration::from_secs(20));
        let (status, answer) = asked.await.map_err(|error| {
            tracing::warn!(%error, method, "Telegram was not reached");
            TELEGRAM_NOT_REACHED.to_owned()
        })?;
        if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND) {
            return Err(token_refused.to_owned());
        }
        if !status.is_success() || answer.get("ok") != Some(&Value::Bool(true)) {
            let why = answer
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("Telegram rejected the request");
            return Err(format!("{}.", why.trim_end_matches('.')));
        }
        Ok(answer.get("result").cloned().unwrap_or_default())
    }

    /// Who the bot of `bot_token` is (`getMe`), or what to tell the administrator who gave it.
    pub async fn verify_bot_token(&self, bot_token: &str) -> Result<TelegramBotIdentity, String> {
        if !is_telegram_bot_token(bot_token.trim()) {
            return Err("That does not look like a Telegram bot token. Paste the token @BotFather gave you (digits, a colon, then letters and numbers).".to_owned());
        }
        let refused = "Telegram did not accept this bot token. Check that you copied the full token from @BotFather.";
        let bot = self
            .ask_for_setup(bot_token, "getMe", &json!({}), refused)
            .await?;
        let text = |key: &str| {
            let text = bot.get(key).and_then(Value::as_str).unwrap_or_default();
            text.trim().to_owned()
        };
        let username = text("username");
        if username.is_empty() {
            return Err("Telegram did not return a username for this bot. Check the bot in @BotFather and try again.".to_owned());
        }
        let first_name = Some(text("first_name")).filter(|name| !name.is_empty());
        Ok(TelegramBotIdentity {
            first_name: first_name.unwrap_or_else(|| username.clone()),
            username,
        })
    }

    /// Has Telegram send the bot's messages to `webhook_url` (`setWebhook`), or says what to tell
    /// the administrator.
    pub async fn register_webhook(
        &self,
        bot_token: &str,
        webhook_url: &str,
        secret_token: &str,
    ) -> Result<(), String> {
        let refused = "Telegram did not accept the saved bot token. Update your bot token and try registering the webhook again.";
        let webhook = json!({
            "url": webhook_url,
            "secret_token": secret_token,
            "allowed_updates": ["message"],
        });
        self.ask_for_setup(bot_token, "setWebhook", &webhook, refused)
            .await
            .map(drop)
            .map_err(|why| scrub_telegram_bot_token(&why, secret_token))
    }

    /// Removes the bot's webhook (`deleteWebhook`), or says what to tell the administrator.
    pub async fn delete_webhook(&self, bot_token: &str) -> Result<(), String> {
        let keep = json!({ "drop_pending_updates": false });
        self.ask_for_setup(bot_token, "deleteWebhook", &keep, SAVED_BOT_TOKEN_REFUSED)
            .await
            .map(drop)
    }

    /// How the bot's webhook does (`getWebhookInfo`), or what to tell the administrator.
    pub async fn get_webhook_info(&self, bot_token: &str) -> Result<TelegramWebhookInfo, String> {
        let result = self
            .ask_for_setup(
                bot_token,
                "getWebhookInfo",
                &json!({}),
                SAVED_BOT_TOKEN_REFUSED,
            )
            .await?;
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
    /// When a message that Meta did not take is sent again.
    pub tries: Tries,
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
            tries: WayOut::Message.tries(),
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
        let cleaned: HashMap<String, String> = variables
            .iter()
            .map(|(k, v)| (k.clone(), collapse_whatsapp_whitespace(v)))
            .collect();
        let fitted = fit_whatsapp_template_variables(template_text, &cleaned);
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

        let request = || {
            self.client
                .post(&url)
                .bearer_auth(access_token)
                .json(&payload)
        };
        let answer = self
            .tries
            .answer_unless_busy(
                is_whatsapp_not_now,
                request,
                WEBHOOK_MAX_RESPONSE_BYTES,
                false,
            )
            .await
            .map_err(|unanswered| not_answered("WhatsApp", unanswered))?;
        if !answer.status.is_success() {
            let trimmed_token = access_token.trim();
            let encoded_token = encode_uri_component(trimmed_token);
            let secrets = [trimmed_token, encoded_token.as_str()];
            let mut err = ProviderRefusal {
                provider: "WhatsApp",
                reason_fields: &["/error/message"],
                secrets: &secrets,
                code: meta_error_code(&answer.body),
                scrub_push_tokens: false,
            }
            .read(&answer);
            if let MessagingError::Provider { message, .. } = &mut err {
                if let Some(details) = reason_in_json(&answer.body, &["/error/error_data/details"])
                {
                    let details = scrubbed_provider_text(&details, &secrets);
                    if !details.is_empty() && !message.contains(&details) {
                        if message.is_empty() {
                            *message = details;
                        } else {
                            *message = format!("{message}: {details}");
                        }
                    }
                }
            }
            return Err(err);
        }
        let parsed: Value = serde_json::from_slice(&answer.body).unwrap_or(Value::Null);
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
    use std::sync::{Arc, Mutex};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn telegram_client_validation_api_refusal_missing_username_and_transport_scrubbing(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dead = TelegramClient::new("http://127.0.0.1:1");
        let secret_tok = "999999:SUPER_SECRET_BOT_TOKEN_of_a_bot";

        // A value that is no token
        assert!(dead
            .verify_bot_token("   ")
            .await
            .is_err_and(|e| e.contains("does not look like a Telegram bot token")));

        // Transport errors scrub bot token across all 4 admin methods + call_bot_api
        for res in [
            dead.verify_bot_token(secret_tok).await.map(|_| ()),
            dead.register_webhook(secret_tok, "https://app.test/wh", "sec-1234567890")
                .await,
            dead.delete_webhook(secret_tok).await,
            dead.get_webhook_info(secret_tok).await.map(|_| ()),
            dead.call_bot_api(secret_tok, "getUpdates", &json!({}), Duration::from_secs(1))
                .await
                .map(|_| ())
                .map_err(|error| error.to_string()),
        ] {
            assert!(
                res.is_err_and(|e| !e.contains(secret_tok)),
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
            .is_err_and(|e| e.contains("did not return a username")));
        assert!(client
            .register_webhook(secret_tok, "https://app.test/wh", "sec-1234567890")
            .await
            .is_err_and(|e| e == "bad webhook."));
        assert!(client
            .delete_webhook(secret_tok)
            .await
            .is_err_and(|e| e == "delete err."));
        assert!(client
            .get_webhook_info(secret_tok)
            .await
            .is_err_and(|e| e == SAVED_BOT_TOKEN_REFUSED));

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
            .is_err_and(|e| e.contains("did not accept this bot token")));

        srv.abort();
        fail_srv.abort();
        Ok(())
    }

    #[tokio::test]
    async fn whatsapp_client_collapses_param_whitespace_and_includes_error_data_details(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let captured: Arc<Mutex<Vec<Value>>> = Arc::default();
        let captured_srv = Arc::clone(&captured);
        let secret_token = "EAAG_WHATSAPP_SECRET_TOKEN_21682";

        let app = Router::new().route(
            "/v23.0/phone-ok/messages",
            any(move |Json(body): Json<Value>| {
                let captured = Arc::clone(&captured_srv);
                async move {
                    if let Ok(mut guard) = captured.lock() {
                        guard.push(body);
                    }
                    (
                        StatusCode::OK,
                        Json(json!({ "messages": [{ "id": "wamid.ok.1" }] })),
                    )
                }
            }),
        ).route(
            "/v23.0/phone-err/messages",
            any(move || async move {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({
                        "error": {
                            "message": "(#100) Invalid parameter",
                            "code": 100,
                            "error_data": {
                                "details": format!("Param text invalid for token {secret_token}")
                            }
                        }
                    })),
                )
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = WhatsAppClient::new(&base);
        let vars = HashMap::from([
            (
                "incident_title".to_owned(),
                "Alarm: disk full\n/var\t98%\r\n/tmp     97%".to_owned(),
            ),
            ("project_name".to_owned(), "  \n\t ".to_owned()),
        ]);
        let msg_id = client
            .send_template_message(
                secret_token,
                "phone-ok",
                "+14155550101",
                "oneuptime_created_incident",
                "en",
                "{{incident_title}} in {{project_name}}",
                &["incident_title".to_owned(), "project_name".to_owned()],
                &vars,
            )
            .await?;
        assert_eq!(msg_id, "wamid.ok.1");
        let sent = captured
            .lock()
            .map_err(|_| "lock poisoned")?
            .first()
            .cloned()
            .ok_or("no captured whatsapp payload")?;
        let params = sent
            .pointer("/template/components/0/parameters")
            .and_then(Value::as_array)
            .ok_or("missing parameters")?;
        assert_eq!(params[0]["text"], "Alarm: disk full /var 98% /tmp 97%");
        assert_eq!(params[1]["text"], "");

        // Error response includes error_data.details and scrubs access token.
        let err = client
            .send_template_message(
                secret_token,
                "phone-err",
                "+14155550101",
                "oneuptime_created_incident",
                "en",
                "{{incident_title}}",
                &["incident_title".to_owned()],
                &vars,
            )
            .await
            .err()
            .ok_or("expected whatsapp 400 error")?;
        let rendered = err.to_string();
        assert!(rendered.contains("(#100) Invalid parameter"), "{rendered}");
        assert!(
            rendered.contains("Param text invalid for token"),
            "{rendered}"
        );
        assert!(!rendered.contains(secret_token), "{rendered}");

        srv.abort();
        Ok(())
    }
}
