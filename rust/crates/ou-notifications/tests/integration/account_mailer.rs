//! `NotificationAccountMailer`: renders all 10 `AccountMailKind` variants with
//! Node's Handlebars templates and delivers them through `MailService`, logging
//! failures without leaking credential links.
use crate::email_support::{accept_all, smtp_server};
use crate::logs_support::Logs;
use async_trait::async_trait;
use ou_auth::account_mail::{
    AccountMail, AccountMailError, AccountMailKind, AccountMailer, AccountSecurityEvent,
    AccountSecurityMail, BackupCodeUse, EmailAddressChanger, ExtendedAccountMail,
    ExtendedAccountMailKind, NewPassword, SignInBegunWith, SsoSignInProjectLink,
    StatusPageEmailDelivery,
};
use ou_auth::message_limits::MessageLimits;
use ou_auth::passkeys::InMemoryChallengeStore;
use ou_auth::private_user_invitations::IdentityPrivateUserInvitations;
use ou_auth::request_origin::RequestOriginEmailVars;
use ou_auth::store::{
    InMemoryIdentityStore, PrivateResourceConfig, PrivateResourceDetails, PrivateResourceKind,
};
use ou_cache::LocalCacheBackend;
use ou_db_pg::private_user_invitations::{
    InvitationDecision, PrivateUserInvitation, PrivateUserInvitations, PrivateUserResource,
};
use ou_db_pg::private_user_invitations::{PrivateUserAddressChange, PrivateUserAddressChanger};
use ou_db_pg::{DbError, PgRow};
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_log::EmailLogRow;
use ou_notifications::email_service::{
    EmailSendError, MailService, MailTransports, ProviderMailTransports,
};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::EmailStore;
use ou_notifications::email_templates::{render_email_template, EmailRenderSettings};
use ou_notifications::notification_records::NotificationRecords;
use ou_notifications::smtp_egress::EgressPolicy;
use ou_notifications::NotificationAccountMailer;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug, Default)]
struct StubEmailStore {
    settings: Option<ServerEmailSettings>,
    server_logs: Mutex<Vec<PgRow>>,
    project_smtp_configs: Mutex<HashMap<String, PgRow>>,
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

    async fn project_smtp_config(&self, id: &str) -> Result<Option<PgRow>, DbError> {
        Ok(self.project_smtp_configs.lock().get(id).cloned())
    }
}

/// What was handed to the email provider.
type Sent = Arc<Mutex<Vec<EmailMessage>>>;

