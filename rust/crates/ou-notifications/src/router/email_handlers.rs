//! Email send and provider webhook event handlers (`/email/send`, `/email/events/{provider}`).

use super::email_event_refusals::refuse;
use super::*;
use crate::delivery_reports::email_event_provider;
use crate::email::{
    verify_amazon_sns_event, verify_mailgun_event, verify_postmark_event, verify_resend_event,
    verify_sendgrid_event,
};
use crate::email_events::{self, EmailEvent};
use crate::email_service::{send_mail_of_request_body, EmailSendError};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_runtime::job_places::WaitsOutside;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, OnceLock, RwLock};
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

/// A secret saved to check a mail service's events with: `None` when unset or empty
/// (Node's `EmailEventIntake.isSetUp` reads both as "not set up").
fn saved_secret(secret: &Option<String>) -> Option<&str> {
    secret.as_deref().filter(|value| !value.is_empty())
}

/// Process-wide cache of validated Amazon SNS signing certificates keyed by `CertURL`.
fn sns_cert_cache() -> &'static RwLock<HashMap<String, String>> {
    static CACHE: OnceLock<RwLock<HashMap<String, String>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

/// How long a verified event of an email provider is remembered as taken (`#14452` F4).
const EMAIL_EVENT_KEPT_FOR: Duration = Duration::from_secs(2 * 24 * 60 * 60);
/// Maximum byte length allowed for an Amazon SNS signing certificate PEM response (64 KiB).
const MAX_SNS_CERT_BYTES: usize = 64 * 1024;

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

/// Validates that an AWS SNS `SigningCertURL` points to an official AWS SNS `.pem` URL
/// (`https://sns.<region>.amazonaws.com[.cn]/...pem`).
pub fn is_valid_aws_sns_cert_url(raw_url: &str) -> bool {
    if !alt_callbacks::is_valid_aws_sns_subscribe_url(raw_url) {
        return false;
    }
    reqwest::Url::parse(raw_url.trim())
        .map(|u| u.path().to_ascii_lowercase().ends_with(".pem"))
        .unwrap_or(false)
}

async fn read_bounded_sns_cert_response(mut resp: reqwest::Response) -> Result<String, String> {
    if !resp.status().is_success() {
        return Err(format!("sns signing cert returned HTTP {}", resp.status()));
    }
    if resp
        .content_length()
        .is_some_and(|len| len > MAX_SNS_CERT_BYTES as u64)
    {
        return Err(format!(
            "sns signing cert exceeds {MAX_SNS_CERT_BYTES} byte limit"
        ));
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| format!("failed to read sns signing cert body: {e}"))?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_SNS_CERT_BYTES {
            return Err(format!(
                "sns signing cert exceeds {MAX_SNS_CERT_BYTES} byte limit"
            ));
        }
        bytes.extend_from_slice(&chunk);
    }
    let pem = String::from_utf8(bytes)
        .map_err(|e| format!("sns signing cert body was not valid UTF-8: {e}"))?;
    if !pem.contains("BEGIN CERTIFICATE") {
        return Err("sns signing cert did not contain PEM certificate".to_owned());
    }
    Ok(pem)
}

async fn fetch_sns_cert_unvalidated(cert_url: &str) -> Result<String, String> {
    let client = ou_http_kit::trusting_process_roots(reqwest::Client::builder())
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .map_err(|e| format!("failed to build sns cert client: {e}"))?;
    let resp = client
        .get(cert_url)
        .send()
        .outside()
        .await
        .map_err(|e| format!("failed to fetch sns signing cert: {e}"))?;
    read_bounded_sns_cert_response(resp).await
}

async fn fetch_or_cached_sns_cert(
    cert_url: &str,
    preloaded: &HashMap<String, String>,
) -> Result<String, String> {
    if let Some(pem) = preloaded.get(cert_url) {
        return Ok(pem.clone());
    }
    if let Ok(guard) = sns_cert_cache().read() {
        if let Some(pem) = guard.get(cert_url) {
            return Ok(pem.clone());
        }
    }
    if !is_valid_aws_sns_cert_url(cert_url) {
        return Err("certificate url is not a valid amazon sns pem url".to_owned());
    }
    let pem = fetch_sns_cert_unvalidated(cert_url).await?;
    if let Ok(mut guard) = sns_cert_cache().write() {
        if guard.len() > 64 {
            guard.clear();
        }
        guard.insert(cert_url.to_owned(), pem.clone());
    }
    Ok(pem)
}

