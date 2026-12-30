//! The live updates (`ou_realtime`, #14123): Node's socket.io server at
//! `/realtime/socket`, which `Realtime.init` starts whatever the role. The
//! dashboard's pages hear the model events the database layer publishes on
//! the same bus ([`crate::database::AppDatabase::realtime_bus`]), and edit
//! the postmortems' shared documents, kept in Node's tables. Every replica
//! hears every other through Valkey, and Enterprise session lengths (when
//! provided by the Enterprise module) bound socket lifetimes and evict sockets
//! on `AccessChange::SessionLengthsChanged`.

use std::collections::HashSet;
use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use ou_admin::realtime_connections::RealtimeConnectionCounts;
use ou_ai::TelemetryReadScopes;
use ou_analytics_api::read_scope::{PgResourceScopeStore, ReadScopes};
use ou_auth::crypto_tokens::TokenSigningKey;
use ou_auth::pg_store::PgIdentityStore;
use ou_auth::session_length::{
    SessionLengthRule as AuthSessionLengthRule, SessionLengthSource as AuthSessionLengthSource,
    SessionLengths as AuthSessionLengths,
};
use ou_base_api::PgAuthResolver;
use ou_cache::{CacheBackend, CacheError};
use ou_db_pg::InteractionProps;
use ou_realtime::{
    AnalyticsReadScope, AnalyticsRealtimeAccess, AuthProviderError, PgPostmortemDocumentStore,
    PgRealtimeAuthProvider, RealtimeAuthSources, RealtimeBus, RealtimeServerBuilder,
    SessionLengthRule, SessionLengths, SessionLengthsSource,
};
use ou_workers::executors::incidents::WorkerPostmortemFeedNotifier;

use crate::features::Composition;
use crate::identity;
use crate::workers;

/// Adapts `ou-auth`'s [`AuthSessionLengthSource`] (in minutes, from the
/// Enterprise module) into `ou-realtime`'s [`SessionLengthsSource`] (in
/// milliseconds), forwarding cache invalidations on
/// `AccessChange::SessionLengthsChanged`.
#[derive(Debug, Clone)]
pub struct AuthSessionLengthsAdapter(pub Arc<dyn AuthSessionLengthSource>);

fn minutes_to_ms(minutes: Option<i64>) -> Option<u64> {
    minutes
        .and_then(|m| u64::try_from(m).ok())
        .map(|m| m.saturating_mul(60_000))
}

fn to_realtime_rule(rule: AuthSessionLengthRule) -> SessionLengthRule {
    SessionLengthRule {
        length_ms: minutes_to_ms(rule.length_in_minutes),
        idle_timeout_ms: minutes_to_ms(rule.idle_timeout_in_minutes),
    }
}

/// Sanitizes `ou-auth` session lengths and converts minute limits to milliseconds
/// for `ou-realtime`, returning `None` when no valid limit is active.
pub fn to_realtime_session_lengths(lengths: AuthSessionLengths) -> Option<SessionLengths> {
    let sanitized = lengths.limits()?;
    Some(SessionLengths {
        standard: to_realtime_rule(sanitized.standard),
        sso: to_realtime_rule(sanitized.sso),
    })
}

#[async_trait]
impl SessionLengthsSource for AuthSessionLengthsAdapter {
    async fn session_lengths(&self) -> Result<Option<SessionLengths>, AuthProviderError> {
        let lengths = self
            .0
            .user_session_lengths()
            .await
            .map_err(|err| AuthProviderError(err.to_string()))?;
        Ok(lengths.and_then(to_realtime_session_lengths))
    }

    fn forget_session_lengths(&self) {
        self.0.forget_user_session_lengths();
    }
}

/// Adapts `ou-analytics-api`'s [`ReadScopes`] into `ou-realtime`'s [`AnalyticsRealtimeAccess`]
/// so ClickHouse model events (`ExceptionItemV3`) are authorized against the reader's exact
/// service/label/owner scope without querying ClickHouse (#14120).
#[derive(Debug)]
pub struct AnalyticsRealtimeAccessAdapter(ReadScopes);

impl AnalyticsRealtimeAccessAdapter {
    /// Builds an adapter reading resource ownership and labels from `pool`.
    pub fn on_postgres(pool: sqlx::PgPool) -> Self {
        Self(ReadScopes::new(Arc::new(PgResourceScopeStore::new(pool))))
    }

