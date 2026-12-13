//! Telemetry sent by other tools' agents (`ou_ingest::compatible`): Node's
//! Prometheus remote write, Loki, Splunk HEC, Datadog and Sentry routes, at
//! `/telemetry` and the root. Their keys are the ingestion keys, devices
//! and stream keys people create in OneUptime, read from Node's tables with
//! Node's caches, whose changes every replica hears through Valkey; what
//! they send is inserted into ClickHouse as it comes, as Node inserts it.
//!
//! With billing on, they wait for a pay-as-you-go check that reads each
//! project's plan, as Node's `canUsePayAsYouGo` does (#14125): ou-telemetry's
//! `BillingDisabled` admits every project.

use std::sync::Arc;

use axum::Router;
use ou_cache::{CacheBackend, PubSubBackend};
use ou_ingest::auth::{PgJobEnqueuer, TelemetryState};
use ou_ingest::compatible;
use ou_ingest::pg_key_store::PgTelemetryKeyStore;
use ou_security::{
    CacheRateLimitStore, ClientIpResolver, ClusterKeyAuthorization, WrongClusterKeyLimit,
};
use ou_telemetry::{
    BillingDisabled, CacheClock, KeySecrets, PgIngestionKeys, ProjectAdmission, SystemClock,
};

use crate::features::Context;
use crate::probes::ClickHouseInserts;

/// What the compatible routes lack where they are not mounted.
pub const COMPATIBLE_LACKS: &str = "a Valkey (VALKEY_HOST), where every replica hears that a key changed; and with billing on (BILLING_ENABLED), a pay-as-you-go check that reads each project's plan, as Node's canUsePayAsYouGo does (#14125): ou_telemetry's BillingDisabled admits every project";

/// The compatible routes on `context`'s stores: PostgreSQL's keys, cached
/// as Node caches them, and ClickHouse. `Err` names what they lack: a
/// Valkey, or, with billing on, a check of each project's plan.
pub fn compatible_router(context: &Context<'_>) -> Result<Router, &'static str> {
    let (Some(valkey), false) = (
        context.datastores.cache.clone(),
        crate::billing_enabled(context.env),
    ) else {
        return Err(COMPATIBLE_LACKS);
    };
    let (env, pool) = (context.env, context.datastores.postgres.clone());
    let cache: Option<Arc<dyn CacheBackend>> = Some(valkey.clone());
    let pubsub: Option<Arc<dyn PubSubBackend>> = Some(valkey.clone());
    let clock: Arc<dyn CacheClock> = Arc::new(SystemClock);
    let config = context.database.config();
    let admission = ProjectAdmission::new(pool.clone(), Arc::new(BillingDisabled), clock.clone());
    let keys = Arc::new(PgIngestionKeys::new(
        pool.clone(),
        KeySecrets::new(config.encryption_secret, config.previous_encryption_secret),
        cache.clone(),
        pubsub.clone(),
        Arc::new(admission),
        clock,
    ));
    let cluster_key = ClusterKeyAuthorization::new(
        env.get_non_empty("ONEUPTIME_SECRET"),
        context.signing_key.active_key(),
        Arc::new(WrongClusterKeyLimit::new(Arc::new(
            CacheRateLimitStore::new(valkey),
        ))),
        ClientIpResolver::from_env(env),
    );
    let key_store = PgTelemetryKeyStore::new(keys, cache, pubsub, Arc::new(cluster_key));
    // The compatible routes read the keys, the inserts and the shedding,
    // which Node keeps per process too; nothing else of the state.
    let (unread, ..) = TelemetryState::in_memory();
    let state = TelemetryState {
        key_store: Arc::new(key_store),
        ingest_buffer: Arc::new(ClickHouseInserts::new(
            context.datastores.clickhouse.clone(),
        )),
        job_enqueuer: Arc::new(PgJobEnqueuer::new(pool)),
        ..unread
    };
    Ok(compatible::router(state))
}
