//! The server's email settings, and the mail server an email is sent with, read as
//! Node's notification service reads them: the `GLOBAL_EMAIL_` environment variables
//! once `GLOBAL_EMAIL_SERVER_TYPE` is set (`Common/Types/Email/ServerEmailEnvironment.ts`),
//! else the saved `GlobalConfig` row (`FeatureSet/Notification/Config.ts`); and a
//! project's own mail server, from what its sender posts (`MailService.getEmailServer`)
//! or from its `ProjectSmtpConfig` row (`ProjectSmtpConfigService.toEmailServer`).
//!
//! Everything here is a pure reading of settings already loaded.

mod email_server;
pub(crate) mod environment;
#[cfg(test)]
mod tests;

pub use email_server::{
    is_aws_role_arn, is_posted_email_server_valid, posted_email_server, posts_email_server,
    project_smtp_config_to_email_server, EmailServer, AMAZON_SES_ROLE_ARN_INVALID_MESSAGE,
    AMAZON_SES_ROLE_REGION_REQUIRED_MESSAGE, PROJECT_AMAZON_SES_IAM_ROLE,
    SMTP_CONFIG_NOT_VALID_MESSAGE,
};
pub(crate) use email_server::{js_text, js_truthy};
pub use environment::{
    is_aws_region, is_mailgun_domain, is_valid_email, read_server_email_environment,
    server_email_environment_answer, ServerEmailEnvironmentReading,
    SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
pub(crate) use environment::{listed, server_email_environment};

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use ou_auth::server_sending::{email_config_problem, ServerEmailConfig};
use ou_auth::set_up_problems::EMAIL_NOT_SET_UP;
use ou_config::EnvSource;
use ou_delivery_ledger::DeliveryProvider;
use serde_json::{Map, Value};
use thiserror::Error;

use crate::email_address::is_valid_email_address;
use crate::email_providers::MailgunRegion;
use crate::handlebars::{is_js_space, js_number_to_string};
use crate::installation_brand::installation_brand;
use ou_db_pg::typed_values::{
    hostname_from_text, is_valid_hostname, is_valid_port, port_from_text, refused_value,
    url_from_string,
};

/// What everyone but the server's admin reads while the server's email is not set up
/// (`SERVER_EMAIL_NOT_SET_UP_MESSAGE`): the project's Email Log, the on-call log, the
/// caller. What exactly is missing goes to the server's log.
pub const SERVER_EMAIL_NOT_SET_UP_MESSAGE: &str = "This server has no email set up, so this email was not sent. Ask your server's admin to set up email.";

/// What comes before what is wrong with the `GLOBAL_EMAIL_` environment variables
/// (`SERVER_EMAIL_ENVIRONMENT_PROBLEM`).
pub const SERVER_EMAIL_ENVIRONMENT_PROBLEM: &str =
    "The email settings set by environment variables cannot send:";

// ============================================================================
// The kinds Node's settings name
// ============================================================================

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

    /// The transport of a provider with an HTTP API of its own that the server sends
    /// through with settings of their own (`MailService.getGlobalProviderTransport`):
    /// none for Custom SMTP and SendGrid, which have paths of their own.
    pub fn provider_transport(self) -> Option<MailTransportType> {
        match self {
            Self::AmazonSes => Some(MailTransportType::AmazonSes),
            Self::Mailgun => Some(MailTransportType::Mailgun),
            Self::Postmark => Some(MailTransportType::Postmark),
            Self::Resend => Some(MailTransportType::Resend),
            Self::CustomSmtp | Self::Sendgrid => None,
        }
    }
}

/// How an email leaves (`MailTransportType`): SMTP unless a server says otherwise.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum MailTransportType {
    /// `SMTP`.
    #[default]
    Smtp,
    /// `Microsoft Graph`.
    MicrosoftGraph,
    /// `Amazon SES`.
    AmazonSes,
    /// `SendGrid`.
    SendGrid,
    /// `Mailgun`.
    Mailgun,
    /// `Postmark`.
    Postmark,
    /// `Resend`.
    Resend,
}

