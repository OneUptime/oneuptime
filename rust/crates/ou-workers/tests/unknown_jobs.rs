//! A worker handed a job it has no handler for, during a rolling upgrade
//! (`UnknownWorkerJob.ts`): a scheduled run is skipped, retiring the schedule
//! no running server claims; a one-off job is handed back for another release.

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_workers::execution::{
    handle_unknown_worker_job, InMemoryProcessRegistry, ProcessRegistry, UnknownJobAction,
};
use ou_workers::queues::QueueName;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A registry that answers "nobody claims it" but cannot remove the schedule.
#[derive(Debug)]
struct RetirementFails;

#[async_trait]
impl ProcessRegistry for RetirementFails {
    async fn claim_schedule(
        &self,
        _: QueueName,
        _: &str,
        _: &str,
        _: Duration,
    ) -> Result<(), String> {
        Ok(())
    }

    async fn get_schedule_claim(&self, _: QueueName, _: &str) -> Result<Option<String>, String> {
        Ok(None)
    }

    async fn retire_schedule(&self, _: QueueName, _: &str, _: &str) -> Result<u64, String> {
        Err("valkey went away".to_string())
    }

    async fn active_releases(&self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
}

/// `skipScheduledRun`: when `retireUnclaimedSchedule` throws, Node logs that it
/// could not check whether a running server still schedules the job, and
/// skips the run without having retired anything.
#[tokio::test]
async fn a_scheduled_run_whose_schedule_cannot_be_retired_is_skipped_unchecked() -> TestResult {
    ou_testkit::trace_everything();
    let now = Utc::now();
    let action = handle_unknown_worker_job(
        QueueName::Worker,
        "Gone:Job",
        true,
        now,
        now,
        "18.7.0",
        &RetirementFails,
    )
    .await;
    assert_eq!(action, UnknownJobAction::SkippedRegistryUnavailable);
    Ok(())
}

#[tokio::test]
async fn a_scheduled_run_is_skipped_and_its_unclaimed_schedule_retired() -> TestResult {
    ou_testkit::trace_everything();
    let registry = InMemoryProcessRegistry::new();
    let now = Utc::now();

    // Claimed by a server of another release: that release runs it.
    registry
        .claim_schedule(
            QueueName::Worker,
            "Old:Job",
            "18.6.0",
            Duration::from_secs(60),
        )
        .await?;
    assert_eq!(
        handle_unknown_worker_job(
            QueueName::Worker,
            "Old:Job",
            true,
            now,
            now,
            "18.7.0",
            &registry
        )
        .await,
        UnknownJobAction::SkippedClaimedByOtherRelease {
            claimed_by: "18.6.0".to_string()
        }
    );

    // Unclaimed, with two schedules left behind: both are removed.
    registry.register_existing_schedule(QueueName::Worker, "Orphan:Job", 2);
    assert_eq!(
        handle_unknown_worker_job(
            QueueName::Worker,
            "Orphan:Job",
            true,
            now,
            now,
            "18.7.0",
            &registry
        )
        .await,
        UnknownJobAction::RetiredOrphanSchedule { removed_count: 2 }
    );
    assert!(registry.is_retired(QueueName::Worker, "Orphan:Job"));

    // Unclaimed with nothing left to remove: skipped, nothing retired.
    assert_eq!(
        handle_unknown_worker_job(
            QueueName::Worker,
            "Never:Scheduled",
            true,
            now,
            now,
            "18.7.0",
            &registry
        )
        .await,
        UnknownJobAction::RetiredOrphanSchedule { removed_count: 0 }
    );
    assert!(!registry.is_retired(QueueName::Worker, "Never:Scheduled"));

    // The registry cannot be read: skipped, nothing retired.
    registry.set_fail_reads(true);
    assert_eq!(
        handle_unknown_worker_job(
            QueueName::Worker,
            "Orphan:Job2",
            true,
            now,
            now,
            "18.7.0",
            &registry
        )
        .await,
        UnknownJobAction::SkippedRegistryUnavailable
    );
    Ok(())
}

#[tokio::test]
async fn a_one_off_job_is_handed_back_until_its_time_is_up() -> TestResult {
    ou_testkit::trace_everything();
    let registry = InMemoryProcessRegistry::new();
    let now = Utc::now();
    let due_a_minute_ago = now - ChronoDuration::minutes(1);
    match handle_unknown_worker_job(
        QueueName::Worker,
        "New:DataJob",
        false,
        due_a_minute_ago,
        now,
        "18.7.0",
        &registry,
    )
    .await
    {
        UnknownJobAction::DelayedForOtherReplica { delay } => {
            assert!(delay >= Duration::from_secs(5) && delay <= Duration::from_secs(60));
        }
        other => return Err(format!("expected a hand-back, got {other:?}").into()),
    }
    Ok(())
}

/// `describeRelease`: a worker that does not say its release is named as one,
/// in the reason a job it handed back for 30 minutes fails with.
#[tokio::test]
async fn a_worker_that_does_not_say_its_release_is_named_as_one() -> TestResult {
    ou_testkit::trace_everything();
    let registry = InMemoryProcessRegistry::new();
    let now = Utc::now();
    let due = now - ChronoDuration::minutes(31);
    for release in ["unknown", " "] {
        match handle_unknown_worker_job(
            QueueName::Worker,
            "Gone:DataJob",
            false,
            due,
            now,
            release,
            &registry,
        )
        .await
        {
            UnknownJobAction::FailedUnrecoverable { reason } => assert!(
                reason.contains(
                    "This worker runs a release of OneUptime that does not say its version and has nothing to run it with"
                ),
                "{reason}"
            ),
            other => return Err(format!("expected a failure, got {other:?}").into()),
        }
    }
    Ok(())
}
