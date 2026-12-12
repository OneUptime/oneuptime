//! Email delivery engine, all 7 transports (SMTP + XOAUTH2, Amazon SES v2 SigV4,
//! Microsoft Graph, Mailgun, Postmark, Resend, SendGrid), Minijinja template
//! engine, inline-image refusal fallback, delivery event webhook verifiers,
//! BroadcastEmail (batches of 100), and SubscriberNotificationPreview.

use async_trait::async_trait;
use aws_lc_rs::hmac as lc_hmac;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::signature::{
    RsaKeyPair, UnparsedPublicKey, ECDSA_P256_SHA256_ASN1,
    RSA_PKCS1_2048_8192_SHA1_FOR_LEGACY_USE_ONLY, RSA_PKCS1_2048_8192_SHA256, RSA_PKCS1_SHA256,
};
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use chrono::{DateTime, Utc};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use minijinja::{Environment, Value as JinjaValue};
use ou_cache::CacheBackend;
use ou_http_kit::{parse_retry_after, verify_standard_webhook, DEFAULT_TIMESTAMP_TOLERANCE_SECS};
use ou_markdown::{
    safe_html_escape, EmailInlineImage, EmailInlineImages, EmailLogo, EmailOwnImage,
    EmailPlainText, EmailSize, MAX_EMAIL_BYTES,
};
use parking_lot::Mutex;
use reqwest::{redirect, Client};
use rustls::{ClientConfig, RootCertStore};
use rustls_pki_types::ServerName;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::time::{timeout_at, Instant};
use tokio_rustls::TlsConnector;
use url::Url;
use uuid::Uuid;

// ============================================================================
// Constants & Errors
// ============================================================================

/// Default HTTP mail provider max attempts (initial + 3 retries).
pub const HTTP_MAIL_MAX_ATTEMPTS: u32 = 4;
/// Maximum `Retry-After` honored by `HttpMailApi` (`60s`).
pub const HTTP_MAIL_MAX_RETRY_WAIT_SECS: u64 = 60;
/// Maximum recipients per `BroadcastEmail` batch (`100`).
pub const BROADCAST_EMAIL_BATCH_SIZE: usize = 100;
/// Maximum provider detail length recorded in email logs.
pub const MAX_PROVIDER_DETAIL_LENGTH: usize = 500;
/// Maximum signed header/key text length accepted by webhook verifiers.
const MAX_SIGNED_TEXT_LENGTH: usize = 4_096;

/// Errors returned by the email engine and transports.
#[derive(Debug, Error)]
pub enum EmailError {
    /// Template rendering error.
    #[error("email template error: {0}")]
    Template(String),
    /// Invalid configuration or request payload.
    #[error("invalid email input: {0}")]
    Validation(String),
    /// Provider HTTP API returned an error response.
    #[error("{provider} mail error: {message}")]
    Provider {
        /// Provider name (e.g. `SendGrid`, `AmazonSES`).
        provider: String,
        /// HTTP status code when received.
        status_code: Option<u16>,
        /// Scrubbed error message.
        message: String,
        /// Whether retrying the request may succeed.
        is_retryable: bool,
        /// Server-requested `Retry-After` seconds, if any.
        retry_after_secs: Option<u64>,
        /// Whether the refusal explicitly named inline images / message size.
        refused_inline_images: bool,
    },
    /// SMTP wire protocol error.
    #[error("SMTP error ({response_code:?}): {message}")]
    Smtp {
        /// Numeric SMTP reply code (e.g. `552`).
        response_code: Option<u16>,
        /// Raw SMTP server response line.
        response: String,
        /// Human-readable error detail.
        message: String,
        /// Whether the refusal matched RFC 3463 image/size refusal rules.
        refused_inline_images: bool,
    },
    /// SMTP OAuth2 token acquisition failed.
    #[error("SMTP OAuth error: {0}")]
    OAuth(String),
    /// Transport or network I/O error.
    #[error("email transport error: {0}")]
    Transport(String),
}

impl EmailError {
    /// Returns `true` when this failure indicates the provider refused inline images.
    pub const fn refused_inline_images(&self) -> bool {
        match self {
            Self::Provider {
                refused_inline_images,
                ..
            }
            | Self::Smtp {
                refused_inline_images,
                ..
            } => *refused_inline_images,
            _ => false,
        }
    }
}

/// Generic email payload passed to transports.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EmailMessage {
    /// Recipient address.
    pub to: String,
    /// Sender email address.
    pub from_email: String,
    /// Optional sender display name.
    pub from_name: Option<String>,
    /// Optional reply-to address.
    pub reply_to: Option<String>,
    /// Email subject line.
    pub subject: String,
    /// HTML body (may contain `cid:` or `data:` images).
    pub html: String,
    /// Plain-text body for `multipart/alternative` (auto-generated if `None`).
    pub text: Option<String>,
    /// Inline CID images attached to this email.
    pub inline_images: Vec<EmailInlineImage>,
    /// Regular non-inline file attachments.
    pub attachments: Vec<EmailFileAttachment>,
    /// Optional custom headers (e.g. `List-Unsubscribe`).
    pub headers: BTreeMap<String, String>,
    /// Optional idempotency key (used by Resend).
    pub idempotency_key: Option<String>,
}

/// Non-inline file attachment carried by an email.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailFileAttachment {
    /// Attachment file name.
    pub file_name: String,
    /// Attachment MIME content type.
    pub mime_type: String,
    /// Standard base64-encoded file bytes.
    pub base64: String,
}

/// Outcome of delivering an email.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailSendResult {
    /// Provider message identifier, when returned.
    pub message_id: Option<String>,
    /// True when the email succeeded on its retry after stripping inline images.
    pub sent_without_images: bool,
    /// Optional operator warning (e.g. why inline images were omitted).
    pub warning: Option<String>,
}

// ============================================================================
// 1. Minijinja Template Engine & SubscriberNotificationPreview
// ============================================================================

/// Email template renderer matching OneUptime Handlebars helpers (`ifCond`,
/// `ifNotCond`, `concat`, `brandName`, `t`, `emailStart`, `emailEnd`).
#[derive(Debug)]
pub struct EmailTemplateEngine {
    translations: HashMap<String, HashMap<String, String>>,
}

impl Default for EmailTemplateEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl EmailTemplateEngine {
    /// Creates an engine with default English fallback translations.
    pub fn new() -> Self {
        Self {
            translations: HashMap::new(),
        }
    }

    /// Registers a locale translation map (`locale -> { key -> template }`).
    pub fn add_locale(&mut self, locale: impl Into<String>, entries: HashMap<String, String>) {
        self.translations.insert(locale.into(), entries);
    }

    /// Renders a Minijinja email template with OneUptime helpers and returns
    /// `(html, plain_text)` for `multipart/alternative` delivery.
    pub fn render(
        &self,
        template_source: &str,
        vars: &Value,
        locale: Option<&str>,
    ) -> Result<(String, String), EmailError> {
        let mut env = Environment::new();
        env.set_auto_escape_callback(|_| minijinja::AutoEscape::Html);
        let locale_map = locale
            .and_then(|l| self.translations.get(l))
            .cloned()
            .unwrap_or_default();

        env.add_function(
            "ifCond",
            |a: JinjaValue, rest: minijinja::value::Rest<JinjaValue>| -> bool {
                match rest.0.as_slice() {
                    [b] => a == *b,
                    [op, b] => match op.to_string().as_str() {
                        "==" | "===" => a == *b,
                        "!=" | "!==" => a != *b,
                        "<" => a < *b,
                        "<=" => a <= *b,
                        ">" => a > *b,
                        ">=" => a >= *b,
                        "&&" => a.is_true() && b.is_true(),
                        "||" => a.is_true() || b.is_true(),
                        _ => false,
                    },
                    _ => false,
                }
            },
        );
        env.add_function("ifNotCond", |a: JinjaValue, b: JinjaValue| -> bool {
            a != b
        });
        env.add_function(
            "concat",
            |parts: minijinja::value::Rest<JinjaValue>| -> String {
                // A null or undefined part is written as nothing, as Node's
                // `concat` helper writes it (Notification/Utils/Handlebars.ts).
                parts
                    .0
                    .iter()
                    .filter(|part| !part.is_none() && !part.is_undefined())
                    .map(ToString::to_string)
                    .collect()
            },
        );
        env.add_function(
            "brandName",
            |rest: minijinja::value::Rest<JinjaValue>| -> String {
                match rest.0.first().map(ToString::to_string) {
                    Some(s) if !s.trim().is_empty() && s.trim() != "none" => s.trim().to_owned(),
                    _ => "OneUptime".to_owned(),
                }
            },
        );
        env.add_function(
            "t",
            move |key: String, rest: minijinja::value::Rest<JinjaValue>| -> String {
                let mut text = locale_map.get(&key).cloned().unwrap_or(key);
                // `{{name}}` placeholders are filled from a map argument; any
                // other argument (a number, none) has no names to fill.
                let params = rest.0.first().cloned().unwrap_or_default();
                for name in params.try_iter().into_iter().flatten() {
                    let value = params.get_item(&name).unwrap_or_default();
                    text = text.replace(&format!("{{{{{name}}}}}"), &value.to_string());
                }
                text
            },
        );
        env.add_function(
            "emailStart",
            |rest: minijinja::value::Rest<JinjaValue>| -> JinjaValue {
                let name = rest
                    .0
                    .first()
                    .map(ToString::to_string)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "OneUptime".to_owned());
                let include_logo = rest.0.get(1).map(|v| v.is_true()).unwrap_or(true);
                let esc_name = safe_html_escape(&name);
                let logo_html = if include_logo {
                    format!(
                        r#"<img src="{}" alt="{esc_name}" width="32" height="32" /><span aria-hidden="true">{esc_name}</span>"#,
                        EmailLogo::data_url()
                    )
                } else {
                    format!("<span>{esc_name}</span>")
                };
                JinjaValue::from_safe_string(format!(
                    r#"<!DOCTYPE html><html><head><meta charset="utf-8" /></head><body><header>{logo_html}</header><main>"#
                ))
            },
        );
        env.add_function(
            "emailEnd",
            |rest: minijinja::value::Rest<JinjaValue>| -> JinjaValue {
                let footer = rest
                    .0
                    .first()
                    .map(ToString::to_string)
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| "Powered by OneUptime".to_owned());
                let f = safe_html_escape(&footer);
                JinjaValue::from_safe_string(format!(
                    "</main><footer><p>{f}</p></footer></body></html>"
                ))
            },
        );

        // Parsing and rendering fail the same way: a template the engine
        // cannot use, said as a template error.
        let html = env
            .render_str(template_source, vars)
            .map_err(|e| EmailError::Template(e.to_string()))?;
        let plain = EmailPlainText::from_html(&html, None);
        Ok((html, plain))
    }
}

/// Preview output produced for status-page subscriber notification templates.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriberNotificationPreview {
    /// Rendered email subject line.
    pub subject: String,
    /// Rendered safe HTML body (with inline logo preview intact as `data:` URI).
    pub html: String,
    /// Rendered plain-text body.
    pub plain_text: String,
}

/// Renders a subscriber notification preview safely (plain strings are auto-escaped).
pub fn render_subscriber_notification_preview(
    engine: &EmailTemplateEngine,
    subject_template: &str,
    body_template: &str,
    vars: &Value,
    locale: Option<&str>,
) -> Result<SubscriberNotificationPreview, EmailError> {
    let (subject_raw, _) = engine.render(subject_template, vars, locale)?;
    let (html, plain_text) = engine.render(body_template, vars, locale)?;
    Ok(SubscriberNotificationPreview {
        subject: subject_raw.trim().to_owned(),
        html,
        plain_text,
    })
}

// ============================================================================
// 2. InlineImageRefusal Matchers (All 7 Providers) & Retry-Once Fallback
// ============================================================================

const ATTACHMENT_OR_SIZE_WORDS: &[&str] = &[
    "attachment",
    "content_id",
    "contentid",
    "content id",
    "inline",
    "too large",
    "too big",
    "size",
    "length",
    "exceeds",
];

fn names_attachment_or_size(words: &str) -> bool {
    let lower = words.to_ascii_lowercase();
    ATTACHMENT_OR_SIZE_WORDS.iter().any(|w| lower.contains(w))
}

/// Exact provider-specific inline-image refusal detectors (`InlineImageRefusal.ts`).
#[derive(Debug)]
pub struct InlineImageRefusal;

impl InlineImageRefusal {
    /// SendGrid: HTTP 413, or HTTP 400 with error field `"attachments"` or `"attachments.*"`.
    pub fn is_sendgrid_refusal(status_code: Option<u16>, error_fields: &[String]) -> bool {
        if status_code == Some(413) {
            return true;
        }
        status_code == Some(400)
            && error_fields
                .iter()
                .any(|f| f == "attachments" || f.starts_with("attachments."))
    }

    /// Microsoft Graph: HTTP 413, or HTTP 400 mentioning attachment/contentBytes/contentId/isInline/MessageSizeExceeded.
    pub fn is_microsoft_graph_refusal(status_code: u16, error_detail: &str) -> bool {
        if status_code == 413 {
            return true;
        }
        if status_code != 400 {
            return false;
        }
        let lower = error_detail.to_ascii_lowercase();
        [
            "attachment",
            "contentbytes",
            "contentid",
            "isinline",
            "messagesizeexceeded",
        ]
        .iter()
        .any(|k| lower.contains(k))
    }

    /// Amazon SES: HTTP 413, `RequestEntityTooLargeException`, or HTTP 400 `MessageRejected` naming attachment/size.
    pub fn is_amazon_ses_refusal(status_code: u16, error_code: &str, message: &str) -> bool {
        if status_code == 413 || error_code == "RequestEntityTooLargeException" {
            return true;
        }
        status_code == 400 && error_code == "MessageRejected" && names_attachment_or_size(message)
    }

    /// Mailgun: HTTP 413, or HTTP 400 naming attachment/size.
    pub fn is_mailgun_refusal(status_code: u16, message: &str) -> bool {
        status_code == 413 || (status_code == 400 && names_attachment_or_size(message))
    }

    /// Postmark: HTTP 413, `ErrorCode 411`, or HTTP 422 `ErrorCode 300` naming attachment/size.
    pub fn is_postmark_refusal(status_code: u16, error_code: Option<i64>, message: &str) -> bool {
        if status_code == 413 || error_code == Some(411) {
            return true;
        }
        status_code == 422 && error_code == Some(300) && names_attachment_or_size(message)
    }

    /// Resend: HTTP 413, `invalid_attachment`, or HTTP 400/422 naming attachment/size.
    pub fn is_resend_refusal(status_code: u16, error_name: &str, message: &str) -> bool {
        if status_code == 413 || error_name == "invalid_attachment" {
            return true;
        }
        matches!(status_code, 400 | 422) && names_attachment_or_size(message)
    }

    /// SMTP RFC 3463: enhanced status `5.2.3`, `5.3.4`, `5.6.x` -> true;
    /// any other enhanced status (such as `552 5.2.2` full mailbox!) -> false;
    /// reply with NO enhanced status -> true only if numeric code is `552`.
    pub fn is_smtp_refusal(response_code: Option<u16>, response: &str) -> bool {
        if let Some((class, subject, detail)) = parse_smtp_enhanced_status(response) {
            return class == 5
                && ((subject == 2 && detail == 3)
                    || (subject == 3 && detail == 4)
                    || subject == 6);
        }
        response_code == Some(552)
    }
}

