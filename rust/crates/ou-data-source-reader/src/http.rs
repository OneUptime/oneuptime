//! One request to a data source and its answer: tried again where the answer says that it may pass,
//! and told in one sentence, without its credentials, where it failed (Node's
//! `DataSource/HttpRetry.ts` and `DataSource/HttpFailure.ts` at `9d77202ce4e`).

use chrono::{DateTime, Utc};
use ou_config::js::substring;
use ou_security_connectors::transport::{ConnectorTransport, HttpRequest, HttpResponse};
use serde_json::{Map, Value};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

/// Most times one request is sent: once, and twice more for an answer that may pass.
pub const HTTP_RETRY_MAX_ATTEMPTS: usize = 3;
/// Longest single wait between tries (ms).
pub const HTTP_RETRY_MAX_WAIT_IN_MS: u64 = 30_000;
/// Most a collection waits between tries in all (ms).
pub const HTTP_RETRY_BUDGET_IN_MS: u64 = 60_000;
/// First backoff when the answer names no wait, doubled at each try after it (ms).
pub const HTTP_RETRY_FIRST_BACKOFF_IN_MS: u64 = 2_000;
/// After this many requests in a row fail every try for a reason that may pass, the rest send once.
pub const HTTP_RETRY_OUTAGE_AFTER_FAILED_REQUESTS: usize = 2;

/// Most of a provider's own error message kept in one sentence.
pub const MAX_PROVIDER_MESSAGE_LENGTH: usize = 130;
/// Replacement for a credential taken out of an answer.
pub const REDACTED_IN_ANSWER: &str = "****";

/// Why an answer may pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HttpRetryReason {
    /// Turned away before running (rate or concurrency limit).
    Throttled,
    /// Failed for now (may have done some work).
    Unavailable,
}

/// Whether an answer may pass and how long to wait.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpRetryVerdict {
    pub reason: HttpRetryReason,
    /// The service explicitly did not start the work.
    pub is_undone: bool,
    /// Optional explicit wait in ms from the response body/headers.
    pub wait_in_ms: Option<u64>,
}

impl HttpRetryVerdict {
    pub const fn throttled() -> Self {
        Self {
            reason: HttpRetryReason::Throttled,
            is_undone: false,
            wait_in_ms: None,
        }
    }

    pub const fn unavailable() -> Self {
        Self {
            reason: HttpRetryReason::Unavailable,
            is_undone: false,
            wait_in_ms: None,
        }
    }

    pub const fn with_undone(mut self, is_undone: bool) -> Self {
        self.is_undone = is_undone;
        self
    }

    pub const fn with_wait_in_ms(mut self, wait_in_ms: Option<u64>) -> Self {
        self.wait_in_ms = wait_in_ms;
        self
    }
}

/// A passing failure the provider's own docs say to try again (`DataSourceBusy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataSourceBusy {
    pub code: Option<String>,
    pub wait_in_ms: Option<u64>,
}

/// Rich error metadata carried inside [`EngineError`].
#[derive(Debug, Clone)]
pub struct EngineErrorInner {
    pub message: String,
    pub reason: Option<String>,
    pub status_code: Option<u16>,
    pub error_code: Option<String>,
    pub request_id: Option<String>,
    pub attempts: usize,
    pub busy: Option<DataSourceBusy>,
    pub throttled_retry_after_seconds: Option<Option<u64>>,
    pub is_network: bool,
    pub is_login_refused: bool,
}

/// Rich error from an engine collector carrying optional HTTP request/busy metadata so
/// `DataCheckRestarts` and `DataverseCatalog` can make exact retry/isolation decisions.
///
/// Boxed internally so `Result<T, EngineError>` stays pointer-sized on the stack.
#[derive(Debug, Clone)]
pub struct EngineError(Box<EngineErrorInner>);

