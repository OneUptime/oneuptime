//! Alternative telephony provider SMS and voice delivery-status / answer webhook handlers.

use crate::router::{
    answers, constant_time_str_eq, header_str, is_stale_sms_status, json_error, parse_form_params,
    twilio_webhook_urls, NotificationDataStore, NotificationRouterState,
};
use crate::secret_messages::{kept_call_words, CALL_NOT_LOGGED};
use crate::sending_health::{ServerSendingChannel, ServerSendingOutcome};
use crate::voice_sms::{
    build_plivo_voice_xml, verify_plivo_v3_signature, verify_sip_voice_gateway_signature,
    TelephonyProviderKind,
};
use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, RawQuery, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_db_pg::DbError;
use ou_delivery_ledger::{DeliveryConfig, DeliveryProvider};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::sync::Arc;

use super::*;

// ============================================================================
// What a webhook is checked with
// ============================================================================

/// What the environment gives for `provider`'s webhooks.
fn environment_secrets(
    state: &NotificationRouterState,
    provider: TelephonyProviderKind,
) -> &[String] {
    let secrets = &state.alt_callback_secrets;
    match provider {
        TelephonyProviderKind::AwsEndUserMessaging => &secrets.aws_webhook_verify_tokens,
        TelephonyProviderKind::Telnyx => &secrets.telnyx_public_keys,
        TelephonyProviderKind::Vonage => &secrets.vonage_signature_secrets,
        TelephonyProviderKind::Plivo => &secrets.plivo_auth_tokens,
        TelephonyProviderKind::AzureAcs => &secrets.azure_webhook_secrets,
        TelephonyProviderKind::SipVoiceGateway => &secrets.sip_gateway_secrets,
        _ => &[],
    }
}

/// The installation's own secrets for `provider`'s webhooks about the messages (the calls, when
/// `is_call`) it sends on its own account: the environment's, and its telephony settings'.
async fn installation_secrets(
    state: &NotificationRouterState,
    provider: TelephonyProviderKind,
    is_call: bool,
) -> Result<Vec<String>, DbError> {
    let mut secrets = environment_secrets(state, provider).to_vec();
    if let Some(store) = &state.data_store {
        secrets.extend(store.server_webhook_secret(provider, is_call).await?);
    }
    Ok(secrets)
}

/// Every secret a webhook of `provider` about a message of `project_id` may be signed with: the
/// installation's own, and those of the project's accounts with that provider. A message of no
/// project was sent on the installation's account, so no project's secret signs for it.
///
/// `Err` is the answer to give when they cannot be read (Node's `next(err)`): a webhook is not
/// taken unchecked, and the provider sends it again.
async fn webhook_secrets(
    state: &NotificationRouterState,
    headers: &HeaderMap,
    project_id: Option<&str>,
    provider: TelephonyProviderKind,
    is_call: bool,
) -> Result<Vec<String>, Response> {
    let read = async {
        let mut secrets = installation_secrets(state, provider, is_call).await?;
        if let (Some(store), Some(project_id)) = (&state.data_store, project_id) {
            let configs = store
                .list_call_sms_configs_by_provider(
                    Some(project_id),
                    provider_kind_db_name(provider),
                )
                .await?;
            secrets.extend(configs.iter().filter_map(webhook_secret));
        }
        Ok(secrets)
    };
    read.await
        .map_err(|error: DbError| secrets_unread(headers, provider, &error))
}

fn secrets_unread(
    headers: &HeaderMap,
    provider: TelephonyProviderKind,
    error: &DbError,
) -> Response {
    tracing::error!(%error, ?provider, "The secrets of a delivery report could not be read");
    answers::db_error_answer(error, &answers::request_id(headers))
}

/// The accounts whose secret `token` is (`findAwsWebhookTokenMatches`,
/// `findAzureEventGridTokenMatches`): `None` for the installation's own, and the project of each
/// project's account that has it.
async fn accounts_of_callback_token(
    state: &NotificationRouterState,
    token: &str,
    provider: TelephonyProviderKind,
) -> Result<Vec<Option<String>>, DbError> {
    let token = token.trim();
    if token.is_empty() {
        return Ok(Vec::new());
    }
    let is_token = |secret: &String| constant_time_str_eq(secret, token);
    let mut accounts = Vec::new();
    if installation_secrets(state, provider, false)
        .await?
        .iter()
        .any(is_token)
    {
        accounts.push(None);
    }
    if let Some(store) = &state.data_store {
        let configs = store
            .list_call_sms_configs_by_provider(None, provider_kind_db_name(provider))
            .await?;
        for config in configs {
            if webhook_secret(&config).as_ref().is_some_and(is_token) {
                accounts.push(Some(config.project_id));
            }
        }
    }
    Ok(accounts)
}

/// Whose account a report came in on, for a provider that reports on a webhook or a connection
/// set up once for its account (`resolveAuthorizedAwsAccount`, `resolveAuthorizedSinchApp`, then
/// `getProviderConfigOfAccount`): the project's own when its account matched for the message's
/// project, else the server's own.
pub(super) fn config_of_accounts(
    accounts: &[Option<String>],
    project: Option<&str>,
) -> DeliveryConfig {
    let is_project_s_own = accounts
        .iter()
        .flatten()
        .any(|owner| project.is_some_and(|project| project.eq_ignore_ascii_case(owner)));
    if is_project_s_own {
        DeliveryConfig::Project
    } else {
        DeliveryConfig::Server
    }
}

/// Whether one of `accounts` may report on a message of `project` (`resolveAuthorizedAwsAccount`,
/// `resolveAuthorizedAzureAccount`, `resolveAuthorizedSinchApp`): the installation's own account
/// reports on any, a project's only on its own project's.
fn may_report_on(accounts: &[Option<String>], project: Option<&str>) -> bool {
    accounts.iter().any(|account| match account {
        None => true,
        Some(owner) => project.is_some_and(|project| project.eq_ignore_ascii_case(owner)),
    })
}

