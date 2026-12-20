//! Consolidated integration tests for `ou-monitor` (#15509).

mod claimed_monitor;
mod complete_monitoring;
mod criteria;
mod edge;
mod evaluator;
mod incoming_jobs;
mod incoming_request;
mod incoming_request_coalescing_and_sweep;
mod ingest_jobs;
mod ingest_loss_ledger;
mod probe_scheduling_views;
mod probe_store;
mod probe_syslog_device_vendor;
mod probe_syslog_line_read_again;
mod receiving_heartbeat;
mod record_text;
mod records;
mod wave3_monitor_metrics_and_server;
mod wave3_monitor_turn1;
mod wave3_monitor_turn2;
mod wave3_network_device_snmp_parity;
mod wave3_telemetry_monitors_parity;
