//! Self-hosted Call & SMS Gateway payload builder, HTTP client, and status callback verification.

use super::*;
use crate::installation_brand::installation_brand;
use crate::messaging_push::non_redirecting_client;
use crate::tries::tried;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_http_kit::{sign_oneuptime_webhook, verify_sha256_signature};
use ou_markdown::{
    fit_text_to_length, utf16_len, MAX_CALL_AND_SMS_GATEWAY_MESSAGE_LENGTH,
    TRUNCATED_TEXT_NOTE_PLAIN,
};
use ou_runtime::job_places::WaitsOutside;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::time::Duration;
use subtle::ConstantTimeEq;
use uuid::Uuid;

// ============================================================================
// 4. Call & SMS Gateway (`version: 1`, 3 attempts `[1s, 4s]`, Dual-Lock Callback)
// ============================================================================

/// Event type dispatched to the Call & SMS Gateway.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CallAndSmsGatewayEvent {
    /// Outbound SMS message.
    Sms,
    /// Outbound voice call.
    Call,
    /// Connectivity test event (gateway returns 2xx without dialing).
    Test,
}

impl CallAndSmsGatewayEvent {
    /// Header string sent in `X-OneUptime-Event`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sms => "sms",
            Self::Call => "call",
            Self::Test => "test",
        }
    }
}

/// Localized spoken call content attached in `inLanguage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayInLanguage {
    /// BCP-47 language code (e.g. `de`, `pt`, `zh-TW`).
    pub language: String,
    /// Localized call script fitted to `MAX_CALL_AND_SMS_GATEWAY_MESSAGE_LENGTH`.
    pub message: String,
}

/// On-call action links passed to the Call & SMS Gateway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewayActionLinks {
    /// Signed acknowledge action link.
    pub acknowledge: String,
    /// Signed escalate action link.
    pub escalate: String,
    /// Signed resolve action link.
    pub resolve: String,
}

/// Input to construct a Call & SMS Gateway `version: 1` JSON payload.
#[derive(Debug, Clone)]
pub struct GatewayPayloadInput {
    /// `sms` or `call`.
    pub event: CallAndSmsGatewayEvent,
    /// Stable message ID across retries.
    pub id: String,
    /// Creation timestamp.
    pub sent_at: DateTime<Utc>,
    /// Recipient E.164 number (`None` for `Test`).
    pub to: Option<String>,
    /// Message text (fitted to `16,384` chars).
    pub message: String,
    /// Marks OTP / sensitive messages so gateways redact logs.
    pub is_sensitive: bool,
    /// Optional project `(id, name)` reference.
    pub project: Option<(String, String)>,
    /// Optional on-call action links.
    pub actions: Option<GatewayActionLinks>,
    /// Optional localized spoken text (calls only).
    pub in_language: Option<GatewayInLanguage>,
    /// Optional signed status callback URL.
    pub status_callback_url: Option<String>,
}

/// A message as a gateway request carries it (Node `fitMessage`).
pub(super) fn fit_gateway_message(message: &str) -> String {
    fit_text_to_length(
        message,
        MAX_CALL_AND_SMS_GATEWAY_MESSAGE_LENGTH,
        TRUNCATED_TEXT_NOTE_PLAIN,
    )
}

