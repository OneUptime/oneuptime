//! The server's Telegram bot, what Telegram and Meta send this server, and whom it signs in to AWS
//! as.

use super::whatsapp_reports::{note_whatsapp_health, tell_page_of_whatsapp};
use super::*;
use crate::delivery_reports::{count_whatsapp_report, whatsapp_delivery_status};
use crate::handlebars::escape_html;
use crate::installation_brand::installation_brand;
use crate::messaging_push::{
    is_valid_telegram_secret_token, verify_whatsapp_signature, MessagingError, TelegramClient,
    TelegramMessage, WhatsAppDeliveryStatus, TELEGRAM_NOT_REACHED,
};
use crate::rules::js_number;
use crate::sending_health::ServerSendingChannel;
use crate::telegram_updates::{handle_telegram_update, TelegramUpdateContext};
use crate::whatsapp_store::{build_whatsapp_status_message, WhatsAppStatusTransition};
use crate::whose_failure::{went_out, FailedSend};
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_security::{VerificationCodeRateLimit, VerificationCodeRateLimitConfig};
use ou_wire::ExceptionCode;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

/// How long after what it reports of a message Meta is asked to report it again, in seconds. No
/// log knows the message, and one is on its way whose id Meta has not said yet: it may be that.
const REPORTED_AGAIN_FOR_SECS: i64 = 10 * 60;

/// The address Telegram sends the bot's messages to (`validateTelegramWebhookUrl`), or what is
/// wrong with it.
fn validate_telegram_webhook_url(raw: &str) -> Result<String, &'static str> {
    let Ok(parsed) = reqwest::Url::parse(raw.trim()) else {
        return Err("Webhook URL must be a valid HTTPS address (for example, https://status.example.com/api/notification/telegram/webhook).");
    };
    if parsed.scheme() != "https" {
        return Err("Telegram webhooks require an HTTPS URL. Turn on Poll Telegram for Messages instead, or configure HTTPS for your OneUptime server.");
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("Webhook URL must not include embedded credentials.");
    }
    Ok(parsed.to_string())
}

fn telegram_client_for_state(state: &NotificationRouterState) -> TelegramClient {
    state
        .telegram_client
        .as_deref()
        .cloned()
        .unwrap_or_default()
}

/// `GET /server-aws-identity?region=` (Node's `ServerAwsIdentity` route): which AWS identity
/// this server signs in as, for the Admin Dashboard's Amazon SES card. Master admins only, and
/// never a key: the answer names the server's AWS account and role, and asking it runs the
/// server's own sign-in.
pub(super) async fn handle_server_aws_identity(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let request_id = answers::request_id(&headers);
    if let Err(resp) = auth::require_master_admin(&state, &headers, &request_id).await {
        return resp;
    }
    let region =
        crate::server_aws_identity::read_identity_region(query.get("region").map(String::as_str));
    let answer = state.server_aws_identity.check(region.as_deref()).await;
    (StatusCode::OK, Json(answer)).into_response()
}

/// `POST /telegram/connect` (Master Admin, `#14451` Finding 2):
/// verifies the bot token via `getMe`, saves `telegramBotToken`, `telegramBotUsername`, and
/// `telegramPollForUpdates` on `GlobalConfig`, and removes any leftover webhook when polling.
pub(super) async fn handle_telegram_connect(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    if let Err(resp) = auth::require_master_admin(&state, &headers, &request_id).await {
        return resp;
    }
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let Some(bot_token) = body_wire_str(&body, &["botToken", "bot_token"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Bot token is required.",
            &request_id,
        );
    };
    let client = telegram_client_for_state(&state);
    let identity = match client.verify_bot_token(&bot_token).await {
        Ok(id) => id,
        Err(why) => {
            return answers::exception_answer(ExceptionCode::BadDataException, &why, &request_id);
        }
    };
    let existing = match &state.data_store {
        Some(store) => store
            .load_global_telegram_config()
            .await
            .unwrap_or_default(),
        None => stores::GlobalTelegramConfig::default(),
    };
    let explicit_poll = body
        .get("enablePolling")
        .or_else(|| body.get("enable_polling"))
        .and_then(Value::as_bool);
    let has_existing_webhook = existing.bot_token.is_some()
        && !existing.poll_for_updates
        && existing.webhook_secret_token.is_some();
    let should_poll = explicit_poll.unwrap_or(!has_existing_webhook);

    if let Some(store) = &state.data_store {
        if let Err(e) = store
            .save_global_telegram_config(
                Some(&bot_token),
                Some(&identity.username),
                None,
                Some(should_poll),
            )
            .await
        {
            return provider_failure(&headers, &e);
        }
    }
    if should_poll {
        if let Err(why) = client.delete_webhook(&bot_token).await {
            tracing::warn!(
                why,
                "Could not remove the Telegram bot's webhook while turning polling on"
            );
        }
    }
    (
        StatusCode::OK,
        Json(json!({
            "botUsername": identity.username,
            "botFirstName": identity.first_name,
            "pollForUpdates": should_poll,
        })),
    )
        .into_response()
}

