//! Which jobs `register_executors` gives a real executor.

use crate::fixtures::{deps, TestResult};
use ou_workers::catalog::find_job_spec;
use ou_workers::{register_executors, WorkerRuntime};
use sqlx::postgres::PgPoolOptions;

/// The jobs that run for real, every one of them in the catalog; the others,
/// the monitor jobs among them, keep the default executor.
#[tokio::test]
async fn the_real_executors_are_registered_for_their_jobs() -> TestResult {
    ou_testkit::trace_everything();
    let pool = PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let (deps, _cache) = deps(&pool, Vec::new());
    let (_stub, mut registry) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut registry, &deps);

    let real = registry.job_overrides();
    assert_eq!(
        real,
        [
            "ScheduledMaintenance:ChangeStateToEnded",
            "ScheduledMaintenance:ChangeStateToOngoing",
            "UserOnCallLog:TimeoutStuckExecutions",
        ]
    );
    for name in real {
        assert!(
            find_job_spec(name, false).is_some(),
            "{name} is in the catalog"
        );
    }
    assert!(format!("{deps:?}").contains("has_pubsub: true"));
    Ok(())
}
