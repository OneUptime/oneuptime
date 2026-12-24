//! Incoming call webhook field extraction and Axum voice/dial-status handlers.

use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, TimeDelta, Utc};
use ou_db_pg::DbError;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

use super::call::Call;
use super::formats::{is_bare_digits, with_leading_plus};
use super::patience::Patience;
use super::webhook_auth::Webhook;
use super::*;
use crate::missed_calls::{CallEnd, POLICY_IS_DISABLED};
use crate::router::alt_callbacks::provider_kind_of;
use crate::router::stores::ProjectCallSmsConfigRecord;
use crate::router::{parse_form_params, twilio_webhook_urls, NotificationRouterState};

fn plain_status(status: StatusCode, body: &'static str) -> Response {
    (status, body).into_response()
}

/// Why the next steps of a call are not worked out.
enum Stopped {
    /// There are none: this is the answer.
    With(Response),
    /// The database did not answer for as long as a caller can wait.
    Database(DbError),
}

impl From<DbError> for Stopped {
    fn from(error: DbError) -> Self {
        Self::Database(error)
    }
}

fn refused(status: StatusCode, body: &'static str) -> Stopped {
    Stopped::With(plain_status(status, body))
}

fn answer_to(steps: Result<Response, Stopped>) -> Response {
    match steps {
        Ok(answer) | Err(Stopped::With(answer)) => answer,
        Err(Stopped::Database(error)) => {
            tracing::error!(
                "A phone call could not be put through, because the database did not answer: {error}"
            );
            plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error")
        }
    }
}

pub(super) fn first_param<'a>(
    params: &'a BTreeMap<String, Vec<String>>,
    keys: &[&str],
) -> Option<&'a str> {
    for key in keys {
        if let Some(val) = params
            .get(*key)
            .and_then(|v| v.first())
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
        {
            return Some(val);
        }
    }
    None
}

/// Extracted incoming call webhook fields normalized across Twilio/Plivo (form-encoded),
/// Telnyx (JSON `data.payload`), and Vonage (JSON or form).
#[derive(Debug, Clone, Default)]
pub struct IncomingCallWebhookFields {
    pub called_phone: Option<String>,
    pub caller_phone: Option<String>,
    pub provider_call_id: Option<String>,
    pub dial_call_status: Option<String>,
    pub call_status: Option<String>,
    pub dial_duration_secs: Option<i32>,
}

/// Parses incoming-call webhook fields from either URL-encoded form parameters (Twilio, Plivo)
/// or JSON payloads (Telnyx Call Control, Vonage Voice, SIP Voice Gateway).
pub fn extract_incoming_call_fields(
    body: &[u8],
    params: &BTreeMap<String, Vec<String>>,
) -> IncomingCallWebhookFields {
    let mut fields = IncomingCallWebhookFields {
        called_phone: first_param(params, &["To", "Called", "to"]).map(str::to_owned),
        caller_phone: first_param(params, &["From", "Caller", "from"]).map(str::to_owned),
        provider_call_id: first_param(
            params,
            &[
                "CallSid",
                "callSid",
                "call_control_id",
                "CallUUID",
                "ALegUUID",
                "uuid",
            ],
        )
        .map(str::to_owned),
        dial_call_status: first_param(
            params,
            &[
                "DialCallStatus",
                "dialCallStatus",
                "DialBLegStatus",
                "status",
            ],
        )
        .map(str::to_owned),
        call_status: first_param(
            params,
            &["CallStatus", "callStatus", "CallStatus", "status"],
        )
        .map(str::to_owned),
        dial_duration_secs: first_param(
            params,
            &[
                "DialCallDuration",
                "dialCallDuration",
                "DialBLegDuration",
                "duration",
            ],
        )
        .and_then(|s| s.parse::<i32>().ok()),
    };

    if fields.called_phone.is_none() || fields.provider_call_id.is_none() {
        if let Ok(json_val) = serde_json::from_slice::<Value>(body) {
            // Telnyx Call Control nests fields under `data.payload`; Vonage & SIP place them at top level.
            let payload = json_val
                .get("data")
                .and_then(|d| d.get("payload"))
                .unwrap_or(&json_val);
            let read_str = |obj: &Value, keys: &[&str]| -> Option<String> {
                keys.iter().find_map(|k| {
                    obj.get(*k)
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned)
                })
            };
            if fields.called_phone.is_none() {
                fields.called_phone = read_str(payload, &["to", "To", "called", "destination"]);
            }
            if fields.caller_phone.is_none() {
                fields.caller_phone = read_str(payload, &["from", "From", "caller"]);
            }
            if fields.provider_call_id.is_none() {
                fields.provider_call_id = read_str(
                    payload,
                    &[
                        "call_control_id",
                        "call_leg_id",
                        "uuid",
                        "conversation_uuid",
                        "call_id",
                        // The SIP voice gateway's (`parseIncomingCallWebhook`).
                        "callId",
                        "CallSid",
                    ],
                );
            }
            if fields.dial_call_status.is_none() {
                fields.dial_call_status = read_str(
                    payload,
                    &["dial_call_status", "hangup_cause", "status", "state"],
                );
            }
            if fields.call_status.is_none() {
                fields.call_status = read_str(payload, &["status", "state"])
                    .or_else(|| read_str(&json_val, &["status"]));
            }
            if fields.dial_duration_secs.is_none() {
                fields.dial_duration_secs = payload.get("duration").and_then(|v| {
                    v.as_i64()
                        .map(|n| n as i32)
                        .or_else(|| v.as_str().and_then(|s| s.parse::<i32>().ok()))
                });
            }
        }
    }

    fields
}

