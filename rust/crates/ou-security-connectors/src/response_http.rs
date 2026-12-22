//! The requests that act on a product rather than read its records (`Response/ResponseHttp.ts`):
//! here, what a connection's test asks to find out whether it may block.

use crate::redaction::{redact_text, safe_body, scrub};
use crate::transport::{ConnectorTransport, HttpRequest, HttpResponse, MAX_QUOTED_BODY_LENGTH};
use crate::ConnectorError;
use chrono::{DateTime, Utc};
use http::Method;
use ou_security::log_parsers::js::{js_len, js_prefix};
use serde_json::Value;
use std::time::Duration;

/// How long one of them may take (`RESPONSE_ACTION_TIMEOUT_IN_MS`).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

/// Sends `request`, which is `step`, and hands back the answer whatever its status.
///
/// # Errors
///
/// When none came back, said without `secrets`.
pub async fn send(
    transport: &dyn ConnectorTransport,
    request: HttpRequest,
    step: &str,
    secrets: &[&str],
) -> Result<HttpResponse, ConnectorError> {
    transport.send(request).await.map_err(|error| {
        ConnectorError::new(format!(
            "{step} could not be completed: {}",
            scrub(&redact_text(&error.to_string()), secrets)
        ))
    })
}

/// The error `response` is to `step`, with `hint` when there is something to do about it.
pub fn failure(
    step: &str,
    response: &HttpResponse,
    secrets: &[&str],
    hint: Option<&str>,
) -> ConnectorError {
    let body = safe_body(response, secrets);
    let said = match body.as_str() {
        "" => "(empty body)".to_owned(),
        body if js_len(body) > MAX_QUOTED_BODY_LENGTH => {
            format!("{}…", js_prefix(body, MAX_QUOTED_BODY_LENGTH))
        }
        body => body.to_owned(),
    };
    let hint = hint.map(|hint| format!(" {hint}")).unwrap_or_default();
    ConnectorError::new(format!(
        "{step} failed (HTTP {}): {said}{hint}",
        response.status
    ))
    .with_status(response.status)
}

/// A wait in words: `1 second`, `30 seconds`, `5 minutes` (`describeWait`).
pub fn describe_wait(seconds: f64) -> String {
    if seconds < 120.0 {
        match seconds.ceil().max(1.0) as u64 {
            1 => "1 second".to_owned(),
            seconds => format!("{seconds} seconds"),
        }
    } else {
        format!("{} minutes", (seconds / 60.0).ceil() as u64)
    }
}

/// A count as people read one: `12,345`.
pub fn count_in_words(count: usize) -> String {
    let digits = count.to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push(',');
        }
        grouped.push(digit);
    }
    grouped
}

