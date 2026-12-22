//! User-authenticated and master-admin-authenticated notification routes (`#13923`, `#13924`):
//!
//! - `POST /smtp-config/test` & `GET /smtp-config/aws-role-setup` (Project member with
//!   `ProjectSMTPConfig` Create permission)
//! - `POST /server-test/{email,sms,call,push,send}` (Master admin only)
//! - `POST /phone-number/{search,list-owned,assign-existing,purchase}`,
//!   `DELETE /phone-number/release/{policyId}[/{phoneNumberId}]`,
//!   `POST /phone-number/release` (Project member with `IncomingCallPolicy` permissions)
//! - `POST /subscriber-notification-preview/{preview,send-test}` (Project member with
//!   status page / incident read permissions)

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_delivery_ledger::{DeliveryChannel, DeliveryDispatch, DeliveryProvider};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

use super::answers;
use super::auth::{
    require_authenticated_project_member, require_master_admin, ProjectRouteAccess,
    AMAZON_SES_ROLE_SETUP_PERMISSION_MESSAGE, PROJECT_SMTP_CONFIG_CREATE_PERMISSIONS,
    TEST_NOTIFICATION_PERMISSION_MESSAGE,
};
use super::NotificationRouterState;
use crate::aws_sts::AwsStsClient;
use crate::email::{send_even_without_images, EmailMessage};
use crate::email_address::new_email;
use crate::email_service::{EmailSendOptions, OutgoingEmail};
use crate::email_settings::{js_text, project_smtp_config_to_email_server, MailTransportType};
use crate::email_templates::EmailEnvelope;
use crate::messaging_push::PushDeliveryLevel;
use crate::push_support::{
    build_expo_push_client, push_failure_reason, push_provider, send_push_to_device,
    DevicePushMessage, DEFAULT_VAPID_SUBJECT,
};
use crate::sending_health::{ServerSendingChannel, ServerSendingOutcome};
use crate::voice_sms::{
    build_call_and_sms_gateway_payload, telephony_failure_reason, CallAndSmsGatewayClient,
    CallAndSmsGatewayEvent, GatewayPayloadInput, TwilioClient, TwimlStep,
};
use chrono::Utc;

// ============================================================================
// Constants matching Node's Common/Types
// ============================================================================

const AMAZON_SES_EXTERNAL_ID_LABEL: &str = "amazon-ses-aws-external-id";

const SMTP_TEST_CONFIG_GONE: &str =
    "This SMTP config is not in this project any more. Reload the page, then send the test again.";
const SMTP_TEST_CONFIG_INCOMPLETE: &str =
    "This SMTP config is missing a setting it needs to send email. Edit it and fill in its server settings, then send the test again.";
const SMTP_TEST_NO_ADDRESS: &str = "Enter the email address to send the test email to.";
const SMTP_TEST_TEMPLATE: &str = "SMTPTest.hbs";

const SERVER_TEST_EMAIL_INVALID: &str = "Enter the email address to send the test to.";
const SERVER_TEST_PHONE_MISSING: &str = "Enter the phone number to send the test to.";
const SERVER_TEST_PHONE_INVALID: &str =
    "Enter the phone number with its country code, such as +14155550100.";
const SERVER_TEST_SMS_TEXT: &str =
    "This is a test SMS from your OneUptime server. SMS notifications from this server are working.";
const SERVER_TEST_CALL_TEXT: &str =
    "This is a test call from your OneUptime server. Voice calls from this server are working.";
const SERVER_TEST_PUSH_TITLE: &str = "Test push from OneUptime";
const SERVER_TEST_PUSH_TEXT: &str =
    "This is a test push from your OneUptime server. Push notifications from this server reach this device.";

const PREVIEW_MAX_TITLE_LENGTH: usize = 1_000;
const PREVIEW_MAX_TEXT_LENGTH: usize = 100_000;
const PREVIEW_MAX_CUSTOM_FIELD_COUNT: usize = 250;
const PREVIEW_TEST_SUBJECT_PREFIX: &str = "[Test] ";

/// Computes a project's Amazon SES IAM role external ID (`getAwsSesExternalIdForProject`):
/// `"oneuptime-"` followed by the first 32 hex chars of SHA-256(`"amazon-ses-aws-external-id:<projectId>"`).
pub fn aws_ses_external_id_for_project(project_id: &str) -> String {
    let input = format!(
        "{AMAZON_SES_EXTERNAL_ID_LABEL}:{}",
        project_id.trim().to_ascii_lowercase()
    );
    let digest = hex::encode(Sha256::digest(input.as_bytes()));
    format!("oneuptime-{}", &digest[..32])
}

