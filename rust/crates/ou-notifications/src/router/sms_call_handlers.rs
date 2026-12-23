//! Outbound SMS, voice call, TwiML, and call keypad gather handlers.

use super::*;
use crate::project_messaging::{PaidMessagingChannel, SendHeld};
use crate::voice_sms::{
    build_call_and_sms_gateway_payload, build_twiml_for_call, AlternativeProviderConfig,
    CallAndSmsGatewayClient, CallAndSmsGatewayEvent, GatewayPayloadInput, ProviderDispatchResult,
    TelephonyError, TelephonyProviderKind, TwilioClient, TwimlStep,
};
use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, State};
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_delivery_ledger::{DeliveryChannel, DeliveryConfig, DeliveryDispatch, DeliveryProvider};
use ou_wire::ExceptionCode;
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Voice, SMS, Gateway, Incoming Call, Keypad Handlers
// ============================================================================

/// What OneUptime Health > Delivery is told of one message an internal send route sends,
/// as each of the Node release's services told it (`NotificationDeliveryMetrics.measureDispatch`
/// in `SmsService`, `CallService`, `WhatsAppService`, `TelegramService`, `WebhookService` and
/// `WorkspaceUserNotificationService`): its channel, whether it pages someone on call (the
/// body names `userOnCallLogTimelineId`), its project, and whose account it goes out on.
pub(super) fn route_delivery(
    channel: DeliveryChannel,
    body: &Value,
    config: DeliveryConfig,
) -> DeliveryDispatch {
    DeliveryDispatch::start(channel)
        .on_call_page(
            body_wire_str(
                body,
                &["userOnCallLogTimelineId", "user_on_call_log_timeline_id"],
            )
            .is_some(),
        )
        .for_project(body_wire_str(body, &["projectId", "project_id"]))
        .on_settings(config)
}

/// Whose account a message goes out on: the project's own config's, or the server's.
pub(super) fn account_of(on_project_account: bool) -> DeliveryConfig {
    if on_project_account {
        DeliveryConfig::Project
    } else {
        DeliveryConfig::Server
    }
}

/// The `SmsLog` row of an SMS `/sms/send` was posted, with what the body says it is about.
#[allow(clippy::too_many_arguments)]
fn sms_log_of(
    body: &Value,
    to: &str,
    from_number: Option<String>,
    sms_text: String,
    status: &str,
    status_message: Option<String>,
    provider_type: Option<String>,
    status_callback_token: Option<String>,
) -> stores::NewSmsLog {
    stores::NewSmsLog {
        project_id: send_checks::project_of(body),
        to_number: to.to_owned(),
        from_number,
        sms_text,
        status: status.to_owned(),
        status_message,
        provider_type,
        provider_message_id: None,
        status_callback_token,
        user_on_call_log_timeline_id: send_checks::timeline_of(body),
        incident_id: body_wire_str(body, &["incidentId", "incident_id"]),
        alert_id: body_wire_str(body, &["alertId", "alert_id"]),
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
        on_call_duty_policy_id: body_wire_str(body, &["onCallPolicyId", "onCallDutyPolicyId"]),
        on_call_duty_policy_escalation_rule_id: body_wire_str(
            body,
            &[
                "onCallPolicyEscalationRuleId",
                "onCallDutyPolicyEscalationRuleId",
            ],
        ),
        on_call_duty_policy_schedule_id: body_wire_str(
            body,
            &["onCallScheduleId", "onCallDutyPolicyScheduleId"],
        ),
        team_id: body_wire_str(body, &["teamId", "team_id"]),
        sms_cost_in_usd_cents: None,
    }
}

/// What Node's `TelegramService` and `WhatsAppService` log instead of a sensitive message.
const SENSITIVE_MESSAGE_PLACEHOLDER: &str = "This message is sensitive and is not logged";

