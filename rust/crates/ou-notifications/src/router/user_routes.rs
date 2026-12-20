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
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_delivery_ledger::{DeliveryChannel, DeliveryDispatch, DeliveryProvider};
use ou_security::{
    SubscriberNotificationPreviewRateLimit, SubscriberNotificationTestSendRateLimit,
};
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;
use uuid::Uuid;

use super::answers;
use super::auth::{
    require_authenticated_project_member, require_master_admin, ProjectRouteAccess,
    AMAZON_SES_ROLE_SETUP_PERMISSION_MESSAGE, INCOMING_CALL_POLICY_READ_PERMISSIONS,
    INCOMING_CALL_POLICY_UPDATE_PERMISSIONS, PHONE_NUMBER_CHANGE_REFUSAL_MESSAGE,
    PHONE_NUMBER_LOOKUP_REFUSAL_MESSAGE, PROJECT_CALL_SMS_CONFIG_READ_PERMISSIONS,
    PROJECT_SMTP_CONFIG_CREATE_PERMISSIONS, SUBSCRIBER_PREVIEW_PERMISSIONS,
    TEST_NOTIFICATION_PERMISSION_MESSAGE,
};
use super::stores::{AttachPolicyPhoneNumber, ProjectCallSmsConfigRecord};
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

fn read_str_field<'a>(body: &'a Value, keys: &[&str]) -> Option<&'a str> {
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

fn validate_phone_e164(raw: &str) -> Result<String, &'static str> {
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

// ============================================================================
// Phone Number Management Routes (`/phone-number/*`)
// ============================================================================

fn twilio_client_from_project_config(
    cfg: &ProjectCallSmsConfigRecord,
    base_url_override: Option<String>,
) -> Option<TwilioClient> {
    let sid = cfg.twilio_account_sid.as_deref()?.trim();
    let token = cfg.twilio_auth_token.as_deref()?.trim();
    if sid.is_empty() || token.is_empty() {
        return None;
    }
    let from = cfg
        .twilio_primary_phone_number
        .as_deref()
        .unwrap_or("+10000000000");
    Some(TwilioClient::new(sid, token, from, base_url_override))
}

async fn resolve_twilio_for_config(
    state: &NotificationRouterState,
    project_id: &str,
    config_id: Option<&str>,
    request_id: &str,
) -> Result<Arc<TwilioClient>, Response> {
    if let (Some(store), Some(cfg_id)) = (&state.data_store, config_id) {
        if Uuid::try_parse(cfg_id).is_err() {
            return Err(answers::exception_answer(
                ExceptionCode::BadDataException,
                "Project Call/SMS Config not found for this project",
                request_id,
            ));
        }
        let cfg = match store.find_call_sms_config(cfg_id).await {
            Ok(Some(c)) => c,
            Ok(None) => {
                return Err(answers::exception_answer(
                    ExceptionCode::BadDataException,
                    "Project Call/SMS Config not found for this project",
                    request_id,
                ));
            }
            Err(e) => {
                tracing::error!("Failed to read ProjectCallSMSConfig {cfg_id}: {e}");
                return Err(answers::unexplained_answer(request_id));
            }
        };
        if !cfg.project_id.eq_ignore_ascii_case(project_id) {
            return Err(answers::exception_answer(
                ExceptionCode::BadDataException,
                "Project Call/SMS Config not found for this project",
                request_id,
            ));
        }
        if let Some(client) =
            twilio_client_from_project_config(&cfg, state.twilio_api_base_url_override.clone())
        {
            return Ok(Arc::new(client));
        }
        if let Some(fallback) = &state.twilio_client {
            return Ok(Arc::clone(fallback));
        }
        return Err(answers::exception_answer(
            ExceptionCode::BadDataException,
            "Project Call/SMS Config does not have valid Twilio credentials",
            request_id,
        ));
    }

    if let Some(client) = &state.twilio_client {
        return Ok(Arc::clone(client));
    }
    if let Some(store) = &state.data_store {
        if let Ok(server_cfg) = store.load_server_telephony_config().await {
            if let Some((sid, tok, from)) = server_cfg.twilio_credentials(true) {
                return Ok(Arc::new(TwilioClient::new(
                    sid,
                    tok,
                    from,
                    state.twilio_api_base_url_override.clone(),
                )));
            }
        }
    }

    Err(answers::exception_answer(
        ExceptionCode::BadDataException,
        "Project Call/SMS Config not found",
        request_id,
    ))
}