fn parse_smtp_enhanced_status(response: &str) -> Option<(u16, u16, u16)> {
    let line = response.lines().next().unwrap_or(response).trim_start();
    let bytes = line.as_bytes();
    if bytes.len() < 9
        || !bytes[0].is_ascii_digit()
        || !bytes[1].is_ascii_digit()
        || !bytes[2].is_ascii_digit()
        || !matches!(bytes[3], b' ' | b'-')
    {
        return None;
    }
    let rest = &line[4..];
    let token = rest.split_whitespace().next()?;
    let mut parts = token.split('.');
    let class_str = parts.next()?;
    let subject_str = parts.next()?;
    let detail_str = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    if class_str.len() != 1
        || !(1..=3).contains(&subject_str.len())
        || !(1..=3).contains(&detail_str.len())
    {
        return None;
    }
    let class: u16 = class_str.parse().ok()?;
    if !matches!(class, 2 | 4 | 5) {
        return None;
    }
    let subject: u16 = subject_str.parse().ok()?;
    let detail: u16 = detail_str.parse().ok()?;
    Some((class, subject, detail))
}

/// Abstract email transport implemented by all 7 providers.
#[async_trait]
pub trait MailTransport: Send + Sync + std::fmt::Debug {
    /// Provider display name.
    fn provider_name(&self) -> &'static str;
    /// Sends a single prepared email message.
    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError>;
}

/// The longest provider message id kept (Node's `MAX_PROVIDER_MESSAGE_ID_LENGTH`).
const MAX_PROVIDER_MESSAGE_ID_LENGTH: usize = 250;

/// A provider's message id as the Email Log keeps it, so a delivery event can find
/// its email (Node's `MailProviderMessageId.normalize`): trimmed, without the angle
/// brackets a Message-ID is written in, and `None` for anything that cannot be an
/// id (empty, longer than 250 UTF-16 units, or with a space in it).
fn normalize_message_id(value: &str) -> Option<String> {
    let mut id = value.trim();
    if id.starts_with('<') && id.ends_with('>') {
        id = id.get(1..id.len() - 1).unwrap_or_default().trim();
    }
    let usable = !id.is_empty()
        && id.encode_utf16().count() <= MAX_PROVIDER_MESSAGE_ID_LENGTH
        && !id.chars().any(char::is_whitespace);
    usable.then(|| id.to_owned())
}

/// The id under `field` of a provider's JSON answer (Node's
/// `MailProviderMessageId.fromJsonAnswer`): Postmark's `MessageID`, Resend's `id`.
fn json_answer_message_id(body: &str, field: &str) -> Option<String> {
    let answer: Value = serde_json::from_str(body).ok()?;
    normalize_message_id(answer.get(field)?.as_str()?)
}

/// The id an SMTP server's answer to the email names it by, else the Message-ID it
/// was sent with (Node's `MailProviderMessageId.fromSmtpAnswer`): `250 Ok: queued
/// as <id>` (SendGrid, Postmark, Postfix) or Amazon SES's `250 Ok <id>`.
fn smtp_answer_message_id(reply: &str, sent_message_id: &str) -> Option<String> {
    let reply = reply.trim();
    queued_as_id(reply)
        .or_else(|| amazon_ses_smtp_id(reply))
        .and_then(normalize_message_id)
        .or_else(|| normalize_message_id(sent_message_id))
}

/// The id after the first `queued as` (any case) that is followed by one, as
/// Node's `/queued as\s+<?([^\s<>]+)>?/i` finds it.
fn queued_as_id(reply: &str) -> Option<&str> {
    let lower = reply.to_ascii_lowercase();
    lower.match_indices("queued as").find_map(|(at, phrase)| {
        let after = &reply[at + phrase.len()..];
        let spaced = after.trim_start();
        if spaced.len() == after.len() {
            return None;
        }
        let id = spaced.strip_prefix('<').unwrap_or(spaced);
        let end = id
            .find(|c: char| c.is_whitespace() || c == '<' || c == '>')
            .unwrap_or(id.len());
        (end > 0).then(|| &id[..end])
    })
}

/// Amazon SES's `250 Ok 0100018c...-000000` id, as Node's
/// `/^250 Ok ([0-9a-f]{16}-[0-9a-f-]{20,})$/i` reads it.
fn amazon_ses_smtp_id(reply: &str) -> Option<&str> {
    let prefix = reply.get(..7)?;
    let id = &reply[7..];
    let (head, tail) = id.split_at_checked(16)?;
    let tail = tail.strip_prefix('-')?;
    let hex = |c: char| c.is_ascii_hexdigit();
    let well_formed = prefix.eq_ignore_ascii_case("250 ok ")
        && head.chars().all(hex)
        && tail.len() >= 20
        && tail.chars().all(|c| hex(c) || c == '-');
    well_formed.then_some(id)
}

/// Prepares HTML/CID attachments within `MAX_EMAIL_BYTES`, sends through `transport`,
/// and if the provider refuses the inline images the email carried
/// (`refused_inline_images == true`), strips them all (`EmailInlineImages::leave_out`)
/// and retries ONCE. An email that carried no inline images is not sent again:
/// leaving out images it never had would not change the answer (Node's
/// `MailService.sendEvenWithoutImages`).
pub async fn send_even_without_images(
    transport: &dyn MailTransport,
    raw_message: &EmailMessage,
    carried_logos: &[EmailOwnImage],
) -> Result<EmailSendResult, EmailError> {
    let fitted = EmailSize::attach_within_limit(&raw_message.html, MAX_EMAIL_BYTES, carried_logos);
    let mut first = raw_message.clone();
    first.html = fitted.html;
    if !fitted.inline_images.is_empty() {
        first.inline_images = fitted.inline_images;
    }
    if first.text.is_none() {
        first.text = Some(EmailPlainText::from_html(&first.html, None));
    }

    match transport.send_mail(&first).await {
        Ok(message_id) => Ok(EmailSendResult {
            message_id,
            sent_without_images: false,
            warning: None,
        }),
        Err(err) if err.refused_inline_images() && !first.inline_images.is_empty() => {
            let reason = err.to_string();
            // Every inline `data:` image, the logo included, becomes a short note.
            let stripped_html = EmailInlineImages::leave_out(&raw_message.html);
            let plain = EmailPlainText::from_html(&stripped_html, None);
            let mut retry_msg = raw_message.clone();
            retry_msg.html = stripped_html;
            retry_msg.text = Some(plain);
            retry_msg.inline_images.clear();

            let message_id = transport.send_mail(&retry_msg).await?;
            Ok(EmailSendResult {
                message_id,
                sent_without_images: true,
                warning: Some(format!(
                    "Sent without inline images because {} refused them: {reason}",
                    transport.provider_name()
                )),
            })
        }
        Err(err) => Err(err),
    }
}

// ============================================================================
// 3. HttpMailApi (4 attempts, 408|429|5xx, Retry-After <= 60s, Secret Scrubbing)
// ============================================================================

/// Shared HTTP mail retry, concurrency slot, and secret-scrubbing engine.
#[derive(Debug, Clone)]
pub struct HttpMailApi {
    client: Client,
    /// Total attempts (default `4`).
    pub max_attempts: u32,
    /// Base backoff delay between retries.
    pub base_delay: Duration,
    /// Maximum wait honored for `Retry-After` or backoff (default `60s`).
    pub max_retry_wait: Duration,
    /// Per-config concurrency gates (`slot_key -> Semaphore`).
    slots: Arc<Mutex<HashMap<String, Arc<Semaphore>>>>,
    /// Max concurrent sends per config slot (default `10`).
    pub max_in_flight_per_config: usize,
}

impl Default for HttpMailApi {
    fn default() -> Self {
        Self::new(Duration::from_secs(60))
    }
}

/// A non-redirecting HTTP client with `timeout`, as every mail provider call uses.
///
/// reqwest's builder fails only when its TLS backend cannot start; `Client::default()`
/// (`Client::new()`) fails the same way, so it is the fallback without a second path.
fn no_redirect_client(timeout: Duration) -> Client {
    Client::builder()
        .redirect(redirect::Policy::none())
        .timeout(timeout)
        .build()
        .unwrap_or_default()
}

/// Cuts `text` to at most `max_units` UTF-16 code units, as JavaScript's
/// `slice(0, max_units)` counts them, and marks the cut with `…`.
fn cut_to_utf16_units(text: String, max_units: usize) -> String {
    let mut units = 0usize;
    for (index, ch) in text.char_indices() {
        units += ch.len_utf16();
        if units > max_units {
            return format!("{}…", &text[..index]);
        }
    }
    text
}

impl HttpMailApi {
    /// Builds a non-redirecting HTTP client for mail provider APIs.
    pub fn new(timeout: Duration) -> Self {
        Self {
            client: no_redirect_client(timeout),
            max_attempts: HTTP_MAIL_MAX_ATTEMPTS,
            base_delay: Duration::from_millis(200),
            max_retry_wait: Duration::from_secs(HTTP_MAIL_MAX_RETRY_WAIT_SECS),
            slots: Arc::new(Mutex::new(HashMap::new())),
            max_in_flight_per_config: 10,
        }
    }

    /// Computes a secret-free concurrency gate key for `(provider, config_id, credential)`.
    pub fn slot_key(provider: &str, config_id: Option<&str>, credential: &str) -> String {
        let input = json!([provider, config_id, credential]).to_string();
        hex::encode(Sha256::digest(input.as_bytes()))
    }

    /// Replaces every non-empty secret (`len >= 4`, trimmed) in `text` with `[redacted]`.
    fn redact_secrets(text: &str, secrets: &[&str]) -> String {
        let mut out = text.to_owned();
        for &sec in secrets {
            let trimmed = sec.trim();
            if trimmed.len() >= 4 {
                out = out.replace(trimmed, "[redacted]");
            }
        }
        out
    }

    /// A provider's own words, made safe to show, as Node's `HttpMailApi.scrub` makes
    /// them: every secret (`len >= 4`) replaced with `[redacted]`, whitespace collapsed,
    /// and cut to [`MAX_PROVIDER_DETAIL_LENGTH`] characters followed by `…`.
    pub fn scrub_secrets(text: &str, secrets: &[&str]) -> String {
        let redacted = Self::redact_secrets(text, secrets);
        let collapsed = redacted.split_whitespace().collect::<Vec<_>>().join(" ");
        cut_to_utf16_units(collapsed, MAX_PROVIDER_DETAIL_LENGTH)
    }

    /// Returns `true` for transient HTTP statuses (`408`, `429`, `5xx`).
    pub const fn is_retryable_status(status: u16) -> bool {
        status == 408 || status == 429 || status >= 500
    }

    /// The concurrency gate of one config slot, made on first use.
    fn slot(&self, slot_key: &str) -> Arc<Semaphore> {
        let mut map = self.slots.lock();
        Arc::clone(
            map.entry(slot_key.to_owned())
                .or_insert_with(|| Arc::new(Semaphore::new(self.max_in_flight_per_config.max(1)))),
        )
    }

    /// How long to wait before attempt `attempt + 1`: the provider's own wait
    /// (`asked_secs`, else its `Retry-After` header), else an exponential backoff,
    /// never more than `max_retry_wait`.
    fn retry_wait(
        &self,
        asked_secs: Option<u64>,
        headers: Option<&HeaderMap>,
        attempt: u32,
    ) -> Duration {
        asked_secs
            .map(Duration::from_secs)
            .or_else(|| {
                let raw = headers?.get(http::header::RETRY_AFTER)?.to_str().ok()?;
                parse_retry_after(raw, Utc::now(), self.max_retry_wait)
            })
            .unwrap_or_else(|| {
                self.base_delay
                    .saturating_mul(1u32 << (attempt - 1).min(10))
            })
            .min(self.max_retry_wait)
    }

    /// The error a send ends with: a provider's words scrubbed of `secrets`.
    fn scrub_error(mut err: EmailError, secrets: &[&str]) -> EmailError {
        if let EmailError::Provider { message, .. } = &mut err {
            *message = Self::scrub_secrets(message, secrets);
        }
        err
    }

    /// Executes an HTTP mail API request with per-config concurrency gating,
    /// 4 attempts, `408 | 429 | 5xx` retries honoring `Retry-After <= 60s`, and secret scrubbing.
    ///
    /// `parse_response` reads the provider's answer with secrets already redacted
    /// (never cut short, so a long JSON error still parses).
    #[allow(clippy::too_many_arguments)]
    pub async fn send<F, R>(
        &self,
        provider: &str,
        slot_key: &str,
        url: &str,
        headers: HeaderMap,
        body: Vec<u8>,
        secrets: &[&str],
        parse_response: F,
    ) -> Result<R, EmailError>
    where
        F: Fn(StatusCode, &HeaderMap, &str) -> Result<R, EmailError>,
    {
        // The gate is never closed, so a permit always comes.
        let _permit = self.slot(slot_key).acquire_owned().await.ok();

        let attempts = self.max_attempts.max(1);
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            let is_last = attempt >= attempts;
            let answer = self
                .client
                .post(url)
                .headers(headers.clone())
                .body(body.clone())
                .send()
                .await;
            let (asked_secs, answer_headers) = match answer {
                Ok(resp) => {
                    let status = resp.status();
                    let resp_headers = resp.headers().clone();
                    let body_text = resp.text().await.unwrap_or_default();
                    let redacted = Self::redact_secrets(&body_text, secrets);
                    match parse_response(status, &resp_headers, &redacted) {
                        Ok(val) => return Ok(val),
                        Err(EmailError::Provider {
                            is_retryable: true,
                            retry_after_secs,
                            ..
                        }) if !is_last => (retry_after_secs, Some(resp_headers)),
                        Err(err) => return Err(Self::scrub_error(err, secrets)),
                    }
                }
                Err(_) if !is_last => (None, None),
                Err(err) => {
                    return Err(EmailError::Provider {
                        provider: provider.to_owned(),
                        status_code: None,
                        message: Self::scrub_secrets(&err.to_string(), secrets),
                        is_retryable: true,
                        retry_after_secs: None,
                        refused_inline_images: false,
                    })
                }
            };
            tokio::time::sleep(self.retry_wait(asked_secs, answer_headers.as_ref(), attempt)).await;
        }
    }
}

// ============================================================================
// 4. RFC 5322 MIME Builder + Pure-Rust SMTP + XOAUTH2 OAuth Service
// ============================================================================

/// Wraps base64 text in CRLF-terminated lines of 76 characters (RFC 2045).
///
/// Counted in characters, so text that is not ASCII is wrapped as it is rather
/// than losing the lines a byte count would split inside a character.
fn wrap_base64_76(b64: &str) -> String {
    let mut out = String::with_capacity(b64.len() + (b64.len() / 76) * 2 + 2);
    let mut chars = b64.chars().peekable();
    while chars.peek().is_some() {
        out.extend(chars.by_ref().take(76));
        out.push_str("\r\n");
    }
    out
}

fn sanitize_header_value(val: &str) -> String {
    val.replace(['\r', '\n'], " ").trim().to_owned()
}

