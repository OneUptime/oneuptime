//! Workflow queue and persistence traits, `PgWorkflowQueue`, `enqueue_workflow_run`,
//! and in-memory test doubles.

use crate::api::StepSampleRun;
use crate::engine::run_log::{test_run_line, RunLog};
use crate::engine::{kept_trigger_values, WORKFLOW_TURNED_OFF_MESSAGE};
use crate::kept_schedules::{KeptSchedule, ScheduledWorkflow};
use crate::principal::RunAsGrant;
use crate::redaction::DEFAULT_MAX_WORKFLOW_LOG_CHARS;
use crate::run_as::RunAsAction;
use crate::run_records::RunRecordRead;
#[cfg(any(test, feature = "testkit"))]
use crate::scheduler::schedule_named;
use crate::step_trace::{serialize_step_trace, WorkflowStepTrace};
#[cfg(any(test, feature = "testkit"))]
use crate::template::OAuth2TokenRefresher;
use crate::types::{
    ExecuteWorkflowRequest, WorkflowDefinition, WorkflowError, WorkflowLogRecord, WorkflowStatus,
    WorkflowVariable, WorkflowWebhookState,
};
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ou_base_api::ProjectPlan;
use ou_db_pg::InteractionProps;
use ou_schema_ir::PgTableDescriptor;
#[cfg(any(test, feature = "testkit"))]
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
#[cfg(any(test, feature = "testkit"))]
use std::ops::Bound;
use std::time::Duration;
use uuid::Uuid;

/// Job queued onto the `Workflow` durable queue (`ou-jobs` `"Workflow"` partition).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueuedWorkflowJob {
    /// Target workflow request.
    pub request: ExecuteWorkflowRequest,
    /// Delay before execution becomes claimable (`Duration::ZERO` for immediate runs/approvals).
    pub delay_ms: u64,
    /// Optional deduplication key.
    pub idempotency_key: Option<String>,
    /// Whether the job wakes a run that waits (Node's `isResume`), rather than starts one.
    pub is_resume: bool,
}

/// Queue abstraction decoupling `WorkflowEngine` from `PgJobQueue` vs in-memory queues.
#[async_trait]
pub trait WorkflowQueue: Send + Sync + Debug {
    /// Enqueues a workflow run or delayed resume job onto the `"Workflow"` queue.
    async fn enqueue(&self, job: QueuedWorkflowJob) -> Result<(), WorkflowError>;
}

/// Logical `ou_jobs` queue partition for workflow execution and delayed resumes.
pub const WORKFLOW_QUEUE_NAME: &str = "Workflow";

/// Production [`WorkflowQueue`] adapter backed directly by `ou_jobs::PgJobQueue`
/// (`"Workflow"` queue partition, `max_attempts = 1` so failed workflows never auto-retry).
#[derive(Debug, Clone)]
pub struct PgWorkflowQueue {
    pg_queue: ou_jobs::PgJobQueue,
}

impl PgWorkflowQueue {
    /// Wraps an `ou_jobs::PgJobQueue`.
    pub fn new(pg_queue: ou_jobs::PgJobQueue) -> Self {
        Self { pg_queue }
    }

    /// Builds the `ou_jobs::EnqueueJob` descriptor for a `QueuedWorkflowJob`.
    /// Wraps `job.request` in the `WorkerRuntime` job envelope (`jobName: "Workflow:Run"`)
    /// matching `PgRunQueue::workflow_run_job` so `WorkerRuntime` dispatches it to
    /// `WorkflowJobExecutor`.
    pub fn build_enqueue_job(job: &QueuedWorkflowJob) -> ou_jobs::EnqueueJob {
        let mut data = job.request.to_job();
        data["isResume"] = Value::Bool(job.is_resume);
        let delay_i64 = i64::try_from(job.delay_ms).unwrap_or(i64::MAX);
        let due_at = Utc::now() + chrono::Duration::milliseconds(delay_i64);
        let payload = serde_json::json!({
            "jobName": crate::WORKFLOW_RUN_JOB_NAME,
            "isScheduledRun": false,
            "dueAt": due_at.to_rfc3339(),
            "data": data,
        });
        let mut enq = ou_jobs::EnqueueJob::new(WORKFLOW_QUEUE_NAME, payload);
        enq.max_attempts = 1;
        enq.delay = Duration::from_millis(job.delay_ms);
        enq.idempotency_key = job.idempotency_key.clone();
        enq
    }
}

#[async_trait]
impl WorkflowQueue for PgWorkflowQueue {
    async fn enqueue(&self, job: QueuedWorkflowJob) -> Result<(), WorkflowError> {
        let enq = Self::build_enqueue_job(&job);
        self.pg_queue
            .enqueue(&enq)
            .await
            .map_err(|e| WorkflowError::Internal(format!("Failed to enqueue workflow job: {e}")))?;
        Ok(())
    }
}