/// `POST /phone-number/search`: searches available Twilio numbers (`PhoneNumber.ts`).
pub(crate) async fn handle_phone_number_search(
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
        required_permission_groups: &[
            INCOMING_CALL_POLICY_READ_PERMISSIONS,
            PROJECT_CALL_SMS_CONFIG_READ_PERMISSIONS,
        ],
        require_write: false,
        require_human_user: false,
        permission_refusal: PHONE_NUMBER_LOOKUP_REFUSAL_MESSAGE,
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

    let Some(country_code) = read_str_field(&body, &["countryCode", "country_code"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "countryCode is required",
            &request_id,
        );
    };
    let area_code = read_str_field(&body, &["areaCode", "area_code"]);
    let config_id = read_str_field(
        &body,
        &["projectCallSMSConfigId", "project_call_sms_config_id"],
    );

    if state.data_store.is_some() && config_id.is_none() {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "projectCallSMSConfigId is required. Please configure a project-level Twilio configuration.",
            &request_id,
        );
    }

    let twilio =
        match resolve_twilio_for_config(&state, &caller.project_id, config_id, &request_id).await {
            Ok(c) => c,
            Err(resp) => return resp,
        };

    match twilio
        .search_available_numbers(country_code, area_code)
        .await
    {
        Ok(list) => {
            let available: Vec<Value> = list
                .into_iter()
                .map(|n| {
                    json!({
                        "phoneNumber": n.phone_number,
                        "friendlyName": n.friendly_name,
                        "country": if n.iso_country.is_empty() {
                            country_code.to_ascii_uppercase()
                        } else {
                            n.iso_country
                        },
                    })
                })
                .collect();
            (
                StatusCode::OK,
                Json(json!({ "availableNumbers": available })),
            )
                .into_response()
        }
        Err(err) => {
            tracing::error!("Twilio search_available_numbers failed: {err}");
            answers::unexplained_answer(&request_id)
        }
    }
}

/// `POST /phone-number/list-owned`: lists phone numbers already owned in Twilio (`PhoneNumber.ts`).
pub(crate) async fn handle_phone_number_list_owned(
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
        required_permission_groups: &[
            INCOMING_CALL_POLICY_READ_PERMISSIONS,
            PROJECT_CALL_SMS_CONFIG_READ_PERMISSIONS,
        ],
        require_write: false,
        require_human_user: false,
        permission_refusal: PHONE_NUMBER_LOOKUP_REFUSAL_MESSAGE,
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

    let config_id = read_str_field(
        &body,
        &["projectCallSMSConfigId", "project_call_sms_config_id"],
    );
    if state.data_store.is_some() && config_id.is_none() {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "projectCallSMSConfigId is required. Please configure a project-level Twilio configuration.",
            &request_id,
        );
    }

    let twilio =
        match resolve_twilio_for_config(&state, &caller.project_id, config_id, &request_id).await {
            Ok(c) => c,
            Err(resp) => return resp,
        };

    match twilio.list_owned_numbers().await {
        Ok(list) => {
            let owned: Vec<Value> = list
                .into_iter()
                .map(|n| {
                    json!({
                        "phoneNumberId": n.sid,
                        "phoneNumber": n.phone_number,
                        "friendlyName": n.friendly_name,
                        "voiceUrl": n.voice_url,
                    })
                })
                .collect();
            (StatusCode::OK, Json(json!({ "ownedNumbers": owned }))).into_response()
        }
        Err(err) => {
            tracing::error!("Twilio list_owned_numbers failed: {err}");
            answers::unexplained_answer(&request_id)
        }
    }
}