/// Formats an RFC 5322 mailbox (`Name <email>`, `"Name" <email>` or `email`)
/// as Node gives a sender to an HTTP mail API (`formatMailbox`): a name of
/// atoms and spaces as it is, any other in quotes. A name in any script goes
/// as it is: Postmark and Resend take it in their JSON's UTF-8.
pub fn format_mailbox(email: &str, name: Option<&str>) -> String {
    let clean_email = sanitize_header_value(email);
    match name.map(sanitize_header_value).filter(|s| !s.is_empty()) {
        Some(n) if is_plain_phrase(&n) => format!("{n} <{clean_email}>"),
        Some(n) => format!("{} <{clean_email}>", quoted_string(&n)),
        None => clean_email,
    }
}

/// Whether `name` is atoms and the spaces between them, a phrase that needs
/// no quotes (Node's `isPlainPhrase`): letters, digits, anything beyond ASCII
/// and the symbols RFC 5322 allows in an atom.
fn is_plain_phrase(name: &str) -> bool {
    name.chars().all(|c| {
        c == ' ' || c.is_ascii_alphanumeric() || !c.is_ascii() || "!#$%&'*+-/=?^_`{|}~".contains(c)
    })
}

/// `text` as an RFC 5322 quoted string, its quotes and backslashes escaped.
fn quoted_string(text: &str) -> String {
    format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
}

/// A display name as nodemailer writes it in an address header
/// (`MimeNode._encodeAddressName`): letters, digits, `_` and spaces as they
/// are, any other printable ASCII in quotes, and anything else as encoded
/// words, outside quotes, where a reader decodes them (RFC 2047 5(3)).
fn address_header_name(name: &str) -> String {
    if name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == ' ')
    {
        name.to_owned()
    } else if name.chars().all(|c| matches!(c, ' '..='~')) {
        quoted_string(name)
    } else {
        encoded_words(name, q_encoding_suits(name))
    }
}

/// Whether nodemailer writes `text` as `Q` encoded words rather than `B`
/// (`MimeNode._getTextEncoding`): when its Latin letters outnumber its UTF-16
/// units that are control characters or not ASCII.
fn q_encoding_suits(text: &str) -> bool {
    let (mut latin, mut other) = (0usize, 0usize);
    for unit in text.encode_utf16() {
        match unit {
            0x41..=0x5a | 0x61..=0x7a => latin += 1,
            0x00..=0x08 | 0x0b | 0x0c | 0x0e..=0x1f | 0x80.. => other += 1,
            _ => {}
        }
    }
    other < latin
}

/// One character as `Q` text, restricted to what a phrase may hold (RFC 2047
/// 5(3)): letters, digits and `!*+-/` as they are, a space as `_`, and each
/// byte of anything else as `=XX`. The text is trimmed, so a space is never
/// last, where nodemailer would write `=20`.
fn q_encoded(ch: char) -> String {
    match ch {
        'A'..='Z' | 'a'..='z' | '0'..='9' | '!' | '*' | '+' | '-' | '/' => ch.to_string(),
        ' ' => "_".to_owned(),
        _ => ch
            .to_string()
            .bytes()
            .map(|b| format!("={b:02X}"))
            .collect(),
    }
}

/// `text` as RFC 2047 encoded words, `Q` if `q` else `B`, as nodemailer writes
/// a header's text (`mimeFuncs.encodeWord(text, encoding, 52)`): words of whole
/// characters, at most 52 characters each, separated by a space.
fn encoded_words(text: &str, q: bool) -> String {
    // 52 less the 12 of `=?UTF-8?Q?` and `?=`: 40 characters of `Q` text, or
    // 30 bytes of text, which base64 writes in 40.
    let budget = if q { 40 } else { 30 };
    // Each word's `Q` text, or for `B` the text it encodes.
    let mut words = vec![String::new()];
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        let line_ends = chars.peek().is_none_or(|next| matches!(next, '\r' | '\n'));
        let piece = if !q {
            ch.to_string()
        } else if ch == ' ' && line_ends {
            // nodemailer runs quoted-printable first, which writes a space
            // ending the text or a line as `=20`.
            "=20".to_owned()
        } else {
            q_encoded(ch)
        };
        match words.last_mut() {
            Some(word) if word.len() + piece.len() <= budget => word.push_str(&piece),
            _ => words.push(piece),
        }
    }
    let words: Vec<String> = words
        .into_iter()
        .map(|word| {
            if q {
                format!("=?UTF-8?Q?{word}?=")
            } else {
                format!("=?UTF-8?B?{}?=", STANDARD.encode(word))
            }
        })
        .collect();
    words.join(" ")
}

/// A header line folded as nodemailer folds every one (`mimeFuncs.foldLines(line,
/// 76)`), so a line holding encoded words keeps within RFC 2047's 76 characters:
/// while 76 or more are left, it breaks before the last run of blanks among the
/// next 76, or, with none there but at their start, after the word running past
/// them. Values hold no line breaks, so that is all of it.
fn fold_header_line(line: &str) -> String {
    const WIDTH: usize = 76;
    let blank = |c: &char| matches!(c, ' ' | '\t');
    let chars: Vec<char> = line.chars().collect();
    let mut folded = String::new();
    let mut pos = 0;
    while chars.len() - pos >= WIDTH {
        let window = &chars[pos..pos + WIDTH];
        let run_start = window.iter().rposition(blank).map(|last| {
            window[..last]
                .iter()
                .rposition(|c| !blank(c))
                .map_or(0, |i| i + 1)
        });
        let cut = match run_start {
            Some(start) if start > 0 => start,
            _ => {
                WIDTH
                    + chars[pos + WIDTH..]
                        .iter()
                        .take_while(|c| !blank(c))
                        .count()
            }
        };
        folded.extend(&chars[pos..pos + cut]);
        pos += cut;
        if pos < chars.len() {
            folded.push_str("\r\n");
        }
    }
    folded.extend(&chars[pos..]);
    folded
}

/// The header line `name: value` and its CRLF, folded as nodemailer folds
/// every header line it writes.
fn header_line(name: &str, value: &str) -> String {
    format!("{}\r\n", fold_header_line(&format!("{name}: {value}")))
}

/// An unstructured header (`Subject`, a custom one) and its CRLF, as nodemailer
/// writes it (`MimeNode._encodeHeaderText`): text holding a control character
/// other than a tab, a quote, or anything beyond ASCII goes as encoded words,
/// any other as it is.
fn text_header(name: &str, value: &str) -> String {
    let value = sanitize_header_value(value);
    let as_words = value
        .chars()
        .any(|c| c == '"' || !c.is_ascii() || (c.is_ascii_control() && c != '\t'));
    if as_words {
        header_line(name, &encoded_words(&value, q_encoding_suits(&value)))
    } else {
        header_line(name, &value)
    }
}

/// The `From` header and its CRLF, the name as nodemailer writes it.
fn from_header(email: &str, name: Option<&str>) -> String {
    let email = sanitize_header_value(email);
    let from = match name.map(sanitize_header_value).filter(|n| !n.is_empty()) {
        Some(name) => format!("{} <{email}>", address_header_name(&name)),
        None => email,
    };
    header_line("From", &from)
}

/// The sender as Amazon SES reads `FromEmailAddress`, which asks for a name
/// beyond ASCII as encoded words: always `B` then, as Node writes it
/// (`formatMailbox` with `encodeNonAscii`); any other as [`format_mailbox`].
fn ses_mailbox(email: &str, name: Option<&str>) -> String {
    match name.map(sanitize_header_value).filter(|n| !n.is_ascii()) {
        Some(name) => {
            let words = encoded_words(&name, false);
            format!("{words} <{}>", sanitize_header_value(email))
        }
        None => format_mailbox(email, name),
    }
}

/// Whether a parameter value holds what nodemailer never writes in a parameter
/// as it is (`isPlainText(value, true)`): a control character, a quote, or
/// anything beyond ASCII.
fn needs_encoding(value: &str) -> bool {
    value
        .chars()
        .any(|c| c == '"' || !c.is_ascii() || c.is_ascii_control())
}

/// Whether a parameter value goes in quotes, as nodemailer has it
/// (`/[\s'"\\;:/=(),<>@[\]?]|^-/`): it holds a blank or a special, or starts
/// with a hyphen.
fn needs_quotes(value: &str) -> bool {
    value.starts_with('-')
        || value
            .chars()
            .any(|c| c.is_ascii_whitespace() || "'\"\\;:/=(),<>@[]?".contains(c))
}

/// A part's `Content-Type`, named `name` as nodemailer names it
/// (`MimeNode.buildHeaders`): a name that needs encoding as encoded words,
/// then quoted, as is any name that needs quotes. A part without a name has
/// no `name` parameter. A name is never cleaned first: whatever it holds
/// that a header cannot, a line break included, goes encoded.
fn named_content_type(mime_type: &str, name: &str) -> String {
    if name.is_empty() {
        return mime_type.to_owned();
    }
    let param = if needs_encoding(name) {
        quoted_string(&encoded_words(name, q_encoding_suits(name)))
    } else if needs_quotes(name) {
        quoted_string(name)
    } else {
        name.to_owned()
    };
    format!("{mime_type}; name={param}")
}

/// A part's `Content-Disposition`, its `filename` as nodemailer writes the
/// parameter (`mimeFuncs.buildHeaderValue`): plain ASCII under 75 characters
/// as it is, or quoted; any other as RFC 2231 sections (`buildHeaderParam`),
/// each of them quoted when it is not encoded and needs it. Text that looks
/// like an encoded word (`=?`) is not plain (`isPlainParamValue`): a reader
/// would decode it. A part without a name has no `filename` parameter.
fn named_disposition(disposition: &str, name: &str) -> String {
    if name.is_empty() {
        return disposition.to_owned();
    }
    let plain = !needs_encoding(name) && !name.contains("=?");
    if plain && name.len() < 75 {
        let value = if needs_quotes(name) {
            quoted_string(name)
        } else {
            name.to_owned()
        };
        return format!("{disposition}; filename={value}");
    }
    let sections = if plain {
        let chars: Vec<char> = name.chars().collect();
        let chunks = chars
            .chunks(50)
            .map(|chunk| (chunk.iter().collect(), false));
        chunks.collect()
    } else {
        rfc2231_sections(name)
    };
    let params: Vec<String> = sections
        .into_iter()
        .enumerate()
        .map(|(index, (text, encoded))| {
            // nodemailer's `/[\s"\\;:/=(),<>@[\]?]|^[-']|'$/` for a section.
            let quote = !encoded
                && (text.starts_with(['-', '\''])
                    || text.ends_with('\'')
                    || text
                        .chars()
                        .any(|c| c.is_ascii_whitespace() || "\"\\;:/=(),<>@[]?".contains(c)));
            let star = if encoded { "*" } else { "" };
            let value = if quote { quoted_string(&text) } else { text };
            format!("filename*{index}{star}={value}")
        })
        .collect();
    format!("{disposition}; {}", params.join("; "))
}

/// One character as RFC 2231 extended text (nodemailer's
/// `safeEncodeURIComponent`): `A-Z a-z 0-9 - _ . ! ~` as they are, each byte
/// of anything else as `%XX`.
fn percent_encoded(ch: char) -> String {
    if ch.is_ascii_alphanumeric() || "-_.!~".contains(ch) {
        ch.to_string()
    } else {
        ch.to_string()
            .bytes()
            .map(|b| format!("%{b:02X}"))
            .collect()
    }
}

/// `value` as the RFC 2231 sections nodemailer splits a parameter into
/// (`mimeFuncs.buildHeaderParam(key, value, 50)`), each with whether it is
/// percent-encoded: under 50 characters a section, the first one encoded and
/// marked `utf-8''`; a section begun on a character that needs no encoding
/// stays plain until one that does, which either starts a new section or, if
/// the plain one has room, has it written again encoded.
fn rfc2231_sections(value: &str) -> Vec<(String, bool)> {
    const MAX: usize = 50;
    let chars: Vec<char> = value.chars().collect();
    let mut sections = Vec::new();
    let mut line = String::from("utf-8''");
    let mut encoded = true;
    let mut line_start = 0;
    let mut i = 0;
    while let Some(&ch) = chars.get(i) {
        let raw = ch.to_string();
        let piece = if !encoded && ch == ' ' {
            raw.clone()
        } else {
            percent_encoded(ch)
        };
        if !encoded && piece != raw {
            let plain_as_encoded: usize = line.chars().map(|c| percent_encoded(c).len()).sum();
            encoded = true;
            if plain_as_encoded + piece.len() >= MAX {
                sections.push((std::mem::take(&mut line), false));
            } else {
                line.clear();
                i = line_start;
                continue;
            }
        }
        if line.len() + piece.len() >= MAX {
            sections.push((std::mem::take(&mut line), encoded));
            line = if ch == ' ' {
                raw.clone()
            } else {
                percent_encoded(ch)
            };
            encoded = line != raw;
            line_start = i;
        } else {
            line.push_str(&piece);
        }
        i += 1;
    }
    // Never empty: every pass leaves a character in it.
    sections.push((line, encoded));
    sections
}

/// Builds a standards-compliant RFC 5322 MIME message (`multipart/mixed` ->
/// `multipart/related` -> `multipart/alternative` with UTF-8 plain text & HTML,
/// inline CID images, and file attachments).
pub fn build_mime_message(msg: &EmailMessage) -> String {
    mime_message(msg, &new_message_id())
}

/// A new `Message-ID` header value.
fn new_message_id() -> String {
    format!("<{}@oneuptime>", Uuid::new_v4())
}

