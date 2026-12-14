//! The core domain routes (`ou_domain_core`): projects, teams, users, global
//! configuration, files, custom domains, monitors, probes, network inventory,
//! and `/ip-whitelist`, backed by `PgCoreStore` on PostgreSQL, `AppCache`
//! (Valkey in HA mode, [`ou_cache::LocalCacheBackend`] in single-node mode) for
//! `CacheReauthenticationStore`, `CacheChallengeStore`, `CacheRateLimitStore`,
//! `DistributedLock`, and atomic GitHub connect states, and the real
//! `NotificationAccountMailer`.

use std::sync::Arc;

use axum::Router;
use ou_auth::HttpProtocol;
use ou_base_api::AuthResolver;
use ou_cache::{AtomicCacheBackend, CacheBackend, DistributedLock};
use ou_config::{AppConfig, EnvSource};
use ou_domain_core::state::{CoreDomainConfig, CoreDomainState};
use ou_domain_core::{build_router_without_webauthn, PgCoreStore};

use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::edition::Edition;
use crate::enterprise;
use crate::features::Context;
use crate::keys;

/// Builds [`CoreDomainConfig`] from `config` and `env` as Node's core APIs
/// read their environment.
pub fn config(app: &AppConfig, env: &EnvSource) -> CoreDomainConfig {
    let http_protocol = if app.http_protocol == "https" {
        HttpProtocol::Https
    } else {
        HttpProtocol::Http
    };
    let server_version = env
        .get_non_empty("APP_VERSION")
        .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
    let free_plan_active_monitor_limit = env
        .get_non_empty("ALLOWED_ACTIVE_MONITOR_COUNT_IN_FREE_PLAN")
        .and_then(|raw| raw.trim().parse::<u64>().ok())
        .unwrap_or(10);
    CoreDomainConfig {
        encryption_secret: keys::encryption_secret(env),
        previous_encryption_secret: env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS"),
        github_webhook_secret: env.get_non_empty("GITHUB_APP_WEBHOOK_SECRET"),
        ip_whitelist_csv: env.get_non_empty("IP_WHITELIST").unwrap_or_default(),
        status_page_cname_record: env
            .get_non_empty("STATUS_PAGE_CNAME_RECORD")
            .unwrap_or_default(),
        dashboard_cname_record: env
            .get_non_empty("DASHBOARD_CNAME_RECORD")
            .unwrap_or_default(),
        form_cname_record: env.get_non_empty("FORM_CNAME_RECORD").unwrap_or_default(),
        verification_code_expiry_minutes: 15,
        verification_max_attempts: 5,
        verification_resend_cooldown_seconds: 60,
        free_plan_active_monitor_limit,
        billing_enabled: crate::billing_enabled(env),
        server_version,
        host: app.host.clone(),
        http_protocol,
    }
}

/// Builds the shared [`CoreDomainState`] on PostgreSQL (`PgCoreStore`) and
/// `cache` (`CacheReauthenticationStore`, `CacheChallengeStore`,
/// `CacheRateLimitStore`, `DistributedLock`, and atomic GitHub connect states),
/// wired with the real `NotificationAccountMailer`.
pub fn state<C>(
    app: &AppConfig,
    env: &EnvSource,
    datastores: &Datastores,
    database: &AppDatabase,
    edition: &Edition,
    auth: Arc<dyn AuthResolver>,
    cache: Arc<C>,
) -> Arc<CoreDomainState>
where
    C: CacheBackend + AtomicCacheBackend + DistributedLock + std::fmt::Debug + 'static,
{
    let encryption_secret = keys::encryption_secret(env);
    let previous = env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS");
    let mut store = PgCoreStore::new(datastores.postgres.clone())
        .with_encryption_secret(&encryption_secret)
        .with_previous_encryption_secret(previous.as_deref())
        .with_access_changes(Arc::new(database.access_changes()))
        .with_atomic_cache(Arc::clone(&cache));
    if let Some(audit) = enterprise::audit_log_recorder(edition.module(), datastores) {
        store = store.with_audit_emitter(audit);
    }
    let mut core = CoreDomainState::with_refusing_providers(
        config(app, env),
        auth,
        Arc::new(store),
        Arc::clone(&cache),
        env,
    );
    let cache_backend: Arc<dyn CacheBackend> = cache;
    core.account_mailer = crate::mail::account_mailer(app, env, database, Some(cache_backend));
    Arc::new(core)
}

/// Builds `ou-domain-core`'s Axum router for the composed app, leaving
/// `/api/user-webauthn/*` to `ou-auth`'s real passkey registration routes.
pub fn router<C>(context: &Context<'_>, auth: Arc<dyn AuthResolver>, cache: Arc<C>) -> Router
where
    C: CacheBackend + AtomicCacheBackend + DistributedLock + std::fmt::Debug + 'static,
{
    build_router_without_webauthn(state(
        context.config,
        context.env,
        context.datastores,
        context.database,
        context.edition,
        auth,
        cache,
    ))
}
