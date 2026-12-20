//! Email delivery engine, all 7 transports (SMTP + XOAUTH2, Amazon SES v2 SigV4,
//! Microsoft Graph, Mailgun, Postmark, Resend, SendGrid), inline-image refusal
//! fallback, delivery event webhook verifiers and BroadcastEmail (batches of 100).
//! Emails are rendered from Node's own templates (`email_templates`).

use crate::credentials_checks::{read_smtp_failure, run, CredentialsCheckOutcome};
use crate::email_providers::mail_error_words;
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
use ou_cache::CacheBackend;
use ou_http_kit::{
    parse_retry_after, trusting_process_roots, verify_standard_webhook, PinnedDnsResolver,
    SsrfPolicy, TrustRoots, DEFAULT_TIMESTAMP_TOLERANCE_SECS,
};
use ou_markdown::{
    EmailInlineImage, EmailInlineImages, EmailOwnImage, EmailPlainText, EmailSize, MAX_EMAIL_BYTES,
};
use parking_lot::Mutex;
use reqwest::{redirect, Client};
use rustls::ClientConfig;
use rustls_pki_types::ServerName;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::time::Duration;
use subtle::ConstantTimeEq;
use thiserror::Error;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::time::{timeout_at, Instant};
use tokio_rustls::TlsConnector;
use url::{Host, Url};
use uuid::Uuid;

use crate::email_address::{cc_addresses, reply_to_address, to_one_line};
use crate::email_mime::{
    compose_mime, decode_base64, local_hostname, smtp_client_name, smtp_data, ComposedMessage,
    MimeIds, MimeMail,
};
use crate::email_providers::api_mailbox;
pub use crate::email_providers::{
    AmazonSesTransport, GraphOAuth, MailApiRequest, MailgunRegion, MailgunTransport,
    MicrosoftGraphTransport, PostmarkTransport, ResendTransport, SendDraw, SendGridTransport,
};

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
    /// Addresses copied (`Cc`), as given: each is sent as Node's `getCcAddresses`
    /// reads it, lowercased, once, and never the recipient's own.
    #[serde(default)]
    pub cc: Vec<String>,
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

    /// Whether the mail service still takes these credentials, asked without sending
    /// anything (#12949): `None` for a transport with nothing to ask.
    async fn check_credentials(&self) -> Option<CredentialsCheckOutcome> {
        None
    }
}

/// The longest provider message id kept (Node's `MAX_PROVIDER_MESSAGE_ID_LENGTH`).
const MAX_PROVIDER_MESSAGE_ID_LENGTH: usize = 250;

