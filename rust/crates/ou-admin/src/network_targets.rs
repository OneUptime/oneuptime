//! The hosts the Network check asks about (#12778, #14868, the Node release's
//! `NetworkCheckTargets`): the ones this server's settings use, and no others.
//!
//! Only a feature that is set up is checked: email once it would be sent, SMS
//! and calls through the gateway or Twilio, the WhatsApp and Telegram
//! channels, the Slack and Microsoft Teams apps, Let's Encrypt while OneUptime
//! orders certificates, the update check unless it is turned off, the server's
//! own LLM providers, the license server of a licensed Enterprise Edition, the
//! daily check-in with oneuptime.com unless it is turned off, and - while a
//! phone or tablet is registered for pushes - Expo or the push relay. A host
//! nothing uses is never asked about, so a network that rightly blocks it reads
//! as nothing wrong.
//!
//! [`build`] is the rule, from the settings a [`NetworkSettingsSource`] reads
//! (the Workers', which read the server's sending settings as the senders do).

use std::fmt::Debug;

use async_trait::async_trait;

use crate::network_check::{
    target_of_url, without_repeats, NetworkCheckService, NetworkCheckTarget,
};

/// The ACME directory OneUptime orders certificates from (`LETS_ENCRYPT_ACME_URL`).
pub const LETS_ENCRYPT_ACME_URL: &str = "https://acme-v02.api.letsencrypt.org/directory";
/// Each provider's API, as its sender writes it.
pub const SENDGRID_API_URL: &str = "https://api.sendgrid.com";
pub const POSTMARK_API_URL: &str = "https://api.postmarkapp.com";
pub const RESEND_API_URL: &str = "https://api.resend.com";
pub const MICROSOFT_GRAPH_MAIL_URL: &str = "https://graph.microsoft.com";
pub const TWILIO_API_URL: &str = "https://api.twilio.com";
pub const WHATSAPP_API_URL: &str = "https://graph.facebook.com";
pub const TELEGRAM_API_URL: &str = "https://api.telegram.org";
pub const SLACK_API_URL: &str = "https://slack.com";
/// Expo's push API, which pushes to the mobile app go to with `EXPO_ACCESS_TOKEN`.
pub const EXPO_PUSH_API_URL: &str = "https://exp.host";
/// Mailgun's API in the US and in the EU (`getMailgunApiBaseUrl`).
pub const MAILGUN_API_URL: &str = "https://api.mailgun.net";
pub const MAILGUN_EU_API_URL: &str = "https://api.eu.mailgun.net";
/// The SMTP port the senders use when none is set (`SMTP_SUBMISSION_PORT`).
pub const SMTP_SUBMISSION_PORT: u16 = 587;

/// Where an email goes, as the server's settings send it (`ServerEmailSettings`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkEmailSettings {
    Sendgrid,
    /// Amazon SES, in the region its settings name; `None` for one that is no AWS region.
    AmazonSes {
        region: Option<String>,
    },
    Mailgun {
        is_eu: bool,
    },
    Postmark,
    Resend,
    /// Custom SMTP: a mail server, or Microsoft Graph, with an OAuth token URL.
    Smtp {
        host: String,
        port: Option<u16>,
        /// SMTPS speaks TLS from the start; STARTTLS only once connected.
        is_secure: bool,
        is_microsoft_graph: bool,
        uses_oauth: bool,
        token_url: Option<String>,
    },
}

/// What the targets are built from: the server's settings, read (`NetworkCheckSettings`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkCheckSettings {
    /// The email settings the senders send with, when email is set up.
    pub email: Option<NetworkEmailSettings>,
    /// The SMS and call gateway's URL, when it carries them.
    pub call_and_sms_gateway_url: Option<String>,
    /// SMS or calls go out through the server's Twilio account.
    pub is_twilio_set_up: bool,
    pub is_whatsapp_set_up: bool,
    pub is_telegram_set_up: bool,
    pub is_slack_set_up: bool,
    /// Microsoft Entra ID's sign-in origin and Microsoft Graph's, with the Teams app set up.
    pub microsoft_teams_origins: Vec<String>,
    /// OneUptime orders certificates from Let's Encrypt.
    pub orders_certificates: bool,
    /// Where the update check asks, unless it is turned off.
    pub update_check_url: Option<String>,
    /// The base URLs of the server's own LLM providers.
    pub llm_base_urls: Vec<String>,
    /// The license server, for a licensed Enterprise Edition.
    pub license_server_url: Option<String>,
    /// Where the daily check-in goes, unless it is turned off.
    pub check_in_url: Option<String>,
    /// Where pushes to the mobile app go - Expo with `EXPO_ACCESS_TOKEN`, else
    /// the push relay - while a phone or tablet is registered for them.
    pub push_url: Option<String>,
}

