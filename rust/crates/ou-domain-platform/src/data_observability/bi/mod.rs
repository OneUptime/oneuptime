//! Data Observability's BI and reverse ETL tools (Node's `Utils/DataObservability/Bi`, at
//! `9d77202ce4e`): each tool's dashboards and the tables behind them, read with its own
//! credentials over the egress guard every data source is held to ([`connectors`]), matched to
//! watched tables ([`matching`]), kept as the tool says ([`sync`]) with why they are, or are not,
//! on watched tables ([`summary`]); and the monitor on a Power BI tool's failed refreshes
//! ([`refresh_alert`]).
//!
//! Metabase, Superset, Tableau, Looker, Power BI, Hightouch and Census are read. Power BI scans
//! workspaces incrementally ([`power_bi_scanner`], [`power_bi_read_state`], [`power_bi_scan`]),
//! reads Power Query expressions ([`power_query`]) and exported dataflows ([`power_bi_dataflows`]),
//! records dashboard views from the activity log ([`power_bi_activity`], [`usage`]), and tracks
//! dataset refresh histories ([`power_bi_refreshes`]).

pub mod connectors;
pub mod matching;
pub mod power_bi_activity;
pub mod power_bi_dataflows;
pub mod power_bi_read_state;
pub mod power_bi_refreshes;
pub mod power_bi_scan;
pub mod power_bi_scanner;
#[cfg(test)]
mod power_bi_tests;
pub mod power_query;
pub mod refresh_alert;
pub mod request_error;
pub mod routes;
pub mod summary;
pub mod sync;
pub mod tables;
#[cfg(test)]
mod tests;
pub mod usage;

use crate::state::PlatformConfig;
use ou_config::EnvSource;
use ou_http_kit::outbound_user_agent;
use ou_security_connectors::transport::GuardedTransport;
use ou_security_connectors::ConnectorTransport;
use ou_workers::ExecutorDeps;
use std::sync::Arc;

/// Whether a request to a tool keeps off private networks (`shouldBlockPrivateAddresses`):
/// where `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` says so, and on a server that bills its projects.
fn blocks_private_addresses(env: &EnvSource, billing_enabled: bool) -> bool {
    let mut warnings = Vec::new();
    billing_enabled
        || env.parse_switch(
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            false,
            false,
            &mut warnings,
        )
}

/// The way out to the tools of a route's server (`DataSourceHttpFetch`).
pub fn server_bi_transport(config: &PlatformConfig) -> Arc<dyn ConnectorTransport> {
    let env = EnvSource::from_process_env().unwrap_or_default();
    Arc::new(GuardedTransport::new(
        blocks_private_addresses(&env, config.is_billing_enabled),
        outbound_user_agent(&config.app_version),
    ))
}

/// The way out to the tools of the jobs' server.
pub fn job_bi_transport(deps: &ExecutorDeps) -> Arc<dyn ConnectorTransport> {
    Arc::new(GuardedTransport::new(
        blocks_private_addresses(&deps.env, deps.billing_enabled),
        outbound_user_agent(&deps.env.app_version()),
    ))
}

#[cfg(test)]
mod transport_tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
    use sqlx::postgres::PgPoolOptions;

    #[tokio::test]
    async fn private_address_blocking_follows_billing_and_env_switch() {
        let empty = EnvSource::default();
        assert!(!blocks_private_addresses(&empty, false));
        assert!(blocks_private_addresses(&empty, true));

        let enabled = EnvSource::from_pairs([("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "true")]);
        assert!(blocks_private_addresses(&enabled, false));

        let cfg = PlatformConfig {
            is_billing_enabled: true,
            ..PlatformConfig::default()
        };
        let _transport = server_bi_transport(&cfg);

        if let Ok(pool) = PgPoolOptions::new().connect_lazy("postgres://localhost/postgres") {
            let service = Arc::new(PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig::default(),
            ));
            let deps = ExecutorDeps::new(pool, service, Arc::new(LocalCacheBackend::new(16)))
                .with_env(Arc::new(enabled));
            let _job_transport = job_bi_transport(&deps);
        }
    }
}