async fn merge_email_event_secrets(state: &NotificationRouterState) -> EmailEventSecrets {
    let mut merged = state.email_event_secrets.clone();
    if let Some(store) = &state.data_store {
        if let Ok(db) = store.load_global_email_event_secrets().await {
            if merged
                .sendgrid_verification_key
                .as_deref()
                .unwrap_or("")
                .is_empty()
            {
                merged.sendgrid_verification_key = db.sendgrid_verification_key;
            }
            if merged
                .mailgun_signing_key
                .as_deref()
                .unwrap_or("")
                .is_empty()
            {
                merged.mailgun_signing_key = db.mailgun_signing_key;
            }
            if merged
                .postmark_basic_username
                .as_deref()
                .unwrap_or("")
                .is_empty()
            {
                merged.postmark_basic_username = db.postmark_basic_username;
            }
            if merged
                .postmark_basic_password
                .as_deref()
                .unwrap_or("")
                .is_empty()
            {
                merged.postmark_basic_password = db.postmark_basic_password;
            }
            if merged
                .resend_webhook_secret
                .as_deref()
                .unwrap_or("")
                .is_empty()
            {
                merged.resend_webhook_secret = db.resend_webhook_secret;
            }
            for arn in db.sns_allowed_topic_arns {
                if !merged.sns_allowed_topic_arns.contains(&arn) {
                    merged.sns_allowed_topic_arns.push(arn);
                }
            }
        }
    }
    merged
}