/// Reads the server's settings as the Network check builds its targets from them.
#[async_trait]
pub trait NetworkSettingsSource: Debug + Send + Sync {
    /// The settings, read (`NetworkCheckTargets.read`).
    async fn read(&self) -> Result<NetworkCheckSettings, String>;
}

/// Where an email goes, as the mail service sends it (`getEmailTargets`): the
/// Custom SMTP server (directly, never through the proxy) or Microsoft Graph,
/// or the provider's API.
pub fn email_targets(email: Option<&NetworkEmailSettings>) -> Vec<NetworkCheckTarget> {
    let Some(email) = email else {
        return Vec::new();
    };
    let of = |url: &str| target_of_url(NetworkCheckService::Email, Some(url));
    let targets: Vec<Option<NetworkCheckTarget>> = match email {
        NetworkEmailSettings::Sendgrid => vec![of(SENDGRID_API_URL)],
        NetworkEmailSettings::AmazonSes { region } => match region.as_deref() {
            Some(region) => {
                let domain = if region.starts_with("cn-") {
                    "amazonaws.com.cn"
                } else {
                    "amazonaws.com"
                };
                vec![of(&format!("https://email.{region}.{domain}"))]
            }
            None => Vec::new(),
        },
        NetworkEmailSettings::Mailgun { is_eu } => {
            vec![of(if *is_eu {
                MAILGUN_EU_API_URL
            } else {
                MAILGUN_API_URL
            })]
        }
        NetworkEmailSettings::Postmark => vec![of(POSTMARK_API_URL)],
        NetworkEmailSettings::Resend => vec![of(RESEND_API_URL)],
        NetworkEmailSettings::Smtp {
            host,
            port,
            is_secure,
            is_microsoft_graph,
            uses_oauth,
            token_url,
        } => {
            let mut targets = Vec::new();
            if *is_microsoft_graph {
                targets.push(of(MICROSOFT_GRAPH_MAIL_URL));
            } else {
                let host = host.trim().trim_start_matches('[').trim_end_matches(']');
                let port = port
                    .filter(|port| *port > 0)
                    .unwrap_or(SMTP_SUBMISSION_PORT);
                if !host.is_empty() {
                    targets.push(Some(NetworkCheckTarget {
                        service: NetworkCheckService::Email,
                        host: host.to_string(),
                        port,
                        is_tls: *is_secure,
                        uses_proxy: false,
                    }));
                }
            }
            if *is_microsoft_graph || *uses_oauth {
                targets.push(target_of_url(
                    NetworkCheckService::Email,
                    token_url.as_deref(),
                ));
            }
            targets
        }
    };
    targets.into_iter().flatten().collect()
}

