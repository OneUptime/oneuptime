//! Consolidated integration tests for `ou-ingest` (#15509).

#[allow(dead_code)]
#[path = "../logged/mod.rs"]
mod logged;

mod aws_firehose_stream_parity;
mod compatible_protocols;
mod discovered_resource_rules_on_postgres;
mod dsym_hooks;
mod dsym_upload;
mod host_collector_config_hooks;
mod host_collector_node_parity;
mod host_collector_opamp_on_postgres;
mod ingest_refusals_counted;
mod ingest_request_metrics;
mod ingestion_budgets;
mod ios_symbolication;
mod job_backlog;
mod json_bodies;
mod key_rate_limit;
mod keys_on_postgres;
mod monitor_edge;
mod monitors_judge_what_is_sent;
mod mqtt_refusals_counted;
mod network_device_work_on_postgres;
mod node_refusals;
mod otlp_service;
mod pinned_key_protocols;
mod probe_and_monitor_ingest;
mod probe_api_on_postgres;
mod probe_heartbeat_live;
mod probe_scheduling_over_http;
mod probe_syslog_filed_and_read;
mod probe_telemetry_switched_off;
mod probe_work_claims_on_postgres;
mod product_analytics;
mod production_stores;
mod prometheus_remote_write;
mod pushed_connection_alerts;
mod replay_and_sourcemaps;
mod replay_counters;
mod replay_on_two_servers;
mod replay_policy;
mod replay_policy_on_postgres;
mod replay_routes;
mod secondary_protocols;
mod security_events;
mod shared_texts;
mod small_records;
mod snmp_trap_reports_on_postgres;
mod snmp_trap_users_on_postgres;
mod syslog_http_network_device;
mod telemetry_writer_tier;
mod turn2_parity;
mod wal_handoff;
mod wave3b_live_clickhouse_protocols;
mod wire_and_auth;
