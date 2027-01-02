//! The emails the Identity routes send (Node's `MailService.sendMail` calls in
//! `packages/App/FeatureSet/Identity`). What each one says and links to is
//! Node's; how it reaches the mailbox is the deployment's [`AccountMailer`].
//!
//! A link that stands in for a password - a reset link, a sign-in link, a
//! confirmation link - goes only into its email, never into an HTTP answer, so
//! an [`AccountMail`] is where the raw token lives once it is minted.

use crate::request_origin::RequestOriginEmailVars;
use async_trait::async_trait;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::private_user_invitations::PrivateUserAddressChanger;
#[cfg(any(test, feature = "testing"))]
use parking_lot::Mutex;

/// The product name Node's subjects carry (`ProductBrandingText.getProductName`).
pub const PRODUCT_NAME: &str = "OneUptime";

/// Error returned by [`AccountMailer::try_send`] when delivery cannot proceed
/// or fails (#13890).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AccountMailError {
    /// No mail transport is configured on this server.
    #[error("No mail delivery is set up on this server.")]
    NotConfigured,
    /// Mail delivery failed with an underlying transport or template error.
    #[error("{0}")]
    DeliveryFailed(String),
}

/// What the owner of an account whose old password is gone is told of a new one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NewPassword {
    /// Nothing: single sign-on manages how they sign in.
    NotTheirs,
    /// How to set one, if they want one.
    IfWanted,
    /// To set one now: a master admin's gets them in when single sign-on does not work.
    Now,
    /// That the one they have just set, through an emailed link, signs them in.
    JustSet,
}

/// Which of Node's emails this is (`EmailTemplateType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccountMailKind {
    /// `ForgotPassword`: a link to choose a new password, for a day.
    ForgotPassword,
    /// `SetPassword`: a link for a newly created account with no password yet
    /// to set its first, for a week.
    SetPassword,
    /// `SetPassword` for an existing account with no password (e.g. Google
    /// sign-in or cleared sign-in settings): says an administrator sent a link
    /// to set a password rather than created an account.
    SetPasswordForExistingAccount,
    /// `MagicLink`: a link that signs its account in, for fifteen minutes.
    MagicLink,
    /// `SignupWelcomeEmail`: a new account's welcome, with a link to verify
    /// its address, for a day.
    SignUpWelcome,
    /// `SignupWelcomeEmail` without the sign-up greeting: verifies an existing
    /// account's unverified address (for example after an admin or identity
    /// provider changed it).
    VerifyEmail,
    /// `SignupAccountReadyEmail`: the welcome of a new account that is ready at once, on a server
    /// that asks for no proof of its address, with a link to the Dashboard.
    AccountReady {
        /// Whether it is the server's first account, and so its admin: the email then says where
        /// the server's settings are.
        is_master_admin: bool,
    },
    /// `AccountAlreadyExists`: someone tried to sign up with the address of
    /// an account that has signed up; a link to sign in.
    AccountAlreadyExists,
    /// `CompleteRegistration`: an account nobody has signed up to yet (an
    /// invitation's), with a link to finish setting it up, for a week.
    CompleteRegistration,
    /// `EmailVerified`: the account's address is verified.
    EmailVerified,
    /// The password an account got before its address was confirmed was removed when its owner
    /// first signed in, another way than with it: how to set a new one.
    SignUpPasswordRemoved,
    /// Whatever there was to sign in to an account with was removed when its owner proved the
    /// address, which nobody is known to have done before.
    SignInSettingsRemoved {
        /// What they are told of a new password.
        new_password: NewPassword,
    },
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