/// The `TelegramLog` or `WhatsAppLog` row of a message a send route was posted, with what the
/// body says it is about: `text` as logged (the placeholder for a sensitive one).
pub(super) fn message_log_of(
    body: &Value,
    to: &str,
    text: &str,
    status: &str,
    status_message: String,
) -> stores::NewMessageLog {
    let is_sensitive = body
        .get("isSensitive")
        .or_else(|| body.get("is_sensitive"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let sms = sms_log_of(body, to, None, String::new(), status, None, None, None);
    stores::NewMessageLog {
        project_id: sms.project_id,
        to: to.to_owned(),
        from: None,
        message_text: if is_sensitive {
            SENSITIVE_MESSAGE_PLACEHOLDER.to_owned()
        } else {
            text.to_owned()
        },
        status: status.to_owned(),
        status_message: Some(status_message),
        provider_message_id: None,
        cost_in_usd_cents: 0,
        user_on_call_log_timeline_id: sms.user_on_call_log_timeline_id,
        incident_id: sms.incident_id,
        alert_id: sms.alert_id,
        monitor_id: body_wire_str(body, &["monitorId", "monitor_id"]),
        scheduled_maintenance_id: sms.scheduled_maintenance_id,
        status_page_id: sms.status_page_id,
        status_page_announcement_id: sms.status_page_announcement_id,
        user_id: sms.user_id,
        team_id: sms.team_id,
        on_call_duty_policy_id: sms.on_call_duty_policy_id,
        on_call_duty_policy_escalation_rule_id: sms.on_call_duty_policy_escalation_rule_id,
        on_call_duty_policy_schedule_id: sms.on_call_duty_policy_schedule_id,
    }
}

/// Which log a message is kept in.
#[derive(Clone, Copy)]
pub(super) enum MessageLog {
    Telegram,
    WhatsApp,
}

/// Keeps `record` in the project's Telegram or WhatsApp log, as Node's services kept every
/// message they were given; a log that cannot be written is said in the server's log.
pub(super) async fn keep_message_log(
    state: &NotificationRouterState,
    log: MessageLog,
    record: &stores::NewMessageLog,
) {
    let Some(store) = &state.data_store else {
        return;
    };
    let written = match log {
        MessageLog::Telegram => store.create_telegram_log(record).await,
        MessageLog::WhatsApp => store.create_whatsapp_log(record).await,
    };
    if let Err(error) = written {
        tracing::error!(%error, "Failed to write the message's log");
    }
}

/// The answer to an SMS `held` back for its project, its log written first as Node's
/// `SmsService` wrote it: the status and why, at no cost.
#[allow(clippy::too_many_arguments)]
async fn sms_held(
    state: &NotificationRouterState,
    body: &Value,
    held: &SendHeld,
    to: &str,
    from_number: Option<String>,
    logged_text: String,
    provider_type: &str,
    delivery: &mut DeliveryDispatch,
    request_id: &str,
) -> Response {
    if let (Some(store), Some((status, reason)), Some(_)) = (
        &state.data_store,
        send_checks::held_log(held),
        send_checks::project_of(body),
    ) {
        let log = sms_log_of(
            body,
            to,
            from_number,
            logged_text,
            status,
            Some(reason.to_owned()),
            Some(provider_type.to_owned()),
            None,
        );
        if let Err(error) = store.create_sms_log(&log).await {
            tracing::error!("Could not log an SMS its project held back ({reason}): {error}");
        }
        if let Some(tid) = body_wire_str(
            body,
            &["userOnCallLogTimelineId", "user_on_call_log_timeline_id"],
        ) {
            let _ = store
                .record_on_call_timeline_send_result(&tid, false, reason)
                .await;
        }
    }
    // Only a real yes: an SMS not sent then answers with an error (`failIfNotSent`).
    let fail_words = (body.get("failIfNotSent").and_then(Value::as_bool) == Some(true))
        .then_some(PaidMessagingChannel::Sms.not_sent_words());
    send_checks::held_answer(held, fail_words, delivery, request_id)
}

struct SmsSendInput<'a> {
    body: &'a Value,
    headers: &'a HeaderMap,
    request_id: &'a str,
    to: &'a str,
    message: &'a str,
    logged_text: String,
    explicit_callback: Option<String>,
    project_id: Option<&'a str>,
}

async fn dispatch_alternative_sms(
    state: &NotificationRouterState,
    input: SmsSendInput<'_>,
    mut alt: AlternativeProviderConfig,
    on_project_account: bool,
) -> Response {
    let mut delivery = route_delivery(
        DeliveryChannel::Sms,
        input.body,
        account_of(on_project_account),
    )
    .via(alt.kind.delivery_provider());
    let provider_type = alt_callbacks::provider_kind_db_name(alt.kind);
    let from_number = (!alt.from.is_empty()).then(|| alt.from.clone());
    let should_charge = send_checks::is_billed(state, on_project_account);
    let cost_cents = if should_charge {
        send_checks::costs(state).sms_cost_cents(input.to, input.message)
    } else {
        0
    };
    if let Some(held) = send_checks::held_for_project(
        state,
        input.body,
        PaidMessagingChannel::Sms,
        cost_cents,
        should_charge,
    )
    .await
    {
        return sms_held(
            state,
            input.body,
            &held,
            input.to,
            from_number,
            input.logged_text,
            provider_type,
            &mut delivery,
            input.request_id,
        )
        .await;
    }
    let mut created_log_id: Option<String> = None;
    let timeline_id = body_wire_str(
        input.body,
        &["userOnCallLogTimelineId", "user_on_call_log_timeline_id"],
    );
    if let (Some(store), Some(_)) = (&state.data_store, input.project_id) {
        let cb_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let log = sms_log_of(
            input.body,
            input.to,
            from_number,
            input.logged_text,
            "Sending",
            None,
            Some(provider_type.to_owned()),
            Some(cb_token.clone()),
        );
        if let Ok(log_id) = store.create_sms_log(&log).await {
            if alt.status_callback_url.is_none() {
                alt.status_callback_url = input.explicit_callback.clone().or_else(|| {
                    alt_callbacks::alt_provider_status_callback_url(
                        &state.twilio_public_base_url,
                        alt.kind,
                        &log_id,
                        &cb_token,
                        false,
                    )
                    .map(|url| {
                        crate::delivery_reports::with_provider_config(&url, on_project_account)
                    })
                });
            }
            if alt.kind == TelephonyProviderKind::Gateway {
                alt.call_id = Some(log_id.clone());
            }
            created_log_id = Some(log_id);
        }
    } else if alt.status_callback_url.is_none() {
        alt.status_callback_url = input.explicit_callback;
    }

    let dispatch_res = if !on_project_account && alt.kind == TelephonyProviderKind::Gateway {
        let gw_client = state
            .gateway_client
            .as_deref()
            .cloned()
            .unwrap_or_else(|| CallAndSmsGatewayClient::new(&alt.base_url, &alt.api_key));
        let payload_id = created_log_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let is_sensitive = input
            .body
            .get("isSensitive")
            .or_else(|| input.body.get("is_sensitive"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
            event: CallAndSmsGatewayEvent::Sms,
            id: payload_id.clone(),
            sent_at: Utc::now(),
            to: Some(input.to.to_owned()),
            message: input.message.to_owned(),
            is_sensitive,
            project: None,
            actions: None,
            in_language: None,
            status_callback_url: alt.status_callback_url.clone(),
        });
        let outcome = gw_client.send(CallAndSmsGatewayEvent::Sms, &payload).await;
        if outcome.delivered {
            Ok(ProviderDispatchResult {
                provider: TelephonyProviderKind::Gateway,
                external_id: Some(payload_id),
                status_code: outcome.status_code.unwrap_or(200),
            })
        } else if let Some(status_code) = outcome.status_code {
            Err(TelephonyError::Provider {
                provider: "Gateway".to_owned(),
                status_code,
                message: outcome.message,
            })
        } else {
            Err(TelephonyError::Transport(outcome.message))
        }
    } else {
        state
            .alternative_dispatcher
            .dispatch_on(&alt, input.to, input.message, false, on_project_account)
            .await
    };

    match dispatch_res {
        Ok(res) => {
            delivery.end_as_sent(true);
            let sent_msg = match res.external_id.as_deref() {
                Some(ext) if !ext.is_empty() => format!("SMS sent successfully. Message ID: {ext}"),
                _ => "SMS sent successfully.".to_owned(),
            };
            if let (Some(store), Some(log_id)) = (&state.data_store, created_log_id.as_deref()) {
                if let Some(ext_id) = res.external_id.as_deref() {
                    if let Err(err) = store.set_sms_log_provider_message_id(log_id, ext_id).await {
                        tracing::warn!(
                            error = %err,
                            sms_log_id = log_id,
                            provider_message_id = ext_id,
                            "Failed to persist alternative provider SmsLog providerMessageId"
                        );
                    }
                }
                // Atomic CAS while status is still Sending so a fast delivery callback is never
                // overwritten (`SmsService.ts:1032-1080`, `A4-T3-15`).
                if let Err(err) = store
                    .move_sms_log_status(log_id, Some("Sending"), "Sent", Some(&sent_msg), None)
                    .await
                {
                    tracing::warn!(
                        error = %err,
                        sms_log_id = log_id,
                        "Failed to update alternative provider SmsLog status to Sent"
                    );
                }
                if should_charge && cost_cents > 0 {
                    if let Err(err) = store.set_sms_log_cost(log_id, cost_cents).await {
                        tracing::warn!(
                            error = %err,
                            sms_log_id = log_id,
                            cost_cents,
                            "Failed to persist alternative provider SmsLog cost"
                        );
                    }
                }
            }
            if let (Some(store), Some(tid)) = (&state.data_store, timeline_id.as_deref()) {
                let _ = store
                    .record_on_call_timeline_send_result(tid, true, &sent_msg)
                    .await;
            }
            send_checks::charge_for_project(state, input.body, cost_cents, should_charge).await;
            (StatusCode::OK, Json(json!({}))).into_response()
        }
        Err(e) => {
            delivery.set_failure_reason(crate::voice_sms::telephony_failure_reason(&e));
            delivery.end_as_sent(false);
            let err_msg = e.to_string();
            if let (Some(store), Some(log_id)) = (&state.data_store, created_log_id.as_deref()) {
                if let Err(err) = store
                    .move_sms_log_status(log_id, Some("Sending"), "Error", Some(&err_msg), None)
                    .await
                {
                    tracing::warn!(
                        error = %err,
                        sms_log_id = log_id,
                        "Failed to record alternative provider SmsLog Error status"
                    );
                }
            }
            if let (Some(store), Some(tid)) = (&state.data_store, timeline_id.as_deref()) {
                let _ = store
                    .record_on_call_timeline_send_result(tid, false, &err_msg)
                    .await;
            }
            provider_failure(input.headers, &e)
        }
    }
}

async fn dispatch_twilio_sms(state: &NotificationRouterState, input: SmsSendInput<'_>) -> Response {
    let custom_client =
        twilio_from_custom_config(input.body, state.twilio_api_base_url_override.clone());
    let mut global_twilio_client: Option<TwilioClient> = None;
    if custom_client.is_none() && state.twilio_client.is_none() {
        if let Some(store) = &state.data_store {
            if let Ok(server_cfg) = store.load_server_telephony_config().await {
                if let Some((sid, tok, from)) = server_cfg.twilio_credentials(false) {
                    global_twilio_client = Some(TwilioClient::new(
                        sid,
                        tok,
                        from,
                        state.twilio_api_base_url_override.clone(),
                    ));
                }
            }
        }
    }
    let client_ref: Option<&TwilioClient> = custom_client
        .as_ref()
        .or(state.twilio_client.as_deref())
        .or(global_twilio_client.as_ref());
    // The project's own Twilio account when the body names one (`customTwilioConfig`).
    let on_project_account = custom_client.is_some();
    let mut delivery = route_delivery(
        DeliveryChannel::Sms,
        input.body,
        account_of(on_project_account),
    );
    let Some(twilio) = client_ref else {
        // Nothing to send it with: failed, as `SmsService` threw with no Twilio account.
        delivery.end_as_sent(false);
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Twilio is not configured for this server or project.",
            input.request_id,
        );
    };
    delivery.set_provider(DeliveryProvider::Twilio);

    // On the server's account where it bills, every segment is paid from the project's
    // balance (`shouldChargeForSMS`), at the high-risk price for a high-risk number.
    let should_charge = send_checks::is_billed(state, on_project_account);
    let cost_cents = if should_charge {
        send_checks::costs(state).sms_cost_cents(input.to, input.message)
    } else {
        0
    };
    if let Some(held) = send_checks::held_for_project(
        state,
        input.body,
        PaidMessagingChannel::Sms,
        cost_cents,
        should_charge,
    )
    .await
    {
        return sms_held(
            state,
            input.body,
            &held,
            input.to,
            None,
            input.logged_text,
            "Twilio",
            &mut delivery,
            input.request_id,
        )
        .await;
    }

    // Pre-create SmsLog with a unique per-log callback token when Postgres store is attached.
    let mut created_log_id: Option<String> = None;
    let mut effective_callback_url = input.explicit_callback;

    if let (Some(store), Some(_)) = (&state.data_store, input.project_id) {
        let cb_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let log = sms_log_of(
            input.body,
            input.to,
            None,
            input.logged_text,
            "Sending",
            None,
            Some("Twilio".to_owned()),
            Some(cb_token.clone()),
        );
        if let Ok(log_id) = store.create_sms_log(&log).await {
            let public_base = state.twilio_public_base_url.trim().trim_end_matches('/');
            if effective_callback_url.is_none() && !public_base.is_empty() {
                // Its status callback says whose account it went out on (`withProviderConfig`).
                effective_callback_url = Some(crate::delivery_reports::with_provider_config(
                    &format!("{public_base}/notification/sms/status-callback/{log_id}/{cb_token}"),
                    on_project_account,
                ));
            }
            created_log_id = Some(log_id);
        }
    }

    let timeline_id = body_wire_str(
        input.body,
        &["userOnCallLogTimelineId", "user_on_call_log_timeline_id"],
    );
    match twilio
        .send_sms(input.to, input.message, effective_callback_url.as_deref())
        .await
    {
        Ok(sid) => {
            delivery.end_as_sent(true);
            let sent_msg = if !sid.trim().is_empty() {
                format!("SMS sent successfully. Message SID: {sid}")
            } else {
                "SMS sent successfully.".to_owned()
            };
            if let (Some(store), Some(log_id)) = (&state.data_store, created_log_id.as_deref()) {
                if !sid.trim().is_empty() {
                    if let Err(err) = store.set_sms_log_provider_message_id(log_id, &sid).await {
                        tracing::warn!(
                            error = %err,
                            sms_log_id = log_id,
                            provider_message_id = %sid,
                            "Failed to persist Twilio SmsLog providerMessageId"
                        );
                    }
                }
                // Atomic CAS while status is still Sending (`SmsService.ts:1032-1080`, `A4-T3-15`).
                if let Err(err) = store
                    .move_sms_log_status(log_id, Some("Sending"), "Sent", None, None)
                    .await
                {
                    tracing::warn!(
                        error = %err,
                        sms_log_id = log_id,
                        "Failed to update Twilio SmsLog status to Sent"
                    );
                }
                if should_charge && cost_cents > 0 {
                    if let Err(err) = store.set_sms_log_cost(log_id, cost_cents).await {
                        tracing::warn!(
                            error = %err,
                            sms_log_id = log_id,
                            cost_cents,
                            "Failed to persist Twilio SmsLog cost"
                        );
                    }
                }
            }
            if let (Some(store), Some(tid)) = (&state.data_store, timeline_id.as_deref()) {
                let _ = store
                    .record_on_call_timeline_send_result(tid, true, &sent_msg)
                    .await;
            }
            // Paid in one statement, from whatever the balance is now (`payForSentMessage`).
            send_checks::charge_for_project(state, input.body, cost_cents, should_charge).await;
            (StatusCode::OK, Json(json!({}))).into_response()
        }
        Err(e) => {
            delivery.set_failure_reason(crate::voice_sms::telephony_failure_reason(&e));
            delivery.end_as_sent(false);
            let err_msg = e.to_string();
            if let (Some(store), Some(log_id)) = (&state.data_store, created_log_id.as_deref()) {
                if let Err(err) = store
                    .move_sms_log_status(log_id, Some("Sending"), "Error", Some(&err_msg), None)
                    .await
                {
                    tracing::warn!(
                        error = %err,
                        sms_log_id = log_id,
                        "Failed to record Twilio SmsLog Error status"
                    );
                }
            }
            if let (Some(store), Some(tid)) = (&state.data_store, timeline_id.as_deref()) {
                let _ = store
                    .record_on_call_timeline_send_result(tid, false, &err_msg)
                    .await;
            }
            provider_failure(input.headers, &e)
        }
    }
}

