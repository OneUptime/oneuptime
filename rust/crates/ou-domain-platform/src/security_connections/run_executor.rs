//! The runs of security event connections (`SecurityEventConnectionRunExecutor.ts`): queued one at
//! a time for a connection, carried out by a worker, and given up on when no worker ever finishes
//! them.

use super::connection::Connection;
use super::poller::execute_connection;
use super::run::{RunOptions, RunType, ACTIVE_STATUSES};
use super::SecurityConnections;
use crate::security_data_hooks::common::worker_job;
use chrono::{DateTime, Duration, Utc};
use ou_cache::redis_semaphore::{HeldLock, LockRequest, Semaphore};
use ou_jobs::PgJobQueue;
use ou_runtime::job_failures::one_failed;
use ou_security::log_parsers::js::js_date_parse;
use ou_security_connectors::catalog::PUSHED_ALERTS_NOTHING_TO_POLL;
use ou_security_connectors::redaction::short_error_text;
use ou_security_connectors::Provider;
use ou_wire::{storable_json, storable_text};
use serde_json::{json, Value};
use sqlx::Row;
use std::time::Duration as StdDuration;
use uuid::Uuid;

/// The job that carries one run out.
pub const RUN_JOB: &str = "SecurityEvents:RunSecurityEventConnection";
/// How many times its job is tried (`{ attempts: 3, backoffDelayInMs: 5000 }`).
const RUN_JOB_ATTEMPTS: i32 = 3;
/// A run nothing was written to for this long is one no worker will finish: twice what a run may
/// take.
const STALE_AFTER_MINUTES: i64 = 20;

const RUN_LOCK_NAMESPACE: &str = "SecurityEventConnectionRun";
const ADMISSION_LOCK_NAMESPACE: &str = "SecurityEventConnectionRunAdmission";
const NOT_QUEUED: &str = "The operation could not be queued. Please try again.";

/// Why a run was not queued.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NotQueued {
    /// The connection has one in flight.
    #[error("This connection already has a queued or running operation. Open run history for its progress.")]
    Busy,
    /// Anything else, in words for whoever asked.
    #[error("{0}")]
    Refused(String),
}

impl From<String> for NotQueued {
    fn from(why: String) -> Self {
        Self::Refused(why)
    }
}

/// A run to queue (`EnqueueSecurityEventConnectionRun`).
#[derive(Debug, Clone, Copy)]
pub struct RunRequest {
    /// The connection's project.
    pub project_id: Uuid,
    /// The connection.
    pub connection_id: Uuid,
    /// What to do.
    pub options: RunOptions,
    /// Who asked, when a person did.
    pub requested_by: Option<Uuid>,
    /// Whether the schedule did.
    pub is_scheduled: bool,
}

/// What one tick of the schedule did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TickSummary {
    /// Runs queued.
    pub queued: u64,
    /// Connections that were due and still had a run in flight.
    pub busy: u64,
    /// Connections whose run could not be queued, which says so.
    pub failed: u64,
    /// Runs given up on.
    pub expired: u64,
}

fn database(what: &str) -> impl Fn(sqlx::Error) -> String + '_ {
    move |error| format!("{what}: {error}")
}

async fn give_back(semaphore: &Semaphore, lock: &HeldLock) {
    if let Err(error) = semaphore.release(lock).await {
        tracing::error!(error = %error, "Security event connections: a run's lock could not be released, and runs out on its own");
    }
}