/// Additional email templates carrying structured request-origin, status-page
/// delivery (logo + SMTP), or SSO project link metadata (#13939, #13904).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExtendedAccountMailKind {
    /// `StatusPagePasswordChanged`: `"Password Changed."` security alert for a
    /// status page private user.
    StatusPagePasswordChanged,
    /// `PrivateUserPasswordChanged`: `"Password Changed."` security alert for a
    /// dashboard or form private user.
    PrivateUserPasswordChanged,
    /// `StatusPageForgotPassword`: reset link with request origin, logo, and SMTP.
    StatusPageForgotPassword,
    /// `StatusPageMagicLink`: sign-in link with request origin, logo, and SMTP.
    StatusPageMagicLink,
    /// `PrivateUserForgotPassword`: reset link with request origin and project context.
    PrivateUserForgotPassword,
    /// `SsoSignInLinks`: emailed list of project SSO sign-in links (#13904).
    SsoSignInLinks,
    /// `StatusPageWelcomeEmail`: the invitation a private user the team adds to a status page is
    /// emailed, with the link that sets their first password, the page's logo and SMTP server.
    StatusPageInvitation,
    /// `PrivateUserInvitation`: the invitation a private user the team adds to a dashboard or a
    /// form is emailed, with the link that sets their first password.
    PrivateUserInvitation,
    /// `ConfirmProjectSsoSignIn`: a link to let a single sign-on provider of a project, which
    /// `sso_provider` and `resource_name` name, sign the account at the address in.
    ConfirmProjectSsoSignIn,
    /// The same to an address with no account: confirming sets one up.
    ConfirmProjectSsoNewAccount,
}

/// Status-page email branding and custom SMTP routing metadata (`#13939`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusPageEmailDelivery {
    /// Status page UUID.
    pub status_page_id: String,
    /// Public logo route URL (`<protocol><host>/status-page-api/logo/<id>`), if logo is set.
    pub logo_url: Option<String>,
    /// Optional custom `ProjectSMTPConfig` UUID configured on the status page.
    pub smtp_config_id: Option<String>,
}

/// One project SSO sign-in link entry inside a `SsoSignInLinks` email (#13904).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SsoSignInProjectLink {
    /// Project display name.
    pub project_name: String,
    /// Direct sign-in URL (`/accounts/sso?projectId=<id>`).
    pub sign_in_url: String,
}

/// Rich account email payload carrying request origin, branding, SMTP, and
/// structured template variables (#13939, #13904).
#[derive(Clone, PartialEq, Eq)]
pub struct ExtendedAccountMail {
    /// Which rich template this email uses.
    pub kind: ExtendedAccountMailKind,
    /// Recipient email address.
    pub to: String,
    /// Literal subject line.
    pub subject: String,
    /// Optional sensitive link (redacted in `Debug`).
    pub link: Option<String>,
    /// Optional resource/page home URL (`homeURL`).
    pub home_url: Option<String>,
    /// Optional resource display name (`statusPageName` / `resourceName`).
    pub resource_name: Option<String>,
    /// Optional owning project UUID.
    pub project_id: Option<String>,
    /// Optional request-origin detail card variables (`requestedAt`, IP, location, device).
    pub origin: Option<RequestOriginEmailVars>,
    /// Optional status-page branding and custom SMTP delivery context.
    pub status_page_delivery: Option<StatusPageEmailDelivery>,
    /// Project SSO sign-in links (populated for `SsoSignInLinks`).
    pub sso_projects: Vec<SsoSignInProjectLink>,
    /// Whether the user belongs to more SSO projects than the 20-project cap.
    pub has_more_sso_projects: bool,
    /// The single sign-on provider that asks to sign the address in, as a sentence names it
    /// (`ProviderToConfirm::in_words`).
    pub sso_provider: Option<String>,
    /// The language its person reads, for an email that is written in it.
    pub language: Option<String>,
}

impl std::fmt::Debug for ExtendedAccountMail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExtendedAccountMail")
            .field("kind", &self.kind)
            .field("to", &self.to)
            .field("subject", &self.subject)
            .field("link", &self.link.as_ref().map(|_| "<redacted>"))
            .field("home_url", &self.home_url)
            .field("resource_name", &self.resource_name)
            .field("project_id", &self.project_id)
            .field("origin", &self.origin)
            .field("status_page_delivery", &self.status_page_delivery)
            .field("sso_projects_count", &self.sso_projects.len())
            .field("has_more_sso_projects", &self.has_more_sso_projects)
            .field("sso_provider", &self.sso_provider)
            .field("language", &self.language)
            .finish()
    }
}

/// What stands for the part of an address an email leaves out (`MASKED_ADDRESS_PART`).
const MASKED: &str = "•••";

