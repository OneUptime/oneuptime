//! The service that Monitor This OneUptime makes its records with, in the tests of this crate. The
//! hooks of `ou-model-hooks` run, and those that give a new project its states and statuses do not:
//! they are of `ou-domain-core`, and `ou-app` tests the whole (`monitor_this_oneuptime.rs`).

use std::sync::Arc;

use ou_db_pg::{HookRegistryError, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::{register_model_hooks, ModelHookDeps};
use sqlx::PgPool;

pub fn record_service(
    pool: &PgPool,
    encryption_secret: &str,
) -> Result<Arc<PgService>, HookRegistryError> {
    let mut hooks = PgHookRegistry::default();
    let deps = ModelHookDeps::default().with_postgres(pool.clone());
    register_model_hooks(&mut hooks, &deps)?;
    let config = PgServiceConfig {
        encryption_secret: encryption_secret.to_string(),
        hooks,
        ..PgServiceConfig::without_key()
    };
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    Ok(Arc::new(PgService::new(executor, config)))
}
