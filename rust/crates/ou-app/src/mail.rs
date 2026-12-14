//! The server's email delivery (`ou_notifications::email_service::MailService`
//! over `PgEmailStore` and `ProviderMailTransports`), and the [`AccountMailer`]
//! that delivers account emails for `ou-auth` and `ou-domain-core`.

use std::collections::BTreeMap;
use std::sync::Arc;

use ou_auth::account_mail::AccountMailer;
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_config::{AppConfig, EnvSource};
use ou_notifications::email_service::{MailService, ProviderMailTransports};
use ou_notifications::email_settings::{
    read_server_email_environment, ServerEmailEnvironmentReading,
    SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::smtp_egress::EgressPolicy;
use ou_notifications::NotificationAccountMailer;

use crate::database::AppDatabase;

/// Maximum OAuth tokens kept in memory when no Valkey is configured.
const LOCAL_OAUTH_CACHE_CAPACITY: u64 = 256;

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
/// in `valkey` when available.
pub fn mail_service(
    config: &AppConfig,
    env: &EnvSource,
    database: &AppDatabase,
    valkey: Option<Arc<ValkeyCacheBackend>>,
) -> MailService {
    let billing_enabled = crate::billing_enabled(env);
    let mut warnings = Vec::new();
    let block_private = env.parse_switch(
        "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
        billing_enabled,
        false,
        &mut warnings,
    );
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let cache: Arc<dyn CacheBackend> = match valkey {
        Some(valkey) => valkey,
        None => Arc::new(LocalCacheBackend::new(LOCAL_OAUTH_CACHE_CAPACITY)),
    };
    let store = Arc::new(PgEmailStore::new(database.service()));
    let transports = Arc::new(ProviderMailTransports::new(
        cache,
        EgressPolicy::new(block_private),
    ));
    let render_settings = EmailRenderSettings {
        branding: None,
        is_billing_enabled: billing_enabled,
        server_support_email: None,
        year: None,
    };
    let admin_dashboard_url = format!("{}/admin", config.base_url());
    MailService::new(
        store,
        transports,
        server_email_environment(env),
        render_settings,
        admin_dashboard_url,
    )
}

/// Builds the real [`AccountMailer`] (`NotificationAccountMailer`) delivering
/// account emails through `MailService` over PostgreSQL `GlobalConfig` /
/// `GLOBAL_EMAIL_*`.
pub fn account_mailer(
    config: &AppConfig,
    env: &EnvSource,
    database: &AppDatabase,
    valkey: Option<Arc<ValkeyCacheBackend>>,
) -> Arc<dyn AccountMailer> {
    let service = mail_service(config, env, database, valkey);
    Arc::new(NotificationAccountMailer::new(service, config.base_url()))
}
