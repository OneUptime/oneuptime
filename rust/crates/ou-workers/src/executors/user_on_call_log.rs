//! The person's on-call log jobs (`UserOnCallLog`): `UserOnCallLog:TimeoutStuckExecutions`
//! (Node's `Jobs/UserOnCallLog/TimeoutStuckExecutions.ts`).
//!
//! A person's log that is still Scheduled or Started five minutes after it was
//! written, and not yet an hour old, is handed to the person's-log worker
//! (Executing) to send its notifications. One still Started after an hour is
//! failed as timed out. The logs are read in id order, 500 at a time.

use crate::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use crate::cron::{HandlerError, WorkerJobContext};
use crate::execution::JobDeadline;
use crate::executors::support::{failed, root, table, ExecutorDeps};
use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use ou_runtime::job_failures::one_failed;
use serde_json::{json, Map};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

/// The job this file runs.
pub const TIMEOUT_STUCK_EXECUTIONS: &str = "UserOnCallLog:TimeoutStuckExecutions";

/// The logs read at a time (the job's `BATCH_SIZE`).
const BATCH_SIZE: usize = 500;

/// Minutes after it was written a log still starting is handed over
/// (`USER_LOG_START_TIMEOUT_IN_MINUTES`).
const USER_LOG_START_TIMEOUT_IN_MINUTES: i64 = 5;

/// Minutes after it was written a log is still handed over, not failed
/// (`USER_LOG_HAND_OVER_WITHIN_MINUTES`).
const USER_LOG_HAND_OVER_WITHIN_MINUTES: i64 = 60;

/// `getUserOnCallLogHandedOverMessage(5)`, as Node's own code gives it.
pub const USER_LOG_HANDED_OVER_STATUS_MESSAGE: &str =
    "This page did not finish starting within 5 minutes, so its notifications are sent from here.";

/// `USER_LOG_TIMED_OUT_STATUS_MESSAGE`, as Node's own code gives it.
pub const USER_LOG_TIMED_OUT_STATUS_MESSAGE: &str = "Rule execution timed out.";

/// Registers the person's on-call log executors on `registry`.
pub fn register(registry: &mut DomainExecutorRegistry, deps: &ExecutorDeps) {
    registry.register_job(
        TIMEOUT_STUCK_EXECUTIONS,
        Arc::new(TimeoutStuckExecutions { deps: deps.clone() }),
    );
}

/// Runs `UserOnCallLog:TimeoutStuckExecutions`.
#[derive(Debug)]
struct TimeoutStuckExecutions {
    deps: ExecutorDeps,
}

#[async_trait]
impl DomainJobExecutor for TimeoutStuckExecutions {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let settled = hand_over_stuck_user_on_call_logs(&self.deps, &ctx.deadline).await?;
        Ok(JobExecutionResult {
            records_processed: settled,
            summary: format!("{TIMEOUT_STUCK_EXECUTIONS}: {settled} logs settled"),
        })
    }
}

/// Logs still starting, written between the two times, after an id.
const STUCK_LOGS_SQL: &str = r#"SELECT _id, status
FROM "UserOnCallLog"
WHERE "deletedAt" IS NULL
  AND status = ANY(ARRAY['Scheduled', 'Started'])
  AND "createdAt" >= $1 AND "createdAt" <= $2
  AND ($3::uuid IS NULL OR _id > $3)
ORDER BY _id ASC
LIMIT 500"#;

/// Logs still Started, written before a time, after an id.
const TIMED_OUT_LOGS_SQL: &str = r#"SELECT _id
FROM "UserOnCallLog"
WHERE "deletedAt" IS NULL
  AND status = 'Started'
  AND "createdAt" < $1
  AND ($2::uuid IS NULL OR _id > $2)
ORDER BY _id ASC
LIMIT 500"#;

/// Sets a log's status and message, as `UserOnCallLogService.updateOneById` does.
async fn set_status(
    deps: &ExecutorDeps,
    id: Uuid,
    status: &str,
    status_message: &str,
) -> Result<(), HandlerError> {
    let mut data = Map::new();
    data.insert("status".into(), json!(status));
    data.insert("statusMessage".into(), json!(status_message));
    let logs = table("UserOnCallLog").map_err(HandlerError::Failed)?;
    deps.service
        .update_one_by_id(logs, id, data, None, &root())
        .await
        .map_err(failed)?;
    Ok(())
}

/// `handOverStuckUserOnCallLogs`: hands the logs stuck starting to the
/// person's-log worker, then fails the ones Started an hour ago, until
/// `deadline` passes. Counts the logs it settled.
async fn hand_over_stuck_user_on_call_logs(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    let now = Utc::now();
    let start_timed_out_before = now - ChronoDuration::minutes(USER_LOG_START_TIMEOUT_IN_MINUTES);
    let hand_over_since = now - ChronoDuration::minutes(USER_LOG_HAND_OVER_WITHIN_MINUTES);
    let mut settled = 0;

    let mut after_id: Option<Uuid> = None;
    while !deadline.has_passed() {
        let logs: Vec<(Uuid, String)> = sqlx::query(STUCK_LOGS_SQL)
            .bind(hand_over_since)
            .bind(start_timed_out_before)
            .bind(after_id)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?
            .iter()
            .map(|row| Ok((row.try_get("_id")?, row.try_get("status")?)))
            .collect::<Result<_, sqlx::Error>>()
            .map_err(failed)?;
        for (id, status) in logs.iter().take_while(|_| !deadline.has_passed()) {
            match set_status(deps, *id, "Executing", USER_LOG_HANDED_OVER_STATUS_MESSAGE).await {
                Ok(()) => {
                    settled += 1;
                    tracing::warn!(
                        "On-call log {id} was still {status} {USER_LOG_START_TIMEOUT_IN_MINUTES} minutes after it was written; handed to the person's-log worker to send its notifications."
                    );
                }
                Err(err) => {
                    tracing::error!(
                        "Could not hand stuck on-call log {id} to the person's-log worker; it is tried again next minute."
                    );
                    tracing::error!("{err}");
                    one_failed("on-call logs", &err);
                }
            }
        }
        match next_page(logs.iter().map(|(id, _)| *id)) {
            Some(id) => after_id = Some(id),
            None => break,
        }
    }

    let mut after_id: Option<Uuid> = None;
    while !deadline.has_passed() {
        let logs: Vec<Uuid> = sqlx::query_scalar(TIMED_OUT_LOGS_SQL)
            .bind(hand_over_since)
            .bind(after_id)
            .fetch_all(&deps.pool)
            .await
            .map_err(failed)?;
        for id in logs.iter().take_while(|_| !deadline.has_passed()) {
            set_status(deps, *id, "Error", USER_LOG_TIMED_OUT_STATUS_MESSAGE).await?;
            settled += 1;
        }
        match next_page(logs.iter().copied()) {
            Some(id) => after_id = Some(id),
            None => break,
        }
    }
    Ok(settled)
}

/// Where the next page starts: after the page's last log, when the page was full.
fn next_page(page: impl ExactSizeIterator<Item = Uuid>) -> Option<Uuid> {
    if page.len() < BATCH_SIZE {
        return None;
    }
    page.last()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_short_of_the_batch_is_the_last() {
        let ids: Vec<Uuid> = (0..BATCH_SIZE).map(|_| Uuid::new_v4()).collect();
        assert_eq!(next_page(ids[1..].iter().copied()), None);
        assert_eq!(next_page(ids.iter().copied()), ids.last().copied());
    }
}
