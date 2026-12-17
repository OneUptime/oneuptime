//! Recording, while a process takes in data, that OneUptime is receiving
//! (Node's `InstanceReceivingHeartbeat`, #2825): the time no process recorded
//! is time OneUptime itself was down, and no monitor, probe, Runner or host is
//! marked down for it.

use std::sync::Arc;
use std::time::Duration;

use ou_cache::ValkeyCacheBackend;
use ou_config::{AppConfig, EnvSource, FeatureSet};
use ou_db_ch::ClickHouseClient;
use ou_monitor::receiving_heartbeat::keep_receiving_record;
use ou_runtime::StartupGate;

use crate::datastores::Datastores;

/// How long a datastore has to answer before this process counts it as out of reach.
const REACH_TIMEOUT: Duration = Duration::from_secs(5);

/// Whether what agents, collectors, probes and heartbeat senders send reaches
/// this process: not where no ingress is in front of it
/// (`RECEIVES_INGRESS_TRAFFIC=false`, the chart's workers), nor where its role
/// takes in no telemetry.
pub fn takes_in_data(config: &AppConfig, env: &EnvSource) -> bool {
    let mut warnings = Vec::new();
    let receives_ingress = env.parse_switch("RECEIVES_INGRESS_TRAFFIC", true, false, &mut warnings);
    if !receives_ingress {
        tracing::info!(
            "RECEIVES_INGRESS_TRAFFIC=false: this process does not record that OneUptime is receiving data."
        );
    }
    receives_ingress && config.enabled_features.contains(&FeatureSet::Telemetry)
}

/// Records from now on, once this process's routes are mounted, that
/// OneUptime is receiving, while it can take in and store data, until it
/// begins to shut down. A process that takes in none never vouches.
pub fn start(config: &AppConfig, env: &EnvSource, datastores: &Datastores, gate: &StartupGate) {
    if !takes_in_data(config, env) {
        return;
    }
    let gate = gate.clone();
    let clickhouse = datastores.clickhouse.clone();
    let valkey = datastores.cache.clone();
    tokio::spawn(keep_receiving_record(
        datastores.postgres.clone(),
        move || can_store(clickhouse.clone(), valkey.clone()),
        async move { gate.wait_for_shutdown().await },
    ));
}

/// Whether this process can store what it is sent now (`canReceive`):
/// ClickHouse answers, which keeps telemetry, and Valkey where the server has
/// one. PostgreSQL is proven by the record itself.
async fn can_store(clickhouse: ClickHouseClient, valkey: Option<Arc<ValkeyCacheBackend>>) -> bool {
    let (has_clickhouse, has_valkey) = tokio::join!(
        async {
            tokio::time::timeout(REACH_TIMEOUT, clickhouse.ping())
                .await
                .is_ok_and(|answer| answer.is_ok())
        },
        async {
            match valkey {
                Some(valkey) => tokio::time::timeout(REACH_TIMEOUT, valkey.server_info())
                    .await
                    .is_ok_and(|answer| answer.is_ok()),
                None => true,
            }
        },
    );
    has_clickhouse && has_valkey
}