/// Builds the AWS IAM role trust policy document (`getAmazonSesRoleTrustPolicy`).
pub fn aws_ses_role_trust_policy(trusted_principal_arn: &str, external_id: &str) -> String {
    let doc = json!({
        "Version": "2012-10-17",
        "Statement": [
            {
                "Effect": "Allow",
                "Principal": {
                    "AWS": trusted_principal_arn
                },
                "Action": "sts:AssumeRole",
                "Condition": {
                    "StringEquals": {
                        "sts:ExternalId": external_id
                    }
                }
            }
        ]
    });
    serde_json::to_string_pretty(&doc).unwrap_or_else(|_| doc.to_string())
}

pub(super) fn read_str_field<'a>(body: &'a Value, keys: &[&str]) -> Option<&'a str> {
    let obj = body.as_object()?;
    for key in keys {
        if let Some(s) = obj
            .get(*key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(s);
        }
    }
    None
}

pub(super) fn validate_phone_e164(raw: &str) -> Result<String, &'static str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SERVER_TEST_PHONE_MISSING);
    }
    let Some(rest) = trimmed.strip_prefix('+') else {
        return Err(SERVER_TEST_PHONE_INVALID);
    };
    let digits: String = rest
        .chars()
        .filter(|c| !matches!(c, ' ' | '-' | '(' | ')'))
        .collect();
    if digits.len() < 7 || digits.len() > 15 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(SERVER_TEST_PHONE_INVALID);
    }
    Ok(format!("+{digits}"))
}

// ============================================================================
// SMTP Config Routes (`GET /smtp-config/aws-role-setup`, `POST /smtp-config/test`)
// ============================================================================

/// `GET /smtp-config/aws-role-setup`: returns Amazon SES IAM role setup info for the
/// caller's authenticated project (`SMTPConfig.ts`).
pub(crate) async fn handle_smtp_config_aws_role_setup(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
) -> Response {
    let request_id = answers::request_id(&headers);
    let access = ProjectRouteAccess {
        required_permission_groups: &[PROJECT_SMTP_CONFIG_CREATE_PERMISSIONS],
        record_scoped_permission_groups: &[],
        require_write: false,
        require_human_user: false,
        permission_refusal: AMAZON_SES_ROLE_SETUP_PERMISSION_MESSAGE,
    };
    let caller =
        match require_authenticated_project_member(&state, &headers, None, &access, &request_id)
            .await
        {
            Ok(c) => c,
            Err(refusal) => return refusal,
        };

    let external_id = aws_ses_external_id_for_project(&caller.project_id);
    let mut resolved_arn = state
        .server_aws_trusted_principal_arn
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    if resolved_arn.is_none() {
        let region = std::env::var("AWS_REGION")
            .or_else(|_| std::env::var("AWS_DEFAULT_REGION"))
            .unwrap_or_else(|_| "us-east-1".to_owned());
        if let Ok(arn) = AwsStsClient::default()
            .get_caller_identity_arn(&region)
            .await
        {
            resolved_arn = Some(arn);
        }
    }
    let body = match resolved_arn.as_deref() {
        Some(arn) => json!({
            "isAvailable": true,
            "trustedPrincipalArn": arn,
            "externalId": external_id,
            "trustPolicy": aws_ses_role_trust_policy(arn, &external_id),
        }),
        None => json!({
            "isAvailable": false,
            "externalId": external_id,
        }),
    };
    (StatusCode::OK, Json(body)).into_response()
}

