//! Scheduled runbook dispatching, lost-run requeue, and stuck-execution timeouts.

use super::*;
use chrono::SecondsFormat;
use ou_db_pg::{find_table, InteractionProps, RecordChange};
use ou_jobs::{runbook_execution_job, RUNBOOK_QUEUE_NAME};
use ou_model_hooks::runbook::FiveFieldCron;
use ou_model_hooks::runbook_execution::record_run_started;
use ou_model_hooks::runner_job_timeout::{RunnerJobTimeoutKind, TimedOutRunnerJob};
use sqlx::{postgres::PgRow, PgPool};
use std::time::Duration;

pub(super) const RUNBOOK_SCHEDULER_BATCH_SIZE: i64 = 200;
pub(super) const RUNBOOK_MISSED_RUN_GRACE_MINUTES: i64 = 5;

/// How long a run is `Scheduled` before its job is looked for: one just queued is left alone.
const RUNBOOK_LOST_RUN_GRACE_MINUTES: i64 = 5;

/// How many times a run whose job was lost is queued again. Lost once more, it fails.
const RUNBOOK_LOST_RUN_MAX_REQUEUES: i32 = 3;

/// How long a run may have waited and still be queued again when its job is lost.
const RUNBOOK_LOST_RUN_MAX_WAIT_HOURS: i64 = 24;

/// The statuses of a run that is not over.
const ACTIVE_RUNBOOK_EXECUTION_STATUSES: &[&str] = &[
    "Scheduled",
    "Running",
    "WaitingForManualStep",
    "Waiting for Manual Step",
    "WaitingOnRunner",
    "Waiting on Runner",
];

pub(super) const RUNBOOK_RUN_NOT_QUEUED_REASON: &str =
    "OneUptime could not queue this run, so none of its steps ran. Run the runbook again.";

/// When a runbook next runs after `after`, by its schedule as its save read it
/// (`RunbookSchedule.ts`); `None` when it has none that can be read.
pub(super) fn compute_next_runbook_run(
    cron_raw: Option<&str>,
    timezone_raw: Option<&str>,
    after: DateTime<Utc>,
) -> Option<DateTime<Utc>> {
    let cron = FiveFieldCron::parse(cron_raw?).ok()?;
    let tz: Tz = timezone_raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<Tz>().ok())
        .unwrap_or(Tz::UTC);
    cron.next_run_in_tz(after, tz)
}

pub(super) fn build_step_executions_json(steps: Option<&Value>) -> Option<Value> {
    let Value::Array(items) = steps? else {
        return None;
    };
    if items.is_empty() {
        return None;
    }
    let mut ordered: Vec<(i64, Value)> = items
        .iter()
        .enumerate()
        .map(|(idx, step)| {
            let ord = step
                .get("order")
                .and_then(|v| {
                    v.as_i64()
                        .or_else(|| v.as_f64().map(|f| f as i64))
                        .or_else(|| v.as_str().and_then(|s| s.parse::<i64>().ok()))
                })
                .unwrap_or(i64::try_from(idx).unwrap_or(0));
            (ord, step.clone())
        })
        .collect();
    ordered.sort_by_key(|(ord, _)| *ord);
    let step_execs: Vec<Value> = ordered
        .into_iter()
        .map(|(_, step)| {
            json!({
                "step": step,
                "status": "Pending",
                "runnerJobId": Value::Null,
                "output": Value::Null,
                "errorMessage": Value::Null,
                "exitCode": Value::Null,
                "note": Value::Null,
                "startedAt": Value::Null,
                "completedAt": Value::Null,
            })
        })
        .collect();
    Some(Value::Array(step_execs))
}

pub(super) async fn has_active_runbook_execution(
    pool: &sqlx::PgPool,
    runbook_id: Uuid,
) -> Result<bool, HandlerError> {
    let active: Option<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id"
           FROM "RunbookExecution"
           WHERE "runbookId" = $1
             AND "deletedAt" IS NULL
             AND "status" = ANY($2)
           LIMIT 1"#,
    )
    .bind(runbook_id)
    .bind(ACTIVE_RUNBOOK_EXECUTION_STATUSES)
    .fetch_optional(pool)
    .await
    .map_err(failed)?;
    Ok(active.is_some())
}