impl std::ops::Deref for EngineError {
    type Target = EngineErrorInner;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for EngineError {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl EngineError {
    pub fn new(inner: EngineErrorInner) -> Self {
        Self(Box::new(inner))
    }

    pub fn plain(message: impl Into<String>) -> Self {
        Self(Box::new(EngineErrorInner {
            message: message.into(),
            reason: None,
            status_code: None,
            error_code: None,
            request_id: None,
            attempts: 1,
            busy: None,
            throttled_retry_after_seconds: None,
            is_network: false,
            is_login_refused: false,
        }))
    }

    pub fn network(message: impl Into<String>) -> Self {
        let mut err = Self::plain(message);
        err.is_network = true;
        err
    }

    pub fn busy(message: impl Into<String>, busy: DataSourceBusy) -> Self {
        let mut err = Self::plain(message);
        err.busy = Some(busy);
        err
    }

    pub fn throttled(retry_after_seconds: Option<u64>) -> Self {
        let wait_text = match retry_after_seconds {
            Some(secs) => format!(", for {secs} seconds"),
            None => String::new(),
        };
        let mut err = Self::plain(format!(
            "Dataverse asked OneUptime to slow down (429){wait_text}: the app has made too many requests in the last five minutes."
        ));
        err.throttled_retry_after_seconds = Some(retry_after_seconds);
        err.status_code = Some(429);
        err
    }

    pub fn is_throttled(&self) -> bool {
        self.throttled_retry_after_seconds.is_some()
    }

    /// Consumes the error and returns its message without cloning.
    pub fn into_message(self) -> String {
        self.0.message
    }

    /// Reason alone (for warnings that name the table themselves), falling back to message.
    pub fn reason_or_message(&self) -> &str {
        self.reason.as_deref().unwrap_or(&self.message)
    }
}

impl std::fmt::Display for EngineError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl From<String> for EngineError {
    fn from(message: String) -> Self {
        Self::plain(message)
    }
}

/// Ensures a non-empty message ends with sentence punctuation.
pub fn as_sentence(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.ends_with(['.', '!', '?']) {
        trimmed.to_string()
    } else {
        format!("{trimmed}.")
    }
}

/// Appends `" Tried N times."` when `attempts > 1`.
pub fn with_attempts(sentence: &str, attempts: usize) -> String {
    if attempts <= 1 {
        return sentence.to_string();
    }
    format!("{} Tried {attempts} times.", as_sentence(sentence))
}

/// First trimmed line of `text`.
pub fn first_line_of(text: &str) -> String {
    text.trim()
        .split('\n')
        .next()
        .unwrap_or_default()
        .trim_end_matches('\r')
        .trim()
        .to_string()
}

/// Plain text summary of a non-JSON body: an HTML page's `<title>` or stripped text, else first line.
pub fn read_body_text(text: &str) -> String {
    let trimmed = text.trim();
    let lower = trimmed.to_ascii_lowercase();
    let is_html = lower.starts_with("<!doctype")
        || lower.starts_with("<html")
        || lower.starts_with("<head")
        || lower.starts_with("<body")
        || lower.starts_with("<?xml");
    if !is_html {
        return first_line_of(trimmed);
    }
    let extracted = extract_html_title(trimmed).unwrap_or_else(|| strip_html_tags(trimmed));
    decode_html_entities(&extracted)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn extract_html_title(html: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let start_tag = lower.find("<title")?;
    let after_open = html.get(start_tag..)?.find('>')? + start_tag + 1;
    let end_rel = lower.get(after_open..)?.find("</title>")?;
    Some(html[after_open..after_open + end_rel].to_string())
}

/// The text of a page: each of its tags, and each script and style with what is in it, is a
/// space. It goes over the page once, whatever is in it: an end that is nowhere in the rest of
/// the page is not looked for again.
fn strip_html_tags(html: &str) -> String {
    let lower = html.to_ascii_lowercase();
    let mut blocks = [("<script", Some("</script>")), ("<style", Some("</style>"))];
    let mut cleaned = String::with_capacity(html.len());
    let mut rest = 0;
    while let Some(tag) = html[rest..].find('<').map(|at| rest + at) {
        cleaned.push_str(&html[rest..tag]);
        let end_of = |end: &str| lower[tag..].find(end).map(|at| tag + at + end.len());
        let mut end = None;
        for (start, block_end) in &mut blocks {
            if lower[tag..].starts_with(*start) {
                end = block_end.and_then(end_of);
                if end.is_none() {
                    *block_end = None;
                }
            }
        }
        let Some(end) = end.or_else(|| end_of(">")) else {
            rest = tag;
            break;
        };
        cleaned.push(' ');
        rest = end;
    }
    cleaned.push_str(&html[rest..]);
    cleaned
}

fn decode_html_entities(text: &str) -> String {
    text.replace("&nbsp;", " ")
        .replace("&NBSP;", " ")
        .replace("&lt;", "<")
        .replace("&LT;", "<")
        .replace("&gt;", ">")
        .replace("&GT;", ">")
        .replace("&quot;", "\"")
        .replace("&QUOT;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&")
        .replace("&AMP;", "&")
}

fn is_bearer_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~' | b'+' | b'/' | b'=')
}

fn is_jwt_part_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-')
}

/// Removes Bearer tokens, JWTs (`eyJ...`), and any secret of 3+ characters (`redactAnswer`).
pub fn redact_answer(text: &str, secrets: &[String]) -> String {
    // Strip Bearer <token>.
    let mut out = String::with_capacity(text.len());
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if i + 7 <= bytes.len()
            && bytes[i..i + 6].eq_ignore_ascii_case(b"bearer")
            && bytes[i + 6].is_ascii_whitespace()
        {
            let mut j = i + 6;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            let start = j;
            while j < bytes.len() && is_bearer_token_char(bytes[j]) {
                j += 1;
            }
            if j > start {
                out.push_str("Bearer ");
                out.push_str(REDACTED_IN_ANSWER);
                i = j;
                continue;
            }
        }
        if let Some(ch) = text[i..].chars().next() {
            out.push(ch);
            i += ch.len_utf8();
        } else {
            break;
        }
    }

    // Strip JWTs (`eyJ<4+>.<4+>.<4+>`).
    let mut jwt_redacted = String::with_capacity(out.len());
    let ob = out.as_bytes();
    let mut k = 0;
    while k < ob.len() {
        if k + 3 <= ob.len() && &ob[k..k + 3] == b"eyJ" {
            let mut p = k + 3;
            while p < ob.len() && is_jwt_part_char(ob[p]) {
                p += 1;
            }
            let seg1_end = p;
            let seg1_rest = p - (k + 3);
            if seg1_rest >= 4 && p < ob.len() && ob[p] == b'.' {
                p += 1;
                let s2 = p;
                while p < ob.len() && is_jwt_part_char(ob[p]) {
                    p += 1;
                }
                if p - s2 >= 4 && p < ob.len() && ob[p] == b'.' {
                    p += 1;
                    let s3 = p;
                    while p < ob.len() && is_jwt_part_char(ob[p]) {
                        p += 1;
                    }
                    if p - s3 >= 4 {
                        jwt_redacted.push_str(REDACTED_IN_ANSWER);
                        k = p;
                        continue;
                    }
                }
            }
            // No token starts further on in this part either: it would end where this one does.
            jwt_redacted.push_str(&out[k..seg1_end]);
            k = seg1_end;
            continue;
        }
        if let Some(ch) = out[k..].chars().next() {
            jwt_redacted.push(ch);
            k += ch.len_utf8();
        } else {
            break;
        }
    }

    let mut redacted = jwt_redacted;
    for secret in secrets {
        if secret.encode_utf16().count() >= 3 {
            redacted = redacted.replace(secret.as_str(), REDACTED_IN_ANSWER);
        }
    }
    redacted
}

/// Validates a provider error code (`readErrorCode`).
pub fn read_error_code(value: Option<&Value>) -> Option<String> {
    let raw = match value? {
        Value::String(s) => s.trim().to_string(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    if raw.is_empty() || raw.len() > 60 {
        return None;
    }
    raw.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
        .then_some(raw)
}

/// Whether `value` is a safe request ID (`isRequestId`).
pub fn is_request_id(value: &str) -> bool {
    let trimmed = value.trim();
    let len = trimmed.len();
    if !(4..=100).contains(&len) {
        return false;
    }
    let bytes = trimmed.as_bytes();
    bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b':' | b'-'))
}

