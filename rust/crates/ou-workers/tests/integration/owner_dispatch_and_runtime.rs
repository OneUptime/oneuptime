use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{Duration as ChronoDuration, TimeZone, Utc};
use http_body_util::BodyExt;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_config::EnvSource;
use ou_jobs::{EnqueueJob, NackOutcome};
use ou_model_hooks::cron::CronExpression;
use ou_workers::catalog::{
    all_jobs, core_job_catalog, find_job_spec, jobs_in_domain, DomainJobExecutor, JobDomain,
    JobKind, JobSpec, CORE_JOB_COUNT, ENTERPRISE_OWNED_SCHEDULED_JOB_NAMES,
    ENTERPRISE_SCHEDULED_JOB_COUNT,
};
use ou_workers::cron::{
    InMemoryServerAlertsCheckStore, CRITICAL_CRON_JOB_NAMES, NOTIFICATION_CRON_JOB_NAMES,
};
use ou_workers::execution::{
    InMemoryCronLeaseStore, InMemoryProcessRegistry, InMemoryRunRecorder, NoopBootMigrationHooks,
    ProcessRegistry, ScheduledJobOutcome, UnknownJobAction,
};
use ou_workers::not_ported::is_not_run;
use ou_workers::owner_dispatch::{
    all_owner_notification_jobs, build_owner_notification_probe, owner_notification_run_key,
    DispatchedOwnerNotificationJob, InMemoryOwnerProbeRunner, InMemoryProductGate,
    OwnerJobRegistrationKind, OwnerNotificationDispatcher, OwnerNotificationKind, OwnerProbeRunner,
    OwnerTablePredicate, OwnerTableProbe, PgOwnerProbeRunner,
    DISPATCHED_OWNER_NOTIFICATION_JOB_COUNT, EXPLICIT_RUN_CRON_OWNER_JOB_COUNT,
    OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME, OWNER_NOTIFICATION_LIFO_PRIORITY,
    RESOURCE_OWNERS_ADDED_JOB_COUNT,
};
use ou_workers::queues::{QueueName, MAX_JOBS_PER_BULK_ADD};
use ou_workers::{
    InMemoryJobStatus, InMemoryQueueBackend, JobProcessOutcome, NamedJobRequest, PgQueueBackend,
    QueueBackendOwnerEnqueuer, QueueSizeResponse, WorkerConfig, WorkerError, WorkerQueueBackend,
    WorkerRuntime,
};
use serde_json::json;
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use tower::ServiceExt;

/// How many core jobs matching `filter` the not-ported register says are not
/// run: the server neither registers, schedules nor dispatches them.
fn not_run_core_jobs(filter: impl Fn(&JobSpec) -> bool) -> usize {
    core_job_catalog()
        .iter()
        .filter(|spec| filter(spec) && is_not_run(spec.name))
        .count()
}

#[test]
fn complete_catalog_inventory_invariants_without_ee_specs() -> Result<(), String> {
    let core = core_job_catalog();

    assert_eq!(core.len(), CORE_JOB_COUNT);
    assert_eq!(ENTERPRISE_SCHEDULED_JOB_COUNT, 20);
    assert_eq!(ENTERPRISE_OWNED_SCHEDULED_JOB_NAMES.len(), 20);
    assert_eq!(all_jobs(false).len(), CORE_JOB_COUNT);
    assert_eq!(all_jobs(true).len(), CORE_JOB_COUNT);

    // Zero duplicate names and zero Enterprise specs in the Community core catalog (#13991).
    let mut seen_names = BTreeSet::new();
    for spec in all_jobs(false) {
        assert!(
            !spec.is_enterprise,
            "Community catalog must not hold Enterprise spec {}",
            spec.name
        );
        assert!(
            seen_names.insert(spec.name),
            "duplicate job name in catalog: {}",
            spec.name
        );
        // The runs of one job alone may overlap: those that each write one project's digest.
        assert_eq!(
            spec.allow_overlap,
            spec.name == "SecurityCases:SendAiWeeklyDigest",
            "whether runs of {} may overlap",
            spec.name
        );
        // Non-zero timeout
        assert!(spec.timeout_ms > 0, "job {} has zero timeout", spec.name);
        // Every schedule expression (prod & dev) parses validly as 5- or 6-field cron
        if let Some(prod_sched) = spec.schedule_for(false) {
            CronExpression::parse(prod_sched)
                .map_err(|e| format!("invalid prod schedule for {}: {e}", spec.name))?;
        }
        if let Some(dev_sched) = spec.schedule_for(true) {
            CronExpression::parse(dev_sched)
                .map_err(|e| format!("invalid dev schedule for {}: {e}", spec.name))?;
        }
        // Domain display works
        assert!(!spec.domain.to_string().is_empty());
    }

    // Exact 20 WorkerCritical jobs (19 in CRITICAL_CRON_JOB_NAMES + SelfHeartbeat:Send)
    let critical_jobs: Vec<&str> = core
        .iter()
        .filter(|s| s.queue == QueueName::WorkerCritical)
        .map(|s| s.name)
        .collect();
    assert_eq!(critical_jobs.len(), 20);
    for expected_crit in CRITICAL_CRON_JOB_NAMES {
        assert!(
            critical_jobs.contains(&expected_crit),
            "missing critical job {expected_crit}"
        );
    }
    assert!(critical_jobs.contains(&"SelfHeartbeat:Send"));

    // Exact 19 WorkerNotifications jobs
    let notif_jobs: Vec<&str> = core
        .iter()
        .filter(|s| s.queue == QueueName::WorkerNotifications)
        .map(|s| s.name)
        .collect();
    assert_eq!(notif_jobs.len(), 19);
    for expected_notif in NOTIFICATION_CRON_JOB_NAMES {
        assert!(
            notif_jobs.contains(&expected_notif),
            "missing notification job {expected_notif}"
        );
    }

    // Exact 65 OwnerDispatched + 1 OwnerNotifications:Dispatch
    let dispatched_in_catalog: BTreeSet<&str> = core
        .iter()
        .filter(|s| matches!(s.kind, JobKind::OwnerDispatched))
        .map(|s| s.name)
        .collect();
    assert_eq!(
        dispatched_in_catalog.len(),
        DISPATCHED_OWNER_NOTIFICATION_JOB_COUNT
    );
    let dispatched_in_engine: BTreeSet<String> = all_owner_notification_jobs()
        .into_iter()
        .map(|j| j.job_name)
        .collect();
    assert_eq!(
        dispatched_in_catalog
            .iter()
            .map(|s| (*s).to_string())
            .collect::<BTreeSet<_>>(),
        dispatched_in_engine
    );
    assert!(find_job_spec(OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME, false).is_some());

    // Exact 1 BasicCron: ServerAlerts:Standby
    let basic_jobs: Vec<&str> = core
        .iter()
        .filter(|s| matches!(s.kind, JobKind::BasicLocalCron { .. }))
        .map(|s| s.name)
        .collect();
    assert_eq!(basic_jobs, vec!["ServerAlerts:Standby"]);

    // Enterprise specs live under ee/Rust/ou-ee (#13991), never in Community's core catalog.
    assert!(find_job_spec("Backup:RunBackups", false).is_none());
    assert!(find_job_spec("Backup:RunBackups", true).is_none());
    assert!(!jobs_in_domain(JobDomain::SecurityCases, false).is_empty());
    assert!(jobs_in_domain(JobDomain::EnterpriseBilling, false).is_empty());
    assert!(jobs_in_domain(JobDomain::EnterpriseBilling, true).is_empty());

    // None of the 19 scheduled EE placeholder job names collide with the core catalog.
    for name in ENTERPRISE_OWNED_SCHEDULED_JOB_NAMES {
        assert!(
            !seen_names.contains(name),
            "EE job {name} unexpectedly exists in Community catalog"
        );
    }

    Ok(())
}