/// `POST /sms/send` (`Notification/API/SMS.ts`): accepts Node's camelCase body
/// (`{ to, message, projectId, isSensitive, customTwilioConfig, ... }`) as well as
/// `body`/`status_callback_url` aliases, writes `SmsLog` when `data_store` is configured,
/// and returns `{}` (or `400 BadDataException` if unconfigured or missing fields).
///
/// The SMS is held to its project first, as Node's `SmsService`s held it (`send_checks`):
/// nothing for a project a master admin blocked (`403`), nor for one with SMS turned off or,
/// on the server's account where it bills, too little balance (`{}`, or `400` with
/// `failIfNotSent`); one that went out on the server's account is paid from the balance.
pub(super) async fn handle_sms_send(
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
    let Some(message) = body_wire_str(&body, &["message", "body"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "`message` is required",
            &request_id,
        );
    };

    // Refused before anything else for a project a master admin blocked (Common's `SmsService`).
    let mut refused = route_delivery(DeliveryChannel::Sms, &body, DeliveryConfig::Server);
    if let Some(answer) = send_checks::refused_for_blocked_project(
        &state,
        PaidMessagingChannel::Sms.refusal_name(),
        &body,
        &mut refused,
        &request_id,
    )
    .await
    {
        return answer;
    }

    let explicit_callback = body_wire_str(&body, &["statusCallbackUrl", "status_callback_url"]);
    let project_id = send_checks::project_of(&body);
    let is_sensitive = body
        .get("isSensitive")
        .or_else(|| body.get("is_sensitive"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let logged_text = if is_sensitive {
        "This message is sensitive and is not logged.".to_owned()
    } else {
        message.clone()
    };

    // Check for an alternative (non-Twilio) telephony provider via `customProviderConfig`
    // or a project `ProjectCallSMSConfig` row (`#14109`), else fall back to server-level
    // alternative provider / Call & SMS Gateway (`SmsService.ts:411-445`, `A4-T3-15`).
    let mut alt_cfg: Option<(AlternativeProviderConfig, bool)> =
        alt_callbacks::parse_custom_provider_config(&body, false).map(|cfg| (cfg, true));
    if alt_cfg.is_none() {
        if let (Some(store), Some(cfg_id)) = (
            &state.data_store,
            body_wire_str(
                &body,
                &["projectCallSmsConfigId", "project_call_sms_config_id"],
            ),
        ) {
            if let Ok(Some(row)) = store.find_call_sms_config(&cfg_id).await {
                alt_cfg = alt_callbacks::project_call_sms_config_to_alternative_config(&row, false)
                    .map(|cfg| (cfg, true));
            }
        }
    }
    let has_project_twilio =
        twilio_from_custom_config(&body, state.twilio_api_base_url_override.clone()).is_some();
    if alt_cfg.is_none() && !has_project_twilio {
        if let Some(store) = &state.data_store {
            if let Ok(server_cfg) = store.load_server_telephony_config().await {
                if let Some(server_alt) = server_cfg.sms_alt_provider {
                    alt_cfg = Some((server_alt, false));
                } else if let Some(server_gw) = server_cfg.gateway {
                    alt_cfg = Some((
                        AlternativeProviderConfig {
                            kind: TelephonyProviderKind::Gateway,
                            base_url: server_gw.url,
                            api_key: server_gw.secret,
                            ..AlternativeProviderConfig::default()
                        },
                        false,
                    ));
                }
            }
        }
    }

    let input = SmsSendInput {
        body: &body,
        headers: &headers,
        request_id: &request_id,
        to: &to,
        message: &message,
        logged_text,
        explicit_callback,
        project_id: project_id.as_deref(),
    };

    if let Some((alt, on_project_account)) = alt_cfg {
        dispatch_alternative_sms(&state, input, alt, on_project_account).await
    } else {
        dispatch_twilio_sms(&state, input).await
    }
}

/// Converts Node's `CallRequest.data` array (`[{ type: "Say" | "GatherInput" | "Hangup", ... }]`)
/// or direct `steps` array into [`Vec<TwimlStep>`].
fn parse_call_steps(body: &Value) -> Vec<TwimlStep> {
    // 1. Direct `steps` field (Rust `TwimlStep` format).
    if let Some(steps_val) = body.get("steps") {
        if let Ok(steps) = serde_json::from_value::<Vec<TwimlStep>>(steps_val.clone()) {
            return steps;
        }
    }
    // 2. Node `callRequest.data` array.
    let items = body
        .get("callRequest")
        .and_then(|cr| cr.get("data"))
        .and_then(Value::as_array)
        .or_else(|| body.get("data").and_then(Value::as_array));

    let Some(arr) = items else {
        return Vec::new();
    };
    let mut steps = Vec::new();
    for item in arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let kind = obj
            .get("type")
            .or_else(|| obj.get("_type"))
            .and_then(Value::as_str)
            .unwrap_or("");
        match kind.to_ascii_lowercase().as_str() {
            "say" => {
                if let Some(msg) = obj
                    .get("sayMessage")
                    .or_else(|| obj.get("message"))
                    .and_then(Value::as_str)
                {
                    steps.push(TwimlStep::Say {
                        message: msg.to_owned(),
                    });
                }
            }
            "gatherinput" | "gather" => {
                let intro = obj
                    .get("introMessage")
                    .or_else(|| obj.get("sayMessage"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let action_url = obj
                    .get("responseUrl")
                    .or_else(|| obj.get("actionUrl"))
                    .or_else(|| obj.get("action_url"))
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let num_digits = obj
                    .get("numDigits")
                    .or_else(|| obj.get("num_digits"))
                    .and_then(Value::as_u64)
                    .unwrap_or(1) as u32;
                let timeout_seconds = obj
                    .get("timeoutInSeconds")
                    .or_else(|| obj.get("timeout_seconds"))
                    .and_then(Value::as_u64)
                    .unwrap_or(5) as u32;
                let no_input_message = obj
                    .get("noInputMessage")
                    .or_else(|| obj.get("no_input_message"))
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                steps.push(TwimlStep::Gather {
                    action_url,
                    num_digits,
                    timeout_seconds,
                    intro_message: intro,
                    no_input_message,
                });
            }
            "hangup" => steps.push(TwimlStep::Hangup),
            _ => {
                if let Some(msg) = obj.get("sayMessage").and_then(Value::as_str) {
                    steps.push(TwimlStep::Say {
                        message: msg.to_owned(),
                    });
                }
            }
        }
    }
    steps
}

/// The `CallLog` row of a call `/call/make-call` was posted, with what the body says it is about.
#[allow(clippy::too_many_arguments)]
fn call_log_of(
    body: &Value,
    to: &str,
    from_number: Option<String>,
    call_data: Value,
    status: &str,
    status_message: Option<String>,
    provider_type: Option<String>,
    status_callback_token: Option<String>,
) -> stores::NewCallLog {
    stores::NewCallLog {
        project_id: send_checks::project_of(body),
        to_number: to.to_owned(),
        from_number,
        call_data,
        status: status.to_owned(),
        status_message,
        provider_type,
        provider_call_id: None,
        status_callback_token,
        user_on_call_log_timeline_id: send_checks::timeline_of(body),
        incident_id: body_wire_str(body, &["incidentId", "incident_id"]),
        alert_id: body_wire_str(body, &["alertId", "alert_id"]),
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
        on_call_duty_policy_id: body_wire_str(body, &["onCallPolicyId", "onCallDutyPolicyId"]),
        on_call_duty_policy_escalation_rule_id: body_wire_str(
            body,
            &[
                "onCallPolicyEscalationRuleId",
                "onCallDutyPolicyEscalationRuleId",
            ],
        ),
        on_call_duty_policy_schedule_id: body_wire_str(
            body,
            &["onCallScheduleId", "onCallDutyPolicyScheduleId"],
        ),
        team_id: body_wire_str(body, &["teamId", "team_id"]),
        call_cost_in_usd_cents: None,
    }
}

/// The answer to a call `held` back for its project, its log written first as Node's
/// `CallService` wrote it: the status and why, at no cost. A call not placed is answered `{}`,
/// as Node's `/make-call` answered it.
#[allow(clippy::too_many_arguments)]
async fn call_held(
    state: &NotificationRouterState,
    body: &Value,
    held: &SendHeld,
    to: &str,
    from_number: Option<String>,
    call_data: Value,
    provider_type: &str,
    delivery: &mut DeliveryDispatch,
    request_id: &str,
) -> Response {
    if let (Some(store), Some((status, reason)), Some(_)) = (
        &state.data_store,
        send_checks::held_log(held),
        send_checks::project_of(body),
    ) {
        let log = call_log_of(
            body,
            to,
            from_number,
            call_data,
            status,
            Some(reason.to_owned()),
            Some(provider_type.to_owned()),
            None,
        );
        if let Err(error) = store.create_call_log(&log).await {
            tracing::error!("Could not log a call its project held back ({reason}): {error}");
        }
        if let Some(tid) = body_wire_str(
            body,
            &["userOnCallLogTimelineId", "user_on_call_log_timeline_id"],
        ) {
            let _ = store
                .record_on_call_timeline_send_result(&tid, false, reason)
                .await;
        }
    }
    // Honor `failIfNotSent` matching `CallService.ts:455-470` (`A4-T3-15`).
    let fail_words = (body.get("failIfNotSent").and_then(Value::as_bool) == Some(true))
        .then_some(PaidMessagingChannel::Call.not_sent_words());
    send_checks::held_answer(held, fail_words, delivery, request_id)
}

/// `POST /call/make-call` (`Notification/API/Call.ts`): accepts Node's camelCase
/// `{ callRequest: { to, data }, projectId, customTwilioConfig, ... }` as well as
/// direct `{ to, steps, language, voice, statusCallbackUrl, voicemailCallbackUrl }`,
/// logs `CallLog` in Postgres when `data_store` is configured, and returns `{}`.
///
/// The call is held to its project first, as Node's `CallService`s held it (`send_checks`):
/// none for a project a master admin blocked (`403`), nor for one with calls turned off or, on
/// the server's account where it bills, too little balance (`{}`); one placed on the server's
/// account is paid from the balance, a minute at its price.
struct CallMakeInput<'a> {
    body: &'a Value,
    headers: &'a HeaderMap,
    request_id: &'a str,
    to: &'a str,
    steps: &'a [TwimlStep],
    language: &'a str,
    voice: Option<&'a str>,
    explicit_callback: Option<String>,
    voicemail_callback: Option<&'a str>,
    project_id: Option<&'a str>,
    is_sensitive: bool,
}

async fn dispatch_alternative_call(
    state: &NotificationRouterState,
    input: &CallMakeInput<'_>,
    mut alt: AlternativeProviderConfig,
    on_project_account: bool,
) -> Response {
    let spoken_text: String = input
        .steps
        .iter()
        .filter_map(|step| match step {
            TwimlStep::Say { message }
            | TwimlStep::SaySpoken { message, .. }
            | TwimlStep::Gather {
                intro_message: message,
                ..
            } if !message.trim().is_empty() => Some(message.trim().to_owned()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join(" ");
    if alt.voice.is_none() {
        alt.voice = input.voice.map(str::to_owned);
    }
    if alt.locale.is_none() {
        alt.locale = Some(input.language.to_owned());
    }
    // Populate structured DTMF gather from call steps for all alternative voice providers (`A4-T3-16`).
    if alt.dtmf_gather.is_none() {
        alt.dtmf_gather = input.steps.iter().find_map(|step| match step {
            TwimlStep::Gather {
                action_url,
                num_digits,
                timeout_seconds,
                intro_message,
                no_input_message,
            } if *num_digits > 0 => Some(crate::voice_sms::AlternativeCallGather {
                num_digits: *num_digits,
                timeout_seconds: *timeout_seconds,
                action_url: (!action_url.trim().is_empty()).then(|| action_url.clone()),
                intro_message: (!intro_message.trim().is_empty()).then(|| intro_message.clone()),
                no_input_message: no_input_message.clone(),
            }),
            _ => None,
        });
    }
    let mut delivery = route_delivery(
        DeliveryChannel::Call,
        input.body,
        account_of(on_project_account),
    )
    .via(alt.kind.delivery_provider());
    let provider_type = alt_callbacks::provider_kind_db_name(alt.kind);
    let from_number = (!alt.from.is_empty()).then(|| alt.from.clone());
    let call_data = if input.is_sensitive {
        json!({ "sensitive": true })
    } else {
        json!({
            "message": spoken_text,
            "steps": input.steps,
            "voice": &alt.voice,
            "language": input.language,
        })
    };
    let should_charge = send_checks::is_billed(state, on_project_account);
    let cost_cents = if should_charge {
        send_checks::costs(state).call_cost_cents(input.to)
    } else {
        0
    };
    if let Some(held) = send_checks::held_for_project(
        state,
        input.body,
        PaidMessagingChannel::Call,
        cost_cents,
        should_charge,
    )
    .await
    {
        return call_held(
            state,
            input.body,
            &held,
            input.to,
            from_number,
            call_data,
            provider_type,
            &mut delivery,
            input.request_id,
        )
        .await;
    }

    let mut created_log_id: Option<String> = None;
    let timeline_id = body_wire_str(
        input.body,
        &["userOnCallLogTimelineId", "user_on_call_log_timeline_id"],
    );
    if let (Some(store), Some(_)) = (&state.data_store, input.project_id) {
        let cb_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let log = call_log_of(
            input.body,
            input.to,
            from_number,
            call_data,
            "Calling",
            None,
            Some(provider_type.to_owned()),
            Some(cb_token.clone()),
        );
        if let Ok(log_id) = store.create_call_log(&log).await {
            if alt.status_callback_url.is_none() {
                alt.status_callback_url = input.explicit_callback.clone().or_else(|| {
                    alt_callbacks::alt_provider_status_callback_url(
                        &state.twilio_public_base_url,
                        alt.kind,
                        &log_id,
                        &cb_token,
                        true,
                    )
                    .map(|url| {
                        crate::delivery_reports::with_provider_config(&url, on_project_account)
                    })
                });
            }
            if alt.kind == TelephonyProviderKind::Plivo && alt.answer_url.is_none() {
                alt.answer_url = Some(format!(
                    "{}/notification/call/plivo-answer/{log_id}/{cb_token}",
                    state.twilio_public_base_url.trim_end_matches('/')
                ));
            }
            if matches!(
                alt.kind,
                TelephonyProviderKind::SipVoiceGateway
                    | TelephonyProviderKind::Gateway
                    | TelephonyProviderKind::Sinch
                    | TelephonyProviderKind::AzureAcs
            ) {
                alt.call_id = Some(log_id.clone());
            }
            created_log_id = Some(log_id);
        }
    } else if alt.status_callback_url.is_none() {
        alt.status_callback_url = input.explicit_callback.clone();
    }

    let dispatch_res = if !on_project_account && alt.kind == TelephonyProviderKind::Gateway {
        let gw_client = state
            .gateway_client
            .as_deref()
            .cloned()
            .unwrap_or_else(|| CallAndSmsGatewayClient::new(&alt.base_url, &alt.api_key));
        let payload_id = created_log_id
            .clone()
            .unwrap_or_else(|| Uuid::new_v4().to_string());
        let payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
            event: CallAndSmsGatewayEvent::Call,
            id: payload_id.clone(),
            sent_at: Utc::now(),
            to: Some(input.to.to_owned()),
            message: spoken_text.clone(),
            is_sensitive: input.is_sensitive,
            project: None,
            actions: None,
            in_language: None,
            status_callback_url: alt.status_callback_url.clone(),
        });
        let outcome = gw_client.send(CallAndSmsGatewayEvent::Call, &payload).await;
        if outcome.delivered {
            Ok(ProviderDispatchResult {
                provider: TelephonyProviderKind::Gateway,
                external_id: Some(payload_id),
                status_code: outcome.status_code.unwrap_or(200),
            })
        } else if let Some(status_code) = outcome.status_code {
            Err(TelephonyError::Provider {
                provider: "Gateway".to_owned(),
                status_code,
                message: outcome.message,
            })
        } else {
            Err(TelephonyError::Transport(outcome.message))
        }
    } else {
        state
            .alternative_dispatcher
            .dispatch_on(&alt, input.to, &spoken_text, true, on_project_account)
            .await
    };

    match dispatch_res {
        Ok(res) => {
            delivery.end_as_sent(true);
            let sent_msg = match res.external_id.as_deref() {
                Some(ext) if !ext.is_empty() => format!("Call placed successfully. Call ID: {ext}"),
                _ => "Call placed successfully.".to_owned(),
            };
            if let (Some(store), Some(log_id)) = (&state.data_store, created_log_id.as_deref()) {
                if let Some(ext_id) = res.external_id.as_deref() {
                    if let Err(err) = store.set_call_log_provider_call_id(log_id, ext_id).await {
                        tracing::warn!(
                            error = %err,
                            call_log_id = log_id,
                            provider_call_id = ext_id,
                            "Failed to persist alternative provider CallLog providerCallId"
                        );
                    }
                }
                let next_status = if alt.status_callback_url.is_some() {
                    "Calling"
                } else {
                    "Success"
                };
                if let Err(err) = store
                    .move_call_log_status(log_id, Some("Calling"), next_status, None, None)
                    .await
                {
                    tracing::warn!(
                        error = %err,
                        call_log_id = log_id,
                        next_status,
                        "Failed to update alternative provider CallLog status"
                    );
                }
                if should_charge && cost_cents > 0 {
                    if let Err(err) = store.set_call_log_cost(log_id, cost_cents).await {
                        tracing::warn!(
                            error = %err,
                            call_log_id = log_id,
                            cost_cents,
                            "Failed to persist alternative provider CallLog cost"
                        );
                    }
                }
            }
            if let (Some(store), Some(tid)) = (&state.data_store, timeline_id.as_deref()) {
                let _ = store
                    .record_on_call_timeline_send_result(tid, true, &sent_msg)
                    .await;
            }
            send_checks::charge_for_project(state, input.body, cost_cents, should_charge).await;
            (StatusCode::OK, Json(json!({}))).into_response()
        }
        Err(e) => {
            delivery.set_failure_reason(crate::voice_sms::telephony_failure_reason(&e));
            delivery.end_as_sent(false);
            let err_msg = e.to_string();
            if let (Some(store), Some(log_id)) = (&state.data_store, created_log_id.as_deref()) {
                if let Err(err) = store
                    .move_call_log_status(log_id, Some("Calling"), "Error", Some(&err_msg), None)
                    .await
                {
                    tracing::warn!(
                        error = %err,
                        call_log_id = log_id,
                        "Failed to record alternative provider CallLog Error status"
                    );
                }
            }
            if let (Some(store), Some(tid)) = (&state.data_store, timeline_id.as_deref()) {
                let _ = store
                    .record_on_call_timeline_send_result(tid, false, &err_msg)
                    .await;
            }
            provider_failure(input.headers, &e)
        }
    }
}

async fn dispatch_twilio_call(
    state: &NotificationRouterState,
    input: &CallMakeInput<'_>,
) -> Response {
    let custom_client =
        twilio_from_custom_config(input.body, state.twilio_api_base_url_override.clone());
    let mut global_twilio_client: Option<TwilioClient> = None;
    if custom_client.is_none() && state.twilio_client.is_none() {
        if let Some(store) = &state.data_store {
            if let Ok(server_cfg) = store.load_server_telephony_config().await {
                if let Some((sid, tok, from)) = server_cfg.twilio_credentials(true) {
                    global_twilio_client = Some(TwilioClient::new(
                        sid,
                        tok,
                        from,
                        state.twilio_api_base_url_override.clone(),
                    ));
                }
            }
        }
    }
    let client_ref: Option<&TwilioClient> = custom_client
        .as_ref()
        .or(state.twilio_client.as_deref())
        .or(global_twilio_client.as_ref());
    // The project's own Twilio account when the body names one (`customTwilioConfig`).
    let on_project_account = custom_client.is_some();
    let mut delivery = route_delivery(
        DeliveryChannel::Call,
        input.body,
        account_of(on_project_account),
    );
    let Some(twilio) = client_ref else {
        // Nothing to call with: failed, as `CallService` threw with no Twilio account.
        delivery.end_as_sent(false);
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Twilio is not configured for this server or project.",
            input.request_id,
        );
    };
    delivery.set_provider(DeliveryProvider::Twilio);

    let call_data = if input.is_sensitive {
        json!({ "sensitive": true })
    } else {
        input
            .body
            .get("callRequest")
            .cloned()
            .unwrap_or_else(|| json!({ "steps": input.steps }))
    };
    // On the server's account where it bills, the call is paid from the project's balance
    // (`shouldChargeForCall`): a minute, at the high-risk price for a high-risk number.
    let should_charge = send_checks::is_billed(state, on_project_account);
    let cost_cents = if should_charge {
        send_checks::costs(state).call_cost_cents(input.to)
    } else {
        0
    };
    if let Some(held) = send_checks::held_for_project(
        state,
        input.body,
        PaidMessagingChannel::Call,
        cost_cents,
        should_charge,
    )
    .await
    {
        return call_held(
            state,
            input.body,
            &held,
            input.to,
            None,
            call_data,
            "Twilio",
            &mut delivery,
            input.request_id,
        )
        .await;
    }

    let mut created_log_id: Option<String> = None;
    let mut effective_callback_url = input.explicit_callback.clone();
    let mut effective_voicemail_callback = input.voicemail_callback.map(str::to_owned);
    let public_base = state.twilio_public_base_url.trim().trim_end_matches('/');

    if let (Some(store), Some(project_id)) = (&state.data_store, input.project_id) {
        let cb_token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
        let log = call_log_of(
            input.body,
            input.to,
            None,
            call_data,
            "Calling",
            None,
            Some("Twilio".to_owned()),
            Some(cb_token.clone()),
        );
        if let Ok(log_id) = store.create_call_log(&log).await {
            if effective_callback_url.is_none() && !public_base.is_empty() {
                // Its status callback says whose account it went out on (`withProviderConfig`).
                effective_callback_url = Some(crate::delivery_reports::with_provider_config(
                    &format!("{public_base}/notification/call/status-callback/{log_id}/{cb_token}"),
                    on_project_account,
                ));
            }
            if effective_voicemail_callback.is_none()
                && effective_callback_url.is_some()
                && !public_base.is_empty()
                && log.user_on_call_log_timeline_id.is_some()
            {
                let body_disables_amd = input
                    .body
                    .get("detectVoicemail")
                    .or_else(|| input.body.get("detect_voicemail"))
                    .and_then(Value::as_bool)
                    == Some(false);
                let amd_enabled = if body_disables_amd {
                    false
                } else {
                    match store
                        .is_project_voicemail_detection_enabled(project_id)
                        .await
                    {
                        Ok(enabled) => enabled,
                        Err(err) => {
                            tracing::warn!(
                                error = %err,
                                project_id,
                                "Failed checking Project.detectVoicemailOnCalls; defaulting to enabled"
                            );
                            true
                        }
                    }
                };
                if amd_enabled {
                    effective_voicemail_callback =
                        Some(crate::delivery_reports::with_provider_config(
                            &format!(
                                "{public_base}/notification/call/amd-callback/{log_id}/{cb_token}"
                            ),
                            on_project_account,
                        ));
                }
            }
            created_log_id = Some(log_id);
        }
    }

    let timeline_id = body_wire_str(
        input.body,
        &["userOnCallLogTimelineId", "user_on_call_log_timeline_id"],
    );
    match twilio
        .make_call(
            input.to,
            input.steps,
            input.language,
            input.voice,
            effective_callback_url.as_deref(),
            effective_voicemail_callback.as_deref(),
        )
        .await
    {
        Ok(sid) => {
            delivery.end_as_sent(true);
            let sent_msg = if !sid.trim().is_empty() {
                format!("Call placed successfully. Call SID: {sid}")
            } else {
                "Call placed successfully.".to_owned()
            };
            if let (Some(store), Some(log_id)) = (&state.data_store, created_log_id.as_deref()) {
                if !sid.trim().is_empty() {
                    if let Err(err) = store.set_call_log_provider_call_id(log_id, &sid).await {
                        tracing::warn!(
                            error = %err,
                            call_log_id = log_id,
                            provider_call_id = %sid,
                            "Failed to persist Twilio CallLog providerCallId"
                        );
                    }
                }
                let next_status = if effective_callback_url.is_some() {
                    "Calling"
                } else {
                    "Success"
                };
                if let Err(err) = store
                    .move_call_log_status(log_id, Some("Calling"), next_status, None, None)
                    .await
                {
                    tracing::warn!(
                        error = %err,
                        call_log_id = log_id,
                        next_status,
                        "Failed to update Twilio CallLog status"
                    );
                }
                if should_charge && cost_cents > 0 {
                    if let Err(err) = store.set_call_log_cost(log_id, cost_cents).await {
                        tracing::warn!(
                            error = %err,
                            call_log_id = log_id,
                            cost_cents,
                            "Failed to persist Twilio CallLog cost"
                        );
                    }
                }
            }
            if let (Some(store), Some(tid)) = (&state.data_store, timeline_id.as_deref()) {
                let _ = store
                    .record_on_call_timeline_send_result(tid, true, &sent_msg)
                    .await;
            }
            // Paid in one statement, from whatever the balance is now (`payForSentMessage`).
            send_checks::charge_for_project(state, input.body, cost_cents, should_charge).await;
            (StatusCode::OK, Json(json!({}))).into_response()
        }
        Err(e) => {
            delivery.set_failure_reason(crate::voice_sms::telephony_failure_reason(&e));
            delivery.end_as_sent(false);
            let err_msg = e.to_string();
            if let (Some(store), Some(log_id)) = (&state.data_store, created_log_id.as_deref()) {
                if let Err(err) = store
                    .move_call_log_status(log_id, Some("Calling"), "Error", Some(&err_msg), None)
                    .await
                {
                    tracing::warn!(
                        error = %err,
                        call_log_id = log_id,
                        "Failed to record Twilio CallLog Error status"
                    );
                }
            }
            if let (Some(store), Some(tid)) = (&state.data_store, timeline_id.as_deref()) {
                let _ = store
                    .record_on_call_timeline_send_result(tid, false, &err_msg)
                    .await;
            }
            provider_failure(input.headers, &e)
        }
    }
}

pub(super) async fn handle_call_make(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };

    let to = body_wire_str(&body, &["to"]).or_else(|| {
        body.get("callRequest")
            .and_then(|cr| body_wire_str(cr, &["to"]))
    });
    let Some(to) = to else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "`to` phone number is required",
            &request_id,
        );
    };

    let steps = parse_call_steps(&body);
    if steps.is_empty() {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Call steps or callRequest.data is required",
            &request_id,
        );
    }

    // Refused before anything else for a project a master admin blocked (Common's `CallService`).
    let mut refused = route_delivery(DeliveryChannel::Call, &body, DeliveryConfig::Server);
    if let Some(answer) = send_checks::refused_for_blocked_project(
        &state,
        PaidMessagingChannel::Call.refusal_name(),
        &body,
        &mut refused,
        &request_id,
    )
    .await
    {
        return answer;
    }

    let language = body_wire_str(&body, &["language"])
        .or_else(|| {
            body.get("callRequest")
                .and_then(|cr| body_wire_str(cr, &["language"]))
        })
        .unwrap_or_else(|| "en".to_owned());
    let voice = body_wire_str(&body, &["voice"]).or_else(|| {
        body.get("callRequest")
            .and_then(|cr| body_wire_str(cr, &["voice"]))
    });
    let explicit_callback = body_wire_str(&body, &["statusCallbackUrl", "status_callback_url"]);
    let voicemail_callback = body_wire_str(
        &body,
        &[
            "voicemailCallbackUrl",
            "voicemail_callback_url",
            "amdCallbackUrl",
            "amd_callback_url",
        ],
    );
    let project_id = send_checks::project_of(&body);
    let is_sensitive = body
        .get("isSensitive")
        .or_else(|| body.get("is_sensitive"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    // Check for an alternative (non-Twilio) voice provider via `customProviderConfig`
    // or a project `ProjectCallSMSConfig` row (`#14109`), else fall back to server-level
    // alternative provider / Call & SMS Gateway (`CallService.ts:650-670`, `A4-T3-15`).
    let mut alt_cfg: Option<(AlternativeProviderConfig, bool)> =
        alt_callbacks::parse_custom_provider_config(&body, true).map(|cfg| (cfg, true));
    if alt_cfg.is_none() {
        if let (Some(store), Some(cfg_id)) = (
            &state.data_store,
            body_wire_str(
                &body,
                &["projectCallSmsConfigId", "project_call_sms_config_id"],
            ),
        ) {
            if let Ok(Some(row)) = store.find_call_sms_config(&cfg_id).await {
                alt_cfg = alt_callbacks::project_call_sms_config_to_alternative_config(&row, true)
                    .map(|cfg| (cfg, true));
            }
        }
    }
    let has_project_twilio =
        twilio_from_custom_config(&body, state.twilio_api_base_url_override.clone()).is_some();
    if alt_cfg.is_none() && !has_project_twilio {
        if let Some(store) = &state.data_store {
            if let Ok(server_cfg) = store.load_server_telephony_config().await {
                if let Some(server_alt) = server_cfg.call_alt_provider {
                    alt_cfg = Some((server_alt, false));
                } else if let Some(server_gw) = server_cfg.gateway {
                    alt_cfg = Some((
                        AlternativeProviderConfig {
                            kind: TelephonyProviderKind::Gateway,
                            base_url: server_gw.url,
                            api_key: server_gw.secret,
                            ..AlternativeProviderConfig::default()
                        },
                        false,
                    ));
                }
            }
        }
    }

    let input = CallMakeInput {
        body: &body,
        headers: &headers,
        request_id: &request_id,
        to: &to,
        steps: &steps,
        language: &language,
        voice: voice.as_deref(),
        explicit_callback,
        voicemail_callback: voicemail_callback.as_deref(),
        project_id: project_id.as_deref(),
        is_sensitive,
    };

    if let Some((alt, on_project_account)) = alt_cfg {
        dispatch_alternative_call(&state, &input, alt, on_project_account).await
    } else {
        dispatch_twilio_call(&state, &input).await
    }
}

#[derive(Debug, Deserialize)]
struct BuildTwimlRequest {
    steps: Vec<TwimlStep>,
    language: Option<String>,
    voice: Option<String>,
}

pub(super) async fn handle_call_twiml(headers: HeaderMap, raw: Bytes) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let req: BuildTwimlRequest = match serde_json::from_value(body) {
        Ok(r) => r,
        Err(e) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                &format!("Invalid TwiML request: {e}"),
                &request_id,
            );
        }
    };
    let xml = build_twiml_for_call(
        &req.steps,
        req.language.as_deref().unwrap_or("en"),
        req.voice.as_deref(),
    );
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
        xml,
    )
        .into_response()
}

