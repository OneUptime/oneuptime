//! ou-app's tests: the pure rules on their own, and the composed app on the
//! test datastores (`OU_TEST_PG_URL`, `OU_TEST_VALKEY_URL`,
//! `OU_TEST_CLICKHOUSE_URL`), each test skipping when they are not set.

mod activation_milestones_pg_ch;
mod admin;
mod ai_startup_and_seat_limits;
mod ai_tool_creates;
mod approval_inbox;
mod auth;
mod boot;
mod client_routes;
mod compose;
mod custom_domain_certificates;
mod data_migrations_access_analytics;
mod data_migrations_core;
mod data_migrations_security_runbooks;
mod data_observability_agent;
mod database;
mod datastores;
mod edition;
mod enterprise;
mod files;
mod frontend;
mod health;
mod healthcheck;
mod hooks_and_backends;
mod http;
mod identity;
mod keys;
mod licensing;
mod mcp_docs;
mod not_ported;
mod owner_channels;
mod probes;
mod process_settings;
mod public_pages;
mod realtime;
mod remediation_jobs;
mod role_wiring;
mod source_maps_read_back;
mod support;
mod telemetry_config_announced;
mod telemetry_wal;
mod tool_import;
mod trailing_slashes;
mod wiring;
mod workers;