/// The MIME message of `msg`, sent with `message_id` as its `Message-ID`.
fn mime_message(msg: &EmailMessage, message_id: &str) -> String {
    let text_part = msg
        .text
        .clone()
        .unwrap_or_else(|| EmailPlainText::from_html(&msg.html, None));
    let alt_boundary = format!("ou-alt-{}", Uuid::new_v4().simple());
    let rel_boundary = format!("ou-rel-{}", Uuid::new_v4().simple());
    let mix_boundary = format!("ou-mix-{}", Uuid::new_v4().simple());

    let mut alt = String::new();
    alt.push_str(&header_line(
        "Content-Type",
        &format!("multipart/alternative; boundary=\"{alt_boundary}\""),
    ));
    alt.push_str("\r\n");
    alt.push_str(&format!(
        "--{alt_boundary}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n"
    ));
    alt.push_str(&wrap_base64_76(&STANDARD.encode(text_part.as_bytes())));
    alt.push_str(&format!(
        "--{alt_boundary}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\n"
    ));
    alt.push_str(&wrap_base64_76(&STANDARD.encode(msg.html.as_bytes())));
    alt.push_str(&format!("--{alt_boundary}--\r\n"));

    let body_with_inline = if msg.inline_images.is_empty() {
        alt
    } else {
        let mut rel = String::new();
        rel.push_str(&header_line(
            "Content-Type",
            &format!("multipart/related; boundary=\"{rel_boundary}\""),
        ));
        rel.push_str(&format!("\r\n--{rel_boundary}\r\n{alt}"));
        for img in &msg.inline_images {
            let name = &img.file_name;
            let safe_cid = sanitize_header_value(&img.content_id);
            let mime_type = sanitize_header_value(&img.mime_type);
            rel.push_str(&format!("--{rel_boundary}\r\n"));
            rel.push_str(&header_line(
                "Content-Type",
                &named_content_type(&mime_type, name),
            ));
            rel.push_str("Content-Transfer-Encoding: base64\r\n");
            rel.push_str(&header_line("Content-ID", &format!("<{safe_cid}>")));
            rel.push_str(&header_line(
                "Content-Disposition",
                &named_disposition("inline", name),
            ));
            rel.push_str("\r\n");
            rel.push_str(&wrap_base64_76(&img.base64));
        }
        rel.push_str(&format!("--{rel_boundary}--\r\n"));
        rel
    };

    let full_body = if msg.attachments.is_empty() {
        body_with_inline
    } else {
        let mut mix = String::new();
        mix.push_str(&header_line(
            "Content-Type",
            &format!("multipart/mixed; boundary=\"{mix_boundary}\""),
        ));
        mix.push_str(&format!("\r\n--{mix_boundary}\r\n{body_with_inline}"));
        for att in &msg.attachments {
            let name = &att.file_name;
            let mime_type = sanitize_header_value(&att.mime_type);
            mix.push_str(&format!("--{mix_boundary}\r\n"));
            mix.push_str(&header_line(
                "Content-Type",
                &named_content_type(&mime_type, name),
            ));
            mix.push_str("Content-Transfer-Encoding: base64\r\n");
            mix.push_str(&header_line(
                "Content-Disposition",
                &named_disposition("attachment", name),
            ));
            mix.push_str("\r\n");
            mix.push_str(&wrap_base64_76(&att.base64));
        }
        mix.push_str(&format!("--{mix_boundary}--\r\n"));
        mix
    };

    let mut headers = String::new();
    headers.push_str(&from_header(&msg.from_email, msg.from_name.as_deref()));
    headers.push_str(&header_line("To", &sanitize_header_value(&msg.to)));
    if let Some(reply) = &msg.reply_to {
        headers.push_str(&header_line("Reply-To", &sanitize_header_value(reply)));
    }
    headers.push_str(&text_header("Subject", &msg.subject));
    headers.push_str(&header_line("Date", &Utc::now().to_rfc2822()));
    headers.push_str(&header_line("Message-ID", message_id));
    headers.push_str("MIME-Version: 1.0\r\n");
    for (k, v) in &msg.headers {
        let ck = sanitize_header_value(k);
        if !ck.is_empty() {
            headers.push_str(&text_header(&ck, v));
        }
    }
    headers.push_str(&full_body);
    headers
}

/// SMTP OAuth2 grant mode (`client_credentials` or RS256 `jwt-bearer`).
#[derive(Debug, Clone)]
pub enum SmtpOAuthGrant {
    /// Standard OAuth2 `client_credentials` grant.
    ClientCredentials {
        /// OAuth2 client secret.
        client_secret: String,
    },
    /// RFC 7523 `urn:ietf:params:oauth:grant-type:jwt-bearer` with RS256 private key PEM.
    JwtBearer {
        /// RSA private key PEM (PKCS#8 `PRIVATE KEY` or PKCS#1 `RSA PRIVATE KEY`)
        /// used to sign the RS256 JWT assertion.
        private_key_pem: String,
        /// Subject (`sub`): the mailbox to impersonate (e.g. Google Workspace).
        /// Required: [`SmtpOAuthService::get_access_token`] refuses a config without one.
        subject: Option<String>,
    },
}

/// Configuration for [`SmtpOAuthService`].
#[derive(Debug, Clone)]
pub struct SmtpOAuthConfig {
    /// OAuth2 token endpoint URL.
    pub token_url: String,
    /// OAuth2 client ID (also `iss` for `jwt-bearer`).
    pub client_id: String,
    /// Space-delimited OAuth2 scope (e.g. `https://outlook.office365.com/.default`).
    pub scope: String,
    /// Grant method (`ClientCredentials` or `JwtBearer`).
    pub grant: SmtpOAuthGrant,
}

/// An OAuth error saying `what` failed and why, for `map_err`.
fn oauth_error<E: std::fmt::Display>(what: &'static str) -> impl FnOnce(E) -> EmailError {
    move |e| EmailError::OAuth(format!("{what}: {e}"))
}

/// A transport error saying `what` failed and why, for `map_err`.
fn transport_error<E: std::fmt::Display>(what: &str) -> impl FnOnce(E) -> EmailError + '_ {
    move |e| EmailError::Transport(format!("{what}: {e}"))
}

/// How long a `jwt-bearer` assertion is valid (`3600s`, Node's `JWT_EXPIRY_SECONDS`).
const JWT_BEARER_LIFETIME_SECS: i64 = 3_600;
/// How long before its expiry a cached token is dropped (`300s`, Node's `TOKEN_BUFFER_SECONDS`).
const OAUTH_TOKEN_EXPIRY_BUFFER_SECS: u64 = 300;
/// The shortest time a token is cached (`60s`, as Node caches it).
const OAUTH_TOKEN_MIN_CACHE_SECS: u64 = 60;
/// How long a token request may take (`30s`, Node's `FETCH_TIMEOUT_MS`).
const OAUTH_TOKEN_TIMEOUT: Duration = Duration::from_secs(30);

/// OAuth2 access token manager for SMTP `AUTH XOAUTH2`, caching tokens in `ou-cache`.
///
/// The cache key covers everything that decides which token the provider issues,
/// the client secret or private key included, and is an HMAC keyed by a secret of
/// the service's, so the cache never holds a credential or a plain hash of one
/// (Node's `SMTPOAuthService.getCacheKey`).
#[derive(Clone)]
pub struct SmtpOAuthService {
    client: Client,
    cache: Arc<dyn CacheBackend>,
    cache_key_secret: lc_hmac::Key,
}

impl std::fmt::Debug for SmtpOAuthService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SmtpOAuthService").finish_non_exhaustive()
    }
}

impl SmtpOAuthService {
    /// Creates a new `SmtpOAuthService` backed by an `ou-cache` backend, keying its
    /// token cache with a random secret of this process (its tokens are not shared
    /// with other processes; see [`Self::with_cache_key_secret`]).
    pub fn new(cache: Arc<dyn CacheBackend>) -> Self {
        let secret = [*Uuid::new_v4().as_bytes(), *Uuid::new_v4().as_bytes()].concat();
        Self::with_cache_key_secret(cache, &secret)
    }

    /// Creates a `SmtpOAuthService` whose token cache keys are HMAC'd with `secret`
    /// (the instance's `ENCRYPTION_SECRET`), so every process sharing the cache
    /// shares the tokens it fetched.
    pub fn with_cache_key_secret(cache: Arc<dyn CacheBackend>, secret: &[u8]) -> Self {
        Self {
            client: no_redirect_client(OAUTH_TOKEN_TIMEOUT),
            cache,
            cache_key_secret: lc_hmac::Key::new(lc_hmac::HMAC_SHA256, secret),
        }
    }

    /// Signs a compact RS256 JWT assertion for OAuth2 `jwt-bearer` grant using `aws-lc-rs`.
    ///
    /// The claims are Node's, in its order (`iss`, `sub`, `scope`, `aud`, `iat`,
    /// `exp = iat + 3600`); `sub` falls back to `client_id` when `subject` is `None`.
    /// `private_key_pem` is PKCS#8 (`PRIVATE KEY`) or PKCS#1 (`RSA PRIVATE KEY`).
    pub fn sign_rs256_jwt_assertion(
        private_key_pem: &str,
        client_id: &str,
        token_url: &str,
        scope: &str,
        subject: Option<&str>,
        now_secs: i64,
    ) -> Result<String, EmailError> {
        let key_pair = if private_key_pem.contains("BEGIN RSA PRIVATE KEY") {
            RsaKeyPair::from_der(&decode_pem_block(private_key_pem, "RSA PRIVATE KEY")?)
        } else {
            RsaKeyPair::from_pkcs8(&decode_pem_block(private_key_pem, "PRIVATE KEY")?)
        }
        .map_err(oauth_error("invalid RSA private key"))?;

        let header = r#"{"alg":"RS256","typ":"JWT"}"#;
        let claims = format!(
            r#"{{"iss":{},"sub":{},"scope":{},"aud":{},"iat":{now_secs},"exp":{}}}"#,
            Value::from(client_id),
            Value::from(subject.unwrap_or(client_id)),
            Value::from(scope),
            Value::from(token_url),
            now_secs + JWT_BEARER_LIFETIME_SECS,
        );
        let signing_input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header.as_bytes()),
            URL_SAFE_NO_PAD.encode(claims.as_bytes()),
        );
        let mut sig = vec![0u8; key_pair.public_modulus_len()];
        // Fails only for a signature buffer of the wrong size or a broken RNG.
        let signed = key_pair.sign(
            &RSA_PKCS1_SHA256,
            &SystemRandom::new(),
            signing_input.as_bytes(),
            &mut sig,
        );
        signed.map_err(oauth_error("RS256 signing failed"))?;

        Ok(format!("{signing_input}.{}", URL_SAFE_NO_PAD.encode(&sig)))
    }

    /// The token cache key of `cfg`: an HMAC of every field that decides the token.
    fn cache_key(&self, cfg: &SmtpOAuthConfig) -> String {
        let (grant_type, secret, subject) = match &cfg.grant {
            SmtpOAuthGrant::ClientCredentials { client_secret } => {
                ("client_credentials", client_secret.as_str(), None)
            }
            SmtpOAuthGrant::JwtBearer {
                private_key_pem,
                subject,
            } => ("jwt-bearer", private_key_pem.as_str(), subject.as_deref()),
        };
        // JSON-encoded, so a separator inside a value cannot make two tuples alike.
        let tuple = json!([
            grant_type,
            cfg.token_url,
            cfg.client_id,
            secret,
            cfg.scope,
            subject
        ]);
        let mac = lc_hmac::sign(&self.cache_key_secret, tuple.to_string().as_bytes());
        format!("smtp-oauth:{}", hex::encode(mac))
    }

    /// Fetches (or returns cached) an OAuth2 access token for `AUTH XOAUTH2`.
    pub async fn get_access_token(&self, cfg: &SmtpOAuthConfig) -> Result<String, EmailError> {
        // Checked before the cache, so a cache hit never skips it (Node's
        // `assertConfigIsUsable`).
        if let SmtpOAuthGrant::JwtBearer { subject, .. } = &cfg.grant {
            if subject.as_deref().is_none_or(|s| s.trim().is_empty()) {
                return Err(EmailError::OAuth(
                    "Username (subject) is required for JWT Bearer OAuth. This is typically the email address or user identifier to impersonate.".to_owned(),
                ));
            }
        }

        let cache_key = self.cache_key(cfg);
        if let Ok(Some(cached)) = self.cache.get(&cache_key).await {
            return Ok(cached);
        }

        let form: Vec<(&str, String)> = match &cfg.grant {
            SmtpOAuthGrant::ClientCredentials { client_secret } => vec![
                ("client_id", cfg.client_id.clone()),
                ("client_secret", client_secret.clone()),
                ("scope", cfg.scope.clone()),
                ("grant_type", "client_credentials".to_owned()),
            ],
            SmtpOAuthGrant::JwtBearer {
                private_key_pem,
                subject,
            } => vec![
                (
                    "grant_type",
                    "urn:ietf:params:oauth:grant-type:jwt-bearer".to_owned(),
                ),
                (
                    "assertion",
                    Self::sign_rs256_jwt_assertion(
                        private_key_pem,
                        &cfg.client_id,
                        &cfg.token_url,
                        &cfg.scope,
                        subject.as_deref(),
                        Utc::now().timestamp(),
                    )?,
                ),
            ],
        };

        let resp = self
            .client
            .post(&cfg.token_url)
            .form(&form)
            .send()
            .await
            .map_err(|e| EmailError::OAuth(e.to_string()))?;
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            let parsed: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
            let detail = parsed
                .get("error_description")
                .or_else(|| parsed.get("error"))
                .and_then(Value::as_str)
                .unwrap_or(&text);
            return Err(EmailError::OAuth(format!(
                "token endpoint returned HTTP {}: {detail}",
                status.as_u16(),
            )));
        }
        let body: Value = serde_json::from_str(&text)
            .map_err(|e| EmailError::OAuth(format!("invalid token JSON: {e}")))?;
        let token = body
            .get("access_token")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| EmailError::OAuth("token response missing access_token".to_owned()))?
            .to_owned();
        let expires_in = body
            .get("expires_in")
            .and_then(Value::as_u64)
            .unwrap_or(3600);
        // Dropped from the cache before the token expires, as Node caches it.
        let ttl_secs = expires_in
            .saturating_sub(OAUTH_TOKEN_EXPIRY_BUFFER_SECS)
            .max(OAUTH_TOKEN_MIN_CACHE_SECS);
        let _ = self
            .cache
            .set(&cache_key, token.clone(), Duration::from_secs(ttl_secs))
            .await;
        Ok(token)
    }
}

/// SMTP TLS transport security mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SmtpTlsMode {
    /// Plain TCP (e.g. local relay or test sink).
    None,
    /// Plain TCP upgraded with `STARTTLS` (port 587).
    StartTls,
    /// Implicit TLS immediately on connect (port 465).
    ImplicitTls,
}

/// SMTP authentication mechanism.
#[derive(Debug, Clone)]
pub enum SmtpAuth {
    /// No SMTP authentication.
    None,
    /// `AUTH PLAIN` with username and password.
    Plain {
        /// SMTP username.
        username: String,
        /// SMTP password.
        password: String,
    },
    /// `AUTH XOAUTH2` using a pre-fetched bearer token or [`SmtpOAuthService`].
    XOAuth2 {
        /// Mailbox username.
        username: String,
        /// Static access token (if not using `oauth_config`).
        access_token: Option<String>,
        /// Dynamic OAuth2 configuration.
        oauth_config: Option<SmtpOAuthConfig>,
    },
}

/// Pure-Rust async RFC 5321 SMTP transport (TCP / STARTTLS / implicit TLS 465 + XOAUTH2).
#[derive(Debug, Clone)]
pub struct SmtpTransport {
    /// SMTP server host.
    pub host: String,
    /// SMTP server port (25 / 465 / 587).
    pub port: u16,
    /// TLS mode.
    pub tls_mode: SmtpTlsMode,
    /// Authentication credentials.
    pub auth: SmtpAuth,
    /// EHLO domain name.
    pub ehlo_domain: String,
    /// Optional OAuth service for dynamic `AUTH XOAUTH2` tokens.
    pub oauth_service: Option<SmtpOAuthService>,
    /// How long the session waits on the server.
    pub timeouts: SmtpTimeouts,
}

/// How long an SMTP session waits on the server before it fails the send, so
/// a server that stalls cannot hold it forever. The defaults are what Node's
/// MailService gives nodemailer's SMTP transport (`createTransporter`).
#[derive(Debug, Clone, Copy)]
pub struct SmtpTimeouts {
    /// Connecting: the DNS lookup, the TCP connection and the handshake of an
    /// implicit-TLS port. The greeting and a STARTTLS upgrade must be done by
    /// then too (`connectionTimeout`, 60s).
    pub connection: Duration,
    /// Waiting for the greeting, and for the handshake of a STARTTLS upgrade
    /// (`greetingTimeout`, 30s).
    pub greeting: Duration,
    /// Silence on the open connection: no reply arriving, or a write making no
    /// progress (`socketTimeout`, 60s).
    pub socket: Duration,
}

