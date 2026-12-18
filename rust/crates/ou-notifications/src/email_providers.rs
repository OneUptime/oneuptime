//! The six HTTP mail services Node's MailService sends through - Amazon SES,
//! Microsoft Graph, Mailgun, Postmark, Resend and SendGrid: each request as Node's
//! provider writes it (`MailProviders/*.ts`), and each refusal in Node's words, the
//! words an Email Log keeps.

use crate::credentials_checks::{
    is_success, read, read_oauth_refusal, read_record, read_words, run, said_or_stop, CheckAnswer,
    CredentialsCheckOutcome,
};
use crate::email::{
    compose_for_api, json_answer_message_id, normalize_message_id, text_of, EmailError,
    EmailMessage, HttpMailApi, InlineImageRefusal, MailApiAnswer, MailTransport, SmtpOAuthConfig,
    SmtpOAuthGrant, SmtpOAuthService,
};
use crate::email_address::{cc_addresses, reply_to_address, to_one_line};
use crate::email_mime::{encoded_words, quoted_string, MimeIds};
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::{DateTime, Utc};
use http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use rand::Rng as _;
use serde::Serialize;
use serde_json::Value;
use uuid::Uuid;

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
// AWS Signature Version 4: ou-http-kit's, which the security connectors sign with too
// ----------------------------------------------------------------------------

pub use ou_http_kit::{sign_aws_request, AwsSignInput};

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
    attachments: Vec<SesAttachment>,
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
                attachments: inline.chain(files).collect(),
            },
        },
    }
}

/// Amazon SES v2 (`POST /v2/email/outbound-emails`, signed with an access key).
#[derive(Clone)]
pub struct AmazonSesTransport {
    /// AWS region (e.g. `us-east-1`).
    pub region: String,
    /// AWS access key ID.
    pub access_key_id: String,
    /// AWS secret access key.
    pub secret_access_key: String,
    /// Optional AWS session token (temporary credentials).
    pub session_token: Option<String>,
    /// Where the request goes instead of the Region's host (a local fake in a
    /// test); it is still signed for that host.
    pub base_url: Option<String>,
    /// Shared HTTP mail retry engine.
    pub api: HttpMailApi,
}

impl std::fmt::Debug for AmazonSesTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AmazonSesTransport")
            .field("region", &self.region)
            .field("access_key_id", &"[REDACTED]")
            .field("secret_access_key", &"[REDACTED]")
            .field(
                "session_token",
                &self.session_token.as_ref().map(|_| "[REDACTED]"),
            )
            .field("base_url", &self.base_url)
            .field("api", &self.api)
            .finish()
    }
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

/// Node's `AmazonSesMailProvider.explainError` for an access key.
fn explain_ses_error(
    answer: &Answer<'_>,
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
    let is_expired = matches!(code.as_str(), "ExpiredTokenException" | "ExpiredToken");
    let identities = unverified_identities(&message);
    let sender = from_email.trim().to_lowercase();
    let only_recipients_unverified =
        !identities.is_empty() && !sender.is_empty() && !identities.contains(&sender);
    let meaning = match code.as_str() {
        "UnrecognizedClientException" | "InvalidClientTokenId" => format!(
            "Amazon SES does not recognize the access key ({status}). Check the Access Key ID, and that the key is active in IAM."
        ),
        "SignatureDoesNotMatch" | "InvalidSignatureException" | "IncompleteSignature" => format!(
            "Amazon SES did not accept the request's signature ({status}). Check that the Secret Access Key belongs to the Access Key ID, and that this server's clock is right."
        ),
        "AccessDeniedException" | "AccessDenied" => format!(
            "The access key may not send with Amazon SES ({status}). Allow ses:SendEmail on the sender's identity in the IAM user's or role's policy."
        ),
        _ if is_expired => format!(
            "The access key has expired ({status}). Use a long-lived IAM access key."
        ),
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
    };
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

impl AmazonSesTransport {
    /// The request Node sends for `message`, signed at `draw.now`.
    pub fn build_request(
        &self,
        message: &EmailMessage,
        draw: &SendDraw,
    ) -> Result<MailApiRequest, EmailError> {
        let access_key_id = self.access_key_id.trim();
        let secret_access_key = self.secret_access_key.trim();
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
            session_token: self.session_token.as_deref().map(str::trim),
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
        let request = self.build_request(message, &SendDraw::random())?;
        let region = self.region.trim().to_lowercase();
        let credential = format!(
            "{}:{}:{region}",
            self.access_key_id.trim(),
            self.secret_access_key.trim()
        );
        let slot = HttpMailApi::slot_key("Amazon SES", None, &credential);
        let session = self.session_token.clone().unwrap_or_default();
        let secrets = [self.secret_access_key.trim(), session.as_str()];
        let had_images = !message.inline_images.is_empty();
        self.api
            .send(
                "Amazon SES",
                &slot,
                &request.url,
                request.header_map()?,
                request.body,
                &secrets,
                |reply| {
                    if reply.status.is_success() {
                        return Ok(json_answer_message_id(reply.body, "MessageId"));
                    }
                    let answer = Answer::of(reply);
                    Err(explain_ses_error(
                        &answer,
                        &region,
                        &message.from_email,
                        had_images,
                        &secrets,
                    ))
                },
            )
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
        let sender = message.from_email.clone();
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
                        address: sender.clone(),
                        name: message.from_name.clone(),
                    },
                },
                attachments: inline.chain(files).collect(),
            },
            save_to_sent_items: false,
        };
        Ok(MailApiRequest {
            url: format!(
                "{}/v1.0/users/{}/sendMail",
                self.base_url.trim_end_matches('/'),
                encode_uri_component(&sender)
            ),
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

// ----------------------------------------------------------------------------
// Mailgun
// ----------------------------------------------------------------------------

/// The Mailgun region a domain was made in (`MailgunRegion`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MailgunRegion {
    /// `https://api.mailgun.net`.
    #[default]
    Us,
    /// `https://api.eu.mailgun.net`.
    Eu,
}

impl MailgunRegion {
    /// The region a config names (`toMailgunRegion`): `EU`, else US.
    pub fn from_setting(value: Option<&str>) -> Self {
        if value == Some("EU") {
            Self::Eu
        } else {
            Self::Us
        }
    }

    /// The region as Node names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Us => "US",
            Self::Eu => "EU",
        }
    }

    /// The API origin of the region (`getMailgunApiBaseUrl`).
    pub const fn api_base_url(self) -> &'static str {
        match self {
            Self::Us => "https://api.mailgun.net",
            Self::Eu => "https://api.eu.mailgun.net",
        }
    }
}