/// In-memory `WorkflowQueue` recording all enqueued jobs (including delayed resumes), for tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryWorkflowQueue {
    jobs: Mutex<Vec<QueuedWorkflowJob>>,
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryWorkflowQueue {
    /// Returns a snapshot of all queued jobs.
    pub fn queued_jobs(&self) -> Vec<QueuedWorkflowJob> {
        self.jobs.lock().clone()
    }

    /// Pops the next queued job if any.
    pub fn pop_front(&self) -> Option<QueuedWorkflowJob> {
        let mut guard = self.jobs.lock();
        if guard.is_empty() {
            None
        } else {
            Some(guard.remove(0))
        }
    }
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl WorkflowQueue for InMemoryWorkflowQueue {
    async fn enqueue(&self, job: QueuedWorkflowJob) -> Result<(), WorkflowError> {
        self.jobs.lock().push(job);
        Ok(())
    }
}

/// Persistence interface for workflows, variables, and workflow logs (including atomic
/// conditional status transitions without loading `logs` blobs for `TimeoutJobs`).
#[async_trait]
pub trait WorkflowStore: Send + Sync + Debug {
    /// Loads a workflow definition by ID.
    async fn get_workflow(
        &self,
        workflow_id: &str,
    ) -> Result<Option<WorkflowDefinition>, WorkflowError>;

    /// Looks up a workflow by its presented webhook secret key.
    async fn find_workflow_by_webhook_key(
        &self,
        secret_key: &str,
    ) -> Result<Option<WorkflowDefinition>, WorkflowError>;

    /// Looks up a workflow by its presented incoming email secret key.
    async fn find_workflow_by_incoming_email_key(
        &self,
        secret_key: &str,
    ) -> Result<Option<WorkflowDefinition>, WorkflowError>;

    /// Lists enabled, non-archived workflows in `project_id` matching any of `trigger_ids`.
    async fn find_workflows_by_triggers(
        &self,
        project_id: &str,
        trigger_ids: &[String],
    ) -> Result<Vec<WorkflowDefinition>, WorkflowError>;

    /// Loads fresh local + global variables for `(project_id, workflow_id)`.
    async fn list_variables(
        &self,
        project_id: &str,
        workflow_id: &str,
    ) -> Result<Vec<WorkflowVariable>, WorkflowError>;

    /// Creates or updates a `WorkflowLogRecord`.
    async fn save_log(&self, log: WorkflowLogRecord) -> Result<(), WorkflowError>;

    /// Fetches a `WorkflowLogRecord` by ID.
    async fn get_log(&self, log_id: &str) -> Result<Option<WorkflowLogRecord>, WorkflowError>;

    /// Takes a run off its wait, to carry it on or to end it: from `Waiting` to `Running`.
    /// Returns the run as its row holds it now; `None` when it waits no longer. Two that ask at
    /// once - an approval decided as its time runs out, a late resume job as the sweeper ends the
    /// run - never both get it, so neither writes over the other's log. What it goes on with
    /// stays on its row until it ends or waits again, for the case that its server stops first.
    async fn take_waiting_run(
        &self,
        log_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<WorkflowLogRecord>, WorkflowError>;

    /// Lists recent logs for `workflow_id` (newest first, up to `limit`).
    async fn list_logs_for_workflow(
        &self,
        workflow_id: &str,
        limit: usize,
    ) -> Result<Vec<WorkflowLogRecord>, WorkflowError>;

    /// Cursor-paginated lookup of stuck log IDs for `Workflow:TimeoutJobs` without reading
    /// `logs` TEXT blobs.
    async fn find_stuck_log_ids(
        &self,
        status: WorkflowStatus,
        cutoff: DateTime<Utc>,
        after_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>, WorkflowError>;

    /// Atomically ends a stuck run as Node's `markTimedOutWithoutSelectingLogs` does: from
    /// `expected_status` to `Error`, with `log_line` appended, without loading `logs` upfront.
    /// The sweeper sets `clear_resume_state` for runs that had started (`Waiting`, `Running`):
    /// they also lose `resume_data` + `resume_at` and get `completed_at`; a `Scheduled` run
    /// gets neither, as in Node.
    async fn mark_timed_out_atomic(
        &self,
        log_id: &str,
        expected_status: WorkflowStatus,
        log_line: &str,
        clear_resume_state: bool,
        now: DateTime<Utc>,
    ) -> Result<bool, WorkflowError>;

    /// Notes on its workflow how the run `log` ended, for the workflow's owners to be told when it
    /// starts failing and when it works again (`ou_workers::executors::workflow_failing`), if it
    /// says how the workflow does ([`WorkflowLogRecord::end_that_counts`]). A store with no
    /// database has nobody to tell.
    async fn note_end_of_run(&self, _log: &WorkflowLogRecord) {}

    /// Records a verified incoming webhook delivery on the workflow row
    /// (`lastWebhookRequestAt = at`, clearing `lastWebhookError` / `lastWebhookErrorAt`,
    /// without bumping `updatedAt`).
    async fn record_webhook_accepted(
        &self,
        _workflow_id: &str,
        _at: DateTime<Utc>,
    ) -> Result<(), WorkflowError> {
        Ok(())
    }

    /// Records a refused incoming webhook error on the workflow row (`lastWebhookError`,
    /// `lastWebhookErrorAt`, without bumping `updatedAt`), throttled to at most once every
    /// 60 seconds for the same error message (`HUNTRESS_ERROR_RECORD_INTERVAL_MS`).
    async fn record_webhook_error(
        &self,
        _workflow_id: &str,
        _message: &str,
        _at: DateTime<Utc>,
    ) -> Result<(), WorkflowError> {
        Ok(())
    }

    /// Reads the recorded webhook delivery state for a workflow (for diagnostics/tests).
    async fn get_webhook_state(
        &self,
        _workflow_id: &str,
    ) -> Result<WorkflowWebhookState, WorkflowError> {
        Ok(WorkflowWebhookState::default())
    }

    /// Returns `true` when `project_id` has been blocked by a master admin.
    async fn is_project_blocked(&self, _project_id: &str) -> Result<bool, WorkflowError> {
        Ok(false)
    }

    /// At most `limit` of the workflows that a schedule starts, in the order of their ids, after
    /// the id `after`; from the first one where that is empty.
    async fn scheduled_workflows(
        &self,
        _after: &str,
        _limit: usize,
    ) -> Result<Vec<ScheduledWorkflow>, WorkflowError> {
        Ok(Vec::new())
    }

    /// The workflow `workflow_id`, if a schedule starts it.
    async fn scheduled_workflow(
        &self,
        _workflow_id: &str,
    ) -> Result<Option<ScheduledWorkflow>, WorkflowError> {
        Ok(None)
    }

    /// Keeps `to` as the schedule that the workflow `workflow_id` runs by, unless it is no longer
    /// `from`: somebody else has changed it since it was read.
    async fn keep_schedule(
        &self,
        _workflow_id: &str,
        _from: &KeptSchedule,
        _to: &KeptSchedule,
    ) -> Result<(), WorkflowError> {
        Ok(())
    }

    /// Forgets the schedules of the workflows that none starts any more.
    async fn forget_ended_schedules(&self) -> Result<(), WorkflowError> {
        Ok(())
    }

    /// Whether the workflow `workflow_id` has run since `since` without somebody starting it by
    /// hand.
    async fn has_run_since(
        &self,
        _workflow_id: &str,
        _since: DateTime<Utc>,
    ) -> Result<bool, WorkflowError> {
        Ok(false)
    }

    /// Checks whether `project_id`'s subscription plan refuses a new workflow run right now
    /// (`QueueWorkflow.checkPlan`), returning `Some(reason)` when refused.
    async fn check_plan_refusal(&self, _project_id: &str) -> Result<Option<String>, WorkflowError> {
        Ok(None)
    }

    /// Increments `project_id`'s cached rolling 30-day workflow run count after a run is
    /// scheduled (`QueueWorkflow.incrementMonthlyWorkflowRunCount`, `#14693`).
    async fn increment_monthly_workflow_run_count(&self, _project_id: &str) {}

    /// Resolves the project's billing plan and unpaid-subscription status when billing is
    /// enabled (Node's `CallerPlan.withPlan` -> `ProjectService.getCurrentPlan`).
    /// Returns `Ok(None)` when billing is disabled or the store has no billing resolver.
    async fn resolve_project_plan(
        &self,
        _project_id: &str,
    ) -> Result<Option<ProjectPlan>, WorkflowError> {
        Ok(None)
    }

    /// Resolves the active [`RunAsGrant`] for `workflow` when a run starts or resumes
    /// (`WorkflowRunAsAuthority.resolveForRun`).
    async fn resolve_run_as_grant(
        &self,
        workflow: &WorkflowDefinition,
    ) -> Result<RunAsGrant, WorkflowError> {
        Ok(crate::run_as::grant_from_workflow_run_as(&workflow.run_as))
    }

    /// What a person can be called: their name, then their email address. Nothing when they
    /// cannot be read, for a run is not refused over a line of its log.
    async fn names_of_person(&self, _user_id: &str) -> Vec<String> {
        Vec::new()
    }

    /// Of the workflows `ids` (in lower case) of `project_id`, those the caller `access.props`
    /// stands for may not run by hand - the whole of it, again, or one step - each with why,
    /// past the permission that was asked first (`WorkflowRunAccess.assertMayRunWorkflow`,
    /// `assertMayRunStep`): they hold what a workflow runs as, and it is one their grant
    /// reaches. A store with no database has nothing more to ask.
    async fn refused_by_hand(
        &self,
        _project_id: &str,
        _ids: &BTreeSet<String>,
        _access: &RunByHand<'_>,
    ) -> Result<BTreeMap<String, String>, WorkflowError> {
        Ok(BTreeMap::new())
    }

    /// Refuses, with [`WorkflowError::NotAuthorized`], who may not run `workflow` by hand
    /// ([`Self::refused_by_hand`]).
    async fn assert_may_run_by_hand(
        &self,
        workflow: &WorkflowDefinition,
        access: &RunByHand<'_>,
    ) -> Result<(), WorkflowError> {
        let ids = BTreeSet::from([workflow.id.to_lowercase()]);
        let refused = self
            .refused_by_hand(&workflow.project_id, &ids, access)
            .await?;
        match refused.into_values().next() {
            Some(why) => Err(WorkflowError::NotAuthorized(why)),
            None => Ok(()),
        }
    }

    /// The rows of `table` that `read` asks for - its query in its project, with the caller's
    /// own permissions (`props`, held to that project), newest first, at most `read.limit` of
    /// them, held to `read.narrowed_by` - for Run Workflow to look up the record a run names
    /// (`RunRecordSearch.read`). A read the caller may not make is
    /// [`WorkflowError::NotAuthorized`]. A store with no database finds none.
    async fn find_run_records(
        &self,
        _table: &'static PgTableDescriptor,
        _read: &RunRecordRead,
        _props: &InteractionProps,
    ) -> Result<Vec<Map<String, Value>>, WorkflowError> {
        Ok(Vec::new())
    }

    /// Reads whether `workflow_id` belongs to `project_id` and is readable by `props`
    /// (enforcing label allow/block, `Owned` scope, and unpaid-subscription lockout, matching
    /// Node `WorkflowService.findOneById({ id: workflowId, select: { _id, projectId }, props })`).
    /// Returns `Ok(Some(workflow_id))` when readable in `project_id`, `Ok(None)` when absent,
    /// in another project, or filtered out by per-record permissions, and `Err(NotAuthorized)`
    /// when the caller lacks table permission or the subscription is unpaid.
    async fn read_workflow_for_caller(
        &self,
        workflow_id: &str,
        project_id: &str,
        _props: &InteractionProps,
    ) -> Result<Option<String>, WorkflowError> {
        let Some(wf) = self.get_workflow(workflow_id).await? else {
            return Ok(None);
        };
        if wf.project_id != project_id {
            return Ok(None);
        }
        Ok(Some(wf.id))
    }

    /// Reads one page of `WorkflowLog` runs (newest first) for `POST /workflow/step-samples/{id}`
    /// under the caller's own permissions when `props` is `Some` (matching Node
    /// `StepSamplesAPI.readRuns` -> `WorkflowLogService.findBy(..., props)`).
    async fn list_step_sample_runs_for_caller(
        &self,
        workflow_id: &str,
        project_id: &str,
        skip: usize,
        limit: usize,
        _props: Option<&InteractionProps>,
    ) -> Result<Vec<StepSampleRun>, WorkflowError> {
        let logs = self
            .list_logs_for_workflow(workflow_id, skip.saturating_add(limit))
            .await?;
        Ok(logs
            .into_iter()
            .filter(|log| log.project_id == project_id)
            .skip(skip)
            .take(limit)
            .map(|log| StepSampleRun {
                created_at: Some(log.created_at),
                step_trace: serialize_step_trace(&log),
            })
            .collect())
    }
}

/// Who starts a run of a workflow by hand, or decides what a run of it asks for approval, and
/// with which of their grants ([`WorkflowStore::refused_by_hand`]).
#[derive(Debug, Clone, Copy)]
pub struct RunByHand<'a> {
    /// The caller, as the request's session read them.
    pub props: &'a InteractionProps,
    /// Whether they hold a permission that edits workflows (`WORKFLOW_EDIT_PERMISSIONS`).
    pub may_edit: bool,
    /// Whether they hold a permission that only runs them (`WORKFLOW_RUN_ONLY_PERMISSIONS`).
    pub may_run_only: bool,
    /// The run-only permissions, whose rows alone decide which workflows such a grant reaches.
    pub run_only_permissions: &'a [&'a str],
    /// One step on its own, which only an editor runs.
    pub one_step: bool,
    /// What they do with it, for the refusal of who does not hold what it runs as.
    pub action: RunAsAction,
    /// What any other refusal says (`WORKFLOW_RUN_REFUSED_MESSAGE`,
    /// `WORKFLOW_STEP_RUN_REFUSED_MESSAGE`).
    pub refusal: &'a str,
}

/// Outcome of letting a new workflow run in ([`enqueue_workflow_run`],
/// `QueueWorkflow.addWorkflowToQueue`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnqueuedWorkflowRun {
    /// A `Scheduled` `WorkflowLog` row was created for the run.
    Scheduled {
        /// Identifier of the newly created `WorkflowLog` row.
        workflow_log_id: String,
    },
    /// The project's plan refused the run; a `Workflow Count Exceeded` log row was written.
    RefusedByPlan {
        /// Identifier of the `WorkflowLog` row recording the refusal.
        workflow_log_id: String,
        /// Human-readable refusal reason.
        refusal: String,
    },
}

