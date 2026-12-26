//! Requests to Stripe as Node's Stripe provider sends them: stripe-node 10's
//! transport (`packages/Common/node_modules/stripe/lib/StripeResource.js`),
//! with `maxNetworkRetries` 2 as `StripeBillingProvider.ts` sets it, and the
//! provider's own `readPaymentProvider` and `writePaymentProvider`.
//!
//! - A request is tried again, at most twice, half a second apart, when
//!   Stripe never answered, answered 409 or 5xx, or said
//!   `Stripe-Should-Retry: true` (and never when it said `false`). A POST
//!   carries one `Idempotency-Key` through its tries: the caller's, or
//!   `stripe-node-retry-<uuid>`.
//! - Stripe's refusal is read into stripe-node's `StripeError`: its class
//!   (`StripeInvalidRequestError`...), status, code, param and message.
//! - A read ([`StripeApi::read`]) is tried again up to 4 more times on a 429,
//!   a 5xx or no answer, with Node's backoff, and then answers 503 "Could not
//!   reach the payment provider to read payment methods…", which the SaaS E2E
//!   suite waits out (`packages/E2E/Tests/Dashboard/Helpers/Billing.ts`).
//! - A write ([`StripeApi::write`]) is not tried again: it answers 503 when it
//!   could not reach Stripe, and otherwise 400 with Stripe's message.

use chrono::Utc;
use reqwest::header::{CONTENT_TYPE, RETRY_AFTER};
use reqwest::Method;
use serde_json::Value;
use std::future::Future;
use std::time::Duration;
use uuid::Uuid;

use crate::billing::{
    BillingError, PINNED_STRIPE_VERSION, STRIPE_HTTP_TIMEOUT, STRIPE_MAX_NETWORK_RETRIES,
};

/// stripe-node 10's wait before trying a request again: its
/// `_getSleepTimeInMS` gives its 0.5 s floor on both tries, and never reads
/// `Retry-After` (it is handed the header's text, which is never an integer).
pub const STRIPE_NETWORK_RETRY_DELAY_MS: u64 = 500;
/// How many more times a read is tried (Node's `PAYMENT_READ_MAX_RETRIES`).
pub const PAYMENT_READ_MAX_RETRIES: u32 = 4;
/// The longest wait a `Retry-After` asks a read for (Node's
/// `PAYMENT_READ_MAX_RETRY_DELAY_IN_MS`).
pub const PAYMENT_READ_MAX_RETRY_DELAY_MS: u64 = 8000;
/// The shortest wait a `Retry-After` is read as (Node's
/// `RetryAfter.DEFAULT_RETRY_AFTER_MIN_MS`).
const RETRY_AFTER_MIN_MS: u64 = 1000;

/// A refusal or failure from Stripe, as stripe-node throws it (`StripeError`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StripeFailure {
    /// stripe-node's class: `StripeInvalidRequestError`, `StripeAPIError`,
    /// `StripeConnectionError`...
    pub(crate) error_type: &'static str,
    /// Stripe's `error.type` (`invalid_request_error`), stripe-node's `rawType`.
    pub(crate) raw_type: Option<String>,
    /// The HTTP status, when Stripe answered with an error.
    pub(crate) status: Option<u16>,
    /// Stripe's `error.code` (`resource_missing`).
    pub(crate) code: Option<String>,
    /// Stripe's `error.param`: the parameter it refused.
    pub(crate) param: Option<String>,
    /// What went wrong: Stripe's `error.message`, or stripe-node's own words.
    pub(crate) message: String,
    /// The answer's `Retry-After`.
    pub(crate) retry_after: Option<String>,
    /// Whether the request had been sent before, and Stripe had given that try no clear answer.
    pub(crate) was_retried: bool,
}

impl StripeFailure {
    /// A failure stripe-node makes itself, with no answer from Stripe to read.
    fn local(error_type: &'static str, message: String) -> Self {
        Self {
            error_type,
            raw_type: None,
            status: None,
            code: None,
            param: None,
            message,
            retry_after: None,
            was_retried: false,
        }
    }