/// First header in `names` whose value is a valid request ID (`readRequestIdHeader`).
pub fn read_request_id_header(response: &HttpResponse, names: &[&str]) -> Option<String> {
    for name in names {
        if let Some(value) = response.header(name) {
            let trimmed = value.trim();
            if is_request_id(trimmed) {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Parses RFC 9110 `Retry-After` (delta seconds or HTTP-date) in milliseconds.
pub fn retry_after_ms(response: &HttpResponse, now_ms: i64) -> Option<u64> {
    let raw = response.header("retry-after")?.trim();
    if raw.is_empty() {
        return None;
    }
    if let Ok(seconds) = raw.parse::<f64>() {
        if seconds.is_finite() && seconds > 0.0 {
            return Some((seconds * 1000.0).ceil() as u64);
        }
        return None;
    }
    let parsed = DateTime::parse_from_rfc2822(raw).ok()?;
    let diff = parsed.timestamp_millis() - now_ms;
    (diff > 0).then_some(diff as u64)
}

/// Parses `Retry-After` in whole seconds.
pub fn retry_after_seconds(response: &HttpResponse, now_ms: i64) -> Option<u64> {
    retry_after_ms(response, now_ms).map(|ms| ms.div_ceil(1000))
}

impl std::fmt::Debug for FailedAnswer<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FailedAnswer")
            .field("provider", &self.provider)
            .field("status_code", &self.status_code)
            .field("error_code", &self.error_code)
            .field("operation", &self.operation)
            .finish_non_exhaustive()
    }
}

/// Parameters for formatting a failed HTTP answer (`FailedAnswer`).
pub struct FailedAnswer<'a> {
    pub provider: &'a str,
    pub status_code: u16,
    pub error_code: Option<&'a str>,
    pub operation: &'a str,
    pub message: &'a str,
    pub attempts: usize,
    pub request_id: Option<&'a str>,
    pub request_id_label: Option<&'a str>,
    pub refused_who: Option<&'a str>,
    pub refused_advice: Option<&'a str>,
    pub is_refusal: bool,
    pub secrets: &'a [String],
    pub busy: Option<DataSourceBusy>,
}

/// Formats a failed answer into `(message, reason)` (`describeFailedAnswer`).
pub fn describe_failed_answer(answer: &FailedAnswer<'_>) -> (String, String) {
    let redacted = redact_answer(answer.message, answer.secrets);
    let said = as_sentence(substring(&redacted, MAX_PROVIDER_MESSAGE_LENGTH).trim());
    let is_refusal = answer.is_refusal || matches!(answer.status_code, 401 | 403);
    let head = match (is_refusal, answer.refused_who, answer.error_code) {
        (true, Some(who), Some(code)) => {
            format!(
                "{} refused {who} ({}, {code})",
                answer.provider, answer.status_code
            )
        }
        (true, Some(who), None) => {
            format!("{} refused {who} ({})", answer.provider, answer.status_code)
        }
        (_, _, Some(code)) => format!(
            "{} answered {} ({code})",
            answer.provider, answer.status_code
        ),
        (_, _, None) => format!("{} answered {}", answer.provider, answer.status_code),
    };
    let tail = if !said.is_empty() {
        format!(": {said}")
    } else if is_refusal && answer.refused_who.is_some() {
        ".".to_string()
    } else {
        ", with no error message.".to_string()
    };
    let read = format!("{head} while {}{tail}", answer.operation);
    let mut parts = Vec::new();
    if is_refusal && answer.refused_who.is_some() {
        parts.push(read);
        if let Some(advice) = answer.refused_advice.filter(|a| !a.is_empty()) {
            parts.push(advice.to_string());
        }
    } else {
        parts.push(with_attempts(&read, answer.attempts));
        if let Some(request_id) = answer.request_id.filter(|id| !id.is_empty()) {
            parts.push(format!(
                "{}: {request_id}.",
                answer.request_id_label.unwrap_or("Request ID")
            ));
        }
    }
    (parts.join(" "), format!("{head}{tail}"))
}

/// Builds an [`EngineError`] from a [`FailedAnswer`] (`failedAnswerError`).
pub fn failed_answer_error(answer: &FailedAnswer<'_>) -> EngineError {
    let (message, reason) = describe_failed_answer(answer);
    EngineError::new(EngineErrorInner {
        message,
        reason: Some(reason),
        status_code: Some(answer.status_code),
        error_code: answer.error_code.map(str::to_string),
        request_id: answer.request_id.map(str::to_string),
        attempts: answer.attempts,
        busy: answer.busy.clone(),
        throttled_retry_after_seconds: None,
        is_network: false,
        is_login_refused: false,
    })
}

/// Formats a transport failure (`unreachedError`).
pub fn unreached_error(
    provider: &str,
    operation: &str,
    transport_error: &str,
    secrets: &[String],
) -> EngineError {
    let redacted = redact_answer(transport_error, secrets);
    let said = as_sentence(substring(&redacted, MAX_PROVIDER_MESSAGE_LENGTH).trim());
    let message = if said.is_empty() {
        format!("{provider} could not be reached while {operation}.")
    } else {
        format!("{provider} could not be reached while {operation}: {said}")
    };
    EngineError::network(message)
}

/// Result of one [`DataSourceHttpRetry::exchange`].
#[derive(Debug, Clone)]
pub struct HttpRetryExchange {
    pub response: HttpResponse,
    pub attempts: usize,
    pub verdict: Option<HttpRetryVerdict>,
}

/// Computes `DataSourceBusy` when a request's tries ran out on a transient verdict (`busyOfExchange`).
pub fn busy_of_exchange(
    exchange: &HttpRetryExchange,
    code: Option<String>,
    now_ms: i64,
) -> Option<DataSourceBusy> {
    let verdict = exchange.verdict?;
    let wait_in_ms = retry_after_ms(&exchange.response, now_ms).or(verdict.wait_in_ms);
    Some(DataSourceBusy { code, wait_in_ms })
}

type AnswerClassifier = fn(&HttpResponse) -> Option<HttpRetryVerdict>;

/// The statuses of an answer that may pass when it is asked again.
pub(crate) const MAY_PASS: [u16; 6] = [408, 429, 500, 502, 503, 504];

/// Whether an answer may pass, by its status alone.
pub(crate) fn classify_answer(response: &HttpResponse) -> Option<HttpRetryVerdict> {
    if response.status == 429 {
        return Some(HttpRetryVerdict::throttled());
    }
    if MAY_PASS.contains(&response.status) {
        return Some(HttpRetryVerdict::unavailable());
    }
    None
}

/// What an answer says of its failure, in one line: its JSON's message, or its text.
pub(crate) fn message_of(response: &HttpResponse) -> String {
    let parsed: Option<Value> = serde_json::from_str(&response.body_text).ok();
    let body = parsed.as_ref().and_then(Value::as_object);
    let err_obj = body.and_then(|b| b.get("error")).and_then(Value::as_object);
    let raw = err_obj
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .or_else(|| {
            body.and_then(|b| b.get("error_description"))
                .and_then(Value::as_str)
        })
        .or_else(|| body.and_then(|b| b.get("message")).and_then(Value::as_str))
        .or_else(|| body.and_then(|b| b.get("error")).and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            if parsed.is_none() {
                read_body_text(&response.body_text)
            } else {
                String::new()
            }
        });
    first_line_of(&raw)
}

