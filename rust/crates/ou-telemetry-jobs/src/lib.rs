//! Node's telemetry background jobs (`packages/App/FeatureSet/Workers/Jobs`'
//! telemetry, RUM and LLM observability jobs), as the worker runs them: each
//! an executor of `ou-workers`' catalog job of Node's name, reading and
//! writing through the worker's stores ([`ExecutorDeps`]). The server puts
//! them on its executors with [`register_executors`].
//!
//! One module per family of Node's jobs:
//! - [`telemetry_usage`]: the daily telemetry usage rows
//!   (`Jobs/TelemetryUsage`).

pub mod clock;
pub mod telemetry_usage;

use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::ExecutorDeps;

/// Puts every job this crate runs on the worker's executors, reading and
/// writing through `deps`: the telemetry usage rows' ([`telemetry_usage`]).
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    telemetry_usage::register_executors(registry, deps);
}
