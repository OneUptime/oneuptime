//! Scheduled telemetry & infrastructure monitor evaluator (`TelemetryMonitorEvaluator`),
//! `TelemetryMonitorEvaluation` worker job registration, plus `ServerMonitorIngestJob`,
//! `IncomingEmailIngestJob`, and `ProbeStatusMonitorEvaluator`.
//!
//! Queries ClickHouse (`LogItemV3`, `SpanItemV3`, `ExceptionItemV3`, `ProfileItemV3`,
//! `ProfileSampleItemV3`, `SecurityEventItemV1`, `MetricItemV3`) for all 19 telemetry
//! and infrastructure monitor types and feeds the resulting check payload into
//! [`PgMonitorEvaluator::evaluate_telemetry_response`].

use crate::anomaly::count_history::KeptCounts;
use crate::anomaly::exception_reads::KeptExceptions;
use crate::anomaly::metric_history::KeptBaselines;
use crate::criteria::{stored_id, NotJudged};
use crate::criteria_types::{monitor_type, TELEMETRY_MONITOR_TYPES};
use crate::evaluation_summary::MonitorEvaluationWindow;
use crate::evaluator::{
    find_step_to_judge, refusals, Evaluation, EvaluationError, PgMonitorEvaluator,
};
use crate::history::ClickHouseMonitorSeriesReader;
use crate::infra_scoping::ch_quote;
use crate::metric_formula::{MetricPoint, SeriesAttributes};
use crate::monitor_log::ClickHouseMonitorLogWriter;
use crate::receiving_coverage::INGEST_BACKLOG_ALLOWANCE_MS;
use crate::records::steps_of_row;
use crate::requests_at_once::{read_with_steps, Room, LENGTH_OF_STEPS, ROOM_WITHIN, STEPS_UP_TO};
use crate::silent_series::BETWEEN_READINGS;
use async_trait::async_trait;
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use ou_analytics_api::promql_loki::PromqlEvaluator;
use ou_db_ch::ClickHouseClient;
use ou_jobs::{EnqueueJob, PgJobQueue};
use ou_model_hooks::monitoring_interval::telemetry_next_run_at;
use ou_workers::catalog::{DomainExecutorRegistry, DomainJobExecutor, JobExecutionResult, JobSpec};
use ou_workers::cron::{HandlerError, WorkerJobContext, WorkerJobHandler};
use ou_workers::queues::QueueName;
use ou_workers::WorkerRuntime;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

mod attribute_filters;
mod count_baselines;
pub(crate) mod exception_arrivals;
pub(crate) mod exceptions;
mod extra_monitors;
mod groups;
mod log_groups;
mod managed_devices;
mod metric_arrivals;
mod metric_baselines;
mod metric_queries;
mod openstack_machines;
mod promql;
mod queries;
mod resource_heartbeat;
mod security_events;
mod silent_servers;
mod span_groups;
mod step_memory;
mod telemetry_query;
mod workflow_email;

pub use extra_monitors::*;
pub(crate) use metric_queries::{rows_of_check, RowsOfCheck};
pub use silent_servers::{
    register_server_monitor_executor, should_process_server_monitor,
    CheckServerOnlineStatusExecutor,
};
use span_groups::KeptGroups;
pub use step_memory::CheckMemory;
pub use telemetry_query::repair_former_telemetry_queries;
pub(crate) use telemetry_query::telemetry_query;
pub use workflow_email::build_workflow_trigger_email;

/// Queue used for scheduled telemetry & infrastructure monitor evaluations.
pub const TELEMETRY_EVALUATION_QUEUE: QueueName = QueueName::TelemetryMonitorEvaluation;
/// Primary job name registered on `QueueName::TelemetryMonitorEvaluation`.
pub const TELEMETRY_MONITOR_EVALUATION_JOB: &str = "telemetry-monitor-evaluation";
/// Alternate job name matching Node's `TelemetryMonitorEvaluation` worker naming.
pub const EVALUATE_TELEMETRY_MONITOR_JOB: &str = "EvaluateTelemetryMonitor";
/// Domain cron sweep name for periodic due-monitor evaluation.
pub const TELEMETRY_MONITOR_SWEEP_JOB: &str = "Monitor:EvaluateTelemetryMonitors";
/// Domain cron sweep name for stale server monitors (`ServerMonitor:CheckOnlineStatus`).
pub const SERVER_MONITOR_CHECK_ONLINE_STATUS_JOB: &str = "ServerMonitor:CheckOnlineStatus";
/// Domain cron sweep name for probe status monitors (`ProbeStatusMonitor:CheckProbeStatus`).
pub const PROBE_STATUS_MONITOR_CHECK_JOB: &str = "ProbeStatusMonitor:CheckProbeStatus";
/// Default staleness cutoff in minutes for silent server monitors (`SERVER_MONITOR_STALE_CUTOFF_IN_MINUTES`).
pub const SERVER_MONITOR_STALE_CUTOFF_IN_MINUTES: i64 = 3;
/// ClickHouse expression resolving mobile/app install identifier (`STORED_APP_INSTALL_SQL`).
pub const STORED_APP_INSTALL_SQL: &str = "if(attributes['resource.app.installation.id'] != '', attributes['resource.app.installation.id'], attributes['resource.device.id'])";