/// `POST /telegram/verify-bot` (Master Admin, `#14451` Finding 2):
/// verifies a provided bot token or the saved `GlobalConfig.telegramBotToken`.
pub(super) async fn handle_telegram_verify_bot(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    if let Err(resp) = auth::require_master_admin(&state, &headers, &request_id).await {
        return resp;
    }
    let body = if raw.is_empty() {
        Value::Object(serde_json::Map::new())
    } else {
        match answers::express_body(&headers, &raw, &request_id) {
            Ok(b) => b,
            Err(resp) => return resp,
        }
    };
    let mut bot_token = body_wire_str(&body, &["botToken", "bot_token"]);
    if bot_token.is_none() {
        if let Some(store) = &state.data_store {
            if let Ok(cfg) = store.load_global_telegram_config().await {
                bot_token = cfg.bot_token;
            }
        }
    }
    if bot_token.is_none() {
        bot_token = state
            .telegram_bot_token
            .clone()
            .filter(|s| !s.trim().is_empty());
    }
    let Some(bot_token) = bot_token else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Telegram bot token is not configured.",
            &request_id,
        );
    };
    let client = telegram_client_for_state(&state);
    match client.verify_bot_token(&bot_token).await {
        Ok(identity) => (
            StatusCode::OK,
            Json(json!({
                "botUsername": identity.username,
                "botFirstName": identity.first_name,
            })),
        )
            .into_response(),
        Err(why) => answers::exception_answer(ExceptionCode::BadDataException, &why, &request_id),
    }
}

/// `POST /telegram/register-webhook` (Master Admin, `#14451` Finding 2):
/// mints or reuses a strong `telegramWebhookSecretToken`, persists it on `GlobalConfig`,
/// registers the webhook via Telegram `setWebhook`, and rolls back on failure.
pub(super) async fn handle_telegram_register_webhook(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    if let Err(resp) = auth::require_master_admin(&state, &headers, &request_id).await {
        return resp;
    }
    let body = if raw.is_empty() {
        Value::Object(serde_json::Map::new())
    } else {
        match answers::express_body(&headers, &raw, &request_id) {
            Ok(b) => b,
            Err(resp) => return resp,
        }
    };
    let rotate_secret = body
        .get("rotateSecret")
        .or_else(|| body.get("rotate_secret"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let global_cfg = match &state.data_store {
        Some(store) => store
            .load_global_telegram_config()
            .await
            .unwrap_or_default(),
        None => stores::GlobalTelegramConfig::default(),
    };
    let bot_token = global_cfg
        .bot_token
        .clone()
        .or_else(|| state.telegram_bot_token.clone())
        .filter(|s| !s.trim().is_empty());
    let Some(bot_token) = bot_token else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Connect a Telegram bot before registering a webhook.",
            &request_id,
        );
    };
    let default_url = format!(
        "{}/api/notification/telegram/webhook",
        state.twilio_public_base_url.trim_end_matches('/')
    );
    let requested_url = body_wire_str(&body, &["webhookUrl", "webhook_url"]).unwrap_or(default_url);
    let webhook_url = match validate_telegram_webhook_url(&requested_url) {
        Ok(u) => u,
        Err(why) => {
            return answers::exception_answer(ExceptionCode::BadDataException, why, &request_id);
        }
    };
    let prev_secret = global_cfg.webhook_secret_token.clone();
    let prev_poll = global_cfg.poll_for_updates;
    let secret_token = match prev_secret.as_deref() {
        Some(existing) if !rotate_secret && is_valid_telegram_secret_token(existing) => {
            existing.to_owned()
        }
        _ => format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple()),
    };

    if let Some(store) = &state.data_store {
        if let Err(e) = store
            .save_global_telegram_config(None, None, Some(&secret_token), Some(false))
            .await
        {
            return provider_failure(&headers, &e);
        }
    }

    let client = telegram_client_for_state(&state);
    if let Err(why) = client
        .register_webhook(&bot_token, &webhook_url, &secret_token)
        .await
    {
        if let Some(store) = &state.data_store {
            let _ = store
                .save_global_telegram_config(
                    None,
                    None,
                    Some(prev_secret.as_deref().unwrap_or("")),
                    Some(prev_poll),
                )
                .await;
        }
        return answers::exception_answer(ExceptionCode::BadDataException, &why, &request_id);
    }

    (
        StatusCode::OK,
        Json(json!({
            "webhookUrl": webhook_url,
            "registered": true,
        })),
    )
        .into_response()
}

