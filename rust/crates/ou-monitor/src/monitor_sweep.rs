//! What the jobs that go through all monitors of a kind share (Node's `MonitorSweep.ts`): one run
//! at a time, whether a run may go on, and how the monitors that are due are judged: by the workers
//! of the `MonitorIngest` queue, on every server of OneUptime, or by the run itself, ten side by side.

use crate::evaluator::{Evaluation, EvaluationError, PgMonitorEvaluator};
use crate::incoming_jobs::MonitorIngestQueueSink;
use crate::ingest_jobs::{monitor_sweep_evaluation_job, IngestError};
use crate::lock_renewal::{DistributedLockRenewer, EvaluationLockGuard, LockLeaseRenewer};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_cache::DistributedLock;
use ou_jobs::EnqueueJob;
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::execution::JobDeadline;
use ou_workers::rotation::RotationRun;
use serde_json::Value;
use sqlx::postgres::PgRow;
use sqlx::Row;
use std::future::Future;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Semaphore;
use uuid::Uuid;

/// How many monitors a run judges side by side (`MONITOR_SWEEP_CONCURRENCY`).
pub const MONITOR_SWEEP_CONCURRENCY: usize = 10;

/// How many monitors a run reads at a time (`MONITOR_SWEEP_BATCH_SIZE`).
pub const SWEEP_BATCH_SIZE: i64 = 100;

/// How much text the steps of the monitors have that a run reads at a time, but for those of the
/// last one. Read, they may take seventy times as much memory.
const STEPS_AT_A_TIME_BYTES: usize = 1024 * 1024;

/// Bulk enqueue chunk size (`TelemetryQueueService.addMonitorSweepEvaluationJobsBulk`).
const SWEEP_BULK_CHUNK_SIZE: usize = 500;

/// How long a sweep holds its lock before renewal (`lockTimeout`).
pub const SWEEP_LOCK_TTL: Duration = Duration::from_secs(60);

/// How often the sweep refreshes its distributed lock lease while running.
pub const SWEEP_LOCK_REFRESH_INTERVAL: Duration = Duration::from_secs(20);

/// The statement `page`, which reads monitors by their `"_id"` with their `"monitorSteps"`, cut short
/// where these are large. [`next_page_size`] says how many monitors the next page asks for.
pub(crate) fn cut_where_steps_are_large(page: &str) -> String {
    format!(
        r#"SELECT * FROM (
               SELECT *, COUNT(*) OVER () AS "found",
                      SUM(octet_length("monitorSteps"::text)) OVER (
                          ORDER BY "_id" ROWS BETWEEN UNBOUNDED PRECEDING AND 1 PRECEDING
                      ) AS "stepsBefore"
               FROM ({page}) AS "page"
           ) AS "page"
           WHERE COALESCE("stepsBefore", 0) < {STEPS_AT_A_TIME_BYTES}
           ORDER BY "_id""#
    )
}

/// How many monitors the page after `rows` asks for, `most` of them at the most; `None` after the
/// last page. For `rows` it was `asked`. PostgreSQL measures the steps of all that are asked for, so
/// where few fit into a page the next one asks for few.
pub(crate) fn next_page_size(
    rows: &[PgRow],
    asked: i64,
    most: i64,
) -> Result<Option<i64>, sqlx::Error> {
    let found: i64 = match rows.first() {
        Some(row) => row.try_get("found")?,
        None => 0,
    };
    let came = i64::try_from(rows.len()).unwrap_or(most);
    let is_last = found < asked && came == found;
    Ok((!is_last).then(|| (2 * came).min(most)))
}

/// The sweep's lock (`Semaphore.lock` of `monitor-heartbeat-sweep`).
pub fn sweep_lock_key(job_name: &str) -> String {
    format!("mutex:monitor-heartbeat-sweep-{job_name}")
}

/// What renews a sweep's lease of `lock`, when it can be renewed.
pub(crate) fn sweep_lock_renewer(
    evaluator: &PgMonitorEvaluator,
    lock: &Arc<dyn DistributedLock>,
) -> Option<Arc<dyn LockLeaseRenewer>> {
    evaluator.lock_renewer().or_else(|| {
        lock.supports_extend().then(|| {
            Arc::new(DistributedLockRenewer::new(Arc::clone(lock))) as Arc<dyn LockLeaseRenewer>
        })
    })
}

