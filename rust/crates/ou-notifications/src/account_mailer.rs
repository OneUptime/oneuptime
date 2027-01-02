//! Real [`AccountMailer`] implementation backed by [`MailService`]: renders
//! Node's Handlebars account email templates (`ForgotPassword.hbs`,
//! `SignupWelcomeEmail.hbs`, `MagicLink.hbs`, and the rest) and delivers them
//! through the server's configured email provider (`GlobalConfig` or
//! `GLOBAL_EMAIL_*` environment variables).
//!
//! Delivery failures are logged without the email's link (which is a
//! credential) and never fail the calling request, matching Node's identity
//! routes.

use async_trait::async_trait;
use ou_auth::account_mail::{
    AccountMail, AccountMailError, AccountMailKind, AccountMailer, AccountSecurityEvent,
    AccountSecurityMail, BackupCodeUse, EmailAddressChanger, ExtendedAccountMail,
    ExtendedAccountMailKind, NewPassword, SignInBegunWith, PRODUCT_NAME,
};
use ou_auth::account_mail::{PageAddressChangedMail, StatusPageEmailDelivery};
use ou_auth::request_origin::RequestOriginEmailVars;
use ou_auth::sso_consent::quoted;
use ou_db_pg::job_with_record::JobWithRecord;
use ou_db_pg::private_user_invitations::PrivateUserAddressChanger;
use ou_i18n::ServerTranslator;
use serde_json::{json, Map, Value};

use crate::email_address::to_email;
use crate::email_service::{
    EmailSendError, EmailSendOptions, MailService, OutgoingEmail, EMAIL_SERVER_NOT_FOUND_MESSAGE,
};
use crate::email_settings::SERVER_EMAIL_NOT_SET_UP_MESSAGE;
use crate::email_templates::{EmailEnvelope, SafeHtml};
use crate::owed_emails::OwedEmail;

/// Default link validity in days for `SetPassword` and `CompleteRegistration`.
const DEFAULT_LINK_EXPIRY_DAYS: &str = "7";

/// Default link validity in minutes for `MagicLink` and `StatusPageMagicLink`.
const DEFAULT_MAGIC_LINK_EXPIRY_MINUTES: &str = "15";

/// Default link validity in hours for `ConfirmProjectSsoSignIn`.
const DEFAULT_PROJECT_SSO_CONFIRMATION_HOURS: &str = "24";

/// What the email that confirms a new account's address tells whoever did not sign up. The
/// address's owner gets it too when somebody else signed up with it.
const NOT_SIGNED_UP_NOTE: &str = "<strong>Didn't sign up?</strong> Ignore this email, and do not click the button. Until this address is confirmed, nobody can sign in to the account.";

/// What the owner of an account on the server at `home` reads once whatever there was to sign in to
/// it with was removed ([`AccountMailKind::SignInSettingsRemoved`]).
fn sign_in_settings_removed(home: &str, new_password: NewPassword) -> SafeHtml {
    let (just, how, removed) = if new_password == NewPassword::JustSet {
        (
            "set a password for",
            " through a link we emailed you",
            "passkeys, security keys, authenticator apps, backup codes and connected MCP clients it had, and signed out every device that was signed in to it",
        )
    } else {
        (
            "signed in to",
            "",
            "password, passkeys, two-factor authentication and connected MCP clients it had, and signed it out everywhere else",
        )
    };
    let message = SafeHtml::new()
        .text(&format!(
            "You just {just} your {PRODUCT_NAME} account{how}, which confirmed that this email address is yours. We have no record that anybody confirmed it before, so somebody else could have set up the account's sign-in settings. We removed any {removed}."
        ))
        .lit("<br/><br/>Phone numbers, webhooks and other notification methods are still there. In each of your projects, look through them in User Settings &gt; Notification Methods, and remove any that you did not add.<br/><br/>");
    let go_on = "You can go on signing in the way you just did.";
    let advice = match new_password {
        NewPassword::JustSet => {
            return message.lit("You can sign in with the password you just set.");
        }
        NewPassword::NotTheirs => return message.lit(go_on),
        NewPassword::IfWanted => " If you want to sign in with a password too, set a new one:",
        NewPassword::Now => " You are a master admin of this server and need a password to get in when single sign-on does not work, so set a new one now:",
    };
    let settings = format!("{home}/accounts/forgot-password");
    message
        .lit(go_on)
        .lit(advice)
        .lit("<br/><br/>")
        .link(&settings, "Set a new password")
}

