//! `QueueWorkflow.addWorkflowToQueue` on PostgreSQL, for a run that starts on its own: the
//! workflow is read again, and the run of one that is archived, turned off or of a blocked
//! project is refused; the project's plan is asked; then the run's log row is written to
//! Node's `WorkflowLog` (`Scheduled`, or `Workflow Count Exceeded` with why when the plan
//! refuses it) and its job queued on the `Workflow` queue the runner reads.
//!
//! The job is the worker runtime's (`ou-workers`): `{jobName, isScheduledRun, dueAt, data}`,
//! named [`WORKFLOW_RUN_JOB_NAME`], whose `data` is the job Node queues
//! (`buildWorkflowRunJobData`) and whose key is its log row, as Node names the job by it. A job
//! carries its values however large they are: Node keeps those over 256 KB out of Valkey
//! (`WorkflowRunArguments`), which a PostgreSQL queue does not need.
//!
//! The runs a plan allows are cached in Valkey for `WORKFLOW_QUOTA_CACHE_TTL_SECONDS`
//! (default 300 s, `0` disables caching; Node's `QueueWorkflow.getMonthlyWorkflowRunCount`,
//! `#14693`): lazily seeded from PostgreSQL with `SET NX` on miss, atomically incremented
//! with `INCREMENT_IF_EXISTS_LUA` on each scheduled run, and never incremented when refused.

use std::fmt;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use ou_base_api::AuthResolver;
use ou_cache::{AtomicCacheBackend, CacheBackend};
use ou_config::EnvSource;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService, PlanType};
use ou_jobs::EnqueueJob;
use ou_workers::queues::QueueName;
use ou_workers::WorkerQueueBackend;
use serde::Serialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use uuid::Builder;

use crate::engine::WORKFLOW_TURNED_OFF_MESSAGE;

/// The name the runs on the `Workflow` queue go by on the worker runtime, whose handler of it
/// runs them.
pub const WORKFLOW_RUN_JOB_NAME: &str = "Workflow:Run";

/// Why an archived workflow does not run (`WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE`,
/// Common/Types/Workflow/WorkflowArchive.ts).
pub const WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE: &str =
    "This workflow is archived, so it does not run. Unarchive it to run it again.";

/// Why a run of a blocked project is refused (`ExceptionMessages.ProjectBlocked`).
pub const PROJECT_BLOCKED_MESSAGE: &str =
    "This project has been blocked. Please contact your administrator.";

/// What a run refused while its project's subscription is unpaid says (`checkPlan`).
pub const SUBSCRIPTION_UNPAID_REFUSAL: &str = "Workflow cannot run because subscription is unpaid.";

/// The most of a run's values, as JSON text, its log row keeps so it can be run again
/// (`MAX_TRIGGER_VALUES_LENGTH`, in UTF-16 units).
pub const MAX_TRIGGER_VALUES_LENGTH: usize = 1024 * 1024;

/// The most that the runs of one change which their project's plan refuses keep of its values
/// together, in UTF-16 units. A project that starts no run needs no more copies of one record.
pub const MAX_REFUSED_VALUES_LENGTH: usize = 16 * MAX_TRIGGER_VALUES_LENGTH;

/// `WorkflowStatus.Scheduled`.
pub const STATUS_SCHEDULED: &str = "Scheduled";

/// `WorkflowStatus.WorkflowCountExceeded`: a run its project's plan refused.
pub const STATUS_WORKFLOW_COUNT_EXCEEDED: &str = "Workflow Count Exceeded";

/// Key prefix for each project's cached 30-day workflow run count (`QueueWorkflow.ts`).
pub const WORKFLOW_QUOTA_KEY_PREFIX: &str = "oneuptime:workflow:quota:30d:";

/// Default TTL in seconds for cached 30-day workflow run counts (5 minutes).
pub const DEFAULT_WORKFLOW_QUOTA_CACHE_TTL_SECONDS: u64 = 300;

/// Environment variable configuring the workflow quota cache TTL in seconds (`0` disables).
pub const WORKFLOW_QUOTA_CACHE_TTL_ENV: &str = "WORKFLOW_QUOTA_CACHE_TTL_SECONDS";

/// Cache key storing `project_id`'s cached 30-day workflow run count.
pub fn workflow_quota_cache_key(project_id: &str) -> String {
    format!("{WORKFLOW_QUOTA_KEY_PREFIX}{project_id}")
}