/// Takes the lock of `job_name`'s sweep and renews it while the sweep runs, so that a large fleet is
/// not cut off after a minute. `None` while another sweep holds it.
pub(crate) async fn hold_sweep_lock(
    job_name: &str,
    lock: &Arc<dyn DistributedLock>,
    renewer: Option<Arc<dyn LockLeaseRenewer>>,
) -> Result<Option<EvaluationLockGuard>, HandlerError> {
    let taken = lock
        .acquire(&sweep_lock_key(job_name), SWEEP_LOCK_TTL)
        .await
        .map_err(|error| {
            HandlerError::failed_because(
                format!("{job_name} could not take the sweep lock: {error}"),
                &error,
            )
        })?;
    let Some(lease) = taken else {
        tracing::debug!("{job_name}: skipping tick because another sweep is running");
        return Ok(None);
    };
    Ok(Some(EvaluationLockGuard::start(
        Arc::clone(lock),
        lease,
        SWEEP_LOCK_TTL,
        SWEEP_LOCK_REFRESH_INTERVAL,
        renewer,
    )))
}

/// When a sweep started, and whether it still holds its lock.
pub(crate) struct SweepClock<'a> {
    pub(crate) started: Instant,
    pub(crate) now: DateTime<Utc>,
    pub(crate) deadline: &'a JobDeadline,
    pub(crate) guard: &'a EvaluationLockGuard,
    pub(crate) has_renewer: bool,
}

impl SweepClock<'_> {
    /// Whether the sweep still holds its lock (`mutex.isAcquired`) and its
    /// run's deadline has not passed. When a lease renewer is running, relies on
    /// `guard.is_lost()` rather than cutting off at 60s.
    pub(crate) fn is_acquired(&self) -> bool {
        if self.deadline.has_passed() || self.guard.is_lost() {
            return false;
        }
        self.has_renewer || self.started.elapsed() < SWEEP_LOCK_TTL
    }

    /// The time now, as the sweep's start and how long it has taken since.
    pub(crate) fn now(&self) -> DateTime<Utc> {
        let elapsed = ChronoDuration::from_std(self.started.elapsed()).unwrap_or_default();
        self.now + elapsed
    }

    /// Whether there is time for `monitor_id`; a sweep that keeps its `place` has it there then.
    async fn goes_on_with(
        &self,
        monitor_id: Uuid,
        place: &mut Option<&mut RotationRun<'_>>,
    ) -> bool {
        if !self.is_acquired() {
            return false;
        }
        match place {
            Some(place) => place.begin(&monitor_id.to_string(), self.deadline).await,
            None => true,
        }
    }
}

/// What came of a batch of a page's monitors, as the run's report counts it
/// (`forEachWithConcurrency`'s partial).
#[derive(Debug, Default)]
pub(crate) struct BatchCount {
    failed: u64,
    pub(crate) done: u64,
    first_error: Option<String>,
}

impl BatchCount {
    pub(crate) fn fail(&mut self, error: String) {
        self.failed += 1;
        self.first_error.get_or_insert(error);
    }

    /// Tells the run's report, when anything was tried.
    pub(crate) fn report(self, ctx: &WorkerJobContext, what: &str) {
        if self.failed > 0 || self.done > 0 {
            ctx.report
                .partial(what, self.failed, self.done, self.first_error);
        }
    }
}

/// A monitor that is due, and the check it is judged on.
pub(crate) struct DueMonitor {
    pub(crate) monitor_id: Uuid,
    pub(crate) project_id: Uuid,
    pub(crate) check: Value,
}

/// What became of the monitors of a page that were due.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct JudgedPage {
    /// Judged by the run, or handed to the queue.
    pub(crate) judged: u64,
    /// Of [`Self::judged`], those handed to the queue.
    pub(crate) dispatched: u64,
    /// Those the run had no time left for.
    pub(crate) not_started: u64,
}

