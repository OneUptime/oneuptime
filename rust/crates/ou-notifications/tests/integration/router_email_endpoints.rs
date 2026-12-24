//! The notification router's email endpoints: sending, the SMTP test, broadcasts,
//! the subscriber preview, and the mail services' delivery-event webhooks.
use crate::logs_support::Logs;
use crate::router_support::{
    assert_unexplained, post_json, post_json_with_headers, router, send, FakeProvider,
    RecordingMailTransport, Reply, TestAuthFixture, TestResult,
};
use async_trait::async_trait;
use aws_lc_rs::encoding::AsDer;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::{KeySize, PrivateDecryptingKey};
use aws_lc_rs::signature::{
    EcdsaKeyPair, KeyPair, RsaKeyPair, ECDSA_P256_SHA256_ASN1_SIGNING, RSA_PKCS1_SHA256,
};
use axum::body::Body;
use axum::http::{Request, StatusCode};
use base64::engine::general_purpose::STANDARD;
use base64::Engine as _;
use chrono::Utc;
use hmac::{Hmac, Mac};
use ou_db_pg::{DbError, PgRow, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_log::EmailLogRow;
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading, ServerEmailSettings,
    SERVER_EMAIL_NOT_SET_UP_MESSAGE,
};
use ou_notifications::email_store::EmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::notification_records::NotificationRecords;
use ou_notifications::router::alt_callbacks::AltProviderCallbackSecrets;
use ou_notifications::router::{
    EmailEventSecrets, NotificationRouterState, PgNotificationDataStore,
};
use ou_runtime::testing::PrintedLog;
use ou_runtime::{build_runtime_router, RuntimeState};
use ou_testkit::{or_skip, CapturedLog};
use serde_json::{json, Value};
use sha2::Sha256;
use std::collections::HashMap;
use std::sync::Arc;

fn state_with_mail(transport: &Arc<RecordingMailTransport>) -> NotificationRouterState {
    NotificationRouterState {
        mail_transport: Some(Arc::clone(transport) as _),
        ..NotificationRouterState::default()
    }
}

async fn post_event(
    secrets: EmailEventSecrets,
    provider: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> Result<Reply, Box<dyn std::error::Error>> {
    let app = router(NotificationRouterState {
        email_event_secrets: secrets,
        ..NotificationRouterState::default()
    });
    let mut request = Request::builder()
        .method("POST")
        .uri(format!("/api/notification/email/events/{provider}"));
    for (name, value) in headers {
        request = request.header(*name, *value);
    }
    send(&app, request.body(Body::from(body.to_owned()))?).await
}

/// Node's tables with nothing saved and nothing to keep.
#[derive(Debug)]
struct NoTables;

#[async_trait]
impl EmailStore for NoTables {
    async fn saved_server_email_settings(&self) -> Result<Option<ServerEmailSettings>, DbError> {
        Ok(None)
    }

    async fn create_email_log(&self, _row: &EmailLogRow) -> Result<(), DbError> {
        Ok(())
    }

    async fn create_server_email_log(&self, _row: PgRow) -> Result<(), DbError> {
        Ok(())
    }
}

#[async_trait]
impl NotificationRecords for NoTables {
    // Every project reads as blocked, and the Mail API's route sends what it is posted
    // all the same, as Node's does: the check is its callers' (`MailService.sendMail`).
    async fn is_project_blocked(&self, _project_id: &str) -> Result<bool, DbError> {
        Ok(true)
    }

    async fn record_send_result(&self, _: &str, _: bool, _: &str) -> Result<bool, DbError> {
        Ok(true)
    }
}

/// Every mail server's transport is the one recording transport.
#[derive(Debug)]
struct Recording(Arc<RecordingMailTransport>);

#[async_trait]
impl MailTransport for Recording {
    fn provider_name(&self) -> &'static str {
        self.0.provider_name()
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.0.send_mail(message).await
    }
}

#[async_trait]
impl MailTransports for Recording {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<std::time::Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Recording(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Recording(Arc::clone(&self.0)))
    }
}