impl SecurityConnections {
    /// Refuses a project whose reseller's plan has no telemetry: its security events are not
    /// stored (`assertTelemetryEnabled`).
    async fn assert_telemetry_enabled(&self, project_id: Uuid) -> Result<(), String> {
        let project = sqlx::query(
            r#"SELECT p."resellerId" IS NULL OR COALESCE(r."enableTelemetryFeatures", false) AS "isEnabled"
               FROM "Project" p
               LEFT JOIN "Reseller" r ON r."_id" = p."resellerId" AND r."deletedAt" IS NULL
               WHERE p."_id" = $1 AND p."deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(database("The project could not be read"))?
        .ok_or("The connection's project no longer exists.")?;
        match project.try_get("isEnabled") {
            Ok(true) => Ok(()),
            _ => {
                Err("Security events are unavailable for this project's reseller plan.".to_string())
            }
        }
    }

    /// Queues a run and hands back its id (`enqueue`). A connection has one run in flight at most:
    /// two would read the same window.
    ///
    /// # Errors
    ///
    /// When it has one already, or the run could not be queued.
    pub async fn enqueue(&self, request: RunRequest) -> Result<Uuid, NotQueued> {
        self.assert_telemetry_enabled(request.project_id).await?;
        let semaphore = self.semaphore();
        let mut lock =
            LockRequest::new(ADMISSION_LOCK_NAMESPACE, request.connection_id.to_string());
        lock.lock_timeout = Some(StdDuration::from_secs(30));
        lock.acquire_timeout = Some(StdDuration::from_secs(5));
        let lock = semaphore.lock(lock).await.map_err(|e| e.to_string())?;
        let queued = self.enqueue_admitted(request).await;
        give_back(&semaphore, &lock).await;
        queued
    }

    async fn enqueue_admitted(&self, request: RunRequest) -> Result<Uuid, NotQueued> {
        let active = sqlx::query(
            r#"SELECT "_id", "updatedAt" FROM "SecurityEventConnectionRun"
               WHERE "projectId" = $1 AND "securityEventConnectionId" = $2
                 AND "status" = ANY($3) AND "deletedAt" IS NULL
               LIMIT 1"#,
        )
        .bind(request.project_id)
        .bind(request.connection_id)
        .bind(&ACTIVE_STATUSES[..])
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(database("The connection's runs could not be read"))?;
        if let Some(active) = active {
            let run_id: Uuid = active
                .try_get("_id")
                .map_err(database("The connection's run could not be read"))?;
            let updated_at: DateTime<Utc> = active
                .try_get("updatedAt")
                .map_err(database("The connection's run could not be read"))?;
            let is_stale = updated_at <= Utc::now() - Duration::minutes(STALE_AFTER_MINUTES);
            if !is_stale || !self.expire_stale_run(run_id).await? {
                return Err(NotQueued::Busy);
            }
        }

        let run_id = Uuid::now_v7();
        sqlx::query(
            r#"INSERT INTO "SecurityEventConnectionRun" (
                   "_id", "version", "projectId", "securityEventConnectionId", "requestedByUserId",
                   "type", "status", "request", "createdByActorType", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, 'queued', $6, 'System', NOW(), NOW())"#,
        )
        .bind(run_id)
        .bind(request.project_id)
        .bind(request.connection_id)
        .bind(request.requested_by)
        .bind(request.options.run_type.as_str())
        .bind(request.options.to_request(request.is_scheduled))
        .execute(&self.deps.pool)
        .await
        .map_err(database("The run could not be made"))?;

        // The job names its run alone: never a setting or a credential.
        let mut job = worker_job(
            RUN_JOB,
            json!({ "runId": run_id.to_string() }),
            StdDuration::ZERO,
            None,
        );
        job.idempotency_key = Some(format!("{RUN_JOB}:{run_id}"));
        job.max_attempts = RUN_JOB_ATTEMPTS;
        if let Err(error) = PgJobQueue::new(self.deps.pool.clone()).enqueue(&job).await {
            tracing::error!(%run_id, error = %error, "Security event connections: a run's job could not be queued");
            self.mark_run_failed(run_id, NOT_QUEUED).await?;
            return Err(NotQueued::Refused(NOT_QUEUED.to_string()));
        }
        Ok(run_id)
    }