/// An address as the email to the one an account left names it (`maskEmailAddress`): the first
/// character of its name and of its domain, and the domain's last label, so its owner knows it and
/// a stranger cannot write to it.
pub fn mask_email_address(address: &str) -> String {
    let Some((name, domain)) = address.trim().rsplit_once('@') else {
        return MASKED.to_string();
    };
    let mut labels = domain.split('.').filter(|label| !label.is_empty());
    let (Some(name), Some(host)) = (
        name.chars().next(),
        labels.next().and_then(|label| label.chars().next()),
    ) else {
        return MASKED.to_string();
    };
    let top_level = labels
        .next_back()
        .map(|label| format!(".{label}"))
        .unwrap_or_default();
    format!("{name}{MASKED}@{host}{MASKED}{top_level}")
}

/// Who changed an account's address, as its emails name them: by role, never by name
/// (`EmailAddressChangedBy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EmailAddressChanger {
    /// The account's own person.
    AccountOwner,
    /// A server admin, changing somebody else's address.
    ServerAdmin,
    /// The organization's identity provider, through SCIM.
    IdentityProvider,
    /// OneUptime itself: said without a role.
    OneUptime,
}

impl EmailAddressChanger {
    /// The one variable the emails' templates read them by (`getEmailAddressChangerVariables`).
    pub const fn variable(self) -> &'static str {
        match self {
            Self::AccountOwner => "changedByAccountOwner",
            Self::ServerAdmin => "changedByServerAdmin",
            Self::IdentityProvider => "changedByIdentityProvider",
            Self::OneUptime => "changedByOneUptime",
        }
    }
}

/// What a backup code was spent for (`BackupCodeUse`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BackupCodeUse {
    /// To sign in: its second step.
    SignIn,
    /// To confirm it was them, before a change to how they sign in.
    ConfirmItsYou,
}

/// A backup code that was just spent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpentBackupCode {
    /// How many are left; `None` when they could not be counted.
    pub left: Option<usize>,
}

/// What gives the job that tells somebody of a change ([`AccountMailer::job_of`]), once it is
/// known what the change came to.
pub type JobOf<'a, T> = dyn Fn(&T) -> Option<JobWithRecord> + Send + Sync + 'a;

/// What a sign-in began with whose second step got wrong codes. It decides what the account's
/// owner does first if it was not them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SignInBegunWith {
    /// The account's password.
    Password,
    /// An emailed link: its owner has their mailbox to secure.
    EmailedLink,
    /// A project's single sign-on, which signed somebody in as its owner.
    ProjectSso {
        /// The provider, as a sentence names it.
        provider: String,
        /// The project's name.
        project_name: String,
        /// Whether single sign-on manages how the owner signs in: no link to a new password is
        /// emailed to them then.
        is_managed: bool,
    },
}

/// What was just done with an account that its owner is told of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountSecurityEvent {
    /// `TwoFactorWrongCodes`: wrong codes were entered at the second step of
    /// signing in, so each next one waits.
    WrongTwoFactorCodes {
        /// How many in a row.
        in_a_row: u64,
        /// What the last of these sign-ins began with.
        begun_with: SignInBegunWith,
    },
    /// `TwoFactorBackupCodeUsed`: a backup code was spent.
    BackupCodeUsed {
        /// How many unused ones are left.
        remaining: usize,
        /// What for.
        used_for: BackupCodeUse,
    },
    /// `TwoFactorBackupCodesCreated`: backup codes were made with a first
    /// second step.
    BackupCodesCreated {
        /// How many.
        count: usize,
    },
    /// `TwoFactorBackupCodesRegenerated`: a new set of backup codes was made in place of the last.
    BackupCodesReplaced {
        /// How many.
        count: usize,
    },
    /// `PasswordChanged`: an account's password was changed by its owner
    /// (e.g. via `/reset-password` or profile settings).
    PasswordChanged,
    /// `PasswordChanged` when a server admin changed another person's password:
    /// says an administrator changed it rather than asking whether it was the
    /// account owner.
    PasswordChangedByAdmin,
    /// `EmailAddressChanged`, to the address the account left: it moved to another.
    EmailAddressChanged {
        /// Who moved it.
        changed_by: EmailAddressChanger,
        /// Where to, as [`mask_email_address`] writes it: whoever reads the mailbox it left, or
        /// the log, may be somebody else.
        masked_address: String,
    },
    /// `NewSignIn`: somebody signed in with nothing but the password, from a device or a country
    /// that the account has not been used from lately.
    NewSignIn,
    /// `ReauthenticationSignedOut`: a session was signed out after too many wrong attempts to
    /// confirm it was its owner's.
    SessionSignedOut {
        /// Whether its owner has a password: a new one signs every device out. One without has
        /// their organization's admin to turn to.
        has_password: bool,
    },
}