/// Ingest job names for Server and Incoming Email monitors on `MonitorIngest`.
pub mod extra_ingest_jobs {
    pub const SERVER_MONITOR_INGEST: &str = "server-monitor-ingest";
    pub const INCOMING_EMAIL_INGEST: &str = "incoming-email-ingest";
}

/// Default rolling lookback window when a telemetry step specifies none (5 minutes).
pub(super) const DEFAULT_LOOKBACK_SECONDS: i64 = 300;
/// Page size for keyset-paginated telemetry monitor sweeps (`#14431`).
const SWEEP_PAGE_SIZE: i64 = 500;
/// Cooperative sweep deadline in seconds (below the 300s cron timeout).
const SWEEP_DEADLINE_SECS: u64 = 240;
/// Agents and collectors send what they gathered every five or ten seconds.
const SENT_AFTER: ChronoDuration = ChronoDuration::seconds(10);
/// How long after the end of its window a check judges when no later one makes up for it: what
/// was sent by [`SENT_AFTER`] is stored by then, or the check looks again [`STORING_WAIT`] later.
const LATE_DATA_WAIT: ChronoDuration = ChronoDuration::seconds(20);
const STORING_WAIT: Duration = Duration::from_secs(5);
/// How long all that a check reads may take together: its job is cut off after five minutes, and
/// could say nothing of it then.
const LONGEST_READ: Duration = Duration::from_secs(270);
/// How soon a check is tried again that found no memory for its data points.
const BUSY_TRIED_AGAIN_AFTER: Duration = Duration::from_secs(5);
/// How long after its time such a check says in the log of its monitor that it still waits.
const BUSY_TOLD_AFTER: ChronoDuration = ChronoDuration::minutes(1);
/// Maximum `groupByAttributes` keys honored on Logs / Traces monitors.
pub(super) const MAX_GROUP_BY_ATTRS: usize = 10;

/// Creates the [`EnqueueJob`] on `QueueName::TelemetryMonitorEvaluation` that judges `monitor_id`
/// by the window that ended at `due_at`, however late it runs and however often it is tried. One
/// check of a monitor waits or runs at a time. The queue keeps some of its slots for projects that
/// run few, so the job names its project.
pub fn telemetry_evaluation_job(
    (project_id, monitor_id): (Uuid, Uuid),
    due_at: DateTime<Utc>,
) -> EnqueueJob {
    let mut job = EnqueueJob::new(
        TELEMETRY_EVALUATION_QUEUE.as_str(),
        json!({
            "jobName": TELEMETRY_MONITOR_EVALUATION_JOB,
            "isScheduledRun": false,
            "dueAt": due_at.to_rfc3339(),
            "data": {
                "monitorId": monitor_id.to_string(),
                "projectId": project_id.to_string(),
            },
        }),
    );
    job.max_attempts = TELEMETRY_EVALUATION_QUEUE.policy().retry.max_attempts;
    job.idempotency_key = Some(format!("telemetry-eval:{monitor_id}"));
    job
}

/// The check of a monitor that is due.
struct DueCheck {
    project_id: Uuid,
    monitor_id: Uuid,
    /// When it was due: the end of the window it judges.
    due_at: DateTime<Utc>,
    /// When the check after it is due.
    next_at: DateTime<Utc>,
}

impl DueCheck {
    /// The check of a monitor that is due by `now` (`getTelemetryEvaluationDueAt`).
    ///
    /// It was due at the time the monitor has stored, however late the scheduler looks, so that
    /// the windows of a monitor follow on from one another. It is due now when nothing is stored,
    /// as of a new monitor, or when the check after it is due as well: the monitor was switched
    /// off, or no server ran. The windows that went by meanwhile are not judged.
    fn of_row(row: &PgRow, now: DateTime<Utc>) -> Result<Self, sqlx::Error> {
        let monitor_id: Uuid = row.try_get("_id")?;
        let interval: Option<String> = row.try_get("monitoringInterval")?;
        let stored: Option<DateTime<Utc>> = row.try_get("telemetryMonitorNextMonitorAt")?;
        let id = monitor_id.to_string();
        let check_after = |run| telemetry_next_run_at(&id, interval.as_deref(), run);
        let due_at = stored
            .filter(|stored| check_after(*stored) > now)
            .unwrap_or(now);
        Ok(Self {
            project_id: row.try_get("projectId")?,
            monitor_id,
            due_at,
            next_at: check_after(due_at),
        })
    }
}

/// A monitor as its check reads it.
struct CheckedMonitor {
    id: Uuid,
    project_id: Uuid,
    mtype: String,
    interval: Option<String>,
    steps: Value,
    /// The memory that they take.
    _room: Room,
}

impl CheckedMonitor {
    fn step(&self) -> Option<&Map<String, Value>> {
        find_step_to_judge(&self.steps, None)
    }

    /// Whether the check after the one due at `due_at` reads the last minute of its window again,
    /// and so counts what arrives late.
    fn is_read_again(&self, step: &Map<String, Value>, due_at: DateTime<Utc>) -> bool {
        let (id, interval) = (self.id.to_string(), self.interval.as_deref());
        let until_the_next = telemetry_next_run_at(&id, interval, due_at) - due_at;
        let window = step_lookback_seconds(&self.mtype, step).saturating_mul(1000);
        window >= until_the_next.num_milliseconds() + INGEST_BACKLOG_ALLOWANCE_MS
    }
}

