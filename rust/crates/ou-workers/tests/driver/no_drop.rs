//! Nothing reported done that did not run: a server schedules and takes only
//! the jobs it has executors for, and a queued job it cannot run waits for a
//! worker that can, then fails, kept with its payload.

use crate::support::{
    booted, config, drive, eventually, queue_db, quick, runtime_in_memory, runtime_on, Probe,
    TestResult,
};
use chrono::{Duration as ChronoDuration, Utc};
use ou_workers::catalog::{
    all_jobs, find_job_spec, DomainExecutorRegistry, JobDomain, JobKind, UnportedJob,
    CORE_JOB_COUNT,
};
use ou_workers::cron::WorkerJobContext;
use ou_workers::execution::{JobDeadline, ProcessRegistry, UnknownJobAction};
use ou_workers::not_ported::not_ported_job;
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME};
use ou_workers::queues::QueueName;
use ou_workers::{
    InMemoryJobStatus, InMemoryQueueBackend, JobProcessOutcome, NamedJobRequest, PgProcessRegistry,
};
use serde_json::json;
use sqlx::{PgPool, Row};
use std::sync::Arc;
use std::time::Duration;

const PORTED: &str = "ScheduledMaintenance:ChangeStateToOngoing";

/// A server with an executor for one job: the others are listed as unported,
/// once, and neither scheduled nor registered; its one job is.
#[tokio::test]
async fn a_server_schedules_only_the_jobs_it_has_executors_for() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    let mut registry = DomainExecutorRegistry::ported_only();
    registry.register_job(PORTED, Probe::new());
    let report = runtime.init_catalog(registry).await?;

    assert_eq!(report.catalog.catalog_jobs_registered, 1);
    assert_eq!(report.catalog.unported.len(), CORE_JOB_COUNT - 1);
    assert_eq!(runtime.unported_jobs(), report.catalog.unported);
    assert!(report.catalog.unported.contains(&UnportedJob {
        job_name: OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
        queue: QueueName::Worker,
        schedule: Some("* * * * *"),
        issue: None,
        missing: None,
    }));
    assert_eq!(
        runtime
            .dictionary()
            .active_schedules()
            .keys()
            .collect::<Vec<_>>(),
        vec![PORTED]
    );
    assert!(runtime
        .dictionary()
        .get_handler(OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME)
        .is_none());

    let info = runtime.runtime_info();
    assert_eq!(
        info["queuesWorked"],
        json!(["Worker", "WorkerCritical", "WorkerNotifications"])
    );
    assert_eq!(
        info["unportedJobs"].as_array().map(Vec::len),
        Some(CORE_JOB_COUNT - 1)
    );
    assert_eq!(
        info["unportedJobs"][0],
        serde_json::to_value(&report.catalog.unported[0])?
    );

    runtime
        .boot(
            true,
            true,
            &ou_workers::execution::NoopBootMigrationHooks,
            &[],
        )
        .await?;
    let driving = drive(&runtime, quick());
    eventually(
        "queue the ported job's run",
        Duration::from_secs(5),
        || async { Ok(queued_names(&pool).await? == vec![PORTED.to_string()]) },
    )
    .await?;
    driving.stop(Duration::from_secs(10)).await?;
    Ok(())
}

async fn queued_names(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT DISTINCT "payload"->>'jobName' FROM "ou_jobs" ORDER BY 1"#)
        .fetch_all(pool)
        .await
}

/// A job of the catalog with no executor here, queued once, that the
/// register of jobs not ported does not name.
fn unported_one_off() -> Result<&'static str, &'static str> {
    all_jobs(false)
        .into_iter()
        .find(|spec| {
            spec.kind == JobKind::OneOff
                && spec.queue == QueueName::Worker
                && not_ported_job(spec.name).is_none()
        })
        .map(|spec| spec.name)
        .ok_or("a one-off job on Worker")
}

