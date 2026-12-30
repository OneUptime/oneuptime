//! What a SCIM store of the tests writes teams, memberships and private users through: the
//! service the server writes everybody's with, its hooks registered as the app registers them.

use async_trait::async_trait;
use ou_db_pg::{
    DbError, PermissionRefreshRelay, PermissionRefresher, PgHookRegistry, PgService,
    PgServiceConfig, RbacEngine, SqlxPgExecutor,
};
use ou_domain_core::hooks::register_model_hooks_with_permissions;
use ou_model_hooks::ModelHookDeps;
use parking_lot::Mutex;
use sqlx::PgPool;
use std::sync::Arc;

/// Whose permissions in which project were built again, in order.
#[derive(Debug, Default)]
pub struct Refreshed(pub Mutex<Vec<(String, String)>>);

#[async_trait]
impl PermissionRefresher for Refreshed {
    async fn refresh_all_permissions(&self, _: &str) -> Result<(), DbError> {
        Ok(())
    }

    async fn refresh_permissions_in_project(
        &self,
        user: &str,
        project: &str,
    ) -> Result<(), DbError> {
        self.0.lock().push((user.to_string(), project.to_string()));
        Ok(())
    }

    async fn forget_permissions_in_projects(&self, _: &[(&str, &str)]) {}
}

/// The hooks of every table, as the app registers them, which tell `refreshed` whose permissions
/// changed.
pub fn hooks(
    pool: &PgPool,
    refreshed: Arc<Refreshed>,
) -> Result<PgHookRegistry, Box<dyn std::error::Error>> {
    let permissions = PermissionRefreshRelay::new();
    permissions.relay_to(refreshed);
    let mut hooks = PgHookRegistry::new();
    register_model_hooks_with_permissions(&mut hooks, permissions)?;
    let deps = ModelHookDeps::new().with_postgres(pool.clone());
    ou_model_hooks::register_model_hooks(&mut hooks, &deps)?;
    Ok(hooks)
}

/// The service over `pool`, which tells `refreshed` whose permissions changed.
pub fn service(
    pool: &PgPool,
    is_billing_enabled: bool,
    refreshed: Arc<Refreshed>,
) -> Result<Arc<PgService>, Box<dyn std::error::Error>> {
    service_with(hooks(pool, refreshed)?, pool, is_billing_enabled)
}

/// The service over `pool` that runs `hooks`.
pub fn service_with(
    hooks: PgHookRegistry,
    pool: &PgPool,
    is_billing_enabled: bool,
) -> Result<Arc<PgService>, Box<dyn std::error::Error>> {
    let config = PgServiceConfig {
        hooks,
        rbac: RbacEngine::new().with_billing_enabled(is_billing_enabled),
        ..PgServiceConfig::default()
    };
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    Ok(Arc::new(PgService::new(executor, config)))
}
