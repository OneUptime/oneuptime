//! Domain-engine-backed data migration runner (`ou-app`), implementing
//! [`ou_setup::migrations_17x::DomainDataMigrationRunner`] for all 39
//! domain-backed migrations (9 `17.x` + 30 pre-`17.0.0`) by delegating to the
//! canonical Rust domain crates, and for this server's own repairs.

mod migrations_17x;
mod pre17_access_billing;
mod pre17_analytics_platform;
mod pre17_monitors_network;
mod pre17_security_runbooks;
mod repairs;

use ou_cache::{
    CacheBackend, DistributedLock, LocalCacheBackend, LockWhileAwayToo, ValkeyCacheBackend,
};
use ou_config::automatic_records::AutomaticRecord;
use ou_config::EnvSource;
use ou_db_ch::ClickHouseClient;
use ou_db_pg::milestones::ProjectMilestones;
use ou_db_pg::{AccessChangeRelay, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::monitor_status_hooks::register_monitor_status_hooks;
use ou_domain_incidents::hooks::{
    register_model_hooks as register_incident_model_hooks, IncidentsHookDeps,
};
use ou_model_hooks::DashboardUrl;
use ou_setup::migrations_17x::{DomainDataMigrationRunner, DomainMigrationFuture};
use ou_workers::ExecutorDeps;
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;

use crate::database::MetricsBehind;
use crate::written_behind::{WrittenBehind, HANDED_ON_WITHIN};

/// Runs all domain-engine-backed data migrations (`17.x` + pre-`17.0.0`) on the
/// live PostgreSQL, ClickHouse, and Valkey/local cache connections used by
/// `oneuptime migrate`.
pub struct AppDomainDataMigrationRunner {
    deps: ExecutorDeps,
    locks: Arc<dyn DistributedLock>,
    encryption_secret: String,
    previous_encryption_secret: Option<String>,
    /// The metrics of the incidents and alerts the migrations change.
    behind: Option<WrittenBehind>,
}

impl std::fmt::Debug for AppDomainDataMigrationRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppDomainDataMigrationRunner")
            .field("has_clickhouse", &self.deps.clickhouse.is_some())
            .finish()
    }
}

