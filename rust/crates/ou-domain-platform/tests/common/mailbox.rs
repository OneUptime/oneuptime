//! A server's mail service whose emails are kept instead of sent.

use async_trait::async_trait;
use ou_db_pg::PgService;
use ou_notifications::email::{EmailError, EmailMessage, MailTransport};
use ou_notifications::email_service::{EmailSendError, MailService, MailTransports};
use ou_notifications::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

/// Every email the server sent, oldest first.
#[derive(Debug, Default)]
pub struct Mailbox {
    emails: Mutex<Vec<EmailMessage>>,
    /// What the mail server answers while it takes no email.
    refusal: Mutex<Option<fn() -> EmailError>>,
}

impl Mailbox {
    /// The mail service of a server with `service`'s database, which writes its emails here.
    pub fn mail_service(self: &Arc<Self>, service: Arc<PgService>) -> Arc<MailService> {
        let settings = ServerEmailSettings {
            email_server_type: Some("Sendgrid".to_string()),
            sendgrid_api_key: Some("SG.test".to_string()),
            sendgrid_from_email: Some("oneuptime@example.com".to_string()),
            sendgrid_from_name: Some("OneUptime".to_string()),
            ..ServerEmailSettings::default()
        };
        Arc::new(MailService::new(
            Arc::new(PgEmailStore::new(service)),
            Arc::new(ToMailbox(Arc::clone(self))),
            ServerEmailEnvironmentReading {
                is_set: true,
                server_type: Some(EmailServerType::Sendgrid),
                settings: Some(settings),
                ..ServerEmailEnvironmentReading::default()
            },
            EmailRenderSettings::default(),
            "https://oneuptime.example.com/admin".to_string(),
        ))
    }

    /// Takes out what came since the last time.
    pub fn take(&self) -> Vec<EmailMessage> {
        std::mem::take(&mut *self.emails.lock())
    }

    /// Has the mail server answer every email with `refusal` from now on, or take them again.
    pub fn answers(&self, refusal: Option<fn() -> EmailError>) {
        *self.refusal.lock() = refusal;
    }
}

#[derive(Debug)]
struct ToMailbox(Arc<Mailbox>);

#[async_trait]
impl MailTransport for ToMailbox {
    fn provider_name(&self) -> &'static str {
        "mailbox"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let refusal = *self.0.refusal.lock();
        if let Some(refusal) = refusal {
            return Err(refusal());
        }
        self.0.emails.lock().push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for ToMailbox {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(Self(Arc::clone(&self.0))))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(Self(Arc::clone(&self.0)))
    }
}
