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
//! The runs a plan allows are counted in PostgreSQL each time a run is asked for: Node keeps
//! the count in Valkey for five minutes (`getMonthlyWorkflowRunCount`), which `ou-cache`
//! cannot do (it has no `SET NX` nor increment), and reads the same rows when it has none.

use std::fmt;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ou_base_api::AuthResolver;
use ou_db_pg::{find_table, DbError, InteractionProps, PgService, PlanType};
use ou_jobs::EnqueueJob;
use ou_workers::queues::QueueName;
use ou_workers::WorkerQueueBackend;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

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

/// `WorkflowStatus.Scheduled`.
pub const STATUS_SCHEDULED: &str = "Scheduled";

/// `WorkflowStatus.WorkflowCountExceeded`: a run its project's plan refused.
pub const STATUS_WORKFLOW_COUNT_EXCEEDED: &str = "Workflow Count Exceeded";

/// A run to start (`ExecuteWorkflowType`): the workflow, and what its trigger returns.
#[derive(Debug, Clone, PartialEq)]
pub struct RunRequest {
    /// The workflow's id.
    pub workflow_id: String,
    /// What the trigger hands the run (`returnValues`).
    pub return_values: Map<String, Value>,
}

/// What became of a run the queue was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueuedRun {
    /// Its log row is `Scheduled` and its job is on the queue.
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

/// `QueueWorkflow` on Node's tables and the PostgreSQL job queue (see the module).
#[derive(Clone)]
pub struct PgRunQueue {
    pool: PgPool,
    service: Arc<PgService>,
    standing: Arc<dyn AuthResolver>,
    jobs: Arc<dyn WorkerQueueBackend>,
}

impl fmt::Debug for PgRunQueue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PgRunQueue")
            .field("jobs", &self.jobs)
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
        }
    }

    /// `addWorkflowToQueue`, for a run nobody started by hand: none of a workflow that is not
    /// there, archived or turned off, nor of a blocked project; one its project's plan refuses
    /// is written down as refused; any other is written down as `Scheduled` and queued.
    pub async fn add_workflow_to_queue(&self, run: RunRequest) -> Result<QueuedRun, RunQueueError> {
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
        if let Some(refusal) = self.plan_refusal(&project_id).await? {
            let workflow_log_id = self
                .write_run_log(&run, &project_id, STATUS_WORKFLOW_COUNT_EXCEEDED, &refusal)
                .await?;
            return Ok(QueuedRun::RefusedByPlan {
                workflow_log_id,
                refusal,
            });
        }
        let scheduled = format!("Workflow {} Scheduled.", run.workflow_id);
        let workflow_log_id = self
            .write_run_log(&run, &project_id, STATUS_SCHEDULED, &scheduled)
            .await?;
        let job = workflow_run_job(&run, &workflow_log_id, Utc::now());
        self.jobs
            .enqueue(&job)
            .await
            .map_err(|error| RunQueueError::Queue(error.to_string()))?;
        Ok(QueuedRun::Scheduled { workflow_log_id })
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
        let ran: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM \"WorkflowLog\" WHERE \"projectId\" = $1::uuid \
             AND \"createdAt\" BETWEEN now() - interval '30 days' AND now() \
             AND \"workflowStatus\" NOT IN ('Workflow Count Exceeded', 'Not Scheduled') \
             AND \"deletedAt\" IS NULL",
        )
        .bind(project_id)
        .fetch_one(&self.pool)
        .await?;
        Ok((ran >= allowed).then(|| {
            format!(
                "Workflow cannot run because it already ran {ran} in the last 30 days. Your current plan limit is {allowed}"
            )
        }))
    }

    /// The run's log row (`newRunLog`): who it is of, whether it can be run again and with
    /// what, and `line` at the time it is written.
    async fn write_run_log(
        &self,
        run: &RunRequest,
        project_id: &str,
        status: &str,
        line: &str,
    ) -> Result<String, RunQueueError> {
        let mut row = Map::new();
        row.insert("workflowId".into(), Value::from(run.workflow_id.as_str()));
        row.insert("projectId".into(), Value::from(project_id));
        row.insert("isTestRun".into(), Value::Bool(false));
        let trigger_values = run_again_values(&run.return_values);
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
pub fn run_again_values(return_values: &Map<String, Value>) -> Option<String> {
    let text = Value::Object(return_values.clone()).to_string();
    (crate::js::utf16_len(&text) <= MAX_TRIGGER_VALUES_LENGTH).then_some(text)
}

/// The time a run's log writes before each of its lines, as Node's server writes it
/// (`OneUptimeDate.getCurrentDateAsFormattedString({ showSeconds: true })` in UTC):
/// `Dec 13, 2026, 17:05:09 UTC`.
pub fn run_log_time(at: DateTime<Utc>) -> String {
    at.format("%b %-d, %Y, %H:%M:%S UTC").to_string()
}

/// The job of run `run`, whose log row is `workflow_log_id`, due at `due_at`: the worker
/// runtime's envelope around the job Node queues (`buildWorkflowRunJobData`), keyed by the log
/// row and never tried again (the `Workflow` queue's policy).
pub fn workflow_run_job(
    run: &RunRequest,
    workflow_log_id: &str,
    due_at: DateTime<Utc>,
) -> EnqueueJob {
    let data = json!({
        "data": run.return_values,
        "workflowLogId": workflow_log_id,
        "workflowId": run.workflow_id,
        "callChain": [],
        "runOnlyComponentId": null,
    });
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
