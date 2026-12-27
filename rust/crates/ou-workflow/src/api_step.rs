//! The six API steps - API Get, Get By ID, Post, Put, Patch and Delete - as
//! Node's `Components/API/*.ts` run them: the arguments read and checked as
//! `ApiComponentUtils.sanitizeArgs` reads them, the request built as Node's
//! `API` and axios build it, sent only to the addresses the check approved,
//! retried as `executeWithStepRetry` retries, and the answer handed on as
//! `HTTPResponse` and `HTTPErrorResponse` read it.
//!
//! What is wrong before anything is sent - a body or headers that are not
//! JSON, headers that are not an object, no URL, a URL that is refused -
//! fails the workflow, as Node's step throws. What fails in the sending, and
//! any answer but a 2xx, takes the error port.
//!
//! Not as Node, for want of what Node uses:
//!
//! - URLs are read by the WHATWG parser alone. Node also hands them to
//!   OneUptime's own `URL` class, which refuses some the WHATWG parser
//!   reads (spaces around a URL with a scheme, a space in its path,
//!   backslashes, `mailto:` and the like): those fail the workflow in Node
//!   and are sent here.
//! - What a failed request says names the server it was sent to, not the
//!   whole URL as Node's does: a URL can hold a secret, in a spelling that
//!   nobody looks for in a log.
//! - OneUptime's own types in an answer (`{"_type": "DateTime", ...}` and
//!   the like) are kept as sent; Node turns them into its objects, a date
//!   into its ISO text.
//! - A list an answer holds keeps its texts, numbers and lists, and a number
//!   or a boolean that is the whole answer is handed on. Node makes objects
//!   of all of them, in which nothing of a number is left.
//! - Node gives a request no time limit of its own; here each attempt has
//!   what is left of the workflow's time.

use std::fmt;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use bytes::Bytes;
use http::{HeaderMap, HeaderName, HeaderValue, Method};
use ou_config::js_json::{self, JsObject, JsValue};
use ou_config::{TextRoom, TextTooLong};
use ou_http_kit::tls::is_certificate_pem;
use ou_http_kit::{
    header_texts, multipart_form, url_encoded_form, BoundedResponse, FormTooLarge, PinnedRequest,
    PinnedRequestError, RetryConfig, StepCertificateCheck, StepFailure, StepRequest, TlsOptions,
    UrlEncodedForm, MAX_FORM_MB,
};
use ou_runtime::job_places::WaitsOutside;
use url::{form_urlencoded, Url};

use crate::components::{
    ComponentRunContext, ComponentRunOutcome, API_COMPONENT_MAX_RESPONSE_BYTES,
};
use crate::js;
use crate::json_tolerant::parse_tolerant;
use crate::run_memory::RunMemory;
use crate::step_log::StepLog;
use crate::types::WorkflowError;
use crate::webhook_target::WebhookTarget;

const DEFAULT_ACCEPT: &str = "application/json";
const DEFAULT_CONTENT_TYPE: &str = "application/json;charset=UTF-8";
const FORM_CONTENT_TYPE: &str = "application/x-www-form-urlencoded";
const MULTIPART_CONTENT_TYPE: &str = "multipart/form-data";
/// What Node's axios calls itself when a step names no User-Agent.
const DEFAULT_USER_AGENT: &str = "axios/1.20.0";

const ID_PLACEHOLDER: &str = "{id}";
const MAX_ID_LENGTH: usize = 200;

const ALLOW_SELF_SIGNED_CERTIFICATES_ARG: &str = "allow-self-signed-certificates";
const CA_CERTIFICATE_ARG: &str = "ca-certificate";
const CA_CERTIFICATE_MAX_UTF16_LEN: usize = 64 * 1024;

/// How much memory the values of an answer may take, in MB. Ten megabytes of ordinary records
/// take a hundred, as many of nearly empty ones nine hundred.
const ANSWER_VALUES_MB: usize = 256;

const MAX_RETRY_COUNT: f64 = 5.0;
const DEFAULT_RETRY_DELAY_MS: u64 = 1_000;
const MAX_RETRY_DELAY_MS: u64 = 30_000;

const HEADERS_NOT_AN_OBJECT: &str =
    "Request headers must be a JSON object of header names and values.";
const NOT_HTTP: &str = "Webhook URL must use http or https protocol.";
const NOT_A_URL: &str =
    "Webhook URL is not a valid URL. Use the full address, such as https://example.com.";
const NO_HOST: &str = "Webhook URL must include a host.";
const NOT_A_TUPLE: &str = "Each query pair must be an iterable [name, value] tuple";
const NOT_SENDABLE: &str =
    "Data after transformation must be a string, an ArrayBuffer, a Buffer, or a Stream";

/// Runs one of the six API steps.
pub(crate) async fn run_api_step(
    component_id: &str,
    args: &JsObject,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let started = Instant::now();
    let by_id = component_id == "api-get-by-id";
    let mut url = args.get("url").cloned();
    if by_id {
        match place_id(args.get("url"), args.get("id")) {
            Ok(placed) => url = Some(JsValue::String(placed)),
            Err(error) => return Ok(id_not_placed(error, ctx.logs)),
        }
    }
    let request = prepare(method_of(component_id), by_id, args, url.as_ref(), ctx)
        .await
        .map_err(WorkflowError::BadData)?;
    let retry = read_retry_settings(args);
    send_with_retries(&request, &retry, ctx, started).await
}

fn method_of(component_id: &str) -> Method {
    match component_id {
        "api-post" => Method::POST,
        "api-put" => Method::PUT,
        "api-patch" => Method::PATCH,
        "api-delete" => Method::DELETE,
        _ => Method::GET,
    }
}

/// `buildApiGetByIdUrl`: the ID, checked, in place of every `{id}` in the URL.
fn place_id(url: Option<&JsValue>, id: Option<&JsValue>) -> Result<String, &'static str> {
    let url = match url {
        Some(JsValue::String(text)) => js::js_trim(text),
        _ => "",
    };
    if url.is_empty() {
        return Err("URL is empty, so nothing was read.");
    }
    if !url.contains(ID_PLACEHOLDER) {
        return Err("URL has no {id} for the ID to go in, so nothing was read. Put {id} where the ID belongs, such as https://example.com/items/{id}.");
    }
    let id = match id {
        Some(JsValue::String(text)) => js::js_trim(text).to_string(),
        Some(JsValue::Number(number)) => js::number_to_string(*number),
        _ => String::new(),
    };
    if id.is_empty() {
        return Err("ID is empty, so nothing was read.");
    }
    if js::utf16_len(&id) > MAX_ID_LENGTH {
        return Err("ID is longer than 200 characters, so it is not an ID and nothing was read.");
    }
    if !id
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err("ID is not a plain ID - only letters, digits, dashes and underscores - so nothing was read.");
    }
    Ok(url.replace(ID_PLACEHOLDER, &id))
}

/// Get By ID's answer when the ID cannot go in the URL: logged, and the
/// error port with the reason.
fn id_not_placed(error: &str, logs: &mut StepLog) -> ComponentRunOutcome {
    logs.push(error.to_string());
    let mut outcome = ComponentRunOutcome::ok("error", JsObject::from([("error", error.into())]));
    outcome.execute_port_reason = Some(error.to_string());
    outcome
}

/// A request as `sanitizeArgs` leaves it.
struct ApiRequest {
    method: Method,
    /// The URL as its check approved it: where the request goes.
    url: Url,
    /// The addresses the check approved: the only ones dialled.
    addresses: Vec<IpAddr>,
    /// The headers and body as sent, or why they cannot be. Node finds that
    /// out as it sends, so it is the request that fails, not the step.
    message: Result<(HeaderMap, Option<Bytes>), Failed>,
    /// Whether `allow-self-signed-certificates` is strictly `true`.
    allow_self_signed_certificates: bool,
    /// Validated custom CA PEM bundle (`ca-certificate`), unused when self-signed is enabled.
    ca_certificate: Option<String>,
}

impl fmt::Debug for ApiRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let safe_message = match &self.message {
            Ok((headers, body)) => format!(
                "Ok(<{} headers, {} body bytes, [REDACTED]>)",
                headers.len(),
                body.as_ref().map_or(0, Bytes::len)
            ),
            Err(failed) => format!("Err({:?})", failed.why),
        };
        f.debug_struct("ApiRequest")
            .field("method", &self.method)
            .field("url_scheme", &self.url.scheme())
            .field("url_host", &self.url.host_str())
            .field("url_path", &self.url.path())
            .field("url_query", &self.url.query().map(|_| "[REDACTED]"))
            .field("addresses", &self.addresses)
            .field("message", &safe_message)
            .field(
                "allow_self_signed_certificates",
                &self.allow_self_signed_certificates,
            )
            .field("has_ca_certificate", &self.ca_certificate.is_some())
            .finish()
    }
}

/// Validates a PEM CA certificate bundle matching Node's `getCaCertificatePemProblem`:
/// refuses private keys, texts > 64 KiB (UTF-16), and missing or unparsable certificate blocks.
fn ca_certificate_pem_refusal(pem: &str) -> Option<&'static str> {
    const BEGIN: &str = "-----BEGIN CERTIFICATE-----";
    const END: &str = "-----END CERTIFICATE-----";
    let holds_private_key = pem.match_indices("-----BEGIN ").any(|(at, begin)| {
        let rest = &pem[at + begin.len()..];
        rest.find("-----").is_some_and(|end| {
            let name = &rest[..end];
            name.ends_with("PRIVATE KEY")
                && name
                    .bytes()
                    .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit() || byte == b' ')
        })
    });
    if holds_private_key {
        return Some("This step's CA certificate holds a private key, so the request was not sent. Under the step's More fields, paste only the certificate, and keep the key on the server.");
    }
    if pem.encode_utf16().count() > CA_CERTIFICATE_MAX_UTF16_LEN {
        return Some("This step's CA certificate is longer than 64 KB, so the request was not sent. Under the step's More fields, paste only the certificate of the CA that signed the server's certificate.");
    }
    let mut blocks = Vec::new();
    let mut rest = pem;
    while let Some(start) = rest.find(BEGIN) {
        let from = &rest[start..];
        let Some(end) = from[BEGIN.len()..].find(END) else {
            break;
        };
        let length = BEGIN.len() + end + END.len();
        blocks.push(&from[..length]);
        rest = &from[length..];
    }
    if blocks.is_empty() || !blocks.iter().all(|block| is_certificate_pem(block)) {
        return Some("This step's CA certificate is not a certificate in PEM, so the request was not sent. Under the step's More fields, paste the CA's certificate, from -----BEGIN CERTIFICATE----- to -----END CERTIFICATE-----.");
    }
    None
}