/// Builds the contract `version: 1` Call & SMS Gateway JSON payload. `sentAt` is ISO 8601
/// (UTC, milliseconds); a call's `inLanguage` needs a language and a message with words,
/// and its message is fitted as written; `statusCallbackUrl` is there only when there is
/// one. A `Test` event is the fixed test request: to nobody, saying the gateway should
/// answer 2xx and send nothing.
pub fn build_call_and_sms_gateway_payload(input: &GatewayPayloadInput) -> Value {
    let sent_at = input.sent_at.to_rfc3339_opts(SecondsFormat::Millis, true);
    if input.event == CallAndSmsGatewayEvent::Test {
        return json!({
            "version": CALL_AND_SMS_GATEWAY_PAYLOAD_VERSION,
            "event": CallAndSmsGatewayEvent::Test.as_str(),
            "id": input.id,
            "sentAt": sent_at,
            "to": null,
            "message": CALL_AND_SMS_GATEWAY_TEST_MESSAGE,
            "isSensitive": false,
            "project": null,
            "actions": null,
            "inLanguage": null,
        });
    }
    let brand = installation_brand();
    let in_language = match (input.event, &input.in_language) {
        (CallAndSmsGatewayEvent::Call, Some(il))
            if !il.language.trim().is_empty() && !il.message.trim().is_empty() =>
        {
            json!({
                "language": il.language.trim(),
                "message": fit_gateway_message(&brand.text(&il.message)),
            })
        }
        _ => Value::Null,
    };

    let mut payload = Map::new();
    payload.insert(
        "version".to_owned(),
        Value::from(CALL_AND_SMS_GATEWAY_PAYLOAD_VERSION),
    );
    payload.insert("event".to_owned(), Value::from(input.event.as_str()));
    payload.insert("id".to_owned(), Value::from(input.id.as_str()));
    payload.insert("sentAt".to_owned(), Value::from(sent_at));
    payload.insert("to".to_owned(), json!(input.to));
    payload.insert(
        "message".to_owned(),
        Value::from(fit_gateway_message(&brand.text(&input.message))),
    );
    payload.insert("isSensitive".to_owned(), Value::from(input.is_sensitive));
    payload.insert(
        "project".to_owned(),
        json!(input
            .project
            .as_ref()
            .map(|(id, name)| json!({ "id": id, "name": name }))),
    );
    payload.insert("actions".to_owned(), json!(input.actions));
    payload.insert("inLanguage".to_owned(), in_language);
    if let Some(url) = input
        .status_callback_url
        .as_deref()
        .filter(|u| !u.is_empty())
    {
        payload.insert("statusCallbackUrl".to_owned(), Value::from(url));
    }
    Value::Object(payload)
}

/// Outcome of posting to the Call & SMS Gateway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GatewaySendOutcome {
    /// True when the gateway accepted the request with 2xx.
    pub delivered: bool,
    /// Last HTTP status code received.
    pub status_code: Option<u16>,
    /// Total attempts executed (`1..=3`).
    pub attempts: u32,
    /// Human-readable delivery or error message.
    pub message: String,
}

/// Signed HTTP client for the installation's own Call & SMS Gateway (3 attempts `[1s, 4s]`).
#[derive(Clone)]
pub struct CallAndSmsGatewayClient {
    /// Gateway endpoint URL.
    pub url: String,
    /// Shared HMAC-SHA256 signing secret.
    pub secret: String,
    /// Retry delays before attempt 2 and attempt 3 (default `[1s, 4s]`).
    pub retry_delays: [Duration; 2],
    pub(super) client: Client,
}

impl std::fmt::Debug for CallAndSmsGatewayClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallAndSmsGatewayClient")
            .field("url", &self.url)
            .field("secret", &"[REDACTED]")
            .field("retry_delays", &self.retry_delays)
            .finish_non_exhaustive()
    }
}

impl CallAndSmsGatewayClient {
    /// Creates a new Call & SMS Gateway client with default `[1s, 4s]` retry schedule.
    pub fn new(url: impl Into<String>, secret: impl Into<String>) -> Self {
        Self {
            url: url.into(),
            secret: secret.into(),
            retry_delays: CALL_AND_SMS_GATEWAY_RETRY_DELAYS,
            // One attempt waits 10s for its answer (`SIGNED_WEBHOOK_REQUEST_TIMEOUT_MS`).
            client: non_redirecting_client(Duration::from_secs(10)),
        }
    }

