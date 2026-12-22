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
    AccountSecurityMail, ExtendedAccountMail, ExtendedAccountMailKind, PRODUCT_NAME,
};
use ou_auth::request_origin::RequestOriginEmailVars;
use serde_json::{json, Map, Value};

use crate::email_log::EmailAbout;
use crate::email_service::{
    EmailSendError, EmailSendOptions, MailService, EMAIL_SERVER_NOT_FOUND_MESSAGE,
};
use crate::email_settings::SERVER_EMAIL_NOT_SET_UP_MESSAGE;

/// Default link validity in days for `SetPassword` and `CompleteRegistration`.
const DEFAULT_LINK_EXPIRY_DAYS: &str = "7";

/// Default link validity in minutes for `MagicLink` and `StatusPageMagicLink`.
const DEFAULT_MAGIC_LINK_EXPIRY_MINUTES: &str = "15";

/// Default link validity in hours for `ConfirmProjectSsoSignIn`.
const DEFAULT_PROJECT_SSO_CONFIRMATION_HOURS: &str = "24";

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

    /// Maps an [`AccountMail`] to Node's template filename (`EmailTemplateType`)
    /// and its Handlebars variables.
    pub fn template_and_vars(&self, mail: &AccountMail) -> (&'static str, Map<String, Value>) {
        let mut vars = Map::new();
        let home = self.home_url.clone();
        vars.insert("homeUrl".to_string(), Value::String(home.clone()));
        let link = mail.link.as_deref().unwrap_or_default().to_string();

        let template = match mail.kind {
            AccountMailKind::ConfirmProjectSsoSignIn => {
                vars.insert("confirmationUrl".to_string(), Value::String(link));
                vars.insert(
                    "signInSummary".to_string(),
                    Value::String(format!(
                        "Someone just signed in through a project's single sign-on as {}. Before that sign-in can reach your account, we need to know it was you.",
                        mail.to
                    )),
                );
                vars.insert(
                    "expiryNote".to_string(),
                    Value::String(format!(
                        "This link expires in {DEFAULT_PROJECT_SSO_CONFIRMATION_HOURS} hours and can only be used once."
                    )),
                );
                "ConfirmProjectSsoSignIn.hbs"
            }
            AccountMailKind::ForgotPassword => {
                vars.insert("tokenVerifyUrl".to_string(), Value::String(link));
                "ForgotPassword.hbs"
            }
            AccountMailKind::SetPassword => {
                vars.insert("email".to_string(), Value::String(mail.to.clone()));
                vars.insert("tokenVerifyUrl".to_string(), Value::String(link));
                vars.insert(
                    "expiresInDays".to_string(),
                    Value::String(DEFAULT_LINK_EXPIRY_DAYS.to_string()),
                );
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
            AccountMailKind::SignUpWelcome => {
                vars.insert("tokenVerifyUrl".to_string(), Value::String(link));
                "SignupWelcomeEmail.hbs"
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

        (template, vars)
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

/// An email sent: its subject, its template and the template's variables.
type Rendering = (String, &'static str, Map<String, Value>);

impl NotificationAccountMailer {
    /// What tells an account's owner what was done with their account, as Node's
    /// `AuthenticationEmail` and `TwoFactorBackupCodeNotification` word it. A backup code is
    /// never in it.
    pub fn security_rendering(&self, mail: &AccountSecurityMail) -> Rendering {
        let home = &self.home_url;
        let two_factor_page = format!("{home}/dashboard/user-profile/two-factor-auth");
        let mut vars = Map::new();
        let mut set = |name: &str, value: String| {
            vars.insert(name.to_string(), Value::String(value));
        };
        // Handlebars reads a variable that is text as Node's mails write it: `"true"`, or empty.
        let flag = |is_set: bool| if is_set { "true" } else { "" }.to_string();
        let at = mail.origin.requested_at.clone();
        set("homeUrl", home.clone());
        let (subject, template) = match mail.event {
            AccountSecurityEvent::WrongTwoFactorCodes {
                in_a_row,
                is_link_sign_in,
            } => {
                set("enteredAt", at);
                set("wrongCodeCount", in_a_row.to_string());
                set("isMagicLinkSignIn", is_link_sign_in.to_string());
                set(
                    "forgotPasswordUrl",
                    format!("{home}/accounts/forgot-password"),
                );
                (
                    format!("Wrong two factor codes were entered for your {PRODUCT_NAME} account"),
                    "TwoFactorWrongCodes.hbs",
                )
            }
            AccountSecurityEvent::BackupCodeUsed { remaining } => {
                set("usedAt", at);
                set("remainingCodeCount", remaining.to_string());
                set("isLastCode", flag(remaining == 0));
                let is_low = (1..=BACKUP_CODES_RUNNING_LOW_AT).contains(&remaining);
                set("isRunningLow", flag(is_low));
                set("twoFactorAuthUrl", two_factor_page);
                (
                    format!("A backup code was used to sign in to your {PRODUCT_NAME} account"),
                    "TwoFactorBackupCodeUsed.hbs",
                )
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
            AccountSecurityEvent::PasswordChanged => {
                set("homeURL", home.clone());
                set(
                    "forgotPasswordUrl",
                    format!("{home}/accounts/forgot-password"),
                );
                ("Password Changed.".to_string(), "PasswordChanged.hbs")
            }
        };
        insert_origin_vars(&mut vars, &mail.origin);
        (subject, template, vars)
    }

    /// Sends `rendering` of the email `kind` to `to`. A failure is logged, without the link an
    /// email may carry: a link is a credential.
    async fn deliver(&self, kind: &(dyn std::fmt::Debug + Sync), to: &str, rendering: Rendering) {
        let (subject, template, vars) = rendering;
        let sent = self
            .mail_service
            .send_template(to, &subject, template, vars)
            .await;
        if let Err(error) = sent {
            tracing::warn!(?kind, template, %error, "Failed to deliver account email");
        }
    }
}

fn insert_origin_vars(vars: &mut Map<String, Value>, origin: &RequestOriginEmailVars) {
    if !origin.requested_at.is_empty() {
        vars.insert(
            "requestedAt".to_string(),
            Value::String(origin.requested_at.clone()),
        );
    }
    if !origin.request_ip_address.is_empty() {
        vars.insert(
            "requestIpAddress".to_string(),
            Value::String(origin.request_ip_address.clone()),
        );
    }
    if !origin.request_location.is_empty() {
        vars.insert(
            "requestLocation".to_string(),
            Value::String(origin.request_location.clone()),
        );
    }
    if !origin.request_device.is_empty() {
        vars.insert(
            "requestDevice".to_string(),
            Value::String(origin.request_device.clone()),
        );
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
        let (template, vars) = self.template_and_vars(&mail);
        self.deliver(&mail.kind, &mail.to, (mail.subject, template, vars))
            .await;
    }

    async fn send_asked_from(&self, mail: AccountMail, origin: RequestOriginEmailVars) {
        let (template, mut vars) = self.template_and_vars(&mail);
        insert_origin_vars(&mut vars, &origin);
        self.deliver(&mail.kind, &mail.to, (mail.subject, template, vars))
            .await;
    }

    async fn send_security(&self, mail: AccountSecurityMail) {
        self.deliver(&mail.event, &mail.to, self.security_rendering(&mail))
            .await;
    }

    async fn try_send(&self, mail: AccountMail) -> Result<(), AccountMailError> {
        let (template, vars) = self.template_and_vars(&mail);
        if let Err(error) = self
            .mail_service
            .send_template(&mail.to, &mail.subject, template, vars)
            .await
        {
            // Never log `mail.link` (it carries a credential token).
            tracing::warn!(
                kind = ?mail.kind,
                template,
                %error,
                "Failed to deliver account email"
            );
            return Err(map_mail_send_error(error));
        }
        Ok(())
    }

    async fn is_email_configured(&self) -> Option<bool> {
        self.mail_service.is_server_email_configured().await.ok()
    }

    async fn send_extended(&self, mail: ExtendedAccountMail) {
        let (template, vars) = self.extended_template_and_vars(&mail);
        let mut email_server = None;
        let mut about = EmailAbout::default();

        if let Some(delivery) = &mail.status_page_delivery {
            about.status_page_id = Some(delivery.status_page_id.clone());
            if let Some(smtp_id) = delivery.smtp_config_id.as_deref().filter(|s| !s.is_empty()) {
                match self.mail_service.project_smtp_config_server(smtp_id).await {
                    Ok(server) => email_server = server,
                    Err(error) => {
                        tracing::warn!(
                            kind = ?mail.kind,
                            smtp_config_id = smtp_id,
                            %error,
                            "Failed to load custom ProjectSMTPConfig for extended account email; falling back to server email settings"
                        );
                    }
                }
            }
        }

        let options = EmailSendOptions {
            project_id: mail.project_id.clone(),
            email_server,
            timeout: None,
            about,
        };

        if let Err(error) = self
            .mail_service
            .send_template_with_options(&mail.to, &mail.subject, template, vars, &options)
            .await
        {
            // Never log `mail.link` (it carries a credential token).
            tracing::warn!(
                kind = ?mail.kind,
                template,
                %error,
                "Failed to deliver extended account email"
            );
        }
    }
}
