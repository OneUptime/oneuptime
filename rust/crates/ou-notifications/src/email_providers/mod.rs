//! The six HTTP mail services Node's MailService sends through - Amazon SES,
//! Microsoft Graph, Mailgun, Postmark, Resend and SendGrid: each request as Node's
//! provider writes it (`MailProviders/*.ts`), and each refusal in Node's words, the
//! words an Email Log keeps.

pub(super) use crate::aws_sign_in::{Asked, AwsSignIn};
pub(super) use crate::aws_sts::{AwsCredentials, AwsSignInError};
pub(super) use crate::credentials_checks::{
    is_success, read, read_oauth_refusal, read_record, read_words, run, said_or_stop, CheckAnswer,
    CredentialsCheckOutcome,
};
pub(super) use crate::email::{
    compose_for_api, json_answer_message_id, normalize_message_id, text_of, EmailError,
    EmailMessage, HttpMailApi, InlineImageRefusal, MailApiAnswer, MailTransport, SmtpOAuthConfig,
    SmtpOAuthGrant, SmtpOAuthService,
};
pub(super) use crate::email_address::{cc_addresses, reply_to_address, to_one_line};
pub(super) use crate::email_mime::{encoded_words, quoted_string, MimeIds};
pub(super) use async_trait::async_trait;
pub(super) use base64::engine::general_purpose::STANDARD;
pub(super) use base64::Engine as _;
pub(super) use chrono::{DateTime, Utc};
pub(super) use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
pub(super) use parking_lot::Mutex;
pub(super) use rand::Rng as _;
pub(super) use serde::Serialize;
pub(super) use serde_json::Value;
pub(super) use std::collections::BTreeMap;
pub(super) use uuid::Uuid;

pub use ou_http_kit::{sign_aws_request, AwsSignInput};

mod credentials_check;
#[cfg(test)]
mod debug_redaction_tests;
mod http_providers;

pub use credentials_check::*;
pub use http_providers::*;

/// Amazon SES's path for sending an email (`AMAZON_SES_SEND_EMAIL_PATH`).
pub const AMAZON_SES_SEND_EMAIL_PATH: &str = "/v2/email/outbound-emails";
/// The Microsoft Graph origin Node sends through.
pub const MICROSOFT_GRAPH_ORIGIN: &str = "https://graph.microsoft.com";
/// The Postmark origin Node sends through.
pub const POSTMARK_ORIGIN: &str = "https://api.postmarkapp.com";
/// The Resend origin Node sends through.
pub const RESEND_ORIGIN: &str = "https://api.resend.com";
/// The SendGrid origin Node's `@sendgrid/client` sends through.
pub const SENDGRID_ORIGIN: &str = "https://api.sendgrid.com";
/// The User-Agent `@sendgrid/client` 8.1.6 sends.
pub const SENDGRID_USER_AGENT: &str = "sendgrid/8.1.6;nodejs";
/// The product name a sender is named by when it is given no name
/// (`ProductBrandingText.getProductName()`).
pub const PRODUCT_NAME: &str = "OneUptime";

/// One request to a mail service's API, as built before it goes: where it goes,
/// its headers in the order Node writes them, and its body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MailApiRequest {
    /// Where the request goes.
    pub url: String,
    /// Its headers, named as Node names them.
    pub headers: Vec<(String, String)>,
    /// Its body.
    pub body: Vec<u8>,
}

impl MailApiRequest {
    /// The headers as an HTTP header map; a value that cannot be a header (a line
    /// break in a credential, say) is refused.
    pub fn header_map(&self) -> Result<HeaderMap, EmailError> {
        let mut map = HeaderMap::new();
        for (name, value) in &self.headers {
            let name = HeaderName::from_bytes(name.as_bytes())
                .map_err(|e| EmailError::Validation(e.to_string()))?;
            let value =
                HeaderValue::from_str(value).map_err(|e| EmailError::Validation(e.to_string()))?;
            map.append(name, value);
        }
        Ok(map)
    }
}

/// What one send draws at random or reads from the clock, handed to a request
/// builder so a test can fix it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendDraw {
    /// The time the request is signed and the message dated at.
    pub now: DateTime<Utc>,
    /// The ids a MIME message is written with.
    pub mime: MimeIds,
    /// The boundary of a `multipart/form-data` body, as undici draws it.
    pub form_boundary: String,
    /// The `Idempotency-Key` Resend is sent, one for every attempt of a send.
    pub idempotency_key: String,
}

