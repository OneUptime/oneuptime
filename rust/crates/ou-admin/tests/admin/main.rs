//! The routes nginx and outside monitors ask the app, as the Node app's
//! tests hold them.

mod audit_coverage;
mod clickhouse_disk_forecast;
mod clickhouse_insert_refusals;
mod clickhouse_page;
mod clickhouse_retention;
mod custom_domain_allowed;
mod custom_domain_renewals;
mod datastore_health;
mod datastore_versions;
mod diagnostic_logs;
mod earlier_release_jobs;
mod enterprise_dashboards;
mod global_probe_release;
mod global_probes_behind;
mod ingress_certificates;
mod live_updates_behind_the_named_proxy;
mod migrations_health;
mod monitor_this_oneuptime;
mod postgres_session_and_disk;
mod process_ends;
mod queue_parts;
mod realtime_connections;
mod record_service;
mod server_setup_backups;
mod status_health;
mod stored_answer;
mod support;
mod telemetry_refusals;
mod tls_certificates;
mod valkey_memory;