fn state_with_mail_service(transport: &Arc<RecordingMailTransport>) -> NotificationRouterState {
    NotificationRouterState {
        mail_service: Some(Arc::new(MailService::new(
            Arc::new(NoTables),
            Arc::new(Recording(Arc::clone(transport))),
            ServerEmailEnvironmentReading::default(),
            EmailRenderSettings::default(),
            "https://oneuptime.test/admin".to_string(),
        ))),
        ..NotificationRouterState::default()
    }
}

/// A project's own SMTP server, posted with the email (`SMTP_` fields).
fn posted_server(body: Value) -> Value {
    let mut body = body;
    for (name, value) in [
        ("SMTP_ID", json!("22222222-2222-4222-8222-222222222222")),
        ("SMTP_HOST", json!("smtp.acme.test")),
        ("SMTP_PORT", json!(587)),
        ("SMTP_EMAIL", json!("alerts@acme.test")),
        ("SMTP_FROM_NAME", json!("Acme Alerts")),
        ("SMTP_IS_SECURE", json!(true)),
        ("SMTP_AUTH_TYPE", json!("None")),
    ] {
        body[name] = value;
    }
    body
}

#[tokio::test]
async fn email_send_sends_the_email_nodes_body_asks_for() -> TestResult {
    let transport = Arc::new(RecordingMailTransport::default());
    let app = router(state_with_mail_service(&transport));
    for path in ["/email/send", "/api/notification/email/send"] {
        let reply = post_json(
            &app,
            path,
            &posted_server(json!({
                "toEmail": " Oncall@Example.com ",
                "subject": "Monitor {{name}} is down",
                "body": "<p>{{name}} is down</p>",
                "vars": { "name": "Checkout API" },
                "ccEmails": ["ops@example.com", "not an address"],
                "replyToEmail": "help@example.com",
                "projectId": "11111111-1111-4111-8111-111111111111",
                "incidentId": "44444444-4444-4444-8444-444444444444",
            })),
        )
        .await?;
        assert_eq!(reply.status, StatusCode::OK);
        assert_eq!(reply.json()?, json!({}));
    }
    let sent = transport.sent();
    let email = sent.first().ok_or("no email was sent")?;
    assert_eq!(email.to, "oncall@example.com");
    assert_eq!(email.from_email, "alerts@acme.test");
    assert_eq!(email.from_name.as_deref(), Some("Acme Alerts"));
    assert_eq!(email.subject, "Monitor Checkout API is down");
    assert!(email.html.contains("<p>Checkout API is down</p>"));
    assert_eq!(email.cc, vec!["ops@example.com".to_string()]);
    assert_eq!(email.reply_to.as_deref(), Some("help@example.com"));

    // A template Node names is rendered with the vars in place of the body; a null one
    // is no template.
    for template_type in [json!("SimpleMessage.hbs"), Value::Null] {
        let reply = post_json(
            &app,
            "/email/send",
            &posted_server(json!({
                "toEmail": "oncall@example.com",
                "subject": "Templated",
                "templateType": template_type,
                "body": "<p>The body</p>",
                "vars": { "subject": "Templated", "message": "<p>Templated words</p>" },
            })),
        )
        .await?;
        assert_eq!(reply.status, StatusCode::OK);
    }
    let sent = transport.sent();
    let [.., templated, untemplated] = sent.as_slice() else {
        return Err("both emails were not sent".into());
    };
    assert!(
        templated.html.contains("<p>Templated words</p>"),
        "{}",
        templated.html
    );
    assert!(!templated.html.contains("The body"), "{}", templated.html);
    assert!(
        untemplated.html.contains("<p>The body</p>"),
        "{}",
        untemplated.html
    );
    Ok(())
}

