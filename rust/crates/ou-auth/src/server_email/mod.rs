//! The settings the server sends its own email with: the `GLOBAL_EMAIL_` environment variables once
//! `GLOBAL_EMAIL_SERVER_TYPE` is set, else what is saved in `GlobalConfig`. Everything that sends
//! with them, and everything that asks whether the server can send, reads them here.

mod environment;

pub use environment::{
    either_of, is_aws_region, is_mailgun_domain, is_valid_email, listed,
    read_server_email_environment, server_email_environment, server_email_environment_answer,
    ServerEmailEnvironmentReading,
};

use std::fmt;

use serde_json::{Map, Value};

use crate::server_sending::ServerEmailConfig;

/// What comes before what is wrong with the `GLOBAL_EMAIL_` environment variables
/// (`SERVER_EMAIL_ENVIRONMENT_PROBLEM`).
pub const SERVER_EMAIL_ENVIRONMENT_PROBLEM: &str =
    "The email settings set by environment variables cannot send:";

/// How the server sends its own email (`GlobalConfig`'s `EmailServerType`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum EmailServerType {
    /// `Custom SMTP`: a mail server, or Microsoft Graph.
    CustomSmtp,
    /// `Sendgrid`.
    Sendgrid,
    /// `Amazon SES`.
    AmazonSes,
    /// `Mailgun`.
    Mailgun,
    /// `Postmark`.
    Postmark,
    /// `Resend`.
    Resend,
}

impl EmailServerType {
    /// Every type, in the order `GLOBAL_EMAIL_SERVER_TYPE` lists them
    /// (`SERVER_EMAIL_SERVER_TYPE_VALUES`).
    pub const ALL: [Self; 6] = [
        Self::CustomSmtp,
        Self::Sendgrid,
        Self::AmazonSes,
        Self::Mailgun,
        Self::Postmark,
        Self::Resend,
    ];

    /// As the `emailServerType` column keeps it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::CustomSmtp => "Custom SMTP",
            Self::Sendgrid => "Sendgrid",
            Self::AmazonSes => "Amazon SES",
            Self::Mailgun => "Mailgun",
            Self::Postmark => "Postmark",
            Self::Resend => "Resend",
        }
    }

    /// As `GLOBAL_EMAIL_SERVER_TYPE` writes it.
    pub fn environment_value(self) -> &'static str {
        match self {
            Self::CustomSmtp => "custom-smtp",
            Self::Sendgrid => "sendgrid",
            Self::AmazonSes => "amazon-ses",
            Self::Mailgun => "mailgun",
            Self::Postmark => "postmark",
            Self::Resend => "resend",
        }
    }

    /// The type a saved column names, written exactly as Node writes it.
    pub fn from_saved(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }
}

/// `SMTPAuthenticationType`'s values, as Node writes them.
pub const SMTP_AUTH_USERNAME_AND_PASSWORD: &str = "Username and Password";
/// `SMTPAuthenticationType.OAuth`.
pub const SMTP_AUTH_OAUTH: &str = "OAuth";
/// `SMTPAuthenticationType.None`.
pub const SMTP_AUTH_NONE: &str = "None";

/// `OAuthProviderType.ClientCredentials`.
pub const OAUTH_CLIENT_CREDENTIALS: &str = "Client Credentials";
/// `OAuthProviderType.JWTBearer`.
pub const OAUTH_JWT_BEARER: &str = "JWT Bearer";

/// `AmazonSesAuthenticationType.AccessKey`.
pub const AMAZON_SES_ACCESS_KEY: &str = "Access Key";
/// `AmazonSesAuthenticationType.ServerIamRole`.
pub const AMAZON_SES_SERVER_IAM_ROLE: &str = "Server IAM Role";