/// `POST /smtp-config/test`: sends a test email through a saved `ProjectSMTPConfig`
/// belonging to the caller's authenticated project (`SMTPConfig.ts`).
pub(crate) async fn handle_smtp_config_test(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let access = ProjectRouteAccess {
        required_permission_groups: &[PROJECT_SMTP_CONFIG_CREATE_PERMISSIONS],
        record_scoped_permission_groups: &[],
        require_write: true,
        require_human_user: true,
        permission_refusal: TEST_NOTIFICATION_PERMISSION_MESSAGE,
    };
    let caller = match require_authenticated_project_member(
        &state,
        &headers,
        body.as_object(),
        &access,
        &request_id,
    )
    .await
    {
        Ok(c) => c,
        Err(refusal) => return refusal,
    };

    // Validate recipient email address (`toEmail` in Node; accept `to` alias too).
    let to_value = body.get("toEmail").or_else(|| body.get("to"));
    let to_email = match new_email(to_value) {
        Ok(addr) => addr,
        Err(_) => {
            return answers::error_response(
                ExceptionCode::BadDataException,
                SMTP_TEST_NO_ADDRESS,
                &request_id,
            );
        }
    };

    let smtp_config_id = read_str_field(&body, &["smtpConfigId", "smtp_config_id"]);

    // Production / Node path: look up saved `ProjectSMTPConfig` in MailService's EmailStore.
    if let Some(mail_service) = &state.mail_service {
        let Some(config_id) = smtp_config_id else {
            return answers::error_response(
                ExceptionCode::BadDataException,
                SMTP_TEST_CONFIG_GONE,
                &request_id,
            );
        };
        if Uuid::try_parse(config_id).is_err() {
            return answers::error_response(
                ExceptionCode::BadDataException,
                SMTP_TEST_CONFIG_GONE,
                &request_id,
            );
        }
        let row = match mail_service.project_smtp_config_row(config_id).await {
            Ok(Some(row)) => row,
            Ok(None) => {
                return answers::error_response(
                    ExceptionCode::BadDataException,
                    SMTP_TEST_CONFIG_GONE,
                    &request_id,
                );
            }
            Err(err) => {
                tracing::error!("Failed to load ProjectSMTPConfig {config_id}: {err}");
                return answers::unexplained_answer(&request_id);
            }
        };

        // Tenant isolation: the config must belong to the caller's authenticated project.
        let config_project_id = row.get("projectId").map(js_text).unwrap_or_default();
        if !config_project_id.eq_ignore_ascii_case(&caller.project_id) {
            return answers::error_response(
                ExceptionCode::BadDataException,
                SMTP_TEST_CONFIG_GONE,
                &request_id,
            );
        }

        let Ok(mail_server) = project_smtp_config_to_email_server(&row) else {
            return answers::error_response(
                ExceptionCode::BadDataException,
                SMTP_TEST_CONFIG_INCOMPLETE,
                &request_id,
            );
        };

        let transport_type = mail_server.transport_type;
        let is_oauth = mail_server
            .auth_type
            .as_deref()
            .is_some_and(|a| a.eq_ignore_ascii_case("OAuth"));
        let outgoing = OutgoingEmail {
            to_email,
            envelope: EmailEnvelope {
                subject: "Test Email from OneUptime".to_owned(),
                is_subject_literal: true,
                template_type: Some(SMTP_TEST_TEMPLATE.to_owned()),
                vars: Map::new(),
                body: Some(String::new()),
                language: None,
            },
            ..OutgoingEmail::default()
        };
        let options = EmailSendOptions {
            email_server: Some(mail_server),
            project_id: Some(caller.project_id.clone()),
            timeout: Some(std::time::Duration::from_millis(4_000)),
            ..EmailSendOptions::default()
        };

        return match mail_service.send(&outgoing, &options).await {
            Ok(()) => (StatusCode::OK, Json(json!({}))).into_response(),
            Err(err) => {
                tracing::warn!("SMTP config test failed for config {config_id}: {err}");
                match transport_type {
                    MailTransportType::SendGrid
                    | MailTransportType::Mailgun
                    | MailTransportType::Postmark
                    | MailTransportType::Resend
                    | MailTransportType::AmazonSes => answers::exception_answer(
                        ExceptionCode::BadDataException,
                        &err.to_string(),
                        &request_id,
                    ),
                    MailTransportType::MicrosoftGraph => answers::exception_answer(
                        ExceptionCode::BadDataException,
                        "Microsoft Graph did not take the test email. Check that the app has the Mail.Send application permission with admin consent, that OAuth Scope is https://graph.microsoft.com/.default, and that From Email is a licensed mailbox in your tenant.",
                        &request_id,
                    ),
                    MailTransportType::Smtp if is_oauth => {
                        answers::exception_answer(
                            ExceptionCode::BadDataException,
                            "The OAuth sign-in to the mail server failed, so the test email was not sent. Check the OAuth Client ID, OAuth Client Secret, OAuth Token URL and OAuth Scope, and that admin consent was granted. If your Microsoft 365 tenant has SMTP AUTH turned off, set Transport to Microsoft Graph.",
                            &request_id,
                        )
                    }
                    MailTransportType::Smtp => answers::exception_answer(
                        ExceptionCode::BadDataException,
                        "The SMTP server did not take the test email. Check the Hostname, Port, Username and Password. If your server does not offer TLS, turn Require TLS off under More fields, then send the test again.",
                        &request_id,
                    ),
                }
            }
        };
    }

    // Unit-test direct transport fallback when `mail_service` is not wired.
    let transport = state
        .smtp_test_transport
        .as_ref()
        .or(state.mail_transport.as_ref());
    let Some(transport) = transport else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            SMTP_TEST_CONFIG_INCOMPLETE,
            &request_id,
        );
    };
    let from_email = read_str_field(&body, &["fromEmail", "from_email"])
        .unwrap_or("noreply@oneuptime.local")
        .to_owned();
    let subject = read_str_field(&body, &["subject"])
        .unwrap_or("Test Email from OneUptime")
        .to_owned();
    let html = read_str_field(&body, &["html"])
        .unwrap_or("<p>OneUptime SMTP test</p>")
        .to_owned();
    let msg = EmailMessage {
        to: to_email,
        cc: Vec::new(),
        from_email,
        from_name: read_str_field(&body, &["fromName", "from_name"]).map(str::to_owned),
        reply_to: None,
        subject,
        html,
        text: None,
        inline_images: Vec::new(),
        attachments: Vec::new(),
        headers: BTreeMap::new(),
        idempotency_key: None,
    };
    match send_even_without_images(transport.as_ref(), &msg, &[]).await {
        Ok(_) => (StatusCode::OK, Json(json!({}))).into_response(),
        Err(e) => {
            tracing::error!("SMTP test transport failed: {e}");
            answers::unexplained_answer(&request_id)
        }
    }
}

