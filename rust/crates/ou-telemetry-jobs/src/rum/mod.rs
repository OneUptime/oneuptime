//! Node's real user monitoring jobs (`Jobs/Rum`): session replay's erasure
//! of recordings, and what it shares with the jobs that seal sessions.
//!
//! - [`erasure`][]: `Rum:ProcessSessionErasureRequests`.
//! - [`tombstone`][]: the erased sessions every writer of a recording checks.
//! - [`user_keys`][]: the keys a person is recorded under.
//! - [`product_analytics_erasure`][]: what an erasure deletes of product analytics.
//! - [`replay_budget_metrics`][]: `Rum:PublishSessionReplayBudgetMetrics`.

pub mod erasure;
pub mod product_analytics_erasure;
pub mod replay_budget_metrics;
pub mod tombstone;
pub mod user_keys;

use ou_workers::catalog::DomainExecutorRegistry;
use ou_workers::ExecutorDeps;
use std::sync::Arc;

/// Puts the RUM jobs on the worker's executors, reading and writing
/// through `deps`.
pub fn register_executors(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        erasure::PROCESS_SESSION_ERASURE_REQUESTS,
        Arc::new(erasure::ProcessSessionErasureRequests::new(deps.clone())),
    );
    registry.register_job(
        replay_budget_metrics::PUBLISH_SESSION_REPLAY_BUDGET_METRICS,
        Arc::new(replay_budget_metrics::PublishSessionReplayBudgetMetrics::new(deps.clone())),
    );
}