/// The server's email settings: the email columns of the `GlobalConfig` row, or what
/// the `GLOBAL_EMAIL_` variables set in their place (`ServerEmailSettings`). Each is
/// as stored; `None` where nothing is.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct ServerEmailSettings {
    pub email_server_type: Option<String>,
    pub is_smtp_secure: Option<bool>,
    pub smtp_transport_type: Option<String>,
    pub smtp_auth_type: Option<String>,
    pub smtp_host: Option<String>,
    pub smtp_port: Option<u16>,
    /// Out-of-range `smtpPort` saved in `GlobalConfig` (outside `0..=65535`), kept so email logs
    /// can name the invalid port instead of saying the server has no email set up (#21688).
    pub invalid_smtp_port: Option<i64>,
    pub smtp_username: Option<String>,
    pub smtp_password: Option<String>,
    pub smtp_from_email: Option<String>,
    pub smtp_from_name: Option<String>,
    pub smtp_client_id: Option<String>,
    pub smtp_client_secret: Option<String>,
    pub smtp_token_url: Option<String>,
    pub smtp_scope: Option<String>,
    pub smtp_oauth_provider_type: Option<String>,
    pub sendgrid_api_key: Option<String>,
    pub sendgrid_from_email: Option<String>,
    pub sendgrid_from_name: Option<String>,
    pub amazon_ses_authentication_type: Option<String>,
    pub amazon_ses_access_key_id: Option<String>,
    pub amazon_ses_secret_access_key: Option<String>,
    pub amazon_ses_region: Option<String>,
    pub amazon_ses_from_email: Option<String>,
    pub amazon_ses_from_name: Option<String>,
    pub mailgun_api_key: Option<String>,
    pub mailgun_domain: Option<String>,
    pub mailgun_region: Option<String>,
    pub mailgun_from_email: Option<String>,
    pub mailgun_from_name: Option<String>,
    pub postmark_server_token: Option<String>,
    pub postmark_from_email: Option<String>,
    pub postmark_from_name: Option<String>,
    pub resend_api_key: Option<String>,
    pub resend_from_email: Option<String>,
    pub resend_from_name: Option<String>,
}

/// A secret's place in a `Debug` line: whether it is set, never what it is.
pub fn secret(value: &Option<String>) -> &'static str {
    if value.is_some() {
        "<redacted>"
    } else {
        "<none>"
    }
}

impl fmt::Debug for ServerEmailSettings {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerEmailSettings")
            .field("email_server_type", &self.email_server_type)
            .field("is_smtp_secure", &self.is_smtp_secure)
            .field("smtp_transport_type", &self.smtp_transport_type)
            .field("smtp_auth_type", &self.smtp_auth_type)
            .field("smtp_host", &self.smtp_host)
            .field("smtp_port", &self.smtp_port)
            .field("invalid_smtp_port", &self.invalid_smtp_port)
            .field("smtp_username", &self.smtp_username)
            .field("smtp_password", &secret(&self.smtp_password))
            .field("smtp_from_email", &self.smtp_from_email)
            .field("smtp_from_name", &self.smtp_from_name)
            .field("smtp_client_id", &self.smtp_client_id)
            .field("smtp_client_secret", &secret(&self.smtp_client_secret))
            .field("smtp_token_url", &self.smtp_token_url)
            .field("smtp_scope", &self.smtp_scope)
            .field("smtp_oauth_provider_type", &self.smtp_oauth_provider_type)
            .field("sendgrid_api_key", &secret(&self.sendgrid_api_key))
            .field("sendgrid_from_email", &self.sendgrid_from_email)
            .field("sendgrid_from_name", &self.sendgrid_from_name)
            .field(
                "amazon_ses_authentication_type",
                &self.amazon_ses_authentication_type,
            )
            .field("amazon_ses_access_key_id", &self.amazon_ses_access_key_id)
            .field(
                "amazon_ses_secret_access_key",
                &secret(&self.amazon_ses_secret_access_key),
            )
            .field("amazon_ses_region", &self.amazon_ses_region)
            .field("amazon_ses_from_email", &self.amazon_ses_from_email)
            .field("amazon_ses_from_name", &self.amazon_ses_from_name)
            .field("mailgun_api_key", &secret(&self.mailgun_api_key))
            .field("mailgun_domain", &self.mailgun_domain)
            .field("mailgun_region", &self.mailgun_region)
            .field("mailgun_from_email", &self.mailgun_from_email)
            .field("mailgun_from_name", &self.mailgun_from_name)
            .field(
                "postmark_server_token",
                &secret(&self.postmark_server_token),
            )
            .field("postmark_from_email", &self.postmark_from_email)
            .field("postmark_from_name", &self.postmark_from_name)
            .field("resend_api_key", &secret(&self.resend_api_key))
            .field("resend_from_email", &self.resend_from_email)
            .field("resend_from_name", &self.resend_from_name)
            .finish()
    }
}