// ============================================================================
// Server Test Send Routes (`POST /server-test/{email,sms,call,push,send}`)
// ============================================================================

fn server_test_answer(
    channel: &str,
    result: &str,
    to: &str,
    sent_through: Option<&str>,
    message: Option<&str>,
) -> Response {
    (
        StatusCode::OK,
        Json(crate::email_service::server_test_send_answer(
            channel,
            result,
            to,
            sent_through,
            message,
        )),
    )
        .into_response()
}

/// `POST /server-test/email` — master admin test email through server settings.
pub(crate) async fn handle_server_test_email(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    if let Err(refusal) = require_master_admin(&state, &headers, &request_id).await {
        return refusal;
    }
    let to_val = body.get("toEmail").or_else(|| body.get("to"));
    let to = match new_email(to_val) {
        Ok(addr) => addr,
        Err(_) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                SERVER_TEST_EMAIL_INVALID,
                &request_id,
            );
        }
    };
    send_server_test_email(&state, &to).await
}

async fn send_server_test_email(state: &NotificationRouterState, to: &str) -> Response {
    if let Some(mail_service) = &state.mail_service {
        return (
            StatusCode::OK,
            Json(crate::email_service::send_server_test_email(mail_service, to).await),
        )
            .into_response();
    }

    if let Some(transport) = &state.mail_transport {
        let msg = EmailMessage {
            to: to.to_owned(),
            cc: Vec::new(),
            from_email: "noreply@oneuptime.local".to_owned(),
            from_name: Some("OneUptime".to_owned()),
            reply_to: None,
            subject: "Test Email from OneUptime".to_owned(),
            html: "<p>This is a test email from your OneUptime server.</p>".to_owned(),
            text: None,
            inline_images: Vec::new(),
            attachments: Vec::new(),
            headers: BTreeMap::new(),
            idempotency_key: None,
        };
        return match send_even_without_images(transport.as_ref(), &msg, &[]).await {
            Ok(_) => server_test_answer(
                "Email",
                "accepted",
                to,
                Some(transport.provider_name()),
                None,
            ),
            Err(err) => server_test_answer(
                "Email",
                "refused",
                to,
                Some(transport.provider_name()),
                Some(&err.to_string()),
            ),
        };
    }

    server_test_answer(
        "Email",
        "not-set-up",
        to,
        None,
        Some(crate::email_service::SERVER_TEST_EMAIL_NOT_SET_UP),
    )
}

/// `POST /server-test/sms` — master admin test SMS through server Twilio settings.
pub(crate) async fn handle_server_test_sms(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    if let Err(refusal) = require_master_admin(&state, &headers, &request_id).await {
        return refusal;
    }
    let raw_phone = read_str_field(&body, &["toPhone", "to"]).unwrap_or("");
    let phone = match validate_phone_e164(raw_phone) {
        Ok(p) => p,
        Err(msg) => {
            return answers::exception_answer(ExceptionCode::BadDataException, msg, &request_id);
        }
    };
    send_server_test_sms(&state, &phone).await
}

/// Counts a server test SMS or call, or a test push to one device, for OneUptime Health >
/// Delivery: Node sent each through the senders a real one goes through
/// (`ServerTestSendService`), which counted it as one of the server's own settings, sent or
/// failed with its provider's code. One that is not set up is answered before any is sent.
/// `dispatch` was started as the test was handed to its provider.
fn count_server_test(
    mut dispatch: DeliveryDispatch,
    went_out: bool,
    failure_reason: Option<String>,
) {
    dispatch.set_failure_reason(failure_reason);
    dispatch.end_as_sent(went_out);
}