impl Default for SmtpTimeouts {
    fn default() -> Self {
        Self {
            connection: Duration::from_secs(60),
            greeting: Duration::from_secs(30),
            socket: Duration::from_secs(60),
        }
    }
}

/// The most bytes one reply may take, its lines together: nodemailer's
/// `maxResponseSize`, which stops a server that never ends a reply.
const MAX_SMTP_REPLY_BYTES: usize = 1024 * 1024;

/// The most bytes written at once, each lot within the socket timeout: as
/// nodemailer's timer restarts whenever a write goes out, a large message to
/// a slow server is not cut off for taking long overall.
const SMTP_WRITE_CHUNK_BYTES: usize = 64 * 1024;

/// A connection an SMTP session runs over: plain TCP, or TLS over it.
trait SmtpStream: AsyncRead + AsyncWrite + Unpin + Send {}

impl<T: AsyncRead + AsyncWrite + Unpin + Send> SmtpStream for T {}

/// An SMTP connection, read a reply line at a time, that gives up on a server
/// silent for `idle`.
struct SmtpConnection {
    reader: BufReader<Box<dyn SmtpStream>>,
    idle: Duration,
}

/// The instant `wait` from now; for a `wait` too long to add to the clock
/// (`Duration::MAX`, say), one a century off, which no session outlives.
fn instant_after(wait: Duration) -> Instant {
    let now = Instant::now();
    now.checked_add(wait)
        .unwrap_or_else(|| now + Duration::from_secs(100 * 365 * 24 * 60 * 60))
}

/// `io`, failed as timed out when it is not done by `deadline`.
async fn by_deadline<T>(
    deadline: Instant,
    io: impl Future<Output = std::io::Result<T>>,
) -> std::io::Result<T> {
    timeout_at(deadline, io).await?
}

/// How an SMTP session is secured, with the TLS name checked before connecting.
enum SmtpSecurity {
    Plain,
    ImplicitTls(ServerName<'static>),
    StartTls(ServerName<'static>),
}

/// The login an SMTP session sends after `EHLO`, its token already fetched.
enum SmtpLogin<'a> {
    None,
    Plain {
        username: &'a str,
        password: &'a str,
    },
    XOAuth2 {
        username: &'a str,
        token: String,
    },
}

impl SmtpLogin<'_> {
    /// The `AUTH` command of this login, if it has one.
    fn auth_command(&self) -> Option<String> {
        match self {
            Self::None => None,
            Self::Plain { username, password } => {
                let raw = format!("\0{username}\0{password}");
                Some(format!("AUTH PLAIN {}", STANDARD.encode(raw.as_bytes())))
            }
            Self::XOAuth2 { username, token } => {
                let raw = format!("user={username}\x01auth=Bearer {token}\x01\x01");
                Some(format!("AUTH XOAUTH2 {}", STANDARD.encode(raw.as_bytes())))
            }
        }
    }
}

/// A TLS client trusting the web PKI roots, on aws-lc-rs named outright: with
/// both of rustls' crypto providers built into the workspace (ring comes with
/// reqwest), `ClientConfig::builder()` cannot pick one and panics.
fn build_tls_connector() -> Result<TlsConnector, rustls::Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let mut roots = RootCertStore::empty();
    roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
    let cfg = ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()?
        .with_root_certificates(roots)
        .with_no_client_auth();
    Ok(TlsConnector::from(Arc::new(cfg)))
}

/// Secures `stream` with TLS for `server_name` through `connector` (made by
/// [`build_tls_connector`]), the handshake done by `deadline`, for a session
/// that gives up on silence after `idle`; `what` names the step in an error.
async fn smtp_tls(
    connector: Result<TlsConnector, rustls::Error>,
    server_name: ServerName<'static>,
    stream: Box<dyn SmtpStream>,
    what: &str,
    deadline: Instant,
    idle: Duration,
) -> Result<SmtpConnection, EmailError> {
    let handshake = async {
        let connector = connector.map_err(std::io::Error::other)?;
        by_deadline(deadline, connector.connect(server_name, stream)).await
    };
    let tls = handshake.await.map_err(transport_error(what))?;
    Ok(SmtpConnection {
        reader: BufReader::new(Box::new(tls)),
        idle,
    })
}

/// Reads one line of a reply, its line break included, as the server sends
/// it, refusing a line that takes the reply past `room` more bytes.
async fn smtp_read_line(conn: &mut SmtpConnection, room: usize) -> Result<Vec<u8>, EmailError> {
    let mut line = Vec::new();
    loop {
        let chunk = by_deadline(instant_after(conn.idle), conn.reader.fill_buf())
            .await
            .map_err(transport_error("SMTP read error"))?;
        if chunk.is_empty() {
            return Err(EmailError::Transport(
                "SMTP connection closed unexpectedly".to_owned(),
            ));
        }
        let end = chunk
            .iter()
            .position(|&b| b == b'\n')
            .map_or(chunk.len(), |at| at + 1);
        line.extend_from_slice(&chunk[..end]);
        conn.reader.consume(end);
        if line.len() > room {
            return Err(EmailError::Transport(format!(
                "SMTP reply over {MAX_SMTP_REPLY_BYTES} bytes"
            )));
        }
        if line.ends_with(b"\n") {
            return Ok(line);
        }
    }
}

/// Reads one (possibly multi-line) SMTP reply: its code and its lines.
async fn smtp_read_reply(conn: &mut SmtpConnection) -> Result<(u16, String), EmailError> {
    let mut full = Vec::new();
    let mut code = 0u16;
    let mut room = MAX_SMTP_REPLY_BYTES;
    loop {
        let mut line = smtp_read_line(conn, room).await?;
        room -= line.len();
        while line.last().is_some_and(|b| matches!(b, b'\r' | b'\n')) {
            line.pop();
        }
        // A reply whose first three bytes are not all digits has no code.
        code = line
            .get(..3)
            .and_then(|c| std::str::from_utf8(c).ok())
            .and_then(|c| c.parse().ok())
            .unwrap_or(code);
        if !full.is_empty() {
            full.push(b'\n');
        }
        full.extend_from_slice(&line);
        if !smtp_reply_continues(&line) {
            break;
        }
    }
    Ok((code, smtp_reply_text(&full)))
}

/// Whether more of a reply follows `line`, as nodemailer tells
/// (`isPartialLine`, `/^\d+-/`): it starts with digits, then a hyphen.
fn smtp_reply_continues(line: &[u8]) -> bool {
    let digits = line.iter().take_while(|b| b.is_ascii_digit()).count();
    digits > 0 && line.get(digits) == Some(&b'-')
}

/// A reply's text as nodemailer reads it (`decodeServerResponse`): its bytes
/// as UTF-8 when they are UTF-8 without U+FFFD, else each byte as the Latin-1
/// character it stands for, so an 8-bit reply reads as the server wrote it
/// and the send goes on.
fn smtp_reply_text(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) if !text.contains('\u{FFFD}') => text.to_owned(),
        _ => bytes.iter().map(|&b| char::from(b)).collect(),
    }
}

/// The error of an SMTP reply that was not the one expected.
fn smtp_refusal(code: u16, reply: String) -> EmailError {
    EmailError::Smtp {
        response_code: Some(code),
        refused_inline_images: InlineImageRefusal::is_smtp_refusal(Some(code), &reply),
        response: reply.clone(),
        message: reply,
    }
}

/// Reads a reply and checks it is of `expected_class` (`2` for `2xx`).
async fn smtp_expect(conn: &mut SmtpConnection, expected_class: u16) -> Result<String, EmailError> {
    let (code, reply) = smtp_read_reply(conn).await?;
    if code / 100 != expected_class {
        return Err(smtp_refusal(code, reply));
    }
    Ok(reply)
}

/// Writes `bytes` to the server and flushes them (a TLS stream holds them
/// until then), each lot of them taken by the server within the socket timeout.
async fn smtp_write(conn: &mut SmtpConnection, bytes: &[u8]) -> Result<(), EmailError> {
    let idle = conn.idle;
    let stream = conn.reader.get_mut();
    let written = async {
        for chunk in bytes.chunks(SMTP_WRITE_CHUNK_BYTES) {
            by_deadline(instant_after(idle), stream.write_all(chunk)).await?;
        }
        by_deadline(instant_after(idle), stream.flush()).await
    }
    .await;
    written.map_err(|e| EmailError::Transport(format!("SMTP write error: {e}")))
}

/// Sends one command line and checks its reply is of `expected_class`.
async fn smtp_command(
    conn: &mut SmtpConnection,
    cmd: &str,
    expected_class: u16,
) -> Result<String, EmailError> {
    smtp_write(conn, format!("{cmd}\r\n").as_bytes()).await?;
    smtp_expect(conn, expected_class).await
}

/// Reads the server's greeting, which must come by `deadline`. A server that
/// will not talk refused the connection, never the email's images.
async fn smtp_greeting(conn: &mut SmtpConnection, deadline: Instant) -> Result<(), EmailError> {
    let (code, greeting) = timeout_at(deadline, smtp_read_reply(conn))
        .await
        .map_err(|_| EmailError::Transport("SMTP greeting: timed out".to_owned()))??;
    if code / 100 != 2 {
        return Err(EmailError::Smtp {
            response_code: Some(code),
            response: greeting.clone(),
            message: greeting,
            refused_inline_images: false,
        });
    }
    Ok(())
}

fn dot_stuff_mime(mime: &str) -> String {
    let mut out = String::with_capacity(mime.len() + 64);
    for line in mime.split("\r\n") {
        if line.starts_with('.') {
            out.push('.');
        }
        out.push_str(line);
        out.push_str("\r\n");
    }
    out.push_str(".\r\n");
    out
}

async fn run_smtp_session(
    mut conn: SmtpConnection,
    ehlo_domain: &str,
    login: &SmtpLogin<'_>,
    msg: &EmailMessage,
) -> Result<Option<String>, EmailError> {
    smtp_command(&mut conn, &format!("EHLO {ehlo_domain}"), 2).await?;
    if let Some(auth) = login.auth_command() {
        smtp_command(&mut conn, &auth, 2).await?;
    }

    let from_addr = sanitize_header_value(&msg.from_email);
    let to_addr = sanitize_header_value(&msg.to);
    smtp_command(&mut conn, &format!("MAIL FROM:<{from_addr}>"), 2).await?;
    smtp_command(&mut conn, &format!("RCPT TO:<{to_addr}>"), 2).await?;
    smtp_command(&mut conn, "DATA", 3).await?;

    let message_id = new_message_id();
    let mime = mime_message(msg, &message_id);
    smtp_write(&mut conn, dot_stuff_mime(&mime).as_bytes()).await?;
    let reply = smtp_expect(&mut conn, 2).await?;

    let _ = smtp_command(&mut conn, "QUIT", 2).await;
    Ok(smtp_answer_message_id(&reply, &message_id))
}

impl SmtpTransport {
    /// How the session is secured; a TLS host that is no TLS name is refused
    /// before anything is sent.
    fn security(&self) -> Result<SmtpSecurity, EmailError> {
        let server_name = || {
            ServerName::try_from(self.host.clone())
                .map_err(|e| EmailError::Validation(format!("invalid TLS host: {e}")))
        };
        Ok(match self.tls_mode {
            SmtpTlsMode::None => SmtpSecurity::Plain,
            SmtpTlsMode::ImplicitTls => SmtpSecurity::ImplicitTls(server_name()?),
            SmtpTlsMode::StartTls => SmtpSecurity::StartTls(server_name()?),
        })
    }

    /// The login to send, fetching an XOAUTH2 token when the config asks for one.
    async fn login(&self) -> Result<SmtpLogin<'_>, EmailError> {
        Ok(match &self.auth {
            SmtpAuth::None => SmtpLogin::None,
            SmtpAuth::Plain { username, password } => SmtpLogin::Plain { username, password },
            SmtpAuth::XOAuth2 {
                username,
                access_token,
                oauth_config,
            } => {
                let token = if let Some(tok) = access_token {
                    tok.clone()
                } else if let (Some(svc), Some(cfg)) = (&self.oauth_service, oauth_config) {
                    svc.get_access_token(cfg).await?
                } else {
                    return Err(EmailError::OAuth(
                        "XOAUTH2 requires access_token or oauth_service + oauth_config".to_owned(),
                    ));
                };
                SmtpLogin::XOAuth2 { username, token }
            }
        })
    }
}

#[async_trait]
impl MailTransport for SmtpTransport {
    fn provider_name(&self) -> &'static str {
        "SMTP"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let security = self.security()?;
        let login = self.login().await?;
        let SmtpTimeouts {
            connection,
            greeting,
            socket: idle,
        } = self.timeouts;
        // Setting the session up, from the DNS lookup to the end of a STARTTLS
        // upgrade, is done by then, as nodemailer's connectionTimeout has it;
        // the greeting and the upgrade each also get at most `greeting`.
        let deadline = instant_after(connection);
        let step_deadline = || instant_after(greeting).min(deadline);

        let addr = format!("{}:{}", self.host, self.port);
        let tcp: Box<dyn SmtpStream> = Box::new(
            by_deadline(deadline, TcpStream::connect(&addr))
                .await
                .map_err(|e| EmailError::Transport(format!("SMTP connect {addr}: {e}")))?,
        );
        let mut conn = match &security {
            SmtpSecurity::ImplicitTls(name) => {
                smtp_tls(
                    build_tls_connector(),
                    name.clone(),
                    tcp,
                    "SMTP TLS handshake",
                    deadline,
                    idle,
                )
                .await?
            }
            SmtpSecurity::Plain | SmtpSecurity::StartTls(_) => SmtpConnection {
                reader: BufReader::new(tcp),
                idle,
            },
        };
        smtp_greeting(&mut conn, step_deadline()).await?;
        if let SmtpSecurity::StartTls(name) = security {
            smtp_command(&mut conn, &format!("EHLO {}", self.ehlo_domain), 2).await?;
            smtp_command(&mut conn, "STARTTLS", 2).await?;
            let tcp = conn.reader.into_inner();
            let handshake_deadline = step_deadline();
            conn = smtp_tls(
                build_tls_connector(),
                name,
                tcp,
                "STARTTLS handshake",
                handshake_deadline,
                idle,
            )
            .await?;
        }
        run_smtp_session(conn, &self.ehlo_domain, &login, message).await
    }
}

// ============================================================================
// 5. AWS SigV4 + Remaining 6 HTTP Email Transports
// ============================================================================

/// What SigV4 percent-encodes in a canonical query: everything but the unreserved
/// characters `A-Z a-z 0-9 - _ . ~` (AWS's `UriEncode`), so `2010-03-31` stays as it is.
const AWS_URI_ENCODE_SET: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
    .remove(b'-')
    .remove(b'_')
    .remove(b'.')
    .remove(b'~');

fn hmac_sha256(key: &[u8], data: &[u8]) -> lc_hmac::Tag {
    lc_hmac::sign(&lc_hmac::Key::new(lc_hmac::HMAC_SHA256, key), data)
}