    /// Fails `run_id` with `error`, which holds no credential (`markRunFailed`).
    ///
    /// # Errors
    ///
    /// When it could not be written.
    pub async fn mark_run_failed(&self, run_id: Uuid, error: &str) -> Result<(), String> {
        sqlx::query(
            r#"UPDATE "SecurityEventConnectionRun"
               SET "status" = 'failed', "completedAt" = NOW(), "error" = $2, "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(run_id)
        .bind(error)
        .execute(&self.deps.pool)
        .await
        .map(|_| ())
        .map_err(database("The run could not be written"))
    }

    /// Carries out `run_id` (`executeRun`): nothing when it ended already. What goes wrong is
    /// written on the run.
    ///
    /// # Errors
    ///
    /// When the run itself could not be read, written or locked: its job is tried again.
    pub async fn execute_run(&self, run_id: Uuid) -> Result<(), String> {
        let semaphore = self.semaphore();
        let mut lock = LockRequest::new(RUN_LOCK_NAMESPACE, run_id.to_string());
        lock.lock_timeout = Some(StdDuration::from_secs(30));
        lock.acquire_timeout = Some(StdDuration::from_secs(1));
        let lock = semaphore.lock(lock).await.map_err(|e| e.to_string())?;
        let executed = self.execute_locked(run_id).await;
        give_back(&semaphore, &lock).await;
        executed
    }

    async fn execute_locked(&self, run_id: Uuid) -> Result<(), String> {
        let run = sqlx::query(
            r#"SELECT "projectId", "securityEventConnectionId", "status", "type", "request"
               FROM "SecurityEventConnectionRun" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(database("The run could not be read"))?;
        let Some(run) = run else {
            return Ok(());
        };
        let text = |column: &str| run.try_get::<String, _>(column).unwrap_or_default();
        let status = text("status");
        if !ACTIVE_STATUSES.contains(&status.as_str()) {
            return Ok(());
        }
        let run = StoredRun {
            id: run_id,
            project_id: run
                .try_get("projectId")
                .map_err(database("The run could not be read"))?,
            connection_id: run
                .try_get("securityEventConnectionId")
                .map_err(database("The run could not be read"))?,
            was_started_poll: status == "running" && text("type") == RunType::Poll.as_str(),
            request: run
                .try_get::<Option<Value>, _>("request")
                .ok()
                .flatten()
                .unwrap_or_default(),
        };
        match self.outcome_of(&run).await {
            Err(error) => {
                self.mark_run_failed(run_id, &short_error_text(&error))
                    .await
            }
            Ok(outcome) => sqlx::query(
                r#"UPDATE "SecurityEventConnectionRun"
                   SET "status" = $2, "completedAt" = $3, "result" = $4, "error" = $5,
                       "updatedAt" = NOW()
                   WHERE "_id" = $1"#,
            )
            .bind(run_id)
            .bind(outcome.get("status").and_then(Value::as_str))
            .bind(
                outcome
                    .get("completedAt")
                    .and_then(Value::as_str)
                    .and_then(js_date_parse),
            )
            .bind(&*storable_json(&outcome))
            .bind(&*storable_text(
                outcome.get("error").and_then(Value::as_str).unwrap_or(""),
            ))
            .execute(&self.deps.pool)
            .await
            .map(|_| ())
            .map_err(database("What the run found could not be written")),
        }
    }

    /// What a run found, as its row keeps it.
    async fn outcome_of(&self, run: &StoredRun) -> Result<Value, String> {
        let options = RunOptions {
            run_id: Some(run.id),
            ..RunOptions::read(&run.request, Utc::now())?
        };
        self.assert_telemetry_enabled(run.project_id).await?;
        let connection = Connection::read(&self.deps.service, run.connection_id)
            .await?
            .filter(|connection| connection.project_id == run.project_id)
            .filter(|connection| {
                run.request.get("scheduled") != Some(&Value::Bool(true)) || connection.is_enabled
            })
            .ok_or("The connection was deleted or scheduled polling was disabled before this operation started.")?;
        let is_pushed = connection
            .provider
            .is_some_and(|provider| provider.definition().alerts_are_pushed());
        if is_pushed && options.run_type != RunType::Test {
            return Err(PUSHED_ALERTS_NOTHING_TO_POLL.to_string());
        }
        // A poll writes its cursor and what it found together. One whose run could not be written
        // after it is not done again: its cursor moved, and its counts would be lost.
        if let Some(recorded) = recorded_poll(run, &connection) {
            return Ok(recorded);
        }
        sqlx::query(
            r#"UPDATE "SecurityEventConnectionRun"
               SET "status" = 'running', "startedAt" = NOW(), "error" = '', "updatedAt" = NOW()
               WHERE "_id" = $1"#,
        )
        .bind(run.id)
        .execute(&self.deps.pool)
        .await
        .map_err(database("The run could not be written"))?;
        let result = execute_connection(self, &connection, options).await?;
        Ok(json!(result))
    }

    /// Gives up on `run_id`, which nothing was written to for twenty minutes, unless a worker holds
    /// it: whether it no longer stands in the way (`expireStaleRun`).
    async fn expire_stale_run(&self, run_id: Uuid) -> Result<bool, String> {
        let semaphore = self.semaphore();
        let mut lock = LockRequest::new(RUN_LOCK_NAMESPACE, run_id.to_string());
        lock.lock_timeout = Some(StdDuration::from_secs(30));
        lock.acquire_timeout = Some(StdDuration::from_millis(100));
        lock.acquire_attempts_limit = Some(1);
        let lock = match semaphore.lock(lock).await {
            Ok(lock) => lock,
            Err(error) if error.is_timeout() => return Ok(false),
            Err(error) => return Err(error.to_string()),
        };
        let expired = self.expire_locked(run_id).await;
        give_back(&semaphore, &lock).await;
        expired
    }

    async fn expire_locked(&self, run_id: Uuid) -> Result<bool, String> {
        let expired = sqlx::query(
            r#"UPDATE "SecurityEventConnectionRun"
               SET "status" = 'failed', "completedAt" = NOW(), "updatedAt" = NOW(),
                   "error" = 'The worker did not finish this operation within twenty minutes. Check worker health and run it again.'
               WHERE "_id" = $1 AND "status" = ANY($2) AND "deletedAt" IS NULL
                 AND "updatedAt" < NOW() - make_interval(mins => $3)"#,
        )
        .bind(run_id)
        .bind(&ACTIVE_STATUSES[..])
        .bind(i32::try_from(STALE_AFTER_MINUTES).unwrap_or(i32::MAX))
        .execute(&self.deps.pool)
        .await
        .map_err(database("The run could not be written"))?;
        if expired.rows_affected() > 0 {
            return Ok(true);
        }
        // It ended, or went on, while this looked.
        let is_active: Option<bool> = sqlx::query_scalar(
            r#"SELECT "status" = ANY($2) FROM "SecurityEventConnectionRun"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(run_id)
        .bind(&ACTIVE_STATUSES[..])
        .fetch_optional(&self.deps.pool)
        .await
        .map_err(database("The run could not be read"))?;
        Ok(is_active != Some(true))
    }

    /// One tick of the schedule (`enqueueDueConnections`): runs no worker finished are given up on,
    /// and every enabled connection that is due gets a run. One that cannot be queued says so on
    /// the connection and holds up no other.
    ///
    /// # Errors
    ///
    /// When the connections cannot be read.
    pub async fn enqueue_due_connections(&self) -> Result<TickSummary, String> {
        let mut summary = TickSummary {
            expired: self.expire_stale_runs().await?,
            ..TickSummary::default()
        };
        let due = sqlx::query(
            r#"SELECT "_id", "projectId", "provider" FROM "SecurityEventConnection"
               WHERE "isEnabled" = true AND "deletedAt" IS NULL
                 AND ("lastPolledAt" IS NULL OR "lastPolledAt" <= NOW() - make_interval(
                       mins => GREATEST(1, COALESCE(NULLIF("pollIntervalInMinutes", 0), 5))))
               ORDER BY "_id" ASC"#,
        )
        .fetch_all(&self.deps.pool)
        .await
        .map_err(database("The security event connections could not be read"))?;
        for row in due {
            let (Ok(connection_id), Ok(project_id)) =
                (row.try_get::<Uuid, _>("_id"), row.try_get("projectId"))
            else {
                continue;
            };
            let provider: String = row.try_get("provider").unwrap_or_default();
            // A product that sends its alerts is never polled.
            let is_pushed = Provider::parse(&provider)
                .is_some_and(|provider| provider.definition().alerts_are_pushed());
            if is_pushed {
                continue;
            }
            let queued = self
                .enqueue(RunRequest {
                    project_id,
                    connection_id,
                    options: RunOptions::POLL,
                    requested_by: None,
                    is_scheduled: true,
                })
                .await;
            match queued {
                Ok(_) => summary.queued += 1,
                // What a slow poll looks like from here: nothing is wrong.
                Err(NotQueued::Busy) => summary.busy += 1,
                Err(NotQueued::Refused(why)) => {
                    summary.failed += 1;
                    let why = short_error_text(&why);
                    tracing::error!(%connection_id, "Security event connections: the scheduled poll could not be queued: {why}");
                    one_failed("security event connections", &why);
                    let written = sqlx::query(
                        r#"UPDATE "SecurityEventConnection" SET "lastError" = $2, "updatedAt" = NOW()
                           WHERE "_id" = $1"#,
                    )
                    .bind(connection_id)
                    .bind(format!("Scheduler could not queue a poll: {why}"))
                    .execute(&self.deps.pool)
                    .await;
                    if let Err(error) = written {
                        tracing::error!(%connection_id, error = %error, "Security event connections: why the poll could not be queued could not be written on the connection");
                    }
                }
            }
        }
        Ok(summary)
    }

    async fn expire_stale_runs(&self) -> Result<u64, String> {
        let stale: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT "_id" FROM "SecurityEventConnectionRun"
               WHERE "status" IN ('queued', 'running') AND "deletedAt" IS NULL
                 AND "updatedAt" < NOW() - make_interval(mins => $1)
               ORDER BY "_id" ASC"#,
        )
        .bind(i32::try_from(STALE_AFTER_MINUTES).unwrap_or(i32::MAX))
        .fetch_all(&self.deps.pool)
        .await
        .map_err(database("The runs no worker finished could not be read"))?;
        let mut expired = 0;
        for run_id in stale {
            match self.expire_stale_run(run_id).await {
                Ok(true) => expired += 1,
                Ok(false) => {}
                Err(error) => {
                    tracing::error!(%run_id, error = %error, "Security event connections: a run no worker finished could not be given up on");
                    one_failed("security event connections", &error);
                }
            }
        }
        Ok(expired)
    }
}

/// A run, as its row keeps it.
struct StoredRun {
    id: Uuid,
    project_id: Uuid,
    connection_id: Uuid,
    /// Whether it is a poll a worker started before.
    was_started_poll: bool,
    request: Value,
}

/// What the poll of `run` found, when the connection has it written already
/// (`getRecordedPollResult`).
fn recorded_poll(run: &StoredRun, connection: &Connection) -> Option<Value> {
    let last = &connection.last_poll_result;
    let says = |key: &str| last.get(key).and_then(Value::as_str);
    let is_this_run = run.was_started_poll
        && says("runId") == Some(run.id.to_string().as_str())
        && says("type") == Some(RunType::Poll.as_str());
    let has_ended = says("status")
        .is_some_and(|status| ["success", "empty", "partial", "failed"].contains(&status))
        && says("completedAt").and_then(js_date_parse).is_some();
    (is_this_run && has_ended).then(|| Value::Object(last.clone()))
}