/// Unified `QueueWorkflow.addWorkflowToQueue` entrypoint for manual, webhook, Huntress,
/// incoming-email, model-trigger, child-workflow, and scheduled runs: lets the run in
/// ([`admit_workflow_run`]) and enqueues a `Workflow:Run` job carrying its `workflowLogId`.
///
/// A run whose row `request` names is let in once, however often it is asked for: whoever asked for
/// it before may have been stopped before its job was queued. A job of a run that has started
/// already does nothing.
pub async fn enqueue_workflow_run(
    store: &dyn WorkflowStore,
    queue: &dyn WorkflowQueue,
    mut request: ExecuteWorkflowRequest,
    idempotency_key: Option<String>,
) -> Result<EnqueuedWorkflowRun, WorkflowError> {
    let let_in_before = match &request.workflow_log_id {
        Some(id) => store.get_log(id).await?,
        None => None,
    };
    let admitted = match let_in_before {
        Some(log) => EnqueuedWorkflowRun::Scheduled {
            workflow_log_id: log.id,
        },
        None => admit_workflow_run(store, &mut request).await?,
    };
    if let EnqueuedWorkflowRun::Scheduled { workflow_log_id } = &admitted {
        queue
            .enqueue(QueuedWorkflowJob {
                request,
                delay_ms: 0,
                idempotency_key: idempotency_key.or_else(|| Some(workflow_log_id.clone())),
                is_resume: false,
            })
            .await?;
    }
    Ok(admitted)
}