#[tokio::test]
async fn owner_notifications_single_sql_probe_dispatch_dedup_product_gate_and_chunking(
) -> Result<(), Box<dyn std::error::Error>> {
    ou_testkit::trace_everything();

    let all_owner_jobs = all_owner_notification_jobs();
    assert_eq!(
        all_owner_jobs.len(),
        DISPATCHED_OWNER_NOTIFICATION_JOB_COUNT
    );
    assert_eq!(
        all_owner_jobs
            .iter()
            .filter(|j| j.registration_kind == OwnerJobRegistrationKind::ExplicitRunCron)
            .count(),
        EXPLICIT_RUN_CRON_OWNER_JOB_COUNT
    );
    assert_eq!(
        all_owner_jobs
            .iter()
            .filter(|j| j.registration_kind == OwnerJobRegistrationKind::ResourceOwnersAdded)
            .count(),
        RESOURCE_OWNERS_ADDED_JOB_COUNT
    );

    let now = Utc
        .with_ymd_and_hms(2026, 12, 3, 10, 15, 30)
        .single()
        .ok_or("now")?;
    let probe = build_owner_notification_probe(&all_owner_jobs, now);

    // Verify single SQL UNION ALL probe structure and parameter binding completeness
    let expected_table_probes: usize = all_owner_jobs.iter().map(|j| j.probes.len()).sum();
    assert_eq!(probe.source_jobs.len(), expected_table_probes);
    assert!(probe.sql.contains("\"OwnerNotificationDelivery\""));
    assert!(probe.sql.contains("\"status\" = 'Pending'"));
    assert!(probe.sql.contains("\"feedStatus\" = 'Pending'"));
    assert!(probe.sql.contains("\nUNION ALL\n"));
    assert!(probe.sql.contains("\"pending\".\"deletedAt\" IS NULL"));
    for param_idx in 1..=probe.parameters.len() {
        assert!(
            probe.sql.contains(&format!("${param_idx}::timestamptz")),
            "missing bound parameter ${param_idx}"
        );
    }

    // 1. Idle install: 0 pending tables & 0 incomplete kinds -> dispatches 0 jobs
    let runner = Arc::new(InMemoryOwnerProbeRunner::new());
    let gate = Arc::new(InMemoryProductGate::new());
    let queue_backend = Arc::new(InMemoryQueueBackend::new());
    let enqueuer =
        QueueBackendOwnerEnqueuer::new(Arc::clone(&queue_backend) as Arc<dyn WorkerQueueBackend>);
    assert!(format!("{enqueuer:?}").contains("QueueBackendOwnerEnqueuer"));

    let dispatcher = OwnerNotificationDispatcher::new(
        all_owner_jobs.clone(),
        Arc::clone(&runner) as Arc<dyn OwnerProbeRunner>,
        Arc::clone(&gate) as Arc<dyn ou_workers::owner_dispatch::OwnerProductGate>,
    );
    assert_eq!(dispatcher.jobs().len(), 65);
    assert!(format!("{dispatcher:?}").contains("OwnerNotificationDispatcher"));

    let idle = dispatcher.dispatch(now, &enqueuer).await?;
    assert!(idle.dispatched_jobs.is_empty());
    assert_eq!(idle.newly_enqueued, 0);
    assert_eq!(idle.batch_count, 0);
    assert!(!idle.fell_back_to_all);
    assert!(runner.last_sql().is_some());

    // 2. Pending table rows + incomplete OwnerNotificationDelivery kind + product gate
    runner.mark_table_pending("IncidentOwnerUser");
    runner.mark_table_pending("MonitorStatusTimeline");
    runner.mark_table_pending("HostOwnerTeam");
    runner.mark_table_pending("DockerHostOwnerUser");
    runner.mark_kind_pending(OwnerNotificationKind::IncidentPublicNotePosted);
    // Turn off HostOwnerUser product -> HostOwner job skipped
    gate.set_off("HostOwnerUser");
    // Fail gate for DockerHostOwnerUser -> fail-open so DockerHostOwner still runs!
    gate.set_fail("DockerHostOwnerUser");

    let active = dispatcher.dispatch(now, &enqueuer).await?;
    assert_eq!(
        active.dispatched_jobs,
        vec![
            "IncidentOwner:SendsNotePostedEmail".to_string(),
            "IncidentOwner:SendOwnerAddedEmail".to_string(),
            "MonitorOwner:SendStatusChangeEmail".to_string(),
            "DockerHostOwner:SendOwnerAddedNotification".to_string(),
        ]
    );
    assert_eq!(active.newly_enqueued, 4);
    assert_eq!(active.batch_count, 1);

    // Check enqueued rows carry exact idempotency_key and high LIFO priority
    let queued_worker = queue_backend.jobs_in_queue(QueueName::Worker);
    assert_eq!(queued_worker.len(), 4);
    for row in &queued_worker {
        assert_eq!(row.priority, OWNER_NOTIFICATION_LIFO_PRIORITY);
        let name = row
            .payload
            .get("jobName")
            .and_then(|v| v.as_str())
            .ok_or("jobName")?;
        assert_eq!(
            row.idempotency_key.as_deref(),
            Some(owner_notification_run_key(name).as_str())
        );
    }

    // 3. Running dispatch again while jobs are still queued deduplicates cleanly!
    let deduped = dispatcher.dispatch(now, &enqueuer).await?;
    assert_eq!(deduped.dispatched_jobs.len(), 4);
    assert_eq!(deduped.newly_enqueued, 0);

    // 4. Probe DB failure -> fails open and dispatches ALL non-off jobs (64 of 65 since Host is off)
    runner.clear_table_pending("IncidentOwnerUser");
    runner.clear_kind_pending(OwnerNotificationKind::IncidentPublicNotePosted);
    runner.set_fail_probe(true);
    let fallback = dispatcher.dispatch(now, &enqueuer).await?;
    assert!(fallback.fell_back_to_all);
    assert_eq!(fallback.dispatched_jobs.len(), 64);

    // 5. Empty job list returns empty cleanly
    let empty_disp = OwnerNotificationDispatcher::new(
        Vec::new(),
        Arc::clone(&runner) as Arc<dyn OwnerProbeRunner>,
        Arc::new(ou_workers::owner_dispatch::AllProductsEnabledGate),
    );
    assert!(empty_disp
        .dispatch(now, &enqueuer)
        .await?
        .dispatched_jobs
        .is_empty());

    // 6. Bulk chunking (> MAX_JOBS_PER_BULK_ADD = 1000 splits into 2 batches)
    let many_jobs: Vec<DispatchedOwnerNotificationJob> = (0..1005)
        .map(|i| DispatchedOwnerNotificationJob {
            job_name: format!("BulkOwner:Job{i}"),
            queue_name: QueueName::Worker,
            registration_kind: OwnerJobRegistrationKind::ExplicitRunCron,
            kinds: vec![OwnerNotificationKind::IncidentCreated],
            probes: vec![OwnerTableProbe {
                table_name: "BulkTable",
                predicate: OwnerTablePredicate::BoolColumnFalse {
                    column: "isOwnerNotified",
                },
            }],
            product_gate_table: None,
        })
        .collect();
    let bulk_runner = Arc::new(InMemoryOwnerProbeRunner::new());
    bulk_runner.mark_table_pending("BulkTable");
    let bulk_disp = OwnerNotificationDispatcher::new(
        many_jobs,
        bulk_runner,
        Arc::new(ou_workers::owner_dispatch::AllProductsEnabledGate),
    );
    let bulk_queue = Arc::new(InMemoryQueueBackend::new());
    let bulk_enq = QueueBackendOwnerEnqueuer::new(bulk_queue);
    let bulk_out = bulk_disp.dispatch(now, &bulk_enq).await?;
    assert_eq!(bulk_out.dispatched_jobs.len(), 1005);
    assert_eq!(bulk_out.newly_enqueued, 1005);
    assert_eq!(bulk_out.batch_count, 2);
    assert!(bulk_out.dispatched_jobs.len() > MAX_JOBS_PER_BULK_ADD);

    // 7. Exercise PgOwnerProbeRunner error path via lazy pool to closed port
    let pg_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/oneuptime")?;
    let pg_probe = PgOwnerProbeRunner::new(pg_pool);
    assert!(pg_probe.run_probe(&probe).await.is_err());

    Ok(())
}

