//! The server's email settings, and the mail server an email is sent with, read as
//! Node's notification service reads them: the `GLOBAL_EMAIL_` environment variables
//! once `GLOBAL_EMAIL_SERVER_TYPE` is set (`Common/Types/Email/ServerEmailEnvironment.ts`),
//! else the saved `GlobalConfig` row (`FeatureSet/Notification/Config.ts`); and a
//! project's own mail server, from what its sender posts (`MailService.getEmailServer`)
//! or from its `ProjectSmtpConfig` row (`ProjectSmtpConfigService.toEmailServer`).
//!
//! Everything here is a pure reading of settings already loaded.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde_json::{Map, Value};
use thiserror::Error;

use crate::email_address::is_valid_email_address;
use crate::email_providers::MailgunRegion;
use crate::handlebars::{is_js_space, js_number_to_string};
use crate::node_url::{
    hostname_from_text, is_valid_hostname, is_valid_port, port_from_text, refused_value,
    url_from_string,
};

/// OneUptime's own name, which an email is from when its settings name nobody
/// (`ProductBrandingText.getProductName` on a server that is not renamed).
pub const DEFAULT_FROM_NAME: &str = "OneUptime";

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
    pub fn delivery_provider(self) -> ou_delivery_ledger::DeliveryProvider {
        use ou_delivery_ledger::DeliveryProvider;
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
// The GLOBAL_EMAIL_ environment variables (ServerEmailEnvironment.ts)
// ============================================================================

/// The environment variables the server's email settings can be set with
/// (`ServerEmailEnvironmentVariable`), in Node's order.
pub const SERVER_EMAIL_ENVIRONMENT_VARIABLES: [&str; 25] = [
    "GLOBAL_EMAIL_SERVER_TYPE",
    "GLOBAL_EMAIL_FROM_EMAIL",
    "GLOBAL_EMAIL_FROM_NAME",
    "GLOBAL_EMAIL_SMTP_TRANSPORT",
    "GLOBAL_EMAIL_SMTP_HOST",
    "GLOBAL_EMAIL_SMTP_PORT",
    "GLOBAL_EMAIL_SMTP_REQUIRE_TLS",
    "GLOBAL_EMAIL_SMTP_AUTH_TYPE",
    "GLOBAL_EMAIL_SMTP_USERNAME",
    "GLOBAL_EMAIL_SMTP_PASSWORD",
    "GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE",
    "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID",
    "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET",
    "GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL",
    "GLOBAL_EMAIL_SMTP_OAUTH_SCOPE",
    "GLOBAL_EMAIL_SENDGRID_API_KEY",
    "GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE",
    "GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID",
    "GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY",
    "GLOBAL_EMAIL_AMAZON_SES_REGION",
    "GLOBAL_EMAIL_MAILGUN_API_KEY",
    "GLOBAL_EMAIL_MAILGUN_DOMAIN",
    "GLOBAL_EMAIL_MAILGUN_REGION",
    "GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN",
    "GLOBAL_EMAIL_RESEND_API_KEY",
];

const SERVER_TYPE: &str = "GLOBAL_EMAIL_SERVER_TYPE";
const FROM_EMAIL: &str = "GLOBAL_EMAIL_FROM_EMAIL";
const FROM_NAME: &str = "GLOBAL_EMAIL_FROM_NAME";
const SMTP_TRANSPORT: &str = "GLOBAL_EMAIL_SMTP_TRANSPORT";
const SMTP_HOST: &str = "GLOBAL_EMAIL_SMTP_HOST";
const SMTP_PORT: &str = "GLOBAL_EMAIL_SMTP_PORT";
const SMTP_REQUIRE_TLS: &str = "GLOBAL_EMAIL_SMTP_REQUIRE_TLS";
const SMTP_AUTH_TYPE: &str = "GLOBAL_EMAIL_SMTP_AUTH_TYPE";
const SMTP_USERNAME: &str = "GLOBAL_EMAIL_SMTP_USERNAME";
const SMTP_PASSWORD: &str = "GLOBAL_EMAIL_SMTP_PASSWORD";
const SMTP_OAUTH_PROVIDER_TYPE: &str = "GLOBAL_EMAIL_SMTP_OAUTH_PROVIDER_TYPE";
const SMTP_OAUTH_CLIENT_ID: &str = "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID";
const SMTP_OAUTH_CLIENT_SECRET: &str = "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET";
const SMTP_OAUTH_TOKEN_URL: &str = "GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL";
const SMTP_OAUTH_SCOPE: &str = "GLOBAL_EMAIL_SMTP_OAUTH_SCOPE";
const SENDGRID_API_KEY: &str = "GLOBAL_EMAIL_SENDGRID_API_KEY";
const AMAZON_SES_AUTHENTICATION_TYPE: &str = "GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE";
const AMAZON_SES_ACCESS_KEY_ID: &str = "GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID";
const AMAZON_SES_SECRET_ACCESS_KEY: &str = "GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY";
const AMAZON_SES_REGION: &str = "GLOBAL_EMAIL_AMAZON_SES_REGION";
const MAILGUN_API_KEY: &str = "GLOBAL_EMAIL_MAILGUN_API_KEY";
const MAILGUN_DOMAIN: &str = "GLOBAL_EMAIL_MAILGUN_DOMAIN";
const MAILGUN_REGION: &str = "GLOBAL_EMAIL_MAILGUN_REGION";
const POSTMARK_SERVER_TOKEN: &str = "GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN";
const RESEND_API_KEY: &str = "GLOBAL_EMAIL_RESEND_API_KEY";

/// A choice a variable makes: each value as Node keeps it, then as the variable
/// writes it.
type Choices = &'static [(&'static str, &'static str)];

const SMTP_TRANSPORT_VALUES: Choices = &[("SMTP", "smtp"), ("Microsoft Graph", "microsoft-graph")];
const SMTP_AUTH_TYPE_VALUES: Choices = &[
    (SMTP_AUTH_USERNAME_AND_PASSWORD, "username-and-password"),
    (SMTP_AUTH_OAUTH, "oauth"),
    (SMTP_AUTH_NONE, "none"),
];
const SMTP_OAUTH_PROVIDER_TYPE_VALUES: Choices = &[
    (OAUTH_CLIENT_CREDENTIALS, "client-credentials"),
    (OAUTH_JWT_BEARER, "jwt-bearer"),
];
const AMAZON_SES_AUTHENTICATION_TYPE_VALUES: Choices = &[
    (AMAZON_SES_ACCESS_KEY, "access-key"),
    (AMAZON_SES_SERVER_IAM_ROLE, "server-iam-role"),
];
const MAILGUN_REGION_VALUES: Choices = &[("US", "us"), ("EU", "eu")];

/// What the `GLOBAL_EMAIL_` variables say (`ServerEmailEnvironmentReading`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ServerEmailEnvironmentReading {
    /// Whether `GLOBAL_EMAIL_SERVER_TYPE` is set: the variables are then the settings.
    pub is_set: bool,
    /// The type it names, when it names one.
    pub server_type: Option<EmailServerType>,
    /// The settings they set, when the type is one.
    pub settings: Option<ServerEmailSettings>,
    /// What is wrong with them, by the variables' names, in their order.
    pub problems: Vec<String>,
    /// The variables set that the settings they describe do not read.
    pub ignored: Vec<&'static str>,
}

