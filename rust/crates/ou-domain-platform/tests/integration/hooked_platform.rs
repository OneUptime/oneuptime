//! The platform over a PostgreSQL database, writing through a database service with the server's
//! hooks: for tests of what a route's writes tell the audit log and the workflows.

use crate::common::{router, TestResult};
use axum::Router;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::{
    AuditEvent, PgHookRegistry, PgService, PgServiceConfig, RecordingAuditEmitter,
    RecordingWorkflowEmitter, SqlxPgExecutor, WorkflowTriggerEvent,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use sqlx::PgPool;
use std::sync::Arc;

pub struct HookedPlatform {
    pub pool: PgPool,
    pub state: Arc<PlatformDomainState>,
    pub router: Router,
    audit: Arc<RecordingAuditEmitter>,
    workflows: Arc<RecordingWorkflowEmitter>,
}

impl HookedPlatform {
    pub fn over(pool: &PgPool) -> TestResult<Self> {
        Self::with_config(pool, PlatformConfig::default())
    }

    /// One that reads its telemetry from `clickhouse`, when there is one.
    pub fn reading(pool: &PgPool, clickhouse: Option<ClickHouseClient>) -> TestResult<Self> {
        Self::build(pool, PlatformConfig::default(), clickhouse)
    }

    pub fn with_config(pool: &PgPool, config: PlatformConfig) -> TestResult<Self> {
        Self::build(pool, config, None)
    }

    fn build(
        pool: &PgPool,
        config: PlatformConfig,
        clickhouse: Option<ClickHouseClient>,
    ) -> TestResult<Self> {
        let mut hooks = PgHookRegistry::new();
        register_model_hooks(
            &mut hooks,
            &SecurityDataHookDeps::new(Some(pool.clone()), None),
        )?;
        let audit = Arc::new(RecordingAuditEmitter::default());
        let workflows = Arc::new(RecordingWorkflowEmitter::default());
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: config.encryption_secret.clone(),
                hooks,
                audit_emitter: Some(audit.clone()),
                workflow_emitter: Some(workflows.clone()),
                ..PgServiceConfig::default()
            },
        );
        let mut store = PgPlatformStore::new(pool.clone(), &config);
        if let Some(clickhouse) = clickhouse {
            store = store.with_clickhouse(clickhouse);
        }
        let state = PlatformDomainState::with_components(
            config,
            Arc::new(store) as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        )
        .with_hooked_service(Arc::new(service));
        let state = Arc::new(state);
        Ok(Self {
            pool: pool.clone(),
            router: router(Arc::clone(&state)),
            state,
            audit,
            workflows,
        })
    }

    /// What the audit log was told of `table`: the rows made and deleted, then the changes.
    pub fn audited(&self, table: &str) -> Vec<AuditEvent> {
        let mut events = self.audit.events();
        events.extend(self.audit.updates().into_iter().map(|update| update.event));
        events.retain(|event| event.table_name == table);
        events
    }

    /// What the workflows were told of `table`.
    pub fn triggered(&self, table: &str) -> Vec<WorkflowTriggerEvent> {
        let mut events = self.workflows.events();
        events.retain(|event| event.table_name == table);
        events
    }
}
