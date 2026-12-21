//! Twilio status/AMD/incoming-call callbacks and Call & SMS Gateway send/test/callback handlers.

use super::*;
use crate::sending_health::{ServerSendingChannel, ServerSendingOutcome};
use crate::voice_sms::{
    build_call_and_sms_gateway_payload, verify_gateway_status_callback,
    verify_twilio_webhook_signature, CallAndSmsGatewayClient, CallAndSmsGatewayEvent,
    GatewayActionLinks, GatewayInLanguage, GatewayPayloadInput,
};
use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, State};
use axum::http::uri::PathAndQuery;
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_delivery_ledger::{DeliveryConfig, DeliveryProvider};
use ou_wire::ExceptionCode;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(crate) fn is_stale_sms_status(current: Option<&str>, next: &str) -> bool {
    let is_final = |s: &str| matches!(s, "Delivered" | "Undelivered" | "Failed");
    current.is_some_and(is_final) && !is_final(next)
}

fn map_twilio_sms_status(raw: &str) -> &'static str {
    match raw.to_ascii_lowercase().as_str() {
        "queued" | "accepted" => "Queued",
        "sending" => "Sending",
        "sent" => "Sent",
        "delivered" => "Delivered",
        "undelivered" => "Undelivered",
        "failed" => "Failed",
        _ => "Sent",
    }
}

fn map_twilio_call_status(raw: &str) -> &'static str {
    match raw.to_ascii_lowercase().as_str() {
        "completed" => "Success",
        "busy" => "Busy",
        "no-answer" | "canceled" => "Missed Call",
        "failed" => "Error",
        "in-progress" | "ringing" | "queued" | "initiated" => "Calling",
        _ => "Calling",
    }
}

async fn collect_twilio_candidate_auth_tokens(
    state: &NotificationRouterState,
    store: &dyn stores::NotificationDataStore,
    project_id: Option<&str>,
) -> Vec<String> {
    let mut auth_tokens = Vec::new();
    if let Some(proj_id) = project_id {
        if let Ok(project_tokens) = store.list_project_twilio_auth_tokens(proj_id).await {
            for tok in project_tokens {
                if !tok.is_empty() && !auth_tokens.contains(&tok) {
                    auth_tokens.push(tok);
                }
            }
        }
    }
    if let Some(server_tok) = state
        .twilio_webhook_auth_token
        .as_deref()
        .filter(|s| !s.is_empty())
    {
        if !auth_tokens.iter().any(|t| t == server_tok) {
            auth_tokens.push(server_tok.to_owned());
        }
    }
    if let Ok(server_cfg) = store.load_server_telephony_config().await {
        if let Some(tok) = server_cfg.twilio_auth_token() {
            if !auth_tokens.iter().any(|t| t == tok) {
                auth_tokens.push(tok.to_owned());
            }
        }
    }
    auth_tokens
}

/// Whether Twilio signed a status or answering machine callback about a log of `project_id`'s,
/// made at a URL that carries the log's `token` (`findTwilioAccountThatSigned`): through the
/// server's own checks ([`NotificationRouterState::twilio_status_callback_checks`]), which log
/// and count a refusal for OneUptime Health, else against every candidate auth token. `Err` is
/// the answer to give when the accounts could not be read: Node's `next(err)`, a 500 Twilio
/// sends the callback again on.
#[allow(clippy::too_many_arguments)]
async fn is_twilio_status_callback_signed(
    state: &NotificationRouterState,
    store: &dyn stores::NotificationDataStore,
    callback: TwilioStatusCallback,
    log_id: &str,
    project_id: Option<&str>,
    token: &str,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
    params: &BTreeMap<String, Vec<String>>,
) -> Result<bool, Response> {
    if let Some(checks) = &state.twilio_status_callback_checks {
        // As posted, in order: Twilio signs every value of a parameter posted twice.
        let posted: Vec<(String, String)> =
            url::form_urlencoded::parse(body).into_owned().collect();
        return checks
            .is_signed(TwilioStatusCallbackRequest {
                callback,
                log_id,
                project_id,
                headers,
                original_url: uri.path_and_query().map_or(uri.path(), PathAndQuery::as_str),
                params: &posted,
                url_secrets: &[token],
            })
            .await
            .map_err(|err| {
                tracing::error!(error = %err, log_id, "the {} could not be checked", callback.kind());
                answers::unexplained_answer(&answers::request_id(headers))
            });
    }
    let auth_tokens = collect_twilio_candidate_auth_tokens(state, store, project_id).await;
    let urls = twilio_webhook_urls(&state.twilio_public_base_url, headers, uri);
    Ok(call_keypad::verify_any_twilio_auth_token(
        &auth_tokens,
        headers,
        &urls,
        params,
    ))
}