#[tokio::test]
async fn email_send_refuses_what_node_refuses_in_its_words() -> TestResult {
    let transport = Arc::new(RecordingMailTransport::default());
    let app = router(state_with_mail_service(&transport));
    // A recipient that is no address, as `new Email` refuses it.
    let reply = post_json(
        &app,
        "/email/send",
        &json!({ "toEmail": "not an address", "subject": "s", "body": "b" }),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(
        reply.error()?,
        "Email not an address is not in valid format."
    );
    // The server's settings, with nothing saved, cannot send it.
    let reply = post_json(
        &app,
        "/email/send",
        &json!({ "toEmail": "a@example.com", "subject": "s", "body": "b" }),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.error()?, SERVER_EMAIL_NOT_SET_UP_MESSAGE);
    // A posted mail server that is not one.
    let reply = post_json(
        &app,
        "/email/send",
        &json!({ "toEmail": "a@example.com", "subject": "s", "body": "b", "SMTP_HOST": "smtp.acme.test" }),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert!(transport.sent().is_empty());
    // A recipient that is no text, or none, is refused as `new Email` refuses it.
    for (body, message) in [
        (
            json!({ "subject": "s" }),
            "Email undefined is not in valid format.",
        ),
        (
            json!(["toEmail"]),
            "Email undefined is not in valid format.",
        ),
        (
            json!({ "toEmail": null }),
            "Email null is not in valid format.",
        ),
        (
            json!({ "toEmail": ["a@example.com"] }),
            "Email a@example.com is not in valid format.",
        ),
    ] {
        let reply = post_json(&app, "/email/send", &body).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert_eq!(reply.json()?["error"], message);
    }
    assert!(transport.sent().is_empty());
    let reply = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/email/send")
            .header("content-type", "application/json")
            .body(Body::from("{not json"))?,
    )
    .await?;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    Ok(())
}

#[tokio::test]
async fn email_send_answers_500_when_the_mail_server_fails_unexplained() -> TestResult {
    let transport = Arc::new(RecordingMailTransport::failing_for(&["gone@example.com"]));
    let app = router(state_with_mail_service(&transport));
    let reply = post_json(
        &app,
        "/email/send",
        &posted_server(
            json!({ "toEmail": "gone@example.com", "subject": "s", "body": "<p>h</p>" }),
        ),
    )
    .await?;
    assert_unexplained(&reply)?;

    // Without a mail service, nothing is sent.
    let app = router(NotificationRouterState::default());
    let reply = post_json(
        &app,
        "/email/send",
        &json!({ "toEmail": "a@example.com", "subject": "s", "body": "b" }),
    )
    .await?;
    assert_unexplained(&reply)?;
    Ok(())
}

#[tokio::test]
async fn smtp_config_test_sends_through_the_smtp_test_transport() -> TestResult {
    let auth = TestAuthFixture::build()?;
    let smtp = Arc::new(RecordingMailTransport::default());
    let mail = Arc::new(RecordingMailTransport::default());
    let app = router(
        NotificationRouterState {
            smtp_test_transport: Some(Arc::clone(&smtp) as _),
            mail_transport: Some(Arc::clone(&mail) as _),
            ..NotificationRouterState::default()
        }
        .with_auth_resolver(Arc::clone(&auth.resolver) as _),
    );
    let bearer = format!("Bearer {}", auth.owner_token);

    let reply = post_json_with_headers(
        &app,
        "/smtp-config/test",
        &[("authorization", &bearer), ("tenantid", &auth.project_id)],
        &json!({ "toEmail": "admin@example.com", "fromEmail": "smtp@example.com", "subject": "SMTP test" }),
    )
    .await?;

    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({}));
    assert!(mail.sent().is_empty());
    let sent = smtp.sent();
    let email = sent.first().ok_or("the SMTP test transport sent nothing")?;
    assert_eq!(email.to, "admin@example.com");
    assert!(email.html.contains("<p>OneUptime SMTP test</p>"));
    Ok(())
}