#[tokio::test]
async fn worker_runtime_end_to_end_keda_metrics_audit_retention_and_rolling_upgrade(
) -> Result<(), Box<dyn std::error::Error>> {
    ou_testkit::trace_everything();

    // 1. Setup runtime with in-memory backends (Community Edition first)
    let env = EnvSource::from_pairs([
        ("APP_ROLE", "worker"),
        ("APP_VERSION", "18.7.0"),
        ("WORKER_QUEUES", "all"),
        ("WORKER_CRON_STAGGER_ENABLED", "true"),
        ("ONEUPTIME_EDITION", "community"),
    ]);
    let cfg = WorkerConfig::from_env(&env);
    let queue_backend = Arc::new(InMemoryQueueBackend::new());
    let lease_store = Arc::new(InMemoryCronLeaseStore::new());
    let cache = Arc::new(LocalCacheBackend::new(10_000));
    let process_registry = Arc::new(InMemoryProcessRegistry::new());
    let run_recorder = Arc::new(InMemoryRunRecorder::new());
    let probe_runner = Arc::new(InMemoryOwnerProbeRunner::new());
    let owner_dispatcher = Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::clone(
        &probe_runner,
    )
        as Arc<dyn OwnerProbeRunner>));

    // Seed dead-letter jobs on Worker and AuditLogWrite BEFORE init_catalog
    let worker_dlq_id =
        queue_backend.seed_dead_letter(QueueName::Worker, json!({"jobName": "Old"}), "err");
    let audit_dlq_id = queue_backend.seed_dead_letter(
        QueueName::AuditLogWrite,
        json!({"entries": [1, 2]}),
        "clickhouse down",
    );

    let runtime = Arc::new(WorkerRuntime::new(
        cfg,
        Arc::clone(&queue_backend) as Arc<dyn WorkerQueueBackend>,
        Arc::clone(&lease_store) as Arc<dyn ou_workers::execution::CronLeaseStore>,
        Arc::clone(&cache) as Arc<dyn CacheBackend>,
        Arc::clone(&process_registry) as Arc<dyn ProcessRegistry>,
        Arc::clone(&run_recorder) as Arc<dyn ou_workers::execution::ScheduledJobRunRecorder>,
        owner_dispatcher,
    ));
    assert!(format!("{runtime:?}").contains("WorkerRuntime"));

    let (mem_exec, mut exec_reg) = WorkerRuntime::default_in_memory_executors();
    // Register a domain override to cover DomainExecutorRegistry::register_domain
    exec_reg.register_domain(
        JobDomain::Slo,
        Arc::clone(&mem_exec) as Arc<dyn DomainJobExecutor>,
    );
    assert!(format!("{exec_reg:?}").contains("DomainExecutorRegistry"));

    let init_report = runtime.init_catalog(exec_reg).await?;
    assert!(
        format!("{:?}", runtime.dictionary().get_handler("Slo:EvaluateSlos"))
            .contains("CatalogJobHandler")
    );
    assert!(format!(
        "{:?}",
        runtime
            .dictionary()
            .get_handler(OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME)
    )
    .contains("CatalogJobHandler"));
    // The register's jobs that are not run are neither registered nor dispatched.
    assert_eq!(
        init_report.catalog.catalog_jobs_registered,
        CORE_JOB_COUNT - not_run_core_jobs(|_| true)
    );
    assert_eq!(
        init_report.catalog.dispatched_owner_jobs,
        65 - not_run_core_jobs(|spec| spec.kind == JobKind::OwnerDispatched)
    );
    assert_eq!(init_report.catalog.enterprise_placeholders, 20);
    assert!(!init_report.startup_jobs_enqueued.is_empty());
    assert!(init_report.startup_jobs_deduplicated.is_empty());

    // Second replica on the same cache deduplicates all runOnStartup jobs!
    let (_exec2, reg2) = WorkerRuntime::default_in_memory_executors();
    let init_report_2 = runtime.init_catalog(reg2).await?;
    assert!(init_report_2.startup_jobs_enqueued.is_empty());
    assert_eq!(
        init_report_2.startup_jobs_deduplicated.len(),
        init_report.startup_jobs_enqueued.len()
    );

    // Re-init with original mem_exec registry so subsequent assertions observe mem_exec
    let mut exec_reg_orig = ou_workers::catalog::DomainExecutorRegistry::new(
        Arc::clone(&mem_exec) as Arc<dyn DomainJobExecutor>
    );
    exec_reg_orig.register_domain(
        JobDomain::Slo,
        Arc::clone(&mem_exec) as Arc<dyn DomainJobExecutor>,
    );
    let _ = runtime.init_catalog(exec_reg_orig).await?;

    // AuditLogWrite keeps failed jobs on startup; Worker purged its dead letter!
    assert_eq!(
        init_report.startup_failed_purged.get(&QueueName::Worker),
        Some(&1)
    );
    assert_eq!(
        init_report
            .startup_failed_purged
            .get(&QueueName::AuditLogWrite),
        Some(&0)
    );
    assert!(queue_backend.get_job(worker_dlq_id).is_none());
    assert!(queue_backend.get_job(audit_dlq_id).is_some());

    // Boot gate is closed -> process_next_job refuses to pull!
    assert!(matches!(
        runtime.process_next_job(QueueName::Worker).await,
        Err(WorkerError::BootGateClosed)
    ));

    // Open boot gate
    let boot_status = runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;
    assert!(boot_status.workers_gate_open);
    assert!(runtime.boot_coordinator().is_gate_open());

    // Drain startup jobs on Worker
    while runtime.process_next_job(QueueName::Worker).await?.is_some() {}

    // 2. End-to-end OwnerNotifications:Dispatch -> enqueues pending owner job -> executes it!
    probe_runner.mark_table_pending("MonitorOwnerUser");
    runtime
        .enqueue_named_job(NamedJobRequest::scheduled(
            QueueName::Worker,
            OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
        ))
        .await?;
    let disp_out = runtime.process_next_job(QueueName::Worker).await?;
    assert!(matches!(
        disp_out,
        Some(JobProcessOutcome::Scheduled {
            outcome: ScheduledJobOutcome::Success,
            ..
        })
    ));
    let owner_out = runtime.process_next_job(QueueName::Worker).await?;
    assert!(matches!(
        owner_out,
        Some(JobProcessOutcome::Scheduled {
            ref job_name,
            outcome: ScheduledJobOutcome::Success,
            ..
        }) if job_name == "MonitorOwner:SendOwnerAddedEmail"
    ));
    assert_eq!(
        mem_exec.execution_count("MonitorOwner:SendOwnerAddedEmail"),
        1
    );

    // 3. Legacy schedule retirement when an owner-dispatched job arrives as scheduled run
    process_registry.register_existing_schedule(
        QueueName::Worker,
        "MonitorOwner:SendOwnerAddedEmail",
        1,
    );
    runtime
        .enqueue_named_job(NamedJobRequest::scheduled(
            QueueName::Worker,
            "MonitorOwner:SendOwnerAddedEmail",
        ))
        .await?;
    let retired_legacy = runtime.process_next_job(QueueName::Worker).await?;
    assert!(matches!(
        retired_legacy,
        Some(JobProcessOutcome::Scheduled {
            legacy_schedules_retired: 1,
            ..
        })
    ));

    // 4. Community placeholder for EE job succeeds cleanly without failing
    runtime
        .enqueue_named_job(NamedJobRequest::scheduled(
            QueueName::Worker,
            "Backup:RunBackups",
        ))
        .await?;
    assert!(matches!(
        runtime.process_next_job(QueueName::Worker).await?,
        Some(JobProcessOutcome::OneOff {
            succeeded: true,
            ..
        })
    ));

    // 5. Known scheduled job failure + partial report + one-off failure & retry
    mem_exec.fail_job("Slo:EvaluateSlos", "clickhouse busy");
    runtime
        .enqueue_named_job(NamedJobRequest::scheduled(
            QueueName::Worker,
            "Slo:EvaluateSlos",
        ))
        .await?;
    assert!(matches!(
        runtime.process_next_job(QueueName::Worker).await?,
        Some(JobProcessOutcome::Scheduled {
            outcome: ScheduledJobOutcome::Failed,
            nack: Some(NackOutcome::DeadLettered),
            ..
        })
    ));

    mem_exec.record_partial_failure_for("Host:CleanupStaleHosts", "hosts", 2, 8, "throttled");
    runtime
        .enqueue_named_job(NamedJobRequest::scheduled(
            QueueName::Worker,
            "Host:CleanupStaleHosts",
        ))
        .await?;
    assert!(matches!(
        runtime.process_next_job(QueueName::Worker).await?,
        Some(JobProcessOutcome::Scheduled {
            outcome: ScheduledJobOutcome::Failed,
            ..
        })
    ));

    // Known one-off job on MonitorIngest (3 attempts -> retries then dead-letters)
    mem_exec.fail_job("MonitorStatusTimeline:FollowUpStatusChanges", "transient");
    let one_off_id = runtime
        .enqueue_named_job(NamedJobRequest::one_off(
            QueueName::MonitorIngest,
            "MonitorStatusTimeline:FollowUpStatusChanges",
            json!({"monitorId": "m-1"}),
        ))
        .await?
        .ok_or("one_off_id")?;
    assert!(matches!(
        runtime.process_next_job(QueueName::MonitorIngest).await?,
        Some(JobProcessOutcome::OneOff {
            succeeded: false,
            nack: Some(NackOutcome::ScheduledRetry { .. }),
            ..
        })
    ));
    assert_eq!(
        queue_backend.get_job(one_off_id).map(|j| j.status),
        Some(InMemoryJobStatus::Queued)
    );

    // 6. Unknown job rolling-upgrade paths via WorkerRuntime::process_next_job:
    // a run a server of another release schedules goes back to the queue for
    // it, as a job queued once does, rather than being skipped.
    process_registry
        .claim_schedule(
            QueueName::Worker,
            "Future:ClaimedCron",
            "18.9.0",
            Duration::from_secs(60),
        )
        .await?;
    runtime
        .enqueue_named_job(NamedJobRequest::scheduled(
            QueueName::Worker,
            "Future:ClaimedCron",
        ))
        .await?;
    assert!(matches!(
        runtime.process_next_job(QueueName::Worker).await?,
        Some(JobProcessOutcome::Unknown {
            action: UnknownJobAction::DelayedForOtherReplica { .. },
            ..
        })
    ));

    // A run of a schedule no server claims is retired, and its job done
    // with, as Node retires an orphaned schedule.
    let orphan_id = runtime
        .enqueue_named_job(NamedJobRequest::scheduled(
            QueueName::Worker,
            "Gone:OrphanCron",
        ))
        .await?
        .ok_or("orphan_id")?;
    assert!(matches!(
        runtime.process_next_job(QueueName::Worker).await?,
        Some(JobProcessOutcome::Unknown {
            action: UnknownJobAction::RetiredOrphanSchedule { removed_count: 0 },
            ..
        })
    ));
    assert_eq!(
        queue_backend.get_job(orphan_id).map(|j| j.status),
        Some(InMemoryJobStatus::Completed)
    );

    // Unknown one-off job delayed for newer replica (does NOT consume attempt!)
    let delayed_id = runtime
        .enqueue_named_job(NamedJobRequest::one_off(
            QueueName::Worker,
            "Future:DataJob",
            json!({"id": 1}),
        ))
        .await?
        .ok_or("delayed_id")?;
    assert!(matches!(
        runtime.process_next_job(QueueName::Worker).await?,
        Some(JobProcessOutcome::Unknown {
            action: UnknownJobAction::DelayedForOtherReplica { .. },
            ..
        })
    ));
    assert_eq!(
        queue_backend.get_job(delayed_id).map(|j| j.attempts),
        Some(0)
    );

    // Unknown one-off job past 30m budget -> FailedUnrecoverable -> dead-lettered
    let mut expired_req = NamedJobRequest::one_off(QueueName::Worker, "Ancient:DataJob", json!({}));
    expired_req.due_at = Some(Utc::now() - ChronoDuration::minutes(35));
    runtime.enqueue_named_job(expired_req).await?;
    assert!(matches!(
        runtime.process_next_job(QueueName::Worker).await?,
        Some(JobProcessOutcome::Unknown {
            action: UnknownJobAction::FailedUnrecoverable { .. },
            ..
        })
    ));

    // 7. KEDA HTTP Metrics Router (GET /worker/metrics/queue-size & GET /metrics/queue-size)
    // Enqueue 1 waiting on WorkerCritical, 1 delayed on WorkerCritical, 1 waiting on Telemetry,
    // and claim 1 active (running) on WorkerCritical -> active MUST be excluded from queueSize!
    let active_id = queue_backend
        .enqueue(&EnqueueJob::new(
            "WorkerCritical",
            json!({"jobName": "active"}),
        ))
        .await?
        .ok_or("active_id")?;
    let _claimed_active = queue_backend
        .claim_next(
            QueueName::WorkerCritical,
            "other-worker",
            Duration::from_secs(60),
        )
        .await?
        .ok_or("claimed_active")?;

    let _waiting_crit = queue_backend
        .enqueue(&EnqueueJob::new(
            "WorkerCritical",
            json!({"jobName": "wait"}),
        ))
        .await?;
    let mut delayed_crit = EnqueueJob::new("WorkerCritical", json!({"jobName": "delayed"}));
    delayed_crit.delay = Duration::from_secs(60);
    let _ = queue_backend.enqueue(&delayed_crit).await?;
    let _waiting_tel = queue_backend
        .enqueue(&EnqueueJob::new("Telemetry", json!({"batch": 1})))
        .await?;

    // Check active excluded: the handed-back run and delayed_id (Worker) + one_off_id (MonitorIngest retry) + waiting_crit + delayed_crit + waiting_tel = 6
    let expected_total = runtime.queue_backlog_size().await?;
    assert_eq!(expected_total, 6);

    let router = runtime.metrics_router();
    for path in ["/worker/metrics/queue-size", "/metrics/queue-size"] {
        let resp = router
            .clone()
            .oneshot(Request::builder().uri(path).body(Body::empty())?)
            .await?;
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = resp.into_body().collect().await?.to_bytes();
        let parsed: QueueSizeResponse = serde_json::from_slice(&bytes)?;
        assert_eq!(parsed.queue_size, expected_total, "path={path}");
    }

    // While ClickHouse pushes back (Node's key in the cache), the Telemetry
    // queue is left out of the KEDA backlog.
    cache
        .set(
            ou_workers::TELEMETRY_INSERT_BACKPRESSURE_KEY,
            "1765584000000".to_string(),
            Duration::from_secs(120),
        )
        .await?;
    assert_eq!(runtime.queue_backlog_size().await?, expected_total - 1);
    cache
        .delete(ou_workers::TELEMETRY_INSERT_BACKPRESSURE_KEY)
        .await?;
    assert_eq!(runtime.queue_backlog_size().await?, expected_total);

    // Backend error returns HTTP 500 cleanly
    queue_backend.set_fail_backlog_reads(true);
    let err_resp = router
        .oneshot(
            Request::builder()
                .uri("/metrics/queue-size")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(err_resp.status(), StatusCode::INTERNAL_SERVER_ERROR);
    // Node's last-resort answer, which keeps the queue's error in the log.
    let bytes = err_resp.into_body().collect().await?.to_bytes();
    let answer: serde_json::Value = serde_json::from_slice(&bytes)?;
    assert_eq!(
        answer,
        serde_json::json!({ "error": "The server ran into a problem it could not explain, so this did not finish. Try again in a moment." })
    );
    queue_backend.set_fail_backlog_reads(false);

    // Verify InMemoryDomainExecutor cooperative deadline stop & executed_jobs log
    let done_dl = ou_workers::execution::JobDeadline::none();
    done_dl.end(ou_workers::execution::DeadlineReason::Timeout(
        "early stop".to_string(),
    ));
    let slo_spec = find_job_spec("Slo:EvaluateSlos", false).ok_or("slo_spec")?;
    let stop_res = mem_exec
        .execute(
            slo_spec,
            &ou_workers::cron::WorkerJobContext::new(
                slo_spec.name,
                QueueName::Worker,
                json!({}),
                done_dl,
            ),
        )
        .await?;
    assert_eq!(stop_res.records_processed, 0);
    assert!(!mem_exec.executed_jobs().is_empty());

    // Verify InMemoryQueueBackend edge cases (missing/wrong worker ack/nack/move_to_delayed, retry reclaim)
    assert!(!queue_backend.ack(999_999, "nobody").await?);
    assert!(queue_backend
        .nack(999_999, "nobody", "err", Duration::ZERO, Duration::ZERO)
        .await
        .is_err());
    assert!(
        !queue_backend
            .move_to_delayed(999_999, "nobody", Duration::from_secs(5))
            .await?
    );
    let mut multi_try = EnqueueJob::new("MonitorIngest", json!({"jobName": "reclaim-retry"}));
    multi_try.max_attempts = 3;
    let reclaim_retry_id = queue_backend.enqueue(&multi_try).await?.ok_or("rr")?;
    let _c_rr = queue_backend
        .claim_next(QueueName::MonitorIngest, "dead-w", Duration::from_secs(60))
        .await?;
    assert!(!queue_backend.ack(reclaim_retry_id, "wrong-worker").await?);
    assert!(queue_backend
        .nack(
            reclaim_retry_id,
            "wrong-worker",
            "e",
            Duration::ZERO,
            Duration::ZERO
        )
        .await
        .is_err());
    assert!(
        !queue_backend
            .move_to_delayed(reclaim_retry_id, "wrong-worker", Duration::from_secs(5))
            .await?
    );
    queue_backend.expire_lease_now(reclaim_retry_id);
    assert_eq!(
        queue_backend
            .reclaim_expired_leases(QueueName::MonitorIngest)
            .await?,
        1
    );
    assert_eq!(
        queue_backend.get_job(reclaim_retry_id).map(|r| r.status),
        Some(InMemoryJobStatus::Queued)
    );

    // Crash recovery: expire active_id lease and reclaim it (exhausted max_attempts -> DLQ)
    queue_backend.expire_lease_now(active_id);
    assert_eq!(
        queue_backend
            .reclaim_expired_leases(QueueName::WorkerCritical)
            .await?,
        1
    );
    assert!(!queue_backend.dead_letters().is_empty());

    // Start & cleanly shut down ServerAlerts:Standby BasicCron
    let standby_store = Arc::new(InMemoryServerAlertsCheckStore::new());
    runtime.start_server_alerts_standby(
        standby_store,
        Utc::now() - ChronoDuration::minutes(10),
        || async { Ok(()) },
    )?;
    // Not while the register says the standby is not run.
    assert_eq!(
        runtime.basic_cron().run_now("ServerAlerts:Standby").await,
        !is_not_run("ServerAlerts:Standby")
    );
    runtime.basic_cron().shutdown_all();

    // 8. Enterprise-enabled WorkerRuntime::in_memory smoke check with injected extra specs
    static EXTRA_TEST_SPECS: [JobSpec; 1] = [JobSpec {
        name: "TestEnterprise:SampleJob",
        domain: JobDomain::EnterpriseAudit,
        kind: JobKind::OneOff,
        queue: QueueName::Worker,
        timeout_ms: 60_000,
        allow_overlap: false,
        is_enterprise: true,
    }];
    let ee_env = EnvSource::from_pairs([
        ("ONEUPTIME_EDITION", "enterprise"),
        ("APP_ROLE", "critical-worker"),
    ]);
    let ee_rt = WorkerRuntime::in_memory(WorkerConfig::from_env(&ee_env));
    assert!(ee_rt.config().ee_enabled);
    assert_eq!(ee_rt.dictionary().handler_count(), 0);
    let (_ee_exec, mut ee_reg) = WorkerRuntime::default_in_memory_executors();
    ee_reg.register_extra_jobs(&EXTRA_TEST_SPECS);
    let ee_init = ee_rt.init_catalog(ee_reg).await?;
    assert_eq!(
        ee_init.catalog.catalog_jobs_registered,
        CORE_JOB_COUNT + EXTRA_TEST_SPECS.len() - not_run_core_jobs(|_| true)
    );
    assert_eq!(ee_init.catalog.enterprise_placeholders, 0);
    // critical-worker only schedules the 20 WorkerCritical crons, but those not run!
    assert_eq!(
        ee_rt.dictionary().active_schedules().len(),
        20 - not_run_core_jobs(|spec| spec.queue == QueueName::WorkerCritical)
    );
    // Excluded queue returns Ok(None) once booted
    ee_rt.boot(true, true, &NoopBootMigrationHooks, &[]).await?;
    assert_eq!(ee_rt.process_next_job(QueueName::Worker).await?, None);
    let _ = (
        ee_rt.queue_backend(),
        ee_rt.lease_store(),
        ee_rt.process_registry(),
        ee_rt.owner_dispatcher(),
    );

    // Exercise PgQueueBackend methods cleanly against closed port (AuditLogWrite keeps failed returns Ok(0)!)
    let pg_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/oneuptime")?;
    let pg_q = PgQueueBackend::new(pg_pool);
    assert_eq!(
        pg_q.purge_startup_failed_jobs(QueueName::AuditLogWrite)
            .await?,
        0
    );
    assert!(pg_q
        .purge_startup_failed_jobs(QueueName::Worker)
        .await
        .is_err());
    assert!(pg_q.ensure_schema().await.is_err());
    assert!(pg_q
        .enqueue(&EnqueueJob::new("Worker", json!({})))
        .await
        .is_err());
    assert!(pg_q
        .claim_next(QueueName::Worker, "w", Duration::from_secs(5))
        .await
        .is_err());
    assert!(pg_q.ack(1, "w").await.is_err());
    assert!(pg_q
        .nack(
            1,
            "w",
            "err",
            Duration::from_secs(1),
            Duration::from_secs(5)
        )
        .await
        .is_err());
    assert!(pg_q
        .move_to_delayed(1, "w", Duration::from_secs(5))
        .await
        .is_err());
    assert!(pg_q.backlog_size(QueueName::Worker).await.is_err());
    assert!(pg_q
        .reclaim_expired_leases(QueueName::Worker)
        .await
        .is_err());

    Ok(())
}

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A probe runner whose rows name sources the probe never had.
#[derive(Debug)]
struct StrayRows;