async fn send_server_test_sms(state: &NotificationRouterState, to: &str) -> Response {
    // 1. Check GlobalConfig/env unified server telephony config when data_store is attached.
    let server_cfg = match &state.data_store {
        Some(store) => store.load_server_telephony_config().await.ok(),
        None => None,
    };

    if let Some(cfg) = server_cfg.as_ref() {
        if let Some(alt_cfg) = cfg.sms_alt_provider.as_ref() {
            let provider_name = super::alt_callbacks::provider_kind_db_name(alt_cfg.kind);
            let dispatch =
                DeliveryDispatch::start(DeliveryChannel::Sms).via(alt_cfg.kind.delivery_provider());
            return match state
                .alternative_dispatcher
                .dispatch(alt_cfg, to, SERVER_TEST_SMS_TEXT, false)
                .await
            {
                Ok(_) => {
                    count_server_test(dispatch, true, None);
                    if let Some(store) = &state.data_store {
                        let _ = store
                            .record_server_sending_health(&ServerSendingOutcome::success(
                                ServerSendingChannel::Sms,
                            ))
                            .await;
                    }
                    server_test_answer("SMS", "accepted", to, Some(provider_name), None)
                }
                Err(err) => {
                    count_server_test(dispatch, false, telephony_failure_reason(&err));
                    if let Some(store) = &state.data_store {
                        let _ = store
                            .record_server_sending_health(&ServerSendingOutcome::failure(
                                ServerSendingChannel::Sms,
                                err.to_string(),
                                None,
                            ))
                            .await;
                    }
                    server_test_answer(
                        "SMS",
                        "refused",
                        to,
                        Some(provider_name),
                        Some(&err.to_string()),
                    )
                }
            };
        }
        if let Some((url, secret)) = cfg.gateway_config() {
            let gw = CallAndSmsGatewayClient::new(url, secret);
            let payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
                event: CallAndSmsGatewayEvent::Sms,
                id: Uuid::new_v4().to_string(),
                sent_at: Utc::now(),
                to: Some(to.to_owned()),
                message: SERVER_TEST_SMS_TEXT.to_owned(),
                is_sensitive: false,
                project: None,
                actions: None,
                in_language: None,
                status_callback_url: None,
            });
            let dispatch = DeliveryDispatch::start(DeliveryChannel::Sms)
                .via(DeliveryProvider::SmsAndCallGateway);
            let outcome = gw.send(CallAndSmsGatewayEvent::Sms, &payload).await;
            if outcome.delivered {
                count_server_test(dispatch, true, None);
                if let Some(store) = &state.data_store {
                    let _ = store
                        .record_server_sending_health(&ServerSendingOutcome::success(
                            ServerSendingChannel::Sms,
                        ))
                        .await;
                }
                return server_test_answer(
                    "SMS",
                    "accepted",
                    to,
                    Some("Call and SMS Gateway"),
                    None,
                );
            }
            count_server_test(
                dispatch,
                false,
                outcome
                    .status_code
                    .and_then(ou_delivery_ledger::reason::of_http_status),
            );
            let reason = if outcome.message.trim().is_empty() {
                "Gateway refused the test SMS.".to_owned()
            } else {
                outcome.message
            };
            if let Some(store) = &state.data_store {
                let _ = store
                    .record_server_sending_health(&ServerSendingOutcome::failure(
                        ServerSendingChannel::Sms,
                        reason.clone(),
                        None,
                    ))
                    .await;
            }
            return server_test_answer(
                "SMS",
                "refused",
                to,
                Some("Call and SMS Gateway"),
                Some(&reason),
            );
        }
    }

    let global_twilio = server_cfg
        .as_ref()
        .and_then(|c| c.twilio_credentials(false))
        .map(|(sid, tok, from)| {
            TwilioClient::new(sid, tok, from, state.twilio_api_base_url_override.clone())
        });
    let twilio_ref = state.twilio_client.as_deref().or(global_twilio.as_ref());
    let Some(twilio) = twilio_ref else {
        return server_test_answer(
            "SMS",
            "not-set-up",
            to,
            None,
            Some("Twilio is not configured on this OneUptime server."),
        );
    };
    let dispatch = DeliveryDispatch::start(DeliveryChannel::Sms).via(DeliveryProvider::Twilio);
    match twilio.send_sms(to, SERVER_TEST_SMS_TEXT, None).await {
        Ok(_) => {
            count_server_test(dispatch, true, None);
            if let Some(store) = &state.data_store {
                let _ = store
                    .record_server_sending_health(&ServerSendingOutcome::success(
                        ServerSendingChannel::Sms,
                    ))
                    .await;
            }
            server_test_answer("SMS", "accepted", to, Some("Twilio"), None)
        }
        Err(err) => {
            count_server_test(dispatch, false, telephony_failure_reason(&err));
            if let Some(store) = &state.data_store {
                let _ = store
                    .record_server_sending_health(&ServerSendingOutcome::failure(
                        ServerSendingChannel::Sms,
                        err.to_string(),
                        None,
                    ))
                    .await;
            }
            server_test_answer("SMS", "refused", to, Some("Twilio"), Some(&err.to_string()))
        }
    }
}