/// Reads `WORKFLOW_QUOTA_CACHE_TTL_SECONDS` (default 300 s; `0` disables caching).
pub fn workflow_quota_cache_ttl(env: &EnvSource) -> Duration {
    let mut warnings = Vec::new();
    let secs = env.parse_int(
        WORKFLOW_QUOTA_CACHE_TTL_ENV,
        DEFAULT_WORKFLOW_QUOTA_CACHE_TTL_SECONDS as i64,
        Some(0),
        None,
        &mut warnings,
    );
    for warning in &warnings {
        tracing::warn!(key = %warning.key, "{}", warning.message);
    }
    Duration::from_secs(u64::try_from(secs).unwrap_or(DEFAULT_WORKFLOW_QUOTA_CACHE_TTL_SECONDS))
}

/// Short-lived Valkey/local cache of each project's rolling 30-day workflow run count
/// (Node's `QueueWorkflow.getMonthlyWorkflowRunCount` + `incrementMonthlyWorkflowRunCount`, `#14693`).
#[derive(Clone)]
pub struct WorkflowQuotaCache {
    reader: Arc<dyn CacheBackend>,
    atomic: Arc<dyn AtomicCacheBackend>,
    ttl: Duration,
}

impl fmt::Debug for WorkflowQuotaCache {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkflowQuotaCache")
            .field("ttl", &self.ttl)
            .finish_non_exhaustive()
    }
}

impl WorkflowQuotaCache {
    /// Creates a quota cache using `reader` for lookups, `atomic` for `SET NX` seeding and
    /// `increment_if_exists`, and `ttl` (`Duration::ZERO` disables caching).
    pub fn new(
        reader: Arc<dyn CacheBackend>,
        atomic: Arc<dyn AtomicCacheBackend>,
        ttl: Duration,
    ) -> Self {
        Self {
            reader,
            atomic,
            ttl,
        }
    }

    /// Configured cache TTL (`Duration::ZERO` means caching is disabled).
    #[cfg(any(test, feature = "testkit"))]
    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// Reads `project_id`'s 30-day workflow run count from cache, falling back to PostgreSQL on
    /// miss or cache error and lazily seeding with `SET NX` so concurrent increments are never
    /// clobbered.
    pub async fn get_or_count_30d_runs(
        &self,
        pool: &PgPool,
        project_id: &str,
    ) -> Result<i64, sqlx::Error> {
        let key = workflow_quota_cache_key(project_id);
        if !self.ttl.is_zero() {
            match self.reader.get(&key).await {
                Ok(Some(raw)) => {
                    if let Ok(parsed) = raw.trim().parse::<i64>() {
                        if parsed >= 0 {
                            return Ok(parsed);
                        }
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    tracing::debug!(
                        project_id = %project_id,
                        error = %err,
                        "Workflow quota cache read failed; falling back to Postgres count."
                    );
                }
            }
        }

        let count = count_30d_workflow_runs(pool, project_id).await?;

        if !self.ttl.is_zero() {
            if let Err(err) = self
                .atomic
                .set_if_absent(&key, count.to_string(), self.ttl)
                .await
            {
                tracing::debug!(
                    project_id = %project_id,
                    error = %err,
                    "Workflow quota cache seed failed."
                );
            }
        }
        Ok(count)
    }

    /// Atomically increments `project_id`'s cached 30-day run count if it is currently cached
    /// (`QueueWorkflow.incrementMonthlyWorkflowRunCount`). Never creates a missing key and
    /// fails open on cache errors.
    pub async fn increment(&self, project_id: &str) {
        if self.ttl.is_zero() {
            return;
        }
        let key = workflow_quota_cache_key(project_id);
        if let Err(err) = self.atomic.increment_if_exists(&key).await {
            tracing::debug!(
                project_id = %project_id,
                error = %err,
                "Workflow quota cache increment failed."
            );
        }
    }
}

/// Counts a project's non-refused workflow runs in the rolling 30-day window from PostgreSQL.
pub async fn count_30d_workflow_runs(pool: &PgPool, project_id: &str) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT COUNT(*) FROM \"WorkflowLog\" WHERE \"projectId\" = $1::uuid \
         AND \"createdAt\" BETWEEN now() - interval '30 days' AND now() \
         AND \"workflowStatus\" NOT IN ('Workflow Count Exceeded', 'Not Scheduled') \
         AND \"deletedAt\" IS NULL",
    )
    .bind(project_id)
    .fetch_one(pool)
    .await
}