#[async_trait::async_trait]
impl OwnerProbeRunner for StrayRows {
    async fn run_probe(
        &self,
        _probe: &ou_workers::owner_dispatch::OwnerNotificationProbe,
    ) -> Result<
        Vec<ou_workers::owner_dispatch::OwnerProbeRow>,
        ou_workers::owner_dispatch::OwnerDispatchError,
    > {
        use ou_workers::owner_dispatch::OwnerProbeRow;
        Ok(vec![
            OwnerProbeRow {
                source: Some(-1),
                kind: None,
            },
            OwnerProbeRow {
                source: Some(1_000_000),
                kind: None,
            },
            OwnerProbeRow {
                source: None,
                kind: Some(
                    OwnerNotificationKind::MonitorStatusChanged
                        .as_str()
                        .to_string(),
                ),
            },
        ])
    }
}

#[tokio::test]
async fn rows_naming_no_probed_table_dispatch_nothing() -> TestResult {
    let dispatcher = OwnerNotificationDispatcher::with_default_jobs(Arc::new(StrayRows));
    let queue = Arc::new(InMemoryQueueBackend::new());
    let enqueuer =
        QueueBackendOwnerEnqueuer::new(Arc::clone(&queue) as Arc<dyn WorkerQueueBackend>);
    let out = dispatcher.dispatch(Utc::now(), &enqueuer).await?;
    assert!(!out.fell_back_to_all);
    assert_eq!(
        out.dispatched_jobs,
        ["MonitorOwner:SendStatusChangeEmail".to_string()]
    );
    Ok(())
}