async fn apply_sms_callback_update(
    store: &dyn crate::router::stores::NotificationDataStore,
    log: &crate::router::stores::SmsLogCallbackRecord,
    next_status: &str,
    status_message: Option<&str>,
    error_code: Option<&str>,
    config: DeliveryConfig,
    provider: DeliveryProvider,
) {
    if is_stale_sms_status(log.status.as_deref(), next_status) {
        return;
    }
    let moved = store
        .move_sms_log_status(
            &log.id,
            log.status.as_deref(),
            next_status,
            status_message,
            error_code,
        )
        .await
        .unwrap_or(false);
    // How it ended, for OneUptime Health > Delivery: once, by the callback that moved its log
    // into it, on the account the report came for (`recordDelivery`).
    if moved {
        crate::delivery_reports::count_sms_report(
            log.status.as_deref(),
            next_status,
            crate::delivery_reports::ReportedMessage {
                provider,
                config,
                is_on_call_page: log.user_on_call_log_timeline_id.is_some(),
                project_id: log.project_id.as_deref(),
                written_at: log.created_at,
            },
            None,
        );
        if let (Some(tid), Some((tl_status, tl_default_msg))) = (
            log.user_on_call_log_timeline_id.as_deref(),
            timeline_outcome_for_sms_status(next_status),
        ) {
            let msg = status_message
                .filter(|s| !s.is_empty())
                .unwrap_or(tl_default_msg);
            let _ = store
                .record_on_call_timeline_provider_report(tid, tl_status, msg)
                .await;
        }
        // Only the server's own sending account updates server sending health, and only once
        // for the callback that won the atomic transition (`ServerDeliveryReports.ts:41-42`).
        if config == DeliveryConfig::Server {
            if next_status == "Delivered" {
                let _ = store
                    .record_server_sending_health(&ServerSendingOutcome::success(
                        ServerSendingChannel::Sms,
                    ))
                    .await;
            } else if matches!(next_status, "Failed" | "Undelivered") {
                let msg = status_message
                    .filter(|s| !s.is_empty())
                    .unwrap_or("SMS delivery failed");
                let _ = store
                    .record_server_sending_health(&ServerSendingOutcome::recipient_refusal(
                        ServerSendingChannel::Sms,
                        "",
                        msg,
                        error_code.map(str::to_owned),
                    ))
                    .await;
            }
        }
    }
}

/// A delivery receipt an SMSC sent on a bound SMPP session (`handleSmppDeliveryReceipt`):
/// the SMS log of the message it names, found by the message id the SMSC gave it,
/// moved into the receipt's status, with the SMSC's error code; its final status
/// counted once, on `config`, whose account the session is; and the on-call page's
/// notification told how it went. `false` when it names no message OneUptime sent.
pub async fn apply_smpp_delivery_receipt(
    store: &dyn crate::router::stores::NotificationDataStore,
    receipt: &crate::smpp_session::SmppDeliveryReceipt,
    config: DeliveryConfig,
) -> bool {
    let Ok(Some(log)) = store
        .find_sms_log_by_provider_message_id(&receipt.message_id)
        .await
    else {
        return false;
    };
    let error_code = receipt.err.as_deref().filter(|err| *err != "000");
    let status_message = format!(
        "SMPP delivery receipt: {}{}. Message ID: {}",
        receipt.stat,
        error_code
            .map(|err| format!(" (err: {err})"))
            .unwrap_or_default(),
        receipt.message_id
    );
    apply_sms_callback_update(
        store,
        &log,
        receipt.status,
        Some(&status_message),
        error_code,
        config,
        DeliveryProvider::Smpp,
    )
    .await;
    // Delivered: the page's notification says the SMSC delivered it (`recordProviderReport`).
    if receipt.status == "Delivered" {
        if let Some(timeline_id) = log.user_on_call_log_timeline_id.as_deref() {
            let _ = store
                .record_on_call_timeline_provider_report(timeline_id, "Sent", &status_message)
                .await;
        }
    }
    true
}

/// What an SMPP session does with its SMSC's delivery receipts: writes them to the
/// SMS logs in `store` ([`apply_smpp_delivery_receipt`]).
pub struct StoreSmppReceipts(Arc<dyn crate::router::stores::NotificationDataStore>);

impl StoreSmppReceipts {
    /// Receipts written to `store`.
    pub fn new(store: Arc<dyn crate::router::stores::NotificationDataStore>) -> Self {
        Self(store)
    }
}

impl std::fmt::Debug for StoreSmppReceipts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoreSmppReceipts").finish_non_exhaustive()
    }
}

#[async_trait::async_trait]
impl crate::smpp_session::SmppReceipts for StoreSmppReceipts {
    async fn receipt(
        &self,
        receipt: crate::smpp_session::SmppDeliveryReceipt,
        account: DeliveryConfig,
    ) {
        if !apply_smpp_delivery_receipt(self.0.as_ref(), &receipt, account).await {
            tracing::debug!(
                message_id = %receipt.message_id,
                "An SMPP delivery receipt named no SMS OneUptime sent."
            );
        }
    }
}

async fn apply_call_callback_update(
    store: &dyn crate::router::stores::NotificationDataStore,
    log: &crate::router::stores::CallLogCallbackRecord,
    next_status: &str,
    status_message: Option<&str>,
    error_code: Option<&str>,
    config: DeliveryConfig,
    provider: DeliveryProvider,
) {
    if !is_call_status_before_outcome(log.status.as_deref()) {
        return;
    }
    // Atomic CAS on CallLog.status so concurrent or duplicate provider callbacks count the
    // outcome and update server sending health at most once (`A4-T3-12`).
    let moved = store
        .move_call_log_status(
            &log.id,
            log.status.as_deref(),
            next_status,
            status_message,
            error_code,
        )
        .await
        .unwrap_or(false);
    if !moved {
        return;
    }
    // How the call ended, for OneUptime Health > Delivery: once, by the callback that moved it
    // (`recordCallEnd`).
    crate::delivery_reports::count_call_report(
        next_status,
        crate::delivery_reports::ReportedMessage {
            provider,
            config,
            is_on_call_page: log.user_on_call_log_timeline_id.is_some(),
            project_id: log.project_id.as_deref(),
            written_at: log.created_at,
        },
    );
    if let (Some(tid), Some((tl_status, tl_default_msg))) = (
        log.user_on_call_log_timeline_id.as_deref(),
        timeline_outcome_for_call_status(next_status),
    ) {
        let msg = status_message
            .filter(|s| !s.is_empty())
            .unwrap_or(tl_default_msg);
        let _ = store
            .record_on_call_timeline_provider_report(tid, tl_status, msg)
            .await;
    }
    // Only the server's own sending account updates server sending health (`ServerDeliveryReports.ts`).
    if config == DeliveryConfig::Server {
        if next_status == "Success" {
            let _ = store
                .record_server_sending_health(&ServerSendingOutcome::success(
                    ServerSendingChannel::Call,
                ))
                .await;
        } else if next_status == "Error" {
            let msg = status_message
                .filter(|s| !s.is_empty())
                .unwrap_or("Call failed");
            let _ = store
                .record_server_sending_health(&ServerSendingOutcome::recipient_refusal(
                    ServerSendingChannel::Call,
                    "",
                    msg,
                    error_code.map(str::to_owned),
                ))
                .await;
        }
    }
}

fn form_or_json_str(
    json_body: Option<&Value>,
    form_body: &BTreeMap<String, Vec<String>>,
    keys: &[&str],
) -> Option<String> {
    if let Some(val) = json_body {
        for key in keys {
            if let Some(s) = val.get(*key).and_then(Value::as_str) {
                let t = s.trim();
                if !t.is_empty() {
                    return Some(t.to_owned());
                }
            }
        }
    }
    for key in keys {
        if let Some(s) = form_body.get(*key).and_then(|v| v.first()) {
            let t = s.trim();
            if !t.is_empty() {
                return Some(t.to_owned());
            }
        }
    }
    None
}

// ============================================================================
// SMS Delivery-Status Callback Handlers (6 Routes)
// ============================================================================

