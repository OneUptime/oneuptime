//! Incoming call webhook field extraction, provider signature verification, and Axum voice/dial-status handlers.

use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::Utc;
use ou_db_pg::DbError;
use serde::Deserialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;

use super::formats::{is_bare_digits, with_leading_plus};
use super::*;
use crate::router::alt_callbacks::{
    parse_telephony_provider_kind, verify_telnyx_webhook_signature, verify_vonage_webhook_jwt,
    AltProviderCallbackSecrets,
};
use crate::router::call_keypad::verify_any_twilio_auth_token;
use crate::router::stores::ProjectCallSmsConfigRecord;
use crate::router::{header_str, parse_form_params, twilio_webhook_urls, NotificationRouterState};
use crate::voice_sms::{
    verify_plivo_v3_signature, verify_sip_voice_gateway_signature, TelephonyProviderKind,
};

fn plain_status(status: StatusCode, body: &'static str) -> Response {
    (status, body).into_response()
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

/// Gap-safe rule ordering matching Node's `getIncomingCallRulesToTry`:
/// skips already-dialled rule and every rule before it in `(order ASC, createdAt ASC)`.
fn rules_after<'a>(
    rules: &'a [IncomingCallEscalationRuleRecord],
    dialled_rule_id: Option<&str>,
    dialled_order: Option<i32>,
) -> Vec<&'a IncomingCallEscalationRuleRecord> {
    if let Some(id) = dialled_rule_id {
        if let Some(idx) = rules.iter().position(|r| r.id.eq_ignore_ascii_case(id)) {
            return rules[idx + 1..].iter().collect();
        }
    }
    if let Some(order) = dialled_order {
        return rules.iter().filter(|r| r.order > order).collect();
    }
    rules.iter().collect()
}

async fn next_rule_with_responder(
    store: &dyn IncomingCallStore,
    policy_id: &str,
    project_id: &str,
    dialled_rule_id: Option<&str>,
    dialled_order: Option<i32>,
) -> Result<Option<(IncomingCallEscalationRuleRecord, IncomingCallResponder)>, DbError> {
    let rules = store.list_escalation_rules(policy_id).await?;
    for rule in rules_after(&rules, dialled_rule_id, dialled_order) {
        if let Some(responder) = store.resolve_responder_for_rule(project_id, rule).await? {
            return Ok(Some((rule.clone(), responder)));
        }
    }
    Ok(None)
}

fn dial_status_callback_url(public_base: &str, call_log_id: &str, item_id: &str) -> String {
    format!(
        "{}/notification/incoming-call/dial-status/{call_log_id}/{item_id}",
        public_base.trim_end_matches('/')
    )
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

fn collect_config_secret(cfg: &ProjectCallSmsConfigRecord, keys: &[&str]) -> Option<String> {
    let sec_map = cfg
        .provider_secrets
        .as_deref()
        .and_then(|s| serde_json::from_str::<Value>(s).ok())
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let cfg_map = cfg
        .provider_config
        .as_ref()
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for map in [&sec_map, &cfg_map] {
        for key in keys {
            if let Some(s) = map
                .get(*key)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return Some(s.to_owned());
            }
        }
    }
    None
}

/// Outcome of verifying an incoming-call webhook across Twilio, Telnyx, Vonage, Plivo, and SIP
/// Voice Gateway (`#14417` Finding 3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IncomingCallAuthOutcome {
    /// Request signature matched a configured credential.
    Verified,
    /// No provider credentials were configured for this policy / installation.
    NotConfigured,
    /// Credentials were configured, but the request signature was missing or invalid.
    Forbidden,
}

