//! Email send and provider webhook event handlers (`/email/send`, `/email/events/{provider}`).

use super::email_event_refusals::{ask_again, refuse};
use super::*;
use crate::delivery_reports::email_event_provider;
use crate::email::{
    verify_mailgun_event, verify_postmark_event, verify_resend_event, verify_sendgrid_event,
    SnsMessage,
};
use crate::email_events::{self, EmailEvent};
use crate::email_service::{send_mail_of_request_body, EmailSendError};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_delivery_ledger::DeliveryProvider;
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

// ============================================================================
// Email Handlers
// ============================================================================

/// `POST /email/send` (`Notification/API/Mail.ts`): sends the email the body asks
/// for, answering `{}` once it went, or the exception that stopped it, as
/// `expressErrorHandler` answers one.
pub(super) async fn handle_email_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(body) => body,
        Err(answer) => return answer,
    };
    let sent = match &state.mail_service {
        Some(service) => send_mail_of_request_body(service, &body).await,
        None => Err(EmailSendError::Failed(
            "The mail service is not set up.".to_string(),
        )),
    };
    match sent {
        Ok(()) => (StatusCode::OK, Json(json!({}))).into_response(),
        Err(error) => match error.exception_code() {
            Some(code) => answers::exception_answer(code, &error.to_string(), &request_id),
            None => {
                tracing::error!("An email was not sent: {error}");
                answers::unexplained_answer(&request_id)
            }
        },
    }
}

/// How long a verified event of an email provider is remembered as taken (`#14452` F4).
const EMAIL_EVENT_KEPT_FOR: Duration = Duration::from_secs(2 * 24 * 60 * 60);

fn email_event_dedupe_key(ev: &EmailEvent) -> String {
    let raw = format!(
        "{}:{:?}:{}:{}",
        ev.service.as_str(),
        ev.kind,
        ev.message_ids.join(","),
        ev.recipient.as_deref().unwrap_or("")
    );
    format!(
        "email-event-dedupe:{}",
        ou_crypto::sha256_hex(raw.as_bytes())
    )
}

/// Whether the event did not come before. One that names no message cannot be told apart.
async fn is_first_email_event(state: &NotificationRouterState, ev: &EmailEvent) -> bool {
    if ev.message_ids.is_empty() {
        return true;
    }
    state
        .seen_email_events
        .is_first(
            state.cache.as_deref(),
            &email_event_dedupe_key(ev),
            EMAIL_EVENT_KEPT_FOR,
        )
        .await
}

/// Takes the event again when it is sent again.
async fn forget_email_event(state: &NotificationRouterState, ev: &EmailEvent) {
    state
        .seen_email_events
        .forget(state.cache.as_deref(), &email_event_dedupe_key(ev))
        .await;
}

/// Maximum length accepted for a Standard Webhooks / Svix header value (`MAX_HEADER_LENGTH`).
const STANDARD_WEBHOOK_MAX_HEADER_LENGTH: usize = 4_096;

/// Reads the first non-empty trimmed header value from `names` (preferring `svix-*` over
/// Standard Webhooks `webhook-*`), rejecting values longer than [`STANDARD_WEBHOOK_MAX_HEADER_LENGTH`].
fn standard_webhook_header<'a>(headers: &'a HeaderMap, names: [&str; 2]) -> Option<&'a str> {
    names.into_iter().find_map(|name| {
        header_str(headers, name)
            .map(str::trim)
            .filter(|value| !value.is_empty() && value.len() <= STANDARD_WEBHOOK_MAX_HEADER_LENGTH)
    })
}

