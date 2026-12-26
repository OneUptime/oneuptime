//! Server email sending status (`ServerSendingStatus` / `ServerChannelSetup`)
//! and Enterprise seat-limit check trait (`SeatLimitChecker`) (#13938, #13904).
//!
//! Determines whether a self-hosted server's own email settings are configured
//! and capable of delivering publicly (`can_send_email_publicly`), or are
//! known to be unconfigured (`is_email_known_not_set_up`), matching Node's
//! `ServerSendingStatus.ts`, `ServerChannelSetup.ts`, and `ServerEmailSettings.ts`.

use crate::server_email::{is_aws_region, is_mailgun_domain, server_email_environment};
use crate::set_up_problems::{email_setting_not_set, AWS_REGION, EMAIL_NOT_SET_UP, MAILGUN_DOMAIN};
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
    /// `smtpScope`
    pub smtp_scope: Option<String>,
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

/// Whether the server's email is set up, with no setting missing: by the `GLOBAL_EMAIL_`
/// variables, once `GLOBAL_EMAIL_SERVER_TYPE` is set, else by what is saved, `row`.
pub fn is_email_set_up(row: Option<&ServerEmailConfig>, env: &EnvSource) -> bool {
    email_set_up_problem(row, env).is_none()
}

/// What `saved`, the settings saved under Settings > Emails, lacks before it can send an email, as
/// that page names it (`ServerChannelSetup.readEmailSetUpProblem`); `None` when it is complete.
pub fn email_config_problem(saved: &ServerEmailConfig) -> Option<String> {
    let server_type = non_empty(saved.email_server_type.as_deref()).unwrap_or("Custom SMTP");
    match server_type {
        "Sendgrid" => first_not_set(
            "SendGrid",
            &[
                (&saved.sendgrid_api_key, "API Key"),
                (&saved.sendgrid_from_email, "From Email"),
                (&saved.sendgrid_from_name, "From Name"),
            ],
        ),
        "Amazon SES" => {
            let uses_iam_role = non_empty(saved.amazon_ses_authentication_type.as_deref())
                .is_some_and(|v| v.eq_ignore_ascii_case("Server IAM Role"));
            let region = saved.amazon_ses_region.clone();
            let region = region.filter(|region| is_aws_region(region));
            let mut needed = Vec::new();
            if !uses_iam_role {
                needed.push((&saved.amazon_ses_access_key_id, "Access Key ID"));
                needed.push((&saved.amazon_ses_secret_access_key, "Secret Access Key"));
            }
            needed.push((&region, AWS_REGION));
            needed.push((&saved.amazon_ses_from_email, "From Email"));
            first_not_set("Amazon SES", &needed)
        }
        "Mailgun" => {
            let domain = saved.mailgun_domain.clone();
            let domain = domain.filter(|domain| is_mailgun_domain(domain));
            first_not_set(
                "Mailgun",
                &[
                    (&saved.mailgun_api_key, "API Key"),
                    (&domain, MAILGUN_DOMAIN),
                    (&saved.mailgun_from_email, "From Email"),
                ],
            )
        }
        "Postmark" => first_not_set(
            "Postmark",
            &[
                (&saved.postmark_server_token, "Server API Token"),
                (&saved.postmark_from_email, "From Email"),
            ],
        ),
        "Resend" => first_not_set(
            "Resend",
            &[
                (&saved.resend_api_key, "API Key"),
                (&saved.resend_from_email, "From Email"),
            ],
        ),
        _ => custom_smtp_problem(saved),
    }
}

/// The first of `needed`, `provider`'s settings and their names, that is blank.
fn first_not_set(provider: &str, needed: &[(&Option<String>, &str)]) -> Option<String> {
    needed
        .iter()
        .find(|(value, _)| non_empty(value.as_deref()).is_none())
        .map(|(_, name)| email_setting_not_set(provider, name))
}