/// `POST /telegram/webhook-info` (Master Admin, `#14451` Finding 2):
/// returns Telegram's `getWebhookInfo` status for the configured bot.
pub(super) async fn handle_telegram_webhook_info(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
) -> Response {
    let request_id = answers::request_id(&headers);
    if let Err(resp) = auth::require_master_admin(&state, &headers, &request_id).await {
        return resp;
    }
    let mut bot_token = None;
    if let Some(store) = &state.data_store {
        if let Ok(cfg) = store.load_global_telegram_config().await {
            bot_token = cfg.bot_token;
        }
    }
    if bot_token.is_none() {
        bot_token = state
            .telegram_bot_token
            .clone()
            .filter(|s| !s.trim().is_empty());
    }
    let Some(bot_token) = bot_token else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Telegram bot token is not configured.",
            &request_id,
        );
    };
    let client = telegram_client_for_state(&state);
    match client.get_webhook_info(&bot_token).await {
        Ok(info) => (StatusCode::OK, Json(info)).into_response(),
        Err(why) => answers::exception_answer(ExceptionCode::BadDataException, &why, &request_id),
    }
}

/// The message a test sends to a Telegram chat, from the installation that goes by
/// `product_name`.
fn telegram_test_message(product_name: &str) -> String {
    let title = format!(
        "🧪 <b>Test notification from {}</b>",
        escape_html(product_name)
    );
    [
        title.as_str(),
        "",
        "✅ Your Telegram bot is wired up and can reach this chat.",
        "",
        "You'll receive alerts and on-call pages here once a user has Telegram enabled in their notification rules.",
    ]
    .join("\n")
}

/// `POST /telegram/test` (Master Admin, `#14451` Finding 2 & `#14455` Finding 1):
/// sends a test notification to `toChatId` using the configured bot token.
pub(super) async fn handle_telegram_test(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    if let Err(resp) = auth::require_master_admin(&state, &headers, &request_id).await {
        return resp;
    }
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let Some(to_chat_id) = body_wire_str(&body, &["toChatId", "to_chat_id", "chatId", "to"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "toChatId is required",
            &request_id,
        );
    };
    let mut bot_token = None;
    if let Some(store) = &state.data_store {
        if let Ok(cfg) = store.load_global_telegram_config().await {
            bot_token = cfg.bot_token;
        }
    }
    if bot_token.is_none() {
        bot_token = state
            .telegram_bot_token
            .clone()
            .filter(|s| !s.trim().is_empty());
    }
    let Some(bot_token) = bot_token else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Telegram bot token is not configured.",
            &request_id,
        );
    };
    let client = telegram_client_for_state(&state);
    let msg = TelegramMessage {
        to: to_chat_id,
        body: telegram_test_message(installation_brand().name()),
        parse_mode: Some("HTML".to_owned()),
        disable_web_page_preview: Some(true),
    };
    let sent = client.send(&bot_token, &msg).await;
    if let Some(store) = &state.data_store {
        let channel = ServerSendingChannel::Telegram;
        let outcome = match &sent {
            Ok(_) => went_out(channel, &msg.to),
            Err(error) => FailedSend::of_telegram(error).outcome(channel, &msg.to),
        };
        let _ = store.record_server_sending_health(&outcome).await;
    }
    match sent {
        Ok(_) => (StatusCode::OK, Json(json!({}))).into_response(),
        Err(e) => {
            // The test is there to find out why nothing arrives.
            let why = match &e {
                MessagingError::Provider { message, .. } => message.as_str(),
                _ => {
                    tracing::warn!(error = %e, "The Telegram test message got no answer");
                    TELEGRAM_NOT_REACHED
                }
            };
            answers::exception_answer(ExceptionCode::BadDataException, why, &request_id)
        }
    }
}

