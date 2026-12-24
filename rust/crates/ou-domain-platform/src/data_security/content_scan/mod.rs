//! What Data Security's content scans do, one store at a time (Node's `DataSecurityRunner.ts`,
//! `DataSecurityWorkerClaim.ts`, `Content/DatabaseSampler.ts` and `DataSecurityFindingWriter.ts`,
//! at `9d77202ce4e`).
//!
//! Every five minutes the schedule claims the stores whose content is due and queues a job for
//! each ([`claim`]); the job samples the store within the project's limits ([`setup`],
//! [`sampler`]), and writes what it found: a row per scan, a finding per data type and place, and
//! the store's own summary ([`findings`]). The project's evaluation is queued then, so
//! sensitivity, checks and issues follow from what was found.
//!
//! A database only a customer's probe reaches is sampled by that probe, and its report is
//! recorded the same ([`probe_scan`]).

pub mod bigquery;
pub mod claim;
pub mod findings;
pub mod model_files;
mod object_names;
pub mod object_store;
pub mod probe_scan;
mod records;
pub(super) mod rounds;
pub mod runner;
pub mod sampler;
pub mod search_store;
pub mod setup;
pub mod sql_server;
