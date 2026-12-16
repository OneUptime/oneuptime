//! The probe scheduling view each App replica writes into the `probe-scheduling-metrics`
//! hash (#14584), read back as `/api/probe/work-status` reads it: a replica that answers
//! the probes busy for most of their work, minutes on end, is told, and since when.

use chrono::{DateTime, Utc};
use fred::interfaces::HashesInterface;
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_domain_core::probe_valkey::{read_probe_work_status, read_scheduling_views};
use ou_monitor::probe_extras::{
    ProbeSchedulingLaneState, ProbeSchedulingMetrics, PROBE_SCHEDULING_METRICS_KEY,
};
use ou_monitor::probe_refusal_alarm::SchedulingOutcome;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// 2027-01-15T08:00:00.000Z.
const START: i64 = 1_800_000_000_000;
const MINUTE: i64 = 60_000;

/// A replica whose clock the test turns, writing its view into `cache`, its work lane's
/// 32 slots all taken.
fn replica(
    name: &str,
    cache: Arc<dyn CacheBackend>,
    clock: &Arc<AtomicI64>,
) -> ProbeSchedulingMetrics {
    let now = Arc::clone(clock);
    let metrics = ProbeSchedulingMetrics::new(name)
        .with_publisher(cache)
        .with_clock(Arc::new(move || now.load(Ordering::SeqCst)));
    metrics.observe(Arc::new(|lane: &str| ProbeSchedulingLaneState {
        running: if lane == "work" { 32 } else { 0 },
        waiting: 0,
        max_concurrent_requests: 32,
    }));
    metrics
}

fn at(ms: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_millis(ms).unwrap_or_default()
}

/// Four minutes in which the work lane answers every request of five probes busy: the
/// alarm is raised, the replica's view carries the episode, and a probe's page reads that
/// OneUptime has refused the probes their work since the first refusal. Once it hands out
/// work again, ten minutes on, the page no longer says so.
#[tokio::test]
async fn a_replica_refusing_most_work_for_minutes_is_read_back_as_refusing_since_then() -> TestResult
{
    let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(100));
    let clock = Arc::new(AtomicI64::new(START));
    let metrics = replica("app-1:42", Arc::clone(&cache), &clock);
    for minute in 0..4 {
        for request in 0..5 {
            clock.store(START + minute * MINUTE + request * 1_000, Ordering::SeqCst);
            let probe = format!("probe-{request}");
            metrics.note_outcome("work", SchedulingOutcome::Refused, Some(&probe));
        }
    }
    let now = START + 4 * MINUTE;
    metrics.publish(at(now)).await;

    let (is_known, refused_since) = read_probe_work_status(Some(&cache), now).await;
    assert!(is_known);
    assert_eq!(refused_since.as_deref(), Some("2027-01-15T08:00:00.000Z"));
    let views = read_scheduling_views(Some(&cache), now)
        .await
        .ok_or("the views are read")?;
    let view = views.first().ok_or("this replica's view")?;
    assert_eq!(view["replica"], "app-1:42");
    assert_eq!(view["refusalEpisodes"][0]["lane"], "work");
    assert_eq!(view["refusalEpisodes"][0]["since"], START);
    assert_eq!(view["refusalEpisodes"][0]["isRefusingNow"], true);
    assert_eq!(view["refusalEpisodes"][0]["probes"], 5);
    assert_eq!(view["lanes"]["work"]["running"], 32);

    // Twenty minutes in, a request is given a slot: the run is over, and its last
    // refusing minute is more than ten minutes past.
    let later = START + 20 * MINUTE;
    clock.store(later, Ordering::SeqCst);
    metrics.note_outcome("work", SchedulingOutcome::Granted, Some("probe-0"));
    metrics.publish(at(later)).await;
    assert_eq!(
        read_probe_work_status(Some(&cache), later).await,
        (true, None)
    );

    // A view not written in the last 30 seconds is a replica's that stopped.
    let views = read_scheduling_views(Some(&cache), later + 31_000)
        .await
        .ok_or("the views are read")?;
    assert!(views.is_empty());
    Ok(())
}

/// On Valkey, a replica's view is a field of the one hash Node's readers read, under the
/// replica's name, and is read back as a view.
#[tokio::test]
async fn a_replica_writes_its_view_into_the_hash_on_valkey() -> TestResult {
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let cache: Arc<dyn CacheBackend> = valkey.clone();
    let name = format!("test-replica-{}", uuid::Uuid::new_v4().simple());
    let clock = Arc::new(AtomicI64::new(Utc::now().timestamp_millis()));
    let metrics = replica(&name, Arc::clone(&cache), &clock);
    metrics.record_slot_wait("monitor-list", 3.0);
    let now = Utc::now();
    metrics.publish(now).await;

    let entries = valkey.hash_entries(PROBE_SCHEDULING_METRICS_KEY).await;
    let views = read_scheduling_views(Some(&cache), now.timestamp_millis()).await;
    let (is_known, _) = read_probe_work_status(Some(&cache), now.timestamp_millis()).await;
    let _: Result<i64, _> = valkey
        .client()
        .hdel(PROBE_SCHEDULING_METRICS_KEY, name.as_str())
        .await;

    assert!(entries?.contains_key(&name));
    let views = views.ok_or("the views are read")?;
    let view = views
        .iter()
        .find(|view| view["replica"] == name.as_str())
        .ok_or("this replica's view is read back")?;
    assert_eq!(view["lanes"]["monitor-list"]["slotWaitMs"]["count"], 1);
    assert_eq!(view["lanes"]["work"]["maxConcurrentRequests"], 32);
    assert!(is_known);
    Ok(())
}
