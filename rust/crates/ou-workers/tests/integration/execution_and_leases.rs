use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_workers::cron::{cron_time, FnJobHandler, HandlerError};
use ou_workers::execution::{
    execute_scheduled_job, handle_unknown_worker_job, retire_legacy_dispatched_schedule,
    startup_run_dedup_key, startup_run_window_ms, take_cron_lock, unknown_job_hand_back_delay,
    BootCoordinator, BootError, BootMigrationHooks, CronLeaseStore, CronLockConfig,
    CronLockTakeResult, CronRunReport, DeadlineReason, InMemoryCronLeaseStore,
    InMemoryProcessRegistry, InMemoryRunRecorder, JobDeadline, NoopBootMigrationHooks,
    PgCronLeaseStore, ProcessRegistry, ScheduledExecutionParams, ScheduledJobFailure,
    ScheduledJobOutcome, StartupDedupDecision, StartupMigration, StartupRunDeduplicator,
    UnknownJobAction, CRON_LOCK_KEEP_EVERY_MS, CRON_LOCK_LEASE_MS, JOB_DEADLINE_GRACE_MS,
    STARTUP_MIGRATION_ADVISORY_LOCK_ID, STARTUP_RUN_MAX_WINDOW_MS, STARTUP_RUN_MIN_WINDOW_MS,
};
use ou_workers::queues::QueueName;
use serde_json::json;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

#[tokio::test]
async fn job_deadline_propagation_and_cron_run_report_aggregation() {
    assert_eq!(CRON_LOCK_LEASE_MS, 60_000);
    assert_eq!(CRON_LOCK_KEEP_EVERY_MS, 15_000);
    assert_eq!(JOB_DEADLINE_GRACE_MS, 30_000);
    assert_eq!(
        STARTUP_MIGRATION_ADVISORY_LOCK_ID,
        8_029_466_109_966_647_298
    );

    // Unbounded deadline
    let none = JobDeadline::none();
    assert!(!none.has_passed());
    assert_eq!(none.ends_at(), None);
    assert_eq!(none.remaining_ms(Utc::now()), None);
    assert!(none.check().is_ok());

    // Bounded deadline + child propagation before & after end
    let parent = JobDeadline::with_timeout(Duration::from_secs(10));
    assert!(parent.remaining_ms(Utc::now()).is_some_and(|ms| ms > 0));
    let child_before = JobDeadline::child(&parent, None);
    assert_eq!(child_before.ends_at(), parent.ends_at());

    let cancel_wait = child_before.clone();
    let waiter = tokio::spawn(async move {
        cancel_wait.cancelled().await;
        cancel_wait.has_passed()
    });
    tokio::task::yield_now().await;

    parent.end(DeadlineReason::Timeout("limit hit".to_string()));
    // Second end() does not overwrite first reason
    parent.end(DeadlineReason::Shutdown("shutdown".to_string()));
    assert_eq!(
        parent.reason(),
        Some(DeadlineReason::Timeout("limit hit".to_string()))
    );
    assert_eq!(
        parent.reason().map(|r| r.to_string()),
        Some("limit hit".to_string())
    );
    assert!(matches!(waiter.await, Ok(true)));
    assert!(child_before.check().is_err());

    // Child created from already-ended parent starts ended immediately
    let child_after = JobDeadline::child(&parent, None);
    assert!(child_after.has_passed());
    child_after.cancelled().await;
    assert!(format!("{parent:?}").contains("JobDeadline"));

    // CronRunReport: empty -> None
    let r0 = CronRunReport::new();
    assert!(!r0.has_failed());
    assert_eq!(r0.into_failure(), None);
    assert!(format!("{r0:?}").contains("CronRunReport"));

    // Single direct failure (with >500 char truncation & empty message fallback)
    let r_empty = CronRunReport::new();
    r_empty.failed("   \nsecond line");
    assert_eq!(
        r_empty.into_failure().map(|e| e.message),
        Some("an error with no message".to_string())
    );

    let r_long = CronRunReport::new();
    r_long.failed(format!("{}\nstack", "x".repeat(600)));
    let long_msg = r_long.into_failure().map(|e| e.message).unwrap_or_default();
    assert_eq!(long_msg.len(), 503);
    assert!(long_msg.ends_with("..."));

    // Partial counts accumulate across pages under same `what`, preserving first error
    let r_partial = CronRunReport::new();
    r_partial.partial("monitors", 0, 50, None);
    r_partial.partial("monitors", 2, 48, Some("timeout page 2".to_string()));
    r_partial.partial("monitors", 1, 49, Some("later error ignored".to_string()));
    r_partial.partial("healthy", 0, 100, None);
    r_partial.partial("alerts", 1, 9, None);
    assert!(r_partial.has_failed());
    assert_eq!(
        r_partial.into_failure().map(|e| e.message),
        Some(
            "3 of 150 monitors failed, the first: timeout page 2; 1 of 10 alerts failed"
                .to_string()
        )
    );

    // Combined multiple direct failures + partial failure
    let r_combo = CronRunReport::new();
    r_combo.failed("step 1 exploded");
    r_combo.failed("step 2 exploded");
    r_combo.partial("projects", 2, 8, Some("db busy".to_string()));
    assert!(format!("{r_combo:?}").contains("failures: 2"));
    assert_eq!(
        r_combo.into_failure().map(|e| e.message),
        Some(
            "2 parts of the run failed, the first: step 1 exploded; 2 of 10 projects failed, the first: db busy"
                .to_string()
        )
    );

    // Single direct failure + partial failure
    let r_one_plus_part = CronRunReport::new();
    r_one_plus_part.failed("primary err");
    r_one_plus_part.partial("items", 1, 4, None);
    assert_eq!(
        r_one_plus_part.into_failure().map(|e| e.message),
        Some("primary err; 1 of 5 items failed".to_string())
    );
}

