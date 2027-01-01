use super::*;
use crate::wire::{
    map_wire_codec_error, multipart_parts, read_body_within, BodyReadRefusal, ParsedMultipart,
};
use ou_config::js_json::{js_to_string, JsValue};
use ou_config::limits::MAX_FORM_FILES;
use ou_config::{each_once, js};
use ou_monitor::email_addresses::parse_addresses;
use ou_security::request_body::text_in;

/// Node's refusal of an email addressed to nothing on the inbound domain.
pub const INVALID_INBOUND_EMAIL_RECIPIENT_MESSAGE: &str = "Invalid recipient. The email was not sent to the address of a monitor or a workflow on the inbound email domain.";

/// The most addresses one email is queued for, each with a copy of it. A mail server need take no
/// more than 100 with one email (RFC 5321, 4.5.3.1.8), and these are all of one domain.
const MAX_COPIES: usize = 100;

/// The most bytes those copies come to: two of the largest email there is.
const MAX_BYTES_OF_COPIES: usize = 2 * LARGE_BODY_LIMIT;

/// An email as SendGrid's Inbound Parse posts it: a form, or the same fields as JSON.
enum PostedEmail {
    Form(ParsedMultipart),
    Json(Value),
}

/// SendGrid hands the text of an email on as it was written, and says in `charsets` which
/// character set each field is in.
fn read_form(content_type: &str, body: &[u8]) -> Result<ParsedMultipart, WireCodecError> {
    let parts = multipart_parts(content_type, body, MAX_FORM_FILES)?;
    let charsets: Map<String, Value> = parts
        .iter()
        .find(|part| part.field_name == "charsets")
        .and_then(|part| js_json::from_slice(part.payload).ok())
        .unwrap_or_default();
    Ok(ParsedMultipart::of(parts, |name, text| {
        text_in(charsets.get(name).and_then(Value::as_str), text)
    }))
}

impl PostedEmail {
    fn read(headers: &HeaderMap, body: &[u8]) -> Result<Self, Response> {
        let content_type = header_str(headers, "content-type").unwrap_or_default();
        if content_type
            .to_ascii_lowercase()
            .contains("multipart/form-data")
        {
            return match read_form(content_type, body) {
                Ok(form) => Ok(Self::Form(form)),
                Err(WireCodecError::TooManyFiles { max_files }) => Err(json_refusal(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    format!("The email has more than {max_files} attachments."),
                )),
                Err(error) => Err(map_wire_codec_error(error)),
            };
        }
        js_json::from_slice(body)
            .map(Self::Json)
            .map_err(|_| json_error(StatusCode::BAD_REQUEST, "Malformed inbound email payload."))
    }

    /// A field as text, a name that is sent twice as JavaScript writes a list; none when the
    /// field is not there.
    fn text(&self, name: &str) -> Option<String> {
        match self {
            Self::Form(form) => {
                let of_name = form.fields.iter().filter(|(field, _)| field == name);
                let values: Vec<&str> = of_name.map(|(_, value)| value.as_str()).collect();
                (!values.is_empty()).then(|| values.join(","))
            }
            Self::Json(email) => {
                let value = email.get(name).filter(|value| !value.is_null());
                value.map(js::value_to_string)
            }
        }
    }

    /// The addresses it was delivered to: SendGrid's envelope, which knows a Bcc and a forwarded
    /// email too, else everyone in To and Cc.
    fn recipients(&self) -> Vec<String> {
        let envelope = match self {
            Self::Json(email) if email["envelope"].is_object() => Some(email["envelope"].clone()),
            _ => self
                .text("envelope")
                .and_then(|envelope| js_json::from_str(&envelope).ok()),
        };
        let delivered_to: Vec<String> = match envelope.as_ref().and_then(|sent| sent.get("to")) {
            Some(Value::Array(addresses)) => {
                let texts = addresses.iter().filter_map(Value::as_str);
                texts.flat_map(parse_addresses).collect()
            }
            Some(Value::String(address)) => parse_addresses(address),
            _ => Vec::new(),
        };
        if !delivered_to.is_empty() {
            return delivered_to;
        }
        let to = self.text("to").unwrap_or_default();
        let mut addresses = parse_addresses(&to);
        addresses.extend(parse_addresses(&self.text("cc").unwrap_or_default()));
        if addresses.is_empty() {
            addresses.push(bare_address(&to));
        }
        addresses
    }