    /// Asks the gateway whether it takes what OneUptime sends, as `event`, to `to` or to nobody.
    pub async fn send_test(
        &self,
        event: CallAndSmsGatewayEvent,
        to: Option<String>,
    ) -> GatewaySendOutcome {
        let payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
            event,
            id: Uuid::new_v4().to_string(),
            sent_at: Utc::now(),
            to,
            message: "This is a test request from OneUptime to check your Call and SMS Gateway."
                .to_owned(),
            is_sensitive: false,
            project: None,
            actions: None,
            in_language: None,
            status_callback_url: None,
        });
        self.send(event, &payload).await
    }

    /// Sends a signed payload (`X-OneUptime-Event`, `X-OneUptime-Signature: sha256=<hex>`)
    /// as Node's `CallAndSmsGatewayService` and `SignedWebhookPost` do: a body of more than
    /// `200,000` characters is not sent; up to 3 attempts, retrying only transport failures
    /// and `408 | 429 | 5xx`; the outcome is told in Node's words.
    pub async fn send(&self, event: CallAndSmsGatewayEvent, payload: &Value) -> GatewaySendOutcome {
        let body = payload.to_string();
        if utf16_len(&body) > MAX_SIGNED_WEBHOOK_BODY_LENGTH {
            return GatewaySendOutcome {
                delivered: false,
                status_code: None,
                attempts: 0,
                message: format!(
                    "Not sent: the request for {CALL_AND_SMS_GATEWAY_NAME} is longer than {MAX_SIGNED_WEBHOOK_BODY_LENGTH} characters."
                ),
            };
        }

        let signature = sign_oneuptime_webhook(&self.secret, body.as_bytes());
        let mut status_code = None;
        let mut attempts = 0u32;

        for attempt in 0..=self.retry_delays.len() {
            if attempt > 0 {
                tokio::time::sleep(self.retry_delays[attempt - 1])
                    .outside()
                    .await;
            }
            attempts += 1;
            let res = self
                .client
                .post(&self.url)
                .header(http::header::CONTENT_TYPE, "application/json")
                .header(http::header::USER_AGENT, CALL_AND_SMS_GATEWAY_USER_AGENT)
                .header("x-oneuptime-event", event.as_str())
                .header("x-oneuptime-signature", &signature)
                .body(body.clone())
                .send()
                .outside()
                .await;

            match res {
                Ok(resp) if resp.status().is_success() => {
                    let code = resp.status().as_u16();
                    return GatewaySendOutcome {
                        delivered: true,
                        status_code: Some(code),
                        attempts,
                        message: sent_to_gateway(code),
                    };
                }
                Ok(resp) => {
                    let code = resp.status().as_u16();
                    status_code = Some(code);
                    // Only a gateway that is down, overloaded or slow may answer otherwise.
                    if !(code == 408 || code == 429 || code >= 500) {
                        break;
                    }
                }
                Err(_) => status_code = None,
            }
        }

        GatewaySendOutcome {
            delivered: false,
            status_code,
            attempts,
            message: not_delivered(status_code, attempts),
        }
    }
}

/// That a gateway did not take a message in so many `tries`, by what it answered to the last.
pub(super) fn not_delivered(status: Option<u16>, tries: u32) -> String {
    let became = status.map_or_else(
        || "could not be reached".to_owned(),
        |status| format!("answered HTTP {status}"),
    );
    let words = format!("Not delivered: {CALL_AND_SMS_GATEWAY_NAME} {became}.");
    tried(&words, tries)
}

/// That a gateway took a message, by what it answered (`getSentToCallAndSmsGatewayMessage`).
pub(super) fn sent_to_gateway(status: u16) -> String {
    format!("Sent to {CALL_AND_SMS_GATEWAY_NAME} (HTTP {status}).")
}

/// Verifies a dual-lock Call & SMS Gateway status callback: checks BOTH
/// `X-OneUptime-Signature: sha256=<hex>` AND constant-time URL `:token`.
pub fn verify_gateway_status_callback(
    secret: &str,
    signature_header: &str,
    raw_body: &[u8],
    expected_url_token: &str,
    presented_url_token: &str,
) -> bool {
    if expected_url_token.is_empty()
        || !bool::from(
            presented_url_token
                .as_bytes()
                .ct_eq(expected_url_token.as_bytes()),
        )
    {
        return false;
    }
    verify_sha256_signature(secret, raw_body, signature_header)
}
