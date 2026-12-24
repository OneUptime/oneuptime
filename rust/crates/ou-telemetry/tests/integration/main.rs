//! Consolidated integration tests for `ou-telemetry` (#15509).

#[allow(dead_code)]
#[path = "../logged/mod.rs"]
mod logged;

mod apple_crash_pairs;
mod apple_crash_report;
mod apple_symbolication;
mod auth;
mod change_detection;
mod container_stats_percent_unit;
mod correlation;
mod database_engine_readings_scan;
mod decompress;
mod discovered_feed_lines;
mod discovered_resource_rules;
mod drop_filter_drops;
mod exception;
mod exception_lookup_failure;
mod grok;
mod ingest_attribution;
mod ingest_refusals_counted;
mod ingestion_keys_on_postgres;
mod inventory_container_hosts;
mod inventory_serverless_instances;
mod inventory_snapshot_throttle;
mod key_caches;
mod key_rate_limit;
mod key_refusals_on_postgres;
mod key_resources;
mod kubernetes_inventory;
mod llm_calls;
mod llm_cost_budgets;
mod llm_prices;
mod log_exception_earlier_rules;
mod log_exception_rows;
mod log_recording_rule_definitions;
mod merged_exceptions;
mod metric_catalog;
mod metric_rows;
mod metrickit_call_stack;
mod node_surfaces;
mod otlp_codec;
#[cfg(target_os = "linux")]
mod otlp_grpc_accept;
mod otlp_http_grpc;
mod patterns_people_write;
mod pipeline_config_on_postgres;
mod pipeline_processors;
mod pipelines;
mod production_gates;
mod scrub_custom_patterns;
mod scrub_json_texts;
mod scrub_rules_on_postgres;
mod security_vault;
mod service_facts;
mod service_resolution;
mod source_maps;
mod span_events;
mod swift_demangle;
mod team_label_budget;
mod telemetry_config;
mod wal_handoff;
mod wal_slow_disk;
mod wal_writer;
mod wave3b_p0_regressions;
mod wave4d_exceptions_and_infra;
