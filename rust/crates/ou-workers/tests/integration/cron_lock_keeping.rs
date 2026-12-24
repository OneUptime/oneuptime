//! How a run keeps its cron lock (`CronLock.hold` in `CronLock.ts`): renewed
//! while the run goes on, given back once, given back by the grace after the
//! run's deadline, and the run stopped when the lock lapses. Time is paused,
//! so every renewal and grace happens at its exact instant.

use async_trait::async_trait;
use ou_workers::execution::{
    take_cron_lock, take_lease, CronLeaseError, CronLeaseStore, CronLockConfig, CronLockGuard,
    CronLockTakeResult, DeadlineReason, InMemoryCronLeaseStore, JobDeadline,
};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Node's defaults: a 60s lease, kept every 15s, given back 30s past the deadline.
const CONFIG: CronLockConfig = CronLockConfig {
    lease_duration: Duration::from_secs(60),
    renew_interval: Duration::from_secs(15),
    grace_duration: Duration::from_secs(30),
};

async fn take(
    store: &Arc<InMemoryCronLeaseStore>,
    job_name: &str,
    deadline: &JobDeadline,
) -> Result<CronLockGuard, Box<dyn std::error::Error>> {
    match take_cron_lock(
        Arc::clone(store) as Arc<dyn CronLeaseStore>,
        job_name,
        "run-1",
        deadline.clone(),
        CONFIG,
    )
    .await
    {
        CronLockTakeResult::Taken(guard) => Ok(guard),
        other => Err(format!("the free lock was not taken: {other:?}").into()),
    }
}

