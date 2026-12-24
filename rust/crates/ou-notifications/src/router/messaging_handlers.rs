//! Telegram, WhatsApp, outgoing webhook, Slack send, and Teams send/webhook handlers.

use super::sms_call_handlers::{keep_message_log, message_log_of, route_delivery, MessageLog};
use super::whatsapp_reports::{note_whatsapp_health, tell_page_of_whatsapp};
use super::*;
use crate::delivery_reports::{count_whatsapp_report, whatsapp_delivery_status};
use crate::email_log::clip_text;
use crate::handlebars::escape_html;
use crate::installation_brand::installation_brand;
use crate::messaging_push::{
    is_valid_telegram_secret_token, send_signed_webhook_checked, verify_whatsapp_signature,
    whatsapp_unknown_id_http_status, CertificateRefusal, MessagingError, TelegramClient,
    TelegramMessage, WebhookCertificateCheck, WhatsAppDeliveryStatus, WhatsAppSending,
    TELEGRAM_NOT_REACHED,
};
use crate::project_messaging::MessageForProject;
use crate::project_messaging::PaidMessagingChannel;
use crate::router::stores::NewWebhookLog;
use crate::rules::js_number;
use crate::sending_health::ServerSendingChannel;
use crate::slack::{build_slack_blocks, SlackBlockInput};
use crate::smtp_egress::SystemResolver;
use crate::teams::TeamsCardButton;
use crate::telegram_updates::{handle_telegram_update, TelegramUpdateContext};
use crate::webhook_address::{mask_webhook_address, mask_webhook_address_in};
use crate::webhook_target::allowed_webhook_target;
use crate::whatsapp_store::{
    build_whatsapp_status_message, WhatsAppSentRecord, WhatsAppStatusTransition,
};
use crate::whose_failure::{went_out, FailedSend};
use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_delivery_ledger::{DeliveryChannel, DeliveryConfig, DeliveryDestination, DeliveryProvider};
use ou_security::{VerificationCodeRateLimit, VerificationCodeRateLimitConfig};
use ou_wire::ExceptionCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Telegram, WhatsApp, Outgoing Webhook Handlers
// ============================================================================

/// `POST /telegram/send` (`Notification/API/Telegram.ts`): accepts Node's camelCase
/// `{ to, body, parseMode, disableWebPagePreview, projectId, ... }` as well as
/// `chat_id`/`text`/`bot_token` aliases, and returns `{}` (or `400 BadDataException`).
///
/// The message is held to its project first, as Node's `TelegramService`s held it
/// (`send_checks`): none for a project a master admin blocked (`403`), nor for one with Telegram
/// turned off or, where the server bills, too little balance (`{}`); one that went out is paid
/// from the balance.
pub(super) async fn handle_telegram_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };

    let Some(to) = body_wire_str(&body, &["to", "chat_id", "chatId"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "`to` chat id is required",
            &request_id,
        );
    };
    let Some(text) = body_wire_str(&body, &["body", "text", "message"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "`body` is required",
            &request_id,
        );
    };
    // On the server's own bot.
    let mut delivery = route_delivery(DeliveryChannel::Telegram, &body, DeliveryConfig::Server);
    // Refused for a project a master admin blocked (Common's `TelegramService`), and held to the
    // project's switch and balance before the bot is read (the Notification service's).
    if let Some(answer) = send_checks::refused_for_blocked_project(
        &state,
        PaidMessagingChannel::Telegram.refusal_name(),
        &body,
        &mut delivery,
        &request_id,
    )
    .await
    {
        return answer;
    }
    // Past the block, the Notification service's `TelegramService` sends it with the bot.
    delivery.set_provider(DeliveryProvider::TelegramBotApi);
    let cost_cents = send_checks::costs(&state).telegram_default_cents;
    // Matches Node `TelegramService.ts:373` (`if (shouldChargeForMessage && messageCostInUSDCents > 0)`):
    // Telegram is free by default unless a per-message cost is configured.
    let should_charge = send_checks::is_billed(&state, false) && cost_cents > 0;
    let outgoing = MessageForProject {
        channel: PaidMessagingChannel::Telegram,
        cost_cents,
        should_charge,
        to: &to,
        // Its text stays between the chat and the log.
        said: None,
    };
    if let Some(held) = send_checks::held_for_project(&state, &body, &outgoing).await {
        if let Some((status, why)) = send_checks::held_log(&held) {
            let log = message_log_of(&body, &to, &text, status, why.to_owned());
            keep_message_log(&state, MessageLog::Telegram, &log).await;
        }
        return send_checks::held_answer(&held, None, &mut delivery, &request_id);
    }
    let not_sent = |why: &str| message_log_of(&body, &to, &text, "Error", why.to_owned());
    let Some(client) = &state.telegram_client else {
        delivery.end_as_sent(false);
        let why = "Telegram bot is not configured on this server.";
        keep_message_log(&state, MessageLog::Telegram, &not_sent(why)).await;
        return answers::exception_answer(ExceptionCode::BadDataException, why, &request_id);
    };
    let mut bot_token = state
        .telegram_bot_token
        .clone()
        .filter(|t| !t.trim().is_empty());
    if bot_token.is_none() {
        if let Some(store) = &state.data_store {
            if let Ok(tok) = store.find_server_telegram_bot_token().await {
                bot_token = tok;
            }
        }
    }
    let Some(bot_token) = bot_token else {
        delivery.end_as_sent(false);
        let why = "Telegram bot token is not configured.";
        keep_message_log(&state, MessageLog::Telegram, &not_sent(why)).await;
        return answers::exception_answer(ExceptionCode::BadDataException, why, &request_id);
    };

    let parse_mode = body_wire_str(&body, &["parseMode", "parse_mode"]);
    let disable_web_page_preview = body
        .get("disableWebPagePreview")
        .or_else(|| body.get("disable_web_page_preview"))
        .and_then(Value::as_bool);

    match client
        .send(
            &bot_token,
            &TelegramMessage {
                to: to.clone(),
                body: text.clone(),
                parse_mode,
                disable_web_page_preview,
            },
        )
        .await
    {
        Ok(message_id) => {
            // `Sent`, by the id Telegram gave it, at what it costs where it is paid for.
            let mut log = message_log_of(
                &body,
                &to,
                &text,
                "Sent",
                format!("Message ID: {message_id}"),
            );
            log.provider_message_id = Some(message_id.to_string());
            log.cost_in_usd_cents = if should_charge && send_checks::project_of(&body).is_some() {
                cost_cents
            } else {
                0
            };
            keep_message_log(&state, MessageLog::Telegram, &log).await;
            delivery.end_as_sent(true);
            // Paid in one statement, from whatever the balance is now (`payForSentMessage`).
            send_checks::charge_for_project(&state, &body, cost_cents, should_charge).await;
            (StatusCode::OK, Json(json!({}))).into_response()
        }
        Err(e) => {
            let log = message_log_of(&body, &to, &text, "Error", e.to_string());
            keep_message_log(&state, MessageLog::Telegram, &log).await;
            delivery.set_failure_reason(crate::messaging_push::telegram_failure_reason(&e));
            delivery.end_as_sent(false);
            provider_failure(&headers, &e)
        }
    }
}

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