/// A run to start (`ExecuteWorkflowType`): the workflow, and what its trigger returns.
#[derive(Debug, Clone, PartialEq)]
pub struct RunRequest {
    /// The workflow's id.
    pub workflow_id: String,
    /// What the trigger hands the run (`returnValues`).
    pub return_values: Map<String, Value>,
    /// Workflow IDs that led to this run through record triggers (oldest first), used to stop
    /// recursive record-write loops (#21709).
    pub record_trigger_chain: Vec<String>,
}

/// What became of a run the queue was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueuedRun {
    /// It has its log row, and its job is on the queue.
    Scheduled {
        /// The run's log row.
        workflow_log_id: String,
    },
    /// Its project's plan refused it: its log row (`Workflow Count Exceeded`) says why.
    RefusedByPlan {
        /// The run's log row.
        workflow_log_id: String,
        /// Why.
        refusal: String,
    },
}

/// Why no run was queued, as `addWorkflowToQueue` refuses it.
#[derive(Debug, thiserror::Error)]
pub enum RunQueueError {
    /// The workflow is not there (or deleted).
    #[error("Workflow not found")]
    NotFound,
    /// The workflow is archived.
    #[error("{}", WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE)]
    Archived,
    /// The workflow is turned off, and nobody asked for a test run.
    #[error("{}", WORKFLOW_TURNED_OFF_MESSAGE)]
    TurnedOff,
    /// A master admin blocked the workflow's project.
    #[error("{}", PROJECT_BLOCKED_MESSAGE)]
    ProjectBlocked,
    /// The project's standing could not be read, Node refuses it (the plan of a project that
    /// is gone or has none yet), or the log row could not be written.
    #[error("{0}")]
    Store(#[from] DbError),
    /// A read of the workflow or of the runs failed.
    #[error("{0}")]
    Sql(#[from] sqlx::Error),
    /// The job could not be queued; the run's log row stays `Scheduled`, as Node leaves it.
    #[error("Failed to enqueue workflow job: {0}")]
    Queue(String),
}

impl RunQueueError {
    /// Whether the run was refused, as it would be at another try. Anything else may pass.
    pub fn is_refusal(&self) -> bool {
        match self {
            Self::NotFound | Self::Archived | Self::TurnedOff | Self::ProjectBlocked => true,
            Self::Store(error) => error.is_refusal(),
            Self::Sql(_) | Self::Queue(_) => false,
        }
    }
}

/// `QueueWorkflow` on Node's tables and the PostgreSQL job queue (see the module).
#[derive(Clone)]
pub struct PgRunQueue {
    pool: PgPool,
    service: Arc<PgService>,
    standing: Arc<dyn AuthResolver>,
    jobs: Arc<dyn WorkerQueueBackend>,
    quota_cache: Option<WorkflowQuotaCache>,
}

impl fmt::Debug for PgRunQueue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgRunQueue")
            .field("jobs", &self.jobs)
            .field("quota_cache", &self.quota_cache)
            .finish_non_exhaustive()
    }
}

impl PgRunQueue {
    /// Queues runs of the workflows in `pool`, writing their log rows through `service` (one
    /// whose writes start no workflow: a log row starts none anyway), asking `standing` whether
    /// a project is blocked and what plan it is on, and queueing the jobs on `jobs`.
    pub fn new(
        pool: PgPool,
        service: Arc<PgService>,
        standing: Arc<dyn AuthResolver>,
        jobs: Arc<dyn WorkerQueueBackend>,
    ) -> Self {
        Self {
            pool,
            service,
            standing,
            jobs,
            quota_cache: None,
        }
    }

    /// Attaches a [`WorkflowQuotaCache`] honoring `WORKFLOW_QUOTA_CACHE_TTL_SECONDS` (`#14693`).
    pub fn with_quota_cache(mut self, quota_cache: WorkflowQuotaCache) -> Self {
        self.quota_cache = Some(quota_cache);
        self
    }

    /// `addWorkflowToQueue`, for a run nobody started by hand: none of a workflow that is not
    /// there, archived or turned off, nor of a blocked project; one its project's plan refuses
    /// is written down as refused; any other is written down as `Scheduled` and queued.
    pub async fn add_workflow_to_queue(&self, run: RunRequest) -> Result<QueuedRun, RunQueueError> {
        let mut room = RefusedValuesRoom::default();
        let let_in = self.let_in(&run, None, &mut room).await?;
        self.queue_job_of(&run, let_in).await
    }

