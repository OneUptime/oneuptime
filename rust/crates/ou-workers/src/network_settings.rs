//! The server's settings the Network check builds its targets from (#12778,
//! #14868, the Node release's `NetworkCheckTargets.read`): read here, where
//! the server's sending settings are read as the senders read them, for
//! OneUptime Health (`ou_admin::network_targets`).

use std::sync::Arc;

use async_trait::async_trait;
use ou_admin::network_targets::{
    NetworkCheckSettings, NetworkEmailSettings, NetworkSettingsSource, EXPO_PUSH_API_URL,
};
use ou_config::EnvSource;
use ou_notifications::email_providers::MailgunRegion;
use ou_notifications::email_service::MailService;
use ou_notifications::email_settings::{
    email_server_type, global_email_provider_server, global_smtp_config, is_aws_region,
    EmailServerType, MailTransportType, SMTP_AUTH_OAUTH,
};
use ou_notifications::push_support::DEFAULT_PUSH_NOTIFICATION_RELAY_URL;
use ou_notifications::teams::MicrosoftTeamsCloud;
use sqlx::PgPool;

use crate::executors::server_sending_states::{
    read_extended_settings, read_server_sending_states, ServerExtendedChannel,
    ServerTelephonySettings,
};
use crate::update_check::job::DEFAULT_LATEST_RELEASE_CHECK_URL;

/// Where the daily check-in goes (`INSTANCE_CHECK_IN_URL`).
pub const INSTANCE_CHECK_IN_URL: &str = "https://oneuptime.com/api/open-source-deployment/check-in";

/// The license server, unless `ENTERPRISE_LICENSE_SERVER_URL` names another.
pub const DEFAULT_ENTERPRISE_LICENSE_SERVER_URL: &str = "https://oneuptime.com";

/// At most this many of the server's own LLM providers are read (`MAX_LLM_PROVIDERS`).
const MAX_LLM_PROVIDERS: i64 = 10;

/// The devices pushes go to through Expo or the push relay (`EXPO_PUSH_DEVICE_TYPES`).
const EXPO_PUSH_DEVICE_TYPES: [&str; 2] = ["ios", "android"];

/// An LLM provider's base URL when it sets none (`LLM_DEFAULT_BASE_URLS`).
fn llm_default_base_url(llm_type: &str) -> Option<&'static str> {
    match llm_type {
        "OpenAI" => Some("https://api.openai.com/v1"),
        "Groq" => Some("https://api.groq.com/openai/v1"),
        "Mistral" => Some("https://api.mistral.ai/v1"),
        "Anthropic" => Some("https://api.anthropic.com/v1"),
        _ => None,
    }
}

/// Reads the server's settings for the Network check.
#[derive(Debug, Clone)]
pub struct HealthNetworkSettings {
    pool: PgPool,
    env: Arc<EnvSource>,
    mail: Option<Arc<MailService>>,
    is_enterprise_edition: bool,
}

impl HealthNetworkSettings {
    /// The settings `pool` and `env` hold, email read as `mail` sends it.
    pub fn new(
        pool: PgPool,
        env: Arc<EnvSource>,
        mail: Option<Arc<MailService>>,
        is_enterprise_edition: bool,
    ) -> Self {
        Self {
            pool,
            env,
            mail,
            is_enterprise_edition,
        }
    }

    /// Where an email goes, as the mail service sends it with the server's own
    /// settings (`toServerEmailSettings`); `None` when they cannot be read.
    async fn email(&self) -> Option<NetworkEmailSettings> {
        let read = self
            .mail
            .as_ref()?
            .read_server_email_settings()
            .await
            .ok()?;
        match email_server_type(&read)? {
            EmailServerType::Sendgrid => Some(NetworkEmailSettings::Sendgrid),
            EmailServerType::CustomSmtp => {
                let server = global_smtp_config(&read, "").ok().flatten()?;
                Some(NetworkEmailSettings::Smtp {
                    host: server.host.clone().unwrap_or_default(),
                    port: server.port,
                    is_secure: server.secure == Some(true),
                    is_microsoft_graph: server.transport_type == MailTransportType::MicrosoftGraph,
                    uses_oauth: server.auth_type.as_deref() == Some(SMTP_AUTH_OAUTH),
                    token_url: server.token_url.clone(),
                })
            }
            other => {
                let transport = other.provider_transport()?;
                let server = global_email_provider_server(&read, transport, "").ok()?;
                Some(match other {
                    EmailServerType::AmazonSes => NetworkEmailSettings::AmazonSes {
                        region: server
                            .aws_region
                            .as_deref()
                            .map(|region| region.trim().to_lowercase())
                            .filter(|region| is_aws_region(region)),
                    },
                    EmailServerType::Mailgun => NetworkEmailSettings::Mailgun {
                        is_eu: server.mailgun_region == Some(MailgunRegion::Eu),
                    },
                    EmailServerType::Postmark => NetworkEmailSettings::Postmark,
                    _ => NetworkEmailSettings::Resend,
                })
            }
        }
    }

    /// Microsoft Teams' sign-in and Graph origins, with the Teams app set up,
    /// in the cloud `MICROSOFT_TEAMS_CLOUD` names; none when it names no cloud.
    fn microsoft_teams_origins(&self) -> Vec<String> {
        if self
            .env
            .get_non_empty("MICROSOFT_TEAMS_APP_CLIENT_ID")
            .is_none()
        {
            return Vec::new();
        }
        match MicrosoftTeamsCloud::parse(self.env.get_non_empty("MICROSOFT_TEAMS_CLOUD").as_deref())
        {
            Ok(cloud) => {
                let hosts = cloud.hosts();
                vec![
                    hosts.sign_in_origin.to_string(),
                    hosts.graph_origin.to_string(),
                ]
            }
            Err(_) => Vec::new(),
        }
    }