    /// Whether a read is tried again after it (Node's
    /// `isRetryablePaymentProviderRead`): a 429 or a 5xx, or no answer at all.
    /// Node also retries its own connection error codes (`ECONNRESET`...),
    /// which stripe-node has already made a `StripeConnectionError`.
    pub(crate) fn is_retryable_read(&self) -> bool {
        match self.status {
            Some(status) => status == 429 || status >= 500,
            None => matches!(self.error_type, "StripeConnectionError" | "StripeAPIError"),
        }
    }

    /// Whether Stripe has no such object (Node's `isResourceMissingError`).
    pub(crate) fn is_resource_missing(&self) -> bool {
        self.code.as_deref() == Some("resource_missing")
            && (self.error_type == "StripeInvalidRequestError"
                || self.raw_type.as_deref() == Some("invalid_request_error"))
    }

    /// Whether a subscription was not cancelled because it is gone already.
    pub(crate) fn is_subscription_gone(&self) -> bool {
        self.is_resource_missing() || says_subscription_is_gone(&self.message)
    }

    /// Whether a page's `starting_after` is gone (Node's `isMissingListCursor`).
    pub(crate) fn is_missing_list_cursor(&self) -> bool {
        self.is_resource_missing() && matches!(self.param.as_deref(), None | Some("starting_after"))
    }

    /// Whether Stripe answered before it looked at the request's idempotency key: who asks, and
    /// how often, comes first. Such an answer says nothing of what was sent under the key before.
    pub(crate) fn is_before_the_key(&self) -> bool {
        matches!(self.status, Some(401 | 403 | 429))
    }

    /// Whether Stripe may or may not have done a write it failed (Node's
    /// `StripeBillingProvider.isUsageWriteOutcomeUnknown`): a 409, a 5xx, an
    /// error with a success status, or no answer. Neither does it say what
    /// became of a write whose key it knows from another request, or, before
    /// it looked at the key, of an earlier try.
    pub(crate) fn is_usage_write_outcome_unknown(&self) -> bool {
        if self.is_before_the_key() {
            return self.was_retried;
        }
        if self.error_type == "StripeIdempotencyError" {
            return true;
        }
        match self.status {
            Some(status) => status == 409 || !(400..500).contains(&status),
            None => matches!(self.error_type, "StripeConnectionError" | "StripeAPIError"),
        }
    }

    /// `" (<code>)"` when Stripe gave a code, as Node's 503s add it.
    fn code_suffix(&self) -> String {
        self.code
            .as_deref()
            .filter(|code| !code.is_empty())
            .map(|code| format!(" ({code})"))
            .unwrap_or_default()
    }
}

/// What a request to Stripe answers: its JSON, or stripe-node's error,
/// boxed, as it is large and rare.
pub(crate) type StripeResult<T> = Result<T, Box<StripeFailure>>;

/// A Stripe error a call hands on untranslated, as Node's calls throw
/// stripe-node's: its status (0 without one) and message.
impl From<Box<StripeFailure>> for BillingError {
    fn from(failure: Box<StripeFailure>) -> Self {
        BillingError::StripeApi {
            status: failure.status.unwrap_or(0),
            message: failure.message,
        }
    }
}

/// What a read can fail with: stripe-node's error, which the caller may
/// read (a missing object, a missing page cursor), or Node's 503.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CallError {
    /// Stripe's refusal, untranslated.
    Stripe(Box<StripeFailure>),
    /// An error Node's code throws (an `Exception`).
    Billing(BillingError),
}

impl From<CallError> for BillingError {
    fn from(error: CallError) -> Self {
        match error {
            CallError::Stripe(failure) => failure.into(),
            CallError::Billing(error) => error,
        }
    }
}

/// Stripe as the provider asks it: the HTTP client, the API base, the secret
/// key, and the unit tests shrink waits with.
#[derive(Clone, Copy)]
pub(crate) struct StripeApi<'a> {
    pub(crate) client: &'a reqwest::Client,
    pub(crate) base: &'a str,
    pub(crate) key: &'a str,
    /// Milliseconds a second of waiting lasts (1000 outside tests).
    pub(crate) retry_scale_ms: u64,
}