/// Lets a run in, or refuses it: validates archived / enabled / blocked-project / plan gates and
/// creates the run's `WorkflowLog` row (`Scheduled` or `Workflow Count Exceeded`), which
/// `request` names from then on.
pub(crate) async fn admit_workflow_run(
    store: &dyn WorkflowStore,
    request: &mut ExecuteWorkflowRequest,
) -> Result<EnqueuedWorkflowRun, WorkflowError> {
    let wf = store
        .get_workflow(&request.workflow_id)
        .await?
        .ok_or_else(|| WorkflowError::NotFound("Workflow not found".to_string()))?;

    if wf.is_archived {
        return Err(WorkflowError::BadData(
            crate::run_queue::WORKFLOW_ARCHIVED_RUN_REFUSED_MESSAGE.to_string(),
        ));
    }
    if !wf.is_enabled && !request.is_test_run {
        return Err(WorkflowError::BadData(
            WORKFLOW_TURNED_OFF_MESSAGE.to_string(),
        ));
    }
    if store.is_project_blocked(&wf.project_id).await? {
        return Err(WorkflowError::ProjectBlocked(
            crate::run_queue::PROJECT_BLOCKED_MESSAGE.to_string(),
        ));
    }

    let now = Utc::now();
    let log_id = request
        .workflow_log_id
        .clone()
        .unwrap_or_else(|| Uuid::now_v7().to_string());
    let trigger_values = kept_trigger_values(request);
    let started_by = request.started_by_user_id.as_deref();
    let test_run_line = test_run_line(store, request.is_test_run, started_by).await;
    // The row's lines: a test run's say first that it is one.
    let log_of = |line: String| {
        let mut log = RunLog::going_on("", DEFAULT_MAX_WORKFLOW_LOG_CHARS);
        for line in test_run_line.iter().chain([&line]) {
            log.say(now, line, &[]);
        }
        log.text(&[])
    };

    if let Some(refusal) = store.check_plan_refusal(&wf.project_id).await? {
        store
            .save_log(WorkflowLogRecord {
                id: log_id.clone(),
                project_id: wf.project_id.clone(),
                workflow_id: wf.id.clone(),
                workflow_status: WorkflowStatus::WorkflowCountExceeded,
                logs: log_of(refusal.clone()),
                step_trace: WorkflowStepTrace::default(),
                trigger_values,
                resume_data: None,
                resume_at: None,
                created_at: now,
                started_at: None,
                updated_at: now,
                completed_at: Some(now),
                started_by_user_id: request.started_by_user_id.clone(),
                run_as: wf.run_as.clone(),
                run_as_given_by_user_id: None,
                run_as_given_by_api_key_id: None,
                run_as_given_by_api_key_name: None,
                is_test_run: request.is_test_run,
                is_dry_run: request.is_dry_run,
            })
            .await?;
        return Ok(EnqueuedWorkflowRun::RefusedByPlan {
            workflow_log_id: log_id,
            refusal,
        });
    }

    store
        .save_log(WorkflowLogRecord {
            id: log_id.clone(),
            project_id: wf.project_id.clone(),
            workflow_id: wf.id.clone(),
            workflow_status: WorkflowStatus::Scheduled,
            logs: log_of(format!("Workflow {} Scheduled.", wf.id)),
            step_trace: WorkflowStepTrace::default(),
            trigger_values,
            resume_data: None,
            resume_at: None,
            created_at: now,
            started_at: None,
            updated_at: now,
            completed_at: None,
            started_by_user_id: request.started_by_user_id.clone(),
            run_as: wf.run_as.clone(),
            run_as_given_by_user_id: None,
            run_as_given_by_api_key_id: None,
            run_as_given_by_api_key_name: None,
            is_test_run: request.is_test_run,
            is_dry_run: request.is_dry_run,
        })
        .await?;
    store
        .increment_monthly_workflow_run_count(&wf.project_id)
        .await;

    request.workflow_log_id = Some(log_id.clone());
    Ok(EnqueuedWorkflowRun::Scheduled {
        workflow_log_id: log_id,
    })
}