/// `POST /server-test/call` — master admin test call through server Twilio settings.
pub(crate) async fn handle_server_test_call(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let admin = match require_master_admin(&state, &headers, &request_id).await {
        Ok(a) => a,
        Err(refusal) => return refusal,
    };
    let raw_phone = read_str_field(&body, &["toPhone", "to"]).unwrap_or("");
    let phone = match validate_phone_e164(raw_phone) {
        Ok(p) => p,
        Err(msg) => {
            return answers::exception_answer(ExceptionCode::BadDataException, msg, &request_id);
        }
    };
    let language = match (&admin.user_id, &state.data_store) {
        (Some(uid), Some(store)) => store
            .find_user_contact(uid)
            .await
            .ok()
            .flatten()
            .and_then(|u| u.language)
            .unwrap_or_else(|| "en".to_owned()),
        _ => "en".to_owned(),
    };
    send_server_test_call(&state, &phone, &language).await
}

async fn send_server_test_call(
    state: &NotificationRouterState,
    to: &str,
    language: &str,
) -> Response {
    let server_cfg = match &state.data_store {
        Some(store) => store.load_server_telephony_config().await.ok(),
        None => None,
    };

    if let Some(cfg) = server_cfg.as_ref() {
        if let Some(mut alt_cfg) = cfg.call_alt_provider.clone() {
            if alt_cfg.locale.is_none() {
                alt_cfg.locale = Some(language.to_owned());
            }
            alt_cfg.call_id = Some(Uuid::new_v4().to_string());
            let provider_name = super::alt_callbacks::provider_kind_db_name(alt_cfg.kind);
            let dispatch = DeliveryDispatch::start(DeliveryChannel::Call)
                .via(alt_cfg.kind.delivery_provider());
            return match state
                .alternative_dispatcher
                .dispatch(&alt_cfg, to, SERVER_TEST_CALL_TEXT, true)
                .await
            {
                Ok(_) => {
                    count_server_test(dispatch, true, None);
                    if let Some(store) = &state.data_store {
                        let _ = store
                            .record_server_sending_health(&ServerSendingOutcome::success(
                                ServerSendingChannel::Call,
                            ))
                            .await;
                    }
                    server_test_answer("Call", "accepted", to, Some(provider_name), None)
                }
                Err(err) => {
                    count_server_test(dispatch, false, telephony_failure_reason(&err));
                    if let Some(store) = &state.data_store {
                        let _ = store
                            .record_server_sending_health(&ServerSendingOutcome::failure(
                                ServerSendingChannel::Call,
                                err.to_string(),
                                None,
                            ))
                            .await;
                    }
                    server_test_answer(
                        "Call",
                        "refused",
                        to,
                        Some(provider_name),
                        Some(&err.to_string()),
                    )
                }
            };
        }
        if let Some((url, secret)) = cfg.gateway_config() {
            let gw = CallAndSmsGatewayClient::new(url, secret);
            let payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
                event: CallAndSmsGatewayEvent::Call,
                id: Uuid::new_v4().to_string(),
                sent_at: Utc::now(),
                to: Some(to.to_owned()),
                message: SERVER_TEST_CALL_TEXT.to_owned(),
                is_sensitive: false,
                project: None,
                actions: None,
                in_language: None,
                status_callback_url: None,
            });
            let dispatch = DeliveryDispatch::start(DeliveryChannel::Call)
                .via(DeliveryProvider::SmsAndCallGateway);
            let outcome = gw.send(CallAndSmsGatewayEvent::Call, &payload).await;
            if outcome.delivered {
                count_server_test(dispatch, true, None);
                if let Some(store) = &state.data_store {
                    let _ = store
                        .record_server_sending_health(&ServerSendingOutcome::success(
                            ServerSendingChannel::Call,
                        ))
                        .await;
                }
                return server_test_answer(
                    "Call",
                    "accepted",
                    to,
                    Some("Call and SMS Gateway"),
                    None,
                );
            }
            count_server_test(
                dispatch,
                false,
                outcome
                    .status_code
                    .and_then(ou_delivery_ledger::reason::of_http_status),
            );
            let reason = if outcome.message.trim().is_empty() {
                "Gateway refused the test call.".to_owned()
            } else {
                outcome.message
            };
            if let Some(store) = &state.data_store {
                let _ = store
                    .record_server_sending_health(&ServerSendingOutcome::failure(
                        ServerSendingChannel::Call,
                        reason.clone(),
                        None,
                    ))
                    .await;
            }
            return server_test_answer(
                "Call",
                "refused",
                to,
                Some("Call and SMS Gateway"),
                Some(&reason),
            );
        }
    }

    let global_twilio = server_cfg
        .as_ref()
        .and_then(|c| c.twilio_credentials(true))
        .map(|(sid, tok, from)| {
            TwilioClient::new(sid, tok, from, state.twilio_api_base_url_override.clone())
        });
    let twilio_ref = state.twilio_client.as_deref().or(global_twilio.as_ref());
    let Some(twilio) = twilio_ref else {
        return server_test_answer(
            "Call",
            "not-set-up",
            to,
            None,
            Some("Twilio is not configured on this OneUptime server."),
        );
    };
    let steps = vec![
        TwimlStep::Say {
            message: SERVER_TEST_CALL_TEXT.to_owned(),
        },
        TwimlStep::Hangup,
    ];
    let dispatch = DeliveryDispatch::start(DeliveryChannel::Call).via(DeliveryProvider::Twilio);
    match twilio
        .make_call(to, &steps, language, None, None, None)
        .await
    {
        Ok(_) => {
            count_server_test(dispatch, true, None);
            if let Some(store) = &state.data_store {
                let _ = store
                    .record_server_sending_health(&ServerSendingOutcome::success(
                        ServerSendingChannel::Call,
                    ))
                    .await;
            }
            server_test_answer("Call", "accepted", to, Some("Twilio"), None)
        }
        Err(err) => {
            count_server_test(dispatch, false, telephony_failure_reason(&err));
            if let Some(store) = &state.data_store {
                let _ = store
                    .record_server_sending_health(&ServerSendingOutcome::failure(
                        ServerSendingChannel::Call,
                        err.to_string(),
                        None,
                    ))
                    .await;
            }
            server_test_answer(
                "Call",
                "refused",
                to,
                Some("Twilio"),
                Some(&err.to_string()),
            )
        }
    }
}