/// Whether `value` is a domain Mailgun can send from (`isMailgunDomain`).
pub fn is_mailgun_domain(value: &str) -> bool {
    let domain = value.trim().to_lowercase();
    if domain.is_empty() || domain.encode_utf16().count() > 253 {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    let well_formed = labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        });
    well_formed
        && labels
            .last()
            .is_some_and(|top| top.chars().any(|c| !c.is_ascii_digit()))
}

/// Mailgun `/v3/{domain}/messages.mime` (Basic auth `api:<key>`).
#[derive(Clone)]
pub struct MailgunTransport {
    /// Mailgun sending domain.
    pub domain: String,
    /// Mailgun API key.
    pub api_key: String,
    /// The region the domain was made in.
    pub region: MailgunRegion,
    /// API origin: the region's (`MailgunRegion::api_base_url`), or a local fake.
    pub base_url: String,
    /// Shared HTTP mail retry engine.
    pub api: HttpMailApi,
}

impl std::fmt::Debug for MailgunTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MailgunTransport")
            .field("domain", &self.domain)
            .field("api_key", &"[REDACTED]")
            .field("region", &self.region)
            .field("base_url", &self.base_url)
            .field("api", &self.api)
            .finish()
    }
}

/// How long Mailgun asks to wait: its `Retry-After`, else until its
/// `X-RateLimit-Reset` (`getRetryAfterSeconds`).
fn mailgun_retry_after(answer: &Answer<'_>) -> Option<u64> {
    if let Some(secs) = answer.retry_after() {
        return Some(secs);
    }
    let reset: f64 = answer.header("x-ratelimit-reset")?.trim().parse().ok()?;
    if !reset.is_finite() || reset <= 0.0 {
        return None;
    }
    let reset_at_ms = if reset < 100_000_000_000.0 {
        reset * 1000.0
    } else {
        reset
    };
    let now_ms = Utc::now().timestamp_millis() as f64;
    let secs = ((reset_at_ms - now_ms) / 1000.0).ceil().max(0.0);
    Some(secs as u64)
}

/// Node's `MailgunMailProvider.explainError`.
fn explain_mailgun_error(
    answer: &Answer<'_>,
    domain: &str,
    region: MailgunRegion,
    had_inline_images: bool,
    secrets: &[&str],
) -> EmailError {
    let message = words_of(answer.json().as_ref(), "message")
        .unwrap_or_else(|| answer.body.trim().to_owned());
    let said = HttpMailApi::scrub_secrets(&message, secrets);
    let words = message.to_lowercase();
    let status = format!("HTTP {}", answer.status);
    let other = match region {
        MailgunRegion::Eu => MailgunRegion::Us,
        MailgunRegion::Us => MailgunRegion::Eu,
    };
    let meaning = if words.contains("authorized recipient") || words.contains("sandbox") {
        format!("{domain} is a Mailgun sandbox domain, which sends only to its authorized recipients ({status}). Add the recipient under the domain's authorized recipients, or send from a domain of your own.")
    } else {
        match answer.status {
            401 => format!("Mailgun did not accept the API key ({status}). Check the Mailgun API Key; a sending key works only for its own domain."),
            403 => format!("Mailgun would not let this key send from {domain} ({status}). Use the account's API key, or a sending key made for this domain."),
            404 => format!(
                "Mailgun has no domain {domain} in its {} region ({status}). Check the Mailgun Domain, and set the Mailgun Region to {} if the domain was made there.",
                region.as_str(),
                other.as_str()
            ),
            413 => format!("Mailgun would not take an email this large ({status})."),
            429 => format!("Mailgun is limiting how fast this account sends ({status})."),
            400 => format!("Mailgun refused the email ({status})."),
            _ => format!("Mailgun did not send the email ({status})."),
        }
    };
    refusal(
        "Mailgun",
        answer.status,
        with_said(meaning, "Mailgun", &said),
        HttpMailApi::is_retryable_status(answer.status),
        mailgun_retry_after(answer),
        had_inline_images && InlineImageRefusal::is_mailgun_refusal(answer.status, &message),
    )
}

/// A form field's name or file name as undici writes it: line breaks and quotes
/// percent-encoded.
fn form_escape(value: &str) -> String {
    value
        .replace('\n', "%0A")
        .replace('\r', "%0D")
        .replace('"', "%22")
}

/// A form field's text as undici writes it: each line break as CRLF.
fn form_text(value: &str) -> String {
    value
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n")
}

impl MailgunTransport {
    /// The domain as a send uses it, refused when it is none.
    fn checked_domain(&self) -> Result<String, EmailError> {
        let domain = self.domain.trim().to_lowercase();
        if self.api_key.trim().is_empty() || domain.is_empty() {
            return Err(needs("Mailgun needs an API Key and a sending Domain."));
        }
        if !is_mailgun_domain(&domain) {
            let shown: String = domain.chars().take(60).collect();
            return Err(EmailError::Validation(format!(
                "\"{shown}\" is not a domain. Set the Mailgun Domain to the sending domain as Mailgun lists it, such as mg.example.com."
            )));
        }
        Ok(domain)
    }

    /// The request Node sends for `message`: the recipients and the MIME message
    /// nodemailer composes, as undici writes the form.
    pub fn build_request(
        &self,
        message: &EmailMessage,
        draw: &SendDraw,
    ) -> Result<MailApiRequest, EmailError> {
        let domain = self.checked_domain()?;
        let mime = compose_for_api(message, draw.now, &draw.mime).message;
        let to: Vec<String> = std::iter::once(message.to.clone())
            .chain(cc_addresses(&message.to, &message.cc))
            .collect();
        let boundary = &draw.form_boundary;
        let mut body = Vec::with_capacity(mime.len() + 512);
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"to\"\r\n\r\n{}\r\n",
                form_text(&to.join(","))
            )
            .as_bytes(),
        );
        body.extend_from_slice(
            format!(
                "--{boundary}\r\nContent-Disposition: form-data; name=\"message\"; filename=\"{}\"\r\nContent-Type: message/rfc822\r\n\r\n",
                form_escape("message.mime")
            )
            .as_bytes(),
        );
        body.extend_from_slice(mime.as_bytes());
        body.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let basic = STANDARD.encode(format!("api:{}", self.api_key.trim()));
        Ok(MailApiRequest {
            url: format!(
                "{}/v3/{}/messages.mime",
                self.base_url.trim_end_matches('/'),
                encode_uri_component(&domain)
            ),
            headers: vec![
                ("Authorization".to_owned(), format!("Basic {basic}")),
                ("Accept".to_owned(), "application/json".to_owned()),
                (
                    "Content-Type".to_owned(),
                    format!("multipart/form-data; boundary={boundary}"),
                ),
            ],
            body,
        })
    }
}