/// Shared retry engine across all Data Observability HTTP collectors (`DataSourceHttpRetry`).
pub struct DataSourceHttpRetry {
    transport: Arc<dyn ConnectorTransport>,
    classify: AnswerClassifier,
    provider: &'static str,
    max_attempts: usize,
    max_wait_in_ms: u64,
    budget_in_ms: u64,
    first_backoff_in_ms: u64,
    throttled_until_ms: i64,
    waited_in_ms: u64,
    failed_requests_in_a_row: usize,
    skip_sleep: bool,
}

impl std::fmt::Debug for DataSourceHttpRetry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DataSourceHttpRetry")
            .field("provider", &self.provider)
            .field("waited_in_ms", &self.waited_in_ms)
            .finish_non_exhaustive()
    }
}

impl DataSourceHttpRetry {
    pub fn new(
        transport: Arc<dyn ConnectorTransport>,
        classify: AnswerClassifier,
        provider: &'static str,
    ) -> Self {
        Self {
            transport,
            classify,
            provider,
            max_attempts: HTTP_RETRY_MAX_ATTEMPTS,
            max_wait_in_ms: HTTP_RETRY_MAX_WAIT_IN_MS,
            budget_in_ms: HTTP_RETRY_BUDGET_IN_MS,
            first_backoff_in_ms: HTTP_RETRY_FIRST_BACKOFF_IN_MS,
            throttled_until_ms: 0,
            waited_in_ms: 0,
            failed_requests_in_a_row: 0,
            skip_sleep: false,
        }
    }

    /// Disables wall-clock sleeps (for deterministic unit/integration tests).
    pub fn without_sleep(mut self) -> Self {
        self.skip_sleep = true;
        self
    }

    pub fn is_in_outage(&self) -> bool {
        self.failed_requests_in_a_row >= HTTP_RETRY_OUTAGE_AFTER_FAILED_REQUESTS
    }

    async fn sleep_ms(&self, ms: u64) {
        if !self.skip_sleep && ms > 0 {
            tokio::time::sleep(Duration::from_millis(ms)).await;
        }
    }

    /// Sends one request, retrying while its answer may pass and retry is safe.
    pub async fn exchange<F, Fut>(
        &mut self,
        is_safe_to_repeat: bool,
        shares_throttle: bool,
        mut build: F,
    ) -> Result<HttpRetryExchange, EngineError>
    where
        F: FnMut(usize) -> Fut,
        Fut: Future<Output = Result<HttpRequest, EngineError>>,
    {
        for attempt in 1.. {
            if shares_throttle {
                let now_ms = Utc::now().timestamp_millis();
                if self.throttled_until_ms > now_ms {
                    let wait = (self.throttled_until_ms - now_ms) as u64;
                    self.sleep_ms(wait).await;
                }
            }
            let request = build(attempt).await?;
            let method = request.method.clone();
            let url_base = request
                .url
                .split('?')
                .next()
                .unwrap_or(&request.url)
                .to_string();
            let response = self
                .transport
                .send(request)
                .await
                .map_err(|err| EngineError::network(err.to_string()))?;
            let verdict = (self.classify)(&response);
            let wait_in_ms = match verdict {
                Some(v) if attempt < self.max_attempts => {
                    self.reserve_wait(v, &response, attempt, is_safe_to_repeat)
                }
                _ => None,
            };
            let Some(wait_ms) = wait_in_ms else {
                if verdict.is_some() {
                    self.failed_requests_in_a_row += 1;
                } else {
                    self.failed_requests_in_a_row = 0;
                }
                return Ok(HttpRetryExchange {
                    response,
                    attempts: attempt,
                    verdict,
                });
            };
            tracing::debug!(
                "{}: {} {} answered {}; asking again in {} seconds (try {} of {}).",
                self.provider,
                method,
                url_base,
                response.status,
                wait_ms.div_ceil(1000),
                attempt + 1,
                self.max_attempts
            );
            if shares_throttle && verdict.is_some_and(|v| v.reason == HttpRetryReason::Throttled) {
                let until = Utc::now().timestamp_millis() + i64::try_from(wait_ms).unwrap_or(0);
                self.throttled_until_ms = self.throttled_until_ms.max(until);
            } else {
                self.sleep_ms(wait_ms).await;
            }
        }
        Err(EngineError::plain(format!(
            "{} request retry loop exited unexpectedly.",
            self.provider
        )))
    }