/// `sanitizeArgs`, in its order: the body and headers read, the URL found,
/// checked and resolved, and TLS certificate arguments validated. What it refuses fails the workflow.
async fn prepare(
    method: Method,
    by_id: bool,
    args: &JsObject,
    url: Option<&JsValue>,
    ctx: &ComponentRunContext<'_>,
) -> Result<ApiRequest, String> {
    // Get By ID has no body: its step sends none.
    let body = if by_id {
        None
    } else {
        read_json_text(args.get("request-body"))?
    };
    let headers = read_headers(args.get("request-headers"))?;
    let url = match url {
        Some(JsValue::String(text)) if !text.is_empty() => check_url(text)?,
        Some(other) if js::is_truthy(other) => return Err("URL is not type of string".into()),
        _ => return Err("URL not found".into()),
    };
    let target = WebhookTarget {
        label: "Webhook URL",
        policy: ctx.ssrf_policy,
        dns_lookup: ctx.dns_lookup.as_ref(),
    };
    let addresses = target.addresses_of(&url).await?;
    ctx.ssrf_policy
        .validate_url_and_ips(url.as_str(), &addresses)
        .map_err(|err| err.to_string())?;
    // Strictly boolean `true` enables self-signed bypass (`getHttpStepCertificateSettings`).
    let allow_self_signed_certificates =
        args.get(ALLOW_SELF_SIGNED_CERTIFICATES_ARG) == Some(&JsValue::Bool(true));
    let ca_certificate = if allow_self_signed_certificates {
        None
    } else {
        args.get(CA_CERTIFICATE_ARG)
            .and_then(JsValue::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    };
    if let Some(ref pem) = ca_certificate {
        if let Some(refusal) = ca_certificate_pem_refusal(pem) {
            return Err(refusal.to_string());
        }
    }
    let body = body.filter(js::is_truthy);
    let message = build_message(&url, body.as_ref(), &headers);
    Ok(ApiRequest {
        method,
        url,
        addresses,
        message,
        allow_self_signed_certificates,
        ca_certificate,
    })
}

/// `JSONFunctions.parse` of an argument that is text with something in it;
/// any other value as it is.
fn read_json_text(value: Option<&JsValue>) -> Result<Option<JsValue>, String> {
    match value {
        Some(JsValue::String(text)) if !text.is_empty() => parse_tolerant(text).map(Some),
        other => Ok(other.cloned()),
    }
}

/// The step's headers as `sanitizeArgs` flattens them: an object, each value
/// as text (an object or list as JSON), a null value left out.
fn read_headers(value: Option<&JsValue>) -> Result<Vec<(String, String)>, String> {
    match read_json_text(value)? {
        Some(JsValue::Object(headers)) => Ok(headers
            .iter()
            .filter(|(_, value)| !value.is_null())
            .map(|(name, value)| (name, header_text(value)))
            .collect()),
        Some(other) if js::is_truthy(&other) => Err(HEADERS_NOT_AN_OBJECT.to_string()),
        _ => Ok(Vec::new()),
    }
}

fn header_text(value: &JsValue) -> String {
    match value {
        JsValue::Object(_) | JsValue::Array(_) => js::json_stringify(value),
        other => js::value_to_string(other),
    }
}

/// The URL the check reads and the request goes to: as written when it
/// starts with a scheme (which must be http or https), else as https
/// (`getUrlToCheck`, then `validateWebhookTarget`'s own checks).
pub(crate) fn check_url(text: &str) -> Result<Url, String> {
    let checked = match scheme_of(text) {
        Some(scheme)
            if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") =>
        {
            return Err(NOT_HTTP.to_string());
        }
        Some(_) => text.to_string(),
        None => format!("https://{}", js::js_trim(text)),
    };
    Url::parse(&checked).map_err(|err| match err {
        url::ParseError::EmptyHost => NO_HOST.to_string(),
        _ => NOT_A_URL.to_string(),
    })
}

/// The scheme of a URL that starts with one: `/^\s*[a-z][a-z0-9+.-]*:\//i`.
fn scheme_of(text: &str) -> Option<&str> {
    let text = text.trim_start_matches(js::is_js_whitespace);
    let (scheme, rest) = text.split_once(':')?;
    let mut chars = scheme.chars();
    let starts_with_letter = chars.next().is_some_and(|c| c.is_ascii_alphabetic());
    let rest_of_scheme =
        chars.all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '.' || c == '-');
    (starts_with_letter && rest_of_scheme && rest.starts_with('/')).then_some(scheme)
}

/// The headers and body as Node's `API` and axios send them, or why they
/// cannot be: a form that is no form or too large a one, a body axios cannot
/// send, a header name that is not one - in the order Node finds them.
fn build_message(
    url: &Url,
    body: Option<&JsValue>,
    step_headers: &[(String, String)],
) -> Result<(HeaderMap, Option<Bytes>), Failed> {
    let mut merged = merge_headers(step_headers);
    let body = match body {
        Some(body) => Some(encode_body(url, body, step_headers, &mut merged)?),
        None => None,
    };
    let headers = header_map(&merged)?;
    Ok((headers, body.map(Bytes::from)))
}

/// The request's headers: Node's defaults, then the step's, a name
/// replacing the value of any before it whatever its case; a blank name is
/// left out. Values are cleaned as axios cleans them.
fn merge_headers(step_headers: &[(String, String)]) -> Vec<(String, String)> {
    let mut merged = vec![
        ("Accept".to_string(), DEFAULT_ACCEPT.to_string()),
        ("Content-Type".to_string(), DEFAULT_CONTENT_TYPE.to_string()),
    ];
    for (name, value) in step_headers {
        let name = js::js_trim(name);
        if name.is_empty() {
            continue;
        }
        set_header(&mut merged, name, clean_header_value(value));
    }
    if !merged
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("user-agent"))
    {
        merged.push(("User-Agent".to_string(), DEFAULT_USER_AGENT.to_string()));
    }
    merged
}

/// Gives a header its value, in place of the one it has, whatever the case of its name.
fn set_header(merged: &mut Vec<(String, String)>, name: &str, value: String) {
    match merged
        .iter_mut()
        .find(|(known, _)| known.eq_ignore_ascii_case(name))
    {
        Some(known) => known.1 = value,
        None => merged.push((name.to_string(), value)),
    }
}

/// axios's `sanitizeHeaderValue`, then its byte-string pass: control
/// characters out, spaces and tabs trimmed, then all but Latin-1 out and
/// trimmed again.
fn clean_header_value(value: &str) -> String {
    let value: String = value
        .chars()
        .filter(|c| !matches!(c, '\u{0}'..='\u{8}' | '\u{a}'..='\u{1f}' | '\u{7f}'))
        .collect();
    let value: String = trim_space_or_tab(&value)
        .chars()
        .filter(|c| matches!(c, '\t' | ' '..='~' | '\u{80}'..='\u{ff}'))
        .collect();
    trim_space_or_tab(&value).to_string()
}

fn trim_space_or_tab(text: &str) -> &str {
    text.trim_matches(|c| c == ' ' || c == '\t')
}

/// The value of a merged header, whatever the case of its name.
fn header_value<'a>(merged: &'a [(String, String)], name: &str) -> &'a str {
    merged
        .iter()
        .find(|(known, _)| known.eq_ignore_ascii_case(name))
        .map_or("", |(_, value)| value.as_str())
}

/// The body as Node sends it. A step whose own `Content-Type` is exactly
/// the form type sends `new URLSearchParams(body)`; any other is written by
/// axios's `transformRequest` for the request's content type, to which a
/// multipart form adds its boundary.
fn encode_body(
    url: &Url,
    body: &JsValue,
    step_headers: &[(String, String)],
    merged: &mut Vec<(String, String)>,
) -> Result<String, Failed> {
    let names_a_form = step_headers
        .iter()
        .any(|(name, value)| name == "Content-Type" && value == FORM_CONTENT_TYPE);
    if names_a_form {
        return search_params(body);
    }
    let content_type = header_value(merged, "content-type");
    // axios knows this one only as it is written here.
    let is_json = content_type.contains("application/json");
    let content_type = content_type.to_ascii_lowercase();
    match body {
        JsValue::Object(_) | JsValue::Array(_) if content_type.contains(FORM_CONTENT_TYPE) => {
            Ok(url_encoded_form(body)?)
        }
        JsValue::Object(_) | JsValue::Array(_) if content_type.contains(MULTIPART_CONTENT_TYPE) => {
            let form = multipart_form(body)?;
            set_header(merged, "Content-Type", form.content_type);
            Ok(form.body)
        }
        JsValue::Object(_) | JsValue::Array(_) => Ok(js::json_stringify(body)),
        JsValue::String(text) if is_json => Ok(stringify_safely(text)),
        JsValue::String(text) => Ok(text.clone()),
        _ if is_json => Ok(js::json_stringify(body)),
        _ => Err(request_failed(url, NOT_SENDABLE).into()),
    }
}

/// axios's `stringifySafely`: text that is JSON as it is, trimmed; other
/// text as a JSON string.
fn stringify_safely(text: &str) -> String {
    match js_json::parse(text) {
        Some(_) => js::js_trim(text).to_string(),
        None => js_json::stringify(&text.into()),
    }
}

/// `new URLSearchParams(body).toString()`: an object's values as text, a
/// list of `[name, value]` pairs, or anything else read as a query string.
fn search_params(body: &JsValue) -> Result<String, Failed> {
    let mut form = UrlEncodedForm::default();
    match body {
        JsValue::Object(fields) => {
            for (name, value) in fields.iter() {
                form.add(&name, &js::value_to_string(value))?;
            }
        }
        JsValue::Array(items) => {
            for item in items {
                let Some([name, value]) = item.as_array() else {
                    return Err(NOT_A_TUPLE.to_string().into());
                };
                form.add(&js::value_to_string(name), &js::value_to_string(value))?;
            }
        }
        other => {
            let text = js::value_to_string(other);
            let query = text.strip_prefix('?').unwrap_or(&text);
            for (name, value) in form_urlencoded::parse(query.as_bytes()) {
                form.add(&name, &value)?;
            }
        }
    }
    Ok(form.into_text())
}

/// The merged headers as sent; a name that is not an HTTP token fails the
/// request as Node's HTTP client does.
fn header_map(merged: &[(String, String)]) -> Result<HeaderMap, String> {
    let mut headers = HeaderMap::new();
    for (name, value) in merged {
        let header_name = HeaderName::from_bytes(name.as_bytes())
            .map_err(|_| format!("Header name must be a valid HTTP token [\"{name}\"]"))?;
        // Every character left is Latin-1, sent as its one byte.
        let bytes: Vec<u8> = value
            .chars()
            .filter_map(|c| u8::try_from(u32::from(c)).ok())
            .collect();
        // What is left after cleaning is always a valid value.
        headers.extend(HeaderValue::from_bytes(&bytes).map(|value| (header_name, value)));
    }
    Ok(headers)
}

/// `readStepRetrySettings`.
#[derive(Debug)]
struct RetrySettings {
    max_retries: u32,
    initial_delay_ms: u64,
}

fn read_retry_settings(args: &JsObject) -> RetrySettings {
    let retries = retry_setting(args.get("retry-count")).unwrap_or(0.0);
    let max_retries = if retries.is_finite() {
        retries.floor().clamp(0.0, MAX_RETRY_COUNT) as u32
    } else {
        0
    };
    let delay = retry_setting(args.get("retry-delay-ms")).unwrap_or(DEFAULT_RETRY_DELAY_MS as f64);
    let initial_delay_ms = if delay.is_finite() && delay >= 0.0 {
        delay.floor().min(MAX_RETRY_DELAY_MS as f64) as u64
    } else {
        DEFAULT_RETRY_DELAY_MS
    };
    RetrySettings {
        max_retries,
        initial_delay_ms,
    }
}

/// A retry setting as Node reads one: a number, or text that is not blank.
fn retry_setting(value: Option<&JsValue>) -> Option<f64> {
    match value {
        Some(JsValue::Number(number)) => Some(*number),
        Some(JsValue::String(text)) if !js::js_trim(text).is_empty() => {
            Some(js::string_to_number(text))
        }
        _ => None,
    }
}