#[tokio::test]
async fn smtp_config_test_falls_back_to_the_mail_transport_and_reports_its_failure() -> TestResult {
    let auth = TestAuthFixture::build()?;
    let mail = Arc::new(RecordingMailTransport::failing_for(&["admin@example.com"]));
    let app = router(state_with_mail(&mail).with_auth_resolver(Arc::clone(&auth.resolver) as _));
    let bearer = format!("Bearer {}", auth.owner_token);

    let reply = post_json_with_headers(
        &app,
        "/smtp-config/test",
        &[("authorization", &bearer), ("tenantid", &auth.project_id)],
        &json!({ "toEmail": "admin@example.com", "fromEmail": "smtp@example.com", "subject": "SMTP test", "html": "<p>custom</p>" }),
    )
    .await?;

    assert_unexplained(&reply)?;

    // Whoever is given the reference finds its line in the server's log, which says what failed.
    let state = RuntimeState::new("api", "OneUptime", "18.8.0", "sha");
    state.gate().open();
    let app = build_runtime_router(state, app);
    let log = PrintedLog::default();
    let listening = log.listen(None);
    let reply = post_json_with_headers(
        &app,
        "/smtp-config/test",
        &[
            ("authorization", &bearer),
            ("tenantid", &auth.project_id),
            ("x-request-id", "1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d"),
        ],
        &json!({ "toEmail": "admin@example.com" }),
    )
    .await?;
    drop(listening);
    assert_unexplained(&reply)?;
    assert_eq!(reply.json()?["reference"], "1a2b3c4d");
    let lines = log.lines();
    let line = " ERROR [ref 1a2b3c4d] POST /smtp-config/test was answered 500: ";
    assert!(
        lines
            .iter()
            .any(|said| said.contains(line)
                && said.contains("mailbox admin@example.com is unavailable")),
        "{lines:?}"
    );
    Ok(())
}

// ----------------------------------------------------------------------------
// Delivery-event webhooks (`POST /email/events/{provider}`)
// ----------------------------------------------------------------------------

#[tokio::test]
async fn email_events_of_a_mail_service_the_server_does_not_read_are_404() -> TestResult {
    // Node reads exactly these names (`isEmailEventProvider`): no aliases, no other case.
    for provider in ["sparkpost", "ses", "sns", "SendGrid"] {
        let reply = post_event(EmailEventSecrets::default(), provider, &[], "{}").await?;
        assert_eq!(reply.status, StatusCode::NOT_FOUND, "provider {provider}");
        assert_eq!(reply.error()?, "unknown email event provider");
    }
    Ok(())
}

#[tokio::test]
async fn email_events_are_refused_with_403_while_nothing_is_saved_to_check_them() -> TestResult {
    let only_username = EmailEventSecrets {
        postmark_basic_username: Some("hooks".to_owned()),
        ..EmailEventSecrets::default()
    };
    let empty_key = EmailEventSecrets {
        sendgrid_verification_key: Some(String::new()),
        ..EmailEventSecrets::default()
    };
    let cases = [
        (EmailEventSecrets::default(), "sendgrid"),
        (empty_key, "sendgrid"),
        (EmailEventSecrets::default(), "mailgun"),
        (EmailEventSecrets::default(), "postmark"),
        (only_username, "postmark"),
        (EmailEventSecrets::default(), "resend"),
        (EmailEventSecrets::default(), "amazon-ses"),
    ];
    for (secrets, provider) in cases {
        let reply = post_event(secrets, provider, &[], "{}").await?;
        assert_eq!(reply.status, StatusCode::FORBIDDEN, "provider {provider}");
        assert_eq!(
            reply.error()?,
            "nothing is saved to check this mail service's events with"
        );
    }
    Ok(())
}

#[tokio::test]
async fn sendgrid_events_signed_with_the_saved_key_are_accepted() -> TestResult {
    let key_pair = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_ASN1_SIGNING)?;
    let verification_key = STANDARD.encode(key_pair.public_key().as_der()?.as_ref());
    let secrets = EmailEventSecrets {
        sendgrid_verification_key: Some(verification_key),
        ..EmailEventSecrets::default()
    };
    let body = r#"[{"email":"a@example.com","event":"delivered"}]"#;
    let timestamp = Utc::now().timestamp().to_string();
    let signature = key_pair.sign(
        &SystemRandom::new(),
        format!("{timestamp}{body}").as_bytes(),
    )?;
    let signature = STANDARD.encode(signature.as_ref());
    let headers = [
        ("x-twilio-email-event-webhook-signature", signature.as_str()),
        ("x-twilio-email-event-webhook-timestamp", timestamp.as_str()),
    ];

    let accepted = post_event(secrets.clone(), "sendgrid", &headers, body).await?;
    assert_eq!(accepted.status, StatusCode::OK);
    assert_eq!(
        accepted.json()?,
        json!({ "accepted": true, "provider": "sendgrid" })
    );

    let tampered = post_event(
        secrets,
        "sendgrid",
        &headers,
        r#"[{"email":"a@example.com","event":"bounce"}]"#,
    )
    .await?;
    assert_eq!(tampered.status, StatusCode::UNAUTHORIZED);
    assert_eq!(tampered.error()?, "SendGrid ECDSA signature mismatch.");
    Ok(())
}