impl ServerEmailSettings {
    /// The email columns of a `GlobalConfig` row as the database hands them over,
    /// the port a number and `isSMTPSecure` a boolean; a column that holds nothing,
    /// or what its type cannot be, is `None`.
    pub fn from_saved_row(row: &Map<String, Value>) -> Self {
        let text = |name: &str| row.get(name).and_then(Value::as_str).map(str::to_string);
        let raw_port = row.get("smtpPort").and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_u64().and_then(|u| i64::try_from(u).ok()))
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        });
        let (smtp_port, invalid_smtp_port) = match raw_port {
            Some(port) => match u16::try_from(port) {
                Ok(valid) => (Some(valid), None),
                Err(_) => (None, Some(port)),
            },
            None => (None, None),
        };
        Self {
            email_server_type: text("emailServerType"),
            is_smtp_secure: row.get("isSMTPSecure").and_then(Value::as_bool),
            smtp_transport_type: text("smtpTransportType"),
            smtp_auth_type: text("smtpAuthType"),
            smtp_host: text("smtpHost"),
            smtp_port,
            invalid_smtp_port,
            smtp_username: text("smtpUsername"),
            smtp_password: text("smtpPassword"),
            smtp_from_email: text("smtpFromEmail"),
            smtp_from_name: text("smtpFromName"),
            smtp_client_id: text("smtpClientId"),
            smtp_client_secret: text("smtpClientSecret"),
            smtp_token_url: text("smtpTokenUrl"),
            smtp_scope: text("smtpScope"),
            smtp_oauth_provider_type: text("smtpOAuthProviderType"),
            sendgrid_api_key: text("sendgridApiKey"),
            sendgrid_from_email: text("sendgridFromEmail"),
            sendgrid_from_name: text("sendgridFromName"),
            amazon_ses_authentication_type: text("amazonSesAuthenticationType"),
            amazon_ses_access_key_id: text("amazonSesAccessKeyId"),
            amazon_ses_secret_access_key: text("amazonSesSecretAccessKey"),
            amazon_ses_region: text("amazonSesRegion"),
            amazon_ses_from_email: text("amazonSesFromEmail"),
            amazon_ses_from_name: text("amazonSesFromName"),
            mailgun_api_key: text("mailgunApiKey"),
            mailgun_domain: text("mailgunDomain"),
            mailgun_region: text("mailgunRegion"),
            mailgun_from_email: text("mailgunFromEmail"),
            mailgun_from_name: text("mailgunFromName"),
            postmark_server_token: text("postmarkServerToken"),
            postmark_from_email: text("postmarkFromEmail"),
            postmark_from_name: text("postmarkFromName"),
            resend_api_key: text("resendApiKey"),
            resend_from_email: text("resendFromEmail"),
            resend_from_name: text("resendFromName"),
        }
    }
}

impl From<&ServerEmailSettings> for ServerEmailConfig {
    fn from(settings: &ServerEmailSettings) -> Self {
        let settings = settings.clone();
        Self {
            email_server_type: settings.email_server_type,
            smtp_transport_type: settings.smtp_transport_type,
            smtp_auth_type: settings.smtp_auth_type,
            smtp_host: settings.smtp_host,
            smtp_port: settings.smtp_port.map(i32::from),
            smtp_username: settings.smtp_username,
            smtp_password: settings.smtp_password,
            smtp_from_email: settings.smtp_from_email,
            smtp_from_name: settings.smtp_from_name,
            smtp_client_id: settings.smtp_client_id,
            smtp_client_secret: settings.smtp_client_secret,
            smtp_token_url: settings.smtp_token_url,
            smtp_scope: settings.smtp_scope,
            sendgrid_api_key: settings.sendgrid_api_key,
            sendgrid_from_email: settings.sendgrid_from_email,
            sendgrid_from_name: settings.sendgrid_from_name,
            amazon_ses_authentication_type: settings.amazon_ses_authentication_type,
            amazon_ses_access_key_id: settings.amazon_ses_access_key_id,
            amazon_ses_secret_access_key: settings.amazon_ses_secret_access_key,
            amazon_ses_region: settings.amazon_ses_region,
            amazon_ses_from_email: settings.amazon_ses_from_email,
            mailgun_api_key: settings.mailgun_api_key,
            mailgun_domain: settings.mailgun_domain,
            mailgun_from_email: settings.mailgun_from_email,
            postmark_server_token: settings.postmark_server_token,
            postmark_from_email: settings.postmark_from_email,
            resend_api_key: settings.resend_api_key,
            resend_from_email: settings.resend_from_email,
            server_sending_health: None,
        }
    }
}
