use ou_config::settings_list::setting_definition;
use ou_config::EnvSource;
use ou_jobs::retry_backoff_for_attempt;
use ou_workers::queues::{
    is_critical_worker_role, metric_job_name, read_critical_worker_queues, read_worker_queues,
    split_delayed_and_scheduled_counts, QueueName, ALL_QUEUES, CLICKHOUSE_INSERT_QUEUES,
    CRITICAL_WORKER_APP_ROLE, CRITICAL_WORKER_QUEUES, MAX_JOBS_PER_BULK_ADD,
    SCHEDULE_CLAIMED_QUEUES, WORKER_QUEUES_ALL_BUT_CRITICAL,
};
use ou_workers::WorkerConfig;
use std::collections::BTreeSet;
use std::time::Duration;

#[test]
fn all_13_queues_metadata_policies_and_audit_log_retention() {
    assert_eq!(ALL_QUEUES.len(), 13);
    assert_eq!(CRITICAL_WORKER_QUEUES.len(), 4);
    assert_eq!(CLICKHOUSE_INSERT_QUEUES.len(), 3);
    assert_eq!(SCHEDULE_CLAIMED_QUEUES.len(), 3);
    assert_eq!(MAX_JOBS_PER_BULK_ADD, 1000);
    assert_eq!(CRITICAL_WORKER_APP_ROLE, "critical-worker");
    assert_eq!(WORKER_QUEUES_ALL_BUT_CRITICAL, "-critical");

    let mut names = BTreeSet::new();
    for q in ALL_QUEUES {
        assert!(names.insert(q.as_str()), "duplicate queue name {q}");
        assert_eq!(QueueName::parse(q.as_str()), Some(q));
        assert_eq!(
            QueueName::parse(&format!("  {}  ", q.as_str().to_ascii_lowercase())),
            Some(q)
        );
        assert_eq!(format!("{q}"), q.as_str());
        assert_eq!(q.policy().queue, q);
        // Its default is the one the Settings Reference gives.
        if let Some(name) = q.policy().concurrency_env {
            let listed = setting_definition(name).and_then(|setting| setting.default_value.clone());
            assert_eq!(
                listed,
                Some(q.policy().default_concurrency.to_string()),
                "{name}"
            );
        }
        assert_eq!(
            q.keeps_failed_jobs_on_startup(),
            q == QueueName::AuditLogWrite
        );
        assert_eq!(
            q.policy().retention.keeps_failed_jobs_on_startup,
            q == QueueName::AuditLogWrite
        );
    }
    assert_eq!(QueueName::parse("NonExistentQueue"), None);

    // Spot-check critical queue invariants & special semantics
    assert_eq!(QueueName::Workflow.policy().default_concurrency, 100);
    assert_eq!(
        QueueName::Workflow.policy().lock_duration,
        Duration::from_secs(150)
    );
    assert_eq!(QueueName::Workflow.policy().retry.max_attempts, 1);
    assert_eq!(
        QueueName::Workflow
            .policy()
            .retention
            .keep_completed_age_secs,
        Some(3600)
    );
    assert_eq!(
        QueueName::Workflow.policy().retention.keep_failed_age_secs,
        Some(86400)
    );

    assert_eq!(QueueName::Worker.policy().default_concurrency, 100);
    assert_eq!(
        QueueName::Worker.policy().lock_duration,
        Duration::from_secs(300)
    );

    assert_eq!(QueueName::WorkerCritical.policy().default_concurrency, 50);
    assert_eq!(
        QueueName::WorkerCritical.policy().lock_duration,
        Duration::from_secs(120)
    );
    assert_eq!(QueueName::WorkerCritical.policy().drain_delay_secs, Some(5));
    assert!(QueueName::WorkerCritical.policy().never_stagger);

    assert_eq!(
        QueueName::WorkerNotifications.policy().default_concurrency,
        50
    );
    assert_eq!(
        QueueName::WorkerNotifications.policy().lock_duration,
        Duration::from_secs(300)
    );
    assert_eq!(
        QueueName::WorkerNotifications.policy().drain_delay_secs,
        Some(10)
    );

    for q in [
        QueueName::Telemetry,
        QueueName::MonitorIngest,
        QueueName::TelemetryMonitorEvaluation,
        QueueName::SessionReplay,
    ] {
        let p = q.policy();
        assert_eq!(p.retry.max_attempts, 3);
        assert_eq!(p.retry.base_backoff, Duration::from_secs(5));
        assert_eq!(p.retention.keep_completed_count, 50);
        assert_eq!(p.retention.keep_failed_count, 50);
    }

    assert_eq!(QueueName::Runbook.policy().default_concurrency, 25);
    assert_eq!(QueueName::Runbook.policy().max_stalled_count, 3);
    assert_eq!(QueueName::Runbook.policy().drain_delay_secs, Some(15));

    assert_eq!(QueueName::MarketingEvent.policy().default_concurrency, 10);
    assert_eq!(QueueName::MarketingEvent.policy().concurrency_env, None);
    assert!(QueueName::MarketingEvent.policy().data_carrying);

    assert_eq!(QueueName::AIInvestigation.policy().default_concurrency, 10);
    assert_eq!(
        QueueName::AIInvestigation.policy().lock_duration,
        Duration::from_secs(600)
    );
    assert!(QueueName::AIInvestigation.policy().priority_queue);

    assert_eq!(
        QueueName::RecordCreatedFollowUp
            .policy()
            .default_concurrency,
        20
    );
    assert_eq!(
        QueueName::RecordCreatedFollowUp.policy().lock_duration,
        Duration::from_secs(120)
    );
    assert_eq!(
        QueueName::RecordCreatedFollowUp.policy().drain_delay_secs,
        Some(5)
    );

    let audit = QueueName::AuditLogWrite.policy();
    assert_eq!(audit.default_concurrency, 50);
    assert!(audit.data_carrying);
    assert!(audit.retention.keeps_failed_jobs_on_startup);
    assert_eq!(audit.retention.keep_completed_count, 0);
    assert_eq!(audit.retention.keep_failed_count, 10_000);
    // Tried for about a day, as the documentation says of an entry ClickHouse refuses.
    let retry = audit.retry;
    let waits: Duration = (1..retry.max_attempts)
        .map(|failed| retry_backoff_for_attempt(retry.base_backoff, retry.max_backoff, failed))
        .sum();
    let hours = waits.as_secs() / 3600;
    assert!((23..25).contains(&hours), "tried for {hours} hours");
}