pub(super) async fn enqueue_runbook_execution_job(
    pool: &sqlx::PgPool,
    exec_id: Uuid,
    now: DateTime<Utc>,
) -> Result<(), String> {
    PgJobQueue::new(pool.clone())
        .enqueue(&runbook_execution_job(exec_id, now, Duration::ZERO))
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub(super) async fn start_scheduled_runbook_execution(
    deps: &ExecutorDeps,
    project_id: Uuid,
    runbook_id: Uuid,
    runbook_name: &str,
    steps: Option<&Value>,
    trigger_details: Value,
    now: DateTime<Utc>,
) -> Result<bool, HandlerError> {
    let project_blocked: Option<bool> = sqlx::query_scalar(
        r#"SELECT COALESCE("isBlocked", FALSE)
           FROM "Project"
           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_optional(&deps.pool)
    .await
    .map_err(failed)?;
    if project_blocked != Some(false) {
        return Ok(false);
    }

    let Some(step_executions_json) = build_step_executions_json(steps) else {
        return Ok(false);
    };

    let exec_id = Uuid::new_v4();
    let name_snap: String = runbook_name.chars().take(100).collect();
    let stuck_after = now + ChronoDuration::minutes(RUNBOOK_LOST_QUEUE_MINUTES);

    sqlx::query(
        r#"INSERT INTO "RunbookExecution" (
               "_id", "createdAt", "updatedAt", "version", "projectId", "runbookId",
               "runbookNameSnapshot", "status", "stepExecutions",
               "triggerType", "triggerDetails", "inputs", "stuckAfter"
           )
           VALUES ($1, $2, $2, 1, $3, $4, $5, 'Scheduled', $6, 'Schedule', $7, $8, $9)"#,
    )
    .bind(exec_id)
    .bind(now)
    .bind(project_id)
    .bind(runbook_id)
    .bind(&name_snap)
    .bind(&step_executions_json)
    .bind(&trigger_details)
    .bind(json!({}))
    .bind(stuck_after)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    let by_oneuptime = InteractionProps::root();
    record_run_started(&deps.service, (exec_id, project_id), &by_oneuptime).await;

    if let Err(err) = enqueue_runbook_execution_job(&deps.pool, exec_id, now).await {
        tracing::error!(
            runbook_id = %runbook_id,
            execution_id = %exec_id,
            error = %err,
            "Runbook:StartScheduledRuns failed to enqueue execution; marking Failed"
        );
        let marked = sqlx::query(
            r#"UPDATE "RunbookExecution"
               SET "status" = 'Failed',
                   "completedAt" = $2,
                   "failureReason" = $3,
                   "updatedAt" = $2
               WHERE "_id" = $1"#,
        )
        .bind(exec_id)
        .bind(now)
        .bind(RUNBOOK_RUN_NOT_QUEUED_REASON)
        .execute(&deps.pool)
        .await;
        match marked {
            Ok(_) => {
                let run = FailedRun {
                    id: exec_id,
                    project_id,
                    status_before: "Scheduled",
                    reason: RUNBOOK_RUN_NOT_QUEUED_REASON,
                    failed_at: now,
                };
                run.record(deps).await;
            }
            Err(mark_err) => tracing::error!(
                execution_id = %exec_id,
                error = %mark_err,
                "Failed to mark unqueued RunbookExecution as Failed"
            ),
        }
        return Ok(false);
    }

    Ok(true)
}

/// Plans unplanned schedules, claims & starts due scheduled `Runbook` runs, and drains waiting runs
/// (`RunbookScheduler.runDueSchedules`).
pub(super) async fn start_scheduled_runbooks(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let mut handled: u64 = 0;

    // 1. Plan enabled scheduled runbooks that do not have scheduleNextRunAt yet.
    let unplanned = sqlx::query(
        r#"SELECT "_id", "scheduleCron", "scheduleTimezone"
           FROM "Runbook"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND "isScheduleEnabled" = TRUE
             AND "scheduleNextRunAt" IS NULL
             AND "scheduleCron" IS NOT NULL
           ORDER BY "_id" ASC
           LIMIT $1"#,
    )
    .bind(RUNBOOK_SCHEDULER_BATCH_SIZE)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for row in unplanned {
        if deadline.has_passed() {
            return Ok(handled);
        }
        let id: Uuid = row.try_get("_id").map_err(failed)?;
        let cron: Option<String> = row.try_get("scheduleCron").map_err(failed)?;
        let tz: Option<String> = row.try_get("scheduleTimezone").map_err(failed)?;
        if let Some(next_run) = compute_next_runbook_run(cron.as_deref(), tz.as_deref(), now) {
            let res = sqlx::query(
                r#"UPDATE "Runbook"
                   SET "scheduleNextRunAt" = $2,
                       "updatedAt" = $3
                   WHERE "_id" = $1
                     AND "scheduleNextRunAt" IS NULL
                     AND "deletedAt" IS NULL"#,
            )
            .bind(id)
            .bind(next_run)
            .bind(now)
            .execute(&deps.pool)
            .await
            .map_err(failed)?;
            handled += res.rows_affected();
        }
    }

    // 2. Claim and start schedules whose scheduleNextRunAt <= now.
    let due = sqlx::query(
        r#"SELECT "_id", "projectId", "name", "steps",
                  "scheduleCron", "scheduleTimezone",
                  "scheduleOverlapPolicy", "scheduleMissedRunPolicy",
                  "scheduleNextRunAt", "scheduleQueuedRunAt"
           FROM "Runbook"
           WHERE "deletedAt" IS NULL
             AND "isEnabled" = TRUE
             AND "isScheduleEnabled" = TRUE
             AND "scheduleNextRunAt" IS NOT NULL
             AND "scheduleNextRunAt" <= $1
           ORDER BY "scheduleNextRunAt" ASC
           LIMIT $2"#,
    )
    .bind(now)
    .bind(RUNBOOK_SCHEDULER_BATCH_SIZE)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for row in due {
        if deadline.has_passed() {
            return Ok(handled);
        }
        let runbook_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let name: String = row.try_get("name").map_err(failed)?;
        let steps: Option<Value> = row.try_get("steps").map_err(failed)?;
        let cron: Option<String> = row.try_get("scheduleCron").map_err(failed)?;
        let tz: Option<String> = row.try_get("scheduleTimezone").map_err(failed)?;
        let overlap_policy: Option<String> =
            row.try_get("scheduleOverlapPolicy").map_err(failed)?;
        let missed_policy: Option<String> =
            row.try_get("scheduleMissedRunPolicy").map_err(failed)?;
        let due_at: DateTime<Utc> = row.try_get("scheduleNextRunAt").map_err(failed)?;

        let next_run = compute_next_runbook_run(cron.as_deref(), tz.as_deref(), now);

        let claimed = sqlx::query(
            r#"UPDATE "Runbook"
               SET "scheduleNextRunAt" = $3,
                   "updatedAt" = $4
               WHERE "_id" = $1
                 AND "scheduleNextRunAt" = $2
                 AND "deletedAt" IS NULL"#,
        )
        .bind(runbook_id)
        .bind(due_at)
        .bind(next_run)
        .bind(now)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if claimed.rows_affected() == 0 {
            continue;
        }

        let is_missed = (now - due_at) > ChronoDuration::minutes(RUNBOOK_MISSED_RUN_GRACE_MINUTES);
        if is_missed && missed_policy.as_deref() == Some("Skip") {
            continue;
        }

        if has_active_runbook_execution(&deps.pool, runbook_id).await? {
            if overlap_policy.as_deref() == Some("RunAfter") {
                if let Err(err) = sqlx::query(
                    r#"UPDATE "Runbook"
                       SET "scheduleQueuedRunAt" = $2,
                           "updatedAt" = $3
                       WHERE "_id" = $1
                         AND "scheduleQueuedRunAt" IS NULL
                         AND "deletedAt" IS NULL"#,
                )
                .bind(runbook_id)
                .bind(due_at)
                .bind(now)
                .execute(&deps.pool)
                .await
                {
                    tracing::warn!(
                        %runbook_id,
                        error = %err,
                        "Failed to stamp scheduleQueuedRunAt for overlapping RunAfter runbook"
                    );
                }
            }
            continue;
        }

        let mut details = Map::new();
        details.insert(
            "scheduledFor".to_string(),
            Value::String(due_at.to_rfc3339_opts(SecondsFormat::Millis, true)),
        );
        if is_missed {
            details.insert("isCatchUp".to_string(), Value::Bool(true));
        }

        match start_scheduled_runbook_execution(
            deps,
            project_id,
            runbook_id,
            &name,
            steps.as_ref(),
            Value::Object(details),
            now,
        )
        .await
        {
            Ok(true) => handled += 1,
            Ok(false) => {}
            Err(err) => {
                // Roll back CAS so the next minute pass retries.
                if let Err(rb_err) = sqlx::query(
                    r#"UPDATE "Runbook"
                       SET "scheduleNextRunAt" = $2,
                           "updatedAt" = $4
                       WHERE "_id" = $1
                         AND "scheduleNextRunAt" IS NOT DISTINCT FROM $3
                         AND "deletedAt" IS NULL"#,
                )
                .bind(runbook_id)
                .bind(due_at)
                .bind(next_run)
                .bind(now)
                .execute(&deps.pool)
                .await
                {
                    tracing::error!(
                        %runbook_id,
                        error = %rb_err,
                        "Failed to restore scheduleNextRunAt after start_scheduled_runbook_execution error"
                    );
                }
                tracing::error!(
                    runbook_id = %runbook_id,
                    error = %err,
                    "Runbook:StartScheduledRuns failed before writing execution; restored scheduleNextRunAt"
                );
            }
        }
    }

    // 3. The runs that waited for the one before them, the longest waiting first. One whose
    // runbook still runs is not among them, so it holds up no other.
    let waiting: Vec<(Uuid, DateTime<Utc>)> = sqlx::query_as(
        r#"SELECT r."_id", r."scheduleQueuedRunAt"
           FROM "Runbook" r
           WHERE r."deletedAt" IS NULL
             AND r."isEnabled" = TRUE
             AND r."isScheduleEnabled" = TRUE
             AND r."scheduleQueuedRunAt" IS NOT NULL
             AND NOT EXISTS (
                 SELECT 1 FROM "RunbookExecution" e
                 WHERE e."runbookId" = r."_id"
                   AND e."deletedAt" IS NULL
                   AND e."status" = ANY($1)
             )
           ORDER BY r."scheduleQueuedRunAt" ASC, r."_id" ASC"#,
    )
    .bind(ACTIVE_RUNBOOK_EXECUTION_STATUSES)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    for (index, (runbook_id, queued_for)) in waiting.iter().enumerate() {
        if deadline.has_passed() {
            tracing::warn!(
                "Runbook:StartScheduledRuns: {} runs that waited for the one before them are left for the next minute",
                waiting.len() - index
            );
            return Ok(handled);
        }
        // Another run of it may have started meanwhile.
        if has_active_runbook_execution(&deps.pool, *runbook_id).await? {
            continue;
        }

        let claimed = sqlx::query(
            r#"UPDATE "Runbook"
               SET "scheduleQueuedRunAt" = NULL,
                   "updatedAt" = $3
               WHERE "_id" = $1
                 AND "scheduleQueuedRunAt" = $2
                 AND "deletedAt" IS NULL
               RETURNING "projectId", "name", "steps""#,
        )
        .bind(runbook_id)
        .bind(queued_for)
        .bind(now)
        .fetch_optional(&deps.pool)
        .await
        .map_err(failed)?;
        let Some(row) = claimed else {
            continue;
        };
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let name: String = row.try_get("name").map_err(failed)?;
        let steps: Option<Value> = row.try_get("steps").map_err(failed)?;

        let details = json!({
            "scheduledFor": queued_for.to_rfc3339_opts(SecondsFormat::Millis, true),
            "waitedForPreviousRun": true,
        });
        if start_scheduled_runbook_execution(
            deps,
            project_id,
            *runbook_id,
            &name,
            steps.as_ref(),
            details,
            now,
        )
        .await?
        {
            handled += 1;
        }
    }

    Ok(handled)
}

/// Queues the runs again whose job was lost, so that nothing would ever take them up: runs that are
/// `Scheduled` and have no job. The time they have waited counts from their last write, which is
/// their start, or what a person did to have them go on; this pass leaves it as it is. A run whose
/// job is still in the queue is left alone, however long it waits. One whose job was lost too often,
/// or that has waited too long, fails and says why (`Runbook:RequeueLostScheduledRuns`).
pub(super) async fn requeue_lost_scheduled_runbooks(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let queue = PgJobQueue::new(deps.pool.clone());
    let lost_runs = sqlx::query(
        r#"SELECT e."_id", e."projectId", e."updatedAt",
                  COALESCE(e."requeueCount", 0) AS "requeueCount"
           FROM "RunbookExecution" e
           WHERE e."deletedAt" IS NULL
             AND e."status" = 'Scheduled'
             AND e."updatedAt" < $1
             AND NOT EXISTS (
                 SELECT 1
                 FROM "ou_jobs" j
                 WHERE j."queue" = $2
                   AND j."status" IN ('queued', 'running')
                   AND j."payload"->>'runbookExecutionId' = e."_id"::text
             )
           ORDER BY e."updatedAt" ASC
           LIMIT $3"#,
    )
    .bind(now - ChronoDuration::minutes(RUNBOOK_LOST_RUN_GRACE_MINUTES))
    .bind(RUNBOOK_QUEUE_NAME)
    .bind(BATCH_LIMIT)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let (mut requeued, mut given_up): (u64, u64) = (0, 0);
    for run in lost_runs {
        if deadline.has_passed() {
            break;
        }
        let execution_id: Uuid = run.try_get("_id").map_err(failed)?;
        let waits_since: DateTime<Utc> = run.try_get("updatedAt").map_err(failed)?;
        let requeue_count: i32 = run.try_get("requeueCount").map_err(failed)?;
        let has_waited_too_long =
            now - waits_since > ChronoDuration::hours(RUNBOOK_LOST_RUN_MAX_WAIT_HOURS);
        if requeue_count >= RUNBOOK_LOST_RUN_MAX_REQUEUES || has_waited_too_long {
            let reason = lost_run_failure_reason(requeue_count);
            let run = FailedRun {
                id: execution_id,
                project_id: run.try_get("projectId").map_err(failed)?,
                status_before: "Scheduled",
                reason: &reason,
                failed_at: now,
            };
            given_up += fail_lost_run(deps, run).await?;
            continue;
        }
        // Counted before it is queued, and only while it is as it was read: a run that somebody
        // took up or cancelled meanwhile is left to them.
        let counted = sqlx::query(
            r#"UPDATE "RunbookExecution"
               SET "requeueCount" = $3 + 1, "lastRequeuedAt" = $2
               WHERE "_id" = $1
                 AND "status" = 'Scheduled'
                 AND COALESCE("requeueCount", 0) = $3
                 AND "deletedAt" IS NULL"#,
        )
        .bind(execution_id)
        .bind(now)
        .bind(requeue_count)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;
        if counted.rows_affected() == 0 {
            continue;
        }
        queue
            .enqueue(&runbook_execution_job(execution_id, now, Duration::ZERO))
            .await
            .map_err(failed)?;
        tracing::info!(
            %execution_id,
            times = requeue_count + 1,
            "a runbook's run was queued again: its job was lost before a worker took it"
        );
        requeued += 1;
    }
    // The queue lost what it held: one line a pass at most.
    if requeued + given_up > 0 {
        tracing::warn!(
            operator_notice = true,
            "{requeued} run(s) of runbooks were queued again, because the queue had lost their jobs; {given_up} failed, lost after they were queued again {RUNBOOK_LOST_RUN_MAX_REQUEUES} times or after more than {RUNBOOK_LOST_RUN_MAX_WAIT_HOURS} hours."
        );
    }
    Ok(requeued + given_up)
}

/// Why a run whose job was lost is not queued again.
fn lost_run_failure_reason(requeue_count: i32) -> String {
    if requeue_count >= RUNBOOK_LOST_RUN_MAX_REQUEUES {
        format!(
            "Queued, but no worker took this run: its job in OneUptime's queue was lost {} times, and OneUptime stopped queuing it again. Run the runbook again.",
            requeue_count.saturating_add(1)
        )
    } else {
        format!(
            "Queued, but no worker took this run within {RUNBOOK_LOST_RUN_MAX_WAIT_HOURS} hours: its job in OneUptime's queue was lost. Run the runbook again."
        )
    }
}

/// Fails a run nothing took up, unless it has moved on since; answers how many it failed.
async fn fail_lost_run(deps: &ExecutorDeps, run: FailedRun<'_>) -> Result<u64, HandlerError> {
    let failed_run = sqlx::query(
        r#"UPDATE "RunbookExecution"
           SET "status" = 'Failed',
               "completedAt" = $2,
               "failureReason" = $3,
               "updatedAt" = $2,
               "version" = "version" + 1
           WHERE "_id" = $1 AND "status" = 'Scheduled' AND "deletedAt" IS NULL"#,
    )
    .bind(run.id)
    .bind(run.failed_at)
    .bind(run.reason)
    .execute(&deps.pool)
    .await
    .map_err(failed)?;
    if failed_run.rows_affected() > 0 {
        run.record(deps).await;
        tracing::warn!(
            execution_id = %run.id,
            reason = run.reason,
            "a runbook's run whose job was lost has failed"
        );
    }
    Ok(failed_run.rows_affected())
}

/// A run that OneUptime itself failed: nothing took it up, or it made no progress any more.
struct FailedRun<'a> {
    id: Uuid,
    project_id: Uuid,
    status_before: &'a str,
    reason: &'a str,
    failed_at: DateTime<Utc>,
}

