//! Telegram, WhatsApp Cloud API (`v23.0`), Discord, Expo Push (+ Relay +
//! Receipts), Web Push (strict 5-host allowlist + VAPID ES256), UnifiedPush
//! RFC 8291 + RFC 8188 `aes128gcm` encryption/decryption, and DNS-pinned
//! Outgoing Signed Webhooks.

use aws_lc_rs::aead::{Aad, LessSafeKey, Nonce, UnboundKey, AES_128_GCM};
use aws_lc_rs::agreement::{
    agree, agree_ephemeral, EphemeralPrivateKey, PrivateKey, UnparsedPublicKey, ECDH_P256,
};
use aws_lc_rs::rand::{SecureRandom, SystemRandom};
use aws_lc_rs::signature::{EcdsaKeyPair, KeyPair, ECDSA_P256_SHA256_FIXED_SIGNING};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use hmac::{Hmac, Mac};
use http::{HeaderMap, HeaderValue, StatusCode};
use ou_http_kit::{sign_oneuptime_webhook, verify_sha256_signature, PinnedDnsResolver, SsrfPolicy};
use ou_markdown::{
    fit_push_texts, fit_telegram_message, fit_text_to_length, fit_whatsapp_template_variables,
    MAX_DISCORD_MESSAGE_LENGTH, MAX_PUSH_TEXT_BYTES, TRUNCATED_TEXT_NOTE,
};
use reqwest::{redirect, Client};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::Sha256;
use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;
use thiserror::Error;
use url::Url;

// ============================================================================
// Constants & Errors
// ============================================================================

/// Meta WhatsApp Cloud API version.
pub const WHATSAPP_GRAPH_API_VERSION: &str = "v23.0";
/// Grace window (`5m = 300s`) where unknown WhatsApp status message IDs answer `503`.
pub const WHATSAPP_UNKNOWN_ID_SOFT_WINDOW_SECS: i64 = 5 * 60;
/// Hard ceiling (`10m = 600s`) after which unknown WhatsApp message IDs answer `200`.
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

/// Thin async Telegram Bot API client.
#[derive(Debug, Clone)]
pub struct TelegramClient {
    /// API base URL (`https://api.telegram.org` or local mock server URL).
    pub base_url: String,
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
        let client = Client::builder()
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            base_url: base_url.into(),
            client,
        }
    }

    /// Sends a Telegram message fitted to `4,096` chars (HTML tag-closing or Markdown fallback),
    /// scrubbing `bot_token` from all errors.
    pub async fn send_message(
        &self,
        bot_token: &str,
        chat_id: &str,
        text: &str,
        parse_mode: Option<&str>,
    ) -> Result<i64, MessagingError> {
        let fitted = fit_telegram_message(text, parse_mode);
        let url = format!(
            "{}/bot{}/sendMessage",
            self.base_url.trim_end_matches('/'),
            bot_token.trim()
        );
        let mut payload = json!({
            "chat_id": chat_id,
            "text": fitted.text,
        });
        if let (Some(obj), Some(pm)) = (payload.as_object_mut(), fitted.parse_mode) {
            obj.insert("parse_mode".to_owned(), Value::String(pm));
        }

        let resp = self
            .client
            .post(&url)
            .json(&payload)
            .send()
            .await
            .map_err(|e| {
                MessagingError::Transport(scrub_telegram_bot_token(&e.to_string(), bot_token))
            })?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        let scrubbed = scrub_telegram_bot_token(&body_text, bot_token);
        let parsed: Value = serde_json::from_str(&scrubbed).unwrap_or(Value::Null);
        if !status.is_success() || parsed.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(MessagingError::Provider {
                provider: "Telegram".to_owned(),
                status_code: status.as_u16(),
                message: parsed
                    .get("description")
                    .and_then(Value::as_str)
                    .unwrap_or(&scrubbed)
                    .to_owned(),
            });
        }
        Ok(parsed
            .pointer("/result/message_id")
            .and_then(Value::as_i64)
            .unwrap_or(0))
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

/// Returns HTTP `503` when an unknown WhatsApp message ID arrives within the
/// 5m/10m race window (so Meta retries once the DB insert commits), else `200`.
pub const fn whatsapp_unknown_id_http_status(
    event_age_secs: i64,
    extended_grace: bool,
) -> StatusCode {
    let limit = if extended_grace {
        WHATSAPP_UNKNOWN_ID_HARD_WINDOW_SECS
    } else {
        WHATSAPP_UNKNOWN_ID_SOFT_WINDOW_SECS
    };
    if event_age_secs <= limit {
        StatusCode::SERVICE_UNAVAILABLE
    } else {
        StatusCode::OK
    }
}