impl ServerEmailEnvironmentReading {
    /// Whether an email can be sent with them (`ServerEmailEnvironment.isUsable`).
    pub fn is_usable(&self) -> bool {
        self.is_set
            && self.server_type.is_some()
            && self.settings.is_some()
            && self.problems.is_empty()
    }

    /// What is wrong with them, as the server's log says it
    /// (`getServerEmailEnvironmentProblem`): `None` while they are not set, or usable.
    pub fn problem(&self) -> Option<String> {
        if !self.is_set || self.is_usable() {
            return None;
        }
        Some(format!(
            "{SERVER_EMAIL_ENVIRONMENT_PROBLEM} {}",
            self.problems.join(" ")
        ))
    }
}

/// A value's letters alone, lowercased (`comparable`).
fn comparable(value: &str) -> String {
    value
        .to_lowercase()
        .chars()
        .filter(char::is_ascii_lowercase)
        .collect()
}

/// `a, b and c` (`listed`).
fn listed(names: &[&str]) -> String {
    joined(names, "and")
}

/// `a, b or c` (`eitherOf`).
fn either_of(names: &[&str]) -> String {
    joined(names, "or")
}

/// `names` as a sentence lists them: the last after `last_word`, the rest after commas.
fn joined(names: &[&str], last_word: &str) -> String {
    match names.split_last() {
        Some((last, rest)) if !rest.is_empty() => {
            format!("{} {last_word} {last}", rest.join(", "))
        }
        _ => names.join(""),
    }
}

/// The value `written` picks of `values`, `default` when it is empty, and `None` when
/// it names none of them (`ServerEmailEnvironment.readChoice`, compared by letters).
fn read_choice(
    written: &str,
    values: Choices,
    default: Option<&'static str>,
) -> Option<&'static str> {
    let written = comparable(written.trim_matches(is_js_space));
    if written.is_empty() {
        return default;
    }
    values
        .iter()
        .find(|(choice, value)| comparable(choice) == written || comparable(value) == written)
        .map(|(choice, _)| *choice)
}

/// The type `GLOBAL_EMAIL_SERVER_TYPE` names (`readServerType`), `smtp` being Custom
/// SMTP too.
fn read_server_type(written: &str) -> Option<EmailServerType> {
    let compared = comparable(written.trim_matches(is_js_space));
    if compared.is_empty() {
        return None;
    }
    EmailServerType::ALL
        .into_iter()
        .find(|kind| {
            comparable(kind.as_str()) == compared
                || comparable(kind.environment_value()) == compared
        })
        .or_else(|| (compared == "smtp").then_some(EmailServerType::CustomSmtp))
}

/// A host name alone, with no port, user or path (`isBareHost`).
fn is_bare_host(value: &str) -> bool {
    let host = value.trim_matches(is_js_space);
    if host.is_empty() || host.contains('@') || host.contains('/') || host.contains('[') {
        return false;
    }
    if host.split(':').count() == 2 {
        return false;
    }
    is_valid_hostname(host)
}

/// An OAuth token address (`isTokenUrl`): `http(s)://` and a host, no white space, and
/// one Node's URL reads.
fn is_token_url(value: &str) -> bool {
    let text = value.trim_matches(is_js_space);
    let lower = text.to_ascii_lowercase();
    let after_scheme = lower
        .strip_prefix("https://")
        .or_else(|| lower.strip_prefix("http://"));
    let has_host = after_scheme
        .and_then(|rest| rest.chars().next())
        .is_some_and(|c| !c.is_whitespace() && c != '/');
    has_host && !text.chars().any(char::is_whitespace) && url::Url::parse(text).is_ok()
}

/// An AWS Region code, such as `us-east-1` (`isAwsRegion`).
pub fn is_aws_region(value: &str) -> bool {
    let lower = value.trim_matches(is_js_space).to_lowercase();
    let parts: Vec<&str> = lower.split('-').collect();
    if parts.len() < 3 || parts.len() > 4 || value.encode_utf16().count() > 25 {
        return false;
    }
    parts.split_last().is_some_and(|(number, names)| {
        !number.is_empty()
            && number.len() <= 2
            && number.bytes().all(|b| b.is_ascii_digit())
            && names
                .iter()
                .all(|part| !part.is_empty() && part.bytes().all(|b| b.is_ascii_lowercase()))
    })
}

/// The longest sending domain Mailgun takes (`MAX_MAILGUN_DOMAIN_LENGTH`).
const MAX_MAILGUN_DOMAIN_LENGTH: usize = 253;

/// A Mailgun sending domain, such as `mg.example.com` (`isMailgunDomain`).
pub fn is_mailgun_domain(value: &str) -> bool {
    let domain = value.trim_matches(is_js_space).to_lowercase();
    if domain.is_empty() || domain.encode_utf16().count() > MAX_MAILGUN_DOMAIN_LENGTH {
        return false;
    }
    let labels: Vec<&str> = domain.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let labels_ok = labels.iter().all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    });
    labels_ok
        && labels
            .last()
            .is_some_and(|top| top.chars().any(|c| !c.is_ascii_digit()))
}