fn mailgun_body(signing_key: &str, token: &str) -> Result<String, Box<dyn std::error::Error>> {
    let timestamp = Utc::now().timestamp().to_string();
    let mut mac = Hmac::<Sha256>::new_from_slice(signing_key.as_bytes())?;
    mac.update(format!("{timestamp}{token}").as_bytes());
    let signature = hex::encode(mac.finalize().into_bytes());
    Ok(json!({
        "signature": { "timestamp": timestamp, "token": token, "signature": signature },
        "event-data": { "event": "delivered" }
    })
    .to_string())
}

#[tokio::test]
async fn mailgun_events_are_verified_from_the_signature_in_their_body() -> TestResult {
    let secrets = EmailEventSecrets {
        mailgun_signing_key: Some("mg-signing-key".to_owned()),
        ..EmailEventSecrets::default()
    };

    let signed = post_event(
        secrets.clone(),
        "mailgun",
        &[],
        &mailgun_body("mg-signing-key", "tok-1")?,
    )
    .await?;
    assert_eq!(signed.status, StatusCode::OK);
    assert_eq!(
        signed.json()?,
        json!({ "accepted": true, "provider": "mailgun" })
    );

    let forged = post_event(
        secrets.clone(),
        "mailgun",
        &[],
        &mailgun_body("someone-elses-key", "tok-2")?,
    )
    .await?;
    assert_eq!(forged.status, StatusCode::UNAUTHORIZED);
    assert_eq!(forged.error()?, "Mailgun signature mismatch.");

    let not_json = post_event(secrets, "mailgun", &[], "event=delivered").await?;
    assert_eq!(not_json.status, StatusCode::BAD_REQUEST);
    assert_eq!(not_json.error()?, "invalid json");
    Ok(())
}

#[tokio::test]
async fn postmark_events_need_the_saved_basic_credentials() -> TestResult {
    let secrets = EmailEventSecrets {
        postmark_basic_username: Some("hooks".to_owned()),
        postmark_basic_password: Some("s3cret".to_owned()),
        ..EmailEventSecrets::default()
    };
    let good = format!("Basic {}", STANDARD.encode("hooks:s3cret"));
    let bad = format!("Basic {}", STANDARD.encode("hooks:guess"));

    let accepted = post_event(
        secrets.clone(),
        "postmark",
        &[("authorization", good.as_str())],
        r#"{"RecordType":"Delivery"}"#,
    )
    .await?;
    assert_eq!(accepted.status, StatusCode::OK);

    let refused = post_event(
        secrets,
        "postmark",
        &[("authorization", bad.as_str())],
        r#"{"RecordType":"Delivery"}"#,
    )
    .await?;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert!(!refused.error()?.is_empty());
    Ok(())
}

/// The guides of the mail services and of OneUptime Health have an administrator search the log
/// for "email event": a post that is refused is there with its service, the status and why, and
/// another one within the minute is not.
#[tokio::test]
async fn a_refused_post_of_email_events_is_in_the_log_with_why() -> TestResult {
    let secrets = EmailEventSecrets {
        postmark_basic_username: Some("hooks".to_owned()),
        postmark_basic_password: Some("s3cret".to_owned()),
        ..EmailEventSecrets::default()
    };
    let bad = format!("Basic {}", STANDARD.encode("hooks:guess"));
    let headers = [("authorization", bad.as_str())];
    let event = r#"{"RecordType":"Bounce","Email":"somebody@example.com"}"#;
    let log = CapturedLog::default();
    let listening = log.listen();
    for _ in 0..3 {
        let refused = post_event(secrets.clone(), "postmark", &headers, event).await?;
        assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    }
    let not_set_up = post_event(secrets, "sendgrid", &[], event).await?;
    assert_eq!(not_set_up.status, StatusCode::FORBIDDEN);
    drop(listening);
    let mut lines = log.lines();
    lines.retain(|line| line.contains("email event"));
    assert_eq!(
        lines,
        [
            "WARN Refused a post of Postmark's email events (HTTP 401): Postmark Basic Authorization mismatch.",
            "WARN Refused a post of SendGrid's email events (HTTP 403): nothing is saved to check this mail service's events with.",
        ]
    );
    Ok(())
}

