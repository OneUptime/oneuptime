//! Email delivery engine, all 7 transports (SMTP + XOAUTH2, Amazon SES v2 SigV4,
//! Microsoft Graph, Mailgun, Postmark, Resend, SendGrid), inline-image refusal
//! fallback, and the checks of the webhooks that say how an email was delivered.
//! Emails are rendered from Node's own templates (`email_templates`).

use ou_runtime::job_places::WaitsOutside;

pub(super) use crate::credentials_checks::{read_smtp_failure, run, CredentialsCheckOutcome};
pub(super) use crate::email_providers::mail_error_words;
pub(super) use crate::tries::WayOut;
pub(super) use async_trait::async_trait;
pub(super) use aws_lc_rs::hmac as lc_hmac;
pub(super) use aws_lc_rs::rand::SystemRandom;
pub(super) use aws_lc_rs::signature::{
    RsaKeyPair, RsaParameters, UnparsedPublicKey, ECDSA_P256_SHA256_ASN1,
    RSA_PKCS1_2048_8192_SHA1_FOR_LEGACY_USE_ONLY, RSA_PKCS1_2048_8192_SHA256, RSA_PKCS1_SHA256,
};
pub(super) use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
pub(super) use base64::Engine as _;
pub(super) use chrono::{DateTime, Utc};
pub(super) use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
pub(super) use ou_cache::CacheBackend;
pub(super) use ou_http_kit::aws_sigv4::sha256_hex;
pub(super) use ou_http_kit::{
    connect_to_one_of, node_tls_config, parse_retry_after, pinned_client, sign_aws_request,
    trusting_process_roots, verify_standard_webhook, AwsSignInput, CertificateCheck, ClientTls,
    SsrfPolicy, DEFAULT_TIMESTAMP_TOLERANCE_SECS,
};
pub(super) use ou_markdown::{
    EmailInlineImage, EmailInlineImages, EmailOwnImage, EmailPlainText, EmailSize, MAX_EMAIL_BYTES,
};
pub(super) use parking_lot::Mutex;
pub(super) use reqwest::{redirect, Client};
pub(super) use rustls_pki_types::ServerName;
pub(super) use serde::{Deserialize, Serialize};
pub(super) use serde_json::{json, Value};
pub(super) use sha2::{Digest, Sha256};
pub(super) use std::collections::{BTreeMap, HashMap};
pub(super) use std::future::Future;
pub(super) use std::sync::atomic::{AtomicUsize, Ordering as AtomicOrdering};
pub(super) use std::sync::Arc;
pub(super) use std::time::Duration;
pub(super) use thiserror::Error;
pub(super) use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
pub(super) use tokio::sync::Semaphore;
pub(super) use tokio::time::{timeout_at, Instant};
pub(super) use url::Url;
pub(super) use uuid::Uuid;

pub(super) use crate::email_address::{cc_addresses, reply_to_address, to_one_line};
pub(super) use crate::email_mime::{
    compose_mime, decode_base64, local_hostname, smtp_client_name, smtp_data, ComposedMessage,
    MimeIds, MimeMail,
};
pub use crate::email_providers::{
    AmazonSesTransport, GraphOAuth, MailApiRequest, MailgunRegion, MailgunTransport,
    MicrosoftGraphTransport, PostmarkTransport, ResendTransport, SendDraw, SendGridTransport,
};

mod smtp;
#[cfg(test)]
mod tests;
mod transports_webhooks;

pub use smtp::*;
pub use transports_webhooks::*;

// ============================================================================
// Constants & Errors
// ============================================================================

/// Maximum provider detail length recorded in email logs.
pub const MAX_PROVIDER_DETAIL_LENGTH: usize = 500;
/// What a mail service's API that no connection came about with is said to be: it has not taken
/// the email.
pub(crate) const NOT_REACHED: &str = "could not be reached at";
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
    /// The server that signs an email in refused to, or cannot be asked as it is set up.
    #[error("SMTP OAuth error: {0}")]
    OAuth(String),
    /// The server that signs an email in was not reached, was busy or answered without a token.
    #[error("SMTP OAuth error: {0}")]
    SignInNotAnswered(String),
    /// Transport or network I/O error.
    #[error("email transport error: {0}")]
    Transport(String),
    /// The mail server was given the whole email and did not say whether it takes it.
    #[error("email transport error: {0}")]
    Unanswered(String),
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
    /// Recipient address. SMTP also takes a list of them, each with or without a name
    /// (`crate::email_address_list`).
    pub to: String,
    /// Addresses copied (`Cc`), as given: each is sent as Node's `getCcAddresses`
    /// reads it, lowercased, once, and never the recipient's own.
    #[serde(default)]
    pub cc: Vec<String>,
    /// Sender email address; `Name <address>` too, for SMTP and without a `from_name`.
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