    /// [`Self::add_workflow_to_queue`], for the run `run_id` ([`run_id_of`]), which starts once,
    /// however often it is asked for. When it has its log row by now, whoever asked before may not
    /// have come to queue its job, so that is queued again: a job leaves a run alone that another
    /// one has started.
    pub async fn add_run_to_queue(
        &self,
        run_id: &str,
        run: RunRequest,
    ) -> Result<QueuedRun, RunQueueError> {
        let mut room = RefusedValuesRoom::default();
        self.add_run_of_change_to_queue(run_id, run, &mut room)
            .await
    }

    /// [`Self::add_run_to_queue`], for one of the runs that one change starts, which share `room`.
    pub(crate) async fn add_run_of_change_to_queue(
        &self,
        run_id: &str,
        run: RunRequest,
        room: &mut RefusedValuesRoom,
    ) -> Result<QueuedRun, RunQueueError> {
        let let_in_before = QueuedRun::Scheduled {
            workflow_log_id: run_id.to_string(),
        };
        let let_in = if self.has_log_row(run_id).await? {
            let_in_before
        } else {
            match self.let_in(&run, Some(run_id), room).await {
                // Somebody asks for it at the same time, and was faster.
                Err(RunQueueError::Store(DbError::ValueTaken { .. })) => let_in_before,
                let_in => let_in?,
            }
        };
        self.queue_job_of(&run, let_in).await
    }

    async fn has_log_row(&self, run_id: &str) -> Result<bool, sqlx::Error> {
        sqlx::query_scalar("SELECT EXISTS (SELECT 1 FROM \"WorkflowLog\" WHERE \"_id\" = $1::uuid)")
            .bind(run_id)
            .fetch_one(&self.pool)
            .await
    }

    /// Lets `run` in, or refuses it, and writes its log row, of the id `run_id` if it has one. One
    /// that its plan refuses keeps its values where `room` has room for them.
    async fn let_in(
        &self,
        run: &RunRequest,
        run_id: Option<&str>,
        room: &mut RefusedValuesRoom,
    ) -> Result<QueuedRun, RunQueueError> {
        let workflow: Option<(Option<bool>, Option<bool>, String)> = sqlx::query_as(
            "SELECT \"isEnabled\", \"isArchived\", \"projectId\"::text FROM \"Workflow\" \
             WHERE \"_id\" = $1::uuid AND \"deletedAt\" IS NULL",
        )
        .bind(&run.workflow_id)
        .fetch_optional(&self.pool)
        .await?;
        let (is_enabled, is_archived, project_id) = workflow.ok_or(RunQueueError::NotFound)?;
        if is_archived == Some(true) {
            return Err(RunQueueError::Archived);
        }
        if is_enabled != Some(true) {
            return Err(RunQueueError::TurnedOff);
        }
        let project = self.standing.get_project(&project_id).await?;
        if project.is_some_and(|project| project.is_blocked) {
            return Err(RunQueueError::ProjectBlocked);
        }
        let ids = (run_id, project_id.as_str());
        if let Some(refusal) = self.plan_refusal(&project_id).await? {
            let values = room.keep(&run.return_values);
            let status = STATUS_WORKFLOW_COUNT_EXCEEDED;
            let workflow_log_id = self
                .write_run_log(run, ids, (status, &refusal), values)
                .await?;
            return Ok(QueuedRun::RefusedByPlan {
                workflow_log_id,
                refusal,
            });
        }
        let scheduled = format!("Workflow {} Scheduled.", run.workflow_id);
        let values = run_again_values(&run.return_values);
        let workflow_log_id = self
            .write_run_log(run, ids, (STATUS_SCHEDULED, &scheduled), values)
            .await?;
        if let Some(cache) = &self.quota_cache {
            cache.increment(&project_id).await;
        }
        Ok(QueuedRun::Scheduled { workflow_log_id })
    }

    /// Queues the job of `run` when it was let in.
    async fn queue_job_of(
        &self,
        run: &RunRequest,
        let_in: QueuedRun,
    ) -> Result<QueuedRun, RunQueueError> {
        if let QueuedRun::Scheduled { workflow_log_id } = &let_in {
            let job = workflow_run_job(run, workflow_log_id, Utc::now());
            self.jobs
                .enqueue(&job)
                .await
                .map_err(|error| RunQueueError::Queue(error.to_string()))?;
        }
        Ok(let_in)
    }