impl AccountSecurityEvent {
    /// Whether the email that tells of it is written in the language its reader chose. The others
    /// are written in English, as Node wrote them.
    pub const fn is_in_readers_language(&self) -> bool {
        matches!(
            self,
            Self::BackupCodeUsed { .. }
                | Self::EmailAddressChanged { .. }
                | Self::NewSignIn
                | Self::SessionSignedOut { .. }
        )
    }
}

/// An email that tells an account's owner what was done with their account,
/// at the address on the account: whoever did it may be somebody else.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSecurityMail {
    /// The address it goes to.
    pub to: String,
    /// What was done.
    pub event: AccountSecurityEvent,
    /// When, from where and on which device.
    pub origin: RequestOriginEmailVars,
    /// The language its person reads, for an email that is written in it.
    pub language: Option<String>,
}

/// What tells a status page's private user, at the address they had, that it was changed: written
/// in the page's name and language, as the page's other emails to them are
/// (`PrivateUserEmailAddressChangedNotice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageAddressChangedMail {
    /// The address they had.
    pub to: String,
    /// The private user, by whom the log names an email that is not sent.
    pub private_user_id: String,
    /// The page's name.
    pub page_name: String,
    /// Where the page is.
    pub page_url: String,
    /// The page's project.
    pub project_id: String,
    /// The page's logo and mail server.
    pub delivery: StatusPageEmailDelivery,
    /// The address they have now, as [`mask_email_address`] writes it: whoever reads the mailbox
    /// of the old one may be somebody else.
    pub masked_address: String,
    /// Who changed it.
    pub changed_by: PrivateUserAddressChanger,
    /// When, as the page's readers read a time.
    pub changed_at: String,
    /// The page's language; none for English.
    pub language: Option<String>,
}

/// Delivers account email.
#[async_trait]
pub trait AccountMailer: Send + Sync + std::fmt::Debug {
    /// Sends `mail`. Never fails the request that asked: Node does not let a
    /// send change the answer, and logs a failure instead.
    async fn send(&self, mail: AccountMail);

    /// Fallible delivery for routes (such as master-admin password reset link
    /// delivery, #13890) that must know whether the email was actually handed
    /// off so they can roll back state or report failure instead of silently
    /// succeeding.
    async fn try_send(&self, mail: AccountMail) -> Result<(), AccountMailError>;

    /// Optional hint of whether the mailer has a configured delivery transport
    /// (`Some(false)` for [`UndeliveredAccountMailer`], `None` when unknown).
    async fn is_email_configured(&self) -> Option<bool>;

    /// Sends a rich [`ExtendedAccountMail`] carrying request origin, status
    /// page logo/SMTP, or SSO sign-in links (#13939, #13904).
    async fn send_extended(&self, mail: ExtendedAccountMail);

    /// The job that sends `mail`, as [`AccountMailer::job_of`] gives one. `None` where there is no
    /// queue: [`AccountMailer::send_extended`] sends it then.
    fn job_of_extended(&self, _mail: &ExtendedAccountMail) -> Option<JobWithRecord> {
        None
    }

    /// [`AccountMailer::send`] of a link somebody asked for by typing the
    /// address, which says when, from where and on which device: anybody who
    /// knows an address can ask, and so its owner tells a stranger's request
    /// from their own.
    async fn send_asked_from(&self, mail: AccountMail, origin: RequestOriginEmailVars);

    /// Fallible delivery for [`AccountMailer::send_asked_from`]: reports
    /// delivery failures so resend endpoints can release their cooldown fence
    /// and answer 503 instead of claiming the email went out.
    async fn try_send_asked_from(
        &self,
        mail: AccountMail,
        _origin: RequestOriginEmailVars,
    ) -> Result<(), AccountMailError> {
        self.try_send(mail).await
    }

