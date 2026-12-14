//! `NotificationAccountMailer`: renders all 11 `AccountMailKind` variants with
//! Node's Handlebars templates and delivers them through `MailService`, logging
//! failures without leaking credential links.

mod logs_support;

use async_trait::async_trait;
use logs_support::Logs;
use ou_auth::account_mail::{AccountMail, AccountMailKind, AccountMailer};
use ou_db_pg::{DbError, PgRow};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_log::EmailLogRow;
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::EmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::notification_records::NotificationRecords;
use ou_notifications::NotificationAccountMailer;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
struct StubEmailStore {
    settings: Option<ServerEmailSettings>,
    server_logs: Mutex<Vec<PgRow>>,
}

#[async_trait]
impl NotificationRecords for StubEmailStore {
    async fn is_project_blocked(&self, _project_id: &str) -> Result<bool, DbError> {
        Ok(false)
    }

    async fn record_send_result(
        &self,
        _user_on_call_log_timeline_id: &str,
        _is_sent: bool,
        _status_message: &str,
    ) -> Result<bool, DbError> {
        Ok(false)
    }
}

#[async_trait]
impl EmailStore for StubEmailStore {
    async fn saved_server_email_settings(&self) -> Result<Option<ServerEmailSettings>, DbError> {
        Ok(self.settings.clone())
    }

    async fn create_email_log(&self, _row: &EmailLogRow) -> Result<(), DbError> {
        Ok(())
    }

    async fn create_server_email_log(&self, row: PgRow) -> Result<(), DbError> {
        self.server_logs.lock().push(row);
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct RecordingTransport {
    sent: Arc<Mutex<Vec<EmailMessage>>>,
    fail_with: Option<String>,
}

#[async_trait]
impl MailTransport for RecordingTransport {
    fn provider_name(&self) -> &'static str {
        "test"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        if let Some(reason) = &self.fail_with {
            return Err(EmailError::Provider {
                provider: "test".to_string(),
                status_code: Some(500),
                message: reason.clone(),
                is_retryable: false,
                retry_after_secs: None,
                refused_inline_images: false,
            });
        }
        self.sent.lock().push(message.clone());
        Ok(Some("msg-1".to_string()))
    }
}

#[derive(Debug)]
struct StubTransports {
    sent: Arc<Mutex<Vec<EmailMessage>>>,
    fail_with: Option<String>,
}

#[async_trait]
impl MailTransports for StubTransports {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(RecordingTransport {
            sent: Arc::clone(&self.sent),
            fail_with: self.fail_with.clone(),
        }))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(RecordingTransport {
            sent: Arc::clone(&self.sent),
            fail_with: self.fail_with.clone(),
        })
    }
}

fn sendgrid_settings() -> ServerEmailSettings {
    ServerEmailSettings {
        email_server_type: Some(EmailServerType::Sendgrid.as_str().to_string()),
        sendgrid_api_key: Some(concat!("SG.test-", "fake-key").to_string()),
        sendgrid_from_email: Some("noreply@oneuptime.test".to_string()),
        sendgrid_from_name: Some("OneUptime".to_string()),
        ..ServerEmailSettings::default()
    }
}

