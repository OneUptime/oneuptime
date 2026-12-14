//! The master admin's email routes, where and as Node's `BroadcastEmail.ts` serves
//! them: behind `MasterAdminAuthorization`, a broadcast tried on one address, and the
//! broadcast to every user, which goes on in the background.

mod logs_support;
mod router_support;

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
use ou_notifications::notification_records::NotificationRecords;
use ou_notifications::router::admin_email::{
    send_to_every_user, BroadcastCounts, RequestSession, RequestSessions, UserEmails,
    ACCESS_TOKEN_REQUIRED_MESSAGE, BROADCAST_STARTED_MESSAGE, INVALID_ACCESS_TOKEN_MESSAGE,
    MASTER_ADMIN_ONLY_MESSAGE, USER_BLOCKED_MESSAGE,
};
use ou_notifications::router::NotificationRouterState;
use ou_wire::ExceptionCode;
use parking_lot::Mutex;
use router_support::{
    assert_unexplained, post_json, router, send, RecordingMailTransport, TestResult,
};
use serde_json::{json, Value};
use std::sync::Arc;
use std::time::Duration;

const PATHS: [&str; 3] = [
    "/broadcast-email",
    "/api/notification/broadcast-email",
    "/api/admin/email",
];

/// The server's settings send with SendGrid; nothing else is kept.
#[derive(Debug)]
struct SendGridSaved;

#[async_trait]
impl EmailStore for SendGridSaved {
    async fn saved_server_email_settings(&self) -> Result<Option<ServerEmailSettings>, DbError> {
        Ok(Some(ServerEmailSettings {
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
impl NotificationRecords for SendGridSaved {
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

/// Users whose addresses are read a page at a time; a page past `fail_from` fails.
#[derive(Debug, Default)]
struct Users {
    addresses: Vec<Option<String>>,
    fail_from: Option<u64>,
    pages: Mutex<Vec<(u64, u32)>>,
}

#[async_trait]
impl UserEmails for Users {
    async fn page(&self, skip: u64, limit: u32) -> Result<Vec<Option<String>>, DbError> {
        self.pages.lock().push((skip, limit));
        if self.fail_from.is_some_and(|from| skip >= from) {
            return Err(DbError::Database(
                "The users could not be read.".to_string(),
            ));
        }
        let start = usize::try_from(skip).unwrap_or(usize::MAX);
        Ok(self
            .addresses
            .iter()
            .skip(start)
            .take(limit as usize)
            .cloned()
            .collect())
    }
}

fn mail(transport: &Arc<RecordingMailTransport>) -> Arc<MailService> {
    Arc::new(MailService::new(
        Arc::new(SendGridSaved),
        Arc::new(Recording(Arc::clone(transport))),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    ))
}

fn master_admin(
    transport: &Arc<RecordingMailTransport>,
    users: Option<Arc<Users>>,
) -> NotificationRouterState {
    NotificationRouterState {
        mail_service: Some(mail(transport)),
        request_sessions: Some(Arc::new(Sessions(Ok(RequestSession::User {
            is_master_admin: true,
        })))),
        user_emails: users.map(|users| users as Arc<dyn UserEmails>),
        ..NotificationRouterState::default()
    }
}

fn users(count: usize) -> Arc<Users> {
    let mut addresses: Vec<Option<String>> = (0..count)
        .map(|n| Some(format!("user{n}@acme.test")))
        .collect();
    addresses.insert(3, None);
    Arc::new(Users {
        addresses,
        ..Users::default()
    })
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
    }
    assert!(transport.sent().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_broadcast_is_tried_on_one_address_as_nodes_is() -> TestResult {
    let transport = Arc::new(RecordingMailTransport::default());
    let app = router(master_admin(&transport, None));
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
    let mut unset = master_admin(&transport, None);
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

#[tokio::test]
async fn a_broadcast_to_every_user_starts_and_goes_on_in_the_background() -> TestResult {
    let transport = Arc::new(RecordingMailTransport::default());
    let everyone = users(150);
    let app = router(master_admin(&transport, Some(Arc::clone(&everyone))));
    let reply = post_json(
        &app,
        "/api/notification/broadcast-email/send-to-all-users",
        &json!({ "subject": "News", "message": "Hello **all**" }),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::OK);
    assert_eq!(
        reply.json()?,
        json!({ "message": BROADCAST_STARTED_MESSAGE })
    );
    // Every user with an address gets it, in a bounded wait.
    tokio::time::timeout(Duration::from_secs(30), async {
        while transport.sent().len() < 150 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await?;
    assert_eq!(everyone.pages.lock().clone(), vec![(0, 100), (100, 100)]);

    // A body Node refuses, or no way to read the users, starts nothing.
    let reply = post_json(
        &app,
        "/api/admin/email/send-to-all-users",
        &json!({ "subject": "s" }),
    )
    .await?;
    assert_eq!(reply.status, StatusCode::BAD_REQUEST);
    assert_eq!(reply.json()?["error"], "Message is required");
    let reply = post_json(
        &router(master_admin(&transport, None)),
        "/api/admin/email/send-to-all-users",
        &json!({ "subject": "s", "message": "m" }),
    )
    .await?;
    assert_unexplained(&reply)?;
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
    Ok(())
}

#[tokio::test]
async fn a_broadcast_counts_what_went_and_stops_where_the_users_cannot_be_read() -> TestResult {
    let logs = logs_support::Logs::capture();
    let transport = Arc::new(RecordingMailTransport::failing_for(&["user1@acme.test"]));
    let service = mail(&transport);
    let counts = send_to_every_user(&service, users(5).as_ref(), "News", "<p>Hi</p>").await;
    assert_eq!(
        counts,
        BroadcastCounts {
            total_users: 6,
            sent: 4,
            errors: 1,
        }
    );
    // Said as Node's broadcast says it once it is done.
    assert!(logs.lines().contains(
        &"INFO Broadcast email completed. Total users: 6, Sent: 4, Errors: 1".to_string()
    ));
    let failing = Users {
        addresses: (0..120).map(|n| Some(format!("u{n}@acme.test"))).collect(),
        fail_from: Some(100),
        ..Users::default()
    };
    let counts = send_to_every_user(&service, &failing, "News", "<p>Hi</p>").await;
    assert_eq!(counts.total_users, 100);
    let value: Value = json!(format!("{counts:?}"));
    assert!(value
        .as_str()
        .is_some_and(|text| text.contains("BroadcastCounts")));
    Ok(())
}
