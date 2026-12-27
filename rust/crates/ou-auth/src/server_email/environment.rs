//! The `GLOBAL_EMAIL_` environment variables: the settings they describe, what is wrong with them,
//! and what the Admin Dashboard is told of them.

use std::collections::{BTreeMap, BTreeSet};

use ou_config::js::{is_valid_email_strict, trim};
use ou_config::EnvSource;
use ou_db_pg::typed_values::{is_valid_hostname, refused_value};
use serde_json::{json, Value};

use super::{
    EmailServerType, ServerEmailSettings, AMAZON_SES_ACCESS_KEY, AMAZON_SES_SERVER_IAM_ROLE,
    OAUTH_CLIENT_CREDENTIALS, OAUTH_JWT_BEARER, SERVER_EMAIL_ENVIRONMENT_PROBLEM, SMTP_AUTH_NONE,
    SMTP_AUTH_OAUTH, SMTP_AUTH_USERNAME_AND_PASSWORD,
};

/// The environment variables the server's email settings can be set with
/// (`ServerEmailEnvironmentVariable`), in Node's order.
const SERVER_EMAIL_ENVIRONMENT_VARIABLES: [&str; 25] = [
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

/// The variables that hold a password or a key: nobody is told more of them than whether they
/// are set (`SERVER_EMAIL_SECRET_VARIABLES`).
const SECRET_VARIABLES: [&str; 7] = [
    SMTP_PASSWORD,
    SMTP_OAUTH_CLIENT_SECRET,
    SENDGRID_API_KEY,
    AMAZON_SES_SECRET_ACCESS_KEY,
    MAILGUN_API_KEY,
    POSTMARK_SERVER_TOKEN,
    RESEND_API_KEY,
];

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

/// What the `GLOBAL_EMAIL_` variables say.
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
    /// Whether an email can be sent with them.
    pub fn is_usable(&self) -> bool {
        self.is_set
            && self.server_type.is_some()
            && self.settings.is_some()
            && self.problems.is_empty()
    }

    /// What is wrong with them, as a send and the server's status say it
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

    /// What the server's log says of them as it starts: what is wrong with them, and which of them
    /// change nothing.
    pub fn warnings(&self) -> Vec<String> {
        let wrong = if self.is_set {
            self.problem()
        } else {
            non_empty(self.problems.join(" "))
        };
        let (are, them, they_change) = match self.ignored.len() {
            1 => ("is", "it", "it changes"),
            _ => ("are", "them", "they change"),
        };
        let unread = (!self.ignored.is_empty()).then(|| {
            format!(
                "{} {are} set, but the email settings the GLOBAL_EMAIL_ variables describe do not \
                 read {them}, so {they_change} nothing. Remove {them}, or check {SERVER_TYPE} and \
                 the variables that pick how email is sent.",
                listed(&self.ignored)
            )
        });
        wrong.into_iter().chain(unread).collect()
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
pub fn listed(names: &[&str]) -> String {
    joined(names, "and")
}

/// `a, b or c` (`eitherOf`).
pub fn either_of(names: &[&str]) -> String {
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

/// The value `written` picks of `values`, compared as [`comparable`] writes them, `default`
/// when it is empty, and `None` when it names none of them.
fn read_choice(
    written: &str,
    values: Choices,
    default: Option<&'static str>,
) -> Option<&'static str> {
    let written = comparable(trim(written));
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
    let compared = comparable(trim(written));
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
    let host = trim(value);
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
    let text = trim(value);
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
    let lower = trim(value).to_lowercase();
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
    let domain = trim(value).to_lowercase();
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

/// The variables the settings are read from, in the order the Admin Dashboard lists them
/// (`getReadVariables`): the type, its own settings, then who the emails come from.
fn variables_shown(reading: &ServerEmailEnvironmentReading) -> Vec<&'static str> {
    if !reading.is_set {
        return Vec::new();
    }
    let mut shown = vec![SERVER_TYPE];
    let (Some(server_type), Some(settings)) = (reading.server_type, &reading.settings) else {
        // A type that is not one: only it, beside the problem that says so.
        return shown;
    };
    match server_type {
        EmailServerType::CustomSmtp => {
            let is_graph = settings.smtp_transport_type.as_deref() == Some("Microsoft Graph");
            // Microsoft Graph has no choice of it.
            let auth_type = settings.smtp_auth_type.as_deref();
            shown.push(SMTP_TRANSPORT);
            if !is_graph {
                shown.extend([SMTP_HOST, SMTP_PORT, SMTP_REQUIRE_TLS, SMTP_AUTH_TYPE]);
            }
            if auth_type == Some(SMTP_AUTH_USERNAME_AND_PASSWORD) {
                shown.extend([SMTP_USERNAME, SMTP_PASSWORD]);
            } else if auth_type == Some(SMTP_AUTH_OAUTH) {
                shown.extend([SMTP_USERNAME, SMTP_OAUTH_PROVIDER_TYPE]);
            }
            if is_graph || auth_type == Some(SMTP_AUTH_OAUTH) {
                shown.extend([
                    SMTP_OAUTH_CLIENT_ID,
                    SMTP_OAUTH_CLIENT_SECRET,
                    SMTP_OAUTH_TOKEN_URL,
                    SMTP_OAUTH_SCOPE,
                ]);
            }
        }
        EmailServerType::Sendgrid => shown.push(SENDGRID_API_KEY),
        EmailServerType::AmazonSes => {
            shown.push(AMAZON_SES_AUTHENTICATION_TYPE);
            if settings.amazon_ses_authentication_type.as_deref()
                != Some(AMAZON_SES_SERVER_IAM_ROLE)
            {
                shown.extend([AMAZON_SES_ACCESS_KEY_ID, AMAZON_SES_SECRET_ACCESS_KEY]);
            }
            shown.push(AMAZON_SES_REGION);
        }
        EmailServerType::Mailgun => {
            shown.extend([MAILGUN_API_KEY, MAILGUN_DOMAIN, MAILGUN_REGION]);
        }
        EmailServerType::Postmark => shown.push(POSTMARK_SERVER_TOKEN),
        EmailServerType::Resend => shown.push(RESEND_API_KEY),
    }
    shown.extend([FROM_EMAIL, FROM_NAME]);
    shown
}

/// What the Admin Dashboard is told of the variables that `env` has, in place of the saved
/// settings (`ServerEmailEnvironmentAnswer`): the ones the settings are read from, with what they
/// hold - of a password or a key, only whether it is set - and what is wrong with them.
pub fn server_email_environment_answer(env: &EnvSource) -> Value {
    let reading = server_email_environment(env);
    let fields: Vec<Value> = variables_shown(&reading)
        .into_iter()
        .map(|variable| {
            let text = trim(env.get(variable).unwrap_or_default());
            let is_secret = SECRET_VARIABLES.contains(&variable);
            json!({
                "variable": variable,
                "value": (!is_secret && !text.is_empty()).then_some(text),
                "isSecret": is_secret,
                "isSet": !text.is_empty(),
            })
        })
        .collect();
    json!({
        "isSetByEnvironment": reading.is_set,
        "serverType": reading.server_type.map(|server_type| server_type.as_str()),
        "fields": fields,
        "problems": reading.problems,
        "ignored": reading.ignored,
    })
}

/// What `variable` holds, without the white space around it; nothing when it is not set.
fn written<'a>(environment: &'a BTreeMap<String, String>, variable: &str) -> &'a str {
    environment
        .get(variable)
        .map_or("", |written| trim(written))
}

/// [`read_server_email_environment`] of the variables `env` has.
pub fn server_email_environment(env: &EnvSource) -> ServerEmailEnvironmentReading {
    let variables: BTreeMap<String, String> = SERVER_EMAIL_ENVIRONMENT_VARIABLES
        .iter()
        .filter_map(|&name| Some((name.to_owned(), env.get(name)?.to_owned())))
        .collect();
    read_server_email_environment(&variables)
}

/// The settings the `GLOBAL_EMAIL_` variables in `environment` describe, and what is
/// wrong with them: a variable is set when it holds more than white space.
pub fn read_server_email_environment(
    environment: &BTreeMap<String, String>,
) -> ServerEmailEnvironmentReading {
    let value = |variable: &str| written(environment, variable).to_string();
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
    is_valid_email_strict(value)
}