/// Minimum interval between writes of the same webhook error reason
/// (`HUNTRESS_ERROR_RECORD_INTERVAL_MS` = 60 seconds).
pub const HUNTRESS_ERROR_RECORD_INTERVAL_MS: i64 = 60 * 1000;

/// Thread-safe in-memory `WorkflowStore` suitable for unit, integration, and HTTP tests.
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default)]
pub struct InMemoryWorkflowStore {
    workflows: Mutex<BTreeMap<String, WorkflowDefinition>>,
    variables: Mutex<Vec<WorkflowVariable>>,
    logs: Mutex<BTreeMap<String, WorkflowLogRecord>>,
    schedules: Mutex<BTreeMap<String, KeptSchedule>>,
    saved_at: Mutex<BTreeMap<String, DateTime<Utc>>>,
    webhook_states: Mutex<BTreeMap<String, WorkflowWebhookState>>,
    blocked_projects: Mutex<BTreeSet<String>>,
    project_plans: Mutex<BTreeMap<String, ProjectPlan>>,
}

#[cfg(any(test, feature = "testkit"))]
impl InMemoryWorkflowStore {
    /// Registers or updates a workflow definition.
    pub fn upsert_workflow(&self, wf: WorkflowDefinition) {
        self.workflows.lock().insert(wf.id.clone(), wf);
    }

