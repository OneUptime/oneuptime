//! An email sent as Node's `MailService.send` sends it: through the project's mail
//! server or the server's own settings, once more without its images when they are
//! refused, and kept in the Email Log, the server's own log and the page's timeline as
//! Node keeps it - its failures too.
use crate::logs_support::Logs;
use async_trait::async_trait;
use ou_db_pg::{DbError, PgRow};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_log::{
    sent_without_images_status_message, EmailAbout, EmailLogRow, MailStatus,
    EMAIL_SENT_STATUS_MESSAGE, EMAIL_UNEXPECTED_SOCKET_CLOSE_MESSAGE,
    EMAIL_UNKNOWN_FAILURE_MESSAGE,
};
use ou_notifications::email_service::{
    EmailSendError, EmailSendOptions, MailService, MailTransports, OutgoingEmail,
    EMAIL_SERVER_NOT_FOUND_MESSAGE,
};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, MailTransportType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings, SERVER_EMAIL_NOT_SET_UP_MESSAGE,
};
use ou_notifications::email_store::EmailStore;
use ou_notifications::email_templates::{EmailEnvelope, EmailRenderSettings};
use ou_notifications::notification_records::NotificationRecords;
use ou_wire::ExceptionCode;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const SMTP_CONFIG: &str = "22222222-2222-4222-8222-222222222222";
const TIMELINE: &str = "33333333-3333-4333-8333-333333333333";
const ADMIN: &str = "https://oneuptime.test/admin";

/// A one-pixel PNG an email shows inline.
const PIXEL: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

/// A secret built at run time, so that no scanner reads it as a real one.
fn made_up_secret(name: &str) -> String {
    format!("{name}-{}", "made-up-for-a-test")
}

/// Node's tables, kept in memory.
#[derive(Debug, Default)]
struct FakeStore {
    saved: Mutex<Option<ServerEmailSettings>>,
    reads: AtomicUsize,
    email_logs: Mutex<Vec<EmailLogRow>>,
    server_logs: Mutex<Vec<PgRow>>,
    results: Mutex<Vec<(String, bool, String)>>,
    blocked: Mutex<HashMap<String, bool>>,
    block_reads: AtomicUsize,
    fail_email_log: AtomicBool,
    fail_result: AtomicBool,
    fail_settings: AtomicBool,
    fail_server_log: AtomicBool,
    server_log_error: Mutex<Option<String>>,
}

fn broken(what: &str) -> DbError {
    DbError::Database(format!("{what} could not be written."))
}

#[async_trait]
impl EmailStore for FakeStore {
    async fn saved_server_email_settings(&self) -> Result<Option<ServerEmailSettings>, DbError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.fail_settings.load(Ordering::SeqCst) {
            return Err(DbError::Database("connection reset by peer".to_owned()));
        }
        Ok(self.saved.lock().clone())
    }

    async fn create_email_log(&self, row: &EmailLogRow) -> Result<(), DbError> {
        self.email_logs.lock().push(row.clone());
        if self.fail_email_log.load(Ordering::SeqCst) {
            return Err(broken("The Email Log"));
        }
        Ok(())
    }

    async fn create_server_email_log(&self, row: PgRow) -> Result<(), DbError> {
        self.server_logs.lock().push(row);
        if let Some(message) = self.server_log_error.lock().clone() {
            return Err(DbError::Database(message));
        }
        if self.fail_server_log.load(Ordering::SeqCst) {
            return Err(broken("The server's email log"));
        }
        Ok(())
    }
}

#[async_trait]
impl NotificationRecords for FakeStore {
    async fn is_project_blocked(&self, project_id: &str) -> Result<bool, DbError> {
        self.block_reads.fetch_add(1, Ordering::SeqCst);
        Ok(self
            .blocked
            .lock()
            .get(project_id)
            .copied()
            .unwrap_or(false))
    }

    async fn record_send_result(
        &self,
        timeline: &str,
        is_sent: bool,
        status_message: &str,
    ) -> Result<bool, DbError> {
        self.results
            .lock()
            .push((timeline.to_string(), is_sent, status_message.to_string()));
        if self.fail_result.load(Ordering::SeqCst) {
            return Err(broken("The timeline"));
        }
        Ok(true)
    }
}

type Sent = Arc<Mutex<Vec<(&'static str, EmailMessage)>>>;
type Answers = Arc<Mutex<VecDeque<Result<Option<String>, EmailError>>>>;

/// A mail service that keeps what it is sent and answers as it is told.
#[derive(Debug)]
struct RecordingTransport {
    name: &'static str,
    sent: Sent,
    answers: Answers,
}

#[async_trait]
impl MailTransport for RecordingTransport {
    fn provider_name(&self) -> &'static str {
        self.name
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        self.sent.lock().push((self.name, message.clone()));
        self.answers
            .lock()
            .pop_front()
            .unwrap_or(Ok(Some("message-1".to_string())))
    }
}

