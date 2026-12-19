//! The metrics clouds deprecate, and what still reads them (#9739, #9980; Node's
//! `Utils/Metrics/RetiredCloudMetric*`, `Server/Utils/CloudConnection/CloudRetiredMetricReads`
//! and the job `Cloud:MoveOffRetiredCloudMetrics`): Cosmos DB's ServerSideLatency, which
//! Microsoft removes from Azure Monitor, and Pub/Sub's `send_message_operation_count`, which
//! Google deprecates.
//!
//! - [`moves`]: how a monitor's query of one moves to what replaces it, or why it stays.
//! - [`chart_moves`]: the same of a dashboard's widgets and an SLO's metric.
//! - [`formula`]: whether a formula reads as the evaluator reads one.
//! - [`slo_search`]: an SLO's metric search read into its terms.
//! - [`evidence`]: which latency a Cosmos DB account reports.
//! - [`feed`]: what a monitor's and an SLO's feed say of a move.
//! - [`reads`]: what keeps a query that stays read: an added metric of what it reads.
//! - [`project_reads`]: a project's queries that stay, found and kept a while.
//! - [`job`]: `Cloud:MoveOffRetiredCloudMetrics`, every hour.

pub mod chart_moves;
pub mod evidence;
pub mod feed;
pub mod formula;
pub mod job;
pub mod moves;
pub mod project_reads;
pub mod reads;
pub mod slo_search;
mod slots;

use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::ExecutorDeps;

/// The issue the cloud connections' port is tracked by.
pub const ISSUE: &str = "#14927";

/// Puts `Cloud:MoveOffRetiredCloudMetrics` on the worker's executors, reading and writing
/// through `deps`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    job::register_executors(registry, deps);
}
