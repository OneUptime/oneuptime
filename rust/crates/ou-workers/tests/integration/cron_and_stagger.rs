use chrono::{DateTime, TimeZone, Timelike, Utc};
use ou_workers::cron::{
    cron_time, effective_cron_schedule, hash_cron_job_name, is_critical_cron_job_name,
    is_notification_cron_job_name, resolve_cron_queue_name, run_server_alerts_standby,
    stagger_cron_schedule, BasicCronOptions, BasicCronRegistry, CronExpression, CronOptions,
    CronParseError, CronRegistrationOutcome, FnBasicCronTask, FnJobHandler,
    InMemoryServerAlertsCheckStore, JobDictionary, ServerAlertsCheckStore, CRITICAL_CRON_JOB_NAMES,
    FNV1A_OFFSET_BASIS, FNV1A_PRIME, NOTIFICATION_CRON_JOB_NAMES, SERVER_ALERTS_STANDBY_AFTER_MS,
    SERVER_ALERTS_STANDBY_JOB_NAME,
};
use ou_workers::queues::{read_worker_queues, QueueName};
use serde_json::Value;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn reference_fnv1a(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.as_bytes() {
        h ^= u32::from(*b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

#[test]
fn fnv1a_stagger_vectors_and_critical_exclusion() {
    assert_eq!(FNV1A_OFFSET_BASIS, 0x811c_9dc5);
    assert_eq!(FNV1A_PRIME, 0x0100_0193);
    assert_eq!(hash_cron_job_name(""), 0x811c_9dc5);
    assert_eq!(hash_cron_job_name("a"), 0xe40c_292c);
    assert_eq!(hash_cron_job_name("foobar"), 0xbf9c_f968);

    // Exact parity with TypeScript CronStaggerGuard.test.ts for EVERY_HOUR
    for name in [
        "Job:Alpha",
        "Job:Beta",
        "Slo:EvaluateSlos",
        "Incident:DeleteResolvedIncidents",
        "Alert:DeleteResolvedAlerts",
    ] {
        let h = reference_fnv1a(name);
        assert_eq!(hash_cron_job_name(name), h);
        let expected_hourly = format!("{} {} * * * *", 1 + (h % 59), (h >> 8) % 60);
        assert_eq!(
            stagger_cron_schedule(name, cron_time::EVERY_HOUR),
            expected_hourly
        );
    }

    // Every minute: "* * * * *" and "*/1 * * * *"
    let h_alpha = hash_cron_job_name("Job:Alpha");
    let sec_alpha = 1 + (h_alpha % 59);
    assert_eq!(
        stagger_cron_schedule("Job:Alpha", cron_time::EVERY_MINUTE),
        format!("{sec_alpha} * * * * *")
    );
    assert_eq!(
        stagger_cron_schedule("Job:Alpha", "*/1 * * * *"),
        format!("{sec_alpha} * * * * *")
    );

    // Step minutes dividing 60: */2, */5, */10, */15, */30
    let k8s_h = hash_cron_job_name("Kubernetes:CleanupStaleResources");
    let k8s_sec = 1 + (k8s_h % 59);
    let k8s_phase = (k8s_h >> 8) % 5;
    let expected_mins: Vec<String> = (0..12).map(|i| (k8s_phase + i * 5).to_string()).collect();
    assert_eq!(
        stagger_cron_schedule(
            "Kubernetes:CleanupStaleResources",
            cron_time::EVERY_FIVE_MINUTE
        ),
        format!("{k8s_sec} {} * * * *", expected_mins.join(","))
    );

    // Every 3 hours: "0 */3 * * *"
    let h3 = hash_cron_job_name("TelemetryEntity:PruneStaleEntities");
    assert_eq!(
        stagger_cron_schedule(
            "TelemetryEntity:PruneStaleEntities",
            cron_time::EVERY_THREE_HOURS
        ),
        format!("{} {} */3 * * *", 1 + (h3 % 59), (h3 >> 8) % 60)
    );

    // Daily & weekly at minute 0
    let h_day = hash_cron_job_name("Billing:CheckSubscriptionStatus");
    assert_eq!(
        stagger_cron_schedule("Billing:CheckSubscriptionStatus", cron_time::EVERY_DAY),
        format!("{} {} 8 * * *", 1 + (h_day % 59), (h_day >> 8) % 60)
    );
    assert_eq!(
        stagger_cron_schedule("Billing:CheckSubscriptionStatus", cron_time::EVERY_WEEK),
        format!("{} {} 0 * * 0", 1 + (h_day % 59), (h_day >> 8) % 60)
    );
    assert_eq!(
        stagger_cron_schedule(
            "Billing:CheckSubscriptionStatus",
            cron_time::EVERY_MONDAY_MORNING
        ),
        format!("{} {} 8 * * 1", 1 + (h_day % 59), (h_day >> 8) % 60)
    );

    // Schedules with explicit non-zero minutes, non-dividing steps, lists, or 6-field stay untouched
    for unchanged in [
        "1 * * * *",
        "15 * * * *",
        "30 2 * * *",
        "*/7 * * * *",
        "5,35 * * * *",
        "*/10 * * * * *",
        "*/30 * * * * *",
    ] {
        assert_eq!(stagger_cron_schedule("Job:Alpha", unchanged), unchanged);
    }

    // WorkerCritical jobs are NEVER staggered
    assert_eq!(
        effective_cron_schedule(
            "UserOnCallLog:ExecutePendingExecutions",
            QueueName::WorkerCritical,
            cron_time::EVERY_MINUTE,
            true
        ),
        cron_time::EVERY_MINUTE
    );
    assert_eq!(
        effective_cron_schedule(
            "SelfHeartbeat:Send",
            QueueName::WorkerCritical,
            cron_time::EVERY_MINUTE,
            true
        ),
        cron_time::EVERY_MINUTE
    );
    // Disabled staggering preserves raw schedule
    assert_eq!(
        effective_cron_schedule("Job:Alpha", QueueName::Worker, cron_time::EVERY_HOUR, false),
        cron_time::EVERY_HOUR
    );
    // Non-critical with staggering enabled transforms schedule
    assert_ne!(
        effective_cron_schedule("Job:Alpha", QueueName::Worker, cron_time::EVERY_HOUR, true),
        cron_time::EVERY_HOUR
    );
}

#[test]
fn cron_expression_parser_matches_next_after_and_intervals(
) -> Result<(), Box<dyn std::error::Error>> {
    // Verify all 13 standard CronTime constants parse & compute exact interval_seconds
    let expected_intervals = [
        (cron_time::EVERY_FIVE_SECONDS, 5),
        (cron_time::EVERY_TEN_SECONDS, 10),
        (cron_time::EVERY_THIRTY_SECONDS, 30),
        (cron_time::EVERY_MINUTE, 60),
        (cron_time::EVERY_TWO_MINUTES, 120),
        (cron_time::EVERY_FIVE_MINUTE, 300),
        (cron_time::EVERY_FIFTEEN_MINUTE, 900),
        (cron_time::EVERY_THIRTY_MINUTES, 1800),
        (cron_time::EVERY_HOUR, 3600),
        (cron_time::EVERY_THREE_HOURS, 10_800),
        (cron_time::EVERY_DAY, 86_400),
        (cron_time::EVERY_WEEK, 604_800),
        (cron_time::EVERY_MONDAY_MORNING, 604_800),
    ];
    for (expr_str, expected_secs) in expected_intervals {
        let parsed = CronExpression::parse(expr_str)?;
        assert_eq!(parsed.as_str(), expr_str);
        assert_eq!(parsed.interval_seconds(), Some(expected_secs), "{expr_str}");
    }

    // 6-field sub-minute & range/list/step/dow=7 evaluation
    let six = CronExpression::parse("15 2-10/4 0 1,15 1-12 7")?;
    assert!(six.is_six_field());
    let sunday_match = Utc
        .with_ymd_and_hms(2026, 1, 4, 0, 6, 15)
        .single()
        .ok_or("ts")?;
    assert!(six.matches(sunday_match));
    assert!(!six.matches(
        Utc.with_ymd_and_hms(2026, 1, 4, 0, 6, 14)
            .single()
            .ok_or("ts")?
    ));

    // DOM-only, DOW-only, wildcard-wildcard, and impossible date (Feb 31 -> None)
    let every_min = CronExpression::parse(cron_time::EVERY_MINUTE)?;
    assert!(every_min.matches(
        Utc.with_ymd_and_hms(2026, 5, 10, 12, 0, 0)
            .single()
            .ok_or("ts")?
    ));
    let dow_only = CronExpression::parse("0 8 * * 1")?;
    assert!(dow_only.matches(
        Utc.with_ymd_and_hms(2026, 1, 5, 8, 0, 0)
            .single()
            .ok_or("ts")?
    ));
    let dom_and_dow = CronExpression::parse("0 0 15 * 1")?;
    let next_dom_dow = dom_and_dow
        .next_after(
            Utc.with_ymd_and_hms(2026, 12, 31, 12, 0, 0)
                .single()
                .ok_or("ts")?,
        )
        .ok_or("dom_dow")?;
    assert!(dom_and_dow.matches(next_dom_dow));

    let impossible = CronExpression::parse("0 0 31 2 *")?;
    assert_eq!(
        impossible.next_after(
            Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0)
                .single()
                .ok_or("ts")?
        ),
        None
    );

    // Leap day (Feb 29), and year rollover
    let leap = CronExpression::parse("0 0 29 2 *")?;
    let next_leap = leap
        .next_after(
            Utc.with_ymd_and_hms(2026, 3, 1, 0, 0, 0)
                .single()
                .ok_or("ts")?,
        )
        .ok_or("leap")?;
    assert_eq!(next_leap.format("%Y-%m-%d").to_string(), "2028-02-29");
    assert!(leap.matches(next_leap));

    // Step from starting value (e.g. "5/20 * * * *") + hour/minute/second rollover
    let offset_step = CronExpression::parse("5/20 23 * * *")?;
    let t0 = Utc
        .with_ymd_and_hms(2026, 6, 10, 23, 50, 30)
        .single()
        .ok_or("ts")?;
    let next_t = offset_step.next_after(t0).ok_or("next_t")?;
    assert_eq!(next_t.hour(), 23);
    assert_eq!(next_t.minute(), 5);
    assert_eq!(next_t.second(), 0);
    assert_eq!(next_t.format("%Y-%m-%d").to_string(), "2026-06-11");

    // 6-field second wrap rollover (second > last allowed -> next minute)
    let sec_wrap = CronExpression::parse("10 59 23 * * *")?;
    let next_wrap = sec_wrap
        .next_after(
            Utc.with_ymd_and_hms(2026, 6, 10, 23, 59, 20)
                .single()
                .ok_or("ts")?,
        )
        .ok_or("wrap")?;
    assert_eq!(
        next_wrap.format("%Y-%m-%d %H:%M:%S").to_string(),
        "2026-06-11 23:59:10"
    );

    // Invalid cron expressions produce clean CronParseError (never panic)
    assert!(matches!(
        CronExpression::parse("* * *"),
        Err(CronParseError::InvalidFieldCount { found: 3, .. })
    ));
    assert!(matches!(
        CronExpression::parse("*/0 * * * *"),
        Err(CronParseError::InvalidField { .. })
    ));
    assert!(matches!(
        CronExpression::parse("*/abc * * * *"),
        Err(CronParseError::InvalidField { .. })
    ));
    assert!(matches!(
        CronExpression::parse("10-5 * * * *"),
        Err(CronParseError::InvalidField { .. })
    ));
    assert!(matches!(
        CronExpression::parse("60 * * * *"),
        Err(CronParseError::InvalidField { .. })
    ));
    assert!(matches!(
        CronExpression::parse("1,,2 * * * *"),
        Err(CronParseError::InvalidField { .. })
    ));
    assert!(matches!(
        CronExpression::parse("xyz * * * *"),
        Err(CronParseError::InvalidField { .. })
    ));

    Ok(())
}

/// Node's words for the schedules it did not read, and when its jobs ran the others: recorded
/// from `CronTab.ts`, and from cron-parser 4.9.0, by which BullMQ ran them.
#[test]
fn schedules_are_read_and_run_as_on_node() -> Result<(), Box<dyn std::error::Error>> {
    let recorded: Value = serde_json::from_str(include_str!("../fixtures/cron_readings.json"))?;
    let time = |time: &Value| time.as_str().unwrap_or_default().parse::<DateTime<Utc>>();
    for case in recorded["schedules"].as_array().ok_or("no schedules")? {
        let schedule = case["schedule"].as_str().ok_or("no schedule")?;
        let cron = match CronExpression::parse(schedule) {
            Ok(cron) => cron,
            Err(why) => {
                assert_eq!(case["error"], why.to_string(), "{schedule}");
                continue;
            }
        };
        let mut after = time(&recorded["from"])?;
        for run in case["runs"].as_array().ok_or(schedule)? {
            let run = time(run)?;
            assert_eq!(
                cron.next_after(after),
                Some(run),
                "{schedule} after {after}"
            );
            assert!(cron.matches(run), "{schedule} at {run}");
            after = run;
        }
    }
    Ok(())
}

/// A longer name is one for the Dashboard, which goes by its first three letters, and none for
/// cron-parser, which read the interval of a monitor.
#[test]
fn longer_names_are_read_where_the_dashboard_reads_them() -> Result<(), Box<dyn std::error::Error>>
{
    let from = "2026-12-23T10:07:20Z".parse()?;
    let named = CronExpression::parse("0 9 * JAN MON-FRI")?;
    let shown = CronExpression::parse_as_shown("0 9 * january MONDAY-Friday")?;
    assert_eq!(
        shown.next_after(from),
        Some("2027-01-01T09:00:00Z".parse()?)
    );
    assert_eq!(shown.next_after(from), named.next_after(from));
    let refused = CronExpression::parse("0 9 * * MONDAY").map_err(|why| why.to_string());
    let why = "\"MONDAY\" is not a recognized value.".to_string();
    assert_eq!(refused, Err(why));
    Ok(())
}

#[test]
fn job_dictionary_always_registers_metadata_even_when_disabled_or_excluded() {
    assert_eq!(CRITICAL_CRON_JOB_NAMES.len(), 19);
    assert_eq!(NOTIFICATION_CRON_JOB_NAMES.len(), 19);
    assert!(is_critical_cron_job_name("IncidentSla:CheckSlaBreaches"));
    assert!(is_notification_cron_job_name("EmailRollup:FlushDueRollups"));
    assert_eq!(
        resolve_cron_queue_name("IncidentSla:CheckSlaBreaches", None),
        QueueName::WorkerCritical
    );
    assert_eq!(
        resolve_cron_queue_name("EmailRollup:FlushDueRollups", None),
        QueueName::WorkerNotifications
    );
    assert_eq!(
        resolve_cron_queue_name("SelfHeartbeat:Send", Some(QueueName::WorkerCritical)),
        QueueName::WorkerCritical
    );
    assert_eq!(
        resolve_cron_queue_name("Kubernetes:CleanupStaleResources", None),
        QueueName::Worker
    );

    let dict = JobDictionary::new();
    let handler: Arc<dyn ou_workers::cron::WorkerJobHandler> =
        FnJobHandler::new("noop", |_ctx| async { Ok(()) });
    let all_queues = read_worker_queues(None, Some("worker"));
    let minus_crit = read_worker_queues(Some("-critical"), Some("worker"));

    // 1. DISABLE_QUEUE_WORKERS=true STILL registers metadata & handler
    let out_disabled = dict.register_cron(
        "ApiPod:MetadataOnly",
        CronOptions::new(cron_time::EVERY_FIVE_MINUTE),
        Arc::clone(&handler),
        true,
        &all_queues,
        true,
    );
    assert_eq!(
        out_disabled,
        CronRegistrationOutcome::MetadataOnlyDisabledWorkers
    );
    assert!(dict.has("ApiPod:MetadataOnly"));
    assert!(dict.get_scheduled("ApiPod:MetadataOnly").is_some());
    assert!(dict.active_schedules().is_empty());

    // 2. WORKER_QUEUES=-critical omits WorkerCritical schedule, STILL registers metadata
    let out_excluded = dict.register_cron(
        "IncidentSla:CheckSlaBreaches",
        CronOptions::new(cron_time::EVERY_MINUTE),
        Arc::clone(&handler),
        false,
        &minus_crit,
        true,
    );
    assert_eq!(
        out_excluded,
        CronRegistrationOutcome::MetadataOnlyExcludedQueue {
            queue: QueueName::WorkerCritical
        }
    );
    assert!(dict.has("IncidentSla:CheckSlaBreaches"));
    let meta = dict.get_scheduled("IncidentSla:CheckSlaBreaches");
    assert!(meta.as_ref().is_some_and(|m| m.is_critical));

    // 3. Dispatched job registers metadata + dispatched flag, NO active schedule
    let mut disp_opts = CronOptions::new(cron_time::EVERY_MINUTE);
    disp_opts.dispatched_by = Some("OwnerNotifications:Dispatch".to_string());
    let out_disp = dict.register_cron(
        "IncidentOwner:SendCreatedResourceEmail",
        disp_opts,
        Arc::clone(&handler),
        false,
        &all_queues,
        true,
    );
    assert_eq!(
        out_disp,
        CronRegistrationOutcome::DispatchedBy {
            dispatcher_job_name: "OwnerNotifications:Dispatch".to_string()
        }
    );
    assert!(dict.is_dispatched("IncidentOwner:SendCreatedResourceEmail"));
    assert!(dict.active_schedules().is_empty());

    // 4. Normal scheduled job registers active staggered schedule; re-registering updates in place
    let mut opts = CronOptions::new(cron_time::EVERY_HOUR);
    opts.run_on_startup = true;
    opts.timeout_ms = Some(600_000);
    let out_sched = dict.register_cron(
        "Slo:EvaluateSlos",
        opts.clone(),
        Arc::clone(&handler),
        false,
        &all_queues,
        true,
    );
    assert!(matches!(
        out_sched,
        CronRegistrationOutcome::Scheduled {
            queue: QueueName::Worker,
            run_on_startup: true,
            ..
        }
    ));
    let count_before = dict.scheduled_jobs().len();
    let _ = dict.register_cron(
        "Slo:EvaluateSlos",
        opts,
        Arc::clone(&handler),
        false,
        &all_queues,
        true,
    );
    assert_eq!(dict.scheduled_jobs().len(), count_before);
    assert_eq!(dict.timeout_ms("Slo:EvaluateSlos"), 600_000);
    assert_eq!(dict.timeout_ms("UnknownJob"), 300_000);
    assert!(format!("{dict:?}").contains("JobDictionary"));
}

/// Waits until `check` holds, for at most a minute.
async fn until(check: impl Fn() -> bool) -> Result<(), tokio::time::error::Elapsed> {
    tokio::time::timeout(Duration::from_secs(60), async {
        while !check() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
}

#[tokio::test]
async fn basic_cron_non_overlap_coalesced_rerun_and_server_alerts_standby(
) -> Result<(), Box<dyn std::error::Error>> {
    ou_testkit::trace_everything();

    let registry = BasicCronRegistry::new();
    let runs = Arc::new(AtomicU32::new(0));
    let runs_c = Arc::clone(&runs);
    let ended = Arc::new(AtomicU32::new(0));
    let ended_c = Arc::clone(&ended);
    // The first run holds until let go, so the test finds it in flight
    // however long a loaded machine takes to start it.
    let (let_go, held) = tokio::sync::watch::channel(false);

    let slow_task: Arc<dyn ou_workers::cron::BasicCronTask> =
        FnBasicCronTask::new("slow", move || {
            let c = Arc::clone(&runs_c);
            let e = Arc::clone(&ended_c);
            let mut held = held.clone();
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let _ = held.wait_for(|go| *go).await;
                }
                e.fetch_add(1, Ordering::SeqCst);
                if n == 1 {
                    return Err("transient tick failure".to_string());
                }
                Ok(())
            }
        });
    assert!(format!("{slow_task:?}").contains("FnBasicCronTask"));
    let dbg_handler = FnJobHandler::new("dbg", |_| async { Ok(()) });
    assert!(format!("{dbg_handler:?}").contains("FnJobHandler"));

    // Rejects invalid cron expression
    assert!(registry
        .schedule(
            "bad",
            BasicCronOptions::new("not valid"),
            Arc::clone(&slow_task)
        )
        .is_err());

    let mut opts = BasicCronOptions::new(cron_time::EVERY_DAY);
    opts.run_on_startup = true;
    opts.jitter_ms = 5;
    registry.schedule("probe:sync", opts, slow_task)?;
    assert_eq!(registry.job_names(), vec!["probe:sync".to_string()]);
    assert!(format!("{registry:?}").contains("BasicCronRegistry"));

    // The startup tick is in flight
    until(|| runs.load(Ordering::SeqCst) == 1).await?;
    // Overlapping scheduled tick skips cleanly
    assert!(!registry.trigger_scheduled_tick("probe:sync").await);
    // Calling run_now twice while in-flight coalesces into ONE follow-up run
    assert!(!registry.run_now("probe:sync").await);
    assert!(!registry.run_now("probe:sync").await);

    // The first tick, then a single coalesced follow-up run (which returns
    // Err and recovers), within the startup tick: once both have ended the
    // job is no longer in flight.
    let_go.send_replace(true);
    until(|| ended.load(Ordering::SeqCst) == 2).await?;
    assert_eq!(runs.load(Ordering::SeqCst), 2);

    // Subsequent run_now succeeds cleanly
    assert!(registry.run_now("probe:sync").await);
    assert_eq!(runs.load(Ordering::SeqCst), 3);
    assert!(!registry.run_now("does-not-exist").await);
    assert!(!registry.trigger_scheduled_tick("does-not-exist").await);
    // Live 1-second BasicCron fires naturally via its timer loop with jitter
    let live_hits = Arc::new(AtomicU32::new(0));
    let live_hits_c = Arc::clone(&live_hits);
    let live_task: Arc<dyn ou_workers::cron::BasicCronTask> =
        FnBasicCronTask::new("live-1s", move || {
            let c = Arc::clone(&live_hits_c);
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        });
    let mut live_opts = BasicCronOptions::new("* * * * * *");
    live_opts.jitter_ms = 5;
    registry.schedule("live:every-second", live_opts, live_task)?;
    until(|| live_hits.load(Ordering::SeqCst) >= 1).await?;
    registry.shutdown_all();

    // ServerAlerts:Standby 7-minute failover checks
    assert_eq!(SERVER_ALERTS_STANDBY_JOB_NAME, "ServerAlerts:Standby");
    assert_eq!(SERVER_ALERTS_STANDBY_AFTER_MS, 7 * 60 * 1000);

    let store = InMemoryServerAlertsCheckStore::new();
    let now = Utc
        .with_ymd_and_hms(2026, 6, 15, 12, 0, 0)
        .single()
        .ok_or("now")?;
    let invoked = Arc::new(AtomicU32::new(0));

    // 1. Uptime < 7m -> stands by
    let ran1 = run_server_alerts_standby(now, 6 * 60 * 1000, &store, || async { Ok(()) }).await;
    assert!(!ran1);

    // 2. Store read failure -> stands by
    store.set_fail_reads(true);
    let ran2 = run_server_alerts_standby(now, 10 * 60 * 1000, &store, || async { Ok(()) }).await;
    assert!(!ran2);
    store.set_fail_reads(false);

    // 3. Recent last_run (3m ago) -> stands by
    store.record_run(now - chrono::Duration::minutes(3)).await?;
    let ran3 = run_server_alerts_standby(now, 10 * 60 * 1000, &store, || async { Ok(()) }).await;
    assert!(!ran3);

    // 4. Stale last_run (8m ago) -> takes over and updates last_run
    store.record_run(now - chrono::Duration::minutes(8)).await?;
    let inv_c = Arc::clone(&invoked);
    let ran4 = run_server_alerts_standby(now, 10 * 60 * 1000, &store, move || {
        let c = Arc::clone(&inv_c);
        async move {
            c.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    })
    .await;
    assert!(ran4);
    assert_eq!(invoked.load(Ordering::SeqCst), 1);
    assert_eq!(store.last_run().await?, Some(now));

    // 5. Alert check returns Err -> still returns true without propagating error
    let later = now + chrono::Duration::minutes(10);
    let ran5 = run_server_alerts_standby(later, 20 * 60 * 1000, &store, || async {
        Err("mailer unreachable".to_string())
    })
    .await;
    assert!(ran5);
    assert_eq!(store.last_run().await?, Some(now)); // not updated on error

    Ok(())
}

/// Node hashes `charCodeAt`, UTF-16 code units, not UTF-8 bytes: a job name
/// outside ASCII must stagger to the same second on a Rust and a Node worker.
/// The expected values are what `hashCronJobName` in `Cron.ts` returns.
#[test]
fn hash_of_a_name_outside_ascii_is_nodes() {
    assert_eq!(hash_cron_job_name("Jöb:Ünïcode"), 0xccc1_ed81);
    // An astral character is two UTF-16 code units.
    assert_eq!(hash_cron_job_name("Job:🚀"), 0xfa8d_c2a7);
    assert_eq!(
        stagger_cron_schedule("Job:🚀", cron_time::EVERY_HOUR),
        "50 30 * * * *"
    );
}

/// Node staggers a step only when `/^\*\/(\d+)$/` matches the minute and the
/// step divides the hour; anything else keeps the schedule as written.
#[test]
fn a_minute_step_staggers_only_when_node_would() {
    let h = hash_cron_job_name("Job:Alpha");
    let sec = 1 + (h % 59);
    let phase = (h >> 8) % 5;
    let minutes: Vec<String> = (0..12).map(|i| (phase + 5 * i).to_string()).collect();
    assert_eq!(
        stagger_cron_schedule("Job:Alpha", "*/5 * * * *"),
        format!("{sec} {} * * * *", minutes.join(","))
    );
    for kept in [
        // A sign is not a digit to Node's \d.
        "*/+5 * * * *",
        // Not a number at all.
        "*/x * * * *",
        // Seven does not divide sixty.
        "*/7 * * * *",
        // Past what a step can be, and past u32.
        "*/45 * * * *",
        "*/99999999999 * * * *",
        // A step on a schedule that names an hour.
        "*/5 3 * * *",
    ] {
        assert_eq!(stagger_cron_schedule("Job:Alpha", kept), kept);
    }
}

/// A schedule has no next run past the last instant chrono can represent;
/// asking for one answers `None` rather than panicking on the overflow.
#[test]
fn next_after_at_the_end_of_time_is_none() -> Result<(), CronParseError> {
    let every_minute = CronExpression::parse(cron_time::EVERY_MINUTE)?;
    assert_eq!(
        every_minute.next_after(chrono::DateTime::<Utc>::MAX_UTC),
        None
    );
    Ok(())
}

#[test]
fn next_after_rolls_over_seconds_months_and_years() -> Result<(), Box<dyn std::error::Error>> {
    let at = |y: i32, mo: u32, d: u32, h: u32, mi: u32, s: u32| {
        Utc.with_ymd_and_hms(y, mo, d, h, mi, s)
            .single()
            .ok_or("not a date")
    };

    // Second 0 of every minute, asked at 10:59:30: the next is 11:00:00.
    let top_of_minute = CronExpression::parse("0 * * * * *")?;
    assert_eq!(
        top_of_minute.next_after(at(2026, 6, 15, 10, 59, 30)?),
        Some(at(2026, 6, 15, 11, 0, 0)?)
    );

    // The 31st skips the months without one, 30-day and February alike.
    let thirty_first = CronExpression::parse("0 0 31 * *")?;
    assert_eq!(
        thirty_first.next_after(at(2026, 4, 1, 0, 0, 0)?),
        Some(at(2026, 5, 31, 0, 0, 0)?)
    );
    assert_eq!(
        thirty_first.next_after(at(2026, 2, 1, 0, 0, 0)?),
        Some(at(2026, 3, 31, 0, 0, 0)?)
    );

    // February 29th waits for a leap year.
    let leap_day = CronExpression::parse("0 0 29 2 *")?;
    assert_eq!(
        leap_day.next_after(at(2026, 3, 1, 0, 0, 0)?),
        Some(at(2028, 2, 29, 0, 0, 0)?)
    );

    // A step as large as u32 goes no further than its start.
    let huge_step = CronExpression::parse("*/4294967295 * * * *")?;
    assert_eq!(
        huge_step.next_after(at(2026, 6, 15, 10, 0, 30)?),
        Some(at(2026, 6, 15, 11, 0, 0)?)
    );

    // Never: there is no February 30th, and nothing past chrono's last day.
    assert_eq!(
        CronExpression::parse("0 0 30 2 *")?.next_after(at(2026, 1, 1, 0, 0, 0)?),
        None
    );
    assert_eq!(
        CronExpression::parse("0 0 1 1 *")?.next_after(at(262_142, 12, 31, 0, 0, 0)?),
        None
    );
    Ok(())
}

/// `JobDictionary.setScheduled` keeps a job's first place when it is set again.
#[test]
fn registering_a_job_again_replaces_it_where_it_stands() {
    let dict = JobDictionary::new();
    let worker_queues = read_worker_queues(None, None);
    let handler: Arc<dyn ou_workers::cron::WorkerJobHandler> =
        FnJobHandler::new("noop", |_| async { Ok(()) });
    for (name, schedule) in [
        ("Job:A", "0 * * * *"),
        ("Job:B", "*/5 * * * *"),
        ("Job:A", "0 8 * * *"),
    ] {
        let _ = dict.register_cron(
            name,
            CronOptions::new(schedule),
            Arc::clone(&handler),
            false,
            &worker_queues,
            false,
        );
    }
    let listed: Vec<(String, String)> = dict
        .scheduled_jobs()
        .into_iter()
        .map(|r| (r.job_name, r.schedule))
        .collect();
    assert_eq!(
        listed,
        [
            ("Job:A".to_string(), "0 8 * * *".to_string()),
            ("Job:B".to_string(), "*/5 * * * *".to_string()),
        ]
    );
    assert_eq!(
        dict.get_scheduled("Job:A").map(|r| r.schedule),
        Some("0 8 * * *".to_string())
    );
    assert!(dict.get_scheduled("Job:C").is_none());
}