/// An event that cannot be written is in the log too, and its mail service is asked for it again.
#[tokio::test]
async fn an_email_event_that_could_not_be_written_is_in_the_log() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = Arc::new(PgService::new(executor, PgServiceConfig::default()));
    let store = PgNotificationDataStore::new(pool.clone(), service);
    let app = router(NotificationRouterState {
        email_event_secrets: EmailEventSecrets {
            postmark_basic_username: Some("hooks".to_owned()),
            postmark_basic_password: Some("s3cret".to_owned()),
            ..EmailEventSecrets::default()
        },
        data_store: Some(Arc::new(store)),
        ..NotificationRouterState::default()
    });
    pool.close().await;
    let good = format!("Basic {}", STANDARD.encode("hooks:s3cret"));
    let event = json!({ "RecordType": "Delivery", "MessageID": "m-1", "Recipient": "somebody@example.com" });
    let request = Request::builder()
        .method("POST")
        .uri("/api/notification/email/events/postmark")
        .header("authorization", good)
        .body(Body::from(event.to_string()))?;
    let log = CapturedLog::default();
    let listening = log.listen();
    let answered = send(&app, request).await?;
    drop(listening);
    assert_eq!(answered.status, StatusCode::SERVICE_UNAVAILABLE);
    let mut lines = log.lines();
    lines.retain(|line| line.contains("email event"));
    let [line] = lines.as_slice() else {
        return Err(format!("{lines:?}").into());
    };
    assert!(
        line.starts_with("ERROR Could not write 1 email event(s) of Postmark, which is asked to send them again (HTTP 503): "),
        "{line}"
    );
    assert!(!line.contains("somebody@example.com"), "{line}");
    Ok(())
}

#[tokio::test]
async fn resend_events_are_verified_with_their_svix_signature() -> TestResult {
    let key = b"resend-signing-key-bytes";
    let secrets = EmailEventSecrets {
        resend_webhook_secret: Some(format!("whsec_{}", STANDARD.encode(key))),
        ..EmailEventSecrets::default()
    };
    let body = r#"{"type":"email.delivered"}"#;
    let timestamp = Utc::now().timestamp().to_string();
    let mut mac = Hmac::<Sha256>::new_from_slice(key)?;
    mac.update(format!("msg_1.{timestamp}.{body}").as_bytes());
    let signature = format!("v1,{}", STANDARD.encode(mac.finalize().into_bytes()));

    let accepted = post_event(
        secrets.clone(),
        "resend",
        &[
            ("svix-id", "msg_1"),
            ("svix-timestamp", timestamp.as_str()),
            ("svix-signature", signature.as_str()),
        ],
        body,
    )
    .await?;
    assert_eq!(accepted.status, StatusCode::OK);
    assert_eq!(
        accepted.json()?,
        json!({ "accepted": true, "provider": "resend" })
    );

    let unsigned = post_event(secrets, "resend", &[], body).await?;
    assert_eq!(unsigned.status, StatusCode::UNAUTHORIZED);
    assert!(!unsigned.error()?.is_empty());
    Ok(())
}

const SNS_TOPIC: &str = "arn:aws:sns:us-east-1:123456789012:ses-events";
const SNS_CERT_URL: &str =
    "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-abc123.pem";

fn pem(label: &str, der: &[u8]) -> String {
    let b64 = STANDARD.encode(der);
    let lines: Vec<&str> = b64
        .as_bytes()
        .chunks(64)
        .filter_map(|chunk| std::str::from_utf8(chunk).ok())
        .collect();
    format!(
        "-----BEGIN {label}-----\n{}\n-----END {label}-----\n",
        lines.join("\n")
    )
}