#[async_trait]
impl MailTransport for MailgunTransport {
    fn provider_name(&self) -> &'static str {
        "Mailgun"
    }

    async fn check_credentials(&self) -> Option<CredentialsCheckOutcome> {
        Some(self.ask_about_credentials().await)
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let request = self.build_request(message, &SendDraw::random())?;
        let domain = self.checked_domain()?;
        let api_key = self.api_key.trim();
        let credential = format!("{api_key}:{domain}:{}", self.region.as_str());
        let slot = HttpMailApi::slot_key("Mailgun", None, &credential);
        let secrets = [api_key];
        let had_images = !message.inline_images.is_empty();
        self.api
            .send(
                "Mailgun",
                &slot,
                &request.url,
                request.header_map()?,
                request.body,
                &secrets,
                |reply| {
                    if reply.status.is_success() {
                        return Ok(json_answer_message_id(reply.body, "id"));
                    }
                    let answer = Answer::of(reply);
                    Err(explain_mailgun_error(
                        &answer,
                        &domain,
                        self.region,
                        had_images,
                        &secrets,
                    ))
                },
            )
            .await
    }
}

// ----------------------------------------------------------------------------
// Postmark
// ----------------------------------------------------------------------------

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct PostmarkRequest {
    from: String,
    to: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    cc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_to: Option<String>,
    subject: String,
    html_body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    text_body: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<PostmarkAttachment>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
struct PostmarkAttachment {
    name: String,
    content: String,
    content_type: String,
    #[serde(rename = "ContentID", skip_serializing_if = "Option::is_none")]
    content_id: Option<String>,
}

/// Postmark `/email` (`X-Postmark-Server-Token`).
#[derive(Clone)]
pub struct PostmarkTransport {
    /// Postmark Server API token.
    pub server_token: String,
    /// Origin (`https://api.postmarkapp.com`, or a local fake).
    pub base_url: String,
    /// Shared HTTP mail retry engine.
    pub api: HttpMailApi,
}

impl std::fmt::Debug for PostmarkTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PostmarkTransport")
            .field("server_token", &"[REDACTED]")
            .field("base_url", &self.base_url)
            .field("api", &self.api)
            .finish()
    }
}

/// The Postmark error an answer carries (`readError`): its `ErrorCode`, from the
/// body or the `X-PM-ApiErrorCode` header, and its words.
fn postmark_error(answer: &Answer<'_>) -> (Option<f64>, String) {
    let body = answer.json();
    let record = body.as_ref().filter(|b| b.is_object());
    let from_body = record
        .and_then(|r| r.get("ErrorCode"))
        .and_then(Value::as_f64);
    // An HTTP client hands a header's value trimmed, so one of blanks is none.
    let from_header = answer
        .header("x-pm-apierrorcode")
        .filter(|h| !h.is_empty())
        .and_then(|h| h.trim().parse::<f64>().ok())
        .filter(|f| f.is_finite());
    let message = match words_of(record, "Message") {
        Some(words) => words,
        None if !js_truthy(body.as_ref()) => answer.body.trim().to_owned(),
        None => String::new(),
    };
    (from_body.or(from_header), message)
}

/// Node's `PostmarkMailProvider.explainError`.
fn explain_postmark_error(
    answer: &Answer<'_>,
    from_email: &str,
    to_email: &str,
    had_inline_images: bool,
    secrets: &[&str],
) -> EmailError {
    let (code, message) = postmark_error(answer);
    let said = HttpMailApi::scrub_secrets(&message, secrets);
    let words = message.to_lowercase();
    let status = match code {
        Some(code) => format!("HTTP {}, ErrorCode {}", answer.status, js_number(code)),
        None => format!("HTTP {}", answer.status),
    };
    let is = |wanted: f64| code == Some(wanted);
    let meaning = if answer.status == 401 || is(10.0) {
        format!("Postmark did not accept the server API token ({status}). Copy the token from the server's API Tokens tab in Postmark; an account token does not send.")
    } else if words.contains("sender signature") {
        format!("{from_email} is not a confirmed sender signature in Postmark ({status}). Add and confirm it under Sender Signatures, or verify its domain.")
    } else if is(406.0) {
        format!("Postmark will not send to {to_email}: it is marked inactive after a hard bounce or a spam complaint ({status}). Reactivate it in Postmark's Suppressions if it should get email again.")
    } else if is(412.0) {
        format!("The Postmark account is waiting for approval, and until then sends only to addresses at the From Email's own domain ({status}).")
    } else if is(413.0) {
        format!("The Postmark account is not approved to send yet ({status}).")
    } else if is(1235.0) {
        format!("The Postmark server has no default transactional stream to send on ({status}).")
    } else if answer.status == 413 {
        format!("Postmark would not take an email this large ({status}).")
    } else if answer.status == 429 {
        format!("Postmark is limiting how fast this server sends ({status}).")
    } else if is(300.0) {
        format!("Postmark refused the email ({status}).")
    } else {
        format!("Postmark did not send the email ({status}).")
    };
    let whole_code = code.filter(|c| c.fract() == 0.0).map(|c| c as i64);
    refusal(
        "Postmark",
        answer.status,
        with_said(meaning, "Postmark", &said),
        HttpMailApi::is_retryable_status(answer.status),
        answer.retry_after(),
        had_inline_images
            && InlineImageRefusal::is_postmark_refusal(answer.status, whole_code, &message),
    )
}

impl PostmarkTransport {
    /// The request Node sends for `message`.
    pub fn build_request(&self, message: &EmailMessage) -> Result<MailApiRequest, EmailError> {
        let token = self.server_token.trim();
        if token.is_empty() {
            return Err(needs("Postmark needs a Server API Token."));
        }
        let text = text_of(message);
        let cc = cc_addresses(&message.to, &message.cc);
        let inline = message
            .inline_images
            .iter()
            .map(|image| PostmarkAttachment {
                name: image.file_name.clone(),
                content: image.base64.clone(),
                content_type: image.mime_type.clone(),
                content_id: Some(format!("cid:{}", image.content_id)),
            });
        let files = message.attachments.iter().map(|file| PostmarkAttachment {
            name: file.file_name.clone(),
            content: file.base64.clone(),
            content_type: file.mime_type.clone(),
            content_id: None,
        });
        let payload = PostmarkRequest {
            from: api_mailbox(&message.from_email, message.from_name.as_deref(), false),
            to: message.to.clone(),
            cc: (!cc.is_empty()).then(|| cc.join(",")),
            reply_to: reply_to_address(message.reply_to.as_deref()),
            subject: to_one_line(&message.subject),
            html_body: message.html.clone(),
            text_body: (!text.is_empty()).then_some(text),
            attachments: inline.chain(files).collect(),
        };
        Ok(MailApiRequest {
            url: format!("{}/email", self.base_url.trim_end_matches('/')),
            headers: vec![
                ("Accept".to_owned(), "application/json".to_owned()),
                ("Content-Type".to_owned(), "application/json".to_owned()),
                ("X-Postmark-Server-Token".to_owned(), token.to_owned()),
            ],
            body: json_body(&payload),
        })
    }
}