/// `executeWithStepRetry`: an answer of 408, 429 or 5xx, or a request that
/// failed, is tried again while retries remain, each wait twice the last,
/// unless the workflow's time would run out first.
async fn send_with_retries(
    request: &ApiRequest,
    retry: &RetrySettings,
    ctx: &mut ComponentRunContext<'_>,
    started: Instant,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let operation = format!("HTTP {} request", request.method);
    let mut attempt = 0;
    loop {
        let sent = send_once(request, ctx, remaining_ms(ctx, started)).await;
        let worth_retrying = match &sent {
            Ok(answer) => is_retryable_status(answer.status.as_u16()),
            Err(failed) => failed.may_go_through_later,
        };
        if !worth_retrying || attempt >= retry.max_retries {
            return outcome(sent.map_err(|failed| failed.why), ctx.memory).await;
        }
        attempt += 1;
        let delay_ms = retry
            .initial_delay_ms
            .saturating_mul(1 << (attempt - 1))
            .min(MAX_RETRY_DELAY_MS);
        let (failed, reason) = match &sent {
            Ok(answer) => (
                format!("{operation} returned HTTP {}", answer.status.as_u16()),
                String::new(),
            ),
            Err(failed) => (format!("{operation} failed"), format!(" ({})", failed.why)),
        };
        let remaining = remaining_ms(ctx, started);
        if remaining <= delay_ms {
            ctx.logs.push(format!(
                "{failed}, skipping retry {attempt}/{} because remaining workflow execution time ({remaining}ms) is too short.",
                retry.max_retries
            ));
            return outcome(sent.map_err(|failed| failed.why), ctx.memory).await;
        }
        ctx.logs.push(format!(
            "{failed}{reason}. Retrying ({attempt}/{}) in {delay_ms}ms.",
            retry.max_retries
        ));
        tokio::time::sleep(Duration::from_millis(delay_ms))
            .outside()
            .await;
    }
}

/// `isRetryableHttpStatus`.
fn is_retryable_status(status: u16) -> bool {
    status == 408 || status == 429 || status >= 500
}

/// What is left of the workflow's time now.
fn remaining_ms(ctx: &ComponentRunContext<'_>, started: Instant) -> u64 {
    let spent = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    ctx.remaining_workflow_ms.saturating_sub(spent)
}

/// Why a request brought no answer that the step can read.
#[derive(Clone)]
struct Failed {
    why: String,
    /// Whether the same request may go through a little later.
    may_go_through_later: bool,
}

impl From<String> for Failed {
    fn from(why: String) -> Self {
        Self {
            why,
            may_go_through_later: true,
        }
    }
}

impl From<FormTooLarge> for Failed {
    fn from(_: FormTooLarge) -> Self {
        Self {
            why: format!("The form that the request body makes is larger than {MAX_FORM_MB}\u{a0}MB, so nothing was sent. Shorten the body, or the names in it: each field of the form has the names of all that it is in."),
            may_go_through_later: false,
        }
    }
}

/// One attempt, to the approved addresses only, no redirect followed, at
/// most 10 MB of the answer read.
async fn send_once(
    request: &ApiRequest,
    ctx: &ComponentRunContext<'_>,
    remaining_ms: u64,
) -> Result<BoundedResponse, Failed> {
    let (headers, body) = request.message.clone()?;
    let config = RetryConfig {
        max_attempts: 1,
        base_delay: Duration::ZERO,
        max_delay: Duration::ZERO,
        request_timeout: Duration::from_millis(remaining_ms.max(1)),
        max_response_bytes: API_COMPONENT_MAX_RESPONSE_BYTES,
    };
    let mut tls_options = TlsOptions::default();
    let certificate_check = if request.allow_self_signed_certificates {
        StepCertificateCheck::Skipped
    } else if let Some(ca) = &request.ca_certificate {
        tls_options.ca_pems = Some(vec![ca.clone()]);
        StepCertificateCheck::ByItsCa(None)
    } else {
        StepCertificateCheck::AsEveryRequest
    };
    let asked_at = tokio::time::Instant::now();
    let sent = PinnedRequest {
        method: request.method.clone(),
        url: request.url.as_str(),
        resolved_ips: request.addresses.clone(),
        headers,
        body,
        certificate_check: certificate_check.into(),
        tls_options,
    }
    .send(ctx.ssrf_policy, &config)
    .await;
    sent.map_err(|error| {
        let step = StepRequest {
            url: &request.url,
            time_limit: config.request_timeout,
            certificate_check,
        };
        Failed {
            why: match step.failure(&error, asked_at.elapsed()) {
                StepFailure::Told(words) => words,
                StepFailure::Reason(words) => request_failed(&request.url, &words),
            },
            // Values that take too much memory: the server would only send them again.
            may_go_through_later: !matches!(error, PinnedRequestError::TooManyValues { .. }),
        }
    })
}

/// What a request to `url` that got no answer says (`API.getErrorResponse`).
fn request_failed(url: &Url, why: &str) -> String {
    let server = url.origin().ascii_serialization();
    format!("Request failed to {server}. {why}")
}

/// The step's return values and port: `getReturnValues` of an answer, or the
/// reason the request failed.
async fn outcome(
    sent: Result<BoundedResponse, String>,
    memory: &RunMemory,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let failed =
        |error: String| ComponentRunOutcome::ok("error", JsObject::from([("error", error.into())]));
    let answer = match sent {
        Ok(answer) => answer,
        Err(error) => return Ok(failed(error)),
    };
    let status = answer.status.as_u16();
    let read = memory.make(ANSWER_VALUES_MB, |room| read_answer(&answer.body, room));
    let Ok(body) = read.await? else {
        let error = format!(
            "The values of the answer take more than {ANSWER_VALUES_MB}\u{a0}MB of memory, so it was not read."
        );
        return Ok(failed(error));
    };
    let returned = |body: JsValue, error: JsValue| {
        let headers = header_texts(&answer.headers).map(|(name, value)| (name, value.into()));
        JsObject::from([
            ("response-status", JsValue::Number(status.into())),
            ("response-body", body),
            ("response-headers", headers.collect::<JsObject>().into()),
            ("error", error),
        ])
    };
    if answer.status.is_success() {
        let returned = returned(body, JsValue::Null);
        return Ok(ComponentRunOutcome::ok("success", returned));
    }
    let said = refusal_message(&body);
    let error = if said.is_empty() {
        format!("The request was refused with status {status}. The server it was sent to did not say why. Check the step's URL, headers and body, then run the workflow again.")
    } else {
        said
    };
    Ok(ComponentRunOutcome::ok(
        "error",
        returned(body, error.into()),
    ))
}

/// The answer's body as `HTTPResponse` reads it. axios reads the text, a
/// byte order mark taken off, as JSON when it is JSON; then text becomes
/// `{"data": text}`, and so does a number or a boolean, which Node drops; a
/// list (or a page of one) its items, an object itself, and null `{}`.
///
/// # Errors
/// When its values take more memory than there is `room`.
pub(crate) fn read_answer(bytes: &[u8], room: &TextRoom) -> Result<JsValue, TextTooLong> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.strip_prefix('\u{feff}').unwrap_or(&text);
    room.take_value_of(text)?;
    let list = |items: &[JsValue]| JsValue::Array(items.iter().map(deserialize_item).collect());
    Ok(match js_json::parse(text).unwrap_or_else(|| text.into()) {
        JsValue::Array(items) => list(&items),
        JsValue::Object(object) => match list_items(&object) {
            Some(items) => list(items),
            None => deserialize_object(&object, false).into(),
        },
        JsValue::Null => JsObject::new().into(),
        value => JsObject::from([("data", value)]).into(),
    })
}

/// The items of a page of a list (`isListEnvelope`): a list under `data`,
/// with `count`, `skip` and `limit` beside it.
fn list_items(object: &JsObject) -> Option<&[JsValue]> {
    let items = object.get("data")?.as_array()?;
    ["count", "skip", "limit"]
        .iter()
        .all(|key| object.contains_key(key))
        .then_some(items)
}

/// An item of a list: an object is read as an answer that is one, anything
/// else is handed on as it is.
fn deserialize_item(item: &JsValue) -> JsValue {
    match item {
        JsValue::Object(object) => deserialize_object(object, false).into(),
        other => deserialize_value(other),
    }
}

/// `deserializeObject`: every field copied but `__proto__`, which is kept
/// only inside a value, and only when it is text, a number or a boolean.
fn deserialize_object(object: &JsObject, nested: bool) -> JsObject {
    object
        .iter()
        .filter(|(key, value)| {
            key.as_str() != "__proto__"
                || (nested
                    && matches!(
                        value,
                        JsValue::String(_) | JsValue::Number(_) | JsValue::Bool(_)
                    ))
        })
        .map(|(key, value)| (key, deserialize_value(value)))
        .collect()
}

/// `deserializeAnyValue` inside an object.
fn deserialize_value(value: &JsValue) -> JsValue {
    match value {
        JsValue::Array(items) => JsValue::Array(items.iter().map(deserialize_value).collect()),
        JsValue::Object(object) => deserialize_object(object, true).into(),
        other => other.clone(),
    }
}

/// `HTTPErrorResponse.message`: the first of the answer's `data`, `message`
/// and `error` that says something.
pub(crate) fn refusal_message(body: &JsValue) -> String {
    let Some(object) = body.as_object() else {
        return String::new();
    };
    // An answer that is one number or boolean ([`read_answer`]) gives no reason.
    if let (1, Some(JsValue::Number(_) | JsValue::Bool(_))) = (object.len(), object.get("data")) {
        return String::new();
    }
    ["data", "message", "error"]
        .iter()
        .map(|key| coerce_to_message(object.get(key)))
        .find(|message| !message.is_empty())
        .unwrap_or_default()
}

/// `coerceToMessage`: text as it is; an object's or list's own `message`
/// or `error` when that is text, else the whole as JSON; anything else as
/// `String()` writes it.
fn coerce_to_message(value: Option<&JsValue>) -> String {
    match value {
        None | Some(JsValue::Null) => String::new(),
        Some(JsValue::String(text)) => text.clone(),
        Some(value @ (JsValue::Object(_) | JsValue::Array(_))) => {
            nested_message(value).unwrap_or_else(|| js::json_stringify(value))
        }
        Some(other) => js::value_to_string(other),
    }
}