/// Evaluates all 19 telemetry & infrastructure monitor types by querying ClickHouse
/// and delegating criteria judgment, status transitions, incident/alert management,
/// and `MonitorLogV4` logging to [`PgMonitorEvaluator`].
#[derive(Clone)]
pub struct TelemetryMonitorEvaluator {
    pool: PgPool,
    clickhouse: ClickHouseClient,
    evaluator: PgMonitorEvaluator,
    /// What was read of the earlier weeks, for the checks of the hours to come.
    kept_baselines: Arc<KeptBaselines>,
    kept_counts: Arc<KeptCounts>,
    kept_exceptions: Arc<KeptExceptions>,
    kept_span_groups: Arc<KeptGroups>,
    /// Answers the expressions of the monitors written in PromQL.
    promql: PromqlEvaluator,
    /// What checks may take of memory, and one of them of time.
    memory: CheckMemory,
    longest_read: Duration,
}

impl fmt::Debug for TelemetryMonitorEvaluator {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TelemetryMonitorEvaluator")
            .field("evaluator", &self.evaluator)
            .finish_non_exhaustive()
    }
}

impl TelemetryMonitorEvaluator {
    /// Creates a telemetry monitor evaluator backed by PostgreSQL `pool`,
    /// `clickhouse`, and `evaluator`.
    ///
    /// Automatically attaches [`ClickHouseMonitorLogWriter`] and
    /// [`ClickHouseMonitorSeriesReader`] to `evaluator` if not already set,
    /// ensuring telemetry monitor evaluations persist `MonitorLogV4` rows and
    /// support over-time series criteria out of the box.
    pub fn new(
        pool: PgPool,
        clickhouse: ClickHouseClient,
        mut evaluator: PgMonitorEvaluator,
    ) -> Self {
        if !evaluator.has_monitor_log_writer() {
            evaluator = evaluator.with_monitor_log_writer(Arc::new(
                ClickHouseMonitorLogWriter::new(clickhouse.clone()),
            ));
        }
        if !evaluator.has_series_reader() {
            evaluator = evaluator.with_series_reader(Arc::new(ClickHouseMonitorSeriesReader::new(
                clickhouse.clone(),
            )));
        }
        Self {
            promql: PromqlEvaluator::new(clickhouse.clone(), pool.clone()),
            pool,
            clickhouse,
            evaluator,
            kept_baselines: Arc::default(),
            kept_counts: Arc::default(),
            kept_exceptions: Arc::default(),
            kept_span_groups: Arc::default(),
            memory: CheckMemory::default(),
            longest_read: LONGEST_READ,
        }
    }

    /// It, with checks that may hold only so much memory.
    #[must_use]
    pub fn with_memory(mut self, memory: CheckMemory) -> Self {
        self.memory = memory;
        self
    }

    /// It, with checks that may read only so long.
    #[cfg(any(test, feature = "testkit"))]
    #[must_use]
    pub fn with_longest_read(mut self, longest_read: Duration) -> Self {
        self.longest_read = longest_read;
        self
    }

    /// Returns the PostgreSQL pool backing this evaluator.
    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    /// Returns the underlying [`PgMonitorEvaluator`].
    pub fn evaluator(&self) -> &PgMonitorEvaluator {
        &self.evaluator
    }

    /// Enqueues due active telemetry/infrastructure monitors onto
    /// [`QueueName::TelemetryMonitorEvaluation`] using keyset pagination
    /// (`_id > cursor ORDER BY _id ASC LIMIT 500`) until either `limit` monitors
    /// are enqueued (or ALL due monitors when `limit <= 0`) or the cooperative
    /// deadline passes (`#14431`, matching Node's `enqueueDueTelemetryMonitorEvaluationJobs`).
    pub async fn enqueue_due_monitors(
        &self,
        now: DateTime<Utc>,
        limit: i64,
    ) -> Result<usize, EvaluationError> {
        let types: Vec<String> = TELEMETRY_MONITOR_TYPES
            .iter()
            .map(ToString::to_string)
            .collect();
        let queue = PgJobQueue::new(self.pool.clone());
        let unlimited = limit <= 0;
        let max_to_enqueue = if unlimited {
            usize::MAX
        } else {
            limit as usize
        };
        let started = Instant::now();
        let mut after_id: Option<Uuid> = None;
        let mut enqueued = 0usize;

        while enqueued < max_to_enqueue && started.elapsed().as_secs() < SWEEP_DEADLINE_SECS {
            let remaining = max_to_enqueue.saturating_sub(enqueued);
            let page_limit = if unlimited {
                SWEEP_PAGE_SIZE
            } else {
                (remaining as i64).clamp(1, SWEEP_PAGE_SIZE)
            };

            let rows = sqlx::query(
                r#"SELECT m."_id", m."projectId", m."monitoringInterval",
                          m."telemetryMonitorNextMonitorAt"
                   FROM "Monitor" m
                   JOIN "Project" p ON p."_id" = m."projectId"
                   WHERE m."monitorType" = ANY($1::text[])
                     AND m."deletedAt" IS NULL
                     AND m."isArchived" = false
                     AND m."disableActiveMonitoring" = false
                     AND m."disableActiveMonitoringBecauseOfManualIncident" = false
                     AND m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false
                     AND p."deletedAt" IS NULL
                     AND p."isBlocked" = false
                     AND (m."telemetryMonitorNextMonitorAt" IS NULL OR m."telemetryMonitorNextMonitorAt" <= $2)
                     AND ($3::uuid IS NULL OR m."_id" > $3)
                   ORDER BY m."_id" ASC
                   LIMIT $4"#,
            )
            .bind(&types)
            .bind(now)
            .bind(after_id)
            .bind(page_limit)
            .fetch_all(&self.pool)
            .await?;

            if rows.is_empty() {
                break;
            }
            let fetched_len = rows.len() as i64;
            for row in rows {
                let check = DueCheck::of_row(&row, now)?;
                after_id = Some(check.monitor_id);
                let ids = (check.project_id, check.monitor_id);
                let job = telemetry_evaluation_job(ids, check.due_at);
                let queued = queue.enqueue(&job).await.map_err(|err| {
                    EvaluationError::Locked(format!(
                        "failed to enqueue telemetry monitor job: {err}"
                    ))
                })?;
                // While the check before it waits or runs, this one stays due as it is.
                if queued.is_none() {
                    continue;
                }
                self.stamp_next_check(&check, now).await?;
                enqueued += 1;
            }

            if fetched_len < page_limit {
                break;
            }
        }
        Ok(enqueued)
    }

