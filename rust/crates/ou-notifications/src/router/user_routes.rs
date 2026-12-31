//! User-authenticated and master-admin-authenticated notification routes (`#13923`, `#13924`):
//!
//! - `POST /smtp-config/test` & `GET /smtp-config/aws-role-setup` (Project member with
//!   `ProjectSMTPConfig` Create permission)
//! - `POST /server-test/{email,sms,call,push,send}` (Master admin only)
//! - `POST /phone-number/{search,list-owned,assign-existing,purchase}`,
//!   `DELETE /phone-number/release/{policyId}[/{phoneNumberId}]` (a member or an API key with
//!   `IncomingCallPolicy` permissions)
//! - `POST /subscriber-notification-preview/{preview,send-test}` (a member who may declare or
//!   edit incidents, or post public notes on them)

use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use ou_auth::set_up_problems::{EMAIL_NOT_SET_UP, PUSH_TURNED_OFF};
use ou_config::EnvSource;
use ou_db_pg::DbError;
use ou_delivery_ledger::{DeliveryChannel, DeliveryDispatch, DeliveryProvider};
use ou_markdown::escape::safe_html_escape;
use ou_wire::ExceptionCode;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, LazyLock};
use uuid::Uuid;

use super::answers;
use super::auth::{
    require_a_test_left, require_authenticated_project_member, require_master_admin,
    AuthenticatedMasterAdmin, ProjectRouteAccess, AMAZON_SES_ROLE_SETUP_PERMISSION_MESSAGE,
    PROJECT_SMTP_CONFIG_CREATE_PERMISSIONS, TEST_NOTIFICATION_PERMISSION_MESSAGE,
};
use super::message_senders;
use super::stores::UserPushDeviceRecord;
use super::NotificationRouterState;
use crate::aws_sts::{normalize_trusted_principal_arn, AwsStsClient};
use crate::email::{send_even_without_images, EmailMessage};
use crate::email_address::new_email;
use crate::email_service::{EmailSendOptions, OutgoingEmail};
use crate::email_settings::{js_text, project_smtp_config_to_email_server, MailTransportType};
use crate::email_templates::{EmailEnvelope, ONEUPTIME_PRODUCT_NAME};
use crate::messaging_push::PushDeliveryLevel;
use crate::push_support::{
    build_expo_push_client, classify_push_device_type, push_failure_reason, push_provider,
    send_push_to_device, vapid_subject, DevicePushMessage, PushTransportKind,
    SinglePushDispatchResult,
};
use crate::push_switch::is_push_turned_off;
use crate::sending_health::{ServerSendingChannel, ServerSendingOutcome};
use crate::server_test_sends::{self, with_how_the_sms_ended, ServerTestSendAnswer};
use crate::telephony_config::ServerTelephonyConfig;
use crate::twilio_numbers::twilio_refusal;
use crate::voice_sms::{
    telephony_failure_reason, CallWords, MessageAbout, OutgoingMessage, Sender, TwimlStep,
};
use crate::whose_failure::{went_out, FailedSend};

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
    "This is a test call from {{product}}. Calls from this server work.";
const SERVER_TEST_PUSH_TITLE: &str = "Test push from OneUptime";
const SERVER_TEST_PUSH_TEXT: &str =
    "This is a test push from your OneUptime server. Push notifications from this server reach this device.";
// The Admin Dashboard says these two in every language (`SERVER_TEST_PUSH_REASONS`).
const SERVER_TEST_PUSH_NO_DEVICES: &str = "You have no phone or browser registered for push notifications. Register one under User Settings > Notification Methods in the Dashboard.";
const SERVER_TEST_PUSH_NO_VAPID_KEYS: &str = "Your browsers cannot get a push from this server: it has no VAPID keys. Set VAPID_PUBLIC_KEY and VAPID_PRIVATE_KEY, or register a phone with the OneUptime On-Call app.";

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

