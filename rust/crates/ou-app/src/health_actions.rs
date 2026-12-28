//! What OneUptime Health's fixes need from the rest of the server
//! (`ou_admin::health_actions`), as the composed app has them: the master
//! admin's own session confirmed through `ou-domain-core`'s reauthentication
//! (`MasterAdminAuthorization.assertSessionConfirmed`), and the server's
//! test email through its mail settings (`ServerTestSendService.sendEmail`).

use std::sync::Arc;

use async_trait::async_trait;
use ou_admin::health_actions::{ServerTestEmail, SessionConfirmation, SessionRefusal};
use ou_domain_core::{CoreDomainState, DomainError};
use ou_notifications::email_service::MailService;
use ou_notifications::server_test_sends::send_server_test_email;
use serde_json::{Map, Value};

/// Whether a master admin's session confirmed it's theirs, as
/// `ou-domain-core` keeps it (a confirmation in Valkey for ten minutes, or a
/// sign-in that recent): the same check every other master admin change
/// makes.
#[derive(Debug, Clone)]
pub struct CoreSessionConfirmation {
    core: Arc<CoreDomainState>,
}

impl CoreSessionConfirmation {
    /// The check over `core`'s reauthentication store and sessions.
    pub fn new(core: Arc<CoreDomainState>) -> Self {
        Self { core }
    }
}

/// A refusal as OneUptime Health answers it: the exception's code and
/// sentence, and the fields beside it the Admin Dashboard reads to ask.
pub fn session_refusal_of(err: DomainError) -> SessionRefusal {
    let details = match &err {
        DomainError::Refused { details, .. } => details.clone(),
        _ => Map::new(),
    };
    SessionRefusal {
        code: err.exception_code(),
        message: err.to_string(),
        details,
    }
}

#[async_trait]
impl SessionConfirmation for CoreSessionConfirmation {
    async fn assert_confirmed(
        &self,
        user_id: Option<&str>,
        session_id: Option<&str>,
    ) -> Result<(), SessionRefusal> {
        ou_domain_core::assert_admin_session_confirmed(&self.core, user_id, session_id)
            .await
            .map_err(session_refusal_of)
    }
}

/// The server's test email, through its mail settings.
#[derive(Clone)]
pub struct MailServerTestEmail {
    mail: Arc<MailService>,
}

impl std::fmt::Debug for MailServerTestEmail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MailServerTestEmail")
    }
}

impl MailServerTestEmail {
    /// The test email `mail` sends.
    pub fn new(mail: Arc<MailService>) -> Self {
        Self { mail }
    }
}

#[async_trait]
impl ServerTestEmail for MailServerTestEmail {
    async fn send_test_email(&self, to: &str) -> Result<Value, String> {
        match send_server_test_email(&self.mail, to).await {
            Ok(answer) => Ok(answer.to_json()),
            Err(error) => {
                tracing::error!(%error, "This server's email settings could not be read");
                Err("The server's email settings could not be read, so no test email was sent. Try again in a minute.".to_string())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_wire::ExceptionCode;
    use serde_json::json;

    /// A refusal keeps the fields the Admin Dashboard asks on; any other
    /// error is its code and its sentence alone.
    #[test]
    fn a_refusal_keeps_what_the_admin_dashboard_asks_on() {
        let mut details = Map::new();
        details.insert(
            "refusalCode".to_string(),
            json!("reauthentication_required"),
        );
        details.insert("reauthenticationPurpose".to_string(), json!("AdminChange"));
        let refusal = session_refusal_of(DomainError::Refused {
            message: "Confirm it's you.".to_string(),
            details: details.clone(),
        });
        assert_eq!(refusal.code, ExceptionCode::BadDataException);
        assert_eq!(refusal.message, "Confirm it's you.");
        assert_eq!(refusal.details, details);

        let refusal = session_refusal_of(DomainError::ServiceUnavailable(
            "Valkey does not answer.".to_string(),
        ));
        assert_eq!(refusal.code, ExceptionCode::ServiceUnavailableException);
        assert_eq!(refusal.message, "Valkey does not answer.");
        assert!(refusal.details.is_empty());
    }
}