    /// A switch of the environment, as Node reads `"true"`.
    fn is_on(&self, name: &str) -> bool {
        self.env
            .get_non_empty(name)
            .is_some_and(|value| value.trim().eq_ignore_ascii_case("true"))
    }

    /// Where pushes to the mobile app go, while a phone or tablet is registered
    /// for them (`readPushUrl`); none when none is, or the devices cannot be read.
    async fn push_url(&self) -> Option<String> {
        let device: Option<uuid::Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "UserPush"
               WHERE "deletedAt" IS NULL AND "isVerified" = TRUE AND "deviceType" = ANY($1)
               LIMIT 1"#,
        )
        .bind(EXPO_PUSH_DEVICE_TYPES.map(str::to_string).to_vec())
        .fetch_optional(&self.pool)
        .await
        .map_err(|err| {
            tracing::debug!(
                "Network check: the phones registered for pushes could not be read: {err}"
            )
        })
        .ok()
        .flatten();
        device?;
        Some(if self.env.get_non_empty("EXPO_ACCESS_TOKEN").is_some() {
            EXPO_PUSH_API_URL.to_string()
        } else {
            self.env
                .get_non_empty("PUSH_NOTIFICATION_RELAY_URL")
                .unwrap_or_else(|| DEFAULT_PUSH_NOTIFICATION_RELAY_URL.to_string())
        })
    }
}

#[async_trait]
impl NetworkSettingsSource for HealthNetworkSettings {
    async fn read(&self) -> Result<NetworkCheckSettings, String> {
        let pool = &self.pool;
        let env = self.env.as_ref();
        let states = read_server_sending_states(pool, env)
            .await
            .map_err(|err| err.to_string())?;
        let telephony = ServerTelephonySettings::read(pool, env)
            .await
            .map_err(|err| err.to_string())?;
        let extended = read_extended_settings(pool)
            .await
            .map_err(|err| err.to_string())?;
        let has_acme_certificate: Option<uuid::Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "AcmeCertificate" WHERE "deletedAt" IS NULL LIMIT 1"#,
        )
        .fetch_optional(pool)
        .await
        .map_err(|err| err.to_string())?;
        let llm_rows: Vec<(Option<String>, Option<String>)> = sqlx::query_as(
            r#"SELECT "llmType", "baseUrl" FROM "LlmProvider"
               WHERE "deletedAt" IS NULL AND "isGlobalLlm" = TRUE
               ORDER BY "createdAt" ASC
               LIMIT $1"#,
        )
        .bind(MAX_LLM_PROVIDERS)
        .fetch_all(pool)
        .await
        .map_err(|err| err.to_string())?;
        let license_key: Option<String> = sqlx::query_scalar(
            r#"SELECT "enterpriseLicenseKey" FROM "GlobalConfig"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(uuid::Uuid::nil())
        .fetch_optional(pool)
        .await
        .map_err(|err| err.to_string())?
        .flatten();
        let is_billing_enabled = self.is_on("BILLING_ENABLED");
        Ok(NetworkCheckSettings {
            email: if states.email.set_up_problem.is_none() {
                self.email().await
            } else {
                None
            },
            call_and_sms_gateway_url: telephony.gateway_in_use().map(str::to_string),
            is_twilio_set_up: telephony.is_twilio_set_up(),
            is_whatsapp_set_up: extended
                .set_up_problem(ServerExtendedChannel::WhatsApp)
                .is_none(),
            is_telegram_set_up: extended
                .set_up_problem(ServerExtendedChannel::Telegram)
                .is_none(),
            is_slack_set_up: env.get_non_empty("SLACK_APP_CLIENT_ID").is_some(),
            microsoft_teams_origins: self.microsoft_teams_origins(),
            orders_certificates: self.is_on("PROVISION_SSL") || has_acme_certificate.is_some(),
            update_check_url: (!self.is_on("DISABLE_UPDATE_CHECK")).then(|| {
                env.get_non_empty("LATEST_RELEASE_CHECK_URL")
                    .unwrap_or_else(|| DEFAULT_LATEST_RELEASE_CHECK_URL.to_string())
            }),
            llm_base_urls: llm_rows
                .into_iter()
                .filter_map(|(llm_type, base_url)| {
                    base_url
                        .map(|url| url.trim().to_string())
                        .filter(|url| !url.is_empty())
                        .or_else(|| {
                            llm_type
                                .as_deref()
                                .and_then(llm_default_base_url)
                                .map(str::to_string)
                        })
                })
                .collect(),
            license_server_url: (self.is_enterprise_edition
                && license_key.is_some_and(|key| !key.trim().is_empty()))
            .then(|| {
                env.get_non_empty("ENTERPRISE_LICENSE_SERVER_URL")
                    .unwrap_or_else(|| DEFAULT_ENTERPRISE_LICENSE_SERVER_URL.to_string())
            }),
            // As the Workers' check-in job decides: never on OneUptime's cloud.
            check_in_url: (!is_billing_enabled && !self.is_on("DISABLE_INSTANCE_CHECK_IN"))
                .then(|| INSTANCE_CHECK_IN_URL.to_string()),
            push_url: self.push_url().await,
        })
    }
}
