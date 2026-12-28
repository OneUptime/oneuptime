//! Data Observability's background checks, as Node's do them: the pure rules
//! against the values Node's own tests hold them to, and each check against a
//! real PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`;
//! skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

mod bi;
mod cloud_buckets;
mod collect_engines;
mod collection;
mod connection_guard;
mod freshness_columns;
mod js;
mod last_collected;
mod last_read;
mod metric_rows;
mod oracle_connection;
mod owed_metrics;
mod pipeline;
mod probe_stores;
mod product;
mod reconciliation;
mod staging_agents_and_jobs;
#[path = "../common/started_workflows.rs"]
mod started_workflows;
mod support;
mod table_usage;
mod watched_tables;
mod workflows;