/// `POST /whatsapp/send` (`Notification/API/WhatsApp.ts`): accepts Node's camelCase
/// payload (`{ to, templateName/templateId, languageCode/language, templateText/body,
/// orderedParamNames, variables, projectId, whatsAppLogId, ... }`) as well as snake_case
/// aliases, records in-flight send & status store, and returns `{}`.
///
/// The message is held to its project first, as Node's `WhatsAppService`s held it
/// (`send_checks`): none for a project a master admin blocked (`403`), nor for one with WhatsApp
/// turned off or, where the server bills, too little balance (`{}`); one that went out is paid
/// from the balance.
pub(super) async fn handle_whatsapp_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };

    let Some(to) = body_wire_str(&body, &["to"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "`to` phone number is required",
            &request_id,
        );
    };
    // On the server's own WhatsApp account.
    let mut delivery = route_delivery(DeliveryChannel::WhatsApp, &body, DeliveryConfig::Server);
    // Refused for a project a master admin blocked (Common's `WhatsAppService`).
    if let Some(answer) = send_checks::refused_for_blocked_project(
        &state,
        PaidMessagingChannel::WhatsApp.refusal_name(),
        &body,
        &mut delivery,
        &request_id,
    )
    .await
    {
        return answer;
    }
    // Past the block, the Notification service's `WhatsAppService` sends it through Meta.
    delivery.set_provider(DeliveryProvider::MetaWhatsApp);
    let is_sensitive = body
        .get("isSensitive")
        .or_else(|| body.get("is_sensitive"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let template_text_raw =
        body_wire_str(&body, &["templateText", "template_text", "body"]).unwrap_or_default();
    let logged_text = if is_sensitive {
        "This message is sensitive and is not logged.".to_owned()
    } else if !template_text_raw.is_empty() {
        template_text_raw.clone()
    } else {
        body_wire_str(
            &body,
            &["templateKey", "templateName", "template_name", "templateId"],
        )
        .map(|k| format!("Template: {k}"))
        .unwrap_or_default()
    };
    let not_sent = |why: &str| message_log_of(&body, &to, &logged_text, "Error", why.to_owned());
    let Some(client) = &state.whatsapp_client else {
        delivery.end_as_sent(false);
        let why = "WhatsApp is not configured on this server.";
        keep_message_log(&state, MessageLog::WhatsApp, &not_sent(why)).await;
        return answers::exception_answer(ExceptionCode::BadDataException, why, &request_id);
    };
    let mut access_token = state
        .whatsapp_access_token
        .clone()
        .filter(|t| !t.trim().is_empty());
    let mut phone_number_id = state
        .whatsapp_phone_number_id
        .clone()
        .filter(|p| !p.trim().is_empty());
    if access_token.is_none() || phone_number_id.is_none() {
        if let Some(store) = &state.data_store {
            if let Ok(Some((db_tok, db_pn))) = store.find_server_whatsapp_credentials().await {
                if access_token.is_none() {
                    access_token = Some(db_tok);
                }
                if phone_number_id.is_none() {
                    phone_number_id = Some(db_pn);
                }
            }
        }
    }
    let (Some(access_token), Some(phone_number_id)) = (access_token, phone_number_id) else {
        delivery.end_as_sent(false);
        let why = "WhatsApp credentials are not configured.";
        keep_message_log(&state, MessageLog::WhatsApp, &not_sent(why)).await;
        return answers::exception_answer(ExceptionCode::BadDataException, why, &request_id);
    };
    // Held to the project's switch and balance, as the Notification service's `WhatsAppService`
    // held it once it had the account to send with.
    let cost_cents = send_checks::costs(&state).whatsapp_default_cents;
    let should_charge = send_checks::is_billed(&state, false);
    let outgoing = MessageForProject {
        channel: PaidMessagingChannel::WhatsApp,
        cost_cents,
        should_charge,
        to: &to,
        said: Some(&logged_text),
    };
    if let Some(held) = send_checks::held_for_project(&state, &body, &outgoing).await {
        if let Some((status, why)) = send_checks::held_log(&held) {
            let mut log = message_log_of(&body, &to, &logged_text, status, why.to_owned());
            log.from = Some(phone_number_id.clone());
            keep_message_log(&state, MessageLog::WhatsApp, &log).await;
        }
        return send_checks::held_answer(&held, None, &mut delivery, &request_id);
    }

    let template_name = body_wire_str(&body, &["templateName", "template_name", "templateId"])
        .unwrap_or_else(|| "oneuptime_alert".to_owned());
    let language_code = body_wire_str(&body, &["languageCode", "language_code", "language"])
        .unwrap_or_else(|| "en_US".to_owned());
    let template_text =
        body_wire_str(&body, &["templateText", "template_text", "body"]).unwrap_or_default();
    let ordered_param_names: Vec<String> = body
        .get("orderedParamNames")
        .or_else(|| body.get("ordered_param_names"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let variables: HashMap<String, String> = body
        .get("variables")
        .or_else(|| body.get("templateVariables"))
        .and_then(Value::as_object)
        .map(|obj| {
            obj.iter()
                .map(|(k, v)| {
                    let s = v
                        .as_str()
                        .map(str::to_owned)
                        .unwrap_or_else(|| v.to_string());
                    (k.clone(), s)
                })
                .collect()
        })
        .unwrap_or_default();
    let project_id =
        body_wire_str(&body, &["projectId", "project_id"]).and_then(|s| Uuid::try_parse(&s).ok());
    let whats_app_log_id = body_wire_str(&body, &["whatsAppLogId", "whats_app_log_id"])
        .and_then(|s| Uuid::try_parse(&s).ok());
    let opt_uuid =
        |keys: &[&str]| body_wire_str(&body, keys).and_then(|s| Uuid::try_parse(&s).ok());
    let timeline_id_str = body_wire_str(
        &body,
        &["userOnCallLogTimelineId", "user_on_call_log_timeline_id"],
    );
    let effective_cost_cents = if should_charge { cost_cents } else { 0 };

    let on_its_way = state.whatsapp_sends.start().await;
    let sent = client
        .send_template_message(
            &access_token,
            &phone_number_id,
            &to,
            &template_name,
            &language_code,
            &template_text,
            &ordered_param_names,
            &variables,
        )
        .await;
    if let Ok(id) = &sent {
        let status_msg = format!("WhatsApp message sent successfully. Message ID: {id}");
        let record = WhatsAppSentRecord {
            message_id: id,
            status: WhatsAppDeliveryStatus::Sent,
            whats_app_log_id,
            project_id,
            to_number: Some(to.as_str()),
            from_number: Some(phone_number_id.as_str()),
            message_text: Some(logged_text.as_str()),
            cost_in_usd_cents: effective_cost_cents,
            status_message: Some(status_msg.as_str()),
            user_on_call_log_timeline_id: timeline_id_str
                .as_deref()
                .and_then(|s| Uuid::try_parse(s).ok()),
            incident_id: opt_uuid(&["incidentId", "incident_id"]),
            alert_id: opt_uuid(&["alertId", "alert_id"]),
            monitor_id: opt_uuid(&["monitorId", "monitor_id"]),
            scheduled_maintenance_id: opt_uuid(&[
                "scheduledMaintenanceId",
                "scheduled_maintenance_id",
            ]),
            status_page_id: opt_uuid(&["statusPageId", "status_page_id"]),
            status_page_announcement_id: opt_uuid(&[
                "statusPageAnnouncementId",
                "status_page_announcement_id",
            ]),
            user_id: opt_uuid(&["userId", "user_id"]),
            team_id: opt_uuid(&["teamId", "team_id"]),
            on_call_duty_policy_id: opt_uuid(&[
                "onCallDutyPolicyId",
                "onCallPolicyId",
                "on_call_duty_policy_id",
            ]),
            on_call_duty_policy_escalation_rule_id: opt_uuid(&[
                "onCallDutyPolicyEscalationRuleId",
                "onCallPolicyEscalationRuleId",
                "on_call_duty_policy_escalation_rule_id",
            ]),
            on_call_duty_policy_schedule_id: opt_uuid(&[
                "onCallDutyPolicyScheduleId",
                "onCallScheduleId",
                "on_call_duty_policy_schedule_id",
            ]),
        };
        if let Err(error) = state.whatsapp_statuses.record_sent(&record).await {
            tracing::error!(message_id = %id, %error, "Failed to persist sent WhatsApp status");
        }
    }
    state.whatsapp_sends.finish(on_its_way).await;
    match sent {
        Ok(id) => {
            delivery.end_as_sent(true);
            if let (Some(store), Some(tid)) = (&state.data_store, timeline_id_str.as_deref()) {
                let status_msg = format!("WhatsApp message sent successfully. Message ID: {id}");
                let _ = store
                    .record_on_call_timeline_send_result(tid, true, &status_msg)
                    .await;
            }
            // Paid in one statement, from whatever the balance is now (`payForSentMessage`).
            send_checks::charge_for_project(&state, &body, cost_cents, should_charge).await;
            (StatusCode::OK, Json(json!({}))).into_response()
        }
        Err(e) => {
            let err_msg = e.to_string();
            let mut log = message_log_of(&body, &to, &logged_text, "Error", err_msg.clone());
            log.from = Some(phone_number_id.clone());
            keep_message_log(&state, MessageLog::WhatsApp, &log).await;
            if let (Some(store), Some(tid)) = (&state.data_store, timeline_id_str.as_deref()) {
                let _ = store
                    .record_on_call_timeline_send_result(tid, false, &err_msg)
                    .await;
            }
            delivery.set_failure_reason(crate::messaging_push::whatsapp_failure_reason(&e));
            delivery.end_as_sent(false);
            provider_failure(&headers, &e)
        }
    }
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
    let mut sending = state.whatsapp_sends.at(now_ms).await;
    if matches!(sending, WhatsAppSending::NoneOnItsWay) {
        match state.whatsapp_statuses.has_send_on_its_way().await {
            Ok(true) => sending = WhatsAppSending::OnItsWay,
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(%error, "Failed to check in-flight WhatsApp sends in store");
            }
        }
    }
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
                send_again |= whatsapp_status_age_secs(item, now_ms).is_some_and(|age| {
                    whatsapp_unknown_id_http_status(age, sending) == StatusCode::SERVICE_UNAVAILABLE
                });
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

#[derive(Deserialize, Default)]
struct WebhookCertificatesRequest {
    #[serde(default, alias = "allowSelfSignedCertificates")]
    allow_self_signed_certificates: bool,
    #[serde(default, alias = "caCertificate")]
    ca_certificate: Option<String>,
}

#[derive(Deserialize)]
struct OutgoingWebhookRequest {
    url: String,
    secret: Option<String>,
    #[serde(default, alias = "eventType")]
    event_type: Option<String>,
    payload: Value,
    #[serde(default)]
    certificates: Option<WebhookCertificatesRequest>,
}

impl std::fmt::Debug for OutgoingWebhookRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutgoingWebhookRequest")
            .field("url", &self.url)
            .field("secret", &self.secret.as_ref().map(|_| "[REDACTED]"))
            .field("event_type", &self.event_type)
            .field("payload", &self.payload)
            .field("has_certificates", &self.certificates.as_ref().is_some())
            .finish()
    }
}

const MAX_WEBHOOK_LOGGED_BODY_LENGTH: usize = 2_000;

fn parse_webhook_certificate_check(
    certs: Option<&WebhookCertificatesRequest>,
) -> Result<WebhookCertificateCheck, String> {
    let Some(certs) = certs else {
        return Ok(WebhookCertificateCheck::AsEveryRequest);
    };
    if certs.allow_self_signed_certificates {
        return Ok(WebhookCertificateCheck::Skipped);
    }
    let Some(ca_pem) = certs
        .ca_certificate
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Ok(WebhookCertificateCheck::AsEveryRequest);
    };
    let parsed = reqwest::Certificate::from_pem_bundle(ca_pem.as_bytes()).map_err(|_| {
        "The CA certificate is not a valid PEM certificate. Paste one or more PEM certificates starting with -----BEGIN CERTIFICATE-----.".to_owned()
    })?;
    if parsed.is_empty() {
        return Err(
            "The CA certificate does not contain any PEM certificates. Paste one or more PEM certificates starting with -----BEGIN CERTIFICATE-----.".to_owned(),
        );
    }
    Ok(WebhookCertificateCheck::ByCaCertificate(ca_pem.to_owned()))
}

