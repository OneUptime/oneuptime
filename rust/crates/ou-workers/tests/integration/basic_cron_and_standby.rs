//! The local in-process timers (`BasicCron.ts`) and the ServerAlerts standby
//! they run (`ServerAlertsStandby.ts`). Timers run on paused time, so each
//! wait and jitter elapses exactly; every log line is on.

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, SecondsFormat, TimeZone, Utc};
use ou_cache::{CacheBackend, CacheError, LocalCacheBackend};
use ou_runtime::app_metrics::cron;
use ou_workers::cron::{
    run_server_alerts_standby, BasicCronOptions, BasicCronRegistry, BasicCronTask, FnBasicCronTask,
    InMemoryServerAlertsCheckStore, ServerAlertsCheckStore, OWN_CHECK_SERVER_ALERTS_KEY,
};
use ou_workers::CacheServerAlertsCheckStore;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A schedule that never comes round: February 30th.
const NEVER: &str = "0 0 30 2 *";

fn counting_task(ticks: &Arc<AtomicU32>) -> Arc<dyn BasicCronTask> {
    let ticks = Arc::clone(ticks);
    FnBasicCronTask::new("counting", move || {
        let ticks = Arc::clone(&ticks);
        async move {
            ticks.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    })
}

#[tokio::test(start_paused = true)]
async fn a_job_run_on_startup_without_jitter_ticks_at_once() -> TestResult {
    let registry = BasicCronRegistry::new();
    let ticks = Arc::new(AtomicU32::new(0));
    let mut options = BasicCronOptions::new(NEVER);
    options.run_on_startup = true;
    registry.schedule("Job:Startup", options, counting_task(&ticks))?;

    tokio::time::sleep(Duration::from_millis(1)).await;
    assert_eq!(ticks.load(Ordering::SeqCst), 1);

    // Its schedule names no later time: the timer is done, but the job still
    // runs when asked.
    tokio::time::sleep(Duration::from_secs(400 * 24 * 3600)).await;
    assert_eq!(ticks.load(Ordering::SeqCst), 1);
    assert!(registry.run_now("Job:Startup").await);
    assert_eq!(ticks.load(Ordering::SeqCst), 2);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn shutdown_during_the_startup_jitter_runs_nothing() -> TestResult {
    let registry = BasicCronRegistry::new();
    let ticks = Arc::new(AtomicU32::new(0));
    let mut options = BasicCronOptions::new("* * * * * *");
    options.run_on_startup = true;
    options.jitter_ms = 10_000;
    registry.schedule("Job:Jittery", options, counting_task(&ticks))?;

    tokio::time::sleep(Duration::from_secs(1)).await;
    registry.shutdown_all();
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(ticks.load(Ordering::SeqCst), 0);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_scheduled_tick_waits_for_its_jitter_and_none_follow_shutdown() -> TestResult {
    let registry = BasicCronRegistry::new();
    let ticks = Arc::new(AtomicU32::new(0));
    let mut options = BasicCronOptions::new("* * * * * *");
    options.jitter_ms = 5_000;
    registry.schedule("Job:EverySecond", options, counting_task(&ticks))?;

    // At most a second to the tick, then five of jitter.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!(ticks.load(Ordering::SeqCst), 0);
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert!(ticks.load(Ordering::SeqCst) >= 1);

    registry.shutdown_all();
    let seen = ticks.load(Ordering::SeqCst);
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(ticks.load(Ordering::SeqCst), seen);
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn scheduled_ticks_without_jitter_come_each_time() -> TestResult {
    let registry = BasicCronRegistry::new();
    let ticks = Arc::new(AtomicU32::new(0));
    registry.schedule(
        "Job:EverySecond",
        BasicCronOptions::new("* * * * * *"),
        counting_task(&ticks),
    )?;
    tokio::time::sleep(Duration::from_millis(2_500)).await;
    assert!(ticks.load(Ordering::SeqCst) >= 2);
    registry.shutdown_all();
    tokio::time::sleep(Duration::from_secs(1)).await;
    Ok(())
}

/// Each tick is counted in the scheduled-job metrics of the Monitor OneUptime page, as
/// `runInstrumentedCronTick` counted it (`cron.runner` `node_cron`): by how it ended, with
/// how long it took.
#[tokio::test(start_paused = true)]
async fn each_tick_is_counted_in_the_cron_metrics() -> TestResult {
    let registry = BasicCronRegistry::new();
    let ticks = Arc::new(AtomicU32::new(0));
    let fails_first = {
        let ticks = Arc::clone(&ticks);
        FnBasicCronTask::new("fails-first", move || {
            let ticks = Arc::clone(&ticks);
            async move {
                if ticks.fetch_add(1, Ordering::SeqCst) == 0 {
                    Err("the first tick broke".to_string())
                } else {
                    Ok(())
                }
            }
        })
    };
    let mut options = BasicCronOptions::new(NEVER);
    options.run_on_startup = true;
    registry.schedule("Job:CountedTicks", options, fails_first)?;
    tokio::time::sleep(Duration::from_millis(1)).await;
    assert!(registry.run_now("Job:CountedTicks").await);
    assert_eq!(ticks.load(Ordering::SeqCst), 2);

    let of = |outcome: &'static str| {
        [
            ("cron.job", "Job:CountedTicks"),
            ("cron.runner", "node_cron"),
            ("outcome", outcome),
        ]
    };
    assert_eq!(cron::RUN_COUNT.sum_of(&of("error")), 1.0);
    assert_eq!(cron::RUN_COUNT.sum_of(&of("success")), 1.0);
    assert_eq!(cron::RUN_DURATION.count_of(&of("error")), 1);
    assert_eq!(cron::RUN_DURATION.count_of(&of("success")), 1);
    assert_eq!(cron::RUN_COUNT.sum_of(&of("skipped")), 0.0);
    registry.shutdown_all();
    Ok(())
}

/// `runGuardedTick`: never two ticks at once. Asked for out of schedule while
/// one runs, the job runs once more when it ends; a scheduled tick is skipped.
#[tokio::test]
async fn a_tick_asked_for_while_one_runs_is_coalesced_or_skipped() -> TestResult {
    ou_testkit::trace_everything();
    let registry = Arc::new(BasicCronRegistry::new());
    let ticks = Arc::new(AtomicU32::new(0));
    let release = Arc::new(Notify::new());
    let task = {
        let ticks = Arc::clone(&ticks);
        let release = Arc::clone(&release);
        FnBasicCronTask::new("slow", move || {
            let ticks = Arc::clone(&ticks);
            let release = Arc::clone(&release);
            async move {
                if ticks.fetch_add(1, Ordering::SeqCst) == 0 {
                    release.notified().await;
                }
                Ok(())
            }
        })
    };
    registry.schedule("Job:Slow", BasicCronOptions::new(NEVER), task)?;

    let first = {
        let registry = Arc::clone(&registry);
        tokio::spawn(async move { registry.run_now("Job:Slow").await })
    };
    while ticks.load(Ordering::SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    assert!(!registry.run_now("Job:Slow").await, "coalesced");
    assert!(!registry.run_now("Job:Slow").await, "still one follow-up");
    assert!(
        !registry.trigger_scheduled_tick("Job:Slow").await,
        "skipped"
    );

    release.notify_one();
    assert!(first.await?);
    assert_eq!(
        ticks.load(Ordering::SeqCst),
        2,
        "the tick and one follow-up"
    );
    Ok(())
}

async fn alert_check_succeeds() -> Result<(), String> {
    Ok(())
}

async fn alert_check_fails() -> Result<(), String> {
    Err("SMTP refused the message".to_string())
}

#[tokio::test]
async fn the_standby_runs_the_alerts_only_when_the_queues_have_not() -> TestResult {
    ou_testkit::trace_everything();
    let store = InMemoryServerAlertsCheckStore::new();
    let now = Utc
        .with_ymd_and_hms(2026, 6, 15, 12, 0, 0)
        .single()
        .ok_or("not a date")?;
    let up = 10 * 60 * 1000;

    // The process has not run seven minutes yet: the queues get their chance.
    assert!(!run_server_alerts_standby(now, 6 * 60 * 1000, &store, alert_check_succeeds).await);

    // When the last run cannot be read, it stands by.
    store.set_fail_reads(true);
    assert!(!run_server_alerts_standby(now, up, &store, alert_check_succeeds).await);
    store.set_fail_reads(false);

    // Never run: it runs them; a failed check is not recorded as a run.
    assert!(run_server_alerts_standby(now, up, &store, alert_check_fails).await);
    assert_eq!(store.last_run().await?, None);
    assert!(run_server_alerts_standby(now, up, &store, alert_check_succeeds).await);
    assert_eq!(store.last_run().await?, Some(now));

    // Ran three minutes ago: it stands by.
    let later = now + ChronoDuration::minutes(3);
    assert!(!run_server_alerts_standby(later, up, &store, alert_check_succeeds).await);

    // Ran eight minutes ago: the queues have stalled, so it runs them again.
    let much_later = now + ChronoDuration::minutes(8);
    assert!(run_server_alerts_standby(much_later, up, &store, alert_check_succeeds).await);
    assert_eq!(store.last_run().await?, Some(much_later));
    Ok(())
}

#[tokio::test]
async fn cache_server_alerts_check_store_round_trips_node_own_check_key() -> TestResult {
    let cache = Arc::new(ou_cache::LocalCacheBackend::new(32));
    let key = format!("test-own-check-{}", uuid::Uuid::new_v4());
    let store = ou_workers::CacheServerAlertsCheckStore::new(cache.clone()).with_key(key.clone());
    assert_eq!(store.last_run().await?, None);
    let at = chrono::DateTime::from_timestamp_millis(1_765_584_000_123).ok_or("valid timestamp")?;
    store.record_run(at).await?;
    assert_eq!(store.last_run().await?, Some(at));
    assert_eq!(
        ou_cache::CacheBackend::get(cache.as_ref(), &key)
            .await?
            .as_deref(),
        Some("2025-12-13T00:00:00.123Z")
    );
    Ok(())
}

/// A Valkey that can be away.
#[derive(Debug)]
struct SometimesAway {
    kept: LocalCacheBackend,
    is_away: AtomicBool,
}

impl SometimesAway {
    fn answers(&self) -> Result<&LocalCacheBackend, CacheError> {
        if self.is_away.load(Ordering::SeqCst) {
            return Err(CacheError::Away("stopped".to_string()));
        }
        Ok(&self.kept)
    }
}

#[async_trait]
impl CacheBackend for SometimesAway {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.answers()?.get(key).await
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        self.answers()?.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.answers()?.delete(key).await
    }
}

/// While Valkey is away nobody can say when the job last ran: the standby goes
/// by the newest run it knows of, and looks itself when that was long ago.
#[tokio::test]
async fn while_valkey_is_away_the_standby_goes_by_the_newest_run_it_knows_of() -> TestResult {
    let cache = Arc::new(SometimesAway {
        kept: LocalCacheBackend::new(32),
        is_away: AtomicBool::new(false),
    });
    let store = CacheServerAlertsCheckStore::new(Arc::clone(&cache) as Arc<dyn CacheBackend>);
    let up = 20 * 60 * 1000;
    let now = Utc::now();
    let looks_at = |minutes: i64| {
        let at = now + ChronoDuration::minutes(minutes);
        let store = store.clone();
        async move { run_server_alerts_standby(at, up, &store, alert_check_succeeds).await }
    };
    let iso = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let hour = Duration::from_secs(3_600);
    cache.set(OWN_CHECK_SERVER_ALERTS_KEY, iso, hour).await?;
    assert!(!looks_at(1).await);

    cache.is_away.store(true, Ordering::SeqCst);
    assert!(!looks_at(6).await);
    assert!(looks_at(8).await);
    // Its own look counts as a run, so it does not look every minute.
    assert!(!looks_at(9).await);
    assert!(looks_at(16).await);

    // Valkey is back, and with it the job's own word.
    cache.is_away.store(false, Ordering::SeqCst);
    let ran = now + ChronoDuration::minutes(17);
    let iso = ran.to_rfc3339_opts(SecondsFormat::Millis, true);
    cache.set(OWN_CHECK_SERVER_ALERTS_KEY, iso, hour).await?;
    assert!(!looks_at(23).await);
    Ok(())
}