    fn reserve_wait(
        &mut self,
        verdict: HttpRetryVerdict,
        response: &HttpResponse,
        attempt: usize,
        is_safe_to_repeat: bool,
    ) -> Option<u64> {
        if self.is_in_outage() {
            return None;
        }
        let allowed =
            is_safe_to_repeat || verdict.reason == HttpRetryReason::Throttled || verdict.is_undone;
        if !allowed {
            return None;
        }
        let now_ms = Utc::now().timestamp_millis();
        let backoff = self
            .first_backoff_in_ms
            .saturating_mul(1_u64 << (attempt - 1).min(10));
        let asked = retry_after_ms(response, now_ms).or(verdict.wait_in_ms);
        let wait = asked.map_or(backoff, |w| w.max(backoff));
        if wait > self.max_wait_in_ms || self.waited_in_ms.saturating_add(wait) > self.budget_in_ms
        {
            return None;
        }
        self.waited_in_ms = self.waited_in_ms.saturating_add(wait);
        Some(wait)
    }
}

/// Classifies a Snowflake SQL API HTTP response for retry (`classifySnowflakeAnswer`).
pub fn classify_snowflake_answer(response: &HttpResponse) -> Option<HttpRetryVerdict> {
    match response.status {
        429 => Some(HttpRetryVerdict::throttled()),
        503 => Some(HttpRetryVerdict::unavailable().with_undone(true)),
        500 | 502 | 504 => Some(HttpRetryVerdict::unavailable()),
        _ => None,
    }
}

fn read_duration_ms(value: Option<&Value>) -> Option<u64> {
    let text = value?.as_str()?.trim();
    let secs = text.strip_suffix('s')?.parse::<f64>().ok()?;
    (secs.is_finite() && secs > 0.0).then_some((secs * 1000.0).round() as u64)
}

/// Finds a protobuf `details` entry whose `@type` ends with `.<ty>` (Databricks / Google RPC).
pub fn rpc_error_detail<'a>(
    body: &'a Map<String, Value>,
    ty: &str,
) -> Option<&'a Map<String, Value>> {
    let suffix = format!(".{ty}");
    body.get("details")?
        .as_array()?
        .iter()
        .filter_map(Value::as_object)
        .find(|entry| {
            entry
                .get("@type")
                .and_then(Value::as_str)
                .is_some_and(|t| t.trim().ends_with(&suffix))
        })
}

/// Classifies a Databricks REST API HTTP response for retry (`classifyDatabricksAnswer`).
pub fn classify_databricks_answer(response: &HttpResponse) -> Option<HttpRetryVerdict> {
    let body = serde_json::from_str::<Value>(&response.body_text)
        .ok()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let error_code = body
        .get("error_code")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default();
    let retry_delay_ms =
        rpc_error_detail(&body, "RetryInfo").and_then(|d| read_duration_ms(d.get("retry_delay")));

    if response.status == 503 {
        return Some(
            HttpRetryVerdict::unavailable()
                .with_undone(!error_code.is_empty())
                .with_wait_in_ms(retry_delay_ms),
        );
    }
    if response.status == 429 {
        let says_how_long = retry_delay_ms.is_some()
            || retry_after_ms(response, Utc::now().timestamp_millis()).is_some();
        if error_code.is_empty() || says_how_long {
            return Some(HttpRetryVerdict::throttled().with_wait_in_ms(retry_delay_ms));
        }
    }
    None
}

const BIGQUERY_RATE_LIMIT_REASONS: &[&str] = &["rateLimitExceeded", "userRateLimitExceeded"];

/// Extracts `(reason, status, message)` from a Google API JSON error response.
pub fn read_google_error(response: &HttpResponse) -> (String, String, String) {
    let parsed = serde_json::from_str::<Value>(&response.body_text).ok();
    let error = parsed
        .as_ref()
        .and_then(|v| v.get("error"))
        .and_then(Value::as_object);
    let first = error
        .and_then(|e| e.get("errors"))
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_object);
    let reason = first
        .and_then(|f| f.get("reason"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let status = error
        .and_then(|e| e.get("status"))
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let message = error
        .and_then(|e| e.get("message"))
        .and_then(Value::as_str)
        .or_else(|| first.and_then(|f| f.get("message")).and_then(Value::as_str))
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    (reason, status, message)
}

/// Classifies a BigQuery HTTP response for retry (`classifyBigQueryAnswer`).
pub fn classify_bigquery_answer(response: &HttpResponse) -> Option<HttpRetryVerdict> {
    if response.status == 429
        || (response.status == 403
            && BIGQUERY_RATE_LIMIT_REASONS.contains(&read_google_error(response).0.as_str()))
    {
        return Some(HttpRetryVerdict::throttled());
    }
    if matches!(response.status, 500 | 502 | 503 | 504) {
        return Some(HttpRetryVerdict::unavailable());
    }
    None
}

const AWS_THROTTLE_CODES: &[&str] = &[
    "Throttling",
    "ThrottlingException",
    "ThrottledException",
    "RequestThrottledException",
    "TooManyRequestsException",
    "ProvisionedThroughputExceededException",
    "TransactionInProgressException",
    "RequestLimitExceeded",
    "BandwidthLimitExceeded",
    "LimitExceededException",
    "RequestThrottled",
    "SlowDown",
    "PriorRequestNotComplete",
    "EC2ThrottledException",
];

const AWS_TRANSIENT_CODES: &[&str] = &[
    "RequestTimeout",
    "RequestTimeoutException",
    "InternalError",
    "InternalFailure",
    "InternalServerError",
    "InternalServerException",
    "ServiceUnavailable",
    "ServiceUnavailableException",
    "IDPCommunicationError",
];

/// Extracts AWS error code from JSON (`__type` / `code` / `Code`) or XML (`<Code>...</Code>`).
pub fn aws_error_code_of(body: &str) -> String {
    let trimmed = body.trim_matches(|c: char| c.is_whitespace() || c == '\u{FEFF}');
    if trimmed.starts_with('{') {
        if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
            for key in ["__type", "code", "Code"] {
                if let Some(raw) = map.get(key).and_then(Value::as_str) {
                    let short = raw.rsplit('#').next().unwrap_or(raw).trim();
                    if !short.is_empty() {
                        return short.to_string();
                    }
                }
            }
        }
    }
    if let Some(start) = trimmed.find("<Code>") {
        let after = start + 6;
        if let Some(end) = trimmed[after..].find("</Code>") {
            return trimmed[after..after + end].trim().to_string();
        }
    }
    String::new()
}

