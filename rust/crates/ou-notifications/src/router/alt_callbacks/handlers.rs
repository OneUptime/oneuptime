//! Alternative telephony provider SMS and voice delivery-status / answer webhook handlers.

use crate::delivery_reports::provider_config_of_query;
use crate::router::provider_reports::{
    not_taken, reported_call, reported_sms, take_call_report, take_sms_report, taken,
    ProviderReport,
};
use crate::router::{
    answers, constant_time_str_eq, header_str, json_error, parse_form_params, signed_addresses,
    NotificationDataStore, NotificationRouterState,
};
use crate::secret_messages::{kept_call_words, CALL_NOT_LOGGED};
use crate::smpp_session::{SmppDeliveryReceipt, SmppReceipts};
use crate::twilio_requests::public_path;
use crate::voice_sms::{
    build_plivo_voice_xml, build_plivo_voice_xml_with_steps, plivo_answer_of_log,
    verify_plivo_v3_signature, verify_sip_voice_gateway_signature, words_of_an_unknown_call,
    AlternativeCallGather, TelephonyProviderKind, TwimlStep,
};
use axum::body::Bytes;
use axum::extract::{OriginalUri, Path, RawQuery, State};
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::Utc;
use ou_db_pg::DbError;
use ou_delivery_ledger::{DeliveryConfig, DeliveryProvider};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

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
        TelephonyProviderKind::AwsEndUserMessaging | TelephonyProviderKind::AmazonSns => {
            &secrets.aws_webhook_verify_tokens
        }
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

/// A request to a webhook, as far as its signature covers it.
pub(super) struct ProviderRequest<'a> {
    pub(super) headers: &'a HeaderMap,
    pub(super) uri: &'a Uri,
    pub(super) body: &'a Bytes,
}