/// Requests an OAuth2 access token via form POST and extracts a non-empty `access_token`.
///
/// # Errors
///
/// Returns a redacted `ConnectorError` on transport failure, non-2xx response, or missing token.
pub async fn request_oauth_token(
    transport: &dyn ConnectorTransport,
    url: String,
    form: &[(&str, &str)],
    step: &str,
    secrets: &[&str],
) -> Result<String, ConnectorError> {
    let request = HttpRequest::new(Method::POST, url, REQUEST_TIMEOUT)
        .header("Accept", "application/json")
        .form(form);
    let response = send(transport, request, step, secrets).await?;
    if !response.is_success() {
        return Err(failure(step, &response, secrets, None));
    }
    serde_json::from_str::<Value>(&response.body_text)
        .ok()
        .and_then(|v| {
            v.get("access_token")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .filter(|t| !t.is_empty())
        .ok_or_else(|| ConnectorError::new(format!("{step} returned no access_token.")))
}

/// Sends a Bearer-authenticated JSON request using [`REQUEST_TIMEOUT`] and redacts `secrets`.
///
/// # Errors
///
/// Returns a redacted `ConnectorError` on transport failure.
pub async fn send_bearer_json(
    transport: &dyn ConnectorTransport,
    step: &str,
    method: Method,
    url: String,
    token: &str,
    body: Option<String>,
    secrets: &[&str],
) -> Result<HttpResponse, ConnectorError> {
    let mut request = HttpRequest::new(method, url, REQUEST_TIMEOUT)
        .header("Authorization", format!("Bearer {token}"))
        .header("Accept", "application/json");
    if let Some(payload) = body {
        request = request.json(payload);
    }
    send(transport, request, step, secrets).await
}

/// Reads CrowdStrike Falcon's `X-RateLimit-RetryAfter` Unix-epoch header as a human wait duration.
pub fn falcon_retry_after_wait(response: &HttpResponse, now: DateTime<Utc>) -> Option<String> {
    let raw = response.header("x-ratelimit-retryafter")?;
    let epoch_secs = raw.trim().parse::<f64>().ok()?;
    if !epoch_secs.is_finite() || epoch_secs <= 0.0 {
        return None;
    }
    let wait = (epoch_secs - (now.timestamp_millis() as f64 / 1000.0)).max(1.0);
    Some(describe_wait(wait))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{answer, timed_out, with_header, FakeApi};
    use serde_json::json;
    use std::collections::BTreeMap;

    #[test]
    fn counts_and_waits_are_written_for_people() {
        for (count, words) in [
            (0, "0"),
            (999, "999"),
            (1000, "1,000"),
            (1_234_567, "1,234,567"),
        ] {
            assert_eq!(count_in_words(count), words);
        }
        assert_eq!(describe_wait(0.2), "1 second");
        assert_eq!(describe_wait(29.2), "30 seconds");
        assert_eq!(describe_wait(119.0), "119 seconds");
        assert_eq!(describe_wait(121.0), "3 minutes");
    }

    #[tokio::test]
    async fn send_failure_and_oauth_helpers_scrub_secrets_and_parse_retry_after() {
        let api = FakeApi::new(|req, _| {
            if req.url.contains("/err") {
                return Err(crate::transport::TransportError::new(
                    "connect failed with super-secret-value",
                ));
            }
            if req.url.contains("/token-401") {
                return Ok(answer(401, &json!({ "error": "bad super-secret-value" })));
            }
            if req.url.contains("/token-empty") {
                return Ok(answer(200, &json!({ "access_token": "" })));
            }
            if req.url.contains("/token-ok") {
                return Ok(answer(200, &json!({ "access_token": "tok-123" })));
            }
            Err(timed_out())
        });

        let err = send(
            api.as_ref(),
            HttpRequest::new(Method::GET, "https://example.test/err", REQUEST_TIMEOUT),
            "Test step",
            &["super-secret-value"],
        )
        .await
        .err();
        let msg = err.map(|e| e.message().to_owned()).unwrap_or_default();
        assert!(msg.contains("Test step could not be completed"));
        assert!(!msg.contains("super-secret-value"));

        let empty_resp = HttpResponse::new(500, String::new(), BTreeMap::new());
        assert!(failure("Step", &empty_resp, &[], None)
            .message()
            .contains("(empty body)"));

        let huge_resp = HttpResponse::new(502, "x".repeat(4000), BTreeMap::new());
        assert!(failure("Step", &huge_resp, &[], Some("Check config."))
            .message()
            .contains("Check config."));

        assert!(request_oauth_token(
            api.as_ref(),
            "https://example.test/token-401".to_owned(),
            &[("client_id", "cid")],
            "OAuth",
            &["super-secret-value"],
        )
        .await
        .is_err());

        let no_tok = request_oauth_token(
            api.as_ref(),
            "https://example.test/token-empty".to_owned(),
            &[("client_id", "cid")],
            "OAuth",
            &[],
        )
        .await
        .err();
        assert!(no_tok
            .map(|e| e.message().to_owned())
            .unwrap_or_default()
            .contains("no access_token"));

        let tok = request_oauth_token(
            api.as_ref(),
            "https://example.test/token-ok".to_owned(),
            &[("client_id", "cid")],
            "OAuth",
            &[],
        )
        .await;
        assert_eq!(tok.ok().as_deref(), Some("tok-123"));

        let now = Utc::now();
        let future_epoch = (now.timestamp() + 45).to_string();
        let rate_resp = with_header(
            HttpResponse::new(429, String::new(), BTreeMap::new()),
            "X-RateLimit-RetryAfter",
            &future_epoch,
        );
        assert!(falcon_retry_after_wait(&rate_resp, now).is_some());

        let bad_rate_resp = with_header(
            HttpResponse::new(429, String::new(), BTreeMap::new()),
            "X-RateLimit-RetryAfter",
            "-5",
        );
        assert!(falcon_retry_after_wait(&bad_rate_resp, now).is_none());
    }
}