/// With every product on (the default gate), a product's owner job runs.
#[tokio::test]
async fn the_default_gate_lets_every_products_owner_job_run() -> TestResult {
    let runner = Arc::new(InMemoryOwnerProbeRunner::new());
    runner.mark_table_pending("DataAssetOwnerUser");
    let dispatcher = OwnerNotificationDispatcher::with_default_jobs(
        Arc::clone(&runner) as Arc<dyn OwnerProbeRunner>
    );
    let queue = Arc::new(InMemoryQueueBackend::new());
    let enqueuer =
        QueueBackendOwnerEnqueuer::new(Arc::clone(&queue) as Arc<dyn WorkerQueueBackend>);
    let out = dispatcher.dispatch(Utc::now(), &enqueuer).await?;
    assert_eq!(out.dispatched_jobs.len(), 1);
    assert!(out.dispatched_jobs[0].starts_with("DataAssetOwner:"));
    Ok(())
}

fn worker_config(pairs: &[(&str, &str)]) -> WorkerConfig {
    let mut all = vec![("APP_VERSION", "18.7.0"), ("WORKER_QUEUES", "all")];
    all.extend_from_slice(pairs);
    WorkerConfig::from_env(&EnvSource::from_pairs(all))
}

fn dispatch_context() -> ou_workers::cron::WorkerJobContext {
    ou_workers::cron::WorkerJobContext::new(
        OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME,
        QueueName::Worker,
        json!({}),
        ou_workers::execution::JobDeadline::none(),
    )
}