/// `POST /sms/aws-status-callback/{token}` (`AwsDeliveryCallback.ts`).
pub async fn handle_aws_sms_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path(token): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // The accounts whose SNS subscription the event came in on.
    let provider = TelephonyProviderKind::AwsEndUserMessaging;
    let accounts = match accounts_of_callback_token(&state, &token, provider).await {
        Ok(accounts) => accounts,
        Err(error) => return secrets_unread(&headers, provider, &error),
    };
    if accounts.is_empty() {
        return json_error(StatusCode::FORBIDDEN, "invalid aws webhook token");
    }

    let Ok(envelope) = serde_json::from_slice::<Value>(&body) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid json");
    };
    let sns_type = envelope.get("Type").and_then(Value::as_str).unwrap_or("");
    if sns_type == "SubscriptionConfirmation" {
        let subscribe_url = envelope
            .get("SubscribeURL")
            .and_then(Value::as_str)
            .unwrap_or("");
        if !is_valid_aws_sns_subscribe_url(subscribe_url) {
            return json_error(StatusCode::FORBIDDEN, "invalid aws sns subscribe url");
        }
        let confirmed = confirm_aws_sns_subscription(subscribe_url).await;
        return (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "subscriptionValidated": true,
                "subscriptionConfirmed": confirmed
            })),
        )
            .into_response();
    }

    let payload: Value = if let Some(msg_str) = envelope.get("Message").and_then(Value::as_str) {
        serde_json::from_str::<Value>(msg_str).unwrap_or_else(|_| envelope.clone())
    } else {
        envelope
    };

    let event_type = payload
        .get("eventType")
        .or_else(|| payload.get("status"))
        .or_else(|| payload.pointer("/delivery/status"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let message_id = payload
        .get("originationMessageId")
        .or_else(|| payload.get("messageId"))
        .or_else(|| payload.pointer("/delivery/messageId"))
        .and_then(Value::as_str)
        .unwrap_or("");

    if let (Some(store), Some(next_status)) = (&state.data_store, map_aws_sms_status(event_type)) {
        if let Ok(Some(log)) = store.find_sms_log_by_provider_message_id(message_id).await {
            // A project's token reports only on its own project's messages.
            if !may_report_on(&accounts, log.project_id.as_deref()) {
                return json_error(StatusCode::FORBIDDEN, "invalid aws webhook token");
            }
            apply_sms_callback_update(
                store.as_ref(),
                &log,
                next_status,
                None,
                None,
                config_of_accounts(&accounts, log.project_id.as_deref()),
                DeliveryProvider::AwsEndUserMessaging,
            )
            .await;
        }
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /sms/telnyx-status-callback/{sms_log_id}/{token}` (`TelnyxDeliveryCallback.ts`).
pub async fn handle_telnyx_sms_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((sms_log_id, token)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "sms log store not configured");
    };
    let Ok(Some(log)) = store.find_sms_log_for_callback(&sms_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let secrets = webhook_secrets(
        &state,
        &headers,
        log.project_id.as_deref(),
        TelephonyProviderKind::Telnyx,
        false,
    )
    .await;
    let keys = match secrets {
        Ok(secrets) => secrets,
        Err(answer) => return answer,
    };
    let ts = header_str(&headers, "telnyx-timestamp");
    let sig = header_str(&headers, "telnyx-signature-ed25519");
    let now = Utc::now().timestamp();
    if keys.is_empty()
        || !keys
            .iter()
            .any(|k| verify_telnyx_webhook_signature(k, ts, sig, &body, now))
    {
        return json_error(StatusCode::FORBIDDEN, "invalid telnyx signature");
    }

    let parsed = serde_json::from_slice::<Value>(&body).ok();
    let raw_status = parsed
        .as_ref()
        .and_then(|v| {
            v.pointer("/data/payload/to/0/status")
                .or_else(|| v.pointer("/data/payload/status"))
                .or_else(|| v.get("status"))
                .and_then(Value::as_str)
        })
        .unwrap_or("");
    if let Some(next_status) = map_telnyx_sms_status(raw_status) {
        apply_sms_callback_update(
            store.as_ref(),
            &log,
            next_status,
            None,
            None,
            crate::delivery_reports::provider_config_of_query(query.as_deref()),
            DeliveryProvider::Telnyx,
        )
        .await;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /sms/vonage-status-callback/{sms_log_id}/{token}` (`VonageDeliveryCallback.ts`).
pub async fn handle_vonage_sms_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((sms_log_id, token)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "sms log store not configured");
    };
    let Ok(Some(log)) = store.find_sms_log_for_callback(&sms_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let secrets = webhook_secrets(
        &state,
        &headers,
        log.project_id.as_deref(),
        TelephonyProviderKind::Vonage,
        false,
    )
    .await;
    let secrets = match secrets {
        Ok(secrets) => secrets,
        Err(answer) => return answer,
    };
    if !secrets.is_empty() {
        let auth = header_str(&headers, "authorization");
        let now = Utc::now().timestamp();
        if !secrets
            .iter()
            .any(|s| verify_vonage_webhook_jwt(auth, s, &body, now))
        {
            return json_error(StatusCode::FORBIDDEN, "invalid vonage signature");
        }
    }

    let json_body = serde_json::from_slice::<Value>(&body).ok();
    let form_body = parse_form_params(&body);
    let raw_status =
        form_or_json_str(json_body.as_ref(), &form_body, &["status"]).unwrap_or_default();
    if let Some(next_status) = map_vonage_sms_status(&raw_status) {
        apply_sms_callback_update(
            store.as_ref(),
            &log,
            next_status,
            None,
            None,
            crate::delivery_reports::provider_config_of_query(query.as_deref()),
            DeliveryProvider::Vonage,
        )
        .await;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /sms/plivo-status-callback/{sms_log_id}/{token}` (`PlivoDeliveryCallback.ts`).
pub async fn handle_plivo_sms_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((sms_log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "sms log store not configured");
    };
    let Ok(Some(log)) = store.find_sms_log_for_callback(&sms_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let secrets = webhook_secrets(
        &state,
        &headers,
        log.project_id.as_deref(),
        TelephonyProviderKind::Plivo,
        false,
    )
    .await;
    let tokens = match secrets {
        Ok(secrets) => secrets,
        Err(answer) => return answer,
    };
    let sig = header_str(&headers, "x-plivo-signature-v3").unwrap_or("");
    let nonce = header_str(&headers, "x-plivo-signature-v3-nonce").unwrap_or("");
    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    let form_body = parse_form_params(&body);
    let sig_ok = !tokens.is_empty()
        && tokens.iter().any(|auth_tok| {
            urls.iter()
                .any(|url| verify_plivo_v3_signature(auth_tok, url, &form_body, nonce, sig))
        });
    if !sig_ok {
        return json_error(StatusCode::FORBIDDEN, "invalid plivo signature");
    }

    let json_body = serde_json::from_slice::<Value>(&body).ok();
    let raw_status = form_or_json_str(
        json_body.as_ref(),
        &form_body,
        &["Status", "MessageStatus", "status"],
    )
    .unwrap_or_default();
    if let Some(next_status) = map_plivo_sms_status(&raw_status) {
        apply_sms_callback_update(
            store.as_ref(),
            &log,
            next_status,
            None,
            None,
            crate::delivery_reports::provider_config_of_query(uri.query()),
            DeliveryProvider::Plivo,
        )
        .await;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /sms/azure-acs-events/{token}` (`AzureAcsEventCallback.ts`).
pub async fn handle_azure_acs_sms_events(
    State(state): State<Arc<NotificationRouterState>>,
    Path(token): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    // The accounts whose Event Grid subscription the events came in on.
    let provider = TelephonyProviderKind::AzureAcs;
    let accounts = match accounts_of_callback_token(&state, &token, provider).await {
        Ok(accounts) => accounts,
        Err(error) => return secrets_unread(&headers, provider, &error),
    };
    if accounts.is_empty() {
        return json_error(StatusCode::FORBIDDEN, "invalid azure webhook secret");
    }

    let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid json");
    };
    let events: Vec<&Value> = match parsed.as_array() {
        Some(arr) => arr.iter().collect(),
        None => vec![&parsed],
    };
    for ev in &events {
        let ev_type = ev.get("eventType").and_then(Value::as_str).unwrap_or("");
        if ev_type == "Microsoft.EventGrid.SubscriptionValidationEvent" {
            if let Some(code) = ev.pointer("/data/validationCode").and_then(Value::as_str) {
                return (StatusCode::OK, Json(json!({ "validationResponse": code })))
                    .into_response();
            }
        }
    }
    if let Some(store) = &state.data_store {
        for ev in events {
            let ev_type = ev.get("eventType").and_then(Value::as_str).unwrap_or("");
            if ev_type == "Microsoft.Communication.SMSDeliveryReportReceived" {
                let message_id = ev
                    .pointer("/data/messageId")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                let delivery_status = ev
                    .pointer("/data/deliveryStatus")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if let Some(next_status) = map_azure_sms_status(delivery_status) {
                    if let Ok(Some(log)) =
                        store.find_sms_log_by_provider_message_id(message_id).await
                    {
                        // A project's secret reports only on its own project's messages.
                        if may_report_on(&accounts, log.project_id.as_deref()) {
                            apply_sms_callback_update(
                                store.as_ref(),
                                &log,
                                next_status,
                                None,
                                None,
                                config_of_accounts(&accounts, log.project_id.as_deref()),
                                DeliveryProvider::AzureCommunicationServices,
                            )
                            .await;
                        }
                    }
                }
            }
        }
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /sms/sinch-status-callback/{sms_log_id}/{token}` (`SinchDeliveryCallback.ts`).
pub async fn handle_sinch_sms_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((sms_log_id, token)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "sms log store not configured");
    };
    let Ok(Some(log)) = store.find_sms_log_for_callback(&sms_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let parsed = serde_json::from_slice::<Value>(&body).ok();
    let raw_status = parsed
        .as_ref()
        .and_then(|v| {
            v.get("status")
                .or_else(|| v.pointer("/statuses/0/status"))
                .and_then(Value::as_str)
        })
        .unwrap_or("");
    if let Some(next_status) = map_sinch_sms_status(raw_status) {
        apply_sms_callback_update(
            store.as_ref(),
            &log,
            next_status,
            None,
            None,
            crate::delivery_reports::provider_config_of_query(query.as_deref()),
            DeliveryProvider::Sinch,
        )
        .await;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

// ============================================================================
// Call Delivery-Status & Answer Callback Handlers (7 Routes)
// ============================================================================

/// `POST /call/telnyx-status-callback/{call_log_id}/{token}` (`TelnyxDeliveryCallback.ts`).
pub async fn handle_telnyx_call_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let Ok(Some(log)) = store.find_call_log_for_callback(&call_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let secrets = webhook_secrets(
        &state,
        &headers,
        log.project_id.as_deref(),
        TelephonyProviderKind::Telnyx,
        true,
    )
    .await;
    let keys = match secrets {
        Ok(secrets) => secrets,
        Err(answer) => return answer,
    };
    let ts = header_str(&headers, "telnyx-timestamp");
    let sig = header_str(&headers, "telnyx-signature-ed25519");
    let now = Utc::now().timestamp();
    if keys.is_empty()
        || !keys
            .iter()
            .any(|k| verify_telnyx_webhook_signature(k, ts, sig, &body, now))
    {
        return json_error(StatusCode::FORBIDDEN, "invalid telnyx signature");
    }

    let json_body = serde_json::from_slice::<Value>(&body).ok();
    let form_body = parse_form_params(&body);
    let call_status = form_or_json_str(
        json_body.as_ref(),
        &form_body,
        &["CallStatus", "callStatus", "status"],
    )
    .or_else(|| {
        json_body
            .as_ref()
            .and_then(|v| v.pointer("/data/event_type").and_then(Value::as_str))
            .map(str::to_owned)
    })
    .unwrap_or_default();
    let answered_by = form_or_json_str(
        json_body.as_ref(),
        &form_body,
        &["AnsweredBy", "answeredBy"],
    )
    .unwrap_or_default();

    if let Some(next_status) = map_telnyx_call_status(&call_status, &answered_by) {
        apply_call_callback_update(
            store.as_ref(),
            &log,
            next_status,
            None,
            None,
            crate::delivery_reports::provider_config_of_query(query.as_deref()),
            DeliveryProvider::Telnyx,
        )
        .await;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /call/vonage-status-callback/{call_log_id}/{token}` (`VonageDeliveryCallback.ts`).
pub async fn handle_vonage_call_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let Ok(Some(log)) = store.find_call_log_for_callback(&call_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let secrets = webhook_secrets(
        &state,
        &headers,
        log.project_id.as_deref(),
        TelephonyProviderKind::Vonage,
        true,
    )
    .await;
    let secrets = match secrets {
        Ok(secrets) => secrets,
        Err(answer) => return answer,
    };
    if !secrets.is_empty() {
        let auth = header_str(&headers, "authorization");
        let now = Utc::now().timestamp();
        if !secrets
            .iter()
            .any(|s| verify_vonage_webhook_jwt(auth, s, &body, now))
        {
            return json_error(StatusCode::FORBIDDEN, "invalid vonage signature");
        }
    }

    let parsed = serde_json::from_slice::<Value>(&body).ok();
    let raw_status = parsed
        .as_ref()
        .and_then(|v| v.get("status").and_then(Value::as_str))
        .unwrap_or("");
    if let Some(next_status) = map_vonage_call_status(raw_status) {
        apply_call_callback_update(
            store.as_ref(),
            &log,
            next_status,
            None,
            None,
            crate::delivery_reports::provider_config_of_query(query.as_deref()),
            DeliveryProvider::Vonage,
        )
        .await;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /call/plivo-answer/{call_log_id}/{token}` (`PlivoDeliveryCallback.ts`):
/// returns Plivo `<Response><Speak>...</Speak><Hangup/></Response>` XML.
pub async fn handle_plivo_answer_webhook(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let Ok(Some(log)) = store.find_call_log_for_callback(&call_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let secrets = webhook_secrets(
        &state,
        &headers,
        log.project_id.as_deref(),
        TelephonyProviderKind::Plivo,
        true,
    )
    .await;
    let tokens = match secrets {
        Ok(secrets) => secrets,
        Err(answer) => return answer,
    };
    let sig = header_str(&headers, "x-plivo-signature-v3").unwrap_or("");
    let nonce = header_str(&headers, "x-plivo-signature-v3-nonce").unwrap_or("");
    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    let form_body = parse_form_params(&body);
    let sig_ok = !tokens.is_empty()
        && tokens.iter().any(|auth_tok| {
            urls.iter()
                .any(|url| verify_plivo_v3_signature(auth_tok, url, &form_body, nonce, sig))
        });
    if !sig_ok {
        return json_error(StatusCode::FORBIDDEN, "invalid plivo signature");
    }

    let xml = match call_words(&state, store.as_ref(), &log.id).await {
        Some(call_data) => {
            let voice = call_data.get("voice").and_then(Value::as_str);
            let lang = call_data.get("language").and_then(Value::as_str);
            let steps: Vec<crate::voice_sms::TwimlStep> = call_data
                .get("steps")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let fallback_msg = extract_spoken_message(&call_data);
            if !steps.is_empty() {
                crate::voice_sms::build_plivo_voice_xml_with_steps(
                    &steps,
                    fallback_msg.as_deref(),
                    voice,
                    lang,
                )
            } else if let Some(msg) = fallback_msg {
                build_plivo_voice_xml(&msg, voice, lang)
            } else {
                FALLBACK_PLIVO_XML.to_owned()
            }
        }
        None => FALLBACK_PLIVO_XML.to_owned(),
    };
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
        xml,
    )
        .into_response()
}

/// `POST /call/plivo-status-callback/{call_log_id}/{token}` (`PlivoDeliveryCallback.ts`).
pub async fn handle_plivo_call_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let Ok(Some(log)) = store.find_call_log_for_callback(&call_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let secrets = webhook_secrets(
        &state,
        &headers,
        log.project_id.as_deref(),
        TelephonyProviderKind::Plivo,
        true,
    )
    .await;
    let tokens = match secrets {
        Ok(secrets) => secrets,
        Err(answer) => return answer,
    };
    let sig = header_str(&headers, "x-plivo-signature-v3").unwrap_or("");
    let nonce = header_str(&headers, "x-plivo-signature-v3-nonce").unwrap_or("");
    let urls = twilio_webhook_urls(&state.twilio_public_base_url, &headers, &uri);
    let form_body = parse_form_params(&body);
    let sig_ok = !tokens.is_empty()
        && tokens.iter().any(|auth_tok| {
            urls.iter()
                .any(|url| verify_plivo_v3_signature(auth_tok, url, &form_body, nonce, sig))
        });
    if !sig_ok {
        return json_error(StatusCode::FORBIDDEN, "invalid plivo signature");
    }

    let json_body = serde_json::from_slice::<Value>(&body).ok();
    let call_status = form_or_json_str(json_body.as_ref(), &form_body, &["CallStatus", "status"])
        .unwrap_or_default();
    let machine = form_or_json_str(json_body.as_ref(), &form_body, &["Machine", "machine"])
        .unwrap_or_default();
    if let Some(next_status) = map_plivo_call_status(&call_status, &machine) {
        apply_call_callback_update(
            store.as_ref(),
            &log,
            next_status,
            None,
            None,
            crate::delivery_reports::provider_config_of_query(uri.query()),
            DeliveryProvider::Plivo,
        )
        .await;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /call/azure-acs-events/{call_log_id}/{token}` (`AzureAcsEventCallback.ts`).
pub async fn handle_azure_acs_call_events(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let Ok(Some(log)) = store.find_call_log_for_callback(&call_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid json");
    };
    let events: Vec<&Value> = match parsed.as_array() {
        Some(arr) => arr.iter().collect(),
        None => vec![&parsed],
    };
    for ev in &events {
        let ev_type = ev
            .get("type")
            .or_else(|| ev.get("eventType"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if ev_type == "Microsoft.EventGrid.SubscriptionValidationEvent" {
            if let Some(code) = ev.pointer("/data/validationCode").and_then(Value::as_str) {
                return (StatusCode::OK, Json(json!({ "validationResponse": code })))
                    .into_response();
            }
        }
        if ev_type == "Microsoft.Communication.RecognizeCompleted" {
            let tone = ev
                .pointer("/data/recognizeResult/dtmfResult/tones/0")
                .or_else(|| ev.pointer("/data/dtmfResult/tones/0"))
                .or_else(|| ev.pointer("/data/tones/0"))
                .and_then(Value::as_str)
                .unwrap_or("");
            if let (Some(digit), Some(tid)) = (
                map_azure_dtmf_tone(tone),
                log.user_on_call_log_timeline_id.as_deref(),
            ) {
                if let Err(err) = store.apply_on_call_keypad_digit(tid, digit).await {
                    tracing::error!(
                        error = %err,
                        timeline_id = tid,
                        digit,
                        call_log_id = %log.id,
                        "Failed to apply Azure ACS DTMF keypad digit on on-call timeline"
                    );
                    return json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "failed to apply keypad action",
                    );
                }
            }
            continue;
        }
        if ev_type == "Microsoft.Communication.CreateCallFailed" {
            let sub_code = ev
                .pointer("/data/resultInformation/subCode")
                .or_else(|| ev.pointer("/data/resultInformation/code"))
                .and_then(Value::as_u64);
            let reason = ev
                .pointer("/data/resultInformation/message")
                .and_then(Value::as_str);
            let next_status = match sub_code {
                Some(486) => "Busy",
                Some(480) | Some(408) => "Missed Call",
                _ => "Error",
            };
            let code_str = sub_code.map(|c| c.to_string());
            apply_call_callback_update(
                store.as_ref(),
                &log,
                next_status,
                reason,
                code_str.as_deref(),
                crate::delivery_reports::provider_config_of_query(query.as_deref()),
                DeliveryProvider::AzureCommunicationServices,
            )
            .await;
            continue;
        }
        if let Some(next_status) = map_azure_call_event_status(ev_type) {
            apply_call_callback_update(
                store.as_ref(),
                &log,
                next_status,
                None,
                None,
                crate::delivery_reports::provider_config_of_query(query.as_deref()),
                DeliveryProvider::AzureCommunicationServices,
            )
            .await;
        }
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// `POST /call/sinch-voice-callback` (`SinchDeliveryCallback.ts`).
pub async fn handle_sinch_voice_callback(
    State(state): State<Arc<NotificationRouterState>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let mut apps = state.alt_callback_secrets.sinch_voice_apps.clone();
    if let Some(store) = &state.data_store {
        if let Ok(server_cfg) = store.load_server_telephony_config().await {
            if let Some(alt) = server_cfg
                .call_alt_provider
                .as_ref()
                .filter(|c| c.kind == TelephonyProviderKind::Sinch)
            {
                if !alt.api_key.is_empty() {
                    if let Some(secret) = alt.api_secret.as_deref().filter(|s| !s.is_empty()) {
                        apps.push(SinchVoiceAppSecret {
                            application_key: alt.api_key.clone(),
                            application_secret: secret.to_owned(),
                            project_id: None,
                        });
                    }
                }
            }
        }
        if let Ok(configs) = store.list_call_sms_configs_by_provider(None, "Sinch").await {
            for cfg in configs {
                let sec = parse_secrets_object(cfg.provider_secrets.as_deref());
                let cfg_map = cfg
                    .provider_config
                    .as_ref()
                    .and_then(Value::as_object)
                    .cloned()
                    .unwrap_or_default();
                if let (Some(app_key), Some(app_secret)) = (
                    read_json_str(&cfg_map, &["applicationKey", "application_key"]),
                    read_json_str(&sec, &["applicationSecret", "application_secret"]),
                ) {
                    apps.push(SinchVoiceAppSecret {
                        application_key: app_key,
                        application_secret: app_secret,
                        project_id: Some(cfg.project_id),
                    });
                }
            }
        }
    }

    let raw_body = String::from_utf8_lossy(&body);
    let content_type = header_str(&headers, "content-type").unwrap_or("application/json");
    let ts_header = header_str(&headers, "x-timestamp");
    let auth_header = header_str(&headers, "authorization");
    let path = uri.path();
    let rewritten_path = crate::voice_sms::rewrite_twilio_public_path(path);

    let signed_by: Vec<Option<String>> = apps
        .iter()
        .filter(|app| {
            verify_sinch_voice_callback_signature(
                "POST",
                path,
                &raw_body,
                content_type,
                ts_header,
                auth_header,
                &app.application_key,
                &app.application_secret,
            ) || (rewritten_path != path
                && verify_sinch_voice_callback_signature(
                    "POST",
                    &rewritten_path,
                    &raw_body,
                    content_type,
                    ts_header,
                    auth_header,
                    &app.application_key,
                    &app.application_secret,
                ))
        })
        .map(|app| app.project_id.clone())
        .collect();
    if signed_by.is_empty() {
        return json_error(StatusCode::FORBIDDEN, "invalid sinch voice signature");
    }
    // A project's application acts only on its own project's calls.
    let refused = || json_error(StatusCode::FORBIDDEN, "invalid sinch voice signature");

    let Ok(event) = serde_json::from_slice::<Value>(&body) else {
        return json_error(StatusCode::BAD_REQUEST, "invalid json");
    };
    let ev_name = event
        .get("event")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    let call_id = event
        .get("callid")
        .or_else(|| event.get("callId"))
        .and_then(Value::as_str)
        .unwrap_or("");

    if ev_name == "pie" {
        let digit = event
            .pointer("/menuResult/value")
            .or_else(|| event.pointer("/menuResult/input"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if let Some(store) = &state.data_store {
            match store.find_call_log_by_provider_call_id(call_id).await {
                Ok(Some(log)) => {
                    if !may_report_on(&signed_by, log.project_id.as_deref()) {
                        return refused();
                    }
                    if let Some(tid) = log.user_on_call_log_timeline_id.as_deref() {
                        if let Err(err) = store.apply_on_call_keypad_digit(tid, digit).await {
                            tracing::error!(
                                error = %err,
                                timeline_id = tid,
                                digit,
                                call_log_id = %log.id,
                                "Failed to apply Sinch DTMF keypad digit on on-call timeline"
                            );
                            return json_error(
                                StatusCode::INTERNAL_SERVER_ERROR,
                                "failed to apply keypad action",
                            );
                        }
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::error!(
                        error = %err,
                        provider_call_id = call_id,
                        "Failed to look up CallLog for Sinch PIE callback"
                    );
                    return json_error(
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "failed to look up call log",
                    );
                }
            }
        }
        return (
            StatusCode::OK,
            Json(json!({
                "action": { "name": "hangup" }
            })),
        )
            .into_response();
    }

    if ev_name == "dice" {
        let result = event.get("result").and_then(Value::as_str).unwrap_or("");
        let reason = event.get("reason").and_then(Value::as_str).unwrap_or("");
        if let (Some(store), Some(next_status)) =
            (&state.data_store, map_sinch_dice_outcome(result, reason))
        {
            if let Ok(Some(log)) = store.find_call_log_by_provider_call_id(call_id).await {
                if !may_report_on(&signed_by, log.project_id.as_deref()) {
                    return refused();
                }
                apply_call_callback_update(
                    store.as_ref(),
                    &log,
                    next_status,
                    None,
                    None,
                    config_of_accounts(&signed_by, log.project_id.as_deref()),
                    DeliveryProvider::Sinch,
                )
                .await;
            }
        }
        return (StatusCode::OK, Json(json!({ "ok": true }))).into_response();
    }

    // ACE / ICE: return SVAML `runMenu` DTMF instruction when the call carries a Gather step,
    // otherwise speak the alert message and hang up (`A4-T3-16`).
    let mut spoken = "OneUptime alert notification.".to_owned();
    let mut dtmf_svaml: Option<Value> = None;
    if let Some(store) = &state.data_store {
        if let Ok(Some(log)) = store.find_call_log_by_provider_call_id(call_id).await {
            if !may_report_on(&signed_by, log.project_id.as_deref()) {
                return refused();
            }
            if let Some(call_data) = call_words(&state, store.as_ref(), &log.id).await {
                if let Some(msg) = extract_spoken_message(&call_data) {
                    spoken = msg;
                }
                let lang = call_data.get("language").and_then(Value::as_str);
                if let Some(steps) = call_data.get("steps").and_then(|v| {
                    serde_json::from_value::<Vec<crate::voice_sms::TwimlStep>>(v.clone()).ok()
                }) {
                    if let Some(gather) = steps.iter().find_map(|s| match s {
                        crate::voice_sms::TwimlStep::Gather {
                            action_url,
                            num_digits,
                            timeout_seconds,
                            intro_message,
                            no_input_message,
                        } if *num_digits > 0 => Some(crate::voice_sms::AlternativeCallGather {
                            num_digits: *num_digits,
                            timeout_seconds: *timeout_seconds,
                            action_url: (!action_url.trim().is_empty()).then(|| action_url.clone()),
                            intro_message: (!intro_message.trim().is_empty())
                                .then(|| intro_message.clone()),
                            no_input_message: no_input_message.clone(),
                        }),
                        _ => None,
                    }) {
                        dtmf_svaml = Some(crate::voice_sms::build_sinch_ace_dtmf_svaml(
                            &spoken, lang, &gather,
                        ));
                    }
                }
            }
        }
    }
    if let Some(svaml) = dtmf_svaml {
        return (StatusCode::OK, Json(svaml)).into_response();
    }
    (
        StatusCode::OK,
        Json(json!({
            "instructions": [{ "name": "say", "text": spoken }],
            "action": { "name": "hangup" }
        })),
    )
        .into_response()
}

/// `POST /call/sip-status-callback/{call_log_id}/{token}` (`SipVoiceGatewayCallback.ts`).
pub async fn handle_sip_voice_gateway_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Some(store) = &state.data_store else {
        return json_error(StatusCode::FORBIDDEN, "call log store not configured");
    };
    let Ok(Some(log)) = store.find_call_log_for_callback(&call_log_id).await else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback");
    };
    let Some(expected_token) = log.status_callback_token.as_deref() else {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    };
    if !constant_time_str_eq(expected_token, &token) {
        return json_error(StatusCode::FORBIDDEN, "invalid callback token");
    }

    let secrets = webhook_secrets(
        &state,
        &headers,
        log.project_id.as_deref(),
        TelephonyProviderKind::SipVoiceGateway,
        true,
    )
    .await;
    let secrets = match secrets {
        Ok(secrets) => secrets,
        Err(answer) => return answer,
    };
    let sig = header_str(&headers, "x-oneuptime-signature").unwrap_or("");
    let raw_body = String::from_utf8_lossy(&body);
    // Parity with Node SipVoiceGatewayCallback.ts (#14454 Finding 2):
    // When a shared secret is configured, verify HMAC; when no secret is configured,
    // authenticate on the per-call statusCallbackToken alone.
    if !secrets.is_empty()
        && !secrets
            .iter()
            .any(|sec| verify_sip_voice_gateway_signature(&raw_body, sig, sec))
    {
        return json_error(StatusCode::FORBIDDEN, "invalid sip voice gateway signature");
    }

    let parsed = serde_json::from_slice::<Value>(&body).ok();
    let raw_status = parsed
        .as_ref()
        .and_then(|v| {
            v.get("status")
                .or_else(|| v.get("outcome"))
                .or_else(|| v.get("callStatus"))
                .and_then(Value::as_str)
        })
        .unwrap_or("");
    let sip_code = parsed.as_ref().and_then(|v| {
        v.get("sipStatusCode")
            .or_else(|| v.get("sipCode"))
            .and_then(|c| {
                c.as_u64()
                    .map(|n| n.to_string())
                    .or_else(|| c.as_str().map(str::to_owned))
            })
    });
    let dtmf_digit = parsed
        .as_ref()
        .and_then(|v| v.get("dtmfDigit").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let composed_message = Some(sip_voice_gateway_status_message(
        parsed.as_ref(),
        raw_status,
        sip_code.as_deref(),
        dtmf_digit,
    ));

    if let (Some(digit), Some(tid)) = (dtmf_digit, log.user_on_call_log_timeline_id.as_deref()) {
        if matches!(digit, "1" | "2" | "3") {
            if let Err(err) = store.apply_on_call_keypad_digit(tid, digit).await {
                tracing::error!(
                    error = %err,
                    timeline_id = tid,
                    digit,
                    call_log_id = %log.id,
                    "Failed to apply SIP Voice Gateway DTMF keypad digit on on-call timeline"
                );
                return json_error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "failed to apply keypad action",
                );
            }
        }
    }

    if let Some(next_status) = map_sip_voice_gateway_outcome(raw_status) {
        apply_call_callback_update(
            store.as_ref(),
            &log,
            next_status,
            composed_message.as_deref(),
            sip_code.as_deref(),
            crate::delivery_reports::provider_config_of_query(query.as_deref()),
            DeliveryProvider::SipVoiceGateway,
        )
        .await;
    }
    (StatusCode::OK, Json(json!({ "ok": true }))).into_response()
}

/// What a SIP Voice Gateway status callback writes as the call's status message, as Node's
/// `processSipVoiceGatewayStatusCallback` wrote it: the gateway's `statusMessage` (else that
/// the gateway reported the status), then its SIP code and the key pressed, in brackets.
pub fn sip_voice_gateway_status_message(
    body: Option<&Value>,
    raw_status: &str,
    sip_code: Option<&str>,
    dtmf_digit: Option<&str>,
) -> String {
    let base = body
        .and_then(|v| v.get("statusMessage"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or_else(
            || format!("SIP Voice Gateway reported call status: {raw_status}."),
            str::to_owned,
        );
    let details: Vec<String> = sip_code
        .map(|code| format!("SIP {code}"))
        .into_iter()
        .chain(dtmf_digit.map(|digit| format!("DTMF {digit}")))
        .collect();
    if details.is_empty() {
        base
    } else {
        format!("{base} ({})", details.join(", "))
    }
}

/// What a call says, for a provider that asks for it once the call is answered: what the call
/// log holds or, of a call that holds a secret, what is kept beside it.
async fn call_words(
    state: &NotificationRouterState,
    store: &dyn NotificationDataStore,
    call_log_id: &str,
) -> Option<Value> {
    if let Some(cache) = &state.cache {
        if let Some(kept) = kept_call_words(cache.as_ref(), call_log_id).await {
            return Some(kept);
        }
    }
    let logged = store.find_call_log_call_data(call_log_id).await.ok()??;
    (logged.get("message").and_then(Value::as_str) != Some(CALL_NOT_LOGGED)).then_some(logged)
}

fn extract_spoken_message(call_data: &Value) -> Option<String> {
    if let Some(msg) = call_data.get("message").and_then(Value::as_str) {
        let t = msg.trim();
        if !t.is_empty() {
            return Some(t.to_owned());
        }
    }
    let items = call_data
        .get("steps")
        .or_else(|| call_data.get("data"))
        .and_then(Value::as_array)?;
    let mut parts = Vec::new();
    for item in items {
        if let Some(msg) = item
            .get("message")
            .or_else(|| item.get("sayMessage"))
            .and_then(Value::as_str)
        {
            let t = msg.trim();
            if !t.is_empty() {
                parts.push(t.to_owned());
            }
        }
    }
    (!parts.is_empty()).then(|| parts.join(" "))
}

#[cfg(test)]
mod a4_t3_12_tests {
    use super::*;
    use crate::router::stores::{
        CallLogCallbackRecord, NewCallLog, NewSmsLog, NewWorkspaceLog, NotificationDataStore,
        ProjectCallSmsConfigRecord, SmsLogCallbackRecord, UserContactRecord, UserPushDeviceRecord,
    };
    use async_trait::async_trait;
    use ou_db_pg::DbError;
    use parking_lot::Mutex;
    use uuid::Uuid;

    #[derive(Debug)]
    struct CallbackTestStore {
        sms_status: Mutex<Option<String>>,
        call_status: Mutex<Option<String>>,
        server_health_calls: Mutex<Vec<ServerSendingOutcome>>,
        timeline_reports: Mutex<Vec<(String, String)>>,
    }

    impl CallbackTestStore {
        fn new(sms: &str, call: &str) -> Self {
            Self {
                sms_status: Mutex::new(Some(sms.to_owned())),
                call_status: Mutex::new(Some(call.to_owned())),
                server_health_calls: Mutex::new(Vec::new()),
                timeline_reports: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl NotificationDataStore for CallbackTestStore {
        async fn find_call_sms_config(
            &self,
            _: &str,
        ) -> Result<Option<ProjectCallSmsConfigRecord>, DbError> {
            Ok(None)
        }
        async fn list_project_twilio_auth_tokens(&self, _: &str) -> Result<Vec<String>, DbError> {
            Ok(Vec::new())
        }
        async fn create_sms_log(&self, _: &NewSmsLog) -> Result<String, DbError> {
            Ok(Uuid::new_v4().to_string())
        }
        async fn find_sms_log_for_callback(
            &self,
            _: &str,
        ) -> Result<Option<SmsLogCallbackRecord>, DbError> {
            Ok(None)
        }
        async fn update_sms_log_status(
            &self,
            _: &str,
            status: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<(), DbError> {
            *self.sms_status.lock() = Some(status.to_owned());
            Ok(())
        }
        async fn move_sms_log_status(
            &self,
            _: &str,
            from: Option<&str>,
            status: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<bool, DbError> {
            let mut guard = self.sms_status.lock();
            if guard.as_deref() == from {
                *guard = Some(status.to_owned());
                Ok(true)
            } else {
                Ok(false)
            }
        }
        async fn create_call_log(&self, _: &NewCallLog) -> Result<String, DbError> {
            Ok(Uuid::new_v4().to_string())
        }
        async fn find_call_log_for_callback(
            &self,
            _: &str,
        ) -> Result<Option<CallLogCallbackRecord>, DbError> {
            Ok(None)
        }
        async fn update_call_log_status(
            &self,
            _: &str,
            status: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<(), DbError> {
            *self.call_status.lock() = Some(status.to_owned());
            Ok(())
        }
        async fn move_call_log_status(
            &self,
            _: &str,
            from: Option<&str>,
            status: &str,
            _: Option<&str>,
            _: Option<&str>,
        ) -> Result<bool, DbError> {
            let mut guard = self.call_status.lock();
            if guard.as_deref() == from {
                *guard = Some(status.to_owned());
                Ok(true)
            } else {
                Ok(false)
            }
        }
        async fn create_workspace_log(&self, _: &NewWorkspaceLog) -> Result<String, DbError> {
            Ok(Uuid::new_v4().to_string())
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
        async fn record_on_call_timeline_provider_report(
            &self,
            timeline_id: &str,
            status: &str,
            _: &str,
        ) -> Result<bool, DbError> {
            self.timeline_reports
                .lock()
                .push((timeline_id.to_owned(), status.to_owned()));
            Ok(true)
        }
        async fn record_server_sending_health(
            &self,
            outcome: &ServerSendingOutcome,
        ) -> Result<(), DbError> {
            self.server_health_calls.lock().push(outcome.clone());
            Ok(())
        }
    }

    #[tokio::test]
    async fn a4_t3_12_sms_and_call_callbacks_scope_server_health_and_dedupe_atomically() {
        // 1. Project-configured SMS callback must NOT record server sending health.
        let project_store = CallbackTestStore::new("Sent", "Calling");
        let sms_log = SmsLogCallbackRecord {
            id: Uuid::new_v4().to_string(),
            project_id: Some(Uuid::new_v4().to_string()),
            status: Some("Sent".to_owned()),
            status_callback_token: Some("tok".to_owned()),
            user_on_call_log_timeline_id: Some(Uuid::new_v4().to_string()),
            created_at: Some(Utc::now()),
        };
        apply_sms_callback_update(
            &project_store,
            &sms_log,
            "Failed",
            Some("carrier rejected"),
            Some("30034"),
            DeliveryConfig::Project,
            DeliveryProvider::Plivo,
        )
        .await;
        assert_eq!(project_store.sms_status.lock().as_deref(), Some("Failed"));
        assert!(
            project_store.server_health_calls.lock().is_empty(),
            "project SMS callback must never write server sending health"
        );
        assert_eq!(project_store.timeline_reports.lock().len(), 1);

        // 2. Server-configured SMS callback records server health ONCE; duplicate CAS fails.
        let server_store = CallbackTestStore::new("Sent", "Calling");
        apply_sms_callback_update(
            &server_store,
            &sms_log,
            "Delivered",
            None,
            None,
            DeliveryConfig::Server,
            DeliveryProvider::Plivo,
        )
        .await;
        // Duplicate delivery with stale snapshot `sms_log.status = Some("Sent")` must be a no-op!
        apply_sms_callback_update(
            &server_store,
            &sms_log,
            "Delivered",
            None,
            None,
            DeliveryConfig::Server,
            DeliveryProvider::Plivo,
        )
        .await;
        assert_eq!(server_store.server_health_calls.lock().len(), 1);

        // 3. Project call callback must NOT record server sending health.
        let call_log = CallLogCallbackRecord {
            id: Uuid::new_v4().to_string(),
            project_id: Some(Uuid::new_v4().to_string()),
            status: Some("Calling".to_owned()),
            status_callback_token: Some("tok".to_owned()),
            user_on_call_log_timeline_id: Some(Uuid::new_v4().to_string()),
            created_at: Some(Utc::now()),
        };
        apply_call_callback_update(
            &project_store,
            &call_log,
            "Error",
            Some("no answer"),
            Some("480"),
            DeliveryConfig::Project,
            DeliveryProvider::Telnyx,
        )
        .await;
        assert_eq!(project_store.call_status.lock().as_deref(), Some("Error"));
        assert!(
            project_store.server_health_calls.lock().is_empty(),
            "project call callback must never write server sending health"
        );

        // 4. Server call callback transitions atomically and only records health & timeline ONCE.
        let server_call_store = CallbackTestStore::new("Sent", "Calling");
        apply_call_callback_update(
            &server_call_store,
            &call_log,
            "Success",
            None,
            None,
            DeliveryConfig::Server,
            DeliveryProvider::Telnyx,
        )
        .await;
        // Concurrent duplicate callback reading the same pre-outcome snapshot must NOT double-count.
        apply_call_callback_update(
            &server_call_store,
            &call_log,
            "Success",
            None,
            None,
            DeliveryConfig::Server,
            DeliveryProvider::Telnyx,
        )
        .await;
        assert_eq!(server_call_store.server_health_calls.lock().len(), 1);
        assert_eq!(server_call_store.timeline_reports.lock().len(), 0);

        // 5. Server failed call callback records both server health & timeline report ONCE.
        let server_call_err_store = CallbackTestStore::new("Sent", "Calling");
        apply_call_callback_update(
            &server_call_err_store,
            &call_log,
            "Error",
            Some("network error"),
            Some("503"),
            DeliveryConfig::Server,
            DeliveryProvider::Telnyx,
        )
        .await;
        apply_call_callback_update(
            &server_call_err_store,
            &call_log,
            "Error",
            Some("network error"),
            Some("503"),
            DeliveryConfig::Server,
            DeliveryProvider::Telnyx,
        )
        .await;
        assert_eq!(server_call_err_store.server_health_calls.lock().len(), 1);
        assert_eq!(server_call_err_store.timeline_reports.lock().len(), 1);
    }
}