/// Sends account emails from `ou-auth` and `ou-domain-core` through
/// [`MailService`], rendering Node's Handlebars templates with Node's template
/// variables.
#[derive(Debug, Clone)]
pub struct NotificationAccountMailer {
    mail_service: MailService,
    home_url: String,
}

impl NotificationAccountMailer {
    /// Creates an account mailer delivering through `mail_service`, with
    /// `home_url` as the installation's base URL (e.g. `https://oneuptime.com`).
    pub fn new(mail_service: MailService, home_url: impl Into<String>) -> Self {
        Self {
            mail_service,
            home_url: home_url.into().trim_end_matches('/').to_string(),
        }
    }

    /// Maps an [`AccountMail`] to its [`EmailEnvelope`] (template + Handlebars variables).
    pub fn account_envelope(&self, mail: &AccountMail) -> EmailEnvelope {
        let home = self.home_url.clone();
        let mut vars = Map::new();
        vars.insert("homeUrl".to_string(), Value::String(home.clone()));
        let link = mail.link.as_deref().unwrap_or_default().to_string();

        let template = match mail.kind {
            AccountMailKind::ForgotPassword => {
                vars.insert("tokenVerifyUrl".to_string(), Value::String(link));
                "ForgotPassword.hbs"
            }
            AccountMailKind::SetPassword | AccountMailKind::SetPasswordForExistingAccount => {
                vars.insert("email".to_string(), Value::String(mail.to.clone()));
                vars.insert("tokenVerifyUrl".to_string(), Value::String(link));
                vars.insert(
                    "expiresInDays".to_string(),
                    Value::String(DEFAULT_LINK_EXPIRY_DAYS.to_string()),
                );
                if mail.kind == AccountMailKind::SetPasswordForExistingAccount {
                    vars.insert(
                        "isExistingAccount".to_string(),
                        Value::String("true".to_string()),
                    );
                }
                "SetPassword.hbs"
            }
            AccountMailKind::MagicLink => {
                vars.insert("tokenVerifyUrl".to_string(), Value::String(link));
                vars.insert(
                    "expiresInMinutes".to_string(),
                    Value::String(DEFAULT_MAGIC_LINK_EXPIRY_MINUTES.to_string()),
                );
                "MagicLink.hbs"
            }
            AccountMailKind::SignUpWelcome | AccountMailKind::VerifyEmail => {
                vars.insert("tokenVerifyUrl".to_string(), Value::String(link));
                vars.insert(
                    "ignoreNote".to_string(),
                    Value::String(NOT_SIGNED_UP_NOTE.to_string()),
                );
                if mail.kind == AccountMailKind::VerifyEmail {
                    vars.insert(
                        "isExistingAccount".to_string(),
                        Value::String("true".to_string()),
                    );
                }
                "SignupWelcomeEmail.hbs"
            }
            AccountMailKind::AccountReady { is_master_admin } => {
                vars.insert("dashboardLink".to_string(), Value::String(link));
                if is_master_admin {
                    vars.insert("isMasterAdmin".to_string(), Value::from("true"));
                    let settings = format!("{home}/admin");
                    vars.insert("adminDashboardLink".to_string(), Value::String(settings));
                }
                "SignupAccountReadyEmail.hbs"
            }
            AccountMailKind::AccountAlreadyExists => {
                let sign_in = if link.is_empty() {
                    format!("{home}/accounts/login")
                } else {
                    link
                };
                vars.insert("signInLink".to_string(), Value::String(sign_in));
                vars.insert(
                    "forgotPasswordUrl".to_string(),
                    Value::String(format!("{home}/accounts/forgot-password")),
                );
                vars.insert("homeURL".to_string(), Value::String(home));
                "AccountAlreadyExists.hbs"
            }
            AccountMailKind::CompleteRegistration => {
                vars.insert("registrationLink".to_string(), Value::String(link));
                vars.insert(
                    "expiryNote".to_string(),
                    Value::String(format!(
                        "<strong>Note:</strong> This link expires in {DEFAULT_LINK_EXPIRY_DAYS} days, and can only be used once."
                    )),
                );
                "CompleteRegistration.hbs"
            }
            AccountMailKind::EmailVerified => "EmailVerified.hbs",
            AccountMailKind::SignUpPasswordRemoved => {
                let new_password = format!("{home}/accounts/forgot-password");
                let message = SafeHtml::new()
                    .text(&format!(
                        "You just signed in to your {PRODUCT_NAME} account, which confirmed that this email address is yours. The account had a password already. It was set while nobody had confirmed the address, so we cannot tell whether you chose it or somebody else did. We removed it, and nobody can sign in with it any more."
                    ))
                    .lit("<br/><br/>You can go on signing in the way you just did. If you want to sign in with a password too, set a new one:<br/><br/>")
                    .link(&new_password, "Set a new password");
                let mut envelope = EmailEnvelope::simple_message(&mail.subject, &message);
                envelope
                    .vars
                    .insert("homeUrl".to_string(), Value::String(home));
                return envelope;
            }
            AccountMailKind::SignInSettingsRemoved { new_password } => {
                let message = sign_in_settings_removed(&home, new_password);
                let mut envelope = EmailEnvelope::simple_message(&mail.subject, &message);
                envelope
                    .vars
                    .insert("homeUrl".to_string(), Value::String(home));
                return envelope;
            }
            AccountMailKind::StatusPageForgotPassword => {
                vars.insert("tokenVerifyUrl".to_string(), Value::String(link));
                let name = mail
                    .subject
                    .strip_prefix("Password Reset Request for ")
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Status Page");
                vars.insert(
                    "statusPageName".to_string(),
                    Value::String(name.to_string()),
                );
                "StatusPageForgotPassword.hbs"
            }
            AccountMailKind::StatusPageMagicLink => {
                vars.insert("tokenVerifyUrl".to_string(), Value::String(link));
                let name = mail
                    .subject
                    .strip_prefix("Sign in to ")
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Status Page");
                vars.insert(
                    "statusPageName".to_string(),
                    Value::String(name.to_string()),
                );
                vars.insert(
                    "expiresInMinutes".to_string(),
                    Value::String(DEFAULT_MAGIC_LINK_EXPIRY_MINUTES.to_string()),
                );
                "StatusPageMagicLink.hbs"
            }
            AccountMailKind::PrivateUserForgotPassword => {
                vars.insert("tokenVerifyUrl".to_string(), Value::String(link));
                let name = mail
                    .subject
                    .strip_prefix("Password Reset Request for ")
                    .filter(|s| !s.is_empty())
                    .unwrap_or("OneUptime");
                vars.insert("resourceName".to_string(), Value::String(name.to_string()));
                "PrivateUserForgotPassword.hbs"
            }
        };

        EmailEnvelope {
            subject: mail.subject.clone(),
            template_type: Some(template.to_string()),
            vars,
            ..EmailEnvelope::default()
        }
    }