/// A provider's message id as the Email Log keeps it, so a delivery event can find
/// its email (Node's `MailProviderMessageId.normalize`): trimmed, without the angle
/// brackets a Message-ID is written in, and `None` for anything that cannot be an
/// id (empty, longer than 250 UTF-16 units, or with a space in it).
pub(crate) fn normalize_message_id(value: &str) -> Option<String> {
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
pub(crate) fn json_answer_message_id(body: &str, field: &str) -> Option<String> {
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
    send_even_without_images_linking(transport, raw_message, carried_logos, None).await
}

/// [`send_even_without_images`], with the link a note that text was cut points
/// at (`EmailSize.getRecordLink` of the email's variables): HTML too big for an
/// email is cut to `MAX_EMAIL_BYTES` with a note, on the first send and on the
/// send without images alike, as Node's `MailService` cuts it.
pub async fn send_even_without_images_linking(
    transport: &dyn MailTransport,
    raw_message: &EmailMessage,
    carried_logos: &[EmailOwnImage],
    record_link: Option<&str>,
) -> Result<EmailSendResult, EmailError> {
    let fitted = EmailSize::attach_within_limit(&raw_message.html, MAX_EMAIL_BYTES, carried_logos);
    let mut first = raw_message.clone();
    first.html = if fitted.was_fitted {
        EmailSize::link_truncated_text_notes(&fitted.html, record_link)
    } else {
        fitted.html
    };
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
            let mut retry_msg = raw_message.clone();
            retry_msg.html = without_images(&raw_message.html, record_link);
            retry_msg.text = Some(EmailPlainText::from_html(&retry_msg.html, None));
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

/// `html` with no image to attach (Node's `MailService.renderWithoutImages`):
/// every inline `data:` image, the logo included, a short note, and the whole
/// held to `MAX_EMAIL_BYTES`, its cut text's note linking to `record_link`.
fn without_images(html: &str, record_link: Option<&str>) -> String {
    let html = EmailInlineImages::leave_out(html);
    let fitted = EmailSize::cut_html(&html, MAX_EMAIL_BYTES);
    if fitted == html {
        html
    } else {
        EmailSize::link_truncated_text_notes(&fitted, record_link)
    }
}

// ============================================================================
// 3. HttpMailApi (4 attempts, 408|429|5xx, Retry-After <= 60s, Secret Scrubbing)
// ============================================================================

/// A mail service's answer as a provider reads it, its body's secrets redacted.
#[derive(Debug, Clone, Copy)]
pub struct MailApiAnswer<'a> {
    /// Its status.
    pub status: StatusCode,
    /// The words after the status on its status line, as Node's HTTP client reads
    /// them (`statusText`): the service's own, else the standard ones.
    pub status_text: &'a str,
    /// Its headers.
    pub headers: &'a HeaderMap,
    /// Its body.
    pub body: &'a str,
}

/// The words a service wrote after an answer's status, read as latin1 as Node
/// reads them; hyper keeps them only when they are not the standard ones.
fn status_text_of(resp: &reqwest::Response) -> String {
    match resp.extensions().get::<hyper::ext::ReasonPhrase>() {
        Some(reason) => reason.as_bytes().iter().map(|&b| char::from(b)).collect(),
        None => resp
            .status()
            .canonical_reason()
            .unwrap_or_default()
            .to_owned(),
    }
}

/// Shared HTTP mail retry, concurrency slot, and secret-scrubbing engine.
#[derive(Debug, Clone)]
pub struct HttpMailApi {
    client: Client,
    /// How long one request waits for its answer.
    timeout: Duration,
    /// Total attempts (default `4`).
    pub max_attempts: u32,
    /// Base backoff delay between retries: the wait before attempt `n + 1` is
    /// `base_delay * 2^(n - 1)` and a random part of up to `base_delay`, as Node's
    /// `getBackoffMs` waits (1s).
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
    trusting_process_roots(Client::builder())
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

/// Requests of one mail config in flight at once in this process when
/// `MAIL_HTTP_MAX_IN_FLIGHT_PER_CONFIG` does not say (Node's
/// `DEFAULT_MAX_IN_FLIGHT_PER_CONFIG`).
pub const DEFAULT_MAX_IN_FLIGHT_PER_CONFIG: usize = 10;

/// What the server set `MAIL_HTTP_MAX_IN_FLIGHT_PER_CONFIG` to, as it
/// started ([`set_max_in_flight_per_config`]); 0 until then.
static CONFIGURED_MAX_IN_FLIGHT_PER_CONFIG: AtomicUsize = AtomicUsize::new(0);

/// Holds every HTTP mail API of this process, made from now on, to `max`
/// requests of one mail config in flight at once
/// (`MAIL_HTTP_MAX_IN_FLIGHT_PER_CONFIG`, read once as the server starts,
/// as Node reads it once).
pub fn set_max_in_flight_per_config(max: usize) {
    CONFIGURED_MAX_IN_FLIGHT_PER_CONFIG.store(max.max(1), AtomicOrdering::Relaxed);
}

/// Requests of one mail config an HTTP mail API made now lets in flight at once.
pub fn max_in_flight_per_config() -> usize {
    match CONFIGURED_MAX_IN_FLIGHT_PER_CONFIG.load(AtomicOrdering::Relaxed) {
        0 => DEFAULT_MAX_IN_FLIGHT_PER_CONFIG,
        max => max,
    }
}

impl HttpMailApi {
    /// The client its requests go out on, for a request of a mail service's that sends
    /// nothing: a check of the credentials (`crate::credentials_checks`).
    pub(crate) fn client(&self) -> &Client {
        &self.client
    }

    /// Builds a non-redirecting HTTP client for mail provider APIs.
    pub fn new(timeout: Duration) -> Self {
        Self {
            client: no_redirect_client(timeout),
            timeout,
            max_attempts: HTTP_MAIL_MAX_ATTEMPTS,
            base_delay: Duration::from_secs(1),
            max_retry_wait: Duration::from_secs(HTTP_MAIL_MAX_RETRY_WAIT_SECS),
            slots: Arc::new(Mutex::new(HashMap::new())),
            max_in_flight_per_config: max_in_flight_per_config(),
        }
    }

    /// The same engine, waiting `timeout` for each answer: it shares this
    /// one's per-config gates, so a send with a deadline of its own still
    /// counts against its config's requests in flight.
    pub fn with_timeout(&self, timeout: Duration) -> Self {
        Self {
            client: no_redirect_client(timeout),
            timeout,
            slots: Arc::clone(&self.slots),
            ..self.clone()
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
                let jitter = self.base_delay.mul_f64(rand::random::<f64>());
                self.base_delay
                    .saturating_mul(1u32 << (attempt - 1).min(10))
                    .saturating_add(jitter)
            })
            .min(self.max_retry_wait)
    }

    /// The error a send ends with, no secret in it. Its words are the provider's
    /// own explanation, which scrubbed what the service said
    /// ([`HttpMailApi::scrub_secrets`]); a secret left in them is redacted.
    fn scrub_error(mut err: EmailError, secrets: &[&str]) -> EmailError {
        if let EmailError::Provider { message, .. } = &mut err {
            *message = Self::redact_secrets(message, secrets);
        }
        err
    }

    /// Why a request got no answer, as Node words it (`HttpMailApi.post`): it took
    /// longer than the client waits, or `host` could not be reached.
    fn unreachable(&self, provider: &str, url: &str, err: &reqwest::Error) -> String {
        let host = Url::parse(url)
            .ok()
            .and_then(|u| {
                let host = u.host_str()?.to_owned();
                Some(u.port().map_or(host.clone(), |p| format!("{host}:{p}")))
            })
            .unwrap_or_else(|| url.to_owned());
        let check = format!("Check that this server can reach {host} over HTTPS (port 443).");
        // Microsoft Graph's sends say a timeout in their own words.
        if err.is_timeout() && provider == "Microsoft Graph" {
            return format!(
                "Microsoft Graph request timed out after {}ms. Check network connectivity to graph.microsoft.com.",
                self.timeout.as_millis()
            );
        }
        if err.is_timeout() {
            let secs = self.timeout.as_secs_f64().round();
            return format!("{provider} did not answer within {secs:.0} seconds. {check}");
        }
        let mut reason = err.to_string();
        let mut source = std::error::Error::source(err);
        while let Some(cause) = source {
            reason = cause.to_string();
            source = cause.source();
        }
        format!("{provider} could not be reached at {host}: {reason}. {check}")
    }

    /// Executes an HTTP mail API request with per-config concurrency gating,
    /// 4 attempts, `408 | 429 | 5xx` retries honoring `Retry-After <= 60s`, and secret scrubbing.
    ///
    /// `parse_response` reads the provider's answer with secrets already redacted
    /// in its body (never cut short, so a long JSON error still parses).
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
        F: Fn(&MailApiAnswer<'_>) -> Result<R, EmailError>,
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
                    let status_text = status_text_of(&resp);
                    let resp_headers = resp.headers().clone();
                    let body_text = resp.text().await.unwrap_or_default();
                    let redacted = Self::redact_secrets(&body_text, secrets);
                    let answer = MailApiAnswer {
                        status,
                        status_text: &status_text,
                        headers: &resp_headers,
                        body: &redacted,
                    };
                    match parse_response(&answer) {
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
                        message: Self::redact_secrets(
                            &self.unreachable(provider, url, &err),
                            secrets,
                        ),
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

/// Formats an RFC 5322 mailbox (`Name <email>`, `"Name" <email>` or `email`)
/// as Node gives a sender to an HTTP mail API (`formatMailbox`): a name of
/// atoms and spaces as it is, any other in quotes. A name in any script goes
/// as it is: Postmark and Resend take it in their JSON's UTF-8.
pub fn format_mailbox(email: &str, name: Option<&str>) -> String {
    api_mailbox(email, name, false)
}

/// The MIME message of `msg` as Node composes it for Mailgun's `messages.mime`
/// (`MimeMessage.compose`, nodemailer's `MailComposer`): the sender's name and the
/// subject on one line, the text written from the HTML unless it is given, those
/// copied and where a reply goes as Node reads them.
pub fn build_mime_message(msg: &EmailMessage) -> String {
    compose_for_api(msg, Utc::now(), &MimeIds::random()).message
}

/// The text alternative of `msg`: as given, or written from its HTML
/// (`EmailPlainText.fromHtml`).
pub(crate) fn text_of(msg: &EmailMessage) -> String {
    msg.text
        .clone()
        .unwrap_or_else(|| EmailPlainText::from_html(&msg.html, None))
}

/// `msg` composed as `MimeMessage.compose` composes it, at `now` with `ids`.
pub(crate) fn compose_for_api(
    msg: &EmailMessage,
    now: DateTime<Utc>,
    ids: &MimeIds,
) -> ComposedMessage {
    let from_name = to_one_line(msg.from_name.as_deref().unwrap_or_default());
    let subject = to_one_line(&msg.subject);
    compose_with(msg, &from_name, &subject, now, ids)
}

/// `msg` composed with `from_name` and `subject` as nodemailer is handed them.
fn compose_with(
    msg: &EmailMessage,
    from_name: &str,
    subject: &str,
    now: DateTime<Utc>,
    ids: &MimeIds,
) -> ComposedMessage {
    let text = text_of(msg);
    let cc = cc_addresses(&msg.to, &msg.cc);
    let reply_to = reply_to_address(msg.reply_to.as_deref());
    compose_mime(
        &MimeMail {
            from_name,
            from_address: &msg.from_email,
            to: &msg.to,
            cc: &cc,
            reply_to: reply_to.as_deref(),
            subject,
            text: &text,
            html: &msg.html,
            inline_images: &msg.inline_images,
            attachments: &msg.attachments,
            headers: &msg.headers,
        },
        now,
        ids,
    )
}

/// SMTP OAuth2 grant mode (`client_credentials` or RS256 `jwt-bearer`).
#[derive(Clone)]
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

impl std::fmt::Debug for SmtpOAuthGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ClientCredentials { .. } => f
                .debug_struct("ClientCredentials")
                .field("client_secret", &"[REDACTED]")
                .finish(),
            Self::JwtBearer { subject, .. } => f
                .debug_struct("JwtBearer")
                .field("private_key_pem", &"[REDACTED]")
                .field("subject", subject)
                .finish(),
        }
    }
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
/// Maximum bytes read from an OAuth2 token endpoint response (`64 KiB`).
const MAX_OAUTH_RESPONSE_BYTES: usize = 64 * 1024;
/// Maximum characters reflected from an external OAuth2 error description.
const MAX_OAUTH_ERROR_DETAIL_CHARS: usize = 200;

/// Resolves and validates an OAuth2 token URL against `policy` and builds a
/// DNS-pinned, non-redirecting HTTP client so redirects and DNS rebinding
/// cannot pivot requests to internal or metadata hosts.
async fn build_pinned_oauth_client(
    policy: &SsrfPolicy,
    raw_url: &str,
    timeout: Duration,
) -> Result<(Url, Client), EmailError> {
    let parsed =
        Url::parse(raw_url).map_err(|e| EmailError::OAuth(format!("invalid token URL: {e}")))?;
    let scheme = parsed.scheme().to_ascii_lowercase();
    if !policy.allowed_protocols.iter().any(|p| p == &scheme) {
        return Err(EmailError::OAuth(format!(
            "token URL blocked by SSRF policy: disallowed protocol '{scheme}'"
        )));
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| EmailError::OAuth("token URL is missing a host".to_owned()))?;
    let bare_host = host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(host);
    policy
        .validate_hostname(bare_host)
        .map_err(|e| EmailError::OAuth(format!("token URL blocked by SSRF policy: {e}")))?;
    let port = parsed.port_or_known_default().unwrap_or(443);
    let resolved_ips: Vec<IpAddr> = if let Ok(ip) = bare_host.parse::<IpAddr>() {
        vec![ip]
    } else {
        let mut ips = Vec::new();
        let addrs = tokio::net::lookup_host((bare_host, port))
            .await
            .map_err(|e| EmailError::OAuth(format!("failed to resolve token URL host: {e}")))?;
        for addr in addrs {
            let ip = addr.ip();
            if !ips.contains(&ip) {
                ips.push(ip);
            }
        }
        ips
    };
    let validated = policy
        .validate_url_and_ips(raw_url, &resolved_ips)
        .map_err(|e| EmailError::OAuth(format!("token URL blocked by SSRF policy: {e}")))?;
    let mut builder = trusting_process_roots(Client::builder())
        .redirect(redirect::Policy::none())
        .timeout(timeout);
    if let Some(Host::Domain(domain)) = validated.host() {
        builder = builder.dns_resolver(Arc::new(PinnedDnsResolver::new(domain, resolved_ips)));
    }
    let client = builder
        .build()
        .map_err(|e| EmailError::OAuth(format!("failed to build OAuth HTTP client: {e}")))?;
    Ok((validated, client))
}

/// Reads at most `max_bytes` from an OAuth HTTP response body.
async fn read_bounded_oauth_body(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<String, EmailError> {
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| EmailError::OAuth(format!("failed to read token response: {e}")))?
    {
        let remaining = max_bytes.saturating_sub(buf.len());
        if remaining == 0 {
            break;
        }
        let take = chunk.len().min(remaining);
        buf.extend_from_slice(&chunk[..take]);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Sanitizes and truncates an external OAuth2 error body so internal HTML/raw
/// HTTP responses are never reflected verbatim to callers.
fn sanitize_oauth_error_detail(raw_body: &str) -> String {
    let parsed: Value = serde_json::from_str(raw_body).unwrap_or(Value::Null);
    let candidate = parsed
        .get("error_description")
        .or_else(|| parsed.get("error"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let raw_detail = match candidate {
        Some(detail) => detail,
        None => {
            let trimmed = raw_body.trim();
            if trimmed.is_empty() {
                return "empty error response".to_owned();
            }
            if trimmed.starts_with('<') {
                return "unexpected non-JSON error response".to_owned();
            }
            trimmed
        }
    };

    let collapsed = raw_detail
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>();
    if collapsed.chars().count() <= MAX_OAUTH_ERROR_DETAIL_CHARS {
        collapsed
    } else {
        let truncated: String = collapsed
            .chars()
            .take(MAX_OAUTH_ERROR_DETAIL_CHARS)
            .collect();
        format!("{truncated}...")
    }
}

/// OAuth2 access token manager for SMTP `AUTH XOAUTH2`, caching tokens in `ou-cache`.
///
/// The cache key covers everything that decides which token the provider issues,
/// the client secret or private key included, and is an HMAC keyed by a secret of
/// the service's, so the cache never holds a credential or a plain hash of one
/// (Node's `SMTPOAuthService.getCacheKey`).
#[derive(Clone)]
pub struct SmtpOAuthService {
    ssrf_policy: SsrfPolicy,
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
            ssrf_policy: SsrfPolicy::default(),
            cache,
            cache_key_secret: lc_hmac::Key::new(lc_hmac::HMAC_SHA256, secret),
        }
    }

    /// Overrides the SSRF policy applied to OAuth2 token endpoint URLs.
    /// Production defaults use strict public-only [`SsrfPolicy::default`].
    pub fn with_ssrf_policy(mut self, ssrf_policy: SsrfPolicy) -> Self {
        self.ssrf_policy = ssrf_policy;
        self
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

        let (validated_url, client) =
            build_pinned_oauth_client(&self.ssrf_policy, &cfg.token_url, OAUTH_TOKEN_TIMEOUT)
                .await?;
        let resp = client
            .post(validated_url)
            .form(&form)
            .send()
            .await
            .map_err(|e| EmailError::OAuth(e.to_string()))?;
        let status = resp.status();
        let text = read_bounded_oauth_body(resp, MAX_OAUTH_RESPONSE_BYTES).await?;
        if !status.is_success() {
            let detail = sanitize_oauth_error_detail(&text);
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
    /// Plain TCP, upgraded with `STARTTLS` when the server offers it, its
    /// certificate not checked: a server whose settings do not ask for a secure
    /// connection, on any port but 465 (nodemailer's opportunistic STARTTLS with
    /// `rejectUnauthorized: false`).
    None,
    /// Plain TCP that must be upgraded with `STARTTLS`, its certificate checked:
    /// a secure connection on any port but 465 (`requireTLS`).
    StartTls,
    /// Implicit TLS immediately on connect, its certificate checked (port 465,
    /// secure).
    ImplicitTls,
    /// Implicit TLS on port 465 for a server whose settings do not ask for a
    /// secure connection: its certificate is not checked.
    ImplicitTlsUnverified,
}

/// SMTP authentication mechanism.
#[derive(Clone)]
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

impl std::fmt::Debug for SmtpAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::None => f.write_str("None"),
            Self::Plain { username, .. } => f
                .debug_struct("Plain")
                .field("username", username)
                .field("password", &"[REDACTED]")
                .finish(),
            Self::XOAuth2 {
                username,
                access_token,
                oauth_config,
            } => f
                .debug_struct("XOAuth2")
                .field("username", username)
                .field("access_token", &access_token.as_ref().map(|_| "[REDACTED]"))
                .field("oauth_config", oauth_config)
                .finish(),
        }
    }
}

/// Pure-Rust async RFC 5321 SMTP transport (TCP / STARTTLS / implicit TLS 465 + XOAUTH2).
#[derive(Debug, Clone)]
pub struct SmtpTransport {
    /// SMTP server host.
    pub host: String,
    /// SMTP server port (25 / 465 / 587).
    pub port: u16,
    /// The addresses the host was checked at, the only ones the session may connect
    /// to (Node's pinned socket for a project's SMTP server); empty, the host is
    /// looked up as it connects.
    pub pinned_addresses: Vec<std::net::IpAddr>,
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
    /// How often a send is tried.
    pub retries: SmtpRetries,
}

/// How often an SMTP send is tried, as Node's MailService tries one
/// (`transportMail`): three times, the second after a second and the third after
/// two, each wait with up to another second at random. A server that refused
/// the email for its images is not asked again: it goes once more without them
/// ([`send_even_without_images`]).
#[derive(Debug, Clone, Copy)]
pub struct SmtpRetries {
    /// Tries in all (`3`).
    pub attempts: u32,
    /// The wait before the second try, doubled for each one after it; up to as
    /// long again is added at random (`1s`).
    pub base_delay: Duration,
}

impl Default for SmtpRetries {
    fn default() -> Self {
        Self {
            attempts: 3,
            base_delay: Duration::from_secs(1),
        }
    }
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
    /// TLS from the start, its certificate checked or not.
    ImplicitTls(ServerName<'static>, bool),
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

/// `AUTH PLAIN` with the user name and password in its one line.
fn auth_plain(username: &str, password: &str) -> String {
    let raw = format!("\0{username}\0{password}");
    format!("AUTH PLAIN {}", STANDARD.encode(raw.as_bytes()))
}

/// `AUTH XOAUTH2` with the user name and the access token in its one line.
fn auth_xoauth2(username: &str, token: &str) -> String {
    let raw = format!("user={username}\x01auth=Bearer {token}\x01\x01");
    format!("AUTH XOAUTH2 {}", STANDARD.encode(raw.as_bytes()))
}

/// A TLS client on aws-lc-rs named outright (with both of rustls' crypto providers
/// built into the workspace, ring coming with reqwest, `ClientConfig::builder()`
/// cannot pick one and panics). With `verify` it trusts this process's roots (the web
/// PKI's and those of the file `NODE_EXTRA_CA_CERTS` names, as nodemailer's do); without,
/// it takes any certificate, as nodemailer does for a server whose settings do not
/// ask for a secure connection (`tls: { rejectUnauthorized: false }`) - the
/// handshake's signatures are still checked.
fn build_tls_connector(verify: bool) -> Result<TlsConnector, rustls::Error> {
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let builder = ClientConfig::builder_with_provider(Arc::clone(&provider))
        .with_safe_default_protocol_versions()?;
    let cfg = if verify {
        builder
            .with_root_certificates(TrustRoots::of_process().store())
            .with_no_client_auth()
    } else {
        builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(AnyCertificate(provider)))
            .with_no_client_auth()
    };
    Ok(TlsConnector::from(Arc::new(cfg)))
}

/// Takes any server certificate, still checking the handshake is signed by it.
#[derive(Debug)]
struct AnyCertificate(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCertificate {
    fn verify_server_cert(
        &self,
        _end_entity: &rustls_pki_types::CertificateDer<'_>,
        _intermediates: &[rustls_pki_types::CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp_response: &[u8],
        _now: rustls_pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &rustls_pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &rustls_pki_types::CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.0.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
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

/// Reads the server's greeting, which must come by `deadline` and be `220`
/// (`_actionGreeting`). A server that will not talk refused the connection,
/// never the email's images.
async fn smtp_greeting(conn: &mut SmtpConnection, deadline: Instant) -> Result<(), EmailError> {
    let (code, greeting) = timeout_at(deadline, smtp_read_reply(conn))
        .await
        .map_err(|_| EmailError::Transport("SMTP greeting: timed out".to_owned()))??;
    if !greeting.starts_with("220") {
        return Err(EmailError::Smtp {
            response_code: Some(code),
            message: format!("Invalid greeting. response={greeting}: {greeting}"),
            response: greeting,
            refused_inline_images: false,
        });
    }
    Ok(())
}

/// The error of a reply that was not the one expected, worded as nodemailer
/// words it (`_formatError`): `what`, then the server's reply.
fn smtp_error(what: &str, code: u16, reply: String) -> EmailError {
    EmailError::Smtp {
        response_code: Some(code),
        refused_inline_images: InlineImageRefusal::is_smtp_refusal(Some(code), &reply),
        message: format!("{what}: {reply}"),
        response: reply,
    }
}

/// Sends one command line and reads its reply.
async fn smtp_exchange(conn: &mut SmtpConnection, cmd: &str) -> Result<(u16, String), EmailError> {
    smtp_write(conn, format!("{cmd}\r\n").as_bytes()).await?;
    smtp_read_reply(conn).await
}

/// What a server's `EHLO` reply says it can do (`_parseEhloExtensions`).
#[derive(Debug, Default)]
struct SmtpExtensions {
    starttls: bool,
    allows_auth: bool,
    auth: Vec<&'static str>,
    smtputf8: bool,
}

/// Whether `reply` names `keyword` after a space or a hyphen (`/[ -]KEYWORD\b/i`).
fn names_extension(reply: &str, keyword: &str) -> bool {
    let upper = reply.to_ascii_uppercase();
    upper.match_indices(keyword).any(|(at, _)| {
        let before = upper[..at].ends_with([' ', '-']);
        let after = upper[at + keyword.len()..]
            .chars()
            .next()
            .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
        before && after
    })
}

/// The extensions and login mechanisms an `EHLO` reply lists, the mechanisms in
/// nodemailer's order of preference.
fn parse_ehlo(reply: &str) -> SmtpExtensions {
    let mut mechanisms: Vec<String> = Vec::new();
    let lines = reply.split('\n').map(|line| {
        let digits = line.bytes().take_while(u8::is_ascii_digit).count();
        let rest = &line[digits..];
        let rest = if digits > 0 {
            rest.strip_prefix([' ', '-']).unwrap_or(rest)
        } else {
            rest
        };
        rest.trim()
    });
    for line in lines.filter(|l| !l.is_empty()).skip(1) {
        let upper = line.to_ascii_uppercase();
        if let Some(rest) = upper
            .strip_prefix("AUTH")
            .filter(|r| r.starts_with(|c: char| c.is_whitespace() || c == '='))
        {
            mechanisms.extend(
                rest.split(|c: char| c.is_whitespace() || c == '=')
                    .map(str::to_owned),
            );
        }
    }
    SmtpExtensions {
        starttls: names_extension(reply, "STARTTLS"),
        allows_auth: names_extension(reply, "AUTH"),
        auth: ["PLAIN", "LOGIN", "CRAM-MD5", "XOAUTH2"]
            .into_iter()
            .filter(|m| mechanisms.iter().any(|x| x == m))
            .collect(),
        smtputf8: names_extension(reply, "SMTPUTF8"),
    }
}

/// Greets the server (`EHLO`, else `HELO` unless TLS is required) and reads what
/// it can do; after `HELO` a login is tried as if it were offered.
async fn smtp_hello(
    conn: &mut SmtpConnection,
    name: &str,
    require_tls: bool,
) -> Result<SmtpExtensions, EmailError> {
    let (code, reply) = smtp_exchange(conn, &format!("EHLO {name}")).await?;
    if reply.starts_with("421") {
        let what = format!("Server terminates connection. response={reply}");
        return Err(smtp_error(&what, code, reply));
    }
    if code / 100 == 2 {
        return Ok(parse_ehlo(&reply));
    }
    if require_tls {
        let what =
            format!("EHLO failed but HELO does not support required STARTTLS. response={reply}");
        return Err(smtp_error(&what, code, reply));
    }
    let (code, reply) = smtp_exchange(conn, &format!("HELO {name}")).await?;
    if code / 100 != 2 {
        return Err(smtp_error(
            &format!("Invalid HELO. response={reply}"),
            code,
            reply,
        ));
    }
    Ok(SmtpExtensions {
        allows_auth: true,
        ..SmtpExtensions::default()
    })
}

/// Logs in as nodemailer does: only when the server offers it, with the first
/// mechanism of `PLAIN`, `LOGIN` and `CRAM-MD5` it lists (`PLAIN` when it lists
/// none), or `XOAUTH2` with a token. A challenge where an answer was due is
/// answered empty, then the login must be taken.
async fn smtp_login(
    conn: &mut SmtpConnection,
    login: &SmtpLogin<'_>,
    extensions: &SmtpExtensions,
) -> Result<(), EmailError> {
    let (code, reply) = match login {
        _ if !extensions.allows_auth => return Ok(()),
        SmtpLogin::None => return Ok(()),
        SmtpLogin::Plain { username, password } => {
            let method = extensions.auth.iter().find(|m| **m != "XOAUTH2");
            match method.copied() {
                Some("LOGIN") => smtp_login_steps(conn, username, password).await?,
                Some("CRAM-MD5") => smtp_cram_md5(conn, username, password).await?,
                _ => smtp_exchange(conn, &auth_plain(username, password)).await?,
            }
        }
        SmtpLogin::XOAuth2 { username, token } => {
            smtp_exchange(conn, &auth_xoauth2(username, token)).await?
        }
    };
    let (code, reply) = if reply.starts_with("334") {
        smtp_exchange(conn, "").await?
    } else {
        (code, reply)
    };
    if code / 100 != 2 {
        return Err(smtp_error("Invalid login", code, reply));
    }
    Ok(())
}

/// `AUTH LOGIN`: the user name, then the password, each asked for with `334`.
async fn smtp_login_steps(
    conn: &mut SmtpConnection,
    username: &str,
    password: &str,
) -> Result<(u16, String), EmailError> {
    let waiting = |code: u16, reply: String, prompt: &str| {
        let what = format!("Invalid login sequence while waiting for \"334 {prompt}\"");
        smtp_error(&what, code, reply)
    };
    let (code, reply) = smtp_exchange(conn, "AUTH LOGIN").await?;
    if !is_334(&reply) {
        return Err(waiting(code, reply, "VXNlcm5hbWU6"));
    }
    let (code, reply) = smtp_exchange(conn, &STANDARD.encode(username)).await?;
    if !is_334(&reply) {
        return Err(waiting(code, reply, "UGFzc3dvcmQ6"));
    }
    smtp_exchange(conn, &STANDARD.encode(password)).await
}

/// Whether a reply is `334` followed by a space or a hyphen.
fn is_334(reply: &str) -> bool {
    reply.starts_with("334 ") || reply.starts_with("334-")
}

/// HMAC-MD5 (RFC 2104) of `data` under `key`, as `crypto.createHmac("md5", key)`
/// makes it: a key longer than MD5's 64-byte block is hashed first.
fn hmac_md5(key: &[u8], data: &[u8]) -> Vec<u8> {
    use md5::Digest as _;
    let mut block = [0u8; 64];
    if key.len() > block.len() {
        block[..16].copy_from_slice(&md5::Md5::digest(key));
    } else {
        block[..key.len()].copy_from_slice(key);
    }
    let padded = |byte: u8| block.iter().map(|b| b ^ byte).collect::<Vec<u8>>();
    let inner = md5::Md5::new()
        .chain_update(padded(0x36))
        .chain_update(data)
        .finalize();
    md5::Md5::new()
        .chain_update(padded(0x5c))
        .chain_update(inner)
        .finalize()
        .to_vec()
}

/// `AUTH CRAM-MD5`: the user name and the HMAC-MD5 of the server's challenge.
async fn smtp_cram_md5(
    conn: &mut SmtpConnection,
    username: &str,
    password: &str,
) -> Result<(u16, String), EmailError> {
    let (code, reply) = smtp_exchange(conn, "AUTH CRAM-MD5").await?;
    let challenge = reply
        .strip_prefix("334")
        .filter(|rest| rest.starts_with(char::is_whitespace))
        .map(str::trim_start)
        .filter(|rest| !rest.is_empty() && !rest.contains('\n'));
    let Some(challenge) = challenge else {
        let what = "Invalid login sequence while waiting for server challenge string";
        return Err(smtp_error(what, code, reply));
    };
    // Read as Node's `ascii` reads bytes: each without its high bit.
    let decoded: Vec<u8> = decode_base64(challenge).iter().map(|b| b & 0x7f).collect();
    let answer = format!(
        "{username} {}",
        hex::encode(hmac_md5(password.as_bytes(), &decoded))
    );
    let (code, reply) = smtp_exchange(conn, &STANDARD.encode(answer)).await?;
    let complete = reply
        .strip_prefix("235")
        .is_some_and(|rest| rest.starts_with(char::is_whitespace));
    if !complete {
        let what = "Invalid login sequence while waiting for \"235\"";
        return Err(smtp_error(what, code, reply));
    }
    Ok((code, reply))
}

/// Sends the envelope and the message (`send`): `MAIL FROM`, a `RCPT TO` for each
/// recipient - the email goes when the server takes one of them - then `DATA`.
/// Answers the server's reply to the message.
async fn smtp_send(
    conn: &mut SmtpConnection,
    composed: &ComposedMessage,
    extensions: &SmtpExtensions,
) -> Result<String, EmailError> {
    let international = std::iter::once(&composed.envelope_from)
        .chain(&composed.envelope_to)
        .any(|address| !address.is_ascii());
    let utf8 = if international && extensions.smtputf8 {
        " SMTPUTF8"
    } else {
        ""
    };
    let mail_from = format!("MAIL FROM:<{}>{utf8}", composed.envelope_from);
    let (code, reply) = smtp_exchange(conn, &mail_from).await?;
    if code / 100 != 2 {
        let refused_utf8 =
            !utf8.is_empty() && reply.starts_with("550 ") && !composed.envelope_from.is_ascii();
        let what = if refused_utf8 {
            "Internationalized mailbox name not allowed"
        } else {
            "Mail command failed"
        };
        return Err(smtp_error(what, code, reply));
    }
    let mut accepted = 0usize;
    let mut deferred: Option<(u16, String)> = None;
    let mut last = (code, reply);
    for recipient in &composed.envelope_to {
        let (code, reply) = smtp_exchange(conn, &format!("RCPT TO:<{recipient}>")).await?;
        if code / 100 == 2 {
            accepted += 1;
        } else if code < 500 && deferred.is_none() {
            deferred = Some((code, reply.clone()));
        }
        last = (code, reply);
    }
    if accepted == 0 {
        let (code, reply) = deferred.unwrap_or(last);
        return Err(smtp_error(
            "Can't send mail - all recipients were rejected",
            code,
            reply,
        ));
    }
    let (code, reply) = smtp_exchange(conn, "DATA").await?;
    if !matches!(code / 100, 2 | 3) {
        return Err(smtp_error("Data command failed", code, reply));
    }
    smtp_write(conn, &smtp_data(composed.message.as_bytes())).await?;
    let (code, reply) = smtp_read_reply(conn).await?;
    if code / 100 != 2 {
        return Err(smtp_error("Message failed", code, reply));
    }
    let _ = smtp_exchange(conn, "QUIT").await;
    Ok(reply)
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
            SmtpTlsMode::ImplicitTls => SmtpSecurity::ImplicitTls(server_name()?, true),
            SmtpTlsMode::ImplicitTlsUnverified => SmtpSecurity::ImplicitTls(server_name()?, false),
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

    /// The message as Node's MailService hands it to nodemailer for SMTP: the
    /// sender's name on one line, the subject as written (nodemailer makes each
    /// line break a space), composed at `now` with `ids`.
    pub fn compose(
        &self,
        message: &EmailMessage,
        now: DateTime<Utc>,
        ids: &MimeIds,
    ) -> ComposedMessage {
        let from_name = to_one_line(message.from_name.as_deref().unwrap_or_default());
        compose_with(message, &from_name, &message.subject, now, ids)
    }

    /// The name nodemailer greets a server with when given none: this machine's
    /// host name when fully qualified, else `[127.0.0.1]`.
    pub fn default_ehlo_domain() -> String {
        smtp_client_name(&local_hostname())
    }
}

#[async_trait]
impl MailTransport for SmtpTransport {
    fn provider_name(&self) -> &'static str {
        "SMTP"
    }

    async fn check_credentials(&self) -> Option<CredentialsCheckOutcome> {
        Some(self.ask_about_credentials().await)
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let security = self.security()?;
        let login = self.login().await?;
        let composed = self.compose(message, Utc::now(), &MimeIds::random());
        let attempts = self.retries.attempts.max(1);
        let mut attempt = 1;
        loop {
            let err = match self.session(&security, &login, &composed).await {
                Ok(message_id) => return Ok(message_id),
                Err(err) => err,
            };
            let refused_images = !message.inline_images.is_empty()
                && matches!(
                    err,
                    EmailError::Smtp {
                        refused_inline_images: true,
                        ..
                    }
                );
            if refused_images || attempt >= attempts {
                return Err(err);
            }
            let base = self.retries.base_delay * 2u32.saturating_pow(attempt - 1);
            let jitter = self.retries.base_delay.mul_f64(rand::random::<f64>());
            tokio::time::sleep(base + jitter).await;
            attempt += 1;
        }
    }
}

impl SmtpTransport {
    /// One try: a session from the connection to the server's answer to the
    /// message.
    async fn session(
        &self,
        security: &SmtpSecurity,
        login: &SmtpLogin<'_>,
        composed: &ComposedMessage,
    ) -> Result<Option<String>, EmailError> {
        let (mut conn, extensions) = self.signed_in(security, login).await?;
        let reply = smtp_send(&mut conn, composed, &extensions).await?;
        Ok(smtp_answer_message_id(&reply, &composed.message_id))
    }

    /// EHLO and AUTH with the settings the emails go out with, then QUIT, and no message
    /// (nodemailer's `transporter.verify()`).
    async fn verify(&self) -> Result<(), EmailError> {
        let security = self.security()?;
        let login = self.login().await?;
        let (mut conn, _) = self.signed_in(&security, &login).await?;
        let _ = smtp_exchange(&mut conn, "QUIT").await;
        Ok(())
    }

    /// SMTP: whether the mail server still takes the credentials the emails go out with,
    /// asked with EHLO and AUTH and no message (`checkSmtp`).
    pub async fn ask_about_credentials(&self) -> CredentialsCheckOutcome {
        let secrets: Vec<&str> = match &self.auth {
            SmtpAuth::None => Vec::new(),
            SmtpAuth::Plain { password, .. } => vec![password.as_str()],
            SmtpAuth::XOAuth2 {
                access_token,
                oauth_config,
                ..
            } => {
                let secret = oauth_config.as_ref().map(|config| match &config.grant {
                    SmtpOAuthGrant::ClientCredentials { client_secret } => client_secret.as_str(),
                    SmtpOAuthGrant::JwtBearer {
                        private_key_pem, ..
                    } => private_key_pem.as_str(),
                });
                access_token.as_deref().into_iter().chain(secret).collect()
            }
        };
        run(&secrets, async {
            Ok(match self.verify().await {
                Ok(()) => CredentialsCheckOutcome::accepted(),
                Err(err) => {
                    let response_code = match &err {
                        EmailError::Smtp { response_code, .. } => *response_code,
                        _ => None,
                    };
                    read_smtp_failure(response_code, &mail_error_words(&err))
                }
            })
        })
        .await
    }

    /// A session signed in: from the connection to the answer to its AUTH.
    async fn signed_in(
        &self,
        security: &SmtpSecurity,
        login: &SmtpLogin<'_>,
    ) -> Result<(SmtpConnection, SmtpExtensions), EmailError> {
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
        let pinned: Vec<std::net::SocketAddr> = self
            .pinned_addresses
            .iter()
            .map(|ip| std::net::SocketAddr::new(*ip, self.port))
            .collect();
        let connecting = if pinned.is_empty() {
            by_deadline(deadline, TcpStream::connect(addr.as_str())).await
        } else {
            by_deadline(deadline, TcpStream::connect(pinned.as_slice())).await
        };
        let tcp =
            connecting.map_err(|e| EmailError::Transport(format!("SMTP connect {addr}: {e}")))?;
        let peer = tcp
            .peer_addr()
            .map_or(Ipv4Addr::LOCALHOST.into(), |a| a.ip());
        let tcp: Box<dyn SmtpStream> = Box::new(tcp);
        let mut conn = match security {
            SmtpSecurity::ImplicitTls(name, verify) => {
                smtp_tls(
                    build_tls_connector(*verify),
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
        let require_tls = matches!(security, SmtpSecurity::StartTls(_));
        let mut extensions = smtp_hello(&mut conn, &self.ehlo_domain, require_tls).await?;
        let secure = matches!(security, SmtpSecurity::ImplicitTls(..));
        if !secure && (extensions.starttls || require_tls) {
            let (code, reply) = smtp_exchange(&mut conn, "STARTTLS").await?;
            if code / 100 != 2 {
                return Err(smtp_error(
                    "Error upgrading connection with STARTTLS",
                    code,
                    reply,
                ));
            }
            let name = match security {
                SmtpSecurity::StartTls(name) => name.clone(),
                // Unchecked, the certificate need not name the server: a host that
                // is no TLS name (`127.1`) is named by the address it was reached at.
                _ => ServerName::try_from(self.host.clone())
                    .unwrap_or_else(|_| ServerName::IpAddress(peer.into())),
            };
            let tcp = conn.reader.into_inner();
            let handshake_deadline = step_deadline();
            conn = smtp_tls(
                build_tls_connector(require_tls),
                name,
                tcp,
                "STARTTLS handshake",
                handshake_deadline,
                idle,
            )
            .await?;
            extensions = smtp_hello(&mut conn, &self.ehlo_domain, require_tls).await?;
        }
        smtp_login(&mut conn, login, &extensions).await?;
        Ok((conn, extensions))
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
    sign_aws_sigv4_with_headers(
        method,
        url,
        region,
        service,
        access_key_id,
        secret_access_key,
        session_token,
        &[],
        body,
        now,
    )
}

/// Computes AWS Signature Version 4 headers while also signing `extra_headers`
/// (such as `x-amz-expected-bucket-owner`, `x-amz-account-id`, `x-amz-target`,
/// or `content-type`) and returning them in the resulting [`HeaderMap`].
#[allow(clippy::too_many_arguments)]
pub fn sign_aws_sigv4_with_headers(
    method: &str,
    url: &str,
    region: &str,
    service: &str,
    access_key_id: &str,
    secret_access_key: &str,
    session_token: Option<&str>,
    extra_headers: &[(&str, &str)],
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
    let mut forwarded_headers: Vec<(HeaderName, HeaderValue)> = Vec::new();
    for (name, value) in extra_headers {
        let lower = name.trim().to_ascii_lowercase();
        if lower.is_empty()
            || matches!(
                lower.as_str(),
                "host"
                    | "authorization"
                    | "x-amz-date"
                    | "x-amz-content-sha256"
                    | "x-amz-security-token"
            )
        {
            continue;
        }
        let header_name = HeaderName::from_bytes(lower.as_bytes())
            .map_err(|e| EmailError::Validation(e.to_string()))?;
        let trimmed = value.trim();
        forwarded_headers.push((header_name, header_value(trimmed)?));
        signed_headers_map.insert(lower, trimmed.to_owned());
    }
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
    for (name, value) in forwarded_headers {
        headers.insert(name, value);
    }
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
    use ou_http_kit::testing::{run_again, TestCa, TestError};
    use rustls::RootCertStore;
    use rustls_pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
    use std::ffi::OsString;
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

    /// Set in the child: the port of the SMTP server the test's CA signed for,
    /// and whether its certificate must be trusted.
    const CHILD_SMTP_PORT: &str = "OU_NOTIFICATIONS_SMTP_TRUST_CHILD_PORT";
    const CHILD_SMTP_TRUSTED: &str = "OU_NOTIFICATIONS_SMTP_TRUST_CHILD_TRUSTED";

    /// A server on 127.0.0.1 that greets each of the next `connections`
    /// connections over TLS in turn, presenting a certificate `ca` signed for
    /// 127.0.0.1; its port, and its task, which ends once they have come.
    async fn greeting_over_tls(
        ca: &TestCa,
        connections: usize,
    ) -> Result<(u16, tokio::task::JoinHandle<std::io::Result<()>>), TestError> {
        let acceptor = TlsAcceptor::from(Arc::new(ca.server_config(&["127.0.0.1"])?));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let greeting = tokio::spawn(async move {
            for _ in 0..connections {
                let (tcp, _) = listener.accept().await?;
                // A client that refuses the certificate is not greeted.
                if let Ok(mut tls) = acceptor.accept(tcp).await {
                    let _ = tls.write_all(b"220 secure ESMTP\r\n").await;
                    let _ = tls.shutdown().await;
                }
            }
            Ok(())
        });
        Ok((port, greeting))
    }

    #[tokio::test]
    async fn smtp_trusts_the_certificates_node_extra_ca_certs_names_beside_the_web_pkis(
    ) -> Result<(), TestError> {
        if let Some(port) = std::env::var_os(CHILD_SMTP_PORT) {
            let port: u16 = port.into_string().map_err(|_| "not text")?.parse()?;
            let tcp: Box<dyn SmtpStream> = Box::new(TcpStream::connect(("127.0.0.1", port)).await?);
            let name = ServerName::try_from("127.0.0.1")?;
            let ten_seconds = Duration::from_secs(10);
            let deadline = Instant::now() + ten_seconds;
            let connector = build_tls_connector(true);
            let greeted = async {
                let mut conn = smtp_tls(connector, name, tcp, "TLS", deadline, ten_seconds).await?;
                smtp_read_reply(&mut conn).await
            }
            .await
            .map_err(|error| error.to_string());
            if std::env::var_os(CHILD_SMTP_TRUSTED).is_some() {
                assert_eq!(greeted, Ok((220, "220 secure ESMTP".to_owned())));
            } else {
                let refusal = greeted.err().unwrap_or_default();
                assert!(refusal.contains("UnknownIssuer"), "{refusal}");
            }
            // The web PKI's roots are all still there.
            let extra = usize::from(std::env::var_os(CHILD_SMTP_TRUSTED).is_some());
            assert_eq!(
                TrustRoots::of_process().store().len(),
                webpki_roots::TLS_SERVER_ROOTS.len() + extra
            );
            return Ok(());
        }
        let ca = TestCa::new("Internal SMTP Root")?;
        let file = ca.pem_file()?;
        // Three children connect, one of them trusting the server.
        let (port, greeting) = greeting_over_tls(&ca, 3).await?;
        let port = OsString::from(port.to_string());
        let test = "email::tests::smtp_trusts_the_certificates_node_extra_ca_certs_names_beside_the_web_pkis";
        run_again(
            test,
            &[
                (CHILD_SMTP_PORT, port.clone()),
                (CHILD_SMTP_TRUSTED, OsString::from("1")),
                ("NODE_EXTRA_CA_CERTS", file.path().into()),
            ],
            &[],
        )
        .await?;
        run_again(
            test,
            &[(CHILD_SMTP_PORT, port.clone())],
            &["NODE_EXTRA_CA_CERTS"],
        )
        .await?;
        // A file that cannot be read leaves the web PKI's roots alone.
        let gone = tempfile::tempdir()?;
        run_again(
            test,
            &[
                (CHILD_SMTP_PORT, port),
                ("NODE_EXTRA_CA_CERTS", gone.path().join("ca.pem").into()),
            ],
            &[],
        )
        .await?;
        greeting.await??;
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
        let result = smtp_exchange(&mut conn, "NOOP").await;
        let message = result.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(message.starts_with("email transport error: SMTP write error:"));
    }

    #[test]
    fn smtp_auth_and_oauth_grant_redact_secrets_in_debug() {
        let cc = SmtpOAuthGrant::ClientCredentials {
            client_secret: "oauth-client-secret-777".into(),
        };
        let cc_dbg = format!("{cc:?}");
        assert!(cc_dbg.contains("[REDACTED]"));
        assert!(!cc_dbg.contains("oauth-client-secret-777"));

        let jwt = SmtpOAuthGrant::JwtBearer {
            private_key_pem: "-----BEGIN PRIVATE KEY-----\nSECRET_RSA_PEM".into(),
            subject: Some("ops@example.com".into()),
        };
        let jwt_dbg = format!("{jwt:?}");
        assert!(jwt_dbg.contains("[REDACTED]"));
        assert!(!jwt_dbg.contains("SECRET_RSA_PEM"));

        let plain = SmtpAuth::Plain {
            username: "mailer".into(),
            password: "smtp-password-888".into(),
        };
        let plain_dbg = format!("{plain:?}");
        assert!(plain_dbg.contains("[REDACTED]"));
        assert!(!plain_dbg.contains("smtp-password-888"));

        let xoauth = SmtpAuth::XOAuth2 {
            username: "mailer".into(),
            access_token: Some("ya29.secret-access-token".into()),
            oauth_config: None,
        };
        let xoauth_dbg = format!("{xoauth:?}");
        assert!(xoauth_dbg.contains("[REDACTED]"));
        assert!(!xoauth_dbg.contains("ya29.secret-access-token"));
    }
}
