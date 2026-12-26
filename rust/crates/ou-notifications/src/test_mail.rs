//! A mail server of a test's own: it keeps the emails it takes, and refuses those the test tells
//! it to, or gives no answer to them.

use crate::email::{EmailError, EmailMessage, MailTransport};
use crate::email_service::{EmailSendError, MailService, MailTransports};
use crate::email_settings::{
    EmailServer, EmailServerType, SendGridConfig, ServerEmailEnvironmentReading,
    ServerEmailSettings,
};
use crate::email_store::PgEmailStore;
use crate::email_templates::EmailRenderSettings;
use async_trait::async_trait;
use ou_db_pg::PgService;
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Semaphore;

/// The mail server. A clone is the same one.
#[derive(Debug, Clone, Default)]
pub struct TestMail {
    state: Arc<Mutex<State>>,
}

#[derive(Debug, Default)]
struct State {
    taken: Vec<EmailMessage>,
    refuses_next: usize,
    refused_addresses: Vec<String>,
    /// An address whose emails get no answer until this is closed.
    held: Option<(String, Arc<Semaphore>)>,
}

impl TestMail {
    /// The mail service of a server whose email is set up to go through it.
    pub fn service(&self, service: Arc<PgService>) -> Arc<MailService> {
        let settings = ServerEmailSettings {
            email_server_type: Some("Sendgrid".to_string()),
            sendgrid_api_key: Some("SG.test".to_string()),
            sendgrid_from_email: Some("alerts@example.com".to_string()),
            sendgrid_from_name: Some("OneUptime".to_string()),
            ..ServerEmailSettings::default()
        };
        Arc::new(MailService::new(
            Arc::new(PgEmailStore::new(service)),
            Arc::new(self.clone()),
            ServerEmailEnvironmentReading {
                is_set: true,
                server_type: Some(EmailServerType::Sendgrid),
                settings: Some(settings),
                problems: Vec::new(),
                ignored: Vec::new(),
            },
            EmailRenderSettings::default(),
            "https://oneuptime.example.com".to_string(),
        ))
    }

    /// Refuses the next `sends` emails, whoever they are to.
    pub fn refuse(&self, sends: usize) {
        self.state.lock().refuses_next = sends;
    }

    /// Refuses every email to `address`.
    pub fn refuse_address(&self, address: &str) {
        self.state
            .lock()
            .refused_addresses
            .push(address.to_string());
    }

    /// Takes the emails to every address again.
    pub fn take_every_address(&self) {
        self.state.lock().refused_addresses.clear();
    }

    /// Gives no answer to the emails to `address` until [`Self::answer`].
    pub fn hold(&self, address: &str) {
        self.state.lock().held = Some((address.to_string(), Arc::new(Semaphore::new(0))));
    }

    /// Takes the emails that got no answer so far.
    pub fn answer(&self) {
        if let Some((_, held)) = self.state.lock().held.take() {
            held.close();
        }
    }

    /// To whom each email it took was, and its subject, in the order they came.
    pub fn taken(&self) -> Vec<(String, String)> {
        let state = self.state.lock();
        let taken = state.taken.iter();
        taken
            .map(|email| (email.to.clone(), email.subject.clone()))
            .collect()
    }

    /// The HTML of each email it took, in the order they came.
    pub fn bodies(&self) -> Vec<String> {
        let state = self.state.lock();
        state.taken.iter().map(|email| email.html.clone()).collect()
    }
}

#[async_trait]
impl MailTransport for TestMail {
    fn provider_name(&self) -> &'static str {
        "test mail"
    }

    async fn send_mail(&self, message: &EmailMessage) -> Result<Option<String>, EmailError> {
        let held = self.state.lock().held.clone();
        if let Some((_, held)) = held.filter(|(address, _)| *address == message.to) {
            // It is closed, and gives out none.
            let _ = held.acquire().await;
        }
        let mut state = self.state.lock();
        if state.refuses_next > 0 {
            state.refuses_next -= 1;
            return Err(EmailError::Transport("the mail server is away".to_string()));
        }
        if state.refused_addresses.contains(&message.to) {
            return Err(EmailError::Transport("no such mailbox".to_string()));
        }
        state.taken.push(message.clone());
        Ok(None)
    }
}

#[async_trait]
impl MailTransports for TestMail {
    async fn transport(
        &self,
        _server: &EmailServer,
        _timeout: Option<Duration>,
    ) -> Result<Box<dyn MailTransport>, EmailSendError> {
        Ok(Box::new(self.clone()))
    }

    fn server_sendgrid(&self, _config: &SendGridConfig) -> Box<dyn MailTransport> {
        Box::new(self.clone())
    }
}