/// The mail services, each a [`RecordingTransport`].
#[derive(Debug, Default)]
struct FakeTransports {
    sent: Sent,
    answers: Answers,
    servers: Mutex<Vec<EmailServer>>,
    sendgrid: Mutex<Vec<SendGridConfig>>,
    refusal: Mutex<Option<String>>,
}

impl FakeTransports {
    fn recording(&self, name: &'static str) -> Box<dyn MailTransport> {
        Box::new(RecordingTransport {
            name,
            sent: Arc::clone(&self.sent),
            answers: Arc::clone(&self.answers),
        })
    }

    fn answer(&self, answer: Result<Option<String>, EmailError>) {
        self.answers.lock().push_back(answer);
    }
}

#[async_trait]
impl MailTransports for FakeTransports {
    async fn transport(
        &self,
        server: &EmailServer,
        _timeout: Option<std::time::Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        self.servers.lock().push(server.clone());
        if let Some(refusal) = self.refusal.lock().clone() {
            return Err(EmailSendError::BadData(refusal));
        }
        Ok(self.recording(server.transport_type.as_str()))
    }

    fn server_sendgrid(&self, config: &SendGridConfig) -> Box<dyn MailTransport> {
        self.sendgrid.lock().push(config.clone());
        self.recording("server-sendgrid")
    }
}

struct Harness {
    store: Arc<FakeStore>,
    transports: Arc<FakeTransports>,
    service: MailService,
}

fn harness(environment: ServerEmailEnvironmentReading) -> Harness {
    let store = Arc::new(FakeStore::default());
    let transports = Arc::new(FakeTransports::default());
    let service = MailService::new(
        store.clone(),
        transports.clone(),
        environment,
        EmailRenderSettings {
            year: Some("2026".to_string()),
            ..EmailRenderSettings::default()
        },
        ADMIN.to_string(),
    );
    Harness {
        store,
        transports,
        service,
    }
}

fn email(body: &str) -> OutgoingEmail {
    let mut vars = Map::new();
    vars.insert("name".to_string(), json!("Jane"));
    vars.insert(
        "incidentViewLink".to_string(),
        json!("https://oneuptime.test/incidents/7"),
    );
    OutgoingEmail {
        to_email: "jane@acme.test".to_string(),
        envelope: EmailEnvelope {
            subject: "Hello {{name}}".to_string(),
            body: Some(body.to_string()),
            vars,
            ..EmailEnvelope::default()
        },
        project_log_subject: None,
        cc_emails: vec!["ops@acme.test".to_string()],
        reply_to_email: Some("help@acme.test".to_string()),
        attachments: Vec::new(),
    }
}

fn project_server(transport_type: MailTransportType) -> EmailServer {
    EmailServer {
        id: Some(SMTP_CONFIG.to_string()),
        transport_type,
        api_key: Some(made_up_secret("postmark")),
        from_email: "alerts@acme.test".to_string(),
        from_name: "Acme Alerts".to_string(),
        ..EmailServer::default()
    }
}

fn for_project(server: Option<EmailServer>) -> EmailSendOptions {
    EmailSendOptions {
        project_id: Some(PROJECT.to_string()),
        email_server: server,
        timeout: None,
        about: EmailAbout {
            incident_id: Some("44444444-4444-4444-8444-444444444444".to_string()),
            user_on_call_log_timeline_id: Some(TIMELINE.to_string()),
            ..EmailAbout::default()
        },
    }
}

fn sendgrid_settings() -> ServerEmailSettings {
    ServerEmailSettings {
        email_server_type: Some("Sendgrid".to_string()),
        sendgrid_api_key: Some(made_up_secret("sendgrid")),
        sendgrid_from_email: Some("noreply@oneuptime.test".to_string()),
        sendgrid_from_name: Some("OneUptime".to_string()),
        ..ServerEmailSettings::default()
    }
}

fn mail_failure(message: &str, refused_inline_images: bool) -> EmailError {
    EmailError::Provider {
        provider: "Postmark".to_string(),
        status_code: Some(422),
        message: message.to_string(),
        is_retryable: false,
        retry_after_secs: None,
        refused_inline_images,
    }
}