/// Classifies an AWS HTTP response for retry (`classifyAwsAnswer`).
pub fn classify_aws_answer(response: &HttpResponse) -> Option<HttpRetryVerdict> {
    if response.status < 400 {
        return None;
    }
    let code = aws_error_code_of(&response.body_text);
    let wait_in_ms = response
        .header("x-amz-retry-after")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|ms| *ms > 0);
    if response.status == 429 || AWS_THROTTLE_CODES.iter().any(|c| *c == code) {
        return Some(HttpRetryVerdict::throttled().with_wait_in_ms(wait_in_ms));
    }
    if matches!(response.status, 500 | 502 | 503 | 504)
        || AWS_TRANSIENT_CODES.iter().any(|c| *c == code)
    {
        return Some(HttpRetryVerdict::unavailable().with_wait_in_ms(wait_in_ms));
    }
    None
}

/// Error types Athena's error catalog calls "Query timed out": one would time out again.
pub const ATHENA_TIMED_OUT_ERROR_TYPES: [i64; 2] = [206, 210];

/// Query job failure reasons BigQuery's error reference says to retry with a new job ID.
pub const BIGQUERY_BUSY_JOB_REASONS: &[&str] = &[
    "backendError",
    "internalError",
    "jobBackendError",
    "jobInternalError",
    "jobRateLimitExceeded",
    "rateLimitExceeded",
    "tableUnavailable",
];

/// Transient statement failure codes Databricks says to retry.
pub const DATABRICKS_BUSY_STATEMENT_CODES: &[&str] = &[
    "TEMPORARILY_UNAVAILABLE",
    "WORKSPACE_TEMPORARILY_UNAVAILABLE",
    "SERVICE_UNDER_MAINTENANCE",
    "ABORTED",
];

const CLICKHOUSE_TOO_MANY_SIMULTANEOUS_QUERIES: i64 = 202;
const CLICKHOUSE_NETWORK_ERROR: i64 = 210;

/// Parsed ClickHouse exception header/body (`ClickHouseException`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClickHouseException {
    pub code: Option<i64>,
    pub name: Option<String>,
    pub message: String,
}

/// Parses ClickHouse exception header and body (`readClickHouseException`).
pub fn read_clickhouse_exception(response: &HttpResponse) -> ClickHouseException {
    let line = read_body_text(&response.body_text);
    let header_code = response
        .header("x-clickhouse-exception-code")
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|c| *c > 0);
    let (body_code, mut message) = if let Some(rest) = line.strip_prefix("Code:") {
        let trimmed = rest.trim_start();
        if let Some((digits, tail)) = trimmed.split_once('.') {
            if let Ok(code) = digits.trim().parse::<i64>() {
                let tail = tail.trim_start();
                let tail = tail
                    .strip_prefix("DB::Exception:")
                    .unwrap_or(tail)
                    .trim_start();
                (Some(code), tail.to_string())
            } else {
                (None, line.clone())
            }
        } else {
            (None, line.clone())
        }
    } else {
        (None, line.clone())
    };
    let code = header_code.or(body_code);

    // Strip trailing ` (version ...)`.
    if let Some(pos) = message.rfind("(version ") {
        if message.trim_end().ends_with(')') {
            message = message[..pos].trim_end().to_string();
        }
    }
    // Extract trailing ` (EXCEPTION_NAME)`.
    let mut name = None;
    if let Some(open) = message.rfind('(') {
        if message.trim_end().ends_with(')') {
            let trimmed_end = message.trim_end();
            let candidate = &trimmed_end[open + 1..trimmed_end.len() - 1];
            if candidate.len() >= 3
                && candidate.len() <= 80
                && candidate
                    .bytes()
                    .next()
                    .is_some_and(|b| b.is_ascii_uppercase())
                && candidate
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_')
            {
                name = Some(candidate.to_string());
                message = message[..open].trim_end().to_string();
            }
        }
    }

    ClickHouseException {
        code,
        name,
        message: message.trim().to_string(),
    }
}

/// Classifies a ClickHouse HTTP response for retry (`classifyClickHouseAnswer`).
pub fn classify_clickhouse_answer(response: &HttpResponse) -> Option<HttpRetryVerdict> {
    if response.status < 400 {
        return None;
    }
    let exception = read_clickhouse_exception(response);
    if exception.code == Some(CLICKHOUSE_TOO_MANY_SIMULTANEOUS_QUERIES) {
        return Some(HttpRetryVerdict::throttled());
    }
    if exception.code == Some(CLICKHOUSE_NETWORK_ERROR) || response.status == 503 {
        return Some(HttpRetryVerdict::unavailable());
    }
    if exception.code.is_none() {
        if response.status == 429 {
            return Some(HttpRetryVerdict::throttled());
        }
        if matches!(response.status, 502 | 504) {
            return Some(HttpRetryVerdict::unavailable());
        }
    }
    None
}

/// How long a check waits before it is started again (ms).
pub const DATA_CHECK_RESTART_WAIT_IN_MS: u64 = 10_000;
/// Longest wait a warehouse may ask for before a check restart (ms).
pub const MAX_DATA_CHECK_RESTART_WAIT_IN_MS: u64 = 30_000;
/// Most a collection waits in all to start checks again (ms).
pub const DATA_CHECK_RESTART_BUDGET_IN_MS: u64 = 60_000;
/// Most of the first try's failure a result keeps.
pub const MAX_RESTARTED_AFTER_LENGTH: usize = 300;

/// Result of one check run through [`DataCheckRestarts`].
#[derive(Debug)]
pub struct DataCheckRun<T> {
    pub value: T,
    pub restarted_after: Option<String>,
}

/// Failure after a check was restarted once and failed again.
#[derive(Debug, Clone)]
pub struct CheckRunError {
    pub message: String,
    pub restart_note: Option<String>,
}