#[tokio::test]
async fn cron_lease_contention_renewal_loss_timeout_and_post_unlock_report(
) -> Result<(), Box<dyn std::error::Error>> {
    ou_testkit::trace_everything();

    let store = Arc::new(InMemoryCronLeaseStore::new());
    let recorder = Arc::new(InMemoryRunRecorder::new());
    // Renewed often, but held for longer than the test runs: a renewal that
    // comes late on a loaded machine does not lose the lock. Nothing here
    // waits for a lease to lapse; a test takes the lock away instead.
    let fast_lock = CronLockConfig {
        lease_duration: Duration::from_secs(60),
        renew_interval: Duration::from_millis(20),
        grace_duration: Duration::from_millis(40),
    };
    // A grace that a job stopping when asked stops within, however loaded
    // the machine is.
    let long_grace = CronLockConfig {
        grace_duration: Duration::from_secs(60),
        ..fast_lock
    };

    // 1. Contention: while worker-1 holds lease, worker-2 gets Skipped cleanly (no error!)
    assert!(
        store
            .try_acquire("Job:Exclusive", "worker-1", Duration::from_secs(5))
            .await?
    );
    let skipped = execute_scheduled_job(
        ScheduledExecutionParams {
            job_name: "Job:Exclusive".to_string(),
            queue: QueueName::Worker,
            payload: json!({}),
            attempt: 1,
            max_attempts: 1,
            timeout: Duration::from_secs(1),
            allow_overlap: false,
            owner_id: "worker-2".to_string(),
            lock_config: fast_lock,
            waits_for_its_turn: None,
        },
        FnJobHandler::new("never-runs", |_| async {
            Err(HandlerError::Failed("should not run".to_string()))
        }),
        Arc::clone(&store) as Arc<dyn CronLeaseStore>,
        Some(Arc::clone(&recorder) as Arc<dyn ou_workers::execution::ScheduledJobRunRecorder>),
    )
    .await?;
    assert_eq!(skipped.outcome, ScheduledJobOutcome::Skipped);
    // Skipped with nowhere to record it: still skipped, nothing fails.
    let skipped_unrecorded = execute_scheduled_job(
        ScheduledExecutionParams {
            job_name: "Job:Exclusive".to_string(),
            queue: QueueName::Worker,
            payload: json!({}),
            attempt: 1,
            max_attempts: 1,
            timeout: Duration::from_secs(1),
            allow_overlap: false,
            owner_id: "worker-3".to_string(),
            lock_config: fast_lock,
            waits_for_its_turn: None,
        },
        FnJobHandler::new("never-runs-either", |_| async {
            Err(HandlerError::Failed("should not run".to_string()))
        }),
        Arc::clone(&store) as Arc<dyn CronLeaseStore>,
        None,
    )
    .await?;
    assert_eq!(skipped_unrecorded.outcome, ScheduledJobOutcome::Skipped);
    assert!(store.release("Job:Exclusive", "worker-1").await?);
    assert!(!store.release("Job:Exclusive", "worker-1").await?);

    // 2. Active renewal while running + post-unlock CronRunReport failure propagation!
    let store_check = Arc::clone(&store);
    let res_report = execute_scheduled_job(
        ScheduledExecutionParams {
            job_name: "Job:PartialReport".to_string(),
            queue: QueueName::Worker,
            payload: json!({}),
            attempt: 1,
            max_attempts: 1,
            timeout: Duration::from_secs(60),
            allow_overlap: false,
            owner_id: "worker-a".to_string(),
            lock_config: fast_lock,
            waits_for_its_turn: None,
        },
        FnJobHandler::new("partial", move |ctx| {
            let s = Arc::clone(&store_check);
            async move {
                assert!(s.is_locked("Job:PartialReport"));
                // Runs until its lock has been renewed.
                while s.renewals_for("Job:PartialReport") == 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                ctx.report
                    .partial("pages", 1, 9, Some("page 3 failed".to_string()));
                Ok(())
            }
        }),
        Arc::clone(&store) as Arc<dyn CronLeaseStore>,
        Some(Arc::clone(&recorder) as Arc<dyn ou_workers::execution::ScheduledJobRunRecorder>),
    )
    .await;
    // Lease MUST already be released BEFORE report error surfaces!
    assert!(!store.is_locked("Job:PartialReport"));
    assert!(store.renewals_for("Job:PartialReport") >= 1);
    assert!(matches!(
        res_report,
        Err(ScheduledJobFailure {
            outcome: ScheduledJobOutcome::Failed,
            error: HandlerError::Failed(ref m),
        }) if m.contains("1 of 10 pages")
    ));

    // 3. Mid-run lease loss immediately calls deadline.end(LeaseLost)
    let lost_seen = Arc::new(AtomicBool::new(false));
    let lost_seen_c = Arc::clone(&lost_seen);
    let store_revoker = Arc::clone(&store);
    let lease_loss_res = execute_scheduled_job(
        ScheduledExecutionParams {
            job_name: "Job:LeaseLost".to_string(),
            queue: QueueName::Worker,
            payload: json!({}),
            attempt: 1,
            max_attempts: 1,
            timeout: Duration::from_secs(60),
            allow_overlap: false,
            owner_id: "worker-b".to_string(),
            lock_config: fast_lock,
            waits_for_its_turn: None,
        },
        FnJobHandler::new("lease-loss", move |ctx| {
            let s = Arc::clone(&store_revoker);
            let seen = Arc::clone(&lost_seen_c);
            async move {
                // Simulate another node stealing the lease mid-run
                s.force_steal("Job:LeaseLost", "worker-other", Duration::from_secs(5));
                ctx.deadline.cancelled().await;
                if matches!(ctx.deadline.reason(), Some(DeadlineReason::LeaseLost(_))) {
                    seen.store(true, Ordering::SeqCst);
                }
                Ok(())
            }
        }),
        Arc::clone(&store) as Arc<dyn CronLeaseStore>,
        Some(Arc::clone(&recorder) as Arc<dyn ou_workers::execution::ScheduledJobRunRecorder>),
    )
    .await?;
    assert!(lost_seen.load(Ordering::SeqCst));
    assert_eq!(lease_loss_res.outcome, ScheduledJobOutcome::Success);

    // 4. Cooperative deadline stop within grace -> ScheduledJobOutcome::Success!
    let coop_res = execute_scheduled_job(
        ScheduledExecutionParams {
            job_name: "Job:Cooperative".to_string(),
            queue: QueueName::Worker,
            payload: json!({}),
            attempt: 1,
            max_attempts: 1,
            timeout: Duration::from_millis(25),
            allow_overlap: false,
            owner_id: "worker-c".to_string(),
            lock_config: long_grace,
            waits_for_its_turn: None,
        },
        FnJobHandler::new("coop", |ctx| async move {
            ctx.deadline.cancelled().await;
            assert!(ctx.deadline.has_passed());
            Ok(())
        }),
        Arc::clone(&store) as Arc<dyn CronLeaseStore>,
        Some(Arc::clone(&recorder) as Arc<dyn ou_workers::execution::ScheduledJobRunRecorder>),
    )
    .await?;
    assert_eq!(coop_res.outcome, ScheduledJobOutcome::Success);

    // 5. Non-cooperative hang exceeding timeout + grace -> ScheduledJobOutcome::TimedOut!
    let timed_out_res = execute_scheduled_job(
        ScheduledExecutionParams {
            job_name: "Job:Hung".to_string(),
            queue: QueueName::Worker,
            payload: json!({}),
            attempt: 1,
            max_attempts: 1,
            timeout: Duration::from_millis(20),
            allow_overlap: false,
            owner_id: "worker-d".to_string(),
            lock_config: fast_lock,
            waits_for_its_turn: None,
        },
        FnJobHandler::new("hang", |_ctx| async move {
            std::future::pending::<()>().await;
            Ok(())
        }),
        Arc::clone(&store) as Arc<dyn CronLeaseStore>,
        Some(Arc::clone(&recorder) as Arc<dyn ou_workers::execution::ScheduledJobRunRecorder>),
    )
    .await;
    assert!(matches!(
        timed_out_res,
        Err(ScheduledJobFailure {
            outcome: ScheduledJobOutcome::TimedOut,
            error: HandlerError::Timeout(_),
        })
    ));
    assert!(!store.is_locked("Job:Hung"));

    // 6. Store unavailable on initial acquire -> fail-open (still executes!)
    store.set_unavailable(true);
    let fail_open = execute_scheduled_job(
        ScheduledExecutionParams {
            job_name: "Job:FailOpen".to_string(),
            queue: QueueName::WorkerCritical,
            payload: json!({}),
            attempt: 1,
            max_attempts: 1,
            timeout: Duration::from_secs(1),
            allow_overlap: false,
            owner_id: "worker-e".to_string(),
            lock_config: fast_lock,
            waits_for_its_turn: None,
        },
        FnJobHandler::new("ok", |_| async { Ok(()) }),
        Arc::clone(&store) as Arc<dyn CronLeaseStore>,
        Some(Arc::clone(&recorder) as Arc<dyn ou_workers::execution::ScheduledJobRunRecorder>),
    )
    .await?;
    assert_eq!(fail_open.outcome, ScheduledJobOutcome::Success);
    store.set_unavailable(false);

    // 7. Transient renewal error + release error handling + force_revoke
    let dl_err = JobDeadline::none();
    let take_err = take_cron_lock(
        Arc::clone(&store) as Arc<dyn CronLeaseStore>,
        "Job:TransientRenewErr",
        "owner-re",
        dl_err,
        fast_lock,
    )
    .await;
    if let CronLockTakeResult::Taken(guard) = take_err {
        store.set_unavailable(true);
        tokio::time::sleep(Duration::from_millis(30)).await;
        guard.release().await; // hits release error log cleanly
        store.set_unavailable(false);
        store.force_revoke("Job:TransientRenewErr");
    }

    // 8. Grace auto-release on CronLockGuard when deadline passes + allow_overlap=true path
    let dl = JobDeadline::none();
    let take = take_cron_lock(
        Arc::clone(&store) as Arc<dyn CronLeaseStore>,
        "Job:GraceRelease",
        "owner-g",
        dl.clone(),
        fast_lock,
    )
    .await;
    assert!(matches!(take, CronLockTakeResult::Taken(_)));
    if let CronLockTakeResult::Taken(guard) = take {
        assert!(format!("{guard:?}").contains("CronLockGuard"));
        dl.end(DeadlineReason::Timeout("expired".to_string()));
        // Given back once the grace is over.
        let given_back = tokio::time::timeout(Duration::from_secs(60), async {
            while store.is_locked("Job:GraceRelease") {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        });
        given_back.await?;
        guard.release().await; // idempotent after auto-release
    }

    let overlap_ok = execute_scheduled_job(
        ScheduledExecutionParams {
            job_name: "Job:OverlapTest".to_string(),
            queue: QueueName::Worker,
            payload: json!({}),
            attempt: 1,
            max_attempts: 1,
            timeout: Duration::from_secs(1),
            allow_overlap: true,
            owner_id: "owner-ov".to_string(),
            lock_config: fast_lock,
            waits_for_its_turn: None,
        },
        FnJobHandler::new("ov", |_| async { Ok(()) }),
        Arc::clone(&store) as Arc<dyn CronLeaseStore>,
        None,
    )
    .await?;
    assert_eq!(overlap_ok.outcome, ScheduledJobOutcome::Success);

    // Verify recorder captured all outcomes
    assert_eq!(recorder.records_for("Job:Exclusive").len(), 1);
    assert_eq!(
        recorder.records_for("Job:Hung")[0].outcome,
        ScheduledJobOutcome::TimedOut
    );
    assert_eq!(
        recorder.records_for("Job:PartialReport")[0].outcome,
        ScheduledJobOutcome::Failed
    );
    assert!(recorder.records().len() >= 6);

    // Exercise PgCronLeaseStore construction and error propagation via lazy pool to closed port
    let pg_pool = sqlx::postgres::PgPoolOptions::new()
        .acquire_timeout(Duration::from_millis(50))
        .connect_lazy("postgres://postgres:postgres@127.0.0.1:1/oneuptime")?;
    let pg_leases = PgCronLeaseStore::new(pg_pool);
    assert!(pg_leases
        .try_acquire("j", "o", Duration::from_secs(1))
        .await
        .is_err());
    assert!(pg_leases
        .renew("j", "o", Duration::from_secs(1))
        .await
        .is_err());
    assert!(pg_leases.release("j", "o").await.is_err());

    Ok(())
}

#[tokio::test]
async fn startup_dedup_unknown_worker_job_and_boot_migration_gating(
) -> Result<(), Box<dyn std::error::Error>> {
    ou_testkit::trace_everything();

    // 1. runOnStartup rollout dedup window clamping & multi-replica dedup
    assert_eq!(
        startup_run_window_ms(cron_time::EVERY_MINUTE),
        STARTUP_RUN_MIN_WINDOW_MS
    );
    assert_eq!(startup_run_window_ms(cron_time::EVERY_HOUR), 3_600_000);
    assert_eq!(
        startup_run_window_ms(cron_time::EVERY_DAY),
        STARTUP_RUN_MAX_WINDOW_MS
    );
    assert_eq!(
        startup_run_window_ms(cron_time::EVERY_WEEK),
        STARTUP_RUN_MAX_WINDOW_MS
    );
    assert_eq!(startup_run_window_ms("invalid"), STARTUP_RUN_MIN_WINDOW_MS);
    assert_eq!(
        startup_run_dedup_key("Monitor:KeepCurrentStateConsistent", "18.7.0"),
        "startup:Monitor:KeepCurrentStateConsistent:18.7.0"
    );

    let cache: Arc<dyn ou_cache::CacheBackend> = Arc::new(LocalCacheBackend::new(100));
    let dedup_v1 = StartupRunDeduplicator::new(Arc::clone(&cache), "18.7.0", false);
    assert!(format!("{dedup_v1:?}").contains("StartupRunDeduplicator"));
    assert!(matches!(
        dedup_v1
            .should_run("Monitor:KeepCurrentStateConsistent", cron_time::EVERY_DAY)
            .await,
        StartupDedupDecision::Run { ttl, .. } if ttl == Duration::from_millis(STARTUP_RUN_MAX_WINDOW_MS)
    ));
    // Second replica of same release skips
    assert!(matches!(
        dedup_v1
            .should_run("Monitor:KeepCurrentStateConsistent", cron_time::EVERY_DAY)
            .await,
        StartupDedupDecision::SkipDuplicate { .. }
    ));
    // New release runs again!
    let dedup_v2 = StartupRunDeduplicator::new(Arc::clone(&cache), "18.8.0", false);
    assert!(matches!(
        dedup_v2
            .should_run("Monitor:KeepCurrentStateConsistent", cron_time::EVERY_DAY)
            .await,
        StartupDedupDecision::Run { .. }
    ));
    // Development mode ALWAYS runs
    let dedup_dev = StartupRunDeduplicator::new(cache, "18.7.0", true);
    assert_eq!(
        dedup_dev
            .should_run("Monitor:KeepCurrentStateConsistent", cron_time::EVERY_DAY)
            .await,
        StartupDedupDecision::RunInDevelopment
    );

    // Failing cache backend fails open on StartupRunDeduplicator (both get & set errors)
    #[derive(Debug)]
    struct FailingCache;
    #[async_trait]
    impl ou_cache::CacheBackend for FailingCache {
        async fn get(&self, _key: &str) -> Result<Option<String>, ou_cache::CacheError> {
            Err(ou_cache::CacheError::Backend("read err".to_string()))
        }
        async fn set(
            &self,
            _key: &str,
            _value: String,
            _ttl: Duration,
        ) -> Result<(), ou_cache::CacheError> {
            Err(ou_cache::CacheError::Backend("write err".to_string()))
        }
        async fn delete(&self, _key: &str) -> Result<(), ou_cache::CacheError> {
            Ok(())
        }
    }
    let dedup_fail = StartupRunDeduplicator::new(Arc::new(FailingCache), "18.7.0", false);
    assert!(matches!(
        dedup_fail
            .should_run("Monitor:KeepCurrentStateConsistent", cron_time::EVERY_DAY)
            .await,
        StartupDedupDecision::Run { .. }
    ));

    // 2. Rolling-upgrade UnknownWorkerJob policy
    let registry = InMemoryProcessRegistry::new();
    registry.register_active_release("18.8.0");
    // A release registered again is still one release.
    registry.register_active_release("18.8.0");
    assert_eq!(
        registry.active_releases().await?,
        vec!["18.8.0".to_string()]
    );
    registry
        .claim_schedule(
            QueueName::Worker,
            "NewRelease:FutureCron",
            "18.8.0",
            Duration::from_secs(60),
        )
        .await?;
    registry.register_existing_schedule(QueueName::Worker, "OldRelease:RemovedCron", 1);

    let now = Utc::now();
    // Claimed by newer release -> skip cleanly
    assert_eq!(
        handle_unknown_worker_job(
            QueueName::Worker,
            "NewRelease:FutureCron",
            true,
            now,
            now,
            "18.7.0",
            &registry,
        )
        .await,
        UnknownJobAction::SkippedClaimedByOtherRelease {
            claimed_by: "18.8.0".to_string()
        }
    );

    // Unclaimed scheduled job -> retire orphan schedule
    assert_eq!(
        handle_unknown_worker_job(
            QueueName::Worker,
            "OldRelease:RemovedCron",
            true,
            now,
            now,
            "18.7.0",
            &registry,
        )
        .await,
        UnknownJobAction::RetiredOrphanSchedule { removed_count: 1 }
    );
    assert!(registry.is_retired(QueueName::Worker, "OldRelease:RemovedCron"));

    // Non-claimed queue scheduled run -> retired with 0
    assert_eq!(
        handle_unknown_worker_job(
            QueueName::Workflow,
            "SomeJob",
            true,
            now,
            now,
            "18.7.0",
            &registry,
        )
        .await,
        UnknownJobAction::RetiredOrphanSchedule { removed_count: 0 }
    );

    // Registry error -> skip safely without retiring, and active_releases returns Err
    registry.set_fail_reads(true);
    assert!(registry.active_releases().await.is_err());
    assert_eq!(
        retire_legacy_dispatched_schedule(QueueName::Worker, "Any", "18.7.0", &registry).await,
        None
    );
    assert_eq!(
        handle_unknown_worker_job(
            QueueName::Worker,
            "AnyCron",
            true,
            now,
            now,
            "18.7.0",
            &registry,
        )
        .await,
        UnknownJobAction::SkippedRegistryUnavailable
    );
    registry.set_fail_reads(false);

    // Expired schedule claim cleans up and returns None
    registry
        .claim_schedule(
            QueueName::Worker,
            "Expiring:Cron",
            "18.6.0",
            Duration::from_millis(5),
        )
        .await?;
    tokio::time::sleep(Duration::from_millis(15)).await;
    assert_eq!(
        registry
            .get_schedule_claim(QueueName::Worker, "Expiring:Cron")
            .await?,
        None
    );

    // Unknown one-off data job -> delay/requeue with clamp(waited, 5s, 60s), fail after 30m
    assert_eq!(
        unknown_job_hand_back_delay(Duration::from_secs(1)),
        Duration::from_secs(5)
    );
    assert_eq!(
        unknown_job_hand_back_delay(Duration::from_secs(20)),
        Duration::from_secs(20)
    );
    assert_eq!(
        unknown_job_hand_back_delay(Duration::from_secs(300)),
        Duration::from_secs(60)
    );
    assert_eq!(
        handle_unknown_worker_job(
            QueueName::Worker,
            "Future:OneOffJob",
            false,
            now - ChronoDuration::seconds(12),
            now,
            "18.7.0",
            &registry,
        )
        .await,
        UnknownJobAction::DelayedForOtherReplica {
            delay: Duration::from_secs(12)
        }
    );
    assert!(matches!(
        handle_unknown_worker_job(
            QueueName::Worker,
            "Future:OneOffJob",
            false,
            now - ChronoDuration::minutes(31),
            now,
            "18.7.0",
            &registry,
        )
        .await,
        UnknownJobAction::FailedUnrecoverable { .. }
    ));

    // Legacy schedule retirement for dispatched owner jobs (unclaimed, claimed, non-claimed queue)
    registry.register_existing_schedule(
        QueueName::Worker,
        "IncidentOwner:SendCreatedResourceEmail",
        1,
    );
    assert_eq!(
        retire_legacy_dispatched_schedule(
            QueueName::Worker,
            "IncidentOwner:SendCreatedResourceEmail",
            "18.7.0",
            &registry,
        )
        .await,
        Some(1)
    );
    assert_eq!(
        retire_legacy_dispatched_schedule(
            QueueName::Worker,
            "NewRelease:FutureCron",
            "18.7.0",
            &registry,
        )
        .await,
        Some(0)
    );
    assert_eq!(
        retire_legacy_dispatched_schedule(
            QueueName::Workflow,
            "NonClaimedQueueJob",
            "18.7.0",
            &registry,
        )
        .await,
        Some(0)
    );

    // 3. Boot & migration gating (StartupMigrations vs RUN_DATABASE_MIGRATIONS_ON_BOOT)
    #[derive(Debug)]
    struct TestMigration {
        name: &'static str,
        fail: bool,
        runs: Arc<AtomicU32>,
    }
    #[async_trait]
    impl StartupMigration for TestMigration {
        fn name(&self) -> &'static str {
            self.name
        }
        async fn migrate(&self) -> Result<(), String> {
            self.runs.fetch_add(1, Ordering::SeqCst);
            if self.fail {
                Err("seed warning".to_string())
            } else {
                Ok(())
            }
        }
    }

    #[derive(Debug)]
    struct TestBootHooks {
        ch_fail: bool,
        data_fail: bool,
        ch_runs: Arc<AtomicU32>,
        data_runs: Arc<AtomicU32>,
    }
    #[async_trait]
    impl BootMigrationHooks for TestBootHooks {
        async fn run_clickhouse_schema_sync(&self) -> Result<(), String> {
            self.ch_runs.fetch_add(1, Ordering::SeqCst);
            if self.ch_fail {
                Err("ch ddl timeout".to_string())
            } else {
                Ok(())
            }
        }
        async fn run_data_migrations(&self) -> Result<(), String> {
            self.data_runs.fetch_add(1, Ordering::SeqCst);
            if self.data_fail {
                Err("data mig err".to_string())
            } else {
                Ok(())
            }
        }
    }

    let boot = BootCoordinator::new();
    assert!(!boot.is_gate_open());
    // Postgres down -> Err
    assert_eq!(
        boot.run_boot(false, true, true, &NoopBootMigrationHooks, &[])
            .await,
        Err(BootError::PostgresNotConnected)
    );

    let startup_runs = Arc::new(AtomicU32::new(0));
    let startup_migs: Vec<Arc<dyn StartupMigration>> = vec![
        Arc::new(TestMigration {
            name: "SeedGlobalRunner",
            fail: false,
            runs: Arc::clone(&startup_runs),
        }),
        Arc::new(TestMigration {
            name: "SeedGlobalLlmProvider",
            fail: true,
            runs: Arc::clone(&startup_runs),
        }),
    ];

    let ch_runs = Arc::new(AtomicU32::new(0));
    let data_runs = Arc::new(AtomicU32::new(0));
    let hooks_gated = TestBootHooks {
        ch_fail: false,
        data_fail: false,
        ch_runs: Arc::clone(&ch_runs),
        data_runs: Arc::clone(&data_runs),
    };

    // RUN_DATABASE_MIGRATIONS_ON_BOOT=false -> skips CH sync & data migrations, STILL runs StartupMigrations
    let st_off = boot
        .run_boot(true, true, false, &hooks_gated, &startup_migs)
        .await?;
    assert!(!st_off.clickhouse_schema_synced);
    assert!(!st_off.data_migrations_ran);
    assert_eq!(ch_runs.load(Ordering::SeqCst), 0);
    assert_eq!(data_runs.load(Ordering::SeqCst), 0);
    assert_eq!(
        st_off.startup_migrations_succeeded,
        vec!["SeedGlobalRunner"]
    );
    assert!(st_off
        .startup_migrations_failed
        .contains_key("SeedGlobalLlmProvider"));
    assert!(boot.is_gate_open());

    // RUN_DATABASE_MIGRATIONS_ON_BOOT=true with CH sync failure -> BootError
    let boot2 = BootCoordinator::new();
    let hooks_ch_fail = TestBootHooks {
        ch_fail: true,
        data_fail: false,
        ch_runs: Arc::clone(&ch_runs),
        data_runs: Arc::clone(&data_runs),
    };
    assert!(matches!(
        boot2
            .run_boot(true, true, true, &hooks_ch_fail, &startup_migs)
            .await,
        Err(BootError::ClickHouseSchemaSyncFailed(_))
    ));
    assert!(!boot2.is_gate_open());

    // RUN_DATABASE_MIGRATIONS_ON_BOOT=true with CH connected & non-fatal data mig error -> succeeds
    let hooks_data_err = TestBootHooks {
        ch_fail: false,
        data_fail: true,
        ch_runs: Arc::clone(&ch_runs),
        data_runs: Arc::clone(&data_runs),
    };
    let st_on = boot2
        .run_boot(true, true, true, &hooks_data_err, &startup_migs)
        .await?;
    assert!(st_on.clickhouse_schema_synced);
    assert!(st_on.data_migrations_ran);
    assert_eq!(st_on.data_migration_error.as_deref(), Some("data mig err"));
    assert!(boot2.is_gate_open());

    // ClickHouse away: the jobs run without it (#17777), and its tables are left alone
    let boot3 = BootCoordinator::new();
    let st_ch_nf = boot3
        .run_boot(true, false, true, &NoopBootMigrationHooks, &[])
        .await?;
    assert!(!st_ch_nf.clickhouse_ready);
    assert!(!st_ch_nf.clickhouse_schema_synced);
    assert!(st_ch_nf.workers_gate_open);
    let st_noop_all = boot3
        .run_boot(true, true, true, &NoopBootMigrationHooks, &[])
        .await?;
    assert!(st_noop_all.clickhouse_schema_synced);
    assert!(st_noop_all.data_migrations_ran);

    Ok(())
}
