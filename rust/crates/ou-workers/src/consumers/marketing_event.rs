//! `MarketingEvent` queue consumer (`QueueName::MarketingEvent`).
//!
//! Delivers outbound marketing conversion webhooks signed with HMAC-SHA256
//! (`x-oneuptime-signature-256`) over the exact serialized request body bytes.
//! No-ops cleanly when `MARKETING_WEBHOOK_URL` or `MARKETING_WEBHOOK_SECRET`
//! is unset, and returns `HandlerError::Failed` on any transport error or
//! non-2xx response so the queue retries delivery.

use crate::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use crate::executors::support::ExecutorDeps;
use async_trait::async_trait;
use ou_http_kit::MeasuredRequestExt;
use reqwest::Client;
use serde_json::Value;
use std::time::Duration;

/// Job/queue handler name registered on `QueueName::MarketingEvent`.
pub const MARKETING_EVENT_HANDLER_NAME: &str = "MarketingEvent";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Computes the hex-encoded HMAC-SHA256 digest of `body` keyed by `secret`,
/// matching `MarketingEventWebhook.sign`.
pub fn sign_marketing_webhook_body(secret: &str, body: &str) -> Result<String, HandlerError> {
    Ok(ou_crypto::hmac_sha256_hex(
        secret.as_bytes(),
        body.as_bytes(),
    ))
}

/// Queue consumer delivering signed marketing webhook events.
#[derive(Debug, Clone)]
pub struct MarketingEventConsumer {
    deps: ExecutorDeps,
    http: Client,
}

impl MarketingEventConsumer {
    /// Creates a [`MarketingEventConsumer`] using `deps.env` and a 15s HTTP client.
    pub fn new(deps: ExecutorDeps) -> Self {
        let http = ou_http_kit::trusting_process_roots(Client::builder())
            .redirect(reqwest::redirect::Policy::none())
            .timeout(REQUEST_TIMEOUT)
            .build()
            .unwrap_or_else(|_| {
                ou_http_kit::trusting_process_roots(Client::builder())
                    .redirect(reqwest::redirect::Policy::none())
                    .build()
                    .unwrap_or_default()
            });
        Self { deps, http }
    }
}

#[async_trait]
impl WorkerJobHandler for MarketingEventConsumer {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let url = self.deps.env.get_non_empty("MARKETING_WEBHOOK_URL");
        let secret = self.deps.env.get_non_empty("MARKETING_WEBHOOK_SECRET");

        let (Some(url), Some(secret)) = (url, secret) else {
            if self
                .deps
                .env
                .get_non_empty("MARKETING_WEBHOOK_URL")
                .is_some()
            {
                tracing::error!(
                    "MarketingEvent: MARKETING_WEBHOOK_URL is set without MARKETING_WEBHOOK_SECRET; refusing to send unsigned webhook."
                );
            }
            return Ok(());
        };

        let event = unwrap_event_payload(&ctx.payload);
        let event_id = event
            .get("eventId")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let event_type = event
            .get("eventType")
            .and_then(Value::as_str)
            .unwrap_or_default();

        // Serialize once so the exact body bytes sent are signed.
        let body = serde_json::to_string(event).map_err(|err| {
            HandlerError::failed_because(
                format!("failed to serialize marketing event: {err}"),
                &err,
            )
        })?;
        let signature = sign_marketing_webhook_body(&secret, &body)?;

        let response = self
            .http
            .post(&url)
            .header("content-type", "application/json")
            .header("x-oneuptime-signature-256", signature)
            .header("x-oneuptime-event-id", event_id)
            .header("x-oneuptime-event-type", event_type)
            .body(body)
            .send_measured()
            .await
            .map_err(|err| {
                HandlerError::failed_because(
                    format!(
                        "Marketing webhook delivery failed for {event_type} ({event_id}): {err}"
                    ),
                    &err,
                )
            })?;

        let status = response.status();
        if !status.is_success() {
            const MAX_ERR_BYTES: usize = 4096;
            let mut resp = response;
            let mut raw = Vec::new();
            while let Ok(Some(chunk)) = resp.chunk().await {
                let remaining = MAX_ERR_BYTES.saturating_sub(raw.len());
                if remaining == 0 {
                    break;
                }
                let take = chunk.len().min(remaining);
                raw.extend_from_slice(&chunk[..take]);
                if raw.len() >= MAX_ERR_BYTES {
                    break;
                }
            }
            let err_body = String::from_utf8_lossy(&raw);
            let snippet: String = err_body.chars().take(500).collect();
            return Err(HandlerError::Failed(format!(
                "Marketing webhook delivery failed for {event_type} ({event_id}): HTTP {status}: {snippet}"
            )));
        }

        tracing::debug!(
            event_id,
            event_type,
            status = status.as_u16(),
            "MarketingEvent: delivered webhook"
        );
        Ok(())
    }
}