    /// Maps an [`ExtendedAccountMail`] to Node's template filename (`EmailTemplateType`)
    /// and its Handlebars variables, including request origin detail card variables,
    /// status page logo URL, and SSO project sign-in links.
    pub fn extended_template_and_vars(
        &self,
        mail: &ExtendedAccountMail,
    ) -> (&'static str, Map<String, Value>) {
        let mut vars = Map::new();
        let home = mail
            .home_url
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&self.home_url)
            .to_string();
        vars.insert("homeUrl".to_string(), Value::String(home.clone()));
        vars.insert("homeURL".to_string(), Value::String(home.clone()));
        let link = mail.link.as_deref().unwrap_or_default().to_string();

        if let Some(delivery) = &mail.status_page_delivery {
            if let Some(logo_url) = delivery.logo_url.as_deref().filter(|s| !s.is_empty()) {
                vars.insert("logoUrl".to_string(), Value::String(logo_url.to_string()));
            }
            vars.insert("statusPageUrl".to_string(), Value::String(home.clone()));
        }

        if let Some(origin) = &mail.origin {
            insert_origin_vars(&mut vars, origin);
        }

        let template = match mail.kind {
            ExtendedAccountMailKind::StatusPagePasswordChanged => {
                let name = mail
                    .resource_name
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Status Page");
                vars.insert(
                    "statusPageName".to_string(),
                    Value::String(name.to_string()),
                );
                "StatusPagePasswordChanged.hbs"
            }
            ExtendedAccountMailKind::PrivateUserPasswordChanged => {
                let name = mail
                    .resource_name
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("OneUptime");
                vars.insert("resourceName".to_string(), Value::String(name.to_string()));
                "PrivateUserPasswordChanged.hbs"
            }
            ExtendedAccountMailKind::StatusPageForgotPassword => {
                let name = mail
                    .resource_name
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        mail.subject
                            .strip_prefix("Password Reset Request for ")
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("Status Page");
                vars.insert(
                    "statusPageName".to_string(),
                    Value::String(name.to_string()),
                );
                vars.insert("tokenVerifyUrl".to_string(), Value::String(link));
                "StatusPageForgotPassword.hbs"
            }
            ExtendedAccountMailKind::StatusPageMagicLink => {
                let name = mail
                    .resource_name
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        mail.subject
                            .strip_prefix("Sign in to ")
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("Status Page");
                vars.insert(
                    "statusPageName".to_string(),
                    Value::String(name.to_string()),
                );
                vars.insert("tokenVerifyUrl".to_string(), Value::String(link));
                vars.insert(
                    "expiresInMinutes".to_string(),
                    Value::String(DEFAULT_MAGIC_LINK_EXPIRY_MINUTES.to_string()),
                );
                "StatusPageMagicLink.hbs"
            }
            ExtendedAccountMailKind::PrivateUserForgotPassword => {
                let name = mail
                    .resource_name
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or_else(|| {
                        mail.subject
                            .strip_prefix("Password Reset Request for ")
                            .filter(|s| !s.is_empty())
                    })
                    .unwrap_or("OneUptime");
                vars.insert("resourceName".to_string(), Value::String(name.to_string()));
                vars.insert("tokenVerifyUrl".to_string(), Value::String(link));
                "PrivateUserForgotPassword.hbs"
            }
            ExtendedAccountMailKind::StatusPageInvitation => {
                let name = mail
                    .resource_name
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Status Page");
                vars.insert(
                    "statusPageName".to_string(),
                    Value::String(name.to_string()),
                );
                vars.insert("tokenVerifyUrl".to_string(), Value::String(link));
                "StatusPageWelcomeEmail.hbs"
            }
            ExtendedAccountMailKind::PrivateUserInvitation => {
                let name = mail
                    .resource_name
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .unwrap_or("OneUptime");
                vars.insert("resourceName".to_string(), Value::String(name.to_string()));
                vars.insert("tokenVerifyUrl".to_string(), Value::String(link));
                "PrivateUserInvitation.hbs"
            }
            ExtendedAccountMailKind::ConfirmProjectSsoSignIn => {
                let ask = format!("Before that sign-in can reach your {PRODUCT_NAME} account, we need to know it was you.");
                let expiry = format!("This link expires in {DEFAULT_PROJECT_SSO_CONFIRMATION_HOURS} hours and can only be used once.");
                insert_sso_confirmation(&mut vars, mail, ask, expiry);
                "ConfirmProjectSsoSignIn.hbs"
            }
            ExtendedAccountMailKind::ConfirmProjectSsoNewAccount => {
                let ask = format!("No {PRODUCT_NAME} account uses this address yet: if it was you, confirm, and one is set up for you and signed in through it.");
                let expiry =
                    format!("This link expires in {DEFAULT_PROJECT_SSO_CONFIRMATION_HOURS} hours.");
                insert_sso_confirmation(&mut vars, mail, ask, expiry);
                "ConfirmProjectSsoSignIn.hbs"
            }
            ExtendedAccountMailKind::SsoSignInLinks => {
                let projects: Vec<Value> = mail
                    .sso_projects
                    .iter()
                    .map(|p| {
                        json!({
                            "projectName": p.project_name,
                            "signInUrl": p.sign_in_url,
                        })
                    })
                    .collect();
                vars.insert("productName".to_string(), Value::from(PRODUCT_NAME));
                vars.insert("projects".to_string(), Value::Array(projects));
                vars.insert(
                    "hasMoreProjects".to_string(),
                    Value::Bool(mail.has_more_sso_projects),
                );
                "SsoSignInLinks.hbs"
            }
        };

