//! The app's database layer, as Node's services share one `DatabaseService`:
//! one [`PgServiceConfig`] that every `PgService` the app builds is built
//! from (`BaseApiConfig::service_config` included), and one shared
//! [`PgService`] for the stores that take one. The config holds Node's
//! encryption secrets, the RBAC engine with OneUptime's billing gates, the
//! live updates' emitter on the realtime bus (`RealtimeModelEventEmitter`,
//! the bus the `/realtime` socket listens to, through Valkey), and every
//! crate's model hooks in one [`PgHookRegistry`], run where Node's
//! `DatabaseService` runs them (#14041), with what they need beside the
//! service in one [`ModelHookDeps`], read once as Node reads its settings.
//!
//! The audit log emitter is the Enterprise module's audit log recorder
//! ([`crate::enterprise`]), as only Node's Enterprise Edition records the
//! audit log of its `@EnableAuditLog` models: the Community Edition has none.
//!
//! Not there yet, each for want of a Rust port: a workflow trigger emitter
//! (the triggers of Node's `@EnableWorkflow` models), and the read replica
//! (`DATABASE_READ_REPLICA_*`): every read goes to the primary.

use std::sync::Arc;

use ou_config::EnvSource;
use ou_db_pg::{
    AccessChangeRelay, HookRegistryError, PgHookRegistry, PgService, PgServiceConfig, RbacEngine,
    ReadReplicaRouter, RealtimeEventEmitter, SqlxPgExecutor,
};
use ou_model_hooks::{DashboardUrl, ModelHookDeps};
use ou_realtime::{RealtimeBus, RealtimeModelEventEmitter};
use ou_workflow::hooks::{ClusterKeySource, WorkflowHookDeps, WorkflowServiceNotice};
use sqlx::PgPool;

use crate::datastores::Datastores;
use crate::enterprise::{self, EnterpriseModule};
use crate::keys;

/// Registers every crate's model hooks into `registry`, the one the app
/// hands every `PgService`, with `deps`, what they need beside the service:
/// whether the server bills its projects (only then do a plan's limits
/// hold), and the pool the services' own statements run in (a new incident
/// or alert takes its project's next number there, and without one is
/// refused), among the rest. A crate that ports its models' hooks adds its
/// line here; a crate without any yet registers nothing. The workflow models'
/// hooks take `workflow`, what they need beside the service.
pub fn register_model_hooks(
    registry: &mut PgHookRegistry,
    deps: &ModelHookDeps,
    workflow: &WorkflowHookDeps,
) -> Result<(), HookRegistryError> {
    ou_model_hooks::register_model_hooks(registry, deps)?;
    let mut incidents = ou_domain_incidents::hooks::IncidentsHookDeps::new(deps.billing_enabled);
    if let Some(pool) = &deps.postgres {
        incidents = incidents.with_postgres(pool.clone());
    }
    ou_domain_incidents::hooks::register_model_hooks(registry, &incidents)?;
    ou_ai::hooks::register_model_hooks(registry)?;
    ou_notifications::model_hooks::register_model_hooks(registry)?;
    ou_domain_core::hooks::register_model_hooks(registry)?;
    ou_workflow::hooks::register_model_hooks(registry, workflow)?;
    ou_domain_platform::security_data_hooks::register_model_hooks(
        registry,
        &ou_domain_platform::security_data_hooks::SecurityDataHookDeps::new(
            deps.postgres.clone(),
            None,
        ),
    )?;
    Ok(())
}

/// What the model hooks need beside the service, read from `env` and taken
/// from `datastores` once, as Node reads its settings when it starts:
/// whether the server bills its projects (`BILLING_ENABLED`), the app's pool
/// and its Valkey, where the dashboard is (`HTTP_PROTOCOL` and `HOST`), and
/// the relay the hooks announce access changes through, which the
/// composition fills with its session checks' resolver
/// ([`AppDatabase::access_changes`]).
pub fn model_hook_deps(env: &EnvSource, datastores: &Datastores) -> ModelHookDeps {
    let deps = ModelHookDeps::new()
        .with_billing_enabled(crate::billing_enabled(env))
        .with_postgres(datastores.postgres.clone())
        .with_dashboard_url(DashboardUrl::from_env(env));
    match datastores.cache.clone() {
        Some(valkey) => deps.with_cache(valkey),
        None => deps,
    }
}