impl StripeApi<'_> {
    /// `GET path`, with `params` in the query.
    pub(crate) async fn get(&self, path: &str, params: &[(&str, &str)]) -> StripeResult<Value> {
        self.send(Method::GET, path, params, None).await
    }

    /// `DELETE path`, with `params` in the query.
    pub(crate) async fn delete(&self, path: &str, params: &[(&str, &str)]) -> StripeResult<Value> {
        self.send(Method::DELETE, path, params, None).await
    }

    /// `POST path`, with `params` as its form, under `idempotency_key` or a
    /// key of its own.
    pub(crate) async fn post(
        &self,
        path: &str,
        params: &[(&str, &str)],
        idempotency_key: Option<&str>,
    ) -> StripeResult<Value> {
        let key = idempotency_key
            .map(str::to_string)
            .unwrap_or_else(|| format!("stripe-node-retry-{}", Uuid::new_v4()));
        self.send(Method::POST, path, params, Some(key)).await
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        params: &[(&str, &str)],
        idempotency_key: Option<String>,
    ) -> StripeResult<Value> {
        let encoded = encode_params(params);
        let in_query = method != Method::POST;
        let mut url = format!("{}{path}", self.base);
        if in_query && !encoded.is_empty() {
            url.push('?');
            url.push_str(&encoded);
        }
        let mut retries = 0;
        loop {
            let mut request = self
                .client
                .request(method.clone(), &url)
                .bearer_auth(self.key)
                .header("Stripe-Version", PINNED_STRIPE_VERSION);
            if let Some(key) = &idempotency_key {
                request = request.header("Idempotency-Key", key);
            }
            if !in_query {
                request = request
                    .header(CONTENT_TYPE, "application/x-www-form-urlencoded")
                    .body(encoded.clone());
            }
            let outcome = request.send().await;
            let again = retries < STRIPE_MAX_NETWORK_RETRIES
                && match &outcome {
                    Ok(answer) => is_retryable_answer(
                        answer.status().as_u16(),
                        answer
                            .headers()
                            .get("stripe-should-retry")
                            .and_then(|value| value.to_str().ok()),
                    ),
                    Err(_) => true,
                };
            if again {
                retries += 1;
                tokio::time::sleep(self.scaled(STRIPE_NETWORK_RETRY_DELAY_MS)).await;
                continue;
            }
            return match outcome {
                Ok(answer) => read_answer(answer).await.map_err(|mut failure| {
                    failure.was_retried = retries > 0;
                    failure
                }),
                Err(error) => Err(Box::new(connection_failure(&error, retries))),
            };
        }
    }

    /// Node's `readPaymentProvider`: `read`, tried again on a 429, a 5xx or
    /// no answer, up to [`PAYMENT_READ_MAX_RETRIES`] more times, and then
    /// Node's 503. Any other refusal is handed on as Stripe gave it.
    pub(crate) async fn read<T, F, Fut>(&self, read: F) -> Result<T, CallError>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = StripeResult<T>>,
    {
        let mut attempt = 0;
        loop {
            let failure = match read().await {
                Ok(value) => return Ok(value),
                Err(failure) => failure,
            };
            if !failure.is_retryable_read() {
                return Err(CallError::Stripe(failure));
            }
            if attempt >= PAYMENT_READ_MAX_RETRIES {
                tracing::error!(error = ?failure, "could not read from the payment provider");
                return Err(CallError::Billing(BillingError::ServiceUnavailable(format!(
                    "Could not reach the payment provider to read payment methods{}. Please try again.",
                    failure.code_suffix()
                ))));
            }
            let wait = read_retry_delay_ms(
                attempt,
                retry_after_ms(failure.retry_after.as_deref()),
                rand::random::<f64>(),
            );
            tokio::time::sleep(self.scaled(wait)).await;
            attempt += 1;
        }
    }

    /// Node's `writePaymentProvider`: `write`, once. Failing to reach Stripe
    /// answers 503 "Could not reach the payment provider to `<action>`…";
    /// any other refusal answers 400 with Stripe's message.
    pub(crate) async fn write<T>(
        &self,
        action: &str,
        write: impl Future<Output = StripeResult<T>>,
    ) -> Result<T, BillingError> {
        write.await.map_err(|failure| {
            tracing::error!(error = ?failure, "could not write to the payment provider");
            if failure.is_retryable_read() {
                return BillingError::ServiceUnavailable(format!(
                    "Could not reach the payment provider to {action}{}. Please try again.",
                    failure.code_suffix()
                ));
            }
            let message = failure.message.trim();
            BillingError::BadData(if message.is_empty() {
                format!("Could not {action}. Please try again.")
            } else {
                message.to_string()
            })
        })
    }

    /// `ms` of waiting, at the scale tests set.
    fn scaled(&self, ms: u64) -> Duration {
        Duration::from_millis(ms.saturating_mul(self.retry_scale_ms) / 1000)
    }
}

