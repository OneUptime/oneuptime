//! The probes' API (Node's `Telemetry/API/ProbeIngest`), at `/probe-ingest`,
//! `/ingestor` and the root: probes register, stay alive and take their
//! monitors and monitor tests from Node's tables, through ou-monitor's
//! `PgProbeStore` on the app's shared `PgService`. What they send back is
//! queued on the PostgreSQL job queue (`ou_jobs`); network flows and syslog
//! lines go straight into ClickHouse, one insert a request, as Node inserts
//! them.

use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use ou_config::EnvSource;
use ou_db_ch::{ClickHouseClient, ClickHouseError, IngestBuffer, WalRecord};
use ou_ingest::auth::PgJobEnqueuer;
use ou_ingest::probe_heartbeat::ProbeHeartbeatStores;
use ou_ingest::probe_ingest::{self, ProbeIngestState};
use ou_ingest::probe_scheduling::ProbeSchedulingLimiter;
use ou_ingest::probe_work::{self, PgProbeWorkStore};
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::probe_extras::ProbeSchedulingMetrics;
use ou_monitor::probe_store::PgProbeStore;
use ou_realtime::RealtimeModelEventEmitter;
use ou_security::{CacheRateLimitStore, ClientIpResolver, WrongComponentKeyLimit};
use ou_telemetry::auth::TelemetryIngestionSwitch;
use ou_telemetry::PgValkeyBudgetGate;
use ou_telemetry::ProductionOtlpRuntime;

use crate::data_observability_desk::{watched_table_billing, DataObservabilityDesk};
use crate::database::AppDatabase;
use crate::datastores::Datastores;

/// Writes each batch into ClickHouse as it comes, as Node's services insert
/// rows: nothing is held between requests, so nothing is lost on a restart
/// or differs between replicas.
#[derive(Debug, Clone)]
pub struct ClickHouseInserts {
    client: ClickHouseClient,
    realtime: Option<Arc<RealtimeModelEventEmitter>>,
}

impl ClickHouseInserts {
    /// Inserts through `client`.
    pub fn new(client: ClickHouseClient) -> Self {
        Self {
            client,
            realtime: None,
        }
    }

    /// Announces newly inserted rows of realtime-enabled analytics tables (`ExceptionItemV3`)
    /// on `emitter` after ClickHouse acknowledges each batch (#14120).
    #[must_use]
    pub fn with_realtime(mut self, emitter: Option<Arc<RealtimeModelEventEmitter>>) -> Self {
        self.realtime = emitter;
        self
    }

    fn announce(&self, table: &str, rows: &[u8]) {
        if let Some(emitter) = &self.realtime {
            emitter.emit_analytics_creates_from_ndjson(table, rows);
        }
    }
}

#[async_trait]
impl IngestBuffer for ClickHouseInserts {
    async fn append(&self, record: &WalRecord) -> Result<(), ClickHouseError> {
        let (table, rows) = (&record.table, &record.payload);
        self.client.insert_received_telemetry(table, rows).await?;
        self.announce(table, rows);
        Ok(())
    }

    async fn append_own(&self, record: &WalRecord) -> Result<(), ClickHouseError> {
        let (table, rows) = (&record.table, &record.payload);
        self.client.insert_json_each_row_bytes(table, rows).await?;
        self.announce(table, rows);
        Ok(())
    }

    async fn append_history(&self, record: &WalRecord) -> Result<(), ClickHouseError> {
        let (table, rows) = (&record.table, &record.payload);
        self.client.insert_received_history(table, rows).await?;
        self.announce(table, rows);
        Ok(())
    }

    /// Nothing waits: each batch is inserted as it is appended.
    async fn read_pending(&self) -> Result<Vec<WalRecord>, ClickHouseError> {
        Ok(Vec::new())
    }

    fn buffered_bytes(&self) -> u64 {
        0
    }
}