/// Telegram's webhook, as Node's `API/Telegram.ts` serves it: reads `telegramWebhookSecretToken`
/// from `GlobalConfig` per request (falling back to startup state), disables the webhook (`503`)
/// when missing/weak, rejects bad secrets (`403`), and hands the update to
/// [`handle_telegram_update`], as polling does (`TelegramBotUpdates`): `/start <code>` links
/// the chat (`#14451` Finding 2, `#14455` Finding 5).
pub(super) async fn handle_telegram_webhook(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut global_cfg = stores::GlobalTelegramConfig::default();
    if let Some(store) = &state.data_store {
        if let Ok(cfg) = store.load_global_telegram_config().await {
            global_cfg = cfg;
        }
    }
    let configured_secret = global_cfg
        .webhook_secret_token
        .as_deref()
        .map(str::trim)
        .filter(|s| is_valid_telegram_secret_token(s))
        .or_else(|| {
            state
                .telegram_webhook_secret
                .as_deref()
                .map(str::trim)
                .filter(|s| is_valid_telegram_secret_token(s))
        });

    let Some(expected) = configured_secret else {
        return json_error(
            StatusCode::SERVICE_UNAVAILABLE,
            "telegram webhook secret not configured",
        );
    };
    let got = header_str(&headers, "x-telegram-bot-api-secret-token").unwrap_or("");
    if !constant_time_str_eq(got, expected) {
        return json_error(StatusCode::FORBIDDEN, "invalid telegram secret token");
    }
    let Ok(update) = serde_json::from_slice::<Value>(&body) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid json");
    };
    let update_id = update.get("update_id").and_then(Value::as_i64);

    // The same handling as a message fetched by polling (`TelegramBotUpdates`).
    if let Some(store) = &state.data_store {
        let bot_token = global_cfg
            .bot_token
            .as_deref()
            .or(state.telegram_bot_token.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let client = telegram_client_for_state(&state);
        let rate_limit = VerificationCodeRateLimit::new(
            Arc::clone(&state.verification_rate_limit_store),
            VerificationCodeRateLimitConfig::default(),
        );
        let ctx = TelegramUpdateContext {
            store: store.as_ref(),
            rate_limit: Some(&rate_limit),
            client: &client,
            bot_token,
            code_expiry_minutes: state.verification_code_expiry_minutes,
        };
        if let Err(e) = handle_telegram_update(ctx, &update).await {
            tracing::error!(error = %e, "Failed to claim Telegram verification code");
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to process telegram verification",
            );
        }
    }

    (
        StatusCode::OK,
        Json(json!({ "ok": true, "update_id": update_id })),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
pub(super) struct WhatsAppVerifyQuery {
    #[serde(rename = "hub.mode")]
    mode: Option<String>,
    #[serde(rename = "hub.verify_token")]
    verify_token: Option<String>,
    #[serde(rename = "hub.challenge")]
    challenge: Option<String>,
}

pub(super) async fn handle_whatsapp_webhook_verify(
    State(state): State<Arc<NotificationRouterState>>,
    Query(q): Query<WhatsAppVerifyQuery>,
) -> Response {
    let (Some("subscribe"), Some(challenge)) = (
        q.mode.as_deref(),
        q.challenge.filter(|challenge| !challenge.is_empty()),
    ) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "not a whatsapp webhook verification request",
        );
    };
    let mut expected = state
        .whatsapp_verify_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if expected.is_none() {
        if let Some(store) = &state.data_store {
            if let Ok(cfg) = store.load_global_whatsapp_config().await {
                expected = cfg.webhook_verify_token;
            }
        }
    }
    let provided = q.verify_token.as_deref().map_or("", str::trim);
    let Some(expected) = expected.as_deref().filter(|s| !s.is_empty()) else {
        return json_error(StatusCode::FORBIDDEN, "whatsapp verification failed");
    };
    if !constant_time_str_eq(provided, expected) {
        return json_error(StatusCode::FORBIDDEN, "whatsapp verification failed");
    }
    (StatusCode::OK, challenge).into_response()
}