#[async_trait]
impl MailTransport for PostmarkTransport {
    fn provider_name(&self) -> &'static str {
        "Postmark"
    }

    async fn check_credentials(&self) -> Option<CredentialsCheckOutcome> {
        Some(self.ask_about_credentials().await)
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let request = self.build_request(message)?;
        let token = self.server_token.trim();
        let slot = HttpMailApi::slot_key("Postmark", None, token);
        let secrets = [token];
        let had_images = !message.inline_images.is_empty();
        self.api
            .send(
                "Postmark",
                &slot,
                &request.url,
                request.header_map()?,
                request.body,
                &secrets,
                |reply| {
                    let answer = Answer::of(reply);
                    // A 2xx naming an ErrorCode other than 0 is a refusal too.
                    let (code, _) = postmark_error(&answer);
                    if reply.status.is_success() && code.is_none_or(|c| c == 0.0) {
                        return Ok(json_answer_message_id(reply.body, "MessageID"));
                    }
                    Err(explain_postmark_error(
                        &answer,
                        &message.from_email,
                        &message.to,
                        had_images,
                        &secrets,
                    ))
                },
            )
            .await
    }
}

// ----------------------------------------------------------------------------
// Resend
// ----------------------------------------------------------------------------

#[derive(Serialize)]
struct ResendRequest {
    from: String,
    to: [String; 1],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    cc: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_to: Option<[String; 1]>,
    subject: String,
    html: String,
    text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<ResendAttachment>,
}

#[derive(Serialize)]
struct ResendAttachment {
    content: String,
    filename: String,
    content_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_id: Option<String>,
}

/// Resend `/emails` (Bearer auth, an `Idempotency-Key` for every attempt of a send).
#[derive(Clone)]
pub struct ResendTransport {
    /// Resend API key.
    pub api_key: String,
    /// Origin (`https://api.resend.com`, or a local fake).
    pub base_url: String,
    /// Shared HTTP mail retry engine.
    pub api: HttpMailApi,
}

impl std::fmt::Debug for ResendTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResendTransport")
            .field("api_key", &"[REDACTED]")
            .field("base_url", &self.base_url)
            .field("api", &self.api)
            .finish()
    }
}

/// The User-Agent Resend asks for: the product's name (`getUserAgent`).
pub fn resend_user_agent() -> String {
    let name: String = PRODUCT_NAME
        .chars()
        .filter(|c| matches!(c, ' '..='~'))
        .collect();
    let name = name.trim();
    format!("{} Mail", if name.is_empty() { "OneUptime" } else { name })
}