fn webhook_certificate_refusal_message(refusal: &CertificateRefusal, host: &str) -> String {
    match refusal {
        CertificateRefusal::Untrusted => format!(
            "Could not verify the TLS certificate presented by {host} (untrusted or self-signed). Add its CA certificate or enable allowSelfSignedCertificates."
        ),
        CertificateRefusal::Expired => {
            format!("The TLS certificate presented by {host} has expired (CERT_HAS_EXPIRED).")
        }
        CertificateRefusal::NotYetValid => format!(
            "The TLS certificate presented by {host} is not valid yet (CERT_NOT_YET_VALID)."
        ),
        CertificateRefusal::ForAnotherHost => format!(
            "The TLS certificate presented by {host} is not valid for this hostname (ERR_TLS_CERT_ALTNAME_INVALID)."
        ),
        CertificateRefusal::NotVerified(code) => {
            format!("Could not verify the TLS certificate presented by {host} ({code}).")
        }
    }
}

struct WebhookLogOutcome {
    status: &'static str,
    status_message: String,
    response_status_code: Option<i32>,
    response_body: Option<String>,
    attempts: Option<i32>,
}

fn build_webhook_log(
    body: &Value,
    raw_url: &str,
    payload: &Value,
    outcome: WebhookLogOutcome,
) -> NewWebhookLog {
    let request_body = Some(clip_text(
        &payload.to_string(),
        MAX_WEBHOOK_LOGGED_BODY_LENGTH,
    ));
    let clipped_response = outcome
        .response_body
        .map(|r| clip_text(&r, MAX_WEBHOOK_LOGGED_BODY_LENGTH));
    let masked_msg = clip_text(
        &mask_webhook_address_in(&outcome.status_message, raw_url),
        500,
    );
    NewWebhookLog {
        project_id: body_wire_str(body, &["projectId", "project_id"]),
        webhook_url: mask_webhook_address(raw_url),
        request_body,
        response_status_code: outcome.response_status_code,
        response_body: clipped_response,
        status_message: Some(masked_msg),
        status: outcome.status.to_owned(),
        attempts: outcome.attempts,
        incident_id: body_wire_str(body, &["incidentId", "incident_id"]),
        alert_id: body_wire_str(body, &["alertId", "alert_id"]),
        monitor_id: body_wire_str(body, &["monitorId", "monitor_id"]),
        scheduled_maintenance_id: body_wire_str(
            body,
            &["scheduledMaintenanceId", "scheduled_maintenance_id"],
        ),
        status_page_id: body_wire_str(body, &["statusPageId", "status_page_id"]),
        status_page_announcement_id: body_wire_str(
            body,
            &["statusPageAnnouncementId", "status_page_announcement_id"],
        ),
        user_id: body_wire_str(body, &["userId", "user_id"]),
        team_id: body_wire_str(body, &["teamId", "team_id"]),
        on_call_duty_policy_id: body_wire_str(
            body,
            &[
                "onCallPolicyId",
                "onCallDutyPolicyId",
                "on_call_duty_policy_id",
            ],
        ),
        on_call_duty_policy_escalation_rule_id: body_wire_str(
            body,
            &[
                "onCallPolicyEscalationRuleId",
                "onCallDutyPolicyEscalationRuleId",
                "on_call_duty_policy_escalation_rule_id",
            ],
        ),
        on_call_duty_policy_schedule_id: body_wire_str(
            body,
            &[
                "onCallScheduleId",
                "onCallDutyPolicyScheduleId",
                "on_call_duty_policy_schedule_id",
            ],
        ),
    }
}

