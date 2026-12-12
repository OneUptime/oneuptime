//! How a run keeps its cron lock (`CronLock.hold` in `CronLock.ts`): renewed
//! while the run goes on, given back once, given back by the grace after the
//! run's deadline, and the run stopped when the lock lapses. Time is paused,
//! so every renewal and grace happens at its exact instant.

use ou_workers::execution::{
    take_cron_lock, CronLeaseStore, CronLockConfig, CronLockTakeResult, DeadlineReason,
    InMemoryCronLeaseStore, JobDeadline,
};
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Node's defaults: a 60s lease, kept every 15s, given back 30s past the deadline.
const CONFIG: CronLockConfig = CronLockConfig {
    lease_duration: Duration::from_secs(60),
    renew_interval: Duration::from_secs(15),
    grace_duration: Duration::from_secs(30),
};

#[tokio::test(start_paused = true)]
async fn a_run_whose_lock_lapses_is_stopped_with_nodes_reason() -> TestResult {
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