    /// Enqueues ALL due active telemetry/infrastructure monitors via keyset pagination.
    pub async fn enqueue_all_due_monitors(
        &self,
        now: DateTime<Utc>,
    ) -> Result<usize, EvaluationError> {
        self.enqueue_due_monitors(now, 0).await
    }

    /// Stamps a monitor whose check was queued, or made, with when that was and when its next one
    /// is due. A monitor that is due at a later time by now, because its interval was changed or
    /// another server was first, keeps that time.
    async fn stamp_next_check(
        &self,
        check: &DueCheck,
        now: DateTime<Utc>,
    ) -> Result<(), sqlx::Error> {
        sqlx::query(
            r#"UPDATE "Monitor"
               SET "telemetryMonitorLastMonitorAt" = $2,
                   "telemetryMonitorNextMonitorAt" = $3,
                   "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $1
                 AND ("telemetryMonitorNextMonitorAt" IS NULL
                      OR "telemetryMonitorNextMonitorAt" <= $4)"#,
        )
        .bind(check.monitor_id)
        .bind(now)
        .bind(check.next_at)
        .bind(check.due_at)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Judges one telemetry or infrastructure monitor by the window that ends `now`.
    pub async fn evaluate_monitor(
        &self,
        monitor_id: Uuid,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        let monitor = self.read_monitor(monitor_id).await?;
        self.judge_check(&monitor, now, now).await
    }

    async fn read_monitor(&self, id: Uuid) -> Result<CheckedMonitor, EvaluationError> {
        let sql = format!(
            r#"SELECT "projectId", "monitorType", "monitoringInterval", {STEPS_UP_TO}
               FROM "Monitor" {LENGTH_OF_STEPS}
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#
        );
        let (row, room) = read_with_steps(&self.pool, Room::for_queries(), &sql, id)
            .await?
            .ok_or(EvaluationError::Refused(refusals::MONITOR_NOT_FOUND))?;
        let mtype: Option<String> = row.try_get("monitorType")?;
        Ok(CheckedMonitor {
            id,
            project_id: row.try_get("projectId")?,
            mtype: mtype.unwrap_or_default(),
            interval: row.try_get("monitoringInterval")?,
            steps: steps_of_row(&row)?,
            _room: room,
        })
    }

    /// Runs the check that was due at `due_at`, unless what belongs in its window can still be on
    /// its way: then it says how much longer the check waits.
    async fn run_check(
        &self,
        monitor_id: Uuid,
        due_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Option<Duration>, EvaluationError> {
        let monitor = self.read_monitor(monitor_id).await?;
        let wait = self.wait_for_late_data(&monitor, due_at, now).await;
        if wait.is_none() {
            self.judge_check(&monitor, due_at, now).await?;
        }
        Ok(wait)
    }

    /// A check waits for late data when no later one reads the end of its window again: for
    /// [`LATE_DATA_WAIT`], and longer while OneUptime still stores what it had received by then,
    /// or cannot say whether it does. A due time far ahead says that a clock is wrong, and is not
    /// waited for.
    async fn wait_for_late_data(
        &self,
        monitor: &CheckedMonitor,
        due_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Option<Duration> {
        let step = monitor.step()?;
        let late = now - due_at;
        let allowance = ChronoDuration::milliseconds(INGEST_BACKLOG_ALLOWANCE_MS);
        if late >= allowance || late < -LATE_DATA_WAIT || monitor.is_read_again(step, due_at) {
            return None;
        }
        if late < LATE_DATA_WAIT {
            return (LATE_DATA_WAIT - late).to_std().ok();
        }
        if monitor.mtype == monitor_type::SECURITY_EVENTS {
            return None;
        }
        let coverage = self.evaluator.receiving_coverage()?;
        let is_storing = coverage.is_storing_what_came_by(due_at + SENT_AFTER, now);
        is_storing.await.unwrap_or(true).then_some(STORING_WAIT)
    }

    /// Judges `monitor` by the window that ended at `due_at`, querying ClickHouse for its
    /// configured signal. What comes of it happens `now`. A due time that is ahead of this
    /// server's clock ends the window now.
    ///
    /// The scheduler alone says when a monitor is due next: a check that runs late, or is tried
    /// again, moves nothing.
    async fn judge_check(
        &self,
        monitor: &CheckedMonitor,
        due_at: DateTime<Utc>,
        now: DateTime<Utc>,
    ) -> Result<Evaluation, EvaluationError> {
        let (monitor_id, project_id) = (monitor.id, monitor.project_id);
        let mtype = monitor.mtype.as_str();
        let nothing_changed = || Evaluation {
            monitor_id: monitor_id.to_string(),
            project_id: project_id.to_string(),
            ..Evaluation::default()
        };
        let Some(step) = monitor.step() else {
            return Ok(nothing_changed());
        };
        let step_id = stored_id(step.get("id"));

        // Consult ReceivingCoverage before evaluating telemetry windows (`#14425` Finding 3):
        // after an outage/restart of OneUptime itself, defer judging empty/incomplete windows
        // and clip evaluation to `evaluate_until` when ingest is behind.
        let lookback_ms = step_lookback_seconds(mtype, step).saturating_mul(1000);
        let evaluate_until = if let Some(coverage) = self.evaluator.receiving_coverage() {
            let plan = coverage
                .plan_telemetry_evaluation(lookback_ms, now, Some(due_at))
                .await?;
            if !plan.evaluate {
                tracing::info!(
                    monitor_id = %monitor_id,
                    project_id = %project_id,
                    deferred_because = ?plan.deferred_because,
                    evaluate_until = %plan.evaluate_until,
                    "deferring telemetry monitor evaluation until receiving coverage window refills"
                );
                return Ok(nothing_changed());
            }
            // An event counts from when it was stored, so none of its window still waits.
            if mtype == monitor_type::SECURITY_EVENTS {
                due_at.min(now)
            } else {
                plan.evaluate_until
            }
        } else {
            due_at.min(now)
        };

        let (evaluator, step_id) = (&self.evaluator, step_id.as_deref());
        let ids = (project_id, monitor_id);
        // What the check reads is there until it is judged.
        let mut memory = self.memory.of_check(project_id);
        let steps = &monitor.steps;
        let read =
            self.query_clickhouse_for_step(ids, mtype, steps, step, evaluate_until, &mut memory);
        // A short wait for memory is not taken from its time: its job lasts a little longer.
        let longest = self.longest_read + self.longest_read / 20;
        let read = tokio::time::timeout(longest, read).await;
        let read = read.unwrap_or_else(|_| {
            if memory.took(self.longest_read) {
                Err(self.took_too_long())
            } else {
                // Its queries may be quick enough without a long one.
                Err(EvaluationError::Busy)
            }
        });
        let judged = match read {
            // Its next reading may still say how the resource is.
            Ok(check) if check.get(BETWEEN_READINGS).is_some() => return Ok(nothing_changed()),
            Ok(check) => {
                let window = MonitorEvaluationWindow {
                    starts_at: evaluate_until - ChronoDuration::milliseconds(lookback_ms),
                    ends_at: evaluate_until,
                    includes_end: Some(false),
                };
                evaluator
                    .evaluate_telemetry_window(monitor_id, step_id, &check, Some(window), now)
                    .await
            }
            Err(error) => Err(error),
        };
        match judged {
            // Trying again changes nothing. Somebody has to correct the monitor.
            Err(EvaluationError::NotJudged(reason)) => {
                evaluator.record_not_judged(ids, mtype, &reason, now).await;
                Ok(nothing_changed())
            }
            Err(EvaluationError::OverLimit(reason)) => {
                evaluator.record_not_judged(ids, mtype, &reason, now).await;
                let reason = Some(&reason);
                evaluator.note_over_limit(monitor_id, reason, now).await;
                Ok(nothing_changed())
            }
            Ok(evaluation) => {
                evaluator.note_over_limit(monitor_id, None, now).await;
                Ok(evaluation)
            }
            Err(error) => Err(error),
        }
    }

    fn took_too_long(&self) -> EvaluationError {
        EvaluationError::OverLimit(NotJudged(format!(
            "The queries of this monitor took longer than {} seconds together. Shorten the time range, add filters, or split them across more monitors.",
            self.longest_read.as_secs()
        )))
    }

    /// Selects up to `limit` due active telemetry/infrastructure monitors and evaluates each by
    /// the window that ended when it was due. One whose check fails stays due.
    pub async fn evaluate_due_monitors(
        &self,
        now: DateTime<Utc>,
        limit: i64,
    ) -> Result<usize, EvaluationError> {
        let types: Vec<String> = TELEMETRY_MONITOR_TYPES
            .iter()
            .map(ToString::to_string)
            .collect();
        let rows = sqlx::query(
            r#"SELECT m."_id", m."projectId", m."monitoringInterval",
                      m."telemetryMonitorNextMonitorAt"
               FROM "Monitor" m
               JOIN "Project" p ON p."_id" = m."projectId"
               WHERE m."monitorType" = ANY($1::text[])
                 AND m."deletedAt" IS NULL
                 AND m."isArchived" = false
                 AND m."disableActiveMonitoring" = false
                 AND m."disableActiveMonitoringBecauseOfManualIncident" = false
                 AND m."disableActiveMonitoringBecauseOfScheduledMaintenanceEvent" = false
                 AND p."deletedAt" IS NULL
                 AND p."isBlocked" = false
                 AND (m."telemetryMonitorNextMonitorAt" IS NULL OR m."telemetryMonitorNextMonitorAt" <= $2)
               ORDER BY m."telemetryMonitorNextMonitorAt" ASC NULLS FIRST, m."_id" ASC
               LIMIT $3"#,
        )
        .bind(&types)
        .bind(now)
        .bind(limit.max(1))
        .fetch_all(&self.pool)
        .await?;

        let mut evaluated = 0;
        for row in rows {
            let check = DueCheck::of_row(&row, now)?;
            let judged = async {
                let monitor = self.read_monitor(check.monitor_id).await?;
                self.judge_check(&monitor, check.due_at, now).await
            };
            match judged.await {
                Ok(_) => {
                    self.stamp_next_check(&check, now).await?;
                    evaluated += 1;
                }
                Err(EvaluationError::Refused(_)) => {}
                Err(err) => {
                    tracing::warn!(
                        monitor_id = %check.monitor_id,
                        error = %err,
                        "telemetry monitor evaluation failed"
                    );
                }
            }
        }
        Ok(evaluated)
    }
}

/// Worker job handler executing queued `TelemetryMonitorEvaluation` jobs on
/// [`QueueName::TelemetryMonitorEvaluation`].
#[derive(Debug, Clone)]
pub struct TelemetryMonitorEvaluationJob {
    evaluator: Arc<TelemetryMonitorEvaluator>,
}

impl TelemetryMonitorEvaluationJob {
    /// Creates a new `TelemetryMonitorEvaluation` worker handler.
    pub fn new(evaluator: Arc<TelemetryMonitorEvaluator>) -> Self {
        Self { evaluator }
    }
}

#[async_trait]
impl WorkerJobHandler for TelemetryMonitorEvaluationJob {
    async fn run(&self, ctx: WorkerJobContext) -> Result<(), HandlerError> {
        let now = Utc::now();
        let data = ctx.payload.get("data").unwrap_or(&ctx.payload);
        let monitor_id = stored_id(data.get("monitorId"))
            .or_else(|| stored_id(ctx.payload.get("monitorId")))
            .and_then(|s| Uuid::parse_str(&s).ok());

        match monitor_id {
            Some(mid) => {
                let due_at = parse_optional_timestamp(ctx.payload.get("dueAt"));
                let ran = async {
                    match due_at {
                        Some(due_at) => self.evaluator.run_check(mid, due_at, now).await,
                        None => {
                            let judged = self.evaluator.evaluate_monitor(mid, now).await;
                            judged.map(|_| None)
                        }
                    }
                };
                match ran.await {
                    Ok(None) => Ok(()),
                    Ok(Some(wait)) => Err(HandlerError::NotItsTurn {
                        wait,
                        reason: "telemetry of its window can still arrive".to_string(),
                    }),
                    Err(EvaluationError::NoRoom(others)) => Err(HandlerError::NotItsTurn {
                        wait: ROOM_WITHIN,
                        reason: others.to_string(),
                    }),
                    Err(EvaluationError::Refused(reason)) => {
                        tracing::debug!(monitor_id = %mid, "{reason} Skipping telemetry evaluation.");
                        Ok(())
                    }
                    Err(busy @ EvaluationError::Busy) => {
                        let now = Utc::now();
                        if let Some(due_at) = due_at.filter(|due| now - *due > BUSY_TOLD_AFTER) {
                            let evaluator = self.evaluator.evaluator();
                            evaluator.record_still_waits(mid, due_at, now).await;
                        }
                        Err(HandlerError::NotItsTurn {
                            wait: BUSY_TRIED_AGAIN_AFTER,
                            reason: busy.to_string(),
                        })
                    }
                    Err(err) => {
                        let error = err.to_string();
                        if ctx.max_attempts > 0 && ctx.attempt >= ctx.max_attempts {
                            let evaluator = self.evaluator.evaluator();
                            evaluator.give_up_check(Some(mid), &error).await;
                        }
                        Err(HandlerError::Failed(error))
                    }
                }
            }
            None => {
                self.evaluator
                    .evaluate_due_monitors(now, 100)
                    .await
                    .map_err(|err| HandlerError::caused_by(&err))?;
                Ok(())
            }
        }
    }
}

/// Registers [`TelemetryMonitorEvaluationJob`] on `runtime` for
/// `QueueName::TelemetryMonitorEvaluation` and instructs `runtime` to consume that queue.
pub fn register_telemetry_monitor_evaluation(
    runtime: &WorkerRuntime,
    evaluator: Arc<TelemetryMonitorEvaluator>,
) {
    let handler: Arc<dyn WorkerJobHandler> =
        Arc::new(TelemetryMonitorEvaluationJob::new(evaluator));
    runtime.dictionary().register_handler(
        TELEMETRY_MONITOR_EVALUATION_JOB,
        None,
        Arc::clone(&handler),
    );
    runtime
        .dictionary()
        .register_handler(EVALUATE_TELEMETRY_MONITOR_JOB, None, handler);
    runtime.also_work(TELEMETRY_EVALUATION_QUEUE);
}

/// Cron-triggered sweep executor registered on [`DomainExecutorRegistry`].
///
/// Enqueues per-monitor jobs onto [`QueueName::TelemetryMonitorEvaluation`]
/// (matching Node's `ScheduleTelemetryMonitorEvaluations` / `enqueueDueTelemetryMonitorEvaluationJobs`)
/// so evaluations fan out across workers instead of blocking the cron loop inline.
#[derive(Debug, Clone)]
pub struct TelemetryMonitorSweepExecutor {
    evaluator: Arc<TelemetryMonitorEvaluator>,
    inline: bool,
}

impl TelemetryMonitorSweepExecutor {
    /// Creates a scheduled sweep executor that enqueues due telemetry monitors onto
    /// [`QueueName::TelemetryMonitorEvaluation`].
    pub fn new(evaluator: Arc<TelemetryMonitorEvaluator>) -> Self {
        Self {
            evaluator,
            inline: false,
        }
    }

    /// Switches between queued fan-out (default: `false`) and inline evaluation (`true`).
    #[cfg(any(test, feature = "testkit"))]
    pub fn with_inline_execution(mut self, inline: bool) -> Self {
        self.inline = inline;
        self
    }
}

#[async_trait]
impl DomainJobExecutor for TelemetryMonitorSweepExecutor {
    async fn execute(
        &self,
        _spec: &'static JobSpec,
        _ctx: &WorkerJobContext,
    ) -> Result<JobExecutionResult, HandlerError> {
        let now = Utc::now();
        if self.inline {
            let count = self
                .evaluator
                .evaluate_due_monitors(now, 100)
                .await
                .map_err(|err| HandlerError::caused_by(&err))?;
            return Ok(JobExecutionResult {
                records_processed: count as u64,
                summary: format!(
                    "{TELEMETRY_MONITOR_SWEEP_JOB}: evaluated {count} telemetry monitors"
                ),
            });
        }
        let count = self
            .evaluator
            .enqueue_all_due_monitors(now)
            .await
            .map_err(|err| HandlerError::caused_by(&err))?;
        Ok(JobExecutionResult {
            records_processed: count as u64,
            summary: format!("{TELEMETRY_MONITOR_SWEEP_JOB}: enqueued {count} telemetry monitors"),
        })
    }
}

/// Registers [`TelemetryMonitorSweepExecutor`] on `registry`.
pub fn register_telemetry_monitor_executor(
    registry: &mut DomainExecutorRegistry,
    evaluator: Arc<TelemetryMonitorEvaluator>,
) {
    registry.register_job(
        TELEMETRY_MONITOR_SWEEP_JOB,
        Arc::new(TelemetryMonitorSweepExecutor::new(evaluator)),
    );
}

// ============================================================================
// ClickHouse SQL & Step Config Helpers
// ============================================================================

pub(super) fn is_unknown_column_error(err: &EvaluationError) -> bool {
    let msg = err.to_string();
    msg.contains("UNKNOWN_IDENTIFIER")
        || msg.contains("Unknown expression")
        || msg.contains("Missing columns")
}

pub(super) fn retain_latest_per_series(points: Vec<MetricPoint>) -> Vec<MetricPoint> {
    let mut latest: BTreeMap<Arc<SeriesAttributes>, MetricPoint> = BTreeMap::new();
    for pt in points {
        match latest.get(&pt.attributes) {
            Some(existing) if existing.timestamp > pt.timestamp => {}
            _ => {
                latest.insert(Arc::clone(&pt.attributes), pt);
            }
        }
    }
    latest.into_values().collect()
}

pub(super) fn parse_span_status_codes(value: Option<&Value>) -> Vec<i32> {
    let Some(Value::Array(arr)) = value else {
        return Vec::new();
    };
    arr.iter()
        .filter_map(|item| match item {
            Value::Number(n) => n.as_i64().and_then(|i| i32::try_from(i).ok()),
            Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
                "unset" | "0" => Some(0),
                "ok" | "1" => Some(1),
                "error" | "2" => Some(2),
                _ => s.trim().parse::<i32>().ok(),
            },
            _ => None,
        })
        .collect()
}

/// The text a step looks for, as it was typed: a space before or after it is part of it.
pub(super) fn typed_text(saved: Option<&Value>) -> Option<&str> {
    saved?.as_str().filter(|text| !text.is_empty())
}

pub(super) fn json_u64(v: Option<&Value>) -> Option<u64> {
    match v? {
        Value::Number(n) => n.as_u64().or_else(|| n.as_f64().map(|f| f as u64)),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

pub(super) fn json_f64(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => s.trim().parse::<f64>().ok(),
        _ => None,
    }
}

/// Computes the 2-decimal percentage of affected sessions/installs, capped at 100%,
/// returning `None` when `total == 0` (`ExceptionMonitorEvaluation.getShareWithExceptionsPercent`).
pub(super) fn share_with_exceptions_percent(affected: u64, total: u64) -> Option<f64> {
    if total == 0 {
        return None;
    }
    let capped = affected.min(total);
    let pct = ((capped as f64 / total as f64) * 10_000.0).round() / 100.0;
    Some(pct)
}

/// Serializes one [`MetricPoint`] series into a `metricResult` JSON element.
pub(super) fn series_to_metric_result_json(alias: &str, points: &[MetricPoint]) -> Value {
    let data: Vec<Value> = points
        .iter()
        .map(|p| {
            let mut obj = Map::new();
            obj.insert("timestamp".to_string(), Value::String(p.timestamp.clone()));
            obj.insert("value".to_string(), json!(p.value));
            if !p.attributes.is_empty() {
                obj.insert("attributes".to_string(), json!(*p.attributes));
            }
            Value::Object(obj)
        })
        .collect();
    json!({
        "alias": alias,
        "data": data,
    })
}

/// Unwraps single-wrapped (`{ secretKey, serverMonitorResponse: { ... } }`) and
/// double-wrapped (`{ secretKey, serverMonitorResponse: { serverMonitorResponse: { ... } } }`)
/// server monitor ingest envelopes cleanly (`ProcessServerMonitorIngest.ts`).
pub fn unwrap_server_monitor_payload(data: &Value) -> Value {
    let first = data
        .get("serverMonitorResponse")
        .filter(|v| v.is_object())
        .unwrap_or(data);
    let inner = first
        .get("serverMonitorResponse")
        .filter(|v| v.is_object())
        .unwrap_or(first);
    inner.clone()
}

pub(super) fn parse_optional_timestamp(value: Option<&Value>) -> Option<DateTime<Utc>> {
    let val = value?;
    match val {
        Value::String(s) => DateTime::parse_from_rfc3339(s.trim())
            .ok()
            .map(|dt| dt.with_timezone(&Utc)),
        Value::Number(n) => n.as_i64().and_then(DateTime::from_timestamp_millis),
        Value::Object(obj) => obj
            .get("value")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s.trim()).ok())
            .map(|dt| dt.with_timezone(&Utc)),
        _ => None,
    }
}

#[cfg(test)]
mod incoming_email_and_lookback_tests {
    use super::*;
    use crate::criteria_types::monitor_type;
    use serde_json::json;