/// `POST /sms/status-callback/{sms_log_id}/{token}` (`API/SMS.ts`, `#13923`):
/// verifies the log's own per-message `statusCallbackToken` AND Twilio's signature
/// against the project's `ProjectCallSMSConfig` auth tokens or the server's auth token.
pub(super) async fn handle_sms_status_callback_per_log(
    State(state): State<Arc<NotificationRouterState>>,
    Path((sms_log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "sms log store not configured");
    };
    let log = match store.find_sms_log_for_callback(&sms_log_id).await {
        Ok(Some(row)) => row,
        Ok(None) | Err(_) => return json_error(StatusCode::FORBIDDEN, "invalid callback"),
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let params = parse_form_params(&body);
    match is_twilio_status_callback_signed(
        &state,
        store.as_ref(),
        TwilioStatusCallback::SmsStatus,
        &log.id,
        log.project_id.as_deref(),
        &token,
        &uri,
        &headers,
        &body,
        &params,
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => return json_error(StatusCode::FORBIDDEN, "invalid twilio signature"),
        Err(answer) => return answer,
    }

    let raw_status = params
        .get("MessageStatus")
        .or_else(|| params.get("SmsStatus"))
        .and_then(|v| v.first())
        .map(String::as_str)
        .unwrap_or("");
    let next_status = map_twilio_sms_status(raw_status);
    let error_code = params
        .get("ErrorCode")
        .and_then(|v| v.first())
        .map(String::as_str);
    let error_message = params
        .get("ErrorMessage")
        .and_then(|v| v.first())
        .map(String::as_str);

    if !is_stale_sms_status(log.status.as_deref(), next_status) {
        let moved = match store
            .move_sms_log_status(
                &log.id,
                log.status.as_deref(),
                next_status,
                error_message,
                error_code,
            )
            .await
        {
            Ok(moved) => moved,
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    sms_log_id = %log.id,
                    next_status,
                    "Failed to update SmsLog status from Twilio callback"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "failed to update sms log status",
                );
            }
        };
        // How it ended, for OneUptime Health > Delivery: once, by the callback that moved its
        // log into it, on the account its callback's address names (`recordDelivery`).
        if moved {
            crate::delivery_reports::count_sms_report(
                log.status.as_deref(),
                next_status,
                crate::delivery_reports::ReportedMessage {
                    provider: DeliveryProvider::Twilio,
                    config: crate::delivery_reports::provider_config_of_query(uri.query()),
                    is_on_call_page: log.user_on_call_log_timeline_id.is_some(),
                    project_id: log.project_id.as_deref(),
                    written_at: log.created_at,
                },
                crate::delivery_reports::twilio_reason(error_code),
            );
        }
        if let (Some(tid), Some((tl_status, tl_default))) = (
            log.user_on_call_log_timeline_id.as_deref(),
            alt_callbacks::timeline_outcome_for_sms_status(next_status),
        ) {
            let msg = error_message
                .filter(|s| !s.is_empty())
                .unwrap_or(tl_default);
            if let Err(err) = store
                .record_on_call_timeline_provider_report(tid, tl_status, msg)
                .await
            {
                tracing::warn!(
                    error = %err,
                    timeline_id = tid,
                    status = tl_status,
                    "Failed recording Twilio SMS provider report on on-call timeline"
                );
            }
        }
        if next_status == "Delivered" {
            if let Err(err) = store
                .record_server_sending_health(&ServerSendingOutcome::success(
                    ServerSendingChannel::Sms,
                ))
                .await
            {
                tracing::warn!(error = %err, "Failed recording SMS server sending health success");
            }
        } else if matches!(next_status, "Failed" | "Undelivered") {
            let msg = error_message
                .filter(|s| !s.is_empty())
                .unwrap_or("SMS delivery failed");
            if let Err(err) = store
                .record_server_sending_health(&ServerSendingOutcome::recipient_refusal(
                    ServerSendingChannel::Sms,
                    "",
                    msg,
                    error_code.map(str::to_owned),
                ))
                .await
            {
                tracing::warn!(error = %err, "Failed recording SMS server sending health failure");
            }
        }
    }

    (StatusCode::OK, Json(json!({}))).into_response()
}

/// `POST /call/status-callback/{call_log_id}/{token}` (`API/Call.ts`, `#13923`):
/// verifies the log's own per-call `statusCallbackToken` AND Twilio's signature.
pub(super) async fn handle_call_status_callback_per_log(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let log = match store.find_call_log_for_callback(&call_log_id).await {
        Ok(Some(row)) => row,
        Ok(None) | Err(_) => return json_error(StatusCode::FORBIDDEN, "invalid callback"),
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let params = parse_form_params(&body);
    match is_twilio_status_callback_signed(
        &state,
        store.as_ref(),
        TwilioStatusCallback::CallStatus,
        &log.id,
        log.project_id.as_deref(),
        &token,
        &uri,
        &headers,
        &body,
        &params,
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => return json_error(StatusCode::FORBIDDEN, "invalid twilio signature"),
        Err(answer) => return answer,
    }

    let raw_status = params
        .get("CallStatus")
        .and_then(|v| v.first())
        .map(String::as_str)
        .unwrap_or("");
    let next_status = map_twilio_call_status(raw_status);
    let error_code = params
        .get("ErrorCode")
        .and_then(|v| v.first())
        .map(String::as_str);

    // How the call ended, for OneUptime Health > Delivery (`recordCallEnd`): once a call, by its
    // status callback - a machine's answer written first by its answering machine callback is
    // an answered call too.
    let message = crate::delivery_reports::ReportedMessage {
        provider: DeliveryProvider::Twilio,
        config: crate::delivery_reports::provider_config_of_query(uri.query()),
        is_on_call_page: log.user_on_call_log_timeline_id.is_some(),
        project_id: log.project_id.as_deref(),
        written_at: log.created_at,
    };
    // How long the call lasted, in seconds, as Twilio says: what its answer's time leaves out.
    let lasted = params
        .get("CallDuration")
        .and_then(|v| v.first())
        .and_then(|seconds| seconds.trim().parse::<u64>().ok())
        .map(std::time::Duration::from_secs);
    if log.status.as_deref() == Some("Voicemail") {
        crate::delivery_reports::count_twilio_call_report("Voicemail", message, lasted);
    }
    if alt_callbacks::is_call_status_before_outcome(log.status.as_deref())
        || log.status.as_deref() == Some("Success")
    {
        if let Err(err) = store
            .update_call_log_status(&log.id, next_status, None, error_code)
            .await
        {
            tracing::warn!(
                error = %err,
                call_log_id = %log.id,
                next_status,
                "Failed to update CallLog status from Twilio callback"
            );
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to update call log status",
            );
        }
        crate::delivery_reports::count_twilio_call_report(next_status, message, lasted);
        if let (Some(tid), Some((tl_status, tl_default))) = (
            log.user_on_call_log_timeline_id.as_deref(),
            alt_callbacks::timeline_outcome_for_call_status(next_status),
        ) {
            if let Err(err) = store
                .record_on_call_timeline_provider_report(tid, tl_status, tl_default)
                .await
            {
                tracing::warn!(
                    error = %err,
                    timeline_id = tid,
                    status = tl_status,
                    "Failed recording Twilio call provider report on on-call timeline"
                );
            }
        }
        if next_status == "Success" {
            if let Err(err) = store
                .record_server_sending_health(&ServerSendingOutcome::success(
                    ServerSendingChannel::Call,
                ))
                .await
            {
                tracing::warn!(error = %err, "Failed recording call server sending health success");
            }
        } else if next_status == "Error" {
            if let Err(err) = store
                .record_server_sending_health(&ServerSendingOutcome::recipient_refusal(
                    ServerSendingChannel::Call,
                    "",
                    "Call failed",
                    error_code.map(str::to_owned),
                ))
                .await
            {
                tracing::warn!(error = %err, "Failed recording call server sending health failure");
            }
        }
    }

    (StatusCode::OK, Json(json!({}))).into_response()
}