#[derive(Debug, Clone)]
struct RecordingTransport {
    sent: Sent,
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
    sent: Sent,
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

/// The email of a server that sends through SendGrid and keeps the rest of its settings in
/// `store`, and what it sends.
fn sending(store: StubEmailStore) -> (MailService, Sent) {
    let sent = Sent::default();
    let service = MailService::new(
        Arc::new(StubEmailStore {
            settings: Some(sendgrid_settings()),
            ..store
        }),
        Arc::new(StubTransports {
            sent: Arc::clone(&sent),
            fail_with: None,
        }),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    );
    (service, sent)
}

#[tokio::test]
async fn every_account_mail_kind_renders_and_sends_through_mail_service() -> TestResult {
    let (service, sent) = sending(StubEmailStore::default());
    let mailer = NotificationAccountMailer::new(service, "https://oneuptime.test/");

    let cases = [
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
            AccountMailKind::SignUpWelcome,
            "Please verify email.",
            Some("https://oneuptime.test/accounts/verify-email/tok-verify"),
            "<strong>Didn't sign up?</strong> Ignore this email",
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
            AccountMailKind::SignUpPasswordRemoved,
            "Your OneUptime password was removed",
            None,
            r#"<a href="https://oneuptime.test/accounts/forgot-password">Set a new password</a>"#,
        ),
        (
            AccountMailKind::SignInSettingsRemoved {
                new_password: NewPassword::IfWanted,
            },
            "Your OneUptime sign-in settings were removed",
            None,
            r#"set a new one:<br/><br/><a href="https://oneuptime.test/accounts/forgot-password">Set a new password</a>"#,
        ),
        (
            AccountMailKind::SignInSettingsRemoved {
                new_password: NewPassword::NotTheirs,
            },
            "Your OneUptime sign-in settings were removed",
            None,
            "signed it out everywhere else.<br/><br/>Phone numbers, webhooks and other notification methods are still there. In each of your projects, look through them in User Settings &gt; Notification Methods, and remove any that you did not add.<br/><br/>You can go on signing in the way you just did.",
        ),
        (
            AccountMailKind::SignInSettingsRemoved {
                new_password: NewPassword::Now,
            },
            "Your OneUptime sign-in settings were removed",
            None,
            r#"You are a master admin of this server and need a password to get in when single sign-on does not work, so set a new one now:<br/><br/><a href="https://oneuptime.test/accounts/forgot-password">Set a new password</a>"#,
        ),
        (
            AccountMailKind::SignInSettingsRemoved {
                new_password: NewPassword::JustSet,
            },
            "Your OneUptime sign-in settings were removed",
            None,
            "We removed any passkeys, security keys, authenticator apps, backup codes and connected MCP clients it had, and signed out every device that was signed in to it.",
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

    let sent = sent.lock();
    assert_eq!(sent.len(), 16);
    // Nobody is asked to set a password whom single sign-on signs in, or who has just set one.
    let removed = "Your OneUptime sign-in settings were removed";
    let mut advised = Vec::new();
    for mail in sent.iter().filter(|mail| mail.subject == removed) {
        advised.push(mail.html.contains("/accounts/forgot-password"));
    }
    assert_eq!(advised, [true, false, true, false]);
    Ok(())
}

/// An account that is ready the moment it signs up is not thanked for verifying anything: its
/// welcome opens the Dashboard, tells the server's admin where the settings are, and sends
/// everybody else to that admin for help.
#[tokio::test]
async fn an_account_that_is_ready_at_once_is_welcomed_with_what_is_true_for_it() -> TestResult {
    let (service, sent) = sending(StubEmailStore::default());
    let mailer = NotificationAccountMailer::new(service, "https://oneuptime.test/");
    let ready = "Your account is ready, and there is nothing to verify.";
    let settings = r#"href="https://oneuptime.test/admin""#;
    let ask = "Ask your server";
    for (is_master_admin, said, not_said) in [(true, settings, ask), (false, ask, settings)] {
        mailer
            .send(AccountMail {
                kind: AccountMailKind::AccountReady { is_master_admin },
                to: "ada@example.com".to_string(),
                subject: "Welcome to OneUptime. Your account is ready.".to_string(),
                link: Some("https://oneuptime.test/dashboard".to_string()),
            })
            .await;
        let html = sent.lock().pop().ok_or("no email")?.html;
        for shown in [ready, r#"href="https://oneuptime.test/dashboard""#, said] {
            assert!(html.contains(shown), "{shown} is not in {html}");
        }
        assert!(!html.contains(not_said), "{html}");
        assert!(!html.contains("verifying your email"), "{html}");
    }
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
        project_smtp_configs: Mutex::new(HashMap::new()),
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

#[tokio::test]
async fn try_send_and_is_email_configured_report_configuration_and_failures() -> TestResult {
    let sent = Arc::new(Mutex::new(Vec::new()));
    let unconfigured_store = Arc::new(StubEmailStore::default());
    let unconfigured_service = MailService::new(
        unconfigured_store,
        Arc::new(StubTransports {
            sent: Arc::clone(&sent),
            fail_with: None,
        }),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    );
    let unconfigured_mailer =
        NotificationAccountMailer::new(unconfigured_service, "https://oneuptime.test");
    assert_eq!(unconfigured_mailer.is_email_configured().await, Some(false));
    let err = unconfigured_mailer
        .try_send(AccountMail {
            kind: AccountMailKind::ForgotPassword,
            to: "alice@example.com".to_string(),
            subject: "Reset password".to_string(),
            link: Some("https://oneuptime.test/reset/secret-1".to_string()),
        })
        .await;
    assert_eq!(err, Err(AccountMailError::NotConfigured));

    let configured_store: Arc<dyn EmailStore> = Arc::new(StubEmailStore {
        settings: Some(sendgrid_settings()),
        ..StubEmailStore::default()
    });
    let failing_service = MailService::new(
        Arc::clone(&configured_store),
        Arc::new(StubTransports {
            sent: Arc::clone(&sent),
            fail_with: Some("upstream 500".to_string()),
        }),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    );
    let failing_mailer = NotificationAccountMailer::new(failing_service, "https://oneuptime.test");
    assert_eq!(failing_mailer.is_email_configured().await, Some(true));
    let delivery_err = failing_mailer
        .try_send(AccountMail {
            kind: AccountMailKind::ForgotPassword,
            to: "alice@example.com".to_string(),
            subject: "Reset password".to_string(),
            link: Some("https://oneuptime.test/reset/secret-2".to_string()),
        })
        .await;
    assert!(matches!(
        delivery_err,
        Err(AccountMailError::DeliveryFailed(ref msg)) if msg.contains("upstream 500")
    ));

    let ok_service = MailService::new(
        configured_store,
        Arc::new(StubTransports {
            sent: Arc::clone(&sent),
            fail_with: None,
        }),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    );
    let ok_mailer = NotificationAccountMailer::new(ok_service, "https://oneuptime.test");
    assert_eq!(
        ok_mailer
            .try_send(AccountMail {
                kind: AccountMailKind::MagicLink,
                to: "alice@example.com".to_string(),
                subject: "Sign in to OneUptime".to_string(),
                link: Some("https://oneuptime.test/magic/ok-tok".to_string()),
            })
            .await,
        Ok(())
    );
    assert_eq!(sent.lock().len(), 1);
    Ok(())
}

#[tokio::test]
async fn send_extended_renders_origin_status_page_logo_custom_smtp_and_sso_links() -> TestResult {
    let store = StubEmailStore::default();
    let mut smtp_row = Map::<String, Value>::new();
    smtp_row.insert("_id".to_string(), json!("smtp-cfg-1"));
    smtp_row.insert("projectId".to_string(), json!("proj-1"));
    smtp_row.insert("transportType".to_string(), json!("SendGrid"));
    smtp_row.insert("sendgridApiKey".to_string(), json!("SG.custom-project-key"));
    smtp_row.insert("fromEmail".to_string(), json!("status@acme.test"));
    smtp_row.insert("fromName".to_string(), json!("Acme Status Team"));
    store
        .project_smtp_configs
        .lock()
        .insert("smtp-cfg-1".to_string(), smtp_row);

    let (service, sent) = sending(store);
    let mailer = NotificationAccountMailer::new(service, "https://oneuptime.test");

    let origin = RequestOriginEmailVars {
        requested_at: "Dec 15, 2026, 1:00 AM UTC".to_string(),
        request_ip_address: "203.0.113.42".to_string(),
        request_location: "Austin, Texas, US".to_string(),
        request_device: "Chrome 130 on macOS".to_string(),
    };

    let sp_delivery = StatusPageEmailDelivery {
        status_page_id: "sp-1".to_string(),
        logo_url: Some("https://status.acme.test/status-page-api/logo/sp-1".to_string()),
        smtp_config_id: Some("smtp-cfg-1".to_string()),
    };

    let cases = [
        (
            ExtendedAccountMail {
                kind: ExtendedAccountMailKind::StatusPagePasswordChanged,
                to: "alice@example.com".to_string(),
                subject: "Password Changed.".to_string(),
                link: None,
                home_url: Some("https://status.acme.test".to_string()),
                resource_name: Some("Acme Status".to_string()),
                project_id: Some("proj-1".to_string()),
                origin: Some(origin.clone()),
                status_page_delivery: Some(sp_delivery.clone()),
                sso_projects: Vec::new(),
                has_more_sso_projects: false,
                sso_provider: None,
                language: None,
            },
            "status@acme.test",
            vec!["Acme Status", "203.0.113.42", "status-page-api/logo/sp-1"],
        ),
        (
            ExtendedAccountMail {
                kind: ExtendedAccountMailKind::PrivateUserPasswordChanged,
                to: "alice@example.com".to_string(),
                subject: "Password Changed.".to_string(),
                link: None,
                home_url: Some("https://oneuptime.test/dash/1".to_string()),
                resource_name: Some("Ops Dashboard".to_string()),
                project_id: Some("proj-1".to_string()),
                origin: Some(origin.clone()),
                status_page_delivery: None,
                sso_projects: Vec::new(),
                has_more_sso_projects: false,
                sso_provider: None,
                language: None,
            },
            "noreply@oneuptime.test",
            vec!["Ops Dashboard", "Chrome 130 on macOS"],
        ),
        (
            ExtendedAccountMail {
                kind: ExtendedAccountMailKind::StatusPageForgotPassword,
                to: "alice@example.com".to_string(),
                subject: "Password Reset Request for Acme Status".to_string(),
                link: Some("https://status.acme.test/reset-password/tok-1".to_string()),
                home_url: Some("https://status.acme.test".to_string()),
                resource_name: Some("Acme Status".to_string()),
                project_id: Some("proj-1".to_string()),
                origin: Some(origin.clone()),
                status_page_delivery: Some(sp_delivery.clone()),
                sso_projects: Vec::new(),
                has_more_sso_projects: false,
                sso_provider: None,
                language: None,
            },
            "status@acme.test",
            vec!["tok-1", "Austin, Texas, US", "status-page-api/logo/sp-1"],
        ),
        (
            ExtendedAccountMail {
                kind: ExtendedAccountMailKind::StatusPageMagicLink,
                to: "alice@example.com".to_string(),
                subject: "Sign in to Acme Status".to_string(),
                link: Some("https://status.acme.test/magic-link-login/tok-2".to_string()),
                home_url: Some("https://status.acme.test".to_string()),
                resource_name: Some("Acme Status".to_string()),
                project_id: Some("proj-1".to_string()),
                origin: Some(origin.clone()),
                status_page_delivery: Some(sp_delivery),
                sso_projects: Vec::new(),
                has_more_sso_projects: false,
                sso_provider: None,
                language: None,
            },
            "status@acme.test",
            vec!["tok-2", "15 minutes", "status-page-api/logo/sp-1"],
        ),
        (
            ExtendedAccountMail {
                kind: ExtendedAccountMailKind::PrivateUserForgotPassword,
                to: "alice@example.com".to_string(),
                subject: "Password Reset Request for Ops Form".to_string(),
                link: Some("https://oneuptime.test/form/1?resetPasswordToken=tok-3".to_string()),
                home_url: Some("https://oneuptime.test/form/1".to_string()),
                resource_name: Some("Ops Form".to_string()),
                project_id: Some("proj-1".to_string()),
                origin: Some(origin.clone()),
                status_page_delivery: None,
                sso_projects: Vec::new(),
                has_more_sso_projects: false,
                sso_provider: None,
                language: None,
            },
            "noreply@oneuptime.test",
            vec!["tok-3", "Ops Form", "203.0.113.42"],
        ),
        // A private user the team adds to a status page: the page's welcome, from its SMTP
        // server, with its logo and the link that sets the first password.
        (
            ExtendedAccountMail {
                kind: ExtendedAccountMailKind::StatusPageInvitation,
                to: "ana@example.com".to_string(),
                subject: "You have been invited to Acme Status".to_string(),
                link: Some("https://status.acme.test/reset-password/tok-invite-1".to_string()),
                home_url: Some("https://status.acme.test".to_string()),
                resource_name: Some("Acme Status".to_string()),
                project_id: Some("proj-1".to_string()),
                origin: None,
                status_page_delivery: Some(StatusPageEmailDelivery {
                    status_page_id: "sp-1".to_string(),
                    logo_url: Some(
                        "https://status.acme.test/status-page-api/logo/sp-1".to_string(),
                    ),
                    smtp_config_id: Some("smtp-cfg-1".to_string()),
                }),
                sso_projects: Vec::new(),
                has_more_sso_projects: false,
                sso_provider: None,
                language: None,
            },
            "status@acme.test",
            vec![
                "https://status.acme.test/reset-password/tok-invite-1",
                "You have been invited to status page - Acme Status",
                "status-page-api/logo/sp-1",
            ],
        ),
        // And to a dashboard or a form: the private user's invitation.
        (
            ExtendedAccountMail {
                kind: ExtendedAccountMailKind::PrivateUserInvitation,
                to: "ana@example.com".to_string(),
                subject: "You have been invited to Ops Board".to_string(),
                link: Some(
                    "https://oneuptime.test/public-dashboard/d-1/reset-password/tok-invite-2"
                        .to_string(),
                ),
                home_url: Some("https://oneuptime.test/public-dashboard/d-1".to_string()),
                resource_name: Some("Ops Board".to_string()),
                project_id: Some("proj-1".to_string()),
                origin: None,
                status_page_delivery: None,
                sso_projects: Vec::new(),
                has_more_sso_projects: false,
                sso_provider: None,
                language: None,
            },
            "noreply@oneuptime.test",
            vec![
                "https://oneuptime.test/public-dashboard/d-1/reset-password/tok-invite-2",
                "You have been invited to Ops Board",
                "Choose a Password",
            ],
        ),
        (
            ExtendedAccountMail {
                kind: ExtendedAccountMailKind::SsoSignInLinks,
                to: "alice@example.com".to_string(),
                subject: "Your OneUptime SSO sign-in links".to_string(),
                link: None,
                home_url: None,
                resource_name: None,
                project_id: None,
                origin: Some(origin),
                status_page_delivery: None,
                sso_projects: vec![
                    SsoSignInProjectLink {
                        project_name: "Core Platform".to_string(),
                        sign_in_url: "https://oneuptime.test/accounts/sso/proj-core".to_string(),
                    },
                    SsoSignInProjectLink {
                        project_name: "Payments".to_string(),
                        sign_in_url: "https://oneuptime.test/accounts/sso/proj-pay".to_string(),
                    },
                ],
                has_more_sso_projects: false,
                sso_provider: None,
                language: None,
            },
            "noreply@oneuptime.test",
            vec![
                "Core Platform",
                "https://oneuptime.test/accounts/sso/proj-core",
                "Payments",
                "203.0.113.42",
            ],
        ),
    ];

    for (mail, expected_from, fragments) in cases {
        let kind = mail.kind;
        mailer.send_extended(mail).await;
        let messages = sent.lock();
        let last = messages.last().ok_or("expected extended email")?;
        assert_eq!(last.from_email, expected_from, "{kind:?}");
        for frag in fragments {
            assert!(
                last.html.contains(frag),
                "{kind:?}: expected {frag:?} in html:\n{}",
                last.html
            );
        }
    }
    assert_eq!(sent.lock().len(), 8);
    Ok(())
}

/// Whoever asks for the SSO sign-in links of their projects reads the email in the language on
/// their account, all of it, and in English without one. Its first sentence names the product.
#[tokio::test]
async fn sso_sign_in_links_are_written_in_the_language_of_their_reader() -> TestResult {
    let (service, sent) = sending(StubEmailStore::default());
    let mailer = NotificationAccountMailer::new(service, "https://oneuptime.test");
    // The first sentence up to the product's name, the button up to the project's, the rest.
    let english = [
        "sign-in links of the projects your",
        "Sign In to",
        "Bookmark a project",
        "Asked for at:",
        "IP address:",
        "Approximate location:",
        "Device:",
        "If you did not ask for these links, you can ignore this email.",
    ];
    let german = [
        "Anmeldelinks (SSO) der Projekte angefordert, in denen Ihr",
        "Bei",
        "Setzen Sie ein Lesezeichen für den Link eines Projekts",
        "Angefordert am:",
        "IP-Adresse:",
        "Ungefährer Standort:",
        "Gerät:",
        "Wenn Sie diese Links nicht angefordert haben, können Sie diese E-Mail ignorieren.",
    ];
    let arabic = [
        "للمشاريع التي ينتمي إليها حسابك في",
        "تسجيل الدخول إلى",
        "أضِف رابط المشروع إلى الإشارات المرجعية",
        "وقت الطلب:",
        "عنوان IP:",
        "الموقع التقريبي:",
        "الجهاز:",
        "إذا لم تطلب هذه الروابط، فيمكنك تجاهل هذه الرسالة.",
    ];
    for (language, written_in, words) in [
        (None, "en", english),
        (Some("de"), "de", german),
        (Some("ar"), "ar", arabic),
    ] {
        let mail = ExtendedAccountMail {
            kind: ExtendedAccountMailKind::SsoSignInLinks,
            to: "ada@example.com".to_string(),
            subject: format!("{written_in}: SSO"),
            link: None,
            home_url: None,
            resource_name: None,
            project_id: None,
            origin: Some(RequestOriginEmailVars {
                requested_at: "15.12.2026".to_string(),
                request_ip_address: "203.0.113.42".to_string(),
                request_location: "Austin, Texas, US".to_string(),
                request_device: "Chrome 130".to_string(),
            }),
            status_page_delivery: None,
            sso_projects: vec![SsoSignInProjectLink {
                project_name: "Payments".to_string(),
                sign_in_url: "https://oneuptime.test/accounts/sso/proj-pay".to_string(),
            }],
            has_more_sso_projects: false,
            sso_provider: None,
            language: language.map(str::to_string),
        };
        mailer.send_extended(mail).await;
        let messages = sent.lock();
        let last = messages.last().ok_or("no email")?;
        assert_eq!(last.subject, format!("{written_in}: SSO"));
        let html = &last.html;
        assert!(html.contains(&format!(r#"lang="{written_in}""#)), "{html}");
        let is_from_the_right = html.contains(r#" dir="rtl""#);
        assert_eq!(is_from_the_right, written_in == "ar", "{html}");
        for sentence in words {
            assert!(html.contains(sentence), "{written_in} {sentence}: {html}");
        }
        for (before, name) in [(words[0], "OneUptime"), (words[1], "Payments")] {
            let is_named = html
                .split(before)
                .skip(1)
                .any(|after| after.chars().take(60).collect::<String>().contains(name));
            assert!(is_named, "{written_in} {name}: {html}");
        }
        if language.is_some() {
            for sentence in english {
                assert!(!html.contains(sentence), "{written_in} {sentence}: {html}");
            }
        }
    }
    Ok(())
}

/// Wrong codes after a project's single sign-on name its provider: whoever entered them has neither
/// the password nor the mailbox. A reset password ends what it may do. An owner whom no link to one
/// is emailed is not sent there, and is told whom to turn to.
#[tokio::test]
async fn wrong_codes_after_single_sign_on_name_its_provider() -> TestResult {
    let (service, sent) = sending(StubEmailStore::default());
    let mailer = NotificationAccountMailer::new(service, "https://oneuptime.test/");
    for is_managed in [false, true] {
        let mail = AccountSecurityMail {
            to: "ada@example.com".to_string(),
            event: AccountSecurityEvent::WrongTwoFactorCodes {
                in_a_row: 5,
                begun_with: SignInBegunWith::ProjectSso {
                    provider: "\"Okta\" (acme.okta.com)".to_string(),
                    project_name: "Acme <b>Ops</b>".to_string(),
                    is_managed,
                },
            },
            origin: RequestOriginEmailVars::default(),
            language: None,
        };
        mailer.send_security(mail).await;
        let messages = sent.lock();
        let html = &messages.last().ok_or("no email")?.html;
        let says = |words: &str| html.contains(words);
        for words in [
            "Someone signed in as you through",
            "(acme.okta.com)",
            "Acme &lt;b&gt;Ops&lt;/b&gt;",
            "Wrong codes in a row:",
        ] {
            assert!(says(words), "{words}: {html}");
        }
        for words in ["the password of your", "sign-in link", "read your email"] {
            assert!(!says(words), "{words}: {html}");
        }
        let reset = "https://oneuptime.test/accounts/forgot-password";
        assert_eq!(says(reset), !is_managed, "{html}");
        let ends = "until you confirm it again from your email";
        assert_eq!(says(ends), !is_managed, "{html}");
        let turns_to = "Tell an admin of that project now";
        assert_eq!(says(turns_to), is_managed, "{html}");
    }
    Ok(())
}

/// What an account's owner is told was done with their account: each email says what, when, from
/// where and on which device, and leads to where they can act on it.
#[tokio::test]
async fn owners_are_told_what_was_done_with_their_account() -> TestResult {
    let (service, sent) = sending(StubEmailStore::default());
    let mailer = NotificationAccountMailer::new(service, "https://oneuptime.test/");
    let origin = RequestOriginEmailVars {
        requested_at: "Dec 15, 2026, 1:00 AM UTC".to_string(),
        request_ip_address: "203.0.113.42".to_string(),
        request_location: "Austin, Texas, US".to_string(),
        request_device: "Chrome 130 on macOS".to_string(),
    };
    let reset = "https://oneuptime.test/accounts/forgot-password";
    let two_factor = "https://oneuptime.test/dashboard/user-profile/two-factor-auth";
    let wrong = |begun_with| AccountSecurityEvent::WrongTwoFactorCodes {
        in_a_row: 5,
        begun_with,
    };
    let used = |remaining| AccountSecurityEvent::BackupCodeUsed {
        remaining,
        used_for: BackupCodeUse::SignIn,
    };
    let confirmed = AccountSecurityEvent::BackupCodeUsed {
        remaining: 4,
        used_for: BackupCodeUse::ConfirmItsYou,
    };
    let wrong_subject = "Wrong two factor codes were entered for your OneUptime account";
    let used_subject = "A backup code was used to sign in to your OneUptime account";
    let cases = [
        (
            wrong(SignInBegunWith::Password),
            wrong_subject,
            "Someone entered the password",
            reset,
        ),
        (
            wrong(SignInBegunWith::EmailedLink),
            wrong_subject,
            "someone can read your email",
            reset,
        ),
        (
            used(9),
            used_subject,
            "You can see how many backup codes",
            two_factor,
        ),
        (
            used(2),
            used_subject,
            "You are running low on backup codes",
            two_factor,
        ),
        (
            used(0),
            used_subject,
            "That was your last backup code",
            two_factor,
        ),
        (
            confirmed.clone(),
            "A backup code was used to confirm it's you in your OneUptime account",
            "was used to confirm it was you",
            two_factor,
        ),
        (
            AccountSecurityEvent::BackupCodesCreated { count: 10 },
            "Backup codes were created for your OneUptime account",
            "Codes issued:",
            two_factor,
        ),
        (
            AccountSecurityEvent::BackupCodesReplaced { count: 10 },
            "Your OneUptime two factor backup codes were replaced",
            "New codes issued:",
            two_factor,
        ),
    ];
    let emails = cases.len();
    for (event, subject, words, page) in cases {
        let mail = AccountSecurityMail {
            to: "ada@example.com".to_string(),
            event: event.clone(),
            origin: origin.clone(),
            language: None,
        };
        mailer.send_security(mail).await;
        let messages = sent.lock();
        let last = messages.last().ok_or("no email")?;
        assert_eq!(last.subject, subject, "{event:?}");
        let shown = [
            words,
            page,
            "Dec 15, 2026, 1:00 AM UTC",
            "203.0.113.42",
            "Austin, Texas, US",
            "Chrome 130 on macOS",
        ];
        for words in shown {
            assert!(
                last.html.contains(words),
                "{event:?} {words}: {}",
                last.html
            );
        }
    }
    assert_eq!(sent.lock().len(), emails);

    // A backup code that is gone is told in the language its reader chose.
    mailer
        .send_security(AccountSecurityMail {
            to: "ada@example.com".to_string(),
            event: confirmed,
            origin: origin.clone(),
            language: Some("de".to_string()),
        })
        .await;
    {
        let messages = sent.lock();
        let last = messages.last().ok_or("no email")?;
        let subject =
            "Mit einem Backup-Code Ihres OneUptime-Kontos wurde bestätigt, dass Sie es sind";
        assert_eq!(last.subject, subject);
        let title = "Mit einem Backup-Code wurde bestätigt, dass Sie es sind.";
        assert!(last.html.contains(title), "{}", last.html);
    }

    // A link somebody asked for says where they asked from.
    let link = "https://oneuptime.test/accounts/reset-password/tok-reset";
    let mail = AccountMail {
        kind: AccountMailKind::ForgotPassword,
        to: "ada@example.com".to_string(),
        subject: "Password Reset Request for OneUptime".to_string(),
        link: Some(link.to_string()),
    };
    mailer.send_asked_from(mail, origin).await;
    let messages = sent.lock();
    let last = messages.last().ok_or("no email")?;
    for words in [link, "203.0.113.42", "Chrome 130 on macOS"] {
        assert!(last.html.contains(words), "{words}: {}", last.html);
    }
    Ok(())
}

/// Whoever administers a project chooses its name and its providers': the email that asks to
/// confirm one prints both as text, never as HTML, and says when and from where the address was
/// signed in. An address with no account yet is told that confirming sets one up.
#[tokio::test]
async fn the_email_about_a_projects_single_sign_on_names_provider_and_project_as_text() -> TestResult
{
    let (service, sent) = sending(StubEmailStore::default());
    let mailer = NotificationAccountMailer::new(service, "https://oneuptime.test/");
    for (kind, asks, expires) in [
        (
            ExtendedAccountMailKind::ConfirmProjectSsoSignIn,
            "Before that sign-in can reach your OneUptime account, we need to know it was you.",
            "This link expires in 24 hours and can only be used once.",
        ),
        (
            ExtendedAccountMailKind::ConfirmProjectSsoNewAccount,
            "No OneUptime account uses this address yet: if it was you, confirm, and one is set up for you and signed in through it.",
            "This link expires in 24 hours.",
        ),
    ] {
        let mail = ExtendedAccountMail {
            kind,
            to: "ada@example.com".to_string(),
            subject: "Confirm single sign-on for your OneUptime account".to_string(),
            link: Some("https://oneuptime.test/identity/confirm/tok-sso".to_string()),
            home_url: None,
            resource_name: Some("<b>Acme</b>".to_string()),
            project_id: None,
            origin: Some(RequestOriginEmailVars {
                requested_at: "Dec 15, 2026, 1:00 AM UTC".to_string(),
                request_ip_address: "203.0.113.42".to_string(),
                request_location: "Austin, Texas, US".to_string(),
                request_device: "Chrome 130 on macOS".to_string(),
            }),
            status_page_delivery: None,
            sso_projects: Vec::new(),
            has_more_sso_projects: false,
            sso_provider: Some(r#""<i>Okta</i>" (acme.okta.example)"#.to_string()),
            language: None,
        };
        mailer.send_extended(mail).await;
        let messages = sent.lock();
        let html = &messages.last().ok_or("no email")?.html;
        assert!(!html.contains("<b>Acme</b>"), "{html}");
        for words in [
            "Someone just signed in through &quot;&lt;i&gt;Okta&lt;/i&gt;&quot; (acme.okta.example), a single sign-on provider of the OneUptime project &quot;&lt;b&gt;Acme&lt;/b&gt;&quot;, as ada@example.com.",
            "Confirming lets this provider sign you in to your whole OneUptime account from now on, not only to this project. You only need to do this once for each provider.",
            "This provider cannot sign in to your OneUptime account unless the button above is used.",
            asks,
            expires,
            "https://oneuptime.test/identity/confirm/tok-sso",
            "Details of the sign-in:",
            "Dec 15, 2026, 1:00 AM UTC",
            "203.0.113.42",
            "Austin, Texas, US",
            "Chrome 130 on macOS",
        ] {
            assert!(html.contains(words), "{kind:?} {words}: {html}");
        }
    }
    Ok(())
}

/// The text of a quoted-printable message as it was written: soft line breaks joined, each
/// `=XX` its byte.
fn quoted_printable_decoded(lines: &[String]) -> String {
    let joined = lines.join("\n").replace("=\n", "");
    let bytes = joined.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = bytes
            .get(index + 1..index + 3)
            .and_then(|pair| std::str::from_utf8(pair).ok())
            .and_then(|pair| u8::from_str_radix(pair, 16).ok());
        match (bytes[index], hex) {
            (b'=', Some(byte)) => {
                decoded.push(byte);
                index += 3;
            }
            (byte, _) => {
                decoded.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

/// A private user the team adds to a status page, a dashboard or a form is sent Node's
/// invitation, and a mail server is handed it: to their address, under Node's subject, from
/// Node's template for the resource (`StatusPageWelcomeEmail`, `PrivateUserInvitation`), with
/// the link that sets their first password on the resource's own address.
#[tokio::test]
async fn a_private_users_invitation_reaches_the_mail_server_for_each_kind_of_resource() -> TestResult
{
    let (port, lines) = smtp_server("220 mock ESMTP\r\n", accept_all).await?;
    let store = Arc::new(StubEmailStore {
        settings: Some(ServerEmailSettings {
            email_server_type: Some("Custom SMTP".to_string()),
            smtp_host: Some("127.0.0.1".to_string()),
            smtp_port: Some(port),
            is_smtp_secure: Some(false),
            smtp_from_email: Some("noreply@oneuptime.test".to_string()),
            smtp_from_name: Some("OneUptime".to_string()),
            ..ServerEmailSettings::default()
        }),
        ..StubEmailStore::default()
    });
    let service = MailService::new(
        store,
        Arc::new(ProviderMailTransports::new(
            Arc::new(LocalCacheBackend::new(16)),
            EgressPolicy::new(true),
        )),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    );
    let mailer = Arc::new(NotificationAccountMailer::new(
        service,
        "https://oneuptime.test/",
    ));
    let identity = Arc::new(InMemoryIdentityStore::new());
    let resources = [
        (
            PrivateUserResource::StatusPage,
            PrivateResourceKind::StatusPage,
            "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d",
            "https://status.acme.test",
            "Acme Status",
        ),
        (
            PrivateUserResource::Dashboard,
            PrivateResourceKind::Dashboard,
            "1b2c3d4e-5f6a-4b7c-9d8e-0f1a2b3c4d5e",
            "https://oneuptime.test/public-dashboard/1b2c3d4e-5f6a-4b7c-9d8e-0f1a2b3c4d5e",
            "Ops Dashboard",
        ),
        (
            PrivateUserResource::Form,
            PrivateResourceKind::Form,
            "2c3d4e5f-6a7b-4c8d-ae9f-1a2b3c4d5e6f",
            "https://forms.acme.test/",
            "Access Request",
        ),
    ];
    for (_, kind, resource_id, public_url, name) in resources {
        identity.seed_private_resource_details(PrivateResourceDetails {
            config: PrivateResourceConfig {
                kind,
                resource_id: resource_id.to_string(),
                project_id: "project-1".to_string(),
                require_sign_in: true,
                allow_password_sign_in: true,
                allow_magic_link_sign_in: false,
                public_url: public_url.to_string(),
                name: name.to_string(),
            },
            is_archived: false,
            has_master_password: false,
            ip_allowlist: Vec::new(),
            logo_url: None,
            smtp_config_id: None,
        });
    }
    let invitations = IdentityPrivateUserInvitations::new(
        identity,
        Arc::new(InMemoryChallengeStore::new()),
        mailer,
        Arc::new(MessageLimits::default()),
    );

    // Each with its subject, its link, and its template's own words: the status page's
    // StatusPageWelcomeEmail button, the PrivateUserInvitation's.
    let expected = [
        (
            "You have been invited to Acme Status",
            "https://status.acme.test/reset-password/tok-status",
            "tok-status",
            "Set up my account",
        ),
        (
            "You have been invited to Ops Dashboard",
            "https://oneuptime.test/public-dashboard/1b2c3d4e-5f6a-4b7c-9d8e-0f1a2b3c4d5e/reset-password/tok-dashboard",
            "tok-dashboard",
            "Choose a Password",
        ),
        (
            "You have been invited to Access Request",
            "https://forms.acme.test/?resetPasswordToken=tok-form",
            "tok-form",
            "Choose a Password",
        ),
    ];
    for ((resource, _, resource_id, _, name), (subject, link, token, template_words)) in
        resources.into_iter().zip(expected)
    {
        let decided = invitations
            .decide(resource, "project-1", resource_id, "ada@example.com")
            .await?;
        assert!(
            matches!(decided, InvitationDecision::Send(_)),
            "{resource:?}"
        );
        let before = lines.lock().len();
        invitations
            .send(PrivateUserInvitation {
                kind: resource,
                resource_id: resource_id.to_string(),
                email: "ada@example.com".to_string(),
                token: token.to_string(),
            })
            .await;
        let session: Vec<String> = lines.lock()[before..].to_vec();
        assert!(
            session
                .iter()
                .any(|line| line == "RCPT TO:<ada@example.com>"),
            "{resource:?}: {session:?}"
        );
        assert!(
            session
                .iter()
                .any(|line| line == &format!("Subject: {subject}")),
            "{resource:?}: {session:?}"
        );
        let text = quoted_printable_decoded(&session);
        for words in [link, template_words, name] {
            assert!(text.contains(words), "{resource:?} {words:?}: {text}");
        }
    }
    Ok(())
}

/// The address a status page's private user had is told that it was changed, by the page's own mail
/// server, in the page's name, with its logo and in its language: who changed it, by role, and of
/// the new address no more than its owner knows it by.
#[tokio::test]
async fn the_address_a_private_user_had_is_told_by_the_page_that_it_was_changed() -> TestResult {
    let store = StubEmailStore::default();
    let own_server = PgRow::from_iter([
        ("_id".to_string(), json!("smtp-1")),
        ("projectId".to_string(), json!("project-1")),
        ("transportType".to_string(), json!("SendGrid")),
        ("sendgridApiKey".to_string(), json!("SG.the-page-key")),
        ("fromEmail".to_string(), json!("status@acme.test")),
        ("fromName".to_string(), json!("Acme Status")),
    ]);
    store
        .project_smtp_configs
        .lock()
        .insert("smtp-1".to_string(), own_server);
    let (service, sent) = sending(store);
    let page = "0a1b2c3d-4e5f-4a6b-8c7d-9e0f1a2b3c4d";
    let logo = format!("https://oneuptime.test/status-page-api/logo/{page}");
    let identity = InMemoryIdentityStore::new();
    identity.seed_private_resource_details(PrivateResourceDetails {
        config: PrivateResourceConfig {
            kind: PrivateResourceKind::StatusPage,
            resource_id: page.to_string(),
            project_id: "project-1".to_string(),
            require_sign_in: true,
            allow_password_sign_in: true,
            allow_magic_link_sign_in: false,
            public_url: "https://status.acme.test".to_string(),
            name: "Acme Status".to_string(),
        },
        is_archived: false,
        has_master_password: false,
        ip_allowlist: Vec::new(),
        logo_url: Some(logo.clone()),
        smtp_config_id: Some("smtp-1".to_string()),
    });
    let invitations = IdentityPrivateUserInvitations::new(
        Arc::new(identity),
        Arc::new(InMemoryChallengeStore::new()),
        Arc::new(NotificationAccountMailer::new(
            service,
            "https://oneuptime.test",
        )),
        Arc::new(MessageLimits::default()),
    );

    let english = "Your email address for Acme Status was changed";
    let german = "Ihre E-Mail-Adresse für Acme Status wurde geändert";
    for (changed_by, language, subject, words) in [
        (
            PrivateUserAddressChanger::StatusPageTeam,
            None,
            english,
            [
                "The team that runs Acme Status changed the email address you sign in to it with",
                "contact the team that runs Acme Status",
            ],
        ),
        (
            PrivateUserAddressChanger::IdentityProvider,
            Some("de"),
            german,
            [
                "Der Identitätsanbieter Ihrer Organisation hat die E-Mail-Adresse",
                "wenden Sie sich an den Administrator Ihrer Organisation",
            ],
        ),
        // A language that OneUptime does not write in.
        (
            PrivateUserAddressChanger::OneUptime,
            Some("xx"),
            english,
            [
                "The email address you sign in to Acme Status with was changed",
                "contact the team that runs Acme Status",
            ],
        ),
    ] {
        invitations
            .tell_previous_address(PrivateUserAddressChange {
                private_user_id: "private-user-1".to_string(),
                status_page_id: page.to_string(),
                language: language.map(str::to_string),
                previous_email: "ada@old.example".to_string(),
                new_email: "ada.new@mail.example".to_string(),
                changed_by,
            })
            .await;
        let email = sent.lock().pop().ok_or("the old address was not told")?;
        assert_eq!(
            (email.to.as_str(), email.from_email.as_str()),
            ("ada@old.example", "status@acme.test")
        );
        assert_eq!(email.subject, subject);
        let html = &email.html;
        for shown in ["a•••@m•••.example", &logo, "https://status.acme.test"] {
            assert!(html.contains(shown), "{shown} is not in {html}");
        }
        for shown in words {
            assert!(html.contains(shown), "{shown} is not in {html}");
        }
        assert!(!html.contains("ada.new"), "{html}");
        assert!(sent.lock().is_empty());
    }
    Ok(())
}

#[test]
fn password_changed_security_event_renders_password_changed_template() -> TestResult {
    let store = Arc::new(StubEmailStore::default());
    let service = MailService::new(
        store,
        Arc::new(ProviderMailTransports::new(
            Arc::new(LocalCacheBackend::new(16)),
            EgressPolicy::new(true),
        )),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    );
    let mailer = NotificationAccountMailer::new(service, "https://oneuptime.test/");
    let email = mailer.security_email(&AccountSecurityMail {
        to: "ada@example.com".to_string(),
        event: AccountSecurityEvent::PasswordChanged,
        origin: RequestOriginEmailVars {
            requested_at: "2026-12-21 06:00:00 UTC".to_string(),
            request_ip_address: "198.51.100.7".to_string(),
            request_location: "London, United Kingdom".to_string(),
            request_device: "Firefox 130 on Linux".to_string(),
        },
        language: None,
    });
    assert_eq!(email.to_email, "ada@example.com");
    let envelope = email.envelope;
    assert_eq!(envelope.subject, "Password Changed.");
    assert_eq!(
        envelope.template_type.as_deref(),
        Some("PasswordChanged.hbs")
    );
    let vars = envelope.vars;
    assert_eq!(
        vars.get("forgotPasswordUrl").and_then(Value::as_str),
        Some("https://oneuptime.test/accounts/forgot-password")
    );
    assert_eq!(
        vars.get("homeURL").and_then(Value::as_str),
        Some("https://oneuptime.test")
    );
    assert_eq!(
        vars.get("requestedAt").and_then(Value::as_str),
        Some("2026-12-21 06:00:00 UTC")
    );
    assert_eq!(
        vars.get("requestDevice").and_then(Value::as_str),
        Some("Firefox 130 on Linux")
    );
    Ok(())
}

/// The address an account left is told in its person's language, and only their own change says
/// from where: a server admin's address and device are nobody's business.
#[test]
fn the_address_an_account_left_is_told_who_moved_it_and_from_where_when_it_was_themselves(
) -> TestResult {
    let service = MailService::new(
        Arc::new(StubEmailStore::default()),
        Arc::new(ProviderMailTransports::new(
            Arc::new(LocalCacheBackend::new(16)),
            EgressPolicy::new(true),
        )),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    );
    let mailer = NotificationAccountMailer::new(service, "https://oneuptime.test/");
    for (changed_by, variable, says_from_where) in [
        (
            EmailAddressChanger::AccountOwner,
            "changedByAccountOwner",
            true,
        ),
        (
            EmailAddressChanger::ServerAdmin,
            "changedByServerAdmin",
            false,
        ),
        (
            EmailAddressChanger::IdentityProvider,
            "changedByIdentityProvider",
            false,
        ),
        (EmailAddressChanger::OneUptime, "changedByOneUptime", false),
    ] {
        let email = mailer.security_email(&AccountSecurityMail {
            to: "ada@example.com".to_string(),
            event: AccountSecurityEvent::EmailAddressChanged {
                changed_by,
                masked_address: "a•••@n•••.com".to_string(),
            },
            origin: RequestOriginEmailVars {
                requested_at: "23. Dez. 2026, 14:14 UTC".to_string(),
                request_ip_address: "198.51.100.7".to_string(),
                request_location: String::new(),
                request_device: "Unbekanntes Gerät".to_string(),
            },
            language: Some("de".to_string()),
        });
        let envelope = email.envelope;
        assert_eq!(envelope.language.as_deref(), Some("de"));
        assert_eq!(
            envelope.subject,
            "Ihre OneUptime-E-Mail-Adresse wurde geändert"
        );
        let text = |name: &str| envelope.vars.get(name).and_then(Value::as_str);
        assert_eq!(text("changedAt"), Some("23. Dez. 2026, 14:14 UTC"));
        assert_eq!(text("newEmailAddress"), Some("a•••@n•••.com"));
        assert_eq!(text(variable), Some("true"));
        let changers = envelope.vars.keys();
        let changers = changers.filter(|name| name.starts_with("changedBy"));
        assert_eq!(changers.count(), 1, "{changed_by:?}");
        let from_where = [text("requestIpAddress"), text("requestDevice")];
        let expected = [Some("198.51.100.7"), Some("Unbekanntes Gerät")];
        let expected = if says_from_where { expected } else { [None; 2] };
        assert_eq!(from_where, expected, "{changed_by:?}");
        assert_eq!(text("requestLocation"), None);
    }
    Ok(())
}

/// Whoever had a session that was signed out after too many wrong attempts to confirm it was them
/// is told what to do if it was not: a new password signs every device out, and without one their
/// organization's admin has to hear of it.
#[tokio::test]
async fn the_owner_of_a_signed_out_session_is_told_what_to_do_about_it() -> TestResult {
    let (service, sent) = sending(StubEmailStore::default());
    let mailer = NotificationAccountMailer::new(service, "https://oneuptime.test/");
    let reset = "https://oneuptime.test/accounts/forgot-password";
    let english = "A session of your OneUptime account was signed out";
    let german = "Eine Sitzung Ihres OneUptime-Kontos wurde abgemeldet";
    for (has_password, language, subject, words) in [
        (
            true,
            None,
            english,
            [
                "Your account is not locked: you can sign in as usual.",
                "a new password signs every device out of your account.",
            ],
        ),
        (
            false,
            None,
            english,
            [
                "Your account is not locked: you can sign in as usual.",
                "may still be able to sign in to your account. Tell your organization",
            ],
        ),
        (
            true,
            Some("de"),
            german,
            [
                "Ihr Konto ist nicht gesperrt",
                "Ein neues Passwort meldet alle Geräte von Ihrem Konto ab.",
            ],
        ),
    ] {
        mailer
            .send_security(AccountSecurityMail {
                to: "ada@example.com".to_string(),
                event: AccountSecurityEvent::SessionSignedOut { has_password },
                origin: RequestOriginEmailVars {
                    requested_at: "Dec 15, 2026, 1:00 AM UTC".to_string(),
                    request_ip_address: "203.0.113.42".to_string(),
                    request_location: "Austin, Texas, US".to_string(),
                    request_device: "Chrome 130 on macOS".to_string(),
                },
                language: language.map(str::to_string),
            })
            .await;
        let email = sent.lock().pop().ok_or("no email")?;
        assert_eq!(
            (email.to.as_str(), email.subject.as_str()),
            ("ada@example.com", subject)
        );
        let html = &email.html;
        let asked = [
            "Dec 15, 2026, 1:00 AM UTC",
            "203.0.113.42",
            "Austin, Texas, US",
            "Chrome 130 on macOS",
        ];
        for shown in asked.iter().chain(&words) {
            assert!(html.contains(shown), "{shown} is not in {html}");
        }
        assert_eq!(html.contains(reset), has_password, "{html}");
    }
    Ok(())
}

/// Whose password somebody signed in with from somewhere new reads when, where and on what, and
/// that a new password shuts out whoever else knows it (#14905). A place that nobody named has no
/// row.
#[tokio::test]
async fn the_owner_of_an_account_reads_of_a_sign_in_from_somewhere_new() -> TestResult {
    let (service, sent) = sending(StubEmailStore::default());
    let mailer = NotificationAccountMailer::new(service, "https://oneuptime.test/");
    for (language, subject, place_is, words) in [
        (
            "en",
            "New sign-in to your OneUptime account",
            "Approximate location:",
            [
                "Someone signed in to your OneUptime account with your password, from a device or a country it has not been used from lately.",
                "Signed in at:",
                "If this was you, there is nothing else to do.",
                "someone else knows your password. Reset it now: a new password signs every device out of your account.",
            ],
        ),
        (
            "de",
            "Neue Anmeldung bei Ihrem OneUptime-Konto",
            "Ungefährer Standort:",
            [
                "Jemand hat sich mit Ihrem Passwort bei Ihrem OneUptime-Konto angemeldet",
                "Angemeldet am:",
                "Wenn Sie das waren, müssen Sie nichts weiter tun.",
                "Setzen Sie es jetzt zurück: Ein neues Passwort meldet alle Geräte von Ihrem Konto ab.",
            ],
        ),
    ] {
        for place in ["Lyon, France", ""] {
            mailer
                .send_security(AccountSecurityMail {
                    to: "ada@example.com".to_string(),
                    event: AccountSecurityEvent::NewSignIn,
                    origin: RequestOriginEmailVars {
                        requested_at: "Dec 15, 2026, 1:00 AM UTC".to_string(),
                        request_ip_address: "203.0.113.42".to_string(),
                        request_location: place.to_string(),
                        request_device: "Firefox 133 on Linux".to_string(),
                    },
                    language: Some(language.to_string()),
                })
                .await;
            let email = sent.lock().pop().ok_or("no email")?;
            assert_eq!(
                (email.to.as_str(), email.subject.as_str()),
                ("ada@example.com", subject)
            );
            let html = &email.html;
            let known = [
                "Dec 15, 2026, 1:00 AM UTC",
                "203.0.113.42",
                "Firefox 133 on Linux",
                r#"href="https://oneuptime.test/accounts/forgot-password""#,
                place,
            ];
            for shown in known.iter().chain(&words) {
                assert!(html.contains(shown), "{shown} is not in {html}");
            }
            assert_eq!(html.contains(place_is), !place.is_empty(), "{html}");
        }
    }
    Ok(())
}

#[test]
fn existing_account_verification_set_password_and_admin_password_changed_wording() -> TestResult {
    let service = MailService::new(
        Arc::new(StubEmailStore::default()),
        Arc::new(ProviderMailTransports::new(
            Arc::new(LocalCacheBackend::new(16)),
            EgressPolicy::new(true),
        )),
        ServerEmailEnvironmentReading::default(),
        EmailRenderSettings::default(),
        "https://oneuptime.test/admin".to_string(),
    );
    let mailer = NotificationAccountMailer::new(service, "https://oneuptime.test/");

    // 1. VerifyEmail vs SignUpWelcome
    let verify_env = mailer.account_envelope(&AccountMail {
        kind: AccountMailKind::VerifyEmail,
        to: "ada@example.com".to_string(),
        subject: "Please verify email.".to_string(),
        link: Some("https://oneuptime.test/accounts/verify-email/tok".to_string()),
    });
    let verify_html = render_email_template(
        verify_env.template_type.as_deref().ok_or("no template")?,
        &Value::Object(verify_env.vars),
    )?;
    assert!(verify_html.contains("Verify your email address for OneUptime"));
    assert!(verify_html.contains("Please verify your email address for your OneUptime account"));
    assert!(!verify_html.contains("Welcome to OneUptime!"));
    assert!(!verify_html.contains("Thank you for signing up!"));

    let welcome_env = mailer.account_envelope(&AccountMail {
        kind: AccountMailKind::SignUpWelcome,
        to: "ada@example.com".to_string(),
        subject: "Welcome to OneUptime. Please verify your email.".to_string(),
        link: Some("https://oneuptime.test/accounts/verify-email/tok".to_string()),
    });
    let welcome_html = render_email_template(
        welcome_env.template_type.as_deref().ok_or("no template")?,
        &Value::Object(welcome_env.vars),
    )?;
    assert!(welcome_html.contains("Welcome to OneUptime!"));
    assert!(welcome_html.contains("Thank you for signing up!"));

    // 2. SetPasswordForExistingAccount vs SetPassword
    let existing_env = mailer.account_envelope(&AccountMail {
        kind: AccountMailKind::SetPasswordForExistingAccount,
        to: "ada@example.com".to_string(),
        subject: "Set Your Password for OneUptime".to_string(),
        link: Some("https://oneuptime.test/accounts/set-password/tok".to_string()),
    });
    let existing_html = render_email_template(
        existing_env.template_type.as_deref().ok_or("no template")?,
        &Value::Object(existing_env.vars),
    )?;
    assert!(existing_html.contains(
        "An administrator sent you a link to set a password for your OneUptime account, ada@example.com."
    ));
    assert!(!existing_html.contains("An administrator created a"));

    let created_env = mailer.account_envelope(&AccountMail {
        kind: AccountMailKind::SetPassword,
        to: "ada@example.com".to_string(),
        subject: "Set Your Password for OneUptime".to_string(),
        link: Some("https://oneuptime.test/accounts/set-password/tok".to_string()),
    });
    let created_html = render_email_template(
        created_env.template_type.as_deref().ok_or("no template")?,
        &Value::Object(created_env.vars),
    )?;
    assert!(created_html
        .contains("An administrator created a OneUptime account for you, ada@example.com."));

    // 3. PasswordChangedByAdmin vs PasswordChanged
    let admin_pw = mailer.security_email(&AccountSecurityMail {
        to: "ada@example.com".to_string(),
        event: AccountSecurityEvent::PasswordChangedByAdmin,
        origin: RequestOriginEmailVars::default(),
        language: None,
    });
    let admin_pw_html = render_email_template(
        admin_pw
            .envelope
            .template_type
            .as_deref()
            .ok_or("no template")?,
        &Value::Object(admin_pw.envelope.vars),
    )?;
    assert!(admin_pw_html
        .contains("An administrator just changed the password of your OneUptime account"));
    assert!(admin_pw_html.contains("If you were not expecting this"));
    assert!(!admin_pw_html.contains("If this was you"));

    let own_pw = mailer.security_email(&AccountSecurityMail {
        to: "ada@example.com".to_string(),
        event: AccountSecurityEvent::PasswordChanged,
        origin: RequestOriginEmailVars::default(),
        language: None,
    });
    let own_pw_html = render_email_template(
        own_pw
            .envelope
            .template_type
            .as_deref()
            .ok_or("no template")?,
        &Value::Object(own_pw.envelope.vars),
    )?;
    assert!(own_pw_html.contains("If this was you"));
    assert!(!own_pw_html.contains("An administrator just changed the password"));
    Ok(())
}