impl AppDomainDataMigrationRunner {
    /// Builds a runner from the connections already opened by `oneuptime migrate`.
    pub fn new(
        pool: PgPool,
        clickhouse: Option<ClickHouseClient>,
        valkey: Option<Arc<ValkeyCacheBackend>>,
        env: &EnvSource,
        encryption_secret: String,
        previous_encryption_secret: Option<String>,
    ) -> Self {
        let local = Arc::new(LocalCacheBackend::new(1_024));
        let (cache, locks): (Arc<dyn CacheBackend>, Arc<dyn DistributedLock>) = match &valkey {
            // A server migrates as it starts while Valkey is away too.
            Some(v) => (
                Arc::clone(v) as Arc<dyn CacheBackend>,
                Arc::new(LockWhileAwayToo::new(Arc::clone(v) as _, local)),
            ),
            None => (
                Arc::clone(&local) as Arc<dyn CacheBackend>,
                local as Arc<dyn DistributedLock>,
            ),
        };

        let dashboard_url = DashboardUrl::from_env(env);
        let mut hooks = PgHookRegistry::new();
        if let Err(err) =
            register_monitor_status_hooks(&mut hooks, Arc::clone(&locks), dashboard_url.clone())
        {
            tracing::warn!(
                error = %err,
                "AppDomainDataMigrationRunner: could not register monitor status hooks"
            );
        }

        let behind = clickhouse.as_ref().map(|clickhouse| WrittenBehind {
            clickhouse: clickhouse.clone(),
            metrics: Some(MetricsBehind::new(
                pool.clone(),
                clickhouse.clone(),
                valkey.clone(),
            )),
            arrivals: None,
            postgres: pool.clone(),
        });
        let metrics = behind.as_ref().and_then(|behind| behind.metrics.clone());
        let mut incidents_deps = IncidentsHookDeps::new(crate::billing_enabled(env))
            .with_incidents_held_back(!env.opens_automatically(AutomaticRecord::Incident))
            .with_postgres(pool.clone())
            .with_encryption_secret(encryption_secret.clone())
            .with_previous_encryption_secret(previous_encryption_secret.clone())
            .with_dashboard_url(dashboard_url)
            .with_cache(Arc::clone(&cache));
        if let Some(metrics) = &metrics {
            incidents_deps =
                incidents_deps.with_measurement_and_analytics_sink(Arc::new(metrics.clone()));
        }
        if let Err(err) = register_incident_model_hooks(&mut hooks, &incidents_deps) {
            tracing::warn!(
                error = %err,
                "AppDomainDataMigrationRunner: could not register incident/alert model hooks"
            );
        }

        let service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                encryption_secret: encryption_secret.clone(),
                previous_encryption_secret: previous_encryption_secret.clone(),
                hooks,
                ..PgServiceConfig::without_key()
            },
        ));
        if let Some(metrics) = &metrics {
            metrics.set_service(&service);
        }

        let milestones = Arc::new(ProjectMilestones::new(
            pool.clone(),
            AccessChangeRelay::new(),
            None,
        ));
        let mut deps = ExecutorDeps::for_server(
            pool,
            service,
            cache,
            milestones,
            Arc::new(ou_db_pg::WorkspaceMessagingRelay::new()),
        )
        .with_env(env.clone());
        if let Some(ch) = clickhouse {
            deps = deps.with_clickhouse(ch);
        }
        if let Some(v) = valkey {
            deps = deps.with_valkey(v);
        }

        Self {
            deps,
            locks,
            encryption_secret,
            previous_encryption_secret,
            behind,
        }
    }

    /// Waits up to `budget` until ClickHouse has the metrics of the incidents and alerts the
    /// migrations changed. What it has not by then waits in the job queue for a server.
    pub async fn finish(&self, budget: Duration) {
        if let Some(behind) = &self.behind {
            behind.finish(budget, HANDED_ON_WITHIN).await;
        }
    }

    async fn run_one(&self, name: &str) -> Result<(), String> {
        if let Some(res) =
            migrations_17x::run_17x_domain_migration(name, &self.deps, &self.locks).await
        {
            return res;
        }
        if let Some(res) = pre17_access_billing::run_pre17_access_billing_migration(
            name,
            &self.deps,
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
        .await
        {
            return res;
        }
        if let Some(res) =
            pre17_monitors_network::run_pre17_monitors_network_migration(name, &self.deps).await
        {
            return res;
        }
        if let Some(res) = pre17_security_runbooks::run_pre17_security_runbooks_migration(
            name,
            &self.deps,
            &self.encryption_secret,
            self.previous_encryption_secret.as_deref(),
        )
        .await
        {
            return res;
        }
        if let Some(res) = pre17_analytics_platform::run_pre17_analytics_platform_migration(
            name,
            &self.deps,
            &self.locks,
        )
        .await
        {
            return res;
        }
        if let Some(res) = repairs::run_repair(name, &self.deps).await {
            return res;
        }
        Err(format!("unknown domain data migration \"{name}\""))
    }
}

impl DomainDataMigrationRunner for AppDomainDataMigrationRunner {
    fn run_domain_migration<'a>(&'a self, name: &'a str) -> DomainMigrationFuture<'a> {
        Box::pin(self.run_one(name))
    }
}

#[cfg(test)]
mod tests {
    use ou_setup::data_migrations::REPAIRS;
    use ou_setup::migrations_17x::DOMAIN_DATA_MIGRATIONS_17X;
    use ou_setup::migrations_pre17::DOMAIN_DATA_MIGRATIONS_PRE17;
    use std::collections::BTreeSet;

    #[test]
    fn every_declared_domain_migration_has_a_handler_branch() {
        let sources = [
            include_str!("migrations_17x.rs"),
            include_str!("pre17_access_billing/mod.rs"),
            include_str!("pre17_monitors_network.rs"),
            include_str!("pre17_security_runbooks.rs"),
            include_str!("pre17_analytics_platform.rs"),
            include_str!("repairs.rs"),
        ];

        let mut seen = BTreeSet::new();
        for name in DOMAIN_DATA_MIGRATIONS_17X
            .iter()
            .chain(DOMAIN_DATA_MIGRATIONS_PRE17.iter())
            .chain(&REPAIRS)
        {
            assert!(seen.insert(*name), "duplicate domain migration {name}");
            let arrow_pattern = format!("\"{name}\" =>");
            let or_pattern = format!("\"{name}\" |");
            let matches = sources
                .iter()
                .filter(|src| src.contains(&arrow_pattern) || src.contains(&or_pattern))
                .count();
            assert_eq!(
                matches, 1,
                "domain migration {name} expected exactly 1 dispatch arm across domain modules, found {matches}"
            );
        }
        assert_eq!(seen.len(), 39 + REPAIRS.len());
    }
}
