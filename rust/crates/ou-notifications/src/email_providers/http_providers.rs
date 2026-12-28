use super::*;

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
pub(super) fn mailgun_retry_after(answer: &Answer<'_>) -> Option<u64> {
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
pub(super) fn explain_mailgun_error(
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
pub(super) fn form_escape(value: &str) -> String {
    value
        .replace('\n', "%0A")
        .replace('\r', "%0D")
        .replace('"', "%22")
}

/// A form field's text as undici writes it: each line break as CRLF.
pub(super) fn form_text(value: &str) -> String {
    value
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n")
}

impl MailgunTransport {
    /// The domain as a send uses it, refused when it is none.
    pub(super) fn checked_domain(&self) -> Result<String, EmailError> {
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
pub(super) struct PostmarkRequest {
    pub(super) from: String,
    pub(super) to: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) cc: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reply_to: Option<String>,
    pub(super) subject: String,
    pub(super) html_body: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) text_body: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) attachments: Vec<PostmarkAttachment>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) headers: Vec<PostmarkHeader>,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct PostmarkHeader {
    pub(super) name: String,
    pub(super) value: String,
}

#[derive(Serialize)]
#[serde(rename_all = "PascalCase")]
pub(super) struct PostmarkAttachment {
    pub(super) name: String,
    pub(super) content: String,
    pub(super) content_type: String,
    #[serde(rename = "ContentID", skip_serializing_if = "Option::is_none")]
    pub(super) content_id: Option<String>,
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
pub(super) fn postmark_error(answer: &Answer<'_>) -> (Option<f64>, String) {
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
pub(super) fn explain_postmark_error(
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
            headers: message
                .headers
                .iter()
                .map(|(name, value)| PostmarkHeader {
                    name: name.clone(),
                    value: value.clone(),
                })
                .collect(),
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
pub(super) struct ResendRequest {
    pub(super) from: String,
    pub(super) to: [String; 1],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) cc: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reply_to: Option<[String; 1]>,
    pub(super) subject: String,
    pub(super) html: String,
    pub(super) text: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) attachments: Vec<ResendAttachment>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) headers: BTreeMap<String, String>,
}

#[derive(Serialize)]
pub(super) struct ResendAttachment {
    pub(super) content: String,
    pub(super) filename: String,
    pub(super) content_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) content_id: Option<String>,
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
pub(super) fn explain_resend_error(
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
            headers: message.headers.clone(),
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
pub(super) struct SendGridRequest {
    pub(super) from: SendGridAddress,
    pub(super) subject: String,
    pub(super) personalizations: [SendGridPersonalization; 1],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) attachments: Vec<SendGridAttachment>,
    pub(super) content: Vec<SendGridContent>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reply_to: Option<SendGridAddress>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) headers: BTreeMap<String, String>,
}

#[derive(Serialize)]
pub(super) struct SendGridAddress {
    pub(super) email: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) name: Option<String>,
}

#[derive(Serialize)]
pub(super) struct SendGridPersonalization {
    pub(super) to: [SendGridAddress; 1],
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) cc: Vec<SendGridAddress>,
}

#[derive(Serialize)]
pub(super) struct SendGridAttachment {
    pub(super) content: String,
    pub(super) filename: String,
    #[serde(rename = "type")]
    pub(super) mime_type: String,
    pub(super) disposition: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) content_id: Option<String>,
}

#[derive(Serialize)]
pub(super) struct SendGridContent {
    pub(super) value: String,
    #[serde(rename = "type")]
    pub(super) mime_type: &'static str,
}

pub(super) fn sendgrid_address(email: String) -> SendGridAddress {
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
pub(super) fn describe_sendgrid_errors(body: &str) -> (String, Vec<String>) {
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
pub(super) fn explain_sendgrid_error(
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
            headers: message.headers.clone(),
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
