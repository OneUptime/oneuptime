//! The steps that act on other systems - email, chat messages, pages, AI,
//! runbooks, other tools' incidents and alerts, Zabbix, OpenStack, production
//! health verification, and record files/attachments - handed to the workflow's
//! [`crate::components::IntegrationBackend`] with optional exponential backoff
//! retry (`retry-count` and `retry-delay-ms`, Node's `RetryHelper.ts`).

use ou_config::js_json::JsValue;
use ou_runtime::job_places::WaitsOutside;
use std::time::{Duration, Instant};

use serde_json::{Map, Value};

use crate::components::{ComponentRunContext, ComponentRunOutcome};
use crate::types::WorkflowError;

/// Maximum retry count honored by `retry-count` (`MAX_STEP_RETRY_COUNT`).
pub(crate) const MAX_STEP_RETRY_COUNT: u32 = 5;
/// Default initial retry backoff delay (`DEFAULT_STEP_RETRY_DELAY_MS`).
pub(crate) const DEFAULT_STEP_RETRY_DELAY_MS: u64 = 1_000;
/// Maximum capped retry delay (`MAX_STEP_RETRY_DELAY_MS`).
pub(crate) const MAX_STEP_RETRY_DELAY_MS: u64 = 30_000;

/// Parsed step retry configuration (`readStepRetrySettings`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StepRetrySettings {
    /// Number of retries after the initial attempt (`0..=5`).
    pub max_retries: u32,
    /// Initial backoff delay in milliseconds (`0..=30_000`).
    pub initial_delay_ms: u64,
}

/// Reads `retry-count` and `retry-delay-ms` from step arguments (`RetryHelper.readStepRetrySettings`).
pub(crate) fn read_step_retry_settings(args: &Map<String, Value>) -> StepRetrySettings {
    let parse_f64 = |key: &str| -> Option<f64> {
        match args.get(key) {
            Some(Value::Number(n)) => n.as_f64(),
            Some(Value::String(s)) => {
                let trimmed = s.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    trimmed.parse::<f64>().ok()
                }
            }
            _ => None,
        }
    };
    let max_retries = parse_f64("retry-count")
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map(|n| (n.floor() as u32).min(MAX_STEP_RETRY_COUNT))
        .unwrap_or(0);
    let initial_delay_ms = parse_f64("retry-delay-ms")
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map(|n| (n.floor() as u64).min(MAX_STEP_RETRY_DELAY_MS))
        .unwrap_or(DEFAULT_STEP_RETRY_DELAY_MS);
    StepRetrySettings {
        max_retries,
        initial_delay_ms,
    }
}

fn is_retryable_error_message(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    // Slack refuses again what it refused, unless it could not answer or asked to slow down.
    if let Some((_, code)) = lower.split_once("slack said: ") {
        return ["http_408", "http_429", "http_5", "ratelimited"]
            .iter()
            .any(|passing| code.starts_with(passing));
    }
    if lower.starts_with("the slack channel #") {
        return false;
    }
    if lower.contains("http 408")
        || lower.contains("http 429")
        || lower.contains("http 500")
        || lower.contains("http 502")
        || lower.contains("http 503")
        || lower.contains("http 504")
        || lower.contains("timed out")
        || lower.contains("timeout")
        || lower.contains("connection refused")
        || lower.contains("connection reset")
        || lower.contains("request failed")
        || lower.contains("temporarily unavailable")
        || lower.contains("not reachable")
        || lower.contains("dns lookup failed")
        || lower.contains("smtp send failed")
    {
        return true;
    }
    // Non-4xx client validation/auth errors are not retried.
    !(lower.contains("is required")
        || lower.contains("must start with")
        || lower.contains("blocked by ssrf")
        || lower.contains("is not allowed")
        || lower.contains("is not a url")
        || lower.contains("not in a valid format")
        || lower.contains("http 400")
        || lower.contains("http 401")
        || lower.contains("http 403")
        || lower.contains("http 404")
        || lower.contains("http 422"))
}