#[tokio::test]
async fn every_account_mail_kind_renders_and_sends_through_mail_service() -> TestResult {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let store = Arc::new(StubEmailStore {
        settings: Some(sendgrid_settings()),
        server_logs: Mutex::new(Vec::new()),
    });
    let transports = Arc::new(StubTransports {
        sent: Arc::clone(&sent),
        fail_with: None,
    });
    let service = MailService::new(
        store,
        transports,
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    );
    let mailer = NotificationAccountMailer::new(service, "https://oneuptime.test/");

    let cases = [
        (
            AccountMailKind::ConfirmProjectSsoSignIn,
            "Confirm single sign-on for your OneUptime account",
            Some("https://oneuptime.test/identity/sso-confirm/tok-sso"),
            "tok-sso",
        ),
        (
            AccountMailKind::ForgotPassword,
            "Password Reset Request for OneUptime",
            Some("https://oneuptime.test/accounts/reset-password/tok-reset"),
            "tok-reset",
        ),
        (
            AccountMailKind::SetPassword,
            "Set your password for OneUptime",
            Some("https://oneuptime.test/accounts/reset-password/tok-set"),
            "tok-set",
        ),
        (
            AccountMailKind::MagicLink,
            "Sign in to OneUptime",
            Some("https://oneuptime.test/accounts/magic-link-login/tok-magic"),
            "tok-magic",
        ),
        (
            AccountMailKind::SignUpWelcome,
            "Please verify email.",
            Some("https://oneuptime.test/accounts/verify-email/tok-verify"),
            "tok-verify",
        ),
        (
            AccountMailKind::AccountAlreadyExists,
            "You already have a OneUptime account",
            Some("https://oneuptime.test/accounts/login"),
            "/accounts/forgot-password",
        ),
        (
            AccountMailKind::CompleteRegistration,
            "Finish setting up your OneUptime account",
            Some("https://oneuptime.test/accounts/register?token=tok-reg"),
            "tok-reg",
        ),
        (
            AccountMailKind::EmailVerified,
            "Email verified",
            None,
            "verified",
        ),
        (
            AccountMailKind::StatusPageForgotPassword,
            "Password Reset Request for Acme Status",
            Some("https://status.acme.test/reset-password/tok-sp-reset"),
            "Acme Status",
        ),
        (
            AccountMailKind::StatusPageMagicLink,
            "Sign in to Acme Status",
            Some("https://status.acme.test/magic-link-login/tok-sp-magic"),
            "Acme Status",
        ),
        (
            AccountMailKind::PrivateUserForgotPassword,
            "Password Reset Request for Ops Dashboard",
            Some("https://oneuptime.test/public-dashboard/reset/tok-priv"),
            "Ops Dashboard",
        ),
    ];

    for (kind, subject, link, expected_fragment) in cases {
        mailer
            .send(AccountMail {
                kind,
                to: "alice@example.com".to_string(),
                subject: subject.to_string(),
                link: link.map(str::to_string),
            })
            .await;
        let messages = sent.lock();
        let last = messages.last().ok_or("expected email to be sent")?;
        assert_eq!(last.to, "alice@example.com", "{kind:?}");
        assert_eq!(last.subject, subject, "{kind:?}");
        assert!(
            last.html.contains(expected_fragment),
            "{kind:?}: expected {expected_fragment:?} in html:\n{}",
            last.html
        );
    }

    assert_eq!(sent.lock().len(), 11);
    Ok(())
}

#[tokio::test]
async fn delivery_failures_are_logged_without_leaking_the_credential_link() -> TestResult {
    let logs = Logs::capture();
    let secret_token = "super-secret-reset-link-token-987654";
    let sent = Arc::new(Mutex::new(Vec::new()));
    let store = Arc::new(StubEmailStore {
        settings: None,
        server_logs: Mutex::new(Vec::new()),
    });
    let transports = Arc::new(StubTransports {
        sent: Arc::clone(&sent),
        fail_with: Some("smtp down".to_string()),
    });
    let service = MailService::new(
        store,
        transports,
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    );
    let mailer = NotificationAccountMailer::new(service, "https://oneuptime.test");

    mailer
        .send(AccountMail {
            kind: AccountMailKind::ForgotPassword,
            to: "bob@example.com".to_string(),
            subject: "Reset password".to_string(),
            link: Some(format!(
                "https://oneuptime.test/accounts/reset-password/{secret_token}"
            )),
        })
        .await;

    assert!(sent.lock().is_empty());
    let lines = logs.lines();
    assert!(lines
        .iter()
        .any(|line| line.contains("Failed to deliver account email")));
    assert!(
        lines.iter().all(|line| !line.contains(secret_token)),
        "credential token leaked into logs"
    );
    Ok(())
}
