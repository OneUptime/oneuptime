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
use ou_auth::account_mail::{AccountMail, AccountMailKind, AccountMailer};
use serde_json::{Map, Value};

use crate::email_service::MailService;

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
}

#[async_trait]
impl AccountMailer for NotificationAccountMailer {
    async fn send(&self, mail: AccountMail) {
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
        }
    }
}
