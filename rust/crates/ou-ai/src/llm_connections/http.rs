//! One request to a provider's API, the way every connection client makes it (Node's
//! `LlmProviderHttp`): through the connector transport - the guarded one on a server
//! (`ou_security_connectors::transport::GuardedTransport`, Node's `DataSourceHttpFetch`), a fake
//! provider in tests - held to a time of its own, and answered as a JSON object or an
//! [`LlmProviderError`] that names the provider and the step and carries no secret.

use std::time::Duration;

use http::Method;
use ou_security_connectors::{ConnectorTransport, HttpRequest};
use serde_json::{Map, Value};

use super::error::{FailureKind, LlmProviderError};

/// How long a request may take unless the caller says (`LLM_PROVIDER_DEFAULT_TIMEOUT_IN_MS`).
pub const LLM_PROVIDER_DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// What a request is, for its error and its redaction.
#[derive(Debug, Clone, Copy)]
pub struct Step<'a> {
    /// What the request is for: "usage report request".
    pub step: &'a str,
    /// The provider's title: "OpenAI".
    pub provider_title: &'a str,
    /// The connection's secrets, removed from any error text.
    pub secret_values: &'a [String],
}

/// A query string with repeated keys in the order given, empty values left out
/// (`buildQueryString`): `group_by[]=model&group_by[]=project_id`.
pub fn build_query_string(params: &[(&str, String)]) -> String {
    params
        .iter()
        .filter(|(_, value)| !value.is_empty())
        .map(|(key, value)| {
            format!(
                "{}={}",
                encode_uri_component(key),
                encode_uri_component(value)
            )
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// JavaScript's `encodeURIComponent`.
pub fn encode_uri_component(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z'
            | b'a'..=b'z'
            | b'0'..=b'9'
            | b'-'
            | b'_'
            | b'.'
            | b'!'
            | b'~'
            | b'*'
            | b'\''
            | b'('
            | b')' => out.push(char::from(byte)),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// `GET url` with `headers`, answered as a JSON object (`LlmProviderHttp.requestJson`).
///
/// # Errors
///
/// The provider's refusal, an answer that is no JSON object, or no answer at all, as an
/// [`LlmProviderError`].
pub async fn get_json(
    transport: &dyn ConnectorTransport,
    url: &str,
    headers: &[(&str, String)],
    timeout: Option<Duration>,
    step: Step<'_>,
) -> Result<Map<String, Value>, LlmProviderError> {
    request_json(transport, Method::GET, url, headers, None, timeout, step).await
}

/// `POST url` with `headers` and a form of `fields` (`formUrlEncoded`), answered as a JSON
/// object.
///
/// # Errors
///
/// As [`get_json`].
pub async fn post_form_json(
    transport: &dyn ConnectorTransport,
    url: &str,
    headers: &[(&str, String)],
    fields: &[(&str, &str)],
    timeout: Option<Duration>,
    step: Step<'_>,
) -> Result<Map<String, Value>, LlmProviderError> {
    request_json(
        transport,
        Method::POST,
        url,
        headers,
        Some(fields),
        timeout,
        step,
    )
    .await
}

/// One request, answered as a JSON object (`LlmProviderHttp.requestJson`).
async fn request_json(
    transport: &dyn ConnectorTransport,
    method: Method,
    url: &str,
    headers: &[(&str, String)],
    form: Option<&[(&str, &str)]>,
    timeout: Option<Duration>,
    step: Step<'_>,
) -> Result<Map<String, Value>, LlmProviderError> {
    let timeout = timeout
        .filter(|timeout| !timeout.is_zero())
        .unwrap_or(LLM_PROVIDER_DEFAULT_TIMEOUT);
    let mut request = HttpRequest::new(method, url, timeout);
    for (name, value) in headers {
        request = request.header(name, value.clone());
    }
    if let Some(fields) = form {
        request = request.form(fields);
    }
    send_json(transport, request, step).await
}

/// A request already made, sent and answered as a JSON object, held to its own timeout.
///
/// # Errors
///
/// As [`get_json`].
pub async fn send_json(
    transport: &dyn ConnectorTransport,
    request: HttpRequest,
    step: Step<'_>,
) -> Result<Map<String, Value>, LlmProviderError> {
    let timeout = request.timeout;
    // A transport that never settles cannot pin a read: a deadline of its own.
    let answer =
        tokio::time::timeout(timeout + Duration::from_secs(1), transport.send(request)).await;
    let response = match answer {
        Err(_) => {
            return Err(LlmProviderError::new(
                &format!(
                    "{} {} timed out after {} seconds.",
                    step.provider_title,
                    step.step,
                    timeout.as_secs()
                ),
                FailureKind::Unavailable,
                step.secret_values,
            ))
        }
        Ok(Err(error)) => {
            return Err(LlmProviderError::unreachable(
                step.provider_title,
                step.step,
                &error.message,
                step.secret_values,
            ))
        }
        Ok(Ok(response)) => response,
    };
    if !response.is_success() {
        return Err(LlmProviderError::from_http(
            step.provider_title,
            step.step,
            response.status,
            &response.body_text,
            step.secret_values,
        ));
    }
    match serde_json::from_str::<Value>(&response.body_text) {
        Ok(Value::Object(object)) => Ok(object),
        _ => {
            let mut error = LlmProviderError::new(
                &format!(
                    "{} {} returned a response that is not a JSON object (HTTP {}).",
                    step.provider_title, step.step, response.status
                ),
                FailureKind::Other,
                step.secret_values,
            );
            error.status_code = Some(response.status);
            Err(error)
        }
    }
}

/// The object `value` holds; an empty one for anything else (`readObject`).
pub fn read_object(value: Option<&Value>) -> Map<String, Value> {
    value
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default()
}

/// The array `value` holds; none for anything else (`readArray`).
pub fn read_array(value: Option<&Value>) -> &[Value] {
    value.and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// A provider's admin API, as a client of a connection reads it: where it is, what every request
/// carries, how long one may take, and how many were made.
pub struct ProviderClient<'a> {
    /// The transport.
    pub transport: &'a dyn ConnectorTransport,
    /// The API's base: `https://api.openai.com/v1`.
    pub base_url: String,
    /// What every request carries: the key, the API's version.
    pub headers: Vec<(&'static str, String)>,
    /// How long a request may take; the default when none.
    pub timeout: Option<Duration>,
    /// The provider's title, in errors.
    pub provider_title: &'static str,
    /// The connection's secrets, removed from any error text.
    pub secret_values: Vec<String>,
    /// The requests made so far.
    pub requests: usize,
}

/// A client holds its key in its headers: only where it reads and how much it read is printed.
impl std::fmt::Debug for ProviderClient<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderClient")
            .field("base_url", &self.base_url)
            .field("provider_title", &self.provider_title)
            .field("timeout", &self.timeout)
            .field("requests", &self.requests)
            .finish_non_exhaustive()
    }
}

impl ProviderClient<'_> {
    /// `GET path?query`, as a JSON object.
    ///
    /// # Errors
    ///
    /// The request's failure.
    pub async fn get(
        &mut self,
        path: &str,
        query: &str,
        step: &str,
    ) -> Result<Map<String, Value>, LlmProviderError> {
        self.requests += 1;
        let url = if query.is_empty() {
            format!("{}{path}", self.base_url)
        } else {
            format!("{}{path}?{query}", self.base_url)
        };
        let headers: Vec<(&str, String)> = self
            .headers
            .iter()
            .map(|(name, value)| (*name, value.clone()))
            .collect();
        get_json(
            self.transport,
            &url,
            &headers,
            self.timeout,
            Step {
                step,
                provider_title: self.provider_title,
                secret_values: &self.secret_values,
            },
        )
        .await
    }

    /// Pages of report buckets - `{ data: [...], has_more, next_page }` followed with `page` -
    /// at most `max_pages`, so a broken cursor cannot loop forever (`listPagedBuckets`,
    /// `listReportBuckets`).
    ///
    /// # Errors
    ///
    /// A page's failure.
    pub async fn list_report_buckets(
        &mut self,
        path: &str,
        params: &[(&str, String)],
        max_pages: usize,
        step: &str,
    ) -> Result<Vec<Map<String, Value>>, LlmProviderError> {
        let mut buckets = Vec::new();
        let mut page = String::new();
        for _ in 0..max_pages {
            let mut query: Vec<(&str, String)> = params.to_vec();
            query.push(("page", page.clone()));
            let response = self.get(path, &build_query_string(&query), step).await?;
            for bucket in read_array(response.get("data")) {
                buckets.push(bucket.as_object().cloned().unwrap_or_default());
            }
            let next = response
                .get("next_page")
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if response.get("has_more") != Some(&Value::Bool(true))
                || next.is_empty()
                || next == page
            {
                return Ok(buckets);
            }
            page = next.to_string();
        }
        Ok(buckets)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_query_keeps_repeated_keys_in_order_and_leaves_empty_ones_out() {
        assert_eq!(
            build_query_string(&[
                ("group_by[]", "model".to_string()),
                ("group_by[]", "project_id".to_string()),
                ("page", String::new()),
                ("starting_at", "2026-12-10T00:00:00.000Z".to_string()),
            ]),
            "group_by%5B%5D=model&group_by%5B%5D=project_id&starting_at=2026-12-10T00%3A00%3A00.000Z"
        );
    }
}

#[cfg(test)]
#[path = "http_tests.rs"]
mod coverage_tests;
