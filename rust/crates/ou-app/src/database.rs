//! The app's database layer, as Node's services share one `DatabaseService`:
//! one [`PgServiceConfig`] that every `PgService` the app builds is built
//! from (`BaseApiConfig::service_config` included), and one shared
//! [`PgService`] for the stores that take one. The config holds Node's
//! encryption secrets, the RBAC engine with OneUptime's billing gates, the
//! realtime emitter on Valkey, and every crate's model hooks in one
//! [`PgHookRegistry`], run where Node's `DatabaseService` runs them (#14041).
//!
//! Not there yet, each for want of a Rust port: an audit log emitter (the
//! audit log of Node's `@EnableAuditLog` models), a workflow trigger emitter
//! (the triggers of Node's `@EnableWorkflow` models), and the read replica
//! (`DATABASE_READ_REPLICA_*`): every read goes to the primary.

use std::sync::Arc;

use ou_config::EnvSource;
use ou_db_pg::{
    HookRegistryError, PgHookRegistry, PgService, PgServiceConfig, PubSubRealtimeEmitter,
    RbacEngine, ReadReplicaRouter, RealtimeEventEmitter, SqlxPgExecutor,
};

use crate::datastores::Datastores;
use crate::keys;

/// Registers every crate's model hooks into `registry`, the one the app
/// hands every `PgService`. A crate that ports its models' hooks adds its
/// line here; a crate without any yet registers nothing.
pub fn register_model_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    ou_model_hooks::register_model_hooks(registry, &ou_model_hooks::ModelHookDeps::default())?;
    Ok(())
}

/// The app's database layer: the config every `PgService` is built from,
/// and the service the app's stores share.
#[derive(Debug, Clone)]
pub struct AppDatabase {
    config: PgServiceConfig,
    service: Arc<PgService>,
}

impl AppDatabase {
    /// The database layer on `datastores`, set up from `env` as Node's
    /// `DatabaseService` is: `ENCRYPTION_SECRET` for the encrypted and hashed
    /// columns, with `ENCRYPTION_SECRET_PREVIOUS` read too during a rotation,
    /// model changes published on Valkey when there is one, and every crate's
    /// model hooks.
    pub fn new(env: &EnvSource, datastores: &Datastores) -> Result<Self, HookRegistryError> {
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(&mut hooks)?;
        let realtime_emitter: Option<Arc<dyn RealtimeEventEmitter>> = match &datastores.cache {
            Some(valkey) => Some(Arc::new(PubSubRealtimeEmitter::new(valkey.clone()))),
            None => None,
        };
        let config = PgServiceConfig {
            encryption_secret: keys::encryption_secret(env),
            previous_encryption_secret: env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS"),
            rbac: RbacEngine::new(),
            replica_router: Arc::new(ReadReplicaRouter::new(false)),
            audit_emitter: None,
            workflow_emitter: None,
            realtime_emitter,
            hooks,
        };
        let executor = Arc::new(SqlxPgExecutor::new(datastores.postgres.clone(), None));
        let service = Arc::new(PgService::new(executor, config.clone()));
        Ok(Self { config, service })
    }

    /// The config every `PgService` the app builds is built from.
    pub fn config(&self) -> PgServiceConfig {
        self.config.clone()
    }

    /// The `PgService` the app's stores share, on the app's PostgreSQL pool.
    pub fn service(&self) -> Arc<PgService> {
        Arc::clone(&self.service)
    }
}