    /// Configures a billing plan and unpaid-subscription status for `project_id` (for tests).
    pub fn set_project_plan(&self, project_id: impl Into<String>, plan: ProjectPlan) {
        self.project_plans
            .lock()
            .insert(project_id.into().to_lowercase(), plan);
    }

    /// Marks `project_id` as blocked or unblocked (for tests).
    pub fn set_project_blocked(&self, project_id: impl Into<String>, blocked: bool) {
        let mut guard = self.blocked_projects.lock();
        if blocked {
            guard.insert(project_id.into());
        } else {
            guard.remove(&project_id.into());
        }
    }

    /// Registers or replaces a workflow variable by ID.
    pub fn upsert_variable(&self, var: WorkflowVariable) {
        let mut guard = self.variables.lock();
        if let Some(slot) = guard.iter_mut().find(|v| v.id == var.id) {
            *slot = var;
        } else {
            guard.push(var);
        }
    }

    /// Says that the workflow `workflow_id` was last saved `at` that time. One of which nobody says
    /// was saved long ago.
    pub fn set_saved_at(&self, workflow_id: &str, at: DateTime<Utc>) {
        self.saved_at.lock().insert(workflow_id.to_string(), at);
    }

    /// The schedule kept of the workflow `workflow_id`.
    pub fn kept_schedule(&self, workflow_id: &str) -> KeptSchedule {
        let schedules = self.schedules.lock();
        schedules.get(workflow_id).cloned().unwrap_or_default()
    }

    /// `workflow` as its schedule is looked at, if a schedule starts it.
    fn scheduled(&self, workflow: &WorkflowDefinition) -> Option<ScheduledWorkflow> {
        has_live_schedule(workflow).then(|| ScheduledWorkflow {
            id: workflow.id.clone(),
            project_id: workflow.project_id.clone(),
            schedule: schedule_named(Some(&workflow.trigger_arguments), &workflow.graph),
            withholds_global_variables: workflow.run_as.should_withhold_global_variables(),
            saved_at: self
                .saved_at
                .lock()
                .get(&workflow.id)
                .copied()
                .unwrap_or_default(),
            kept: self.kept_schedule(&workflow.id),
        })
    }
}