    /// The headers by name; none when the email came without any. A line that starts with a space
    /// or a tab goes on with the header above it.
    fn headers(&self) -> Option<Map<String, Value>> {
        let text = self.text("headers")?;
        let mut headers = Map::new();
        let mut above: Option<&str> = None;
        for line in text.split('\n') {
            if let Some(name) = above.filter(|_| line.starts_with([' ', '\t'])) {
                let more = js::trim(line);
                if let Some(Value::String(value)) = headers.get_mut(name) {
                    let space = if value.is_empty() || more.is_empty() {
                        ""
                    } else {
                        " "
                    };
                    value.push_str(space);
                    value.push_str(more);
                }
                continue;
            }
            let header = line.split_once(':').filter(|(name, _)| !name.is_empty());
            above = header.map(|(name, _)| js::trim(name));
            if let Some((name, value)) = header {
                headers.insert(js::trim(name).to_string(), json!(js::trim(value)));
            }
        }
        (!headers.is_empty()).then_some(headers)
    }

    /// What each attachment is called, its type and its size in bytes, never what is in it; none
    /// when the email has none.
    fn attachments(&self) -> Option<Vec<Value>> {
        let count = self.text("attachments").filter(|count| !count.is_empty())?;
        if js::parse_int(&count, Some(10)) == 0.0 {
            return None;
        }
        let JsValue::Object(sent) = js_json::parse(&self.text("attachment-info")?)? else {
            return None;
        };
        let attachment = |(part, about): (String, &JsValue)| {
            let said = |name: &str| {
                let value = about.as_object().and_then(|about| about.get(name));
                let value = value.filter(|value| !matches!(value, JsValue::Null));
                value.map(js_to_string).filter(|said| !said.is_empty())
            };
            let size = match said("content-length") {
                Some(size) => js::json_number(js::parse_int(&size, Some(10))),
                None => json!(self.uploaded_bytes(&part)),
            };
            json!({
                "filename": said("filename").unwrap_or_else(|| "unknown".to_string()),
                "contentType": said("type").unwrap_or_else(|| "application/octet-stream".to_string()),
                "size": size,
            })
        };
        let attachments: Vec<Value> = sent.iter().map(attachment).collect();
        (!attachments.is_empty()).then_some(attachments)
    }

    /// How many bytes were uploaded as `part`: SendGrid says no size in `attachment-info`.
    fn uploaded_bytes(&self, part: &str) -> usize {
        match self {
            Self::Form(form) => {
                let mut files = form.files.iter();
                let file = files.find(|file| file.field_name == part);
                file.map_or(0, |file| file.bytes.len())
            }
            Self::Json(_) => 0,
        }
    }
}

/// The address in the first `<...>` of `text` that holds no other bracket, else the whole text, in
/// lower case.
fn bare_address(text: &str) -> String {
    let bracketed = text.match_indices('<').find_map(|(start, _)| {
        let rest = &text[start + 1..];
        let end = rest.find(['<', '>'])?;
        (end > 0 && rest[end..].starts_with('>')).then(|| &rest[..end])
    });
    js::trim(bracketed.unwrap_or(text)).to_lowercase()
}

/// Whom `address`, in lower case, names on the inbound domain, as the field of the job that says
/// so and its value (`IncomingEmailMonitorAddress.parseRecipient`): a monitor by the key of its
/// generated address, a workflow by the key of its own, or a monitor by the name it was given.
fn recipient_of(address: &str, inbound_domain: &str) -> Option<(&'static str, String)> {
    let (name, _) = address
        .rsplit_once('@')
        .filter(|(_, domain)| *domain == inbound_domain)?;
    let key_of = |name: &str, prefix: &str| {
        let key = name.strip_prefix(prefix)?;
        is_canonical_uuid(key).then(|| key.to_string())
    };
    if let Some(key) = key_of(name, "monitor-") {
        return Some(("secretKey", key));
    }
    if let Some(key) = key_of(js::trim(name), "workflow-") {
        return Some(("workflowSecretKey", key));
    }
    is_custom_local_part(name).then(|| ("customLocalPart", name.to_string()))
}