/// Verifies an incoming-call webhook signature using the provisioning `ProjectCallSMSConfig`
/// (if present) plus server-level Twilio and alternative provider secrets.
#[allow(clippy::too_many_arguments)]
pub fn verify_incoming_call_webhook(
    provider_config: Option<&ProjectCallSmsConfigRecord>,
    twilio_tokens: &[String],
    alt_secrets: &AltProviderCallbackSecrets,
    headers: &HeaderMap,
    urls: &[String],
    params: &BTreeMap<String, Vec<String>>,
    raw_body: &[u8],
    now_epoch_secs: i64,
) -> IncomingCallAuthOutcome {
    let provider_kind = provider_config.and_then(|c| {
        c.provider_type
            .as_deref()
            .and_then(parse_telephony_provider_kind)
            .or_else(|| {
                c.twilio_auth_token
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|_| TelephonyProviderKind::Twilio)
            })
    });

    let cfg_telnyx_key = provider_config.and_then(|cfg| {
        collect_config_secret(
            cfg,
            &[
                "telnyxPublicKey",
                "publicKey",
                "webhookPublicKey",
                "telnyx_public_key",
            ],
        )
    });
    let cfg_vonage_secret = provider_config.and_then(|cfg| {
        collect_config_secret(
            cfg,
            &[
                "vonageSignatureSecret",
                "signatureSecret",
                "webhookSecret",
                "vonage_signature_secret",
            ],
        )
    });
    let cfg_plivo_token = provider_config
        .and_then(|cfg| collect_config_secret(cfg, &["plivoAuthToken", "authToken", "auth_token"]));
    // `gatewaySecret` first, the key the dashboard saves it under
    // (Node's extractSipGatewaySettings: gatewaySecret, then sharedSecret).
    let cfg_sip_secret = provider_config.and_then(|cfg| {
        collect_config_secret(
            cfg,
            &[
                "gatewaySecret",
                "sipWebhookSecret",
                "webhookSecret",
                "sharedSecret",
                "secret",
            ],
        )
    });

    let telnyx_keys: Vec<String> = match cfg_telnyx_key {
        Some(k) => vec![k],
        None => alt_secrets.telnyx_public_keys.clone(),
    };
    let vonage_secrets: Vec<String> = match cfg_vonage_secret {
        Some(s) => vec![s],
        None => alt_secrets.vonage_signature_secrets.clone(),
    };
    let plivo_tokens: Vec<String> = match cfg_plivo_token {
        Some(t) => vec![t],
        None => alt_secrets.plivo_auth_tokens.clone(),
    };
    let sip_secrets: Vec<String> = match cfg_sip_secret {
        Some(s) => vec![s],
        None => alt_secrets.sip_gateway_secrets.clone(),
    };

    let telnyx_sig = header_str(headers, "telnyx-signature-ed25519");
    let telnyx_ts = header_str(headers, "telnyx-timestamp");
    let auth_hdr = header_str(headers, "authorization");
    let plivo_sig = header_str(headers, "x-plivo-signature-v3");
    let plivo_nonce = header_str(headers, "x-plivo-signature-v3-nonce");
    let sip_sig = header_str(headers, "x-oneuptime-signature");
    let body_opt = (!raw_body.is_empty()).then_some(raw_body);

    // When the policy's `provider_config` explicitly binds a provider, authenticate strictly
    // against that provider only — never accept headers/secrets belonging to another provider
    // (`A5-T3-05`).
    if let Some(bound_kind) = provider_kind {
        return match bound_kind {
            TelephonyProviderKind::Telnyx => {
                if telnyx_keys.is_empty() {
                    IncomingCallAuthOutcome::NotConfigured
                } else if telnyx_keys.iter().any(|k| {
                    verify_telnyx_webhook_signature(
                        k,
                        telnyx_ts,
                        telnyx_sig,
                        raw_body,
                        now_epoch_secs,
                    )
                }) {
                    IncomingCallAuthOutcome::Verified
                } else {
                    IncomingCallAuthOutcome::Forbidden
                }
            }
            TelephonyProviderKind::Vonage => {
                if vonage_secrets.is_empty() {
                    IncomingCallAuthOutcome::NotConfigured
                } else if vonage_secrets
                    .iter()
                    .any(|sec| verify_vonage_webhook_jwt(auth_hdr, sec, body_opt, now_epoch_secs))
                {
                    IncomingCallAuthOutcome::Verified
                } else {
                    IncomingCallAuthOutcome::Forbidden
                }
            }
            TelephonyProviderKind::Plivo => {
                if plivo_tokens.is_empty() {
                    IncomingCallAuthOutcome::NotConfigured
                } else if let (Some(sig), Some(nonce)) = (plivo_sig, plivo_nonce) {
                    if plivo_tokens.iter().any(|tok| {
                        urls.iter()
                            .any(|url| verify_plivo_v3_signature(tok, url, params, nonce, sig))
                    }) {
                        IncomingCallAuthOutcome::Verified
                    } else {
                        IncomingCallAuthOutcome::Forbidden
                    }
                } else {
                    IncomingCallAuthOutcome::Forbidden
                }
            }
            TelephonyProviderKind::SipVoiceGateway => {
                if sip_secrets.is_empty() {
                    IncomingCallAuthOutcome::NotConfigured
                } else if let (Some(sig), Ok(raw_body_str)) =
                    (sip_sig, std::str::from_utf8(raw_body))
                {
                    if sip_secrets
                        .iter()
                        .any(|sec| verify_sip_voice_gateway_signature(raw_body_str, sig, sec))
                    {
                        IncomingCallAuthOutcome::Verified
                    } else {
                        IncomingCallAuthOutcome::Forbidden
                    }
                } else {
                    IncomingCallAuthOutcome::Forbidden
                }
            }
            TelephonyProviderKind::Twilio => {
                if twilio_tokens.is_empty() {
                    IncomingCallAuthOutcome::NotConfigured
                } else if verify_any_twilio_auth_token(twilio_tokens, headers, urls, params) {
                    IncomingCallAuthOutcome::Verified
                } else {
                    IncomingCallAuthOutcome::Forbidden
                }
            }
            _ => IncomingCallAuthOutcome::Forbidden,
        };
    }

    // Unbound legacy policy (no `provider_config` / no `provider_type`): dispatch by header.
    if telnyx_sig.is_some()
        && !telnyx_keys.is_empty()
        && telnyx_keys.iter().any(|k| {
            verify_telnyx_webhook_signature(k, telnyx_ts, telnyx_sig, raw_body, now_epoch_secs)
        })
    {
        return IncomingCallAuthOutcome::Verified;
    }

    if auth_hdr.is_some()
        && !vonage_secrets.is_empty()
        && vonage_secrets
            .iter()
            .any(|sec| verify_vonage_webhook_jwt(auth_hdr, sec, body_opt, now_epoch_secs))
    {
        return IncomingCallAuthOutcome::Verified;
    }

    if plivo_sig.is_some() && !plivo_tokens.is_empty() {
        if let (Some(sig), Some(nonce)) = (plivo_sig, plivo_nonce) {
            if plivo_tokens.iter().any(|tok| {
                urls.iter()
                    .any(|url| verify_plivo_v3_signature(tok, url, params, nonce, sig))
            }) {
                return IncomingCallAuthOutcome::Verified;
            }
        }
    }

    if sip_sig.is_some() && !sip_secrets.is_empty() {
        if let (Some(sig), Ok(raw_body_str)) = (sip_sig, std::str::from_utf8(raw_body)) {
            if sip_secrets
                .iter()
                .any(|sec| verify_sip_voice_gateway_signature(raw_body_str, sig, sec))
            {
                return IncomingCallAuthOutcome::Verified;
            }
        }
    }

    // Default: Twilio HMAC-SHA1 signature.
    if !twilio_tokens.is_empty() {
        if verify_any_twilio_auth_token(twilio_tokens, headers, urls, params) {
            return IncomingCallAuthOutcome::Verified;
        }
        return IncomingCallAuthOutcome::Forbidden;
    }

    if !telnyx_keys.is_empty()
        || !vonage_secrets.is_empty()
        || !plivo_tokens.is_empty()
        || !sip_secrets.is_empty()
    {
        return IncomingCallAuthOutcome::Forbidden;
    }

    IncomingCallAuthOutcome::NotConfigured
}