/// Whether stripe-node tries an answer's request again (`_shouldRetry`, with
/// tries left): as `Stripe-Should-Retry` says, else on a 409 or a 5xx.
fn is_retryable_answer(status: u16, should_retry: Option<&str>) -> bool {
    match should_retry {
        Some("false") => false,
        Some("true") => true,
        _ => status == 409 || status >= 500,
    }
}

/// stripe-node's reading of an answer (`_jsonResponseHandler`): JSON with an
/// `error` is a refusal, any other JSON is the answer, whatever its status,
/// and anything else is a `StripeAPIError`.
async fn read_answer(answer: reqwest::Response) -> StripeResult<Value> {
    let status = answer.status().as_u16();
    let retry_after = answer
        .headers()
        .get(RETRY_AFTER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_string);
    let text = answer.text().await.unwrap_or_default();
    let Ok(body) = serde_json::from_str::<Value>(&text) else {
        return Err(Box::new(StripeFailure::local(
            "StripeAPIError",
            "Invalid JSON received from the Stripe API".to_string(),
        )));
    };
    match read_refusal(status, retry_after, &body) {
        Some(failure) => Err(Box::new(failure)),
        None => Ok(body),
    }
}

/// The refusal an answer's JSON holds, when it holds one: stripe-node's
/// class by the status (401, 403, 429) or else by Stripe's `error.type`. An
/// OAuth refusal names its type in `error` and its words in
/// `error_description`.
fn read_refusal(status: u16, retry_after: Option<String>, body: &Value) -> Option<StripeFailure> {
    let error = body.get("error").filter(|error| !error.is_null())?;
    let text = |value: &Value| value.as_str().map(str::to_string);
    let (raw_type, message, code, param) = match error.as_str() {
        Some(kind) => (
            Some(kind.to_string()),
            text(&body["error_description"]),
            None,
            None,
        ),
        None => (
            text(&error["type"]),
            text(&error["message"]),
            text(&error["code"]),
            text(&error["param"]),
        ),
    };
    let error_type = match (status, raw_type.as_deref()) {
        (401, _) => "StripeAuthenticationError",
        (403, _) => "StripePermissionError",
        (429, _) => "StripeRateLimitError",
        (_, Some("card_error")) => "StripeCardError",
        (_, Some("invalid_request_error")) => "StripeInvalidRequestError",
        (_, Some("api_error")) => "StripeAPIError",
        (_, Some("authentication_error")) => "StripeAuthenticationError",
        (_, Some("rate_limit_error")) => "StripeRateLimitError",
        (_, Some("idempotency_error")) => "StripeIdempotencyError",
        (_, Some("invalid_grant")) => "StripeInvalidGrantError",
        _ => "StripeUnknownError",
    };
    Some(StripeFailure {
        error_type,
        raw_type,
        status: Some(status),
        code,
        param,
        message: message.unwrap_or_default(),
        retry_after,
        was_retried: false,
    })
}

/// stripe-node's `StripeConnectionError` once its tries are spent.
fn connection_failure(error: &reqwest::Error, retries: usize) -> StripeFailure {
    // stripe-node leaves the retries out of the words when it made none,
    // which a request here, always tried twice more, never is.
    let message = if error.is_timeout() {
        format!(
            "Request aborted due to timeout being reached ({}ms)",
            STRIPE_HTTP_TIMEOUT.as_millis()
        )
    } else {
        format!(
            "An error occurred with our connection to Stripe. Request was retried {retries} times."
        )
    };
    StripeFailure::local("StripeConnectionError", message)
}