fn custom_smtp_problem(saved: &ServerEmailConfig) -> Option<String> {
    let is_graph = non_empty(saved.smtp_transport_type.as_deref())
        .is_some_and(|v| v.eq_ignore_ascii_case("Microsoft Graph"));
    // A port alone is nothing filled in (#7458).
    let filled_in = if is_graph {
        vec![
            &saved.smtp_from_email,
            &saved.smtp_client_id,
            &saved.smtp_client_secret,
            &saved.smtp_token_url,
        ]
    } else {
        vec![
            &saved.smtp_from_email,
            &saved.smtp_host,
            &saved.smtp_username,
            &saved.smtp_password,
            &saved.smtp_from_name,
        ]
    };
    if filled_in
        .iter()
        .all(|value| non_empty(value.as_deref()).is_none())
    {
        return Some(EMAIL_NOT_SET_UP.to_owned());
    }

    let port = saved.smtp_port.filter(|port| *port > 0);
    let port = port.map(|port| port.to_string());
    let mut needed = vec![
        (&saved.smtp_from_email, "From Email"),
        (&saved.smtp_from_name, "From Name"),
    ];
    if !is_graph {
        needed.push((&saved.smtp_host, "Host"));
        needed.push((&port, "Port"));
    }
    let signs_in_with_oauth = is_graph
        || non_empty(saved.smtp_auth_type.as_deref())
            .is_some_and(|auth_type| auth_type.eq_ignore_ascii_case("OAuth"));
    if signs_in_with_oauth {
        if !is_graph {
            needed.push((&saved.smtp_username, "Username"));
        }
        needed.extend([
            (&saved.smtp_client_id, "OAuth Client ID"),
            (&saved.smtp_client_secret, "OAuth Client Secret"),
            (&saved.smtp_token_url, "OAuth Token URL"),
            (&saved.smtp_scope, "OAuth Scope"),
        ]);
    }
    first_not_set(if is_graph { "Microsoft Graph" } else { "SMTP" }, &needed)
}