/// Whether a schedule starts `workflow` (`isScheduleLive`).
#[cfg(any(test, feature = "testkit"))]
fn has_live_schedule(workflow: &WorkflowDefinition) -> bool {
    workflow.is_enabled
        && !workflow.is_archived
        && workflow.trigger_id.as_deref() == Some("schedule")
}

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl WorkflowStore for InMemoryWorkflowStore {
    async fn get_workflow(
        &self,
        workflow_id: &str,
    ) -> Result<Option<WorkflowDefinition>, WorkflowError> {
        Ok(self.workflows.lock().get(workflow_id).cloned())
    }

    async fn find_workflow_by_webhook_key(
        &self,
        secret_key: &str,
    ) -> Result<Option<WorkflowDefinition>, WorkflowError> {
        Ok(self
            .workflows
            .lock()
            .values()
            .find(|wf| {
                wf.webhook_secret_key
                    .as_deref()
                    .is_some_and(|k| ou_crypto::timing_safe_equal(k, secret_key))
            })
            .cloned())
    }

    async fn find_workflow_by_incoming_email_key(
        &self,
        secret_key: &str,
    ) -> Result<Option<WorkflowDefinition>, WorkflowError> {
        Ok(self
            .workflows
            .lock()
            .values()
            .find(|wf| {
                wf.incoming_email_secret_key
                    .as_deref()
                    .is_some_and(|k| ou_crypto::timing_safe_equal(k, secret_key))
            })
            .cloned())
    }

    async fn find_workflows_by_triggers(
        &self,
        project_id: &str,
        trigger_ids: &[String],
    ) -> Result<Vec<WorkflowDefinition>, WorkflowError> {
        Ok(self
            .workflows
            .lock()
            .values()
            .filter(|wf| {
                wf.project_id == project_id
                    && wf.is_enabled
                    && !wf.is_archived
                    && wf
                        .trigger_id
                        .as_ref()
                        .is_some_and(|tid| trigger_ids.contains(tid))
            })
            .cloned()
            .collect())
    }

    async fn list_variables(
        &self,
        project_id: &str,
        workflow_id: &str,
    ) -> Result<Vec<WorkflowVariable>, WorkflowError> {
        Ok(self
            .variables
            .lock()
            .iter()
            .filter(|v| {
                v.project_id == project_id
                    && (v.workflow_id.is_none() || v.workflow_id.as_deref() == Some(workflow_id))
            })
            .cloned()
            .collect())
    }

    async fn save_log(&self, log: WorkflowLogRecord) -> Result<(), WorkflowError> {
        self.logs.lock().insert(log.id.clone(), log);
        Ok(())
    }

    async fn get_log(&self, log_id: &str) -> Result<Option<WorkflowLogRecord>, WorkflowError> {
        Ok(self.logs.lock().get(log_id).cloned())
    }

    async fn take_waiting_run(
        &self,
        log_id: &str,
        now: DateTime<Utc>,
    ) -> Result<Option<WorkflowLogRecord>, WorkflowError> {
        let mut logs = self.logs.lock();
        let waiting = logs
            .get_mut(log_id)
            .filter(|log| log.workflow_status == WorkflowStatus::Waiting);
        Ok(waiting.map(|log| {
            log.resume_at = None;
            log.workflow_status = WorkflowStatus::Running;
            log.updated_at = now;
            log.clone()
        }))
    }

    async fn list_logs_for_workflow(
        &self,
        workflow_id: &str,
        limit: usize,
    ) -> Result<Vec<WorkflowLogRecord>, WorkflowError> {
        let mut logs: Vec<WorkflowLogRecord> = self
            .logs
            .lock()
            .values()
            .filter(|l| l.workflow_id == workflow_id)
            .cloned()
            .collect();
        logs.sort_by_key(|a| std::cmp::Reverse(a.created_at));
        logs.truncate(limit);
        Ok(logs)
    }

    async fn find_stuck_log_ids(
        &self,
        status: WorkflowStatus,
        cutoff: DateTime<Utc>,
        after_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<String>, WorkflowError> {
        let guard = self.logs.lock();
        let mut ids = Vec::new();
        for (id, log) in guard.iter() {
            if let Some(cursor) = after_id {
                if id.as_str() <= cursor {
                    continue;
                }
            }
            if log.workflow_status != status {
                continue;
            }
            let is_stuck = match status {
                WorkflowStatus::Scheduled => log.created_at < cutoff,
                WorkflowStatus::Waiting => log.resume_at.is_some_and(|r| r < cutoff),
                // CRITICAL INVARIANT: Running zombie detection keys strictly off `updated_at`,
                // NEVER `started_at` (resumed sleeps keep their original `started_at`!).
                WorkflowStatus::Running => log.updated_at < cutoff,
                _ => false,
            };
            if is_stuck {
                ids.push(id.clone());
                if ids.len() >= limit {
                    break;
                }
            }
        }
        Ok(ids)
    }

    async fn mark_timed_out_atomic(
        &self,
        log_id: &str,
        expected_status: WorkflowStatus,
        log_line: &str,
        clear_resume_state: bool,
        now: DateTime<Utc>,
    ) -> Result<bool, WorkflowError> {
        let mut guard = self.logs.lock();
        let Some(log) = guard.get_mut(log_id) else {
            return Ok(false);
        };
        if log.workflow_status != expected_status {
            return Ok(false);
        }
        log.workflow_status = WorkflowStatus::Error;
        log.updated_at = now;
        if clear_resume_state {
            log.completed_at = Some(now);
            log.resume_data = None;
            log.resume_at = None;
        }
        if !log.logs.is_empty() {
            log.logs.push('\n');
        }
        log.logs.push_str(log_line);
        Ok(true)
    }

    async fn record_webhook_accepted(
        &self,
        workflow_id: &str,
        at: DateTime<Utc>,
    ) -> Result<(), WorkflowError> {
        let mut states = self.webhook_states.lock();
        let entry = states.entry(workflow_id.to_string()).or_default();
        entry.last_webhook_request_at = Some(at);
        entry.last_webhook_error = None;
        entry.last_webhook_error_at = None;
        Ok(())
    }

    async fn record_webhook_error(
        &self,
        workflow_id: &str,
        message: &str,
        at: DateTime<Utc>,
    ) -> Result<(), WorkflowError> {
        let mut states = self.webhook_states.lock();
        let entry = states.entry(workflow_id.to_string()).or_default();
        if entry.last_webhook_error.as_deref() == Some(message) {
            if let Some(prev) = entry.last_webhook_error_at {
                if (at - prev).num_milliseconds() < HUNTRESS_ERROR_RECORD_INTERVAL_MS {
                    return Ok(());
                }
            }
        }
        entry.last_webhook_error = Some(message.to_string());
        entry.last_webhook_error_at = Some(at);
        Ok(())
    }

    async fn get_webhook_state(
        &self,
        workflow_id: &str,
    ) -> Result<WorkflowWebhookState, WorkflowError> {
        Ok(self
            .webhook_states
            .lock()
            .get(workflow_id)
            .cloned()
            .unwrap_or_default())
    }

    async fn is_project_blocked(&self, project_id: &str) -> Result<bool, WorkflowError> {
        Ok(self.blocked_projects.lock().contains(project_id))
    }

    async fn resolve_project_plan(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectPlan>, WorkflowError> {
        Ok(self
            .project_plans
            .lock()
            .get(&project_id.to_lowercase())
            .copied())
    }

    async fn scheduled_workflows(
        &self,
        after: &str,
        limit: usize,
    ) -> Result<Vec<ScheduledWorkflow>, WorkflowError> {
        let workflows = self.workflows.lock();
        let later = workflows.range::<str, _>((Bound::Excluded(after), Bound::Unbounded));
        let scheduled = later.filter_map(|(_, workflow)| self.scheduled(workflow));
        Ok(scheduled.take(limit).collect())
    }

    async fn scheduled_workflow(
        &self,
        workflow_id: &str,
    ) -> Result<Option<ScheduledWorkflow>, WorkflowError> {
        let workflow = self.workflows.lock().get(workflow_id).cloned();
        Ok(workflow.and_then(|workflow| self.scheduled(&workflow)))
    }

    async fn keep_schedule(
        &self,
        workflow_id: &str,
        from: &KeptSchedule,
        to: &KeptSchedule,
    ) -> Result<(), WorkflowError> {
        if self.kept_schedule(workflow_id) == *from {
            let mut schedules = self.schedules.lock();
            schedules.insert(workflow_id.to_string(), to.clone());
        }
        Ok(())
    }

    async fn forget_ended_schedules(&self) -> Result<(), WorkflowError> {
        let workflows = self.workflows.lock();
        let mut schedules = self.schedules.lock();
        schedules.retain(|id, _| workflows.get(id).is_some_and(has_live_schedule));
        Ok(())
    }

    async fn has_run_since(
        &self,
        workflow_id: &str,
        since: DateTime<Utc>,
    ) -> Result<bool, WorkflowError> {
        Ok(self.logs.lock().values().any(|log| {
            log.workflow_id == workflow_id
                && log.created_at >= since
                && log.started_by_user_id.is_none()
                && log.workflow_status != WorkflowStatus::NotScheduled
        }))
    }
}

/// A stand-in OAuth 2.0 refresher for tests, failing every request: a production engine is
/// built with [`crate::oauth2_token::PgOAuth2TokenRefresher`] ([`WorkflowEngine::new`]).
#[cfg(any(test, feature = "testkit"))]
#[derive(Debug, Default, Clone, Copy)]
pub struct NoopOAuth2Refresher;

#[cfg(any(test, feature = "testkit"))]
#[async_trait]
impl OAuth2TokenRefresher for NoopOAuth2Refresher {
    async fn refresh_token(
        &self,
        variable: &WorkflowVariable,
        _accept_token_refreshed_at_or_after: DateTime<Utc>,
        _timeout: Duration,
    ) -> Result<crate::template::OAuth2TokenUpdate, WorkflowError> {
        Err(WorkflowError::BadData(format!(
            "OAuth 2.0 token refresher not configured for variable '{}'",
            variable.name
        )))
    }
}