impl CheckRunError {
    /// Formats a check failure sanitized and capped at `max_length`, keeping any restart note whole.
    pub fn describe(&self, sanitize: &dyn Fn(&str) -> String, max_length: usize) -> String {
        let Some(note) = &self.restart_note else {
            return substring(&sanitize(&self.message), max_length).to_string();
        };
        let room = max_length.saturating_sub(note.encode_utf16().count() + 1);
        let sentence = as_sentence(&sanitize(&self.message));
        let failure = substring(&sentence, room);
        format!("{} {note}", failure.trim()).trim().to_string()
    }
}

/// Restarts a check once when its warehouse fails for a transient reason (`DataCheckRestarts`).
#[derive(Debug, Default)]
pub struct DataCheckRestarts {
    waited_in_ms: u64,
    is_warehouse_down: bool,
    skip_sleep: bool,
}

impl DataCheckRestarts {
    pub fn new() -> Self {
        Self::default()
    }

    /// Disables wall-clock sleeps (for deterministic tests).
    pub fn without_sleep(mut self) -> Self {
        self.skip_sleep = true;
        self
    }

    /// Checks whether a failed attempt may be restarted once, sleeps if needed, and returns the
    /// reserved wait duration in milliseconds (`None` if no restart is permitted).
    pub async fn begin_restart(&mut self, first: &EngineError) -> Option<u64> {
        let wait_ms = self.reserve_wait(first.busy.as_ref())?;
        if !self.skip_sleep && wait_ms > 0 {
            tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        }
        Some(wait_ms)
    }

    /// Formats the `restarted_after` note when the second attempt succeeded.
    pub fn finish_restart_ok(first: &EngineError) -> String {
        let words = first.reason_or_message().trim();
        substring(&as_sentence(words), MAX_RESTARTED_AFTER_LENGTH).to_string()
    }

    /// Records a failed second attempt and builds a [`CheckRunError`].
    pub fn finish_restart_err(&mut self, again: EngineError, wait_ms: u64) -> CheckRunError {
        if again.busy.is_some() {
            self.is_warehouse_down = true;
        }
        let secs = (wait_ms + 500) / 1000;
        let note = format!(
            "The check was started again {secs} seconds after its first try failed for a moment, and failed again."
        );
        CheckRunError {
            message: again.into_message(),
            restart_note: Some(note),
        }
    }

    pub async fn run<T, F, Fut>(&mut self, mut read: F) -> Result<DataCheckRun<T>, CheckRunError>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = Result<T, EngineError>>,
    {
        let first = match read().await {
            Ok(value) => {
                return Ok(DataCheckRun {
                    value,
                    restarted_after: None,
                })
            }
            Err(err) => err,
        };
        let Some(wait_ms) = self.begin_restart(&first).await else {
            return Err(CheckRunError {
                message: first.into_message(),
                restart_note: None,
            });
        };
        match read().await {
            Ok(value) => Ok(DataCheckRun {
                value,
                restarted_after: Some(Self::finish_restart_ok(&first)),
            }),
            Err(again) => Err(self.finish_restart_err(again, wait_ms)),
        }
    }