/// Whether Telnyx, Vonage, Plivo or the SIP voice gateway made `request` about a message of
/// `project_id` (a call, when `is_call`). `Err` is the answer to one it did not make, or whose
/// signature cannot be checked.
pub(super) async fn signed_by_provider(
    state: &NotificationRouterState,
    request: &ProviderRequest<'_>,
    project_id: Option<&str>,
    provider: TelephonyProviderKind,
    is_call: bool,
) -> Result<(), Response> {
    let ProviderRequest { headers, uri, body } = request;
    let secrets = webhook_secrets(state, headers, project_id, provider, is_call).await?;
    let header = |name| header_str(headers, name);
    let now = Utc::now().timestamp();
    // Without a key saved for Telnyx or Vonage, or a secret for the SIP voice gateway, the token in
    // the address, which only they were told, vouches for a request.
    let (is_signed, refusal) = match provider {
        TelephonyProviderKind::Telnyx => {
            let timestamp = header("telnyx-timestamp");
            let signature = header("telnyx-signature-ed25519");
            let signs = |key: &String| {
                verify_telnyx_webhook_signature(key, timestamp, signature, body, now)
            };
            (
                secrets.is_empty() || secrets.iter().any(signs),
                "invalid telnyx signature",
            )
        }
        TelephonyProviderKind::Vonage => {
            let authorization = header("authorization");
            let signs =
                |secret: &String| verify_vonage_webhook_jwt(authorization, secret, body, now);
            (
                secrets.is_empty() || secrets.iter().any(signs),
                "invalid vonage signature",
            )
        }
        TelephonyProviderKind::Plivo => {
            let signature = header("x-plivo-signature-v3").unwrap_or_default();
            let nonce = header("x-plivo-signature-v3-nonce").unwrap_or_default();
            let urls = signed_addresses(state, headers, uri);
            let form = parse_form_params(body);
            let signs = |token: &String| {
                urls.iter()
                    .any(|url| verify_plivo_v3_signature(token, url, &form, nonce, signature))
            };
            (secrets.iter().any(signs), "invalid plivo signature")
        }
        TelephonyProviderKind::SipVoiceGateway => {
            let signature = header("x-oneuptime-signature").unwrap_or_default();
            let body = String::from_utf8_lossy(body);
            let signs =
                |secret: &String| verify_sip_voice_gateway_signature(&body, signature, secret);
            (
                secrets.is_empty() || secrets.iter().any(signs),
                "invalid sip voice gateway signature",
            )
        }
        _ => (false, "invalid signature"),
    };
    if is_signed {
        Ok(())
    } else {
        Err(json_error(StatusCode::FORBIDDEN, refusal))
    }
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
/// project's account that has it. For AWS SMS callbacks, checks both `AWS End User Messaging` and
/// `Amazon SNS` configurations (#21683).
async fn accounts_of_callback_token(
    state: &NotificationRouterState,
    token: &str,
    provider: TelephonyProviderKind,
) -> Result<Vec<Option<String>>, DbError> {
    let token = token.trim();
    if token.is_empty() {
        return Ok(Vec::new());
    }
    let kinds: &[TelephonyProviderKind] = match provider {
        TelephonyProviderKind::AwsEndUserMessaging => &[
            TelephonyProviderKind::AwsEndUserMessaging,
            TelephonyProviderKind::AmazonSns,
        ],
        _ => std::slice::from_ref(&provider),
    };
    let is_token = |secret: &String| constant_time_str_eq(secret, token);
    let mut accounts = Vec::new();
    for &kind in kinds {
        if installation_secrets(state, kind, false)
            .await?
            .iter()
            .any(is_token)
            && !accounts.contains(&None)
        {
            accounts.push(None);
        }
        if let Some(store) = &state.data_store {
            let configs = store
                .list_call_sms_configs_by_provider(None, provider_kind_db_name(kind))
                .await?;
            for config in configs {
                if webhook_secret(&config).as_ref().is_some_and(is_token) {
                    let owner = Some(config.project_id);
                    if !accounts.contains(&owner) {
                        accounts.push(owner);
                    }
                }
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

/// What a provider's delivery report says about an SMS or a call.
struct ParsedReport {
    status: &'static str,
    message: Option<String>,
    error_code: Option<String>,
}

impl ParsedReport {
    fn status_only(status: &'static str) -> Self {
        Self {
            status,
            message: None,
            error_code: None,
        }
    }

    fn as_provider_report(
        &self,
        provider: TelephonyProviderKind,
        config: DeliveryConfig,
    ) -> ProviderReport<'_> {
        ProviderReport {
            message: self.message.as_deref(),
            error_code: self.error_code.as_deref(),
            ..ProviderReport::new(self.status, provider.delivery_provider(), config)
        }
    }
}

/// Takes a report on an SMS that names it by the id the provider gave it, and came in on
/// `accounts`. False when these may not report on it.
async fn take_report_of_sent_sms(
    store: &dyn NotificationDataStore,
    accounts: &[Option<String>],
    provider: TelephonyProviderKind,
    message_id: &str,
    parsed: &ParsedReport,
) -> Result<bool, DbError> {
    let log = store
        .find_sms_log_by_provider_message_id(message_id)
        .await?;
    let Some(log) = log else {
        return Ok(true);
    };
    let project = log.project_id.as_deref();
    if !may_report_on(accounts, project) {
        return Ok(false);
    }
    let config = config_of_accounts(accounts, project);
    let report = parsed.as_provider_report(provider, config);
    take_sms_report(store, &log, &report).await?;
    Ok(true)
}

/// Takes a report that Telnyx, Vonage or Plivo signed, on a call or an SMS that has an address of
/// its own for them.
async fn take_signed_report(
    state: &NotificationRouterState,
    request: &ProviderRequest<'_>,
    (log_id, token): (&str, &str),
    (provider, is_call): (TelephonyProviderKind, bool),
    parse_report: fn(&[u8]) -> Option<ParsedReport>,
) -> Result<Response, Response> {
    let ProviderRequest { headers, uri, body } = *request;
    let config = provider_config_of_query(uri.query());
    let written = if is_call {
        let (store, log) = reported_call(state, headers, log_id, token).await?;
        let project = log.project_id.as_deref();
        signed_by_provider(state, request, project, provider, is_call).await?;
        match parse_report(body) {
            Some(parsed) => {
                let report = parsed.as_provider_report(provider, config);
                take_call_report(store, &log, &report).await
            }
            None => Ok(()),
        }
    } else {
        let (store, log) = reported_sms(state, headers, log_id, token).await?;
        let project = log.project_id.as_deref();
        signed_by_provider(state, request, project, provider, is_call).await?;
        match parse_report(body) {
            Some(parsed) => {
                let report = parsed.as_provider_report(provider, config);
                take_sms_report(store, &log, &report).await
            }
            None => Ok(()),
        }
    };
    written
        .map(|()| taken())
        .map_err(|error| not_taken(headers, &error))
}

/// A delivery receipt an SMSC sent on a bound SMPP session (`handleSmppDeliveryReceipt`): written
/// on the SMS it names by the id the SMSC gave it, with the SMSC's error code, counted on
/// `config`, whose account the session is, and told to the on-call page. `false` when it names no
/// SMS OneUptime sent.
pub async fn apply_smpp_delivery_receipt(
    store: &dyn NotificationDataStore,
    receipt: &SmppDeliveryReceipt,
    config: DeliveryConfig,
) -> Result<bool, DbError> {
    let log = store
        .find_sms_log_by_provider_message_id(&receipt.message_id)
        .await?;
    let Some(log) = log else {
        return Ok(false);
    };
    let error_code = receipt.err.as_deref().filter(|err| *err != "000");
    let code = error_code.map(|err| format!(" (err: {err})"));
    let said = format!(
        "SMPP delivery receipt: {}{}",
        receipt.stat,
        code.unwrap_or_default()
    );
    let status_message = format!("{said}. Message ID: {}", receipt.message_id);
    let report = ProviderReport {
        message: Some(&status_message),
        why: Some(&said),
        error_code,
        ..ProviderReport::new(receipt.status, DeliveryProvider::Smpp, config)
    };
    take_sms_report(store, &log, &report).await?;
    Ok(true)
}

/// How long to wait each time before a receipt is written again that the database did not take,
/// some 18 minutes in all: the SMSC was told that it came, and does not send it again.
const RECEIPT_WAITS: [Duration; 8] = [
    Duration::from_secs(1),
    Duration::from_secs(5),
    Duration::from_secs(20),
    Duration::from_secs(60),
    Duration::from_secs(120),
    Duration::from_secs(300),
    Duration::from_secs(300),
    Duration::from_secs(300),
];

/// How long to wait each time before the SMS of a receipt is looked for again. An SMSC can say
/// what became of an SMS before its log has the ID that the SMSC gave it.
const UNKNOWN_SMS_WAITS: [Duration; 2] = [Duration::from_secs(1), Duration::from_secs(5)];

/// What an SMPP session does with its SMSC's delivery receipts: writes them to the
/// SMS logs in `store` ([`apply_smpp_delivery_receipt`]).
pub struct StoreSmppReceipts(Arc<dyn NotificationDataStore>);

impl StoreSmppReceipts {
    /// Receipts written to `store`.
    pub fn new(store: Arc<dyn NotificationDataStore>) -> Self {
        Self(store)
    }
}

impl std::fmt::Debug for StoreSmppReceipts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("StoreSmppReceipts").finish_non_exhaustive()
    }
}

#[async_trait::async_trait]
impl SmppReceipts for StoreSmppReceipts {
    async fn receipt(&self, receipt: SmppDeliveryReceipt, account: DeliveryConfig) {
        let message_id = receipt.message_id.as_str();
        let mut waits = RECEIPT_WAITS.into_iter();
        let mut unknown_waits = UNKNOWN_SMS_WAITS.into_iter();
        loop {
            let written = apply_smpp_delivery_receipt(self.0.as_ref(), &receipt, account).await;
            let wait = match written {
                Ok(true) => return,
                Ok(false) => {
                    let wait = unknown_waits.next();
                    if wait.is_none() {
                        tracing::debug!(
                            message_id,
                            "An SMPP delivery receipt named no SMS OneUptime sent."
                        );
                    }
                    wait
                }
                Err(error) => {
                    let wait = waits.next();
                    if wait.is_some() {
                        tracing::warn!(%error, message_id, "An SMPP delivery receipt could not be written down. It is tried again.");
                    } else {
                        tracing::error!(%error, message_id, "An SMPP delivery receipt could not be written down, and is given up.");
                    }
                    wait
                }
            };
            let Some(wait) = wait else {
                return;
            };
            tokio::time::sleep(wait).await;
        }
    }
}

/// Extracts a trimmed non-empty string from a JSON string or number value.
fn value_to_scalar(value: &Value) -> Option<String> {
    match value {
        Value::String(s) => {
            let t = s.trim();
            (!t.is_empty()).then(|| t.to_owned())
        }
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

/// The first of the fields `names` that has a string or numeric value, in a body of JSON or a form.
fn posted_scalar(body: &[u8], names: &[&str]) -> Option<String> {
    let json = serde_json::from_slice::<Value>(body).unwrap_or_default();
    let form = parse_form_params(body);
    let in_json = names
        .iter()
        .filter_map(|name| json.get(name).and_then(value_to_scalar));
    let in_form = names.iter().filter_map(|name| {
        form.get(*name)?
            .first()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });
    in_json.chain(in_form).next()
}

/// The first of the fields `names` that has a value, in a body of JSON or of a form.
fn posted(body: &[u8], names: &[&str]) -> Option<String> {
    let json = serde_json::from_slice::<Value>(body).unwrap_or_default();
    let form = parse_form_params(body);
    let in_json = names.iter().filter_map(|name| json.get(name)?.as_str());
    let in_form = names
        .iter()
        .filter_map(|name| form.get(*name)?.first().map(String::as_str));
    in_json
        .chain(in_form)
        .map(str::trim)
        .find(|value| !value.is_empty())
        .map(str::to_owned)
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
        if let Err(answer) = state.confirm_sns_subscription(subscribe_url).await {
            return answer;
        }
        return (
            StatusCode::OK,
            Json(json!({
                "ok": true,
                "subscriptionValidated": true,
                "subscriptionConfirmed": true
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
        .map(str::trim)
        .unwrap_or("");
    let carrier_desc = payload
        .get("messageStatusDescription")
        .or_else(|| payload.pointer("/delivery/providerResponse"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let message_id = payload
        .get("originationMessageId")
        .or_else(|| payload.get("messageId"))
        .or_else(|| payload.pointer("/delivery/messageId"))
        .and_then(Value::as_str)
        .unwrap_or("");

    if let (Some(store), Some(status)) = (&state.data_store, map_aws_sms_status(event_type)) {
        let status_message = match carrier_desc {
            Some(desc) => format!("AWS End User Messaging: {event_type} ({desc})."),
            None => format!("AWS End User Messaging reported SMS status: {event_type}."),
        };
        let error_code =
            (status != "Delivered" && !event_type.is_empty()).then(|| event_type.to_owned());
        let parsed = ParsedReport {
            status,
            message: Some(status_message),
            error_code,
        };
        let store = store.as_ref();
        match take_report_of_sent_sms(store, &accounts, provider, message_id, &parsed).await {
            Ok(true) => {}
            Ok(false) => return json_error(StatusCode::FORBIDDEN, "invalid aws webhook token"),
            Err(error) => return not_taken(&headers, &error),
        }
    }
    taken()
}

fn telnyx_sms_status(body: &[u8]) -> Option<ParsedReport> {
    let report = serde_json::from_slice::<Value>(body).ok()?;
    let status = report
        .pointer("/data/payload/to/0/status")
        .or_else(|| report.pointer("/data/payload/status"))
        .or_else(|| report.get("status"))?;
    Some(ParsedReport::status_only(map_telnyx_sms_status(
        status.as_str()?,
    )?))
}

/// `POST /sms/telnyx-status-callback/{sms_log_id}/{token}` (`TelnyxDeliveryCallback.ts`).
pub async fn handle_telnyx_sms_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let request = ProviderRequest {
        headers: &headers,
        uri: &uri,
        body: &body,
    };
    let sent = (TelephonyProviderKind::Telnyx, false);
    take_signed_report(&state, &request, (&log_id, &token), sent, telnyx_sms_status).await
}

fn vonage_sms_status(body: &[u8]) -> Option<ParsedReport> {
    let raw_status = posted(body, &["status"])?;
    let status = map_vonage_sms_status(&raw_status)?;
    let err_code = posted_scalar(body, &["err-code"]).filter(|code| code != "0");
    let code_suffix = err_code
        .as_deref()
        .map(|code| format!(" (code {code})"))
        .unwrap_or_default();
    let message = format!("Vonage reported SMS status: {raw_status}{code_suffix}.");
    Some(ParsedReport {
        status,
        message: Some(message),
        error_code: err_code,
    })
}

/// `POST /sms/vonage-status-callback/{sms_log_id}/{token}` (`VonageDeliveryCallback.ts`).
pub async fn handle_vonage_sms_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let request = ProviderRequest {
        headers: &headers,
        uri: &uri,
        body: &body,
    };
    let sent = (TelephonyProviderKind::Vonage, false);
    take_signed_report(&state, &request, (&log_id, &token), sent, vonage_sms_status).await
}

fn plivo_sms_status(body: &[u8]) -> Option<ParsedReport> {
    let raw_status = posted(body, &["Status", "MessageStatus", "status"])?;
    let status = map_plivo_sms_status(&raw_status)?;
    let err_code = posted_scalar(body, &["ErrorCode", "error_code", "errorCode"]);
    let code_suffix = err_code
        .as_deref()
        .map(|code| format!(" (code {code})"))
        .unwrap_or_default();
    let message = format!("Plivo reported SMS status: {raw_status}{code_suffix}.");
    Some(ParsedReport {
        status,
        message: Some(message),
        error_code: err_code,
    })
}

/// `POST /sms/plivo-status-callback/{sms_log_id}/{token}` (`PlivoDeliveryCallback.ts`).
pub async fn handle_plivo_sms_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let request = ProviderRequest {
        headers: &headers,
        uri: &uri,
        body: &body,
    };
    let sent = (TelephonyProviderKind::Plivo, false);
    take_signed_report(&state, &request, (&log_id, &token), sent, plivo_sms_status).await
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
    let mut failed = None;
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
                    .map(str::trim)
                    .unwrap_or("");
                let details = ev
                    .pointer("/data/deliveryStatusDetails")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let explicit_code = ev.pointer("/data/errorCode").and_then(value_to_scalar);
                if let Some(status) = map_azure_sms_status(delivery_status) {
                    let status_message = match details {
                        Some(d) => {
                            format!("Azure ACS reported SMS status: {delivery_status} ({d}).")
                        }
                        None => format!("Azure ACS reported SMS status: {delivery_status}."),
                    };
                    let error_code = if status != "Delivered" {
                        explicit_code.or_else(|| {
                            (!delivery_status.is_empty()).then(|| delivery_status.to_owned())
                        })
                    } else {
                        None
                    };
                    let report_details = ParsedReport {
                        status,
                        message: Some(status_message),
                        error_code,
                    };
                    let store = store.as_ref();
                    let report = take_report_of_sent_sms(
                        store,
                        &accounts,
                        provider,
                        message_id,
                        &report_details,
                    );
                    if let Err(error) = report.await {
                        failed.get_or_insert(error);
                    }
                }
            }
        }
    }
    failed.map_or_else(taken, |error| not_taken(&headers, &error))
}

/// `POST /sms/sinch-status-callback/{sms_log_id}/{token}` (`SinchDeliveryCallback.ts`).
pub async fn handle_sinch_sms_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((sms_log_id, token)): Path<(String, String)>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (store, log) = reported_sms(&state, &headers, &sms_log_id, &token).await?;
    let report = serde_json::from_slice::<Value>(&body).unwrap_or_default();
    let raw_status = report
        .get("status")
        .or_else(|| report.pointer("/statuses/0/status"))
        .and_then(Value::as_str)
        .map(str::trim);
    let code = report
        .get("code")
        .or_else(|| report.pointer("/statuses/0/code"))
        .and_then(value_to_scalar);
    if let (Some(raw_status), Some(status)) =
        (raw_status, raw_status.and_then(map_sinch_sms_status))
    {
        let code_suffix = code
            .as_deref()
            .map(|c| format!(" (code {c})"))
            .unwrap_or_default();
        let status_message = format!("Sinch reported SMS status: {raw_status}{code_suffix}.");
        let error_code = if status != "Delivered" { code } else { None };
        let config = provider_config_of_query(query.as_deref());
        let report = ProviderReport {
            message: Some(&status_message),
            error_code: error_code.as_deref(),
            ..ProviderReport::new(status, DeliveryProvider::Sinch, config)
        };
        take_sms_report(store, &log, &report)
            .await
            .map_err(|error| not_taken(&headers, &error))?;
    }
    Ok(taken())
}

// ============================================================================
// Call Delivery-Status & Answer Callback Handlers (7 Routes)
// ============================================================================

fn telnyx_call_status(body: &[u8]) -> Option<ParsedReport> {
    let status = posted(body, &["CallStatus", "callStatus", "status"]).or_else(|| {
        let report = serde_json::from_slice::<Value>(body).ok()?;
        let event = report.pointer("/data/event_type")?.as_str()?;
        Some(event.to_owned())
    });
    let answered_by = posted(body, &["AnsweredBy", "answeredBy"]);
    map_telnyx_call_status(
        &status.unwrap_or_default(),
        &answered_by.unwrap_or_default(),
    )
    .map(ParsedReport::status_only)
}

/// `POST /call/telnyx-status-callback/{call_log_id}/{token}` (`TelnyxDeliveryCallback.ts`).
pub async fn handle_telnyx_call_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let request = ProviderRequest {
        headers: &headers,
        uri: &uri,
        body: &body,
    };
    let sent = (TelephonyProviderKind::Telnyx, true);
    take_signed_report(
        &state,
        &request,
        (&log_id, &token),
        sent,
        telnyx_call_status,
    )
    .await
}

fn vonage_call_status(body: &[u8]) -> Option<ParsedReport> {
    let report = serde_json::from_slice::<Value>(body).ok()?;
    map_vonage_call_status(report.get("status")?.as_str()?).map(ParsedReport::status_only)
}

/// `POST /call/vonage-status-callback/{call_log_id}/{token}` (`VonageDeliveryCallback.ts`).
pub async fn handle_vonage_call_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let request = ProviderRequest {
        headers: &headers,
        uri: &uri,
        body: &body,
    };
    let sent = (TelephonyProviderKind::Vonage, true);
    take_signed_report(
        &state,
        &request,
        (&log_id, &token),
        sent,
        vonage_call_status,
    )
    .await
}

/// `POST /call/plivo-answer/{call_log_id}/{token}` (`PlivoDeliveryCallback.ts`): somebody
/// answered a call Plivo placed, and hears what it is to say.
pub async fn handle_plivo_answer_webhook(
    State(state): State<Arc<NotificationRouterState>>,
    Path((call_log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (store, log) = reported_call(&state, &headers, &call_log_id, &token).await?;
    let request = ProviderRequest {
        headers: &headers,
        uri: &uri,
        body: &body,
    };
    let (project, plivo) = (log.project_id.as_deref(), TelephonyProviderKind::Plivo);
    signed_by_provider(&state, &request, project, plivo, true).await?;

    let xml = match plivo_answer_of_log(&log.id, state.cache.as_deref()).await {
        Some(kept) => kept,
        None => plivo_xml_of(call_words(&state, store, &log.id).await),
    };
    let content_type = "application/xml; charset=utf-8";
    Ok((StatusCode::OK, [(header::CONTENT_TYPE, content_type)], xml).into_response())
}

/// What a call says whose answer is no longer kept, from its words.
fn plivo_xml_of(words: Option<Value>) -> String {
    let nothing_known = || build_plivo_voice_xml(&words_of_an_unknown_call(), None, None);
    let Some(call_data) = words else {
        return nothing_known();
    };
    let voice = call_data.get("voice").and_then(Value::as_str);
    let language = call_data.get("language").and_then(Value::as_str);
    let steps: Vec<TwimlStep> = call_data
        .get("steps")
        .and_then(|steps| serde_json::from_value(steps.clone()).ok())
        .unwrap_or_default();
    let words = extract_spoken_message(&call_data);
    if !steps.is_empty() {
        build_plivo_voice_xml_with_steps(&steps, words.as_deref(), voice, language)
    } else if let Some(words) = words {
        build_plivo_voice_xml(&words, voice, language)
    } else {
        nothing_known()
    }
}

fn plivo_call_status(body: &[u8]) -> Option<ParsedReport> {
    let status = posted(body, &["CallStatus", "status"]);
    let machine = posted(body, &["Machine", "machine"]);
    map_plivo_call_status(&status.unwrap_or_default(), &machine.unwrap_or_default())
        .map(ParsedReport::status_only)
}

/// `POST /call/plivo-status-callback/{call_log_id}/{token}` (`PlivoDeliveryCallback.ts`).
pub async fn handle_plivo_call_status_callback(
    State(state): State<Arc<NotificationRouterState>>,
    Path((log_id, token)): Path<(String, String)>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let request = ProviderRequest {
        headers: &headers,
        uri: &uri,
        body: &body,
    };
    let sent = (TelephonyProviderKind::Plivo, true);
    take_signed_report(&state, &request, (&log_id, &token), sent, plivo_call_status).await
}

/// The application the calls of these settings of Sinch are placed with.
fn sinch_voice_app(
    saved: &ProviderSettings,
    project_id: Option<String>,
) -> Option<SinchVoiceAppSecret> {
    Some(SinchVoiceAppSecret {
        application_key: saved.setting("applicationKey")?,
        application_secret: saved.secret("applicationSecret")?,
        project_id,
    })
}

/// Whose applications of Sinch signed `request`: `None` for the installation's own, and the
/// project of each project's. `configs` are the projects' that are looked at.
async fn sinch_apps_that_signed(
    state: &NotificationRouterState,
    request: &ProviderRequest<'_>,
    configs: Vec<ProjectCallSmsConfigRecord>,
) -> Result<Vec<Option<String>>, DbError> {
    let mut apps = state.alt_callback_secrets.sinch_voice_apps.clone();
    if let Some(store) = &state.data_store {
        let server = store.load_server_telephony_config().await?;
        let calls = server.channel(true).other();
        let sinch = calls.filter(|config| config.kind == TelephonyProviderKind::Sinch);
        apps.extend(sinch.and_then(|config| sinch_voice_app(&config.saved, None)));
    }
    for config in configs {
        let saved = ProviderSettings::of(&config);
        apps.extend(sinch_voice_app(&saved, Some(config.project_id)));
    }

    let header = |name| header_str(request.headers, name);
    let raw_body = String::from_utf8_lossy(request.body);
    // Sinch signs the path it was given, which a proxy may have written another way.
    let path = request.uri.path();
    let public_path = public_path(path);
    let signs = |app: &SinchVoiceAppSecret, path: &str| {
        verify_sinch_voice_callback_signature(
            "POST",
            path,
            &raw_body,
            header("content-type").unwrap_or("application/json"),
            header("x-timestamp"),
            header("authorization"),
            &app.application_key,
            &app.application_secret,
        )
    };
    Ok(apps
        .into_iter()
        .filter(|app| signs(app, path) || (public_path != path && signs(app, &public_path)))
        .map(|app| app.project_id)
        .collect())
}

fn not_signed_by_sinch() -> Response {
    json_error(StatusCode::FORBIDDEN, "invalid sinch voice signature")
}

/// Whether an application of Sinch signed `request` that places the calls of `project_id`: one of
/// the project's, or the installation's own. `Err` is the answer when none did.
pub(super) async fn signed_by_sinch(
    state: &NotificationRouterState,
    request: &ProviderRequest<'_>,
    project_id: Option<&str>,
) -> Result<(), Response> {
    let read = async {
        let configs = match (&state.data_store, project_id) {
            (Some(store), Some(project_id)) => {
                store
                    .list_call_sms_configs_by_provider(Some(project_id), "Sinch")
                    .await?
            }
            _ => Vec::new(),
        };
        sinch_apps_that_signed(state, request, configs).await
    };
    let signed_by = read
        .await
        .map_err(|error| secrets_unread(request.headers, TelephonyProviderKind::Sinch, &error))?;
    if signed_by.is_empty() {
        Err(not_signed_by_sinch())
    } else {
        Ok(())
    }
}

/// `POST /call/sinch-voice-callback` (`SinchDeliveryCallback.ts`).
pub async fn handle_sinch_voice_callback(
    State(state): State<Arc<NotificationRouterState>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let request = ProviderRequest {
        headers: &headers,
        uri: &uri,
        body: &body,
    };
    let read = async {
        let configs = match &state.data_store {
            Some(store) => {
                store
                    .list_call_sms_configs_by_provider(None, "Sinch")
                    .await?
            }
            None => Vec::new(),
        };
        sinch_apps_that_signed(&state, &request, configs).await
    };
    let signed_by = match read.await {
        Ok(signed_by) => signed_by,
        Err(error) => return secrets_unread(&headers, TelephonyProviderKind::Sinch, &error),
    };
    if signed_by.is_empty() {
        return not_signed_by_sinch();
    }
    // A project's application acts only on its own project's calls.
    let refused = not_signed_by_sinch;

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
            let log = match store.find_call_log_by_provider_call_id(call_id).await {
                Ok(log) => log,
                Err(error) => return not_taken(&headers, &error),
            };
            if let Some(log) = log {
                let project = log.project_id.as_deref();
                if !may_report_on(&signed_by, project) {
                    return refused();
                }
                let config = config_of_accounts(&signed_by, project);
                let report = ProviderReport::new(next_status, DeliveryProvider::Sinch, config);
                if let Err(error) = take_call_report(store.as_ref(), &log, &report).await {
                    return not_taken(&headers, &error);
                }
            }
        }
        return taken();
    }

    // ACE / ICE: return SVAML `runMenu` DTMF instruction when the call carries a Gather step,
    // otherwise speak the alert message and hang up (`A4-T3-16`).
    let mut spoken = words_of_an_unknown_call();
    let mut dtmf_svaml: Option<Value> = None;
    if let Some(store) = &state.data_store {
        // The call is on the line, and is told this much rather than nothing.
        let log = store.find_call_log_by_provider_call_id(call_id).await;
        let log = log.unwrap_or_else(|error| {
            tracing::error!(%error, "The log of a call Sinch asks about could not be read");
            None
        });
        if let Some(log) = log {
            if !may_report_on(&signed_by, log.project_id.as_deref()) {
                return refused();
            }
            if super::is_call_status_before_outcome(log.status.as_deref()) {
                if let Some(call_data) = call_words(&state, store.as_ref(), &log.id).await {
                    if let Some(msg) = extract_spoken_message(&call_data) {
                        spoken = msg;
                    }
                    let lang = call_data.get("language").and_then(Value::as_str);
                    if let Some(steps) = call_data.get("steps").and_then(|v| {
                        serde_json::from_value::<Vec<crate::voice_sms::TwimlStep>>(v.clone()).ok()
                    }) {
                        if let Some(gather) = AlternativeCallGather::of(&steps) {
                            dtmf_svaml = Some(crate::voice_sms::build_sinch_ace_dtmf_svaml(
                                &spoken, lang, &gather,
                            ));
                        }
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
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, Response> {
    let (store, log) = reported_call(&state, &headers, &call_log_id, &token).await?;
    let request = ProviderRequest {
        headers: &headers,
        uri: &uri,
        body: &body,
    };
    let project = log.project_id.as_deref();
    let sip = TelephonyProviderKind::SipVoiceGateway;
    signed_by_provider(&state, &request, project, sip, true).await?;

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
    let mut message = sip_voice_gateway_status_message(
        parsed.as_ref(),
        raw_status,
        sip_code.as_deref(),
        dtmf_digit,
    );
    // A key that the call asked about is answered already. An older gateway asks of none, and one
    // that got no answer tells of the key here too.
    let is_answered = parsed.as_ref().and_then(|said| said.get("keyIsAnswered"));
    let to_answer = dtmf_digit.filter(|_| is_answered != Some(&Value::Bool(true)));
    if let (Some(digit), Some(page)) = (to_answer, log.user_on_call_log_timeline_id.as_deref()) {
        let failed = |error: DbError| not_taken(&headers, &error);
        if digit == "3" {
            let refused = store.resolve_record_of_page(page).await.map_err(failed)?;
            if let Some(why) = refused {
                message.push_str(&format!(" Not resolved: {why}"));
            }
        } else {
            let answered = store.apply_on_call_keypad_digit(page, digit).await;
            answered.map_err(failed)?;
        }
    }

    if let Some(status) = map_sip_voice_gateway_outcome(raw_status) {
        let config = provider_config_of_query(uri.query());
        let report = ProviderReport {
            message: Some(&message),
            error_code: sip_code.as_deref(),
            ..ProviderReport::new(status, DeliveryProvider::SipVoiceGateway, config)
        };
        take_call_report(store, &log, &report)
            .await
            .map_err(|error| not_taken(&headers, &error))?;
    }
    Ok(taken())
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
    let logged = store.find_call_log_call_data(call_log_id).await;
    let logged = logged.unwrap_or_else(|error| {
        tracing::error!(%error, call_log_id, "What a call is to say could not be read");
        None
    })?;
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