/// An API pod (`DISABLE_QUEUE_WORKERS=true`) registers the catalog without
/// touching its queues, and OwnerNotifications:Dispatch fails its run when
/// the jobs it found cannot be queued.
#[tokio::test]
async fn the_dispatch_job_fails_when_its_jobs_cannot_be_queued() -> TestResult {
    let unreachable = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/oneuptime")?;
    let runner = Arc::new(InMemoryOwnerProbeRunner::new());
    runner.mark_table_pending("MonitorOwnerUser");
    let runtime = WorkerRuntime::new(
        worker_config(&[("DISABLE_QUEUE_WORKERS", "true")]),
        Arc::new(PgQueueBackend::new(unreachable)),
        Arc::new(InMemoryCronLeaseStore::new()),
        Arc::new(LocalCacheBackend::new(100)),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(
            Arc::clone(&runner) as Arc<dyn OwnerProbeRunner>,
        )),
    );
    let (_executor, executors) = WorkerRuntime::default_in_memory_executors();
    let report = runtime.init_catalog(executors).await?;
    assert!(
        report.startup_failed_purged.is_empty(),
        "no queue was touched"
    );
    assert!(report.startup_jobs_enqueued.is_empty());

    let handler = runtime
        .dictionary()
        .get_handler(OWNER_NOTIFICATIONS_DISPATCH_JOB_NAME)
        .ok_or("the dispatch job is registered")?;
    match handler.run(dispatch_context()).await {
        Err(ou_workers::cron::HandlerError::Failed(message)) => {
            assert!(
                message.starts_with("owner notification enqueue failed:"),
                "{message}"
            );
        }
        other => return Err(format!("expected the run to fail, got {other:?}").into()),
    }
    Ok(())
}