#[tokio::test(start_paused = true)]
async fn a_run_whose_lock_lapses_is_stopped_with_nodes_reason() -> TestResult {
    ou_testkit::trace_everything();
    let store = Arc::new(InMemoryCronLeaseStore::new());
    let deadline = JobDeadline::none();
    let CronLockTakeResult::Taken(guard) = take_cron_lock(
        Arc::clone(&store) as Arc<dyn CronLeaseStore>,
        "Job:Stolen",
        "run-1",
        deadline.clone(),
        CONFIG,
    )
    .await
    else {
        return Err("the free lock was not taken".into());
    };

    // Another run holds the lock now; the next renewal finds it gone.
    store.force_steal("Job:Stolen", "run-2", Duration::from_secs(60));
    tokio::time::sleep(Duration::from_secs(16)).await;
    assert_eq!(
        deadline.reason(),
        Some(DeadlineReason::LeaseLost(
            "Job:Stolen stopped: its lock lapsed, so another run may have started.".to_string()
        ))
    );

    // Giving it back afterwards leaves the other run's lock alone.
    guard.release().await;
    assert!(store.is_locked("Job:Stolen"));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn the_lock_is_kept_while_the_run_goes_on_and_not_after() -> TestResult {
    let store = Arc::new(InMemoryCronLeaseStore::new());
    let deadline = JobDeadline::none();
    let guard = take(&store, "Job:Long", &deadline).await?;

    // Kept at 15s, 30s and 45s.
    tokio::time::sleep(Duration::from_secs(46)).await;
    assert_eq!(store.renewals_for("Job:Long"), 3);
    assert!(store.is_locked("Job:Long"));

    guard.release().await;
    assert!(!store.is_locked("Job:Long"));
    assert!(format!("{guard:?}").contains("released: true"));
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert_eq!(store.renewals_for("Job:Long"), 3);
    assert!(!deadline.has_passed());

    // A second release gives nothing back: a later run's lock stays.
    assert!(
        store
            .try_acquire("Job:Long", "run-2", CONFIG.lease_duration)
            .await?
    );
    guard.release().await;
    assert!(store.is_locked("Job:Long"));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn the_lock_is_given_back_a_grace_after_the_deadline() -> TestResult {
    let store = Arc::new(InMemoryCronLeaseStore::new());
    let deadline = JobDeadline::none();
    let guard = take(&store, "Job:Hung", &deadline).await?;

    deadline.end(DeadlineReason::Timeout(
        "Job:Hung ran out of time".to_string(),
    ));
    tokio::time::sleep(Duration::from_secs(29)).await;
    assert!(store.is_locked("Job:Hung"), "kept through the grace");
    assert_eq!(store.renewals_for("Job:Hung"), 1);

    tokio::time::sleep(Duration::from_secs(2)).await;
    assert!(!store.is_locked("Job:Hung"), "given back at 30s");
    assert!(format!("{guard:?}").contains("released: true"));

    // The run's own release, later, finds it given back already.
    assert!(
        store
            .try_acquire("Job:Hung", "run-2", CONFIG.lease_duration)
            .await?
    );
    guard.release().await;
    assert!(store.is_locked("Job:Hung"));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_store_that_cannot_be_reached_while_keeping_is_tried_again() -> TestResult {
    ou_testkit::trace_everything();
    let store = Arc::new(InMemoryCronLeaseStore::new());
    let deadline = JobDeadline::none();
    let guard = take(&store, "Job:Flaky", &deadline).await?;

    store.set_unavailable(true);
    tokio::time::sleep(Duration::from_millis(15_500)).await;
    assert_eq!(store.renewals_for("Job:Flaky"), 0);
    assert!(!deadline.has_passed(), "nobody else can take it either");

    // A moment later, and from then on as ever.
    store.set_unavailable(false);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(store.renewals_for("Job:Flaky"), 1);
    tokio::time::sleep(Duration::from_secs(14)).await;
    assert_eq!(store.renewals_for("Job:Flaky"), 1);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(store.renewals_for("Job:Flaky"), 2);

    // Giving it back while the store is away: it lapses on its own instead.
    store.set_unavailable(true);
    guard.release().await;
    store.set_unavailable(false);
    assert!(store.is_locked("Job:Flaky"));
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(
        store.renewals_for("Job:Flaky"),
        2,
        "not kept once given back"
    );
    Ok(())
}

/// A store whose database never answers the first `in_vain` of what it is asked.
#[derive(Debug)]
struct NoAnswerAtFirst {
    in_vain: AtomicU32,
    asked: AtomicU32,
}

impl NoAnswerAtFirst {
    fn new(in_vain: u32) -> Arc<Self> {
        Arc::new(Self {
            in_vain: AtomicU32::new(in_vain),
            asked: AtomicU32::new(0),
        })
    }

    async fn answer(&self) -> Result<bool, CronLeaseError> {
        if self.asked.fetch_add(1, Ordering::SeqCst) < self.in_vain.load(Ordering::SeqCst) {
            std::future::pending::<()>().await;
        }
        Ok(true)
    }

    /// The next `times` it is asked, there is no answer.
    fn falls_silent(&self, times: u32) {
        let until = self.asked.load(Ordering::SeqCst) + times;
        self.in_vain.store(until, Ordering::SeqCst);
    }
}

#[async_trait]
impl CronLeaseStore for NoAnswerAtFirst {
    async fn try_acquire(&self, _: &str, _: &str, _: Duration) -> Result<bool, CronLeaseError> {
        self.answer().await
    }

    async fn renew(&self, _: &str, _: &str, _: Duration) -> Result<bool, CronLeaseError> {
        self.answer().await
    }

    async fn release(&self, _: &str, _: &str) -> Result<bool, CronLeaseError> {
        self.answer().await
    }
}

/// What the lease's database never answers holds no run up (#17633): the lock is asked for a
/// second time, a renewal is given up and tried again before the lease lapses, and giving the
/// lock back ends.
#[tokio::test(start_paused = true)]
async fn a_store_that_never_answers_holds_no_run_up() -> TestResult {
    let store = NoAnswerAtFirst::new(1);
    let deadline = JobDeadline::none();
    let take = |store: &Arc<NoAnswerAtFirst>| {
        let store: Arc<dyn CronLeaseStore> = Arc::clone(store) as _;
        take_cron_lock(store, "Job:Silent", "run-1", deadline.clone(), CONFIG)
    };
    let CronLockTakeResult::Taken(guard) = take(&store).await else {
        return Err("the lock was not taken over another connection".into());
    };
    assert_eq!(store.asked.load(Ordering::SeqCst), 2);

    // Asked at 15 seconds, given up at 25, and asked again at 26.
    store.falls_silent(1);
    tokio::time::sleep(Duration::from_secs(27)).await;
    assert_eq!(store.asked.load(Ordering::SeqCst), 4);
    assert!(!deadline.has_passed());

    store.falls_silent(1);
    let giving_back = tokio::time::timeout(Duration::from_secs(11), guard.release());
    giving_back.await?;

    let never = NoAnswerAtFirst::new(u32::MAX);
    let taking = tokio::time::timeout(Duration::from_secs(21), take(&never));
    assert!(matches!(taking.await?, CronLockTakeResult::Unavailable));
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn a_lock_held_or_out_of_reach_is_not_taken() -> TestResult {
    ou_testkit::trace_everything();
    let store = Arc::new(InMemoryCronLeaseStore::new());
    assert!(
        store
            .try_acquire("Job:Busy", "run-0", CONFIG.lease_duration)
            .await?
    );
    let held = take_cron_lock(
        Arc::clone(&store) as Arc<dyn CronLeaseStore>,
        "Job:Busy",
        "run-1",
        JobDeadline::none(),
        CONFIG,
    )
    .await;
    assert!(matches!(held, CronLockTakeResult::HeldByAnotherRun));

    store.set_unavailable(true);
    let away = take_cron_lock(
        Arc::clone(&store) as Arc<dyn CronLeaseStore>,
        "Job:Free",
        "run-1",
        JobDeadline::none(),
        CONFIG,
    )
    .await;
    assert!(matches!(away, CronLockTakeResult::Unavailable));
    Ok(())
}

/// Work that two runs must not do at once goes on only with the lease (#18679): not while another
/// run holds it, and not where the store does not say so. Asking for it renews it.
#[tokio::test(start_paused = true)]
async fn a_lease_says_whether_it_is_still_the_runs() -> TestResult {
    let store = Arc::new(InMemoryCronLeaseStore::new());
    let take = |owner: &'static str| {
        let store: Arc<dyn CronLeaseStore> = Arc::clone(&store) as _;
        take_lease(store, "Read:1", owner, JobDeadline::none(), CONFIG)
    };
    let lease = take("run-1").await?.ok_or("the free lease was not taken")?;
    assert!(take("run-2").await?.is_none());
    assert!(lease.is_still_held().await?);
    assert_eq!(store.renewals_for("Read:1"), 1);

    store.set_unavailable(true);
    assert!(lease.is_still_held().await.is_err());
    assert!(take("run-2").await.is_err());
    store.set_unavailable(false);

    store.force_steal("Read:1", "run-2", CONFIG.lease_duration);
    assert!(!lease.is_still_held().await?);

    // Given back, it is not the run's either, though nobody else took it.
    store.force_revoke("Read:1");
    let lease = take("run-3").await?.ok_or("the free lease was not taken")?;
    lease.release().await;
    assert!(!lease.is_still_held().await?);
    Ok(())
}

/// A store whose renewal waits until the test lets it answer that the lease
/// is gone, so the run can give the lock back while a renewal is out.
#[derive(Debug, Default)]
struct RenewalOnHold {
    renewal_started: Notify,
    renewal_may_answer: Notify,
    releases: AtomicU32,
}

#[async_trait]
impl CronLeaseStore for RenewalOnHold {
    async fn try_acquire(&self, _: &str, _: &str, _: Duration) -> Result<bool, CronLeaseError> {
        Ok(true)
    }

    async fn renew(&self, _: &str, _: &str, _: Duration) -> Result<bool, CronLeaseError> {
        self.renewal_started.notify_one();
        self.renewal_may_answer.notified().await;
        Ok(false)
    }

    async fn release(&self, _: &str, _: &str) -> Result<bool, CronLeaseError> {
        self.releases.fetch_add(1, Ordering::SeqCst);
        Ok(true)
    }
}

/// `CronLock.hold`'s `!isKept && !isReleased`: a renewal that finds the lease
/// gone because the run itself just gave it back stops nothing.
#[tokio::test(start_paused = true)]
async fn a_lock_given_back_during_a_renewal_does_not_stop_the_run() -> TestResult {
    let store = Arc::new(RenewalOnHold::default());
    let deadline = JobDeadline::none();
    let CronLockTakeResult::Taken(guard) = take_cron_lock(
        Arc::clone(&store) as Arc<dyn CronLeaseStore>,
        "Job:Done",
        "run-1",
        deadline.clone(),
        CONFIG,
    )
    .await
    else {
        return Err("the lock was not taken".into());
    };

    store.renewal_started.notified().await;
    guard.release().await;
    store.renewal_may_answer.notify_one();
    tokio::time::sleep(Duration::from_secs(60)).await;

    assert!(!deadline.has_passed());
    assert_eq!(store.releases.load(Ordering::SeqCst), 1);
    Ok(())
}