    /// `checkPlan`: why the project's plan lets no more runs start now, if it does not. A
    /// project billing holds to no plan runs them all.
    async fn plan_refusal(&self, project_id: &str) -> Result<Option<String>, RunQueueError> {
        let Some(plan) = self.standing.get_current_plan(project_id).await? else {
            return Ok(None);
        };
        if plan.is_subscription_unpaid {
            return Ok(Some(SUBSCRIPTION_UNPAID_REFUSAL.to_string()));
        }
        let allowed = runs_allowed(plan.plan);
        if allowed == 0 {
            return Ok(Some(format!(
                "Workflows do not run on the {} plan. Upgrade to the {} plan or above to run them.",
                plan.plan.as_str(),
                PlanType::Growth.as_str()
            )));
        }
        // The runs of the last 30 days: a refusal and a schedule that could not be set are none.
        let ran: i64 = match &self.quota_cache {
            Some(cache) => cache.get_or_count_30d_runs(&self.pool, project_id).await?,
            None => count_30d_workflow_runs(&self.pool, project_id).await?,
        };
        Ok((ran >= allowed).then(|| {
            format!(
                "Workflow cannot run because it already ran {ran} in the last 30 days. Your current plan limit is {allowed}"
            )
        }))
    }

    /// The run's log row (`newRunLog`): who it is of, whether it can be run again and with
    /// what, which are its `trigger_values`, and `line` at the time it is written.
    async fn write_run_log(
        &self,
        run: &RunRequest,
        (run_id, project_id): (Option<&str>, &str),
        (status, line): (&str, &str),
        trigger_values: Option<String>,
    ) -> Result<String, RunQueueError> {
        let mut row = Map::new();
        if let Some(run_id) = run_id {
            row.insert("_id".into(), Value::from(run_id));
        }
        row.insert("workflowId".into(), Value::from(run.workflow_id.as_str()));
        row.insert("projectId".into(), Value::from(project_id));
        row.insert("isTestRun".into(), Value::Bool(false));
        row.insert("canRunAgain".into(), Value::Bool(trigger_values.is_some()));
        if let Some(trigger_values) = trigger_values {
            row.insert("triggerValues".into(), Value::String(trigger_values));
        }
        let logs = format!("{}: {line}", run_log_time(Utc::now()));
        row.insert("logs".into(), Value::String(logs));
        row.insert("workflowStatus".into(), Value::from(status));
        let table =
            find_table("WorkflowLog").ok_or(unwritten("WorkflowLog is not in the schema"))?;
        let created = self
            .service
            .create(table, row, &InteractionProps::root(), Vec::new())
            .await?;
        let id = created.record.get("_id").and_then(Value::as_str);
        id.map(str::to_string)
            .ok_or(unwritten("The run's log row was written without an id"))
    }
}

/// A log row that could not be written, and why.
fn unwritten(why: &str) -> RunQueueError {
    RunQueueError::Store(DbError::BadData(why.to_string()))
}

/// How many runs a project on `plan` may have in 30 days (`WorkflowPlan`).
pub fn runs_allowed(plan: PlanType) -> i64 {
    match plan {
        PlanType::Free => 0,
        PlanType::Growth => 500,
        PlanType::Scale => 2000,
        PlanType::Enterprise => 9_999_999,
    }
}

/// `getRunAgainColumns`: the values a run started with, as the JSON text its log row keeps so
/// it can be run again, unless they are too long to keep.
pub fn run_again_values(return_values: &impl Serialize) -> Option<String> {
    let text = serde_json::to_string(return_values).ok()?;
    (crate::js::utf16_len(&text) <= MAX_TRIGGER_VALUES_LENGTH).then_some(text)
}

/// How much the runs of one change that their project's plan refuses may still keep of its values.
#[derive(Debug)]
pub(crate) struct RefusedValuesRoom {
    left: usize,
}

impl Default for RefusedValuesRoom {
    fn default() -> Self {
        Self {
            left: MAX_REFUSED_VALUES_LENGTH,
        }
    }
}

impl RefusedValuesRoom {
    /// The [`run_again_values`] of the next one, where there is room for them. Nothing is left once
    /// there is not: the others start with the same values, which are not written out for each.
    fn keep(&mut self, return_values: &impl Serialize) -> Option<String> {
        if self.left == 0 {
            return None;
        }
        let text = run_again_values(return_values);
        let left = text
            .as_deref()
            .and_then(|text| self.left.checked_sub(crate::js::utf16_len(text)));
        self.left = left.unwrap_or(0);
        text.filter(|_| left.is_some())
    }
}