/// RFC 8058 one-click unsubscribe headers (`List-Unsubscribe` and `List-Unsubscribe-Post`)
/// for a status page subscriber email. Returns an empty map when `one_click_url` is blank,
/// uses a non-HTTP(S) scheme, or contains control characters or angle brackets.
pub fn list_unsubscribe_headers(one_click_url: &str) -> BTreeMap<String, String> {
    let trimmed = one_click_url.trim();
    let is_http = trimmed.starts_with("https://") || trimmed.starts_with("http://");
    let has_unsafe = trimmed
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '<' || c == '>');
    if !is_http || has_unsafe {
        return BTreeMap::new();
    }
    BTreeMap::from([
        ("List-Unsubscribe".to_owned(), format!("<{trimmed}>")),
        (
            "List-Unsubscribe-Post".to_owned(),
            "List-Unsubscribe=One-Click".to_owned(),
        ),
    ])
}

/// Builds the RFC 8058 POST endpoint URL for one-click status page unsubscription.
///
/// Uses `{base_url}/api/status-page/unsubscribe/{page_id}/{subscriber_id}/{token}` when the
/// page is served on the installation's own host, and
/// `{page_url}/status-page-api/unsubscribe/{page_id}/{subscriber_id}/{token}` when served on a
/// custom domain (where nginx rewrites `/status-page-api/` to `/api/status-page/`).
pub fn status_page_one_click_unsubscribe_url(
    base_url: &str,
    page_url: &str,
    page_id: &str,
    subscriber_id: &str,
    token: &str,
) -> String {
    let (page_id, subscriber_id, token) = (page_id.trim(), subscriber_id.trim(), token.trim());
    if page_id.is_empty() || subscriber_id.is_empty() || token.is_empty() {
        return String::new();
    }
    let base = base_url.trim().trim_end_matches('/');
    let page = page_url.trim().trim_end_matches('/');
    let is_default_host = !base.is_empty()
        && (page.is_empty()
            || page == base
            || page
                .strip_prefix(base)
                .is_some_and(|rest| rest.starts_with('/')));
    if is_default_host {
        format!("{base}/api/status-page/unsubscribe/{page_id}/{subscriber_id}/{token}")
    } else if !page.is_empty() {
        format!("{page}/status-page-api/unsubscribe/{page_id}/{subscriber_id}/{token}")
    } else {
        String::new()
    }
}

/// Derives the RFC 8058 one-click POST URL from a subscriber's web unsubscribe link
/// (`{statusPageUrl}/unsubscribe/{subscriberId}-{token}`).
pub fn one_click_unsubscribe_url_from_page_link(
    page_url: &str,
    page_id: &str,
    subscriber_id: &str,
    page_unsubscribe_url: &str,
) -> String {
    let (page_id, subscriber_id) = (page_id.trim(), subscriber_id.trim());
    if page_id.is_empty() || subscriber_id.is_empty() {
        return String::new();
    }
    let marker = format!("/unsubscribe/{subscriber_id}-");
    let Some((_, token)) = page_unsubscribe_url.trim().split_once(&marker) else {
        return String::new();
    };
    let token = token.trim();
    if token.is_empty() {
        return String::new();
    }
    let page = page_url.trim().trim_end_matches('/');
    let default_suffix = format!("/status-page/{page_id}");
    if let Some(base) = page.strip_suffix(&default_suffix) {
        status_page_one_click_unsubscribe_url(base, page, page_id, subscriber_id, token)
    } else {
        status_page_one_click_unsubscribe_url("", page, page_id, subscriber_id, token)
    }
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
        let tries = WayOut::MailApi.tries();
        Self {
            client: no_redirect_client(timeout),
            timeout,
            max_attempts: tries.most,
            base_delay: tries.first_wait,
            max_retry_wait: tries.longest_wait,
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
        format!("{provider} {NOT_REACHED} {host}: {reason}. {check}")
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
                .outside()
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
            tokio::time::sleep(self.retry_wait(asked_secs, answer_headers.as_ref(), attempt))
                .outside()
                .await;
        }
    }
}