fn whatsapp_status_items(event: &Value) -> Vec<&Value> {
    if event.get("object").and_then(Value::as_str) != Some("whatsapp_business_account") {
        return Vec::new();
    }
    event
        .get("entry")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|entry| entry.get("changes").and_then(Value::as_array))
        .flatten()
        .filter_map(|change| change.pointer("/value/statuses").and_then(Value::as_array))
        .flatten()
        .collect()
}

fn whatsapp_status_seconds(timestamp: &Value) -> Option<f64> {
    match timestamp {
        Value::String(text) => js_number(text),
        Value::Number(number) => number.as_f64(),
        Value::Array(items) => match items.as_slice() {
            [item] => whatsapp_status_seconds(item),
            _ => None,
        },
        Value::Bool(_) | Value::Null | Value::Object(_) => None,
    }
    .filter(|seconds| seconds.is_finite())
}

fn whatsapp_status_age_secs(item: &Value, now_ms: i64) -> Option<i64> {
    let seconds = whatsapp_status_seconds(item.get("timestamp")?)?;
    Some(((now_ms as f64 - seconds * 1_000.0) / 1_000.0).ceil() as i64)
}

pub(super) async fn handle_whatsapp_webhook_event(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut secret = state
        .whatsapp_app_secret
        .as_deref()
        .map(str::trim)
        .filter(|secret| !secret.is_empty())
        .map(str::to_owned);
    if secret.is_none() {
        if let Some(store) = &state.data_store {
            if let Ok(cfg) = store.load_global_whatsapp_config().await {
                secret = cfg.app_secret;
            }
        }
    }
    let Some(secret) = secret.as_deref().filter(|s| !s.is_empty()) else {
        return json_error(
            StatusCode::BAD_REQUEST,
            "whatsapp app secret not configured",
        );
    };
    let sig = header_str(&headers, "x-hub-signature-256").unwrap_or("");
    if !verify_whatsapp_signature(secret, &body, sig) {
        return json_error(StatusCode::BAD_REQUEST, "invalid whatsapp signature");
    }
    let Ok(event) = serde_json::from_slice::<Value>(&body) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid json");
    };
    let now_ms = Utc::now().timestamp_millis();
    let mut updated = 0usize;
    let mut send_again = false;
    let is_one_on_its_way = state.whatsapp_statuses.has_send_on_its_way().await;
    let is_one_on_its_way = is_one_on_its_way.unwrap_or_else(|error| {
        tracing::warn!(%error, "Could not tell whether a WhatsApp message is on its way to Meta.");
        true
    });
    for item in whatsapp_status_items(&event) {
        let (Some(msg_id), Some(next)) = (
            item.get("id").and_then(Value::as_str),
            item.get("status")
                .and_then(|raw| WhatsAppDeliveryStatus::deserialize(raw).ok()),
        ) else {
            continue;
        };
        let status_message = build_whatsapp_status_message(item);
        let page = match state
            .whatsapp_statuses
            .transition_status(msg_id, next, status_message.as_deref())
            .await
        {
            Ok(WhatsAppStatusTransition::Updated(moved)) => {
                updated += 1;
                count_whatsapp_report(&moved, next, item);
                if whatsapp_delivery_status(moved.from).is_none() {
                    note_whatsapp_health(&state, next, item).await;
                }
                moved.page
            }
            // The page could not be told of it before.
            Ok(WhatsAppStatusTransition::Repeated { page }) => page,
            Ok(WhatsAppStatusTransition::Stale) => None,
            Ok(WhatsAppStatusTransition::NotFound) => {
                let age = whatsapp_status_age_secs(item, now_ms);
                let is_recent = age.is_some_and(|age| age <= REPORTED_AGAIN_FOR_SECS);
                send_again |= is_one_on_its_way && is_recent;
                None
            }
            Err(error) => {
                tracing::error!(message_id = %msg_id, %error, "Failed to transition WhatsApp status");
                send_again = true;
                None
            }
        };
        if let Err(error) = tell_page_of_whatsapp(&state, page, msg_id, next, item).await {
            tracing::error!(message_id = %msg_id, %error, "A page could not be told what became of its WhatsApp message; Meta is asked to report it again.");
            send_again = true;
        }
    }
    if send_again {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "retry": true, "updated": updated })),
        )
            .into_response();
    }
    (
        StatusCode::OK,
        Json(json!({ "ok": true, "updated": updated })),
    )
        .into_response()
}
