//! OneUptime Native Telemetry & Monitoring Ingest Protocols (`ou-ingest`):
//! - **Phase 3.3 (#13717)**: Secondary Telemetry Protocols (`secondary`), Compatible
//!   Observability Protocols (`compatible`), pure-Rust MQTT v3.1.1 broker (TCP + WS),
//!   posted Syslog lines (RFC 3164/5424), Cloud Streams (AWS Firehose, GCP Pub/Sub,
//!   Vercel Log Drain), Pyroscope, and Specialized Feeds.
//! - **Phase 3.4 (#13718)**: Session Replay Ingest & `ou-blob` Large Chunk Offload
//!   (`session_replay`), Source Map Upload & Pure-Rust VLQ JS Stack-Trace Symbolication
//!   (`source_maps`).
//! - **Phase 3.5 (#13719)**: `ProbeAuthorization` & All 19 `ProbeIngest/*` Route Groups
//!   (`probe_ingest`), `ServerMonitorIngest` & `IncomingRequestIngest` (`monitor_ingest`).

// The future of a delivery holds everything that follows a new resource, deeper than rustc looks
// unasked.
#![recursion_limit = "256"]

pub mod android_log_sessions;
pub mod auth;
pub mod aws_firehose_metrics;
mod cloud_logging;
mod cloudwatch_logs;
pub mod compatible;
pub mod compatible_decoders;
pub mod dataset_matching;
pub mod dbt;
pub mod dsym;
pub mod dsym_hooks;
pub mod dsym_macho;
pub mod dsym_zip;
pub mod host_collector;
pub mod kubernetes_cost;
pub mod monitor_ingest;
pub mod msgpack;
#[cfg(test)]
mod node_fixtures;
pub mod otlp_bridge;
mod otlp_fields;
pub mod pg_key_store;
pub mod probe_heartbeat;
pub mod probe_ingest;
pub mod probe_scheduling;
pub mod probe_syslog_budgets;
pub mod probe_work;
pub mod product_analytics;
pub mod pushed_alerts;
pub mod replay_artifacts;
pub mod replay_liveness;
pub mod replay_policy;
mod replay_string_map;
pub mod replay_valkey;
pub mod rum_metrics;
pub mod secondary;
pub mod secondary_decoders;
pub mod secondary_stores;
pub mod session_replay;
pub mod session_replay_scrub;
pub mod source_maps;
pub mod telemetry_writer;
pub mod wire;

#[cfg(any(test, feature = "testkit"))]
use axum::Router;

/// Builds a combined Axum router mounting every Phase 3.3–3.5 ingest surface cleanly.
#[cfg(any(test, feature = "testkit"))]
pub fn build_combined_router(
    telemetry_state: auth::TelemetryState,
    replay_state: session_replay::SessionReplayState,
    source_map_state: source_maps::SourceMapState,
    probe_state: probe_ingest::ProbeIngestState,
    monitor_state: monitor_ingest::MonitorIngestState,
) -> Router {
    Router::new()
        .merge(secondary::router(telemetry_state.clone()))
        .merge(compatible::router(telemetry_state))
        .merge(session_replay::router(replay_state))
        .merge(source_maps::router(source_map_state))
        .merge(probe_ingest::router(probe_state))
        .merge(monitor_ingest::router(monitor_state))
}
