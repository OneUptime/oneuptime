//! Who a request is, as Node's middleware tells it (`UserMiddleware`,
//! `ProjectAuthorization` and the rest): ou-base-api's `PgAuthResolver` on
//! Node's tables, signing with the installation's key. With Valkey it keeps
//! the permission sets where Node keeps them, in Node's keys, announces the
//! access changes this server makes, and hears the ones other servers (Node's
//! too) announce. Without Valkey it answers the same, but shares nothing.
//!
//! One resolver serves every router that tells callers apart, so what one
//! learns or forgets, all do.

use std::sync::Arc;

use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::session_length::SessionLengthSource;
use ou_base_api::{PgAuthResolver, PgAuthSettings, SubscriptionPlan};
use ou_cache::{CacheBackend, CacheError, PubSubBackend};
use ou_config::EnvSource;
use sqlx::PgPool;

use crate::edition::Edition;

/// The installation's settings the checks depend on, read from `env` (whose
/// names are `env_names`) as Node reads them, for the `edition` the server runs.
pub fn auth_settings(env: &EnvSource, env_names: &[String], edition: &Edition) -> PgAuthSettings {
    let mut warnings = Vec::new();
    let plans = crate::env_vars(env, env_names);
    let settings = PgAuthSettings {
        encryption_secret: env.get("ENCRYPTION_SECRET").map(str::to_string),
        previous_encryption_secret: env.get("ENCRYPTION_SECRET_PREVIOUS").map(str::to_string),
        billing_enabled: env.parse_switch("BILLING_ENABLED", false, false, &mut warnings),
        subscription_plans: SubscriptionPlan::from_env(plans),
        mcp_oauth_enabled: !env.parse_switch("DISABLE_MCP_OAUTH", false, false, &mut warnings),
        enterprise_edition: edition.is_enterprise(),
    };
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    settings
}

/// The resolver on `postgres`, signing with `signing_key` and ending
/// sessions by `session_lengths` (the Enterprise module's, where it holds
/// some); with `valkey` (the app's Valkey), sharing Node's permission cache
/// there and listening for the access changes other servers announce.
pub async fn resolver<V>(
    settings: PgAuthSettings,
    postgres: PgPool,
    valkey: Option<Arc<V>>,
    signing_key: &TokenSigningKey,
    session_lengths: Option<Arc<dyn SessionLengthSource>>,
) -> Result<Arc<PgAuthResolver>, String>
where
    V: CacheBackend + PubSubBackend + 'static,
{
    let key = signing_key.active_key().to_string();
    let mut resolver = PgAuthResolver::with_signing_key(postgres, settings, key);
    if let Some(source) = session_lengths {
        resolver = resolver.with_session_lengths(source);
    }
    let Some(valkey) = valkey else {
        return Ok(Arc::new(resolver));
    };
    let resolver = Arc::new(
        resolver
            .with_shared_cache(valkey.clone())
            .with_announcements(valkey.clone()),
    );
    resolver
        .listen_for_access_changes(&*valkey)
        .await
        .map_err(unheard)?;
    Ok(resolver)
}

/// Why a server that cannot hear other servers' access changes does not start.
fn unheard(error: CacheError) -> String {
    format!("the access changes other servers announce cannot be heard: {error}")
}