/// `POST /call/amd-callback/{call_log_id}/{token}` (`API/Call.ts`, `#14455` Finding 3):
/// Twilio asynchronous Answering Machine Detection callback. Marks the call as `Voicemail`
/// and transitions an unacknowledged `UserOnCallLogTimeline` to `Not Answered`.
pub(super) async fn handle_call_amd_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let log = match store.find_call_log_for_callback(&call_log_id).await {
        Ok(Some(row)) => row,
        Ok(None) | Err(_) => return json_error(StatusCode::FORBIDDEN, "invalid callback"),
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let params = parse_form_params(&body);
    match is_twilio_status_callback_signed(
        &state,
        store.as_ref(),
        TwilioStatusCallback::CallAnsweringMachine,
        &log.id,
        log.project_id.as_deref(),
        &token,
        &uri,
        &headers,
        &body,
        &params,
    )
    .await
    {
        Ok(true) => {}
        Ok(false) => return json_error(StatusCode::FORBIDDEN, "invalid twilio signature"),
        Err(answer) => return answer,
    }

    let answered_by = params
        .get("AnsweredBy")
        .and_then(|v| v.first())
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    let is_machine = matches!(
        answered_by.as_str(),
        "machine_start" | "machine_end_beep" | "machine_end_silence" | "machine_end_other" | "fax"
    );
    if !is_machine {
        return (StatusCode::OK, Json(json!({}))).into_response();
    }

    if let Some(tid) = log.user_on_call_log_timeline_id.as_deref() {
        match store.is_on_call_timeline_acknowledged(tid).await {
            Ok(true) => return (StatusCode::OK, Json(json!({}))).into_response(),
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(
                    error = %err,
                    timeline_id = tid,
                    "Failed checking on-call timeline acknowledgement in AMD callback"
                );
            }
        }
    }

    let can_mark_voicemail = alt_callbacks::is_call_status_before_outcome(log.status.as_deref())
        || log.status.as_deref() == Some("Success");
    if can_mark_voicemail {
        let msg = format!("Call was answered by an answering machine ({answered_by}).");
        if let Err(err) = store
            .update_call_log_status(&log.id, "Voicemail", Some(&msg), None)
            .await
        {
            tracing::warn!(
                error = %err,
                call_log_id = %log.id,
                "Failed to update CallLog status to Voicemail in AMD callback"
            );
            return json_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "failed to update call log status",
            );
        }
        if let Some(tid) = log.user_on_call_log_timeline_id.as_deref() {
            if let Err(err) = store
                .record_on_call_timeline_provider_report(tid, "Not Answered", &msg)
                .await
            {
                tracing::warn!(
                    error = %err,
                    timeline_id = tid,
                    "Failed recording AMD Not Answered report on on-call timeline"
                );
            }
        }
    }

    (StatusCode::OK, Json(json!({}))).into_response()
}