fn read_custom_smtp_environment(
    reader: &mut EnvironmentReader<'_>,
    settings: &mut ServerEmailSettings,
    from_email: Option<String>,
    from_name: Option<String>,
) {
    let transport = reader.choice(SMTP_TRANSPORT, SMTP_TRANSPORT_VALUES, "SMTP");
    settings.smtp_transport_type = Some(transport.to_string());
    settings.smtp_from_email = from_email;
    settings.smtp_from_name = from_name;
    let mut uses_oauth = transport == "Microsoft Graph";
    let mut uses_jwt_bearer = false;
    if transport == "SMTP" {
        let host = reader.take(SMTP_HOST);
        if host.is_empty() {
            reader.not_set(
                SMTP_HOST,
                "email goes out through that mail server, such as smtp.example.com.",
            );
        } else if !is_bare_host(&host) {
            reader.problems.push(format!(
                "{SMTP_HOST}: \"{}\" is not a host name, such as smtp.example.com. The port goes in {SMTP_PORT}.",
                refused_value(&host)
            ));
        } else {
            settings.smtp_host = Some(host);
        }

        let port = reader.take(SMTP_PORT);
        let number = (port.len() <= 5 && port.bytes().all(|b| b.is_ascii_digit()))
            .then(|| port.parse::<u32>().ok())
            .flatten()
            .filter(|n| (1..=65535).contains(n))
            .and_then(|n| u16::try_from(n).ok());
        if port.is_empty() {
            reader.not_set(SMTP_PORT, "most mail servers take 587.");
        } else if let Some(number) = number {
            settings.smtp_port = Some(number);
        } else {
            reader.problems.push(format!(
                "{SMTP_PORT}: \"{}\" is not a port, a number from 1 to 65535 such as 587.",
                refused_value(&port)
            ));
        }

        let require_tls = reader.take(SMTP_REQUIRE_TLS).to_lowercase();
        match require_tls.as_str() {
            "true" => settings.is_smtp_secure = Some(true),
            "" | "false" => settings.is_smtp_secure = Some(false),
            _ => reader.problems.push(format!(
                "{SMTP_REQUIRE_TLS} must be true or false, not \"{}\".",
                refused_value(&require_tls)
            )),
        }

        let auth_type = reader.choice(
            SMTP_AUTH_TYPE,
            SMTP_AUTH_TYPE_VALUES,
            SMTP_AUTH_USERNAME_AND_PASSWORD,
        );
        settings.smtp_auth_type = Some(auth_type.to_string());
        if auth_type == SMTP_AUTH_USERNAME_AND_PASSWORD {
            let username = reader.take(SMTP_USERNAME);
            let password = reader.take(SMTP_PASSWORD);
            if !username.is_empty() && password.is_empty() {
                reader.not_set(
                    SMTP_PASSWORD,
                    &format!("the mail server is signed in to with {SMTP_USERNAME} and a password. Set it, or set {SMTP_AUTH_TYPE} to none to send without signing in."),
                );
            } else if !password.is_empty() && username.is_empty() {
                reader.not_set(
                    SMTP_USERNAME,
                    &format!(
                        "the mail server is signed in to with a username and {SMTP_PASSWORD}."
                    ),
                );
            }
            settings.smtp_username = non_empty(username);
            settings.smtp_password = non_empty(password);
        } else if auth_type == SMTP_AUTH_OAUTH {
            let provider_type = reader.choice(
                SMTP_OAUTH_PROVIDER_TYPE,
                SMTP_OAUTH_PROVIDER_TYPE_VALUES,
                OAUTH_CLIENT_CREDENTIALS,
            );
            if !(reader.value)(SMTP_OAUTH_PROVIDER_TYPE).is_empty() {
                settings.smtp_oauth_provider_type = Some(provider_type.to_string());
            }
            uses_jwt_bearer = provider_type == OAUTH_JWT_BEARER;
            let username = reader.take(SMTP_USERNAME);
            if username.is_empty() {
                reader.not_set(
                    SMTP_USERNAME,
                    &format!("with {SMTP_AUTH_TYPE} oauth, the mail server is signed in to as that mailbox, such as alerts@example.com."),
                );
            }
            settings.smtp_username = non_empty(username);
            uses_oauth = true;
        }
    }
    if uses_oauth {
        let signs_in_with = if transport == "Microsoft Graph" {
            "Microsoft Graph sends with an OAuth app's client ID, client secret, token URL and scope."
        } else {
            "the mail server is signed in to with an OAuth app's client ID, client secret, token URL and scope."
        };
        settings.smtp_client_id = non_empty(reader.needed(SMTP_OAUTH_CLIENT_ID, signs_in_with));
        let client_secret = reader.needed(SMTP_OAUTH_CLIENT_SECRET, signs_in_with);
        if !client_secret.is_empty()
            && uses_jwt_bearer
            && !(client_secret.contains("-----BEGIN") && client_secret.contains("PRIVATE KEY"))
        {
            reader.problems.push(format!(
                "{SMTP_OAUTH_CLIENT_SECRET} is not a private key in PEM format (-----BEGIN PRIVATE KEY-----), which jwt-bearer signs in with."
            ));
        }
        settings.smtp_client_secret = non_empty(client_secret);
        let token_url = reader.needed(SMTP_OAUTH_TOKEN_URL, signs_in_with);
        if !token_url.is_empty() {
            if is_token_url(&token_url) {
                settings.smtp_token_url = Some(token_url);
            } else {
                reader.problems.push(format!(
                    "{SMTP_OAUTH_TOKEN_URL}: \"{}\" is not a URL, such as https://login.microsoftonline.com/<tenant>/oauth2/v2.0/token.",
                    refused_value(&token_url)
                ));
            }
        }
        settings.smtp_scope = non_empty(reader.needed(SMTP_OAUTH_SCOPE, signs_in_with));
    }
}