/// `POST /phone-number/purchase`: purchases a phone number and attaches it to an
/// `IncomingCallPolicy` (`PhoneNumber.ts`).
pub(crate) async fn handle_phone_number_purchase(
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
        required_permission_groups: &[INCOMING_CALL_POLICY_UPDATE_PERMISSIONS],
        require_write: true,
        require_human_user: true,
        permission_refusal: PHONE_NUMBER_CHANGE_REFUSAL_MESSAGE,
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

    let Some(phone_number) = read_str_field(&body, &["phoneNumber", "phone_number"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "phoneNumber is required",
            &request_id,
        );
    };
    let policy_id = read_str_field(&body, &["incomingCallPolicyId", "incoming_call_policy_id"]);
    let explicit_voice_url = read_str_field(&body, &["voiceUrl", "voice_url"]);
    let default_voice_url = format!(
        "{}/notification/incoming-call/voice",
        state.twilio_public_base_url.trim_end_matches('/')
    );
    let voice_url = explicit_voice_url.unwrap_or(&default_voice_url);

    let mut config_id_for_persist: Option<String> = None;
    let mut validated_policy_id: Option<String> = None;

    if let Some(store) = &state.data_store {
        let Some(pid) = policy_id else {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                "incomingCallPolicyId is required",
                &request_id,
            );
        };
        if Uuid::try_parse(pid).is_err() {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                "incomingCallPolicyId is not valid",
                &request_id,
            );
        }
        let policy = match store.find_incoming_call_policy(pid).await {
            Ok(Some(p)) if p.project_id.eq_ignore_ascii_case(&caller.project_id) => p,
            Ok(_) => {
                return answers::exception_answer(
                    ExceptionCode::BadDataException,
                    "Incoming call policy not found",
                    &request_id,
                );
            }
            Err(e) => {
                tracing::error!("Failed to load IncomingCallPolicy {pid}: {e}");
                return answers::unexplained_answer(&request_id);
            }
        };
        if store
            .is_phone_number_attached(phone_number)
            .await
            .unwrap_or(false)
        {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                "This phone number is already attached to an incoming call policy. Release it before attaching it again.",
                &request_id,
            );
        }
        config_id_for_persist = policy.project_call_sms_config_id;
        validated_policy_id = Some(policy.id);
    }

    let twilio = match resolve_twilio_for_config(
        &state,
        &caller.project_id,
        config_id_for_persist.as_deref(),
        &request_id,
    )
    .await
    {
        Ok(c) => c,
        Err(resp) => return resp,
    };

    let purchased = match twilio.purchase_number(phone_number, Some(voice_url)).await {
        Ok(p) => p,
        Err(err) => {
            tracing::error!("Twilio purchase_number failed: {err}");
            return answers::unexplained_answer(&request_id);
        }
    };

    let mut attached_row_id: Option<String> = None;
    if let (Some(store), Some(pid), Some(cid)) = (
        &state.data_store,
        validated_policy_id.as_deref(),
        config_id_for_persist.as_deref(),
    ) {
        match store
            .attach_policy_phone_number(&AttachPolicyPhoneNumber {
                project_id: &caller.project_id,
                policy_id: pid,
                config_id: cid,
                phone_number: &purchased.phone_number,
                provider_phone_number_id: &purchased.sid,
                country_code: read_str_field(&body, &["countryCode", "country_code"]),
                area_code: read_str_field(&body, &["areaCode", "area_code"]),
            })
            .await
        {
            Ok(row_id) => attached_row_id = Some(row_id),
            Err(err) => {
                tracing::error!(
                    "Failed to persist purchased number {} ({}), rolling back: {err}",
                    purchased.phone_number,
                    purchased.sid
                );
                let _ = twilio.release_number(&purchased.sid).await;
                return answers::unexplained_answer(&request_id);
            }
        }
    }

    let mut out = json!({
        "success": true,
        "phoneNumberId": purchased.sid,
        "phoneNumber": purchased.phone_number,
    });
    if let Some(row_id) = attached_row_id {
        out["incomingCallPolicyPhoneNumberId"] = json!(row_id);
    }
    (StatusCode::OK, Json(out)).into_response()
}

/// `POST /phone-number/assign-existing`: attaches an already-owned Twilio phone number to an
/// `IncomingCallPolicy` (`PhoneNumber.ts`).
pub(crate) async fn handle_phone_number_assign_existing(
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
        required_permission_groups: &[INCOMING_CALL_POLICY_UPDATE_PERMISSIONS],
        require_write: true,
        require_human_user: true,
        permission_refusal: PHONE_NUMBER_CHANGE_REFUSAL_MESSAGE,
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

    let Some(phone_number_id) = read_str_field(&body, &["phoneNumberId", "phone_number_id"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "phoneNumberId is required",
            &request_id,
        );
    };
    let Some(phone_number) = read_str_field(&body, &["phoneNumber", "phone_number"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "phoneNumber is required",
            &request_id,
        );
    };
    let Some(policy_id) =
        read_str_field(&body, &["incomingCallPolicyId", "incoming_call_policy_id"])
    else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "incomingCallPolicyId is required",
            &request_id,
        );
    };
    if Uuid::try_parse(policy_id).is_err() {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "incomingCallPolicyId is not valid",
            &request_id,
        );
    }

    let Some(store) = &state.data_store else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Incoming call policy store not configured",
            &request_id,
        );
    };

    let policy = match store.find_incoming_call_policy(policy_id).await {
        Ok(Some(p)) if p.project_id.eq_ignore_ascii_case(&caller.project_id) => p,
        Ok(_) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                "Incoming call policy not found",
                &request_id,
            );
        }
        Err(e) => {
            tracing::error!("Failed to load IncomingCallPolicy {policy_id}: {e}");
            return answers::unexplained_answer(&request_id);
        }
    };
    let Some(config_id) = policy.project_call_sms_config_id.as_deref() else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Project Call/SMS Config not found",
            &request_id,
        );
    };
    if store
        .is_phone_number_attached(phone_number)
        .await
        .unwrap_or(false)
    {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "This phone number is already attached to an incoming call policy. Release it before attaching it again.",
            &request_id,
        );
    }

    match store
        .attach_policy_phone_number(&AttachPolicyPhoneNumber {
            project_id: &caller.project_id,
            policy_id: &policy.id,
            config_id,
            phone_number,
            provider_phone_number_id: phone_number_id,
            country_code: None,
            area_code: None,
        })
        .await
    {
        Ok(row_id) => (
            StatusCode::OK,
            Json(json!({
                "success": true,
                "phoneNumberId": phone_number_id,
                "phoneNumber": phone_number,
                "incomingCallPolicyPhoneNumberId": row_id,
            })),
        )
            .into_response(),
        Err(err) => {
            tracing::error!("Failed to attach existing number to policy: {err}");
            answers::unexplained_answer(&request_id)
        }
    }
}