/// Runs `component_id` on the backend via [`crate::components::IntegrationBackend::execute_step`],
/// retrying transient failures when `retry-count` is configured (`#14458` Finding 6).
pub(crate) async fn run_integration_step(
    component_id: &str,
    args: &Map<String, Value>,
    ctx: &mut ComponentRunContext<'_>,
) -> Result<ComponentRunOutcome, WorkflowError> {
    let retry = read_step_retry_settings(args);
    let mut attempt: u32 = 0;
    let began = Instant::now();
    let had_ms = ctx.remaining_workflow_ms;
    let left_ms = || had_ms.saturating_sub(began.elapsed().as_millis() as u64);

    let backend = std::sync::Arc::clone(&ctx.integration_backend);
    loop {
        ctx.remaining_workflow_ms = left_ms();
        let outcome = backend.execute_step(component_id, args, ctx).await?;

        if outcome.execute_port != "error" || attempt >= retry.max_retries {
            return Ok(outcome);
        }

        let reason = outcome
            .return_values
            .get("error")
            .and_then(JsValue::as_str)
            .unwrap_or_default();
        if !is_retryable_error_message(reason) {
            return Ok(outcome);
        }

        attempt += 1;
        let factor = 1u64
            .checked_shl(attempt.saturating_sub(1))
            .unwrap_or(u64::MAX);
        let delay_ms = retry
            .initial_delay_ms
            .saturating_mul(factor)
            .min(MAX_STEP_RETRY_DELAY_MS);
        ctx.remaining_workflow_ms = left_ms();
        if ctx.remaining_workflow_ms <= delay_ms {
            ctx.logs.push(format!(
                "{component_id} failed, skipping retry {attempt}/{} because remaining workflow execution time ({}ms) is too short.",
                retry.max_retries, ctx.remaining_workflow_ms
            ));
            return Ok(outcome);
        }

        ctx.logs.push(format!(
            "{component_id} failed ({reason}). Retrying ({attempt}/{}) in {delay_ms}ms.",
            retry.max_retries
        ));
        if delay_ms > 0 {
            tokio::time::sleep(Duration::from_millis(delay_ms))
                .outside()
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::components::{IntegrationBackend, RecordingIntegrationBackend};
    use crate::test_step_context::StepHarness;
    use async_trait::async_trait;
    use serde_json::json;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Arc;

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    /// A backend that cannot reach the other system.
    #[derive(Debug)]
    struct Unreachable;

    #[async_trait]
    impl IntegrationBackend for Unreachable {
        async fn execute_integration(
            &self,
            component_id: &str,
            _project_id: &str,
            _args: &Map<String, Value>,
        ) -> Result<Value, WorkflowError> {
            Err(WorkflowError::ServiceUnavailable(format!(
                "{component_id} is not reachable."
            )))
        }
    }

    async fn run(
        harness: &mut StepHarness,
        component_id: &str,
    ) -> Result<(String, Value), WorkflowError> {
        let args = json!({ "text": "hello" })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let outcome = run_integration_step(component_id, &args, &mut harness.context()).await?;
        Ok((outcome.execute_port, outcome.return_values.into()))
    }

    #[tokio::test]
    async fn what_the_backend_did_goes_on_from_nodes_port() -> TestResult {
        let backend = Arc::new(RecordingIntegrationBackend::default());
        backend.set_response(
            "runbook-run",
            json!({ "runbookExecutionId": "ex-1", "status": "Scheduled" }),
        );
        let mut harness = StepHarness::new();
        harness.backend = backend.clone();
        let ran = (
            run(&mut harness, "runbook-run").await?,
            run(&mut harness, "send-email").await?,
        );
        assert_eq!(
            ran,
            (
                (
                    "out".to_string(),
                    json!({ "runbookExecutionId": "ex-1", "status": "Scheduled" })
                ),
                (
                    "success".to_string(),
                    json!({ "componentId": "send-email", "delivered": true })
                ),
            )
        );
        assert_eq!(
            backend.recorded_calls(),
            vec![
                (
                    "runbook-run".to_string(),
                    "proj-1".to_string(),
                    json!({ "text": "hello" })
                ),
                (
                    "send-email".to_string(),
                    "proj-1".to_string(),
                    json!({ "text": "hello" })
                ),
            ]
        );
        assert!(harness.logs.is_empty());
        Ok(())
    }

    #[tokio::test]
    async fn what_the_backend_could_not_do_takes_the_error_port() -> TestResult {
        let mut harness = StepHarness::new();
        harness.backend = Arc::new(Unreachable);
        let ran = run(&mut harness, "runbook-run").await?;
        let error = "runbook-run is not reachable.";
        assert_eq!(ran, ("error".to_string(), json!({ "error": error })));
        assert_eq!(harness.logs, vec![format!("runbook-run failed: {error}")]);
        Ok(())
    }

    #[derive(Debug)]
    struct FlakyBackend {
        attempts: AtomicU32,
        succeed_on: u32,
        err_msg: &'static str,
    }

    #[async_trait]
    impl IntegrationBackend for FlakyBackend {
        async fn execute_integration(
            &self,
            _component_id: &str,
            _project_id: &str,
            _args: &Map<String, Value>,
        ) -> Result<Value, WorkflowError> {
            let n = self.attempts.fetch_add(1, Ordering::SeqCst) + 1;
            if n >= self.succeed_on {
                Ok(json!({ "delivered": true, "attempt": n }))
            } else {
                Err(WorkflowError::ServiceUnavailable(self.err_msg.to_string()))
            }
        }
    }

    #[test]
    fn what_slack_refused_is_not_asked_again_but_what_it_could_not_answer_is() {
        for (error, is_tried_again) in [
            ("OneUptime's bot is not in the Slack channel. Invite the bot to the channel in Slack, then try again. Slack said: not_in_channel.", false),
            ("Slack refused the request. If it keeps happening, report it to support with Slack's answer. Slack said: http_404.", false),
            ("The Slack channel #timeouts was not found. If it is a private channel, invite OneUptime's bot to it in Slack.", false),
            ("Slack asked OneUptime to slow down. Wait a minute, then try again. Slack said: ratelimited.", true),
            ("Slack could not answer just now. Try again in a few minutes. Slack said: http_503.", true),
        ] {
            assert_eq!(is_retryable_error_message(error), is_tried_again, "{error}");
        }
    }

    #[tokio::test]
    async fn retry_settings_backoff_non_retryable_and_short_budget_paths() -> TestResult {
        // read_step_retry_settings parsing & clamping
        let clamped = read_step_retry_settings(
            json!({ "retry-count": "99", "retry-delay-ms": "999999" })
                .as_object()
                .ok_or("obj")?,
        );
        assert_eq!(clamped.max_retries, MAX_STEP_RETRY_COUNT);
        assert_eq!(clamped.initial_delay_ms, MAX_STEP_RETRY_DELAY_MS);
        let blanks = read_step_retry_settings(
            json!({ "retry-count": "   ", "retry-delay-ms": -5 })
                .as_object()
                .ok_or("obj")?,
        );
        assert_eq!(blanks.max_retries, 0);
        assert_eq!(blanks.initial_delay_ms, DEFAULT_STEP_RETRY_DELAY_MS);

        // Retryable error succeeds on attempt 3 with zero/small delay
        let flaky = Arc::new(FlakyBackend {
            attempts: AtomicU32::new(0),
            succeed_on: 3,
            err_msg: "HTTP 503 temporarily unavailable",
        });
        let mut harness = StepHarness::new();
        harness.backend = flaky.clone();
        let args = json!({ "retry-count": 3, "retry-delay-ms": 1 })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let out = run_integration_step("send-webhook", &args, &mut harness.context()).await?;
        assert_eq!(out.execute_port, "success");
        assert_eq!(flaky.attempts.load(Ordering::SeqCst), 3);

        // Non-retryable 4xx error stops immediately on attempt 1
        let bad_req = Arc::new(FlakyBackend {
            attempts: AtomicU32::new(0),
            succeed_on: 99,
            err_msg: "HTTP 400 Bad Request: field is required",
        });
        let mut h2 = StepHarness::new();
        h2.backend = bad_req.clone();
        let out2 = run_integration_step("send-webhook", &args, &mut h2.context()).await?;
        assert_eq!(out2.execute_port, "error");
        assert_eq!(bad_req.attempts.load(Ordering::SeqCst), 1);

        // Remaining workflow time shorter than delay skips retry cleanly
        let timed = Arc::new(FlakyBackend {
            attempts: AtomicU32::new(0),
            succeed_on: 99,
            err_msg: "HTTP 502 connection reset",
        });
        let mut h3 = StepHarness::new();
        h3.backend = timed.clone();
        let slow_args = json!({ "retry-count": 2, "retry-delay-ms": 5000 })
            .as_object()
            .cloned()
            .unwrap_or_default();
        let mut ctx3 = h3.context();
        ctx3.remaining_workflow_ms = 500;
        let out3 = run_integration_step("send-webhook", &slow_args, &mut ctx3).await?;
        assert_eq!(out3.execute_port, "error");
        assert_eq!(timed.attempts.load(Ordering::SeqCst), 1);
        assert!(h3
            .logs
            .iter()
            .any(|line| line.contains("skipping retry 1/2")));
        Ok(())
    }

    // What was waited for one retry is gone from the run's time before the next.
    #[tokio::test]
    async fn the_waits_between_retries_are_taken_off_the_runs_time() -> TestResult {
        let backend = Arc::new(FlakyBackend {
            attempts: AtomicU32::new(0),
            succeed_on: 99,
            err_msg: "HTTP 503 temporarily unavailable",
        });
        let mut harness = StepHarness::new();
        harness.backend = backend.clone();
        let args = json!({ "retry-count": 5, "retry-delay-ms": 200 });
        let args = args.as_object().ok_or("obj")?;
        let mut ctx = harness.context();
        ctx.remaining_workflow_ms = 500;
        let ran = run_integration_step("send-webhook", args, &mut ctx).await?;
        assert_eq!(ran.execute_port, "error");
        // The second would be waited for 400 ms.
        assert_eq!(backend.attempts.load(Ordering::SeqCst), 2);
        assert!(harness
            .logs
            .iter()
            .any(|line| line.contains("skipping retry 2/5")));
        Ok(())
    }

    #[test]
    fn retryable_error_classification_covers_slack_http_network_and_validation() {
        for retryable in [
            "Slack said: http_408 timeout",
            "Slack said: http_429 slow down",
            "Slack said: http_503 unavailable",
            "Slack said: ratelimited",
            "HTTP 408 Request Timeout",
            "HTTP 429 Too Many Requests",
            "HTTP 500 Internal Server Error",
            "HTTP 502 Bad Gateway",
            "HTTP 503 Service Unavailable",
            "HTTP 504 Gateway Timeout",
            "DNS lookup failed for host",
            "SMTP send failed: reset",
            "connection refused",
            "request failed: unexpected eof",
            "transient unknown error",
        ] {
            assert!(
                is_retryable_error_message(retryable),
                "expected retryable: {retryable}"
            );
        }
        for permanent in [
            "Slack said: channel_not_found",
            "The Slack channel #ops was not found",
            "Field url is required",
            "URL must start with https://",
            "Request blocked by SSRF policy",
            "Header is not allowed",
            "Value is not a URL",
            "Payload not in a valid format",
            "HTTP 400 Bad Request",
            "HTTP 401 Unauthorized",
            "HTTP 403 Forbidden",
            "HTTP 404 Not Found",
            "HTTP 422 Unprocessable Entity",
        ] {
            assert!(
                !is_retryable_error_message(permanent),
                "expected non-retryable: {permanent}"
            );
        }
    }
}