        (template, vars)
    }
}

/// Fewer unused backup codes than this is running low (`BACKUP_CODES_RUNNING_LOW_AT`).
const BACKUP_CODES_RUNNING_LOW_AT: usize = 3;

impl NotificationAccountMailer {
    /// What tells an account's owner what was done with their account, as Node's
    /// `AuthenticationEmail`, `TwoFactorBackupCodeNotification` and `EmailAddressChangedNotice`
    /// word it. A backup code is never in it, nor the address an account moved to whole.
    pub fn security_email(&self, mail: &AccountSecurityMail) -> OutgoingEmail {
        let home = &self.home_url;
        let two_factor_page = format!("{home}/dashboard/user-profile/two-factor-auth");
        let new_password_page = format!("{home}/accounts/forgot-password");
        let mut vars = Map::new();
        let mut set = |name: &str, value: String| {
            vars.insert(name.to_string(), Value::String(value));
        };
        // Handlebars reads a variable that is text as Node's mails write it: `"true"`, or empty.
        let flag = |is_set: bool| if is_set { "true" } else { "" }.to_string();
        let at = mail.origin.requested_at.clone();
        // A subject in the reader's language, with `{{product}}` for the product's name.
        let in_language = |subject: &str| {
            ServerTranslator::plain(mail.language.as_deref())
                .translate_template(subject, &[("product", PRODUCT_NAME)])
        };
        set("homeUrl", home.clone());
        // Where a server admin or an identity provider wrote from is nobody's business in the
        // email: only the account's own change says from where.
        let mut says_from_where = true;
        let (subject, template) = match &mail.event {
            AccountSecurityEvent::WrongTwoFactorCodes {
                in_a_row,
                begun_with,
            } => {
                set("enteredAt", at);
                set("wrongCodeCount", in_a_row.to_string());
                let is_link_sign_in = *begun_with == SignInBegunWith::EmailedLink;
                set("isMagicLinkSignIn", is_link_sign_in.to_string());
                if let SignInBegunWith::ProjectSso {
                    provider,
                    project_name,
                    is_managed,
                } = begun_with
                {
                    let project = quoted(project_name);
                    set("ssoSignInSummary", format!("Someone signed in as you through {provider}, a single sign-on provider of the {PRODUCT_NAME} project {project}, then entered wrong codes at the second step of signing in."));
                    set("isManagedBySso", flag(*is_managed));
                }
                set("forgotPasswordUrl", new_password_page);
                (
                    format!("Wrong two factor codes were entered for your {PRODUCT_NAME} account"),
                    "TwoFactorWrongCodes.hbs",
                )
            }
            AccountSecurityEvent::BackupCodeUsed {
                remaining,
                used_for,
            } => {
                let to_confirm = *used_for == BackupCodeUse::ConfirmItsYou;
                set("usedAt", at);
                set("usedToConfirmItsYou", flag(to_confirm));
                set("remainingCodeCount", remaining.to_string());
                set("isLastCode", flag(*remaining == 0));
                let is_low = (1..=BACKUP_CODES_RUNNING_LOW_AT).contains(remaining);
                set("isRunningLow", flag(is_low));
                set("twoFactorAuthUrl", two_factor_page);
                let subject = if to_confirm {
                    "A backup code was used to confirm it's you in your {{product}} account"
                } else {
                    "A backup code was used to sign in to your {{product}} account"
                };
                (in_language(subject), "TwoFactorBackupCodeUsed.hbs")
            }
            AccountSecurityEvent::BackupCodesCreated { count } => {
                set("generatedAt", at);
                set("newCodeCount", count.to_string());
                set("twoFactorAuthUrl", two_factor_page);
                (
                    format!("Backup codes were created for your {PRODUCT_NAME} account"),
                    "TwoFactorBackupCodesCreated.hbs",
                )
            }
            AccountSecurityEvent::BackupCodesReplaced { count } => {
                set("generatedAt", at);
                set("newCodeCount", count.to_string());
                set("twoFactorAuthUrl", two_factor_page);
                (
                    format!("Your {PRODUCT_NAME} two factor backup codes were replaced"),
                    "TwoFactorBackupCodesRegenerated.hbs",
                )
            }
            AccountSecurityEvent::PasswordChanged
            | AccountSecurityEvent::PasswordChangedByAdmin => {
                set("homeURL", home.clone());
                set("forgotPasswordUrl", new_password_page);
                if mail.event == AccountSecurityEvent::PasswordChangedByAdmin {
                    set("changedByAdmin", "true".to_string());
                }
                ("Password Changed.".to_string(), "PasswordChanged.hbs")
            }
            AccountSecurityEvent::EmailAddressChanged {
                changed_by,
                masked_address,
            } => {
                set("homeURL", home.clone());
                set("productName", PRODUCT_NAME.to_string());
                set("changedAt", at);
                set("newEmailAddress", masked_address.clone());
                set(changed_by.variable(), flag(true));
                says_from_where = *changed_by == EmailAddressChanger::AccountOwner;
                let subject = in_language("Your {{product}} email address was changed");
                (subject, "EmailAddressChanged.hbs")
            }
            AccountSecurityEvent::NewSignIn => {
                set("signedInAt", at);
                set("forgotPasswordUrl", new_password_page);
                let subject = in_language("New sign-in to your {{product}} account");
                (subject, "NewSignIn.hbs")
            }
            AccountSecurityEvent::SessionSignedOut { has_password } => {
                set("homeURL", home.clone());
                set("signedOutAt", at);
                set("hasPassword", flag(*has_password));
                set("forgotPasswordUrl", new_password_page);
                let subject = in_language("A session of your {{product}} account was signed out");
                (subject, "ReauthenticationSignedOut.hbs")
            }
        };
        if says_from_where {
            insert_origin_vars(&mut vars, &mail.origin);
        }
        OutgoingEmail {
            to_email: mail.to.clone(),
            envelope: EmailEnvelope {
                subject,
                is_subject_literal: true,
                template_type: Some(template.to_string()),
                vars,
                language: mail.language.clone(),
                ..EmailEnvelope::default()
            },
            ..OutgoingEmail::default()
        }
    }