/// Node's isStructurallyValidLocalPart: at most 64 characters of
/// `[a-z0-9._-]`, starting and ending with a letter or digit, no `..`.
fn is_custom_local_part(local: &str) -> bool {
    let is_edge = |b: Option<&u8>| b.is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
    let bytes = local.as_bytes();
    let is_name_byte = |b: &u8| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._-".contains(b);
    local.len() <= 64
        && is_edge(bytes.first())
        && is_edge(bytes.last())
        && bytes.iter().all(is_name_byte)
        && !local.contains("..")
}

// ============================================================================
// 5. SendGrid Incoming Email (`POST /incoming-email/sendgrid/{secret}`)
// ============================================================================

pub(super) async fn incoming_email_sendgrid(
    State(state): State<ProbeIngestState>,
    Path(path_secret): Path<String>,
    headers: HeaderMap,
    body: Body,
) -> Response {
    // One moment for every address the email went to: a page it leads to is timed from it.
    let received_at = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
    let cfg = state.inbound_email.read().clone();
    let Some(domain) = cfg.domain.filter(|d| !d.trim().is_empty()) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "Inbound email is not configured. Please set the INBOUND_EMAIL_DOMAIN environment variable.",
        );
    };
    let Some(webhook_secret) = cfg
        .webhook_secret
        .filter(|s| !is_shipped_secret_value(Some(s)))
    else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Incoming email is not ready on this server: set INBOUND_EMAIL_WEBHOOK_SECRET to a long random value of its own.",
        );
    };
    if !ct_eq_bytes(path_secret.as_bytes(), webhook_secret.as_bytes()) {
        return json_error(
            StatusCode::FORBIDDEN,
            "The webhook URL does not end with this server's INBOUND_EMAIL_WEBHOOK_SECRET.",
        );
    }

    let body = match read_body_within(&headers, body, LARGE_BODY_LIMIT).await {
        Ok(bytes) => bytes,
        Err(BodyReadRefusal::TooLarge) => {
            return json_refusal(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!("Payload exceeds {LARGE_BODY_LIMIT} bytes."),
            );
        }
        Err(BodyReadRefusal::Broken) => {
            return json_error(StatusCode::BAD_REQUEST, "Could not read request body.");
        }
    };

    let email = match PostedEmail::read(&headers, &body) {
        Ok(email) => email,
        Err(refusal) => return refusal,
    };
    let inbound_domain = domain.trim().to_lowercase();
    let addresses = email.recipients();
    let recipients = addresses
        .iter()
        .filter_map(|address| recipient_of(address, &inbound_domain));
    let mut recipients = each_once(recipients);
    if recipients.is_empty() {
        return json_error(
            StatusCode::BAD_REQUEST,
            INVALID_INBOUND_EMAIL_RECIPIENT_MESSAGE,
        );
    }

    let text = |name: &str| email.text(name).unwrap_or_default();
    let mut data = json!({
        "emailFrom": bare_address(&text("from")),
        "emailTo": bare_address(&text("to")),
        "emailToAddresses": parse_addresses(&text("to")),
        "emailCcAddresses": parse_addresses(&text("cc")),
        "emailSubject": text("subject"),
        "emailBody": text("text"),
        "receivedAt": received_at,
    });
    if let Some(html) = email.text("html") {
        data["emailBodyHtml"] = Value::String(html);
    }
    if let Some(headers) = email.headers() {
        data["emailHeaders"] = Value::Object(headers);
    }
    if let Some(attachments) = email.attachments() {
        data["attachments"] = Value::Array(attachments);
    }
    if recipients.len() > 1 {
        let copies = (MAX_BYTES_OF_COPIES / data.to_string().len()).clamp(1, MAX_COPIES);
        if recipients.len() > copies {
            tracing::warn!(
                "An inbound email was sent to more addresses than one email is read for. It is read for the first {copies} of the {} addresses.",
                recipients.len()
            );
            recipients.truncate(copies);
        }
    }
    // One after the other: the jobs of an email with large attachments would not all fit in
    // memory at once.
    for (field, value) in recipients {
        let mut data = data.clone();
        data[field] = Value::String(value);
        let job = ingest_job(extra_ingest_jobs::INCOMING_EMAIL_INGEST, data);
        if state.job_enqueuer.enqueue(&job).await.is_err() {
            return queue_unavailable_503();
        }
    }

    let mut resp = (
        StatusCode::OK,
        Json(json!({
            "status": "accepted",
            "message": "Email queued for processing",
        })),
    )
        .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}