/// What a route answers for a number whose configuration cannot be used.
struct Unusable {
    /// Neither the number nor its policy names one.
    not_named: &'static str,
    /// The one it names is gone, or takes no calls.
    not_found: &'static str,
}

const NEW_CALL: Unusable = Unusable {
    not_named: "Policy not configured correctly",
    not_found: "Twilio configuration not found",
};

const DIALLED_CALL: Unusable = Unusable {
    not_named: "Configuration error",
    not_found: "Configuration error",
};

/// The configuration the called number was set up with, once it is certain that its provider
/// sent `webhook`; else what the sender is answered. No other account stands in for it.
async fn config_that_signed(
    webhook: &Webhook<'_>,
    store: &dyn IncomingCallStore,
    patience: Patience,
    config_id: Option<&str>,
    unusable: &Unusable,
) -> Result<ProjectCallSmsConfigRecord, Stopped> {
    let Some(config_id) = config_id else {
        return Err(refused(StatusCode::BAD_REQUEST, unusable.not_named));
    };
    let config = patience
        .again(|| store.find_call_sms_config(config_id))
        .await?;
    let Some(config) = config else {
        return Err(refused(StatusCode::BAD_REQUEST, unusable.not_found));
    };
    if let Err(reason) = webhook.check(&config, Utc::now().timestamp()) {
        tracing::warn!(
            config_id,
            project_id = %config.project_id,
            provider = ?provider_kind_of(&config),
            "Incoming call webhook refused: {reason}"
        );
        return Err(refused(StatusCode::FORBIDDEN, "Forbidden"));
    }
    Ok(config)
}

/// For how long after the end of a call its provider may still ask about it, because the answer
/// did not arrive.
const ASKS_AGAIN_FOR: TimeDelta = TimeDelta::minutes(2);
/// For how long the SIP voice gateway tells of a call OneUptime did not answer for: a day, and a
/// little more.
const REPORTS_FOR: TimeDelta = TimeDelta::hours(25);

/// The time `field` of what the SIP voice gateway tells OneUptime later, because it did not answer
/// then. A clock that is wrong is not believed.
fn time_of(
    answer: &IncomingCallAnswerFormat,
    body: &[u8],
    field: &str,
    now: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    if !matches!(answer, IncomingCallAnswerFormat::SipGatewayActions { .. }) {
        return None;
    }
    let report: Value = serde_json::from_slice(body).ok()?;
    let time = DateTime::parse_from_rfc3339(report.get(field)?.as_str()?).ok()?;
    Some(time.to_utc().clamp(now - REPORTS_FOR, now))
}

/// `POST /incoming-call/voice` — handles a new incoming phone call routed by policy.
pub(crate) async fn handle_incoming_call_voice(
    State(state): State<Arc<NotificationRouterState>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    answer_to(new_call(state, &uri, &headers, &body).await)
}

/// `POST /incoming-call/ended` — the provider says that a call is over. When its caller hung up
/// while a text was read to them, nothing else says so: no phone was ringing.
pub(crate) async fn handle_incoming_call_ended(
    State(state): State<Arc<NotificationRouterState>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    answer_to(call_ended(&state, &uri, &headers, &body).await)
}