    /// What `mail` says, in its template, to an address as a mail server takes it.
    fn extended_email(&self, mail: &ExtendedAccountMail) -> OutgoingEmail {
        let (template, vars) = self.extended_template_and_vars(mail);
        OutgoingEmail {
            to_email: to_email(&mail.to).unwrap_or_else(|_| mail.to.clone()),
            envelope: EmailEnvelope {
                subject: mail.subject.clone(),
                is_subject_literal: true,
                template_type: Some(template.to_string()),
                vars,
                language: mail.language.clone(),
                ..EmailEnvelope::default()
            },
            ..OutgoingEmail::default()
        }
    }

    /// The job that sends `email` of `project_id`, one of a status page's as [`Self::send_options`]
    /// has it sent: the page's own mail server is read when it is.
    fn owed_job(
        &self,
        email: OutgoingEmail,
        project_id: Option<String>,
        page: Option<&StatusPageEmailDelivery>,
    ) -> Option<JobWithRecord> {
        let smtp_config_id = page.and_then(|page| page.smtp_config_id.clone());
        self.mail_service.job_of_owed(&OwedEmail {
            project_id,
            status_page_id: page.map(|page| page.status_page_id.clone()),
            smtp_config_id: smtp_config_id.filter(|id| !id.is_empty()),
            ..OwedEmail::new(email.to_email, email.envelope)
        })
    }

