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
//! - [`aws_sign_in`]: whom a connection to AWS signs in as, and when that may be this server.
//! - [`routes`]: the routes the Dashboard asks these through.
//!
//! The products themselves are `ou_security_connectors`.

pub mod aws_sign_in;
pub mod blocking_control;
mod cases;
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

pub use routes::{
    get_aws_role_setup, post_blocking, post_crowdsec_lift_ban, post_field_choices, post_run,
    post_test,
};

use crate::security_detection::default_ssrf_policy;
use crate::security_event_forward::send::{DestinationTransport, LiveDestinationTransport};
use aws_sign_in::AwsSignIns;
use ou_cache::redis_semaphore::Semaphore;
use ou_config::should_block_private_addresses;
use ou_http_kit::outbound_user_agent;
use ou_security_connectors::alert_closing::SOURCE_ALERTS_PER_CLOSE_LIMIT;
use ou_security_connectors::aws_security_hub::AwsSecurityHubConnector;
use ou_security_connectors::transport::GuardedTransport;
use ou_security_connectors::{connector, ConnectorTransport, Provider, SecurityEventConnector};
use ou_workers::ExecutorDeps;
use std::fmt;
use std::sync::Arc;
use uuid::Uuid;

/// The ClickHouse cluster of an installation that names none.
const DEFAULT_CLUSTER: &str = "oneuptime";

/// What reading connected products takes: the server's stores, and the way out to the products.
#[derive(Clone)]
pub struct SecurityConnections {
    pub(crate) deps: ExecutorDeps,
    transport: Arc<dyn ConnectorTransport>,
    /// The way in to AWS, for connections that sign in to a role or as this server.
    aws: AwsSignIns,
    /// The way out to the SIEMs security events are sent to, which a destination's test takes.
    destinations: Arc<dyn DestinationTransport>,
    /// How many of a closed case's alerts one job closes in their product.
    alerts_per_close: usize,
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
        let block_private =
            should_block_private_addresses(&deps.env, deps.billing_enabled, &mut warnings);
        let user_agent = outbound_user_agent(&deps.env.app_version());
        let destinations = Arc::new(LiveDestinationTransport {
            policy: default_ssrf_policy(&deps),
        });
        Self {
            aws: AwsSignIns::new(&deps),
            deps,
            transport: Arc::new(GuardedTransport::new(block_private, user_agent)),
            destinations,
            alerts_per_close: SOURCE_ALERTS_PER_CLOSE_LIMIT,
        }
    }

    /// The same, asking products through `transport`: a test's fake ones.
    #[must_use]
    pub fn with_transport(mut self, transport: Arc<dyn ConnectorTransport>) -> Self {
        self.transport = transport;
        self
    }

    /// The same, signing in to AWS through `clouds`: a test's fake one.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_clouds(mut self, clouds: ou_domain_core::cloud_savings::clouds::Clouds) -> Self {
        self.aws = self.aws.with_clouds(clouds);
        self
    }

    /// The same, sending to SIEMs through `transport`: a test's fake ones.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_destination_transport(mut self, transport: Arc<dyn DestinationTransport>) -> Self {
        self.destinations = transport;
        self
    }

    /// The same, closing `alerts` of a case with one job: a test's few.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_alerts_per_close(mut self, alerts: usize) -> Self {
        self.alerts_per_close = alerts.max(1);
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

    /// What reads `provider` for a connection of the project, or for settings that are not saved
    /// yet, signed in as that connection may.
    fn connector_of(
        &self,
        provider: Provider,
        project_id: Uuid,
        connection_id: Option<Uuid>,
        is_test: bool,
    ) -> Arc<dyn SecurityEventConnector> {
        match provider {
            Provider::AwsSecurityHub => Arc::new(
                AwsSecurityHubConnector::new(Arc::clone(&self.transport))
                    .signing_in_with(self.aws.of(project_id, connection_id, is_test)),
            ),
            provider => self.connector(provider),
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;
    use ou_config::EnvSource;
    use ou_db_pg::{InMemoryPgExecutor, PgService, PgServiceConfig};
    use sqlx::postgres::PgPoolOptions;

    #[tokio::test]
    async fn security_connections_blocks_private_addresses_when_billing_enabled_even_if_env_false(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let pool = PgPoolOptions::new().connect_lazy("postgres://127.0.0.1:1/unused")?;
        let service = Arc::new(PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        ));
        let cloud_env = Arc::new(EnvSource::from_pairs([
            ("BILLING_ENABLED", "true"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]));
        let cloud = SecurityConnections::new(
            ExecutorDeps::new(
                pool.clone(),
                Arc::clone(&service),
                Arc::new(LocalCacheBackend::new(64)),
            )
            .with_env(cloud_env)
            .with_billing_enabled(true),
        );
        for url in ["http://10.0.0.1/", "http://192.168.1.10/"] {
            assert!(
                cloud.transport().assert_url_allowed(url).await.is_err(),
                "cloud SecurityConnections must block {url} even when DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES=false"
            );
        }

        let self_hosted_env = Arc::new(EnvSource::from_pairs([
            ("BILLING_ENABLED", "false"),
            ("DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES", "false"),
        ]));
        let self_hosted = SecurityConnections::new(
            ExecutorDeps::new(pool, service, Arc::new(LocalCacheBackend::new(64)))
                .with_env(self_hosted_env)
                .with_billing_enabled(false),
        );
        for url in ["http://10.0.0.1/", "http://192.168.1.10/"] {
            assert!(
                self_hosted
                    .transport()
                    .assert_url_allowed(url)
                    .await
                    .is_ok(),
                "self-hosted SecurityConnections must allow {url} when both flags are false"
            );
        }
        Ok(())
    }
}