/// `DELETE /phone-number/release/{incomingCallPolicyId}` (`PhoneNumber.ts`).
pub(crate) async fn handle_phone_number_release_by_policy(
    State(state): State<Arc<NotificationRouterState>>,
    Path(policy_id): Path<String>,
    headers: HeaderMap,
) -> Response {
    release_policy_numbers(state, headers, &policy_id, None).await
}

/// `DELETE /phone-number/release/{incomingCallPolicyId}/{incomingCallPolicyPhoneNumberId}`.
pub(crate) async fn handle_phone_number_release_by_policy_and_number(
    State(state): State<Arc<NotificationRouterState>>,
    Path((policy_id, phone_number_row_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    release_policy_numbers(state, headers, &policy_id, Some(&phone_number_row_id)).await
}

async fn release_policy_numbers(
    state: Arc<NotificationRouterState>,
    headers: HeaderMap,
    policy_id: &str,
    phone_number_row_id: Option<&str>,
) -> Response {
    let request_id = answers::request_id(&headers);
    let access = ProjectRouteAccess {
        required_permission_groups: &[INCOMING_CALL_POLICY_UPDATE_PERMISSIONS],
        require_write: true,
        require_human_user: true,
        permission_refusal: PHONE_NUMBER_CHANGE_REFUSAL_MESSAGE,
    };
    let caller =
        match require_authenticated_project_member(&state, &headers, None, &access, &request_id)
            .await
        {
            Ok(c) => c,
            Err(refusal) => return refusal,
        };

    if Uuid::try_parse(policy_id).is_err() {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "incomingCallPolicyId is not valid",
            &request_id,
        );
    }
    if let Some(row_id) = phone_number_row_id {
        if Uuid::try_parse(row_id).is_err() {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                "incomingCallPolicyPhoneNumberId is not valid",
                &request_id,
            );
        }
    }

    let Some(store) = &state.data_store else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Incoming call policy not found",
            &request_id,
        );
    };

    let policy = match store.find_incoming_call_policy(policy_id).await {
        Ok(Some(p)) if p.project_id.eq_ignore_ascii_case(&caller.project_id) => p,
        Ok(_) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                "Incoming call policy not found",
                &request_id,
            );
        }
        Err(e) => {
            tracing::error!("Failed to load IncomingCallPolicy {policy_id}: {e}");
            return answers::unexplained_answer(&request_id);
        }
    };

    let rows = store
        .list_policy_phone_numbers(&policy.id)
        .await
        .unwrap_or_default();
    let targets: Vec<_> = match phone_number_row_id {
        Some(target_id) => rows
            .into_iter()
            .filter(|r| r.id.eq_ignore_ascii_case(target_id))
            .collect(),
        None => rows,
    };

    for row in &targets {
        if let Some(provider_sid) = row.call_provider_phone_number_id.as_deref() {
            let cfg_id = row
                .project_call_sms_config_id
                .as_deref()
                .or(policy.project_call_sms_config_id.as_deref());
            if let Ok(twilio) =
                resolve_twilio_for_config(&state, &caller.project_id, cfg_id, &request_id).await
            {
                if let Err(err) = twilio.release_number(provider_sid).await {
                    tracing::error!("Failed to release provider number {provider_sid}: {err}");
                    return answers::unexplained_answer(&request_id);
                }
            }
        }
        let _ = store.delete_policy_phone_number(&row.id).await;
    }

    if targets.is_empty() && phone_number_row_id.is_none() {
        if let Some(provider_sid) = policy.call_provider_phone_number_id.as_deref() {
            if let Ok(twilio) = resolve_twilio_for_config(
                &state,
                &caller.project_id,
                policy.project_call_sms_config_id.as_deref(),
                &request_id,
            )
            .await
            {
                if let Err(err) = twilio.release_number(provider_sid).await {
                    tracing::error!("Failed to release legacy number {provider_sid}: {err}");
                    return answers::unexplained_answer(&request_id);
                }
            }
        }
        let _ = store.clear_legacy_policy_phone_number(&policy.id).await;
    }

    (StatusCode::OK, Json(json!({ "success": true }))).into_response()
}

