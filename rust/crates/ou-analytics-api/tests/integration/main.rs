//! Consolidated integration tests for `ou-analytics-api` (#15509).

#[path = "../common/mod.rs"]
mod common;

mod aggregate_order;
mod audit_log_access;
mod audit_p0_security;
mod base_api;
mod callers;
mod change_event_retention;
mod chart_distributions;
mod charts;
mod cloud_cost;
mod created_row_values;
mod created_rows;
mod drop_filter_estimate;
mod error_patterns;
mod exception_ai;
mod hashed_addresses;
mod logql_counts;
mod logql_levels;
mod logs_context;
mod metric_names;
mod nested_input;
mod network_traffic;
mod network_traffic_usage;
mod products_switched_off;
mod promql_check;
mod promql_loki;
mod promql_metrics;
mod promql_points;
mod query_limit;
mod query_texts;
mod read_scopes;
mod refused_reads;
mod resource_facets;
mod result_names;
mod scope_and_cache;
mod session_replay_access;
mod session_replay_reads;
mod telemetry_api;
mod telemetry_lists;
mod trace_charts;
mod trace_metrics;
mod traces_page;
mod wave4_turn2;
mod wave4d_telemetry_and_exceptions;
