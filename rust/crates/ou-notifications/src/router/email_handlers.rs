//! Email send and provider webhook event handlers (`/email/send`, `/email/events/{provider}`).

use super::*;
use crate::email::{
    verify_amazon_sns_event, verify_mailgun_event, verify_postmark_event, verify_resend_event,
    verify_sendgrid_event,
};
use crate::email_service::{send_mail_of_request_body, EmailSendError};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_cache::AtomicCacheBackend;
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

/// 2-day deduplication window for verified email delivery/bounce/complaint events (`#14452` F4).
const EMAIL_EVENT_DEDUPE_TTL_SECS: i64 = 2 * 24 * 60 * 60;
/// Maximum entries kept in the process-local fallback dedupe map (single-node / unit tests).
const MAX_LOCAL_EMAIL_DEDUPE_ENTRIES: usize = 10_000;
/// Maximum byte length allowed for an Amazon SNS signing certificate PEM response (64 KiB).
const MAX_SNS_CERT_BYTES: usize = 64 * 1024;

fn email_event_dedupe_cache() -> &'static RwLock<HashMap<String, i64>> {
    static CACHE: OnceLock<RwLock<HashMap<String, i64>>> = OnceLock::new();
    CACHE.get_or_init(|| RwLock::new(HashMap::new()))
}

fn email_event_local_cache_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn email_event_dedupe_key(provider: &str, ev: &ParsedEmailEvent) -> String {
    let raw = format!(
        "{provider}:{:?}:{}:{}",
        ev.kind,
        ev.message_ids.join(","),
        ev.recipient.as_deref().unwrap_or("")
    );
    format!(
        "email-event-dedupe:{}",
        ou_crypto::sha256_hex(raw.as_bytes())
    )
}

fn claim_email_event_dedupe_local(key: &str) -> bool {
    let now = Utc::now().timestamp();
    if let Ok(mut guard) = email_event_dedupe_cache().write() {
        if guard.len() >= MAX_LOCAL_EMAIL_DEDUPE_ENTRIES {
            guard.retain(|_, seen_at| now - *seen_at < EMAIL_EVENT_DEDUPE_TTL_SECS);
            if guard.len() >= MAX_LOCAL_EMAIL_DEDUPE_ENTRIES {
                // Still full within the 48h window: evict the oldest half to bound memory.
                let mut entries: Vec<(String, i64)> =
                    guard.iter().map(|(k, v)| (k.clone(), *v)).collect();
                entries.sort_by_key(|(_, ts)| *ts);
                let drop_count = guard.len() / 2;
                for (old_key, _) in entries.into_iter().take(drop_count) {
                    guard.remove(&old_key);
                }
            }
        }
        if let Some(&seen_at) = guard.get(key) {
            if now - seen_at < EMAIL_EVENT_DEDUPE_TTL_SECS {
                return false;
            }
        }
        guard.insert(key.to_owned(), now);
    }
    true
}

async fn claim_email_event_dedupe(
    state: &NotificationRouterState,
    provider: &str,
    ev: &ParsedEmailEvent,
) -> bool {
    if ev.message_ids.is_empty() {
        return true;
    }
    let key = email_event_dedupe_key(provider, ev);
    let ttl = Duration::from_secs(u64::try_from(EMAIL_EVENT_DEDUPE_TTL_SECS).unwrap_or(172_800));
    if let Some(cache) = &state.cache {
        if let Some(valkey) = cache.as_valkey() {
            match valkey.set_if_absent(&key, "1".to_owned(), ttl).await {
                Ok(claimed) => return claimed,
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        provider,
                        "Valkey email event dedupe failed; falling back to bounded local cache"
                    );
                }
            }
        } else {
            let _guard = email_event_local_cache_lock().lock().await;
            match cache.get(&key).await {
                Ok(Some(_)) => return false,
                Ok(None) => match cache.set(&key, "1".to_owned(), ttl).await {
                    Ok(()) => return true,
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            provider,
                            "CacheBackend email event dedupe set failed; falling back to local cache"
                        );
                    }
                },
                Err(err) => {
                    tracing::warn!(
                        error = %err,
                        provider,
                        "CacheBackend email event dedupe get failed; falling back to local cache"
                    );
                }
            }
        }
    }
    claim_email_event_dedupe_local(&key)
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