async fn record_webhook_outcome(
    state: &NotificationRouterState,
    body: &Value,
    log: &NewWebhookLog,
) {
    let Some(store) = &state.data_store else {
        return;
    };
    if log.project_id.is_some() {
        if let Err(err) = store.create_webhook_log(log).await {
            tracing::warn!(error = %err, "Failed to persist WebhookLog row");
        }
    }
    if let Some(tid) = body_wire_str(
        body,
        &["userOnCallLogTimelineId", "user_on_call_log_timeline_id"],
    ) {
        let is_sent = log.status == "Success";
        let msg = log.status_message.as_deref().unwrap_or(if is_sent {
            "Webhook delivered successfully."
        } else {
            "Webhook delivery failed."
        });
        if let Err(err) = store
            .record_on_call_timeline_send_result(&tid, is_sent, msg)
            .await
        {
            tracing::warn!(
                error = %err,
                timeline_id = %tid,
                "Failed recording webhook send result on UserOnCallLogTimeline"
            );
        }
    }
}

pub(super) async fn handle_outgoing_webhook_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    // On its own endpoint, as `WebhookService` counted it.
    let mut delivery = route_delivery(DeliveryChannel::Webhook, &body, DeliveryConfig::Project)
        .via(DeliveryProvider::Webhook);
    let req: OutgoingWebhookRequest = match serde_json::from_value(body.clone()) {
        Ok(r) => r,
        Err(e) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                &format!("Invalid webhook request: {e}"),
                &request_id,
            );
        }
    };
    // Refused for a project a master admin blocked (Common's `WebhookService`), counted on the
    // server's settings as the refusal was (`recordNotSent`).
    let mut refused = route_delivery(DeliveryChannel::Webhook, &body, DeliveryConfig::Server);
    if let Some(answer) = send_checks::refused_for_blocked_project(
        &state,
        "Webhook",
        &body,
        &mut refused,
        &request_id,
    )
    .await
    {
        return answer;
    }
    let cert_check = match parse_webhook_certificate_check(req.certificates.as_ref()) {
        Ok(check) => check,
        Err(msg) => {
            delivery.end_as_sent(false);
            let log = build_webhook_log(
                &body,
                &req.url,
                &req.payload,
                WebhookLogOutcome {
                    status: "Error",
                    status_message: msg.clone(),
                    response_status_code: None,
                    response_body: None,
                    attempts: None,
                },
            );
            record_webhook_outcome(&state, &body, &log).await;
            return answers::exception_answer(ExceptionCode::BadDataException, &msg, &request_id);
        }
    };
    // Looked up here, so that no caller can name the addresses itself (`#13926`).
    let checked = allowed_webhook_target(
        &state.webhook_ssrf_policy,
        &SystemResolver,
        "Webhook URL",
        &req.url,
    );
    let ips = match checked.await {
        Ok((_, ips)) => ips,
        Err(refusal) => {
            let msg = refusal.words;
            delivery.end_as_sent(false);
            let log = build_webhook_log(
                &body,
                &req.url,
                &req.payload,
                WebhookLogOutcome {
                    status: "Error",
                    status_message: msg.clone(),
                    response_status_code: None,
                    response_body: None,
                    attempts: None,
                },
            );
            record_webhook_outcome(&state, &body, &log).await;
            return answers::exception_answer(ExceptionCode::BadDataException, &msg, &request_id);
        }
    };
    match send_signed_webhook_checked(
        &state.webhook_ssrf_policy,
        &req.url,
        ips,
        req.secret.as_deref(),
        req.event_type.as_deref(),
        &req.payload,
        state.webhook_retry_delays,
        &cert_check,
    )
    .await
    {
        Ok(checked) => {
            let certificate_refusal = checked.certificate_refusal().cloned();
            let answer = checked.delivery;
            delivery.end_as_sent(answer.delivered);
            let host = reqwest::Url::parse(req.url.trim())
                .ok()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_default();
            let (status_str, status_msg) = if answer.delivered {
                let code = answer.status_code.unwrap_or(200);
                (
                    "Success",
                    format!("Webhook delivered successfully (HTTP {code})."),
                )
            } else if let Some(ref cert_refusal) = certificate_refusal {
                (
                    "Error",
                    webhook_certificate_refusal_message(cert_refusal, &host),
                )
            } else if let Some(code) = answer.status_code {
                if answer.attempts > 1 {
                    (
                        "Error",
                        format!(
                            "Webhook endpoint returned status {code} after {} attempts.",
                            answer.attempts
                        ),
                    )
                } else {
                    ("Error", format!("Webhook endpoint returned status {code}."))
                }
            } else {
                (
                    "Error",
                    answer
                        .error
                        .clone()
                        .unwrap_or_else(|| "Webhook delivery failed.".to_owned()),
                )
            };
            let log = build_webhook_log(
                &body,
                &req.url,
                &req.payload,
                WebhookLogOutcome {
                    status: status_str,
                    status_message: status_msg.clone(),
                    response_status_code: answer.status_code.map(i32::from),
                    response_body: answer.response_body.clone(),
                    attempts: i32::try_from(answer.attempts).ok(),
                },
            );
            record_webhook_outcome(&state, &body, &log).await;
            if certificate_refusal.is_some() {
                return answers::exception_answer(
                    ExceptionCode::BadDataException,
                    &status_msg,
                    &request_id,
                );
            }
            (StatusCode::OK, Json(answer)).into_response()
        }
        Err(e) => {
            delivery.end_as_sent(false);
            let msg = e.to_string();
            let log = build_webhook_log(
                &body,
                &req.url,
                &req.payload,
                WebhookLogOutcome {
                    status: "Error",
                    status_message: msg.clone(),
                    response_status_code: None,
                    response_body: None,
                    attempts: None,
                },
            );
            record_webhook_outcome(&state, &body, &log).await;
            answers::exception_answer(ExceptionCode::BadDataException, &msg, &request_id)
        }
    }
}