/// Node's wait before trying a read again (`getPaymentReadRetryDelay`): a
/// second doubled at each try, with up to half again of `jitter` (0 to 1);
/// with a `Retry-After`, at least that, and at most 8 s.
pub(crate) fn read_retry_delay_ms(attempt: u32, retry_after_ms: Option<u64>, jitter: f64) -> u64 {
    let backoff = (1000.0 * 2f64.powi(attempt as i32) * (1.0 + jitter / 2.0)).round() as u64;
    match retry_after_ms {
        Some(wait) => backoff.max(wait).min(PAYMENT_READ_MAX_RETRY_DELAY_MS),
        None => backoff,
    }
}

/// A `Retry-After` as Node's `RetryAfter.msFromHeaders` reads it for a read:
/// seconds or an HTTP date, at least 1 s and at most 8 s.
pub(crate) fn retry_after_ms(header: Option<&str>) -> Option<u64> {
    let wait = ou_http_kit::client::parse_retry_after(
        header?,
        Utc::now(),
        Duration::from_millis(PAYMENT_READ_MAX_RETRY_DELAY_MS),
    )?;
    Some((wait.as_millis() as u64).max(RETRY_AFTER_MIN_MS))
}

/// `params` as stripe-node writes a form (`qs.stringify`, with `[` and `]`
/// left as they are): each key and value percent-encoded but for RFC 3986's
/// unreserved characters, in order.
pub(crate) fn encode_params(params: &[(&str, &str)]) -> String {
    params
        .iter()
        .map(|(key, value)| {
            format!(
                "{}={}",
                percent_encode(key, b"-._~"),
                percent_encode(value, b"-._~")
            )
        })
        .collect::<Vec<_>>()
        .join("&")
        .replace("%5B", "[")
        .replace("%5D", "]")
}

/// An id as stripe-node writes it into a path (`encodeURIComponent`).
pub(crate) fn encode_path_segment(segment: &str) -> String {
    percent_encode(segment, b"-._~!'()*")
}