/// Legacy single-segment Twilio delivery-status callback (`/{token}`).
pub(super) async fn handle_twilio_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path(token): Path<String>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(expected_token) = state.twilio_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "callback token not configured");
    };
    let Some(auth_token) = state.twilio_webhook_auth_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "twilio auth token not configured");
    };
    let sig = header_str(&headers, "x-twilio-signature").unwrap_or("");
    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    let params = parse_form_params(&body);
    if !verify_twilio_webhook_signature(
        auth_token,
        sig,
        &urls,
        &params,
        Some(expected_token),
        Some(&token),
    ) {
        return json_error(StatusCode::FORBIDDEN, "invalid twilio signature");
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /incoming-call/webhook`: delegates to policy-backed `/incoming-call/voice` when an
/// [`IncomingCallStore`] is configured, and otherwise rejects unsigned calls with `403`.
pub(super) async fn handle_incoming_call_webhook(
    State(state): State<Arc<NotificationRouterState>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if state.incoming_call_store.is_some() {
        return incoming_call::handle_incoming_call_voice(
            State(state),
            OriginalUri(uri),
            headers,
            body,
        )
        .await;
    }
    let Some(auth_token) = state.twilio_webhook_auth_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "twilio auth token not configured");
    };
    let sig = header_str(&headers, "x-twilio-signature").unwrap_or("");
    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    let params = parse_form_params(&body);
    if !verify_twilio_webhook_signature(auth_token, sig, &urls, &params, None, None) {
        return json_error(StatusCode::FORBIDDEN, "invalid twilio signature");
    }
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/xml; charset=utf-8")],
        incoming_call::generate_hangup_twiml(
            Some(incoming_call::DEFAULT_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE),
            None,
        ),
    )
        .into_response()
}

#[derive(Debug, Deserialize)]
struct GatewaySendRequest {
    event: CallAndSmsGatewayEvent,
    id: String,
    to: Option<String>,
    message: String,
    #[serde(default, alias = "isSensitive")]
    is_sensitive: bool,
    project: Option<(String, String)>,
    actions: Option<GatewayActionLinks>,
    #[serde(default, alias = "inLanguage")]
    in_language: Option<GatewayInLanguage>,
    #[serde(default, alias = "statusCallbackUrl")]
    status_callback_url: Option<String>,
}

pub(super) async fn handle_call_and_sms_gateway_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let req: GatewaySendRequest = match serde_json::from_value(body) {
        Ok(r) => r,
        Err(e) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                &format!("Invalid gateway request: {e}"),
                &request_id,
            );
        }
    };
    send_gateway_request(&state, req, &request_id).await
}

pub(super) async fn handle_call_and_sms_gateway_test(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let mut req: GatewaySendRequest = match serde_json::from_value(body) {
        Ok(r) => r,
        Err(e) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                &format!("Invalid gateway test request: {e}"),
                &request_id,
            );
        }
    };
    req.event = CallAndSmsGatewayEvent::Test;
    send_gateway_request(&state, req, &request_id).await
}

async fn send_gateway_request(
    state: &NotificationRouterState,
    req: GatewaySendRequest,
    request_id: &str,
) -> Response {
    let mut global_client: Option<CallAndSmsGatewayClient> = None;
    if state.gateway_client.is_none() {
        if let Some(store) = &state.data_store {
            if let Ok(server_cfg) = store.load_server_telephony_config().await {
                if let Some((url, secret)) = server_cfg.gateway_config() {
                    global_client = Some(CallAndSmsGatewayClient::new(url, secret));
                }
            }
        }
    }
    let client_ref = state.gateway_client.as_deref().or(global_client.as_ref());
    let Some(client) = client_ref else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Call and SMS gateway is not configured.",
            request_id,
        );
    };
    let input = GatewayPayloadInput {
        event: req.event,
        id: req.id,
        sent_at: Utc::now(),
        to: req.to,
        message: req.message,
        is_sensitive: req.is_sensitive,
        project: req.project,
        actions: req.actions,
        in_language: req.in_language,
        status_callback_url: req.status_callback_url,
    };
    let payload = build_call_and_sms_gateway_payload(&input);
    let outcome = client.send(req.event, &payload).await;
    if outcome.delivered {
        (StatusCode::OK, Json(outcome)).into_response()
    } else {
        (StatusCode::BAD_GATEWAY, Json(outcome)).into_response()
    }
}

fn map_gateway_sms_status(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "delivered" | "success" => Some("Delivered"),
        "undelivered" | "rejected" | "expired" => Some("Undelivered"),
        "failed" | "error" => Some("Failed"),
        "sent" | "queued" | "accepted" => Some("Sent"),
        _ => None,
    }
}

fn map_gateway_call_status(raw: &str) -> Option<&'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "completed" | "answered" | "success" => Some("Success"),
        "busy" => Some("Busy"),
        "no-answer" | "no_answer" | "missed" | "unanswered" | "timeout" => Some("Missed Call"),
        "voicemail" | "machine" => Some("Voicemail"),
        "failed" | "error" | "canceled" | "cancelled" => Some("Error"),
        "calling" | "ringing" | "in-progress" | "queued" => Some("Calling"),
        _ => None,
    }
}

async fn collect_gateway_candidate_secrets(
    state: &NotificationRouterState,
    store: &dyn stores::NotificationDataStore,
    project_id: Option<&str>,
) -> Vec<String> {
    let mut secrets = Vec::new();
    if let Some(client) = &state.gateway_client {
        if !client.secret.is_empty() {
            secrets.push(client.secret.clone());
        }
    }
    if let Ok(server_cfg) = store.load_server_telephony_config().await {
        if let Some((_, sec)) = server_cfg.gateway_config() {
            if !sec.is_empty() && !secrets.iter().any(|s| s == &sec) {
                secrets.push(sec);
            }
        }
    }
    if let Ok(configs) = store
        .list_call_sms_configs_by_provider(project_id, "CallAndSmsGateway")
        .await
    {
        for cfg in configs {
            if let Some(sec_json) = cfg.provider_secrets.as_deref() {
                if let Ok(parsed) = serde_json::from_str::<Value>(sec_json) {
                    for key in ["gatewaySecret", "sharedSecret", "secret"] {
                        if let Some(val) = parsed
                            .get(key)
                            .and_then(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            if !secrets.iter().any(|s| s == val) {
                                secrets.push(val.to_owned());
                            }
                        }
                    }
                }
            }
        }
    }
    secrets
}

/// `POST /call-and-sms-gateway/status-callback/{channel}/{log_id}/{token}` (`#14455` Finding 4):
/// Node's 3-part SMS & Call Gateway delivery report callback authenticated by per-log
/// `statusCallbackToken` AND `X-OneUptime-Signature` against project or server gateway secrets.
pub(super) async fn handle_gateway_status_callback_per_log(
    State(state): State<Arc<NotificationRouterState>>,
    Path((channel, log_id, token)): Path<(String, String, String)>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let channel_lower = channel.trim().to_ascii_lowercase();
    if channel_lower != "sms" && channel_lower != "call" {
        return json_error(StatusCode::BAD_REQUEST, "invalid gateway channel");
    }
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "gateway log store not configured");
    };
    let sig = header_str(&headers, "x-oneuptime-signature").unwrap_or("");
    let parsed = serde_json::from_slice::<Value>(&body).ok();
    let raw_status = parsed
        .as_ref()
        .and_then(|v| v.get("status").and_then(Value::as_str))
        .unwrap_or("");
    let status_message = parsed
        .as_ref()
        .and_then(|v| {
            v.get("statusMessage")
                .or_else(|| v.get("message"))
                .or_else(|| v.get("error"))
                .and_then(Value::as_str)
        })
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let error_code = parsed
        .as_ref()
        .and_then(|v| v.get("errorCode").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if channel_lower == "sms" {
        let Ok(Some(log)) = store.find_sms_log_for_callback(&log_id).await else {
            return (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
        };
        let Some(expected_token) = log.status_callback_token.as_deref() else {
            return json_error(StatusCode::FORBIDDEN, "invalid callback token");
        };
        let secrets =
            collect_gateway_candidate_secrets(&state, store.as_ref(), log.project_id.as_deref())
                .await;
        let authorized = !secrets.is_empty()
            && secrets
                .iter()
                .any(|sec| verify_gateway_status_callback(sec, sig, &body, expected_token, &token));
        if !authorized {
            return json_error(StatusCode::FORBIDDEN, "invalid gateway callback");
        }
        if let Some(next_status) = map_gateway_sms_status(raw_status) {
            if !is_stale_sms_status(log.status.as_deref(), next_status) {
                let default_msg = format!("Gateway reported SMS status: {next_status}.");
                let msg = status_message.unwrap_or(&default_msg);
                let moved = match store
                    .move_sms_log_status(
                        &log.id,
                        log.status.as_deref(),
                        next_status,
                        Some(msg),
                        error_code,
                    )
                    .await
                {
                    Ok(moved) => moved,
                    Err(err) => {
                        tracing::warn!(
                            error = %err,
                            sms_log_id = %log.id,
                            next_status,
                            "Failed to update SmsLog status from gateway delivery callback"
                        );
                        return json_error(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "failed to update sms log status",
                        );
                    }
                };
                // The server's own gateway's report, counted once (`recordDelivery`).
                if moved {
                    crate::delivery_reports::count_sms_report(
                        log.status.as_deref(),
                        next_status,
                        crate::delivery_reports::ReportedMessage {
                            provider: DeliveryProvider::SmsAndCallGateway,
                            config: DeliveryConfig::Server,
                            is_on_call_page: log.user_on_call_log_timeline_id.is_some(),
                            project_id: log.project_id.as_deref(),
                            written_at: log.created_at,
                        },
                        None,
                    );
                }
                if let (Some(tid), Some((tl_status, _))) = (
                    log.user_on_call_log_timeline_id.as_deref(),
                    alt_callbacks::timeline_outcome_for_sms_status(next_status),
                ) {
                    if let Err(err) = store
                        .record_on_call_timeline_provider_report(tid, tl_status, msg)
                        .await
                    {
                        tracing::warn!(
                            error = %err,
                            timeline_id = tid,
                            status = tl_status,
                            "Failed recording gateway SMS report on on-call timeline"
                        );
                    }
                }
                if next_status == "Delivered" {
                    if let Err(err) = store
                        .record_server_sending_health(&ServerSendingOutcome::success(
                            ServerSendingChannel::Sms,
                        ))
                        .await
                    {
                        tracing::warn!(
                            error = %err,
                            "Failed recording gateway SMS server sending health success"
                        );
                    }
                } else if matches!(next_status, "Failed" | "Undelivered") {
                    if let Err(err) = store
                        .record_server_sending_health(&ServerSendingOutcome::recipient_refusal(
                            ServerSendingChannel::Sms,
                            "",
                            msg,
                            error_code.map(str::to_owned),
                        ))
                        .await
                    {
                        tracing::warn!(
                            error = %err,
                            "Failed recording gateway SMS server sending health failure"
                        );
                    }
                }
            }
        }
        return (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    }

    let Ok(Some(log)) = store.find_call_log_for_callback(&log_id).await else {
        return (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    let secrets =
        collect_gateway_candidate_secrets(&state, store.as_ref(), log.project_id.as_deref()).await;
    let authorized = !secrets.is_empty()
        && secrets
            .iter()
            .any(|sec| verify_gateway_status_callback(sec, sig, &body, expected_token, &token));
    if !authorized {
        return json_error(StatusCode::FORBIDDEN, "invalid gateway callback");
    }
    if let Some(next_status) = map_gateway_call_status(raw_status) {
        if alt_callbacks::is_call_status_before_outcome(log.status.as_deref())
            || log.status.as_deref() == Some("Success")
        {
            let default_msg = format!("Gateway reported call status: {next_status}.");
            let msg = status_message.unwrap_or(&default_msg);
            if let Err(err) = store
                .update_call_log_status(&log.id, next_status, Some(msg), error_code)
                .await
            {
                tracing::warn!(
                    error = %err,
                    call_log_id = %log.id,
                    next_status,
                    "Failed to update CallLog status from gateway delivery callback"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "failed to update call log status",
                );
            }
            // How the call ended on the server's own gateway (`recordCallEnd`).
            crate::delivery_reports::count_call_report(
                next_status,
                crate::delivery_reports::ReportedMessage {
                    provider: DeliveryProvider::SmsAndCallGateway,
                    config: DeliveryConfig::Server,
                    is_on_call_page: log.user_on_call_log_timeline_id.is_some(),
                    project_id: log.project_id.as_deref(),
                    written_at: log.created_at,
                },
            );
            if let (Some(tid), Some((tl_status, _))) = (
                log.user_on_call_log_timeline_id.as_deref(),
                alt_callbacks::timeline_outcome_for_call_status(next_status),
            ) {
                if let Err(err) = store
                    .record_on_call_timeline_provider_report(tid, tl_status, msg)
                    .await
                {
                    tracing::warn!(
                        error = %err,
                        timeline_id = tid,
                        status = tl_status,
                        "Failed recording gateway call report on on-call timeline"
                    );
                }
            }
            if next_status == "Success" {
                if let Err(err) = store
                    .record_server_sending_health(&ServerSendingOutcome::success(
                        ServerSendingChannel::Call,
                    ))
                    .await
                {
                    tracing::warn!(
                        error = %err,
                        "Failed recording gateway call server sending health success"
                    );
                }
            } else if next_status == "Error" {
                if let Err(err) = store
                    .record_server_sending_health(&ServerSendingOutcome::recipient_refusal(
                        ServerSendingChannel::Call,
                        "",
                        msg,
                        error_code.map(str::to_owned),
                    ))
                    .await
                {
                    tracing::warn!(
                        error = %err,
                        "Failed recording gateway call server sending health failure"
                    );
                }
            }
        }
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// A Call & SMS Gateway status callback, held to the URL token and the gateway's
/// `X-OneUptime-Signature`; Node's `API/CallAndSmsGateway.ts` refuses a request
/// failing either with `403`.
pub(super) async fn handle_gateway_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path(token): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(expected_token) = state.gateway_callback_token.as_deref() else {
        return json_error(
            StatusCode::FORBIDDEN,
            "gateway callback token not configured",
        );
    };
    let Some(client) = &state.gateway_client else {
        return json_error(StatusCode::FORBIDDEN, "call and sms gateway not configured");
    };
    let sig = header_str(&headers, "x-oneuptime-signature").unwrap_or("");
    if !verify_gateway_status_callback(&client.secret, sig, &body, expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid gateway callback");
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

#[cfg(test)]
mod callback_gateway_unit_tests {
    use super::*;
    use crate::router::stores::{
        AttachPolicyPhoneNumber, CallLogCallbackRecord, NewCallLog, NewSmsLog, NewWorkspaceLog,
        NotificationDataStore, PolicyPhoneNumberRow, PolicyPhoneOwnerRecord, PreviewIncidentRecord,
        PreviewStatusPagesResult, ProjectCallSmsConfigRecord, SmsLogCallbackRecord,
        UserContactRecord, UserPushDeviceRecord,
    };
    use crate::sending_health::ServerSendingOutcome;
    use crate::telephony_config::{ServerGatewayConfig, ServerTelephonyConfig};
    use crate::voice_sms::compute_twilio_signature;
    use async_trait::async_trait;
    use axum::http::HeaderValue;
    use ou_crypto::hmac_sha256_hex;
    use ou_db_pg::DbError;
    use std::collections::BTreeMap;

    #[derive(Debug)]
    struct FaultyCallbackStore {
        fail_log_writes: bool,
        fail_aux_writes: bool,
    }

    #[async_trait]
    impl NotificationDataStore for FaultyCallbackStore {
        async fn find_call_sms_config(
            &self,
            _: &str,
        ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
            Ok(None)
        }
        async fn list_project_twilio_auth_tokens(&self, _: &str) -> Result<Vec<String>, DbError> {
            Ok(vec!["proj-tw-tok".to_owned()])
        }
        async fn list_call_sms_configs_by_provider(
            &self,
            _: Option<&str>,
            _: &str,
        ) -> Result<Vec<ProjectCallSmsConfigRecord>, DbError> {
            Ok(vec![ProjectCallSmsConfigRecord {
                id: "c1".to_owned(),
                project_id: "p1".to_owned(),
                provider_type: Some("Gateway".to_owned()),
                twilio_account_sid: None,
                twilio_auth_token: None,
                twilio_primary_phone_number: None,
                twilio_call_voice: None,
                provider_config: None,
                provider_secrets: Some(
                    json!({ "gatewaySecret": "gw-proj-sec", "sharedSecret": "gw-shared-sec" })
                        .to_string(),
                ),
            }])
        }
        async fn create_sms_log(&self, _: &NewSmsLog) -> Result<String, DbError> {
            Ok("sms-1".to_owned())
        }
        async fn find_sms_log_for_callback(
            &self,
            id: &str,
        ) -> Result<Option<SmsLogCallbackRecord>, DbError> {
            Ok(Some(SmsLogCallbackRecord {
                id: id.to_owned(),
                project_id: Some("p1".to_owned()),
                status: Some("Sent".to_owned()),
                status_callback_token: Some("cb-tok-1".to_owned()),
                user_on_call_log_timeline_id: Some("tl-1".to_owned()),
                created_at: None,
            }))
        }
        async fn update_sms_log_status(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<(), DbError> {
            if self.fail_log_writes {
                Err(DbError::Database("sms write err".to_owned()))
            } else {
                Ok(())
            }
        }
        async fn create_call_log(&self, _: &NewCallLog) -> Result<String, DbError> {
            Ok("call-1".to_owned())
        }
        async fn find_call_log_for_callback(
            &self,
            id: &str,
        ) -> Result<Option<CallLogCallbackRecord>, DbError> {
            Ok(Some(CallLogCallbackRecord {
                id: id.to_owned(),
                project_id: Some("p1".to_owned()),
                status: Some("Calling".to_owned()),
                status_callback_token: Some("cb-tok-1".to_owned()),
                user_on_call_log_timeline_id: Some("tl-1".to_owned()),
                created_at: None,
            }))
        }
        async fn update_call_log_status(
            &self,
            _: &str,
            _: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<(), DbError> {
            if self.fail_log_writes {
                Err(DbError::Database("call write err".to_owned()))
            } else {
                Ok(())
            }
        }
        async fn create_workspace_log(&self, _: &NewWorkspaceLog) -> Result<String, DbError> {
            Ok("w1".to_owned())
        }
        async fn find_user_contact(&self, _: &str) -> Result<Option<UserContactRecord>, DbError> {
            Ok(None)
        }
        async fn list_user_push_devices(
            &self,
            _: &str,
        ) -> Result<Vec<UserPushDeviceRecord>, DbError> {
            Ok(Vec::new())
        }
        async fn find_incoming_call_policy(
            &self,
            _: &str,
        ) -> Result<Option<PolicyPhoneOwnerRecord>, DbError> {
            Ok(None)
        }
        async fn is_phone_number_attached(&self, _: &str) -> Result<bool, DbError> {
            Ok(false)
        }
        async fn attach_policy_phone_number(
            &self,
            _: &AttachPolicyPhoneNumber<'_>,
        ) -> Result<String, DbError> {
            Ok("r1".to_owned())
        }
        async fn list_policy_phone_numbers(
            &self,
            _: &str,
        ) -> Result<Vec<PolicyPhoneNumberRow>, DbError> {
            Ok(Vec::new())
        }
        async fn delete_policy_phone_number(&self, _: &str) -> Result<(), DbError> {
            Ok(())
        }
        async fn clear_legacy_policy_phone_number(&self, _: &str) -> Result<(), DbError> {
            Ok(())
        }
        async fn find_preview_incident(
            &self,
            _: &str,
            _: &str,
            _: &ou_db_pg::InteractionProps,
        ) -> Result<Option<PreviewIncidentRecord>, DbError> {
            Ok(None)
        }
        async fn list_preview_status_pages(
            &self,
            _: &str,
            _: &[String],
            _: &[String],
            _: &str,
            _: &ou_db_pg::InteractionProps,
        ) -> Result<PreviewStatusPagesResult, DbError> {
            Ok(PreviewStatusPagesResult::default())
        }
        async fn load_server_telephony_config(&self) -> Result<ServerTelephonyConfig, DbError> {
            Ok(ServerTelephonyConfig {
                gateway: Some(ServerGatewayConfig {
                    url: "http://127.0.0.1:9".to_owned(),
                    secret: "gw-srv-sec".to_owned(),
                }),
                ..ServerTelephonyConfig::default()
            })
        }
        async fn record_on_call_timeline_provider_report(
            &self,
            _: &str,
            _: &str,
            _: &str,
        ) -> Result<bool, DbError> {
            if self.fail_aux_writes {
                Err(DbError::Database("timeline err".to_owned()))
            } else {
                Ok(true)
            }
        }
        async fn is_on_call_timeline_acknowledged(&self, _: &str) -> Result<bool, DbError> {
            if self.fail_aux_writes {
                Err(DbError::Database("ack check err".to_owned()))
            } else {
                Ok(false)
            }
        }
        async fn record_server_sending_health(
            &self,
            _: &ServerSendingOutcome,
        ) -> Result<(), DbError> {
            if self.fail_aux_writes {
                Err(DbError::Database("health err".to_owned()))
            } else {
                Ok(())
            }
        }
    }

    #[tokio::test]
    async fn status_mappers_and_callback_error_and_health_branches_execute_cleanly(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // Every status mapper arm
        assert_eq!(map_twilio_sms_status("queued"), "Queued");
        assert_eq!(map_twilio_sms_status("sending"), "Sending");
        assert_eq!(map_twilio_sms_status("failed"), "Failed");
        assert_eq!(map_twilio_sms_status("mystery"), "Sent");

        assert_eq!(map_twilio_call_status("no-answer"), "Missed Call");
        assert_eq!(map_twilio_call_status("failed"), "Error");
        assert_eq!(map_twilio_call_status("ringing"), "Calling");
        assert_eq!(map_twilio_call_status("mystery"), "Calling");

        assert_eq!(map_gateway_sms_status("undelivered"), Some("Undelivered"));
        assert_eq!(map_gateway_sms_status("sent"), Some("Sent"));
        assert_eq!(map_gateway_sms_status("other"), None);

        assert_eq!(map_gateway_call_status("completed"), Some("Success"));
        assert_eq!(map_gateway_call_status("busy"), Some("Busy"));
        assert_eq!(map_gateway_call_status("no-answer"), Some("Missed Call"));
        assert_eq!(map_gateway_call_status("failed"), Some("Error"));
        assert_eq!(map_gateway_call_status("ringing"), Some("Calling"));
        assert_eq!(map_gateway_call_status("other"), None);

        for (fail_log_writes, fail_aux_writes) in [(true, true), (false, true), (false, false)] {
            let mut state = NotificationRouterState::default();
            state.twilio_public_base_url = "https://oneuptime.test".to_owned();
            state.data_store = Some(Arc::new(FaultyCallbackStore {
                fail_log_writes,
                fail_aux_writes,
            }));
            let state = Arc::new(state);
            let expected_status = if fail_log_writes {
                StatusCode::INTERNAL_SERVER_ERROR
            } else {
                StatusCode::OK
            };

            // Signed Twilio SMS callback ("failed") -> updates SMS log, records timeline & health
            let sms_uri: axum::http::Uri =
                "/notification/sms/status-callback/sms-1/cb-tok-1".parse()?;
            let sms_url = "https://oneuptime.test/notification/sms/status-callback/sms-1/cb-tok-1";
            let sms_params = BTreeMap::from([
                ("MessageStatus".to_owned(), vec!["failed".to_owned()]),
                ("ErrorCode".to_owned(), vec!["30003".to_owned()]),
                ("ErrorMessage".to_owned(), vec!["Unreachable".to_owned()]),
            ]);
            let sms_sig = compute_twilio_signature("proj-tw-tok", sms_url, &sms_params);
            let mut sms_hdrs = HeaderMap::new();
            sms_hdrs.insert("x-twilio-signature", HeaderValue::from_str(&sms_sig)?);
            let r_sms = handle_sms_status_callback_per_log(
                State(Arc::clone(&state)),
                Path(("sms-1".to_owned(), "cb-tok-1".to_owned())),
                OriginalUri(sms_uri),
                sms_hdrs,
                Bytes::from("MessageStatus=failed&ErrorCode=30003&ErrorMessage=Unreachable"),
            )
            .await;
            assert_eq!(r_sms.status(), expected_status);

            // Signed Twilio Call callback ("failed")
            let call_uri: axum::http::Uri =
                "/notification/call/status-callback/call-1/cb-tok-1".parse()?;
            let call_url =
                "https://oneuptime.test/notification/call/status-callback/call-1/cb-tok-1";
            let call_params = BTreeMap::from([
                ("CallStatus".to_owned(), vec!["failed".to_owned()]),
                ("ErrorCode".to_owned(), vec!["31000".to_owned()]),
            ]);
            let call_sig = compute_twilio_signature("proj-tw-tok", call_url, &call_params);
            let mut call_hdrs = HeaderMap::new();
            call_hdrs.insert("x-twilio-signature", HeaderValue::from_str(&call_sig)?);
            let r_call = handle_call_status_callback_per_log(
                State(Arc::clone(&state)),
                Path(("call-1".to_owned(), "cb-tok-1".to_owned())),
                OriginalUri(call_uri),
                call_hdrs,
                Bytes::from("CallStatus=failed&ErrorCode=31000"),
            )
            .await;
            assert_eq!(r_call.status(), expected_status);

            // Signed Twilio AMD callback ("machine_start")
            let amd_uri: axum::http::Uri =
                "/notification/call/amd-callback/call-1/cb-tok-1".parse()?;
            let amd_url = "https://oneuptime.test/notification/call/amd-callback/call-1/cb-tok-1";
            let amd_params =
                BTreeMap::from([("AnsweredBy".to_owned(), vec!["machine_start".to_owned()])]);
            let amd_sig = compute_twilio_signature("proj-tw-tok", amd_url, &amd_params);
            let mut amd_hdrs = HeaderMap::new();
            amd_hdrs.insert("x-twilio-signature", HeaderValue::from_str(&amd_sig)?);
            let r_amd = handle_call_amd_callback(
                State(Arc::clone(&state)),
                Path(("call-1".to_owned(), "cb-tok-1".to_owned())),
                OriginalUri(amd_uri),
                amd_hdrs,
                Bytes::from("AnsweredBy=machine_start"),
            )
            .await;
            assert_eq!(r_amd.status(), expected_status);

            // Gateway delivery callbacks for SMS (delivered & failed) and Call (completed & failed)
            for (kind, status_str) in [
                ("sms", "delivered"),
                ("sms", "failed"),
                ("call", "completed"),
                ("call", "failed"),
            ] {
                let body_bytes = serde_json::to_vec(&json!({
                    "status": status_str,
                    "errorCode": "E1",
                    "errorMessage": "carrier note"
                }))?;
                let sig = format!("sha256={}", hmac_sha256_hex(b"gw-proj-sec", &body_bytes));
                let mut hdrs = HeaderMap::new();
                hdrs.insert("x-oneuptime-signature", HeaderValue::from_str(&sig)?);
                let resp = handle_gateway_status_callback_per_log(
                    State(Arc::clone(&state)),
                    Path((kind.to_owned(), "log-1".to_owned(), "cb-tok-1".to_owned())),
                    hdrs,
                    Bytes::from(body_bytes),
                )
                .await;
                assert_eq!(resp.status(), expected_status);
            }
        }
        Ok(())
    }
}