/// An SNS notification signed (SignatureVersion 2) by `key_pair`.
fn signed_sns_notification(
    key_pair: &RsaKeyPair,
    cert_url: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let message = json!({
        "Type": "Notification",
        "MessageId": "msg-1",
        "TopicArn": SNS_TOPIC,
        "Message": r#"{"eventType":"Delivery"}"#,
        "Timestamp": "2026-12-12T00:00:00.000Z",
        "SignatureVersion": "2",
        "SigningCertURL": cert_url
    });
    let string_to_sign = format!(
        "Message\n{}\nMessageId\nmsg-1\nTimestamp\n2026-12-12T00:00:00.000Z\nTopicArn\n{SNS_TOPIC}\nType\nNotification\n",
        r#"{"eventType":"Delivery"}"#
    );
    signed_sns(key_pair, message, &string_to_sign)
}

/// `message` with the signature of `string_to_sign` by `key_pair`.
fn signed_sns(
    key_pair: &RsaKeyPair,
    mut message: Value,
    string_to_sign: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let mut signature = vec![0u8; key_pair.public_modulus_len()];
    key_pair.sign(
        &RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        string_to_sign.as_bytes(),
        &mut signature,
    )?;
    message["Signature"] = json!(STANDARD.encode(&signature));
    Ok(message)
}

#[tokio::test]
async fn amazon_ses_events_are_verified_against_the_cached_signing_certificate() -> TestResult {
    let private_key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let key_pair = RsaKeyPair::from_pkcs8(private_key.as_der()?.as_ref())?;
    let public_pem = pem("PUBLIC KEY", private_key.public_key().as_der()?.as_ref());
    let secrets = EmailEventSecrets {
        sns_allowed_topic_arns: vec![SNS_TOPIC.to_owned()],
        sns_cert_pem_by_url: HashMap::from([(SNS_CERT_URL.to_owned(), public_pem)]),
        ..EmailEventSecrets::default()
    };

    let notification = signed_sns_notification(&key_pair, SNS_CERT_URL)?;
    let accepted = post_event(
        secrets.clone(),
        "amazon-ses",
        &[],
        &notification.to_string(),
    )
    .await?;
    assert_eq!(accepted.status, StatusCode::OK);
    assert_eq!(
        accepted.json()?,
        json!({ "accepted": true, "provider": "amazon-ses" })
    );

    let other_cert = "https://sns.us-east-1.amazonaws.com/SimpleNotificationService-notcached.pem";
    let uncached = signed_sns_notification(&key_pair, other_cert)?;
    let refused = post_event(secrets.clone(), "amazon-ses", &[], &uncached.to_string()).await?;
    assert_eq!(refused.status, StatusCode::UNAUTHORIZED);
    assert_eq!(
        refused.error()?,
        "Failed reading SNS cert: certificate not cached"
    );
    Ok(())
}