/// Node's `ResendMailProvider.explainError`.
fn explain_resend_error(
    answer: &Answer<'_>,
    from_email: &str,
    had_inline_images: bool,
    secrets: &[&str],
) -> EmailError {
    let body = answer.json();
    let record = body.as_ref().filter(|b| b.is_object());
    let name = record
        .and_then(|r| r.get("name"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_owned())
        .unwrap_or_default();
    let message = match words_of(record, "message") {
        Some(words) => words,
        None if !js_truthy(body.as_ref()) => answer.body.trim().to_owned(),
        None => String::new(),
    };
    let said_raw = [name.as_str(), message.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(": ");
    let said = HttpMailApi::scrub_secrets(&said_raw, secrets);
    let words = message.to_lowercase();
    let status = if name.is_empty() {
        format!("HTTP {}", answer.status)
    } else {
        format!("HTTP {} {name}", answer.status)
    };
    let is_quota = matches!(
        name.as_str(),
        "daily_quota_exceeded" | "monthly_quota_exceeded"
    );
    let domain = from_email.split('@').nth(1).unwrap_or(from_email);
    let meaning = if words.contains("testing emails") || words.contains("own email address") {
        format!("Resend's test domain sends only to the account's own address ({status}). Verify a domain of your own in Resend and send from an address at it.")
    } else if words.contains("not verified") {
        format!("{domain} is not a verified domain in Resend ({status}). Add and verify it under Domains, then send from an address at it.")
    } else if answer.status == 401
        || matches!(name.as_str(), "missing_api_key" | "invalid_api_key")
        || words.contains("api key is invalid")
    {
        format!("Resend did not accept the API key ({status}). Check the Resend API Key.")
    } else if matches!(name.as_str(), "restricted_api_key" | "suspended_api_key")
        || (answer.status == 403 && words.contains("api key"))
    {
        format!("The Resend API key may not send email ({status}). Use a key with sending access.")
    } else if is_quota {
        format!("The Resend account has sent all the email its plan allows for now ({status}).")
    } else if answer.status == 429 {
        format!("Resend is limiting how fast this account sends ({status}).")
    } else if answer.status == 413 {
        format!("Resend would not take an email this large ({status}).")
    } else if matches!(answer.status, 400 | 422) {
        format!("Resend refused the email ({status}).")
    } else {
        format!("Resend did not send the email ({status}).")
    };
    refusal(
        "Resend",
        answer.status,
        with_said(meaning, "Resend", &said),
        !is_quota && HttpMailApi::is_retryable_status(answer.status),
        answer.retry_after(),
        had_inline_images && InlineImageRefusal::is_resend_refusal(answer.status, &name, &message),
    )
}

impl ResendTransport {
    /// The request Node sends for `message`, keyed `draw.idempotency_key` unless
    /// the message names its own key.
    pub fn build_request(
        &self,
        message: &EmailMessage,
        draw: &SendDraw,
    ) -> Result<MailApiRequest, EmailError> {
        let api_key = self.api_key.trim();
        if api_key.is_empty() {
            return Err(needs("Resend needs an API Key."));
        }
        let inline = message.inline_images.iter().map(|image| ResendAttachment {
            content: image.base64.clone(),
            filename: image.file_name.clone(),
            content_type: image.mime_type.clone(),
            content_id: Some(image.content_id.clone()),
        });
        let files = message.attachments.iter().map(|file| ResendAttachment {
            content: file.base64.clone(),
            filename: file.file_name.clone(),
            content_type: file.mime_type.clone(),
            content_id: None,
        });
        let payload = ResendRequest {
            from: api_mailbox(&message.from_email, message.from_name.as_deref(), false),
            to: [message.to.clone()],
            cc: cc_addresses(&message.to, &message.cc),
            reply_to: reply_to_address(message.reply_to.as_deref()).map(|r| [r]),
            subject: to_one_line(&message.subject),
            html: message.html.clone(),
            text: text_of(message),
            attachments: inline.chain(files).collect(),
        };
        let key = message
            .idempotency_key
            .clone()
            .unwrap_or_else(|| draw.idempotency_key.clone());
        Ok(MailApiRequest {
            url: format!("{}/emails", self.base_url.trim_end_matches('/')),
            headers: vec![
                ("Authorization".to_owned(), format!("Bearer {api_key}")),
                ("Content-Type".to_owned(), "application/json".to_owned()),
                ("User-Agent".to_owned(), resend_user_agent()),
                ("Idempotency-Key".to_owned(), key),
            ],
            body: json_body(&payload),
        })
    }
}

#[async_trait]
impl MailTransport for ResendTransport {
    fn provider_name(&self) -> &'static str {
        "Resend"
    }

    async fn check_credentials(&self) -> Option<CredentialsCheckOutcome> {
        Some(self.ask_about_credentials().await)
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let request = self.build_request(message, &SendDraw::random())?;
        let api_key = self.api_key.trim();
        let slot = HttpMailApi::slot_key("Resend", None, api_key);
        let secrets = [api_key];
        let had_images = !message.inline_images.is_empty();
        self.api
            .send(
                "Resend",
                &slot,
                &request.url,
                request.header_map()?,
                request.body,
                &secrets,
                |reply| {
                    if reply.status.is_success() {
                        return Ok(json_answer_message_id(reply.body, "id"));
                    }
                    let answer = Answer::of(reply);
                    Err(explain_resend_error(
                        &answer,
                        &message.from_email,
                        had_images,
                        &secrets,
                    ))
                },
            )
            .await
    }
}

// ----------------------------------------------------------------------------
// SendGrid
// ----------------------------------------------------------------------------

#[derive(Serialize)]
struct SendGridRequest {
    from: SendGridAddress,
    subject: String,
    personalizations: [SendGridPersonalization; 1],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    attachments: Vec<SendGridAttachment>,
    content: Vec<SendGridContent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reply_to: Option<SendGridAddress>,
}

#[derive(Serialize)]
struct SendGridAddress {
    email: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

#[derive(Serialize)]
struct SendGridPersonalization {
    to: [SendGridAddress; 1],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    cc: Vec<SendGridAddress>,
}

#[derive(Serialize)]
struct SendGridAttachment {
    content: String,
    filename: String,
    #[serde(rename = "type")]
    mime_type: String,
    disposition: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    content_id: Option<String>,
}

#[derive(Serialize)]
struct SendGridContent {
    value: String,
    #[serde(rename = "type")]
    mime_type: &'static str,
}

fn sendgrid_address(email: String) -> SendGridAddress {
    SendGridAddress { email, name: None }
}

/// SendGrid `/v3/mail/send` (Bearer auth; the id is its `X-Message-Id`).
#[derive(Clone)]
pub struct SendGridTransport {
    /// SendGrid API key.
    pub api_key: String,
    /// Origin (`https://api.sendgrid.com`, or a local fake).
    pub base_url: String,
    /// Whether the key is a project's SMTP config's, not this server's own: a
    /// refused key is looked for there, and only a project's sends are retried.
    pub is_project_config: bool,
    /// Shared HTTP mail retry engine.
    pub api: HttpMailApi,
}

impl std::fmt::Debug for SendGridTransport {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SendGridTransport")
            .field("api_key", &"[REDACTED]")
            .field("base_url", &self.base_url)
            .field("is_project_config", &self.is_project_config)
            .field("api", &self.api)
            .finish()
    }
}

/// What a SendGrid refusal says (`describeApiErrors`): each reason once, with
/// at most three of the fields it names.
fn describe_sendgrid_errors(body: &str) -> (String, Vec<String>) {
    let parsed: Option<Value> = serde_json::from_str(body).ok();
    let errors = parsed
        .as_ref()
        .and_then(|p| p.get("errors"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut reasons: Vec<(String, Vec<String>)> = Vec::new();
    let mut all_fields = Vec::new();
    for error in &errors {
        let Some(reason) = error
            .get("message")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|m| !m.is_empty())
        else {
            continue;
        };
        let field = error
            .get("field")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|f| !f.is_empty())
            .map(str::to_owned);
        let at = match reasons.iter().position(|(r, _)| r == reason) {
            Some(at) => at,
            None => {
                reasons.push((reason.to_owned(), Vec::new()));
                reasons.len() - 1
            }
        };
        if let Some(field) = field {
            all_fields.push(field.clone());
            if !reasons[at].1.contains(&field) {
                reasons[at].1.push(field);
            }
        }
    }
    let described = reasons
        .into_iter()
        .map(|(reason, fields)| {
            if fields.is_empty() {
                return reason;
            }
            let named = fields
                .iter()
                .take(3)
                .cloned()
                .collect::<Vec<_>>()
                .join(", ");
            if fields.len() > 3 {
                format!("{reason} ({named} and {} more)", fields.len() - 3)
            } else {
                format!("{reason} ({named})")
            }
        })
        .collect::<Vec<_>>()
        .join(" ");
    (described, all_fields)
}

/// Node's `SendGridMailProvider.explainError` for an answer.
fn explain_sendgrid_error(
    answer: &Answer<'_>,
    is_project_config: bool,
    had_inline_images: bool,
) -> EmailError {
    let code = answer.status;
    // @sendgrid/client's error is named by the answer's status text.
    let status = match answer.status_text.trim() {
        "" => format!("HTTP {code}"),
        words => format!("HTTP {code} {words}"),
    };
    let meaning = match code {
        401 if is_project_config => format!("SendGrid did not accept the API key ({status}). Check the SendGrid API Key in this project's SMTP config, under Project Settings > Notifications > Notification Channels."),
        401 => format!("SendGrid did not accept the API key ({status}). Check the SendGrid API Key in the Admin Dashboard, under Settings > Emails."),
        403 => format!("SendGrid would not send this email ({status}). The API key needs the Mail Send permission, and the From Email must be a sender verified in SendGrid."),
        429 => format!("SendGrid is limiting how many emails this account sends ({status})."),
        _ => format!("SendGrid did not accept the email ({status})."),
    };
    let (reasons, fields) = describe_sendgrid_errors(answer.body);
    refusal(
        "SendGrid",
        code,
        with_said(meaning, "SendGrid", &reasons),
        HttpMailApi::is_retryable_status(code),
        answer.retry_after(),
        had_inline_images && InlineImageRefusal::is_sendgrid_refusal(Some(code), &fields),
    )
}

impl SendGridTransport {
    /// The request `@sendgrid/mail` sends for `message`.
    pub fn build_request(&self, message: &EmailMessage) -> Result<MailApiRequest, EmailError> {
        let api_key = self.api_key.trim();
        if api_key.is_empty() {
            return Err(needs("SendGrid needs an API Key."));
        }
        let text = text_of(message);
        let from_name = message
            .from_name
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(PRODUCT_NAME);
        let inline = message
            .inline_images
            .iter()
            .map(|image| SendGridAttachment {
                content: image.base64.clone(),
                filename: image.file_name.clone(),
                mime_type: image.mime_type.clone(),
                disposition: "inline",
                content_id: Some(image.content_id.clone()),
            });
        let files = message.attachments.iter().map(|file| SendGridAttachment {
            content: file.base64.clone(),
            filename: file.file_name.clone(),
            mime_type: file.mime_type.clone(),
            disposition: "attachment",
            content_id: None,
        });
        let mut content = Vec::new();
        if !text.is_empty() {
            content.push(SendGridContent {
                value: text,
                mime_type: "text/plain",
            });
        }
        content.push(SendGridContent {
            value: message.html.clone(),
            mime_type: "text/html",
        });
        let payload = SendGridRequest {
            from: SendGridAddress {
                email: message.from_email.clone(),
                name: Some(to_one_line(from_name)),
            },
            subject: message.subject.clone(),
            personalizations: [SendGridPersonalization {
                to: [sendgrid_address(message.to.clone())],
                cc: cc_addresses(&message.to, &message.cc)
                    .into_iter()
                    .map(sendgrid_address)
                    .collect(),
            }],
            attachments: inline.chain(files).collect(),
            content,
            reply_to: reply_to_address(message.reply_to.as_deref()).map(sendgrid_address),
        };
        Ok(MailApiRequest {
            url: format!("{}/v3/mail/send", self.base_url.trim_end_matches('/')),
            headers: vec![
                ("Accept".to_owned(), "application/json".to_owned()),
                ("Content-Type".to_owned(), "application/json".to_owned()),
                ("User-Agent".to_owned(), SENDGRID_USER_AGENT.to_owned()),
                ("Authorization".to_owned(), format!("Bearer {api_key}")),
            ],
            body: json_body(&payload),
        })
    }
}

#[async_trait]
impl MailTransport for SendGridTransport {
    fn provider_name(&self) -> &'static str {
        "SendGrid"
    }

    async fn check_credentials(&self) -> Option<CredentialsCheckOutcome> {
        Some(self.ask_about_credentials().await)
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let request = self.build_request(message)?;
        let api_key = self.api_key.trim();
        let slot = HttpMailApi::slot_key("SendGrid", None, api_key);
        let secrets = [api_key];
        let had_images = !message.inline_images.is_empty();
        let is_project_config = self.is_project_config;
        let mut api = self.api.clone();
        if !is_project_config {
            // The server's own settings go once, through SendGrid's shared client.
            api.max_attempts = 1;
        }
        api.send(
            "SendGrid",
            &slot,
            &request.url,
            request.header_map()?,
            request.body,
            &secrets,
            |reply| {
                if reply.status.is_success() {
                    let id = reply.headers.get("x-message-id").map(HeaderValue::to_str);
                    return Ok(id.and_then(Result::ok).and_then(normalize_message_id));
                }
                let answer = Answer::of(reply);
                Err(explain_sendgrid_error(
                    &answer,
                    is_project_config,
                    had_images,
                ))
            },
        )
        .await
    }
}

