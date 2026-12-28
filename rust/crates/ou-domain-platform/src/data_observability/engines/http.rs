//! What the HTTP engines share beside `ou_data_source_reader::http`: check restarts and the signing
//! of AWS requests (Node's `DataObservability/DataCheckRestart.ts` and
//! `CloudConnection/Aws/AwsApi.ts` at `9d77202ce4e`).

use crate::data_observability::js::{clamp_utf16, js_trim};
use chrono::{DateTime, Utc};
use ou_http_kit::aws_sigv4::{sign_aws_request, AwsSignInput};
use ou_security_connectors::transport::{HttpBody, HttpRequest, HttpResponse};
use serde_json::Value;
use std::future::Future;
use std::time::Duration;

pub use ou_data_source_reader::http::{
    as_sentence, busy_of_exchange, failed_answer_error, is_request_id, read_body_text,
    read_error_code, read_request_id_header, redact_answer, retry_after_ms, unreached_error,
    DataSourceBusy, DataSourceHttpRetry, EngineError, EngineErrorInner, FailedAnswer,
    HttpRetryExchange, HttpRetryVerdict,
};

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
            return clamp_utf16(&sanitize(&self.message), max_length).into_owned();
        };
        let room = max_length.saturating_sub(note.encode_utf16().count() + 1);
        let sentence = as_sentence(&sanitize(&self.message));
        let failure = clamp_utf16(&sentence, room);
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

    #[cfg(test)]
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
        clamp_utf16(&as_sentence(words), MAX_RESTARTED_AFTER_LENGTH).into_owned()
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

// ============================================================================
// AWS SigV4 JSON & REST helpers (shared by Athena/Glue and S3)
// ============================================================================

/// AWS temporary or long-lived credentials.
#[derive(Debug, Clone)]
pub struct AwsCredentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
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
    let trimmed = js_trim(body);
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

/// AWS regional endpoint host (`service.region.amazonaws.com[.cn]`).
pub fn aws_host(service: &str, region: &str) -> String {
    let domain = if region.starts_with("cn-") {
        "amazonaws.com.cn"
    } else {
        "amazonaws.com"
    };
    format!("{service}.{region}.{domain}")
}

/// Builds a signed AWS JSON-RPC POST request (Glue, Athena) using `ou_http_kit::aws_sigv4`.
pub fn sign_aws_json_request(
    credentials: &AwsCredentials,
    service: &str,
    region: &str,
    target: &str,
    body: &Value,
    timeout: Duration,
    now: DateTime<Utc>,
) -> HttpRequest {
    let host = aws_host(service, region);
    let url = format!("https://{host}/");
    let body_bytes = serde_json::to_string(body).unwrap_or_else(|_| "{}".to_string());
    let content_type = "application/x-amz-json-1.1";
    let headers = sign_aws_request(&AwsSignInput {
        method: "POST",
        host: &host,
        path: "/",
        query: &[],
        headers: &[("Content-Type", content_type), ("X-Amz-Target", target)],
        body: body_bytes.as_bytes(),
        access_key_id: &credentials.access_key_id,
        secret_access_key: &credentials.secret_access_key,
        session_token: credentials.session_token.as_deref(),
        region,
        service,
        now,
    });
    let mut req = HttpRequest::new(http::Method::POST, url, timeout);
    for (name, value) in headers {
        req = req.header(&name, value);
    }
    req.body = Some(HttpBody::Text(body_bytes));
    req
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_security_connectors::testing::with_header;
    use std::collections::BTreeMap;

    #[tokio::test]
    async fn check_restarts_retries_once_on_busy_and_marks_outage() {
        let mut restarts = DataCheckRestarts::new().without_sleep();
        let mut calls = 0usize;
        let run = restarts
            .run(|| {
                calls += 1;
                async move {
                    if calls == 1 {
                        Err(EngineError::busy(
                            "TEMPORARILY_UNAVAILABLE",
                            DataSourceBusy {
                                code: Some("TEMPORARILY_UNAVAILABLE".to_string()),
                                wait_in_ms: None,
                            },
                        ))
                    } else {
                        Ok(42_u64)
                    }
                }
            })
            .await;
        assert!(run.is_ok());
        if let Ok(run) = run {
            assert_eq!(run.value, 42);
            assert_eq!(
                run.restarted_after.as_deref(),
                Some("TEMPORARILY_UNAVAILABLE.")
            );
        }
    }

    #[test]
    fn an_aws_answer_says_whether_it_may_pass() {
        // AWS error codes & classification (JSON + XML + x-amz-retry-after + cn- host).
        assert_eq!(
            aws_error_code_of(r#"{"__type":"com.amazonaws.glue#ThrottlingException"}"#),
            "ThrottlingException"
        );
        assert_eq!(
            aws_error_code_of("<Error><Code>SlowDown</Code></Error>"),
            "SlowDown"
        );
        assert_eq!(aws_error_code_of("not json or xml"), "");
        let aws_throt = with_header(
            HttpResponse::new(400, r#"{"code":"ThrottlingException"}"#, BTreeMap::new()),
            "x-amz-retry-after",
            "1500",
        );
        assert_eq!(
            classify_aws_answer(&aws_throt).and_then(|v| v.wait_in_ms),
            Some(1500)
        );
        let aws_503 = HttpResponse::new(
            503,
            "<Error><Code>ServiceUnavailable</Code></Error>",
            BTreeMap::new(),
        );
        assert!(classify_aws_answer(&aws_503).is_some());
        assert!(classify_aws_answer(&HttpResponse::new(200, "", BTreeMap::new())).is_none());
        assert!(classify_aws_answer(&HttpResponse::new(
            400,
            r#"{"code":"ValidationException"}"#,
            BTreeMap::new()
        ))
        .is_none());
        assert_eq!(
            aws_host("s3", "cn-north-1"),
            "s3.cn-north-1.amazonaws.com.cn"
        );
    }

    #[tokio::test]
    async fn a_check_is_started_again_once_and_not_while_the_warehouse_is_down() {
        // DataCheckRestarts: non-busy error does not restart; busy error failing twice marks
        // warehouse down so subsequent checks don't restart; CheckRunError::describe formats note.
        let mut restarts = DataCheckRestarts::new().without_sleep();
        let non_busy = restarts
            .run(|| async { Err::<u64, EngineError>(EngineError::plain("syntax error")) })
            .await;
        if let Err(err) = non_busy {
            assert_eq!(err.describe(&|s| s.to_string(), 100), "syntax error");
        }
        let both_busy = restarts
            .run(|| async {
                Err::<u64, EngineError>(EngineError::busy(
                    "busy now",
                    DataSourceBusy {
                        code: Some("BUSY".to_string()),
                        wait_in_ms: Some(1_000),
                    },
                ))
            })
            .await;
        if let Err(err) = both_busy {
            let desc = err.describe(&|s| s.to_string(), 300);
            assert!(desc.contains("started again"));
        }
        // Now warehouse is marked down: reserve_wait returns None.
        assert!(restarts
            .begin_restart(&EngineError::busy(
                "still busy",
                DataSourceBusy {
                    code: None,
                    wait_in_ms: None
                }
            ))
            .await
            .is_none());
    }
}