    /// What an email of `project_id` is sent with: one of a status page's goes through the page's
    /// own mail server, when it has one that can be read, and is kept as the page's.
    async fn send_options(
        &self,
        project_id: Option<String>,
        page: Option<&StatusPageEmailDelivery>,
    ) -> EmailSendOptions {
        let mut options = EmailSendOptions {
            project_id,
            ..EmailSendOptions::default()
        };
        let Some(page) = page else {
            return options;
        };
        options.about.status_page_id = Some(page.status_page_id.clone());
        if let Some(smtp_id) = page.smtp_config_id.as_deref().filter(|id| !id.is_empty()) {
            match self.mail_service.project_smtp_config_server(smtp_id).await {
                Ok(server) => options.email_server = server,
                Err(error) => {
                    tracing::warn!(
                        status_page_id = %page.status_page_id,
                        smtp_config_id = smtp_id,
                        %error,
                        "A status page's own mail server could not be read, so its email goes through the server's"
                    );
                }
            }
        }
        options
    }

    /// Sends the email `mail` with its `envelope`. A failure is logged, without the link
    /// it may carry: a link is a credential.
    async fn deliver(&self, mail: &AccountMail, envelope: EmailEnvelope) {
        let _ = self.try_deliver(mail, envelope).await;
    }

