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

pub mod blocking_control;
pub mod cases;
pub mod connection;
pub mod crowdsec_own_address;
pub mod platform_health;
pub mod poller;
pub mod pushed;
pub mod routes;
pub mod run;
pub mod run_executor;
pub mod source_alerts;
pub mod tester;
pub mod windows;

pub use routes::{post_blocking, post_crowdsec_lift_ban, post_field_choices, post_run, post_test};

use crate::security_detection::default_ssrf_policy;
use crate::security_event_forward::send::{DestinationTransport, LiveDestinationTransport};
use ou_cache::redis_semaphore::Semaphore;
use ou_http_kit::outbound_user_agent;
use ou_security_connectors::transport::GuardedTransport;
use ou_security_connectors::{connector, ConnectorTransport, Provider, SecurityEventConnector};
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
    /// The way out to the SIEMs security events are sent to, which a destination's test takes.
    destinations: Arc<dyn DestinationTransport>,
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
        let destinations = Arc::new(LiveDestinationTransport {
            policy: default_ssrf_policy(&deps),
        });
        Self {
            deps,
            transport: Arc::new(GuardedTransport::new(block_private, user_agent)),
            destinations,
        }
    }

    /// The same, asking products through `transport`: a test's fake ones.
    #[must_use]
    pub fn with_transport(mut self, transport: Arc<dyn ConnectorTransport>) -> Self {
        self.transport = transport;
        self
    }

    /// The same, sending to SIEMs through `transport`: a test's fake ones.
    #[must_use]
    pub fn with_destination_transport(mut self, transport: Arc<dyn DestinationTransport>) -> Self {
        self.destinations = transport;
        self
    }

    /// The way out to the security products.
    pub fn transport(&self) -> Arc<dyn ConnectorTransport> {
        Arc::clone(&self.transport)
    }

    /// The way out to the SIEMs security events are sent to.
    pub(crate) fn destinations(&self) -> &dyn DestinationTransport {
        self.destinations.as_ref()
    }

    fn connector(&self, provider: Provider) -> Arc<dyn SecurityEventConnector> {
        connector(provider, Arc::clone(&self.transport))
    }

    /// Reading watchlists from their addresses (Read Now), over the same stores and the same way
    /// out.
    pub(crate) fn watchlist_reads(
        &self,
    ) -> crate::security_watchlists::url_read::WatchlistUrlReads {
        crate::security_watchlists::url_read::WatchlistUrlReads::new(self.deps.clone())
            .with_transport(Arc::clone(&self.transport))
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
