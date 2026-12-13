//! The emails the Identity routes send (Node's `MailService.sendMail` calls in
//! `packages/App/FeatureSet/Identity`). What each one says and links to is
//! Node's; how it reaches the mailbox is the deployment's [`AccountMailer`].
//!
//! A link that stands in for a password - a reset link, a sign-in link, a
//! confirmation link - goes only into its email, never into an HTTP answer, so
//! an [`AccountMail`] is where the raw token lives once it is minted.

use async_trait::async_trait;
use parking_lot::Mutex;

/// The product name Node's subjects carry (`ProductBrandingText.getProductName`).
pub const PRODUCT_NAME: &str = "OneUptime";

/// Which of Node's emails this is (`EmailTemplateType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountMailKind {
    /// `ConfirmProjectSsoSignIn`: a link to let a project's SSO sign an account in.
    ConfirmProjectSsoSignIn,
    /// `ForgotPassword`: a link to choose a new password, for a day.
    ForgotPassword,
    /// `SetPassword`: a link for an account with no password yet to set its
    /// first, for a week.
    SetPassword,
    /// `MagicLink`: a link that signs its account in, for fifteen minutes.
    MagicLink,
    /// `SignupWelcomeEmail`: a new account's welcome, with a link to verify
    /// its address, for a day.
    SignUpWelcome,
    /// `AccountAlreadyExists`: someone tried to sign up with the address of
    /// an account that has signed up; a link to sign in.
    AccountAlreadyExists,
    /// `CompleteRegistration`: an account nobody has signed up to yet (an
    /// invitation's), with a link to finish setting it up, for a week.
    CompleteRegistration,
    /// `EmailVerified`: the account's address is verified.
    EmailVerified,
    /// `StatusPageForgotPassword`: a link for a status page's private user
    /// to choose a new password, for a day.
    StatusPageForgotPassword,
    /// `StatusPageMagicLink`: a link that signs a status page's private user
    /// in, for fifteen minutes.
    StatusPageMagicLink,
    /// `PrivateUserForgotPassword`: a link for a dashboard's or a form's
    /// private user to choose a new password, for a day.
    PrivateUserForgotPassword,
}

/// One email, as the route hands it over.
#[derive(Clone, PartialEq, Eq)]
pub struct AccountMail {
    /// Which email it is.
    pub kind: AccountMailKind,
    /// The address it goes to.
    pub to: String,
    /// Its subject, as Node words it.
    pub subject: String,
    /// The link it carries (`tokenVerifyUrl`, `confirmationUrl`), if any: a
    /// credential, so `Debug` leaves it out.
    pub link: Option<String>,
}

impl std::fmt::Debug for AccountMail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccountMail")
            .field("kind", &self.kind)
            .field("to", &self.to)
            .field("subject", &self.subject)
            .field("link", &self.link.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

/// Delivers account email.
#[async_trait]
pub trait AccountMailer: Send + Sync + std::fmt::Debug {
    /// Sends `mail`. Never fails the request that asked: Node does not let a
    /// send change the answer, and logs a failure instead.
    async fn send(&self, mail: AccountMail);
}

/// Keeps every email it is given, for tests and local wiring.
#[derive(Debug, Default)]
pub struct InMemoryAccountMailer {
    outbox: Mutex<Vec<AccountMail>>,
}

impl InMemoryAccountMailer {
    /// An empty outbox.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every email sent so far, oldest first.
    pub fn sent(&self) -> Vec<AccountMail> {
        self.outbox.lock().clone()
    }
}

#[async_trait]
impl AccountMailer for InMemoryAccountMailer {
    async fn send(&self, mail: AccountMail) {
        self.outbox.lock().push(mail);
    }
}

/// What the log says of an account email a server cannot send.
const NOT_SENT: &str = "No mail delivery is set up, so an account email was not sent.";

/// What a server with no mail delivery set up has: nothing is sent, and the
/// log says so - by kind alone, since the link is a credential.
#[derive(Debug, Default, Clone, Copy)]
pub struct UndeliveredAccountMailer;

#[async_trait]
impl AccountMailer for UndeliveredAccountMailer {
    async fn send(&self, mail: AccountMail) {
        let kind = mail.kind;
        tracing::warn!(?kind, "{NOT_SENT}");
    }
}