    /// Sends the email `mail` with its `envelope`, logging failures without
    /// the credential link and returning the delivery error to the caller.
    async fn try_deliver(
        &self,
        mail: &AccountMail,
        envelope: EmailEnvelope,
    ) -> Result<(), AccountMailError> {
        let template = envelope.template_type.clone().unwrap_or_default();
        let email = OutgoingEmail {
            to_email: mail.to.clone(),
            envelope,
            ..OutgoingEmail::default()
        };
        if let Err(error) = self
            .mail_service
            .send(&email, &EmailSendOptions::default())
            .await
        {
            // Never log `mail.link` (it carries a credential token).
            tracing::warn!(
                kind = ?mail.kind,
                %template,
                %error,
                "Failed to deliver account email"
            );
            return Err(map_mail_send_error(error));
        }
        Ok(())
    }
}

/// What the email that asks to confirm a project's single sign-on says: which provider of which
/// project just signed the address in, `ask`, and until when its link works. The project's admins
/// choose both names, and the template prints the sentence as text.
fn insert_sso_confirmation(
    vars: &mut Map<String, Value>,
    mail: &ExtendedAccountMail,
    ask: String,
    expiry: String,
) {
    let project = quoted(mail.resource_name.as_deref().unwrap_or_default());
    let provider = mail.sso_provider.as_deref().unwrap_or_default();
    let summary = format!(
        "Someone just signed in through {provider}, a single sign-on provider of the {PRODUCT_NAME} project {project}, as {}. {ask}",
        mail.to
    );
    let link = mail.link.clone().unwrap_or_default();
    vars.insert("confirmationUrl".to_string(), Value::String(link));
    vars.insert("signInSummary".to_string(), Value::String(summary));
    vars.insert("expiryNote".to_string(), Value::String(expiry));
}

fn insert_origin_vars(vars: &mut Map<String, Value>, origin: &RequestOriginEmailVars) {
    vars.extend(
        origin
            .vars()
            .map(|(name, value)| (name.to_string(), Value::from(value))),
    );
}

/// What tells a status page's private user, at the address they had, that it was changed, as Node's
/// `PrivateUserEmailAddressChangedEmail` words it.
fn page_address_changed_email(mail: &PageAddressChangedMail) -> OutgoingEmail {
    let changed_by = match mail.changed_by {
        PrivateUserAddressChanger::StatusPageTeam => "changedByStatusPageTeam",
        PrivateUserAddressChanger::IdentityProvider => "changedByIdentityProvider",
        PrivateUserAddressChanger::OneUptime => "changedByOneUptime",
    };
    let vars = [
        ("homeUrl", mail.page_url.as_str()),
        ("homeURL", mail.page_url.as_str()),
        ("logoUrl", mail.delivery.logo_url.as_deref().unwrap_or("")),
        ("statusPageName", mail.page_name.as_str()),
        ("changedAt", mail.changed_at.as_str()),
        ("newEmailAddress", mail.masked_address.as_str()),
        (changed_by, "true"),
    ];
    let subject = ServerTranslator::plain(mail.language.as_deref()).translate_template(
        "Your email address for {{statusPage}} was changed",
        &[("statusPage", mail.page_name.as_str())],
    );
    OutgoingEmail {
        to_email: mail.to.clone(),
        envelope: EmailEnvelope {
            subject,
            is_subject_literal: true,
            template_type: Some("StatusPagePrivateUserEmailAddressChanged.hbs".to_string()),
            vars: vars
                .into_iter()
                .map(|(name, value)| (name.to_string(), Value::from(value)))
                .collect(),
            language: mail.language.clone(),
            ..EmailEnvelope::default()
        },
        ..OutgoingEmail::default()
    }
}