/// A request header's value, or a validation error naming why it cannot be one
/// (a line break or another control character in a credential).
fn header_value(raw: &str) -> Result<HeaderValue, EmailError> {
    HeaderValue::from_str(raw).map_err(|e| EmailError::Validation(e.to_string()))
}

/// Computes AWS Signature Version 4 headers (`Authorization`, `x-amz-date`,
/// `x-amz-content-sha256`, optional `x-amz-security-token`) for any AWS service.
#[allow(clippy::too_many_arguments)]
pub fn sign_aws_sigv4(
    method: &str,
    url: &str,
    region: &str,
    service: &str,
    access_key_id: &str,
    secret_access_key: &str,
    session_token: Option<&str>,
    body: &[u8],
    now: DateTime<Utc>,
) -> Result<HeaderMap, EmailError> {
    let parsed = Url::parse(url).map_err(|e| EmailError::Validation(e.to_string()))?;
    let host = parsed
        .host_str()
        .ok_or_else(|| EmailError::Validation("AWS URL missing host".to_owned()))?;
    let host_header = match parsed.port() {
        Some(p) => format!("{host}:{p}"),
        None => host.to_owned(),
    };
    let canonical_uri = parsed.path();
    let mut query_pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    query_pairs.sort();
    let canonical_query = query_pairs
        .iter()
        .map(|(k, v)| {
            format!(
                "{}={}",
                percent_encoding::utf8_percent_encode(k, AWS_URI_ENCODE_SET),
                percent_encoding::utf8_percent_encode(v, AWS_URI_ENCODE_SET),
            )
        })
        .collect::<Vec<_>>()
        .join("&");

    let amz_date = now.format("%Y%m%dT%H%M%SZ").to_string();
    let date_stamp = now.format("%Y%m%d").to_string();
    let payload_hash = hex::encode(Sha256::digest(body));

    let mut signed_headers_map: BTreeMap<String, String> = BTreeMap::new();
    signed_headers_map.insert("host".to_owned(), host_header.clone());
    signed_headers_map.insert("x-amz-content-sha256".to_owned(), payload_hash.clone());
    signed_headers_map.insert("x-amz-date".to_owned(), amz_date.clone());
    if let Some(tok) = session_token {
        signed_headers_map.insert("x-amz-security-token".to_owned(), tok.to_owned());
    }

    let mut canonical_headers = String::new();
    let mut signed_headers_list = Vec::new();
    for (k, v) in &signed_headers_map {
        canonical_headers.push_str(k);
        canonical_headers.push(':');
        canonical_headers.push_str(v.trim());
        canonical_headers.push('\n');
        signed_headers_list.push(k.as_str());
    }
    let signed_headers = signed_headers_list.join(";");

    let canonical_request = format!(
        "{method}\n{canonical_uri}\n{canonical_query}\n{canonical_headers}\n{signed_headers}\n{payload_hash}"
    );
    let credential_scope = format!("{date_stamp}/{region}/{service}/aws4_request");
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{credential_scope}\n{}",
        hex::encode(Sha256::digest(canonical_request.as_bytes()))
    );

    let k_date = hmac_sha256(
        format!("AWS4{secret_access_key}").as_bytes(),
        date_stamp.as_bytes(),
    );
    let k_region = hmac_sha256(k_date.as_ref(), region.as_bytes());
    let k_service = hmac_sha256(k_region.as_ref(), service.as_bytes());
    let k_signing = hmac_sha256(k_service.as_ref(), b"aws4_request");
    let signature = hex::encode(hmac_sha256(k_signing.as_ref(), string_to_sign.as_bytes()));

    let auth_value = format!(
        "AWS4-HMAC-SHA256 Credential={access_key_id}/{credential_scope}, SignedHeaders={signed_headers}, Signature={signature}"
    );

    let mut headers = HeaderMap::new();
    headers.insert(
        HeaderName::from_static("x-amz-date"),
        header_value(&amz_date)?,
    );
    headers.insert(
        HeaderName::from_static("x-amz-content-sha256"),
        header_value(&payload_hash)?,
    );
    headers.insert(http::header::AUTHORIZATION, header_value(&auth_value)?);
    if let Some(tok) = session_token {
        headers.insert(
            HeaderName::from_static("x-amz-security-token"),
            header_value(tok)?,
        );
    }
    Ok(headers)
}

/// Whether `value` is an AWS Region code: two or three letter groups and a number of
/// at most two digits, such as `us-east-1` or `us-gov-west-1` (Node's `isAwsRegion`,
/// `Common/Types/Cloud/AwsRegionCode.ts`).
fn is_aws_region(value: &str) -> bool {
    let lower = value.trim().to_ascii_lowercase();
    let parts: Vec<&str> = lower.split('-').collect();
    if !(3..=4).contains(&parts.len()) || value.len() > 25 {
        return false;
    }
    let (number, words) = (parts[parts.len() - 1], &parts[..parts.len() - 1]);
    (1..=2).contains(&number.len())
        && number.bytes().all(|b| b.is_ascii_digit())
        && words
            .iter()
            .all(|w| !w.is_empty() && w.bytes().all(|b| b.is_ascii_lowercase()))
}

/// The SES v2 API origin of `region` (already trimmed and lowercased):
/// `https://email.{region}.amazonaws.com`, or `.amazonaws.com.cn` in the China
/// partition. The Region is checked first: it becomes part of a host name a tenant
/// wrote (Node's `AmazonSesMailProvider.getHost`).
fn amazon_ses_origin(region: &str) -> Result<String, EmailError> {
    if !is_aws_region(region) {
        let shown: String = region.chars().take(40).collect();
        return Err(EmailError::Validation(format!(
            "\"{shown}\" is not an AWS Region. Set the Amazon SES Region to a code such as us-east-1."
        )));
    }
    let domain = if region.starts_with("cn-") {
        "amazonaws.com.cn"
    } else {
        "amazonaws.com"
    };
    Ok(format!("https://email.{region}.{domain}"))
}

/// Amazon SES v2 outbound email transport (AWS SigV4 over `email.{region}.amazonaws.com`).
#[derive(Debug, Clone)]
pub struct AmazonSesTransport {
    /// AWS region (e.g. `us-east-1`).
    pub region: String,
    /// AWS access key ID.
    pub access_key_id: String,
    /// AWS secret access key.
    pub secret_access_key: String,
    /// Optional AWS session token (STS/IRSA).
    pub session_token: Option<String>,
    /// Optional base URL override for local mock tests.
    pub base_url: Option<String>,
    /// Shared HTTP mail retry engine.
    pub api: HttpMailApi,
}

#[async_trait]
impl MailTransport for AmazonSesTransport {
    fn provider_name(&self) -> &'static str {
        "AmazonSES"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let region = self.region.trim().to_ascii_lowercase();
        let origin = amazon_ses_origin(&region)?;
        let base = self.base_url.as_deref().unwrap_or(&origin);
        let url = format!("{}/v2/email/outbound-emails", base.trim_end_matches('/'));
        let mime = build_mime_message(message);
        let payload = json!({
            "FromEmailAddress": ses_mailbox(&message.from_email, message.from_name.as_deref()),
            "Destination": { "ToAddresses": [message.to] },
            "Content": { "Raw": { "Data": STANDARD.encode(mime.as_bytes()) } }
        })
        .to_string()
        .into_bytes();

        let mut headers = sign_aws_sigv4(
            "POST",
            &url,
            &region,
            "ses",
            &self.access_key_id,
            &self.secret_access_key,
            self.session_token.as_deref(),
            &payload,
            Utc::now(),
        )?;
        headers.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );

        let slot = HttpMailApi::slot_key("AmazonSES", None, &self.access_key_id);
        let secrets = [self.secret_access_key.as_str(), self.access_key_id.as_str()];
        self.api
            .send(
                "AmazonSES",
                &slot,
                &url,
                headers,
                payload,
                &secrets,
                |status, resp_hdrs, body| {
                    if status.is_success() {
                        return Ok(json_answer_message_id(body, "MessageId"));
                    }
                    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                    let err_type = resp_hdrs
                        .get("x-amzn-errortype")
                        .and_then(|v| v.to_str().ok())
                        .map(|s| s.split(':').next().unwrap_or(s))
                        .unwrap_or("")
                        .to_owned();
                    let msg = parsed
                        .get("message")
                        .or_else(|| parsed.get("Message"))
                        .and_then(Value::as_str)
                        .unwrap_or(body)
                        .to_owned();
                    let code = status.as_u16();
                    let retryable = HttpMailApi::is_retryable_status(code)
                        || err_type == "TooManyRequestsException";
                    Err(EmailError::Provider {
                        provider: "AmazonSES".to_owned(),
                        status_code: Some(code),
                        message: msg.clone(),
                        is_retryable: retryable,
                        retry_after_secs: None,
                        refused_inline_images: InlineImageRefusal::is_amazon_ses_refusal(
                            code, &err_type, &msg,
                        ),
                    })
                },
            )
            .await
    }
}

/// Microsoft Graph `/v1.0/users/{from}/sendMail` transport (expects HTTP `202`).
#[derive(Debug, Clone)]
pub struct MicrosoftGraphTransport {
    /// Bearer OAuth2 access token with `Mail.Send`.
    pub access_token: String,
    /// Graph origin (`https://graph.microsoft.com`, `https://graph.microsoft.us`, or mock URL).
    pub base_url: String,
    /// Shared HTTP mail retry engine.
    pub api: HttpMailApi,
}

#[async_trait]
impl MailTransport for MicrosoftGraphTransport {
    fn provider_name(&self) -> &'static str {
        "MicrosoftGraph"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let encoded_from = percent_encoding::utf8_percent_encode(
            &message.from_email,
            percent_encoding::NON_ALPHANUMERIC,
        );
        let url = format!(
            "{}/v1.0/users/{encoded_from}/sendMail",
            self.base_url.trim_end_matches('/')
        );

        let mut attachments: Vec<Value> = message
            .inline_images
            .iter()
            .map(|img| {
                json!({
                    "@odata.type": "#microsoft.graph.fileAttachment",
                    "name": img.file_name,
                    "contentType": img.mime_type,
                    "contentBytes": img.base64,
                    "isInline": true,
                    "contentId": img.content_id,
                })
            })
            .collect();
        for att in &message.attachments {
            attachments.push(json!({
                "@odata.type": "#microsoft.graph.fileAttachment",
                "name": att.file_name,
                "contentType": att.mime_type,
                "contentBytes": att.base64,
                "isInline": false,
            }));
        }

        let payload = json!({
            "message": {
                "subject": message.subject,
                "body": { "contentType": "HTML", "content": message.html },
                "toRecipients": [{ "emailAddress": { "address": message.to } }],
                "attachments": attachments
            },
            "saveToSentItems": false
        })
        .to_string()
        .into_bytes();

        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::AUTHORIZATION,
            header_value(&format!("Bearer {}", self.access_token))?,
        );
        headers.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );

        let slot = HttpMailApi::slot_key("MicrosoftGraph", None, &self.access_token);
        let secrets = [self.access_token.as_str()];
        self.api
            .send(
                "MicrosoftGraph",
                &slot,
                &url,
                headers,
                payload,
                &secrets,
                |status, _, body| {
                    // Graph answers 202 with no id of the email, and posts no
                    // delivery events to match one to (Node, #12950).
                    if status.is_success() {
                        return Ok(None);
                    }
                    let code = status.as_u16();
                    Err(EmailError::Provider {
                        provider: "MicrosoftGraph".to_owned(),
                        status_code: Some(code),
                        message: body.to_owned(),
                        is_retryable: HttpMailApi::is_retryable_status(code),
                        retry_after_secs: None,
                        refused_inline_images: InlineImageRefusal::is_microsoft_graph_refusal(
                            code, body,
                        ),
                    })
                },
            )
            .await
    }
}

/// Mailgun `/v3/{domain}/messages.mime` transport (Basic auth `api:<key>`).
#[derive(Debug, Clone)]
pub struct MailgunTransport {
    /// Mailgun sending domain.
    pub domain: String,
    /// Mailgun API key.
    pub api_key: String,
    /// API base URL (`https://api.mailgun.net`, `https://api.eu.mailgun.net`, or mock URL).
    pub base_url: String,
    /// Shared HTTP mail retry engine.
    pub api: HttpMailApi,
}

#[async_trait]
impl MailTransport for MailgunTransport {
    fn provider_name(&self) -> &'static str {
        "Mailgun"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let url = format!(
            "{}/v3/{}/messages.mime",
            self.base_url.trim_end_matches('/'),
            self.domain.trim()
        );
        let mime = build_mime_message(message);
        let boundary = format!("ou-mg-{}", Uuid::new_v4().simple());
        let mut form_body = Vec::new();
        form_body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"to\"\r\n\r\n{}\r\n",
                message.to
            )
            .as_bytes(),
        );
        form_body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"message\"; filename=\"message.mime\"\r\nContent-Type: message/rfc822\r\n\r\n"
            )
            .as_bytes(),
        );
        form_body.extend_from_slice(mime.as_bytes());
        form_body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());

        let basic = STANDARD.encode(format!("api:{}", self.api_key).as_bytes());
        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::AUTHORIZATION,
            header_value(&format!("Basic {basic}"))?,
        );
        headers.insert(
            http::header::CONTENT_TYPE,
            header_value(&format!("multipart/form-data; boundary={boundary}"))?,
        );

        let slot = HttpMailApi::slot_key("Mailgun", Some(&self.domain), &self.api_key);
        let secrets = [self.api_key.as_str()];
        self.api
            .send(
                "Mailgun",
                &slot,
                &url,
                headers,
                form_body,
                &secrets,
                |status, _, body| {
                    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                    if status.is_success() {
                        return Ok(json_answer_message_id(body, "id"));
                    }
                    let code = status.as_u16();
                    let msg = parsed
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or(body)
                        .to_owned();
                    Err(EmailError::Provider {
                        provider: "Mailgun".to_owned(),
                        status_code: Some(code),
                        message: msg.clone(),
                        is_retryable: HttpMailApi::is_retryable_status(code),
                        retry_after_secs: None,
                        refused_inline_images: InlineImageRefusal::is_mailgun_refusal(code, &msg),
                    })
                },
            )
            .await
    }
}

/// Postmark `/email` transport (`X-Postmark-Server-Token`, `cid:<id>` attachments).
#[derive(Debug, Clone)]
pub struct PostmarkTransport {
    /// Postmark Server API token.
    pub server_token: String,
    /// Base URL (`https://api.postmarkapp.com` or mock URL).
    pub base_url: String,
    /// Shared HTTP mail retry engine.
    pub api: HttpMailApi,
}

#[async_trait]
impl MailTransport for PostmarkTransport {
    fn provider_name(&self) -> &'static str {
        "Postmark"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let url = format!("{}/email", self.base_url.trim_end_matches('/'));
        let text_body = message
            .text
            .clone()
            .unwrap_or_else(|| EmailPlainText::from_html(&message.html, None));