// ----------------------------------------------------------------------------
// Whether each mail service still takes the server's credentials, asked without
// sending (#12949, Node's `ServerCredentialsChecks`)
// ----------------------------------------------------------------------------

/// What Amazon SES's GetAccount reads (`AMAZON_SES_ACCOUNT_PATH`).
pub const AMAZON_SES_ACCOUNT_PATH: &str = "/v2/email/account";

/// A key AWS does not know or that expired (`AMAZON_SES_CREDENTIAL_REFUSAL_CODES`).
const AMAZON_SES_CREDENTIAL_REFUSAL_CODES: [&str; 4] = [
    "ExpiredTokenException",
    "ExpiredToken",
    "UnrecognizedClientException",
    "InvalidClientTokenId",
];

/// A signature AWS refused for its time rather than its key: the host's clock
/// (`AWS_CLOCK_SKEW_WORDS`).
fn is_clock_skew(message: &str) -> bool {
    let lower = message.to_lowercase();
    [
        "signature expired",
        "signature not yet current",
        "request time and the current time",
    ]
    .iter()
    .any(|words| lower.contains(words))
}

/// An answer to a check, as the explanations of a refused send read it.
fn check_answer(answer: &CheckAnswer) -> Answer<'_> {
    Answer {
        status: answer.status,
        status_text: "",
        headers: &answer.headers,
        body: &answer.body,
    }
}

/// A number as JavaScript writes it: a whole one without its decimals.
fn js_number(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 9_007_199_254_740_992.0 {
        format!("{value:.0}")
    } else {
        value.to_string()
    }
}

impl SendGridTransport {
    /// SendGrid: the API key's own scopes, which any key may read (`checkSendGrid`).
    pub async fn ask_about_credentials(&self) -> CredentialsCheckOutcome {
        let key = self.api_key.trim();
        run(&[key], async {
            let url = format!("{}/v3/scopes", self.base_url.trim_end_matches('/'));
            let answer = read("SendGrid", self.api.client().get(url).bearer_auth(key)).await?;
            if is_success(answer.status) {
                return Ok(CredentialsCheckOutcome::accepted());
            }
            let (said, _) = describe_sendgrid_errors(&answer.body);
            // Any key may read its own scopes: a 401 is the key refused.
            if answer.status == 401 {
                return Ok(CredentialsCheckOutcome::refused(format!(
                    "SendGrid did not accept the API key (HTTP 401){}",
                    said_or_stop(&said)
                )));
            }
            Ok(CredentialsCheckOutcome::unchecked(format!(
                "SendGrid answered the check with HTTP {}{}",
                answer.status,
                said_or_stop(&said)
            )))
        })
        .await
    }
}

