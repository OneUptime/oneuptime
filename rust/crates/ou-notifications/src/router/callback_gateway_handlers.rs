//! Twilio status/AMD/incoming-call callbacks and Call & SMS Gateway send/test/callback handlers.

use super::alt_callbacks::{project_call_sms_config_to_alternative_config, provider_kind_db_name};
use super::provider_reports::{
    count_voicemail, not_taken, reported_call, reported_sms, take_call_report, take_machine_report,
    take_sms_report, take_voicemail, taken, ProviderReport,
};
use super::*;
use crate::delivery_reports::provider_config_of_query;
use crate::telephony_config::ServerTelephonyConfig;
use crate::voice_sms::{
    build_call_and_sms_gateway_payload, delivery_status_line, telephony_failure_reason,
    verify_gateway_status_callback, verify_twilio_webhook_signature, CallAndSmsGatewayClient,
    CallAndSmsGatewayEvent, CallEnd, GatewayActionLinks, GatewayInLanguage, GatewayPayloadInput,
    TelephonyError, TelephonyProviderKind, TwilioClient, VoicemailMessage,
};
use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, State};
use axum::http::uri::PathAndQuery;
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_db_pg::DbError;
use ou_delivery_ledger::{DeliveryConfig, DeliveryProvider};
use ou_wire::ExceptionCode;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

/// The status an SMS's log gets by what Twilio reports of it (`mapProviderStatusToSmsStatus`).
/// `None` for what says nothing of an SMS that was sent: `received`, `read`, or nothing at all.
fn twilio_sms_status(reported: &str) -> Option<&'static str> {
    match reported.trim().to_ascii_lowercase().as_str() {
        "accepted" | "scheduled" | "queued" | "sending" => Some("Sending"),
        "sent" => Some("Sent"),
        "delivered" | "partially_delivered" => Some("Delivered"),
        "undelivered" => Some("Undelivered"),
        "failed" | "canceled" => Some("Failed"),
        _ => None,
    }
}

/// How a call ended by what Twilio reports of it (`getCallOutcome`). `None` while it goes on.
fn twilio_call_end(reported: &str, seconds: Option<u64>) -> Option<CallEnd> {
    match reported.trim().to_ascii_lowercase().as_str() {
        "completed" => Some(CallEnd::Answered { seconds }),
        "busy" => Some(CallEnd::Busy),
        // Canceled: somebody ended it at Twilio before anybody answered.
        "no-answer" | "canceled" => Some(CallEnd::RangOut),
        "failed" => Some(CallEnd::NotConnected),
        _ => None,
    }
}

/// How a call ended that a machine answered, as Twilio says who did (`getAnsweredByOutcome`).
/// `None` for a person, and when Twilio could not tell. A message can be left once the greeting
/// is over.
fn end_by_machine(answered_by: &str) -> Option<CallEnd> {
    let voicemail = |is_message_left| Some(CallEnd::Voicemail { is_message_left });
    match answered_by.trim().to_ascii_lowercase().as_str() {
        "machine_end_beep" | "machine_end_silence" | "machine_end_other" => voicemail(None),
        "machine_start" => voicemail(Some(false)),
        "fax" => Some(CallEnd::Fax),
        _ => None,
    }
}

