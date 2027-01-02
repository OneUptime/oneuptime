//! Writes the incidents and alerts that a check decided to open and that PostgreSQL did not take
//! then ([`crate::records`], #17754). Each is tried again by itself, so one that cannot be written
//! holds up no other. A check of the monitor may take one back while it waits: both hold the
//! monitor.

use crate::evaluator::PgMonitorEvaluator;
use crate::lock_renewal::EvaluationLockGuard;
use crate::records::{write_may_pass, RecordsError, WaitingRecord, WAITING_RECORDS_QUEUE};
use crate::tries::wait_for_next_try;
use async_trait::async_trait;
use ou_jobs::{list_job, list_of_job, PgJobQueue};
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::queues::QueueName;
use ou_workers::WorkerRuntime;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::Instant;
use uuid::Uuid;

/// How long a job goes on before it queues again. A server that stops gives its jobs longer.
const JOB_WORKS_FOR: Duration = Duration::from_secs(20);

/// How soon a monitor that is busy with a check is looked at again, and a record for whose texts
/// there is no memory.
const BUSY_MONITOR_TRIED_AGAIN_AFTER: Duration = Duration::from_secs(1);

/// Writes the records that wait.
#[derive(Debug, Clone)]
pub struct WaitingRecords {
    evaluator: PgMonitorEvaluator,
    queue: PgJobQueue,
}

impl WaitingRecords {
    pub fn new(evaluator: PgMonitorEvaluator) -> Self {
        Self {
            queue: PgJobQueue::new(evaluator.pool().clone()),
            evaluator,
        }
    }

    /// Has `runtime` write them.
    pub fn register(self, runtime: &WorkerRuntime) {
        let name = WAITING_RECORDS_QUEUE;
        // The time any job has: a list is worked at for JOB_WORKS_FOR, then queued again.
        runtime
            .dictionary()
            .register_handler(name, None, Arc::new(self));
        runtime.also_work_raw_queue(name, QueueName::MonitorIngest, name);
    }

    /// Writes what is due of the monitor's that `list` names. Its job is queued again when some
    /// are left, for when the next one is due.
    async fn work(&self, list: &str) -> Result<(), RecordsError> {
        let Ok(monitor_id) = Uuid::parse_str(list) else {
            return Ok(());
        };
        let wait = match self.evaluator.hold_lock(monitor_id).await {
            Ok(guard) => {
                let wait = self.write_due(monitor_id, &guard).await;
                guard.release().await;
                wait?
            }
            Err(error) => {
                tracing::debug!(%monitor_id, %error, "The monitor's records wait a moment longer");
                Some(BUSY_MONITOR_TRIED_AGAIN_AFTER)
            }
        };
        if let Some(wait) = wait {
            let next = list_job(WAITING_RECORDS_QUEUE, list, wait);
            self.queue.enqueue(&next).await?;
        }
        Ok(())
    }

    /// How long until the next one is due, when some are left.
    async fn write_due(
        &self,
        monitor_id: Uuid,
        guard: &EvaluationLockGuard,
    ) -> Result<Option<Duration>, RecordsError> {
        let waiting = self.evaluator.records().waiting_records(monitor_id).await?;
        if waiting.is_empty() {
            return Ok(None);
        }
        let monitor: Option<(Option<String>,)> = sqlx::query_as(
            r#"SELECT "monitorType" FROM "Monitor" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(monitor_id)
        .fetch_optional(self.evaluator.pool())
        .await?;
        let monitor_type = monitor.map(|(monitor_type,)| monitor_type.unwrap_or_default());
        let until = Instant::now() + JOB_WORKS_FOR;
        let mut next: Option<Duration> = None;
        for one in waiting {
            let wait = if !one.wait.is_zero() {
                Some(one.wait)
            } else if Instant::now() >= until || guard.ensure_held().is_err() {
                Some(Duration::ZERO)
            } else {
                self.write_one(one, monitor_type.as_deref()).await?
            };
            next = next.into_iter().chain(wait).min();
        }
        Ok(next)
    }

    /// Tries to write a record: None when it is done with, else for how long it waits.
    async fn write_one(
        &self,
        mut waiting: WaitingRecord,
        monitor_type: Option<&str>,
    ) -> Result<Option<Duration>, RecordsError> {
        let records = self.evaluator.records();
        let is_wanted = !records.is_disabled(waiting.record.kind);
        let Some(monitor_type) = monitor_type.filter(|_| is_wanted) else {
            tracing::info!(
                "{} - An {} that waited to be written is dropped: the monitor is deleted, or the server opens none any more.",
                waiting.record.monitor_id,
                waiting.record.kind.noun()
            );
            records.take_back(&waiting).await?;
            return Ok(None);
        };
        let Some(_memory) = waiting.record.memory() else {
            return Ok(Some(BUSY_MONITOR_TRIED_AGAIN_AFTER));
        };
        let Some(tries) = self.queue.count_try_in_list(waiting.item_id).await? else {
            return Ok(None);
        };
        waiting.tries = tries;
        let Err(error) = records.write(&waiting.record).await else {
            records.take_back(&waiting).await?;
            tracing::info!(
                record_id = %waiting.record.id,
                "{} - Created the {} that could not be written before.",
                waiting.record.monitor_id,
                waiting.record.kind.noun()
            );
            return Ok(None);
        };
        // The check that decided to open it tried first.
        let failures = u64::try_from(tries).unwrap_or_default() + 1;
        if let Some(wait) = wait_for_next_try(failures, write_may_pass(&error)) {
            tracing::warn!(
                "{} - Failed to create {}. It is tried again in {wait:?}: {error}",
                waiting.record.monitor_id,
                waiting.record.kind.noun()
            );
            records.try_again_in(&waiting, wait).await?;
            return Ok(Some(wait));
        }
        self.evaluator
            .give_up_record(&waiting, monitor_type, &error.into())
            .await?;
        records.take_back(&waiting).await?;
        Ok(None)
    }
}

#[async_trait]
impl WorkerJobHandler for WaitingRecords {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let Some(list) = list_of_job(&ctx.payload) else {
            return Ok(());
        };
        let worked = self.work(list).await;
        worked.map_err(|error| HandlerError::caused_by(&error))
    }
}
