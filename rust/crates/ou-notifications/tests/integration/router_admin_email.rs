//! The master admin's email routes, where and as Node's `BroadcastEmail.ts` serves
//! them: behind `MasterAdminAuthorization`, a broadcast tried on one address, and the
//! broadcast to every user, which is written down and sent by a job.
use crate::router_support::{
    assert_unexplained, get_with_headers, post_json, router, send, RecordingMailTransport,
    TestResult,
};
use async_trait::async_trait;
use axum::body::Body;
use axum::http::{HeaderMap, Request, StatusCode};
use ou_db_pg::{DbError, PgRow};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_log::EmailLogRow;
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, SendGridConfig, ServerEmailEnvironmentReading, ServerEmailSettings,
};
use ou_notifications::email_store::EmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::emails_to_all_users::EmailsToAllUsers;
use ou_notifications::notification_records::NotificationRecords;
use ou_notifications::router::admin_email::{
    RequestSession, RequestSessions, ACCESS_TOKEN_REQUIRED_MESSAGE, BROADCAST_STARTED_MESSAGE,
    INVALID_ACCESS_TOKEN_MESSAGE, MASTER_ADMIN_ONLY_MESSAGE, NO_EMAIL_TO_ALL_USERS_MESSAGE,
    USER_BLOCKED_MESSAGE,
};
use ou_notifications::router::NotificationRouterState;
use ou_wire::ExceptionCode;
use serde_json::json;
use std::sync::Arc;
use std::time::Duration;

const PATHS: [&str; 3] = [
    "/broadcast-email",
    "/api/notification/broadcast-email",
    "/api/admin/email",
];

/// Where the page reads how far the broadcasts to every user have come.
const SENT_TO_ALL_USERS: &str = "/api/admin/email/sent-to-all-users";

/// The server's settings send with SendGrid, unless none are saved; nothing else is kept.
#[derive(Debug)]
struct Settings {
    are_saved: bool,
}

#[async_trait]
impl EmailStore for Settings {
    async fn saved_server_email_settings(&self) -> Result<Option<ServerEmailSettings>, DbError> {
        Ok(self.are_saved.then(|| ServerEmailSettings {
            email_server_type: Some("Sendgrid".to_string()),
            sendgrid_api_key: Some(format!("sendgrid-{}", "made-up-for-a-test")),
            sendgrid_from_email: Some("noreply@oneuptime.test".to_string()),
            sendgrid_from_name: Some("OneUptime".to_string()),
            ..ServerEmailSettings::default()
        }))
    }

    async fn create_email_log(&self, _row: &EmailLogRow) -> Result<(), DbError> {
        Ok(())
    }

    async fn create_server_email_log(&self, _row: PgRow) -> Result<(), DbError> {
        Ok(())
    }
}

#[async_trait]
impl NotificationRecords for Settings {
    async fn is_project_blocked(&self, _project_id: &str) -> Result<bool, DbError> {
        Ok(false)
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
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Recording(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Recording(Arc::clone(&self.0)))
    }
}

/// Every request's session is the one it is told to be.
#[derive(Debug)]
struct Sessions(Result<RequestSession, (ExceptionCode, String)>);

#[async_trait]
impl RequestSessions for Sessions {
    async fn read(&self, _headers: &HeaderMap) -> Result<RequestSession, (ExceptionCode, String)> {
        self.0.clone()
    }
}

fn mail(transport: &Arc<RecordingMailTransport>) -> Arc<MailService> {
    mail_with(Settings { are_saved: true }, transport)
}

