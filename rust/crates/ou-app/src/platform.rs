//! The platform's routes Node's BaseAPI adds beside the models' CRUD
//! (`ou_domain_platform`): status pages, dashboards, forms, workspaces, the
//! security and data routes and the rest, on Node's tables, telling callers
//! apart with the shared resolver.
//!
//! The forms', calendar feeds' and public dashboards' rate limits are
//! counted in Valkey, under the keys Node counts them under in Redis, so
//! every replica counts the same. What the platform has no port of yet - its
//! data source connectors, video call sign-in and tool importers (#14135,
//! #14134, #14136), and the routes it does not serve yet - refuses, saying
//! so. Only its routes under `/api` are mounted ([`build_api_router`]): the
//! server answers its status checks itself, and the frontends answer the
//! status pages' and public dashboards' feeds (`/rss`, `/llms.txt` and
//! theirs under `/status-page` and `/public-dashboard`).

use std::sync::Arc;

use axum::Router;
use ou_base_api::AuthResolver;
use ou_cache::ValkeyCacheBackend;
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{PlatformConfig, PlatformDomainState, ServerSettings};
use ou_domain_platform::{build_api_router, PlatformAuth};
use ou_frontend_host::spa::issues_free_custom_domain_certificates;
use ou_security::CacheRateLimitStore;

use crate::features::Context;
use crate::keys;

/// The routes on `context`'s PostgreSQL, telling callers apart with `auth`,
/// with their rate limits counted in `valkey`. The settings Node reads from
/// its environment are read from `context`'s, with a warning for each value
/// Node would warn of.
pub fn router(
    context: &Context<'_>,
    auth: Arc<dyn AuthResolver>,
    valkey: Arc<ValkeyCacheBackend>,
) -> Router {
    let env = context.env;
    let mut warnings = Vec::new();
    let config = PlatformConfig::for_server(
        ServerSettings {
            host: context.config.host.clone(),
            http_protocol: context.config.http_protocol.clone(),
            encryption_secret: keys::encryption_secret(env),
            token_signing_key: context.signing_key.active_key().to_string(),
            issues_free_custom_domain_certificates: issues_free_custom_domain_certificates(env),
        },
        env,
        &mut warnings,
    );
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let store = PgPlatformStore::new(context.datastores.postgres.clone(), &config);
    let state = PlatformDomainState::for_server(
        config,
        Arc::new(store),
        Arc::new(CacheRateLimitStore::new(valkey)),
        env,
    );
    build_api_router(Arc::new(state), PlatformAuth::new(auth))
}