impl PostmarkTransport {
    /// Postmark: the server the Server API Token belongs to (`checkPostmark`).
    pub async fn ask_about_credentials(&self) -> CredentialsCheckOutcome {
        let token = self.server_token.trim();
        run(&[token], async {
            let url = format!("{}/server", self.base_url.trim_end_matches('/'));
            let request = self
                .api
                .client()
                .get(url)
                .header("X-Postmark-Server-Token", token);
            let answer = read("Postmark", request).await?;
            if is_success(answer.status) {
                return Ok(CredentialsCheckOutcome::accepted());
            }
            let (code, message) = postmark_error(&check_answer(&answer));
            let status = match code {
                Some(code) => format!("HTTP {}, Postmark error {}", answer.status, js_number(code)),
                None => format!("HTTP {}", answer.status),
            };
            // 401, or ErrorCode 10: "Bad or missing API token".
            if answer.status == 401 || code == Some(10.0) {
                return Ok(CredentialsCheckOutcome::refused(format!(
                    "Postmark did not accept the Server API Token: {status}{}",
                    said_or_stop(&message)
                )));
            }
            Ok(CredentialsCheckOutcome::unchecked(format!(
                "Postmark answered the check with {status}{}",
                said_or_stop(&message)
            )))
        })
        .await
    }
}

impl ResendTransport {
    /// Resend: the account's domains (`checkResend`).
    pub async fn ask_about_credentials(&self) -> CredentialsCheckOutcome {
        let key = self.api_key.trim();
        run(&[key], async {
            let url = format!("{}/domains", self.base_url.trim_end_matches('/'));
            let request = self
                .api
                .client()
                .get(url)
                .bearer_auth(key)
                .header(http::header::USER_AGENT, resend_user_agent());
            let answer = read("Resend", request).await?;
            if is_success(answer.status) {
                return Ok(CredentialsCheckOutcome::accepted());
            }
            // `ResendMailProvider.readError`: its name, and its words.
            let reply = check_answer(&answer);
            let body = reply.json();
            let record = body.as_ref().filter(|body| body.is_object());
            let name = record
                .and_then(|record| record.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or_default()
                .to_owned();
            let message = match words_of(record, "message") {
                Some(words) => words,
                None if !js_truthy(body.as_ref()) => answer.body.trim().to_owned(),
                None => String::new(),
            };
            let status = if name.is_empty() {
                format!("HTTP {}", answer.status)
            } else {
                format!("HTTP {} {name}", answer.status)
            };
            // A key that may only send email may not read anything else.
            if name == "restricted_api_key" {
                return Ok(CredentialsCheckOutcome::unchecked(format!(
                    "This Resend API key may only send email, so OneUptime cannot check it without sending ({status})."
                )));
            }
            if answer.status == 401
                || answer.status == 403
                || name == "invalid_api_key"
                || name == "missing_api_key"
                || message.to_lowercase().contains("api key is invalid")
            {
                return Ok(CredentialsCheckOutcome::refused(format!(
                    "Resend did not accept the API key ({status}){}",
                    said_or_stop(&message)
                )));
            }
            Ok(CredentialsCheckOutcome::unchecked(format!(
                "Resend answered the check with {status}{}",
                said_or_stop(&message)
            )))
        })
        .await
    }
}

impl MailgunTransport {
    /// Mailgun: the sending domain, read with the API key (`checkMailgun`).
    pub async fn ask_about_credentials(&self) -> CredentialsCheckOutcome {
        let key = self.api_key.trim();
        let domain = self.domain.trim().to_lowercase();
        run(&[key], async {
            let url = format!(
                "{}/v3/domains/{}",
                self.base_url.trim_end_matches('/'),
                encode_uri_component(&domain)
            );
            let authorization = format!("Basic {}", STANDARD.encode(format!("api:{key}")));
            let request = self
                .api
                .client()
                .get(url)
                .header(http::header::AUTHORIZATION, authorization);
            let answer = read("Mailgun", request).await?;
            // `MailgunMailProvider.readMessage`.
            let said = match read_record(Some(&Value::String(answer.body.clone()))).get("message") {
                Some(Value::String(message)) if !message.trim().is_empty() => {
                    message.trim().to_owned()
                }
                _ => answer.body.trim().to_owned(),
            };
            if is_success(answer.status) {
                let body = read_record(Some(&Value::String(answer.body.clone())));
                let state = read_words(read_record(body.get("domain")).get("state")).to_lowercase();
                return Ok(if state == "disabled" {
                    CredentialsCheckOutcome::refused(format!(
                        "Mailgun says the domain {domain} is disabled."
                    ))
                } else {
                    CredentialsCheckOutcome::accepted()
                });
            }
            if answer.status == 404 {
                return Ok(CredentialsCheckOutcome::refused(format!(
                    "Mailgun does not know the domain {domain} in this account (HTTP 404){}",
                    said_or_stop(&said)
                )));
            }
            // A domain's sending key may send and read nothing else, so a 401 cannot tell a
            // revoked key from one: the check cannot tell.
            if answer.status == 401 || answer.status == 403 {
                return Ok(CredentialsCheckOutcome::unchecked(format!(
                    "Mailgun did not let this API key read the domain {domain} (HTTP {}): a sending key may only send, so OneUptime cannot check it without sending.",
                    answer.status
                )));
            }
            Ok(CredentialsCheckOutcome::unchecked(format!(
                "Mailgun answered the check with HTTP {}{}",
                answer.status,
                said_or_stop(&said)
            )))
        })
        .await
    }
}

impl AmazonSesTransport {
    /// Amazon SES: GetAccount, signed with the access key or the server's own AWS identity
    /// (`checkAmazonSes`), which also says when SES has paused the account's sending.
    pub async fn ask_about_credentials(&self) -> CredentialsCheckOutcome {
        let region = self.region.trim().to_lowercase();
        let access_key_id = self.access_key_id.trim();
        let secret_access_key = self.secret_access_key.trim();
        let session_token = self.session_token.as_deref().map(str::trim);
        let host = match amazon_ses_host(&region) {
            Ok(host) => host,
            Err(err) => {
                return CredentialsCheckOutcome::unchecked(format!(
                    "Amazon SES could not be checked: {}",
                    mail_error_words(&err)
                ))
            }
        };
        let headers = sign_aws_request(&AwsSignInput {
            method: "GET",
            host: &host,
            path: AMAZON_SES_ACCOUNT_PATH,
            query: &[],
            // The check's own `Accept` goes unsigned: a header sent twice would not sign.
            headers: &[],
            body: &[],
            access_key_id,
            secret_access_key,
            session_token,
            region: &region,
            service: "ses",
            now: Utc::now(),
        });
        let signature = headers
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case("authorization"))
            .and_then(|(_, value)| value.split("Signature=").nth(1))
            .unwrap_or_default()
            .to_owned();
        let secrets = [
            secret_access_key,
            session_token.unwrap_or_default(),
            signature.as_str(),
        ];
        run(&secrets, async {
            let origin = self.base_url.as_deref().map_or_else(
                || format!("https://{host}"),
                |base| base.trim_end_matches('/').to_owned(),
            );
            let mut request = self
                .api
                .client()
                .get(format!("{origin}{AMAZON_SES_ACCOUNT_PATH}"));
            for (name, value) in &headers {
                request = request.header(name.as_str(), value.as_str());
            }
            let answer = read("Amazon SES", request).await?;
            if is_success(answer.status) {
                let account = read_record(Some(&Value::String(answer.body.clone())));
                let enforcement = read_words(account.get("EnforcementStatus"));
                if account.get("SendingEnabled") == Some(&Value::Bool(false))
                    || enforcement.eq_ignore_ascii_case("SHUTDOWN")
                {
                    let status = if enforcement.is_empty() {
                        String::new()
                    } else {
                        format!(" (enforcement status {enforcement})")
                    };
                    return Ok(CredentialsCheckOutcome::refused(format!(
                        "Amazon SES has paused sending for this account in {region}{status}."
                    )));
                }
                return Ok(CredentialsCheckOutcome::accepted());
            }
            let (code, message) = ses_error(&check_answer(&answer));
            let status = if code.is_empty() {
                format!("HTTP {}", answer.status)
            } else {
                format!("HTTP {} {code}", answer.status)
            };
            // A key AWS does not know or that expired, or a secret that does not sign as the
            // key: not a signature refused for the clock.
            if AMAZON_SES_CREDENTIAL_REFUSAL_CODES.contains(&code.as_str())
                || ((code == "SignatureDoesNotMatch" || code == "InvalidSignatureException")
                    && !is_clock_skew(&message))
            {
                return Ok(CredentialsCheckOutcome::refused(format!(
                    "Amazon SES did not accept the credentials ({status}){}",
                    said_or_stop(&message)
                )));
            }
            // An IAM identity allowed ses:SendEmail alone may not read the account.
            if code.starts_with("AccessDenied") {
                return Ok(CredentialsCheckOutcome::unchecked(format!(
                    "This IAM identity may not read the Amazon SES account ({status}), so OneUptime cannot check it without sending."
                )));
            }
            Ok(CredentialsCheckOutcome::unchecked(format!(
                "Amazon SES answered the check with {status}{}",
                said_or_stop(&message)
            )))
        })
        .await
    }
}

