//! The server's email delivery (`ou_notifications::email_service::MailService`
//! over `PgEmailStore` and `ProviderMailTransports`), and the [`AccountMailer`]
//! that delivers account emails for `ou-auth` and `ou-domain-core`.

use std::collections::BTreeMap;
use std::sync::Arc;

use ou_auth::account_mail::AccountMailer;
use ou_cache::CacheBackend;
use ou_config::{AppConfig, EnvSource};
use ou_db_pg::enterprise_features::{CommunityEditionFeatures, EnterpriseFeatures};
use ou_db_pg::PgService;
use ou_notifications::email_service::MailService;
use ou_notifications::email_settings::{
    read_server_email_environment, ServerEmailEnvironmentReading,
    SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
use ou_notifications::server_mail::ServerMail;
use ou_notifications::NotificationAccountMailer;

use crate::database::AppDatabase;

/// Reads Node's `GLOBAL_EMAIL_*` variables from `env`.
pub fn server_email_environment(env: &EnvSource) -> ServerEmailEnvironmentReading {
    let values: BTreeMap<String, String> = SERVER_EMAIL_ENVIRONMENT_VARIABLES
        .iter()
        .filter_map(|&name| Some((name.to_string(), env.get(name)?.to_string())))
        .collect();
    let reading = read_server_email_environment(&values);
    if let Some(problem) = reading.problem() {
        tracing::warn!("{problem}");
    }
    reading
}

/// Builds Node's `MailService` over PostgreSQL (`PgEmailStore`) and the live
/// mail transports (`ProviderMailTransports`), caching SMTP/Graph OAuth tokens
/// in `cache` (Valkey in HA mode, or `LocalCacheBackend` in single-node mode).
pub fn mail_service_from_parts(
    env: &EnvSource,
    pg_service: Arc<PgService>,
    cache: Option<Arc<dyn CacheBackend>>,
    public_base_url: &str,
) -> MailService {
    mail_service_from_parts_with_features(
        env,
        pg_service,
        cache,
        public_base_url,
        Arc::new(CommunityEditionFeatures),
    )
}

/// Same as [`mail_service_from_parts`], with live [`EnterpriseFeatures`] gating
/// `GlobalConfig.helpAndSupport` email support addresses (`#14825`).
pub fn mail_service_from_parts_with_features(
    env: &EnvSource,
    pg_service: Arc<PgService>,
    cache: Option<Arc<dyn CacheBackend>>,
    public_base_url: &str,
    enterprise_features: Arc<dyn EnterpriseFeatures>,
) -> MailService {
    let mut warnings = Vec::new();
    let mail = ServerMail {
        service: pg_service,
        env,
        is_billing_enabled: crate::billing_enabled(env),
        enterprise_features: Some(enterprise_features),
        cache,
        home_url: public_base_url,
    }
    .build(&mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    // Says in the log what is wrong with the `GLOBAL_EMAIL_` variables.
    server_email_environment(env);
    mail
}

/// Builds Node's `MailService` over PostgreSQL (`PgEmailStore`) and the live
/// mail transports (`ProviderMailTransports`), caching SMTP/Graph OAuth tokens
/// in `cache` (Valkey in HA mode, or `LocalCacheBackend` in single-node mode).
pub fn mail_service(
    config: &AppConfig,
    env: &EnvSource,
    database: &AppDatabase,
    cache: Option<Arc<dyn CacheBackend>>,
) -> MailService {
    mail_service_from_parts_with_features(
        env,
        database.service(),
        cache,
        &config.base_url(),
        database.enterprise_features(),
    )
}

/// Builds the real [`AccountMailer`] (`NotificationAccountMailer`) delivering
/// account emails through `MailService` over PostgreSQL `GlobalConfig` /
/// `GLOBAL_EMAIL_*`.
pub fn account_mailer(
    config: &AppConfig,
    env: &EnvSource,
    database: &AppDatabase,
    cache: Option<Arc<dyn CacheBackend>>,
) -> Arc<dyn AccountMailer> {
    let service = mail_service(config, env, database, cache);
    Arc::new(NotificationAccountMailer::new(service, config.base_url()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_db_pg::{InMemoryPgExecutor, PgServiceConfig};
    use ou_notifications::email_service::{EmailSendOptions, OutgoingEmail};
    use ou_notifications::email_settings::{EmailServer, MailTransportType};
    use ou_notifications::email_templates::EmailEnvelope;

    #[tokio::test]
    async fn mail_service_blocks_private_smtp_when_billing_enabled_even_if_env_false(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pg_service = Arc::new(PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        ));
        let cloud_env = EnvSource::from_pairs([
            ("BILLING_ENABLED", "true"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]);
        let cloud_mail =
            mail_service_from_parts(&cloud_env, Arc::clone(&pg_service), None, "https://ou.test");
        assert!(format!("{cloud_mail:?}").contains("block_private_addresses: true"));
        for host in ["10.0.0.1", "192.168.1.10"] {
            let email = OutgoingEmail {
                to_email: "user@acme.test".to_string(),
                envelope: EmailEnvelope {
                    subject: "Hello".to_string(),
                    is_subject_literal: true,
                    body: Some("<p>hi</p>".to_string()),
                    ..EmailEnvelope::default()
                },
                ..OutgoingEmail::default()
            };
            let opts = EmailSendOptions {
                email_server: Some(EmailServer {
                    id: Some("smtp-1".to_string()),
                    transport_type: MailTransportType::Smtp,
                    host: Some(host.to_string()),
                    port: Some(2525),
                    from_email: "noreply@acme.test".to_string(),
                    from_name: "Acme".to_string(),
                    ..EmailServer::default()
                }),
                ..EmailSendOptions::default()
            };
            let err = cloud_mail
                .send(&email, &opts)
                .await
                .err()
                .ok_or("expected private SMTP refusal")?;
            assert!(
                err.to_string().contains("private network address"),
                "expected private network refusal for {host}, got: {err}"
            );
        }

        let self_hosted_env = EnvSource::from_pairs([
            ("BILLING_ENABLED", "false"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]);
        let self_hosted_mail =
            mail_service_from_parts(&self_hosted_env, pg_service, None, "https://ou.test");
        assert!(format!("{self_hosted_mail:?}").contains("block_private_addresses: false"));
        Ok(())
    }
}