    #[test]
    fn step_lookback_seconds_reads_per_type_configured_windows() {
        let log_step = json!({ "logMonitor": { "lastXSecondsOfLogs": 600 } });
        assert_eq!(
            step_lookback_seconds(
                monitor_type::LOGS,
                log_step.as_object().unwrap_or(&Map::new())
            ),
            600
        );
        let trace_step = json!({ "traceMonitor": { "lastXSecondsOfSpans": 900 } });
        assert_eq!(
            step_lookback_seconds(
                monitor_type::TRACES,
                trace_step.as_object().unwrap_or(&Map::new())
            ),
            900
        );
        let host_step = json!({ "hostMonitor": { "lastXSecondsOfMetrics": 180 } });
        assert_eq!(
            step_lookback_seconds("Host", host_step.as_object().unwrap_or(&Map::new())),
            180
        );
    }

    #[test]
    fn the_end_of_a_window_is_read_again_when_it_outlasts_the_interval_by_a_minute() {
        let after = DateTime::from_timestamp_nanos(1_781_524_800_000_000_000);
        let (every_5_minutes, hourly) = (Some("*/5 * * * *"), Some("0 * * * *"));
        for (window, interval, is_read_again) in [
            (60, None, false),
            (90, None, false),
            (120, None, true),
            (300, every_5_minutes, false),
            (360, every_5_minutes, true),
            (3600, hourly, false),
            (7200, hourly, true),
        ] {
            let monitor = CheckedMonitor {
                id: Uuid::new_v4(),
                project_id: Uuid::new_v4(),
                mtype: monitor_type::LOGS.to_string(),
                interval: interval.map(str::to_string),
                steps: Value::Null,
                _room: Room::for_queries(),
            };
            let step = json!({ "logMonitor": { "lastXSecondsOfLogs": window } });
            let step = step.as_object().cloned().unwrap_or_default();
            let due_at = telemetry_next_run_at(&monitor.id.to_string(), interval, after);
            let found = monitor.is_read_again(&step, due_at);
            assert_eq!(found, is_read_again, "{window} {interval:?}");
        }
    }

    #[test]
    fn telemetry_helper_branches_cover_timestamps() {
        assert!(parse_optional_timestamp(Some(&json!("2026-06-15T12:00:00Z"))).is_some());
        assert!(parse_optional_timestamp(Some(&json!(1_700_000_000_000_i64))).is_some());
        assert!(
            parse_optional_timestamp(Some(&json!({ "value": "2026-06-15T12:00:00Z" }))).is_some()
        );
        assert!(parse_optional_timestamp(Some(&json!(true))).is_none());
        assert!(is_unknown_column_error(&EvaluationError::Locked(
            "UNKNOWN_IDENTIFIER: foo".to_string()
        )));
    }
}