/// Verifies Meta's `X-Hub-Signature-256: sha256=<hex>` header over raw request bytes.
pub fn verify_whatsapp_signature(
    app_secret: &str,
    raw_body: &[u8],
    signature_header: &str,
) -> bool {
    verify_sha256_signature(app_secret, raw_body, signature_header)
}

/// WhatsApp Cloud API `v23.0` client.
#[derive(Debug, Clone)]
pub struct WhatsAppClient {
    /// Graph API base URL (`https://graph.facebook.com` or mock server URL).
    pub base_url: String,
    client: Client,
}

impl Default for WhatsAppClient {
    fn default() -> Self {
        Self::new("https://graph.facebook.com")
    }
}

impl WhatsAppClient {
    /// Creates a non-redirecting WhatsApp Cloud API client.
    pub fn new(base_url: impl Into<String>) -> Self {
        let client = Client::builder()
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            base_url: base_url.into(),
            client,
        }
    }

    /// Sends a `v23.0` template message, automatically fitting non-link variables
    /// to `1,024` chars while keeping `http(s)://` links intact.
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
        let params: Vec<Value> = ordered_param_names
            .iter()
            .map(|name| {
                json!({
                    "type": "text",
                    "text": fitted.get(name).cloned().unwrap_or_default()
                })
            })
            .collect();

        let url = format!(
            "{}/{WHATSAPP_GRAPH_API_VERSION}/{}/messages",
            self.base_url.trim_end_matches('/'),
            phone_number_id.trim()
        );
        let payload = json!({
            "messaging_product": "whatsapp",
            "to": to,
            "type": "template",
            "template": {
                "name": template_name,
                "language": { "code": language_code },
                "components": [{ "type": "body", "parameters": params }]
            }
        });

        let resp = self
            .client
            .post(&url)
            .bearer_auth(access_token)
            .json(&payload)
            .send()
            .await
            .map_err(|e| MessagingError::Transport(e.to_string()))?;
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
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let lower = host.to_ascii_lowercase();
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
    let client = Client::builder()
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap_or_else(|_| Client::new());
    let resp = client
        .post(webhook_url)
        .json(&json!({ "content": fitted }))
        .send()
        .await
        .map_err(|e| MessagingError::Transport(e.to_string()))?;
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
    /// Optional custom critical sound filename (e.g. `critical.wav`).
    #[serde(default)]
    pub sound_name: Option<String>,
    /// Critical volume (`0.1..=1.0`, default `1.0`).
    #[serde(default)]
    pub volume: Option<f32>,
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
    /// HTTP 410 Gone — device/relay registration must be deactivated.
    GoneDeactivate(String),
    /// HTTP 422 Unprocessable Entity — payload/token rejected permanently.
    InvalidPayload(String),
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

/// Scrubs all `ExponentPushToken[...]` and `ExpoPushToken[...]` strings in `O(n)`.
pub fn scrub_expo_push_tokens(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut cursor = 0usize;
    let prefixes = ["ExponentPushToken[", "ExpoPushToken["];

    while cursor < text.len() {
        let next_match = prefixes
            .iter()
            .filter_map(|&p| text[cursor..].find(p).map(|rel| (cursor + rel, p.len())))
            .min_by_key(|&(pos, _)| pos);
        let Some((start, plen)) = next_match else {
            out.push_str(&text[cursor..]);
            break;
        };
        out.push_str(&text[cursor..start]);
        let after_open = start + plen;
        if let Some(rel_close) = text[after_open..].find(']') {
            out.push_str("[REDACTED_EXPO_TOKEN]");
            cursor = after_open + rel_close + 1;
        } else {
            out.push_str(&text[start..after_open]);
            cursor = after_open;
        }
    }
    out
}