struct ParsedEmailEvent {
    kind: EmailDeliveryEventKind,
    message_ids: Vec<String>,
    recipient: Option<String>,
    detail: Option<String>,
    code: Option<String>,
}

fn parse_verified_email_events(provider: &str, body: &[u8]) -> Vec<ParsedEmailEvent> {
    let Ok(parsed) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    match provider {
        "sendgrid" => {
            let items: Vec<&Value> = match parsed.as_array() {
                Some(arr) => arr.iter().collect(),
                None => vec![&parsed],
            };
            for ev in items {
                let ev_type = ev
                    .get("event")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let kind = match ev_type.as_str() {
                    "delivered" => EmailDeliveryEventKind::Delivered,
                    "bounce" | "dropped" | "blocked" => EmailDeliveryEventKind::Bounced,
                    "spamreport" => EmailDeliveryEventKind::Spam,
                    _ => continue,
                };
                let mut ids = Vec::new();
                for key in ["sg_message_id", "smtp-id", "smtp_id"] {
                    if let Some(s) = ev
                        .get(key)
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        ids.push(s.to_owned());
                    }
                }
                let recipient = ev.get("email").and_then(Value::as_str).map(str::to_owned);
                let detail = ev
                    .get("reason")
                    .or_else(|| ev.get("response"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let code = ev.get("status").and_then(Value::as_str).map(str::to_owned);
                out.push(ParsedEmailEvent {
                    kind,
                    message_ids: ids,
                    recipient,
                    detail,
                    code,
                });
            }
        }
        "mailgun" => {
            let ev_data = parsed.get("event-data").unwrap_or(&parsed);
            let ev_name = ev_data
                .get("event")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let kind = match ev_name.as_str() {
                "delivered" => Some(EmailDeliveryEventKind::Delivered),
                "failed" | "bounced" | "rejected" => Some(EmailDeliveryEventKind::Bounced),
                "complained" => Some(EmailDeliveryEventKind::Spam),
                _ => None,
            };
            if let Some(kind) = kind {
                let mut ids = Vec::new();
                if let Some(s) = ev_data
                    .pointer("/message/headers/message-id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    ids.push(s.to_owned());
                }
                let recipient = ev_data
                    .get("recipient")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let detail = ev_data
                    .pointer("/delivery-status/message")
                    .or_else(|| ev_data.pointer("/delivery-status/description"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let code = ev_data.pointer("/delivery-status/code").and_then(|v| {
                    v.as_i64()
                        .map(|n| n.to_string())
                        .or_else(|| v.as_str().map(str::to_owned))
                });
                out.push(ParsedEmailEvent {
                    kind,
                    message_ids: ids,
                    recipient,
                    detail,
                    code,
                });
            }
        }
        "postmark" => {
            let record_type = parsed
                .get("RecordType")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let kind = match record_type.as_str() {
                "delivery" => Some(EmailDeliveryEventKind::Delivered),
                "bounce" => Some(EmailDeliveryEventKind::Bounced),
                "spamcomplaint" => Some(EmailDeliveryEventKind::Spam),
                _ => None,
            };
            if let Some(kind) = kind {
                let mut ids = Vec::new();
                if let Some(s) = parsed
                    .get("MessageID")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    ids.push(s.to_owned());
                }
                let recipient = parsed
                    .get("Recipient")
                    .or_else(|| parsed.get("Email"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let detail = parsed
                    .get("Description")
                    .or_else(|| parsed.get("Details"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let code = parsed
                    .get("TypeCode")
                    .and_then(|v| v.as_i64().map(|n| n.to_string()));
                out.push(ParsedEmailEvent {
                    kind,
                    message_ids: ids,
                    recipient,
                    detail,
                    code,
                });
            }
        }
        "resend" => {
            let ev_type = parsed
                .get("type")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let kind = match ev_type.as_str() {
                "email.delivered" => Some(EmailDeliveryEventKind::Delivered),
                "email.bounced" | "email.failed" => Some(EmailDeliveryEventKind::Bounced),
                "email.complained" => Some(EmailDeliveryEventKind::Spam),
                _ => None,
            };
            if let Some(kind) = kind {
                let mut ids = Vec::new();
                if let Some(s) = parsed
                    .pointer("/data/email_id")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    ids.push(s.to_owned());
                }
                let recipient = parsed
                    .pointer("/data/to/0")
                    .or_else(|| parsed.pointer("/data/to"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let detail = parsed
                    .pointer("/data/bounce/message")
                    .or_else(|| parsed.pointer("/data/reason"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                out.push(ParsedEmailEvent {
                    kind,
                    message_ids: ids,
                    recipient,
                    detail,
                    code: None,
                });
            }
        }
        "amazon-ses" => {
            let inner: Value = parsed
                .get("Message")
                .and_then(Value::as_str)
                .and_then(|s| serde_json::from_str::<Value>(s).ok())
                .unwrap_or(parsed);
            let ev_type = inner
                .get("eventType")
                .or_else(|| inner.get("notificationType"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let kind = match ev_type.as_str() {
                "delivery" => Some(EmailDeliveryEventKind::Delivered),
                "bounce" | "reject" => Some(EmailDeliveryEventKind::Bounced),
                "complaint" => Some(EmailDeliveryEventKind::Spam),
                _ => None,
            };
            if let Some(kind) = kind {
                let mut ids = Vec::new();
                if let Some(s) = inner
                    .pointer("/mail/messageId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    ids.push(s.to_owned());
                }
                let recipient = inner
                    .pointer("/bounce/bouncedRecipients/0/emailAddress")
                    .or_else(|| inner.pointer("/complaint/complainedRecipients/0/emailAddress"))
                    .or_else(|| inner.pointer("/delivery/recipients/0"))
                    .or_else(|| inner.pointer("/mail/destination/0"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let detail = inner
                    .pointer("/bounce/bouncedRecipients/0/diagnosticCode")
                    .or_else(|| inner.pointer("/bounce/bounceSubType"))
                    .or_else(|| inner.pointer("/complaint/complaintFeedbackType"))
                    .or_else(|| inner.pointer("/delivery/smtpResponse"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                let code = inner
                    .pointer("/bounce/bouncedRecipients/0/status")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                out.push(ParsedEmailEvent {
                    kind,
                    message_ids: ids,
                    recipient,
                    detail,
                    code,
                });
            }
        }
        _ => {}
    }
    out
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
    let not_set_up = || {
        json_error(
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
                return json_error(StatusCode::BAD_REQUEST, "invalid json");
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
                return json_error(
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
        return json_error(
            StatusCode::UNAUTHORIZED,
            verification.message.unwrap_or_default(),
        );
    }

    if let Some(sub_url) = sns_subscribe_url.as_deref() {
        if alt_callbacks::is_valid_aws_sns_subscribe_url(sub_url)
            && !alt_callbacks::confirm_aws_sns_subscription(sub_url).await
        {
            tracing::warn!("Failed confirming Amazon SNS subscription");
        }
    }

    if let Some(store) = &state.data_store {
        for ev in parse_verified_email_events(&provider, &body) {
            if !claim_email_event_dedupe(&state, &provider, &ev).await {
                continue;
            }
            if let Err(err) = store
                .record_email_delivery_event(
                    &provider,
                    ev.kind,
                    &ev.message_ids,
                    ev.recipient.as_deref(),
                    ev.detail.as_deref(),
                    ev.code.as_deref(),
                )
                .await
            {
                tracing::warn!(
                    error = %err,
                    provider = %provider,
                    "Failed recording verified email delivery event"
                );
            }
        }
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
    async fn sns_cert_validation_cache_dedupe_eviction_and_event_parsing(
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

        // 3. Local dedupe duplicate rejection and bounded eviction when full.
        let unique_key = format!("test-dedupe-{}", Uuid::new_v4().simple());
        assert!(claim_email_event_dedupe_local(&unique_key));
        assert!(!claim_email_event_dedupe_local(&unique_key));
        {
            let now = Utc::now().timestamp();
            if let Ok(mut guard) = email_event_dedupe_cache().write() {
                for i in 0..MAX_LOCAL_EMAIL_DEDUPE_ENTRIES {
                    guard.insert(
                        format!("bulk-evict-{i}"),
                        now - i64::try_from(i).unwrap_or(0),
                    );
                }
            }
        }
        let after_evict = format!("test-after-evict-{}", Uuid::new_v4().simple());
        assert!(claim_email_event_dedupe_local(&after_evict));

        // 4. CacheBackend get/set error fallback to bounded local dedupe.
        let ev_get = ParsedEmailEvent {
            kind: EmailDeliveryEventKind::Delivered,
            message_ids: vec![format!("msg-get-{}", Uuid::new_v4().simple())],
            recipient: Some("a@example.com".to_owned()),
            detail: None,
            code: None,
        };
        let s_get = NotificationRouterState {
            cache: Some(Arc::new(FailingCache { fail_get: true })),
            ..NotificationRouterState::default()
        };
        assert!(claim_email_event_dedupe(&s_get, "sendgrid", &ev_get).await);
        assert!(!claim_email_event_dedupe(&s_get, "sendgrid", &ev_get).await);

        let ev_set = ParsedEmailEvent {
            kind: EmailDeliveryEventKind::Bounced,
            message_ids: vec![format!("msg-set-{}", Uuid::new_v4().simple())],
            recipient: Some("b@example.com".to_owned()),
            detail: None,
            code: None,
        };
        let s_set = NotificationRouterState {
            cache: Some(Arc::new(FailingCache { fail_get: false })),
            ..NotificationRouterState::default()
        };
        assert!(claim_email_event_dedupe(&s_set, "sendgrid", &ev_set).await);
        assert!(!claim_email_event_dedupe(&s_set, "sendgrid", &ev_set).await);

        // 5. parse_verified_email_events for mailgun, resend, and amazon-ses (Delivery/Bounce/Reject/Complaint/unknown).
        let mg_delivered = serde_json::to_vec(&json!({
            "event-data": {
                "event": "delivered",
                "recipient": "mg@example.com",
                "message": { "headers": { "message-id": "<mg-1@example.com>" } }
            }
        }))?;
        let parsed_mg = parse_verified_email_events("mailgun", &mg_delivered);
        assert_eq!(parsed_mg.len(), 1);
        assert_eq!(parsed_mg[0].kind, EmailDeliveryEventKind::Delivered);

        let mg_spam = serde_json::to_vec(&json!({
            "event-data": { "event": "complained", "recipient": "mg@example.com" }
        }))?;
        assert_eq!(
            parse_verified_email_events("mailgun", &mg_spam)[0].kind,
            EmailDeliveryEventKind::Spam
        );
        let mg_other = serde_json::to_vec(&json!({
            "event-data": { "event": "opened" }
        }))?;
        assert!(parse_verified_email_events("mailgun", &mg_other).is_empty());

        let rs_delivered = serde_json::to_vec(&json!({
            "type": "email.delivered",
            "data": { "email_id": "rs-1", "to": ["r@example.com"] }
        }))?;
        assert_eq!(
            parse_verified_email_events("resend", &rs_delivered)[0].kind,
            EmailDeliveryEventKind::Delivered
        );
        let rs_spam = serde_json::to_vec(&json!({
            "type": "email.complained",
            "data": { "email_id": "rs-2", "to": "r@example.com" }
        }))?;
        assert_eq!(
            parse_verified_email_events("resend", &rs_spam)[0].kind,
            EmailDeliveryEventKind::Spam
        );
        let rs_other = serde_json::to_vec(&json!({ "type": "email.clicked" }))?;
        assert!(parse_verified_email_events("resend", &rs_other).is_empty());

        let ses_delivery = serde_json::to_vec(&json!({
            "Message": serde_json::to_string(&json!({
                "eventType": "Delivery",
                "mail": { "messageId": "ses-del-1", "destination": ["d@example.com"] },
                "delivery": { "recipients": ["d@example.com"], "smtpResponse": "250 OK" }
            }))?
        }))?;
        let del_evs = parse_verified_email_events("amazon-ses", &ses_delivery);
        assert_eq!(del_evs.len(), 1);
        assert_eq!(del_evs[0].kind, EmailDeliveryEventKind::Delivered);
        assert_eq!(del_evs[0].message_ids, vec!["ses-del-1"]);
        assert_eq!(del_evs[0].detail.as_deref(), Some("250 OK"));

        let ses_bounce = serde_json::to_vec(&json!({
            "Message": serde_json::to_string(&json!({
                "notificationType": "Bounce",
                "mail": { "messageId": "ses-bnc-1" },
                "bounce": {
                    "bounceSubType": "General",
                    "bouncedRecipients": [{
                        "emailAddress": "b@example.com",
                        "status": "5.1.1",
                        "diagnosticCode": "550 No such user"
                    }]
                }
            }))?
        }))?;
        let bnc_evs = parse_verified_email_events("amazon-ses", &ses_bounce);
        assert_eq!(bnc_evs[0].kind, EmailDeliveryEventKind::Bounced);
        assert_eq!(bnc_evs[0].code.as_deref(), Some("5.1.1"));
        assert_eq!(bnc_evs[0].detail.as_deref(), Some("550 No such user"));

        let ses_complaint = serde_json::to_vec(&json!({
            "eventType": "Complaint",
            "mail": { "messageId": "ses-cmp-1" },
            "complaint": {
                "complaintFeedbackType": "abuse",
                "complainedRecipients": [{ "emailAddress": "c@example.com" }]
            }
        }))?;
        let cmp_evs = parse_verified_email_events("amazon-ses", &ses_complaint);
        assert_eq!(cmp_evs[0].kind, EmailDeliveryEventKind::Spam);
        assert_eq!(cmp_evs[0].recipient.as_deref(), Some("c@example.com"));

        let ses_other = serde_json::to_vec(&json!({ "eventType": "Open" }))?;
        assert!(parse_verified_email_events("amazon-ses", &ses_other).is_empty());

        // Single JSON object for SendGrid (not array), unknown event skipped, destination[0] fallback for SES, unknown provider
        let sg_single = serde_json::to_vec(&json!({
            "event": "delivered",
            "sg_message_id": "sg-single-1",
            "email": "s@example.com"
        }))?;
        assert_eq!(parse_verified_email_events("sendgrid", &sg_single).len(), 1);
        let sg_skip = serde_json::to_vec(&json!([{"event": "open", "email": "x@example.com"}]))?;
        assert!(parse_verified_email_events("sendgrid", &sg_skip).is_empty());
        let ses_dest_fallback = serde_json::to_vec(&json!({
            "eventType": "Delivery",
            "mail": { "messageId": "ses-d0", "destination": ["dest0@example.com"] },
            "delivery": { "recipients": [] }
        }))?;
        let d0 = parse_verified_email_events("amazon-ses", &ses_dest_fallback);
        assert_eq!(d0.len(), 1);
        assert_eq!(d0[0].recipient.as_deref(), Some("dest0@example.com"));
        assert!(parse_verified_email_events("unknown-provider", b"{}").is_empty());
        assert!(parse_verified_email_events("sendgrid", b"not-json").is_empty());

        Ok(())
    }
}