fn server_log_status(row: &PgRow) -> (String, String) {
    let text = |name: &str| {
        row.get(name)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    (text("status"), text("statusMessage"))
}

#[tokio::test]
async fn a_project_email_goes_through_its_server_and_is_kept_as_nodes() -> TestResult {
    let h = harness(ServerEmailEnvironmentReading::default());
    let server = project_server(MailTransportType::Postmark);
    h.service
        .send(
            &email("<p>Hi {{name}}</p>"),
            &for_project(Some(server.clone())),
        )
        .await?;

    let sent = h.transports.sent.lock().clone();
    assert_eq!(sent.len(), 1);
    let (provider, message) = &sent[0];
    assert_eq!(*provider, "Postmark");
    assert_eq!(message.subject, "Hello Jane");
    assert!(message.html.contains("Hi Jane"), "{}", message.html);
    assert_eq!(message.from_email, "alerts@acme.test");
    assert_eq!(message.from_name.as_deref(), Some("Acme Alerts"));
    assert_eq!(message.cc, vec!["ops@acme.test".to_string()]);
    assert_eq!(message.reply_to.as_deref(), Some("help@acme.test"));
    assert!(message
        .text
        .as_deref()
        .is_some_and(|text| text.contains("Hi Jane")));
    assert_eq!(h.transports.servers.lock().clone(), vec![server]);
    // The project's own settings read the server's all the same, as Node does.
    assert_eq!(h.store.reads.load(Ordering::SeqCst), 1);

    let logs = h.store.email_logs.lock().clone();
    assert_eq!(logs.len(), 1);
    let log = &logs[0];
    assert_eq!(log.status, MailStatus::Success);
    assert_eq!(log.status_message, EMAIL_SENT_STATUS_MESSAGE);
    assert_eq!(log.from_email.as_deref(), Some("alerts@acme.test"));
    assert_eq!(log.subject, "Hello {{name}}");
    assert_eq!(
        log.about.project_smtp_config_id.as_deref(),
        Some(SMTP_CONFIG)
    );
    // A project's mail service's id does not name the email (#12950).
    assert_eq!(log.provider_message_id, None);
    assert_eq!(
        h.store.results.lock().clone(),
        vec![(
            TIMELINE.to_string(),
            true,
            EMAIL_SENT_STATUS_MESSAGE.to_string()
        )]
    );
    // The server's own log keeps only what its own settings send.
    assert!(h.store.server_logs.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn the_servers_sendgrid_sends_and_names_the_email_by_its_id() -> TestResult {
    let h = harness(ServerEmailEnvironmentReading::default());
    *h.store.saved.lock() = Some(sendgrid_settings());
    h.service
        .send(&email("<p>Hi</p>"), &for_project(None))
        .await?;
    let sent = h.transports.sent.lock().clone();
    assert_eq!(sent[0].0, "server-sendgrid");
    assert_eq!(sent[0].1.from_email, "noreply@oneuptime.test");
    assert_eq!(h.transports.sendgrid.lock().len(), 1);
    let logs = h.store.email_logs.lock().clone();
    assert_eq!(logs[0].provider_message_id.as_deref(), Some("message-1"));
    assert_eq!(
        logs[0].from_email.as_deref(),
        Some("noreply@oneuptime.test")
    );
    // Sent for a project, it is the project's log that keeps it.
    assert!(h.store.server_logs.lock().is_empty());

    // Sent for no project, the server's own log keeps it, and no Email Log does.
    let h = harness(ServerEmailEnvironmentReading::default());
    *h.store.saved.lock() = Some(sendgrid_settings());
    h.service
        .send(&email("<p>Hi</p>"), &EmailSendOptions::default())
        .await?;
    assert!(h.store.email_logs.lock().is_empty());
    let server_logs = h.store.server_logs.lock().clone();
    assert_eq!(server_logs.len(), 1);
    assert_eq!(
        server_log_status(&server_logs[0]),
        ("Success".to_string(), EMAIL_SENT_STATUS_MESSAGE.to_string())
    );
    Ok(())
}

#[tokio::test]
async fn the_servers_settings_that_cannot_send_are_refused_in_nodes_words() -> TestResult {
    let refused = |error: &EmailSendError| error.to_string();
    // SendGrid with a field left blank.
    let h = harness(ServerEmailEnvironmentReading::default());
    *h.store.saved.lock() = Some(ServerEmailSettings {
        sendgrid_from_name: Some(String::new()),
        ..sendgrid_settings()
    });
    let error = h
        .service
        .send(&email("<p>Hi</p>"), &for_project(None))
        .await
        .err()
        .ok_or("sent")?;
    assert_eq!(refused(&error), SERVER_EMAIL_NOT_SET_UP_MESSAGE);
    assert_eq!(
        error.exception_code(),
        Some(ExceptionCode::BadDataException)
    );
    let logs = h.store.email_logs.lock().clone();
    assert_eq!(logs[0].status, MailStatus::Error);
    assert_eq!(logs[0].status_message, SERVER_EMAIL_NOT_SET_UP_MESSAGE);
    assert_eq!(
        h.store.results.lock().clone(),
        vec![(
            TIMELINE.to_string(),
            false,
            SERVER_EMAIL_NOT_SET_UP_MESSAGE.to_string()
        )]
    );
    // A failure the server's settings had is kept in its log even for a project.
    let server_logs = h.store.server_logs.lock().clone();
    assert_eq!(
        server_log_status(&server_logs[0]),
        (
            "Error".to_string(),
            SERVER_EMAIL_NOT_SET_UP_MESSAGE.to_string()
        )
    );

    // Nothing saved, or Custom SMTP with nothing filled in.
    for saved in [
        None,
        Some(ServerEmailSettings {
            email_server_type: Some("Custom SMTP".to_string()),
            ..ServerEmailSettings::default()
        }),
    ] {
        let h = harness(ServerEmailEnvironmentReading::default());
        *h.store.saved.lock() = saved;
        let error = h
            .service
            .send(&email("<p>Hi</p>"), &EmailSendOptions::default())
            .await
            .err()
            .ok_or("sent")?;
        assert_eq!(refused(&error), SERVER_EMAIL_NOT_SET_UP_MESSAGE);
    }

    // A provider of its own with its key left blank.
    let h = harness(ServerEmailEnvironmentReading::default());
    *h.store.saved.lock() = Some(ServerEmailSettings {
        email_server_type: Some("Postmark".to_string()),
        ..ServerEmailSettings::default()
    });
    let error = h
        .service
        .send(&email("<p>Hi</p>"), &EmailSendOptions::default())
        .await
        .err()
        .ok_or("sent")?;
    assert_eq!(refused(&error), SERVER_EMAIL_NOT_SET_UP_MESSAGE);

    // A saved type that is none of Node's sends with nothing.
    let h = harness(ServerEmailEnvironmentReading::default());
    *h.store.saved.lock() = Some(ServerEmailSettings {
        email_server_type: Some("Carrier Pigeon".to_string()),
        ..ServerEmailSettings::default()
    });
    let error = h
        .service
        .send(&email("<p>Hi</p>"), &EmailSendOptions::default())
        .await
        .err()
        .ok_or("sent")?;
    assert_eq!(refused(&error), EMAIL_SERVER_NOT_FOUND_MESSAGE);
    Ok(())
}

#[tokio::test]
async fn a_provider_the_server_sends_with_gets_only_its_own_settings() -> TestResult {
    let h = harness(ServerEmailEnvironmentReading::default());
    *h.store.saved.lock() = Some(ServerEmailSettings {
        email_server_type: Some("Postmark".to_string()),
        postmark_server_token: Some(made_up_secret("postmark")),
        postmark_from_email: Some("noreply@oneuptime.test".to_string()),
        postmark_from_name: Some("OneUptime".to_string()),
        ..ServerEmailSettings::default()
    });
    h.service
        .send(&email("<p>Hi</p>"), &EmailSendOptions::default())
        .await?;
    let servers = h.transports.servers.lock().clone();
    assert_eq!(servers.len(), 1);
    assert_eq!(servers[0].transport_type, MailTransportType::Postmark);
    assert_eq!(servers[0].id, None);
    assert_eq!(servers[0].from_email, "noreply@oneuptime.test");
    Ok(())
}

#[tokio::test]
async fn settings_the_environment_sets_are_read_without_the_saved_row() -> TestResult {
    let h = harness(ServerEmailEnvironmentReading {
        is_set: true,
        server_type: Some(EmailServerType::Sendgrid),
        settings: Some(sendgrid_settings()),
        ..ServerEmailEnvironmentReading::default()
    });
    h.service
        .send(&email("<p>Hi</p>"), &EmailSendOptions::default())
        .await?;
    assert_eq!(h.store.reads.load(Ordering::SeqCst), 0);
    assert_eq!(h.transports.sent.lock()[0].0, "server-sendgrid");
    Ok(())
}

#[tokio::test]
async fn an_email_whose_images_are_refused_goes_again_without_them() -> TestResult {
    let logs = Logs::capture();
    let h = harness(ServerEmailEnvironmentReading::default());
    h.transports.answer(Err(mail_failure(
        "Postmark refused the email's attachments.",
        true,
    )));
    h.transports.answer(Ok(Some("message-2".to_string())));
    let body = format!("<p>Hi</p><img src=\"data:image/png;base64,{PIXEL}\" alt=\"chart\">");
    h.service
        .send(
            &email(&body),
            &for_project(Some(project_server(MailTransportType::Postmark))),
        )
        .await?;
    let sent = h.transports.sent.lock().clone();
    assert_eq!(sent.len(), 2);
    assert!(!sent[0].1.inline_images.is_empty());
    assert!(sent[1].1.inline_images.is_empty());
    assert!(!sent[1].1.html.contains("data:image"), "{}", sent[1].1.html);
    assert!(logs.lines().contains(
        &"ERROR The mail service refused an email for its inline images, so it is sent again without them: Postmark refused the email's attachments.".to_string()
    ));
    let status = sent_without_images_status_message("Postmark refused the email's attachments.");
    assert_eq!(h.store.email_logs.lock()[0].status_message, status);
    assert_eq!(h.store.results.lock()[0].2, status);

    // A refusal of images an email did not carry is a failure like any other.
    let h = harness(ServerEmailEnvironmentReading::default());
    h.transports
        .answer(Err(mail_failure("Postmark refused it.", true)));
    let error = h
        .service
        .send(
            &email("<p>Hi</p>"),
            &for_project(Some(project_server(MailTransportType::Postmark))),
        )
        .await
        .err()
        .ok_or("sent")?;
    assert_eq!(error.to_string(), "Postmark refused it.");
    assert_eq!(h.transports.sent.lock().len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_failure_is_kept_in_nodes_words_and_thrown_again() -> TestResult {
    let cases = [
        (
            EmailError::Smtp {
                response_code: None,
                response: String::new(),
                message: "Unexpected socket close".to_string(),
                refused_inline_images: false,
            },
            EMAIL_UNEXPECTED_SOCKET_CLOSE_MESSAGE.to_string(),
            None,
        ),
        (
            EmailError::Transport(String::new()),
            EMAIL_UNKNOWN_FAILURE_MESSAGE.to_string(),
            None,
        ),
        (
            EmailError::OAuth("The token server refused the client.".to_string()),
            "The token server refused the client.".to_string(),
            Some(ExceptionCode::BadDataException),
        ),
        (
            EmailError::Validation("x".repeat(600)),
            "x".repeat(500),
            Some(ExceptionCode::BadDataException),
        ),
        (
            EmailError::Template("A template failed.".to_string()),
            "A template failed.".to_string(),
            None,
        ),
    ];
    for (failure, status, code) in cases {
        let is_told = !failure.another_try().is_due();
        let h = harness(ServerEmailEnvironmentReading::default());
        h.transports.answer(Err(failure));
        let error = h
            .service
            .send(
                &email("<p>Hi</p>"),
                &for_project(Some(project_server(MailTransportType::Smtp))),
            )
            .await
            .err()
            .ok_or("sent")?;
        assert_eq!(error.exception_code(), code, "{error}");
        let logs = h.store.email_logs.lock().clone();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].status, MailStatus::Error);
        assert!(logs[0]
            .status_message
            .starts_with(&status[..status.len().min(490)]));
        // The page is told of a refusal, and not of what may go out another time.
        let results = h.store.results.lock().clone();
        assert_eq!(
            results.first().map(|result| result.1),
            is_told.then_some(false)
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_mail_server_its_settings_refuse_is_kept_as_not_sent() -> TestResult {
    let h = harness(ServerEmailEnvironmentReading::default());
    *h.transports.refusal.lock() =
        Some("SMTP server host 127.0.0.1 is not allowed: loopback address.".to_string());
    let error = h
        .service
        .send(
            &email("<p>Hi</p>"),
            &for_project(Some(project_server(MailTransportType::Smtp))),
        )
        .await
        .err()
        .ok_or("sent")?;
    assert_eq!(
        error.to_string(),
        "SMTP server host 127.0.0.1 is not allowed: loopback address."
    );
    assert!(h.transports.sent.lock().is_empty());
    assert_eq!(h.store.email_logs.lock()[0].status, MailStatus::Error);
    Ok(())
}

#[tokio::test]
async fn an_email_the_mail_service_took_is_sent_whatever_can_be_written_of_it() -> TestResult {
    for (log_fails, result_fails) in [(true, false), (false, true), (true, true)] {
        let h = harness(ServerEmailEnvironmentReading::default());
        h.store.fail_email_log.store(log_fails, Ordering::SeqCst);
        h.store.fail_result.store(result_fails, Ordering::SeqCst);
        h.service
            .send(
                &email("<p>Hi</p>"),
                &for_project(Some(project_server(MailTransportType::Postmark))),
            )
            .await?;
        assert_eq!(h.transports.sent.lock().len(), 1);
        let logs = h.store.email_logs.lock().clone();
        assert_eq!(logs.len(), 1);
        assert_eq!(logs[0].status, MailStatus::Success);
        let results = h.store.results.lock().clone();
        assert_eq!(results.len(), 1);
        assert!(results[0].1, "{results:?}");
    }

    // One that was refused says why, whatever can be written of that.
    let h = harness(ServerEmailEnvironmentReading::default());
    h.store.fail_result.store(true, Ordering::SeqCst);
    h.store.fail_email_log.store(true, Ordering::SeqCst);
    h.transports.answer(Err(mail_failure("Refused.", false)));
    let error = h
        .service
        .send(
            &email("<p>Hi</p>"),
            &for_project(Some(project_server(MailTransportType::Postmark))),
        )
        .await
        .err()
        .ok_or("sent")?;
    assert_eq!(error.to_string(), "Refused.");
    assert_eq!(h.store.results.lock().len(), 1);
    assert_eq!(h.store.email_logs.lock().len(), 1);

    // The server's own log never fails a send.
    let h = harness(ServerEmailEnvironmentReading::default());
    *h.store.saved.lock() = Some(sendgrid_settings());
    h.store.fail_server_log.store(true, Ordering::SeqCst);
    h.service
        .send(&email("<p>Hi</p>"), &EmailSendOptions::default())
        .await?;
    assert_eq!(h.store.server_logs.lock().len(), 1);
    Ok(())
}

/// A page's email that may go out another time says nothing on the page: who sent it tries it
/// again, and until then the page reads that. One that is refused for good is written there.
#[tokio::test]
async fn a_pages_email_is_an_error_only_when_no_other_try_can_help() -> TestResult {
    let refused = |code: u16| EmailError::Smtp {
        response_code: Some(code),
        response: String::new(),
        message: format!("The mail server answered {code}."),
        refused_inline_images: false,
    };
    for (failure, is_told) in [
        (refused(451), false),
        (
            EmailError::Transport("SMTP connect: refused".to_string()),
            false,
        ),
        (
            EmailError::Unanswered("SMTP read error: timed out".to_string()),
            false,
        ),
        (refused(550), true),
        (EmailError::OAuth("invalid_client".to_string()), true),
    ] {
        let h = harness(ServerEmailEnvironmentReading::default());
        let words = failure.to_string();
        h.transports.answer(Err(failure));
        let sent = h
            .service
            .send(
                &email("<p>Hi</p>"),
                &for_project(Some(project_server(MailTransportType::Smtp))),
            )
            .await;
        assert!(sent.is_err(), "{words}");
        assert_eq!(
            h.store.results.lock().len(),
            usize::from(is_told),
            "{words}"
        );
        // The project's Email Log keeps each try.
        assert_eq!(h.store.email_logs.lock()[0].status, MailStatus::Error);
    }

    // The server's settings could not be read: nothing was handed to anybody.
    let h = harness(ServerEmailEnvironmentReading::default());
    h.store.fail_settings.store(true, Ordering::SeqCst);
    let sent = h
        .service
        .send(&email("<p>Hi</p>"), &for_project(None))
        .await;
    let error = sent.err().ok_or("sent")?;
    assert!(error.another_try().is_due(), "{error}");
    assert!(h.store.results.lock().is_empty());
    Ok(())
}

#[tokio::test]
async fn an_address_or_template_that_cannot_be_sent_is_refused() -> TestResult {
    let h = harness(ServerEmailEnvironmentReading::default());
    let mut bad = email("<p>Hi</p>");
    bad.to_email = "not an address".to_string();
    let error = h
        .service
        .send(&bad, &for_project(None))
        .await
        .err()
        .ok_or("sent")?;
    assert_eq!(
        error.to_string(),
        "Email not an address is not in valid format."
    );
    assert!(h.store.email_logs.lock().is_empty());

    let mut unknown = email("<p>Hi</p>");
    unknown.envelope.template_type = Some("Nope.hbs".to_string());
    let error = h
        .service
        .send(
            &unknown,
            &for_project(Some(project_server(MailTransportType::Postmark))),
        )
        .await
        .err()
        .ok_or("sent")?;
    assert_eq!(error.exception_code(), None);
    assert_eq!(
        error.to_string(),
        "ENOENT: no such file or directory, open 'FeatureSet/Notification/Templates/Nope.hbs'"
    );
    assert_eq!(
        h.store.email_logs.lock()[0].status_message,
        error.to_string()
    );
    assert_eq!(
        EmailSendError::Store(DbError::NotFound("gone".to_string())).exception_code(),
        Some(ExceptionCode::NotFoundException)
    );
    Ok(())
}

/// Whether `html` was cut to fit (`EmailSize.attachWithinLimit`), and its note then
/// linked to the record (`linkTruncatedTextNotes`), which may take it past the limit.
fn is_cut_to_fit_and_linked(html: &str) -> bool {
    let linked = ou_markdown::EmailSize::link_truncated_text_notes(
        ou_markdown::EMAIL_TRUNCATED_TEXT_NOTE_HTML,
        Some("https://oneuptime.test/incidents/7"),
    );
    html.contains(&linked)
        && html
            .replace(&linked, ou_markdown::EMAIL_TRUNCATED_TEXT_NOTE_HTML)
            .len()
            <= ou_markdown::MAX_EMAIL_BYTES
}

#[tokio::test]
async fn an_email_too_big_to_send_is_cut_and_links_to_its_record() -> TestResult {
    let logs = Logs::capture();
    let h = harness(ServerEmailEnvironmentReading::default());
    let body = format!(
        "<p>{}</p>",
        "word ".repeat(ou_markdown::MAX_EMAIL_BYTES / 4)
    );
    h.service
        .send(
            &email(&body),
            &for_project(Some(project_server(MailTransportType::Postmark))),
        )
        .await?;
    let sent = h.transports.sent.lock().clone();
    assert!(is_cut_to_fit_and_linked(&sent[0].1.html));
    // Said as Node's MailService says it, with the length of the HTML it rendered: here
    // the body itself, which no template wraps.
    let said = format!(
        "WARN An email was more than {} bytes with its images (",
        ou_markdown::MAX_EMAIL_BYTES
    );
    let characters = logs
        .lines()
        .iter()
        .find_map(|line| {
            line.strip_prefix(&said)?
                .strip_suffix(" characters of HTML), and was cut to fit.")?
                .parse::<usize>()
                .ok()
        })
        .ok_or("not said")?;
    assert_eq!(characters, body.encode_utf16().count());

    // Cut again when it goes without its images.
    let h = harness(ServerEmailEnvironmentReading::default());
    h.transports
        .answer(Err(mail_failure("Postmark refused the attachments.", true)));
    // OneUptime's logo, first, is the image a cut email still carries; it is placed
    // raw, as Node's Logo partial places it (escaped, its base64 "=" would not read).
    let body = format!(
        "<img src=\"{{{{{{oneUptimeLogoUrl}}}}}}\" alt=\"OneUptime\"><p>{}</p>",
        "word ".repeat(ou_markdown::MAX_EMAIL_BYTES / 4)
    );
    h.service
        .send(
            &email(&body),
            &for_project(Some(project_server(MailTransportType::Postmark))),
        )
        .await?;
    let sent = h.transports.sent.lock().clone();
    assert_eq!(sent.len(), 2);
    assert!(!sent[0].1.inline_images.is_empty());
    assert!(is_cut_to_fit_and_linked(&sent[1].1.html));
    Ok(())
}

#[tokio::test]
async fn an_accounts_email_is_sent_from_its_template_with_the_servers_settings() -> TestResult {
    let h = harness(ServerEmailEnvironmentReading::default());
    *h.store.saved.lock() = Some(sendgrid_settings());
    let mut vars = Map::new();
    vars.insert(
        "tokenVerifyUrl".to_string(),
        json!("https://oneuptime.test/verify"),
    );
    h.service
        .send_template(
            " Jane@Acme.test ",
            "Welcome to OneUptime",
            "AccountAlreadyExists.hbs",
            vars,
        )
        .await?;
    let sent = h.transports.sent.lock().clone();
    assert_eq!(sent[0].1.to, "jane@acme.test");
    assert_eq!(sent[0].1.subject, "Welcome to OneUptime");
    assert!(h.store.email_logs.lock().is_empty());
    let server_logs = h.store.server_logs.lock().clone();
    assert_eq!(
        server_logs[0].get("templateType"),
        Some(&json!("AccountAlreadyExists.hbs"))
    );

    let refused = h
        .service
        .send_template("nobody", "Welcome", "AccountAlreadyExists.hbs", Map::new())
        .await;
    assert_eq!(
        refused.err().map(|error| error.to_string()),
        Some("Email nobody is not in valid format.".to_string())
    );
    Ok(())
}

/// A project a master admin blocked sends nothing, as Node's `MailService.sendMail`
/// refuses it (`BlockedProjectNotifications.getRefusal`): before its address is read,
/// with nothing read, rendered, sent or kept, and only the page's timeline told why.
#[tokio::test]
async fn a_blocked_projects_email_is_refused_and_only_its_page_told() -> TestResult {
    let h = harness(ServerEmailEnvironmentReading::default());
    h.store.blocked.lock().insert(PROJECT.to_string(), true);
    let reason =
        "Email not sent: This project has been blocked. Please contact your administrator.";
    let mut unaddressed = email("Hello");
    unaddressed.to_email = "not an address".to_string();
    for outgoing in [email("Hello"), unaddressed] {
        let error = h
            .service
            .send(
                &outgoing,
                &for_project(Some(project_server(MailTransportType::Postmark))),
            )
            .await
            .err()
            .ok_or("sent")?;
        assert!(
            matches!(&error, EmailSendError::ProjectBlocked(said) if said == reason),
            "{error}"
        );
        assert_eq!(error.to_string(), reason);
        assert_eq!(
            error.exception_code(),
            Some(ExceptionCode::ForbiddenException)
        );
    }
    assert!(h.transports.sent.lock().is_empty());
    assert!(h.transports.servers.lock().is_empty());
    assert_eq!(h.store.reads.load(Ordering::SeqCst), 0);
    assert!(h.store.email_logs.lock().is_empty());
    assert!(h.store.server_logs.lock().is_empty());
    let told = (TIMELINE.to_string(), false, reason.to_string());
    assert_eq!(*h.store.results.lock(), vec![told.clone(), told]);
    // Asked once: the answer is kept for its minute.
    assert_eq!(h.store.block_reads.load(Ordering::SeqCst), 1);
    Ok(())
}

/// An email for no project asks nothing of a block, and one for a project that is not
/// blocked is sent as ever.
#[tokio::test]
async fn an_email_for_no_project_or_one_not_blocked_is_sent() -> TestResult {
    let h = harness(ServerEmailEnvironmentReading::default());
    let server = Some(project_server(MailTransportType::Postmark));
    let no_project = EmailSendOptions {
        email_server: server.clone(),
        ..EmailSendOptions::default()
    };
    h.service.send(&email("Hello"), &no_project).await?;
    assert_eq!(h.store.block_reads.load(Ordering::SeqCst), 0);
    h.service
        .send(&email("Hello"), &for_project(server))
        .await?;
    assert_eq!(h.store.block_reads.load(Ordering::SeqCst), 1);
    assert_eq!(h.transports.sent.lock().len(), 2);
    Ok(())
}

/// A server email log row that could not be written is logged as an error with the reason and
/// without the recipient's address, while the email itself still goes out (#20689).
#[tokio::test]
async fn a_failed_server_email_log_write_is_logged_without_the_recipients_address() -> TestResult {
    let logs = Logs::capture();
    let h = harness(ServerEmailEnvironmentReading::default());
    *h.store.saved.lock() = Some(sendgrid_settings());
    *h.store.server_log_error.lock() =
        Some("PostgreSQL restarting while writing Ada@example.com / ada@example.com".to_owned());
    let mut outgoing = email("<p>Reset</p>");
    outgoing.to_email = "Ada@example.com".to_owned();

    h.service
        .send(&outgoing, &EmailSendOptions::default())
        .await?;

    assert_eq!(h.transports.sent.lock().len(), 1);
    assert_eq!(h.store.server_logs.lock().len(), 1);
    let lines = logs.lines();
    let logged = lines
        .iter()
        .find(|line| line.contains("The server's email log could not keep an email's row"))
        .ok_or("expected server email log failure error in logs")?;
    assert!(logged.contains("PostgreSQL restarting"), "{logged}");
    assert!(!logged.contains("ada@example.com"), "{logged}");
    assert!(!logged.contains("Ada@example.com"), "{logged}");
    Ok(())
}

/// #21688: when `GlobalConfig.smtpPort` holds an out-of-range value (such as 70000), sending
/// names the invalid port in the email log instead of reporting "This server has no email set up".
#[tokio::test]
async fn out_of_range_saved_smtp_port_is_named_in_email_log_reason() -> TestResult {
    let h = harness(ServerEmailEnvironmentReading::default());
    let saved_row = json!({
        "emailServerType": "Custom SMTP",
        "smtpTransportType": "SMTP",
        "smtpAuthType": "None",
        "smtpHost": "smtp.example.com",
        "smtpPort": 70000,
        "smtpFromEmail": "alerts@example.com",
        "smtpFromName": "OneUptime",
    });
    let saved =
        ServerEmailSettings::from_saved_row(saved_row.as_object().ok_or("saved_row object")?);
    assert_eq!(saved.smtp_port, None);
    assert_eq!(saved.invalid_smtp_port, Some(70000));
    *h.store.saved.lock() = Some(saved);

    let err = h
        .service
        .send(&email("<p>Reset password</p>"), &for_project(None))
        .await
        .err()
        .ok_or("expected out-of-range port error")?;
    let rendered = err.to_string();
    assert!(
        rendered.contains("70000"),
        "error should name the out-of-range port: {rendered}"
    );
    assert!(
        !rendered.contains(SERVER_EMAIL_NOT_SET_UP_MESSAGE),
        "error must not hide invalid port behind missing-email message: {rendered}"
    );

    let logs = h.store.email_logs.lock();
    assert_eq!(logs.len(), 1);
    let status_msg = logs[0].status_message.as_str();
    assert!(
        status_msg.contains("70000"),
        "email log statusMessage must name the invalid port: {status_msg}"
    );
    assert!(
        !status_msg.contains(SERVER_EMAIL_NOT_SET_UP_MESSAGE),
        "email log statusMessage must not say server has no email set up: {status_msg}"
    );
    Ok(())
}
