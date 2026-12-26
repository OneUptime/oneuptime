//! Server email sending status (`ServerSendingStatus` / `ServerChannelSetup`)
//! and Enterprise seat-limit check trait (`SeatLimitChecker`) (#13938, #13904).
//!
//! Determines whether a self-hosted server's own email settings are configured
//! and capable of delivering publicly (`can_send_email_publicly`), or are
//! known to be unconfigured (`is_email_known_not_set_up`), matching Node's
//! `ServerSendingStatus.ts`, `ServerChannelSetup.ts`, and `ServerEmailSettings.ts`.

use crate::AuthError;
use async_trait::async_trait;
use ou_config::EnvSource;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Message shown when an invited user signs up without their link on a server
/// with no email configured (`REGISTRATION_LINK_CANNOT_BE_EMAILED_MESSAGE`).
pub const REGISTRATION_LINK_CANNOT_BE_EMAILED_MESSAGE: &str = "This server cannot send email yet, so it cannot email you a link to finish signing up. Ask the person who invited you for your invitation link, or ask your server's admin.";

/// Message shown on `/forgot-password` while the server cannot send email
/// (`PASSWORD_RESET_CANNOT_BE_EMAILED_MESSAGE`).
pub const PASSWORD_RESET_CANNOT_BE_EMAILED_MESSAGE: &str = "This server cannot send email yet, so it cannot email you a link to reset your password. Ask your server's admin to reset your password.";

/// Message shown on `/send-magic-link` while the server cannot send email
/// (`SIGN_IN_LINK_CANNOT_BE_EMAILED_MESSAGE`).
pub const SIGN_IN_LINK_CANNOT_BE_EMAILED_MESSAGE: &str = "This server cannot send email yet, so it cannot email you a sign-in link. Sign in with your password, or ask your server's admin to let you in.";

/// Message shown on `/send-sso-sign-in-links` while the server cannot send
/// email (`SSO_SIGN_IN_LINKS_CANNOT_BE_EMAILED_MESSAGE`).
pub const SSO_SIGN_IN_LINKS_CANNOT_BE_EMAILED_MESSAGE: &str = "This server cannot send email, so sign-in links cannot be emailed. Ask your admin for your organization's SSO sign-in link.";

/// Enterprise license seat-limit check invoked before creating a new user
/// (`EnterpriseEdition.assertSeatAvailableForNewUser`, #13938).
#[async_trait]
pub trait SeatLimitChecker: Send + Sync + std::fmt::Debug {
    /// Refuses one more user with `AuthError::BadData` when the installation's
    /// Enterprise license has no seat left for them. A no-op on OneUptime Cloud
    /// and Community Edition.
    async fn assert_seat_available_for_new_user(&self) -> Result<(), AuthError>;
}

/// Default no-op seat-limit checker for Community Edition and OneUptime Cloud.
#[derive(Debug, Default, Clone, Copy)]
pub struct NoSeatLimit;

#[async_trait]
impl SeatLimitChecker for NoSeatLimit {
    async fn assert_seat_available_for_new_user(&self) -> Result<(), AuthError> {
        Ok(())
    }
}

