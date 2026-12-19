//! Data Observability's BI and reverse ETL tools (Node's `Utils/DataObservability/Bi`, at
//! `9d77202ce4e`): each tool's dashboards and the tables behind them, read with its own
//! credentials over the egress guard every data source is held to ([`connectors`]), matched to
//! watched tables ([`matching`]), kept as the tool says ([`sync`]) with why they are, or are not,
//! on watched tables ([`summary`]); and the monitor on a Power BI tool's failed refreshes
//! ([`refresh_alert`]).
//!
//! Metabase, Superset, Tableau, Looker, Hightouch and Census are read. Power BI is not read by
//! this server yet: its read fails saying so, and what an earlier read kept stays as it was. The
//! tables its datasets' Power Query expressions read ([`power_query`]) and its dataflows' entities
//! read ([`power_bi_dataflows`]) are ported, not used yet.

pub mod connectors;
pub mod matching;
pub mod power_bi_dataflows;
pub mod power_query;
pub mod refresh_alert;
pub mod request_error;
pub mod routes;
pub mod summary;
pub mod sync;
pub mod tables;
#[cfg(test)]
mod tests;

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