/// `POST /phone-number/release` — body-based release for authenticated project members.
pub(crate) async fn handle_phone_number_release_post(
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
        required_permission_groups: &[INCOMING_CALL_POLICY_UPDATE_PERMISSIONS],
        require_write: true,
        require_human_user: true,
        permission_refusal: PHONE_NUMBER_CHANGE_REFUSAL_MESSAGE,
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

    if let Some(policy_id) =
        read_str_field(&body, &["incomingCallPolicyId", "incoming_call_policy_id"])
    {
        let row_id = read_str_field(
            &body,
            &[
                "incomingCallPolicyPhoneNumberId",
                "incoming_call_policy_phone_number_id",
            ],
        );
        return release_policy_numbers(state, headers, policy_id, row_id).await;
    }

    let Some(sid) = read_str_field(&body, &["phoneNumberId", "incoming_number_sid"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "incomingCallPolicyId or phoneNumberId is required",
            &request_id,
        );
    };
    let config_id = read_str_field(
        &body,
        &["projectCallSMSConfigId", "project_call_sms_config_id"],
    );
    let twilio =
        match resolve_twilio_for_config(&state, &caller.project_id, config_id, &request_id).await {
            Ok(c) => c,
            Err(resp) => return resp,
        };
    match twilio.release_number(sid).await {
        Ok(released) => (
            StatusCode::OK,
            Json(json!({ "success": released, "released": released })),
        )
            .into_response(),
        Err(err) => {
            tracing::error!("Twilio release_number failed: {err}");
            answers::unexplained_answer(&request_id)
        }
    }
}

/// `POST /phone-number/internal/release` — cluster-key-only internal number release route.
pub(crate) async fn handle_phone_number_internal_release(
    State(state): State<Arc<NotificationRouterState>>,
    headers: HeaderMap,
    raw: Bytes,
) -> Response {
    let request_id = answers::request_id(&headers);
    let body = match answers::express_body(&headers, &raw, &request_id) {
        Ok(b) => b,
        Err(resp) => return resp,
    };
    let Some(sid) = read_str_field(&body, &["phoneNumberId", "incoming_number_sid"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "phoneNumberId is required",
            &request_id,
        );
    };
    let Some(twilio) = &state.twilio_client else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Twilio client not configured",
            &request_id,
        );
    };
    match twilio.release_number(sid).await {
        Ok(released) => (StatusCode::OK, Json(json!({ "success": released }))).into_response(),
        Err(err) => {
            tracing::error!("Internal phone number release failed: {err}");
            answers::unexplained_answer(&request_id)
        }
    }
}

// ============================================================================
// Subscriber Notification Preview Routes (`/subscriber-notification-preview/*`)
// ============================================================================

#[derive(Debug, Clone)]
enum ParsedPreviewRequest {
    IncidentCreated {
        title: String,
        description: String,
        monitor_ids: Vec<String>,
        status_page_ids: Vec<String>,
        is_private: bool,
        notify_subscribers: bool,
    },
    IncidentPublicNoteCreated {
        incident_id: String,
        note: String,
    },
}

fn read_string_array(obj: &Map<String, Value>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        })
        .unwrap_or_default()
}

