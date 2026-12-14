//! Workflow engine and HTTP API (`/workflow/*` and `/api/huntress/webhook/{secretkey}`),
//! built on PostgreSQL (`PgWorkflowStore`, `PgWorkflowQueue`, `PgBaseModelStore`),
//! Valkey in HA mode (`ValkeyApprovalStorage`) or in-process `InMemoryApprovalStorage`
//! and `LocalCacheBackend` in single-node mode, live outbound integrations
//! (`LiveIntegrationBackend`), and the shared `PgAuthResolver`.

use std::collections::BTreeMap;
use std::sync::Arc;

use axum::Router;
use ou_base_api::AuthResolver;
use ou_jobs::PgJobQueue;
use ou_security::{
    CacheRateLimitStore, ClientIpResolver, ClusterKeyAuthorization, WrongClusterKeyLimit,
};
use ou_workflow::{
    ApprovalStorage, ApprovalStore, BaseModelStore, InMemoryApprovalStorage,
    LiveIntegrationBackend, PgBaseModelStore, PgWorkflowQueue, PgWorkflowStore,
    ValkeyApprovalStorage, WorkflowEngine, WorkflowQueue, WorkflowState, WorkflowStore,
};
use parking_lot::Mutex;

use crate::database::AppDatabase;
use crate::datastores::Datastores;
use crate::features::Context;

/// Production workflow engine and backing PostgreSQL stores.
#[derive(Debug)]
struct WorkflowParts {
    engine: Arc<WorkflowEngine>,
    store: Arc<dyn WorkflowStore>,
    queue: Arc<dyn WorkflowQueue>,
    model_store: Arc<dyn BaseModelStore>,
}

fn build_parts(datastores: &Datastores, database: &AppDatabase) -> WorkflowParts {
    let pool = datastores.postgres.clone();
    let db_config = database.config();
    let store: Arc<dyn WorkflowStore> = Arc::new(PgWorkflowStore::new(
        pool.clone(),
        database.service(),
        db_config.encryption_secret,
        db_config.previous_encryption_secret,
    ));
    let queue: Arc<dyn WorkflowQueue> =
        Arc::new(PgWorkflowQueue::new(PgJobQueue::new(pool.clone())));
    let model_store: Arc<dyn BaseModelStore> =
        Arc::new(PgBaseModelStore::new(pool, database.service()));
    let approval_storage: Arc<dyn ApprovalStorage> = match &datastores.cache {
        Some(valkey) => Arc::new(ValkeyApprovalStorage::new(valkey)),
        None => Arc::new(InMemoryApprovalStorage::default()),
    };
    let mut engine = WorkflowEngine::in_memory(Arc::clone(&store), Arc::clone(&queue));
    engine.model_store = Arc::clone(&model_store);
    engine.approval_store = Arc::new(ApprovalStore::new(approval_storage));
    engine.integration_backend = Arc::new(LiveIntegrationBackend::new());
    WorkflowParts {
        engine: Arc::new(engine),
        store,
        queue,
        model_store,
    }
}

/// Builds the production [`WorkflowEngine`] on PostgreSQL (`PgWorkflowStore`,
/// `PgWorkflowQueue`, `PgBaseModelStore`), Valkey (`ValkeyApprovalStorage`) or
/// single-node `InMemoryApprovalStorage`, and [`LiveIntegrationBackend`].
pub fn engine(datastores: &Datastores, database: &AppDatabase) -> Arc<WorkflowEngine> {
    build_parts(datastores, database).engine
}

/// Builds the `/workflow/*` and `/api/huntress/webhook/{secretkey}` router backed
/// by PostgreSQL, `AppCache`, [`LiveIntegrationBackend`], and the shared [`AuthResolver`].
pub fn router(context: &Context<'_>) -> Router {
    let parts = build_parts(context.datastores, context.database);
    let app_cache = context.datastores.app_cache();
    let limits = Arc::new(CacheRateLimitStore::new(Arc::clone(&app_cache)));
    let cluster_key = ClusterKeyAuthorization::new(
        context.env.get_non_empty("ONEUPTIME_SECRET"),
        context.signing_key.active_key(),
        Arc::new(WrongClusterKeyLimit::new(limits)),
        ClientIpResolver::from_env(context.env),
    )
    .installation_cluster_key();
    let resolver: Arc<dyn AuthResolver> = context.auth.clone();
    let state = WorkflowState {
        cluster_key,
        workflows_product_enabled: true,
        store: parts.store,
        queue: parts.queue,
        model_store: parts.model_store,
        engine: parts.engine,
        schedule_reconciler: Mutex::new(BTreeMap::new()),
        huntress_deliveries: app_cache,
        member_tokens: Mutex::new(BTreeMap::new()),
        auth_resolver: Some(resolver),
    };
    ou_workflow::api::build_router(Arc::new(state))
}