static SERVER_ROLE_SETUP_STS: LazyLock<AwsStsClient> = LazyLock::new(AwsStsClient::default);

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
        .map(normalize_trusted_principal_arn);
    if resolved_arn.is_none() {
        resolved_arn = SERVER_ROLE_SETUP_STS
            .get_server_trusted_principal_arn()
            .await;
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
                // Named as the rest of the email is, by the branding it is written with.
                subject: "Test Email from OneUptime".to_owned(),
                is_subject_literal: false,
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

        return match mail_service
            .send_checking_role_afresh(&outgoing, &options)
            .await
        {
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

fn server_test_answer(answer: &ServerTestSendAnswer) -> Response {
    (StatusCode::OK, Json(answer.to_json())).into_response()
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
    send_server_test_email(&state, &to, &request_id).await
}

async fn send_server_test_email(
    state: &NotificationRouterState,
    to: &str,
    request_id: &str,
) -> Response {
    if let Some(mail_service) = &state.mail_service {
        return match server_test_sends::send_server_test_email(mail_service, to).await {
            Ok(answer) => server_test_answer(&answer),
            Err(error) => {
                tracing::error!(%error, "This server's email settings could not be read");
                answers::db_error_answer(&error, request_id)
            }
        };
    }

    let answer = ServerTestSendAnswer::accepted(ServerSendingChannel::Email, to, None);
    if let Some(transport) = &state.mail_transport {
        let brand = crate::installation_brand();
        let product = brand.name();
        let msg = EmailMessage {
            to: to.to_owned(),
            cc: Vec::new(),
            from_email: "noreply@oneuptime.local".to_owned(),
            from_name: Some(product.to_owned()),
            reply_to: None,
            subject: format!("Test Email from {product}"),
            html: format!(
                "<p>This is a test email from your {} server.</p>",
                safe_html_escape(product)
            ),
            text: None,
            inline_images: Vec::new(),
            attachments: Vec::new(),
            headers: BTreeMap::new(),
            idempotency_key: None,
        };
        let answer = ServerTestSendAnswer {
            sent_through: Some(transport.provider_name().to_owned()),
            ..answer
        };
        let sent = send_even_without_images(transport.as_ref(), &msg, &[]).await;
        return server_test_answer(&match sent {
            Ok(_) => answer,
            Err(refusal) => answer.refused(&refusal.to_string()),
        });
    }

    server_test_answer(&answer.not_set_up(EMAIL_NOT_SET_UP))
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
    let admin = match require_master_admin(&state, &headers, &request_id).await {
        Ok(admin) => admin,
        Err(refusal) => return refusal,
    };
    let raw_phone = read_str_field(&body, &["toPhone", "to"]).unwrap_or("");
    let phone = match validate_phone_e164(raw_phone) {
        Ok(p) => p,
        Err(msg) => {
            return answers::exception_answer(ExceptionCode::BadDataException, msg, &request_id);
        }
    };
    send_server_test(&state, &admin, &phone, false, "en", &request_id).await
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

/// The server's test SMS, or its call when `is_call`, through what its own messages go out
/// through (`ServerTestSendService`). Settings that are missing are said before anything is sent,
/// and `admin` may send only so many tests in an hour (`crate::test_send_limit`).
async fn send_server_test(
    state: &NotificationRouterState,
    admin: &AuthenticatedMasterAdmin,
    to: &str,
    is_call: bool,
    language: &str,
    request_id: &str,
) -> Response {
    let (measured, sending) = if is_call {
        (DeliveryChannel::Call, ServerSendingChannel::Call)
    } else {
        (DeliveryChannel::Sms, ServerSendingChannel::Sms)
    };
    let server = match &state.data_store {
        Some(store) => match store.load_server_telephony_config().await {
            Ok(server) => server,
            Err(error) => {
                tracing::error!(%error, "This server's SMS and call settings could not be read");
                return answers::db_error_answer(&error, request_id);
            }
        },
        None => ServerTelephonyConfig::default(),
    };
    let answer = ServerTestSendAnswer::accepted(sending, to, Some(server.sent_through(is_call)));
    let sender = match message_senders::servers_sender(state, &server, to, is_call) {
        Ok(sender) => sender,
        Err(why) => {
            let missing = server.set_up_problem(is_call).unwrap_or(why);
            return server_test_answer(&answer.not_set_up(&missing));
        }
    };
    // Admins whom only the session store names, by no id, are counted as one.
    let sent_by = admin.user_id.as_deref().unwrap_or("server-admin");
    if let Err(refusal) = require_a_test_left(state, sent_by, request_id).await {
        return refusal;
    }

    let words = CallWords {
        language,
        write: &|translator, _| {
            let product = [("product", ONEUPTIME_PRODUCT_NAME)];
            let message = translator.translate_template(SERVER_TEST_CALL_TEXT, &product);
            let steps = vec![
                TwimlStep::Say {
                    message: message.clone(),
                },
                TwimlStep::Hangup,
            ];
            (message, steps)
        },
    };
    let call = words.through(&sender);
    // What it was sent through, when that is Twilio, and what is known of it there.
    let mut at_twilio = None;
    let (sent, dispatch) = match sender {
        Sender::Twilio(sender) => {
            let dispatch = DeliveryDispatch::start(measured).via(DeliveryProvider::Twilio);
            let twilio = message_senders::twilio_client(state, &sender);
            let sent = if is_call {
                let placed = twilio.place(to, &call, None, None).await;
                placed.map(|(sid, _)| sid)
            } else {
                twilio.send_sms(to, SERVER_TEST_SMS_TEXT, None).await
            };
            let sid = sent.as_ref().ok().filter(|_| !is_call).cloned();
            at_twilio = Some((twilio, sid.unwrap_or_default()));
            (sent.map(drop), dispatch)
        }
        Sender::Other(provider) => {
            let provider = provider.for_message(OutgoingMessage {
                is_call,
                about: MessageAbout {
                    in_language: call.in_language.clone(),
                    ..MessageAbout::default()
                },
                steps: &call.steps,
                otherwise: call.otherwise.as_deref(),
                language: call.language,
                ..OutgoingMessage::default()
            });
            let text: &str = if is_call {
                &call.plain
            } else {
                SERVER_TEST_SMS_TEXT
            };
            let dispatch = DeliveryDispatch::start(measured).via(provider.kind.delivery_provider());
            let sent = state
                .alternative_dispatcher
                .dispatch(&provider, to, text, is_call)
                .await;
            (sent.map(drop), dispatch)
        }
    };
    let error = sent.err();
    count_server_test(
        dispatch,
        error.is_none(),
        error.as_ref().and_then(telephony_failure_reason),
    );
    if let Some(store) = &state.data_store {
        let outcome = match &error {
            None => went_out(sending, to),
            Some(error) => FailedSend::of_telephony(error).outcome(sending, to),
        };
        let _ = store.record_server_sending_health(&outcome).await;
    }
    let refusal = error.map(|error| {
        let twilio_said = match at_twilio {
            Some(_) => twilio_refusal(&error, is_call),
            None => None,
        };
        twilio_said.unwrap_or_else(|| error.to_string())
    });
    server_test_answer(&match (refusal, at_twilio) {
        (Some(why), _) => answer.refused(&why),
        (None, Some((twilio, sid))) => {
            let store = state.data_store.as_deref();
            with_how_the_sms_ended(answer, &twilio, &sid, state.sms_delivery_wait, store).await
        }
        (None, None) => answer,
    })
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
    send_server_test(&state, &admin, &phone, true, &language, &request_id).await
}

/// `POST /server-test/push` — master admin test push to their own registered devices, each
/// through its own push service. A device its push service says is gone gets no pushes any more.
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
    let Some(admin_id) = admin.user_id else {
        return answers::exception_answer(
            ExceptionCode::NotAuthenticatedException,
            "Sign in again to send a test push to your own devices.",
            &request_id,
        );
    };
    match send_server_test_push(&state, &admin_id).await {
        Ok(answer) => server_test_answer(&answer),
        Err(error) => {
            tracing::error!(%error, "What the server's test push needs could not be read");
            answers::db_error_answer(&error, &request_id)
        }
    }
}

/// The server's test push to every device `admin_id` registered (`ServerTestSendService.sendPush`).
/// What is missing is said before anything is sent, and browsers are left out while the server
/// has no keys to push to them with.
async fn send_server_test_push(
    state: &NotificationRouterState,
    admin_id: &str,
) -> Result<ServerTestSendAnswer, DbError> {
    let answer = ServerTestSendAnswer::accepted(ServerSendingChannel::Push, "", None);
    let Some(store) = &state.data_store else {
        return Ok(answer.not_set_up(SERVER_TEST_PUSH_NO_DEVICES));
    };
    if let Some(pool) = store.pg_pool() {
        if is_push_turned_off(pool).await? {
            return Ok(answer.not_set_up(PUSH_TURNED_OFF));
        }
    }
    let mut devices = store.list_user_push_devices(admin_id).await?;
    // A phone registered in three projects is one phone.
    let mut tokens = BTreeSet::new();
    devices.retain(|device| tokens.insert(device.device_token.trim().to_owned()));
    if devices.is_empty() {
        return Ok(answer.not_set_up(SERVER_TEST_PUSH_NO_DEVICES));
    }
    let is_browser = |device: &UserPushDeviceRecord| {
        let kind = classify_push_device_type(Some(&device.device_type), &device.device_token);
        kind == PushTransportKind::WebPush
    };
    let mut vapid_keys = None;
    if devices.iter().any(is_browser) {
        let mut why = SERVER_TEST_PUSH_NO_VAPID_KEYS.to_owned();
        vapid_keys = match store.load_or_create_vapid_keys().await {
            Err(DbError::BadData(what)) => {
                why = format!("Your browsers cannot get a push from this server: {what}");
                None
            }
            keys => keys?,
        };
        devices.retain(|device| vapid_keys.is_some() || !is_browser(device));
        if devices.is_empty() {
            return Ok(answer.not_set_up(&why));
        }
    }

    let expo_client = match state.expo_client.as_deref() {
        Some(client) => client.clone(),
        None => build_expo_push_client(
            std::env::var("EXPO_ACCESS_TOKEN").ok().as_deref(),
            std::env::var("PUSH_NOTIFICATION_RELAY_URL").ok().as_deref(),
        ),
    };
    let subject = vapid_subject(&EnvSource::from_process_env().unwrap_or_default());
    // As for a page: only to the push services of the browsers' makers.
    #[cfg(any(test, feature = "testkit"))]
    let only_push_services = !state.pushes_browsers_anywhere;
    #[cfg(not(any(test, feature = "testkit")))]
    let only_push_services = true;
    let (expo_client, vapid_keys) = (&expo_client, vapid_keys.as_ref());
    let subject = subject.as_str();
    let sends = devices.iter().map(|device| async move {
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
            vapid_keys,
            subject,
            only_push_services,
            &state.webhook_ssrf_policy,
        )
        .await;
        dispatch.set_provider(push_provider(&outcome));
        count_server_test(dispatch, outcome.accepted, push_failure_reason(&outcome));
        if outcome.device_gone {
            let _ = store.deactivate_push_device(&device.device_token).await;
        }
        (device.device_name.as_str(), outcome)
    });
    let ended = futures::future::join_all(sends).await;
    let (took, refused): (Vec<_>, Vec<_>) =
        ended.into_iter().partition(|(_, outcome)| outcome.accepted);
    let names: Vec<&str> = took.iter().map(|(name, _)| *name).collect();
    let why = why_devices_took_no_push(&refused);
    if !took.is_empty() {
        let worked = ServerSendingOutcome::success(ServerSendingChannel::Push);
        let _ = store.record_server_sending_health(&worked).await;
        let note = format!("{}/{} devices took it. {why}", took.len(), devices.len());
        return Ok(ServerTestSendAnswer {
            to: names.join(", "),
            message: (!refused.is_empty()).then_some(note),
            ..answer
        });
    }

    let server_failure = refused
        .iter()
        .find_map(|(_, outcome)| outcome.server_failure);
    let outcome = match server_failure {
        Some(scope) => ServerSendingOutcome {
            scope,
            ..ServerSendingOutcome::failure(ServerSendingChannel::Push, &why, None)
        },
        None => {
            let names: Vec<&str> = refused.iter().map(|(name, _)| *name).collect();
            let to = names.join(", ");
            ServerSendingOutcome::recipient_refusal(ServerSendingChannel::Push, to, &why, None)
        }
    };
    let _ = store.record_server_sending_health(&outcome).await;
    Ok(answer.refused(&why))
}

/// Why devices did not take a push: each reason once, behind the names of its devices.
fn why_devices_took_no_push(refused: &[(&str, SinglePushDispatchResult)]) -> String {
    let mut reasons: Vec<(&str, Vec<&str>)> = Vec::new();
    for &(name, ref outcome) in refused {
        let why = outcome.status_message.as_str();
        match reasons.iter_mut().find(|(said, _)| *said == why) {
            Some((_, names)) => names.push(name),
            None => reasons.push((why, vec![name])),
        }
    }
    let reasons = reasons.iter();
    let said: Vec<String> = reasons
        .map(|(why, names)| format!("{}: {why}", names.join(", ")))
        .collect();
    said.join(" ")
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
    let admin = match require_master_admin(&state, &headers, &request_id).await {
        Ok(admin) => admin,
        Err(refusal) => return refusal,
    };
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
            send_server_test_email(&state, &to, &request_id).await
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
            send_server_test(&state, &admin, &phone, false, "en", &request_id).await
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
            send_server_test(&state, &admin, &phone, true, "en", &request_id).await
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
    handle_phone_number_search,
};
pub(crate) use subscriber_preview::{
    handle_subscriber_preview, handle_subscriber_preview_send_test, subscribers_told,
};