// ============================================================================
// Workspace Handlers: Slack & Microsoft Teams / Bot Framework
// ============================================================================

#[derive(Debug, Deserialize)]
struct SlackSendRequest {
    #[serde(alias = "channelId")]
    channel: String,
    title: String,
    markdown: String,
    #[serde(default, alias = "threadTs")]
    thread_ts: Option<String>,
    #[serde(default, alias = "projectId")]
    project_id: Option<String>,
}

pub(super) async fn handle_slack_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    // On the project's own workspace connection, into the channel it names.
    let mut delivery = route_delivery(DeliveryChannel::Slack, &body, DeliveryConfig::Project)
        .via(DeliveryProvider::Slack)
        .to_destination(DeliveryDestination::Channel);
    let req: SlackSendRequest = match serde_json::from_value(body.clone()) {
        Ok(r) => r,
        Err(e) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                &format!("Invalid Slack send request: {e}"),
                &request_id,
            );
        }
    };
    // A project a master admin blocked posts nothing as its bot (`Workspace.ts`).
    if let Some(answer) = send_checks::refused_for_blocked_project(
        &state,
        "Workspace message",
        &body,
        &mut delivery,
        &request_id,
    )
    .await
    {
        return answer;
    }
    let Some(slack) = &state.slack_client else {
        delivery.end_as_sent(false);
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Slack client is not configured.",
            &request_id,
        );
    };
    let mut auth_token: Option<String> = None;
    if let (Some(store), Some(project_id)) = (&state.data_store, req.project_id.as_deref()) {
        if let Ok(Some(rec)) = store.find_workspace_auth_token(project_id, "Slack").await {
            auth_token = Some(rec.auth_token);
        }
    }
    if auth_token.is_none() {
        auth_token = state
            .slack_bot_token
            .clone()
            .filter(|t| !t.trim().is_empty());
    }
    let Some(auth_token) = auth_token else {
        delivery.end_as_sent(false);
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Slack workspace auth token is not configured.",
            &request_id,
        );
    };
    let empty_uploads = HashMap::new();
    let built = build_slack_blocks(
        &[
            SlackBlockInput::Header(req.title.clone()),
            SlackBlockInput::Markdown(req.markdown.clone()),
        ],
        &empty_uploads,
        false,
    );
    match slack
        .chat_post_message(
            &auth_token,
            &req.channel,
            &req.title,
            &built,
            req.thread_ts.as_deref(),
        )
        .await
    {
        Ok(res) => {
            delivery.end_as_sent(true);
            if let (Some(store), Some(_)) = (&state.data_store, &req.project_id) {
                let _ = store
                    .create_workspace_log(&stores::NewWorkspaceLog {
                        project_id: req.project_id,
                        workspace_type: "Slack".to_owned(),
                        channel_id: Some(req.channel),
                        channel_name: None,
                        thread_id: Some(res.ts.clone()),
                        message: req.markdown,
                        status: "Success".to_owned(),
                        status_message: None,
                        user_id: None,
                        incident_id: None,
                        alert_id: None,
                    })
                    .await;
            }
            (StatusCode::OK, Json(res)).into_response()
        }
        Err(e) => {
            delivery.set_failure_reason(crate::slack::slack_failure_reason(&e));
            delivery.end_as_sent(false);
            provider_failure(&headers, &e)
        }
    }
}