    /// Enables or disables billing plan and unpaid-subscription enforcement (`BILLING_ENABLED`).
    pub fn with_billing_enabled(self, enabled: bool) -> Self {
        Self(self.0.with_billing_enabled(enabled))
    }
}

#[async_trait]
impl AnalyticsRealtimeAccess for AnalyticsRealtimeAccessAdapter {
    async fn read_scope(
        &self,
        props: &InteractionProps,
        table_name: &str,
    ) -> Result<AnalyticsReadScope, AuthProviderError> {
        let scope = TelemetryReadScopes::read_scope(&self.0, props, table_name)
            .await
            .map_err(AuthProviderError)?;
        Ok(AnalyticsReadScope {
            readable_ids: scope
                .readable_ids
                .map(|ids| ids.into_iter().collect::<HashSet<String>>()),
            blocked_ids: scope.blocked_ids.into_iter().collect::<HashSet<String>>(),
        })
    }
}

/// The documents the postmortems of `composition`'s server are written in together. What their
/// editors write goes back to the incident through the records' service, as any other change of an
/// incident does: its workflows run, and the pages that show it are told. Once they are done, the
/// incident's channels hear who wrote it, and whoever was mentioned is owed the news.
pub fn postmortem_store(composition: &Composition) -> PgPostmortemDocumentStore {
    let deps = workers::executor_deps(composition, false);
    PgPostmortemDocumentStore::new(composition.datastores.postgres.clone())
        .with_dashboard_url(format!("{}/dashboard", deps.public_base_url()))
        .with_pg_service(composition.database.service())
        .with_feed_notifier(Arc::new(WorkerPostmortemFeedNotifier::new(deps)))
}

/// The socket's routes for `composition`'s server, on `bus`, with no Enterprise
/// session length limits.
#[cfg(any(test, feature = "testkit"))]
pub async fn router(
    composition: &Composition,
    signing_key: &TokenSigningKey,
    auth: &Arc<PgAuthResolver>,
    bus: RealtimeBus,
) -> Result<Router, String> {
    router_with_session_lengths(composition, signing_key, auth, bus, None).await
}

/// The socket's routes for `composition`'s server, on `bus`: who a socket
/// is, as the API tells callers apart (its sessions, `auth`, the shared
/// database layer, and Enterprise `session_lengths` when present), and the
/// postmortems' documents in PostgreSQL. The server listens to the bus before
/// the routes are handed back.
pub async fn router_with_session_lengths(
    composition: &Composition,
    signing_key: &TokenSigningKey,
    auth: &Arc<PgAuthResolver>,
    bus: RealtimeBus,
    session_lengths: Option<Arc<dyn AuthSessionLengthSource>>,
) -> Result<Router, String> {
    let pool = composition.datastores.postgres.clone();
    let identity = identity::auth_config(&composition.config, &composition.env, signing_key);
    let mut provider = PgRealtimeAuthProvider::new(RealtimeAuthSources {
        signing_key: signing_key.clone(),
        identities: Arc::new(PgIdentityStore::new(pool.clone(), &identity)),
        resolver: auth.clone(),
        service: composition.database.service(),
    })
    .with_analytics_access(Arc::new(
        AnalyticsRealtimeAccessAdapter::on_postgres(pool)
            .with_billing_enabled(crate::billing_enabled(&composition.env)),
    ));
    if let Some(lengths) = session_lengths {
        provider = provider.with_session_lengths(Arc::new(AuthSessionLengthsAdapter(lengths)));
    }
    let mut builder = RealtimeServerBuilder::new(
        Arc::new(provider),
        Arc::new(postmortem_store(composition)),
        bus,
    );
    // The connections it refuses and takes, where OneUptime Health reads them (#12776).
    let counts = RealtimeConnectionCounts::new(composition.datastores.app_cache());
    let counts = Arc::new(counts);
    counts.register();
    builder = builder.connection_counts(counts);
    // The sessions it holds, so that a page's long-polling request finds its session whichever
    // server the load balancer hands it to. Without a Valkey there is one server, and it knows its
    // own sessions.
    if let Some(valkey) = &composition.datastores.cache {
        builder = builder.session_cache(Arc::clone(valkey) as Arc<dyn CacheBackend>);
    }
    let server = builder.start().await.map_err(unheard)?;
    Ok(server.router())
}

/// Why a server whose socket cannot hear the other servers does not start
/// its routes: the boot step is tried again.
fn unheard(error: CacheError) -> String {
    format!("the live updates other servers send cannot be heard: {error}")
}