fn parse_preview_request(body: &Value) -> Result<ParsedPreviewRequest, String> {
    let obj = body
        .as_object()
        .ok_or_else(|| "Request body must be a JSON object.".to_owned())?;
    let event = obj.get("event").and_then(Value::as_str).unwrap_or("");
    match event {
        "IncidentCreated" => {
            let inc = obj
                .get("incident")
                .and_then(Value::as_object)
                .ok_or_else(|| "incident is required for IncidentCreated preview.".to_owned())?;
            let title = inc
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .trim()
                .to_owned();
            if title.len() > PREVIEW_MAX_TITLE_LENGTH {
                return Err(format!(
                    "Incident title must be at most {PREVIEW_MAX_TITLE_LENGTH} characters."
                ));
            }
            let description = inc
                .get("description")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if description.len() > PREVIEW_MAX_TEXT_LENGTH {
                return Err(format!(
                    "Incident description must be at most {PREVIEW_MAX_TEXT_LENGTH} characters."
                ));
            }
            if let Some(cf) = inc.get("customFields").and_then(Value::as_object) {
                if cf.len() > PREVIEW_MAX_CUSTOM_FIELD_COUNT {
                    return Err(format!(
                        "At most {PREVIEW_MAX_CUSTOM_FIELD_COUNT} custom fields are supported."
                    ));
                }
            }
            Ok(ParsedPreviewRequest::IncidentCreated {
                title,
                description,
                monitor_ids: read_string_array(inc, "monitorIds"),
                status_page_ids: read_string_array(inc, "statusPageIds"),
                is_private: inc
                    .get("isPrivate")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                notify_subscribers: inc
                    .get("shouldStatusPageSubscribersBeNotifiedOnIncidentCreated")
                    .and_then(Value::as_bool)
                    .unwrap_or(true),
            })
        }
        "IncidentPublicNoteCreated" => {
            let incident_id = obj
                .get("incidentId")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| "incidentId is required.".to_owned())?
                .to_owned();
            if Uuid::try_parse(&incident_id).is_err() {
                return Err("incidentId is not a valid UUID.".to_owned());
            }
            let note = obj
                .get("note")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            if note.len() > PREVIEW_MAX_TEXT_LENGTH {
                return Err(format!(
                    "Note must be at most {PREVIEW_MAX_TEXT_LENGTH} characters."
                ));
            }
            Ok(ParsedPreviewRequest::IncidentPublicNoteCreated { incident_id, note })
        }
        _ => Err("event must be IncidentCreated or IncidentPublicNoteCreated.".to_owned()),
    }
}

struct RenderedPreviewPage {
    status_page_id: String,
    name: String,
    smtp_config_id: Option<String>,
    subject: String,
    html: String,
    email_subscribers: u64,
    sms_subscribers: u64,
    webhook_subscribers: u64,
    slack_subscribers: u64,
    microsoft_teams_subscribers: u64,
}

struct PreviewBuildOutcome {
    event: &'static str,
    nothing_sent_reason: Option<&'static str>,
    pages: Vec<RenderedPreviewPage>,
}