#[test]
fn worker_queues_grammar_roles_exclusions_and_unknown_tokens() {
    ou_testkit::trace_everything();

    assert!(is_critical_worker_role(Some("critical-worker")));
    assert!(is_critical_worker_role(Some("  CRITICAL-WORKER  ")));
    assert!(!is_critical_worker_role(Some("worker")));
    assert!(!is_critical_worker_role(None));

    // Unset on regular worker -> all 13 queues
    let default_all = read_worker_queues(None, Some("worker"));
    assert_eq!(default_all.queues.len(), 13);
    assert!(default_all.left_out.is_empty());
    assert!(default_all.unknown.is_empty());
    assert!(!default_all.is_set);
    assert_eq!(default_all.startup_messages(), (None, None));

    // Unset on critical-worker -> 4 critical queues
    let crit_role = read_worker_queues(None, Some("critical-worker"));
    assert_eq!(crit_role.queues, CRITICAL_WORKER_QUEUES.to_vec());
    assert_eq!(crit_role.left_out.len(), 9);
    assert!(crit_role.is_worked_here(QueueName::WorkerCritical));
    assert!(!crit_role.is_worked_here(QueueName::Telemetry));
    let (info, warn) = crit_role.startup_messages();
    assert!(info
        .as_deref()
        .is_some_and(|s| s.contains("WorkerCritical") && s.contains("Telemetry")));
    assert!(warn.is_none());
    crit_role.log_startup();

    // Regular worker with "-critical" -> 9 non-critical queues
    let minus_crit = read_worker_queues(Some("-critical"), Some("worker"));
    assert_eq!(minus_crit.queues.len(), 9);
    assert_eq!(minus_crit.left_out, CRITICAL_WORKER_QUEUES.to_vec());
    assert_eq!(
        minus_crit.left_to_critical_workers,
        CRITICAL_WORKER_QUEUES.to_vec()
    );
    assert!(minus_crit.is_set);
    assert_eq!(
        read_critical_worker_queues(Some("-critical"), Some("worker")),
        CRITICAL_WORKER_QUEUES.to_vec()
    );
    assert_eq!(
        read_critical_worker_queues(None, Some("critical-worker")),
        CRITICAL_WORKER_QUEUES.to_vec()
    );
    assert!(read_critical_worker_queues(None, Some("worker")).is_empty());

    // Explicit includes + exclusions + unknown tokens (ignored cleanly)
    let mixed = read_worker_queues(
        Some("all, -Telemetry, -AuditLogWrite, BogusQueue, -OtherFake"),
        Some("worker"),
    );
    assert_eq!(mixed.queues.len(), 11);
    assert!(!mixed.queues.contains(&QueueName::Telemetry));
    assert!(!mixed.queues.contains(&QueueName::AuditLogWrite));
    assert_eq!(
        mixed.unknown,
        vec!["BogusQueue".to_string(), "-OtherFake".to_string()]
    );
    let (info_m, warn_m) = mixed.startup_messages();
    assert!(info_m.is_some());
    assert!(warn_m
        .as_deref()
        .is_some_and(|w| w.contains("BogusQueue") && w.contains("-OtherFake")));
    mixed.log_startup();

    // Explicit single queues (case-insensitive)
    let explicit = read_worker_queues(Some("telemetry, worker"), Some("critical-worker"));
    assert_eq!(
        explicit.queues,
        vec![QueueName::Worker, QueueName::Telemetry]
    );
    assert!(explicit.is_set);

    // Only unknown tokens -> falls back to role queues cleanly
    let all_unknown = read_worker_queues(Some("RenamedQueueA, RenamedQueueB"), Some("worker"));
    assert_eq!(all_unknown.queues.len(), 13);
    assert!(!all_unknown.is_set);
    assert_eq!(all_unknown.unknown.len(), 2);

    // "-all" excludes everything -> 0 queues and descriptive startup message
    let exclude_all = read_worker_queues(Some("-all"), Some("worker"));
    assert!(exclude_all.queues.is_empty());
    assert_eq!(exclude_all.left_out.len(), 13);
    let (info_none, _) = exclude_all.startup_messages();
    assert!(info_none
        .as_deref()
        .is_some_and(|s| s.contains("takes jobs from no queue")));
}