        let mut attachments: Vec<Value> = message
            .inline_images
            .iter()
            .map(|img| {
                json!({
                    "Name": img.file_name,
                    "Content": img.base64,
                    "ContentType": img.mime_type,
                    "ContentID": format!("cid:{}", img.content_id),
                })
            })
            .collect();
        for att in &message.attachments {
            attachments.push(json!({
                "Name": att.file_name,
                "Content": att.base64,
                "ContentType": att.mime_type,
            }));
        }

        let payload = json!({
            "From": format_mailbox(&message.from_email, message.from_name.as_deref()),
            "To": message.to,
            "Subject": message.subject,
            "HtmlBody": message.html,
            "TextBody": text_body,
            "Attachments": attachments,
        })
        .to_string()
        .into_bytes();

        let mut headers = HeaderMap::new();
        headers.insert(
            HeaderName::from_static("x-postmark-server-token"),
            header_value(&self.server_token)?,
        );
        headers.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );

        let slot = HttpMailApi::slot_key("Postmark", None, &self.server_token);
        let secrets = [self.server_token.as_str()];
        self.api
            .send(
                "Postmark",
                &slot,
                &url,
                headers,
                payload,
                &secrets,
                |status, _, body| {
                    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                    if status.is_success() {
                        return Ok(json_answer_message_id(body, "MessageID"));
                    }
                    let code = status.as_u16();
                    let err_code = parsed.get("ErrorCode").and_then(Value::as_i64);
                    let msg = parsed
                        .get("Message")
                        .and_then(Value::as_str)
                        .unwrap_or(body)
                        .to_owned();
                    Err(EmailError::Provider {
                        provider: "Postmark".to_owned(),
                        status_code: Some(code),
                        message: msg.clone(),
                        is_retryable: HttpMailApi::is_retryable_status(code),
                        retry_after_secs: None,
                        refused_inline_images: InlineImageRefusal::is_postmark_refusal(
                            code, err_code, &msg,
                        ),
                    })
                },
            )
            .await
    }
}

/// Resend `/emails` transport (Bearer auth, `Idempotency-Key`, non-retryable quota errors).
#[derive(Debug, Clone)]
pub struct ResendTransport {
    /// Resend API key.
    pub api_key: String,
    /// Base URL (`https://api.resend.com` or mock URL).
    pub base_url: String,
    /// Shared HTTP mail retry engine.
    pub api: HttpMailApi,
}

#[async_trait]
impl MailTransport for ResendTransport {
    fn provider_name(&self) -> &'static str {
        "Resend"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let url = format!("{}/emails", self.base_url.trim_end_matches('/'));
        let text_body = message
            .text
            .clone()
            .unwrap_or_else(|| EmailPlainText::from_html(&message.html, None));

        let mut attachments: Vec<Value> = message
            .inline_images
            .iter()
            .map(|img| {
                json!({
                    "filename": img.file_name,
                    "content": img.base64,
                    "content_type": img.mime_type,
                    "content_id": img.content_id,
                })
            })
            .collect();
        for att in &message.attachments {
            attachments.push(json!({
                "filename": att.file_name,
                "content": att.base64,
                "content_type": att.mime_type,
            }));
        }

        let payload = json!({
            "from": format_mailbox(&message.from_email, message.from_name.as_deref()),
            "to": [message.to],
            "subject": message.subject,
            "html": message.html,
            "text": text_body,
            "attachments": attachments,
        })
        .to_string()
        .into_bytes();

        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::AUTHORIZATION,
            header_value(&format!("Bearer {}", self.api_key))?,
        );
        headers.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        if let Some(key) = &message.idempotency_key {
            headers.insert(
                HeaderName::from_static("idempotency-key"),
                header_value(key)?,
            );
        }

        let slot = HttpMailApi::slot_key("Resend", None, &self.api_key);
        let secrets = [self.api_key.as_str()];
        self.api
            .send(
                "Resend",
                &slot,
                &url,
                headers,
                payload,
                &secrets,
                |status, _, body| {
                    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                    if status.is_success() {
                        return Ok(json_answer_message_id(body, "id"));
                    }
                    let code = status.as_u16();
                    let name = parsed
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_owned();
                    let msg = parsed
                        .get("message")
                        .and_then(Value::as_str)
                        .unwrap_or(body)
                        .to_owned();
                    // Quota exhaustion errors are non-retryable even if status is 429.
                    let is_quota = matches!(
                        name.as_str(),
                        "daily_quota_exceeded" | "monthly_quota_exceeded"
                    );
                    let retryable = !is_quota && HttpMailApi::is_retryable_status(code);
                    Err(EmailError::Provider {
                        provider: "Resend".to_owned(),
                        status_code: Some(code),
                        message: msg.clone(),
                        is_retryable: retryable,
                        retry_after_secs: None,
                        refused_inline_images: InlineImageRefusal::is_resend_refusal(
                            code, &name, &msg,
                        ),
                    })
                },
            )
            .await
    }
}

/// SendGrid `/v3/mail/send` transport (Bearer auth, extracts `X-Message-Id`).
#[derive(Debug, Clone)]
pub struct SendGridTransport {
    /// SendGrid API key.
    pub api_key: String,
    /// Base URL (`https://api.sendgrid.com` or mock URL).
    pub base_url: String,
    /// Shared HTTP mail retry engine.
    pub api: HttpMailApi,
}

#[async_trait]
impl MailTransport for SendGridTransport {
    fn provider_name(&self) -> &'static str {
        "SendGrid"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let url = format!("{}/v3/mail/send", self.base_url.trim_end_matches('/'));
        let text_body = message
            .text
            .clone()
            .unwrap_or_else(|| EmailPlainText::from_html(&message.html, None));

        let mut attachments: Vec<Value> = message
            .inline_images
            .iter()
            .map(|img| {
                json!({
                    "content": img.base64,
                    "type": img.mime_type,
                    "filename": img.file_name,
                    "disposition": "inline",
                    "content_id": img.content_id,
                })
            })
            .collect();
        for att in &message.attachments {
            attachments.push(json!({
                "content": att.base64,
                "type": att.mime_type,
                "filename": att.file_name,
                "disposition": "attachment",
            }));
        }

        let mut payload_obj = json!({
            "personalizations": [{ "to": [{ "email": message.to }] }],
            "from": { "email": message.from_email, "name": message.from_name.as_deref().unwrap_or("OneUptime") },
            "subject": message.subject,
            "content": [
                { "type": "text/plain", "value": text_body },
                { "type": "text/html", "value": message.html }
            ]
        });
        if !attachments.is_empty() {
            if let Some(obj) = payload_obj.as_object_mut() {
                obj.insert("attachments".to_owned(), Value::Array(attachments));
            }
        }
        let payload = payload_obj.to_string().into_bytes();

        let mut headers = HeaderMap::new();
        headers.insert(
            http::header::AUTHORIZATION,
            header_value(&format!("Bearer {}", self.api_key))?,
        );
        headers.insert(
            http::header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );

        let slot = HttpMailApi::slot_key("SendGrid", None, &self.api_key);
        let secrets = [self.api_key.as_str()];
        self.api
            .send(
                "SendGrid",
                &slot,
                &url,
                headers,
                payload,
                &secrets,
                |status, resp_hdrs, body| {
                    if status.is_success() {
                        let msg_id = resp_hdrs.get("x-message-id").map(HeaderValue::to_str);
                        return Ok(msg_id.and_then(Result::ok).and_then(normalize_message_id));
                    }
                    let code = status.as_u16();
                    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
                    let fields: Vec<String> = parsed
                        .get("errors")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|e| {
                                    e.get("field").and_then(Value::as_str).map(str::to_owned)
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    Err(EmailError::Provider {
                        provider: "SendGrid".to_owned(),
                        status_code: Some(code),
                        message: body.to_owned(),
                        is_retryable: HttpMailApi::is_retryable_status(code),
                        retry_after_secs: None,
                        refused_inline_images: InlineImageRefusal::is_sendgrid_refusal(
                            Some(code),
                            &fields,
                        ),
                    })
                },
            )
            .await
    }
}

// ============================================================================
// 6. Delivery Event Webhook Verifiers (SendGrid, Mailgun, Postmark, Resend, SES/SNS)
// ============================================================================

/// Outcome of verifying an inbound email provider delivery event webhook.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EmailEventVerification {
    /// Whether the webhook passed cryptographic / auth verification.
    pub verified: bool,
    /// Human-readable refusal reason when `verified == false`.
    pub message: Option<String>,
}

impl EmailEventVerification {
    fn ok() -> Self {
        Self {
            verified: true,
            message: None,
        }
    }

    fn refused(msg: impl Into<String>) -> Self {
        Self {
            verified: false,
            message: Some(msg.into()),
        }
    }
}

fn ct_eq_secret(presented: &str, saved: &str) -> bool {
    let a = Sha256::digest(presented.as_bytes());
    let b = Sha256::digest(saved.as_bytes());
    bool::from(a.as_slice().ct_eq(b.as_slice()))
}

fn decode_pem_block(pem: &str, label_substr: &str) -> Result<Vec<u8>, EmailError> {
    let mut in_block = false;
    let mut b64 = String::new();
    for line in pem.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("-----BEGIN ") && trimmed.contains(label_substr) {
            in_block = true;
            continue;
        }
        if trimmed.starts_with("-----END ") && in_block {
            break;
        }
        if in_block {
            b64.push_str(trimmed);
        }
    }
    if b64.is_empty() {
        return Err(EmailError::Validation(format!(
            "PEM missing {label_substr} block"
        )));
    }
    STANDARD
        .decode(&b64)
        .map_err(|e| EmailError::Validation(format!("invalid PEM base64: {e}")))
}

/// Minimal bounds-checked ASN.1 DER TLV parser returning `(tag, content_slice, rest_after_tlv)`.
fn der_read_tlv(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let tag = *input.first()?;
    let len_byte = *input.get(1)?;
    let (len, header_len) = if len_byte < 0x80 {
        (usize::from(len_byte), 2usize)
    } else {
        let num_bytes = usize::from(len_byte & 0x7f);
        if num_bytes == 0 || num_bytes > 4 || input.len() < 2 + num_bytes {
            return None;
        }
        let mut l = 0usize;
        for &b in &input[2..2 + num_bytes] {
            l = (l << 8) | usize::from(b);
        }
        (l, 2 + num_bytes)
    };
    let end = header_len.checked_add(len)?;
    if end > input.len() {
        return None;
    }
    Some((tag, &input[header_len..end], &input[end..]))
}

/// Extracts the `BIT STRING` public key bytes from a DER-encoded `SubjectPublicKeyInfo`.
pub fn extract_spki_bitstring(spki_der: &[u8]) -> Option<&[u8]> {
    let (seq_tag, seq_body, _) = der_read_tlv(spki_der)?;
    if seq_tag != 0x30 {
        return None;
    }
    let (alg_tag, _, rest) = der_read_tlv(seq_body)?;
    if alg_tag != 0x30 {
        return None;
    }
    let (bit_tag, bit_body, _) = der_read_tlv(rest)?;
    if bit_tag != 0x03 || bit_body.len() < 2 || bit_body[0] != 0 {
        return None;
    }
    Some(&bit_body[1..])
}

/// Extracts the `SubjectPublicKeyInfo` `BIT STRING` bytes from a DER-encoded X.509 Certificate.
pub fn extract_x509_cert_public_key_bitstring(cert_der: &[u8]) -> Option<&[u8]> {
    let (cert_tag, cert_body, _) = der_read_tlv(cert_der)?;
    let (tbs_tag, mut tbs_rest, _) = der_read_tlv(cert_body)?;
    if cert_tag != 0x30 || tbs_tag != 0x30 {
        return None;
    }
    // An optional `[0] EXPLICIT version` (absent in a v1 certificate), then
    // serialNumber, signature, issuer, validity and subject come before the key.
    let skipped = if tbs_rest.first() == Some(&0xA0) {
        6
    } else {
        5
    };
    for _ in 0..skipped {
        tbs_rest = der_read_tlv(tbs_rest)?.2;
    }
    extract_spki_bitstring(tbs_rest)
}

/// Verifies SendGrid Signed Event Webhook (ECDSA P-256 SHA-256 over `timestamp + raw_body`).
pub fn verify_sendgrid_event(
    verification_key: &str,
    signature_b64: Option<&str>,
    timestamp: Option<&str>,
    raw_body: &str,
) -> EmailEventVerification {
    let (Some(sig_raw), Some(ts_raw)) = (signature_b64, timestamp) else {
        return EmailEventVerification::refused("SendGrid signature headers are missing.");
    };
    let key_trimmed = verification_key.trim();
    if key_trimmed.is_empty() || key_trimmed.len() > MAX_SIGNED_TEXT_LENGTH {
        return EmailEventVerification::refused("Invalid SendGrid verification key.");
    }
    let spki_der = if key_trimmed.contains("BEGIN PUBLIC KEY") {
        match decode_pem_block(key_trimmed, "PUBLIC KEY") {
            Ok(d) => d,
            Err(_) => return EmailEventVerification::refused("Invalid SendGrid PEM public key."),
        }
    } else {
        let compact: String = key_trimmed.chars().filter(|c| !c.is_whitespace()).collect();
        match STANDARD.decode(&compact) {
            Ok(d) => d,
            Err(_) => {
                return EmailEventVerification::refused("Invalid SendGrid base64 public key.")
            }
        }
    };
    let Some(ec_point) = extract_spki_bitstring(&spki_der) else {
        return EmailEventVerification::refused("SendGrid verification key is not valid SPKI.");
    };
    let sig_trimmed = sig_raw.trim();
    if sig_trimmed.len() > MAX_SIGNED_TEXT_LENGTH {
        return EmailEventVerification::refused("SendGrid signature header is too long.");
    }
    let Ok(sig_bytes) = STANDARD.decode(sig_trimmed) else {
        return EmailEventVerification::refused("SendGrid signature is not valid base64.");
    };

    let signed_payload = format!("{}{raw_body}", ts_raw.trim());
    let pub_key = UnparsedPublicKey::new(&ECDSA_P256_SHA256_ASN1, ec_point);
    if pub_key
        .verify(signed_payload.as_bytes(), &sig_bytes)
        .is_ok()
    {
        EmailEventVerification::ok()
    } else {
        EmailEventVerification::refused("SendGrid ECDSA signature mismatch.")
    }
}

/// Verifies Mailgun webhook `signature: { timestamp, token, signature }` (HMAC-SHA256 hex).
pub fn verify_mailgun_event(signing_key: &str, body: &Value) -> EmailEventVerification {
    let Some(sig_obj) = body.get("signature").and_then(Value::as_object) else {
        return EmailEventVerification::refused("Mailgun event missing signature object.");
    };
    let (Some(ts), Some(tok), Some(sig_hex)) = (
        sig_obj.get("timestamp").and_then(Value::as_str),
        sig_obj.get("token").and_then(Value::as_str),
        sig_obj.get("signature").and_then(Value::as_str),
    ) else {
        return EmailEventVerification::refused("Mailgun signature fields missing.");
    };
    if ts.len() + tok.len() > MAX_SIGNED_TEXT_LENGTH || sig_hex.len() != 64 {
        return EmailEventVerification::refused("Malformed Mailgun signature.");
    }
    let Ok(presented) = hex::decode(sig_hex) else {
        return EmailEventVerification::refused("Mailgun signature is not valid hex.");
    };
    let expected = hmac_sha256(
        signing_key.trim().as_bytes(),
        format!("{ts}{tok}").as_bytes(),
    );
    if bool::from(presented.as_slice().ct_eq(expected.as_ref())) {
        EmailEventVerification::ok()
    } else {
        EmailEventVerification::refused("Mailgun signature mismatch.")
    }
}