async fn row(pool: &PgPool, id: i64) -> Result<(String, i32, f64), sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "status", "attempts",
                  EXTRACT(EPOCH FROM ("available_at" - NOW()))::float8 AS "waits"
           FROM "ou_jobs" WHERE "id" = $1"#,
    )
    .bind(id)
    .fetch_one(pool)
    .await?;
    Ok((
        row.try_get("status")?,
        row.try_get("attempts")?,
        row.try_get("waits")?,
    ))
}

/// A queued job this server has no executor for is not done: it goes back
/// for a worker that can run it, its try given back, and one that waited 30
/// minutes fails with what is missing, its payload kept.
#[tokio::test]
async fn a_queued_job_with_no_executor_waits_then_fails_and_is_never_done() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    let job_name = unported_one_off()?;

    let waiting = runtime
        .enqueue_named_job(NamedJobRequest::one_off(
            QueueName::Worker,
            job_name,
            json!({"n": 1}),
        ))
        .await?
        .ok_or("queued")?;
    let mut overdue = NamedJobRequest::one_off(QueueName::Worker, job_name, json!({"n": 2}));
    overdue.due_at = Some(Utc::now() - ChronoDuration::minutes(31));
    let failing = runtime.enqueue_named_job(overdue).await?.ok_or("queued")?;

    let driving = drive(&runtime, quick());
    eventually("take both", Duration::from_secs(10), || async {
        Ok(row(&pool, failing).await?.0 == "dead_letter" && row(&pool, waiting).await?.2 > 1.0)
    })
    .await?;
    let report = driving.stop(Duration::from_secs(10)).await?;
    assert_eq!(report.jobs_taken, 2);

    let (status, tries, waits) = row(&pool, waiting).await?;
    assert_eq!((status.as_str(), tries), ("queued", 0));
    assert!((1.0..=5.0).contains(&waits), "handed back for 5 s: {waits}");
    let dead = sqlx::query(
        r#"SELECT "last_error", "payload" FROM "ou_job_dead_letters" WHERE "original_job_id" = $1"#,
    )
    .bind(failing)
    .fetch_one(&pool)
    .await?;
    let why: String = dead.try_get("last_error")?;
    assert!(
        why.starts_with(&format!(
            "no Rust executor for {job_name}. No worker ran a job named \"{job_name}\" within 30 minutes of it falling due. This worker runs OneUptime 18.7.0"
        )),
        "{why}"
    );
    let payload: serde_json::Value = dead.try_get("payload")?;
    assert_eq!(payload["data"]["n"], 2);
    let done: i64 =
        sqlx::query_scalar(r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "status" = 'completed'"#)
            .fetch_one(&pool)
            .await?;
    assert_eq!(done, 0, "nothing was reported done");
    Ok(())
}

/// A scheduled run of a job this server cannot run, whose schedule a server
/// of another release claims, goes back for that server; one whose schedule
/// no server claims is retired with the runs queued after it, as Node
/// retires an orphaned schedule.
#[tokio::test]
async fn a_run_another_release_schedules_goes_back_for_it() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(queue_db().await?);
    let runtime = runtime_on(&pool, config("worker-a", &[]));
    booted(&runtime, DomainExecutorRegistry::ported_only()).await?;
    PgProcessRegistry::new(pool.clone())
        .claim_schedule(
            QueueName::Worker,
            "Future:Claimed",
            "18.9.0",
            Duration::from_secs(600),
        )
        .await?;
    let claimed = runtime
        .enqueue_named_job(NamedJobRequest::scheduled(
            QueueName::Worker,
            "Future:Claimed",
        ))
        .await?
        .ok_or("queued")?;
    let orphan = runtime
        .enqueue_named_job(NamedJobRequest::scheduled(QueueName::Worker, "Gone:Orphan"))
        .await?
        .ok_or("queued")?;
    let backend = runtime.queue_backend();
    let later = Utc::now() + ChronoDuration::minutes(5);
    assert!(
        backend
            .enqueue_due_run(QueueName::Worker, "Gone:Orphan", later)
            .await?
    );

    let first = runtime
        .process_next_job(QueueName::Worker)
        .await?
        .ok_or("a job")?;
    assert!(matches!(
        first,
        JobProcessOutcome::Unknown {
            action: UnknownJobAction::DelayedForOtherReplica { .. },
            ..
        }
    ));
    assert_eq!(row(&pool, claimed).await?.0, "queued");

    let second = runtime
        .process_next_job(QueueName::Worker)
        .await?
        .ok_or("a job")?;
    assert!(matches!(
        second,
        JobProcessOutcome::Unknown {
            action: UnknownJobAction::RetiredOrphanSchedule { removed_count: 1 },
            ..
        }
    ));
    assert_eq!(row(&pool, orphan).await?.0, "completed");
    assert_eq!(
        queued_names(&pool).await?,
        vec!["Future:Claimed", "Gone:Orphan"]
    );
    let left: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "ou_jobs" WHERE "payload"->>'jobName' = 'Gone:Orphan' AND "status" = 'queued'"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(left, 0);
    Ok(())
}