#[test]
fn delayed_split_metric_job_name_and_worker_config_env() {
    assert_eq!(split_delayed_and_scheduled_counts(120, 100), (20, 100));
    assert_eq!(split_delayed_and_scheduled_counts(5, 100), (0, 100));

    let sample_uuid = "550e8400-e29b-41d4-a716-446655440000";
    assert_eq!(
        metric_job_name(QueueName::Workflow, Some(sample_uuid)),
        "ExecuteWorkflow"
    );
    assert_eq!(
        metric_job_name(QueueName::Workflow, Some(&format!("{sample_uuid}-resume"))),
        "ResumeWorkflow"
    );
    assert_eq!(
        metric_job_name(QueueName::Worker, Some(sample_uuid)),
        "dynamic"
    );
    assert_eq!(
        metric_job_name(QueueName::Worker, Some(&format!("{sample_uuid}-resume"))),
        "dynamic"
    );
    assert_eq!(
        metric_job_name(QueueName::Worker, Some("IncidentSla:CheckSlaBreaches")),
        "IncidentSla:CheckSlaBreaches"
    );
    assert_eq!(metric_job_name(QueueName::Worker, None), "unknown");
    assert_eq!(metric_job_name(QueueName::Worker, Some("")), "unknown");

    // WorkerConfig parsing from EnvSource
    let env = EnvSource::from_pairs([
        ("APP_ROLE", "worker"),
        ("APP_VERSION", "18.7.0"),
        ("NODE_ENV", "development"),
        ("DISABLE_QUEUE_WORKERS", "true"),
        ("RUN_DATABASE_MIGRATIONS_ON_BOOT", "false"),
        ("WORKER_CRON_STAGGER_ENABLED", "false"),
        ("ONEUPTIME_EDITION", "enterprise"),
        ("WORKER_QUEUES", "-critical"),
        ("WORKER_CONCURRENCY", "42"),
        ("RUNBOOK_CONCURRENCY", "not-a-number"),
        ("WORKER_ID", "pod-alpha-1"),
    ]);
    let cfg = WorkerConfig::from_env(&env);
    assert_eq!(cfg.app_role, "worker");
    assert_eq!(cfg.app_version, "18.7.0");
    assert!(cfg.is_development);
    assert!(cfg.disable_queue_workers);
    assert!(!cfg.run_database_migrations_on_boot);
    assert!(!cfg.cron_stagger_enabled);
    assert!(cfg.ee_enabled);
    assert_eq!(cfg.worker_id, "pod-alpha-1");
    assert_eq!(cfg.concurrency_for(QueueName::Worker), 42);
    assert_eq!(cfg.concurrency_for(QueueName::Runbook), 25); // fell back on invalid int
    assert_eq!(cfg.concurrency_for(QueueName::MarketingEvent), 10);
    assert_eq!(cfg.warnings.len(), 1);
    // A queue the configuration has no number for runs at its policy's default.
    let mut unconfigured = cfg.clone();
    unconfigured.concurrencies.remove(&QueueName::Telemetry);
    assert_eq!(
        unconfigured.concurrency_for(QueueName::Telemetry),
        QueueName::Telemetry.policy().default_concurrency
    );

    // Community override beats IS_ENTERPRISE_EDITION
    let comm_env = EnvSource::from_pairs([
        ("ONEUPTIME_EDITION", "community"),
        ("IS_ENTERPRISE_EDITION", "true"),
    ]);
    assert!(!WorkerConfig::from_env(&comm_env).ee_enabled);

    // Auto edition respects IS_ENTERPRISE_EDITION
    let auto_ee = EnvSource::from_pairs([("IS_ENTERPRISE_EDITION", "true")]);
    assert!(WorkerConfig::from_env(&auto_ee).ee_enabled);
}

