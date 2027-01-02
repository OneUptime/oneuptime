//! Consolidated integration tests for `ou-db-ch` (#15509).

mod client_live;
mod conditions_in_turn;
mod grouped_metrics_live;
mod keys_of_attributes;
mod large_filters;
mod on_cluster_live;
mod patterns_live;
mod profile_frames;
mod query_generator;
mod rollup_and_client;
mod rollup_reads_live;
mod running_totals_live;
mod schema_live;
mod schema_refusals_live;
mod settings_from_env;
mod statement_and_settings;
mod statements_live;
mod stored_once_live;
mod telemetry_writer;
mod times_live;
#[cfg(unix)]
mod wal_appends;