/// The settings the `GLOBAL_EMAIL_` variables in `environment` describe, and what is
/// wrong with them (`ServerEmailEnvironment.read`): a variable is set when it holds
/// more than white space.
pub fn read_server_email_environment(
    environment: &BTreeMap<String, String>,
) -> ServerEmailEnvironmentReading {
    let value = |variable: &str| -> String {
        environment
            .get(variable)
            .map(|written| written.trim_matches(is_js_space).to_string())
            .unwrap_or_default()
    };
    let set_variables: Vec<&'static str> = SERVER_EMAIL_ENVIRONMENT_VARIABLES
        .into_iter()
        .filter(|variable| !value(variable).is_empty())
        .collect();

    let server_type_text = value(SERVER_TYPE);
    if server_type_text.is_empty() {
        let problems = if set_variables.is_empty() {
            Vec::new()
        } else {
            let one = set_variables.len() == 1;
            vec![format!(
                "{} {} set, but {SERVER_TYPE} is not, so nothing reads {}: the email settings saved in the Admin Dashboard are used. Set {SERVER_TYPE} too, or remove {}.",
                listed(&set_variables),
                if one { "is" } else { "are" },
                if one { "it" } else { "them" },
                if one { "it" } else { "them" },
            )]
        };
        return ServerEmailEnvironmentReading {
            problems,
            ..ServerEmailEnvironmentReading::default()
        };
    }

    let Some(server_type) = read_server_type(&server_type_text) else {
        let values: Vec<&str> = EmailServerType::ALL
            .iter()
            .map(|kind| kind.environment_value())
            .collect();
        return ServerEmailEnvironmentReading {
            is_set: true,
            problems: vec![format!(
                "{SERVER_TYPE} must be {}, not \"{}\".",
                either_of(&values),
                refused_value(&server_type_text)
            )],
            ..ServerEmailEnvironmentReading::default()
        };
    };

    let mut reader = EnvironmentReader {
        value: &value,
        read: BTreeSet::from([SERVER_TYPE]),
        problems: Vec::new(),
    };
    let mut settings = ServerEmailSettings {
        email_server_type: Some(server_type.as_str().to_string()),
        ..ServerEmailSettings::default()
    };

    let from_email_text = reader.take(FROM_EMAIL);
    let mut from_email = None;
    if from_email_text.is_empty() {
        reader.not_set(FROM_EMAIL, "every email needs the address it comes from.");
    } else if !is_valid_email(&from_email_text) {
        reader.problems.push(format!(
            "{FROM_EMAIL}: \"{}\" is not an email address.",
            refused_value(&from_email_text)
        ));
    } else {
        // `new Email(text)`: an address is kept lowercased.
        from_email = Some(from_email_text.to_ascii_lowercase());
    }

    let from_name = non_empty(reader.take(FROM_NAME));
    if from_name.is_none()
        && matches!(
            server_type,
            EmailServerType::CustomSmtp | EmailServerType::Sendgrid
        )
    {
        reader.not_set(
            FROM_NAME,
            &format!(
                "{} sends every email with the name it comes from.",
                server_type.environment_value()
            ),
        );
    }

    match server_type {
        EmailServerType::CustomSmtp => {
            read_custom_smtp_environment(&mut reader, &mut settings, from_email, from_name);
        }
        EmailServerType::Sendgrid => {
            settings.sendgrid_api_key =
                non_empty(reader.needed(SENDGRID_API_KEY, "SendGrid sends nothing without it."));
            settings.sendgrid_from_email = from_email;
            settings.sendgrid_from_name = from_name;
        }
        EmailServerType::AmazonSes => {
            let authentication_type = reader.choice(
                AMAZON_SES_AUTHENTICATION_TYPE,
                AMAZON_SES_AUTHENTICATION_TYPE_VALUES,
                AMAZON_SES_ACCESS_KEY,
            );
            settings.amazon_ses_authentication_type = Some(authentication_type.to_string());
            if authentication_type == AMAZON_SES_ACCESS_KEY {
                let signs_in_with = format!("Amazon SES is signed in to with an access key, unless {AMAZON_SES_AUTHENTICATION_TYPE} is server-iam-role.");
                settings.amazon_ses_access_key_id =
                    non_empty(reader.needed(AMAZON_SES_ACCESS_KEY_ID, &signs_in_with));
                settings.amazon_ses_secret_access_key =
                    non_empty(reader.needed(AMAZON_SES_SECRET_ACCESS_KEY, &signs_in_with));
            }
            let region = reader.take(AMAZON_SES_REGION).to_lowercase();
            if region.is_empty() {
                reader.not_set(
                    AMAZON_SES_REGION,
                    "Amazon SES sends from the Region your sender is verified in, such as us-east-1.",
                );
            } else if !is_aws_region(&region) {
                reader.problems.push(format!(
                    "{AMAZON_SES_REGION}: \"{}\" is not an AWS Region code, such as us-east-1.",
                    refused_value(&region)
                ));
            } else {
                settings.amazon_ses_region = Some(region);
            }
            settings.amazon_ses_from_email = from_email;
            settings.amazon_ses_from_name = from_name;
        }
        EmailServerType::Mailgun => {
            settings.mailgun_api_key =
                non_empty(reader.needed(MAILGUN_API_KEY, "Mailgun sends nothing without it."));
            let domain = reader.take(MAILGUN_DOMAIN).to_lowercase();
            if domain.is_empty() {
                reader.not_set(
                    MAILGUN_DOMAIN,
                    "Mailgun sends from that domain, such as mg.example.com.",
                );
            } else if !is_mailgun_domain(&domain) {
                reader.problems.push(format!(
                    "{MAILGUN_DOMAIN}: \"{}\" is not a domain, such as mg.example.com.",
                    refused_value(&domain)
                ));
            } else {
                settings.mailgun_domain = Some(domain);
            }
            settings.mailgun_region = Some(
                reader
                    .choice(MAILGUN_REGION, MAILGUN_REGION_VALUES, "US")
                    .to_string(),
            );
            settings.mailgun_from_email = from_email;
            settings.mailgun_from_name = from_name;
        }
        EmailServerType::Postmark => {
            settings.postmark_server_token = non_empty(reader.needed(
                POSTMARK_SERVER_TOKEN,
                "Postmark sends nothing without the server's API token.",
            ));
            settings.postmark_from_email = from_email;
            settings.postmark_from_name = from_name;
        }
        EmailServerType::Resend => {
            settings.resend_api_key =
                non_empty(reader.needed(RESEND_API_KEY, "Resend sends nothing without it."));
            settings.resend_from_email = from_email;
            settings.resend_from_name = from_name;
        }
    }

    let mut problems = reader.problems;
    // In the variables' order, a problem naming none of them last (a stable sort).
    problems.sort_by_key(|problem| variable_order_of(problem));
    let read = reader.read;
    ServerEmailEnvironmentReading {
        is_set: true,
        server_type: Some(server_type),
        settings: Some(settings),
        problems,
        ignored: set_variables
            .into_iter()
            .filter(|variable| !read.contains(variable))
            .collect(),
    }
}

/// The variables an environment reading has read, and what it found wrong.
struct EnvironmentReader<'a> {
    value: &'a dyn Fn(&str) -> String,
    read: BTreeSet<&'static str>,
    problems: Vec<String>,
}

impl EnvironmentReader<'_> {
    fn take(&mut self, variable: &'static str) -> String {
        self.read.insert(variable);
        (self.value)(variable)
    }

    fn not_set(&mut self, variable: &str, why: &str) {
        self.problems.push(format!("{variable} is not set: {why}"));
    }

    fn needed(&mut self, variable: &'static str, why: &str) -> String {
        let text = self.take(variable);
        if text.is_empty() {
            self.not_set(variable, why);
        }
        text
    }

    fn choice(
        &mut self,
        variable: &'static str,
        values: Choices,
        default: &'static str,
    ) -> &'static str {
        let text = self.take(variable);
        match read_choice(&text, values, Some(default)) {
            Some(picked) => picked,
            None => {
                let written: Vec<&str> = values.iter().map(|(_, value)| *value).collect();
                self.problems.push(format!(
                    "{variable} must be {}, not \"{}\".",
                    either_of(&written),
                    refused_value(&text)
                ));
                default
            }
        }
    }
}

/// Where a problem goes among the variables (`variableOrderOf`): the place of the
/// variable it starts with, or after them all.
fn variable_order_of(problem: &str) -> usize {
    SERVER_EMAIL_ENVIRONMENT_VARIABLES
        .iter()
        .position(|variable| {
            problem.starts_with(&format!("{variable} "))
                || problem.starts_with(&format!("{variable}:"))
        })
        .unwrap_or(SERVER_EMAIL_ENVIRONMENT_VARIABLES.len())
}

fn non_empty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

/// An address Node's `Email.isValid` takes, as written: one mailbox, in any case.
pub fn is_valid_email(value: &str) -> bool {
    is_valid_email_address(value)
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
        let from_name = trimmed(from_name);
        let from_name = if from_name.is_empty() {
            DEFAULT_FROM_NAME
        } else {
            from_name
        };
        Ok((from_email, from_name.to_string()))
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

// ============================================================================
// The mail server an email is sent with (EmailServer)
// ============================================================================

/// What an email is sent with (Node's `EmailServer`): the server's own settings, or a
/// project's mail server (with its config's `id`). Texts are as Node passes them on:
/// the auth type and the OAuth provider type are whatever the settings name, and are
/// read where they are used.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct EmailServer {
    /// The project's `ProjectSmtpConfig` it is, when it is one.
    pub id: Option<String>,
    pub transport_type: MailTransportType,
    pub host: Option<String>,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub password: Option<String>,
    pub secure: Option<bool>,
    pub from_email: String,
    pub from_name: String,
    pub auth_type: Option<String>,
    pub client_id: Option<String>,
    pub client_secret: Option<String>,
    pub token_url: Option<String>,
    pub scope: Option<String>,
    pub oauth_provider_type: Option<String>,
    pub api_key: Option<String>,
    pub aws_authentication_type: Option<String>,
    pub aws_access_key_id: Option<String>,
    pub aws_secret_access_key: Option<String>,
    pub aws_region: Option<String>,
    pub aws_role_arn: Option<String>,
    pub aws_role_project_id: Option<String>,
    pub mailgun_domain: Option<String>,
    pub mailgun_region: Option<MailgunRegion>,
}