fn map_mail_send_error(error: EmailSendError) -> AccountMailError {
    match &error {
        EmailSendError::BadData(msg)
            if msg == SERVER_EMAIL_NOT_SET_UP_MESSAGE || msg == EMAIL_SERVER_NOT_FOUND_MESSAGE =>
        {
            AccountMailError::NotConfigured
        }
        _ => AccountMailError::DeliveryFailed(error.to_string()),
    }
}

#[async_trait]
impl AccountMailer for NotificationAccountMailer {
    async fn send(&self, mail: AccountMail) {
        let envelope = self.account_envelope(&mail);
        self.deliver(&mail, envelope).await;
    }

    async fn send_asked_from(&self, mail: AccountMail, origin: RequestOriginEmailVars) {
        let mut envelope = self.account_envelope(&mail);
        insert_origin_vars(&mut envelope.vars, &origin);
        self.deliver(&mail, envelope).await;
    }

    async fn try_send_asked_from(
        &self,
        mail: AccountMail,
        origin: RequestOriginEmailVars,
    ) -> Result<(), AccountMailError> {
        let mut envelope = self.account_envelope(&mail);
        insert_origin_vars(&mut envelope.vars, &origin);
        self.try_deliver(&mail, envelope).await
    }

    async fn send_security(&self, mail: AccountSecurityMail) {
        let OutgoingEmail {
            to_email, envelope, ..
        } = self.security_email(&mail);
        let email = OwedEmail::new(to_email, envelope);
        self.mail_service.send_or_owe(&email).await;
    }

    fn job_of(&self, mail: &AccountSecurityMail) -> Option<JobWithRecord> {
        let OutgoingEmail {
            to_email, envelope, ..
        } = self.security_email(mail);
        let email = OwedEmail::new(to_email, envelope);
        self.mail_service.job_of_owed(&email)
    }

    async fn try_send(&self, mail: AccountMail) -> Result<(), AccountMailError> {
        let envelope = self.account_envelope(&mail);
        self.try_deliver(&mail, envelope).await
    }

    async fn is_email_configured(&self) -> Option<bool> {
        self.mail_service.is_server_email_configured().await.ok()
    }

    async fn send_extended(&self, mail: ExtendedAccountMail) {
        let email = self.extended_email(&mail);
        let options = self
            .send_options(mail.project_id.clone(), mail.status_page_delivery.as_ref())
            .await;
        if let Err(error) = self.mail_service.send(&email, &options).await {
            // Never log `mail.link` (it carries a credential token).
            tracing::warn!(
                kind = ?mail.kind,
                template = email.envelope.template_type.as_deref().unwrap_or_default(),
                %error,
                "Failed to deliver extended account email"
            );
        }
    }

    fn job_of_extended(&self, mail: &ExtendedAccountMail) -> Option<JobWithRecord> {
        self.owed_job(
            self.extended_email(mail),
            mail.project_id.clone(),
            mail.status_page_delivery.as_ref(),
        )
    }

    async fn send_page_address_changed(&self, mail: PageAddressChangedMail) {
        let email = page_address_changed_email(&mail);
        let project_id = Some(mail.project_id);
        let options = self.send_options(project_id, Some(&mail.delivery)).await;
        if let Err(error) = self.mail_service.send(&email, &options).await {
            tracing::warn!(private_user_id = %mail.private_user_id, %error, "A status page's private user was not told that their address was changed.");
        }
    }

    fn job_of_page_address_changed(&self, mail: &PageAddressChangedMail) -> Option<JobWithRecord> {
        let email = page_address_changed_email(mail);
        self.owed_job(email, Some(mail.project_id.clone()), Some(&mail.delivery))
    }
}
