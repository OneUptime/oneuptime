//! What the HTTP engines share beside `ou_data_source_reader::http`: signing of AWS requests
//! (Node's `CloudConnection/Aws/AwsApi.ts` at `9d77202ce4e`).

use chrono::{DateTime, Utc};
use ou_http_kit::aws_sigv4::{sign_aws_request, AwsSignInput};
use ou_security_connectors::transport::{HttpBody, HttpRequest};
use serde_json::Value;
use std::time::Duration;

pub use ou_data_source_reader::http::{
    as_sentence, aws_error_code_of, busy_of_exchange, classify_aws_answer,
    classify_bigquery_answer, classify_clickhouse_answer, classify_databricks_answer,
    classify_snowflake_answer, failed_answer_error, is_request_id, read_body_text,
    read_clickhouse_exception, read_error_code, read_google_error, read_request_id_header,
    redact_answer, retry_after_ms, rpc_error_detail, unreached_error, CheckRunError,
    ClickHouseException, DataCheckRestarts, DataCheckRun, DataSourceBusy, DataSourceHttpRetry,
    EngineError, EngineErrorInner, FailedAnswer, HttpRetryExchange, HttpRetryVerdict,
    ATHENA_TIMED_OUT_ERROR_TYPES, BIGQUERY_BUSY_JOB_REASONS, DATABRICKS_BUSY_STATEMENT_CODES,
    DATA_CHECK_RESTART_BUDGET_IN_MS, DATA_CHECK_RESTART_WAIT_IN_MS,
    MAX_DATA_CHECK_RESTART_WAIT_IN_MS, MAX_RESTARTED_AFTER_LENGTH,
};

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
    use ou_security_connectors::transport::HttpResponse;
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