    /// Tells an account's owner what was done with their account.
    async fn send_security(&self, mail: AccountSecurityMail);

    /// The job that sends `mail`, to be queued in the transaction that writes what it tells of.
    /// `None` where there is no queue: [`AccountMailer::send_security`] sends it then, once that
    /// is written.
    fn job_of(&self, _mail: &AccountSecurityMail) -> Option<JobWithRecord> {
        None
    }

    /// Tells a status page's private user, at the address they had, that it was changed. A mailer
    /// that cannot says so in the log.
    async fn send_page_address_changed(&self, mail: PageAddressChangedMail) {
        tracing::warn!(private_user_id = %mail.private_user_id, "{NOT_SENT}");
    }

    /// The job that sends `mail`, as [`AccountMailer::job_of`] gives one. `None` where there is no
    /// queue: [`AccountMailer::send_page_address_changed`] sends it then.
    fn job_of_page_address_changed(&self, _mail: &PageAddressChangedMail) -> Option<JobWithRecord> {
        None
    }
}

/// Keeps every email it is given, for tests and local wiring.
#[cfg(any(test, feature = "testing"))]
#[derive(Debug, Default)]
pub struct InMemoryAccountMailer {
    outbox: Mutex<Vec<AccountMail>>,
    extended_outbox: Mutex<Vec<ExtendedAccountMail>>,
    origins: Mutex<Vec<RequestOriginEmailVars>>,
    security_outbox: Mutex<Vec<AccountSecurityMail>>,
    fail_next_error: Mutex<Option<AccountMailError>>,
    configured: Mutex<Option<bool>>,
}

#[cfg(any(test, feature = "testing"))]
impl InMemoryAccountMailer {
    /// An empty outbox.
    pub fn new() -> Self {
        Self::default()
    }

    /// Every email sent so far, oldest first.
    pub fn sent(&self) -> Vec<AccountMail> {
        self.outbox.lock().clone()
    }

    /// Every extended email sent so far, oldest first.
    pub fn sent_extended(&self) -> Vec<ExtendedAccountMail> {
        self.extended_outbox.lock().clone()
    }

    /// Where each link somebody asked for was asked from, oldest first.
    pub fn origins(&self) -> Vec<RequestOriginEmailVars> {
        self.origins.lock().clone()
    }

    /// Everything owners were told was done with their accounts, oldest first.
    pub fn sent_security(&self) -> Vec<AccountSecurityMail> {
        self.security_outbox.lock().clone()
    }

    /// Causes subsequent [`AccountMailer::try_send`] calls to fail with `error`
    /// (`None` clears the fault injection).
    pub fn set_try_send_error(&self, error: Option<AccountMailError>) {
        *self.fail_next_error.lock() = error;
    }

    /// Overrides the value returned by [`AccountMailer::is_email_configured`].
    pub fn set_configured(&self, configured: Option<bool>) {
        *self.configured.lock() = configured;
    }
}

#[cfg(any(test, feature = "testing"))]
#[async_trait]
impl AccountMailer for InMemoryAccountMailer {
    async fn send(&self, mail: AccountMail) {
        self.outbox.lock().push(mail);
    }

    async fn try_send(&self, mail: AccountMail) -> Result<(), AccountMailError> {
        if let Some(error) = self.fail_next_error.lock().clone() {
            return Err(error);
        }
        self.outbox.lock().push(mail);
        Ok(())
    }

    async fn is_email_configured(&self) -> Option<bool> {
        *self.configured.lock()
    }

    async fn send_extended(&self, mail: ExtendedAccountMail) {
        self.extended_outbox.lock().push(mail);
    }

    async fn send_asked_from(&self, mail: AccountMail, origin: RequestOriginEmailVars) {
        self.origins.lock().push(origin);
        self.send(mail).await;
    }

    async fn try_send_asked_from(
        &self,
        mail: AccountMail,
        origin: RequestOriginEmailVars,
    ) -> Result<(), AccountMailError> {
        if let Some(error) = self.fail_next_error.lock().clone() {
            return Err(error);
        }
        self.origins.lock().push(origin);
        self.outbox.lock().push(mail);
        Ok(())
    }