#[derive(Debug, Deserialize)]
struct TeamsSendRequest {
    #[serde(default, alias = "serviceUrl")]
    service_url: Option<String>,
    #[serde(alias = "conversationId")]
    conversation_id: String,
    title: String,
    markdown: String,
    buttons: Option<Vec<TeamsCardButton>>,
    #[serde(default, alias = "projectId")]
    project_id: Option<String>,
}

pub(super) async fn handle_teams_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    // On the project's own workspace connection, into the conversation it names.
    let mut delivery = route_delivery(
        DeliveryChannel::MicrosoftTeams,
        &body,
        DeliveryConfig::Project,
    )
    .via(DeliveryProvider::MicrosoftTeams)
    .to_destination(DeliveryDestination::Channel);
    let req: TeamsSendRequest = match serde_json::from_value(body.clone()) {
        Ok(r) => r,
        Err(e) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                &format!("Invalid Microsoft Teams send request: {e}"),
                &request_id,
            );
        }
    };
    // A project a master admin blocked posts nothing as its bot (`Workspace.ts`).
    if let Some(answer) = send_checks::refused_for_blocked_project(
        &state,
        "Workspace message",
        &body,
        &mut delivery,
        &request_id,
    )
    .await
    {
        return answer;
    }
    let Some(teams) = &state.teams_client else {
        delivery.end_as_sent(false);
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Microsoft Teams client is not configured.",
            &request_id,
        );
    };
    let mut bot_token: Option<String> = None;
    let mut resolved_service_url = req.service_url.clone();
    if let (Some(store), Some(project_id)) = (&state.data_store, req.project_id.as_deref()) {
        if let Ok(Some(rec)) = store
            .find_workspace_auth_token(project_id, "MicrosoftTeams")
            .await
        {
            bot_token = Some(rec.auth_token);
            if resolved_service_url.is_none() {
                resolved_service_url = rec.service_url;
            }
        }
    }
    if bot_token.is_none() {
        bot_token = state
            .teams_bot_token
            .clone()
            .filter(|t| !t.trim().is_empty());
    }
    let Some(bot_token) = bot_token else {
        delivery.end_as_sent(false);
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Microsoft Teams bot token is not configured.",
            &request_id,
        );
    };
    let buttons = req.buttons.unwrap_or_default();
    match teams
        .send_proactive_card(
            resolved_service_url.as_deref(),
            &req.conversation_id,
            &bot_token,
            &req.title,
            &req.markdown,
            &buttons,
        )
        .await
    {
        Ok(res) => {
            delivery.end_as_sent(true);
            if let (Some(store), Some(_)) = (&state.data_store, &req.project_id) {
                let _ = store
                    .create_workspace_log(&stores::NewWorkspaceLog {
                        project_id: req.project_id,
                        workspace_type: "MicrosoftTeams".to_owned(),
                        channel_id: Some(req.conversation_id),
                        channel_name: None,
                        thread_id: Some(res.activity_id.clone()),
                        message: req.markdown,
                        status: "Success".to_owned(),
                        status_message: None,
                        user_id: None,
                        incident_id: None,
                        alert_id: None,
                    })
                    .await;
            }
            (StatusCode::OK, Json(res)).into_response()
        }
        Err(e) => {
            // The HTTP status Teams answered with (`NotificationDeliveryReason.fromError`).
            if let crate::teams::TeamsError::Api { status_code, .. } = &e {
                delivery
                    .set_failure_reason(ou_delivery_ledger::reason::of_http_status(*status_code));
            }
            delivery.end_as_sent(false);
            provider_failure(&headers, &e)
        }
    }
}