/// What the workflow models' hooks need: the app's database, and notices
/// to the workflow service in this app (Node's `WorkflowHostname`,
/// `SERVER_APP_HOSTNAME:APP_PORT`), presenting the installation's cluster
/// key, read on the first notice (`getInstallationClusterKey`).
pub fn workflow_hook_deps(env: &EnvSource, postgres: &PgPool) -> WorkflowHookDeps {
    let host = env
        .get_non_empty("SERVER_APP_HOSTNAME")
        .unwrap_or_else(|| "localhost".to_string());
    let app = format!(
        "http://{host}:{}",
        env.parse_port("APP_PORT", 80, &mut Vec::new())
    );
    let (env, pool) = (env.clone(), postgres.clone());
    let key_source: ClusterKeySource = Arc::new(move || {
        let (env, pool) = (env.clone(), pool.clone());
        Box::pin(async move {
            let secret = env.get_non_empty("ONEUPTIME_SECRET");
            let configured = secret.filter(|s| !ou_config::setup::is_shipped_secret_value(Some(s)));
            if let Some(secret) = configured {
                return Ok(secret);
            }
            let signing_key = keys::token_signing_key(&pool, &env).await?;
            let label = ou_security::INSTALLATION_CLUSTER_KEY_LABEL;
            Ok(hex::encode(signing_key.derive_key(label)))
        })
    });
    WorkflowHookDeps::new(
        postgres.clone(),
        WorkflowServiceNotice::new(app, key_source),
    )
}

/// The app's database layer: the config every `PgService` is built from,
/// and the service the app's stores share.
#[derive(Debug, Clone)]
pub struct AppDatabase {
    config: PgServiceConfig,
    service: Arc<PgService>,
    realtime_bus: Option<RealtimeBus>,
    access_changes: AccessChangeRelay,
}

impl AppDatabase {
    /// The database layer on `datastores`, set up from `env` as Node's
    /// `DatabaseService` is: `ENCRYPTION_SECRET` for the encrypted and hashed
    /// columns, with `ENCRYPTION_SECRET_PREVIOUS` read too during a rotation,
    /// model changes published on the realtime bus when there is a Valkey,
    /// every crate's model hooks, and the permission checks of an install
    /// that bills its projects or not, as Node reads `BILLING_ENABLED`.
    pub fn new(env: &EnvSource, datastores: &Datastores) -> Result<Self, HookRegistryError> {
        Self::with_enterprise(env, datastores, None)
    }

    /// The same, with the hooks and the audit log recorder of the
    /// Enterprise Edition's `module`, where the server runs one
    /// ([`crate::enterprise`]).
    pub fn with_enterprise(
        env: &EnvSource,
        datastores: &Datastores,
        module: Option<&Arc<dyn EnterpriseModule>>,
    ) -> Result<Self, HookRegistryError> {
        let deps = model_hook_deps(env, datastores);
        let billing_enabled = deps.billing_enabled;
        let mut hooks = PgHookRegistry::new();
        let workflow = workflow_hook_deps(env, &datastores.postgres);
        register_model_hooks(&mut hooks, &deps, &workflow)?;
        enterprise::register_model_hooks(module, &mut hooks)?;
        let realtime_bus = datastores
            .cache
            .clone()
            .map(|valkey| RealtimeBus::with_pubsub(valkey));
        let realtime_emitter: Option<Arc<dyn RealtimeEventEmitter>> = match &realtime_bus {
            Some(bus) => Some(Arc::new(RealtimeModelEventEmitter::new(bus))),
            None => None,
        };
        let config = PgServiceConfig {
            encryption_secret: keys::encryption_secret(env),
            previous_encryption_secret: env.get_non_empty("ENCRYPTION_SECRET_PREVIOUS"),
            rbac: RbacEngine::new().with_billing_enabled(billing_enabled),
            replica_router: Arc::new(ReadReplicaRouter::new(false)),
            audit_emitter: enterprise::audit_log_recorder(module, datastores),
            workflow_emitter: None,
            realtime_emitter,
            hooks,
        };
        let executor = Arc::new(SqlxPgExecutor::new(datastores.postgres.clone(), None));
        let service = Arc::new(PgService::new(executor, config.clone()));
        Ok(Self {
            config,
            service,
            realtime_bus,
            access_changes: deps.access_changes,
        })
    }

    /// The config every `PgService` the app builds is built from.
    pub fn config(&self) -> PgServiceConfig {
        self.config.clone()
    }

    /// The `PgService` the app's stores share, on the app's PostgreSQL pool.
    pub fn service(&self) -> Arc<PgService> {
        Arc::clone(&self.service)
    }

    /// The bus the model events go out on, and the `/realtime` socket
    /// listens to: through Valkey, so every replica hears every other.
    /// `None` without a Valkey.
    pub fn realtime_bus(&self) -> Option<RealtimeBus> {
        self.realtime_bus.clone()
    }

    /// The relay the model hooks announce the access changes they make
    /// through (Node's `RealtimeAccessChanges`): the composition fills it
    /// with its session checks' resolver once that is built, which tells this
    /// server and the others; an announcement before that is said in the log.
    pub fn access_changes(&self) -> AccessChangeRelay {
        self.access_changes.clone()
    }
}
