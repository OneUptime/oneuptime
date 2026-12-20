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
use hmac::{Hmac, Mac};
use ou_http_kit::MeasuredRequestExt;
use reqwest::Client;
use serde_json::Value;
use sha2::Sha256;
use std::time::Duration;

type HmacSha256 = Hmac<Sha256>;

/// Job/queue handler name registered on `QueueName::MarketingEvent`.
pub const MARKETING_EVENT_HANDLER_NAME: &str = "MarketingEvent";

const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);

/// Computes the hex-encoded HMAC-SHA256 digest of `body` keyed by `secret`,
/// matching `MarketingEventWebhook.sign`.
pub fn sign_marketing_webhook_body(secret: &str, body: &str) -> Result<String, HandlerError> {
    let mut mac = HmacSha256::new_from_slice(secret.as_bytes())
        .map_err(|err| HandlerError::Failed(format!("invalid HMAC key: {err}")))?;
    mac.update(body.as_bytes());
    Ok(hex::encode(mac.finalize().into_bytes()))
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
            .timeout(REQUEST_TIMEOUT)
            .build()
            .unwrap_or_else(|_| {
                ou_http_kit::trusting_process_roots(Client::builder())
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
            HandlerError::Failed(format!("failed to serialize marketing event: {err}"))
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
                HandlerError::Failed(format!(
                    "Marketing webhook delivery failed for {event_type} ({event_id}): {err}"
                ))
            })?;

        let status = response.status();
        if !status.is_success() {
            let err_body = response.text().await.unwrap_or_default();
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