/// `POST /email/events/{provider}`, answered as Node's `API/EmailEvents.ts` and
/// `Services/EmailEvents/EmailEventIntake.ts` answer it: `404` for a provider whose
/// events the server does not read, `403` while nothing is saved to check its events
/// with, `401` for a post not signed with what is saved, `200` once verified.
pub(super) async fn handle_email_events(
    State(state): State<Arc<NotificationRouterState>>,
    Path(provider): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let secrets = merge_email_event_secrets(&state).await;
    let service = email_event_provider(&provider);
    let not_set_up = || {
        refuse(
            service,
            StatusCode::FORBIDDEN,
            "nothing is saved to check this mail service's events with",
        )
    };
    let mut sns_subscribe_url: Option<String> = None;
    let verification = match provider.as_str() {
        "sendgrid" => {
            let Some(key) = saved_secret(&secrets.sendgrid_verification_key) else {
                return not_set_up();
            };
            let sig = header_str(&headers, "x-twilio-email-event-webhook-signature");
            let ts = header_str(&headers, "x-twilio-email-event-webhook-timestamp");
            verify_sendgrid_event(key, sig, ts, &String::from_utf8_lossy(&body))
        }
        "mailgun" => {
            let Some(key) = saved_secret(&secrets.mailgun_signing_key) else {
                return not_set_up();
            };
            let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
                return refuse(service, StatusCode::BAD_REQUEST, "invalid json");
            };
            verify_mailgun_event(key, &parsed)
        }
        "postmark" => {
            let (Some(user), Some(pass)) = (
                saved_secret(&secrets.postmark_basic_username),
                saved_secret(&secrets.postmark_basic_password),
            ) else {
                return not_set_up();
            };
            verify_postmark_event(user, pass, header_str(&headers, "authorization"))
        }
        "resend" => {
            let Some(secret) = saved_secret(&secrets.resend_webhook_secret) else {
                return not_set_up();
            };
            let id = header_str(&headers, "svix-id").unwrap_or("");
            let ts = header_str(&headers, "svix-timestamp").unwrap_or("");
            let sig = header_str(&headers, "svix-signature").unwrap_or("");
            verify_resend_event(secret, id, ts, sig, &body, Utc::now().timestamp())
        }
        "amazon-ses" => {
            if secrets.sns_allowed_topic_arns.is_empty() {
                return not_set_up();
            }
            let Some(message) = serde_json::from_slice::<Value>(&body)
                .ok()
                .filter(Value::is_object)
            else {
                return refuse(
                    service,
                    StatusCode::UNAUTHORIZED,
                    "the message is not signed the way Amazon SNS signs one",
                );
            };
            if message.get("Type").and_then(Value::as_str) == Some("SubscriptionConfirmation") {
                if let Some(url) = message.get("SubscribeURL").and_then(Value::as_str) {
                    sns_subscribe_url = Some(url.to_owned());
                }
            }
            let fetched_cert = if let Some(cert_url) =
                message.get("SigningCertURL").and_then(Value::as_str)
            {
                match fetch_or_cached_sns_cert(cert_url, &secrets.sns_cert_pem_by_url).await {
                    Ok(pem) => Some((cert_url.to_owned(), pem)),
                    Err(err) => {
                        tracing::warn!(error = %err, "Failed fetching Amazon SNS signing certificate");
                        None
                    }
                }
            } else {
                None
            };
            verify_amazon_sns_event(&message, &secrets.sns_allowed_topic_arns, |cert_url| {
                if let Some((ref u, ref pem)) = fetched_cert {
                    if u == cert_url {
                        return Ok(pem.clone());
                    }
                }
                secrets
                    .sns_cert_pem_by_url
                    .get(cert_url)
                    .cloned()
                    .ok_or_else(|| "certificate not cached".to_owned())
            })
        }
        _ => return json_error(StatusCode::NOT_FOUND, "unknown email event provider"),
    };

    if !verification.verified {
        let why = verification.message.unwrap_or_default();
        return refuse(service, StatusCode::UNAUTHORIZED, &why);
    }

    // Its address was checked with its signature: only one of Amazon's comes this far.
    if let Some(sub_url) = sns_subscribe_url.as_deref() {
        if let Err(answer) = alt_callbacks::confirm_aws_sns_subscription(&state, sub_url).await {
            return answer;
        }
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
mod sns_cert_and_dedupe_tests {
    use super::*;
    use async_trait::async_trait;
    use axum::body::Body;
    use axum::http::header;
    use axum::routing::get;
    use axum::Router;
    use ou_cache::{CacheBackend, CacheError};
    use ou_delivery_ledger::DeliveryProvider;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[tokio::test]
    async fn sns_cert_fetch_caps_body_size_and_disables_redirects(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let app = Router::new()
            .route(
                "/oversized.pem",
                get(|| async {
                    format!(
                        "-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n",
                        "A".repeat(MAX_SNS_CERT_BYTES + 1_024)
                    )
                }),
            )
            .route(
                "/redirect.pem",
                get(|| async {
                    (
                        StatusCode::FOUND,
                        [(header::LOCATION, "/valid.pem")],
                        Body::empty(),
                    )
                }),
            )
            .route(
                "/valid.pem",
                get(|| async { "-----BEGIN CERTIFICATE-----\nMIIB\n-----END CERTIFICATE-----\n" }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        // Raw chunked HTTP/1.1 server (no Content-Length) returning > 64 KiB across two chunks.
        let chunked_listener = TcpListener::bind("127.0.0.1:0").await?;
        let chunked_base = format!("http://{}", chunked_listener.local_addr()?);
        let chunked_server = tokio::spawn(async move {
            if let Ok((mut stream, _)) = chunked_listener.accept().await {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf).await;
                let c1 = format!("-----BEGIN CERTIFICATE-----\n{}", "B".repeat(40_000));
                let c2 = format!("{}\n-----END CERTIFICATE-----\n", "C".repeat(40_000));
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: text/plain\r\n\r\n{:x}\r\n{c1}\r\n{:x}\r\n{c2}\r\n0\r\n\r\n",
                    c1.len(),
                    c2.len()
                );
                let _ = stream.write_all(resp.as_bytes()).await;
            }
        });

        let oversized = fetch_sns_cert_unvalidated(&format!("{base}/oversized.pem")).await;
        assert!(
            oversized.is_err_and(|e| e.contains("byte limit")),
            "oversized Content-Length SNS cert must be rejected"
        );

        let oversized_chunked =
            fetch_sns_cert_unvalidated(&format!("{chunked_base}/oversized-chunked.pem")).await;
        assert!(
            oversized_chunked.is_err_and(|e| e.contains("byte limit")),
            "oversized chunked SNS cert must be rejected"
        );

        let redirected = fetch_sns_cert_unvalidated(&format!("{base}/redirect.pem")).await;
        assert!(
            redirected.is_err_and(|e| e.contains("302")),
            "redirecting SNS cert URL must not be followed"
        );

        let valid = fetch_sns_cert_unvalidated(&format!("{base}/valid.pem")).await?;
        assert!(valid.contains("BEGIN CERTIFICATE"));

        server.abort();
        chunked_server.abort();
        Ok(())
    }

    #[tokio::test]
    async fn sns_cert_validation_cache_and_dedupe_eviction(
    ) -> Result<(), Box<dyn std::error::Error>> {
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
            async fn set(
                &self,
                _key: &str,
                _value: String,
                _ttl: Duration,
            ) -> Result<(), CacheError> {
                Err(CacheError::Backend("set down".to_owned()))
            }
            async fn delete(&self, _key: &str) -> Result<(), CacheError> {
                Ok(())
            }
        }

        // 1. read_bounded_sns_cert_response rejects non-UTF8 and non-PEM bodies.
        let app = Router::new()
            .route("/nonutf8.pem", get(|| async { vec![0xffu8, 0xfe, 0xfd] }))
            .route("/notpem.pem", get(|| async { "just plain text" }));
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        assert!(fetch_sns_cert_unvalidated(&format!("{base}/nonutf8.pem"))
            .await
            .is_err_and(|e| e.contains("UTF-8")));
        assert!(fetch_sns_cert_unvalidated(&format!("{base}/notpem.pem"))
            .await
            .is_err_and(|e| e.contains("PEM certificate")));
        server.abort();

        // 2. fetch_or_cached_sns_cert hits in-memory cache and rejects invalid SNS cert URLs.
        let cached_url = format!(
            "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-{}.pem",
            Uuid::new_v4().simple()
        );
        if let Ok(mut guard) = sns_cert_cache().write() {
            guard.insert(
                cached_url.clone(),
                "-----BEGIN CERTIFICATE-----\nCACHED\n-----END CERTIFICATE-----".to_owned(),
            );
        }
        let hit = fetch_or_cached_sns_cert(&cached_url, &HashMap::new()).await?;
        assert!(hit.contains("CACHED"));

        let invalid =
            fetch_or_cached_sns_cert("https://evil.example.com/cert.pem", &HashMap::new()).await;
        assert!(invalid.is_err_and(|e| e.contains("not a valid amazon sns pem url")));

        // 3. An event is recorded once by a server whose cache does not work.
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
        Ok(())
    }
}
