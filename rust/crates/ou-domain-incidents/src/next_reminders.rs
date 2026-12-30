//! When the open records of a project are next reminded of, once its reminder rules changed.
//!
//! The first rule that matches a record decides its reminders, so a rule that is made, changed,
//! moved or deleted can give any open record another time. A job works them all out again
//! ([`WORK_OUT_NEXT_REMINDERS_JOB`]). It is queued in the transaction that writes the rule, and is
//! tried again until each record is done: nobody who saves a rule waits for it, and a server that
//! stops leaves none out. Node worked them out before it answered, and left what failed.

use crate::rules::{refresh_open_records_for_reminder_rule, ReminderRecordKind};
use chrono::{DateTime, Duration, Utc};
use ou_jobs::{EnqueueJob, JobError, PgJobQueue};
use ou_workers::cron::{HandlerError, WorkerJobContext};
use ou_workers::executors::support::failed;
use ou_workers::queues::QueueName;
use serde::{Deserialize, Serialize};
use serde_json::json;
use sqlx::{PgConnection, PgPool};
use uuid::Uuid;

/// The job that works out the next reminders of a project's open records again.
pub(crate) const WORK_OUT_NEXT_REMINDERS_JOB: &str = "ReminderRule:WorkOutNextReminders";

/// The soonest a rule reminds after it changed: its interval is a minute at least.
const SOONEST_REMINDER: Duration = Duration::minutes(1);

/// A change of the reminder rules a project has for one kind of record.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReminderRulesChange {
    pub(crate) kind: ReminderRecordKind,
    pub(crate) project_id: Uuid,
    pub(crate) changed_at: DateTime<Utc>,
}

impl ReminderRulesChange {
    /// Queues the job in the transaction that `conn` is in. Of several changes one job waits, told
    /// of the last, and it begins once a run for an earlier one has ended: whichever comes last
    /// finds the rules as all of them left them.
    pub(crate) async fn queue_on(&self, conn: &mut PgConnection) -> Result<(), JobError> {
        let (kind, project_id) = (self.kind, self.project_id);
        let mut job = EnqueueJob::new(
            QueueName::Worker.as_str(),
            json!({ "jobName": WORK_OUT_NEXT_REMINDERS_JOB, "data": self }),
        );
        job.waiting_dedup_key = Some(format!(
            "{WORK_OUT_NEXT_REMINDERS_JOB}:{kind:?}:{project_id}"
        ));
        PgJobQueue::enqueue_on(conn, &job).await
    }

    /// What the reminders are counted from: the change, so that another try finds those that are
    /// done as they are to be. Once a reminder can have gone out since the change it is `now`, or
    /// that one would go out twice.
    fn counted_from(&self, now: DateTime<Utc>) -> DateTime<Utc> {
        if now - self.changed_at < SOONEST_REMINDER {
            self.changed_at
        } else {
            now
        }
    }
}

/// Runs the job, and answers how many records it worked out. Fails where one is left, which the
/// next try does.
pub(crate) async fn work_out_next_reminders(
    pool: &PgPool,
    ctx: &WorkerJobContext,
) -> Result<u64, HandlerError> {
    let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
    let change = ReminderRulesChange::deserialize(data).map_err(failed)?;
    let from = change.counted_from(Utc::now());
    let (kind, project_id) = (change.kind, change.project_id);
    refresh_open_records_for_reminder_rule(pool, kind, project_id, from, &ctx.deadline)
        .await
        .map_err(failed)
}