/// OwnerNotifications:Dispatch is scheduled while an owner job runs here,
/// and queues only the owner jobs that do.
#[tokio::test]
async fn owner_dispatch_queues_only_the_owner_jobs_that_run_here() -> TestResult {
    ou_testkit::trace_everything();
    let queue = Arc::new(InMemoryQueueBackend::new());
    let runner = Arc::new(InMemoryOwnerProbeRunner::new());
    runner.mark_table_pending("IncidentOwnerUser");
    runner.mark_table_pending("MonitorStatusTimeline");
    let runtime = runtime_in_memory(config("worker-a", &[]), Arc::clone(&queue), runner);
    let mut registry = DomainExecutorRegistry::ported_only();
    registry.register_job("MonitorOwner:SendStatusChangeEmail", Probe::new());
    let report = runtime.init_catalog(registry).await?;
    assert!(!report
        .catalog
        .unported
        .iter()
        .any(|job| job.job_name == OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME));
    runtime
        .boot(
            true,
            true,
            &ou_workers::execution::NoopBootMigrationHooks,
            &[],
        )
        .await?;

    runtime
        .enqueue_named_job(NamedJobRequest::scheduled(
            QueueName::Worker,
            OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
        ))
        .await?;
    runtime.process_next_job(QueueName::Worker).await?;
    let queued: Vec<String> = queue
        .jobs_in_queue(QueueName::Worker)
        .iter()
        .filter(|job| job.status == InMemoryJobStatus::Queued)
        .filter_map(|job| job.payload["jobName"].as_str().map(str::to_string))
        .collect();
    assert_eq!(
        queued,
        vec!["MonitorOwner:SendStatusChangeEmail".to_string()]
    );
    Ok(())
}

fn context(job_name: &str) -> WorkerJobContext {
    WorkerJobContext::new(job_name, QueueName::Worker, json!({}), JobDeadline::none())
}

/// A server's registry runs a job only with an executor for it or its
/// domain, and one resolved anyway fails saying what is missing.
#[tokio::test]
async fn a_server_registry_runs_only_what_it_has_executors_for() -> TestResult {
    let spec = find_job_spec(PORTED, false).ok_or("in the catalog")?;
    let mut registry = DomainExecutorRegistry::ported_only();
    assert!(!registry.runs(spec));
    let failure = registry
        .resolve(spec)
        .execute(spec, &context(PORTED))
        .await
        .err()
        .ok_or("it ran")?;
    assert_eq!(
        failure.to_string(),
        format!("job failed: no Rust executor for {PORTED}")
    );

    registry.register_domain(JobDomain::ScheduledMaintenance, Probe::new());
    assert!(registry.runs(spec));
    assert!(registry
        .resolve(spec)
        .execute(spec, &context(PORTED))
        .await
        .is_ok());
    Ok(())
}