impl fmt::Debug for EmailServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EmailServer")
            .field("id", &self.id)
            .field("transport_type", &self.transport_type)
            .field("host", &self.host)
            .field("port", &self.port)
            .field("username", &self.username)
            .field("password", &secret(&self.password))
            .field("secure", &self.secure)
            .field("from_email", &self.from_email)
            .field("from_name", &self.from_name)
            .field("auth_type", &self.auth_type)
            .field("client_id", &self.client_id)
            .field("client_secret", &secret(&self.client_secret))
            .field("token_url", &self.token_url)
            .field("scope", &self.scope)
            .field("oauth_provider_type", &self.oauth_provider_type)
            .field("api_key", &secret(&self.api_key))
            .field("aws_authentication_type", &self.aws_authentication_type)
            .field("aws_access_key_id", &self.aws_access_key_id)
            .field(
                "aws_secret_access_key",
                &secret(&self.aws_secret_access_key),
            )
            .field("aws_region", &self.aws_region)
            .field("aws_role_arn", &self.aws_role_arn)
            .field("aws_role_project_id", &self.aws_role_project_id)
            .field("mailgun_domain", &self.mailgun_domain)
            .field("mailgun_region", &self.mailgun_region)
            .finish()
    }
}

/// Why a project's mail server posted with an email cannot send it.
pub const SMTP_CONFIG_NOT_VALID_MESSAGE: &str = "SMTP Config is not valid";

/// The text JavaScript writes of a posted value (`value.toString()`): an array is its
/// items' texts joined by `,`, a null item among them is empty, and an object is
/// `[object Object]`.
pub(crate) fn js_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(flag) => flag.to_string(),
        Value::Number(number) => js_number_to_string(number.as_f64().unwrap_or(f64::NAN)),
        Value::String(text) => text.clone(),
        Value::Array(items) => items.iter().map(js_text).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".to_string(),
    }
}

/// A posted field as Node reads it: its text (`obj[key]?.toString()`), `None` for a
/// field not posted or null.
fn posted(body: &Map<String, Value>, key: &str) -> Option<String> {
    match body.get(key)? {
        Value::Null => None,
        value => Some(js_text(value)),
    }
}

/// Whether JavaScript reads a JSON value as true (`!value` is false).
pub(crate) fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// Whether a posted field is set, as JavaScript reads one (`!obj[key]` is false).
fn posted_is_set(body: &Map<String, Value>, key: &str) -> bool {
    body.get(key).is_some_and(js_truthy)
}

/// Whether a project's mail server posted with an email can send it
/// (`MailService.isSMTPConfigValid`).
pub fn is_posted_email_server_valid(body: &Map<String, Value>) -> bool {
    let transport_type = MailTransportType::from_value(match body.get("SMTP_TRANSPORT_TYPE") {
        Some(Value::String(text)) => Some(text.as_str()),
        _ => None,
    });
    if !posted_is_set(body, "SMTP_EMAIL") {
        return false;
    }
    if !is_valid_email(&posted(body, "SMTP_EMAIL").unwrap_or_default()) {
        return false;
    }
    if !posted_is_set(body, "SMTP_FROM_NAME") {
        return false;
    }
    if transport_type.is_api_key() {
        return is_posted_api_provider_valid(body, transport_type);
    }
    if transport_type == MailTransportType::Smtp {
        if !posted_is_set(body, "SMTP_PORT")
            || !is_valid_port(&posted(body, "SMTP_PORT").unwrap_or_default())
        {
            return false;
        }
        if !posted_is_set(body, "SMTP_HOST")
            || !is_valid_hostname(&posted(body, "SMTP_HOST").unwrap_or_default())
        {
            return false;
        }
    }
    let auth_type = posted_auth_type(body, transport_type);
    if transport_type == MailTransportType::Smtp
        && auth_type != SMTP_AUTH_NONE
        && !posted_is_set(body, "SMTP_USERNAME")
    {
        return false;
    }
    if auth_type == SMTP_AUTH_USERNAME_AND_PASSWORD {
        return posted_is_set(body, "SMTP_PASSWORD");
    }
    if auth_type == SMTP_AUTH_OAUTH {
        return [
            "SMTP_CLIENT_ID",
            "SMTP_CLIENT_SECRET",
            "SMTP_TOKEN_URL",
            "SMTP_SCOPE",
        ]
        .iter()
        .all(|key| posted_is_set(body, key));
    }
    true
}

/// The auth type a posted mail server names: OAuth for Microsoft Graph, else what it
/// posts, else username and password.
fn posted_auth_type(body: &Map<String, Value>, transport_type: MailTransportType) -> String {
    if transport_type == MailTransportType::MicrosoftGraph {
        return SMTP_AUTH_OAUTH.to_string();
    }
    match body.get("SMTP_AUTH_TYPE") {
        Some(Value::String(text)) if !text.is_empty() => text.clone(),
        _ => SMTP_AUTH_USERNAME_AND_PASSWORD.to_string(),
    }
}

/// `isApiProviderConfigValid`.
fn is_posted_api_provider_valid(
    body: &Map<String, Value>,
    transport_type: MailTransportType,
) -> bool {
    if transport_type == MailTransportType::AmazonSes {
        let keys: &[&str] = if posted_is_set(body, "SMTP_AWS_ROLE_ARN") {
            &[
                "SMTP_AWS_ROLE_ARN",
                "SMTP_AWS_ROLE_PROJECT_ID",
                "SMTP_ID",
                "SMTP_AWS_REGION",
            ]
        } else {
            &[
                "SMTP_AWS_ACCESS_KEY_ID",
                "SMTP_AWS_SECRET_ACCESS_KEY",
                "SMTP_AWS_REGION",
            ]
        };
        return keys.iter().all(|key| posted_is_set(body, key))
            && is_aws_region(&posted(body, "SMTP_AWS_REGION").unwrap_or_default());
    }
    if !posted_is_set(body, "SMTP_API_KEY") {
        return false;
    }
    transport_type != MailTransportType::Mailgun
        || matches!(body.get("SMTP_MAILGUN_DOMAIN"), Some(Value::String(domain)) if is_mailgun_domain(domain))
}