/// Checks a post of `service`'s events with what is saved for that service now: a change counts for
/// the next event, on every server. `Err` is the answer to a post that is not taken.
async fn check_email_event(
    state: &NotificationRouterState,
    service: DeliveryProvider,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<(), Response> {
    let secrets = match &state.data_store {
        Some(store) => {
            let saved = store.load_global_email_event_secrets().await;
            saved.map_err(|error| {
                let what = "what this mail service's events are checked with";
                ask_again(service, what, &error.to_string())
            })?
        }
        None => EmailEventSecrets::default(),
    };
    let not_set_up = || {
        refuse(
            service,
            StatusCode::FORBIDDEN,
            "nothing is saved to check this mail service's events with",
        )
    };
    let verification = match service {
        DeliveryProvider::SendGrid => {
            let key = secrets.sendgrid_verification_key.ok_or_else(not_set_up)?;
            let sig = header_str(headers, "x-twilio-email-event-webhook-signature");
            let ts = header_str(headers, "x-twilio-email-event-webhook-timestamp");
            verify_sendgrid_event(
                &key,
                sig,
                ts,
                &String::from_utf8_lossy(body),
                Utc::now().timestamp(),
            )
        }
        DeliveryProvider::Mailgun => {
            let key = secrets.mailgun_signing_key.ok_or_else(not_set_up)?;
            let posted = serde_json::from_slice::<Value>(body)
                .map_err(|_| refuse(service, StatusCode::BAD_REQUEST, "invalid json"))?;
            let verdict = verify_mailgun_event(&key, &posted, Utc::now().timestamp());
            if verdict.verified {
                // Mailgun signs only `(timestamp, token)` and not `event-data`; record each
                // `(timestamp, token)` nonce for twice the ±300s freshness window so a captured
                // signature cannot be replayed with swapped `event-data`. The same event may come
                // again: one that could not be written down is asked for once more.
                if let (Some(ts), Some(tok)) = (
                    posted
                        .get("signature")
                        .and_then(|s| s.get("timestamp"))
                        .and_then(Value::as_str),
                    posted
                        .get("signature")
                        .and_then(|s| s.get("token"))
                        .and_then(Value::as_str),
                ) {
                    let nonce_key = format!(
                        "mailgun-webhook-nonce:{}",
                        ou_crypto::sha256_hex(format!("{ts}:{tok}").as_bytes())
                    );
                    let is_fresh = state
                        .seen_email_events
                        .is_first_or_same(
                            state.cache.as_deref(),
                            &nonce_key,
                            &ou_crypto::sha256_hex(body),
                            Duration::from_secs(600),
                        )
                        .await;
                    if !is_fresh {
                        return Err(refuse(
                            service,
                            StatusCode::UNAUTHORIZED,
                            "Mailgun webhook signature token has already been used.",
                        ));
                    }
                }
            }
            verdict
        }
        DeliveryProvider::Postmark => {
            let username = secrets.postmark_basic_username.ok_or_else(not_set_up)?;
            let password = secrets.postmark_basic_password.ok_or_else(not_set_up)?;
            verify_postmark_event(&username, &password, header_str(headers, "authorization"))
        }
        DeliveryProvider::Resend => {
            let secret = secrets.resend_webhook_secret.ok_or_else(not_set_up)?;
            let id = standard_webhook_header(headers, ["svix-id", "webhook-id"]);
            let ts = standard_webhook_header(headers, ["svix-timestamp", "webhook-timestamp"]);
            let sig = standard_webhook_header(headers, ["svix-signature", "webhook-signature"]);
            match (id, ts, sig) {
                (Some(id), Some(ts), Some(sig)) => {
                    verify_resend_event(&secret, id, ts, sig, body, Utc::now().timestamp())
                }
                _ => {
                    return Err(refuse(
                        service,
                        StatusCode::UNAUTHORIZED,
                        "The request has no webhook signature. Its svix-id, svix-timestamp and svix-signature headers are missing.",
                    ));
                }
            }
        }
        DeliveryProvider::AmazonSes if !secrets.sns_allowed_topic_arns.is_empty() => {
            return check_sns_message(state, &secrets.sns_allowed_topic_arns, body).await;
        }
        _ => return Err(not_set_up()),
    };
    if verification.verified {
        return Ok(());
    }
    let why = verification.message.unwrap_or_default();
    Err(refuse(service, StatusCode::UNAUTHORIZED, &why))
}

/// Checks that Amazon signed a message of one of `topics`, which brings the events of Amazon SES,
/// and confirms the subscription where that is what it asks for.
async fn check_sns_message(
    state: &NotificationRouterState,
    topics: &[String],
    body: &[u8],
) -> Result<(), Response> {
    let service = DeliveryProvider::AmazonSes;
    let refused = |why: &str| refuse(service, StatusCode::UNAUTHORIZED, why);
    let posted = serde_json::from_slice::<Value>(body).ok();
    let posted = posted
        .filter(Value::is_object)
        .ok_or_else(|| refused("the message is not signed the way Amazon SNS signs one"))?;
    let message = SnsMessage::read(&posted, topics).map_err(refused)?;
    let key = state.sns_signing_key(&message.certificate_url).await;
    let key = key.map_err(|why| {
        let what = "the certificate that Amazon SNS signed it with";
        ask_again(service, what, &why)
    })?;
    if !message.is_signed_with(&key) {
        return Err(refused("SNS RSA signature verification failed."));
    }
    match &message.subscribe_url {
        Some(url) => state.confirm_sns_subscription(url).await,
        None => Ok(()),
    }
}

/// `POST /email/events/{provider}`, answered as Node's `API/EmailEvents.ts` and
/// `Services/EmailEvents/EmailEventIntake.ts` answer it: `404` for a provider whose
/// events the server does not read, `403` while nothing is saved to check its events
/// with, `401` for a post not signed with what is saved, `200` once verified. `503` has it sent
/// again: for a while something cannot be read or written.
pub(super) async fn handle_email_events(
    State(state): State<Arc<NotificationRouterState>>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let service = email_event_provider(&provider);
    if service == DeliveryProvider::None {
        return json_error(StatusCode::NOT_FOUND, "unknown email event provider");
    }
    if let Err(answer) = check_email_event(&state, service, &headers, &body).await {
        return answer;
    }

    // How many events could not be written, and why the first could not.
    let mut unwritten: Option<(usize, String)> = None;
    if let Some(store) = &state.data_store {
        let posted = serde_json::from_slice::<Value>(&body).unwrap_or_default();
        for event in email_events::read(service, &posted) {
            if !is_first_email_event(&state, &event).await {
                continue;
            }
            if let Err(err) = store.record_email_delivery_event(&event).await {
                forget_email_event(&state, &event).await;
                match &mut unwritten {
                    Some((count, _)) => *count += 1,
                    None => unwritten = Some((1, err.to_string())),
                }
            }
        }
    }
    if let Some((count, why)) = unwritten {
        let status = StatusCode::SERVICE_UNAVAILABLE;
        tracing::error!(
            "Could not write {count} email event(s) of {}, which is asked to send them again (HTTP {}): {why}",
            email_events::service_name(service),
            status.as_u16()
        );
        return json_error(status, "an event could not be written down: send it again");
    }

    (
        StatusCode::OK,
        Json(json!({ "accepted": true, "provider": provider })),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ou_cache::{CacheBackend, CacheError};

    /// A cache that keeps nothing, and is read or not.
    #[derive(Debug)]
    struct FailingCache {
        fail_get: bool,
    }

    #[async_trait]
    impl CacheBackend for FailingCache {
        async fn get(&self, _key: &str) -> Result<Option<String>, CacheError> {
            if self.fail_get {
                Err(CacheError::Backend("get down".to_owned()))
            } else {
                Ok(None)
            }
        }
        async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), CacheError> {
            Err(CacheError::Backend("set down".to_owned()))
        }
        async fn delete(&self, _key: &str) -> Result<(), CacheError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn an_event_is_recorded_once_by_a_server_whose_cache_does_not_work() {
        for fail_get in [true, false] {
            let id = format!("message-{}", Uuid::new_v4().simple());
            let delivered = json!({
                "RecordType": "Delivery", "MessageID": id, "Recipient": "ada@example.com",
            });
            let state = NotificationRouterState {
                cache: Some(Arc::new(FailingCache { fail_get })),
                ..NotificationRouterState::default()
            };
            let events = email_events::read(DeliveryProvider::Postmark, &delivered);
            assert_eq!(events.len(), 1);
            for event in &events {
                assert!(is_first_email_event(&state, event).await);
                assert!(!is_first_email_event(&state, event).await);
            }
        }
    }

    #[test]
    fn standard_webhook_header_accepts_svix_and_webhook_fallbacks(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mut headers = HeaderMap::new();
        headers.insert("webhook-id", "  msg_fallback  ".parse()?);
        assert_eq!(
            standard_webhook_header(&headers, ["svix-id", "webhook-id"]),
            Some("msg_fallback")
        );

        // Blank svix-* falls back to webhook-*.
        headers.insert("svix-id", "   ".parse()?);
        assert_eq!(
            standard_webhook_header(&headers, ["svix-id", "webhook-id"]),
            Some("msg_fallback")
        );

        // Non-empty svix-* takes precedence over webhook-*.
        headers.insert("svix-id", "msg_svix".parse()?);
        assert_eq!(
            standard_webhook_header(&headers, ["svix-id", "webhook-id"]),
            Some("msg_svix")
        );

        // Oversized header values are ignored.
        let mut oversized = HeaderMap::new();
        oversized.insert(
            "webhook-signature",
            "a".repeat(STANDARD_WEBHOOK_MAX_HEADER_LENGTH + 1).parse()?,
        );
        assert_eq!(
            standard_webhook_header(&oversized, ["svix-signature", "webhook-signature"]),
            None
        );
        Ok(())
    }
}