#[derive(Debug, Deserialize, Serialize)]
struct TeamsWebhookRequest {
    #[serde(alias = "webhookUrl")]
    webhook_url: String,
    title: String,
    markdown: String,
}

pub(super) async fn handle_teams_webhook(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let req: TeamsWebhookRequest = match serde_json::from_value(body) {
        Ok(r) => r,
        Err(e) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                &format!("Invalid Microsoft Teams webhook request: {e}"),
                &request_id,
            );
        }
    };
    let Some(teams) = &state.teams_client else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Microsoft Teams client is not configured.",
            &request_id,
        );
    };
    match teams
        .send_incoming_webhook(&req.webhook_url, &req.title, &req.markdown)
        .await
    {
        Ok(()) => (StatusCode::OK, Json(json!({}))).into_response(),
        Err(e) => provider_failure(&headers, &e),
    }
}

#[cfg(test)]
mod debug_redaction_tests {
    use super::*;

    #[test]
    fn outgoing_webhook_request_redacts_secret_in_debug() {
        let req = OutgoingWebhookRequest {
            url: "https://hooks.example/event".into(),
            secret: Some("whsec_super_secret_signing_key".into()),
            event_type: Some("incident.created".into()),
            payload: json!({"id": 1}),
            certificates: None,
        };
        let printed = format!("{req:?}");
        assert!(printed.contains("[REDACTED]"));
        assert!(!printed.contains("whsec_super_secret_signing_key"));
    }