/// `POST /server-test/push` — master admin test push to their own registered devices.
/// Dispatches each device by `deviceType` (Web Push, UnifiedPush, Expo direct or OneUptime Relay),
/// inspects every ticket/response truthfully, and deactivates `DeviceNotRegistered`/404/410 rows
/// (`#14453` Findings 1–3, `#14455` Finding 1).
pub(crate) async fn handle_server_test_push(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    if let Err(resp) = answers::express_body(&headers, &raw, &request_id) {
        return resp;
    }
    let admin = match require_master_admin(&state, &headers, &request_id).await {
        Ok(a) => a,
        Err(refusal) => return refusal,
    };
    let devices = match (&admin.user_id, &state.data_store) {
        (Some(uid), Some(store)) => store.list_user_push_devices(uid).await.unwrap_or_default(),
        _ => Vec::new(),
    };
    let (fallback_expo, fallback_via_relay) = if state.expo_client.is_none() {
        let (client, via_relay, _) = build_expo_push_client(
            std::env::var("EXPO_ACCESS_TOKEN").ok().as_deref(),
            std::env::var("PUSH_NOTIFICATION_RELAY_URL").ok().as_deref(),
        );
        (Some(client), via_relay)
    } else {
        (None, false)
    };
    let Some(expo_client) = state.expo_client.as_deref().or(fallback_expo.as_ref()) else {
        return server_test_answer(
            "Push",
            "not-set-up",
            "",
            None,
            Some("Push notifications are not configured on this OneUptime server."),
        );
    };
    let via_relay = state.expo_client.is_none() && fallback_via_relay;
    let vapid_keys = match &state.data_store {
        Some(store) => store.load_or_create_vapid_keys().await.ok().flatten(),
        None => None,
    };
    let vapid_subject = std::env::var("VAPID_SUBJECT")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| DEFAULT_VAPID_SUBJECT.to_owned());

    if devices.is_empty() {
        return server_test_answer(
            "Push",
            "not-set-up",
            "",
            Some(if via_relay {
                "OneUptime Push Relay"
            } else {
                "Expo"
            }),
            Some(
                "You have no phone or browser registered for push notifications. Register one under User Settings > Notification Methods in the Dashboard.",
            ),
        );
    }

    let device_names: Vec<String> = devices.iter().map(|d| d.device_name.clone()).collect();
    let to_summary = device_names.join(", ");

    let mut accepted_count = 0usize;
    let mut failure_reasons: Vec<String> = Vec::new();
    let mut provider_used: Option<&'static str> = None;
    let mut saw_server_failure = false;

    for device in &devices {
        let msg = DevicePushMessage {
            device_token: &device.device_token,
            device_type: Some(device.device_type.as_str()),
            title: SERVER_TEST_PUSH_TITLE,
            body: SERVER_TEST_PUSH_TEXT,
            url: Some("/dashboard"),
            level: PushDeliveryLevel::Standard,
            sound_name: Some("default"),
            volume: None,
            category_id: None,
            data: BTreeMap::new(),
            tag: Some("server-test-push"),
            icon: None,
            badge: None,
            require_interaction: false,
        };
        let mut dispatch = DeliveryDispatch::start(DeliveryChannel::Push);
        let outcome = send_push_to_device(
            &msg,
            expo_client,
            via_relay,
            vapid_keys.as_ref(),
            &vapid_subject,
            true,
            &state.webhook_ssrf_policy,
        )
        .await;
        dispatch.set_provider(push_provider(&outcome));
        count_server_test(dispatch, outcome.accepted, push_failure_reason(&outcome));
        if provider_used.is_none() {
            provider_used = Some(outcome.provider_label);
        }
        if outcome.device_gone {
            if let Some(store) = &state.data_store {
                let _ = store.deactivate_push_device(&device.device_token).await;
            }
        }
        if outcome.accepted {
            accepted_count += 1;
        } else {
            saw_server_failure |= outcome.server_failure;
            failure_reasons.push(format!(
                "{}: {}",
                device.device_name, outcome.status_message
            ));
        }
    }

    if accepted_count > 0 {
        if let Some(store) = &state.data_store {
            let _ = store
                .record_server_sending_health(&ServerSendingOutcome::success(
                    ServerSendingChannel::Push,
                ))
                .await;
        }
        let partial_note = if failure_reasons.is_empty() {
            None
        } else {
            Some(format!(
                "Delivered to {accepted_count}/{} devices. Failures: {}",
                devices.len(),
                failure_reasons.join("; ")
            ))
        };
        server_test_answer(
            "Push",
            "accepted",
            &to_summary,
            provider_used,
            partial_note.as_deref(),
        )
    } else {
        let reason = failure_reasons.join("; ");
        if let Some(store) = &state.data_store {
            let health_outcome = if saw_server_failure {
                ServerSendingOutcome::failure(ServerSendingChannel::Push, reason.clone(), None)
            } else {
                ServerSendingOutcome::recipient_refusal(
                    ServerSendingChannel::Push,
                    &to_summary,
                    reason.clone(),
                    None,
                )
            };
            let _ = store.record_server_sending_health(&health_outcome).await;
        }
        server_test_answer("Push", "refused", &to_summary, provider_used, Some(&reason))
    }
}

