//! Behaviour tests of ou-telemetry-jobs, one module per family of Node's
//! jobs. Each pins what the Node code does, over Node's tables.

mod archive_decisions;
mod cloud_resource_archive;
mod common;
mod container_databases;
mod database_cleanup;
mod database_discovery;
mod deleted_projects;
mod exception_source_billing;
mod measurement_backfill;
mod merge_back_splits;
mod message_queue_discovery;
mod profile_billing;
mod registry;
mod rum_erasure;
mod rum_finalize;
mod rum_replay_budget_metrics;
mod service_dependencies;
mod telemetry_usage;
mod telemetry_usage_meter;
mod telemetry_usage_metrics;
mod tracer_spans;
mod wave4d_jobs_live;
