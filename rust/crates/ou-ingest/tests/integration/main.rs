//! Consolidated integration tests for `ou-ingest` (#15509).

// The future of a delivery holds everything that follows a new resource, deeper than rustc looks
// unasked.
#![recursion_limit = "256"]

#[allow(dead_code)]
#[path = "../logged/mod.rs"]
mod logged;

mod aws_firehose_stream_parity;
mod collection_reports;
mod compatible_protocols;
mod discovered_resource_rules_on_postgres;
mod discovery_scan_reports;
mod dsym_hooks;
mod dsym_upload;
mod histories_of_feeds;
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
mod kubernetes_costs;
mod long_requests_over_a_budget;
mod managed_device_telemetry;
mod metric_types;
mod monitor_edge;
mod monitors_judge_what_is_sent;
mod mqtt_refusals_counted;
mod mqtt_sessions;
mod network_device_work_on_postgres;
mod node_refusals;
mod openlineage_on_postgres;
mod openstack_checks_work;
mod otlp_service;
mod pinned_key_protocols;
mod probe_and_monitor_ingest;
mod probe_api_on_postgres;
mod probe_claim_set_aside;
mod probe_data_observability_work;
mod probe_heartbeat_live;
mod probe_next_work_due;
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
mod replay_guide;
mod replay_of_deep_pages;
mod replay_on_two_servers;
mod replay_policy;
mod replay_policy_on_postgres;
mod replay_routes;
mod requests_at_once;
mod secondary_protocols;
mod security_events;
mod shared_texts;
mod signed_requests;
mod small_records;
mod snmp_trap_reports_on_postgres;
mod snmp_trap_users_on_postgres;
mod syslog_http_network_device;
mod telemetry_writer_tier;
mod texts_that_are_no_utf8;
mod turn2_parity;
mod wal_handoff;
mod wave3b_live_clickhouse_protocols;
mod windows_security_log;
mod wire_and_auth;