async fn call_ended(
    state: &NotificationRouterState,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Response, Stopped> {
    let known = KnownCall::of(state, uri, headers, body).await?;
    if known.is_over() {
        known.end().await?;
    }
    Ok(StatusCode::OK.into_response())
}

/// What a provider says of a call to the number of a policy, once it is certain that the provider
/// says it.
struct KnownCall {
    store: Arc<dyn IncomingCallStore>,
    patience: Patience,
    fields: IncomingCallWebhookFields,
    /// The number called, as the policy's is kept.
    routing_phone: String,
    policy: IncomingCallPolicyRecord,
    answer: IncomingCallAnswerFormat,
}

impl KnownCall {
    async fn of(
        state: &NotificationRouterState,
        uri: &Uri,
        headers: &HeaderMap,
        body: &[u8],
    ) -> Result<Self, Stopped> {
        let params = parse_form_params(body);
        let fields = extract_incoming_call_fields(body, &params);
        let Some(called_phone) = fields.called_phone.as_deref() else {
            return Err(refused(StatusCode::BAD_REQUEST, "Bad Request"));
        };
        let Some(store) = state.incoming_call_store.clone() else {
            return Err(refused(StatusCode::BAD_REQUEST, "Configuration error"));
        };
        let patience = Patience::from_now();

        // Vonage and Plivo name the number called by its digits alone, without the `+` it was
        // bought and is kept with: the policy is found by either.
        let mut routing_phone = called_phone.to_owned();
        let mut found = patience
            .again(|| store.find_policy_by_phone(called_phone))
            .await?;
        if found.is_none() && is_bare_digits(called_phone) {
            routing_phone = with_leading_plus(called_phone);
            found = patience
                .again(|| store.find_policy_by_phone(&routing_phone))
                .await?;
        }
        let Some((policy, config_id)) = found else {
            return Err(refused(StatusCode::NOT_FOUND, "Policy not found"));
        };

        let urls = twilio_webhook_urls(&state.twilio_public_base_url, headers, uri);
        let webhook = Webhook {
            headers,
            urls: &urls,
            params: &params,
            body,
        };
        let config_id = config_id.as_deref();
        let config =
            config_that_signed(&webhook, store.as_ref(), patience, config_id, &NEW_CALL).await?;
        Ok(Self {
            answer: IncomingCallAnswerFormat::of(&config),
            store,
            patience,
            fields,
            routing_phone,
            policy,
        })
    }

    /// Whether the provider says that the call is over. One that comes in rings.
    fn is_over(&self) -> bool {
        let status = self.fields.call_status.as_deref().unwrap_or_default();
        matches!(
            status.to_ascii_lowercase().as_str(),
            "completed"
                | "busy"
                | "failed"
                | "rejected"
                | "no-answer"
                | "timeout"
                | "unanswered"
                | "cancel"
                | "canceled"
                | "cancelled"
        )
    }

    /// Has the log of the call end.
    async fn end(&self) -> Result<(), DbError> {
        let Some(call_id) = &self.fields.provider_call_id else {
            return Ok(());
        };
        let end = CallEnd {
            incoming_call_policy_id: parse_uuid(&self.policy.id)?,
            call_provider_call_id: call_id.clone(),
            ended_at: Utc::now(),
        };
        self.patience.again(|| self.store.end_call(&end)).await
    }
}

async fn new_call(
    state: Arc<NotificationRouterState>,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Response, Stopped> {
    let known = KnownCall::of(&state, uri, headers, body).await?;
    if known.is_over() {
        // Vonage says so here, and Plivo when its application names no other address for it.
        known.end().await?;
        return Ok(known.answer.hangup(None, None));
    }
    let KnownCall {
        store,
        patience,
        fields,
        routing_phone,
        policy,
        answer,
    } = known;
    let caller_phone = fields.caller_phone.unwrap_or_else(|| "unknown".to_owned());
    // The caller's number with its `+`, as Node logged Vonage's and Plivo's
    // (`parseIncomingCallWebhook`).
    let caller_phone = if answer.names_numbers_without_plus() && caller_phone != "unknown" {
        with_leading_plus(&caller_phone)
    } else {
        caller_phone
    };

    let now = Utc::now();
    let missed_at = time_of(&answer, body, "missedAt", now);
    let asked_for = if missed_at.is_some() {
        REPORTS_FOR
    } else {
        ASKS_AGAIN_FOR
    };
    let new_log = NewIncomingCallLog {
        id: Uuid::new_v4(),
        project_id: policy.project_id.clone(),
        incoming_call_policy_id: policy.id.clone(),
        caller_phone_number: caller_phone,
        routing_phone_number: routing_phone,
        call_provider_call_id: fields.provider_call_id.unwrap_or_default(),
        started_at: missed_at.unwrap_or(now),
        same_call_ended_after: now - asked_for,
    };
    let log = patience
        .again(|| store.find_or_create_call_log(&new_log))
        .await?;
    let call = Call {
        state,
        store,
        patience,
        answer,
        policy,
        log,
    };
    if call.log.ended_at.is_none() {
        if !call.policy.is_enabled {
            call.end(IncomingCallLogPatch {
                status: Some("Failed".to_owned()),
                status_message: Some(POLICY_IS_DISABLED.to_owned()),
                ended_at: Some(missed_at.unwrap_or(now)),
                ..IncomingCallLogPatch::default()
            })
            .await?;
        } else if let Some(missed_at) = missed_at {
            let why = "OneUptime could not be reached when the call came in.";
            return Ok(call.was_missed(missed_at, why).await?);
        }
    }
    if missed_at.is_some() {
        // Told a second time. Nobody is on the line to hear anything.
        return Ok(call.hang_up());
    }
    Ok(call.begin().await?)
}

#[derive(Debug, Deserialize)]
pub(crate) struct DialStatusQuery {
    #[serde(rename = "callLogId")]
    call_log_id: Option<String>,
    #[serde(rename = "callLogItemId", alias = "itemId")]
    call_log_item_id: Option<String>,
}

/// `POST /incoming-call/dial-status/{callLogId}/{callLogItemId}` — handles dial completion,
/// escalation to the next rule, policy repetition, or final missed-call hangup.
pub(crate) async fn handle_incoming_call_dial_status_path(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, call_log_item_id)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let steps = dialled_call(
        state,
        &call_log_id,
        &call_log_item_id,
        &uri,
        &headers,
        &body,
    );
    answer_to(steps.await)
}

/// `POST /incoming-call/dial-status?callLogId=...&callLogItemId=...` query-parameter variant.
pub(crate) async fn handle_incoming_call_dial_status_query(
    State(state): State<Arc<NotificationRouterState>>,
    Query(q): Query<DialStatusQuery>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let (Some(call_log_id), Some(call_log_item_id)) = (q.call_log_id, q.call_log_item_id) else {
        return plain_status(StatusCode::BAD_REQUEST, "Invalid webhook URL");
    };
    let steps = dialled_call(
        state,
        &call_log_id,
        &call_log_item_id,
        &uri,
        &headers,
        &body,
    );
    answer_to(steps.await)
}

async fn dialled_call(
    state: Arc<NotificationRouterState>,
    call_log_id: &str,
    call_log_item_id: &str,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Result<Response, Stopped> {
    let Some(store) = state.incoming_call_store.clone() else {
        return Err(refused(StatusCode::BAD_REQUEST, "Configuration error"));
    };
    let patience = Patience::from_now();

    let log = patience
        .again(|| store.find_call_log_by_id(call_log_id))
        .await?;
    let Some(log) = log else {
        return Err(refused(StatusCode::NOT_FOUND, "Call log not found"));
    };
    let policy = patience
        .again(|| store.find_policy_by_id(&log.incoming_call_policy_id))
        .await?;
    let Some(policy) = policy else {
        return Err(refused(StatusCode::BAD_REQUEST, "Configuration error"));
    };
    let config_id = patience
        .again(|| store.find_phone_config_id(&policy.id, log.routing_phone_number.as_deref()))
        .await?
        .or_else(|| policy.project_call_sms_config_id.clone());

    let params = parse_form_params(body);
    let urls = twilio_webhook_urls(&state.twilio_public_base_url, headers, uri);
    let webhook = Webhook {
        headers,
        urls: &urls,
        params: &params,
        body,
    };
    let config_id = config_id.as_deref();
    let config =
        config_that_signed(&webhook, store.as_ref(), patience, config_id, &DIALLED_CALL).await?;
    let call = Call {
        state,
        store,
        patience,
        answer: IncomingCallAnswerFormat::of(&config),
        policy,
        log,
    };

    let item = patience
        .again(|| call.store.find_call_log_item_by_id(call_log_item_id))
        .await?;
    let Some(item) = item else {
        return Ok(call.hang_up());
    };
    if !item.incoming_call_log_id.eq_ignore_ascii_case(&call.log.id) {
        return Err(refused(
            StatusCode::BAD_REQUEST,
            "Call log item does not belong to this call log",
        ));
    }

    // Idempotency: if the call already ended, do not dial anyone again.
    if call.log.ended_at.is_some() {
        return Ok(call.last_words());
    }

    let result = match &call.answer {
        // Vonage and Plivo report the dialled call in words of their own
        // (`parseDialStatusWebhook`); a Vonage event of a call still ringing ends nothing.
        IncomingCallAnswerFormat::VonageNcco | IncomingCallAnswerFormat::PlivoXml { .. } => {
            match call.answer.dial_result(body, &params) {
                Some(result) => result,
                None => return Ok(call.hang_up()),
            }
        }
        IncomingCallAnswerFormat::Twiml { .. }
        | IncomingCallAnswerFormat::Texml { .. }
        | IncomingCallAnswerFormat::SipGatewayActions { .. } => {
            twilio_or_gateway_dial_result(&call.answer, body, &params)
        }
    };
    let is_answered = result.status == "completed";
    let caller_hung_up = !is_answered && result.caller_hung_up;
    let attempt_status = if is_answered {
        "Connected"
    } else if caller_hung_up {
        "CallerHungUp"
    } else {
        match result.status {
            "busy" => "Busy",
            "failed" => "Failed",
            _ => "NoAnswer",
        }
    };

    let now = Utc::now();
    let missed_at = time_of(&call.answer, body, "missedAt", now);
    let ended_at = time_of(&call.answer, body, "endedAt", now)
        .or(missed_at)
        .unwrap_or(now);
    let attempt = IncomingCallLogItemPatch {
        status: Some(attempt_status.to_owned()),
        dial_duration_in_seconds: Some(result.duration_secs.unwrap_or(0)),
        is_answered: Some(is_answered),
        ended_at: Some(ended_at),
    };
    patience
        .again(|| call.store.update_call_log_item(&item.id, &attempt))
        .await?;

    if is_answered || caller_hung_up {
        let status = if is_answered {
            "Completed"
        } else {
            "CallerHungUp"
        };
        call.end(IncomingCallLogPatch {
            status: Some(status.to_owned()),
            answered_by_user_id: item.user_id.filter(|_| is_answered),
            ended_at: Some(ended_at),
            ..IncomingCallLogPatch::default()
        })
        .await?;
        return Ok(call.hang_up());
    }
    if let Some(missed_at) = missed_at {
        let why = "OneUptime could not be reached when the next person was to be called.";
        return Ok(call.was_missed(missed_at, why).await?);
    }
    Ok(call.hand_on(&item).await?)
}

/// The dialled responder's call as Twilio (`DialCallStatus`, `CallStatus`) or the SIP voice
/// gateway (`status`, `callerHungUp`) report it: answered when `completed` or `answered`; the
/// caller hung up when the call is over (`completed`, `canceled`) without an answer, or the
/// gateway says so outright (`callerHungUp`, as Node's SipVoiceGatewayIncomingCallProvider
/// read it).
fn twilio_or_gateway_dial_result(
    answer: &IncomingCallAnswerFormat,
    body: &[u8],
    params: &BTreeMap<String, Vec<String>>,
) -> ProviderDialResult {
    let fields = extract_incoming_call_fields(body, params);
    let dial_call_status = fields
        .dial_call_status
        .unwrap_or_default()
        .to_ascii_lowercase();
    let call_status = fields.call_status.unwrap_or_default().to_ascii_lowercase();
    let status = match dial_call_status.as_str() {
        "completed" | "answered" => "completed",
        "busy" => "busy",
        "failed" => "failed",
        _ => "no-answer",
    };
    let gateway_says_caller_hung_up =
        matches!(answer, IncomingCallAnswerFormat::SipGatewayActions { .. })
            && serde_json::from_slice::<Value>(body)
                .ok()
                .and_then(|payload| payload.get("callerHungUp").and_then(Value::as_bool))
                == Some(true);
    ProviderDialResult {
        status,
        caller_hung_up: matches!(call_status.as_str(), "completed" | "canceled")
            || gateway_says_caller_hung_up,
        duration_secs: fields.dial_duration_secs,
    }
}