/// Builds the platform-split Expo push JSON payload (critical vs standard iOS/Android).
pub fn build_expo_message_json(target: &ExpoPushTarget) -> Value {
    let mut fields = vec![target.title.clone(), target.body.clone()];
    if let Some(u) = &target.url {
        fields.push(u.clone());
    }
    let fitted = fit_push_texts(&fields, MAX_PUSH_TEXT_BYTES);
    let mut msg = match target.level {
        PushDeliveryLevel::Critical => {
            let vol = target.volume.unwrap_or(1.0).clamp(0.1, 1.0);
            let sound_name = target.sound_name.as_deref().unwrap_or("default");
            json!({
                "to": target.to,
                "title": fitted[0],
                "body": fitted[1],
                "priority": "high",
                "channelId": "on-call-critical-alerts",
                "interruptionLevel": "critical",
                "sound": {
                    "critical": true,
                    "name": sound_name,
                    "volume": vol
                }
            })
        }
        PushDeliveryLevel::Standard => json!({
            "to": target.to,
            "title": fitted[0],
            "body": fitted[1],
            "priority": "high",
            "channelId": "default",
            "interruptionLevel": "active",
            "sound": "default"
        }),
    };
    if let (Some(obj), Some(u)) = (msg.as_object_mut(), fitted.get(2)) {
        obj.insert("data".to_owned(), json!({ "url": u }));
    }
    msg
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
        let client = Client::builder()
            .redirect(redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            send_url: send_url.into(),
            receipts_url: receipts_url.into(),
            access_token,
            client,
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
            let resp = req
                .send()
                .await
                .map_err(|e| MessagingError::Transport(scrub_expo_push_tokens(&e.to_string())))?;
            let status = resp.status().as_u16();
            let body_text = scrub_expo_push_tokens(&resp.text().await.unwrap_or_default());
            if status == 410 {
                return Ok(ExpoRelayOutcome::GoneDeactivate(body_text));
            }
            if status == 422 {
                return Ok(ExpoRelayOutcome::InvalidPayload(body_text));
            }
            if !(200..300).contains(&status) {
                return Err(MessagingError::Provider {
                    provider: "ExpoPush".to_owned(),
                    status_code: status,
                    message: body_text,
                });
            }
            let parsed: Value = serde_json::from_str(&body_text).unwrap_or(Value::Null);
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
                            .map(str::to_owned),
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
            let resp = req
                .send()
                .await
                .map_err(|e| MessagingError::Transport(scrub_expo_push_tokens(&e.to_string())))?;
            let status = resp.status();
            let text = scrub_expo_push_tokens(&resp.text().await.unwrap_or_default());
            if !status.is_success() {
                return Err(MessagingError::Provider {
                    provider: "ExpoReceipts".to_owned(),
                    status_code: status.as_u16(),
                    message: text,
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
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let lower = host.trim_end_matches('.').to_ascii_lowercase();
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
        .map_err(|e| MessagingError::Crypto(format!("VAPID sign failed: {e}")))?;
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

    let client = Client::builder()
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap_or_else(|_| Client::new());
    let resp = client
        .post(endpoint)
        .header(http::header::AUTHORIZATION, auth_header)
        .header(http::header::CONTENT_ENCODING, "aes128gcm")
        .header(http::header::CONTENT_TYPE, "application/octet-stream")
        .header("ttl", "86400")
        .body(encrypted)
        .send()
        .await
        .map_err(|e| MessagingError::Transport(e.to_string()))?;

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
        let private_key = PrivateKey::generate(&ECDH_P256)
            .map_err(|e| MessagingError::Crypto(format!("P-256 keygen failed: {e}")))?;
        let public_key = private_key
            .compute_public_key()
            .map_err(|e| MessagingError::Crypto(format!("P-256 pubkey failed: {e}")))?
            .as_ref()
            .to_vec();
        let rng = SystemRandom::new();
        let mut auth_secret = [0u8; AUTH_SECRET_LEN];
        rng.fill(&mut auth_secret)
            .map_err(|e| MessagingError::Crypto(format!("RNG failed: {e}")))?;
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

        let unbound = UnboundKey::new(&AES_128_GCM, &cek)
            .map_err(|e| MessagingError::Crypto(format!("AES-128-GCM key error: {e}")))?;
        let key = LessSafeKey::new(unbound);
        let nonce = Nonce::assume_unique_for_key(nonce_bytes);
        let decrypted = key
            .open_in_place(nonce, Aad::empty(), &mut buf)
            .map_err(|_| MessagingError::Crypto("AES-128-GCM authentication failed".to_owned()))?;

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

fn hkdf_extract_sha256(salt: &[u8], ikm: &[u8]) -> [u8; 32] {
    let mut mac = match Hmac::<Sha256>::new_from_slice(salt) {
        Ok(m) => m,
        Err(_) => return [0u8; 32],
    };
    mac.update(ikm);
    let mut out = [0u8; 32];
    out.copy_from_slice(&mac.finalize().into_bytes());
    out
}

fn hkdf_expand_sha256(prk: &[u8], info: &[u8], len: usize) -> Vec<u8> {
    let mut mac = match Hmac::<Sha256>::new_from_slice(prk) {
        Ok(m) => m,
        Err(_) => return vec![0u8; len],
    };
    mac.update(info);
    mac.update(&[0x01]);
    mac.finalize().into_bytes()[..len].to_vec()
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
    let ikm = hkdf_expand_sha256(&prk_key, &key_info, 32);

    let prk = hkdf_extract_sha256(salt, &ikm);
    let cek_vec = hkdf_expand_sha256(&prk, CEK_INFO, 16);
    let nonce_vec = hkdf_expand_sha256(&prk, NONCE_INFO, 12);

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
    let probe = EphemeralPrivateKey::generate(&ECDH_P256, &rng)
        .map_err(|e| MessagingError::Crypto(format!("probe keygen failed: {e}")))?;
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
            rng.fill(&mut s)
                .map_err(|e| MessagingError::Crypto(format!("salt RNG failed: {e}")))?;
            s
        }
    };

    let as_ephem = EphemeralPrivateKey::generate(&ECDH_P256, &rng)
        .map_err(|e| MessagingError::Crypto(format!("ECDH keygen failed: {e}")))?;
    let as_pub = as_ephem
        .compute_public_key()
        .map_err(|e| MessagingError::Crypto(format!("ECDH pubkey failed: {e}")))?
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
    let unbound = UnboundKey::new(&AES_128_GCM, &cek)
        .map_err(|e| MessagingError::Crypto(format!("AES-128-GCM key error: {e}")))?;
    let key = LessSafeKey::new(unbound);
    let nonce = Nonce::assume_unique_for_key(nonce_bytes);
    key.seal_in_place_append_tag(nonce, Aad::empty(), &mut in_out)
        .map_err(|_| MessagingError::Crypto("AES-128-GCM encryption failed".to_owned()))?;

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
    let client = Client::builder()
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .unwrap_or_else(|_| Client::new());
    let resp = client
        .post(&subscription.endpoint)
        .header(http::header::CONTENT_ENCODING, "aes128gcm")
        .header(http::header::CONTENT_TYPE, "application/octet-stream")
        .header("ttl", "86400")
        .header("urgency", urgency)
        .body(ciphertext)
        .send()
        .await
        .map_err(|e| MessagingError::Transport(e.to_string()))?;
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
}

/// Sends an outgoing webhook signed with `X-OneUptime-Signature: sha256=<hex>`,
/// validated and DNS-pinned via `ou-http-kit` (`SsrfPolicy` + `PinnedDnsResolver`),
/// attempting up to 3 tries (`[1s, 2s]` default delays) retrying ONLY transport /
/// connection errors and `429 | 5xx` (never `400`/`401`/`403`/`404`).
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
    let validated = policy
        .validate_url_and_ips(raw_url, &resolved_ips)
        .map_err(|e| MessagingError::SsrfBlocked(e.to_string()))?;

    let host = validated
        .host_str()
        .unwrap_or("")
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_owned();

    let mut builder = Client::builder()
        .redirect(redirect::Policy::none())
        .timeout(Duration::from_secs(15));
    if !resolved_ips.is_empty() && host.parse::<IpAddr>().is_err() {
        builder = builder.dns_resolver(Arc::new(PinnedDnsResolver::new(host, resolved_ips)));
    }
    let client = builder
        .build()
        .map_err(|e| MessagingError::Transport(e.to_string()))?;

    let body = payload.to_string();
    let mut headers = HeaderMap::new();
    headers.insert(
        http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    if let Some(sec) = secret.filter(|s| !s.is_empty()) {
        let sig = sign_oneuptime_webhook(sec, body.as_bytes());
        headers.insert(
            http::header::HeaderName::from_static("x-oneuptime-signature"),
            HeaderValue::from_str(&sig).map_err(|e| MessagingError::Validation(e.to_string()))?,
        );
    }
    if let Some(ev) = event_type.filter(|s| !s.is_empty()) {
        headers.insert(
            http::header::HeaderName::from_static("x-oneuptime-event"),
            HeaderValue::from_str(ev).map_err(|e| MessagingError::Validation(e.to_string()))?,
        );
    }

    let mut attempts = 0u32;
    let mut last_status = None;
    let mut last_err = None;

    for attempt in 0..3u32 {
        if attempt > 0 {
            tokio::time::sleep(retry_delays[(attempt - 1) as usize]).await;
        }
        attempts += 1;
        match client
            .post(validated.clone())
            .headers(headers.clone())
            .body(body.clone())
            .send()
            .await
        {
            Ok(resp) => {
                let code = resp.status().as_u16();
                last_status = Some(code);
                if resp.status().is_success() {
                    return Ok(SignedWebhookDelivery {
                        delivered: true,
                        status_code: Some(code),
                        attempts,
                        error: None,
                    });
                }
                last_err = Some(format!("HTTP {code}"));
                // Retry ONLY 429 or 5xx!
                if code != 429 && code < 500 {
                    break;
                }
            }
            Err(err) => {
                last_status = None;
                last_err = Some(err.to_string());
            }
        }
    }

    Ok(SignedWebhookDelivery {
        delivered: false,
        status_code: last_status,
        attempts,
        error: last_err,
    })
}
