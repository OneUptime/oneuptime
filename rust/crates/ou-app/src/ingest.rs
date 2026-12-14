//! Telemetry and monitor ingestion routes (`ou_ingest`):
//! - Compatible observability protocols (`ou_ingest::compatible`): Prometheus
//!   remote write, Loki, Splunk HEC, Datadog and Sentry under `/telemetry` and
//!   the root, backed by Node's PostgreSQL ingestion keys, Valkey invalidation,
//!   and ClickHouse.
//! - Session Replay (`ou_ingest::session_replay`): `/session-replay/*` and
//!   `/telemetry/session-replay/*` backed by PostgreSQL `RumApplication`
//!   policies, Valkey byte counters & kill switches, `ou-blob` large chunk
//!   offload, ClickHouse metadata inserts, and the image's `BrowserRecorder`
//!   bundle.
//! - Monitor Ingest (`ou_ingest::monitor_ingest`): `ServerMonitorIngest` and
//!   `IncomingRequestIngest` backed by PostgreSQL `Monitor` rows, optional
//!   Valkey edge cache & wrong-secret rate limiting, and `PgJobEnqueuer`.
//!
//! With billing on, compatible and session replay routes wait for a
//! pay-as-you-go check that reads each project's plan, as Node's
//! `canUsePayAsYouGo` does (#14125): `ou-telemetry`'s `BillingDisabled`
//! admits every project.

use std::sync::Arc;

use axum::Router;
use ou_cache::{CacheBackend, PubSubBackend, ValkeyCacheBackend};
use ou_ingest::auth::{PgJobEnqueuer, TelemetryState};
use ou_ingest::compatible;
use ou_ingest::monitor_ingest::{self, MonitorIngestState};
use ou_ingest::pg_key_store::PgTelemetryKeyStore;
use ou_ingest::replay_artifacts::RecorderArtifacts;
use ou_ingest::replay_liveness::{ApplicationLiveness, RumApplicationLiveness};
use ou_ingest::replay_policy::{PgSessionReplayPolicySource, SessionReplayGate};
use ou_ingest::replay_valkey::{ReplayValkey, ValkeyReplay};
use ou_ingest::session_replay::{
    self, SessionReplayChunkStorage, SessionReplaySettings, SessionReplayState,
};
use ou_monitor::monitor_keys::KeySecrets as MonitorKeySecrets;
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

/// What the session replay routes lack where they are not mounted.
pub const SESSION_REPLAY_LACKS: &str = "a Valkey (VALKEY_HOST), where every replica shares session replay byte counters, kill switches and key changes; and with billing on (BILLING_ENABLED), a pay-as-you-go check that reads each project's plan, as Node's canUsePayAsYouGo does (#14125): ou_telemetry's BillingDisabled admits every project";

/// Shared PostgreSQL + Valkey telemetry key store used by both compatible and
/// session replay ingest surfaces.
fn telemetry_key_store(
    context: &Context<'_>,
    valkey: Arc<ValkeyCacheBackend>,
) -> Arc<PgTelemetryKeyStore> {
    let (env, pool) = (context.env, context.datastores.postgres.clone());
    let cache: Option<Arc<dyn CacheBackend>> = Some(valkey.clone());
    let pubsub: Option<Arc<dyn PubSubBackend>> = Some(valkey.clone());
    let clock: Arc<dyn CacheClock> = Arc::new(SystemClock);
    let config = context.database.config();
    let admission = ProjectAdmission::new(pool.clone(), Arc::new(BillingDisabled), clock.clone());
    let keys = Arc::new(PgIngestionKeys::new(
        pool,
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
    Arc::new(PgTelemetryKeyStore::new(
        keys,
        cache,
        pubsub,
        Arc::new(cluster_key),
    ))
}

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
    let key_store = telemetry_key_store(context, valkey);
    // The compatible routes read the keys, the inserts and the shedding,
    // which Node keeps per process too; nothing else of the state.
    let (unread, ..) = TelemetryState::in_memory();
    let state = TelemetryState {
        key_store,
        ingest_buffer: Arc::new(ClickHouseInserts::new(
            context.datastores.clickhouse.clone(),
        )),
        job_enqueuer: Arc::new(PgJobEnqueuer::new(context.datastores.postgres.clone())),
        ..unread
    };
    Ok(compatible::router(state))
}

/// The session replay routes on `context`'s stores: PostgreSQL `RumApplication`
/// policies and liveness, Valkey byte counters and kill switches, `ou-blob`
/// chunk offload, ClickHouse metadata inserts, and the image's `BrowserRecorder`
/// artifacts. `Err` names what they lack: Valkey, or, with billing on, a
/// pay-as-you-go plan check.
pub fn session_replay_router(context: &Context<'_>) -> Result<Router, &'static str> {
    let (Some(valkey), false) = (
        context.datastores.cache.clone(),
        crate::billing_enabled(context.env),
    ) else {
        return Err(SESSION_REPLAY_LACKS);
    };
    let pool = context.datastores.postgres.clone();
    let key_store = telemetry_key_store(context, Arc::clone(&valkey));
    let chunk_storage = SessionReplayChunkStorage::new(
        context.datastores.blob.clone(),
        Arc::new(ClickHouseInserts::new(
            context.datastores.clickhouse.clone(),
        )),
        false,
    );
    let replay_valkey: Arc<dyn ReplayValkey> = Arc::new(ValkeyReplay::new(valkey.client().clone()));
    let clock: Arc<dyn CacheClock> = Arc::new(SystemClock);
    let gate = SessionReplayGate::new(
        Arc::new(PgSessionReplayPolicySource::new(pool.clone())),
        Some(Arc::clone(&replay_valkey)),
        Arc::clone(&clock),
    );
    let liveness: Arc<dyn ApplicationLiveness> = Arc::new(RumApplicationLiveness::new(
        pool,
        Some(Arc::clone(&replay_valkey)),
        clock,
    ));
    let artifacts = RecorderArtifacts::new(
        context
            .files
            .app()
            .join("FeatureSet")
            .join("BrowserRecorder")
            .join("public"),
    );
    let mut warnings = Vec::new();
    let settings = SessionReplaySettings::from_env(
        context.env,
        &context.database.config().encryption_secret,
        &mut warnings,
    );
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    let state = SessionReplayState::new(
        key_store,
        chunk_storage,
        gate,
        liveness,
        Some(replay_valkey),
        artifacts,
        settings,
    );
    Ok(session_replay::router(state))
}

/// The `ServerMonitorIngest` and `IncomingRequestIngest` routes backed by
/// PostgreSQL `Monitor` rows, optional Valkey edge cache & wrong-secret rate
/// limiting, and `PgJobEnqueuer`.
pub fn monitor_ingest_router(context: &Context<'_>) -> Router {
    let db_config = context.database.config();
    let key_secrets = MonitorKeySecrets::new(
        db_config.encryption_secret,
        db_config.previous_encryption_secret,
    );
    let state = MonitorIngestState::on_postgres(
        context.datastores.postgres.clone(),
        key_secrets,
        context.datastores.cache.clone(),
        context.signing_key.active_key(),
        ClientIpResolver::from_env(context.env),
    );
    monitor_ingest::router(state)
}