/// `value.message ?? value.error`, when it is text with something in it.
fn nested_message(value: &JsValue) -> Option<String> {
    let nested = value
        .get("message")
        .filter(|message| !message.is_null())
        .or_else(|| value.get("error"))?;
    nested
        .as_str()
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    //! The answers are Node's: each case was run through Node's own API
    //! steps (`Components/API/*.ts`) against a server answering the same way.

    use super::*;
    use crate::test_step_context::{StaticDns, StepHarness, TEST_HOST};
    use axum::body::Body;
    use axum::extract::{Path, Query, State};
    use axum::response::Response;
    use axum::routing::any;
    use axum::Router;
    use http::{StatusCode, Uri};
    use ou_http_kit::testing::run_again;
    use ou_http_kit::{AllowlistEntry, WEBHOOK_PRIVATE_NETWORK_HINT};
    use parking_lot::Mutex;
    use rcgen::{BasicConstraints, CertificateParams, CertifiedIssuer, DnType, IsCa, KeyPair};
    use rustls::pki_types::PrivateKeyDer;
    use serde_json::{json, Map, Value};
    use std::collections::BTreeMap;
    use std::future::IntoFuture;
    use std::net::{Ipv4Addr, Ipv6Addr};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio_rustls::TlsAcceptor;
    use url::Host;

    const NOT_RESOLVED: &str = "Webhook URL hostname could not be resolved via DNS.";
    const NOT_REACHED: &str = "Webhook URL could not be reached.";

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// How often each `/flaky/{key}` has been asked for.
    type Tries = Arc<Mutex<BTreeMap<String, u32>>>;

    fn latin1(bytes: &[u8]) -> String {
        bytes.iter().copied().map(char::from).collect()
    }

    fn answer(status: StatusCode, content_type: Option<&str>, body: impl Into<Body>) -> Response {
        let mut response = Response::new(body.into());
        *response.status_mut() = status;
        if let Some(value) = content_type.and_then(|kind| HeaderValue::from_str(kind).ok()) {
            response
                .headers_mut()
                .insert(http::header::CONTENT_TYPE, value);
        }
        response
    }

    fn status_of(query: &BTreeMap<String, String>) -> StatusCode {
        query
            .get("status")
            .and_then(|status| status.parse().ok())
            .and_then(|status| StatusCode::from_u16(status).ok())
            .unwrap_or(StatusCode::OK)
    }

    /// `/echo`: the request as the server got it.
    async fn echo(method: Method, uri: Uri, headers: HeaderMap, body: Bytes) -> Response {
        let headers: Map<String, Value> = headers
            .iter()
            .filter(|(name, _)| {
                !["host", "content-length", "accept-encoding"].contains(&name.as_str())
            })
            .map(|(name, value)| (name.to_string(), Value::String(latin1(value.as_bytes()))))
            .collect();
        let echoed = json!({
            "method": method.as_str(),
            "headers": headers,
            "body": String::from_utf8_lossy(&body),
            "query": uri.query().unwrap_or_default(),
        });
        answer(StatusCode::OK, Some("application/json"), echoed.to_string())
    }

    /// `/reply?status=&type=&body=&multi`: the answer the query asks for.
    async fn reply(Query(query): Query<BTreeMap<String, String>>) -> Response {
        let body = query.get("body").cloned().unwrap_or_default();
        let mut response = answer(
            status_of(&query),
            query.get("type").map(String::as_str),
            body,
        );
        if query.contains_key("multi") {
            let headers = response.headers_mut();
            for (name, value) in [
                ("set-cookie", "a=1"),
                ("set-cookie", "b=2"),
                ("x-many", "p"),
                ("x-many", "q"),
                ("location", "/first"),
                ("location", "/second"),
                ("cookie", "c=1"),
                ("cookie", "d=2"),
            ] {
                headers.append(name, HeaderValue::from_static(value));
            }
            let latin1 = HeaderValue::from_bytes(b"caf\xe9");
            headers.extend(latin1.map(|value| (HeaderName::from_static("x-latin1"), value)));
        }
        response
    }

    /// `/flaky/{key}?fail=&status=`: busy for the first `fail` asks.
    async fn flaky(
        State(tries): State<Tries>,
        Path(key): Path<String>,
        Query(query): Query<BTreeMap<String, String>>,
    ) -> Response {
        let fail: u32 = query.get("fail").and_then(|n| n.parse().ok()).unwrap_or(1);
        let tried = {
            let mut tries = tries.lock();
            let tried = tries.entry(key).or_insert(0);
            *tried += 1;
            *tried
        };
        if tried <= fail {
            return answer(
                status_of(&query),
                Some("application/json"),
                r#"{"message":"busy"}"#,
            );
        }
        let body = json!({ "tries": tried }).to_string();
        answer(StatusCode::OK, Some("application/json"), body)
    }

    /// `/big`: one byte more than a step reads.
    async fn big() -> Response {
        let body = "x".repeat(API_COMPONENT_MAX_RESPONSE_BYTES + 1);
        answer(StatusCode::OK, Some("text/plain"), body)
    }

    /// `/records`: less than a step reads, of values that take more memory than they may.
    async fn records() -> Response {
        let body = format!("[{}]", vec![r#"{"a":1}"#; 500_000].join(","));
        answer(StatusCode::OK, Some("application/json"), body)
    }

    /// A local server, reached as `TEST_HOST`; its address.
    async fn serve() -> std::io::Result<String> {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        let app = Router::new()
            .route("/echo", any(echo))
            .route("/reply", any(reply))
            .route("/flaky/{key}", any(flaky))
            .route("/big", any(big))
            .route("/records", any(records))
            .with_state(Tries::default());
        tokio::spawn(axum::serve(listener, app).into_future());
        Ok(format!("http://{TEST_HOST}:{port}"))
    }

    /// `/reply` answering with `status`, `content_type` and `body`.
    fn reply_url(base: &str, status: u16, content_type: &str, body: &str) -> String {
        let query = form_urlencoded::Serializer::new(String::new())
            .append_pair("status", &status.to_string())
            .append_pair("type", content_type)
            .append_pair("body", body)
            .finish();
        format!("{base}/reply?{query}")
    }

    async fn run(
        harness: &mut StepHarness,
        component_id: &str,
        args: Value,
    ) -> Result<ComponentRunOutcome, WorkflowError> {
        let args: Map<String, Value> = args.as_object().cloned().unwrap_or_default();
        run_api_step(component_id, &args.into(), &mut harness.context()).await
    }

    /// The port and return values, without the headers every answer has.
    fn seen(outcome: ComponentRunOutcome) -> (String, Value) {
        let mut values = Value::from(outcome.return_values);
        if let Some(headers) = values
            .get_mut("response-headers")
            .and_then(Value::as_object_mut)
        {
            headers.retain(|name, _| name != "date" && name != "content-length");
        }
        (outcome.execute_port, values)
    }

    fn refused(status: u16) -> String {
        format!("The request was refused with status {status}. The server it was sent to did not say why. Check the step's URL, headers and body, then run the workflow again.")
    }

    #[tokio::test]
    async fn answers_are_read_as_nodes_http_response_reads_them() -> TestResult {
        let base = serve().await?;
        let json_type = "application/json";
        let text_type = "text/plain";
        let cases: Vec<(u16, &str, &str, &str, Value, Value)> = vec![
            (
                200,
                json_type,
                r#"{"ok":42}"#,
                "success",
                json!({ "ok": 42 }),
                Value::Null,
            ),
            (
                200,
                json_type,
                r#"[1,{"a":"b"}]"#,
                "success",
                json!([1, { "a": "b" }]),
                Value::Null,
            ),
            (
                200,
                json_type,
                r#"{"data":[{"a":1}],"count":1,"skip":0,"limit":10}"#,
                "success",
                json!([{ "a": 1 }]),
                Value::Null,
            ),
            (
                200,
                json_type,
                r#"{"data":[1,{"a":1}],"count":1,"skip":0,"limit":10,"extra":true}"#,
                "success",
                json!([1, { "a": 1 }]),
                Value::Null,
            ),
            (
                200,
                json_type,
                r#"{"data":"x","count":1,"skip":0,"limit":10}"#,
                "success",
                json!({ "data": "x", "count": 1, "skip": 0, "limit": 10 }),
                Value::Null,
            ),
            (
                200,
                json_type,
                r#"{"data":[],"count":1,"skip":0}"#,
                "success",
                json!({ "data": [], "count": 1, "skip": 0 }),
                Value::Null,
            ),
            (
                200,
                text_type,
                "hello",
                "success",
                json!({ "data": "hello" }),
                Value::Null,
            ),
            (204, "", "", "success", json!({ "data": "" }), Value::Null),
            (
                200,
                text_type,
                "42",
                "success",
                json!({ "data": 42 }),
                Value::Null,
            ),
            (
                200,
                json_type,
                "\"hi\"",
                "success",
                json!({ "data": "hi" }),
                Value::Null,
            ),
            (200, json_type, "null", "success", json!({}), Value::Null),
            (
                200,
                json_type,
                "true",
                "success",
                json!({ "data": true }),
                Value::Null,
            ),
            (
                200,
                json_type,
                "42",
                "success",
                json!({ "data": 42 }),
                Value::Null,
            ),
            (
                500,
                json_type,
                "false",
                "error",
                json!({ "data": false }),
                json!("The request was refused with status 500. The server it was sent to did not say why. Check the step's URL, headers and body, then run the workflow again."),
            ),
            (
                200,
                json_type,
                "\u{feff}{\"a\":1}",
                "success",
                json!({ "a": 1 }),
                Value::Null,
            ),
            (
                200,
                json_type,
                r#"{"a":"#,
                "success",
                json!({ "data": "{\"a\":" }),
                Value::Null,
            ),
            (
                201,
                json_type,
                r#"{"id":"x"}"#,
                "success",
                json!({ "id": "x" }),
                Value::Null,
            ),
            (
                200,
                json_type,
                r#"[1, "ab", null, [1,2], {"__proto__": 5, "a": {"__proto__": 6, "b": {"__proto__": {"z":1}}}}, true, "é"]"#,
                "success",
                json!([1, "ab", null, [1, 2], { "a": { "__proto__": 6, "b": {} } }, true, "é"]),
                Value::Null,
            ),
            (
                200,
                json_type,
                r#"{"__proto__": 1, "x": {"__proto__": 2, "y": {"__proto__": {"z":1}}, "arr": [1, [2, "s"], {"__proto__": 3}]}}"#,
                "success",
                json!({ "x": { "__proto__": 2, "y": {}, "arr": [1, [2, "s"], { "__proto__": 3 }] } }),
                Value::Null,
            ),
            (
                302,
                text_type,
                "moved",
                "error",
                json!({ "data": "moved" }),
                json!("moved"),
            ),
            (
                404,
                json_type,
                r#"{"message":"No such item"}"#,
                "error",
                json!({ "message": "No such item" }),
                json!("No such item"),
            ),
            (
                500,
                text_type,
                "oops",
                "error",
                json!({ "data": "oops" }),
                json!("oops"),
            ),
            (
                400,
                json_type,
                r#"{"error":{"message":"bad field"}}"#,
                "error",
                json!({ "error": { "message": "bad field" } }),
                json!("bad field"),
            ),
            (
                422,
                json_type,
                r#"{"data":{"x":1}}"#,
                "error",
                json!({ "data": { "x": 1 } }),
                json!("{\"x\":1}"),
            ),
            (
                503,
                "",
                "",
                "error",
                json!({ "data": "" }),
                json!(refused(503)),
            ),
            (
                400,
                json_type,
                r#"{"message":5}"#,
                "error",
                json!({ "message": 5 }),
                json!("5"),
            ),
            (
                400,
                json_type,
                "[1,2]",
                "error",
                json!([1, 2]),
                json!(refused(400)),
            ),
            (
                400,
                json_type,
                r#"{"data":"","message":"m"}"#,
                "error",
                json!({ "data": "", "message": "m" }),
                json!("m"),
            ),
            (
                400,
                json_type,
                r#"{"data":0,"message":"m"}"#,
                "error",
                json!({ "data": 0, "message": "m" }),
                json!("0"),
            ),
            (
                400,
                json_type,
                r#"{"data":false,"message":"m"}"#,
                "error",
                json!({ "data": false, "message": "m" }),
                json!("false"),
            ),
            (
                400,
                json_type,
                r#"{"data":null,"error":"e"}"#,
                "error",
                json!({ "data": null, "error": "e" }),
                json!("e"),
            ),
            (
                400,
                json_type,
                r#"{"message":{"error":"inner"}}"#,
                "error",
                json!({ "message": { "error": "inner" } }),
                json!("inner"),
            ),
            (
                400,
                json_type,
                r#"{"message":{"other":1}}"#,
                "error",
                json!({ "message": { "other": 1 } }),
                json!("{\"other\":1}"),
            ),
            (
                400,
                json_type,
                r#"{"error":[1,2]}"#,
                "error",
                json!({ "error": [1, 2] }),
                json!("[1,2]"),
            ),
            (
                400,
                json_type,
                r#"{"message":true}"#,
                "error",
                json!({ "message": true }),
                json!("true"),
            ),
            (
                400,
                json_type,
                r#"{"message":{"message":""}}"#,
                "error",
                json!({ "message": { "message": "" } }),
                json!("{\"message\":\"\"}"),
            ),
            (
                400,
                json_type,
                "\"just text\"",
                "error",
                json!({ "data": "just text" }),
                json!("just text"),
            ),
        ];
        let mut harness = StepHarness::new();
        let mut actual = Vec::new();
        let mut expected = Vec::new();
        for (status, content_type, body, port, response_body, error) in cases {
            let url = reply_url(&base, status, content_type, body);
            let (seen_port, values) =
                seen(run(&mut harness, "api-get", json!({ "url": url })).await?);
            actual.push((
                body,
                seen_port,
                values["response-status"].clone(),
                values["response-body"].clone(),
                values["error"].clone(),
            ));
            expected.push((body, port.to_string(), json!(status), response_body, error));
        }
        assert_eq!(actual, expected);
        assert!(harness.logs.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn a_repeated_answer_header_is_joined_as_nodes_http_client_joins_it() -> TestResult {
        let base = serve().await?;
        let mut harness = StepHarness::new();
        let url = format!("{base}/reply?multi");
        let (port, values) = seen(run(&mut harness, "api-get", json!({ "url": url })).await?);
        assert_eq!(port, "success");
        assert_eq!(
            values["response-headers"],
            json!({
                "set-cookie": "a=1, b=2",
                "x-many": "p, q",
                "location": "/first",
                "cookie": "c=1; d=2",
                "x-latin1": "caf\u{e9}",
            })
        );
        Ok(())
    }

    /// `args` with `url` added.
    fn with_url(args: Value, url: &str) -> Value {
        let mut args = args.as_object().cloned().unwrap_or_default();
        args.insert("url".to_string(), json!(url));
        Value::Object(args)
    }

    /// The request's headers: Node's defaults with `changes` over them.
    fn sent_headers(changes: Value) -> Value {
        let mut headers = Map::new();
        headers.insert("accept".to_string(), json!("application/json"));
        headers.insert("content-type".to_string(), json!(DEFAULT_CONTENT_TYPE));
        headers.insert("user-agent".to_string(), json!(DEFAULT_USER_AGENT));
        headers.extend(changes.as_object().cloned().unwrap_or_default());
        Value::Object(headers)
    }

    #[tokio::test]
    async fn requests_are_sent_as_nodes_api_and_axios_send_them() -> TestResult {
        let base = serve().await?;
        let form = json!({ "Content-Type": FORM_CONTENT_TYPE });
        let lower_form = json!({ "content-type": FORM_CONTENT_TYPE });
        let as_form = json!({ "content-type": FORM_CONTENT_TYPE });
        let cases: Vec<(&str, Value, &str, Value, &str)> = vec![
            ("api-get", json!({}), "GET", sent_headers(json!({})), ""),
            (
                "api-get",
                json!({
                    "request-body": { "q": 1 },
                    "request-headers": { "X-One": 1, "x-two": true, "x-obj": { "a": 1 }, "x-null": null, "x-str": "s" }
                }),
                "GET",
                sent_headers(json!({ "x-one": "1", "x-two": "true", "x-obj": "{\"a\":1}", "x-str": "s" })),
                "{\"q\":1}",
            ),
            (
                "api-post",
                json!({ "request-body": "{\"a\":[1,2]}", "request-headers": "{\"Content-Type\":\"text/plain\"}" }),
                "POST",
                sent_headers(json!({ "content-type": "text/plain" })),
                "{\"a\":[1,2]}",
            ),
            (
                "api-post",
                json!({ "request-body": "{ a: 'b', }", "request-headers": "{ 'X-One': 'one', // the first\n }" }),
                "POST",
                sent_headers(json!({ "x-one": "one" })),
                "{\"a\":\"b\"}",
            ),
            ("api-put", json!({ "request-body": [1, 2] }), "PUT", sent_headers(json!({})), "[1,2]"),
            ("api-patch", json!({ "request-body": "" }), "PATCH", sent_headers(json!({})), ""),
            ("api-delete", json!({ "request-body": { "gone": true } }), "DELETE", sent_headers(json!({})), "{\"gone\":true}"),
            ("api-post", json!({ "request-headers": "" }), "POST", sent_headers(json!({})), ""),
            ("api-post", json!({ "request-headers": "0" }), "POST", sent_headers(json!({})), ""),
            ("api-post", json!({ "request-body": "\"hello\"" }), "POST", sent_headers(json!({})), "\"hello\""),
            ("api-post", json!({ "request-body": 5 }), "POST", sent_headers(json!({})), "5"),
            ("api-post", json!({ "request-body": true }), "POST", sent_headers(json!({})), "true"),
            ("api-post", json!({ "request-body": false }), "POST", sent_headers(json!({})), ""),
            ("api-post", json!({ "request-body": 0 }), "POST", sent_headers(json!({})), ""),
            ("api-post", json!({ "request-body": "0" }), "POST", sent_headers(json!({})), ""),
            ("api-post", json!({ "request-body": "null" }), "POST", sent_headers(json!({})), ""),
            ("api-post", json!({ "request-body": "  [1, 2]  " }), "POST", sent_headers(json!({})), "[1,2]"),
            ("api-post", json!({ "request-body": "[]" }), "POST", sent_headers(json!({})), "[]"),
            ("api-post", json!({ "request-body": "\"{\\\"a\\\": 1}\"" }), "POST", sent_headers(json!({})), "{\"a\": 1}"),
            ("api-post", json!({ "request-body": { "emoji": "😀é" } }), "POST", sent_headers(json!({})), "{\"emoji\":\"😀é\"}"),
            (
                "api-post",
                json!({ "request-body": { "a": 1 }, "request-headers": { "Content-Type": "text/plain" } }),
                "POST",
                sent_headers(json!({ "content-type": "text/plain" })),
                "{\"a\":1}",
            ),
            (
                "api-post",
                json!({ "request-body": "\"plain words\"", "request-headers": { "Content-Type": "text/plain; charset=utf-8" } }),
                "POST",
                sent_headers(json!({ "content-type": "text/plain; charset=utf-8" })),
                "plain words",
            ),
            (
                "api-post",
                json!({ "request-body": "\"not json\"", "request-headers": { "Content-Type": "application/vnd.api+json" } }),
                "POST",
                sent_headers(json!({ "content-type": "application/vnd.api+json" })),
                "not json",
            ),
            (
                "api-post",
                json!({ "request-body": "\"not json\"", "request-headers": { "Content-Type": "APPLICATION/JSON" } }),
                "POST",
                sent_headers(json!({ "content-type": "APPLICATION/JSON" })),
                "not json",
            ),
            (
                "api-post",
                json!({ "request-body": { "a": "b c", "n": 1, "arr": [1, 2], "o": { "x": 1 }, "u": null }, "request-headers": form }),
                "POST",
                sent_headers(as_form.clone()),
                "a=b+c&arr=1%2C2&n=1&o=%5Bobject+Object%5D&u=null",
            ),
            (
                "api-post",
                json!({ "request-body": [["a", "b c"], ["d", "e"]], "request-headers": form }),
                "POST",
                sent_headers(as_form.clone()),
                "a=b+c&d=e",
            ),
            (
                "api-post",
                json!({ "request-body": "\"?a b=c&d=é\"", "request-headers": form }),
                "POST",
                sent_headers(as_form.clone()),
                "a+b=c&d=%C3%A9",
            ),
            ("api-post", json!({ "request-body": 5, "request-headers": form }), "POST", sent_headers(as_form.clone()), "5="),
            ("api-post", json!({ "request-body": true, "request-headers": form }), "POST", sent_headers(as_form.clone()), "true="),
            (
                "api-post",
                json!({
                    "request-body": { "k~*'()!": "v~*'()!-._ +&=é😀", "arr": [1, null, [2, 3], { "z": 1 }], "t": true, "f": false, "n": 1.5e21 },
                    "request-headers": form
                }),
                "POST",
                sent_headers(as_form.clone()),
                "arr=1%2C%2C2%2C3%2C%5Bobject+Object%5D&f=false&k%7E*%27%28%29%21=v%7E*%27%28%29%21-._+%2B%26%3D%C3%A9%F0%9F%98%80&n=1.5e%2B21&t=true",
            ),
            (
                "api-post",
                json!({ "request-body": { "a": "b c", "n": 1, "arr": [1, 2], "o": { "x": 1 }, "u": null }, "request-headers": lower_form }),
                "POST",
                sent_headers(as_form.clone()),
                "a=b+c&arr%5B%5D=1&arr%5B%5D=2&n=1&o%5Bx%5D=1",
            ),
            (
                "api-post",
                json!({
                    "request-body": { "o": { "a": { "b": [1, { "c": 2 }], "n": null } }, "meta{}": { "x": [1] }, "list[]": [1, { "q": 1 }], "deep": [[1, 2], [3]], " sp ": { " in ": 1 }, "top[]": 7 },
                    "request-headers": lower_form
                }),
                "POST",
                sent_headers(as_form.clone()),
                "+sp+%5Bin%5D=1&deep%5B0%5D%5B0%5D=1&deep%5B0%5D%5B1%5D=2&deep%5B1%5D%5B0%5D=3&list%5B%5D=1&list%5B%5D=%5Bobject+Object%5D&meta%7B%7D=%7B%22x%22%3A%5B1%5D%7D&o%5Ba%5D%5Bb%5D%5B0%5D=1&o%5Ba%5D%5Bb%5D%5B1%5D%5Bc%5D=2&top%5B%5D=7",
            ),
            (
                "api-post",
                json!({ "request-body": [1, { "a": 2 }, [3, 4], null], "request-headers": lower_form }),
                "POST",
                sent_headers(as_form.clone()),
                "0=1&1%5Ba%5D=2&2%5B%5D=3&2%5B%5D=4",
            ),
            ("api-post", json!({ "request-body": "\"a b\"", "request-headers": lower_form }), "POST", sent_headers(as_form.clone()), "a b"),
            (
                "api-post",
                json!({ "request-body": { "a": 1 }, "request-headers": { "Content-Type": "application/x-www-form-urlencoded; charset=utf-8" } }),
                "POST",
                sent_headers(json!({ "content-type": "application/x-www-form-urlencoded; charset=utf-8" })),
                "a=1",
            ),
            (
                "api-post",
                json!({ "request-body": { "a": 1 }, "request-headers": { "Content-Type": " application/x-www-form-urlencoded " } }),
                "POST",
                sent_headers(as_form.clone()),
                "a=1",
            ),
            (
                "api-post",
                json!({ "request-headers": { "accept": "text/html", "CONTENT-TYPE": "text/csv", "User-Agent": "wf/1" } }),
                "POST",
                sent_headers(json!({ "accept": "text/html", "content-type": "text/csv", "user-agent": "wf/1" })),
                "",
            ),
            (
                "api-post",
                json!({ "request-headers": { "": "x", "  ": "y", " x-pad ": "v", "x-bad": "a\nb" } }),
                "POST",
                sent_headers(json!({ "x-pad": "v", "x-bad": "ab" })),
                "",
            ),
            (
                "api-post",
                json!({ "request-headers": { "x-ctl": "\u{1}a\u{7f}b\tc\u{0}", "x-sp": "  \t v \t ", "x-uni": "é€😀ü", "x-false": false } }),
                "POST",
                sent_headers(json!({ "x-ctl": "ab\tc", "x-sp": "v", "x-uni": "éü", "x-false": "false" })),
                "",
            ),
            (
                "api-get",
                json!({ "request-headers": { "x-num": 1.5e21, "x-neg": 0, "x-arr": [1, "a"], "x-empty": "" } }),
                "GET",
                sent_headers(json!({ "x-num": "1.5e+21", "x-neg": "0", "x-arr": "[1,\"a\"]", "x-empty": "" })),
                "",
            ),
        ];
        let mut harness = StepHarness::new();
        let mut actual = Vec::new();
        let mut expected = Vec::new();
        for (index, (component_id, args, method, headers, body)) in cases.into_iter().enumerate() {
            let args = with_url(args, &format!("{base}/echo"));
            let (port, values) = seen(run(&mut harness, component_id, args).await?);
            actual.push((index, port, values["response-body"].clone()));
            let echoed = json!({ "method": method, "headers": headers, "body": body, "query": "" });
            expected.push((index, "success".to_string(), echoed));
        }
        assert_eq!(actual, expected);

        // The query goes as written, a space in it encoded; a fragment stays here.
        let url = format!("{base}/echo?x=1&y=two&q=a b#frag");
        let (_, values) = seen(run(&mut harness, "api-get", json!({ "url": url })).await?);
        assert_eq!(values["response-body"]["query"], json!("x=1&y=two&q=a%20b"));

        // An address written as one is dialled as it is, when the policy allows it.
        let port = base.rsplit(':').next().unwrap_or_default();
        harness.policy.allowlist =
            vec![AllowlistEntry::Ipv4Cidr(u32::from(Ipv4Addr::LOCALHOST), 32)];
        let url = format!("http://127.0.0.1:{port}/echo");
        let (port, values) = seen(run(&mut harness, "api-delete", json!({ "url": url })).await?);
        assert_eq!(
            (port.as_str(), &values["response-body"]["method"]),
            ("success", &json!("DELETE"))
        );
        Ok(())
    }

    #[tokio::test]
    async fn what_is_wrong_before_sending_fails_the_workflow() -> TestResult {
        let base = serve().await?;
        let echo = format!("{base}/echo");
        let cases: Vec<(Value, &str)> = vec![
            (
                json!({ "url": echo, "request-body": "not json" }),
                "expected ident at line 1 column 2",
            ),
            (
                json!({ "url": "", "request-body": "{" }),
                "EOF while parsing an object at line 1 column 1",
            ),
            (
                json!({ "url": echo, "request-headers": "not json" }),
                "expected ident at line 1 column 2",
            ),
            (
                json!({ "url": echo, "request-headers": [1] }),
                HEADERS_NOT_AN_OBJECT,
            ),
            (
                json!({ "url": echo, "request-headers": true }),
                HEADERS_NOT_AN_OBJECT,
            ),
            (
                json!({ "url": echo, "request-headers": "5" }),
                HEADERS_NOT_AN_OBJECT,
            ),
            (json!({}), "URL not found"),
            (json!({ "url": "" }), "URL not found"),
            (json!({ "url": false }), "URL not found"),
            (json!({ "url": 5 }), "URL is not type of string"),
            (json!({ "url": ["http://x"] }), "URL is not type of string"),
            (json!({ "url": "ftp://wf-api.test/x" }), NOT_HTTP),
            (json!({ "url": "  file:///etc/passwd" }), NOT_HTTP),
            (json!({ "url": "a+b.c-d://wf-api.test/x" }), NOT_HTTP),
            (json!({ "url": "http://" }), NO_HOST),
            (json!({ "url": "http://exa mple.com/" }), NOT_A_URL),
            (
                json!({ "url": "http://127.0.0.1:1/x" }),
                "Webhook URL points to a private, loopback, or link-local address and is not allowed.",
            ),
            (
                json!({ "url": "http://[::1]/x" }),
                "Webhook URL points to a private, loopback, or link-local address and is not allowed.",
            ),
            (
                json!({ "url": "http://localhost/x" }),
                "Webhook URL points to a private, loopback, or link-local address and is not allowed.",
            ),
            (
                json!({ "url": "http://10.0.0.1/x" }),
                "Webhook URL points to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.",
            ),
            (
                json!({ "url": "http://192.168.1.5:8080/x" }),
                "Webhook URL points to a private network address and is not allowed. Self-hosted instances can allow this by setting ALLOW_PRIVATE_NETWORK_WEBHOOKS or PRIVATE_NETWORK_WEBHOOK_ALLOWLIST.",
            ),
            (
                json!({ "url": "http://elsewhere.test/x" }),
                "Webhook URL resolves to a private, loopback, or link-local address and is not allowed.",
            ),
        ];
        let mut harness = StepHarness::new();
        let mut actual = Vec::new();
        let mut expected = Vec::new();
        for (args, error) in cases {
            let ran = run(&mut harness, "api-post", args.clone()).await;
            actual.push((args.clone(), ran.map(seen).map_err(|err| err.to_string())));
            expected.push((args, Err(error.to_string())));
        }
        assert_eq!(actual, expected);

        // A name that does not resolve, or resolves to nothing.
        let url = json!({ "url": echo });
        harness.dns = Arc::new(StaticDns(None));
        let unresolved = run(&mut harness, "api-get", url.clone())
            .await
            .map_err(|err| err.to_string());
        harness.dns = Arc::new(StaticDns(Some(Vec::new())));
        let empty = run(&mut harness, "api-get", url.clone())
            .await
            .map_err(|err| err.to_string());
        harness.policy.opaque_errors = true;
        let opaque = run(&mut harness, "api-get", url)
            .await
            .map_err(|err| err.to_string());
        assert_eq!(
            (unresolved.map(seen), empty.map(seen), opaque.map(seen)),
            (
                Err(NOT_RESOLVED.to_string()),
                Err(NOT_RESOLVED.to_string()),
                Err(NOT_REACHED.to_string())
            )
        );

        // A hostname resolving to an RFC-1918 private IP says so with the webhook hint,
        // or collapses to NOT_REACHED when opaque_errors is enabled.
        let mut private_harness = StepHarness::new();
        private_harness.dns = Arc::new(StaticDns(Some(vec![IpAddr::from([10, 0, 0, 42])])));
        let resolved_private = run(
            &mut private_harness,
            "api-get",
            json!({ "url": "https://internal.service.test/health" }),
        )
        .await
        .map(seen)
        .map_err(|err| err.to_string());
        assert_eq!(
            resolved_private,
            Err(format!(
                "Webhook URL resolves to a private network address and is not allowed.{WEBHOOK_PRIVATE_NETWORK_HINT}"
            ))
        );
        private_harness.policy.opaque_errors = true;
        let opaque_private = run(
            &mut private_harness,
            "api-get",
            json!({ "url": "https://internal.service.test/health" }),
        )
        .await
        .map(seen)
        .map_err(|err| err.to_string());
        assert_eq!(opaque_private, Err(NOT_REACHED.to_string()));
        assert!(harness.logs.is_empty());
        Ok(())
    }

    #[test]
    fn urls_without_a_scheme_are_read_as_https() {
        let cases = [
            (
                "wf-api.test:8080/x?q=a b",
                Ok("https://wf-api.test:8080/x?q=a%20b".to_string()),
            ),
            ("  8.8.8.8/json  ", Ok("https://8.8.8.8/json".to_string())),
            (
                "HTTP://Example.COM/X",
                Ok("http://example.com/X".to_string()),
            ),
            (
                "https://[2001:db8::1]:8443/",
                Ok("https://[2001:db8::1]:8443/".to_string()),
            ),
        ];
        let actual: Vec<_> = cases
            .iter()
            .map(|(text, _)| check_url(text).map(String::from))
            .collect();
        let expected: Vec<_> = cases.iter().map(|(_, url)| url.clone()).collect();
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn get_by_id_puts_the_id_where_the_url_says() -> TestResult {
        let base = serve().await?;
        let with_id = format!(" {base}/echo?a={{id}}&b={{id}} ");
        let without_id = format!("{base}/echo");
        let placed = [
            (
                json!({ "url": with_id, "id": " id-42 ", "request-body": "{" }),
                "a=id-42&b=id-42",
            ),
            (json!({ "url": with_id, "id": 42 }), "a=42&b=42"),
            (json!({ "url": with_id, "id": -1 }), "a=-1&b=-1"),
        ];
        let mut harness = StepHarness::new();
        for (args, query) in placed {
            let (port, values) = seen(run(&mut harness, "api-get-by-id", args).await?);
            assert_eq!(
                (port.as_str(), &values["response-body"]),
                (
                    "success",
                    &json!({ "method": "GET", "headers": sent_headers(json!({})), "body": "", "query": query })
                )
            );
        }
        let not_placed = [
            (json!({ "url": without_id, "id": "id-42" }), "URL has no {id} for the ID to go in, so nothing was read. Put {id} where the ID belongs, such as https://example.com/items/{id}."),
            (json!({ "url": "", "id": "x" }), "URL is empty, so nothing was read."),
            (json!({ "url": 5, "id": "x" }), "URL is empty, so nothing was read."),
            (json!({ "url": with_id }), "ID is empty, so nothing was read."),
            (json!({ "url": with_id, "id": "  " }), "ID is empty, so nothing was read."),
            (json!({ "url": with_id, "id": true }), "ID is empty, so nothing was read."),
            (json!({ "url": with_id, "id": "a/b" }), "ID is not a plain ID - only letters, digits, dashes and underscores - so nothing was read."),
            (json!({ "url": with_id, "id": 1.5 }), "ID is not a plain ID - only letters, digits, dashes and underscores - so nothing was read."),
            (json!({ "url": with_id, "id": "x".repeat(201) }), "ID is longer than 200 characters, so it is not an ID and nothing was read."),
        ];
        let mut actual = Vec::new();
        let mut expected = Vec::new();
        for (args, error) in not_placed {
            let outcome = run(&mut harness, "api-get-by-id", args).await?;
            actual.push((
                outcome.execute_port,
                Value::from(outcome.return_values),
                outcome.execute_port_reason,
            ));
            expected.push((
                "error".to_string(),
                json!({ "error": error }),
                Some(error.to_string()),
            ));
        }
        assert_eq!(actual, expected);
        let logged: Vec<_> = expected
            .iter()
            .map(|(_, values, _)| values["error"].clone())
            .collect();
        assert_eq!(
            harness
                .logs
                .iter()
                .map(|line| json!(line))
                .collect::<Vec<_>>(),
            logged
        );
        Ok(())
    }

    #[test]
    fn retry_settings_are_read_as_node_reads_them() {
        let cases = [
            (json!({}), (0, 1_000)),
            (json!({ "retry-count": 2, "retry-delay-ms": 10 }), (2, 10)),
            (json!({ "retry-count": "2", "retry-delay-ms": "5" }), (2, 5)),
            (
                json!({ "retry-count": 9.7, "retry-delay-ms": -1 }),
                (5, 1_000),
            ),
            (
                json!({ "retry-count": "x", "retry-delay-ms": "y" }),
                (0, 1_000),
            ),
            (
                json!({ "retry-count": " 1 ", "retry-delay-ms": "40000" }),
                (1, 30_000),
            ),
            (
                json!({ "retry-count": true, "retry-delay-ms": null }),
                (0, 1_000),
            ),
            (json!({ "retry-count": -3, "retry-delay-ms": 2.9 }), (0, 2)),
            (
                json!({ "retry-count": "", "retry-delay-ms": "  " }),
                (0, 1_000),
            ),
            (
                json!({ "retry-count": "0x2", "retry-delay-ms": "1e3" }),
                (2, 1_000),
            ),
        ];
        let actual: Vec<_> = cases
            .iter()
            .map(|(args, _)| {
                let args = JsValue::from(args);
                let settings = read_retry_settings(args.as_object().unwrap_or(&JsObject::new()));
                (settings.max_retries, settings.initial_delay_ms)
            })
            .collect();
        let expected: Vec<_> = cases.iter().map(|(_, settings)| *settings).collect();
        assert_eq!(actual, expected);
    }

    #[tokio::test]
    async fn busy_answers_are_tried_again_as_node_tries_them() -> TestResult {
        let base = serve().await?;
        let cases = [
            (
                json!({ "url": format!("{base}/flaky/a?fail=2&status=503"), "retry-count": 2, "retry-delay-ms": 10 }),
                ("success", 200, json!({ "tries": 3 })),
                vec![
                    "HTTP GET request returned HTTP 503. Retrying (1/2) in 10ms.",
                    "HTTP GET request returned HTTP 503. Retrying (2/2) in 20ms.",
                ],
            ),
            (
                json!({ "url": format!("{base}/flaky/b?fail=3&status=503"), "retry-count": "2", "retry-delay-ms": "5" }),
                ("error", 503, json!({ "message": "busy" })),
                vec![
                    "HTTP GET request returned HTTP 503. Retrying (1/2) in 5ms.",
                    "HTTP GET request returned HTTP 503. Retrying (2/2) in 10ms.",
                ],
            ),
            (
                json!({ "url": format!("{base}/flaky/c?fail=1&status=404"), "retry-count": 3, "retry-delay-ms": 1 }),
                ("error", 404, json!({ "message": "busy" })),
                vec![],
            ),
            (
                json!({ "url": format!("{base}/flaky/d?fail=1&status=500"), "retry-count": 1, "retry-delay-ms": 0 }),
                ("success", 200, json!({ "tries": 2 })),
                vec!["HTTP GET request returned HTTP 500. Retrying (1/1) in 0ms."],
            ),
            (
                json!({ "url": format!("{base}/flaky/e?fail=1&status=408"), "retry-count": 1, "retry-delay-ms": 1 }),
                ("success", 200, json!({ "tries": 2 })),
                vec!["HTTP GET request returned HTTP 408. Retrying (1/1) in 1ms."],
            ),
            (
                json!({ "url": format!("{base}/flaky/f?fail=5&status=502"), "retry-count": "x", "retry-delay-ms": "y" }),
                ("error", 502, json!({ "message": "busy" })),
                vec![],
            ),
        ];
        let mut actual = Vec::new();
        let mut expected = Vec::new();
        for (args, (port, status, body), logs) in cases {
            let mut harness = StepHarness::new();
            let (seen_port, values) = seen(run(&mut harness, "api-get", args).await?);
            actual.push((
                seen_port,
                values["response-status"].clone(),
                values["response-body"].clone(),
                harness.logs.to_vec(),
            ));
            expected.push((
                port.to_string(),
                json!(status),
                body,
                logs.iter().map(|line| line.to_string()).collect::<Vec<_>>(),
            ));
        }
        assert_eq!(actual, expected);

        // A retry the workflow's time cannot wait for is not made. Ten seconds
        // are ample for the request itself, however loaded the machine, and
        // too few for the longest wait the step takes before a retry.
        let mut harness = StepHarness::new();
        harness.remaining_ms = 10_000;
        let args = json!({ "url": format!("{base}/flaky/g?fail=1&status=429"), "retry-count": 1, "retry-delay-ms": MAX_RETRY_DELAY_MS });
        let (port, values) = seen(run(&mut harness, "api-get", args).await?);
        assert_eq!((port.as_str(), &values["error"]), ("error", &json!("busy")));
        assert_eq!(harness.logs.len(), 1);
        let line = harness.logs.first().map(String::as_str).unwrap_or_default();
        assert!(line.starts_with("HTTP GET request returned HTTP 429, skipping retry 1/1 because remaining workflow execution time ("), "{line}");
        assert!(line.ends_with("ms) is too short."), "{line}");
        Ok(())
    }

    #[tokio::test]
    async fn a_multipart_form_has_a_part_for_each_field() -> TestResult {
        let base = serve().await?;
        let post = |body: String, content_type: &str| {
            let args = json!({
                "url": format!("{base}/echo"),
                "request-body": body,
                "request-headers": { "content-type": content_type },
            });
            async move {
                let (port, values) = seen(run(&mut StepHarness::new(), "api-post", args).await?);
                assert_eq!(port, "success", "{values}");
                let sent = &values["response-body"];
                let content_type = sent["headers"]["content-type"].as_str();
                let body = sent["body"].as_str();
                Ok::<_, Box<dyn std::error::Error>>((
                    content_type.unwrap_or_default().to_string(),
                    body.unwrap_or_default().to_string(),
                ))
            }
        };

        let fields =
            r#"{"name":"Zoë","to":["a","b"],"o":{"x":1,"y":[true,{"z":null}]},"none":null}"#;
        for content_type in ["multipart/form-data", "Multipart/Form-Data; charset=utf-8"] {
            let (sent_type, body) = post(fields.to_string(), content_type).await?;
            let boundary = sent_type
                .strip_prefix("multipart/form-data; boundary=")
                .ok_or(sent_type.clone())?;
            let line = format!("--{boundary}\r\nContent-Disposition: form-data; name=");
            let parts: Vec<&str> = body.split(line.as_str()).collect();
            assert_eq!(
                parts,
                [
                    "",
                    "\"name\"\r\n\r\nZoë\r\n",
                    "\"to[]\"\r\n\r\na\r\n",
                    "\"to[]\"\r\n\r\nb\r\n",
                    "\"o[x]\"\r\n\r\n1\r\n",
                    &format!("\"o[y][0]\"\r\n\r\ntrue\r\n--{boundary}--\r\n"),
                ]
            );
        }

        // A form that the step has as text goes out as it is.
        let written = "--x\r\nContent-Disposition: form-data; name=\"a\"\r\n\r\n1\r\n--x--\r\n";
        let named = "multipart/form-data; boundary=x";
        let sent = post(json!(written).to_string(), named).await?;
        assert_eq!(sent, (named.to_string(), written.to_string()));
        Ok(())
    }

    #[tokio::test]
    async fn a_form_that_is_too_large_is_not_sent() -> TestResult {
        let url = format!("{}/echo", serve().await?);
        let error = "The form that the request body makes is larger than 10\u{a0}MB, so nothing was sent. Shorten the body, or the names in it: each field of the form has the names of all that it is in.";
        // The name of each of these fields is a long one.
        let long_name = json!({ "k".repeat(100_000): vec![1; 200] });
        let long_value = json!({ "a": "x".repeat(11 << 20) });
        for (body, header, content_type) in [
            (&long_name, "content-type", FORM_CONTENT_TYPE),
            (&long_name, "content-type", MULTIPART_CONTENT_TYPE),
            (&long_value, "Content-Type", FORM_CONTENT_TYPE),
        ] {
            let args = json!({
                "url": url,
                "request-body": body,
                "request-headers": { header: content_type },
                "retry-count": 2,
            });
            let mut harness = StepHarness::new();
            let taken = seen(run(&mut harness, "api-post", args).await?);
            let expected = ("error".to_string(), json!({ "error": error }));
            assert_eq!(taken, expected, "{header}: {content_type}");
            // It is as large the next time.
            assert!(harness.logs.to_vec().is_empty());
        }
        Ok(())
    }

    #[tokio::test]
    async fn a_request_that_cannot_be_sent_takes_the_error_port() -> TestResult {
        let base = serve().await?;
        let echo = format!("{base}/echo");
        let not_sendable = format!("Request failed to {base}. {NOT_SENDABLE}");
        let bad_name = "Header name must be a valid HTTP token [\"bad header\"]";
        let cases = [
            (
                json!({ "request-body": [1, 2], "request-headers": { "Content-Type": FORM_CONTENT_TYPE } }),
                NOT_A_TUPLE.to_string(),
                vec![],
            ),
            (
                json!({ "request-body": 5, "request-headers": { "Content-Type": "text/plain" } }),
                not_sendable.clone(),
                vec![],
            ),
            (
                json!({ "request-body": 5, "request-headers": { "content-type": FORM_CONTENT_TYPE } }),
                not_sendable.clone(),
                vec![],
            ),
            (
                json!({ "request-body": true, "request-headers": { "bad header": "1", "Content-Type": "text/plain" } }),
                not_sendable,
                vec![],
            ),
            (
                json!({ "request-body": 5, "request-headers": { "bad header": "1" } }),
                bad_name.to_string(),
                vec![],
            ),
            (
                json!({ "request-headers": { "bad header": "1" }, "retry-count": 2, "retry-delay-ms": 3 }),
                bad_name.to_string(),
                vec![
                    format!("HTTP POST request failed ({bad_name}). Retrying (1/2) in 3ms."),
                    format!("HTTP POST request failed ({bad_name}). Retrying (2/2) in 6ms."),
                ],
            ),
        ];
        let mut actual = Vec::new();
        let mut expected = Vec::new();
        for (args, error, logs) in cases {
            let mut harness = StepHarness::new();
            let (port, values) = seen(run(&mut harness, "api-post", with_url(args, &echo)).await?);
            actual.push((port, values, harness.logs.to_vec()));
            expected.push(("error".to_string(), json!({ "error": error }), logs));
        }
        assert_eq!(actual, expected);

        // An answer larger than the step reads is not read.
        let too_large = "The answer was larger than 10\u{a0}MB, so it was not read.";
        let mut harness = StepHarness::new();
        let args = json!({ "url": format!("{base}/big"), "retry-count": 1, "retry-delay-ms": 2 });
        let (port, values) = seen(run(&mut harness, "api-get", args).await?);
        assert_eq!(
            (port.as_str(), values),
            ("error", json!({ "error": too_large }))
        );
        assert_eq!(
            harness.logs,
            vec![format!(
                "HTTP GET request failed ({too_large}). Retrying (1/1) in 2ms."
            )]
        );
        // Nor one whose values take too much memory, which the server would only send again.
        let mut harness = StepHarness::new();
        let args =
            json!({ "url": format!("{base}/records"), "retry-count": 1, "retry-delay-ms": 2 });
        let (port, values) = seen(run(&mut harness, "api-get", args).await?);
        let too_many =
            "The values of the answer take more than 256\u{a0}MB of memory, so it was not read.";
        assert_eq!(
            (port.as_str(), values, harness.logs.to_vec()),
            ("error", json!({ "error": too_many }), vec![])
        );

        // A server that is not there: the request fails, and with too little
        // time left it is not tried again.
        let closed = TcpListener::bind("127.0.0.1:0").await?.local_addr()?.port();
        let mut harness = StepHarness::new();
        harness.remaining_ms = 10;
        let args = json!({ "url": format!("http://{TEST_HOST}:{closed}/closed"), "retry-count": 1, "retry-delay-ms": 50 });
        let (port, values) = seen(run(&mut harness, "api-get", args).await?);
        let error = values["error"].as_str().unwrap_or_default();
        assert_eq!(port, "error");
        assert_eq!(
            error,
            format!("Request failed to http://{TEST_HOST}:{closed}. connect ECONNREFUSED 127.0.0.1:{closed}")
        );
        let line = harness.logs.first().map(String::as_str).unwrap_or_default();
        assert!(line.starts_with("HTTP GET request failed, skipping retry 1/1 because remaining workflow execution time ("), "{line}");
        Ok(())
    }

    /// The run's log and the steps after it read why a call failed: never its URL, which can hold
    /// a secret.
    #[tokio::test]
    async fn a_call_that_gets_no_answer_says_why_without_its_url() -> TestResult {
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{TEST_HOST}:{}", listener.local_addr()?.port());
        // It hangs up on the first call, and leaves the next waiting.
        tokio::spawn(async move {
            if let Ok((mut socket, _)) = listener.accept().await {
                let _ = socket.read(&mut [0; 4096]).await;
            }
            let _waiting = listener.accept().await;
            std::future::pending::<()>().await;
        });
        for (remaining_ms, why) in [(10_000, "socket hang up"), (300, "timeout of ")] {
            let mut harness = StepHarness::new();
            harness.remaining_ms = remaining_ms;
            let url = format!("{base}/hooks/it's-a-token?key=it's-a-token");
            let args = json!({ "url": url, "retry-count": 1, "retry-delay-ms": 60_000 });
            let (port, values) = seen(run(&mut harness, "api-get", args).await?);
            assert_eq!(port, "error");
            let error = values["error"].as_str().unwrap_or_default();
            assert!(
                error.starts_with(&format!("Request failed to {base}. {why}")),
                "{error}"
            );
            let told = format!("{values} {:?}", harness.logs);
            assert!(!told.contains("a-token"), "{told}");
        }
        Ok(())
    }

    #[test]
    fn an_answer_whose_values_take_too_much_memory_is_not_read() -> TestResult {
        let read = |answer: &str| {
            let room = TextRoom::of_megabytes(ANSWER_VALUES_MB);
            read_answer(answer.as_bytes(), &room)
        };
        let records = format!("[{}]", vec![r#"{"a":1}"#; 500_000].join(","));
        assert!(read(&records).is_err());
        // A long text in a list is one value.
        let text = json!(["x".repeat(3 << 20)]);
        let page = json!({ "data": text, "count": 1, "skip": 0, "limit": 1 });
        for answer in [text.to_string(), page.to_string()] {
            let found = Value::from(read(&answer)?);
            assert!(found == text, "{}", &answer[..20]);
        }
        Ok(())
    }

    #[test]
    fn an_ipv6_literal_is_its_own_address() -> TestResult {
        let url = check_url("http://[::1]:8080/x")?;
        assert_eq!(url.host(), Some(Host::Ipv6(Ipv6Addr::LOCALHOST)));
        Ok(())
    }

    fn ca_cert_params(name: &str) -> Result<CertificateParams, rcgen::Error> {
        let mut params = CertificateParams::new(Vec::<String>::new())?;
        params.distinguished_name.push(DnType::CommonName, name);
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        Ok(params)
    }

    async fn serve_https_with_private_ca(
    ) -> Result<(String, String, String), Box<dyn std::error::Error>> {
        let root_key = KeyPair::generate()?;
        let root_ca = CertifiedIssuer::self_signed(ca_cert_params("Test Private CA")?, root_key)?;
        let other_ca =
            CertifiedIssuer::self_signed(ca_cert_params("Unrelated CA")?, KeyPair::generate()?)?;

        let leaf_key = KeyPair::generate()?;
        let leaf_cert =
            CertificateParams::new(vec![TEST_HOST.to_string()])?.signed_by(&leaf_key, &root_ca)?;

        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let tls_config = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()?
            .with_no_client_auth()
            .with_single_cert(
                vec![leaf_cert.der().clone()],
                PrivateKeyDer::try_from(leaf_key.serialize_der())?,
            )?;
        let acceptor = TlsAcceptor::from(Arc::new(tls_config));

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let port = listener.local_addr()?.port();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    break;
                };
                let acceptor = acceptor.clone();
                tokio::spawn(async move {
                    let Ok(mut tls_stream) = acceptor.accept(stream).await else {
                        return;
                    };
                    let mut buf = [0u8; 4096];
                    let _ = tls_stream.read(&mut buf).await;
                    let body = r#"{"tls":"ok"}"#;
                    let response = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = tls_stream.write_all(response.as_bytes()).await;
                    let _ = tls_stream.shutdown().await;
                });
            }
        });

        Ok((
            format!("https://{TEST_HOST}:{port}/tls-check"),
            root_ca.pem(),
            other_ca.pem(),
        ))
    }

    /// With `NODE_TLS_REJECT_UNAUTHORIZED=0` a step takes any certificate, also one that names a
    /// CA of its own (#17957).
    #[tokio::test]
    async fn where_no_certificate_is_checked_a_step_reaches_any_server() -> TestResult {
        const SETTING: &str = "NODE_TLS_REJECT_UNAUTHORIZED";
        if std::env::var_os(SETTING).is_none() {
            let test = "api_step::tests::where_no_certificate_is_checked_a_step_reaches_any_server";
            run_again(test, &[(SETTING, "0".into())], &[])
                .await
                .map_err(|error| error.to_string())?;
            return Ok(());
        }
        let (url, _, other_ca_pem) = serve_https_with_private_ca().await?;
        for args in [
            json!({ "url": url }),
            json!({ "url": url, "ca-certificate": other_ca_pem }),
        ] {
            let (port, values) = seen(run(&mut StepHarness::new(), "api-get", args).await?);
            assert_eq!(port, "success", "{values}");
            assert_eq!(values["response-body"], json!({ "tls": "ok" }));
        }
        Ok(())
    }

    #[tokio::test]
    async fn api_step_honors_ca_certificate_and_allow_self_signed_certificates() -> TestResult {
        let (url, ca_pem, other_ca_pem) = serve_https_with_private_ca().await?;

        // 1. Default TLS check rejects a private-CA certificate.
        let mut harness = StepHarness::new();
        let (port, values) = seen(run(&mut harness, "api-get", json!({ "url": url })).await?);
        assert_eq!(port, "error");
        assert_eq!(values["error"], json!("The server's certificate is self-signed, or signed by a CA OneUptime does not trust, so the request was not sent. Under the step's More fields, paste that CA's certificate in CA certificate, or turn on Allow self-signed certificates."));

        // 2. Supplying the server's custom CA PEM succeeds.
        let mut harness = StepHarness::new();
        let (port, values) = seen(
            run(
                &mut harness,
                "api-get",
                json!({ "url": url, "ca-certificate": ca_pem }),
            )
            .await?,
        );
        assert_eq!(port, "success", "{values}");
        assert_eq!(values["response-status"], json!(200));
        assert_eq!(values["response-body"], json!({ "tls": "ok" }));

        // 3. Supplying an unrelated CA PEM fails TLS verification.
        let mut harness = StepHarness::new();
        let (port, values) = seen(
            run(
                &mut harness,
                "api-post",
                json!({ "url": url, "ca-certificate": other_ca_pem, "request-body": { "k": 1 } }),
            )
            .await?,
        );
        assert_eq!(port, "error");
        assert_eq!(values["error"], json!("The server's certificate is not signed by the step's CA certificate, so the request was not sent. Under the step's More fields, paste the certificate of the CA that signed it, or the server's own certificate when it is self-signed."));

        // 4. Strict boolean `allow-self-signed-certificates: true` bypasses verification.
        let mut harness = StepHarness::new();
        let (port, values) = seen(
            run(
                &mut harness,
                "api-get",
                json!({ "url": url, "allow-self-signed-certificates": true }),
            )
            .await?,
        );
        assert_eq!(port, "success", "{values}");
        assert_eq!(values["response-status"], json!(200));
        assert_eq!(values["response-body"], json!({ "tls": "ok" }));

        // 5. Non-boolean string `"true"` does NOT disable certificate verification.
        let mut harness = StepHarness::new();
        let (port, _) = seen(
            run(
                &mut harness,
                "api-get",
                json!({ "url": url, "allow-self-signed-certificates": "true" }),
            )
            .await?,
        );
        assert_eq!(port, "error");

        // 6. Private keys, malformed PEM, and oversized CA certificates are refused with BadData
        // before sending (matching Node's `API/Utils.ts` `options.onError(new BadDataException(...))`).
        let key_pem = KeyPair::generate()?.serialize_pem();
        let oversized = format!(
            "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----",
            "A".repeat(CA_CERTIFICATE_MAX_UTF16_LEN + 10)
        );
        for (bad_ca, needle) in [
            (key_pem, "private key"),
            ("not a pem certificate".to_string(), "pem"),
            (oversized, "longer than 64 kb"),
        ] {
            let mut harness = StepHarness::new();
            let outcome = run(
                &mut harness,
                "api-get",
                json!({ "url": url, "ca-certificate": bad_ca, "retry-count": 2, "retry-delay-ms": 1 }),
            )
            .await;
            let Err(WorkflowError::BadData(err)) = outcome else {
                return Err(
                    format!("expected BadData refusal for '{needle}', got {outcome:?}").into(),
                );
            };
            assert!(
                err.to_ascii_lowercase().contains(needle),
                "expected '{needle}' in '{err}'"
            );
            assert!(
                !harness.logs.iter().any(|l| l.contains("Retrying")),
                "invalid CA should refuse without retrying: {:?}",
                harness.logs
            );
        }

        // 7. ApiRequest Debug redacts query params, header values, and request bodies.
        let mut hdrs = HeaderMap::new();
        hdrs.insert("authorization", "Bearer super-secret-tok".parse()?);
        let req_ok = ApiRequest {
            method: Method::POST,
            url: Url::parse("https://api.example.com/v1/items?api_key=secret-query-123")?,
            addresses: vec![],
            message: Ok((hdrs, Some(Bytes::from_static(b"secret-body-456")))),
            allow_self_signed_certificates: false,
            ca_certificate: Some("pem".to_string()),
        };
        let dbg_ok = format!("{req_ok:?}");
        assert!(dbg_ok.contains("[REDACTED]"), "{dbg_ok}");
        assert!(!dbg_ok.contains("secret-query-123"), "{dbg_ok}");
        assert!(!dbg_ok.contains("super-secret-tok"), "{dbg_ok}");
        assert!(!dbg_ok.contains("secret-body-456"), "{dbg_ok}");

        let req_err = ApiRequest {
            method: Method::GET,
            url: Url::parse("https://api.example.com/v1/items")?,
            addresses: vec![],
            message: Err(Failed::from("bad header".to_string())),
            allow_self_signed_certificates: true,
            ca_certificate: None,
        };
        assert!(format!("{req_err:?}").contains("bad header"));

        Ok(())
    }
}