impl MicrosoftGraphTransport {
    /// Microsoft Graph: a token, as the emails are sent with (`checkMicrosoftGraph`).
    pub async fn ask_about_credentials(&self) -> CredentialsCheckOutcome {
        let Some(oauth) = self.oauth.as_ref() else {
            return CredentialsCheckOutcome::unchecked(
                "The Microsoft Graph settings are not all set, so they could not be checked.",
            );
        };
        // The client secret, or the private key a JWT Bearer grant signs with in its place.
        let secret = match &oauth.config.grant {
            SmtpOAuthGrant::ClientCredentials { client_secret } => client_secret.trim(),
            SmtpOAuthGrant::JwtBearer {
                private_key_pem, ..
            } => private_key_pem.trim(),
        };
        if [
            oauth.config.client_id.as_str(),
            secret,
            oauth.config.token_url.as_str(),
            oauth.config.scope.as_str(),
        ]
        .iter()
        .any(|setting| setting.trim().is_empty())
        {
            return CredentialsCheckOutcome::unchecked(
                "The Microsoft Graph settings are not all set, so they could not be checked.",
            );
        }
        run(&[secret], async {
            Ok(match oauth.service.get_access_token(&oauth.config).await {
                Ok(_) => CredentialsCheckOutcome::accepted(),
                Err(err) => {
                    let words = mail_error_words(&err);
                    let message = if words.is_empty() {
                        "the OAuth provider gave no access token.".to_owned()
                    } else {
                        words
                    };
                    read_oauth_refusal(&message).unwrap_or_else(|| {
                        CredentialsCheckOutcome::unchecked(format!(
                            "Microsoft Graph could not be checked: {message}"
                        ))
                    })
                }
            })
        })
        .await
    }
}

/// A mail error's own words, on one line, without the kind of error before them.
pub(crate) fn mail_error_words(err: &EmailError) -> String {
    let words = match err {
        EmailError::Provider { message, .. } | EmailError::Smtp { message, .. } => message.clone(),
        EmailError::OAuth(words)
        | EmailError::Transport(words)
        | EmailError::Validation(words)
        | EmailError::Template(words) => words.clone(),
    };
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::*;

    #[test]
    fn email_provider_transports_redact_api_keys_in_debug() {
        let mg = MailgunTransport {
            domain: "mg.example.com".into(),
            api_key: "key-mailgun-secret".into(),
            region: MailgunRegion::Us,
            base_url: "https://api.mailgun.net".into(),
            api: HttpMailApi::default(),
        };
        let mg_dbg = format!("{mg:?}");
        assert!(mg_dbg.contains("[REDACTED]"));
        assert!(!mg_dbg.contains("key-mailgun-secret"));

        let rs = ResendTransport {
            api_key: "re_resend_secret".into(),
            base_url: "https://api.resend.com".into(),
            api: HttpMailApi::default(),
        };
        let rs_dbg = format!("{rs:?}");
        assert!(rs_dbg.contains("[REDACTED]"));
        assert!(!rs_dbg.contains("re_resend_secret"));

        let sg = SendGridTransport {
            api_key: "SG.sendgrid_secret".into(),
            base_url: "https://api.sendgrid.com".into(),
            is_project_config: true,
            api: HttpMailApi::default(),
        };
        let sg_dbg = format!("{sg:?}");
        assert!(sg_dbg.contains("[REDACTED]"));
        assert!(!sg_dbg.contains("SG.sendgrid_secret"));
    }
}