/// `POST /call/gather-input/{item_id}` (`#13925`): verifies HS256 `OnCallKeypadToken`,
/// verifies per-project/server Twilio signature, enforces single-use token replay guard,
/// and delegates to `state.keypad_handler` (or `StandaloneCallKeypadHandler`).
pub(super) async fn handle_call_gather_input_path(
    State(state): State<Arc<NotificationRouterState>>,
    Path(item_id): Path<String>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    dispatch_call_gather_input(state, item_id, uri, headers, body).await
}

/// `POST /call/gather-input?itemId=...&token=...` (`#13925`): query-param variant.
pub(super) async fn handle_call_gather_input(
    State(state): State<Arc<NotificationRouterState>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let query_params: Vec<(String, String)> = uri
        .query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default();
    let item_id = query_params
        .iter()
        .find(|(k, _)| k == "itemId" || k == "notificationId" || k == "timeline_id")
        .map(|(_, v)| v.clone())
        .unwrap_or_default();
    if item_id.is_empty() {
        return call_keypad::KeypadPressResponse::forbidden().into_axum_response();
    }
    dispatch_call_gather_input(state, item_id, uri, headers, body).await
}

async fn dispatch_call_gather_input(
    state: Arc<NotificationRouterState>,
    item_id: String,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let original_url = uri.path_and_query().map_or_else(
        || "/call/gather-input".to_owned(),
        |pq| pq.as_str().to_owned(),
    );
    let query_params: Vec<(String, String)> = uri
        .query()
        .map(|q| {
            url::form_urlencoded::parse(q.as_bytes())
                .map(|(k, v)| (k.into_owned(), v.into_owned()))
                .collect()
        })
        .unwrap_or_default();
    let form_params = parse_form_params(&body);
    let signed_urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);

    let mut server_twilio_auth_token = state.twilio_webhook_auth_token.clone();
    if server_twilio_auth_token
        .as_deref()
        .unwrap_or("")
        .trim()
        .is_empty()
    {
        if let Some(store) = &state.data_store {
            if let Ok(cfg) = store.load_server_telephony_config().await {
                server_twilio_auth_token = cfg.twilio_auth_token().map(str::to_owned);
            }
        }
    }

    let req = call_keypad::KeypadPressRequest {
        item_id,
        original_url,
        signed_urls,
        headers,
        query_params,
        form_params,
        keypad_signing_secret: state.keypad_signing_secret.clone(),
        server_twilio_auth_token,
    };

    let response = if let Some(handler) = &state.keypad_handler {
        handler.handle_keypad_press(req).await
    } else {
        call_keypad::StandaloneCallKeypadHandler::with_replay_guard(Arc::clone(
            &state.keypad_replay_guard,
        ))
        .handle_keypad_press(req)
        .await
    };
    response.into_axum_response()
}