/// Server-level email columns read from `GlobalConfig` or `GLOBAL_EMAIL_*`
/// environment variables (`SERVER_CHANNEL_SETUP_SELECT`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerEmailConfig {
    /// `emailServerType` (e.g. `"Custom SMTP"`, `"Sendgrid"`, `"Amazon SES"`, `"Mailgun"`, `"Postmark"`, `"Resend"`).
    pub email_server_type: Option<String>,
    /// `smtpTransportType` (`"SMTP"` or `"Microsoft Graph"`).
    pub smtp_transport_type: Option<String>,
    /// `smtpAuthType` (`"Username and Password"`, `"OAuth"`, `"None"`).
    pub smtp_auth_type: Option<String>,
    /// `smtpHost`
    pub smtp_host: Option<String>,
    /// `smtpPort`
    pub smtp_port: Option<i32>,
    /// `smtpUsername`
    pub smtp_username: Option<String>,
    /// `smtpPassword`
    pub smtp_password: Option<String>,
    /// `smtpFromEmail`
    pub smtp_from_email: Option<String>,
    /// `smtpFromName`
    pub smtp_from_name: Option<String>,
    /// `smtpClientId`
    pub smtp_client_id: Option<String>,
    /// `smtpClientSecret`
    pub smtp_client_secret: Option<String>,
    /// `smtpTokenUrl`
    pub smtp_token_url: Option<String>,
    /// `sendgridApiKey`
    pub sendgrid_api_key: Option<String>,
    /// `sendgridFromEmail`
    pub sendgrid_from_email: Option<String>,
    /// `sendgridFromName`
    pub sendgrid_from_name: Option<String>,
    /// `amazonSesAuthenticationType` (`"Access Key"` or `"Server IAM Role"`).
    pub amazon_ses_authentication_type: Option<String>,
    /// `amazonSesAccessKeyId`
    pub amazon_ses_access_key_id: Option<String>,
    /// `amazonSesSecretAccessKey`
    pub amazon_ses_secret_access_key: Option<String>,
    /// `amazonSesRegion`
    pub amazon_ses_region: Option<String>,
    /// `amazonSesFromEmail`
    pub amazon_ses_from_email: Option<String>,
    /// `mailgunApiKey`
    pub mailgun_api_key: Option<String>,
    /// `mailgunDomain`
    pub mailgun_domain: Option<String>,
    /// `mailgunFromEmail`
    pub mailgun_from_email: Option<String>,
    /// `postmarkServerToken`
    pub postmark_server_token: Option<String>,
    /// `postmarkFromEmail`
    pub postmark_from_email: Option<String>,
    /// `resendApiKey`
    pub resend_api_key: Option<String>,
    /// `resendFromEmail`
    pub resend_from_email: Option<String>,
    /// `serverSendingHealth` JSONB column on `GlobalConfig`.
    pub server_sending_health: Option<Value>,
}

impl ServerEmailConfig {
    /// What takes the email these settings send, as an administrator knows it
    /// (`getEmailSentThrough`): the mail server's host, or the provider's name, with its region
    /// for Amazon SES. None while no host is set. Never a key, a username or a password.
    pub fn sent_through(&self) -> Option<String> {
        let server_type = non_empty(self.email_server_type.as_deref()).unwrap_or("Custom SMTP");
        match server_type {
            "Sendgrid" => return Some("SendGrid".to_string()),
            "Amazon SES" => {
                return Some(match non_empty(self.amazon_ses_region.as_deref()) {
                    Some(region) => format!("Amazon SES ({})", region.to_lowercase()),
                    None => "Amazon SES".to_string(),
                })
            }
            "Mailgun" | "Postmark" | "Resend" => return Some(server_type.to_string()),
            _ => {}
        }
        if non_empty(self.smtp_transport_type.as_deref())
            .is_some_and(|transport| transport.eq_ignore_ascii_case("Microsoft Graph"))
        {
            return Some("Microsoft Graph".to_string());
        }
        non_empty(self.smtp_host.as_deref()).map(str::to_string)
    }
}

/// High-level sending state for the email channel (`ServerSendingState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ServerSendingState {
    /// Required settings are missing or incomplete.
    NotSetUp,
    /// Settings are complete, no send has been recorded yet.
    Untested,
    /// Settings are complete and the last recorded send succeeded.
    Working,
    /// Settings are complete and sending is currently recorded as failing.
    Failing,
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

/// Validates an AWS region code (e.g. `us-east-1`, `eu-central-1`, `us-gov-west-1`).
fn is_valid_aws_region(region: &str) -> bool {
    let lower = region.trim().to_ascii_lowercase();
    let parts: Vec<&str> = lower.split('-').collect();
    if parts.len() < 3 || parts.len() > 4 {
        return false;
    }
    let last = parts.last().copied().unwrap_or_default();
    !last.is_empty()
        && last.chars().all(|c| c.is_ascii_digit())
        && parts[..parts.len() - 1]
            .iter()
            .all(|part| !part.is_empty() && part.chars().all(|c| c.is_ascii_lowercase()))
}

