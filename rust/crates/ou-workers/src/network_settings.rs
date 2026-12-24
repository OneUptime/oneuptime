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
use ou_notifications::telephony_config::ServerTelephonyConfig;
use sqlx::PgPool;

use crate::executors::server_sending_states::{
    read_extended_settings, read_server_sending_states, ServerExtendedChannel,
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
        let telephony = ServerTelephonyConfig::read(pool, env)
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
            call_and_sms_gateway_url: telephony.any_gateway().map(|(url, _)| url),
            is_twilio_set_up: telephony.twilio_sends(false) || telephony.twilio_sends(true),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_helpers::{seed_row, CaptureMailTransports};
    use ou_config::EnvSource;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use ou_notifications::email_settings::{
        EmailServerType, ServerEmailEnvironmentReading, ServerEmailSettings,
    };
    use ou_notifications::email_store::PgEmailStore;
    use ou_notifications::email_templates::EmailRenderSettings;
    use serde_json::json;
    use uuid::Uuid;

    #[tokio::test]
    async fn llm_default_urls_and_teams_origins_cover_all_clouds_and_providers() {
        assert_eq!(
            llm_default_base_url("OpenAI"),
            Some("https://api.openai.com/v1")
        );
        assert_eq!(
            llm_default_base_url("Groq"),
            Some("https://api.groq.com/openai/v1")
        );
        assert_eq!(
            llm_default_base_url("Mistral"),
            Some("https://api.mistral.ai/v1")
        );
        assert_eq!(
            llm_default_base_url("Anthropic"),
            Some("https://api.anthropic.com/v1")
        );
        assert_eq!(llm_default_base_url("Ollama"), None);
        assert_eq!(llm_default_base_url("Unknown"), None);

        // Teams origins without client id -> empty.
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://nobody@127.0.0.1:1/nothing");
        let Ok(pool) = pool else {
            return;
        };
        let pg = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));
        let mail = Arc::new(MailService::new(
            Arc::new(PgEmailStore::new(pg)),
            Arc::new(CaptureMailTransports::default()),
            ServerEmailEnvironmentReading::default(),
            EmailRenderSettings::default(),
            "http://localhost".to_string(),
        ));

        let reader_none = HealthNetworkSettings::new(
            pool.clone(),
            Arc::new(EnvSource::new()),
            Some(Arc::clone(&mail)),
            false,
        );
        assert!(reader_none.microsoft_teams_origins().is_empty());

        for (cloud, expected_len) in [
            ("commercial", 2),
            ("gcc", 2),
            ("gcc-high", 2),
            ("dod", 2),
            ("invalid-cloud", 0),
        ] {
            let env = EnvSource::from_pairs([
                ("MICROSOFT_TEAMS_APP_CLIENT_ID", "client-id"),
                ("MICROSOFT_TEAMS_CLOUD", cloud),
            ]);
            let reader = HealthNetworkSettings::new(
                pool.clone(),
                Arc::new(env),
                Some(Arc::clone(&mail)),
                false,
            );
            assert_eq!(
                reader.microsoft_teams_origins().len(),
                expected_len,
                "cloud={cloud}"
            );
        }
    }

    #[tokio::test]
    async fn live_pg_health_network_settings_reads_email_llm_acme_license_and_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pg = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::default(),
        ));

        // Seed GlobalConfig with license key, AcmeCertificate, LlmProvider rows (custom + default), and UserPush.
        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        seed_row(
            &pool,
            &project_id.to_string(),
            "Project",
            json!({ "_id": project_id, "name": "NetCfg", "slug": "netcfg" }),
        )
        .await?;
        seed_row(
            &pool,
            &project_id.to_string(),
            "User",
            json!({
                "_id": user_id,
                "email": "push@example.com",
                "name": "Push User",
                "slug": format!("push-{}", user_id.simple()),
            }),
        )
        .await?;
        sqlx::query(
            r#"INSERT INTO "GlobalConfig" ("_id", "version", "enterpriseLicenseKey", "createdAt", "updatedAt")
               VALUES ($1, 1, 'ENT-KEY-123', NOW(), NOW())
               ON CONFLICT ("_id") DO UPDATE SET "enterpriseLicenseKey" = 'ENT-KEY-123'"#,
        )
        .bind(Uuid::nil())
        .execute(&pool)
        .await?;
        let now_str = chrono::Utc::now().to_rfc3339();
        seed_row(
            &pool,
            &project_id.to_string(),
            "AcmeCertificate",
            json!({
                "_id": Uuid::new_v4(),
                "domain": "status.example.com",
                "certificate": "CERT",
                "certificateKey": "KEY",
                "issuedAt": now_str,
                "expiresAt": now_str,
            }),
        )
        .await?;
        seed_row(
            &pool,
            &project_id.to_string(),
            "LlmProvider",
            json!({
                "_id": Uuid::new_v4(),
                "projectId": project_id,
                "name": "OpenAI",
                "slug": "openai-default",
                "llmType": "OpenAI",
                "isGlobalLlm": true,
            }),
        )
        .await?;
        seed_row(
            &pool,
            &project_id.to_string(),
            "LlmProvider",
            json!({
                "_id": Uuid::new_v4(),
                "projectId": project_id,
                "name": "Custom Ollama",
                "slug": "custom-ollama",
                "llmType": "Ollama",
                "baseUrl": "https://ollama.internal:11434",
                "isGlobalLlm": true,
            }),
        )
        .await?;
        seed_row(
            &pool,
            &project_id.to_string(),
            "UserPush",
            json!({
                "_id": Uuid::new_v4(),
                "projectId": project_id,
                "userId": user_id,
                "deviceToken": "ExponentPushToken[abc]",
                "deviceType": "ios",
                "deviceName": "iPhone",
                "isVerified": true,
            }),
        )
        .await?;

        // Configure valid Sendgrid columns in GlobalConfig so `states.email.set_up_problem` is None
        // and `self.email().await` executes for every `EmailServerType` variant below!
        sqlx::query(
            r#"UPDATE "GlobalConfig"
               SET "emailServerType" = 'Sendgrid',
                   "sendgridApiKey" = 'SG.test',
                   "sendgridFromEmail" = 'a@example.com',
                   "sendgridFromName" = 'Ops'
               WHERE "_id" = '00000000-0000-0000-0000-000000000000'"#,
        )
        .execute(&pool)
        .await?;

        // Test each mail server type translation + enterprise license + push url!
        for (server_type, settings, env_pairs, enterprise) in [
            (
                EmailServerType::Sendgrid,
                ServerEmailSettings {
                    email_server_type: Some("Sendgrid".to_string()),
                    sendgrid_api_key: Some("SG.test".to_string()),
                    sendgrid_from_email: Some("a@example.com".to_string()),
                    sendgrid_from_name: Some("Ops".to_string()),
                    ..ServerEmailSettings::default()
                },
                vec![
                    ("SLACK_APP_CLIENT_ID", "slack-1"),
                    ("MICROSOFT_TEAMS_APP_CLIENT_ID", "teams-1"),
                    ("EXPO_ACCESS_TOKEN", "expo-tok"),
                    ("EMAIL_SERVER_TYPE", "Sendgrid"),
                    ("EMAIL_SENDGRID_API_KEY", "SG.test"),
                    ("EMAIL_SENDGRID_FROM_EMAIL", "a@example.com"),
                ],
                true,
            ),
            (
                EmailServerType::CustomSmtp,
                ServerEmailSettings {
                    email_server_type: Some("Custom SMTP".to_string()),
                    smtp_host: Some("smtp.example.com".to_string()),
                    smtp_port: Some(587),
                    smtp_username: Some("user".to_string()),
                    smtp_password: Some("pass".to_string()),
                    smtp_from_email: Some("a@example.com".to_string()),
                    smtp_from_name: Some("Ops".to_string()),
                    ..ServerEmailSettings::default()
                },
                vec![
                    ("BILLING_ENABLED", "true"),
                    ("DISABLE_UPDATE_CHECK", "true"),
                    ("EMAIL_SERVER_TYPE", "Custom SMTP"),
                    ("EMAIL_SMTP_HOST", "smtp.example.com"),
                    ("EMAIL_SMTP_PORT", "587"),
                    ("EMAIL_SMTP_EMAIL", "a@example.com"),
                ],
                false,
            ),
            (
                EmailServerType::AmazonSes,
                ServerEmailSettings {
                    email_server_type: Some("Amazon SES".to_string()),
                    amazon_ses_region: Some("us-east-1".to_string()),
                    amazon_ses_access_key_id: Some("AKIA".to_string()),
                    amazon_ses_secret_access_key: Some("SEC".to_string()),
                    amazon_ses_from_email: Some("a@example.com".to_string()),
                    amazon_ses_from_name: Some("Ops".to_string()),
                    ..ServerEmailSettings::default()
                },
                vec![
                    ("EMAIL_SERVER_TYPE", "Amazon SES"),
                    ("EMAIL_AMAZON_SES_REGION", "us-east-1"),
                    ("EMAIL_AMAZON_SES_ACCESS_KEY_ID", "AKIA"),
                    ("EMAIL_AMAZON_SES_SECRET_ACCESS_KEY", "SEC"),
                    ("EMAIL_AMAZON_SES_FROM_EMAIL", "a@example.com"),
                ],
                false,
            ),
            (
                EmailServerType::Mailgun,
                ServerEmailSettings {
                    email_server_type: Some("Mailgun".to_string()),
                    mailgun_api_key: Some("key".to_string()),
                    mailgun_domain: Some("mg.example.com".to_string()),
                    mailgun_region: Some("EU".to_string()),
                    mailgun_from_email: Some("a@example.com".to_string()),
                    mailgun_from_name: Some("Ops".to_string()),
                    ..ServerEmailSettings::default()
                },
                vec![
                    ("EMAIL_SERVER_TYPE", "Mailgun"),
                    ("EMAIL_MAILGUN_API_KEY", "key"),
                    ("EMAIL_MAILGUN_DOMAIN", "mg.example.com"),
                    ("EMAIL_MAILGUN_FROM_EMAIL", "a@example.com"),
                ],
                false,
            ),
            (
                EmailServerType::Postmark,
                ServerEmailSettings {
                    email_server_type: Some("Postmark".to_string()),
                    postmark_server_token: Some("pm-tok".to_string()),
                    postmark_from_email: Some("a@example.com".to_string()),
                    postmark_from_name: Some("Ops".to_string()),
                    ..ServerEmailSettings::default()
                },
                vec![
                    ("EMAIL_SERVER_TYPE", "Postmark"),
                    ("EMAIL_POSTMARK_SERVER_TOKEN", "pm-tok"),
                    ("EMAIL_POSTMARK_FROM_EMAIL", "a@example.com"),
                ],
                false,
            ),
            (
                EmailServerType::Resend,
                ServerEmailSettings {
                    email_server_type: Some("Resend".to_string()),
                    resend_api_key: Some("re_tok".to_string()),
                    resend_from_email: Some("a@example.com".to_string()),
                    resend_from_name: Some("Ops".to_string()),
                    ..ServerEmailSettings::default()
                },
                vec![
                    ("EMAIL_SERVER_TYPE", "Resend"),
                    ("EMAIL_RESEND_API_KEY", "re_tok"),
                    ("EMAIL_RESEND_FROM_EMAIL", "a@example.com"),
                ],
                false,
            ),
            (
                EmailServerType::CustomSmtp,
                ServerEmailSettings {
                    email_server_type: Some("Custom SMTP".to_string()),
                    smtp_transport_type: Some("Microsoft Graph".to_string()),
                    smtp_auth_type: Some("OAuth".to_string()),
                    smtp_client_id: Some("cid".to_string()),
                    smtp_client_secret: Some("csec".to_string()),
                    smtp_token_url: Some(
                        "https://login.microsoftonline.com/t/oauth2/v2.0/token".to_string(),
                    ),
                    smtp_scope: Some("https://graph.microsoft.com/.default".to_string()),
                    smtp_from_email: Some("a@example.com".to_string()),
                    smtp_from_name: Some("Ops".to_string()),
                    ..ServerEmailSettings::default()
                },
                vec![],
                false,
            ),
        ] {
            let env = EnvSource::from_pairs(env_pairs);
            let mail = Arc::new(MailService::new(
                Arc::new(PgEmailStore::new(Arc::clone(&pg))),
                Arc::new(CaptureMailTransports::default()),
                ServerEmailEnvironmentReading {
                    is_set: true,
                    server_type: Some(server_type),
                    settings: Some(settings),
                    problems: Vec::new(),
                    ignored: Vec::new(),
                },
                EmailRenderSettings::default(),
                "http://localhost".to_string(),
            ));
            let reader =
                HealthNetworkSettings::new(pool.clone(), Arc::new(env), Some(mail), enterprise);
            let out = reader.read().await?;
            assert!(
                out.email.is_some(),
                "expected email settings for {server_type:?}"
            );
            assert!(out.orders_certificates);
            assert!(out
                .llm_base_urls
                .contains(&"https://api.openai.com/v1".to_string()));
            assert!(out
                .llm_base_urls
                .contains(&"https://ollama.internal:11434".to_string()));
            assert!(out.push_url.is_some());
            if enterprise {
                assert!(out.license_server_url.is_some());
                assert!(out.check_in_url.is_some());
                assert!(out.is_slack_set_up);
                assert_eq!(out.microsoft_teams_origins.len(), 2);
                assert!(out.update_check_url.is_some());
            } else {
                assert!(out.license_server_url.is_none());
            }
        }
        Ok(())
    }
}