/// Whether an email's body posts a mail server of its own (`hasMailServerSettingsInBody`):
/// any field whose name starts with `SMTP_`.
pub fn posts_email_server(body: &Map<String, Value>) -> bool {
    body.keys().any(|key| key.starts_with("SMTP_"))
}

/// The project's mail server an email's body posts (`MailService.getEmailServer`), or
/// [`SMTP_CONFIG_NOT_VALID_MESSAGE`].
pub fn posted_email_server(body: &Map<String, Value>) -> Result<EmailServer, IncompleteSettings> {
    if !is_posted_email_server_valid(body) {
        return Err(IncompleteSettings(
            SMTP_CONFIG_NOT_VALID_MESSAGE.to_string(),
        ));
    }
    let transport_type = MailTransportType::from_value(match body.get("SMTP_TRANSPORT_TYPE") {
        Some(Value::String(text)) => Some(text.as_str()),
        _ => None,
    });
    // `obj[key]?.toString() || undefined`.
    let text = |key: &str| posted(body, key).filter(|text| !text.is_empty());
    // `obj[key] ? ... : undefined`: a field JavaScript reads as set.
    let set = |key: &str| {
        posted_is_set(body, key)
            .then(|| posted(body, key))
            .flatten()
    };
    let id = set("SMTP_ID");
    // `new Email(text)`: the address, valid by now, is kept lowercased.
    let from_email = posted(body, "SMTP_EMAIL")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let from_name = posted(body, "SMTP_FROM_NAME").unwrap_or_default();
    if transport_type.is_api_key() {
        let lower_trimmed = |key: &str| {
            text(key)
                .map(|value| value.trim_matches(is_js_space).to_lowercase())
                .filter(|value| !value.is_empty())
        };
        let trimmed_text = |key: &str| {
            text(key)
                .map(|value| value.trim_matches(is_js_space).to_string())
                .filter(|value| !value.is_empty())
        };
        let is_ses = transport_type == MailTransportType::AmazonSes;
        return Ok(EmailServer {
            id,
            transport_type,
            from_email,
            from_name,
            api_key: text("SMTP_API_KEY"),
            aws_access_key_id: text("SMTP_AWS_ACCESS_KEY_ID"),
            aws_secret_access_key: text("SMTP_AWS_SECRET_ACCESS_KEY"),
            aws_region: lower_trimmed("SMTP_AWS_REGION"),
            aws_role_arn: if is_ses {
                trimmed_text("SMTP_AWS_ROLE_ARN")
            } else {
                None
            },
            aws_role_project_id: if is_ses {
                trimmed_text("SMTP_AWS_ROLE_PROJECT_ID")
            } else {
                None
            },
            mailgun_domain: lower_trimmed("SMTP_MAILGUN_DOMAIN"),
            mailgun_region: (transport_type == MailTransportType::Mailgun).then(|| {
                MailgunRegion::from_setting(match body.get("SMTP_MAILGUN_REGION") {
                    Some(Value::String(region)) => Some(region.as_str()),
                    _ => None,
                })
            }),
            ..EmailServer::default()
        });
    }
    // `new Hostname`, `new Port` and `URL.fromString`, in the order Node's literal
    // reads them: the first refused names the error. Microsoft Graph's host and
    // port are read here and nowhere before.
    let host = set("SMTP_HOST")
        .map(|host| hostname_from_text(&host))
        .transpose()
        .map_err(IncompleteSettings)?;
    let port = set("SMTP_PORT")
        .map(|port| port_from_text(&port))
        .transpose()
        .map_err(IncompleteSettings)?;
    let token_url = set("SMTP_TOKEN_URL")
        .map(|url| url_from_string(&url))
        .transpose()
        .map_err(IncompleteSettings)?;
    Ok(EmailServer {
        id,
        transport_type,
        username: text("SMTP_USERNAME"),
        password: text("SMTP_PASSWORD"),
        host,
        port,
        from_email,
        from_name,
        secure: Some(
            matches!(body.get("SMTP_IS_SECURE"), Some(Value::Bool(true)))
                || matches!(body.get("SMTP_IS_SECURE"), Some(Value::String(flag)) if flag == "true"),
        ),
        auth_type: Some(posted_auth_type(body, transport_type)),
        client_id: text("SMTP_CLIENT_ID"),
        client_secret: text("SMTP_CLIENT_SECRET"),
        token_url,
        scope: text("SMTP_SCOPE"),
        oauth_provider_type: match body.get("SMTP_OAUTH_PROVIDER_TYPE") {
            Some(Value::String(kind)) if !kind.is_empty() => Some(kind.clone()),
            _ => None,
        },
        ..EmailServer::default()
    })
}

/// `ProjectAmazonSesAuthenticationType.IamRole`, as stored on `ProjectSMTPConfig`.
pub const PROJECT_AMAZON_SES_IAM_ROLE: &str = "IAM Role";

/// Refusal when a project's Amazon SES IAM Role ARN is missing or invalid
/// (`AMAZON_SES_ROLE_ARN_INVALID`).
pub const AMAZON_SES_ROLE_ARN_INVALID_MESSAGE: &str = "Enter the ARN of an IAM role in your AWS account, such as arn:aws:iam::123456789012:role/OneUptimeSes.";

/// Refusal when a project's Amazon SES IAM Role region is missing or invalid
/// (`AMAZON_SES_ROLE_REGION_REQUIRED`).
pub const AMAZON_SES_ROLE_REGION_REQUIRED_MESSAGE: &str =
    "Enter the AWS Region your sender's identity is verified in, such as us-east-1.";

/// Whether `value` is a valid AWS IAM role ARN (`Common/Types/Cloud/AwsRoleArn.ts`).
pub fn is_aws_role_arn(value: &str) -> bool {
    let parts: Vec<&str> = value.split(':').collect();
    if parts.len() != 6 || parts[0] != "arn" || parts[2] != "iam" {
        return false;
    }
    let partition = parts[1];
    let account_id = parts[4];
    let resource = parts[5];
    if !matches!(partition, "aws" | "aws-us-gov" | "aws-cn") {
        return false;
    }
    if !parts[3].is_empty() || account_id.len() != 12 {
        return false;
    }
    if !account_id.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    let Some(role_path) = resource.strip_prefix("role/") else {
        return false;
    };
    if role_path.is_empty() || resource.len() > 517 || resource.ends_with('/') {
        return false;
    }
    role_path.bytes().all(|b| {
        b.is_ascii_alphanumeric()
            || matches!(b, b'+' | b'=' | b',' | b'.' | b'@' | b'_' | b'-' | b'/')
    })
}

/// Unwraps a OneUptime wire object `{"_type": ..., "value": ...}` if present, else
/// returns `value` as-is.
fn unwrap_wire_value(value: &Value) -> &Value {
    if let Some(obj) = value.as_object() {
        if obj.contains_key("_type") {
            if let Some(inner) = obj.get("value") {
                return inner;
            }
        }
    }
    value
}