/// The probes' routes on `datastores`, through `database`'s shared service,
/// set up from `env` as Node's are: `REGISTER_PROBE_KEY` for global probes,
/// `INBOUND_EMAIL_DOMAIN` and `INBOUND_EMAIL_WEBHOOK_SECRET` for the inbound
/// email webhook, and `TRUSTED_PROXY_HOPS` for whom a wrong key is counted. The different
/// wrong probe and registration keys each client sends are counted in Valkey, which every
/// server shares, digested under a key derived from `signing_key` (`WrongComponentKeyLimit`).
/// The syslog a probe forwards is filed and read by the telemetry ingest of `otlp`, as every
/// other log is; without it, it is refused as not stored.
pub fn router(
    env: &EnvSource,
    datastores: &Datastores,
    database: &AppDatabase,
    signing_key: &str,
    otlp: Option<&Arc<ProductionOtlpRuntime>>,
) -> Router {
    let config = database.config();
    let (secret, previous) = (config.encryption_secret, config.previous_encryption_secret);
    let postgres = datastores.postgres.clone();
    let cache = datastores.cache_backend();
    let key_secrets = KeySecrets::new(secret.clone(), previous.clone());
    let store = PgProbeStore::new(postgres.clone(), database.service(), secret, previous)
        .with_cache(datastores.server_cache())
        .with_server_version(&env.app_version());
    let pending_hints = store.pending_work_hints().cloned();
    let heartbeat_stores = ProbeHeartbeatStores::production(
        postgres.clone(),
        key_secrets.clone(),
        cache,
        pending_hints,
    );
    let work_store = PgProbeWorkStore::new(postgres.clone(), key_secrets)
        .with_billing_enabled(crate::billing_enabled(env));
    // The databases a custom probe collects for Data Observability (#17693).
    let data_observability = DataObservabilityDesk::new(
        postgres.clone(),
        database.service(),
        datastores.cache_backend(),
        datastores.clickhouse.clone(),
        datastores.cache.clone(),
        watched_table_billing(env, database),
    );
    // The same counters the telemetry ingest's gate keeps.
    let budget_gate = PgValkeyBudgetGate::new(postgres.clone(), datastores.cache_backend());
    // Each App replica writes its probe scheduling view under its own name, its host and
    // process as Node's (`${os.hostname()}:${process.pid}`), so no two replicas share one.
    let replica_name = format!(
        "{}:{}",
        env.get_non_empty("HOSTNAME")
            .unwrap_or_else(|| "oneuptime-app".to_string()),
        std::process::id()
    );
    // The probes' requests run in lanes sized from the pool they hold connections of, unless
    // PROBE_SCHEDULING_MAX_CONCURRENT_* set them (`ConnectionShares.ts`, #14723). What is
    // wrong with those settings was said once, as the pool was made.
    let shares = datastores.connection_shares(env);
    let mut state = ProbeIngestState::new(
        Arc::new(PgJobEnqueuer::new(postgres)),
        Arc::new(ClickHouseInserts::new(datastores.clickhouse.clone())),
    )
    .with_probe_store(store)
    .with_heartbeat_stores(heartbeat_stores)
    .with_work_store(work_store)
    .with_data_observability(Arc::new(data_observability))
    .with_clickhouse(datastores.clickhouse.clone())
    .with_budget_gate(Arc::new(budget_gate))
    .with_ingestion_switch(Arc::new(TelemetryIngestionSwitch::new(
        crate::ingest::telemetry_ingestion_disabled(env),
    )))
    .with_billing_enabled(crate::billing_enabled(env))
    .with_scheduling_metrics(
        ProbeSchedulingMetrics::new(replica_name).with_publisher(datastores.cache_backend()),
    )
    .with_scheduling_limiter(ProbeSchedulingLimiter::of_shares(&shares))
    .with_pending_count_cache(datastores.cache_backend())
    .with_device_poll_counts(datastores.server_cache())
    .with_wrong_component_keys(Arc::new(WrongComponentKeyLimit::new(
        Arc::new(CacheRateLimitStore::new(datastores.app_cache())),
        signing_key,
    )));
    // The syslog a probe forwards is filed under its devices' services and read by their
    // projects' rules, by the telemetry ingest every other log goes through.
    if let Some(runtime) = otlp {
        state = state.with_otlp_service(Arc::clone(&runtime.service));
    }
    // The most network devices one fetch hands a probe (#14400) and when slow probe
    // requests are logged (#14693).
    let mut warnings = Vec::new();
    let fetch_limit = probe_work::network_device_poll_fetch_limit(env, &mut warnings);
    let slow_threshold = probe_ingest::slow_probe_request_threshold(env, &mut warnings);
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    state = state
        .with_network_device_poll_fetch_limit(fetch_limit)
        .with_slow_request_threshold(slow_threshold);
    state.client_ip = ClientIpResolver::from_env(env);
    state.set_register_probe_key(env.get_non_empty("REGISTER_PROBE_KEY"));
    let domain = env.get_non_empty("INBOUND_EMAIL_DOMAIN");
    // A secret from the guide proves nothing: every delivery is refused until
    // one of the installation's own is set, as OneUptime Health says.
    state.set_inbound_email(
        domain,
        ou_config::setup::usable_inbound_email_webhook_secret(
            env.get("INBOUND_EMAIL_WEBHOOK_SECRET"),
        ),
    );
    probe_ingest::router(state)
}