/// `QueueWorker.getMetricJobName`: `rawJobName || "unknown"`, then the two
/// anchored, hyphenated UUID patterns. Nothing is trimmed, and a UUID written
/// any other way is a name like any other.
#[test]
fn metric_job_name_is_nodes() {
    // A name is kept as it is, spaces and all: only an empty one is unknown.
    assert_eq!(metric_job_name(QueueName::Worker, Some("   ")), "   ");
    assert_eq!(
        metric_job_name(QueueName::Worker, Some(" Job:Spaced ")),
        " Job:Spaced "
    );
    // Upper case is still a UUID (Node's patterns are case-insensitive).
    assert_eq!(
        metric_job_name(
            QueueName::Workflow,
            Some("550E8400-E29B-41D4-A716-446655440000-resume")
        ),
        "ResumeWorkflow"
    );
    for kept in [
        // No hyphens, braces, a URN: uuid parses them, Node's patterns do not.
        "550e8400e29b41d4a716446655440000",
        "{550e8400-e29b-41d4-a716-446655440000}",
        "urn:uuid:550e8400-e29b-41d4-a716-446655440000",
        "550e8400e29b41d4a716446655440000-resume",
        // A resume of something that is not a UUID.
        "Job:Alpha-resume",
    ] {
        assert_eq!(metric_job_name(QueueName::Workflow, Some(kept)), kept);
    }
}