/// Evaluates the email channel's `(ServerSendingState, has_worked)` from
/// `row` and `env` (`ServerSendingStatus.getStatusFrom`).
pub fn email_sending_state(
    row: Option<&ServerEmailConfig>,
    env: &EnvSource,
) -> (ServerSendingState, bool) {
    if !is_email_set_up(row, env) {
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
    let is_known = row.is_some() || env.get_non_empty("GLOBAL_EMAIL_SERVER_TYPE").is_some();
    is_known && !is_email_set_up(row, env)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server_email::SERVER_EMAIL_ENVIRONMENT_PROBLEM;
    use crate::set_up_problems::set_up_problem_words;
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
            smtp_scope: Some("https://graph.microsoft.com/.default".to_string()),
            ..Default::default()
        };
        assert!(can_send_email_publicly(Some(&graph), &env));
    }

    /// Email is set up by the `GLOBAL_EMAIL_` variables when the server sends with them, however
    /// they are spelled, and is not when something is wrong with them: what is saved counts for
    /// nothing then.
    #[test]
    fn the_variables_set_email_up_when_the_server_sends_with_them() {
        type Variables<'a> = &'a [(&'a str, &'a str)];
        type Values<'a> = &'a [&'a str];
        let from = [
            ("GLOBAL_EMAIL_FROM_EMAIL", "alerts@example.com"),
            ("GLOBAL_EMAIL_FROM_NAME", "OneUptime"),
        ];
        let smtp = [
            ("GLOBAL_EMAIL_SERVER_TYPE", "custom-smtp"),
            ("GLOBAL_EMAIL_SMTP_HOST", "smtp.example.com"),
            ("GLOBAL_EMAIL_SMTP_PORT", "587"),
        ];
        let graph = [
            ("GLOBAL_EMAIL_SERVER_TYPE", "custom-smtp"),
            ("GLOBAL_EMAIL_SMTP_TRANSPORT", "microsoft-graph"),
            ("GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_ID", "client"),
            ("GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET", "secret"),
            (
                "GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL",
                "https://login.example.com/token",
            ),
            ("GLOBAL_EMAIL_SMTP_OAUTH_SCOPE", "mail.send"),
        ];
        let ses = [
            ("GLOBAL_EMAIL_SERVER_TYPE", "amazon-ses"),
            ("GLOBAL_EMAIL_AMAZON_SES_ACCESS_KEY_ID", "AKIA"),
            ("GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY", "secret"),
            ("GLOBAL_EMAIL_AMAZON_SES_REGION", "eu-west-1"),
        ];
        let mailgun = [
            ("GLOBAL_EMAIL_SERVER_TYPE", "mailgun"),
            ("GLOBAL_EMAIL_MAILGUN_API_KEY", "key-1"),
            ("GLOBAL_EMAIL_MAILGUN_DOMAIN", "mg.example.com"),
        ];
        // Settings that send, one variable of them, what it can hold, and what it cannot.
        let cases: [(Variables<'_>, &str, Values<'_>, Values<'_>); 11] = [
            (
                &smtp,
                "GLOBAL_EMAIL_SERVER_TYPE",
                &["custom-smtp", "Custom SMTP", "CUSTOM_SMTP", " smtp "],
                &["mail", "ses"],
            ),
            (
                &smtp,
                "GLOBAL_EMAIL_SMTP_HOST",
                &["mail.internal", "10.0.0.8"],
                &["", "smtp.example.com:587", "https://smtp.example.com"],
            ),
            (
                &smtp,
                "GLOBAL_EMAIL_SMTP_PORT",
                &["25", " 465 "],
                &["", "0", "70000", "+587"],
            ),
            (
                &smtp,
                "GLOBAL_EMAIL_SMTP_REQUIRE_TLS",
                &["", "true", "False"],
                &["yes"],
            ),
            (
                &smtp,
                "GLOBAL_EMAIL_FROM_EMAIL",
                &["Alerts@Example.com"],
                &["", "alerts"],
            ),
            (
                &graph,
                "GLOBAL_EMAIL_SMTP_TRANSPORT",
                &["Microsoft Graph", "microsoft_graph", "MicrosoftGraph"],
                &["graph"],
            ),
            (
                &graph,
                "GLOBAL_EMAIL_SMTP_OAUTH_TOKEN_URL",
                &["https://login.example.com/oauth2/v2.0/token"],
                &["", "login.example.com/token"],
            ),
            (
                &ses,
                "GLOBAL_EMAIL_SERVER_TYPE",
                &["Amazon SES", "amazon_ses", "AmazonSES"],
                &["ses"],
            ),
            (
                &ses,
                "GLOBAL_EMAIL_AMAZON_SES_AUTHENTICATION_TYPE",
                &["", "Access Key", "Server IAM Role", "server_iam_role"],
                &["iam", "role"],
            ),
            (
                &ses,
                "GLOBAL_EMAIL_AMAZON_SES_REGION",
                &["US-East-1", "us-gov-west-1"],
                &["", "Frankfurt", "us-east-100"],
            ),
            (
                &mailgun,
                "GLOBAL_EMAIL_MAILGUN_DOMAIN",
                &["MG.example.com"],
                &["", "example", "https://mg.example.com", "10.0.0.1"],
            ),
        ];
        let saved = ServerEmailConfig {
            email_server_type: Some("Resend".to_string()),
            resend_api_key: Some("re_1".to_string()),
            resend_from_email: Some("alerts@example.com".to_string()),
            ..Default::default()
        };
        assert!(is_email_set_up(Some(&saved), &empty_env()));

        for (sends_with, variable, right, wrong) in cases {
            let right = right.iter().map(|value| (*value, true));
            let wrong = wrong.iter().map(|value| (*value, false));
            for (value, is_right) in right.chain(wrong) {
                let variables = from.iter().chain(sends_with).copied();
                let env = EnvSource::from_pairs(variables.chain([(variable, value)]));
                let problem = email_set_up_problem(Some(&saved), &env);
                let said = problem.as_deref().unwrap_or_default();
                assert_eq!(problem.is_none(), is_right, "{variable}: {value:?}: {said}");
                let named = format!("{SERVER_EMAIL_ENVIRONMENT_PROBLEM} {variable}");
                assert!(is_right || said.starts_with(&named), "{said}");
                assert_eq!(can_send_email_publicly(Some(&saved), &env), is_right);
                assert_eq!(is_email_known_not_set_up(None, &env), !is_right);
            }
        }
    }

    #[test]
    fn a_channel_is_working_once_something_was_sent_and_untested_until_then() {
        let env = empty_env();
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
        // Nothing kept, blank values, and a check of the credentials that found nothing.
        for untested in [
            json!({}),
            json!({ "failingSince": "  ", "credentialsProblem": null }),
            json!({ "credentialsCheckedAt": "2026-12-20T00:00:00Z", "credentialsUnchecked": "Timed out." }),
        ] {
            working.server_sending_health = Some(json!({ "email": untested }));
            assert_eq!(
                email_sending_state(Some(&working), &env),
                (ServerSendingState::Untested, false)
            );
            assert!(can_send_email_publicly(Some(&working), &env));
        }
    }

    /// Each provider's settings are asked for in the order of the page, by their names there, and
    /// each is asked for in words the Admin Dashboard has.
    #[test]
    fn the_first_setting_left_blank_is_named_as_the_emails_page_names_it(
    ) -> Result<(), serde_json::Error> {
        let token_url = "https://login.example.com/oauth2/token";
        let providers = [
            (
                "SendGrid",
                json!({ "email_server_type": "Sendgrid" }),
                vec![
                    ("API Key", "sendgrid_api_key", json!("SG.key")),
                    ("From Email", "sendgrid_from_email", json!("a@example.com")),
                    ("From Name", "sendgrid_from_name", json!("OneUptime")),
                ],
            ),
            (
                "Amazon SES",
                json!({ "email_server_type": "Amazon SES", "amazon_ses_region": "Frankfurt" }),
                vec![
                    ("Access Key ID", "amazon_ses_access_key_id", json!("AKIA")),
                    (
                        "Secret Access Key",
                        "amazon_ses_secret_access_key",
                        json!("s"),
                    ),
                    (AWS_REGION, "amazon_ses_region", json!("us-gov-west-1")),
                    (
                        "From Email",
                        "amazon_ses_from_email",
                        json!("a@example.com"),
                    ),
                ],
            ),
            (
                "Amazon SES",
                json!({
                    "email_server_type": "Amazon SES",
                    "amazon_ses_authentication_type": "Server IAM Role",
                }),
                vec![
                    (AWS_REGION, "amazon_ses_region", json!("eu-central-1")),
                    (
                        "From Email",
                        "amazon_ses_from_email",
                        json!("a@example.com"),
                    ),
                ],
            ),
            (
                "Mailgun",
                json!({ "email_server_type": "Mailgun", "mailgun_domain": "https://bad/domain" }),
                vec![
                    ("API Key", "mailgun_api_key", json!("key-1")),
                    (MAILGUN_DOMAIN, "mailgun_domain", json!("mg.example.com")),
                    ("From Email", "mailgun_from_email", json!("a@example.com")),
                ],
            ),
            (
                "Postmark",
                json!({ "email_server_type": "Postmark" }),
                vec![
                    ("Server API Token", "postmark_server_token", json!("token")),
                    ("From Email", "postmark_from_email", json!("a@example.com")),
                ],
            ),
            (
                "Resend",
                json!({ "email_server_type": "Resend" }),
                vec![
                    ("API Key", "resend_api_key", json!("re_1")),
                    ("From Email", "resend_from_email", json!("a@example.com")),
                ],
            ),
            (
                "SMTP",
                json!({ "smtp_password": "p", "smtp_port": 0 }),
                vec![
                    ("From Email", "smtp_from_email", json!("a@example.com")),
                    ("From Name", "smtp_from_name", json!("OneUptime")),
                    ("Host", "smtp_host", json!("smtp.example.com")),
                    ("Port", "smtp_port", json!(587)),
                ],
            ),
            (
                "SMTP",
                json!({ "smtp_host": "smtp.example.com", "smtp_port": 587, "smtp_auth_type": "OAuth" }),
                vec![
                    ("From Email", "smtp_from_email", json!("a@example.com")),
                    ("From Name", "smtp_from_name", json!("OneUptime")),
                    ("Username", "smtp_username", json!("a@example.com")),
                    ("OAuth Client ID", "smtp_client_id", json!("client")),
                    ("OAuth Client Secret", "smtp_client_secret", json!("s")),
                    ("OAuth Token URL", "smtp_token_url", json!(token_url)),
                    ("OAuth Scope", "smtp_scope", json!("mail.send")),
                ],
            ),
            (
                "Microsoft Graph",
                json!({ "smtp_transport_type": "Microsoft Graph", "smtp_token_url": token_url }),
                vec![
                    ("From Email", "smtp_from_email", json!("a@example.com")),
                    ("From Name", "smtp_from_name", json!("OneUptime")),
                    ("OAuth Client ID", "smtp_client_id", json!("client")),
                    ("OAuth Client Secret", "smtp_client_secret", json!("s")),
                    ("OAuth Scope", "smtp_scope", json!("mail.send")),
                ],
            ),
        ];
        for (provider, mut saved, needed) in providers {
            for (name, column, value) in needed {
                let config: ServerEmailConfig = serde_json::from_value(saved.clone())?;
                let problem = email_config_problem(&config).unwrap_or_default();
                let expected =
                    format!("{provider}: the {name} is not set under Settings > Emails.");
                assert_eq!(problem, expected);
                let words = set_up_problem_words(&problem);
                let filled_with = words.map(|words| words["values"].clone());
                assert_eq!(
                    filled_with,
                    Some(json!({ "provider": provider, "field": name }))
                );
                assert!(!is_email_set_up(Some(&config), &empty_env()), "{problem}");
                saved[column] = value;
            }
            let config: ServerEmailConfig = serde_json::from_value(saved)?;
            assert_eq!(email_config_problem(&config), None, "{provider}");
            assert!(is_email_set_up(Some(&config), &empty_env()), "{provider}");
        }

        // A port alone, or a name to send as, is what the form starts with.
        for nothing in [
            json!({}),
            json!({ "smtp_port": 25, "smtp_auth_type": "None" }),
            json!({ "smtp_transport_type": "Microsoft Graph", "smtp_from_name": "OneUptime" }),
        ] {
            let config: ServerEmailConfig = serde_json::from_value(nothing.clone())?;
            assert_eq!(
                email_config_problem(&config).as_deref(),
                Some(EMAIL_NOT_SET_UP),
                "{nothing}"
            );
        }
        Ok(())
    }
}