fn row_text(row: &Map<String, Value>, key: &str) -> Option<String> {
    let val = unwrap_wire_value(row.get(key)?);
    match val {
        Value::Null => None,
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

fn row_port(row: &Map<String, Value>, key: &str) -> Result<Option<u16>, IncompleteSettings> {
    let Some(raw) = row.get(key) else {
        return Ok(None);
    };
    let val = unwrap_wire_value(raw);
    match val {
        Value::Null => Ok(None),
        Value::Number(n) => {
            let text = n.to_string();
            port_from_text(&text).map(Some).map_err(IncompleteSettings)
        }
        Value::String(s) if !s.is_empty() => {
            port_from_text(s).map(Some).map_err(IncompleteSettings)
        }
        _ => Ok(None),
    }
}

fn row_bool(row: &Map<String, Value>, key: &str) -> bool {
    row.get(key)
        .map(unwrap_wire_value)
        .is_some_and(|v| match v {
            Value::Bool(flag) => *flag,
            Value::String(s) => s.eq_ignore_ascii_case("true"),
            _ => false,
        })
}

/// Converts a decrypted `ProjectSMTPConfig` row from PostgreSQL into an [`EmailServer`],
/// matching Node's `ProjectSmtpConfigService.toEmailServer`.
pub fn project_smtp_config_to_email_server(
    row: &Map<String, Value>,
) -> Result<EmailServer, IncompleteSettings> {
    let id = row_text(row, "_id")
        .or_else(|| row_text(row, "id"))
        .ok_or_else(|| IncompleteSettings("Project SMTP config id is not set".to_string()))?;
    let transport_type = MailTransportType::from_value(row_text(row, "transportType").as_deref());
    let from_email = row_text(row, "fromEmail")
        .ok_or_else(|| IncompleteSettings("Project SMTP config from email is not set".to_string()))?
        .to_ascii_lowercase();
    let from_name = row_text(row, "fromName").ok_or_else(|| {
        IncompleteSettings("Project SMTP config from name is not set".to_string())
    })?;

    if transport_type.is_api_key() {
        let base = EmailServer {
            id: Some(id),
            transport_type,
            from_email,
            from_name,
            ..EmailServer::default()
        };
        let require_key = |col: &str, title: &str| -> Result<String, IncompleteSettings> {
            row_text(row, col)
                .map(|s| s.trim_matches(is_js_space).to_string())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    IncompleteSettings(format!("Project SMTP config {title} is not set"))
                })
        };
        return match transport_type {
            MailTransportType::AmazonSes => {
                if row_text(row, "amazonSesAuthenticationType").as_deref()
                    == Some(PROJECT_AMAZON_SES_IAM_ROLE)
                {
                    let role_arn = row_text(row, "amazonSesRoleArn")
                        .map(|s| s.trim().to_string())
                        .unwrap_or_default();
                    let region = row_text(row, "amazonSesRegion")
                        .map(|s| s.trim().to_ascii_lowercase())
                        .unwrap_or_default();
                    let project_id = row_text(row, "projectId").unwrap_or_default();
                    if !is_aws_role_arn(&role_arn) {
                        return Err(IncompleteSettings(
                            AMAZON_SES_ROLE_ARN_INVALID_MESSAGE.to_string(),
                        ));
                    }
                    if region.is_empty() || !is_aws_region(&region) {
                        return Err(IncompleteSettings(
                            AMAZON_SES_ROLE_REGION_REQUIRED_MESSAGE.to_string(),
                        ));
                    }
                    if project_id.is_empty() {
                        return Err(IncompleteSettings(
                            "This SMTP config was read without its project, so its Amazon SES role cannot be signed in to.".to_string(),
                        ));
                    }
                    return Ok(EmailServer {
                        aws_role_arn: Some(role_arn),
                        aws_role_project_id: Some(project_id),
                        aws_region: Some(region),
                        ..base
                    });
                }
                let access_key_id =
                    require_key("amazonSesAccessKeyId", "Amazon SES Access Key ID")?;
                let secret_access_key =
                    require_key("amazonSesSecretAccessKey", "Amazon SES Secret Access Key")?;
                let region = row_text(row, "amazonSesRegion")
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        IncompleteSettings(
                            "Project SMTP config Amazon SES Region is not set".to_string(),
                        )
                    })?;
                if !is_aws_region(&region) {
                    let short: String = region.chars().take(40).collect();
                    return Err(IncompleteSettings(format!(
                        "Project SMTP config Amazon SES Region \"{short}\" is not an AWS Region. Use a code such as us-east-1."
                    )));
                }
                Ok(EmailServer {
                    aws_access_key_id: Some(access_key_id),
                    aws_secret_access_key: Some(secret_access_key),
                    aws_region: Some(region),
                    ..base
                })
            }
            MailTransportType::SendGrid => Ok(EmailServer {
                api_key: Some(require_key("sendgridApiKey", "SendGrid API Key")?),
                ..base
            }),
            MailTransportType::Mailgun => {
                let api_key = require_key("mailgunApiKey", "Mailgun API Key")?;
                let domain = row_text(row, "mailgunDomain")
                    .map(|s| s.trim().to_ascii_lowercase())
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| {
                        IncompleteSettings(
                            "Project SMTP config Mailgun Domain is not set".to_string(),
                        )
                    })?;
                if !is_mailgun_domain(&domain) {
                    let short: String = domain.chars().take(60).collect();
                    return Err(IncompleteSettings(format!(
                        "Project SMTP config Mailgun Domain \"{short}\" is not a domain. Use the sending domain as Mailgun lists it, such as mg.example.com."
                    )));
                }
                let region = MailgunRegion::from_setting(row_text(row, "mailgunRegion").as_deref());
                Ok(EmailServer {
                    api_key: Some(api_key),
                    mailgun_domain: Some(domain),
                    mailgun_region: Some(region),
                    ..base
                })
            }
            MailTransportType::Postmark => Ok(EmailServer {
                api_key: Some(require_key(
                    "postmarkServerToken",
                    "Postmark Server API Token",
                )?),
                ..base
            }),
            MailTransportType::Resend => Ok(EmailServer {
                api_key: Some(require_key("resendApiKey", "Resend API Key")?),
                ..base
            }),
            MailTransportType::Smtp | MailTransportType::MicrosoftGraph => {
                Err(IncompleteSettings(format!(
                    "Project SMTP config transport \"{}\" does not send through an HTTP API.",
                    transport_type.as_str()
                )))
            }
        };
    }

    let auth_type = if transport_type == MailTransportType::MicrosoftGraph {
        SMTP_AUTH_OAUTH.to_string()
    } else {
        row_text(row, "authType").unwrap_or_else(|| SMTP_AUTH_USERNAME_AND_PASSWORD.to_string())
    };

    let hostname = row_text(row, "hostname");
    let port = row_port(row, "port")?;

    if transport_type == MailTransportType::Smtp {
        if hostname.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config host is not set".to_string(),
            ));
        }
        if port.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config port is not set".to_string(),
            ));
        }
    }

    let username = row_text(row, "username");
    let password = row_text(row, "password");
    let client_id = row_text(row, "clientId");
    let client_secret = row_text(row, "clientSecret");
    let token_url_raw = row_text(row, "tokenUrl");
    let scope = row_text(row, "scope");

    if auth_type == SMTP_AUTH_USERNAME_AND_PASSWORD {
        if username.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config username is not set".to_string(),
            ));
        }
        if password.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config password is not set".to_string(),
            ));
        }
    } else if auth_type == SMTP_AUTH_OAUTH {
        if transport_type == MailTransportType::Smtp && username.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config username (email address) is not set for OAuth".to_string(),
            ));
        }
        if client_id.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config OAuth Client ID is not set".to_string(),
            ));
        }
        if client_secret.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config OAuth Client Secret is not set".to_string(),
            ));
        }
        if token_url_raw.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config OAuth Token URL is not set".to_string(),
            ));
        }
        if scope.is_none() {
            return Err(IncompleteSettings(
                "Project SMTP config OAuth Scope is not set".to_string(),
            ));
        }
    }

    let host = hostname
        .map(|h| hostname_from_text(&h))
        .transpose()
        .map_err(IncompleteSettings)?;
    let token_url = token_url_raw
        .map(|u| url_from_string(&u))
        .transpose()
        .map_err(IncompleteSettings)?;

    Ok(EmailServer {
        id: Some(id),
        transport_type,
        host,
        port,
        username,
        password,
        from_email,
        from_name,
        secure: Some(row_bool(row, "secure")),
        auth_type: Some(auth_type),
        client_id,
        client_secret,
        token_url,
        scope,
        oauth_provider_type: row_text(row, "oauthProviderType"),
        ..EmailServer::default()
    })
}