/// Schedules are claimed for rolling upgrades only on the queues whose
/// schedules are claimed (Worker, WorkerCritical, WorkerNotifications).
#[tokio::test]
async fn only_schedule_claimed_queues_get_their_schedules_claimed() -> TestResult {
    let config = worker_config(&[]);
    let worker_queues = config.worker_queues.clone();
    let runtime = WorkerRuntime::in_memory(config);
    let mut options = ou_workers::cron::CronOptions::new("*/5 * * * *");
    options.queue_name = Some(QueueName::Workflow);
    let _ = runtime.dictionary().register_cron(
        "Workflow:OwnSchedule",
        options,
        ou_workers::cron::FnJobHandler::new("own", |_| async { Ok(()) }),
        false,
        &worker_queues,
        false,
    );
    let (_executor, executors) = WorkerRuntime::default_in_memory_executors();
    let _ = runtime.init_catalog(executors).await?;

    let registry = runtime.process_registry();
    assert_eq!(
        registry
            .get_schedule_claim(QueueName::Workflow, "Workflow:OwnSchedule")
            .await?,
        None
    );
    assert_eq!(
        registry
            .get_schedule_claim(QueueName::Worker, "Slo:EvaluateSlos")
            .await?,
        Some("18.7.0".to_string())
    );
    Ok(())
}