impl SendDraw {
    /// A new draw: now, and fresh random ids.
    pub fn random() -> Self {
        let digits: u64 = rand::thread_rng().gen_range(0..100_000_000_000);
        Self {
            now: Utc::now(),
            mime: MimeIds::random(),
            form_boundary: format!("----formdata-undici-0{digits:011}"),
            idempotency_key: Uuid::new_v4().to_string(),
        }
    }
}

/// A mail service's answer, as an explanation reads it.
struct Answer<'a> {
    status: u16,
    status_text: &'a str,
    headers: &'a HeaderMap,
    body: &'a str,
}

impl<'a> Answer<'a> {
    fn of(reply: &MailApiAnswer<'a>) -> Self {
        Answer {
            status: reply.status.as_u16(),
            status_text: reply.status_text,
            headers: reply.headers,
            body: reply.body,
        }
    }

    fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|v| v.to_str().ok())
    }

    /// The answer's JSON, as Node's `HttpMailApi.readJson` reads it.
    fn json(&self) -> Option<Value> {
        if self.body.is_empty() {
            return None;
        }
        serde_json::from_str(self.body).ok()
    }

    /// Seconds the answer's `Retry-After` asks to wait.
    fn retry_after(&self) -> Option<u64> {
        let raw = self.header("retry-after")?;
        let max = std::time::Duration::from_secs(u64::MAX / 2);
        ou_http_kit::parse_retry_after(raw, Utc::now(), max).map(|d| d.as_secs())
    }
}

/// Whether a JSON value is what JavaScript reads as true.
fn js_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// A string field of a JSON object, trimmed, when it is one with words in it.
fn words_of(record: Option<&Value>, key: &str) -> Option<String> {
    record
        .and_then(|r| r.get(key))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// A finite number as JavaScript writes it (`Number.prototype.toString`): its
/// shortest digits, in full from a millionth up to 10^21, else with an exponent.
fn js_number(value: f64) -> String {
    let shortest = format!("{:e}", value.abs());
    let (mantissa, exponent) = shortest.split_once('e').unwrap_or((&shortest, "0"));
    let digits = mantissa.replace('.', "");
    let k = digits.len() as i64;
    let n = exponent.parse::<i64>().unwrap_or(0) + 1;
    let sign = if value < 0.0 { "-" } else { "" };
    let written = if k <= n && n <= 21 {
        format!("{digits}{}", "0".repeat((n - k) as usize))
    } else if 0 < n && n <= 21 {
        format!("{}.{}", &digits[..n as usize], &digits[n as usize..])
    } else if -6 < n && n <= 0 {
        format!("0.{}{digits}", "0".repeat(n.unsigned_abs() as usize))
    } else {
        let power = if n > 0 {
            format!("+{}", n - 1)
        } else {
            (n - 1).to_string()
        };
        match digits.split_at(1) {
            (first, "") => format!("{first}e{power}"),
            (first, rest) => format!("{first}.{rest}e{power}"),
        }
    };
    format!("{sign}{written}")
}

/// The error a mail service's refusal ends a send with.
fn refusal(
    provider: &str,
    status: u16,
    message: String,
    is_retryable: bool,
    retry_after_secs: Option<u64>,
    refused_inline_images: bool,
) -> EmailError {
    EmailError::Provider {
        provider: provider.to_owned(),
        status_code: Some(status),
        message,
        is_retryable,
        retry_after_secs,
        refused_inline_images,
    }
}

/// `meaning`, then what the service said when it said anything.
fn with_said(meaning: String, provider: &str, said: &str) -> String {
    if said.is_empty() {
        meaning
    } else {
        format!("{meaning} {provider} said: {said}")
    }
}

/// A request's JSON body. Its fields are strings, numbers, lists and flags,
/// which serde_json always writes.
fn json_body<T: Serialize>(value: &T) -> Vec<u8> {
    serde_json::to_vec(value).unwrap_or_default()
}

/// A send refused before any request, as Node's `BadDataException(...).asUserError()`.
fn needs(message: &str) -> EmailError {
    EmailError::Validation(message.to_owned())
}

/// `value` as JavaScript's `encodeURIComponent` writes it.
pub fn encode_uri_component(value: &str) -> String {
    const KEEP: &percent_encoding::AsciiSet = &percent_encoding::NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'_')
        .remove(b'.')
        .remove(b'!')
        .remove(b'~')
        .remove(b'*')
        .remove(b'\'')
        .remove(b'(')
        .remove(b')');
    percent_encoding::utf8_percent_encode(value, KEEP).to_string()
}