async fn build_subscriber_preview(
    state: &NotificationRouterState,
    project_id: &str,
    parsed: &ParsedPreviewRequest,
    only_status_page_id: Option<&str>,
) -> Result<PreviewBuildOutcome, (ExceptionCode, String)> {
    let (event_name, title, body_md, monitor_ids, status_page_ids, draft_reason) = match parsed {
        ParsedPreviewRequest::IncidentCreated {
            title,
            description,
            monitor_ids,
            status_page_ids,
            is_private,
            notify_subscribers,
        } => {
            let reason = if *is_private {
                Some("PrivateIncident")
            } else if !*notify_subscribers {
                Some("NotifyOff")
            } else if monitor_ids.is_empty() && status_page_ids.is_empty() {
                Some("NoMonitors")
            } else {
                None
            };
            (
                "IncidentCreated",
                if title.is_empty() {
                    "New Incident".to_owned()
                } else {
                    title.clone()
                },
                description.clone(),
                monitor_ids.clone(),
                status_page_ids.clone(),
                reason,
            )
        }
        ParsedPreviewRequest::IncidentPublicNoteCreated { incident_id, note } => {
            let Some(store) = &state.data_store else {
                return Err((
                    ExceptionCode::NotFoundException,
                    "Incident not found.".to_owned(),
                ));
            };
            let inc = store
                .find_preview_incident(project_id, incident_id)
                .await
                .map_err(|e| (ExceptionCode::ServerException, e.to_string()))?
                .ok_or_else(|| {
                    (
                        ExceptionCode::NotFoundException,
                        "Incident not found.".to_owned(),
                    )
                })?;
            let reason = if inc.is_private {
                Some("PrivateIncident")
            } else if !inc.is_visible_on_status_page {
                Some("HiddenFromStatusPages")
            } else if inc.monitor_ids.is_empty() && inc.status_page_ids.is_empty() {
                Some("NoMonitors")
            } else {
                None
            };
            (
                "IncidentPublicNoteCreated",
                inc.title,
                note.clone(),
                inc.monitor_ids,
                inc.status_page_ids,
                reason,
            )
        }
    };

    if let Some(reason) = draft_reason {
        return Ok(PreviewBuildOutcome {
            event: event_name,
            nothing_sent_reason: Some(reason),
            pages: Vec::new(),
        });
    }

    let pages_raw = match &state.data_store {
        Some(store) => store
            .list_preview_status_pages(project_id, &monitor_ids, &status_page_ids)
            .await
            .map_err(|e| (ExceptionCode::ServerException, e.to_string()))?,
        None => Vec::new(),
    };

    if pages_raw.is_empty() {
        return Ok(PreviewBuildOutcome {
            event: event_name,
            nothing_sent_reason: Some("NoStatusPages"),
            pages: Vec::new(),
        });
    }

    let notifying_pages: Vec<_> = pages_raw
        .into_iter()
        .filter(|p| p.send_subscriber_notifications)
        .collect();
    if notifying_pages.is_empty() {
        return Ok(PreviewBuildOutcome {
            event: event_name,
            nothing_sent_reason: Some("NotificationsOff"),
            pages: Vec::new(),
        });
    }

    let mut rendered_pages = Vec::new();
    let rendered_md = ou_markdown::render_email_markdown(&body_md);
    for page in notifying_pages {
        if let Some(only) = only_status_page_id {
            if !page.status_page_id.eq_ignore_ascii_case(only) {
                continue;
            }
        }
        let subject = if event_name == "IncidentCreated" {
            format!("[{}] New Incident: {}", page.name, title)
        } else {
            format!("[{}] Update on Incident: {}", page.name, title)
        };
        let html = format!(
            "<h2>{}</h2><h3>{}</h3><div>{}</div>",
            ou_markdown::escape::safe_html_escape(&page.name),
            ou_markdown::escape::safe_html_escape(&title),
            rendered_md
        );
        rendered_pages.push(RenderedPreviewPage {
            status_page_id: page.status_page_id,
            name: page.name,
            smtp_config_id: page.smtp_config_id,
            subject,
            html,
            email_subscribers: page.email_subscribers,
            sms_subscribers: page.sms_subscribers,
            webhook_subscribers: page.webhook_subscribers,
            slack_subscribers: page.slack_subscribers,
            microsoft_teams_subscribers: page.microsoft_teams_subscribers,
        });
    }

    Ok(PreviewBuildOutcome {
        event: event_name,
        nothing_sent_reason: None,
        pages: rendered_pages,
    })
}

/// `POST /subscriber-notification-preview/preview` (`SubscriberNotificationPreview.ts`).
pub(crate) async fn handle_subscriber_preview(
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
        required_permission_groups: &[SUBSCRIBER_PREVIEW_PERMISSIONS],
        require_write: false,
        require_human_user: false,
        permission_refusal: "You do not have permission to preview subscriber notifications.",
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
    // A preview renders an email per page: bounded per person
    // (`SubscriberNotificationPreviewRateLimit`).
    let limit = SubscriberNotificationPreviewRateLimit::new(Arc::clone(
        &state.verification_rate_limit_store,
    ));
    if let Some(refusal) = limit.enforce(Some(&caller.user_id)).await {
        return refusal;
    }

    let parsed = match parse_preview_request(&body) {
        Ok(p) => p,
        Err(msg) => {
            return answers::exception_answer(ExceptionCode::BadDataException, &msg, &request_id);
        }
    };

    let outcome = match build_subscriber_preview(&state, &caller.project_id, &parsed, None).await {
        Ok(o) => o,
        Err((code, msg)) => return answers::exception_answer(code, &msg, &request_id),
    };

    let mut total_email = 0u64;
    let mut total_sms = 0u64;
    let mut total_webhook = 0u64;
    let mut total_slack = 0u64;
    let mut total_teams = 0u64;

    let pages_json: Vec<Value> = outcome
        .pages
        .iter()
        .map(|p| {
            total_email += p.email_subscribers;
            total_sms += p.sms_subscribers;
            total_webhook += p.webhook_subscribers;
            total_slack += p.slack_subscribers;
            total_teams += p.microsoft_teams_subscribers;
            json!({
                "statusPageId": p.status_page_id,
                "name": p.name,
                "subscriberCounts": {
                    "email": p.email_subscribers,
                    "sms": p.sms_subscribers,
                    "webhook": p.webhook_subscribers,
                    "slack": p.slack_subscribers,
                    "microsoftTeams": p.microsoft_teams_subscribers,
                },
                "subject": p.subject,
                "html": p.html,
                "templateChoice": {
                    "usesCustomTemplate": false,
                    "reason": "DefaultTemplate",
                    "customTemplateName": null,
                },
            })
        })
        .collect();

    let payload = json!({
        "event": outcome.event,
        "nothingSentReason": outcome.nothing_sent_reason,
        "statusPages": pages_json,
        "audience": {
            "totalCounts": {
                "email": total_email,
                "sms": total_sms,
                "webhook": total_webhook,
                "slack": total_slack,
                "microsoftTeams": total_teams,
            },
            "hiddenStatusPageCount": 0,
        },
    });

    (
        StatusCode::OK,
        [(header::CACHE_CONTROL, "no-store, no-cache, must-revalidate")],
        Json(payload),
    )
        .into_response()
}

