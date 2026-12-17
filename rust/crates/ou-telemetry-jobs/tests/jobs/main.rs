//! Behaviour tests of ou-telemetry-jobs, one module per family of Node's
//! jobs. Each pins what the Node code does, over Node's tables.

mod common;
mod measurement_backfill;
mod registry;
mod rum_erasure;
mod rum_finalize;
mod telemetry_usage;
mod telemetry_usage_meter;
mod wave4d_jobs_live;