impl FailedRun<'_> {
    /// Has it recorded as a change in the project, and in its audit log as OneUptime's: that the
    /// run failed, when and why (`RunbookLostRuns.ts`).
    async fn record(&self, deps: &ExecutorDeps) {
        if let Some(changes) = deps.own_changes() {
            changes.runbook_run_ended(self.id);
        }
        let Some(runs) = find_table("RunbookExecution") else {
            return;
        };
        let failed_at = self.failed_at.to_rfc3339_opts(SecondsFormat::Millis, true);
        let columns = |status: &str, completed_at: Value, reason: Value| {
            Map::from_iter([
                ("status".to_string(), json!(status)),
                ("completedAt".to_string(), completed_at),
                ("failureReason".to_string(), reason),
            ])
        };
        let change = RecordChange::new(
            self.id,
            Some(self.project_id),
            Some(columns(self.status_before, Value::Null, Value::Null)),
            columns("Failed", json!(failed_at), json!(self.reason)),
        )
        .telling(&["status", "completedAt", "failureReason"]);
        deps.service
            .record_update_in_audit_log(runs, change, &InteractionProps::root())
            .await;
    }
}

pub(super) fn fail_running_step_executions(
    step_executions: Option<Value>,
    now: DateTime<Utc>,
) -> (Option<Value>, String) {
    let default_reason = "This runbook execution stopped making progress because the server running it restarted or stopped responding. Run the runbook again to retry it.".to_string();
    let Some(Value::Array(mut steps)) = step_executions else {
        return (step_executions, default_reason);
    };

    let mut interrupted_title: Option<String> = None;
    for step_exec in &mut steps {
        let Some(obj) = step_exec.as_object_mut() else {
            continue;
        };
        let is_running = obj
            .get("status")
            .and_then(Value::as_str)
            .is_some_and(|s| matches!(s, "Running" | "WaitingOnRunner" | "Waiting on Runner"));
        if !is_running {
            continue;
        }
        if interrupted_title.is_none() {
            interrupted_title = obj
                .get("step")
                .and_then(|s| s.get("title").or_else(|| s.get("name")))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
        }
        obj.insert("status".to_string(), Value::String("Failed".to_string()));
        obj.insert("completedAt".to_string(), Value::String(now.to_rfc3339()));
        obj.insert(
            "errorMessage".to_string(),
            Value::String(RUNBOOK_STEP_INTERRUPTED_MESSAGE.to_string()),
        );
    }

    let failure_reason = match interrupted_title {
        Some(title) => {
            format!("Step \"{title}\" was interrupted: {RUNBOOK_STEP_INTERRUPTED_MESSAGE}")
        }
        None => default_reason,
    };

    (Some(Value::Array(steps)), failure_reason)
}