fn percent_encode(text: &str, unreserved: &[u8]) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || unreserved.contains(&byte) {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// An object's id, as Node reads a field that is an id or an expanded object
/// (`typeof x === "string" ? x : x?.id`); `None` when it is empty.
pub(crate) fn id_of(value: &Value) -> Option<&str> {
    value
        .as_str()
        .or_else(|| value["id"].as_str())
        .filter(|id| !id.is_empty())
}

/// Whether Stripe's words for a cancel it refused say that the subscription is gone already.
pub(crate) fn says_subscription_is_gone(message: &str) -> bool {
    message.contains("No such subscription") || message.contains("already been canceled")
}

/// A list answer's `data`.
pub(crate) fn list_data(list: &Value) -> &[Value] {
    list["data"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn failure(error_type: &'static str, status: Option<u16>, code: Option<&str>) -> StripeFailure {
        StripeFailure {
            error_type,
            raw_type: None,
            status,
            code: code.map(str::to_string),
            param: None,
            message: String::new(),
            retry_after: None,
            was_retried: false,
        }
    }

    #[test]
    fn forms_are_written_as_stripe_node_writes_them() {
        assert_eq!(
            encode_params(&[
                ("items[0][id]", "si_1"),
                ("items[0][quantity]", "3"),
                ("default_payment_method", ""),
                ("note", "a b&c=d/é~"),
            ]),
            "items[0][id]=si_1&items[0][quantity]=3&default_payment_method=&note=a%20b%26c%3Dd%2F%C3%A9~"
        );
        assert_eq!(encode_params(&[]), "");
        assert_eq!(encode_path_segment("cus_1 /?(x)*"), "cus_1%20%2F%3F(x)*");
    }

    #[test]
    fn answers_are_retried_as_stripe_node_retries_them() {
        assert!(is_retryable_answer(409, None));
        assert!(is_retryable_answer(500, None));
        assert!(is_retryable_answer(503, Some("maybe")));
        assert!(!is_retryable_answer(500, Some("false")));
        assert!(is_retryable_answer(400, Some("true")));
        assert!(!is_retryable_answer(400, None));
        assert!(!is_retryable_answer(429, None));
    }

    #[test]
    fn refusals_are_read_into_stripe_nodes_classes() {
        let refusal = |status: u16, kind: &str| {
            read_refusal(
                status,
                None,
                &json!({"error": {"type": kind, "message": "m", "code": "c", "param": "p"}}),
            )
            .map(|failure| failure.error_type)
        };
        let cases = [
            (401, "invalid_request_error", "StripeAuthenticationError"),
            (400, "authentication_error", "StripeAuthenticationError"),
            (403, "invalid_request_error", "StripePermissionError"),
            (403, "authentication_error", "StripePermissionError"),
            (429, "invalid_request_error", "StripeRateLimitError"),
            (400, "rate_limit_error", "StripeRateLimitError"),
            (402, "card_error", "StripeCardError"),
            (404, "invalid_request_error", "StripeInvalidRequestError"),
            (500, "api_error", "StripeAPIError"),
            (400, "idempotency_error", "StripeIdempotencyError"),
            (400, "invalid_grant", "StripeInvalidGrantError"),
            (400, "something_new", "StripeUnknownError"),
        ];
        for (status, kind, class) in cases {
            assert_eq!(refusal(status, kind), Some(class), "{status} {kind}");
        }

        let read = read_refusal(
            404,
            Some("2".into()),
            &json!({"error": {"type": "invalid_request_error", "message": "No such customer", "code": "resource_missing", "param": "id"}}),
        );
        assert_eq!(
            read,
            Some(StripeFailure {
                error_type: "StripeInvalidRequestError",
                raw_type: Some("invalid_request_error".into()),
                status: Some(404),
                code: Some("resource_missing".into()),
                param: Some("id".into()),
                message: "No such customer".into(),
                retry_after: Some("2".into()),
                was_retried: false,
            })
        );

        // An OAuth refusal names its type in `error`.
        let oauth = read_refusal(
            400,
            None,
            &json!({"error": "invalid_grant", "error_description": "expired"}),
        );
        assert_eq!(
            oauth.map(|f| (f.error_type, f.message)),
            Some(("StripeInvalidGrantError", "expired".to_string()))
        );
        // No `error`, or a null one: the answer, whatever its status.
        assert_eq!(read_refusal(500, None, &json!({"id": "x"})), None);
        assert_eq!(read_refusal(400, None, &json!({"error": null})), None);
        // An error without words has none.
        let wordless = read_refusal(400, None, &json!({"error": {"type": "api_error"}}));
        assert_eq!(wordless.map(|f| f.message), Some(String::new()));
    }

    #[test]
    fn failures_say_whether_to_try_again_and_what_they_mean() {
        let cases = [
            (
                failure("StripeRateLimitError", Some(429), None),
                true,
                false,
            ),
            (failure("StripeAPIError", Some(500), None), true, true),
            (
                failure("StripeInvalidRequestError", Some(409), None),
                false,
                true,
            ),
            (failure("StripeCardError", Some(402), None), false, false),
            (
                failure("StripeIdempotencyError", Some(400), None),
                false,
                true,
            ),
            (failure("StripeUnknownError", Some(200), None), false, true),
            (failure("StripeConnectionError", None, None), true, true),
            (failure("StripeAPIError", None, None), true, true),
            (failure("StripeUnknownError", None, None), false, false),
        ];
        for (failure, retryable, outcome_unknown) in cases {
            assert_eq!(failure.is_retryable_read(), retryable, "{failure:?}");
            assert_eq!(
                failure.is_usage_write_outcome_unknown(),
                outcome_unknown,
                "{failure:?}"
            );
        }
        // Who asks, and how often, is looked at before the key: such an answer does not say what
        // became of an earlier try.
        for status in [401, 403, 429] {
            let mut turned_away = failure("StripeRateLimitError", Some(status), None);
            assert!(!turned_away.is_usage_write_outcome_unknown(), "{status}");
            turned_away.was_retried = true;
            assert!(turned_away.is_usage_write_outcome_unknown(), "{status}");
        }

        let mut missing = failure(
            "StripeInvalidRequestError",
            Some(404),
            Some("resource_missing"),
        );
        assert!(missing.is_resource_missing());
        assert!(missing.is_missing_list_cursor());
        missing.param = Some("starting_after".into());
        assert!(missing.is_missing_list_cursor());
        missing.param = Some("customer".into());
        assert!(!missing.is_missing_list_cursor());
        let mut raw_typed = failure("StripeUnknownError", Some(404), Some("resource_missing"));
        assert!(!raw_typed.is_resource_missing());
        raw_typed.raw_type = Some("invalid_request_error".into());
        assert!(raw_typed.is_resource_missing());
        assert!(
            !failure("StripeInvalidRequestError", Some(404), Some("other")).is_resource_missing()
        );

        assert_eq!(
            failure("x", None, Some("rate_limit")).code_suffix(),
            " (rate_limit)"
        );
        assert_eq!(failure("x", None, Some("")).code_suffix(), "");
        assert_eq!(failure("x", None, None).code_suffix(), "");

        let mut answered = failure("StripeCardError", Some(402), None);
        answered.message = "Your card was declined.".into();
        assert_eq!(
            BillingError::from(CallError::Stripe(Box::new(answered))),
            BillingError::StripeApi {
                status: 402,
                message: "Your card was declined.".into(),
            }
        );
        assert_eq!(
            BillingError::from(Box::new(failure("StripeConnectionError", None, None))),
            BillingError::StripeApi {
                status: 0,
                message: String::new(),
            }
        );
        assert_eq!(
            BillingError::from(CallError::Billing(BillingError::NotEnabled)),
            BillingError::NotEnabled
        );
    }

    #[test]
    fn reads_wait_as_node_waits() {
        // A second, doubled at each try, with up to half again of jitter.
        assert_eq!(read_retry_delay_ms(0, None, 0.0), 1000);
        assert_eq!(read_retry_delay_ms(0, None, 1.0), 1500);
        assert_eq!(read_retry_delay_ms(1, None, 0.5), 2500);
        assert_eq!(read_retry_delay_ms(3, None, 1.0), 12000);
        // A Retry-After is waited at least, and no wait is past 8 s then.
        assert_eq!(read_retry_delay_ms(0, Some(3000), 0.0), 3000);
        assert_eq!(read_retry_delay_ms(2, Some(1000), 0.0), 4000);
        assert_eq!(read_retry_delay_ms(3, Some(1000), 1.0), 8000);

        assert_eq!(retry_after_ms(None), None);
        assert_eq!(retry_after_ms(Some("soon")), None);
        assert_eq!(retry_after_ms(Some("0")), Some(1000));
        assert_eq!(retry_after_ms(Some("3")), Some(3000));
        assert_eq!(retry_after_ms(Some("120")), Some(8000));
        assert_eq!(
            retry_after_ms(Some("Wed, 21 Oct 2015 07:28:00 GMT")),
            Some(1000)
        );
    }

    #[test]
    fn ids_and_lists_are_read_as_node_reads_them() {
        assert_eq!(id_of(&json!("pm_1")), Some("pm_1"));
        assert_eq!(id_of(&json!({"id": "pm_2"})), Some("pm_2"));
        assert_eq!(id_of(&json!("")), None);
        assert_eq!(id_of(&json!(null)), None);
        assert_eq!(list_data(&json!({"data": [1, 2]})).len(), 2);
        assert!(list_data(&json!({})).is_empty());
    }

    #[tokio::test]
    async fn a_request_that_times_out_says_so_as_stripe_node_does() -> TestResult {
        // A listener that never answers.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let client = reqwest::Client::builder()
            .timeout(Duration::from_millis(20))
            .build()?;
        let api = StripeApi {
            client: &client,
            base: &format!("http://{address}/v1"),
            key: concat!("sk_", "test_unused"),
            retry_scale_ms: 1,
        };
        let failed = api.get("/customers/cus_1", &[]).await;
        assert_eq!(
            failed,
            Err(Box::new(StripeFailure::local(
                "StripeConnectionError",
                "Request aborted due to timeout being reached (20000ms)".to_string(),
            )))
        );
        drop(listener);
        Ok(())
    }

    #[tokio::test]
    async fn a_refused_connection_is_tried_twice_more_and_says_so() -> TestResult {
        // A port nothing listens on any more.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        drop(listener);
        let client = reqwest::Client::new();
        let api = StripeApi {
            client: &client,
            base: &format!("http://{address}/v1"),
            key: concat!("sk_", "test_unused"),
            retry_scale_ms: 1,
        };
        assert_eq!(
            api.get("/customers/cus_1", &[]).await,
            Err(Box::new(StripeFailure::local(
                "StripeConnectionError",
                "An error occurred with our connection to Stripe. Request was retried 2 times."
                    .to_string(),
            )))
        );
        Ok(())
    }
}
