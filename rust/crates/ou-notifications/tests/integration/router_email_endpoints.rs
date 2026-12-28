//! The notification router's email endpoints: sending, the SMTP test, broadcasts
//! and the subscriber preview.
use crate::router_support::{
    assert_unexplained, post_json, post_json_with_headers, router, send, RecordingMailTransport,
    TestAuthFixture, TestResult,
};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, StatusCode};
use ou_db_pg::{DbError, PgRow};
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
use ou_notifications::router::NotificationRouterState;
use ou_runtime::testing::PrintedLog;
use ou_runtime::{build_runtime_router, RuntimeState};
use serde_json::{json, Value};
use std::sync::Arc;

fn state_with_mail(transport: &Arc<RecordingMailTransport>) -> NotificationRouterState {
    NotificationRouterState {
        mail_transport: Some(Arc::clone(transport) as _),
        ..NotificationRouterState::default()
    }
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