#[cfg(test)]
mod email_settings_unit_tests {
    use super::*;
    use ou_db_pg::PgRow;
    use serde_json::json;

    fn base_row() -> PgRow {
        let mut r = PgRow::new();
        r.insert("_id".to_owned(), json!("smtp-1"));
        r.insert("fromEmail".to_owned(), json!("noreply@example.com"));
        r.insert("fromName".to_owned(), json!("Acme"));
        r
    }

    #[test]
    fn project_smtp_config_to_email_server_validates_every_missing_and_invalid_field() {
        // Missing id, fromEmail, fromName
        assert!(project_smtp_config_to_email_server(&PgRow::new())
            .is_err_and(|e| e.0.contains("id is not set")));
        let mut no_from = PgRow::new();
        no_from.insert("id".to_owned(), json!("smtp-alt-id"));
        assert!(project_smtp_config_to_email_server(&no_from)
            .is_err_and(|e| e.0.contains("from email")));
        no_from.insert("fromEmail".to_owned(), json!("a@example.com"));
        assert!(
            project_smtp_config_to_email_server(&no_from).is_err_and(|e| e.0.contains("from name"))
        );

        // Amazon SES missing region & invalid region
        let mut ses = base_row();
        ses.insert(
            "transportType".to_owned(),
            json!(MailTransportType::AmazonSes.as_str()),
        );
        ses.insert("amazonSesAccessKeyId".to_owned(), json!("AKIA123"));
        ses.insert("amazonSesSecretAccessKey".to_owned(), json!("SEC123"));
        assert!(project_smtp_config_to_email_server(&ses)
            .is_err_and(|e| e.0.contains("Amazon SES Region is not set")));
        ses.insert("amazonSesRegion".to_owned(), json!("not a valid region!!"));
        assert!(project_smtp_config_to_email_server(&ses)
            .is_err_and(|e| e.0.contains("is not an AWS Region")));

        // Mailgun missing domain & invalid domain
        let mut mg = base_row();
        mg.insert(
            "transportType".to_owned(),
            json!(MailTransportType::Mailgun.as_str()),
        );
        mg.insert("mailgunApiKey".to_owned(), json!("key-123"));
        assert!(project_smtp_config_to_email_server(&mg)
            .is_err_and(|e| e.0.contains("Mailgun Domain is not set")));
        mg.insert("mailgunDomain".to_owned(), json!("not a domain!!"));
        assert!(project_smtp_config_to_email_server(&mg)
            .is_err_and(|e| e.0.contains("is not a domain")));

        // SendGrid missing API key
        let mut sg = base_row();
        sg.insert(
            "transportType".to_owned(),
            json!(MailTransportType::SendGrid.as_str()),
        );
        assert!(project_smtp_config_to_email_server(&sg).is_err_and(|e| e.0.contains("is not set")));

        // SMTP missing host, port, username, password
        let mut smtp = base_row();
        smtp.insert(
            "transportType".to_owned(),
            json!(MailTransportType::Smtp.as_str()),
        );
        assert!(project_smtp_config_to_email_server(&smtp)
            .is_err_and(|e| e.0.contains("host is not set")));
        smtp.insert("hostname".to_owned(), json!("smtp.example.com"));
        assert!(project_smtp_config_to_email_server(&smtp)
            .is_err_and(|e| e.0.contains("port is not set")));
        smtp.insert("port".to_owned(), json!("587"));
        smtp.insert("secure".to_owned(), json!("true"));
        smtp.insert(
            "authType".to_owned(),
            json!(SMTP_AUTH_USERNAME_AND_PASSWORD),
        );
        assert!(project_smtp_config_to_email_server(&smtp)
            .is_err_and(|e| e.0.contains("username is not set")));
        smtp.insert("username".to_owned(), json!(12345));
        assert!(project_smtp_config_to_email_server(&smtp)
            .is_err_and(|e| e.0.contains("password is not set")));

        // SMTP OAuth missing username, clientId, clientSecret, tokenUrl, scope
        let mut oauth = base_row();
        oauth.insert(
            "transportType".to_owned(),
            json!(MailTransportType::Smtp.as_str()),
        );
        oauth.insert("hostname".to_owned(), json!("smtp.example.com"));
        oauth.insert("port".to_owned(), json!(587));
        oauth.insert("authType".to_owned(), json!(SMTP_AUTH_OAUTH));
        assert!(
            project_smtp_config_to_email_server(&oauth).is_err_and(|e| e.0.contains("for OAuth"))
        );
        oauth.insert("username".to_owned(), json!("bot@example.com"));
        assert!(
            project_smtp_config_to_email_server(&oauth).is_err_and(|e| e.0.contains("Client ID"))
        );
        oauth.insert("clientId".to_owned(), json!("cid"));
        assert!(project_smtp_config_to_email_server(&oauth)
            .is_err_and(|e| e.0.contains("Client Secret")));
        oauth.insert("clientSecret".to_owned(), json!("csec"));
        assert!(
            project_smtp_config_to_email_server(&oauth).is_err_and(|e| e.0.contains("Token URL"))
        );
        oauth.insert("tokenUrl".to_owned(), json!("https://idp.test/token"));
        assert!(project_smtp_config_to_email_server(&oauth).is_err_and(|e| e.0.contains("Scope")));
    }
}