    async fn send_security(&self, mail: AccountSecurityMail) {
        self.security_outbox.lock().push(mail);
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

    async fn try_send(&self, mail: AccountMail) -> Result<(), AccountMailError> {
        let kind = mail.kind;
        tracing::warn!(?kind, "{NOT_SENT}");
        Err(AccountMailError::NotConfigured)
    }

    async fn is_email_configured(&self) -> Option<bool> {
        Some(false)
    }

    async fn send_extended(&self, mail: ExtendedAccountMail) {
        let kind = mail.kind;
        tracing::warn!(?kind, "{NOT_SENT}");
    }

    async fn send_asked_from(&self, mail: AccountMail, _origin: RequestOriginEmailVars) {
        self.send(mail).await;
    }

    async fn send_security(&self, mail: AccountSecurityMail) {
        tracing::warn!(event = ?mail.event, "{NOT_SENT}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_masked_to_what_its_owner_knows() {
        for (address, masked) in [
            ("rosa@news.example.com", "r•••@n•••.com"),
            ("é@localhost", "é•••@l•••"),
            ("not an address", "•••"),
            ("@example.com", "•••"),
            ("rosa@", "•••"),
        ] {
            assert_eq!(mask_email_address(address), masked, "{address}");
        }
    }

    fn sample_mail() -> AccountMail {
        AccountMail {
            kind: AccountMailKind::ForgotPassword,
            to: "ada@example.com".to_string(),
            subject: "Reset your password".to_string(),
            link: Some(
                "https://oneuptime.example.com/accounts/reset-password/secret-tok".to_string(),
            ),
        }
    }

    #[tokio::test]
    async fn undelivered_mailer_reports_not_configured_and_fails_try_send() {
        let mailer = UndeliveredAccountMailer;
        assert_eq!(mailer.is_email_configured().await, Some(false));
        assert_eq!(
            mailer.try_send(sample_mail()).await,
            Err(AccountMailError::NotConfigured)
        );
    }

    #[tokio::test]
    async fn in_memory_mailer_records_extended_and_supports_try_send_failures() {
        let mailer = InMemoryAccountMailer::new();
        assert_eq!(mailer.is_email_configured().await, None);
        mailer.set_configured(Some(true));
        assert_eq!(mailer.is_email_configured().await, Some(true));

        assert_eq!(mailer.try_send(sample_mail()).await, Ok(()));
        assert_eq!(mailer.sent().len(), 1);

        mailer.set_try_send_error(Some(AccountMailError::DeliveryFailed(
            "SMTP refused".to_string(),
        )));
        assert_eq!(
            mailer.try_send(sample_mail()).await,
            Err(AccountMailError::DeliveryFailed("SMTP refused".to_string()))
        );
        assert_eq!(
            mailer
                .try_send_asked_from(sample_mail(), RequestOriginEmailVars::default())
                .await,
            Err(AccountMailError::DeliveryFailed("SMTP refused".to_string()))
        );
        assert_eq!(mailer.sent().len(), 1);
        assert!(mailer.origins().is_empty());

        mailer.set_try_send_error(None);
        assert_eq!(
            mailer
                .try_send_asked_from(sample_mail(), RequestOriginEmailVars::default())
                .await,
            Ok(())
        );
        assert_eq!(mailer.sent().len(), 2);
        assert_eq!(mailer.origins().len(), 1);

        let ext = ExtendedAccountMail {
            kind: ExtendedAccountMailKind::StatusPagePasswordChanged,
            to: "ada@example.com".to_string(),
            subject: "Password Changed.".to_string(),
            link: Some("https://secret.example/tok".to_string()),
            home_url: Some("https://status.example.com".to_string()),
            resource_name: Some("Acme Status".to_string()),
            project_id: Some("proj-1".to_string()),
            origin: None,
            status_page_delivery: None,
            sso_projects: vec![],
            has_more_sso_projects: false,
            sso_provider: None,
            language: None,
        };
        let debug_text = format!("{ext:?}");
        assert!(!debug_text.contains("secret.example"), "{debug_text}");
        mailer.send_extended(ext).await;
        assert_eq!(mailer.sent_extended().len(), 1);
    }
}