/// Times out stuck `RunbookExecution` rows (`Running` / `WaitingOnRunner` — deliberately
/// NOT `Scheduled` or `WaitingForManualStep`), marks in-flight steps inside `stepExecutions`
/// as `Failed`, cancels their active `RunnerJob` rows, and times out expired `Pending`,
/// `Claimed`, and `Running` `RunnerJob` rows (`#14460`).
pub(super) async fn timeout_stuck_runbook_executions(
    deps: &ExecutorDeps,
    deadline: &JobDeadline,
) -> Result<u64, HandlerError> {
    if deadline.has_passed() {
        return Ok(0);
    }
    let now = Utc::now();
    let grace_cutoff = now - ChronoDuration::minutes(RUNBOOK_STUCK_GRACE_MINUTES);
    let stuck_rows = sqlx::query(
        r#"SELECT "_id", "projectId", "status", "stepExecutions"
           FROM "RunbookExecution"
           WHERE "deletedAt" IS NULL
             AND "status" = ANY(ARRAY['Running', 'WaitingOnRunner', 'Waiting on Runner'])
             AND (
                 ("stuckAfter" IS NOT NULL AND "stuckAfter" < $1)
                 OR ("stuckAfter" IS NULL AND "updatedAt" < $2)
             )
           ORDER BY COALESCE("stuckAfter", "updatedAt") ASC
           LIMIT $3"#,
    )
    .bind(now)
    .bind(grace_cutoff)
    .bind(RUNBOOK_MAX_TIMEOUT_EXECUTIONS_PER_RUN)
    .fetch_all(&deps.pool)
    .await
    .map_err(failed)?;

    let mut failed_execs = 0u64;
    for row in stuck_rows {
        if deadline.has_passed() {
            break;
        }
        let exec_id: Uuid = row.try_get("_id").map_err(failed)?;
        let project_id: Uuid = row.try_get("projectId").map_err(failed)?;
        let status_before: String = row.try_get("status").map_err(failed)?;
        let step_execs: Option<Value> = row.try_get("stepExecutions").ok().flatten();
        let (updated_steps, failure_reason) = fail_running_step_executions(step_execs, now);

        let upd = sqlx::query(
            r#"UPDATE "RunbookExecution"
               SET "status" = 'Failed',
                   "failureReason" = $2,
                   "completedAt" = $3,
                   "stepExecutions" = COALESCE($4, "stepExecutions"),
                   "updatedAt" = $3,
                   "version" = "version" + 1
               WHERE "_id" = $1
                 AND "deletedAt" IS NULL
                 AND "status" = ANY(ARRAY['Running', 'WaitingOnRunner', 'Waiting on Runner'])"#,
        )
        .bind(exec_id)
        .bind(&failure_reason)
        .bind(now)
        .bind(&updated_steps)
        .execute(&deps.pool)
        .await
        .map_err(failed)?;

        if upd.rows_affected() > 0 {
            failed_execs = failed_execs.saturating_add(upd.rows_affected());
            let run = FailedRun {
                id: exec_id,
                project_id,
                status_before: &status_before,
                reason: &failure_reason,
                failed_at: now,
            };
            run.record(deps).await;
            if let Err(err) = sqlx::query(
                r#"UPDATE "RunnerJob"
                   SET "status" = 'Cancelled',
                       "errorMessage" = COALESCE("errorMessage", 'Runbook execution timed out.'),
                       "completedAt" = COALESCE("completedAt", $2),
                       "updatedAt" = $2
                   WHERE "runbookExecutionId" = $1
                     AND "deletedAt" IS NULL
                     AND "status" NOT IN ('Succeeded', 'Failed', 'TimedOut', 'Cancelled')"#,
            )
            .bind(exec_id)
            .bind(now)
            .execute(&deps.pool)
            .await
            {
                tracing::error!(
                    execution_id = %exec_id,
                    error = %err,
                    "Runbook:TimeoutStuckExecutions failed to cancel RunnerJob rows for timed-out execution"
                );
            }
        }
    }

    let timed_out_jobs = time_out_overdue_runner_jobs(&deps.pool, now).await?;
    Ok(failed_execs.saturating_add(timed_out_jobs))
}