fn mail_with(settings: Settings, transport: &Arc<RecordingMailTransport>) -> Arc<MailService> {
    Arc::new(MailService::new(
        Arc::new(settings),
        Arc::new(Recording(Arc::clone(transport))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    ))
}

fn master_admin(transport: &Arc<RecordingMailTransport>) -> NotificationRouterState {
    NotificationRouterState {
        mail_service: Some(mail(transport)),
        request_sessions: Some(Arc::new(Sessions(Ok(RequestSession::User {
            is_master_admin: true,
        })))),
        ..NotificationRouterState::default()
    }
}

#[tokio::test]
async fn only_a_master_admin_is_let_through_as_node_lets_one() -> TestResult {
    let transport = Arc::new(RecordingMailTransport::default());
    let cases = [
        (
            None,
            StatusCode::UNAUTHORIZED,
            ACCESS_TOKEN_REQUIRED_MESSAGE,
        ),
        (
            Some(Ok(RequestSession::None)),
            StatusCode::UNAUTHORIZED,
            ACCESS_TOKEN_REQUIRED_MESSAGE,
        ),
        (
            Some(Ok(RequestSession::Invalid)),
            StatusCode::UNAUTHORIZED,
            INVALID_ACCESS_TOKEN_MESSAGE,
        ),
        (
            Some(Ok(RequestSession::Blocked)),
            StatusCode::UNAUTHORIZED,
            USER_BLOCKED_MESSAGE,
        ),
        (
            Some(Ok(RequestSession::User {
                is_master_admin: false,
            })),
            StatusCode::FORBIDDEN,
            MASTER_ADMIN_ONLY_MESSAGE,
        ),
        (
            Some(Err((
                ExceptionCode::TenantNotFoundException,
                "The session could not be read.".to_string(),
            ))),
            StatusCode::BAD_REQUEST,
            "The session could not be read.",
        ),
    ];
    for (session, status, message) in cases {
        let app = router(NotificationRouterState {
            mail_service: Some(mail(&transport)),
            request_sessions: session.map(|s| Arc::new(Sessions(s)) as Arc<dyn RequestSessions>),
            ..NotificationRouterState::default()
        });
        for prefix in PATHS {
            for route in ["send-test", "send-to-all-users"] {
                let reply = post_json(
                    &app,
                    &format!("{prefix}/{route}"),
                    &json!({ "subject": "s", "message": "m", "testEmail": "a@acme.test" }),
                )
                .await?;
                assert_eq!(
                    reply.status.as_u16() / 100,
                    status.as_u16() / 100,
                    "{prefix}/{route}"
                );
                assert_eq!(reply.json()?["message"], message, "{prefix}/{route}");
            }
        }
        let reply = get_with_headers(&app, SENT_TO_ALL_USERS, &[]).await?;
        assert_eq!(reply.status.as_u16() / 100, status.as_u16() / 100);
        assert_eq!(reply.json()?["message"], message);
    }
    assert!(transport.sent().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_broadcast_is_tried_on_one_address_as_nodes_is() -> TestResult {
    let transport = Arc::new(RecordingMailTransport::default());
    let app = router(master_admin(&transport));
    let reply = post_json(
        &app,
        "/api/admin/email/send-test",
        &json!({
            "subject": "Maintenance {{tonight}}",
            "message": "We are **upgrading** the database.",
            "testEmail": " Admin@Acme.test ",
        }),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(reply.json()?, json!({}));
    let sent = transport.sent();
    let email = sent.first().ok_or("no email was sent")?;
    assert_eq!(email.to, "admin@acme.test");
    // Its subject is literal: no variable in it is filled in.
    assert_eq!(email.subject, "Maintenance {{tonight}}");
    assert!(
        email.html.contains("<strong>upgrading</strong>"),
        "{}",
        email.html
    );

    for (body, message) in [
        (
            json!({ "message": "m", "testEmail": "a@acme.test" }),
            "Subject is required",
        ),
        (
            json!({ "subject": "s", "testEmail": "a@acme.test" }),
            "Message is required",
        ),
        (
            json!({ "subject": "s", "message": "m", "testEmail": "" }),
            "Test email address is required",
        ),
        (
            json!({ "subject": "s", "message": "m", "testEmail": "nobody" }),
            "Email nobody is not in valid format.",
        ),
    ] {
        let reply = post_json(&app, "/broadcast-email/send-test", &body).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST);
        assert_eq!(reply.json()?["error"], message);
    }
    let reply = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/broadcast-email/send-test")
            .header("content-type", "application/json")
            .body(Body::from("{not json"))?,
    )
    .await?;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);

    // Without a mail service, nothing is sent.
    let mut unset = master_admin(&transport);
    unset.mail_service = None;
    let reply = post_json(
        &router(unset),
        "/broadcast-email/send-test",
        &json!({ "subject": "s", "message": "m", "testEmail": "a@acme.test" }),
    )
    .await?;
    assert_unexplained(&reply)?;
    Ok(())
}

/// The answer comes once the broadcast is written down with everybody it goes to, and the page
/// reads how far it has come. Nothing is written down when it could not be sent.
#[tokio::test]
async fn a_broadcast_to_every_user_is_written_down_before_the_answer() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug")
           SELECT gen_random_uuid(), 1, 'user' || n || '@example.com', 'user' || n
           FROM generate_series(1, 3) n"#,
    )
    .execute(&pool)
    .await?;
    let transport = Arc::new(RecordingMailTransport::default());
    let state = || NotificationRouterState {
        emails_to_all_users: Some(EmailsToAllUsers::new(pool.clone())),
        ..master_admin(&transport)
    };
    let app = router(state());
    let not_set_up = router(NotificationRouterState {
        mail_service: Some(mail_with(Settings { are_saved: false }, &transport)),
        ..state()
    });
    let news = json!({ "subject": "News", "message": "Hello **all**" });
    for (app, body, refusal) in [
        (&app, json!({ "message": "m" }), "Subject is required"),
        (&app, json!({ "subject": "s" }), "Message is required"),
        (&not_set_up, news.clone(), NO_EMAIL_TO_ALL_USERS_MESSAGE),
    ] {
        let reply = post_json(app, "/api/admin/email/send-to-all-users", &body).await?;
        assert_eq!(reply.status, StatusCode::BAD_REQUEST, "{refusal}");
        assert_eq!(reply.json()?["error"], refusal);
    }
    let reply = send(
        &app,
        Request::builder()
            .method("POST")
            .uri("/api/admin/email/send-to-all-users")
            .header("content-type", "application/json")
            .body(Body::from("{not json"))?,
    )
    .await?;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    let reply = get_with_headers(&app, SENT_TO_ALL_USERS, &[]).await?;
    assert_eq!(reply.json()?, json!({ "emails": [] }));

    let path = "/api/notification/broadcast-email/send-to-all-users";
    let reply = post_json(&app, path, &news).await?;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.json()?,
        json!({ "message": BROADCAST_STARTED_MESSAGE })
    );
    assert!(transport.sent().is_empty(), "a job sends it");
    let reply = get_with_headers(&app, SENT_TO_ALL_USERS, &[]).await?;
    let mut read = reply.json()?;
    let email = read["emails"][0].as_object_mut().ok_or("no email")?;
    assert!(email.remove("id").is_some_and(|id| id.is_string()));
    assert!(email.remove("askedAt").is_some_and(|at| at.is_string()));
    assert_eq!(
        read,
        json!({ "emails": [{
            "subject": "News", "askedBy": null, "sent": 0, "waiting": 3, "failed": 0,
            "waitsBecause": null, "waitsUntil": null, "leftOut": [],
        }] })
    );

    // Without a place to write it down, nobody is told that it is on its way.
    let nowhere = router(master_admin(&transport));
    assert_unexplained(&post_json(&nowhere, path, &news).await?)?;
    Ok(())
}