    #[test]
    fn a4_t3_13_webhook_certificates_and_log_masking() {
        assert_eq!(
            parse_webhook_certificate_check(None),
            Ok(WebhookCertificateCheck::AsEveryRequest)
        );
        assert_eq!(
            parse_webhook_certificate_check(Some(&WebhookCertificatesRequest {
                allow_self_signed_certificates: true,
                ca_certificate: None,
            })),
            Ok(WebhookCertificateCheck::Skipped)
        );
        assert!(
            parse_webhook_certificate_check(Some(&WebhookCertificatesRequest {
                allow_self_signed_certificates: false,
                ca_certificate: Some("not-a-valid-pem".into()),
            }))
            .is_err(),
            "invalid CA PEM must be rejected before sending"
        );
        let log = build_webhook_log(
            &json!({
                "projectId": Uuid::new_v4().to_string(),
                "incidentId": Uuid::new_v4().to_string(),
                "onCallPolicyId": Uuid::new_v4().to_string(),
            }),
            "https://hooks.slack.com/services/T0/B0/SECRET_TOKEN",
            &json!({"event": "test"}),
            WebhookLogOutcome {
                status: "Error",
                status_message:
                    "Failed reaching https://hooks.slack.com/services/T0/B0/SECRET_TOKEN".into(),
                response_status_code: Some(500),
                response_body: Some("err".into()),
                attempts: Some(3),
            },
        );
        assert!(!log.webhook_url.contains("SECRET_TOKEN"));
        assert!(!log
            .status_message
            .as_deref()
            .unwrap_or("")
            .contains("SECRET_TOKEN"));
        assert!(log.incident_id.is_some());
        assert!(log.on_call_duty_policy_id.is_some());
    }
}