impl MailTransportType {
    /// The mail service an email through it goes out with, as `notification.send.count`
    /// names it (`getMailProvider`).
    pub fn delivery_provider(self) -> DeliveryProvider {
        match self {
            Self::Smtp => DeliveryProvider::Smtp,
            Self::MicrosoftGraph => DeliveryProvider::MicrosoftGraph,
            Self::AmazonSes => DeliveryProvider::AmazonSes,
            Self::SendGrid => DeliveryProvider::SendGrid,
            Self::Mailgun => DeliveryProvider::Mailgun,
            Self::Postmark => DeliveryProvider::Postmark,
            Self::Resend => DeliveryProvider::Resend,
        }
    }

    const ALL: [Self; 7] = [
        Self::Smtp,
        Self::MicrosoftGraph,
        Self::AmazonSes,
        Self::SendGrid,
        Self::Mailgun,
        Self::Postmark,
        Self::Resend,
    ];

    /// As Node writes it.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Smtp => "SMTP",
            Self::MicrosoftGraph => "Microsoft Graph",
            Self::AmazonSes => "Amazon SES",
            Self::SendGrid => "SendGrid",
            Self::Mailgun => "Mailgun",
            Self::Postmark => "Postmark",
            Self::Resend => "Resend",
        }
    }

    /// The transport `value` names, and SMTP for anything else (`toMailTransportType`).
    pub fn from_value(value: Option<&str>) -> Self {
        Self::ALL
            .into_iter()
            .find(|kind| Some(kind.as_str()) == value)
            .unwrap_or(Self::Smtp)
    }

    /// Whether it is a provider sent with its own key alone (`isApiKeyMailTransport`).
    pub fn is_api_key(self) -> bool {
        !matches!(self, Self::Smtp | Self::MicrosoftGraph)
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

// ============================================================================
// The server's settings (`ServerEmailSettings`: GlobalConfig's email columns)
// ============================================================================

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
fn secret(value: &Option<String>) -> &'static str {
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
        Self {
            email_server_type: text("emailServerType"),
            is_smtp_secure: row.get("isSMTPSecure").and_then(Value::as_bool),
            smtp_transport_type: text("smtpTransportType"),
            smtp_auth_type: text("smtpAuthType"),
            smtp_host: text("smtpHost"),
            smtp_port: row
                .get("smtpPort")
                .and_then(Value::as_u64)
                .and_then(|port| u16::try_from(port).ok()),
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

/// Whether a stored text is set, as JavaScript reads one (`!value` is false).
fn is_set(value: &Option<String>) -> bool {
    value.as_deref().is_some_and(|text| !text.is_empty())
}

/// A stored text trimmed, or `""` (`value?.trim() || ""`).
fn trimmed(value: &Option<String>) -> &str {
    value
        .as_deref()
        .map_or("", |text| text.trim_matches(is_js_space))
}

// ============================================================================
// The settings an email is sent with (FeatureSet/Notification/Config.ts)
// ============================================================================

/// The server's settings as every getter reads them (`ServerEmailSettingsRead`): those
/// the `GLOBAL_EMAIL_` variables set, and none at all while something is wrong with
/// them, or else the saved row's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerEmailSettingsRead {
    /// The settings an email is sent with, or `None` when there are none.
    pub settings: Option<ServerEmailSettings>,
    /// What is wrong with the `GLOBAL_EMAIL_` variables, by their names.
    pub problem: Option<String>,
}

impl ServerEmailSettingsRead {
    /// The settings `environment` sets when `GLOBAL_EMAIL_SERVER_TYPE` is set, else
    /// `saved` (`readServerEmailSettings`).
    pub fn new(
        environment: &ServerEmailEnvironmentReading,
        saved: Option<ServerEmailSettings>,
    ) -> Self {
        if environment.is_set {
            return Self {
                settings: if environment.is_usable() {
                    environment.settings.clone()
                } else {
                    None
                },
                problem: environment.problem(),
            };
        }
        Self {
            settings: saved,
            problem: None,
        }
    }

    /// What the server's email goes out through, by the name an administrator knows it by: the
    /// mail server's host, or the provider's name.
    pub fn sent_through(&self) -> Option<String> {
        ServerEmailConfig::from(self.settings.as_ref()?).sent_through()
    }

    /// What is missing before the server can send email, in the words the Admin Dashboard's
    /// setup page has for it; `None` when nothing is.
    pub fn set_up_problem(&self) -> Option<String> {
        if self.problem.is_some() {
            return self.problem.clone();
        }
        let settings = self.settings.as_ref().map(ServerEmailConfig::from);
        email_config_problem(&settings.unwrap_or_default())
    }
}

/// What is missing before the server can send email (`ServerChannelSetup.getEmailSetUpProblem`):
/// what is wrong with the `GLOBAL_EMAIL_` variables, by their names, once they are the settings,
/// else what `saved` lacks, as Settings > Emails names it. `None` when nothing is.
pub fn email_set_up_problem(saved: Option<&ServerEmailConfig>, env: &EnvSource) -> Option<String> {
    let environment = server_email_environment(env);
    if environment.is_set {
        return environment.problem();
    }
    match saved {
        Some(saved) => email_config_problem(saved),
        None => Some(EMAIL_NOT_SET_UP.to_owned()),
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

/// Why the server's settings cannot send an email: a setting left blank or wrong, in
/// Node's words (a `BadDataException` of the getters).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct IncompleteSettings(pub String);

/// The server's SendGrid settings (`SendGridConfig`).
#[derive(Clone, PartialEq, Eq)]
pub struct SendGridConfig {
    pub api_key: String,
    pub from_name: String,
    pub from_email: String,
}

impl fmt::Debug for SendGridConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SendGridConfig")
            .field("api_key", &"<redacted>")
            .field("from_name", &self.from_name)
            .field("from_email", &self.from_email)
            .finish()
    }
}

/// How the server sends its own email (`getEmailServerType`): Custom SMTP when the
/// variables are wrong or nothing is saved, and `None` for a saved type that is none
/// of Node's, which nothing sends with.
pub fn email_server_type(read: &ServerEmailSettingsRead) -> Option<EmailServerType> {
    let Some(settings) = read.settings.as_ref().filter(|_| read.problem.is_none()) else {
        return Some(EmailServerType::CustomSmtp);
    };
    match settings.email_server_type.as_deref() {
        None | Some("") => Some(EmailServerType::CustomSmtp),
        Some(saved) => EmailServerType::from_saved(saved),
    }
}

/// The server's SendGrid settings, when its key, sender and name are all set
/// (`getSendgridConfig`).
pub fn sendgrid_config(read: &ServerEmailSettingsRead) -> Option<SendGridConfig> {
    let settings = read.settings.as_ref()?;
    if is_set(&settings.sendgrid_api_key)
        && is_set(&settings.sendgrid_from_email)
        && is_set(&settings.sendgrid_from_name)
    {
        return Some(SendGridConfig {
            api_key: settings.sendgrid_api_key.clone().unwrap_or_default(),
            from_name: settings.sendgrid_from_name.clone().unwrap_or_default(),
            from_email: settings.sendgrid_from_email.clone().unwrap_or_default(),
        });
    }
    None
}

/// The server's Custom SMTP settings (`getGlobalSMTPConfig`): `Ok(None)` while none
/// of them is filled in, an error naming the first one left blank, the mail server
/// otherwise. `admin_dashboard_url` is where the messages send the admin.
pub fn global_smtp_config(
    read: &ServerEmailSettingsRead,
    admin_dashboard_url: &str,
) -> Result<Option<EmailServer>, IncompleteSettings> {
    if let Some(problem) = &read.problem {
        return Err(IncompleteSettings(problem.clone()));
    }
    let Some(config) = read.settings.as_ref() else {
        return Err(IncompleteSettings("Global Config not found".to_string()));
    };
    let transport_type = if config.smtp_transport_type.as_deref() == Some("Microsoft Graph") {
        MailTransportType::MicrosoftGraph
    } else {
        MailTransportType::Smtp
    };
    let nothing_set = if transport_type == MailTransportType::MicrosoftGraph {
        !is_set(&config.smtp_from_email)
            && !is_set(&config.smtp_client_id)
            && !is_set(&config.smtp_client_secret)
            && !is_set(&config.smtp_token_url)
    } else {
        !is_set(&config.smtp_from_email)
            && !is_set(&config.smtp_host)
            && !is_set(&config.smtp_username)
            && !is_set(&config.smtp_password)
            && !is_set(&config.smtp_from_name)
    };
    if nothing_set {
        return Ok(None);
    }
    let auth_type = if transport_type == MailTransportType::MicrosoftGraph {
        SMTP_AUTH_OAUTH.to_string()
    } else {
        config
            .smtp_auth_type
            .clone()
            .filter(|kind| !kind.is_empty())
            .unwrap_or_else(|| SMTP_AUTH_USERNAME_AND_PASSWORD.to_string())
    };
    let missing = |what: &str| {
        Err(IncompleteSettings(format!(
            "{what} not found. Please set this in the Admin Dashboard: {admin_dashboard_url}"
        )))
    };
    if !is_set(&config.smtp_from_email) {
        return missing("Global SMTP From Email");
    }
    if !is_set(&config.smtp_from_name) {
        return missing("SMTP From Name");
    }
    if transport_type == MailTransportType::Smtp {
        if !is_set(&config.smtp_host) {
            return missing("SMTP Host");
        }
        if config.smtp_port.is_none() {
            return missing("SMTP Port");
        }
    }
    if auth_type == SMTP_AUTH_OAUTH {
        if transport_type == MailTransportType::Smtp && !is_set(&config.smtp_username) {
            return missing("SMTP Username");
        }
        if !is_set(&config.smtp_client_id) {
            return missing("SMTP OAuth Client ID");
        }
        if !is_set(&config.smtp_client_secret) {
            return missing("SMTP OAuth Client Secret");
        }
        if !is_set(&config.smtp_token_url) {
            return missing("SMTP OAuth Token URL");
        }
        if !is_set(&config.smtp_scope) {
            return missing("SMTP OAuth Scope");
        }
    }
    let set = |value: &Option<String>| value.clone().filter(|text| !text.is_empty());
    // `URL.fromString`: the token address as Node keeps it, or why it is refused.
    let token_url = set(&config.smtp_token_url)
        .map(|url| url_from_string(&url))
        .transpose()
        .map_err(IncompleteSettings)?;
    Ok(Some(EmailServer {
        transport_type,
        host: set(&config.smtp_host),
        port: config.smtp_port,
        username: set(&config.smtp_username),
        password: set(&config.smtp_password),
        secure: Some(config.is_smtp_secure.unwrap_or(false)),
        from_email: config.smtp_from_email.clone().unwrap_or_default(),
        from_name: config.smtp_from_name.clone().unwrap_or_default(),
        auth_type: Some(auth_type),
        client_id: set(&config.smtp_client_id),
        client_secret: set(&config.smtp_client_secret),
        token_url,
        scope: set(&config.smtp_scope),
        oauth_provider_type: set(&config.smtp_oauth_provider_type),
        ..EmailServer::default()
    }))
}

/// The server's settings for a provider with an HTTP API of its own
/// (`getGlobalEmailProviderServer`): only that provider's key and sender, or an error
/// naming the field to fill in.
pub fn global_email_provider_server(
    read: &ServerEmailSettingsRead,
    transport_type: MailTransportType,
    admin_dashboard_url: &str,
) -> Result<EmailServer, IncompleteSettings> {
    if let Some(problem) = &read.problem {
        return Err(IncompleteSettings(problem.clone()));
    }
    let Some(config) = read.settings.as_ref() else {
        return Err(IncompleteSettings("Global Config not found".to_string()));
    };
    let name = transport_type.as_str();
    let not_set = |field: &str| {
        IncompleteSettings(format!(
            "Email is configured to use {name}, but its {field} is not set. Please set it in the Admin Dashboard, under Settings > Emails: {admin_dashboard_url}"
        ))
    };
    let sender = |from_email: &Option<String>,
                  from_name: &Option<String>|
     -> Result<(String, String), IncompleteSettings> {
        let from_email = from_email.clone().unwrap_or_default();
        if from_email.trim_matches(is_js_space).is_empty() {
            return Err(not_set("From Email"));
        }
        // Where the settings name nobody, it is from the installation.
        let from_name = match trimmed(from_name) {
            "" => installation_brand().name().to_owned(),
            name => name.to_owned(),
        };
        Ok((from_email, from_name))
    };
    let base = |(from_email, from_name): (String, String)| EmailServer {
        transport_type,
        from_email,
        from_name,
        ..EmailServer::default()
    };
    match transport_type {
        MailTransportType::AmazonSes => {
            let uses_server_iam_role = config.amazon_ses_authentication_type.as_deref()
                == Some(AMAZON_SES_SERVER_IAM_ROLE);
            let access_key_id = trimmed(&config.amazon_ses_access_key_id);
            let secret_access_key = trimmed(&config.amazon_ses_secret_access_key);
            let region = trimmed(&config.amazon_ses_region).to_lowercase();
            if !uses_server_iam_role && access_key_id.is_empty() {
                return Err(not_set("Access Key ID"));
            }
            if !uses_server_iam_role && secret_access_key.is_empty() {
                return Err(not_set("Secret Access Key"));
            }
            if region.is_empty() || !is_aws_region(&region) {
                return Err(not_set("Region (an AWS Region code, such as us-east-1)"));
            }
            Ok(EmailServer {
                aws_authentication_type: Some(
                    if uses_server_iam_role {
                        AMAZON_SES_SERVER_IAM_ROLE
                    } else {
                        AMAZON_SES_ACCESS_KEY
                    }
                    .to_string(),
                ),
                aws_access_key_id: (!uses_server_iam_role).then(|| access_key_id.to_string()),
                aws_secret_access_key: (!uses_server_iam_role)
                    .then(|| secret_access_key.to_string()),
                aws_region: Some(region),
                ..base(sender(
                    &config.amazon_ses_from_email,
                    &config.amazon_ses_from_name,
                )?)
            })
        }
        MailTransportType::Mailgun => {
            let api_key = trimmed(&config.mailgun_api_key);
            let domain = trimmed(&config.mailgun_domain).to_lowercase();
            if api_key.is_empty() {
                return Err(not_set("API Key"));
            }
            if domain.is_empty() || !is_mailgun_domain(&domain) {
                return Err(not_set(
                    "Domain (the sending domain, such as mg.example.com)",
                ));
            }
            Ok(EmailServer {
                api_key: Some(api_key.to_string()),
                mailgun_domain: Some(domain),
                mailgun_region: Some(MailgunRegion::from_setting(
                    config.mailgun_region.as_deref(),
                )),
                ..base(sender(
                    &config.mailgun_from_email,
                    &config.mailgun_from_name,
                )?)
            })
        }
        MailTransportType::Postmark => {
            let token = trimmed(&config.postmark_server_token);
            if token.is_empty() {
                return Err(not_set("Server API Token"));
            }
            Ok(EmailServer {
                api_key: Some(token.to_string()),
                ..base(sender(
                    &config.postmark_from_email,
                    &config.postmark_from_name,
                )?)
            })
        }
        MailTransportType::Resend => {
            let api_key = trimmed(&config.resend_api_key);
            if api_key.is_empty() {
                return Err(not_set("API Key"));
            }
            Ok(EmailServer {
                api_key: Some(api_key.to_string()),
                ..base(sender(&config.resend_from_email, &config.resend_from_name)?)
            })
        }
        MailTransportType::Smtp
        | MailTransportType::MicrosoftGraph
        | MailTransportType::SendGrid => Err(IncompleteSettings(format!(
            "{name} is not an email provider the server sends through with settings of its own."
        ))),
    }
}