/// Validates a Mailgun sending domain (matching `isMailgunDomain`).
fn is_valid_mailgun_domain(domain: &str) -> bool {
    let trimmed = domain.trim().to_ascii_lowercase();
    if trimmed.is_empty() || trimmed.len() > 253 || trimmed.contains("://") || trimmed.contains('/')
    {
        return false;
    }
    let labels: Vec<&str> = trimmed.split('.').collect();
    labels.len() >= 2
        && labels.iter().all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

/// Reads `GLOBAL_EMAIL_*` environment variables when `GLOBAL_EMAIL_SERVER_TYPE`
/// is set (`ServerEmailEnvironment.read`). Returns `None` when not set.
pub fn email_config_from_env(env: &EnvSource) -> Option<Result<ServerEmailConfig, String>> {
    let raw_type = env.get_non_empty("GLOBAL_EMAIL_SERVER_TYPE")?;
    let canonical_type = match raw_type.trim().to_ascii_lowercase().as_str() {
        "custom smtp" | "smtp" | "custom_smtp" | "custom-smtp" => "Custom SMTP",
        "sendgrid" => "Sendgrid",
        "amazon ses" | "amazon_ses" | "amazon-ses" | "ses" => "Amazon SES",
        "mailgun" => "Mailgun",
        "postmark" => "Postmark",
        "resend" => "Resend",
        _ => {
            return Some(Err(format!(
                "GLOBAL_EMAIL_SERVER_TYPE has an unrecognized value: {raw_type}"
            )));
        }
    };

    let from_email = env.get_non_empty("GLOBAL_EMAIL_FROM_EMAIL");
    let from_name = env.get_non_empty("GLOBAL_EMAIL_FROM_NAME");
    let smtp_port = match env.get_non_empty("GLOBAL_EMAIL_SMTP_PORT") {
        Some(raw) => match raw.trim().parse::<i32>() {
            Ok(port) if (1..=65535).contains(&port) => Some(port),
            _ => {
                return Some(Err(
                    "GLOBAL_EMAIL_SMTP_PORT must be a port number between 1 and 65535.".to_string(),
                ));
            }
        },
        None => None,
    };
    let smtp_transport_type = env.get_non_empty("GLOBAL_EMAIL_SMTP_TRANSPORT").map(|v| {
        match v.trim().to_ascii_lowercase().as_str() {
            "microsoft graph" | "microsoft_graph" | "microsoft-graph" | "graph" => {
                "Microsoft Graph".to_string()
            }
            _ => "SMTP".to_string(),
        }
    });
    let smtp_auth_type = env.get_non_empty("GLOBAL_EMAIL_SMTP_AUTH_TYPE").map(|v| {
        match v.trim().to_ascii_lowercase().as_str() {
            "oauth" | "oauth2" => "OAuth".to_string(),
            "none" => "None".to_string(),
            _ => "Username and Password".to_string(),
        }
    });
    let ses_auth = env
        .get_non_empty("GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE")
        .map(|v| match v.trim().to_ascii_lowercase().as_str() {
            "server iam role" | "server_iam_role" | "server-iam-role" | "iam" | "iam_role" => {
                "Server IAM Role".to_string()
            }
            _ => "Access Key".to_string(),
        });

    Some(Ok(ServerEmailConfig {
        email_server_type: Some(canonical_type.to_string()),
        smtp_transport_type,
        smtp_auth_type,
        smtp_host: env.get_non_empty("GLOBAL_EMAIL_SMTP_HOST"),
        smtp_port,
        smtp_username: env.get_non_empty("GLOBAL_EMAIL_SMTP_USERNAME"),
        smtp_password: env.get_non_empty("GLOBAL_EMAIL_SMTP_PASSWORD"),
        smtp_from_email: from_email.clone(),
        smtp_from_name: from_name.clone(),
        smtp_client_id: env.get_non_empty("GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID"),
        smtp_client_secret: env.get_non_empty("GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET"),
        smtp_token_url: env.get_non_empty("GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL"),
        sendgrid_api_key: env.get_non_empty("GLOBAL_EMAIL_SENDGRID_API_KEY"),
        sendgrid_from_email: from_email.clone(),
        sendgrid_from_name: from_name,
        amazon_ses_authentication_type: ses_auth,
        amazon_ses_access_key_id: env.get_non_empty("GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID"),
        amazon_ses_secret_access_key: env
            .get_non_empty("GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY"),
        amazon_ses_region: env.get_non_empty("GLOBAL_EMAIL_AMAZON_SES_REGION"),
        amazon_ses_from_email: from_email.clone(),
        mailgun_api_key: env.get_non_empty("GLOBAL_EMAIL_MAILGUN_API_KEY"),
        mailgun_domain: env.get_non_empty("GLOBAL_EMAIL_MAILGUN_DOMAIN"),
        mailgun_from_email: from_email.clone(),
        postmark_server_token: env.get_non_empty("GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN"),
        postmark_from_email: from_email.clone(),
        resend_api_key: env.get_non_empty("GLOBAL_EMAIL_RESEND_API_KEY"),
        resend_from_email: from_email,
        server_sending_health: None,
    }))
}

/// Returns `None` when `config` (or `GLOBAL_EMAIL_*` env) has complete email
/// settings, or `Some(reason)` describing what is missing
/// (`ServerChannelSetup.getEmailSetUpProblem`).
pub fn email_setup_problem(row: Option<&ServerEmailConfig>, env: &EnvSource) -> Option<String> {
    match email_config_from_env(env) {
        Some(Err(problem)) => Some(problem),
        Some(Ok(env_cfg)) => email_config_problem(&env_cfg),
        None => match row {
            Some(cfg) => email_config_problem(cfg),
            None => Some("Nothing is set up for email.".to_string()),
        },
    }
}

/// What `effective`, the settings email is sent with, is missing before it can send one; `None`
/// when it is complete.
pub fn email_config_problem(effective: &ServerEmailConfig) -> Option<String> {
    let server_type = non_empty(effective.email_server_type.as_deref()).unwrap_or("Custom SMTP");
    match server_type {
        "Sendgrid" => {
            if non_empty(effective.sendgrid_api_key.as_deref()).is_none() {
                return Some("SendGrid API key is not set.".to_string());
            }
            if non_empty(effective.sendgrid_from_email.as_deref()).is_none() {
                return Some("SendGrid From Email is not set.".to_string());
            }
            if non_empty(effective.sendgrid_from_name.as_deref()).is_none() {
                return Some("SendGrid From Name is not set.".to_string());
            }
            None
        }
        "Amazon SES" => {
            let uses_iam_role = non_empty(effective.amazon_ses_authentication_type.as_deref())
                .is_some_and(|v| v.eq_ignore_ascii_case("Server IAM Role"));
            if !uses_iam_role && non_empty(effective.amazon_ses_access_key_id.as_deref()).is_none()
            {
                return Some("Amazon SES Access Key ID is not set.".to_string());
            }
            if !uses_iam_role
                && non_empty(effective.amazon_ses_secret_access_key.as_deref()).is_none()
            {
                return Some("Amazon SES Secret Access Key is not set.".to_string());
            }
            let region = non_empty(effective.amazon_ses_region.as_deref()).unwrap_or_default();
            if !is_valid_aws_region(region) {
                return Some("Amazon SES AWS Region is not set.".to_string());
            }
            if non_empty(effective.amazon_ses_from_email.as_deref()).is_none() {
                return Some("Amazon SES From Email is not set.".to_string());
            }
            None
        }
        "Mailgun" => {
            if non_empty(effective.mailgun_api_key.as_deref()).is_none() {
                return Some("Mailgun API key is not set.".to_string());
            }
            let domain = non_empty(effective.mailgun_domain.as_deref()).unwrap_or_default();
            if !is_valid_mailgun_domain(domain) {
                return Some("Mailgun domain is not set.".to_string());
            }
            if non_empty(effective.mailgun_from_email.as_deref()).is_none() {
                return Some("Mailgun From Email is not set.".to_string());
            }
            None
        }
        "Postmark" => {
            if non_empty(effective.postmark_server_token.as_deref()).is_none() {
                return Some("Postmark Server API Token is not set.".to_string());
            }
            if non_empty(effective.postmark_from_email.as_deref()).is_none() {
                return Some("Postmark From Email is not set.".to_string());
            }
            None
        }
        "Resend" => {
            if non_empty(effective.resend_api_key.as_deref()).is_none() {
                return Some("Resend API key is not set.".to_string());
            }
            if non_empty(effective.resend_from_email.as_deref()).is_none() {
                return Some("Resend From Email is not set.".to_string());
            }
            None
        }
        _ => custom_smtp_problem(effective),
    }
}

fn custom_smtp_problem(config: &ServerEmailConfig) -> Option<String> {
    let is_graph = non_empty(config.smtp_transport_type.as_deref())
        .is_some_and(|v| v.eq_ignore_ascii_case("Microsoft Graph"));
    let provider = if is_graph { "Microsoft Graph" } else { "SMTP" };

    // A port alone is nothing filled in (#7458).
    let anything_set = if is_graph {
        non_empty(config.smtp_from_email.as_deref()).is_some()
            || non_empty(config.smtp_client_id.as_deref()).is_some()
            || non_empty(config.smtp_client_secret.as_deref()).is_some()
            || non_empty(config.smtp_token_url.as_deref()).is_some()
    } else {
        non_empty(config.smtp_from_email.as_deref()).is_some()
            || non_empty(config.smtp_host.as_deref()).is_some()
            || non_empty(config.smtp_username.as_deref()).is_some()
            || non_empty(config.smtp_password.as_deref()).is_some()
            || non_empty(config.smtp_from_name.as_deref()).is_some()
    };
    if !anything_set {
        return Some("Nothing is set up for email.".to_string());
    }

    if non_empty(config.smtp_from_email.as_deref()).is_none() {
        return Some(format!("{provider} From Email is not set."));
    }
    if non_empty(config.smtp_from_name.as_deref()).is_none() {
        return Some(format!("{provider} From Name is not set."));
    }
    if !is_graph {
        if non_empty(config.smtp_host.as_deref()).is_none() {
            return Some("SMTP Host is not set.".to_string());
        }
        if config.smtp_port.is_none_or(|p| p <= 0) {
            return Some("SMTP Port is not set.".to_string());
        }
    }

    let auth_type = if is_graph {
        "OAuth"
    } else {
        non_empty(config.smtp_auth_type.as_deref()).unwrap_or("Username and Password")
    };
    if auth_type.eq_ignore_ascii_case("OAuth") {
        if !is_graph && non_empty(config.smtp_username.as_deref()).is_none() {
            return Some("SMTP Username is not set.".to_string());
        }
        if non_empty(config.smtp_client_id.as_deref()).is_none() {
            return Some(format!("{provider} OAuth Client ID is not set."));
        }
        if non_empty(config.smtp_client_secret.as_deref()).is_none() {
            return Some(format!("{provider} OAuth Client Secret is not set."));
        }
        if non_empty(config.smtp_token_url.as_deref()).is_none() {
            return Some(format!("{provider} OAuth Token URL is not set."));
        }
    }
    None
}

/// Evaluates the email channel's `(ServerSendingState, has_worked)` from
/// `row` and `env` (`ServerSendingStatus.getStatusFrom`).
pub fn email_sending_state(
    row: Option<&ServerEmailConfig>,
    env: &EnvSource,
) -> (ServerSendingState, bool) {
    if email_setup_problem(row, env).is_some() {
        return (ServerSendingState::NotSetUp, false);
    }
    let entry = row
        .and_then(|cfg| cfg.server_sending_health.as_ref())
        .and_then(|health| health.get("email"))
        .and_then(Value::as_object);
    let Some(entry) = entry else {
        return (ServerSendingState::Untested, false);
    };
    let is_set = |key: &str| non_empty(entry.get(key).and_then(Value::as_str)).is_some();
    // Node keeps when a send last went out as `lastSucceededAt` alone; this server writes
    // `lastWorkedAt` beside it. A server that came from Node may hold only the first.
    let has_worked = is_set("lastSucceededAt") || is_set("lastWorkedAt");
    let is_failing = ["failingSince", "deliveryFailingSince", "credentialsProblem"]
        .into_iter()
        .any(is_set);
    if is_failing {
        (ServerSendingState::Failing, has_worked)
    } else if has_worked {
        (ServerSendingState::Working, true)
    } else {
        (ServerSendingState::Untested, false)
    }
}

/// Whether this server can send email publicly (`ServerSendingStatus.canSendEmailPubliclyFrom`):
/// `false` while email is not set up, or is failing and has never succeeded; `true` otherwise.
pub fn can_send_email_publicly(row: Option<&ServerEmailConfig>, env: &EnvSource) -> bool {
    let (state, has_worked) = email_sending_state(row, env);
    if state == ServerSendingState::NotSetUp {
        return false;
    }
    if state == ServerSendingState::Failing && !has_worked {
        return false;
    }
    true
}

/// Whether this server's email is known to be not set up
/// (`ServerSendingStatus.isEmailKnownNotSetUp`): returns `false` when no
/// `GlobalConfig` row exists (and no `GLOBAL_EMAIL_SERVER_TYPE` env is set).
pub fn is_email_known_not_set_up(row: Option<&ServerEmailConfig>, env: &EnvSource) -> bool {
    if env.get_non_empty("GLOBAL_EMAIL_SERVER_TYPE").is_some() {
        return email_setup_problem(row, env).is_some();
    }
    let Some(cfg) = row else {
        return false;
    };
    email_setup_problem(Some(cfg), env).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn empty_env() -> EnvSource {
        EnvSource::from_pairs(std::iter::empty::<(&str, &str)>())
    }

    #[test]
    fn empty_config_or_port_only_is_not_set_up() {
        let env = empty_env();
        assert!(!can_send_email_publicly(None, &env));
        assert!(!is_email_known_not_set_up(None, &env));

        let port_only = ServerEmailConfig {
            smtp_port: Some(25),
            ..Default::default()
        };
        assert!(!can_send_email_publicly(Some(&port_only), &env));
        assert!(is_email_known_not_set_up(Some(&port_only), &env));
    }

    #[test]
    fn configured_smtp_and_health_states_match_node() {
        let env = empty_env();
        let mut cfg = ServerEmailConfig {
            email_server_type: Some("Custom SMTP".to_string()),
            smtp_host: Some("smtp.example.com".to_string()),
            smtp_port: Some(587),
            smtp_from_email: Some("noreply@example.com".to_string()),
            smtp_from_name: Some("OneUptime".to_string()),
            ..Default::default()
        };
        // Untested configured SMTP -> canSendPublicly = true
        assert!(can_send_email_publicly(Some(&cfg), &env));
        assert!(!is_email_known_not_set_up(Some(&cfg), &env));

        // Failing and never worked -> canSendPublicly = false
        cfg.server_sending_health = Some(json!({
            "email": { "failingSince": "2026-12-14T10:00:00Z" }
        }));
        assert!(!can_send_email_publicly(Some(&cfg), &env));
        assert!(!is_email_known_not_set_up(Some(&cfg), &env));

        // Failing but previously worked -> canSendPublicly = true, whichever server wrote when it
        // last worked: Node keeps `lastSucceededAt` alone.
        for worked in ["lastSucceededAt", "lastWorkedAt"] {
            cfg.server_sending_health = Some(json!({
                "email": {
                    worked: "2026-12-13T10:00:00Z",
                    "failingSince": "2026-12-14T10:00:00Z"
                }
            }));
            assert!(can_send_email_publicly(Some(&cfg), &env), "{worked}");
        }

        // What went out was not delivered, or the provider refused the credentials when they were
        // last checked: that is failing too, so an email that never worked cannot be sent.
        for failing in ["deliveryFailingSince", "credentialsProblem"] {
            cfg.server_sending_health = Some(json!({
                "email": { failing: "2026-12-14T10:00:00Z" }
            }));
            assert_eq!(
                email_sending_state(Some(&cfg), &env),
                (ServerSendingState::Failing, false),
                "{failing}"
            );
            assert!(!can_send_email_publicly(Some(&cfg), &env), "{failing}");
        }
    }

    #[test]
    fn global_email_env_overrides_database_row() {
        let env = EnvSource::from_pairs([
            ("GLOBAL_EMAIL_SERVER_TYPE", "resend"),
            ("GLOBAL_EMAIL_RESEND_API_KEY", "re_live_123"),
            ("GLOBAL_EMAIL_FROM_EMAIL", "alerts@example.com"),
        ]);
        assert!(can_send_email_publicly(None, &env));
        assert!(!is_email_known_not_set_up(None, &env));

        let bad_env = EnvSource::from_pairs([
            ("GLOBAL_EMAIL_SERVER_TYPE", "resend"),
            ("GLOBAL_EMAIL_FROM_EMAIL", "alerts@example.com"),
        ]);
        assert!(!can_send_email_publicly(None, &bad_env));
        assert!(is_email_known_not_set_up(None, &bad_env));
    }

    #[test]
    fn provider_setup_checks_cover_sendgrid_ses_mailgun_postmark_and_graph() {
        let env = empty_env();

        let sg = ServerEmailConfig {
            email_server_type: Some("Sendgrid".to_string()),
            sendgrid_api_key: Some("SG.key".to_string()),
            sendgrid_from_email: Some("a@b.com".to_string()),
            sendgrid_from_name: Some("OU".to_string()),
            ..Default::default()
        };
        assert!(can_send_email_publicly(Some(&sg), &env));

        let ses_iam = ServerEmailConfig {
            email_server_type: Some("Amazon SES".to_string()),
            amazon_ses_authentication_type: Some("Server IAM Role".to_string()),
            amazon_ses_region: Some("us-east-1".to_string()),
            amazon_ses_from_email: Some("a@b.com".to_string()),
            ..Default::default()
        };
        assert!(can_send_email_publicly(Some(&ses_iam), &env));

        let mg = ServerEmailConfig {
            email_server_type: Some("Mailgun".to_string()),
            mailgun_api_key: Some("key-1".to_string()),
            mailgun_domain: Some("mg.example.com".to_string()),
            mailgun_from_email: Some("a@b.com".to_string()),
            ..Default::default()
        };
        assert!(can_send_email_publicly(Some(&mg), &env));

        let pm = ServerEmailConfig {
            email_server_type: Some("Postmark".to_string()),
            postmark_server_token: Some("pm-tok".to_string()),
            postmark_from_email: Some("a@b.com".to_string()),
            ..Default::default()
        };
        assert!(can_send_email_publicly(Some(&pm), &env));

        let graph = ServerEmailConfig {
            email_server_type: Some("Custom SMTP".to_string()),
            smtp_transport_type: Some("Microsoft Graph".to_string()),
            smtp_from_email: Some("a@b.com".to_string()),
            smtp_from_name: Some("OU".to_string()),
            smtp_client_id: Some("cid".to_string()),
            smtp_client_secret: Some("csec".to_string()),
            smtp_token_url: Some(
                "https://login.microsoftonline.com/t/oauth2/v2.0/token".to_string(),
            ),
            ..Default::default()
        };
        assert!(can_send_email_publicly(Some(&graph), &env));
    }

    #[test]
    fn env_parsing_and_missing_field_diagnostics_cover_all_providers_and_health_states() {
        // Env aliases, invalid server type, invalid ports, transport/auth/SES auth variants.
        for (raw, expected) in [
            ("smtp", "Custom SMTP"),
            ("sendgrid", "Sendgrid"),
            ("ses", "Amazon SES"),
            ("mailgun", "Mailgun"),
            ("postmark", "Postmark"),
        ] {
            let env = EnvSource::from_pairs([
                ("GLOBAL_EMAIL_SERVER_TYPE", raw),
                ("GLOBAL_EMAIL_SMTP_PORT", "587"),
                ("GLOBAL_EMAIL_SMTP_TRANSPORT", "graph"),
                ("GLOBAL_EMAIL_SMTP_AUTH_TYPE", "oauth"),
                ("GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE", "iam"),
            ]);
            let cfg = email_config_from_env(&env);
            assert!(
                matches!(cfg, Some(Ok(ref c)) if c.email_server_type.as_deref() == Some(expected))
            );
        }
        let env_none_auth = EnvSource::from_pairs([
            ("GLOBAL_EMAIL_SERVER_TYPE", "custom_smtp"),
            ("GLOBAL_EMAIL_SMTP_TRANSPORT", "smtp"),
            ("GLOBAL_EMAIL_SMTP_AUTH_TYPE", "none"),
            ("GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE", "access_key"),
        ]);
        assert!(matches!(
            email_config_from_env(&env_none_auth),
            Some(Ok(ref c))
                if c.smtp_transport_type.as_deref() == Some("SMTP")
                    && c.smtp_auth_type.as_deref() == Some("None")
                    && c.amazon_ses_authentication_type.as_deref() == Some("Access Key")
        ));
        let env_default_auth = EnvSource::from_pairs([
            ("GLOBAL_EMAIL_SERVER_TYPE", "custom-smtp"),
            ("GLOBAL_EMAIL_SMTP_AUTH_TYPE", "password"),
        ]);
        assert!(matches!(
            email_config_from_env(&env_default_auth),
            Some(Ok(ref c)) if c.smtp_auth_type.as_deref() == Some("Username and Password")
        ));

        let bad_type = EnvSource::from_pairs([("GLOBAL_EMAIL_SERVER_TYPE", "carrier-pigeon")]);
        assert!(
            email_setup_problem(None, &bad_type).is_some_and(|m| m.contains("unrecognized value"))
        );

        let bad_port = EnvSource::from_pairs([
            ("GLOBAL_EMAIL_SERVER_TYPE", "smtp"),
            ("GLOBAL_EMAIL_SMTP_PORT", "70000"),
        ]);
        assert!(email_setup_problem(None, &bad_port).is_some_and(|m| m.contains("65535")));

        let env = empty_env();
        // SendGrid missing each field.
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Sendgrid".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("API key")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Sendgrid".into()),
                sendgrid_api_key: Some("k".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("From Email")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Sendgrid".into()),
                sendgrid_api_key: Some("k".into()),
                sendgrid_from_email: Some("a@b.com".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("From Name")));

        // Amazon SES missing access key, secret, bad region, from email.
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Amazon SES".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("Access Key ID")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Amazon SES".into()),
                amazon_ses_access_key_id: Some("AKIA".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("Secret Access Key")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Amazon SES".into()),
                amazon_ses_access_key_id: Some("AKIA".into()),
                amazon_ses_secret_access_key: Some("SEC".into()),
                amazon_ses_region: Some("invalid".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("AWS Region")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Amazon SES".into()),
                amazon_ses_access_key_id: Some("AKIA".into()),
                amazon_ses_secret_access_key: Some("SEC".into()),
                amazon_ses_region: Some("us-gov-west-1".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("From Email")));

        // Mailgun, Postmark, Resend missing fields & invalid Mailgun domain.
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Mailgun".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("Mailgun API key")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Mailgun".into()),
                mailgun_api_key: Some("k".into()),
                mailgun_domain: Some("https://bad/domain".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("Mailgun domain")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Mailgun".into()),
                mailgun_api_key: Some("k".into()),
                mailgun_domain: Some("mg.example.com".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("Mailgun From Email")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Postmark".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("Postmark Server API Token")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Postmark".into()),
                postmark_server_token: Some("tok".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("Postmark From Email")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Resend".into()),
                resend_api_key: Some("re_1".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("Resend From Email")));

        // Custom SMTP & Microsoft Graph missing each field.
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Custom SMTP".into()),
                smtp_host: Some("smtp.example.com".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("SMTP From Email")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Custom SMTP".into()),
                smtp_from_email: Some("a@b.com".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("SMTP From Name")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Custom SMTP".into()),
                smtp_from_email: Some("a@b.com".into()),
                smtp_from_name: Some("OU".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("SMTP Host")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Custom SMTP".into()),
                smtp_from_email: Some("a@b.com".into()),
                smtp_from_name: Some("OU".into()),
                smtp_host: Some("smtp.example.com".into()),
                smtp_port: Some(0),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("SMTP Port")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Custom SMTP".into()),
                smtp_from_email: Some("a@b.com".into()),
                smtp_from_name: Some("OU".into()),
                smtp_host: Some("smtp.example.com".into()),
                smtp_port: Some(587),
                smtp_auth_type: Some("OAuth".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("SMTP Username")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Custom SMTP".into()),
                smtp_transport_type: Some("Microsoft Graph".into()),
                smtp_from_email: Some("a@b.com".into()),
                smtp_from_name: Some("OU".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("OAuth Client ID")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Custom SMTP".into()),
                smtp_transport_type: Some("Microsoft Graph".into()),
                smtp_from_email: Some("a@b.com".into()),
                smtp_from_name: Some("OU".into()),
                smtp_client_id: Some("cid".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("OAuth Client Secret")));
        assert!(email_setup_problem(
            Some(&ServerEmailConfig {
                email_server_type: Some("Custom SMTP".into()),
                smtp_transport_type: Some("Microsoft Graph".into()),
                smtp_from_email: Some("a@b.com".into()),
                smtp_from_name: Some("OU".into()),
                smtp_client_id: Some("cid".into()),
                smtp_client_secret: Some("csec".into()),
                ..Default::default()
            }),
            &env
        )
        .is_some_and(|m| m.contains("OAuth Token URL")));

        // Working & empty-health Untested states.
        let mut working = ServerEmailConfig {
            email_server_type: Some("Resend".into()),
            resend_api_key: Some("re_1".into()),
            resend_from_email: Some("a@b.com".into()),
            server_sending_health: Some(
                json!({ "email": { "lastWorkedAt": "2026-12-20T00:00:00Z" } }),
            ),
            ..Default::default()
        };
        assert_eq!(
            email_sending_state(Some(&working), &env),
            (ServerSendingState::Working, true)
        );
        working.server_sending_health = Some(json!({ "email": {} }));
        assert_eq!(
            email_sending_state(Some(&working), &env),
            (ServerSendingState::Untested, false)
        );
    }
}