/// `POST /subscriber-notification-preview/send-test` (`SubscriberNotificationPreview.ts`).
/// Sends one status page's preview email strictly to the signed-in caller's own verified
/// account email address (never to a caller-supplied destination).
pub(crate) async fn handle_subscriber_preview_send_test(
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
        required_permission_groups: &[SUBSCRIBER_PREVIEW_PERMISSIONS],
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
    // Test emails a person sends themselves, bounded per person
    // (`SubscriberNotificationTestSendRateLimit`).
    let limit = SubscriberNotificationTestSendRateLimit::new(Arc::clone(
        &state.verification_rate_limit_store,
    ));
    if let Some(refusal) = limit.enforce(Some(&caller.user_id)).await {
        return refusal;
    }

    let Some(status_page_id) = read_str_field(&body, &["statusPageId", "status_page_id"]) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "statusPageId is required.",
            &request_id,
        );
    };
    if Uuid::try_parse(status_page_id).is_err() {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "statusPageId is not a valid UUID.",
            &request_id,
        );
    }

    let parsed = match parse_preview_request(&body) {
        Ok(p) => p,
        Err(msg) => {
            return answers::exception_answer(ExceptionCode::BadDataException, &msg, &request_id);
        }
    };

    let Some(store) = &state.data_store else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Your account has no email address to send a test email to.",
            &request_id,
        );
    };
    let user = match store.find_user_contact(&caller.user_id).await {
        Ok(Some(u)) => u,
        Ok(None) => {
            return answers::exception_answer(
                ExceptionCode::BadDataException,
                "Your account has no email address to send a test email to.",
                &request_id,
            );
        }
        Err(err) => {
            tracing::error!(
                "Failed to load user {} for subscriber preview test: {err}",
                caller.user_id
            );
            return answers::unexplained_answer(&request_id);
        }
    };
    let Some(caller_email) = user.email.filter(|e| !e.trim().is_empty()) else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Your account has no email address to send a test email to.",
            &request_id,
        );
    };
    if !user.is_email_verified {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Verify your account email address before sending a test email.",
            &request_id,
        );
    }

    let outcome =
        match build_subscriber_preview(&state, &caller.project_id, &parsed, Some(status_page_id))
            .await
        {
            Ok(o) => o,
            Err((code, msg)) => return answers::exception_answer(code, &msg, &request_id),
        };

    let Some(page) = outcome.pages.into_iter().next() else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "Nothing would be sent to that status page.",
            &request_id,
        );
    };

    let Some(mail_service) = &state.mail_service else {
        return answers::exception_answer(
            ExceptionCode::BadDataException,
            "The mail service is not set up.",
            &request_id,
        );
    };

    let email_server = match page.smtp_config_id.as_deref() {
        Some(id) => mail_service
            .project_smtp_config_server(id)
            .await
            .ok()
            .flatten(),
        None => None,
    };

    let outgoing = OutgoingEmail {
        to_email: caller_email.clone(),
        envelope: EmailEnvelope {
            subject: format!("{PREVIEW_TEST_SUBJECT_PREFIX}{}", page.subject),
            is_subject_literal: true,
            template_type: None,
            vars: Map::new(),
            body: Some(page.html),
            language: None,
        },
        ..OutgoingEmail::default()
    };

    match mail_service
        .send(
            &outgoing,
            &EmailSendOptions {
                email_server,
                project_id: Some(caller.project_id),
                timeout: Some(std::time::Duration::from_secs(10)),
                ..EmailSendOptions::default()
            },
        )
        .await
    {
        Ok(()) => (StatusCode::OK, Json(json!({ "sentTo": caller_email }))).into_response(),
        Err(err) => {
            if let Some(code) = err.exception_code() {
                answers::exception_answer(code, &err.to_string(), &request_id)
            } else {
                tracing::error!("Failed to send subscriber preview test email: {err}");
                answers::unexplained_answer(&request_id)
            }
        }
    }
}