fn unwrap_event_payload(payload: &Value) -> &Value {
    if payload.get("jobName").is_some() {
        if let Some(data) = payload.get("data").filter(|v| v.is_object()) {
            return data;
        }
    }
    payload
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::JobDeadline;
    use crate::queues::QueueName;
    use crate::test_helpers::test_deps;
    use axum::http::{HeaderMap, StatusCode};
    use axum::routing::post;
    use axum::Router;
    use ou_config::EnvSource;
    use serde_json::json;
    use std::sync::Arc;
    use tokio::sync::Mutex;

    #[tokio::test]
    async fn marketing_event_consumer_signs_posts_and_handles_missing_secret_and_failures(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let lazy_pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing")?;

        let captured: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
        let cap_ok = Arc::clone(&captured);
        let app = Router::new()
            .route(
                "/ok",
                post(move |headers: HeaderMap, body: String| {
                    let cap_ok = Arc::clone(&cap_ok);
                    async move {
                        let sig = headers
                            .get("x-oneuptime-signature-256")
                            .and_then(|v| v.to_str().ok())
                            .unwrap_or_default()
                            .to_string();
                        cap_ok.lock().await.push((sig, body));
                        StatusCode::OK
                    }
                }),
            )
            .route(
                "/fail",
                post(|| async { (StatusCode::BAD_GATEWAY, "upstream error") }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // 1. Unset env -> no-op Ok; URL without secret -> refuses unsigned webhook Ok.
        let no_env = MarketingEventConsumer::new(test_deps(lazy_pool.clone()));
        no_env
            .run(WorkerJobContext::new(
                MARKETING_EVENT_HANDLER_NAME,
                QueueName::MarketingEvent,
                json!({ "eventId": "e1", "eventType": "signup" }),
                JobDeadline::none(),
            ))
            .await?;

        let mut url_only = EnvSource::new();
        url_only.set("MARKETING_WEBHOOK_URL", format!("http://{addr}/ok"));
        let c_no_secret =
            MarketingEventConsumer::new(test_deps(lazy_pool.clone()).with_env(url_only));
        c_no_secret
            .run(WorkerJobContext::new(
                MARKETING_EVENT_HANDLER_NAME,
                QueueName::MarketingEvent,
                json!({ "eventId": "e1", "eventType": "signup" }),
                JobDeadline::none(),
            ))
            .await?;
        assert!(captured.lock().await.is_empty());

        // 2. Valid URL + secret + wrapped jobName/data payload -> sends signed request!
        let mut ok_env = EnvSource::new();
        ok_env.set("MARKETING_WEBHOOK_URL", format!("http://{addr}/ok"));
        ok_env.set("MARKETING_WEBHOOK_SECRET", "top-secret");
        let c_ok = MarketingEventConsumer::new(test_deps(lazy_pool.clone()).with_env(ok_env));
        c_ok.run(WorkerJobContext::new(
            MARKETING_EVENT_HANDLER_NAME,
            QueueName::MarketingEvent,
            json!({
                "jobName": "MarketingEvent",
                "data": { "eventId": "ev-42", "eventType": "trial_started" }
            }),
            JobDeadline::none(),
        ))
        .await?;
        let got = captured.lock().await;
        assert_eq!(got.len(), 1);
        let expected_sig = sign_marketing_webhook_body("top-secret", &got[0].1)?;
        assert_eq!(got[0].0, expected_sig);
        drop(got);

        // 3. Non-2xx response -> HandlerError::Failed; transport error -> HandlerError::Failed.
        let mut fail_env = EnvSource::new();
        fail_env.set("MARKETING_WEBHOOK_URL", format!("http://{addr}/fail"));
        fail_env.set("MARKETING_WEBHOOK_SECRET", "top-secret");
        let c_fail = MarketingEventConsumer::new(test_deps(lazy_pool.clone()).with_env(fail_env));
        assert!(c_fail
            .run(WorkerJobContext::new(
                MARKETING_EVENT_HANDLER_NAME,
                QueueName::MarketingEvent,
                json!({ "eventId": "ev-43", "eventType": "paid" }),
                JobDeadline::none(),
            ))
            .await
            .is_err());

        let mut dead_env = EnvSource::new();
        dead_env.set(
            "MARKETING_WEBHOOK_URL",
            "http://reader:secretpass123@127.0.0.1:1/unreachable",
        );
        dead_env.set("MARKETING_WEBHOOK_SECRET", "top-secret");
        let c_dead = MarketingEventConsumer::new(test_deps(lazy_pool).with_env(dead_env));
        let transport_err = c_dead
            .run(WorkerJobContext::new(
                MARKETING_EVENT_HANDLER_NAME,
                QueueName::MarketingEvent,
                json!({ "eventId": "ev-44", "eventType": "paid" }),
                JobDeadline::none(),
            ))
            .await
            .err()
            .ok_or("expected transport failure")?;
        assert!(
            !transport_err.causes().is_empty(),
            "expected reqwest cause chain to be preserved, got: {transport_err:?}"
        );
        let stack = crate::job_failures::attempt_stack(
            1,
            &transport_err.to_string(),
            transport_err.causes(),
        );
        assert!(stack.contains("Caused by: "), "{stack}");
        assert!(!stack.contains("secretpass123"), "{stack}");

        server.abort();
        Ok(())
    }
}
