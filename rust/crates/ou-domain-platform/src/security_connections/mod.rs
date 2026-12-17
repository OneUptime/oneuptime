//! The security products a project is connected to, read on a schedule and on demand, as Node's
//! `Server/Utils/SecurityEvent/Connectors` did:
//!
//! - [`run_executor`]: `SecurityEvents:PollSecurityEventConnections` queues a run for each
//!   connection that is due, and `SecurityEvents:RunSecurityEventConnection` carries one out. Every
//!   operation - a poll, a preview, an import, a queued test - is a row of
//!   `SecurityEventConnectionRun` and a job, so the Dashboard shows what is queued, what ran and
//!   what it found.
//! - [`poller`]: one run, its window and cursor worked out in [`windows`], its alerts' cases opened
//!   in [`cases`].
//! - [`tester`]: Test connection, which runs where it is asked and never through the queue: what
//!   stops a connection from importing is often that no worker takes the queue's jobs, and a test
//!   that needed one could not say so ([`platform_health`]).
//! - [`routes`]: the three routes the Dashboard asks these through.
//!
//! The products themselves are `ou_security_connectors`.

pub mod cases;
pub mod connection;
pub mod platform_health;
pub mod poller;
pub mod routes;
pub mod run;
pub mod run_executor;
pub mod tester;
pub mod windows;

pub use routes::{post_field_choices, post_run, post_test};

use ou_cache::redis_semaphore::Semaphore;
use ou_http_kit::outbound_user_agent;
use ou_security_connectors::transport::GuardedTransport;
use ou_security_connectors::{
    connector, ConnectorError, ConnectorTransport, Provider, SecurityEventConnector,
};
use ou_workers::ExecutorDeps;
use std::fmt;
use std::sync::Arc;

/// The ClickHouse cluster of an installation that names none.
const DEFAULT_CLUSTER: &str = "oneuptime";

/// What reading connected products takes: the server's stores, and the way out to the products.
#[derive(Clone)]
pub struct SecurityConnections {
    pub(crate) deps: ExecutorDeps,
    transport: Arc<dyn ConnectorTransport>,
}

impl fmt::Debug for SecurityConnections {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecurityConnections")
            .field("transport", &self.transport)
            .finish_non_exhaustive()
    }
}

impl SecurityConnections {
    /// Over the server's stores, asking products as its settings let it: private networks are kept
    /// off where `DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES` says so, and always on a server that bills
    /// its projects.
    pub fn new(deps: ExecutorDeps) -> Self {
        let mut warnings = Vec::new();
        let block_private = deps.env.parse_switch(
            "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
            deps.billing_enabled,
            false,
            &mut warnings,
        );
        let user_agent = outbound_user_agent(&deps.env.app_version());
        Self {
            deps,
            transport: Arc::new(GuardedTransport::new(block_private, user_agent)),
        }
    }

    /// The same, asking products through `transport`: a test's fake ones.
    #[must_use]
    pub fn with_transport(mut self, transport: Arc<dyn ConnectorTransport>) -> Self {
        self.transport = transport;
        self
    }

    fn connector(
        &self,
        provider: Provider,
    ) -> Result<Arc<dyn SecurityEventConnector>, ConnectorError> {
        connector(provider, Arc::clone(&self.transport))
    }

    /// The locks every server of the installation shares.
    fn semaphore(&self) -> Semaphore {
        Semaphore::from_backend(self.deps.valkey.as_deref())
    }

    fn cluster(&self) -> String {
        self.deps
            .env
            .get_non_empty("CLICKHOUSE_CLUSTER_NAME")
            .unwrap_or_else(|| DEFAULT_CLUSTER.to_string())
    }
}