/// Verifies Postmark HTTP Basic Auth webhook credentials in constant time.
pub fn verify_postmark_event(
    username: &str,
    password: &str,
    authorization_header: Option<&str>,
) -> EmailEventVerification {
    let raw = authorization_header.unwrap_or("").trim();
    if raw.len() > MAX_SIGNED_TEXT_LENGTH {
        return EmailEventVerification::refused("Postmark Authorization header too long.");
    }
    let Some(b64_part) = raw
        .strip_prefix("Basic ")
        .or_else(|| raw.strip_prefix("basic "))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return EmailEventVerification::refused("Missing Postmark Basic Authorization header.");
    };
    let Ok(decoded_bytes) = STANDARD.decode(b64_part) else {
        return EmailEventVerification::refused("Invalid Basic Authorization base64.");
    };
    let Ok(decoded) = String::from_utf8(decoded_bytes) else {
        return EmailEventVerification::refused("Invalid Basic Authorization UTF-8.");
    };
    let Some((u, p)) = decoded.split_once(':') else {
        return EmailEventVerification::refused("Basic Authorization missing colon.");
    };
    let u_ok = ct_eq_secret(u, username);
    let p_ok = ct_eq_secret(p, password);
    if u_ok && p_ok {
        EmailEventVerification::ok()
    } else {
        EmailEventVerification::refused("Postmark Basic Authorization mismatch.")
    }
}

/// Verifies Resend / Svix webhook (`whsec_` HMAC-SHA256 ±300s).
pub fn verify_resend_event(
    signing_secret: &str,
    svix_id: &str,
    svix_timestamp: &str,
    svix_signature: &str,
    raw_body: &[u8],
    now_secs: i64,
) -> EmailEventVerification {
    if verify_standard_webhook(
        signing_secret,
        svix_id,
        svix_timestamp,
        svix_signature,
        raw_body,
        now_secs,
        DEFAULT_TIMESTAMP_TOLERANCE_SECS,
    ) {
        EmailEventVerification::ok()
    } else {
        EmailEventVerification::refused("Resend Svix webhook signature verification failed.")
    }
}

fn is_amazon_sns_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("sns.") else {
        return false;
    };
    let region = if let Some(r) = rest.strip_suffix(".amazonaws.com") {
        r
    } else if let Some(r) = rest.strip_suffix(".amazonaws.com.cn") {
        r
    } else {
        return false;
    };
    !region.is_empty()
        && region
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Validates Amazon SNS `SigningCertURL` against strict host & path rules.
pub fn is_valid_sns_signing_cert_url(raw_url: &str) -> bool {
    if raw_url.len() > 2_048 {
        return false;
    }
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return false;
    }
    if !parsed.host_str().is_some_and(is_amazon_sns_host) {
        return false;
    }
    let path = parsed.path();
    let Some(middle) = path
        .strip_prefix("/SimpleNotificationService-")
        .and_then(|p| p.strip_suffix(".pem"))
    else {
        return false;
    };
    !middle.is_empty() && middle.bytes().all(|b| b.is_ascii_alphanumeric())
}

/// Validates Amazon SNS `SubscribeURL` for `SubscriptionConfirmation` host/topic guard.
pub fn is_valid_sns_subscribe_url(raw_url: &str, topic_arn: &str) -> bool {
    if raw_url.len() > 4_096 {
        return false;
    }
    let Ok(parsed) = Url::parse(raw_url) else {
        return false;
    };
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
        || parsed.fragment().is_some()
        || parsed.path() != "/"
    {
        return false;
    }
    if !parsed.host_str().is_some_and(is_amazon_sns_host) {
        return false;
    }
    let mut action_ok = false;
    let mut topic_ok = false;
    let mut token_ok = false;
    for (k, v) in parsed.query_pairs() {
        match k.as_ref() {
            "Action" => action_ok = v == "ConfirmSubscription",
            "TopicArn" => topic_ok = v == topic_arn,
            "Token" => token_ok = !v.is_empty(),
            _ => {}
        }
    }
    action_ok && topic_ok && token_ok
}

/// Builds the canonical AWS SNS string-to-sign for `Notification` and
/// `SubscriptionConfirmation` / `UnsubscribeConfirmation` messages.
pub fn sns_canonical_string_to_sign(message: &Value) -> Option<String> {
    let msg_type = message.get("Type").and_then(Value::as_str)?;
    let fields: &[&str] = match msg_type {
        "Notification" => &[
            "Message",
            "MessageId",
            "Subject",
            "Timestamp",
            "TopicArn",
            "Type",
        ],
        "SubscriptionConfirmation" | "UnsubscribeConfirmation" => &[
            "Message",
            "MessageId",
            "SubscribeURL",
            "Timestamp",
            "Token",
            "TopicArn",
            "Type",
        ],
        _ => return None,
    };

    let mut out = String::new();
    for &field in fields {
        match message.get(field) {
            None if field == "Subject" => continue,
            Some(Value::String(s)) => {
                out.push_str(field);
                out.push('\n');
                out.push_str(s);
                out.push('\n');
            }
            _ => return None,
        }
    }
    Some(out)
}

/// Verifies an Amazon SES/SNS webhook payload (TopicArn allowlist, strict
/// `SigningCertURL`, RSA-SHA1 / RSA-SHA256 canonical signature, and
/// `SubscriptionConfirmation` host guard).
pub fn verify_amazon_sns_event<F>(
    message: &Value,
    allowed_topic_arns: &[String],
    mut read_certificate_pem: F,
) -> EmailEventVerification
where
    F: FnMut(&str) -> Result<String, String>,
{
    verify_sns_message(message, allowed_topic_arns, &mut read_certificate_pem)
}

/// [`verify_amazon_sns_event`] for any certificate reader, compiled once.
fn verify_sns_message(
    message: &Value,
    allowed_topic_arns: &[String],
    read_certificate_pem: &mut dyn FnMut(&str) -> Result<String, String>,
) -> EmailEventVerification {
    let Some(topic_arn) = message.get("TopicArn").and_then(Value::as_str) else {
        return EmailEventVerification::refused("SNS message missing TopicArn.");
    };
    if !allowed_topic_arns.iter().any(|t| t == topic_arn) {
        return EmailEventVerification::refused("SNS TopicArn is not allowlisted.");
    }
    if message.get("Type").and_then(Value::as_str) == Some("SubscriptionConfirmation") {
        let sub_url = message
            .get("SubscribeURL")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !is_valid_sns_subscribe_url(sub_url, topic_arn) {
            return EmailEventVerification::refused(
                "SNS SubscribeURL is not a valid Amazon SNS confirmation URL for this TopicArn.",
            );
        }
    }

    let Some(string_to_sign) = sns_canonical_string_to_sign(message) else {
        return EmailEventVerification::refused("SNS message missing required signed fields.");
    };
    let Some(sig_b64) = message.get("Signature").and_then(Value::as_str) else {
        return EmailEventVerification::refused("SNS message missing Signature.");
    };
    let Some(version) = message.get("SignatureVersion").and_then(Value::as_str) else {
        return EmailEventVerification::refused("SNS message missing SignatureVersion.");
    };
    if version != "1" && version != "2" {
        return EmailEventVerification::refused("Unsupported SNS SignatureVersion.");
    }
    let Some(cert_url) = message.get("SigningCertURL").and_then(Value::as_str) else {
        return EmailEventVerification::refused("SNS message missing SigningCertURL.");
    };
    if !is_valid_sns_signing_cert_url(cert_url) {
        return EmailEventVerification::refused("SNS SigningCertURL is not an Amazon SNS host.");
    }

    let pem = match read_certificate_pem(cert_url) {
        Ok(p) => p,
        Err(e) => return EmailEventVerification::refused(format!("Failed reading SNS cert: {e}")),
    };
    let rsa_der = if pem.contains("BEGIN CERTIFICATE") {
        let Ok(cert_der) = decode_pem_block(&pem, "CERTIFICATE") else {
            return EmailEventVerification::refused("Malformed SNS X.509 certificate PEM.");
        };
        match extract_x509_cert_public_key_bitstring(&cert_der) {
            Some(bits) => bits.to_vec(),
            None => {
                return EmailEventVerification::refused(
                    "Could not extract public key from SNS X.509 certificate.",
                )
            }
        }
    } else if pem.contains("BEGIN PUBLIC KEY") {
        let Ok(spki_der) = decode_pem_block(&pem, "PUBLIC KEY") else {
            return EmailEventVerification::refused("Malformed SNS SPKI PEM.");
        };
        match extract_spki_bitstring(&spki_der) {
            Some(bits) => bits.to_vec(),
            None => return EmailEventVerification::refused("Malformed SNS SPKI key."),
        }
    } else {
        return EmailEventVerification::refused("SNS certificate PEM missing header.");
    };

    let Ok(sig_bytes) = STANDARD.decode(sig_b64.trim()) else {
        return EmailEventVerification::refused("Invalid SNS signature base64.");
    };
    let alg = if version == "2" {
        &RSA_PKCS1_2048_8192_SHA256
    } else {
        &RSA_PKCS1_2048_8192_SHA1_FOR_LEGACY_USE_ONLY
    };
    let verifier = UnparsedPublicKey::new(alg, rsa_der);
    if verifier
        .verify(string_to_sign.as_bytes(), &sig_bytes)
        .is_ok()
    {
        EmailEventVerification::ok()
    } else {
        EmailEventVerification::refused("SNS RSA signature verification failed.")
    }
}

// ============================================================================
// 7. BroadcastEmail (Batches of 100)
// ============================================================================

/// Summary returned by [`send_broadcast_email`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BroadcastEmailSummary {
    /// Total recipient emails processed.
    pub total: usize,
    /// Number of batches of size `<= 100`.
    pub batches: usize,
    /// Successfully sent count.
    pub delivered: usize,
    /// Failed recipient addresses with error reasons.
    pub failures: Vec<(String, String)>,
}

/// Sends a broadcast email to `recipients` in batches of [`BROADCAST_EMAIL_BATCH_SIZE`] (`100`).
pub async fn send_broadcast_email(
    transport: &dyn MailTransport,
    template_message: &EmailMessage,
    recipients: &[String],
    carried_logos: &[EmailOwnImage],
) -> BroadcastEmailSummary {
    let mut delivered = 0usize;
    let mut failures = Vec::new();
    let mut batches = 0usize;

    for chunk in recipients.chunks(BROADCAST_EMAIL_BATCH_SIZE) {
        batches += 1;
        for recipient in chunk {
            let mut msg = template_message.clone();
            msg.to = recipient.clone();
            match send_even_without_images(transport, &msg, carried_logos).await {
                Ok(_) => delivered += 1,
                Err(e) => failures.push((recipient.clone(), e.to_string())),
            }
        }
    }

    BroadcastEmailSummary {
        total: recipients.len(),
        batches,
        delivered,
        failures,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A self-signed certificate for 127.0.0.1, valid until 2126 (DER, base64).
    const CERT_DER: &str = "MIIBtTCCAVqgAwIBAgIUaSpVTOANQ4JdryNx7KJkpEo2CqkwCgYIKoZIzj0EAwIwFDESMBAGA1UEAwwJMTI3LjAuMC4xMCAXDTI2MTIxMjA3NTc0OVoYDzIxMjYxMTE4MDc1NzQ5WjAUMRIwEAYDVQQDDAkxMjcuMC4wLjEwWTATBgcqhkjOPQIBBggqhkjOPQMBBwNCAATitSFfxjXk4ElNwxYLAeN9VX/sflGCwtnohDsl/BY8HNdvfnpI86vbvsHpLo7+vUCKlKX8qmyREX3LWje20etto4GHMIGEMB0GA1UdDgQWBBTADSsCg6kBbZBNw/4i0FtDg/NEKDAfBgNVHSMEGDAWgBTADSsCg6kBbZBNw/4i0FtDg/NEKDAPBgNVHREECDAGhwR/AAABMAwGA1UdEwEB/wQCMAAwDgYDVR0PAQH/BAQDAgeAMBMGA1UdJQQMMAoGCCsGAQUFBwMBMAoGCCqGSM49BAMCA0kAMEYCIQD8hPCH2CCQ0zyB4aAKMHQozH8sfSkwWmKkbJDehNO2fwIhAMWddGPbAOQjZrJL/RSnXbBxyPhyMKbiX2ljZsAUwxL4";
    /// Its P-256 private key (PKCS#8 DER, base64).
    const KEY_DER: &str = "MIGHAgEAMBMGByqGSM49AgEGCCqGSM49AwEHBG0wawIBAQQgdNrNaljO47m56EaTH+VtsfLytwgOhDKaxNJCOFwdSAShRANCAATitSFfxjXk4ElNwxYLAeN9VX/sflGCwtnohDsl/BY8HNdvfnpI86vbvsHpLo7+vUCKlKX8qmyREX3LWje20ett";

    /// A TLS client trusting only the test certificate.
    fn client_trusting(cert: CertificateDer<'static>) -> Result<TlsConnector, rustls::Error> {
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut roots = RootCertStore::empty();
        roots.add(cert)?;
        let cfg = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        Ok(TlsConnector::from(Arc::new(cfg)))
    }

    #[tokio::test]
    async fn smtp_replies_are_read_over_an_established_tls_connection() -> TestResult {
        let cert = CertificateDer::from(STANDARD.decode(CERT_DER)?);
        let key = PrivatePkcs8KeyDer::from(STANDARD.decode(KEY_DER)?);
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let server = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(vec![cert.clone()], PrivateKeyDer::Pkcs8(key))?;
        let acceptor = TlsAcceptor::from(Arc::new(server));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let served = tokio::spawn(async move {
            let (tcp, _) = listener.accept().await?;
            let mut tls = acceptor.accept(tcp).await?;
            tls.write_all(b"220 secure ESMTP\r\n").await?;
            tls.shutdown().await
        });

        let tcp: Box<dyn SmtpStream> = Box::new(TcpStream::connect(addr).await?);
        let name = ServerName::try_from("127.0.0.1")?;
        let ten_seconds = Duration::from_secs(10);
        let deadline = Instant::now() + ten_seconds;
        let connector = client_trusting(cert);
        let mut conn = smtp_tls(connector, name, tcp, "TLS", deadline, ten_seconds).await?;
        let reply = smtp_read_reply(&mut conn).await?;
        assert_eq!(reply, (220, "220 secure ESMTP".to_owned()));
        served.await??;
        Ok(())
    }

    #[tokio::test]
    async fn a_command_to_a_server_that_hung_up_is_a_write_error() {
        let (client, server) = tokio::io::duplex(64);
        drop(server);
        let mut conn = SmtpConnection {
            reader: BufReader::new(Box::new(client)),
            idle: Duration::from_secs(10),
        };
        let result = smtp_command(&mut conn, "NOOP", 2).await;
        let message = result.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(message.starts_with("email transport error: SMTP write error:"));
    }
}