/// `POST /incoming-call/voice` — handles a new incoming phone call routed by policy.
pub(crate) async fn handle_incoming_call_voice(
    State(state): State<Arc<NotificationRouterState>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let params = parse_form_params(&body);
    let fields = extract_incoming_call_fields(&body, &params);
    let Some(called_phone) = fields.called_phone.as_deref() else {
        return plain_status(StatusCode::BAD_REQUEST, "Bad Request");
    };
    let caller_phone = fields.caller_phone.unwrap_or_else(|| "unknown".to_owned());
    let provider_call_id = fields.provider_call_id.unwrap_or_default();

    let Some(store) = &state.incoming_call_store else {
        return plain_status(StatusCode::BAD_REQUEST, "Configuration error");
    };

    // Vonage and Plivo name the number called by its digits alone, without the `+` it was
    // bought and is kept with: the policy is found by either.
    let mut routing_phone = called_phone.to_owned();
    let mut found = store.find_policy_by_phone(called_phone).await;
    if matches!(found, Ok(None)) && is_bare_digits(called_phone) {
        routing_phone = with_leading_plus(called_phone);
        found = store.find_policy_by_phone(&routing_phone).await;
    }
    let (policy, config_id) = match found {
        Ok(Some(found)) => found,
        Ok(None) => return plain_status(StatusCode::NOT_FOUND, "Policy not found"),
        Err(e) => {
            tracing::error!("Incoming call policy lookup failed: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };

    // Load provisioning config (for Twilio, Telnyx, Vonage, Plivo, or SIP Voice Gateway auth).
    let mut auth_tokens = Vec::new();
    let mut provider_config: Option<ProjectCallSmsConfigRecord> = None;
    if let Some(cfg_id) = config_id.as_deref() {
        match store.find_call_sms_config(cfg_id).await {
            Ok(Some(cfg)) => {
                if let Some(ref tok) = cfg.twilio_auth_token {
                    if !tok.is_empty() {
                        auth_tokens.push(tok.clone());
                    }
                }
                provider_config = Some(cfg);
            }
            Ok(None) => {}
            Err(e) => {
                tracing::error!("Failed to load call/SMS config for incoming call: {e}");
                return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
            }
        }
        if auth_tokens.is_empty() {
            match store.find_twilio_auth_token(cfg_id).await {
                Ok(Some(tok)) if !tok.is_empty() => auth_tokens.push(tok),
                Ok(_) => {}
                Err(e) => {
                    tracing::error!("Failed to load Twilio config for incoming call: {e}");
                    return plain_status(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "Internal Server Error",
                    );
                }
            }
        }
    }
    if auth_tokens.is_empty() {
        if let Some(server_tok) = state
            .twilio_webhook_auth_token
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            auth_tokens.push(server_tok.to_owned());
        }
        if let Some(data_store) = &state.data_store {
            if let Ok(server_cfg) = data_store.load_server_telephony_config().await {
                if let Some(tok) = server_cfg.twilio_auth_token() {
                    if !auth_tokens.iter().any(|t| t == tok) {
                        auth_tokens.push(tok.to_owned());
                    }
                }
            }
        }
    }

    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    match verify_incoming_call_webhook(
        provider_config.as_ref(),
        &auth_tokens,
        &state.alt_callback_secrets,
        &headers,
        &urls,
        &params,
        &body,
        Utc::now().timestamp(),
    ) {
        IncomingCallAuthOutcome::Verified => {}
        IncomingCallAuthOutcome::NotConfigured => {
            return plain_status(StatusCode::BAD_REQUEST, "Policy not configured correctly");
        }
        IncomingCallAuthOutcome::Forbidden => {
            return plain_status(StatusCode::FORBIDDEN, "Forbidden");
        }
    }
    let answer = IncomingCallAnswerFormat::of_request(provider_config.as_ref(), &headers);
    // The caller's number with its `+`, as Node logged Vonage's and Plivo's
    // (`parseIncomingCallWebhook`).
    let caller_phone = if answer.names_numbers_without_plus() && caller_phone != "unknown" {
        with_leading_plus(&caller_phone)
    } else {
        caller_phone
    };

    let call_log = match store
        .create_call_log(&NewIncomingCallLog {
            project_id: policy.project_id.clone(),
            incoming_call_policy_id: policy.id.clone(),
            caller_phone_number: caller_phone,
            routing_phone_number: routing_phone.clone(),
            call_provider_call_id: provider_call_id,
        })
        .await
    {
        Ok(log) => log,
        Err(e) => {
            tracing::error!("Failed to create IncomingCallLog: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };

    if !policy.is_enabled {
        let _ = store
            .update_call_log(
                &call_log.id,
                &IncomingCallLogPatch {
                    status: Some("Failed".to_owned()),
                    status_message: Some("Incoming call policy is disabled.".to_owned()),
                    ended_at: Some(Utc::now()),
                    ..IncomingCallLogPatch::default()
                },
            )
            .await;
        let policy_off = answer.spoken(
            None,
            INCOMING_CALL_POLICY_OFF_MESSAGE,
            policy.greeting_language.as_deref(),
        );
        return answer.hangup(Some(&policy_off), policy.greeting_language.as_deref());
    }

    let first =
        match next_rule_with_responder(store.as_ref(), &policy.id, &policy.project_id, None, None)
            .await
        {
            Ok(res) => res,
            Err(e) => {
                tracing::error!("Failed to resolve incoming call escalation rule: {e}");
                return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
            }
        };

    let Some((first_rule, responder)) = first else {
        let _ = store
            .update_call_log(
                &call_log.id,
                &IncomingCallLogPatch {
                    status: Some("NoAnswer".to_owned()),
                    status_message: Some("No on-call engineer available.".to_owned()),
                    ended_at: Some(Utc::now()),
                    ..IncomingCallLogPatch::default()
                },
            )
            .await;
        store
            .notify_missed_call(
                state.mail_service.as_ref(),
                &state.twilio_public_base_url,
                &policy,
                &call_log,
                "No on-call engineer was available to answer.",
            )
            .await;
        let msg = answer.spoken(
            policy.no_one_available_message.as_deref(),
            DEFAULT_INCOMING_CALL_NO_ONE_AVAILABLE_MESSAGE,
            policy.greeting_language.as_deref(),
        );
        return answer.hangup(Some(&msg), policy.greeting_language.as_deref());
    };

    if first_rule.order != 1 {
        let _ = store
            .update_call_log(
                &call_log.id,
                &IncomingCallLogPatch {
                    current_escalation_rule_order: Some(first_rule.order),
                    ..IncomingCallLogPatch::default()
                },
            )
            .await;
    }

    let item = match store
        .create_call_log_item(&NewIncomingCallLogItem {
            project_id: policy.project_id.clone(),
            incoming_call_log_id: call_log.id.clone(),
            incoming_call_policy_id: policy.id.clone(),
            incoming_call_policy_escalation_rule_id: first_rule.id.clone(),
            user_id: responder.user_id.clone(),
            user_phone_number: responder.phone_number.clone(),
        })
        .await
    {
        Ok(item) => item,
        Err(e) => {
            tracing::error!("Failed to create IncomingCallLogItem: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };

    let greeting = answer.spoken(
        policy.greeting_message.as_deref(),
        DEFAULT_INCOMING_CALL_GREETING_MESSAGE,
        policy.greeting_language.as_deref(),
    );
    let callback_url =
        dial_status_callback_url(&state.twilio_public_base_url, &call_log.id, &item.id);
    let from_number = call_log
        .routing_phone_number
        .as_deref()
        .unwrap_or(&routing_phone);
    let ring_seconds = incoming_call_ring_seconds(first_rule.escalate_after_seconds);

    answer.greeting_and_dial(
        &greeting,
        &responder.phone_number,
        from_number,
        ring_seconds,
        &callback_url,
        policy.greeting_language.as_deref(),
    )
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
    handle_incoming_call_dial_status_inner(
        state,
        &call_log_id,
        &call_log_item_id,
        uri,
        headers,
        body,
    )
    .await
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
    handle_incoming_call_dial_status_inner(
        state,
        &call_log_id,
        &call_log_item_id,
        uri,
        headers,
        body,
    )
    .await
}

async fn handle_incoming_call_dial_status_inner(
    state: Arc<NotificationRouterState>,
    call_log_id: &str,
    call_log_item_id: &str,
    uri: axum::http::Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.incoming_call_store else {
        return plain_status(StatusCode::BAD_REQUEST, "Configuration error");
    };

    let call_log = match store.find_call_log_by_id(call_log_id).await {
        Ok(Some(log)) => log,
        Ok(None) => return plain_status(StatusCode::NOT_FOUND, "Call log not found"),
        Err(e) => {
            tracing::error!("Failed to load IncomingCallLog: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };

    let policy = match store
        .find_policy_by_id(&call_log.incoming_call_policy_id)
        .await
    {
        Ok(Some(p)) => p,
        Ok(None) => return plain_status(StatusCode::BAD_REQUEST, "Configuration error"),
        Err(e) => {
            tracing::error!("Failed to load IncomingCallPolicy: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };

    let config_id = match store
        .find_phone_config_id(&policy.id, call_log.routing_phone_number.as_deref())
        .await
    {
        Ok(Some(id)) => Some(id),
        Ok(None) => policy.project_call_sms_config_id.clone(),
        Err(e) => {
            tracing::error!("Failed to resolve phone config for dial-status: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };

    let mut auth_tokens = Vec::new();
    let mut provider_config: Option<ProjectCallSmsConfigRecord> = None;
    if let Some(cfg_id) = config_id.as_deref() {
        if let Ok(Some(cfg)) = store.find_call_sms_config(cfg_id).await {
            if let Some(ref tok) = cfg.twilio_auth_token {
                if !tok.is_empty() {
                    auth_tokens.push(tok.clone());
                }
            }
            provider_config = Some(cfg);
        }
        if auth_tokens.is_empty() {
            if let Ok(Some(tok)) = store.find_twilio_auth_token(cfg_id).await {
                if !tok.is_empty() {
                    auth_tokens.push(tok);
                }
            }
        }
    }
    if auth_tokens.is_empty() {
        if let Some(server_tok) = state
            .twilio_webhook_auth_token
            .as_deref()
            .filter(|s| !s.is_empty())
        {
            auth_tokens.push(server_tok.to_owned());
        }
        if let Some(data_store) = &state.data_store {
            if let Ok(server_cfg) = data_store.load_server_telephony_config().await {
                if let Some(tok) = server_cfg.twilio_auth_token() {
                    if !auth_tokens.iter().any(|t| t == tok) {
                        auth_tokens.push(tok.to_owned());
                    }
                }
            }
        }
    }

    let params = parse_form_params(&body);
    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    match verify_incoming_call_webhook(
        provider_config.as_ref(),
        &auth_tokens,
        &state.alt_callback_secrets,
        &headers,
        &urls,
        &params,
        &body,
        Utc::now().timestamp(),
    ) {
        IncomingCallAuthOutcome::Verified => {}
        IncomingCallAuthOutcome::NotConfigured => {
            return plain_status(StatusCode::BAD_REQUEST, "Configuration error");
        }
        IncomingCallAuthOutcome::Forbidden => {
            return plain_status(StatusCode::FORBIDDEN, "Forbidden");
        }
    }
    let answer = IncomingCallAnswerFormat::of_request(provider_config.as_ref(), &headers);

    let item = match store.find_call_log_item_by_id(call_log_item_id).await {
        Ok(Some(it)) => it,
        Ok(None) => return answer.hangup(None, None),
        Err(e) => {
            tracing::error!("Failed to load IncomingCallLogItem: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };

    if !item.incoming_call_log_id.eq_ignore_ascii_case(&call_log.id) {
        return plain_status(
            StatusCode::BAD_REQUEST,
            "Call log item does not belong to this call log",
        );
    }

    // Idempotency: if the call already ended, do not dial anyone again.
    if call_log.ended_at.is_some() {
        return answer.hangup(None, None);
    }

    let result = match &answer {
        // Vonage and Plivo report the dialled call in words of their own
        // (`parseDialStatusWebhook`); a Vonage event of a call still ringing ends nothing.
        IncomingCallAnswerFormat::VonageNcco | IncomingCallAnswerFormat::PlivoXml { .. } => {
            match answer.dial_result(&body, &params) {
                Some(result) => result,
                None => return answer.hangup(None, None),
            }
        }
        IncomingCallAnswerFormat::Twiml | IncomingCallAnswerFormat::SipGatewayActions { .. } => {
            twilio_or_gateway_dial_result(&answer, &body, &params)
        }
    };
    let dial_duration_secs = result.duration_secs.unwrap_or(0);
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
    let _ = store
        .update_call_log_item(
            &item.id,
            &IncomingCallLogItemPatch {
                status: Some(attempt_status.to_owned()),
                dial_duration_in_seconds: Some(dial_duration_secs),
                is_answered: Some(is_answered),
                ended_at: Some(now),
            },
        )
        .await;

    if is_answered {
        let _ = store
            .update_call_log(
                &call_log.id,
                &IncomingCallLogPatch {
                    status: Some("Completed".to_owned()),
                    answered_by_user_id: item.user_id.clone(),
                    ended_at: Some(now),
                    ..IncomingCallLogPatch::default()
                },
            )
            .await;
        return answer.hangup(None, None);
    }

    if caller_hung_up {
        let _ = store
            .update_call_log(
                &call_log.id,
                &IncomingCallLogPatch {
                    status: Some("CallerHungUp".to_owned()),
                    ended_at: Some(now),
                    ..IncomingCallLogPatch::default()
                },
            )
            .await;
        return answer.hangup(None, None);
    }

    // Advance to the next escalation rule with an available responder.
    if let Ok(Some((next_rule, next_responder))) = next_rule_with_responder(
        store.as_ref(),
        &policy.id,
        &policy.project_id,
        item.incoming_call_policy_escalation_rule_id.as_deref(),
        Some(call_log.current_escalation_rule_order),
    )
    .await
    {
        let _ = store
            .update_call_log(
                &call_log.id,
                &IncomingCallLogPatch {
                    current_escalation_rule_order: Some(next_rule.order),
                    status: Some("Escalated".to_owned()),
                    ..IncomingCallLogPatch::default()
                },
            )
            .await;
        return dial_next_responder(
            &answer,
            store.as_ref(),
            &state.twilio_public_base_url,
            &policy,
            &call_log,
            &next_rule,
            &next_responder,
        )
        .await;
    }

    // Repeat policy from first available rule if repeats remain.
    let repeats_allowed = incoming_call_policy_repeats_allowed(
        policy.repeat_policy_if_no_one_answers,
        policy.repeat_policy_if_no_one_answers_times,
    );
    if call_log.repeat_count < repeats_allowed {
        if let Ok(Some((repeat_rule, repeat_responder))) =
            next_rule_with_responder(store.as_ref(), &policy.id, &policy.project_id, None, None)
                .await
        {
            let _ = store
                .update_call_log(
                    &call_log.id,
                    &IncomingCallLogPatch {
                        current_escalation_rule_order: Some(repeat_rule.order),
                        repeat_count: Some(call_log.repeat_count + 1),
                        status: Some("Escalated".to_owned()),
                        ..IncomingCallLogPatch::default()
                    },
                )
                .await;
            return dial_next_responder(
                &answer,
                store.as_ref(),
                &state.twilio_public_base_url,
                &policy,
                &call_log,
                &repeat_rule,
                &repeat_responder,
            )
            .await;
        }
    }

    // Nobody answered and no repeats left.
    let _ = store
        .update_call_log(
            &call_log.id,
            &IncomingCallLogPatch {
                status: Some("NoAnswer".to_owned()),
                ended_at: Some(now),
                ..IncomingCallLogPatch::default()
            },
        )
        .await;
    store
        .notify_missed_call(
            state.mail_service.as_ref(),
            &state.twilio_public_base_url,
            &policy,
            &call_log,
            "Every escalation rule went unanswered.",
        )
        .await;
    let no_answer_msg = answer.spoken(
        policy.no_answer_message.as_deref(),
        DEFAULT_INCOMING_CALL_NO_ANSWER_MESSAGE,
        policy.greeting_language.as_deref(),
    );
    answer.hangup(Some(&no_answer_msg), policy.greeting_language.as_deref())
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
    let gateway_says_caller_hung_up = *answer != IncomingCallAnswerFormat::Twiml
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

async fn dial_next_responder(
    answer: &IncomingCallAnswerFormat,
    store: &dyn IncomingCallStore,
    public_base: &str,
    policy: &IncomingCallPolicyRecord,
    call_log: &IncomingCallLogRecord,
    rule: &IncomingCallEscalationRuleRecord,
    responder: &IncomingCallResponder,
) -> Response {
    let next_item = match store
        .create_call_log_item(&NewIncomingCallLogItem {
            project_id: policy.project_id.clone(),
            incoming_call_log_id: call_log.id.clone(),
            incoming_call_policy_id: policy.id.clone(),
            incoming_call_policy_escalation_rule_id: rule.id.clone(),
            user_id: responder.user_id.clone(),
            user_phone_number: responder.phone_number.clone(),
        })
        .await
    {
        Ok(item) => item,
        Err(e) => {
            tracing::error!("Failed to create escalation IncomingCallLogItem: {e}");
            return plain_status(StatusCode::INTERNAL_SERVER_ERROR, "Internal Server Error");
        }
    };
    let callback_url = dial_status_callback_url(public_base, &call_log.id, &next_item.id);
    let from_number = call_log
        .routing_phone_number
        .as_deref()
        .or(policy.routing_phone_number.as_deref())
        .unwrap_or("");
    let ring_seconds = incoming_call_ring_seconds(rule.escalate_after_seconds);

    let next_engineer = answer.spoken(
        None,
        INCOMING_CALL_NEXT_ENGINEER_MESSAGE,
        policy.greeting_language.as_deref(),
    );
    answer.greeting_and_dial(
        &next_engineer,
        &responder.phone_number,
        from_number,
        ring_seconds,
        &callback_url,
        policy.greeting_language.as_deref(),
    )
}