/// A server with no executors schedules none of the catalog's jobs, not even
/// OwnerNotifications:Dispatch, and lists them all as unported.
#[tokio::test]
async fn a_server_with_no_executors_schedules_none_of_the_catalog() -> TestResult {
    let runtime = WorkerRuntime::in_memory(worker_config(&[]));
    let report = runtime
        .init_catalog(ou_workers::catalog::DomainExecutorRegistry::ported_only())
        .await?;
    assert_eq!(report.catalog.catalog_jobs_registered, 0);
    assert_eq!(report.catalog.unported.len(), CORE_JOB_COUNT);
    assert!(runtime.dictionary().active_schedules().is_empty());
    assert_eq!(runtime.unported_jobs(), report.catalog.unported);
    Ok(())
}

/// A one-off job ends as failed when its report says so, or when it runs
/// past its time limit and grace; either way its queue job is failed.
#[tokio::test(start_paused = true)]
async fn a_one_off_job_fails_on_its_report_or_its_time_limit() -> TestResult {
    let mut config = worker_config(&[]);
    config.cron_lock.grace_duration = Duration::from_millis(10);
    let runtime = WorkerRuntime::in_memory(config);
    runtime.dictionary().register_handler(
        "Data:Reported",
        Some(60_000),
        ou_workers::cron::FnJobHandler::new("reported", |ctx| async move {
            ctx.report.failed("page 2 could not be written");
            Ok(())
        }),
    );
    runtime.dictionary().register_handler(
        "Data:Hangs",
        Some(10),
        ou_workers::cron::FnJobHandler::new("hangs", |_| async {
            tokio::time::sleep(Duration::from_secs(3600)).await;
            Ok(())
        }),
    );
    runtime
        .boot(true, true, &NoopBootMigrationHooks, &[])
        .await?;

    for job_name in ["Data:Reported", "Data:Hangs"] {
        runtime
            .enqueue_named_job(NamedJobRequest::one_off(
                QueueName::Worker,
                job_name,
                json!({}),
            ))
            .await?;
        match runtime.process_next_job(QueueName::Worker).await? {
            Some(JobProcessOutcome::OneOff {
                job_name: ran,
                succeeded,
                nack,
                ..
            }) => {
                assert_eq!(ran, job_name);
                assert!(!succeeded);
                assert!(nack.is_some());
            }
            other => return Err(format!("expected a one-off run, got {other:?}").into()),
        }
    }
    Ok(())
}

/// Expiring the lease of a job the backend does not hold changes nothing.
#[tokio::test]
async fn expiring_an_unknown_jobs_lease_changes_nothing() -> TestResult {
    let backend = InMemoryQueueBackend::new();
    let id = backend
        .enqueue(&EnqueueJob::new(
            QueueName::Worker.as_str(),
            json!({"jobName": "Job:A"}),
        ))
        .await?
        .ok_or("queued")?;
    backend.expire_lease_now(id + 1);
    assert!(backend.get_job(id + 1).is_none());
    assert_eq!(
        backend.get_job(id).map(|row| row.status),
        Some(InMemoryJobStatus::Queued)
    );
    Ok(())
}