/// The time a run's log writes before each of its lines, as Node's server writes it
/// (`OneUptimeDate.getCurrentDateAsFormattedString({ showSeconds: true })` in UTC):
/// `Dec 13, 2026, 17:05:09 UTC`.
pub fn run_log_time(at: DateTime<Utc>) -> String {
    at.format("%b %-d, %Y, %H:%M:%S UTC").to_string()
}

/// The id of the run that `names` name, such as a workflow and the time it was due: the same however
/// often it is asked for, so that whoever was stopped halfway asks again and it is started once.
pub fn run_id_of(names: &[&str]) -> String {
    let digest = Sha256::digest(json!(names).to_string());
    let mut id = [0; 16];
    for (byte, hashed) in id.iter_mut().zip(digest) {
        *byte = hashed;
    }
    Builder::from_random_bytes(id).into_uuid().to_string()
}

/// The job of run `run`, whose log row is `workflow_log_id`, due at `due_at`: the worker
/// runtime's envelope around the job Node queues (`buildWorkflowRunJobData`), keyed by the log
/// row and never tried again (the `Workflow` queue's policy).
pub fn workflow_run_job(
    run: &RunRequest,
    workflow_log_id: &str,
    due_at: DateTime<Utc>,
) -> EnqueueJob {
    let mut data = json!({
        "data": run.return_values,
        "workflowLogId": workflow_log_id,
        "workflowId": run.workflow_id,
        "callChain": [],
        "runOnlyComponentId": null,
        "isResume": false,
    });
    if !run.record_trigger_chain.is_empty() {
        if let Some(map) = data.as_object_mut() {
            map.insert(
                "recordTriggerChain".to_string(),
                json!(run.record_trigger_chain),
            );
        }
    }
    let queue = QueueName::Workflow;
    let mut job = EnqueueJob::new(
        queue.as_str(),
        json!({
            "jobName": WORKFLOW_RUN_JOB_NAME,
            "isScheduledRun": false,
            "dueAt": due_at.to_rfc3339(),
            "data": data,
        }),
    );
    job.max_attempts = queue.policy().retry.max_attempts;
    job.idempotency_key = Some(workflow_log_id.to_string());
    job
}

#[cfg(test)]
mod tests {
    use super::*;
    use ou_cache::LocalCacheBackend;

    #[test]
    fn workflow_quota_cache_ttl_reads_default_zero_override_and_rejects_invalid() {
        let empty = EnvSource::new();
        assert_eq!(workflow_quota_cache_ttl(&empty), Duration::from_secs(300));

        let mut disabled = EnvSource::new();
        disabled.set(WORKFLOW_QUOTA_CACHE_TTL_ENV, "0");
        assert_eq!(workflow_quota_cache_ttl(&disabled), Duration::ZERO);

        let mut custom = EnvSource::new();
        custom.set(WORKFLOW_QUOTA_CACHE_TTL_ENV, "60");
        assert_eq!(workflow_quota_cache_ttl(&custom), Duration::from_secs(60));

        let mut negative = EnvSource::new();
        negative.set(WORKFLOW_QUOTA_CACHE_TTL_ENV, "-5");
        assert_eq!(
            workflow_quota_cache_ttl(&negative),
            Duration::from_secs(300)
        );
    }

    #[tokio::test]
    async fn workflow_quota_cache_increment_updates_seeded_key_and_skips_when_disabled(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let backend = Arc::new(LocalCacheBackend::new(64));
        let reader: Arc<dyn CacheBackend> = backend.clone();
        let atomic: Arc<dyn AtomicCacheBackend> = backend.clone();
        let project_id = "11111111-1111-1111-1111-111111111111";
        let key = workflow_quota_cache_key(project_id);

        let cache = WorkflowQuotaCache::new(
            Arc::clone(&reader),
            Arc::clone(&atomic),
            Duration::from_secs(60),
        );
        // Unseeded key is never created by increment.
        cache.increment(project_id).await;
        assert_eq!(reader.get(&key).await?, None);

        // Seeded key increments atomically and resists duplicate NX seeds.
        assert!(
            atomic
                .set_if_absent(&key, "10".to_string(), Duration::from_secs(60))
                .await?
        );
        cache.increment(project_id).await;
        cache.increment(project_id).await;
        assert_eq!(reader.get(&key).await?.as_deref(), Some("12"));

        // Disabled cache (TTL = 0) never increments.
        let disabled = WorkflowQuotaCache::new(reader.clone(), atomic, Duration::ZERO);
        disabled.increment(project_id).await;
        assert_eq!(reader.get(&key).await?.as_deref(), Some("12"));
        Ok(())
    }
}
