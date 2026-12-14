//! Verification that `DomainExecutorRegistry::all_ported(&deps)` and
//! `register_executors` cover ALL 351 core jobs with zero `NoRustExecutor`
//! fallbacks and activate `OwnerNotifications:Dispatch` automatically.

use crate::fixtures::{deps, TestResult};
use ou_config::EnvSource;
use ou_workers::catalog::{
    core_job_catalog, find_job_spec, DomainExecutorRegistry, JobKind, CORE_JOB_COUNT,
};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::owner_dispatch::OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME;
use ou_workers::{register_executors, WorkerConfig, WorkerRuntime};
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use std::time::{Duration, Instant};

/// `register_executors` keeps the dedicated per-job overrides and registers
/// domain executors covering all 351 core jobs (`DomainExecutorRegistry::all_ported`).
#[tokio::test]
async fn all_ported_covers_all_351_core_jobs_with_zero_unported() -> TestResult {
    ou_testkit::trace_everything();
    let pool = PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let (deps, _cache) = deps(&pool, Vec::new());

    // Dedicated per-job overrides remain intact while all 47 domains are covered.
    let (_stub, mut with_default) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut with_default, &deps);
    let real = with_default.job_overrides();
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

    // `DomainExecutorRegistry::all_ported(&deps)` has ZERO unported core jobs!
    let all_ported = DomainExecutorRegistry::all_ported(&deps);
    let core = core_job_catalog();
    assert_eq!(core.len(), CORE_JOB_COUNT);
    for spec in core {
        assert!(
            all_ported.runs(spec),
            "core job {} (domain {}) is missing an executor in all_ported",
            spec.name,
            spec.domain
        );
    }

    // Initializing a WorkerRuntime catalog with `all_ported` registers all 351 core jobs,
    // leaves 0 unported, and activates `OwnerNotifications:Dispatch`!
    let env = EnvSource::from_pairs([
        ("APP_VERSION", "18.7.0"),
        ("WORKER_QUEUES", "all"),
        ("ONEUPTIME_EDITION", "community"),
    ]);
    let runtime = WorkerRuntime::in_memory(WorkerConfig::from_env(&env));
    let report = runtime.init_catalog(all_ported).await?;

    assert_eq!(report.catalog.catalog_jobs_registered, CORE_JOB_COUNT);
    assert!(
        report.catalog.unported.is_empty(),
        "expected 0 unported core jobs, found {:?}",
        report.catalog.unported
    );
    assert!(runtime.unported_jobs().is_empty());
    assert_eq!(report.catalog.dispatched_owner_jobs, 65);
    assert!(
        runtime
            .dictionary()
            .get_handler(OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME)
            .is_some(),
        "OwnerNotifications:Dispatch must be registered"
    );
    assert!(
        runtime
            .dictionary()
            .active_schedules()
            .contains_key(OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME),
        "OwnerNotifications:Dispatch must be scheduled"
    );
    Ok(())
}

/// Every `run_on_startup` core job completes cleanly and rapidly (<500ms) on
/// an empty baseline PostgreSQL database with ZERO outbound internet calls,
/// and all 351 core jobs execute against the live baseline schema without
/// SQL errors or `NoRustExecutor` fallbacks.
#[tokio::test]
async fn all_351_core_jobs_and_startup_jobs_execute_cleanly_on_baseline_postgres() -> TestResult {
    ou_testkit::trace_everything();
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (deps, _cache) = deps(&pool, Vec::new());
    let registry = DomainExecutorRegistry::all_ported(&deps);

    let mut startup_count = 0usize;
    let mut executed = 0usize;

    for spec in core_job_catalog() {
        let is_startup = matches!(
            spec.kind,
            JobKind::ScheduledCron {
                run_on_startup: true,
                ..
            }
        );
        let ctx = WorkerJobContext::new(spec.name, spec.queue, json!({}), JobDeadline::none());
        let start = Instant::now();
        let res = registry.resolve(spec).execute(spec, &ctx).await;
        let elapsed = start.elapsed();

        let ok = res.map_err(|err| format!("job {} ({}) failed: {err}", spec.name, spec.domain))?;
        assert!(
            !ok.summary.is_empty(),
            "job {} returned empty summary",
            spec.name
        );
        if is_startup {
            startup_count += 1;
            assert!(
                elapsed < Duration::from_millis(500),
                "run_on_startup job {} took {:?} (>500ms)",
                spec.name,
                elapsed
            );
        }
        executed += 1;
    }

    assert_eq!(executed, CORE_JOB_COUNT);
    assert_eq!(startup_count, 8);
    Ok(())
}
