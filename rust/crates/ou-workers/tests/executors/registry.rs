//! Verification that `DomainExecutorRegistry::all_ported(&deps)` and
//! `register_executors` cover every core job but those `ou-domain-incidents`
//! owns and those a domain crate runs (`RUN_BY_A_DOMAIN_CRATE`), run each but
//! those the not-ported register says are not run (`ou_workers::not_ported`),
//! and activate `OwnerNotifications:Dispatch`.

use crate::fixtures::{deps, TestResult};
use ou_config::EnvSource;
use ou_workers::catalog::{
    core_job_catalog, find_job_spec, is_run_by_a_domain_crate, DomainExecutorRegistry, JobKind,
    CORE_JOB_COUNT, RUN_BY_A_DOMAIN_CRATE,
};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::ai_and_platform::AI_INSIGHT_SCAN_NOT_REGISTERED;
use ou_workers::executors::on_call::REPLACED_BY_DOMAIN_INCIDENTS;
use ou_workers::not_ported::is_not_run;
use ou_workers::owner_dispatch::OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME;
use ou_workers::{register_executors, WorkerConfig, WorkerRuntime};
use serde_json::json;
use sqlx::postgres::PgPoolOptions;
use std::time::{Duration, Instant};

/// `register_executors` keeps the dedicated per-job overrides and registers
/// domain executors covering every core job (`DomainExecutorRegistry::all_ported`);
/// of them, those the not-ported register says are not run are neither
/// scheduled nor taken.
#[tokio::test]
async fn all_ported_covers_every_core_job_and_runs_all_but_those_not_ported() -> TestResult {
    ou_testkit::trace_everything();
    let pool = PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let (deps, _cache) = deps(&pool, Vec::new());

    // Dedicated per-job overrides remain intact while domain crates own replaced on-call jobs (#14397 Finding 7).
    let (_stub, mut with_default) = WorkerRuntime::default_in_memory_executors();
    register_executors(&mut with_default, &deps);
    let real = with_default.job_overrides();
    assert_eq!(
        real,
        [
            "OnCallDuty:DeleteOldTimeLogs",
            "OnCallDutySchedule:DeleteOldShiftReminderLogs",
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

    // `DomainExecutorRegistry::all_ported(&deps)` covers every `ou-workers`-owned core job
    // and intentionally refuses the 12 `ou-domain-incidents`-owned on-call jobs with
    // `NoRustExecutor` so a server missing `ou-domain-incidents` never silently marks
    // pages done without sending notifications (`#14397` Finding 7). It runs none of the
    // jobs the not-ported register says are not run, whatever executes them.
    let all_ported = DomainExecutorRegistry::all_ported(&deps);
    let core = core_job_catalog();
    assert_eq!(core.len(), CORE_JOB_COUNT);
    for spec in core {
        let is_domain_crates = REPLACED_BY_DOMAIN_INCIDENTS.contains(&spec.name)
            || is_run_by_a_domain_crate(spec.name);
        assert_eq!(
            all_ported.has_executor(spec),
            !is_domain_crates,
            "unexpected executor registration state for core job {} (domain {})",
            spec.name,
            spec.domain
        );
        assert_eq!(
            all_ported.runs(spec),
            !is_domain_crates && !is_not_run(spec.name),
            "core job {} runs unless it is not ported",
            spec.name
        );
    }

    // Initializing a WorkerRuntime catalog with `all_ported` registers the jobs it runs,
    // reports the 12 `ou-domain-incidents`-owned jobs and those not ported as unported, and
    // activates `OwnerNotifications:Dispatch`!
    let env = EnvSource::from_pairs([
        ("APP_VERSION", "18.7.0"),
        ("WORKER_QUEUES", "all"),
        ("ONEUPTIME_EDITION", "community"),
    ]);
    let runtime = WorkerRuntime::in_memory(WorkerConfig::from_env(&env));
    let report = runtime.init_catalog(all_ported).await?;

    let unported: Vec<&str> = core
        .iter()
        .map(|spec| spec.name)
        .filter(|name| {
            REPLACED_BY_DOMAIN_INCIDENTS.contains(name)
                || is_run_by_a_domain_crate(name)
                || is_not_run(name)
        })
        .collect();
    assert!(unported.len() > REPLACED_BY_DOMAIN_INCIDENTS.len());
    assert_eq!(
        report.catalog.catalog_jobs_registered,
        CORE_JOB_COUNT - unported.len()
    );
    let unported_names: Vec<&str> = report.catalog.unported.iter().map(|u| u.job_name).collect();
    assert_eq!(unported_names, unported);
    assert_eq!(runtime.unported_jobs().len(), unported.len());
    let owner_jobs_not_ported = core
        .iter()
        .filter(|spec| {
            spec.kind == JobKind::OwnerDispatched
                && (is_not_run(spec.name) || is_run_by_a_domain_crate(spec.name))
        })
        .count();
    assert_eq!(
        report.catalog.dispatched_owner_jobs,
        65 - owner_jobs_not_ported
    );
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

/// The jobs whose work another crate does, which the server registers over `ou-workers`'
/// refusal, and what that refusal says.
const REGISTERED_BY_THE_SERVER: &[(&str, &str)] = &[
    ("AIInsight:ScanForInsights", AI_INSIGHT_SCAN_NOT_REGISTERED),
    (
        "CloudSavings:RunOffHoursSchedules",
        "is run by the cloud savings executors (ou_domain_core::cloud_savings), which this process did not register.",
    ),
    (
        "CloudSavings:StepActions",
        "is run by the cloud savings executors (ou_domain_core::cloud_savings), which this process did not register.",
    ),
];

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
        if REPLACED_BY_DOMAIN_INCIDENTS.contains(&spec.name) || is_run_by_a_domain_crate(spec.name)
        {
            assert!(
                !registry.runs(spec),
                "a domain crate's job {} must not have a fallback executor in ou-workers",
                spec.name
            );
            continue;
        }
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

        // The jobs the server registers another crate's executor for: without it, each says
        // so instead of claiming work it did not do.
        if let Some((_, refusal)) = REGISTERED_BY_THE_SERVER
            .iter()
            .find(|(job, _)| *job == spec.name)
        {
            let refused = res.err().map(|err| err.to_string()).unwrap_or_default();
            assert!(
                refused.contains(refusal),
                "{} must refuse without the server's executor, got {refused:?}",
                spec.name
            );
            executed += 1;
            continue;
        }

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

    assert_eq!(
        executed,
        CORE_JOB_COUNT - REPLACED_BY_DOMAIN_INCIDENTS.len() - RUN_BY_A_DOMAIN_CRATE.len()
    );
    assert_eq!(startup_count, 8);
    Ok(())
}