/// Amazon SNS asks each address it is subscribed to, for the events of emails and for the reports
/// of SMS, to confirm the subscription, and asks again until it is answered 2xx: it is answered so
/// once Amazon confirmed it. The log says why it did not, without the address, which holds the
/// token that confirms (#18172).
#[tokio::test]
async fn a_subscription_that_amazon_did_not_confirm_is_asked_for_again() -> TestResult {
    let logs = Logs::capture();
    let private_key = PrivateDecryptingKey::generate(KeySize::Rsa2048)?;
    let key_pair = RsaKeyPair::from_pkcs8(private_key.as_der()?.as_ref())?;
    let public_pem = pem("PUBLIC KEY", private_key.public_key().as_der()?.as_ref());
    let query =
        format!("Action=ConfirmSubscription&TopicArn={SNS_TOPIC}&Token=token-that-confirms");
    let subscribe_url = format!("https://sns.us-east-1.amazonaws.com/?{query}");
    let message = json!({
        "Type": "SubscriptionConfirmation",
        "MessageId": "msg-2",
        "Token": "token-that-confirms",
        "TopicArn": SNS_TOPIC,
        "Message": "You have chosen to subscribe",
        "SubscribeURL": subscribe_url,
        "Timestamp": "2026-12-12T00:00:00.000Z",
        "SignatureVersion": "2",
        "SigningCertURL": SNS_CERT_URL
    });
    let string_to_sign = format!(
        "Message\nYou have chosen to subscribe\nMessageId\nmsg-2\nSubscribeURL\n{subscribe_url}\nTimestamp\n2026-12-12T00:00:00.000Z\nToken\ntoken-that-confirms\nTopicArn\n{SNS_TOPIC}\nType\nSubscriptionConfirmation\n"
    );
    let confirmation = signed_sns(&key_pair, message, &string_to_sign)?;

    let confirms = FakeProvider::start(StatusCode::OK, "{}").await?;
    let refuses = FakeProvider::start(StatusCode::INTERNAL_SERVER_ERROR, "{}").await?;
    // Nobody listens there once the listener is dropped.
    let nobody = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await?
        .local_addr()?;
    let not_now = StatusCode::SERVICE_UNAVAILABLE;
    for (amazon, answered, why) in [
        (confirms.base_url.clone(), StatusCode::OK, None),
        (
            refuses.base_url.clone(),
            not_now,
            Some("Amazon SNS answered HTTP 500."),
        ),
        (
            format!("http://{nobody}"),
            not_now,
            Some("Amazon SNS could not be reached: the connection was refused."),
        ),
    ] {
        let app = router(NotificationRouterState {
            email_event_secrets: EmailEventSecrets {
                sns_allowed_topic_arns: vec![SNS_TOPIC.to_owned()],
                sns_cert_pem_by_url: HashMap::from([(SNS_CERT_URL.to_owned(), public_pem.clone())]),
                ..EmailEventSecrets::default()
            },
            alt_callback_secrets: AltProviderCallbackSecrets {
                aws_webhook_verify_tokens: vec!["aws-tok-1".to_owned()],
                ..AltProviderCallbackSecrets::default()
            },
            aws_sns_base_url_override: Some(amazon),
            ..NotificationRouterState::default()
        });
        for path in [
            "/email/events/amazon-ses",
            "/sms/aws-status-callback/aws-tok-1",
        ] {
            let before = logs.lines().len();
            let reply = post_json(&app, path, &confirmation).await?;
            assert_eq!(reply.status, answered, "{path}: {}", reply.text());
            let logged = logs.lines().split_off(before);
            let said: Vec<&String> = logged
                .iter()
                .filter(|line| line.contains("could not be confirmed"))
                .collect();
            match why {
                None => assert!(said.is_empty(), "{path}: {said:?}"),
                Some(why) => {
                    assert_eq!(
                        reply.error()?,
                        "Amazon SNS could not be reached to confirm the subscription. It sends the confirmation again."
                    );
                    assert_eq!(said.len(), 1, "{path}: {logged:?}");
                    assert!(
                        said[0].starts_with("WARN ") && said[0].contains(why),
                        "{said:?}"
                    );
                }
            }
            for line in logged {
                assert!(!line.contains("token-that-confirms"), "{line}");
            }
        }
    }
    let asked: Vec<_> = confirms
        .requests()
        .into_iter()
        .map(|asked| asked.query)
        .collect();
    assert_eq!(asked, [Some(query.clone()), Some(query)]);
    Ok(())
}

#[tokio::test]
async fn amazon_ses_events_that_are_no_json_object_are_refused_as_unsigned() -> TestResult {
    let secrets = EmailEventSecrets {
        sns_allowed_topic_arns: vec![SNS_TOPIC.to_owned()],
        ..EmailEventSecrets::default()
    };
    for body in ["not json", "[1,2]", "\"Notification\""] {
        let reply = post_event(secrets.clone(), "amazon-ses", &[], body).await?;
        assert_eq!(reply.status, StatusCode::UNAUTHORIZED, "body {body}");
        assert_eq!(
            reply.error()?,
            "the message is not signed the way Amazon SNS signs one"
        );
    }
    Ok(())
}