/// The sender as Node gives it to an HTTP mail API (`formatMailbox`): a name of
/// atoms and spaces as it is, any other in quotes; with `encode_non_ascii`, a name
/// beyond ASCII as `B` encoded words, as Amazon SES asks.
pub fn api_mailbox(address: &str, name: Option<&str>, encode_non_ascii: bool) -> String {
    let name = to_one_line(name.unwrap_or_default());
    let address = address.trim();
    if name.is_empty() {
        return address.to_owned();
    }
    if encode_non_ascii && !name.is_ascii() {
        return format!("{} <{address}>", encoded_words(&name, false));
    }
    let atom = |c: char| {
        c == ' ' || c.is_ascii_alphanumeric() || !c.is_ascii() || "!#$%&'*+-/=?^_`{|}~".contains(c)
    };
    if name.chars().all(atom) {
        format!("{name} <{address}>")
    } else {
        format!("{} <{address}>", quoted_string(&name))
    }
}

// ----------------------------------------------------------------------------
// Amazon SES
// ----------------------------------------------------------------------------

/// Whether `value` is an AWS Region code: two or three letter groups and a number of
/// at most two digits, such as `us-east-1` or `us-gov-west-1` (Node's `isAwsRegion`).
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

/// The SES v2 host of `region` (trimmed and lowercased): `email.{region}.amazonaws.com`,
/// or `.amazonaws.com.cn` in the China partition (`AmazonSesMailProvider.getHost`).
pub fn amazon_ses_host(region: &str) -> Result<String, EmailError> {
    let value = region.trim().to_lowercase();
    if !is_aws_region(&value) {
        let shown: String = value.chars().take(40).collect();
        return Err(EmailError::Validation(format!(
            "\"{shown}\" is not an AWS Region. Set the Amazon SES Region to a code such as us-east-1."
        )));
    }
    let domain = if value.starts_with("cn-") {
        "amazonaws.com.cn"
    } else {
        "amazonaws.com"
    };
    Ok(format!("email.{value}.{domain}"))
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SesRequest {
    from_email_address: String,
    destination: SesDestination,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_to_addresses: Option<[String; 1]>,
    content: SesContent,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SesDestination {
    to_addresses: [String; 1],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    cc_addresses: Vec<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SesContent {
    simple: SesSimple,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SesSimple {
    subject: SesText,
    body: SesBody,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    headers: Vec<SesMessageHeader>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<SesAttachment>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SesMessageHeader {
    name: String,
    value: String,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SesText {
    data: String,
    charset: &'static str,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SesBody {
    html: SesText,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<SesText>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct SesAttachment {
    file_name: String,
    raw_content: String,
    content_disposition: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_id: Option<String>,
    content_transfer_encoding: &'static str,
    content_type: String,
}

fn utf8_text(data: String) -> SesText {
    SesText {
        data,
        charset: "UTF-8",
    }
}

/// The SES v2 `SendEmail` request Node sends for `message` (`buildRequest`).
fn ses_request(message: &EmailMessage) -> SesRequest {
    let text = text_of(message);
    let inline = message.inline_images.iter().map(|image| SesAttachment {
        file_name: image.file_name.clone(),
        raw_content: image.base64.clone(),
        content_disposition: "INLINE",
        content_id: Some(image.content_id.clone()),
        content_transfer_encoding: "BASE64",
        content_type: image.mime_type.clone(),
    });
    let files = message.attachments.iter().map(|file| SesAttachment {
        file_name: file.file_name.clone(),
        raw_content: file.base64.clone(),
        content_disposition: "ATTACHMENT",
        content_id: None,
        content_transfer_encoding: "BASE64",
        content_type: file.mime_type.clone(),
    });
    SesRequest {
        from_email_address: api_mailbox(&message.from_email, message.from_name.as_deref(), true),
        destination: SesDestination {
            to_addresses: [message.to.clone()],
            cc_addresses: cc_addresses(&message.to, &message.cc),
        },
        reply_to_addresses: reply_to_address(message.reply_to.as_deref()).map(|r| [r]),
        content: SesContent {
            simple: SesSimple {
                subject: utf8_text(to_one_line(&message.subject)),
                body: SesBody {
                    html: utf8_text(message.html.clone()),
                    text: (!text.is_empty()).then(|| utf8_text(text)),
                },
                headers: message
                    .headers
                    .iter()
                    .map(|(name, value)| SesMessageHeader {
                        name: name.clone(),
                        value: value.clone(),
                    })
                    .collect(),
                attachments: inline.chain(files).collect(),
            },
        },
    }
}

/// Amazon SES v2 (`POST /v2/email/outbound-emails`, signed as [`AwsSignIn`] says).
#[derive(Debug, Clone)]
pub struct AmazonSesTransport {
    /// AWS region (e.g. `us-east-1`).
    pub region: String,
    /// What its requests are signed with.
    pub sign_in: AwsSignIn,
    /// Where the request goes instead of the Region's host (a local fake in a
    /// test); it is still signed for that host.
    pub base_url: Option<String>,
    /// Shared HTTP mail retry engine.
    pub api: HttpMailApi,
}

/// The SES error an answer carries (`readError`): its code and its words.
fn ses_error(answer: &Answer<'_>) -> (String, String) {
    let body = answer.json();
    let record = body.as_ref().filter(|b| b.is_object());
    let field = |key: &str| {
        record
            .and_then(|r| r.get(key))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    let raw_code = answer
        .header("x-amzn-errortype")
        .filter(|s| !s.is_empty())
        .or_else(|| field("__type"))
        .or_else(|| field("code"))
        .or_else(|| field("Code"))
        .unwrap_or_default();
    let code = raw_code.split(':').next().unwrap_or_default();
    let code = code.rsplit('#').next().unwrap_or(code).trim().to_owned();
    let message = ["message", "Message", "errorMessage"]
        .iter()
        .find_map(|key| record.and_then(|r| r.get(*key)).filter(|v| !v.is_null()));
    let message = match message.and_then(Value::as_str).map(str::trim) {
        Some(words) if !words.is_empty() => words.to_owned(),
        _ if !answer.body.is_empty() && !js_truthy(body.as_ref()) => answer.body.to_owned(),
        _ => String::new(),
    };
    (code, message)
}

/// The addresses an SES refusal names as not verified
/// (`EmailSendFailure.getUnverifiedIdentities`).
pub fn unverified_identities(message: &str) -> Vec<String> {
    const MARK: &str = "failed the check in region";
    let lower = message.to_ascii_lowercase();
    let Some(at) = lower.find(MARK) else {
        return Vec::new();
    };
    let rest = &message[at + MARK.len()..];
    if !rest.starts_with(char::is_whitespace) {
        return Vec::new();
    }
    let Some(colon) = rest.find(':') else {
        return Vec::new();
    };
    let listed = rest[colon + 1..].trim_start();
    let listed = listed.split('\n').next().unwrap_or_default();
    listed
        .split(|c: char| c.is_whitespace() || ",;:<>()\"'[]".contains(c))
        .filter(|run| {
            run.char_indices()
                .any(|(i, c)| c == '@' && i > 0 && i + 1 < run.len())
        })
        .map(|run| run.trim().to_lowercase().trim_end_matches('.').to_owned())
        .collect()
}

/// What Amazon SES means that does not take the sign-in, and what to change, when `code` says so.
fn refused_sign_in(sign_in: &AwsSignIn, code: &str, status: &str) -> Option<String> {
    let who = match sign_in {
        AwsSignIn::AccessKey(_) => "The access key",
        AwsSignIn::Server(_) => "This server's IAM role",
        AwsSignIn::ProjectRole { .. } => "This config's IAM role",
    };
    Some(match (code, sign_in) {
        ("UnrecognizedClientException" | "InvalidClientTokenId", AwsSignIn::AccessKey(_)) => format!(
            "Amazon SES does not recognize the access key ({status}). Check the Access Key ID, and that the key is active in IAM."
        ),
        ("UnrecognizedClientException" | "InvalidClientTokenId", AwsSignIn::Server(_)) => format!(
            "Amazon SES does not recognize this server's IAM role credentials ({status}). New ones are fetched for the next email; if this goes on, check the IAM role this server runs as."
        ),
        ("UnrecognizedClientException" | "InvalidClientTokenId", AwsSignIn::ProjectRole { .. }) => format!(
            "Amazon SES does not recognize the credentials of this config's IAM role ({status}). OneUptime signs in to the role again for the next email."
        ),
        ("SignatureDoesNotMatch" | "InvalidSignatureException" | "IncompleteSignature", AwsSignIn::AccessKey(_)) => format!(
            "Amazon SES did not accept the request's signature ({status}). Check that the Secret Access Key belongs to the Access Key ID, and that this server's clock is right."
        ),
        ("SignatureDoesNotMatch" | "InvalidSignatureException" | "IncompleteSignature", _) => format!(
            "Amazon SES did not accept the request's signature ({status}). Check that this server's clock is right."
        ),
        ("AccessDeniedException" | "AccessDenied", _) => {
            let policy = match sign_in {
                AwsSignIn::AccessKey(_) => "the IAM user's or role's policy",
                _ => "the role's policy",
            };
            format!("{who} may not send with Amazon SES ({status}). Allow ses:SendEmail on the sender's identity in {policy}.")
        }
        ("ExpiredTokenException" | "ExpiredToken", AwsSignIn::AccessKey(_)) => {
            format!("The access key has expired ({status}). Use a long-lived IAM access key.")
        }
        ("ExpiredTokenException" | "ExpiredToken", AwsSignIn::Server(_)) => format!(
            "This server's IAM role credentials expired before Amazon SES read them ({status}). New ones are fetched for the next try."
        ),
        ("ExpiredTokenException" | "ExpiredToken", AwsSignIn::ProjectRole { .. }) => format!(
            "The session of this config's IAM role expired before Amazon SES read it ({status}). OneUptime signs in to the role again for the next try."
        ),
        _ => return None,
    })
}

/// Node's `AmazonSesMailProvider.explainError`.
fn explain_ses_error(
    answer: &Answer<'_>,
    sign_in: &AwsSignIn,
    region: &str,
    from_email: &str,
    had_inline_images: bool,
    secrets: &[&str],
) -> EmailError {
    let (code, message) = ses_error(answer);
    let said_raw = [code.as_str(), message.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(": ");
    let said = HttpMailApi::scrub_secrets(&said_raw, secrets);
    let status = if code.is_empty() {
        format!("HTTP {}", answer.status)
    } else {
        format!("HTTP {} {code}", answer.status)
    };
    let words = message.to_lowercase();
    let is_quota = words.contains("daily message quota exceeded");
    let is_throttled = !is_quota
        && (answer.status == 429
            || matches!(
                code.as_str(),
                "TooManyRequestsException" | "ThrottlingException" | "Throttling"
            )
            || words.contains("maximum sending rate exceeded"));
    let identities = unverified_identities(&message);
    let sender = from_email.trim().to_lowercase();
    let only_recipients_unverified =
        !identities.is_empty() && !sender.is_empty() && !identities.contains(&sender);
    let not_signed_in = refused_sign_in(sign_in, &code, &status);
    let meaning = not_signed_in.unwrap_or_else(|| match code.as_str() {
        _ if words.contains("not verified") && only_recipients_unverified => format!(
            "Amazon SES has not verified the recipient {} in {region} ({status}). While the account is in the SES sandbox, it sends only to verified addresses: verify this one, or request production access.",
            identities.join(", ")
        ),
        _ if words.contains("not verified") => format!(
            "Amazon SES needs a verified identity in {region} for {from_email} ({status}). Verify the address or its domain in that Region; while the account is in the SES sandbox, verify each recipient too, or request production access."
        ),
        "MailFromDomainNotVerifiedException" => format!(
            "The custom MAIL FROM domain of {from_email} is not verified in Amazon SES ({status})."
        ),
        "AccountSuspendedException" => format!(
            "Amazon SES has suspended sending for this AWS account ({status})."
        ),
        "SendingPausedException" => format!(
            "Sending is paused for this AWS account or its configuration set in Amazon SES ({status})."
        ),
        _ if is_quota => format!(
            "This AWS account has sent all the email its Amazon SES quota allows today ({status})."
        ),
        _ if is_throttled => format!(
            "Amazon SES is limiting how fast this AWS account sends ({status})."
        ),
        _ if answer.status == 413 || code == "RequestEntityTooLargeException" => format!(
            "Amazon SES would not take an email this large ({status})."
        ),
        "MessageRejected" => format!("Amazon SES rejected the email ({status})."),
        _ => format!("Amazon SES did not send the email ({status})."),
    });
    refusal(
        "Amazon SES",
        answer.status,
        with_said(meaning, "Amazon SES", &said),
        !is_quota && (is_throttled || HttpMailApi::is_retryable_status(answer.status)),
        answer.retry_after(),
        had_inline_images
            && InlineImageRefusal::is_amazon_ses_refusal(answer.status, &code, &message),
    )
}

impl From<AwsSignInError> for EmailError {
    fn from(error: AwsSignInError) -> Self {
        if error.is_retryable {
            Self::SignInNotAnswered(error.message)
        } else {
            Self::OAuth(error.message)
        }
    }
}

impl AmazonSesTransport {
    /// The request Node sends for `message`, signed with `credentials` at `draw.now`.
    pub fn build_request(
        &self,
        credentials: &AwsCredentials,
        message: &EmailMessage,
        draw: &SendDraw,
    ) -> Result<MailApiRequest, EmailError> {
        let access_key_id = credentials.access_key_id.trim();
        let secret_access_key = credentials.secret_access_key.trim();
        let region = self.region.trim().to_lowercase();
        if access_key_id.is_empty() || secret_access_key.is_empty() || region.is_empty() {
            return Err(needs(
                "Amazon SES needs an Access Key ID, a Secret Access Key and a Region.",
            ));
        }
        let host = amazon_ses_host(&region)?;
        let body = json_body(&ses_request(message));
        let headers = sign_aws_request(&AwsSignInput {
            method: "POST",
            host: &host,
            path: AMAZON_SES_SEND_EMAIL_PATH,
            query: &[],
            headers: &[("Content-Type", "application/json")],
            body: &body,
            access_key_id,
            secret_access_key,
            session_token: credentials.session_token.as_deref().map(str::trim),
            region: &region,
            service: "ses",
            now: draw.now,
        });
        let origin = self.base_url.as_deref().map_or_else(
            || format!("https://{host}"),
            |b| b.trim_end_matches('/').to_owned(),
        );
        Ok(MailApiRequest {
            url: format!("{origin}{AMAZON_SES_SEND_EMAIL_PATH}"),
            headers,
            body,
        })
    }

    /// The gate that emails of the same settings wait at: a role's credentials change, and the
    /// gate does not.
    fn slot_key(&self, credentials: &AwsCredentials, region: &str) -> String {
        let (config_id, signed_in_with) = match &self.sign_in {
            AwsSignIn::AccessKey(_) => {
                let key = credentials.access_key_id.trim();
                let secret = credentials.secret_access_key.trim();
                (None, format!("{key}:{secret}:{region}"))
            }
            AwsSignIn::Server(_) => (None, format!("server-iam-role:{region}")),
            AwsSignIn::ProjectRole {
                config_id,
                role_arn,
                ..
            } => (
                Some(config_id.as_str()),
                format!("project-iam-role:{role_arn}:{region}"),
            ),
        };
        HttpMailApi::slot_key("Amazon SES", config_id, &signed_in_with)
    }

    /// Sends `message` with a request that is signed with `credentials`.
    async fn send_as(
        &self,
        credentials: AwsCredentials,
        message: &EmailMessage,
        region: &str,
    ) -> Asked<Result<Option<String>, EmailError>> {
        let refused_with = Mutex::new(String::new());
        let outcome = async {
            let request = self.build_request(&credentials, message, &SendDraw::random())?;
            let session = credentials.session_token.as_deref().unwrap_or_default();
            let secrets = [credentials.secret_access_key.trim(), session];
            let had_images = !message.inline_images.is_empty();
            self.api
                .send(
                    "Amazon SES",
                    &self.slot_key(&credentials, region),
                    &request.url,
                    request.header_map()?,
                    request.body,
                    &secrets,
                    |reply| {
                        if reply.status.is_success() {
                            return Ok(json_answer_message_id(reply.body, "MessageId"));
                        }
                        let answer = Answer::of(reply);
                        *refused_with.lock() = ses_error(&answer).0;
                        Err(explain_ses_error(
                            &answer,
                            &self.sign_in,
                            region,
                            &message.from_email,
                            had_images,
                            &secrets,
                        ))
                    },
                )
                .await
        }
        .await;
        Asked {
            outcome,
            refused_with: refused_with.into_inner(),
        }
    }
}

#[async_trait]
impl MailTransport for AmazonSesTransport {
    fn provider_name(&self) -> &'static str {
        "Amazon SES"
    }

    async fn check_credentials(&self) -> Option<CredentialsCheckOutcome> {
        Some(self.ask_about_credentials().await)
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let region = self.region.trim().to_lowercase();
        self.sign_in
            .ask(&region, |credentials| {
                self.send_as(credentials, message, &region)
            })
            .await
    }
}

// ----------------------------------------------------------------------------
// Microsoft Graph
// ----------------------------------------------------------------------------

#[derive(Serialize)]
struct GraphRequest {
    message: GraphMessage,
    #[serde(rename = "saveToSentItems")]
    save_to_sent_items: bool,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GraphMessage {
    subject: String,
    body: GraphBody,
    to_recipients: [GraphRecipient; 1],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    cc_recipients: Vec<GraphRecipient>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    reply_to: Vec<GraphRecipient>,
    from: GraphRecipient,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<GraphAttachment>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    internet_message_headers: Vec<GraphHeader>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GraphHeader {
    name: String,
    value: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GraphBody {
    content_type: &'static str,
    content: String,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GraphRecipient {
    email_address: GraphAddress,
}

#[derive(Serialize)]
struct GraphAddress {
    address: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct GraphAttachment {
    #[serde(rename = "@odata.type")]
    odata_type: &'static str,
    name: String,
    content_type: String,
    content_bytes: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_id: Option<String>,
    is_inline: bool,
}

fn graph_recipient(address: String) -> GraphRecipient {
    GraphRecipient {
        email_address: GraphAddress {
            address,
            name: None,
        },
    }
}

/// How a Graph transport gets its token.
#[derive(Debug, Clone)]
pub struct GraphOAuth {
    /// The token service, which keeps each token until shortly before it expires.
    pub service: SmtpOAuthService,
    /// The config's OAuth settings.
    pub config: SmtpOAuthConfig,
}

/// Microsoft Graph `/v1.0/users/{from}/sendMail` (accepted with HTTP `202`).
#[derive(Clone)]
pub struct MicrosoftGraphTransport {
    /// Bearer OAuth2 access token with `Mail.Send`, when no [`GraphOAuth`] fetches one.
    pub access_token: String,
    /// Fetches the token for each send, as Node's `SMTPOAuthService.getAccessToken`.
    pub oauth: Option<GraphOAuth>,
    /// Graph origin (`https://graph.microsoft.com`, or a local fake).
    pub base_url: String,
    /// Shared HTTP mail retry engine.
    pub api: HttpMailApi,
}

impl std::fmt::Debug for MicrosoftGraphTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MicrosoftGraphTransport")
            .field("access_token", &"[REDACTED]")
            .field("oauth", &self.oauth)
            .field("base_url", &self.base_url)
            .field("api", &self.api)
            .finish()
    }
}

/// Node's `MicrosoftGraphMailProvider.explainGraphError`.
fn explain_graph_error(status: u16, detail: &str) -> String {
    match status {
        401 => format!(
            "Microsoft Graph rejected the OAuth token (401 Unauthorized). Verify the Tenant ID in the Token URL, Client ID, and Client Secret. Graph said: {detail}"
        ),
        403 => format!(
            "Microsoft Graph denied the send (403 Forbidden). Most common cause: the Azure AD app does not have the Mail.Send Application permission, or admin consent has not been granted. Graph said: {detail}"
        ),
        404 => format!(
            "Microsoft Graph could not find the sender mailbox (404). Verify From Email is a licensed Exchange Online mailbox in your tenant. Graph said: {detail}"
        ),
        429 => format!(
            "Microsoft Graph rate-limited the request (429). OneUptime limits concurrent sends per mailbox and retries with the Retry-After delay, but Graph is still throttling this mailbox. Reduce send volume or contact Microsoft to raise quota. Graph said: {detail}"
        ),
        _ => format!("Microsoft Graph sendMail failed with HTTP {status}. {detail}"),
    }
}

/// What a Graph refusal says: `code message` of its error, else its body.
fn graph_detail(body: &str) -> String {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    let error = parsed.as_ref().and_then(|p| p.get("error"));
    let field = |key: &str| {
        error
            .and_then(|e| e.get(key))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
    };
    match (field("code"), field("message")) {
        (None, None) => body.to_owned(),
        (code, message) => format!("{} {}", code.unwrap_or(""), message.unwrap_or(""))
            .trim()
            .to_owned(),
    }
}

impl MicrosoftGraphTransport {
    /// The request Node sends for `message` with `token`.
    pub fn build_request(
        &self,
        message: &EmailMessage,
        token: &str,
    ) -> Result<MailApiRequest, EmailError> {
        self.build_request_with_draw(message, token, &SendDraw::random())
    }

    /// The request sent for `message` with `token`, using `draw` when raw MIME is composed
    /// (Microsoft Graph's JSON `internetMessageHeaders` rejects non-`x-` headers such as
    /// `List-Unsubscribe`, so messages carrying standard headers are sent as base64 MIME with
    /// `Content-Type: text/plain`).
    pub fn build_request_with_draw(
        &self,
        message: &EmailMessage,
        token: &str,
        draw: &SendDraw,
    ) -> Result<MailApiRequest, EmailError> {
        let sender = message.from_email.clone();
        let url = format!(
            "{}/v1.0/users/{}/sendMail",
            self.base_url.trim_end_matches('/'),
            encode_uri_component(&sender)
        );
        let needs_raw_mime = message
            .headers
            .keys()
            .any(|key| !key.to_ascii_lowercase().starts_with("x-"));
        if needs_raw_mime {
            let mime = compose_for_api(message, draw.now, &draw.mime).message;
            return Ok(MailApiRequest {
                url,
                headers: vec![
                    ("Authorization".to_owned(), format!("Bearer {token}")),
                    ("Content-Type".to_owned(), "text/plain".to_owned()),
                ],
                body: STANDARD.encode(mime.as_bytes()).into_bytes(),
            });
        }
        let inline = message.inline_images.iter().map(|image| GraphAttachment {
            odata_type: "#microsoft.graph.fileAttachment",
            name: image.file_name.clone(),
            content_type: image.mime_type.clone(),
            content_bytes: image.base64.clone(),
            content_id: Some(image.content_id.clone()),
            is_inline: true,
        });
        let files = message.attachments.iter().map(|file| GraphAttachment {
            odata_type: "#microsoft.graph.fileAttachment",
            name: file.file_name.clone(),
            content_type: file.mime_type.clone(),
            content_bytes: file.base64.clone(),
            content_id: None,
            is_inline: false,
        });
        let internet_message_headers = message
            .headers
            .iter()
            .map(|(name, value)| GraphHeader {
                name: name.clone(),
                value: value.clone(),
            })
            .collect();
        let payload = GraphRequest {
            message: GraphMessage {
                subject: message.subject.clone(),
                body: GraphBody {
                    content_type: "HTML",
                    content: message.html.clone(),
                },
                to_recipients: [graph_recipient(message.to.clone())],
                cc_recipients: cc_addresses(&message.to, &message.cc)
                    .into_iter()
                    .map(graph_recipient)
                    .collect(),
                reply_to: reply_to_address(message.reply_to.as_deref())
                    .into_iter()
                    .map(graph_recipient)
                    .collect(),
                from: GraphRecipient {
                    email_address: GraphAddress {
                        address: sender,
                        name: message.from_name.clone(),
                    },
                },
                attachments: inline.chain(files).collect(),
                internet_message_headers,
            },
            save_to_sent_items: false,
        };
        Ok(MailApiRequest {
            url,
            headers: vec![
                ("Authorization".to_owned(), format!("Bearer {token}")),
                ("Content-Type".to_owned(), "application/json".to_owned()),
            ],
            body: json_body(&payload),
        })
    }
}

#[async_trait]
impl MailTransport for MicrosoftGraphTransport {
    fn provider_name(&self) -> &'static str {
        "Microsoft Graph"
    }

    async fn check_credentials(&self) -> Option<CredentialsCheckOutcome> {
        Some(self.ask_about_credentials().await)
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let incomplete = self.oauth.as_ref().is_some_and(|oauth| {
            let secret = match &oauth.config.grant {
                SmtpOAuthGrant::ClientCredentials { client_secret } => client_secret,
                SmtpOAuthGrant::JwtBearer {
                    private_key_pem, ..
                } => private_key_pem,
            };
            [
                &oauth.config.client_id,
                secret,
                &oauth.config.token_url,
                &oauth.config.scope,
            ]
            .iter()
            .any(|value| value.is_empty())
        });
        if incomplete {
            return Err(needs(
                "Microsoft Graph transport requires OAuth credentials (Client ID, Client Secret, Token URL, and Scope). Typical scope: https://graph.microsoft.com/.default",
            ));
        }
        if message.from_email.trim().is_empty() {
            return Err(needs(
                "Microsoft Graph transport requires a From Email — Graph sends as POST /users/{fromEmail}/sendMail and the address must be a licensed mailbox in your tenant.",
            ));
        }
        let token = match &self.oauth {
            Some(oauth) => oauth.service.get_access_token(&oauth.config).await?,
            None => self.access_token.clone(),
        };
        let request = self.build_request(message, &token)?;
        let gate = serde_json::json!([null, message.from_email.to_lowercase()]).to_string();
        let slot = HttpMailApi::slot_key("Microsoft Graph", None, &gate);
        let secrets = [token.as_str()];
        let had_images = !message.inline_images.is_empty();
        self.api
            .send(
                "Microsoft Graph",
                &slot,
                &request.url,
                request.header_map()?,
                request.body,
                &secrets,
                |reply| {
                    // Graph answers 202 with no id of the email.
                    if reply.status == StatusCode::ACCEPTED {
                        return Ok(None);
                    }
                    let answer = Answer::of(reply);
                    let detail = graph_detail(reply.body);
                    let code = answer.status;
                    Err(refusal(
                        "Microsoft Graph",
                        code,
                        explain_graph_error(code, &detail),
                        HttpMailApi::is_retryable_status(code),
                        answer.retry_after(),
                        had_images && InlineImageRefusal::is_microsoft_graph_refusal(code, &detail),
                    ))
                },
            )
            .await
    }
}