/// `POST /server-test/send` — legacy unified path, also strictly master-admin-only and
/// returning Node's `ServerTestSendAnswer` shape.
pub(crate) async fn handle_server_test_send(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    if let Err(refusal) = require_master_admin(&state, &headers, &request_id).await {
        return refusal;
    }
    let channel = read_str_field(&body, &["channel"])
        .unwrap_or("")
        .to_ascii_lowercase();
    match channel.as_str() {
        "email" => {
            let to_val = body.get("toEmail").or_else(|| body.get("to"));
            let to = match new_email(to_val) {
                Ok(addr) => addr,
                Err(_) => {
                    return answers::exception_answer(
                        ExceptionCode::BadDataException,
                        SERVER_TEST_EMAIL_INVALID,
                        &request_id,
                    );
                }
            };
            send_server_test_email(&state, &to).await
        }
        "sms" => {
            let raw_phone = read_str_field(&body, &["toPhone", "to"]).unwrap_or("");
            let phone = match validate_phone_e164(raw_phone) {
                Ok(p) => p,
                Err(msg) => {
                    return answers::exception_answer(
                        ExceptionCode::BadDataException,
                        msg,
                        &request_id,
                    );
                }
            };
            send_server_test_sms(&state, &phone).await
        }
        "call" => {
            let raw_phone = read_str_field(&body, &["toPhone", "to"]).unwrap_or("");
            let phone = match validate_phone_e164(raw_phone) {
                Ok(p) => p,
                Err(msg) => {
                    return answers::exception_answer(
                        ExceptionCode::BadDataException,
                        msg,
                        &request_id,
                    );
                }
            };
            send_server_test_call(&state, &phone, "en").await
        }
        _ => answers::exception_answer(
            ExceptionCode::BadDataException,
            "unsupported test send channel",
            &request_id,
        ),
    }
}

mod phone_numbers;
mod subscriber_preview;

pub(crate) use phone_numbers::{
    handle_phone_number_assign_existing, handle_phone_number_internal_release,
    handle_phone_number_list_owned, handle_phone_number_purchase,
    handle_phone_number_release_by_policy, handle_phone_number_release_by_policy_and_number,
    handle_phone_number_release_post, handle_phone_number_search,
};
pub(crate) use subscriber_preview::{
    handle_subscriber_preview, handle_subscriber_preview_send_test,
};
