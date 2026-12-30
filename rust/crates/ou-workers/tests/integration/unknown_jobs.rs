//! A worker handed a job it has no handler for, during a rolling upgrade
//! (`UnknownWorkerJob.ts`): a scheduled run is skipped, retiring the schedule
//! no running server claims; a one-off job is handed back for another release.

use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_jobs::EnqueueJob;
use ou_workers::consumers::telemetry::TELEMETRY_HANDLER_NAME;
use ou_workers::cron::{FnJobHandler, HandlerError};
use ou_workers::execution::{
    hand_back_unknown_job, handle_unknown_worker_job, InMemoryCronLeaseStore,
    InMemoryProcessRegistry, InMemoryRunRecorder, ProcessRegistry, UnknownJobAction,
    UNKNOWN_JOB_WARN_EVERY_MS,
};
use ou_workers::owner_dispatch::{InMemoryOwnerProbeRunner, OwnerNotificationDispatcher};
use ou_workers::queues::QueueName;
use ou_workers::{
    InMemoryJobStatus, InMemoryQueueBackend, JobProcessOutcome, WorkerConfig, WorkerQueueBackend,
    WorkerRuntime,
};
use parking_lot::Mutex;
use serde_json::json;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use tracing::instrument::WithSubscriber;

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

/// What is logged while `work` runs, one line for each event, as a plain
/// subscriber writes it.
async fn logged_while(
    work: impl Future<Output = ()>,
) -> Result<Vec<String>, std::string::FromUtf8Error> {
    #[derive(Clone, Default)]
    struct Lines(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for Lines {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let lines = Lines::default();
    let writer = lines.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .without_time()
        .with_target(false)
        .finish();
    work.with_subscriber(subscriber).await;
    let text = String::from_utf8(lines.0.lock().clone())?;
    Ok(text.lines().map(str::to_string).collect())
}

/// Hands back the job named `job_name`, due at `due`, at `now`.
async fn hand_back(job_name: &str, due: DateTime<Utc>, now: DateTime<Utc>) -> UnknownJobAction {
    let registry = InMemoryProcessRegistry::new();
    handle_unknown_worker_job(
        QueueName::Worker,
        job_name,
        false,
        due,
        now,
        "18.7.0",
        &registry,
    )
    .await
}

/// How many of `lines` warn that the job named `job_name` was handed back.
fn hand_backs_of(lines: &[String], job_name: &str) -> usize {
    let warning = format!("Handed a job named \"{job_name}\" back to the Worker queue");
    lines.iter().filter(|line| line.contains(&warning)).count()
}

/// `UnknownQueueJob.warn`: a job handed back again and again is warned of
/// once in 15 minutes, by each process, however often it comes back; each
/// job on its own. A process remembers the last 5,000 jobs it warned of:
/// past that, the job it first warned of is forgotten, and warned of again
/// when it comes back. (One test, as the jobs remembered are the process's.)
#[tokio::test]
async fn a_job_handed_back_again_and_again_is_warned_of_once_in_fifteen_minutes() -> TestResult {
    let due = Utc::now();
    let every = ChronoDuration::milliseconds(UNKNOWN_JOB_WARN_EVERY_MS);
    let later = |minutes| due + ChronoDuration::minutes(minutes);
    let lines = logged_while(async {
        for at in [due, later(1), due + every - ChronoDuration::milliseconds(1)] {
            hand_back("Again:DataJob", due, at).await;
        }
        hand_back("Other:DataJob", due, later(1)).await;
        hand_back("Again:DataJob", due, due + every).await;
        hand_back("Again:DataJob", due, later(16)).await;
    })
    .await?;
    assert_eq!(hand_backs_of(&lines, "Again:DataJob"), 2, "{lines:?}");
    assert_eq!(hand_backs_of(&lines, "Other:DataJob"), 1, "{lines:?}");
    // Once its time is up the job fails, which is not a warning held back.
    match hand_back("Again:DataJob", due, later(31)).await {
        UnknownJobAction::FailedUnrecoverable { .. } => {}
        other => return Err(format!("expected a failure, got {other:?}").into()),
    }

    // 5,000 jobs more than those warned of so far (and a few the other
    // tests may warn of meanwhile) forget them; the last is remembered.
    let lines = logged_while(async {
        for job in 0..5_100 {
            hand_back(&format!("Many:{job}"), due, due).await;
        }
        hand_back("Other:DataJob", due, later(2)).await;
        hand_back("Many:5099", due, later(2)).await;
    })
    .await?;
    assert_eq!(hand_backs_of(&lines, "Other:DataJob"), 1);
    assert_eq!(hand_backs_of(&lines, "Many:5099"), 1);
    Ok(())
}

/// An unknown telemetry `type` from a newer release (`HandlerError::UnknownToThisRelease`, #5546,
/// #21283) is handed back to the `Telemetry` queue without burning retry attempts while within its
/// 30-minute window, and fails permanently once that window has elapsed.
#[tokio::test]
async fn an_unknown_telemetry_type_is_handed_back_until_its_window_expires() -> TestResult {
    let config = WorkerConfig::from_env(&EnvSource::from_pairs([
        ("APP_VERSION", "18.8.0"),
        ("WORKER_QUEUES", "Telemetry"),
    ]));
    let queue = Arc::new(InMemoryQueueBackend::new());
    let runtime = WorkerRuntime::new(
        config,
        Arc::clone(&queue) as Arc<dyn WorkerQueueBackend>,
        Arc::new(InMemoryCronLeaseStore::new()),
        Arc::new(LocalCacheBackend::new(1_000)),
        Arc::new(InMemoryProcessRegistry::new()),
        Arc::new(InMemoryRunRecorder::new()),
        Arc::new(OwnerNotificationDispatcher::with_default_jobs(Arc::new(
            InMemoryOwnerProbeRunner::new(),
        ))),
    );
    runtime.open_boot_gate();
    runtime.dictionary().register_handler(
        TELEMETRY_HANDLER_NAME,
        None,
        FnJobHandler::new("telemetry-unknown", |_| async {
            Err(HandlerError::UnknownToThisRelease {
                what: "telemetry of type \"future-signal\"".to_string(),
            })
        }),
    );

    // 1. Fresh unknown telemetry job is delayed (5s..60s) and NOT failed or attempt-charged.
    let fresh_id = queue
        .enqueue(&EnqueueJob::new(
            QueueName::Telemetry.as_str(),
            json!({
                "jobName": TELEMETRY_HANDLER_NAME,
                "data": { "type": "future-signal", "bodyKey": "staged:keep-me" },
            }),
        ))
        .await?
        .ok_or("expected fresh Telemetry job id")?;
    let outcome = runtime
        .process_next_job(QueueName::Telemetry)
        .await?
        .ok_or("expected Telemetry job to be processed")?;
    match outcome {
        JobProcessOutcome::Unknown {
            job_id,
            job_name,
            action: UnknownJobAction::DelayedForOtherReplica { delay },
        } => {
            assert_eq!(job_id, fresh_id);
            assert_eq!(job_name, TELEMETRY_HANDLER_NAME);
            assert!(
                delay >= Duration::from_secs(5) && delay <= Duration::from_secs(60),
                "unexpected hand-back delay: {delay:?}"
            );
        }
        other => return Err(format!("expected DelayedForOtherReplica, got {other:?}").into()),
    }
    let fresh_row = queue
        .get_job(fresh_id)
        .ok_or("handed-back Telemetry job missing")?;
    assert_eq!(fresh_row.status, InMemoryJobStatus::Queued);
    assert_eq!(fresh_row.attempts, 0);
    assert!(queue.failures().is_empty());
    assert!(queue.dead_letters().is_empty());

    // 2. An unknown telemetry job past the 30-minute hand-back window fails permanently.
    let expired_due = (Utc::now() - ChronoDuration::minutes(31)).to_rfc3339();
    let mut expired_job = EnqueueJob::new(
        QueueName::Telemetry.as_str(),
        json!({
            "jobName": TELEMETRY_HANDLER_NAME,
            "dueAt": expired_due,
            "data": { "type": "future-signal" },
        }),
    );
    expired_job.max_attempts = 1;
    let expired_id = queue
        .enqueue(&expired_job)
        .await?
        .ok_or("expected expired Telemetry job id")?;
    let outcome = runtime
        .process_next_job(QueueName::Telemetry)
        .await?
        .ok_or("expected expired Telemetry job to be processed")?;
    match outcome {
        JobProcessOutcome::Unknown {
            job_id,
            action: UnknownJobAction::FailedUnrecoverable { reason },
            ..
        } => {
            assert_eq!(job_id, expired_id);
            assert!(
                reason.contains("telemetry of type \"future-signal\""),
                "{reason}"
            );
            assert!(reason.contains("30 minutes"), "{reason}");
        }
        other => return Err(format!("expected FailedUnrecoverable, got {other:?}").into()),
    }
    let expired_row = queue
        .get_job(expired_id)
        .ok_or("expired Telemetry job missing")?;
    assert_eq!(expired_row.status, InMemoryJobStatus::DeadLetter);
    assert_eq!(queue.failures().len(), 1);
    assert_eq!(queue.dead_letters().len(), 1);

    // 3. `hand_back_unknown_job` throttles warnings per queue + description.
    let now = Utc::now();
    let lines = logged_while(async {
        hand_back_unknown_job(
            QueueName::Telemetry,
            "telemetry of type \"future-signal-warn\"",
            now,
            now,
            "18.8.0",
        );
        hand_back_unknown_job(
            QueueName::Telemetry,
            "telemetry of type \"future-signal-warn\"",
            now,
            now + ChronoDuration::minutes(1),
            "18.8.0",
        );
    })
    .await?;
    let warn_count = lines
        .iter()
        .filter(|line| {
            line.contains(
                "Handed telemetry of type \"future-signal-warn\" back to the Telemetry queue",
            )
        })
        .count();
    assert_eq!(warn_count, 1, "{lines:?}");
    Ok(())
}