async fn collect_twilio_candidate_auth_tokens(
    state: &NotificationRouterState,
    store: &dyn stores::NotificationDataStore,
    project_id: Option<&str>,
) -> Result<Vec<String>, DbError> {
    let mut auth_tokens = Vec::new();
    if let Some(proj_id) = project_id {
        for tok in store.list_project_twilio_auth_tokens(proj_id).await? {
            if !tok.is_empty() && !auth_tokens.contains(&tok) {
                auth_tokens.push(tok);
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
    let server_cfg = store.load_server_telephony_config().await?;
    if let Some(tok) = server_cfg.twilio_auth_token() {
        if !auth_tokens.iter().any(|t| t == tok) {
            auth_tokens.push(tok.to_owned());
        }
    }
    Ok(auth_tokens)
}

/// A status or answering machine callback of Twilio's, at the address of its own message.
struct TwilioReport<'a> {
    callback: TwilioStatusCallback,
    log_id: &'a str,
    token: &'a str,
    uri: &'a Uri,
    headers: &'a HeaderMap,
    body: &'a Bytes,
    params: BTreeMap<String, Vec<String>>,
}

impl<'a> TwilioReport<'a> {
    fn new(
        callback: TwilioStatusCallback,
        (log_id, token): (&'a str, &'a str),
        (uri, headers, body): (&'a Uri, &'a HeaderMap, &'a Bytes),
    ) -> Self {
        Self {
            callback,
            log_id,
            token,
            uri,
            headers,
            body,
            params: parse_form_params(body),
        }
    }

    fn param(&self, name: &str) -> Option<&str> {
        self.params.get(name)?.first().map(String::as_str)
    }

    /// The same without what is around it, when that leaves anything.
    fn filled_param(&self, name: &str) -> Option<&str> {
        let value = self.param(name)?.trim();
        (!value.is_empty()).then_some(value)
    }

    /// What it reports of a message that is `status` now.
    fn of<'b>(&'b self, status: &'b str, message: &'b str) -> ProviderReport<'b> {
        ProviderReport {
            message: Some(message),
            error_code: self.filled_param("ErrorCode"),
            from: self.filled_param("From"),
            to: self.filled_param("To"),
            ..ProviderReport::new(status, DeliveryProvider::Twilio, self.config())
        }
    }

    /// The call's ID, when it is written as Twilio writes one: `CA` and 32 digits.
    fn call_sid(&self) -> Option<&str> {
        let sid = self.param("CallSid")?.trim();
        let digits = sid.strip_prefix("CA")?;
        let is_one = digits.len() == 32 && digits.bytes().all(|digit| digit.is_ascii_hexdigit());
        is_one.then_some(sid)
    }

    /// Whose account the message went out on, by the address Twilio was given.
    fn config(&self) -> DeliveryConfig {
        provider_config_of_query(self.uri.query())
    }

    /// The account that sends for `project_id` and signed it (`findTwilioAccountThatSigned`): by
    /// the server's own checks ([`NotificationRouterState::twilio_status_callback_checks`]), which
    /// log and count a refusal for OneUptime Health, else by every auth token there is. `Err` is
    /// the answer when none did, or when they could not be read.
    async fn signed(
        &self,
        state: &NotificationRouterState,
        store: &dyn NotificationDataStore,
        project_id: Option<&str>,
    ) -> Result<TwilioSigner, Response> {
        let Self { uri, headers, .. } = *self;
        let signer = if let Some(checks) = &state.twilio_status_callback_checks {
            // As posted, in order: Twilio signs every value of a parameter posted twice.
            let posted: Vec<(String, String)> = url::form_urlencoded::parse(self.body)
                .into_owned()
                .take(FORM_FIELD_LIMIT)
                .collect();
            let request = TwilioStatusCallbackRequest {
                callback: self.callback,
                log_id: self.log_id,
                project_id,
                headers,
                original_url: uri
                    .path_and_query()
                    .map_or(uri.path(), PathAndQuery::as_str),
                params: &posted,
                url_secrets: &[self.token],
            };
            let signer = checks.signed_by(request).await;
            signer.map_err(DbError::Database)
        } else {
            let tokens = collect_twilio_candidate_auth_tokens(state, store, project_id).await;
            let urls = twilio_webhook_urls(&state.twilio_public_base_url, headers, uri);
            let signs = |token: &String| {
                let token = std::slice::from_ref(token);
                call_keypad::verify_any_twilio_auth_token(token, headers, &urls, &self.params)
            };
            tokens.map(|tokens| {
                let auth_token = tokens.into_iter().find(signs)?;
                Some(TwilioSigner {
                    account_sid: self.filled_param("AccountSid").unwrap_or_default().into(),
                    auth_token,
                })
            })
        };
        match signer {
            Ok(Some(signer)) => Ok(signer),
            Ok(None) => Err(json_error(
                StatusCode::FORBIDDEN,
                "invalid twilio signature",
            )),
            Err(error) => Err(not_taken(headers, &error)),
        }
    }

    fn answer(&self, taken: Result<(), DbError>) -> Result<Response, Response> {
        taken
            .map(|()| (StatusCode::OK, Json(json!({}))).into_response())
            .map_err(|error| not_taken(self.headers, &error))
    }
}

/// `POST /sms/status-callback/{sms_log_id}/{token}` (`API/SMS.ts`, `#13923`): what Twilio reports
/// of an SMS, at an address that has a token of the SMS's own.
pub(super) async fn handle_sms_status_callback_per_log(
    State(state): State<Arc<NotificationRouterState>>,
    Path((sms_log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (store, log) = reported_sms(&state, &headers, &sms_log_id, &token).await?;
    let posted = TwilioReport::new(
        TwilioStatusCallback::SmsStatus,
        (&log.id, &token),
        (&uri, &headers, &body),
    );
    let project = log.project_id.as_deref();
    posted.signed(&state, store, project).await?;

    let status = posted.param("MessageStatus");
    let status = status.or_else(|| posted.param("SmsStatus"));
    let Some(status) = twilio_sms_status(status.unwrap_or_default()) else {
        return posted.answer(Ok(()));
    };
    let error_code = posted.filled_param("ErrorCode");
    let message = delivery_status_line(status, posted.param("MessageSid"), error_code);
    let report = posted.of(status, &message);
    posted.answer(take_sms_report(store, &log, &report).await)
}

/// `POST /call/status-callback/{call_log_id}/{token}` (`API/Call.ts`, `#13923`): the same for a
/// call.
pub(super) async fn handle_call_status_callback_per_log(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (store, log) = reported_call(&state, &headers, &call_log_id, &token).await?;
    let posted = TwilioReport::new(
        TwilioStatusCallback::CallStatus,
        (&log.id, &token),
        (&uri, &headers, &body),
    );
    let project = log.project_id.as_deref();
    posted.signed(&state, store, project).await?;

    let lasted = posted.param("CallDuration");
    let lasted = lasted.and_then(|seconds| seconds.trim().parse::<u64>().ok());
    let reported = posted.param("CallStatus").unwrap_or_default();
    let Some(end) = twilio_call_end(reported, lasted) else {
        return posted.answer(Ok(()));
    };
    let message = end.line(posted.call_sid());
    let report = ProviderReport {
        lasted: lasted.map(Duration::from_secs),
        ..posted.of(end.log_status(), &message)
    };
    if log.status.as_deref() == Some("Voicemail") {
        count_voicemail(&log, &report);
    }
    posted.answer(take_call_report(store, &log, &report).await)
}

/// `POST /call/amd-callback/{call_log_id}/{token}` (`API/Call.ts`, `#14455` Finding 3): what
/// Twilio heard answer a call. A machine: the call is `Voicemail`, and its page `Not Answered`,
/// unless the person answered the page before. Voicemail whose greeting is over gets a short
/// message, and the call ends with it.
pub(super) async fn handle_call_amd_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (store, log) = reported_call(&state, &headers, &call_log_id, &token).await?;
    let posted = TwilioReport::new(
        TwilioStatusCallback::CallAnsweringMachine,
        (&log.id, &token),
        (&uri, &headers, &body),
    );
    let project = log.project_id.as_deref();
    let signer = posted.signed(&state, store, project).await?;

    let Some(end) = end_by_machine(posted.param("AnsweredBy").unwrap_or_default()) else {
        return posted.answer(Ok(()));
    };
    let call_id = posted.call_sid();
    // Twilio is asked for a call of an account of its own by the call's ID.
    let asked_for = call_id.filter(|_| !signer.account_sid.is_empty());
    let end = match end {
        CallEnd::Voicemail { .. } if asked_for.is_none() => CallEnd::Voicemail {
            is_message_left: Some(false),
        },
        end => end,
    };
    let message = end.line(call_id);
    let report = posted.of(end.log_status(), &message);
    let is_taken = match (end, asked_for) {
        (
            CallEnd::Voicemail {
                is_message_left: None,
            },
            Some(call_id),
        ) => leave_voicemail_message(&state, store, &log, &report, (call_id, signer)).await,
        _ => take_machine_report(store, &log, &report).await,
    };
    posted.answer(is_taken)
}

/// Leaves the message that was kept as the call was placed on the voicemail that answered it, and
/// writes whether it was left. The account the call went out on signed the report, and has the
/// call say the message.
async fn leave_voicemail_message(
    state: &NotificationRouterState,
    store: &dyn NotificationDataStore,
    log: &CallLogCallbackRecord,
    report: &ProviderReport<'_>,
    (call_id, account): (&str, TwilioSigner),
) -> Result<(), DbError> {
    let kept = store.find_call_log_call_data(&log.id).await?;
    let message = VoicemailMessage::of_log(kept.as_ref());
    let twilio = match &state.twilio_client {
        Some(stand_in) if stand_in.account_sid == account.account_sid => Arc::clone(stand_in),
        _ => Arc::new(TwilioClient::new(
            account.account_sid,
            account.auth_token,
            String::new(),
            state.twilio_api_base_url_override.clone(),
        )),
    };
    let leave = async {
        let Err(error) = twilio.leave_message(call_id, &message).await else {
            return Some(true);
        };
        // Without Twilio's own words, which can name the account.
        let why = telephony_failure_reason(&error);
        tracing::warn!(call_log_id = %log.id, ?why, "Twilio left no message on the voicemail that answered a call.");
        // It may have taken one that it did not answer.
        let is_known = !matches!(error, TelephonyError::Transport(_));
        is_known.then_some(false)
    };
    take_voicemail(store, log, report, call_id, leave).await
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
            GreetingSpeech::NO_VOICE_CHOSEN,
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
    let server = match (&state.gateway_client, &state.data_store) {
        (None, Some(store)) => match store.load_server_telephony_config().await {
            Ok(server) => server,
            Err(error) => return answers::db_error_answer(&error, request_id),
        },
        _ => ServerTelephonyConfig::default(),
    };
    let gateway = match req.event {
        CallAndSmsGatewayEvent::Sms => server.gateway_config(false),
        CallAndSmsGatewayEvent::Call => server.gateway_config(true),
        CallAndSmsGatewayEvent::Test => server.any_gateway(),
    };
    let gateway = gateway.map(|(url, secret)| CallAndSmsGatewayClient::new(url, secret));
    let Some(client) = state.gateway_client.as_deref().or(gateway.as_ref()) else {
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

/// Whether a gateway signed a report about a message of `project_id`: one of the server's, or one
/// of the project's (Node `getCandidateGatewaySecrets`). `Err` is the answer when it did not, or
/// when the gateways could not be read.
async fn signed_by_gateway(
    state: &NotificationRouterState,
    store: &dyn stores::NotificationDataStore,
    headers: &HeaderMap,
    project_id: Option<&str>,
    is_signed_with: impl Fn(&str) -> bool,
) -> Result<(), Response> {
    let could_not_read = |error: DbError| not_taken(headers, &error);
    let stand_in = state.gateway_client.iter();
    let mut secrets: Vec<String> = stand_in.map(|gateway| gateway.secret.clone()).collect();
    let server = store.load_server_telephony_config().await;
    secrets.extend(server.map_err(could_not_read)?.gateway_secrets);
    if project_id.is_some() {
        let gateway = provider_kind_db_name(TelephonyProviderKind::Gateway);
        let configs = store
            .list_call_sms_configs_by_provider(project_id, gateway)
            .await
            .map_err(could_not_read)?;
        let gateways = configs
            .iter()
            .filter_map(project_call_sms_config_to_alternative_config);
        secrets.extend(gateways.map(|gateway| gateway.api_key));
    }
    let is_signed = secrets
        .iter()
        .any(|secret| !secret.is_empty() && is_signed_with(secret));
    if is_signed {
        Ok(())
    } else {
        Err(json_error(
            StatusCode::FORBIDDEN,
            "invalid gateway callback",
        ))
    }
}

/// `POST /call-and-sms-gateway/status-callback/{channel}/{log_id}/{token}` (`#14455` Finding 4):
/// what a gateway reports of an SMS or a call, with the token of the message's own and signed with
/// the secret of the project's gateway or of the server's.
pub(super) async fn handle_gateway_status_callback_per_log(
    State(state): State<Arc<NotificationRouterState>>,
    Path((channel, log_id, token)): Path<(String, String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    // Whose gateway reports: what a project's own does says nothing about the server's.
    let config = provider_config_of_query(uri.query());
    let sig = header_str(&headers, "x-oneuptime-signature").unwrap_or("");
    let is_signed_with =
        |secret: &str| verify_gateway_status_callback(secret, sig, &body, &token, &token);
    let posted = serde_json::from_slice::<Value>(&body).unwrap_or_default();
    let text = |name: &str| posted.get(name).and_then(Value::as_str);
    let raw_status = text("status").unwrap_or("");
    let message = text("statusMessage")
        .or_else(|| text("message"))
        .or_else(|| text("error"));
    let message = message.map(str::trim).filter(|said| !said.is_empty());
    let error_code = text("errorCode").map(str::trim);
    let error_code = error_code.filter(|code| !code.is_empty());
    let gateway = DeliveryProvider::SmsAndCallGateway;

    let written = match channel.trim().to_ascii_lowercase().as_str() {
        "sms" => {
            let (store, log) = reported_sms(&state, &headers, &log_id, &token).await?;
            let project = log.project_id.as_deref();
            signed_by_gateway(&state, store, &headers, project, is_signed_with).await?;
            match map_gateway_sms_status(raw_status) {
                Some(status) => {
                    let report = ProviderReport {
                        message,
                        error_code,
                        ..ProviderReport::new(status, gateway, config)
                    };
                    take_sms_report(store, &log, &report).await
                }
                None => Ok(()),
            }
        }
        "call" => {
            let (store, log) = reported_call(&state, &headers, &log_id, &token).await?;
            let project = log.project_id.as_deref();
            signed_by_gateway(&state, store, &headers, project, is_signed_with).await?;
            match map_gateway_call_status(raw_status) {
                Some(status) => {
                    let report = ProviderReport {
                        message,
                        error_code,
                        ..ProviderReport::new(status, gateway, config)
                    };
                    take_call_report(store, &log, &report).await
                }
                None => Ok(()),
            }
        }
        _ => {
            return Err(json_error(
                StatusCode::BAD_REQUEST,
                "invalid gateway channel",
            ))
        }
    };
    written
        .map(|()| taken())
        .map_err(|error| not_taken(&headers, &error))
}

#[cfg(test)]
mod callback_gateway_unit_tests {
    use super::*;

    /// Each of Twilio's: https://www.twilio.com/docs/voice/api/call-resource#call-status-values
    /// and https://www.twilio.com/docs/voice/answering-machine-detection.
    #[test]
    fn a_call_ends_as_twilio_says_and_not_before() {
        for (reported, end) in [
            ("queued", None),
            ("initiated", None),
            ("ringing", None),
            ("in-progress", None),
            ("completed", Some(CallEnd::Answered { seconds: Some(9) })),
            ("Busy", Some(CallEnd::Busy)),
            ("no-answer", Some(CallEnd::RangOut)),
            ("canceled", Some(CallEnd::RangOut)),
            ("failed", Some(CallEnd::NotConnected)),
            ("mystery", None),
            ("", None),
        ] {
            assert_eq!(twilio_call_end(reported, Some(9)), end, "{reported}");
        }
        let voicemail = |is_message_left| Some(CallEnd::Voicemail { is_message_left });
        for (answered_by, end) in [
            ("human", None),
            ("unknown", None),
            // Over its greeting nothing is said.
            ("machine_start", voicemail(Some(false))),
            ("machine_end_beep", voicemail(None)),
            ("machine_end_silence", voicemail(None)),
            ("machine_end_other", voicemail(None)),
            (" FAX ", Some(CallEnd::Fax)),
            ("", None),
        ] {
            assert_eq!(end_by_machine(answered_by), end, "{answered_by}");
        }
    }

    #[test]
    fn status_mappers_cover_every_gateway_status() {
        assert_eq!(map_gateway_sms_status("undelivered"), Some("Undelivered"));
        assert_eq!(map_gateway_sms_status("sent"), Some("Sent"));
        assert_eq!(map_gateway_sms_status("other"), None);

        assert_eq!(map_gateway_call_status("completed"), Some("Success"));
        assert_eq!(map_gateway_call_status("busy"), Some("Busy"));
        assert_eq!(map_gateway_call_status("no-answer"), Some("Missed Call"));
        assert_eq!(map_gateway_call_status("failed"), Some("Error"));
        assert_eq!(map_gateway_call_status("ringing"), Some("Calling"));
        assert_eq!(map_gateway_call_status("other"), None);
    }
}