/// How a sweep has the monitors that are due judged.
pub(crate) struct SweepJudges<'a> {
    pub(crate) job_name: &'static str,
    /// The kind of check, as the queue's job names it (`MonitorSweepEvaluationJobData.kind`).
    pub(crate) kind: &'static str,
    /// The queue that takes them; none when the run judges them itself
    /// (`MONITOR_SWEEP_INLINE_ONLY`).
    pub(crate) queue: Option<&'a dyn MonitorIngestQueueSink>,
    /// How many the run judges side by side.
    pub(crate) concurrency: usize,
}

impl SweepJudges<'_> {
    /// Has the monitors that are `due` judged: by the queue's workers, or with `judge` here when
    /// there is no queue or it does not take them. With a `place`, the next run starts after the
    /// last one begun.
    pub(crate) async fn judge<F, Fut>(
        &self,
        ctx: &WorkerJobContext,
        clock: &SweepClock<'_>,
        mut place: Option<&mut RotationRun<'_>>,
        due: Vec<DueMonitor>,
        judge: F,
    ) -> JudgedPage
    where
        F: Fn(Value) -> Fut,
        Fut: Future<Output = Result<Evaluation, EvaluationError>> + Send + 'static,
    {
        let count = due.len() as u64;
        let Some(last) = due.last().map(|monitor| monitor.monitor_id) else {
            return JudgedPage::default();
        };
        if let Some(queue) = self.queue {
            if !clock.goes_on_with(last, &mut place).await {
                return JudgedPage {
                    not_started: count,
                    ..JudgedPage::default()
                };
            }
            match self.enqueue(queue, &due).await {
                Ok(()) => {
                    return JudgedPage {
                        judged: count,
                        dispatched: count,
                        not_started: 0,
                    }
                }
                Err(error) => tracing::error!(
                    %error,
                    count,
                    "{} failed to bulk-enqueue {count} monitor evaluations; falling back to inline evaluation.",
                    self.job_name
                ),
            }
        }

        let turns = Arc::new(Semaphore::new(self.concurrency));
        let mut judging = Vec::with_capacity(due.len());
        for monitor in due {
            let Ok(turn) = Arc::clone(&turns).acquire_owned().await else {
                break;
            };
            if !clock.goes_on_with(monitor.monitor_id, &mut place).await {
                break;
            }
            let evaluation = judge(monitor.check);
            judging.push((
                monitor.monitor_id,
                tokio::spawn(async move {
                    let evaluated = evaluation.await;
                    drop(turn);
                    evaluated
                }),
            ));
        }
        let not_started = count - judging.len() as u64;
        let mut judgements = BatchCount::default();
        for (monitor_id, evaluated) in judging {
            match evaluated.await {
                Ok(evaluated) => match evaluated.map_err(IngestError::from) {
                    Ok(_) => judgements.done += 1,
                    Err(
                        IngestError::Retry(error)
                        | IngestError::Passing(error)
                        | IngestError::NotItsTurn(error),
                    ) => {
                        tracing::error!(
                            "{}: error processing monitor {monitor_id}: {error}",
                            self.job_name
                        );
                        judgements.fail(error);
                    }
                    Err(IngestError::Dropped(reason)) => {
                        tracing::debug!(
                            "{}: monitor {monitor_id} was not judged: {reason}",
                            self.job_name
                        );
                        judgements.done += 1;
                    }
                },
                Err(join_error) => judgements.fail(join_error.to_string()),
            }
        }
        let judged = judgements.done;
        judgements.report(ctx, "monitors");
        JudgedPage {
            judged,
            dispatched: 0,
            not_started,
        }
    }

    async fn enqueue(
        &self,
        queue: &dyn MonitorIngestQueueSink,
        due: &[DueMonitor],
    ) -> Result<(), String> {
        for chunk in due.chunks(SWEEP_BULK_CHUNK_SIZE) {
            let jobs: Vec<EnqueueJob> = chunk
                .iter()
                .map(|monitor| {
                    monitor_sweep_evaluation_job(
                        self.kind,
                        monitor.monitor_id,
                        monitor.project_id,
                        monitor.check.clone(),
                    )
                })
                .collect();
            queue.enqueue_many(&jobs).await?;
        }
        Ok(())
    }
}