    fn reserve_wait(&mut self, busy: Option<&DataSourceBusy>) -> Option<u64> {
        let busy = busy?;
        if self.is_warehouse_down {
            return None;
        }
        let wait = DATA_CHECK_RESTART_WAIT_IN_MS.max(busy.wait_in_ms.unwrap_or(0));
        if wait > MAX_DATA_CHECK_RESTART_WAIT_IN_MS
            || self.waited_in_ms.saturating_add(wait) > DATA_CHECK_RESTART_BUDGET_IN_MS
        {
            return None;
        }
        self.waited_in_ms = self.waited_in_ms.saturating_add(wait);
        Some(wait)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security_connectors::testing::{answer, timed_out, with_header, FakeApi};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn redact_answer_strips_bearer_jwt_and_secrets() {
        let jwt = "eyJhbGciOiJSUzI1NiJ9.eyJzdWIiOiJ1c2VyIn0.c2lnbmF0dXJl";
        let text = format!("Authorization: Bearer tok_12345 failed for {jwt} with my-secret-pass");
        let redacted = redact_answer(&text, &["my-secret-pass".to_string(), "ab".to_string()]);
        assert!(!redacted.contains("tok_12345"), "{redacted}");
        assert!(!redacted.contains("eyJhbGciOiJSUzI1NiJ9"), "{redacted}");
        assert!(!redacted.contains("my-secret-pass"), "{redacted}");
        assert!(redacted.contains("Bearer ****"), "{redacted}");

        // A part that no token starts in is left as it is, and a token after it is found.
        for (text, shown) in [
            (format!("eyJeyJabc.de {jwt}"), "eyJeyJabc.de ****"),
            (format!("eyJabc.{jwt}"), "eyJabc.****"),
            (format!("eyJé{jwt}eyJ"), "eyJé****"),
            (format!("eyJ{jwt}.eyJ"), "****.eyJ"),
        ] {
            assert_eq!(redact_answer(&text, &[]), shown);
        }
    }

    #[test]
    fn read_body_text_extracts_html_title() {
        assert_eq!(
            read_body_text(
                "<html><head><title>502 Bad &amp; Gateway</title></head><body>x</body></html>"
            ),
            "502 Bad & Gateway"
        );
        assert_eq!(read_body_text("first line\nsecond line"), "first line");

        // A page without a title is read as its text: without its tags, scripts and styles. What
        // does not end is no script, no style and no tag.
        for (page, text) in [
            (
                "<html><Style>a > b { }</STYLE>\n<h1>Down</h1>for &lt;1 hour</html>",
                "Down for <1 hour",
            ),
            (
                "<html>Down<script>if (1 < 2) { }</script> for<style>p { }</style> an hour",
                "Down for an hour",
            ),
            (
                "<html><script>let a;<style>p { }</style><p>Nedè</p>nå<script>b",
                "let a; Nedè nå b",
            ),
            (
                "<html>Down <b>for</b> an hour <i <b",
                "Down for an hour <i <b",
            ),
        ] {
            assert_eq!(read_body_text(page), text);
        }
    }

    #[test]
    fn describe_failed_answer_matches_node_format() {
        let (msg, reason) = describe_failed_answer(&FailedAnswer {
            provider: "Snowflake",
            status_code: 503,
            error_code: Some("390600"),
            operation: "listing the tables (SHOW TABLES)",
            message: "Service unavailable",
            attempts: 3,
            request_id: Some("01b2c3d4-0000-0001"),
            request_id_label: Some("Query ID"),
            refused_who: Some("the user"),
            refused_advice: None,
            is_refusal: false,
            secrets: &[],
            busy: None,
        });
        assert_eq!(
            msg,
            "Snowflake answered 503 (390600) while listing the tables (SHOW TABLES): Service unavailable. Tried 3 times. Query ID: 01b2c3d4-0000-0001."
        );
        assert_eq!(
            reason,
            "Snowflake answered 503 (390600): Service unavailable."
        );
    }

    #[tokio::test]
    async fn an_answer_that_may_pass_is_asked_for_again_until_the_provider_seems_down() {
        // Error constructors, Display, debug, text helpers, Retry-After RFC2822 & seconds.
        let throttled_err = EngineError::throttled(Some(5));
        assert!(throttled_err.is_throttled());
        assert!(format!("{throttled_err}").contains("5"));
        let throttled_none = EngineError::throttled(None);
        assert!(throttled_none.is_throttled());
        let net_err = EngineError::network("socket closed");
        assert!(net_err.is_network);
        let unreached_empty = unreached_error("BigQuery", "listing", "", &[]);
        assert_eq!(
            unreached_empty.message,
            "BigQuery could not be reached while listing."
        );
        let unreached_secret = unreached_error(
            "BigQuery",
            "listing",
            "failed with secret123",
            &["secret123".to_string()],
        );
        assert!(!unreached_secret.message.contains("secret123"));

        let future_date = (Utc::now() + chrono::Duration::seconds(15)).to_rfc2822();
        let resp_date = with_header(
            HttpResponse::new(429, "", BTreeMap::new()),
            "Retry-After",
            &future_date,
        );
        assert!(retry_after_seconds(&resp_date, Utc::now().timestamp_millis()).is_some());
        let resp_sec = with_header(
            HttpResponse::new(429, "", BTreeMap::new()),
            "Retry-After",
            "3",
        );
        assert_eq!(
            retry_after_seconds(&resp_sec, Utc::now().timestamp_millis()),
            Some(3)
        );
        assert_eq!(
            read_body_text("<html><body>   <p>Hello &lt;world&gt;</p></body></html>"),
            "Hello <world>"
        );
        assert!(read_body_text("<html><script>var x=1;</script><body></body></html>").is_empty());

        // describe_failed_answer refusal + advice + empty message + Debug.
        let refusal = FailedAnswer {
            provider: "Dataverse",
            status_code: 403,
            error_code: None,
            operation: "listing",
            message: "",
            attempts: 1,
            request_id: None,
            request_id_label: None,
            refused_who: Some("the app"),
            refused_advice: Some("Grant permissions."),
            is_refusal: true,
            secrets: &[],
            busy: None,
        };
        assert!(format!("{refusal:?}").contains("Dataverse"));
        let (msg, _) = describe_failed_answer(&refusal);
        assert!(msg.contains("Grant permissions."));
        let plain_empty = FailedAnswer {
            provider: "ClickHouse",
            status_code: 500,
            error_code: None,
            operation: "querying",
            message: "",
            attempts: 1,
            request_id: None,
            request_id_label: None,
            refused_who: None,
            refused_advice: None,
            is_refusal: false,
            secrets: &[],
            busy: None,
        };
        let (msg2, _) = describe_failed_answer(&plain_empty);
        assert!(msg2.contains("with no error message."));

        // DataSourceHttpRetry: 429 shared throttle retry -> success, non-repeatable 503 skipped,
        // repeated transient failures trip outage breaker, transport error propagates.
        let mock = FakeApi::new(|req, before| {
            if req.url.contains("/throttled") {
                if before == 0 {
                    Ok(with_header(answer(429, &json!({})), "Retry-After", "1"))
                } else {
                    Ok(answer(200, &json!({"ok": true})))
                }
            } else if req.url.contains("/outage") {
                Ok(answer(503, &json!({"err": "down"})))
            } else {
                Err(timed_out())
            }
        });
        let classify = |r: &HttpResponse| -> Option<HttpRetryVerdict> {
            match r.status {
                429 => Some(HttpRetryVerdict::throttled()),
                503 => Some(HttpRetryVerdict::unavailable()),
                _ => None,
            }
        };
        let mut retry = DataSourceHttpRetry::new(mock, classify, "TestProv").without_sleep();
        assert!(format!("{retry:?}").contains("TestProv"));
        let ex = retry
            .exchange(true, true, |_| async {
                Ok(HttpRequest::new(
                    http::Method::GET,
                    "https://api.example.com/throttled".to_string(),
                    Duration::from_secs(5),
                ))
            })
            .await;
        assert!(ex.is_ok());
        if let Ok(ex) = ex {
            assert_eq!(ex.attempts, 2);
            assert_eq!(ex.response.status, 200);
        }

        // Non-repeatable 503 does not retry; 3 failed requests trip outage breaker.
        for _ in 0..HTTP_RETRY_OUTAGE_AFTER_FAILED_REQUESTS {
            let res = retry
                .exchange(false, false, |_| async {
                    Ok(HttpRequest::new(
                        http::Method::POST,
                        "https://api.example.com/outage".to_string(),
                        Duration::from_secs(5),
                    ))
                })
                .await;
            assert!(res.is_ok());
            if let Ok(ex) = res {
                assert_eq!(ex.attempts, 1);
                assert!(busy_of_exchange(
                    &ex,
                    Some("503".to_string()),
                    Utc::now().timestamp_millis()
                )
                .is_some());
            }
        }
        assert!(retry.is_in_outage());
        // Transport error maps to network EngineError.
        let net = retry
            .exchange(true, false, |_| async {
                Ok(HttpRequest::new(
                    http::Method::GET,
                    "https://api.example.com/timeout".to_string(),
                    Duration::from_secs(5),
                ))
            })
            .await;
        assert!(net.is_err());
    }
}