/// Ends the jobs nobody took in time and the ones whose Runner or AI agent went quiet, each with
/// the reason its kind of job is given. Whoever waits for a job gives it the same reason when it
/// finds the job overdue first.
async fn time_out_overdue_runner_jobs(
    pool: &PgPool,
    now: DateTime<Utc>,
) -> Result<u64, HandlerError> {
    let mut transaction = pool.begin().await.map_err(failed)?;
    let overdue = sqlx::query(
        r#"SELECT "_id", "status", "origin", "stepType", "timeoutInMs", "createdAt",
                  "claimDeadlineAt", "runsOnGlobalRunner", "resourceType",
                  "targetKubernetesAiAgentId" IS NOT NULL AS "isForKubernetesAiAgent"
           FROM "RunnerJob"
           WHERE "deletedAt" IS NULL
             AND (
                 ("status" = 'Pending' AND "claimDeadlineAt" < $1)
                 OR ("status" IN ('Claimed', 'Running') AND "leaseExpiresAt" < $1)
                 OR ("status" IN ('Claimed', 'Running') AND "leaseExpiresAt" IS NULL AND COALESCE("startedAt", "claimedAt", "createdAt") < $2)
             )
           ORDER BY "_id" ASC
           LIMIT $3
           FOR UPDATE SKIP LOCKED"#,
    )
    .bind(now)
    .bind(now - ChronoDuration::minutes(RUNNER_JOB_CLAIMED_UNLEASED_GRACE_MINUTES))
    .bind(BATCH_LIMIT)
    .fetch_all(&mut *transaction)
    .await
    .map_err(failed)?;

    let mut ids: Vec<Uuid> = Vec::with_capacity(overdue.len());
    let mut reasons: Vec<String> = Vec::with_capacity(overdue.len());
    for job in &overdue {
        ids.push(job.try_get("_id").map_err(failed)?);
        reasons.push(overdue_job_reason(job).map_err(failed)?);
    }
    let timed_out = sqlx::query(
        r#"UPDATE "RunnerJob" AS job
           SET "status" = 'TimedOut',
               "errorMessage" = overdue."reason",
               "completedAt" = $1,
               "updatedAt" = $1,
               "version" = job."version" + 1
           FROM UNNEST($2::uuid[], $3::text[]) AS overdue("id", "reason")
           WHERE job."_id" = overdue."id""#,
    )
    .bind(now)
    .bind(&ids)
    .bind(&reasons)
    .execute(&mut *transaction)
    .await
    .map_err(failed)?;
    transaction.commit().await.map_err(failed)?;
    Ok(timed_out.rows_affected())
}

/// Why an overdue job is ended, by what it was and by who did not answer.
fn overdue_job_reason(job: &PgRow) -> Result<String, sqlx::Error> {
    let kind = match job.try_get("status")? {
        "Pending" => RunnerJobTimeoutKind::Unclaimed,
        _ => RunnerJobTimeoutKind::LeaseExpired,
    };
    let created_at: DateTime<Utc> = job.try_get("createdAt")?;
    let claim_deadline: DateTime<Utc> = job.try_get("claimDeadlineAt")?;
    let claim_timeout = (claim_deadline - created_at).num_milliseconds();
    let execution_timeout: i32 = job.try_get("timeoutInMs")?;
    let overdue = TimedOutRunnerJob {
        origin: job.try_get("origin")?,
        step_type: job.try_get("stepType")?,
        runs_on_global_runner: job.try_get("runsOnGlobalRunner")?,
        is_for_kubernetes_ai_agent: job.try_get("isForKubernetesAiAgent")?,
        resource_type: job.try_get("resourceType")?,
        claim_timeout_ms: u64::try_from(claim_timeout).unwrap_or_default(),
        execution_timeout_ms: u64::try_from(execution_timeout).unwrap_or_default(),
    };
    Ok(overdue.describe(kind))
}
