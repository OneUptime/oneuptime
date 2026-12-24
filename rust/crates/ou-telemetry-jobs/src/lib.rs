//! Node's telemetry background jobs (`packages/App/FeatureSet/Workers/Jobs`'
//! telemetry, RUM and LLM observability jobs), as the worker runs them: each
//! an executor of `ou-workers`' catalog job of Node's name, reading and
//! writing through the worker's stores ([`ExecutorDeps`]). The server puts
//! them on its executors with [`register_executors`].
//!
//! One module per family of Node's jobs:
//! - [`telemetry_usage`][]: the daily telemetry usage rows (`Jobs/TelemetryUsage`).
//! - [`entity_jobs`][]: `TelemetryEntity:ComputeServiceDependencies` and
//!   `TelemetryEntity:PruneStaleEntities` (`#14440` Finding 3), with
//!   [`database_discovery`][]: the databases services call, from their spans.
//! - [`liveness_sweeps`][]: downtime-aware liveness, auto-archive, and container
//!   database discovery sweeps (`#14440` Finding 4), with [`database_cleanup`][]: the
//!   databases' and queues' own (`DatabaseServer:CleanupStaleResources`,
//!   `MessageQueue:CleanupStaleResources`), and [`cloud_resource_archive`]: which cloud
//!   resources are gone, and not only out of reach.
//! - [`measurement_backfill`][]: `Measurement:Backfill` (`#14438` Finding 2) and
//!   post-cutover `TelemetryException` backfill helper (`#14436`).
//! - [`merge_back_splits`][]: `TelemetryException:MergeBackExceptionsSplitByFailedLookups`,
//!   the duplicates a failed lookup made before #11027 merged back (`#14436`).
//! - [`rum`][]: session replay's erasure (`Jobs/Rum`).
//!
//! Beside Node's, [`deleted_projects`][]: what is kept of deleted projects, deleted.

pub mod clock;
mod cloud_resource_archive;
pub mod container_databases;
pub mod database_cleanup;
pub mod database_discovery;
pub mod deleted_projects;
pub mod entity_jobs;
pub mod liveness_sweeps;
pub mod measurement_backfill;
pub mod merge_back_splits;
pub mod message_queue_discovery;
pub mod rum;
pub mod service_dependencies;
pub mod telemetry_usage;

use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::ExecutorDeps;

/// Puts every job this crate runs on the worker's executors, reading and
/// writing through `deps`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    telemetry_usage::register_executors(registry, deps);
    deleted_projects::register_executors(registry, deps);
    entity_jobs::register_executors(registry, deps);
    liveness_sweeps::register_executors(registry, deps);
    measurement_backfill::register_executors(registry, deps);
    merge_back_splits::register_executors(registry, deps);
    rum::register_executors(registry, deps);
}