/// The hosts the settings use, each once (`build`).
pub fn build(settings: &NetworkCheckSettings) -> Vec<NetworkCheckTarget> {
    let mut targets: Vec<Option<NetworkCheckTarget>> = email_targets(settings.email.as_ref())
        .into_iter()
        .map(Some)
        .collect();
    if let Some(gateway) = settings.call_and_sms_gateway_url.as_deref() {
        targets.push(target_of_url(
            NetworkCheckService::SmsAndCalls,
            Some(gateway),
        ));
    } else if settings.is_twilio_set_up {
        targets.push(target_of_url(
            NetworkCheckService::SmsAndCalls,
            Some(TWILIO_API_URL),
        ));
    }
    if settings.is_whatsapp_set_up {
        targets.push(target_of_url(
            NetworkCheckService::WhatsApp,
            Some(WHATSAPP_API_URL),
        ));
    }
    if settings.is_telegram_set_up {
        targets.push(target_of_url(
            NetworkCheckService::Telegram,
            Some(TELEGRAM_API_URL),
        ));
    }
    if settings.is_slack_set_up {
        targets.push(target_of_url(
            NetworkCheckService::Slack,
            Some(SLACK_API_URL),
        ));
    }
    for origin in &settings.microsoft_teams_origins {
        targets.push(target_of_url(
            NetworkCheckService::MicrosoftTeams,
            Some(origin),
        ));
    }
    if settings.orders_certificates {
        targets.push(target_of_url(
            NetworkCheckService::Certificates,
            Some(LETS_ENCRYPT_ACME_URL),
        ));
    }
    targets.push(target_of_url(
        NetworkCheckService::Updates,
        settings.update_check_url.as_deref(),
    ));
    for base_url in &settings.llm_base_urls {
        targets.push(target_of_url(NetworkCheckService::Ai, Some(base_url)));
    }
    targets.push(target_of_url(
        NetworkCheckService::License,
        settings.license_server_url.as_deref(),
    ));
    targets.push(target_of_url(
        NetworkCheckService::CheckIn,
        settings.check_in_url.as_deref(),
    ));
    targets.push(target_of_url(
        NetworkCheckService::Push,
        settings.push_url.as_deref(),
    ));
    without_repeats(targets.into_iter().flatten().collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts(targets: &[NetworkCheckTarget]) -> Vec<(String, String, u16, bool, bool)> {
        targets
            .iter()
            .map(|target| {
                (
                    target.service.as_str().to_string(),
                    target.host.clone(),
                    target.port,
                    target.is_tls,
                    target.uses_proxy,
                )
            })
            .collect()
    }

    #[test]
    fn only_what_the_settings_use_is_checked() {
        // Nothing set up: the update check alone, which is on unless turned off.
        let nothing = NetworkCheckSettings {
            update_check_url: Some("https://oneuptime.com/api/releases".to_string()),
            ..NetworkCheckSettings::default()
        };
        assert_eq!(
            hosts(&build(&nothing)),
            vec![(
                "updates".to_string(),
                "oneuptime.com".to_string(),
                443,
                true,
                true
            )]
        );
        let everything = NetworkCheckSettings {
            email: Some(NetworkEmailSettings::Smtp {
                host: "smtp.example.com".to_string(),
                port: Some(465),
                is_secure: true,
                is_microsoft_graph: false,
                uses_oauth: true,
                token_url: Some("https://login.example.com/token".to_string()),
            }),
            call_and_sms_gateway_url: None,
            is_twilio_set_up: true,
            is_whatsapp_set_up: true,
            is_telegram_set_up: true,
            is_slack_set_up: true,
            microsoft_teams_origins: vec![
                "https://login.microsoftonline.com".to_string(),
                "https://graph.microsoft.com".to_string(),
            ],
            orders_certificates: true,
            update_check_url: None,
            llm_base_urls: vec!["https://api.openai.com/v1".to_string()],
            license_server_url: Some("https://oneuptime.com".to_string()),
            check_in_url: Some("https://oneuptime.com/api/check-in".to_string()),
            push_url: Some(EXPO_PUSH_API_URL.to_string()),
        };
        let found = hosts(&build(&everything));
        assert_eq!(
            found.first(),
            Some(&(
                "email".to_string(),
                "smtp.example.com".to_string(),
                465,
                true,
                false
            ))
        );
        assert_eq!(
            found.get(1),
            Some(&(
                "email".to_string(),
                "login.example.com".to_string(),
                443,
                true,
                true
            ))
        );
        let services: Vec<&str> = found.iter().map(|row| row.0.as_str()).collect();
        assert_eq!(
            services,
            vec![
                "email",
                "email",
                "sms-and-calls",
                "whatsapp",
                "telegram",
                "slack",
                "microsoft-teams",
                "microsoft-teams",
                "certificates",
                "ai",
                "license",
                "check-in",
                "push"
            ]
        );
        // The gateway carries SMS and calls when it is set: Twilio is not asked about.
        let gateway = NetworkCheckSettings {
            call_and_sms_gateway_url: Some("http://gateway.local:8080/send".to_string()),
            is_twilio_set_up: true,
            ..NetworkCheckSettings::default()
        };
        assert_eq!(
            hosts(&build(&gateway)),
            vec![(
                "sms-and-calls".to_string(),
                "gateway.local".to_string(),
                8080,
                false,
                true
            )]
        );
    }

    #[test]
    fn an_email_goes_where_its_provider_is() {
        let of = |email: NetworkEmailSettings| hosts(&email_targets(Some(&email)));
        assert_eq!(of(NetworkEmailSettings::Sendgrid)[0].1, "api.sendgrid.com");
        assert_eq!(
            of(NetworkEmailSettings::AmazonSes {
                region: Some("eu-west-1".to_string())
            })[0]
                .1,
            "email.eu-west-1.amazonaws.com"
        );
        assert_eq!(
            of(NetworkEmailSettings::AmazonSes {
                region: Some("cn-north-1".to_string())
            })[0]
                .1,
            "email.cn-north-1.amazonaws.com.cn"
        );
        assert!(of(NetworkEmailSettings::AmazonSes { region: None }).is_empty());
        assert_eq!(
            of(NetworkEmailSettings::Mailgun { is_eu: true })[0].1,
            "api.eu.mailgun.net"
        );
        assert_eq!(
            of(NetworkEmailSettings::Smtp {
                host: "[2001:db8::25]".to_string(),
                port: None,
                is_secure: false,
                is_microsoft_graph: false,
                uses_oauth: false,
                token_url: None,
            }),
            vec![(
                "email".to_string(),
                "2001:db8::25".to_string(),
                587,
                false,
                false
            )]
        );
        let graph = of(NetworkEmailSettings::Smtp {
            host: String::new(),
            port: None,
            is_secure: false,
            is_microsoft_graph: true,
            uses_oauth: false,
            token_url: Some(
                "https://login.microsoftonline.com/tenant/oauth2/v2.0/token".to_string(),
            ),
        });
        assert_eq!(
            graph.iter().map(|row| row.1.as_str()).collect::<Vec<_>>(),
            vec!["graph.microsoft.com", "login.microsoftonline.com"]
        );
        assert!(email_targets(None).is_empty());
    }
}
